//! Deterministic, bounded JPEG quality search for the smallest candidate that
//! passes every fidelity guard.
//!
//! Two modes, chosen by the `jpegSearch` setting:
//! * `floor` — the selected quality is a minimum. It is tried first; only if
//!   it fails a guard does the search move up (and then bisects back down
//!   towards the lowest passing quality instead of jumping straight to 100).
//! * `adaptive` — the selected quality is only the starting estimate. The
//!   search moves down when it passes and up when it fails, bisecting towards
//!   the lowest passing quality, never below the fidelity policy's floor.
//!
//! Both modes share one planner (`next`): `floor` is simply `adaptive` with
//! the search floor equal to the selected quality. Among all passing
//! candidates the smallest file is kept. Guard pass/fail is assumed to be
//! roughly monotonic in quality for efficiency only: every accepted candidate
//! has itself passed every guard, so a non-monotonic image can cost trials but
//! never fidelity.
//!
//! Candidates come from the in-house encoder (`jpeg::encoder`), which writes
//! 4:2:0 or 4:4:4 chroma. The prepared reference is classified first
//! (`content`): photographic content gets 4:2:0 candidates only; text,
//! drawings, screenshots and other flat synthetic content try 4:2:0 at each
//! quality and fall back to 4:4:4 at the same quality when 4:2:0 fails a
//! guard. Photographs do the same only until a 4:2:0 candidate passes, then
//! continue with 4:2:0 alone. Each candidate is decoded by the independent decoder and must pass
//! every guard against the prepared reference. Only the accepted candidate then goes through the in-house
//! entropy optimizer, which changes Huffman coding alone and verifies every
//! DCT coefficient against the candidate, so the decoded pixels that passed
//! the guards are exactly the pixels written. Work depends only on settings
//! and image size, never on elapsed time.
use super::{budget, jpeg, quality};
use crate::photo::{encode_jpeg, Source};
use crate::{QualityTrial, Settings};
use image::GenericImageView;
use jpeg::encoder::Sampling;

/// Why no candidate was accepted.
pub(crate) enum SearchError {
    /// An encode/decode failure or a guard failure at every tried quality.
    Failed(String),
    /// Every tried candidate failed a guard and the last one was already at
    /// least `size_limit`: no higher quality could be useful.
    TooLarge { message: String, trials: Vec<QualityTrial> },
}
impl From<String> for SearchError { fn from(e: String) -> Self { SearchError::Failed(e) } }
impl From<&str> for SearchError { fn from(e: &str) -> Self { SearchError::Failed(e.into()) } }

pub(crate) struct SearchOutcome {
    pub bytes: Vec<u8>,
    pub quality: u8,
    pub metrics: quality::Metrics,
    pub thresholds: quality::Thresholds,
    pub trials: Vec<QualityTrial>,
    pub entropy_optimized: bool,
    pub policy_version: &'static str,
    pub mode: Mode,
    /// Chroma sampling of the accepted candidate (`None` for grey output).
    pub sampling: Option<Sampling>,
    /// Content class of a colour reference (`None` for grey output).
    pub content: Option<Content>,
}

/// What the chroma sampling choice is based on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Content {
    /// Natural images: 4:2:0; 4:4:4 only until a 4:2:0 candidate passes.
    Photo,
    /// Text, drawings, screenshots, flat synthetic colour: 4:2:0, then 4:4:4
    /// at the same quality if 4:2:0 fails a guard.
    Graphic,
}
impl Content {
    pub fn code(self) -> &'static str { match self { Content::Photo => "photo", Content::Graphic => "graphic" } }
}

/// Content is `Graphic` when at least this share (per mille) of horizontally
/// adjacent pixel pairs are identical in all three channels. Calibrated on
/// tests/bench (`gen_calibration.py` and the corpus): colour photographs,
/// camera images and photo JPEGs measure 0-275, text, drawings and
/// screenshots 550-990 as PNG and still >= 388 after a q90 JPEG.
pub(crate) const GRAPHIC_FLAT_PERMILLE: u32 = 350;

