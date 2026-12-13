//! Conversion of decoded high-bit-depth and HDR video pictures to the 8-bit
//! BT.709 4:2:0 pictures the H.264 encoder takes.
//!
//! iPhone (HDR Video on, the default since iPhone 12) and many Android phones
//! record 10-bit HEVC with BT.2020 primaries and an HLG or PQ transfer. The
//! output is 8-bit SDR H.264, which cannot carry HDR, so those pictures are
//! tone-mapped to BT.709 SDR here instead of being refused:
//!
//! 1. Y'CbCr (BT.2020 non-constant luminance, limited range) → R'G'B'.
//! 2. R'G'B' → linear light: HLG inverse OETF plus the BT.2100 OOTF for a
//!    1000 cd/m² display, or the PQ EOTF; normalised so HDR reference white
//!    (203 cd/m², BT.2408) is SDR 1.0.
//! 3. Luminance tone curve: identity up to a knee, then a C¹-continuous
//!    rational roll-off that maps the stream's peak to SDR white. RGB is
//!    scaled by the luminance ratio, so hue is kept.
//! 4. BT.2020 → BT.709 primaries in linear light, clipped to [0, 1].
//! 5. Inverse BT.1886 (display gamma 2.4) and BT.709 Y'CbCr, limited range.
//!    Chroma is the average of the 2×2 block's R'G'B'.
//!
//! This is a deterministic display approximation, not an HDR-preserving
//! conversion: highlights above reference white are compressed and the wide
//! gamut is clipped to BT.709.
use crate::Result;

/// Reference white of HDR content in cd/m² (ITU-R BT.2408).
const REF_WHITE: f32 = 203.0;
/// Linear light up to this level (SDR 1.0 = reference white) passes unchanged.
const KNEE: f32 = 0.75;
const LUT_IN: usize = 4096;
const LUT_OUT: usize = 16384;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Transfer {
    /// BT.709/BT.601/BT.2020 SDR camera curve, displayed with gamma 2.4.
    Sdr,
    /// ARIB STD-B67 / BT.2100 hybrid log-gamma.
    Hlg,
    /// SMPTE ST 2084 / BT.2100 perceptual quantizer.
    Pq,
}

/// How decoded pictures become 8-bit BT.709 planes.
#[derive(Debug)]
pub enum Plan {
    /// SDR in the source colour space: 8-bit planes as decoded, deeper ones
    /// rounded to 8 bits.
    Requantize,
    /// Transfer and/or gamut conversion to BT.709 SDR.
    Convert(Box<Converter>),
}

pub struct Converter {
    transfer: Transfer,
    /// Linear light of the brightest signal, in SDR units (1.0 = reference white).
    peak: f32,
    /// Signal → linear light for one R'G'B' component (HLG: scene light).
    lut_in: Vec<f32>,
    /// HLG OOTF factor Ys^(γ−1) indexed by sqrt(Ys); empty for other transfers.
    lut_ootf: Vec<f32>,
    /// Linear [0, 1] → BT.1886 inverse, indexed by sqrt(linear).
    lut_out: Vec<f32>,
    /// BT.2020 → BT.709 in linear light (identity when primaries are BT.709).
    gamut: [[f32; 3]; 3],
    /// BT.2020 or BT.709 luma coefficients of the source matrix.
    kr: f32,
    kb: f32,
}

impl std::fmt::Debug for Converter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Converter").field("transfer", &self.transfer).field("peak", &self.peak).finish()
    }
}

fn hlg_inverse_oetf(e: f32) -> f32 {
    let (a, b, c) = (0.178_832_77_f32, 0.284_668_92_f32, 0.559_910_7_f32);
    if e <= 0.5 { e * e / 3.0 } else { (((e - c) / a).exp() + b) / 12.0 }
}

fn pq_eotf(e: f32) -> f32 {
    let (m1, m2) = (0.159_301_76_f32, 78.843_75_f32);
    let (c1, c2, c3) = (0.835_937_5_f32, 18.851_563_f32, 18.687_5_f32);
    let p = e.max(0.0).powf(1.0 / m2);
    10_000.0 * ((p - c1).max(0.0) / (c2 - c3 * p)).powf(1.0 / m1)
}

