//! The video page (docs/ui-build-2.md "Watching"): the picture right of the bar with its
//! timeline and buttons in a strip under it, then the title in full, channel, Subscribe,
//! Watch later and Copy link, a short description, comments. Up next and Chapters live
//! in the right column in `watchside.rs`.

use mica_yt::YtError;
use mica_yt::feed::{Comment, CommentPage, VideoItem, WatchPage};
use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadOnly, sel};
use objc2_app_kit::*;
use objc2_foundation::{NSNotificationCenter, NSOperationQueue, NSPoint, NSString};

use crate::theme::*;
use crate::ui::{
    Delegate, FlipView, announce, attributed, avatar_hue, badge, flip, join, label, pill_button,
    rect, text_button, text_height, wrapping,
};
use crate::watchside::SIDE_W;

const UP_NEXT_THUMB: (f64, f64) = (156.0, 88.0);
const TWO_COLUMNS_FROM: f64 = 980.0;
const COLUMN_GAP: f64 = 24.0;

thread_local! {
    /// Bumped when a video page is built or closed: a teardown put off to the next turn
    /// runs only if nothing happened to the page since.
    static WATCH_EPOCH: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Bumped when the Up next list is replaced, so rows still coming for the old list stop.
    static UP_NEXT_GEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static WIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The page is in two columns, so the scroll view is narrower than the content area.
    static COLUMN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SCROLL_OBS: std::cell::RefCell<Option<Retained<objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>>>> = const { std::cell::RefCell::new(None) };
}

/// Key T: the video across the whole page, Up next below. Returns the new state.
pub(crate) fn toggle_wide() -> bool {
    let wide = !WIDE.get();
    WIDE.set(wide);
    crate::with_app(|d| d.layout_watch());
    wide
}

/// The picture's height for a column `width` wide in a view `view_h` high: 16:9, but low
/// enough that the title and the first comments show below it.
pub(crate) fn picture_size(width: f64, view_h: f64, shape: f64) -> (f64, f64) {
    // Theatre mode gives the picture the height, down to the title.
    let cap = if WIDE.get() {
        view_h - 150.0
    } else {
        (view_h * 0.52).max(view_h - 340.0)
    }
    .max(240.0);
    let h = (width / shape).min(cap).round();
    ((h * shape).round().min(width), h)
}

pub(crate) struct WatchViews {
    doc: Retained<FlipView>,
    player: Retained<FlipView>,
    title: Retained<NSTextField>,
    avatar: Retained<FlipView>,
    channel: Retained<NSButton>,
    subscribers: Retained<NSTextField>,
    subscribe: Retained<NSButton>,
    /// Watch later, Copy link.
    pills: Vec<Retained<NSButton>>,
    desc_meta: Retained<NSTextField>,
    desc: Retained<objc2_app_kit::NSTextView>,
    /// Show more / Show less, on the views line.
    desc_toggle: Retained<NSButton>,
    desc_open: bool,
    comments_head: Retained<NSTextField>,
    comments: Vec<Retained<FlipView>>,
    /// What each row in `comments` is (same order).
    slots: Vec<Slot>,
    /// Replies by the id of the comment they belong to.
    replies: std::collections::HashMap<String, Replies>,
    more: Retained<NSButton>,
    comments_token: Option<String>,
    /// A page of comments is on its way: scrolling asks for no second one.
    fetching: bool,
    /// The first page of comments did not load.
    comments_failed: bool,
    /// Counts the lists shown, so a page of an older one is dropped when it arrives.
    epoch: u64,
    /// Top, Newest.
    sort_btns: [Retained<NSButton>; 2],
    sort_tokens: [Option<String>; 2],
    sort: usize,
    /// Sort the list is being replaced with.
    switching: Option<usize>,
    pub(crate) page: WatchPage,
    /// The page's own data has not arrived yet: placeholders show where it will go.
    loading: bool,
    /// The card's picture under the video until its first frame.
    poster: Option<Retained<NSView>>,
    skel: Option<Skel>,
}

/// One row of the comment list.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Slot {
    Comment(String),
    /// A reply to the comment with this id.
    Reply(String),
    /// The button that loads the next replies of the comment with this id.
    MoreReplies(String),
}

/// The replies of one comment: loaded when the person opens them.
#[derive(Default)]
struct Replies {
    /// "12" in "12 replies".
    count: String,
    /// The page to ask for next.
    token: Option<String>,
    loaded: bool,
    open: bool,
    busy: bool,
}

/// Replies at most this many to a page, comments at most this many (text fields are not
/// reused, so layout cost grows with every row).
const REPLIES_PAGE: usize = 20;
const COMMENTS_PAGE: usize = 50;
/// Rows built per turn of the main loop, so no turn runs past a frame.
const COMMENT_CHUNK: usize = 2;
const UP_NEXT_CHUNK: usize = 2;
/// Ask for more comments when this close (in points) to the end of the page.
const MORE_AHEAD: f64 = 900.0;
const REPLY_INDENT: f64 = 44.0;
/// Up next in a narrow window: a short box with its own scroll.
const NARROW_SIDE_H: f64 = 420.0;

/// Placeholder shapes, placed by `layout_watch` with the real views' own geometry.
struct Skel {
    outer: Retained<NSView>,
    title: Retained<NSView>,
    channel: Retained<NSView>,
    subs: Retained<NSView>,
    desc: [Retained<NSView>; 2],
    comments: Vec<[Retained<NSView>; 4]>,
}

impl Delegate {
    /// The clicked card's own details, shown at once while the page loads.
    pub(crate) fn seed_watch(&self, v: VideoItem) {
        *self.ivars().watch_seed.borrow_mut() = Some(v);
    }

    /// DeArrow branding arrived: swap the open Watch page's title.
    pub(crate) fn rebrand_watch(&self, ids: &[String]) {
        {
            let w = self.ivars().watch.borrow();
            let Some(w) = w.as_ref().filter(|w| ids.contains(&w.page.id)) else {
                return;
            };
            let Some(t) = crate::dearrow::title(&w.page.id) else {
                return;
            };
            w.title.setStringValue(&NSString::from_str(&t));
        }
        self.layout_watch();
    }

    pub(crate) fn toggle_description(&self) {
        {
            let mut g = self.ivars().watch.borrow_mut();
            let Some(w) = g.as_mut() else { return };
            w.desc_open = !w.desc_open;
            let t = if w.desc_open {
                "Show less"
            } else {
                "Show more"
            };
            w.desc_toggle
                .setAttributedTitle(&attributed(t, 14.0, true, pal().ink));
        }
        self.layout_watch();
    }

    /// Open one long comment in full.
    pub(crate) fn read_more(&self, button: &NSButton) {
        // SAFETY: property read on the main thread.
        if let Some(row) = unsafe { button.superview() } {
            row.setIdentifier(Some(&NSString::from_str("open")));
        }
        self.layout_watch();
    }

    /// A video opened from the screen in front (a grid card, an Up next row): what that
    /// screen knows about it.
    pub(crate) fn seed_from_screen(&self, id: &str) {
        if self
            .ivars()
            .watch_seed
            .borrow()
            .as_ref()
            .is_some_and(|v| v.id == id)
        {
            return;
        }
        let found = self
            .ivars()
            .watch
            .borrow()
            .as_ref()
            .and_then(|w| w.page.related.iter().find(|r| r.id == id).cloned())
            .or_else(|| {
                self.ivars()
                    .items
                    .borrow()
                    .iter()
                    .find(|r| r.id == id)
                    .cloned()
            });
        *self.ivars().watch_seed.borrow_mut() = found;
    }

    /// Click: the page exists in its final layout at once, from what the card knew.
    pub(crate) fn open_watch_shell(&self, id: &str) {
        let seed = self.ivars().watch_seed.borrow_mut().take();
        let mut page = WatchPage {
            id: id.to_owned(),
            ..WatchPage::default()
        };
        if let Some(v) = seed.filter(|v| v.id == id) {
            page.title = v.title;
            page.channel = v.channel;
            page.channel_id = v.channel_id;
            page.avatar = v.avatar;
            page.views = v.views;
            page.published = v.published;
        }
        if crate::downloads::local_file(id).is_some() {
            page = offline_watch_page(id, Some(&page));
        }
        self.build_watch(page, true);
        crate::navprobe::mark("skeleton");
    }

    /// The page's data arrived: fill the shell in place.
    pub(crate) fn open_watch(&self, page: WatchPage) {
        let shell = self
            .ivars()
            .watch
            .borrow()
            .as_ref()
            .is_some_and(|w| w.loading && w.page.id == page.id);
        if shell {
            self.fill_watch(page);
        } else {
            self.build_watch(page, false);
        }
    }

