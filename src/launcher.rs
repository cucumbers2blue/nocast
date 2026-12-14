mod input;
mod state;
mod view;
use crate::browser::{self, Chat, Tab};
use crate::config::{Action, CMD, CTRL, Mode, OPT, SHIFT};
use crate::search::{self, Desktop, Entry, Icon, Target};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;
use state::{Movement, State};
use std::cell::{Cell, OnceCell, RefCell};
use std::ptr::{NonNull, null_mut};
pub use view::init;

const TAB_ROWS: usize = 7;
pub struct Launcher {
    panel: Retained<NSPanel>,
    input: Retained<NSTextField>,
    mode_border: Retained<NSBox>,
    tab_list: Retained<NSView>,
    divider: Retained<NSBox>,
    tab_highlight: Retained<NSBox>,
    tab_rows: Vec<(
        Retained<NSTextField>,
        Retained<NSTextField>,
        Retained<NSImageView>,
    )>,
    icons: RefCell<crate::icons::Icons>,
    shown: Cell<bool>,
    mode: Cell<Mode>,
    chat: Cell<Option<Chat>>,
    state: RefCell<State>,
    tab_scan: Scan,
    window_scan: Scan,
    _observers: RefCell<Vec<Retained<AnyObject>>>,
}

thread_local! {
    static LAUNCHER: OnceCell<Launcher> = const { OnceCell::new() };
}

pub fn with<R>(f: impl FnOnce(&Launcher) -> R) -> Option<R> {
    LAUNCHER.with(|l| l.get().map(f))
}

/// Deliver one completed background operation through the main AppKit queue.
pub fn on_main(f: impl FnOnce() + Send + 'static) {
    dispatch2::DispatchQueue::main().exec_async(f);
}

impl Launcher {
    /// Toggle the active mode or switch to a different one.
    pub fn toggle(&self, mode: Mode) {
        if self.shown.get() && self.mode.get() == mode {
            self.hide()
        } else {
            self.show(mode)
        }
    }

    pub fn hide(&self) {
        if self.shown.replace(false) {
            self.panel.orderOut(None);
            self.panel.makeFirstResponder(None);
            self.input.setStringValue(&NSString::new());
        }
    }

    pub fn config_changed(&self) {
        *self.state.borrow_mut() = State::default();
        if self.shown.get() {
            self.hide();
        }
        self.refresh(false);
    }

    // Independent queues keep a slow browser from blocking the app list.
    pub fn refresh(&self, prompt: bool) {
        self.refresh_tabs(prompt);
        self.refresh_windows(prompt);
    }

    fn refresh_tabs(&self, prompt: bool) {
        if !self.tab_scan.begin(prompt) {
            return;
        }
        let b = crate::with_config(|c| c.browser);
        browser::enqueue(move || {
            let tabs = browser::tabs(b, prompt);
            on_main(move || {
                with(|l| {
                    if let Some(next) = l.tab_scan.finish() {
                        return l.refresh_tabs(next && l.apps_visible());
                    }
                    if !prompt {
                        log!(
                            "initial {b} tab scan: {}",
                            tabs.as_ref()
                                .map_or_else(|| "unavailable".into(), |v| v.len().to_string())
                        );
                    }
                    if prompt && tabs.is_none() {
                        log!("unable to list {b} tabs, check Automation access");
                    }
                    l.publish(|s| s.tabs = tabs.unwrap_or_default());
                });
            });
        });
    }

    fn refresh_windows(&self, prompt: bool) {
        if !self.window_scan.begin(prompt) {
            return;
        }
        let b = crate::with_config(|c| c.browser);
        let mut desktop = Desktop::current();
        static SCAN: std::sync::LazyLock<dispatch2::DispatchRetained<dispatch2::DispatchQueue>> =
            std::sync::LazyLock::new(|| dispatch2::DispatchQueue::new("nocast.windows", None));
        SCAN.exec_async(move || {
            objc2::rc::autoreleasepool(|_| desktop.scan(b.id()));
            on_main(move || {
                with(|l| {
                    if let Some(next) = l.window_scan.finish() {
                        return l.refresh_windows(next && l.apps_visible());
                    }
                    if prompt && desktop.denied && l.apps_visible() {
                        crate::windows::request_window_access();
                    }
                    l.publish(|s| s.desktop = desktop);
                });
            });
        });
    }

    fn apps_visible(&self) -> bool {
        self.shown.get() && self.mode.get() == Mode::Apps
    }

    fn publish(&self, update: impl FnOnce(&mut State)) {
        let visible = self.apps_visible();
        let mut state = self.state.borrow_mut();
        if visible && state.navigated {
            return;
        }
        update(&mut state);
        state.rebuild();
        drop(state);
        if visible {
            self.render();
        }
    }
}

// Main thread only. A burst queues at most one follow-up per source.
// A pending request supersedes the in-flight snapshot, e.g. after a close.
#[derive(Default)]
struct Scan {
    busy: Cell<bool>,
    pending: Cell<Option<bool>>,
}

impl Scan {
    fn begin(&self, prompt: bool) -> bool {
        if self.busy.replace(true) {
            self.pending.set(Some(prompt));
            return false;
        }
        true
    }

    fn finish(&self) -> Option<bool> {
        self.busy.set(false);
        self.pending.take()
    }
}

#[test]
fn bursts_queue_only_the_latest_refresh_per_source() {
    let tabs = Scan::default();
    let windows = Scan::default();
    assert!(tabs.begin(false));
    for _ in 0..100 {
        assert!(!tabs.begin(true));
    }
    assert!(windows.begin(true));
    assert_eq!(windows.finish(), None);
    assert_eq!(tabs.finish(), Some(true));
    assert!(tabs.begin(true));
    assert!(!tabs.begin(true));
    assert!(!tabs.begin(false)); // config reload cancels the prompt
    assert_eq!(tabs.finish(), Some(false));
    assert!(tabs.begin(false));
    assert_eq!(tabs.finish(), None);
}
