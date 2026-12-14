mod cache;
// Load website icons off the main thread. Only the site's origin is used.
use crate::search::Icon;
use objc2::{AnyThread, rc::Retained};
use objc2_app_kit::NSWorkspace;
use objc2_app_kit::{NSImage, NSRunningApplication};
use objc2_foundation::{NSData, NSString, NSURLComponents};
use objc2_foundation::{
    NSError, NSHTTPURLResponse, NSMutableURLRequest, NSURL, NSURLResponse, NSURLSession,
    NSURLSessionConfiguration,
};
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub fn origin(url: &str) -> Option<String> {
    let parts = NSURLComponents::componentsWithString(&NSString::from_str(url))?;
    let scheme = parts.scheme()?.to_string().to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") || parts.host()?.length() == 0 {
        return None;
    }
    parts.setUser(None);
    parts.setPassword(None);
    parts.setQuery(None);
    parts.setFragment(None);
    parts.setPath(Some(&NSString::new()));
    parts.string().map(|s| s.to_string())
}

#[derive(Clone, Copy)]
pub enum Source {
    Disk,
    Favicon,
    Touch,
}

pub struct Icons {
    apps: HashMap<i32, Retained<NSImage>>,
    sites: HashMap<String, (Option<Retained<NSImage>>, Instant)>,
    session: Retained<NSURLSession>,
    globe: Option<Retained<NSImage>>,
}

impl Icons {
    pub fn new() -> Self {
        let cfg = NSURLSessionConfiguration::ephemeralSessionConfiguration();
        cfg.setHTTPCookieStorage(None);
        cfg.setURLCredentialStorage(None);
        cfg.setURLCache(None);
        cfg.setTimeoutIntervalForResource(4.0);
        cfg.setHTTPMaximumConnectionsPerHost(2);
        Self {
            apps: HashMap::new(),
            sites: HashMap::new(),
            session: NSURLSession::sessionWithConfiguration(&cfg),
            globe: NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("globe"),
                None,
            ),
        }
    }

    pub fn image(&mut self, icon: &Icon) -> Option<Retained<NSImage>> {
        match icon {
            Icon::App(pid) => {
                if let Some(image) = self.apps.get(pid) {
                    return Some(image.clone());
                }
                let image =
                    NSRunningApplication::runningApplicationWithProcessIdentifier(*pid)?.icon()?;
                if self.apps.len() >= cache::LIMIT {
                    self.apps.clear();
                }
                self.apps.insert(*pid, image.clone());
                Some(image)
            }
            Icon::File(path) => Some(
                NSWorkspace::sharedWorkspace()
                    .iconForFile(&NSString::from_str(&path.to_string_lossy())),
            ),
            Icon::Generic => self.globe.clone(),
            Icon::Site(site) => {
                if let Some((img, since)) = self.sites.get(site)
                    && (img.is_some() || since.elapsed() < Duration::from_secs(300))
                {
                    return img.clone().or_else(|| self.globe.clone());
                }
                if self.sites.len() >= cache::LIMIT
                    && let Some(oldest) = self
                        .sites
                        .iter()
                        .min_by_key(|(_, (_, t))| *t)
                        .map(|(k, _)| k.clone())
                {
                    self.sites.remove(&oldest);
                }
                self.sites.insert(site.clone(), (None, Instant::now()));
                let site = site.clone();
                cache::IO.exec_async(move || {
                    let bytes = cache::path(&site).and_then(|path| cache::read(&path));
                    deliver(site, bytes, Source::Disk);
                });
                self.globe.clone()
            }
        }
    }

    fn fetch(&self, site: String, source: Source) {
        let file = match source {
            Source::Favicon => "favicon.ico",
            Source::Touch => "apple-touch-icon.png",
            Source::Disk => return,
        };
        let Some(url) = NSURL::URLWithString(&NSString::from_str(&format!("{site}/{file}"))) else {
            return;
        };
        let request = NSMutableURLRequest::requestWithURL(&url);
        request.setValue_forHTTPHeaderField(
            Some(&NSString::from_str("bytes=0-524287")),
            &NSString::from_str("Range"),
        );
        let done = block2::RcBlock::new(
            move |data: *mut NSData, response: *mut NSURLResponse, _: *mut NSError| {
                // The callback owns neither argument. Decode only successful, small responses.
                let status = unsafe { response.as_ref() }
                    .and_then(|r| r.downcast_ref::<NSHTTPURLResponse>())
                    .map_or(0, |r| r.statusCode());
                let bytes = unsafe { data.as_ref() }
                    .filter(|d| (200..300).contains(&status) && (1..=524288).contains(&d.length()))
                    .and_then(|d| cache::thumbnail(d.as_ref()));
                if let Some(png) = &bytes
                    && let Some(path) = cache::path(&site)
                {
                    let png = png.clone();
                    cache::IO.exec_async(move || {
                        let _ = cache::write(&path, &png);
                    });
                }
                deliver(site.clone(), bytes, source);
            },
        );
        // SAFETY: the captured String is immutable and the session retains the block.
        unsafe {
            self.session
                .dataTaskWithRequest_completionHandler(&request, &done)
        }
        .resume();
    }

    pub fn store(
        &mut self,
        site: &str,
        bytes: Option<Vec<u8>>,
        source: Source,
    ) -> Option<Retained<NSImage>> {
        let slot = self.sites.get_mut(site)?;
        let image =
            bytes.and_then(|data| NSImage::initWithData(NSImage::alloc(), &NSData::from_vec(data)));
        if image.is_none() && !matches!(source, Source::Touch) {
            self.fetch(
                site.into(),
                match source {
                    Source::Disk => Source::Favicon,
                    _ => Source::Touch,
                },
            );
            return None;
        }
        *slot = (image.clone(), Instant::now());
        image
    }
}

fn deliver(site: String, bytes: Option<Vec<u8>>, source: Source) {
    crate::launcher::on_main(move || {
        crate::launcher::with(|l| l.icon_loaded(site, bytes, source));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn favicon_uses_only_the_origin() {
        assert_eq!(
            origin("https://name:secret@example.org:8443/private?q=123#frag").as_deref(),
            Some("https://example.org:8443")
        );
        assert!(origin("file:///tmp/test.html").is_none());
        assert!(origin("about:blank").is_none());
    }
}
