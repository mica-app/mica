//! The watch page without playback (docs/ui-build-1.md): the thumbnail where the player
//! goes with one line saying when playback arrives, then title, channel row, action
//! pills, description with chapters, comments, and Up next.

use mica_yt::YtError;
use mica_yt::feed::{Comment, CommentPage, VideoItem, WatchPage};
use objc2::rc::Retained;
use objc2::{AnyThread, DefinedClass, MainThreadOnly, sel};
use objc2_app_kit::*;
use objc2_foundation::{NSMutableAttributedString, NSRange, NSString};

use crate::theme::*;
use crate::ui::{
    Delegate, FlipView, announce, attributed, avatar_hue, badge, dim, flip, join, label,
    pill_button, rect, text_button, text_height, wrapping,
};

const UP_NEXT_W: f64 = 400.0;
const UP_NEXT_THUMB: (f64, f64) = (168.0, 94.0);
const TWO_COLUMNS_FROM: f64 = 980.0;

pub(crate) struct WatchViews {
    doc: Retained<FlipView>,
    player: Retained<FlipView>,
    title: Retained<NSTextField>,
    avatar: Retained<FlipView>,
    channel: Retained<NSButton>,
    subscribers: Retained<NSTextField>,
    subscribe: Retained<NSButton>,
    pills: Vec<Retained<NSButton>>,
    desc_box: Retained<FlipView>,
    desc_meta: Retained<NSTextField>,
    desc: Retained<NSTextField>,
    chapters: Vec<Retained<NSTextField>>,
    comments_head: Retained<NSTextField>,
    comments: Vec<Retained<FlipView>>,
    more: Retained<NSButton>,
    comments_token: Option<String>,
    up_next_head: Retained<NSTextField>,
    up_next: Vec<Retained<FlipView>>,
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
        let doc = flip(mtm, Some(pal().bg), 0.0);

