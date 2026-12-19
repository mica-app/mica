//! One-time Google account import in a dedicated, non-persistent `WKWebView`.
//!
//! Opens Google Sign-In inside an isolated `NSWindow`, lets the user sign in to YouTube,
//! runs a read-only InnerTube browse script on demand, passes the extracted JSON to the caller,
//! and tears down the web view and its helper processes immediately afterwards.

/// Initial Google Sign-In URL that redirects to YouTube home after authentication.
pub const GOOGLE_SIGN_IN_URL: &str =
    "https://accounts.google.com/ServiceLogin?service=youtube&continue=https://www.youtube.com/";

/// Standard macOS Safari user-agent so Google Sign-In allows the embedded WebView.
const SAFARI_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15";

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
fn is_youtube_page(url: &str) -> bool {
    https_host(url).is_some_and(|host| host == "www.youtube.com" || host == "m.youtube.com")
}

/// JavaScript executed when the user clicks "Import from this account".
///
/// Extracts subscriptions (`FEchannels`), watch history (`FEhistory`), home feed and topics
/// (`FEwhat_to_watch`), and watch later (`VLWL`), then posts the JSON string (or `{error}`)
/// back to `window.webkit.messageHandlers.micaGoogleImport`.
/// The progress screen shown over the Google page while importing.
const PROGRESS_HTML: &str = include_str!("../resources/import/progress.html");

