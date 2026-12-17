//! Test-hooks screen: `MICA_TEST_HOME=1` opens a hidden window with the large picture, rows
//! of sample items and the stone, then scrolls it by script and logs the counters:
//! live card views, decoded picture bytes, and how long the main thread was blocked
//! between 120 Hz timer ticks while scrolling. `MICA_TEST_HOME=skeleton` shows the
//! skeletons instead.

use super::hero::{Hero, HeroItem};
use super::rows::{Rows, Section};
use super::*;
use std::time::Instant;

const IDS: [&str; 8] = [
    "dQw4w9WgXcQ",
    "jNQXAC9IVRw",
    "A_5xGnBny0k",
    "1H8_tk_dMLw",
    "YE7VzlLtp-4",
    "9bZkp7q19f0",
    "kJQP7kiw5Fk",
    "JGwWNGJdvx8",
];

fn sample(n: usize, short: bool) -> Vec<VideoItem> {
    (0..n)
        .map(|i| VideoItem {
            id: IDS[i % IDS.len()].to_owned(),
            title: format!(
                "Sample video number {} with a title long enough to wrap",
                i + 1
            ),
            channel: "Sample channel".into(),
            length: (!short).then(|| format!("{}:{:02}", 3 + i % 9, (i * 7) % 60)),
            views: Some("1.2M views".into()),
            published: Some("3 days ago".into()),
            short,
            ..VideoItem::default()
        })
        .collect()
}

