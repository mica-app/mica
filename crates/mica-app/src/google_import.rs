//! One-time Google account import in a dedicated, non-persistent `WKWebView`.
//!
//! Opens Google Sign-In inside an isolated `NSWindow`, lets the user sign in to YouTube,
//! runs a read-only InnerTube browse script on demand, passes the extracted JSON to the caller,
//! and tears down the web view and its helper processes immediately afterwards.

/// Initial Google Sign-In URL. It lands on the tiny `robots.txt` page after authentication,
/// so YouTube's full home page is never loaded.
// Sign-in lands where Google has always sent it; pressing Import moves to `EXTRACT_PAGE`.
pub const GOOGLE_SIGN_IN_URL: &str =
    "https://accounts.google.com/ServiceLogin?service=youtube&continue=https://www.youtube.com/";

/// Standard macOS Safari user-agent so Google Sign-In allows the embedded WebView.
pub(crate) const SAFARI_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15";

/// Returns the lowercased host for a valid `https://` URL with no userinfo and no port.
fn https_host(url: &str) -> Option<String> {
    let rest = if url.len() >= 8 && url[..8].eq_ignore_ascii_case("https://") {
        &url[8..]
    } else {
        return None;
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains(':')
        || authority.contains('\\')
    {
        return None;
    }
    let host = authority.to_ascii_lowercase();
    if host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return None;
    }
    Some(host)
}

fn is_cc(s: &str) -> bool {
    s.len() == 2 && s.bytes().all(|b| b.is_ascii_lowercase())
}

fn is_regional_google(host: &str) -> bool {
    let mut start = 0;
    loop {
        let tail = &host[start..];
        let matched = tail.strip_prefix("google.").is_some_and(|rest| {
            is_cc(rest)
                || rest.strip_prefix("co.").is_some_and(is_cc)
                || rest.strip_prefix("com.").is_some_and(is_cc)
        });
        if matched {
            return true;
        }
        let Some(dot) = tail.find('.') else {
            return false;
        };
        start += dot + 1;
    }
}

fn is_allowed_host(host: &str) -> bool {
    const DOMAINS: [&str; 7] = [
        "google.com",
        "youtube.com",
        "youtu.be",
        "googleusercontent.com",
        "gstatic.com",
        "ggpht.com",
        "ytimg.com",
    ];
    DOMAINS
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")))
        || is_regional_google(host)
}

/// True only for `https:` URLs to Google, YouTube, or supporting static Google domains
/// with no port, no userinfo, and no parser-confusion characters.
pub fn google_import_url_allowed(url: &str) -> bool {
    https_host(url).is_some_and(|host| is_allowed_host(&host))
}

/// True for URLs permitted inside subframes of the Google import flow:
/// `about:blank`, `about:srcdoc`, or an allowed `https:` Google/YouTube URL.
pub fn google_import_subframe_allowed(url: &str) -> bool {
    matches!(url, "about:blank" | "about:srcdoc") || google_import_url_allowed(url)
}

/// True when the URL is on `www.youtube.com` or `m.youtube.com` over HTTPS without port/userinfo.
pub(crate) fn is_youtube_page(url: &str) -> bool {
    https_host(url).is_some_and(|host| host == "www.youtube.com" || host == "m.youtube.com")
}

/// JavaScript executed when the user clicks "Import from this account".
///
/// Extracts subscriptions (`FEchannels`), watch history (`FEhistory`), home feed and topics
/// (`FEwhat_to_watch`), and watch later (`VLWL`), then posts the JSON string (or `{error}`)
/// back to `window.webkit.messageHandlers.micaGoogleImport`.
/// The tiny page the import script runs on: same site as YouTube, so its requests carry
/// the sign-in, but with nothing to render.
const EXTRACT_PAGE: &str = "https://www.youtube.com/robots.txt";

/// The progress screen shown over the Google page while importing.
const PROGRESS_HTML: &str = include_str!("../resources/import/progress.html");

pub(crate) const EXTRACT_JS: &str = include_str!("../resources/import/extract.js");