    fn build_watch(&self, mut page: WatchPage, loading: bool) {
        crate::playlists::drop_hidden(&mut page.related);
        WATCH_EPOCH.set(WATCH_EPOCH.get() + 1);
        COMMENT_H.with_borrow_mut(|m| m.clear());
        UP_NEXT_GEN.set(UP_NEXT_GEN.get() + 1);
        let mtm = self.mtm();
        let t = self.target();
        let v = self.views();
        let doc = flip(mtm, (!crate::background::active()).then(|| pal().bg), 0.0);

        let player = flip(mtm, None, 0.0);
        player.setAccessibilityElement(true);
        player.setAccessibilityLabel(Some(&NSString::from_str(&page.title)));
        let next = page.related.first().map(|r| r.id.clone());
        let adopted = crate::playback::adopt(&page.id);
        let poster = crate::timed("poster", || {
            adopted.is_none().then(|| self.poster(&page.id))
        });
        if let Some(p) = &poster {
            player.addSubview(p);
        }
        let host = crate::timed("playback start", || {
            adopted.unwrap_or_else(|| crate::playback::start(mtm, &page.id, next))
        });
        crate::playback::set_channel(&page.id, page.channel_id.clone());
        if poster.is_some() {
            crate::playback::clear_backdrop();
        }
        player.addSubview(&host);
        crate::system::set_meta(&page.id, &page.title, &page.channel);
        crate::stats::note_channel(&page.id, &page.channel);

        crate::dearrow::want(&page.id);
        let shown = crate::dearrow::title(&page.id);
        let title = wrapping(
            mtm,
            shown.as_deref().unwrap_or(&page.title),
            20.0,
            true,
            pal().ink,
            0,
        );
        let avatar = flip(mtm, Some(avatar_hue(&page.channel)), 14.0);
        if let Some(url) = &page.avatar {
            self.image_into(&avatar, url, url, 120);
        }
        let channel = text_button(mtm, &page.channel, t, sel!(openWatchTarget:));
        channel.setAttributedTitle(&attributed(&page.channel, 15.0, true, pal().ink));
        if let Some(id) = &page.channel_id {
            channel.setIdentifier(Some(&NSString::from_str(&format!("channel:{id}"))));
        } else {
            channel.setEnabled(false);
        }
        // SAFETY: framework constants, only read.
        channel.setAccessibilityRole(Some(unsafe { NSAccessibilityLinkRole }));
        let subscribers = label(
            mtm,
            page.subscribers.as_deref().unwrap_or(""),
            12.5,
            false,
            pal().mute,
        );
        let subscribe = pill_button(mtm, "Subscribe", t, sel!(toggleSubscribe:), true);
        match &page.channel_id {
            Some(id) => {
                *self.ivars().channel_row.borrow_mut() = Some(mica_store::ChannelRow {
                    id: id.clone(),
                    title: page.channel.clone(),
                    handle: None,
                    avatar_url: page.avatar.clone(),
                });
                crate::ui::sync_subscribe(&subscribe, id.clone());
            }
            None if loading => subscribe.setEnabled(false),
            None => crate::ui::dim(&subscribe, "This channel can't be subscribed to from here"),
        }

        let save = pill_button(mtm, "Watch later", t, sel!(saveWatchLater:), false);
        let share = pill_button(mtm, "Copy link", t, sel!(copyLink:), false);
        share.setToolTip(Some(&NSString::from_str("Copy the video's link")));
        let add = pill_button(mtm, "Add to playlist", t, sel!(addToPlaylist:), false);
        let download = pill_button(mtm, "Download", t, sel!(downloadVideo:), false);
        download.setToolTip(Some(&NSString::from_str("Save video offline")));
        let pills = vec![save, add, download, share];
        for b in pills.iter().chain([&subscribe]) {
            if let Some(l) = b.layer() {
                l.setCornerRadius(15.0);
                if !std::ptr::eq(&**b, &*subscribe) {
                    l.setBackgroundColor(Some(&color(pal().hov).CGColor()));
                }
            }
        }

        let desc_meta = label(
            mtm,
            &join([page.views.as_deref(), page.published.as_deref()], " · "),
            14.0,
            true,
            pal().ink,
        );
        let desc = crate::timed("desc view", || {
            crate::richtext::view(mtm, &page.description, 14.0, pal().mute, 2)
        });
        let desc_toggle = pill_button(mtm, "Show more", t, sel!(toggleDescription:), false);
        desc_toggle.setHidden(true);

        let comments_head = label(mtm, "Comments", 20.0, true, pal().ink);
        let more = pill_button(mtm, "Show more comments", t, sel!(moreComments:), false);
        more.setHidden(true);
        let sort_btns = ["Top", "Newest"].map(|n| {
            let b = pill_button(mtm, n, t, sel!(sortComments:), false);
            b.setIdentifier(Some(&NSString::from_str(n)));
            b.setHidden(true);
            b
        });
        style_sort(&sort_btns, 0);

        // The rows come a few per turn of the main loop, so no turn runs past a frame.
        UP_NEXT_GEN.set(UP_NEXT_GEN.get() + 1);
        let mut rows = Vec::new();
        if crate::lockin::covers(mica_core::lock::What::Next) {
            rows.push(self.notice_row(mica_core::lock::What::Next));
        } else if !page.related.is_empty() {
            let (epoch, rest) = (UP_NEXT_GEN.get(), page.related.clone());
            crate::on_main(move |d| d.add_up_next_rows(epoch, rest));
        }
        let chapters: Vec<_> = page
            .chapters
            .iter()
            .map(|c| (c.start, c.title.clone()))
            .collect();
        crate::playback::set_chapters(chapters.clone());
        crate::watchside::build(mtm, rows, &chapters);
        crate::chat::set_source(self.mtm(), &page.id, page.chat.clone());
        if loading {
            crate::timed("side loading", crate::watchside::set_loading);
        }

        for c in [
            &*player as &NSView,
            &title,
            &avatar,
            &channel,
            &subscribers,
            &subscribe,
            &desc_meta,
            &desc,
            &desc_toggle,
            &comments_head,
            &more,
            &sort_btns[0],
            &sort_btns[1],
        ] {
            doc.addSubview(c);
        }
        for p in &pills {
            doc.addSubview(p);
        }
        v.watch_scroll.setAutomaticallyAdjustsContentInsets(false);
        v.watch_scroll
            .setContentInsets(objc2_foundation::NSEdgeInsets {
                top: 0.0,
                left: 0.0,
                bottom: 0.0,
                right: 0.0,
            });
        crate::timed("set document", || {
            v.watch_scroll.setDocumentView(Some(&doc))
        });
        v.watch_scroll
            .contentView()
            .scrollToPoint(NSPoint::new(0.0, 0.0));
        v.watch_scroll
            .reflectScrolledClipView(&v.watch_scroll.contentView());
        v.watch_scroll.setHidden(false);
        self.watch_scroll_observer();
        crate::mousemon::install();

        let skel = crate::timed("skeleton", || {
            loading.then(|| Self::watch_skel(mtm, &doc, &page))
        });
        let token = page.comments_token.clone();
        *self.ivars().watch.borrow_mut() = Some(WatchViews {
            doc,
            player,
            title,
            avatar,
            channel,
            subscribers,
            subscribe,
            pills,
            desc_meta,
            desc,
            desc_toggle,
            desc_open: false,
            comments_head,
            comments: Vec::new(),
            slots: Vec::new(),
            replies: Default::default(),
            more,
            comments_token: None,
            fetching: false,
            comments_failed: false,
            epoch: 0,
            sort_btns,
            sort_tokens: [None, None],
            sort: 0,
            switching: None,
            page,
            loading,
            poster,
            skel,
        });
        crate::timed("shell layout", || self.layout_watch());
        if loading {
            return;
        }
        self.start_comments(token);
    }

    /// Fetch the first comments, or say why there are none: turned off, or locked.
    fn start_comments(&self, token: Option<String>) {
        if crate::lockin::covers(mica_core::lock::What::Comments) {
            let row = self.notice_row(mica_core::lock::What::Comments);
            if let Some(w) = self.ivars().watch.borrow_mut().as_mut() {
                w.doc.addSubview(&row);
                w.comments.push(row);
                w.slots.push(Slot::Comment(String::new()));
            }
            self.layout_watch();
        } else if let Some(token) = token {
            self.fetch_comments(token, None);
        } else {
            self.set_comments_head("Comments are turned off or unavailable.");
        }
    }

