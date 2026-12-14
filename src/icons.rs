// Load website icons off the main thread. Only the site's origin is used.
use objc2::{AnyThread, rc::Retained};
use objc2_app_kit::{NSImage, NSRunningApplication};
use objc2_foundation::{NSData, NSString, NSURLComponents};
use std::collections::HashMap;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

pub fn origin(url: &str) -> Option<String> {
    let parts = NSURLComponents::componentsWithString(&NSString::from_str(url))?;
    let scheme = parts.scheme()?.to_string().to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") || parts.host()?.length() == 0 { return None; }
    parts.setUser(None);
    parts.setPassword(None);
    parts.setQuery(None);
    parts.setFragment(None);
    parts.setPath(Some(&NSString::new()));
    parts.string().map(|s| s.to_string())
}

pub struct Icons {
    apps: HashMap<i32, Retained<NSImage>>,
    sites: HashMap<String, (Option<Retained<NSImage>>, Instant)>,
    fetch: Sender<String>,
    globe: Option<Retained<NSImage>>,
}

impl Icons {
    pub fn new() -> Self {
        let (fetch, requests) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            for site in requests {
                let data = ["favicon.ico", "apple-touch-icon.png"].iter().find_map(|file| {
                    let url = format!("{site}/{file}");
                    let output = std::process::Command::new("/usr/bin/curl").args([
                        "-q", "--globoff", "-fsSL", "--proto", "=http,https", "--proto-redir", "=http,https",
                        "--max-time", "3", "--max-redirs", "3", "--max-filesize", "524288", "--", &url,
                    ]).output().ok()?;
                    (output.status.success() && !output.stdout.is_empty() && !output.stdout.starts_with(b"<"))
                        .then_some(output.stdout)
                });
                crate::launcher::on_main(move || {
                    crate::launcher::with(|l| l.icon_loaded(site, data));
                });
            }
        });
        Self { apps: HashMap::new(), sites: HashMap::new(), fetch,
            globe: NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str("globe"), None) }
    }

    pub fn app(&mut self, pid: i32) -> Option<Retained<NSImage>> {
        if let Some(image) = self.apps.get(&pid) { return Some(image.clone()); }
        let image = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?.icon()?;
        if self.apps.len() >= 256 { self.apps.clear(); }
        self.apps.insert(pid, image.clone());
        Some(image)
    }

    pub fn site(&mut self, site: Option<&str>) -> Option<Retained<NSImage>> {
        let Some(site) = site else { return self.globe.clone() };
        if let Some((img, since)) = self.sites.get(site)
            && (img.is_some() || since.elapsed() < Duration::from_secs(300))
        {
            return img.clone().or_else(|| self.globe.clone());
        }
        if self.sites.len() >= 512 { self.sites.retain(|_, (_, t)| t.elapsed() < Duration::from_secs(300)); }
        self.sites.insert(site.into(), (None, Instant::now()));
        let _ = self.fetch.send(site.into());
        self.globe.clone()
    }

    pub fn store(&mut self, site: String, bytes: Option<Vec<u8>>) -> Option<Retained<NSImage>> {
        let image = bytes.and_then(|bytes| NSImage::initWithData(NSImage::alloc(), &NSData::from_vec(bytes)));
        self.sites.insert(site, (image.clone(), Instant::now()));
        image.or_else(|| self.globe.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn favicon_uses_only_the_origin() {
        assert_eq!(origin("https://name:secret@example.org:8443/private?q=123#frag").as_deref(), Some("https://example.org:8443"));
        assert!(origin("file:///tmp/test.html").is_none());
        assert!(origin("about:blank").is_none());
    }
}
