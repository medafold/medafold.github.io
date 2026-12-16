//! Deterministic, bounded JPEG quality search for the smallest deliverable
//! file that passes every fidelity guard.
//!
//! Two modes, chosen by the `jpegSearch` setting:
//! * `floor` — the selected quality is a minimum. It is tried first; only if
//!   it fails a guard does the search move up (and then bisects back down
//!   towards the lowest passing quality instead of jumping straight to 100).
//! * `adaptive` — the selected quality is only the starting estimate. The
//!   search moves down when it passes and up when it fails, bisecting towards
//!   the lowest passing quality, never below the fidelity policy's floor (a
//!   starting estimate below the floor starts at the floor).
//!
//! Both modes share one planner (`next`): `floor` is simply `adaptive` with
//! the search floor equal to the selected quality. Guard pass/fail is assumed
//! to be roughly monotonic in quality for efficiency only: every accepted
//! candidate has itself passed every guard, so a non-monotonic image can cost
//! trials but never fidelity. The only stopping rules are the planner's and
//! the trial cap; file size never ends the search, because the size that
//! matters is the size after Huffman optimization, which the encoder output
//! does not bound.
//!
//! Candidates come from the in-house baseline encoder (`jpeg::encoder`),
//! which writes 4:2:0 or 4:4:4 chroma. Colour images try 4:2:0 first at each
//! quality, and 4:4:4 at the same quality only when 4:2:0 fails a guard; at
//! or below the highest quality where 4:2:0 failed, only 4:4:4 is tried (the
//! same monotonicity assumption as the planner's, so it can cost size, never
//! fidelity). Grey images are written as one-component JPEG. Each candidate
//! is decoded by the independent decoder and must pass every guard against
//! the prepared reference. Every passing candidate then goes through the in-house entropy
//! optimizer, which changes Huffman coding alone and verifies every DCT
//! coefficient against the candidate, so the decoded pixels that passed the
//! guards are exactly the pixels written; candidates are ranked by that final
//! size. Work depends only on settings and image size, never on elapsed time.
use super::{budget, jpeg, quality};
use crate::photo::{encode_jpeg, Source};
use crate::{QualityTrial, SearchReport, Settings};
use image::GenericImageView;
use jpeg::encoder::Sampling;

