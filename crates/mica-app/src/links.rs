//! Links and timestamps inside untrusted text (a description or a comment). Only http and
//! https ever open; YouTube's redirect links are unwrapped; YouTube video links open in Mica.

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    /// A timestamp: seek the playing video to this second.
    Seek(u64),
    /// A YouTube video: open it in Mica.
    Video(String),
    /// Any other http or https address: the browser.
    Web(String),
}

/// An incoming link opened via `mica://` or pasted into the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Intake {
    Watch(String),
    Short(String),
    Channel(String),
    /// `mica://play/watchlater`: start the first video of Watch later.
    PlayWatchLater,
    /// `mica://search?q=...`: show the results of a search.
    Search(String),
}

/// Longest search a link may start.
const MAX_QUERY: usize = 200;

fn host_and_rest(url: &str) -> Option<(String, &str)> {
    let lower = url.get(..8)?.to_ascii_lowercase();
    let after = if lower.starts_with("https://") {
        &url[8..]
    } else if lower.starts_with("http://") {
        &url[7..]
    } else {
        return None;
    };
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let host = after[..end].rsplit('@').next()?.split(':').next()?;
    if host.is_empty() {
        return None;
    }
    Some((host.to_ascii_lowercase(), &after[end..]))
}

pub(crate) fn valid_id(s: &str) -> bool {
    s.len() == 11
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn query_value(rest: &str, key: &str) -> Option<String> {
    let q = rest.split_once('?')?.1;
    let q = q.split('#').next()?;
    q.split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| percent_decode(v))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(if b[i] == b'+' { b' ' } else { b[i] });
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What a clicked address means, or `None` for anything that must not open.
pub(crate) fn resolve(raw: &str) -> Option<Target> {
    resolve_depth(raw, 0)
}

fn valid_channel_id(s: &str) -> bool {
    s.len() == 24
        && s.starts_with("UC")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Parse an external or pasted link (`mica://watch?v=...`, `mica://video/...`, or YouTube URLs).
pub(crate) fn parse_intake(raw: &str) -> Option<Intake> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return None;
    }
    if trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("mica://"))
    {
        let rest = &trimmed[7..];
        let (path_part, query_part) = rest.split_once('?').unwrap_or((rest, ""));
        let path = path_part
            .split('#')
            .next()
            .unwrap_or("")
            .trim_end_matches('/');
        let mut segs = path.split('/');
        return match segs.next()? {
            "watch" => {
                let q = format!("?{query_part}");
                let id = query_value(&q, "v")?;
                valid_id(&id).then_some(Intake::Watch(id))
            }
            "video" => {
                let id = segs.next()?.split('#').next().unwrap_or("");
                (segs.next().is_none() && valid_id(id)).then(|| Intake::Watch(id.to_owned()))
            }
            "shorts" => {
                let id = segs.next()?.split('#').next().unwrap_or("");
                (segs.next().is_none() && valid_id(id)).then(|| Intake::Short(id.to_owned()))
            }
            "channel" => {
                let id = segs.next()?.split('#').next().unwrap_or("");
                (segs.next().is_none() && valid_channel_id(id))
                    .then(|| Intake::Channel(id.to_owned()))
            }
            "play" => (segs.next() == Some("watchlater") && segs.next().is_none())
                .then_some(Intake::PlayWatchLater),
            "search" => {
                let q = query_value(&format!("?{query_part}"), "q")?;
                let q = q.trim();
                (!q.is_empty()
                    && q.chars().count() <= MAX_QUERY
                    && !q.chars().any(char::is_control))
                .then(|| Intake::Search(q.to_owned()))
            }
            _ => None,
        };
    }
    if let Some(link) = mica_core::searchbox::link(trimmed) {
        return Some(match link {
            mica_core::searchbox::Link::Video(id) => Intake::Watch(id),
            mica_core::searchbox::Link::Short(id) => Intake::Short(id),
            mica_core::searchbox::Link::Channel(id) => Intake::Channel(id),
        });
    }
    match resolve(trimmed) {
        Some(Target::Video(id)) => Some(Intake::Watch(id)),
        _ => None,
    }
}

