//! Which channels the person keeps coming back to, from the local watch history only.
//! Nothing here reads or sends anything else; too little history means no answer.

use std::collections::HashMap;

/// Fewer history entries than this in the window and Home makes no personal rows.
pub const MIN_ENTRIES: usize = 8;
/// A channel needs this many watches in the window to count.
pub const MIN_WATCHES: usize = 3;
const WINDOW_MS: i64 = 28 * 86_400_000;
const DAY_MS: f64 = 86_400_000.0;
const HALF_LIFE_DAYS: f64 = 14.0;
const DECAY_FLOOR: f64 = 0.02;
/// A channel counts with this many watches in the last 60 days...
const RECENT_WATCHES: usize = 3;
const RECENT_DAYS: i64 = 60;
/// ...or with this much decayed weight (two watches this week).
const MIN_SCORE: f64 = 2.0;

fn decay_weight(watched_at: i64, now_ms: i64) -> f64 {
    let age_days = (now_ms.saturating_sub(watched_at).max(0) as f64) / DAY_MS;
    0.5_f64.powf(age_days / HALF_LIFE_DAYS).max(DECAY_FLOOR)
}

/// Auto-generated music channels ("Artist - Topic") are not channels someone follows.
fn is_topic_channel(name: &str) -> bool {
    name.to_lowercase().ends_with(" - topic")
}

/// The most-watched channels of the last four weeks, most watched first (ties: the one
/// watched most recently). `history` is (channel name, watched at ms).
pub fn top_channels(history: &[(String, i64)], now_ms: i64, max: usize) -> Vec<String> {
    let recent: Vec<&(String, i64)> = history
        .iter()
        .filter(|(c, t)| {
            !c.trim().is_empty()
                && !is_topic_channel(c.trim())
                && now_ms.saturating_sub(*t) <= WINDOW_MS
        })
        .collect();
    if recent.len() < MIN_ENTRIES {
        return Vec::new();
    }
    let mut by: HashMap<String, (usize, i64)> = HashMap::new();
    for (c, t) in recent {
        let e = by.entry(c.to_lowercase()).or_insert((0, 0));
        e.0 += 1;
        e.1 = e.1.max(*t);
    }
    let mut v: Vec<(String, (usize, i64))> = by
        .into_iter()
        .filter(|(_, (n, _))| *n >= MIN_WATCHES)
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v.into_iter().take(max).map(|(c, _)| c).collect()
}

/// The most-watched channels across all history using exponential time decay
/// (14-day half-life with a 0.02 floor, so a channel watched a lot years ago stays below
/// one watched this week). A channel needs 3 watches in the last 60 days or enough decayed weight. `history` is (channel name, watched at ms).
pub fn top_channels_decayed(history: &[(String, i64)], now_ms: i64, max: usize) -> Vec<String> {
    if max == 0 {
        return Vec::new();
    }
    let valid: Vec<(&str, i64)> = history
        .iter()
        .filter_map(|(c, t)| {
            let trimmed = c.trim();
            (!trimmed.is_empty() && !is_topic_channel(trimmed)).then_some((trimmed, *t))
        })
        .collect();
    if valid.len() < MIN_ENTRIES {
        return Vec::new();
    }
    let mut by: HashMap<String, (usize, f64, i64)> = HashMap::new();
    for (c, t) in valid {
        let e = by.entry(c.to_lowercase()).or_insert((0, 0.0, i64::MIN));
        e.0 += usize::from(now_ms.saturating_sub(t) <= RECENT_DAYS * 86_400_000);
        e.1 += decay_weight(t, now_ms);
        e.2 = e.2.max(t);
    }
    let mut v: Vec<(String, usize, f64, i64)> = by
        .into_iter()
        .filter_map(|(name, (count, score, last))| {
            (count >= RECENT_WATCHES || score >= MIN_SCORE).then_some((name, count, score, last))
        })
        .collect();
    v.sort_by(|a, b| {
        b.2.total_cmp(&a.2)
            .then_with(|| b.3.cmp(&a.3))
            .then_with(|| a.0.cmp(&b.0))
    });
    v.into_iter().take(max).map(|(c, _, _, _)| c).collect()
}

