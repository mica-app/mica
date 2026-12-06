//! HLS master playlist filtering for AVPlayer (technical plan §6/§7).

use crate::error::YtError;
use crate::innertube::Format;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy)]
pub struct Cap {
    /// Keep variants whose RESOLUTION height is at most this.
    pub max_height: u32,
    /// Keep SUBTITLES media groups (WebVTT) referenced by kept variants.
    pub keep_subtitles: bool,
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

/// Split `KEY=value,KEY="quoted, value"` into pairs.
fn attrs(s: &str) -> Vec<(&str, &str)> {
    let mut out = vec![];
    let (mut start, mut quoted) = (0, false);
    let b = s.as_bytes();
    for i in 0..=b.len() {
        if i < b.len() && b[i] == b'"' {
            quoted = !quoted;
        }
        if i == b.len() || (b[i] == b',' && !quoted) {
            if let Some((k, v)) = s[start..i].split_once('=') {
                out.push((k, v.trim_matches('"')));
            }
            start = i + 1;
        }
    }
    out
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

/// All `EXT-X-STREAM-INF` variants of a master, in order.
pub fn variants(master: &str) -> Vec<Variant> {
    master
        .lines()
        .filter_map(|l| l.strip_prefix("#EXT-X-STREAM-INF:"))
        .filter_map(|l| variant_of(&attrs(l)))
        .collect()
}

fn keep(v: &Variant, cap: Cap) -> bool {
    v.height <= cap.max_height && v.codecs.split(',').any(|c| c.trim().starts_with("avc1"))
}

/// Keep only H.264 (`avc1`) variants up to `cap.max_height`, drop VP9/AV1/HEVC and their
/// I-frame playlists, keep only the audio (and optionally subtitle) groups still referenced.
/// Everything else (URIs, ordering, other tags) is passed through untouched.
pub fn filter(master: &str, cap: Cap) -> Result<String, YtError> {
    let lines: Vec<&str> = master.lines().collect();
    // Pass 1: which groups do the kept variants reference?
    let (mut audio, mut subs) = (HashSet::new(), HashSet::new());
    let mut kept = 0;
    for l in &lines {
        if let Some(rest) = l.strip_prefix("#EXT-X-STREAM-INF:") {
            let a = attrs(rest);
            if variant_of(&a).is_some_and(|v| keep(&v, cap)) {
                kept += 1;
                if let Some(g) = get(&a, "AUDIO") {
                    audio.insert(g.to_string());
                }
                if let Some(g) = get(&a, "SUBTITLES") {
                    subs.insert(g.to_string());
                }
            }
        }
    }
    if kept == 0 {
        return Err(YtError::NoPlayableFormat);
    }
    // Pass 2: emit.
    let mut out = String::with_capacity(master.len());
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        i += 1;
        if let Some(rest) = l.strip_prefix("#EXT-X-STREAM-INF:") {
            let uri = lines.get(i).copied().unwrap_or("");
            i += 1;
            let a = attrs(rest);
            if variant_of(&a).is_some_and(|v| keep(&v, cap)) {
                if cap.keep_subtitles {
                    out.push_str(l);
                } else {
                    out.push_str(&strip_attr(l, "SUBTITLES"));
                }
                out.push('\n');
                out.push_str(uri);
                out.push('\n');
            }
        } else if let Some(rest) = l.strip_prefix("#EXT-X-MEDIA:") {
            let a = attrs(rest);
            let g = get(&a, "GROUP-ID").unwrap_or("");
            let ok = match get(&a, "TYPE") {
                Some("AUDIO") => audio.contains(g),
                Some("SUBTITLES") => cap.keep_subtitles && subs.contains(g),
                _ => true,
            };
            if ok {
                out.push_str(l);
                out.push('\n');
            }
        } else if let Some(rest) = l.strip_prefix("#EXT-X-I-FRAME-STREAM-INF:") {
            if variant_of(&attrs(rest)).is_some_and(|v| keep(&v, cap)) {
                out.push_str(l);
                out.push('\n');
            }
        } else {
            out.push_str(l);
            out.push('\n');
        }
    }
    Ok(out)
}

/// Remove `,KEY="..."` / `,KEY=value` from a tag line.
fn strip_attr(line: &str, key: &str) -> String {
    let (head, rest) = line.split_once(':').unwrap_or((line, ""));
    let kept: Vec<&str> = split_top(rest)
        .into_iter()
        .filter(|p| p.split_once('=').is_none_or(|(k, _)| k != key))
        .collect();
    format!("{head}:{}", kept.join(","))
}

fn split_top(s: &str) -> Vec<&str> {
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
    out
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
