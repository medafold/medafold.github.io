//! Baseline JPEG Huffman entropy coding (ITU-T T.81 Annex C, F.1.2, F.2.2, K.2).
use crate::photo_opt::OptError;

fn corrupt(msg: &str) -> OptError { OptError::Corrupt(format!("JPEG scan: {msg}")) }

/// Huffman table as stored in DHT: BITS (counts per length 1..=16) and HUFFVAL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Table { pub counts: [u8; 16], pub values: Vec<u8> }

pub(crate) struct Decoder { lookup: Vec<u16>, maxcode: [i32; 18], valptr: [i32; 17], mincode: [i32; 17], values: Vec<u8> }
const LOOK: u32 = 11;
const NONE: u16 = u16::MAX;

/// Annex C: code sizes and codes; rejects over-subscribed tables.
fn generate(t: &Table) -> Result<Vec<(u8, u16)>, OptError> {
    let total: usize = t.counts.iter().map(|&c| usize::from(c)).sum();
    if total != t.values.len() || total > 256 { return Err(OptError::Corrupt("DHT counts do not match values".into())); }
    let mut out = Vec::with_capacity(total);
    let mut code: u32 = 0;
    for len in 1..=16u8 {
        for _ in 0..t.counts[usize::from(len) - 1] {
            out.push((len, code as u16));
            code += 1;
        }
        if code > (1 << len) { return Err(OptError::Corrupt("over-subscribed DHT".into())); }
        code <<= 1;
    }
    Ok(out)
}

impl Decoder {
    pub fn new(t: &Table) -> Result<Self, OptError> {
        let codes = generate(t)?;
        let mut lookup = vec![NONE; 1 << LOOK];
        let (mut maxcode, mut valptr, mut mincode) = ([-1i32; 18], [0i32; 17], [0i32; 17]);
        let mut k = 0usize;
        for len in 1..=16usize {
            let n = usize::from(t.counts[len - 1]);
            if n > 0 {
                valptr[len] = k as i32;
                mincode[len] = i32::from(codes[k].1);
                k += n;
                maxcode[len] = i32::from(codes[k - 1].1);
            }
        }
        maxcode[17] = i32::MAX;
        for (i, &(len, code)) in codes.iter().enumerate() {
            if u32::from(len) <= LOOK {
                let shift = LOOK - u32::from(len);
                let base = (u32::from(code) << shift) as usize;
                for j in 0..(1usize << shift) { lookup[base + j] = ((t.values[i] as u16) << 4) | u16::from(len); }
            }
        }
        Ok(Self { lookup, maxcode, valptr, mincode, values: t.values.clone() })
    }
    #[inline]
    pub fn decode(&self, r: &mut Reader) -> Result<u8, OptError> {
        r.ensure(16);
        let peek = r.peek(16);
        let e = self.lookup[(peek >> (16 - LOOK)) as usize];
        if e != NONE {
            r.consume(u32::from(e & 15))?;
            return Ok((e >> 4) as u8);
        }
        for len in (LOOK as usize + 1)..=16 {
            let code = (peek >> (16 - len)) as i32;
            if code <= self.maxcode[len] {
                r.consume(len as u32)?;
                let idx = self.valptr[len] + code - self.mincode[len];
                return self.values.get(idx as usize).copied().ok_or_else(|| corrupt("bad Huffman value index"));
            }
        }
        Err(corrupt("invalid Huffman code"))
    }
}

