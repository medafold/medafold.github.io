//! In-house zlib (RFC 1950) / DEFLATE (RFC 1951) decoder.
//!
//! Strict by design: the caller states the exact decompressed length and any
//! stream that would produce more, less, or carries a preset dictionary,
//! trailing bytes, an invalid checksum or a malformed code is rejected.
use crate::photo_opt::OptError;

pub(crate) fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let (mut a, mut b) = (1u32, 0u32);
    // 5552 is the largest n such that 255n(n+1)/2 + (n+1)(MOD-1) fits in u32.
    for block in data.chunks(5552) {
        for &x in block {
            a += u32::from(x);
            b += a;
        }
        a %= MOD;
        b %= MOD;
    }
    (b << 16) | a
}

fn corrupt(msg: &str) -> OptError { OptError::Corrupt(format!("PNG zlib stream: {msg}")) }

struct Bits<'a> { data: &'a [u8], pos: usize, buf: u64, count: u32 }
impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self { Self { data, pos: 0, buf: 0, count: 0 } }
    #[inline]
    fn refill(&mut self) {
        while self.count <= 56 {
            let Some(&b) = self.data.get(self.pos) else { break };
            self.buf |= u64::from(b) << self.count;
            self.pos += 1;
            self.count += 8;
        }
    }
    #[inline]
    fn need(&mut self, n: u32) -> Result<(), OptError> {
        if self.count < n { self.refill(); }
        if self.count < n { return Err(corrupt("truncated data")); }
        Ok(())
    }
    #[inline]
    fn bits(&mut self, n: u32) -> Result<u32, OptError> {
        if n == 0 { return Ok(0); }
        self.need(n)?;
        let v = (self.buf & ((1u64 << n) - 1)) as u32;
        self.buf >>= n;
        self.count -= n;
        Ok(v)
    }
    fn align(&mut self) {
        let drop = self.count % 8;
        self.buf >>= drop;
        self.count -= drop;
    }
    /// Byte position after the bits consumed so far (only valid when aligned).
    fn byte_pos(&self) -> usize { self.pos - (self.count / 8) as usize }
}

const FAST: u32 = 10;
/// Canonical Huffman decoder: a FAST-bit direct table plus the RFC/puff
/// count/symbol form for longer codes.
struct Huff { counts: [u16; 16], symbols: Vec<u16>, fast: Vec<u16> }
const NONE: u16 = u16::MAX;

/// Returns the decoder and whether the code is complete.
fn build(lengths: &[u8]) -> Result<(Huff, bool), OptError> {
    let mut counts = [0u16; 16];
    for &l in lengths {
        if l > 15 { return Err(corrupt("code length above 15")); }
        counts[usize::from(l)] += 1;
    }
    counts[0] = 0;
    let mut left: i32 = 1;
    for len in 1..16 {
        left <<= 1;
        left -= i32::from(counts[len]);
        if left < 0 { return Err(corrupt("over-subscribed Huffman code")); }
    }
    let mut offs = [0u16; 16];
    for len in 1..15 { offs[len + 1] = offs[len] + counts[len]; }
    let mut symbols = vec![0u16; lengths.len()];
    for (sym, &l) in lengths.iter().enumerate() {
        if l != 0 {
            let o = &mut offs[usize::from(l)];
            symbols[usize::from(*o)] = sym as u16;
            *o += 1;
        }
    }
    // Direct table: entry = symbol | (len << 12) is not possible for 9-bit
    // symbols with 4-bit lengths in u16, so store index into two arrays.
    let mut fast = vec![NONE; 1 << FAST];
    let mut code: u32 = 0;
    let mut index = 0usize;
    for len in 1..=FAST as usize {
        for _ in 0..counts[len] {
            let sym = symbols[index];
            index += 1;
            // Reverse `len` bits of code: DEFLATE stores Huffman codes MSB-first in an LSB-first stream.
            let mut rev = 0u32;
            for i in 0..len { if code & (1 << i) != 0 { rev |= 1 << (len - 1 - i); } }
            let step = 1u32 << len;
            let mut r = rev;
            while r < (1 << FAST) {
                fast[r as usize] = (sym << 4) | len as u16;
                r += step;
            }
            code += 1;
        }
        code <<= 1;
    }
    Ok((Huff { counts, symbols, fast }, left == 0))
}

