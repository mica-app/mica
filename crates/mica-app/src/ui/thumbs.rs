//! Video cards and the thumbnail pipeline (plan §9, reviews O-3 and G-3).

use super::motion;
use super::*;
use objc2_quartz_core::{CABasicAnimation, CAMediaTiming, CATransition, kCATransitionFade};

/// The current page's generation, readable from background tasks so a thumbnail for a
/// page the user has left is dropped before it is decoded (review G-3).
pub(crate) static GENERATION: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// Running picture downloads by key, so one for a card that left can be stopped.
    static TASKS: RefCell<HashMap<String, tokio::task::AbortHandle>> = RefCell::new(HashMap::new());
    /// Pictures of this page that failed to download (key, sources, decode size): asked for
    /// again when the network is back.
    static FAILED: RefCell<HashMap<String, (Vec<String>, i32)>> = RefCell::new(HashMap::new());
}

/// A new page: the old one's failed pictures are no longer wanted.
pub(crate) fn forget_failed_pictures() {
    FAILED.with(|f| f.borrow_mut().clear());
}

/// A download failure that may pass by itself.
fn transient(e: &mica_yt::YtError) -> bool {
    use mica_yt::YtError::{Http, Network, Timeout};
    matches!(e, Timeout | Network(_) | Http(500..=599))
}

impl Delegate {
    /// Free every decoded image: the screen they belonged to is gone (plan §9 (5)).
    pub(crate) fn purge_images(&self) {
        for s in self.ivars().cache.borrow_mut().drain() {
            s.purge();
        }
        for s in self.ivars().pinned.borrow_mut().drain(..) {
            s.purge();
        }
    }

    /// A card went off screen: its decoded picture leaves the cache and is emptied now,
    /// unless another view still shows the same one.
    pub(crate) fn drop_picture(&self, key: &str) {
        let gone = self.ivars().cache.borrow_mut().remove(key);
        if let Some(s) = gone
            && Rc::strong_count(&s) == 1
        {
            s.purge();
        }
    }

    /// The network came back: ask again for the pictures of this page that failed.
    pub(crate) fn retry_failed_pictures(&self) {
        let failed = FAILED.with(|f| std::mem::take(&mut *f.borrow_mut()));
        for (key, (urls, px)) in failed {
            self.load_thumb(&key, urls, px);
        }
    }

    /// Empty the pinned large pictures (the Home picture is replaced by the next one).
    pub(crate) fn purge_pinned(&self) {
        for s in self.ivars().pinned.borrow_mut().drain(..) {
            if Rc::strong_count(&s) == 1 {
                s.purge();
            }
        }
    }

    pub(crate) fn configure(&self, view: &NSView, v: &VideoItem, index: usize) {
        self.configure_in(view, v, index, None);
    }

