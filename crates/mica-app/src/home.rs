//! What Home shows, decided from lists already loaded: the large picture (carry on), new since last time,
//! "How long have you got?", Shorts, then topics. Pure, so it is tested without a window.
//! The views come from `rows.rs` and `hero.rs` (part B); this module only picks the rows.

use mica_yt::feed::VideoItem;

/// The lengths offered by "How long have you got?": label and minutes (`None` = any).
pub(crate) const LENGTHS: [(&str, Option<u32>); 5] = [
    ("Any", None),
    ("10 min", Some(10)),
    ("20 min", Some(20)),
    ("40 min", Some(40)),
    ("1 hour", Some(60)),
];

/// Videos shown in a category row at a time.
pub(crate) const ROW_N: usize = 8;

/// One category's whole answer and which of its videos the row has shown, so Refresh
/// moves on without repeats until the answer runs out.
#[derive(Default, Clone)]
pub(crate) struct Pool {
    all: Vec<VideoItem>,
    seen: std::collections::HashSet<String>,
}

impl Pool {
    #[cfg(test)]
    pub(crate) fn new(items: Vec<VideoItem>) -> Pool {
        Pool {
            all: items,
            seen: Default::default(),
        }
    }

    /// A new answer for a category that was shown before: what was seen stays seen, so the
    /// row moves on even when the answer is the same.
    pub(crate) fn renew(old: Option<&Pool>, items: Vec<VideoItem>) -> Pool {
        Pool {
            all: items,
            seen: old.map(|p| p.seen.clone()).unwrap_or_default(),
        }
    }

    pub(crate) fn drop_video(&mut self, id: &str) {
        self.all.retain(|v| v.id != id);
    }

    /// `n` videos from place `from` of the answer (a second line under a row).
    pub(crate) fn slice(&self, from: usize, n: usize) -> Vec<VideoItem> {
        self.all.iter().skip(from).take(n).cloned().collect()
    }

    pub(crate) fn unseen(&self) -> usize {
        self.all
            .iter()
            .filter(|v| !self.seen.contains(&v.id))
            .count()
    }

    /// Add what a new answer has that the pool lacks.
    pub(crate) fn merge(&mut self, items: Vec<VideoItem>) {
        for v in items {
            if !self.all.iter().any(|o| o.id == v.id) {
                self.all.push(v);
            }
        }
    }

    /// The next `n` videos not shown yet. When fewer are left, the ones shown longest ago
    /// fill the row up, so it never ends in a gap, and the round starts over.
    pub(crate) fn take(&mut self, n: usize) -> Vec<VideoItem> {
        let mut out: Vec<VideoItem> = self
            .all
            .iter()
            .filter(|v| !self.seen.contains(&v.id))
            .take(n)
            .cloned()
            .collect();
        if out.len() < n {
            self.seen.clear();
            let have: Vec<String> = out.iter().map(|v| v.id.clone()).collect();
            let old = self.all.iter().filter(|v| !have.contains(&v.id));
            out.extend(old.take(n - have.len()).cloned());
        }
        self.seen.extend(out.iter().map(|v| v.id.clone()));
        out
    }
}

pub(crate) struct Row {
    pub id: String,
    pub title: String,
    /// The topic page the heading opens.
    pub heading_target: Option<String>,
    pub items: Vec<VideoItem>,
    pub footer: Option<&'static str>,
    /// Shown in place of the cards when the row is kept but nothing fits.
    pub empty: Option<&'static str>,
    pub short: bool,
}

/// The large picture: the video to carry on with, or else the newest to start.
pub(crate) struct Hero {
    pub item: VideoItem,
    /// Carry on and Start over, with a progress bar; false means a plain Play.
    pub carrying: bool,
    /// The small pictures to switch to.
    pub others: Vec<VideoItem>,
}

