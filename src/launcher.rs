use crate::browser::{OpenTabs, TabAction};
use crate::config::{Action, Browser, Mode};
use crate::search::{self, Entry, Target};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::ptr::{null_mut, NonNull};

const W: f64 = 560.0;
const H: f64 = 58.0;
const FONT: f64 = 22.0;
const TAB_ROWS: usize = 7;
const TAB_ROW_HEIGHT: f64 = 32.0;
const TAB_INSET: f64 = 12.0;
const TAB_LABEL_INSET: f64 = 10.0;
const TAB_SHORTCUT_WIDTH: f64 = 70.0;

/// The window's own corner radius, so the mode border follows the panel's edge.
fn corner_radius() -> f64 {
    if NSProcessInfo::processInfo().operatingSystemVersion().majorVersion >= 26 { 16.0 } else { 10.0 }
}

pub struct Launcher {
    panel: Retained<NSPanel>,
    query_label: Retained<NSTextField>,
    input: Retained<NSTextField>,
    mode_border: Retained<NSBox>,
    tab_list: Retained<NSView>,
    loading: Cell<Option<Browser>>,
    switch_cache: RefCell<Option<State>>,
    refreshing: Cell<Option<Browser>>,
    revision: Cell<u64>,
    icons: RefCell<crate::icons::Icons>,
    divider: Retained<NSBox>,
    tab_highlight: Retained<NSBox>,
    tab_rows: Vec<(Retained<NSTextField>, Retained<NSTextField>, Retained<NSImageView>)>,
    shown: Cell<bool>,
    mode: Cell<Mode>,
    state: RefCell<State>,
    _observers: RefCell<Vec<Retained<AnyObject>>>,
}

#[derive(Clone, Default)]
struct State {
    query: String,
    sel: usize,
    matches: Vec<usize>,
    browser: Browser,
    entries: Rc<Vec<Entry>>,
    navigated: bool,
    browsing: bool,
    windows: Rc<Vec<crate::windows::OpenWindow>>,
    browser_tabs: Option<Rc<OpenTabs>>,
}

impl State {
    // Re-score only on edits and data changes, never while moving the highlight.
    fn rank_apps(&mut self) {
        self.matches = if is_config_query(&self.query) { vec![] }
            else { search::matches(&self.entries, &self.query) };
    }

    fn visible(&self) -> &[usize] {
        if self.query.is_empty() && !self.browsing { return &[]; }
        let start = self.sel.saturating_sub(TAB_ROWS - 1);
        &self.matches[start..(start + TAB_ROWS).min(self.matches.len())]
    }

    fn edit(&mut self) {
        self.sel = 0;
        self.navigated = false;
        self.rank_apps();
    }
}

thread_local! {
    static LAUNCHER: OnceCell<Launcher> = const { OnceCell::new() };
}

/// In the normal launcher, "?" (ignoring spaces) opens the config file.
fn is_config_query(query: &str) -> bool {
    query.trim() == "?"
}