/// One watched video as the personal rows see it.
#[derive(Debug, Clone)]
pub struct Watch {
    /// The video's id (the seed for "more like this").
    pub id: String,
    pub title: String,
    pub channel: String,
    pub channel_id: Option<String>,
    pub at: i64,
    pub short: bool,
}

/// What a personal row is filled from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickKind {
    /// The channel's own videos (id).
    Channel(String),
    /// A YouTube search for this text.
    Subject(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    /// Stable id for the stored page and the row: `c:<channel id>` or `s:<subject>`.
    pub key: String,
    pub title: String,
    pub kind: PickKind,
    /// For a subject: the newest watched videos about it, whose related videos fill the row
    /// (a plain search for the word brings whatever is popular, not what this person likes).
    pub seeds: Vec<String>,
}

/// What a person watches, for ranking any list of videos: channel names and title words,
/// each weighted by how recently and how often they come up.
#[derive(Debug, Clone, Default)]
pub struct Taste {
    channels: std::collections::HashMap<String, f64>,
    words: std::collections::HashMap<String, f64>,
}

impl Taste {
    pub fn from_history(h: &[Watch], now_ms: i64) -> Taste {
        let mut t = Taste::default();
        for w in h {
            let wt = profile_weight(w.at, now_ms);
            *t.channels.entry(w.channel.to_lowercase()).or_default() += wt;
            for word in title_words(&w.title, &w.channel).into_iter().flatten() {
                *t.words.entry(word).or_default() += wt;
            }
        }
        t
    }

    pub fn is_empty(&self) -> bool {
        self.channels.is_empty()
    }

    /// How well a video fits: a watched channel counts most, shared title words add a
    /// little each (capped so one word can't carry a video).
    pub fn score(&self, title: &str, channel: &str) -> f64 {
        let ch = self
            .channels
            .get(&channel.to_lowercase())
            .copied()
            .unwrap_or(0.0);
        let words: f64 = title_words(title, channel)
            .into_iter()
            .flatten()
            .map(|w| self.words.get(&w).copied().unwrap_or(0.0).min(3.0))
            .sum();
        ch * 4.0 + words
    }

    /// Whether this channel is one the person has watched.
    pub fn knows_channel(&self, channel: &str) -> bool {
        !channel.trim().is_empty() && self.channels.contains_key(&channel.to_lowercase())
    }

    /// A clear fit: a watched channel, or at least two words shared with what is watched
    /// (one word like "minecraft" lets in every kind of video about it).
    pub fn fits(&self, title: &str, channel: &str) -> bool {
        if self.channels.contains_key(&channel.to_lowercase()) && !channel.trim().is_empty() {
            return true;
        }
        let mut shared: Vec<String> = title_words(title, channel)
            .into_iter()
            .flatten()
            .filter(|w| self.words.get(w).is_some_and(|x| *x >= 0.5))
            .collect();
        shared.sort();
        shared.dedup();
        shared.len() >= 2
    }
}

/// The newest watched videos whose titles carry every word of `subject`.
fn seeds_for(h: &[Watch], subject: &str, max: usize) -> Vec<String> {
    let want: Vec<String> = subject
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let mut hits: Vec<&Watch> = h
        .iter()
        .filter(|w| !w.short && !w.id.is_empty())
        .filter(|w| {
            let words: Vec<String> = title_words(&w.title, &w.channel)
                .into_iter()
                .flatten()
                .collect();
            want.iter().all(|x| words.contains(x))
        })
        .collect();
    hits.sort_by_key(|w| std::cmp::Reverse(w.at));
    hits.dedup_by(|a, b| a.id == b.id);
    hits.into_iter().take(max).map(|w| w.id.clone()).collect()
}

