//! Native browser integration. Safari, Chrome and Helium share one worker.
use crate::events::{Client, Value, all, at, by_id, number, text};
use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2_foundation::NSAppleEventDescriptor as Desc;
use std::sync::LazyLock;
use crate::config::Browser;
use objc2::rc::Retained;
use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSArray, NSError, NSURL, NSURLComponents, NSString};
impl Browser {
    pub fn id(self) -> &'static str {
        match self {
            Browser::Safari => "com.apple.Safari",
            Browser::Chrome => "com.google.Chrome",
            Browser::Helium => "net.imput.helium",
        }
    }
}

/// macOS display name.
impl std::fmt::Display for Browser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Browser::Safari => "Safari",
            Browser::Chrome => "Google Chrome",
            Browser::Helium => "Helium",
        })
    }
}

/// Accept web addresses only. Never route typed input to arbitrary URL handlers.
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

/// Open via a specific app, independent of the default handler for a URL scheme.
fn launch(input: &str, bundle: &str) -> bool {
    let Some(url) = NSURL::URLWithString(&NSString::from_str(input)) else { return false };
    let ws = NSWorkspace::sharedWorkspace();
    let Some(app) = ws.URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle)) else {
        log!("application {bundle} not found");
        return false;
    };
    let done = block2::RcBlock::new(|_: *mut NSRunningApplication, err: *mut NSError| {
        if let Some(err) = unsafe { err.as_ref() } {
            log!("could not open address (error {})", err.code());
        }
    });
    ws.openURLs_withApplicationAtURL_configuration_completionHandler(
        &NSArray::from_slice(&[&*url]), &app, &NSWorkspaceOpenConfiguration::configuration(), Some(&done),
    );
    true
}

const CHAT_APP: &str = "com.openai.codex";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chat { Desktop(i32), Web }

impl Chat {
    pub fn current() -> Self {
        NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(CHAT_APP))
            .iter().find(|app| !app.isTerminated() && app.isFinishedLaunching())
            .map_or(Self::Web, |app| Self::Desktop(app.processIdentifier()))
    }

    fn url(self, query: &str) -> String {
        // Encode the whole question as a single value. Never interpret pasted
        // ampersands, fragments or plus signs as additional link parameters.
        let q = encode_query(query, "%20");
        match self {
            Self::Desktop(_) => format!("codex://new?prompt={q}"),
            Self::Web => format!("https://chatgpt.com/?q={q}&hints=search"),
        }
    }

    pub fn open(self, query: &str, browser: Browser) -> bool {
        let bundle = match self { Self::Desktop(_) => CHAT_APP, Self::Web => browser.id() };
        launch(&self.url(query), bundle)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Tab {
    pub pid: i32,
    window: String,
    index: i32,
    id: Option<String>,
    pub title: String,
    pub url: String,
    active: bool,
}

impl Browser {
    fn tab_code(self) -> &'static [u8; 4] {
        if self == Self::Safari { b"bTab" } else { b"CrTb" }
    }
    fn url_code(self) -> &'static [u8; 4] {
        if self == Self::Safari { b"pURL" } else { b"URL " }
    }
}

fn string(value: &Desc) -> String {
    value.stringValue().map(|v| v.to_string()).unwrap_or_default()
}

fn window(b: Browser, id: &str) -> Option<Value> {
    let key = if b == Browser::Safari { number(id.parse().ok()?) } else { text(id) };
    Some(by_id(b"cwin", &Desc::nullDescriptor(), &key))
}

pub fn enqueue(work: impl FnOnce() + Send + 'static) {
    static QUEUE: LazyLock<DispatchRetained<DispatchQueue>> =
        LazyLock::new(|| DispatchQueue::new("nocast.browser", DispatchQueueAttr::SERIAL));
    QUEUE.exec_async(move || objc2::rc::autoreleasepool(|_| work()));
}

fn running_app(b: Browser) -> Option<Retained<NSRunningApplication>> {
    NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(b.id())).firstObject()
}

