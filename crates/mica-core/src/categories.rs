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
}