pub fn init(mtm: MainThreadMarker) {
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::FullSizeContentView
        | NSWindowStyleMask::NonactivatingPanel;
    let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(W, H));
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        rect,
        style,
        NSBackingStoreType::Buffered,
        false,
    );
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setFloatingPanel(true);
    panel.setLevel(101); // above menus, like Spotlight
    panel.setHidesOnDeactivate(false);
    panel.setBecomesKeyOnlyIfNeeded(false);
    panel.setTitlebarAppearsTransparent(true);
    panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    panel.setMovable(false);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::MoveToActiveSpace
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    for b in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton] {
        if let Some(b) = panel.standardWindowButton(b) {
            b.setHidden(true);
        }
    }

    let content = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), rect);
    content.setMaterial(NSVisualEffectMaterial::Popover);
    content.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    content.setState(NSVisualEffectState::Active);
    panel.setContentView(Some(&content));

    let query_label = NSTextField::labelWithString(&NSString::new(), mtm);
    query_label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    query_label.setFrame(NSRect::new(NSPoint::new(20.0, (H - 28.0) / 2.0), NSSize::new(W - 40.0, 28.0)));
    content.addSubview(&query_label);

    let resize = NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable;
    let tab_list = NSView::initWithFrame(NSView::alloc(mtm), rect);
    tab_list.setAutoresizingMask(resize);
    tab_list.setHidden(true);
    content.addSubview(&tab_list);
    let tab_highlight = NSBox::initWithFrame(NSBox::alloc(mtm), NSRect::ZERO);
    tab_highlight.setBoxType(NSBoxType::Custom);
    tab_highlight.setTitlePosition(NSTitlePosition::NoTitle);
    tab_highlight.setBorderWidth(0.0);
    tab_highlight.setCornerRadius(6.0);
    tab_highlight.setFillColor(&NSColor::systemBlueColor().colorWithAlphaComponent(0.17));
    tab_list.addSubview(&tab_highlight);
    let divider = NSBox::initWithFrame(NSBox::alloc(mtm), NSRect::ZERO);
    divider.setBoxType(NSBoxType::Separator);
    divider.setHidden(true);
    tab_list.addSubview(&divider);
    let tab_rows = (0..TAB_ROWS).map(|_| {
        let title = NSTextField::labelWithString(&NSString::new(), mtm);
        title.setFont(Some(&NSFont::systemFontOfSize(15.0)));
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        tab_list.addSubview(&title);
        let number = NSTextField::labelWithString(&NSString::new(), mtm);
        number.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        number.setTextColor(Some(&NSColor::secondaryLabelColor()));
        number.setAlignment(NSTextAlignment::Right);
        tab_list.addSubview(&number);
        let icon = NSImageView::initWithFrame(NSImageView::alloc(mtm), NSRect::ZERO);
        icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        tab_list.addSubview(&icon);
        (title, number, icon)
    }).collect();

    let mode_border = NSBox::initWithFrame(NSBox::alloc(mtm), rect);
    mode_border.setAutoresizingMask(resize);
    mode_border.setBoxType(NSBoxType::Custom);
    mode_border.setTitlePosition(NSTitlePosition::NoTitle);
    mode_border.setFillColor(&NSColor::clearColor());
    mode_border.setBorderWidth(1.5);
    mode_border.setCornerRadius(corner_radius());
    mode_border.setWantsLayer(true);
    mode_border.setHidden(true);
    content.addSubview(&mode_border);

    // A native field handles text editing, selection and long addresses. Place
    // it above the decorative border so clicks reach the field editor.
    let input = NSTextField::textFieldWithString(&NSString::new(), mtm);
    input.setBezeled(false);
    input.setBordered(false);
    input.setDrawsBackground(false);
    input.setUsesSingleLineMode(true);
    input.setFocusRingType(NSFocusRingType::None);
    input.setFont(Some(&NSFont::systemFontOfSize_weight(FONT, unsafe { NSFontWeightLight })));
    input.setHidden(true);
    content.addSubview(&input);

    let launcher = Launcher {
        input,
        panel,
        query_label,
        mode_border,
        tab_list,
        loading: Cell::new(None),
        switch_cache: RefCell::new(None),
        refreshing: Cell::new(None),
        revision: Cell::new(0),
        icons: RefCell::new(crate::icons::Icons::new()),
        divider,
        tab_highlight,
        tab_rows,
        shown: Cell::new(false),
        mode: Cell::new(Mode::Apps),
        state: RefCell::new(State::default()),
        _observers: RefCell::new(vec![]),
    };

    // Typing goes through here while the panel is open.
    let monitor = block2::RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
        let ev = unsafe { event.as_ref() };
        if with(|l| l.on_key(ev)) == Some(true) { null_mut() } else { event.as_ptr() }
    });
    let m = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &monitor) };

    // Click elsewhere: close.
    let on_resign = block2::RcBlock::new(|_: NonNull<NSNotification>| {
        with(|l| l.hide());
    });
    let o = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSWindowDidResignKeyNotification),
            Some(&launcher.panel),
            None,
            &on_resign,
        )
    };
    {
        let mut obs = launcher._observers.borrow_mut();
        obs.extend(m);
        let o: Retained<AnyObject> = o.into();
        obs.push(o);
    }
    LAUNCHER.with(|l| {
        let _ = l.set(launcher);
    });
}

