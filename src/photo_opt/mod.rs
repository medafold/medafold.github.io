//! Quality-first photo optimization: policy, in-house exact optimizers,
//! adaptive JPEG search and independent verification.
//!
//! Decision flow (see `policy::Intent`):
//! * `OptimizeExact` (Auto, original size): only the in-house exact PNG/JPEG
//!   optimizers may produce output; anything else retains the original.
//! * `OptimizeAdaptive` (Auto with an edge cap and/or guarded JPEG
//!   re-encoding allowed): format preserved. Larger images are resized (JPEG
//!   through the guarded quality search) after a container check, and kept
//!   only if smaller. Images within the cap get the exact treatment; with
//!   `jpeg_reencode` a JPEG may then also be re-encoded at its own size through
//!   the guarded search, which replaces the exact result (or the original)
//!   only if it is at least `policy::MIN_LOSSY_GAIN` smaller.
//! * `ExplicitTransform`: the existing conversion pipeline (`photo::transform`).
pub(crate) mod budget;
pub(crate) mod jpeg;
pub(crate) mod png;
pub(crate) mod policy;
pub(crate) mod quality;
pub(crate) mod search;
pub(crate) mod strip;
pub(crate) mod exif;
pub(crate) mod resample;
pub(crate) mod verify;

use crate::{photo, Info, MetadataSummary, Output, PhotoAudit, Result, Settings};
use image::{ImageDecoder, ImageReader};
use policy::{Intent, SourceFormat};
use std::io::Cursor;

/// Typed failure reasons. Decisions are made on these variants, never by
/// parsing user-facing text.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum OptError {
    /// Malformed input according to the format specification.
    Corrupt(String),
    /// Valid input outside the supported, provable subset.
    Unsupported(String),
    /// Deterministic working-memory budget exceeded.
    Budget(String),
    /// Product limits (dimensions/pixels) exceeded.
    Limit(String),
    /// No strictly smaller verified candidate exists.
    NoGain,
    /// A candidate failed verification.
    Verify(String),
}
impl std::fmt::Display for OptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OptError::Corrupt(s) | OptError::Budget(s) | OptError::Limit(s) => write!(f, "{s}"),
            OptError::Unsupported(s) => write!(f, "unsupported: {s}"),
            OptError::NoGain => write!(f, "no smaller verified encoding"),
            OptError::Verify(s) => write!(f, "verification failed: {s}"),
        }
    }
}

/// Facts about the source that a retained-original result reports truthfully.
struct Identity { format: SourceFormat, width: u32, height: u32 }

/// Header-level identification through the established decoders.
fn identify(bytes: &[u8], format: SourceFormat) -> Result<Identity> {
    let (width, height) = if format == SourceFormat::Heif {
        let info = heic_rs::probe(bytes).map_err(|e| format!("Unreadable HEIF: {e}"))?;
        (info.width, info.height)
    } else {
        let d = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|e| e.to_string())?
            .into_decoder().map_err(|e| format!("Unreadable or corrupt image: {e}"))?;
        d.dimensions()
    };
    if width == 0 || height == 0 { return Err("Image reports zero dimensions.".into()); }
    budget::check_dimensions(width, height).map_err(|e| e.to_string())?;
    Ok(Identity { format, width, height })
}

/// Metadata summary for an exact result or retained original: the payloads
/// are, by construction and verification, those of the original file.
fn source_metadata(bytes: &[u8], format: SourceFormat, status: &str) -> MetadataSummary {
    let mut exif = None;
    let mut icc = None;
    if let Ok(r) = ImageReader::new(Cursor::new(bytes)).with_guessed_format() {
        if let Ok(mut d) = r.into_decoder() {
            exif = d.exif_metadata().ok().flatten();
            icc = d.icc_profile().ok().flatten();
        }
    }
    let (capture_time, camera, gps) = exif.as_deref().map(photo::exif_facts).unwrap_or((None, None, false));
    let xmp = if format == SourceFormat::Jpeg { photo::jpeg_xmp(bytes) } else { None };
    let state = |present: bool| if present { status.to_string() } else { "Not present / not exposed".to_string() };
    MetadataSummary {
        capture_time, camera,
        gps: Some(if gps { "GPS IFD present in original EXIF" } else { "Not detected" }.into()),
        exif: Some(state(exif.is_some())),
        icc: Some(state(icc.is_some())),
        xmp: Some(state(xmp.is_some())),
        movie_created_unix: None,
    }
}

fn retained(bytes: &[u8], id: &Identity, intent: Intent, code: &str, message: String, limitations: Vec<String>) -> Output {
    let audit = PhotoAudit {
        decision: "retained_original".into(),
        reason_code: code.into(),
        intent: intent.code().into(),
        method: "none".into(),
        quality_kind: "not_verified".into(),
        source_format: id.format.name().into(),
        source_width: Some(id.width),
        source_height: Some(id.height),
        source_bytes: bytes.len() as u64,
        metadata_status: "original_unchanged".into(),
        limitations,
        ..Default::default()
    };
    Output {
        bytes: Vec::new(),
        info: Info {
            extension: id.format.ext().into(), width: id.width, height: id.height,
            notes: vec![format!("Original retained: {message}"), "No new file is written; the original is unchanged.".into()],
            psnr: None, skipped: true,
            metadata: Some(source_metadata(bytes, id.format, "Unchanged (original retained)")),
            photo_audit: Some(audit),
        },
    }
}

