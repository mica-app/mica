//! Bring a person's YouTube data in from Google Takeout: the zip itself, the unzipped folder, or
//! single files. Mica never signs in to Google; the person downloads the data and hands over the
//! file. Files are found by what is inside them, not by name, because Takeout translates both
//! the folder names and the file names. Parsing is streamed (a few MB of memory for 200,000
//! rows), bounded (sizes, ratio, entries, depth), and writes nothing outside the database.
//!
//! Two passes over the same file: [`scan`] counts (the summary the person approves), then
//! [`import`] writes in batches. A second import of the same file adds nothing.

mod apply;
mod date;
mod inflate;
mod parse;
mod zip;

pub use apply::{TasteWatch, Watch};

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::import::{MAX_FILE_BYTES, csv_record, takeout_csv, text};
use crate::{Result, Store, StoreError, now_ms};
use parse::{Entry, Skip, clean_text, video_id_ok};

/// A file inside a zip may inflate to at most this many times its stored size.
const MAX_RATIO: u64 = 150;
/// Bytes of one history file that are read (a very long history is still well under this).
const MAX_HISTORY_BYTES: u64 = 6 * 1024 * 1024 * 1024;
/// Entries of one kind that one import takes.
pub const MAX_ROWS: usize = 3_000_000;
const MAX_FILES_SNIFFED: usize = 400;
const MAX_DEPTH: usize = 16;
const MAX_FOLDER_FILES: usize = 200_000;
const BATCH: usize = 5000;
/// Where an entry whose date cannot be read, in a file where no date can, is put.
const NO_DATES_BASE: i64 = 1_262_304_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    History,
    Subscriptions,
    Playlist,
}

#[derive(Debug, Clone)]
enum Loc {
    File(PathBuf),
    Zip(PathBuf, zip::Entry),
}

/// One file of the Takeout that Mica can use.
#[derive(Debug, Clone)]
pub struct Item {
    name: String,
    kind: Kind,
    json: bool,
    loc: Loc,
}

fn err(e: io::Error) -> StoreError {
    StoreError::Import(match e.kind() {
        io::ErrorKind::InvalidData => format!("that file is damaged or not what it seems ({e})"),
        _ => format!("the file could not be read ({e})"),
    })
}

fn cancelled() -> StoreError {
    StoreError::Import("cancelled".into())
}

/// True when the error is the person pressing Cancel.
pub fn is_cancelled(e: &StoreError) -> bool {
    matches!(e, StoreError::Import(m) if m == "cancelled")
}

/// What an entry of a Takeout holds, from the start of its bytes and its extension.
fn sniff(name: &str, head: &[u8]) -> Option<(Kind, bool)> {
    let lower = name.to_lowercase();
    let first_of = |marks: &[&[u8]]| marks.iter().filter_map(|m| parse_find(head, m)).min();
    if lower.ends_with(".html") || lower.ends_with(".htm") || lower.ends_with(".json") {
        let json = lower.ends_with(".json");
        let t = first_of(&[b"watch?v=", b"youtu.be/", b"/shorts/", b"search_query="]);
        // Real history files have it at the start; other products' files do not mention YouTube links.
        return t.map(|_| (Kind::History, json));
    }
    if lower.ends_with(".csv") {
        let s = String::from_utf8_lossy(head);
        let s = s.trim_start_matches('\u{feff}');
        let mut rest = s;
        let mut rows = 0;
        let (mut subs, mut vids) = (0, 0);
        while !rest.is_empty() && rows < 40 {
            let (f, _, next) = csv_record(rest);
            rest = next;
            rows += 1;
            if f.iter()
                .any(|x| crate::import::channel_id_ok(x.trim()) || x.contains("/channel/"))
            {
                subs += 1;
            } else if f.first().is_some_and(|x| video_id_ok(x.trim()))
                && f.get(1)
                    .is_some_and(|x| x.trim().starts_with(|c: char| c.is_ascii_digit()))
            {
                vids += 1;
            }
        }
        return if subs > 0 {
            Some((Kind::Subscriptions, false))
        } else if vids > 0 {
            Some((Kind::Playlist, false))
        } else {
            None
        };
    }
    None
}

fn parse_find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

fn candidate(name: &str) -> bool {
    let l = name.to_lowercase();
    l.ends_with(".html") || l.ends_with(".htm") || l.ends_with(".json") || l.ends_with(".csv")
}

fn read_head(r: &mut dyn Read) -> Vec<u8> {
    let mut head = Vec::new();
    let _ = r.take(256 * 1024).read_to_end(&mut head);
    head
}

