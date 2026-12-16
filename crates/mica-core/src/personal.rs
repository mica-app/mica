//! Which channels the person keeps coming back to, from the local watch history only.
//! Nothing here reads or sends anything else; too little history means no answer.

use std::collections::HashMap;

/// Fewer history entries than this in the window and Home makes no personal rows.
pub const MIN_ENTRIES: usize = 8;
/// A channel needs this many watches in the window to count.
pub const MIN_WATCHES: usize = 3;
const WINDOW_MS: i64 = 28 * 86_400_000;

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
}
