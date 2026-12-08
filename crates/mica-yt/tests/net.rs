//! Innertube against a loopback mock server: visitor id, body caps, redirects, status codes.

use mica_yt::error::YtError;
use mica_yt::innertube::{ClientDef, Endpoint, Innertube};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;

fn fx(name: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/yt")
        .join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// What the mock sends back for one request.
struct Reply {
    status: u16,
    headers: String,
    body: Vec<u8>,
    /// Send `content-length`; otherwise the body ends when the connection closes.
    length: bool,
}

fn ok(body: impl Into<Vec<u8>>) -> Reply {
    Reply {
        status: 200,
        headers: "content-type: application/json\r\n".into(),
        body: body.into(),
        length: true,
    }
}

/// Serves `n` requests; `f` sees each raw request (lowercased) and picks the reply.
fn serve(
    n: usize,
    f: impl Fn(&str) -> Reply + Send + 'static,
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let h = std::thread::spawn(move || {
        let mut seen = vec![];
        for _ in 0..n {
            let Ok((mut s, _)) = l.accept() else { break };
            let mut buf = vec![0u8; 65536];
            let mut got = 0;
            loop {
                let k = s.read(&mut buf[got..]).unwrap_or(0);
                got += k;
                if k == 0 || got >= buf.len() {
                    break;
                }
                let t = String::from_utf8_lossy(&buf[..got]).to_lowercase();
                if let Some(i) = t.find("\r\n\r\n") {
                    let len: usize = t
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length: "))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    if got >= i + 4 + len {
                        break;
                    }
                }
            }
            let req = String::from_utf8_lossy(&buf[..got]).to_lowercase();
            let r = f(&req);
            seen.push(req);
            let mut head = format!(
                "HTTP/1.1 {} X\r\n{}connection: close\r\n",
                r.status, r.headers
            );
            if r.length {
                head += &format!("content-length: {}\r\n", r.body.len());
            }
            head += "\r\n";
            let _ = s.write_all(head.as_bytes());
            let _ = s.write_all(&r.body);
        }
        seen
    });
    (base, h)
}

fn yt(base: String) -> Innertube {
    Innertube::with(ClientDef::defaults(), base).unwrap()
}

#[tokio::test]
async fn visitor_data_is_learned_decoded_and_player_retried() {
    let mut bot: Value = serde_json::from_str(&fx("playability_botcheck.json")).unwrap();
    bot["responseContext"] = serde_json::json!({"visitorData": "visitor%3D-decoded"});
    let bot = bot.to_string();
    let good = fx("player_visionos_ok.json");
    let (base, server) = serve(2, move |req| {
        if req.contains("x-goog-visitor-id: visitor=-decoded") {
            ok(good.clone())
        } else {
            ok(bot.clone())
        }
    });
    let yt = yt(base);
    let pr = yt
        .player("aqz-KE-bpKQ", "visionos")
        .await
        .unwrap()
        .into_playable()
        .unwrap();
    let url = pr.streaming.unwrap().hls_manifest_url.unwrap();
    assert!(url.contains("googlevideo.com"));
    let seen: Vec<bool> = server
        .join()
        .unwrap()
        .iter()
        .map(|r| r.contains("x-goog-visitor-id"))
        .collect();
    assert_eq!(seen, vec![false, true]);
    assert_eq!(yt.visitor_data().as_deref(), Some("visitor=-decoded"));
}

#[tokio::test]
async fn oversized_player_body_is_rejected() {
    let big = vec![b' '; 2 * 1024 * 1024 + 1];
    let (base, _s) = serve(1, move |_| ok(big.clone()));
    assert_eq!(
        yt(base).player("x", "visionos").await.unwrap_err(),
        YtError::TooLarge
    );
}

#[tokio::test]
async fn oversized_body_without_length_is_rejected() {
    let big = vec![b' '; 2 * 1024 * 1024 + 4096];
    let (base, _s) = serve(1, move |_| Reply {
        length: false,
        ..ok(big.clone())
    });
    assert_eq!(
        yt(base).player("x", "visionos").await.unwrap_err(),
        YtError::TooLarge
    );
}

#[tokio::test]
async fn oversized_gzip_body_is_capped_after_decompression() {
    // 3 MB of spaces gzips to a few KB: the cap must apply to the decompressed bytes.
    let gz = gzip_spaces(3 * 1024 * 1024);
    assert!(gz.len() < 64 * 1024);
    let (base, _s) = serve(1, move |_| Reply {
        headers: "content-type: application/json\r\ncontent-encoding: gzip\r\n".into(),
        ..ok(gz.clone())
    });
    assert_eq!(
        yt(base).player("x", "visionos").await.unwrap_err(),
        YtError::TooLarge
    );
}

