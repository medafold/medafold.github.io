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

pub(crate) const STRONG_EDGE: f64 = 0.08;
/// Smooth tiles needed before the blocking metric applies.
const MIN_BLOCKING_TILES: u64 = 64;
pub(crate) const SMOOTH: f64 = 0.02;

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
        // p is in [0, N]: truncating through u32 gives the same index as
        // through usize, with a cheaper conversion.
        let i = (p as u32 as usize).min(Self::N - 1);
        let f = p - i as f64;
        self.table[i] + (self.table[i + 1] - self.table[i]) * f
    }
}

/// Per-channel luminance tables: `R[r] + G[g] + B[b]` evaluates
/// `0.2126 * lin[r] + 0.7152 * lin[g] + 0.0722 * lin[b]` left to right with
/// the same IEEE products, so it is bit-identical to computing it in place.
struct LumaLut { lin: [f64; 256], r: [f64; 256], g: [f64; 256], b: [f64; 256] }
impl LumaLut {
    fn new() -> LumaLut {
        let lin = linear_lut();
        LumaLut { lin, r: lin.map(|v| 0.2126 * v), g: lin.map(|v| 0.7152 * v), b: lin.map(|v| 0.0722 * v) }
    }
}

/// Rows `y0 - 2 ..= y0 + 9` (clamped to the image) of one 8-row band, each
/// with one replicated pixel on either side (index `x + 1` is pixel `x`), so
/// neighbourhood reads need no clamping.
struct Rows { s: usize, v: Vec<f64> }
impl Rows {
    fn new(n: usize, w: usize) -> Rows { Rows { s: w + 2, v: vec![0.0; n * (w + 2)] } }
    #[inline(always)]
    fn row(&self, k: usize) -> &[f64] { &self.v[k * self.s..(k + 1) * self.s] }
    #[inline(always)]
    fn row_mut(&mut self, k: usize) -> &mut [f64] { &mut self.v[k * self.s..(k + 1) * self.s] }
    /// After moving to the next band: rows `8..` become rows `0..`.
    fn shift8(&mut self) { let s = self.s; self.v.copy_within(8 * s.., 0); }
}

fn luma_row(img: &Image, t: &LumaLut, y: usize, out: &mut [f64]) {
    let (w, c) = (img.width, img.channels);
    let src = &img.data[y * w * c..(y + 1) * w * c];
    let o = &mut out[1..w + 1];
    if c == 1 {
        for (d, &s) in o.iter_mut().zip(src) { *d = t.lin[usize::from(s)]; }
    } else {
        for (d, p) in o.iter_mut().zip(src.chunks_exact(3)) { *d = t.r[usize::from(p[0])] + t.g[usize::from(p[1])] + t.b[usize::from(p[2])]; }
    }
    out[0] = out[1];
    out[w + 1] = out[w];
}

/// Luminance rows of a band, from row index `from` (rows are `clamp(y0 - 2 + k)`).
fn luma_rows(img: &Image, t: &LumaLut, y0: usize, rows: &mut Rows, from: usize) {
    let h = img.height as isize;
    for k in from..12 {
        let y = (y0 as isize - 2 + k as isize).clamp(0, h - 1) as usize;
        luma_row(img, t, y, rows.row_mut(k));
    }
}

fn lstar_of_rows(l: &Rows, ls: &LStar, out: &mut Rows, from: usize) {
    for k in from..12 {
        let (src, dst) = (&l.v[k * l.s..(k + 1) * l.s], &mut out.v[k * out.s..(k + 1) * out.s]);
        for (d, &v) in dst.iter_mut().zip(src) { *d = ls.of(v); }
    }
}

/// 3x3 high-pass of L* row `k + 1` (row `y0 - 1 + k`), at padded index `i`,
/// summed in the original order.
#[inline(always)]
fn highpass_at(r0: &[f64], r1: &[f64], r2: &[f64], i: usize) -> f64 {
    let s = r0[i - 1] + r0[i] + r0[i + 1] + r1[i - 1] + r1[i] + r1[i + 1] + r2[i - 1] + r2[i] + r2[i + 1];
    r1[i] - s / 9.0
}