#[derive(Default)]
pub(crate) struct Input {
    pub carry_on: Vec<VideoItem>,
    pub fresh: Vec<VideoItem>,
    pub mix: Vec<VideoItem>,
    pub shorts: Vec<VideoItem>,
    pub topics: Vec<(String, Vec<VideoItem>)>,
    /// A second line under a category row: (category, videos).
    pub more: Vec<(String, Vec<VideoItem>)>,
    /// Rows worked out from the local history: (id, title, heading target, videos).
    pub personal: Vec<(String, String, Option<String>, Vec<VideoItem>)>,
    /// Chosen length in minutes; `None` is Any.
    pub minutes: Option<u32>,
    /// Each refresh moves the large picture on to the next video.
    pub hero_pick: usize,
    /// Shorts are left out of every row and the large picture.
    pub hide_shorts: bool,
    /// Categories that stay on Home even when nothing loads for them.
    pub keep: Vec<String>,
    /// What the person likes, when Home follows what they watch: orders the lists above.
    pub taste: Option<std::sync::Arc<crate::taste::Loaded>>,
}

/// "1:02:15" or "4:33" as seconds; `None` for live, missing or odd text.
pub(crate) fn seconds(len: &str) -> Option<u32> {
    let mut total = 0u32;
    let mut parts = 0;
    for p in len.trim().split(':') {
        total = total.checked_mul(60)?.checked_add(p.parse::<u32>().ok()?)?;
        parts += 1;
    }
    (1..=3).contains(&parts).then_some(total)
}

/// Videos that fit `minutes`: known length, at most that long and over a third of it.
/// Unknown lengths are left out, never guessed.
fn fitting(items: &[VideoItem], minutes: Option<u32>) -> Vec<VideoItem> {
    items
        .iter()
        .filter(|v| {
            let Some(s) = v.length.as_deref().and_then(seconds) else {
                return false;
            };
            match minutes {
                None => s > 0,
                Some(m) => s <= m * 60 && s * 3 > m * 60,
            }
        })
        .cloned()
        .collect()
}

/// The rows in order; a row with nothing in it is not returned.
pub(crate) fn plan(i: &Input) -> Vec<Row> {
    let by_taste = |v: &[VideoItem]| match &i.taste {
        Some(t) => crate::taste::rank_with(&t.scorer, v.to_vec()),
        None => v.to_vec(),
    };
    let (fresh, mix) = (by_taste(&i.fresh), by_taste(&i.mix));
    let mut rows = vec![
        Row {
            id: "new".into(),
            title: "New since last time".into(),
            heading_target: Some("Subscriptions".into()),
            items: fresh,
            footer: Some("You're all caught up"),
            empty: None,
            short: false,
        },
        Row {
            id: "length".into(),
            title: "How long have you got?".into(),
            heading_target: None,
            items: fitting(&mix, i.minutes),
            footer: None,
            empty: None,
            short: false,
        },
        Row {
            id: "shorts".into(),
            title: "Shorts".into(),
            heading_target: Some("Shorts".into()),
            items: i.shorts.clone(),
            footer: None,
            empty: None,
            short: true,
        },
    ];
    // Personal rows come right after what is new.
    for (n, (id, title, target, items)) in i.personal.iter().enumerate() {
        rows.insert(
            1 + n,
            Row {
                id: id.clone(),
                title: title.clone(),
                heading_target: target.clone(),
                items: items.clone(),
                footer: None,
                empty: None,
                short: false,
            },
        );
    }
    for (name, items) in &i.topics {
        rows.push(Row {
            id: format!("topic:{name}"),
            title: name.clone(),
            heading_target: Some(name.clone()),
            items: items.clone(),
            footer: None,
            empty: None,
            short: false,
        });
        if let Some((_, more)) = i.more.iter().find(|m| m.0 == *name) {
            rows.push(Row {
                id: format!("topic:{name}#2"),
                title: format!("More {name}"),
                heading_target: Some(name.clone()),
                items: more.clone(),
                footer: None,
                empty: None,
                short: false,
            });
        }
    }
    dedupe(&mut rows);
    if i.hide_shorts {
        rows.retain(|r| r.id != "shorts");
        for r in &mut rows {
            r.items.retain(|v| !v.short);
        }
    }
    for r in &mut rows {
        if r.items.is_empty()
            && r.id.starts_with("topic:")
            && !r.id.ends_with("#2")
            && mica_core::categories::has(&i.keep, &r.title)
        {
            r.empty = Some("Nothing to show right now. Try the refresh button.");
        }
    }
    // The length row stays while any video has a known length, so another length can be
    // picked; its cards give way to a line.
    let any_length = i
        .mix
        .iter()
        .any(|v| v.length.as_deref().and_then(seconds).is_some());
    if let Some(r) = rows.iter_mut().find(|r| r.id == "length")
        && r.items.is_empty()
        && any_length
    {
        r.empty = Some("Nothing that length right now. Try a longer one.");
    }
    rows.retain(|r| !r.items.is_empty() || r.empty.is_some());
    rows
}

