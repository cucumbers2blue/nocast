use super::*;
impl Launcher {
    pub(super) fn edited(&self) {
        if !self.shown.get() || self.mode.get() != Mode::Apps {
            return;
        }
        self.state
            .borrow_mut()
            .edit(self.input.stringValue().to_string());
        self.render();
    }

    pub(super) fn on_key(&self, ev: &NSEvent) -> bool {
        if !self.shown.get() {
            return false;
        }
        let mods = ev.modifierFlags().bits() as u64 & (CMD | OPT | CTRL | SHIFT);
        if mods != 0
            && let Some(action @ Action::Panel(_)) =
                crate::with_config(|cfg| cfg.lookup(ev.keyCode(), mods))
        {
            if !ev.isARepeat() {
                crate::run_action(action);
            }
            return true;
        }
        let Some(editor) = self.input.currentEditor() else {
            if ev.keyCode() == 53 {
                self.hide();
                return true;
            }
            return false;
        };
        if let Some(view) = editor.downcast_ref::<NSTextView>()
            && NSTextInputClient::hasMarkedText(view)
        {
            return false;
        }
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
            36 | 76 => {
                if !ev.isARepeat() {
                    self.submit(editor.string().to_string());
                }
            }
            48 | 125 | 126 if apps && mods & !SHIFT == 0 => {
                let back = ev.keyCode() == 126 || (ev.keyCode() == 48 && mods == SHIFT);
                self.navigate(if back { -1 } else { 1 });
            }
            48 => {}
            code if apps && is_close_shortcut(code, mods) => {
                if !ev.isARepeat() {
                    self.dismiss(mods == CTRL);
                }
            }
            _ => return false,
        }
        true
    }

    pub(super) fn submit(&self, text: String) {
        let query = text.trim();
        let browser = crate::with_config(|c| c.browser);
        if self.mode.get() == Mode::YouTube {
            self.hide();
            if !query.is_empty() {
                browser::search_youtube(query, browser);
            }
            return;
        }
        if query == "?" {
            self.hide();
            crate::open_config();
            return;
        }
        let mut state = self.state.borrow_mut();
        if text != state.query {
            state.edit(text);
        }
        if !state.navigated
            && let Some(url) = state.address.clone()
        {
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
        if target.is_none() {
            NSBeep();
            return;
        }
        self.hide();
        match target {
            Some(Target::Running(pid)) => crate::activate(pid),
            Some(Target::Window(i)) => {
                self.state.borrow().desktop.windows[i].focus();
            }
            Some(Target::Page(i)) => self.state.borrow().tabs[i].clone().perform(browser, false),
            Some(Target::Saved(i)) => crate::open_app(i, false),
            None => {}
        }
    }

    fn dismiss(&self, explicit_close: bool) {
        let mut state = self.state.borrow_mut();
        // Keep Option-Delete safe while editing a typed address.
        if !explicit_close && state.address.is_some() && !state.navigated {
            return;
        }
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
                if let Some(app) =
                    NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
                {
                    app.terminate();
                }
            }
            _ => {}
        }
    }
}
fn is_close_shortcut(code: u16, mods: u64) -> bool {
    matches!((code, mods), (7, CTRL) | (51, OPT))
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
}
