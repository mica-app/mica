//! The glass search bar as a filter: on the pages that list videos it narrows the cards as
//! you type (title and channel). The page's items are never touched; the grid reads
//! through `filter_ix`, so nothing is fetched or reloaded and Back still finds its place.

use super::searchbar::{self, SearchBar};
use super::*;

impl Delegate {
    /// Pages that list videos and carry the bar in the strip above them.
    pub(crate) fn filterable(&self, r: &Route) -> bool {
        match r {
            Route::Page(i) => !matches!(SIDE[*i], "Home" | "Shorts" | "Help" | "Viewing time"),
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
            let b = searchbar::build(self.mtm(), self.target(), None, "Search YouTube");
            self.views().root.addSubview(&b.root);
            *self.ivars().page_search.borrow_mut() = Some(b);
        }
        let results = matches!(route, Route::Search(_));
        if let Some(b) = self.ivars().page_search.borrow().as_ref() {
            searchdrop::attach(
                self.mtm(),
                b,
                if results {
                    searchdrop::Mode::Results
                } else {
                    searchdrop::Mode::Filter
                },
            );
            b.root.setHidden(false);
            b.place(x, w);
            if let Route::Search(q) = &route {
                searchdrop::show_query(b, q);
            }
            searchdrop::focus_if_asked(self, b);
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
        *self.ivars().filter_q.borrow_mut() = text.to_owned();
        self.views().grid.reloadData();
        let none = !text.trim().is_empty() && self.shown_count() == 0;
        let line = format!("Nothing here matches “{}”.", text.trim());
        self.show_status(if none { &line } else { "" }, false);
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

    /// ⌘F and /: the cursor goes into this page's bar; a page without one opens the
    /// search page with the cursor in it.
    pub(crate) fn open_search(&self) {
        if self.search_focus() {
            return;
        }
        searchdrop::focus_next();
        self.navigate(Route::Search(String::new()));
    }

    pub(crate) fn search_focus(&self) -> bool {
        let route = self.ivars().route.borrow().clone();
        let field = if route == Route::Home {
            self.home_search_field()
        } else if self.filterable(&route) {
            self.ivars()
                .page_search
                .borrow()
                .as_ref()
                .map(|b| b.field.clone())
        } else {
            None
        };
        match (field, self.ivars().window.get()) {
            (Some(f), Some(w)) => {
                w.makeFirstResponder(Some(&f));
                true
            }
            _ => false,
        }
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
