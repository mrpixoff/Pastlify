//! Settings window, run as a short-lived separate process (`pastlify --settings`).
//!
//! NOTE(AI): Running egui in a second process is intentional.  The daemon only
//! owns an NSStatusItem and a CFRunLoop; after this window closes the process
//! exits, so all egui/winit/OpenGL memory is returned to the OS.  The daemon
//! notices `settings.json`'s changed mtime and applies the new hotkey config.
//!
//! NOTE(AI): egui's bundled font has no U+2318 (⌘) glyph, so the UI deliberately
//! uses ASCII `Cmd + V` / `Ctrl + V` instead of loading a system font.  This is
//! robust across macOS versions and keeps the binary/font set small.
//!
//! NOTE(AI): egui 0.37 stores `Margin` in `i8`, so the requested 18.0 pt inset
//! is expressed as `Margin::same(18)`; `CornerRadius` accepts floats.
//!
//! NOTE(AI): `AXIsProcessTrusted()` is process-wide and may flip while this
//! window is open.  `App::logic` (the eframe 0.37 name for the old `update`)
//! polls it once a second and requests a repaint, so `Grant Access` turns
//! green without restarting the settings window.

use std::io::Cursor;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{
    Align, Button, Color32, Direction, Frame, Layout, Margin, RichText, Sense, Shape, Slider,
    Stroke, Ui, Vec2, ViewportBuilder, ViewportCommand, Visuals,
};

use crate::accessibility;
use crate::autostart;
use crate::storage::{Language, Modifier, Settings, Store};

const WINDOW_BG: Color32 = Color32::from_rgb(30, 30, 32); // #1E1E20
const CARD_BG: Color32 = Color32::from_rgb(40, 40, 44);
const CONTROL_BG: Color32 = Color32::from_rgb(58, 58, 62);
const MUTED_TEXT: Color32 = Color32::from_rgb(152, 152, 157); // #98989D
const PRIMARY_TEXT: Color32 = Color32::from_rgb(242, 242, 247);
const ACCENT: Color32 = Color32::from_rgb(10, 132, 255); // #0A84FF
const GREEN: Color32 = Color32::from_rgb(48, 209, 88);
const ORANGE: Color32 = Color32::from_rgb(255, 159, 10);
const TRUST_POLL_INTERVAL: Duration = Duration::from_secs(1);
const WINDOW_HEIGHT: f32 = 447.0;

struct SettingsApp {
    store: Store,
    settings: Settings,
    saved: Option<Instant>,
    trusted: bool,
    last_trust_check: Option<Instant>,
}

/// Pure scheduling helper: check immediately, then at most once per second.
fn trust_check_due(last_check: Option<Instant>, now: Instant) -> bool {
    match last_check {
        None => true,
        Some(at) => now.duration_since(at) >= TRUST_POLL_INTERVAL,
    }
}

impl SettingsApp {
    fn new() -> Self {
        let store = Store::default();
        let mut settings = store.load_settings();
        // The plist is the source of truth for an externally removed agent.
        settings.autostart = autostart::is_enabled();
        Self {
            store,
            settings,
            saved: None,
            trusted: accessibility::is_trusted(),
            last_trust_check: Some(Instant::now()),
        }
    }

    fn refresh_trust(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if trust_check_due(self.last_trust_check, now) {
            self.trusted = accessibility::is_trusted();
            self.last_trust_check = Some(now);
        }
        // Keep polling even while the user is not interacting with the window.
        ctx.request_repaint_after(TRUST_POLL_INTERVAL);
    }

    fn persist(&mut self) {
        self.settings.sanitize();
        if let Err(err) = self.store.save_settings(&self.settings) {
            eprintln!("Pastlify: failed to save settings: {err}");
            return;
        }
        let _ = autostart::set_enabled(self.settings.autostart);
        self.saved = Some(Instant::now());
    }
}

impl Drop for SettingsApp {
    fn drop(&mut self) {
        // Closing the window with the red button must also persist choices.
        self.persist();
    }
}

