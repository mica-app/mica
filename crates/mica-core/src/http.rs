//! The one HTTP client (technical plan §3, §11). Every request and every redirect goes
//! through [`Policy::allows`]: https only, default port, no userinfo, host on the list.
//! Add-on hosts are allowed only while that add-on is on. Redirects: at most 3 hops, each
//! to an allowed URL. Bodies are capped after decompression.

use reqwest::Url;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HttpError {
    /// The URL (or a redirect target) is not on the allowlist. No connection was made.
    #[error("untrusted url")]
    Untrusted,
    #[error("response too large")]
    TooLarge,
    #[error("rate limited (HTTP 429)")]
    RateLimited,
    #[error("http status {0}")]
    Status(u16),
    #[error("timeout")]
    Timeout,
    #[error("offline")]
    Offline,
    /// Never contains the URL: stream URLs carry signed parameters.
    #[error("network: {0}")]
    Network(String),
}

impl HttpError {
    fn from_reqwest(e: reqwest::Error) -> HttpError {
        let e = e.without_url();
        if e.is_redirect() {
            HttpError::Untrusted
        } else if e.is_timeout() {
            HttpError::Timeout
        } else if e.is_connect() {
            HttpError::Offline
        } else {
            HttpError::Network(e.to_string())
        }
    }
}

/// Body size caps (§11), counted after decompression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body {
    /// Innertube player and search JSON.
    Json,
    /// WEB browse / next responses (watch pages reach 2.5 MB).
    Feed,
    /// HLS playlists.
    Playlist,
    /// Signed rules files.
    Rules,
    /// Thumbnails and avatars.
    Image,
    /// Add-on JSON (SponsorBlock, RYD, DeArrow).
    Addon,
    /// The theme store's index and theme files (a theme file is capped at 64 KB itself).
    Themes,
    /// A Look's picture or its small preview (the picture is capped at 1.5 MB itself).
    ThemeImage,
}

impl Body {
    pub const fn cap(self) -> usize {
        const MB: usize = 1024 * 1024;
        match self {
            Body::Json => 2 * MB,
            Body::Feed => 4 * MB,
            Body::Playlist => MB,
            Body::Rules => 256 * 1024,
            Body::Image => 2 * MB,
            Body::Addon => 256 * 1024,
            Body::Themes => 128 * 1024,
            Body::ThemeImage => 1536 * 1024,
        }
    }
}

/// Features the user must switch on before their host is reachable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptIn {
    SponsorBlock,
    /// DeArrow titles: a short hash prefix of each video id.
    DeArrow,
    /// DeArrow pictures: the full video id of every card shown.
    DeArrowThumbs,
    /// Online search suggestions: sends what is typed to YouTube, so off by default.
    SearchSuggestions,
}

/// Hosts always allowed (§11 network destinations).
const HOSTS: &[&str] = &[
    "www.youtube.com",
    "youtubei.googleapis.com",
    "i.ytimg.com",
    "yt3.ggpht.com",
    // Channel avatars in WEB responses come from here as well.
    "yt3.googleusercontent.com",
];

/// The theme store's one place: this host, this path prefix, nothing else on it.
const THEME_HOST: &str = "raw.githubusercontent.com";
pub const THEME_PREFIX: &str = "/mica-app/mica/main/themes/";

#[derive(Debug, Default)]
pub struct Policy {
    sponsorblock: AtomicBool,
    dearrow: AtomicBool,
    dearrow_thumbs: AtomicBool,
    suggestions: AtomicBool,
    #[cfg(test)]
    loopback_ports: Vec<u16>,
}

impl Policy {
    fn flag(&self, a: OptIn) -> &AtomicBool {
        match a {
            OptIn::SponsorBlock => &self.sponsorblock,
            OptIn::DeArrow => &self.dearrow,
            OptIn::DeArrowThumbs => &self.dearrow_thumbs,
            OptIn::SearchSuggestions => &self.suggestions,
        }
    }

    pub fn set(&self, a: OptIn, on: bool) {
        self.flag(a).store(on, Ordering::Relaxed);
    }

    pub fn is_on(&self, a: OptIn) -> bool {
        self.flag(a).load(Ordering::Relaxed)
    }

