//! Measures the loudspeaker emulation (speaker.rs) for every device:
//! frequency response (pink noise, third octaves, relative to the input),
//! distortion of a 1 kHz sine at the loudest of its level steps, crest
//! factor of a music file, the room filter (radiation) and the time for
//! four minutes of stereo.
//!
//!   cargo run --release --example probe_speaker [music.wav]

use engine::fft::{fft, C64};
use engine::speaker::{find_device, process, Speaker, Volume, DEVICES};
use engine::AudioBuffer;
use std::f64::consts::PI;
use std::time::Instant;

const SR: f64 = 48000.0;

fn pink(seed: u32, len: usize) -> Vec<f32> {
    // Paul Kellet's filter on white noise
    let mut s = seed;
    let (mut b0, mut b1, mut b2, mut b3, mut b4, mut b5, mut b6) = (0.0f64, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    (0..len)
        .map(|_| {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            let w = s as f64 / 4294967296.0 * 2.0 - 1.0;
            b0 = 0.99886 * b0 + w * 0.0555179;
            b1 = 0.99332 * b1 + w * 0.0750759;
            b2 = 0.96900 * b2 + w * 0.1538520;
            b3 = 0.86650 * b3 + w * 0.3104856;
            b4 = 0.55000 * b4 + w * 0.5329522;
            b5 = -0.7616 * b5 - w * 0.0168980;
            let v = b0 + b1 + b2 + b3 + b4 + b5 + b6 + w * 0.5362;
            b6 = w * 0.115926;
            (v * 0.05) as f32
        })
        .collect()
}

/// Power spectrum averaged over 2^14 windows (Hann).
fn spectrum(x: &[f32]) -> Vec<f64> {
    let n = 1 << 14;
    let mut acc = vec![0.0f64; n / 2];
    let win: Vec<f64> = (0..n).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos()).collect();
    let mut count = 0;
    for start in (0..x.len().saturating_sub(n)).step_by(n / 2) {
        let mut b: Vec<C64> = (0..n).map(|i| C64::new(x[start + i] as f64 * win[i], 0.0)).collect();
        fft(&mut b, false);
        for (a, c) in acc.iter_mut().zip(&b) {
            *a += c.norm_sqr();
        }
        count += 1;
    }
    acc.iter().map(|v| v / count.max(1) as f64).collect()
}

fn band(spec: &[f64], fc: f64) -> f64 {
    let n = spec.len() * 2;
    let (lo, hi) = (fc / 2f64.powf(1.0 / 6.0), fc * 2f64.powf(1.0 / 6.0));
    let e: f64 = spec.iter().enumerate().filter(|(k, _)| {
        let f = *k as f64 * SR / n as f64;
        f >= lo && f < hi
    }).map(|(_, v)| v).sum();
    10.0 * e.max(1e-30).log10()
}

const BANDS: [f64; 14] = [40.0, 63.0, 100.0, 160.0, 250.0, 400.0, 630.0, 1000.0, 1600.0, 2500.0, 4000.0, 6300.0, 10000.0, 16000.0];

fn response(s: &Speaker, input: &AudioBuffer, input_spec: &[f64]) -> Vec<f64> {
    let out = process(input, s);
    let spec = spectrum(&out.channels[0]);
    let r: Vec<f64> = BANDS.iter().map(|&f| band(&spec, f) - band(input_spec, f)).collect();
    let at1k = r[7];
    r.iter().map(|v| v - at1k).collect()
}