fn t(lang: Language, en: &'static str, ru: &'static str) -> &'static str {
    match lang {
        Language::En => en,
        Language::Ru => ru,
    }
}

/// Shown while TCC has not granted access; covers the stale-duplicate case
/// where the checkbox is already ticked but the permission belongs to an older
/// ad-hoc-signed bundle.
fn accessibility_hint(lang: Language) -> &'static str {
    t(
        lang,
        "Already checked but still orange? Remove the old Pastlify with - and add it again.",
        "Галочка уже стоит, но статус оранжевый? Удалите старый Pastlify через - и добавьте заново.",
    )
}

/// Decode the exact PNG baked into the app so Finder and the settings window
/// show the same Pastlify icon (instead of egui's default black/white logo).
fn app_icon() -> Option<Arc<egui::IconData>> {
    const PNG: &[u8] = include_bytes!("../Resources/AppIcon_1024.png");
    let decoder = png::Decoder::new(Cursor::new(PNG));
    let mut reader = decoder.read_info().ok()?;
    let mut rgba = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut rgba).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    rgba.truncate(info.buffer_size());
    Some(Arc::new(egui::IconData {
        rgba,
        width: info.width,
        height: info.height,
    }))
}

fn apply_visuals(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.dark_mode = true;
    visuals.window_fill = WINDOW_BG;
    visuals.panel_fill = WINDOW_BG;
    visuals.override_text_color = Some(PRIMARY_TEXT);
    visuals.weak_text_color = Some(MUTED_TEXT);
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke.color = PRIMARY_TEXT;
    visuals.widgets.noninteractive.bg_fill = CARD_BG;
    visuals.widgets.noninteractive.fg_stroke.color = MUTED_TEXT;
    visuals.widgets.inactive.bg_fill = CONTROL_BG;
    visuals.widgets.inactive.fg_stroke.color = PRIMARY_TEXT;
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(72, 72, 78);
    visuals.widgets.hovered.fg_stroke.color = PRIMARY_TEXT;
    visuals.widgets.active.bg_fill = ACCENT;
    visuals.widgets.active.fg_stroke.color = Color32::WHITE;
    visuals.widgets.open.bg_fill = ACCENT;
    visuals.widgets.open.fg_stroke.color = Color32::WHITE;
    for widgets in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widgets.corner_radius = 6.0.into();
        widgets.bg_stroke = Stroke::NONE;
    }
    ctx.set_visuals(visuals);
}

fn card(ui: &mut Ui, title: &str, contents: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(CARD_BG)
        .corner_radius(10.0)
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.label(RichText::new(title).size(11.5).color(MUTED_TEXT));
            ui.add_space(7.0);
            contents(ui);
        });
}

fn badge(ui: &mut Ui, text: &str) {
    Frame::new()
        .fill(CONTROL_BG)
        .corner_radius(6.0)
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(12.0).color(PRIMARY_TEXT));
        });
}

fn status_dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    ui.painter().add(Shape::circle_filled(rect.center(), 4.0, color));
}

fn open_accessibility_settings() {
    // `open` understands the x-apple.systempreferences: URL scheme and reveals
    // the exact Privacy & Security → Accessibility pane.
    let _ = Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        .spawn();
}

