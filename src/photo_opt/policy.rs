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
pub(crate) enum SourceFormat { Jpeg, Png, WebP, Tiff, Heif, Gif, Bmp, Unknown }
impl SourceFormat {
    pub fn ext(self) -> &'static str {
        match self { SourceFormat::Jpeg => "jpg", SourceFormat::Png => "png", SourceFormat::WebP => "webp", SourceFormat::Tiff => "tiff", SourceFormat::Heif => "heic", SourceFormat::Gif => "gif", SourceFormat::Bmp => "bmp", SourceFormat::Unknown => "" }
    }
    pub fn name(self) -> &'static str {
        match self { SourceFormat::Jpeg => "JPEG", SourceFormat::Png => "PNG", SourceFormat::WebP => "WebP", SourceFormat::Tiff => "TIFF", SourceFormat::Heif => "HEIF", SourceFormat::Gif => "GIF", SourceFormat::Bmp => "BMP", SourceFormat::Unknown => "unknown" }
    }
}

/// HEIF still-image brands: six HEVC-specific ones, then the generic
/// image-item (`mif1`) and image-sequence (`msf1`) structure brands.
const HEIF_BRANDS: [&[u8]; 8] = [b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"mif1", b"msf1"];
/// AV1 image brands: recognized only to report them clearly (no AV1 decoder).
const AVIF_BRANDS: [&[u8]; 2] = [b"avif", b"avis"];
/// ISO-BMFF brands of camera RAW stills that are not movies.
const RAW_BRANDS: [&[u8]; 1] = [b"crx "];

/// Major and compatible brands of a leading `ftyp` box.
pub(crate) fn ftyp_brands(b: &[u8]) -> Option<(&[u8], Vec<&[u8]>)> {
    if b.len() < 16 || &b[4..8] != b"ftyp" { return None; }
    let size = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
    let end = size.clamp(16, 1024).min(b.len());
    Some((&b[8..12], b[16..end].chunks_exact(4).collect()))
}

/// Detect by signature, never by file extension alone.
pub(crate) fn detect(b: &[u8]) -> SourceFormat {
    if b.starts_with(&[0xff, 0xd8, 0xff]) { return SourceFormat::Jpeg; }
    if b.starts_with(b"\x89PNG\r\n\x1a\n") { return SourceFormat::Png; }
    if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" { return SourceFormat::WebP; }
    if b.starts_with(b"II*\0") || b.starts_with(b"MM\0*") { return SourceFormat::Tiff; }
    if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") { return SourceFormat::Gif; }
    // "BM" alone is too weak: also require a known DIB header size.
    if b.len() >= 18 && b.starts_with(b"BM") && matches!(u32::from_le_bytes([b[14], b[15], b[16], b[17]]), 12 | 16 | 40 | 52 | 56 | 64 | 108 | 124) { return SourceFormat::Bmp; }
    if let Some((major, compatible)) = ftyp_brands(b) {
        // HEVC-coded HEIF is named by its own brand, or only by the generic
        // `mif1`/`msf1` structure brands (major or compatible). AV1 (AVIF)
        // and movie major brands are not HEIF stills.
        let all = || std::iter::once(major).chain(compatible.iter().copied());
        let hevc = all().any(|x| HEIF_BRANDS[..6].contains(&x));
        let generic = all().any(|x| HEIF_BRANDS[6..].contains(&x));
        let av1 = all().any(|x| AVIF_BRANDS.contains(&x));
        if !is_movie_brand(major) && (hevc || (generic && !av1)) { return SourceFormat::Heif; }
    }
    SourceFormat::Unknown
}

fn is_movie_brand(brand: &[u8]) -> bool {
    brand == b"qt  " || brand.starts_with(b"mp4") || brand.starts_with(b"iso") || brand.starts_with(b"avc") || brand.starts_with(b"M4V") || brand.starts_with(b"3g") || brand.starts_with(b"MSNV") || brand.starts_with(b"dash")
}

