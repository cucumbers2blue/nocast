// The search index lives for one invocation. Keystrokes only rank local strings.
use crate::browser::OpenTabs;
use crate::config::Config;
use objc2::rc::Retained;
use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Running(i32),
    Window(usize),
    Page(usize),
    Configured(usize),
}

#[derive(Clone)]
pub struct Entry {
    pub site: Option<String>,
    pub title: String,
    key: String,
    url: String,
    pub detail: String,
    pub target: Target,
    pub app: Option<Retained<NSRunningApplication>>,
}

impl Entry {
    fn new(title: &str, url: &str, detail: String, target: Target) -> Self {
        Self {
            site: None,
            title: title.replace(['\n', '\r', '\t'], " "),
            key: title.to_lowercase(),
            url: url.to_lowercase(),
            detail,
            target,
            app: None,
        }
    }
}

pub fn apps(config: Option<&Config>) -> Vec<Entry> {
    let mut entries = Vec::new();
    let configured_apps = config.map_or(&[][..], |cfg| cfg.apps.as_slice());
    let mut running = vec![false; configured_apps.len()];
    for app in NSWorkspace::sharedWorkspace().runningApplications().iter() {
        if app.activationPolicy() != NSApplicationActivationPolicy::Regular || app.isTerminated() {
            continue;
        }
        let Some(name) = app.localizedName().map(|s| s.to_string()) else { continue };
        let path = app.bundleURL().and_then(|u| u.path()).map(|s| s.to_string());
        let mut detail = "App".to_string();
        for (index, configured) in configured_apps.iter().enumerate() {
            if configured.url.is_none() && configured.name.eq_ignore_ascii_case(&name)
                && (configured.path.is_none() || configured.path.as_deref().and_then(|p| p.to_str()) == path.as_deref())
            {
                running[index] = true;
                if let Some(key) = configured.hotkey { detail = key.to_string(); }
            }
        }
        let mut entry = Entry::new(&name, "", detail, Target::Running(app.processIdentifier()));
        entry.app = Some(app);
        entries.push(entry);
    }
    entries.sort_by(|a, b| a.key.cmp(&b.key));
    for (index, app) in configured_apps.iter().enumerate().filter(|(i, _)| !running[*i]) {
        let kind = if app.url.is_some() { "Site" } else { "App" };
        let detail = app.hotkey.map(|key| key.to_string()).unwrap_or_else(|| kind.into());
        entries.push(Entry::new(&app.name, app.url.as_deref().unwrap_or(""), detail, Target::Configured(index)));
    }
    entries
}

pub fn window(title: &str, owner: &str, index: usize) -> Entry {
    Entry::new(title, owner, owner.to_string(), Target::Window(index))
}

pub fn switcher_order(entries: &[Entry]) -> Vec<usize> {
    let mut rows: Vec<_> = (0..entries.len()).collect();
    rows.sort_by_cached_key(|&i| {
        let entry = &entries[i];
        match entry.target {
            Target::Page(_) => (false, String::new(), false),
            Target::Window(_) => (true, entry.detail.to_lowercase(), true),
            _ => (true, entry.key.clone(), false),
        }
    });
    rows
}

pub fn pages(tabs: &OpenTabs, show_icons: bool) -> impl Iterator<Item = Entry> + '_ {
    tabs.tabs.iter().enumerate().map(move |(i, tab)| {
        let mut entry = Entry::new(tab.label(), &tab.url, "Tab".into(), Target::Page(i));
        if show_icons { entry.site = crate::icons::origin(&tab.url); }
        entry
    })
}

pub fn matches(entries: &[Entry], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    let mut scored = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let score = if e.key == query { 0 }
            else if e.key.starts_with(&query) { 1 }
            else if e.key.split_whitespace().any(|w| w.starts_with(&query)) { 2 }
            else if e.key.contains(&query) { 3 }
            else if e.url.contains(&query) { 4 }
            else if is_subsequence(&query, &e.key) { 5 }
            else { continue };
        // Prefer live destinations to saved shortcuts with equally good matches.
        let source = match e.target { Target::Page(_) => 0, Target::Running(_) | Target::Window(_) => 1, Target::Configured(_) => 2 };
        scored.push((score, source, i));
    }
    scored.sort_unstable();
    scored.into_iter().map(|(_, _, i)| i).collect()
}

fn is_subsequence(needle: &str, text: &str) -> bool {
    let mut chars = text.chars();
    needle.chars().all(|c| chars.any(|h| h == c))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switcher_browses_apps_with_their_windows_and_finds_each_window() {
        let entries = [
            Entry::new("TextEdit", "", "App".into(), Target::Running(12)),
            Entry::new("Finder", "", "App".into(), Target::Running(9)),
            window("Receipt", "TextEdit", 0),
            window("Downloads", "Finder", 1),
            window("Letter", "TextEdit", 2),
            Entry::new("Music", "https://example.org", "Tab".into(), Target::Page(0)),
        ];
        assert_eq!(switcher_order(&entries), [5, 1, 3, 0, 2, 4]);
    }

    #[test]
    fn one_index_ranks_names_urls_and_live_destinations() {
        let entries = [
            Entry::new("Logic Pro", "", "App".into(), Target::Running(9)),
            Entry::new("Notes", "", "App".into(), Target::Configured(0)),
            Entry::new("Notes", "https://example.org", "Tab".into(), Target::Page(0)),
        ];
        assert_eq!(matches(&entries, ""), [2, 0, 1]);
        assert_eq!(matches(&entries, "NOTES"), [2, 1]);
        assert_eq!(matches(&entries, "example"), [2]);
        assert_eq!(matches(&entries, "lgp"), [0]);
        assert!(matches(&entries, "xyz").is_empty());
    }
}
