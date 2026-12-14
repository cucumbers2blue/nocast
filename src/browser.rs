// Browser integration for websites, YouTube search and the open-tab picker.
// Talks to Safari, or Chrome/Helium with `browser chrome`/`browser helium`, via AppleScript (macOS asks once for permission).

use crate::config::Browser;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, AnyThread};
use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSArray, NSError, NSURL, NSURLComponents};
use objc2_foundation::{NSAppleEventDescriptor, NSAppleScript, NSDictionary, NSNumber, NSString};

impl Browser {
    fn id(self) -> &'static str {
        match self {
            Browser::Safari => "com.apple.Safari",
            Browser::Chrome => "com.google.Chrome",
            Browser::Helium => "net.imput.helium",
        }
    }
}

/// The AppleScript name, also used in logs.
impl std::fmt::Display for Browser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Browser::Safari => "Safari",
            Browser::Chrome => "Google Chrome",
            Browser::Helium => "Helium",
        })
    }
}

pub fn open(url: &str, b: Browser) {
    go(url, None, b);
}

/// The URL bar is for web navigation only. Do not pass user input to a shell,
/// AppleScript, or arbitrary macOS URL handlers.
fn web_url(input: &str) -> Option<Retained<NSURL>> {
    let input = input.trim();
    if input.is_empty() || input.contains('\\') || input.chars().any(char::is_control) {
        return None;
    }
    let explicit = input.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("http://"))
        || input.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://"));
    let raw = if explicit { input.to_owned() } else { format!("https://{input}") };
    let authority = raw.split_once("://")?.1.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.ends_with(':') || authority.contains(['@', '%'])
        || authority.chars().any(char::is_whitespace) {
        return None;
    }
    let parts = NSURLComponents::componentsWithString(&NSString::from_str(&raw))?;
    let host = parts.host()?.to_string();
    if host.is_empty() || host.starts_with('.') || host.contains("..")
        || parts.port().is_some_and(|p| !(1..=65535).contains(&p.integerValue())) {
        return None;
    }
    // A plain word is usually unfinished. Explicit URLs can name intranet hosts.
    let local = host.eq_ignore_ascii_case("localhost")
        || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if !explicit {
        if !local && !host.contains('.') && !host.contains(':') { return None; }
        if local { parts.setScheme(Some(&NSString::from_str("http"))); }
    }
    parts.URL()
}

/// Ask Launch Services to open exactly this address, without enumerating tabs.
pub fn go_to_url(input: &str, browser: Browser) -> bool {
    let Some(url) = web_url(input) else { return false };
    let ws = NSWorkspace::sharedWorkspace();
    let Some(app) = ws.URLForApplicationWithBundleIdentifier(&NSString::from_str(browser.id())) else {
        log!("{browser} not found");
        return false;
    };
    let done = block2::RcBlock::new(move |_: *mut NSRunningApplication, err: *mut NSError| {
        if let Some(err) = unsafe { err.as_ref() } {
            log!("could not open address in {browser} (error {})", err.code());
        }
    });
    ws.openURLs_withApplicationAtURL_configuration_completionHandler(
        &NSArray::from_slice(&[&*url]), &app, &NSWorkspaceOpenConfiguration::configuration(), Some(&done),
    );
    true
}

