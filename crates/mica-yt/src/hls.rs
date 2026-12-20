//! HLS master playlist filtering for AVPlayer (technical plan §6/§7).
//!
//! The master comes from the network, so it is treated as hostile: every URI must be
//! https on `*.googlevideo.com`, malformed attribute lists and control characters drop
//! the tag, and key/session tags are removed (YouTube HLS is not encrypted).

use crate::error::YtError;
use crate::innertube::{Format, media_url_allowed};
use crate::sidx::SidxBox;
use std::collections::HashSet;

/// Virtual URIs referenced inside locally synthesized HLS master playlists.
pub const LOCAL_VIDEO_URI: &str = "mica-hls://local/video.m3u8";
pub const LOCAL_AUDIO_URI: &str = "mica-hls://local/audio.m3u8";

#[derive(Debug, Clone, Copy)]
pub struct Cap {
    /// Keep variants whose short side (min of width, height) is at most this, so portrait
    /// videos are capped the same way as landscape ones.
    pub max_height: u32,
    /// Keep variants at most this frame rate. `None` (the default) plays each video at its
    /// own frame rate, so 60 fps uploads stay 60 fps at 720p and 1080p (owner, 2026-12-07).
    /// `Some(30)` is for the battery saver; YouTube has no 30 fps 720p+ variant of a 60 fps
    /// upload, so it lowers the resolution of those videos.
    pub max_fps: Option<u32>,
    /// Keep SUBTITLES media groups (WebVTT) referenced by kept variants.
    pub keep_subtitles: bool,
    /// Produce a master whose only variant is the AAC audio rendition.
    pub audio_only: bool,
    /// Also keep SDR VP9 variants taller than 1080 (YouTube has no H.264 above 1080). Only
    /// for a Mac that decodes VP9 in hardware, and only when the person picked such a height.
    pub vp9_above_1080: bool,
}

