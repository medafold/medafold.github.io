//! Guard calibration sweep (test-only tooling).
//!
//!   cargo run --release --example guard_calibration -- MANIFEST.csv OUT.csv [q,q,...] [444,420,...]
//!
//! MANIFEST.csv: `id,category,path` (header line). Each image is decoded to
//! 8-bit RGB, encoded with the production JPEG encoder at every listed quality
//! and chroma sampling (default 444 and 420), decoded independently and
//! compared. One CSV row per image, sampling and quality with every fidelity
//! metric and each policy's verdict (without a PSNR limit), plus the search's
//! content class for the image (`photo` or `graphic`, and the flat-pair share).
use std::io::Write;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 { eprintln!("usage: guard_calibration MANIFEST.csv OUT.csv [q,q,...] [444,422,420]"); std::process::exit(2); }
    let qs: Vec<u8> = a.get(3).map(|s| s.split(',').map(|v| v.parse().unwrap()).collect())
        .unwrap_or_else(|| vec![30, 40, 50, 55, 60, 65, 70, 75, 80, 85, 88, 90, 92, 94, 96, 98, 100]);
    let samplings: Vec<String> = a.get(4).map(|s| s.split(',').map(str::to_string).collect()).unwrap_or_else(|| vec!["444".into(), "420".into()]);
    let manifest = std::fs::read_to_string(&a[1]).unwrap();
    let mut out = std::fs::File::create(&a[2]).unwrap();
    let keys = ["psnr", "ssimMean", "worstTileSsim", "tileSsimP1", "p99Error", "maxError", "worstTileRmse", "tileRmseP99", "edgeError", "worstTileEdgeError", "tileEdgeErrorP99", "smoothRmse", "smoothRmseP99", "smoothBlocking"];
    writeln!(out, "id,category,content,flat_permille,width,height,sampling,quality,bytes,bpp,{},strict,balanced,compact", keys.join(",")).unwrap();
    for line in manifest.lines().skip(1) {
        let f: Vec<&str> = line.splitn(3, ',').collect();
        let im = image::open(f[2]).unwrap().to_rgb8();
        let (w, h) = im.dimensions();
        let (class, flat) = medafold::calibration_content(im.as_raw(), w, h);
        for sampling in &samplings { for &q in &qs {
            let (bytes, json, verdicts) = medafold::calibration_jpeg_metrics(im.as_raw(), w, h, q, sampling).unwrap();
            let m: serde_json::Value = serde_json::from_str(&json).unwrap();
            let vals: Vec<String> = keys.iter().map(|k| match &m[*k] { serde_json::Value::Null => String::new(), v => v.to_string() }).collect();
            let v: Vec<String> = verdicts.iter().map(|(_, v)| format!("\"{}\"", v.replace('"', "'"))).collect();
            writeln!(out, "{},{},{class},{flat},{w},{h},{sampling},{q},{bytes},{:.4},{},{}", f[0], f[1], bytes as f64 * 8.0 / f64::from(w * h), vals.join(","), v.join(",")).unwrap();
        } }
        eprintln!("{}", f[0]);
    }
}
