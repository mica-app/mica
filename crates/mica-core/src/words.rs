//! Word filters: a video whose title has one of the person's words or phrases is hidden.
//! The list is stored as one entry per line; matching ignores case and punctuation and
//! only counts whole words ("ham" does not hide "hamster").

/// The non-empty, trimmed lines of a stored list, without repeats (ignoring case).
pub fn lines(text: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && seen.insert(l.to_lowercase()))
        .map(String::from)
        .collect()
}

/// Add `line` to a stored list, or take it out when it is already there.
pub fn toggled(text: &str, line: &str, on: bool) -> String {
    let mut all = lines(text);
    all.retain(|l| !l.eq_ignore_ascii_case(line));
    if on {
        all.push(line.to_owned());
    }
    all.join("\n")
}

fn tokens(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The parsed list; empty means nothing is hidden.
#[derive(Debug, Default, Clone)]
pub struct Filter(Vec<Vec<String>>);

impl Filter {
    pub fn parse(text: &str) -> Self {
        Filter(
            lines(text)
                .iter()
                .map(|l| tokens(l))
                .filter(|t| !t.is_empty())
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether the title has any entry as whole words, in order.
    pub fn hides(&self, title: &str) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let t = tokens(title);
        self.0
            .iter()
            .any(|p| t.windows(p.len()).any(|w| w == p.as_slice()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_list_hides_nothing() {
        assert!(!Filter::parse("").hides("anything"));
        assert!(!Filter::parse("  \n\n").hides("anything"));
    }

    #[test]
    fn whole_words_only_and_case_insensitive() {
        let f = Filter::parse("Ham\nreact to");
        assert!(f.hides("I ate HAM today"));
        assert!(!f.hides("A hamster"));
        assert!(f.hides("Streamers React To this, live!"));
        assert!(!f.hides("react quickly to it"));
        assert!(f.hides("ham-sandwich"));
    }

    #[test]
    fn lines_trim_and_drop_repeats() {
        assert_eq!(lines(" a \nA\n\nb "), ["a", "b"]);
    }

    #[test]
    fn toggled_adds_and_removes() {
        let on = toggled("a", "B", true);
        assert_eq!(on, "a\nB");
        assert_eq!(toggled(&on, "b", false), "a");
        assert_eq!(toggled(&on, "b", true), "a\nb");
    }
}
