//! How much the tracked angles wobble while the head keeps still: one face
//! picture shown for some seconds with fresh camera noise in every frame,
//! encoded as H.264 and read back like a webcam video, then tracked.
//!
//!     probe_still_head <face.pgm> <angles.txt> [--noise sigma] [--seconds s] [--zone deg]
//!
//! --zone holds the angles in a still zone (StillZone, as the app does)
//! before measuring and writing them.
//!
//! Prints the spread of yaw, pitch and roll (also the jumps from frame to
//! frame and how the yaw wobble is spread over the frequencies) and writes
//! "seconds yaw pitch roll" per frame into angles.txt (for the engine's
//! probe of what the live renderer makes of it).

use facetrack::camera::{write_test_video, Camera};
use facetrack::{FaceTracker, Gray, Networks, StillZone};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut noise = 3.0f64;
    let mut seconds = 10.0f64;
    let mut zone: Option<f64> = None;
    let mut names = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--noise" => {
                noise = args[i + 1].parse().unwrap();
                i += 2;
            }
            "--seconds" => {
                seconds = args[i + 1].parse().unwrap();
                i += 2;
            }
            "--zone" => {
                zone = Some(args[i + 1].parse().unwrap());
                i += 2;
            }
            _ => {
                names.push(args[i].clone());
                i += 1;
            }
        }
    }
    let (face, out) = (&names[0], &names[1]);
    let data = std::fs::read(face).unwrap();
    let img = Gray::from_pgm(&data).expect("8-bit binary PGM");
    let (w, h, fps) = (640usize, 480usize, 30u32);
    let mut base = vec![90u8; w * h];
    let (ox, oy) = (w.saturating_sub(img.width) / 2, h.saturating_sub(img.height) / 2);
    for y in 0..img.height.min(h) {
        let n = img.width.min(w);
        base[(oy + y) * w + ox..(oy + y) * w + ox + n].copy_from_slice(&img.pixels[y * img.width..y * img.width + n]);
    }
    // camera noise: gaussian, fresh in every frame
    let mut s = 12345u64;
    let mut uniform = move || {
        s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((s >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    };
    let count = (seconds * fps as f64) as usize;
    let frames: Vec<Gray> = (0..count)
        .map(|_| {
            let px = base
                .iter()
                .map(|&v| {
                    let g = (-2.0 * uniform().ln()).sqrt() * (2.0 * std::f64::consts::PI * uniform()).cos();
                    (v as f64 + g * noise).round().clamp(0.0, 255.0) as u8
                })
                .collect();
            Gray::new(w, h, px)
        })
        .collect();
    let video = std::env::temp_dir().join(format!("still-head-{}.mp4", std::process::id()));
    write_test_video(&video, &frames, fps).expect("video");
    let mut cam = Camera::open_file(&video).expect("open video");
    let mut tracker = FaceTracker::new(Networks::load().expect("networks"));
    let mut angles: Vec<[f64; 3]> = Vec::new();
    let mut lost = 0;
    let mut still = StillZone::default();
    while let Ok(Some(frame)) = cam.frame() {
        match tracker.track(&frame) {
            Ok(Some(r)) => {
                let a = match zone {
                    Some(size) => still.apply(r.angles, size),
                    None => r.angles,
                };
                angles.push([a.yaw, a.pitch, a.roll])
            }
            Ok(None) => lost += 1,
            Err(e) => panic!("{e}"),
        }
    }
    drop(cam);
    let _ = std::fs::remove_file(&video);
    // the first second: the tracker settles
    let skip = fps as usize;
    let a = &angles[skip.min(angles.len())..];
    println!("{} frames tracked, {lost} without a face (noise sigma {noise}, still zone {zone:?})", angles.len());
    for (k, name) in ["yaw", "pitch", "roll"].iter().enumerate() {
        let v: Vec<f64> = a.iter().map(|x| x[k]).collect();
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        let sd = (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
        let mut jumps: Vec<f64> = v.windows(2).map(|p| (p[1] - p[0]).abs()).collect();
        jumps.sort_by(|x, y| x.total_cmp(y));
        let still = jumps.iter().filter(|&&j| j == 0.0).count();
        let p95 = jumps.get((jumps.len() as f64 * 0.95) as usize).copied().unwrap_or(0.0);
        let max = jumps.last().copied().unwrap_or(0.0);
        println!(
            "{name:<6} mean {mean:7.2}  sd {sd:5.2}  range {:5.2}  jumps: p95 {p95:5.2} max {max:5.2} deg, {:.0} % of frames unchanged",
            v.iter().cloned().fold(f64::MIN, f64::max) - v.iter().cloned().fold(f64::MAX, f64::min),
            100.0 * still as f64 / jumps.len().max(1) as f64
        );
    }
    // where the yaw wobble lies (DFT of the deviation)
    let v: Vec<f64> = a.iter().map(|x| x[0]).collect();
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    let n = v.len();
    let mut bands = [0.0f64; 3];
    for k in 1..n / 2 {
        let f = k as f64 * fps as f64 / n as f64;
        let (mut re, mut im) = (0.0, 0.0);
        for (j, x) in v.iter().enumerate() {
            let ph = 2.0 * std::f64::consts::PI * (k * j) as f64 / n as f64;
            re += (x - mean) * ph.cos();
            im -= (x - mean) * ph.sin();
        }
        let p = re * re + im * im;
        bands[if f < 1.0 { 0 } else if f < 5.0 { 1 } else { 2 }] += p;
    }
    let total: f64 = bands.iter().sum::<f64>().max(1e-30);
    println!(
        "yaw wobble: below 1 Hz {:.0} %, 1-5 Hz {:.0} %, 5-15 Hz {:.0} %",
        100.0 * bands[0] / total,
        100.0 * bands[1] / total,
        100.0 * bands[2] / total
    );
    let text: String = angles
        .iter()
        .enumerate()
        .map(|(j, x)| format!("{:.4} {:.4} {:.4} {:.4}\n", j as f64 / fps as f64, x[0], x[1], x[2]))
        .collect();
    std::fs::write(out, text).unwrap();
}
