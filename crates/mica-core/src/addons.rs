//! SponsorBlock and DeArrow: request URLs, hostile-response parsing and the skip logic.
//! Everything here is pure; the app does the fetching, and only while the user has the
//! add-on on (`segments_url` and `branding_url` return `None` otherwise).
//!
//! Privacy: only the first 4 hex characters of the SHA-256 of the video id are sent.
//! Read only: nothing is ever submitted or voted.

use sha2::{Digest, Sha256};

const API: &str = "https://sponsor.ajay.app/api";
const MAX_SEGMENTS: usize = 64;
const MAX_TITLE_CHARS: usize = 150;

pub fn valid_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn hash_prefix(id: &str) -> String {
    Sha256::digest(id.as_bytes())
        .iter()
        .take(2)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The SponsorBlock request for `id`, or `None` when the add-on is off.
pub fn segments_url(enabled: bool, id: &str) -> Option<String> {
    (enabled && valid_video_id(id)).then(|| {
        format!(
            "{API}/skipSegments/{}?categories=%5B%22sponsor%22%2C%22selfpromo%22%2C%22interaction%22%2C%22intro%22%2C%22outro%22%2C%22music_offtopic%22%5D&actionType=skip",
            hash_prefix(id)
        )
    })
}

/// The DeArrow request for `id`, or `None` when the add-on is off.
pub fn branding_url(enabled: bool, id: &str) -> Option<String> {
    (enabled && valid_video_id(id)).then(|| format!("{API}/branding/{}", hash_prefix(id)))
}

pub fn dearrow_thumb_url(id: &str, time: f64) -> Option<String> {
    (valid_video_id(id) && time.is_finite() && time >= 0.0).then(|| {
        format!("https://dearrow-thumb.ajay.app/api/v1/getThumbnail?videoID={id}&time={time:.3}")
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Sponsor,
    SelfPromo,
    Interaction,
    Intro,
    Outro,
    OffTopic,
}

impl Category {
    fn parse(s: &str) -> Option<Category> {
        Some(match s {
            "sponsor" => Category::Sponsor,
            "selfpromo" => Category::SelfPromo,
            "interaction" => Category::Interaction,
            "intro" => Category::Intro,
            "outro" => Category::Outro,
            "music_offtopic" => Category::OffTopic,
            _ => return None,
        })
    }

    fn key(self) -> &'static str {
        match self {
            Category::Sponsor => "sponsor",
            Category::SelfPromo => "selfpromo",
            Category::Interaction => "interaction",
            Category::Intro => "intro",
            Category::Outro => "outro",
            Category::OffTopic => "music_offtopic",
        }
    }

    /// The wording of the "Skipped ..." notice.
    pub fn label(self) -> &'static str {
        match self {
            Category::Sponsor => "sponsor",
            Category::SelfPromo => "self promotion",
            Category::Interaction => "interaction reminder",
            Category::Intro => "intro",
            Category::Outro => "outro",
            Category::OffTopic => "music off-topic",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub category: Category,
}

/// The segments for `id` out of a hash-prefix response (which lists every video sharing
/// the prefix). Anything malformed is dropped: wrong video, unknown category, times that
/// are not finite or not `0 <= start < end`, more than 64 segments. Never panics.
pub fn parse_segments(body: &[u8], id: &str) -> Vec<Segment> {
    let Ok(serde_json::Value::Array(videos)) = serde_json::from_slice(body) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for v in videos
        .iter()
        .filter(|v| v.get("videoID").and_then(|x| x.as_str()) == Some(id))
    {
        for s in v
            .get("segments")
            .and_then(|s| s.as_array())
            .into_iter()
            .flatten()
        {
            let times = s.get("segment").and_then(|t| t.as_array());
            let (Some(a), Some(b)) = (
                times.and_then(|t| t.first()).and_then(|x| x.as_f64()),
                times.and_then(|t| t.get(1)).and_then(|x| x.as_f64()),
            ) else {
                continue;
            };
            let Some(category) = s
                .get("category")
                .and_then(|c| c.as_str())
                .and_then(Category::parse)
            else {
                continue;
            };
            if a.is_finite() && b.is_finite() && a >= 0.0 && a < b && out.len() < MAX_SEGMENTS {
                out.push(Segment {
                    start: a,
                    end: b,
                    category,
                });
            }
        }
    }
    out
}

/// `segments` in the response shape, small enough to cache.
pub fn segments_to_json(id: &str, segs: &[Segment]) -> Vec<u8> {
    let list: Vec<_> = segs
        .iter()
        .map(|s| serde_json::json!({"segment": [s.start, s.end], "category": s.category.key()}))
        .collect();
    serde_json::json!([{ "videoID": id, "segments": list }])
        .to_string()
        .into_bytes()
}

/// Drop segments that do not fit the video and clamp ones that run a hair past its end.
pub fn fit_to_duration(segs: &[Segment], duration: f64) -> Vec<Segment> {
    if !duration.is_finite() || duration <= 0.0 {
        return Vec::new();
    }
    segs.iter()
        .filter(|s| s.start < duration && s.end <= duration + 1.0)
        .map(|s| Segment {
            end: s.end.min(duration),
            ..*s
        })
        .collect()
}

/// Decides when to skip. `check` is called with the playhead on every tick.
#[derive(Debug)]
pub struct Skipper {
    segs: Vec<(Segment, bool)>,
    dismissed: Vec<bool>,
    waiting: Option<Waiting>,
    last: Option<Skip>,
    /// Where a retried skip started, so Undo still goes back to the original place.
    retry_from: Option<f64>,
    duration: f64,
}

#[derive(Debug, Clone, Copy)]
struct Waiting {
    from: f64,
    to: f64,
    checks: u8,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Skip {
    pub from: f64,
    pub to: f64,
    pub category: Category,
}

/// Checks (0.5 s apart) to wait for a seek to land before trying again.
const SEEK_PATIENCE: u8 = 6;

impl Skipper {
    /// `skip(category)` says whether the user wants that category skipped.
    pub fn new(segs: &[Segment], duration: f64, skip: impl Fn(Category) -> bool) -> Skipper {
        let segs: Vec<_> = fit_to_duration(segs, duration)
            .into_iter()
            .map(|s| (s, skip(s.category)))
            .collect();
        Skipper {
            dismissed: vec![false; segs.len()],
            segs,
            waiting: None,
            last: None,
            retry_from: None,
            duration,
        }
    }

    pub fn segments(&self) -> impl Iterator<Item = &Segment> {
        self.segs.iter().map(|(s, _)| s)
    }

    fn live(&self, i: usize) -> bool {
        self.segs[i].1 && !self.dismissed[i]
    }

    fn containing(&self, pos: f64) -> impl Iterator<Item = usize> + '_ {
        (0..self.segs.len()).filter(move |&i| {
            let s = &self.segs[i].0;
            self.live(i) && s.start <= pos && pos < s.end
        })
    }

    /// Where to jump when the playhead is at `pos`, if it is inside a segment to skip.
    /// Overlapping and touching segments are crossed in one jump; one that reaches the
    /// last half second jumps to the end of the video.
    pub fn check(&mut self, pos: f64) -> Option<Skip> {
        if !pos.is_finite() {
            return None;
        }
        if let Some(w) = &mut self.waiting {
            let inside = pos >= w.from - 0.05 && pos < w.to;
            if inside && w.checks < SEEK_PATIENCE {
                w.checks += 1;
                return None;
            }
            self.retry_from = inside.then_some(w.from);
            self.waiting = None;
        }
        let first = self.containing(pos).next()?;
        let mut to = self.segs[first].0.end;
        let category = self.segs[first].0.category;
        while let Some(next) = (0..self.segs.len())
            .filter(|&i| {
                let s = &self.segs[i].0;
                self.live(i) && s.start <= to && s.end > to
            })
            .max_by(|&a, &b| self.segs[a].0.end.total_cmp(&self.segs[b].0.end))
        {
            to = self.segs[next].0.end;
        }
        if to >= self.duration - 0.5 {
            to = self.duration;
        }
        let skip = Skip {
            from: self.retry_from.take().unwrap_or(pos),
            to,
            category,
        };
        self.waiting = Some(Waiting {
            from: pos,
            to,
            checks: 0,
        });
        self.last = Some(skip);
        Some(skip)
    }

    /// Take back the last skip: returns where to seek, and the segments it crossed are
    /// not skipped again.
    pub fn undo(&mut self) -> Option<f64> {
        let last = self.last.take()?;
        for i in 0..self.segs.len() {
            let s = &self.segs[i].0;
            if s.end > last.from && s.start < last.to {
                self.dismissed[i] = true;
            }
        }
        self.waiting = None;
        Some(last.from)
    }
}

/// What DeArrow knows about one video. Both parts are optional: the original stays.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Branding {
    pub title: Option<String>,
    pub thumb_time: Option<f64>,
}

fn trusted(e: &serde_json::Value) -> bool {
    e.get("original").and_then(|o| o.as_bool()) != Some(true)
        && (e.get("locked").and_then(|l| l.as_bool()) == Some(true)
            || e.get("votes").and_then(|v| v.as_i64()).unwrap_or(0) >= 0)
}

/// Directional marks and isolates: a title could use them to reorder the text around it.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

fn clean_title(raw: &str) -> Option<String> {
    let t: String = raw
        .trim_start_matches('>')
        .chars()
        .filter(|c| !c.is_control() && !is_bidi_control(*c))
        .take(MAX_TITLE_CHARS)
        .collect();
    let t = t.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

/// The branding for `id` out of a hash-prefix response. Never panics.
pub fn parse_branding(body: &[u8], id: &str) -> Branding {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Branding::default();
    };
    let Some(entry) = v.get(id) else {
        return Branding::default();
    };
    let first = |key: &str| {
        entry
            .get(key)
            .and_then(|a| a.as_array())
            .and_then(|a| a.iter().find(|e| trusted(e)))
    };
    Branding {
        title: first("titles")
            .and_then(|t| t.get("title"))
            .and_then(|t| t.as_str())
            .and_then(clean_title),
        thumb_time: first("thumbnails")
            .and_then(|t| t.get("timestamp"))
            .and_then(|t| t.as_f64())
            .filter(|t| t.is_finite() && (0.0..=1.0e5).contains(t)),
    }
}

/// `b` in the response shape, small enough to cache.
pub fn branding_to_json(id: &str, b: &Branding) -> Vec<u8> {
    let titles: Vec<_> = b
        .title
        .iter()
        .map(|t| serde_json::json!({"title": t, "original": false, "votes": 0}))
        .collect();
    let thumbs: Vec<_> = b
        .thumb_time
        .iter()
        .map(|t| serde_json::json!({"timestamp": t, "original": false, "votes": 0}))
        .collect();
    serde_json::json!({ id: { "titles": titles, "thumbnails": thumbs } })
        .to_string()
        .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_lose_bidi_controls() {
        assert_eq!(
            clean_title("a\u{202E}b\u{2066}c\u{200F}").as_deref(),
            Some("abc")
        );
    }

    const ID: &str = "dQw4w9WgXcQ";

    fn seg(a: f64, b: f64) -> Segment {
        Segment {
            start: a,
            end: b,
            category: Category::Sponsor,
        }
    }

    fn skipper(segs: &[Segment], dur: f64) -> Skipper {
        Skipper::new(segs, dur, |_| true)
    }

    #[test]
    fn only_the_hash_prefix_is_sent() {
        let u = segments_url(true, ID).unwrap();
        assert!(u.contains("/skipSegments/5f6b?"), "{u}");
        assert!(!u.contains(ID));
        let b = branding_url(true, ID).unwrap();
        assert_eq!(b, "https://sponsor.ajay.app/api/branding/5f6b");
    }

    #[test]
    fn nothing_is_requested_while_the_add_on_is_off() {
        assert_eq!(segments_url(false, ID), None);
        assert_eq!(branding_url(false, ID), None);
        assert_eq!(segments_url(true, "../etc"), None);
        assert_eq!(branding_url(true, "short"), None);
    }

    #[test]
    fn off_add_ons_leave_the_host_blocked() {
        use crate::http::{OptIn, Policy};
        let p = Policy::default();
        let u = reqwest::Url::parse(&segments_url(true, ID).unwrap()).unwrap();
        assert!(!p.allows(&u));
        p.set(OptIn::SponsorBlock, true);
        assert!(p.allows(&u));
        let t = reqwest::Url::parse(&dearrow_thumb_url(ID, 3.0).unwrap()).unwrap();
        assert!(
            !p.allows(&t),
            "SponsorBlock alone does not open the thumbnail host"
        );
        p.set(OptIn::DeArrow, true);
        assert!(!p.allows(&t), "titles alone do not open it");
        p.set(OptIn::DeArrowThumbs, true);
        assert!(p.allows(&t));
    }

    #[test]
    fn hostile_segment_responses_are_dropped() {
        for body in [
            &b""[..],
            b"null",
            b"{}",
            b"[1,2,3]",
            b"[{\"videoID\":\"dQw4w9WgXcQ\"}]",
            b"[{\"videoID\":\"dQw4w9WgXcQ\",\"segments\":[{\"segment\":[5,5],\"category\":\"sponsor\"}]}]",
            b"[{\"videoID\":\"dQw4w9WgXcQ\",\"segments\":[{\"segment\":[9,2],\"category\":\"sponsor\"}]}]",
            b"[{\"videoID\":\"dQw4w9WgXcQ\",\"segments\":[{\"segment\":[-1,2],\"category\":\"sponsor\"}]}]",
            b"[{\"videoID\":\"dQw4w9WgXcQ\",\"segments\":[{\"segment\":[1,1e999],\"category\":\"sponsor\"}]}]",
            b"[{\"videoID\":\"dQw4w9WgXcQ\",\"segments\":[{\"segment\":[\"a\",2],\"category\":\"sponsor\"}]}]",
            b"[{\"videoID\":\"dQw4w9WgXcQ\",\"segments\":[{\"segment\":[1,2],\"category\":\"evil\"}]}]",
            b"[{\"videoID\":\"otherVideo1\",\"segments\":[{\"segment\":[1,2],\"category\":\"sponsor\"}]}]",
        ] {
            assert!(parse_segments(body, ID).is_empty(), "{}", String::from_utf8_lossy(body));
        }
    }

    #[test]
    fn good_segments_survive_next_to_bad_ones_and_are_capped() {
        let body =
            br#"[{"videoID":"other000000","segments":[{"segment":[1,2],"category":"intro"}]},
            {"videoID":"dQw4w9WgXcQ","segments":[{"segment":[3,4],"category":"bogus"},
            {"segment":[10.5,20],"category":"selfpromo"}]}]"#;
        assert_eq!(
            parse_segments(body, ID),
            vec![Segment {
                start: 10.5,
                end: 20.0,
                category: Category::SelfPromo
            }]
        );
        let many: Vec<_> = (0..200)
            .map(|i| {
                format!(
                    "{{\"segment\":[{},{}],\"category\":\"sponsor\"}}",
                    i,
                    i as f64 + 0.5
                )
            })
            .collect();
        let body = format!(
            "[{{\"videoID\":\"{ID}\",\"segments\":[{}]}}]",
            many.join(",")
        );
        assert_eq!(parse_segments(body.as_bytes(), ID).len(), MAX_SEGMENTS);
    }

    #[test]
    fn cache_form_round_trips() {
        let segs = vec![seg(1.0, 2.5)];
        assert_eq!(parse_segments(&segments_to_json(ID, &segs), ID), segs);
    }

    #[test]
    fn segments_are_fitted_to_the_duration() {
        let segs = [
            seg(0.0, 5.0),
            seg(90.0, 99.5),
            seg(50.0, 200.0),
            seg(150.0, 160.0),
        ];
        let fit = fit_to_duration(&segs, 100.0);
        assert_eq!(fit.len(), 2);
        assert_eq!(fit[1].end, 99.5);
        assert!(fit_to_duration(&segs, f64::NAN).is_empty());
        assert!(fit_to_duration(&segs, 0.0).is_empty());
        let hair = fit_to_duration(&[seg(90.0, 100.8)], 100.0);
        assert_eq!(hair[0].end, 100.0);
    }

    #[test]
    fn skips_into_a_segment_and_only_for_chosen_categories() {
        let mut s = skipper(&[seg(10.0, 20.0)], 100.0);
        assert_eq!(s.check(9.9), None);
        let k = s.check(10.2).unwrap();
        assert_eq!((k.from, k.to), (10.2, 20.0));
        let mut off = Skipper::new(&[seg(10.0, 20.0)], 100.0, |_| false);
        assert_eq!(off.check(12.0), None);
    }

    #[test]
    fn a_skip_waits_for_the_seek_to_land() {
        let mut s = skipper(&[seg(10.0, 20.0)], 100.0);
        assert!(s.check(10.1).is_some());
        assert_eq!(s.check(10.4), None, "position not updated yet");
        assert_eq!(s.check(20.1), None);
        assert!(s.check(12.0).is_some(), "a later visit skips again");
    }

    #[test]
    fn a_seek_that_never_lands_is_retried() {
        let mut s = skipper(&[seg(10.0, 20.0)], 100.0);
        assert!(s.check(10.1).is_some());
        let tries = (0..SEEK_PATIENCE)
            .filter(|_| s.check(10.2).is_some())
            .count();
        assert_eq!(tries, 0);
        let again = s.check(10.2).unwrap();
        assert_eq!(again.from, 10.1, "Undo still returns to the first place");
    }

    #[test]
    fn overlapping_and_touching_segments_are_crossed_in_one_jump() {
        let mut s = skipper(
            &[
                seg(10.0, 20.0),
                seg(15.0, 30.0),
                seg(30.0, 35.0),
                seg(40.0, 50.0),
            ],
            100.0,
        );
        assert_eq!(s.check(11.0).unwrap().to, 35.0);
        let mut nested = skipper(&[seg(10.0, 40.0), seg(12.0, 20.0)], 100.0);
        assert_eq!(nested.check(13.0).unwrap().to, 40.0);
    }

    #[test]
    fn a_segment_at_the_very_end_jumps_to_the_end() {
        let mut s = skipper(&[seg(90.0, 99.8)], 100.0);
        assert_eq!(s.check(91.0).unwrap().to, 100.0);
        let mut exact = skipper(&[seg(90.0, 100.0)], 100.0);
        assert_eq!(exact.check(95.0).unwrap().to, 100.0);
    }

    #[test]
    fn a_manual_seek_into_a_segment_is_skipped_too() {
        let mut s = skipper(&[seg(10.0, 20.0)], 100.0);
        assert!(s.check(1.0).is_none());
        assert_eq!(s.check(15.0).unwrap().to, 20.0);
    }

    #[test]
    fn undo_goes_back_and_does_not_skip_again() {
        let mut s = skipper(&[seg(10.0, 20.0), seg(15.0, 25.0), seg(60.0, 70.0)], 100.0);
        let k = s.check(10.3).unwrap();
        assert_eq!(k.to, 25.0);
        assert_eq!(s.undo(), Some(10.3));
        assert_eq!(s.undo(), None, "nothing left to undo");
        assert_eq!(s.check(10.4), None);
        assert_eq!(
            s.check(22.0),
            None,
            "the overlapping segment is dismissed too"
        );
        assert!(s.check(61.0).is_some(), "other segments still skip");
    }

    #[test]
    fn bad_positions_and_durations_do_nothing() {
        let mut s = skipper(&[seg(10.0, 20.0)], 100.0);
        assert_eq!(s.check(f64::NAN), None);
        assert_eq!(s.check(f64::INFINITY), None);
        assert_eq!(s.check(-3.0), None);
        let mut live = skipper(&[seg(10.0, 20.0)], f64::INFINITY);
        assert_eq!(live.check(12.0), None);
    }

    #[test]
    fn branding_picks_the_trusted_replacement() {
        let body = br#"{"dQw4w9WgXcQ":{"titles":[
            {"title":"Bad","original":false,"votes":-2,"locked":false},
            {"title":">Better title","original":false,"votes":1,"locked":false}],
          "thumbnails":[{"timestamp":12.5,"original":false,"votes":0,"locked":false}]},
          "other000000":{"titles":[{"title":"Not mine","original":false,"votes":9}],"thumbnails":[]}}"#;
        let b = parse_branding(body, ID);
        assert_eq!(b.title.as_deref(), Some("Better title"));
        assert_eq!(b.thumb_time, Some(12.5));
        assert_eq!(parse_branding(&branding_to_json(ID, &b), ID), b);
    }

    #[test]
    fn hostile_branding_falls_back_to_nothing() {
        let long = "x".repeat(5000);
        let body = format!(
            "{{\"{ID}\":{{\"titles\":[{{\"title\":\"{long}\",\"original\":false,\"votes\":1}}],\"thumbnails\":[{{\"timestamp\":-4}}]}}}}"
        );
        let b = parse_branding(body.as_bytes(), ID);
        assert_eq!(b.title.unwrap().chars().count(), MAX_TITLE_CHARS);
        assert_eq!(b.thumb_time, None);
        for body in [&b""[..], b"[]", b"null", b"{\"dQw4w9WgXcQ\":5}", b"{\"dQw4w9WgXcQ\":{\"titles\":[{\"title\":\"\\u0007\\n\",\"votes\":3},{\"original\":true,\"title\":\"o\"}],\"thumbnails\":[{\"timestamp\":1e999}]}}"] {
            assert_eq!(parse_branding(body, ID), Branding::default());
        }
    }
}
