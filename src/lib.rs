//! All media parsing, decoding, encoding, quality checks and muxing run here.
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;
mod photo;
mod photo_opt;
mod gainmap;
mod video;
mod video_tone;

/// Release handshake: the UI and worker must match this compiled engine.
#[wasm_bindgen]
pub fn engine_revision() -> String {
    option_env!("MEDAFOLD_BUILD_ID").unwrap_or("development").to_owned()
}

pub type Result<T> = std::result::Result<T, String>;
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub photo_format: String, pub jpeg_quality: u8, pub photo_max_edge: u32,
    pub min_psnr: f64, pub preserve_metadata: bool,
    /// Legacy option retained for API compatibility; size no longer controls skipping.
    pub skip_larger: bool,
    pub allow_color_loss: bool, pub video_qp: u8, pub video_max_edge: u32,
    pub video_preset: String, pub video_bitrate: u32,
    /// Guard policy for lossy JPEG candidates: `strict`, `balanced` or `compact`.
    pub photo_fidelity: String,
    /// `floor`: the JPEG quality is a minimum. `adaptive`: it is the starting
    /// estimate of a search for the smallest file that passes the guards.
    pub jpeg_search: String,
    /// Auto: allow a guarded lossy re-encode of a JPEG that needs no resize.
    pub jpeg_reencode: bool,
}
impl Default for Settings {
    fn default() -> Self { Self { photo_format:"auto".into(), jpeg_quality:94,
        photo_max_edge:0, min_psnr:38.0, preserve_metadata:true, skip_larger:false,
        allow_color_loss:false, video_qp:20, video_max_edge:0,
        video_preset:"balanced".into(), video_bitrate:0,
        photo_fidelity:"strict".into(), jpeg_search:"floor".into(), jpeg_reencode:false } }
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    pub extension: String, pub width: u32, pub height:u32, pub notes:Vec<String>,
    pub psnr: Option<f64>, pub skipped: bool,
    pub metadata: Option<MetadataSummary>,
    /// Content of the original that the new file does not contain, as stable
    /// codes (`audio`: no audio left, `audio_partial`: some audio tracks left out,
    /// `video`: additional video tracks left out, `animation`, `images`). The UI never saves such a file
    /// automatically; the user reviews it first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub losses: Vec<String>,
    /// Additive photo optimization audit (absent for video).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub photo_audit: Option<PhotoAudit>,
}
/// How a photo result was produced and what was verified. Strings are stable
/// machine-readable codes; `limitations` holds human-readable caveats.
#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhotoAudit {
    /// `encoded` or `retained_original`.
    pub decision: String,
    pub reason_code: String,
    /// `optimize_exact`, `optimize_adaptive` or `explicit_transform`.
    pub intent: String,
    /// JPEG search mode of a guarded JPEG result (`floor` or `adaptive`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jpeg_search: Option<String>,
    pub method: String,
    /// `exact_samples`, `exact_coefficients`, `perceptual_checked`,
    /// `lossless_prepared` or `not_verified`.
    pub quality_kind: String,
    pub source_format: String,
    pub source_width: Option<u32>,
    pub source_height: Option<u32>,
    pub native_bit_depth: Option<u8>,
    pub actual_jpeg_quality: Option<u8>,
    /// Chroma sampling of a guarded JPEG result (`4:2:0`, `4:4:4`, or
    /// `grayscale`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jpeg_sampling: Option<String>,
    pub resized: bool,
    pub source_bytes: u64,
    pub accepted_bytes: Option<u64>,
    pub candidate_count: u32,
    pub trials: Vec<QualityTrial>,
    pub metrics: Option<photo_opt::quality::Metrics>,
    pub thresholds: Option<photo_opt::quality::Thresholds>,
    pub policy_version: Option<String>,
    /// The guarded JPEG search, also when its candidate was not used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search: Option<SearchReport>,
    pub metadata_status: String,
    pub limitations: Vec<String>,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QualityTrial {
    pub quality: u8,
    /// Size this candidate would be delivered at: after Huffman optimization
    /// for a candidate that passed, the encoder output for one that failed.
    pub bytes: u64,
    /// Encoder output before Huffman optimization.
    pub encoder_bytes: u64,
    pub passed: bool,
    pub psnr: Option<f64>,
    /// Mean linear-luma SSIM of the decoded candidate.
    pub ssim: f64,
    /// "all guards passed", or the first guard that rejected the candidate.
    pub detail: String,
    /// Chroma sampling of this candidate (`4:2:0`, `4:4:4` or `grayscale`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampling: Option<String>,
}
/// Everything the guarded JPEG search did, kept whether or not its result was
/// used: the requested limits, every trial, the best passing candidate and
/// why it was or was not delivered.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchReport {
    pub policy_version: String,
    pub jpeg_search: String,
    pub selected_quality: u8,
    pub start_quality: u8,
    pub quality_floor: u8,
    pub requested_min_psnr: f64,
    pub thresholds: photo_opt::quality::Thresholds,
    pub trials: Vec<QualityTrial>,
    pub best_quality: Option<u8>,
    pub best_bytes: Option<u64>,
    pub best_metrics: Option<photo_opt::quality::Metrics>,
    /// Chroma sampling of the best passing candidate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub best_sampling: Option<String>,
    /// `accepted`, `no_candidate_passed`, `not_smaller_than_source`,
    /// `below_minimum_gain` or `not_attempted`.
    pub outcome: String,
    /// Size the result had to beat (source or exact result), when there was one.
    pub baseline_bytes: Option<u64>,
    pub baseline: Option<String>,
    /// Saving over `baseline` a candidate must reach to replace it, in percent
    /// (same-size re-encode only).
    pub required_saving_pct: Option<f64>,
}
/// Embedded metadata audit. Values describe the actual output, not a promise
/// that every vendor-specific tag survived.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetadataSummary {
    pub capture_time: Option<String>,
    pub camera: Option<String>,
    pub exif: Option<String>,
    pub icc: Option<String>,
    pub xmp: Option<String>,
    pub gps: Option<String>,
    pub movie_created_unix: Option<i64>,
}
#[derive(Debug)]
pub struct Output { pub bytes:Vec<u8>, pub info:Info }
#[wasm_bindgen]
pub struct Conversion { output: Output }
#[wasm_bindgen]
impl Conversion {
    pub fn info(&self) -> std::result::Result<JsValue, JsValue> {
        serde_wasm_bindgen::to_value(&self.output.info).map_err(|e| JsValue::from_str(&e.to_string()))
    }
    pub fn take_bytes(&mut self) -> Vec<u8> { std::mem::take(&mut self.output.bytes) }
}
#[wasm_bindgen]
pub fn convert(bytes:&[u8], name:&str, config: JsValue) -> std::result::Result<Conversion,JsValue> {
    let s:Settings=serde_wasm_bindgen::from_value(config).map_err(|e|JsValue::from_str(&e.to_string()))?;
    convert_native(bytes,name,&s).map(|output| Conversion{output}).map_err(|e|JsValue::from_str(&e))
}
// Optional browser progress bridge. A failed observer never changes encoding.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = globalThis, js_name = medafoldReportProgress, catch)]
    fn report_worker_progress(stage: &str) -> std::result::Result<(), JsValue>;
    #[wasm_bindgen(js_namespace = globalThis, js_name = medafoldReportReference, catch)]
    fn report_worker_reference(bytes: &[u8]) -> std::result::Result<(), JsValue>;
    #[wasm_bindgen(js_namespace = globalThis, js_name = medafoldReportPanic, catch)]
    fn report_worker_panic(message: &str) -> std::result::Result<(), JsValue>;
}
/// The WASM allocator, remembering the size of a failed allocation (memory
/// could not grow) until the next allocation succeeds. Rust aborts right
/// after an allocation fails unless the caller handles it (`try_reserve`), so
/// after a trap a non-zero value means the last allocation failed: out of
/// memory is confirmed rather than inferred. One atomic load per allocation.
#[cfg(target_arch = "wasm32")]
static FAILED_ALLOCATION: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(target_arch = "wasm32")]
fn note_allocation(p: *mut u8, size: usize) -> *mut u8 {
    use std::sync::atomic::Ordering::Relaxed;
    if p.is_null() { FAILED_ALLOCATION.store(size.max(1), Relaxed); } else if FAILED_ALLOCATION.load(Relaxed) != 0 { FAILED_ALLOCATION.store(0, Relaxed); }
    p
}
/// Size in bytes of an allocation that failed and was not followed by a
/// successful one, or 0. Read by the worker after the engine traps.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub fn failed_allocation_bytes() -> f64 { FAILED_ALLOCATION.load(std::sync::atomic::Ordering::Relaxed) as f64 }
#[cfg(target_arch = "wasm32")]
struct ReportingAllocator;
#[cfg(target_arch = "wasm32")]
unsafe impl std::alloc::GlobalAlloc for ReportingAllocator {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 { note_allocation(unsafe { std::alloc::System.alloc(l) }, l.size()) }
    unsafe fn alloc_zeroed(&self, l: std::alloc::Layout) -> *mut u8 { note_allocation(unsafe { std::alloc::System.alloc_zeroed(l) }, l.size()) }
    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) { unsafe { std::alloc::System.dealloc(p, l) } }
    unsafe fn realloc(&self, p: *mut u8, l: std::alloc::Layout, n: usize) -> *mut u8 { note_allocation(unsafe { std::alloc::System.realloc(p, l, n) }, n) }
}
#[cfg(target_arch = "wasm32")]
#[global_allocator]
static ALLOCATOR: ReportingAllocator = ReportingAllocator;
/// With `panic = "abort"` a panic reaches the browser only as an
/// `unreachable` trap, the same trap a failed allocation ends in. The hook
/// hands the panic message to the worker first; the allocator reports
/// failed allocations, so the worker can tell the two apart.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(start)]
fn install_panic_reporter() {
    std::panic::set_hook(Box::new(|info| { let _ = report_worker_panic(&info.to_string()); }));
}

