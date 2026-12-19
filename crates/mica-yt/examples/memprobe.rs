//! `cargo run -p mica-yt --example memprobe -- <empty|search|home|check> [--tree] [saved dir]`
//! The app's feed data path without the window, for memory measurement: the same tokio
//! runtime shape as mica-app, the five Home topic channels fetched one after another (or
//! one search), only the items kept, then `malloc_zone_pressure_relief` after 2 s like the
//! app. It prints its pid and idles, so `footprint`, `heap -s` and `vmmap -summary` can be
//! taken at 60 s. `--tree` parses a `Value` tree and runs `parse_feed` on it (pruned when
//! fetched through `web_json`, full when read from disk) instead of streaming. `check`
//! compares the parsers on saved live responses. With a saved dir (`dump` output: `t1..t5/browse.json`, `s/search.json`) the
//! bodies are read from disk instead of the network, so runs are repeatable.

use mica_yt::feed::{
    Feed, VideoItem, parse_channel, parse_comments, parse_feed, parse_feed_bytes, parse_pruned,
    parse_watch,
};
use mica_yt::{Endpoint, Innertube, YtError};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

const TOPICS: [&str; 5] = [
    "UC-9-kyTW8ZkZNDHQJ6FgpwQ",
    "UCOpNcN46UbXVtpKMrmU4Abg",
    "UCYfdidRxbB8Qhf0Nx7ioOYw",
    "UCEgdi0XIXXZ-qJOFPf4JSKw",
    "UC4R8DWoMoI7CAwX8_LjQHig",
];

struct Source {
    yt: Innertube,
    saved: Option<PathBuf>,
    tree: bool,
}

impl Source {
    async fn feed(&self, ep: Endpoint, body: Value, file: &str) -> Result<Feed, YtError> {
        if let Some(dir) = &self.saved {
            let raw = read(&dir.join(file))?;
            let tree = self.tree;
            return tokio::task::spawn_blocking(move || {
                if tree {
                    serde_json::from_slice::<Value>(&raw)
                        .map(|v| parse_feed(&v))
                        .map_err(|e| YtError::Parse(e.to_string()))
                } else {
                    parse_feed_bytes(&raw)
                }
            })
            .await
            .map_err(|e| YtError::Parse(e.to_string()))?;
        }
        if self.tree {
            Ok(parse_feed(&self.yt.web_json(ep, body).await?))
        } else {
            self.yt.web_feed(ep, body).await
        }
    }
}

fn read(p: &Path) -> Result<Vec<u8>, YtError> {
    std::fs::read(p).map_err(|e| YtError::Parse(format!("{}: {e}", p.display())))
}

/// mica-app's `data::interleave`.
fn interleave(feeds: Vec<Vec<VideoItem>>) -> Vec<VideoItem> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let longest = feeds.iter().map(Vec::len).max().unwrap_or(0);
    for i in 0..longest {
        for f in &feeds {
            if let Some(v) = f.get(i)
                && seen.insert(v.id.clone())
            {
                out.push(v.clone());
            }
        }
    }
    out
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_default();
    let (mut tree, mut saved) = (false, None);
    for a in args {
        if a == "--tree" {
            tree = true;
        } else {
            saved = Some(PathBuf::from(a));
        }
    }
    // Needs live responses: the committed fixtures are scrubbed of the pruned keys.
    if mode == "check" {
        let dir = saved.ok_or("check needs a saved dir")?;
        for f in ["t1", "t2", "t3", "t4", "t5"]
            .map(|t| format!("{t}/browse.json"))
            .into_iter()
            .chain([
                "s/search.json".into(),
                "n/next.json".into(),
                "c/comments.json".into(),
            ])
        {
            let raw = read(&dir.join(&f))?;
            let full: Value = serde_json::from_slice(&raw)?;
            let pruned = parse_pruned(&raw)?;
            let feed = parse_feed(&full);
            let same = parse_feed_bytes(&raw)? == feed
                && parse_feed(&pruned) == feed
                && parse_watch("x", &pruned) == parse_watch("x", &full)
                && parse_comments(&pruned) == parse_comments(&full)
                && parse_channel("x", &pruned) == parse_channel("x", &full);
            println!("{f}: {} videos, same: {same}", feed.videos.len());
            if !same {
                return Err(format!("{f}: parsers disagree").into());
            }
        }
        return Ok(());
    }
    // Same runtime shape as mica-app, so the numbers match the app's.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(2)
        .thread_stack_size(256 * 1024)
        .enable_all()
        .build()?;
    println!("pid {}", std::process::id());
    let src = &Source {
        yt: Innertube::new()?,
        saved,
        tree,
    };
    let items: Vec<VideoItem> = rt.block_on(async {
        match mode.as_str() {
            "empty" => Ok(vec![]),
            "search" => src
                .feed(
                    Endpoint::Search,
                    json!({ "query": "lofi" }),
                    "s/search.json",
                )
                .await
                .map(|f| f.videos),
            "home" => {
                let mut feeds = vec![];
                for (i, id) in TOPICS.iter().enumerate() {
                    let f = src
                        .feed(
                            Endpoint::Browse,
                            json!({ "browseId": id }),
                            &format!("t{}/browse.json", i + 1),
                        )
                        .await?;
                    feeds.push(f.videos);
                }
                Ok(interleave(feeds))
            }
            _ => Err(YtError::InvalidInput("mode is empty, search or home")),
        }
    })?;
    println!("{} items", items.len());
    #[cfg(target_os = "macos")]
    rt.block_on(async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let _ = tokio::task::spawn_blocking(|| {
            unsafe extern "C" {
                fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
            }
            // SAFETY: a null zone means every zone; goal 0 means as much as possible.
            unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) }
        })
        .await;
    });
    // `items` stays alive while the process is measured.
    std::thread::sleep(Duration::from_secs(3600));
    Ok(())
}