    /// `cell` is (width in points, is a Short) for cards outside the main grid (Home's
    /// rows); the picture is then fetched for that size and the grid's row and column
    /// are not announced.
    pub(crate) fn configure_in(
        &self,
        view: &NSView,
        v: &VideoItem,
        index: usize,
        cell: Option<(f64, bool)>,
    ) {
        let subs = view.subviews();
        let sub = |k: usize| subs.iter().nth(k);
        let (Some(thumb), Some(avatar), Some(title), Some(channel), Some(meta), Some(link)) =
            (sub(0), sub(1), sub(2), sub(3), sub(4), sub(5))
        else {
            return;
        };
        crate::dearrow::want(&v.id);
        let thin = thin();
        thumb.setHidden(thin);
        let key = crate::dearrow::thumb_key(&v.id);
        thumb.setIdentifier(Some(&NSString::from_str(&key)));
        let small_key = format!("{key}#s");
        let img = if thin {
            None
        } else {
            let mut c = self.ivars().cache.borrow_mut();
            c.get(&key).or_else(|| c.get(&small_key))
        };
        set_image(&thumb, img.as_deref());
        pulse(&thumb, img.is_none() && !thin);
        if let Some(l) = thumb.layer() {
            l.setCornerRadius(f64::from(crate::state::get::<
                mica_core::settings::ThumbRadius,
            >()));
        }
        if img.is_none() && !thin {
            // Decode at the display's real pixel size (2× on Retina): softness showed at
            // 1.5× (owner, 2026-12-08).
            let short = cell.map_or(
                self.ivars().grid_kind.get() == crate::pages::GridKind::Shorts,
                |c| c.1,
            );
            let grid_w = self.views().grid.frame().size.width;
            let w_pt = match cell {
                Some((w, _)) => w,
                None if short => short_width(grid_w),
                None => col_width(grid_w),
            };
            // 16:9 grid cards stop at 1.75 px per point: 2× put idle Home at 41 MB, over
            // the 40 MB gate (measured 2026-12-08); Shorts use the full backing scale.
            let scale = if short {
                self.backing_scale()
            } else {
                self.backing_scale().min(1.75)
            };
            let longest = if short { w_pt * 16.0 / 9.0 } else { w_pt } * scale;
            let mut urls = images::card_sources(&v.id, short, w_pt * scale, v.thumbnail.as_deref());
            if !urls.is_empty() {
                if let Some(u) = crate::dearrow::thumb_url(&v.id) {
                    urls.insert(0, u);
                }
                // A card wider than the small picture shows `mqdefault` (about 10 KB) as soon
                // as it is here and swaps to the larger one when that arrives.
                let small = (!short && urls.len() > 1 && !urls[0].ends_with("/mqdefault.jpg"))
                    .then(|| urls.iter().find(|u| u.ends_with("/mqdefault.jpg")).cloned())
                    .flatten();
                if let Some(sm) = small {
                    self.want_small(&thumb, &key, &small_key, sm);
                }
                if cell.is_some() {
                    self.image_into_any(&thumb, &key, urls, longest.ceil() as i32);
                } else {
                    self.load_thumb(&key, urls, longest.ceil() as i32);
                }
            }
        }
        if let Some(badge) = thumb
            .subviews()
            .iter()
            .next()
            .and_then(|b| b.downcast::<NSTextField>().ok())
        {
            let text = if v.live {
                Some("Live")
            } else {
                v.length.as_deref()
            };
            badge.setHidden(
                text.is_none() || !crate::state::get::<mica_core::settings::ShowDuration>(),
            );
            badge.setStringValue(&NSString::from_str(text.unwrap_or("")));
        }
        if let Some(l) = avatar.layer() {
            l.setBackgroundColor(Some(&color(avatar_hue(&v.channel)).CGColor()));
        }
        avatar.setHidden(
            thin || self.ivars().grid_kind.get() == crate::pages::GridKind::Playlists
                || !crate::state::get::<mica_core::settings::ShowAvatar>(),
        );
        avatar.setIdentifier(None);
        set_image(&avatar, None);
        if let Some(url) = v.avatar.as_ref().filter(|_| !thin) {
            self.image_into(&avatar, url, url, 108);
        }
        let meta_text = join(
            [
                v.length
                    .as_deref()
                    .or(v.live.then_some("Live"))
                    .filter(|_| thin),
                v.views
                    .as_deref()
                    .filter(|_| crate::state::get::<mica_core::settings::ShowViews>()),
                v.published
                    .as_deref()
                    .filter(|_| crate::state::get::<mica_core::settings::ShowAge>()),
            ],
            " · ",
        );
        let shown = crate::dearrow::title(&v.id);
        let shown = shown.as_deref().unwrap_or(v.title.as_str());
        for (field, text) in [
            (title, shown),
            (channel, v.channel.as_str()),
            (meta, meta_text.as_str()),
        ] {
            if let Ok(f) = field.downcast::<NSTextField>() {
                f.setStringValue(&NSString::from_str(text));
                if f.maximumNumberOfLines() > 1 {
                    f.setMaximumNumberOfLines(isize::from(crate::state::get::<
                        mica_core::settings::TitleLines,
                    >()));
                }
            }
        }
        if let Ok(b) = link.downcast::<NSButton>() {
            b.setTag(index as NSInteger);
            b.setHidden(v.channel_id.is_none());
            b.setAccessibilityLabel(Some(&NSString::from_str(&format!("Open {}", v.channel))));
        }
        let length = v.length.as_deref().or(v.live.then_some("live"));
        let a11y = join(
            [
                Some(shown),
                Some(v.channel.as_str()),
                length,
                Some(&meta_text),
            ],
            ", ",
        );
        view.setAccessibilityLabel(Some(&NSString::from_str(&a11y)));
        // VoiceOver reads "row 2, column 3" (plan §4 Accessibility).
        if cell.is_none() {
            let cols = cols_for(self.views().grid.frame().size.width);
            view.setAccessibilityRowIndexRange(NSRange::new(index / cols, 1));
            view.setAccessibilityColumnIndexRange(NSRange::new(index % cols, 1));
        }
        layout_card(view);
    }

