//! How much the direct sound loses where it blends the delay-free filters of
//! two neighbouring directions (user report 1.11.0: "ganz mini leichter
//! Flanger" while the source moves). For every pair of neighbouring
//! directions (1.875 deg apart) of an HRIR set and both ears: the level of
//! the half-and-half blend 0.5 (F_d + F_d+1) against the mean power of the
//! two, per third octave. A pair whose filters are shifted against each
//! other cancels at high frequencies - while the source moves across that
//! pair the treble dips, many times per second: a flanger. Also prints the
//! sub-sample offset between the two filters (cross-correlation peak).
//! The second line per profile blends the same direction of two elevations
//! 3 degrees apart (PathSets, every shape but the circle), aligned the way
//! PathSets aligns them.
//!
//!   probe_blend [file.m3dhrtf ...] [--elevation deg] [--front-back x]
//!
//! Without files: the Standard profile.

use engine::binaural::PathSets;
use engine::fft::{fft, C64};
use engine::hrtf::{get_hrir_set, HRIR_DIRECTIONS};
use engine::profile::HrtfProfile;
use std::path::Path;
use std::sync::Arc;

const N: usize = 4096;
const SR: f64 = 48000.0;
const BANDS: [f64; 8] = [1000.0, 2000.0, 4000.0, 6300.0, 8000.0, 10000.0, 12500.0, 16000.0];

fn spectrum(h: &[f32]) -> Vec<C64> {
    let mut buf = vec![C64::new(0.0, 0.0); N];
    for (b, &v) in buf.iter_mut().zip(h) {
        *b = C64::new(v as f64, 0.0);
    }
    fft(&mut buf, false);
    buf.truncate(N / 2 + 1);
    buf
}

fn band_bins(f: f64) -> Vec<usize> {
    let (lo, hi) = (f / 2f64.powf(1.0 / 6.0), f * 2f64.powf(1.0 / 6.0));
    (1..N / 2).filter(|&k| (lo..hi).contains(&(k as f64 * SR / N as f64))).collect()
}

/// Sub-sample offset of b against a (parabolic peak of the cross-correlation).
fn offset(a: &[f32], b: &[f32]) -> f64 {
    let corr = |lag: i64| -> f64 {
        (0..a.len() as i64)
            .filter_map(|i| {
                let j = i + lag;
                (j >= 0 && (j as usize) < b.len()).then(|| a[i as usize] as f64 * b[j as usize] as f64)
            })
            .sum()
    };
    let (mut best_lag, mut best) = (0i64, f64::NEG_INFINITY);
    for lag in -4..=4 {
        let c = corr(lag);
        if c > best {
            best = c;
            best_lag = lag;
        }
    }
    let (cm, cp) = (corr(best_lag - 1), corr(best_lag + 1));
    let denom = cm - 2.0 * best + cp;
    best_lag as f64 + if denom < 0.0 { 0.5 * (cm - cp) / denom } else { 0.0 }
}

