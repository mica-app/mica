//! Thumbnails: ImageIO decode at display size into BGRA IOSurfaces, and a byte-capped
//! LRU (plan §9, review O-3).

use std::collections::VecDeque;

use objc2::runtime::AnyObject;
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect,
    CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_image_io::{
    CGImageSource, kCGImagePropertyPixelHeight, kCGImagePropertyPixelWidth,
    kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
    kCGImageSourceShouldCache, kCGImageSourceThumbnailMaxPixelSize,
};
use objc2_io_surface::{
    IOSurfaceLockOptions, IOSurfacePurgeabilityState, IOSurfaceRef, kIOSurfaceBytesPerElement,
    kIOSurfaceHeight, kIOSurfacePixelFormat, kIOSurfaceWidth,
};

/// Plan §9 (a): the decoded-image LRU starts at 8 MB.
pub const CACHE_BYTES: usize = 8 * 1024 * 1024;
/// Largest image Mica will decode: a 1 MB file can declare huge dimensions and inflate
/// to hundreds of MB (security review). YouTube's largest thumbnails are 1280 × 720.
const MAX_SIDE: i64 = 8192;
const MAX_PIXELS: i64 = 25_000_000;

/// Plan §6: at most 6 image requests at once.
pub const MAX_CONCURRENT: usize = 6;

/// `i.ytimg.com` thumbnail URL for a video id; `None` unless the id has YouTube's shape,
/// so an untrusted id cannot change the path.
pub fn thumb_url(video_id: &str) -> Option<String> {
    thumb_url_named(video_id, "mqdefault")
}

/// Another of YouTube's thumbnail names, such as `hq720` (1280 × 720) for the watch page.
pub fn thumb_url_named(video_id: &str, name: &str) -> Option<String> {
    let ok = video_id.len() == 11
        && video_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    ok.then(|| format!("https://i.ytimg.com/vi/{video_id}/{name}.jpg"))
}

/// A decoded thumbnail: 32-bit BGRA pixels in an IOSurface. Core Animation shows it
/// without a converted copy, and it can be emptied at once on eviction (review O-3:
/// 16-bit CGImages made Core Animation keep 32-bit copies, 7x the pixel bytes).
pub struct Surface(CFRetained<IOSurfaceRef>);

// SAFETY: IOSurface is thread-safe (objc2 marks the bridged `IOSurface` class Send and
// Sync); the pixels are written once, before the surface leaves the decoding thread.
unsafe impl Send for Surface {}

impl Surface {
    /// What goes into `CALayer.contents` (IOSurfaceRef is toll-free bridged to IOSurface).
    pub fn as_contents(&self) -> &AnyObject {
        // SAFETY: an IOSurfaceRef is an Objective-C object (`IOSurface`).
        unsafe { &*(&*self.0 as *const IOSurfaceRef as *const AnyObject) }
    }

    pub fn bytes(&self) -> usize {
        self.0.alloc_size()
    }

    #[cfg(test)]
    pub fn width(&self) -> usize {
        self.0.width()
    }

    /// Free the pixels now. The render server may keep its reference until its next
    /// commit, which for an occluded window can be never; purging frees the pages anyway.
    pub fn purge(&self) {
        // SAFETY: a valid surface; the previous state is not needed.
        unsafe {
            self.0.set_purgeable(
                IOSurfacePurgeabilityState::PurgeableEmpty.0,
                std::ptr::null_mut(),
            );
        }
    }
}

/// Image sources for a card, best first: Shorts use YouTube's full vertical image
/// (`oar2`, 1080 × 1920), then the first frame (268 × 480), then the feed's own source;
/// 16:9 cards use `hq720` (1280 × 720) when the cell is wider than `mqdefault`'s 320 px,
/// falling back to `mqdefault`. Empty for an id that is not a video id.
pub fn card_sources(id: &str, short: bool, cell_px: f64, feed: Option<&str>) -> Vec<String> {
    let names: &[&str] = if short {
        &["oar2", "frame0"]
    } else if cell_px > 320.0 {
        &["hq720", "mqdefault"]
    } else {
        &["mqdefault"]
    };
    let mut v: Vec<String> = names
        .iter()
        .filter_map(|n| thumb_url_named(id, n))
        .collect();
    if short && !v.is_empty() {
        v.extend(feed.map(String::from));
    }
    v
}

