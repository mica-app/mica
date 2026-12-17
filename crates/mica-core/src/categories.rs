//! The categories of Home: rows the person chose, in order. Each is a search for its name.
//! Stored as one comma-separated setting (`home_categories`); names never contain commas.

/// What a new Mac starts with.
pub const DEFAULT: &str = "Music,Gaming,News,Sports,Live";
pub const MAX: usize = 20;
const MAX_NAME: usize = 40;

/// A name fit to store: trimmed, spaces collapsed, no commas or control characters, at
/// most 40 characters. `None` if nothing is left.
pub fn clean(name: &str) -> Option<String> {
    let s: String = name
        .chars()
        .filter(|c| *c != ',')
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let s: String = s.chars().take(MAX_NAME).collect();
    let s = s.trim().to_owned();
    (!s.is_empty()).then_some(s)
}

/// The stored list: cleaned, each name once (case ignored), at most [`MAX`].
pub fn parse(csv: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in csv.split(',').filter_map(clean) {
        if out.len() < MAX && !out.iter().any(|o| o.eq_ignore_ascii_case(&n)) {
            out.push(n);
        }
    }
    out
}

pub fn join(list: &[String]) -> String {
    list.join(",")
}

pub fn sanitize(csv: &str) -> String {
    join(&parse(csv))
}

/// Add `name` at the end. `Ok(name as stored)` whether it was new or already there; `Err`
/// with the line to show when the list is full or the name is empty.
pub fn add(list: &mut Vec<String>, name: &str) -> Result<String, &'static str> {
    let n = clean(name).ok_or("Type a name for the category.")?;
    if let Some(have) = list.iter().find(|o| o.eq_ignore_ascii_case(&n)) {
        return Ok(have.clone());
    }
    if list.len() >= MAX {
        return Err("Home has 20 categories. Remove one to add another.");
    }
    list.push(n.clone());
    Ok(n)
}

/// Move `name` by `delta` places; names not in the list and moves past an end change nothing.
pub fn move_by(list: &mut [String], name: &str, delta: i32) {
    let Some(i) = list.iter().position(|o| o == name) else {
        return;
    };
    let j = i as i32 + delta;
    if j >= 0 && (j as usize) < list.len() {
        list.swap(i, j as usize);
    }
}

/// Names offered as one-click additions.
pub const QUICK: [&str; 6] = ["Football", "Cricket", "Cooking", "Gaming", "Cars", "Comedy"];

/// The rows Home shows: the list without the ones turned off, in order.
pub fn active(list: &[String], off: &[String]) -> Vec<String> {
    list.iter()
        .filter(|n| !off.iter().any(|o| o.eq_ignore_ascii_case(n)))
        .cloned()
        .collect()
}

/// Turn a category off or on; `off` keeps only names that are in `list`.
pub fn set_off(list: &[String], off: &mut Vec<String>, name: &str, is_off: bool) {
    off.retain(|o| !o.eq_ignore_ascii_case(name) && list.iter().any(|l| l == o));
    if is_off && list.iter().any(|l| l == name) {
        off.push(name.to_owned());
    }
}

/// Whether `name` is in `list`, ignoring case.
pub fn has(list: &[String], name: &str) -> bool {
    list.iter().any(|o| o.eq_ignore_ascii_case(name))
}

/// Add `name` to a mark list (favourite, keep, never) or take it out; true when it is now in.
pub fn toggle(marks: &mut Vec<String>, name: &str) -> bool {
    if has(marks, name) {
        marks.retain(|o| !o.eq_ignore_ascii_case(name));
        false
    } else {
        marks.push(name.to_owned());
        true
    }
}

/// Mark `name` as favourite and move it to the top of `list`, or unmark it (it stays
/// where it is). True when it is now a favourite.
pub fn toggle_favourite(list: &mut Vec<String>, fav: &mut Vec<String>, name: &str) -> bool {
    let now = toggle(fav, name);
    if now && let Some(i) = list.iter().position(|o| o == name) {
        let n = list.remove(i);
        list.insert(0, n);
    }
    now
}

/// Never show `name` again: out of the list and every mark, into `never`. Returns where it
/// was in the list, for Undo.
pub fn never(
    list: &mut Vec<String>,
    marks: [&mut Vec<String>; 3],
    never: &mut Vec<String>,
    name: &str,
) -> Option<usize> {
    for m in marks {
        m.retain(|o| !o.eq_ignore_ascii_case(name));
    }
    let at = list.iter().position(|o| o.eq_ignore_ascii_case(name));
    list.retain(|o| !o.eq_ignore_ascii_case(name));
    if !has(never, name) {
        never.push(name.to_owned());
    }
    at
}

