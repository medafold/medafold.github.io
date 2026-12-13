//! Streaming Lanczos3 resampler.
//!
//! Performs exactly the arithmetic of `image::imageops::resize` with
//! `FilterType::Lanczos3` (image 0.25.8): a vertical pass then a horizontal
//! pass in `f32`, the same tap positions, the same normalized weights, the
//! same per-sample summation order, clamping and rounding. The output is
//! therefore bit-identical (tested below), but only one `f32` row is held
//! instead of a `width × new_height × 4` `f32` buffer, which for a 48 MP
//! source is about 245 MB of extra memory.
use image::{DynamicImage, ImageBuffer};

fn sinc(t: f32) -> f32 {
    let a = t * std::f32::consts::PI;
    if t == 0.0 { 1.0 } else { a.sin() / a }
}
fn lanczos3(x: f32) -> f32 { if x.abs() < 3.0 { sinc(x) * sinc(x / 3.0) } else { 0.0 } }

struct Taps { left: usize, w: Vec<f32> }

fn taps(len: u32, new_len: u32) -> Vec<Taps> {
    let ratio = len as f32 / new_len as f32;
    let sratio = if ratio < 1.0 { 1.0 } else { ratio };
    let support = 3.0 * sratio;
    (0..new_len).map(|o| {
        let input = (o as f32 + 0.5) * ratio;
        let left = ((input - support).floor() as i64).clamp(0, i64::from(len) - 1);
        let right = ((input + support).ceil() as i64).clamp(left + 1, i64::from(len));
        let input = input - 0.5;
        let mut w = Vec::with_capacity((right - left) as usize);
        let mut sum = 0.0f32;
        for i in left..right {
            let k = lanczos3((i as f32 - input) / sratio);
            w.push(k);
            sum += k;
        }
        for k in w.iter_mut() { *k /= sum; }
        Taps { left: left as usize, w }
    }).collect()
}

trait Sample: Copy {
    const MAX: f32;
    fn to_f32(self) -> f32;
    fn from_f32(v: f32) -> Self;
}
impl Sample for u8 {
    const MAX: f32 = 255.0;
    fn to_f32(self) -> f32 { f32::from(self) }
    fn from_f32(v: f32) -> Self { v.round() as u8 }
}
impl Sample for u16 {
    const MAX: f32 = 65535.0;
    fn to_f32(self) -> f32 { f32::from(self) }
    fn from_f32(v: f32) -> Self { v.round() as u16 }
}

fn resize_raw<S: Sample>(src: &[S], w: u32, h: u32, n: usize, nw: u32, nh: u32) -> Vec<S> {
    let stride = w as usize * n;
    let vt = taps(h, nh);
    let ht = taps(w, nw);
    let mut out = Vec::with_capacity(nw as usize * nh as usize * n);
    let mut row = vec![0f32; stride];
    for t in &vt {
        // Vertical pass for one output row. Each element accumulates its
        // taps in ascending order, as in the reference implementation.
        row.fill(0.0);
        for (i, &k) in t.w.iter().enumerate() {
            let line = &src[(t.left + i) * stride..(t.left + i + 1) * stride];
            for (acc, &v) in row.iter_mut().zip(line) { *acc += v.to_f32() * k; }
        }
        // Horizontal pass, clamp and round to nearest.
        for hz in &ht {
            for c in 0..n {
                let mut acc = 0.0f32;
                for (i, &k) in hz.w.iter().enumerate() { acc += row[(hz.left + i) * n + c] * k; }
                let v = if acc < 0.0 { 0.0 } else if acc > S::MAX { S::MAX } else { acc };
                out.push(S::from_f32(v));
            }
        }
    }
    out
}

