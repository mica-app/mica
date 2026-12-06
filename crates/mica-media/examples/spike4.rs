//! Spike 4 driver: spike4 <video|-> <audio> <out> <mp4|m4v> [thumb.jpg] [chapters.txt] [subs.vtt]
//! chapters.txt lines: "<seconds> <title>".
#[cfg(target_os = "macos")]
fn main() {
    use mica_media::mux::*;
    use std::path::PathBuf;
    let a: Vec<String> = std::env::args().collect();
    let opt = |i: usize| a.get(i).filter(|s| s.as_str() != "-").map(PathBuf::from);
    let chapters = opt(6)
        .map(|p| {
            std::fs::read_to_string(p)
                .unwrap()
                .lines()
                .filter_map(|l| {
                    let (s, t) = l.split_once(' ')?;
                    Some(Chapter {
                        start: s.parse().ok()?,
                        title: t.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let subtitles = opt(7)
        .map(|p| parse_vtt(&std::fs::read_to_string(p).unwrap()).unwrap())
        .unwrap_or_default();
    let out = PathBuf::from(&a[3]);
    if !subtitles.is_empty() {
        write_srt(&subtitles, &out.with_extension("srt")).unwrap();
    }
    let meta = Meta {
        output: out,
        container: match a[4].as_str() {
            "m4v" => Container::M4v,
            _ => Container::Mp4,
        },
        title: "Spike4 Test Title \u{2014} d\u{e9}j\u{e0} vu".into(),
        artist: "Test Channel".into(),
        description: "A description\nwith two lines.".into(),
        created: Some("2008-10-10T00:00:00Z".into()),
        url: Some("https://www.youtube.com/watch?v=aqz-KE-bpKQ".into()),
        artwork_jpeg: opt(5),
        chapters,
        subtitles,
        subtitle_lang: "eng".into(),
    };
    let t = std::time::Instant::now();
    match Mux::join(opt(1).as_deref(), std::path::Path::new(&a[2]), &meta) {
        Ok(s) => {
            for w in &s.warnings {
                println!("warning: {w:?}");
            }
            println!(
                "OK {} in {:.2}s",
                s.path.display(),
                t.elapsed().as_secs_f64()
            )
        }
        Err(e) => {
            println!("ERR {e} after {:.2}s", t.elapsed().as_secs_f64());
            std::process::exit(1)
        }
    }
}
#[cfg(not(target_os = "macos"))]
fn main() {}