/// The first source in `urls` that both fetches and decodes. A missing image (404) or
/// one that does not decode moves on to the next; `None` when all fail.
pub async fn first_working<T, F, D>(
    urls: &[String],
    fetch: impl Fn(String) -> F,
    decode: impl Fn(Vec<u8>) -> D,
) -> Option<T>
where
    F: Future<Output = Option<Vec<u8>>>,
    D: Future<Output = Option<T>>,
{
    for u in urls {
        if let Some(bytes) = fetch(u.clone()).await
            && let Some(t) = decode(bytes).await
        {
            return Some(t);
        }
    }
    None
}

/// The decoded-image budget for the visible cards: their pixels at 4 bytes, plus room
/// for two rows of prefetch (×1.5), between 8 and 24 MB.
pub fn cache_cap(visible_px: f64) -> usize {
    ((visible_px * 4.0 * 1.5) as usize).clamp(CACHE_BYTES, 3 * CACHE_BYTES)
}

/// Decode JPEG/PNG bytes to at most `max_px` on the longest side (ImageIO never
/// upscales) into a BGRA IOSurface. Runs on the blocking pool.
pub fn decode(bytes: &[u8], max_px: i32) -> Option<Surface> {
    decode_with(bytes, max_px, None)
}

/// Pixels as BGRA bytes: (pixels, width, height, bytes per row).
pub type Bake<'a> = &'a dyn Fn(&mut [u8], usize, usize, usize);

/// [`decode`], then `bake` changes the pixels in place before the surface is shared (the
/// large Home picture gets its fade written into the pixels, so scrolling draws no masks).
pub fn decode_with(bytes: &[u8], max_px: i32, bake: Option<Bake>) -> Option<Surface> {
    let data = CFData::from_bytes(bytes);
    let max = CFNumber::new_i32(max_px);
    let yes: &CFType = CFBoolean::new(true).as_ref();
    let no: &CFType = CFBoolean::new(false).as_ref();
    // SAFETY: ImageIO's own keys with the documented value types (CFBoolean, CFNumber).
    let img = unsafe {
        let src = CGImageSource::with_data(&data, None)?;
        if !size_ok(&src) {
            eprintln!("mica: thumbnail: refused (size)");
            return None;
        }
        let opts = CFDictionary::<CFString, CFType>::from_slices(
            &[
                kCGImageSourceCreateThumbnailFromImageAlways,
                kCGImageSourceCreateThumbnailWithTransform,
                kCGImageSourceShouldCache,
                kCGImageSourceThumbnailMaxPixelSize,
            ],
            &[yes, yes, no, max.as_ref()],
        );
        src.thumbnail_at_index(0, Some(opts.as_opaque()))?
    };
    let (w, h) = (CGImage::width(Some(&img)), CGImage::height(Some(&img)));
    let num = |v: i64| CFNumber::new_i64(v);
    let (nw, nh, four) = (num(w as i64), num(h as i64), num(4));
    let fmt = num(i64::from(u32::from_be_bytes(*b"BGRA")));
    // SAFETY: IOSurface property keys with CFNumber values, as documented.
    let surf = unsafe {
        let props = CFDictionary::<CFString, CFType>::from_slices(
            &[
                kIOSurfaceWidth,
                kIOSurfaceHeight,
                kIOSurfaceBytesPerElement,
                kIOSurfacePixelFormat,
            ],
            &[nw.as_ref(), nh.as_ref(), four.as_ref(), fmt.as_ref()],
        );
        IOSurfaceRef::new(props.as_opaque())?
    };
    // SAFETY: framework constants, only read.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    let info = CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::NoneSkipFirst.0;
    // SAFETY: the surface stays locked while CoreGraphics draws into its memory, with the
    // surface's own row stride, and the context is dropped before unlocking.
    unsafe {
        surf.lock(IOSurfaceLockOptions::empty(), std::ptr::null_mut());
        let ctx = CGBitmapContextCreate(
            surf.base_address().as_ptr(),
            w,
            h,
            8,
            surf.bytes_per_row(),
            Some(&space),
            info,
        );
        if let Some(ctx) = &ctx {
            let rect = CGRect::new(CGPoint::ZERO, CGSize::new(w as f64, h as f64));
            CGContext::draw_image(Some(ctx), rect, Some(&img));
        }
        let ok = ctx.is_some();
        drop(ctx);
        if let (true, Some(f)) = (ok, bake) {
            let stride = surf.bytes_per_row();
            let px = std::slice::from_raw_parts_mut(
                surf.base_address().as_ptr().cast::<u8>(),
                stride * h,
            );
            f(px, w, h, stride);
        }
        surf.unlock(IOSurfaceLockOptions::empty(), std::ptr::null_mut());
        ok.then_some(Surface(surf))
    }
}

