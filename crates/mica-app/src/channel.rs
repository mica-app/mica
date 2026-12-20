//! The channel header above the channel's Videos grid (plan §4 `ChannelVC`).
//! Subviews by index: 0 banner, 1 avatar, 2 name, 3 meta line, 4 description,
//! 5 Subscribe.

use mica_yt::feed::ChannelPage;
use objc2::MainThreadOnly;
use objc2::sel;
use objc2_app_kit::*;
use objc2_foundation::NSString;

use crate::theme::*;
use objc2::DefinedClass;

use crate::ui::{Delegate, avatar_hue, flip, join, label, pill_button, rect};

const BASE_H: f64 = 148.0;
/// YouTube channel banners are about 6.2 : 1.
const BANNER_RATIO: f64 = 6.2;

pub fn clear_head(head: &NSView) {
    for v in head.subviews().iter() {
        v.removeFromSuperview();
    }
}

/// The header's shapes, in the real header's order and places, until the page arrives.
pub fn show_loading(d: &Delegate) {
    let mtm = d.mtm();
    let head = &d.views().head;
    clear_head(head);
    for r in [16.0, 40.0, 6.0, 4.0, 4.0, 16.0] {
        let v = crate::ui::skeleton::shape(mtm, r);
        if let Some(l) = v.layer()
            && !crate::startup::reduce_motion()
        {
            crate::ui::skeleton::pulse(&l);
        }
        head.addSubview(&v);
    }
}

pub fn fill_head(d: &Delegate, page: &ChannelPage) {
    let mtm = d.mtm();
    let head = &d.views().head;
    clear_head(head);
    let banner = flip(mtm, Some(pal().soft), 16.0);
    banner.setHidden(page.banner.is_none());
    if let Some(url) = &page.banner {
        d.image_into(&banner, &format!("banner/{url}"), url, 2400);
    }
    let avatar = flip(mtm, Some(avatar_hue(&page.title)), 40.0);
    match &page.avatar {
        Some(url) => d.image_into(&avatar, url, url, 160),
        None => {
            let initial = page
                .title
                .chars()
                .next()
                .map(String::from)
                .unwrap_or_default();
            let letter = label(mtm, &initial, 32.0, true, pal().ink);
            letter.setAlignment(NSTextAlignment::Center);
            letter.setFrame(rect(0.0, 20.0, 80.0, 40.0));
            avatar.addSubview(&letter);
        }
    }
    let name = label(mtm, &page.title, 34.0, true, pal().ink);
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
        pal().mute,
    );
    let desc = label(
        mtm,
        page.description.lines().next().unwrap_or(""),
        13.0,
        false,
        pal().mute,
    );
    let subscribe = pill_button(mtm, "Subscribe", d.target(), sel!(toggleSubscribe:), true);
    *d.ivars().channel_row.borrow_mut() = Some(mica_store::ChannelRow {
        id: page.id.clone(),
        title: page.title.clone(),
        handle: page.handle.clone(),
        avatar_url: page.avatar.clone(),
    });
    let bell = pill_button(mtm, "Notify me", d.target(), sel!(toggleBell:), false);
    bell.setIdentifier(Some(&NSString::from_str(&format!("bell:{}", page.id))));
    bell.setHidden(true);
    crate::ui::style_bell(&bell, crate::notify::is_belled(&page.id));
    crate::ui::sync_subscribe(&subscribe, page.id.clone());
    for v in [
        &*banner as &NSView,
        &avatar,
        &name,
        &meta,
        &desc,
        &subscribe,
        &bell,
    ] {
        head.addSubview(v);
    }
    head.setAccessibilityLabel(Some(&NSString::from_str(&page.title)));
}

fn banner_h(head: &NSView, width: f64) -> f64 {
    let shown = head.subviews().firstObject().is_some_and(|b| !b.isHidden());
    if shown {
        ((width - 2.0 * PAD) / BANNER_RATIO).round()
    } else {
        0.0
    }
}

pub fn head_height(head: &NSView, width: f64) -> f64 {
    let b = banner_h(head, width);
    BASE_H + if b > 0.0 { b + 24.0 } else { 0.0 }
}

pub fn layout_head(head: &NSView, width: f64) {
    let b = banner_h(head, width);
    let top = if b > 0.0 { b + 24.0 } else { 0.0 };
    let x = PAD + 80.0 + 24.0;
    let w = (width - x - PAD).max(100.0);
    for (i, v) in head.subviews().iter().enumerate() {
        v.setFrame(match i {
            0 => rect(PAD, 12.0, width - 2.0 * PAD, b),
            1 => rect(PAD, top + 24.0, 80.0, 80.0),
            2 => rect(x, top + 18.0, w, 42.0),
            3 => rect(x, top + 64.0, w, 18.0),
            4 => rect(x, top + 86.0, w, 18.0),
            5 => rect(x, top + 108.0, 112.0, 32.0),
            _ => rect(x + 124.0, top + 108.0, 140.0, 32.0),
        });
    }
}
