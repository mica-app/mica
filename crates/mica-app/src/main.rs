//! Mica — the AppKit binary. See docs/technical-plan.md §3–4.

mod images;
mod theme;
mod ui;

use std::cell::OnceCell;
use std::sync::OnceLock;

use dispatch2::DispatchQueue;
use mica_yt::Extractor;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::NSApplication;

/// Plan §3: two workers, two blocking threads, 256 KiB stacks.
fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(2)
            .thread_stack_size(256 * 1024)
            .thread_name("mica-rt")
            .enable_all()
            .build()
            .expect("tokio runtime")
    })
}

/// The one YouTube client; `None` if it could not be built (logged once).
fn yt() -> Option<&'static Extractor> {
    static YT: OnceLock<Option<Extractor>> = OnceLock::new();
    YT.get_or_init(|| {
        Extractor::new()
            .inspect_err(|e| eprintln!("mica: YouTube client failed to start: {e}"))
            .ok()
    })
    .as_ref()
}

thread_local! {
    static APP: OnceCell<Retained<ui::Delegate>> = const { OnceCell::new() };
}

/// Run `f` with the app delegate on the main thread (dispatch2 main queue wakes the
/// AppKit run loop; no polling).
fn on_main(f: impl FnOnce(&ui::Delegate) + Send + 'static) {
    DispatchQueue::main().exec_async(move || {
        APP.with(|a| {
            if let Some(d) = a.get() {
                f(d)
            }
        })
    });
}

fn main() {
    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    let delegate = ui::Delegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    APP.with(|a| {
        let _ = a.set(delegate);
    });
    app.run();
}
