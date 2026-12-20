//! Plays the launch animation in an off-screen test window and prints timings.
//! `cargo run -p mica-app --example launch_demo -- --launch-animation=quick [--reduce-motion]
//!  [--ready-after-ms=N] [--shot=path.png]`
#![cfg(target_os = "macos")]
#![allow(unused_imports, dead_code)]
#[path = "../src/intro.rs"]
mod intro;
#[path = "../src/launch.rs"]
mod launch;
#[path = "../src/sink.rs"]
mod sink;
#[path = "../src/webkit.rs"]
mod webkit;
mod google_import {
    pub fn is_open() -> bool {
        false
    }
}

use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSDate, NSRunLoop};
use sink::{MemorySettings, SettingsSink};
use std::time::{Duration, Instant};

fn process_start_to_now_ms() -> f64 {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    let n = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTBSDINFO,
            0,
            &mut info as *mut _ as *mut _,
            size,
        )
    };
    if n != size {
        return f64::NAN;
    }
    let mut now = libc::timeval {
        tv_sec: 0,
        tv_usec: 0,
    };
    unsafe { libc::gettimeofday(&mut now, std::ptr::null_mut()) };
    (now.tv_sec as f64 - info.pbi_start_tvsec as f64) * 1000.0
        + (now.tv_usec as f64 - info.pbi_start_tvusec as f64) / 1000.0
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .find_map(|a| a.strip_prefix(name).map(str::to_owned))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let flags = launch::Flags::parse(&args);
    let settings = MemorySettings::default();
    settings.set(intro::KEY_INTRO_DONE, "true");
    let mode = launch::resolve_mode(&settings, flags);
    let reduce = flags.reduce_motion || launch::reduce_motion_enabled();
    let ready_after = arg(&args, "--ready-after-ms=")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    // Off-screen borderless window: it renders but never appears or takes focus.
    let frame = CGRect::new(CGPoint::new(-30000.0, -30000.0), CGSize::new(1440.0, 900.0));
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            frame,
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let Some(content) = window.contentView() else {
        return;
    };
    window.orderBack(None);

    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let t0 = Instant::now();
    let shown = launch::show(mtm, &content, mode, reduce, rx);
    println!(
        "pid={} mode={mode:?} reduce_motion={reduce} shown={} ms_from_process_start_to_first_commit={:.1}",
        std::process::id(),
        shown,
        process_start_to_now_ms()
    );
    let mut sent = false;
    while t0.elapsed() < Duration::from_secs(14) {
        if !sent && t0.elapsed() >= Duration::from_millis(ready_after) {
            let _ = tx.send(());
            sent = true;
        }
        {
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.01));
        }
        if let Some(path) = arg(&args, "--shot=")
            && t0.elapsed() >= Duration::from_millis(1200)
        {
            // Layer-backed views render their layer tree here, so no screen capture is needed.
            let bounds = content.bounds();
            if let Some(rep) = content.bitmapImageRepForCachingDisplayInRect(bounds) {
                content.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
                let png = unsafe {
                    rep.representationUsingType_properties(
                        objc2_app_kit::NSBitmapImageFileType::PNG,
                        &objc2_foundation::NSDictionary::new(),
                    )
                };
                if let Some(png) = png {
                    let _ = std::fs::write(&path, png.to_vec());
                }
            }
            return;
        }
        if shown && content.subviews().is_empty() {
            println!("on_screen_ms={:.0}", t0.elapsed().as_secs_f64() * 1000.0);
            break;
        }
    }
    println!("ended; idle for 10 s (measure footprint now)");
    let idle_until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < idle_until {
        {
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.25));
        }
    }
    println!("done");
}
