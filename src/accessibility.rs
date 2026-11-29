//! Minimal Accessibility API bridge for caret positioning and trust checks.
//!
//! NOTE(AI): We use raw FFI instead of pulling another crate.  The Core
//! Foundation "copy" functions follow the Create Rule: every non-null returned
//! CFTypeRef is owned by us and must be released with `CFRelease`.  AX screen
//! coordinates have their origin at the top-left of the main display; AppKit's
//! `NSPoint` screen coordinates have the origin at the bottom-left, hence the
//! y-flip below.

use std::ffi::c_void;
use std::ptr::null_mut;

use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::CFString;
use core_graphics::display::CGDisplay;
use core_graphics::geometry::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSPoint;
use objc2_app_kit::NSEvent;

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFDictionaryRef = *const c_void;
type AXUIElementRef = *const c_void;

#[repr(C)]
struct CFRange {
    location: isize,
    length: isize,
}

const AX_VALUE_CG_RECT: u32 = 3;
const AX_VALUE_CF_RANGE: u32 = 4;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementCopyParameterizedAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        parameter: CFTypeRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXValueGetValue(value: CFTypeRef, the_type: u32, out: *mut c_void) -> bool;
    fn CFRelease(cf: CFTypeRef);
}

pub fn is_trusted() -> bool {
    // SAFETY: no arguments, documented process-wide check.
    unsafe { AXIsProcessTrusted() }
}

/// Ask macOS to show the Accessibility permission prompt.
pub fn request_trust() -> bool {
    let key = CFString::new("AXTrustedCheckOptionPrompt");
    let value = CFBoolean::true_value();
    let dictionary: CFDictionary<CFString, CFBoolean> =
        CFDictionary::from_CFType_pairs(&[(key, value)]);
    // SAFETY: the dictionary lives until the call returns.
    unsafe {
        AXIsProcessTrustedWithOptions(dictionary.as_concrete_TypeRef() as CFDictionaryRef)
    }
}

fn copy_attribute(element: AXUIElementRef, name: &str) -> Option<CFTypeRef> {
    let attribute = CFString::new(name);
    let mut value: CFTypeRef = null_mut();
    // SAFETY: `element` is a valid AXUIElement, attribute is a CFString, and
    // the out pointer is valid for the duration of the call.
    let err = unsafe {
        AXUIElementCopyAttributeValue(
            element,
            attribute.as_concrete_TypeRef() as CFStringRef,
            &mut value,
        )
    };
    if err == 0 && !value.is_null() {
        Some(value)
    } else {
        None
    }
}

fn copy_parameterized(
    element: AXUIElementRef,
    name: &str,
    parameter: CFTypeRef,
) -> Option<CFTypeRef> {
    let attribute = CFString::new(name);
    let mut value: CFTypeRef = null_mut();
    // SAFETY: same invariants as copy_attribute; parameter is an AXValue.
    let err = unsafe {
        AXUIElementCopyParameterizedAttributeValue(
            element,
            attribute.as_concrete_TypeRef() as CFStringRef,
            parameter,
            &mut value,
        )
    };
    if err == 0 && !value.is_null() {
        Some(value)
    } else {
        None
    }
}

fn caret_rect_ax() -> Option<CGRect> {
    // SAFETY: AXUIElementCreateSystemWide returns a +1 object; every +1 CF
    // object below is released exactly once on all paths.
    unsafe {
        let system = AXUIElementCreateSystemWide();
        if system.is_null() {
            return None;
        }
        let focused = match copy_attribute(system, "AXFocusedUIElement") {
            Some(v) => v,
            None => {
                CFRelease(system);
                return None;
            }
        };
        let range_value = match copy_attribute(focused, "AXSelectedTextRange") {
            Some(v) => v,
            None => {
                CFRelease(focused);
                CFRelease(system);
                return None;
            }
        };

        let mut range = CFRange {
            location: 0,
            length: 0,
        };
        let got_range = AXValueGetValue(
            range_value,
            AX_VALUE_CF_RANGE,
            &mut range as *mut CFRange as *mut c_void,
        );
        if !got_range || range.length < 0 {
            CFRelease(range_value);
            CFRelease(focused);
            CFRelease(system);
            return None;
        }

        let bounds_value =
            match copy_parameterized(focused, "AXBoundsForRange", range_value) {
                Some(v) => v,
                None => {
                    CFRelease(range_value);
                    CFRelease(focused);
                    CFRelease(system);
                    return None;
                }
            };

        let mut rect = CGRect::new(&CGPoint::new(0.0, 0.0), &CGSize::new(0.0, 0.0));
        let got_rect = AXValueGetValue(
            bounds_value,
            AX_VALUE_CG_RECT,
            &mut rect as *mut CGRect as *mut c_void,
        );

        CFRelease(bounds_value);
        CFRelease(range_value);
        CFRelease(focused);
        CFRelease(system);

        if got_rect && rect.size.width >= 0.0 && rect.size.height >= 0.0 {
            Some(rect)
        } else {
            None
        }
    }
}

/// Screen point (AppKit, bottom-left origin) at which to pop up the menu.
pub fn caret_screen_point() -> NSPoint {
    if let Some(rect) = caret_rect_ax() {
        let display = CGDisplay::main().bounds();
        let screen_height = display.size.height;
        // AX uses top-left origin; AppKit uses bottom-left origin.
        let y = screen_height - (rect.origin.y + rect.size.height);
        let x = rect.origin.x.max(4.0).min(display.size.width - 20.0);
        return NSPoint::new(x as f64, y.max(4.0) as f64);
    }

    // Fallback: the mouse pointer, as required by the spec.
    let mouse = NSEvent::mouseLocation();
    NSPoint::new(mouse.x, mouse.y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_struct_layout_is_c_compatible() {
        // CFRange is (CFIndex location, CFIndex length).
        assert_eq!(std::mem::size_of::<CFRange>(), std::mem::size_of::<isize>() * 2);
        // Sanity: AXValue type constants match the documented enum.
        assert_eq!(AX_VALUE_CG_RECT, 3);
        assert_eq!(AX_VALUE_CF_RANGE, 4);
    }
}
