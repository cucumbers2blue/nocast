use crate::browser::{self, Chat, Tab};
use crate::config::{Action, Mode, CMD, CTRL, OPT, SHIFT};
use crate::search::{self, Desktop, Entry, Icon, Target};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::{Cell, OnceCell, RefCell};
use std::ptr::{null_mut, NonNull};

const W: f64 = 560.0;
const H: f64 = 58.0;
const FONT: f64 = 22.0;
const TAB_ROWS: usize = 7;
const TAB_ROW_HEIGHT: f64 = 32.0;
const TAB_INSET: f64 = 12.0;
/// The window's own corner radius, so the mode border follows the panel's edge.
fn corner_radius() -> f64 {
    if NSProcessInfo::processInfo().operatingSystemVersion().majorVersion >= 26 { 16.0 } else { 10.0 }
}

pub struct Launcher {
    panel: Retained<NSPanel>,
    input: Retained<NSTextField>,
    mode_border: Retained<NSBox>,
    tab_list: Retained<NSView>,
    divider: Retained<NSBox>,
    tab_highlight: Retained<NSBox>,
    tab_rows: Vec<(Retained<NSTextField>, Retained<NSTextField>, Retained<NSImageView>)>,
    icons: RefCell<crate::icons::Icons>,
    shown: Cell<bool>,
    mode: Cell<Mode>,
    chat: Cell<Option<Chat>>,
    state: RefCell<State>,
    revision: Cell<u64>,
    _observers: RefCell<Vec<Retained<AnyObject>>>,
}

#[derive(Default)]
struct State {
    desktop: Desktop,
    tabs: Vec<Tab>,
    entries: Vec<Entry>,
    query: String,
    address: Option<String>,
    matches: Vec<usize>,
    sel: usize,
    navigated: bool,
}

impl State {
    fn rebuild(&mut self) {
        self.entries = crate::with_config(|cfg| search::build(&self.desktop, &self.tabs, cfg));
        self.rank();
    }

    fn rank(&mut self) {
        self.matches = search::matches(&self.entries, &self.query);
        if self.address.is_some() {
            self.matches.retain(|&i| self.entries[i].configured_address());
        }
        self.sel = 0;
        self.navigated = false;
    }

    fn edit(&mut self, query: String) {
        self.address = browser::address(&query);
        self.query = query;
        self.rank();
    }

    fn visible(&self) -> &[usize] {
        let start = self.sel.saturating_sub(TAB_ROWS - 1);
        &self.matches[start..(start + TAB_ROWS).min(self.matches.len())]
    }

    fn selected(&self) -> Option<Target> {
        self.matches.get(self.sel).map(|&i| self.entries[i].target)
    }

    fn should_ask(&self) -> bool {
        let query = self.query.trim();
        !query.is_empty() && query != "?" && self.address.is_none() && self.matches.is_empty()
    }

    fn step(&mut self, delta: isize) {
        if self.matches.is_empty() { return; }
        self.sel = (self.sel as isize + delta).rem_euclid(self.matches.len() as isize) as usize;
        self.navigated = true;
    }
}

thread_local! {
    static LAUNCHER: OnceCell<Launcher> = const { OnceCell::new() };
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
    mode_border.setBorderColor(&NSColor::systemRedColor());
    content.addSubview(&input);

    // Prepare fonts, backing store and field editor before the first shortcut.
    input.setPlaceholderString(Some(&NSString::from_str("Search apps, enter a URL or ask ChatGPT")));
    center_label(&input, 18.0, W - 36.0, H / 2.0);
    panel.displayIfNeeded();
    // SAFETY: input is the live NSTextField installed in this panel.
    let _ = unsafe { panel.fieldEditor_forObject(true, Some(&input)) };

    let launcher = Launcher {
        input, panel, mode_border, tab_list, divider, tab_highlight, tab_rows,
        icons: RefCell::new(crate::icons::Icons::new()),
        revision: Cell::new(0), shown: Cell::new(false), mode: Cell::new(Mode::Apps), chat: Cell::new(None),
        state: RefCell::new(State::default()), _observers: RefCell::new(vec![]),
    };
    let edited = block2::RcBlock::new(|_: NonNull<NSNotification>| { with(|l| l.edited()); });
    let changes = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSControlTextDidChangeNotification), Some(&launcher.input), None, &edited)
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
        obs.push(changes.into());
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