pub fn with<R>(f: impl FnOnce(&Launcher) -> R) -> Option<R> {
    LAUNCHER.with(|l| l.get().map(f))
}

/// Deliver one completed background operation through the main AppKit queue.
pub fn on_main(f: impl FnOnce() + Send + 'static) {
    dispatch2::DispatchQueue::main().exec_async(f);
}

fn read_pages(browser: Browser, prompt: bool) -> Option<OpenTabs> {
    let flag = if prompt { "--list-tabs" } else { "--cached-tabs" };
    let output = std::process::Command::new(std::env::current_exe().ok()?)
        .args([flag, &browser.to_string()]).stderr(std::process::Stdio::inherit()).output().ok()?;
    if !output.status.success() { return None; }
    serde_json::from_slice::<Option<OpenTabs>>(&output.stdout).ok().flatten()
}

impl Launcher {
    /// Toggle the active mode or switch to a different one.
    pub fn toggle(&self, mode: Mode) {
        if self.shown.get() && self.mode.get() == mode { self.hide() } else { self.show(mode) }
    }

    fn show(&self, mode: Mode) {
        self.mode.set(mode);
        let browser = crate::with_config(|c| c.browser);
        self.panel.makeFirstResponder(None);
        self.input.setStringValue(&NSString::new());
        let prompt = match mode {
            Mode::Url => Some("Go to URL"),
            Mode::YouTube => Some("Search YouTube"),
            _ => None,
        };
        self.input.setHidden(prompt.is_none());
        self.mode_border.setHidden(mode == Mode::Apps);
        self.mode_border.setShadow(None);
        match mode {
            Mode::Url => {
                let green = NSColor::systemGreenColor();
                let glow = NSShadow::new();
                glow.setShadowColor(Some(&green.colorWithAlphaComponent(0.95)));
                glow.setShadowOffset(NSSize::new(0.0, 0.0));
                glow.setShadowBlurRadius(7.0);
                self.mode_border.setBorderColor(&green);
                self.mode_border.setShadow(Some(&glow));
            }
            Mode::YouTube => self.mode_border.setBorderColor(&NSColor::systemRedColor()),
            Mode::Switcher => self.mode_border.setBorderColor(&NSColor::systemBlueColor()),
            Mode::Apps => {}
        }
        if let Some(prompt) = prompt {
            // No tab enumeration, ranking or list layout for either input bar.
            self.set_height(H);
            self.query_label.setHidden(true);
            self.tab_list.setHidden(true);
            self.input.setPlaceholderString(Some(&NSString::from_str(prompt)));
            center_label(&self.input, 18.0, W - 36.0, H / 2.0);
        } else {
            let state = if mode == Mode::Switcher {
                self.switch_cache.borrow().as_ref().filter(|s| s.browser == browser).cloned()
                    .unwrap_or_else(|| {
                        let entries = search::apps(None);
                        let matches = search::switcher_order(&entries);
                        State { browser, browsing: true, matches, entries: Rc::new(entries), ..State::default() }
                    })
            } else {
                let entries = crate::with_config(|cfg| search::apps(Some(cfg)));
                let mut state = State { browser, entries: Rc::new(entries), ..State::default() };
                state.rank_apps();
                state
            };
            *self.state.borrow_mut() = state;
            self.render();
        }
        let mtm = self.panel.mtm();
        let mouse = NSEvent::mouseLocation();
        let screens = NSScreen::screens(mtm);
        let screen = screens
            .iter()
            .find(|s| {
                let f = s.frame();
                mouse.x >= f.origin.x && mouse.x < f.origin.x + f.size.width
                    && mouse.y >= f.origin.y && mouse.y < f.origin.y + f.size.height
            })
            .or_else(|| screens.firstObject());
        if let Some(screen) = screen {
            let height = self.panel.frame().size.height;
            let f = screen.frame();
            let x = f.origin.x + ((f.size.width - W) / 2.0).round();
            let y = f.origin.y + f.size.height * 0.72 - height;
            self.panel.setFrame_display(NSRect::new(NSPoint::new(x, y), NSSize::new(W, height)), false);
        }
        self.shown.set(true);
        self.panel.makeKeyAndOrderFront(None);
        if prompt.is_some() {
            self.panel.makeFirstResponder(Some(&self.input));
            // macOS smart punctuation can silently change a pasted or typed URL.
            if let Some(editor) = self.input.currentEditor()
                && let Some(view) = editor.downcast_ref::<NSTextView>()
            {
                view.setAutomaticQuoteSubstitutionEnabled(false);
                view.setAutomaticDashSubstitutionEnabled(false);
                view.setAutomaticTextReplacementEnabled(false);
                view.setAutomaticSpellingCorrectionEnabled(false);
                view.setContinuousSpellCheckingEnabled(false);
            }
        }
        if mode == Mode::Switcher { self.refresh_switcher(true); }
        if mode == Mode::Apps { self.load_pages(browser); }
    }