const EXTRACT_JS: &str = r#"(async () => {
  const post = (obj) => {
    try {
      window.webkit.messageHandlers.micaGoogleImport.postMessage(JSON.stringify(obj));
    } catch (_) {}
  };
  try {
    const host = (window.location.hostname || '').toLowerCase();
    if (host !== 'www.youtube.com' && host !== 'm.youtube.com') {
      post({ error: 'Open YouTube home first, then click Import.' });
      return;
    }

    const getCookie = (name) => {
      const m = document.cookie.match(new RegExp('(?:^|;\\s*)' + name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '=([^;]*)'));
      return m ? decodeURIComponent(m[1]) : null;
    };

    const sapisid = getCookie('SAPISID') || getCookie('__Secure-3PAPISID') || getCookie('__Secure-1PAPISID');
    if (!sapisid) {
      post({ error: 'Sign in to Google on YouTube first, then click Import.' });
      return;
    }

    const sha1Hex = async (text) => {
      const buf = new TextEncoder().encode(text);
      const digest = await crypto.subtle.digest('SHA-1', buf);
      return Array.from(new Uint8Array(digest)).map((b) => b.toString(16).padStart(2, '0')).join('');
    };

    const makeAuth = async () => {
      const ts = Math.floor(Date.now() / 1000);
      const hash = await sha1Hex(ts + ' ' + sapisid + ' https://www.youtube.com');
      return 'SAPISIDHASH ' + ts + '_' + hash;
    };

    let ytcfg = window.ytcfg;
    let context = ytcfg && typeof ytcfg.get === 'function' ? ytcfg.get('INNERTUBE_CONTEXT') : null;
    let apiKey = ytcfg && typeof ytcfg.get === 'function' ? ytcfg.get('INNERTUBE_API_KEY') : null;
    let clientName = ytcfg && typeof ytcfg.get === 'function' ? ytcfg.get('INNERTUBE_CLIENT_NAME') : null;
    let clientVersion = ytcfg && typeof ytcfg.get === 'function' ? ytcfg.get('INNERTUBE_CLIENT_VERSION') : null;

    if (!context || !apiKey) {
      const res = await fetch('https://www.youtube.com/', { credentials: 'include' });
      const html = await res.text();
      if (!apiKey) {
        const km = html.match(/"INNERTUBE_API_KEY":"([^"]+)"/);
        if (km) apiKey = km[1];
      }
      if (!context) {
        const cm = html.match(/"INNERTUBE_CONTEXT":(\{.*?\}),"INNERTUBE_/);
        if (cm) {
          try { context = JSON.parse(cm[1]); } catch (_) {}
        }
      }
      if (!clientVersion && context && context.client && context.client.clientVersion) {
        clientVersion = context.client.clientVersion;
      }
    }

    if (!context || !apiKey) {
      post({ error: 'Open YouTube home first, then click Import.' });
      return;
    }

    context = JSON.parse(JSON.stringify(context));
    context.client = Object.assign({}, context.client, { hl: 'en' });
    const auth = await makeAuth();
    const browse = async (body) => {
      const url = 'https://www.youtube.com/youtubei/v1/browse?prettyPrint=false&key=' + encodeURIComponent(apiKey);
      const headers = {
        'Content-Type': 'application/json',
        'Authorization': auth,
        'X-Origin': 'https://www.youtube.com',
        'X-Goog-AuthUser': '0',
        'X-YouTube-Client-Name': String(clientName || '1'),
        'X-YouTube-Client-Version': String(clientVersion || (context.client && context.client.clientVersion) || '2.20250101.00.00'),
      };
      const res = await fetch(url, {
        method: 'POST',
        credentials: 'include',
        headers,
        body: JSON.stringify(Object.assign({ context }, body)),
      });
      if (!res.ok) {
        throw new Error('YouTube returned HTTP ' + res.status);
      }
      return res.json();
    };

    const textOf = (node) => {
      if (!node) return '';
      if (typeof node === 'string') return node;
      if (typeof node.simpleText === 'string') return node.simpleText;
      if (Array.isArray(node.runs)) return node.runs.map((r) => (r && r.text) || '').join('');
      return '';
    };

    const parseDuration = (str) => {
      if (!str || typeof str !== 'string') return null;
      const parts = str.trim().split(':').map((p) => Number(p));
      if (!parts.length || parts.some((n) => !Number.isFinite(n) || n < 0)) return null;
      return parts.reduce((acc, n) => acc * 60 + n, 0);
    };

    const walk = (root, visit) => {
      const stack = [root];
      while (stack.length) {
        const cur = stack.pop();
        if (!cur || typeof cur !== 'object') continue;
        visit(cur);
        if (Array.isArray(cur)) {
          for (let i = cur.length - 1; i >= 0; i--) stack.push(cur[i]);
        } else {
          const vals = Object.values(cur);
          for (let i = vals.length - 1; i >= 0; i--) stack.push(vals[i]);
        }
      }
    };

    const nextContinuation = (data) => {
      let token = null;
      walk(data, (o) => {
        if (token) return;
        const c = o.continuationItemRenderer;
        if (c && c.continuationEndpoint && c.continuationEndpoint.continuationCommand && typeof c.continuationEndpoint.continuationCommand.token === 'string') {
          token = c.continuationEndpoint.continuationCommand.token;
        }
      });
      return token;
    };

    const bestThumb = (thumbs) => {
      if (!thumbs || !Array.isArray(thumbs.thumbnails) || !thumbs.thumbnails.length) return '';
      const last = thumbs.thumbnails[thumbs.thumbnails.length - 1];
      let url = (last && last.url) || '';
      if (url.startsWith('//')) url = 'https:' + url;
      return url;
    };

    const channelInfoFromVideo = (v) => {
      let channel_id = '';
      let channel_title = '';
      const owner = v.ownerText || v.longBylineText || v.shortBylineText;
      if (owner) {
        channel_title = textOf(owner);
        const run = Array.isArray(owner.runs) ? owner.runs[0] : null;
        const browseEp = run && run.navigationEndpoint && run.navigationEndpoint.browseEndpoint;
        if (browseEp && typeof browseEp.browseId === 'string') {
          channel_id = browseEp.browseId;
        }
      }
      return { channel_id, channel_title };
    };

    // YouTube's newer layout: a lockup whose channel link and duration sit in nested parts.
    const videoFromLockup = (l) => {
      if (!l || typeof l.contentId !== 'string' || !/^[A-Za-z0-9_-]{11}$/.test(l.contentId)) return null;
      if (l.contentType && l.contentType !== 'LOCKUP_CONTENT_TYPE_VIDEO') return null;
      const meta = l.metadata && l.metadata.lockupMetadataViewModel;
      const title = meta && meta.title && meta.title.content;
      if (!title) return null;
      let channel_id = '';
      let channel_title = '';
      let duration_s = null;
      walk(meta, (o) => {
        if (channel_id || !o.text || !Array.isArray(o.text.commandRuns)) return;
        for (const run of o.text.commandRuns) {
          const be = run && run.onTap && run.onTap.innertubeCommand && run.onTap.innertubeCommand.browseEndpoint;
          if (be && typeof be.browseId === 'string' && be.browseId.startsWith('UC')) {
            channel_id = be.browseId;
            channel_title = o.text.content || '';
            return;
          }
        }
      });
      // In history the channel is often plain text, not a link: then it is the first part
      // of the first metadata row.
      if (!channel_title) {
        const rows = meta && meta.metadata && meta.metadata.contentMetadataViewModel
          && meta.metadata.contentMetadataViewModel.metadataRows;
        const part = Array.isArray(rows) && rows[0] && Array.isArray(rows[0].metadataParts) && rows[0].metadataParts[0];
        const text = part && part.text && part.text.content;
        if (typeof text === 'string' && text.trim() && !/\b(views?|watching|ago)\b/i.test(text)) {
          channel_title = text.trim();
        }
      }
      walk(l.contentImage, (o) => {
        if (duration_s === null && o.thumbnailBadgeViewModel && typeof o.thumbnailBadgeViewModel.text === 'string') {
          duration_s = parseDuration(o.thumbnailBadgeViewModel.text);
        }
      });
      let avatar_url = '';
      walk(meta && meta.image, (o) => {
        if (avatar_url || !o.avatarViewModel) return;
        const src = o.avatarViewModel.image && o.avatarViewModel.image.sources;
        if (Array.isArray(src) && src.length) avatar_url = src[src.length - 1].url || '';
      });
      return { id: l.contentId, title, channel_id, channel_title, duration_s, is_short: false, avatar_url };
    };

    const videoFromShort = (o) => {
      const r = o.reelItemRenderer;
      if (r && typeof r.videoId === 'string') {
        const title = textOf(r.headline) || textOf(r.accessibility && r.accessibility.accessibilityData && r.accessibility.accessibilityData.label);
        return title ? { id: r.videoId, title, channel_id: '', channel_title: '', duration_s: null, is_short: true } : null;
      }
      const s = o.shortsLockupViewModel;
      const ep = s && s.onTap && s.onTap.innertubeCommand && s.onTap.innertubeCommand.reelWatchEndpoint;
      if (ep && typeof ep.videoId === 'string') {
        const pm = s.overlayMetadata && s.overlayMetadata.primaryText;
        const title = (pm && pm.content) || s.accessibilityText || '';
        return title ? { id: ep.videoId, title, channel_id: '', channel_title: '', duration_s: null, is_short: true } : null;
      }
      return null;
    };

    // Any video item in a browse response, old layout, new layout or Short.
    const videoFromAny = (o) => {
      const v = o.videoRenderer || o.playlistVideoRenderer || o.compactVideoRenderer;
      if (v) return videoFromRenderer(v);
      if (o.lockupViewModel) return videoFromLockup(o.lockupViewModel);
      return videoFromShort(o);
    };

    const videoFromRenderer = (v) => {
      if (!v || typeof v.videoId !== 'string' || !v.videoId) return null;
      const title = textOf(v.title);
      if (!title) return null;
      const { channel_id, channel_title } = channelInfoFromVideo(v);
      const durText = textOf(v.lengthText);
      const durSec = v.lengthSeconds ? Number(v.lengthSeconds) : parseDuration(durText);
      return {
        id: v.videoId,
        title,
        channel_id,
        channel_title,
        duration_s: Number.isFinite(durSec) ? durSec : null,
        is_short: false,
        avatar_url: bestThumb(
          v.channelThumbnailSupportedRenderers
            && v.channelThumbnailSupportedRenderers.channelThumbnailWithLinkRenderer
            && v.channelThumbnailSupportedRenderers.channelThumbnailWithLinkRenderer.thumbnail,
        ),
      };
    };

    const channels = [];
    const seenChannels = new Set();
    const collectChannels = (data) => {
      walk(data, (o) => {
        const r = o.channelRenderer || o.gridChannelRenderer || o.compactChannelRenderer;
        if (!r || typeof r.channelId !== 'string' || !r.channelId) return;
        if (seenChannels.has(r.channelId)) return;
        seenChannels.add(r.channelId);
        let handle = '';
        const nav = r.navigationEndpoint && r.navigationEndpoint.browseEndpoint;
        if (nav && typeof nav.canonicalBaseUrl === 'string') {
          handle = nav.canonicalBaseUrl.replace(/^\//, '');
        }
        channels.push({
          id: r.channelId,
          title: textOf(r.title),
          handle,
          avatar_url: bestThumb(r.thumbnail),
        });
      });
    };

    const collectVideos = (data, out, seen) => {
      walk(data, (o) => {
        const item = videoFromAny(o);
        if (!item || seen.has(item.id)) return;
        seen.add(item.id);
        out.push(item);
      });
    };

    // History sections are headed "Today", "Yesterday", "Monday", "Dec 12" or "Dec 12, 2024".
    const DAY = 86400000;
    const startOfToday = () => { const d = new Date(); d.setHours(0, 0, 0, 0); return d.getTime(); };
    const dayOf = (label) => {
      const t = (label || '').trim();
      if (!t) return null;
      const today = startOfToday();
      if (/^today$/i.test(t)) return today;
      if (/^yesterday$/i.test(t)) return today - DAY;
      const wd = ['sunday', 'monday', 'tuesday', 'wednesday', 'thursday', 'friday', 'saturday'].indexOf(t.toLowerCase());
      if (wd >= 0) {
        const back = ((new Date(today).getDay() - wd) + 7) % 7 || 7;
        return today - back * DAY;
      }
      const year = new Date(today).getFullYear();
      let ms = Date.parse(/\d{4}/.test(t) ? t : t + ', ' + year);
      if (!Number.isFinite(ms)) return null;
      if (ms > today + DAY) ms = Date.parse(t + ', ' + (year - 1));
      return Number.isFinite(ms) ? ms : null;
    };
    const sectionTitle = (sec) => {
      const h = sec && sec.header;
      if (!h) return '';
      return textOf(h.itemSectionHeaderRenderer && h.itemSectionHeaderRenderer.title)
        || (h.sectionHeaderViewModel && h.sectionHeaderViewModel.headline && h.sectionHeaderViewModel.headline.content)
        || '';
    };

    const fetchPages = async (browseId, maxPages, onPage) => {
      let data = await browse({ browseId });
      onPage(data);
      let cont = nextContinuation(data);
      for (let page = 1; page < maxPages && cont; page++) {
        data = await browse({ continuation: cont });
        if (onPage(data) === false) return;
        cont = nextContinuation(data);
      }
    };
    const progress = (text, more) => post(Object.assign({ progress: text }, more || {}));

    const history = [];
    const seenHistory = new Set();
    const watch_later = [];
    const seenWatchLater = new Set();
    const home_videos = [];
    const seenHome = new Set();
    const home_topics = [];
    const seenTopics = new Set();

    let anyOk = false;
    let firstError = null;
    const run = async (fn) => {
      try {
        await fn();
        anyOk = true;
      } catch (e) {
        if (!firstError) firstError = e;
      }
    };

    // Everything but history is read alongside it: history pages can only come one after
    // another (each names the next), so it sets the pace. Each part is saved as soon as it
    // is read (`batch`), so Home works within seconds and the rest of the history keeps
    // coming in the background.
    const others = Promise.all([
      run(() => fetchPages('FEchannels', 40, collectChannels)),
      run(() => fetchPages('FEwhat_to_watch', 4, (data) => {
        collectVideos(data, home_videos, seenHome);
        walk(data, (o) => {
          const chip = o.chipCloudChipRenderer;
          if (!chip) return;
          const label = textOf(chip.text).trim();
          if (label && !seenTopics.has(label)) {
            seenTopics.add(label);
            home_topics.push(label);
          }
        });
      })),
      run(() => fetchPages('VLWL', 50, (data) => collectVideos(data, watch_later, seenWatchLater))),
    ]).then(() => {
      post({ batch: true, announce: true, channels, watch_later, home_videos, home_topics });
      progress('Reading your history…', { subs: channels.length, recs: home_videos.length, wl: watch_later.length });
    });
    let sent = 0;
    // History, newest first, up to Mica's import limit. Each video gets its
    // section's day, spaced a minute apart so the order inside a day is kept.
    let day = null;
    let inDay = 0;
    let lastTs = Date.now();
    const seenAt = new Set();
    await run(() => fetchPages('FEhistory', 2000, (data) => {
      walk(data, (o) => {
        if (o.itemSectionRenderer) {
          const d = dayOf(sectionTitle(o.itemSectionRenderer));
          if (d !== null && d !== day) { day = d; inDay = 0; }
          return;
        }
        const v = videoFromAny(o);
        if (!v) return;
        let ts = day !== null ? day + Math.max(0, DAY - 60000 * (++inDay)) : lastTs - 60000;
        if (ts > lastTs) ts = lastTs - 1000;
        lastTs = ts;
        const key = v.id + '@' + Math.floor(ts / DAY);
        if (seenAt.has(key)) return;
        seenAt.add(key);
        history.push({
          video_id: v.id,
          title: v.title,
          channel_id: v.channel_id,
          channel_title: v.channel_title,
          watched_at_ms: ts,
          is_short: v.is_short,
        });
      });
      progress('Reading your history… ' + history.length.toLocaleString('en') + ' videos', {
        read: history.length,
        back: new Date(lastTs).toLocaleDateString('en', { month: 'long', year: 'numeric' }),
      });
      if (history.length - sent >= 400) {
        post({ batch: true, history: history.slice(sent) });
        sent = history.length;
      }
      return history.length < 200000;
    }));
    await others;

    if (!anyOk) {
      post({ error: String((firstError && firstError.message) || 'Failed to read YouTube data.') });
      return;
    }

    post({
      batch: true,
      last: true,
      history: history.slice(sent),
      summary: 'Your YouTube history is in Mica: ' + history.length.toLocaleString('en') + ' videos, '
        + channels.length.toLocaleString('en') + ' channels, ' + watch_later.length.toLocaleString('en') + ' in Watch later.',
    });
  } catch (err) {
    post({ error: String((err && err.message) || err || 'Import failed.') });
  }
})();"#;

#[cfg(target_os = "macos")]
pub use mac::show;
#[cfg(all(target_os = "macos", test))]
#[allow(unused_imports)]
pub use mac::{is_open, teardown};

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
                let js = NSString::from_str(EXTRACT_JS);
                unsafe { web.evaluateJavaScript_completionHandler(&js, None) };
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
