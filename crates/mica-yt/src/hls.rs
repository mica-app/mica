//! HLS master playlist filtering for AVPlayer (technical plan §6/§7).
//!
//! The master comes from the network, so it is treated as hostile: every URI must be
//! https on `*.googlevideo.com`, malformed attribute lists and control characters drop
//! the tag, and key/session tags are removed (YouTube HLS is not encrypted).

use crate::error::YtError;
use crate::innertube::{Format, media_url_allowed};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy)]
pub struct Cap {
    /// Keep variants whose short side (min of width, height) is at most this, so portrait
    /// videos are capped the same way as landscape ones.
    pub max_height: u32,
    /// Keep variants at most this frame rate. `None` keeps 60 fps (only when the user
    /// picks it: 1080p60 costs more decoder memory than the gate allows by default).
    pub max_fps: Option<u32>,
    /// Keep SUBTITLES media groups (WebVTT) referenced by kept variants.
    pub keep_subtitles: bool,
    /// Produce a master whose only variant is the AAC audio rendition.
    pub audio_only: bool,
}

impl Cap {
    /// `max_height`, at most 30 fps, no subtitles, video.
    pub fn new(max_height: u32) -> Cap {
        Cap {
            max_height,
            max_fps: Some(30),
            keep_subtitles: false,
            audio_only: false,
        }
    }
}

/// The filtered master and what was removed from it (for a warning log).
#[derive(Debug, Clone, PartialEq)]
pub struct Filtered {
    pub text: String,
    /// `EXT-X-KEY`, `EXT-X-SESSION-KEY` and `EXT-X-SESSION-DATA` lines removed.
    pub dropped_keys: usize,
    /// Lines removed for untrusted URIs, control characters or bad syntax.
    pub dropped_unsafe: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Variant {
    pub bandwidth: u64,
    pub codecs: String,
    pub width: u32,
    pub height: u32,
    pub fps: Option<f32>,
    pub audio_group: Option<String>,
}

type Attrs<'a> = Vec<(&'a str, &'a str)>;

/// Any C0/C1 control character (including tab, CR, LF, ESC, DEL).
fn clean(l: &str) -> bool {
    !l.chars().any(char::is_control)
}

/// Strictly split `KEY=value,KEY="quoted, value"` into pairs (quotes removed). `None` for
/// duplicate keys, unbalanced or stray quotes, empty items, bad key names or control
/// characters.
fn attrs(s: &str) -> Option<Attrs<'_>> {
    if !clean(s) {
        return None;
    }
    let mut out: Attrs = vec![];
    for part in split_top(s)? {
        let (k, v) = part.split_once('=')?;
        if k.is_empty()
            || !k
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
        {
            return None;
        }
        let v = match v.strip_prefix('"') {
            Some(q) => q.strip_suffix('"').filter(|i| !i.contains('"'))?,
            None if v.contains('"') => return None,
            None => v,
        };
        if out.iter().any(|(x, _)| *x == k) {
            return None;
        }
        out.push((k, v));
    }
    Some(out)
}

/// Split on commas outside quotes; `None` if a quote is left open.
fn split_top(s: &str) -> Option<Vec<&str>> {
    let mut out = vec![];
    let (mut start, mut quoted) = (0, false);
    for (i, c) in s.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    (!quoted).then_some(out)
}

fn get<'a>(a: &[(&'a str, &'a str)], k: &str) -> Option<&'a str> {
    a.iter().find(|(x, _)| *x == k).map(|(_, v)| *v)
}

fn variant_of(a: &[(&str, &str)]) -> Option<Variant> {
    let (w, h) = get(a, "RESOLUTION")?.split_once('x')?;
    Some(Variant {
        bandwidth: get(a, "BANDWIDTH")?.parse().ok()?,
        codecs: get(a, "CODECS")?.to_string(),
        width: w.parse().ok()?,
        height: h.parse().ok()?,
        fps: get(a, "FRAME-RATE").and_then(|f| f.parse().ok()),
        audio_group: get(a, "AUDIO").map(Into::into),
    })
}

/// Non-blank lines; `\n`, `\r\n` and bare `\r` all end a line.
fn lines(m: &str) -> impl Iterator<Item = &str> {
    m.split(['\r', '\n']).filter(|l| !l.trim().is_empty())
}

/// All well-formed `EXT-X-STREAM-INF` variants of a master, in order.
pub fn variants(master: &str) -> Vec<Variant> {
    lines(master)
        .filter_map(|l| l.strip_prefix("#EXT-X-STREAM-INF:"))
        .filter_map(|l| variant_of(&attrs(l)?))
        .collect()
}