    /// Show the image at `url` (cached under `key`) in `view`. The view is tagged with
    /// the key, so a reused view never gets a stale image.
    pub(crate) fn image_into(&self, view: &NSView, key: &str, url: &str, max_px: i32) {
        self.image_into_any(view, key, vec![url.to_owned()], max_px);
    }

    /// [`Self::image_into`] with sources tried in order (see `images::card_sources`).
    pub(crate) fn image_into_any(&self, view: &NSView, key: &str, urls: Vec<String>, max_px: i32) {
        if crate::yt().is_none() {
            return;
        }
        view.setIdentifier(Some(&NSString::from_str(key)));
        if let Some(l) = view.layer() {
            // SAFETY: framework constants, only read.
            l.setContentsGravity(unsafe { objc2_quartz_core::kCAGravityResizeAspectFill });
        }
        if let Some(img) = self.ivars().cache.borrow_mut().get(key) {
            set_image(view, Some(&img));
            return;
        }
        self.ivars()
            .waiting
            .borrow_mut()
            .entry(key.to_owned())
            .or_default()
            .push(view.retain());
        let px = (f64::from(max_px) * self.backing_scale() / 2.0).ceil() as i32;
        self.load_thumb(key, urls, px.max(max_px));
    }

    /// The window's pixels per point (2 on Retina).
    pub(crate) fn backing_scale(&self) -> f64 {
        self.ivars()
            .window
            .get()
            .map_or(2.0, |w| w.backingScaleFactor())
    }

    /// Size the image budget for what fits on screen (cards at their decoded size).
    pub(crate) fn size_cache(&self, content_w: f64, content_h: f64) {
        let s = self.backing_scale();
        let gone = self
            .ivars()
            .cache
            .borrow_mut()
            .set_cap(images::cache_cap(content_w * content_h * s * s));
        drop(gone);
    }

    /// Ask for the small picture of a card whose view waits for the large one.
    fn want_small(&self, view: &NSView, key: &str, small_key: &str, url: String) {
        if crate::yt().is_none() {
            return;
        }
        view.setIdentifier(Some(&NSString::from_str(key)));
        self.ivars()
            .waiting
            .borrow_mut()
            .entry(small_key.to_owned())
            .or_default()
            .push(view.retain());
        self.load_thumb(small_key, vec![url], 320);
    }

    /// A card went away: stop the downloads nobody is waiting for any more (stopped, not
    /// just ignored when they finish).
    pub(crate) fn cancel_picture(&self, key: &str) {
        let small = format!("{key}#s");
        for k in [key, small.as_str()] {
            let wanted = {
                let mut w = self.ivars().waiting.borrow_mut();
                if let Some(list) = w.get_mut(k) {
                    list.retain(|v| {
                        sup(v).is_some() && v.identifier().is_some_and(|i| i.to_string() == key)
                    });
                    !list.is_empty()
                } else {
                    false
                }
            };
            if wanted {
                continue;
            }
            self.ivars().waiting.borrow_mut().remove(k);
            if let Some(h) = TASKS.with(|t| t.borrow_mut().remove(k)) {
                h.abort();
                self.ivars().inflight.borrow_mut().remove(k);
            }
        }
    }

