//! The entries of Takeout's history files, one at a time, from a stream: the HTML (cut at each
//! `outer-cell`) and the JSON (cut at each top-level object). Nothing larger than one entry is
//! ever held, so a file of hundreds of thousands of rows takes a few megabytes.

use std::io::{self, Read};

use serde::Deserialize;

use super::date;
use crate::import::{invisible, unescape_xml};

/// The biggest single entry accepted (a real one is under 2 KB).
const MAX_ENTRY: usize = 256 * 1024;
pub const MAX_TEXT_CHARS: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Skip {
    /// "From Google Ads".
    Ad,
    /// A video that is gone, or an entry that is not a video or a search.
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Watch {
        video_id: String,
        title: String,
        channel: String,
        at: Option<i64>,
        music: bool,
    },
    Search {
        query: String,
        at: Option<i64>,
    },
    Skipped(Skip),
}

/// One line of plain text: whitespace and control characters become single spaces, bidi and
/// zero-width marks are dropped (but not the joiners that Hindi, Tamil and Bengali use), then
/// the length is capped.
pub fn clean_text(t: &str) -> String {
    let joiner = |c: char| c == '\u{200C}' || c == '\u{200D}';
    let words: Vec<String> = t
        .split(|c: char| c.is_whitespace() || (c.is_control()))
        .map(|w| {
            w.chars()
                .filter(|c| joiner(*c) || !invisible(*c))
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .collect();
    words.join(" ").chars().take(MAX_TEXT_CHARS).collect()
}

pub fn video_id_ok(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The video id of a watch, Shorts or youtu.be link.
pub fn video_of(url: &str) -> Option<&str> {
    let id = if let Some(i) = url.find("watch?v=").or_else(|| url.find("&v=")) {
        let rest = &url[i..];
        &rest[rest.find("v=")? + 2..]
    } else if let Some(i) = url.find("youtu.be/") {
        &url[i + 9..]
    } else {
        &url[url.find("/shorts/")? + 8..]
    };
    let id = id.get(..11)?;
    video_id_ok(id).then_some(id)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => match (hex(b[i + 1]), hex(b[i + 2])) {
                (Some(h), Some(l)) => {
                    out.push(h * 16 + l);
                    i += 2;
                }
                _ => out.push(b'%'),
            },
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

/// The words of a YouTube search link.
pub fn query_of(url: &str) -> Option<String> {
    let i = url.find("search_query=")?;
    let q = url[i + 13..].split(['&', '#']).next()?;
    let q = clean_text(&percent_decode(q));
    (!q.is_empty()).then_some(q)
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn text_of(html: &str) -> String {
    clean_text(&unescape_xml(&strip_tags(html)))
}

/// Anchors `<a href="…">inner</a>` of a piece of HTML: (href, inner).
fn anchors(s: &str) -> Vec<(String, &str)> {
    let mut out = vec![];
    let mut rest = s;
    while let Some(i) = rest.find("<a ") {
        rest = &rest[i + 3..];
        let Some(end) = rest.find("</a>") else { break };
        let tag = &rest[..end];
        let Some(gt) = tag.find('>') else { break };
        let href = tag[..gt]
            .find("href=\"")
            .and_then(|h| {
                let v = &tag[h + 6..gt];
                v.find('"').map(|q| unescape_xml(&v[..q]))
            })
            .unwrap_or_default();
        out.push((href, &tag[gt + 1..]));
        rest = &rest[end + 4..];
    }
    out
}

fn is_channel_link(href: &str) -> bool {
    ["/channel/", "/@", "/user/", "/c/"]
        .iter()
        .any(|p| href.contains(p))
}

/// One `outer-cell` of watch-history.html or search-history.html.
pub fn html_entry(e: &str) -> Entry {
    let header_end = e.find("</p>").unwrap_or(0).min(600);
    let music = e[..header_end].contains("YouTube Music")
        || e.find("Products:</b>")
            .is_some_and(|i| e[i..(i + 120).min(e.len())].contains("YouTube Music"));
    if e.contains("Google Ads") {
        return Entry::Skipped(Skip::Ad);
    }
    let body_at = e.find("mdl-typography--body-1\">").map(|i| i + 24);
    let body = body_at.map_or("", |i| {
        &e[i..i + e[i..].find("</div>").unwrap_or(e.len() - i)]
    });
    let links = anchors(body);
    let Some((href, inner)) = links.first() else {
        return Entry::Skipped(Skip::Removed);
    };
    let after = body.rfind("</a>").map_or(body, |i| &body[i + 4..]);
    let when = text_of(after.rsplit("<br>").next().unwrap_or(after));
    let at = date::localized(&when);
    if let Some(q) = query_of(href) {
        return Entry::Search { query: q, at };
    }
    let Some(id) = video_of(href) else {
        return Entry::Skipped(Skip::Removed);
    };
    let title = text_of(inner);
    // A removed or private video shows its own address as its title.
    if title.is_empty() || title.starts_with("http") && !title.contains(' ') {
        return Entry::Skipped(Skip::Removed);
    }
    let channel = links
        .get(1)
        .filter(|(h, _)| is_channel_link(h))
        .map(|(_, t)| text_of(t))
        .unwrap_or_default();
    Entry::Watch {
        video_id: id.to_owned(),
        title,
        channel,
        at,
        music,
    }
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    let first = *n.first()?;
    let mut i = 0;
    while let Some(p) = h.get(i..)?.iter().position(|&b| b == first) {
        let at = i + p;
        if h.get(at..at + n.len())? == n {
            return Some(at);
        }
        i = at + 1;
    }
    None
}

fn too_big() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "an entry in the file is far too large",
    )
}

/// Read every `outer-cell` of an HTML history file.
pub fn html_stream(r: &mut dyn Read, f: &mut dyn FnMut(Entry) -> bool) -> io::Result<()> {
    const MARK: &[u8] = b"class=\"outer-cell";
    let mut buf: Vec<u8> = Vec::with_capacity(512 * 1024);
    let mut chunk = vec![0u8; 256 * 1024];
    let mut pos: Option<usize> = None;
    loop {
        let n = r.read(&mut chunk)?;
        buf.extend_from_slice(&chunk[..n]);
        loop {
            let s = match pos {
                Some(s) => s,
                None => match find(&buf, MARK) {
                    Some(s) => *pos.insert(s),
                    None => break,
                },
            };
            let from = s + MARK.len();
            let Some(e) = find(&buf[from..], MARK) else {
                break;
            };
            let end = from + e;
            if !f(html_entry(&String::from_utf8_lossy(&buf[s..end]))) {
                return Ok(());
            }
            pos = Some(end);
        }
        match pos {
            Some(s) => {
                buf.drain(..s);
                pos = Some(0);
            }
            None if buf.len() > MARK.len() => {
                let keep = buf.len() - MARK.len();
                buf.drain(..keep);
            }
            None => {}
        }
        if n == 0 {
            if pos.is_some() {
                f(html_entry(&String::from_utf8_lossy(&buf)));
            }
            return Ok(());
        }
        if buf.len() > MAX_ENTRY + chunk.len() {
            return Err(too_big());
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct JsonLink {
    name: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct JsonEntry {
    header: String,
    title: String,
    #[serde(rename = "titleUrl")]
    title_url: String,
    subtitles: Vec<JsonLink>,
    time: String,
    products: Vec<String>,
    details: Vec<JsonLink>,
}

/// The words Takeout puts before a title ("Watched ", "Angesehen "), learnt from the first
/// entries because the language is the account's.
fn common_prefix(titles: &[String]) -> usize {
    let first: Vec<&str> = titles.iter().filter_map(|t| t.split(' ').next()).collect();
    let Some(top) = first
        .iter()
        .max_by_key(|w| first.iter().filter(|x| x == w).count())
    else {
        return 0;
    };
    if first.iter().filter(|w| *w == top).count() * 10 < titles.len() * 7 {
        return 0;
    }
    let mut len = top.len() + 1;
    // a second word that nearly all share ("Watched a ..." is not one; "Eu assisti a" is)
    let rest: Vec<&str> = titles
        .iter()
        .filter(|t| t.starts_with(*top))
        .filter_map(|t| t.get(len..)?.split(' ').next())
        .collect();
    if let Some(w2) = rest
        .iter()
        .max_by_key(|w| rest.iter().filter(|x| x == w).count())
        && rest.iter().filter(|w| *w == w2).count() * 10 >= titles.len() * 9
        && w2.chars().all(char::is_lowercase)
        && w2.len() <= 4
    {
        len += w2.len() + 1;
    }
    len
}

fn json_entry(j: &JsonEntry, prefix: usize) -> Entry {
    if j.details.iter().any(|d| d.name.contains("Google Ads")) {
        return Entry::Skipped(Skip::Ad);
    }
    let music = j.header.contains("YouTube Music")
        || j.products.iter().any(|p| p.contains("YouTube Music"));
    let at = date::iso(&j.time);
    if let Some(q) = query_of(&j.title_url) {
        return Entry::Search { query: q, at };
    }
    let Some(id) = video_of(&j.title_url) else {
        return Entry::Skipped(Skip::Removed);
    };
    let title = clean_text(j.title.get(prefix..).unwrap_or(""));
    if title.is_empty() || title.starts_with("http") && !title.contains(' ') {
        return Entry::Skipped(Skip::Removed);
    }
    Entry::Watch {
        video_id: id.to_owned(),
        title,
        channel: j
            .subtitles
            .first()
            .map(|s| clean_text(&s.name))
            .unwrap_or_default(),
        at,
        music,
    }
}

/// Every top-level object of a JSON array, parsed one at a time.
pub fn json_stream(r: &mut dyn Read, f: &mut dyn FnMut(Entry) -> bool) -> io::Result<()> {
    let mut chunk = vec![0u8; 256 * 1024];
    let (mut depth, mut in_str, mut esc) = (0u32, false, false);
    let mut obj: Vec<u8> = Vec::new();
    let mut first: Vec<JsonEntry> = Vec::new();
    let mut prefix: Option<usize> = None;
    let mut seen = 0usize;
    let mut emit = |j: JsonEntry, prefix: &mut Option<usize>, first: &mut Vec<JsonEntry>| -> bool {
        match *prefix {
            Some(p) => f(json_entry(&j, p)),
            None => {
                first.push(j);
                if first.len() < 200 {
                    return true;
                }
                let p = prefix_of(first);
                *prefix = Some(p);
                first.drain(..).all(|j| f(json_entry(&j, p)))
            }
        }
    };
    loop {
        let n = r.read(&mut chunk)?;
        for &b in &chunk[..n] {
            if depth > 0 {
                obj.push(b);
                if obj.len() > MAX_ENTRY {
                    return Err(too_big());
                }
            }
            if in_str {
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == b'"' {
                    in_str = false;
                }
                continue;
            }
            match b {
                b'"' => in_str = true,
                b'{' => {
                    if depth == 0 {
                        obj.clear();
                        obj.push(b);
                    }
                    depth += 1;
                }
                b'}' if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        seen += 1;
                        // A broken object is one skipped entry, not the end of the file.
                        let e = serde_json::from_slice::<JsonEntry>(&obj).unwrap_or_default();
                        if !emit(e, &mut prefix, &mut first) {
                            return Ok(());
                        }
                    }
                }
                _ => {}
            }
        }
        if n == 0 {
            break;
        }
    }
    let _ = seen;
    if prefix.is_none() {
        let p = prefix_of(&first);
        for j in first.drain(..) {
            if !f(json_entry(&j, p)) {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn prefix_of(first: &[JsonEntry]) -> usize {
    let t: Vec<String> = first
        .iter()
        .filter(|j| video_of(&j.title_url).is_some())
        .map(|j| j.title.clone())
        .collect();
    common_prefix(&t)
}