fn keep(v: &Variant, cap: Cap) -> bool {
    v.width.min(v.height) <= cap.max_height
        && cap
            .max_fps
            .is_none_or(|m| v.fps.is_none_or(|f| f <= m as f32 + 0.01))
        && v.codecs.split(',').any(|c| c.trim().starts_with("avc1"))
}

/// A URI attribute (if any) must be a trusted media URL.
fn uri_attr_ok(a: &[(&str, &str)]) -> bool {
    get(a, "URI").is_none_or(media_url_allowed)
}

/// Master-playlist tags that never carry a URI and may pass through unchanged.
const SAFE_TAGS: &[&str] = &[
    "#EXTM3U",
    "#EXT-X-VERSION",
    "#EXT-X-INDEPENDENT-SEGMENTS",
    "#EXT-X-START",
];

enum Entry<'a> {
    Variant {
        line: &'a str,
        attrs: Option<Attrs<'a>>,
        uri: Option<&'a str>,
    },
    Media {
        line: &'a str,
        attrs: Option<Attrs<'a>>,
    },
    IFrame {
        line: &'a str,
        attrs: Option<Attrs<'a>>,
    },
    Other(&'a str),
}

impl<'a> Entry<'a> {
    /// A variant with good syntax and a trusted URI, before the cap is applied.
    fn variant(&self) -> Option<(Variant, &Attrs<'a>, &'a str)> {
        match self {
            Entry::Variant {
                attrs: Some(a),
                uri: Some(u),
                ..
            } if clean(u) && media_url_allowed(u) => Some((variant_of(a)?, a, *u)),
            _ => None,
        }
    }
}

const KEY_TAGS: [&str; 3] = ["#EXT-X-KEY:", "#EXT-X-SESSION-KEY:", "#EXT-X-SESSION-DATA:"];

