//! Subscription importers: pure functions from untrusted file bytes to an [`ImportPlan`].
//! Apply a plan with `Store::subscribe_all(&plan.channels, plan.source)`.

use std::io::Read;

use crate::{ChannelRow, Result, StoreError};
use std::collections::HashSet;

/// Largest file accepted; real subscription lists are far smaller.
pub const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;
/// Most channels one import may add.
pub const MAX_CHANNELS: usize = 20_000;
pub const MAX_TITLE_CHARS: usize = 200;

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

/// `UC` and 22 more characters of YouTube's id alphabet.
pub(crate) fn channel_id_ok(id: &str) -> bool {
    id.len() == 24
        && id.starts_with("UC")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Invisible characters that can reorder or hide text (bidi controls, zero-width marks).
pub(crate) fn invisible(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

/// One line of plain text: whitespace and control characters become single spaces,
/// invisible formatting characters are dropped, then the length is capped.
pub(crate) fn clean_title(t: &str, id: &str) -> String {
    let words: Vec<String> = t
        .split(|c: char| c.is_whitespace() || c.is_control())
        .map(|w| w.chars().filter(|c| !invisible(*c)).collect::<String>())
        .filter(|w| !w.is_empty())
        .collect();
    let t: String = words.join(" ").chars().take(MAX_TITLE_CHARS).collect();
    if t.is_empty() { id.to_owned() } else { t }
}

pub(crate) fn text(bytes: &[u8]) -> Result<&str> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(StoreError::Import(
            "the file is too large for a subscription list".into(),
        ));
    }
    let s = std::str::from_utf8(bytes)
        .map_err(|_| StoreError::Import("the file is not UTF-8 text".into()))?;
    Ok(s.strip_prefix('\u{feff}').unwrap_or(s))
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
pub(crate) fn csv_record(s: &str) -> (Vec<String>, bool, &str) {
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
pub(crate) fn unescape_xml(s: &str) -> String {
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
}
