//! PNG scanline filters (W3C PNG 3rd edition, section 7.3 / 9).
//! Arithmetic is on unsigned bytes modulo 256; `bpp` is the filter byte
//! distance: max(1, ceil(bits_per_pixel / 8)).

#[inline]
pub(crate) fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let pa = (p - i16::from(a)).abs();
    let pb = (p - i16::from(b)).abs();
    let pc = (p - i16::from(c)).abs();
    // Tie order mandated by the specification: a, then b, then c.
    if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c }
}

/// Reverse one filtered row in place. `prev` is the previous *reconstructed* row (zeros for the first row).
pub(crate) fn unfilter(kind: u8, row: &mut [u8], prev: &[u8], bpp: usize) -> bool {
    let n = row.len();
    match kind {
        0 => {}
        1 => for i in bpp..n { row[i] = row[i].wrapping_add(row[i - bpp]); },
        2 => for i in 0..n { row[i] = row[i].wrapping_add(prev[i]); },
        3 => for i in 0..n {
            let a = if i >= bpp { u16::from(row[i - bpp]) } else { 0 };
            row[i] = row[i].wrapping_add(((a + u16::from(prev[i])) / 2) as u8);
        },
        4 => for i in 0..n {
            let a = if i >= bpp { row[i - bpp] } else { 0 };
            let c = if i >= bpp { prev[i - bpp] } else { 0 };
            row[i] = row[i].wrapping_add(paeth(a, prev[i], c));
        },
        _ => return false,
    }
    true
}

/// Filter one raw row into `out` (without the filter-type byte).
pub(crate) fn filter(kind: u8, row: &[u8], prev: &[u8], bpp: usize, out: &mut [u8]) {
    let n = row.len();
    for i in 0..n {
        let a = if i >= bpp { row[i - bpp] } else { 0 };
        let b = prev[i];
        let c = if i >= bpp { prev[i - bpp] } else { 0 };
        out[i] = row[i].wrapping_sub(match kind {
            0 => 0,
            1 => a,
            2 => b,
            3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
            _ => paeth(a, b, c),
        });
    }
}

/// Deterministic per-row strategies. Every strategy produces a legal
/// filtered stream; the caller chooses by actual compressed size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Strategy { Original, Fixed(u8), MinSum, Entropy }
impl Strategy {
    pub fn name(self) -> String {
        match self {
            Strategy::Original => "original filters".into(),
            Strategy::Fixed(k) => format!("filter {}", ["None", "Sub", "Up", "Average", "Paeth"][usize::from(k.min(4))]),
            Strategy::MinSum => "minimum sum of absolute residuals".into(),
            Strategy::Entropy => "minimum row byte entropy".into(),
        }
    }
}

fn row_cost_minsum(f: &[u8]) -> u64 { f.iter().map(|&v| u64::from((v as i8).unsigned_abs())).sum() }
fn row_cost_entropy(f: &[u8], counts: &mut [u32; 256]) -> f64 {
    counts.fill(0);
    for &v in f { counts[usize::from(v)] += 1; }
    let n = f.len() as f64;
    let mut h = 0.0;
    for &c in counts.iter() { if c > 0 { let p = f64::from(c) / n; h -= f64::from(c) * p.log2(); } }
    h
}

