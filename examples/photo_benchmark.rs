//! Test-only photo benchmark runner (not part of the web build).
//!
//!   cargo run --release --example photo_benchmark -- MANIFEST.csv OUT_PREFIX [detail,balanced,small,balanced-original,balanced-pr2,small-pr2,jpg,jpg-balanced,jpg-small]
//!
//! MANIFEST.csv rows: `id,category,path` (header optional, `#` comments).
//! Each file/profile is measured in a child process so peak RSS (VmHWM,
//! Linux only) is per conversion: 1 warm-up + 3 measured runs; the reported
//! elapsed time is the median of the measured runs. Writes OUT_PREFIX.csv and
//! OUT_PREFIX.jsonl. Classification comes from the manifest and the decoded
//! content, never from the file name. Outputs are decoded independently with
//! the `image` crate (exact rows: decoded samples must be identical).
use image::GenericImageView;
use medafold::{convert_native, Settings};
use std::{env, fs, io::Write, process::Command, time::Instant};

const COLUMNS: &str = "id,category,source_sha256,source_format,source_dimensions,bit_depth,source_bytes,original_or_prepared_reference,settings,intent,engine_revision,method,decision,reason_code,output_format,output_dimensions,emitted_bytes,output_sha256,effective_retained_bytes,savings_pct,exact_native_samples,exact_coefficients,alpha_equal,metadata_status,actual_jpeg_quality,jpeg_sampling,jpeg_content,psnr_db,ssim_mean,worst_tile_ssim,p99_rgb_error,worst_tile_rmse,max_rgb_error,edge_error,gradient_error,trial_count,elapsed_ms,elapsed_min_ms,peak_memory_bytes,independent_decode_ok,notes,platform,build_profile";

fn settings(profile: &str) -> Settings {
    let d = Settings::default();
    match profile {
        "detail" => d,
        // Current web presets.
        "balanced" => Settings { jpeg_quality: 85, photo_max_edge: 2560, min_psnr: 35.0, photo_fidelity: "balanced".into(), jpeg_search: "adaptive".into(), jpeg_reencode: true, ..d },
        "small" => Settings { jpeg_quality: 75, photo_max_edge: 1920, min_psnr: 30.0, photo_fidelity: "compact".into(), jpeg_search: "adaptive".into(), jpeg_reencode: true, ..d },
        // Balanced without a size limit: worst-case same-size re-encode cost.
        "balanced-original" => Settings { jpeg_quality: 85, photo_max_edge: 0, min_psnr: 35.0, photo_fidelity: "balanced".into(), jpeg_search: "adaptive".into(), jpeg_reencode: true, ..d },
        // Presets before guarded re-encoding, for comparison.
        "balanced-pr2" => Settings { jpeg_quality: 90, photo_max_edge: 2560, min_psnr: 35.0, ..d },
        "small-pr2" => Settings { jpeg_quality: 84, photo_max_edge: 1920, min_psnr: 30.0, ..d },
        "jpg" => Settings { photo_format: "jpg".into(), ..d },
        // Explicit JPEG output through the Balanced / Compact guarded search at
        // the original size (calibration images: exercises sampling choice).
        "jpg-balanced" => Settings { photo_format: "jpg".into(), jpeg_quality: 85, min_psnr: 35.0, photo_fidelity: "balanced".into(), jpeg_search: "adaptive".into(), ..d },
        "jpg-small" => Settings { photo_format: "jpg".into(), jpeg_quality: 75, min_psnr: 30.0, photo_fidelity: "compact".into(), jpeg_search: "adaptive".into(), ..d },
        _ => panic!("unknown profile {profile}"),
    }
}