/// Keep only H.264 (`avc1`) variants within `cap`, drop VP9/AV1/HEVC and their I-frame
/// playlists, keep only the audio (and optionally subtitle) groups still referenced, drop
/// anything with an untrusted URI or broken syntax. Other tags pass through untouched.
/// With `cap.audio_only`, the result has a single variant: the AAC audio rendition.
pub fn filter(master: &str, cap: Cap) -> Result<Filtered, YtError> {
    let (mut dropped_keys, mut dropped_unsafe) = (0, 0);
    let ls: Vec<&str> = lines(master).collect();
    let mut entries = vec![];
    let mut i = 0;
    while i < ls.len() {
        let l = ls[i];
        i += 1;
        if !clean(l) {
            dropped_unsafe += 1;
        } else if let Some(rest) = l.strip_prefix("#EXT-X-STREAM-INF:") {
            // The URI is the next line that is not a comment; a tag first means none.
            let mut uri = None;
            while let Some(n) = ls.get(i) {
                if n.starts_with('#') && !n.starts_with("#EXT") {
                    i += 1;
                    continue;
                }
                if !n.starts_with('#') {
                    uri = Some(*n);
                    i += 1;
                }
                break;
            }
            entries.push(Entry::Variant {
                line: l,
                attrs: attrs(rest),
                uri,
            });
        } else if KEY_TAGS.iter().any(|t| l.starts_with(t)) {
            dropped_keys += 1;
        } else if let Some(rest) = l.strip_prefix("#EXT-X-MEDIA:") {
            entries.push(Entry::Media {
                line: l,
                attrs: attrs(rest),
            });
        } else if let Some(rest) = l.strip_prefix("#EXT-X-I-FRAME-STREAM-INF:") {
            entries.push(Entry::IFrame {
                line: l,
                attrs: attrs(rest),
            });
        } else if let Some(rest) = l.strip_prefix("#EXT-X-MAP:") {
            if attrs(rest).is_some_and(|a| get(&a, "URI").is_some() && uri_attr_ok(&a)) {
                entries.push(Entry::Other(l));
            } else {
                dropped_unsafe += 1;
            }
        } else if SAFE_TAGS
            .iter()
            .any(|t| l == *t || l.starts_with(&format!("{t}:")))
        {
            // Only tags known to carry no URI pass through. Anything else (content steering,
            // EXT-X-DEFINE imports, future URI-bearing tags) could make AVPlayer contact a
            // host outside the allowlist, so it is dropped.
            entries.push(Entry::Other(l));
        } else if l.starts_with("#EXT") {
            dropped_unsafe += 1;
        } else if !l.starts_with('#') {
            // A URI with no STREAM-INF before it.
            dropped_unsafe += 1;
        }
        // Plain comments are dropped silently.
    }

    // Renditions with good syntax and a trusted (or no) URI, by (TYPE, GROUP-ID).
    let mut groups: HashSet<(&str, &str)> = HashSet::new();
    for e in &entries {
        if let Entry::Media { attrs: Some(a), .. } = e
            && uri_attr_ok(a)
            && let (Some(t), Some(g)) = (get(a, "TYPE"), get(a, "GROUP-ID"))
        {
            groups.insert((t, g));
        }
    }
    let audio_ok = |a: &Attrs| get(a, "AUDIO").is_none_or(|g| groups.contains(&("AUDIO", g)));

    if cap.audio_only {
        return audio_only(&entries, &groups, dropped_keys, dropped_unsafe);
    }

    // Which variants stay, and which groups do they reference?
    let (mut audio, mut subs) = (HashSet::new(), HashSet::new());
    let mut kept = 0;
    for e in &entries {
        if let Some((v, a, _)) = e.variant()
            && keep(&v, cap)
            && audio_ok(a)
        {
            kept += 1;
            if let Some(g) = get(a, "AUDIO") {
                audio.insert(g);
            }
            if let Some(g) = get(a, "SUBTITLES").filter(|g| groups.contains(&("SUBTITLES", g))) {
                subs.insert(g);
            }
        }
    }
    if kept == 0 {
        return Err(YtError::NoPlayableFormat);
    }

    let mut out = String::with_capacity(master.len());
    let mut push = |l: &str| {
        out.push_str(l);
        out.push('\n');
    };
    // (bandwidth, STREAM-INF line, URI), emitted after the other tags, highest bandwidth first:
    // AVPlayer starts on the first listed variant, YouTube lists 240p first, and with a 2 s
    // forward buffer AVPlayer took ~25 s to climb to 1080p (spike 1).
    let mut kept_variants: Vec<(u64, String, &str)> = vec![];
    for e in &entries {
        match e {
            Entry::Variant { line, .. } => match e.variant() {
                Some((v, a, uri)) if keep(&v, cap) && audio_ok(a) => {
                    let sub_ok = get(a, "SUBTITLES").is_some_and(|g| subs.contains(g));
                    let line = if cap.keep_subtitles && sub_ok {
                        line.to_string()
                    } else {
                        strip_attr(line, "SUBTITLES")
                    };
                    kept_variants.push((v.bandwidth, line, uri));
                }
                _ => dropped_unsafe += usize::from(e.variant().is_none()),
            },
            Entry::Media { line, attrs } => {
                let ok = attrs.as_ref().is_some_and(|a| {
                    let g = get(a, "GROUP-ID").unwrap_or("");
                    uri_attr_ok(a)
                        && match get(a, "TYPE") {
                            Some("AUDIO") => audio.contains(g),
                            Some("SUBTITLES") => cap.keep_subtitles && subs.contains(g),
                            _ => true,
                        }
                });
                if ok {
                    push(line);
                }
            }
            Entry::IFrame { line, attrs } => {
                let ok = attrs.as_ref().is_some_and(|a| {
                    get(a, "URI").is_some()
                        && uri_attr_ok(a)
                        && variant_of(a).is_some_and(|v| keep(&v, cap))
                });
                if ok {
                    push(line);
                }
            }
            Entry::Other(l) => push(l),
        }
    }
    kept_variants.sort_by_key(|v| std::cmp::Reverse(v.0));
    for (_, line, uri) in &kept_variants {
        push(line);
        push(uri);
    }
    Ok(Filtered {
        text: out,
        dropped_keys,
        dropped_unsafe,
    })
}

/// Master with one variant: the AAC rendition of a trusted audio group. AAC-LC
/// (`mp4a.40.2`) is preferred over HE-AAC.
fn audio_only<'a>(
    entries: &[Entry<'a>],
    groups: &HashSet<(&str, &str)>,
    dropped_keys: usize,
    dropped_unsafe: usize,
) -> Result<Filtered, YtError> {
    // Group -> its AAC codec, learned from the variants that reference it.
    let mut best: Option<(&'a str, &'a str)> = None;
    for e in entries {
        let Some((v, a, _)) = e.variant() else {
            continue;
        };
        let (Some(g), Some(c)) = (
            get(a, "AUDIO").filter(|g| groups.contains(&("AUDIO", g))),
            get(a, "CODECS").and_then(|s| {
                s.split(',')
                    .map(str::trim)
                    .find(|c| c.starts_with("mp4a.40.") && !v.codecs.is_empty())
            }),
        ) else {
            continue;
        };
        if best.is_none_or(|(_, bc)| bc != "mp4a.40.2" && c == "mp4a.40.2") {
            best = Some((g, c));
        }
    }
    let (group, codec) = best.ok_or(YtError::NoPlayableFormat)?;
    let uri = entries
        .iter()
        .find_map(|e| match e {
            Entry::Media { attrs: Some(a), .. }
                if get(a, "TYPE") == Some("AUDIO") && get(a, "GROUP-ID") == Some(group) =>
            {
                get(a, "URI").filter(|u| media_url_allowed(u))
            }
            _ => None,
        })
        .ok_or(YtError::NoPlayableFormat)?;
    // shortcut: fixed peak bandwidth per AAC profile (YouTube LC ≤ 128 kbps, HE ≤ 48 kbps);
    // read it from the media playlist if AVPlayer ever picks badly.
    let bandwidth = if codec == "mp4a.40.2" {
        192_000
    } else {
        64_000
    };
    let mut text = String::from("#EXTM3U\n");
    for e in entries {
        if let Entry::Other(l) = e
            && *l != "#EXTM3U"
            && !l.starts_with("#EXT-X-MAP")
        {
            text.push_str(l);
            text.push('\n');
        }
    }
    text.push_str(&format!(
        "#EXT-X-STREAM-INF:BANDWIDTH={bandwidth},CODECS=\"{codec}\"\n{uri}\n"
    ));
    Ok(Filtered {
        text,
        dropped_keys,
        dropped_unsafe,
    })
}