/// Whether the image's declared size is within [`MAX_SIDE`] and [`MAX_PIXELS`].
fn size_ok(src: &CGImageSource) -> bool {
    // SAFETY: index 0 exists for any source ImageIO accepted; no options.
    let Some(props) = (unsafe { src.properties_at_index(0, None) }) else {
        return false;
    };
    // SAFETY: ImageIO's property dictionary has CFString keys, and the pixel sizes
    // are CFNumbers.
    let props =
        unsafe { &*(&*props as *const CFDictionary as *const CFDictionary<CFString, CFNumber>) };
    let side = |k: &CFString| props.get(k).and_then(|n| n.as_i64());
    let (Some(w), Some(h)) = (
        // SAFETY: framework constants, only read.
        side(unsafe { kCGImagePropertyPixelWidth }),
        // SAFETY: framework constants, only read.
        side(unsafe { kCGImagePropertyPixelHeight }),
    ) else {
        return false;
    };
    fits(w, h)
}

fn fits(w: i64, h: i64) -> bool {
    (1..=MAX_SIDE).contains(&w) && (1..=MAX_SIDE).contains(&h) && w * h <= MAX_PIXELS
}

/// Least-recently-used map with a byte budget. Small (tens of entries), so a deque
/// with linear search is enough. Evicted values are handed back so the caller can
/// free them (purge a surface).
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

    /// Change the budget; returns what no longer fits, oldest first.
    #[must_use]
    pub fn set_cap(&mut self, cap: usize) -> Vec<V> {
        self.cap = cap;
        let mut out = Vec::new();
        while self.used > self.cap {
            match self.entries.pop_front() {
                Some(e) => {
                    self.used -= e.2;
                    out.push(e.1);
                }
                None => break,
            }
        }
        out
    }

    pub fn get(&mut self, key: &str) -> Option<V> {
        let i = self.entries.iter().position(|e| e.0 == key)?;
        let e = self.entries.remove(i)?;
        let v = e.1.clone();
        self.entries.push_back(e);
        Some(v)
    }

    #[must_use]
    pub fn put(&mut self, key: String, v: V, cost: usize) -> Vec<V> {
        let mut evicted = Vec::new();
        if let Some(i) = self.entries.iter().position(|e| e.0 == key)
            && let Some(old) = self.entries.remove(i)
        {
            self.used -= old.2;
            evicted.push(old.1);
        }
        self.used += cost;
        self.entries.push_back((key, v, cost));
        while self.used > self.cap {
            match self.entries.pop_front() {
                Some(e) => {
                    self.used -= e.2;
                    evicted.push(e.1);
                }
                None => break,
            }
        }
        evicted
    }

    /// Remove everything, handing the values back.
    /// Take one entry out (its cost leaves the budget).
    pub fn remove(&mut self, key: &str) -> Option<V> {
        let i = self.entries.iter().position(|e| e.0 == key)?;
        let e = self.entries.remove(i)?;
        self.used -= e.2;
        Some(e.1)
    }

    pub fn drain(&mut self) -> Vec<V> {
        self.used = 0;
        self.entries.drain(..).map(|e| e.1).collect()
    }

    /// Bytes held (the test-hooks counter and the tests).
    #[cfg(any(test, debug_assertions, feature = "test-hooks"))]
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
        assert!(c.put("a".into(), 1, 4).is_empty());
        assert!(c.put("b".into(), 2, 4).is_empty());
        assert_eq!(c.get("a"), Some(1)); // a is now most recent
        assert_eq!(c.put("c".into(), 3, 4), vec![2]); // 12 > 10: evicts b
        assert_eq!(c.get("b"), None);
        assert_eq!(c.get("a"), Some(1));
        assert_eq!(c.used(), 8);
        assert_eq!(c.put("a".into(), 9, 2), vec![1]); // replacing hands back the old one
        assert_eq!(c.used(), 6);
        let gone = c.put("big".into(), 0, 11); // bigger than the cap: nothing kept
        assert_eq!(gone.len(), 3);
        assert_eq!(c.used(), 0);
        let _ = c.put("x".into(), 5, 1);
        assert_eq!(c.drain(), vec![5]);
        assert_eq!(c.used(), 0);
    }

    /// A 4 × 3 grid of 320 × 180 BGRA thumbnails fits the cap with room for a
    /// prefetched row, so nothing on screen is evicted.
    #[test]
    fn twelve_cards_fit_the_cache() {
        let card = 320 * 180 * 4;
        let mut c = Lru::new(CACHE_BYTES);
        for i in 0..16 {
            assert!(c.put(i.to_string(), i, card).is_empty(), "card {i} evicted");
        }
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
    fn decode_makes_a_bgra_surface() {
        // 1×1 PNG.
        let png: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D, 0x49, 0x48, 0x44, 0x52,
            0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1F, 0x15, 0xC4, 0x89, 0, 0, 0, 0x0D, 0x49,
            0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0, 1, 0, 0, 5, 0, 1, 0x0D, 0x0A, 0x2D, 0xB4, 0, 0,
            0, 0, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let s = decode(png, 480).expect("decodes");
        assert_eq!(s.width(), 1);
        assert!(s.bytes() >= 4);
        s.purge();
        assert!(decode(b"not an image", 480).is_none());
    }

    #[test]
    fn shorts_try_the_vertical_image_first() {
        let v = card_sources(
            "dQw4w9WgXcQ",
            true,
            400.0,
            Some("https://i.ytimg.com/x.jpg"),
        );
        assert_eq!(
            v,
            [
                "https://i.ytimg.com/vi/dQw4w9WgXcQ/oar2.jpg",
                "https://i.ytimg.com/vi/dQw4w9WgXcQ/frame0.jpg",
                "https://i.ytimg.com/x.jpg",
            ]
        );
        assert!(
            card_sources("../../evil", true, 400.0, Some("https://i.ytimg.com/x.jpg")).is_empty()
        );
    }

    #[test]
    fn wide_cells_get_the_720p_image() {
        assert_eq!(
            card_sources("dQw4w9WgXcQ", false, 746.0, None)[0],
            "https://i.ytimg.com/vi/dQw4w9WgXcQ/hq720.jpg"
        );
        // Up next: 168 pt at 2× is 336 px, more than mqdefault's 320.
        assert_eq!(
            card_sources("dQw4w9WgXcQ", false, 336.0, None)[0],
            "https://i.ytimg.com/vi/dQw4w9WgXcQ/hq720.jpg"
        );
        assert_eq!(card_sources("dQw4w9WgXcQ", false, 300.0, None).len(), 1);
    }

    /// oar2 missing (404) → frame0 fetched but not decodable → the feed image is used.
    #[test]
    fn fallback_runs_in_order() {
        use std::sync::Mutex;
        let urls = card_sources(
            "dQw4w9WgXcQ",
            true,
            400.0,
            Some("https://i.ytimg.com/feed.jpg"),
        );
        let tried = Mutex::new(Vec::new());
        let got = crate::runtime().block_on(first_working(
            &urls,
            |u| {
                tried.lock().unwrap().push(u.clone());
                async move { (!u.contains("oar2")).then(|| u.into_bytes()) }
            },
            |b| async move {
                let u = String::from_utf8(b).unwrap();
                (!u.contains("frame0")).then_some(u)
            },
        ));
        assert_eq!(got.as_deref(), Some("https://i.ytimg.com/feed.jpg"));
        assert_eq!(tried.lock().unwrap().len(), 3);
    }

    #[test]
    fn cache_cap_follows_the_visible_cards() {
        assert_eq!(cache_cap(0.0), CACHE_BYTES);
        let nine_retina_cards = 9.0 * 746.0 * 420.0;
        let cap = cache_cap(nine_retina_cards);
        assert!(cap > CACHE_BYTES && cap < 3 * CACHE_BYTES, "{cap}");
        assert_eq!(cache_cap(1e9), 3 * CACHE_BYTES);
        let mut l = Lru::new(10);
        let _ = l.put("a".into(), 1, 6);
        assert_eq!(l.set_cap(5), vec![1]);
    }

    #[test]
    fn huge_declared_images_are_refused() {
        assert!(fits(1280, 720));
        assert!(fits(8192, 3000));
        assert!(!fits(8193, 10));
        assert!(!fits(8000, 8000)); // each side fits, 64 M pixels does not
        assert!(!fits(0, 720));
    }
}