/// THD of the loudest step of a 1 kHz sine whose level steps 0, -10,
/// -20 dB every 0.5 s (dB of the harmonics 2-9 against the fundamental).
fn thd(s: &Speaker) -> f64 {
    let len = (SR * 6.0) as usize;
    let x: Vec<f32> = (0..len)
        .map(|n| {
            let step = (n as f64 / (0.5 * SR)) as usize % 3;
            let g = 10f64.powf(-10.0 * step as f64 / 20.0);
            (0.5 * g * (2.0 * PI * 1000.0 * n as f64 / SR).sin()) as f32
        })
        .collect();
    let out = process(&AudioBuffer { sample_rate: 48000, channels: vec![x] }, s);
    let y = &out.channels[0];
    // the last loud step: 4.5..5.0 s, its middle
    let n = 1 << 13;
    let start = (4.5 * SR) as usize + 3000;
    let win: Vec<f64> = (0..n).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos()).collect();
    let mut b: Vec<C64> = (0..n).map(|i| C64::new(y[start + i] as f64 * win[i], 0.0)).collect();
    fft(&mut b, false);
    let peak = |f: f64| {
        let k = (f * n as f64 / SR).round() as usize;
        (k.saturating_sub(3)..=k + 3).map(|i| b[i].norm_sqr()).sum::<f64>()
    };
    let fund = peak(1000.0);
    let harm: f64 = (2..=9).map(|h| peak(1000.0 * h as f64)).filter(|_| true).sum();
    10.0 * (harm / fund).max(1e-30).log10()
}

fn crest(b: &AudioBuffer) -> f64 {
    let x = &b.channels[0];
    let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64;
    let rms = (x.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / x.len() as f64).sqrt();
    20.0 * (peak / rms).log10()
}

fn main() {
    let len = (SR * 8.0) as usize;
    let input = AudioBuffer { sample_rate: 48000, channels: vec![pink(1, len), pink(2, len)] };
    let input_spec = spectrum(&input.channels[0]);
    println!("frequency response relative to 1 kHz (dB), pink noise:");
    print!("{:<16}", "device");
    for f in BANDS {
        print!("{:>7}", if f >= 1000.0 { format!("{}k", f / 1000.0) } else { format!("{f}") });
    }
    println!();
    for d in &DEVICES {
        print!("{:<16}", d.key);
        for v in response(&d.speaker, &input, &input_spec) {
            print!("{v:>7.1}");
        }
        println!();
    }

    println!("\ndistortion of a 1 kHz sine at the loudest of its steps (THD dB), by volume:");
    for d in &DEVICES {
        print!("{:<16}", d.key);
        for v in Volume::ALL {
            let s = Speaker { volume: *v, ..d.speaker.clone() };
            print!("  {}: {:>6.1}", v.key(), thd(&s));
        }
        println!();
    }

    if let Some(file) = std::env::args().nth(1) {
        let music = engine::decode::decode_file(std::path::Path::new(&file)).expect("decode");
        println!("\ncrest factor of {file} (dB, first channel): original {:.1}", crest(&music));
        for d in &DEVICES {
            print!("{:<16}", d.key);
            for v in Volume::ALL {
                let s = Speaker { volume: *v, ..d.speaker.clone() };
                print!("  {}: {:>5.1}", v.key(), crest(&process(&music, &s)));
            }
            println!();
        }
    }

    println!("\nroom filter (radiation), dB at 250 / 1k / 4k / 10k:");
    for d in &DEVICES {
        match d.speaker.room_filter(48000) {
            None => println!("{:<16} (none)", d.key),
            Some(fir) => {
                let mut b: Vec<C64> = (0..1 << 15).map(|i| C64::new(fir.get(i).copied().unwrap_or(0.0) as f64, 0.0)).collect();
                fft(&mut b, false);
                let at = |f: f64| 20.0 * b[(f * (1 << 15) as f64 / SR).round() as usize].norm().log10();
                println!("{:<16} {:>6.1} {:>6.1} {:>6.1} {:>6.1}", d.key, at(250.0), at(1000.0), at(4000.0), at(10000.0));
            }
        }
    }

    let long = (SR * 240.0) as usize;
    let song = AudioBuffer { sample_rate: 48000, channels: vec![pink(3, long), pink(4, long)] };
    for key in ["bluetooth-small", "bluetooth-mini", "studio-monitor"] {
        let t = Instant::now();
        let _ = process(&song, &find_device(key).unwrap());
        println!("4 min stereo through {key}: {:.2} s", t.elapsed().as_secs_f64());
    }
}
