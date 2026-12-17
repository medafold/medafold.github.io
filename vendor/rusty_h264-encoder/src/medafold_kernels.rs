//! Medafold-owned replacements for the encoder's portable cost kernels.
//!
//! SATD and SAD price every motion-search candidate and mode decision; on a
//! typical clip they were over half of all encoder instructions. These run on
//! every build without the crate's `asm` feature, which is every Medafold build:
//! the web build is wasm32, where the crate's assembly kernels do not exist, and
//! the native build uses the same features so both write the same bytes.
//!
//! Each kernel has a SIMD path, compiled where 128-bit integer SIMD exists at
//! compile time (SSE2 on x86-64, NEON on aarch64, SIMD128 on wasm32 when built
//! with `-C target-feature=+simd128`), and a scalar path. Both return exactly
//! what the code they replace returned, so the bitstream does not change;
//! `tests` pins that against the upstream reference. The file has no
//! dependencies on the rest of the crate, so Medafold's own test suite compiles
//! and checks it too (`src/lib.rs`, `vendored_kernels`).

/// SATD of a `w`×`h` block (`w`, `h` multiples of 4): Σ|H·D·Hᵀ| over its 4×4
/// sub-blocks, where D is `src − pred` and H the 4-point Hadamard matrix.
///
/// The upstream portable path copied every residual into a zeroed
/// `[[i32; 16]; 16]` scratch array and then transposed it into SIMD lanes; that
/// copy alone was over a third of all encoder instructions on a typical clip.
/// Here the residual is transformed where it is read. The SATD of a separable
/// Hadamard does not depend on the order of the two passes or of the output
/// coefficients, and the last butterfly can be folded into
/// `|x + y| + |x − y| = 2·max(|x|, |y|)`, so the sum is exactly the reference's.
#[inline]
pub(crate) fn satd(src: &[u8], ss: usize, pred: &[u8], ps: usize, w: usize, h: usize) -> i64 {
    #[cfg(any(all(target_arch = "x86_64", target_feature = "sse2"), all(target_arch = "aarch64", target_feature = "neon"), all(target_arch = "wasm32", target_feature = "simd128")))]
    if w % 8 == 0 && h % 8 == 0 {
        let mut total = 0u32;
        for by in (0..h).step_by(8) {
            for bx in (0..w).step_by(8) {
                total += satd_8x8_simd(&src[by * ss + bx..], ss, &pred[by * ps + bx..], ps);
            }
        }
        return total as i64;
    }
    satd_scalar(src, ss, pred, ps, w, h)
}

/// Scalar [`satd`]: the only path where the target has no 128-bit SIMD (the
/// default wasm32 build), and the path for 4-pixel-wide partitions.
fn satd_scalar(src: &[u8], ss: usize, pred: &[u8], ps: usize, w: usize, h: usize) -> i64 {
    let mut total = 0u32;
    for by in 0..h / 4 {
        let (s, p) = (&src[by * 4 * ss..], &pred[by * 4 * ps..]);
        total += match w {
            16 => strip::<16>(s, ss, p, ps),
            8 => strip::<8>(s, ss, p, ps),
            4 => strip::<4>(s, ss, p, ps),
            _ => (0..w / 4).map(|b| strip::<4>(&s[b * 4..], ss, &p[b * 4..], ps)).sum(),
        };
    }
    total as i64
}

/// SATD of one 4-row strip `W` pixels wide (see [`satd`]): one 4×4 block at a
/// time, entirely in locals (row arrays would live in wasm32 linear memory).
#[inline(always)]
fn strip<const W: usize>(src: &[u8], ss: usize, pred: &[u8], ps: usize) -> u32 {
    let (s0, s1, s2, s3) = (&src[..W], &src[ss..ss + W], &src[2 * ss..2 * ss + W], &src[3 * ss..3 * ss + W]);
    let (p0, p1, p2, p3) = (&pred[..W], &pred[ps..ps + W], &pred[2 * ps..2 * ps + W], &pred[3 * ps..3 * ps + W]);
    let mut acc = 0u32;
    for k in (0..W).step_by(4) {
        // Vertical butterflies of column k + j, giving the four transformed rows.
        let col = |j: usize| {
            let d0 = s0[k + j] as i32 - p0[k + j] as i32;
            let d1 = s1[k + j] as i32 - p1[k + j] as i32;
            let d2 = s2[k + j] as i32 - p2[k + j] as i32;
            let d3 = s3[k + j] as i32 - p3[k + j] as i32;
            let (a, b, c, d) = (d0 + d1, d0 - d1, d2 + d3, d2 - d3);
            [a + c, a - c, b - d, b + d]
        };
        let (c0, c1, c2, c3) = (col(0), col(1), col(2), col(3));
        for r in 0..4 {
            let (a, b) = (c0[r] + c1[r], c0[r] - c1[r]);
            let (c, d) = (c2[r] + c3[r], c2[r] - c3[r]);
            acc += 2 * (a.unsigned_abs().max(c.unsigned_abs()) + b.unsigned_abs().max(d.unsigned_abs()));
        }
    }
    acc
}