    /// Fetch and decode one thumbnail with at most 6 in flight, trying `urls` in order
    /// until one fetches and decodes; a page the user has left is dropped before its
    /// bytes are decoded (review G-3).
    fn load_thumb(&self, id: &str, urls: Vec<String>, max_px: i32) {
        let Some(yt) = crate::yt() else { return };
        if !self.ivars().inflight.borrow_mut().insert(id.to_owned()) {
            return;
        }
        let (id, generation) = (id.to_owned(), self.ivars().generation.get());
        let current = move || GENERATION.load(Ordering::Acquire) == generation;
        let key = id.clone();
        let task_key = id.clone();
        let retry_with = (urls.clone(), max_px);
        let handle = crate::runtime().spawn(async move {
            let img = async {
                // Saved pictures first, with no wait for a download slot: slow downloads
                // for other cards must not hold them up.
                for u in urls
                    .iter()
                    .filter(|u| !u.starts_with("https://dearrow-thumb"))
                {
                    if let Some(b) = disk_get(u).await
                        && current()
                        && let Some(img) = decode_task(b, max_px, key.clone()).await
                    {
                        return Some(img);
                    }
                }
                let _permit = crate::thumb_permits().acquire().await.ok()?;
                if !current() {
                    return None;
                }
                images::first_working(
                    &urls,
                    |url| async move {
                        if url.starts_with("https://dearrow-thumb.ajay.app/") {
                            let http = crate::state::http()?;
                            return http
                                .get(&url, mica_core::Body::Image)
                                .await
                                .ok()
                                .filter(|b| !b.is_empty() && current());
                        }
                        if let Some(b) = disk_get(&url).await {
                            return current().then_some(b);
                        }
                        slow_pictures(None).await;
                        let mut r = yt.yt.get_image(&url).await;
                        // A timeout or a dropped connection is tried again once.
                        if r.as_ref().is_err_and(transient) && current() {
                            tokio::time::sleep(std::time::Duration::from_millis(2000)).await;
                            r = yt.yt.get_image(&url).await;
                        }
                        let bytes = r
                            .inspect_err(|e| eprintln!("mica: thumbnail: {}", data::err_kind(e)))
                            .ok();
                        if let Some(b) = &bytes {
                            slow_pictures(Some(b.len())).await;
                            disk_put(url, b.clone());
                        }
                        bytes.filter(|_| current())
                    },
                    |bytes| decode_task(bytes, max_px, key.clone()),
                )
                .await
            }
            .await;
            crate::on_main(move |d| {
                if img.is_none() && generation == d.ivars().generation.get() {
                    FAILED.with(|f| f.borrow_mut().insert(id.clone(), retry_with));
                }
                d.on_thumb(generation, id, img)
            });
        });
        TASKS.with(|t| t.borrow_mut().insert(task_key, handle.abort_handle()));
    }

    /// DeArrow branding arrived for `ids`: redo the visible cards that show them.
    pub(crate) fn apply_branding(&self, ids: &[String]) {
        self.rebrand_watch(ids);
        let items: Vec<(usize, VideoItem)> = self
            .ivars()
            .items
            .borrow()
            .iter()
            .enumerate()
            .filter(|(_, v)| ids.contains(&v.id))
            .map(|(i, v)| (i, v.clone()))
            .collect();
        for (i, v) in items {
            let path =
                NSIndexPath::indexPathForItem_inSection(self.collection_index(i) as NSInteger, 0);
            if let Some(item) = self.views().grid.itemAtIndexPath(&path) {
                self.configure(&item.view(), &v, i);
            }
        }
    }

    fn on_thumb(&self, generation: u64, id: String, img: Option<Surface>) {
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        if std::env::var_os("MICA_TEST_PICLOG").is_some() {
            println!(
                "PIC arrived {id} img={} gen_ok={}",
                img.is_some(),
                generation == self.ivars().generation.get()
            );
        }
        if generation != self.ivars().generation.get() {
            if let Some(img) = img {
                img.purge();
            }
            return;
        }
        TASKS.with(|t| t.borrow_mut().remove(&id));
        let settled = {
            let mut f = self.ivars().inflight.borrow_mut();
            f.remove(&id);
            f.is_empty()
        };
        if settled {
            crate::release_free_memory_soon();
        }
        // Taken first so a failed fetch does not keep the views alive; they keep the
        // `soft` placeholder fill.
        // A failed one keeps its waiting views for the retry when the network is back.
        let Some(img) = img else { return };
        let waiting = self.ivars().waiting.borrow_mut().remove(&id);
        let img = Rc::new(img);
        if is_hero(&id) {
            // One large image per page; kept out of the LRU so it cannot evict the grid.
            self.ivars().pinned.borrow_mut().push(img.clone());
        } else {
            // Evicted surfaces are dropped, not purged: a visible card may still show
            // one. Everything is purged on a screen change.
            let cost = img.bytes();
            drop(
                self.ivars()
                    .cache
                    .borrow_mut()
                    .put(id.clone(), img.clone(), cost),
            );
        }
        let (base, is_small) = match id.strip_suffix("#s") {
            Some(b) => (b.to_owned(), true),
            None => (id.clone(), false),
        };
        for v in waiting.into_iter().flatten() {
            if v.identifier().is_some_and(|k| k.to_string() == base)
                && (!is_small || !has_picture(&v))
            {
                set_image(&v, Some(&img));
            }
        }
        if !is_small {
            // The small picture is no longer needed once the large one is here.
            drop(self.ivars().cache.borrow_mut().remove(&format!("{id}#s")));
        }
        let grid = &self.views().grid;
        let items = self.ivars().items.borrow();
        for (i, v) in items.iter().enumerate() {
            if crate::dearrow::thumb_key(&v.id) != base {
                continue;
            }
            let Some(k) = self.filtered_position(i) else {
                continue;
            };
            let ci = self.collection_index(k);
            let path = NSIndexPath::indexPathForItem_inSection(ci as NSInteger, 0);
            if let Some(t) = grid
                .itemAtIndexPath(&path)
                .and_then(|item| thumb(&item.view()))
                && (!is_small || !has_picture(&t))
            {
                set_image(&t, Some(&img));
            }
        }
    }
}

