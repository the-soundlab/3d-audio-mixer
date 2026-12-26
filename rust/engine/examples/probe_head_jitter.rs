//! What the live renderer (control area, live recording) makes of a head
//! tracker's wobble: a 1 kHz sine at a fixed place, the head's yaw from a
//! file ("seconds yaw pitch roll" per frame, e.g. from facetrack's
//! probe_still_head) set at its times like the webcam thread does, then
//! the pitch wobble (cents, from the periods between zero crossings) and
//! the level wobble of each ear, compared with the same without the head.
//!
//!   probe_head_jitter <angles.txt> [--angle deg] [--preset key] [--scale x]
//!
//! --scale multiplies the yaw's deviation from its mean (a stronger tracker
//! wobble than measured).

use engine::live::{LiveControl, LiveRenderer, LiveRoom};
use engine::mix::MixParams;
use engine::profile::HrtfChoice;
use engine::virtualize::HeadPose;
use std::sync::atomic::Ordering;
use std::sync::Arc;

const SR: f64 = 48000.0;

fn opt(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

/// Pitch wobble of one ear: (rms, max) deviation in cents of the single
/// periods from their median, and the level wobble (dB, p2..p98 of 10 ms
/// RMS) - the first second left out (the renderer settles), and everything
/// after the end of the sine (`active` samples).
fn wobble(x: &[f32], active: usize) -> (f64, f64, f64) {
    let start = SR as usize;
    let x = &x[..active.min(x.len())];
    let mut crossings = Vec::new();
    for n in start..x.len() - 1 {
        if x[n] <= 0.0 && x[n + 1] > 0.0 {
            let f = x[n] as f64 / (x[n] as f64 - x[n + 1] as f64);
            crossings.push(n as f64 + f);
        }
    }
    let mut periods: Vec<f64> = crossings.windows(2).map(|w| w[1] - w[0]).collect();
    let mut sorted = periods.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median = sorted[sorted.len() / 2];
    for p in periods.iter_mut() {
        *p = 1200.0 * (median / *p).log2();
    }
    let rms = (periods.iter().map(|c| c * c).sum::<f64>() / periods.len() as f64).sqrt();
    let max = periods.iter().fold(0.0f64, |m, c| m.max(c.abs()));
    let frame = (0.01 * SR) as usize;
    let mut levels: Vec<f64> = x[start..]
        .chunks(frame)
        .filter(|c| c.len() == frame)
        .map(|c| 10.0 * (c.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / frame as f64).max(1e-20).log10())
        .collect();
    levels.sort_by(|a, b| a.total_cmp(b));
    let at = |q: f64| levels[((levels.len() - 1) as f64 * q) as usize];
    (rms, max, at(0.98) - at(0.02))
}

fn run(angles: Option<&[(f64, f64)]>, angle: f64, preset: Option<&str>, seconds: f64) -> [Vec<f32>; 2] {
    let hrtf = HrtfChoice::standard();
    let len = (seconds * SR) as usize;
    let mono: Vec<f32> = (0..len).map(|n| (0.3 * (2.0 * std::f64::consts::PI * 1000.0 * n as f64 / SR).sin()) as f32).collect();
    let control = LiveControl::new(angle, 1.5, 0.0);
    if let Some(key) = preset {
        let mut params = MixParams::new(hrtf.clone());
        params.reverb = Some(*engine::presets::find(key).expect("unknown preset"));
        *control.room.lock().unwrap() = LiveRoom::new(&params, 1.5, 0.0);
        control.room_on.store(true, Ordering::Relaxed);
    }
    let head = HeadPose::new();
    let mut r = LiveRenderer::new(Arc::new(mono), SR as u32, &hrtf, (0.0, 0.0), control.clone())
        .with_head(angles.map(|_| head.clone()));
    control.playing.store(true, Ordering::Relaxed);
    let mut out = [Vec::new(), Vec::new()];
    // audio buffers of 10 ms, like a WASAPI period
    let mut buf = vec![0.0f32; 2 * 480];
    let mut next = 0usize;
    let mut t = 0.0f64;
    while !control.finished.load(Ordering::Relaxed) {
        if let Some(a) = angles {
            while next < a.len() && a[next].0 <= t {
                head.set(a[next].1, 0.0, 0.0);
                next += 1;
            }
        }
        r.fill(&mut buf);
        for f in buf.chunks(2) {
            out[0].push(f[0]);
            out[1].push(f[1]);
        }
        t += 480.0 / SR;
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let text = std::fs::read_to_string(&args[0]).expect("angles");
    let mut angles: Vec<(f64, f64)> = text
        .lines()
        .filter_map(|l| {
            let v: Vec<f64> = l.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            (v.len() >= 2).then(|| (v[0], v[1]))
        })
        .collect();
    let scale: f64 = opt(&args, "--scale").map_or(1.0, |v| v.parse().unwrap());
    let mean = angles.iter().map(|a| a.1).sum::<f64>() / angles.len() as f64;
    for a in angles.iter_mut() {
        a.1 = (a.1 - mean) * scale;
    }
    let angle: f64 = opt(&args, "--angle").map_or(0.0, |v| v.parse().unwrap());
    let preset = opt(&args, "--preset");
    let seconds = angles.last().map_or(5.0, |a| a.0) - 0.2;
    let plain = run(None, angle, preset.as_deref(), seconds);
    let tracked = run(Some(&angles), angle, preset.as_deref(), seconds);
    for (name, out) in [("without head", &plain), ("with head", &tracked)] {
        for (ear, x) in ["left", "right"].iter().zip(out.iter()) {
            let (rms, max, level) = wobble(x, ((seconds - 0.05) * SR) as usize);
            println!("{name:<13} {ear:<5} pitch wobble rms {rms:6.2} cents, max {max:6.2} cents; level range {level:5.2} dB");
        }
    }
}
