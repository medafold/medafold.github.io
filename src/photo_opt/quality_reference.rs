//! The original (pre-optimization) implementation of `evaluate`, kept for
//! tests only: the optimized version must produce bit-identical metrics.
use super::*;

struct Luma<'a> { img: &'a Image<'a>, lut: &'a [f64; 256] }
impl Luma<'_> {
    #[inline]
    fn row(&self, y: usize, out: &mut [f64]) {
        let w = self.img.width;
        let c = self.img.channels;
        let row = &self.img.data[y * w * c..(y + 1) * w * c];
        for x in 0..w {
            out[x] = if c == 1 { self.lut[usize::from(row[x])] } else {
                let p = &row[x * c..x * c + 3];
                0.2126 * self.lut[usize::from(p[0])] + 0.7152 * self.lut[usize::from(p[1])] + 0.0722 * self.lut[usize::from(p[2])]
            };
        }
    }
}

/// Rolling window of luminance rows y-1..=y+8 (clamped) for a band.
struct Band { rows: Vec<Vec<f64>>, first: isize }
impl Band {
    fn load(l: &Luma, y0: usize, h: usize, w: usize) -> Band {
        let first = y0 as isize - 1;
        let n = 10.min(h - y0 + 2);
        let mut rows = Vec::with_capacity(n);
        for k in 0..n {
            let y = (first + k as isize).clamp(0, h as isize - 1) as usize;
            let mut r = vec![0.0; w];
            l.row(y, &mut r);
            rows.push(r);
        }
        Band { rows, first }
    }
    #[inline]
    fn at(&self, x: isize, y: isize, w: usize, h: usize) -> f64 {
        let y = y.clamp(0, h as isize - 1);
        let idx = (y - self.first).clamp(0, self.rows.len() as isize - 1) as usize;
        self.rows[idx][x.clamp(0, w as isize - 1) as usize]
    }
    #[inline]
    fn sobel(&self, x: usize, y: usize, w: usize, h: usize) -> (f64, f64) {
        let (x, y) = (x as isize, y as isize);
        let p = |dx: isize, dy: isize| self.at(x + dx, y + dy, w, h);
        let gx = (p(1, -1) + 2.0 * p(1, 0) + p(1, 1)) - (p(-1, -1) + 2.0 * p(-1, 0) + p(-1, 1));
        let gy = (p(-1, 1) + 2.0 * p(0, 1) + p(1, 1)) - (p(-1, -1) + 2.0 * p(0, -1) + p(1, -1));
        (gx / 8.0, gy / 8.0)
    }
}


