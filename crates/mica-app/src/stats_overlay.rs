//! The stats overlay (review F-27): a small panel over the picture with what the player is
//! doing. It exists, and a one-second timer runs, only while it is shown.

use std::cell::RefCell;
use std::ptr::NonNull;

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSTextField, NSView};
use objc2_av_foundation::AVMediaTypeVideo;
use objc2_core_media::CMFormatDescription;
use objc2_foundation::NSTimer;

use crate::player::Player;
use crate::theme::*;
use crate::ui::{rect, wrapping};

struct Panel {
    view: Retained<NSView>,
    names: Retained<NSTextField>,
    values: Retained<NSTextField>,
    timer: Retained<NSTimer>,
}

thread_local!(static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) });

pub(crate) fn shown() -> bool {
    PANEL.with_borrow(Option::is_some)
}

/// Shift-Cmd-S and the command bar: show the panel, or take it away. Returns the new state.
pub(crate) fn toggle() -> bool {
    if shown() {
        hide();
        return false;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(host) = crate::playback::picture_host() else {
        return false;
    };
    let view = crate::ui::skeleton::shape(mtm, 10.0);
    if let Some(l) = view.layer() {
        l.setBackgroundColor(Some(&color_a(0x0B0E10, 0.82).CGColor()));
    }
    let names = wrapping(mtm, "", 12.0, false, 0xB8C0C4, 0);
    let values = wrapping(mtm, "", 12.0, true, BADGE_INK, 0);
    view.addSubview(&names);
    view.addSubview(&values);
    host.addSubview(&view);
    let block = block2::RcBlock::new(|_t: NonNull<NSTimer>| crate::guard(refresh));
    // SAFETY: the block only touches main-thread state; `hide` invalidates the timer.
    let timer = unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0, true, &block) };
    PANEL.set(Some(Panel {
        view,
        names,
        values,
        timer,
    }));
    refresh();
    true
}

pub(crate) fn hide() {
    if let Some(p) = PANEL.take() {
        p.timer.invalidate();
        p.view.removeFromSuperview();
    }
}

fn refresh() {
    let route = crate::playback::route_name();
    let rows = crate::playback::with_player(|p| rows(p, route));
    let Some(rows) = rows else {
        hide();
        return;
    };
    #[cfg(feature = "test-hooks")]
    eprintln!("stats: {rows:?}");
    PANEL.with_borrow(|p| {
        let Some(p) = p else { return };
        let names: Vec<&str> = rows.iter().map(|r| r.0).collect();
        let values: Vec<&str> = rows.iter().map(|r| r.1.as_str()).collect();
        p.names
            .setStringValue(&objc2_foundation::NSString::from_str(&names.join("\n")));
        p.values
            .setStringValue(&objc2_foundation::NSString::from_str(&values.join("\n")));
        p.names.sizeToFit();
        p.values.sizeToFit();
        let (nw, nh) = (p.names.frame().size.width, p.names.frame().size.height);
        let vw = p.values.frame().size.width.max(150.0);
        p.names.setFrame(rect(12.0, 10.0, nw, nh));
        p.values.setFrame(rect(12.0 + nw + 14.0, 10.0, vw, nh));
        p.view.setFrame(rect(14.0, 14.0, nw + vw + 40.0, nh + 20.0));
    });
}

/// The four letters of a video format, as the person knows it.
fn codec_name(fourcc: u32) -> String {
    match &fourcc.to_be_bytes() {
        b"avc1" | b"avc3" => "H.264".into(),
        b"hvc1" | b"hev1" => "HEVC".into(),
        b"vp09" => "VP9".into(),
        b"av01" => "AV1".into(),
        other => String::from_utf8_lossy(other).into_owned(),
    }
}

fn rows(p: &Player, route: String) -> Vec<(&'static str, String)> {
    let item = p.item();
    let none = || "-".to_owned();
    // SAFETY: property reads on the main thread; the format description is the track's own.
    let (size, codec, fps, log) = unsafe {
        let mut codec = None;
        let mut fps = 0.0;
        for t in item.tracks().iter() {
            let Some(a) = t.assetTrack() else { continue };
            if Some(&*a.mediaType()) != AVMediaTypeVideo {
                continue;
            }
            fps = f64::from(a.nominalFrameRate());
            if let Some(d) = a.formatDescriptions().firstObject() {
                let d: &AnyObject = &d;
                let d = &*(d as *const AnyObject).cast::<CMFormatDescription>();
                codec = Some(codec_name(d.media_sub_type()));
            }
        }
        (item.presentationSize(), codec, fps, item.accessLog())
    };
    // SAFETY: property reads on the main thread.
    let (indicated, observed, dropped) = log.map_or((0.0, 0.0, 0), |l| unsafe {
        let events = l.events();
        let last = events.lastObject();
        (
            last.as_ref().map_or(0.0, |e| e.indicatedBitrate()),
            last.as_ref().map_or(0.0, |e| e.observedBitrate()),
            events
                .iter()
                .map(|e| e.numberOfDroppedVideoFrames())
                .sum::<isize>(),
        )
    });
    let mbit = |b: f64| {
        if b > 0.0 {
            format!("{:.1} Mbit/s", b / 1e6)
        } else {
            none()
        }
    };
    let fps = if fps > 0.0 {
        fps
    } else {
        crate::player::master_fps(p.master_text(), size.height as u32).unwrap_or(0.0)
    };
    vec![
        ("Codec", codec.unwrap_or_else(none)),
        (
            "Resolution",
            if size.width > 0.0 {
                format!("{}x{}", size.width as u32, size.height as u32)
            } else {
                none()
            },
        ),
        (
            "Frame rate",
            if fps > 0.0 {
                format!("{} fps", (fps * 100.0).round() / 100.0)
            } else {
                none()
            },
        ),
        ("Bitrate, indicated", mbit(indicated)),
        ("Bitrate, observed", mbit(observed)),
        ("Dropped frames", dropped.to_string()),
        ("Buffer ahead", format!("{:.1} s", p.buffered_ahead())),
        ("Route", route),
    ]
}
