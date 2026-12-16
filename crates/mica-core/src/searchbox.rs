//! The search bar's drop-down: what rows it lists and what Return does. Pure, so the
//! owner's case is a test: typing "football" and pressing Return searches YouTube and
//! never adds a category; adding one is its own row, last, never chosen for you.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Recent,
    Suggestion,
    /// A match from the person's own history or subscriptions.
    Own,
    /// "Search YouTube for ..." on pages whose bar filters.
    SearchPage,
    AddHome,
    /// Switch on suggestions (they send what is typed to YouTube).
    TurnOn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    pub text: String,
}

pub struct Inputs<'a> {
    pub typed: &'a str,
    pub recents: &'a [String],
    /// YouTube's suggestions, the last answer that still fits the typed text.
    pub suggestions: &'a [String],
    pub own: &'a [String],
    pub suggestions_on: bool,
    /// The bar filters the page (Subscriptions, History, ...).
    pub filter_page: bool,
    /// Home's bar offers "Add X to Home" when X is not there yet.
    pub offer_add: bool,
}

pub const MAX_ROWS: usize = 8;

fn has(list: &[Entry], t: &str) -> bool {
    list.iter().any(|e| e.text.eq_ignore_ascii_case(t))
}

fn fits(candidate: &str, typed: &str) -> bool {
    candidate.to_lowercase().contains(&typed.to_lowercase())
}

pub fn entries(i: &Inputs) -> Vec<Entry> {
    let typed = i.typed.trim();
    let mut out: Vec<Entry> = Vec::new();
    let push = |out: &mut Vec<Entry>, kind: Kind, t: &str| {
        if out.len() < MAX_ROWS && !t.trim().is_empty() && !has(out, t) {
            out.push(Entry {
                kind,
                text: t.to_owned(),
            });
        }
    };
    if typed.is_empty() {
        for r in i.recents {
            push(&mut out, Kind::Recent, r);
        }
        return out;
    }
    if i.filter_page {
        out.push(Entry {
            kind: Kind::SearchPage,
            text: typed.to_owned(),
        });
    }
    for r in i.recents.iter().filter(|r| fits(r, typed)).take(3) {
        push(&mut out, Kind::Recent, r);
    }
    if i.suggestions_on {
        for s in i.suggestions.iter().filter(|s| fits(s, typed)) {
            push(&mut out, Kind::Suggestion, s);
        }
    } else {
        for s in i.own.iter().filter(|s| fits(s, typed)).take(4) {
            push(&mut out, Kind::Own, s);
        }
    }
    // The quiet rows go last and never count against the words above them.
    if i.offer_add {
        out.push(Entry {
            kind: Kind::AddHome,
            text: typed.to_owned(),
        });
    }
    if !i.suggestions_on {
        out.push(Entry {
            kind: Kind::TurnOn,
            text: String::new(),
        });
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
pub enum Act {
    /// Show YouTube results for these words.
    Search(String),
    AddHome(String),
    TurnOn,
}

/// What Return does: the chosen row, or else the typed words as a search. A category is
/// added only by choosing its row.
pub fn act(typed: &str, chosen: Option<&Entry>) -> Act {
    match chosen {
        Some(Entry {
            kind: Kind::AddHome,
            text,
        }) => Act::AddHome(text.clone()),
        Some(Entry {
            kind: Kind::TurnOn, ..
        }) => Act::TurnOn,
        Some(e) => Act::Search(e.text.clone()),
        None => Act::Search(typed.trim().to_owned()),
    }
}

/// The row to select first: none, always. Down arrow chooses the first.
pub fn initially_selected(_rows: &[Entry]) -> Option<usize> {
    None
}

/// Move the selection by `d`; from nothing, down goes to the first row and up to the
/// last. Past either end it goes back to nothing (the typed words).
pub fn step(sel: Option<usize>, d: isize, n: usize) -> Option<usize> {
    if n == 0 {
        return None;
    }
    match sel {
        None => Some(if d > 0 { 0 } else { n - 1 }),
        Some(i) => {
            let j = i as isize + d;
            (j >= 0 && (j as usize) < n).then_some(j as usize)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn inputs<'a>(typed: &'a str, rec: &'a [String], sug: &'a [String]) -> Inputs<'a> {
        Inputs {
            typed,
            recents: rec,
            suggestions: sug,
            own: &[],
            suggestions_on: true,
            filter_page: false,
            offer_add: true,
        }
    }

    #[test]
    fn football_and_return_searches_and_never_adds_a_category() {
        let rec = s(&[]);
        let sug = s(&["football highlights"]);
        let rows = entries(&inputs("football", &rec, &sug));
        // The category row exists but is last and nothing is selected for the person.
        assert_eq!(rows.last().map(|e| e.kind), Some(Kind::AddHome));
        assert_eq!(initially_selected(&rows), None);
        assert_eq!(act("football", None), Act::Search("football".into()));
        // Only choosing that row adds.
        assert_eq!(
            act("football", rows.last()),
            Act::AddHome("football".into())
        );
        assert_eq!(rows[0].kind, Kind::Suggestion);
    }

    #[test]
    fn empty_bar_lists_recents_only() {
        let rec = s(&["cats", "dogs"]);
        let rows = entries(&inputs("  ", &rec, &[]));
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|e| e.kind == Kind::Recent));
        assert!(entries(&inputs("", &[], &[])).is_empty());
    }

    #[test]
    fn suggestions_off_shows_own_matches_and_a_quiet_offer_last() {
        let own = s(&["Football Daily", "Cooking"]);
        let i = Inputs {
            suggestions_on: false,
            own: &own,
            offer_add: false,
            ..inputs("foot", &[], &[])
        };
        let rows = entries(&i);
        assert_eq!(rows[0].kind, Kind::Own);
        assert_eq!(rows.last().map(|e| e.kind), Some(Kind::TurnOn));
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn filter_pages_put_search_youtube_first() {
        let i = Inputs {
            filter_page: true,
            offer_add: false,
            ..inputs("jazz", &[], &[])
        };
        let rows = entries(&i);
        assert_eq!(rows[0].kind, Kind::SearchPage);
        assert_eq!(act("jazz", rows.first()), Act::Search("jazz".into()));
    }

    #[test]
    fn arrows_walk_the_list_and_return_to_the_typed_words() {
        assert_eq!(step(None, 1, 3), Some(0));
        assert_eq!(step(Some(0), -1, 3), None);
        assert_eq!(step(Some(2), 1, 3), None);
        assert_eq!(step(None, -1, 3), Some(2));
        assert_eq!(step(None, 1, 0), None);
    }

    #[test]
    fn rows_are_capped_and_not_repeated() {
        let rec = s(&["Cats", "cats"]);
        let sug: Vec<String> = (0..20).map(|n| format!("cats {n}")).collect();
        let rows = entries(&inputs("cats", &rec, &sug));
        assert!(rows.len() <= MAX_ROWS + 1);
        assert_eq!(
            rows.iter()
                .filter(|e| e.kind != Kind::AddHome && e.text.eq_ignore_ascii_case("cats"))
                .count(),
            1
        );
    }
}
