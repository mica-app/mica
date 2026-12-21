//! The privacy contract of the YouTube link: every field Mica may send, per kind of
//! request. A request carrying anything not listed here fails the test, so a new header,
//! cookie or body field cannot go out without someone deciding it may.
//! (Add-on and suggestion URLs are checked in mica-core's `addons` and `http` tests.)

use mica_yt::innertube::{ClientDef, Endpoint, Innertube};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

/// Headers the transport itself adds to every request.
const TRANSPORT: &[&str] = &["host", "accept", "accept-encoding", "content-length"];
/// Innertube POSTs: what YouTube needs to answer.
const API_HEADERS: &[&str] = &[
    "content-type",
    "x-youtube-client-name",
    "x-youtube-client-version",
    "origin",
    "user-agent",
    "x-goog-visitor-id",
];
const RSS_HEADERS: &[&str] = &["if-none-match", "if-modified-since"];
const API_BODY_KEYS: &[&str] = &[
    "context",
    "videoId",
    "playbackContext",
    "contentCheckOk",
    "racyCheckOk",
    "continuation",
    "browseId",
    "params",
    "query",
    "currentPlayerState",
];
const CONTEXT_CLIENT_KEYS: &[&str] = &[
    "clientName",
    "clientVersion",
    "hl",
    "gl",
    "timeZone",
    "utcOffsetMinutes",
    "userAgent",
    "deviceMake",
    "deviceModel",
    "osName",
    "osVersion",
    "androidSdkVersion",
    "visitorData",
];

struct Seen {
    line: String,
    headers: Vec<String>,
    body: Vec<u8>,
}

fn serve(reply: Vec<u8>, content_type: &'static str) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = seen.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut c) = conn else { return };
            let mut buf = vec![0u8; 65536];
            let mut got = 0;
            let head_end = loop {
                let k = c.read(&mut buf[got..]).unwrap_or(0);
                got += k;
                let t = &buf[..got];
                if let Some(i) = t.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i;
                }
                if k == 0 {
                    return;
                }
            };
            let head = String::from_utf8_lossy(&buf[..head_end]).to_lowercase();
            let len: usize = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length: "))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            while got < head_end + 4 + len {
                let k = c.read(&mut buf[got..]).unwrap_or(0);
                if k == 0 {
                    break;
                }
                got += k;
            }
            let mut lines = head.lines();
            s2.lock().unwrap().push(Seen {
                line: lines.next().unwrap_or("").to_owned(),
                headers: lines
                    .map(|l| l.split(':').next().unwrap_or("").to_owned())
                    .collect(),
                body: buf[(head_end + 4).min(got)..got].to_vec(),
            });
            let _ = c.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    reply.len()
                )
                .as_bytes(),
            );
            let _ = c.write_all(&reply);
        }
    });
    (base, seen)
}

fn only(seen: &Seen, extra: &[&str]) {
    for h in &seen.headers {
        assert!(
            TRANSPORT.contains(&h.as_str()) || extra.contains(&h.as_str()),
            "unexpected header {h:?} on {}",
            seen.line
        );
    }
}

fn gif() -> Vec<u8> {
    let mut v = vec![0xFF, 0xD8, 0xFF];
    v.extend_from_slice(&[0; 16]);
    v
}

#[tokio::test]
async fn innertube_requests_carry_only_listed_fields() {
    let (base, seen) = serve(b"{}".to_vec(), "application/json");
    let yt = Innertube::with(ClientDef::defaults(), base).unwrap();
    // Replies are not valid responses; only what was sent matters.
    let _ = yt.player("dQw4w9WgXcQ", "visionos").await;
    let _ = yt.player("dQw4w9WgXcQ", "tv_samsung").await;
    for (ep, body) in [
        (Endpoint::Browse, json!({"browseId": "FEwhat_to_watch"})),
        (Endpoint::Next, json!({"continuation": "abc"})),
        (Endpoint::Search, json!({"query": "rust", "params": "x"})),
        (Endpoint::LiveChat, json!({"continuation": "abc"})),
        (
            Endpoint::LiveChatReplay,
            json!({"continuation": "abc", "currentPlayerState": {"playerOffsetMs": "1000"}}),
        ),
    ] {
        let _ = yt.web_json(ep, body).await;
    }
    let seen = seen.lock().unwrap();
    assert!(seen.len() >= 5);
    for s in seen.iter() {
        assert!(s.line.starts_with("post /youtubei/v1/"), "{}", s.line);
        assert!(
            !s.line.contains("key=") && !s.line.contains("visitor"),
            "{}",
            s.line
        );
        only(s, API_HEADERS);
        let b: Value = serde_json::from_slice(&s.body).unwrap();
        for k in b.as_object().unwrap().keys() {
            assert!(API_BODY_KEYS.contains(&k.as_str()), "body field {k:?}");
        }
        for k in b["context"].as_object().unwrap().keys() {
            assert!(
                matches!(k.as_str(), "client" | "user"),
                "context field {k:?}"
            );
        }
        assert_eq!(b["context"]["user"], json!({ "lockedSafetyMode": false }));
        for k in b["context"]["client"].as_object().unwrap().keys() {
            assert!(
                CONTEXT_CLIENT_KEYS.contains(&k.as_str()),
                "client field {k:?}"
            );
        }
        let c = &b["context"]["client"];
        assert_eq!(
            (c["hl"].as_str(), c["timeZone"].as_str()),
            (Some("en"), Some("UTC"))
        );
    }
}

#[tokio::test]
async fn pictures_and_playlists_send_nothing_but_the_request() {
    let (base, seen) = serve(gif(), "image/jpeg");
    let yt = Innertube::with(ClientDef::defaults(), base.clone()).unwrap();
    yt.get_image(&format!("{base}/vi/dQw4w9WgXcQ/mqdefault.jpg"))
        .await
        .unwrap();
    let _ = yt.get_text(&format!("{base}/playlist.m3u8")).await;
    for s in seen.lock().unwrap().iter() {
        assert!(s.line.starts_with("get "), "{}", s.line);
        only(s, &[]);
        assert!(s.body.is_empty());
    }
}

#[tokio::test]
async fn rss_requests_carry_no_visitor_id_and_only_validators() {
    let (base, seen) = serve(b"<feed/>".to_vec(), "text/xml");
    let yt = Innertube::with(ClientDef::defaults(), base).unwrap();
    // A visitor id learned earlier must not leak into the feed request.
    yt.learn_visitor_for_test("CgtVISITORID");
    let id = "UCabcdefghijklmnopqrstuv";
    let _ = yt.get_rss(id, None, None).await;
    let _ = yt
        .get_rss(id, Some("\"abc\""), Some("Tue, 15 Dec 2026 10:00:00 GMT"))
        .await;
    let _ = yt.get_rss("../x", None, None).await;
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "an invalid channel id sends nothing");
    for s in seen.iter() {
        assert_eq!(
            s.line,
            format!(
                "get /feeds/videos.xml?channel_id={} http/1.1",
                id.to_lowercase()
            )
        );
        only(s, RSS_HEADERS);
    }
}
