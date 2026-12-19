//! Global short/long-press hotkey via CGEventTap.
//!
//! ## State machine
//!
//! ```text
//! idle --(Cmd/Ctrl+V keyDown)--> armed (keyDown suppressed, timer started)
//! armed --(keyUp < threshold)--> paste synthesized Cmd+V, idle
//! armed --(timer >= threshold)--> menu opened exactly once, long_fired = true
//! armed --(keyUp after menu)--> nothing (keyUp suppressed), idle
//! ```
//!
//! NOTE(AI): The original keyDown is *always* suppressed.  A short press is
//! replayed as a real Cmd+V on keyUp, which is why a quick tap still pastes
//! normally.  A long press suppresses the synthetic paste and opens the menu.
//! Every synthetic event is tagged with `LAST_SYNTHETIC_MS`; the tap passes
//! those through so it can never recurse into itself.
//!
//! NOTE(AI): `kCGEventTapDisabledByTimeout` is delivered outside the event
//! mask.  We keep the raw CFMachPort in `TAP_PORT` and re-enable it immediately,
//! otherwise the user's keyboard would appear "stuck" after a busy moment.
//!
//! NOTE(AI): TCC permission is process-wide and can be granted *after* launch.
//! `CGEventTapCreate` returns NULL until then, so the tap thread must keep
//! polling `AXIsProcessTrusted()` every 1.5 s instead of exiting silently.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use core_foundation::base::TCFType;
use core_foundation::runloop::{kCFRunLoopCommonModes, CFRunLoop};
use core_graphics::event::{
    CGEvent, CGEventFlags, CGEventTap, CGEventTapLocation, CGEventTapOptions,
    CGEventTapPlacement, CGEventType, CallbackResult, EventField,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};

use crate::accessibility;
use crate::storage::{Modifier, Settings};

pub const V_KEYCODE: i64 = 9;
pub const DEFAULT_LONG_PRESS_MS: u64 = 300;
pub const TRUST_RETRY_INTERVAL: Duration = Duration::from_millis(1_500);

static USE_CTRL: AtomicBool = AtomicBool::new(false);
static LONG_PRESS_MS: AtomicU64 = AtomicU64::new(DEFAULT_LONG_PRESS_MS);
static TAP_PORT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static LAST_SYNTHETIC_MS: AtomicU64 = AtomicU64::new(0);
static PRESS: Mutex<PressState> = Mutex::new(PressState::new());
static ORIGIN: OnceLock<Instant> = OnceLock::new();

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    // NOTE(AI): core-graphics exposes `enable()` but not the raw C function,
    // and we need it from the callback (which has no tap reference).
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
}

pub fn apply_settings(settings: &Settings) {
    USE_CTRL.store(settings.modifier == Modifier::Control, Ordering::Relaxed);
    LONG_PRESS_MS.store(settings.long_press_ms.clamp(150, 600), Ordering::Relaxed);
}