impl Cap {
    /// `max_height`, the video's own frame rate, no subtitles, video.
    pub fn new(max_height: u32) -> Cap {
        Cap {
            max_height,
            max_fps: None,
            keep_subtitles: false,
            audio_only: false,
            vp9_above_1080: false,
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
    /// `VIDEO-RANGE`: SDR, PQ or HLG.
    pub video_range: Option<String>,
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
        video_range: get(a, "VIDEO-RANGE").map(Into::into),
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

/// The audio rendition the best variant of a (filtered) master plays: its playlist URI and
/// the loudness YouTube measured for it. `None` unless that variant is AAC-LC (`mp4a.40.2`)
/// and its group has a trusted playlist.
pub fn soundtrack_of(master: &str) -> Option<(String, Option<f32>)> {
    let group = lines(master)
        .filter_map(|l| l.strip_prefix("#EXT-X-STREAM-INF:"))
        .filter_map(|l| {
            let a = attrs(l)?;
            let v = variant_of(&a)?;
            (v.codecs.split(',').any(|c| c.trim() == "mp4a.40.2")).then_some(v.audio_group?)
        })
        .next()?;
    lines(master)
        .filter_map(|l| l.strip_prefix("#EXT-X-MEDIA:"))
        .filter_map(attrs)
        .find(|a| get(a, "TYPE") == Some("AUDIO") && get(a, "GROUP-ID") == Some(group.as_str()))
        .and_then(|a| {
            let uri = get(&a, "URI").filter(|u| media_url_allowed(u))?;
            let lufs = get(&a, "YT-EXT-ABSOLUTE-LOUDNESS").and_then(|v| v.parse().ok());
            Some((uri.to_string(), lufs))
        })
}

/// One segment of a media playlist.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaSegment {
    pub uri: String,
    pub secs: f64,
}

const MAX_SEGMENTS: usize = 20_000;

/// A finished (VOD) media playlist of plain segments with trusted URIs. Anything else
/// (live, encryption, byte ranges, init sections, discontinuities) is refused: the caller
/// then keeps the ordinary sound.
pub fn media_segments(text: &str) -> Result<Vec<MediaSegment>, YtError> {
    let bad = |what: &str| YtError::Parse(format!("media playlist: {what}"));
    let mut out = Vec::new();
    let (mut first, mut ended, mut dur) = (true, false, None);
    for l in lines(text) {
        if !clean(l) {
            return Err(bad("control character"));
        }
        if std::mem::take(&mut first) && l != "#EXTM3U" {
            return Err(bad("not a playlist"));
        }
        if let Some(r) = l.strip_prefix("#EXTINF:") {
            let d: f64 = r
                .split(',')
                .next()
                .and_then(|n| n.parse().ok())
                .filter(|d: &f64| d.is_finite() && *d > 0.0 && *d <= 30.0)
                .ok_or_else(|| bad("duration"))?;
            dur = Some(d);
        } else if l == "#EXT-X-ENDLIST" {
            ended = true;
        } else if !l.starts_with('#') {
            if !media_url_allowed(l) || out.len() >= MAX_SEGMENTS {
                return Err(bad("segment address"));
            }
            out.push(MediaSegment {
                uri: l.to_string(),
                secs: dur.take().ok_or_else(|| bad("segment without duration"))?,
            });
        } else if [
            "#EXT-X-KEY",
            "#EXT-X-MAP",
            "#EXT-X-BYTERANGE",
            "#EXT-X-DISCONTINUITY",
        ]
        .iter()
        .any(|t| l.starts_with(t))
        {
            return Err(bad("unsupported tag"));
        }
    }
    if !ended || out.is_empty() {
        return Err(bad("live or empty"));
    }
    Ok(out)
}

fn keep(v: &Variant, cap: Cap) -> bool {
    v.width.min(v.height) <= cap.max_height
        && cap
            .max_fps
            .is_none_or(|m| v.fps.is_none_or(|f| f <= m as f32 + 0.01))
        && (is_avc(v) || (cap.vp9_above_1080 && is_tall_sdr_vp9(v)))
}

fn is_avc(v: &Variant) -> bool {
    v.codecs.split(',').any(|c| c.trim().starts_with("avc1"))
}

fn is_tall_sdr_vp9(v: &Variant) -> bool {
    v.width.min(v.height) > 1080
        && v.codecs.split(',').any(|c| c.trim().starts_with("vp09"))
        && v.video_range.as_deref().is_none_or(|r| r == "SDR")
}

/// Heights above 1080 the master offers as SDR VP9 (the only way YouTube sends them).
pub fn tall_vp9_heights(master: &str) -> Vec<u32> {
    let mut h: Vec<u32> = variants(master)
        .iter()
        .filter(|v| is_tall_sdr_vp9(v))
        .map(|v| v.width.min(v.height))
        .collect();
    h.sort_unstable();
    h.dedup();
    h
}

/// A URI attribute (if any) must be a trusted media URL.
fn uri_attr_ok(a: &[(&str, &str)]) -> bool {
    get(a, "URI").is_none_or(media_url_allowed)
}

/// A `#EXT-X-MEDIA` URI attribute must be a trusted media URL, or for `TYPE=AUDIO` the exact
/// locally synthesized audio playlist URI.
fn media_uri_attr_ok(a: &[(&str, &str)]) -> bool {
    get(a, "URI").is_none_or(|u| {
        media_url_allowed(u) || (get(a, "TYPE") == Some("AUDIO") && u == LOCAL_AUDIO_URI)
    })
}

fn variant_uri_ok(u: &str) -> bool {
    clean(u) && (media_url_allowed(u) || u == LOCAL_VIDEO_URI)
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
            } if variant_uri_ok(u) => Some((variant_of(a)?, a, *u)),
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
            && media_uri_attr_ok(a)
            && let (Some(t), Some(g)) = (get(a, "TYPE"), get(a, "GROUP-ID"))
        {
            groups.insert((t, g));
        }
    }
    let audio_ok = |a: &Attrs| get(a, "AUDIO").is_none_or(|g| groups.contains(&("AUDIO", g)));

    if cap.audio_only {
        return audio_only(&entries, &groups, dropped_keys, dropped_unsafe);
    }

