//! Test builds only: how long a navigation takes from the click to the skeleton and to the
//! first video frame, and the longest block of the main thread while it runs. A 2 ms timer
//! on the main thread records the gaps between its own firings; a gap over 16 ms is a
//! frame the animation could not draw. Release builds get empty functions.

#[cfg(feature = "test-hooks")]
mod on {
    use std::cell::RefCell;
    use std::ptr::NonNull;
    use std::time::Instant;

    use objc2::rc::Retained;
    use objc2_foundation::NSTimer;

    /// The animation window after a click, in ms.
    const ANIMATION_MS: f64 = 300.0;

    struct Probe {
        kind: &'static str,
        t0: Instant,
        last: Instant,
        /// (when, how long) of every gap over 16 ms.
        blocks: Vec<(f64, f64)>,
        skeleton: Option<f64>,
        first_frame: Option<f64>,
        timer: Retained<NSTimer>,
    }

    thread_local!(static PROBE: RefCell<Option<Probe>> = const { RefCell::new(None) });

    pub fn click(kind: &'static str) {
        if std::env::var_os("MICA_TEST_NAVPROBE").is_none() {
            return;
        }
        finish();
        let block = block2::RcBlock::new(|_t: NonNull<NSTimer>| tick());
        // SAFETY: the block only touches thread-local state on the main thread.
        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.002, true, &block) };
        let now = Instant::now();
        PROBE.with_borrow_mut(|p| {
            *p = Some(Probe {
                kind,
                t0: now,
                last: now,
                blocks: Vec::new(),
                skeleton: None,
                first_frame: None,
                timer,
            });
        });
    }

    pub fn mark(name: &str) {
        PROBE.with_borrow_mut(|p| {
            let Some(p) = p else { return };
            let ms = p.t0.elapsed().as_secs_f64() * 1e3;
            match name {
                "skeleton" if p.skeleton.is_none() => p.skeleton = Some(ms),
                "first_frame" if p.first_frame.is_none() => p.first_frame = Some(ms),
                _ => {}
            }
        });
    }

    fn tick() {
        let done = PROBE.with_borrow_mut(|p| {
            let p = p.as_mut()?;
            let now = Instant::now();
            let gap = now.duration_since(p.last).as_secs_f64() * 1e3;
            p.last = now;
            let at = now.duration_since(p.t0).as_secs_f64() * 1e3;
            if gap > 16.0 {
                p.blocks.push((at - gap, gap));
            }
            if p.first_frame.is_none() && crate::playback::first_frame_ready() {
                p.first_frame = Some(at);
            }
            let settled = p.first_frame.is_some_and(|f| at > f + 300.0);
            Some(settled || at > 12000.0)
        });
        if done == Some(true) {
            finish();
        }
    }

    fn finish() {
        let Some(p) = PROBE.with_borrow_mut(Option::take) else {
            return;
        };
        p.timer.invalidate();
        let longest = |lo: f64, hi: f64| {
            p.blocks
                .iter()
                .filter(|(t, _)| *t >= lo && *t < hi)
                .map(|(_, g)| *g)
                .fold(0.0, f64::max)
        };
        let f = |v: Option<f64>| v.map_or("none".to_owned(), |v| format!("{v:.0}ms"));
        let list: Vec<String> = p
            .blocks
            .iter()
            .map(|(t, g)| format!("{t:.0}+{g:.0}"))
            .collect();
        eprintln!(
            "mica: navprobe kind={} skeleton={} first_frame={} longest_block_animation={:.0}ms longest_block_all={:.0}ms blocks=[{}]",
            p.kind,
            f(p.skeleton),
            f(p.first_frame),
            longest(0.0, ANIMATION_MS),
            longest(0.0, f64::MAX),
            list.join(" ")
        );
    }
}

#[cfg(feature = "test-hooks")]
pub(crate) use on::{click, mark};

#[cfg(not(feature = "test-hooks"))]
pub(crate) fn click(_kind: &'static str) {}
#[cfg(not(feature = "test-hooks"))]
pub(crate) fn mark(_name: &str) {}
