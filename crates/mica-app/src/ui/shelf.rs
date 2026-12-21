//! Home's Shorts shelf: one full-width grid item, placed after the first row of cards,
//! holding a horizontally scrolling row of 9:16 cards.

use super::*;
use mica_core::settings::{ShortsMode, ShortsOnHome};
use objc2_app_kit::NSAutoresizingMaskOptions;

/// Shelf card width in points.
pub(super) const SHORT_W: f64 = 150.0;
const HEAD_H: f64 = 36.0;
const MAX_SHELF: usize = 12;

/// The shelf's height: heading, one card row, a little air below.
pub(super) fn shelf_height() -> f64 {
    HEAD_H + short_height(SHORT_W) + 8.0
}

impl Delegate {
    /// The shelf belongs on Home when the setting allows it.
    pub(crate) fn shelf_wanted(&self) -> bool {
        *self.ivars().route.borrow() == Route::Home
            && self.ivars().grid_kind.get() == crate::pages::GridKind::Videos
            && state::get::<ShortsOnHome>() != ShortsMode::Hide
            && !thin()
    }

    /// Grid index of the shelf: after the first row of videos.
    pub(crate) fn shelf_slot(&self) -> Option<usize> {
        let loaded = !self.ivars().shelf.borrow().is_empty();
        let n = self.ivars().items.borrow().len();
        (self.shelf_wanted() && loaded && n > 0)
            .then(|| cols_for(self.views().grid.frame().size.width).min(n))
    }

    /// The video a grid index stands for (None for the shelf).
    pub(crate) fn video_index(&self, ci: usize) -> Option<usize> {
        match self.shelf_slot() {
            Some(s) if ci == s => None,
            Some(s) if ci > s => Some(ci - 1),
            _ => Some(ci),
        }
    }

    pub(crate) fn collection_index(&self, i: usize) -> usize {
        i + usize::from(self.shelf_slot().is_some_and(|s| i >= s))
    }

    pub(crate) fn open_card_slot(&self, ci: usize) {
        if let Some(i) = self.video_index(ci).and_then(|k| self.unfiltered_index(k)) {
            self.open_card(i);
        }
    }

    fn shelf_items(&self) -> Vec<VideoItem> {
        let n = match state::get::<ShortsOnHome>() {
            ShortsMode::Fewer => 4,
            _ => MAX_SHELF,
        };
        self.ivars()
            .shelf
            .borrow()
            .iter()
            .take(n)
            .cloned()
            .collect()
    }

    /// Fetch the Shorts once, beside Home's own sources; later setting changes reuse them.
    pub(crate) fn load_shelf(&self) {
        let iv = self.ivars();
        if state::get::<ShortsOnHome>() == ShortsMode::Hide
            || !iv.shelf.borrow().is_empty()
            || iv.shelf_loading.replace(true)
        {
            return;
        }
        crate::runtime().spawn(async {
            let r = crate::data::search("#shorts").await.map(|f| {
                f.shorts
                    .into_iter()
                    .chain(f.videos.into_iter().filter(|v| v.short))
                    .take(MAX_SHELF)
                    .collect::<Vec<_>>()
            });
            crate::on_main(move |d| d.on_shelf(r));
        });
    }

    /// A Shorts lock began: the loaded shelf goes.
    pub(crate) fn drop_shelf(&self) {
        self.ivars().shelf.borrow_mut().clear();
    }

    fn on_shelf(&self, r: Result<Vec<VideoItem>, YtError>) {
        self.ivars().shelf_loading.set(false);
        match r {
            Ok(items) => {
                *self.ivars().shelf.borrow_mut() = items;
                if *self.ivars().route.borrow() == Route::Home
                    && !self.ivars().items.borrow().is_empty()
                {
                    self.views().grid.reloadData();
                }
                crate::release_free_memory_soon();
            }
            Err(e) => eprintln!("mica: Home Shorts: {}", data::err_kind(&e)),
        }
    }

    /// Build the shelf's contents in `host` for a row `w` points wide.
    pub(crate) fn fill_shelf(&self, host: &NSView, w: f64) {
        let mtm = self.mtm();
        for s in host.subviews().iter() {
            s.removeFromSuperview();
        }
        let items = self.shelf_items();
        let ink = pal().ink;
        let icon = icons::view(mtm, icons::SHORTS, 20.0, &color(ink).CGColor());
        icon.setFrameOrigin(NSPoint::new(0.0, 4.0));
        host.addSubview(&icon);
        let title = label(mtm, "Shorts", 18.0, true, ink);
        title.setFrame(rect(28.0, 0.0, 200.0, 28.0));
        host.addSubview(&title);

        let card_h = short_height(SHORT_W);
        let scroll = NSScrollView::new(mtm);
        scroll.setFrame(rect(0.0, HEAD_H, w, card_h));
        scroll.setHasHorizontalScroller(false);
        scroll.setHasVerticalScroller(false);
        scroll.setDrawsBackground(false);
        scroll.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        let doc = flip(mtm, None, 0.0);
        let total = items.len() as f64 * (SHORT_W + GAP_X) - GAP_X;
        doc.setFrame(rect(0.0, 0.0, total.max(w), card_h));
        let scale = self.backing_scale();
        for (i, v) in items.iter().enumerate() {
            let card = build_card(mtm);
            card.setFrame(rect(i as f64 * (SHORT_W + GAP_X), 0.0, SHORT_W, card_h));
            self.fill_short(&card, v, scale);
            layout_card(&card);
            let hit = text_button(mtm, "", self.target(), sel!(openShelfShort:));
            hit.setTransparent(true);
            hit.setTag(i as NSInteger);
            hit.setFrame(rect(0.0, 0.0, SHORT_W, card_h));
            hit.setAccessibilityLabel(Some(&NSString::from_str(&v.title)));
            card.addSubview(&hit);
            doc.addSubview(&card);
        }
        scroll.setDocumentView(Some(&doc));
        host.addSubview(&scroll);
    }

    fn fill_short(&self, card: &NSView, v: &VideoItem, scale: f64) {
        let subs = card.subviews();
        let sub = |k: usize| subs.iter().nth(k);
        let (Some(thumb), Some(title), Some(meta)) = (sub(0), sub(2), sub(4)) else {
            return;
        };
        if let Some(l) = thumb.layer() {
            l.setCornerRadius(f64::from(state::get::<mica_core::settings::ThumbRadius>()));
        }
        if let Some(badge) = thumb.subviews().iter().next() {
            badge.setHidden(true);
        }
        let urls = images::card_sources(&v.id, true, SHORT_W * scale, v.thumbnail.as_deref());
        // `image_into_any` scales its size by the backing scale over 2.
        let longest = (SHORT_W * 16.0 / 9.0 * 2.0).ceil() as i32;
        self.image_into_any(&thumb, &v.id, urls, longest);
        let views = v
            .views
            .as_deref()
            .filter(|_| state::get::<mica_core::settings::ShowViews>());
        for (field, text) in [(title, v.title.as_str()), (meta, views.unwrap_or(""))] {
            if let Ok(f) = field.downcast::<NSTextField>() {
                f.setStringValue(&NSString::from_str(text));
            }
        }
        card.setAccessibilityLabel(Some(&NSString::from_str(&join(
            [Some(v.title.as_str()), views],
            ", ",
        ))));
    }

    pub(crate) fn open_shelf_short(&self, i: usize) {
        let items = self.shelf_items();
        if let Some(id) = items.get(i).map(|v| v.id.clone()) {
            crate::shorts::set_feed(items);
            self.navigate(Route::Shorts(id));
        }
    }
}