/// No candidate was accepted. `report` holds every trial when the search ran.
pub(crate) struct SearchError { pub message: String, pub report: Option<Box<SearchReport>> }
impl From<String> for SearchError { fn from(message: String) -> Self { SearchError { message, report: None } } }
impl From<&str> for SearchError { fn from(e: &str) -> Self { SearchError { message: e.into(), report: None } } }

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
    pub report: SearchReport,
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
            // The policy floor is enforced: a lower starting estimate starts
            // at the floor instead of lowering it.
            Mode::Adaptive => {
                let floor = fidelity.search_floor();
                Plan { floor, start: selected.max(floor), cap }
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

/// One evaluated candidate: whether it passed and, if so, its final size.
pub(crate) struct Evaluated<T> { pub passed: bool, pub final_bytes: u64, pub value: T }

/// Runs the planner over `eval` and keeps the passing candidate with the
/// smallest final size (on equal size the higher quality). File size never
/// stops the search; only the planner and its trial cap do.
/// Every (quality, passed) tried, and the best passing candidate with its quality.
pub(crate) type Driven<T> = (Vec<(u8, bool)>, Option<(u8, Evaluated<T>)>);
pub(crate) fn drive<T, E>(plan: &Plan, mut eval: impl FnMut(u8) -> Result<Evaluated<T>, E>) -> Result<Driven<T>, E> {
    let mut tried = Vec::new();
    let mut best: Option<(u8, Evaluated<T>)> = None;
    while let Some(q) = next(plan, &tried) {
        let e = eval(q)?;
        tried.push((q, e.passed));
        if !e.passed { continue; }
        let better = match &best { None => true, Some((bq, b)) => e.final_bytes < b.final_bytes || (e.final_bytes == b.final_bytes && q > *bq) };
        if better { best = Some((q, e)); }
    }
    Ok((tried, best))
}

struct Candidate { bytes: Vec<u8>, metrics: quality::Metrics, entropy_optimized: bool, sampling: Option<Sampling> }

pub(crate) fn adaptive_jpeg(src: &Source, s: &Settings, progress: &mut dyn FnMut(&str)) -> Result<SearchOutcome, SearchError> {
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
        return Err(format!("Adaptive JPEG working memory estimate {} MiB exceeds the {} MiB limit. Reduce output resolution.", estimate >> 20, budget::ADAPTIVE_LIMIT >> 20).into());
    }
    let fidelity = quality::Fidelity::parse(&s.photo_fidelity).ok_or("Invalid fidelity policy.")?;
    let mode = Mode::parse(&s.jpeg_search).ok_or("Invalid JPEG search mode.")?;
    let thresholds = fidelity.thresholds(s.min_psnr);
    let plan = Plan::new(mode, s.jpeg_quality, fidelity, budget::adaptive_trials(w, h));
    let mut trials: Vec<QualityTrial> = Vec::new();
    let mut last_failure = String::new();
    let a = quality::Image { width: w as usize, height: h as usize, channels, data: &reference };
    // Highest quality whose 4:2:0 candidate failed a guard.
    let mut fail420: Option<u8> = None;
    // Reference-only metric work is done once and reused by every trial.
    // Its memory is part of `budget::adaptive_estimate`; when that would not
    // fit, trials are evaluated without it (identical metrics).
    let mut metric_cache = quality::Cache::when(budget::metric_cache_fits(w, h, channels as u64));
    let result = drive(&plan, |q| -> Result<Evaluated<Candidate>, String> {
        let samplings: &[Option<Sampling>] = if !color { &[None] }
            else if fail420.is_some_and(|f| q <= f) { &[Some(Sampling::S444)] }
            else { &[Some(Sampling::S420), Some(Sampling::S444)] };
        let mut last = None;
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
            let metrics = quality::evaluate_cached(&a, &b, &mut metric_cache)?;
            drop(cand);
            let verdict = quality::check(&metrics, &thresholds);
            let encoder_bytes = bytes.len() as u64;
            let (bytes, entropy_optimized) = if verdict.is_ok() {
                // The size that is delivered decides: optimize every passing candidate.
                progress(&format!("Optimizing Huffman coding · quality {q}{tag}"));
                // Up to 24 MP the coefficient transcoder also tries progressive
                // layouts (its coefficient copies fit the search's memory budget).
                let smaller = if u64::from(w) * u64::from(h) <= 24_000_000 { jpeg::smallest_exact(&bytes).map(|e| e.bytes) } else { jpeg::optimize(&bytes).map(|o| o.bytes) };
                match smaller { Ok(o) if o.len() < bytes.len() => (o, true), _ => (bytes, false) }
            } else { (bytes, false) };
            let final_bytes = bytes.len() as u64;
            trials.push(QualityTrial { quality: q, bytes: final_bytes, encoder_bytes, passed: verdict.is_ok(), psnr: metrics.psnr, ssim: metrics.ssim_mean,
                detail: verdict.clone().err().unwrap_or_else(|| "all guards passed".into()), sampling: Some(sampling.map_or("grayscale", Sampling::code).into()) });
            let passed = verdict.is_ok();
            if let Err(e) = &verdict {
                last_failure = format!("{e} at JPEG quality {q}{tag}");
                if sampling == Some(Sampling::S420) { fail420 = fail420.max(Some(q)); }
            }
            last = Some(Evaluated { passed, final_bytes, value: Candidate { bytes, metrics, entropy_optimized, sampling } });
            // A pass ends this quality: 4:4:4 at the same quality is larger.
            if passed { break; }
        }
        Ok(last.expect("at least one sampling per quality"))
    })?;
    let (_, best) = result;
    let mut report = SearchReport {
        policy_version: fidelity.policy_version().into(), jpeg_search: mode.code().into(),
        selected_quality: s.jpeg_quality, start_quality: plan.start, quality_floor: plan.floor,
        requested_min_psnr: s.min_psnr, thresholds, trials: trials.clone(),
        best_quality: None, best_bytes: None, best_metrics: None, best_sampling: None, outcome: "no_candidate_passed".into(),
        baseline_bytes: None, baseline: None, required_saving_pct: None,
    };
    match best {
        Some((q, e)) => {
            report.best_quality = Some(q);
            report.best_bytes = Some(e.final_bytes);
            report.best_metrics = Some(e.value.metrics.clone());
            report.outcome = "accepted".into();
            report.best_sampling = e.value.sampling.map(|x| x.code().into());
            Ok(SearchOutcome { bytes: e.value.bytes, quality: q, metrics: e.value.metrics, thresholds, trials, entropy_optimized: e.value.entropy_optimized, policy_version: fidelity.policy_version(), mode, sampling: e.value.sampling, report })
        }
        None => Err(SearchError { message: format!("Quality guard: {last_failure}; no tried JPEG quality passed every fidelity check. Original retained."), report: Some(Box::new(report)) }),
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
                    let floor = f.search_floor();
                    assert_eq!(tried[0].0, start.max(floor), "the start is raised to the floor, never the floor lowered");
                    assert!(tried.iter().all(|x| x.0 >= floor && x.0 <= 100), "{tried:?}");
                    assert!(tried.len() <= 6);
                    let best = tried.iter().filter(|x| x.1).map(|x| x.0).min();
                    if t <= 100 { assert!(best.is_some(), "start={start} t={t} {tried:?}"); }
                    let s0 = start.max(floor);
                    // A passing start is never beaten by a worse result.
                    if t <= s0 { assert!(best.unwrap() <= s0, "start={start} t={t} {tried:?}"); }
                    // Within the cap, the lowest passing quality at or above the floor is found from a passing start.
                    if t <= s0 && s0 - floor <= 31 { assert_eq!(best, Some(t.max(floor)), "start={start} t={t} {tried:?}"); }
                }
            }
        }
    }
    /// The review's counterexample: q85 fails and its encoder output is
    /// already above the 10,000-byte limit; q93 passes and is only 9,083
    /// bytes after Huffman optimization. The search must reach q93.
    #[test]
    fn a_large_failing_candidate_does_not_end_the_search() {
        let plan = Plan::new(Mode::Floor, 85, Fidelity::Balanced, 6);
        let sizes = |q: u8| -> (bool, u64) { match q { 85..=92 => (false, 10_561), 93 => (true, 9_083), _ => (true, 9_083 + u64::from(q - 93) * 400) } };
        let (tried, best) = drive(&plan, |q| -> Result<Evaluated<u8>, ()> { let (passed, n) = sizes(q); Ok(Evaluated { passed, final_bytes: n, value: q }) }).unwrap();
        assert!(tried.iter().any(|t| t.0 > 85), "{tried:?}");
        let (q, e) = best.unwrap();
        assert_eq!((q, e.final_bytes), (93, 9_083));
        assert!(e.final_bytes < 10_000, "useful against the limit only after optimization");
    }
    /// Passing candidates are ranked by final (optimized) size, not by
    /// quality or encoder output: here the higher quality optimizes smaller.
    #[test]
    fn passing_candidates_are_ranked_by_final_size() {
        let plan = Plan::new(Mode::Adaptive, 85, Fidelity::Balanced, 6);
        let finals = |q: u8| if q == 85 { 8_500 } else { 9_000 - u64::from(85u8.saturating_sub(q)) };
        let (tried, best) = drive(&plan, |q| -> Result<Evaluated<u8>, ()> { Ok(Evaluated { passed: q >= 80, final_bytes: finals(q), value: q }) }).unwrap();
        assert!(tried.iter().any(|t| t.0 == 80 && t.1), "{tried:?}");
        assert_eq!(best.unwrap().0, 85, "the smallest final file wins even though lower qualities passed");
        // Equal final size: the higher quality is kept.
        let (_, best) = drive(&plan, |q| -> Result<Evaluated<u8>, ()> { Ok(Evaluated { passed: q >= 80, final_bytes: 7_000, value: q }) }).unwrap();
        assert_eq!(best.unwrap().0, 85);
    }
    #[test]
    fn plans_are_deterministic() {
        let plan = Plan::new(Mode::Adaptive, 85, Fidelity::Balanced, 6);
        assert_eq!(run(&plan, 80), run(&plan, 80));
        assert_eq!(run(&plan, 80), vec![(85, true), (72, false), (78, false), (81, true), (79, false), (80, true)]);
    }
}
