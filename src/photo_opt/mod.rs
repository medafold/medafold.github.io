//! Quality-first photo optimization: policy, in-house exact optimizers,
//! adaptive JPEG search and independent verification.
//!
//! Decision flow (see `policy::Intent`):
//! * `OptimizeExact` (Auto, original size): only the in-house exact PNG/JPEG
//!   optimizers may produce output; anything else retains the original.
//! * `OptimizeAdaptive` (Auto with an edge cap and/or guarded JPEG
//!   re-encoding allowed): format preserved. Larger images are resized (JPEG
//!   through the guarded quality search) after a container check, and kept
//!   only if smaller. Content the re-encode cannot carry (appended data,
//!   auxiliary images, unrecognized segments, metadata blocks) is dropped and
//!   listed on the result; only animation retains the original. Images within the cap
//!   get the exact treatment; with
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
            losses: Vec::new(),
        },
    }
}

/// Auto never fails on a valid image it cannot convert safely (an unusual
/// color encoding, an HDR transfer, a layout the encoder cannot carry): the
/// original is kept, with the reason, and an explicit output format remains
/// available to the user.
fn not_converted(bytes: &[u8], id: &Identity, intent: Intent, reason: &str) -> Output {
    let reason = reason.replace(" Original retained.", "").replace(" Original retained;", "").replace("; original retained", "").replace(", original retained", "");
    let reason = reason.trim_end_matches('.');
    retained(bytes, id, intent, "conversion_not_possible", format!("the image could not be converted automatically ({reason}). Choose an explicit output format to convert it, or keep the original."), vec![reason.to_string()])
}

/// Map a failed pixel conversion in Auto: a valid file the converter cannot
/// carry safely keeps the original; damaged data and product limits stay
/// errors, as in the exact paths.
fn transform_failed(bytes: &[u8], id: &Identity, intent: Intent, e: photo::TransformError) -> Result<Output> {
    match e {
        photo::TransformError::Unsupported(m) => Ok(not_converted(bytes, id, intent, &m)),
        photo::TransformError::Corrupt(m) => Err(format!("Invalid or damaged image ({m}). Original retained; nothing was written.")),
        photo::TransformError::Limit(m) => Err(m),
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
            if o.deinterlaced {
                format!("Adam7 interlacing removed (rows are stored in order; samples identical). The other {} non-image chunks are kept byte-for-byte in their original order.", o.chunk_names.iter().filter(|c| c.as_str() != "IDAT" && c.as_str() != "IHDR").count())
            } else {
                format!("All {} non-image chunks are kept byte-for-byte in their original order; only IDAT compression changed.", o.chunk_names.iter().filter(|c| c.as_str() != "IDAT").count())
            },
        ],
        bit_depth: Some(o.header.bit_depth),
    })
}

