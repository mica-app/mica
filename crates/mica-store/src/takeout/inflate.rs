//! A streaming DEFLATE decoder (RFC 1951) over any `Read`: it keeps a 32 KB window and a
//! little output, never the whole file. Written by hand so reading a Takeout zip needs no
//! new dependency; every failure is an `InvalidData` error, never a panic.

use std::io::{self, Read};

const FAST_BITS: u32 = 9;
const WINDOW: usize = 32 * 1024;
const MAX_BITS: usize = 15;

fn bad(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

/// A canonical Huffman code: a table for codes up to `FAST_BITS` bits, and the counts
/// per length for the longer ones.
struct Huffman {
    fast: Vec<u16>,
    count: [u16; MAX_BITS + 1],
    symbol: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> io::Result<Huffman> {
        let mut count = [0u16; MAX_BITS + 1];
        for &l in lengths {
            count[l as usize] += 1;
        }
        count[0] = 0;
        let mut left: i32 = 1;
        for &c in &count[1..] {
            left = (left << 1) - i32::from(c);
            if left < 0 {
                return Err(bad("over-subscribed code"));
            }
        }
        let mut offs = [0u16; MAX_BITS + 2];
        for l in 1..=MAX_BITS {
            offs[l + 1] = offs[l] + count[l];
        }
        let mut symbol = vec![0u16; lengths.len()];
        for (s, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbol[offs[l as usize] as usize] = s as u16;
                offs[l as usize] += 1;
            }
        }
        // Canonical codes, MSB first; the stream holds them LSB first, so reverse.
        let mut fast = vec![0u16; 1 << FAST_BITS];
        let mut next = [0u32; MAX_BITS + 2];
        let mut code = 0u32;
        for l in 1..=MAX_BITS {
            code = (code + u32::from(count[l - 1])) << 1;
            next[l] = code;
        }
        for (s, &l) in lengths.iter().enumerate() {
            let l = l as u32;
            if l == 0 || l > FAST_BITS {
                if l != 0 {
                    next[l as usize] += 1;
                }
                continue;
            }
            let c = next[l as usize];
            next[l as usize] += 1;
            let rev = c.reverse_bits() >> (32 - l);
            let mut i = rev as usize;
            while i < fast.len() {
                fast[i] = ((s as u16) << 4) | l as u16;
                i += 1 << l;
            }
        }
        Ok(Huffman {
            fast,
            count,
            symbol,
        })
    }
}

#[derive(Clone, Copy)]
enum State {
    Header,
    Stored(usize),
    Codes,
    Done,
}

pub struct Inflate<R: Read> {
    src: R,
    inbuf: Box<[u8; 16 * 1024]>,
    inpos: usize,
    inlen: usize,
    bits: u64,
    nbits: u32,
    hist: Vec<u8>,
    delivered: usize,
    state: State,
    last: bool,
    lit: Option<Huffman>,
    dist: Option<Huffman>,
    /// Compressed bytes taken from `src` so far.
    pub consumed: u64,
    /// Bytes handed out so far.
    pub produced: u64,
}

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

impl<R: Read> Inflate<R> {
    pub fn new(src: R) -> Inflate<R> {
        Inflate {
            src,
            inbuf: Box::new([0; 16 * 1024]),
            inpos: 0,
            inlen: 0,
            bits: 0,
            nbits: 0,
            hist: Vec::with_capacity(WINDOW * 4),
            delivered: 0,
            state: State::Header,
            last: false,
            lit: None,
            dist: None,
            consumed: 0,
            produced: 0,
        }
    }

    fn refill(&mut self) -> io::Result<()> {
        while self.nbits <= 56 {
            if self.inpos == self.inlen {
                self.inlen = self.src.read(&mut self.inbuf[..])?;
                self.inpos = 0;
                self.consumed += self.inlen as u64;
                if self.inlen == 0 {
                    return Ok(());
                }
            }
            self.bits |= u64::from(self.inbuf[self.inpos]) << self.nbits;
            self.inpos += 1;
            self.nbits += 8;
        }
        Ok(())
    }

    fn take(&mut self, n: u32) -> io::Result<u32> {
        if n == 0 {
            return Ok(0);
        }
        if self.nbits < n {
            self.refill()?;
            if self.nbits < n {
                return Err(bad("the data ends early"));
            }
        }
        let v = (self.bits & ((1u64 << n) - 1)) as u32;
        self.bits >>= n;
        self.nbits -= n;
        Ok(v)
    }

    fn decode(&mut self, which: bool) -> io::Result<u16> {
        if self.nbits < 15 {
            self.refill()?;
        }
        let h = if which { &self.lit } else { &self.dist };
        let Some(h) = h.as_ref() else {
            return Err(bad("no code table"));
        };
        let e = h.fast[(self.bits & ((1 << FAST_BITS) - 1)) as usize];
        let l = u32::from(e & 15);
        if l != 0 && l <= self.nbits {
            self.bits >>= l;
            self.nbits -= l;
            return Ok(e >> 4);
        }
        // Longer code (or the last few bits): one bit at a time.
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        let mut b = self.bits;
        for len in 1..=MAX_BITS {
            if len as u32 > self.nbits {
                return Err(bad("the data ends early"));
            }
            code |= (b & 1) as i32;
            b >>= 1;
            let c = i32::from(h.count[len]);
            if code - c < first {
                let sym = h.symbol[(index + (code - first)) as usize];
                self.bits >>= len;
                self.nbits -= len as u32;
                return Ok(sym);
            }
            index += c;
            first += c;
            first <<= 1;
            code <<= 1;
        }
        Err(bad("bad code"))
    }

