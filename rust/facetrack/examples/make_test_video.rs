//! Makes a "camera" video for GUI tests of the webcam head tracking
//! (MIXER3D_WEBCAM_TEST), so that the real camera is never needed:
//!
//!     make_test_video <out.mp4> <first.pgm> [<second.pgm> …] [--seconds s]
//!
//! Every picture (8-bit binary PGM, e.g. the AFLW test faces) is shown for
//! `s` seconds (default 4) in the middle of a 640 × 480 gray picture; the
//! name "none" gives a picture without a face.

use facetrack::camera::write_test_video;
use facetrack::Gray;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut seconds = 4.0f64;
    let mut names = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--seconds" {
            seconds = args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(seconds);
            i += 2;
        } else {
            names.push(args[i].clone());
            i += 1;
        }
    }
    if names.len() < 2 {
        eprintln!("usage: make_test_video <out.mp4> <picture.pgm|none> … [--seconds s]");
        std::process::exit(2);
    }
    let (w, h) = (640usize, 480usize);
    let fps = 30u32;
    let mut frames = Vec::new();
    for name in &names[1..] {
        let mut px = vec![90u8; w * h];
        if name != "none" {
            let data = std::fs::read(name).unwrap_or_else(|e| panic!("{name}: {e}"));
            let img = Gray::from_pgm(&data).unwrap_or_else(|| panic!("{name}: not an 8-bit binary PGM"));
            let (ox, oy) = (w.saturating_sub(img.width) / 2, h.saturating_sub(img.height) / 2);
            for y in 0..img.height.min(h) {
                let n = img.width.min(w);
                px[(oy + y) * w + ox..(oy + y) * w + ox + n].copy_from_slice(&img.pixels[y * img.width..y * img.width + n]);
            }
        }
        let picture = Gray::new(w, h, px);
        for _ in 0..(seconds * fps as f64).round() as usize {
            frames.push(picture.clone());
        }
    }
    let out = std::path::PathBuf::from(&names[0]);
    if let Err(e) = write_test_video(&out, &frames, fps) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
    println!("{} pictures written to {}", frames.len(), out.display());
}
