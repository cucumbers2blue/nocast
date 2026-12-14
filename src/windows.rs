// Window actions on the focused window of the frontmost app, via Accessibility.
// Accessibility uses top-left origin coordinates; AppKit screens use bottom-left.

use crate::config::Win;
use crate::ffi::*;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSScreen, NSWorkspace};
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rect {
    fn overlap(&self, o: &Rect) -> f64 {
        let w = (self.x + self.w).min(o.x + o.w) - self.x.max(o.x);
        let h = (self.y + self.h).min(o.y + o.h) - self.y.max(o.y);
        if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
    }
}

/// A Core Foundation object we own and release on drop.
struct Cf(CFTypeRef);

impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}

fn copy_attr(el: AXUIElementRef, name: &str) -> Option<Cf> {
    read_attr(el, name).ok()
}

fn read_attr(el: AXUIElementRef, name: &str) -> Result<Cf, i32> {
    let name = NSString::from_str(name);
    let mut value: CFTypeRef = std::ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(el, cf(&name), &mut value) };
    if err == 0 && !value.is_null() {
        Ok(Cf(value))
    } else {
        Err(err)
    }
}

pub fn request_window_access() {
    static REQUESTED: AtomicBool = AtomicBool::new(false);
    if !REQUESTED.swap(true, Ordering::Relaxed) {
        log!("window shortcuts need access in Privacy & Security > System & App Protection Override (Accessibility on earlier macOS)");
        let key = NSString::from_str("AXTrustedCheckOptionPrompt");
        let yes = NSNumber::new_bool(true);
        let options = NSDictionary::from_slices(&[&*key], &[&*yes]);
        unsafe { AXIsProcessTrustedWithOptions(&*options as *const _ as CFTypeRef) };
    }
}

fn set_attr(el: AXUIElementRef, name: &str, value: CFTypeRef) {
    let name = NSString::from_str(name);
    unsafe { AXUIElementSetAttributeValue(el, cf(&name), value) };
}

fn cf(s: &NSString) -> CFTypeRef {
    s as *const NSString as CFTypeRef
}

/// A retained accessibility window. Keeping the element identifies even two
/// untitled windows of the same app, and a closed element simply becomes invalid.
pub struct OpenWindow {
    element: Cf,
    pub pid: i32,
    pub title: String,
}

// The owned AXUIElement is a Core Foundation reference, independent of AppKit.
// The scanner transfers sole ownership to the UI thread before it can be used.
unsafe impl Send for OpenWindow {}

fn attribute(element: AXUIElementRef, key: &str) -> Option<String> {
    let value = copy_attr(element, key)?;
    if unsafe { CFGetTypeID(value.0) != CFStringGetTypeID() } { return None; }
    // CFString and NSString are toll-free bridged.
    Some(unsafe { &*value.0.cast::<NSString>() }.to_string())
}

fn finder_window(role: &str, title: &str) -> bool {
    role == "AXStandardWindow" && !title.trim().is_empty()
}

pub fn list(pid: i32, owner: &str, finder: bool) -> Result<Vec<OpenWindow>, i32> {
    let app = Cf(unsafe { AXUIElementCreateApplication(pid) });
    unsafe { AXUIElementSetMessagingTimeout(app.0, 0.35) };
    let list = read_attr(app.0, "AXWindows")?;
    let mut windows = Vec::new();
    if unsafe { CFGetTypeID(list.0) != CFArrayGetTypeID() } { return Ok(windows); }
    for index in 0..unsafe { CFArrayGetCount(list.0) } {
        // AXWindows contains AXUIElements. Retain this one past the array's lifetime.
        let element = Cf(unsafe { CFRetain(CFArrayGetValueAtIndex(list.0, index)) });
        unsafe { AXUIElementSetMessagingTimeout(element.0, 0.35) };
        let mut title = attribute(element.0, "AXTitle").unwrap_or_default();
        // Finder includes its desktop in AXWindows, even with no folders open.
        if finder && !finder_window(&attribute(element.0, "AXSubrole").unwrap_or_default(), &title) {
            continue;
        }
        if title.trim().is_empty() { title = format!("{owner} window {}", index+1); }
        windows.push(OpenWindow { element, pid, title });
    }
    Ok(windows)
}

impl OpenWindow {
    pub fn close(&self) {
        if let Some(button) = copy_attr(self.element.0, "AXCloseButton") {
            let press = NSString::from_str("AXPress");
            unsafe { AXUIElementPerformAction(button.0, cf(&press)); }
        }
    }

    pub fn focus(&self) -> bool {
        let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(self.pid) else { return false };
        if copy_attr(self.element.0, "AXRole").is_none() { return false; }
        if app.isHidden() { app.unhide(); }
        set_attr(self.element.0, "AXMinimized", unsafe { kCFBooleanFalse });
        #[allow(deprecated)]
        app.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
        set_attr(self.element.0, "AXMain", unsafe { kCFBooleanTrue });
        let action = NSString::from_str("AXRaise");
        unsafe { AXUIElementPerformAction(self.element.0, cf(&action)) == 0 }
    }
}

fn get_frame(win: AXUIElementRef) -> Option<Rect> {
    let mut p = Point::default();
    let mut s = Size::default();
    let pos = copy_attr(win, "AXPosition")?;
    let size = copy_attr(win, "AXSize")?;
    unsafe {
        if !AXValueGetValue(pos.0, kAXValueCGPointType, &mut p as *mut _ as *mut c_void)
            || !AXValueGetValue(size.0, kAXValueCGSizeType, &mut s as *mut _ as *mut c_void)
        {
            return None;
        }
    }
    Some(Rect { x: p.x, y: p.y, w: s.w, h: s.h })
}

