//! Subscription importers: pure functions from untrusted file bytes to an [`ImportPlan`].
//! Apply a plan with `Store::subscribe_all(&plan.channels, plan.source)`.

use std::io::Read;

use crate::{ChannelRow, Result, StoreError, VideoRow};
use std::collections::HashSet;

/// Largest file accepted; real subscription lists are far smaller.
pub const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;
/// Largest watch/search history or account import payload accepted.
pub const MAX_HISTORY_BYTES: usize = 50 * 1024 * 1024;
/// Most channels one import may add.
pub const MAX_CHANNELS: usize = 20_000;
/// Most history or search entries one import may add.
pub const MAX_HISTORY_ENTRIES: usize = 20_000;
pub const MAX_TITLE_CHARS: usize = 200;
const MAX_TOPIC_CHARS: usize = 60;
const MAX_TOPICS: usize = 50;
const MAX_URL_CHARS: usize = 2048;
/// Year 2100-01-01T00:00:00Z in unix milliseconds.
const MAX_TIMESTAMP_MS: i64 = 4_102_444_800_000;
/// 7 days in seconds.
const MAX_DURATION_S: i64 = 604_800;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportPlan {
    /// The `subscription.source` value: `takeout` or `opml`.
    pub source: &'static str,
    pub channels: Vec<ChannelRow>,
    /// Lines or entries that were not a valid channel.
    pub skipped: usize,
    /// Channels listed more than once (kept once).
    pub duplicates: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedHistory {
    pub video_id: String,
    pub title: String,
    pub channel_id: Option<String>,
    pub channel_title: String,
    pub watched_at_ms: i64,
    pub is_short: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryImportPlan {
    pub entries: Vec<ImportedHistory>,
    pub skipped: usize,
    pub duplicates: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchImportPlan {
    /// `(query, time in ms)`, newest first; time is 0 when the entry had none.
    pub queries: Vec<(String, i64)>,
    pub skipped: usize,
    pub duplicates: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AccountImportPlan {
    pub channels: Vec<ChannelRow>,
    pub history: Vec<ImportedHistory>,
    pub watch_later: Vec<VideoRow>,
    pub home_videos: Vec<VideoRow>,
    /// Channel pictures for `home_videos`, by video id (checked image hosts only).
    pub home_avatars: std::collections::HashMap<String, String>,
    pub home_topics: Vec<String>,
    /// YouTube's live home feed for the signed-in account (sync only), no Shorts.
    pub live_home: Vec<VideoRow>,
    /// The personal topic chips above that feed, each with its own videos (at most
    /// `MAX_LIVE_CHIPS`). Their channel pictures are in `home_avatars` too.
    pub live_chips: Vec<(String, Vec<VideoRow>)>,
    pub skipped: usize,
}

const MAX_LIVE_CHIPS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetectedImport {
    Subscriptions(ImportPlan),
    History(HistoryImportPlan),
    Searches(SearchImportPlan),
}

/// `UC` and 22 more characters of YouTube's id alphabet.
fn channel_id_ok(id: &str) -> bool {
    id.len() == 24
        && id.starts_with("UC")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// 11 characters of YouTube's video id alphabet (`[A-Za-z0-9_-]`).
fn video_id_ok(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Extract a valid 11-char YouTube video id from a watch, youtu.be, shorts, or embed URL.
fn extract_video_id(url: &str) -> Option<&str> {
    let url = url.trim();
    if let Some(i) = url.find("watch?").or_else(|| url.find("watch&")) {
        let query = &url[i + 6..];
        for param in query.split(['&', '#']) {
            if let Some(val) = param.strip_prefix("v=")
                && video_id_ok(val)
            {
                return Some(val);
            }
        }
    }
    for marker in ["youtu.be/", "/shorts/", "/embed/"] {
        if let Some(i) = url.find(marker) {
            let rest = &url[i + marker.len()..];
            let id = rest.split(['?', '&', '#', '/']).next().unwrap_or(rest);
            if video_id_ok(id) {
                return Some(id);
            }
        }
    }
    None
}

/// Validate an `https:` image URL from a known YouTube/Google image host.
fn safe_image_url(url: &str) -> Option<String> {
    let u = url.trim();
    if u.len() > MAX_URL_CHARS || !u.starts_with("https://") {
        return None;
    }
    if u.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let after_scheme = &u[8..];
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let allowed = [
        "ytimg.com",
        "ggpht.com",
        "googleusercontent.com",
        "youtube.com",
    ];
    let ok = allowed
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")));
    if ok { Some(u.to_owned()) } else { None }
}

/// Invisible characters that can reorder or hide text (bidi controls, zero-width marks).
fn invisible(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

/// One line of plain text: whitespace and control characters become single spaces,
/// invisible formatting characters are dropped, then the length is capped.
fn clean_text(t: &str, max_chars: usize) -> String {
    let words: Vec<String> = t
        .split(|c: char| c.is_whitespace() || c.is_control())
        .map(|w| w.chars().filter(|c| !invisible(*c)).collect::<String>())
        .filter(|w| !w.is_empty())
        .collect();
    words.join(" ").chars().take(max_chars).collect()
}

fn clean_title(t: &str, id: &str) -> String {
    let t = clean_text(t, MAX_TITLE_CHARS);
    if t.is_empty() { id.to_owned() } else { t }
}

fn text_with_limit<'a>(bytes: &'a [u8], max: usize, label: &str) -> Result<&'a str> {
    if bytes.len() > max {
        return Err(StoreError::Import(format!(
            "the file is too large for a {label}"
        )));
    }
    let s = std::str::from_utf8(bytes)
        .map_err(|_| StoreError::Import("the file is not UTF-8 text".into()))?;
    Ok(s.strip_prefix('\u{feff}').unwrap_or(s))
}

fn text(bytes: &[u8]) -> Result<&str> {
    text_with_limit(bytes, MAX_FILE_BYTES, "subscription list")
}

struct Builder {
    plan: ImportPlan,
    seen: HashSet<String>,
}

impl Builder {
    fn new(source: &'static str) -> Builder {
        Builder {
            plan: ImportPlan {
                source,
                channels: vec![],
                skipped: 0,
                duplicates: 0,
            },
            seen: HashSet::new(),
        }
    }

    fn skip(&mut self) {
        self.plan.skipped += 1;
    }

    fn add(&mut self, id: &str, title: &str) -> Result<()> {
        let id = id.trim();
        if !channel_id_ok(id) {
            self.skip();
        } else if !self.seen.insert(id.to_owned()) {
            self.plan.duplicates += 1;
        } else if self.plan.channels.len() == MAX_CHANNELS {
            return Err(StoreError::Import(format!(
                "the file lists more than {MAX_CHANNELS} channels"
            )));
        } else {
            self.plan.channels.push(ChannelRow {
                id: id.to_owned(),
                title: clean_title(title, id),
                handle: None,
                avatar_url: None,
            });
        }
        Ok(())
    }

    fn finish(self, kind: &str) -> Result<ImportPlan> {
        if self.plan.channels.is_empty() && self.plan.duplicates == 0 {
            return Err(StoreError::Import(format!(
                "no channels found; is this a {kind} file?"
            )));
        }
        Ok(self.plan)
    }
}

/// One CSV record (RFC 4180: a field that starts with `"` is quoted, `""` inside it is a
/// quote). `\n`, `\r\n` and a lone `\r` end a record. Returns the fields, whether a quote
/// was left open at the end of the input, and the rest of the input.
fn csv_record(s: &str) -> (Vec<String>, bool, &str) {
    let mut fields = vec![];
    let mut field = String::new();
    let (mut quoted, mut at_start) = (false, true);
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek().is_some_and(|&(_, n)| n == '"') => {
                    field.push('"');
                    chars.next();
                }
                '"' => quoted = false,
                c => field.push(c),
            }
            continue;
        }
        match c {
            '"' if at_start => {
                quoted = true;
                at_start = false;
            }
            ',' => {
                fields.push(std::mem::take(&mut field));
                at_start = true;
            }
            '\n' | '\r' => {
                fields.push(field);
                let mut end = i + 1;
                if c == '\r' && s[end..].starts_with('\n') {
                    end += 1;
                }
                return (fields, false, &s[end..]);
            }
            c => {
                field.push(c);
                at_start = false;
            }
        }
    }
    fields.push(field);
    (fields, quoted, "")
}

/// Google Takeout's `subscriptions.csv`: `Channel Id, Channel Url, Channel Title` rows
/// after a header row whose wording depends on the account language. The first row is
/// taken as the header when it holds no channel id or channel URL.
pub fn takeout_csv(bytes: &[u8]) -> Result<ImportPlan> {
    let mut rest = text(bytes)?;
    let mut b = Builder::new("takeout");
    let mut first = true;
    while !rest.is_empty() {
        let (fields, unterminated, next) = csv_record(rest);
        rest = next;
        if unterminated {
            // A quote left open swallowed the rest of the file: one bad record.
            b.skip();
            break;
        }
        let looks_like_data = fields
            .iter()
            .any(|f| channel_id_ok(f.trim()) || f.contains("/channel/"));
        let header = std::mem::replace(&mut first, false) && !looks_like_data;
        if header || fields.iter().all(|f| f.trim().is_empty()) {
            continue;
        }
        let title = fields.get(2).map(String::as_str).unwrap_or("");
        b.add(&fields[0], title)?;
    }
    b.finish("Google Takeout subscriptions.csv")
}

/// XML entities. Entities are at most 10 bytes long, so an unknown `&` costs a bounded
/// look-ahead (an attribute of a million `&` stays linear).
fn unescape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let entity = rest
            .bytes()
            .take(12)
            .position(|b| b == b';')
            .and_then(|end| {
                let ent = &rest[1..end];
                let c = match ent {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    _ => ent
                        .strip_prefix("#x")
                        .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
                        .and_then(|h| u32::from_str_radix(h, 16).ok())
                        .or_else(|| {
                            ent.strip_prefix('#')
                                .filter(|d| d.bytes().all(|b| b.is_ascii_digit()))
                                .and_then(|d| d.parse().ok())
                        })
                        .and_then(char::from_u32),
                };
                Some((c?, end))
            });
        match entity {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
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

/// The body of one tag up to its closing `>`, ignoring `>` inside quoted values; and the
/// rest of the input after it.
fn tag_body(s: &str) -> (&str, &str) {
    let mut quote = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '>') => return (&s[..i], &s[i + 1..]),
            _ => {}
        }
    }
    (s, "")
}