/// A Shorts source: a search and, for channels, the name the results must carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortsSource {
    pub key: String,
    pub query: String,
    pub channel: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HomePlan {
    pub rows: Vec<Pick>,
    pub shorts: Vec<ShortsSource>,
}

const HALF_LIFE_PROFILE_DAYS: f64 = 45.0;
const PROFILE_FLOOR: f64 = 0.05;
/// Channels offered per refresh turn, and subjects.
pub const CHANNEL_ROWS: usize = 2;
pub const SUBJECT_ROWS: usize = 3;

const STOP: &str = "a about above after again all also am an and any are as at be because been before being below between both but by \
can could did do does doing done down during each few for from further had has have having he her here hers him his how i if in into is it its \
just me more most my no nor not now of off on once only or other our out over own same she should so some such than that the their them then there \
these they this those through to too under until up very was we were what when where which while who whom why will with would you your youre \
official video videos full episode episodes part ep trailer audio lyrics lyric version music remix feat featuring ft hd uhd 4k 8k 1080p 60fps \
live stream streamed shorts short short clip clips channel subscribe watch watching review reviews tutorial guide best top new newest latest \
first last next vs versus world record time times like get got getting make made making going back need needs know want never ever every still \
really actually thing things people way ways day days year years one two three four five six seven eight nine ten million thousand first second \
over under why how what today tonight tomorrow yesterday week weekly daily story stories show shows season seasons update updates news \
reacting reaction reacts react explained explain explaining ultimate complete everything anything something nothing everyone using used use \
real true truth honest honestly insane crazy amazing incredible biggest greatest better worse good bad great little big small long short high low \
without within while another around against between among might must shall many much even ever almost enough maybe though think thought find found \
look looks looking come comes came take takes took give gives gave keep keeps kept tell tells told call called says said say let lets put puts";

const SHORT_OK: [&str; 4] = ["ai", "pc", "vr", "ev"];

fn is_stop(w: &str) -> bool {
    STOP.split_whitespace().any(|s| s == w)
}

/// Meaningful lowercase words of a title in order; `None` marks a dropped word, so two
/// words never pair across a gap.
fn title_words(title: &str, channel: &str) -> Vec<Option<String>> {
    let own: Vec<String> = channel
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .map(str::to_owned)
        .collect();
    title
        .to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .map(|w| {
            let w = w.trim_matches('\'');
            let w = w.strip_suffix("'s").unwrap_or(w);
            let ok = (w.chars().count() >= 3 || SHORT_OK.contains(&w))
                && w.chars().all(char::is_alphabetic)
                && !is_stop(w)
                && !own.iter().any(|o| o == w);
            ok.then(|| w.to_owned())
        })
        .collect()
}

fn profile_weight(at: i64, now_ms: i64) -> f64 {
    let age_days = (now_ms.saturating_sub(at).max(0) as f64) / DAY_MS;
    0.5_f64
        .powf(age_days / HALF_LIFE_PROFILE_DAYS)
        .max(PROFILE_FLOOR)
}

/// True when most of what is watched is music: then "- Topic" channels count and music
/// words may make rows.
pub fn music_heavy(h: &[Watch]) -> bool {
    let music = h
        .iter()
        .filter(|w| {
            let t = w.title.to_lowercase();
            is_topic_channel(w.channel.trim())
                || t.contains("official video")
                || t.contains("official audio")
                || t.contains("lyrics")
                || t.contains("(audio)")
        })
        .count();
    h.len() >= MIN_ENTRIES && music * 2 > h.len()
}