impl eframe::App for SettingsApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.refresh_trust(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let lang = self.settings.language;

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(WINDOW_BG)
                    .inner_margin(Margin::same(18)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(t(lang, "Pastlify Settings", "Настройки Pastlify"))
                            .size(16.0)
                            .strong()
                            .color(PRIMARY_TEXT),
                    );
                    if let Some(saved) = self.saved {
                        if saved.elapsed() < Duration::from_secs(3) {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(t(lang, "Saved", "Сохранено"))
                                        .size(11.0)
                                        .color(GREEN),
                                );
                            });
                        }
                    }
                });
                ui.add_space(10.0);

                card(ui, t(lang, "ACTIVATION", "АКТИВАЦИЯ"), |ui| {
                    let button_width = (ui.available_width() - 6.0) / 2.0;
                    let is_command = self.settings.modifier == Modifier::Command;
                    let is_control = self.settings.modifier == Modifier::Control;
                    ui.horizontal(|ui| {
                        if ui
                            .add_sized(
                                [button_width, 28.0],
                                Button::new(
                                    RichText::new("Cmd + V")
                                        .size(12.0)
                                        .color(if is_command { Color32::WHITE } else { MUTED_TEXT }),
                                )
                                .selected(is_command)
                                .fill(if is_command { ACCENT } else { CONTROL_BG })
                                .corner_radius(6.0),
                            )
                            .clicked()
                        {
                            self.settings.modifier = Modifier::Command;
                        }
                        ui.add_space(6.0);
                        if ui
                            .add_sized(
                                [button_width, 28.0],
                                Button::new(
                                    RichText::new("Ctrl + V")
                                        .size(12.0)
                                        .color(if is_control { Color32::WHITE } else { MUTED_TEXT }),
                                )
                                .selected(is_control)
                                .fill(if is_control { ACCENT } else { CONTROL_BG })
                                .corner_radius(6.0),
                            )
                            .clicked()
                        {
                            self.settings.modifier = Modifier::Control;
                        }
                    });
                    ui.add_space(7.0);

                    ui.horizontal(|ui| {
                        let badge_width = 72.0;
                        let slider_width = (ui.available_width() - badge_width - 8.0).max(60.0);
                        ui.add_sized(
                            [slider_width, 20.0],
                            Slider::new(&mut self.settings.long_press_ms, 150..=600)
                                .integer()
                                .show_value(false),
                        );
                        ui.add_space(8.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(badge_width, 24.0),
                            Layout::centered_and_justified(Direction::LeftToRight),
                            |ui| badge(ui, &format!("{} ms", self.settings.long_press_ms)),
                        );
                    });
                });
                ui.add_space(10.0);

                card(ui, t(lang, "HISTORY", "ИСТОРИЯ"), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(t(lang, "Language", "Язык"))
                                .size(12.0)
                                .color(PRIMARY_TEXT),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let is_ru = self.settings.language == Language::Ru;
                            if ui
                                .add_sized(
                                    [40.0, 24.0],
                                    Button::new(
                                        RichText::new("RU")
                                            .size(11.5)
                                            .color(if is_ru { Color32::WHITE } else { MUTED_TEXT }),
                                    )
                                    .selected(is_ru)
                                    .fill(if is_ru { ACCENT } else { CONTROL_BG })
                                    .corner_radius(6.0),
                                )
                                .clicked()
                            {
                                self.settings.language = Language::Ru;
                            }
                            ui.add_space(4.0);
                            if ui
                                .add_sized(
                                    [40.0, 24.0],
                                    Button::new(
                                        RichText::new("EN")
                                            .size(11.5)
                                            .color(if !is_ru { Color32::WHITE } else { MUTED_TEXT }),
                                    )
                                    .selected(!is_ru)
                                    .fill(if !is_ru { ACCENT } else { CONTROL_BG })
                                    .corner_radius(6.0),
                                )
                                .clicked()
                            {
                                self.settings.language = Language::En;
                            }
                        });
                    });
                    ui.add_space(9.0);
                    ui.label(
                        RichText::new(t(lang, "Image cache", "Кэш изображений"))
                            .size(12.0)
                            .color(PRIMARY_TEXT),
                    );
                    ui.add_space(5.0);
                    ui.horizontal(|ui| {
                        // 10240 MB is the widest value; keep the badge from
                        // reflowing as the slider moves.
                        let badge_width = 104.0;
                        let slider_width = (ui.available_width() - badge_width - 8.0).max(60.0);
                        ui.add_sized(
                            [slider_width, 20.0],
                            Slider::new(&mut self.settings.image_cache_limit_mb, 50..=10_240)
                                .integer()
                                .step_by(50.0)
                                .show_value(false),
                        );
                        ui.add_space(8.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(badge_width, 24.0),
                            Layout::centered_and_justified(Direction::LeftToRight),
                            |ui| {
                                badge(ui, &format!("{} MB", self.settings.image_cache_limit_mb))
                            },
                        );
                    });
                });
                ui.add_space(10.0);

                let trusted = self.trusted;
                card(ui, t(lang, "SYSTEM & PERMISSIONS", "СИСТЕМА И РАЗРЕШЕНИЯ"), |ui| {
                    ui.checkbox(
                        &mut self.settings.autostart,
                        t(lang, "Launch at login", "Запускать при входе"),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        status_dot(ui, if trusted { GREEN } else { ORANGE });
                        ui.add_space(5.0);
                        ui.label(
                            RichText::new(t(lang, "Accessibility", "Доступность"))
                                .size(12.0)
                                .color(PRIMARY_TEXT),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if trusted {
                                ui.label(
                                    RichText::new(t(lang, "Active", "Активно"))
                                        .size(12.0)
                                        .color(GREEN),
                                );
                            } else if ui
                                .add_sized(
                                    [108.0, 24.0],
                                    Button::new(
                                        RichText::new(t(lang, "Grant Access", "Дать доступ"))
                                            .size(11.5)
                                            .color(Color32::WHITE),
                                    )
                                    .fill(ORANGE)
                                    .corner_radius(6.0),
                                )
                                .clicked()
                            {
                                open_accessibility_settings();
                            }
                        });
                    });
                    if !trusted {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(accessibility_hint(lang))
                                .size(10.5)
                                .color(MUTED_TEXT),
                        );
                    }
                });
                ui.add_space((ui.available_height() - 32.0).max(0.0));

                let save = ui.add_sized(
                    [ui.available_width(), 32.0],
                    Button::new(
                        RichText::new(t(lang, "Save & Close", "Сохранить и закрыть"))
                            .size(13.0)
                            .strong()
                            .color(Color32::WHITE),
                    )
                    .fill(ACCENT)
                    .corner_radius(8.0),
                );
                if save.clicked() {
                    self.persist();
                    ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                }
            });
    }
}

