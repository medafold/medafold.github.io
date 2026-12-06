//! In-house DEFLATE (RFC 1951) / zlib (RFC 1950) encoder.
//!
//! * LZ77 over a 32 KiB window with deterministic hash chains and lazy
//!   matching. Work is bounded by a chain limit chosen from the input size,
//!   never from elapsed time, so identical input always yields identical bytes.
//! * The parse is processed in segments of 2^18 symbols. Each segment's symbol
//!   stream is cut into 2048-symbol chunks that are greedily merged while a
//!   merged block is cheaper than its parts; every block is then written as
//!   stored, fixed or dynamic Huffman, whichever is smallest.
//! * Dynamic codes are length-limited (15 bits, 7 for the code-length code)
//!   with a deterministic Kraft-repair step.
use super::inflate::adler32;

pub(crate) struct BitWriter { pub out: Vec<u8>, acc: u64, n: u32 }
impl BitWriter {
    pub fn new(cap: usize) -> Self { Self { out: Vec::with_capacity(cap), acc: 0, n: 0 } }
    #[inline]
    pub fn put(&mut self, v: u32, bits: u32) {
        debug_assert!(bits <= 32);
        self.acc |= u64::from(v) << self.n;
        self.n += bits;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }
    pub fn align(&mut self) { if self.n > 0 { self.put(0, 8 - self.n); } }
    pub fn finish(mut self) -> Vec<u8> { self.align(); self.out }
}

/// Deterministic length-limited Huffman code lengths.
pub(crate) fn huffman_lengths(freqs: &[u32], limit: u8) -> Vec<u8> {
    let mut lens = vec![0u8; freqs.len()];
    let mut leaves: Vec<(u64, usize)> = freqs.iter().enumerate().filter(|(_, &f)| f > 0).map(|(s, &f)| (u64::from(f), s)).collect();
    match leaves.len() {
        0 => return lens,
        1 => { lens[leaves[0].1] = 1; return lens; }
        _ => {}
    }
    leaves.sort_unstable();
    let n = leaves.len();
    // Two-queue Huffman construction. Nodes 0..n are leaves; n.. internal.
    let mut weight: Vec<u64> = leaves.iter().map(|l| l.0).collect();
    let mut children: Vec<(usize, usize)> = Vec::with_capacity(n - 1);
    let (mut li, mut ii) = (0usize, 0usize);
    let pick = |weight: &Vec<u64>, li: &mut usize, ii: &mut usize, internal: usize| -> usize {
        let leaf_ok = *li < n;
        let int_ok = *ii < internal;
        if leaf_ok && (!int_ok || weight[*li] <= weight[n + *ii]) { *li += 1; *li - 1 } else { *ii += 1; n + *ii - 1 }
    };
    for k in 0..n - 1 {
        let a = pick(&weight, &mut li, &mut ii, k);
        let b = pick(&weight, &mut li, &mut ii, k);
        weight.push(weight[a] + weight[b]);
        children.push((a, b));
    }
    let mut depth = vec![0u32; 2 * n - 1];
    for k in (0..n - 1).rev() {
        let d = depth[n + k] + 1;
        depth[children[k].0] = d;
        depth[children[k].1] = d;
    }
    let lim = u32::from(limit);
    let mut sorted_lens: Vec<u32> = (0..n).map(|i| depth[i].min(lim)).collect();
    // Kraft repair: units of 2^-limit.
    let target = 1u64 << lim;
    let mut kraft: u64 = sorted_lens.iter().map(|&l| 1u64 << (lim - l)).sum();
    while kraft > target {
        // Lengthen the least frequent code that can still grow.
        let i = (0..n).find(|&i| sorted_lens[i] < lim).expect("a growable code exists");
        // Prefer the longest such code (smallest Kraft step) for minimal damage.
        let best = (i..n).filter(|&j| sorted_lens[j] < lim).max_by_key(|&j| (sorted_lens[j], std::cmp::Reverse(j))).unwrap_or(i);
        kraft -= 1u64 << (lim - sorted_lens[best] - 1);
        sorted_lens[best] += 1;
    }
    loop {
        let mut changed = false;
        for i in (0..n).rev() {
            let l = sorted_lens[i];
            if l > 1 && kraft + (1u64 << (lim - l)) <= target {
                kraft += 1u64 << (lim - l);
                sorted_lens[i] -= 1;
                changed = true;
            }
        }
        if !changed { break; }
    }
    for (i, &(_, s)) in leaves.iter().enumerate() { lens[s] = sorted_lens[i] as u8; }
    lens
}

