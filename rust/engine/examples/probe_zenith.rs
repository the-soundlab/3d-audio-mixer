//! What the middle above the head sounds like compared with a real source
//! straight above (user report: "über dem Kopf in der Mitte klingt nicht wie
//! in echt"). From a SOFA file with measurements up to +90 degrees: third-
//! octave levels per ear, all relative to the response straight in front at
//! ear level (what a source in front sounds like), of
//!
//!   plain     the middle of the head (mono, the front's broadband level)
//!   now L/R   the middle above the head as rendered (plain x CentreLift)
//!   ring45    the +45 degree ring of the converted profile, front and back
//!             (what CentreLift uses without a zenith measurement)
//!   real45    the +45 degree measurements in front and behind
//!   real90    the measurement nearest to +90 degrees
//!
//! plus the largest difference rendered - real per ear (100 Hz-16 kHz) and
//! the real zenith's time difference between the ears. Converted rows are
//! relative to the converted front without front/back enhancement.
//!
//!   probe_zenith <file.sofa> [--front-back x] [--height-correction on|off]

use engine::binaural::{CentreLift, PathSets};
use engine::fft::{fft, C64};
use engine::hrtf::{get_hrir_set, HRIR_DIRECTIONS};
use engine::profile::{HrtfProfile, ProfileInfo};

const N: usize = 4096;
const SR: f64 = 48000.0;
const BANDS: [f64; 16] = [100.0, 200.0, 400.0, 630.0, 1000.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0, 8000.0, 10000.0, 12500.0, 16000.0];

fn power(ir: &[f64]) -> Vec<f64> {
    let mut buf = vec![C64::new(0.0, 0.0); N];
    for (b, &v) in buf.iter_mut().zip(ir) {
        *b = C64::new(v, 0.0);
    }
    fft(&mut buf, false);
    buf[..=N / 2].iter().map(|c| c.norm_sqr()).collect()
}

fn bands(p: &[f64]) -> Vec<f64> {
    BANDS
        .iter()
        .map(|&f| {
            let (lo, hi) = (f / 2f64.powf(1.0 / 6.0), f * 2f64.powf(1.0 / 6.0));
            let ks: Vec<usize> = (1..N / 2).filter(|&k| (lo..hi).contains(&(k as f64 * SR / N as f64))).collect();
            10.0 * (ks.iter().map(|&k| p[k]).sum::<f64>() / ks.len().max(1) as f64 + 1e-30).log10()
        })
        .collect()
}

fn mean(ps: &[Vec<f64>]) -> Vec<f64> {
    (0..ps[0].len()).map(|k| ps.iter().map(|p| p[k]).sum::<f64>() / ps.len() as f64).collect()
}

fn line(name: &str, v: &[f64], reference: &[f64]) {
    print!("{name:<8}");
    for (a, b) in v.iter().zip(reference) {
        print!(" {:+5.1}", a - b);
    }
    println!();
}