#[tokio::test]
async fn player_403_is_retryable_not_stream_forbidden() {
    let (base, _s) = serve(1, |_| Reply {
        status: 403,
        ..ok("{}")
    });
    let e = yt(base).player("x", "visionos").await.unwrap_err();
    assert_eq!(e, YtError::Http(403));
    assert!(e.try_next_route());
}

#[tokio::test]
async fn redirects_to_untrusted_hosts_are_not_followed() {
    // The first request redirects to a non-allowlisted URL that would answer correctly
    // (the same server, under another path): following it would succeed.
    let good = fx("player_visionos_ok.json");
    let (base, _s) = serve(2, move |req| {
        if req.contains("/elsewhere") {
            return ok(good.clone());
        }
        let host = req
            .lines()
            .find_map(|l| l.strip_prefix("host: "))
            .unwrap()
            .trim()
            .to_owned();
        Reply {
            status: 302,
            headers: format!("location: http://{host}/elsewhere\r\n"),
            ..ok("")
        }
    });
    let e = yt(base).player("x", "visionos").await.unwrap_err();
    assert!(matches!(e, YtError::Network(_)), "{e:?}");
}

#[test]
fn plain_http_base_only_for_loopback() {
    assert!(Innertube::with(ClientDef::defaults(), "http://www.youtube.com".into()).is_err());
    assert!(Innertube::with(ClientDef::defaults(), "https://evil.example".into()).is_err());
    assert!(Innertube::with(ClientDef::defaults(), "http://127.0.0.1:9".into()).is_ok());
    assert!(Innertube::with(ClientDef::defaults(), "http://[::1]:9".into()).is_ok());
    assert!(Innertube::new().is_ok());
}

#[tokio::test]
async fn manifest_urls_are_checked_against_the_allowlist() {
    let yt = Innertube::new().unwrap();
    for bad in [
        "http://manifest.googlevideo.com/api/manifest",
        "https://evil.example/x.m3u8",
        "https://googlevideo.com.evil.example/x",
        "https://manifest.googlevideo.com:8443/x",
    ] {
        assert_eq!(
            yt.get_text(bad).await.unwrap_err(),
            YtError::UntrustedUrl,
            "{bad}"
        );
    }
}

#[test]
fn visitor_data_can_be_restored_and_is_validated() {
    let yt = Innertube::new().unwrap();
    assert!(yt.set_visitor_data("CgtabcDEF%3D%3D".into()).is_ok());
    assert_eq!(yt.visitor_data().as_deref(), Some("CgtabcDEF%3D%3D"));
    for bad in [
        String::new(),
        "a b".into(),
        "x\n".into(),
        "é".into(),
        "a".repeat(1025),
    ] {
        assert!(yt.set_visitor_data(bad.clone()).is_err(), "{bad:?}");
    }
    assert_eq!(yt.visitor_data().as_deref(), Some("CgtabcDEF%3D%3D"));
    // Real visitor ids are ~440 bytes (2026-12-06).
    assert!(yt.set_visitor_data("C".repeat(450)).is_ok());
}

/// A real gzip stream from the system `gzip`, so no compression dev-dependency.
fn gzip_spaces(n: usize) -> Vec<u8> {
    use std::process::{Command, Stdio};
    let mut c = Command::new("gzip")
        .arg("-c")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = c.stdin.take().unwrap();
    let w = std::thread::spawn(move || stdin.write_all(&vec![b' '; n]).unwrap());
    let out = c.wait_with_output().unwrap();
    w.join().unwrap();
    out.stdout
}

#[tokio::test]
async fn web_json_parses_the_body_and_learns_the_visitor() {
    let mut v: Value = serde_json::from_str(&fx("next_watch.json")).unwrap();
    v["responseContext"] = serde_json::json!({"visitorData": "vis"});
    let body = v.to_string();
    let (base, _s) = serve(1, move |_| ok(body.clone()));
    let client = yt(base);
    let got = client
        .web_json(Endpoint::Next, serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(got["responseContext"]["visitorData"], "vis");
    assert_eq!(client.visitor_data().as_deref(), Some("vis"));
    let (base, _s) = serve(1, |_| ok("{not json"));
    let e = yt(base)
        .web_json(Endpoint::Next, serde_json::json!({}))
        .await;
    assert!(matches!(e, Err(YtError::Parse(_))), "{e:?}");
}

#[tokio::test]
async fn get_image_accepts_images_and_rejects_other_bytes() {
    let (base, _s) = serve(2, |req| {
        if req.contains("/good") {
            ok(b"\x89PNG\r\n\x1a\nrest".to_vec())
        } else {
            ok("<html>not an image</html>")
        }
    });
    let client = yt(base.clone());
    assert!(client.get_image(&format!("{base}/good")).await.is_ok());
    let e = client.get_image(&format!("{base}/bad")).await;
    assert!(matches!(e, Err(YtError::Parse(_))), "{e:?}");
}
