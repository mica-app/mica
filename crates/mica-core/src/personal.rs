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
const DECAY_FLOOR: f64 = 0.15;

fn decay_weight(watched_at: i64, now_ms: i64) -> f64 {
    let age_days = (now_ms.saturating_sub(watched_at).max(0) as f64) / DAY_MS;
    0.5_f64.powf(age_days / HALF_LIFE_DAYS).max(DECAY_FLOOR)
}

/// The most-watched channels of the last four weeks, most watched first (ties: the one
/// watched most recently). `history` is (channel name, watched at ms).
pub fn top_channels(history: &[(String, i64)], now_ms: i64, max: usize) -> Vec<String> {
    let recent: Vec<&(String, i64)> = history
        .iter()
        .filter(|(c, t)| !c.trim().is_empty() && now_ms.saturating_sub(*t) <= WINDOW_MS)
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
/// (14-day half-life with a 0.15 floor) so older imported history still ranks
/// favorite channels immediately. `history` is (channel name, watched at ms).
pub fn top_channels_decayed(history: &[(String, i64)], now_ms: i64, max: usize) -> Vec<String> {
    if max == 0 {
        return Vec::new();
    }
    let valid: Vec<(&str, i64)> = history
        .iter()
        .filter_map(|(c, t)| {
            let trimmed = c.trim();
            (!trimmed.is_empty()).then_some((trimmed, *t))
        })
        .collect();
    if valid.len() < MIN_ENTRIES {
        return Vec::new();
    }
    let mut by: HashMap<String, (usize, f64, i64)> = HashMap::new();
    for (c, t) in valid {
        let e = by.entry(c.to_lowercase()).or_insert((0, 0.0, i64::MIN));
        e.0 += 1;
        e.1 += decay_weight(t, now_ms);
        e.2 = e.2.max(t);
    }
    let mut v: Vec<(String, usize, f64, i64)> = by
        .into_iter()
        .filter_map(|(name, (count, score, last))| {
            (count >= 2).then_some((name, count, score, last))
        })
        .collect();
    v.sort_by(|a, b| {
        b.2.total_cmp(&a.2)
            .then_with(|| b.3.cmp(&a.3))
            .then_with(|| a.0.cmp(&b.0))
    });
    v.into_iter().take(max).map(|(c, _, _, _)| c).collect()
}

const STOP_WORDS: &[&str] = &[
    "about", "after", "again", "against", "all", "also", "always", "and", "any", "are", "back",
    "because", "been", "before", "being", "between", "both", "but", "can", "come", "could", "day",
    "days", "did", "does", "doing", "done", "down", "each", "even", "ever", "every", "find",
    "first", "for", "from", "get", "getting", "going", "good", "great", "had", "has", "have",
    "her", "here", "him", "his", "how", "into", "its", "just", "know", "last", "let", "like",
    "made", "make", "many", "may", "more", "most", "much", "need", "never", "new", "not", "now",
    "off", "old", "one", "only", "other", "our", "out", "over", "own", "put", "really", "right",
    "same", "say", "see", "she", "should", "some", "still", "such", "take", "than", "that", "the",
    "their", "them", "then", "there", "these", "they", "thing", "things", "this", "those",
    "through", "time", "today", "too", "two", "under", "use", "using", "very", "want", "was",
    "way", "well", "were", "what", "when", "where", "which", "while", "who", "why", "will", "with",
    "without", "would", "year", "years", "you", "your",
];

const NOISE_WORDS: &[&str] = &[
    "official",
    "video",
    "videos",
    "full",
    "hd",
    "4k",
    "1080p",
    "720p",
    "shorts",
    "short",
    "music",
    "audio",
    "lyric",
    "lyrics",
    "live",
    "livestream",
    "stream",
    "feat",
    "ft",
    "part",
    "episode",
    "season",
    "trailer",
    "teaser",
    "clip",
    "clips",
    "watch",
    "subscribe",
    "channel",
    "youtube",
    "best",
    "top",
    "remix",
    "cover",
    "version",
    "extended",
    "remastered",
    "original",
    "mix",
    "hour",
    "hours",
    "min",
    "mins",
    "minute",
    "minutes",
    "week",
    "weeks",
    "month",
    "months",
];

/// Extract clean topic keywords from watched/searched titles, scored by
/// recency-decayed frequency (14-day half-life with a 0.15 floor).
/// `titles` is (title, timestamp ms).
pub fn top_topics(titles: &[(String, i64)], now_ms: i64, max: usize) -> Vec<String> {
    if max == 0 {
        return Vec::new();
    }
    let mut by: HashMap<String, (f64, i64)> = HashMap::new();
    for (title, t) in titles {
        let w = decay_weight(*t, now_ms);
        let mut seen = std::collections::HashSet::new();
        for raw in title.split(|c: char| !c.is_alphanumeric()) {
            let tok = raw.to_lowercase();
            if tok.chars().count() < 3 || tok.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            if STOP_WORDS.contains(&tok.as_str()) || NOISE_WORDS.contains(&tok.as_str()) {
                continue;
            }
            if !seen.insert(tok.clone()) {
                continue;
            }
            let e = by.entry(tok).or_insert((0.0, i64::MIN));
            e.0 += w;
            e.1 = e.1.max(*t);
        }
    }
    let mut v: Vec<(String, f64, i64)> = by
        .into_iter()
        .map(|(tok, (score, last))| (tok, score, last))
        .collect();
    v.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });
    v.into_iter().take(max).map(|(tok, _, _)| tok).collect()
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
    fn decayed_includes_old_takeout_history_and_prefers_recent() {
        let mut v = Vec::new();
        // Only old entries (> 28 days ago): top_channels returns empty, decayed ranks them.
        v.extend((0..5).map(|i| h("ArchiveA", 60 + i)));
        v.extend((0..3).map(|i| h("ArchiveB", 90 + i)));
        v.extend((0..2).map(|i| h("ArchiveC", 120 + i)));
        assert!(top_channels(&v, NOW, 3).is_empty());
        assert_eq!(
            top_channels_decayed(&v, NOW, 3),
            ["archivea", "archiveb", "archivec"]
        );

        // Recent watches outrank equal count of old watches.
        let mut mix = vec![h("Recent", 1), h("recent", 2)];
        mix.extend((0..2).map(|i| h("Stale", 90 + i)));
        mix.extend((0..4).map(|i| h(&format!("Filler{i}"), 10 + i)));
        assert_eq!(top_channels_decayed(&mix, NOW, 2), ["recent", "stale"]);
    }

    #[test]
    fn decayed_respects_min_entries_and_min_count() {
        let few = vec![h("A", 1), h("A", 2), h("B", 1), h("B", 2)];
        assert!(top_channels_decayed(&few, NOW, 3).is_empty());

        let singles: Vec<(String, i64)> = (0..10).map(|i| h(&format!("Solo{i}"), i)).collect();
        assert!(top_channels_decayed(&singles, NOW, 3).is_empty());
        assert!(top_channels_decayed(&singles, NOW, 0).is_empty());
    }

    #[test]
    fn top_topics_filters_noise_and_ranks_by_recency_decay() {
        let titles = vec![
            h(
                "Official Rust Video: Async Patterns (Full 4K HD) #shorts",
                1,
            ),
            h("Rust compiler internals in 2026!", 2),
            h("Building with Rust & SQLite", 3),
            h("Old Gardening Tips for the Garden", 120),
            h("Old Gardening Tools 101", 120),
            h("Old Gardening Soil Guide", 120),
            h("Old Gardening Seeds", 120),
        ];
        let topics = top_topics(&titles, NOW, 4);
        assert_eq!(topics[0], "rust");
        assert!(!topics.iter().any(|t| t == "official"));
        assert!(!topics.iter().any(|t| t == "video"));
        assert!(!topics.iter().any(|t| t == "full"));
        assert!(!topics.iter().any(|t| t == "shorts"));
        assert!(!topics.iter().any(|t| t == "2026"));
        assert!(!topics.iter().any(|t| t == "101"));
        assert!(!topics.iter().any(|t| t == "the"));
        assert!(!topics.iter().any(|t| t == "for"));
        assert!(top_topics(&titles, NOW, 0).is_empty());
    }
}