/// Canonical codes (RFC 1951 3.2.2), bit-reversed for an LSB-first writer.
pub(crate) fn canonical_reversed(lens: &[u8]) -> Vec<u16> {
    let mut bl_count = [0u16; 16];
    for &l in lens { if l > 0 { bl_count[usize::from(l)] += 1; } }
    let mut next = [0u16; 16];
    let mut code = 0u16;
    for bits in 1..16 { code = (code + bl_count[bits - 1]) << 1; next[bits] = code; }
    lens.iter().map(|&l| {
        if l == 0 { return 0; }
        let c = next[usize::from(l)];
        next[usize::from(l)] += 1;
        let mut r = 0u16;
        for i in 0..l { if c & (1 << i) != 0 { r |= 1 << (l - 1 - i); } }
        r
    }).collect()
}

const LBASE: [u16; 29] = [3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,35,43,51,59,67,83,99,115,131,163,195,227,258];
const LEXT: [u8; 29] = [0,0,0,0,0,0,0,0,1,1,1,1,2,2,2,2,3,3,3,3,4,4,4,4,5,5,5,5,0];
const DBASE: [u16; 30] = [1,2,3,4,5,7,9,13,17,25,33,49,65,97,129,193,257,385,513,769,1025,1537,2049,3073,4097,6145,8193,12289,16385,24577];
const DEXT: [u8; 30] = [0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,6,7,7,8,8,9,9,10,10,11,11,12,12,13,13];
const CL_ORDER: [usize; 19] = [16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,14,1,15];

#[inline]
fn len_code(len: u16) -> usize {
    // Largest base <= len. 29 entries; binary search is cheap and exact.
    match LBASE.binary_search(&len) { Ok(i) => if len == 258 { 28 } else { i }, Err(i) => i - 1 }
}
#[inline]
fn dist_code(d: u16) -> usize {
    match DBASE.binary_search(&d) { Ok(i) => i, Err(i) => i - 1 }
}

#[derive(Clone, Copy)]
struct Sym { v: u16, dist: u16 } // dist == 0: literal v; else match length v.

#[derive(Clone)]
struct Hist { lit: [u32; 286], dist: [u32; 30], raw: usize, start: usize, syms: (usize, usize) }
impl Hist {
    fn new(start: usize, sym_start: usize) -> Self { Self { lit: [0; 286], dist: [0; 30], raw: 0, start, syms: (sym_start, sym_start) } }
    fn add(&mut self, s: Sym) {
        if s.dist == 0 { self.lit[usize::from(s.v)] += 1; self.raw += 1; }
        else { self.lit[257 + len_code(s.v)] += 1; self.dist[dist_code(s.dist)] += 1; self.raw += usize::from(s.v); }
        self.syms.1 += 1;
    }
    fn merge(&self, o: &Hist) -> Hist {
        let mut h = self.clone();
        for i in 0..286 { h.lit[i] += o.lit[i]; }
        for i in 0..30 { h.dist[i] += o.dist[i]; }
        h.raw += o.raw;
        h.syms.1 = o.syms.1;
        h
    }
}

enum Plan { Stored, Fixed, Dynamic { lit: Vec<u8>, dist: Vec<u8>, cl: Vec<u8>, rle: Vec<(u8, u8)>, hlit: usize, hdist: usize, hclen: usize } }

fn fixed_lit_len(s: usize) -> u64 { match s { 0..=143 => 8, 144..=255 => 9, 256..=279 => 7, _ => 8 } }

fn ensure_two(f: &mut [u32]) {
    let mut used = f.iter().filter(|&&x| x > 0).count();
    for x in f.iter_mut() {
        if used >= 2 { break; }
        if *x == 0 { *x = 1; used += 1; }
    }
}

