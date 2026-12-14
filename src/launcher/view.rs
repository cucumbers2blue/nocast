use super::*;
const W: f64 = 560.0;
const H: f64 = 58.0;
const FONT: f64 = 22.0;
const TAB_ROW_HEIGHT: f64 = 32.0;
const TAB_INSET: f64 = 12.0;
/// The window's own corner radius, so the mode border follows the panel's edge.
fn corner_radius() -> f64 {
    if NSProcessInfo::processInfo()
        .operatingSystemVersion()
        .majorVersion
        >= 26
    {
        16.0
    } else {
        10.0
    }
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
    for b in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(b) = panel.standardWindowButton(b) {
            b.setHidden(true);
        }
    }

    let content = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), rect);
    content.setMaterial(NSVisualEffectMaterial::Popover);
    content.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    content.setState(NSVisualEffectState::Active);
    panel.setContentView(Some(&content));

    let resize =
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable;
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
    let tab_rows = (0..TAB_ROWS)
        .map(|_| {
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
        })
        .collect();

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
    input.setFont(Some(&NSFont::systemFontOfSize_weight(FONT, unsafe {
        NSFontWeightLight
    })));
    mode_border.setBorderColor(&NSColor::systemRedColor());
    content.addSubview(&input);

    // Prepare fonts, backing store and field editor before the first shortcut.
    input.setPlaceholderString(Some(&NSString::from_str(
        "Search apps, enter a URL or ask ChatGPT",
    )));
    center_label(&input, 18.0, W - 36.0, H / 2.0);
    panel.displayIfNeeded();
    // SAFETY: input is the live NSTextField installed in this panel.
    let _ = unsafe { panel.fieldEditor_forObject(true, Some(&input)) };

    let launcher = Launcher {
        input,
        panel,
        mode_border,
        tab_list,
        divider,
        tab_highlight,
        tab_rows,
        icons: RefCell::new(crate::icons::Icons::new()),
        tab_scan: Scan::default(),
        window_scan: Scan::default(),
        shown: Cell::new(false),
        mode: Cell::new(Mode::Apps),
        chat: Cell::new(None),
        state: RefCell::new(State::default()),
        _observers: RefCell::new(vec![]),
    };
    let edited = block2::RcBlock::new(|_: NonNull<NSNotification>| {
        with(|l| l.edited());
    });
    let changes = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSControlTextDidChangeNotification),
            Some(&launcher.input),
            None,
            &edited,
        )
    };

    // Typing goes through here while the panel is open.
    let monitor = block2::RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
        let ev = unsafe { event.as_ref() };
        if with(|l| l.on_key(ev)) == Some(true) {
            null_mut()
        } else {
            event.as_ptr()
        }
    });
    let m = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &monitor)
    };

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