/// Container of a movie, judged from its content: `mov` (QuickTime) or
/// `mp4` (ISO base media), `None` when the bytes are not a movie the video
/// engine could parse. QuickTime files without `ftyp` start with a top-level
/// movie, media or padding box.
#[cfg(test)]
pub(crate) fn detect_movie(b: &[u8]) -> Option<&'static str> { detect_movie_in(b, b.len()) }
/// [`detect_movie`] on the first bytes `b` of a file `total` bytes long.
pub(crate) fn detect_movie_in(b: &[u8], total: usize) -> Option<&'static str> {
    if let Some((major, compatible)) = ftyp_brands(b) {
        let still = |x: &&[u8]| HEIF_BRANDS.contains(x) || AVIF_BRANDS.contains(x) || RAW_BRANDS.contains(x);
        if still(&major) || (!is_movie_brand(major) && compatible.iter().any(still)) { return None; }
        return Some(if major == b"qt  " { "mov" } else { "mp4" });
    }
    let size = u32::from_be_bytes(b.get(..4)?.try_into().ok()?);
    let tag = b.get(4..8)?;
    let plausible = size == 1 || (size >= 8 && size as usize <= total) || (tag == b"mdat" && size >= 8);
    (plausible && [&b"moov"[..], b"mdat", b"wide", b"free", b"skip", b"pnot"].contains(&tag)).then_some("mov")
}

/// A recognizable image or movie that this release cannot decode, named so
/// that the error says what the file is instead of "unsupported".
pub(crate) fn describe_unsupported(b: &[u8]) -> Option<&'static str> {
    if let Some((major, compatible)) = ftyp_brands(b) {
        if AVIF_BRANDS.contains(&major) || compatible.iter().any(|c| AVIF_BRANDS.contains(c)) { return Some("AVIF (AV1 image)"); }
        if RAW_BRANDS.contains(&major) { return Some("Canon CR3 camera RAW"); }
    }
    if b.starts_with(&[0xff, 0x0a]) || b.starts_with(b"\0\0\0\x0cJXL \r\n\x87\n") { return Some("JPEG XL"); }
    if b.starts_with(b"8BPS") { return Some("Photoshop PSD"); }
    if b.starts_with(&[0, 0, 1, 0]) && b.len() > 6 { return Some("Windows icon (ICO)"); }
    if b.starts_with(b"\x1aE\xdf\xa3") { return Some("Matroska/WebM video"); }
    if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"AVI " { return Some("AVI video"); }
    if b.starts_with(b"%PDF") { return Some("PDF document"); }
    if b.starts_with(b"<svg") || b.starts_with(b"<?xml") { return Some("SVG/XML vector image"); }
    None
}

/// Animated PNG: an `acTL` chunk before the first `IDAT` (APNG). Walks the
/// chunk structure; a byte pattern inside compressed data is not a chunk.
pub(crate) fn png_animated(b: &[u8]) -> bool {
    if !b.starts_with(b"\x89PNG\r\n\x1a\n") { return false; }
    let mut p = 8usize;
    while let Some(h) = b.get(p..p + 8) {
        let n = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as usize;
        match &h[4..8] { b"acTL" => return true, b"IDAT" | b"IEND" => return false, _ => {} }
        match p.checked_add(12).and_then(|x| x.checked_add(n)) { Some(next) => p = next, None => return false }
    }
    false
}

/// Animated WebP: a `VP8X` header with the animation flag, or an `ANIM`/`ANMF`
/// chunk at the RIFF chunk level.
pub(crate) fn webp_animated(b: &[u8]) -> bool {
    if b.len() < 12 || &b[..4] != b"RIFF" || &b[8..12] != b"WEBP" { return false; }
    let mut p = 12usize;
    while let Some(h) = b.get(p..p + 8) {
        let n = u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as usize;
        match &h[..4] {
            b"VP8X" if b.get(p + 8).is_some_and(|f| f & 0x02 != 0) => return true,
            b"ANIM" | b"ANMF" => return true,
            _ => {}
        }
        match p.checked_add(8).and_then(|x| x.checked_add(n + (n & 1))) { Some(next) => p = next, None => return false }
    }
    false
}

