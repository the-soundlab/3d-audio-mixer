//! Late reverb: recorded or synthesized responses, their level and the FFT
//! convolution.

use crate::fft::{plan, C64};
use crate::presets::Room;
use crate::room::BusHrirs;
use crate::{round_half_up, report, AudioBuffer, Progress};
use rayon::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Gain that brings a response to a common level (10^(-58/20)).
pub fn convolver_normalization_scale(ir: &AudioBuffer) -> f64 {
    let num_channels = ir.num_channels();
    let mut power = 0.0f64;
    for data in &ir.channels {
        for &v in data {
            power += v as f64 * v as f64;
        }
    }
    power = (power / (num_channels * ir.len()) as f64).sqrt();
    if !power.is_finite() || power < 0.000125 {
        power = 0.000125;
    }
    let mut scale = (10f64.powf(-58.0 / 20.0) / power) * (44100.0 / ir.sample_rate as f64);
    if num_channels == 4 {
        scale *= 0.5;
    }
    scale
}

/// The recording as LATE reverb: onset removed, faded in around the
/// crossover, scaled by the convolver normalization.
pub fn prepare_late_reverb_ir(ir: &AudioBuffer, crossover_seconds: f64) -> AudioBuffer {
    let sr = ir.sample_rate as f64;
    let scale = convolver_normalization_scale(ir);
    let mut peak = 0.0f64;
    for data in &ir.channels {
        for &v in data {
            peak = peak.max((v as f64).abs());
        }
    }
    let mut onset = ir.len();
    for data in &ir.channels {
        if let Some(i) = data.iter().position(|&v| (v as f64).abs() >= 0.1 * peak) {
            onset = onset.min(i);
        }
    }
    if onset >= ir.len() {
        onset = 0;
    }
    let length = ir.len() - onset;
    let fade_start = round_half_up(0.35 * crossover_seconds * sr) as usize;
    let fade_length = (round_half_up(0.75 * crossover_seconds * sr) as usize).max(1);
    let mut out = AudioBuffer::new(ir.num_channels(), length, ir.sample_rate);
    for (src, dst) in ir.channels.iter().zip(out.channels.iter_mut()) {
        for i in 0..length {
            let mut env = 1.0;
            if crossover_seconds > 0.0 {
                if i < fade_start {
                    env = 0.0;
                } else if i < fade_start + fade_length {
                    env = 0.5 - 0.5 * (std::f64::consts::PI * (i - fade_start) as f64 / fade_length as f64).cos();
                }
            }
            dst[i] = (src[i + onset] as f64 * env * scale) as f32;
        }
    }
    out
}

pub fn sabine_rt60(room: &Room) -> f64 {
    let [w, h, d] = room.size;
    let areas = [h * d, h * d, w * d, w * d, w * h, w * h];
    let mut absorption_area = 0.0;
    for (i, beta) in room.reflect.iter().enumerate() {
        absorption_area += areas[i] * (1.0 - beta * beta);
    }
    ((0.161 * w * h * d) / absorption_area.max(0.01)).max(0.05)
}

/// Decorrelated noise per ear, decaying at the room's Sabine RT (lows a bit
/// slower, highs clearly faster). Seeded (mulberry32), so it is always the
/// same.
pub fn synthesize_late_reverb(room: &Room, sample_rate: u32) -> AudioBuffer {
    synthesize_late_reverb_channels(room, sample_rate, 2)
}

/// The same with any number of decorrelated channels (loudspeakers); the
/// first two are the binaural ones.
pub fn synthesize_late_reverb_channels(room: &Room, sample_rate: u32, channels: usize) -> AudioBuffer {
    let sr = sample_rate as f64;
    let rt60 = sabine_rt60(room);
    let rts = [rt60 * 1.15, rt60, rt60 * 0.55];
    let length = ((rt60 * 1.15 * 1.2 + 0.05) * sr).ceil() as usize;
    let mut out = AudioBuffer::new(channels, length, sample_rate);
    let low_coef = 1.0 - (-2.0 * std::f64::consts::PI * 500.0 / sr).exp();
    let mid_coef = 1.0 - (-2.0 * std::f64::consts::PI * 4000.0 / sr).exp();
    let decay: Vec<f64> = rts.iter().map(|rt| (-6.91 / (rt * sr)).exp()).collect();
    for (ch, data) in out.channels.iter_mut().enumerate() {
        let mut seed: u32 = 0x9e3779b9u32 ^ (ch as u32).wrapping_mul(0x85ebca6b);
        let mut random = || {
            seed = seed.wrapping_add(0x6d2b79f5);
            let mut t = (seed ^ (seed >> 15)).wrapping_mul(1 | seed);
            t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
            (t ^ (t >> 14)) as f64 / 4294967296.0
        };
        let (mut low, mut below_high) = (0.0f64, 0.0f64);
        let mut env = [1.0f64; 3];
        for v in data.iter_mut() {
            let noise = random() + random() + random() - 1.5;
            low += low_coef * (noise - low);
            below_high += mid_coef * (noise - below_high);
            let mid = below_high - low;
            let high = noise - below_high;
            *v = (low * env[0] + mid * env[1] + high * env[2]) as f32;
            env[0] *= decay[0];
            env[1] *= decay[1];
            env[2] *= decay[2];
        }
    }
    out
}

