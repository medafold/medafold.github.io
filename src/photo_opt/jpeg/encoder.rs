//! In-house baseline JPEG encoder front end with chroma subsampling.
//!
//! RGB (or grey) samples → YCbCr → optional chroma downsampling (4:2:2 or
//! 4:2:0) → forward DCT → quantization with the T.81 Annex K tables scaled
//! by quality → interleaved MCUs → Huffman coding through the shared
//! `entropy::Writer` with the Annex K standard tables.
//!
//! Only integer arithmetic is used (fixed-point colour conversion, the
//! libjpeg "islow" integer DCT, integer quantization), so native and
//! wasm32 builds produce identical bytes for identical input. Work and memory
//! are streamed one MCU row at a time: O(width) besides the output.
//!
//! The container matches what the `image` crate's encoder wrote before (SOI,
//! JFIF APP0 with a 1:1 aspect ratio, Exif APP1, ICC APP2 chunks, SOF0, DQT,
//! DHT, SOS), so the metadata and density handling around it is unchanged.
//! The guarded search rewrites the accepted candidate with per-image optimal
//! Huffman tables (`jpeg::optimize`), which keeps every coefficient.
use super::entropy::{Encoder, Table, Writer};
use super::symbols;

/// Chroma sampling of a colour JPEG (luma factors; chroma is always 1×1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sampling { S444, S422, S420 }
impl Sampling {
    pub fn code(self) -> &'static str { match self { Sampling::S444 => "4:4:4", Sampling::S422 => "4:2:2", Sampling::S420 => "4:2:0" } }
    /// Luma (horizontal, vertical) sampling factors.
    fn factors(self) -> (usize, usize) { match self { Sampling::S444 => (1, 1), Sampling::S422 => (2, 1), Sampling::S420 => (2, 2) } }
}

/// Metadata the encoder writes itself (XMP is inserted by the caller).
#[derive(Default)]
pub(crate) struct Meta<'a> { pub exif: Option<&'a [u8]>, pub icc: Option<&'a [u8]> }

/// Natural (row-major) index of each zigzag position.
pub(crate) const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5,
    12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// Annex K tables K.1 (luminance) and K.2 (chrominance), natural order.
const STD_LUMA_Q: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55,
    14, 13, 16, 24, 40, 57, 69, 56, 14, 17, 22, 29, 51, 87, 80, 62,
    18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113, 92,
    49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];
const STD_CHROMA_Q: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99,
    24, 26, 56, 99, 99, 99, 99, 99, 47, 66, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

