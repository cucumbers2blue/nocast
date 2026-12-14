// nocast: a tiny app launcher and window manager for macOS.
//
// macOS dispatches the registered shortcuts to the main thread.

#[macro_use]
mod log;
mod browser;
mod config;
mod events;
mod ffi;
mod hotkeys;
mod icons;
mod launcher;
mod search;
mod watch;
mod windows;

use config::{Action, Config};
use objc2::{define_class, MainThreadMarker, MainThreadOnly};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::NSApplicationDelegate;
use objc2_foundation::{NSObject, NSObjectProtocol};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSError, NSString, NSURL};
use std::path::Path;
use std::cell::RefCell;

// All shortcuts and config changes arrive on the main queue.
thread_local! {
    static CONFIG: RefCell<Config> = RefCell::new(Config::default());
}

pub fn with_config<R>(f: impl FnOnce(&Config) -> R) -> R {
    CONFIG.with_borrow(f)
}

fn reload_config() {
    let Some(text) = watch::read_config() else { return };
    let cfg = Config::parse(&text);
    log::DEBUG.store(cfg.debug, std::sync::atomic::Ordering::Relaxed);
    debug!("config loaded: launcher {:?}, {} window hotkeys, browser {}", cfg.launcher, cfg.win.len(), cfg.browser);
    for a in &cfg.apps {
        debug!("  {:<20} {:?}", a.name, a.hotkey);
    }
    hotkeys::update(&cfg);
    CONFIG.set(cfg);
    launcher::with(|l| l.config_changed());
}

// ---- actions (main thread) ----

fn run_action(action: Action) {
    let mtm = MainThreadMarker::new().expect("main thread");
    match action {
        Action::Panel(mode) => { launcher::with(|l| l.toggle(mode)); }
        Action::App(i) => {
            launcher::with(|l| l.hide());
            open_app(i, true);
        }
        Action::Win(w) => windows::run(w, mtm),
    }
}

/// Opens (or focuses) an app or website. With `toggle`, hides an app that's already in front.
pub fn open_app(i: usize, toggle: bool) {
    let Some((path, name, url)) =
        with_config(|c| c.apps.get(i).map(|a| (a.path.clone(), a.name.clone(), a.url.clone())))
    else {
        return;
    };
    debug!("open {name}: {}", url.clone().or_else(|| path.as_ref().map(|p| p.display().to_string())).unwrap_or("resolving by name".into()));
    if let Some(url) = url {
        browser::open(&url, with_config(|c| c.browser));
        return;
    }
    let ws = NSWorkspace::sharedWorkspace();
    let Some(path) = path else {
        // Not found in the usual folders; ask macOS to find it by name.
        open_by_name(name);
        return;
    };
    if toggle
        && let Some(front) = ws.frontmostApplication()
        && let Some(front_path) = front.bundleURL().and_then(|u| u.path())
        && same_file(Path::new(&front_path.to_string()), &path)
    {
        debug!("{name} is in front: hiding it");
        front.hide();
        return;
    }
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let done = block2::RcBlock::new(move |_: *mut NSRunningApplication, err: *mut NSError| {
        if let Some(err) = unsafe { err.as_ref() } {
            log!("could not open {name}: {}", err.localizedDescription());
            open_by_name(name.clone());
        }
    });
    ws.openApplicationAtURL_configuration_completionHandler(&url, &NSWorkspaceOpenConfiguration::configuration(), Some(&done));
}

fn activate(pid: i32) {
    if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
        if app.isHidden() { app.unhide(); }
        #[allow(deprecated)]
        app.activateWithOptions(objc2_app_kit::NSApplicationActivationOptions::ActivateIgnoringOtherApps);
    }
}

fn open_by_name(name: String) {
    launcher::on_main(move || {
        let ws = NSWorkspace::sharedWorkspace();
        #[allow(deprecated)]
        if let Some(path) = ws.fullPathForApplication(&NSString::from_str(&name)) {
            ws.openApplicationAtURL_configuration_completionHandler(
                &NSURL::fileURLWithPath(&path), &NSWorkspaceOpenConfiguration::configuration(), None);
        } else { log!("app not found: {name}"); }
    });
}

/// Use the user's plain-text editor, even if .conf is associated with another app.
pub fn open_config() {
    let path = config::ensure();
    let file = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let txt = NSURL::fileURLWithPath(&NSString::from_str(&path.with_extension("txt").to_string_lossy()));
    let ws = NSWorkspace::sharedWorkspace();
    if let Some(editor) = ws.URLForApplicationToOpenURL(&txt)
        .or_else(|| ws.URLForApplicationWithBundleIdentifier(&NSString::from_str("com.apple.TextEdit"))) {
        ws.openURLs_withApplicationAtURL_configuration_completionHandler(
            &objc2_foundation::NSArray::from_slice(&[&*file]), &editor, &NSWorkspaceOpenConfiguration::configuration(), None);
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

// ---- startup ----

// Opening the running app from Finder also brings up its search panel.
define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    struct AppDelegate;

    unsafe impl NSObjectProtocol for AppDelegate {}
    unsafe impl NSApplicationDelegate for AppDelegate {
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, _: &NSApplication, visible: bool) -> bool {
            if !visible { run_action(Action::Panel(config::Mode::Apps)); }
            false
        }
    }
);

fn main() {
    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory); // no Dock icon
    let delegate: objc2::rc::Retained<AppDelegate> = unsafe { objc2::msg_send![AppDelegate::alloc(mtm), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    launcher::init(mtm);

    if hotkeys::init() {
        reload_config();
        log!(
            "nocast {} started ({} global hotkeys registered)",
            option_env!("NOCAST_VERSION").unwrap_or("dev"),
            hotkeys::registered_count()
        );
    }

    app.run();
}