impl Converter {
    /// `wide`: source primaries are BT.2020. `peak_nits`: brightest light
    /// the stream is mastered for (PQ), from MaxCLL/mastering metadata.
    pub fn new(transfer: Transfer, wide: bool, peak_nits: f32) -> Self {
        let lut_in = (0..=LUT_IN).map(|i| {
            let e = i as f32 / LUT_IN as f32;
            match transfer {
                Transfer::Sdr => e.powf(2.4),
                Transfer::Hlg => hlg_inverse_oetf(e),
                Transfer::Pq => pq_eotf(e) / REF_WHITE,
            }
        }).collect();
        // BT.2100 HLG OOTF for a 1000 cd/m² display: Fd = 1000·Ys^0.2·E.
        let lut_ootf = if transfer == Transfer::Hlg {
            (0..=LUT_IN).map(|i| (i as f32 / LUT_IN as f32).powf(0.4) * 1000.0 / REF_WHITE).collect()
        } else { Vec::new() };
        let lut_out = (0..=LUT_OUT).map(|i| (i as f32 / LUT_OUT as f32).powf(2.0 / 2.4)).collect();
        let peak = match transfer {
            Transfer::Sdr => 1.0,
            Transfer::Hlg => 1000.0 / REF_WHITE,
            Transfer::Pq => peak_nits.clamp(REF_WHITE, 10_000.0) / REF_WHITE,
        };
        let gamut = if wide {
            [[1.660_491, -0.587_641_1, -0.072_849_9],
             [-0.124_550_5, 1.132_899_9, -0.008_349_4],
             [-0.018_150_8, -0.100_578_9, 1.118_729_7]]
        } else { [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] };
        let (kr, kb) = if wide { (0.2627, 0.0593) } else { (0.2126, 0.0722) };
        Converter { transfer, peak, lut_in, lut_ootf, lut_out, gamut, kr, kb }
    }

    fn tone(&self, y: f32) -> f32 {
        if y <= KNEE || self.peak <= 1.0 { return y; }
        let (d, r, dmax) = (y - KNEE, 1.0 - KNEE, self.peak - KNEE);
        // g(0)=0, g'(0)=1, g(dmax)=r; monotonic because dmax > r.
        KNEE + d / (1.0 + d * (1.0 / r - 1.0 / dmax))
    }

    #[inline]
    fn lut(t: &[f32], x: f32, n: usize) -> f32 { t[((x.clamp(0.0, 1.0) * n as f32) + 0.5) as usize] }

    /// One pixel: source R'G'B' signal → BT.709 R'G'B' signal in [0, 1].
    fn pixel(&self, rgb: [f32; 3]) -> [f32; 3] {
        let mut l = rgb.map(|v| Self::lut(&self.lut_in, v, LUT_IN));
        let lum = |l: &[f32; 3]| 0.2627 * l[0] + 0.6780 * l[1] + 0.0593 * l[2];
        if self.transfer == Transfer::Hlg {
            let ys = lum(&l);
            let k = Self::lut(&self.lut_ootf, ys.max(0.0).sqrt(), LUT_IN);
            l = l.map(|v| v * k);
        }
        if self.peak > 1.0 {
            let y = if self.kr > 0.25 { lum(&l) } else { 0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2] };
            if y > KNEE { let s = self.tone(y) / y; l = l.map(|v| v * s); }
        }
        let g = &self.gamut;
        let o = [0, 1, 2].map(|i| g[i][0] * l[0] + g[i][1] * l[1] + g[i][2] * l[2]);
        o.map(|v| Self::lut(&self.lut_out, v.clamp(0.0, 1.0).sqrt(), LUT_OUT))
    }

    /// Convert limited-range 4:2:0 planes of `depth` bits to 8-bit BT.709.
    fn convert(&self, w: usize, h: usize, depth: u8, y: &[u16], u: &[u16], v: &[u16]) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let scale = f32::from(1u16 << (depth - 8));
        let (y0, yr, cr) = (16.0 * scale, 219.0 * scale, 224.0 * scale);
        let (kr, kb) = (self.kr, self.kb);
        let kg = 1.0 - kr - kb;
        let (cw, ch) = (w / 2, h / 2);
        let mut oy = vec![0u8; w * h];
        let (mut ou, mut ov) = (vec![0u8; cw * ch], vec![0u8; cw * ch]);
        let q = |v: f32| (v + 0.5).clamp(0.0, 255.0) as u8;
        for by in 0..ch {
            for bx in 0..cw {
                let c = by * cw + bx;
                let pb = (f32::from(u[c]) - 128.0 * scale) / cr;
                let pr = (f32::from(v[c]) - 128.0 * scale) / cr;
                let mut sum = [0.0f32; 3];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let p = (2 * by + dy) * w + 2 * bx + dx;
                    let yy = (f32::from(y[p]) - y0) / yr;
                    let r = yy + 2.0 * (1.0 - kr) * pr;
                    let b = yy + 2.0 * (1.0 - kb) * pb;
                    let g = (yy - kr * r - kb * b) / kg;
                    let o = self.pixel([r, g, b]);
                    oy[p] = q(16.0 + 219.0 * (0.2126 * o[0] + 0.7152 * o[1] + 0.0722 * o[2]));
                    for i in 0..3 { sum[i] += o[i] * 0.25; }
                }
                let yy = 0.2126 * sum[0] + 0.7152 * sum[1] + 0.0722 * sum[2];
                ou[c] = q(128.0 + 224.0 * (sum[2] - yy) / 1.8556);
                ov[c] = q(128.0 + 224.0 * (sum[0] - yy) / 1.5748);
            }
        }
        (oy, ou, ov)
    }
}

/// Owned 8-bit planes, or borrowed ones when no conversion is needed.
pub enum Planes<'a> { Borrowed(&'a [u8], &'a [u8], &'a [u8]), Owned(Vec<u8>, Vec<u8>, Vec<u8>) }
impl Planes<'_> {
    pub fn get(&self) -> (&[u8], &[u8], &[u8]) {
        match self { Planes::Borrowed(y, u, v) => (y, u, v), Planes::Owned(y, u, v) => (y, u, v) }
    }
}