    /// Call at launch and on every settings change: settings are the one place this
    /// state lives.
    pub fn follow(&self, s: &crate::Settings) {
        use crate::settings::{
            ClickbaitFilter, ClickbaitThumbs, SearchSuggestionsOnline, SponsorSkip,
        };
        self.set(OptIn::SponsorBlock, s.get::<SponsorSkip>());
        self.set(OptIn::DeArrow, s.get::<ClickbaitFilter>());
        self.set(OptIn::DeArrowThumbs, s.get::<ClickbaitThumbs>());
        self.set(OptIn::SearchSuggestions, s.get::<SearchSuggestionsOnline>());
    }

    fn host_ok(&self, h: &str) -> bool {
        HOSTS.contains(&h)
            || h.strip_suffix(".googlevideo.com")
                .is_some_and(|s| !s.is_empty() && s.split('.').all(|l| !l.is_empty()))
            || (h == "sponsor.ajay.app"
                && (self.is_on(OptIn::SponsorBlock) || self.is_on(OptIn::DeArrow)))
            || (h == "dearrow-thumb.ajay.app" && self.is_on(OptIn::DeArrowThumbs))
            || (h == "suggestqueries-clients6.youtube.com" && self.is_on(OptIn::SearchSuggestions))
    }

    pub fn allows(&self, u: &Url) -> bool {
        if !u.username().is_empty() || u.password().is_some() {
            return false;
        }
        #[cfg(test)]
        if u.scheme() == "http" {
            return u.host_str() == Some("127.0.0.1")
                && u.port().is_some_and(|p| self.loopback_ports.contains(&p));
        }
        u.scheme() == "https"
            && u.port().is_none()
            && u.host_str().is_some_and(|h| {
                self.host_ok(h)
                    || (h == THEME_HOST
                        && u.path().starts_with(THEME_PREFIX)
                        && !u.path().contains('%'))
            })
    }
}

const IMAGE_HOSTS: &[&str] = &[
    "i.ytimg.com",
    "yt3.ggpht.com",
    "yt3.googleusercontent.com",
    "dearrow-thumb.ajay.app",
];

impl Policy {
    /// `allows`, and the host is of the kind the client is for: pictures only for the
    /// picture client, add-on and page text only for the text client. A redirect from one
    /// kind to the other is refused before any connection to it.
    fn allows_kind(&self, u: &Url, image: bool) -> bool {
        self.allows(u)
            && (u.scheme() == "http"
                || u.host_str().is_some_and(|h| {
                    IMAGE_HOSTS.contains(&h) == image && !h.ends_with(".googlevideo.com")
                }))
    }
}

/// Whether `u` passes the allowlist with every add-on off (for URLs read from files).
pub fn url_allowed(u: &str) -> bool {
    Url::parse(u).is_ok_and(|u| Policy::default().allows(&u))
}

fn build_client(policy: &Arc<Policy>, image: bool) -> Result<reqwest::Client, HttpError> {
    let p = policy.clone();
    let redirects = reqwest::redirect::Policy::custom(move |a| {
        if a.previous().len() > 3 {
            a.error("too many redirects")
        } else if p.allows_kind(a.url(), image) {
            a.follow()
        } else {
            a.error("redirect to an untrusted url")
        }
    });
    reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(redirects)
        .pool_max_idle_per_host(1)
        .pool_idle_timeout(Duration::from_secs(30))
        .build()
        .map_err(HttpError::from_reqwest)
}

/// The system proxy (System Settings → Network) is honoured on purpose: people on school
/// or work networks need it, and the allowlist is checked before any connection anyway.
pub struct Http {
    client: reqwest::Client,
    image_client: reqwest::Client,
    policy: Arc<Policy>,
}

impl Http {
    pub fn new() -> Result<Http, HttpError> {
        Self::with_policy(Policy::default())
    }

    fn with_policy(policy: Policy) -> Result<Http, HttpError> {
        let policy = Arc::new(policy);
        let client = build_client(&policy, false)?;
        let image_client = build_client(&policy, true)?;
        Ok(Http {
            client,
            image_client,
            policy,
        })
    }