/// Unescaped `name="value"` / `name='value'` pairs of one tag body.
fn attributes(tag: &str) -> Vec<(&str, String)> {
    let mut out = vec![];
    let mut rest = tag;
    while let Some(eq) = rest.find('=') {
        let name = rest[..eq]
            .trim()
            .rsplit(char::is_whitespace)
            .next()
            .unwrap_or("");
        let after = rest[eq + 1..].trim_start();
        let Some(q) = after.chars().next().filter(|c| *c == '"' || *c == '\'') else {
            break;
        };
        let Some(close) = after[1..].find(q) else {
            break;
        };
        out.push((name, unescape_xml(&after[1..1 + close])));
        rest = &after[close + 2..];
    }
    out
}

/// The `channel_id` of a YouTube channel feed URL
/// (`https://www.youtube.com/feeds/videos.xml?channel_id=UC…`), or of a
/// `/channel/UC…` page URL.
fn channel_of(url: &str) -> Option<&str> {
    if let Some(i) = url.find("channel_id=") {
        let id = &url[i + 11..];
        return Some(id.split(['&', '#']).next().unwrap_or(id));
    }
    let i = url.find("/channel/")?;
    let id = &url[i + 9..];
    Some(id.split(['/', '?', '#']).next().unwrap_or(id))
}

/// The input with every `<!-- … -->` comment removed, so commented-out outlines are
/// not imported.
fn without_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("<!--") {
        out.push_str(&rest[..i]);
        rest = rest[i + 4..]
            .find("-->")
            .map_or("", |e| &rest[i + 4 + e + 3..]);
    }
    out.push_str(rest);
    out
}

/// OPML subscription lists (FreeTube, NewPipe, the old YouTube export, feed readers):
/// every `<outline>` whose `xmlUrl` is a YouTube channel feed or page.
pub fn opml(bytes: &[u8]) -> Result<ImportPlan> {
    let s = without_comments(text(bytes)?);
    if !s.contains("<opml") {
        return Err(StoreError::Import("this is not an OPML file".into()));
    }
    let mut b = Builder::new("opml");
    let mut rest = s.as_str();
    while let Some(i) = rest.find("<outline") {
        rest = &rest[i + 8..];
        if !rest.starts_with(|c: char| c.is_whitespace() || c == '/' || c == '>') {
            continue;
        }
        let (body, next) = tag_body(rest);
        rest = next;
        let attrs = attributes(body);
        let get = |k: &str| {
            attrs
                .iter()
                .find(|(n, v)| n.eq_ignore_ascii_case(k) && !v.trim().is_empty())
                .map(|(_, v)| v.as_str())
        };
        let Some(url) = get("xmlUrl") else {
            // A folder groups feeds; any other outline without a feed is not a channel.
            if get("type").is_some() || body.trim_end().ends_with('/') {
                b.skip();
            }
            continue;
        };
        let title = get("title").or_else(|| get("text")).unwrap_or("");
        match channel_of(url) {
            Some(id) => b.add(id, title)?,
            None => b.skip(),
        }
    }
    b.finish("OPML")
}

/// Read a subscription file the user picked and plan its import: OPML when the file is
/// OPML, otherwise a Takeout CSV. Blocking file I/O: call it off the main thread, show
/// the plan's counts, then write with `Store::subscribe_all(&plan.channels, plan.source)`.
pub fn import_subscriptions(path: &std::path::Path) -> Result<ImportPlan> {
    let io = |e: std::io::Error| StoreError::Import(format!("the file could not be read ({e})"));
    let meta = std::fs::metadata(path).map_err(io)?;
    if !meta.is_file() {
        return Err(StoreError::Import("that is not a file".into()));
    }
    // The size is judged by what is read: a file can grow or lie about its length.
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_FILE_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(io)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(StoreError::Import(
            "the file is too large for a subscription list".into(),
        ));
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).to_ascii_lowercase();
    if head.contains("<opml") || head.trim_start().starts_with("<?xml") {
        opml(&bytes)
    } else {
        takeout_csv(&bytes)
    }
}

/// Howard Hinnant's `days_from_civil`: days since Unix epoch (1970-01-01).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(y) => 29,
        2 => 28,
        _ => 0,
    }
}

fn parse_ascii_digits(s: &str) -> Option<i64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Parse an RFC 3339 timestamp (e.g. `2026-12-18T10:20:30.123Z` or `+05:30`) to unix ms.
fn parse_rfc3339_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 20 {
        return None;
    }
    let b = s.as_bytes();
    if b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't' | b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let year = parse_ascii_digits(s.get(0..4)?)?;
    let month = parse_ascii_digits(s.get(5..7)?)? as u32;
    let day = parse_ascii_digits(s.get(8..10)?)? as u32;
    let hour = parse_ascii_digits(s.get(11..13)?)?;
    let min = parse_ascii_digits(s.get(14..16)?)?;
    let sec = parse_ascii_digits(s.get(17..19)?)?;

    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    if !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=60).contains(&sec) {
        return None;
    }

    let mut rest = s.get(19..)?;
    let mut ms: i64 = 0;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(|c| c.is_ascii_digit()).count();
        if frac_len == 0 {
            return None;
        }
        let frac = &after_dot[..frac_len];
        let mut digits = [0i64; 3];
        for (i, ch) in frac.bytes().take(3).enumerate() {
            digits[i] = (ch - b'0') as i64;
        }
        ms = digits[0] * 100 + digits[1] * 10 + digits[2];
        rest = &after_dot[frac_len..];
    }

    let offset_secs: i64 = if rest.eq_ignore_ascii_case("z") {
        0
    } else {
        let sign = rest.bytes().next().filter(|c| *c == b'+' || *c == b'-')?;
        let tz = &rest[1..];
        let (tz_h, tz_m) = if tz.len() == 5 && tz.as_bytes()[2] == b':' {
            (
                parse_ascii_digits(&tz[0..2])?,
                parse_ascii_digits(&tz[3..5])?,
            )
        } else if tz.len() == 4 {
            (
                parse_ascii_digits(&tz[0..2])?,
                parse_ascii_digits(&tz[2..4])?,
            )
        } else {
            return None;
        };
        if !(0..=23).contains(&tz_h) || !(0..=59).contains(&tz_m) {
            return None;
        }
        let abs = tz_h * 3600 + tz_m * 60;
        if sign == b'+' { abs } else { -abs }
    };

    let days = days_from_civil(year, month, day);
    let secs = days
        .checked_mul(86_400)?
        .checked_add(hour * 3600 + min * 60 + sec)?
        .checked_sub(offset_secs)?;
    let total_ms = secs.checked_mul(1000)?.checked_add(ms)?;
    Some(total_ms)
}