/// `highpass_at` of the L* of luminance rows `k..=k + 2`, computing only
/// the nine L* values it reads (same values, same order).
#[inline]
fn highpass_lazy(l: &Rows, ls: &LStar, k: usize, i: usize) -> f64 {
    let (r0, r1, r2) = (l.row(k), l.row(k + 1), l.row(k + 2));
    let c = ls.of(r1[i]);
    let s = ls.of(r0[i - 1]) + ls.of(r0[i]) + ls.of(r0[i + 1]) + ls.of(r1[i - 1]) + c + ls.of(r1[i + 1]) + ls.of(r2[i - 1]) + ls.of(r2[i]) + ls.of(r2[i + 1]);
    c - s / 9.0
}

/// High-pass rows `y0 - 1 + k` for k in `from..10` from the L* rows.
fn highpass_rows(l: &Rows, w: usize, out: &mut Rows, from: usize) {
    for k in from..10 {
        let (r0, r1, r2) = (l.row(k), l.row(k + 1), l.row(k + 2));
        let o = &mut out.v[k * out.s..(k + 1) * out.s];
        for i in 1..=w { o[i] = highpass_at(r0, r1, r2, i); }
    }
}

#[inline(always)]
fn sobel(r0: &[f64], r1: &[f64], r2: &[f64], i: usize) -> (f64, f64) {
    let gx = (r0[i + 1] + 2.0 * r1[i + 1] + r2[i + 1]) - (r0[i - 1] + 2.0 * r1[i - 1] + r2[i - 1]);
    let gy = (r2[i - 1] + 2.0 * r2[i] + r2[i + 1]) - (r0[i - 1] + 2.0 * r0[i] + r0[i + 1]);
    (gx / 8.0, gy / 8.0)
}

/// Compute every metric. Panics never; mismatched shapes return an error.
///
/// One pass over 8-row bands. Every floating-point value is computed with
/// the same operations in the same order as the straightforward definition
/// (`quality_reference.rs`, used by the tests), so the metrics are
/// bit-identical to it; only clamping, bounds checks and repeated work are gone.
pub(crate) fn evaluate(a: &Image, b: &Image) -> Result<Metrics, String> { evaluate_cached(a, b, &mut Cache::off()) }

/// Reference-only per-tile results, computed by the first evaluation against
/// a reference and reused, bit for bit, by later ones (the quality search
/// compares several candidates with the same prepared reference). At most
/// `cache_bytes(w, h)`; not kept above `CACHE_MAX_PIXELS`.
pub(crate) struct Cache {
    enabled: bool, key: (usize, usize, usize), tiles: Vec<RefTile>, quiet_bands: Vec<bool>,
    /// Faint-detail pixels of the reference, in visiting order: band row
    /// `k - 1` in the low 3 bits and the column above them, and the
    /// reference high-pass value. Dropped (`detail_ok` false) when there are
    /// more than one per 16 pixels; quiet tiles are then recomputed instead.
    detail_ok: bool, dpos: Vec<u32>, dval: Vec<f64>, band_detail: Vec<u32>,
    /// Detail-pixel limit override (tests).
    cap: Option<usize>,
}
#[derive(Clone, Copy)]
struct RefTile {
    /// SSIM sums of the reference luminance, in pixel order.
    sa: f64, saa: f64,
    /// Sum of the tile's reference L*, as added to its detail region.
    lsum: f64,
    /// Faint-detail threshold of a quiet tile; NaN when the tile takes no part.
    thr: f64,
    /// This tile's entries in `Cache::dpos` / `dval`.
    dstart: u32, dlen: u32,
    /// Any strong reference edge; smooth tile (max gradient below SMOOTH).
    strong: bool, smooth: bool,
}
/// Above this the search's peak is already large (a 24 MP 4:4:4 re-encode
/// peaks near 400 MiB in WASM), so the cache is not added to it; at 12 MP
/// phone sizes it is at most about 19 MiB.
const CACHE_MAX_PIXELS: usize = 13_000_000;
/// Upper bound of what a `Cache` holds for a `w` x `h` reference (any channel
/// count): one `RefTile` per 8x8 tile, at most one detail entry per 16
/// pixels, and two small per-band arrays. Zero above `CACHE_MAX_PIXELS`,
/// where nothing is cached.
pub(crate) fn cache_bytes(w: u32, h: u32) -> u64 {
    let (w, h) = (u64::from(w), u64::from(h));
    if w * h > CACHE_MAX_PIXELS as u64 { return 0; }
    let tiles = w.div_ceil(8) * h.div_ceil(8) * std::mem::size_of::<RefTile>() as u64;
    let detail = (w * h / 16).max(64) * (std::mem::size_of::<u32>() + std::mem::size_of::<f64>()) as u64;
    let bands = h.div_ceil(8) * (std::mem::size_of::<bool>() + std::mem::size_of::<u32>()) as u64;
    tiles + detail + bands
}
impl Cache {
    /// A cache when `allowed`, else one that never stores anything.
    pub(crate) fn when(allowed: bool) -> Cache { if allowed { Cache::new() } else { Cache::off() } }
    pub(crate) fn new() -> Cache { Cache { enabled: true, key: (0, 0, 0), tiles: Vec::new(), quiet_bands: Vec::new(), detail_ok: false, dpos: Vec::new(), dval: Vec::new(), band_detail: Vec::new(), cap: None } }
    fn off() -> Cache { Cache { enabled: false, ..Cache::new() } }
}