/// No video twice on Home: a later row drops what an earlier one shows. Placeholders stay.
fn dedupe(rows: &mut [Row]) {
    let mut seen = std::collections::HashSet::new();
    for r in rows.iter_mut() {
        r.items
            .retain(|v| v.id.starts_with("ph:") || seen.insert(v.id.clone()));
    }
}

/// How many lines of categories Home aims for; fewer categories get a second line.
pub(crate) const TARGET_LINES: usize = 6;

/// The categories that get a second (or third) line so Home keeps its depth after rows
/// are removed: the first ones in the list (the most-watched come first when known),
/// handed round in turn, at most three lines each.
pub(crate) fn extra_lines(names: &[String], fav: &[String]) -> Vec<(String, usize)> {
    use mica_core::categories::has;
    // A favourite always gets one more line than the others.
    let mut out: Vec<(String, usize)> = names
        .iter()
        .map(|n| (n.clone(), usize::from(has(fav, n))))
        .collect();
    let favs = out.iter().filter(|(_, k)| *k > 0).count();
    let mut want = TARGET_LINES.saturating_sub(names.len() + favs);
    while want > 0 && !out.is_empty() && out.iter().any(|(_, k)| *k < 2) {
        for (_, k) in out.iter_mut() {
            if want > 0 && *k < 2 {
                *k += 1;
                want -= 1;
            }
        }
    }
    out.retain(|(_, k)| *k > 0);
    out
}

/// What the large picture shows: carry on first (the rest as small pictures), else the
/// newest from subscriptions, else the first of the mix for a new user.
pub(crate) fn hero(i: &Input) -> Option<Hero> {
    let ok = |v: &&VideoItem| !(i.hide_shorts && v.short);
    let carry: Vec<&VideoItem> = i.carry_on.iter().filter(ok).collect();
    if !carry.is_empty() {
        let n = carry.len();
        let at = i.hero_pick % n;
        return Some(Hero {
            item: carry[at].clone(),
            carrying: true,
            others: (1..n)
                .take(5)
                .map(|k| carry[(at + k) % n].clone())
                .collect(),
        });
    }
    let pool: Vec<&VideoItem> = i.fresh.iter().chain(&i.mix).filter(ok).collect();
    let item = (*pool.get(i.hero_pick % pool.len().max(1))?).clone();
    Some(Hero {
        item,
        carrying: false,
        others: Vec::new(),
    })
}

/// What a right-click on a category can mark.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Mark {
    Keep,
    Favourite,
    Never,
}

/// The stored lists of Home's categories, read and written together.
#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) struct Lists {
    pub list: Vec<String>,
    pub off: Vec<String>,
    pub fav: Vec<String>,
    pub keep: Vec<String>,
    pub never: Vec<String>,
}

impl Lists {
    pub(crate) fn load() -> Lists {
        use crate::state::get;
        use mica_core::{categories::parse, settings as s};
        Lists {
            list: parse(&get::<s::HomeCategories>()),
            off: parse(&get::<s::HomeCategoriesOff>()),
            fav: parse(&get::<s::HomeCategoriesFav>()),
            keep: parse(&get::<s::HomeCategoriesKeep>()),
            never: parse(&get::<s::HomeCategoriesNever>()),
        }
    }

