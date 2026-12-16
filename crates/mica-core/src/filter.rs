//! The filter of the search bar on pages that list videos: every word typed must appear in
//! the title or the channel name, case and accents ignored.

fn fold(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

/// Whether a video with this title and channel stays on the page for `query`. An empty
/// query keeps everything.
pub fn matches(title: &str, channel: &str, query: &str) -> bool {
    let (t, c) = (fold(title), fold(channel));
    fold(query)
        .split_whitespace()
        .all(|w| t.contains(w) || c.contains(w))
}

/// Indexes of the entries that stay, in order.
pub fn keep<'a>(entries: impl Iterator<Item = (&'a str, &'a str)>, query: &str) -> Vec<usize> {
    entries
        .enumerate()
        .filter(|(_, (t, c))| matches(t, c, query))
        .map(|(i, _)| i)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_must_match_title_or_channel() {
        assert!(matches("Football highlights", "Sky Sports", "football sky"));
        assert!(matches("Café tour", "Ana", "CAFE"));
        assert!(!matches("Football highlights", "Sky Sports", "tennis"));
        assert!(matches("anything", "anyone", "   "));
    }

    #[test]
    fn keep_returns_the_positions() {
        let v = [("a cat", "x"), ("a dog", "y"), ("cat dog", "z")];
        assert_eq!(keep(v.iter().copied(), "cat"), vec![0, 2]);
        assert!(keep(v.iter().copied(), "bird").is_empty());
    }
}
