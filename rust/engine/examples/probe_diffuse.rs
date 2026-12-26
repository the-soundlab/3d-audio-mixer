//! The average tone colour of HRTF profiles (user report 1.11.0: FABIAN
//! sounds "als würdest du einen Equalizer anmachen und dann Höhenboost"):
//! the diffuse-field response, i.e. the power average over every direction
//! of the profile's rings (-45..+45 deg, weighted by the solid angle each
//! ring stands for) and both ears, per third octave, relative to its own
//! 200 Hz - 1 kHz average. A profile that is not diffuse-field equalized
//! shows the ear canal / concha resonance (+5..+15 dB around 2-5 kHz) in
//! this average; equalized data is near 0 dB.
//!
//!   probe_diffuse [file.m3dhrtf ...]      (Standard always first)

use engine::fft::{fft, C64};
use engine::profile::HrtfProfile;
use std::path::Path;
use std::sync::Arc;

const N: usize = 4096;
const SR: f64 = 48000.0;
const BANDS: [f64; 17] =
    [100.0, 200.0, 400.0, 630.0, 1000.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0, 8000.0, 10000.0, 12500.0, 16000.0, 20000.0];

fn power(h: &[f32]) -> Vec<f64> {
    let mut buf = vec![C64::new(0.0, 0.0); N];
    for (b, &v) in buf.iter_mut().zip(h) {
        *b = C64::new(v as f64, 0.0);
    }
    fft(&mut buf, false);
    buf[..=N / 2].iter().map(|c| c.norm_sqr()).collect()
}

fn band(p: &[f64], f: f64) -> f64 {
    let (lo, hi) = (f / 2f64.powf(1.0 / 6.0), f * 2f64.powf(1.0 / 6.0));
    let ks: Vec<usize> = (1..=N / 2).filter(|&k| (lo..hi).contains(&(k as f64 * SR / N as f64))).collect();
    ks.iter().map(|&k| p[k]).sum::<f64>() / ks.len().max(1) as f64
}

fn main() {
    let mut profiles: Vec<Arc<HrtfProfile>> = vec![HrtfProfile::standard()];
    for f in std::env::args().skip(1) {
        let id = Path::new(&f).file_stem().unwrap().to_string_lossy().into_owned();
        profiles.push(Arc::new(HrtfProfile::load(Path::new(&f), &id).expect("profile")));
    }
    println!("diffuse-field average, dB per third octave relative to 200 Hz - 1 kHz");
    print!("{:<14}", "Hz");
    for f in BANDS {
        print!(" {:>5}", if f >= 1000.0 { format!("{}k", f / 1000.0) } else { format!("{f}") });
    }
    println!();
    let mut all = Vec::new();
    for p in &profiles {
        all.push(p.clone());
        all.push(p.diffuse_equalized());
    }
    for profile in &all {
        let mut avg = vec![0.0f64; N / 2 + 1];
        let mut front = vec![0.0f64; N / 2 + 1];
        let mut total = 0.0;
        for el in [-45, -30, -15, 0, 15, 30, 45] {
            let w = (el as f64).to_radians().cos();
            for (d, pair) in profile.ring(el).iter().enumerate() {
                for h in pair {
                    let p = power(h);
                    for (a, v) in avg.iter_mut().zip(&p) {
                        *a += w * v;
                    }
                    if el == 0 && d == pair.len().max(1) * 0 + profile.ring(0).len() / 2 {
                        for (a, v) in front.iter_mut().zip(&p) {
                            *a += v / 2.0;
                        }
                    }
                }
                total += 2.0 * w;
            }
        }
        avg.iter_mut().for_each(|a| *a /= total);
        for (name, p) in [("diffuse", &avg), ("front 0 deg", &front)] {
            let reference = [200.0, 400.0, 630.0, 1000.0].iter().map(|&f| band(p, f)).sum::<f64>() / 4.0;
            print!("{:<14}", if name == "diffuse" { profile.id.clone() } else { format!("  {name}") });
            for f in BANDS {
                print!(" {:>+5.1}", 10.0 * (band(p, f) / reference).log10());
            }
            println!();
        }
    }
}
