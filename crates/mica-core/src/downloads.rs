//! Download planning and validation rules (no I/O, no AppKit).

/// Size of one HTTP range chunk when fetching media (10 MiB).
pub const CHUNK_BYTES: u64 = 10 * 1024 * 1024;

/// Maximum UTF-8 byte length of a generated file name (stem + optional `.ext`).
const MAX_FILE_NAME_BYTES: usize = 200;

/// Lifecycle state of a download item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadState {
    Queued,
    Fetching,
    Joining,
    Done,
    Failed,
    Paused,
}

impl DownloadState {
    pub fn as_str(&self) -> &'static str {
        match self {
            DownloadState::Queued => "queued",
            DownloadState::Fetching => "fetching",
            DownloadState::Joining => "joining",
            DownloadState::Done => "done",
            DownloadState::Failed => "failed",
            DownloadState::Paused => "paused",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "queued" => Some(DownloadState::Queued),
            "fetching" => Some(DownloadState::Fetching),
            "joining" => Some(DownloadState::Joining),
            "done" => Some(DownloadState::Done),
            "failed" => Some(DownloadState::Failed),
            "paused" => Some(DownloadState::Paused),
            _ => None,
        }
    }
}

/// Errors produced by download checks.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DownloadError {
    #[error("incomplete part: got {actual} bytes, expected {expected}")]
    IncompletePart { actual: u64, expected: u64 },
    #[error("storage limit reached: {used} used + {next} next > {limit} limit")]
    StorageLimitReached { used: u64, next: u64, limit: u64 },
    #[error("invalid download state: {0}")]
    InvalidState(String),
}

/// Inclusive `(start, end)` HTTP `Range` bounds for the next chunk, capped at
/// [`CHUNK_BYTES`]. Returns `None` when `bytes_total == 0` or `bytes_done >= bytes_total`.
pub fn next_range(bytes_done: u64, bytes_total: u64) -> Option<(u64, u64)> {
    if bytes_total == 0 || bytes_done >= bytes_total {
        return None;
    }
    let end = bytes_done
        .saturating_add(CHUNK_BYTES)
        .saturating_sub(1)
        .min(bytes_total - 1);
    Some((bytes_done, end))
}

/// Maximum number of concurrent downloads allowed for the current power state.
pub fn max_concurrent(on_battery: bool) -> usize {
    if on_battery { 1 } else { 2 }
}

/// Verify that a downloaded part has the exact expected byte count.
pub fn verify_part_size(actual: u64, expected: u64) -> Result<(), DownloadError> {
    if actual == expected {
        Ok(())
    } else {
        Err(DownloadError::IncompletePart { actual, expected })
    }
}

/// Verify that adding `next` bytes to `used` bytes stays within `limit` (if set).
pub fn check_storage_limit(used: u64, next: u64, limit: Option<u64>) -> Result<(), DownloadError> {
    if let Some(limit) = limit
        && used.saturating_add(next) > limit
    {
        return Err(DownloadError::StorageLimitReached { used, next, limit });
    }
    Ok(())
}

/// Target vertical resolution cap (in pixels) for [`crate::settings::Quality`].
pub fn max_height_for_quality(q: crate::settings::Quality) -> u32 {
    match q {
        crate::settings::Quality::Auto | crate::settings::Quality::P1080 => 1080,
        crate::settings::Quality::P720 => 720,
        crate::settings::Quality::P480 => 480,
    }
}

/// Convert YouTube's upload date text (e.g. `"Oct 25, 2009"`, `"Premiered Mar 3, 2024"`,
/// or `"2024-12-01"`) to ISO 8601 UTC (`"YYYY-MM-DDT00:00:00Z"`).
pub fn iso8601_date(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Some((y, rest)) = trimmed.split_once('-')
        && let Some((m, d_rest)) = rest.split_once('-')
    {
        let d = d_rest.split(['T', ' ']).next()?;
        if let (Ok(y), Ok(m), Ok(d)) = (y.parse::<u16>(), m.parse::<u8>(), d.parse::<u8>())
            && (1900..=2100).contains(&y)
            && (1..=12).contains(&m)
            && (1..=31).contains(&d)
        {
            return Some(format!("{y:04}-{m:02}-{d:02}T00:00:00Z"));
        }
    }
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let tokens: Vec<&str> = trimmed
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .collect();
    for w in tokens.windows(3) {
        if let Some(m) = MONTHS.iter().position(|m| m.eq_ignore_ascii_case(w[0]))
            && let (Ok(d), Ok(y)) = (w[1].parse::<u8>(), w[2].parse::<u16>())
            && (1..=31).contains(&d)
            && (1900..=2100).contains(&y)
        {
            return Some(format!("{y:04}-{:02}-{d:02}T00:00:00Z", m + 1));
        }
    }
    None
}

