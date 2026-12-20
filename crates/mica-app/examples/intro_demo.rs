//! Opens the first-run intro in an invisible, click-through test window (Accessory policy, never
//! activated) and optionally steps through every scene, saving WKWebView snapshots.
//!
//! `cargo run -p mica-app --example intro_demo -- [--reduce-motion] [--shots=DIR]
//!  [--open-secs=N] [--probe]`
//!
//! `--probe` checks that remote fetches and image loads are blocked and that the file-panel
//! reply reaches the page.
#![cfg(target_os = "macos")]
#![allow(unused_imports, dead_code)]
#[path = "../src/intro.rs"]
mod intro;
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
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_foundation::{NSDate, NSRunLoop};
use sink::{MemorySettings, SettingsSink};
use std::rc::Rc;
use std::time::{Duration, Instant};

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .find_map(|a| a.strip_prefix(name).map(str::to_owned))
}

fn spin(secs: f64) {
    let until = Instant::now() + Duration::from_secs_f64(secs);
    while Instant::now() < until {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.05));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    NSApplication::sharedApplication(mtm)
        .setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let settings = Rc::new(MemorySettings::default());
    let options = intro::Options {
        reduce_motion: args.iter().any(|a| a == "--reduce-motion"),
        hidden_test_window: true,
        frame: None,
        mute: true,
    };
    let imported = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let sink = imported.clone();
    if let Err(e) = intro::show(
        mtm,
        settings.clone(),
        Rc::new(move |p| sink.borrow_mut().push(p)),
        Rc::new(|| {}),
        options,
    ) {
        eprintln!("{e}");
        return;
    }
    println!(
        "pid={} reduce_motion={}",
        std::process::id(),
        args.iter().any(|a| a == "--reduce-motion")
    );

    spin(3.0);
    intro::run_script(
        "[mode, !!gl, document.fonts.check('600 20px Inter'), String(reduced)].join()",
    );
    spin(0.5);
    if let Some(dir) = arg(&args, "--shots=") {
        for secs in [2, 5, 7, 9, 11, 13, 15, 17, 19, 20, 21] {
            intro::run_script(&format!("restart();t0=performance.now()-{secs}000;1"));
            spin(0.2);
            intro::snapshot_png(format!("{dir}/film-{secs:02}.png"));
            spin(0.8);
        }
    }
    if args.iter().any(|a| a == "--probe") {
        intro::run_script(
            "window.__t=[];for(const u of ['https://example.com/','http://example.com/x.png']){fetch(u,{mode:'no-cors'}).then(()=>__t.push('LOADED '+u)).catch(e=>__t.push('blocked '+u))};\
             const i=new Image();i.onload=()=>__t.push('IMG LOADED');i.onerror=()=>__t.push('img blocked');i.src='https://example.com/a.png';\
             micaPicked({count:3});window.__f=0;const o=window.requestAnimationFrame;window.requestAnimationFrame=f=>{__f++;return o(f)};'started'",
        );
        spin(2.0);
        intro::run_script(
            "__t.join(' | ')+' | note: '+document.getElementById('note').textContent+' | rAF calls in 2.5s: '+__f",
        );
        spin(0.5);
    }
    let open = arg(&args, "--open-secs=")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    spin(open);
    println!("open_done; finishing");
    intro::run_script("choose();setTimeout(go,300);1");
    let t0 = Instant::now();
    while intro::is_open() && t0.elapsed() < Duration::from_secs(5) {
        spin(0.05);
    }
    println!(
        "closed={} after_ms={}",
        !intro::is_open(),
        t0.elapsed().as_millis()
    );
    for k in [
        "intro_done",
        "look_surface",
        "look_colour",
        "addon_sponsorblock",
        "search_suggestions_online",
    ] {
        println!("{k}={:?}", settings.get(k));
    }
    println!("idle for 10 s (measure footprint now)");
    spin(10.0);
    println!("done");
}
