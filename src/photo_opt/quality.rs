//! In-house fidelity metrics for intentionally lossy JPEG candidates.
//!
//! All metrics compare the *prepared* full-resolution reference (after any
//! explicit resize/orientation, before JPEG quantization) with the candidate
//! decoded by the independent `image` decoder. Nothing here is a perceptual
//! certificate; the guards are conservative engineering checks.
//!
//! * PSNR over 8-bit code values (existing contract).
//! * SSIM on linear-light luminance (sRGB EOTF, BT.709 weights) over
//!   non-overlapping 8x8 tiles including partial edge tiles; mean and worst tile.
//! * p99 and maximum absolute code-value error (streaming histogram).
//! * Worst-tile RGB RMSE.
//! * Strong-edge error: Sobel gradient vectors on linear luminance where the
//!   reference magnitude >= 0.08; aggregate and per-tile normalized error.
//! * Smooth-region error: worst RGB RMSE over tiles whose reference gradient
//!   magnitude stays below 0.02 everywhere (banding/blocking in flat areas).
//!
//! Memory is O(width): luminance rows are computed per 8-row band.

pub(crate) const POLICY_VERSION: &str = "medafold-guard-1";

#[derive(Clone, Copy, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Thresholds {
    pub min_ssim_mean: f64,
    pub min_tile_ssim: f64,
    pub max_p99_error: u8,
    pub max_tile_rmse: f64,
    pub max_abs_error: u8,
    pub max_edge_error: f64,
    pub max_tile_edge_error: f64,
    pub max_smooth_rmse: f64,
    pub min_psnr: f64,
}
/// Provisional engineering defaults (see docs/engineering.md for calibration).
pub(crate) const DEFAULT: Thresholds = Thresholds {
    min_ssim_mean: 0.990,
    min_tile_ssim: 0.94,
    max_p99_error: 10,
    max_tile_rmse: 12.0,
    max_abs_error: 32,
    max_edge_error: 0.15,
    max_tile_edge_error: 0.30,
    max_smooth_rmse: 4.0,
    min_psnr: 0.0,
};

#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Metrics {
    pub identical: bool,
    pub psnr: Option<f64>,
    pub ssim_mean: f64,
    pub worst_tile_ssim: f64,
    pub p99_error: u8,
    pub max_error: u8,
    pub worst_tile_rmse: f64,
    /// None when the reference has no strong edges (not applicable).
    pub edge_error: Option<f64>,
    pub worst_tile_edge_error: Option<f64>,
    /// None when the reference has no smooth tiles.
    pub smooth_rmse: Option<f64>,
}

pub(crate) struct Image<'a> { pub width: usize, pub height: usize, pub channels: usize, pub data: &'a [u8] }

fn linear_lut() -> [f64; 256] {
    let mut t = [0.0; 256];
    for (i, v) in t.iter_mut().enumerate() {
        let c = i as f64 / 255.0;
        *v = if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    }
    t
}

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

pub(crate) const STRONG_EDGE: f64 = 0.08;
pub(crate) const SMOOTH: f64 = 0.02;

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
    let (la, lb) = (Luma { img: a, lut: &lut }, Luma { img: b, lut: &lut });
    let mut hist = [0u64; 256];
    let mut sq: u64 = 0;
    let (mut ssim_sum, mut ssim_weight, mut worst_ssim) = (0.0f64, 0.0f64, 1.0f64);
    let mut worst_rmse = 0.0f64;
    let (mut edge_num, mut edge_den, mut worst_edge, mut any_edge) = (0.0f64, 0.0f64, 0.0f64, false);
    let (mut worst_smooth, mut any_smooth) = (0.0f64, false);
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
            let (ma, mb) = (sa / n, sb / n);
            let va = (saa / n - ma * ma).max(0.0);
            let vb = (sbb / n - mb * mb).max(0.0);
            let cov = sab / n - ma * mb;
            let ssim = ((2.0 * ma * mb + C1) * (2.0 * cov + C2)) / ((ma * ma + mb * mb + C1) * (va + vb + C2));
            let ssim = ssim.clamp(-1.0, 1.0);
            ssim_sum += ssim * n;
            ssim_weight += n;
            worst_ssim = worst_ssim.min(ssim);
            if strong > 0 {
                any_edge = true;
                edge_num += t_num;
                edge_den += t_den;
                if strong >= 4 { worst_edge = worst_edge.max(t_num / (t_den + 1e-9)); }
            }
            if max_grad < SMOOTH && tw * th >= 16 {
                any_smooth = true;
                worst_smooth = worst_smooth.max(rmse);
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
    })
}

