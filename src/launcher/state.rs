use super::{Desktop, Entry, TAB_ROWS, Tab, Target, browser, search};

#[derive(Debug, PartialEq)]
pub(super) enum Movement {
    None,
    Highlight,
    Scroll,
}
#[derive(Default)]
pub(super) struct State {
    pub(super) desktop: Desktop,
    pub(super) tabs: Vec<Tab>,
    pub(super) entries: Vec<Entry>,
    pub(super) query: String,
    pub(super) address: Option<String>,
    matches: Vec<usize>,
    pub(super) sel: usize,
    pub(super) navigated: bool,
}

impl State {
    pub(super) fn rebuild(&mut self) {
        self.entries = crate::with_config(|cfg| search::build(&self.desktop, &self.tabs, cfg));
        self.rank();
    }

    fn rank(&mut self) {
        self.matches = search::matches(&self.entries, &self.query);
        if self.address.is_some() {
            self.matches
                .retain(|&i| self.entries[i].configured_address());
        }
        self.sel = 0;
        self.navigated = false;
    }

    pub(super) fn edit(&mut self, query: String) {
        self.address = browser::address(&query);
        self.query = query;
        self.rank();
    }

    pub(super) fn visible(&self) -> &[usize] {
        let start = self.start();
        &self.matches[start..(start + TAB_ROWS).min(self.matches.len())]
    }

    pub(super) fn selected(&self) -> Option<Target> {
        self.matches.get(self.sel).map(|&i| self.entries[i].target)
    }

    pub(super) fn should_ask(&self) -> bool {
        let query = self.query.trim();
        !query.is_empty() && query != "?" && self.address.is_none() && self.matches.is_empty()
    }

    pub(super) fn step(&mut self, delta: isize) -> Movement {
        if self.matches.is_empty() {
            return Movement::None;
        }
        let before = self.start();
        self.sel = (self.sel as isize + delta).rem_euclid(self.matches.len() as isize) as usize;
        self.navigated = true;
        if before != self.start() {
            Movement::Scroll
        } else if self.matches.len() == 1 {
            Movement::None
        } else {
            Movement::Highlight
        }
    }

    fn start(&self) -> usize {
        self.sel.saturating_sub(TAB_ROWS - 1)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_only_redraws_when_rows_change() {
        let mut s = State::default();
        assert_eq!(s.step(1), Movement::None);
        s.matches.push(0);
        assert_eq!(s.step(1), Movement::None);
        assert!(s.navigated);
        s.matches = (0..TAB_ROWS + 1).collect();
        for _ in 1..TAB_ROWS {
            assert_eq!(s.step(1), Movement::Highlight);
        }
        assert_eq!(s.step(1), Movement::Scroll);
        assert_eq!(s.step(-1), Movement::Scroll);
        assert_eq!(s.step(-1), Movement::Highlight);
        s.matches.pop();
        s.sel = 0;
        assert_eq!(s.step(-1), Movement::Highlight);
        assert_eq!(s.step(1), Movement::Highlight);
    }
    #[test]
    fn ask_only_when_no_local_result_or_url_can_handle_return() {
        let mut state = State::default();
        state
            .tabs
            .push(Tab::fixture(3, "Inbox", "https://example.org"));
        state.rebuild();
        for value in [
            "",
            "   ",
            "?",
            " ? ",
            "inb",
            "example.org",
            "localhost:3000",
            "https://other.org/a",
        ] {
            state.edit(value.to_owned());
            assert!(!state.should_ask(), "{value:?}");
        }
        for value in ["explain tides", "weather in Tokyo?", "C++", "no-match"] {
            state.edit(value.to_owned());
            assert!(state.should_ask(), "{value:?}");
            assert!(state.selected().is_none());
        }
        state
            .tabs
            .push(Tab::fixture(4, "No-match notes", "https://another.org"));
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
        let mut s = State {
            tabs: (0..10)
                .map(|i| Tab::fixture(1, "Page", &format!("https://example.org/{i}")))
                .collect(),
            ..State::default()
        };
        s.rebuild();
        assert_eq!(s.visible(), [0, 1, 2, 3, 4, 5, 6]);
        s.step(-1);
        assert_eq!(s.visible(), [3, 4, 5, 6, 7, 8, 9]);
        assert_eq!(s.selected(), Some(Target::Page(9)));
        s.step(1);
        assert_eq!(s.selected(), Some(Target::Page(0)));
    }
}
