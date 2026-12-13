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
//! * Faint-detail loss (`medafold-guard-3-*`): in CIELAB L*, where a step of
//!   a few code values near black is not compressed away as in linear light,
//!   the fraction of the reference's fine structure (3x3 high-pass) that the
//!   candidate loses. Only coherent detail on a quiet background counts (see
//!   `detail_loss`); pooled over 32x32 regions, worst region overall and
//!   worst dark region.
//!
//! Memory is O(width): luminance rows are computed per 8-row band.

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
    /// Tile-distribution guards: the 1st-percentile tile SSIM and the
    /// 99th-percentile tile errors. In `strict` they equal the worst-tile
    /// limits (so they add nothing); the compression policies hold most tiles
    /// to these and keep looser worst-tile limits as damage floors.
    pub min_tile_ssim_p1: f64,
    pub max_tile_rmse_p99: f64,
    pub max_tile_edge_error_p99: f64,
    pub max_smooth_rmse_p99: f64,
    pub max_smooth_blocking: f64,
    /// Faint-detail guards: worst 32x32 region detail loss overall and in
    /// dark regions (mean L* <= `DARK_L`). Not part of guard-1.
    pub max_detail_loss: f64,
    pub max_dark_detail_loss: f64,
}

/// Named guard policy. Every policy applies every guard; they differ in the
/// limits and in how low the adaptive JPEG search may go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fidelity {
    /// `medafold-guard-1`, unchanged: every tile must meet the limits.
    Strict,
    /// Most tiles near the strict limits; worst tiles bounded as damage floors.
    Balanced,
    /// Smallest files that keep local damage bounded.
    Compact,
}
impl Fidelity {
    pub fn parse(s: &str) -> Option<Fidelity> {
        match s { "strict" => Some(Fidelity::Strict), "balanced" => Some(Fidelity::Balanced), "compact" => Some(Fidelity::Compact), _ => None }
    }
    pub fn policy_version(self) -> &'static str {
        match self { Fidelity::Strict => "medafold-guard-1", Fidelity::Balanced => "medafold-guard-3-balanced", Fidelity::Compact => "medafold-guard-3-compact" }
    }
    /// Lowest JPEG quality the adaptive search evaluates.
    pub fn search_floor(self) -> u8 {
        match self { Fidelity::Strict => 70, Fidelity::Balanced => 60, Fidelity::Compact => 40 }
    }
    pub fn thresholds(self, min_psnr: f64) -> Thresholds {
        let t = match self { Fidelity::Strict => STRICT, Fidelity::Balanced => BALANCED, Fidelity::Compact => COMPACT };
        Thresholds { min_psnr, ..t }
    }
}