/// Strip leading `"Watched "` from a Google Takeout watch-history title.
fn strip_watched_prefix(raw: &str) -> &str {
    raw.strip_prefix("Watched ").unwrap_or(raw)
}

/// Walk the top-level JSON array one element at a time (no tree of the whole file).
/// `f` returns whether it wants more; the rest is counted without being kept.
/// Returns how many elements were left unread.
fn each_element(s: &str, f: impl FnMut(serde_json::Value) -> bool, what: &str) -> Result<usize> {
    use serde::de::{Deserializer, IgnoredAny, SeqAccess, Visitor};
    struct Each<F>(F);
    impl<'de, F: FnMut(serde_json::Value) -> bool> Visitor<'de> for Each<F> {
        type Value = usize;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("an array")
        }
        fn visit_seq<A: SeqAccess<'de>>(
            mut self,
            mut seq: A,
        ) -> std::result::Result<usize, A::Error> {
            while let Some(v) = seq.next_element::<serde_json::Value>()? {
                if !(self.0)(v) {
                    let mut rest = 0;
                    while seq.next_element::<IgnoredAny>()?.is_some() {
                        rest += 1;
                    }
                    return Ok(rest);
                }
            }
            Ok(0)
        }
    }
    let mut de = serde_json::Deserializer::from_str(s);
    let rest = de.deserialize_seq(Each(f)).map_err(|e| {
        if e.is_data() {
            StoreError::Import(format!("expected a JSON array of {what} entries"))
        } else {
            StoreError::Import("this is not valid JSON".into())
        }
    })?;
    de.end()
        .map_err(|_| StoreError::Import("this is not valid JSON".into()))?;
    Ok(rest)
}

/// The title of a video whose name Takeout no longer has comes as a bare link: keep the id,
/// which the title refresh replaces.
fn history_title(raw: &str, id: &str) -> String {
    let t = clean_title(strip_watched_prefix(raw), id);
    if t.starts_with("http://") || t.starts_with("https://") {
        id.to_owned()
    } else {
        t
    }
}

/// Google Takeout's `watch-history.json`: array of objects with `title`, `titleUrl`,
/// optional `subtitles: [{ name, url }]`, and `time`. Takeout lists newest first, so over
/// `MAX_HISTORY_ENTRIES` the oldest are left out and counted in `skipped`.
pub fn takeout_watch_history_json(bytes: &[u8]) -> Result<HistoryImportPlan> {
    let s = text_with_limit(bytes, MAX_HISTORY_BYTES, "watch history")?;
    let mut entries = Vec::new();
    let mut seen: HashSet<(String, i64)> = HashSet::new();
    let mut skipped = 0usize;
    let mut duplicates = 0usize;

    skipped += each_element(
        s,
        |item| {
            let Some(obj) = item.as_object() else {
                skipped += 1;
                return true;
            };
            let raw_title = obj.get("title").and_then(|v| v.as_str()).unwrap_or("");
            if raw_title == "Watched a video that has been removed" {
                skipped += 1;
                return true;
            }
            let Some(url) = obj
                .get("titleUrl")
                .or_else(|| obj.get("url"))
                .and_then(|v| v.as_str())
            else {
                skipped += 1;
                return true;
            };
            let Some(video_id) = extract_video_id(url) else {
                skipped += 1;
                return true;
            };
            let watched_at_ms = obj
                .get("time")
                .and_then(|v| v.as_str())
                .and_then(parse_rfc3339_ms)
                .unwrap_or(0)
                .clamp(0, MAX_TIMESTAMP_MS);

            if !seen.insert((video_id.to_owned(), watched_at_ms)) {
                duplicates += 1;
                return true;
            }
            let (channel_id, channel_title) = obj
                .get("subtitles")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .and_then(|v| v.as_object())
                .map(|sub| {
                    let cid = sub
                        .get("url")
                        .and_then(|v| v.as_str())
                        .and_then(channel_of)
                        .filter(|id| channel_id_ok(id))
                        .map(str::to_owned);
                    let name = sub
                        .get("name")
                        .and_then(|v| v.as_str())
                        .map(|n| clean_text(n, MAX_TITLE_CHARS))
                        .unwrap_or_default();
                    (cid, name)
                })
                .unwrap_or((None, String::new()));

            entries.push(ImportedHistory {
                video_id: video_id.to_owned(),
                title: history_title(raw_title, video_id),
                channel_id,
                channel_title,
                watched_at_ms,
                is_short: false,
            });
            entries.len() < MAX_HISTORY_ENTRIES
        },
        "watch history",
    )?;

    Ok(HistoryImportPlan {
        entries,
        skipped,
        duplicates,
    })
}

/// Remove HTML tags from a snippet and unescape XML/HTML entities in linear time.
fn strip_html_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    unescape_xml(&out.replace("&nbsp;", " "))
}

/// Find the next `<a ...>...</a>` element in `s`, returning `(href, inner_text, rest)`.
fn next_anchor(s: &str) -> Option<(String, String, &str)> {
    let mut rest = s;
    while let Some(i) = rest.find("<a") {
        let after_a = &rest[i + 2..];
        if !after_a.starts_with(|c: char| c.is_whitespace() || c == '>') {
            rest = after_a;
            continue;
        }
        let (body, after_open) = tag_body(after_a);
        let attrs = attributes(body);
        let href = attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("href"))
            .map(|(_, v)| v.clone());
        let close = after_open.find("</a>")?;
        let inner = &after_open[..close];
        let next = &after_open[close + 4..];
        if let Some(href) = href {
            return Some((href, strip_html_tags(inner), next));
        }
        rest = next;
    }
    None
}

/// Offset in seconds east of UTC for the zone names Takeout prints after the time.
/// Unknown names count as UTC: the order of entries stays right.
fn zone_offset_secs(tz: &str) -> i64 {
    if let Some(rest) = tz.strip_prefix("GMT").or_else(|| tz.strip_prefix("UTC"))
        && let Some(sign) = rest
            .chars()
            .next()
            .filter(|c| matches!(c, '+' | '-' | '\u{2212}'))
    {
        let (h, m) = rest[sign.len_utf8()..]
            .split_once(':')
            .unwrap_or((&rest[sign.len_utf8()..], "0"));
        let secs = h.parse::<i64>().unwrap_or(0) * 3600 + m.parse::<i64>().unwrap_or(0) * 60;
        return if sign == '+' { secs } else { -secs };
    }
    let h = match tz {
        "EST" | "CDT" => -5,
        "EDT" => -4,
        "CST" | "MDT" => -6,
        "MST" | "PDT" => -7,
        "PST" => -8,
        "CET" | "BST" | "WAT" => 1,
        "CEST" | "EET" | "SAST" => 2,
        "EEST" | "MSK" | "EAT" => 3,
        "JST" | "KST" => 9,
        "AEST" => 10,
        "AEDT" => 11,
        "NZST" => 12,
        "NZDT" => 13,
        _ => 0,
    };
    match tz {
        "IST" => 19_800,
        "PKT" => 18_000,
        _ => h * 3600,
    }
}