    // A synthesized master has the one variant there is; a taller picture beats no picture.
    let cap = if entries
        .iter()
        .any(|e| e.variant().is_some_and(|(_, _, u)| u == LOCAL_VIDEO_URI))
    {
        Cap {
            max_height: u32::MAX,
            max_fps: None,
            ..cap
        }
    } else {
        cap
    };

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
    for e in &entries {
        match e {
            Entry::Variant { line, .. } => match e.variant() {
                Some((v, a, uri)) if keep(&v, cap) && audio_ok(a) => {
                    let sub_ok = get(a, "SUBTITLES").is_some_and(|g| subs.contains(g));
                    if cap.keep_subtitles && sub_ok {
                        push(line);
                    } else {
                        push(&strip_attr(line, "SUBTITLES"));
                    }
                    push(uri);
                }
                _ => dropped_unsafe += usize::from(e.variant().is_none()),
            },
            Entry::Media { line, attrs } => {
                let ok = attrs.as_ref().is_some_and(|a| {
                    let g = get(a, "GROUP-ID").unwrap_or("");
                    media_uri_attr_ok(a)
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
                get(a, "URI").filter(|u| media_url_allowed(u) || *u == LOCAL_AUDIO_URI)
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

/// Synthesized HLS master and separate video/audio VOD media playlists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthesizedHls {
    pub master: String,
    pub video_playlist: String,
    pub audio_playlist: String,
}

fn media_playlist_from_sidx(format: &Format, sidx: &SidxBox) -> Result<String, YtError> {
    let url = format.url.as_deref().ok_or(YtError::NoPlayableFormat)?;
    if !media_url_allowed(url) {
        return Err(YtError::UntrustedUrl);
    }
    let init = format
        .init_range
        .as_ref()
        .ok_or(YtError::NoPlayableFormat)?;
    let index = format
        .index_range
        .as_ref()
        .ok_or(YtError::NoPlayableFormat)?;
    let init_len = init
        .end
        .checked_sub(init.start)
        .and_then(|d| d.checked_add(1))
        .ok_or(YtError::NoPlayableFormat)?;
    let segments = sidx.segments(index.end);
    if segments.is_empty() {
        return Err(YtError::NoPlayableFormat);
    }

    let target_duration = segments
        .iter()
        .map(|s| s.duration_s)
        .fold(0.0_f64, f64::max)
        .ceil()
        .max(1.0) as u64;

    let mut out = String::new();
    out.push_str("#EXTM3U\n");
    out.push_str("#EXT-X-VERSION:7\n");
    out.push_str(&format!("#EXT-X-TARGETDURATION:{target_duration}\n"));
    out.push_str("#EXT-X-PLAYLIST-TYPE:VOD\n");
    out.push_str(&format!(
        "#EXT-X-MAP:URI=\"{url}\",BYTERANGE=\"{init_len}@{}\"\n",
        init.start
    ));
    for seg in &segments {
        out.push_str(&format!(
            "#EXTINF:{:.3},\n#EXT-X-BYTERANGE:{}@{}\n{url}\n",
            seg.duration_s, seg.length, seg.offset
        ));
    }
    out.push_str("#EXT-X-ENDLIST\n");
    Ok(out)
}

/// Synthesize a local HLS master and VOD media playlists from DASH-style adaptive formats
/// and their parsed `sidx` boxes.
pub fn synthesize_from_sidx(
    video: &Format,
    video_sidx: &SidxBox,
    audio: &Format,
    audio_sidx: &SidxBox,
    video_media_uri: &str,
    audio_media_uri: &str,
) -> Result<SynthesizedHls, YtError> {
    let video_playlist = media_playlist_from_sidx(video, video_sidx)?;
    let audio_playlist = media_playlist_from_sidx(audio, audio_sidx)?;

    let mut stream_attrs = vec![format!(
        "BANDWIDTH={}",
        video.bitrate.saturating_add(audio.bitrate)
    )];
    if let (Some(w), Some(h)) = (video.width, video.height) {
        stream_attrs.push(format!("RESOLUTION={w}x{h}"));
    }
    if let Some(fps) = video.fps {
        stream_attrs.push(format!("FRAME-RATE={fps}"));
    }
    let codecs: Vec<&str> = [video.codecs(), audio.codecs()]
        .into_iter()
        .filter(|c| !c.is_empty())
        .collect();
    if !codecs.is_empty() {
        stream_attrs.push(format!("CODECS=\"{}\"", codecs.join(",")));
    }
    stream_attrs.push("AUDIO=\"aud\"".into());

    let mut master = String::new();
    master.push_str("#EXTM3U\n");
    master.push_str("#EXT-X-VERSION:7\n");
    master.push_str("#EXT-X-INDEPENDENT-SEGMENTS\n");
    master.push_str(&format!(
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"Default\",DEFAULT=YES,AUTOSELECT=YES,URI=\"{audio_media_uri}\"\n"
    ));
    master.push_str(&format!(
        "#EXT-X-STREAM-INF:{}\n{video_media_uri}\n",
        stream_attrs.join(",")
    ));

    Ok(SynthesizedHls {
        master,
        video_playlist,
        audio_playlist,
    })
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
    #[test]
    fn soundtrack_is_the_aac_lc_group_of_the_best_variant() {
        let m = "#EXTM3U\n#EXT-X-MEDIA:URI=\"https://a.googlevideo.com/p/233\",TYPE=AUDIO,GROUP-ID=\"233\",NAME=\"Default\",YT-EXT-ABSOLUTE-LOUDNESS=-18.710\n#EXT-X-MEDIA:URI=\"https://a.googlevideo.com/p/234\",TYPE=AUDIO,GROUP-ID=\"234\",NAME=\"Default\",YT-EXT-ABSOLUTE-LOUDNESS=-17.5\n#EXT-X-STREAM-INF:BANDWIDTH=3,CODECS=\"avc1.4D4015,mp4a.40.5\",RESOLUTION=426x240,AUDIO=\"233\"\nhttps://a.googlevideo.com/v1\n#EXT-X-STREAM-INF:BANDWIDTH=4,CODECS=\"avc1.4D4015,mp4a.40.2\",RESOLUTION=426x240,AUDIO=\"234\"\nhttps://a.googlevideo.com/v2\n";
        assert_eq!(
            soundtrack_of(m),
            Some(("https://a.googlevideo.com/p/234".into(), Some(-17.5)))
        );
        assert_eq!(
            soundtrack_of(&m.replace("a.googlevideo.com/p/", "evil.example/p/")),
            None
        );
    }

    #[test]
    fn media_playlist_is_strict() {
        let ok = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXTINF:4.0333,\nhttps://a.googlevideo.com/s1\n#EXTINF:4.3,\nhttps://a.googlevideo.com/s2\n#EXT-X-ENDLIST\n";
        let segs = media_segments(ok).unwrap();
        assert_eq!(segs.len(), 2);
        assert!((segs[1].secs - 4.3).abs() < 1e-9);
        for bad in [
            ok.replace("#EXT-X-ENDLIST\n", ""),
            ok.replace("a.googlevideo.com/s2", "evil.example/s2"),
            ok.replace("#EXTINF:4.3", "#EXTINF:0"),
            ok.replace("#EXT-X-VERSION:3", "#EXT-X-KEY:METHOD=AES-128"),
            ok.replace("#EXT-X-VERSION:3", "#EXT-X-MAP:URI=\"x\""),
            ok.replace("#EXTM3U", "#EXTM3X"),
            ok.replace("#EXTINF:4.0333,\n", ""),
            "#EXTM3U\n#EXT-X-ENDLIST\n".to_string(),
        ] {
            assert!(media_segments(&bad).is_err(), "{bad}");
        }
    }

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

    fn sample_video_audio() -> (Format, SidxBox, Format, SidxBox) {
        use crate::innertube::Range;
        use crate::sidx::SidxRef;
        let video = Format {
            itag: 137,
            mime_type: "video/mp4; codecs=\"avc1.640028\"".into(),
            bitrate: 2_500_000,
            width: Some(1920),
            height: Some(1080),
            fps: Some(30),
            url: Some("https://rr1---sn-test.googlevideo.com/videoplayback?v=1".into()),
            init_range: Some(Range { start: 0, end: 739 }),
            index_range: Some(Range {
                start: 740,
                end: 1000,
            }),
            ..Default::default()
        };
        let video_sidx = SidxBox {
            timescale: 1000,
            first_offset: 0,
            references: vec![
                SidxRef {
                    referenced_size: 5000,
                    subsegment_duration: 4200,
                },
                SidxRef {
                    referenced_size: 6000,
                    subsegment_duration: 3100,
                },
            ],
        };
        let audio = Format {
            itag: 140,
            mime_type: "audio/mp4; codecs=\"mp4a.40.2\"".into(),
            bitrate: 128_000,
            url: Some("https://rr1---sn-test.googlevideo.com/videoplayback?a=1".into()),
            init_range: Some(Range { start: 0, end: 639 }),
            index_range: Some(Range {
                start: 640,
                end: 800,
            }),
            ..Default::default()
        };
        let audio_sidx = SidxBox {
            timescale: 1000,
            first_offset: 10,
            references: vec![SidxRef {
                referenced_size: 2000,
                subsegment_duration: 5000,
            }],
        };
        (video, video_sidx, audio, audio_sidx)
    }

    #[test]
    fn synthesize_from_sidx_builds_master_and_vod_playlists() {
        let (video, video_sidx, audio, audio_sidx) = sample_video_audio();
        let hls = synthesize_from_sidx(
            &video,
            &video_sidx,
            &audio,
            &audio_sidx,
            "mica-hls://video.m3u8",
            "mica-hls://audio.m3u8",
        )
        .unwrap();

        assert!(hls.master.starts_with("#EXTM3U\n"));
        assert!(hls.master.contains(
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"Default\",DEFAULT=YES,AUTOSELECT=YES,URI=\"mica-hls://audio.m3u8\""
        ));
        assert!(hls.master.contains(
            "#EXT-X-STREAM-INF:BANDWIDTH=2628000,RESOLUTION=1920x1080,FRAME-RATE=30,CODECS=\"avc1.640028,mp4a.40.2\",AUDIO=\"aud\"\nmica-hls://video.m3u8\n"
        ));

        assert!(hls.video_playlist.contains("#EXT-X-VERSION:7\n"));
        assert!(hls.video_playlist.contains("#EXT-X-TARGETDURATION:5\n"));
        assert!(hls.video_playlist.contains("#EXT-X-PLAYLIST-TYPE:VOD\n"));
        assert!(hls.video_playlist.contains(
            "#EXT-X-MAP:URI=\"https://rr1---sn-test.googlevideo.com/videoplayback?v=1\",BYTERANGE=\"740@0\"\n"
        ));
        assert!(hls.video_playlist.contains(
            "#EXTINF:4.200,\n#EXT-X-BYTERANGE:5000@1001\nhttps://rr1---sn-test.googlevideo.com/videoplayback?v=1\n"
        ));
        assert!(hls.video_playlist.contains(
            "#EXTINF:3.100,\n#EXT-X-BYTERANGE:6000@6001\nhttps://rr1---sn-test.googlevideo.com/videoplayback?v=1\n"
        ));
        assert!(hls.video_playlist.ends_with("#EXT-X-ENDLIST\n"));

        assert!(hls.audio_playlist.contains("#EXT-X-TARGETDURATION:5\n"));
        assert!(hls.audio_playlist.contains(
            "#EXT-X-MAP:URI=\"https://rr1---sn-test.googlevideo.com/videoplayback?a=1\",BYTERANGE=\"640@0\"\n"
        ));
        assert!(hls.audio_playlist.contains(
            "#EXTINF:5.000,\n#EXT-X-BYTERANGE:2000@811\nhttps://rr1---sn-test.googlevideo.com/videoplayback?a=1\n"
        ));
        assert!(hls.audio_playlist.ends_with("#EXT-X-ENDLIST\n"));
    }

    #[test]
    fn synthesize_from_sidx_rejects_untrusted_urls() {
        let (mut video, video_sidx, audio, audio_sidx) = sample_video_audio();
        video.url = Some("https://evil.example/video.mp4".into());
        assert_eq!(
            synthesize_from_sidx(&video, &video_sidx, &audio, &audio_sidx, "v.m3u8", "a.m3u8"),
            Err(YtError::UntrustedUrl)
        );

        let (video, video_sidx, mut audio, audio_sidx) = sample_video_audio();
        audio.url = Some("http://rr1---sn-test.googlevideo.com/audio.mp4".into());
        assert_eq!(
            synthesize_from_sidx(&video, &video_sidx, &audio, &audio_sidx, "v.m3u8", "a.m3u8"),
            Err(YtError::UntrustedUrl)
        );
    }

    #[test]
    fn synthesize_from_sidx_rejects_missing_ranges_or_segments() {
        let (mut video, video_sidx, audio, audio_sidx) = sample_video_audio();
        video.init_range = None;
        assert_eq!(
            synthesize_from_sidx(&video, &video_sidx, &audio, &audio_sidx, "v.m3u8", "a.m3u8"),
            Err(YtError::NoPlayableFormat)
        );

        let (video, video_sidx, mut audio, audio_sidx) = sample_video_audio();
        audio.index_range = None;
        assert_eq!(
            synthesize_from_sidx(&video, &video_sidx, &audio, &audio_sidx, "v.m3u8", "a.m3u8"),
            Err(YtError::NoPlayableFormat)
        );

        let (video, mut video_sidx, audio, audio_sidx) = sample_video_audio();
        video_sidx.references.clear();
        assert_eq!(
            synthesize_from_sidx(&video, &video_sidx, &audio, &audio_sidx, "v.m3u8", "a.m3u8"),
            Err(YtError::NoPlayableFormat)
        );
    }

    #[test]
    fn filter_allows_synthesized_local_uris_and_rejects_other_mica_hls_uris() {
        let (video, video_sidx, audio, audio_sidx) = sample_video_audio();
        let hls = synthesize_from_sidx(
            &video,
            &video_sidx,
            &audio,
            &audio_sidx,
            LOCAL_VIDEO_URI,
            LOCAL_AUDIO_URI,
        )
        .unwrap();

        // sample_video_audio is 1080p: lower caps still keep the one variant there is.
        for h in [720, 360] {
            let f = filter(&hls.master, Cap::new(h)).unwrap();
            assert!(f.text.contains(LOCAL_VIDEO_URI), "cap {h}");
        }
        let filtered = filter(&hls.master, Cap::new(1080)).unwrap();
        assert_eq!(filtered.dropped_keys, 0);
        assert_eq!(filtered.dropped_unsafe, 0);
        assert!(filtered.text.contains(LOCAL_VIDEO_URI));
        assert!(filtered.text.contains(LOCAL_AUDIO_URI));

        let audio_only = filter(
            &hls.master,
            Cap {
                audio_only: true,
                ..Cap::new(1080)
            },
        )
        .unwrap();
        assert!(audio_only.text.contains(LOCAL_AUDIO_URI));
        assert!(!audio_only.text.contains(LOCAL_VIDEO_URI));

        for bad in [
            hls.master
                .replace(LOCAL_VIDEO_URI, "mica-hls://local/evil.m3u8"),
            hls.master
                .replace(LOCAL_AUDIO_URI, "mica-hls://local/evil.m3u8"),
            hls.master
                .replace(LOCAL_VIDEO_URI, "mica-hls://other/video.m3u8"),
            hls.master
                .replace(LOCAL_AUDIO_URI, "mica-hls://local/video.m3u8"),
            hls.master
                .replace(LOCAL_VIDEO_URI, "mica-hls://local/audio.m3u8"),
        ] {
            assert_eq!(
                filter(&bad, Cap::new(1080)).unwrap_err(),
                YtError::NoPlayableFormat,
                "{bad}"
            );
        }

        // Non-audio tags must never accept mica-hls:// URIs.
        let bad_sub = format!(
            "{}\n#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"sub\",NAME=\"en\",URI=\"{LOCAL_AUDIO_URI}\"\n",
            hls.master.trim_end()
        );
        let filtered_sub = filter(
            &bad_sub,
            Cap {
                keep_subtitles: true,
                ..Cap::new(1080)
            },
        )
        .unwrap();
        assert!(!filtered_sub.text.contains("TYPE=SUBTITLES"));
    }
}
