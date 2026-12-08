//! `cargo run -p mica-yt --example dump -- <out dir> <endpoint> <json body>`
//! Saves one raw WEB `browse` / `next` / `search` response, for recording fixtures.
//! Raw responses hold visitor ids and tracking tokens: scrub them before committing
//! (`fixtures/yt/scrub.py`).

use mica_yt::{Endpoint, Innertube};

#[tokio::main]
async fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (dir, ep, body) = match &a[..] {
        [d, e, b] => (d, e, b),
        _ => {
            eprintln!("usage: dump <out dir> <browse|next|search|comments> <json body | video id>");
            std::process::exit(2);
        }
    };
    let yt = Innertube::new().expect("client");
    // `dump <dir> comments <video id>`: watch page, then its first comments page, with
    // the same visitor id (a fresh one gets "This video isn't available anymore").
    if ep == "comments" {
        let v = yt
            .web_json(Endpoint::Next, serde_json::json!({ "videoId": body }))
            .await
            .expect("next");
        let s = v.to_string();
        let i = s.find("comments-section").expect("comments token");
        let tok = &s[s[..i].rfind("\"token\":\"").expect("token") + 9..];
        let tok = &tok[..tok.find('"').unwrap()];
        let c = yt
            .web_json(Endpoint::Next, serde_json::json!({ "continuation": tok }))
            .await
            .expect("comments");
        std::fs::write(format!("{dir}/comments.json"), c.to_string()).unwrap();
        println!("{dir}/comments.json");
        return;
    }
    let body: serde_json::Value = serde_json::from_str(body).expect("json body");
    let endpoint = match ep.as_str() {
        "browse" => Endpoint::Browse,
        "next" => Endpoint::Next,
        "search" => Endpoint::Search,
        _ => {
            eprintln!("unknown endpoint {ep}");
            std::process::exit(2);
        }
    };
    match yt.web_json(endpoint, body).await {
        Ok(v) => {
            let s = serde_json::to_string(&v).unwrap();
            let p = format!("{dir}/{ep}.json");
            std::fs::write(&p, &s).unwrap();
            println!("{p}: {} bytes", s.len());
        }
        Err(e) => println!("error: {e}"),
    }
}
