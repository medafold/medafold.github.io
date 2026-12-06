//! Checked, deterministic resource limits. Work limits depend only on the
//! input (sizes, dimensions), never on elapsed time.
use crate::photo_opt::OptError;

/// Public product limits (unchanged): 48 MP and 12000 px per edge.
pub(crate) const MAX_PIXELS: u64 = 48_000_000;
pub(crate) const MAX_EDGE: u32 = 12_000;
/// Exact PNG path: filtered scanline bytes held in memory. Peak working set is
/// about 3x this value (raw rows, one candidate stream, verification copy),
/// which keeps the exact path near the 256 MiB per-file target.
pub(crate) const PNG_RAW_LIMIT: usize = 80 << 20;
/// Adaptive JPEG: prepared reference + one decoded candidate + encodings.
pub(crate) const ADAPTIVE_LIMIT: u64 = 448 << 20;

pub(crate) fn check_dimensions(w: u32, h: u32) -> Result<(), OptError> {
    if w == 0 || h == 0 { return Err(OptError::Corrupt("zero image dimension".into())); }
    if w > MAX_EDGE || h > MAX_EDGE { return Err(OptError::Limit(format!("Image edge exceeds the {MAX_EDGE} px safety limit."))); }
    if u64::from(w) * u64::from(h) > MAX_PIXELS { return Err(OptError::Limit("Image exceeds 48 megapixels.".into())); }
    Ok(())
}

pub(crate) fn check_png_raw(filtered_len: usize) -> Result<(), OptError> {
    if filtered_len > PNG_RAW_LIMIT {
        return Err(OptError::Budget(format!(
            "uncompressed PNG data is {} MiB, above the {} MiB exact-optimizer working limit",
            filtered_len >> 20, PNG_RAW_LIMIT >> 20)));
    }
    Ok(())
}

/// Estimate of the adaptive JPEG working set: prepared RGB reference, one
/// decoded candidate, and two encoded candidates bounded by raw size.
pub(crate) fn adaptive_estimate(w: u32, h: u32, channels: u64) -> u64 {
    let px = u64::from(w) * u64::from(h);
    px * channels * 2 + px * channels
}

/// Auto's same-size JPEG re-encode is optional, so it is skipped (the exact
/// result is kept) when its measured working set would be large: in WASM the
/// source, a decoded candidate and the decoder's component planes peak at
/// about 4 bytes per sample (286 MiB at 24 MP, 566 MiB at 48 MP RGB).
pub(crate) const REENCODE_LIMIT: u64 = 320 << 20;

pub(crate) fn reencode_estimate(w: u32, h: u32, channels: u64) -> u64 {
    u64::from(w) * u64::from(h) * channels * 4
}

/// Deterministic trial cap for the JPEG quality search: enough to bisect a
/// 30-step quality range from a passing start (6), fewer above 24 MP.
pub(crate) fn adaptive_trials(w: u32, h: u32) -> usize {
    let px = u64::from(w) * u64::from(h);
    if px > 24_000_000 { 4 } else { 6 }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limits() {
        assert!(check_dimensions(12000, 4000).is_ok());
        assert!(matches!(check_dimensions(12001, 1), Err(OptError::Limit(_))));
        assert!(matches!(check_dimensions(8000, 7000), Err(OptError::Limit(_))));
        assert!(check_png_raw(PNG_RAW_LIMIT).is_ok());
        assert!(matches!(check_png_raw(PNG_RAW_LIMIT + 1), Err(OptError::Budget(_))));
        assert_eq!(adaptive_trials(100, 100), 6);
        assert_eq!(adaptive_trials(6000, 5000), 4);
        assert!(reencode_estimate(6000, 4000, 3) <= REENCODE_LIMIT);
        assert!(reencode_estimate(8000, 6000, 3) > REENCODE_LIMIT);
        assert!(reencode_estimate(8000, 6000, 1) <= REENCODE_LIMIT);
    }
}