/// Number of frames in a GIF (image descriptors), counted by walking the
/// block structure; stops early once a second frame is seen.
pub(crate) fn gif_animated(b: &[u8]) -> bool {
    if b.len() < 13 || !(b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a")) { return false; }
    let mut p = 13 + if b[10] & 0x80 != 0 { 3 << ((b[10] & 7) + 1) } else { 0 };
    let skip_blocks = |mut p: usize| -> Option<usize> {
        loop { let n = *b.get(p)? as usize; p += 1 + n; if n == 0 { return Some(p); } }
    };
    let mut frames = 0;
    while let Some(&tag) = b.get(p) {
        match tag {
            0x2c => {
                frames += 1;
                if frames > 1 { return true; }
                let Some(&flags) = b.get(p + 9) else { return false };
                p += 10 + if flags & 0x80 != 0 { 3 << ((flags & 7) + 1) } else { 0 };
                // LZW minimum code size, then the data sub-blocks.
                match skip_blocks(p + 1) { Some(next) => p = next, None => return false }
            }
            0x21 => match skip_blocks(p + 2) { Some(next) => p = next, None => return false },
            _ => return false,
        }
    }
    false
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
        assert_eq!(detect(b"GIF89a"), SourceFormat::Gif);
        assert_eq!(detect(b"BM\0\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0"), SourceFormat::Bmp);
        assert_eq!(detect(b"BMnot a bitmap header"), SourceFormat::Unknown);
        // HEIF named only as a compatible brand; AV1 and movie brands win.
        assert_eq!(detect(b"\0\0\0\x18ftypmsf1\0\0\0\0mif1heic"), SourceFormat::Heif);
        assert_eq!(detect(b"\0\0\0\x18ftypmif1\0\0\0\0mif1avif"), SourceFormat::Unknown);
        assert_eq!(detect(b"\0\0\0\x18ftypqt  \0\0\0\0qt  heic"), SourceFormat::Unknown);
    }
    #[test]
    fn detects_movies_and_names_unsupported_files() {
        assert_eq!(detect_movie(b"\0\0\0\x14ftypqt  \0\0\0\0qt  "), Some("mov"));
        assert_eq!(detect_movie(b"\0\0\0\x18ftypisom\0\0\x02\0isomavc1"), Some("mp4"));
        assert_eq!(detect_movie(b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom"), Some("mp4"));
        assert_eq!(detect_movie(b"\0\0\0\x18ftypheic\0\0\0\0mif1heic"), None);
        assert_eq!(detect_movie(b"\0\0\0\x18ftypavif\0\0\0\0mif1avif"), None);
        assert_eq!(detect_movie(b"\0\0\0\x08wide\0\0\0\x10mdat12345678"), Some("mov"));
        assert_eq!(detect_movie(b"\xff\xd8\xff\xe0"), None);
        assert_eq!(describe_unsupported(b"\0\0\0\x18ftypavif\0\0\0\0mif1avif"), Some("AVIF (AV1 image)"));
        assert_eq!(describe_unsupported(b"\xff\x0a\0\0"), Some("JPEG XL"));
        assert_eq!(describe_unsupported(b"\xff\xd8\xff"), None);
    }
    #[test]
    fn animation_is_found_from_structure_not_byte_patterns() {
        let chunk = |k: &[u8], d: &[u8]| { let mut v = (d.len() as u32).to_be_bytes().to_vec(); v.extend(k); v.extend(d); v.extend([0; 4]); v };
        let png = |extra: &[u8]| [&b"\x89PNG\r\n\x1a\n"[..], &chunk(b"IHDR", &[0; 13]), extra, &chunk(b"IDAT", b"..acTL.."), &chunk(b"IEND", b"")].concat();
        assert!(!png_animated(&png(b"")));
        assert!(png_animated(&png(&chunk(b"acTL", &[0; 8]))));
        let riff = |body: &[u8]| { let mut v = b"RIFF".to_vec(); v.extend(((body.len() + 4) as u32).to_le_bytes()); v.extend(b"WEBP"); v.extend(body); v };
        assert!(!webp_animated(&riff(b"VP8L\x08\0\0\0..ANIM..")));
        assert!(webp_animated(&riff(b"VP8X\x0a\0\0\0\x02\0\0\0\0\0\0\0\0\0")));
        let frame = [0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 1, 0, 0];
        let gif = |n: usize| [&b"GIF89a\x01\0\x01\0\0\0\0"[..], &frame.repeat(n), &[0x3b]].concat();
        assert!(!gif_animated(&gif(1)));
        assert!(gif_animated(&gif(2)));
    }
}