fn rle_lengths(all: &[u8]) -> Vec<(u8, u8)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < all.len() {
        let v = all[i];
        let mut run = 1;
        while i + run < all.len() && all[i + run] == v { run += 1; }
        i += run;
        if v == 0 {
            while run >= 11 { let r = run.min(138); out.push((18, (r - 11) as u8)); run -= r; }
            if run >= 3 { out.push((17, (run - 3) as u8)); run = 0; }
            for _ in 0..run { out.push((0, 0)); }
        } else {
            out.push((v, 0)); run -= 1;
            while run >= 3 { let r = run.min(6); out.push((16, (r - 3) as u8)); run -= r; }
            for _ in 0..run { out.push((v, 0)); }
        }
    }
    out
}

fn extra_bits(h: &Hist) -> u64 {
    let mut e = 0u64;
    for i in 0..29 { e += u64::from(h.lit[257 + i]) * u64::from(LEXT[i]); }
    for i in 0..30 { e += u64::from(h.dist[i]) * u64::from(DEXT[i]); }
    e
}

/// Returns (bits including the 3-bit block header, plan).
fn plan_block(h: &Hist) -> (u64, Plan) {
    let extra = extra_bits(h);
    let mut lit = h.lit;
    lit[256] = 1;
    let fixed: u64 = 3 + extra + lit.iter().enumerate().map(|(s, &f)| u64::from(f) * fixed_lit_len(s)).sum::<u64>() + h.dist.iter().map(|&f| u64::from(f) * 5).sum::<u64>();
    let blocks = (h.raw.max(1) as u64).div_ceil(65535);
    let stored = blocks * (3 + 7 + 32) + h.raw as u64 * 8;
    let mut lf = lit; ensure_two(&mut lf);
    let mut df = h.dist; ensure_two(&mut df);
    let ll = huffman_lengths(&lf, 15);
    let dl = huffman_lengths(&df, 15);
    let hlit = 257.max(ll.iter().rposition(|&l| l > 0).map_or(0, |p| p + 1));
    let hdist = 1.max(dl.iter().rposition(|&l| l > 0).map_or(0, |p| p + 1));
    let mut all = ll[..hlit].to_vec();
    all.extend_from_slice(&dl[..hdist]);
    let rle = rle_lengths(&all);
    let mut clf = [0u32; 19];
    for &(s, _) in &rle { clf[usize::from(s)] += 1; }
    ensure_two(&mut clf);
    let cl = huffman_lengths(&clf, 7);
    let hclen = 4.max(CL_ORDER.iter().rposition(|&i| cl[i] > 0).map_or(0, |p| p + 1));
    let mut dynamic = 3 + 5 + 5 + 4 + 3 * hclen as u64 + extra;
    for &(s, _) in &rle { dynamic += u64::from(cl[usize::from(s)]) + match s { 16 => 2, 17 => 3, 18 => 7, _ => 0 }; }
    dynamic += lit.iter().zip(&ll).map(|(&f, &l)| u64::from(f) * u64::from(l)).sum::<u64>();
    dynamic += h.dist.iter().zip(&dl).map(|(&f, &l)| u64::from(f) * u64::from(l)).sum::<u64>();
    if stored < fixed && stored < dynamic { return (stored, Plan::Stored); }
    if fixed <= dynamic { return (fixed, Plan::Fixed); }
    (dynamic, Plan::Dynamic { lit: ll, dist: dl, cl, rle, hlit, hdist, hclen })
}

fn write_symbols(w: &mut BitWriter, syms: &[Sym], lc: &[u16], ll: &[u8], dc: &[u16], dl: &[u8]) {
    for s in syms {
        if s.dist == 0 {
            let v = usize::from(s.v);
            w.put(u32::from(lc[v]), u32::from(ll[v]));
        } else {
            let c = len_code(s.v);
            w.put(u32::from(lc[257 + c]), u32::from(ll[257 + c]));
            if LEXT[c] > 0 { w.put(u32::from(s.v - LBASE[c]), u32::from(LEXT[c])); }
            let d = dist_code(s.dist);
            w.put(u32::from(dc[d]), u32::from(dl[d]));
            if DEXT[d] > 0 { w.put(u32::from(s.dist - DBASE[d]), u32::from(DEXT[d])); }
        }
    }
    w.put(u32::from(lc[256]), u32::from(ll[256]));
}