    /// The card's picture, with one quiet pulsing dot, under the video until it has a frame.
    fn poster(&self, id: &str) -> Retained<NSView> {
        let mtm = self.mtm();
        let poster = flip(mtm, Some(pal().soft), CARD_RADIUS);
        let px = 960.0;
        let urls = crate::images::card_sources(id, false, px, None);
        if !urls.is_empty() {
            self.image_into_any(&poster, id, urls, px as i32);
        }
        let dot = crate::ui::skeleton::shape(mtm, 6.0);
        if let Some(l) = dot.layer() {
            l.setBackgroundColor(Some(&color_a(0xFFFFFF, 0.85).CGColor()));
        }
        dot.setFrame(rect(0.0, 0.0, 12.0, 12.0));
        dot.setIdentifier(Some(&NSString::from_str("poster-dot")));
        if let Some(l) = dot.layer() {
            crate::ui::skeleton::pulse(&l);
        }
        poster.addSubview(&dot);
        Retained::into_super(poster)
    }

    /// The video has a picture: the poster fades out.
    pub(crate) fn watch_first_frame(&self) {
        let poster = self
            .ivars()
            .watch
            .borrow_mut()
            .as_mut()
            .and_then(|w| w.poster.take());
        if let Some(p) = poster {
            crate::ui::remove_after_fade(p);
        }
    }

    fn watch_skel(mtm: objc2::MainThreadMarker, doc: &NSView, page: &WatchPage) -> Skel {
        use crate::ui::skeleton::{ghost_pair, shape};
        let (outer, inner) = ghost_pair(mtm);
        let mk = |r: f64| {
            let b = shape(mtm, r);
            inner.addSubview(&b);
            b
        };
        let (title, channel) = (mk(5.0), mk(4.0));
        title.setHidden(!page.title.is_empty());
        channel.setHidden(!page.channel.is_empty());
        let subs = mk(4.0);
        let desc = [mk(4.0), mk(4.0)];
        let comments = (0..3)
            .map(|_| [mk(16.0), mk(4.0), mk(4.0), mk(4.0)])
            .collect();
        subs.setHidden(page.subscribers.is_some());
        doc.addSubview(&outer);
        Skel {
            outer,
            title,
            channel,
            subs,
            desc,
            comments,
        }
    }

    /// Put the data into the shell where the placeholders were; nothing changes size.
    fn fill_watch(&self, mut page: WatchPage) {
        crate::playlists::drop_hidden(&mut page.related);
        let mtm = self.mtm();
        let t = self.target();
        crate::dearrow::want(&page.id);
        // The rows come a few per turn of the main loop, so no turn runs past a frame.
        UP_NEXT_GEN.set(UP_NEXT_GEN.get() + 1);
        let mut rows = Vec::new();
        if crate::lockin::covers(mica_core::lock::What::Next) {
            rows.push(self.notice_row(mica_core::lock::What::Next));
        } else if !page.related.is_empty() {
            let (epoch, rest) = (UP_NEXT_GEN.get(), page.related.clone());
            crate::on_main(move |d| d.add_up_next_rows(epoch, rest));
        }
        let chapters: Vec<_> = page
            .chapters
            .iter()
            .map(|c| (c.start, c.title.clone()))
            .collect();
        let _ = (mtm, t);
        let skel = {
            let mut g = self.ivars().watch.borrow_mut();
            let Some(w) = g.as_mut() else { return };
            let shown = crate::dearrow::title(&page.id).unwrap_or_else(|| page.title.clone());
            if w.title.stringValue().to_string() != shown {
                w.title.setStringValue(&NSString::from_str(&shown));
            }
            w.channel
                .setAttributedTitle(&attributed(&page.channel, 15.0, true, pal().ink));
            w.subscribers.setStringValue(&NSString::from_str(
                page.subscribers.as_deref().unwrap_or(""),
            ));
            w.subscribe.setEnabled(true);
            match &page.channel_id {
                Some(id) => {
                    w.channel
                        .setIdentifier(Some(&NSString::from_str(&format!("channel:{id}"))));
                    w.channel.setEnabled(true);
                    *self.ivars().channel_row.borrow_mut() = Some(mica_store::ChannelRow {
                        id: id.clone(),
                        title: page.channel.clone(),
                        handle: None,
                        avatar_url: page.avatar.clone(),
                    });
                    crate::ui::sync_subscribe(&w.subscribe, id.clone());
                }
                None => crate::ui::dim(
                    &w.subscribe,
                    "This channel can't be subscribed to from here",
                ),
            }
            if page.avatar != w.page.avatar
                && let Some(url) = &page.avatar
            {
                self.image_into(&w.avatar, url, url, 120);
            }
            w.desc_meta.setStringValue(&NSString::from_str(&join(
                [page.views.as_deref(), page.published.as_deref()],
                " · ",
            )));
            crate::timed("description text", || {
                crate::richtext::set_text(&w.desc, &page.description, 14.0, pal().mute);
            });
            w.loading = false;
            w.comments_token = None;
            w.page = page.clone();
            w.skel.take()
        };
        crate::system::set_meta(&page.id, &page.title, &page.channel);
        crate::stats::note_channel(&page.id, &page.channel);
        crate::playback::set_chapters(chapters.clone());
        let next = crate::playlists::next_after(&page.id)
            .unwrap_or_else(|| page.related.first().map(|r| r.id.clone()));
        crate::playback::set_next(&page.id, next);
        crate::playback::set_channel(&page.id, page.channel_id.clone());
        crate::timed("side fill", || crate::watchside::fill(rows, &chapters));
        crate::chat::set_source(self.mtm(), &page.id, page.chat.clone());
        if let Some(s) = skel {
            crate::ui::remove_after_fade(s.outer);
        }
        crate::timed("layout watch", || self.layout_watch());
        self.sync_save_pill(&page.id);
        self.sync_download_pill(&page.id);
        crate::timed("start comments", || {
            self.start_comments(page.comments_token)
        });
    }

