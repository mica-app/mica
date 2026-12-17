//! One HLS audio segment: raw ADTS AAC behind an ID3 tag whose PRIV frame carries the
//! segment's first timestamp (`com.apple.streaming.transportStreamTimestamp`, 90 kHz).
//! The bytes come from the network: every length is checked, nothing is trusted, and a
//! segment that does not match the one form Mica plays is refused as a whole.

use std::ops::Range;

/// Largest segment taken in (the caller caps the download at the same size).
pub const MAX_SEGMENT: usize = 4 * 1024 * 1024;
/// Most frames in one segment: 4096 frames are 95 s at 44.1 kHz.
pub const MAX_FRAMES: usize = 4096;
const MAX_ID3: usize = 4096;
const OWNER: &[u8] = b"com.apple.streaming.transportStreamTimestamp";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AdtsError {
    #[error("segment too large")]
    TooLarge,
    #[error("no ID3 tag with a timestamp")]
    NoTimestamp,
    #[error("bad ID3 tag")]
    BadId3,
    #[error("bad ADTS frame at byte {0}")]
    BadFrame(usize),
    #[error("not AAC-LC stereo or mono at 44.1 or 48 kHz")]
    Unsupported,
    #[error("frames change format inside the segment")]
    Mixed,
    #[error("no frames")]
    Empty,
    #[error("too many frames")]
    TooMany,
}

/// A parsed segment. `frames` are the byte ranges of the raw AAC payloads (ADTS header
/// removed), in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    /// First timestamp in 90 kHz ticks (33 bits).
    pub start_90k: u64,
    pub rate: u32,
    pub channels: u8,
    pub frames: Vec<Range<usize>>,
}

impl Segment {
    /// The two-byte AudioSpecificConfig (AAC-LC) the decoder wants as its cookie.
    pub fn config(&self) -> [u8; 2] {
        let idx: u16 = if self.rate == 48_000 { 3 } else { 4 };
        let v = (2u16 << 11) | (idx << 7) | (u16::from(self.channels) << 3);
        v.to_be_bytes()
    }

    pub fn start_secs(&self) -> f64 {
        self.start_90k as f64 / 90_000.0
    }

    /// Seconds of sound in the segment (1024 samples per frame).
    pub fn secs(&self) -> f64 {
        self.frames.len() as f64 * 1024.0 / f64::from(self.rate)
    }
}

fn syncsafe(b: &[u8]) -> Option<usize> {
    if b.len() < 4 || b.iter().any(|x| x & 0x80 != 0) {
        return None;
    }
    Some(b.iter().fold(0usize, |a, x| (a << 7) | usize::from(*x)))
}

/// The timestamp out of the ID3 tag at the start; returns it and the tag's total length.
fn id3(b: &[u8]) -> Result<(u64, usize), AdtsError> {
    if b.len() < 10 || &b[..3] != b"ID3" {
        return Err(AdtsError::NoTimestamp);
    }
    let (major, flags) = (b[3], b[5]);
    if !(3..=4).contains(&major) || flags & 0x1f != 0 {
        return Err(AdtsError::BadId3);
    }
    let size = syncsafe(&b[6..10]).ok_or(AdtsError::BadId3)?;
    if size > MAX_ID3 || 10 + size > b.len() {
        return Err(AdtsError::BadId3);
    }
    // Extended header and footer are not used by the packager.
    if flags & 0x40 != 0 || flags & 0x10 != 0 {
        return Err(AdtsError::BadId3);
    }
    let body = &b[10..10 + size];
    let mut p = 0;
    let mut found = None;
    while p + 10 <= body.len() {
        let id = &body[p..p + 4];
        if id == [0; 4] {
            break;
        }
        let n = if major == 4 {
            syncsafe(&body[p + 4..p + 8])
        } else {
            Some(u32::from_be_bytes([body[p + 4], body[p + 5], body[p + 6], body[p + 7]]) as usize)
        }
        .ok_or(AdtsError::BadId3)?;
        let start = p + 10;
        let end = start
            .checked_add(n)
            .filter(|e| *e <= body.len())
            .ok_or(AdtsError::BadId3)?;
        if id == b"PRIV" {
            let d = &body[start..end];
            if let Some(rest) = d.strip_prefix(OWNER)
                && let Some(ts) = rest.strip_prefix(&[0])
            {
                let t: [u8; 8] = ts.try_into().map_err(|_| AdtsError::BadId3)?;
                let v = u64::from_be_bytes(t);
                if v >= 1 << 33 {
                    return Err(AdtsError::BadId3);
                }
                found = Some(v);
            }
        }
        p = end;
    }
    Ok((found.ok_or(AdtsError::NoTimestamp)?, 10 + size))
}