/// `evaluate`, reusing (or filling) `cache` for the reference `a`. The cache
/// must only ever be used with one reference image.
pub(crate) fn evaluate_cached(a: &Image, b: &Image, cache: &mut Cache) -> Result<Metrics, String> {
    if a.width != b.width || a.height != b.height || a.channels != b.channels || a.width == 0 || a.height == 0 {
        return Err("quality reference and candidate shapes differ".into());
    }
    if !matches!(a.channels, 1 | 3) { return Err("unsupported channel layout for quality metrics".into()); }
    let need = a.width.checked_mul(a.height).and_then(|v| v.checked_mul(a.channels)).ok_or("size overflow")?;
    if a.data.len() != need || b.data.len() != need { return Err("buffer length mismatch".into()); }
    let (w, h, c) = (a.width, a.height, a.channels);
    let ntiles = w.div_ceil(8) * h.div_ceil(8);
    let cached = cache.enabled && cache.key == (w, h, c) && cache.tiles.len() == ntiles;
    let fill = cache.enabled && !cached && w * h <= CACHE_MAX_PIXELS;
    if fill {
        cache.tiles.clear(); cache.tiles.reserve_exact(ntiles); cache.quiet_bands = vec![false; h.div_ceil(8)];
        cache.detail_ok = true; cache.dpos.clear(); cache.dval.clear(); cache.band_detail = vec![0; h.div_ceil(8)];
    }
    let detail_cap = cache.cap.unwrap_or((w * h / 16).max(64));
    let mut ti = 0usize;
    let lut = LumaLut::new();
    let ls = LStar::new();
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
    const C1: f64 = 0.0001; // (0.01 * L)^2, L = 1
    const C2: f64 = 0.0009; // (0.03 * L)^2
    // Luminance, L* and high-pass rows of both images (see `Rows`).
    let (mut ya_rows, mut yb_rows) = (Rows::new(12, w), Rows::new(12, w));
    let (mut la, mut lb) = (Rows::new(12, w), Rows::new(12, w));
    let mut ha = Rows::new(10, w);
    // Faint detail, per region column: sum Ha^2, sum (Ha-Hb)^2, detail pixels, sum L*, pixels.
    let nreg = w.div_ceil(DETAIL_REGION);
    let mut acc = vec![(0.0f64, 0.0f64, 0u32, 0.0f64, 0u32); nreg];
    let (mut worst_detail, mut worst_dark): (Option<f64>, Option<f64>) = (None, None);
    let mut tile = [0.0f64; 64];
    // Candidate L* rows are needed only around detail pixels: computed per band on demand.
    let mut lb_band = usize::MAX;
    for y0 in (0..h).step_by(8) {
        // After the first band, the previous band's last four rows are this
        // band's first four (clamping included): only eight rows are new.
        let from = if y0 == 0 { 0 } else {
            ya_rows.shift8(); yb_rows.shift8();
            if !cached { la.shift8(); ha.shift8(); }
            4
        };
        luma_rows(a, &lut, y0, &mut ya_rows, from);
        luma_rows(b, &lut, y0, &mut yb_rows, from);
        if !cached {
            lstar_of_rows(&ya_rows, &ls, &mut la, from);
            highpass_rows(&la, w, &mut ha, from / 2);
        } else if !cache.detail_ok && cache.quiet_bands[y0 / 8] {
            // Only bands with quiet tiles need the reference high-pass again.
            lstar_of_rows(&ya_rows, &ls, &mut la, 0);
            highpass_rows(&la, w, &mut ha, 0);
        }
        let th = 8.min(h - y0);
        for x0 in (0..w).step_by(8) {
            let tw = 8.min(w - x0);
            let n = (tw * th) as f64;
            let mut tile_sq: u64 = 0;
            for y in y0..y0 + th {
                let r = (y * w + x0) * c..(y * w + x0 + tw) * c;
                for (&p, &q) in a.data[r.clone()].iter().zip(&b.data[r]) {
                    let d = i32::from(p) - i32::from(q);
                    hist[d.unsigned_abs() as usize] += 1;
                    tile_sq += (d * d) as u64;
                }
            }
            let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0, 0.0, 0.0, 0.0, 0.0);
            let (mut t_num, mut t_den, mut strong) = (0.0, 0.0, 0usize);
            let mut max_grad = 0.0f64;
            let rt = if cached { Some(cache.tiles[ti]) } else { None };
            ti += 1;
            if let Some(t) = rt {
                // Same sums as below, in the same order; the reference's are cached.
                sa = t.sa; saa = t.saa;
                if !t.smooth { max_grad = f64::INFINITY; }
                for y in y0..y0 + th {
                    let k = y - y0 + 2;
                    let (a1, b1) = (&ya_rows.row(k)[x0 + 1..x0 + tw + 1], &yb_rows.row(k)[x0 + 1..x0 + tw + 1]);
                    for (&ya, &yb) in a1.iter().zip(b1) { sb += yb; sbb += yb * yb; sab += ya * yb; }
                }
                if t.strong {
                    for y in y0..y0 + th {
                        let k = y - y0 + 2;
                        let (a0, a1, a2) = (ya_rows.row(k - 1), ya_rows.row(k), ya_rows.row(k + 1));
                        let (b0, b1, b2) = (yb_rows.row(k - 1), yb_rows.row(k), yb_rows.row(k + 1));
                        for i in x0 + 1..x0 + tw + 1 {
                            let (gax, gay) = sobel(a0, a1, a2, i);
                            let mag = (gax * gax + gay * gay).sqrt();
                            if mag >= STRONG_EDGE {
                                let (gbx, gby) = sobel(b0, b1, b2, i);
                                let e = ((gax - gbx).powi(2) + (gay - gby).powi(2)).sqrt();
                                t_num += e; t_den += mag; strong += 1;
                            }
                        }
                    }
                }
            } else {
            for y in y0..y0 + th {
                let k = y - y0 + 2;
                let (a0, a1, a2) = (ya_rows.row(k - 1), ya_rows.row(k), ya_rows.row(k + 1));
                let (b0, b1, b2) = (yb_rows.row(k - 1), yb_rows.row(k), yb_rows.row(k + 1));
                for i in x0 + 1..x0 + tw + 1 {
                    let (ya, yb) = (a1[i], b1[i]);
                    sa += ya; sb += yb; saa += ya * ya; sbb += yb * yb; sab += ya * yb;
                    let (gax, gay) = sobel(a0, a1, a2, i);
                    let mag = (gax * gax + gay * gay).sqrt();
                    max_grad = max_grad.max(mag);
                    if mag >= STRONG_EDGE {
                        let (gbx, gby) = sobel(b0, b1, b2, i);
                        let e = ((gax - gbx).powi(2) + (gay - gby).powi(2)).sqrt();
                        t_num += e; t_den += mag; strong += 1;
                    }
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
                // Integer sums: the order of accumulation does not matter.
                let sad = |pa: &[u8], qa: &[u8], pb: &[u8], qb: &[u8]| -> u64 {
                    let n = pa.len();
                    let (qa, pb, qb) = (&qa[..n], &pb[..n], &qb[..n]);
                    let mut s = 0u32;
                    for i in 0..n { s += ((i32::from(pb[i]) - i32::from(qb[i])) - (i32::from(pa[i]) - i32::from(qa[i]))).unsigned_abs(); }
                    u64::from(s)
                };
                let (cw, rw) = (tw * c, w * c);
                for y in y0..y0 + th {
                    let o = (y * w + x0) * c;
                    if x0 > 0 {
                        // Step across the tile's left boundary, then inside the tile.
                        blk_b += sad(&a.data[o..o + c], &a.data[o - c..o], &b.data[o..o + c], &b.data[o - c..o]);
                        blk_bn += c as u64;
                    }
                    blk_i += sad(&a.data[o + c..o + cw], &a.data[o..o + cw - c], &b.data[o + c..o + cw], &b.data[o..o + cw - c]);
                    blk_in += (cw - c) as u64;
                    if y > 0 {
                        let e = sad(&a.data[o..o + cw], &a.data[o - rw..o - rw + cw], &b.data[o..o + cw], &b.data[o - rw..o - rw + cw]);
                        if y == y0 { blk_b += e; blk_bn += cw as u64; } else { blk_i += e; blk_in += cw as u64; }
                    }
                }
            }
            // Faint detail (see `Metrics::detail_loss`). ha row k is image row y0 - 1 + k.
            let r = &mut acc[x0 / DETAIL_REGION];
            let lsum = match rt { Some(t) => t.lsum, None => (2..2 + th).map(|k| la.row(k)[x0 + 1..x0 + 1 + tw].iter().sum::<f64>()).sum::<f64>() };
            r.3 += lsum;
            r.4 += (tw * th) as u32;
            let thr = match rt {
                Some(t) if cache.detail_ok => {
                    // Reference detail pixels are cached: only the candidate's
                    // high-pass is computed, at those pixels.
                    let lazy = (cache.band_detail[y0 / 8] as usize) * 9 < 12 * (w + 2);
                    for j in t.dstart as usize..(t.dstart + t.dlen) as usize {
                        let (p, v) = (cache.dpos[j] as usize, cache.dval[j]);
                        let (x, k) = (p >> 3, (p & 7) + 1);
                        let hb = if lazy { highpass_lazy(&yb_rows, &ls, k, x + 1) } else {
                            if lb_band != y0 { lstar_of_rows(&yb_rows, &ls, &mut lb, 0); lb_band = y0; }
                            highpass_at(lb.row(k), lb.row(k + 1), lb.row(k + 2), x + 1)
                        };
                        let d = v - hb;
                        r.0 += v * v; r.1 += d * d; r.2 += 1;
                    }
                    continue;
                }
                Some(t) if t.thr.is_nan() => continue,
                Some(t) => t.thr,
                None => {
                    let thr = 'quiet: {
                        if tw * th < 16 { break 'quiet f64::NAN; }
                        let mut m = 0;
                        // sigma = 1.4826 * median is monotonic in the median: when at least
                        // m - mid samples alone give sigma > DETAIL_QUIET, so does the
                        // median, and the tile is skipped without selecting it.
                        let mut loud = 0;
                        for k in 1..=th { for v in &ha.row(k)[x0 + 1..x0 + 1 + tw] { let v = v.abs(); loud += usize::from(1.4826 * v > DETAIL_QUIET); tile[m] = v; m += 1; } }
                        let mid = m / 2;
                        if loud >= m - mid { break 'quiet f64::NAN; }
                        let (_, med, _) = tile[..m].select_nth_unstable_by(mid, f64::total_cmp);
                        let sigma = 1.4826 * *med;
                        if sigma > DETAIL_QUIET { break 'quiet f64::NAN; }
                        DETAIL_FLOOR.max(DETAIL_K * sigma)
                    };
                    if fill {
                        cache.tiles.push(RefTile { sa, saa, lsum, thr, dstart: cache.dpos.len() as u32, dlen: 0, strong: strong > 0, smooth: max_grad < SMOOTH });
                        if !thr.is_nan() { cache.quiet_bands[y0 / 8] = true; }
                    }
                    if thr.is_nan() { continue; }
                    thr
                }
            };
            let first = cache.dpos.len();
            for k in 1..=th {
                let y = y0 + k - 1;
                for x in x0..x0 + tw {
                    let v = ha.row(k)[x + 1];
                    if v.abs() < thr { continue; }
                    let mut same = 0;
                    for dy in -1isize..=1 {
                        let yy = y as isize + dy;
                        if yy < 0 || yy >= h as isize { continue; }
                        let hr = ha.row((k as isize + dy) as usize);
                        for dx in -1isize..=1 {
                            let xx = x as isize + dx;
                            if (dx == 0 && dy == 0) || xx < 0 || xx >= w as isize { continue; }
                            let u = hr[(xx + 1) as usize];
                            if u.abs() >= thr && (u > 0.0) == (v > 0.0) { same += 1; }
                        }
                    }
                    if same < 2 { continue; }
                    if lb_band != y0 { lstar_of_rows(&yb_rows, &ls, &mut lb, 0); lb_band = y0; }
                    let d = v - highpass_at(lb.row(k), lb.row(k + 1), lb.row(k + 2), x + 1);
                    r.0 += v * v; r.1 += d * d; r.2 += 1;
                    if fill && cache.detail_ok {
                        if cache.dpos.len() < detail_cap {
                            // Grow by doubling, but never past the cap, so the
                            // allocation stays within `cache_bytes`.
                            if cache.dpos.len() == cache.dpos.capacity() {
                                let add = cache.dpos.len().max(1024).min(detail_cap - cache.dpos.len());
                                cache.dpos.reserve_exact(add);
                                cache.dval.reserve_exact(add);
                            }
                            cache.dpos.push(((x << 3) | (k - 1)) as u32);
                            cache.dval.push(v);
                            cache.band_detail[y0 / 8] += 1;
                        } else {
                            cache.detail_ok = false;
                            cache.dpos = Vec::new();
                            cache.dval = Vec::new();
                        }
                    }
                }
            }
            if fill && cache.detail_ok { cache.tiles.last_mut().expect("pushed").dlen = (cache.dpos.len() - first) as u32; }
        }
        if (y0 + 8) % DETAIL_REGION == 0 || y0 + 8 >= h {
            for r in acc.iter_mut() {
                if r.2 >= DETAIL_MIN_PX && r.0 > 0.0 {
                    let loss = r.1 / r.0;
                    worst_detail = Some(worst_detail.map_or(loss, |v: f64| v.max(loss)));
                    if r.3 / f64::from(r.4) <= DARK_L { worst_dark = Some(worst_dark.map_or(loss, |v: f64| v.max(loss))); }
                }
                *r = (0.0, 0.0, 0, 0.0, 0);
            }
        }
    }
    if fill { cache.key = (w, h, c); }
    let total: u64 = hist.iter().sum();
    let p99_rank = (total as f64 * 0.99).ceil() as u64;
    let mut cum = 0u64;
    let mut p99 = 0u8;
    for (v, &cnt) in hist.iter().enumerate() { cum += cnt; if cum >= p99_rank { p99 = v as u8; break; } }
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
        detail_loss: worst_detail, dark_detail_loss: worst_dark,
        smooth_blocking: (blk_bn >= MIN_BLOCKING_TILES * 16 * c as u64 && blk_in > 0).then(|| {
            let (bd, inner) = (blk_b as f64 / blk_bn as f64, blk_i as f64 / blk_in as f64);
            (bd - inner).max(0.0) / (1.0 + inner)
        }),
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
#[path = "quality_reference.rs"]
mod reference;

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

    /// The optimized evaluator is bit-identical to the straightforward
    /// definition on every metric (Debug prints f64 round-trip exactly).
    #[test]
    fn optimized_metrics_are_bit_identical_to_the_reference() {
        let mut cases: Vec<(usize, usize, usize, Vec<u8>, Vec<u8>)> = Vec::new();
        for &(w, h) in &[(1usize, 1usize), (2, 3), (7, 5), (8, 8), (9, 17), (33, 31), (64, 40), (97, 71), (130, 66)] {
            for c in [1usize, 3] {
                let a: Vec<u8> = (0..w * h * c).map(|i| { let (x, y) = ((i / c) % w, (i / c) / w); (128.0 + 50.0 * ((x as f64) / 7.0).sin() * ((y as f64) / 5.0).cos() + noise(i, 1, 3.0)) as u8 }).collect();
                let b: Vec<u8> = a.iter().enumerate().map(|(i, &v)| (f64::from(v) + noise(i, 9, 6.0)).round().clamp(0.0, 255.0) as u8).collect();
                cases.push((w, h, c, a.clone(), b));
                let blocky: Vec<u8> = (0..w * h * c).map(|i| a[((i / c) / w * w + (i / c) % w / 8 * 8) * c + i % c]).collect();
                cases.push((w, h, c, a.clone(), blocky));
                cases.push((w, h, c, a.clone(), a.clone()));
            }
        }
        for (level, delta) in [(150.0, 10.0), (22.0, 6.0)] {
            let (w, h) = (192, 128);
            cases.push((w, h, 3, faint(w, h, level, delta, true), faint(w, h, level, 0.0, true)));
            cases.push((w, h, 3, faint(w, h, level, delta, true), faint(w, h, level, delta * 0.5, true)));
        }
        let (w, h) = (256, 128);
        let r = ramp(w, h);
        let noisy: Vec<u8> = r.iter().enumerate().map(|(i, &v)| v.saturating_add(((i * 7919) % 3) as u8)).collect();
        cases.push((w, h, 3, r, noisy));
        for (w, h, c, a, b) in &cases {
            let (x, y) = (img(*w, *h, *c, a), img(*w, *h, *c, b));
            let fast = format!("{:?}", evaluate(&x, &y).unwrap());
            let slow = format!("{:?}", reference::evaluate(&x, &y).unwrap());
            assert_eq!(fast, slow, "{w}x{h}x{c}");
        }
        // With a per-reference cache: the filling and the reusing evaluations
        // are identical too, whatever the candidate.
        for pair in cases.chunk_by(|p, q| p.3 == q.3) {
            let (w, h, c, a, _) = &pair[0];
            let x = img(*w, *h, *c, a);
            for cap in [None, Some(3)] {
            let mut cache = Cache { cap, ..Cache::new() };
            for _ in 0..2 {
                for (_, _, _, _, b) in pair {
                    let y = img(*w, *h, *c, b);
                    assert_eq!(format!("{:?}", evaluate_cached(&x, &y, &mut cache).unwrap()), format!("{:?}", reference::evaluate(&x, &y).unwrap()), "{w}x{h}x{c} cap {cap:?}");
                }
            }
            // What the cache holds stays within the bound the budget counts.
            let held = cache.tiles.capacity() * std::mem::size_of::<RefTile>() + cache.dpos.capacity() * 4 + cache.dval.capacity() * 8
                + cache.quiet_bands.capacity() + cache.band_detail.capacity() * 4;
            assert!(held as u64 <= cache_bytes(*w as u32, *h as u32), "{w}x{h}x{c}: {held} > {}", cache_bytes(*w as u32, *h as u32));
            }
        }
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