/// Provisional engineering defaults (see docs/engineering.md for calibration).
pub(crate) const STRICT: Thresholds = Thresholds {
    min_ssim_mean: 0.990,
    min_tile_ssim: 0.94,
    max_p99_error: 10,
    max_tile_rmse: 12.0,
    max_abs_error: 32,
    max_edge_error: 0.15,
    max_tile_edge_error: 0.30,
    max_smooth_rmse: 4.0,
    min_psnr: 0.0,
    min_tile_ssim_p1: 0.94,
    max_tile_rmse_p99: 12.0,
    max_tile_edge_error_p99: 0.30,
    max_smooth_rmse_p99: 4.0,
    // Not part of guard-1: strict decisions are unchanged.
    max_smooth_blocking: f64::MAX,
    max_detail_loss: f64::MAX,
    max_dark_detail_loss: f64::MAX,
};
/// Calibrated with `examples/guard_calibration.rs` on photographs, noisy
/// camera images (pristine and after a phone JPEG), fine text, drawings,
/// gradients and a screenshot (`tests/bench/gen_calibration.py`; results in
/// tests/bench/README.md). Linear-light SSIM mostly measures noise
/// reproduction on grainy content, so the compression policies hold SSIM to
/// global/percentile limits with a low worst-tile floor, and protect text,
/// lines and edges with the error, edge and percentile tile guards.
/// Balanced lands near JPEG q85 (4:4:4) on photos, text and drawings; the
/// faint-detail limits (guard-3) raise noisy camera images, screenshots and
/// faint drawings to q86-90.
pub(crate) const BALANCED: Thresholds = Thresholds {
    min_ssim_mean: 0.94,
    min_tile_ssim: 0.40,
    max_p99_error: 12,
    max_tile_rmse: 16.0,
    max_abs_error: 64,
    max_edge_error: 0.08,
    max_tile_edge_error: 0.45,
    max_smooth_rmse: 7.0,
    min_psnr: 0.0,
    min_tile_ssim_p1: 0.72,
    max_tile_rmse_p99: 9.5,
    max_tile_edge_error_p99: 0.20,
    max_smooth_rmse_p99: 5.0,
    max_smooth_blocking: 0.30,
    max_detail_loss: DETAIL_LOSS_LIMIT,
    max_dark_detail_loss: DARK_DETAIL_LOSS_LIMIT,
};
/// Compact lands near q75-85 on photos (q75 before the guard-3 faint-detail
/// limits, which it shares with Balanced); text and drawings stay higher.
pub(crate) const COMPACT: Thresholds = Thresholds {
    min_ssim_mean: 0.90,
    min_tile_ssim: 0.30,
    max_p99_error: 18,
    max_tile_rmse: 24.0,
    max_abs_error: 96,
    max_edge_error: 0.11,
    max_tile_edge_error: 0.55,
    max_smooth_rmse: 9.0,
    min_psnr: 0.0,
    min_tile_ssim_p1: 0.55,
    max_tile_rmse_p99: 13.0,
    max_tile_edge_error_p99: 0.28,
    max_smooth_rmse_p99: 6.5,
    max_smooth_blocking: 0.45,
    max_detail_loss: DETAIL_LOSS_LIMIT,
    max_dark_detail_loss: DARK_DETAIL_LOSS_LIMIT,
};
/// Faint-detail limits, shared by Balanced and Compact (guard-3). Both presets
/// must keep the features of the engineering-detail validation; calibrated in
/// tests/bench/README.md ("Faint-detail guard").
pub(crate) const DETAIL_LOSS_LIMIT: f64 = 0.50;
pub(crate) const DARK_DETAIL_LOSS_LIMIT: f64 = 0.30;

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
    /// 1st-percentile 8x8 tile SSIM (by tile count; conservative bin edge).
    pub tile_ssim_p1: f64,
    /// 99th-percentile tile RGB RMSE.
    pub tile_rmse_p99: f64,
    /// 99th-percentile tile edge error over tiles with strong edges.
    pub tile_edge_error_p99: Option<f64>,
    /// 99th-percentile RGB RMSE over smooth tiles.
    pub smooth_rmse_p99: Option<f64>,
    /// Blocking in smooth regions. Over tiles that are smooth in the
    /// reference, B is the mean |candidate step - reference step| (code
    /// values) across the 8x8 tile boundaries, which coincide with the JPEG
    /// block grid, and I the same inside the tiles; the metric is
    /// (B - I) / (1 + I). Noise or its removal raises B and I alike; a
    /// staircase of flat blocks raises only B; texture (large I) masks it.
    /// None with fewer than 64 smooth tiles.
    pub smooth_blocking: Option<f64>,
    /// Worst 32x32-region faint-detail loss (0 = kept, 1 = gone; can exceed 1
    /// when the candidate adds structure there). None without qualifying detail.
    pub detail_loss: Option<f64>,
    /// The same over regions whose mean reference L* is at most `DARK_L`.
    pub dark_detail_loss: Option<f64>,
}