impl Huff {
    #[inline]
    fn decode(&self, b: &mut Bits) -> Result<u16, OptError> {
        if b.count < 15 { b.refill(); }
        let peek = (b.buf & ((1 << FAST) - 1)) as usize;
        let e = self.fast[peek];
        if e != NONE {
            let len = u32::from(e & 15);
            if len > b.count { return Err(corrupt("truncated Huffman code")); }
            b.buf >>= len;
            b.count -= len;
            return Ok(e >> 4);
        }
        // Slow canonical walk (puff.c algorithm) for codes longer than FAST.
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= b.bits(1)? as i32;
            let count = i32::from(self.counts[len]);
            if code - count < first {
                return self.symbols.get((index + code - first) as usize).copied().ok_or_else(|| corrupt("invalid code"));
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err(corrupt("invalid Huffman code"))
    }
}

const LBASE: [u16; 29] = [3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,35,43,51,59,67,83,99,115,131,163,195,227,258];
const LEXT: [u8; 29] = [0,0,0,0,0,0,0,0,1,1,1,1,2,2,2,2,3,3,3,3,4,4,4,4,5,5,5,5,0];
const DBASE: [u16; 30] = [1,2,3,4,5,7,9,13,17,25,33,49,65,97,129,193,257,385,513,769,1025,1537,2049,3073,4097,6145,8193,12289,16385,24577];
const DEXT: [u8; 30] = [0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,6,7,7,8,8,9,9,10,10,11,11,12,12,13,13];
const CL_ORDER: [usize; 19] = [16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,14,1,15];

fn fixed_tables() -> (Huff, Huff) {
    let mut l = [0u8; 288];
    l[..144].fill(8); l[144..256].fill(9); l[256..280].fill(7); l[280..].fill(8);
    let (lit, _) = build(&l).expect("fixed literal table is valid");
    let (dist, _) = build(&[5u8; 30]).expect("fixed distance table is valid");
    (lit, dist)
}

/// Decompress a complete zlib stream into exactly `expected` bytes.
pub(crate) fn inflate_zlib(data: &[u8], expected: usize) -> Result<Vec<u8>, OptError> {
    let (&cmf, &flg) = (data.first().ok_or_else(|| corrupt("empty"))?, data.get(1).ok_or_else(|| corrupt("short header"))?);
    if cmf & 15 != 8 || cmf >> 4 > 7 { return Err(corrupt("not DEFLATE with a 32 KiB window")); }
    if (u16::from(cmf) * 256 + u16::from(flg)) % 31 != 0 { return Err(corrupt("bad header check")); }
    if flg & 0x20 != 0 { return Err(OptError::Unsupported("PNG zlib preset dictionary".into())); }
    let mut out = Vec::new();
    out.try_reserve_exact(expected).map_err(|_| OptError::Budget("PNG raw data allocation failed".into()))?;
    let mut b = Bits::new(&data[2..]);
    inflate_into(&mut b, &mut out, expected)?;
    b.align();
    let p = 2 + b.byte_pos();
    let tail = data.get(p..).ok_or_else(|| corrupt("bad end"))?;
    if tail.len() < 4 { return Err(corrupt("missing Adler-32")); }
    if tail.len() > 4 { return Err(OptError::Unsupported("bytes after the zlib stream inside IDAT".into())); }
    let want = u32::from_be_bytes([tail[0], tail[1], tail[2], tail[3]]);
    if out.len() != expected { return Err(corrupt("decompressed length differs from IHDR")); }
    if adler32(&out) != want { return Err(corrupt("Adler-32 mismatch")); }
    Ok(out)
}

/// Raw DEFLATE (tests).
#[cfg(test)]
pub(crate) fn inflate_raw(data: &[u8], limit: usize) -> Result<Vec<u8>, OptError> {
    let mut out = Vec::new();
    let mut b = Bits::new(data);
    inflate_into(&mut b, &mut out, limit)?;
    Ok(out)
}

fn inflate_into(b: &mut Bits, out: &mut Vec<u8>, limit: usize) -> Result<(), OptError> {
    let mut fixed: Option<(Huff, Huff)> = None;
    loop {
        let last = b.bits(1)?;
        match b.bits(2)? {
            0 => {
                b.align();
                let len = b.bits(16)?;
                let nlen = b.bits(16)?;
                if len != !nlen & 0xffff { return Err(corrupt("stored block length check")); }
                let len = len as usize;
                if out.len() + len > limit { return Err(corrupt("data longer than IHDR allows")); }
                // Drain whole bytes left in the bit buffer, then copy directly.
                let mut remaining = len;
                while remaining > 0 && b.count >= 8 {
                    out.push(b.bits(8)? as u8);
                    remaining -= 1;
                }
                let src = b.data.get(b.pos..b.pos + remaining).ok_or_else(|| corrupt("truncated stored block"))?;
                out.extend_from_slice(src);
                b.pos += remaining;
            }
            1 => {
                let t = fixed.get_or_insert_with(fixed_tables);
                codes(b, out, &t.0, &t.1, limit)?;
            }
            2 => {
                let nlen = b.bits(5)? as usize + 257;
                let ndist = b.bits(5)? as usize + 1;
                let ncode = b.bits(4)? as usize + 4;
                if nlen > 286 || ndist > 30 { return Err(corrupt("bad code counts")); }
                let mut cl = [0u8; 19];
                for &i in CL_ORDER.iter().take(ncode) { cl[i] = b.bits(3)? as u8; }
                let (clh, complete) = build(&cl)?;
                if !complete { return Err(corrupt("incomplete code-length code")); }
                let mut lengths = [0u8; 316];
                let mut i = 0;
                while i < nlen + ndist {
                    let sym = clh.decode(b)?;
                    if sym < 16 { lengths[i] = sym as u8; i += 1; continue; }
                    let (val, rep) = match sym {
                        16 => {
                            if i == 0 { return Err(corrupt("repeat with no previous length")); }
                            (lengths[i - 1], 3 + b.bits(2)? as usize)
                        }
                        17 => (0, 3 + b.bits(3)? as usize),
                        18 => (0, 11 + b.bits(7)? as usize),
                        _ => return Err(corrupt("bad code-length symbol")),
                    };
                    if i + rep > nlen + ndist { return Err(corrupt("too many code lengths")); }
                    lengths[i..i + rep].fill(val);
                    i += rep;
                }
                if lengths[256] == 0 { return Err(corrupt("no end-of-block code")); }
                let (lit, lc) = build(&lengths[..nlen])?;
                let used_lit = lengths[..nlen].iter().filter(|&&l| l != 0).count();
                if !lc && used_lit != 1 { return Err(corrupt("incomplete literal/length code")); }
                let (dist, dc) = build(&lengths[nlen..nlen + ndist])?;
                let used_dist = lengths[nlen..nlen + ndist].iter().filter(|&&l| l != 0).count();
                if !dc && used_dist > 1 { return Err(corrupt("incomplete distance code")); }
                codes(b, out, &lit, &dist, limit)?;
            }
            _ => return Err(corrupt("reserved block type")),
        }
        if last == 1 { return Ok(()); }
    }
}

fn codes(b: &mut Bits, out: &mut Vec<u8>, lit: &Huff, dist: &Huff, limit: usize) -> Result<(), OptError> {
    loop {
        let sym = lit.decode(b)?;
        if sym < 256 {
            if out.len() >= limit { return Err(corrupt("data longer than IHDR allows")); }
            out.push(sym as u8);
            continue;
        }
        if sym == 256 { return Ok(()); }
        let s = usize::from(sym - 257);
        if s >= 29 { return Err(corrupt("invalid length symbol")); }
        let len = usize::from(LBASE[s]) + b.bits(u32::from(LEXT[s]))? as usize;
        let ds = usize::from(dist.decode(b)?);
        if ds >= 30 { return Err(corrupt("invalid distance symbol")); }
        let d = usize::from(DBASE[ds]) + b.bits(u32::from(DEXT[ds]))? as usize;
        if d > out.len() { return Err(corrupt("distance before start of data")); }
        if out.len() + len > limit { return Err(corrupt("data longer than IHDR allows")); }
        let start = out.len() - d;
        if d >= len {
            out.extend_from_within(start..start + len);
        } else {
            for k in 0..len { let v = out[start + k]; out.push(v); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adler_known_vectors() {
        assert_eq!(adler32(b""), 1);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
        let big = vec![0xffu8; 100_000];
        // Reference computed with the naive modular definition.
        let (mut a, mut s) = (1u64, 0u64);
        for &x in &big { a = (a + u64::from(x)) % 65521; s = (s + a) % 65521; }
        assert_eq!(adler32(&big), ((s << 16) | a) as u32);
    }
    #[test]
    fn stored_fixed_and_rejects() {
        // Stored block "abc": BFINAL=1 BTYPE=00, LEN=3, NLEN.
        let stored = [0x01, 3, 0, 0xfc, 0xff, b'a', b'b', b'c'];
        assert_eq!(inflate_raw(&stored, 10).unwrap(), b"abc");
        assert!(inflate_raw(&stored, 2).is_err(), "limit enforced");
        let bad = [0x01, 3, 0, 0xfc, 0xfe, b'a', b'b', b'c'];
        assert!(inflate_raw(&bad, 10).is_err());
        // Reserved block type 3.
        assert!(inflate_raw(&[0x07], 10).is_err());
        // Fixed block with only EOB: 1 + 01 + 0000000 -> bytes 0x03 0x00.
        assert_eq!(inflate_raw(&[0x03, 0x00], 10).unwrap(), b"");
        // Truncated.
        assert!(inflate_raw(&[0x02], 10).is_err());
    }
    #[test]
    fn zlib_header_checks() {
        assert!(inflate_zlib(&[0x78, 0x9d, 3, 0, 0, 0, 0, 1], 0).is_err(), "FCHECK");
        assert!(matches!(inflate_zlib(&[0x78, 0xbb, 3, 0, 0, 0, 0, 1], 0), Err(OptError::Unsupported(_))), "FDICT");
        assert_eq!(inflate_zlib(&[0x78, 0x9c, 3, 0, 0, 0, 0, 1], 0).unwrap(), b"");
        assert!(inflate_zlib(&[0x78, 0x9c, 3, 0, 0, 0, 0, 2], 0).is_err(), "Adler");
    }
}