/// The first `Dec 12, 2024, 9:14:03 PM IST` style date in `text` (English Takeout), in ms.
fn parse_takeout_date(text: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let text = text.replace(['\u{202f}', '\u{a0}'], " ");
    let w: Vec<&str> = text.split_whitespace().collect();
    for i in 0..w.len().saturating_sub(4) {
        let Some(month) = MONTHS.iter().position(|m| w[i].starts_with(m)) else {
            continue;
        };
        let day = w[i + 1].trim_end_matches(',').parse::<u32>().ok();
        let year = w[i + 2].trim_end_matches(',').parse::<i64>().ok();
        let (Some(day), Some(year)) = (day, year) else {
            continue;
        };
        let mut clock = w[i + 3].split(':');
        let hour = clock.next().and_then(|h| h.parse::<i64>().ok());
        let min = clock.next().and_then(|h| h.parse::<i64>().ok());
        let sec = clock
            .next()
            .and_then(|h| h.parse::<i64>().ok())
            .unwrap_or(0);
        let (Some(hour), Some(min)) = (hour, min) else {
            continue;
        };
        let pm = match w[i + 4] {
            "AM" => false,
            "PM" => true,
            _ => continue,
        };
        let month = month as u32 + 1;
        if !(1..=12).contains(&hour)
            || min > 59
            || sec > 59
            || day == 0
            || day > days_in_month(year, month)
        {
            continue;
        }
        let hour = hour % 12 + if pm { 12 } else { 0 };
        let offset = w
            .get(i + 5)
            .map_or(0, |tz| zone_offset_secs(tz.trim_end_matches('.')));
        let secs =
            days_from_civil(year, month, day) * 86_400 + hour * 3600 + min * 60 + sec - offset;
        return Some(secs.checked_mul(1000)?.clamp(0, MAX_TIMESTAMP_MS));
    }
    None
}

/// The date printed right after a video link: the text up to the next watch link.
fn date_after(s: &str) -> Option<i64> {
    let mut end = s.len().min(800);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    let window = &s[..end];
    let stop = ["watch?v=", "youtu.be/", "/shorts/"]
        .iter()
        .filter_map(|m| window.find(m))
        .min()
        .unwrap_or(window.len());
    parse_takeout_date(&strip_html_tags(&window[..stop]))
}

/// One parsed HTML entry before undated ones get an order-based time.
struct HtmlEntry {
    video_id: String,
    title: String,
    channel_id: Option<String>,
    channel_title: String,
    at: Option<i64>,
}

/// Google Takeout's `watch-history.html`: extracts video watch links, titles, channel links
/// and the date printed after each entry, in linear time without regexes. Entries without a
/// date get times a minute apart counting back from the file's newest date (the file is
/// newest first). Over `MAX_HISTORY_ENTRIES` the oldest are left out and counted in `skipped`.
pub fn takeout_watch_history_html(bytes: &[u8]) -> Result<HistoryImportPlan> {
    let s = text_with_limit(bytes, MAX_HISTORY_BYTES, "watch history")?;
    let mut raw: Vec<HtmlEntry> = Vec::new();
    let mut seen: HashSet<(String, Option<i64>)> = HashSet::new();
    let mut skipped = 0usize;
    let mut duplicates = 0usize;

    let mut push = |e: HtmlEntry, skipped: &mut usize| {
        if !seen.insert((e.video_id.clone(), e.at)) {
            duplicates += 1;
        } else if raw.len() == MAX_HISTORY_ENTRIES {
            *skipped += 1;
        } else {
            raw.push(e);
        }
    };

    if s.contains("outer-cell") {
        for block in s.split("outer-cell").skip(1) {
            let mut vid: Option<(String, String, Option<i64>)> = None;
            let mut ch: Option<(String, String)> = None;
            let mut rest = block;
            while let Some((href, text, next)) = next_anchor(rest) {
                rest = next;
                if vid.is_none()
                    && let Some(id) = extract_video_id(&href)
                {
                    vid = Some((id.to_owned(), text, date_after(next)));
                    continue;
                }
                if ch.is_none()
                    && let Some(cid) = channel_of(&href).filter(|c| channel_id_ok(c))
                {
                    ch = Some((cid.to_owned(), text));
                    break;
                }
            }
            if let Some((video_id, title, at)) = vid {
                let (channel_id, channel_title) = match ch {
                    Some((cid, name)) => (Some(cid), name),
                    None => (None, String::new()),
                };
                push(
                    HtmlEntry {
                        title: history_title(&title, &video_id),
                        video_id,
                        channel_id,
                        channel_title: clean_text(&channel_title, MAX_TITLE_CHARS),
                        at,
                    },
                    &mut skipped,
                );
            } else {
                skipped += 1;
            }
        }
    } else {
        let mut rest = s;
        let mut pending: Option<(String, String, Option<i64>)> = None;
        let mut flush = |p: Option<(String, String, Option<i64>)>,
                         cid: Option<String>,
                         cname: String,
                         skipped: &mut usize| {
            if let Some((video_id, title, at)) = p {
                push(
                    HtmlEntry {
                        title: history_title(&title, &video_id),
                        video_id,
                        channel_id: cid,
                        channel_title: clean_text(&cname, MAX_TITLE_CHARS),
                        at,
                    },
                    skipped,
                );
            }
        };
        while let Some((href, text, next)) = next_anchor(rest) {
            rest = next;
            if let Some(id) = extract_video_id(&href) {
                flush(pending.take(), None, String::new(), &mut skipped);
                pending = Some((id.to_owned(), text, date_after(next)));
            } else if let Some(cid) = channel_of(&href).filter(|c| channel_id_ok(c))
                && pending.is_some()
            {
                flush(pending.take(), Some(cid.to_owned()), text, &mut skipped);
            }
        }
        flush(pending.take(), None, String::new(), &mut skipped);
    }

    let newest = raw.iter().filter_map(|e| e.at).max();
    let mut cursor = newest.unwrap_or_else(crate::now_ms) + 60_000;
    let entries = raw
        .into_iter()
        .map(|e| {
            cursor = match e.at {
                Some(t) => t,
                None => cursor - 60_000,
            };
            ImportedHistory {
                video_id: e.video_id,
                title: e.title,
                channel_id: e.channel_id,
                channel_title: e.channel_title,
                watched_at_ms: cursor.max(0),
                is_short: false,
            }
        })
        .collect();

    Ok(HistoryImportPlan {
        entries,
        skipped,
        duplicates,
    })
}

/// Google Takeout's `search-history.json`: array of objects whose `title` starts with
/// `"Searched for "` (other entries, such as visits, are skipped), newest first. Each query
/// keeps its `time`; over `MAX_HISTORY_ENTRIES` the oldest are left out and counted in `skipped`.
pub fn takeout_search_history_json(bytes: &[u8]) -> Result<SearchImportPlan> {
    let s = text_with_limit(bytes, MAX_HISTORY_BYTES, "search history")?;
    let mut queries: Vec<(String, i64)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut skipped = 0usize;
    let mut duplicates = 0usize;

    skipped += each_element(
        s,
        |item| {
            let Some(stripped) = item
                .get("title")
                .and_then(|v| v.as_str())
                .and_then(|t| t.strip_prefix("Searched for "))
            else {
                skipped += 1;
                return true;
            };
            let cleaned = clean_text(stripped, MAX_TITLE_CHARS);
            if cleaned.is_empty() {
                skipped += 1;
                return true;
            }
            if !seen.insert(cleaned.clone()) {
                duplicates += 1;
                return true;
            }
            let at = item
                .get("time")
                .and_then(|v| v.as_str())
                .and_then(parse_rfc3339_ms)
                .unwrap_or(0)
                .clamp(0, MAX_TIMESTAMP_MS);
            queries.push((cleaned, at));
            queries.len() < MAX_HISTORY_ENTRIES
        },
        "search history",
    )?;

    Ok(SearchImportPlan {
        queries,
        skipped,
        duplicates,
    })
}

