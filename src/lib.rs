//! All media parsing, decoding, encoding, quality checks and muxing run here.
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;
mod photo;
mod photo_opt;
mod gainmap;
mod video;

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
}
impl Default for Settings {
    fn default() -> Self { Self { photo_format:"auto".into(), jpeg_quality:94,
        photo_max_edge:0, min_psnr:38.0, preserve_metadata:true, skip_larger:false,
        allow_color_loss:false, video_qp:20, video_max_edge:0,
        video_preset:"balanced".into(), video_bitrate:0 } }
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    pub extension: String, pub width: u32, pub height:u32, pub notes:Vec<String>,
    pub psnr: Option<f64>, pub skipped: bool,
    pub metadata: Option<MetadataSummary>,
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
    pub method: String,
    /// `exact_samples`, `exact_coefficients`, `perceptual_checked`,
    /// `lossless_prepared` or `not_verified`.
    pub quality_kind: String,
    pub source_format: String,
    pub source_width: Option<u32>,
    pub source_height: Option<u32>,
    pub native_bit_depth: Option<u8>,
    pub actual_jpeg_quality: Option<u8>,
    pub resized: bool,
    pub source_bytes: u64,
    pub accepted_bytes: Option<u64>,
    pub candidate_count: u32,
    pub trials: Vec<QualityTrial>,
    pub metrics: Option<photo_opt::quality::Metrics>,
    pub thresholds: Option<photo_opt::quality::Thresholds>,
    pub policy_version: Option<String>,
    pub metadata_status: String,
    pub limitations: Vec<String>,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QualityTrial { pub quality: u8, pub bytes: u64, pub passed: bool, pub detail: String }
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
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    photo::reference_preview(bytes, &ext, settings)
}
pub fn convert_native(bytes:&[u8],name:&str,s:&Settings) -> Result<Output> {
    convert_native_with_progress(bytes, name, s, &mut |_| {}, None)
}
fn convert_native_with_progress(bytes: &[u8], name: &str, s: &Settings, progress: &mut dyn FnMut(&str), reference: Option<&mut dyn FnMut(&[u8])>) -> Result<Output> {
    if bytes.is_empty() || bytes.len()>350*1024*1024 { return Err("Empty file or above the 350 MiB safety limit.".into()); }
    if !(1..=100).contains(&s.jpeg_quality) || !s.min_psnr.is_finite() || !(0.0..=60.0).contains(&s.min_psnr) || s.video_qp>51 || s.photo_max_edge>12000 || s.video_max_edge>4096 || s.video_bitrate>100_000_000 {return Err("Invalid processing settings.".into());}
    let ext=name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if matches!(ext.as_str(),"mp4"|"mov"|"m4v") { progress("Encoding video"); video::convert(bytes,&ext,s) }
    else { photo::convert_with_progress(bytes,&ext,s,progress,reference) }
}
pub(crate) fn dimensions(w:u32,h:u32,edge:u32)->(u32,u32) {
    if edge==0 || w.max(h)<=edge { (w,h) } else {
        let f=edge as f64/w.max(h) as f64;
        (((w as f64*f).round() as u32).max(1),((h as f64*f).round() as u32).max(1))
    }
}