    /// Watch the page's scroll position: the player docks to the column when the picture
    /// has scrolled out of view.
    fn watch_scroll_observer(&self) {
        let clip = self.views().watch_scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        let block =
            block2::RcBlock::new(|_n: std::ptr::NonNull<objc2_foundation::NSNotification>| {
                crate::guard(|| {
                    crate::with_app(|d| {
                        d.check_dock();
                        d.maybe_load_more();
                    })
                });
            });
        // SAFETY: the block only touches main-thread state; removed in `close_watch`.
        let obs = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSViewBoundsDidChangeNotification),
                Some(&clip),
                Some(&NSOperationQueue::mainQueue()),
                &block,
            )
        };
        SCROLL_OBS.with_borrow_mut(|o| *o = Some(obs));
    }

    fn check_dock(&self) {
        if !COLUMN.get() {
            return;
        }
        let docked = crate::watchside::is_docked();
        let (bottom, host) = {
            let guard = self.ivars().watch.borrow();
            let Some(w) = guard.as_ref() else { return };
            // SAFETY: property read on the main thread.
            let host = if docked {
                None
            } else {
                w.player.subviews().lastObject()
            };
            (
                w.player.frame().origin.y + w.player.frame().size.height,
                host,
            )
        };
        let off = self.views().watch_scroll.contentView().bounds().origin.y;
        if !docked && off > bottom - 4.0 {
            if let Some(h) = host {
                crate::watchside::dock(&h);
                self.layout_watch();
            }
        } else if docked && off < bottom - 80.0 {
            self.undock_player();
        }
    }

    fn undock_player(&self) {
        let Some(host) = crate::watchside::undock() else {
            return;
        };
        if let Some(w) = self.ivars().watch.borrow().as_ref() {
            w.player.addSubview(&host);
        }
        self.layout_watch();
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) fn test_scroll(&self, y: f64) {
        let ws = self.views().watch_scroll.clone();
        ws.contentView().scrollToPoint(NSPoint::new(0.0, y));
        ws.reflectScrolledClipView(&ws.contentView());
    }

    /// `MICA_TEST_STEPS` steps for the comments: `replies`, `newest`, `top`, `scrollend`.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn test_comments(&self, what: &str) {
        let button = {
            let g = self.ivars().watch.borrow();
            let Some(w) = g.as_ref() else { return };
            match what {
                "replies" => w
                    .comments
                    .iter()
                    .zip(&w.slots)
                    .find(|(_, s)| matches!(s, Slot::Comment(id) if w.replies.contains_key(id)))
                    .and_then(|(r, s)| reply_button(r, s)),
                "newest" => Some(w.sort_btns[1].clone()),
                "top" => Some(w.sort_btns[0].clone()),
                _ => None,
            }
        };
        match (what, button) {
            ("replies", Some(b)) => self.toggle_replies(&b),
            ("newest" | "top", Some(b)) => self.sort_comments(&b),
            ("scrollend", _) => self.test_scroll(1.0e6),
            _ => eprintln!("mica: test step {what}: nothing to do"),
        }
        let g = self.ivars().watch.borrow();
        if let Some(w) = g.as_ref() {
            eprintln!(
                "mica: comments rows={} replies_open={} sort={} fetching={} token={}",
                w.comments.len(),
                w.replies.values().filter(|r| r.open).count(),
                w.sort,
                w.fetching,
                w.comments_token.is_some()
            );
        }
    }

    /// A click on the docked player: back up to the full-size video.
    pub(crate) fn scroll_watch_top(&self) {
        let ws = self.views().watch_scroll.clone();
        ws.contentView().scrollToPoint(NSPoint::new(0.0, 0.0));
        ws.reflectScrolledClipView(&ws.contentView());
        self.undock_player();
    }

    /// Show other videos in Up next, in place.
    pub(crate) fn refresh_up_next(&self) {
        if crate::lockin::covers(mica_core::lock::What::Next) {
            return;
        }
        let Some(id) = self
            .ivars()
            .watch
            .borrow()
            .as_ref()
            .map(|w| w.page.id.clone())
        else {
            return;
        };
        if !crate::watchside::start_refresh() {
            return;
        }
        let generation = self.ivars().generation.get();
        crate::runtime().spawn(async move {
            let r = crate::data::watch(&id).await;
            crate::on_main(move |d| d.on_up_next(generation, &id, r.map(|p| p.related)));
        });
    }

    fn on_up_next(&self, generation: u64, id: &str, r: Result<Vec<VideoItem>, YtError>) {
        let same = self
            .ivars()
            .watch
            .borrow()
            .as_ref()
            .is_some_and(|w| w.page.id == id);
        if generation != self.ivars().generation.get() || !same {
            return;
        }
        crate::watchside::end_refresh();
        match r {
            Ok(mut items) if !items.is_empty() => {
                crate::playlists::drop_hidden(&mut items);
                UP_NEXT_GEN.set(UP_NEXT_GEN.get() + 1);
                let rows = items.iter().map(|r| self.up_next_row(r)).collect();
                crate::watchside::set_rows(rows);
                self.layout_watch();
            }
            Ok(_) => {}
            Err(e) => {
                eprintln!("mica: up next: {}", crate::data::err_kind(&e));
                self.toast("Couldn't refresh. Try again.");
            }
        }
    }

    /// A row that says a part of the page is locked (one subview: the layouts give it its own height).
    fn notice_row(&self, what: mica_core::lock::What) -> Retained<FlipView> {
        let row = flip(self.mtm(), None, 0.0);
        row.addSubview(&crate::lockpage::inline(self.mtm(), what));
        row
    }

    pub(crate) fn up_next_row(&self, r: &VideoItem) -> Retained<FlipView> {
        crate::timed("row note", || crate::ui::note_item(r));
        let mtm = self.mtm();
        let row = flip(mtm, None, 0.0);
        let (tw, th) = UP_NEXT_THUMB;
        let thin = crate::ui::thin();
        let thumb = flip(mtm, Some(pal().soft), 8.0);
        thumb.setFrame(rect(0.0, 0.0, tw, th));
        // Thin mode keeps the (empty) view so the row's parts keep their places.
        thumb.setHidden(thin);
        if let Some(l) = thumb.layer() {
            // SAFETY: framework constants, only read.
            l.setContentsGravity(unsafe { objc2_quartz_core::kCAGravityResizeAspectFill });
        }
        if let Some(len) = r
            .length
            .as_deref()
            .or(r.live.then_some("Live"))
            .filter(|_| !thin)
        {
            let b = badge(mtm);
            b.setStringValue(&NSString::from_str(len));
            b.sizeToFit();
            let bw = b.frame().size.width + 10.0;
            b.setFrame(rect(tw - 4.0 - bw, th - 4.0 - 20.0, bw, 20.0));
            thumb.addSubview(&b);
        }
        let px = tw * self.backing_scale();
        let urls = crate::images::card_sources(&r.id, false, px, None);
        if !urls.is_empty() && !thin {
            crate::timed("row image", || {
                self.image_into_any(&thumb, &r.id, urls, px.ceil() as i32)
            });
        }
        let title = crate::timed("row title", || {
            wrapping(mtm, &r.title, 14.0, true, pal().ink, 2)
        });
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let channel = label(mtm, &r.channel, 12.5, false, pal().mute);
        let meta = label(
            mtm,
            &join(
                [
                    r.length
                        .as_deref()
                        .or(r.live.then_some("Live"))
                        .filter(|_| thin),
                    r.views.as_deref(),
                    r.published.as_deref(),
                ],
                " · ",
            ),
            12.5,
            false,
            pal().mute,
        );
        let hit = text_button(mtm, "", self.target(), sel!(openWatchTarget:));
        hit.setTransparent(true);
        hit.setIdentifier(Some(&NSString::from_str(&r.id)));
        hit.setAccessibilityLabel(Some(&NSString::from_str(&join(
            [
                Some(r.title.as_str()),
                Some(r.channel.as_str()),
                r.length.as_deref(),
            ],
            ", ",
        ))));
        for c in [&*thumb as &NSView, &title, &channel, &meta, &hit] {
            row.addSubview(c);
        }
        row
    }

    /// Leaving the video page for another screen: the page is out of sight at once and taken
    /// apart in the next turn of the run loop, so the new screen's first frame does not wait
    /// for the player and the corner video.
    pub(crate) fn close_watch_soon(&self) {
        if self.ivars().watch.borrow().is_none() {
            return self.close_watch();
        }
        self.views().watch_scroll.setHidden(true);
        let epoch = WATCH_EPOCH.get();
        crate::next_turn(move |d| {
            if WATCH_EPOCH.get() == epoch {
                d.close_watch();
            }
        });
    }

    /// Also clears any other page shown in the same scroll view (Help).
    pub(crate) fn close_watch(&self) {
        WATCH_EPOCH.set(WATCH_EPOCH.get() + 1);
        COMMENT_H.with_borrow_mut(|m| m.clear());
        UP_NEXT_GEN.set(UP_NEXT_GEN.get() + 1);
        let (title, channel) = self
            .ivars()
            .watch
            .borrow()
            .as_ref()
            .map(|w| (w.page.title.clone(), w.page.channel.clone()))
            .unzip();
        let kept = crate::timed("minimize", || {
            title.zip(channel).is_some_and(|(t, c)| {
                crate::playback::minimize(self.mtm(), &self.views().root, &t, &c)
            })
        });
        if !kept {
            crate::timed("playback stop", crate::playback::stop);
        }
        crate::timed("side clear", crate::watchside::clear);
        COLUMN.set(false);
        if let Some(o) = SCROLL_OBS.with_borrow_mut(Option::take) {
            // SAFETY: observer token from addObserverForName.
            unsafe { NSNotificationCenter::defaultCenter().removeObserver(o.as_ref()) };
        }
        crate::timed("drop watch", || self.ivars().watch.borrow_mut().take());
        self.ivars().history.borrow_mut().take();
        let v = self.views();
        // The page's views are taken apart after the animation, not in its first frame.
        let old = v.watch_scroll.documentView();
        v.watch_scroll.setDocumentView(None);
        v.watch_scroll.setHidden(true);
        if let Some(old) = old {
            let block =
                block2::RcBlock::new(move |_t: std::ptr::NonNull<objc2_foundation::NSTimer>| {
                    let _ = &old;
                });
            // SAFETY: the block only holds the view until it fires.
            unsafe {
                objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                    0.4, false, &block,
                );
            }
        }
    }

    /// Position the page for the current width: two columns from 980 pt, else Up next
    /// goes under the description.
    pub(crate) fn layout_watch(&self) {
        if crate::watchside::is_docked() && !COLUMN.get() {
            self.undock_player();
        }
        let guard = self.ivars().watch.borrow();
        let Some(w) = guard.as_ref() else { return };
        let v = self.views();
        let ws = &v.watch_scroll;
        let f = ws.frame();
        // From the window, not from the page's own width: a resize has just reset that.
        let full_w = v.root.bounds().size.width - f.origin.x;
        let two = full_w >= TWO_COLUMNS_FROM && !WIDE.get();
        COLUMN.set(two);
        let width = if two {
            full_w - SIDE_W - COLUMN_GAP
        } else {
            full_w
        };
        if (f.size.width - width).abs() > 0.5 {
            ws.setFrame(rect(f.origin.x, f.origin.y, width, f.size.height));
        }
        let view_h = f.size.height;
        let main_w = width - 2.0 * PAD - if two { COLUMN_GAP - PAD } else { 0.0 };
        let x = PAD;
        let mut y = 20.0;
        let (vw, ph) = picture_size(main_w, view_h, crate::playback::shape());
        let strip = crate::playback::STRIP_H;
        w.player.setFrame(rect(x, y, vw, ph + strip));
        if let Some(p) = &w.poster {
            p.setFrame(rect(0.0, 0.0, vw, ph));
            if let Some(dot) = p.subviews().firstObject() {
                dot.setFrame(rect(vw / 2.0 - 6.0, ph / 2.0 - 6.0, 12.0, 12.0));
            }
        }
        if !crate::watchside::is_docked()
            // The poster is under the player, so the player is the last one.
            && let Some(host) = w.player.subviews().lastObject()
        {
            host.setFrame(rect(0.0, 0.0, vw, ph + strip));
        }
        y += ph + strip + 10.0;
        let h = if w.loading && w.page.title.is_empty() {
            28.0
        } else {
            text_height(&w.title, vw)
        };
        w.title.setFrame(rect(x, y, vw, h));
        let title_y = y;
        y += h + 12.0;
        let row_y = y;

        w.avatar.setFrame(rect(x, y, 44.0, 44.0));
        let cw = w.channel.attributedTitle().size().width.ceil() + 4.0;
        w.channel.setFrame(rect(x + 56.0, y + 3.0, cw, 20.0));
        w.subscribers
            .setFrame(rect(x + 52.0, y + 22.0, cw.max(120.0), 16.0));
        let mut bx = x + 56.0 + cw.max(120.0) + 16.0;
        let btn_w: Vec<f64> = w
            .pills
            .iter()
            .map(|p| p.attributedTitle().size().width.ceil() + 32.0)
            .collect();
        let total = 112.0 + btn_w.iter().map(|b| b + 8.0).sum::<f64>();
        let mut by = y;
        if bx + total > x + vw {
            bx = x;
            by = y + 52.0;
            y += 44.0;
        }
        w.subscribe.setFrame(rect(bx, by, 112.0, 44.0));
        bx += 120.0;
        for (p, pw) in w.pills.iter().zip(&btn_w) {
            p.setFrame(rect(bx, by, *pw, 44.0));
            bx += pw + 8.0;
        }
        y += 60.0;

        w.desc_meta.setFrame(rect(x, y, vw, 20.0));
        y += 24.0;
        // A fixed two lines, so the placeholder and the real text take the same room.
        crate::richtext::set_lines(&w.desc, 0);
        let full = crate::richtext::height(&w.desc, vw);
        let needs = !w.loading && full > 41.0;
        let dh = if w.desc_open && needs {
            full
        } else {
            crate::richtext::set_lines(&w.desc, 2);
            40.0
        };
        w.desc.setFrame(rect(x, y, vw, dh));
        w.desc_toggle.setHidden(!needs);
        w.desc_toggle
            .setFrame(rect(x + vw - 112.0, y - 28.0, 112.0, 28.0));
        let (meta_y, desc_y) = (y - 24.0, y);
        y += dh + 20.0;

        if two {
            crate::watchside::attach(&v.root);
            // The column sits to the right of the page, in the window's coordinates.
            crate::watchside::layout(rect(f.origin.x + width, f.origin.y, SIDE_W, f.size.height));
        }

        if !two {
            // Narrow window: Up next sits right under the description, above the comments.
            crate::watchside::attach(&w.doc);
            let side_h = NARROW_SIDE_H;
            crate::watchside::layout(rect(x, y, vw, side_h));
            y += side_h + 24.0;
        }

        let sorting = w.sort_tokens.iter().any(Option::is_some);
        let head_w = if sorting { vw - 160.0 } else { vw };
        w.comments_head.setFrame(rect(x, y, head_w.max(80.0), 26.0));
        for (i, b) in w.sort_btns.iter().enumerate() {
            b.setHidden(!sorting);
            let (bw, off) = if i == 0 { (56.0, 150.0) } else { (84.0, 90.0) };
            b.setFrame(rect(x + vw - off, y - 1.0, bw, 28.0));
        }
        y += 40.0;
        let open = |parent: &str| w.replies.get(parent).is_some_and(|r| r.open);
        for (c, slot) in w.comments.iter().zip(&w.slots) {
            let shown = match slot {
                Slot::Comment(_) => true,
                Slot::Reply(p) | Slot::MoreReplies(p) => open(p),
            };
            c.setHidden(!shown);
            if !shown {
                continue;
            }
            let indent = if matches!(slot, Slot::Comment(_)) {
                0.0
            } else {
                REPLY_INDENT
            };
            let h = match slot {
                Slot::MoreReplies(_) => {
                    if let Some(b) = c.subviews().firstObject() {
                        b.setFrame(rect(0.0, 0.0, 170.0, 32.0));
                    }
                    32.0
                }
                _ => layout_comment(c, vw - indent),
            };
            c.setFrame(rect(x + indent, y, vw - indent, h));
            y += h + if indent > 0.0 { 12.0 } else { 16.0 };
        }
        if !w.more.isHidden() {
            w.more.setFrame(rect(x, y, 200.0, 36.0));
            y += 52.0;
        }
        w.doc.setFrame(rect(0.0, 0.0, width, y + 40.0));
        if let Some(k) = &w.skel {
            k.outer.setFrame(w.doc.bounds());
            if let Some(inner) = k.outer.subviews().firstObject() {
                inner.setFrame(w.doc.bounds());
            }
            k.title.setFrame(rect(x, title_y, vw * 0.6, 22.0));
            k.channel.setFrame(rect(x + 56.0, row_y + 6.0, 140.0, 14.0));
            k.subs.setFrame(rect(x + 56.0, row_y + 27.0, 90.0, 10.0));
            let _ = meta_y;
            k.desc[0].setFrame(rect(x, desc_y + 2.0, vw, 12.0));
            k.desc[1].setFrame(rect(x, desc_y + 22.0, vw * 0.6, 12.0));
            let cy = w.comments_head.frame().origin.y + 40.0;
            for (i, c) in k.comments.iter().enumerate() {
                let top = cy + i as f64 * 84.0;
                c[0].setFrame(rect(x, top, 32.0, 32.0));
                c[1].setFrame(rect(x + 44.0, top + 2.0, vw * 0.25, 10.0));
                c[2].setFrame(rect(x + 44.0, top + 22.0, vw * 0.85, 12.0));
                c[3].setFrame(rect(x + 44.0, top + 42.0, vw * 0.55, 12.0));
            }
            if w.doc.frame().size.height < cy + 3.0 * 84.0 + 40.0 {
                w.doc
                    .setFrame(rect(0.0, 0.0, width, cy + 3.0 * 84.0 + 40.0));
            }
        }
    }

    /// Ask for a page of comments; `sort` is set when it replaces the list with another order.
    fn fetch_comments(&self, token: String, sort: Option<usize>) {
        let epoch = {
            let mut g = self.ivars().watch.borrow_mut();
            let Some(w) = g.as_mut() else { return };
            w.fetching = true;
            w.epoch
        };
        let generation = self.ivars().generation.get();
        crate::runtime().spawn(async move {
            let r = crate::data::comments(&token).await;
            crate::on_main(move |d| d.on_comments(generation, epoch, sort, r));
        });
    }

    fn on_comments(
        &self,
        generation: u64,
        epoch: u64,
        sort: Option<usize>,
        r: Result<CommentPage, YtError>,
    ) {
        if generation != self.ivars().generation.get() {
            return;
        }
        let page = match r {
            Ok(p) => p,
            Err(e) => {
                eprintln!("mica: comments: {}", crate::data::err_kind(&e));
                let first = {
                    let mut g = self.ivars().watch.borrow_mut();
                    let Some(w) = g.as_mut().filter(|w| w.epoch == epoch) else {
                        return;
                    };
                    w.fetching = false;
                    w.comments_failed = w.comments.is_empty() && sort.is_none();
                    if sort.is_some() {
                        w.switching = None;
                        style_sort(&w.sort_btns, w.sort);
                    } else if !w.comments.is_empty() {
                        // The button is the way to try again.
                        w.more.setHidden(false);
                    }
                    w.comments.is_empty()
                };
                if first {
                    self.set_comments_head("Couldn't load comments.");
                } else if sort.is_some() {
                    self.announce_watch("Couldn't load that order");
                }
                self.layout_watch();
                return;
            }
        };
        let mut comments = page.comments;
        comments.truncate(COMMENTS_PAGE);
        {
            let mut g = self.ivars().watch.borrow_mut();
            let Some(w) = g.as_mut().filter(|w| w.epoch == epoch) else {
                return;
            };
            w.comments_failed = false;
            if let Some(count) = &page.count {
                w.comments_head.setStringValue(&NSString::from_str(count));
            }
            if w.sort_tokens.iter().all(Option::is_none) {
                w.sort_tokens = [page.sort_top.clone(), page.sort_newest.clone()];
            }
            if let Some(i) = sort {
                // The old list stays on screen until this one is here, then is swapped out.
                for r in w.comments.drain(..) {
                    r.removeFromSuperview();
                }
                w.slots.clear();
                w.replies.clear();
                w.sort = i;
                w.switching = None;
                style_sort(&w.sort_btns, i);
                w.more.setHidden(true);
            }
        }
        self.add_comment_rows(generation, epoch, comments, page.continuation);
    }

    fn add_up_next_rows(&self, epoch: u64, mut rest: Vec<VideoItem>) {
        if epoch != UP_NEXT_GEN.get() {
            return;
        }
        let later = rest.split_off(rest.len().min(UP_NEXT_CHUNK));
        let rows = rest.iter().map(|r| self.up_next_row(r)).collect();
        crate::watchside::append_rows(rows);
        if !later.is_empty() {
            crate::on_main(move |d| d.add_up_next_rows(epoch, later));
        }
    }

    /// A few rows per turn of the main loop, so no turn runs past a frame; the token
    /// follows the last ones.
    fn add_comment_rows(
        &self,
        generation: u64,
        epoch: u64,
        mut rest: Vec<Comment>,
        token: Option<String>,
    ) {
        if generation != self.ivars().generation.get() {
            return;
        }
        let later = rest.split_off(rest.len().min(COMMENT_CHUNK));
        let rows: Vec<_> = rest.iter().map(|c| self.comment_row(c)).collect();
        {
            let mut guard = self.ivars().watch.borrow_mut();
            let Some(w) = guard.as_mut().filter(|w| w.epoch == epoch) else {
                return;
            };
            for (c, r) in rest.iter().zip(&rows) {
                w.doc.addSubview(r);
                w.slots.push(Slot::Comment(c.id.clone()));
                if c.replies_token.is_some() {
                    w.replies.insert(
                        c.id.clone(),
                        Replies {
                            count: c.reply_count.clone().unwrap_or_default(),
                            token: c.replies_token.clone(),
                            ..Default::default()
                        },
                    );
                }
            }
            w.comments.extend(rows);
            if later.is_empty() {
                w.more.setEnabled(true);
                w.comments_token = token.clone();
                w.fetching = false;
            }
        }
        crate::timed("comments layout", || self.layout_watch());
        if later.is_empty() {
            self.maybe_load_more();
        } else {
            crate::on_main(move |d| d.add_comment_rows(generation, epoch, later, token));
        }
    }

    /// The next comments load when the page has been scrolled to near its end.
    pub(crate) fn maybe_load_more(&self) {
        let go = {
            let g = self.ivars().watch.borrow();
            let Some(w) = g.as_ref() else { return };
            if w.fetching || w.loading || w.comments_token.is_none() || !w.more.isHidden() {
                return;
            }
            let clip = self.views().watch_scroll.contentView().bounds();
            clip.origin.y + clip.size.height > w.doc.frame().size.height - MORE_AHEAD
        };
        if go {
            self.load_more_comments();
        }
    }

    /// The page's next comments (the button shows only after a failure).
    pub(crate) fn load_more_comments(&self) {
        let token = {
            let guard = self.ivars().watch.borrow();
            let Some(w) = guard.as_ref() else { return };
            w.more.setHidden(true);
            if w.fetching {
                return;
            }
            w.comments_token.clone()
        };
        if let Some(t) = token {
            self.fetch_comments(t, None);
        }
    }

    /// The network is back: comments that did not load are asked for again.
    pub(crate) fn retry_comments(&self) {
        let (token, more) = {
            let g = self.ivars().watch.borrow();
            let Some(w) = g.as_ref().filter(|w| !w.fetching) else {
                return;
            };
            (
                w.comments_failed
                    .then(|| w.page.comments_token.clone())
                    .flatten(),
                !w.more.isHidden(),
            )
        };
        if let Some(t) = token {
            self.fetch_comments(t, None);
        } else if more {
            self.load_more_comments();
        }
    }

    /// Top or Newest: only the list is replaced, when the new one has arrived.
    pub(crate) fn sort_comments(&self, button: &NSButton) {
        let i = usize::from(
            button
                .identifier()
                .is_some_and(|i| i.to_string() == "Newest"),
        );
        let token = {
            let mut g = self.ivars().watch.borrow_mut();
            let Some(w) = g.as_mut() else { return };
            if i == w.sort {
                // Back to the shown order while the other one was loading.
                if w.switching.take().is_some() {
                    w.epoch += 1;
                    w.fetching = false;
                    style_sort(&w.sort_btns, i);
                }
                return;
            }
            if w.switching == Some(i) {
                return;
            }
            let Some(t) = w.sort_tokens[i].clone() else {
                return;
            };
            w.epoch += 1;
            w.switching = Some(i);
            style_sort(&w.sort_btns, i);
            t
        };
        self.fetch_comments(token, Some(i));
    }

    /// The reply count under a comment: open its replies, hide them again, or load more.
    pub(crate) fn toggle_replies(&self, button: &NSButton) {
        let Some(id) = button.identifier().map(|i| i.to_string()) else {
            return;
        };
        let load = {
            let mut g = self.ivars().watch.borrow_mut();
            let Some(w) = g.as_mut() else { return };
            let Some(r) = w.replies.get_mut(&id) else {
                return;
            };
            if r.busy {
                return;
            }
            if r.loaded {
                r.open = !r.open;
                set_link(button, &replies_title(&r.count, r.open));
                None
            } else {
                let Some(t) = r.token.clone() else { return };
                r.busy = true;
                set_link(button, "Loading replies…");
                Some((t, w.epoch))
            }
        };
        match load {
            Some((t, epoch)) => self.fetch_replies(id, t, epoch),
            None => self.layout_watch(),
        }
    }

    /// "Show more replies" under the last reply of a comment.
    pub(crate) fn more_replies(&self, button: &NSButton) {
        let Some(id) = button.identifier().map(|i| i.to_string()) else {
            return;
        };
        let load = {
            let mut g = self.ivars().watch.borrow_mut();
            let Some(w) = g.as_mut() else { return };
            let epoch = w.epoch;
            let Some(r) = w.replies.get_mut(&id).filter(|r| !r.busy) else {
                return;
            };
            let Some(t) = r.token.clone() else { return };
            r.busy = true;
            set_link(button, "Loading…");
            (t, epoch)
        };
        self.fetch_replies(id, load.0, load.1);
    }

    fn fetch_replies(&self, id: String, token: String, epoch: u64) {
        let generation = self.ivars().generation.get();
        crate::runtime().spawn(async move {
            let r = crate::data::comments(&token).await;
            crate::on_main(move |d| d.on_replies(generation, epoch, id, r));
        });
    }

    fn on_replies(&self, generation: u64, epoch: u64, id: String, r: Result<CommentPage, YtError>) {
        if generation != self.ivars().generation.get() {
            return;
        }
        let page = match r {
            Ok(p) => p,
            Err(e) => {
                eprintln!("mica: replies: {}", crate::data::err_kind(&e));
                let mut g = self.ivars().watch.borrow_mut();
                let Some(w) = g.as_mut().filter(|w| w.epoch == epoch) else {
                    return;
                };
                if let Some(r) = w.replies.get_mut(&id) {
                    r.busy = false;
                }
                // The same buttons now say how to try again.
                for (row, slot) in w.comments.iter().zip(&w.slots) {
                    let mine = match slot {
                        Slot::Comment(c) => *c == id && !w.replies[&id].loaded,
                        Slot::MoreReplies(p) => *p == id,
                        Slot::Reply(_) => false,
                    };
                    if mine && let Some(b) = reply_button(row, slot) {
                        set_link(&b, "Couldn't load. Try again");
                    }
                }
                return;
            }
        };
        let mut replies = page.comments;
        replies.retain(|c| c.id != id);
        replies.truncate(REPLIES_PAGE);
        let rows: Vec<_> = replies.iter().map(|c| self.comment_row(c)).collect();
        let more_row = page
            .continuation
            .as_ref()
            .map(|_| self.more_replies_row(&id));
        {
            let mut g = self.ivars().watch.borrow_mut();
            let Some(w) = g.as_mut().filter(|w| w.epoch == epoch) else {
                return;
            };
            let Some(parent) = w
                .slots
                .iter()
                .position(|s| matches!(s, Slot::Comment(c) if *c == id))
            else {
                return;
            };
            if let Some(m) = w
                .slots
                .iter()
                .position(|s| matches!(s, Slot::MoreReplies(p) if *p == id))
            {
                w.slots.remove(m);
                w.comments.remove(m).removeFromSuperview();
            }
            let mut at = parent + 1;
            while matches!(w.slots.get(at), Some(Slot::Reply(p)) if *p == id) {
                at += 1;
            }
            let mut put = |w: &mut WatchViews, row: Retained<FlipView>, slot: Slot| {
                w.doc.addSubview(&row);
                w.comments.insert(at, row);
                w.slots.insert(at, slot);
                at += 1;
            };
            for row in rows {
                put(w, row, Slot::Reply(id.clone()));
            }
            if let Some(m) = more_row {
                put(w, m, Slot::MoreReplies(id.clone()));
            }
            let title = {
                let r = w.replies.entry(id.clone()).or_default();
                r.token = page.continuation;
                r.loaded = true;
                r.open = true;
                r.busy = false;
                replies_title(&r.count, true)
            };
            if let Some(b) = reply_button(&w.comments[parent], &w.slots[parent]) {
                set_link(&b, &title);
            }
        }
        self.layout_watch();
    }

    fn more_replies_row(&self, parent: &str) -> Retained<FlipView> {
        let row = flip(self.mtm(), None, 0.0);
        let b = pill_button(
            self.mtm(),
            "Show more replies",
            self.target(),
            sel!(moreReplies:),
            false,
        );
        b.setIdentifier(Some(&NSString::from_str(parent)));
        row.addSubview(&b);
        row
    }

    fn announce_watch(&self, text: &str) {
        if let Some(w) = self.ivars().watch.borrow().as_ref() {
            announce(&w.doc, text);
        }
    }

    fn set_comments_head(&self, text: &str) {
        if let Some(w) = self.ivars().watch.borrow().as_ref() {
            w.comments_head.setStringValue(&NSString::from_str(text));
        }
    }

    fn comment_row(&self, c: &Comment) -> Retained<FlipView> {
        let mtm = self.mtm();
        let row = flip(mtm, None, 0.0);
        let avatar = flip(mtm, Some(avatar_hue(&c.author)), 16.0);
        if let Some(url) = &c.avatar {
            self.image_into(&avatar, url, url, 96);
        }
        let head = label(
            mtm,
            &join([Some(c.author.as_str()), Some(c.published.as_str())], " · "),
            13.0,
            true,
            pal().ink,
        );
        let text = crate::richtext::view(mtm, &c.text, 14.0, pal().ink, 6);
        let opens_replies = c.replies_token.is_some();
        let likes = label(
            mtm,
            &join(
                [
                    c.likes
                        .as_deref()
                        .map(|l| format!("{l} {}", if l == "1" { "like" } else { "likes" }))
                        .as_deref(),
                    c.reply_count.as_deref().filter(|_| !opens_replies),
                ],
                " · ",
            ),
            12.5,
            false,
            pal().mute,
        );
        let more = pill_button(mtm, "Read more", self.target(), sel!(readMore:), false);
        more.setHidden(true);
        for v in [&*avatar as &NSView, &head, &text, &likes, &more] {
            row.addSubview(v);
        }
        if opens_replies {
            let b = text_button(mtm, "", self.target(), sel!(openReplies:));
            b.setIdentifier(Some(&NSString::from_str(&c.id)));
            b.setAlignment(NSTextAlignment::Left);
            set_link(
                &b,
                &replies_title(c.reply_count.as_deref().unwrap_or(""), false),
            );
            row.addSubview(&b);
        }
        row.setAccessibilityElement(true);
        row.setAccessibilityLabel(Some(&NSString::from_str(&format!(
            "{}: {}",
            c.author, c.text
        ))));
        row
    }

    /// Watch later's button says "Saved" while the page's video is in it.
    pub(crate) fn sync_save_pill(&self, video: &str) {
        {
            let g = self.ivars().watch.borrow();
            let Some(w) = g.as_ref().filter(|w| w.page.id == video) else {
                return;
            };
            let saved = crate::playlists::is_saved(video);
            if let Some(b) = w.pills.first() {
                let t = if saved { "Saved" } else { "Watch later" };
                b.setAttributedTitle(&attributed(t, 14.0, true, pal().ink));
                b.setAccessibilityLabel(Some(&NSString::from_str(if saved {
                    "Saved to Watch later. Press to remove"
                } else {
                    "Save to Watch later"
                })));
            }
        }
        self.layout_watch();
    }

    /// Download pill reflects whether this video is queued, downloading, or saved offline.
    pub(crate) fn sync_download_pill(&self, video: &str) {
        crate::spotlight::changed();
        {
            let g = self.ivars().watch.borrow();
            let Some(w) = g.as_ref().filter(|w| w.page.id == video) else {
                return;
            };
            let Some(b) = w.pills.get(2) else {
                return;
            };
            use mica_core::downloads::DownloadState;
            let st = crate::downloads::status(video);
            let (title, tip): (String, &'static str) = match st {
                Some((DownloadState::Done, _, _, Some(p))) if p.exists() => {
                    ("Downloaded".into(), "Downloaded. Click to reveal in Finder")
                }
                Some((
                    DownloadState::Queued | DownloadState::Fetching | DownloadState::Joining,
                    done,
                    total,
                    _,
                )) => {
                    let t = if total > 0 {
                        let pct = (done.saturating_mul(100) / total).clamp(0, 100);
                        format!("Downloading {pct}%")
                    } else {
                        "Downloading…".into()
                    };
                    (t, "Downloading offline copy")
                }
                _ => ("Download".into(), "Save video offline"),
            };
            b.setAttributedTitle(&attributed(&title, 14.0, true, pal().ink));
            b.setToolTip(Some(&NSString::from_str(tip)));
            b.setAccessibilityLabel(Some(&NSString::from_str(tip)));
        }
        self.layout_watch();
    }

    pub(crate) fn watch_video_row(&self) -> Option<mica_store::VideoRow> {
        self.ivars()
            .watch
            .borrow()
            .as_ref()
            .map(|w| crate::ui::video_row(&w.page))
    }

    pub(crate) fn copy_watch_link(&self) {
        let guard = self.ivars().watch.borrow();
        let Some(w) = guard.as_ref() else { return };
        let link = format!("https://www.youtube.com/watch?v={}", w.page.id);
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        // SAFETY: framework constants, only read.
        pb.setString_forType(&NSString::from_str(&link), unsafe {
            NSPasteboardTypeString
        });
        announce(&w.doc, "Link copied");
        if let Some(b) = w.pills.last() {
            b.setAttributedTitle(&attributed("Link copied", 14.0, true, pal().ink));
        }
    }
}