pub(crate) const TITLE_2_LINES: f64 = 38.0;

/// Height of the title block: the "Title lines" setting times a line at the current text size.
fn title_cap() -> f64 {
    f64::from(crate::state::get::<mica_core::settings::TitleLines>())
        * (TITLE_2_LINES / 2.0)
        * crate::fonts::scale()
}

/// The watch page's large image and channel banners: one per page, kept out of the LRU.
pub(crate) fn is_hero(key: &str) -> bool {
    key.starts_with("hq720/") || key.starts_with("banner/") || key.starts_with("hero/")
}

/// Columns for a grid `grid_w` points wide: the "videos per row" setting from 860, 2
/// from 520, else 1 (plan §4).
pub(crate) fn cols_for(grid_w: f64) -> usize {
    use mica_core::settings::{CardSize, ListView, VideosPerRow};
    if crate::state::get::<ListView>() || thin() {
        1
    } else if grid_w >= 860.0 {
        let n = usize::from(crate::state::get::<VideosPerRow>());
        match crate::state::get::<mica_core::settings::Card>() {
            CardSize::Small => n + 1,
            CardSize::Medium => n,
            CardSize::Large => n.saturating_sub(1).max(1),
        }
    } else if grid_w >= 520.0 {
        2
    } else {
        1
    }
}

/// Shorts: five across from 860 pt, three from 520, else two (the prototype's row).
pub(crate) fn short_width(grid_w: f64) -> f64 {
    if thin() {
        return col_width(grid_w);
    }
    let n: f64 = if grid_w >= 860.0 {
        5.0
    } else if grid_w >= 520.0 {
        3.0
    } else {
        2.0
    };
    ((grid_w - 2.0 * PAD - (n - 1.0) * GAP_X) / n)
        .floor()
        .max(120.0)
}

/// A 9:16 thumbnail, two lines of title and the views line.
pub(crate) fn short_height(w: f64) -> f64 {
    if thin() {
        return card_height(w);
    }
    (w * 16.0 / 9.0).round() + 10.0 + title_cap() + 22.0 * crate::fonts::scale()
}

pub(crate) fn col_width(grid_w: f64) -> f64 {
    let n = cols_for(grid_w) as f64;
    ((grid_w - 2.0 * PAD - (n - 1.0) * GAP_X) / n)
        .floor()
        .max(160.0)
}