    /// Also allow plain http to 127.0.0.1 on these ports. Test builds only, so release
    /// builds cannot reach plain http at all.
    #[cfg(test)]
    fn for_loopback_tests(ports: &[u16]) -> Http {
        Self::with_policy(Policy {
            loopback_ports: ports.to_vec(),
            ..Policy::default()
        })
        .expect("client builds with static settings")
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    fn check(&self, url: &str) -> Result<Url, HttpError> {
        let u = Url::parse(url).map_err(|_| HttpError::Untrusted)?;
        if self.policy.allows(&u) {
            Ok(u)
        } else {
            Err(HttpError::Untrusted)
        }
    }

    pub async fn get(&self, url: &str, body: Body) -> Result<Vec<u8>, HttpError> {
        let u = self.check(url)?;
        let client = if body == Body::Image {
            &self.image_client
        } else {
            &self.client
        };
        self.send(client.get(u), body).await
    }

    pub async fn post_json(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        json: &serde_json::Value,
        body: Body,
    ) -> Result<Vec<u8>, HttpError> {
        let u = self.check(url)?;
        let mut req = self
            .client
            .post(u)
            .header("Content-Type", "application/json")
            .body(json.to_string());
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        self.send(req, body).await
    }

    /// A GET that sends `If-None-Match` when `etag` is known: `Fetched::NotModified` on 304,
    /// else the body and its new ETag.
    pub async fn get_if_changed(
        &self,
        url: &str,
        body: Body,
        etag: Option<&str>,
    ) -> Result<Fetched, HttpError> {
        let u = self.check(url)?;
        let mut req = self.client.get(u);
        if let Some(e) = etag {
            req = req.header("If-None-Match", e);
        }
        self.send_full(req, body).await
    }

    async fn send(&self, req: reqwest::RequestBuilder, body: Body) -> Result<Vec<u8>, HttpError> {
        match self.send_full(req, body).await? {
            Fetched::Body { bytes, .. } => Ok(bytes),
            Fetched::NotModified => Err(HttpError::Status(304)),
        }
    }

    async fn send_full(
        &self,
        req: reqwest::RequestBuilder,
        body: Body,
    ) -> Result<Fetched, HttpError> {
        let mut resp = req.send().await.map_err(HttpError::from_reqwest)?;
        match resp.status().as_u16() {
            200..=299 => {}
            304 => return Ok(Fetched::NotModified),
            429 => return Err(HttpError::RateLimited),
            s => return Err(HttpError::Status(s)),
        }
        let etag = resp
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let cap = body.cap();
        if resp.content_length().is_some_and(|n| n > cap as u64) {
            return Err(HttpError::TooLarge);
        }
        let mut out = Vec::new();
        while let Some(c) = resp.chunk().await.map_err(HttpError::from_reqwest)? {
            if out.len() + c.len() > cap {
                return Err(HttpError::TooLarge);
            }
            out.extend_from_slice(&c);
        }
        Ok(Fetched::Body { bytes: out, etag })
    }
}

/// The answer to a conditional GET.
#[derive(Debug, PartialEq, Eq)]
pub enum Fetched {
    NotModified,
    Body {
        bytes: Vec<u8>,
        etag: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{ErrorKind, Read, Write};
    use std::net::TcpListener;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn youtube_policy() {
        let p = Policy::default();
        assert!(p.allows(&url("https://www.youtube.com/youtubei/v1/player")));
        assert!(p.allows(&url("https://youtubei.googleapis.com/x")));
        assert!(!p.allows(&url("http://www.youtube.com/")));
        assert!(!p.allows(&url("https://youtube.com/")));
        assert!(!p.allows(&url("https://www.youtube.com:444/")));
        assert!(!p.allows(&url("https://user@www.youtube.com/")));
        assert!(!p.allows(&url("https://www.youtube.com.evil.example/")));
    }

    #[test]
    fn theme_store_policy_is_one_host_and_one_path_prefix() {
        let p = Policy::default();
        let base = "https://raw.githubusercontent.com/mica-app/mica/main/themes/";
        assert!(p.allows(&url(&format!("{base}index.json"))));
        assert!(p.allows(&url(&format!("{base}harbor.json"))));
        for bad in [
            "https://raw.githubusercontent.com/mica-app/mica/main/README.md",
            "https://raw.githubusercontent.com/other/mica/main/themes/x.json",
            "https://raw.githubusercontent.com/mica-app/mica/main/themes/../src/x",
            "https://raw.githubusercontent.com/mica-app/mica/main/themes/%2e%2e/x",
            "https://raw.githubusercontent.com/mica-app/mica/mainx/themes/x.json",
            "http://raw.githubusercontent.com/mica-app/mica/main/themes/x.json",
            "https://gist.githubusercontent.com/mica-app/mica/main/themes/x.json",
        ] {
            assert!(!p.allows(&url(bad)), "{bad}");
        }
    }

    #[test]
    fn media_policy() {
        let p = Policy::default();
        assert!(p.allows(&url("https://rr1---sn-abc.googlevideo.com/videoplayback")));
        assert!(p.allows(&url("https://manifest.googlevideo.com/api/manifest")));
        assert!(!p.allows(&url("https://googlevideo.com/")));
        assert!(!p.allows(&url("https://.googlevideo.com/")));
        assert!(!p.allows(&url("https://x.googlevideo.com.evil.example/")));
    }

    #[test]
    fn image_and_update_policy() {
        let p = Policy::default();
        for u in [
            "https://i.ytimg.com/vi/x/mqdefault.jpg",
            "https://yt3.ggpht.com/a=s88",
            "https://yt3.googleusercontent.com/a=s88",
        ] {
            assert!(p.allows(&url(u)), "{u}");
        }
        assert!(!p.allows(&url("https://i9.ytimg.com/x")));
        for gone in [
            "https://github.com/mica-app/mica/releases",
            "https://objects.githubusercontent.com/x",
            "https://returnyoutubedislikeapi.com/votes?videoId=x",
        ] {
            assert!(!p.allows(&url(gone)), "{gone} has no code using it");
        }
    }

    #[test]
    fn addon_hosts_only_while_enabled() {
        let p = Policy::default();
        let sb = url("https://sponsor.ajay.app/api/skipSegments/abcd");
        assert!(!p.allows(&sb));
        p.set(OptIn::SponsorBlock, true);
        assert!(p.allows(&sb));
        p.set(OptIn::SponsorBlock, false);
        p.set(OptIn::DeArrow, true);
        assert!(p.allows(&sb));
    }

    #[test]
    fn dearrow_pictures_have_their_own_switch() {
        let p = Policy::default();
        let t = url("https://dearrow-thumb.ajay.app/api/v1/getThumbnail?videoID=x");
        p.set(OptIn::DeArrow, true);
        assert!(!p.allows(&t), "titles alone never open the picture host");
        p.set(OptIn::DeArrowThumbs, true);
        assert!(p.allows(&t));
    }

    #[test]
    fn each_client_follows_redirects_only_to_its_own_kind() {
        let p = Policy::default();
        p.set(OptIn::SponsorBlock, true);
        let page = url("https://www.youtube.com/x");
        let pic = url("https://i.ytimg.com/vi/x/mqdefault.jpg");
        let media = url("https://rr1---sn-a.googlevideo.com/x");
        let ad = url("https://sponsor.ajay.app/api/x");
        assert!(p.allows_kind(&page, false) && !p.allows_kind(&page, true));
        assert!(p.allows_kind(&ad, false) && !p.allows_kind(&ad, true));
        assert!(p.allows_kind(&pic, true) && !p.allows_kind(&pic, false));
        assert!(!p.allows_kind(&media, false) && !p.allows_kind(&media, true));
    }

    #[test]
    fn online_suggestions_follow_the_setting() {
        use crate::settings::{MemoryBackend, SearchSuggestionsOnline, SponsorSkip};
        let u = url("https://suggestqueries-clients6.youtube.com/complete/search?q=ab");
        let p = Policy::default();
        let s = crate::Settings::new(MemoryBackend::default());
        p.follow(&s);
        assert!(p.allows(&u), "on by default (owner, 2026-12-16)");
        s.set::<SearchSuggestionsOnline>(false);
        p.follow(&s);
        assert!(!p.allows(&u));
        assert!(!p.is_on(OptIn::SponsorBlock), "sponsor skip is opt-in");
        s.set::<SearchSuggestionsOnline>(true);
        s.set::<SponsorSkip>(true);
        p.follow(&s);
        assert!(p.allows(&u));
        assert!(p.is_on(OptIn::SponsorBlock));
        assert!(!p.allows(&url("https://suggestqueries.google.com/complete/search")));
    }

    /// A one-shot HTTP server; returns its port and a handle yielding the request head.
    fn serve(response: String) -> (u16, std::thread::JoinHandle<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap();
            // The client may hang up early (body over the cap).
            let _ = s.write_all(response.as_bytes());
            String::from_utf8_lossy(&buf[..n]).into_owned()
        });
        (port, h)
    }

