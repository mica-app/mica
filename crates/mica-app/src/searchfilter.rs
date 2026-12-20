//! Search sort and filters: what the person chose for the search on screen, the menu
//! that changes it and the chips that show it.

use std::cell::RefCell;

use mica_core::settings::{DefaultFilter, DefaultSort, SearchFilter, SearchSort};
use mica_yt::search_params::{Duration, Kind, SearchOptions, Sort, UploadDate};

use crate::state;
use crate::ui::Entry;

thread_local! {
    static CURRENT: RefCell<Option<(String, SearchOptions)>> = const { RefCell::new(None) };
}

/// A profile switch: the search on screen is gone, its filters with it.
pub(crate) fn reset() {
    CURRENT.with_borrow_mut(|c| *c = None);
}

#[cfg(test)]
pub(crate) fn test_fill() {
    CURRENT.with_borrow_mut(|c| *c = Some(("q".into(), SearchOptions::default())));
}

#[cfg(test)]
pub(crate) fn test_holds() -> bool {
    CURRENT.with_borrow(Option::is_some)
}

/// The options a new search starts with: the two settings.
fn defaults() -> SearchOptions {
    let o = SearchOptions {
        sort: match state::get::<DefaultSort>() {
            SearchSort::Relevance => Sort::Relevance,
            SearchSort::Date => Sort::Date,
            SearchSort::Views => Sort::Views,
        },
        kind: match state::get::<DefaultFilter>() {
            SearchFilter::All => None,
            SearchFilter::Videos => Some(Kind::Video),
            SearchFilter::Channels => Some(Kind::Channel),
            SearchFilter::Playlists => Some(Kind::Playlist),
        },
        ..SearchOptions::default()
    };
    #[cfg(feature = "test-hooks")]
    let o = match std::env::var("MICA_TEST_SEARCH_OPTS") {
        Ok(spec) => test_options(&spec, o),
        Err(_) => o,
    };
    o
}

/// `MICA_TEST_SEARCH_OPTS=sort=date,date=week,dur=under4,type=video`.
#[cfg(feature = "test-hooks")]
fn test_options(spec: &str, mut o: SearchOptions) -> SearchOptions {
    for kv in spec.split(',') {
        match kv.split_once('=') {
            Some(("sort", "date")) => o.sort = Sort::Date,
            Some(("sort", "views")) => o.sort = Sort::Views,
            Some(("date", "hour")) => o.date = Some(UploadDate::Hour),
            Some(("date", "today")) => o.date = Some(UploadDate::Today),
            Some(("date", "week")) => o.date = Some(UploadDate::Week),
            Some(("date", "month")) => o.date = Some(UploadDate::Month),
            Some(("date", "year")) => o.date = Some(UploadDate::Year),
            Some(("dur", "under4")) => o.duration = Some(Duration::Under4),
            Some(("dur", "mid")) => o.duration = Some(Duration::From4To20),
            Some(("dur", "over20")) => o.duration = Some(Duration::Over20),
            Some(("type", "video")) => o.kind = Some(Kind::Video),
            Some(("type", "channel")) => o.kind = Some(Kind::Channel),
            Some(("type", "playlist")) => o.kind = Some(Kind::Playlist),
            _ => {}
        }
    }
    o
}

/// The options for the search `q`: what was chosen for it, else the defaults.
pub(crate) fn options_for(q: &str) -> SearchOptions {
    CURRENT.with_borrow_mut(|c| match c {
        Some((cq, o)) if cq == q => *o,
        _ => {
            let o = defaults();
            *c = Some((q.to_owned(), o));
            o
        }
    })
}

pub(crate) fn set(q: &str, o: SearchOptions) {
    CURRENT.with_borrow_mut(|c| *c = Some((q.to_owned(), o)));
}

/// The chips for what differs from a plain search, each with the options once removed.
pub(crate) fn chips(o: SearchOptions) -> Vec<(&'static str, SearchOptions)> {
    let mut out = vec![];
    if o.sort != Sort::Relevance {
        let name = if o.sort == Sort::Date {
            "Upload date"
        } else {
            "View count"
        };
        out.push((
            name,
            SearchOptions {
                sort: Sort::Relevance,
                ..o
            },
        ));
    }
    if let Some(d) = o.date {
        out.push((date_name(d), SearchOptions { date: None, ..o }));
    }
    if let Some(d) = o.duration {
        out.push((
            duration_name(d),
            SearchOptions {
                duration: None,
                ..o
            },
        ));
    }
    if let Some(k) = o.kind {
        out.push((kind_name(k), SearchOptions { kind: None, ..o }));
    }
    out
}

fn date_name(d: UploadDate) -> &'static str {
    match d {
        UploadDate::Hour => "Last hour",
        UploadDate::Today => "Today",
        UploadDate::Week => "This week",
        UploadDate::Month => "This month",
        UploadDate::Year => "This year",
    }
}

fn duration_name(d: Duration) -> &'static str {
    match d {
        Duration::Under4 => "Under 4 minutes",
        Duration::From4To20 => "4–20 minutes",
        Duration::Over20 => "Over 20 minutes",
    }
}

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Video => "Videos",
        Kind::Channel => "Channels",
        Kind::Playlist => "Playlists",
    }
}

/// The Filters menu: four submenus, the chosen value ticked. `apply` runs the new options.
pub(crate) fn menu(
    o: SearchOptions,
    apply: impl Fn(SearchOptions) + Clone + 'static,
) -> Vec<Entry> {
    fn group<T: Copy + PartialEq + 'static>(
        title: &str,
        now: Option<T>,
        choices: &[(&'static str, Option<T>)],
        set: impl Fn(Option<T>) + Clone + 'static,
    ) -> Entry {
        Entry::Sub {
            title: title.into(),
            items: choices
                .iter()
                .map(|&(name, v)| {
                    let set = set.clone();
                    Entry::item(name.into(), now == v, move || set(v))
                })
                .collect(),
        }
    }
    let (a1, a2, a3, a4) = (apply.clone(), apply.clone(), apply.clone(), apply);
    vec![
        group(
            "Sort by",
            Some(o.sort),
            &[
                ("Relevance", Some(Sort::Relevance)),
                ("Upload date", Some(Sort::Date)),
                ("View count", Some(Sort::Views)),
            ],
            move |v| {
                a1(SearchOptions {
                    sort: v.unwrap_or_default(),
                    ..o
                })
            },
        ),
        group(
            "Upload date",
            o.date,
            &[
                ("Any time", None),
                ("Last hour", Some(UploadDate::Hour)),
                ("Today", Some(UploadDate::Today)),
                ("This week", Some(UploadDate::Week)),
                ("This month", Some(UploadDate::Month)),
                ("This year", Some(UploadDate::Year)),
            ],
            move |v| a2(SearchOptions { date: v, ..o }),
        ),
        group(
            "Duration",
            o.duration,
            &[
                ("Any length", None),
                ("Under 4 minutes", Some(Duration::Under4)),
                ("4–20 minutes", Some(Duration::From4To20)),
                ("Over 20 minutes", Some(Duration::Over20)),
            ],
            move |v| a3(SearchOptions { duration: v, ..o }),
        ),
        group(
            "Type",
            o.kind,
            &[
                ("Everything", None),
                ("Videos", Some(Kind::Video)),
                ("Channels", Some(Kind::Channel)),
                ("Playlists", Some(Kind::Playlist)),
            ],
            move |v| a4(SearchOptions { kind: v, ..o }),
        ),
    ]
}