/// Fixed-bin histogram over [lo, hi] for tile-level percentiles: O(1) memory
/// whatever the image size. Low percentiles report the bin's lower edge and
/// high percentiles its upper edge, so a percentile is never flattered by
/// binning.
struct Hist { lo: f64, step: f64, bins: Vec<u32>, n: u64 }
impl Hist {
    fn new(lo: f64, hi: f64, step: f64) -> Hist { Hist { lo, step, bins: vec![0; ((hi - lo) / step).round() as usize + 1], n: 0 } }
    #[inline]
    fn add(&mut self, v: f64) {
        let i = ((v - self.lo) / self.step).floor();
        let i = if i.is_nan() { self.bins.len() - 1 } else { (i.max(0.0) as usize).min(self.bins.len() - 1) };
        self.bins[i] = self.bins[i].saturating_add(1);
        self.n += 1;
    }
    /// Value at fraction `p` of the sorted samples (p = 0.01 is the 1st percentile).
    fn bin_at(&self, p: f64) -> usize {
        let rank = ((self.n as f64 * p).ceil() as u64).max(1);
        let mut acc = 0u64;
        for (i, &c) in self.bins.iter().enumerate() { acc += u64::from(c); if acc >= rank { return i; } }
        self.bins.len() - 1
    }
    fn low(&self, p: f64) -> f64 { self.lo + self.bin_at(p) as f64 * self.step }
    fn high(&self, p: f64) -> f64 { self.lo + (self.bin_at(p) + 1) as f64 * self.step }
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
/// Smooth tiles needed before the blocking metric applies.
const MIN_BLOCKING_TILES: u64 = 64;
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

/// High-pass threshold: a pixel is detail when |H| >= max(FLOOR, K * sigma),
/// sigma the tile's robust high-pass noise (1.4826 * median |H|).
const DETAIL_K: f64 = 2.0;
/// Smallest detail amplitude, in L* (about 3 code values at mid-grey).
const DETAIL_FLOOR: f64 = 1.25;
/// Contrast masking: only tiles whose high-pass noise sigma is at most this
/// (L*) take part. Detail inside texture or grain is masked by it and is left
/// to the error and edge guards.
const DETAIL_QUIET: f64 = 1.5;
/// Pooling region (pixels, multiple of 8) and the detail pixels it needs.
const DETAIL_REGION: usize = 32;
const DETAIL_MIN_PX: u32 = 16;
/// Regions whose mean reference L* is at most this are "dark" (about code 40).
pub(crate) const DARK_L: f64 = 15.0;

/// L* from relative luminance. The cube root comes from a table built with
/// Newton iterations (IEEE +, *, / only) and linear interpolation, so native
/// and wasm32 builds compute identical values.
struct LStar { table: Vec<f64> }
impl LStar {
    const N: usize = 8192;
    fn new() -> LStar {
        let table = (0..=Self::N).map(|i| {
            let y = i as f64 / Self::N as f64;
            if y <= 216.0 / 24389.0 { return y * 24389.0 / 27.0; }
            let mut x = 0.5 + 0.5 * y;
            for _ in 0..8 { x = (2.0 * x + y / (x * x)) / 3.0; }
            116.0 * x - 16.0
        }).collect();
        LStar { table }
    }
    #[inline]
    fn of(&self, y: f64) -> f64 {
        let p = y.clamp(0.0, 1.0) * Self::N as f64;
        let i = (p as usize).min(Self::N - 1);
        let f = p - i as f64;
        self.table[i] + (self.table[i + 1] - self.table[i]) * f
    }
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
    if m.tile_ssim_p1 < t.min_tile_ssim_p1 { return Err(format!("1st-percentile tile SSIM {:.4} below {:.2}", m.tile_ssim_p1, t.min_tile_ssim_p1)); }
    if m.tile_rmse_p99 > t.max_tile_rmse_p99 { return Err(format!("99th-percentile tile RMSE {:.2} above {:.1}", m.tile_rmse_p99, t.max_tile_rmse_p99)); }
    if let Some(e) = m.tile_edge_error_p99 { if e > t.max_tile_edge_error_p99 { return Err(format!("99th-percentile tile edge error {e:.3} above {:.2}", t.max_tile_edge_error_p99)); } }
    if let Some(e) = m.smooth_rmse_p99 { if e > t.max_smooth_rmse_p99 { return Err(format!("99th-percentile smooth-region RMSE {e:.2} above {:.1}", t.max_smooth_rmse_p99)); } }
    if let Some(e) = m.smooth_blocking { if e > t.max_smooth_blocking { return Err(format!("smooth-region blocking {e:.3} above {:.2}", t.max_smooth_blocking)); } }
    if let Some(e) = m.detail_loss { if e > t.max_detail_loss { return Err(format!("faint-detail loss {e:.3} above {:.2}", t.max_detail_loss)); } }
    if let Some(e) = m.dark_detail_loss { if e > t.max_dark_detail_loss { return Err(format!("dark-region faint-detail loss {e:.3} above {:.2}", t.max_dark_detail_loss)); } }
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
        assert!(check(&m, &Thresholds { min_psnr: 60.0, ..STRICT }).is_ok());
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
        // Every policy keeps a local damage floor.
        for f in ALL { assert!(check(&m, &f.thresholds(30.0)).is_err(), "{f:?}: local guards must fail: {m:?}"); }
    }
    #[test]
    fn blur_of_text_like_edges_is_rejected() {
        let (w, h) = (64, 32);
        let a: Vec<u8> = (0..w * h).map(|i| if (i % w / 3 + i / w / 5) % 2 == 0 { 20 } else { 235 }).collect();
        let mut b = a.clone();
        for y in 0..h { for x in 1..w - 1 { b[y * w + x] = ((u16::from(a[y * w + x - 1]) + 2 * u16::from(a[y * w + x]) + u16::from(a[y * w + x + 1])) / 4) as u8; } }
        let m = evaluate(&img(w, h, 1, &a), &img(w, h, 1, &b)).unwrap();
        assert!(m.edge_error.is_some());
        for f in ALL { assert!(check(&m, &f.thresholds(0.0)).is_err(), "{f:?}: {m:?}"); }
    }
    #[test]
    fn banding_in_smooth_gradient_is_rejected() {
        let (w, h) = (128, 64);
        let a: Vec<u8> = (0..w * h).flat_map(|i| { let v = (60 + (i % w) / 4) as u8; [v, v, v] }).collect();
        // Posterize into 16-level bands.
        let b: Vec<u8> = a.iter().map(|&v| v / 16 * 16).collect();
        let m = evaluate(&img(w, h, 3, &a), &img(w, h, 3, &b)).unwrap();
        assert!(m.smooth_rmse.is_some());
        assert!(check(&m, &STRICT).is_err(), "{m:?}");
    }
    const ALL: [Fidelity; 3] = [Fidelity::Strict, Fidelity::Balanced, Fidelity::Compact];
    /// Smooth horizontal ramp, 0.25 code values per pixel.
    fn ramp(w: usize, h: usize) -> Vec<u8> { (0..w * h).flat_map(|i| { let v = (60.0 + (i % w) as f64 / 4.0).round() as u8; [v, v, v] }).collect() }
    #[test]
    fn blocking_in_smooth_regions_is_detected_and_noise_is_not() {
        let (w, h) = (256, 128);
        let a = ramp(w, h);
        // Staircase of flat 8x8 blocks (JPEG-like blocking at low quality).
        let blocky: Vec<u8> = (0..w * h).flat_map(|i| { let x = i % w / 8 * 8 + 4; let v = (60.0 + x as f64 / 4.0).round() as u8; [v, v, v] }).collect();
        let m = evaluate(&img(w, h, 3, &a), &img(w, h, 3, &blocky)).unwrap();
        let b = m.smooth_blocking.expect("smooth tiles present");
        assert!(b > COMPACT.max_smooth_blocking, "above the loosest limit: {m:?}");
        assert!(m.smooth_rmse.unwrap() < 2.0, "too small for the RMSE guards: {m:?}");
        assert!(check(&m, &STRICT).is_ok(), "guard-1 is unchanged and does not see it: {m:?}");
        for f in [Fidelity::Balanced, Fidelity::Compact] { assert!(check(&m, &f.thresholds(0.0)).unwrap_err().contains("blocking"), "{f:?}"); }
        // Small noise added everywhere is not blocking.
        let noisy: Vec<u8> = a.iter().enumerate().map(|(i, &v)| v.saturating_add(((i * 7919) % 3) as u8)).collect();
        let m = evaluate(&img(w, h, 3, &a), &img(w, h, 3, &noisy)).unwrap();
        assert!(m.smooth_blocking.unwrap() < 0.1, "{m:?}");
        // Too few smooth tiles: not applicable.
        let small = ramp(32, 32);
        assert!(evaluate(&img(32, 32, 3, &small), &img(32, 32, 3, &small)).unwrap().smooth_blocking.is_none());
    }
    #[test]
    fn policies_are_ordered_and_percentiles_bounded_by_extremes() {
        // Compact is looser than Balanced on every limit.
        let (l, t) = (COMPACT, BALANCED);
        assert!(l.min_ssim_mean <= t.min_ssim_mean && l.min_tile_ssim <= t.min_tile_ssim && l.min_tile_ssim_p1 <= t.min_tile_ssim_p1);
        assert!(l.max_p99_error >= t.max_p99_error && l.max_abs_error >= t.max_abs_error && l.max_tile_rmse >= t.max_tile_rmse && l.max_tile_rmse_p99 >= t.max_tile_rmse_p99);
        assert!(l.max_edge_error >= t.max_edge_error && l.max_tile_edge_error >= t.max_tile_edge_error && l.max_tile_edge_error_p99 >= t.max_tile_edge_error_p99);
        assert!(l.max_smooth_rmse >= t.max_smooth_rmse && l.max_smooth_rmse_p99 >= t.max_smooth_rmse_p99 && l.max_smooth_blocking >= t.max_smooth_blocking);
        assert!(l.max_detail_loss >= t.max_detail_loss && l.max_dark_detail_loss >= t.max_dark_detail_loss);
        const { assert!(STRICT.max_detail_loss == f64::MAX && STRICT.max_dark_detail_loss == f64::MAX, "guard-1 is unchanged") };
        // Balanced vs strict is not a total order by design: SSIM and the
        // worst-tile limits are looser (damage floors), while the aggregate
        // edge, 99th-percentile tile RMSE and blocking limits are tighter.
        let (l, t) = (BALANCED, STRICT);
        assert!(l.min_ssim_mean < t.min_ssim_mean && l.min_tile_ssim < t.min_tile_ssim && l.min_tile_ssim_p1 < t.min_tile_ssim_p1);
        assert!(l.max_abs_error > t.max_abs_error && l.max_tile_rmse > t.max_tile_rmse && l.max_smooth_rmse > t.max_smooth_rmse);
        assert!(l.max_edge_error < t.max_edge_error && l.max_tile_rmse_p99 < t.max_tile_rmse_p99 && l.max_smooth_blocking < t.max_smooth_blocking);
        for t in [STRICT, BALANCED, COMPACT] {
            assert!(t.min_tile_ssim_p1 >= t.min_tile_ssim && t.max_tile_rmse_p99 <= t.max_tile_rmse && t.max_smooth_rmse_p99 <= t.max_smooth_rmse && t.max_tile_edge_error_p99 <= t.max_tile_edge_error);
        }
        let (w, h) = (96, 80);
        let a = photo(w, h);
        let b: Vec<u8> = a.iter().enumerate().map(|(i, &v)| v.saturating_add(((i * 31) % 7) as u8)).collect();
        let m = evaluate(&img(w, h, 3, &a), &img(w, h, 3, &b)).unwrap();
        assert!(m.tile_ssim_p1 >= m.worst_tile_ssim && m.tile_rmse_p99 <= m.worst_tile_rmse);
        assert!(m.smooth_rmse_p99.zip(m.smooth_rmse).is_none_or(|(p, w)| p <= w));
        assert!(m.tile_edge_error_p99.zip(m.worst_tile_edge_error).is_none_or(|(p, w)| p <= w));
        assert_eq!(Fidelity::parse("strict").unwrap().policy_version(), "medafold-guard-1");
        assert_eq!(Fidelity::parse("balanced").unwrap().policy_version(), "medafold-guard-3-balanced");
        assert!(Fidelity::parse("lossless").is_none());
    }

