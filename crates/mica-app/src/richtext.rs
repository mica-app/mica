//! Selectable text with clickable links and timestamps (descriptions and comments). The
//! text is untrusted: what a click does is decided in `links::resolve`.

use std::cell::OnceCell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::links::{self, Target};
use crate::theme::*;
use crate::ui::{Route, attributed};

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaLinkDelegate"]
    struct LinkDelegate;

    unsafe impl NSObjectProtocol for LinkDelegate {}
    unsafe impl NSTextDelegate for LinkDelegate {}

    unsafe impl NSTextViewDelegate for LinkDelegate {
        #[unsafe(method(textView:clickedOnLink:atIndex:))]
        fn clicked(&self, _tv: &NSTextView, link: &AnyObject, _i: NSUInteger) -> Bool {
            let raw = if let Some(s) = link.downcast_ref::<NSString>() {
                s.to_string()
            } else if let Some(u) = link.downcast_ref::<NSURL>() {
                u.absoluteString()
                    .map(|s| s.to_string())
                    .unwrap_or_default()
            } else {
                return Bool::YES;
            };
            crate::guard(|| open(&raw));
            Bool::YES
        }
    }
);

thread_local!(static DELEGATE: OnceCell<Retained<LinkDelegate>> = const { OnceCell::new() });

const SEEK: &str = "mica-seek:";

fn open(raw: &str) {
    let target = match raw.strip_prefix(SEEK) {
        Some(n) => n.parse().ok().map(Target::Seek),
        None => links::resolve(raw),
    };
    match target {
        Some(Target::Seek(s)) => crate::playback::seek_to(s as f64),
        Some(Target::Video(id)) => crate::with_app(|d| d.navigate(Route::Watch(id))),
        Some(Target::Web(url)) => {
            if let Some(u) = NSURL::URLWithString(&NSString::from_str(&url)) {
                NSWorkspace::sharedWorkspace().openURL(&u);
            }
        }
        None => {}
    }
}

fn styled(text: &str, size: f64, ink: u32) -> Retained<NSMutableAttributedString> {
    let m = NSMutableAttributedString::initWithAttributedString(
        NSMutableAttributedString::alloc(),
        &attributed(text, size, false, ink),
    );
    for (a, b, t) in links::spans(text) {
        let start = text[..a].encode_utf16().count();
        let len = text[a..b].encode_utf16().count();
        let value = match t {
            Target::Seek(s) => format!("{SEEK}{s}"),
            Target::Video(id) => format!("https://www.youtube.com/watch?v={id}"),
            Target::Web(u) => u,
        };
        // SAFETY: the range lies inside the string just measured.
        unsafe {
            m.addAttribute_value_range(
                NSLinkAttributeName,
                &NSString::from_str(&value),
                NSRange::new(start, len),
            );
            m.addAttribute_value_range(
                NSForegroundColorAttributeName,
                &color(pal().acc),
                NSRange::new(start, len),
            );
            m.addAttribute_value_range(
                NSUnderlineStyleAttributeName,
                &NSNumber::new_isize(1),
                NSRange::new(start, len),
            );
        }
    }
    m
}

/// A read-only text view; `max_lines` 0 shows everything.
pub(crate) fn view(
    mtm: MainThreadMarker,
    text: &str,
    size: f64,
    ink: u32,
    max_lines: usize,
) -> Retained<NSTextView> {
    // SAFETY: `init` on a freshly allocated text view.
    let tv: Retained<NSTextView> =
        unsafe { msg_send![NSTextView::alloc(mtm), initWithFrame: NSRect::ZERO] };
    tv.setEditable(false);
    tv.setSelectable(true);
    tv.setDrawsBackground(false);
    tv.setTextContainerInset(NSSize::new(0.0, 0.0));
    DELEGATE.with(|d| {
        let del = d.get_or_init(|| {
            // SAFETY: `init` on a freshly allocated object.
            unsafe { msg_send![LinkDelegate::alloc(mtm), init] }
        });
        tv.setDelegate(Some(ProtocolObject::from_ref(&**del)));
    });
    if let Some(c) = unsafe { tv.textContainer() } {
        c.setLineFragmentPadding(0.0);
    }
    set_text(&tv, text, size, ink);
    set_lines(&tv, max_lines);
    tv
}

pub(crate) fn set_text(tv: &NSTextView, text: &str, size: f64, ink: u32) {
    if let Some(ts) = unsafe { tv.textStorage() } {
        ts.setAttributedString(&styled(text, size, ink));
    }
    // Links in the text colour, underlined, like the rest of the page.
    let attrs = NSDictionary::from_slices(
        &[unsafe { NSForegroundColorAttributeName }],
        &[&*(color(pal().acc)) as &AnyObject],
    );
    unsafe { tv.setLinkTextAttributes(Some(&attrs)) };
}

pub(crate) fn set_lines(tv: &NSTextView, max_lines: usize) {
    if let Some(c) = unsafe { tv.textContainer() } {
        c.setMaximumNumberOfLines(max_lines);
        c.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    }
}

/// Height for a column `w` wide, at the view's current line limit.
pub(crate) fn height(tv: &NSTextView, w: f64) -> f64 {
    let (Some(c), Some(lm)) = (unsafe { tv.textContainer() }, unsafe { tv.layoutManager() }) else {
        return 19.0;
    };
    c.setContainerSize(NSSize::new(w, 10_000_000.0));
    lm.ensureLayoutForTextContainer(&c);
    lm.usedRectForTextContainer(&c).size.height.ceil()
}