/// Compute every metric. Panics never; mismatched shapes return an error.
pub(crate) fn evaluate(a: &Image, b: &Image) -> Result<Metrics, String> {
    if a.width != b.width || a.height != b.height || a.channels != b.channels || a.width == 0 || a.height == 0 {
        return Err("quality reference and candidate shapes differ".into());
    }
    if !matches!(a.channels, 1 | 3) { return Err("unsupported channel layout for quality metrics".into()); }
    let need = a.width.checked_mul(a.height).and_then(|v| v.checked_mul(a.channels)).ok_or("size overflow")?;
    if a.data.len() != need || b.data.len() != need { return Err("buffer length mismatch".into()); }
    let (w, h, c) = (a.width, a.height, a.channels);
    let lut = linear_lut();
    let (detail_loss, dark_detail_loss) = detail_loss(a, b, &lut);
    let (la, lb) = (Luma { img: a, lut: &lut }, Luma { img: b, lut: &lut });
    let mut hist = [0u64; 256];
    let mut sq: u64 = 0;
    let (mut ssim_sum, mut ssim_weight, mut worst_ssim) = (0.0f64, 0.0f64, 1.0f64);
    let mut worst_rmse = 0.0f64;
    let (mut edge_num, mut edge_den, mut worst_edge, mut any_edge) = (0.0f64, 0.0f64, 0.0f64, false);
    let (mut worst_smooth, mut any_smooth) = (0.0f64, false);
    let mut h_ssim = Hist::new(-1.0, 1.0, 0.001);
    let mut h_rmse = Hist::new(0.0, 128.0, 0.01);
    let mut h_edge = Hist::new(0.0, 4.0, 0.001);
    let mut h_smooth = Hist::new(0.0, 64.0, 0.01);
    let (mut blk_b, mut blk_bn, mut blk_i, mut blk_in) = (0u64, 0u64, 0u64, 0u64);
    let step_err = |p: usize, q: usize| -> u64 {
        let d = (i32::from(b.data[p]) - i32::from(b.data[q])) - (i32::from(a.data[p]) - i32::from(a.data[q]));
        u64::from(d.unsigned_abs())
    };
    const C1: f64 = 0.0001; // (0.01 * L)^2, L = 1
    const C2: f64 = 0.0009; // (0.03 * L)^2
    for y0 in (0..h).step_by(8) {
        let (ba, bb) = (Band::load(&la, y0, h, w), Band::load(&lb, y0, h, w));
        let th = 8.min(h - y0);
        for x0 in (0..w).step_by(8) {
            let tw = 8.min(w - x0);
            let n = (tw * th) as f64;
            let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0, 0.0, 0.0, 0.0, 0.0);
            let mut tile_sq: u64 = 0;
            let (mut t_num, mut t_den, mut strong) = (0.0, 0.0, 0usize);
            let mut max_grad = 0.0f64;
            for y in y0..y0 + th {
                for x in x0..x0 + tw {
                    let base = (y * w + x) * c;
                    for k in 0..c {
                        let d = i32::from(a.data[base + k]) - i32::from(b.data[base + k]);
                        hist[d.unsigned_abs() as usize] += 1;
                        tile_sq += (d * d) as u64;
                    }
                    let ya = ba.at(x as isize, y as isize, w, h);
                    let yb = bb.at(x as isize, y as isize, w, h);
                    sa += ya; sb += yb; saa += ya * ya; sbb += yb * yb; sab += ya * yb;
                    let (gax, gay) = ba.sobel(x, y, w, h);
                    let mag = (gax * gax + gay * gay).sqrt();
                    max_grad = max_grad.max(mag);
                    if mag >= STRONG_EDGE {
                        let (gbx, gby) = bb.sobel(x, y, w, h);
                        let e = ((gax - gbx).powi(2) + (gay - gby).powi(2)).sqrt();
                        t_num += e; t_den += mag; strong += 1;
                    }
                }
            }
            sq += tile_sq;
            let rmse = (tile_sq as f64 / (n * c as f64)).sqrt();
            worst_rmse = worst_rmse.max(rmse);
            h_rmse.add(rmse);
            let (ma, mb) = (sa / n, sb / n);
            let va = (saa / n - ma * ma).max(0.0);
            let vb = (sbb / n - mb * mb).max(0.0);
            let cov = sab / n - ma * mb;
            let ssim = ((2.0 * ma * mb + C1) * (2.0 * cov + C2)) / ((ma * ma + mb * mb + C1) * (va + vb + C2));
            let ssim = ssim.clamp(-1.0, 1.0);
            ssim_sum += ssim * n;
            ssim_weight += n;
            worst_ssim = worst_ssim.min(ssim);
            h_ssim.add(ssim);
            if strong > 0 {
                any_edge = true;
                edge_num += t_num;
                edge_den += t_den;
                if strong >= 4 { let e = t_num / (t_den + 1e-9); worst_edge = worst_edge.max(e); h_edge.add(e); }
            }
            if max_grad < SMOOTH && tw * th >= 16 {
                any_smooth = true;
                worst_smooth = worst_smooth.max(rmse);
                h_smooth.add(rmse);
                for y in y0..y0 + th {
                    for x in x0..x0 + tw {
                        let base = (y * w + x) * c;
                        for k in 0..c {
                            if x > 0 {
                                let e = step_err(base + k, base - c + k);
                                if x == x0 { blk_b += e; blk_bn += 1; } else { blk_i += e; blk_in += 1; }
                            }
                            if y > 0 {
                                let e = step_err(base + k, base - w * c + k);
                                if y == y0 { blk_b += e; blk_bn += 1; } else { blk_i += e; blk_in += 1; }
                            }
                        }
                    }
                }
            }
        }
    }
    let total: u64 = hist.iter().sum();
    let p99_rank = (total as f64 * 0.99).ceil() as u64;
    let mut acc = 0u64;
    let mut p99 = 0u8;
    for (v, &cnt) in hist.iter().enumerate() { acc += cnt; if acc >= p99_rank { p99 = v as u8; break; } }
    let max_error = hist.iter().rposition(|&x| x > 0).unwrap_or(0) as u8;
    let mse = sq as f64 / total as f64;
    Ok(Metrics {
        identical: sq == 0,
        psnr: if mse == 0.0 { None } else { Some(10.0 * (65025.0 / mse).log10()) },
        ssim_mean: ssim_sum / ssim_weight,
        worst_tile_ssim: worst_ssim,
        p99_error: p99,
        max_error,
        worst_tile_rmse: worst_rmse,
        edge_error: any_edge.then(|| edge_num / (edge_den + 1e-9)),
        worst_tile_edge_error: any_edge.then_some(worst_edge),
        smooth_rmse: any_smooth.then_some(worst_smooth),
        // Percentiles never report better than the exact extremes.
        tile_ssim_p1: h_ssim.low(0.01).max(worst_ssim),
        tile_rmse_p99: h_rmse.high(0.99).min(worst_rmse),
        tile_edge_error_p99: (h_edge.n > 0).then(|| h_edge.high(0.99).min(worst_edge)),
        smooth_rmse_p99: any_smooth.then(|| h_smooth.high(0.99).min(worst_smooth)),
        detail_loss, dark_detail_loss,
        smooth_blocking: (blk_bn >= MIN_BLOCKING_TILES * 16 * c as u64 && blk_in > 0).then(|| {
            let (bd, inner) = (blk_b as f64 / blk_bn as f64, blk_i as f64 / blk_in as f64);
            (bd - inner).max(0.0) / (1.0 + inner)
        }),
    })
}