pub(crate) fn layout_up_next_row(row: &NSView, w: f64) -> f64 {
    let subs = row.subviews();
    if subs.len() == 1 {
        subs.objectAtIndex(0)
            .setFrame(rect(0.0, 0.0, w, crate::lockpage::INLINE_H));
        return crate::lockpage::INLINE_H;
    }
    let (mut tw, mut th) = UP_NEXT_THUMB;
    let thin = crate::ui::thin();
    if thin {
        tw = -8.0;
    }
    let tx = tw + 8.0;
    let text_w = (w - tx).max(80.0);
    if thin {
        // Text only: as tall as the title and the two lines under it.
        let title = subs
            .iter()
            .nth(1)
            .map_or(0.0, |t| text_height(&t, text_w).min(38.0));
        th = title + 4.0 + 34.0;
    }
    let mut y = 0.0;
    for (i, v) in subs.iter().enumerate() {
        match i {
            0 => v.setFrame(rect(0.0, 0.0, tw.max(0.0), th)),
            1 => {
                let h = text_height(&v, text_w).min(38.0);
                v.setFrame(rect(tx, 0.0, text_w, h));
                y = h + 4.0;
            }
            2 => v.setFrame(rect(tx, y, text_w, 17.0)),
            3 => v.setFrame(rect(tx, y + 17.0, text_w, 17.0)),
            _ => v.setFrame(rect(0.0, 0.0, w, th)),
        }
    }
    th
}

