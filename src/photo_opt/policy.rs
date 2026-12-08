//! Pure policy: settings + detected source features -> permissions.
//! Intent comes from the actual photo settings, never from the preset label.
use crate::Settings;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Intent {
    /// Auto, original size: format-preserving, exact optimization only.
    OptimizeExact,
    /// Auto with a longest-edge cap, or with guarded JPEG re-encoding
    /// allowed: format-preserving; JPEG may use the verified quality search
    /// (resized, or at its own size when `jpeg_reencode` is on), PNG/WebP stay
    /// lossless relative to the prepared (resized) image.
    OptimizeAdaptive,
    /// The user picked an output format: conversion is authorized.
    ExplicitTransform,
}
impl Intent {
    pub fn code(self) -> &'static str {
        match self { Intent::OptimizeExact => "optimize_exact", Intent::OptimizeAdaptive => "optimize_adaptive", Intent::ExplicitTransform => "explicit_transform" }
    }
}

pub(crate) fn intent(s: &Settings) -> Intent {
    match (s.photo_format.as_str(), s.photo_max_edge, s.jpeg_reencode) {
        ("auto", 0, false) => Intent::OptimizeExact,
        ("auto", _, _) => Intent::OptimizeAdaptive,
        _ => Intent::ExplicitTransform,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceFormat { Jpeg, Png, WebP, Tiff, Heif, Unknown }
impl SourceFormat {
    pub fn ext(self) -> &'static str {
        match self { SourceFormat::Jpeg => "jpg", SourceFormat::Png => "png", SourceFormat::WebP => "webp", SourceFormat::Tiff => "tiff", SourceFormat::Heif => "heic", SourceFormat::Unknown => "" }
    }
    pub fn name(self) -> &'static str {
        match self { SourceFormat::Jpeg => "JPEG", SourceFormat::Png => "PNG", SourceFormat::WebP => "WebP", SourceFormat::Tiff => "TIFF", SourceFormat::Heif => "HEIF", SourceFormat::Unknown => "unknown" }
    }
}

/// Detect by signature, never by file extension alone.
pub(crate) fn detect(b: &[u8]) -> SourceFormat {
    if b.starts_with(&[0xff, 0xd8, 0xff]) { return SourceFormat::Jpeg; }
    if b.starts_with(b"\x89PNG\r\n\x1a\n") { return SourceFormat::Png; }
    if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" { return SourceFormat::WebP; }
    if b.starts_with(b"II*\0") || b.starts_with(b"MM\0*") { return SourceFormat::Tiff; }
    if b.len() >= 12 && &b[4..8] == b"ftyp" {
        let brand = &b[8..12];
        if [&b"heic"[..], b"heix", b"hevc", b"hevx", b"heim", b"heis", b"mif1", b"msf1"].contains(&brand) { return SourceFormat::Heif; }
    }
    SourceFormat::Unknown
}

/// A guarded same-size JPEG re-encode replaces the exact result (or the
/// original) only when it is at least this much smaller: generation loss for
/// a marginal saving is not worth it.
pub(crate) const MIN_LOSSY_GAIN: f64 = 0.05;

/// JPEG segment kinds the existing pixel encoder path can re-emit. Others
/// would be dropped by a re-encode.
pub(crate) const TRANSFERABLE_JPEG_METADATA: &[&str] = &["JFIF", "EXIF", "XMP", "ICC", "Adobe"];

/// Profile description says sRGB (or there is no profile: untagged content is
/// interpreted as sRGB by the existing pipeline).
pub(crate) fn icc_is_srgb(icc: Option<&[u8]>) -> bool {
    match icc {
        None => true,
        Some(p) => p.windows(4).any(|w| w == b"sRGB") || p.windows(8).any(|w| w == b"s\0R\0G\0B\0"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn intent_from_photo_settings_only() {
        let d = Settings::default();
        assert_eq!(intent(&d), Intent::OptimizeExact);
        // Detail defaults: Auto, quality 94, original size, PSNR 38.
        assert_eq!((d.photo_format.as_str(), d.jpeg_quality, d.photo_max_edge, d.min_psnr), ("auto", 94, 0, 38.0));
        // Changing the slider or PSNR in Auto/original never authorizes loss.
        for q in [1u8, 94, 100] { for p in [0.0, 38.0, 60.0] {
            assert_eq!(intent(&Settings { jpeg_quality: q, min_psnr: p, ..Default::default() }), Intent::OptimizeExact);
        } }
        assert_eq!(intent(&Settings { preserve_metadata: false, allow_color_loss: true, ..Default::default() }), Intent::OptimizeExact);
        assert_eq!(intent(&Settings { photo_max_edge: 2560, ..Default::default() }), Intent::OptimizeAdaptive);
        // Guarded re-encoding is a separate, explicit permission.
        assert_eq!(intent(&Settings { jpeg_reencode: true, ..Default::default() }), Intent::OptimizeAdaptive);
        for f in ["strict", "balanced", "compact"] { for m in ["floor", "adaptive"] {
            assert_eq!(intent(&Settings { photo_fidelity: f.into(), jpeg_search: m.into(), ..Default::default() }), Intent::OptimizeExact);
        } }
        for f in ["jpg", "png", "webp"] { assert_eq!(intent(&Settings { photo_format: f.into(), ..Default::default() }), Intent::ExplicitTransform); }
    }
    #[test]
    fn detects_by_signature() {
        assert_eq!(detect(b"\xff\xd8\xff\xe0"), SourceFormat::Jpeg);
        assert_eq!(detect(b"\x89PNG\r\n\x1a\n...."), SourceFormat::Png);
        assert_eq!(detect(b"RIFF\0\0\0\0WEBPVP8 "), SourceFormat::WebP);
        assert_eq!(detect(b"MM\0*\0\0\0\x08"), SourceFormat::Tiff);
        assert_eq!(detect(b"\0\0\0\x18ftypheic\0\0\0\0"), SourceFormat::Heif);
        assert_eq!(detect(b"\0\0\0\x18ftypavif\0\0\0\0"), SourceFormat::Unknown);
        assert_eq!(detect(b"GIF89a"), SourceFormat::Unknown);
    }
}
