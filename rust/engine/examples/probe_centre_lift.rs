//! Diagnostics for the middle of the head moved up and down (control area,
//! user report "Frequenz-Zischgeräusche" while moving the middle above /
//! below the head, fixed in 1.8.1): the lift filters, for every bundled
//! profile the worst dip of a lift against the magnitude blend |H|^l (old
//! fade of plain middle into full colouring vs binaural::CentreLift's
//! steps), the live renderer's response at fixed heights, peaks and the
//! limiter's distortion (a spectral gap) while moving, sine purity.
//!
//! cargo run --release -p mixer3d-engine --example probe_centre_lift [music.wav]

use engine::binaural::{CentreLift, CENTRE_LIFT_TAPS};
use engine::fft::{fft, C64};
use engine::live::{LiveControl, LiveRenderer};
use engine::profile::{HrtfChoice, HrtfProfile, ProfileSettings};
use std::f64::consts::PI;
use std::sync::atomic::Ordering;
use std::sync::Arc;

const SR: u32 = 48000;
const N: usize = 8192;

fn spectrum(h: &[f32]) -> Vec<C64> {
    let mut buf = vec![C64::new(0.0, 0.0); N];
    for (b, &v) in buf.iter_mut().zip(h) {
        *b = C64::new(v as f64, 0.0);
    }
    fft(&mut buf, false);
    buf
}

fn bin(f: f64) -> usize {
    (f * N as f64 / SR as f64).round() as usize
}

fn db(v: f64) -> f64 {
    20.0 * v.max(1e-12).log10()
}

const BANDS: [f64; 22] = [
    100.0, 160.0, 250.0, 400.0, 630.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0, 8000.0, 9000.0,
    10000.0, 11200.0, 12500.0, 14000.0, 16000.0, 18000.0,
];

/// Renders `mono` through the live renderer; `height(t)` per 20 ms step
/// (like the control area's timer), the middle of the head.
fn render(mono: &[f32], limiter: bool, height: &dyn Fn(f64) -> f64) -> Vec<f32> {
    let hrtf = HrtfChoice::standard();
    let control = LiveControl::new(0.0, 0.0, height(0.0));
    control.set_centre_share(1.0);
    let r = LiveRenderer::new(Arc::new(mono.to_vec()), SR, &hrtf, (-89.0, 89.0), control.clone());
    let mut r = if limiter { r.with_limiter(1.0) } else { r };
    control.playing.store(true, Ordering::Relaxed);
    let step = 960;
    let mut out = Vec::with_capacity(mono.len() * 2);
    let mut n = 0;
    while n < mono.len() {
        control.set_target(0.0, 0.0, height(n as f64 / SR as f64));
        let mut buf = vec![0.0f32; 2 * step];
        r.fill(&mut buf);
        out.extend_from_slice(&buf);
        n += step;
    }
    out
}

/// Worst dip (dB, frequency) of a lift's response against the magnitude
/// blend |H|^l, 200 Hz .. 16 kHz, for the old fade (plain middle into the
/// full colouring) and the new steps.
fn dips(lift: &CentreLift, k: usize, l: f64) -> ((f64, f64), (f64, f64)) {
    let full = spectrum(lift.full(k, 0));
    let mut rev = vec![0.0f32; CENTRE_LIFT_TAPS];
    lift.reversed(if k == 0 { l } else { -l }, 0, &mut rev);
    let fwd: Vec<f32> = rev.iter().rev().copied().collect();
    let step = spectrum(&fwd);
    let (mut old, mut new) = ((0.0f64, 0.0f64), (0.0f64, 0.0f64));
    for b in bin(200.0)..=bin(16000.0) {
        let ideal = db(full[b].norm().powf(l));
        let fade = db((C64::new(1.0 - l, 0.0) + full[b] * l).norm()) - ideal;
        let blend = db(step[b].norm()) - ideal;
        let f = b as f64 * SR as f64 / N as f64;
        if fade < old.0 {
            old = (fade, f);
        }
        if blend < new.0 {
            new = (blend, f);
        }
    }
    (old, new)
}