fn opt(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let elevation: f64 = opt(&args, "--elevation").map_or(0.0, |v| v.parse().unwrap());
    let contrast: f64 = opt(&args, "--front-back").map_or(0.0, |v| v.parse().unwrap());
    let mut files = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i].starts_with("--") {
            i += 2;
        } else {
            files.push(args[i].clone());
            i += 1;
        }
    }
    let profiles: Vec<Arc<HrtfProfile>> = if files.is_empty() {
        vec![HrtfProfile::standard()]
    } else {
        files
            .iter()
            .map(|f| {
                let id = Path::new(f).file_stem().unwrap().to_string_lossy().into_owned();
                Arc::new(HrtfProfile::load(Path::new(f), &id).expect("profile"))
            })
            .collect()
    };
    let bins: Vec<Vec<usize>> = BANDS.iter().map(|&f| band_bins(f)).collect();
    println!("blend of neighbouring directions at {elevation} deg, dB per third octave (mean over all pairs / worst pair)");
    print!("{:<16}", "profile");
    for f in BANDS {
        print!(" {:>11}", format!("{}k", f / 1000.0));
    }
    println!("   |offset| mean / max (samples)");
    for profile in &profiles {
        let set = get_hrir_set(profile, SR as u32, elevation.to_radians(), contrast);
        let spectra: [Vec<Vec<C64>>; 2] =
            [0, 1].map(|ear| set.filters[ear].iter().map(|h| spectrum(h)).collect::<Vec<Vec<C64>>>());
        let mut mean = vec![0.0f64; BANDS.len()];
        let mut worst = vec![0.0f64; BANDS.len()];
        let (mut off_sum, mut off_max, mut count) = (0.0f64, 0.0f64, 0usize);
        for ear in 0..2 {
            for d in 0..HRIR_DIRECTIONS {
                let e = (d + 1) % HRIR_DIRECTIONS;
                let (a, b) = (&spectra[ear][d], &spectra[ear][e]);
                for (bi, ks) in bins.iter().enumerate() {
                    let blend: f64 = ks.iter().map(|&k| ((a[k] + b[k]) * 0.5).norm_sqr()).sum();
                    let both: f64 = ks.iter().map(|&k| 0.5 * (a[k].norm_sqr() + b[k].norm_sqr())).sum();
                    let db = 10.0 * (blend / both).log10();
                    mean[bi] += db;
                    worst[bi] = worst[bi].min(db);
                }
                let o = offset(&set.filters[ear][d], &set.filters[ear][e]).abs();
                off_sum += o;
                off_max = off_max.max(o);
                count += 1;
            }
        }
        print!("{:<16}", profile.id);
        for bi in 0..BANDS.len() {
            print!(" {:>5.2}/{:>5.1}", mean[bi] / count as f64, worst[bi]);
        }
        println!("   {:.2} / {:.2}", off_sum / count as f64, off_max);

        // the same direction 3 degrees higher, as PathSets lines them up
        let ps = PathSets::new(profile, SR as u32, elevation, elevation + 3.0, contrast);
        assert_eq!(ps.sets.len(), 2);
        let pad = |h: &[f32], j: usize| -> Vec<f32> {
            let mut v = vec![0.0f32; ps.offsets[j]];
            v.extend_from_slice(h);
            v
        };
        let mut mean = vec![0.0f64; BANDS.len()];
        let mut worst = vec![0.0f64; BANDS.len()];
        let (mut off_sum, mut off_max, mut count) = (0.0f64, 0.0f64, 0usize);
        for ear in 0..2 {
            for d in 0..HRIR_DIRECTIONS {
                // the delays differ too: put that difference back, to the
                // whole sample (what the blend sees is the rest)
                let fa = pad(&ps.sets[0].filters[ear][d], 0);
                let fb = pad(&ps.sets[1].filters[ear][d], 1);
                let (a, b) = (spectrum(&fa), spectrum(&fb));
                for (bi, ks) in bins.iter().enumerate() {
                    let blend: f64 = ks.iter().map(|&k| ((a[k] + b[k]) * 0.5).norm_sqr()).sum();
                    let both: f64 = ks.iter().map(|&k| 0.5 * (a[k].norm_sqr() + b[k].norm_sqr())).sum();
                    let db = 10.0 * (blend / both).log10();
                    mean[bi] += db;
                    worst[bi] = worst[bi].min(db);
                }
                let o = offset(&fa, &fb).abs();
                off_sum += o;
                off_max = off_max.max(o);
                count += 1;
            }
        }
        print!("{:<16}", "  +3 deg");
        for bi in 0..BANDS.len() {
            print!(" {:>5.2}/{:>5.1}", mean[bi] / count as f64, worst[bi]);
        }
        println!("   {:.2} / {:.2}", off_sum / count as f64, off_max);
    }
}
