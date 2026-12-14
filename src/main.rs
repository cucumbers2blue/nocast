// nocast: a tiny app launcher and window manager for macOS.
//
// macOS dispatches the registered shortcuts to the main thread.

#[macro_use]
mod log;
mod browser;
mod config;
mod ffi;
mod hotkeys;
mod icons;
mod launcher;
mod search;
mod windows;

use config::{Action, Browser, Config};
use objc2::{define_class, MainThreadMarker, MainThreadOnly};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::NSApplicationDelegate;
use objc2_foundation::{NSObject, NSObjectProtocol};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSError, NSString, NSTimer, NSURL};
use std::path::Path;
use std::ptr::NonNull;
use std::sync::{Mutex, RwLock};
use std::time::SystemTime;

static CONFIG: RwLock<Config> = RwLock::new(Config {
    launcher: None,
    youtube: None,
    browser_tabs: None,
    apps: Vec::new(),
    win: Vec::new(),
    debug: false,
    browser: Browser::Safari,
});
static MTIME: Mutex<Option<SystemTime>> = Mutex::new(None);

pub fn with_config<R>(f: impl FnOnce(&Config) -> R) -> R {
    f(&CONFIG.read().unwrap_or_else(|e| e.into_inner()))
}

/// Re-reads the config when it changes and updates the registered shortcuts.
fn reload_config() {
    let path = config::ensure();
    let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    let mut last = MTIME.lock().unwrap_or_else(|e| e.into_inner());
    if *last == mtime && mtime.is_some() {
        return;
    }
    *last = mtime;
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let cfg = Config::parse(&text);
    log::DEBUG.store(cfg.debug, std::sync::atomic::Ordering::Relaxed);
    debug!("config loaded: launcher {:?}, {} window hotkeys, browser {}", cfg.launcher, cfg.win.len(), cfg.browser);
    for a in &cfg.apps {
        let target = a.url.clone().or_else(|| a.path.as_ref().map(|p| p.display().to_string()));
        debug!("  {:<20} {:<50} {:?}", a.name, target.unwrap_or("NOT FOUND".into()), a.hotkey);
    }
    hotkeys::update(&cfg);
    *CONFIG.write().unwrap_or_else(|e| e.into_inner()) = cfg;
}

// ---- actions (main thread) ----

fn run_action(action: Action) {
    let mtm = MainThreadMarker::new().expect("main thread");
    match action {
        Action::Launcher => {
            launcher::with(|l| l.toggle(launcher::Mode::Apps));
        }
        Action::BrowserTabs => {
            launcher::with(|l| l.toggle(launcher::Mode::Switcher));
        }
        Action::YouTube => {
            launcher::with(|l| l.toggle(launcher::Mode::YouTube));
        }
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
    debug!("open {name}: {}", url.clone().or_else(|| path.as_ref().map(|p| p.display().to_string())).unwrap_or("not found, trying open -a".into()));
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

fn open_by_name(name: String) {
    std::thread::spawn(move || {
        match std::process::Command::new("/usr/bin/open").args(["-a", &name]).output() {
            Ok(out) if !out.status.success() => {
                log!("open -a {name}: {}", String::from_utf8_lossy(&out.stderr).trim())
            }
            Err(e) => log!("open -a {name}: {e}"),
            _ => {}
        }
    });
}

/// Opens the config file in the default text editor. Creates it first if it's missing.
pub fn open_config() {
    let path = config::ensure();
    let path_str = path.to_string_lossy().to_string();
    debug!("open config: {path_str}");
    std::thread::spawn(move || {
        match std::process::Command::new("/usr/bin/open").args(["-t", &path_str]).output() {
            Ok(out) if !out.status.success() => {
                log!("open -t {path_str}: {}", String::from_utf8_lossy(&out.stderr).trim())
            }
            Err(e) => log!("open -t {path_str}: {e}"),
            _ => {}
        }
    });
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
            if !visible { run_action(Action::Launcher); }
            false
        }
    }
);

fn main() {
    let mtm = MainThreadMarker::new().expect("main thread");
    // NSAppleScript requires a main thread. Enumerate tabs in a short-lived
    // copy of this executable so a busy browser cannot block the search panel.
    if let Some(arg) = std::env::args().nth(1)
        && matches!(arg.as_str(), "--list-tabs" | "--cached-tabs")
    {
        let browser = match std::env::args().nth(2).as_deref() {
            Some("Safari") => Browser::Safari,
            Some("Google Chrome") => Browser::Chrome,
            Some("Helium") => Browser::Helium,
            _ => std::process::exit(2),
        };
        let tabs = browser::open_tabs(browser, arg == "--list-tabs");
        if serde_json::to_writer(std::io::stdout().lock(), &tabs).is_err() {
            std::process::exit(1);
        }
        return;
    }
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory); // no Dock icon
    let delegate: objc2::rc::Retained<AppDelegate> = unsafe { objc2::msg_send![AppDelegate::alloc(mtm), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    launcher::init(mtm);

    if hotkeys::init() {
        reload_config();
        launcher::with(|l| l.refresh_switcher(false));
        let reload = block2::RcBlock::new(|_: NonNull<NSTimer>| reload_config());
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.25, true, &reload) };
        log!(
            "nocast {} started ({} global hotkeys registered)",
            option_env!("NOCAST_VERSION").unwrap_or("dev"),
            hotkeys::registered_count()
        );
    }

    app.run();
}