fn set_frame(win: AXUIElementRef, r: Rect) {
    let p = Point { x: r.x, y: r.y };
    let s = Size { w: r.w, h: r.h };
    unsafe {
        let pos = Cf(AXValueCreate(kAXValueCGPointType, &p as *const _ as *const c_void));
        let size = Cf(AXValueCreate(kAXValueCGSizeType, &s as *const _ as *const c_void));
        // Size, move, size again: the first resize can be clamped by the old screen.
        set_attr(win, "AXSize", size.0);
        set_attr(win, "AXPosition", pos.0);
        set_attr(win, "AXSize", size.0);
    }
}

/// Usable area (minus menu bar and Dock) of each screen, left to right.
fn screens(mtm: MainThreadMarker) -> Vec<Rect> {
    let list = NSScreen::screens(mtm);
    let Some(primary) = list.firstObject() else { return vec![] };
    let top = primary.frame().size.height;
    let mut out: Vec<Rect> = list
        .iter()
        .map(|s| {
            let v = s.visibleFrame();
            Rect { x: v.origin.x, y: top - (v.origin.y + v.size.height), w: v.size.width, h: v.size.height }
        })
        .collect();
    out.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    out
}

fn target(action: Win, win: Rect, screens: &[Rect]) -> Option<Rect> {
    let (cur, v) = screens
        .iter()
        .enumerate()
        .max_by(|a, b| win.overlap(a.1).total_cmp(&win.overlap(b.1)))?;
    let half = (v.w / 2.0).floor();
    Some(match action {
        Win::Full => *v,
        Win::Left => Rect { w: half, ..*v },
        Win::Right => Rect { x: v.x + half, w: v.w - half, ..*v },
        Win::Next => {
            if screens.len() < 2 {
                return None;
            }
            let n = &screens[(cur + 1) % screens.len()];
            // Keep the same relative position and size on the new screen.
            let w = (win.w / v.w * n.w).min(n.w);
            let h = (win.h / v.h * n.h).min(n.h);
            let x = (n.x + (win.x - v.x) / v.w * n.w).clamp(n.x, n.x + n.w - w);
            let y = (n.y + (win.y - v.y) / v.h * n.h).clamp(n.y, n.y + n.h - h);
            Rect { x: x.round(), y: y.round(), w: w.round(), h: h.round() }
        }
    })
}

pub fn run(action: Win, mtm: MainThreadMarker) {
    let Some(front) = NSWorkspace::sharedWorkspace().frontmostApplication() else { return };
    let app = Cf(unsafe { AXUIElementCreateApplication(front.processIdentifier()) });
    unsafe { AXUIElementSetMessagingTimeout(app.0, 1.0) };
    let name = front.localizedName().map(|n| n.to_string()).unwrap_or_default();
    let win = match read_attr(app.0, "AXFocusedWindow") {
        Ok(win) => win,
        Err(status) if status == kAXErrorAPIDisabled => {
            request_window_access();
            return;
        }
        Err(err) => {
            debug!("window {action:?}: couldn't read {name}'s focused window (AXError {err})");
            return;
        }
    };
    let Some(frame) = get_frame(win.0) else {
        debug!("window {action:?}: couldn't read {name}'s window frame");
        return;
    };
    let screens = screens(mtm);
    let Some(to) = target(action, frame, &screens) else {
        debug!("window {action:?}: nothing to do ({} screen(s))", screens.len());
        return;
    };
    debug!("window {action:?}: {name} {frame:?} -> {to:?}");

    // Some apps animate Accessibility-driven resizes when this is on; turn it off meanwhile.
    let enhanced = copy_attr(app.0, "AXEnhancedUserInterface").is_some_and(|v| v.0 == unsafe { kCFBooleanTrue });
    if enhanced {
        set_attr(app.0, "AXEnhancedUserInterface", unsafe { kCFBooleanFalse });
    }
    set_frame(win.0, to);
    if enhanced {
        set_attr(app.0, "AXEnhancedUserInterface", unsafe { kCFBooleanTrue });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Rect = Rect { x: 0.0, y: 25.0, w: 1512.0, h: 920.0 };
    const B: Rect = Rect { x: 1512.0, y: -200.0, w: 2560.0, h: 1415.0 };

    #[test]
    fn finder_needs_a_real_window() {
        assert!(!finder_window("AXStandardWindow", ""));
        assert!(!finder_window("AXUnknown", "Desktop"));
        assert!(finder_window("AXStandardWindow", "Documents"));
    }

    #[test]
    fn halves_and_full() {
        let w = Rect { x: 100.0, y: 100.0, w: 500.0, h: 400.0 };
        assert_eq!(target(Win::Full, w, &[A, B]), Some(A));
        assert_eq!(target(Win::Left, w, &[A, B]), Some(Rect { w: 756.0, ..A }));
        assert_eq!(target(Win::Right, w, &[A, B]), Some(Rect { x: 756.0, w: 756.0, ..A }));
    }

    #[test]
    fn next_screen() {
        assert_eq!(target(Win::Next, A, &[A, B]), Some(B));
        assert_eq!(target(Win::Next, B, &[A, B]), Some(A));
        assert_eq!(target(Win::Next, A, &[A]), None);
    }
}
