//! A channel's public RSS file (`/feeds/videos.xml?channel_id=UC…`), read by a small
//! hand-written parser. The file is hostile input: size, depth, entry and text caps,
//! no DTD or entity definitions at all, and no panics (nothing indexes or unwraps).
//! RSS has no video lengths, so none are returned.

use crate::error::YtError;

/// Largest file read. A real file is 15 entries and about 15 KB.
pub const MAX_BYTES: usize = 512 * 1024;
const MAX_DEPTH: usize = 12;
const MAX_ENTRIES: usize = 30;
const MAX_TEXT: usize = 400;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RssEntry {
    pub video_id: String,
    pub title: String,
    /// Unix seconds.
    pub published: i64,
    /// The entry links to a `/shorts/` page.
    pub is_short: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RssFeed {
    pub channel_id: String,
    pub channel_title: String,
    /// In file order (newest first).
    pub entries: Vec<RssEntry>,
}

enum Tok<'a> {
    Start(&'a str, bool),
    End(&'a str),
    Text(&'a str),
}

/// The next token and the rest of the input. `Err` for anything not plain XML we accept.
fn next(s: &str) -> Result<Option<(Tok<'_>, &str)>, YtError> {
    let bad = |m: &str| YtError::Parse(format!("rss: {m}"));
    if s.is_empty() {
        return Ok(None);
    }
    let Some(rest) = s.strip_prefix('<') else {
        let end = s.find('<').unwrap_or(s.len());
        let (t, r) = s.split_at(end);
        return Ok(Some((Tok::Text(t), r)));
    };
    if let Some(r) = rest.strip_prefix("!--") {
        let end = r.find("-->").ok_or_else(|| bad("open comment"))?;
        return next(&r[end + 3..]);
    }
    if let Some(r) = rest.strip_prefix("![CDATA[") {
        let end = r.find("]]>").ok_or_else(|| bad("open cdata"))?;
        return Ok(Some((Tok::Text(&r[..end]), &r[end + 3..])));
    }
    if rest.starts_with('!') {
        return Err(bad("doctype or entity declarations are refused"));
    }
    if rest.starts_with('?') {
        let end = rest.find("?>").ok_or_else(|| bad("open declaration"))?;
        return next(&rest[end + 2..]);
    }
    let end = rest.find('>').ok_or_else(|| bad("open tag"))?;
    let (inner, after) = (&rest[..end], &rest[end + 1..]);
    if let Some(name) = inner.strip_prefix('/') {
        return Ok(Some((Tok::End(name.trim()), after)));
    }
    let (inner, selfclose) = match inner.strip_suffix('/') {
        Some(i) => (i, true),
        None => (inner, false),
    };
    Ok(Some((Tok::Start(inner, selfclose), after)))
}

fn tag_name(inner: &str) -> &str {
    inner.split(char::is_whitespace).next().unwrap_or("")
}

/// Replace the five predefined entities and numeric references; anything else is kept
/// as written (there are no definitions to expand).
fn unescape(t: &str) -> String {
    let mut out = String::with_capacity(t.len().min(MAX_TEXT * 4));
    let mut rest = t;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(semi) = rest.find(';').filter(|&k| k <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..semi];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => ent
                .strip_prefix('#')
                .and_then(|n| match n.strip_prefix(['x', 'X']) {
                    Some(h) => u32::from_str_radix(h, 16).ok(),
                    None => n.parse().ok(),
                })
                .and_then(char::from_u32)
                .filter(|c| !c.is_control() || c.is_whitespace()),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn clip(mut s: String) -> String {
    if let Some((i, _)) = s.char_indices().nth(MAX_TEXT) {
        s.truncate(i);
    }
    s
}

pub fn valid_video_id(s: &str) -> bool {
    s.len() == 11
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn valid_channel_id(s: &str) -> bool {
    s.len() == 24
        && s.starts_with("UC")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `2026-12-16T09:30:00+00:00` (also `Z` and fractions) as unix seconds.
pub fn parse_time(s: &str) -> Option<i64> {
    let s = s.trim();
    let num = |a: usize, b: usize| -> Option<i64> {
        let t = s.get(a..b)?;
        t.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| t.parse().ok())?
    };
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, se) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if s.as_bytes().get(4) != Some(&b'-')
        || s.as_bytes().get(7) != Some(&b'-')
        || !matches!(s.as_bytes().get(10), Some(b'T' | b't'))
        || !(1..=12).contains(&mo)
        || !(1..=31).contains(&d)
        || h > 23
        || mi > 59
        || se > 60
        || !(1970..=9999).contains(&y)
    {
        return None;
    }
    let mut tail = s.get(19..)?;
    if let Some(f) = tail.strip_prefix('.') {
        let n = f.bytes().take_while(u8::is_ascii_digit).count();
        tail = f.get(n..)?;
    }
    let off = if tail == "Z" || tail == "z" {
        0
    } else {
        let sign = match tail.as_bytes().first()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let (oh, om) = (tail.get(1..3)?, tail.get(4..6)?);
        if tail.len() != 6 || tail.as_bytes().get(3) != Some(&b':') {
            return None;
        }
        sign * (oh.parse::<i64>().ok()? * 3600 + om.parse::<i64>().ok()? * 60)
    };
    // Days from civil (Howard Hinnant).
    let (yy, m) = if mo <= 2 {
        (y - 1, mo + 9)
    } else {
        (y, mo - 3)
    };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * m + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + h * 3600 + mi * 60 + se - off)
}

/// Parse one channel file. Entries without a valid video id, title or time are dropped.
pub fn parse(bytes: &[u8]) -> Result<RssFeed, YtError> {
    if bytes.len() > MAX_BYTES {
        return Err(YtError::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| YtError::Parse("rss: utf8".into()))?;
    let mut feed = RssFeed::default();
    let mut path: Vec<&str> = Vec::new();
    let mut cur = RssEntry::default();
    let mut got_time = false;
    let mut s = text;
    while let Some((tok, rest)) = next(s)? {
        s = rest;
        match tok {
            Tok::Start(inner, selfclose) => {
                if path.len() >= MAX_DEPTH {
                    return Err(YtError::TooDeep);
                }
                let name = tag_name(inner);
                if name == "link" && path.contains(&"entry") && inner.contains("/shorts/") {
                    cur.is_short = true;
                }
                if !selfclose {
                    path.push(name);
                }
                if name == "entry" && !selfclose {
                    cur = RssEntry::default();
                    got_time = false;
                }
            }
            Tok::End(name) => {
                if path.pop() != Some(name) {
                    return Err(YtError::Parse("rss: tags do not match".into()));
                }
                if name == "entry" && !path.contains(&"entry") {
                    let e = std::mem::take(&mut cur);
                    if valid_video_id(&e.video_id)
                        && !e.title.is_empty()
                        && got_time
                        && feed.entries.len() < MAX_ENTRIES
                    {
                        feed.entries.push(e);
                    }
                }
            }
            Tok::Text(t) => {
                let in_entry = path.contains(&"entry");
                let leaf = path.last().copied().unwrap_or("");
                let parent = path.len().checked_sub(2).and_then(|i| path.get(i)).copied();
                let t = clip(unescape(t.trim()));
                if t.is_empty() {
                    continue;
                }
                match (in_entry, leaf, parent) {
                    (true, "yt:videoId", Some("entry")) => cur.video_id = t,
                    (true, "title", Some("entry")) => cur.title = t,
                    (true, "published", Some("entry")) => {
                        if let Some(v) = parse_time(&t) {
                            cur.published = v;
                            got_time = true;
                        }
                    }
                    (false, "yt:channelId", Some("feed")) => feed.channel_id = t,
                    (false, "title", Some("feed")) => feed.channel_title = t,
                    _ => {}
                }
            }
        }
    }
    if !path.is_empty() {
        return Err(YtError::Parse("rss: unclosed tags".into()));
    }
    // Since December 2026 the feed's own `yt:channelId` comes without the "UC" prefix.
    if feed.channel_id.len() == 22 {
        feed.channel_id.insert_str(0, "UC");
    }
    if !valid_channel_id(&feed.channel_id) {
        return Err(YtError::Parse("rss: no channel id".into()));
    }
    Ok(feed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns:yt="http://www.youtube.com/xml/schemas/2015" xmlns:media="http://search.yahoo.com/mrss/" xmlns="http://www.w3.org/2005/Atom">
 <link rel="self" href="http://www.youtube.com/feeds/videos.xml?channel_id=UCabcdefghijklmnopqrstuv"/>
 <id>yt:channel:abcdefghijklmnopqrstuv</id>
 <yt:channelId>UCabcdefghijklmnopqrstuv</yt:channelId>
 <title>Tom &amp; Jerry &#233;</title>
 <author><name>Tom</name></author>
 <entry>
  <id>yt:video:dQw4w9WgXcQ</id>
  <yt:videoId>dQw4w9WgXcQ</yt:videoId>
  <yt:channelId>UCabcdefghijklmnopqrstuv</yt:channelId>
  <title><![CDATA[First <one>]]></title>
  <link rel="alternate" href="https://www.youtube.com/shorts/dQw4w9WgXcQ"/>
  <published>2026-12-16T09:30:00+00:00</published>
  <media:group><media:title>First</media:title><media:community><media:statistics views="12"/></media:community></media:group>
 </entry>
 <entry>
  <yt:videoId>aaaaaaaaaaa</yt:videoId>
  <title>Second</title>
  <published>2026-12-15T10:30:00+01:00</published>
 </entry>
 <entry><yt:videoId>bad id</yt:videoId><title>Dropped</title><published>2026-12-15T10:30:00Z</published></entry>
</feed>"#;

    #[test]
    fn a_channel_id_without_the_uc_prefix_is_accepted() {
        let xml = GOOD.replacen(
            "<yt:channelId>UCabcdefghijklmnopqrstuv</yt:channelId>\n <title>Tom",
            "<yt:channelId>abcdefghijklmnopqrstuv</yt:channelId>\n <title>Tom",
            1,
        );
        assert_eq!(
            parse(xml.as_bytes()).unwrap().channel_id,
            "UCabcdefghijklmnopqrstuv"
        );
    }

    #[test]
    fn reads_a_real_shaped_file() {
        let f = parse(GOOD.as_bytes()).unwrap();
        assert_eq!(f.channel_id, "UCabcdefghijklmnopqrstuv");
        assert_eq!(f.channel_title, "Tom & Jerry é");
        assert_eq!(f.entries.len(), 2);
        assert_eq!(f.entries[0].title, "First <one>");
        assert!(f.entries[0].is_short && !f.entries[1].is_short);
        assert_eq!(f.entries[0].published, 1_797_413_400);
        assert_eq!(f.entries[1].published, 1_797_413_400 - 86_400);
    }

    #[test]
    fn times() {
        assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_time("2000-03-01T00:00:00.5Z"), Some(951_868_800));
        assert_eq!(parse_time("2026-13-01T00:00:00Z"), None);
        assert_eq!(parse_time("garbage"), None);
        assert_eq!(parse_time("2026-12-16T09:30:00"), None);
        assert_eq!(parse_time("é"), None);
    }

    #[test]
    fn hostile_files_are_refused_without_panicking() {
        let doctype = "<?xml version=\"1.0\"?><!DOCTYPE f [<!ENTITY a \"aaaa\">]><feed>&a;</feed>";
        assert!(parse(doctype.as_bytes()).is_err());
        let deep = format!("{}{}", "<a>".repeat(200), "</a>".repeat(200));
        assert_eq!(parse(deep.as_bytes()), Err(YtError::TooDeep));
        let big = vec![b' '; MAX_BYTES + 1];
        assert_eq!(parse(&big), Err(YtError::TooLarge));
        for bad in [
            "",
            "<",
            "<feed",
            "<feed></oops>",
            "<feed><a></feed>",
            "<!-- open",
            "<![CDATA[ open",
            "<feed>&#xFFFFFFFFFF;&#0;&;&&&</feed>",
            "\u{feff}<feed>é</feed>",
        ] {
            let _ = parse(bad.as_bytes());
        }
        assert!(parse(&[0xff, 0xfe, 0x3c]).is_err());
        // Entity names are never expanded into more than they are.
        let f = "<feed><yt:channelId>UCabcdefghijklmnopqrstuv</yt:channelId><title>&lol;&lol;</title></feed>";
        assert_eq!(parse(f.as_bytes()).unwrap().channel_title, "&lol;&lol;");
    }

    #[test]
    fn titles_are_clipped_and_entries_capped() {
        let mut x = String::from(
            "<feed><yt:channelId>UCabcdefghijklmnopqrstuv</yt:channelId><title>c</title>",
        );
        for i in 0..100 {
            x += &format!(
                "<entry><yt:videoId>{i:011}</yt:videoId><title>{}</title><published>2026-01-01T00:00:00Z</published></entry>",
                "é".repeat(5000)
            );
        }
        x += "</feed>";
        let f = parse(x.as_bytes()).unwrap_err();
        assert_eq!(f, YtError::TooLarge);
        let x = x.replace(&"é".repeat(5000), &"é".repeat(600));
        let f = parse(x.as_bytes()).unwrap();
        assert_eq!(f.entries.len(), MAX_ENTRIES);
        assert_eq!(f.entries[0].title.chars().count(), MAX_TEXT);
    }
}