pub fn run() {
    // Make the settings window a normal foreground window while it is open.
    if let Some(mtm) = objc2_foundation::MainThreadMarker::new() {
        use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }

    let mut viewport = ViewportBuilder::default()
        .with_title("Pastlify Settings")
        .with_inner_size([360.0, WINDOW_HEIGHT])
        .with_resizable(false);
    if let Some(icon) = app_icon() {
        viewport = viewport.with_icon(icon);
    } else {
        eprintln!("Pastlify: failed to decode bundled app icon");
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let result = eframe::run_native(
        "Pastlify Settings",
        options,
        Box::new(|cc| {
            apply_visuals(&cc.egui_ctx);
            Ok(Box::new(SettingsApp::new()))
        }),
    );

    if let Err(err) = result {
        eprintln!("Pastlify: settings window failed: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_window_uses_compact_height() {
        assert_eq!(WINDOW_HEIGHT, 447.0);
    }

    #[test]
    fn trust_is_checked_immediately_then_once_per_second() {
        let now = Instant::now();
        assert!(trust_check_due(None, now));
        assert!(!trust_check_due(Some(now), now));
        assert!(!trust_check_due(Some(now), now + Duration::from_millis(999)));
        assert!(trust_check_due(Some(now), now + TRUST_POLL_INTERVAL));
    }

    #[test]
    fn accessibility_hint_is_localized_and_non_empty() {
        let en = accessibility_hint(Language::En);
        let ru = accessibility_hint(Language::Ru);
        assert!(!en.is_empty());
        assert!(!ru.is_empty());
        assert_ne!(en, ru);
        assert!(en.contains("Remove the old Pastlify"));
        assert!(ru.contains("Удалите старый Pastlify"));
    }
}