// Fetch whole columns per window, independent of the number of tabs.
pub fn tabs(b: Browser, prompt: bool) -> Option<Vec<Tab>> {
    let Some(app) = running_app(b) else { return Some(vec![]) };
    if !allowed(b, prompt) { return None; }
    let pid = app.processIdentifier();
    let client = Client::new(pid);
    let mut tabs = vec![];
    let windows = client.list(&all(b"cwin", &Desc::nullDescriptor()), b"ID  ")?;
    for (n, wid) in windows.iter().enumerate() {
        let id = string(wid);
        let win = window(b, &id)?;
        let pages = all(b.tab_code(), &win);
        let ids = if b == Browser::Safari { None } else { Some(client.list(&pages, b"ID  ")?) };
        let titles = client.list(&pages, b"pnam")?;
        let urls = client.list(&pages, b.url_code())?;
        if titles.len() != urls.len() || ids.as_ref().is_some_and(|v| v.len() != urls.len()) { return None; }
        let active = if n != 0 { None } else if b == Browser::Safari {
            client.get(&crate::events::property(&win, b"cTab"), b"pidx")
        } else { client.get(&win, b"acTI") };
        for (i, url) in urls.iter().enumerate() {
            let index = (i+1) as i32;
            tabs.push(Tab { pid, window: id.clone(), index, id: ids.as_ref().map(|v| string(&v[i])),
                title: string(&titles[i]), url: string(url),
                active: active.as_ref().is_some_and(|v| v.int32Value() == index) });
        }
    }
    debug!("{} browser tabs indexed", tabs.len());
    Some(tabs)
}

impl Tab {
    // Chromium exposes stable IDs. Safari exposes positions, which must be
    // revalidated before selecting or closing anything from a cached list.
    fn act(&self, b: Browser, close: bool, navigate: Option<&str>) -> Option<()> {
        let app = running_app(b)?;
        if app.processIdentifier() != self.pid { return None; }
        let client = Client::new(self.pid);
        let win = window(b, &self.window)?;
        let (page, index) = if let Some(id) = &self.id {
            let ids = client.list(&all(b.tab_code(), &win), b"ID  ")?;
            let i = ids.iter().position(|x| string(x) == *id)?;
            (by_id(b.tab_code(), &win, &text(id)), i as i32 + 1)
        } else {
            let page = at(b.tab_code(), &win, self.index);
            if string(&*client.get(&page, b.url_code())?) != self.url { return None; }
            if close && string(&*client.get(&page, b"pnam")?) != self.title { return None; }
            (page, self.index)
        };
        if close { return client.close(&page).then_some(()); }
        let selected = if b == Browser::Safari { client.set(&win, b"cTab", &page) }
            else { client.set(&win, b"acTI", &number(index)) };
        if !selected { return None; }
        if let Some(url) = navigate { client.set(&page, b.url_code(), &text(url)).then_some(())?; }
        client.set(&win, b"pmnd", &Desc::descriptorWithBoolean(0));
        client.set(&win, b"pidx", &number(1));
        let pid = self.pid;
        crate::launcher::on_main(move || crate::activate(pid));
        Some(())
    }

    pub fn perform(self, b: Browser, close: bool) {
        enqueue(move || {
            let success = self.act(b, close, None).is_some();
            if !success { log!("browser tab changed or unavailable"); }
            if close || !success { crate::launcher::on_main(|| { crate::launcher::with(|l| l.refresh(true)); }); }
        });
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Intent { Typed, Shortcut, YouTube }

fn pick<'a>(pages: &'a [Tab], url: &str, intent: Intent, front: bool) -> Option<&'a Tab> {
    let site = match intent {
        Intent::YouTube => Some(normalize(YOUTUBE)),
        Intent::Shortcut => Some(normalize(url)),
        Intent::Typed => None,
    };
    let mut hits = pages.iter().filter(|tab| match &site {
        Some(want) => normalized_match(&normalize(&tab.url), want),
        None => same_address(&tab.url, url),
    });
    let first = hits.next()?;
    let active = if first.active { first } else if let Some(tab) = hits.find(|tab| tab.active) {
        tab
    } else { return Some(first) };
    if front && intent == Intent::Shortcut { hits.next().or(Some(first)) } else { Some(active) }
}

// A bare site can focus a deep link. Explicit paths, query strings and
// fragments identify individual pages. Keep their case and query values intact.
pub fn same_address(tab: &str, input: &str) -> bool {
    fn split(s: &str) -> (&str, &str) {
        let raw = s.split_once("://").map_or(s, |(_, tail)| tail);
        let (host, path) = raw.split_at(raw.find(['/', '?', '#']).unwrap_or(raw.len()));
        let host = if host.get(..4).is_some_and(|x| x.eq_ignore_ascii_case("www.")) { &host[4..] } else { host };
        (host, path.strip_prefix('/').unwrap_or(path))
    }
    let (a, path) = split(tab);
    let (b, want) = split(input);
    !a.is_empty() && a.eq_ignore_ascii_case(b) && (want.is_empty() || path == want)
}

pub fn address(input: &str) -> Option<String> {
    let s = input.trim();
    if !(s.contains('.') || s.contains(':') || s.eq_ignore_ascii_case("localhost")) { return None; }
    Some(web_url(s)?.absoluteString()?.to_string())
}

