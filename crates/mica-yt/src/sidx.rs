//! Pure-Rust ISO BMFF `sidx` (Segment Index) box parser (ISO/IEC 14496-12 §8.16.3).

use crate::error::YtError;

/// Upper bound on `reference_count` to guard against oversized allocations from hostile input.
pub const MAX_REFS: usize = 20_000;

/// One media reference entry inside a `sidx` box (`reference_type == 0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidxRef {
    pub referenced_size: u32,
    pub subsegment_duration: u32,
}

/// Parsed fields of an ISO BMFF `sidx` box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidxBox {
    pub timescale: u32,
    pub first_offset: u64,
    pub references: Vec<SidxRef>,
}

/// A resolved byte-range segment derived from a `SidxBox`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ByteSegment {
    pub offset: u64,
    pub length: u32,
    pub duration_s: f64,
}

impl SidxBox {
    /// Resolve media byte ranges starting after `index_end_byte` (inclusive end of the `sidx` range).
    pub fn segments(&self, index_end_byte: u64) -> Vec<ByteSegment> {
        let mut offset = index_end_byte
            .saturating_add(1)
            .saturating_add(self.first_offset);
        let mut out = Vec::with_capacity(self.references.len());
        for r in &self.references {
            let duration_s = r.subsegment_duration as f64 / self.timescale as f64;
            out.push(ByteSegment {
                offset,
                length: r.referenced_size,
                duration_s,
            });
            offset = offset.saturating_add(r.referenced_size as u64);
        }
        out
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], YtError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| bad("offset overflow"))?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| bad("truncated box"))?;
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, YtError> {
        Ok(self.take(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, YtError> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, YtError> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, YtError> {
        let b = self.take(8)?;
        Ok(u64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
}

fn bad(what: &str) -> YtError {
    YtError::Parse(format!("sidx: {what}"))
}

/// Parse an ISO BMFF `sidx` (Segment Index) box (version 0 or 1).
pub fn parse_sidx(bytes: &[u8]) -> Result<SidxBox, YtError> {
    let mut c = Cursor::new(bytes);
    let size32 = c.read_u32()?;
    let box_type = c.take(4)?;
    if box_type != b"sidx" {
        return Err(bad("expected box type sidx"));
    }

    let box_size: u64 = match size32 {
        0 => bytes.len() as u64,
        1 => {
            let ext = c.read_u64()?;
            if ext < 16 {
                return Err(bad("invalid extended box size"));
            }
            ext
        }
        s if s >= 8 => s as u64,
        _ => return Err(bad("box size smaller than header")),
    };

    if box_size > bytes.len() as u64 {
        return Err(bad("truncated box"));
    }
    let box_end = usize::try_from(box_size).map_err(|_| bad("box size overflow"))?;
    let mut body = Cursor::new(&bytes[c.pos..box_end]);

    let version = body.read_u8()?;
    let _flags = body.take(3)?;
    let _reference_id = body.read_u32()?;
    let timescale = body.read_u32()?;
    if timescale == 0 {
        return Err(bad("zero timescale"));
    }

    let first_offset = match version {
        0 => {
            let _earliest_presentation_time = body.read_u32()?;
            body.read_u32()? as u64
        }
        1 => {
            let _earliest_presentation_time = body.read_u64()?;
            body.read_u64()?
        }
        _ => return Err(bad("unsupported version")),
    };

    let _reserved = body.read_u16()?;
    let reference_count = body.read_u16()? as usize;
    if reference_count > MAX_REFS {
        return Err(bad("too many references"));
    }

    let mut references = Vec::with_capacity(reference_count);
    for _ in 0..reference_count {
        let word0 = body.read_u32()?;
        let subsegment_duration = body.read_u32()?;
        let _sap = body.read_u32()?;
        let reference_type = word0 >> 31;
        if reference_type == 1 {
            continue;
        }
        let referenced_size = word0 & 0x7FFF_FFFF;
        references.push(SidxRef {
            referenced_size,
            subsegment_duration,
        });
    }

    Ok(SidxBox {
        timescale,
        first_offset,
        references,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_sidx(
        version: u8,
        extended_size: bool,
        timescale: u32,
        first_offset: u64,
        refs: &[(u8, u32, u32)],
    ) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.push(version);
        payload.extend_from_slice(&[0, 0, 0]); // flags
        payload.extend_from_slice(&1u32.to_be_bytes()); // reference_ID
        payload.extend_from_slice(&timescale.to_be_bytes());
        if version == 0 {
            payload.extend_from_slice(&0u32.to_be_bytes()); // earliest_presentation_time
            payload.extend_from_slice(&(first_offset as u32).to_be_bytes());
        } else {
            payload.extend_from_slice(&0u64.to_be_bytes()); // earliest_presentation_time
            payload.extend_from_slice(&first_offset.to_be_bytes());
        }
        payload.extend_from_slice(&0u16.to_be_bytes()); // reserved
        payload.extend_from_slice(&(refs.len() as u16).to_be_bytes());
        for &(ref_type, size, dur) in refs {
            let word0 = ((ref_type as u32) << 31) | (size & 0x7FFF_FFFF);
            payload.extend_from_slice(&word0.to_be_bytes());
            payload.extend_from_slice(&dur.to_be_bytes());
            payload.extend_from_slice(&0u32.to_be_bytes()); // SAP info
        }

        let mut out = Vec::new();
        if extended_size {
            let total = (16 + payload.len()) as u64;
            out.extend_from_slice(&1u32.to_be_bytes());
            out.extend_from_slice(b"sidx");
            out.extend_from_slice(&total.to_be_bytes());
        } else {
            let total = (8 + payload.len()) as u32;
            out.extend_from_slice(&total.to_be_bytes());
            out.extend_from_slice(b"sidx");
        }
        out.extend_from_slice(&payload);
        out
    }

    #[test]
    fn parses_v0_sidx_and_resolves_segments() {
        let data = build_sidx(
            0,
            false,
            1000,
            16,
            &[(0, 500, 4000), (0, 700, 3500), (1, 128, 1000)],
        );
        let sidx = parse_sidx(&data).unwrap();
        assert_eq!(sidx.timescale, 1000);
        assert_eq!(sidx.first_offset, 16);
        assert_eq!(
            sidx.references,
            vec![
                SidxRef {
                    referenced_size: 500,
                    subsegment_duration: 4000,
                },
                SidxRef {
                    referenced_size: 700,
                    subsegment_duration: 3500,
                },
            ]
        );

        let segs = sidx.segments(999);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].offset, 1016);
        assert_eq!(segs[0].length, 500);
        assert!((segs[0].duration_s - 4.0).abs() < 1e-9);
        assert_eq!(segs[1].offset, 1516);
        assert_eq!(segs[1].length, 700);
        assert!((segs[1].duration_s - 3.5).abs() < 1e-9);
    }

    #[test]
    fn parses_v1_sidx_with_extended_size() {
        let data = build_sidx(1, true, 90_000, 0x1_0000_0000, &[(0, 1024, 90_000)]);
        let sidx = parse_sidx(&data).unwrap();
        assert_eq!(sidx.timescale, 90_000);
        assert_eq!(sidx.first_offset, 0x1_0000_0000);
        assert_eq!(sidx.references.len(), 1);
        assert_eq!(sidx.references[0].referenced_size, 1024);
        assert_eq!(sidx.references[0].subsegment_duration, 90_000);
    }

    #[test]
    fn rejects_non_sidx_box_type() {
        let mut data = build_sidx(0, false, 1000, 0, &[]);
        data[4..8].copy_from_slice(b"moof");
        assert!(matches!(parse_sidx(&data), Err(YtError::Parse(_))));
    }

    #[test]
    fn rejects_zero_timescale() {
        let data = build_sidx(0, false, 0, 0, &[]);
        assert!(matches!(parse_sidx(&data), Err(YtError::Parse(_))));
    }

    #[test]
    fn rejects_truncated_box() {
        let data = build_sidx(0, false, 1000, 0, &[(0, 100, 1000)]);
        assert!(matches!(parse_sidx(&data[..4]), Err(YtError::Parse(_))));
        assert!(matches!(
            parse_sidx(&data[..data.len() - 1]),
            Err(YtError::Parse(_))
        ));
    }

    #[test]
    fn rejects_too_many_references() {
        let mut data = build_sidx(0, false, 1000, 0, &[]);
        let count_offset = data.len() - 2;
        data[count_offset..].copy_from_slice(&((MAX_REFS as u16) + 1).to_be_bytes());
        assert!(matches!(parse_sidx(&data), Err(YtError::Parse(_))));
    }
}