    /// A listener that must never see a connection.
    fn trap() -> (TcpListener, u16) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        let port = l.local_addr().unwrap().port();
        (l, port)
    }

    fn untouched(l: &TcpListener) -> bool {
        matches!(l.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock)
    }

    #[tokio::test]
    async fn non_allowlisted_url_fails_without_connecting() {
        let (l, port) = trap();
        // Loopback is allowed only on listed ports; this one is not listed.
        let http = Http::for_loopback_tests(&[]);
        let r = http
            .get(&format!("http://127.0.0.1:{port}/"), Body::Json)
            .await;
        assert_eq!(r, Err(HttpError::Untrusted));
        let r = http
            .post_json(
                &format!("http://127.0.0.1:{port}/"),
                &[],
                &serde_json::json!({}),
                Body::Json,
            )
            .await;
        assert_eq!(r, Err(HttpError::Untrusted));
        // Add-on host while the add-on is off: refused before any DNS lookup.
        let r = http
            .get("https://sponsor.ajay.app/api/x", Body::Addon)
            .await;
        assert_eq!(r, Err(HttpError::Untrusted));
        assert!(untouched(&l));
    }

    #[tokio::test]
    async fn redirect_to_non_allowlisted_url_fails_without_connecting() {
        let (l, bad) = trap();
        let (port, srv) = serve(format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{bad}/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ));
        let http = Http::for_loopback_tests(&[port]);
        let r = http
            .get(&format!("http://127.0.0.1:{port}/"), Body::Json)
            .await;
        assert_eq!(r, Err(HttpError::Untrusted));
        srv.join().unwrap();
        assert!(untouched(&l));
    }

    #[tokio::test]
    async fn body_cap_is_enforced() {
        let big = "x".repeat(Body::Addon.cap() + 1);
        let (port, srv) = serve(format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{big}",
            big.len()
        ));
        let http = Http::for_loopback_tests(&[port]);
        let r = http
            .get(&format!("http://127.0.0.1:{port}/"), Body::Addon)
            .await;
        assert_eq!(r, Err(HttpError::TooLarge));
        srv.join().unwrap();

        let (port, srv) =
            serve("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".into());
        let http = Http::for_loopback_tests(&[port]);
        let r = http
            .get(&format!("http://127.0.0.1:{port}/"), Body::Addon)
            .await;
        assert_eq!(r.as_deref(), Ok(&b"ok"[..]));
        srv.join().unwrap();
    }

    /// Serves `/0`, `/1`, … each redirecting to the next, and counts requests.
    fn redirect_chain() -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h = hits.clone();
        std::thread::spawn(move || {
            for s in l.incoming().take(10) {
                let Ok(mut s) = s else { return };
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                let hop: u32 = head
                    .split_whitespace()
                    .nth(1)
                    .and_then(|p| p.trim_start_matches('/').parse().ok())
                    .unwrap_or(0);
                h.fetch_add(1, Ordering::SeqCst);
                let _ = s.write_all(
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        hop + 1
                    )
                    .as_bytes(),
                );
            }
        });
        (port, hits)
    }

    #[tokio::test]
    async fn exactly_three_redirects_are_followed() {
        let (port, hits) = redirect_chain();
        let http = Http::for_loopback_tests(&[port]);
        let r = http
            .get(&format!("http://127.0.0.1:{port}/0"), Body::Json)
            .await;
        assert_eq!(r, Err(HttpError::Untrusted));
        assert_eq!(hits.load(Ordering::SeqCst), 4);
    }
}