    fn header(&mut self) -> io::Result<()> {
        if self.last {
            self.state = State::Done;
            return Ok(());
        }
        self.last = self.take(1)? == 1;
        match self.take(2)? {
            0 => {
                let drop = self.nbits % 8;
                self.take(drop)?;
                let len = self.take(16)? as usize;
                let nlen = self.take(16)? as usize;
                if len != !nlen & 0xffff {
                    return Err(bad("bad stored block"));
                }
                self.state = State::Stored(len);
            }
            1 => {
                let mut l = [8u8; 288];
                l[144..256].fill(9);
                l[256..280].fill(7);
                self.lit = Some(Huffman::new(&l)?);
                self.dist = Some(Huffman::new(&[5u8; 30])?);
                self.state = State::Codes;
            }
            2 => {
                let nlen = self.take(5)? as usize + 257;
                let ndist = self.take(5)? as usize + 1;
                let ncode = self.take(4)? as usize + 4;
                if nlen > 286 || ndist > 30 {
                    return Err(bad("too many codes"));
                }
                const ORDER: [usize; 19] = [
                    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
                ];
                let mut cl = [0u8; 19];
                for &o in ORDER.iter().take(ncode) {
                    cl[o] = self.take(3)? as u8;
                }
                let clh = Huffman::new(&cl)?;
                let mut lengths = vec![0u8; nlen + ndist];
                let mut i = 0;
                // The length code is decoded with the small table, so borrow it as `lit`.
                self.lit = Some(clh);
                while i < nlen + ndist {
                    let s = self.decode(true)?;
                    if s < 16 {
                        lengths[i] = s as u8;
                        i += 1;
                        continue;
                    }
                    let (prev, rep) = match s {
                        16 => {
                            if i == 0 {
                                return Err(bad("repeat with nothing before"));
                            }
                            (lengths[i - 1], 3 + self.take(2)? as usize)
                        }
                        17 => (0, 3 + self.take(3)? as usize),
                        _ => (0, 11 + self.take(7)? as usize),
                    };
                    if i + rep > nlen + ndist {
                        return Err(bad("too many lengths"));
                    }
                    lengths[i..i + rep].fill(prev);
                    i += rep;
                }
                if lengths[256] == 0 {
                    return Err(bad("no end-of-block code"));
                }
                self.lit = Some(Huffman::new(&lengths[..nlen])?);
                self.dist = Some(Huffman::new(&lengths[nlen..])?);
                self.state = State::Codes;
            }
            _ => return Err(bad("bad block type")),
        }
        Ok(())
    }

    /// Decode until about 64 KB are waiting to be read, or the stream ends.
    fn fill(&mut self) -> io::Result<()> {
        if self.delivered > 0 && self.hist.len() > WINDOW * 4 {
            let keep = self.hist.len() - WINDOW;
            self.hist.drain(..keep);
            self.delivered = self.delivered.saturating_sub(keep);
        }
        while self.hist.len() - self.delivered < 2 * WINDOW {
            match self.state {
                State::Done => return Ok(()),
                State::Header => self.header()?,
                State::Stored(mut left) => {
                    while left > 0 {
                        if self.nbits >= 8 {
                            let b = self.take(8)? as u8;
                            self.hist.push(b);
                            left -= 1;
                            continue;
                        }
                        if self.inpos == self.inlen {
                            self.inlen = self.src.read(&mut self.inbuf[..])?;
                            self.inpos = 0;
                            self.consumed += self.inlen as u64;
                            if self.inlen == 0 {
                                return Err(bad("the data ends early"));
                            }
                        }
                        let n = left.min(self.inlen - self.inpos);
                        self.hist
                            .extend_from_slice(&self.inbuf[self.inpos..self.inpos + n]);
                        self.inpos += n;
                        left -= n;
                        if self.hist.len() - self.delivered >= 2 * WINDOW {
                            break;
                        }
                    }
                    self.state = if left == 0 {
                        State::Header
                    } else {
                        State::Stored(left)
                    };
                }
                State::Codes => {
                    let s = self.decode(true)?;
                    if s < 256 {
                        self.hist.push(s as u8);
                    } else if s == 256 {
                        self.state = State::Header;
                    } else {
                        let i = usize::from(s - 257);
                        if i >= 29 {
                            return Err(bad("bad length code"));
                        }
                        let len =
                            usize::from(LEN_BASE[i]) + self.take(u32::from(LEN_EXTRA[i]))? as usize;
                        let d = usize::from(self.decode(false)?);
                        if d >= 30 {
                            return Err(bad("bad distance code"));
                        }
                        let dist = usize::from(DIST_BASE[d])
                            + self.take(u32::from(DIST_EXTRA[d]))? as usize;
                        if dist > self.hist.len() {
                            return Err(bad("distance too far back"));
                        }
                        let start = self.hist.len() - dist;
                        for k in 0..len {
                            let b = self.hist[start + k];
                            self.hist.push(b);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

impl<R: Read> Read for Inflate<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.delivered == self.hist.len() {
            self.fill()?;
        }
        let n = out.len().min(self.hist.len() - self.delivered);
        out[..n].copy_from_slice(&self.hist[self.delivered..self.delivered + n]);
        self.delivered += n;
        self.produced += n as u64;
        Ok(n)
    }
}