/// Channels watched most (decayed), best first: (id, name). Needs three watches in all.
pub fn favourite_channels(h: &[Watch], now_ms: i64, shorts_only: bool) -> Vec<(String, String)> {
    let music = music_heavy(h);
    let mut by: HashMap<String, (String, usize, f64)> = HashMap::new();
    // Replays of one video say little: a channel counts different videos.
    let mut seen: std::collections::HashSet<(&str, &str)> = std::collections::HashSet::new();
    for w in h {
        let (Some(id), name) = (&w.channel_id, w.channel.trim()) else {
            continue;
        };
        if name.is_empty() || (is_topic_channel(name) && !music) || (shorts_only && !w.short) {
            continue;
        }
        let e = by.entry(id.clone()).or_insert((name.to_owned(), 0, 0.0));
        if seen.insert((id.as_str(), w.id.as_str())) || w.id.is_empty() {
            e.1 += 1;
        }
        e.2 += profile_weight(w.at, now_ms);
    }
    let mut v: Vec<(String, (String, usize, f64))> =
        by.into_iter().filter(|(_, e)| e.1 >= MIN_WATCHES).collect();
    v.sort_by(|a, b| b.1.2.total_cmp(&a.1.2).then_with(|| a.0.cmp(&b.0)));
    v.into_iter().map(|(id, e)| (id, e.0)).collect()
}

/// Subjects the person watches, best first: frequent meaningful words or two-word phrases in
/// the titles, from at least two channels, each entry counting for one subject at most
/// (after one subject takes a video, other words in it count much less).
pub fn subjects(h: &[Watch], now_ms: i64, max: usize) -> Vec<String> {
    if h.len() < MIN_ENTRIES || max == 0 {
        return Vec::new();
    }
    let music = music_heavy(h);
    let docs: Vec<(Vec<String>, f64, &str)> = h
        .iter()
        .filter(|w| music || !is_topic_channel(w.channel.trim()))
        .map(|w| {
            let words = title_words(&w.title, &w.channel);
            let mut grams: Vec<String> = words.iter().flatten().cloned().collect();
            grams.extend(words.windows(2).filter_map(|p| match p {
                [Some(a), Some(b)] if a != b => Some(format!("{a} {b}")),
                _ => None,
            }));
            grams.sort();
            grams.dedup();
            let weight = profile_weight(w.at, now_ms) * if w.short { 0.6 } else { 1.0 };
            (grams, weight, w.channel.trim())
        })
        .collect();
    let mut cover = vec![1.0_f64; docs.len()];
    let need = (docs.len() as f64 * 0.015).max(3.0) as usize;
    let mut out: Vec<String> = Vec::new();
    while out.len() < max {
        let mut by: HashMap<&str, (usize, f64, std::collections::HashSet<&str>)> = HashMap::new();
        for (i, (grams, w, ch)) in docs.iter().enumerate() {
            for g in grams {
                let e = by.entry(g).or_default();
                e.0 += 1;
                e.1 += w * cover[i];
                e.2.insert(ch);
            }
        }
        let best = by
            .into_iter()
            .filter(|(g, (n, _, chs))| {
                *n >= need
                    && chs.len() >= 2
                    && !out.iter().any(|o| o.contains(g) || g.contains(o.as_str()))
            })
            .map(|(g, (_, score, _))| {
                let bonus = if g.contains(' ') { 1.3 } else { 1.0 };
                (g, score * bonus)
            })
            .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(a.0)));
        let Some((g, _)) = best else { break };
        let g = g.to_owned();
        for (i, (grams, _, _)) in docs.iter().enumerate() {
            if grams.contains(&g) {
                cover[i] *= 0.25;
            }
        }
        out.push(g);
    }
    out.iter().map(|g| label(g)).collect()
}