/// Velvet-noise decorrelation filter (~30 ms of sparse +-1 impulses with a
/// decaying envelope, energy 1): another channel of a recorded reverb that
/// sounds the same but is not correlated with it (loudspeaker output).
pub fn decorrelation_filter(seed: u32, sample_rate: u32) -> Vec<f32> {
    let sr = sample_rate as f64;
    let length = (0.03 * sr) as usize;
    let spacing = (0.0008 * sr).max(2.0) as usize;
    let mut state = seed.wrapping_mul(0x9e3779b9).wrapping_add(0x7f4a7c15);
    let mut random = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as f64 / 4294967296.0
    };
    let mut h = vec![0.0f32; length];
    let mut energy = 0.0f64;
    let mut start = 0;
    while start < length {
        let pos = (start + (random() * spacing as f64) as usize).min(length - 1);
        let sign = if random() < 0.5 { -1.0 } else { 1.0 };
        let amp = sign * (-3.0 * pos as f64 / length as f64).exp();
        h[pos] += amp as f32;
        energy += amp * amp;
        start += spacing;
    }
    let scale = 1.0 / energy.max(1e-12).sqrt();
    for v in h.iter_mut() {
        *v = (*v as f64 * scale) as f32;
    }
    h
}

/// Total energy of a buffer's channel.
pub fn channel_energy(data: &[f32]) -> f64 {
    data.iter().map(|&v| v as f64 * v as f64).sum()
}

/// RT60 of a recorded impulse response (Schroeder backward integral).
pub fn estimate_rt60(ir: &AudioBuffer) -> f64 {
    let length = ir.len();
    let mut energy = vec![0.0f64; length];
    for data in &ir.channels {
        for (e, &v) in energy.iter_mut().zip(data) {
            *e += v as f64 * v as f64;
        }
    }
    let mut total = 0.0;
    for e in energy.iter_mut().rev() {
        total += *e;
        *e = total;
    }
    if total <= 0.0 {
        return 1.0;
    }
    let time_at = |db: f64| {
        let threshold = total * 10f64.powf(db / 10.0);
        energy.iter().position(|&e| e <= threshold).map(|i| i as f64 / ir.sample_rate as f64)
    };
    let t5 = time_at(-5.0);
    let t25 = time_at(-25.0);
    if let (Some(t5), Some(t25)) = (t5, t25) {
        if t25 > t5 {
            return 3.0 * (t25 - t5);
        }
    }
    let t15 = time_at(-15.0);
    if let (Some(t5), Some(t15)) = (t5, t15) {
        if t15 > t5 {
            return 6.0 * (t15 - t5);
        }
    }
    1.0
}

/// Scales the reflection factors so the room decays like the recording.
pub fn match_room_to_rt60(room: &Room, rt60: f64) -> Room {
    let [w, h, d] = room.size;
    let areas = [h * d, h * d, w * d, w * d, w * h, w * h];
    let volume = w * h * d;
    let surface: f64 = areas.iter().sum();
    let absorption = ((0.161 * volume) / (surface * rt60)).clamp(0.02, 0.95);
    let mut mean_beta_squared = 0.0;
    for (i, beta) in room.reflect.iter().enumerate() {
        mean_beta_squared += (areas[i] * beta * beta) / surface;
    }
    let k = ((1.0 - absorption) / mean_beta_squared).sqrt();
    let mut out = *room;
    for beta in out.reflect.iter_mut() {
        *beta = (*beta * k).min(0.99);
    }
    out
}

fn energy(channels: &[Vec<f32>]) -> f64 {
    let mut e = 0.0;
    for data in channels {
        for &v in data {
            e += v as f64 * v as f64;
        }
    }
    e
}

/// Level of the late reverb from diffuse-field theory.
pub fn calibrate_late_level(room: &Room, late_ir: &AudioBuffer, crossover: f64, bus: &BusHrirs) -> f64 {
    let sr = late_ir.sample_rate as f64;
    let hrir_energy =
        bus.responses.iter().map(|r| energy(&[r[0].clone(), r[1].clone()])).sum::<f64>() / bus.responses.len() as f64;
    let [w, h, d] = room.size;
    let rt60 = sabine_rt60(room);
    let absorption_area = (0.161 * w * h * d) / rt60;
    let target_reverb = (hrir_energy * 16.0 * std::f64::consts::PI) / absorption_area;
    let target_late = target_reverb * (-13.8 * crossover / rt60).exp();
    let from = round_half_up(crossover * sr) as usize;
    let mut late_energy = 0.0;
    for data in &late_ir.channels {
        for &v in data.iter().skip(from) {
            late_energy += v as f64 * v as f64;
        }
    }
    if late_energy <= 0.0 {
        return 0.0;
    }
    (target_late / late_energy).sqrt()
}