fn hex(b: &[u8]) -> String { b.iter().map(|x| format!("{x:02x}")).collect() }
fn sha256(data: &[u8]) -> String {
    // Small self-contained SHA-256 for the report (test tooling only).
    let k: [u32; 64] = [0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2];
    let mut h: [u32; 8] = [0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19];
    let mut m = data.to_vec(); m.push(0x80);
    while m.len() % 64 != 56 { m.push(0); }
    m.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for c in m.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 { w[i] = u32::from_be_bytes([c[4*i], c[4*i+1], c[4*i+2], c[4*i+3]]); }
        for i in 16..64 { let s0 = w[i-15].rotate_right(7) ^ w[i-15].rotate_right(18) ^ (w[i-15] >> 3); let s1 = w[i-2].rotate_right(17) ^ w[i-2].rotate_right(19) ^ (w[i-2] >> 10); w[i] = w[i-16].wrapping_add(s0).wrapping_add(w[i-7]).wrapping_add(s1); }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(k[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 { h[i] = h[i].wrapping_add(v[i]); }
    }
    hex(&h.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<_>>())
}

fn peak_rss() -> Option<u64> {
    let s = fs::read_to_string("/proc/self/status").ok()?;
    let l = s.lines().find(|l| l.starts_with("VmHWM:"))?;
    l.split_whitespace().nth(1)?.parse::<u64>().ok().map(|k| k * 1024)
}

fn csv(v: &serde_json::Value) -> String {
    let s = match v { serde_json::Value::Null => String::new(), serde_json::Value::String(s) => s.clone(), o => o.to_string() };
    if s.contains([',', '"', '\n']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

/// Child mode: convert one file with one profile and print one JSON object.
fn one(id: &str, category: &str, path: &str, profile: &str) {
    let src = fs::read(path).expect("read source");
    let s = settings(profile);
    let name = format!("input.{}", match medafold_detect(&src) { Some(e) => e, None => "bin" });
    let _ = convert_native(&src, &name, &s); // warm-up
    let mut times = Vec::new();
    let mut last = None;
    for _ in 0..3 {
        let t = Instant::now();
        let r = convert_native(&src, &name, &s);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
        last = Some(r);
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let decoded_src = image::load_from_memory(&src).ok();
    let (sw, sh) = decoded_src.as_ref().map(|d| d.dimensions()).unwrap_or((0, 0));
    let mut row = serde_json::json!({
        "id": id, "category": category, "source_sha256": sha256(&src), "source_bytes": src.len(),
        "source_dimensions": format!("{sw}x{sh}"), "settings": profile,
        "original_or_prepared_reference": if s.photo_max_edge == 0 { "original" } else { "prepared (resized)" },
        "engine_revision": medafold::engine_revision(), "elapsed_ms": (times[1] * 10.0).round() / 10.0,
        "elapsed_min_ms": (times[0] * 10.0).round() / 10.0,
        "platform": format!("{}-{}", env::consts::OS, env::consts::ARCH),
        "build_profile": if cfg!(debug_assertions) { "debug" } else { "release" },
    });
    let r = row.as_object_mut().unwrap();
    match last.unwrap() {
        Err(e) => { r.insert("decision".into(), "error".into()); r.insert("notes".into(), e.into()); }
        Ok(out) => {
            let info = &out.info;
            let a = info.photo_audit.as_ref();
            let audit = a.map(|a| serde_json::to_value(a).unwrap()).unwrap_or_default();
            let g = |k: &str| audit.get(k).cloned().unwrap_or(serde_json::Value::Null);
            let m = audit.get("metrics").cloned().unwrap_or(serde_json::Value::Null);
            let gm = |k: &str| m.get(k).cloned().unwrap_or(serde_json::Value::Null);
            let effective = if info.skipped { src.len() } else { out.bytes.len() };
            for (k, v) in [("source_format", g("sourceFormat")), ("bit_depth", g("nativeBitDepth")), ("intent", g("intent")),
                ("method", g("method")), ("decision", g("decision")), ("reason_code", g("reasonCode")), ("metadata_status", g("metadataStatus")),
                ("actual_jpeg_quality", g("actualJpegQuality")), ("jpeg_sampling", g("jpegSampling")), ("jpeg_content", g("jpegContent")), ("psnr_db", gm("psnr")), ("ssim_mean", gm("ssimMean")),
                ("worst_tile_ssim", gm("worstTileSsim")), ("p99_rgb_error", gm("p99Error")), ("worst_tile_rmse", gm("worstTileRmse")),
                ("max_rgb_error", gm("maxError")), ("edge_error", gm("edgeError")), ("gradient_error", gm("smoothRmse")),
                ("trial_count", audit.get("trials").and_then(|t| t.as_array()).map(|t| t.len().into()).unwrap_or(0.into()))] { r.insert(k.into(), v); }
            r.insert("output_format".into(), if info.skipped { "(original retained)".into() } else { info.extension.clone().into() });
            r.insert("output_dimensions".into(), format!("{}x{}", info.width, info.height).into());
            r.insert("emitted_bytes".into(), out.bytes.len().into());
            r.insert("output_sha256".into(), if info.skipped { serde_json::Value::Null } else { sha256(&out.bytes).into() });
            r.insert("effective_retained_bytes".into(), effective.into());
            r.insert("savings_pct".into(), ((10000.0 * (1.0 - effective as f64 / src.len() as f64)).round() / 100.0).into());
            let kind = g("qualityKind");
            r.insert("exact_native_samples".into(), (kind == "exact_samples").into());
            r.insert("exact_coefficients".into(), (kind == "exact_coefficients").into());
            // Independent check of the emitted bytes.
            if !info.skipped {
                let dec = image::load_from_memory(&out.bytes);
                r.insert("independent_decode_ok".into(), match (&dec, kind.as_str()) {
                    (Ok(o), Some("exact_samples" | "exact_coefficients")) => decoded_src.as_ref().map(|s| s.as_bytes() == o.as_bytes() && s.color() == o.color() && s.dimensions() == o.dimensions()).unwrap_or(false).into(),
                    (Ok(o), _) => (o.dimensions() == (info.width, info.height)).into(),
                    (Err(_), _) => false.into(),
                });
                if let (Ok(o), Some(s)) = (&dec, decoded_src.as_ref()) {
                    if s.color().has_alpha() && s.dimensions() == o.dimensions() {
                        r.insert("alpha_equal".into(), (s.to_rgba16().pixels().zip(o.to_rgba16().pixels()).all(|(a, b)| a[3] == b[3])).into());
                    }
                }
            }
            r.insert("notes".into(), info.notes.join(" | ").into());
        }
    }
    r.insert("peak_memory_bytes".into(), peak_rss().map(Into::into).unwrap_or(serde_json::Value::Null));
    println!("{}", serde_json::to_string(&row).unwrap());
}

fn medafold_detect(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0xff, 0xd8, 0xff]) { Some("jpg") }
    else if b.starts_with(b"\x89PNG") { Some("png") }
    else if b.len() > 12 && &b[8..12] == b"WEBP" { Some("webp") }
    else if b.starts_with(b"II*\0") || b.starts_with(b"MM\0*") { Some("tiff") }
    else if b.len() > 12 && &b[4..8] == b"ftyp" { Some("heic") }
    else { None }
}

fn main() {
    let a: Vec<String> = env::args().collect();
    if a.get(1).map(String::as_str) == Some("--one") { return one(&a[2], &a[3], &a[4], &a[5]); }
    if a.len() < 3 { eprintln!("usage: photo_benchmark MANIFEST.csv OUT_PREFIX [profiles]"); std::process::exit(2); }
    let profiles: Vec<String> = a.get(3).map(|p| p.split(',').map(String::from).collect()).unwrap_or_else(|| vec!["detail".into(), "balanced".into()]);
    let manifest = fs::read_to_string(&a[1]).expect("manifest");
    let exe = env::current_exe().unwrap();
    let mut c = fs::File::create(format!("{}.csv", a[2])).unwrap();
    let mut j = fs::File::create(format!("{}.jsonl", a[2])).unwrap();
    writeln!(c, "{COLUMNS}").unwrap();
    for line in manifest.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#') && !l.starts_with("id,")) {
        let f: Vec<&str> = line.splitn(3, ',').collect();
        for p in &profiles {
            let out = Command::new(&exe).args(["--one", f[0], f[1], f[2], p]).output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            let row: serde_json::Value = serde_json::from_str(text.trim()).unwrap_or_else(|_| serde_json::json!({"id": f[0], "category": f[1], "settings": p, "decision": "crashed", "notes": String::from_utf8_lossy(&out.stderr).chars().take(300).collect::<String>()}));
            writeln!(j, "{row}").unwrap();
            writeln!(c, "{}", COLUMNS.split(',').map(|k| csv(row.get(k).unwrap_or(&serde_json::Value::Null))).collect::<Vec<_>>().join(",")).unwrap();
            eprintln!("{} {} {} -> {}", f[0], p, row["source_bytes"], row["effective_retained_bytes"]);
        }
    }
}