fn emit_block(w: &mut BitWriter, input: &[u8], syms: &[Sym], h: &Hist, plan: Plan, last: bool) {
    match plan {
        Plan::Stored => {
            let data = &input[h.start..h.start + h.raw];
            let pieces: Vec<&[u8]> = if data.is_empty() { vec![data] } else { data.chunks(65535).collect() };
            let count = pieces.len();
            for (i, piece) in pieces.into_iter().enumerate() {
                w.put(u32::from(last && i + 1 == count), 1);
                w.put(0, 2);
                w.align();
                let n = piece.len() as u16;
                w.put(u32::from(n), 16);
                w.put(u32::from(!n), 16);
                w.out.extend_from_slice(piece);
            }
        }
        Plan::Fixed => {
            w.put(u32::from(last), 1);
            w.put(1, 2);
            let ll: Vec<u8> = (0..288).map(|s| fixed_lit_len(s) as u8).collect();
            let lc = canonical_reversed(&ll);
            let dl = vec![5u8; 30];
            let dc = canonical_reversed(&dl);
            write_symbols(w, syms, &lc, &ll, &dc, &dl);
        }
        Plan::Dynamic { lit, dist, cl, rle, hlit, hdist, hclen } => {
            w.put(u32::from(last), 1);
            w.put(2, 2);
            w.put((hlit - 257) as u32, 5);
            w.put((hdist - 1) as u32, 5);
            w.put((hclen - 4) as u32, 4);
            for &i in CL_ORDER.iter().take(hclen) { w.put(u32::from(cl[i]), 3); }
            let cc = canonical_reversed(&cl);
            for &(s, x) in &rle {
                w.put(u32::from(cc[usize::from(s)]), u32::from(cl[usize::from(s)]));
                match s { 16 => w.put(u32::from(x), 2), 17 => w.put(u32::from(x), 3), 18 => w.put(u32::from(x), 7), _ => {} }
            }
            let lc = canonical_reversed(&lit);
            let dc = canonical_reversed(&dist);
            write_symbols(w, syms, &lc, &lit, &dc, &dist);
        }
    }
}

/// Deterministic effort derived only from input size.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Effort { pub max_chain: u32, pub nice: u32, pub lazy: u32 }
impl Effort {
    /// Cheap pass used only to rank filter strategies.
    pub const PROBE: Effort = Effort { max_chain: 8, nice: 32, lazy: 8 };
    pub fn for_len(n: usize) -> Self {
        if n <= 1 << 20 { Effort { max_chain: 256, nice: 258, lazy: 128 } }
        else if n <= 8 << 20 { Effort { max_chain: 128, nice: 258, lazy: 64 } }
        else { Effort { max_chain: 32, nice: 64, lazy: 16 } }
    }
}

const WSIZE: usize = 32768;
const WMASK: usize = WSIZE - 1;
const HBITS: u32 = 16;
const NIL: u32 = u32::MAX;
const SEGMENT_SYMS: usize = 1 << 18;
const CHUNK: usize = 2048;

struct Matcher<'a> { d: &'a [u8], head: Vec<u32>, prev: Vec<u32>, e: Effort }
impl<'a> Matcher<'a> {
    #[inline]
    fn hash(&self, p: usize) -> usize {
        let v = u32::from(self.d[p]) | u32::from(self.d[p + 1]) << 8 | u32::from(self.d[p + 2]) << 16;
        (v.wrapping_mul(0x9E37_79B1) >> (32 - HBITS)) as usize
    }
    #[inline]
    fn insert(&mut self, p: usize) {
        if p + 2 < self.d.len() {
            let h = self.hash(p);
            self.prev[p & WMASK] = self.head[h];
            self.head[h] = p as u32;
        }
    }
    fn find(&self, p: usize, prev_len: u32) -> (u32, u32) {
        let n = self.d.len();
        if p + 2 >= n { return (0, 0); }
        let max = (n - p).min(258);
        let mut chain = self.e.max_chain;
        if prev_len >= 32 { chain >>= 2; }
        let mut best = 2usize;
        let mut best_d = 0usize;
        let mut cand = self.head[self.hash(p)];
        let lowest = p.saturating_sub(WSIZE);
        while cand != NIL && chain > 0 {
            let c = cand as usize;
            if c >= p || c < lowest { break; }
            if self.d[c + best] == self.d[p + best] && self.d[c] == self.d[p] {
                let mut l = 0;
                while l < max && self.d[c + l] == self.d[p + l] { l += 1; }
                if l > best {
                    best = l;
                    best_d = p - c;
                    if l >= max || l as u32 >= self.e.nice { break; }
                }
            }
            let next = self.prev[c & WMASK];
            if next == NIL || next as usize >= c { break; }
            cand = next;
            chain -= 1;
        }
        if best >= 3 && !(best == 3 && best_d > 4096) { (best as u32, best_d as u32) } else { (0, 0) }
    }
}