/// Position a card's subviews for its current width (see `CardItem` for the order).
pub(crate) fn layout_card(view: &NSView) {
    let w = view.frame().size.width;
    // Shorts cards are sized taller than wide by the grid (see `short_height`).
    let tall = view.frame().size.height > w * 1.3 && !thin();
    let th = if tall {
        (w * 16.0 / 9.0).round()
    } else {
        thumb_height(w)
    };
    let subs = view.subviews();
    let sub = |k: usize| subs.iter().nth(k);
    let (Some(thumb), Some(avatar), Some(title), Some(channel), Some(meta), Some(link)) =
        (sub(0), sub(1), sub(2), sub(3), sub(4), sub(5))
    else {
        return;
    };
    thumb.setFrame(rect(0.0, 0.0, w, th));
    if let Some(badge) = thumb
        .subviews()
        .iter()
        .next()
        .and_then(|b| b.downcast::<NSTextField>().ok())
    {
        badge.sizeToFit();
        let bw = badge.frame().size.width + 10.0;
        badge.setFrame(rect(w - 8.0 - bw, th - 8.0 - 20.0, bw, 20.0));
    }
    avatar.setFrame(rect(0.0, th + 12.0, 36.0, 36.0));
    let top = if th == 0.0 { 4.0 } else { th + 12.0 };
    if tall {
        // Shorts: title and views only, full width (DESIGN.md "Shorts row").
        avatar.setHidden(true);
        channel.setHidden(true);
        link.setFrame(rect(0.0, 0.0, 0.0, 0.0));
        let h = text_height(&title, w).min(title_cap());
        title.setFrame(rect(0.0, th + 10.0, w, h));
        meta.setFrame(rect(0.0, th + 14.0 + h, w, 18.0));
        return;
    }
    channel.setHidden(false);
    // Without the channel picture the text starts at the card's edge.
    let x = if avatar.isHidden() { 0.0 } else { 48.0 };
    let tw = w - x - 8.0;
    let mut y = top;
    let h = text_height(&title, tw).min(title_cap());
    title.setFrame(rect(x, y, tw, h));
    y += h + 4.0;
    // On a channel's own page the cards carry no channel name: the meta line moves up.
    let named = channel
        .downcast_ref::<NSTextField>()
        .map(|c| c.attributedStringValue().size().width.ceil().min(tw))
        .filter(|w| *w > 0.0);
    channel.setFrame(rect(x, y, tw, 18.0));
    link.setFrame(rect(x, y, named.unwrap_or(0.0), 18.0));
    meta.setFrame(rect(
        x,
        if named.is_some() { y + 18.0 } else { y },
        tw,
        18.0,
    ));
}

pub(crate) fn card_height(w: f64) -> f64 {
    thumb_height(w)
        + if thin() { 4.0 } else { 12.0 }
        + title_cap()
        + 4.0
        + 36.0 * crate::fonts::scale()
}

/// Thin mode: lists are text only, with no thumbnails, channel pictures or large Home picture.
pub(crate) fn thin() -> bool {
    crate::state::get::<mica_core::settings::ThinMode>()
}

/// The picture's height in a 16:9 card `w` wide; none in Thin mode.
pub(crate) fn thumb_height(w: f64) -> f64 {
    if thin() {
        0.0
    } else {
        (w * 9.0 / 16.0).round()
    }
}

pub(crate) fn thumb(card: &NSView) -> Option<Retained<NSView>> {
    card.subviews().iter().next()
}

pub(crate) fn set_image(view: &NSView, img: Option<&Surface>) {
    if let Some(l) = view.layer() {
        // SAFETY: an IOSurface is a valid `contents` object for CALayer.
        let had = unsafe { l.contents() }.is_some();
        if had && img.is_some() && !crate::startup::reduce_motion() {
            // A larger picture replacing a smaller one fades in over 260 ms.
            let t = CATransition::animation();
            // SAFETY: framework constant, only read.
            t.setType(unsafe { kCATransitionFade });
            t.setDuration(motion::CHANGE_SECS);
            l.addAnimation_forKey(&t, Some(&NSString::from_str("swap")));
        }
        // SAFETY: an IOSurface is a valid `contents` object for CALayer.
        unsafe { l.setContents(img.map(Surface::as_contents)) };
        l.removeAnimationForKey(&NSString::from_str("pulse"));
        if l.name().is_some_and(|n| n.to_string() == FADE_IN_LAYER) {
            // A picture appears only when fully decoded, fading in over 280 ms.
            l.removeAllAnimations();
            if img.is_some() {
                l.setOpacity(1.0);
                if !crate::startup::reduce_motion() {
                    motion::animate(&l, "opacity", 0.0, 1.0, motion::CHANGE_SECS);
                }
            } else {
                l.setOpacity(0.0);
            }
        }
    }
}

fn sup(v: &NSView) -> Option<Retained<NSView>> {
    // SAFETY: main thread; the superview is read at once.
    unsafe { v.superview() }
}

/// Whether a picture view already shows a picture.
fn has_picture(v: &NSView) -> bool {
    // SAFETY: main thread; only checks that contents are set.
    v.layer().is_some_and(|l| unsafe { l.contents() }.is_some())
}

