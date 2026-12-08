//! `cargo run -p mica-yt --example dump -- [out dir] <endpoint> <json body | video id>`
//! Saves one raw WEB `browse` / `next` / `search` response (or, with `comments`, a watch
//! page's first comments page), for recording fixtures. The output directory defaults to
//! `mica-dump` in the system temp directory; one inside a git work tree is refused.
//! Raw responses hold visitor ids and tracking tokens: scrub them before committing
//! (`fixtures/yt/scrub.py`).

use mica_yt::feed::parse_watch;
use mica_yt::{Endpoint, Innertube};
use std::error::Error;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const USAGE: &str = "usage: dump [out dir] <browse|next|search|comments> <json body | video id>";

/// Create `dir` and refuse it when it, or a parent, is a git work tree.
fn output_dir(dir: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let dir = std::path::absolute(dir)?;
    if dir.ancestors().any(|a| a.join(".git").exists()) {
        return Err(format!("{} is inside a git work tree", dir.display()).into());
    }
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Write `data` readable by the owner only.
fn save(path: &Path, data: &str) -> Result<(), Box<dyn Error>> {
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(data.as_bytes())?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (dir, ep, body) = match &a[..] {
        [e, b] => (std::env::temp_dir().join("mica-dump"), e, b),
        [d, e, b] => (PathBuf::from(d), e, b),
        _ => return Err(USAGE.into()),
    };
    let dir = output_dir(&dir)?;
    let yt = Innertube::new()?;
    // `dump comments <video id>`: watch page, then its first comments page, with the same
    // visitor id (a fresh one gets "This video isn't available anymore").
    if ep == "comments" {
        let v = yt
            .web_json(Endpoint::Next, serde_json::json!({ "videoId": body }))
            .await?;
        let token = parse_watch(body, &v)
            .comments_token
            .ok_or("no comments token on the watch page")?;
        let c = yt
            .web_json(Endpoint::Next, serde_json::json!({ "continuation": token }))
            .await?;
        let p = dir.join("comments.json");
        save(&p, &c.to_string())?;
        println!("{}", p.display());
        return Ok(());
    }
    let endpoint = match ep.as_str() {
        "browse" => Endpoint::Browse,
        "next" => Endpoint::Next,
        "search" => Endpoint::Search,
        _ => return Err(USAGE.into()),
    };
    let v = yt.web_json(endpoint, serde_json::from_str(body)?).await?;
    let s = serde_json::to_string(&v)?;
    let p = dir.join(format!("{ep}.json"));
    save(&p, &s)?;
    println!("{}: {} bytes", p.display(), s.len());
    Ok(())
}