fn now_ms() -> u64 {
    ORIGIN
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// A synthetic Cmd+V must not be captured by our own tap.  `0` is the
/// "no synthetic event yet" sentinel: without it, the very first hotkey press
/// after launch (when `now_ms()` is still near zero) would be mistaken for a
/// synthetic event and passed through, so the menu only started working after
/// the clock had advanced far enough.
pub fn is_recent_synthetic(now_ms: u64, last_synthetic_ms: u64) -> bool {
    last_synthetic_ms != 0 && now_ms.saturating_sub(last_synthetic_ms) < 400
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PressAction {
    None,
    Paste,
    OpenMenu,
}

/// Pure, unit-testable press state machine.
#[derive(Clone, Copy, Debug)]
pub struct PressState {
    active: bool,
    started_ms: u64,
    long_fired: bool,
    generation: u64,
}

impl PressState {
    pub const fn new() -> Self {
        Self {
            active: false,
            started_ms: 0,
            long_fired: false,
            generation: 0,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Recover from a lost key-up / tap timeout.
    pub fn reset(&mut self) {
        self.active = false;
        self.long_fired = false;
        self.generation = self.generation.wrapping_add(1);
    }

    /// Returns a fresh generation token for the timer, or `None` if a press is
    /// already in progress (e.g. a duplicate non-repeat keyDown).
    pub fn on_key_down(&mut self, now_ms: u64) -> Option<u64> {
        // Watchdog: if a key-up was lost (tap disabled, secure input, sleep),
        // do not leave the hotkey permanently stuck in the active state.
        if self.active && now_ms.saturating_sub(self.started_ms) > 5_000 {
            self.reset();
        }
        if self.active {
            return None;
        }
        self.active = true;
        self.started_ms = now_ms;
        self.long_fired = false;
        self.generation = self.generation.wrapping_add(1);
        Some(self.generation)
    }

    pub fn on_key_up(&mut self, now_ms: u64, threshold_ms: u64) -> PressAction {
        if !self.active {
            return PressAction::None;
        }
        let crossed = now_ms.saturating_sub(self.started_ms) >= threshold_ms;
        let already_fired = self.long_fired;
        self.active = false;
        self.long_fired = false;
        self.generation = self.generation.wrapping_add(1);
        if already_fired {
            PressAction::None
        } else if crossed {
            PressAction::OpenMenu
        } else {
            PressAction::Paste
        }
    }

    /// Called by the timer thread.  The generation check prevents a stale
    /// timer from a previous press opening the menu during a new press.
    pub fn tick(&mut self, generation: u64, now_ms: u64, threshold_ms: u64) -> PressAction {
        if !self.active || self.generation != generation || self.long_fired {
            return PressAction::None;
        }
        if now_ms.saturating_sub(self.started_ms) >= threshold_ms {
            self.long_fired = true;
            PressAction::OpenMenu
        } else {
            PressAction::None
        }
    }
}

impl Default for PressState {
    fn default() -> Self {
        Self::new()
    }
}

/// Pure key-code check: only V is our hotkey.  Any other key pressed while
/// Cmd/Ctrl is held must pass through untouched.
pub fn is_hotkey_key(keycode: i64) -> bool {
    keycode == V_KEYCODE
}

/// Pure modifier check, independent of the global atomics so it can be tested.
pub fn modifier_matches(flags: CGEventFlags, use_ctrl: bool) -> bool {
    if use_ctrl {
        flags.contains(CGEventFlags::CGEventFlagControl)
    } else {
        flags.contains(CGEventFlags::CGEventFlagCommand)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyDownDecision {
    /// Not our hotkey: let the event reach the target application.
    PassThrough,
    /// `kCGKeyboardEventAutorepeat`: swallow only while a press is armed.
    SwallowRepeat,
    /// First non-repeat key-down: suppress it and arm the long-press timer.
    Arm,
}

pub fn key_down_decision(
    keycode: i64,
    flags: CGEventFlags,
    use_ctrl: bool,
    autorepeat: bool,
) -> KeyDownDecision {
    if !is_hotkey_key(keycode) || !modifier_matches(flags, use_ctrl) {
        KeyDownDecision::PassThrough
    } else if autorepeat {
        KeyDownDecision::SwallowRepeat
    } else {
        KeyDownDecision::Arm
    }
}

/// Auto-repeat must never restart the timer or paste a second time.
pub fn should_swallow_repeat(autorepeat: bool, press_active: bool) -> bool {
    autorepeat && press_active
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapPlan {
    Retry,
    Run,
}

/// The tap thread only runs when TCC already trusts us *and* the tap exists.
pub fn tap_plan(trusted: bool, tap_created: bool) -> TapPlan {
    if trusted && tap_created {
        TapPlan::Run
    } else {
        TapPlan::Retry
    }
}

fn spawn_long_press_timer(generation: u64) {
    let threshold = LONG_PRESS_MS.load(Ordering::Relaxed);
    let _ = thread::Builder::new()
        .name("pastlify-longpress".into())
        .spawn(move || {
            thread::sleep(Duration::from_millis(threshold));
            let action = {
                let mut state = PRESS.lock().unwrap();
                state.tick(generation, now_ms(), threshold)
            };
            if action == PressAction::OpenMenu {
                open_menu_on_main();
            }
        });
}

fn open_menu_on_main() {
    // NOTE(AI): AppKit menu tracking must happen on the main thread.  The
    // daemon's CFRunLoop lives on the main thread, and GCD's main queue is
    // drained by that run loop, so this is safe and avoids nested run loops.
    dispatch::Queue::main().exec_async(|| {
        crate::menu::show_history_menu();
    });
}

fn paste_on_main() {
    // NOTE(AI): CGEventPost is thread-safe, but keeping the decision on the
    // main queue makes ordering deterministic relative to menu actions.
    dispatch::Queue::main().exec_async(|| synth_paste());
}

/// Modifier flags for a synthetic V keystroke.  The user's selected modifier
/// is used for both short-press replay and menu/history pastes.
pub fn paste_flags(use_ctrl: bool) -> CGEventFlags {
    if use_ctrl {
        CGEventFlags::CGEventFlagControl
    } else {
        CGEventFlags::CGEventFlagCommand
    }
}

/// Synthesize Cmd+V or Ctrl+V, matching the configured modifier, into the
/// frontmost application.
pub fn synth_paste() {
    let use_ctrl = USE_CTRL.load(Ordering::Relaxed);
    LAST_SYNTHETIC_MS.store(now_ms(), Ordering::Relaxed);
    let Ok(source) = CGEventSource::new(CGEventSourceStateID::HIDSystemState) else {
        return;
    };
    let flags = paste_flags(use_ctrl);
    if let Ok(down) = CGEvent::new_keyboard_event(source.clone(), V_KEYCODE as u16, true) {
        down.set_flags(flags);
        down.post(CGEventTapLocation::HID);
    }
    if let Ok(up) = CGEvent::new_keyboard_event(source, V_KEYCODE as u16, false) {
        up.set_flags(flags);
        up.post(CGEventTapLocation::HID);
    }
}

fn handle_event(event_type: CGEventType, event: &CGEvent) -> CallbackResult {
    if matches!(
        event_type,
        CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput
    ) {
        let port = TAP_PORT.load(Ordering::SeqCst);
        if !port.is_null() {
            // SAFETY: port was produced by CGEventTapCreate and is kept alive
            // for the whole lifetime of the tap thread.
            unsafe { CGEventTapEnable(port, true) };
        }
        // The key-up may have been lost while the tap was disabled.
        PRESS.lock().unwrap().reset();
        return CallbackResult::Keep;
    }

    if !matches!(event_type, CGEventType::KeyDown | CGEventType::KeyUp) {
        return CallbackResult::Keep;
    }

    let keycode = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE);
    if !is_hotkey_key(keycode) {
        return CallbackResult::Keep;
    }

    // Synthetic Cmd+V events must never be captured again.  The `0` sentinel
    // keeps the first real hotkey press after a cold start from being ignored.
    let now = now_ms();
    if is_recent_synthetic(now, LAST_SYNTHETIC_MS.load(Ordering::Relaxed)) {
        return CallbackResult::Keep;
    }

    let flags = event.get_flags();
    match event_type {
        CGEventType::KeyDown => {
            let repeat =
                event.get_integer_value_field(EventField::KEYBOARD_EVENT_AUTOREPEAT) != 0;
            let decision = key_down_decision(
                keycode,
                flags,
                USE_CTRL.load(Ordering::Relaxed),
                repeat,
            );
            match decision {
                KeyDownDecision::PassThrough => CallbackResult::Keep,
                KeyDownDecision::SwallowRepeat => {
                    let active = PRESS.lock().unwrap().is_active();
                    if should_swallow_repeat(repeat, active) {
                        CallbackResult::Drop
                    } else {
                        CallbackResult::Keep
                    }
                }
                KeyDownDecision::Arm => {
                    let mut state = PRESS.lock().unwrap();
                    if let Some(generation) = state.on_key_down(now) {
                        drop(state);
                        spawn_long_press_timer(generation);
                    }
                    // Suppress the app's own paste; we decide on key-up/timer.
                    CallbackResult::Drop
                }
            }
        }
        CGEventType::KeyUp => {
            let mut state = PRESS.lock().unwrap();
            let was_active = state.is_active();
            if !was_active {
                return CallbackResult::Keep;
            }
            let action = state.on_key_up(now, LONG_PRESS_MS.load(Ordering::Relaxed));
            drop(state);
            match action {
                PressAction::Paste => paste_on_main(),
                PressAction::OpenMenu => open_menu_on_main(),
                PressAction::None => {}
            }
            // Always swallow the key-up of the hotkey; otherwise the target app
            // can see a stray Cmd+V key-up without a key-down.
            CallbackResult::Drop
        }
        _ => CallbackResult::Keep,
    }
}

fn wait_and_retry(reason: &'static str, last_reason: &mut Option<&'static str>) {
    if *last_reason != Some(reason) {
        eprintln!("Pastlify: {reason}; checking again every 1.5s");
        *last_reason = Some(reason);
    }
    // A tap that never started must not leave a stale port or a half-armed
    // press behind: both are reset before the next attempt.
    TAP_PORT.store(null_mut(), Ordering::SeqCst);
    PRESS.lock().unwrap().reset();
    thread::sleep(TRUST_RETRY_INTERVAL);
}

/// Install the tap and run its CFRunLoop forever.  If Accessibility has not
/// been granted yet, keep polling every 1.5 s and install the tap as soon as
/// the permission appears — no manual app restart required.
pub fn start() {
    // Anchor the monotonic clock at daemon start, before any key can arrive.
    // Otherwise the first press initializes it and looks like time zero.
    let _ = ORIGIN.set(Instant::now());
    let _ = thread::Builder::new()
        .name("pastlify-hotkey".into())
        .spawn(|| {
            let mut last_reason: Option<&'static str> = None;
            loop {
                // NOTE(AI): AXIsProcessTrusted() is the authoritative TCC check.
                // CGEventTapCreate returns NULL until the app is trusted, so we
                // check first and only then ask CoreGraphics for the tap.
                let trusted = accessibility::is_trusted();
                let result = if trusted {
                    CGEventTap::new(
                        CGEventTapLocation::HID,
                        CGEventTapPlacement::HeadInsertEventTap,
                        CGEventTapOptions::Default,
                        vec![CGEventType::KeyDown, CGEventType::KeyUp],
                        |_proxy, event_type, event| handle_event(event_type, event),
                    )
                } else {
                    Err(())
                };

                if tap_plan(trusted, result.is_ok()) == TapPlan::Retry {
                    let reason = if trusted {
                        "CGEventTapCreate failed (check Input Monitoring)"
                    } else {
                        "waiting for Accessibility permission"
                    };
                    wait_and_retry(reason, &mut last_reason);
                    continue;
                }
                last_reason = None;
                let tap = match result {
                    Ok(tap) => tap,
                    Err(()) => unreachable!("tap_plan guarantees a created tap"),
                };

                let port = tap.mach_port().as_concrete_TypeRef() as *mut c_void;
                TAP_PORT.store(port, Ordering::SeqCst);

                let source = match tap.mach_port().create_runloop_source(0) {
                    Ok(source) => source,
                    Err(()) => {
                        wait_and_retry("could not create CGEventTap run-loop source", &mut last_reason);
                        continue;
                    }
                };
                // SAFETY: kCFRunLoopCommonModes is a framework constant.
                CFRunLoop::get_current().add_source(&source, unsafe { kCFRunLoopCommonModes });
                tap.enable();
                // Never returns unless the run loop is stopped.
                CFRunLoop::run_current();

                // NOTE(AI): If the run loop ever stops, start over so a lost
                // permission change cannot silently disable the hotkey.
                wait_and_retry("CGEventTap run loop stopped", &mut last_reason);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_press_pastes() {
        let mut s = PressState::new();
        assert_eq!(s.on_key_down(1_000), Some(1));
        assert_eq!(s.on_key_up(1_100, 300), PressAction::Paste);
        assert!(!s.is_active());
    }

    #[test]
    fn exact_threshold_counts_as_long() {
        let mut s = PressState::new();
        s.on_key_down(1_000);
        assert_eq!(s.on_key_up(1_300, 300), PressAction::OpenMenu);
    }

    #[test]
    fn timer_opens_menu_once_then_keyup_is_swallowed() {
        let mut s = PressState::new();
        let gen = s.on_key_down(1_000).unwrap();
        assert_eq!(s.tick(gen, 1_250, 300), PressAction::None);
        assert_eq!(s.tick(gen, 1_300, 300), PressAction::OpenMenu);
        // Duplicate tick must not open a second menu.
        assert_eq!(s.tick(gen, 1_500, 300), PressAction::None);
        // The eventual key-up after the menu is already open does nothing.
        assert_eq!(s.on_key_up(1_600, 300), PressAction::None);
    }

    #[test]
    fn stale_timer_does_not_affect_new_press() {
        let mut s = PressState::new();
        let old_gen = s.on_key_down(1_000).unwrap();
        s.on_key_up(1_050, 300);
        let new_gen = s.on_key_down(1_200).unwrap();
        assert_ne!(old_gen, new_gen);
        assert_eq!(s.tick(old_gen, 2_000, 300), PressAction::None);
        assert_eq!(s.tick(new_gen, 1_250, 300), PressAction::None);
    }

    #[test]
    fn keyup_without_keydown_is_ignored() {
        let mut s = PressState::new();
        assert_eq!(s.on_key_up(1_000, 300), PressAction::None);
    }

    #[test]
    fn stale_press_is_recovered() {
        let mut s = PressState::new();
        s.on_key_down(1_000);
        // Simulate a lost key-up and a new press six seconds later.
        let gen = s.on_key_down(7_000).unwrap();
        assert_eq!(s.tick(gen, 7_300, 300), PressAction::OpenMenu);
    }

    #[test]
    fn reset_clears_active_state() {
        let mut s = PressState::new();
        s.on_key_down(1_000);
        s.reset();
        assert!(!s.is_active());
        assert_eq!(s.on_key_up(1_100, 300), PressAction::None);
    }

    #[test]
    fn duplicate_keydown_does_not_restart_timer() {
        let mut s = PressState::new();
        let gen = s.on_key_down(1_000).unwrap();
        assert_eq!(s.on_key_down(1_010), None);
        assert_eq!(s.tick(gen, 1_300, 300), PressAction::OpenMenu);
    }

    #[test]
    fn double_quick_tap_pastes_twice() {
        let mut s = PressState::new();
        let first = s.on_key_down(1_000).unwrap();
        assert_eq!(s.on_key_up(1_020, 300), PressAction::Paste);
        let second = s.on_key_down(1_030).unwrap();
        assert_ne!(first, second);
        assert_eq!(s.on_key_up(1_045, 300), PressAction::Paste);
        assert!(!s.is_active());
    }

    #[test]
    fn timer_opens_menu_exactly_at_threshold() {
        let mut s = PressState::new();
        let gen = s.on_key_down(1_000).unwrap();
        assert_eq!(s.tick(gen, 1_299, 300), PressAction::None);
        assert_eq!(s.tick(gen, 1_300, 300), PressAction::OpenMenu);
    }

    #[test]
    fn other_key_while_modifier_held_is_ignored() {
        assert!(!is_hotkey_key(0)); // keyboard A
        assert!(!is_hotkey_key(10)); // section key
        assert!(is_hotkey_key(V_KEYCODE));
        let mut s = PressState::new();
        s.on_key_down(1_000);
        assert_eq!(
            key_down_decision(0, CGEventFlags::CGEventFlagCommand, false, false),
            KeyDownDecision::PassThrough
        );
        // Pass-through decisions never touch press state.
        assert!(s.is_active());
    }

    #[test]
    fn autorepeat_is_swallowed_only_while_press_is_armed() {
        assert_eq!(
            key_down_decision(V_KEYCODE, CGEventFlags::CGEventFlagCommand, false, true),
            KeyDownDecision::SwallowRepeat
        );
        assert!(should_swallow_repeat(true, true));
        assert!(!should_swallow_repeat(true, false));
        assert!(!should_swallow_repeat(false, true));
        let mut s = PressState::new();
        let gen = s.on_key_down(1_000).unwrap();
        assert!(s.on_key_down(1_010).is_none());
        assert_eq!(s.tick(gen, 1_300, 300), PressAction::OpenMenu);
    }

    #[test]
    fn first_press_after_cold_start_is_not_treated_as_synthetic() {
        // `LAST_SYNTHETIC_MS` starts at 0 and the monotonic clock is near zero
        // right after launch; that must not swallow the first real hotkey.
        assert!(!is_recent_synthetic(0, 0));
        assert!(!is_recent_synthetic(5, 0));
        assert!(is_recent_synthetic(100, 100));
        assert!(is_recent_synthetic(499, 100));
        assert!(!is_recent_synthetic(500, 100));
    }

    #[test]
    fn modifier_matches_cmd_or_ctrl() {
        let cmd = CGEventFlags::CGEventFlagCommand;
        let ctrl = CGEventFlags::CGEventFlagControl;
        assert!(modifier_matches(cmd, false));
        assert!(!modifier_matches(ctrl, false));
        assert!(modifier_matches(ctrl, true));
        assert!(!modifier_matches(cmd, true));
        assert!(modifier_matches(cmd | ctrl, false));
        assert!(!modifier_matches(CGEventFlags::empty(), false));
    }

    #[test]
    fn synthetic_paste_uses_the_selected_modifier() {
        let command = paste_flags(false);
        let control = paste_flags(true);
        assert_eq!(command, CGEventFlags::CGEventFlagCommand);
        assert_eq!(control, CGEventFlags::CGEventFlagControl);
        assert!(!command.contains(CGEventFlags::CGEventFlagControl));
        assert!(!control.contains(CGEventFlags::CGEventFlagCommand));
    }

    #[test]
    fn live_modifier_change_is_applied_immediately() {
        let original = USE_CTRL.load(Ordering::Relaxed);
        let mut settings = Settings::default();
        settings.modifier = Modifier::Control;
        apply_settings(&settings);
        let use_ctrl = USE_CTRL.load(Ordering::Relaxed);
        assert!(use_ctrl);
        assert_eq!(
            key_down_decision(V_KEYCODE, CGEventFlags::CGEventFlagCommand, use_ctrl, false),
            KeyDownDecision::PassThrough
        );
        assert_eq!(
            key_down_decision(V_KEYCODE, CGEventFlags::CGEventFlagControl, use_ctrl, false),
            KeyDownDecision::Arm
        );

        settings.modifier = Modifier::Command;
        apply_settings(&settings);
        assert!(!USE_CTRL.load(Ordering::Relaxed));
        assert_eq!(
            key_down_decision(
                V_KEYCODE,
                CGEventFlags::CGEventFlagCommand,
                USE_CTRL.load(Ordering::Relaxed),
                false
            ),
            KeyDownDecision::Arm
        );

        // Restore the global for other tests running in the same process.
        settings.modifier = if original {
            Modifier::Control
        } else {
            Modifier::Command
        };
        apply_settings(&settings);
    }

    #[test]
    fn tap_plan_retries_until_permission_and_tap_both_exist() {
        assert_eq!(tap_plan(false, false), TapPlan::Retry);
        assert_eq!(tap_plan(false, true), TapPlan::Retry);
        assert_eq!(tap_plan(true, false), TapPlan::Retry);
        assert_eq!(tap_plan(true, true), TapPlan::Run);
    }

    #[test]
    fn trust_retry_interval_is_one_and_a_half_seconds() {
        assert_eq!(TRUST_RETRY_INTERVAL, Duration::from_millis(1_500));
    }

    #[test]
    fn key_down_without_modifier_passes_through() {
        assert_eq!(
            key_down_decision(V_KEYCODE, CGEventFlags::empty(), false, false),
            KeyDownDecision::PassThrough
        );
    }
}