fn exact_jpeg(bytes: &[u8], progress: &mut dyn FnMut(&str)) -> std::result::Result<Exact, OptError> {
    progress("Inspecting JPEG structure");
    let kinds = jpeg::check_exact_metadata(bytes)?;
    progress("Exact optimizer pass · JPEG Huffman tables and scan layout");
    let o = jpeg::smallest_exact(bytes)?;
    progress("Independently decoding original and optimized JPEG");
    verify::independent_equal(bytes, &o.bytes)?;
    let mut notes = vec![
        format!("Exact JPEG optimization: quantized DCT coefficients, quantization tables and sampling are unchanged (verified block by block); only the entropy coding changed ({} Huffman coding with optimal tables). Decoded pixels are independently verified identical. No additional JPEG generation loss.", o.layout),
        format!("Metadata segments kept byte-for-byte in order: {}.", if kinds.is_empty() { "none present".to_string() } else { kinds.join(", ") }),
    ];
    notes.extend(o.notes);
    Ok(Exact { bytes: o.bytes, method: o.method, kind: "exact_coefficients", candidates: 1, notes, bit_depth: Some(8) })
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
            losses: Vec::new(),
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
            Err(OptError::Corrupt(m)) => return decide_failure(bytes, id, intent, OptError::Corrupt(m)),
            // Metadata could not be removed safely: the verified exact result
            // (or the original) still stands, with its metadata and the reason.
            Err(err) => {
                let why = format!("Metadata preservation is off, but optional metadata was not removed: {err}.");
                return match optimized {
                    Some(e) => Ok(with_note(exact_output(bytes, id, intent, e), why)),
                    None => decide_failure(bytes, id, intent, OptError::NoGain).map(|o| with_note(o, why)),
                };
            }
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

/// Outcome of the container check before an automatic re-encode.
enum Gate {
    /// The result would be a different kind of image (an animation would
    /// become a still), or the WebP has no still image: retain the original.
    Retain(Box<Output>),
    /// Proceed. Lists the content a re-encode cannot carry and drops (appended
    /// data, unrecognized or signed segments, auxiliary images, metadata
    /// blocks); reported on the result, never silently.
    Proceed(Vec<String>),
}

fn push_unique(v: &mut Vec<String>, k: String) { if !v.contains(&k) { v.push(k); } }

/// Before any automatic re-encode (Auto with a size cap, or guarded JPEG
/// re-encoding), find what the re-encode cannot carry. Choosing a profile that
/// re-encodes is the permission to drop it; it is listed on the result. Only
/// animation retains the original. Corrupt input is an error.
fn container_gate(bytes: &[u8], id: &Identity, s: &Settings) -> Result<Gate> {
    let intent = Intent::OptimizeAdaptive;
    let keep = |code: &str, msg: String, lim: Vec<String>| Ok(Gate::Retain(Box::new(retained(bytes, id, intent, code, msg, lim))));
    let corrupt = |m: String| -> Result<Gate> { Err(format!("Invalid or damaged image ({m}). Original retained; nothing was written.")) };
    let mut dropped: Vec<String> = Vec::new();
    match id.format {
        SourceFormat::Jpeg => {
            // Every APPn/COM segment in the file, including any between the
            // scans of a progressive JPEG, and the bytes after EOI.
            let (segments, trailer) = match jpeg::container_check(bytes) { Ok(v) => v, Err(e) => return corrupt(e.to_string()) };
            let aux = crate::gainmap::jpeg_aux(bytes);
            if aux.direction() == Some(crate::gainmap::Direction::Hdr) { push_unique(&mut dropped, "HDR gain map (the base image, stored as the HDR rendition, is kept; its SDR appearance may differ)".into()); }
            else if aux.gain_map || aux.iso_gain_map { push_unique(&mut dropped, "HDR gain map (the SDR image is kept)".into()); }
            if aux.multi_picture && !aux.gain_map { push_unique(&mut dropped, "multi-picture (MPF) auxiliary images".into()); }
            for (m, payload, after_scan) in segments {
                match jpeg::classify(m, payload) {
                    // Carried by the encoder only before the first scan.
                    Ok(kind) if after_scan => push_unique(&mut dropped, format!("{kind} after the first scan")),
                    Ok(kind) if !policy::TRANSFERABLE_JPEG_METADATA.contains(&kind) => push_unique(&mut dropped, kind.to_string()),
                    Ok(_) => {}
                    Err(_) if m == 0xeb => push_unique(&mut dropped, "content credentials / JUMBF (APP11); their signatures would not match a re-encoded image".into()),
                    Err(_) if m == 0xe2 => {} // MPF / ISO gain map: reported from `aux` above
                    Err(_) => push_unique(&mut dropped, format!("unrecognized APP{} segment", m.wrapping_sub(0xe0))),
                }
            }
            if !trailer.is_empty() && !jpeg::is_padding(trailer) {
                let xmp = photo::jpeg_xmp(bytes);
                push_unique(&mut dropped, match jpeg::classify_trailer(trailer, xmp.as_deref()) {
                    Ok(kind) => format!("{kind} ({} bytes)", trailer.len()),
                    Err(_) => format!("{} bytes of data after the JPEG end-of-image marker", trailer.len()),
                });
            }
        }
        SourceFormat::Png => {
            let (chunks, trailing) = match png_chunks(bytes) { Ok(v) => v, Err(e) => return corrupt(e.to_string()) };
            for (k, (a, b)) in &chunks {
                let data = &bytes[*a..*b];
                let name = String::from_utf8_lossy(k).into_owned();
                match k {
                    b"IHDR" | b"PLTE" | b"IDAT" | b"IEND" | b"tRNS" | b"iCCP" | b"sRGB" | b"gAMA" | b"cHRM" | b"eXIf" => {}
                    b"acTL" | b"fcTL" | b"fdAT" => return keep("animated", "this is an animated PNG; a re-encode would keep only its first frame.".into(), vec!["animated PNG (APNG)".into()]),
                    // Physical density and pixel aspect are carried (`carry_density`).
                    b"pHYs" if data.len() == 9 => {}
                    // Text/time are optional metadata: listed only while preservation is on.
                    b"tEXt" | b"zTXt" | b"iTXt" | b"tIME" => if s.preserve_metadata { push_unique(&mut dropped, name) },
                    // sBIT, bKGD, sCAL, pCAL, oFFs, hIST, sPLT, cICP, dSIG and
                    // application chunks are not carried by the encoder.
                    _ => push_unique(&mut dropped, name),
                }
            }
            if trailing > 0 { push_unique(&mut dropped, format!("{trailing} bytes of data after the PNG IEND chunk")); }
        }
        SourceFormat::WebP => {
            let (chunks, trailing) = match webp_chunks(bytes) {
                Ok(c) => c,
                Err(OptError::Corrupt(m)) => return corrupt(m),
                Err(e) => return keep("unsupported_structure", format!("Auto cannot re-encode this WebP ({e})."), vec![e.to_string()]),
            };
            for (k, _) in &chunks {
                let name = String::from_utf8_lossy(k).trim_end().to_string();
                match k {
                    // Carried by the re-encode.
                    b"VP8 " | b"VP8L" | b"VP8X" | b"ALPH" | b"ICCP" | b"EXIF" => {}
                    b"ANIM" | b"ANMF" => return keep("animated", "this is an animated WebP; a re-encode would keep only one frame.".into(), vec!["animated WebP".into()]),
                    b"XMP " => if s.preserve_metadata { push_unique(&mut dropped, name) },
                    _ => push_unique(&mut dropped, name),
                }
            }
            if trailing > 0 { push_unique(&mut dropped, format!("{trailing} bytes of data after the WebP container")); }
        }
        _ => {}
    }
    Ok(Gate::Proceed(dropped))
}

/// One short line on the delivered result naming what the re-encode left out.
fn note_dropped(out: &mut Output, dropped: &[String]) {
    if !dropped.is_empty() { out.info.notes.push(format!("Left out of the new file: {}.", dropped.join("; "))); }
}

/// Chunk types with payload ranges, and the number of bytes after the container.
type Chunks = (Vec<([u8; 4], (usize, usize))>, usize);

/// Lenient PNG chunk walk for the re-encode gate: lengths and CRCs must be
/// valid up to IEND (otherwise `Corrupt`); chunk semantics are left to the
/// caller. Returns the chunk types with payload ranges, and the number of
/// bytes after IEND.
fn png_chunks(b: &[u8]) -> std::result::Result<Chunks, OptError> {
    let bad = |m: &str| OptError::Corrupt(format!("PNG: {m}"));
    if b.get(..8) != Some(&png::chunks::SIGNATURE[..]) { return Err(bad("missing signature")); }
    let mut p = 8usize;
    let mut out = Vec::new();
    loop {
        let h = b.get(p..p + 8).ok_or_else(|| bad("missing IEND"))?;
        let n = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as usize;
        let k: [u8; 4] = [h[4], h[5], h[6], h[7]];
        if !k.iter().all(u8::is_ascii_alphabetic) { return Err(bad("invalid chunk type")); }
        let end = (p + 8).checked_add(n).and_then(|e| e.checked_add(4)).filter(|&e| e <= b.len()).ok_or_else(|| bad("truncated chunk"))?;
        let data = &b[p + 8..end - 4];
        if png::chunks::crc32(&[&k, data]) != u32::from_be_bytes([b[end - 4], b[end - 3], b[end - 2], b[end - 1]]) { return Err(bad("chunk CRC mismatch")); }
        out.push((k, (p + 8, end - 4)));
        p = end;
        if &k == b"IEND" { return Ok((out, b.len() - p)); }
    }
}

/// Strict RIFF/WebP chunk walk: every chunk must fit, odd sizes are padded,
/// and the container must end exactly at the declared size. Returns the
/// chunk FourCCs and payload ranges, and the number of bytes after the
/// container.
fn webp_chunks(b: &[u8]) -> std::result::Result<Chunks, OptError> {
    if b.len() < 12 || &b[..4] != b"RIFF" || &b[8..12] != b"WEBP" { return Err(OptError::Corrupt("WebP: missing RIFF/WEBP header".into())); }
    let declared = u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as usize + 8;
    if declared > b.len() { return Err(OptError::Corrupt("WebP: truncated RIFF container".into())); }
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
    Ok((out, b.len() - declared))
}

struct Jfif { units: u8, x: u16, y: u16 }
/// Density fields of the first JFIF APP0 segment, if any.
fn jfif(b: &[u8]) -> Option<Jfif> {
    let (_, p) = jpeg::header_metadata(b)?.into_iter().find(|(m, p)| *m == 0xe0 && p.starts_with(b"JFIF\0") && p.len() >= 12)?;
    Some(Jfif { units: p[7], x: u16::from_be_bytes([p[8], p[9]]), y: u16::from_be_bytes([p[10], p[11]]) })
}
fn scale_density(d: u32, ratio: f64) -> u32 { ((f64::from(d) * ratio).round() as u32).max(1) }

/// Carry physical density and pixel aspect through a resize: densities scale
/// with the pixel count per edge, so the physical size stays the same, and
/// the axes swap when pixels were rotated by 90°.
fn carry_density(src: &[u8], format: SourceFormat, out: &mut Output, ratio: f64) -> Option<String> {
    let swap = (5..=8).contains(&orientation_of(src));
    match format {
        SourceFormat::Jpeg => {
            let j = jfif(src)?;
            if j.units == 0 && j.x == j.y { return None; }
            let (mut x, mut y) = (u32::from(j.x), u32::from(j.y));
            if swap { std::mem::swap(&mut x, &mut y); }
            let (nx, ny) = if j.units == 0 { (x, y) } else { (scale_density(x, ratio), scale_density(y, ratio)) };
            let (nx, ny) = (nx.min(65535) as u16, ny.min(65535) as u16);
            // Find the encoder's JFIF APP0 by walking real segment boundaries.
            let b = &mut out.bytes;
            let mut p = 2usize;
            while p + 4 <= b.len() && b[p] == 0xff && b[p + 1] != 0xda {
                let len = usize::from(u16::from_be_bytes([b[p + 2], b[p + 3]]));
                if b[p + 1] == 0xe0 && len >= 16 && b.get(p + 4..p + 9) == Some(b"JFIF\0") {
                    b[p + 11] = j.units;
                    b[p + 12..p + 14].copy_from_slice(&nx.to_be_bytes());
                    b[p + 14..p + 16].copy_from_slice(&ny.to_be_bytes());
                    return Some(if j.units == 0 { format!("JFIF pixel aspect {nx}:{ny} carried.") }
                        else { format!("JFIF density rescaled {}×{} → {nx}×{ny} per {} so the physical size is unchanged.", j.x, j.y, if j.units == 1 { "inch" } else { "cm" }) });
                }
                p += 2 + len;
            }
            None
        }
        SourceFormat::Png => {
            let (chunks, _) = png_chunks(src).ok()?;
            let (_, (a, b)) = chunks.into_iter().find(|(k, _)| k == b"pHYs")?;
            let p = &src[a..b];
            if p.len() != 9 { return None; }
            let unit = p[8];
            let (mut x, mut y) = (u32::from_be_bytes([p[0], p[1], p[2], p[3]]), u32::from_be_bytes([p[4], p[5], p[6], p[7]]));
            if swap { std::mem::swap(&mut x, &mut y); }
            let (nx, ny) = if unit == 1 { (scale_density(x, ratio), scale_density(y, ratio)) } else { (x, y) };
            let mut data = p.to_vec();
            data[0..4].copy_from_slice(&nx.to_be_bytes());
            data[4..8].copy_from_slice(&ny.to_be_bytes());
            // Insert right after IHDR (8-byte signature + 25-byte IHDR chunk).
            let mut chunk = Vec::new();
            png::chunks::write_chunk(&mut chunk, b"pHYs", &data);
            out.bytes.splice(33..33, chunk);
            Some(if unit == 1 { format!("pHYs density rescaled {x}×{y} → {nx}×{ny} pixels per metre.") } else { "pHYs pixel aspect ratio carried.".into() })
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
    let mut dropped = match container_gate(bytes, id, s)? {
        Gate::Retain(r) => {
            let why = r.info.notes.first().map(|n| n.trim_start_matches("Original retained: ").to_string()).unwrap_or_default();
            return Ok(with_note(base, format!("Guarded re-encode not attempted: {why}")));
        }
        Gate::Proceed(d) => d,
    };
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
        push_unique(&mut dropped, "JFIF physical density".into());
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
    note_dropped(&mut out, &dropped);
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
    let mut dropped = match container_gate(bytes, id, s)? { Gate::Retain(r) => return Ok(*r), Gate::Proceed(d) => d };
    // Pixels are physically rotated to upright, so orientation never depends
    // on metadata that may be omitted.
    let plan = photo::Plan { target, orient: true, intent: intent.code() };
    let mut out = match photo::transform(bytes, ext, s, &plan, progress, None) {
        Ok(o) => o,
        Err(e) => return transform_failed(bytes, id, intent, e),
    };
    if out.info.skipped {
        // No resized candidate passed every quality guard.
        let r = retained(bytes, id, intent, "quality_guards_failed",
            format!("no resized JPEG candidate passed every quality guard ({}).", out.info.notes.join(" ")), vec![]);
        return Ok(keep_attempt(r, out.info.photo_audit.take(), "no_candidate_passed", "original", bytes.len() as u64, None));
    }
    let ratio = f64::from(out.info.width.max(out.info.height)) / f64::from(id.width.max(id.height));
    if let Some(n) = carry_density(bytes, id.format, &mut out, ratio) { out.info.notes.push(n); }
    if id.format == SourceFormat::Jpeg && jfif(bytes).is_some_and(|j| j.units != 0) && !out.info.notes.iter().any(|n| n.starts_with("JFIF density")) {
        push_unique(&mut dropped, "JFIF physical density".into());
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
    note_dropped(&mut out, &dropped);
    Ok(out)
}

/// HEIF and TIFF are not broadly viewable and have no format-preserving
/// optimizer, so Auto converts them, as it did before format preservation:
/// HEIF to JPEG through the guarded quality search (PNG when transparent),
/// TIFF to lossless PNG. The selected maximum edge applies. A larger result
/// is kept (with a note), unlike the format-preserving paths: retaining the
/// source would defeat the conversion.
fn compatibility(bytes: &[u8], ext: &str, s: &Settings, id: &Identity, intent: Intent, progress: &mut dyn FnMut(&str)) -> Result<Output> {
    if id.format == SourceFormat::Gif && policy::gif_animated(bytes) {
        return Ok(retained(bytes, id, intent, "animated", "this is an animated GIF; a conversion would keep only its first frame. Choose an explicit output format to convert the first frame.".into(), vec!["animated GIF".into()]));
    }
    // HEIF may be lossy-coded and photographic: JPEG through the guarded
    // search (PNG when transparent). TIFF, GIF and BMP are converted losslessly.
    let target = if id.format == SourceFormat::Heif { "auto" } else { "png" };
    let plan = photo::Plan { target, orient: true, intent: intent.code() };
    let mut out = match photo::transform(bytes, ext, s, &plan, progress, None) {
        Ok(o) => o,
        Err(e) => return transform_failed(bytes, id, intent, e),
    };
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
        return photo::transform(bytes, ext, s, &plan, progress, reference).map_err(|e| e.to_string());
    }
    progress("Inspecting source structure");
    let mut format = policy::detect(bytes);
    if format == SourceFormat::Unknown && matches!(ext, "heic" | "heif" | "hif") && heic_rs::probe(bytes).is_ok() { format = SourceFormat::Heif; }
    if format == SourceFormat::Unknown { return Err("Unsupported still-image format.".into()); }
    let id = identify(bytes, format)?;
    // Routing is by content: a HEIF saved under another name is decoded as HEIF.
    let ext = if format == SourceFormat::Heif { "heic" } else { ext };
    // The comparison reference comes from the existing bounded decoder; it is a
    // display aid only and never used to verify optimization.
    if let Some(observer) = reference {
        progress("Building color-profiled source reference");
        if let Ok(png) = photo::reference_preview(bytes, ext, s) { observer(&png); }
    }
    if matches!(format, SourceFormat::Heif | SourceFormat::Tiff | SourceFormat::Gif | SourceFormat::Bmp) { return compatibility(bytes, ext, s, &id, intent, progress); }
    match intent {
        Intent::OptimizeExact => exact(bytes, &id, intent, s.preserve_metadata, progress),
        _ => adaptive(bytes, ext, s, &id, progress),
    }
}

#[cfg(test)]
mod tests;
