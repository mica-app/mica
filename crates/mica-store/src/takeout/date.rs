//! The date of a Takeout entry. The HTML writes it in the language of the account
//! ("Nov 5, 2023, 10:23:45 PM IST", "05.11.2023, 22:23:45 MEZ", "2023年11月5日 22:23:45 JST",
//! Hindi month names, native digits), so it is read by shape: the numbers, the time with its
//! colons, am/pm, and a month name when there is one. The time zone is ignored (at most a
//! day of error, which taste does not feel). `None` when it cannot be read.

const MIN_YEAR: i64 = 2005;

/// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn valid(y: i64, m: i64, d: i64, h: i64, mi: i64, s: i64) -> Option<i64> {
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let dim = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(MIN_YEAR..=2100).contains(&y)
        || !(1..=12).contains(&m)
        || !(1..=dim[(m - 1) as usize]).contains(&d)
        || !(0..24).contains(&h)
        || !(0..60).contains(&mi)
        || !(0..61).contains(&s)
    {
        return None;
    }
    Some(((days_from_civil(y, m, d) * 24 + h) * 60 + mi) * 60_000 + s * 1000)
}

/// `2023-11-05T16:53:45.123Z` as unix milliseconds.
pub fn iso(s: &str) -> Option<i64> {
    let b = s.trim().as_bytes();
    let n = |a: usize, z: usize| -> Option<i64> {
        let t = b.get(a..z)?;
        t.iter()
            .all(u8::is_ascii_digit)
            .then(|| t.iter().fold(0i64, |v, d| v * 10 + i64::from(d - b'0')))
    };
    if b.len() < 19 || !matches!(b[10], b'T' | b't' | b' ') {
        return None;
    }
    let ms = if b.get(19) == Some(&b'.') {
        let digits: Vec<u8> = b[20..]
            .iter()
            .copied()
            .take_while(u8::is_ascii_digit)
            .take(3)
            .collect();
        let mut v = digits
            .iter()
            .fold(0i64, |v, d| v * 10 + i64::from(d - b'0'));
        for _ in digits.len()..3 {
            v *= 10;
        }
        v
    } else {
        0
    };
    let t = valid(
        n(0, 4)?,
        n(5, 7)?,
        n(8, 10)?,
        n(11, 13)?,
        n(14, 16)?,
        n(17, 19)?,
    )?;
    Some(t + ms)
}

/// A decimal digit in any common script (Devanagari, Arabic-Indic, Tamil, fullwidth...).
fn digit(c: char) -> Option<i64> {
    if let Some(d) = c.to_digit(10) {
        return Some(i64::from(d));
    }
    const ZEROS: [u32; 12] = [
        0x0660, 0x06F0, 0x0966, 0x09E6, 0x0A66, 0x0AE6, 0x0B66, 0x0BE6, 0x0C66, 0x0CE6, 0x0D66,
        0xFF10,
    ];
    let c = c as u32;
    ZEROS
        .iter()
        .find(|z| (**z..**z + 10).contains(&c))
        .map(|z| i64::from(c - z))
}

fn fold(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ç' => 'c',
        c => c,
    }
}