thread_local! {
    static KEEP: RefCell<Vec<Box<dyn std::any::Any>>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn open(mtm: MainThreadMarker, mode: &str) {
    let (w, h) = (1440.0, 900.0);
    let window = {
        // SAFETY: a plain window; released only when the process ends.
        let win = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(60.0, 60.0, w, h),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { win.setReleasedWhenClosed(false) };
        win
    };
    let root = flip(mtm, Some(pal().bg), 0.0);
    root.setFrame(rect(0.0, 0.0, w, h));
    window.setContentView(Some(&root));
    window.setLevel(crate::TEST_LEVEL);
    window.orderBack(None);
    println!("MICA_HOME_WINDOW_ID={}", window.windowNumber());
    root.setWantsLayer(true);
    crate::background::sync(&root);

    if mode == "skeleton" {
        let kinds = [
            skeleton::home(mtm, w / 2.0, h),
            skeleton::grid(mtm, w / 2.0, h / 2.0),
            skeleton::list(mtm, w / 2.0, h / 2.0),
        ];
        let (a, b, c) = (&kinds[0], &kinds[1], &kinds[2]);
        a.setFrame(rect(0.0, 0.0, w / 2.0, h));
        b.setFrame(rect(w / 2.0, 0.0, w / 2.0, h / 2.0));
        c.setFrame(rect(w / 2.0, h / 2.0, w / 2.0, h / 2.0));
        for k in &kinds {
            root.addSubview(k);
        }
        KEEP.with(|k| k.borrow_mut().push(Box::new((window, root, kinds))));
        return;
    }

    let mut rows = Rows::new(mtm);
    rows.view().setFrame(rect(0.0, 0.0, w, h));
    root.addSubview(rows.view());
    let mut hero = Hero::new(mtm);
    let hh = Hero::height_for(w, h);
    hero.layout(w, hh);
    hero.set(
        (0..if std::env::var_os("MICA_TEST_HERO1").is_some() {
            1
        } else {
            4
        })
            .map(|i| HeroItem {
                video: sample(4, false).remove(i),
                progress: Some(0.3 + 0.1 * i as f64),
                left: Some("12 min left".into()),
            })
            .collect(),
    );
    if std::env::var_os("MICA_TEST_NOHERO").is_none() {
        rows.set_header(hero.view(), hh);
    }
    rows.set_sections(
        [
            ("new", "New since last time", false),
            ("len", "How long have you got?", false),
            ("sh", "Shorts", true),
            ("mu", "Music", false),
            ("ga", "Gaming", false),
            ("ne", "News", false),
            ("sp", "Sports", false),
            ("li", "Live", false),
            ("co", "Cooking", false),
            ("tr", "Travel", false),
        ]
        .iter()
        .map(|(id, t, short)| Section {
            id: (*id).into(),
            title: (*t).into(),
            short: *short,
            heading_target: None,
            accessory: None,
            items: sample(14, *short),
            footer: (*id == "new").then(|| "You're all caught up".into()),
        })
        .collect(),
    );
    rows.layout(w);
    let scroll = rows.scroll_view().retain();
    let first = rows.first_row_scroller();
    let log = Rc::new(RefCell::new((
        Instant::now(),
        Vec::<(f64, f64)>::new(),
        0u32,
    )));
    let live = {
        let rows_ptr = Rc::new(rows);
        KEEP.with(|k| k.borrow_mut().push(Box::new(rows_ptr.clone())));
        rows_ptr
    };
    let t0 = Instant::now();
    let swapped = std::cell::Cell::new(false);
    let probed = std::cell::Cell::new(0u8);
    let keyed = std::cell::Cell::new(false);
    let hovered = std::cell::Cell::new(false);
    let live3 = live.clone();
    let live2 = live.clone();
    let tick = {
        let log = log.clone();
        block2::RcBlock::new(move |_t: std::ptr::NonNull<NSTimer>| {
            guard(|| {
                let el = t0.elapsed().as_secs_f64();
                if el > 6.0 && !hovered.replace(true) {
                    live3.test_hover("new", 1);
                }
                if el > 8.0 && probed.get() == 0 {
                    probed.set(1);
                    probe(&live3, "top");
                }
                if el > 9.0 && probed.get() == 1 && !keyed.replace(true) {
                    for code in [124, 124, 124, 125, 125, 125, 125, 124] {
                        live3.press(code);
                    }
                    probe(&live3, "after 8 arrow keys");
                }
                if el > 15.0 && el < 15.5 {
                    // Back to the top before the timed scroll, so the first step is not a jump.
                    scroll.contentView().scrollToPoint(NSPoint::new(0.0, 0.0));
                    scroll.reflectScrolledClipView(&scroll.contentView());
                }
                if el > 23.0 && probed.get() == 1 {
                    probed.set(2);
                    scroll
                        .contentView()
                        .scrollToPoint(NSPoint::new(0.0, 2000.0));
                    scroll.reflectScrolledClipView(&scroll.contentView());
                }
                if el > 25.0 && probed.get() == 2 {
                    probed.set(3);
                    probe(&live3, "scrolled to y=2000");
                }
                if el > 5.0 && !swapped.replace(true) {
                    // Swap one row in place, as Home's length buttons will.
                    let mut items = sample(14, false);
                    items.reverse();
                    items.truncate(9);
                    live2.update_section("len", items, None, true);
                }
                let mut l = log.borrow_mut();
                let gap = l.0.elapsed().as_secs_f64() * 1000.0;
                if gap > 16.7 && el > 2.0 && el < 23.0 {
                    println!("HOME_LONG t={el:.2}s gap={gap:.1}ms");
                }
                l.0 = Instant::now();
                // Scripted scroll from 14 s: down for 2.5 s, then the first row sideways.
                if (17.0..19.5).contains(&el) {
                    l.1.push((gap, 0.0));
                    let y = (el - 17.0) / 2.5 * 900.0;
                    let w0 = Instant::now();
                    scroll.contentView().scrollToPoint(NSPoint::new(0.0, y));
                    scroll.reflectScrolledClipView(&scroll.contentView());
                    let ms = w0.elapsed().as_secs_f64() * 1000.0;
                    if ms > 4.0 {
                        println!("HOME_WORK down step took {ms:.1}ms at y={y:.0}");
                    }
                } else if (19.5..22.0).contains(&el) {
                    l.1.push((gap, 1.0));
                    scroll.contentView().scrollToPoint(NSPoint::new(0.0, 0.0));
                    if let Some(f) = &first {
                        let x = (el - 19.5) / 2.5 * 2400.0;
                        f.contentView().scrollToPoint(NSPoint::new(x, 0.0));
                        f.reflectScrolledClipView(&f.contentView());
                    }
                } else if el >= 22.0 && l.2 == 0 {
                    l.2 = 1;
                    for (name, ph) in [("down", 0.0), ("sideways", 1.0)] {
                        let g: Vec<f64> = l.1.iter().filter(|x| x.1 == ph).map(|x| x.0).collect();
                        let over = g.iter().filter(|x| **x > 16.7).count();
                        let longest = g.iter().cloned().fold(0.0, f64::max);
                        println!(
                            "HOME_FRAMES {name} ticks={} over_16.7ms={} ({:.1}%) longest={:.1}ms",
                            g.len(),
                            over,
                            over as f64 / g.len().max(1) as f64 * 100.0,
                            longest
                        );
                    }
                    let mut bytes = 0;
                    crate::with_app(|d| bytes = d.ivars().cache.borrow().used());
                    println!(
                        "HOME_COUNTERS live_cards={} decoded_bytes={}",
                        live.live_cards(),
                        bytes
                    );
                }
            })
        })
    };
    // SAFETY: the block lives as long as the timer (kept below).
    let timer =
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0 / 120.0, true, &tick) };
    KEEP.with(|k| {
        k.borrow_mut()
            .push(Box::new((window, root, hero, timer, tick)))
    });
}

/// Prints which rows have cards and how many card views and decoded bytes are alive.
fn probe(rows: &Rows, when: &str) {
    let mut bytes = 0;
    crate::with_app(|d| bytes = d.ivars().cache.borrow().used());
    println!(
        "HOME_ACTIVE {when}: rows={:?} live_cards={} decoded_bytes={}",
        rows.active_rows(),
        rows.live_cards(),
        bytes
    );
}