pub fn parse(b: &[u8]) -> Result<Segment, AdtsError> {
    if b.len() > MAX_SEGMENT {
        return Err(AdtsError::TooLarge);
    }
    let (start_90k, mut p) = id3(b)?;
    let mut frames = Vec::new();
    let mut format: Option<(u32, u8)> = None;
    while p < b.len() {
        if frames.len() >= MAX_FRAMES {
            return Err(AdtsError::TooMany);
        }
        let h = b.get(p..p + 7).ok_or(AdtsError::BadFrame(p))?;
        // 12 bits of sync, layer 0.
        if h[0] != 0xff || h[1] & 0xf6 != 0xf0 {
            return Err(AdtsError::BadFrame(p));
        }
        let no_crc = h[1] & 1 == 1;
        let profile = h[2] >> 6;
        let idx = (h[2] >> 2) & 0xf;
        let ch = ((h[2] & 1) << 2) | (h[3] >> 6);
        let len = (usize::from(h[3] & 3) << 11) | (usize::from(h[4]) << 3) | usize::from(h[5] >> 5);
        let head = if no_crc { 7 } else { 9 };
        if len < head || p + len > b.len() {
            return Err(AdtsError::BadFrame(p));
        }
        let rate = match idx {
            3 => 48_000,
            4 => 44_100,
            _ => return Err(AdtsError::Unsupported),
        };
        if profile != 1 || !(1..=2).contains(&ch) {
            return Err(AdtsError::Unsupported);
        }
        match format {
            None => format = Some((rate, ch)),
            Some(f) if f != (rate, ch) => return Err(AdtsError::Mixed),
            Some(_) => {}
        }
        // One raw data block per frame: the packager writes no more.
        if h[6] & 3 != 0 {
            return Err(AdtsError::Unsupported);
        }
        frames.push(p + head..p + len);
        p += len;
    }
    let (rate, channels) = format.ok_or(AdtsError::Empty)?;
    Ok(Segment {
        start_90k,
        rate,
        channels,
        frames,
    })
}

/// The ID3 tag the packager puts in front of each segment, carrying its first timestamp
/// (90 kHz). Used to build test segments out of raw ADTS.
pub fn id3_tag(ts: u64) -> Vec<u8> {
    let mut tag = Vec::new();
    tag.extend_from_slice(b"PRIV");
    let mut body = OWNER.to_vec();
    body.push(0);
    body.extend_from_slice(&ts.to_be_bytes());
    tag.extend_from_slice(&(body.len() as u32).to_be_bytes());
    tag.extend_from_slice(&[0, 0]);
    tag.extend_from_slice(&body);
    let n = tag.len();
    let mut out = b"ID3\x03\x00\x00".to_vec();
    out.extend_from_slice(&[
        ((n >> 21) & 0x7f) as u8,
        ((n >> 14) & 0x7f) as u8,
        ((n >> 7) & 0x7f) as u8,
        (n & 0x7f) as u8,
    ]);
    out.extend_from_slice(&tag);
    out
}

/// Raw ADTS bytes with the timestamp tag in front.
pub fn with_timestamp(ts: u64, adts: &[u8]) -> Vec<u8> {
    let mut v = id3_tag(ts);
    v.extend_from_slice(adts);
    v
}

#[cfg(test)]
pub(crate) fn test_segment(ts: u64, frames: usize, idx: u8, ch: u8) -> Vec<u8> {
    let mut out = id3_tag(ts);
    for _ in 0..frames {
        let len = 7 + 5;
        out.extend_from_slice(&[
            0xff,
            0xf1,
            (1 << 6) | (idx << 2) | (ch >> 2),
            ((ch & 3) << 6) | ((len >> 11) as u8 & 3),
            (len >> 3) as u8,
            ((len & 7) << 5) as u8 | 0x1f,
            0xfc,
        ]);
        out.extend_from_slice(&[1, 2, 3, 4, 5]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_timestamp_and_frames() {
        let s = parse(&test_segment(363_624, 3, 4, 2)).unwrap();
        assert_eq!(s.start_90k, 363_624);
        assert_eq!((s.rate, s.channels, s.frames.len()), (44_100, 2, 3));
        assert_eq!(s.frames[0].len(), 5);
        assert_eq!(s.config(), [0x12, 0x10]);
        assert!((s.secs() - 3.0 * 1024.0 / 44_100.0).abs() < 1e-9);
    }

    #[test]
    fn config_for_48k_mono() {
        assert_eq!(
            parse(&test_segment(0, 1, 3, 1)).unwrap().config(),
            [0x11, 0x88]
        );
    }

    #[test]
    fn refuses_what_it_does_not_play() {
        assert_eq!(
            parse(&test_segment(0, 1, 6, 2)),
            Err(AdtsError::Unsupported)
        );
        assert_eq!(
            parse(&test_segment(0, 1, 4, 6)),
            Err(AdtsError::Unsupported)
        );
        assert_eq!(parse(&test_segment(0, 0, 4, 2)), Err(AdtsError::Empty));
        assert_eq!(
            parse(&test_segment(1 << 33, 1, 4, 2)),
            Err(AdtsError::BadId3)
        );
        assert_eq!(parse(b"nonsense"), Err(AdtsError::NoTimestamp));
        assert_eq!(parse(&[]), Err(AdtsError::NoTimestamp));
    }

    #[test]
    fn refuses_mixed_formats_and_cut_frames() {
        let mut m = test_segment(0, 1, 4, 2);
        let other = test_segment(0, 1, 3, 2);
        m.extend_from_slice(&other[other.len() - 12..]);
        assert_eq!(parse(&m), Err(AdtsError::Mixed));
        let mut cut = test_segment(0, 2, 4, 2);
        cut.pop();
        assert!(matches!(parse(&cut), Err(AdtsError::BadFrame(_))));
    }

    #[test]
    fn limits_hold() {
        assert_eq!(parse(&vec![0; MAX_SEGMENT + 1]), Err(AdtsError::TooLarge));
        assert_eq!(
            parse(&test_segment(0, MAX_FRAMES + 1, 4, 2)),
            Err(AdtsError::TooMany)
        );
    }

    #[test]
    fn no_panic_on_any_prefix_or_flipped_byte() {
        let good = test_segment(90_000, 4, 4, 2);
        for n in 0..good.len() {
            let _ = parse(&good[..n]);
            let mut x = good.clone();
            x[n] ^= 0xff;
            let _ = parse(&x);
        }
    }
}