impl Launcher {
    /// Toggle the active mode or switch to a different one.
    pub fn toggle(&self, mode: Mode) {
        if self.shown.get() && self.mode.get() == mode { self.hide() } else { self.show(mode) }
    }

    fn show(&self, mode: Mode) {
        self.mode.set(mode);
        self.panel.makeFirstResponder(None);
        self.input.setStringValue(&NSString::new());
        let youtube = mode == Mode::YouTube;
        let prompt = if youtube { "Search YouTube" } else { "Search apps, enter a URL or ask ChatGPT" };
        self.input.setPlaceholderString(Some(&NSString::from_str(prompt)));
        self.mode_border.setHidden(!youtube);
        self.state.borrow_mut().edit(String::new());
        self.render();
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
        {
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
        if !youtube {
            // Defer enumeration until AppKit has had a chance to display cached rows.
            on_main(|| { with(|l| {
                if l.shown.get() && l.mode.get() == Mode::Apps { l.refresh(true); }
            }); });
        }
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

    pub fn config_changed(&self) {
        *self.state.borrow_mut() = State::default();
        if self.shown.get() { self.hide(); }
        self.refresh(false);
    }

    // Publish tabs and windows independently. Neither slow browsers nor busy
    // apps can delay first paint. Discard superseded scans and freeze navigation.
    pub fn refresh(&self, prompt: bool) {
        let revision = self.revision.get().wrapping_add(1);
        self.revision.set(revision);
        let b = crate::with_config(|c| c.browser);
        browser::enqueue(move || {
            let tabs = browser::tabs(b, prompt);
            on_main(move || {
                with(|l| {
                    if !prompt { log!("initial {b} tab scan: {}", tabs.as_ref().map_or_else(|| "unavailable".into(), |v| v.len().to_string())); }
                    if prompt && tabs.is_none() { log!("unable to list {b} tabs, check Automation access"); }
                    l.publish(revision, |s| s.tabs = tabs.unwrap_or_default());
                });
            });
        });
        let mut desktop = Desktop::current();
        static SCAN: std::sync::LazyLock<dispatch2::DispatchRetained<dispatch2::DispatchQueue>> =
            std::sync::LazyLock::new(|| dispatch2::DispatchQueue::new("nocast.windows", None));
        SCAN.exec_async(move || {
            objc2::rc::autoreleasepool(|_| desktop.scan(b.id()));
            on_main(move || {
                with(|l| {
                    if prompt && desktop.denied && l.shown.get() && revision == l.revision.get() {
                        crate::windows::request_window_access();
                    }
                    l.publish(revision, |s| s.desktop = desktop);
                });
            });
        });
    }

    fn publish(&self, revision: u64, update: impl FnOnce(&mut State)) {
        if self.revision.get() != revision { return; }
        let visible = self.shown.get() && self.mode.get() == Mode::Apps;
        let mut state = self.state.borrow_mut();
        if visible && state.navigated { return; }
        update(&mut state);
        state.rebuild();
        drop(state);
        if visible { self.render(); }
    }

    pub fn icon_loaded(&self, site: String, bytes: Option<Vec<u8>>, fallback: bool) {
        let Some(image) = self.icons.borrow_mut().store(&site, bytes, fallback) else { return };
        if !self.shown.get() || self.mode.get() != Mode::Apps { return; }
        let state = self.state.borrow();
        for (&i, (_, _, view)) in state.visible().iter().zip(&self.tab_rows) {
            if matches!(&state.entries[i].icon, Icon::Site(origin) if *origin == site) {
                view.setImage(Some(&image));
            }
        }
    }

    fn edited(&self) {
        if !self.shown.get() || self.mode.get() != Mode::Apps { return; }
        self.state.borrow_mut().edit(self.input.stringValue().to_string());
        self.render();
    }

    fn on_key(&self, ev: &NSEvent) -> bool {
        if !self.shown.get() { return false; }
        let mods = ev.modifierFlags().bits() as u64 & (CMD | OPT | CTRL | SHIFT);
        if mods != 0 && let Some(action @ Action::Panel(_)) =
            crate::with_config(|cfg| cfg.lookup(ev.keyCode(), mods)) {
            if !ev.isARepeat() { crate::run_action(action); }
            return true;
        }
        let Some(editor) = self.input.currentEditor() else {
            if ev.keyCode() == 53 { self.hide(); return true; }
            return false;
        };
        if let Some(view) = editor.downcast_ref::<NSTextView>()
            && NSTextInputClient::hasMarkedText(view) { return false; }
        // Accessory apps have no Edit menu. These actions accept nil senders.
        if mods == CMD {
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
        let apps = self.mode.get() == Mode::Apps;
        match ev.keyCode() {
            53 => self.hide(),
            36 | 76 => { if !ev.isARepeat() { self.submit(editor.string().to_string()); } }
            48 | 125 | 126 if apps && mods & !SHIFT == 0 => {
                let back = ev.keyCode() == 126 || (ev.keyCode() == 48 && mods == SHIFT);
                self.state.borrow_mut().step(if back { -1 } else { 1 });
                self.render();
            }
            48 => {}
            code if apps && is_close_shortcut(code, mods) => {
                if !ev.isARepeat() { self.dismiss(mods == CTRL); }
            }
            _ => return false,
        }
        true
    }

    fn submit(&self, text: String) {
        let query = text.trim();
        let browser = crate::with_config(|c| c.browser);
        if self.mode.get() == Mode::YouTube {
            self.hide();
            if !query.is_empty() { browser::search_youtube(query, browser); }
            return;
        }
        if query == "?" { self.hide(); crate::open_config(); return; }
        let mut state = self.state.borrow_mut();
        if text != state.query { state.edit(text); }
        if !state.navigated && let Some(url) = state.address.clone() {
            drop(state);
            self.hide();
            browser::typed(url, browser);
            return;
        }
        if state.should_ask() {
            let question = state.query.trim().to_owned();
            drop(state);
            let chat = Chat::current();
            // A desktop draft must never silently become a web submission.
            if self.chat.get() != Some(chat) {
                self.chat.set(Some(chat));
                self.render();
            } else if chat.open(&question, browser) {
                self.hide();
            } else {
                NSBeep();
            }
            return;
        }
        let target = state.selected();
        drop(state);
        if target.is_none() { NSBeep(); return; }
        self.hide();
        match target {
            Some(Target::Running(pid)) => crate::activate(pid),
            Some(Target::Window(i)) => { self.state.borrow().desktop.windows[i].focus(); }
            Some(Target::Page(i)) => self.state.borrow().tabs[i].clone().perform(browser, false),
            Some(Target::Saved(i)) => crate::open_app(i, false),
            None => {}
        }
    }

    fn dismiss(&self, explicit_close: bool) {
        let mut state = self.state.borrow_mut();
        // Keep Option-Delete safe while editing a typed address.
        if !explicit_close && state.address.is_some() && !state.navigated { return; }
        state.navigated = false;
        match state.selected() {
            Some(Target::Page(i)) => {
                let tab = state.tabs[i].clone();
                drop(state);
                tab.perform(crate::with_config(|c| c.browser), true);
            }
            Some(Target::Window(i)) => {
                state.desktop.windows[i].close();
                drop(state);
                self.refresh(true);
            }
            Some(Target::Running(pid)) => {
                drop(state);
                self.hide();
                if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
                    app.terminate();
                }
            }
            _ => {}
        }
    }

    fn render(&self) {
        let state = self.state.borrow();
        let visible = if self.mode.get() == Mode::Apps { state.visible() } else { &[] };
        let chat = if self.mode.get() == Mode::Apps && state.should_ask() {
            Some(self.chat.get().unwrap_or_else(Chat::current))
        } else { None };
        self.chat.set(chat);
        let rows = visible.len() + usize::from(chat.is_some());
        let height = if rows == 0 { 0.0 } else { TAB_INSET + rows as f64 * TAB_ROW_HEIGHT };
        self.set_height(H + height);
        center_label(&self.input, 18.0, W - 36.0, height + H / 2.0);
        self.tab_list.setHidden(rows == 0);
        if rows == 0 { return; }
        self.divider.setFrame(NSRect::new(NSPoint::new(TAB_INSET, height + 3.0), NSSize::new(W - TAB_INSET*2.0, 1.0)));
        let mut icons = self.icons.borrow_mut();
        for (n, (title, detail, icon)) in self.tab_rows.iter().enumerate() {
            let hidden = n >= rows;
            title.setHidden(hidden);
            detail.setHidden(hidden);
            icon.setHidden(hidden);
            if hidden { continue; }
            let y = height - (n+1) as f64 * TAB_ROW_HEIGHT;
            let center = y + TAB_ROW_HEIGHT/2.0;
            let (label, hint, image) = match chat {
                Some(Chat::Desktop(pid)) => ("Ask ChatGPT", "New chat", icons.image(&Icon::App(pid))),
                Some(Chat::Web) => ("Ask ChatGPT", "Web", icons.image(&Icon::Generic)),
                None => {
                    let entry = &state.entries[visible[n]];
                    (entry.title.as_str(), entry.detail.as_str(), icons.image(&entry.icon))
                }
            };
            icon.setImage(image.as_deref());
            icon.setFrame(NSRect::new(NSPoint::new(22.0, center-10.0), NSSize::new(20.0,20.0)));
            title.setStringValue(&NSString::from_str(label));
            detail.setStringValue(&NSString::from_str(hint));
            center_label(title, 51.0, W-180.0, center);
            center_label(detail, W-122.0, 100.0, center);
            if n == state.sel.min(TAB_ROWS-1) {
                self.tab_highlight.setFrame(NSRect::new(NSPoint::new(TAB_INSET,y+1.0),
                    NSSize::new(W-2.0*TAB_INSET,TAB_ROW_HEIGHT-2.0)));
            }
        }
    }
}

fn is_close_shortcut(code: u16, mods: u64) -> bool {
    matches!((code, mods), (7, CTRL) | (51, OPT))
}

fn center_label(label: &NSTextField, x: f64, width: f64, center_y: f64) {
    let height = label.intrinsicContentSize().height.ceil();
    label.setFrame(NSRect::new(NSPoint::new(x, (center_y - height / 2.0).round()), NSSize::new(width, height)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_is_control_x_or_option_delete_only() {
        let x = crate::config::keycode("x").unwrap();
        assert!(is_close_shortcut(x, CTRL));
        assert!(is_close_shortcut(51, OPT));
        for mods in [0, CMD, SHIFT, OPT, CTRL | SHIFT, CTRL | CMD] {
            assert!(!is_close_shortcut(x, mods));
        }
        assert!(!is_close_shortcut(51, CTRL));
    }

    #[test]
    fn ask_only_when_no_local_result_or_url_can_handle_return() {
        let mut state = State::default();
        state.tabs.push(Tab::fixture(3, "Inbox", "https://example.org"));
        state.rebuild();
        for value in ["", "   ", "?", " ? ", "inb", "example.org", "localhost:3000", "https://other.org/a"] {
            state.edit(value.to_owned());
            assert!(!state.should_ask(), "{value:?}");
        }
        for value in ["explain tides", "weather in Tokyo?", "C++", "no-match"] {
            state.edit(value.to_owned());
            assert!(state.should_ask(), "{value:?}");
            assert!(state.selected().is_none());
        }
        state.tabs.push(Tab::fixture(4, "No-match notes", "https://another.org"));
        state.rebuild();
        assert!(!state.should_ask());
    }

    #[test]
    fn unknown_addresses_open_without_suggestions() {
        let mut s = State::default();
        s.tabs.push(Tab::fixture(3, "Site", "https://example.org"));
        s.rebuild();
        assert_eq!(s.visible(), [0]);
        s.edit("example.org".into());
        assert_eq!(s.address.as_deref(), Some("https://example.org"));
        assert!(s.visible().is_empty());
        s.edit("new.example/path?x=1".into());
        assert_eq!(s.address.as_deref(), Some("https://new.example/path?x=1"));
        assert!(s.visible().is_empty());
        s.edit("?".into());
        assert!(s.address.is_none() && s.visible().is_empty());
        s.edit("site".into());
        assert_eq!(s.selected(), Some(Target::Page(0)));
    }

    #[test]
    fn scroll_and_wrap_live_rows() {
        let mut s = State::default();
        s.tabs = (0..10).map(|i| Tab::fixture(1, "Page", &format!("https://example.org/{i}"))).collect();
        s.rebuild();
        assert_eq!(s.visible(), [0,1,2,3,4,5,6]);
        s.step(-1);
        assert_eq!(s.visible(), [3,4,5,6,7,8,9]);
        assert_eq!(s.selected(), Some(Target::Page(9)));
        s.step(1);
        assert_eq!(s.selected(), Some(Target::Page(0)));
    }
}
