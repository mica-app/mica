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
}