/// Every active guard must pass. Returns the first failing guard.
pub(crate) fn check(m: &Metrics, t: &Thresholds) -> Result<(), String> {
    if m.identical { return Ok(()); }
    let psnr = m.psnr.unwrap_or(f64::INFINITY);
    if t.min_psnr > 0.0 && psnr < t.min_psnr { return Err(format!("RGB PSNR {psnr:.2} dB below {:.1} dB", t.min_psnr)); }
    if m.ssim_mean < t.min_ssim_mean { return Err(format!("mean SSIM {:.4} below {:.3}", m.ssim_mean, t.min_ssim_mean)); }
    if m.worst_tile_ssim < t.min_tile_ssim { return Err(format!("worst 8x8 tile SSIM {:.4} below {:.2}", m.worst_tile_ssim, t.min_tile_ssim)); }
    if m.p99_error > t.max_p99_error { return Err(format!("p99 code-value error {} above {}", m.p99_error, t.max_p99_error)); }
    if m.worst_tile_rmse > t.max_tile_rmse { return Err(format!("worst tile RMSE {:.2} above {:.1}", m.worst_tile_rmse, t.max_tile_rmse)); }
    if m.max_error > t.max_abs_error { return Err(format!("maximum code-value error {} above {}", m.max_error, t.max_abs_error)); }
    if let Some(e) = m.edge_error { if e > t.max_edge_error { return Err(format!("strong-edge error {e:.3} above {:.2}", t.max_edge_error)); } }
    if let Some(e) = m.worst_tile_edge_error { if e > t.max_tile_edge_error { return Err(format!("worst tile edge error {e:.3} above {:.2}", t.max_tile_edge_error)); } }
    if let Some(e) = m.smooth_rmse { if e > t.max_smooth_rmse { return Err(format!("smooth-region RMSE {e:.2} above {:.1}", t.max_smooth_rmse)); } }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn img(w: usize, h: usize, c: usize, data: &[u8]) -> Image<'_> { Image { width: w, height: h, channels: c, data } }
    fn photo(w: usize, h: usize) -> Vec<u8> {
        (0..w * h).flat_map(|i| {
            let (x, y) = ((i % w) as f64, (i / w) as f64);
            let v = 128.0 + 60.0 * (x / 9.0).sin() * (y / 13.0).cos();
            [v as u8, (v * 0.8) as u8, (255.0 - v) as u8]
        }).collect()
    }
    #[test]
    fn identical_images_are_exact_and_finite() {
        let a = photo(37, 21);
        let m = evaluate(&img(37, 21, 3, &a), &img(37, 21, 3, &a)).unwrap();
        assert!(m.identical && m.psnr.is_none());
        assert!((m.ssim_mean - 1.0).abs() < 1e-12 && m.max_error == 0);
        assert!(check(&m, &Thresholds { min_psnr: 60.0, ..DEFAULT }).is_ok());
    }
    #[test]
    fn psnr_matches_definition() {
        let a = vec![100u8; 4 * 4 * 3];
        let mut b = a.clone();
        b[0] = 110; // one sample off by 10 -> MSE = 100/48
        let m = evaluate(&img(4, 4, 3, &a), &img(4, 4, 3, &b)).unwrap();
        let expect = 10.0 * (65025.0f64 / (100.0 / 48.0)).log10();
        assert!((m.psnr.unwrap() - expect).abs() < 1e-9);
        assert_eq!(m.max_error, 10);
    }
    #[test]
    fn tiny_severe_local_damage_fails_despite_high_psnr() {
        let (w, h) = (256, 256);
        let a = photo(w, h);
        let mut b = a.clone();
        // A 3x3 patch destroyed in a 65k-pixel image: global PSNR stays high.
        for y in 100..103 { for x in 100..103 { for k in 0..3 { b[(y * w + x) * 3 + k] = 255 - a[(y * w + x) * 3 + k]; } } }
        let m = evaluate(&img(w, h, 3, &a), &img(w, h, 3, &b)).unwrap();
        assert!(m.psnr.unwrap() > 38.0, "aggregate passes: {:?}", m.psnr);
        assert!(check(&m, &Thresholds { min_psnr: 38.0, ..DEFAULT }).is_err(), "local guards must fail: {m:?}");
    }
    #[test]
    fn blur_of_text_like_edges_is_rejected() {
        let (w, h) = (64, 32);
        let a: Vec<u8> = (0..w * h).map(|i| if (i % w / 3 + i / w / 5) % 2 == 0 { 20 } else { 235 }).collect();
        let mut b = a.clone();
        for y in 0..h { for x in 1..w - 1 { b[y * w + x] = ((u16::from(a[y * w + x - 1]) + 2 * u16::from(a[y * w + x]) + u16::from(a[y * w + x + 1])) / 4) as u8; } }
        let m = evaluate(&img(w, h, 1, &a), &img(w, h, 1, &b)).unwrap();
        assert!(m.edge_error.is_some());
        assert!(check(&m, &DEFAULT).is_err(), "{m:?}");
    }
    #[test]
    fn banding_in_smooth_gradient_is_rejected() {
        let (w, h) = (128, 64);
        let a: Vec<u8> = (0..w * h).flat_map(|i| { let v = (60 + (i % w) / 4) as u8; [v, v, v] }).collect();
        // Posterize into 16-level bands.
        let b: Vec<u8> = a.iter().map(|&v| v / 16 * 16).collect();
        let m = evaluate(&img(w, h, 3, &a), &img(w, h, 3, &b)).unwrap();
        assert!(m.smooth_rmse.is_some());
        assert!(check(&m, &DEFAULT).is_err(), "{m:?}");
    }
    #[test]
    fn small_noise_passes_and_degenerate_inputs_are_safe() {
        let (w, h) = (40, 40);
        let a = photo(w, h);
        let b: Vec<u8> = a.iter().enumerate().map(|(i, &v)| v.saturating_add((i % 3) as u8)).collect();
        let m = evaluate(&img(w, h, 3, &a), &img(w, h, 3, &b)).unwrap();
        assert!(check(&m, &DEFAULT).is_ok(), "{m:?}");
        // Constant images, 1x1, no edges: finite values, not-applicable edges.
        for (w, h) in [(1usize, 1usize), (3, 17), (9, 9)] {
            let k = vec![0u8; w * h];
            let k2 = vec![255u8; w * h];
            let m = evaluate(&img(w, h, 1, &k), &img(w, h, 1, &k2)).unwrap();
            assert!(m.ssim_mean.is_finite() && m.psnr.unwrap().is_finite());
            assert!(m.edge_error.is_none());
            assert!(check(&m, &DEFAULT).is_err());
        }
        assert!(evaluate(&img(2, 2, 1, &[0; 4]), &img(2, 1, 1, &[0; 2])).is_err());
    }
}