/// A picture that is missing pulses softly by opacity (still under Reduce Motion), so the
/// card reads as loading, not broken.
pub(crate) fn pulse(view: &NSView, on: bool) {
    let Some(l) = view.layer() else { return };
    let key = NSString::from_str("pulse");
    if !on || crate::startup::reduce_motion() {
        l.removeAnimationForKey(&key);
        return;
    }
    let a = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
    // SAFETY: plain numbers for a numeric key path.
    unsafe {
        a.setFromValue(Some(&NSNumber::new_f64(1.0)));
        a.setToValue(Some(&NSNumber::new_f64(0.6)));
    }
    a.setDuration(0.9);
    a.setAutoreverses(true);
    a.setRepeatCount(f32::INFINITY);
    l.addAnimation_forKey(&a, Some(&key));
}

async fn decode_task(bytes: Vec<u8>, max_px: i32, key: String) -> Option<Surface> {
    match tokio::task::spawn_blocking(move || {
        let bake = hero::bake_for(&key);
        images::decode_with(&bytes, max_px, bake.as_ref().map(|b| b as images::Bake))
    })
    .await
    {
        Ok(img) => img,
        Err(_) => {
            eprintln!("mica: thumbnail: decode panicked");
            None
        }
    }
}

async fn disk_get(url: &str) -> Option<Vec<u8>> {
    let url = url.to_owned();
    let r = tokio::task::spawn_blocking({
        let url = url.clone();
        move || crate::picstore::store()?.get(&url)
    })
    .await
    .ok()
    .flatten();
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    if std::env::var_os("MICA_TEST_PICLOG").is_some() {
        println!(
            "PIC disk {} {url}",
            if r.is_some() { "hit" } else { "miss" }
        );
    }
    r
}

/// Keep a downloaded picture for next time, if remembering is allowed.
fn disk_put(url: String, bytes: Vec<u8>) {
    let allowed = crate::state::may_remember();
    if !allowed {
        return;
    }
    drop(tokio::task::spawn_blocking(move || {
        if let Some(s) = crate::picstore::store() {
            s.put(&url, &bytes, true);
        }
    }));
}

/// Test builds: `MICA_TEST_SLOW_PICS_MS=n` delays every picture request by n ms and
/// `MICA_TEST_SLOW_PICS_BPS=n` limits the download rate to n bytes a second.
async fn slow_pictures(downloaded: Option<usize>) {
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    {
        let var = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u64>().ok());
        let ms = match downloaded {
            None => var("MICA_TEST_SLOW_PICS_MS"),
            Some(n) => var("MICA_TEST_SLOW_PICS_BPS").map(|bps| n as u64 * 1000 / bps.max(1)),
        };
        if let Some(ms) = ms {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        }
    }
    #[cfg(not(any(debug_assertions, feature = "test-hooks")))]
    let _ = downloaded;
}

/// Layer name that makes [`set_image`] fade a picture in.
pub(crate) const FADE_IN_LAYER: &str = "mica-fadein";

pub(crate) fn build_card(mtm: MainThreadMarker) -> Retained<NSView> {
    // SAFETY: `init` on a freshly allocated object of this class.
    let card: Retained<CardView> = unsafe { msg_send![CardView::alloc(mtm), init] };
    card.setAccessibilityElement(true);
    // SAFETY: framework constants, only read.
    card.setAccessibilityRole(Some(unsafe { NSAccessibilityCellRole }));
    let th = flip(mtm, Some(pal().soft), CARD_RADIUS);
    if let Some(l) = th.layer() {
        // SAFETY: framework constants, only read.
        l.setContentsGravity(unsafe { objc2_quartz_core::kCAGravityResizeAspectFill });
        l.setBorderColor(Some(&color(pal().acc).CGColor()));
    }
    let badge = badge(mtm);
    th.addSubview(&badge);
    let avatar = flip(mtm, Some(pal().soft), 18.0);
    let title = wrapping(mtm, "", 14.0, true, pal().ink, 2);
    let channel = label(mtm, "", 13.0, false, pal().mute);
    let meta = label(mtm, "", 13.0, false, pal().mute);
    let link = text_button(mtm, "", None, sel!(openChannelOfCard:));
    link.setTransparent(true);
    for v in [&*th as &NSView, &avatar, &title, &channel, &meta, &link] {
        // Frames are set by `layout_card`. Text views keep their autoresizing constraints: without
        // them the layout engine resizes a title to its one-line intrinsic width, over the next card.
        if v.downcast_ref::<NSTextField>().is_none() && v.downcast_ref::<NSButton>().is_none() {
            v.setTranslatesAutoresizingMaskIntoConstraints(false);
        }
        card.addSubview(v);
    }
    Retained::into_super(card)
}
