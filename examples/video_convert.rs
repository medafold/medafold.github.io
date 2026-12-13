//! Test-only video conversion runner (not part of the web build).
//!
//!   cargo run --release --example video_convert -- INPUT.mov OUTPUT.mp4 [allow-color-loss]
//!
//! Runs the production video path natively and prints the Info notes, so
//! real camera clips (iPhone MOV, Android MP4) can be checked without a browser.
use medafold::{convert_native, Settings};
use std::{env, fs, time::Instant};

fn main() {
    let a: Vec<String> = env::args().collect();
    if a.len() < 3 { eprintln!("usage: video_convert INPUT OUTPUT [allow-color-loss]"); std::process::exit(2); }
    let input = fs::read(&a[1]).expect("read input");
    let s = Settings { allow_color_loss: a.get(3).is_some_and(|x| x == "allow-color-loss"), video_qp: 25, video_preset: "fast".into(), ..Settings::default() };
    let t = Instant::now();
    match convert_native(&input, &a[1], &s) {
        Ok(out) => {
            fs::write(&a[2], &out.bytes).expect("write output");
            println!("{} -> {} bytes, {}x{}, {:.1} s", input.len(), out.bytes.len(), out.info.width, out.info.height, t.elapsed().as_secs_f64());
            for n in &out.info.notes { println!("  - {n}"); }
        }
        Err(e) => { eprintln!("refused: {e}"); std::process::exit(1); }
    }
}
