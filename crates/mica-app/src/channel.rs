//! The channel header above the channel's Videos grid (plan §4 `ChannelVC`).
//! Subviews by index: 0 avatar, 1 name, 2 meta line, 3 description, 4 Subscribe.

use mica_yt::feed::ChannelPage;
use objc2::MainThreadOnly;
use objc2::sel;
use objc2_app_kit::*;

use crate::theme::*;
use crate::ui::{Delegate, avatar_hue, dim, flip, join, label, pill_button, rect};

pub fn clear_head(head: &NSView) {
    for v in head.subviews().iter() {
        v.removeFromSuperview();
    }
}

pub fn fill_head(d: &Delegate, page: &ChannelPage) {
    let mtm = d.mtm();
    let head = &d.views().head;
    clear_head(head);
    // Channel avatars and banners are served from yt3.ggpht.com, which the host
    // allowlist does not include yet (open bug): an initial on a muted circle instead.
    let avatar = flip(mtm, Some(avatar_hue(&page.title)), 40.0);
    let initial = page
        .title
        .chars()
        .next()
        .map(String::from)
        .unwrap_or_default();
    let letter = label(mtm, &initial, 32.0, true, INK);
    letter.setAlignment(NSTextAlignment::Center);
    letter.setFrame(rect(0.0, 20.0, 80.0, 40.0));
    avatar.addSubview(&letter);
    let name = label(mtm, &page.title, 34.0, true, INK);
    let meta = label(
        mtm,
        &join(
            [
                page.handle.as_deref(),
                page.subscribers.as_deref(),
                page.video_count.as_deref(),
            ],
            " · ",
        ),
        13.0,
        false,
        MUTE,
    );
    let desc = label(
        mtm,
        page.description.lines().next().unwrap_or(""),
        13.0,
        false,
        MUTE,
    );
    let subscribe = pill_button(mtm, "Subscribe", d.target(), sel!(retry:), true);
    dim(&subscribe, "Subscriptions arrive later in this build");
    for v in [&*avatar as &NSView, &name, &meta, &desc, &subscribe] {
        head.addSubview(v);
    }
    head.setAccessibilityLabel(Some(&objc2_foundation::NSString::from_str(&page.title)));
}

pub fn layout_head(head: &NSView, width: f64) {
    let subs = head.subviews();
    let x = PAD + 80.0 + 24.0;
    let w = (width - x - PAD).max(100.0);
    for (i, v) in subs.iter().enumerate() {
        v.setFrame(match i {
            0 => rect(PAD, 24.0, 80.0, 80.0),
            1 => rect(x, 18.0, w, 42.0),
            2 => rect(x, 64.0, w, 18.0),
            3 => rect(x, 86.0, w, 18.0),
            _ => rect(x, 108.0, 112.0, 32.0),
        });
    }
}