    /// Deterministic noise in [-amp, amp].
    fn noise(i: usize, seed: u64, amp: f64) -> f64 {
        let mut z = (i as u64).wrapping_add(seed).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        z ^= z >> 29; z = z.wrapping_mul(0xBF58_476D_1CE4_E5B9); z ^= z >> 32;
        (z % 10_001) as f64 / 10_000.0 * 2.0 * amp - amp
    }
    /// Quiet background at `level` with mild noise, optionally a 1 px line `delta` above it.
    fn faint(w: usize, h: usize, level: f64, delta: f64, line: bool) -> Vec<u8> {
        (0..w * h).flat_map(|i| {
            let (x, y) = (i % w, i / w);
            let on = line && (y as f64 - (40.0 + x as f64 * 0.37)).abs() < 0.5;
            let v = (level + noise(i, 7, 1.2) + if on { delta } else { 0.0 }).round().clamp(0.0, 255.0) as u8;
            [v, v, v]
        }).collect()
    }
    #[test]
    fn faint_lines_on_quiet_and_dark_backgrounds_must_survive() {
        let (w, h) = (192, 128);
        for (level, dark) in [(150.0, false), (22.0, true)] {
            let a = faint(w, h, level, if dark { 6.0 } else { 10.0 }, true);
            // The candidate keeps the background exactly but loses the line.
            let b = faint(w, h, level, 0.0, true);
            let m = evaluate(&img(w, h, 3, &a), &img(w, h, 3, &b)).unwrap();
            let loss = m.detail_loss.expect("the line is coherent detail");
            assert!(loss > 0.9, "{m:?}");
            assert_eq!(m.dark_detail_loss.is_some(), dark, "{m:?}");
            assert!(m.psnr.unwrap() > 40.0, "{m:?}");
            // Near black, linear-light SSIM and the error guards see nothing:
            // guard-1 is unchanged and accepts it.
            if dark { assert!(check(&m, &STRICT).is_ok(), "{m:?}"); }
            for f in [Fidelity::Balanced, Fidelity::Compact] {
                assert!(check(&m, &f.thresholds(0.0)).unwrap_err().contains("faint-detail"), "{f:?}: {m:?}");
            }
            // Keeping the line passes the detail guards.
            let m = evaluate(&img(w, h, 3, &a), &img(w, h, 3, &a)).unwrap();
            assert!(check(&m, &COMPACT).is_ok());
        }
    }
    #[test]
    fn removing_uncorrelated_grain_is_not_detail_loss() {
        let (w, h) = (192, 128);
        let a = faint(w, h, 120.0, 0.0, false);
        let b: Vec<u8> = vec![120; w * h * 3];
        let m = evaluate(&img(w, h, 3, &a), &img(w, h, 3, &b)).unwrap();
        assert!(m.detail_loss.is_none_or(|l| l <= DETAIL_LOSS_LIMIT), "{m:?}");
        // Strong texture masks: tiles above the quiet limit do not take part.
        let t: Vec<u8> = (0..w * h).flat_map(|i| { let v = (128.0 + noise(i, 3, 40.0)) as u8; [v, v, v] }).collect();
        let m = evaluate(&img(w, h, 3, &t), &img(w, h, 3, &vec![128; w * h * 3])).unwrap();
        assert!(m.detail_loss.is_none(), "{m:?}");
    }
    #[test]
    fn lstar_table_matches_the_closed_form() {
        let ls = LStar::new();
        for i in 0..=1000 {
            let y = i as f64 / 1000.0;
            let exact = if y > 216.0 / 24389.0 { 116.0 * y.cbrt() - 16.0 } else { y * 24389.0 / 27.0 };
            assert!((ls.of(y) - exact).abs() < 1e-3, "{y}: {} vs {exact}", ls.of(y));
        }
        assert_eq!(ls.of(0.0), 0.0);
        assert!((ls.of(1.0) - 100.0).abs() < 1e-12);
    }
    #[test]
    fn small_noise_passes_and_degenerate_inputs_are_safe() {
        let (w, h) = (40, 40);
        let a = photo(w, h);
        let b: Vec<u8> = a.iter().enumerate().map(|(i, &v)| v.saturating_add((i % 3) as u8)).collect();
        let m = evaluate(&img(w, h, 3, &a), &img(w, h, 3, &b)).unwrap();
        assert!(check(&m, &STRICT).is_ok(), "{m:?}");
        // Constant images, 1x1, no edges: finite values, not-applicable edges.
        for (w, h) in [(1usize, 1usize), (3, 17), (9, 9)] {
            let k = vec![0u8; w * h];
            let k2 = vec![255u8; w * h];
            let m = evaluate(&img(w, h, 1, &k), &img(w, h, 1, &k2)).unwrap();
            assert!(m.ssim_mean.is_finite() && m.psnr.unwrap().is_finite());
            assert!(m.edge_error.is_none());
            assert!(check(&m, &STRICT).is_err());
        }
        assert!(evaluate(&img(2, 2, 1, &[0; 4]), &img(2, 1, 1, &[0; 2])).is_err());
    }
}