/// Share (per mille) of identical horizontally adjacent RGB pixel pairs over
/// every 4th row. Integer-only and deterministic.
pub(crate) fn flat_permille(rgb: &[u8], w: usize, h: usize) -> u32 {
    if w < 2 || rgb.len() < w * h * 3 { return 0; }
    let (mut same, mut pairs) = (0u64, 0u64);
    for y in (0..h).step_by(4) {
        let row = &rgb[y * w * 3..(y + 1) * w * 3];
        for x in 1..w { pairs += 1; if row[3 * x..3 * x + 3] == row[3 * x - 3..3 * x] { same += 1; } }
    }
    (same * 1000 / pairs.max(1)) as u32
}

pub(crate) fn content(rgb: &[u8], w: usize, h: usize) -> Content {
    if flat_permille(rgb, w, h) >= GRAPHIC_FLAT_PERMILLE { Content::Graphic } else { Content::Photo }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode { Floor, Adaptive }
impl Mode {
    pub fn parse(s: &str) -> Option<Mode> { match s { "floor" => Some(Mode::Floor), "adaptive" => Some(Mode::Adaptive), _ => None } }
    pub fn code(self) -> &'static str { match self { Mode::Floor => "floor", Mode::Adaptive => "adaptive" } }
}

/// Search bounds: never below `floor`, first trial `start`, at most `cap` trials.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Plan { pub floor: u8, pub start: u8, pub cap: usize }
impl Plan {
    pub fn new(mode: Mode, selected: u8, fidelity: quality::Fidelity, cap: usize) -> Plan {
        let selected = selected.clamp(1, 100);
        match mode {
            Mode::Floor => Plan { floor: selected, start: selected, cap },
            Mode::Adaptive => {
                let floor = fidelity.search_floor().min(selected);
                Plan { floor, start: selected, cap }
            }
        }
    }
}

/// Next quality to try after `tried` (quality, passed), or `None` when the
/// lowest passing quality is pinned down or the trial cap is reached.
/// Pure and deterministic; never proposes a quality twice or one below the floor.
pub(crate) fn next(plan: &Plan, tried: &[(u8, bool)]) -> Option<u8> {
    if tried.len() >= plan.cap { return None; }
    if tried.is_empty() { return Some(plan.start.clamp(plan.floor.max(1), 100)); }
    let pass = tried.iter().filter(|t| t.1).map(|t| t.0).min();
    let fail = tried.iter().filter(|t| !t.1 && pass.is_none_or(|p| t.0 < p)).map(|t| t.0).max();
    match pass {
        Some(p) => {
            // Bisect between the highest failure below p (or the floor) and p.
            let below = fail.map_or(i32::from(plan.floor) - 1, i32::from);
            if i32::from(p) - below <= 1 { None } else { Some(((below + i32::from(p)) / 2) as u8) }
        }
        None => {
            // Only failures so far: move up, halving the distance to 100; the
            // last remaining trial always goes to 100.
            let f = fail.expect("non-empty, none passed");
            if f >= 100 { return None; }
            let gap = 100 - u16::from(f);
            let step = if plan.cap - tried.len() == 1 { gap } else { gap.div_ceil(2).max(3) };
            Some((u16::from(f) + step).min(100) as u8)
        }
    }
}

struct Accepted { bytes: Vec<u8>, quality: u8, metrics: quality::Metrics, sampling: Option<Sampling> }

/// `size_limit`: when a candidate that fails a guard is already at least this
/// large, no higher quality can be useful (file size grows with quality), so
/// the search ends there; passing candidates are still bisected downward.
pub(crate) fn adaptive_jpeg(src: &Source, s: &Settings, size_limit: Option<u64>, progress: &mut dyn FnMut(&str)) -> Result<SearchOutcome, SearchError> {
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
        return Err(SearchError::Failed(format!("Adaptive JPEG working memory estimate {} MiB exceeds the {} MiB limit. Reduce output resolution.", estimate >> 20, budget::ADAPTIVE_LIMIT >> 20)));
    }
    let fidelity = quality::Fidelity::parse(&s.photo_fidelity).ok_or("Invalid fidelity policy.")?;
    let mode = Mode::parse(&s.jpeg_search).ok_or("Invalid JPEG search mode.")?;
    let thresholds = fidelity.thresholds(s.min_psnr);
    let plan = Plan::new(mode, s.jpeg_quality, fidelity, budget::adaptive_trials(w, h));
    let mut trials: Vec<QualityTrial> = Vec::new();
    let mut tried: Vec<(u8, bool)> = Vec::new();
    let mut best: Option<Accepted> = None;
    let mut last_failure = String::new();
    let mut too_large = false;
    let class = color.then(|| content(&reference, w as usize, h as usize));
    // Highest quality whose 4:2:0 candidate failed: below it 4:2:0 is assumed
    // to fail too (guards are roughly monotonic in quality), which can cost
    // size, never fidelity. Photographs try 4:4:4 only until a 4:2:0
    // candidate passes (`pass420`): on pristine images with saturated colour
    // edges, subsampling alone can exceed the error guards at any quality.
    let mut fail420: Option<u8> = None;
    let mut pass420 = false;
    let a = quality::Image { width: w as usize, height: h as usize, channels, data: &reference };
    'search: while let Some(q) = next(&plan, &tried) {
        let below_fail420 = fail420.is_some_and(|f| q <= f);
        let samplings: &[Option<Sampling>] = match class {
            None => &[None],
            // A 4:2:0 candidate has passed: photographs stay on 4:2:0.
            Some(Content::Photo) if pass420 => &[Some(Sampling::S420)],
            // 4:2:0 already failed at this quality or above: assumed to fail here too.
            Some(_) if below_fail420 => &[Some(Sampling::S444)],
            // 4:2:0 first; 4:4:4 at the same quality only if it fails a guard.
            Some(_) => &[Some(Sampling::S420), Some(Sampling::S444)],
        };
        let mut passed = false;
        let mut smallest_failure = u64::MAX;
        for &sampling in samplings {
            let tag = sampling.map_or(String::new(), |x| format!(" {}", x.code()));
            progress(&format!("Encoding JPG · quality {q}{tag}"));
            let bytes = encode_jpeg(&reference, w, h, channels, q, sampling.unwrap_or(Sampling::S444), src, s)?;
            progress(&format!("Decoding JPEG candidate · quality {q}{tag}"));
            let decoded = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
            if decoded.dimensions() != (w, h) { return Err("Decoded JPEG candidate has unexpected dimensions.".into()); }
            // Moves the buffer when the decoder already produced this layout.
            let cand = if color { decoded.into_rgb8().into_raw() } else { decoded.into_luma8().into_raw() };
            progress(&format!("Comparing pixels · quality {q}{tag}"));
            let b = quality::Image { width: w as usize, height: h as usize, channels, data: &cand };
            let metrics = quality::evaluate(&a, &b)?;
            let verdict = quality::check(&metrics, &thresholds);
            trials.push(QualityTrial { quality: q, bytes: bytes.len() as u64, passed: verdict.is_ok(), detail: verdict.clone().err().unwrap_or_else(|| "all guards passed".into()), sampling: Some(sampling.map_or("grayscale", Sampling::code).into()) });
            match verdict {
                Ok(()) => {
                    passed = true;
                    pass420 |= sampling == Some(Sampling::S420);
                    // Smallest passing file wins; on equal size the higher quality.
                    let better = match &best { None => true, Some(b) => bytes.len() < b.bytes.len() || (bytes.len() == b.bytes.len() && q > b.quality) };
                    if better { best = Some(Accepted { bytes, quality: q, metrics, sampling }); }
                    // A 4:4:4 candidate at the same quality is larger: not tried.
                    break;
                }
                Err(e) => {
                    last_failure = format!("{e} at JPEG quality {q}{tag}");
                    if sampling == Some(Sampling::S420) { fail420 = fail420.max(Some(q)); }
                    smallest_failure = smallest_failure.min(bytes.len() as u64);
                    // A 4:4:4 candidate at this quality is larger still.
                    if size_limit.is_some_and(|l| bytes.len() as u64 >= l) { break; }
                }
            }
        }
        tried.push((q, passed));
        if !passed && best.is_none() && size_limit.is_some_and(|l| smallest_failure >= l) {
            last_failure.push_str(&format!("; that candidate ({smallest_failure} bytes) is already too large to be useful, so higher qualities were not tried"));
            too_large = true;
            break 'search;
        }
    }
    match best {
        Some(a) => {
            progress(&format!("Optimizing Huffman coding · quality {}", a.quality));
            let (bytes, entropy_optimized) = match jpeg::optimize(&a.bytes) { Ok(o) if o.bytes.len() < a.bytes.len() => (o.bytes, true), _ => (a.bytes, false) };
            Ok(SearchOutcome { bytes, quality: a.quality, metrics: a.metrics, thresholds, trials, entropy_optimized, policy_version: fidelity.policy_version(), mode, sampling: a.sampling, content: class })
        }
        None if too_large => Err(SearchError::TooLarge { message: format!("Quality guard: {last_failure}."), trials }),
        None => Err(SearchError::Failed(format!("Quality guard: {last_failure}; no tried JPEG quality passed every fidelity check. Original retained."))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quality::Fidelity;
    /// Model oracle: quality q passes iff q >= t.
    fn run(plan: &Plan, t: u8) -> Vec<(u8, bool)> {
        let mut tried = Vec::new();
        while let Some(q) = next(plan, &tried) {
            assert!(!tried.iter().any(|x: &(u8, bool)| x.0 == q), "{q} proposed twice: {tried:?}");
            tried.push((q, q >= t));
        }
        tried
    }
    #[test]
    fn floor_mode_never_goes_below_selected_quality() {
        for q in 1..=100u8 {
            for t in 1..=101u8 {
                let plan = Plan::new(Mode::Floor, q, Fidelity::Balanced, 6);
                let tried = run(&plan, t);
                assert_eq!(tried[0].0, q, "selected quality first");
                assert!(tried.iter().all(|x| x.0 >= q && x.0 <= 100));
                assert!(tried.len() <= 6);
                if t <= q { assert_eq!(tried.len(), 1, "a passing selected quality is used as is"); }
                // Whenever anything at or above the floor passes, a pass is found.
                if t <= 100 { assert!(tried.iter().any(|x| x.1), "q={q} t={t} {tried:?}"); }
            }
        }
        // q=100 tries only 100.
        assert_eq!(run(&Plan::new(Mode::Floor, 100, Fidelity::Strict, 6), 101), vec![(100, false)]);
        // A failure at 84 no longer jumps 91 -> 100: it bisects to the lowest passing value.
        let tried = run(&Plan::new(Mode::Floor, 84, Fidelity::Compact, 6), 93);
        assert_eq!(tried.iter().filter(|x| x.1).map(|x| x.0).min(), Some(93), "{tried:?}");
    }
    #[test]
    fn adaptive_mode_searches_both_directions_within_bounds() {
        for f in [Fidelity::Strict, Fidelity::Balanced, Fidelity::Compact] {
            for start in [50u8, 75, 85, 90, 100] {
                for t in 1..=101u8 {
                    let plan = Plan::new(Mode::Adaptive, start, f, 6);
                    let tried = run(&plan, t);
                    let floor = f.search_floor().min(start);
                    assert!(tried.iter().all(|x| x.0 >= floor && x.0 <= 100), "{tried:?}");
                    assert!(tried.len() <= 6);
                    let best = tried.iter().filter(|x| x.1).map(|x| x.0).min();
                    if t <= 100 { assert!(best.is_some(), "start={start} t={t} {tried:?}"); }
                    // A passing start is never beaten by a worse result.
                    if t <= start { assert!(best.unwrap() <= start, "start={start} t={t} {tried:?}"); }
                    // Within the cap, the exact lowest passing quality is found from a passing start.
                    if t <= start && t >= floor && start - floor <= 31 { assert_eq!(best, Some(t), "start={start} t={t} {tried:?}"); }
                }
            }
        }
    }
    #[test]
    fn plans_are_deterministic() {
        let plan = Plan::new(Mode::Adaptive, 85, Fidelity::Balanced, 6);
        assert_eq!(run(&plan, 80), run(&plan, 80));
        assert_eq!(run(&plan, 80), vec![(85, true), (72, false), (78, false), (81, true), (79, false), (80, true)]);
    }
}