/// L* rows y0-2 ..= y0+9 (clamped) for one 8-row band, from index `from`.
fn lstar_rows(img: &Image, lin: &[f64; 256], ls: &LStar, y0: usize, out: &mut [Vec<f64>], from: usize) {
    let (w, h, c) = (img.width, img.height, img.channels);
    for (k, row) in out.iter_mut().enumerate().skip(from) {
        let y = (y0 as isize - 2 + k as isize).clamp(0, h as isize - 1) as usize;
        let src = &img.data[y * w * c..(y + 1) * w * c];
        for x in 0..w {
            let yl = if c == 1 { lin[usize::from(src[x])] } else {
                let p = &src[x * c..x * c + 3];
                0.2126 * lin[usize::from(p[0])] + 0.7152 * lin[usize::from(p[1])] + 0.0722 * lin[usize::from(p[2])]
            };
            row[x] = ls.of(yl);
        }
    }
}

/// 3x3 high-pass (value minus the mean of its clamped 3x3 neighbourhood) of
/// rows y0-1 ..= y0+8 from the L* rows y0-2 ..= y0+9, from index `from`.
fn highpass(l: &[Vec<f64>], w: usize, out: &mut [Vec<f64>], from: usize) {
    for (k, row) in out.iter_mut().enumerate().skip(from) {
        let (r0, r1, r2) = (&l[k], &l[k + 1], &l[k + 2]);
        for x in 0..w {
            let (xm, xp) = (x.saturating_sub(1), (x + 1).min(w - 1));
            let s = r0[xm] + r0[x] + r0[xp] + r1[xm] + r1[x] + r1[xp] + r2[xm] + r2[x] + r2[xp];
            row[x] = r1[x] - s / 9.0;
        }
    }
}