    pub(crate) fn save(&self) {
        use mica_core::{categories::join, settings as s};
        let st = crate::state::settings();
        st.set::<s::HomeCategories>(join(&self.list));
        st.set::<s::HomeCategoriesOff>(join(&self.off));
        st.set::<s::HomeCategoriesFav>(join(&self.fav));
        st.set::<s::HomeCategoriesKeep>(join(&self.keep));
        st.set::<s::HomeCategoriesNever>(join(&self.never));
    }

    /// Apply `mark` to `name`; returns the line to tell the person.
    pub(crate) fn apply(&mut self, name: &str, mark: Mark) -> String {
        use mica_core::categories as c;
        match mark {
            Mark::Keep if c::toggle(&mut self.keep, name) => {
                format!("{name} always stays on Home")
            }
            Mark::Keep => format!("{name} can leave Home again"),
            Mark::Favourite if c::toggle_favourite(&mut self.list, &mut self.fav, name) => {
                format!("{name} is a favourite: first on Home, with more videos")
            }
            Mark::Favourite => format!("{name} is no longer a favourite"),
            Mark::Never => {
                c::never(
                    &mut self.list,
                    [&mut self.fav, &mut self.off, &mut self.keep],
                    &mut self.never,
                    name,
                );
                format!("{name} will not show again. Bring it back in Settings > Home.")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removed_rows_hand_their_depth_to_the_rest() {
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(extra_lines(&n(&["a", "b", "c", "d", "e", "f"]), &[]).is_empty());
        assert_eq!(
            extra_lines(&n(&["a", "b", "c", "d"]), &[]),
            [("a".into(), 1), ("b".into(), 1)]
        );
        assert_eq!(extra_lines(&n(&["a"]), &[]), [("a".into(), 2)]);
        assert!(extra_lines(&[], &[]).is_empty());
    }

    #[test]
    fn a_favourite_always_gets_more_videos() {
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let six = n(&["a", "b", "c", "d", "e", "f"]);
        assert_eq!(extra_lines(&six, &n(&["C"])), [("c".into(), 1)]);
    }

    #[test]
    fn marks_change_the_lists_and_never_clears_the_others() {
        let mut l = Lists {
            list: vec!["A".into(), "B".into(), "C".into()],
            ..Default::default()
        };
        assert!(l.apply("B", Mark::Keep).contains("always stays"));
        assert!(l.apply("C", Mark::Favourite).contains("favourite"));
        assert_eq!(l.list, ["C", "A", "B"]);
        l.apply("C", Mark::Never);
        assert_eq!(l.list, ["A", "B"]);
        assert!(l.fav.is_empty() && l.never == ["C"]);
        l.apply("B", Mark::Never);
        assert!(l.keep.is_empty());
    }

    #[test]
    fn hiding_shorts_empties_every_row_and_a_kept_category_says_so() {
        let short = |id: &str| VideoItem {
            id: id.into(),
            short: true,
            ..Default::default()
        };
        let input = Input {
            shorts: vec![short("s1")],
            mix: vec![short("s2"), v("a", Some("9:00"))],
            topics: vec![
                ("Music".into(), vec![short("s3")]),
                ("News".into(), vec![short("s4")]),
            ],
            hide_shorts: true,
            keep: vec!["music".into()],
            ..Default::default()
        };
        let rows = plan(&input);
        let ids: Vec<_> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["length", "topic:Music"]);
        assert!(rows[1].items.is_empty() && rows[1].empty.is_some());
        assert!(rows[0].items.iter().all(|v| !v.short));
        let mut input = input;
        input.hide_shorts = false;
        assert!(plan(&input).iter().any(|r| r.id == "shorts"));
        input.hide_shorts = true;
        input.carry_on = vec![short("c")];
        input.mix.clear();
        assert!(hero(&input).is_none());
    }

    #[test]
    fn no_video_twice_on_home() {
        let mut rows = vec![
            Row {
                id: "a".into(),
                title: String::new(),
                heading_target: None,
                items: vec![v("1", None), v("2", None)],
                footer: None,
                empty: None,
                short: false,
            },
            Row {
                id: "b".into(),
                title: String::new(),
                heading_target: None,
                items: vec![v("2", None), v("3", None), v("ph:x:0", None)],
                footer: None,
                empty: None,
                short: false,
            },
        ];
        dedupe(&mut rows);
        assert_eq!(rows[1].items.len(), 2);
    }

    #[test]
    fn pool_moves_on_without_repeats_then_starts_over() {
        let mut p = Pool::new((0..5).map(|i| v(&i.to_string(), None)).collect());
        let a: Vec<_> = p.take(3).into_iter().map(|x| x.id).collect();
        let b: Vec<_> = p.take(3).into_iter().map(|x| x.id).collect();
        assert_eq!(a, ["0", "1", "2"]);
        assert_eq!(b, ["3", "4", "0"], "filled up, no gap");
        assert_eq!(p.unseen(), 2);
        assert_eq!(p.take(3).len(), 3);
        p.merge(vec![v("4", None), v("9", None)]);
        assert_eq!(p.unseen(), 3);
    }

    fn v(id: &str, len: Option<&str>) -> VideoItem {
        VideoItem {
            id: id.into(),
            length: len.map(String::from),
            ..Default::default()
        }
    }

    #[test]
    fn lengths_parse() {
        assert_eq!(seconds("4:33"), Some(273));
        assert_eq!(seconds("1:02:15"), Some(3735));
        assert_eq!(seconds("LIVE"), None);
        assert_eq!(seconds(""), None);
    }

    #[test]
    fn unknown_lengths_are_left_out() {
        let items = [v("a", Some("5:00")), v("b", None), v("c", Some("LIVE"))];
        let any = fitting(&items, None);
        assert_eq!(any.len(), 1);
        assert_eq!(any[0].id, "a");
    }

    #[test]
    fn a_length_keeps_videos_near_it() {
        let items = [
            v("short", Some("1:00")),
            v("fits", Some("8:00")),
            v("long", Some("25:00")),
        ];
        let ten = fitting(&items, Some(10));
        assert_eq!(
            ten.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(),
            ["fits"]
        );
    }

    #[test]
    fn a_new_user_still_gets_rows_and_nothing_is_empty() {
        let input = Input {
            mix: vec![v("a", Some("9:00"))],
            topics: vec![
                ("Music".into(), vec![v("m", Some("3:00"))]),
                ("News".into(), vec![]),
            ],
            ..Default::default()
        };
        let rows = plan(&input);
        let ids: Vec<_> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["length", "topic:Music"]);
        assert!(rows.iter().all(|r| !r.items.is_empty()));
    }

    #[test]
    fn the_length_row_stays_when_nothing_fits() {
        let input = Input {
            mix: vec![v("a", Some("45:00"))],
            minutes: Some(10),
            ..Default::default()
        };
        let rows = plan(&input);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "length");
        assert!(rows[0].items.is_empty());
        assert!(
            rows[0]
                .empty
                .is_some_and(|l| l.contains("Try a longer one"))
        );
        // No video of known length at all: no row.
        let none = Input {
            mix: vec![v("a", None)],
            ..Default::default()
        };
        assert!(plan(&none).is_empty());
    }

    #[test]
    fn the_hero_carries_on_else_shows_the_newest() {
        let mut input = Input {
            carry_on: vec![v("c1", None), v("c2", None)],
            fresh: vec![v("f", None)],
            mix: vec![v("m", None)],
            ..Default::default()
        };
        let h = hero(&input).expect("hero");
        assert!(h.carrying && h.item.id == "c1" && h.others.len() == 1);
        assert!(plan(&input).iter().all(|r| r.id != "carry"));
        input.carry_on.clear();
        assert_eq!(hero(&input).expect("hero").item.id, "f");
        input.fresh.clear();
        let h = hero(&input).expect("hero");
        assert!(!h.carrying && h.item.id == "m");
        input.hero_pick = 1;
        assert_eq!(hero(&input).expect("hero").item.id, "m");
        input.mix.clear();
        input.hero_pick = 0;
        assert!(hero(&input).is_none());
    }

    #[test]
    fn the_new_row_ends_in_all_caught_up() {
        let input = Input {
            fresh: vec![v("n", None)],
            ..Default::default()
        };
        assert_eq!(plan(&input)[0].footer, Some("You're all caught up"));
    }
}