/// Raw DEFLATE stream of `data`.
pub(crate) fn deflate_raw(data: &[u8], e: Effort) -> Vec<u8> {
    let mut w = BitWriter::new(data.len() / 2 + 64);
    if data.is_empty() {
        w.put(1, 1); w.put(1, 2); w.put(0, 7);
        return w.finish();
    }
    let mut m = Matcher { d: data, head: vec![NIL; 1 << HBITS], prev: vec![NIL; WSIZE], e };
    let n = data.len();
    let mut syms: Vec<Sym> = Vec::with_capacity(SEGMENT_SYMS.min(n) + 16);
    let mut seg_start = 0usize; // input offset of the first symbol in `syms`
    let mut p = 0usize;
    let (mut have_prev, mut prev_len, mut prev_dist) = (false, 0u32, 0u32);
    while p < n {
        let (len, dist) = if have_prev && prev_len >= e.lazy { (0, 0) } else { m.find(p, prev_len) };
        m.insert(p);
        if have_prev && prev_len >= 3 && len <= prev_len {
            syms.push(Sym { v: prev_len as u16, dist: prev_dist as u16 });
            let end = p - 1 + prev_len as usize;
            for q in p + 1..end { m.insert(q); }
            p = end;
            have_prev = false;
            prev_len = 0;
        } else {
            if have_prev { syms.push(Sym { v: u16::from(data[p - 1]), dist: 0 }); }
            have_prev = true;
            prev_len = len;
            prev_dist = dist;
            p += 1;
        }
        if syms.len() >= SEGMENT_SYMS {
            seg_start = flush_segment(&mut w, data, &syms, seg_start, false);
            syms.clear();
        }
    }
    if have_prev { syms.push(Sym { v: u16::from(data[n - 1]), dist: 0 }); }
    flush_segment(&mut w, data, &syms, seg_start, true);
    w.finish()
}

/// Choose block boundaries for one segment and write it. Returns the input
/// offset following the segment.
fn flush_segment(w: &mut BitWriter, data: &[u8], syms: &[Sym], start: usize, last: bool) -> usize {
    let mut chunks: Vec<Hist> = Vec::new();
    let mut off = start;
    for (ci, part) in syms.chunks(CHUNK).enumerate() {
        let mut h = Hist::new(off, ci * CHUNK);
        for &s in part { h.add(s); }
        off += h.raw;
        chunks.push(h);
    }
    if chunks.is_empty() { chunks.push(Hist::new(off, 0)); }
    let mut cost: Vec<u64> = chunks.iter().map(|h| plan_block(h).0).collect();
    // gain[i]: saving from merging chunk i with i+1.
    let gain_of = |a: &Hist, b: &Hist, ca: u64, cb: u64| -> (i64, u64) {
        let c = plan_block(&a.merge(b)).0;
        ((ca + cb) as i64 - c as i64, c)
    };
    let mut gains: Vec<(i64, u64)> = (0..chunks.len().saturating_sub(1)).map(|i| gain_of(&chunks[i], &chunks[i + 1], cost[i], cost[i + 1])).collect();
    loop {
        let Some((i, &(g, c))) = gains.iter().enumerate().max_by_key(|(i, (g, _))| (*g, std::cmp::Reverse(*i))) else { break };
        if g <= 0 { break; }
        let merged = chunks[i].merge(&chunks[i + 1]);
        chunks[i] = merged;
        chunks.remove(i + 1);
        cost[i] = c;
        cost.remove(i + 1);
        gains.remove(i);
        if i < gains.len() { gains[i] = gain_of(&chunks[i], &chunks[i + 1], cost[i], cost[i + 1]); }
        if i > 0 { gains[i - 1] = gain_of(&chunks[i - 1], &chunks[i], cost[i - 1], cost[i]); }
    }
    let count = chunks.len();
    for (k, h) in chunks.iter().enumerate() {
        let (_, plan) = plan_block(h);
        emit_block(w, data, &syms[h.syms.0..h.syms.1], h, plan, last && k + 1 == count);
    }
    off
}

