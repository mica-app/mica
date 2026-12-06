//! Thumbnails: ImageIO decode at display size and a byte-capped LRU (plan §9).

use std::collections::VecDeque;

use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    kCGColorSpaceSRGB,
};
use objc2_image_io::{
    CGImageSource, kCGImageSourceCreateThumbnailFromImageAlways,
    kCGImageSourceShouldCacheImmediately, kCGImageSourceThumbnailMaxPixelSize,
};

pub const CACHE_BYTES: usize = 8 * 1024 * 1024;

/// `i.ytimg.com` thumbnail URL for a video id; `None` unless the id has YouTube's shape,
/// so an untrusted id cannot change the path.
pub fn thumb_url(video_id: &str) -> Option<String> {
    let ok = video_id.len() == 11
        && video_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    ok.then(|| format!("https://i.ytimg.com/vi/{video_id}/mqdefault.jpg"))
}

/// Decode JPEG/PNG bytes into a bitmap whose longest side is at most `max_px`
/// (ImageIO never upscales a thumbnail). Runs on the blocking pool.
pub fn decode(bytes: &[u8], max_px: i32) -> Option<CFRetained<CGImage>> {
    let data = CFData::from_bytes(bytes);
    let max = CFNumber::new_i32(max_px);
    let yes: &CFType = CFBoolean::new(true).as_ref();
    // SAFETY: the keys are ImageIO's own constants and the values have the documented
    // types (CFBoolean, CFNumber).
    unsafe {
        let src = CGImageSource::with_data(&data, None)?;
        let opts = CFDictionary::<CFString, CFType>::from_slices(
            &[
                kCGImageSourceCreateThumbnailFromImageAlways,
                kCGImageSourceShouldCacheImmediately,
                kCGImageSourceThumbnailMaxPixelSize,
            ],
            &[yes, yes, max.as_ref()],
        );
        let thumb = src.thumbnail_at_index(0, Some(opts.as_opaque()))?;
        repack(&thumb)
    }
}

/// Redraw as 16-bit xRGB1555 (plan §9: half the bytes of 32-bit; banding is not
/// visible at thumbnail size). `MICA_THUMB_BPP=32` keeps 8 bits per channel.
fn repack(img: &CGImage) -> Option<CFRetained<CGImage>> {
    let (w, h) = (CGImage::width(Some(img)), CGImage::height(Some(img)));
    let sixteen = std::env::var_os("MICA_THUMB_BPP").is_none_or(|v| v != "32");
    // kCGImageAlphaNoneSkipFirst | kCGBitmapByteOrder16Little / 32Little.
    let (bpc, info) = if sixteen {
        (5, 6 | (1 << 12))
    } else {
        (8, 6 | (2 << 12))
    };
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    // SAFETY: null data lets CoreGraphics allocate; the format pair is a supported one.
    let ctx =
        unsafe { CGBitmapContextCreate(std::ptr::null_mut(), w, h, bpc, 0, Some(&space), info) }?;
    CGContext::draw_image(
        Some(&ctx),
        CGRect::new(CGPoint::ZERO, CGSize::new(w as f64, h as f64)),
        Some(img),
    );
    CGBitmapContextCreateImage(Some(&ctx))
}

pub fn cost(img: &CGImage) -> usize {
    CGImage::bytes_per_row(Some(img)) * CGImage::height(Some(img))
}

/// Least-recently-used map with a byte budget. Small (tens of entries), so a deque
/// with linear search is enough.
pub struct Lru<V> {
    cap: usize,
    used: usize,
    entries: VecDeque<(String, V, usize)>,
}

impl<V: Clone> Lru<V> {
    pub fn new(cap: usize) -> Self {
        Lru {
            cap,
            used: 0,
            entries: VecDeque::new(),
        }
    }

    pub fn get(&mut self, key: &str) -> Option<V> {
        let i = self.entries.iter().position(|e| e.0 == key)?;
        let e = self.entries.remove(i)?;
        let v = e.1.clone();
        self.entries.push_back(e);
        Some(v)
    }

    pub fn put(&mut self, key: String, v: V, cost: usize) {
        if let Some(i) = self.entries.iter().position(|e| e.0 == key) {
            self.used -= self.entries.remove(i).map_or(0, |e| e.2);
        }
        self.used += cost;
        self.entries.push_back((key, v, cost));
        while self.used > self.cap {
            match self.entries.pop_front() {
                Some(e) => self.used -= e.2,
                None => break,
            }
        }
    }

    #[cfg(test)]
    pub fn used(&self) -> usize {
        self.used
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_evicts_least_recent_within_budget() {
        let mut c = Lru::new(10);
        c.put("a".into(), 1, 4);
        c.put("b".into(), 2, 4);
        assert_eq!(c.get("a"), Some(1)); // a is now most recent
        c.put("c".into(), 3, 4); // 12 > 10: evicts b
        assert_eq!(c.get("b"), None);
        assert_eq!(c.get("a"), Some(1));
        assert_eq!(c.used(), 8);
        c.put("a".into(), 9, 2); // replace keeps the count right
        assert_eq!(c.used(), 6);
        c.put("big".into(), 0, 11); // bigger than the cap: nothing kept
        assert_eq!(c.used(), 0);
    }

    #[test]
    fn thumb_url_rejects_odd_ids() {
        assert_eq!(
            thumb_url("dQw4w9WgXcQ").as_deref(),
            Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg")
        );
        assert!(thumb_url("../../x/abcd").is_none());
        assert!(thumb_url("short").is_none());
    }

    #[test]
    fn decode_caps_size() {
        // 1×1 PNG.
        let png: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D, 0x49, 0x48, 0x44, 0x52,
            0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1F, 0x15, 0xC4, 0x89, 0, 0, 0, 0x0D, 0x49,
            0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0, 1, 0, 0, 5, 0, 1, 0x0D, 0x0A, 0x2D, 0xB4, 0, 0,
            0, 0, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let img = decode(png, 480).expect("decodes");
        assert_eq!(CGImage::width(Some(&img)), 1);
        assert!(decode(b"not an image", 480).is_none());
    }
}