/// YouTube search: load the results in an open youtube.com tab (the front one if it is
/// one), or in a new tab.
pub fn search_youtube(query: &str, b: Browser) {
    go(&youtube_url(query), Some(YOUTUBE), b);
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct OpenTab {
    window: i64,
    index: i64,
    id: Option<i64>,
    title: String,
    pub url: String,
}

impl OpenTab {
    pub fn label(&self) -> &str {
        if !self.title.trim().is_empty() {
            &self.title
        } else if !self.url.trim().is_empty() {
            &self.url
        } else {
            "Untitled tab"
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct OpenTabs {
    pid: i32,
    pub tabs: Vec<OpenTab>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum TabAction {
    Select,
    Close,
}

pub fn open_tabs(b: Browser, prompt: bool) -> Option<OpenTabs> {
    let Some(app) = running_app(b) else {
        return Some(OpenTabs { pid: 0, tabs: vec![] });
    };
    if !allowed(b, prompt) {
        log!("{b} tabs require permission in System Settings > Privacy & Security > Automation > nocast");
        return None;
    }
    let listing = execute(b, &describe_tabs(b))?;
    let tabs = (1..=listing.numberOfItems())
        .filter_map(|i| {
            let item = listing.descriptorAtIndex(i)?;
            let field = |n| item.descriptorAtIndex(n)?.stringValue().map(|s| s.to_string());
            Some(OpenTab {
                window: field(1)?.parse().ok()?,
                index: field(2)?.parse().ok()?,
                id: match b {
                    Browser::Safari => None,
                    Browser::Chrome | Browser::Helium => Some(field(3)?.parse().ok()?),
                },
                title: field(4).unwrap_or_default(),
                url: field(5).unwrap_or_default(),
            })
        })
        .collect();
    Some(OpenTabs { pid: app.processIdentifier(), tabs })
}

impl OpenTabs {
    pub fn act(&self, b: Browser, index: usize, action: TabAction) -> bool {
        let Some(tab) = self.tabs.get(index) else { return false };
        if !running_app(b).is_some_and(|app| app.processIdentifier() == self.pid) {
            return false;
        }
        run(b, &tab_action_script(b, tab, action)).as_deref() == Some("ok")
    }
}

fn tab_action_script(b: Browser, tab: &OpenTab, action: TabAction) -> String {
    let (window, target) = match (tab.id, action) {
        (Some(id), TabAction::Select) => (
            format!("\"{}\"", tab.window),
            format!(r#"
                set pageIDs to id of every tab of w
                set pickedIndex to 0
                repeat with i from 1 to count of pageIDs
                    if (item i of pageIDs as text) is "{id}" then
                        set pickedIndex to i as integer
                        exit repeat
                    end if
                end repeat
                if pickedIndex is 0 then return "stale""#),
        ),
        (Some(id), TabAction::Close) => (
            format!("\"{}\"", tab.window),
            format!("set pickedTab to tab id \"{id}\" of w"),
        ),
        (None, _) => {
            // Safari exposes tab positions. Check the selected slot before acting on it.
            let title = escape(&tab.title);
            let url = escape(&tab.url);
            (tab.window.to_string(), format!(r#"
                set pickedTab to tab {} of w
                set pageTitle to name of pickedTab
                set pageURL to URL of pickedTab
                if pageTitle is missing value then set pageTitle to ""
                if pageURL is missing value then set pageURL to ""
                considering case
                    if pageTitle is not "{title}" or pageURL is not "{url}" then return "stale"
                end considering"#, tab.index))
        }
    };
    let command = match action {
        TabAction::Close => "close pickedTab".to_string(),
        TabAction::Select => {
            let (minimized, select) = match b {
                Browser::Safari => ("miniaturized", "set current tab of w to pickedTab"),
                // Chromium exposes the selected tab as read-only. Resolve its current
                // position by ID since the tab may have moved since the picker opened.
                Browser::Chrome | Browser::Helium => ("minimized", "set active tab index of w to pickedIndex"),
            };
            format!(r#"
                {select}
                try
                    if {minimized} of w then set {minimized} of w to false
                end try
                try
                    set index of w to 1
                end try
                activate"#)
        }
    };
    let app_id = b.id();
    format!(r#"
        tell application id "{app_id}"
            with timeout of 5 seconds
                set w to window id {window}
                {target}
                {command}
            end timeout
        end tell
        return "ok"
    "#)
}

fn running_app(b: Browser) -> Option<Retained<NSRunningApplication>> {
    NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(b.id())).firstObject()
}

fn describe_tabs(b: Browser) -> String {
    let (ids, tab_id, check) = match b {
        Browser::Safari => ("", "0", ""),
        Browser::Chrome | Browser::Helium => (
            "set pageIDs to id of every tab of w",
            "item i of pageIDs",
            " and pageIDs = (id of every tab of w)",
        ),
    };
    let app_id = b.id();
    format!(r#"
set pages to {{}}
tell application id "{app_id}"
    with timeout of 5 seconds
        set windowIDs to id of every window
        repeat with n from 1 to count of windowIDs
            set wid to item n of windowIDs
            try
                set w to window id wid
                {ids}
                set titles to name of every tab of w
                set urls to URL of every tab of w
                if (count of titles) = (count of urls){check} then
                    repeat with i from 1 to count of titles
                        set pageTitle to item i of titles
                        set pageURL to item i of urls
                        if pageTitle is missing value then set pageTitle to ""
                        if pageURL is missing value then set pageURL to ""
                        set end of pages to {{wid, i as integer, {tab_id}, pageTitle, pageURL}}
                    end repeat
                end if
            on error errMessage number errNumber
                if errNumber is not -1728 then error errMessage number errNumber
            end try
        end repeat
    end timeout
end tell
return pages
"#)
}

const YOUTUBE: &str = "https://youtube.com";

/// https://www.youtube.com/results?search_query=<query, form-encoded>
pub fn youtube_url(query: &str) -> String {
    let mut q = String::new();
    for byte in query.trim().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => q.push(byte as char),
            b' ' => q.push('+'),
            _ => q.push_str(&format!("%{byte:02X}")),
        }
    }
    format!("https://www.youtube.com/results?search_query={q}")
}

/// Shows `url`. Without `navigate_in`, switches to a tab already under `url`. With it,
/// loads `url` in a tab under `navigate_in` instead.
fn go(url: &str, navigate_in: Option<&str>, b: Browser) {
    let id = b.id();
    let running = running_app(b).is_some();
    debug!("{b}: {url} ({b} running: {running})");
    if !running {
        let _ = std::process::Command::new("/usr/bin/open").args(["-b", id, url]).spawn();
        return;
    }
    let front = NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .and_then(|a| a.bundleIdentifier())
        .is_some_and(|front| front.to_string() == id);

    if !allowed(b, true) {
        log!("nocast isn't allowed to control {b}. Turn it on in System Settings > Privacy & Security > Automation > nocast > {b}");
    }

    // If talking to the browser fails for any reason, still open the site.
    let fallback = || {
        let _ = std::process::Command::new("/usr/bin/open").args(["-b", id, url]).spawn();
    };
    let Some(listing) = run(b, &list_tabs(b)) else {
        debug!("{b}: couldn't list tabs, opening the URL instead");
        return fallback();
    };
    let tabs = Tabs::parse(&listing);
    let want = navigate_in.unwrap_or(url);
    // When navigating, never cycle: reuse the front tab if it matches.
    let picked = tabs.pick(want, front && navigate_in.is_none());
    debug!(
        "{b}: {} tabs, {} match, front tab {:?}, {b} in front: {front} -> {}",
        tabs.tabs.len(),
        tabs.tabs.iter().filter(|(_, _, u)| matches(u, want)).count(),
        tabs.front,
        picked.map_or("new tab".into(), |(w, t)| format!("window {w} tab {t}"))
    );
    match picked {
        // Found: only switch tabs. Never open the URL again, which would reload it
        // (unless navigating, e.g. to new YouTube results).
        Some((window, tab)) => {
            let mut select = match b {
                Browser::Safari => format!("set current tab of w to tab {tab} of w"),
                Browser::Chrome | Browser::Helium => format!("set active tab index of w to {tab}"),
            };
            if navigate_in.is_some() {
                let url = escape(url);
                select = format!("set URL of tab {tab} of w to \"{url}\"\n                        {select}");
            }
            let r = run(b, &format!(
                r#"tell application "{b}"
                    with timeout of 30 seconds
                        set w to window id {window}
                        try
                            if miniaturized of w then set miniaturized of w to false
                        end try
                        {select}
                        try
                            set index of w to 1
                        end try
                        activate
                    end timeout
                end tell
                return "ok""#
            ));
            if r.is_none() {
                debug!("{b}: couldn't switch to the tab");
            }
        }
        None => {
            let url = escape(url);
            // A new Chrome (or Helium) tab is selected by itself.
            let (new_tab, new_window) = match b {
                Browser::Safari => (
                    format!(r#"tell window 1 to set current tab to (make new tab at end of tabs with properties {{URL:"{url}"}})"#),
                    format!(r#"make new document with properties {{URL:"{url}"}}"#),
                ),
                Browser::Chrome | Browser::Helium => (
                    format!(r#"make new tab at end of tabs of window 1 with properties {{URL:"{url}"}}"#),
                    format!(r#"set URL of active tab of (make new window) to "{url}""#),
                ),
            };
            let r = run(b, &format!(
                r#"tell application "{b}"
                    with timeout of 30 seconds
                        try
                            {new_tab}
                        on error
                            {new_window}
                        end try
                        activate
                    end timeout
                end tell
                return "ok""#
            ));
            if r.is_none() {
                debug!("{b}: script failed, opening the URL instead");
                fallback();
            }
        }
    }
}

/// For a string literal inside an AppleScript.
fn escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

/// One line per tab: "window id<TAB>tab index<TAB>url". The first line is
/// "front<TAB>window id<TAB>current tab index" for the frontmost window.
fn list_tabs(b: Browser) -> String {
    let front_tab = match b {
        Browser::Safari => "index of current tab of window 1",
        Browser::Chrome | Browser::Helium => "active tab index of window 1",
    };
    format!(r#"
set tabChar to character id 9
set res to ""
tell application "{b}"
    with timeout of 30 seconds
        try
            set res to "front" & tabChar & (id of window 1) & tabChar & ({front_tab}) & linefeed
        end try
        -- Fetch the ids first: looping over "id of every window" directly
        -- makes AppleScript ask {b} for "item 1 of id of every window".
        set wids to id of every window
        repeat with n from 1 to count of wids
            set wid to item n of wids
            try
                set urls to URL of every tab of window id wid
                repeat with i from 1 to count of urls
                    set u to item i of urls
                    if u is missing value then set u to ""
                    set res to res & wid & tabChar & i & tabChar & u & linefeed
                end repeat
            end try
        end repeat
    end timeout
end tell
return res
"#)
}

fn run(b: Browser, source: &str) -> Option<String> {
    Some(execute(b, source)?.stringValue().map(|s| s.to_string()).unwrap_or_default())
}

fn execute(b: Browser, source: &str) -> Option<Retained<NSAppleEventDescriptor>> {
    let script = NSAppleScript::initWithSource(NSAppleScript::alloc(), &NSString::from_str(source))?;
    let mut error: Option<Retained<NSDictionary<NSString, AnyObject>>> = None;
    // Returns nil on error (the generated binding assumes it never does, so call it directly).
    let result: Option<Retained<NSAppleEventDescriptor>> =
        unsafe { msg_send![&*script, executeAndReturnError: Some(&mut error)] };
    if let Some(e) = error {
        let get = |k: &str| {
            let Some(v) = e.objectForKey(&NSString::from_str(k)) else { return String::new() };
            if let Some(s) = v.downcast_ref::<NSString>() {
                s.to_string()
            } else if let Some(n) = v.downcast_ref::<NSNumber>() {
                n.integerValue().to_string()
            } else {
                String::new()
            }
        };
        let which = source.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
        log!(
            "{b} script failed: error {}: {} (script starting \"{which}\")",
            get("NSAppleScriptErrorNumber"),
            get("NSAppleScriptErrorMessage"),
        );
        return None;
    }
    result
}

/// Asks macOS whether nocast may send Apple Events to the browser, prompting if needed.
fn allowed(b: Browser, prompt: bool) -> bool {
    use crate::ffi::{AEDesc, AECreateDesc, AEDeterminePermissionToAutomateTarget, AEDisposeDesc};
    const TYPE_BUNDLE_ID: u32 = u32::from_be_bytes(*b"bund");
    const WILDCARD: u32 = u32::from_be_bytes(*b"****");
    let id = b.id();
    let mut target = AEDesc { descriptor_type: 0, data_handle: std::ptr::null_mut() };
    let status = unsafe {
        if AECreateDesc(TYPE_BUNDLE_ID, id.as_ptr().cast(), id.len() as isize, &mut target) != 0 {
            return true; // can't tell; just try
        }
        let s = AEDeterminePermissionToAutomateTarget(&target, WILDCARD, WILDCARD, prompt);
        AEDisposeDesc(&mut target);
        s
    };
    debug!(
        "{b}: permission check: {status} ({})",
        match status {
            0 => "allowed".to_string(),
            -1743 => "denied".to_string(),
            -1744 => "would need to ask".to_string(),
            -600 => format!("{b} not running"),
            _ => "unknown".to_string(),
        }
    );
    status == 0 || (prompt && status != -1743)
}

#[derive(Debug, Default)]
struct Tabs {
    front: Option<(i64, i64)>,
    tabs: Vec<(i64, i64, String)>,
}

impl Tabs {
    fn parse(text: &str) -> Tabs {
        let mut t = Tabs::default();
        for line in text.lines() {
            let mut f = line.splitn(3, '\t');
            let (Some(a), Some(b), c) = (f.next(), f.next(), f.next()) else { continue };
            let Ok(b) = b.trim().parse::<i64>() else { continue };
            if a == "front" {
                if let Some(Ok(c)) = c.map(|c| c.trim().parse::<i64>()) {
                    t.front = Some((b, c));
                }
            } else if let Ok(a) = a.trim().parse::<i64>() {
                t.tabs.push((a, b, c.unwrap_or("").to_string()));
            }
        }
        t
    }

    /// The tab to show: if the browser is in front and already on a match, the next match
    /// (or the same one if it's the only one); otherwise the front window's tab if it
    /// matches, else the first match.
    fn pick(&self, url: &str, browser_front: bool) -> Option<(i64, i64)> {
        let hits: Vec<(i64, i64)> = self
            .tabs
            .iter()
            .filter(|(_, _, u)| matches(u, url))
            .map(|(w, t, _)| (*w, *t))
            .collect();
        let first = *hits.first()?;
        let Some(i) = self.front.and_then(|f| hits.iter().position(|h| *h == f)) else { return Some(first) };
        Some(if browser_front { hits[(i + 1) % hits.len()] } else { hits[i] })
    }
}

/// "https://www.github.com/foo/bar?x" matches "github.com/foo", but not "github.community".
pub fn matches(tab_url: &str, want: &str) -> bool {
    let (a, b) = (normalize(tab_url), normalize(want));
    if b.is_empty() || !a.starts_with(&b) {
        return false;
    }
    matches!(a[b.len()..].chars().next(), None | Some('/' | '?' | '#'))
}

fn normalize(url: &str) -> String {
    let u = url.trim().to_lowercase();
    let u = u.split_once("://").map_or(u.as_str(), |(_, rest)| rest);
    let u = u.strip_prefix("www.").unwrap_or(u);
    u.trim_end_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_addresses_preserve_paths_queries_and_fragments() {
        for (input, expected) in [
            (" example.org/Doc?a=b+c&n=1#Part ", "https://example.org/Doc?a=b+c&n=1#Part"),
            ("http://example.org:8080/a%20b", "http://example.org:8080/a%20b"),
            ("localhost:3000/dev", "http://localhost:3000/dev"),
            ("127.0.0.1:8000", "http://127.0.0.1:8000"),
            ("[::1]:3000/a", "http://[::1]:3000/a"),
            ("https://localhost:9443", "https://localhost:9443"),
            ("https://server/path", "https://server/path"),
        ] {
            assert_eq!(web_url(input).unwrap().absoluteString().unwrap().to_string(), expected);
        }
        assert!(web_url("HTTPS://EXAMPLE.ORG").is_some());
        assert!(web_url("example.org/a?next=https://other.org").is_some());
    }

    #[test]
    fn rejects_invalid_addresses_and_non_web_schemes() {
        for input in ["", "   ", "two words", "incomplete", "https://", "https:///a", "file:///tmp",
            "javascript:alert(1)", "data:text/html,hi", "mailto:a@example.org", "ftp://a.example",
            "https://a.example:65536", "a.example:abc", "a.example:", "https://a.example\nother",
            "a..example", "https://user:secret@a.example", "https://a.example\\b"] {
            assert!(web_url(input).is_none(), "{input:?}");
        }
    }

    #[test]
    fn chromium_tab_selection_resolves_the_id_before_setting_the_index() {
        let tab = OpenTab { window: 7, index: 3, id: Some(42), title: String::new(), url: String::new() };
        for browser in [Browser::Chrome, Browser::Helium] {
            let script = tab_action_script(browser, &tab, TabAction::Select);
            assert!(script.contains("id of every tab of w"));
            assert!(script.contains(r#"if (item i of pageIDs as text) is "42""#));
            assert!(script.contains(r#"if pickedIndex is 0 then return "stale""#));
            assert!(script.contains("set active tab index of w to pickedIndex"));
            assert!(!script.contains("set active tab of w"));
        }
    }

    #[test]
    fn url_matching() {
        assert!(matches("https://mail.google.com/mail/u/0/#inbox", "https://mail.google.com"));
        assert!(matches("http://www.github.com/", "https://github.com"));
        assert!(matches("https://github.com/cucumbers2blue/nocast", "github.com/cucumbers2blue"));
        assert!(matches("https://github.com/?tab=1", "https://github.com/"));
        assert!(!matches("https://github.community", "https://github.com"));
        assert!(!matches("https://github.com/other", "https://github.com/cucumbers2blue"));
        assert!(!matches("", "https://github.com"));
        assert!(!matches("favorites://", "https://github.com"));
        // A domain alone matches every page of the site.
        assert!(matches("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42s", "https://youtube.com"));
        assert!(matches("https://www.youtube.com/watch?v=dQw4w9WgXcQ", "https://www.youtube.com/"));
        assert!(matches("https://YouTube.com/@channel", "youtube.com"));
    }

    #[test]
    fn picking_tabs() {
        let t = Tabs::parse(
            "front\t7\t2\n7\t1\thttps://apple.com\n7\t2\thttps://mail.google.com/a\n7\t3\t\n9\t1\thttps://mail.google.com/b\n",
        );
        assert_eq!(t.front, Some((7, 2)));
        assert_eq!(t.tabs.len(), 4);
        let gmail = "https://mail.google.com";
        // Browser in front, on a Gmail tab: go to the next Gmail tab.
        assert_eq!(t.pick(gmail, true), Some((9, 1)));
        // Browser in the background: just bring the current Gmail tab forward.
        assert_eq!(t.pick(gmail, false), Some((7, 2)));
        // Not on a match: first match. Only one match: stay on it.
        assert_eq!(t.pick("apple.com", true), Some((7, 1)));
        assert_eq!(t.pick("apple.com", false), Some((7, 1)));
        // Not open anywhere.
        assert_eq!(t.pick("https://example.com", true), None);
    }

    #[test]
    fn youtube_search_url() {
        let base = "https://www.youtube.com/results?search_query=";
        assert_eq!(youtube_url("lofi hip hop"), format!("{base}lofi+hip+hop"));
        assert_eq!(youtube_url("  rust  "), format!("{base}rust"));
        assert_eq!(youtube_url("a&b=c#d?e%f+g/h"), format!("{base}a%26b%3Dc%23d%3Fe%25f%2Bg%2Fh"));
        assert_eq!(youtube_url("say \"hi\" \\ 'x'"), format!("{base}say+%22hi%22+%5C+%27x%27"));
        assert_eq!(youtube_url("café 日本"), format!("{base}caf%C3%A9+%E6%97%A5%E6%9C%AC"));
        assert_eq!(youtube_url("a-b_c.d~e"), format!("{base}a-b_c.d~e"));
        // Safe inside an AppleScript string as is.
        let u = youtube_url("\"\\\n\t");
        assert!(!u.contains(['"', '\\', '\n', '\t']));
        assert_eq!(escape(r#"a"b\c"#), r#"a\"b\\c"#);
        // Results go to an open youtube.com tab, not music.youtube.com or m.youtube.com.
        assert!(matches(&youtube_url("x"), YOUTUBE));
        assert!(matches("https://www.youtube.com/watch?v=1", YOUTUBE));
        assert!(!matches("https://music.youtube.com/", YOUTUBE));
        assert!(!matches("https://m.youtube.com/", YOUTUBE));
    }

    #[test]
    fn navigating_reuses_the_front_tab() {
        let t = Tabs::parse("front\t7\t2\n7\t1\thttps://www.youtube.com/a\n7\t2\thttps://www.youtube.com/b\n");
        // What search_youtube passes: never cycle to the next match.
        assert_eq!(t.pick(YOUTUBE, false), Some((7, 2)));
    }

    #[test]
    fn scripts_name_the_browser() {
        let safari = list_tabs(Browser::Safari);
        assert!(safari.contains("tell application \"Safari\"") && safari.contains("(index of current tab of window 1)"));
        let chrome = list_tabs(Browser::Chrome);
        assert!(chrome.contains("tell application \"Google Chrome\"") && chrome.contains("(active tab index of window 1)"));
        assert_eq!(Browser::Chrome.id(), "com.google.Chrome");
        // Helium is Chromium: the same script as Chrome, under its own name.
        let helium = list_tabs(Browser::Helium);
        assert_eq!(helium, chrome.replace("Google Chrome", "Helium"));
        assert_eq!(Browser::Helium.id(), "net.imput.helium");
    }
}