/// A comment row held with the width, open state, font scale and height it was laid out at.
type Measured = (Retained<NSView>, f64, bool, f64, f64);

thread_local! {
    /// Heights of laid-out comments by row (the row is held so its address is not reused):
    /// each pass of `layout_watch` measures only rows that are new or changed.
    static COMMENT_H: std::cell::RefCell<std::collections::HashMap<usize, Measured>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

fn layout_comment(row: &NSView, w: f64) -> f64 {
    let open = row.identifier().is_some_and(|i| i.to_string() == "open");
    let key = std::ptr::from_ref(row) as usize;
    if let Some(h) = COMMENT_H.with_borrow(|m| {
        m.get(&key)
            .filter(|(_, cw, co, _, sc)| {
                (*cw - w).abs() < 0.01 && *co == open && (*sc - crate::fonts::scale()).abs() < 1e-6
            })
            .map(|e| e.3)
    }) {
        return h;
    }
    let h = layout_comment_now(row, w);
    COMMENT_H.with_borrow_mut(|m| {
        m.insert(
            key,
            (
                objc2::Message::retain(row),
                w,
                open,
                h,
                crate::fonts::scale(),
            ),
        )
    });
    h
}

fn layout_comment_now(row: &NSView, w: f64) -> f64 {
    let subs = row.subviews();
    if subs.len() == 1 {
        subs.objectAtIndex(0)
            .setFrame(rect(0.0, 0.0, w, crate::lockpage::INLINE_H));
        return crate::lockpage::INLINE_H;
    }
    let tx = 44.0;
    let tw = w - tx;
    let mut y = 0.0;
    let mut cut = false;
    for (i, v) in subs.iter().enumerate() {
        match i {
            0 => v.setFrame(rect(0.0, 0.0, 32.0, 32.0)),
            1 => {
                v.setFrame(rect(tx, 0.0, tw, 18.0));
                y = 22.0;
            }
            2 => {
                let open = row.identifier().is_some_and(|i| i.to_string() == "open");
                let tv = v.downcast_ref::<NSTextView>();
                if let Some(tv) = tv {
                    crate::richtext::set_lines(tv, 0);
                }
                let full = text_height(&v, tw);
                let mut h = full;
                if !open && let Some(tv) = tv {
                    crate::richtext::set_lines(tv, 6);
                    h = text_height(&v, tw);
                    cut = full > h + 1.0;
                }
                v.setFrame(rect(tx, y, tw, h));
                y += h + 4.0;
            }
            4 => {
                v.setHidden(!cut);
                if cut {
                    v.setFrame(rect(tx, y, 96.0, 28.0));
                    y += 32.0;
                }
            }
            5 => {
                v.setFrame(rect(tx, y, 220.0, 26.0));
                y += 28.0;
            }
            _ => {
                v.setFrame(rect(tx, y, tw, 17.0));
                y += 17.0;
            }
        }
    }
    y.max(32.0)
}

/// "12 replies", or "Hide replies" while they are open.
fn replies_title(count: &str, open: bool) -> String {
    match (open, count) {
        (true, _) => "Hide replies".into(),
        (false, "1") => "1 reply".into(),
        (false, "") => "Replies".into(),
        (false, n) => format!("{n} replies"),
    }
}

fn set_link(b: &NSButton, text: &str) {
    b.setAttributedTitle(&attributed(text, 13.0, true, pal().ink));
}

/// The button that opens the replies of a comment, or loads more of them.
fn reply_button(row: &NSView, slot: &Slot) -> Option<Retained<NSButton>> {
    let v = match slot {
        Slot::Comment(_) => row.subviews().iter().nth(5),
        Slot::MoreReplies(_) => row.subviews().firstObject(),
        Slot::Reply(_) => None,
    }?;
    v.downcast::<NSButton>().ok()
}

/// Top and Newest: the shown order is filled, the other one plain.
fn style_sort(btns: &[Retained<NSButton>; 2], on: usize) {
    for (i, b) in btns.iter().enumerate() {
        let sel = i == on;
        b.setAttributedTitle(&attributed(
            ["Top", "Newest"][i],
            14.0,
            true,
            if sel { pal().bg } else { pal().ink },
        ));
        if let Some(l) = b.layer() {
            l.setBackgroundColor(Some(
                &color(if sel { pal().ink } else { pal().soft }).CGColor(),
            ));
        }
    }
}

/// Seconds as "1:02:15" or "3:40".
pub(crate) fn clock(s: u64) -> String {
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Minimal `WatchPage` built from stored SQLite metadata when offline for a downloaded video.
pub(crate) fn offline_watch_page(id: &str, seed: Option<&WatchPage>) -> WatchPage {
    let stored = crate::state::read_now(|s| {
        s.list_downloads_with_videos().map(|rows| {
            rows.into_iter()
                .find(|(dl, _)| dl.video_id == id)
                .and_then(|(_, v)| v)
        })
    })
    .flatten();
    offline_watch_page_from(id, stored, seed)
}

fn offline_watch_page_from(
    id: &str,
    stored: Option<mica_store::VideoRow>,
    seed: Option<&WatchPage>,
) -> WatchPage {
    let mut page = seed.cloned().unwrap_or_else(|| WatchPage {
        id: id.to_owned(),
        ..WatchPage::default()
    });
    page.id = id.to_owned();
    if let Some(v) = stored {
        if page.title.is_empty() && !v.title.is_empty() {
            page.title = v.title;
        }
        if page.channel.is_empty()
            && let Some(ch) = v.channel_title
        {
            page.channel = ch;
        }
        if page.channel_id.is_none() {
            page.channel_id = v.channel_id;
        }
        page.views = v.views;
    } else if page.views.as_deref().is_some_and(|v| {
        v.starts_with("Downloaded")
            || v.starts_with("Queued")
            || v.starts_with("Downloading")
            || v == "Paused"
            || v == "Failed"
            || v == "File missing"
    }) {
        page.views = None;
    }
    if page.title.is_empty() {
        page.title = id.to_owned();
    }
    if page.description.is_empty() {
        page.description = "Playing downloaded copy offline.".to_owned();
    }
    page
}

#[cfg(test)]
mod tests {
    #[test]
    fn picture_leaves_room_for_the_title_and_comments() {
        // 1440 x 900: the page is about 856 wide and 900 high.
        let (w, h) = super::picture_size(856.0, 900.0, 16.0 / 9.0);
        assert!(
            h <= 900.0 - 400.0 && (w / h - 16.0 / 9.0).abs() < 0.02,
            "{w} {h}"
        );
        // A narrow window keeps 16:9 and never exceeds its column.
        let (w, h) = super::picture_size(400.0, 900.0, 16.0 / 9.0);
        assert_eq!((w, h), (400.0, 225.0));
    }

    #[test]
    fn reply_counts_read_naturally() {
        assert_eq!(super::replies_title("12", false), "12 replies");
        assert_eq!(super::replies_title("1", false), "1 reply");
        assert_eq!(super::replies_title("12", true), "Hide replies");
        assert_eq!(super::replies_title("", false), "Replies");
    }

    #[test]
    fn clock_formats_like_youtube() {
        assert_eq!(super::clock(0), "0:00");
        assert_eq!(super::clock(220), "3:40");
        assert_eq!(super::clock(3735), "1:02:15");
    }

    #[test]
    fn offline_watch_page_uses_stored_row_then_id_fallback() {
        let row = mica_store::VideoRow {
            id: "dQw4w9WgXcQ".into(),
            title: "Offline Title".into(),
            channel_id: Some("UCuAXFkgsw1L7xaCfnd5JJOw".into()),
            channel_title: Some("Channel".into()),
            views: Some("1M views".into()),
            ..Default::default()
        };
        let seed_with_badge = super::WatchPage {
            id: "dQw4w9WgXcQ".into(),
            views: Some("Downloaded · 1080p · 42 MB".into()),
            ..Default::default()
        };
        let p = super::offline_watch_page_from("dQw4w9WgXcQ", Some(row), Some(&seed_with_badge));
        assert_eq!(p.id, "dQw4w9WgXcQ");
        assert_eq!(p.title, "Offline Title");
        assert_eq!(p.channel, "Channel");
        assert_eq!(p.channel_id.as_deref(), Some("UCuAXFkgsw1L7xaCfnd5JJOw"));
        assert_eq!(p.views.as_deref(), Some("1M views"));

        let stripped = super::offline_watch_page_from("dQw4w9WgXcQ", None, Some(&seed_with_badge));
        assert_eq!(stripped.views, None);

        let fallback = super::offline_watch_page_from("dQw4w9WgXcQ", None, None);
        assert_eq!(fallback.title, "dQw4w9WgXcQ");
        assert!(!fallback.description.is_empty());
    }
}
