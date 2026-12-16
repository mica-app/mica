//! Small view builders and helpers shared by the screens.

use super::*;

pub(crate) fn join<'a>(parts: impl IntoIterator<Item = Option<&'a str>>, sep: &str) -> String {
    parts
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(sep)
}

/// A muted placeholder colour per channel until avatars load.
pub(crate) fn avatar_hue(channel: &str) -> u32 {
    let h = channel
        .bytes()
        .fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize));
    AVATARS[h % AVATARS.len()]
}

/// Post a VoiceOver announcement (plan §4 "Announcements").
pub(crate) fn announce(view: &NSView, text: &str) {
    let info = NSDictionary::<NSString, AnyObject>::from_slices(
        // SAFETY: framework constants, only read.
        &[unsafe { NSAccessibilityAnnouncementKey }],
        &[NSString::from_str(text).as_ref()],
    );
    // SAFETY: a live view, the documented notification and a userInfo with NSString keys.
    unsafe {
        NSAccessibilityPostNotificationWithUserInfo(
            view,
            NSAccessibilityAnnouncementRequestedNotification,
            Some(&info),
        )
    };
}

/// Height a wrapping label needs at width `w`.
pub(crate) fn text_height(label: &NSView, w: f64) -> f64 {
    if let Some(tv) = label.downcast_ref::<NSTextView>() {
        return crate::richtext::height(tv, w);
    }
    label
        .downcast_ref::<NSTextField>()
        .and_then(|t| t.cell())
        .map_or(19.0, |c| {
            c.cellSizeForBounds(rect(0.0, 0.0, w, 100_000.0)).height
        })
}

/// Any view as a plain `NSView`, for lists of mixed controls.
pub(crate) fn retained_view(v: &impl AsRef<NSView>) -> Retained<NSView> {
    objc2::Message::retain(v.as_ref())
}

pub(crate) fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

pub(crate) fn icon_host(mtm: MainThreadMarker) -> Retained<NSView> {
    // SAFETY: `init` on a freshly allocated object of this class.
    let v: Retained<IconView> = unsafe { msg_send![IconView::alloc(mtm), init] };
    Retained::into_super(v)
}

pub(crate) fn flip(mtm: MainThreadMarker, bg: Option<u32>, radius: f64) -> Retained<FlipView> {
    // SAFETY: `init` on a freshly allocated object of this class.
    let v: Retained<FlipView> = unsafe { msg_send![FlipView::alloc(mtm), init] };
    if bg.is_some() || radius > 0.0 {
        v.setWantsLayer(true);
        if let Some(l) = v.layer() {
            if let Some(bg) = bg {
                l.setBackgroundColor(Some(&color(bg).CGColor()));
            }
            l.setCornerRadius(radius);
            l.setMasksToBounds(radius > 0.0);
        }
    }
    v
}

pub(crate) fn label(
    mtm: MainThreadMarker,
    text: &str,
    size: f64,
    strong: bool,
    ink: u32,
) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    l.setFont(Some(&font(size, strong)));
    l.setTextColor(Some(&color(ink)));
    l.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    l
}

/// A label that wraps onto as many lines as it needs (or `max_lines`, 0 = no limit).
pub(crate) fn wrapping(
    mtm: MainThreadMarker,
    text: &str,
    size: f64,
    strong: bool,
    ink: u32,
    max_lines: isize,
) -> Retained<NSTextField> {
    let l = label(mtm, text, size, strong, ink);
    l.setUsesSingleLineMode(false);
    l.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    l.setMaximumNumberOfLines(max_lines);
    if let Some(c) = l.cell() {
        c.setTruncatesLastVisibleLine(max_lines > 0);
        c.setWraps(true);
    }
    l
}

pub(crate) fn attributed(
    text: &str,
    size: f64,
    strong: bool,
    ink: u32,
) -> Retained<NSAttributedString> {
    let f = font(size, strong);
    let c = color(ink);
    // SAFETY: framework constants, only read.
    let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let vals: [&AnyObject; 2] = [f.as_ref(), c.as_ref()];
    let attrs = NSDictionary::from_slices(&keys, &vals);
    // SAFETY: framework constants, only read.
    unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(text),
            Some(&attrs),
        )
    }
}

pub(crate) fn text_button(
    mtm: MainThreadMarker,
    title: &str,
    target: Option<&AnyObject>,
    action: Sel,
) -> Retained<NSButton> {
    // SAFETY: target is the app delegate, which outlives every button.
    let b = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str(title),
            target,
            Some(action),
            mtm,
        )
    };
    b.setBordered(false);
    b
}

/// A rounded pill button: `primary` is `ink` on `bg` (Subscribe), else `soft`.
pub(crate) fn pill_button(
    mtm: MainThreadMarker,
    title: &str,
    target: Option<&AnyObject>,
    action: Sel,
    primary: bool,
) -> Retained<NSButton> {
    let b = text_button(mtm, title, target, action);
    let (fg, bg) = if primary {
        (pal().bg, pal().ink)
    } else {
        (pal().ink, pal().soft)
    };
    b.setAttributedTitle(&attributed(title, 14.0, true, fg));
    b.setWantsLayer(true);
    if let Some(l) = b.layer() {
        l.setCornerRadius(18.0);
        l.setBackgroundColor(Some(&color(bg).CGColor()));
    }
    b
}

/// Opacity of a control for a feature that arrives later; text stays at 4.5:1
/// (tested in theme.rs).
pub(crate) const DIM_ALPHA: f64 = 0.65;

/// A control for a feature that arrives later: dimmed, and its tooltip and VoiceOver
/// help say when (spec "Controls for features that arrive later").
/// Pressing it shows that line as a toast, so it never silently does nothing.
pub(crate) fn dim(b: &NSButton, when: &str) {
    b.setAlphaValue(DIM_ALPHA);
    b.setToolTip(Some(&NSString::from_str(when)));
    b.setAccessibilityHelp(Some(&NSString::from_str(when)));
    // SAFETY: the selector exists on the delegate (`laterNote:`).
    unsafe { b.setAction(Some(sel!(laterNote:))) };
}

/// Duration badge: fixed colours, it sits on video (DESIGN.md §2).
pub(crate) fn badge(mtm: MainThreadMarker) -> Retained<NSTextField> {
    let badge = label(mtm, "", 12.0, true, BADGE_INK);
    badge.setAlignment(NSTextAlignment::Center);
    badge.setDrawsBackground(true);
    badge.setBackgroundColor(Some(&color_a(BADGE_BG.0, BADGE_BG.1)));
    badge.setWantsLayer(true);
    if let Some(l) = badge.layer() {
        l.setCornerRadius(5.0);
        l.setMasksToBounds(true);
    }
    badge
}