/// Map a typed optimizer failure to a decision.
fn decide_failure(bytes: &[u8], id: &Identity, intent: Intent, e: OptError) -> Result<Output> {
    let unsupported_tail = "Choose an explicit output format (JPEG, PNG or WebP) to convert it.";
    match e {
        OptError::NoGain => Ok(retained(bytes, id, intent, "no_gain_found", "no smaller exactly-equivalent encoding was found by the bounded lossless methods (optimal Huffman tables for JPEG; one re-encoding pass for PNG). This is not proof that no smaller lossless encoding exists.".into(), vec![])),
        OptError::Unsupported(m) => Ok(retained(bytes, id, intent, "unsupported_feature", format!("exact optimization does not support this file ({m}). {unsupported_tail}"), vec![m])),
        OptError::Budget(m) => Ok(retained(bytes, id, intent, "resource_budget", format!("{m}."), vec![m])),
        OptError::Verify(m) => Ok(retained(bytes, id, intent, "verification_failed", format!("an optimized candidate failed independent verification ({m})."), vec![m])),
        OptError::Limit(m) => Err(m),
        // Spec-invalid input is an error even if a lenient decoder renders it
        // (e.g. a truncated scan); the original is never touched.
        OptError::Corrupt(m) => Err(format!("Invalid or damaged image ({m}). Original retained; nothing was written.")),
    }
}