fn walk(dir: &Path, depth: usize, seen: &mut usize, out: &mut Vec<PathBuf>) -> io::Result<()> {
    if depth > MAX_DEPTH {
        return Ok(());
    }
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        *seen += 1;
        if *seen > MAX_FOLDER_FILES {
            return Ok(());
        }
        // Links are never followed: a link could lead anywhere on the Mac.
        let Ok(m) = std::fs::symlink_metadata(e.path()) else {
            continue;
        };
        if m.is_dir() {
            walk(&e.path(), depth + 1, seen, out)?;
        } else if m.is_file() && candidate(&e.file_name().to_string_lossy()) {
            out.push(e.path());
        }
    }
    Ok(())
}

/// The usable files of what the person picked: a zip, a folder or one file.
pub fn list(path: &Path) -> Result<Vec<Item>> {
    let meta = std::fs::metadata(path).map_err(err)?;
    let mut items = Vec::new();
    let mut sniffed = 0;
    if meta.is_dir() {
        let (mut paths, mut seen) = (Vec::new(), 0);
        walk(path, 0, &mut seen, &mut paths).map_err(err)?;
        paths.sort();
        for p in paths {
            if sniffed >= MAX_FILES_SNIFFED {
                break;
            }
            sniffed += 1;
            let name = p.to_string_lossy().into_owned();
            let Ok(f) = File::open(&p) else { continue };
            if let Some((kind, json)) = sniff(&name, &read_head(&mut &f)) {
                items.push(Item {
                    name,
                    kind,
                    json,
                    loc: Loc::File(p),
                });
            }
        }
    } else {
        let mut f = File::open(path).map_err(err)?;
        let mut magic = [0u8; 4];
        let n = f.read(&mut magic).map_err(err)?;
        if n == 4 && magic[..2] == *b"PK" {
            let entries = zip::entries(&mut f, candidate).map_err(err)?;
            for e in entries {
                if sniffed >= MAX_FILES_SNIFFED {
                    break;
                }
                sniffed += 1;
                let Ok(mut r) = zip::open(&f, &e, MAX_RATIO) else {
                    continue;
                };
                if let Some((kind, json)) = sniff(&e.name, &read_head(&mut r)) {
                    items.push(Item {
                        name: e.name.clone(),
                        kind,
                        json,
                        loc: Loc::Zip(path.to_owned(), e),
                    });
                }
            }
        } else {
            let name = path.to_string_lossy().into_owned();
            if let Some((kind, json)) =
                sniff(&name, &read_head(&mut File::open(path).map_err(err)?))
            {
                items.push(Item {
                    name,
                    kind,
                    json,
                    loc: Loc::File(path.to_owned()),
                });
            }
        }
    }
    if items.is_empty() {
        return Err(StoreError::Import(
            "no YouTube history, subscriptions or playlists were found in that. In Google Takeout, choose YouTube and YouTube Music, then give Mica the .zip it makes."
                .into(),
        ));
    }
    Ok(items)
}

fn open(it: &Item) -> io::Result<Box<dyn Read>> {
    match &it.loc {
        Loc::File(p) => Ok(Box::new(File::open(p)?.take(MAX_HISTORY_BYTES))),
        Loc::Zip(p, e) => Ok(Box::new(zip::open(&File::open(p)?, e, MAX_RATIO)?)),
    }
}

fn small(it: &Item) -> Result<Vec<u8>> {
    let mut b = Vec::new();
    open(it)
        .and_then(|r| r.take(MAX_FILE_BYTES as u64 + 1).read_to_end(&mut b))
        .map_err(err)?;
    text(&b)?;
    Ok(b)
}

/// Gives entries whose date could not be read a time from their place in the list (Takeout
/// lists the newest first): a second apart from the neighbour that has one.
struct Dater<T> {
    last: Option<i64>,
    since: i64,
    pending: Vec<T>,
    now: i64,
}

impl<T> Dater<T> {
    fn new() -> Self {
        Dater {
            last: None,
            since: 0,
            pending: Vec::new(),
            now: now_ms(),
        }
    }

    /// `out(item, time, approximate)`; false from it stops.
    fn push(&mut self, it: T, at: Option<i64>, out: &mut dyn FnMut(T, i64, bool) -> bool) -> bool {
        match at.filter(|t| *t <= self.now + 86_400_000) {
            Some(g) => {
                let k = self.pending.len() as i64;
                for (j, p) in self.pending.drain(..).enumerate() {
                    if !out(p, g + (k - j as i64) * 1000, true) {
                        return false;
                    }
                }
                self.last = Some(g);
                self.since = 0;
                out(it, g, false)
            }
            None => match self.last {
                Some(l) => {
                    self.since += 1;
                    out(it, l - self.since * 1000, true)
                }
                None => {
                    if self.pending.len() < 1_000_000 {
                        self.pending.push(it);
                    }
                    true
                }
            },
        }
    }