/// Remove `,KEY="..."` / `,KEY=value` from a tag line.
fn strip_attr(line: &str, key: &str) -> String {
    let (head, rest) = line.split_once(':').unwrap_or((line, ""));
    let kept: Vec<&str> = split_top(rest)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.split_once('=').is_none_or(|(k, _)| k != key))
        .collect();
    format!("{head}:{}", kept.join(","))
}

/// Synthesize a local HLS master and media playlists from DASH-style adaptive formats
/// (`EXT-X-MAP` for `initRange`, one `EXT-X-BYTERANGE` per `sidx` reference).
///
/// TODO(spike 3, route 2): not implemented. Needed, per format: a ranged GET of
/// `indexRange` from the format URL (works with a plain `Range` header, verified for
/// visionos and android_vr URLs on 2026-12-06), a `sidx` box parser (version 0/1, reference
/// sizes and durations), then one media playlist per chosen video and audio format plus a
/// master with `EXT-X-MEDIA TYPE=AUDIO` and `EXT-X-STREAM-INF`. The playlists must be served
/// to AVPlayer by the resource loader. visionos HLS covers every canary video that
/// android_vr covers, so this only matters if visionos stops working.
pub fn synthesize(_video: &Format, _audio: &Format) -> Result<String, YtError> {
    Err(YtError::Unimplemented("hls::synthesize"))
}

#[cfg(test)]
mod tag_allowlist_tests {
    use super::*;

    #[test]
    fn uri_bearing_unknown_tags_are_dropped() {
        let m = "#EXTM3U\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-CONTENT-STEERING:SERVER-URI=\"https://evil.example/s\"\n#EXT-X-DEFINE:IMPORT=\"x\"\n#EXT-X-STREAM-INF:BANDWIDTH=1,CODECS=\"avc1.4D401E,mp4a.40.2\",RESOLUTION=640x360,FRAME-RATE=30\nhttps://rr1---sn-x.googlevideo.com/v.m3u8\n";
        let f = filter(m, Cap::new(1080)).unwrap();
        assert!(!f.text.contains("CONTENT-STEERING"));
        assert!(!f.text.contains("EXT-X-DEFINE"));
        assert!(f.text.contains("#EXT-X-INDEPENDENT-SEGMENTS"));
        assert!(f.text.contains("googlevideo.com/v.m3u8"));
    }

    #[test]
    fn best_variant_listed_first() {
        let m = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=300000,CODECS=\"avc1.4D4015,mp4a.40.2\",RESOLUTION=426x240,FRAME-RATE=24\nhttps://rr1---sn-x.googlevideo.com/240.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=4600000,CODECS=\"avc1.640028,mp4a.40.2\",RESOLUTION=1920x1080,FRAME-RATE=24\nhttps://rr1---sn-x.googlevideo.com/1080.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2500000,CODECS=\"avc1.4D401F,mp4a.40.2\",RESOLUTION=1280x720,FRAME-RATE=24\nhttps://rr1---sn-x.googlevideo.com/720.m3u8\n";
        let t = filter(m, Cap::new(1080)).unwrap().text;
        let pos = |s: &str| t.find(s).unwrap();
        assert!(
            pos("1080.m3u8") < pos("720.m3u8") && pos("720.m3u8") < pos("240.m3u8"),
            "{t}"
        );
        let t = filter(m, Cap::new(720)).unwrap().text;
        assert!(!t.contains("1080.m3u8") && t.find("720.m3u8") < t.find("240.m3u8"));
    }
}
