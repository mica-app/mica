//! First-run film: the bundled `welcome.html` (built from `design/intro`) in a `WKWebView` in
//! its own window over Mica's. Only `file:` loads are allowed, the web data store is
//! non-persistent, and everything, its processes included, is destroyed on close.
//!
//! The page posts one JSON message when it finishes; this module validates it and writes the
//! choices through a [`SettingsSink`]. The Takeout/OPML file panel is native; the chosen path goes
//! to a callback, which answers through [`picked`].
use crate::sink::SettingsSink;

pub const KEY_INTRO_DONE: &str = "intro_done";

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MessageError {
    #[error("message is not valid JSON")]
    Json,
    #[error("message has no known type")]
    UnknownType,
}

/// What the page can ask the host to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Message {
    /// Open the native file panel (the page's own `source` field is not needed here).
    PickFile,
    /// Open the one-time Google account importer.
    ImportGoogle,
    /// The intro finished or was skipped; these are the settings to store.
    Finish(Vec<(&'static str, String)>),
}

/// The looks the film offers.
const SURFACES: [&str; 6] = ["rock", "dunes", "ice", "moon", "chalk", "marble"];
const COLOURS: [&str; 4] = ["none", "gold", "ocean", "teal"];

/// What the page needs to know before it starts, as a script that only defines `__mica`.
/// A first launch sends no look, so the page offers black rock.
fn page_state(settings: &dyn SettingsSink, mute: bool) -> String {
    let on = |k: &str| settings.get(k).map(|v| v == "true");
    let surface = (!is_first_launch(settings))
        .then(|| settings.get("look_surface"))
        .flatten();
    let state = serde_json::json!({
        "surface": surface,
        "sponsorblock": on("addon_sponsorblock"),
        "suggestions": on("search_suggestions_online"),
        "mute": mute,
    });
    format!("window.__mica={state};")
}

fn allowed<'a>(v: &'a serde_json::Value, key: &str, options: &[&str]) -> Option<&'a str> {
    v.get(key)?.as_str().filter(|s| options.contains(s))
}

/// Parse one page message. Unknown types are rejected; finish values outside the known sets
/// are dropped.
pub fn parse_message(json: &str) -> Result<Message, MessageError> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|_| MessageError::Json)?;
    match v.get("type").and_then(|t| t.as_str()) {
        Some("pickFile") => Ok(Message::PickFile),
        Some("importGoogle") => Ok(Message::ImportGoogle),
        Some("finish") => Ok(Message::Finish(finish_settings(&v))),
        _ => Err(MessageError::UnknownType),
    }
}

/// The settings written when the intro ends. Values outside the known sets are dropped, so the
/// page can never write anything the settings do not understand.
fn finish_settings(v: &serde_json::Value) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for (key, field, options) in [
        ("look_surface", "surface", &SURFACES[..]),
        ("look_colour", "colour", &COLOURS[..]),
    ] {
        if let Some(s) = allowed(v, field, options) {
            out.push((key, s.to_owned()));
        }
    }
    // A field the page leaves out stays as it is, so a replay changes nothing by itself.
    for (key, field) in [
        ("addon_sponsorblock", "sponsorblock"),
        ("search_suggestions_online", "suggestions"),
    ] {
        if let Some(on) = v.get(field).and_then(|b| b.as_bool()) {
            out.push((key, on.to_string()));
        }
    }
    out.push((KEY_INTRO_DONE, "true".to_owned()));
    out
}

/// True until the intro has been finished or skipped once.
pub fn is_first_launch(settings: &dyn SettingsSink) -> bool {
    settings.get(KEY_INTRO_DONE).as_deref() != Some("true")
}

/// Blocks every request, then re-allows `file:` (WebKit content blocker rules).
const BLOCK_ALL_BUT_FILE: &str = r#"[{"trigger":{"url-filter":".*"},"action":{"type":"block"}},{"trigger":{"url-filter":"^file:"},"action":{"type":"ignore-previous-rules"}}]"#;