fn opt(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let bytes = std::fs::read(&args[0]).expect("read sofa");
    let contrast: f64 = opt(&args, "--front-back").map_or(1.0, |v| v.parse().unwrap());
    let hc = opt(&args, "--height-correction").is_some_and(|v| v == "on");
    // the measurements themselves
    let sofa = sofar::reader::OpenOptions::new().sample_rate(SR as f32).normalized(false).open_data(&bytes).expect("sofa");
    let h = sofa.hrtf();
    let d = *h.dimensions();
    let (m, r, n) = (d.m as usize, d.r as usize, d.n as usize);
    let rp = &h.receiver_position.values;
    let swap = rp.len() >= 6 && rp[1] < rp[4];
    let sp = &h.source_position.values;
    let dir = |i: usize| {
        let v = [sp[3 * i] as f64, sp[3 * i + 1] as f64, sp[3 * i + 2] as f64];
        let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
        [v[0] / len, v[1] / len, v[2] / len]
    };
    let nearest = |t: [f64; 3]| -> (usize, f64) {
        (0..m)
            .map(|i| {
                let d = dir(i);
                (i, (d[0] * t[0] + d[1] * t[1] + d[2] * t[2]).clamp(-1.0, 1.0).acos().to_degrees())
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap()
    };
    let ir = |i: usize, ear: usize| -> Vec<f64> {
        let rec = if swap { 1 - ear } else { ear };
        h.data_ir.values[(i * r + rec) * n..(i * r + rec + 1) * n].iter().map(|&v| v as f64).collect()
    };
    let s45 = (45f64).to_radians();
    let (front, df) = nearest([1.0, 0.0, 0.0]);
    let (zenith, dz) = nearest([0.0, 0.0, 1.0]);
    let (f45, d1) = nearest([s45.cos(), 0.0, s45.sin()]);
    let (b45, d2) = nearest([-s45.cos(), 0.0, s45.sin()]);
    println!("nearest measurements: front {df:.1} deg off, zenith {dz:.1}, +45 front {d1:.1}, +45 back {d2:.1}");
    let ear_power = |i: usize| [power(&ir(i, 0)), power(&ir(i, 1))];
    let real_front = ear_power(front);
    let real_zenith = ear_power(zenith);
    let real_f45 = ear_power(f45);
    let real_b45 = ear_power(b45);
    let front_both = bands(&mean(&[real_front[0].clone(), real_front[1].clone()]));
    // the converted profile, as the program uses it
    let profile = HrtfProfile::from_sofa(&bytes, "probe-zenith", ProfileInfo { name: "probe".into(), ..Default::default() })
        .expect("convert");
    let set0 = get_hrir_set(&profile, SR as u32, 0.0, 0.0);
    let fi = HRIR_DIRECTIONS / 2;
    let conv = |set: &engine::hrtf::HrirSet, i: usize| -> [Vec<f64>; 2] {
        [0, 1].map(|ear| power(&set.filters[ear][i].iter().map(|&v| v as f64).collect::<Vec<f64>>()))
    };
    let conv_front = conv(&set0, fi);
    let conv_front_both = bands(&mean(&[conv_front[0].clone(), conv_front[1].clone()]));
    let sets = PathSets::new(&profile, SR as u32, 0.0, 0.0, contrast);
    let (_, level) = sets.centre_alignment();
    let plain = vec![20.0 * level.log10(); BANDS.len()];
    let lift = CentreLift::new(&profile, SR as u32, contrast, hc);
    let now = [0, 1].map(|ear| {
        let full = lift.full(0, ear);
        let lift_bands = bands(&power(&full.iter().map(|&v| v as f64).collect::<Vec<f64>>()));
        plain.iter().zip(&lift_bands).map(|(a, b)| a + b).collect::<Vec<f64>>()
    });
    let set45 = get_hrir_set(&profile, SR as u32, engine::hrtf::hrtf_elevation(std::f64::consts::FRAC_PI_2, hc), 0.0);
    let ring = conv(&set45, fi);
    let ring_back = conv(&set45, 0);
    let ring45 = bands(&mean(&[ring[0].clone(), ring[1].clone(), ring_back[0].clone(), ring_back[1].clone()]));
    print!("{:<8}", "Hz");
    for f in BANDS {
        print!(" {:>5}", if f >= 1000.0 { format!("{}k", f / 1000.0) } else { format!("{f}") });
    }
    println!("\n(dB relative to the front at ear level; plain/now/ring45 from the converted profile, real* from the SOFA file)");
    line("plain", &plain, &conv_front_both);
    line("now L", &now[0], &conv_front_both);
    line("now R", &now[1], &conv_front_both);
    line("ring45", &ring45, &conv_front_both);
    line("real45", &bands(&mean(&[real_f45[0].clone(), real_f45[1].clone(), real_b45[0].clone(), real_b45[1].clone()])), &front_both);
    line("real90", &bands(&mean(&[real_zenith[0].clone(), real_zenith[1].clone()])), &front_both);
    line("real90 L", &bands(&real_zenith[0]), &front_both);
    line("real90 R", &bands(&real_zenith[1]), &front_both);
    for ear in 0..2 {
        let real = bands(&real_zenith[ear]);
        let worst = (0..BANDS.len())
            .map(|b| ((now[ear][b] - conv_front_both[b]) - (real[b] - front_both[b]), BANDS[b]))
            .max_by(|a, b| a.0.abs().total_cmp(&b.0.abs()))
            .unwrap();
        println!("now - real90, ear {}: largest {:+.1} dB at {} Hz", ["L", "R"][ear], worst.0, worst.1);
    }
    // the real zenith's time difference (cross-correlation)
    let (zl, zr) = (ir(zenith, 0), ir(zenith, 1));
    let (mut best, mut lag) = (f64::NEG_INFINITY, 0i64);
    for l in -40i64..=40 {
        let c: f64 = (0..n as i64).filter_map(|k| (k + l >= 0 && ((k + l) as usize) < n).then(|| zl[k as usize] * zr[(k + l) as usize])).sum();
        if c > best {
            best = c;
            lag = l;
        }
    }
    println!("real zenith: interaural delay {:+.0} us (right later +)", lag as f64 / SR * 1e6);
}
