//! Engineering-detail retention sweep (test-only tooling).
//!
//!   cargo run --release --example detail_retention -- MANIFEST.csv OUT.csv [q,q,...] [444,420,...]
//!
//! MANIFEST.csv (from tests/bench/gen_detail.py): `id,kind,with,without,x0,y0,x1,y1`.
//! For every quality and chroma sampling (default 444 and 420) both images are
//! encoded with the production JPEG encoder and decoded independently. Inside the feature's box, with D = with − without
//! (original) and D' the same for the decoded pair, retention = Σ D·D' / Σ D·D:
//! 1.0 means the feature's difference survives unchanged, 0.5 half its
//! contrast, 0 that it vanished. Each policy's verdict on the image WITH the
//! feature (including the preset PSNR: Strict 38 dB, Balanced 35, Compact 30)
//! shows which quality that policy would accept.
use std::io::Write;

fn decode_rgb(b: &[u8]) -> Vec<u8> { image::load_from_memory(b).unwrap().to_rgb8().into_raw() }

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 { eprintln!("usage: detail_retention MANIFEST.csv OUT.csv [q,q,...] [444,422,420]"); std::process::exit(2); }
    let qs: Vec<u8> = a.get(3).map(|s| s.split(',').map(|v| v.parse().unwrap()).collect())
        .unwrap_or_else(|| vec![40, 50, 60, 65, 70, 75, 80, 85, 88, 90, 92, 94, 96, 98, 100]);
    let samplings: Vec<String> = a.get(4).map(|s| s.split(',').map(str::to_string).collect()).unwrap_or_else(|| vec!["444".into(), "420".into()]);
    let manifest = std::fs::read_to_string(&a[1]).unwrap();
    let mut out = std::fs::File::create(&a[2]).unwrap();
    writeln!(out, "id,kind,sampling,quality,bytes,psnr,retention,detail_loss,dark_detail_loss,strict,balanced,compact").unwrap();
    for line in manifest.lines().skip(1) {
        let f: Vec<&str> = line.split(',').collect();
        let with = image::open(f[2]).unwrap().to_rgb8();
        let without = image::open(f[3]).unwrap().to_rgb8();
        let (w, h) = with.dimensions();
        let bx: Vec<u32> = f[4..8].iter().map(|v| v.parse().unwrap()).collect();
        let diff = |p: &[u8], q: &[u8]| -> Vec<f64> {
            let mut d = Vec::new();
            for y in bx[1]..bx[3] { for x in bx[0]..bx[2] { for c in 0..3 {
                let i = ((y * w + x) * 3 + c) as usize;
                d.push(f64::from(p[i]) - f64::from(q[i]));
            } } }
            d
        };
        let d0 = diff(with.as_raw(), without.as_raw());
        let energy: f64 = d0.iter().map(|v| v * v).sum();
        for sampling in &samplings { for &q in &qs {
            let (bytes, json, verdicts) = medafold::calibration_jpeg_metrics(with.as_raw(), w, h, q, sampling).unwrap();
            let m: serde_json::Value = serde_json::from_str(&json).unwrap();
            let psnr = m["psnr"].as_f64().unwrap_or(99.0);
            let opt = |k: &str| m[k].as_f64().map_or(String::new(), |v| format!("{v:.3}"));
            let (dl, ddl) = (opt("detailLoss"), opt("darkDetailLoss"));
            let enc = |im: &image::RgbImage| decode_rgb(&medafold::calibration_jpeg(im.as_raw(), w, h, q, sampling).unwrap());
            let (dw, dwo) = (enc(&with), enc(&without));
            let d1 = diff(&dw, &dwo);
            let retention = d0.iter().zip(&d1).map(|(a, b)| a * b).sum::<f64>() / energy;
            let min_psnr = [38.0, 35.0, 30.0];
            let v: Vec<String> = verdicts.iter().zip(min_psnr).map(|((_, v), p)| {
                if v != "pass" { "fail".into() } else if psnr < p { "fail".into() } else { "pass".into() }
            }).collect();
            writeln!(out, "{},{},{sampling},{q},{bytes},{psnr:.2},{retention:.3},{dl},{ddl},{}", f[0], f[1], v.join(",")).unwrap();
        } }
        eprintln!("{}", f[0]);
    }
}