    fn set_height(&self, height: f64) {
        let mut frame = self.panel.frame();
        if frame.size.height != height {
            let delta = frame.size.height - height;
            frame.origin.y += delta;
            frame.size.height = height;
            self.panel.setFrame_display(frame, false);
        }
    }

    pub fn hide(&self) {
        if self.shown.replace(false) {
            self.panel.orderOut(None);
            self.panel.makeFirstResponder(None);
            self.input.setStringValue(&NSString::new());
        }
    }

    /// Returns true when the key was handled (and should not beep).
    fn on_key(&self, ev: &NSEvent) -> bool {
        if !self.shown.get() {
            return false;
        }
        let flags = ev.modifierFlags();
        // Some input sources deliver shortcuts directly to the key panel.
        // Dispatch panel shortcuts just as the global handler does.
        let mods = flags.bits() as u64 & (crate::config::CMD | crate::config::OPT | crate::config::SHIFT | crate::config::CTRL);
        if mods != 0 && let Some(action @ Action::Panel(_)) =
            crate::with_config(|cfg| cfg.lookup(ev.keyCode(), mods))
        {
            if !ev.isARepeat() { crate::run_action(action); }
            return true;
        }
        if matches!(self.mode.get(), Mode::Url | Mode::YouTube) {
            return self.input_key(ev, mods);
        }
        if self.mode.get() == Mode::Switcher {
            if mods == crate::config::OPT && ev.keyCode() == 51 {
                if !ev.isARepeat() { self.tab_action(TabAction::Close); }
                return true;
            }
            if mods & !crate::config::SHIFT != 0 { return false; }
            let key = ev.charactersIgnoringModifiers().map(|s| s.to_string().to_ascii_lowercase()).unwrap_or_default();
            match (ev.keyCode(), key.as_str()) {
                (53, _) => self.hide(),
                (36 | 76, _) => self.launch_selected(),
                (125 | 48, _) | (_, "j") => self.move_sel(1),
                (126, _) | (_, "k") => self.move_sel(-1),
                (_, "d") if !ev.isARepeat() => self.dismiss_selected(),
                _ => {}
            }
            return true;
        }
        match ev.keyCode() {
            53 => self.hide(),                       // escape
            36 | 76 => self.launch_selected(),       // return, enter
            126 => self.move_sel(-1),                // up: previous match
            125 | 48 => self.move_sel(1),            // down, tab: next match
            51 if flags.contains(NSEventModifierFlags::Option) => {
                if !ev.isARepeat() { self.tab_action(TabAction::Close); }
            }
            51 => {                                  // delete
                let mut s = self.state.borrow_mut();
                if flags.contains(NSEventModifierFlags::Command) { s.query.clear() } else { s.query.pop(); }
                s.edit();
                drop(s);
                self.render();
            }
            _ if flags.intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control) => {
                return false;
            }
            _ => {
                let typed = ev.characters().map(|c| c.to_string()).unwrap_or_default();
                let typed: String = typed.chars().filter(|c| !c.is_control()).collect();
                if !typed.is_empty() {
                    let mut s = self.state.borrow_mut();
                    s.query.push_str(&typed);
                    s.edit();
                    drop(s);
                    self.render();
                }
            }
        }
        true
    }

    fn input_key(&self, ev: &NSEvent, mods: u64) -> bool {
        let Some(editor) = self.input.currentEditor() else {
            if ev.keyCode() == 53 { self.hide(); return true; }
            return false;
        };
        // Accessory apps have no Edit menu to dispatch the standard shortcuts.
        if mods == crate::config::CMD {
            // SAFETY: these standard editing actions accept a nil sender.
            unsafe {
                match ev.keyCode() {
                    0 => editor.selectAll(None),
                    7 => editor.cut(None),
                    8 => editor.copy(None),
                    9 => editor.paste(None),
                    _ => return false,
                }
            }
            return true;
        }
        if let Some(view) = editor.downcast_ref::<NSTextView>()
            && NSTextInputClient::hasMarkedText(view) { return false; }
        match ev.keyCode() {
            53 => self.hide(),
            48 => {} // Keep focus in this single-field panel.
            36 | 76 => {
                let text = editor.string().to_string();
                let text = text.trim();
                let browser = crate::with_config(|c| c.browser);
                if text.is_empty() {
                    self.hide();
                } else if self.mode.get() == Mode::YouTube {
                    self.hide();
                    crate::browser::search_youtube(text, browser);
                } else if crate::browser::go_to_url(text, browser) {
                    self.hide();
                } else {
                    NSBeep();
                }
            }
            _ => return false,
        }
        true
    }

    // Publish a complete snapshot in one step. Reopening uses the previous snapshot
    // immediately. Once navigation begins its targets stay fixed until dismissal.
    pub fn refresh_switcher(&self, prompt: bool) {
        let browser = crate::with_config(|c| c.browser);
        if self.refreshing.get() == Some(browser) { return; }
        self.refreshing.set(Some(browser));
        let revision = self.revision.get();
        let mut entries = search::apps(None);
        std::thread::spawn(move || {
            let pages = std::thread::spawn(move || read_pages(browser, prompt));
            let mut windows = Vec::new();
            let mut denied = false;
            let mut window_entries = vec![];
            for app in &entries {
                let Target::Running(pid) = app.target else { continue };
                match objc2::rc::autoreleasepool(|_| crate::windows::list(pid, &app.title)) {
                    Ok(found) => for window in found {
                        window_entries.push(search::window(&window.title, &app.title, windows.len()));
                        windows.push(window);
                    },
                    Err(crate::ffi::kAXErrorAPIDisabled) => denied = true,
                    Err(_) => {}
                }
            }
            entries.extend(window_entries);
            let tabs = pages.join().ok().flatten();
            on_main(move || {
                with(|l| {
                    if l.refreshing.get() != Some(browser) || l.revision.get() != revision { return; }
                    l.refreshing.set(None);
                    let present = l.shown.get() && l.mode.get() == Mode::Switcher && l.state.borrow().browser == browser;
                    let retry = present && !prompt && tabs.is_none();
                    if let Some(tabs) = &tabs { entries.extend(search::pages(tabs, true)); }
                    let matches = search::switcher_order(&entries);
                    let mut snapshot = State { browser, entries: Rc::new(entries), matches, browsing: true, browser_tabs: tabs.map(Rc::new),
                        windows: Rc::new(windows), ..State::default() };
                    if present && !l.state.borrow().navigated {
                        snapshot.sel = l.state.borrow().sel.min(snapshot.matches.len().saturating_sub(1));
                        *l.state.borrow_mut() = snapshot.clone();
                        snapshot.sel = 0;
                        l.render();
                    }
                    *l.switch_cache.borrow_mut() = Some(snapshot);
                    if present && denied && prompt { crate::windows::request_window_access(); }
                    if retry { l.refresh_switcher(true); }
                });
            });
        });
    }

    pub fn icon_loaded(&self, site: String, data: Option<Vec<u8>>) {
        let mut icons = self.icons.borrow_mut();
        let image = icons.store(site.clone(), data);
        if !self.shown.get() || self.mode.get() != Mode::Switcher { return; }
        let state = self.state.borrow();
        for (&index, (_, _, icon)) in state.visible().iter().zip(&self.tab_rows) {
            if state.entries[index].site.as_ref() == Some(&site) {
                icon.setImage(image.as_deref());
            }
        }
    }

    fn load_pages(&self, browser: Browser) {
        if self.loading.get() == Some(browser) { return; }
        self.loading.set(Some(browser));
        std::thread::spawn(move || {
            let tabs = read_pages(browser, true);
            on_main(move || { with(|l| l.pages_loaded(browser, tabs)); });
        });
    }

    fn pages_loaded(&self, browser: Browser, tabs: Option<OpenTabs>) {
        if self.loading.get() != Some(browser) { return; }
        self.loading.set(None);
        if !self.shown.get() || self.mode.get() != Mode::Apps { return; }
        let mut s = self.state.borrow_mut();
        if s.browser != browser { return; }
        let selected = s.navigated.then(|| s.matches.get(s.sel).copied()).flatten()
            .map(|index| s.entries[index].target);
        let entries = Rc::make_mut(&mut s.entries);
        entries.retain(|entry| !matches!(entry.target, Target::Page(_)));
        if let Some(tabs) = &tabs { entries.extend(search::pages(tabs, false)); }
        s.browser_tabs = tabs.map(Rc::new);
        s.rank_apps();
        s.sel = selected.and_then(|t| s.matches.iter().position(|i| s.entries[*i].target == t)).unwrap_or(0);
        drop(s);
        self.render();
    }

    fn invalidate_switcher(&self) {
        // A snapshot started before the action may still contain the closed item.
        self.revision.set(self.revision.get().wrapping_add(1));
        self.refreshing.set(None);
        self.switch_cache.borrow_mut().take();
    }

    fn dismiss_selected(&self) {
        let s = self.state.borrow();
        let Some(entry) = s.matches.get(s.sel).map(|i| &s.entries[*i]) else { return };
        match entry.target {
            Target::Page(_) => {
                drop(s);
                self.tab_action(TabAction::Close);
            }
            Target::Running(_) => {
                let app = entry.app.clone();
                drop(s);
                self.invalidate_switcher();
                // Leave the target free to present a normal save/cancel dialog.
                self.hide();
                if let Some(app) = app && !app.isTerminated() && !app.terminate() {
                    log!("the selected app declined the quit request");
                }
            }
            Target::Window(i) => {
                let windows = s.windows.clone();
                drop(s);
                windows[i].close();
                self.invalidate_switcher();
                self.state.borrow_mut().navigated = false;
                self.refresh_switcher(true);
            }
            Target::Configured(_) => {}
        }
    }

    fn tab_action(&self, action: TabAction) {
        let s = self.state.borrow();
        let Some(Target::Page(i)) = s.matches.get(s.sel).map(|i| s.entries[*i].target) else { return };
        if s.query.is_empty() && !s.browsing { return; }
        let browser = s.browser;
        let pages = s.browser_tabs.clone();
        drop(s);
        let success = pages.is_some_and(|pages| pages.act(browser, i, action));
        if success && action == TabAction::Select { self.hide(); }
        else if self.mode.get() == Mode::Switcher {
            self.invalidate_switcher();
            let mut s = self.state.borrow_mut();
            if success && action == TabAction::Close {
                Rc::make_mut(&mut s.entries).retain(|entry| entry.target != Target::Page(i));
                s.matches = search::switcher_order(&s.entries);
            }
            s.navigated = false;
            drop(s);
            self.render();
            self.refresh_switcher(true);
        } else { self.load_pages(browser); }
    }

    fn move_sel(&self, delta: isize) {
        let mut s = self.state.borrow_mut();
        let count = s.matches.len() as isize;
        if count > 0 {
            if s.query.is_empty() && !s.browsing {
                s.browsing = true;
                s.sel = if delta < 0 { count as usize - 1 } else { 0 };
            } else {
                s.sel = (s.sel as isize + delta).rem_euclid(count) as usize;
            }
            s.navigated = true;
        }
        drop(s);
        self.render();
    }

    fn launch_selected(&self) {
        if self.mode.get() == Mode::Apps && is_config_query(&self.state.borrow().query) {
            self.hide();
            debug!("launcher: open config");
            crate::open_config();
            return;
        }
        let target = {
            let s = self.state.borrow();
            if s.query.is_empty() && !s.browsing { return; }
            s.matches.get(s.sel).map(|i| s.entries[*i].target)
        };
        match target {
            Some(Target::Page(_)) => self.tab_action(TabAction::Select),
            Some(Target::Window(index)) => {
                self.hide();
                if !self.state.borrow().windows[index].focus() { self.show(Mode::Switcher); }
            }
            Some(Target::Running(pid)) => {
                self.hide();
                if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
                    #[allow(deprecated)]
                    app.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
                }
            }
            Some(Target::Configured(i)) => { self.hide(); crate::open_app(i, false); }
            None => {}
        }
    }

    fn render(&self) {
        let mut s = self.state.borrow_mut();
        let switcher = self.mode.get() == Mode::Switcher;
        let config = self.mode.get() == Mode::Apps && is_config_query(&s.query);
        s.sel = s.sel.min(s.matches.len().saturating_sub(1));
        let visible = s.visible();
        let empty = !config && visible.is_empty() && (switcher || !s.query.is_empty());
        let rows = visible.len() + usize::from(empty);
        let boundary = if switcher { visible.windows(2).position(|pair|
            matches!(s.entries[pair[0]].target, Target::Page(_)) && !matches!(s.entries[pair[1]].target, Target::Page(_))
        ).map(|i| i + 1) } else { None };
        let gap = if boundary.is_some() { 8.0 } else { 0.0 };
        let list_height = if rows == 0 { 0.0 } else { TAB_INSET + TAB_ROW_HEIGHT * rows as f64 + gap };
        self.set_height(if switcher { TAB_INSET } else { H } + list_height);
        self.query_label.setHidden(switcher);
        self.divider.setHidden(boundary.is_none());
        if let Some(first_app) = boundary {
            let y = list_height - first_app as f64 * TAB_ROW_HEIGHT - gap / 2.0;
            self.divider.setFrame(NSRect::new(NSPoint::new(TAB_INSET, y), NSSize::new(W - 2.0 * TAB_INSET, 1.0)));
        }
        self.tab_list.setHidden(rows == 0);
        self.tab_highlight.setHidden(visible.is_empty());
        for (i, (title, kind, icon)) in self.tab_rows.iter().enumerate() {
            let entry = visible.get(i).map(|j| &s.entries[*j]);
            let empty_label = i == 0 && empty;
            title.setHidden(entry.is_none() && !empty_label);
            kind.setHidden(entry.is_none());
            icon.setHidden(!switcher || entry.is_none());
            if entry.is_none() && !empty_label { continue; }
            let y = list_height - TAB_ROW_HEIGHT * (i + 1) as f64 - if boundary.is_some_and(|b| i >= b) { gap } else { 0.0 };
            let center = y + TAB_ROW_HEIGHT / 2.0;
            let icon_left = TAB_INSET + TAB_LABEL_INSET;
            let left = icon_left + if switcher { 28.0 } else { 0.0 };
            let right = W - icon_left - TAB_SHORTCUT_WIDTH;
            let missing = if switcher { "No open pages or apps" } else if self.loading.get().is_some() { "Searching pages…" } else { "No matches" };
            title.setStringValue(&NSString::from_str(entry.map_or(missing, |e| e.title.as_str())));
            center_label(title, left, right - left - TAB_LABEL_INSET, center);
            if let Some(entry) = entry {
                if switcher {
                    let mut icons = self.icons.borrow_mut();
                    let image = match entry.target {
                        Target::Page(_) => icons.site(entry.site.as_deref()),
                        Target::Running(pid) => icons.app(pid),
                        Target::Window(i) => icons.app(s.windows[i].pid),
                        _ => None,
                    };
                    icon.setImage(image.as_deref());
                    icon.setFrame(NSRect::new(NSPoint::new(icon_left, center - 10.0), NSSize::new(20.0, 20.0)));
                }
                kind.setStringValue(&NSString::from_str(&entry.detail));
                center_label(kind, right, TAB_SHORTCUT_WIDTH, center);
                if i == s.sel.min(TAB_ROWS - 1) {
                    self.tab_highlight.setFrame(NSRect::new(
                        NSPoint::new(TAB_INSET, y + 1.0), NSSize::new(W - 2.0 * TAB_INSET, TAB_ROW_HEIGHT - 2.0),
                    ));
                }
            }
        }
        if switcher { return; }
        let font = NSFont::systemFontOfSize_weight(FONT, unsafe { NSFontWeightLight });
        let (text, color) = if s.query.is_empty() {
            ("Search apps and pages", NSColor::tertiaryLabelColor())
        } else { (s.query.as_str(), NSColor::labelColor()) };
        let label = NSMutableAttributedString::new();
        label.appendAttributedString(&styled(text, &color, &font));
        if config { label.appendAttributedString(&styled("  —  Open config", &NSColor::secondaryLabelColor(), &font)); }
        if !s.query.is_empty()
            && let Some(index) = s.matches.get(s.sel)
        {
            let title = &s.entries[*index].title;
            let typed_len = s.query.chars().count();
            let prefix: String = title.chars().take(typed_len).collect();
            if prefix.to_lowercase() == s.query.to_lowercase() {
                let rest: String = title.chars().skip(typed_len).collect();
                label.appendAttributedString(&styled(&rest, &NSColor::tertiaryLabelColor(), &font));
            }
        }
        self.query_label.setAttributedStringValue(&label);
        center_label(&self.query_label, 20.0, W - 40.0, list_height + H / 2.0);
    }

}

