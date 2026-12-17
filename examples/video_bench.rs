//! Test-only video benchmark (not part of the web build).
//!
//!   cargo run --release --example video_bench -- INPUT OUTPUT PRESET QP
//!
//! Converts INPUT with the given preset and QP through the production path and
//! prints one CSV line: `input,preset,qp,seconds,bytes`.
use medafold::{convert_native, Settings};
use std::{env, fs, time::Instant};

fn main() {
    let a: Vec<String> = env::args().collect();
    if a.len() < 5 { eprintln!("usage: video_bench INPUT OUTPUT PRESET QP"); std::process::exit(2); }
    let input = fs::read(&a[1]).expect("read input");
    let s = Settings { video_preset: a[3].clone(), video_qp: a[4].parse().expect("qp"), ..Settings::default() };
    let t = Instant::now();
    match convert_native(&input, &a[1], &s) {
        Ok(out) => {
            let secs = t.elapsed().as_secs_f64();
            fs::write(&a[2], &out.bytes).expect("write output");
            println!("{},{},{},{:.3},{}", a[1], a[3], a[4], secs, out.bytes.len());
        }
        Err(e) => { eprintln!("refused: {e}"); std::process::exit(1); }
    }
}