fn resolve_depth(raw: &str, depth: u8) -> Option<Target> {
    let (host, rest) = host_and_rest(raw)?;
    let yt = matches!(
        host.as_str(),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com"
    );
    if yt {
        let path = rest.split(['?', '#']).next().unwrap_or("");
        if path == "/redirect" && depth == 0 {
            return resolve_depth(&query_value(rest, "q")?, 1);
        }
        if path == "/watch"
            && let Some(v) = query_value(rest, "v").filter(|v| valid_id(v))
        {
            return Some(Target::Video(v));
        }
        if let Some(id) = path.strip_prefix("/shorts/").filter(|i| valid_id(i)) {
            return Some(Target::Video(id.to_owned()));
        }
    } else if host == "youtu.be"
        && let Some(id) = rest
            .split(['?', '#'])
            .next()
            .and_then(|p| p.strip_prefix('/'))
            .filter(|i| valid_id(i))
    {
        return Some(Target::Video(id.to_owned()));
    }
    Some(Target::Web(raw.to_owned()))
}

/// "1:23" or "1:02:15" as seconds.
fn timestamp(w: &str) -> Option<u64> {
    let parts: Vec<&str> = w.split(':').collect();
    if !(2..=3).contains(&parts.len())
        || parts
            .iter()
            .any(|p| p.is_empty() || p.len() > 2 || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    if parts.last().is_none_or(|p| p.len() != 2) {
        return None;
    }
    let n: Vec<u64> = parts.iter().filter_map(|p| p.parse().ok()).collect();
    let secs = n.iter().fold(0, |acc, v| acc * 60 + v);
    (n.last().copied()? < 60).then_some(secs)
}

/// Links and timestamps in `text` as (start, end) byte ranges with what they mean.
pub(crate) fn spans(text: &str) -> Vec<(usize, usize, Target)> {
    let mut out = Vec::new();
    let mut start = None;
    let word = |s: usize, e: usize, out: &mut Vec<(usize, usize, Target)>| {
        let w = &text[s..e];
        let lead = w.len() - w.trim_start_matches(['(', '[', '<', '"', '\'']).len();
        let w2 =
            w[lead..].trim_end_matches(['.', ',', ')', ']', '>', '!', '?', ';', ':', '"', '\'']);
        let (s2, e2) = (s + lead, s + lead + w2.len());
        if w2.len() > 8 && w2.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("http")) {
            if let Some(t) = resolve(w2) {
                out.push((s2, e2, t));
            }
        } else if let Some(secs) = timestamp(w2) {
            out.push((s2, e2, Target::Seek(secs)));
        }
    };
    for (i, c) in text.char_indices() {
        if c.is_whitespace() {
            if let Some(s) = start.take() {
                word(s, i, &mut out);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        word(s, text.len(), &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_urls() {
        assert_eq!(
            parse_intake("mica://play/watchlater"),
            Some(Intake::PlayWatchLater)
        );
        assert_eq!(
            parse_intake("mica://play/watchlater/"),
            Some(Intake::PlayWatchLater)
        );
        assert_eq!(
            parse_intake("mica://search?q=lofi%20beats+mix"),
            Some(Intake::Search("lofi beats mix".into()))
        );
    }

    #[test]
    fn only_http_and_https_open() {
        assert_eq!(resolve("javascript:alert(1)"), None);
        assert_eq!(resolve("file:///etc/passwd"), None);
        assert_eq!(resolve("mica-seek:5"), None);
        assert_eq!(
            resolve("https://example.com/a?b=1"),
            Some(Target::Web("https://example.com/a?b=1".into()))
        );
    }

    #[test]
    fn youtube_redirects_unwrap_and_video_links_open_here() {
        assert_eq!(
            resolve(
                "https://www.youtube.com/redirect?event=x&q=https%3A%2F%2Fexample.com%2Fp&redir_token=t"
            ),
            Some(Target::Web("https://example.com/p".into()))
        );
        assert_eq!(
            resolve("https://www.youtube.com/redirect?q=javascript%3Aalert(1)"),
            None
        );
        assert_eq!(
            resolve("https://youtu.be/dQw4w9WgXcQ?t=5"),
            Some(Target::Video("dQw4w9WgXcQ".into()))
        );
        assert_eq!(
            resolve("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=9"),
            Some(Target::Video("dQw4w9WgXcQ".into()))
        );
        assert!(matches!(
            resolve("https://www.youtube.com/@someone"),
            Some(Target::Web(_))
        ));
    }

    #[test]
    fn spans_find_links_and_timestamps() {
        let t = "0:00 Intro, see (https://example.com/x). At 1:02:15 and 12:5 no";
        let s = spans(t);
        let got: Vec<_> = s.iter().map(|(a, b, k)| (&t[*a..*b], k.clone())).collect();
        assert_eq!(got[0], ("0:00", Target::Seek(0)));
        assert_eq!(got[1].0, "https://example.com/x");
        assert_eq!(got[2], ("1:02:15", Target::Seek(3735)));
        assert_eq!(got.len(), 3);
    }

    #[test]
    fn parse_intake_handles_mica_scheme_and_youtube_urls() {
        assert_eq!(
            parse_intake("mica://watch?v=dQw4w9WgXcQ"),
            Some(Intake::Watch("dQw4w9WgXcQ".into()))
        );
        assert_eq!(
            parse_intake("  MICA://watch/?v=dQw4w9WgXcQ&t=42#top  "),
            Some(Intake::Watch("dQw4w9WgXcQ".into()))
        );
        assert_eq!(
            parse_intake("mica://video/dQw4w9WgXcQ"),
            Some(Intake::Watch("dQw4w9WgXcQ".into()))
        );
        assert_eq!(
            parse_intake("mica://video/dQw4w9WgXcQ?t=10"),
            Some(Intake::Watch("dQw4w9WgXcQ".into()))
        );
        assert_eq!(
            parse_intake("mica://shorts/dQw4w9WgXcQ"),
            Some(Intake::Short("dQw4w9WgXcQ".into()))
        );
        assert_eq!(
            parse_intake("mica://channel/UCuAXFkgsw1L7xaCfnd5JJOw"),
            Some(Intake::Channel("UCuAXFkgsw1L7xaCfnd5JJOw".into()))
        );
        assert_eq!(
            parse_intake("https://youtu.be/dQw4w9WgXcQ?t=5"),
            Some(Intake::Watch("dQw4w9WgXcQ".into()))
        );
        assert_eq!(
            parse_intake("https://www.youtube.com/shorts/dQw4w9WgXcQ"),
            Some(Intake::Short("dQw4w9WgXcQ".into()))
        );
        assert_eq!(
            parse_intake("https://www.youtube.com/redirect?q=https%3A%2F%2Fyoutu.be%2FdQw4w9WgXcQ"),
            Some(Intake::Watch("dQw4w9WgXcQ".into()))
        );
        assert_eq!(parse_intake("mica://watch?v=bad"), None);
        assert_eq!(parse_intake("mica://search"), None);
        assert_eq!(parse_intake("mica://search?q=%20"), None);
        assert_eq!(parse_intake("mica://search?q=a%00b"), None);
        assert_eq!(parse_intake("mica://play/other"), None);
        assert_eq!(parse_intake("mica://play/watchlater/x"), None);
        assert_eq!(parse_intake("mica://video/too-short"), None);
        assert_eq!(parse_intake("mica://unknown/dQw4w9WgXcQ"), None);
        assert_eq!(parse_intake("https://example.com/not-youtube"), None);
        assert_eq!(parse_intake("not a url"), None);
    }
}
