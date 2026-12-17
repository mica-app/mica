//! Reading a zip from a file without ever unpacking it to disk: the central directory is
//! read from the end, and one entry at a time is inflated as a stream. Links, encrypted
//! entries and unknown compression are skipped, and every size is checked.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};

use super::inflate::Inflate;

/// Entries looked at in one zip (a Takeout of everything can hold very many files).
pub const MAX_ENTRIES: u64 = 2_000_000;
const MAX_CENTRAL_DIRECTORY: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    compressed: u64,
    method: u16,
    offset: u64,
}

fn bad(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}
fn u64_at(b: &[u8], i: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[i..i + 8]);
    u64::from_le_bytes(a)
}

/// The files of the zip that `keep` accepts by name (never folders or links).
pub fn entries(f: &mut File, mut keep: impl FnMut(&str) -> bool) -> io::Result<Vec<Entry>> {
    let len = f.seek(SeekFrom::End(0))?;
    let tail_len = len.min(65_557);
    f.seek(SeekFrom::Start(len - tail_len))?;
    let mut tail = vec![0u8; tail_len as usize];
    f.read_exact(&mut tail)?;
    let at = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| tail[i..i + 4] == [0x50, 0x4b, 5, 6])
        .ok_or_else(|| bad("not a zip file"))?;
    let eocd = &tail[at..];
    let (mut total, mut cd_size, mut cd_off) = (
        u64::from(u16_at(eocd, 10)),
        u64::from(u32_at(eocd, 12)),
        u64::from(u32_at(eocd, 16)),
    );
    if (total == 0xffff || cd_size == 0xffff_ffff || cd_off == 0xffff_ffff) && at >= 20 {
        let loc = &tail[at - 20..at];
        if loc[..4] == [0x50, 0x4b, 6, 7] {
            let z = u64_at(loc, 8);
            f.seek(SeekFrom::Start(z))?;
            let mut h = [0u8; 56];
            f.read_exact(&mut h)?;
            if h[..4] != [0x50, 0x4b, 6, 6] {
                return Err(bad("bad zip64 record"));
            }
            total = u64_at(&h, 32);
            cd_size = u64_at(&h, 40);
            cd_off = u64_at(&h, 48);
        }
    }
    if total > MAX_ENTRIES
        || cd_size > MAX_CENTRAL_DIRECTORY
        || cd_off.saturating_add(cd_size) > len
    {
        return Err(bad("the zip lists too many files"));
    }
    f.seek(SeekFrom::Start(cd_off))?;
    let mut r = BufReader::with_capacity(256 * 1024, f.take(cd_size));
    let mut out = Vec::new();
    for _ in 0..total {
        let mut h = [0u8; 46];
        r.read_exact(&mut h)?;
        if h[..4] != [0x50, 0x4b, 1, 2] {
            return Err(bad("bad central directory"));
        }
        let flags = u16_at(&h, 8);
        let method = u16_at(&h, 10);
        let mut compressed = u64::from(u32_at(&h, 20));
        let mut size = u64::from(u32_at(&h, 24));
        let (n, m, k) = (
            u16_at(&h, 28) as usize,
            u16_at(&h, 30) as usize,
            u16_at(&h, 32) as usize,
        );
        let mode = u32_at(&h, 38) >> 16;
        let mut offset = u64::from(u32_at(&h, 42));
        let mut name = vec![0u8; n];
        r.read_exact(&mut name)?;
        let mut extra = vec![0u8; m];
        r.read_exact(&mut extra)?;
        io::copy(&mut r.by_ref().take(k as u64), &mut io::sink())?;
        let name = String::from_utf8_lossy(&name).into_owned();
        let link = mode & 0o170000 == 0o120000;
        if name.ends_with('/') || link || flags & 1 != 0 || !keep(&name) {
            continue;
        }
        // zip64: the real sizes sit in an extra field, in this order, for each
        // field that was 0xffffffff.
        let mut i = 0;
        while i + 4 <= extra.len() {
            let (id, sz) = (u16_at(&extra, i), u16_at(&extra, i + 2) as usize);
            let body = extra.get(i + 4..i + 4 + sz).unwrap_or(&[]);
            if id == 1 {
                let mut p = 0;
                for field in [&mut size, &mut compressed, &mut offset] {
                    if *field == 0xffff_ffff && p + 8 <= body.len() {
                        *field = u64_at(body, p);
                        p += 8;
                    }
                }
            }
            i += 4 + sz;
        }
        out.push(Entry {
            name,
            size,
            compressed,
            method,
            offset,
        });
    }
    Ok(out)
}

/// A reader over one entry's contents, ending with an error if the data lies about its
/// size or inflates by more than `max_ratio` (a zip bomb).
pub struct EntryReader {
    inner: Box<dyn Read>,
    stored: bool,
    declared: u64,
    produced: u64,
    ratio: u64,
}

pub fn open(f: &File, e: &Entry, max_ratio: u64) -> io::Result<EntryReader> {
    let mut f = f.try_clone()?;
    f.seek(SeekFrom::Start(e.offset))?;
    let mut h = [0u8; 30];
    f.read_exact(&mut h)?;
    if h[..4] != [0x50, 0x4b, 3, 4] {
        return Err(bad("bad file header"));
    }
    let skip = u64::from(u16_at(&h, 26)) + u64::from(u16_at(&h, 28));
    f.seek(SeekFrom::Current(skip as i64))?;
    let raw = BufReader::with_capacity(64 * 1024, f.take(e.compressed));
    let inner: Box<dyn Read> = match e.method {
        0 => Box::new(raw),
        8 => Box::new(Inflate::new(raw)),
        _ => return Err(bad("unsupported compression")),
    };
    Ok(EntryReader {
        inner,
        stored: e.method == 0,
        declared: e.size,
        produced: 0,
        ratio: max_ratio.max(1) * e.compressed.max(1) + 4 * 1024 * 1024,
    })
}

impl Read for EntryReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.produced += n as u64;
        if self.produced > self.declared.saturating_add(1)
            || (!self.stored && self.produced > self.ratio)
        {
            return Err(bad("the file inside is bigger than it says (zip bomb?)"));
        }
        Ok(n)
    }
}
