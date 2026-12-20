//! YouTube's search `params` ("sp"): a tiny protobuf in base64 holding the sort order and
//! the upload date, type and duration filters, the same values youtube.com sends.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Relevance,
    Date,
    Views,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadDate {
    Hour,
    Today,
    Week,
    Month,
    Year,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Duration {
    Under4,
    From4To20,
    Over20,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Video,
    Channel,
    Playlist,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub sort: Sort,
    pub date: Option<UploadDate>,
    pub duration: Option<Duration>,
    pub kind: Option<Kind>,
}

impl SearchOptions {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The `params` value, or `None` when nothing differs from a plain search.
    pub fn params(&self) -> Option<String> {
        if self.is_default() {
            return None;
        }
        let mut filters = vec![];
        if let Some(d) = self.date {
            filters.extend([0x08, d as u8 + 1]);
        }
        if let Some(k) = self.kind {
            filters.extend([0x10, k as u8 + 1]);
        }
        if let Some(d) = self.duration {
            // YouTube numbers 4-20 minutes 3 and over 20 minutes 2.
            let n = match d {
                Duration::Under4 => 1,
                Duration::Over20 => 2,
                Duration::From4To20 => 3,
            };
            filters.extend([0x18, n]);
        }
        let mut out = vec![];
        if self.sort != Sort::Relevance {
            out.extend([0x08, self.sort as u8 + 1]);
        }
        if !filters.is_empty() {
            out.push(0x12);
            out.push(filters.len() as u8);
            out.extend(filters);
        }
        Some(base64(&out))
    }
}

fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(o: SearchOptions) -> Option<String> {
        o.params()
    }

    #[test]
    fn matches_the_values_youtube_sends() {
        assert_eq!(p(SearchOptions::default()), None);
        let kind = |k| SearchOptions {
            kind: Some(k),
            ..Default::default()
        };
        assert_eq!(p(kind(Kind::Video)).unwrap(), "EgIQAQ==");
        assert_eq!(p(kind(Kind::Channel)).unwrap(), "EgIQAg==");
        assert_eq!(p(kind(Kind::Playlist)).unwrap(), "EgIQAw==");
        let sort = |s| SearchOptions {
            sort: s,
            ..Default::default()
        };
        assert_eq!(p(sort(Sort::Date)).unwrap(), "CAI=");
        assert_eq!(p(sort(Sort::Views)).unwrap(), "CAM=");
        let date = |d| SearchOptions {
            date: Some(d),
            ..Default::default()
        };
        assert_eq!(p(date(UploadDate::Hour)).unwrap(), "EgIIAQ==");
        assert_eq!(p(date(UploadDate::Year)).unwrap(), "EgIIBQ==");
        let dur = |d| SearchOptions {
            duration: Some(d),
            ..Default::default()
        };
        assert_eq!(p(dur(Duration::Under4)).unwrap(), "EgIYAQ==");
        assert_eq!(p(dur(Duration::Over20)).unwrap(), "EgIYAg==");
        assert_eq!(p(dur(Duration::From4To20)).unwrap(), "EgIYAw==");
    }

    #[test]
    fn combines_sort_with_filters() {
        let o = SearchOptions {
            sort: Sort::Date,
            kind: Some(Kind::Video),
            ..Default::default()
        };
        assert_eq!(o.params().unwrap(), "CAISAhAB");
    }
}