    fn finish(&mut self, out: &mut dyn FnMut(T, i64, bool) -> bool) {
        for (j, p) in self.pending.drain(..).enumerate() {
            if !out(p, NO_DATES_BASE - j as i64 * 1000, true) {
                return;
            }
        }
    }
}

/// Every watch and search of a history file with its time. `out(entry, time, approximate)`
/// returns false to stop.
fn history(
    it: &Item,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Entry, i64, bool) -> bool,
) -> Result<()> {
    let mut r = open(it).map_err(err)?;
    let mut dater = Dater::<Entry>::new();
    let mut count = 0usize;
    let mut stopped = false;
    let mut each = |e: Entry| -> bool {
        if cancel.load(Ordering::Relaxed) {
            stopped = true;
            return false;
        }
        count += 1;
        if count > MAX_ROWS * 2 {
            return false;
        }
        let at = match &e {
            Entry::Watch { at, .. } | Entry::Search { at, .. } => *at,
            Entry::Skipped(_) => return out(e, 0, false),
        };
        dater.push(e, at, out)
    };
    if it.json {
        parse::json_stream(&mut r, &mut each).map_err(err)?;
    } else {
        parse::html_stream(&mut r, &mut each).map_err(err)?;
    }
    if stopped || cancel.load(Ordering::Relaxed) {
        return Err(cancelled());
    }
    dater.finish(out);
    Ok(())
}

/// What a Takeout holds, counted before anything is written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    pub watched: usize,
    /// YouTube Music: counted for taste, never in History.
    pub music: usize,
    pub searches: usize,
    pub channels: usize,
    pub playlists: usize,
    pub playlist_videos: usize,
    /// Ads and removed videos left out.
    pub skipped: usize,
    /// Entries whose date could not be read; they keep their place in the list.
    pub approx_dates: usize,
    pub files: usize,
}

impl Summary {
    pub fn is_empty(&self) -> bool {
        self.watched + self.music + self.searches + self.channels + self.playlist_videos == 0
    }

    /// Items that writing will go through (for a progress bar).
    pub fn total(&self, p: &Parts) -> usize {
        (if p.history {
            self.watched + if p.learn { self.music } else { 0 }
        } else {
            0
        }) + if p.searches { self.searches } else { 0 }
            + if p.subscriptions { self.channels } else { 0 }
            + if p.playlists { self.playlist_videos } else { 0 }
    }
}

fn playlist_rows(it: &Item) -> Result<Vec<(String, i64)>> {
    let b = small(it)?;
    let mut rest = text(&b)?;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    while !rest.is_empty() {
        let (f, _, next) = csv_record(rest);
        rest = next;
        let id = f.first().map(|s| s.trim()).unwrap_or("");
        if video_id_ok(id) && seen.insert(id.to_owned()) {
            let at = f.get(1).and_then(|t| date::iso(t)).unwrap_or(0);
            out.push((id.to_owned(), at));
        }
    }
    Ok(out)
}

/// The name of a playlist: its file name without the folder, the extension and the
/// "-videos" Takeout adds.
fn playlist_title(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let base = base.rsplit_once('.').map_or(base, |(b, _)| b);
    let lower = base.to_lowercase();
    let cut = [
        "-videos",
        " videos",
        "-vídeos",
        "-vidéos",
        "-video",
        "-वीडियो",
    ]
    .iter()
    .find(|s| lower.ends_with(*s))
    .map_or(base.len(), |s| base.len() - s.len());
    let t = clean_text(&base[..cut]);
    if t.is_empty() {
        "Imported playlist".into()
    } else {
        t
    }
}

/// Count what is in the file (first pass): nothing is kept and nothing is written.
pub fn scan(path: &Path, cancel: &AtomicBool) -> Result<Summary> {
    let items = list(path)?;
    let mut s = Summary {
        files: items.len(),
        ..Default::default()
    };
    for it in &items {
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        match it.kind {
            Kind::History => {
                history(it, cancel, &mut |e, _, approx| {
                    match e {
                        Entry::Watch { music: true, .. } => s.music += 1,
                        Entry::Watch { .. } => s.watched += 1,
                        Entry::Search { .. } => s.searches += 1,
                        Entry::Skipped(Skip::Ad | Skip::Removed) => s.skipped += 1,
                    }
                    s.approx_dates += usize::from(approx);
                    true
                })?;
            }
            Kind::Subscriptions => {
                s.channels += takeout_csv(&small(it)?).map_or(0, |p| p.channels.len());
            }
            Kind::Playlist => {
                let n = playlist_rows(it)?.len();
                s.playlist_videos += n;
                s.playlists += usize::from(n > 0);
            }
        }
    }
    Ok(s)
}