/// "minecraft speedrun" -> "Minecraft speedrun"; short acronyms in capitals.
fn label(g: &str) -> String {
    let g = g
        .split(' ')
        .map(|w| {
            if SHORT_OK.contains(&w) && w.len() == 2 {
                w.to_uppercase()
            } else {
                w.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let mut c = g.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// `n` items of `list` starting at `from * n`, wrapping, without repeats.
fn window<T: Clone>(list: &[T], from: usize, n: usize) -> Vec<T> {
    let k = n.min(list.len());
    (0..k)
        .map(|i| list[(from * n + i) % list.len()].clone())
        .collect()
}

/// YouTube's own topic chips that say something about the person (not "All", "Live"...).
fn usable_chip(c: &str) -> bool {
    let l = c.trim().to_lowercase();
    let generic = [
        "all",
        "new to you",
        "watched",
        "live",
        "mixes",
        "recently uploaded",
        "podcasts",
        "gaming",
        "music",
        "news",
        "sports",
        "trending",
        "shorts",
        "unwatched",
    ];
    (3..=24).contains(&l.chars().count()) && !generic.contains(&l.as_str())
}

/// The personal rows for this turn (each Refresh moves `turn` on) and the sources for the
/// Shorts shelf. Nothing for too little history.
pub fn plan(h: &[Watch], chips: &[String], now_ms: i64, turn: usize) -> HomePlan {
    if h.len() < MIN_ENTRIES {
        return HomePlan::default();
    }
    let chans = favourite_channels(h, now_ms, false);
    let mut subs = subjects(h, now_ms, SUBJECT_ROWS * 2);
    if subs.len() < SUBJECT_ROWS {
        for c in chips.iter().filter(|c| usable_chip(c)) {
            if subs.len() >= SUBJECT_ROWS {
                break;
            }
            if !subs.iter().any(|s| s.eq_ignore_ascii_case(c.trim())) {
                subs.push(c.trim().to_owned());
            }
        }
    }
    let ch: Vec<Pick> = window(
        &chans[..chans.len().min(CHANNEL_ROWS * 2)],
        turn,
        CHANNEL_ROWS,
    )
    .into_iter()
    .map(|(id, name)| Pick {
        key: format!("c:{id}"),
        title: format!("More from {name}"),
        kind: PickKind::Channel(id),
        seeds: Vec::new(),
    })
    .collect();
    let su: Vec<Pick> = window(&subs, turn, SUBJECT_ROWS)
        .into_iter()
        .map(|s| Pick {
            key: format!("s:{}", s.to_lowercase()),
            title: s.clone(),
            seeds: seeds_for(h, &s, 3),
            kind: PickKind::Subject(s),
        })
        .collect();
    // Channel, subject, subject, channel, subject: the first two rows differ in kind.
    let mut rows = Vec::new();
    let (mut ci, mut si) = (ch.into_iter(), su.into_iter());
    for take_channel in [true, false, false, true, false] {
        let p = if take_channel { ci.next() } else { si.next() };
        rows.extend(p);
    }
    rows.extend(ci);
    rows.extend(si);
    let mut shorts: Vec<ShortsSource> = favourite_channels(h, now_ms, true)
        .into_iter()
        .chain(chans.iter().cloned())
        .fold(Vec::new(), |mut acc: Vec<(String, String)>, c| {
            if !acc.iter().any(|a| a.0 == c.0) {
                acc.push(c);
            }
            acc
        })
        .into_iter()
        .take(2)
        .map(|(id, name)| ShortsSource {
            key: format!("sc:{id}"),
            query: format!("{name} #shorts"),
            channel: Some(name),
        })
        .collect();
    shorts.extend(subjects(h, now_ms, 2).into_iter().map(|s| ShortsSource {
        key: format!("ss:{}", s.to_lowercase()),
        query: format!("{s} #shorts"),
        channel: None,
    }));
    HomePlan { rows, shorts }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;
    const DAY: i64 = 86_400_000;

    fn h(c: &str, days_ago: i64) -> (String, i64) {
        (c.to_owned(), NOW - days_ago * DAY)
    }

    #[test]
    fn too_little_history_gives_nothing() {
        let few = vec![h("A", 1), h("A", 2), h("A", 3)];
        assert!(top_channels(&few, NOW, 3).is_empty());
    }

    #[test]
    fn most_watched_recent_channels_first_and_old_ones_ignored() {
        let mut v = vec![
            h("Bee", 1),
            h("bee", 2),
            h("BEE", 3),
            h("Cee", 1),
            h("Cee", 2),
        ];
        v.extend((0..4).map(|i| h("Ay", i + 1)));
        v.extend((0..6).map(|_| h("Old", 40)));
        v.push(h("Cee", 4));
        let top = top_channels(&v, NOW, 3);
        assert_eq!(top, ["ay", "bee", "cee"]);
        assert_eq!(top_channels(&v, NOW, 1), ["ay"]);
    }

    #[test]
    fn decayed_prefers_recent_and_needs_recent_watches() {
        // Three watches in the last 60 days count; two a month ago do not.
        let mut v: Vec<(String, i64)> = (0..3).map(|i| h("Steady", 30 + i)).collect();
        v.extend((0..2).map(|i| h("Twice", 30 + i)));
        v.extend((0..6).map(|i| h(&format!("Filler{i}"), 100 + i)));
        assert_eq!(top_channels_decayed(&v, NOW, 5), ["steady"]);

        // A channel watched a lot years ago stays below one watched this week.
        let mut mix: Vec<(String, i64)> = (0..100).map(|_| h("Ancient", 1500)).collect();
        mix.extend((0..3).map(|i| h("ThisWeek", i)));
        assert_eq!(top_channels_decayed(&mix, NOW, 2), ["thisweek", "ancient"]);
        mix.truncate(20);
        mix.extend((0..3).map(|i| h("ThisWeek", i)));
        assert_eq!(top_channels_decayed(&mix, NOW, 2), ["thisweek"]);
    }

    #[test]
    fn topic_channels_are_not_followed_channels() {
        let mut v: Vec<(String, i64)> = (0..5).map(|i| h("Some Band - Topic", i)).collect();
        v.extend((0..8).map(|i| h("Real Channel", i)));
        assert_eq!(top_channels_decayed(&v, NOW, 3), ["real channel"]);
        assert!(top_channels(&v, NOW, 3) == ["real channel"]);
    }

    #[test]
    fn decayed_respects_min_entries_and_min_count() {
        let few = vec![h("A", 1), h("A", 2), h("B", 1), h("B", 2)];
        assert!(top_channels_decayed(&few, NOW, 3).is_empty());

        let singles: Vec<(String, i64)> = (0..10).map(|i| h(&format!("Solo{i}"), i)).collect();
        assert!(top_channels_decayed(&singles, NOW, 3).is_empty());
        assert!(top_channels_decayed(&singles, NOW, 0).is_empty());
    }

    fn watch(title: &str, ch: &str, id: &str, days: i64, short: bool) -> Watch {
        Watch {
            id: {
                static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
                format!(
                    "{:0>11}",
                    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                )
            },
            title: title.into(),
            channel: ch.into(),
            channel_id: Some(id.into()),
            at: NOW - days * DAY,
            short,
        }
    }

    fn profile() -> Vec<Watch> {
        let mut v = Vec::new();
        for i in 0..12 {
            v.push(watch(
                &format!("Minecraft Speedrunner VS {i} Hunters"),
                "Dream",
                "UCdream",
                i,
                false,
            ));
            v.push(watch(
                &format!("Minecraft Any% Speedrun in 11:{i}"),
                "Games Done Quick",
                "UCgdq",
                i + 1,
                false,
            ));
        }
        for i in 0..8 {
            v.push(watch(
                &format!("RTX {i} Review: Is It Worth It?"),
                "Linus Tech Tips",
                "UCltt",
                i,
                false,
            ));
            v.push(watch(
                &format!("Ryzen {i} CPU Benchmarks"),
                "Gamers Nexus",
                "UCgn",
                i,
                false,
            ));
            v.push(watch(
                "Rust in 100 Seconds",
                "Fireship",
                "UCfire",
                i,
                i % 2 == 0,
            ));
            v.push(watch(
                "History of Metroid Speedrun Records",
                "Summoning Salt",
                "UCss",
                i,
                false,
            ));
            v.push(watch(
                "Intel CPU Benchmarks",
                "Linus Tech Tips",
                "UCltt",
                i,
                false,
            ));
        }
        v.push(watch(
            "The Less I Know The Better",
            "Tame Impala - Topic",
            "UCtopic",
            2,
            false,
        ));
        v
    }

    #[test]
    fn subjects_are_what_titles_share_across_channels() {
        let s = subjects(&profile(), NOW, 4);
        assert!(
            s.iter().any(|x| x.to_lowercase().contains("minecraft")),
            "{s:?}"
        );
        assert!(
            s.iter().any(|x| x.to_lowercase().contains("speedrun")),
            "{s:?}"
        );
        // Words of a channel's own name, stop words and fluff make no subject.
        for bad in ["dream", "review", "worth", "hunters", "the"] {
            assert!(!s.iter().any(|x| x.to_lowercase() == bad), "{bad} in {s:?}");
        }
    }

    #[test]
    fn topic_channels_only_count_for_a_music_listener() {
        let p = profile();
        assert!(!music_heavy(&p));
        assert!(
            favourite_channels(&p, NOW, false)
                .iter()
                .all(|c| c.0 != "UCtopic")
        );
        let music: Vec<Watch> = (0..20)
            .map(|i| {
                watch(
                    &format!("Song {i} (Official Audio)"),
                    "Artist - Topic",
                    "UCart",
                    i,
                    false,
                )
            })
            .collect();
        assert!(music_heavy(&music));
        assert_eq!(
            favourite_channels(&music, NOW, false)[0].1,
            "Artist - Topic"
        );
    }

    #[test]
    fn plan_mixes_channels_and_subjects_and_rotates() {
        let p = plan(&profile(), &[], NOW, 0);
        assert_eq!(p.rows.len(), 5, "{:?}", p.rows);
        assert!(matches!(p.rows[0].kind, PickKind::Channel(_)));
        assert!(p.rows[0].title.starts_with("More from "));
        assert!(matches!(p.rows[1].kind, PickKind::Subject(_)));
        assert!(!p.shorts.is_empty());
        // Fireship's Shorts come first for the Shorts shelf.
        assert_eq!(p.shorts[0].channel.as_deref(), Some("Fireship"));
        let q = plan(&profile(), &[], NOW, 1);
        assert_ne!(p.rows[0].key, q.rows[0].key, "a refresh moves on");
        assert!(plan(&profile()[..5], &[], NOW, 0).rows.is_empty());
    }

    #[test]
    fn chips_fill_in_but_generic_ones_do_not() {
        let thin: Vec<Watch> = (0..10)
            .map(|i| {
                let t = [
                    "apple", "bridge", "castle", "dragon", "engine", "forest", "garden", "harbor",
                    "island", "jungle",
                ][i as usize];
                watch(
                    &format!("A day at the {t}"),
                    &format!("C{i}"),
                    &format!("UC{i}"),
                    i,
                    false,
                )
            })
            .collect();
        let chips = vec![
            "All".to_owned(),
            "Woodworking".to_owned(),
            "Live".to_owned(),
        ];
        let p = plan(&thin, &chips, NOW, 0);
        let subs: Vec<_> = p
            .rows
            .iter()
            .filter(|r| matches!(r.kind, PickKind::Subject(_)))
            .collect();
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].title, "Woodworking");
    }

    #[test]
    fn taste_puts_watched_channels_and_subjects_first() {
        let h = vec![
            watch("Minecraft speedrun world record", "Dream", "UCa", 1, false),
            watch("Minecraft speedrun new route", "Dream", "UCa", 2, false),
            watch("Best minecraft speedrun ever", "Feinberg", "UCb", 3, false),
        ];
        let t = Taste::from_history(&h, NOW);
        let liked = t.score("Minecraft speedrun explained", "Dream");
        let near = t.score("Minecraft speedrun tricks", "Someone");
        let far = t.score("Scary lion caught on camera", "Someone");
        assert!(liked > near && near > far, "{liked} {near} {far}");
        assert_eq!(far, 0.0);
        assert!(t.fits("Anything at all", "Dream"));
        assert!(t.fits("Minecraft speedrun tricks", "Someone"));
        assert!(!t.fits("Scary minecraft lion", "Someone"));
        assert!(t.knows_channel("dream") && !t.knows_channel("") && !t.knows_channel("Someone"));
    }
}