/// Map a BCP-47 / ISO 639-1 YouTube language code (e.g. `"en"`, `"en-US"`) to an ISO 639-2
/// three-letter code for QuickTime `tx3g` subtitle tracks.
pub fn iso639_2_lang(code: &str) -> &'static str {
    let base = code
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match base.as_str() {
        "ar" => "ara",
        "cs" => "ces",
        "da" => "dan",
        "de" => "deu",
        "el" => "ell",
        "en" => "eng",
        "es" => "spa",
        "fi" => "fin",
        "fr" => "fra",
        "he" | "iw" => "heb",
        "hi" => "hin",
        "hu" => "hun",
        "id" | "in" => "ind",
        "it" => "ita",
        "ja" => "jpn",
        "ko" => "kor",
        "nl" => "nld",
        "no" | "nb" | "nn" => "nor",
        "pl" => "pol",
        "pt" => "por",
        "ro" => "ron",
        "ru" => "rus",
        "sv" => "swe",
        "th" => "tha",
        "tr" => "tur",
        "uk" => "ukr",
        "vi" => "vie",
        "zh" => "zho",
        _ => "und",
    }
}

fn is_bidi_or_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}' // soft hyphen
            | '\u{061C}' // Arabic letter mark
            | '\u{200B}'..='\u{200F}' // zero-width / LRM / RLM
            | '\u{202A}'..='\u{202E}' // bidi embedding / override
            | '\u{2060}'..='\u{206F}' // word joiner, bidi isolates, invisible ops
            | '\u{FEFF}' // BOM / zero-width no-break space
    )
}

fn is_forbidden_name_char(c: char) -> bool {
    c.is_control() || is_bidi_or_invisible(c) || matches!(c, '/' | '\\' | ':')
}

