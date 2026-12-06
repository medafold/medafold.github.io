//! Deterministic, bounded adaptive JPEG quality search.
//!
//! The existing pure-Rust pixel encoder (`image::codecs::jpeg::JpegEncoder`)
//! is used as a compatibility primitive. Each candidate then goes through the
//! in-house entropy optimizer, is decoded by the independent decoder from its
//! final bytes (metadata included) and must pass every guard against the
//! prepared full-resolution reference. Work depends only on settings and
//! image size, never on elapsed time.
use super::{budget, jpeg, quality};
use crate::photo::{encode, Source};
use crate::{QualityTrial, Settings};
use image::codecs::png::CompressionType;
use image::GenericImageView;

pub(crate) struct SearchOutcome {
    pub bytes: Vec<u8>,
    pub quality: u8,
    pub metrics: quality::Metrics,
    pub thresholds: quality::Thresholds,
    pub trials: Vec<QualityTrial>,
    pub entropy_optimized: bool,
}

/// Search values for nominal quality `q`: lower values (descending, explored
/// only once `q` passes) and higher values (ascending, explored only when `q`
/// fails). Floor is max(1, q-12); q=100 searches only 100.
pub(crate) fn schedule(q: u8) -> (Vec<u8>, Vec<u8>) {
    let q = q.clamp(1, 100);
    if q == 100 { return (vec![], vec![]); }
    let floor = q.saturating_sub(12).max(1);
    let mut lower: Vec<u8> = Vec::new();
    for v in [q.saturating_sub(4), q.saturating_sub(8), floor] {
        let v = v.max(floor);
        if v < q && !lower.contains(&v) { lower.push(v); }
    }
    let mut upper: Vec<u8> = Vec::new();
    for v in [q.saturating_add(3), q.saturating_add(7), 100] {
        let v = v.min(100);
        if v > q && !upper.contains(&v) { upper.push(v); }
    }
    (lower, upper)
}

struct Accepted { bytes: Vec<u8>, quality: u8, metrics: quality::Metrics, optimized: bool }

pub(crate) fn adaptive_jpeg(src: &Source, s: &Settings, progress: &mut dyn FnMut(&str)) -> Result<SearchOutcome, String> {
    let im = &src.image;
    let (w, h) = im.dimensions();
    let color = im.color().has_color();
    let reference: std::borrow::Cow<[u8]> = if color {
        match im.as_rgb8() { Some(p) => std::borrow::Cow::Borrowed(p.as_raw().as_slice()), None => std::borrow::Cow::Owned(im.to_rgb8().into_raw()) }
    } else {
        match im.as_luma8() { Some(p) => std::borrow::Cow::Borrowed(p.as_raw().as_slice()), None => std::borrow::Cow::Owned(im.to_luma8().into_raw()) }
    };
    let channels = if color { 3 } else { 1 };
    let estimate = budget::adaptive_estimate(w, h, channels as u64);
    if estimate > budget::ADAPTIVE_LIMIT {
        return Err(format!("Adaptive JPEG working memory estimate {} MiB exceeds the {} MiB limit. Reduce output resolution.", estimate >> 20, budget::ADAPTIVE_LIMIT >> 20));
    }
    let thresholds = quality::Thresholds { min_psnr: s.min_psnr, ..quality::DEFAULT };
    let cap = budget::adaptive_trials(w, h);
    let mut trials: Vec<QualityTrial> = Vec::new();
    let mut best: Option<Accepted> = None;
    let mut last_failure = String::new();
    let mut run = |q: u8, trials: &mut Vec<QualityTrial>, best: &mut Option<Accepted>, last_failure: &mut String| -> Result<bool, String> {
        progress(&format!("Encoding JPG · quality {q}"));
        let raw = encode(im, "jpg", q, src, s, CompressionType::Default)?;
        let (bytes, optimized) = match jpeg::optimize(&raw) { Ok(o) => (o.bytes, true), Err(_) => (raw, false) };
        progress(&format!("Decoding JPEG candidate · quality {q}"));
        let decoded = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
        if decoded.dimensions() != (w, h) { return Err("Decoded JPEG candidate has unexpected dimensions.".into()); }
        let cand = if color { decoded.to_rgb8().into_raw() } else { decoded.to_luma8().into_raw() };
        drop(decoded);
        progress(&format!("Comparing pixels · quality {q}"));
        let a = quality::Image { width: w as usize, height: h as usize, channels, data: &reference };
        let b = quality::Image { width: w as usize, height: h as usize, channels, data: &cand };
        let metrics = quality::evaluate(&a, &b)?;
        let verdict = quality::check(&metrics, &thresholds);
        let passed = verdict.is_ok();
        trials.push(QualityTrial { quality: q, bytes: bytes.len() as u64, passed, detail: verdict.clone().err().unwrap_or_else(|| "all guards passed".into()) });
        if let Err(e) = verdict { *last_failure = format!("{e} at JPEG quality {q}"); return Ok(false); }
        let better = match best { None => true, Some(b) => bytes.len() < b.bytes.len() || (bytes.len() == b.bytes.len() && q > b.quality) };
        if better { *best = Some(Accepted { bytes, quality: q, metrics, optimized }); }
        Ok(true)
    };
    let q = s.jpeg_quality.clamp(1, 100);
    let (lower, upper) = schedule(q);
    let first = run(q, &mut trials, &mut best, &mut last_failure)?;
    if first {
        for v in lower { if trials.len() >= cap { break; } run(v, &mut trials, &mut best, &mut last_failure)?; }
    } else {
        for v in upper {
            if trials.len() >= cap { break; }
            if run(v, &mut trials, &mut best, &mut last_failure)? { break; }
        }
    }
    match best {
        Some(a) => Ok(SearchOutcome { bytes: a.bytes, quality: a.quality, metrics: a.metrics, thresholds, trials, entropy_optimized: a.optimized }),
        None => Err(format!("Quality guard: {last_failure}; no tried JPEG quality passed every fidelity check. Original retained.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schedule_is_bounded_and_deterministic() {
        assert_eq!(schedule(94), (vec![90, 86, 82], vec![97, 100]));
        assert_eq!(schedule(100), (vec![], vec![]));
        assert_eq!(schedule(1), (vec![], vec![4, 8, 100]));
        assert_eq!(schedule(5), (vec![1], vec![8, 12, 100]));
        assert_eq!(schedule(98), (vec![94, 90, 86], vec![100]));
        for q in 1..=100u8 {
            let (l, u) = schedule(q);
            assert!(l.iter().all(|&v| v < q && v >= q.saturating_sub(12).max(1)));
            assert!(u.iter().all(|&v| v > q && v <= 100));
            assert!(1 + l.len() + u.len() <= 7);
        }
    }
}