/// Complete zlib stream (header, DEFLATE data, Adler-32).
pub(crate) fn zlib_compress(data: &[u8], e: Effort) -> Vec<u8> {
    // CMF 0x78 (32K window), FLG 0xDA (level 3 hint, FCHECK valid).
    let mut out = vec![0x78, 0xda];
    out.extend_from_slice(&deflate_raw(data, e));
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::inflate::{inflate_raw, inflate_zlib};
    fn rng(seed: u64) -> impl FnMut() -> u64 { let mut s = seed; move || { s ^= s << 13; s ^= s >> 7; s ^= s << 17; s } }
    fn roundtrip(data: &[u8]) {
        for e in [Effort::for_len(0), Effort::for_len(10 << 20), Effort { max_chain: 1, nice: 3, lazy: 3 }] {
            let z = zlib_compress(data, e);
            assert_eq!(inflate_zlib(&z, data.len()).unwrap(), data);
            // Independent decoder (miniz_oxide via the image crate's png stack is
            // not public); the PNG-level tests cross-check with image's decoder.
        }
    }
    #[test]
    fn roundtrips_edge_cases() {
        roundtrip(b"");
        roundtrip(b"a");
        roundtrip(b"ab");
        roundtrip(b"abcabcabcabcabcabcabcabc");
        roundtrip(&vec![0u8; 100_000]); // long runs, overlapping copies, length 258
        let mut r = rng(7);
        let random: Vec<u8> = (0..70_000).map(|_| r() as u8).collect();
        roundtrip(&random); // incompressible -> stored blocks > 65535
        let mut skew: Vec<u8> = (0..50_000).map(|i| if i % 97 == 0 { (r() % 7) as u8 } else { 1 }).collect();
        skew.extend((0..40_000).map(|i| (i % 251) as u8));
        roundtrip(&skew);
        // Exact 32 KiB distance.
        let mut far = random[..40_000].to_vec();
        let pattern = far[..300].to_vec();
        far[32_768..32_768 + 300].copy_from_slice(&pattern);
        roundtrip(&far);
        // Crosses segment boundaries.
        let big: Vec<u8> = (0..(3 << 20) + 777).map(|i| ((i / 3) % 256 ^ (i % 13)) as u8).collect();
        roundtrip(&big);
    }
    #[test]
    fn compresses_and_is_deterministic() {
        let data: Vec<u8> = (0..200_000).map(|i| ((i * 7) % 61) as u8).collect();
        let a = zlib_compress(&data, Effort::for_len(data.len()));
        let b = zlib_compress(&data, Effort::for_len(data.len()));
        assert_eq!(a, b);
        assert!(a.len() < data.len() / 20);
        assert!(inflate_raw(&a[2..a.len() - 4], data.len()).is_ok());
    }
    #[test]
    fn length_limited_codes_are_complete_and_bounded() {
        // Fibonacci frequencies force deep unbounded trees.
        let mut f = vec![0u32; 30];
        let (mut a, mut b) = (1u32, 1u32);
        for x in f.iter_mut() { *x = a; let t = a.saturating_add(b); a = b; b = t; }
        for limit in [7u8, 9, 15] {
            let l = huffman_lengths(&f, limit);
            assert!(l.iter().all(|&x| x >= 1 && x <= limit));
            let kraft: f64 = l.iter().map(|&x| 0.5f64.powi(i32::from(x))).sum();
            assert!((kraft - 1.0).abs() < 1e-12, "complete code, limit {limit}");
        }
        assert_eq!(huffman_lengths(&[0, 5, 0], 15), vec![0, 1, 0]);
    }
}