#[wasm_bindgen]
pub fn convert_with_progress(bytes: &[u8], name: &str, config: JsValue) -> std::result::Result<Conversion, JsValue> {
    convert_wasm_observed(bytes, name, config, false)
}
/// Emits the source reference from the SAME decode as the encoded result.
#[wasm_bindgen]
pub fn convert_with_reference(bytes: &[u8], name: &str, config: JsValue) -> std::result::Result<Conversion, JsValue> {
    convert_wasm_observed(bytes, name, config, true)
}
fn convert_wasm_observed(bytes: &[u8], name: &str, config: JsValue, include_reference: bool) -> std::result::Result<Conversion, JsValue> {
    let settings: Settings = serde_wasm_bindgen::from_value(config)
        .map_err(|e| JsValue::from_str(&e.to_string()))?;
    let mut progress = |stage: &str| {
        #[cfg(target_arch = "wasm32")]
        { let _ = report_worker_progress(stage); }
        #[cfg(not(target_arch = "wasm32"))]
        { let _ = stage; }
    };
    let mut reference = |data: &[u8]| {
        #[cfg(target_arch = "wasm32")]
        { let _ = report_worker_reference(data); }
        #[cfg(not(target_arch = "wasm32"))]
        { let _ = data; }
    };
    let observer: Option<&mut dyn FnMut(&[u8])> = if include_reference { Some(&mut reference) } else { None };
    convert_native_with_progress(bytes, name, &settings, &mut progress, observer)
        .map(|output| Conversion { output })
        .map_err(|e| JsValue::from_str(&e))
}
/// Render a bounded, color-profiled reference image for comparison.
#[wasm_bindgen]
pub fn preview_photo(bytes: &[u8], name: &str, config: JsValue) -> std::result::Result<Vec<u8>, JsValue> {
    let settings: Settings = serde_wasm_bindgen::from_value(config)
        .map_err(|e| JsValue::from_str(&e.to_string()))?;
    preview_photo_native(bytes, name, &settings).map_err(|e| JsValue::from_str(&e))
}
pub fn preview_photo_native(bytes: &[u8], name: &str, settings: &Settings) -> Result<Vec<u8>> {
    if bytes.is_empty() || bytes.len() > 350 * 1024 * 1024 {
        return Err("Empty file or above the 350 MiB safety limit.".into());
    }
    match media_type(bytes, name) {
        Media::Photo(ext) => photo::reference_preview(bytes, ext, settings),
        Media::Video(_) => Err("A source reference is rendered for photos only.".into()),
        Media::Unsupported(m) => Err(m),
    }
}
pub fn convert_native(bytes:&[u8],name:&str,s:&Settings) -> Result<Output> {
    convert_native_with_progress(bytes, name, s, &mut |_| {}, None)
}
fn convert_native_with_progress(bytes: &[u8], name: &str, s: &Settings, progress: &mut dyn FnMut(&str), reference: Option<&mut dyn FnMut(&[u8])>) -> Result<Output> {
    if bytes.is_empty() || bytes.len()>350*1024*1024 { return Err("Empty file or above the 350 MiB safety limit.".into()); }
    if !(1..=100).contains(&s.jpeg_quality) || !s.min_psnr.is_finite() || !(0.0..=60.0).contains(&s.min_psnr) || s.video_qp>51 || s.photo_max_edge>12000 || s.video_max_edge>4096 || s.video_bitrate>100_000_000
        || photo_opt::quality::Fidelity::parse(&s.photo_fidelity).is_none() || photo_opt::search::Mode::parse(&s.jpeg_search).is_none() {return Err("Invalid processing settings.".into());}
    match media_type(bytes, name) {
        Media::Video(ext) => { progress("Encoding video"); video::convert(bytes,ext,s) }
        Media::Photo(ext) => photo::convert_with_progress(bytes,ext,s,progress,reference),
        Media::Unsupported(m) => Err(m),
    }
}
/// What a file is, decided from its content; the canonical extension routes
/// it. The name's extension is only a fallback for content without a
/// recognizable signature, so a HEIC saved as `.jpg`, a JPEG saved as
/// `.png`, a movie saved without an extension or a `.jfif` file all work.
#[derive(Debug, PartialEq)]
pub(crate) enum Media { Photo(&'static str), Video(&'static str), Unsupported(String) }
pub(crate) fn media_type(bytes:&[u8],name:&str)->Media{ media_type_in(bytes,bytes.len(),name) }
/// Bytes the browser reads to classify a file before any conversion: enough
/// for every signature and `ftyp` brand list that `media_type` inspects.
pub const CLASSIFY_HEAD_BYTES: usize = 4096;
/// Content classification for the browser, from the first bytes of a file
/// and its total size: `photo`, `video`, or `unsupported:` and the reason.
/// It is the same decision `convert` makes, so the UI never guesses from the
/// file name.
#[wasm_bindgen]
pub fn media_kind(head:&[u8],total:f64,name:&str)->String{
    let total=if total.is_finite()&&total>=0.0{total as usize}else{head.len()};
    match media_type_in(head,total.max(head.len()),name) {
        Media::Photo(_)=>"photo".into(),
        Media::Video(_)=>"video".into(),
        Media::Unsupported(m)=>format!("unsupported:{m}"),
    }
}
#[wasm_bindgen]
pub fn classify_head_bytes()->usize{CLASSIFY_HEAD_BYTES}
fn media_type_in(bytes:&[u8],total:usize,name:&str)->Media{
    use photo_opt::policy::{detect,detect_movie_in,describe_unsupported,SourceFormat};
    match detect(bytes) {
        SourceFormat::Unknown => {}
        f => return Media::Photo(f.ext()),
    }
    if let Some(v)=detect_movie_in(bytes,total) { return Media::Video(v); }
    if let Some(kind)=describe_unsupported(bytes) {
        return Media::Unsupported(format!("{kind} files are not supported in this release. Supported: JPEG, PNG, WebP, HEIC/HEIF, TIFF, GIF and BMP photos, and H.264/HEVC MP4/MOV videos."));
    }
    // No recognizable signature: the name decides (e.g. a HEIF variant the
    // decoder still reads, or a QuickTime file with an unusual first box).
    let ext=name.rsplit_once('.').map(|(_,e)|e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "mp4"|"m4v"|"3gp"|"3g2" => Media::Video("mp4"),
        "mov"|"qt" => Media::Video("mov"),
        "heic"|"heif"|"hif"|"heics"|"heifs" => Media::Photo("heic"),
        _ => Media::Unsupported("Unrecognized file content: not a supported photo (JPEG, PNG, WebP, HEIC/HEIF, TIFF, GIF, BMP) or video (H.264/HEVC MP4/MOV). The file may be damaged or in another format.".into()),
    }
}
/// The encoder kernels Medafold maintains in its vendored encoder, compiled
/// here too so `cargo test --lib` checks them against the upstream reference.
#[cfg(test)]
#[path = "../vendor/rusty_h264-encoder/src/medafold_kernels.rs"]
#[allow(dead_code)]
mod vendored_kernels;
#[cfg(test)]
mod routing_tests {
    use super::*;
    #[test]
    fn content_decides_over_the_file_name() {
        assert_eq!(media_type(b"\xff\xd8\xff\xe0....", "photo.png"), Media::Photo("jpg"));
        assert_eq!(media_type(b"\xff\xd8\xff\xe0....", "IMG_0001"), Media::Photo("jpg"));
        assert_eq!(media_type(b"\xff\xd8\xff\xe0....", "scan.JFIF"), Media::Photo("jpg"));
        assert_eq!(media_type(b"\0\0\0\x18ftypheic\0\0\0\0mif1heic", "IMG_0001.JPG"), Media::Photo("heic"));
        assert_eq!(media_type(b"\0\0\0\x14ftypqt  \0\0\0\0qt  ", "clip.mp4"), Media::Video("mov"));
        assert_eq!(media_type(b"\0\0\0\x18ftypisom\0\0\x02\0isomavc1", "clip"), Media::Video("mp4"));
        assert_eq!(media_type(b"GIF89a\x01\0\x01\0\0\0\0;", "a.gif"), Media::Photo("gif"));
        assert!(matches!(media_type(b"\0\0\0\x18ftypavif\0\0\0\0mif1avif", "a.heic"), Media::Unsupported(m) if m.starts_with("AVIF")));
        assert_eq!(media_type(b"????????", "a.HEIF"), Media::Photo("heic"));
        assert!(matches!(media_type(b"????????", "a.txt"), Media::Unsupported(_)));
        // The browser classifies from the first bytes and the file size.
        assert_eq!(media_kind(b"\0\0\0\x18ftypisom\0\0\x02\0isomavc1", 9e6, "clip"), "video");
        assert_eq!(media_kind(b"\xff\xd8\xff\xe0....", 9e6, "photo.mp4"), "photo");
        // QuickTime without ftyp: a leading box larger than the head read.
        let mut mov = 0x0010_0000u32.to_be_bytes().to_vec(); mov.extend(b"moov"); mov.resize(64, 0);
        assert_eq!(media_kind(&mov, 9e6, "old"), "video");
        assert!(media_kind(b"\0\0\0\x18ftypavif\0\0\0\0mif1avif", 1e5, "a.heic").starts_with("unsupported:AVIF"));
    }
}
pub(crate) fn dimensions(w:u32,h:u32,edge:u32)->(u32,u32) {
    if edge==0 || w.max(h)<=edge { (w,h) } else {
        let f=edge as f64/w.max(h) as f64;
        (((w as f64*f).round() as u32).max(1),((h as f64*f).round() as u32).max(1))
    }
}