/// Take `name` out; returns where it was, for Undo.
pub fn remove(list: &mut Vec<String>, name: &str) -> Option<usize> {
    let i = list.iter().position(|o| o == name)?;
    list.remove(i);
    Some(i)
}

/// Put `name` back at `index` (or at the end), unless it is there or the list is full.
pub fn insert_at(list: &mut Vec<String>, name: &str, index: usize) {
    if list.len() < MAX && !list.iter().any(|o| o.eq_ignore_ascii_case(name)) {
        list.insert(index.min(list.len()), name.to_owned());
    }
}

/// Move the entry at `from` so it ends at `to` (a drag).
pub fn move_to(list: &mut Vec<String>, from: usize, to: usize) {
    if from < list.len() && to < list.len() && from != to {
        let n = list.remove(from);
        list.insert(to, n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_cleaned_and_unique() {
        assert_eq!(
            parse("Music, music ,, Football\t\tleague"),
            ["Music", "Football league"]
        );
        assert_eq!(clean(" a,b "), Some("ab".into()));
        assert_eq!(clean("   "), None);
        assert_eq!(clean(&"x".repeat(90)).map(|s| s.len()), Some(40));
    }

    #[test]
    fn adding_twice_shows_the_existing_one_and_the_list_has_a_limit() {
        let mut l = parse(DEFAULT);
        assert_eq!(add(&mut l, "football"), Ok("football".into()));
        assert_eq!(add(&mut l, "FOOTBALL"), Ok("football".into()));
        assert_eq!(l.len(), 6);
        for i in 0..30 {
            let _ = add(&mut l, &format!("c{i}"));
        }
        assert_eq!(l.len(), MAX);
        assert!(add(&mut l, "one more").is_err());
        assert!(add(&mut l, " ").is_err());
    }

    #[test]
    fn moving_stays_inside_the_list() {
        let mut l = parse("A,B,C");
        move_by(&mut l, "A", -1);
        move_by(&mut l, "A", 1);
        assert_eq!(l, ["B", "A", "C"]);
        move_by(&mut l, "nope", 1);
        assert_eq!(l, ["B", "A", "C"]);
    }

    #[test]
    fn favourites_go_first_and_never_wins_over_every_mark() {
        let mut l = parse("A,B,C");
        let mut fav = Vec::new();
        assert!(toggle_favourite(&mut l, &mut fav, "C"));
        assert_eq!(l, ["C", "A", "B"]);
        assert!(!toggle_favourite(&mut l, &mut fav, "C"));
        assert_eq!(l, ["C", "A", "B"], "unmarking leaves the place");
        let (mut off, mut keep, mut nv) = (vec!["B".to_owned()], vec!["B".to_owned()], Vec::new());
        assert!(toggle_favourite(&mut l, &mut fav, "B"));
        let at = never(&mut l, [&mut fav, &mut off, &mut keep], &mut nv, "b");
        assert_eq!(at, Some(0));
        assert_eq!(l, ["C", "A"]);
        assert!(fav.is_empty() && off.is_empty() && keep.is_empty());
        assert_eq!(nv, ["b"]);
        assert!(has(&nv, "B"));
        assert!(!toggle(&mut nv, "B") && nv.is_empty());
    }

    #[test]
    fn off_remove_undo_and_drag_keep_the_list_consistent() {
        let mut l = parse("A,B,C,D");
        let mut off = Vec::new();
        set_off(&l, &mut off, "B", true);
        assert_eq!(active(&l, &off), ["A", "C", "D"]);
        set_off(&l, &mut off, "B", false);
        assert!(off.is_empty());
        set_off(&l, &mut off, "C", true);
        let at = remove(&mut l, "C").expect("was there");
        set_off(&l, &mut off, "C", false);
        assert!(off.is_empty(), "an off name that is gone is dropped");
        insert_at(&mut l, "C", at);
        assert_eq!(l, ["A", "B", "C", "D"]);
        insert_at(&mut l, "c", 0);
        assert_eq!(l.len(), 4, "no second copy");
        move_to(&mut l, 0, 2);
        assert_eq!(l, ["B", "C", "A", "D"]);
        move_to(&mut l, 3, 9);
        assert_eq!(l, ["B", "C", "A", "D"]);
    }
}
