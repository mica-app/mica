//! `cargo run -p mica-yt --example hires -- <search query> [n]`
//! Searches, then prints per result: the loudness value and which codec / height /
//! VIDEO-RANGE combinations the HLS master carries. Prints ids only, never URLs.

use mica_yt::Extractor;
use std::collections::BTreeSet;

fn attr<'a>(l: &'a str, k: &str) -> Option<&'a str> {
    let i = l.find(&format!("{k}="))? + k.len() + 1;
    let r = &l[i..];
    if let Some(q) = r.strip_prefix('"') {
        q.split('"').next()
    } else {
        r.split(',').next()
    }
}

#[tokio::main]
async fn main() {
    let mut a = std::env::args().skip(1);
    let q = a.next().expect("query");
    let n: usize = a.next().and_then(|v| v.parse().ok()).unwrap_or(5);
    let ex = Extractor::new().expect("client");
    let items = ex.search(&q).await.expect("search");
    for it in items.iter().take(n) {
        let (res, _) = ex.player_traced(&it.video_id).await;
        let Ok(p) = res else {
            println!("{} FAIL", it.video_id);
            continue;
        };
        let mica_yt::Master::Remote { text, .. } = &p.master;
        let mut rows = BTreeSet::new();
        for l in text.lines().filter(|l| l.starts_with("#EXT-X-STREAM-INF:")) {
            let codec = attr(l, "CODECS")
                .unwrap_or("?")
                .split(',')
                .next()
                .unwrap_or("?")
                .split('.')
                .next()
                .unwrap_or("?");
            let h = attr(l, "RESOLUTION")
                .and_then(|r| r.split('x').nth(1))
                .unwrap_or("?");
            let hn: u32 = h.parse().unwrap_or(0);
            rows.insert((
                hn,
                codec.to_string(),
                attr(l, "VIDEO-RANGE").unwrap_or("-").to_string(),
            ));
        }
        let loud: BTreeSet<String> = text
            .lines()
            .filter(|l| l.starts_with("#EXT-X-STREAM-INF:"))
            .filter_map(|l| attr(l, "YT-EXT-ABSOLUTE-LOUDNESS").map(String::from))
            .collect();
        let s: Vec<String> = rows
            .iter()
            .map(|(h, c, r)| format!("{h}p/{c}/{r}"))
            .collect();
        println!(
            "{} route={} loudness={:?} ({})\n   {}",
            it.video_id,
            p.route,
            loud,
            it.title.chars().take(30).collect::<String>(),
            s.join(" ")
        );
    }
}
