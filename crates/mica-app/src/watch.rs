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
pub(crate) fn picture_size(width: f64, view_h: f64) -> (f64, f64) {
    let cap = (view_h * 0.52).max(view_h - 420.0).max(240.0);
    let h = (width * 9.0 / 16.0).min(cap).round();
    ((h * 16.0 / 9.0).round().min(width), h)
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
    desc: Retained<NSTextField>,
    comments_head: Retained<NSTextField>,
    comments: Vec<Retained<FlipView>>,
    more: Retained<NSButton>,
    comments_token: Option<String>,
    page: WatchPage,
}

impl Delegate {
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

    pub(crate) fn open_watch(&self, page: WatchPage) {
        let mtm = self.mtm();
        let t = self.target();
        let v = self.views();
        let doc = flip(mtm, (!crate::background::active()).then(|| pal().bg), 0.0);

        let player = flip(mtm, None, 0.0);
        player.setAccessibilityElement(true);
        player.setAccessibilityLabel(Some(&NSString::from_str(&page.title)));
        let next = page.related.first().map(|r| r.id.clone());
        let host = crate::timed("player start", || {
            crate::playback::adopt(&page.id)
                .unwrap_or_else(|| crate::playback::start(mtm, &page.id, next))
        });
        player.addSubview(&host);
        crate::system::set_meta(&page.id, &page.title, &page.channel);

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
            None => crate::ui::dim(&subscribe, "This channel can't be subscribed to from here"),
        }

        let save = pill_button(mtm, "Watch later", t, sel!(saveWatchLater:), false);
        let share = pill_button(mtm, "Copy link", t, sel!(copyLink:), false);
        share.setToolTip(Some(&NSString::from_str("Copy the video's link")));
        let pills = vec![save, share];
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
        let desc = wrapping(mtm, &page.description, 14.0, false, pal().mute, 2);
        desc.setSelectable(true);

        let comments_head = label(mtm, "Comments", 20.0, true, pal().ink);
        let more = pill_button(mtm, "Show more comments", t, sel!(moreComments:), false);
        more.setHidden(true);

        let rows: Vec<_> = crate::timed("up next rows", || {
            page.related.iter().map(|r| self.up_next_row(r)).collect()
        });
        let chapters: Vec<_> = page
            .chapters
            .iter()
            .map(|c| (c.start, c.title.clone()))
            .collect();
        crate::playback::set_chapters(chapters.clone());
        crate::timed("watchside build", || {
            crate::watchside::build(mtm, rows, &chapters)
        });