impl Launcher {
    pub(super) fn show(&self, mode: Mode) {
        self.mode.set(mode);
        self.panel.makeFirstResponder(None);
        self.input.setStringValue(&NSString::new());
        let youtube = mode == Mode::YouTube;
        let prompt = if youtube {
            "Search YouTube"
        } else {
            "Search apps, enter a URL or ask ChatGPT"
        };
        self.input
            .setPlaceholderString(Some(&NSString::from_str(prompt)));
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
                mouse.x >= f.origin.x
                    && mouse.x < f.origin.x + f.size.width
                    && mouse.y >= f.origin.y
                    && mouse.y < f.origin.y + f.size.height
            })
            .or_else(|| screens.firstObject());
        if let Some(screen) = screen {
            let height = self.panel.frame().size.height;
            let f = screen.frame();
            let x = f.origin.x + ((f.size.width - W) / 2.0).round();
            let y = f.origin.y + f.size.height * 0.72 - height;
            self.panel.setFrame_display(
                NSRect::new(NSPoint::new(x, y), NSSize::new(W, height)),
                false,
            );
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
            on_main(|| {
                with(|l| {
                    if l.shown.get() && l.mode.get() == Mode::Apps {
                        l.refresh(true);
                    }
                });
            });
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

    pub fn icon_loaded(&self, site: String, bytes: Option<Vec<u8>>, source: crate::icons::Source) {
        let Some(image) = self.icons.borrow_mut().store(&site, bytes, source) else {
            return;
        };
        if !self.shown.get() || self.mode.get() != Mode::Apps {
            return;
        }
        let state = self.state.borrow();
        for (&i, (_, _, view)) in state.visible().iter().zip(&self.tab_rows) {
            if matches!(&state.entries[i].icon, Icon::Site(origin) if *origin == site) {
                view.setImage(Some(&image));
            }
        }
    }

    pub(super) fn navigate(&self, delta: isize) {
        let movement = self.state.borrow_mut().step(delta);
        match movement {
            Movement::None => (),
            Movement::Highlight => {
                let state = self.state.borrow();
                self.highlight(state.visible().len(), state.sel);
            }
            Movement::Scroll => self.render(),
        }
    }

    fn highlight(&self, rows: usize, selection: usize) {
        let n = selection.min(TAB_ROWS - 1);
        let y = TAB_INSET + (rows - n - 1) as f64 * TAB_ROW_HEIGHT;
        self.tab_highlight.setFrame(NSRect::new(
            NSPoint::new(TAB_INSET, y + 1.0),
            NSSize::new(W - 2.0 * TAB_INSET, TAB_ROW_HEIGHT - 2.0),
        ));
    }
    pub(super) fn render(&self) {
        let state = self.state.borrow();
        let visible = if self.mode.get() == Mode::Apps {
            state.visible()
        } else {
            &[]
        };
        let chat = if self.mode.get() == Mode::Apps && state.should_ask() {
            Some(self.chat.get().unwrap_or_else(Chat::current))
        } else {
            None
        };
        self.chat.set(chat);
        let rows = visible.len() + usize::from(chat.is_some());
        let height = if rows == 0 {
            0.0
        } else {
            TAB_INSET + rows as f64 * TAB_ROW_HEIGHT
        };
        self.set_height(H + height);
        center_label(&self.input, 18.0, W - 36.0, height + H / 2.0);
        self.tab_list.setHidden(rows == 0);
        if rows == 0 {
            return;
        }
        self.divider.setFrame(NSRect::new(
            NSPoint::new(TAB_INSET, height + 3.0),
            NSSize::new(W - TAB_INSET * 2.0, 1.0),
        ));
        let mut icons = self.icons.borrow_mut();
        for (n, (title, detail, icon)) in self.tab_rows.iter().enumerate() {
            let hidden = n >= rows;
            title.setHidden(hidden);
            detail.setHidden(hidden);
            icon.setHidden(hidden);
            if hidden {
                continue;
            }
            let y = height - (n + 1) as f64 * TAB_ROW_HEIGHT;
            let center = y + TAB_ROW_HEIGHT / 2.0;
            let (label, hint, image) = match chat {
                Some(Chat::Desktop(pid)) => {
                    ("Ask ChatGPT", "New chat", icons.image(&Icon::App(pid)))
                }
                Some(Chat::Web) => ("Ask ChatGPT", "Web", icons.image(&Icon::Generic)),
                None => {
                    let entry = &state.entries[visible[n]];
                    (
                        entry.title.as_str(),
                        entry.detail.as_str(),
                        icons.image(&entry.icon),
                    )
                }
            };
            icon.setImage(image.as_deref());
            icon.setFrame(NSRect::new(
                NSPoint::new(22.0, center - 10.0),
                NSSize::new(20.0, 20.0),
            ));
            title.setStringValue(&NSString::from_str(label));
            detail.setStringValue(&NSString::from_str(hint));
            center_label(title, 51.0, W - 180.0, center);
            center_label(detail, W - 122.0, 100.0, center);
        }
        self.highlight(rows, state.sel);
    }
}
fn center_label(label: &NSTextField, x: f64, width: f64, center_y: f64) {
    let height = label.intrinsicContentSize().height.ceil();
    label.setFrame(NSRect::new(
        NSPoint::new(x, (center_y - height / 2.0).round()),
        NSSize::new(width, height),
    ));
}