/// Which parts the person ticked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parts {
    pub history: bool,
    /// Keep what only taste needs: YouTube Music plays and every search, not just the newest 200.
    pub learn: bool,
    pub searches: bool,
    pub subscriptions: bool,
    pub playlists: bool,
}

impl Parts {
    pub const ALL: Parts = Parts {
        history: true,
        learn: true,
        searches: true,
        subscriptions: true,
        playlists: true,
    };
}

/// What writing added (a second import of the same file: zeros).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Added {
    pub watched: usize,
    pub music: usize,
    pub searches: usize,
    pub channels: usize,
    pub playlist_videos: usize,
}

/// Write the ticked parts (second pass), in batches of 5,000, calling `progress(done)` after
/// each. Cancel stops between batches; what is written stays, and a second import carries on.
pub fn import(
    store: &Store,
    path: &Path,
    parts: Parts,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize),
) -> Result<Added> {
    let items = list(path)?;
    let mut added = Added::default();
    let mut done = 0usize;
    let mut first_searches = true;
    for it in &items {
        match it.kind {
            Kind::Subscriptions if parts.subscriptions => {
                if let Ok(plan) = takeout_csv(&small(it)?) {
                    added.channels += store.subscribe_all(&plan.channels, plan.source)?;
                    done += plan.channels.len();
                    progress(done);
                }
            }
            Kind::Playlist if parts.playlists => {
                let rows = playlist_rows(it)?;
                if !rows.is_empty() {
                    let n = rows.len();
                    added.playlist_videos +=
                        store.import_playlist(&playlist_title(&it.name), rows)?;
                    done += n;
                    progress(done);
                }
            }
            Kind::History if parts.history || parts.searches => {
                let (mut watches, mut music, mut searches): (
                    Vec<Watch>,
                    Vec<Watch>,
                    Vec<(String, i64)>,
                ) = (vec![], vec![], vec![]);
                let mut failed: Option<StoreError> = None;
                let mut flush = |w: &mut Vec<Watch>,
                                 m: &mut Vec<Watch>,
                                 q: &mut Vec<(String, i64)>,
                                 added: &mut Added,
                                 done: &mut usize,
                                 all: bool|
                 -> Result<()> {
                    if (all && !w.is_empty()) || w.len() >= BATCH {
                        *done += w.len();
                        added.watched += store.import_watches(std::mem::take(w))?;
                        progress(*done);
                    }
                    if (all && !m.is_empty()) || m.len() >= BATCH {
                        *done += m.len();
                        added.music += store.import_music(std::mem::take(m))?;
                        progress(*done);
                    }
                    if (all && !q.is_empty()) || q.len() >= BATCH {
                        *done += q.len();
                        let rows = std::mem::take(q);
                        added.searches +=
                            store.import_searches(rows, first_searches, parts.learn)?;
                        first_searches = false;
                        progress(*done);
                    }
                    Ok(())
                };
                let r = history(it, cancel, &mut |e, at, _| {
                    match e {
                        Entry::Watch {
                            video_id,
                            title,
                            channel,
                            music: m,
                            ..
                        } if parts.history => {
                            let w = Watch {
                                video_id,
                                title,
                                channel,
                                at,
                            };
                            if m {
                                if parts.learn {
                                    music.push(w);
                                }
                            } else {
                                watches.push(w);
                            }
                        }
                        Entry::Search { query, .. } if parts.searches => searches.push((query, at)),
                        _ => {}
                    }
                    if let Err(e) = flush(
                        &mut watches,
                        &mut music,
                        &mut searches,
                        &mut added,
                        &mut done,
                        false,
                    ) {
                        failed = Some(e);
                        return false;
                    }
                    true
                });
                if let Some(e) = failed {
                    return Err(e);
                }
                // What was read so far is kept, also when Cancel ended the pass.
                flush(
                    &mut watches,
                    &mut music,
                    &mut searches,
                    &mut added,
                    &mut done,
                    true,
                )?;
                r?;
            }
            _ => {}
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
    }
    Ok(added)
}

#[cfg(test)]
mod tests;