        for c in [
            &*player as &NSView,
            &title,
            &avatar,
            &channel,
            &subscribers,
            &subscribe,
            &desc_meta,
            &desc,
            &comments_head,
            &more,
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
            comments_head,
            comments: Vec::new(),
            more,
            comments_token: None,
            page,
        });
        crate::timed("layout watch", || self.layout_watch());
        if let Some(token) = token {
            self.fetch_comments(token);
        } else {
            self.set_comments_head("Comments are turned off or unavailable.");
        }
    }

    /// Watch the page's scroll position: the player docks to the column when the picture
    /// has scrolled out of view.
    fn watch_scroll_observer(&self) {
        let clip = self.views().watch_scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        let block =
            block2::RcBlock::new(|_n: std::ptr::NonNull<objc2_foundation::NSNotification>| {
                crate::guard(|| crate::with_app(|d| d.check_dock()));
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
                w.player.subviews().firstObject()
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

    /// A click on the docked player: back up to the full-size video.
    pub(crate) fn scroll_watch_top(&self) {
        let ws = self.views().watch_scroll.clone();
        ws.contentView().scrollToPoint(NSPoint::new(0.0, 0.0));
        ws.reflectScrolledClipView(&ws.contentView());
        self.undock_player();
    }

    /// Show other videos in Up next, in place.
    pub(crate) fn refresh_up_next(&self) {
        let Some(id) = self
            .ivars()
            .watch
            .borrow()
            .as_ref()
            .map(|w| w.page.id.clone())
        else {
            return;
        };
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
        match r {
            Ok(items) if !items.is_empty() => {
                let rows = items.iter().map(|r| self.up_next_row(r)).collect();
                crate::watchside::set_rows(rows);
                self.layout_watch();
            }
            Ok(_) => {}
            Err(e) => eprintln!("mica: up next: {}", crate::data::err_kind(&e)),
        }
    }

    pub(crate) fn up_next_row(&self, r: &VideoItem) -> Retained<FlipView> {
        let mtm = self.mtm();
        let row = flip(mtm, None, 0.0);
        let (tw, th) = UP_NEXT_THUMB;
        let thumb = flip(mtm, Some(pal().soft), 8.0);
        thumb.setFrame(rect(0.0, 0.0, tw, th));
        if let Some(l) = thumb.layer() {
            // SAFETY: framework constants, only read.
            l.setContentsGravity(unsafe { objc2_quartz_core::kCAGravityResizeAspectFill });
        }
        if let Some(len) = r.length.as_deref().or(r.live.then_some("Live")) {
            let b = badge(mtm);
            b.setStringValue(&NSString::from_str(len));
            b.sizeToFit();
            let bw = b.frame().size.width + 10.0;
            b.setFrame(rect(tw - 4.0 - bw, th - 4.0 - 20.0, bw, 20.0));
            thumb.addSubview(&b);
        }
        let px = tw * self.backing_scale();
        let urls = crate::images::card_sources(&r.id, false, px, None);
        if !urls.is_empty() {
            self.image_into_any(&thumb, &r.id, urls, px.ceil() as i32);
        }
        let title = wrapping(mtm, &r.title, 14.0, true, pal().ink, 2);
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let channel = label(mtm, &r.channel, 12.5, false, pal().mute);
        let meta = label(
            mtm,
            &join([r.views.as_deref(), r.published.as_deref()], " · "),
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

    /// Also clears any other page shown in the same scroll view (Help).
    pub(crate) fn close_watch(&self) {
        let (title, channel) = self
            .ivars()
            .watch
            .borrow()
            .as_ref()
            .map(|w| (w.page.title.clone(), w.page.channel.clone()))
            .unzip();
        let kept = title.zip(channel).is_some_and(|(t, c)| {
            crate::playback::minimize(self.mtm(), &self.views().root, &t, &c)
        });
        if !kept {
            crate::playback::stop();
        }
        crate::watchside::clear();
        COLUMN.set(false);
        if let Some(o) = SCROLL_OBS.with_borrow_mut(Option::take) {
            // SAFETY: observer token from addObserverForName.
            unsafe { NSNotificationCenter::defaultCenter().removeObserver(o.as_ref()) };
        }
        self.ivars().watch.borrow_mut().take();
        self.ivars().history.borrow_mut().take();
        let v = self.views();
        v.watch_scroll.setDocumentView(None);
        v.watch_scroll.setHidden(true);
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
        let full_w = f.size.width
            + if COLUMN.get() {
                SIDE_W + COLUMN_GAP
            } else {
                0.0
            };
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
        let (vw, ph) = picture_size(main_w, view_h);
        let strip = crate::playback::STRIP_H;
        w.player.setFrame(rect(x, y, vw, ph + strip));
        if !crate::watchside::is_docked()
            && let Some(host) = w.player.subviews().firstObject()
        {
            host.setFrame(rect(0.0, 0.0, vw, ph + strip));
        }
        y += ph + strip + 10.0;
        let h = text_height(&w.title, vw);
        w.title.setFrame(rect(x, y, vw, h));
        y += h + 12.0;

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
        let dh = text_height(&w.desc, vw).min(40.0);
        w.desc.setFrame(rect(x, y, vw, dh));
        y += dh + 20.0;

        if two {
            crate::watchside::attach(&v.root);
            // The column sits to the right of the page, in the window's coordinates.
            crate::watchside::layout(rect(f.origin.x + width, f.origin.y, SIDE_W, f.size.height));
        }

        w.comments_head.setFrame(rect(x, y, vw, 26.0));
        y += 40.0;
        for c in &w.comments {
            let h = layout_comment(c, vw);
            c.setFrame(rect(x, y, vw, h));
            y += h + 16.0;
        }
        if !w.more.isHidden() {
            w.more.setFrame(rect(x, y, 200.0, 36.0));
            y += 52.0;
        }
        if !two {
            // Narrow window: Up next follows the comments.
            crate::watchside::attach(&w.doc);
            let side_h = 560.0;
            crate::watchside::layout(rect(x, y, vw, side_h));
            y += side_h + 24.0;
        }
        w.doc.setFrame(rect(0.0, 0.0, width, y + 40.0));
    }

    fn fetch_comments(&self, token: String) {
        let generation = self.ivars().generation.get();
        crate::runtime().spawn(async move {
            let r = crate::data::comments(&token).await;
            crate::on_main(move |d| d.on_comments(generation, r));
        });
    }

    fn on_comments(&self, generation: u64, r: Result<CommentPage, YtError>) {
        if generation != self.ivars().generation.get() {
            return;
        }
        let page = match r {
            Ok(p) => p,
            Err(e) => {
                eprintln!("mica: comments: {}", crate::data::err_kind(&e));
                self.set_comments_head("Couldn't load comments.");
                return;
            }
        };
        // At most 50 rows per page: text fields are not reused, so layout cost grows with
        // every row (security review).
        let mut comments = page.comments;
        comments.truncate(50);
        if let Some(count) = &page.count
            && let Some(w) = self.ivars().watch.borrow().as_ref()
        {
            w.comments_head.setStringValue(&NSString::from_str(count));
        }
        self.add_comment_rows(generation, comments, page.continuation);
    }

    /// Five rows per turn of the main loop, so no turn runs past a frame; the token and
    /// the "more" button follow the last ones.
    fn add_comment_rows(&self, generation: u64, mut rest: Vec<Comment>, token: Option<String>) {
        if generation != self.ivars().generation.get() {
            return;
        }
        let later = rest.split_off(rest.len().min(5));
        let rows: Vec<_> = rest.iter().map(|c| self.comment_row(c)).collect();
        {
            let mut guard = self.ivars().watch.borrow_mut();
            let Some(w) = guard.as_mut() else { return };
            for r in &rows {
                w.doc.addSubview(r);
            }
            w.comments.extend(rows);
            if later.is_empty() {
                w.more.setHidden(token.is_none());
                w.more.setEnabled(true);
                w.comments_token = token.clone();
            }
        }
        crate::timed("comments layout", || self.layout_watch());
        if !later.is_empty() {
            crate::on_main(move |d| d.add_comment_rows(generation, later, token));
        }
    }

    pub(crate) fn load_more_comments(&self) {
        let token = {
            let guard = self.ivars().watch.borrow();
            let Some(w) = guard.as_ref() else { return };
            w.more.setEnabled(false);
            w.comments_token.clone()
        };
        if let Some(t) = token {
            self.fetch_comments(t);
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
        let text = wrapping(mtm, &c.text, 14.0, false, pal().ink, 12);
        text.setSelectable(true);
        let likes = label(
            mtm,
            &join(
                [
                    c.likes.as_deref().map(|l| format!("{l} likes")).as_deref(),
                    c.reply_count.as_deref(),
                ],
                " · ",
            ),
            12.5,
            false,
            pal().mute,
        );
        for v in [&*avatar as &NSView, &head, &text, &likes] {
            row.addSubview(v);
        }
        row.setAccessibilityElement(true);
        row.setAccessibilityLabel(Some(&NSString::from_str(&format!(
            "{}: {}",
            c.author, c.text
        ))));
        row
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
    let (tw, th) = UP_NEXT_THUMB;
    let tx = tw + 8.0;
    let text_w = (w - tx).max(80.0);
    let mut y = 0.0;
    for (i, v) in subs.iter().enumerate() {
        match i {
            0 => v.setFrame(rect(0.0, 0.0, tw, th)),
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

fn layout_comment(row: &NSView, w: f64) -> f64 {
    let subs = row.subviews();
    let tx = 44.0;
    let tw = w - tx;
    let mut y = 0.0;
    for (i, v) in subs.iter().enumerate() {
        match i {
            0 => v.setFrame(rect(0.0, 0.0, 32.0, 32.0)),
            1 => {
                v.setFrame(rect(tx, 0.0, tw, 18.0));
                y = 22.0;
            }
            2 => {
                let h = text_height(&v, tw);
                v.setFrame(rect(tx, y, tw, h));
                y += h + 4.0;
            }
            _ => {
                v.setFrame(rect(tx, y, tw, 17.0));
                y += 17.0;
            }
        }
    }
    y.max(32.0)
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

#[cfg(test)]
mod tests {
    #[test]
    fn picture_leaves_room_for_the_title_and_comments() {
        // 1440 x 900: the page is about 856 wide and 900 high.
        let (w, h) = super::picture_size(856.0, 900.0);
        assert!(
            h <= 900.0 - 400.0 && (w / h - 16.0 / 9.0).abs() < 0.02,
            "{w} {h}"
        );
        // A narrow window keeps 16:9 and never exceeds its column.
        let (w, h) = super::picture_size(400.0, 900.0);
        assert_eq!((w, h), (400.0, 225.0));
    }

    #[test]
    fn clock_formats_like_youtube() {
        assert_eq!(super::clock(0), "0:00");
        assert_eq!(super::clock(220), "3:40");
        assert_eq!(super::clock(3735), "1:02:15");
    }
}
