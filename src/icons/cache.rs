// The session decodes on its completion queue. Only tiny PNGs reach AppKit.
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFMutableData, CFNumber, CFString, CFType,
};
use objc2_image_io::{
    CGImageDestination, CGImageSource, kCGImageSourceCreateThumbnailFromImageAlways,
    kCGImageSourceThumbnailMaxPixelSize,
};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

pub(super) const LIMIT: usize = 128;
const TTL: Duration = Duration::from_secs(7 * 86400);
const MAX_BYTES: u64 = 32768;
pub(super) static IO: LazyLock<dispatch2::DispatchRetained<dispatch2::DispatchQueue>> =
    LazyLock::new(|| dispatch2::DispatchQueue::new("nocast.icons", None));

pub(super) fn thumbnail(data: &CFData) -> Option<Vec<u8>> {
    // SAFETY: ImageIO expects a CFBoolean and CFNumber for these keys.
    // The destination exclusively writes to a fresh buffer until finalized.
    unsafe {
        let source = CGImageSource::with_data(data, None)?;
        let size = CFNumber::new_i32(40);
        let options = CFDictionary::<CFString, CFType>::from_slices(
            &[
                kCGImageSourceCreateThumbnailFromImageAlways,
                kCGImageSourceThumbnailMaxPixelSize,
            ],
            &[CFBoolean::new(true), &size],
        );
        let image = source.thumbnail_at_index(0, Some(options.as_opaque()))?;
        let png = CFMutableData::new(None, 0)?;
        let dest = CGImageDestination::with_data(&png, &CFString::from_str("public.png"), 1, None)?;
        dest.add_image(&image, None);
        dest.finalize().then(|| png.to_vec())
    }
}

pub(super) fn path(site: &str) -> Option<PathBuf> {
    // A cache miss after a change in Rust's hash implementation is harmless.
    let mut key = DefaultHasher::new();
    site.hash(&mut key);
    Some(
        std::env::home_dir()?
            .join("Library/Caches/com.github.cucumbers2blue.nocast/favicons")
            .join(format!("{:016x}.png", key.finish())),
    )
}

pub(super) fn read(path: &Path) -> Option<Vec<u8>> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES || meta.modified().ok()?.elapsed().ok()? >= TTL {
        return None;
    }
    fs::read(path)
        .ok()
        .filter(|data| data.starts_with(b"\x89PNG\r\n\x1a\n"))
}

pub(super) fn write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap();
    if data.len() as u64 > MAX_BYTES {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    // All filesystem work runs on one serial queue.
    let temp = dir.join(".thumbnail.tmp");
    fs::write(&temp, data)?;
    fs::rename(temp, path)?;
    prune(dir, LIMIT)
}

fn prune(dir: &Path, limit: usize) -> std::io::Result<()> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "png")
            && let Ok(time) = entry.metadata().and_then(|m| m.modified())
        {
            files.push((time, path));
        }
    }
    files.sort_unstable_by_key(|(time, _)| *time);
    for (index, (time, path)) in files.into_iter().rev().enumerate() {
        if index >= limit || time.elapsed().is_ok_and(|age| age >= TTL) {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    fn downsizes_to_retina_pixels_and_rejects_non_images() {
        // A 64 x 32, 24-bit BMP with no row padding.
        let mut bmp = vec![0u8; 54 + 64 * 32 * 3];
        bmp[..2].copy_from_slice(b"BM");
        let len = bmp.len() as u32;
        for (offset, value) in [(2, len), (10, 54), (14, 40), (18, 64), (22, 32)] {
            bmp[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        bmp[26] = 1;
        bmp[28] = 24;
        let png = thumbnail(&CFData::from_bytes(&bmp)).unwrap();
        assert_eq!(&png[16..24], &[0, 0, 0, 40, 0, 0, 0, 20]);
        assert!(thumbnail(&CFData::from_bytes(b"<html>error</html>")).is_none());
    }

    #[test]
    fn disk_cache_reuses_fresh_icons_and_limits_age_and_count() {
        let dir = std::env::temp_dir().join(format!("nocast-icons-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let first = dir.join("first.png");
        let data = b"\x89PNG\r\n\x1a\n";
        write(&first, data).unwrap();
        assert_eq!(read(&first).unwrap(), data);
        fs::File::open(&first)
            .unwrap()
            .set_modified(SystemTime::now() - TTL)
            .unwrap();
        assert!(read(&first).is_none());
        write(&dir.join("second.png"), data).unwrap();
        assert!(!first.exists());
        write(&dir.join("third.png"), data).unwrap();
        prune(&dir, 1).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