/// Benchmark/calibration hook; the application never calls it. Encodes 8-bit
/// RGB pixels with the production JPEG encoder at quality `q` and chroma
/// `sampling` (`444`, `422` or `420`), decodes the result with the
/// independent decoder and returns the size after Huffman optimization (what
/// the search would write), the fidelity metrics (JSON) and each policy's
/// verdict ("pass" or the first failing guard), evaluated without a PSNR limit.
#[doc(hidden)]
pub type CalibrationRow = (u64, String, Vec<(String, String)>);
#[doc(hidden)]
pub fn calibration_jpeg_metrics(rgb: &[u8], w: u32, h: u32, q: u8, sampling: &str) -> Result<CalibrationRow> {
    use photo_opt::quality::{check, evaluate, Fidelity, Image};
    let out = calibration_jpeg(rgb, w, h, q, sampling)?;
    let back = image::load_from_memory(&out).map_err(|e| e.to_string())?.to_rgb8().into_raw();
    let a = Image { width: w as usize, height: h as usize, channels: 3, data: rgb };
    let b = Image { width: w as usize, height: h as usize, channels: 3, data: &back };
    let m = evaluate(&a, &b)?;
    let verdicts = ["strict", "balanced", "compact"].iter().map(|p| {
        let t = Fidelity::parse(p).unwrap().thresholds(0.0);
        (p.to_string(), check(&m, &t).err().unwrap_or_else(|| "pass".into()))
    }).collect();
    let size = photo_opt::jpeg::optimize(&out).map_or(out.len(), |o| o.bytes.len());
    Ok((size as u64, serde_json::to_string(&m).map_err(|e| e.to_string())?, verdicts))
}
/// Calibration hook: the in-house encoder's candidate for 8-bit RGB pixels at
/// quality `q` and chroma `sampling` (`444`, `422` or `420`), standard tables.
#[doc(hidden)]
pub fn calibration_jpeg(rgb: &[u8], w: u32, h: u32, q: u8, sampling: &str) -> Result<Vec<u8>> {
    use photo_opt::jpeg::encoder::{encode, Meta, Sampling};
    let sampling = match sampling { "444" => Sampling::S444, "422" => Sampling::S422, "420" => Sampling::S420, _ => return Err("sampling must be 444, 422 or 420".into()) };
    encode(rgb, w, h, 3, q, sampling, &Meta::default())
}