pub fn open(url: &str, b: Browser) { go(url.into(), b, Intent::Shortcut); }
pub fn typed(url: String, b: Browser) { go(url, b, Intent::Typed); }
pub fn search_youtube(query: &str, b: Browser) { go(youtube_url(query), b, Intent::YouTube); }

fn go(url: String, b: Browser, intent: Intent) {
    enqueue(move || {
        let front = running_app(b).is_some_and(|app| app.isActive());
        let pages = tabs(b, true);
        if let Some(tab) = pages.as_deref().and_then(|p| pick(p, &url, intent, front)) {
            // Never open a duplicate if selection raced a tab move.
            if tab.act(b, false, (intent == Intent::YouTube).then_some(&url)).is_none() {
                log!("could not focus existing {b} tab");
            }
            return;
        }
        crate::launcher::on_main(move || { launch(&url, b.id()); });
    });
}

const YOUTUBE: &str = "https://youtube.com";

/// https://www.youtube.com/results?search_query=<query, form-encoded>
pub fn youtube_url(query: &str) -> String {
    format!("https://www.youtube.com/results?search_query={}", encode_query(query, "+"))
}

fn encode_query(query: &str, space: &str) -> String {
    let mut q = String::new();
    for byte in query.trim().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => q.push(byte as char),
            b' ' => q.push_str(space),
            _ => q.push_str(&format!("%{byte:02X}")),
        }
    }
    q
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

/// "github.com/foo/bar?x" matches "github.com/foo", but not "github.community".
pub fn normalized_match(a: &str, b: &str) -> bool {
    if b.is_empty() || !a.starts_with(b) {
        return false;
    }
    matches!(a[b.len()..].chars().next(), None | Some('/' | '?' | '#'))
}

pub fn normalize(url: &str) -> String {
    let u = url.trim();
    let u = u.split_once("://").map_or(u, |(_, rest)| rest);
    let u = if u.get(..4).is_some_and(|prefix| prefix.eq_ignore_ascii_case("www.")) { &u[4..] } else { u };
    u.trim_end_matches('/').to_lowercase()
}

#[cfg(test)]
impl Tab {
    pub fn fixture(pid: i32, title: &str, url: &str) -> Self {
        Self { pid, title: title.into(), url: url.into(), ..Self::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(tab_url: &str, want: &str) -> bool {
        normalized_match(&normalize(tab_url), &normalize(want))
    }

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
    fn chat_queries_are_encoded_once_and_cannot_change_the_destination() {
        let query = " C++ &path=/tmp? #café %20 ";
        let value = "C%2B%2B%20%26path%3D%2Ftmp%3F%20%23caf%C3%A9%20%2520";
        assert_eq!(Chat::Desktop(1).url(query), format!("codex://new?prompt={value}"));
        assert_eq!(Chat::Web.url(query), format!("https://chatgpt.com/?q={value}&hints=search"));
        for chat in [Chat::Desktop(42), Chat::Web] {
            let url = NSURL::URLWithString(&NSString::from_str(&chat.url(query))).unwrap();
            assert_eq!(url.absoluteString().unwrap().to_string(), chat.url(query));
        }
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
        // Results go to an open youtube.com tab, not music.youtube.com or m.youtube.com.
        assert!(matches(&youtube_url("x"), YOUTUBE));
        assert!(matches("https://www.youtube.com/watch?v=1", YOUTUBE));
        assert!(!matches("https://music.youtube.com/", YOUTUBE));
        assert!(!matches("https://m.youtube.com/", YOUTUBE));
    }

    #[test]
    fn address_selection_is_not_a_prefix_search() {
        assert!(same_address("https://www.x.com/home", "https://x.com/"));
        assert!(same_address("https://example.org/A?q=1#top", "https://EXAMPLE.org/A?q=1#top"));
        assert!(!same_address("https://example.org/A", "https://example.org/a"));
        assert!(!same_address("https://example.org/a/b", "https://example.org/a"));
        assert!(!same_address("https://example.org/?a=1", "https://example.org/?a=2"));
        assert!(!same_address("https://example.org.uk", "https://example.org"));
    }

    #[test]
    fn shortcuts_cycle_but_typed_sites_and_youtube_reuse_the_active_tab() {
        let pages = [Tab { url: "https://youtube.com/a".into(), active: true, ..Tab::default() },
                     Tab { url: "https://youtube.com/b".into(), ..Tab::default() }];
        for (intent, front, i) in [(Intent::Typed, true, 0), (Intent::YouTube, true, 0),
            (Intent::Shortcut, false, 0), (Intent::Shortcut, true, 1)] {
            assert_eq!(pick(&pages, YOUTUBE, intent, front).unwrap().url, pages[i].url);
        }
        assert!(pick(&pages, "https://example.org", Intent::Typed, true).is_none());
    }
}