/// Annex K.3 standard Huffman tables: (BITS, HUFFVAL).
const DC_LUMA: ([u8; 16], &[u8]) = ([0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0], &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
const DC_CHROMA: ([u8; 16], &[u8]) = ([0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0], &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
const AC_LUMA: ([u8; 16], &[u8]) = ([0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d], &[
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
    0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5,
    0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
]);
const AC_CHROMA: ([u8; 16], &[u8]) = ([0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77], &[
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0,
    0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
    0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5,
    0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
    0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda,
    0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
]);

/// libjpeg quality scaling (`jpeg_quality_scaling`), baseline-limited to 1..=255.
pub(crate) fn quant_table(base: &[u8; 64], quality: u8) -> [u16; 64] {
    let q = u32::from(quality.clamp(1, 100));
    let scale = if q < 50 { 5000 / q } else { 200 - 2 * q };
    let mut t = [0u16; 64];
    for (o, &b) in t.iter_mut().zip(base) { *o = ((u32::from(b) * scale + 50) / 100).clamp(1, 255) as u16; }
    t
}

// libjpeg jfdctint.c ("islow"): 13-bit constants, 2 extra bits after pass 1.
const CONST_BITS: i32 = 13;
const PASS1_BITS: i32 = 2;
const F0_298: i32 = 2446;
const F0_390: i32 = 3196;
const F0_541: i32 = 4433;
const F0_765: i32 = 6270;
const F0_899: i32 = 7373;
const F1_175: i32 = 9633;
const F1_501: i32 = 12299;
const F1_847: i32 = 15137;
const F1_961: i32 = 16069;
const F2_053: i32 = 16819;
const F2_562: i32 = 20995;
const F3_072: i32 = 25172;
#[inline(always)]
fn descale(x: i32, n: i32) -> i32 { (x + (1 << (n - 1))) >> n }

/// Forward 8×8 DCT of level-shifted samples, in place, natural order. The
/// result is the true DCT scaled by 8 (as in libjpeg).
fn fdct(d: &mut [i32; 64]) {
    for r in 0..8 {
        let p = &mut d[r * 8..r * 8 + 8];
        let (t0, t7) = (p[0] + p[7], p[0] - p[7]);
        let (t1, t6) = (p[1] + p[6], p[1] - p[6]);
        let (t2, t5) = (p[2] + p[5], p[2] - p[5]);
        let (t3, t4) = (p[3] + p[4], p[3] - p[4]);
        let (t10, t13, t11, t12) = (t0 + t3, t0 - t3, t1 + t2, t1 - t2);
        p[0] = (t10 + t11) << PASS1_BITS;
        p[4] = (t10 - t11) << PASS1_BITS;
        let z1 = (t12 + t13) * F0_541;
        p[2] = descale(z1 + t13 * F0_765, CONST_BITS - PASS1_BITS);
        p[6] = descale(z1 - t12 * F1_847, CONST_BITS - PASS1_BITS);
        let (z1, z2, z3, z4) = (t4 + t7, t5 + t6, t4 + t6, t5 + t7);
        let z5 = (z3 + z4) * F1_175;
        let (t4, t5, t6, t7) = (t4 * F0_298, t5 * F2_053, t6 * F3_072, t7 * F1_501);
        let (z1, z2) = (-z1 * F0_899, -z2 * F2_562);
        let (z3, z4) = (-z3 * F1_961 + z5, -z4 * F0_390 + z5);
        p[7] = descale(t4 + z1 + z3, CONST_BITS - PASS1_BITS);
        p[5] = descale(t5 + z2 + z4, CONST_BITS - PASS1_BITS);
        p[3] = descale(t6 + z2 + z3, CONST_BITS - PASS1_BITS);
        p[1] = descale(t7 + z1 + z4, CONST_BITS - PASS1_BITS);
    }
    for c in 0..8 {
        let g = |i: usize| d[i * 8 + c];
        let (t0, t7) = (g(0) + g(7), g(0) - g(7));
        let (t1, t6) = (g(1) + g(6), g(1) - g(6));
        let (t2, t5) = (g(2) + g(5), g(2) - g(5));
        let (t3, t4) = (g(3) + g(4), g(3) - g(4));
        let (t10, t13, t11, t12) = (t0 + t3, t0 - t3, t1 + t2, t1 - t2);
        let z1 = (t12 + t13) * F0_541;
        let o2 = descale(z1 + t13 * F0_765, CONST_BITS + PASS1_BITS);
        let o6 = descale(z1 - t12 * F1_847, CONST_BITS + PASS1_BITS);
        let (z1, z2, z3, z4) = (t4 + t7, t5 + t6, t4 + t6, t5 + t7);
        let z5 = (z3 + z4) * F1_175;
        let (t4, t5, t6, t7) = (t4 * F0_298, t5 * F2_053, t6 * F3_072, t7 * F1_501);
        let (z1, z2) = (-z1 * F0_899, -z2 * F2_562);
        let (z3, z4) = (-z3 * F1_961 + z5, -z4 * F0_390 + z5);
        d[c] = descale(t10 + t11, PASS1_BITS);
        d[32 + c] = descale(t10 - t11, PASS1_BITS);
        d[16 + c] = o2;
        d[48 + c] = o6;
        d[56 + c] = descale(t4 + z1 + z3, CONST_BITS + PASS1_BITS);
        d[40 + c] = descale(t5 + z2 + z4, CONST_BITS + PASS1_BITS);
        d[24 + c] = descale(t6 + z2 + z3, CONST_BITS + PASS1_BITS);
        d[8 + c] = descale(t7 + z1 + z4, CONST_BITS + PASS1_BITS);
    }
}

/// Fixed-point BT.601 full-range RGB → YCbCr (16 fractional bits, rounded),
/// identical to the `image` crate's encoder.
#[inline(always)]
fn ycc(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let (r, g, b) = (i32::from(r), i32::from(g), i32::from(b));
    const HALF: i32 = (1 << 15) - 1;
    const BIAS: i32 = (128 << 16) + HALF;
    let y = (19595 * r + 38469 * g + 7471 * b + HALF) >> 16;
    let cb = (-11059 * r - 21709 * g + 32768 * b + BIAS) >> 16;
    let cr = (32768 * r - 27439 * g - 5329 * b + BIAS) >> 16;
    (y as u8, cb as u8, cr as u8)
}

/// Quantize one DCT block (×8 scale) into zigzag order, clamped to the
/// baseline range. Same rule as the `image` crate's encoder (and the same
/// result as its f32 arithmetic, in integers): drop the ×8 scale by truncating
/// toward zero, then divide by the table entry rounding to the nearest
/// integer, ties away from zero. The truncation is a slight dead zone: plain
/// rounding of the scaled value was 0.2–2.3 % larger at the same quality on
/// the calibration set, at about the same PSNR.
///
/// The division by 2q is done as a multiplication by a 32.32 fixed-point
/// reciprocal, exact for every dividend below 2^17 (see the exhaustive test);
/// DCT outputs stay far below that.
#[inline]
fn quantize(d: &[i32; 64], qt: &Divisors, z: &mut [i16; 64]) {
    // Natural order first (contiguous, vectorizable), then the zigzag gather.
    let mut nat = [0i16; 64];
    for i in 0..64 {
        let t = d[i] / 8;
        let n = 2 * t.unsigned_abs() + qt.q[i];
        debug_assert!(n < 1 << 17);
        let v = ((u64::from(n) * u64::from(qt.recip[i])) >> 32) as i32;
        let v = if t < 0 { -v } else { v };
        nat[i] = v.clamp(-1023, 1023) as i16;
    }
    for (o, &i) in z.iter_mut().zip(ZIGZAG.iter()) { *o = nat[i]; }
}

/// Quantization divisors (natural order) with the reciprocal of 2q.
struct Divisors { q: [u32; 64], recip: [u32; 64] }
impl Divisors {
    fn new(t: &[u16; 64]) -> Divisors {
        let q = t.map(u32::from);
        Divisors { q, recip: q.map(|q| u32::try_from(recip2(q)).expect("2^32 / 2q < 2^32")) }
    }
}
/// floor(2^32 / (2q)) + 1: `(n * recip2(q)) >> 32 == n / (2q)` for n < 2^17, 1 <= q <= 255.
fn recip2(q: u32) -> u64 { (1u64 << 32) / u64::from(2 * q) + 1 }

fn segment(out: &mut Vec<u8>, marker: u8, parts: &[&[u8]]) -> Result<(), String> {
    let n: usize = parts.iter().map(|p| p.len()).sum::<usize>() + 2;
    if n > 0xffff { return Err(format!("JPEG segment {marker:#04x} exceeds 65535 bytes")); }
    out.extend_from_slice(&[0xff, marker]);
    out.extend_from_slice(&(n as u16).to_be_bytes());
    for p in parts { out.extend_from_slice(p); }
    Ok(())
}

struct Comp { id: u8, h: usize, v: usize, tq: usize, dc: Encoder, ac: Encoder }

/// Encode 8-bit grey (`channels` 1) or RGB (`channels` 3) samples as a
/// baseline JPEG. `sampling` applies to colour input only.
pub(crate) fn encode(px: &[u8], width: u32, height: u32, channels: usize, quality: u8, sampling: Sampling, meta: &Meta) -> Result<Vec<u8>, String> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || w > 0xffff || h > 0xffff { return Err("JPEG dimensions must be 1..=65535.".into()); }
    if !matches!(channels, 1 | 3) { return Err("JPEG encoder takes grey or RGB samples.".into()); }
    if w.checked_mul(h).and_then(|v| v.checked_mul(channels)) != Some(px.len()) { return Err("JPEG encoder: buffer length does not match the dimensions.".into()); }
    let colour = channels == 3;
    let (hs, vs) = if colour { sampling.factors() } else { (1, 1) };
    let table = |t: &([u8; 16], &[u8])| Table { counts: t.0, values: t.1.to_vec() };
    let enc = |t: &([u8; 16], &[u8])| Encoder::new(&table(t)).map_err(|e| e.to_string());
    let mut comps = vec![Comp { id: 1, h: hs, v: vs, tq: 0, dc: enc(&DC_LUMA)?, ac: enc(&AC_LUMA)? }];
    if colour {
        for id in [2, 3] { comps.push(Comp { id, h: 1, v: 1, tq: 1, dc: enc(&DC_CHROMA)?, ac: enc(&AC_CHROMA)? }); }
    }
    let qt = [quant_table(&STD_LUMA_Q, quality), quant_table(&STD_CHROMA_Q, quality)];
    let div = [Divisors::new(&qt[0]), Divisors::new(&qt[1])];

    let mut out = Vec::with_capacity(1024 + w * h * channels / 8);
    out.extend_from_slice(&[0xff, 0xd8]);
    segment(&mut out, 0xe0, &[b"JFIF\0", &[1, 2, 0, 0, 1, 0, 1, 0, 0]])?;
    if let Some(e) = meta.exif.filter(|e| !e.is_empty()) { segment(&mut out, 0xe1, &[b"Exif\0\0", e])?; }
    if let Some(icc) = meta.icc.filter(|p| !p.is_empty()) {
        const CHUNK: usize = 65533 - 14;
        let n = icc.len().div_ceil(CHUNK);
        if n > 255 { return Err("ICC profile too large for JPEG APP2 chunks.".into()); }
        for (i, c) in icc.chunks(CHUNK).enumerate() { segment(&mut out, 0xe2, &[b"ICC_PROFILE\0", &[(i + 1) as u8, n as u8], c])?; }
    }
    let mut sof = vec![8u8];
    sof.extend_from_slice(&(h as u16).to_be_bytes());
    sof.extend_from_slice(&(w as u16).to_be_bytes());
    sof.push(comps.len() as u8);
    for c in &comps { sof.extend_from_slice(&[c.id, ((c.h as u8) << 4) | c.v as u8, c.tq as u8]); }
    segment(&mut out, 0xc0, &[&sof])?;
    for (i, t) in qt.iter().enumerate().take(if colour { 2 } else { 1 }) {
        let z: Vec<u8> = ZIGZAG.iter().map(|&n| t[n] as u8).collect();
        segment(&mut out, 0xdb, &[&[i as u8], &z])?;
    }
    let dht = |out: &mut Vec<u8>, class_id: u8, t: &([u8; 16], &[u8])| segment(out, 0xc4, &[&[class_id], &t.0, t.1]);
    dht(&mut out, 0x00, &DC_LUMA)?;
    dht(&mut out, 0x10, &AC_LUMA)?;
    if colour { dht(&mut out, 0x01, &DC_CHROMA)?; dht(&mut out, 0x11, &AC_CHROMA)?; }
    let mut sos = vec![comps.len() as u8];
    for c in &comps { let t = if c.id == 1 { 0x00 } else { 0x11 }; sos.extend_from_slice(&[c.id, t]); }
    sos.extend_from_slice(&[0, 63, 0]);
    segment(&mut out, 0xda, &[&sos])?;

    // One MCU row at a time. Full-resolution planes are padded to whole MCUs
    // by repeating the last column and row; chroma is then downsampled with
    // libjpeg's alternating rounding bias, so it is unbiased on average.
    let (mw, mh) = (8 * hs, 8 * vs);
    let (mcux, mcuy) = (w.div_ceil(mw), h.div_ceil(mh));
    let pw = mcux * mw;
    let cw = pw / hs;
    let mut y_plane = vec![0u8; pw * mh];
    let (mut cb_full, mut cr_full) = if colour { (vec![0u8; pw * mh], vec![0u8; pw * mh]) } else { (Vec::new(), Vec::new()) };
    let sub = colour && (hs, vs) != (1, 1);
    let (mut cb, mut cr) = if sub { (vec![0u8; cw * 8], vec![0u8; cw * 8]) } else { (Vec::new(), Vec::new()) };
    let mut wr = Writer::from_vec(out);
    let mut pred = [0i32; 3];
    let (mut d, mut z) = ([0i32; 64], [0i16; 64]);
    let mut fail: Option<String> = None;
    for my in 0..mcuy {
        for r in 0..mh {
            let sy = (my * mh + r).min(h - 1);
            let row = &px[sy * w * channels..(sy + 1) * w * channels];
            let o = r * pw;
            if colour {
                for x in 0..w {
                    let (yy, b, rr) = ycc(row[3 * x], row[3 * x + 1], row[3 * x + 2]);
                    y_plane[o + x] = yy; cb_full[o + x] = b; cr_full[o + x] = rr;
                }
                for x in w..pw { y_plane[o + x] = y_plane[o + w - 1]; cb_full[o + x] = cb_full[o + w - 1]; cr_full[o + x] = cr_full[o + w - 1]; }
            } else {
                y_plane[o..o + w].copy_from_slice(row);
                for x in w..pw { y_plane[o + x] = y_plane[o + w - 1]; }
            }
        }
        if sub {
            for (full, dst) in [(&cb_full, &mut cb), (&cr_full, &mut cr)] {
                for r in 0..8 {
                    let (a, b) = (&full[r * vs * pw..], &full[(r * vs + vs - 1) * pw..]);
                    let o = &mut dst[r * cw..(r + 1) * cw];
                    for (c, v) in o.iter_mut().enumerate() {
                        let x = 2 * c;
                        *v = if vs == 2 {
                            let bias = 1 + (c as u32 & 1);
                            ((u32::from(a[x]) + u32::from(a[x + 1]) + u32::from(b[x]) + u32::from(b[x + 1]) + bias) >> 2) as u8
                        } else {
                            ((u32::from(a[x]) + u32::from(a[x + 1]) + (c as u32 & 1)) >> 1) as u8
                        };
                    }
                }
            }
        }
        for mx in 0..mcux {
            for (ci, c) in comps.iter().enumerate() {
                let (plane, stride): (&[u8], usize) = match (ci, sub) {
                    (0, _) => (&y_plane, pw),
                    (1, true) => (&cb, cw),
                    (2, true) => (&cr, cw),
                    (1, false) => (&cb_full, pw),
                    _ => (&cr_full, pw),
                };
                for by in 0..c.v {
                    for bx in 0..c.h {
                        let x0 = (mx * c.h + bx) * 8;
                        for r in 0..8 {
                            let s = &plane[(by * 8 + r) * stride + x0..][..8];
                            for k in 0..8 { d[r * 8 + k] = i32::from(s[k]) - 128; }
                        }
                        fdct(&mut d);
                        quantize(&d, &div[c.tq], &mut z);
                        symbols(&z, pred[ci], |is_dc, sym, bits, size| {
                            let r = if is_dc { c.dc.put_with(&mut wr, sym, bits, size) } else { c.ac.put_with(&mut wr, sym, bits, size) };
                            if let Err(e) = r { fail.get_or_insert(e.to_string()); }
                        });
                        pred[ci] = i32::from(z[0]);
                    }
                }
            }
        }
    }
    if let Some(e) = fail { return Err(e); }
    wr.pad();
    let mut out = wr.out;
    out.extend_from_slice(&[0xff, 0xd9]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::photo_opt::jpeg::{parse, tests::sample_rgb};
    #[test]
    fn reciprocal_division_is_exact() {
        for q in 1..=255u32 {
            let r = recip2(q);
            for n in 0..1u64 << 17 { assert_eq!((n * r) >> 32, n / u64::from(2 * q), "n={n} q={q}"); }
        }
    }
    use image::GenericImageView;

    fn decode(b: &[u8]) -> image::DynamicImage { image::load_from_memory(b).expect("independent decode") }
    /// Smooth, photo-like content (`sample_rgb` is a harsh XOR/wrap pattern).
    fn smooth_rgb(w: u32, h: u32) -> Vec<u8> {
        (0..w * h).flat_map(|i| {
            let (x, y) = (f64::from(i % w), f64::from(i / w));
            let v = 128.0 + 60.0 * (x / 9.0).sin() * (y / 13.0).cos();
            [v as u8, (v * 0.8) as u8, (255.0 - v) as u8]
        }).collect()
    }
    fn psnr(a: &[u8], b: &[u8]) -> f64 {
        let mse = a.iter().zip(b).map(|(&x, &y)| { let d = f64::from(x) - f64::from(y); d * d }).sum::<f64>() / a.len() as f64;
        10.0 * (65025.0 / mse.max(1e-9)).log10()
    }

    /// Reference DCT in f64 (T.81 A.3.3), scaled by 8 like the integer one.
    fn float_dct(s: &[i32; 64]) -> [f64; 64] {
        let mut o = [0.0; 64];
        for v in 0..8 { for u in 0..8 {
            let (cu, cv) = (if u == 0 { std::f64::consts::FRAC_1_SQRT_2 } else { 1.0 }, if v == 0 { std::f64::consts::FRAC_1_SQRT_2 } else { 1.0 });
            let mut acc = 0.0;
            for y in 0..8 { for x in 0..8 {
                acc += f64::from(s[y * 8 + x]) * (((2 * x + 1) as f64 * u as f64 * std::f64::consts::PI) / 16.0).cos() * (((2 * y + 1) as f64 * v as f64 * std::f64::consts::PI) / 16.0).cos();
            } }
            o[v * 8 + u] = 0.25 * cu * cv * acc * 8.0;
        } }
        o
    }

    #[test]
    fn integer_dct_matches_float_reference() {
        let mut seed = 12345u32;
        for case in 0..200 {
            let mut s = [0i32; 64];
            for (i, v) in s.iter_mut().enumerate() {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                *v = match case % 4 { 0 => (seed >> 16) as i32 % 256 - 128, 1 => if (i / 8 + i % 8) % 2 == 0 { 127 } else { -128 }, 2 => (i as i32 * 4) - 128, _ => -128 };
            }
            let f = float_dct(&s);
            let mut d = s;
            fdct(&mut d);
            for i in 0..64 { assert!((f64::from(d[i]) - f[i]).abs() <= 8.0, "case {case} coef {i}: {} vs {}", d[i], f[i]); }
        }
    }

    #[test]
    fn quality_scaling_matches_libjpeg() {
        assert_eq!(quant_table(&STD_LUMA_Q, 50), STD_LUMA_Q.map(u16::from));
        assert!(quant_table(&STD_LUMA_Q, 100).iter().all(|&q| q == 1));
        assert_eq!(quant_table(&STD_LUMA_Q, 1)[0], 255);
        assert_eq!(quant_table(&STD_CHROMA_Q, 75)[0], 9); // (17*50+50)/100
    }

    #[test]
    fn every_sampling_decodes_independently_with_declared_factors() {
        // Odd sizes exercise partial MCUs in both directions.
        for (w, h) in [(1u32, 1u32), (7, 5), (17, 9), (33, 31), (64, 48), (100, 37)] {
            let rgb = smooth_rgb(w, h);
            for (s, factors, name) in [(Sampling::S444, (1, 1), "4:4:4"), (Sampling::S422, (2, 1), "4:2:2"), (Sampling::S420, (2, 2), "4:2:0")] {
                for q in [1u8, 50, 85, 100] {
                    let b = encode(&rgb, w, h, 3, q, s, &Meta::default()).unwrap();
                    let im = decode(&b);
                    assert_eq!(im.dimensions(), (w, h));
                    let p = parse(&b).unwrap();
                    assert_eq!((p.comps[0].h, p.comps[0].v), factors);
                    assert_eq!(p.sampling(), name);
                    if q >= 85 { assert!(psnr(&rgb, im.to_rgb8().as_raw()) > 36.0, "{w}x{h} {name} q{q}"); }
                }
            }
            // Harsh full-resolution chroma texture still decodes at every sampling.
            for s in [Sampling::S444, Sampling::S422, Sampling::S420] { assert_eq!(decode(&encode(&sample_rgb(w, h), w, h, 3, 75, s, &Meta::default()).unwrap()).dimensions(), (w, h)); }
            let grey: Vec<u8> = rgb.chunks(3).map(|p| p[1]).collect();
            let b = encode(&grey, w, h, 1, 90, Sampling::S420, &Meta::default()).unwrap();
            assert_eq!(parse(&b).unwrap().sampling(), "grayscale");
            let im = decode(&b);
            assert!(!im.color().has_color());
            assert_eq!(im.dimensions(), (w, h));
        }
    }

    #[test]
    fn quality_100_444_is_near_lossless_and_420_is_smaller_on_photos() {
        let (w, h) = (96, 64);
        let rgb = smooth_rgb(w, h);
        let b = encode(&rgb, w, h, 3, 100, Sampling::S444, &Meta::default()).unwrap();
        assert!(psnr(&rgb, decode(&b).to_rgb8().as_raw()) > 45.0);
        let a444 = encode(&rgb, w, h, 3, 85, Sampling::S444, &Meta::default()).unwrap();
        let a420 = encode(&rgb, w, h, 3, 85, Sampling::S420, &Meta::default()).unwrap();
        assert!(a420.len() < a444.len(), "{} vs {}", a420.len(), a444.len());
    }

    #[test]
    fn matches_image_crate_encoder_at_444() {
        use image::ImageEncoder;
        let (w, h) = (80, 56);
        for rgb in [smooth_rgb(w, h), sample_rgb(w, h)] {
            for q in [60u8, 85, 95] {
                let mut theirs = Vec::new();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut theirs, q).write_image(&rgb, w, h, image::ExtendedColorType::Rgb8).unwrap();
                let ours = encode(&rgb, w, h, 3, q, Sampling::S444, &Meta::default()).unwrap();
                // Same header layout and tables up to the scan.
                let (pa, pb) = (parse(&theirs).unwrap(), parse(&ours).unwrap());
                assert_eq!(theirs[..pa.sos.end], ours[..pb.sos.end], "q{q}: headers differ");
                // Same colour conversion, quantization rule and tables; the
                // DCTs are both libjpeg "islow" but round differently in the
                // second pass (theirs follows libjpeg 9), so the scans differ
                // in a few coefficients only.
                let ratio = ours.len() as f64 / theirs.len() as f64;
                assert!((0.995..=1.005).contains(&ratio), "q{q}: {ratio}");
                let (pt, po) = (psnr(&rgb, decode(&theirs).to_rgb8().as_raw()), psnr(&rgb, decode(&ours).to_rgb8().as_raw()));
                assert!((po - pt).abs() < 0.05, "q{q}: {po} vs {pt}");
            }
        }
    }

    #[test]
    fn metadata_segments_and_determinism() {
        let (w, h) = (24, 16);
        let rgb = sample_rgb(w, h);
        let exif = b"MM\0*\0\0\0\x08\0\0\0\0\0\0".to_vec();
        let icc: Vec<u8> = (0..140_000u32).map(|i| (i % 251) as u8).collect();
        let b = encode(&rgb, w, h, 3, 90, Sampling::S420, &Meta { exif: Some(&exif), icc: Some(&icc) }).unwrap();
        assert_eq!(b, encode(&rgb, w, h, 3, 90, Sampling::S420, &Meta { exif: Some(&exif), icc: Some(&icc) }).unwrap());
        let mut d = image::ImageReader::new(std::io::Cursor::new(&b)).with_guessed_format().unwrap().into_decoder().unwrap();
        use image::ImageDecoder;
        assert_eq!(d.icc_profile().unwrap().as_deref(), Some(icc.as_slice()));
        let e = d.exif_metadata().unwrap().unwrap();
        assert!(e.ends_with(&exif));
        // Too-large EXIF is refused, never truncated.
        assert!(encode(&rgb, w, h, 3, 90, Sampling::S420, &Meta { exif: Some(&vec![0; 70_000]), icc: None }).is_err());
        assert!(encode(&rgb, w, h, 3, 90, Sampling::S420, &Meta::default()).is_ok());
        assert!(encode(&rgb[..10], w, h, 3, 90, Sampling::S420, &Meta::default()).is_err());
    }

    /// Pinned digest: a change in any arithmetic (or a platform difference,
    /// when run under wasm32) changes these bytes.
    #[test]
    fn output_is_pinned() {
        let (w, h) = (37, 29);
        let rgb = sample_rgb(w, h);
        let mut acc = 0xcbf2_9ce4_8422_2325u64;
        for s in [Sampling::S444, Sampling::S422, Sampling::S420] {
            for q in [40u8, 85, 97] {
                for b in encode(&rgb, w, h, 3, q, s, &Meta::default()).unwrap() { acc = (acc ^ u64::from(b)).wrapping_mul(0x100_0000_01b3); }
            }
        }
        assert_eq!(acc, PINNED, "encoder output changed: {acc:#x}");
    }
    const PINNED: u64 = 0x2acc_7722_8e54_53bc;
}