#[cfg(target_os = "macos")]
pub use mac::{IntroError, Options, google_imported, is_open, picked, show, teardown};
#[cfg(any(debug_assertions, feature = "test-hooks"))]
pub use mac::{run_script, snapshot_png};

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::path::PathBuf;
    use std::ptr::NonNull;
    use std::rc::Rc;

    use block2::{DynBlock, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{
        NSAnimatablePropertyContainer, NSAnimationContext, NSBackingStoreType,
        NSBitmapImageFileType, NSBitmapImageRep, NSColor, NSModalResponse, NSOpenPanel, NSWindow,
        NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility,
    };
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_foundation::{
        NSBundle, NSDictionary, NSError, NSNotification, NSObject, NSObjectProtocol, NSString,
        NSTimer, NSURL,
    };
    use objc2_web_kit::{
        WKAudiovisualMediaTypes, WKContentRuleList, WKContentRuleListStore, WKNavigation,
        WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate, WKScriptMessage,
        WKScriptMessageHandler, WKUserContentController, WKUserScript, WKUserScriptInjectionTime,
        WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
    };

    #[derive(Debug, thiserror::Error)]
    pub enum IntroError {
        #[error("intro resources not found (expected Contents/Resources/intro/welcome.html)")]
        NoResources,
        #[error("WebKit has no content rule list store, so the network cannot be blocked")]
        NoRuleStore,
    }

    #[derive(Clone, Default)]
    pub struct Options {
        /// Force Reduce Motion (test flag `--reduce-motion`); the system setting is read by the page.
        pub reduce_motion: bool,
        /// Test mode: an invisible, click-through window that is never activated.
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        pub hidden_test_window: bool,
        /// Where the window goes, in screen points: Mica's own frame, so the film ends on Home.
        pub frame: Option<CGRect>,
        /// Test mode: the film plays without sound.
        pub mute: bool,
    }

    struct Ivars {
        settings: Rc<dyn SettingsSink>,
        on_import: Rc<dyn Fn(String)>,
        on_google_import: Rc<dyn Fn()>,
        window: RefCell<Option<Retained<NSWindow>>>,
        webview: RefCell<Option<Retained<WKWebView>>>,
        done: Cell<bool>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "MicaIntroDelegate"]
        #[ivars = Ivars]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl WKScriptMessageHandler for Delegate {
            #[unsafe(method(userContentController:didReceiveScriptMessage:))]
            fn did_receive(&self, _c: &WKUserContentController, message: &WKScriptMessage) {
                let body = unsafe { message.body() };
                let Some(json) = body.downcast_ref::<NSString>() else {
                    eprintln!("intro: ignoring a message that is not a string");
                    return;
                };
                self.handle(&json.to_string());
            }
        }

        unsafe impl WKNavigationDelegate for Delegate {
            #[unsafe(method(webView:didFailNavigation:withError:))]
            fn did_fail(&self, _w: &WKWebView, _n: Option<&WKNavigation>, error: &NSError) {
                self.load_failed(error);
            }

            #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
            fn did_fail_provisional(
                &self,
                _w: &WKWebView,
                _n: Option<&WKNavigation>,
                error: &NSError,
            ) {
                self.load_failed(error);
            }

            #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
            fn decide(
                &self,
                _web_view: &WKWebView,
                action: &WKNavigationAction,
                handler: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
            ) {
                let is_file = unsafe { action.request().URL() }
                    .and_then(|u| u.scheme())
                    .is_some_and(|s| s.to_string() == "file");
                handler.call((if is_file {
                    WKNavigationActionPolicy::Allow
                } else {
                    WKNavigationActionPolicy::Cancel
                },));
            }
        }

        unsafe impl NSWindowDelegate for Delegate {
            #[unsafe(method(windowWillClose:))]
            fn will_close(&self, _n: &NSNotification) {
                // Closing with the red button counts as skipping.
                if !self.ivars().done.get() {
                    self.ivars().settings.set(KEY_INTRO_DONE, "true");
                    self.ivars().done.set(true);
                    schedule_teardown();
                }
            }
        }
    );

    impl Delegate {
        /// A blank black window is worse than none: close it and let the next launch retry.
        fn load_failed(&self, error: &NSError) {
            eprintln!(
                "intro: the page did not load: {}",
                error.localizedDescription()
            );
            schedule_teardown();
        }

        fn handle(&self, json: &str) {
            match parse_message(json) {
                Ok(Message::PickFile) => self.pick_file(),
                Ok(Message::ImportGoogle) => (self.ivars().on_google_import)(),
                Ok(Message::Finish(pairs)) => {
                    if self.ivars().done.replace(true) {
                        return;
                    }
                    for (k, v) in &pairs {
                        self.ivars().settings.set(k, v);
                    }
                    self.fade_to_home();
                }
                Err(e) => eprintln!("intro: ignoring a message: {e}"),
            }
        }

        /// The film's last picture is Home; let the real one through, then close.
        fn fade_to_home(&self) {
            const SECS: f64 = 0.35;
            if let Some(w) = self.ivars().window.borrow().as_ref() {
                w.setIgnoresMouseEvents(true);
                NSAnimationContext::beginGrouping();
                NSAnimationContext::currentContext().setDuration(SECS);
                w.animator().setAlphaValue(0.0);
                NSAnimationContext::endGrouping();
            }
            let block = RcBlock::new(|_t: NonNull<NSTimer>| teardown());
            unsafe {
                NSTimer::scheduledTimerWithTimeInterval_repeats_block(SECS + 0.05, false, &block)
            };
        }

        fn pick_file(&self) {
            let mtm = self.mtm();
            let Some(window) = self.ivars().window.borrow().clone() else {
                return;
            };
            let panel = NSOpenPanel::openPanel(mtm);
            panel.setCanChooseFiles(true);
            panel.setCanChooseDirectories(false);
            panel.setAllowsMultipleSelection(false);
            #[allow(deprecated)]
            panel.setAllowedFileTypes(Some(&objc2_foundation::NSArray::from_retained_slice(&[
                NSString::from_str("csv"),
                NSString::from_str("opml"),
                NSString::from_str("xml"),
                NSString::from_str("json"),
                NSString::from_str("html"),
                NSString::from_str("htm"),
            ])));
            let on_import = self.ivars().on_import.clone();
            let keep = panel.clone();
            let block = RcBlock::new(move |response: NSModalResponse| {
                if response != objc2_app_kit::NSModalResponseOK {
                    return;
                }
                let Some(path) = keep.URL().and_then(|u| u.path()).map(|p| p.to_string()) else {
                    return;
                };
                on_import(path);
            });
            panel.beginSheetModalForWindow_completionHandler(&window, &block);
        }
    }

    /// What `show` keeps alive; dropped by `teardown` so the web view and its processes go away.
    pub struct Window {
        delegate: Retained<Delegate>,
        window: Retained<NSWindow>,
        web: Retained<WKWebView>,
    }

    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    fn hidden_test(o: &Options) -> bool {
        o.hidden_test_window
    }
    #[cfg(not(any(debug_assertions, feature = "test-hooks")))]
    fn hidden_test(_: &Options) -> bool {
        false
    }

    thread_local! {
        static LIVE: RefCell<Option<Window>> = const { RefCell::new(None) };
    }

    /// Tell the page what became of the chosen file: summary text, or why not.
    pub fn picked(result: Result<String, &str>) {
        let reply = match result {
            Ok(summary) => serde_json::json!({ "summary": summary }),
            Err(why) => serde_json::json!({ "error": why }),
        };
        LIVE.with(|l| {
            if let Some(w) = l.borrow().as_ref() {
                let js = NSString::from_str(&format!("window.micaPicked({reply})"));
                unsafe { w.web.evaluateJavaScript_completionHandler(&js, None) };
            }
        });
    }

    /// Tell the page what became of the Google account import: summary text, or why not.
    pub fn google_imported(result: Result<String, &str>) {
        let reply = match result {
            Ok(summary) => serde_json::json!({ "summary": summary }),
            Err(why) => serde_json::json!({ "error": why }),
        };
        LIVE.with(|l| {
            if let Some(w) = l.borrow().as_ref() {
                let js = NSString::from_str(&format!("window.micaGoogleImported({reply})"));
                unsafe { w.web.evaluateJavaScript_completionHandler(&js, None) };
            }
        });
    }

    /// True while the intro window exists.
    pub fn is_open() -> bool {
        LIVE.with(|l| l.borrow().is_some())
    }

    /// Run `f` with the live intro window (test harness hook).
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    pub fn with_live<R>(f: impl FnOnce(&Window) -> R) -> Option<R> {
        LIVE.with(|l| l.borrow().as_ref().map(f))
    }

    fn resource_dir() -> Result<PathBuf, IntroError> {
        let bundled = NSBundle::mainBundle()
            .resourcePath()
            .map(|p| PathBuf::from(p.to_string()).join("intro"));
        // Development runs (cargo run, examples) read the resources from the source tree.
        #[cfg(debug_assertions)]
        let dev = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/intro"));
        #[cfg(not(debug_assertions))]
        let dev: Option<PathBuf> = None;
        [bundled, dev]
            .into_iter()
            .flatten()
            .find(|d| d.join("welcome.html").is_file())
            .ok_or(IntroError::NoResources)
    }

    /// Open the intro (also used by Help, Replay the intro). Does nothing if it is already open.
    pub fn show(
        mtm: MainThreadMarker,
        settings: Rc<dyn SettingsSink>,
        on_import: Rc<dyn Fn(String)>,
        on_google_import: Rc<dyn Fn()>,
        options: Options,
    ) -> Result<(), IntroError> {
        if is_open() {
            return Ok(());
        }
        let dir = resource_dir()?;
        let frame = options
            .frame
            .unwrap_or(CGRect::new(CGPoint::ZERO, CGSize::new(1280.0, 800.0)));

        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                frame,
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable
                    | NSWindowStyleMask::FullSizeContentView,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str("Welcome to Mica"));
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setContentMinSize(CGSize::new(900.0, 600.0));
        window.setBackgroundColor(Some(&NSColor::blackColor()));

        let config = unsafe { WKWebViewConfiguration::new(mtm) };
        unsafe {
            config.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
            // The film starts by itself, with its music.
            config.setMediaTypesRequiringUserActionForPlayback(WKAudiovisualMediaTypes::None);
        }
        let controller = unsafe { config.userContentController() };
        let mut source = page_state(&*settings, options.mute);
        if options.reduce_motion {
            source.push_str("window.__micaReduce=true;");
        }
        let script = unsafe {
            WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                mtm.alloc(),
                &NSString::from_str(&source),
                WKUserScriptInjectionTime::AtDocumentStart,
                true,
            )
        };
        unsafe { controller.addUserScript(&script) };

        let this = mtm.alloc::<Delegate>().set_ivars(Ivars {
            settings,
            on_import,
            on_google_import,
            window: RefCell::new(None),
            webview: RefCell::new(None),
            done: Cell::new(false),
        });
        let delegate: Retained<Delegate> = unsafe { msg_send![super(this), init] };
        unsafe {
            controller.addScriptMessageHandler_name(
                ProtocolObject::from_ref(&*delegate),
                &NSString::from_str("mica"),
            );
        }

        let web = unsafe { WKWebView::initWithFrame_configuration(mtm.alloc(), frame, &config) };
        unsafe { web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
        if hidden_test(&options) {
            // Test windows are never on screen, so WebKit would treat the page as hidden and stop
            // rendering. This private WKWebView setting (checked at runtime) keeps it rendering.
            let sel = objc2::sel!(_setWindowOcclusionDetectionEnabled:);
            if web.respondsToSelector(sel) {
                let _: () = unsafe { msg_send![&*web, _setWindowOcclusionDetectionEnabled: false] };
            } else {
                eprintln!("intro: occlusion setting unavailable; test pages stay hidden");
            }
        }
        window.setContentView(Some(&web));
        window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        *delegate.ivars().window.borrow_mut() = Some(window.clone());
        *delegate.ivars().webview.borrow_mut() = Some(web.clone());

        if hidden_test(&options) {
            window.setAlphaValue(1.0);
            window.setLevel(-2_147_483_630); // below the desktop picture
            window.setIgnoresMouseEvents(true);
            window.orderBack(None);
        } else {
            match options.frame {
                Some(f) => window.setFrame_display(f, false),
                None => window.center(),
            }
            window.makeKeyAndOrderFront(None);
        }

        // Fail closed: the page loads only after the block-everything-but-file rule list is active.
        let load_web = web.clone();
        let load_controller = controller.clone();
        let load_dir = dir.clone();
        let handler = RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
            let Some(list) = NonNull::new(list) else {
                let why = unsafe { error.as_ref() }
                    .map(|e| e.localizedDescription().to_string())
                    .unwrap_or_default();
                eprintln!("intro: could not compile the network block list ({why}); not loading");
                schedule_teardown();
                return;
            };
            unsafe {
                load_controller.addContentRuleList(list.as_ref());
                let page = NSURL::fileURLWithPath(&NSString::from_str(
                    &load_dir.join("welcome.html").to_string_lossy(),
                ));
                let root = NSURL::fileURLWithPath(&NSString::from_str(&load_dir.to_string_lossy()));
                load_web.loadFileURL_allowingReadAccessToURL(&page, &root);
            }
        });
        LIVE.with(|l| {
            *l.borrow_mut() = Some(Window {
                delegate,
                window,
                web,
            })
        });
        let Some(store) = (unsafe { WKContentRuleListStore::defaultStore(mtm) }) else {
            // Registered first so teardown can destroy the blank window.
            eprintln!("intro: no content rule list store; not loading");
            schedule_teardown();
            return Err(IntroError::NoRuleStore);
        };
        unsafe {
            store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                Some(&NSString::from_str("mica-intro-file-only")),
                Some(&NSString::from_str(BLOCK_ALL_BUT_FILE)),
                Some(&handler),
            );
        }
        Ok(())
    }

    /// Defer so the web view is not destroyed inside its own script-message callback.
    fn schedule_teardown() {
        let block = RcBlock::new(|_t: NonNull<NSTimer>| teardown());
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.05, false, &block) };
    }

    /// Destroy the web view, its handlers, rule lists and window so WebKit's helper processes exit.
    pub fn teardown() {
        let Some(live) = LIVE.with(|l| l.borrow_mut().take()) else {
            return;
        };
        let Window {
            delegate,
            window,
            web,
        } = live;
        let config = unsafe { web.configuration() };
        #[allow(deprecated)] // the pool is shared per app now; that is what we want to terminate
        let pool = unsafe { config.processPool() };
        let store = unsafe { config.websiteDataStore() };
        unsafe {
            web.stopLoading();
            let c = web.configuration().userContentController();
            c.removeScriptMessageHandlerForName(&NSString::from_str("mica"));
            c.removeAllUserScripts();
            c.removeAllContentRuleLists();
            web.setNavigationDelegate(None);
        }
        window.setDelegate(None);
        delegate.ivars().done.set(true);
        *delegate.ivars().window.borrow_mut() = None;
        *delegate.ivars().webview.borrow_mut() = None;
        window.setContentView(None);
        window.orderOut(None);
        window.close();
        // WebKit keeps idle helper processes alive for a while after the last web view is gone.
        // These two SPI calls (checked at runtime) end them now; Mica has no other web view, so the shared pool is only the intro.
        let pool_sel = objc2::sel!(_terminateAllWebContentProcesses);
        if pool.class().responds_to(pool_sel) {
            let _: () = unsafe { objc2::msg_send![&*pool, _terminateAllWebContentProcesses] };
        } else {
            eprintln!("intro: web content processes will exit on their own");
        }
        let net_sel = objc2::sel!(_terminateNetworkProcess);
        if store.class().responds_to(net_sel) {
            let _: () = unsafe { objc2::msg_send![&*store, _terminateNetworkProcess] };
        } else {
            eprintln!("intro: the network process will exit on its own");
        }
    }

    /// Snapshot the page to a PNG file (test harness).
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    pub fn snapshot_png(path: String) {
        with_live(|w| {
            let done = RcBlock::new(
                move |image: *mut objc2_app_kit::NSImage, _e: *mut NSError| {
                    let Some(image) = (unsafe { image.as_ref() }) else {
                        eprintln!("snapshot failed: {path}");
                        return;
                    };
                    let Some(tiff) = image.TIFFRepresentation() else {
                        return;
                    };
                    let Some(rep) = NSBitmapImageRep::imageRepWithData(&tiff) else {
                        return;
                    };
                    let png = unsafe {
                        rep.representationUsingType_properties(
                            NSBitmapImageFileType::PNG,
                            &NSDictionary::new(),
                        )
                    };
                    if let Some(png) = png
                        && let Err(e) = std::fs::write(&path, png.to_vec())
                    {
                        eprintln!("snapshot write failed: {e}");
                    }
                },
            );
            unsafe {
                w.web
                    .takeSnapshotWithConfiguration_completionHandler(None, &done)
            };
        });
    }

    /// Run a fixed script in the page; used only by the demo to step through scenes.
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    pub fn run_script(js: &str) {
        with_live(|w| {
            let report = RcBlock::new(
                |result: *mut objc2::runtime::AnyObject, error: *mut NSError| {
                    if let Some(e) = unsafe { error.as_ref() } {
                        eprintln!("script error: {}", e.localizedDescription());
                    } else if let Some(r) = unsafe { result.as_ref() } {
                        let d: Retained<NSString> = unsafe { msg_send![r, description] };
                        eprintln!("script result: {d}");
                    }
                },
            );
            unsafe {
                w.web
                    .evaluateJavaScript_completionHandler(&NSString::from_str(js), Some(&report))
            };
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sink::MemorySettings;

    fn finish(json: &str) -> Vec<(&'static str, String)> {
        match parse_message(json) {
            Ok(Message::Finish(p)) => p,
            other => panic!("expected finish, got {other:?}"),
        }
    }

    fn get<'a>(p: &'a [(&'static str, String)], k: &str) -> Option<&'a str> {
        p.iter().find(|(key, _)| *key == k).map(|(_, v)| v.as_str())
    }

    #[test]
    fn maps_a_full_finish_message() {
        let p = finish(
            r#"{"type":"finish","surface":"ice","colour":"ocean","sponsorblock":true,"suggestions":false}"#,
        );
        assert_eq!(get(&p, "look_surface"), Some("ice"));
        assert_eq!(get(&p, "look_colour"), Some("ocean"));
        assert_eq!(get(&p, "addon_sponsorblock"), Some("true"));
        assert_eq!(get(&p, "search_suggestions_online"), Some("false"));
        assert_eq!(get(&p, KEY_INTRO_DONE), Some("true"));
    }

    #[test]
    fn missing_and_bad_values_change_nothing() {
        let p = finish(r#"{"type":"finish","surface":"lava","colour":"red","sponsorblock":"yes"}"#);
        assert_eq!(p, [(KEY_INTRO_DONE, "true".to_owned())]);
    }

    #[test]
    fn the_page_hears_the_look_only_on_a_replay() {
        let s = MemorySettings::default();
        s.set("look_surface", "moon");
        s.set("addon_sponsorblock", "true");
        assert!(page_state(&s, false).contains(r#""surface":null"#));
        s.set(KEY_INTRO_DONE, "true");
        let state = page_state(&s, true);
        for part in [
            r#""surface":"moon""#,
            r#""sponsorblock":true"#,
            r#""mute":true"#,
        ] {
            assert!(state.contains(part), "{part} in {state}");
        }
    }

    #[test]
    fn parses_other_messages_and_rejects_garbage() {
        assert_eq!(
            parse_message(r#"{"type":"pickFile","source":"file"}"#),
            Ok(Message::PickFile)
        );
        assert_eq!(
            parse_message(r#"{"type":"importGoogle"}"#),
            Ok(Message::ImportGoogle)
        );
        assert_eq!(parse_message("nope"), Err(MessageError::Json));
        assert_eq!(
            parse_message(r#"{"type":"eval"}"#),
            Err(MessageError::UnknownType)
        );
    }

    #[test]
    fn first_launch_until_intro_done() {
        let s = MemorySettings::default();
        assert!(is_first_launch(&s));
        s.set(KEY_INTRO_DONE, "true");
        assert!(!is_first_launch(&s));
    }

    #[test]
    fn block_list_is_valid_json_with_file_exception() {
        let v: serde_json::Value = serde_json::from_str(BLOCK_ALL_BUT_FILE).unwrap();
        assert_eq!(v[0]["action"]["type"], "block");
        assert_eq!(v[1]["action"]["type"], "ignore-previous-rules");
    }
}