/// Faint-detail loss: (worst region, worst dark region).
///
/// Detail pixels are reference high-pass pixels above the tile's noise
/// threshold, in tiles with a quiet background, with at least two same-sign
/// neighbours above the same threshold (lines, strokes, small blobs; isolated
/// noise rarely qualifies). Per 32x32 region with at least 16 detail pixels,
/// loss = sum (Ha - Hb)^2 / sum Ha^2 over them: 0 when the candidate keeps
/// the detail, 1 when it flattens it.
fn detail_loss(a: &Image, b: &Image, lin: &[f64; 256]) -> (Option<f64>, Option<f64>) {
    let (w, h) = (a.width, a.height);
    let ls = LStar::new();
    let mut la = vec![vec![0.0; w]; 12];
    let mut lb = vec![vec![0.0; w]; 12];
    let mut ha = vec![vec![0.0; w]; 10];
    let mut hb = vec![vec![0.0; w]; 10];
    let nreg = w.div_ceil(DETAIL_REGION);
    // Per region column: sum Ha^2, sum (Ha-Hb)^2, detail pixels, sum L*, pixels.
    let mut acc = vec![(0.0f64, 0.0f64, 0u32, 0.0f64, 0u32); nreg];
    let (mut worst, mut worst_dark): (Option<f64>, Option<f64>) = (None, None);
    let mut tile = [0.0f64; 64];
    for y0 in (0..h).step_by(8) {
        // Rolling buffers: after the first band, the previous band's last
        // rows are this band's first ones (clamping included), so only the 8
        // new rows are computed.
        let from = if y0 == 0 { 0 } else {
            for v in [&mut la, &mut lb, &mut ha, &mut hb] { v.rotate_left(8); }
            usize::MAX
        };
        lstar_rows(a, lin, &ls, y0, &mut la, from.min(4));
        lstar_rows(b, lin, &ls, y0, &mut lb, from.min(4));
        highpass(&la, w, &mut ha, from.min(2));
        highpass(&lb, w, &mut hb, from.min(2));
        let th = 8.min(h - y0);
        // ha[k] is row y0 - 1 + k.
        for x0 in (0..w).step_by(8) {
            let tw = 8.min(w - x0);
            let r = &mut acc[x0 / DETAIL_REGION];
            r.3 += la[2..2 + th].iter().map(|row| row[x0..x0 + tw].iter().sum::<f64>()).sum::<f64>();
            r.4 += (tw * th) as u32;
            if tw * th < 16 { continue; }
            let mut n = 0;
            for row in &ha[1..=th] { for v in &row[x0..x0 + tw] { tile[n] = v.abs(); n += 1; } }
            let mid = n / 2;
            let (_, med, _) = tile[..n].select_nth_unstable_by(mid, f64::total_cmp);
            let sigma = 1.4826 * *med;
            if sigma > DETAIL_QUIET { continue; }
            let thr = DETAIL_FLOOR.max(DETAIL_K * sigma);
            for k in 1..=th {
                let y = y0 + k - 1;
                for x in x0..x0 + tw {
                    let v = ha[k][x];
                    if v.abs() < thr { continue; }
                    let mut same = 0;
                    for dy in -1isize..=1 {
                        let yy = y as isize + dy;
                        if yy < 0 || yy >= h as isize { continue; }
                        for dx in -1isize..=1 {
                            let xx = x as isize + dx;
                            if (dx == 0 && dy == 0) || xx < 0 || xx >= w as isize { continue; }
                            let u = ha[(k as isize + dy) as usize][xx as usize];
                            if u.abs() >= thr && (u > 0.0) == (v > 0.0) { same += 1; }
                        }
                    }
                    if same < 2 { continue; }
                    let d = v - hb[k][x];
                    r.0 += v * v; r.1 += d * d; r.2 += 1;
                }
            }
        }
        if (y0 + 8) % DETAIL_REGION == 0 || y0 + 8 >= h {
            for r in acc.iter_mut() {
                if r.2 >= DETAIL_MIN_PX && r.0 > 0.0 {
                    let loss = r.1 / r.0;
                    worst = Some(worst.map_or(loss, |v: f64| v.max(loss)));
                    if r.3 / f64::from(r.4) <= DARK_L { worst_dark = Some(worst_dark.map_or(loss, |v: f64| v.max(loss))); }
                }
                *r = (0.0, 0.0, 0, 0.0, 0);
            }
        }
    }
    (worst, worst_dark)
}