/// Lanczos3 resize with bounded working memory. Integer layouts are handled
/// here; other layouts (32-bit float) fall back to the `image` crate.
pub(crate) fn resize(im: &DynamicImage, nw: u32, nh: u32) -> DynamicImage {
    let (w, h) = (im.width(), im.height());
    if (nw, nh) == (w, h) || w == 0 || h == 0 || nw == 0 || nh == 0 {
        return im.resize_exact(nw, nh, image::imageops::FilterType::Lanczos3);
    }
    macro_rules! go {
        ($b:expr, $n:expr, $v:ident) => {
            DynamicImage::$v(ImageBuffer::from_raw(nw, nh, resize_raw($b.as_raw(), w, h, $n, nw, nh)).expect("buffer size"))
        };
    }
    match im {
        DynamicImage::ImageLuma8(b) => go!(b, 1, ImageLuma8),
        DynamicImage::ImageLumaA8(b) => go!(b, 2, ImageLumaA8),
        DynamicImage::ImageRgb8(b) => go!(b, 3, ImageRgb8),
        DynamicImage::ImageRgba8(b) => go!(b, 4, ImageRgba8),
        DynamicImage::ImageLuma16(b) => go!(b, 1, ImageLuma16),
        DynamicImage::ImageLumaA16(b) => go!(b, 2, ImageLumaA16),
        DynamicImage::ImageRgb16(b) => go!(b, 3, ImageRgb16),
        DynamicImage::ImageRgba16(b) => go!(b, 4, ImageRgba16),
        other => other.resize_exact(nw, nh, image::imageops::FilterType::Lanczos3),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rng(seed: u64) -> impl FnMut() -> u64 { let mut s = seed; move || { s ^= s << 13; s ^= s >> 7; s ^= s << 17; s } }

    #[test]
    fn bit_identical_to_the_image_crate() {
        let mut r = rng(5);
        let sizes = [(1u32, 1u32, 1u32, 1u32), (17, 9, 5, 3), (64, 48, 25, 19), (300, 200, 128, 85), (97, 131, 40, 160), (8, 8, 20, 13), (500, 7, 63, 2)];
        for &(w, h, nw, nh) in &sizes {
            let px = (w * h) as usize;
            // Smooth gradients plus noise and hard edges (ringing exercises clamping).
            let v8 = |r: &mut dyn FnMut() -> u64, i: usize| -> u8 { if i % 11 == 0 { if r() & 1 == 0 { 0 } else { 255 } } else { ((i * 7) as u64 + r() % 40) as u8 } };
            let mut f = || r();
            let l8: Vec<u8> = (0..px).map(|i| v8(&mut f, i)).collect();
            let la8: Vec<u8> = (0..px * 2).map(|i| v8(&mut f, i)).collect();
            let rgb8: Vec<u8> = (0..px * 3).map(|i| v8(&mut f, i)).collect();
            let rgba8: Vec<u8> = (0..px * 4).map(|i| v8(&mut f, i)).collect();
            let rgb16: Vec<u16> = (0..px * 3).map(|i| if i % 13 == 0 { 65535 } else { (i as u64 * 977 + f() % 3000) as u16 }).collect();
            let l16: Vec<u16> = (0..px).map(|i| (i as u64 * 31 + f() % 900) as u16).collect();
            let rgba16: Vec<u16> = (0..px * 4).map(|i| (f() % 65536) as u16 ^ (i as u16)).collect();
            let images = [
                DynamicImage::ImageLuma8(ImageBuffer::from_raw(w, h, l8).unwrap()),
                DynamicImage::ImageLumaA8(ImageBuffer::from_raw(w, h, la8).unwrap()),
                DynamicImage::ImageRgb8(ImageBuffer::from_raw(w, h, rgb8).unwrap()),
                DynamicImage::ImageRgba8(ImageBuffer::from_raw(w, h, rgba8).unwrap()),
                DynamicImage::ImageRgb16(ImageBuffer::from_raw(w, h, rgb16).unwrap()),
                DynamicImage::ImageLuma16(ImageBuffer::from_raw(w, h, l16).unwrap()),
                DynamicImage::ImageRgba16(ImageBuffer::from_raw(w, h, rgba16).unwrap()),
            ];
            for im in &images {
                let a = resize(im, nw, nh);
                let b = im.resize_exact(nw, nh, image::imageops::FilterType::Lanczos3);
                assert_eq!(a.color(), b.color());
                assert_eq!(a.as_bytes(), b.as_bytes(), "{:?} {w}x{h} -> {nw}x{nh}", im.color());
            }
        }
    }
}