fn center_label(label: &NSTextField, x: f64, width: f64, center_y: f64) {
    let height = label.intrinsicContentSize().height.ceil();
    label.setFrame(NSRect::new(NSPoint::new(x, (center_y - height / 2.0).round()), NSSize::new(width, height)));
}

fn styled(s: &str, color: &NSColor, font: &NSFont) -> Retained<NSAttributedString> {
    let keys: [&NSAttributedStringKey; 2] = unsafe { [NSForegroundColorAttributeName, NSFontAttributeName] };
    let values: [&AnyObject; 2] = [color.as_ref(), font.as_ref()];
    let attrs = NSDictionary::from_slices(&keys, &values);
    unsafe { NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &NSString::from_str(s), Some(&attrs)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_reset_selection_and_config_query_hides_matches() {
        let mut state = State {
            entries: Rc::new(vec![search::window("Travel notes", "Notes", 0), search::window("Tickets", "Mail", 1)]),
            sel: 1, navigated: true, ..State::default()
        };
        state.query = "tickets".into();
        state.edit();
        assert_eq!(state.visible(), [1]);
        assert!(!state.navigated);
        assert_eq!(state.sel, 0);
        state.query = "?".into();
        state.edit();
        assert!(state.matches.is_empty());
        state.query.clear();
        state.edit();
        assert!(state.visible().is_empty());
        state.browsing = true;
        assert_eq!(state.visible(), [0, 1]);
    }

    #[test]
    fn cached_switcher_shares_entries_and_scrolls_to_selection() {
        let state = State {
            entries: Rc::new((0..10).map(|i| search::window("Mail", "Mail", i)).collect()),
            matches: (0..10).collect(), browsing: true, ..State::default()
        };
        let mut reopened = state.clone();
        assert!(Rc::ptr_eq(&state.entries, &reopened.entries));
        reopened.sel = 8;
        assert_eq!(reopened.visible(), [2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(state.visible(), [0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn question_opens_config() {
        assert!(is_config_query("?"));
        assert!(is_config_query("  ? "));
        assert!(!is_config_query(""));
        assert!(!is_config_query("??"));
        assert!(!is_config_query("?foo"));
        assert!(!is_config_query("config"));
    }
}
