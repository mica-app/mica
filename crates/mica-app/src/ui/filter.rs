//! The glass search bar as a filter: on the pages that list videos it narrows the cards as
//! you type (title and channel). The page's items are never touched; the grid reads
//! through `filter_ix`, so nothing is fetched or reloaded and Back still finds its place.

use super::searchbar::{self, SearchBar};
use super::*;

impl Delegate {
    /// Pages that list videos and carry the bar in the strip above them.
    pub(crate) fn filterable(&self, r: &Route) -> bool {
        match r {
            Route::Page(i) => !matches!(
                SIDE[*i],
                "Home" | "Shorts" | "Help" | "History" | "Playlists"
            ),
            Route::Channel(_) | Route::Search(_) => true,
            _ => false,
        }
    }

    /// Cards on the page for the grid: all of them, or those the filter keeps.
    pub(crate) fn shown_count(&self) -> usize {
        self.filter_refresh();
        let q = self.ivars().filter_q.borrow();
        if q.trim().is_empty() {
            self.ivars().items.borrow().len()
        } else {
            self.ivars().filter_ix.borrow().len()
        }
    }

    /// The index in `items` of the `k`th card on the page.
    pub(crate) fn unfiltered_index(&self, k: usize) -> Option<usize> {
        if self.ivars().filter_q.borrow().trim().is_empty() {
            return Some(k);
        }
        self.ivars().filter_ix.borrow().get(k).copied()
    }

    /// The card position of `items[i]`, if it is shown.
    pub(crate) fn filtered_position(&self, i: usize) -> Option<usize> {
        if self.ivars().filter_q.borrow().trim().is_empty() {
            return Some(i);
        }
        self.ivars().filter_ix.borrow().iter().position(|&x| x == i)
    }

    fn filter_refresh(&self) {
        let q = self.ivars().filter_q.borrow().clone();
        if q.trim().is_empty() {
            return;
        }
        let items = self.ivars().items.borrow();
        *self.ivars().filter_ix.borrow_mut() = mica_core::filter::keep(
            items.iter().map(|v| (v.title.as_str(), v.channel.as_str())),
            &q,
        );
    }

    /// Show, place or hide the page's bar for the current route (called by `relayout`).
    /// Returns the strip it takes at the top of the page.
    pub(crate) fn filter_bar_sync(&self, x: f64, w: f64) -> f64 {
        let route = self.ivars().route.borrow().clone();
        if !self.filterable(&route) {
            if let Some(b) = self.ivars().page_search.borrow().as_ref() {
                b.root.setHidden(true);
            }
            return 0.0;
        }
        if self.ivars().page_search.borrow().is_none() {
            let b = searchbar::build(self.mtm(), self.target(), None, "Filter this page");
            // SAFETY: the delegate outlives the field.
            unsafe { b.field.setDelegate(Some(ProtocolObject::from_ref(self))) };
            self.views().root.addSubview(&b.root);
            *self.ivars().page_search.borrow_mut() = Some(b);
        }
        if let Some(b) = self.ivars().page_search.borrow().as_ref() {
            b.root.setHidden(false);
            b.place(x, w);
        }
        searchbar::STRIP
    }

    /// The text of the page's bar changed.
    pub(crate) fn filter_text_changed(&self) {
        let text = self
            .ivars()
            .page_search
            .borrow()
            .as_ref()
            .map(SearchBar::text)
            .unwrap_or_default();
        self.filter_set(&text);
    }

    fn filter_set(&self, text: &str) {
        if let Some(b) = self.ivars().page_search.borrow().as_ref() {
            b.set_clear_visible(!text.is_empty());
        }
        *self.ivars().filter_q.borrow_mut() = text.to_owned();
        self.views().grid.reloadData();
        let none = !text.trim().is_empty() && self.shown_count() == 0;
        let line = format!("Nothing here matches “{}”.", text.trim());
        self.show_status(if none { &line } else { "" }, false);
    }

    /// The clear button: empty the field and show everything.
    pub(crate) fn filter_clear(&self) {
        if let Some(b) = self.ivars().page_search.borrow().as_ref() {
            b.field.setStringValue(ns_string!(""));
        }
        self.filter_set("");
    }

    /// A new page starts with nothing filtered.
    pub(crate) fn filter_reset(&self) {
        self.ivars().filter_q.borrow_mut().clear();
        self.ivars().filter_ix.borrow_mut().clear();
        if let Some(b) = self.ivars().page_search.borrow().as_ref() {
            b.field.setStringValue(ns_string!(""));
            b.set_clear_visible(false);
        }
    }

    /// ⌘F and /: put the cursor in the page's bar. False when the page has none.
    pub(crate) fn filter_focus(&self) -> bool {
        let route = self.ivars().route.borrow().clone();
        if !self.filterable(&route) {
            return false;
        }
        if let (Some(b), Some(w)) = (
            self.ivars().page_search.borrow().as_ref(),
            self.ivars().window.get(),
        ) {
            w.makeFirstResponder(Some(&b.field));
            return true;
        }
        false
    }

    /// `MICA_TEST_SET=filter=text`: type into the page's bar.
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    pub(crate) fn filter_test(&self, text: &str) {
        if let Some(b) = self.ivars().page_search.borrow().as_ref() {
            b.field.setStringValue(&NSString::from_str(text));
        }
        self.filter_text_changed();
    }
}