/// Linear convolution of a mono signal with a mono kernel (full length
/// input + kernel - 1), FFT overlap-add.
pub fn fft_convolve_mono(input: &[f32], kernel: &[f32]) -> Vec<f32> {
    let out = fft_convolve(input, kernel, kernel, 1.0, None);
    out.into_iter().next().unwrap()
}

/// Convolution of a mono signal with a stereo impulse response (packed
/// complex trick: both ears from one inverse FFT),
/// computed in parallel chunks. Output length input + ir - 1.
pub fn fft_convolve(input: &[f32], ir_l: &[f32], ir_r: &[f32], scale: f64, progress: Option<Progress>) -> [Vec<f32>; 2] {
    let ir_length = ir_l.len();
    let mut n = 65536usize;
    while n < 2 * ir_length {
        n *= 2;
    }
    let block_size = n - ir_length + 1;
    let mut hspec = vec![C64::new(0.0, 0.0); n];
    for i in 0..ir_length {
        hspec[i] = C64::new(ir_l[i] as f64 * scale, ir_r[i] as f64 * scale);
    }
    plan(n, false).process(&mut hspec);
    // Separate both IR spectra once.
    let mut hl = vec![C64::new(0.0, 0.0); n];
    let mut hr = vec![C64::new(0.0, 0.0); n];
    for k in 0..n {
        let m = (n - k) & (n - 1);
        let (z, zm) = (hspec[k], hspec[m].conj());
        hl[k] = (z + zm) * 0.5;
        hr[k] = (z - zm) * C64::new(0.0, -0.5);
    }
    let out_length = input.len() + ir_length - 1;
    let blocks: Vec<usize> = (0..input.len()).step_by(block_size).collect();
    let threads = rayon::current_num_threads().max(1);
    let lanes = threads.min(blocks.len().max(1));
    let per_lane = blocks.len().div_ceil(lanes.max(1)).max(1);
    let done = AtomicUsize::new(0);
    let total = blocks.len();
    let partials: Vec<(usize, [Vec<f32>; 2])> = blocks
        .chunks(per_lane)
        .collect::<Vec<_>>()
        .par_iter()
        .map(|chunk| {
            let c0 = chunk[0];
            let c1 = (chunk[chunk.len() - 1] + block_size).min(input.len());
            let len = c1 - c0 + ir_length - 1;
            let mut left = vec![0.0f32; len];
            let mut right = vec![0.0f32; len];
            let forward = plan(n, false);
            let inverse = plan(n, true);
            let mut x = vec![C64::new(0.0, 0.0); n];
            for &start in chunk.iter() {
                let end = (start + block_size).min(input.len());
                for (i, c) in x.iter_mut().enumerate() {
                    *c = C64::new(if start + i < end { input[start + i] as f64 } else { 0.0 }, 0.0);
                }
                forward.process(&mut x);
                for k in 0..n {
                    // W = X * HL + i * X * HR (both results are real)
                    let a = x[k];
                    x[k] = a * hl[k] + C64::new(0.0, 1.0) * (a * hr[k]);
                }
                inverse.process(&mut x);
                let valid = n.min(end - start + ir_length - 1);
                let o = start - c0;
                for i in 0..valid {
                    left[o + i] = (left[o + i] as f64 + x[i].re / n as f64) as f32;
                    right[o + i] = (right[o + i] as f64 + x[i].im / n as f64) as f32;
                }
                report(progress, (done.fetch_add(1, Ordering::Relaxed) + 1) as f64 / total as f64);
            }
            (c0, [left, right])
        })
        .collect();
    let mut out = [vec![0.0f32; out_length], vec![0.0f32; out_length]];
    for (c0, [left, right]) in partials {
        for i in 0..left.len().min(out_length - c0) {
            out[0][c0 + i] = (out[0][c0 + i] as f64 + left[i] as f64) as f32;
            out[1][c0 + i] = (out[1][c0 + i] as f64 + right[i] as f64) as f32;
        }
    }
    out
}

/// Late reverb of the mono feed, stereo output of length
/// input + ir.
pub fn convolve_long_ir(input: &[f32], ir: &AudioBuffer, normalize: bool, progress: Option<Progress>) -> [Vec<f32>; 2] {
    let ir_l = &ir.channels[0];
    let ir_r = if ir.num_channels() > 1 { &ir.channels[1] } else { &ir.channels[0] };
    let scale = if normalize { convolver_normalization_scale(ir) } else { 1.0 };
    let [mut l, mut r] = fft_convolve(input, ir_l, ir_r, scale, progress);
    l.resize(input.len() + ir.len(), 0.0);
    r.resize(input.len() + ir.len(), 0.0);
    [l, r]
}
