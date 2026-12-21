//! One mouse-moved monitor for the video page and the corner player: the corner player's
//! hover controls, the Up next row highlight, and scroll bars that show when the pointer
//! nears a scroll area's right edge.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventMask, NSScrollView};

thread_local! {
    static MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    static LAST_FLASH: Cell<Option<Instant>> = const { Cell::new(None) };
}

const EDGE: f64 = 24.0;

/// Whether `x` (in a scroll view's own coordinates) is near its right edge.
pub(crate) fn near_right_edge(x: f64, y: f64, w: f64, h: f64) -> bool {
    x >= w - EDGE && x <= w && y >= 0.0 && y <= h
}

pub(crate) fn install() {
    if MONITOR.with_borrow(Option::is_some) {
        return;
    }
    let block = block2::RcBlock::new(|e: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes a valid event for the call.
        let ev = unsafe { e.as_ref() };
        crate::guard(|| moved(ev));
        e.as_ptr()
    });
    // SAFETY: the handler returns the event unchanged.
    let m = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::MouseMoved, &block)
    };
    MONITOR.with_borrow_mut(|x| *x = m);
}

fn moved(ev: &NSEvent) {
    crate::corner::moved(ev);
    crate::cinema::moved();
    crate::playback::preview_at(Some(ev.locationInWindow()), None);
    crate::watchside::moved(ev);
    let mut scrolls: Vec<Retained<NSScrollView>> = Vec::new();
    scrolls.extend(crate::watchside::scroll_view());
    scrolls.extend(crate::chat::scroll_view());
    crate::with_app(|d| {
        let v = d.views();
        if !v.watch_scroll.isHidden() {
            scrolls.push(v.watch_scroll.clone());
        }
    });
    for sv in scrolls {
        let p = sv.convertPoint_fromView(ev.locationInWindow(), None);
        let b = sv.bounds().size;
        if near_right_edge(p.x, p.y, b.width, b.height)
            && LAST_FLASH
                .get()
                .is_none_or(|t| t.elapsed() > Duration::from_millis(900))
        {
            LAST_FLASH.set(Some(Instant::now()));
            sv.flashScrollers();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_edge_counts() {
        assert!(near_right_edge(990.0, 100.0, 1000.0, 800.0));
        assert!(!near_right_edge(500.0, 100.0, 1000.0, 800.0));
        assert!(!near_right_edge(990.0, 900.0, 1000.0, 800.0));
    }
}
