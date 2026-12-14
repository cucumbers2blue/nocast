//! One index. Tabs own their browser, windows own their app, and saved
//! shortcuts are aliases for live results rather than extra rows.
use crate::browser::{self, Tab};
use crate::config::Config;
use crate::windows::{self, OpenWindow};
use objc2_app_kit::{NSApplicationActivationPolicy, NSWorkspace};
use std::collections::HashSet;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Target {
    Page(usize),
    Running(i32),
    Window(usize),
    Saved(usize),
}

pub enum Icon { Site(String), App(i32), File(PathBuf), Generic }

pub struct Entry {
    pub title: String,
    pub detail: String,
    pub target: Target,
    pub icon: Icon,
    key: String,
    aliases: Vec<String>,
    site: Option<String>,
}

impl Entry {
    pub fn configured_address(&self) -> bool {
        self.site.is_some() && !self.aliases.is_empty()
    }

    fn new(title: &str, detail: &str, target: Target, icon: Icon) -> Self {
        Self { title: title.replace(['\n','\r','\t'], " "), key: title.to_lowercase(),
            detail: detail.into(), target, icon, aliases: Vec::new(), site: None }
    }
}

#[derive(Default)]
struct App {
    name: String,
    bundle: String,
    path: Option<PathBuf>,
    pid: i32,
    windows: Vec<(usize, String)>,
}

#[derive(Default)]
pub struct Desktop {
    apps: Vec<App>,
    pub windows: Vec<OpenWindow>,
    pub denied: bool,
}

impl Desktop {
    pub fn current() -> Self {
        let mut snapshot = Self::default();
        for app in NSWorkspace::sharedWorkspace().runningApplications().iter() {
            if app.activationPolicy() != NSApplicationActivationPolicy::Regular || app.isTerminated() { continue; }
            let Some(name) = app.localizedName() else { continue };
            snapshot.apps.push(App {
                name: name.to_string(), pid: app.processIdentifier(),
                bundle: app.bundleIdentifier().map(|s| s.to_string()).unwrap_or_default(),
                path: app.bundleURL().and_then(|u| u.path()).map(|s| PathBuf::from(s.to_string())),
                windows: vec![],
            });
        }
        snapshot.apps.sort_by_cached_key(|a| a.name.to_lowercase());
        snapshot
    }

    pub fn scan(&mut self, browser: &str) {
        for app in &mut self.apps {
            // Browser tabs are collected independently. Never enumerate their AX mirrors.
            if app.bundle == browser { continue; }
            match windows::list(app.pid, &app.name, app.bundle == "com.apple.finder") {
                Ok(found) => for win in found {
                    app.windows.push((self.windows.len(), win.title.clone()));
                    self.windows.push(win);
                },
                Err(crate::ffi::kAXErrorAPIDisabled) => { self.denied = true; break; }
                Err(_) => {}
            }
        }
    }
}

fn favicon(url: &str) -> Icon {
    crate::icons::origin(url).map(Icon::Site).unwrap_or(Icon::Generic)
}

pub fn build(desktop: &Desktop, tabs: &[Tab], config: &Config) -> Vec<Entry> {
    let mut rows = vec![];
    let mut seen = HashSet::new();
    for (i, tab) in tabs.iter().enumerate() {
        let title = if tab.title.trim().is_empty() { &tab.url } else { &tab.title };
        if title.is_empty() || (!tab.url.is_empty() && !seen.insert(tab.url.as_str())) { continue; }
        let mut row = Entry::new(title, "Tab", Target::Page(i), favicon(&tab.url));
        row.site = Some(browser::normalize(&tab.url));
        rows.push(row);
    }
    let mut matched = vec![false; config.apps.len()];
    for app in &desktop.apps {
        let saved = config.apps.iter().enumerate().filter(|(_, a)| a.url.is_none() &&
            (a.path.is_some() && a.path == app.path || a.name.eq_ignore_ascii_case(&app.name)));
        let mut names = vec![app.name.to_lowercase()];
        let mut shortcut = None;
        for (i, saved) in saved {
            matched[i] = true;
            names.push(saved.name.to_lowercase());
            shortcut = shortcut.or(saved.hotkey);
        }
        let finder = app.bundle == "com.apple.finder";
        if finder && app.windows.is_empty() { continue; }
        if !tabs.is_empty() && (app.bundle == config.browser.id() || tabs.iter().any(|t| t.pid == app.pid)) { continue; }
        if !finder && app.windows.len() <= 1 {
            let detail = shortcut.map(|h| h.to_string()).unwrap_or_else(|| "App".into());
            let mut row = Entry::new(&app.name, &detail, Target::Running(app.pid), Icon::App(app.pid));
            if let Some((_, title)) = app.windows.first() { names.push(title.to_lowercase()); }
            row.aliases = names;
            rows.push(row);
        } else {
            for (index, title) in &app.windows {
                let mut row = Entry::new(title, &app.name, Target::Window(*index), Icon::App(app.pid));
                row.aliases = names.clone();
                rows.push(row);
            }
        }
    }
    for (i, saved) in config.apps.iter().enumerate() {
        if matched[i] { continue; }
        let shortcut = saved.hotkey.map(|h| h.to_string());
        let site = saved.url.as_deref().map(browser::normalize);
        let (kind, icon) = if let (Some(url), Some(want)) = (&saved.url, &site) {
            if let Some(row) = rows.iter_mut().find(|r| r.site.as_ref().is_some_and(|u| browser::normalized_match(u, want))) {
                row.aliases.extend([saved.name.to_lowercase(), site_key(url)]);
                if let Some(key) = shortcut { row.detail = key; }
                continue;
            }
            ("Site", favicon(url))
        } else {
            if saved.name.eq_ignore_ascii_case("finder") { continue; }
            if !tabs.is_empty() && saved.name.eq_ignore_ascii_case(&config.browser.to_string()) { continue; }
            ("App", saved.path.clone().map(Icon::File).unwrap_or(Icon::Generic))
        };
        let mut row = Entry::new(&saved.name, shortcut.as_deref().unwrap_or(kind), Target::Saved(i), icon);
        row.site = site;
        if let Some(url) = &saved.url { row.aliases.push(site_key(url)); }
        rows.push(row);
    }
    rows
}

