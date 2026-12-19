//! YouTube's caption files (`fmt=json3`) turned into calm, timed lines. The file is
//! untrusted: sizes are capped, text is cleaned, odd entries are skipped and a file with no
//! usable line is an error.
//!
//! Automatic captions roll: one event holds a whole growing line with a time for every
//! word. Those are cut into lines of at most [`LINE_CHARS`] characters that start with
//! their first word, stay up until the line after next begins (so two lines show) and go
//! after a pause in speech. Manual captions keep their own times.

use crate::YtError;
use serde::Deserialize;

/// Cap on events read from one file.
const MAX_EVENTS: usize = 50_000;
/// Cap on one cue's text, in characters.
const MAX_TEXT: usize = 400;
/// Longest automatic line before a new one starts.
pub const LINE_CHARS: usize = 42;
/// Longest line in Japanese or Chinese (each character is about twice as wide).
pub const LINE_CHARS_CJK: usize = 22;
/// How long an automatic line stays after its last word.
const HOLD_MS: u32 = 3_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cue {
    pub start_ms: u32,
    pub end_ms: u32,
    pub text: String,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct File {
    events: Vec<Event>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Event {
    t_start_ms: Option<u64>,
    d_duration_ms: Option<u64>,
    a_append: Option<u8>,
    segs: Vec<Seg>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Seg {
    utf8: String,
    t_offset_ms: Option<u64>,
}

/// Drops `<i>`-style tags and control characters; keeps line breaks.
fn clean(s: &str) -> String {
    let mut in_tag = false;
    let s: String = s
        .chars()
        .filter(|c| match c {
            '<' => {
                in_tag = true;
                false
            }
            '>' if in_tag => {
                in_tag = false;
                false
            }
            _ => !in_tag && (!c.is_control() || *c == '\n'),
        })
        .collect();
    s.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn ms(v: u64) -> Option<u32> {
    // Longer than 24 hours is nonsense for a caption time.
    u32::try_from(v).ok().filter(|v| *v < 86_400_000)
}

/// The longest a line may be, by what is in it.
fn limit(text: &str) -> usize {
    if text.chars().any(is_cjk) {
        LINE_CHARS_CJK
    } else {
        LINE_CHARS
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{ff66}'..='\u{ff9f}')
}

/// No space between two Japanese or Chinese characters (automatic captions put one between
/// every word they cut out).
fn join_cjk(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    c.iter()
        .enumerate()
        .filter(|(i, ch)| {
            !(**ch == ' ' && *i > 0 && c.get(i + 1).is_some_and(|n| is_cjk(*n)) && is_cjk(c[i - 1]))
        })
        .map(|(_, ch)| *ch)
        .collect()
}

/// Parse a json3 file. `auto` is true for YouTube's speech-recognition tracks.
pub fn parse_json3(body: &[u8], auto: bool) -> Result<Vec<Cue>, YtError> {
    let file: File = serde_json::from_slice(body).map_err(|_| YtError::Parse("captions".into()))?;
    let mut cues: Vec<Cue> = Vec::new();
    // Automatic lines before their end times are known: (start, last word, text).
    let mut lines: Vec<(u32, u32, String)> = Vec::new();
    for e in file.events.iter().take(MAX_EVENTS) {
        let Some(start) = e.t_start_ms.and_then(ms) else {
            continue;
        };
        if e.a_append == Some(1) || e.segs.is_empty() {
            continue;
        }
        if auto {
            let mut cur = String::new();
            let (mut first, mut last) = (start, start);
            for s in &e.segs {
                let w = clean(&s.utf8).replace('\n', " ");
                if w.is_empty() {
                    continue;
                }
                let at = start.saturating_add(s.t_offset_ms.and_then(ms).unwrap_or(0));
                if !cur.is_empty()
                    && cur.chars().count() + 1 + w.chars().count() > limit(&format!("{cur}{w}"))
                {
                    lines.push((first, last, std::mem::take(&mut cur)));
                }
                if cur.is_empty() {
                    first = at;
                } else {
                    cur.push(' ');
                }
                cur.push_str(&w);
                last = at;
            }
            if !cur.is_empty() {
                lines.push((first, last, cur));
            }
        } else {
            let text = clean(&e.segs.iter().map(|s| s.utf8.as_str()).collect::<String>());
            if text.is_empty() {
                continue;
            }
            let dur = e.d_duration_ms.and_then(ms).unwrap_or(2_000).max(300);
            cues.push(Cue {
                start_ms: start,
                end_ms: start.saturating_add(dur),
                text: text.chars().take(MAX_TEXT).collect(),
            });
        }
    }
    if auto {
        lines.sort_by_key(|l| l.0);
        // The same line can come twice when a window repeats it.
        lines.dedup_by(|b, a| a.2 == b.2 && b.0 < a.1.saturating_add(HOLD_MS));
        for l in &mut lines {
            l.2 = join_cjk(&l.2);
        }
        for i in 0..lines.len() {
            let (start, last, text) = &lines[i];
            let held = last.saturating_add(HOLD_MS);
            let end = lines.get(i + 2).map_or(held, |n| n.0.min(held));
            cues.push(Cue {
                start_ms: *start,
                end_ms: end.max(start.saturating_add(500)),
                text: text.chars().take(MAX_TEXT).collect(),
            });
        }
    }
    cues.sort_by_key(|c| c.start_ms);
    if cues.is_empty() {
        return Err(YtError::Parse("captions: no lines".into()));
    }
    Ok(cues)
}

/// One spoken word (or short run) with its times.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub start_ms: u32,
    pub end_ms: u32,
    pub text: String,
}

/// Lines of at most [`LINE_CHARS`] characters from one phrase of timed words (text kept as
/// given: words carry their own spaces). A line shows from its first word, stays until the
/// line after next begins (two lines at most) and goes [`HOLD_MS`] after its last word.
pub fn lines_from_words(words: &[Word]) -> Vec<Cue> {
    let mut lines: Vec<(u32, u32, String)> = Vec::new();
    let mut cur = String::new();
    let (mut first, mut last) = (0, 0);
    for w in words {
        let piece = clean(&w.text).replace('\n', " ");
        if piece.is_empty() {
            continue;
        }
        let space = w.text.starts_with(char::is_whitespace);
        let joined = cur.chars().count() + usize::from(space) + piece.chars().count();
        if !cur.is_empty() && joined > limit(&format!("{cur}{piece}")) {
            // Japanese has no spaces: break after the last comma or full stop if there is one.
            let at = cur
                .char_indices()
                .filter(|(_, c)| matches!(c, '、' | '。' | '，' | '？' | '！'))
                .map(|(i, c)| i + c.len_utf8())
                .next_back()
                .filter(|i| *i < cur.len() && cur[..*i].chars().count() * 3 >= cur.chars().count());
            match at {
                Some(i) => {
                    let tail = cur.split_off(i);
                    lines.push((first, last, std::mem::replace(&mut cur, tail)));
                    first = w.start_ms;
                }
                None => lines.push((first, last, std::mem::take(&mut cur))),
            }
        }
        if cur.is_empty() {
            first = w.start_ms;
        } else if space {
            cur.push(' ');
        }
        cur.push_str(&piece);
        last = w.end_ms.max(w.start_ms);
    }
    if !cur.is_empty() {
        lines.push((first, last, cur));
    }
    for l in &mut lines {
        l.2 = join_cjk(&l.2);
    }
    (0..lines.len())
        .map(|i| {
            let (start, last, text) = &lines[i];
            let held = last.saturating_add(HOLD_MS);
            let end = lines.get(i + 2).map_or(held, |n| n.0.min(held));
            Cue {
                start_ms: *start,
                end_ms: end.max(start.saturating_add(500)),
                text: text.chars().take(MAX_TEXT).collect(),
            }
        })
        .collect()
}

/// What shows at `t_ms`: the lines of the cues that are on, the last two lines at most.
pub fn text_at(cues: &[Cue], t_ms: u32) -> String {
    let upto = cues.partition_point(|c| c.start_ms <= t_ms);
    let mut lines: Vec<&str> = Vec::new();
    for c in cues[..upto].iter().rev().take(16) {
        if c.end_ms > t_ms {
            // Collected newest first, each cue's own lines kept in order.
            lines.extend(c.text.lines().rev());
            if lines.len() >= 2 {
                break;
            }
        }
    }
    lines.truncate(2);
    lines.reverse();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auto_file(words: &[(u64, &str)], start: u64) -> String {
        let segs: Vec<String> = words
            .iter()
            .map(|(o, w)| format!(r#"{{"utf8":"{w}","tOffsetMs":{o}}}"#))
            .collect();
        format!(
            r#"{{"events":[{{"tStartMs":0,"dDurationMs":9999}},{{"tStartMs":{start},"dDurationMs":8000,"segs":[{}]}}]}}"#,
            segs.join(",")
        )
    }

    #[test]
    fn manual_cues_keep_their_times_and_two_lines() {
        let f = br#"{"events":[
          {"tStartMs":1000,"dDurationMs":2000,"segs":[{"utf8":"Hello\nthere"}]},
          {"tStartMs":4000,"dDurationMs":1000,"segs":[{"utf8":"  <i>Bye</i> \u0007 now "}]}]}"#;
        let c = parse_json3(f, false).unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(text_at(&c, 999), "");
        assert_eq!(text_at(&c, 1000), "Hello\nthere");
        assert_eq!(text_at(&c, 3000), "");
        assert_eq!(text_at(&c, 4500), "Bye now");
    }

    #[test]
    fn a_long_rolling_line_becomes_short_lines_that_follow_the_words() {
        let words = [
            (0, "the"),
            (300, " quick"),
            (600, " brown"),
            (900, " fox"),
            (1200, " jumps"),
            (1500, " over"),
            (1800, " the"),
            (2100, " lazy"),
            (2400, " dog"),
            (2700, " again"),
        ];
        let c = parse_json3(auto_file(&words, 10_000).as_bytes(), true).unwrap();
        assert!(c.len() >= 2);
        assert!(c.iter().all(|c| c.text.chars().count() <= LINE_CHARS));
        assert_eq!(c[0].start_ms, 10_000);
        assert!(c[1].start_ms > c[0].start_ms);
        // Both lines on screen together, newest below.
        let both = text_at(&c, c[1].start_ms + 100);
        assert_eq!(both.lines().count(), 2);
        assert!(both.starts_with(&c[0].text));
        // After a pause the lines go.
        assert_eq!(text_at(&c, 10_000 + 2700 + HOLD_MS + 1), "");
    }

    #[test]
    fn never_more_than_two_lines_even_when_cues_overlap() {
        let c = vec![
            Cue {
                start_ms: 0,
                end_ms: 9000,
                text: "a\nb".into(),
            },
            Cue {
                start_ms: 100,
                end_ms: 9000,
                text: "c\nd".into(),
            },
        ];
        assert_eq!(text_at(&c, 200), "c\nd");
    }

    #[test]
    fn spoken_words_become_lines_that_keep_their_spaces() {
        let w = |a: u32, t: &str| Word {
            start_ms: a,
            end_ms: a + 200,
            text: t.into(),
        };
        let words = [
            w(0, "Hello"),
            w(300, " and"),
            w(600, " welcome."),
            w(900, " Today"),
            w(1200, " we"),
            w(1500, " are"),
            w(1800, " going"),
            w(2100, " to"),
            w(2400, " talk"),
        ];
        let c = lines_from_words(&words);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].text, "Hello and welcome. Today we are going to");
        assert_eq!(c[1].text, "talk");
        assert_eq!(c[0].start_ms, 0);
        assert_eq!(c[1].start_ms, 2400);
        assert!(c.iter().all(|c| c.text.chars().count() <= LINE_CHARS));
        assert!(lines_from_words(&[]).is_empty());
    }

    #[test]
    fn japanese_words_lose_the_spaces_between_them_and_english_keeps_them() {
        assert_eq!(join_cjk("なれ たら 口 から 出 て"), "なれたら口から出て");
        assert_eq!(join_cjk("私 は Mac を 使う"), "私は Mac を使う");
        assert_eq!(join_cjk("two words"), "two words");
    }

    #[test]
    fn japanese_lines_are_shorter() {
        let w = |a: u32, t: &str| Word {
            start_ms: a,
            end_ms: a + 200,
            text: t.into(),
        };
        let words: Vec<Word> = (0..12).map(|i| w(i * 300, "こんにちは")).collect();
        let c = lines_from_words(&words);
        assert!(c.len() >= 3);
        assert!(c.iter().all(|c| c.text.chars().count() <= LINE_CHARS_CJK));
    }

    #[test]
    fn a_japanese_line_breaks_after_a_comma_when_it_can() {
        let w = |a: u32, t: &str| Word {
            start_ms: a,
            end_ms: a + 200,
            text: t.into(),
        };
        let words = [
            w(0, "今日はどうぞ"),
            w(300, "よろしく、"),
            w(600, "お願いいたします"),
            w(900, "僕は大学卒業後"),
        ];
        let c = lines_from_words(&words);
        assert_eq!(c[0].text, "今日はどうぞよろしく、");
        assert!(c[1].text.starts_with("お願い"));
    }

    #[test]
    fn rubbish_is_an_error() {
        assert!(parse_json3(b"not json", false).is_err());
        assert!(parse_json3(br#"{"events":[]}"#, true).is_err());
        assert!(
            parse_json3(
                br#"{"events":[{"tStartMs":1,"segs":[{"utf8":" "}]}]}"#,
                false
            )
            .is_err()
        );
        assert!(
            parse_json3(
                br#"{"events":[{"tStartMs":99999999999,"segs":[{"utf8":"x"}]}]}"#,
                false
            )
            .is_err()
        );
    }
}