/// A month from the start of a word: Latin languages by their first letters (longest
/// match wins: "juil" is July, "jun" June), and some Hindi and Tamil names.
fn month_name(word: &str) -> Option<i64> {
    let lw = word.to_lowercase();
    const OTHER: [(&str, i64); 25] = [
        ("जन", 1),
        ("फ़र", 2),
        ("फर", 2),
        ("मार", 3),
        ("अप्र", 4),
        ("मई", 5),
        ("जून", 6),
        ("जुल", 7),
        ("अग", 8),
        ("सित", 9),
        ("अक्", 10),
        ("नव", 11),
        ("दिस", 12),
        ("ஜன", 1),
        ("பிப்", 2),
        ("மார்", 3),
        ("ஏப்", 4),
        ("மே", 5),
        ("ஜூன்", 6),
        ("ஜூலை", 7),
        ("ஆக", 8),
        ("செப்", 9),
        ("அக்", 10),
        ("நவ", 11),
        ("டிச", 12),
    ];
    if let Some((_, m)) = OTHER.iter().find(|(p, _)| lw.starts_with(p)) {
        return Some(*m);
    }
    let w: String = lw.chars().map(fold).filter(|c| c.is_alphabetic()).collect();
    const LATIN: [(&str, i64); 38] = [
        ("jan", 1),
        ("ene", 1),
        ("gen", 1),
        ("feb", 2),
        ("fev", 2),
        ("lut", 2),
        ("mar", 3),
        ("mrt", 3),
        ("apr", 4),
        ("abr", 4),
        ("avr", 4),
        ("mai", 5),
        ("may", 5),
        ("mei", 5),
        ("mag", 5),
        ("maj", 5),
        ("juil", 7),
        ("jun", 6),
        ("jui", 6),
        ("giu", 6),
        ("jul", 7),
        ("lug", 7),
        ("aug", 8),
        ("ago", 8),
        ("aou", 8),
        ("sep", 9),
        ("set", 9),
        ("okt", 10),
        ("oct", 10),
        ("out", 10),
        ("ott", 10),
        ("nov", 11),
        ("dec", 12),
        ("dez", 12),
        ("dic", 12),
        ("des", 12),
        ("gru", 12),
        ("sty", 1),
    ];
    LATIN
        .iter()
        .filter(|(p, _)| w.starts_with(p))
        .max_by_key(|(p, _)| p.len())
        .map(|(_, m)| *m)
}

fn is_mark(c: char) -> bool {
    let u = c as u32;
    (0x0300..=0x036F).contains(&u)
        || (0x0900..=0x0DFF).contains(&u)
        || (0x064B..=0x065F).contains(&u)
}

/// The first `H:MM` or `H:MM:SS`: (hour, minute, second, start, end) in `chars`.
fn find_time(chars: &[char]) -> Option<(i64, i64, i64, usize, usize)> {
    let mut i = 0;
    while i < chars.len() {
        if digit(chars[i]).is_none() {
            i += 1;
            continue;
        }
        let mut parts: Vec<(i64, usize)> = vec![];
        let mut j = i;
        loop {
            let (mut v, mut k) = (0i64, j);
            while k < chars.len() && k - j < 4 {
                let Some(d) = digit(chars[k]) else { break };
                v = v * 10 + d;
                k += 1;
            }
            parts.push((v, k - j));
            j = k;
            if parts.len() < 3
                && j + 1 < chars.len()
                && chars[j] == ':'
                && digit(chars[j + 1]).is_some()
            {
                j += 1;
            } else {
                break;
            }
        }
        if parts.len() >= 2 && parts[0].1 <= 2 && parts[1].1 == 2 {
            return Some((
                parts[0].0,
                parts[1].0,
                parts.get(2).map_or(0, |p| p.0),
                i,
                j,
            ));
        }
        i = j.max(i + 1);
    }
    None
}