/// SATD of one 8×8 tile (four 4×4 blocks) in 16-bit lanes, x264's layout: the
/// vertical 4-point Hadamard runs across rows 0–3 and 4–7, an 8×8 transpose
/// turns columns into vectors, and the horizontal transform is the same
/// vertical butterfly again, its last stage folded into
/// `|x + y| + |x − y| = 2·max(|x|, |y|)`. Every intermediate fits in i16
/// (|value| ≤ 2040 before the folded stage).
#[cfg(any(all(target_arch = "x86_64", target_feature = "sse2"), all(target_arch = "aarch64", target_feature = "neon"), all(target_arch = "wasm32", target_feature = "simd128")))]
#[inline]
fn satd_8x8_simd(src: &[u8], ss: usize, pred: &[u8], ps: usize) -> u32 {
    use wide::i16x8;
    let row = |r: usize| {
        let (s, p) = (&src[r * ss..r * ss + 8], &pred[r * ps..r * ps + 8]);
        let mut d = [0i16; 8];
        for i in 0..8 {
            d[i] = s[i] as i16 - p[i] as i16;
        }
        i16x8::from(d)
    };
    let h4 = |a: i16x8, b: i16x8, c: i16x8, d: i16x8| {
        let (s0, s1, s2, s3) = (a + b, a - b, c + d, c - d);
        [s0 + s2, s0 - s2, s1 - s3, s1 + s3]
    };
    let [v0, v1, v2, v3] = h4(row(0), row(1), row(2), row(3));
    let [v4, v5, v6, v7] = h4(row(4), row(5), row(6), row(7));
    let [t0, t1, t2, t3, t4, t5, t6, t7] = i16x8::transpose([v0, v1, v2, v3, v4, v5, v6, v7]);
    let fold = |a: i16x8, b: i16x8, c: i16x8, d: i16x8| {
        let (s0, s1, s2, s3) = (a + b, a - b, c + d, c - d);
        s0.abs().max(s2.abs()) + s1.abs().max(s3.abs())
    };
    let m = fold(t0, t1, t2, t3) + fold(t4, t5, t6, t7);
    2 * m.dot(i16x8::splat(1)).reduce_add() as u32
}

/// SAD of a `w`×`h` block (`src` stride `ss`, `r` stride `rs`). Same value as
/// the upstream scalar loop; 8-wide rows in 16-bit lanes where SIMD exists.
#[inline]
pub(crate) fn sad(src: &[u8], ss: usize, r: &[u8], rs: usize, w: usize, h: usize) -> i64 {
    #[cfg(any(all(target_arch = "x86_64", target_feature = "sse2"), all(target_arch = "aarch64", target_feature = "neon"), all(target_arch = "wasm32", target_feature = "simd128")))]
    if w % 8 == 0 && w <= 16 && h <= 64 {
        use wide::i16x8;
        let mut acc = i16x8::splat(0);
        for dy in 0..h {
            let (a, b) = (&src[dy * ss..dy * ss + w], &r[dy * rs..dy * rs + w]);
            for x in (0..w).step_by(8) {
                let mut d = [0i16; 8];
                for i in 0..8 {
                    d[i] = a[x + i] as i16 - b[x + i] as i16;
                }
                // ≤ 255 per row and lane; h ≤ 64 rows and w ≤ 16 keep it < 2^15.
                acc += i16x8::from(d).abs();
            }
        }
        return acc.dot(i16x8::splat(1)).reduce_add() as i64;
    }
    let mut sad = 0u32;
    for dy in 0..h {
        let a = &src[dy * ss..][..w];
        let b = &r[dy * rs..][..w];
        sad += a.iter().zip(b).map(|(&x, &y)| x.abs_diff(y) as u32).sum::<u32>();
    }
    sad as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec;

    /// `satd` (SIMD and scalar paths) equals the upstream reference (`satd_4x4_sum` over copied residual
    /// blocks) for every partition shape the encoder uses, on random data and on
    /// the extremes (±255 everywhere, ±255 checkerboards).
    #[test]
    fn satd_matches_upstream_reference() {
        let mut seed = 0x9e37_79b9u32;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for case in 0..3000 {
            let (ss, ps) = (40usize, 24usize);
            let mut src = vec![0u8; ss * 16];
            let mut pred = vec![0u8; ps * 16];
            for (i, v) in src.iter_mut().enumerate() {
                *v = match case % 5 { 0 => 255, 1 => (i % 2) as u8 * 255, 2 => 0, _ => rnd() as u8 };
            }
            for (i, v) in pred.iter_mut().enumerate() {
                *v = match case % 5 { 0 => 0, 1 => ((i + 1) % 2) as u8 * 255, 2 => 255, _ => rnd() as u8 };
            }
            for &(w, h) in &[(16, 16), (16, 8), (8, 16), (8, 8), (8, 4), (4, 8), (4, 4), (12, 4), (16, 4)] {
                let mut blocks = vec![];
                for by in 0..h / 4 {
                    for bx in 0..w / 4 {
                        let mut b = [0i32; 16];
                        for dy in 0..4 {
                            for dx in 0..4 {
                                b[dy * 4 + dx] = src[(by * 4 + dy) * ss + bx * 4 + dx] as i32
                                    - pred[(by * 4 + dy) * ps + bx * 4 + dx] as i32;
                            }
                        }
                        blocks.push(b);
                    }
                }
                let want = rusty_h264_common::transform::satd_4x4_sum(&blocks);
                assert_eq!(satd(&src, ss, &pred, ps, w, h), want, "{w}x{h} case {case}");
                assert_eq!(satd_scalar(&src, ss, &pred, ps, w, h), want, "{w}x{h} case {case}");
                let sad_want: i64 = (0..h)
                    .flat_map(|y| (0..w).map(move |x| (y, x)))
                    .map(|(y, x)| src[y * ss + x].abs_diff(pred[y * ps + x]) as i64)
                    .sum();
                assert_eq!(sad(&src, ss, &pred, ps, w, h), sad_want, "sad {w}x{h} case {case}");
            }
        }
    }
}