// Match saved addresses from the host, so "h" never matches every HTTPS site.
fn site_key(url: &str) -> String {
    let url = url.to_lowercase();
    let host = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or(&url);
    host.strip_prefix("www.").unwrap_or(host).to_owned()
}

pub fn matches(entries: &[Entry], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return entries.iter().enumerate().filter(|(_, e)| !matches!(e.target, Target::Saved(_))).map(|(i, _)| i).collect();
    }
    if query == "?" { return vec![]; }
    let query = if query.contains("://") || query.starts_with("www.") { site_key(&query) } else { query };
    if query.is_empty() { return vec![]; }

    // Preserve live-before-saved ordering within exact matches and prefixes.
    let mut exact = Vec::new();
    let mut prefixes = Vec::new();
    for (i, entry) in entries.iter().enumerate() {
        let mut keys = std::iter::once(&entry.key).chain(&entry.aliases).filter(|k| k.starts_with(&query));
        if let Some(first) = keys.next() {
            if first == &query || keys.any(|k| k == &query) { exact.push(i); }
            else { prefixes.push(i); }
        }
    }
    exact.extend(prefixes);
    exact
}

#[cfg(test)]
mod tests {
    use super::*;
    fn app(pid: i32, name: &str, bundle: &str, titles: &[&str]) -> App {
        App { name: name.into(), bundle: bundle.into(), pid,
            windows: titles.iter().enumerate().map(|(i,t)| (i,t.to_string())).collect(), path: None }
    }
    #[test]
    fn one_row_per_destination_including_saved_aliases() {
        let desktop = Desktop { apps: vec![
            app(1, "ChatGPT", "com.openai.chat", &["Fix duplicate Nocast Spotlight results"]),
            app(2, "Finder", "com.apple.finder", &[]),
            app(3, "Safari", "com.apple.Safari", &["Home / X"]),
        ], ..Desktop::default() };
        let config = Config::parse("Safari\nFinder\nX https://x.com opt+x\nMail https://mail.example.org");
        let tab = Tab::fixture(3, "Home / X", "https://x.com/home");
        let rows = build(&desktop, &[tab.clone(), tab], &config);
        let titles = |q| matches(&rows, q).into_iter().map(|i| rows[i].title.as_str()).collect::<Vec<_>>();
        assert_eq!(titles(""), ["Home / X", "ChatGPT"]);
        assert_eq!(titles("x.com"), ["Home / X"]);
        assert!(titles("spotlight").is_empty());
        assert_eq!(titles("Fix dupl"), ["ChatGPT"]);
        assert_eq!(titles("https://www.x.com"), ["Home / X"]);
        assert!(titles("finder").is_empty());
        assert!(titles("safari").is_empty());
        assert_eq!(titles("mail"), ["Mail"]);
        assert!(matches!(&rows[0].icon, Icon::Site(x) if x == "https://x.com"));
        assert!(matches!(&rows[1].icon, Icon::App(1)));
    }

    #[test]
    fn only_contiguous_prefixes_match() {
        let desktop = Desktop { apps: vec![
            app(1, "Reminders", "reminders", &[]),
            app(2, "Dictionary", "dict", &[]),
            app(3, "Disk Utility", "disk", &[]),
        ], ..Desktop::default() };
        let cfg = Config::parse("classes https://my-school.example.edu\nnotes https://notes.example.edu");
        let tabs = [Tab::fixture(4, "7 products that improved my life", "https://youtube.com/watch"),
                    Tab::fixture(4, "Inbox - Daily", "https://mail.example.org")];
        let rows = build(&desktop, &tabs, &cfg);
        let titles = |q| matches(&rows, q).into_iter().map(|i| rows[i].title.as_str()).collect::<Vec<_>>();
        assert_eq!(titles("d"), ["Dictionary", "Disk Utility"]);
        assert_eq!(titles(" DiC "), ["Dictionary"]);
        assert_eq!(titles("disk u"), ["Disk Utility"]);
        assert_eq!(titles("no"), ["notes"]);
        for q in ["daily", "duct", "util", "dsk", "h", "edu"] {
            assert!(matches(&rows, q).is_empty(), "{q}");
        }
    }

    #[test]
    fn distinct_windows_and_pages_remain_selectable() {
        let desktop = Desktop { apps: vec![
            app(2, "Finder", "com.apple.finder", &["Downloads"]),
            app(4, "TextEdit", "com.apple.TextEdit", &["One", "Two"]),
        ], ..Desktop::default() };
        let rows = build(&desktop, &[Tab::fixture(3,"Video","https://youtube.com/watch?v=1"),
            Tab::fixture(3,"Video","https://youtube.com/watch?v=2")], &Config::default());
        assert_eq!(matches(&rows, ""), [0,1,2,3,4]);
        assert_eq!(matches(&rows, "finder"), [2]);
        assert_eq!(matches(&rows, "textedit"), [3,4]);
        assert_eq!(matches(&rows, "video"), [0,1]);
        assert!(matches(&rows, "youtube.com").is_empty());
    }
}