/// MSB-first reader over entropy-coded data with 0xFF00 unstuffing. A marker
/// (or the end of the slice) stops input; zero bits are supplied for peeking
/// only, and consuming them is reported as truncation.
pub(crate) struct Reader<'a> { d: &'a [u8], pos: usize, buf: u64, bits: u32, fill: u32, pub marker: Option<u8> }
impl<'a> Reader<'a> {
    pub fn new(d: &'a [u8]) -> Self { Self { d, pos: 0, buf: 0, bits: 0, fill: 0, marker: None } }
    fn push(&mut self, b: u8) { self.buf |= u64::from(b) << (56 - self.bits); self.bits += 8; }
    /// At least `n` bits buffered (zero fill bits after a marker). Reading
    /// further ahead than needed changes nothing observable: the same bytes
    /// are read in the same order, and fill bits are tracked separately.
    #[inline(always)]
    pub fn ensure(&mut self, n: u32) { if self.bits < n { self.refill(); } }
    #[inline(never)]
    fn refill(&mut self) {
        while self.bits <= 56 {
            if self.marker.is_some() { self.bits += 8; self.fill += 8; continue; }
            // Fast path: the next eight bytes hold no 0xFF (no stuffing, no
            // marker), so as many whole bytes as fit are taken at once.
            if let Some(chunk) = self.d.get(self.pos..self.pos + 8) {
                let x = u64::from_be_bytes(chunk.try_into().expect("8 bytes"));
                let nx = !x;
                if nx.wrapping_sub(0x0101_0101_0101_0101) & !nx & 0x8080_8080_8080_8080 == 0 {
                    let k = (64 - self.bits) / 8;
                    let v = if k == 8 { x } else { x >> (64 - 8 * k) };
                    self.buf |= v << (64 - self.bits - 8 * k);
                    self.bits += 8 * k;
                    self.pos += k as usize;
                    continue;
                }
            }
            let Some(&b) = self.d.get(self.pos) else { self.marker = Some(0xd9); continue };
            if b != 0xff { self.pos += 1; self.push(b); continue; }
            match self.d.get(self.pos + 1) {
                Some(0x00) => { self.pos += 2; self.push(0xff); }
                Some(0xff) => { self.pos += 1; } // fill byte before a marker
                Some(&m) => { self.marker = Some(m); }
                None => { self.marker = Some(0xd9); }
            }
        }
    }
    #[inline]
    pub fn peek(&self, n: u32) -> u32 { (self.buf >> (64 - n)) as u32 }
    #[inline]
    pub fn consume(&mut self, n: u32) -> Result<(), OptError> {
        if self.bits < n || self.bits - n < self.fill { return Err(corrupt("truncated entropy data")); }
        self.buf <<= n;
        self.bits -= n;
        Ok(())
    }
    #[inline]
    pub fn get(&mut self, n: u32) -> Result<u32, OptError> {
        if n == 0 { return Ok(0); }
        self.ensure(n);
        let v = self.peek(n);
        self.consume(n)?;
        Ok(v)
    }
    /// End of an interval or scan: the remaining bits of the current byte must
    /// be 1-padding and no further entropy bytes may precede the marker.
    pub fn finish_interval(&mut self) -> Result<Option<u8>, OptError> {
        let real = self.bits - self.fill;
        let pad = real % 8;
        if pad > 0 {
            let v = self.peek(pad);
            if v != (1 << pad) - 1 { return Err(OptError::Unsupported("JPEG entropy padding bits are not all ones".into())); }
            self.consume(pad)?;
        }
        if self.bits - self.fill > 0 { return Err(OptError::Unsupported("extra entropy-coded bytes before a marker".into())); }
        self.ensure(8);
        if self.bits - self.fill > 0 { return Err(OptError::Unsupported("extra entropy-coded bytes before a marker".into())); }
        Ok(self.marker)
    }
    /// Step over an RST marker and reset the bit buffer.
    pub fn skip_marker(&mut self) { self.pos += 2; self.marker = None; self.buf = 0; self.bits = 0; self.fill = 0; }
    /// Offset of the marker that stopped input (end of entropy data).
    pub fn position(&self) -> usize { self.pos }
}

pub(crate) struct Writer { pub out: Vec<u8>, acc: u64, n: u32 }
impl Writer {
    pub fn new(cap: usize) -> Self { Self { out: Vec::with_capacity(cap), acc: 0, n: 0 } }
    /// Append entropy-coded data to an existing buffer (e.g. after the headers).
    pub fn from_vec(out: Vec<u8>) -> Self { Self { out, acc: 0, n: 0 } }
    /// Bits are written out 32 at a time (`out` is complete after `pad`).
    #[inline(always)]
    pub fn put(&mut self, v: u32, size: u32) {
        if size == 0 { return; }
        debug_assert!(size <= 32);
        self.acc = (self.acc << size) | (u64::from(v) & ((1u64 << size) - 1));
        self.n += size;
        if self.n >= 32 { self.word(); }
    }
    #[inline(always)]
    fn word(&mut self) {
        {
            self.n -= 32;
            let word = (self.acc >> self.n) as u32;
            if (!word).wrapping_sub(0x0101_0101) & word & 0x8080_8080 == 0 {
                self.out.extend_from_slice(&word.to_be_bytes());
            } else {
                for b in word.to_be_bytes() { self.out.push(b); if b == 0xff { self.out.push(0); } }
            }
            self.acc &= (1u64 << self.n) - 1;
        }
    }
    /// Whole buffered bytes to `out`.
    fn flush(&mut self) {
        while self.n >= 8 {
            self.n -= 8;
            let b = (self.acc >> self.n) as u8;
            self.out.push(b);
            if b == 0xff { self.out.push(0); }
        }
        self.acc &= (1u64 << self.n) - 1;
    }
    pub fn pad(&mut self) {
        self.flush();
        if self.n % 8 != 0 { let k = 8 - self.n % 8; self.put((1 << k) - 1, k); }
        self.flush();
    }
    pub fn marker(&mut self, m: u8) { self.pad(); self.out.push(0xff); self.out.push(m); }
}

pub(crate) struct Encoder { pub code: [u16; 256], pub size: [u8; 256] }
impl Encoder {
    pub fn new(t: &Table) -> Result<Self, OptError> {
        let codes = generate(t)?;
        let (mut code, mut size) = ([0u16; 256], [0u8; 256]);
        for (i, &(len, c)) in codes.iter().enumerate() {
            let v = usize::from(t.values[i]);
            if size[v] != 0 { return Err(OptError::Corrupt("DHT repeats a symbol".into())); }
            code[v] = c;
            size[v] = len;
        }
        Ok(Self { code, size })
    }
    #[inline]
    pub fn put(&self, w: &mut Writer, sym: u8) -> Result<(), OptError> {
        let s = self.size[usize::from(sym)];
        if s == 0 { return Err(OptError::Verify(format!("symbol {sym:#04x} missing from Huffman table"))); }
        w.put(u32::from(self.code[usize::from(sym)]), u32::from(s));
        Ok(())
    }
    /// The symbol's code followed by `n` (at most 16) extra bits, in one write.
    #[inline(always)]
    pub fn put_with(&self, w: &mut Writer, sym: u8, bits: u32, n: u32) -> Result<(), OptError> {
        let s = u32::from(self.size[usize::from(sym)]);
        if s == 0 { return Err(OptError::Verify(format!("symbol {sym:#04x} missing from Huffman table"))); }
        debug_assert!(n <= 16);
        let extra = if n == 0 { 0 } else { bits & ((1u32 << n) - 1) };
        w.put((u32::from(self.code[usize::from(sym)]) << n) | extra, s + n);
        Ok(())
    }
}

/// Annex K.2 optimal table with the reserved all-ones code point, limited to
/// 16-bit codes by the K.3 adjustment. Ties are resolved exactly as K.2
/// specifies (largest symbol value), so the result is deterministic.
pub(crate) fn optimal_table(freq: &[u32; 256]) -> Table {
    let mut f = [0i64; 257];
    for i in 0..256 { f[i] = i64::from(freq[i]); }
    if f.iter().take(256).all(|&x| x == 0) { f[0] = 1; }
    f[256] = 1;
    let mut codesize = [0usize; 257];
    let mut others = [-1i32; 257];
    loop {
        let mut v1: i32 = -1;
        let mut v2: i32 = -1;
        let mut c1 = i64::MAX;
        let mut c2 = i64::MAX;
        for i in 0..257 {
            if f[i] > 0 {
                if f[i] <= c1 { c2 = c1; v2 = v1; c1 = f[i]; v1 = i as i32; }
                else if f[i] <= c2 { c2 = f[i]; v2 = i as i32; }
            }
        }
        if v2 < 0 { break; }
        let (a, b) = (v1 as usize, v2 as usize);
        f[a] += f[b];
        f[b] = 0;
        let mut x = a;
        codesize[x] += 1;
        while others[x] >= 0 { x = others[x] as usize; codesize[x] += 1; }
        others[x] = b as i32;
        let mut y = b;
        codesize[y] += 1;
        while others[y] >= 0 { y = others[y] as usize; codesize[y] += 1; }
    }
    let mut bits = [0i32; 33];
    for &c in codesize.iter() { if c > 0 { bits[c.min(32)] += 1; } }
    let mut i = 32;
    while i > 16 {
        while bits[i] > 0 {
            let mut j = i - 2;
            while bits[j] == 0 { j -= 1; }
            bits[i] -= 2;
            bits[i - 1] += 1;
            bits[j + 1] += 2;
            bits[j] -= 1;
        }
        i -= 1;
    }
    let mut i = 16;
    while bits[i] == 0 { i -= 1; }
    bits[i] -= 1; // remove the reserved code point
    let mut values = Vec::new();
    for len in 1..=32 { for s in 0..256 { if codesize[s] == len { values.push(s as u8); } } }
    let mut counts = [0u8; 16];
    for l in 1..=16 { counts[l - 1] = bits[l] as u8; }
    Table { counts, values }
}

#[inline]
pub(crate) fn category(v: i32) -> u32 { 32 - v.unsigned_abs().leading_zeros() }

/// F.2.2.1 EXTEND.
#[inline]
pub(crate) fn extend(v: u32, s: u32) -> i32 {
    if s == 0 { return 0; }
    if v < (1 << (s - 1)) { v as i32 - (1 << s) + 1 } else { v as i32 }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extend_and_category_round_trip() {
        for v in -2047i32..=2047 {
            let s = category(v);
            let bits = if v < 0 { (v - 1) as u32 & ((1 << s) - 1) } else { v as u32 };
            assert_eq!(extend(bits, s), v);
        }
        assert_eq!(category(0), 0);
        assert_eq!(category(-1), 1);
        assert_eq!(category(1023), 10);
    }
    fn kraft_ok(t: &Table) -> bool {
        let k: f64 = t.counts.iter().enumerate().map(|(i, &c)| f64::from(c) * 0.5f64.powi(i as i32 + 1)).sum();
        k < 1.0 // strictly: the all-ones code is reserved
    }
    #[test]
    fn optimal_tables_are_valid_bounded_and_deterministic() {
        let mut freq = [0u32; 256];
        // Fibonacci-like skew forces lengths beyond 16 before adjustment.
        let (mut a, mut b) = (1u32, 1u32);
        for f in freq.iter_mut().take(40) { *f = a; let t = a.saturating_add(b); a = b; b = t.min(1 << 30); }
        let t = optimal_table(&freq);
        assert_eq!(t.values.len(), 40);
        assert!(kraft_ok(&t));
        assert_eq!(t, optimal_table(&freq));
        Decoder::new(&t).unwrap();
        // Single symbol and empty tables still produce a usable code.
        let mut one = [0u32; 256]; one[0x11] = 9;
        let t1 = optimal_table(&one);
        assert_eq!(t1.values, vec![0x11]);
        assert!(kraft_ok(&t1));
        let empty = optimal_table(&[0u32; 256]);
        assert_eq!(empty.values.len(), 1);
        // Over-subscribed DHT is rejected.
        assert!(Decoder::new(&Table { counts: [3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], values: vec![1, 2, 3] }).is_err());
    }
    /// The byte-at-a-time writer and reader these replaced.
    struct RefWriter { out: Vec<u8>, acc: u64, n: u32 }
    impl RefWriter {
        fn put(&mut self, v: u32, size: u32) {
            if size == 0 { return; }
            self.acc = (self.acc << size) | u64::from(v & ((1u32 << size) - 1));
            self.n += size;
            while self.n >= 8 { let b = (self.acc >> (self.n - 8)) as u8; self.out.push(b); if b == 0xff { self.out.push(0); } self.n -= 8; }
            self.acc &= (1u64 << self.n) - 1;
        }
        fn pad(&mut self) { if self.n % 8 != 0 { let k = 8 - self.n % 8; self.put((1 << k) - 1, k); } }
    }
    struct RefReader<'a> { d: &'a [u8], pos: usize, buf: u64, bits: u32, fill: u32, marker: Option<u8> }
    impl RefReader<'_> {
        fn push(&mut self, b: u8) { self.buf |= u64::from(b) << (56 - self.bits); self.bits += 8; }
        fn ensure(&mut self, n: u32) {
            while self.bits < n.max(25) && self.bits <= 56 {
                if self.marker.is_some() { self.bits += 8; self.fill += 8; continue; }
                let Some(&b) = self.d.get(self.pos) else { self.marker = Some(0xd9); continue };
                if b != 0xff { self.pos += 1; self.push(b); continue; }
                match self.d.get(self.pos + 1) {
                    Some(0x00) => { self.pos += 2; self.push(0xff); }
                    Some(0xff) => { self.pos += 1; }
                    Some(&m) => { self.marker = Some(m); }
                    None => { self.marker = Some(0xd9); }
                }
            }
        }
        fn get(&mut self, n: u32) -> Option<u32> {
            if n == 0 { return Some(0); }
            self.ensure(n);
            let v = (self.buf >> (64 - n)) as u32;
            if self.bits < n || self.bits - n < self.fill { return None; }
            self.buf <<= n; self.bits -= n;
            Some(v)
        }
    }
    #[test]
    fn word_writer_and_bulk_reader_match_the_bytewise_ones() {
        let mut z = 0x9e37_79b9_u32;
        let mut rnd = |m: u32| { z ^= z << 13; z ^= z >> 17; z ^= z << 5; z % m };
        for case in 0..200 {
            // Dense 1-bits make 0xFF bytes (stuffing) frequent in some cases.
            let ones = case % 3 == 0;
            let items: Vec<(u32, u32)> = (0..rnd(400)).map(|_| { let n = rnd(17); (if ones { u32::MAX } else { rnd(u32::MAX) }, n) }).collect();
            let (mut a, mut b) = (Writer::new(0), RefWriter { out: Vec::new(), acc: 0, n: 0 });
            for &(v, n) in &items { a.put(v, n); b.put(v, n); if rnd(50) == 0 { a.pad(); b.pad(); } }
            a.pad(); b.pad();
            assert_eq!(a.out, b.out, "case {case}");
            // Read back with arbitrary trailing bytes, fill bytes and markers.
            let mut data = a.out.clone();
            match case % 4 { 0 => data.extend_from_slice(&[0xff, 0xd9]), 1 => data.extend_from_slice(&[0xff, 0xff, 0xd0, 1, 2]), 2 => data.push(0xff), _ => {} }
            let (mut r, mut q) = (Reader::new(&data), RefReader { d: &data, pos: 0, buf: 0, bits: 0, fill: 0, marker: None });
            loop {
                let n = rnd(17);
                let (x, y) = (r.get(n).ok(), q.get(n));
                assert_eq!(x, y, "case {case}");
                if x.is_none() { break; }
            }
            assert_eq!(r.marker, q.marker, "case {case}");
            assert_eq!(r.position(), q.pos, "case {case}");
        }
    }
    #[test]
    fn writer_stuffs_and_reader_unstuffs_with_padding() {
        let mut w = Writer::new(16);
        w.put(0xff, 8);
        w.put(0b101, 3);
        w.put(0x3ff, 10);
        w.pad();
        assert_eq!(&w.out[..2], &[0xff, 0x00]);
        let data = w.out.clone();
        let mut r = Reader::new(&data);
        assert_eq!(r.get(8).unwrap(), 0xff);
        assert_eq!(r.get(3).unwrap(), 0b101);
        assert_eq!(r.get(10).unwrap(), 0x3ff);
        assert_eq!(r.finish_interval().unwrap(), Some(0xd9));
        // Truncation: asking for more bits than exist must fail.
        let mut r = Reader::new(&[0xab]);
        assert!(r.get(9).is_err());
        // Zero padding is refused (nonstandard).
        let mut r = Reader::new(&[0b1010_0000]);
        r.get(3).unwrap();
        assert!(r.finish_interval().is_err());
    }
}
