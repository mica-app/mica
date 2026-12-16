//! What Home shows, decided from lists already loaded: carry on, new since last time,
//! "How long have you got?", Shorts, then topics. Pure, so it is tested without a window.
//! The views come from `rows.rs` and `hero.rs` (part B); this module only picks the rows.
// shortcut: not called until B's rows and hero land on main; remove this allow with the call.
#![allow(dead_code)]

use mica_yt::feed::VideoItem;

/// The lengths offered by "How long have you got?": label and minutes (`None` = any).
pub(crate) const LENGTHS: [(&str, Option<u32>); 5] = [
    ("Any", None),
    ("10 min", Some(10)),
    ("20 min", Some(20)),
    ("40 min", Some(40)),
    ("1 hour", Some(60)),
];

pub(crate) struct Row {
    pub id: String,
    pub title: String,
    /// The topic page the heading opens.
    pub heading_target: Option<String>,
    pub items: Vec<VideoItem>,
    pub footer: Option<&'static str>,
    pub short: bool,
}

#[derive(Default)]
pub(crate) struct Input {
    pub carry_on: Vec<VideoItem>,
    pub fresh: Vec<VideoItem>,
    pub mix: Vec<VideoItem>,
    pub shorts: Vec<VideoItem>,
    pub topics: Vec<(String, Vec<VideoItem>)>,
    /// Chosen length in minutes; `None` is Any.
    pub minutes: Option<u32>,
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
    let mut rows = vec![
        Row {
            id: "carry".into(),
            title: "Carry on".into(),
            heading_target: Some("Carry on".into()),
            items: i.carry_on.clone(),
            footer: None,
            short: false,
        },
        Row {
            id: "new".into(),
            title: "New since last time".into(),
            heading_target: Some("Subscriptions".into()),
            items: i.fresh.clone(),
            footer: Some("You're all caught up"),
            short: false,
        },
        Row {
            id: "length".into(),
            title: "How long have you got?".into(),
            heading_target: None,
            items: fitting(&i.mix, i.minutes),
            footer: None,
            short: false,
        },
        Row {
            id: "shorts".into(),
            title: "Shorts".into(),
            heading_target: Some("Shorts".into()),
            items: i.shorts.clone(),
            footer: None,
            short: true,
        },
    ];
    for (name, items) in &i.topics {
        rows.push(Row {
            id: format!("topic:{name}"),
            title: name.clone(),
            heading_target: Some(name.clone()),
            items: items.clone(),
            footer: None,
            short: false,
        });
    }
    rows.retain(|r| !r.items.is_empty());
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn the_new_row_ends_in_all_caught_up() {
        let input = Input {
            fresh: vec![v("n", None)],
            ..Default::default()
        };
        assert_eq!(plan(&input)[0].footer, Some("You're all caught up"));
    }
}
