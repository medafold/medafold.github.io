//! Quality-first photo optimization: policy, in-house exact optimizers,
//! adaptive JPEG search and independent verification.
//!
//! Decision flow (see `policy::Intent`):
//! * `OptimizeExact` (Auto, original size): only the in-house exact PNG/JPEG
//!   optimizers may produce output; anything else retains the original.
//! * `OptimizeAdaptive` (Auto with an edge cap): format preserved. Resizing
//!   happens only above the cap; JPEG may also use the verified adaptive search.
//! * `ExplicitTransform`: the existing conversion pipeline (`photo::transform`).
pub(crate) mod budget;
pub(crate) mod jpeg;
pub(crate) mod png;
pub(crate) mod policy;
pub(crate) mod quality;
pub(crate) mod search;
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
        OptError::NoGain => Ok(retained(bytes, id, intent, "already_efficient", "no smaller exactly-equivalent encoding was found; the file is already efficiently coded.".into(), vec![])),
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
    let o = png::optimize(bytes, progress)?;
    progress("Independently decoding original and optimized PNG");
    verify::independent_equal(bytes, &o.bytes)?;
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

fn exact(bytes: &[u8], id: &Identity, intent: Intent, progress: &mut dyn FnMut(&str)) -> Result<Output> {
    let r = match id.format {
        SourceFormat::Png => exact_png(bytes, progress),
        SourceFormat::Jpeg => exact_jpeg(bytes, progress),
        f => return Ok(retained(bytes, id, intent, "unsupported_format",
            format!("Auto preserves the source format and exact {} optimization is not available. Choose an explicit output format (JPEG, PNG or WebP) to convert it.", f.name()),
            vec![format!("{} has no in-house exact optimizer in this release.", f.name())])),
    };
    progress("Choosing result");
    match r {
        Ok(e) if e.bytes.len() < bytes.len() => Ok(exact_output(bytes, id, intent, e)),
        Ok(_) => decide_failure(bytes, id, intent, OptError::NoGain),
        Err(err) => decide_failure(bytes, id, intent, err),
    }
}

fn adaptive(bytes: &[u8], ext: &str, s: &Settings, id: &Identity, progress: &mut dyn FnMut(&str)) -> Result<Output> {
    let intent = Intent::OptimizeAdaptive;
    let needs_resize = id.width.max(id.height) > s.photo_max_edge;
    let plan = |target: &'static str| photo::Plan { target, orient: false, intent: intent.code() };
    match id.format {
        SourceFormat::Png if !needs_resize => exact(bytes, id, intent, progress),
        SourceFormat::Png => photo::transform(bytes, ext, s, &plan("png"), progress, None),
        SourceFormat::WebP if needs_resize => photo::transform(bytes, ext, s, &plan("webp"), progress, None),
        SourceFormat::Jpeg => adaptive_jpeg(bytes, ext, s, id, needs_resize, progress),
        SourceFormat::WebP | SourceFormat::Tiff | SourceFormat::Heif | SourceFormat::Unknown => exact(bytes, id, intent, progress),
    }
}

fn adaptive_jpeg(bytes: &[u8], ext: &str, s: &Settings, id: &Identity, needs_resize: bool, progress: &mut dyn FnMut(&str)) -> Result<Output> {
    let intent = Intent::OptimizeAdaptive;
    let aux = crate::gainmap::jpeg_aux(bytes);
    if aux.gain_map || aux.multi_picture {
        return Ok(retained(bytes, id, intent, "auxiliary_images",
            "this JPEG carries a gain map or auxiliary images that Auto will not discard. Choose explicit JPEG output to convert the primary image with the documented limitations.".into(),
            vec!["Gain-map / multi-picture JPEG".into()]));
    }
    // Which metadata would a re-encode drop?
    let mut dropped: Vec<String> = Vec::new();
    for (m, payload) in jpeg::header_metadata(bytes).unwrap_or_default() {
        let kind = jpeg::classify(m, payload).unwrap_or("unrecognized application segment");
        if !policy::TRANSFERABLE_JPEG_METADATA.contains(&kind) && !dropped.iter().any(|d| d == kind) { dropped.push(kind.to_string()); }
    }
    let icc = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok().and_then(|r| r.into_decoder().ok()).and_then(|mut d| d.icc_profile().ok().flatten());
    let srgb = policy::icc_is_srgb(icc.as_deref());
    let metadata_block = s.preserve_metadata && !dropped.is_empty();
    let allow_lossy = !metadata_block && (needs_resize || srgb);
    if needs_resize && !allow_lossy {
        return Ok(retained(bytes, id, intent, "metadata_not_transferable",
            format!("resizing would re-encode the JPEG and drop embedded metadata ({}). Turn off metadata preservation to allow it, or choose explicit JPEG output.", dropped.join(", ")),
            dropped));
    }
    let plan = photo::Plan { target: "jpg", orient: false, intent: intent.code() };
    if needs_resize { return photo::transform(bytes, ext, s, &plan, progress, None); }
    let mut limitations = Vec::new();
    let exact_r = exact_jpeg(bytes, progress);
    let lossy = if allow_lossy {
        match photo::transform(bytes, ext, s, &plan, progress, None) {
            Ok(o) => Some(o),
            Err(e) => { limitations.push(format!("Adaptive JPEG candidate rejected: {e}")); None }
        }
    } else {
        if metadata_block { limitations.push(format!("Adaptive re-encoding skipped to keep metadata ({}).", dropped.join(", "))); }
        if !srgb { limitations.push("Adaptive re-encoding skipped: non-sRGB color profile at original size; exact optimization only.".into()); }
        None
    };
    progress("Choosing result");
    let exact_len = exact_r.as_ref().map(|e| e.bytes.len()).unwrap_or(usize::MAX);
    match lossy {
        // Prefer exact on ties; a lossy result must be strictly smaller than both.
        Some(o) if o.bytes.len() < exact_len && o.bytes.len() < bytes.len() => {
            let mut o = o;
            if let Ok(e) = &exact_r { o.info.notes.push(format!("Chosen over the exact optimization ({} bytes) because it is smaller and passed every fidelity guard.", e.bytes.len())); }
            if let Some(a) = o.info.photo_audit.as_mut() { a.limitations.extend(limitations); a.candidate_count += 1; }
            Ok(o)
        }
        _ => match exact_r {
            Ok(e) if e.bytes.len() < bytes.len() => {
                let mut out = exact_output(bytes, id, intent, e);
                if let Some(a) = out.info.photo_audit.as_mut() { a.limitations.extend(limitations); }
                Ok(out)
            }
            Ok(_) => decide_failure(bytes, id, intent, OptError::NoGain),
            Err(OptError::NoGain) if allow_lossy => Ok(retained(bytes, id, intent, "already_efficient", "neither exact optimization nor a verified adaptive JPEG candidate was smaller than the original.".into(), limitations)),
            Err(e) => decide_failure(bytes, id, intent, e).map(|mut o| { if let Some(a) = o.info.photo_audit.as_mut() { a.limitations.extend(limitations); } o }),
        },
    }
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
    match intent {
        Intent::OptimizeExact => exact(bytes, &id, intent, progress),
        _ => adaptive(bytes, ext, s, &id, progress),
    }
}

#[cfg(test)]
mod tests;