fn main() {
    let hrtf = HrtfChoice::standard();
    let lift = CentreLift::new(&hrtf.profile, SR, hrtf.settings.front_back, hrtf.settings.height_correction);
    let specs: Vec<Vec<C64>> = [0, 1].iter().map(|&k| spectrum(lift.full(k, 0))).collect();
    println!("lift filters (dB, 1/3-oct points):");
    for (k, s) in specs.iter().enumerate() {
        let row: Vec<String> = BANDS.iter().map(|&f| format!("{:.0}:{:+.1}", f, db(s[bin(f)].norm()))).collect();
        println!("  {} {}", if k == 0 { "above" } else { "below" }, row.join(" "));
    }
    // every profile: worst dip over the lift 0.02 .. 0.98, old fade vs new steps
    let mut profiles: Vec<(String, HrtfChoice)> = vec![("standard".into(), hrtf.clone())];
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../profiles");
    if let Ok(entries) = std::fs::read_dir(&dir) {
        let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "m3dhrtf")).collect();
        paths.sort();
        for path in paths {
            let id = path.file_stem().unwrap().to_string_lossy().to_string();
            if let Ok(pr) = HrtfProfile::load(&path, &id) {
                profiles.push((id.clone(), HrtfChoice::new(Arc::new(pr), ProfileSettings::default_for(&id))));
            }
        }
    }
    println!("worst dip against |H|^l over the lift 0.02 .. 0.98 (old fade | new steps):");
    let (mut worst_old, mut worst_new) = (0.0f64, 0.0f64);
    for (name, choice) in &profiles {
        let lift = CentreLift::new(&choice.profile, SR, choice.settings.front_back, choice.settings.height_correction);
        let mut row = Vec::new();
        for (k, side) in [(0, "above"), (1, "below")] {
            let (mut o, mut n) = ((0.0f64, 0.0f64), (0.0f64, 0.0f64));
            for i in 1..50 {
                let l = i as f64 / 50.0;
                let (a, b) = dips(&lift, k, l);
                if a.0 < o.0 {
                    o = a;
                }
                if b.0 < n.0 {
                    n = b;
                }
            }
            worst_old = worst_old.min(o.0);
            worst_new = worst_new.min(n.0);
            row.push(format!("{side} {:+5.1} dB at {:5.0} Hz | {:+5.2} dB", o.0, o.1, n.0));
        }
        println!("  {name:9} {}", row.join("   "));
    }
    println!("all profiles: old fade {worst_old:+.1} dB, new steps {worst_new:+.2} dB");
    // the live renderer: static heights with white noise (no limiter):
    // response relative to the plain middle
    let mut seed = 7u32;
    let noise: Vec<f32> = (0..SR as usize * 2)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed as f64 / 4294967296.0 - 0.5) as f32 * 0.2
        })
        .collect();
    let response = |h: f64| -> Vec<f64> {
        let out = render(&noise, false, &|_| h);
        // Welch: |Sxy| / Sxx over frames of N after the first 0.2 s
        let frames = (noise.len() - 9600) / N - 1;
        let mut sxy = vec![C64::new(0.0, 0.0); N / 2 + 1];
        let mut sxx = vec![0.0f64; N / 2 + 1];
        for fr in 0..frames {
            let s = 9600 + fr * N;
            let win = |i: usize| 0.5 - 0.5 * (2.0 * PI * i as f64 / N as f64).cos();
            let mut x = vec![C64::new(0.0, 0.0); N];
            let mut y = vec![C64::new(0.0, 0.0); N];
            for i in 0..N {
                x[i] = C64::new(noise[s + i] as f64 * win(i), 0.0);
                y[i] = C64::new(out[2 * (s + i)] as f64 * win(i), 0.0);
            }
            fft(&mut x, false);
            fft(&mut y, false);
            for b in 0..=N / 2 {
                sxy[b] += y[b] * x[b].conj();
                sxx[b] += x[b].norm_sqr();
            }
        }
        (0..=N / 2).map(|b| sxy[b].norm() / sxx[b].max(1e-30)).collect()
    };
    let plain = response(0.0);
    println!("live renderer, middle at height h (noise, response relative to h = 0, dB):");
    for h in [0.05, 0.1, 0.15, 0.2, 0.25, 0.3, 0.5, -0.1, -0.15, -0.3] {
        let r = response(h);
        let (b0, b1) = (bin(200.0), bin(16000.0));
        let mut worst = (0.0f64, 0.0f64);
        for b in b0..=b1 {
            // dip against the neighbourhood (1/3 octave median-ish: mean in dB)
            let lo = (b as f64 / 2f64.powf(1.0 / 6.0)) as usize;
            let hi = ((b as f64 * 2f64.powf(1.0 / 6.0)) as usize).min(N / 2);
            let mean = (lo..=hi).map(|i| db(r[i] / plain[i].max(1e-30))).sum::<f64>() / (hi - lo + 1) as f64;
            let d = db(r[b] / plain[b].max(1e-30)) - mean;
            if d < worst.0 {
                worst = (d, b as f64 * SR as f64 / N as f64);
            }
        }
        let row: Vec<String> = BANDS.iter().map(|&f| format!("{:.0}:{:+.1}", f, db(r[bin(f)] / plain[bin(f)].max(1e-30)))).collect();
        println!("  h={h:+.2}: notch {:+.1} dB at {:.0} Hz | {}", worst.0, worst.1, row.join(" "));
    }
    // movement like the control area: held Page up / down at 1 m/s
    // (0 -> +1 m -> -1 m -> 0), music or noise at its own level
    let mono: Vec<f32> = match std::env::args().nth(1) {
        Some(p) => {
            let a = engine::decode::decode_file(std::path::Path::new(&p)).expect("decode");
            engine::mix::downmix_to_mono(&a).channels.swap_remove(0)
        }
        None => noise.iter().map(|v| v * 2.0).collect(),
    };
    let held = |t: f64| {
        let t = t % 4.0;
        if t < 1.0 {
            t
        } else if t < 3.0 {
            2.0 - t
        } else {
            t - 4.0
        }
    };
    let raw = render(&mono, false, &held);
    let peak = raw.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let over = raw.iter().filter(|v| v.abs() > 0.89).count();
    println!("held movement, no limiter: peak {:.2} ({:+.1} dBFS), samples over -1 dBFS: {over} of {}", peak, db(peak as f64), raw.len());
    // peak per height range
    for (lo, hi) in [(-1.0, -0.3), (-0.3, -0.05), (-0.05, 0.05), (0.05, 0.3), (0.3, 1.0)] {
        let mut p = 0.0f32;
        for (i, f) in raw.chunks(2).enumerate() {
            let h = held(i as f64 / SR as f64);
            if h >= lo && h < hi {
                p = p.max(f[0].abs());
            }
        }
        println!("  heights {lo:+.2} .. {hi:+.2}: peak {:+.1} dBFS", db(p as f64));
    }
    // the limiter with a loud song (peak normalised to 0 dBFS)
    let peak_in = mono.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let loud: Vec<f32> = mono.iter().map(|v| v / peak_in).collect();
    let lim = render(&loud, true, &held);
    let unl = render(&loud, false, &held);
    let mut reductions = Vec::new();
    for (bl, bu) in lim.chunks(2 * 32).skip(1).zip(unl.chunks(2 * 32)) {
        let pl = bl.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let pu = bu.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        if pu > 1e-4 {
            reductions.push(db(pl as f64 / pu as f64));
        }
    }
    let active = reductions.iter().filter(|r| **r < -0.5).count();
    let worst = reductions.iter().fold(0.0f64, |m, r| m.min(*r));
    println!("limiter, song at 0 dBFS peak: blocks with > 0.5 dB reduction {active} of {}, deepest {worst:.1} dB", reductions.len());
    // limiter distortion: the loud song with a gap 5..7 kHz; what fills
    // the gap is distortion (filters don't fill it)
    let gapped = {
        let n = loud.len();
        let mut buf: Vec<C64> = loud.iter().map(|&v| C64::new(v as f64, 0.0)).collect();
        fft(&mut buf, false);
        for (k, b) in buf.iter_mut().enumerate() {
            let f = k.min(n - k) as f64 * SR as f64 / n as f64;
            if (5000.0..7000.0).contains(&f) {
                *b = C64::new(0.0, 0.0);
            }
        }
        fft(&mut buf, true);
        let v: Vec<f32> = buf.iter().map(|c| (c.re / n as f64) as f32).collect();
        let p = v.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        v.iter().map(|x| x / p).collect::<Vec<f32>>()
    };
    let gap_db = |out: &[f32]| -> f64 {
        let m = 8192;
        let (mut gap, mut near) = (0.0f64, 0.0f64);
        let mut s = 9600;
        while s + m < out.len() / 2 {
            let mut y = vec![C64::new(0.0, 0.0); m];
            for i in 0..m {
                let w = 0.5 - 0.5 * (2.0 * PI * i as f64 / m as f64).cos();
                y[i] = C64::new(out[2 * (s + i)] as f64 * w, 0.0);
            }
            fft(&mut y, false);
            for (k, c) in y.iter().enumerate().take(m / 2) {
                let f = k as f64 * SR as f64 / m as f64;
                if (5500.0..6500.0).contains(&f) {
                    gap += c.norm_sqr();
                } else if (3500.0..4500.0).contains(&f) || (7500.0..8500.0).contains(&f) {
                    near += c.norm_sqr() / 2.0;
                }
            }
            s += m;
        }
        10.0 * (gap / near.max(1e-30)).log10()
    };
    for (name, h) in [("h 0", 0.0), ("h +0.4", 0.4), ("h +1.5", 1.5)] {
        let quiet: Vec<f32> = gapped.iter().map(|v| v * 0.25).collect();
        let lin = render(&quiet, false, &|_| h);
        let lim = render(&gapped, true, &|_| h);
        println!("gap 5.5..6.5 kHz vs 4 / 8 kHz, {name}: linear {:+.1} dB, loud with limiter {:+.1} dB", gap_db(&lin), gap_db(&lim));
    }
    // sine 1 kHz: everything but the tone (+-60 Hz) per 4096 frame, dB re tone
    let tone: Vec<f32> = (0..SR as usize * 8).map(|n| (0.25 * (2.0 * PI * 1000.0 * n as f64 / SR as f64).sin()) as f32).collect();
    for (name, f) in [("static h=0", &(|_: f64| 0.0) as &dyn Fn(f64) -> f64), ("static h=0.15", &|_| 0.15), ("held", &held)] {
        let out = render(&tone, true, f);
        let m = 4096;
        let mut worst = -300.0f64;
        let mut worst_t = 0.0;
        let mut fr = 0;
        while 9600 + (fr + 1) * m < tone.len() {
            let s = 9600 + fr * m;
            let mut y = vec![C64::new(0.0, 0.0); m];
            for i in 0..m {
                let w = 0.5 - 0.5 * (2.0 * PI * i as f64 / m as f64).cos();
                y[i] = C64::new(out[2 * (s + i)] as f64 * w, 0.0);
            }
            fft(&mut y, false);
            let tb = (1000.0 * m as f64 / SR as f64).round() as usize;
            let (mut t_e, mut o_e) = (0.0f64, 0.0f64);
            for (b, c) in y.iter().enumerate().take(m / 2).skip(1) {
                if (b as i64 - tb as i64).abs() <= 5 {
                    t_e += c.norm_sqr();
                } else {
                    o_e += c.norm_sqr();
                }
            }
            let r = 10.0 * (o_e / t_e.max(1e-30)).log10();
            if r > worst {
                worst = r;
                worst_t = s as f64 / SR as f64;
            }
            fr += 1;
        }
        println!("sine 1 kHz, {name}: worst energy off the tone {worst:+.1} dB at {worst_t:.2} s (h {:+.2})", f(worst_t));
    }
}
