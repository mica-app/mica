//! `cargo run -p mica-yt --example probe -- [--cap 1080] [--fps30] [--check] <video id>...`
//! Prints the chosen route, the HLS master host (never the full URL), and the variants left
//! after `hls::filter`. `--check` also fetches the best variant's media playlist and its
//! first segment (Range 0-1023) to prove the URLs are playable without deciphering.

use mica_yt::{Extractor, hls};

#[tokio::main]
async fn main() {
    let mut cap = 1080;
    let mut check = false;
    let mut fps30 = false;
    let mut ids = vec![];
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--cap" => cap = args.next().and_then(|v| v.parse().ok()).unwrap_or(1080),
            "--check" => check = true,
            "--fps30" => fps30 = true,
            _ => ids.push(a),
        }
    }
    let ex = Extractor::new().expect("client");
    for id in ids {
        let (res, attempts) = ex.player_traced(&id).await;
        let trail: Vec<String> = attempts
            .iter()
            .map(|a| match &a.result {
                Ok(()) => format!("{}:ok", a.client),
                Err(e) => format!("{}:{e}", a.client),
            })
            .collect();
        println!("== {id}  attempts: {}", trail.join(" | "));
        let p = match res {
            Ok(p) => p,
            Err(e) => {
                println!("   FAIL {e:?}");
                continue;
            }
        };
        let (host, master) = match &p.master {
            mica_yt::Master::Remote { url, text } => {
                (url.split('/').nth(2).unwrap_or("?"), text.as_str())
            }
            mica_yt::Master::Local { master, .. } => ("local", master.as_str()),
        };
        println!(
            "   route={} master_host={host} expires_in={:?}s captions={}",
            p.route,
            p.expires_in_seconds,
            p.captions.len()
        );
        let all = hls::variants(master).len();
        let c = hls::Cap {
            max_fps: if fps30 { Some(30) } else { None },
            ..hls::Cap::new(cap)
        };
        let filtered = match hls::filter(master, c) {
            Ok(f) => {
                if f.dropped_keys + f.dropped_unsafe > 0 {
                    println!(
                        "   warning: dropped {} key/session lines, {} unsafe lines",
                        f.dropped_keys, f.dropped_unsafe
                    );
                }
                f.text
            }
            Err(e) => {
                println!("   filter FAIL {e:?} ({all} variants in master)");
                continue;
            }
        };
        let vs = hls::variants(&filtered);
        println!(
            "   variants {all} -> {} after filter (avc1, <= {cap}p)",
            vs.len()
        );
        for v in &vs {
            println!(
                "     {}x{} {}fps {} kbps {} audio={}",
                v.width,
                v.height,
                v.fps.unwrap_or(0.0),
                v.bandwidth / 1000,
                v.codecs,
                v.audio_group.as_deref().unwrap_or("-")
            );
        }
        if check {
            let best = vs.iter().max_by_key(|v| v.height).unwrap();
            let uri = filtered
                .lines()
                .skip_while(|l| {
                    !(l.starts_with("#EXT-X-STREAM-INF")
                        && l.contains(&best.codecs)
                        && l.contains(&format!("{}x{}", best.width, best.height)))
                })
                .nth(1)
                .unwrap();
            let pl = ex.yt.get_text(uri).await;
            let seg = pl
                .as_ref()
                .ok()
                .and_then(|t| t.lines().find(|l| l.starts_with("http")).map(String::from));
            let pl_ok = pl.is_ok();
            let status = match seg {
                Some(s) => match reqwest::Client::new()
                    .get(&s)
                    .header("Range", "bytes=0-1023")
                    .send()
                    .await
                {
                    Ok(r) => format!("segment HTTP {} ({:?})", r.status().as_u16(), r.version()),
                    Err(e) => format!("segment error {e}"),
                },
                None => "no segment".to_string(),
            };
            println!("   check: media playlist ok={} {status}", pl_ok);
        }
    }
}
