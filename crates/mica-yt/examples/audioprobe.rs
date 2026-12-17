//! `cargo run -p mica-yt --example audioprobe -- <video id> <out dir>`
//! Prints the audio renditions of the HLS master (no URLs), the first lines of the AAC
//! media playlist, and saves its first segment and init section (if any) to <out dir>.
use mica_yt::Extractor;

#[tokio::main]
async fn main() {
    let mut a = std::env::args().skip(1);
    let id = a.next().expect("video id");
    let out = a.next().expect("out dir");
    let ex = Extractor::new().expect("client");
    let p = ex.player(&id).await.expect("player");
    let mica_yt::Master::Remote { text, .. } = &p.master;
    for l in text.lines().filter(|l| l.starts_with("#EXT-X-MEDIA:")) {
        let short: String = l.split("TYPE=").nth(1).unwrap_or("").to_string();
        println!("MEDIA {short}");
    }
    for l in text
        .lines()
        .filter(|l| l.starts_with("#EXT-X-STREAM-INF:"))
        .take(3)
    {
        println!("VARIANT {}", l.split("YT-EXT").next().unwrap_or(""));
    }
    let vuri = text
        .lines()
        .find(|l| l.starts_with("https://"))
        .expect("variant uri");
    let vpl = ex.fetch_master(vuri).await.expect("video playlist");
    std::fs::write(format!("{out}/video.m3u8"), &vpl).expect("write");
    let uri = text
        .lines()
        .find(|l| {
            l.starts_with("#EXT-X-MEDIA:")
                && l.contains("TYPE=AUDIO")
                && l.contains("GROUP-ID=\"234\"")
        })
        .and_then(|l| l.split("URI=\"").nth(1))
        .and_then(|r| r.split('"').next())
        .expect("234 uri");
    let pl = ex.fetch_master(uri).await.expect("playlist");
    for l in pl.lines().take(14) {
        if l.starts_with("http") {
            println!("URI <url>");
        } else {
            println!("{l}");
        }
    }
    println!("playlist lines {}", pl.lines().count());
    let segs: Vec<&str> = pl.lines().filter(|l| l.starts_with("http")).collect();
    if let Some(l) = pl.lines().find(|l| l.starts_with("#EXT-X-MAP")) {
        let _ = l;
        println!("has EXT-X-MAP");
    }
    let b = ex.fetch_segment(segs[0], 4_000_000).await.expect("seg");
    println!("segment0 bytes {}", b.len());
    std::fs::write(format!("{out}/seg0.bin"), &b).expect("write");
    std::fs::write(format!("{out}/audio.m3u8"), &pl).expect("write");
    let b = ex.fetch_segment(segs[1], 4_000_000).await.expect("seg");
    std::fs::write(format!("{out}/seg1.bin"), &b).expect("write");
    let durs: Vec<f64> = pl
        .lines()
        .filter_map(|l| l.strip_prefix("#EXTINF:"))
        .filter_map(|l| l.trim_end_matches(',').parse().ok())
        .collect();
    let mut cum = 0.0;
    for (i, d) in durs.iter().enumerate() {
        if i % 10 == 0 || i + 1 == durs.len() {
            let b = ex.fetch_segment(segs[i], 4_000_000).await.expect("seg");
            let n = u32::from_be_bytes([0, b[6], b[7], b[8]]) as usize;
            let sz = ((b[6] as usize & 0x7f) << 21)
                | ((b[7] as usize & 0x7f) << 14)
                | ((b[8] as usize & 0x7f) << 7)
                | (b[9] as usize & 0x7f);
            let _ = n;
            let mut t = [0u8; 8];
            t.copy_from_slice(&b[10 + sz - 8..10 + sz]);
            let ts = u64::from_be_bytes(t) as f64 / 90000.0;
            println!(
                "seg {i} cum_extinf {cum:.4} id3_ts {ts:.4} diff_ms {:.1}",
                (ts - cum) * 1000.0
            );
        }
        cum += d;
    }
}
