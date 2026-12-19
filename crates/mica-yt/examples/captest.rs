//! `cargo run -p mica-yt --example captest -- <video id>...`: which caption tracks does a video
//! have, and does each one download (json3) without a token and parse? Prints counts only.
use mica_yt::Extractor;
use mica_yt::timedtext::text_at;

#[tokio::main]
async fn main() {
    let ex = Extractor::new().expect("client");
    for id in std::env::args().skip(1) {
        let p = match ex.player_traced(&id).await.0 {
            Ok(p) => p,
            Err(e) => {
                println!("== {id} FAIL {e:?}");
                continue;
            }
        };
        println!("== {id} route={} tracks={}", p.route, p.captions.len());
        for t in &p.captions {
            let r = match ex.yt.caption_cues(t).await {
                Ok(c) => {
                    // DUMP=<dir>: every track's lines, for comparing with other captions.
                    if let Some(d) = std::env::var_os("DUMP") {
                        let text: String = c
                            .iter()
                            .map(|c| {
                                format!(
                                    "{}\t{}\t{}\n",
                                    c.start_ms,
                                    c.end_ms,
                                    c.text.replace('\n', " ")
                                )
                            })
                            .collect();
                        let kind = if t.auto { "auto" } else { "manual" };
                        let _ = std::fs::write(
                            std::path::Path::new(&d)
                                .join(format!("{id}.{}.{kind}.tsv", t.language_code)),
                            text,
                        );
                    }
                    let mid = c[c.len() / 2].start_ms + 200;
                    format!(
                        "ok {} lines, sample at {mid} ms: {:?}",
                        c.len(),
                        text_at(&c, mid)
                    )
                }
                Err(e) => format!("{e:?}"),
            };
            println!("   {} auto={}: {r}", t.language_code, t.auto);
        }
    }
}