#[cfg(all(target_os = "macos", test))]
#[allow(unused_imports)]
pub use mac::teardown;
#[cfg(target_os = "macos")]
pub use mac::{is_open, show};

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::ptr::NonNull;
    use std::rc::Rc;

    use block2::{DynBlock, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, ProtocolObject};
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSAttributedStringNSStringDrawing, NSAutoresizingMaskOptions, NSBackingStoreType, NSButton,
        NSLineBreakMode, NSTextField, NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
    };
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_foundation::{
        NSError, NSNotification, NSNumber, NSObject, NSObjectProtocol, NSString, NSTimer, NSURL,
        NSURLRequest,
    };
    use objc2_web_kit::{
        WKNavigation, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate,
        WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebView,
        WKWebViewConfiguration, WKWebsiteDataStore,
    };

    const STATUS_DEFAULT: &str =
        "Sign in to Google, then click Import. Your login is cleared right after.";
    const STATUS_IMPORTING: &str = "Importing your YouTube data…";
    const STATUS_READY: &str =
        "When you're signed in to YouTube, click Import. Your login is cleared right after.";

    const HANDLER_NAME: &str = "micaGoogleImport";

    struct Ivars {
        on_imported: Rc<dyn Fn(String)>,
        window: RefCell<Option<Retained<NSWindow>>>,
        webview: RefCell<Option<Retained<WKWebView>>>,
        status_label: RefCell<Option<Retained<NSTextField>>>,
        import_button: RefCell<Option<Retained<NSButton>>>,
        importing: Cell<bool>,
        /// The window was hidden while the rest of the history keeps loading.
        hidden: Cell<bool>,
        /// The progress screen over the Google page while importing.
        overlay: RefCell<Option<Retained<WKWebView>>>,
        done: Cell<bool>,
        /// Import was pressed: the script runs once the tiny page below has loaded.
        pending_extract: Cell<bool>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "MicaGoogleImportDelegate"]
        #[ivars = Ivars]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl WKScriptMessageHandler for Delegate {
            #[unsafe(method(userContentController:didReceiveScriptMessage:))]
            fn did_receive(&self, _c: &WKUserContentController, message: &WKScriptMessage) {
                let body = unsafe { message.body() };
                let Some(json) = body.downcast_ref::<NSString>() else {
                    self.import_failed("Import returned an unexpected response.");
                    return;
                };
                self.handle_message(json.to_string());
            }
        }

        unsafe impl WKNavigationDelegate for Delegate {
            #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
            fn decide(
                &self,
                web_view: &WKWebView,
                action: &WKNavigationAction,
                handler: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
            ) {
                let target_frame = unsafe { action.targetFrame() };
                let is_popup = target_frame.is_none();
                let is_main = target_frame
                    .as_ref()
                    .is_none_or(|f| unsafe { f.isMainFrame() });
                let req = unsafe { action.request() };
                let url = req
                    .URL()
                    .and_then(|u| u.absoluteString())
                    .map(|s| s.to_string())
                    .unwrap_or_default();

                let policy = if is_main {
                    let allowed = google_import_url_allowed(&url);
                    if is_popup && allowed {
                        unsafe {
                            let _ = web_view.loadRequest(&req);
                        }
                        WKNavigationActionPolicy::Cancel
                    } else if allowed {
                        WKNavigationActionPolicy::Allow
                    } else {
                        WKNavigationActionPolicy::Cancel
                    }
                } else if google_import_subframe_allowed(&url) {
                    WKNavigationActionPolicy::Allow
                } else {
                    WKNavigationActionPolicy::Cancel
                };
                handler.call((policy,));
            }

            #[unsafe(method(webView:didCommitNavigation:))]
            fn did_commit(&self, web_view: &WKWebView, _n: Option<&WKNavigation>) {
                self.sync_navigation_state(web_view);
            }

            #[unsafe(method(webView:didFinishNavigation:))]
            fn did_finish(&self, web_view: &WKWebView, _n: Option<&WKNavigation>) {
                if self.ivars().pending_extract.get() {
                    let on_page = unsafe { web_view.URL() }
                        .and_then(|u| u.absoluteString())
                        .is_some_and(|s| s.to_string() == EXTRACT_PAGE);
                    if on_page {
                        self.ivars().pending_extract.set(false);
                        let js = NSString::from_str(EXTRACT_JS);
                        unsafe { web_view.evaluateJavaScript_completionHandler(&js, None) };
                    }
                    return;
                }
                self.sync_navigation_state(web_view);
            }

            #[unsafe(method(webView:didFailNavigation:withError:))]
            fn did_fail(&self, _w: &WKWebView, _n: Option<&WKNavigation>, error: &NSError) {
                if error.code() == -999 {
                    return;
                }
                let desc = error.localizedDescription();
                eprintln!("google_import: navigation failed: {desc}");
                self.set_status(&format!("Could not load Google Sign-In: {desc}"));
            }

            #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
            fn did_fail_provisional(
                &self,
                _w: &WKWebView,
                _n: Option<&WKNavigation>,
                error: &NSError,
            ) {
                if error.code() == -999 {
                    return;
                }
                let desc = error.localizedDescription();
                eprintln!("google_import: provisional navigation failed: {desc}");
                self.set_status(&format!("Could not load Google Sign-In: {desc}"));
            }
        }

        unsafe impl NSWindowDelegate for Delegate {
            #[unsafe(method(windowWillClose:))]
            fn will_close(&self, _n: &NSNotification) {
                if !self.ivars().done.replace(true) {
                    schedule_teardown();
                }
            }
        }

        impl Delegate {
            #[unsafe(method(importClicked:))]
            fn import_clicked(&self, _sender: Option<&NSObject>) {
                if self.ivars().importing.get() || self.ivars().done.get() {
                    return;
                }
                let Some(web) = self.ivars().webview.borrow().clone() else {
                    return;
                };
                self.ivars().importing.set(true);
                self.set_import_enabled(false);
                self.set_status(STATUS_IMPORTING);
                self.show_overlay();
                // The progress screen covers the page, so the heavy YouTube page is not
                // needed: a tiny page on the same site gives the script its origin and
                // cookies, and WebKit stays small. The script runs once it has loaded.
                self.ivars().pending_extract.set(true);
                if let Some(url) = NSURL::URLWithString(&NSString::from_str(EXTRACT_PAGE)) {
                    unsafe {
                        let _ = web.loadRequest(&NSURLRequest::requestWithURL(&url));
                    }
                }
            }

            #[unsafe(method(cancelClicked:))]
            fn cancel_clicked(&self, _sender: Option<&NSObject>) {
                teardown();
            }
        }
    );

    fn style_import_button(btn: &NSButton, enabled: bool) {
        let pal = crate::theme::pal();
        let (fg, bg) = if enabled {
            (pal.bg, pal.ink)
        } else {
            (pal.mute, pal.soft)
        };
        btn.setAlphaValue(1.0);
        btn.setEnabled(enabled);
        btn.setAttributedTitle(&crate::ui::attributed(
            "Import from this account",
            14.0,
            true,
            fg,
        ));
        if let Some(l) = btn.layer() {
            l.setBackgroundColor(Some(&crate::theme::color(bg).CGColor()));
        }
    }

    impl Delegate {
        /// Cover the Google page with the progress screen (embedded HTML, no network).
        fn show_overlay(&self) {
            let Some(window) = self.ivars().window.borrow().clone() else {
                return;
            };
            let Some(content) = window.contentView() else {
                return;
            };
            let mtm = self.mtm();
            let config = unsafe { WKWebViewConfiguration::new(mtm) };
            unsafe {
                config.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
                config.userContentController().addScriptMessageHandler_name(
                    ProtocolObject::from_ref(self),
                    &NSString::from_str(HANDLER_NAME),
                );
            }
            let view = unsafe {
                WKWebView::initWithFrame_configuration(mtm.alloc(), content.bounds(), &config)
            };
            view.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            unsafe {
                let _ = view.loadHTMLString_baseURL(&NSString::from_str(PROGRESS_HTML), None);
            }
            content.addSubview(&view);
            *self.ivars().overlay.borrow_mut() = Some(view);
        }

        /// Hand one progress or done message to the progress screen.
        fn push_overlay(&self, json: &str) {
            let Some(view) = self.ivars().overlay.borrow().clone() else {
                return;
            };
            let js = NSString::from_str(&format!("window.update && window.update({json})"));
            unsafe { view.evaluateJavaScript_completionHandler(&js, None) };
        }

        /// "Keep watching": the window goes, the reading goes on; the end is told in a toast.
        fn hide_window(&self) {
            self.ivars().hidden.set(true);
            if let Some(w) = self.ivars().window.borrow().as_ref() {
                w.orderOut(None);
            }
            crate::with_app(|d| {
                d.toast("Still reading your history in the background. Mica will tell you when it's done.")
            });
        }

        fn set_status(&self, text: &str) {
            if let Some(label) = self.ivars().status_label.borrow().as_ref() {
                label.setStringValue(&NSString::from_str(text));
            }
        }

        fn set_import_enabled(&self, enabled: bool) {
            if let Some(btn) = self.ivars().import_button.borrow().as_ref() {
                style_import_button(btn, enabled);
            }
        }

        fn sync_navigation_state(&self, web_view: &WKWebView) {
            if self.ivars().importing.get() || self.ivars().done.get() {
                return;
            }
            let on_youtube = unsafe { web_view.URL() }
                .and_then(|u| u.absoluteString())
                .is_some_and(|s| is_youtube_page(&s.to_string()));
            self.set_import_enabled(on_youtube);
            if on_youtube {
                self.set_status(STATUS_READY);
            }
        }

        /// The line on the done screen: keep this session in the Keychain, or not.
        fn keep_synced(&self, on: bool) {
            if !on {
                crate::ytsync::opt_out();
                return;
            }
            let Some(web) = self.ivars().webview.borrow().clone() else {
                return;
            };
            let store = unsafe { web.configuration().websiteDataStore().httpCookieStore() };
            crate::ytsync::cookies_of(&store, crate::ytsync::opt_in);
        }

        fn import_failed(&self, message: &str) {
            if let Some(o) = self.ivars().overlay.borrow_mut().take() {
                unsafe {
                    o.configuration()
                        .userContentController()
                        .removeScriptMessageHandlerForName(&NSString::from_str(HANDLER_NAME));
                }
                o.removeFromSuperview();
            }
            if self.ivars().hidden.replace(false) {
                crate::with_app(|d| d.toast(&format!("The history import stopped: {message}")));
            }
            self.ivars().importing.set(false);
            self.set_status(message);
            self.set_import_enabled(true);
        }

        fn handle_message(&self, json: String) {
            // Only our own script, started by the Import button, may answer; pages on the
            // allowed hosts can post to the handler too.
            if !self.ivars().importing.get() {
                return;
            }
            let parsed = serde_json::from_str::<serde_json::Value>(&json).ok();
            // The progress screen's buttons, also once the import is done.
            match parsed
                .as_ref()
                .and_then(|v| v.get("ui"))
                .and_then(|e| e.as_str())
            {
                Some("hide") => return self.hide_window(),
                Some("close") => return schedule_teardown(),
                // Only the done screen's own line may keep the sign-in.
                Some("keep_sync") if self.ivars().done.get() => {
                    let on = parsed
                        .as_ref()
                        .and_then(|v| v.get("on"))
                        .and_then(serde_json::Value::as_bool)
                        == Some(true);
                    return self.keep_synced(on);
                }
                _ => {}
            }
            if self.ivars().done.get() {
                return;
            }
            if let Some(value) = parsed {
                if let Some(err) = value.get("error").and_then(|e| e.as_str()) {
                    self.import_failed(err);
                    return;
                }
                if let Some(text) = value.get("progress").and_then(|e| e.as_str()) {
                    self.set_status(text);
                    self.push_overlay(&json);
                    return;
                }
                if value.get("batch").and_then(serde_json::Value::as_bool) == Some(true) {
                    let last = value.get("last").and_then(serde_json::Value::as_bool) == Some(true);
                    let summary = value
                        .get("summary")
                        .and_then(|s| s.as_str())
                        .map(str::to_owned);
                    let on_imported = self.ivars().on_imported.clone();
                    on_imported(json);
                    if last {
                        self.ivars().done.set(true);
                        let summary = summary.unwrap_or_default();
                        if self.ivars().hidden.get() || self.ivars().overlay.borrow().is_none() {
                            if !summary.is_empty() {
                                crate::with_app(|d| d.toast(&summary));
                            }
                            schedule_teardown();
                        } else {
                            let done = serde_json::json!({ "done": true, "summary": summary });
                            self.push_overlay(&done.to_string());
                        }
                    }
                    return;
                }
            }
            self.ivars().done.set(true);
            let on_imported = self.ivars().on_imported.clone();
            on_imported(json);
            schedule_teardown();
        }
    }

    struct Window {
        delegate: Retained<Delegate>,
        window: Retained<NSWindow>,
        web: Retained<WKWebView>,
    }

    thread_local! {
        static LIVE: RefCell<Option<Window>> = const { RefCell::new(None) };
    }

    /// True while the Google import window exists.
    pub fn is_open() -> bool {
        LIVE.with(|l| l.borrow().is_some())
    }

    /// Open the Google account import window. Does nothing if it is already open.
    pub fn show(mtm: MainThreadMarker, on_imported: Rc<dyn Fn(String)>) {
        if is_open() {
            return;
        }

        const WIDTH: f64 = 980.0;
        const HEIGHT: f64 = 700.0;
        const BAR_HEIGHT: f64 = 56.0;

        let pal = crate::theme::pal();
        let content_rect = CGRect::new(CGPoint::ZERO, CGSize::new(WIDTH, HEIGHT));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                content_rect,
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Resizable
                    | NSWindowStyleMask::FullSizeContentView,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str("Import from Google account"));
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(objc2_app_kit::NSWindowTitleVisibility::Hidden);
        window.setBackgroundColor(Some(&crate::theme::color(pal.bg)));
        window.setContentMinSize(CGSize::new(680.0, 500.0));

        let container = NSView::initWithFrame(mtm.alloc(), content_rect);
        container.setWantsLayer(true);
        if let Some(l) = container.layer() {
            l.setBackgroundColor(Some(&crate::theme::color(pal.bg).CGColor()));
        }
        container.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );

        let top_bar = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(0.0, HEIGHT - BAR_HEIGHT),
                CGSize::new(WIDTH, BAR_HEIGHT),
            ),
        );
        top_bar.setWantsLayer(true);
        if let Some(l) = top_bar.layer() {
            l.setBackgroundColor(Some(&crate::theme::color(pal.bg).CGColor()));
        }
        top_bar.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin,
        );

        let hairline = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(WIDTH, 1.0)),
        );
        hairline.setWantsLayer(true);
        if let Some(l) = hairline.layer() {
            l.setBackgroundColor(Some(&crate::theme::color(pal.line).CGColor()));
        }
        hairline.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        top_bar.addSubview(&hairline);

        let this = mtm.alloc::<Delegate>().set_ivars(Ivars {
            on_imported,
            window: RefCell::new(None),
            webview: RefCell::new(None),
            status_label: RefCell::new(None),
            import_button: RefCell::new(None),
            importing: Cell::new(false),
            hidden: Cell::new(false),
            overlay: RefCell::new(None),
            done: Cell::new(false),
            pending_extract: Cell::new(false),
        });
        let delegate: Retained<Delegate> = unsafe { msg_send![super(this), init] };

        let target: &AnyObject = delegate.as_ref();
        let cancel_btn =
            crate::ui::pill_button(mtm, "Cancel", Some(target), sel!(cancelClicked:), false);
        cancel_btn.setKeyEquivalent(&NSString::from_str("\u{1b}"));
        let cancel_w = (cancel_btn.attributedTitle().size().width.ceil() + 32.0).max(80.0);
        cancel_btn.setFrame(CGRect::new(
            CGPoint::new(WIDTH - cancel_w - 16.0, 10.0),
            CGSize::new(cancel_w, 36.0),
        ));
        cancel_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);

        let import_btn = crate::ui::pill_button(
            mtm,
            "Import from this account",
            Some(target),
            sel!(importClicked:),
            true,
        );
        style_import_button(&import_btn, false);
        let import_w = (import_btn.attributedTitle().size().width.ceil() + 32.0).max(196.0);
        import_btn.setFrame(CGRect::new(
            CGPoint::new(WIDTH - cancel_w - 16.0 - 10.0 - import_w, 10.0),
            CGSize::new(import_w, 36.0),
        ));
        import_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);

        let status = NSTextField::labelWithString(&NSString::from_str(STATUS_DEFAULT), mtm);
        status.setFont(Some(&crate::fonts::font(13.0, false)));
        status.setTextColor(Some(&crate::theme::color(pal.mute)));
        status.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        status.setMaximumNumberOfLines(1);
        let left_x = 84.0;
        let right_reserved = cancel_w + import_w + 42.0;
        status.setFrame(CGRect::new(
            CGPoint::new(left_x, 18.0),
            CGSize::new((WIDTH - left_x - right_reserved).max(120.0), 20.0),
        ));
        status.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);

        top_bar.addSubview(&status);
        top_bar.addSubview(&import_btn);
        top_bar.addSubview(&cancel_btn);

        let config = unsafe { WKWebViewConfiguration::new(mtm) };
        unsafe {
            config.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
            // Keep reading at full speed once the window is hidden.
            config
                .preferences()
                .setInactiveSchedulingPolicy(objc2_web_kit::WKInactiveSchedulingPolicy::None);
        }
        let controller = unsafe { config.userContentController() };
        unsafe {
            controller.addScriptMessageHandler_name(
                ProtocolObject::from_ref(&*delegate),
                &NSString::from_str(HANDLER_NAME),
            );
        }

        let web_frame = CGRect::new(CGPoint::ZERO, CGSize::new(WIDTH, HEIGHT - BAR_HEIGHT));
        let web =
            unsafe { WKWebView::initWithFrame_configuration(mtm.alloc(), web_frame, &config) };
        web.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        unsafe {
            let no = NSNumber::new_bool(false);
            let _: () =
                msg_send![&*web, setValue: &*no, forKey: &*NSString::from_str("drawsBackground")];
            web.setCustomUserAgent(Some(&NSString::from_str(SAFARI_USER_AGENT)));
            web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        }

        container.addSubview(&web);
        container.addSubview(&top_bar);
        window.setContentView(Some(&container));
        window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

        *delegate.ivars().window.borrow_mut() = Some(window.clone());
        *delegate.ivars().webview.borrow_mut() = Some(web.clone());
        *delegate.ivars().status_label.borrow_mut() = Some(status);
        *delegate.ivars().import_button.borrow_mut() = Some(import_btn);

        if let Some(url) = NSURL::URLWithString(&NSString::from_str(GOOGLE_SIGN_IN_URL)) {
            let req = NSURLRequest::requestWithURL(&url);
            unsafe {
                let _ = web.loadRequest(&req);
            }
        }

        LIVE.with(|l| {
            *l.borrow_mut() = Some(Window {
                delegate,
                window: window.clone(),
                web,
            });
        });

        window.center();
        window.makeKeyAndOrderFront(None);
    }

    /// Defer teardown so the web view is not destroyed inside its own script-message callback.
    fn schedule_teardown() {
        let block = RcBlock::new(|_t: NonNull<NSTimer>| teardown());
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.05, false, &block) };
    }

    /// Destroy the web view, handlers, window, and terminate WebKit helper processes.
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
        #[allow(deprecated)]
        let pool = unsafe { config.processPool() };
        let store = unsafe { config.websiteDataStore() };
        unsafe {
            web.stopLoading();
            let c = config.userContentController();
            c.removeScriptMessageHandlerForName(&NSString::from_str(HANDLER_NAME));
            c.removeAllUserScripts();
            c.removeAllContentRuleLists();
            web.setNavigationDelegate(None);
        }
        window.setDelegate(None);
        if let Some(o) = delegate.ivars().overlay.borrow_mut().take() {
            unsafe {
                o.configuration()
                    .userContentController()
                    .removeScriptMessageHandlerForName(&NSString::from_str(HANDLER_NAME));
            }
            o.removeFromSuperview();
        }
        delegate.ivars().done.set(true);
        *delegate.ivars().window.borrow_mut() = None;
        *delegate.ivars().webview.borrow_mut() = None;
        *delegate.ivars().status_label.borrow_mut() = None;
        *delegate.ivars().import_button.borrow_mut() = None;
        window.setContentView(None);
        window.orderOut(None);
        window.close();

        let pool_sel = sel!(_terminateAllWebContentProcesses);
        if pool.class().responds_to(pool_sel) {
            let _: () = unsafe { msg_send![&*pool, _terminateAllWebContentProcesses] };
        }
        let net_sel = sel!(_terminateNetworkProcess);
        if store.class().responds_to(net_sel) {
            let _: () = unsafe { msg_send![&*store, _terminateNetworkProcess] };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_google_and_youtube_https_urls() {
        for url in [
            GOOGLE_SIGN_IN_URL,
            "https://accounts.google.com/o/oauth2/auth",
            "https://accounts.google.co.in/ServiceLogin",
            "https://www.google.co.uk/",
            "https://accounts.google.de/",
            "https://consent.google.com.au/",
            "https://accounts.youtube.com/accounts/SetSID",
            "https://consent.youtube.com/m",
            "https://consent.google.com/",
            "https://myaccount.google.com/",
            "https://gds.google.com/web/landing",
            "https://ogs.google.com/",
            "https://ssl.gstatic.com/accounts/static/k.js",
            "https://www.youtube.com/",
            "https://m.youtube.com/feed/subscriptions",
            "https://youtu.be/dQw4w9WgXcQ",
            "https://lh3.googleusercontent.com/a/avatar",
            "https://yt3.ggpht.com/ytc/avatar",
            "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg",
            "https://google.com",
            "https://youtube.com",
        ] {
            assert!(google_import_url_allowed(url), "expected allowed: {url}");
        }
        assert!(google_import_subframe_allowed("about:blank"));
        assert!(google_import_subframe_allowed("about:srcdoc"));
        assert!(google_import_subframe_allowed(
            "https://ssl.gstatic.com/x.js"
        ));
        assert!(!google_import_subframe_allowed("https://evil.com/"));
    }

    #[test]
    fn rejects_non_https_ports_userinfo_and_other_domains() {
        for url in [
            "http://accounts.google.com/",
            "http://www.youtube.com/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hi",
            "about:blank",
            "about:srcdoc",
            "https://evil.com/",
            "https://notgoogle.com/",
            "https://google.com.evil.com/",
            "https://google.co.in.evil.com/",
            "https://google.co.evil.com/",
            "https://mygoogle.co.in/",
            "https://youtube.com.attacker.io/watch",
            "https://accounts.google.com:8443/",
            "https://user:pass@accounts.google.com/",
            "https://evil.com@accounts.google.com/",
            "https://accounts.google.com\\@evil.com/",
            "https://.google.com/",
            "https://google.com./",
            "https://",
            "",
        ] {
            assert!(!google_import_url_allowed(url), "expected rejected: {url}");
        }
    }

    #[test]
    fn detects_youtube_pages_for_import_button() {
        assert!(is_youtube_page("https://www.youtube.com/"));
        assert!(is_youtube_page("https://m.youtube.com/feed/history"));
        assert!(!is_youtube_page("https://accounts.google.com/ServiceLogin"));
        assert!(!is_youtube_page("https://accounts.youtube.com/"));
        assert!(!is_youtube_page("http://www.youtube.com/"));
        assert!(!is_youtube_page("https://www.youtube.com:443/"));
    }
}