fn sanitize_fragment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending_space = false;
    for c in s.chars() {
        if is_forbidden_name_char(c) {
            continue;
        }
        if c.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_space = false;
        out.push(c);
    }
    out
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Produce a safe, single-component file name from a video `title` and extension `ext`.
///
/// Strips control characters, bidi/invisible characters, `/`, `\`, `:`, and leading dots;
/// collapses whitespace; defaults an empty stem to `"video"`; and caps the full name
/// (stem + `.ext`) at 200 UTF-8 bytes without splitting a character.
pub fn safe_file_name(title: &str, ext: &str) -> String {
    let clean_ext = sanitize_fragment(ext);
    let clean_ext = clean_ext.trim_matches(|c: char| c == '.' || c.is_whitespace());

    let suffix = if clean_ext.is_empty() {
        String::new()
    } else {
        format!(".{clean_ext}")
    };

    let raw_stem = sanitize_fragment(title);
    let trimmed_stem = raw_stem.trim_start_matches(|c: char| c == '.' || c.is_whitespace());
    let trimmed_stem = trimmed_stem.trim_end();

    let max_stem = MAX_FILE_NAME_BYTES.saturating_sub(suffix.len());
    let stem = truncate_utf8(trimmed_stem, max_stem).trim_end();
    let stem = if stem.is_empty() { "video" } else { stem };

    let mut name = String::with_capacity(stem.len() + suffix.len());
    name.push_str(stem);
    name.push_str(&suffix);
    if name.len() > MAX_FILE_NAME_BYTES {
        truncate_utf8(&name, MAX_FILE_NAME_BYTES).to_owned()
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trips() {
        let all = [
            (DownloadState::Queued, "queued"),
            (DownloadState::Fetching, "fetching"),
            (DownloadState::Joining, "joining"),
            (DownloadState::Done, "done"),
            (DownloadState::Failed, "failed"),
            (DownloadState::Paused, "paused"),
        ];
        for (state, text) in all {
            assert_eq!(state.as_str(), text);
            assert_eq!(DownloadState::parse(text), Some(state));
        }
        assert_eq!(DownloadState::parse("unknown"), None);
        assert_eq!(DownloadState::parse("Done"), None);
        assert_eq!(DownloadState::parse(""), None);
    }

    #[test]
    fn next_range_bounds() {
        assert_eq!(next_range(0, 0), None);
        assert_eq!(next_range(10, 0), None);
        assert_eq!(next_range(100, 100), None);
        assert_eq!(next_range(150, 100), None);

        assert_eq!(next_range(0, 1), Some((0, 0)));
        assert_eq!(next_range(0, 500), Some((0, 499)));
        assert_eq!(next_range(100, 500), Some((100, 499)));

        assert_eq!(next_range(0, CHUNK_BYTES), Some((0, CHUNK_BYTES - 1)));
        assert_eq!(next_range(0, CHUNK_BYTES + 1), Some((0, CHUNK_BYTES - 1)));
        assert_eq!(
            next_range(CHUNK_BYTES, CHUNK_BYTES + 1),
            Some((CHUNK_BYTES, CHUNK_BYTES))
        );
        assert_eq!(
            next_range(CHUNK_BYTES, CHUNK_BYTES * 3),
            Some((CHUNK_BYTES, CHUNK_BYTES * 2 - 1))
        );
    }

    #[test]
    fn next_range_near_u64_max() {
        let start = u64::MAX - 5;
        let total = u64::MAX;
        assert_eq!(next_range(start, total), Some((start, total - 1)));
    }

    #[test]
    fn max_concurrent_respects_battery() {
        assert_eq!(max_concurrent(true), 1);
        assert_eq!(max_concurrent(false), 2);
    }

    #[test]
    fn verify_part_size_checks_exact_match() {
        assert_eq!(verify_part_size(0, 0), Ok(()));
        assert_eq!(verify_part_size(4096, 4096), Ok(()));
        assert_eq!(
            verify_part_size(4095, 4096),
            Err(DownloadError::IncompletePart {
                actual: 4095,
                expected: 4096,
            })
        );
        assert_eq!(
            verify_part_size(5000, 4096),
            Err(DownloadError::IncompletePart {
                actual: 5000,
                expected: 4096,
            })
        );
    }

    #[test]
    fn check_storage_limit_enforces_cap() {
        assert_eq!(check_storage_limit(u64::MAX, u64::MAX, None), Ok(()));
        assert_eq!(check_storage_limit(50, 50, Some(100)), Ok(()));
        assert_eq!(
            check_storage_limit(50, 51, Some(100)),
            Err(DownloadError::StorageLimitReached {
                used: 50,
                next: 51,
                limit: 100,
            })
        );
        assert_eq!(
            check_storage_limit(u64::MAX, 1, Some(100)),
            Err(DownloadError::StorageLimitReached {
                used: u64::MAX,
                next: 1,
                limit: 100,
            })
        );
    }

    #[test]
    fn safe_file_name_sanitizes_and_defaults() {
        assert_eq!(safe_file_name("Hello World", "mp4"), "Hello World.mp4");
        assert_eq!(safe_file_name("  a/b\\c:d\t\n  e  ", ".mp4"), "abcd e.mp4");
        assert_eq!(safe_file_name("...hidden", "webm"), "hidden.webm");
        assert_eq!(safe_file_name("  ...  ", "mp4"), "video.mp4");
        assert_eq!(safe_file_name("", "mp4"), "video.mp4");
        assert_eq!(safe_file_name("///\\\\:::", "m4a"), "video.m4a");
        assert_eq!(safe_file_name("Only Title", ""), "Only Title");
        assert_eq!(
            safe_file_name("A\u{0000}B\u{202E}C\u{200B}D\u{FEFF}E\u{2066}F", "mp4"),
            "ABCDEF.mp4"
        );
    }

    #[test]
    fn safe_file_name_caps_utf8_bytes_cleanly() {
        let long_ascii = "a".repeat(300);
        let name = safe_file_name(&long_ascii, "mp4");
        assert!(name.len() <= MAX_FILE_NAME_BYTES);
        assert!(name.ends_with(".mp4"));
        assert_eq!(name.len(), MAX_FILE_NAME_BYTES);

        // 4-byte emoji characters must not be split mid-codepoint.
        let long_emoji = "🎬".repeat(80);
        let name = safe_file_name(&long_emoji, "webm");
        assert!(name.len() <= MAX_FILE_NAME_BYTES);
        assert!(name.ends_with(".webm"));
        // 200 - 5 (".webm") = 195 -> 48 * 4 = 192 bytes of emoji + 5 = 197.
        assert_eq!(name.len(), 197);
    }

    #[test]
    fn quality_date_and_language_helpers() {
        use crate::settings::Quality;
        assert_eq!(max_height_for_quality(Quality::Auto), 1080);
        assert_eq!(max_height_for_quality(Quality::P1080), 1080);
        assert_eq!(max_height_for_quality(Quality::P720), 720);
        assert_eq!(max_height_for_quality(Quality::P480), 480);

        assert_eq!(
            iso8601_date("Oct 25, 2009").as_deref(),
            Some("2009-10-25T00:00:00Z")
        );
        assert_eq!(
            iso8601_date("Premiered Mar 3, 2024").as_deref(),
            Some("2024-03-03T00:00:00Z")
        );
        assert_eq!(
            iso8601_date("2025-11-09").as_deref(),
            Some("2025-11-09T00:00:00Z")
        );
        assert_eq!(iso8601_date("unknown"), None);

        assert_eq!(iso639_2_lang("en"), "eng");
        assert_eq!(iso639_2_lang("en-US"), "eng");
        assert_eq!(iso639_2_lang("ja"), "jpn");
        assert_eq!(iso639_2_lang("zz"), "und");
    }
}