struct Exact { bytes: Vec<u8>, method: String, kind: &'static str, candidates: u32, notes: Vec<String>, bit_depth: Option<u8> }

fn exact_png(bytes: &[u8], progress: &mut dyn FnMut(&str)) -> std::result::Result<Exact, OptError> {
    // Both optimizer paths already compare the candidate, through the
    // independent decoder, with the original's decoded samples, ICC and
    // EXIF; decoding both files again here would only repeat that check.
    let o = png::optimize(bytes, progress)?;
    Ok(Exact {
        bytes: o.bytes,
        method: format!("png_exact_idat_recompression ({})", o.strategy),
        kind: "exact_samples",
        candidates: o.candidates,
        notes: vec![
            "Exact lossless PNG optimization: native samples (including alpha and palette indices) are identical to the original, verified by the in-house parser and independently by the image decoder.".into(),
            format!("All {} non-image chunks are kept byte-for-byte in their original order; only IDAT compression changed.", o.chunk_names.iter().filter(|c| c.as_str() != "IDAT").count()),
        ],
        bit_depth: Some(o.header.bit_depth),
    })
}

fn exact_jpeg(bytes: &[u8], progress: &mut dyn FnMut(&str)) -> std::result::Result<Exact, OptError> {
    progress("Inspecting JPEG structure");
    let p = jpeg::parse(bytes)?;
    let kinds = jpeg::check_exact_metadata(bytes, &p)?;
    progress("Exact optimizer pass · JPEG Huffman tables");
    let o = jpeg::optimize(bytes)?;
    progress("Independently decoding original and optimized JPEG");
    verify::independent_equal(bytes, &o.bytes)?;
    Ok(Exact {
        bytes: o.bytes,
        method: format!("jpeg_exact_huffman_optimization ({}, {} component{}{})", o.sampling, o.components, if o.components == 1 { "" } else { "s" }, if o.restart > 0 { ", restart markers" } else { "" }),
        kind: "exact_coefficients",
        candidates: 1,
        notes: vec![
            "Exact JPEG optimization: quantized DCT coefficients, quantization tables and sampling are unchanged (verified block by block); only Huffman coding changed. Decoded pixels are independently verified identical. No additional JPEG generation loss.".into(),
            format!("Metadata segments kept byte-for-byte in order: {}.", if kinds.is_empty() { "none present".to_string() } else { kinds.join(", ") }),
        ],
        bit_depth: Some(8),
    })
}

fn exact_output(bytes: &[u8], id: &Identity, intent: Intent, e: Exact) -> Output {
    let mut notes = e.notes;
    notes.push("The output file bytes differ from the original; keep the original where byte-level provenance or signatures matter.".into());
    notes.push("Embedded metadata is kept unchanged by exact optimization, regardless of the metadata setting.".into());
    let audit = PhotoAudit {
        decision: "encoded".into(),
        reason_code: "exact_smaller".into(),
        intent: intent.code().into(),
        method: e.method,
        quality_kind: e.kind.into(),
        source_format: id.format.name().into(),
        source_width: Some(id.width),
        source_height: Some(id.height),
        native_bit_depth: e.bit_depth,
        source_bytes: bytes.len() as u64,
        accepted_bytes: Some(e.bytes.len() as u64),
        candidate_count: e.candidates,
        metadata_status: "preserved_byte_identical".into(),
        ..Default::default()
    };
    Output {
        info: Info {
            extension: id.format.ext().into(), width: id.width, height: id.height, notes, psnr: None, skipped: false,
            metadata: Some(source_metadata(&e.bytes, id.format, "Verified: identical to original (exact optimization)")),
            photo_audit: Some(audit),
        },
        bytes: e.bytes,
    }
}

/// Source EXIF orientation value (1..=8; 1 when absent).
fn orientation_of(bytes: &[u8]) -> u8 {
    ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()
        .and_then(|r| r.into_decoder().ok())
        .and_then(|mut d| d.orientation().ok())
        .map(|o| o.to_exif()).unwrap_or(1)
}

/// Remove optional metadata from an exact result (or from the original when
/// exact optimization found no gain). Returns `None` when there is nothing to
/// remove. The result must decode independently to the same samples, ICC
/// profile and orientation as the original.
fn strip_exact(src: &[u8], format: SourceFormat, candidate: &[u8], progress: &mut dyn FnMut(&str)) -> std::result::Result<Option<strip::Stripped>, OptError> {
    let orientation = orientation_of(src);
    progress("Removing optional embedded metadata");
    let st = match format { SourceFormat::Png => strip::png(candidate, orientation)?, SourceFormat::Jpeg => strip::jpeg(candidate, orientation)?, _ => return Ok(None) };
    if st.removed.is_empty() { return Ok(None); }
    progress("Independently decoding metadata-reduced file");
    let a = verify::independent_digest(src)?;
    let b = verify::independent_digest(&st.bytes)?;
    if (a.width, a.height, &a.color, a.digest, a.icc) != (b.width, b.height, &b.color, b.digest, b.icc) {
        return Err(OptError::Verify("metadata removal changed decoded samples or the ICC profile".into()));
    }
    if orientation_of(&st.bytes) != orientation { return Err(OptError::Verify("metadata removal changed the display orientation".into())); }
    Ok(Some(st))
}

fn exact(bytes: &[u8], id: &Identity, intent: Intent, preserve: bool, progress: &mut dyn FnMut(&str)) -> Result<Output> {
    let r = match id.format {
        SourceFormat::Png => exact_png(bytes, progress),
        SourceFormat::Jpeg => exact_jpeg(bytes, progress),
        f => return Ok(retained(bytes, id, intent, "unsupported_format",
            format!("Auto preserves the source format and exact {} optimization is not available. Choose an explicit output format (JPEG, PNG or WebP) to convert it.", f.name()),
            vec![format!("{} has no in-house exact optimizer in this release.", f.name())])),
    };
    progress("Choosing result");
    let optimized = match r {
        Ok(e) if e.bytes.len() < bytes.len() => Some(e),
        Ok(_) | Err(OptError::NoGain) => None,
        Err(err) => return decide_failure(bytes, id, intent, err).map(|o| metadata_off_note(o, preserve)),
    };
    if !preserve {
        let base = optimized.as_ref().map(|e| e.bytes.as_slice()).unwrap_or(bytes);
        match strip_exact(bytes, id.format, base, progress) {
            Ok(Some(st)) if st.bytes.len() < bytes.len() => {
                let mut e = match optimized {
                    Some(e) => e,
                    None => Exact { bytes: Vec::new(), method: "container_only".into(), kind: if id.format == SourceFormat::Png { "exact_samples" } else { "exact_coefficients" }, candidates: 0,
                        notes: vec!["Image data is copied unchanged; only optional metadata was removed.".into()], bit_depth: None },
                };
                e.bytes = st.bytes;
                e.method = format!("{} + optional metadata removed", e.method);
                e.candidates += 1;
                let mut out = exact_output(bytes, id, intent, e);
                out.info.notes.retain(|n| !n.starts_with("Embedded metadata is kept unchanged") && !n.starts_with("Metadata segments kept") && !n.starts_with("All ") );
                out.info.notes.push(format!("Metadata preservation is off: removed {}. ICC/colour information and display orientation are kept; decoded samples verified identical.", st.removed.join(", ")));
                if let Some(a) = out.info.photo_audit.as_mut() { a.metadata_status = "optional_metadata_removed".into(); }
                out.info.metadata = Some(source_metadata(&out.bytes, id.format, "Reduced (metadata preservation off)"));
                return Ok(out);
            }
            Ok(_) => {}
            Err(err) => return decide_failure(bytes, id, intent, err).map(|o| metadata_off_note(o, preserve)),
        }
    }
    match optimized {
        Some(e) => Ok(exact_output(bytes, id, intent, e)),
        None => decide_failure(bytes, id, intent, OptError::NoGain),
    }
}

/// A retained original is the untouched source: say so when the user asked
/// for metadata removal.
fn metadata_off_note(mut o: Output, preserve: bool) -> Output {
    if !preserve && o.info.skipped {
        o.info.notes.push("Metadata preservation is off, but no new file is written: the original, with its metadata, is unchanged.".into());
    }
    o
}

/// Before any automatic re-encode (Auto with a size cap), make sure the
/// container holds nothing that would be silently lost. Corrupt input is an
/// error; unsupported or non-transferable content retains the original.
fn container_gate(bytes: &[u8], id: &Identity, s: &Settings, resizing: bool) -> Result<Option<Output>> {
    let intent = Intent::OptimizeAdaptive;
    let keep = |code: &str, msg: String, lim: Vec<String>| Ok(Some(retained(bytes, id, intent, code, msg, lim)));
    let structural = |e: OptError| -> Result<Option<Output>> {
        match e {
            OptError::Corrupt(m) => Err(format!("Invalid or damaged image ({m}). Original retained; nothing was written.")),
            other => keep("unsupported_structure", format!("Auto will not re-encode this file because content would be lost ({}).", other), vec![other.to_string()]),
        }
    };
    match id.format {
        SourceFormat::Jpeg => {
            // Every APPn/COM segment in the file, including any between the
            // scans of a progressive JPEG.
            let segments = match jpeg::container_check(bytes).and_then(|(v, t)| jpeg::appended(t).map(|()| v)) { Ok(v) => v, Err(e) => return structural(e) };
            let aux = crate::gainmap::jpeg_aux(bytes);
            if aux.gain_map || aux.multi_picture {
                return keep("auxiliary_images", "this JPEG carries a gain map or auxiliary images that Auto will not discard. Choose explicit JPEG output to convert the primary image with the documented limitations.".into(), vec!["Gain-map / multi-picture JPEG".into()]);
            }
            if jpeg::header_metadata(bytes).is_none() {
                return keep("metadata_unreadable", "its embedded metadata could not be inspected, so Auto cannot tell what a re-encode would drop.".into(), vec![]);
            }
            let mut dropped: Vec<String> = Vec::new();
            for (m, payload, after_scan) in segments {
                match jpeg::classify(m, payload) {
                    // Unrecognized or signature-bearing segments block regardless of the metadata setting.
                    Err(reason) => return keep("unsupported_structure", format!("Auto will not re-encode this file ({reason})."), vec![reason]),
                    // Segments after the first scan are never carried by the encoder.
                    Ok(kind) if after_scan => { let k = format!("{kind} after the first scan"); if !dropped.contains(&k) { dropped.push(k); } }
                    Ok(kind) if !policy::TRANSFERABLE_JPEG_METADATA.contains(&kind) && !dropped.iter().any(|d| d == kind) => dropped.push(kind.to_string()),
                    Ok(_) => {}
                }
            }
            if let Some(j) = jfif(bytes) {
                if j.units == 0 && j.x != j.y { return keep("metadata_not_transferable", "the JFIF header declares non-square pixels, which a re-encode cannot keep faithfully.".into(), vec!["non-square JFIF pixel aspect".into()]); }
                if j.units != 0 && j.x != j.y { return keep("metadata_not_transferable", "the JFIF header declares different horizontal and vertical densities, which a re-encode cannot keep faithfully.".into(), vec!["anisotropic JFIF density".into()]); }
            }
            if s.preserve_metadata && orientation_of(bytes) > 1 && photo::jpeg_xmp(bytes).is_some() {
                return keep("metadata_not_transferable", "re-encoding rotates the pixels upright, and the XMP packet (which may repeat orientation and dimensions) cannot be updated, so it would be dropped. Turn off metadata preservation to allow it.".into(), vec!["XMP with EXIF orientation".into()]);
            }
            if resizing && s.preserve_metadata && photo::jpeg_xmp(bytes).is_some_and(|x| exif::xmp_has_geometry(&x)) {
                return keep("metadata_not_transferable", "its XMP describes image dimensions or resolution, which Medafold cannot update for a resized image. Turn off metadata preservation to allow it.".into(), vec!["XMP geometry".into()]);
            }
            if s.preserve_metadata && !dropped.is_empty() {
                return keep("metadata_not_transferable", format!("re-encoding the JPEG would drop embedded metadata ({}). Turn off metadata preservation to allow it, or choose explicit JPEG output.", dropped.join(", ")), dropped);
            }
        }
        SourceFormat::Png => {
            let parsed = match png::chunks::parse(bytes) { Ok(p) => p, Err(e) => return structural(e) };
            // Conservative allowlist: only chunks the re-encode carries,
            // updates, or (with preservation off) may drop.
            let mut dropped: Vec<String> = Vec::new();
            for c in &parsed.chunks {
                let k = c.name();
                let data = &bytes[c.data.0..c.data.1];
                let blocks = match &c.kind {
                    b"IHDR" | b"PLTE" | b"IDAT" | b"IEND" | b"tRNS" | b"iCCP" | b"sRGB" | b"gAMA" | b"cHRM" => false,
                    b"eXIf" => false, // carried while preservation is on; dropped on request
                    // Physical density is rescaled; non-square pixels cannot be resized faithfully.
                    b"pHYs" => data.len() != 9 || data[0..4] != data[4..8],
                    b"tEXt" | b"zTXt" | b"iTXt" | b"tIME" => s.preserve_metadata,
                    _ => true, // sBIT, bKGD, sCAL, pCAL, oFFs, hIST, sPLT, HDR and unknown chunks
                };
                if blocks && !dropped.contains(&k) { dropped.push(k); }
            }
            if !dropped.is_empty() {
                return keep("metadata_not_transferable", format!("resizing would re-encode the PNG and lose information in chunks it cannot carry or update ({}). Choose an explicit output format to convert it anyway.", dropped.join(", ")), dropped);
            }
        }
        SourceFormat::WebP => {
            let chunks = match webp_chunks(bytes) { Ok(c) => c, Err(e) => return structural(e) };
            // Conservative allowlist: image data, alpha, ICC and EXIF are
            // carried by the re-encode; XMP only when it may be dropped.
            // Animation and unknown (application) chunks retain the original.
            let mut dropped: Vec<String> = Vec::new();
            for (k, _) in &chunks {
                let blocks = match k {
                    b"VP8 " | b"VP8L" | b"VP8X" | b"ALPH" | b"ICCP" | b"EXIF" => false,
                    b"XMP " => s.preserve_metadata,
                    _ => true,
                };
                let name = String::from_utf8_lossy(k).trim_end().to_string();
                if blocks && !dropped.contains(&name) { dropped.push(name); }
            }
            if !dropped.is_empty() {
                return keep("metadata_not_transferable", format!("resizing would re-encode the WebP and lose chunks it cannot carry ({}). Choose an explicit output format to convert it anyway.", dropped.join(", ")), dropped);
            }
        }
        _ => {}
    }
    // EXIF that will be carried must be updatable for the new geometry
    // (dimensions, resolutions, subject coordinates); otherwise retain.
    if s.preserve_metadata {
        if let Some(tiff) = source_exif(bytes) {
            let t = orientation_of(bytes);
            let (uw, uh) = if (5..=8).contains(&t) { (id.height, id.width) } else { (id.width, id.height) };
            let (ow, oh) = crate::dimensions(uw, uh, s.photo_max_edge);
            if let Err(e) = exif::check(&tiff, &exif::Geometry { stored_w: id.width, stored_h: id.height, transform: Some(t), out_w: ow, out_h: oh }) {
                return keep("metadata_not_transferable", format!("its EXIF dimension/resolution fields could not be updated for the re-encoded image ({e}); Auto does not write contradictory measurement metadata. Turn off metadata preservation to allow it."), vec!["EXIF geometry".into()]);
            }
        }
    }
    Ok(None)
}

/// EXIF (TIFF stream, without the `Exif\0\0` prefix) as the existing decoder exposes it.
fn source_exif(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut d = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?.into_decoder().ok()?;
    let mut v = d.exif_metadata().ok().flatten()?;
    if v.starts_with(b"Exif\0\0") { v.drain(..6); }
    Some(v)
}

/// Strict RIFF/WebP chunk walk: every chunk must fit, odd sizes are padded,
/// and the container must end exactly at the declared size. Returns the
/// chunk FourCCs and payload ranges.
fn webp_chunks(b: &[u8]) -> std::result::Result<Vec<([u8; 4], (usize, usize))>, OptError> {
    if b.len() < 12 || &b[..4] != b"RIFF" || &b[8..12] != b"WEBP" { return Err(OptError::Corrupt("WebP: missing RIFF/WEBP header".into())); }
    let declared = u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as usize + 8;
    if declared > b.len() { return Err(OptError::Corrupt("WebP: truncated RIFF container".into())); }
    if declared < b.len() { return Err(OptError::Unsupported("data follows the WebP RIFF container".into())); }
    let mut p = 12usize;
    let mut out = Vec::new();
    while p < declared {
        let h = b.get(p..p + 8).ok_or_else(|| OptError::Corrupt("WebP: truncated chunk header".into()))?;
        let k: [u8; 4] = [h[0], h[1], h[2], h[3]];
        let n = u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as usize;
        let end = (p + 8).checked_add(n).filter(|&e| e <= declared).ok_or_else(|| OptError::Corrupt("WebP: chunk extends past the container".into()))?;
        out.push((k, (p + 8, end)));
        p = end + (n & 1);
    }
    if p != declared { return Err(OptError::Corrupt("WebP: chunk padding extends past the container".into())); }
    if !out.iter().any(|(k, _)| k == b"VP8 " || k == b"VP8L") { return Err(OptError::Unsupported("WebP without a still-image bitstream".into())); }
    Ok(out)
}

struct Jfif { units: u8, x: u16, y: u16 }
/// Density fields of the first JFIF APP0 segment, if any.
fn jfif(b: &[u8]) -> Option<Jfif> {
    let (_, p) = jpeg::header_metadata(b)?.into_iter().find(|(m, p)| *m == 0xe0 && p.starts_with(b"JFIF\0") && p.len() >= 12)?;
    Some(Jfif { units: p[7], x: u16::from_be_bytes([p[8], p[9]]), y: u16::from_be_bytes([p[10], p[11]]) })
}
fn scale_density(d: u32, ratio: f64) -> u32 { ((f64::from(d) * ratio).round() as u32).max(1) }

/// Carry physical density through a resize: the density scales with the
/// pixel count per edge, so the physical size stays the same.
fn carry_density(src: &[u8], format: SourceFormat, out: &mut Output, ratio: f64) -> Option<String> {
    match format {
        SourceFormat::Jpeg => {
            let j = jfif(src)?;
            if j.units == 0 { return None; }
            let d = scale_density(u32::from(j.x), ratio).min(65535) as u16;
            // Find the encoder's JFIF APP0 by walking real segment boundaries.
            let b = &mut out.bytes;
            let mut p = 2usize;
            while p + 4 <= b.len() && b[p] == 0xff && b[p + 1] != 0xda {
                let len = usize::from(u16::from_be_bytes([b[p + 2], b[p + 3]]));
                if b[p + 1] == 0xe0 && len >= 16 && b.get(p + 4..p + 9) == Some(b"JFIF\0") {
                    b[p + 11] = j.units;
                    b[p + 12..p + 14].copy_from_slice(&d.to_be_bytes());
                    b[p + 14..p + 16].copy_from_slice(&d.to_be_bytes());
                    return Some(format!("JFIF density rescaled {} → {} per {} so the physical size is unchanged.", j.x, d, if j.units == 1 { "inch" } else { "cm" }));
                }
                p += 2 + len;
            }
            None
        }
        SourceFormat::Png => {
            let parsed = png::chunks::parse(src).ok()?;
            let c = parsed.chunks.iter().find(|c| &c.kind == b"pHYs")?;
            let p = &src[c.data.0..c.data.1];
            let unit = p[8];
            let x = u32::from_be_bytes([p[0], p[1], p[2], p[3]]);
            let mut data = p.to_vec();
            let v = if unit == 1 { scale_density(x, ratio) } else { x };
            data[0..4].copy_from_slice(&v.to_be_bytes());
            data[4..8].copy_from_slice(&v.to_be_bytes());
            // Insert right after IHDR (8-byte signature + 25-byte IHDR chunk).
            let mut chunk = Vec::new();
            png::chunks::write_chunk(&mut chunk, b"pHYs", &data);
            out.bytes.splice(33..33, chunk);
            Some(if unit == 1 { format!("pHYs density rescaled {x} → {v} pixels per metre.") } else { "pHYs pixel aspect ratio carried.".into() })
        }
        _ => None,
    }
}

/// Append a note to a result (exact output or retained original).
fn with_note(mut o: Output, note: String) -> Output { o.info.notes.push(note); o }

/// Moves the record of a lossy attempt whose result was not delivered onto
/// the delivered result's audit: every trial, the thresholds, the best
/// passing candidate, and why it lost (`outcome`) against what (`baseline`).
fn keep_attempt(mut kept: Output, attempt: Option<PhotoAudit>, outcome: &str, baseline: &str, baseline_bytes: u64, required_saving_pct: Option<f64>) -> Output {
    let Some(from) = attempt else { return kept };
    if let Some(to) = kept.info.photo_audit.as_mut() {
        to.trials = from.trials;
        if let Some(mut r) = from.search {
            r.outcome = outcome.into();
            r.baseline = Some(baseline.into());
            r.baseline_bytes = Some(baseline_bytes);
            r.required_saving_pct = required_saving_pct;
            to.search = Some(r);
        }
    }
    kept
}

/// Auto with guarded re-encoding allowed, JPEG that needs no resize. The exact
/// result (or the original, when exact optimization finds nothing) is the
/// baseline. A lossy re-encode at the same size, through the guarded quality
/// search, replaces it only if the container can be re-encoded without losing
/// content and the candidate passes every guard and is at least
/// `MIN_LOSSY_GAIN` smaller. Otherwise the baseline stands, with the reason.
fn reencode(bytes: &[u8], ext: &str, s: &Settings, id: &Identity, progress: &mut dyn FnMut(&str)) -> Result<Output> {
    let intent = Intent::OptimizeAdaptive;
    let base = exact(bytes, id, intent, s.preserve_metadata, progress)?;
    let (base_len, base_name) = if base.info.skipped { (bytes.len(), "original") } else { (base.bytes.len(), "exact result") };
    // Baseline grey JPEGs need one channel; anything else is assumed RGB.
    let channels = if jpeg::parse(bytes).is_ok_and(|p| p.comps.len() == 1) { 1 } else { 3 };
    let estimate = budget::reencode_estimate(id.width, id.height, channels);
    if estimate > budget::REENCODE_LIMIT {
        return Ok(with_note(base, format!("Guarded re-encode not attempted: re-encoding {:.1} MP at its original size needs about {} MiB of working memory (limit {} MiB). Choose a size limit to compress it.",
            f64::from(id.width) * f64::from(id.height) / 1e6, estimate >> 20, budget::REENCODE_LIMIT >> 20)));
    }
    progress("Checking container before re-encoding");
    if let Some(r) = container_gate(bytes, id, s, false)? {
        let why = r.info.notes.first().map(|n| n.trim_start_matches("Original retained: ").to_string()).unwrap_or_default();
        return Ok(with_note(base, format!("Guarded re-encode not attempted: {why}")));
    }
    let plan = photo::Plan { target: "jpg", orient: true, intent: intent.code() };
    let mut out = match photo::transform(bytes, ext, s, &plan, progress, None) {
        Ok(o) if o.info.skipped => {
            let b = with_note(base, format!("Guarded re-encode not used: {}", o.info.notes.join(" ")));
            return Ok(keep_attempt(b, o.info.photo_audit, "no_candidate_passed", base_name, base_len as u64, Some(policy::MIN_LOSSY_GAIN * 100.0)));
        }
        Ok(o) => o,
        Err(e) => return Ok(with_note(base, format!("Guarded re-encode not used: {e}"))),
    };
    if let Some(n) = carry_density(bytes, id.format, &mut out, 1.0) { out.info.notes.push(n); }
    if jfif(bytes).is_some_and(|j| j.units != 0) && !out.info.notes.iter().any(|n| n.starts_with("JFIF density")) {
        return Ok(with_note(base, "Guarded re-encode not used: the JFIF physical density could not be carried.".into()));
    }
    let q = out.info.photo_audit.as_ref().and_then(|a| a.actual_jpeg_quality).unwrap_or(0);
    let gain = 1.0 - out.bytes.len() as f64 / base_len as f64;
    if gain < policy::MIN_LOSSY_GAIN {
        let effect = if gain > 0.0 { format!("was only {:.1} % smaller", gain * 100.0) } else { format!("was {:.1} % larger", -gain * 100.0) };
        let b = with_note(base, format!("Guarded re-encode at JPEG quality {q} passed every fidelity guard but {effect} than the {base_name} ({} vs {} bytes); at least {:.0} % smaller is required to accept generation loss, so the {base_name} is kept.",
            out.bytes.len(), base_len, policy::MIN_LOSSY_GAIN * 100.0));
        // Keep the evidence of what was tried.
        return Ok(keep_attempt(b, out.info.photo_audit.take(), "below_minimum_gain", base_name, base_len as u64, Some(policy::MIN_LOSSY_GAIN * 100.0)));
    }
    out.info.notes.push(format!("Guarded re-encode at the original size: {:.1} % smaller than the {base_name}. This is JPEG generation loss within the selected fidelity guards; choose Detail (no re-encoding) for lossless optimization only.", gain * 100.0));
    if let Some(a) = out.info.photo_audit.as_mut() {
        a.reason_code = "guarded_reencode_smaller".into();
        if let Some(r) = a.search.as_mut() {
            r.baseline = Some(base_name.into());
            r.baseline_bytes = Some(base_len as u64);
            r.required_saving_pct = Some(policy::MIN_LOSSY_GAIN * 100.0);
        }
        a.limitations.push("Lossy re-encode of a JPEG at its own size: decoded pixels differ from the original within the recorded guards.".into());
    }
    Ok(out)
}

fn adaptive(bytes: &[u8], ext: &str, s: &Settings, id: &Identity, progress: &mut dyn FnMut(&str)) -> Result<Output> {
    let intent = Intent::OptimizeAdaptive;
    // Already within the requested size: the Detail behaviour (exact
    // optimization), plus a guarded same-size re-encode for JPEG only when
    // explicitly allowed.
    if s.photo_max_edge == 0 || id.width.max(id.height) <= s.photo_max_edge {
        if s.jpeg_reencode && id.format == SourceFormat::Jpeg { return reencode(bytes, ext, s, id, progress); }
        return exact(bytes, id, intent, s.preserve_metadata, progress);
    }
    let target = match id.format {
        SourceFormat::Jpeg => "jpg",
        SourceFormat::Png => "png",
        SourceFormat::WebP => "webp",
        _ => return exact(bytes, id, intent, s.preserve_metadata, progress),
    };
    progress("Checking container before resizing");
    if let Some(r) = container_gate(bytes, id, s, true)? { return Ok(r); }
    // Pixels are physically rotated to upright, so orientation never depends
    // on metadata that may be omitted.
    let plan = photo::Plan { target, orient: true, intent: intent.code() };
    let mut out = photo::transform(bytes, ext, s, &plan, progress, None)?;
    if out.info.skipped {
        // No resized candidate passed every quality guard.
        let r = retained(bytes, id, intent, "quality_guards_failed",
            format!("no resized JPEG candidate passed every quality guard ({}).", out.info.notes.join(" ")), vec![]);
        return Ok(keep_attempt(r, out.info.photo_audit.take(), "no_candidate_passed", "original", bytes.len() as u64, None));
    }
    let ratio = f64::from(out.info.width.max(out.info.height)) / f64::from(id.width.max(id.height));
    if let Some(n) = carry_density(bytes, id.format, &mut out, ratio) { out.info.notes.push(n); }
    if id.format == SourceFormat::Jpeg && jfif(bytes).is_some_and(|j| j.units != 0) && !out.info.notes.iter().any(|n| n.starts_with("JFIF density")) {
        return Ok(retained(bytes, id, intent, "metadata_not_transferable", "the JFIF physical density could not be carried into the resized file.".into(), vec!["JFIF density".into()]));
    }
    if out.bytes.len() >= bytes.len() {
        let mut r = retained(bytes, id, intent, "no_size_benefit",
            format!("resizing to a {} px maximum edge did not produce a smaller file ({} bytes vs {} bytes). Auto never writes a larger file; choose an explicit output format to keep the resized image.", s.photo_max_edge, out.bytes.len(), bytes.len()),
            vec![]);
        // Keep the evidence: which qualities were tried and why the accepted one was needed.
        let q = out.info.photo_audit.as_ref().and_then(|a| a.actual_jpeg_quality);
        if let Some(q) = q { r.info.notes.push(format!("The smallest resized candidate that passed the quality guards needed JPEG quality {q}; see the trials.")); }
        return Ok(keep_attempt(r, out.info.photo_audit.take(), "not_smaller_than_source", "original", bytes.len() as u64, None));
    }
    Ok(out)
}

/// HEIF and TIFF are not broadly viewable and have no format-preserving
/// optimizer, so Auto converts them, as it did before format preservation:
/// HEIF to JPEG through the guarded quality search (PNG when transparent),
/// TIFF to lossless PNG. The selected maximum edge applies. A larger result
/// is kept (with a note), unlike the format-preserving paths: retaining the
/// source would defeat the conversion.
fn compatibility(bytes: &[u8], ext: &str, s: &Settings, id: &Identity, intent: Intent, progress: &mut dyn FnMut(&str)) -> Result<Output> {
    let target = if id.format == SourceFormat::Tiff { "png" } else { "auto" };
    let plan = photo::Plan { target, orient: true, intent: intent.code() };
    let mut out = photo::transform(bytes, ext, s, &plan, progress, None)?;
    if out.info.skipped {
        let r = retained(bytes, id, intent, "quality_guards_failed",
            format!("no JPEG candidate of the {} conversion passed every quality guard ({}).", id.format.name(), out.info.notes.join(" ")), vec![]);
        return Ok(keep_attempt(r, out.info.photo_audit.take(), "no_candidate_passed", "original", bytes.len() as u64, None));
    }
    let to = if out.info.extension == "png" { "lossless PNG" } else { "JPEG" };
    out.info.notes.insert(0, format!("Auto converts {} to {to} for compatibility; there is no format-preserving {} optimizer. Keep the original if you need the {} file itself.", id.format.name(), id.format.name(), id.format.name()));
    if let Some(a) = out.info.photo_audit.as_mut() {
        a.source_format = id.format.name().into();
        a.limitations.push(format!("Compatibility conversion from {}; the source format is not preserved.", id.format.name()));
    }
    Ok(out)
}

/// Entry point for every photo conversion.
pub(crate) fn convert(bytes: &[u8], ext: &str, s: &Settings, progress: &mut dyn FnMut(&str), reference: Option<&mut dyn FnMut(&[u8])>) -> Result<Output> {
    let intent = policy::intent(s);
    if intent == Intent::ExplicitTransform {
        let plan = photo::Plan { target: s.photo_format.as_str(), orient: true, intent: intent.code() };
        if !matches!(plan.target, "jpg" | "png" | "webp") { return Err("Invalid photo format.".into()); }
        return photo::transform(bytes, ext, s, &plan, progress, reference);
    }
    progress("Inspecting source structure");
    let mut format = policy::detect(bytes);
    if format == SourceFormat::Unknown && matches!(ext, "heic" | "heif" | "hif") && heic_rs::probe(bytes).is_ok() { format = SourceFormat::Heif; }
    if format == SourceFormat::Unknown { return Err("Unsupported still-image format.".into()); }
    let id = identify(bytes, format)?;
    if format == SourceFormat::Heif && !matches!(ext, "heic" | "heif" | "hif") {
        return Ok(retained(bytes, &id, intent, "extension_mismatch", "the file contains HEIF data but its name does not end in .heic/.heif/.hif.".into(), vec![]));
    }
    // The comparison reference comes from the existing bounded decoder; it is a
    // display aid only and never used to verify optimization.
    if let Some(observer) = reference {
        progress("Building color-profiled source reference");
        if let Ok(png) = photo::reference_preview(bytes, ext, s) { observer(&png); }
    }
    if matches!(format, SourceFormat::Heif | SourceFormat::Tiff) { return compatibility(bytes, ext, s, &id, intent, progress); }
    match intent {
        Intent::OptimizeExact => exact(bytes, &id, intent, s.preserve_metadata, progress),
        _ => adaptive(bytes, ext, s, &id, progress),
    }
}

#[cfg(test)]
mod tests;
