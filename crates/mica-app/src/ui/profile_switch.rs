//! Entering another profile without leaving the process. `startup::swap_profile` has already
//! put the new profile's database and settings in place; this empties everything in memory
//! that held the old profile's data, builds the window's content again in the new profile's
//! look and shows its Home. Each profile's history must stay completely separate, so every
//! cache that can hold something of a profile is in the lists below.

use super::*;

/// Empty every memory cache that holds a profile's data:
///
/// - Watched ids for Hide watched (`watched`), the Not interested list and queue
///   (`playlists`), search filters (`searchfilter`), the search drop-down's recents and
///   suggestions (`searchdrop`), DeArrow answers (`dearrow`), the context menus' noted rows
///   (`ctxmenu`), the Shorts feed (`shorts`), the player's volume and mute (`player`), the
///   playback chain and resume point (`playback`), Spaces (`spaces`), the downloads status
///   and reserved space (`downloads`; running downloads stop).
/// - Lock in state (`lockin::reset`), read again from the new profile by `lockin::load`.
/// - Captions: the YouTube tracks and lines (`captions_yt::clear`), the lines made on this
///   Mac (`macsub::clear`), the caption text and held place and size (`captions::clear`,
///   `captions::reset_profile`).
/// - The skipper's segments for the video (`sponsor::end`) and the corner player
///   (`corner::clear`).
/// - The ⌘K bar's saved picks and online answers (`palette::reset`).
/// - Settings pages built for the old profile (`settings::reset`).
/// - YouTube sync: schedule, run and web view (`ytsync::reset`); the YouTube visitor id
///   (`data::clear_visitor`).
/// - Home's lists, taste, personal rows, page answers and Undo (`home_reset_for_profile`).
/// - Thumbnail failures (`thumbs::forget_failed_pictures`).
/// - The window's own state: History and Back lists, the page on screen, the channel,
///   Subscriptions count, images, the profile list shown by the bar (see `enter_profile`).
pub(crate) fn reset_memory() {
    crate::watched::reset();
    crate::playlists::reset();
    crate::searchfilter::reset();
    searchdrop::reset();
    crate::spaces::reset();
    crate::dearrow::reset();
    crate::downloads::reset();
    crate::player::reset_prefs();
    ctxmenu::reset();
    crate::shorts::reset_feed();
    crate::playback::reset_profile();
    crate::lockin::reset();
    crate::stats::reset();
    crate::captions::clear();
    crate::captions::reset_profile();
    crate::sponsor::end();
    crate::corner::clear();
    crate::palette::reset();
    crate::settings::reset();
    crate::ytsync::reset();
    crate::data::clear_visitor();
    thumbs::forget_failed_pictures();
}

impl Delegate {
    /// Called on the main thread right after the store and settings were swapped.
    pub(crate) fn enter_profile(&self) {
        let iv = self.ivars();
        self.close_watch();
        reset_memory();
        self.home_reset_for_profile();
        iv.back.borrow_mut().clear();
        iv.fwd.borrow_mut().clear();
        iv.pending_y.set(None);
        iv.items.borrow_mut().clear();
        iv.watch_seed.take();
        iv.filter_q.borrow_mut().clear();
        iv.filter_ix.borrow_mut().clear();
        iv.page_search.take();
        iv.subs_new.set(0);
        iv.library_tab.set("Carry on");
        iv.search_channels.borrow_mut().clear();
        iv.channel_row.take();
        iv.head_page.take();
        iv.history.take();
        iv.playlist_ids.borrow_mut().clear();
        iv.more_topics.borrow_mut().clear();
        iv.fetching_more.set(false);
        iv.shelf.borrow_mut().clear();
        iv.shelf_loading.set(false);
        iv.shelf_slot_seen.set(None);
        iv.inflight.borrow_mut().clear();
        iv.waiting.borrow_mut().clear();
        self.purge_images();
        *iv.route.borrow_mut() = Route::Home;

        state::follow_settings();
        self.watch_settings();
        crate::lockin::load(self);
        // The look, the region, the font and the window's content come from the new
        // profile's settings; the window itself stays where and as large as it is.
        self.rebuild();
        self.sync_incognito();
        self.update_memory_meter();
        crate::downloads::load_cache();
        self.spaces_restore();
        crate::ytsync::begin();
        crate::spotlight::replace();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (name, fill it with something, does it hold something)
    type Cache = (&'static str, fn(), fn() -> bool);

    const CACHES: &[Cache] = &[
        (
            "watched ids",
            crate::watched::test_fill,
            crate::watched::test_holds,
        ),
        (
            "Not interested list",
            crate::playlists::test_fill,
            crate::playlists::test_holds,
        ),
        (
            "search filters",
            crate::searchfilter::test_fill,
            crate::searchfilter::test_holds,
        ),
        (
            "search drop-down",
            searchdrop::test_fill,
            searchdrop::test_holds,
        ),
        (
            "Spaces",
            crate::spaces::test_fill,
            crate::spaces::test_holds,
        ),
        (
            "DeArrow answers",
            crate::dearrow::test_fill,
            crate::dearrow::test_holds,
        ),
        (
            "downloads status",
            crate::downloads::test_fill,
            crate::downloads::test_holds,
        ),
        (
            "player volume and mute",
            crate::player::test_fill,
            crate::player::test_holds,
        ),
        ("noted rows", ctxmenu::test_fill, ctxmenu::test_holds),
        (
            "Shorts feed",
            crate::shorts::test_fill,
            crate::shorts::test_holds,
        ),
        (
            "playback chain",
            crate::playback::test_fill,
            crate::playback::test_holds,
        ),
    ];

    /// A profile's history must stay separate: every cache that can be tested without a
    /// window is filled, `reset_memory` runs, and each is found empty.
    #[test]
    fn a_switch_empties_every_cache_that_holds_a_profiles_data() {
        for (name, fill, holds) in CACHES {
            fill();
            assert!(holds(), "test setup: {name} was not filled");
        }
        reset_memory();
        for (name, _, holds) in CACHES {
            assert!(
                !holds(),
                "{name} still holds the old profile's data after a switch"
            );
        }
    }
}