/// Read any supported Takeout/OPML file with symlink/device/size guards and dispatch by
/// inspecting its header, content, and filename.
pub fn import_any_file(path: &std::path::Path) -> Result<DetectedImport> {
    let io = |e: std::io::Error| StoreError::Import(format!("the file could not be read ({e})"));
    let meta = std::fs::metadata(path).map_err(io)?;
    if !meta.is_file() {
        return Err(StoreError::Import("that is not a file".into()));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_HISTORY_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(io)?;
    if bytes.len() > MAX_HISTORY_BYTES {
        return Err(StoreError::Import("the file is too large to import".into()));
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)])
        .trim_start_matches('\u{feff}')
        .to_ascii_lowercase();
    let head_trim = head.trim_start();

    if head_trim.contains("<opml") || head_trim.starts_with("<?xml") {
        return Ok(DetectedImport::Subscriptions(opml(&bytes)?));
    }
    if head_trim.starts_with('[') || name.ends_with(".json") {
        if name.contains("search-history") || name.contains("search_history") {
            return Ok(DetectedImport::Searches(takeout_search_history_json(
                &bytes,
            )?));
        }
        if name.contains("watch-history") || name.contains("watch_history") {
            return Ok(DetectedImport::History(takeout_watch_history_json(&bytes)?));
        }
        if head_trim.contains("\"searched for ") {
            return Ok(DetectedImport::Searches(takeout_search_history_json(
                &bytes,
            )?));
        }
        return Ok(DetectedImport::History(takeout_watch_history_json(&bytes)?));
    }
    if name.ends_with(".html")
        || name.ends_with(".htm")
        || head_trim.contains("<!doctype html")
        || head_trim.contains("<html")
        || head_trim.contains("outer-cell")
    {
        return Ok(DetectedImport::History(takeout_watch_history_html(&bytes)?));
    }
    Ok(DetectedImport::Subscriptions(takeout_csv(&bytes)?))
}

fn parse_video_list(val: Option<&serde_json::Value>, skipped: &mut usize) -> Vec<VideoRow> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let Some(arr) = val.and_then(|v| v.as_array()) else {
        return out;
    };
    for item in arr.iter().take(MAX_HISTORY_ENTRIES) {
        let Some(obj) = item.as_object() else {
            *skipped += 1;
            continue;
        };
        let Some(id) = obj
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| video_id_ok(s))
        else {
            *skipped += 1;
            continue;
        };
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let title = obj
            .get("title")
            .and_then(|v| v.as_str())
            .map(|t| clean_title(t, id))
            .unwrap_or_else(|| id.to_owned());
        let channel_id = obj
            .get("channel_id")
            .and_then(|v| v.as_str())
            .filter(|c| channel_id_ok(c))
            .map(str::to_owned);
        let channel_title = obj
            .get("channel_title")
            .and_then(|v| v.as_str())
            .map(|t| clean_text(t, MAX_TITLE_CHARS))
            .filter(|t| !t.is_empty());
        let duration_s = obj
            .get("duration_s")
            .and_then(|v| v.as_i64())
            .map(|d| d.clamp(0, MAX_DURATION_S));
        let views = obj
            .get("views")
            .and_then(|v| v.as_str())
            .map(|s| clean_text(s, 64))
            .filter(|s| !s.is_empty());
        let published_at = obj
            .get("published_at")
            .and_then(|v| v.as_i64())
            .map(|t| t.clamp(0, MAX_TIMESTAMP_MS));
        let is_short = obj
            .get("is_short")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let thumb_url = obj
            .get("thumb_url")
            .and_then(|v| v.as_str())
            .and_then(safe_image_url);
        out.push(VideoRow {
            id: id.to_owned(),
            title,
            channel_id,
            channel_title,
            duration_s,
            views,
            published_at,
            is_short,
            thumb_url,
        });
    }
    out
}