fn widen(p: &[u8]) -> Vec<u16> { p.iter().map(|&x| u16::from(x)).collect() }

/// Apply `plan` to one decoded 4:2:0 picture (8-bit or 16-bit storage).
pub fn apply<'a>(plan: &Plan, w: u32, h: u32, depth: u8, y8: Option<(&'a [u8], &'a [u8], &'a [u8])>, y16: Option<(&[u16], &[u16], &[u16])>) -> Result<Planes<'a>> {
    let (w, h) = (w as usize, h as usize);
    if w % 2 != 0 || h % 2 != 0 { return Err("Video must be even-sized.".into()); }
    if !(8..=12).contains(&depth) { return Err("Unsupported video bit depth.".into()); }
    let ok = |a: usize, b: usize, c: usize| a == w * h && b == (w / 2) * (h / 2) && c == b;
    match (plan, y8, y16) {
        (Plan::Requantize, Some((y, u, v)), _) => Ok(Planes::Borrowed(y, u, v)),
        (Plan::Convert(c), Some((y, u, v)), _) => {
            if !ok(y.len(), u.len(), v.len()) { return Err("Unsupported picture layout.".into()); }
            let (a, b, d) = c.convert(w, h, 8, &widen(y), &widen(u), &widen(v));
            Ok(Planes::Owned(a, b, d))
        }
        (Plan::Requantize, None, Some((y, u, v))) => {
            let sh = depth - 8;
            let r = |p: &[u16]| p.iter().map(|&x| ((u32::from(x) + (1 << (sh - 1))) >> sh).min(255) as u8).collect::<Vec<u8>>();
            if sh == 0 { return Ok(Planes::Owned(y.iter().map(|&x| x.min(255) as u8).collect(), u.iter().map(|&x| x.min(255) as u8).collect(), v.iter().map(|&x| x.min(255) as u8).collect())); }
            Ok(Planes::Owned(r(y), r(u), r(v)))
        }
        (Plan::Convert(c), None, Some((y, u, v))) => {
            if !ok(y.len(), u.len(), v.len()) { return Err("Unsupported picture layout.".into()); }
            let (a, b, d) = c.convert(w, h, depth, y, u, v);
            Ok(Planes::Owned(a, b, d))
        }
        _ => Err("Unsupported picture storage.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(c: &Converter, depth: u8, y: u16, u: u16, v: u16) -> (u8, u8, u8) {
        let (a, b, d) = c.convert(2, 2, depth, &[y; 4], &[u], &[v]);
        (a[0], b[0], d[0])
    }

    #[test]
    fn sdr_709_round_trips() {
        let c = Converter::new(Transfer::Sdr, false, 0.0);
        for (y, u, v) in [(16, 128, 128), (235, 128, 128), (126, 128, 128), (100, 150, 90), (140, 100, 160)] {
            let (a, b, d) = one(&c, 8, y, u, v);
            assert!((i32::from(a) - i32::from(y)).abs() <= 1, "{y}->{a}");
            assert!((i32::from(b) - i32::from(u)).abs() <= 2 && (i32::from(d) - i32::from(v)).abs() <= 2);
        }
    }

    #[test]
    fn hlg_black_white_and_neutral() {
        let c = Converter::new(Transfer::Hlg, true, 0.0);
        assert_eq!(one(&c, 10, 64, 512, 512), (16, 128, 128));
        // 75 % HLG = reference white: bright, neutral, below clipping.
        let (y, u, v) = one(&c, 10, 64 + (0.75 * 876.0) as u16, 512, 512);
        assert!((215..235).contains(&y), "{y}");
        assert!(u.abs_diff(128) <= 1 && v.abs_diff(128) <= 1);
        // Peak white maps to SDR white.
        assert!(one(&c, 10, 940, 512, 512).0 >= 234);
    }

    #[test]
    fn tone_curve_is_monotonic_and_bounded() {
        let c = Converter::new(Transfer::Pq, true, 1000.0);
        let mut prev = -1.0;
        for i in 0..=1000 {
            let x = i as f32 * c.peak / 1000.0;
            let t = c.tone(x);
            assert!(t >= prev && t <= 1.0 + 1e-5);
            prev = t;
        }
        assert!((c.tone(c.peak) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn pq_reference_white_is_bright_not_clipped() {
        let c = Converter::new(Transfer::Pq, true, 1000.0);
        // PQ code for 203 cd/m² ≈ 0.58.
        let (y, _, _) = one(&c, 10, 64 + (0.5806 * 876.0) as u16, 512, 512);
        assert!((210..235).contains(&y), "{y}");
    }

    #[test]
    fn requantize_rounds() {
        let p = apply(&Plan::Requantize, 2, 2, 10, None, Some((&[64, 940, 502, 503], &[512], &[512]))).unwrap();
        let (y, u, _) = p.get();
        assert_eq!(y, &[16, 235, 126, 126]);
        assert_eq!(u, &[128]);
    }
}