/// The date and time of an entry as unix milliseconds, or `None` if the text is not one.
pub fn localized(text: &str) -> Option<i64> {
    let text = text.trim();
    let cjk = text.contains('年') || text.contains('月');
    let low = text.to_lowercase();
    let has = |l: &[&str]| l.iter().any(|m| low.contains(m));
    let pm = has(&[
        "pm",
        "p.m",
        "p. m",
        "下午",
        "오후",
        "午後",
        "अपराह्न",
        "பிற்பகல்",
    ]);
    let am = has(&[
        "am",
        "a.m",
        "a. m",
        "上午",
        "오전",
        "午前",
        "पूर्वाह्न",
        "முற்பகல்",
    ]);
    let chars: Vec<char> = text.chars().collect();
    let (mut h, mi, s, a, z) = find_time(&chars)?;
    if pm && h < 12 {
        h += 12;
    } else if am && !pm && h == 12 {
        h = 0;
    }
    let rest: Vec<char> = chars[..a].iter().chain(&chars[z..]).copied().collect();
    let mut nums: Vec<(i64, usize)> = vec![];
    let mut month: Option<i64> = None;
    let mut num: Option<(i64, usize)> = None;
    let mut word = String::new();
    fn end(
        nums: &mut Vec<(i64, usize)>,
        month: &mut Option<i64>,
        num: &mut Option<(i64, usize)>,
        word: &mut String,
    ) {
        if let Some(n) = num.take() {
            nums.push(n);
        }
        if !word.is_empty() {
            if month.is_none() {
                *month = month_name(word);
            }
            word.clear();
        }
    }
    for c in rest {
        if let Some(d) = digit(c) {
            if !word.is_empty() {
                end(&mut nums, &mut month, &mut num, &mut word);
            }
            let (v, n) = num.unwrap_or((0, 0));
            num = Some((v * 10 + d, n + 1));
        } else if c.is_alphabetic() || is_mark(c) {
            if num.is_some() {
                end(&mut nums, &mut month, &mut num, &mut word);
            }
            word.push(c);
        } else {
            end(&mut nums, &mut month, &mut num, &mut word);
        }
    }
    end(&mut nums, &mut month, &mut num, &mut word);
    let yi = nums
        .iter()
        .position(|(v, n)| *n == 4 && (MIN_YEAR..=2100).contains(v))?;
    let y = nums[yi].0;
    let small: Vec<i64> = nums
        .iter()
        .enumerate()
        .filter(|(i, (_, n))| *i != yi && *n <= 2)
        .map(|(_, (v, _))| *v)
        .collect();
    let (m, d) = match (month, small.as_slice()) {
        (Some(m), [d, ..]) => (m, *d),
        (None, [a, b, ..]) => {
            if yi == 0 || cjk {
                (*a, *b)
            } else if *a > 12 {
                (*b, *a)
            } else if *b > 12 || pm || am {
                (*a, *b)
            } else {
                (*b, *a)
            }
        }
        _ => return None,
    };
    valid(y, m, d, h, mi, s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i64, m: i64, d: i64, h: i64, mi: i64, s: i64) -> i64 {
        valid(y, m, d, h, mi, s).unwrap()
    }

    #[test]
    fn the_common_forms_read_the_same_moment() {
        let want = at(2023, 11, 5, 22, 23, 45);
        for t in [
            "Nov 5, 2023, 10:23:45 PM IST",
            "5 Nov 2023, 22:23:45 IST",
            "05.11.2023, 22:23:45 MEZ",
            "5 nov 2023, 22:23:45 CET",
            "5 nov. 2023, 22:23:45 CET",
            "2023-11-05, 22:23:45 JST",
            "2023年11月5日 22:23:45 JST",
            "2023. 11. 5. 오후 10:23:45",
            "5 नव॰ 2023, 10:23:45 pm IST",
            "५ नव॰ २०२३, १०:२३:४५ pm IST",
            "5 de nov. de 2023, 22:23:45 GMT-3",
            "5 Nov 2023, 10:23:45 pm",
            "11/5/2023, 10:23:45 PM",
            "5. Nov. 2023, 22:23:45 MEZ",
        ] {
            assert_eq!(localized(t), Some(want), "{t}");
        }
    }

    #[test]
    fn the_twelve_hour_clock_and_unreadable_text() {
        assert_eq!(
            localized("Jan 1, 2024, 12:05:00 AM IST"),
            Some(at(2024, 1, 1, 0, 5, 0))
        );
        assert_eq!(
            localized("Jan 1, 2024, 12:05:00 PM IST"),
            Some(at(2024, 1, 1, 12, 5, 0))
        );
        assert_eq!(localized("sometime last week"), None);
        assert_eq!(localized("Feb 30, 2024, 10:00:00 AM"), None);
        assert_eq!(localized("Nov 5, 1969, 10:00:00 AM"), None);
        assert_eq!(localized(""), None);
    }

    #[test]
    fn iso_with_milliseconds() {
        assert_eq!(
            iso("2023-11-05T16:53:45.123Z"),
            Some(at(2023, 11, 5, 16, 53, 45) + 123)
        );
        assert_eq!(
            iso("2023-11-05T16:53:45Z"),
            Some(at(2023, 11, 5, 16, 53, 45))
        );
        assert_eq!(iso("nope"), None);
    }
}