/// Validate and sanitize the JSON returned by the Google account extractor.
pub fn parse_account_import_json(json: &str) -> Result<AccountImportPlan> {
    if json.len() > MAX_HISTORY_BYTES {
        return Err(StoreError::Import(
            "the account import payload is too large".into(),
        ));
    }
    let val: serde_json::Value = serde_json::from_str(json)
        .map_err(|_| StoreError::Import("invalid account import JSON".into()))?;
    let root = val
        .as_object()
        .ok_or_else(|| StoreError::Import("expected a JSON object".into()))?;

    let mut plan = AccountImportPlan::default();

    // Channels
    if let Some(arr) = root.get("channels").and_then(|v| v.as_array()) {
        let mut seen = HashSet::new();
        for item in arr.iter().take(MAX_CHANNELS) {
            let Some(obj) = item.as_object() else {
                plan.skipped += 1;
                continue;
            };
            let Some(id) = obj
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|s| channel_id_ok(s))
            else {
                plan.skipped += 1;
                continue;
            };
            if !seen.insert(id.to_owned()) {
                continue;
            }
            let title = obj
                .get("title")
                .and_then(|v| v.as_str())
                .map(|t| clean_title(t, id))
                .unwrap_or_else(|| id.to_owned());
            let handle = obj
                .get("handle")
                .and_then(|v| v.as_str())
                .map(|h| clean_text(h, 100))
                .filter(|h| !h.is_empty());
            let avatar_url = obj
                .get("avatar_url")
                .and_then(|v| v.as_str())
                .and_then(safe_image_url);
            plan.channels.push(ChannelRow {
                id: id.to_owned(),
                title,
                handle,
                avatar_url,
            });
        }
    }

    // History
    if let Some(arr) = root.get("history").and_then(|v| v.as_array()) {
        let mut seen: HashSet<(String, i64)> = HashSet::new();
        plan.skipped += arr.len().saturating_sub(MAX_HISTORY_ENTRIES);
        for item in arr.iter().take(MAX_HISTORY_ENTRIES) {
            let Some(obj) = item.as_object() else {
                plan.skipped += 1;
                continue;
            };
            let Some(video_id) = obj
                .get("video_id")
                .and_then(|v| v.as_str())
                .filter(|s| video_id_ok(s))
            else {
                plan.skipped += 1;
                continue;
            };
            let watched_at_ms = obj
                .get("watched_at_ms")
                .and_then(|v| v.as_i64())
                .unwrap_or(0)
                .clamp(0, MAX_TIMESTAMP_MS);
            if !seen.insert((video_id.to_owned(), watched_at_ms)) {
                continue;
            }
            let title = obj
                .get("title")
                .and_then(|v| v.as_str())
                .map(|t| clean_title(t, video_id))
                .unwrap_or_else(|| video_id.to_owned());
            let channel_id = obj
                .get("channel_id")
                .and_then(|v| v.as_str())
                .filter(|c| channel_id_ok(c))
                .map(str::to_owned);
            let channel_title = obj
                .get("channel_title")
                .and_then(|v| v.as_str())
                .map(|t| clean_text(t, MAX_TITLE_CHARS))
                .unwrap_or_default();
            let is_short = obj
                .get("is_short")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            plan.history.push(ImportedHistory {
                video_id: video_id.to_owned(),
                title,
                channel_id,
                channel_title,
                watched_at_ms,
                is_short,
            });
        }
    }

    plan.watch_later = parse_video_list(root.get("watch_later"), &mut plan.skipped);
    plan.home_videos = parse_video_list(root.get("home_videos"), &mut plan.skipped);
    // "Picked for you" is a row of videos: YouTube's home feed also carries Shorts.
    plan.home_videos.retain(|v| !v.is_short);
    if let Some(arr) = root.get("home_videos").and_then(|v| v.as_array()) {
        for o in arr.iter().filter_map(|v| v.as_object()) {
            if let (Some(id), Some(url)) = (
                o.get("id").and_then(|v| v.as_str()),
                o.get("avatar_url")
                    .and_then(|v| v.as_str())
                    .and_then(safe_image_url),
            ) {
                plan.home_avatars.insert(id.to_owned(), url);
            }
        }
    }

    plan.live_home = parse_video_list(root.get("live_home"), &mut plan.skipped);
    plan.live_home.retain(|v| !v.is_short);
    let mut avatar_lists = vec![root.get("live_home")];
    if let Some(chips) = root.get("live_chips").and_then(|v| v.as_array()) {
        for chip in chips.iter().take(MAX_LIVE_CHIPS) {
            let label = chip
                .get("label")
                .and_then(|v| v.as_str())
                .map(|l| clean_text(l, MAX_TOPIC_CHARS))
                .unwrap_or_default();
            let mut videos = parse_video_list(chip.get("videos"), &mut plan.skipped);
            videos.retain(|v| !v.is_short);
            avatar_lists.push(chip.get("videos"));
            if !label.is_empty() && !videos.is_empty() {
                plan.live_chips.push((label, videos));
            }
        }
    }
    for list in avatar_lists {
        for o in list
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_object())
        {
            if let (Some(id), Some(url)) = (
                o.get("id").and_then(|v| v.as_str()),
                o.get("avatar_url")
                    .and_then(|v| v.as_str())
                    .and_then(safe_image_url),
            ) {
                plan.home_avatars.insert(id.to_owned(), url);
            }
        }
    }

    if let Some(arr) = root.get("home_topics").and_then(|v| v.as_array()) {
        let mut seen = HashSet::new();
        for item in arr {
            if plan.home_topics.len() == MAX_TOPICS {
                break;
            }
            let Some(raw) = item.as_str() else {
                continue;
            };
            let cleaned = clean_text(raw, MAX_TOPIC_CHARS);
            if !cleaned.is_empty() && seen.insert(cleaned.clone()) {
                plan.home_topics.push(cleaned);
            }
        }
    }

    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixture(name: &str) -> Vec<u8> {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/import")
            .join(name);
        std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    }

    #[test]
    fn an_endless_file_behind_a_link_is_refused() {
        let link = std::env::temp_dir().join(format!("mica-endless-{}.csv", std::process::id()));
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink("/dev/zero", &link).unwrap();
        let r = import_subscriptions(&link);
        std::fs::remove_file(&link).unwrap();
        assert!(matches!(r, Err(StoreError::Import(_))));
    }

    fn ids(p: &ImportPlan) -> Vec<&str> {
        p.channels.iter().map(|c| c.id.as_str()).collect()
    }

    #[test]
    fn takeout_csv_fixture() {
        let p = takeout_csv(&fixture("takeout_subscriptions.csv")).unwrap();
        assert_eq!(p.source, "takeout");
        assert_eq!(
            ids(&p),
            [
                "UCsBjURrPoezykLs9EqgamOA",
                "UCuAXFkgsw1L7xaCfnd5JJOw",
                "UCYfdidRxbB8Qhf0Nx7ioOYw",
                "UC-9-kyTW8ZkZNDHQJ6FgpwQ",
            ]
        );
        assert_eq!(p.channels[0].title, "Fireship");
        assert_eq!(p.channels[2].title, "News, \"daily\" and more");
        assert_eq!(
            p.channels[3].title, "UC-9-kyTW8ZkZNDHQJ6FgpwQ",
            "empty title falls back to the id"
        );
        assert_eq!((p.skipped, p.duplicates), (1, 1));
    }

    #[test]
    fn takeout_header_in_another_language_and_crlf() {
        let csv = "\u{feff}Kanal-ID,Kanal-URL,Kanaltitel\r\nUCsBjURrPoezykLs9EqgamOA,http://www.youtube.com/channel/UCsBjURrPoezykLs9EqgamOA,Fireship\r\n";
        let p = takeout_csv(csv.as_bytes()).unwrap();
        assert_eq!(ids(&p), ["UCsBjURrPoezykLs9EqgamOA"]);
        assert_eq!(p.channels[0].title, "Fireship");
    }

    #[test]
    fn opml_fixture() {
        let p = opml(&fixture("subscriptions.opml")).unwrap();
        assert_eq!(p.source, "opml");
        assert_eq!(
            ids(&p),
            [
                "UCsBjURrPoezykLs9EqgamOA",
                "UCuAXFkgsw1L7xaCfnd5JJOw",
                "UCYfdidRxbB8Qhf0Nx7ioOYw",
            ]
        );
        assert_eq!(p.channels[0].title, "Fireship");
        assert_eq!(p.channels[1].title, "Rick & Astley's <music>");
        assert_eq!(p.channels[2].title, "News");
        // A non-YouTube feed and a malformed id.
        assert_eq!((p.skipped, p.duplicates), (2, 1));
    }

    #[test]
    fn wrong_files_are_refused_with_a_plain_message() {
        assert!(
            matches!(opml(b"Channel Id,Url\n"), Err(StoreError::Import(m)) if m.contains("not an OPML"))
        );
        assert!(
            matches!(takeout_csv(b"a,b,c\nnot,a,channel\n"), Err(StoreError::Import(m)) if m.contains("no channels"))
        );
        assert!(
            matches!(takeout_csv(&[0xff, 0xfe, 0x00]), Err(StoreError::Import(m)) if m.contains("UTF-8"))
        );
        let big = vec![b'a'; MAX_FILE_BYTES + 1];
        assert!(matches!(takeout_csv(&big), Err(StoreError::Import(m)) if m.contains("too large")));
    }

    #[test]
    fn titles_are_cleaned_and_capped() {
        let long = "x".repeat(500);
        let csv = format!("UCsBjURrPoezykLs9EqgamOA,u,\"a\u{7}b {long}\"\n");
        let p = takeout_csv(csv.as_bytes()).unwrap();
        assert!(p.channels[0].title.starts_with("a b "));
        assert_eq!(
            p.channels[0].title.chars().count(),
            MAX_TITLE_CHARS,
            "control char made a space, then capped"
        );
    }

    #[test]
    fn xml_entities() {
        assert_eq!(
            unescape_xml("a &amp; b &lt;c&gt; &#233;&#x4E2D; &bogus; &"),
            "a & b <c> é中 &bogus; &"
        );
    }

    #[test]
    fn a_plan_applies_through_the_store() {
        let t = crate::testing::TempDb::new("import-apply");
        let s = crate::Store::open(&t.path()).unwrap();
        let p = takeout_csv(&fixture("takeout_subscriptions.csv")).unwrap();
        assert_eq!(s.subscribe_all(&p.channels, p.source).unwrap(), 4);
        assert_eq!(
            s.subscribe_all(&p.channels, p.source).unwrap(),
            0,
            "importing twice adds nothing"
        );
    }

    #[test]
    fn csv_quotes_only_open_a_field_and_unterminated_quotes_are_counted() {
        let csv = "UCsBjURrPoezykLs9EqgamOA,u,5\" pipe\rUCuAXFkgsw1L7xaCfnd5JJOw,u,\"ok\"\rUCYfdidRxbB8Qhf0Nx7ioOYw,u,\"never closed\n";
        let p = takeout_csv(csv.as_bytes()).unwrap();
        assert_eq!(
            ids(&p),
            ["UCsBjURrPoezykLs9EqgamOA", "UCuAXFkgsw1L7xaCfnd5JJOw"]
        );
        assert_eq!(p.channels[0].title, "5\" pipe");
        assert_eq!(p.skipped, 1, "the unterminated record");
    }

    #[test]
    fn a_bad_first_data_row_is_counted_not_taken_for_a_header() {
        let csv = "uc-lowercase,http://www.youtube.com/channel/uc-lowercase,X\nUCsBjURrPoezykLs9EqgamOA,u,F\n";
        let p = takeout_csv(csv.as_bytes()).unwrap();
        assert_eq!((p.channels.len(), p.skipped), (1, 1));
    }

    #[test]
    fn opml_edge_cases() {
        let x = r#"<opml><body>
<!-- <outline xmlUrl="https://www.youtube.com/channel/UCsBjURrPoezykLs9EqgamOA"/> -->
<outlines xmlUrl="https://www.youtube.com/channel/UCsBjURrPoezykLs9EqgamOA"/>
<outline title="a > b" text="" xmlUrl="https://www.youtube.com/channel/UCuAXFkgsw1L7xaCfnd5JJOw"/>
<outline title="" text="From text" xmlUrl="https://www.youtube.com/channel/UCYfdidRxbB8Qhf0Nx7ioOYw"/>
<outline type="rss" htmlUrl="https://www.youtube.com/channel/UC-9-kyTW8ZkZNDHQJ6FgpwQ"/>
</body></opml>"#;
        let p = opml(x.as_bytes()).unwrap();
        assert_eq!(
            ids(&p),
            ["UCuAXFkgsw1L7xaCfnd5JJOw", "UCYfdidRxbB8Qhf0Nx7ioOYw"]
        );
        assert_eq!(p.channels[0].title, "a > b");
        assert_eq!(p.channels[1].title, "From text");
        assert_eq!(p.skipped, 1, "the outline with no feed URL");
    }

    #[test]
    fn titles_lose_invisible_characters_and_keep_word_breaks() {
        let csv = "UCsBjURrPoezykLs9EqgamOA,u,\"a\u{202E}b\nc\td\"\n";
        assert_eq!(
            takeout_csv(csv.as_bytes()).unwrap().channels[0].title,
            "ab c d"
        );
    }

    #[test]
    fn many_ampersands_stay_fast() {
        let title = "&".repeat(200_000);
        let x = format!(
            r#"<opml><outline title="{title}" xmlUrl="https://www.youtube.com/channel/UCsBjURrPoezykLs9EqgamOA"/></opml>"#
        );
        let t = std::time::Instant::now();
        let p = opml(x.as_bytes()).unwrap();
        // Quadratic parsing would take minutes; the margin covers a loaded debug build.
        assert!(t.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(p.channels[0].title.chars().count(), MAX_TITLE_CHARS);
    }

    #[test]
    fn import_subscriptions_picks_the_format_from_the_file() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/import");
        assert_eq!(
            import_subscriptions(&root.join("subscriptions.opml"))
                .unwrap()
                .source,
            "opml"
        );
        assert_eq!(
            import_subscriptions(&root.join("takeout_subscriptions.csv"))
                .unwrap()
                .source,
            "takeout"
        );
        assert!(import_subscriptions(&root.join("missing.csv")).is_err());
    }

    #[test]
    fn rfc3339_parsing_handles_z_offsets_and_fractions() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:01.25Z"), Some(1250));
        assert_eq!(parse_rfc3339_ms("1970-01-01T01:00:00+01:00"), Some(0));
        assert_eq!(
            parse_rfc3339_ms("1970-01-01T00:00:00-01:00"),
            Some(3_600_000)
        );
        assert_eq!(
            parse_rfc3339_ms("2024-02-29T12:00:00Z"),
            Some(1_709_208_000_000)
        );
        assert_eq!(parse_rfc3339_ms("2023-02-29T12:00:00Z"), None);
        assert_eq!(parse_rfc3339_ms("not-a-date"), None);
        assert_eq!(parse_rfc3339_ms("2026-13-01T00:00:00Z"), None);
    }

    #[test]
    fn video_id_and_url_extraction() {
        assert_eq!(
            extract_video_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            Some("dQw4w9WgXcQ")
        );
        assert_eq!(
            extract_video_id("https://www.youtube.com/watch?t=10&v=dQw4w9WgXcQ&list=PL123"),
            Some("dQw4w9WgXcQ")
        );
        assert_eq!(
            extract_video_id("https://youtu.be/dQw4w9WgXcQ?t=42"),
            Some("dQw4w9WgXcQ")
        );
        assert_eq!(
            extract_video_id("https://www.youtube.com/shorts/abc123DEF_-"),
            Some("abc123DEF_-")
        );
        assert_eq!(
            extract_video_id("https://www.youtube.com/watch?v=short"),
            None
        );
        assert_eq!(extract_video_id("https://example.com/no-video"), None);
    }

    #[test]
    fn takeout_watch_history_json_parses_dedupes_and_skips() {
        let raw = r#"[
            {
                "header": "YouTube",
                "title": "Watched How SQLite Works",
                "titleUrl": "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                "subtitles": [{ "name": "Fireship", "url": "https://www.youtube.com/channel/UCsBjURrPoezykLs9EqgamOA" }],
                "time": "2026-12-18T10:20:30.123Z"
            },
            {
                "title": "Watched How SQLite Works",
                "titleUrl": "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                "time": "2026-12-18T10:20:30.123Z"
            },
            {
                "title": "Watched a video that has been removed",
                "titleUrl": "https://www.youtube.com/watch?v=aaaaaaaaaaa",
                "time": "2026-12-18T10:00:00Z"
            },
            {
                "title": "Watched Missing URL",
                "time": "2026-12-18T09:00:00Z"
            },
            {
                "title": "Watched Second\u202E Video",
                "titleUrl": "https://youtu.be/1234567890A",
                "subtitles": [{ "name": "BadChan", "url": "https://www.youtube.com/channel/not-a-channel" }],
                "time": "2026-12-18T08:00:00+00:00"
            }
        ]"#;
        let plan = takeout_watch_history_json(raw.as_bytes()).unwrap();
        assert_eq!(plan.entries.len(), 2);
        assert_eq!(plan.duplicates, 1);
        assert_eq!(plan.skipped, 2);
        assert_eq!(plan.entries[0].video_id, "dQw4w9WgXcQ");
        assert_eq!(plan.entries[0].title, "How SQLite Works");
        assert_eq!(
            plan.entries[0].channel_id.as_deref(),
            Some("UCsBjURrPoezykLs9EqgamOA")
        );
        assert_eq!(plan.entries[0].channel_title, "Fireship");
        assert_eq!(plan.entries[1].video_id, "1234567890A");
        assert_eq!(plan.entries[1].title, "Second Video");
        assert_eq!(plan.entries[1].channel_id, None);
        assert_eq!(plan.entries[1].channel_title, "BadChan");
    }

    #[test]
    fn takeout_watch_history_html_parses_outer_cells_and_fallback() {
        let html = r#"<!doctype html><html><body>
        <div class="outer-cell"><div class="content-cell">
            Watched&nbsp;<a href="https://www.youtube.com/watch?v=dQw4w9WgXcQ">Rust &amp; SQLite</a><br>
            <a href="https://www.youtube.com/channel/UCsBjURrPoezykLs9EqgamOA">Fireship</a><br>
        </div></div>
        <div class="outer-cell"><div class="content-cell">
            Watched a video that has been removed
        </div></div>
        <div class="outer-cell"><div class="content-cell">
            Watched <a href="https://www.youtube.com/watch?v=dQw4w9WgXcQ">Rust &amp; SQLite</a>
        </div></div>
        </body></html>"#;
        let plan = takeout_watch_history_html(html.as_bytes()).unwrap();
        assert_eq!(plan.entries.len(), 1);
        assert_eq!(plan.skipped, 1);
        assert_eq!(plan.duplicates, 1);
        assert_eq!(plan.entries[0].video_id, "dQw4w9WgXcQ");
        assert_eq!(plan.entries[0].title, "Rust & SQLite");
        assert_eq!(
            plan.entries[0].channel_id.as_deref(),
            Some("UCsBjURrPoezykLs9EqgamOA")
        );
        assert_eq!(plan.entries[0].channel_title, "Fireship");

        let simple = r#"<a href="https://www.youtube.com/watch?v=abcdefghijk">Simple</a> <a href="https://www.youtube.com/channel/UCuAXFkgsw1L7xaCfnd5JJOw">Chan</a>"#;
        let p2 = takeout_watch_history_html(simple.as_bytes()).unwrap();
        assert_eq!(p2.entries.len(), 1);
        assert_eq!(p2.entries[0].channel_title, "Chan");
    }

    #[test]
    fn takeout_search_history_json_strips_prefix_and_dedupes() {
        let raw = r#"[
            {"title": "Searched for rust async", "time": "2026-12-18T10:00:00Z"},
            {"title": "Searched for   rust\tasync  ", "time": "2026-12-17T10:00:00Z"},
            {"title": "Searched for   "},
            {"no_title": true},
            {"title": "Visited https://example.com"},
            {"title": "Searched for sqlite fts5", "time": "2026-12-16T10:00:00Z"}
        ]"#;
        let plan = takeout_search_history_json(raw.as_bytes()).unwrap();
        assert_eq!(
            plan.queries,
            [
                ("rust async".to_owned(), 1_797_588_000_000),
                ("sqlite fts5".to_owned(), 1_797_415_200_000)
            ]
        );
        assert_eq!(plan.duplicates, 1);
        assert_eq!(plan.skipped, 3);
    }

    #[test]
    fn history_over_the_limit_keeps_the_newest_and_counts_the_rest() {
        let n = MAX_HISTORY_ENTRIES + 5;
        let items: Vec<String> = (0..n)
            .map(|i| {
                format!(
                    r#"{{"title":"Watched v{i}","titleUrl":"https://www.youtube.com/watch?v={:011}","time":"2026-12-18T00:00:00Z"}}"#,
                    i
                )
            })
            .collect();
        let raw = format!("[{}]", items.join(","));
        let plan = takeout_watch_history_json(raw.as_bytes()).unwrap();
        assert_eq!(plan.entries.len(), MAX_HISTORY_ENTRIES);
        assert_eq!(plan.skipped, 5);
        assert_eq!(plan.entries[0].video_id, format!("{:011}", 0));
        assert!(takeout_watch_history_json(b"{}").is_err());
        assert!(takeout_watch_history_json(b"[1,").is_err());
    }

    #[test]
    fn removed_video_titles_that_are_links_become_the_id() {
        let raw = r#"[{"title":"Watched https://www.youtube.com/watch?v=dQw4w9WgXcQ","titleUrl":"https://www.youtube.com/watch?v=dQw4w9WgXcQ","time":"2026-12-18T00:00:00Z"}]"#;
        let plan = takeout_watch_history_json(raw.as_bytes()).unwrap();
        assert_eq!(plan.entries[0].title, "dQw4w9WgXcQ");
    }

    #[test]
    fn takeout_dates_parse_with_zones() {
        // 2024-12-12 21:14:03 IST = 15:44:03 UTC
        let want = parse_rfc3339_ms("2024-12-12T15:44:03Z").unwrap();
        assert_eq!(
            parse_takeout_date("Watched x Dec 12, 2024, 9:14:03\u{202f}PM IST"),
            Some(want)
        );
        assert_eq!(
            parse_takeout_date("Dec 12, 2024, 3:44:03 PM UTC"),
            Some(want)
        );
        assert_eq!(
            parse_takeout_date("Dec 12, 2024, 9:14:03 PM GMT+05:30"),
            Some(want)
        );
        assert_eq!(parse_takeout_date("12:00 AM nothing"), None);
        assert_eq!(
            parse_takeout_date("Jan 1, 2024, 12:00:00 AM UTC"),
            parse_rfc3339_ms("2024-01-01T00:00:00Z")
        );
    }

    #[test]
    fn html_history_reads_dates_and_orders_undated_entries() {
        let html = r#"<div class="outer-cell"><div class="content-cell">
            Watched&nbsp;<a href="https://www.youtube.com/watch?v=dQw4w9WgXcQ">A</a><br>
            <a href="https://www.youtube.com/channel/UCsBjURrPoezykLs9EqgamOA">Fireship</a><br>
            Dec 12, 2024, 9:14:03 PM IST</div></div>
        <div class="outer-cell"><div class="content-cell">
            Watched <a href="https://www.youtube.com/watch?v=abcdefghijk">B</a><br>no date here</div></div>
        <div class="outer-cell"><div class="content-cell">
            Watched <a href="https://www.youtube.com/watch?v=bbbbbbbbbbb">C</a></div></div>"#;
        let plan = takeout_watch_history_html(html.as_bytes()).unwrap();
        let t = parse_rfc3339_ms("2024-12-12T15:44:03Z").unwrap();
        let times: Vec<i64> = plan.entries.iter().map(|e| e.watched_at_ms).collect();
        assert_eq!(times, [t, t - 60_000, t - 120_000]);
    }

    #[test]
    fn import_any_file_dispatches_all_formats() {
        let dir = std::env::temp_dir().join(format!("mica-import-any-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let wh = dir.join("watch-history.json");
        std::fs::write(
            &wh,
            r#"[{"title":"Watched Demo","titleUrl":"https://www.youtube.com/watch?v=dQw4w9WgXcQ","time":"2026-12-18T00:00:00Z"}]"#,
        )
        .unwrap();
        assert!(matches!(
            import_any_file(&wh).unwrap(),
            DetectedImport::History(p) if p.entries.len() == 1
        ));

        let sh = dir.join("search-history.json");
        std::fs::write(&sh, r#"[{"title":"Searched for mica"}]"#).unwrap();
        assert!(matches!(
            import_any_file(&sh).unwrap(),
            DetectedImport::Searches(p) if p.queries.len() == 1 && p.queries[0].0 == "mica"
        ));

        let html = dir.join("watch-history.html");
        std::fs::write(
            &html,
            r#"<!doctype html><html><div class="outer-cell"><a href="https://www.youtube.com/watch?v=dQw4w9WgXcQ">Hi</a></div></html>"#,
        )
        .unwrap();
        assert!(matches!(
            import_any_file(&html).unwrap(),
            DetectedImport::History(p) if p.entries.len() == 1
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_home_and_chips_drop_shorts_and_keep_avatars() {
        let v = |id: &str, short: bool| {
            serde_json::json!({"id": id, "title": "T", "is_short": short,
                "avatar_url": "https://yt3.ggpht.com/a=s88"})
        };
        let json = serde_json::json!({
            "live_home": [v("aaaaaaaaaaa", false), v("bbbbbbbbbbb", true)],
            "live_chips": [
                {"label": "Minecraft", "videos": [v("ccccccccccc", false), v("ddddddddddd", true)]},
                {"label": "Empty", "videos": [v("eeeeeeeeeee", true)]},
            ],
        })
        .to_string();
        let p = parse_account_import_json(&json).unwrap();
        assert_eq!(
            p.live_home
                .iter()
                .map(|v| v.id.as_str())
                .collect::<Vec<_>>(),
            ["aaaaaaaaaaa"]
        );
        assert_eq!(p.live_chips.len(), 1);
        assert_eq!(p.live_chips[0].0, "Minecraft");
        assert_eq!(p.live_chips[0].1.len(), 1);
        assert!(p.home_avatars.contains_key("ccccccccccc"));
    }

    #[test]
    fn parse_account_import_json_validates_and_sanitizes() {
        let json = r#"{
            "channels": [
                {
                    "id": "UCsBjURrPoezykLs9EqgamOA",
                    "title": "Fireship\u202E!",
                    "handle": "@fireship",
                    "avatar_url": "https://yt3.ggpht.com/abc.jpg"
                },
                {
                    "id": "bad-id",
                    "title": "Invalid"
                },
                {
                    "id": "UCuAXFkgsw1L7xaCfnd5JJOw",
                    "title": "Unsafe Avatar",
                    "avatar_url": "javascript:alert(1)"
                }
            ],
            "history": [
                {
                    "video_id": "dQw4w9WgXcQ",
                    "title": "Never Gonna",
                    "channel_id": "UCuAXFkgsw1L7xaCfnd5JJOw",
                    "channel_title": "Rick",
                    "watched_at_ms": 999999999999999
                },
                {
                    "video_id": "bad",
                    "title": "Nope"
                }
            ],
            "watch_later": [
                {
                    "id": "abcdefghijk",
                    "title": "Later",
                    "duration_s": 99999999,
                    "thumb_url": "https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg"
                }
            ],
            "home_videos": [
                {
                    "id": "1234567890A",
                    "title": "Home",
                    "thumb_url": "http://insecure.example.com/a.jpg"
                }
            ],
            "home_topics": ["Rust", "  Rust  ", "Systems", ""]
        }"#;
        let p = parse_account_import_json(json).unwrap();
        assert_eq!(p.channels.len(), 2);
        assert_eq!(p.channels[0].title, "Fireship!");
        assert_eq!(
            p.channels[0].avatar_url.as_deref(),
            Some("https://yt3.ggpht.com/abc.jpg")
        );
        assert_eq!(p.channels[1].avatar_url, None);
        assert_eq!(p.history.len(), 1);
        assert_eq!(p.history[0].watched_at_ms, MAX_TIMESTAMP_MS);
        assert_eq!(p.watch_later.len(), 1);
        assert_eq!(p.watch_later[0].duration_s, Some(MAX_DURATION_S));
        assert_eq!(
            p.watch_later[0].thumb_url.as_deref(),
            Some("https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg")
        );
        assert_eq!(p.home_videos.len(), 1);
        assert_eq!(p.home_videos[0].thumb_url, None);
        assert_eq!(p.home_topics, ["Rust", "Systems"]);
        assert_eq!(p.skipped, 2);
    }
}