        let player = flip(mtm, Some(0x0B0E10), CARD_RADIUS);
        if let Some(l) = player.layer() {
            // SAFETY: framework constants, only read.
            l.setContentsGravity(unsafe { objc2_quartz_core::kCAGravityResizeAspectFill });
        }
        player.setAccessibilityElement(true);
        player.setAccessibilityLabel(Some(&NSString::from_str(&page.title)));
        let next = page.related.first().map(|r| r.id.clone());
        player.addSubview(&crate::playback::start(mtm, &page.id, next));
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
        let avatar = flip(mtm, Some(avatar_hue(&page.channel)), 20.0);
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
            None => dim(&subscribe, "This channel can't be subscribed to from here"),
        }

        let mut pills = Vec::new();
        if let Some(likes) = &page.likes {
            let b = pill_button(mtm, &format!("{likes} likes"), t, sel!(laterNote:), false);
            dim(&b, "Likes are shown only; rating arrives in a later build");
            pills.push(b);
        }
        for (title, when) in [
            ("Download", "Downloads arrive in a later build"),
            ("Audio only", "Audio only arrives in a later build"),
            ("Transcript", "Transcripts arrive in a later build"),
        ] {
            let b = pill_button(mtm, title, t, sel!(laterNote:), false);
            dim(&b, when);
            pills.push(b);
        }
        let save = pill_button(mtm, "Save to Watch later", t, sel!(saveWatchLater:), false);
        pills.insert(usize::from(page.likes.is_some()), save);
        let share = pill_button(mtm, "Copy link", t, sel!(copyLink:), false);
        share.setToolTip(Some(&NSString::from_str("Copy the video's link")));
        pills.push(share);

        let desc_box = flip(mtm, Some(pal().soft), 12.0);
        let desc_meta = label(
            mtm,
            &join([page.views.as_deref(), page.published.as_deref()], " · "),
            14.0,
            true,
            pal().ink,
        );
        let desc = wrapping(mtm, &page.description, 14.0, false, pal().ink, 60);
        desc.setSelectable(true);
        let chapters: Vec<_> = page
            .chapters
            .iter()
            .map(|c| {
                let l = label(mtm, "", 14.0, false, pal().ink);
                let stamp = clock(c.start);
                let s = attributed(&format!("{stamp}  {}", c.title), 14.0, false, pal().ink);
                let m = NSMutableAttributedString::initWithAttributedString(
                    NSMutableAttributedString::alloc(),
                    &s,
                );
                // Chapter timestamps in the accent (DESIGN.md §2).
                let acc = color(pal().acc);
                // SAFETY: the range is the timestamp, which starts the string.
                unsafe {
                    m.addAttribute_value_range(
                        NSForegroundColorAttributeName,
                        &acc,
                        NSRange::new(0, stamp.encode_utf16().count()),
                    );
                }
                l.setAttributedStringValue(&m);
                l
            })
            .collect();
        for c in [&*desc_meta as &NSView, &desc] {
            desc_box.addSubview(c);
        }
        for c in &chapters {
            desc_box.addSubview(c);
        }

        let comments_head = label(mtm, "Comments", 20.0, true, pal().ink);
        let more = pill_button(mtm, "Show more comments", t, sel!(moreComments:), false);
        more.setHidden(true);

        let up_next_head = label(mtm, "Up next", 20.0, true, pal().ink);
        let up_next: Vec<_> = page.related.iter().map(|r| self.up_next_row(r)).collect();

        for c in [
            &*player as &NSView,
            &title,
            &avatar,
            &channel,
            &subscribers,
            &subscribe,
            &desc_box,
            &comments_head,
            &more,
            &up_next_head,
        ] {
            doc.addSubview(c);
        }
        for p in &pills {
            doc.addSubview(p);
        }
        for r in &up_next {
            doc.addSubview(r);
        }
        v.watch_scroll.setDocumentView(Some(&doc));
        v.watch_scroll.setHidden(false);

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
            desc_box,
            desc_meta,
            desc,
            chapters,
            comments_head,
            comments: Vec::new(),
            more,
            comments_token: None,
            up_next_head,
            up_next,
            page,
        });
        self.layout_watch();
        if let Some(token) = token {
            self.fetch_comments(token);
        } else {
            self.set_comments_head("Comments are turned off or unavailable.");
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
        crate::playback::stop();
        self.ivars().watch.borrow_mut().take();
        self.ivars().history.borrow_mut().take();
        let v = self.views();
        v.watch_scroll.setDocumentView(None);
        v.watch_scroll.setHidden(true);
    }

    /// Position the page for the current width: two columns from 980 pt, else Up next
    /// goes under the description (the prototype's breakpoint).
    pub(crate) fn layout_watch(&self) {
        let guard = self.ivars().watch.borrow();
        let Some(w) = guard.as_ref() else { return };
        let width = self.views().watch_scroll.contentSize().width;
        let two = width >= TWO_COLUMNS_FROM;
        let main_w = if two {
            width - 2.0 * PAD - UP_NEXT_W - 24.0
        } else {
            width - 2.0 * PAD
        };
        let x = PAD;
        let mut y = 20.0;
        let ph = (main_w * 9.0 / 16.0).round();
        w.player.setFrame(rect(x, y, main_w, ph));
        if let Some(host) = w.player.subviews().firstObject() {
            host.setFrame(rect(0.0, 0.0, main_w, ph));
        }
        y += ph + 12.0;
        let h = text_height(&w.title, main_w);
        w.title.setFrame(rect(x, y, main_w, h));
        y += h + 12.0;
        w.avatar.setFrame(rect(x, y, 40.0, 40.0));
        let cw = w.channel.attributedTitle().size().width.ceil() + 4.0;
        w.channel.setFrame(rect(x + 52.0, y + 1.0, cw, 20.0));
        w.subscribers
            .setFrame(rect(x + 52.0, y + 22.0, 200.0, 16.0));
        w.subscribe
            .setFrame(rect(x + 52.0 + cw.max(200.0) + 12.0, y + 2.0, 112.0, 36.0));
        y += 52.0;
        let mut px = x;
        for p in &w.pills {
            let pw = p.attributedTitle().size().width.ceil() + 32.0;
            if px + pw > x + main_w {
                px = x;
                y += 44.0;
            }
            p.setFrame(rect(px, y, pw, 36.0));
            px += pw + 8.0;
        }
        y += 52.0;

        // Description box.
        let inner = main_w - 24.0;
        let mut by = 12.0;
        w.desc_meta.setFrame(rect(12.0, by, inner, 20.0));
        by += 26.0;
        let dh = text_height(&w.desc, inner);
        w.desc.setFrame(rect(12.0, by, inner, dh));
        by += dh + 8.0;
        for c in &w.chapters {
            c.setFrame(rect(12.0, by, inner, 20.0));
            by += 22.0;
        }
        w.desc_box.setFrame(rect(x, y, main_w, by + 12.0));
        y += by + 12.0 + 24.0;

        let place_up_next = |y: &mut f64, ux: f64, uw: f64| {
            w.up_next_head.setFrame(rect(ux, *y, uw, 26.0));
            *y += 36.0;
            for r in &w.up_next {
                let h = layout_up_next_row(r, uw);
                r.setFrame(rect(ux, *y, uw, h));
                *y += h + 12.0;
            }
        };
        let mut side_y = 20.0;
        if two {
            place_up_next(&mut side_y, x + main_w + 24.0, UP_NEXT_W);
        } else {
            place_up_next(&mut y, x, main_w);
            y += 12.0;
        }

        w.comments_head.setFrame(rect(x, y, main_w, 26.0));
        y += 40.0;
        for c in &w.comments {
            let h = layout_comment(c, main_w);
            c.setFrame(rect(x, y, main_w, h));
            y += h + 16.0;
        }
        if !w.more.isHidden() {
            w.more.setFrame(rect(x, y, 200.0, 36.0));
            y += 52.0;
        }
        let height = (y + 40.0).max(side_y + 40.0);
        w.doc.setFrame(rect(0.0, 0.0, width, height));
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
        let rows: Vec<_> = page
            .comments
            .iter()
            .take(50)
            .map(|c| self.comment_row(c))
            .collect();
        {
            let mut guard = self.ivars().watch.borrow_mut();
            let Some(w) = guard.as_mut() else { return };
            if let Some(count) = &page.count {
                w.comments_head.setStringValue(&NSString::from_str(count));
            }
            for r in &rows {
                w.doc.addSubview(r);
            }
            w.comments.extend(rows);
            w.comments_token = page.continuation.clone();
            w.more.setHidden(w.comments_token.is_none());
            w.more.setEnabled(true);
        }
        self.layout_watch();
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
fn clock(s: u64) -> String {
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
    fn clock_formats_like_youtube() {
        assert_eq!(super::clock(0), "0:00");
        assert_eq!(super::clock(220), "3:40");
        assert_eq!(super::clock(3735), "1:02:15");
    }
}