/// Build the complete filtered stream (filter byte + row) for all rows.
pub(crate) fn build_stream(raw: &[u8], height: usize, stride: usize, bpp: usize, strategy: Strategy, original: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.reserve(height * (stride + 1));
    let zero = vec![0u8; stride];
    let mut tmp = vec![0u8; stride];
    let mut best = vec![0u8; stride];
    let mut counts = [0u32; 256];
    for y in 0..height {
        let row = &raw[y * stride..(y + 1) * stride];
        let prev = if y == 0 { &zero[..] } else { &raw[(y - 1) * stride..y * stride] };
        let kind = match strategy {
            Strategy::Original => original[y],
            Strategy::Fixed(k) => k,
            Strategy::MinSum | Strategy::Entropy => {
                let mut chosen = 0u8;
                let mut best_cost = f64::INFINITY;
                for k in 0..5u8 {
                    filter(k, row, prev, bpp, &mut tmp);
                    let c = if strategy == Strategy::MinSum { row_cost_minsum(&tmp) as f64 } else { row_cost_entropy(&tmp, &mut counts) };
                    // Strictly-less keeps the lowest filter index on ties.
                    if c < best_cost { best_cost = c; chosen = k; best.copy_from_slice(&tmp); }
                }
                out.push(chosen);
                out.extend_from_slice(&best);
                continue;
            }
        };
        filter(kind, row, prev, bpp, &mut tmp);
        out.push(kind);
        out.extend_from_slice(&tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paeth_ties_follow_spec_order() {
        assert_eq!(paeth(10, 10, 10), 10);
        assert_eq!(paeth(1, 2, 3), 1); // p=0, pa=1, pb=2, pc=3
        assert_eq!(paeth(5, 9, 7), 7); // p=7, pa=2, pb=2? -> pa<=pb, pa<=pc? pc=0 -> c
        assert_eq!(paeth(9, 5, 7), 7);
        assert_eq!(paeth(3, 7, 5), 5);
        assert_eq!(paeth(255, 0, 0), 255);
        assert_eq!(paeth(4, 6, 5), 5); // pa=1,pb=1,pc=0
        assert_eq!(paeth(4, 6, 2), 6); // p=8 pa=4 pb=2 pc=6 -> b
        assert_eq!(paeth(6, 4, 5), 5);
    }
    fn rng(seed: u64) -> impl FnMut() -> u8 { let mut s = seed; move || { s ^= s << 13; s ^= s >> 7; s ^= s << 17; s as u8 } }
    #[test]
    fn every_filter_inverts_exactly_with_wraparound() {
        let mut r = rng(3);
        for bpp in [1usize, 2, 3, 4, 6, 8] {
            for len in [1usize, 2, 3, 7, 8, 33] {
                let stride = len * bpp;
                let prev: Vec<u8> = (0..stride).map(|_| r()).collect();
                let row: Vec<u8> = (0..stride).map(|i| if i % 3 == 0 { 255 } else { r() }).collect();
                for k in 0..5u8 {
                    let mut f = vec![0u8; stride];
                    filter(k, &row, &prev, bpp, &mut f);
                    assert!(unfilter(k, &mut f, &prev, bpp));
                    assert_eq!(f, row, "filter {k} bpp {bpp}");
                }
            }
        }
        assert!(!unfilter(5, &mut [0u8; 4], &[0u8; 4], 1));
    }
    #[test]
    fn known_vectors() {
        // Sub on [10, 20, 30] with bpp 1 -> [10, 10, 10].
        let mut out = [0u8; 3];
        filter(1, &[10, 20, 30], &[0, 0, 0], 1, &mut out);
        assert_eq!(out, [10, 10, 10]);
        // Average with wrap: a=200, b=100 -> (300/2)=150; 10-150 mod 256 = 116.
        filter(3, &[200, 10], &[0, 100], 1, &mut out[..2]);
        assert_eq!(&out[..2], &[200, 116]);
    }
    #[test]
    fn strategies_produce_legal_streams() {
        let mut r = rng(11);
        let (h, stride, bpp) = (9usize, 12usize, 3usize);
        let raw: Vec<u8> = (0..h * stride).map(|i| if i % 5 == 0 { r() } else { (i % 17) as u8 }).collect();
        let original = vec![4u8; h];
        let mut s = Vec::new();
        for st in [Strategy::Original, Strategy::Fixed(0), Strategy::Fixed(4), Strategy::MinSum, Strategy::Entropy] {
            build_stream(&raw, h, stride, bpp, st, &original, &mut s);
            let mut rec = vec![0u8; h * stride];
            for y in 0..h {
                let (done, rest) = rec.split_at_mut(y * stride);
                let row = &mut rest[..stride];
                row.copy_from_slice(&s[y * (stride + 1) + 1..(y + 1) * (stride + 1)]);
                let prev = if y == 0 { vec![0u8; stride] } else { done[(y - 1) * stride..].to_vec() };
                assert!(unfilter(s[y * (stride + 1)], row, &prev, bpp));
            }
            assert_eq!(rec, raw, "{st:?}");
        }
    }
}
