//! Loudness (ITU-R BS.1770), true peak, gain and look-ahead limiter.

use crate::{round_half_up, report, AudioBuffer, Progress};
use rayon::prelude::*;
use std::f64::consts::PI;
use std::sync::OnceLock;

const TRUE_PEAK_OVERSAMPLING: usize = 4;
const TRUE_PEAK_TAPS: usize = 16;

fn true_peak_kernels() -> &'static Vec<[f32; TRUE_PEAK_TAPS]> {
    static KERNELS: OnceLock<Vec<[f32; TRUE_PEAK_TAPS]>> = OnceLock::new();
    KERNELS.get_or_init(|| {
        (1..TRUE_PEAK_OVERSAMPLING)
            .map(|phase| {
                let mut kernel = [0.0f32; TRUE_PEAK_TAPS];
                for (j, k) in kernel.iter_mut().enumerate() {
                    let x = j as f64 - (TRUE_PEAK_TAPS / 2) as f64 + 1.0 - phase as f64 / TRUE_PEAK_OVERSAMPLING as f64;
                    let window = 0.5 + 0.5 * ((PI * x) / (TRUE_PEAK_TAPS / 2) as f64).cos();
                    *k = ((if x == 0.0 { 1.0 } else { (PI * x).sin() / (PI * x) }) * window) as f32;
                }
                kernel
            })
            .collect()
    })
}

/// Multiplies every sample by gain.
pub fn apply_gain(buffer: &mut AudioBuffer, gain: f64) {
    buffer.channels.par_iter_mut().for_each(|data| {
        for v in data.iter_mut() {
            *v = (*v as f64 * gain) as f32;
        }
    });
}

/// True peak with 4x oversampling.
pub fn measure_true_peak(buffer: &AudioBuffer) -> f64 {
    let kernels = true_peak_kernels();
    let half = TRUE_PEAK_TAPS / 2;
    let mut peak = 0.0f64;
    for data in &buffer.channels {
        let len = data.len();
        for i in 0..len {
            let abs = (data[i] as f64).abs();
            if abs > peak {
                peak = abs;
            }
            if i < half || i + half >= len {
                continue;
            }
            if abs.max((data[i + 1] as f64).abs()) < peak * 0.5 {
                continue;
            }
            for kernel in kernels {
                let mut sum = 0.0f64;
                for j in 0..TRUE_PEAK_TAPS {
                    sum += kernel[j] as f64 * data[i - half + 1 + j] as f64;
                }
                if sum > peak {
                    peak = sum;
                } else if -sum > peak {
                    peak = -sum;
                }
            }
        }
    }
    peak
}

/// Default ceiling -1 dBTP.
pub fn normalize_peak(buffer: &mut AudioBuffer, ceiling: f64) {
    let peak = measure_true_peak(buffer);
    if peak > ceiling && peak > 0.0 {
        apply_gain(buffer, ceiling / peak);
    }
}

/// K-weighting (BS.1770-4 stage 1 shelf + stage 2 high-pass).
pub(crate) fn k_weighting(data: &[f32], sample_rate: f64) -> Vec<f32> {
    let f0 = 1681.9744509555319;
    let g = 3.99984385397;
    let q = 0.7071752369554193;
    let k = (PI * f0 / sample_rate).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let b0 = (vh + vb * k / q + k * k) / a0;
    let b1 = 2.0 * (k * k - vh) / a0;
    let b2 = (vh - vb * k / q + k * k) / a0;
    let a1 = 2.0 * (k * k - 1.0) / a0;
    let a2 = (1.0 - k / q + k * k) / a0;
    let mut stage1 = vec![0.0f32; data.len()];
    let (mut x1, mut x2, mut y1, mut y2) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for (i, &x) in data.iter().enumerate() {
        let x0 = x as f64;
        let y0 = b0 * x0 + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
        stage1[i] = y0 as f32;
        x2 = x1;
        x1 = x0;
        y2 = y1;
        y1 = y0;
    }
    let f0b = 38.13547087613982;
    let qb = 0.5003270373238773;
    let kb = (PI * f0b / sample_rate).tan();
    let a0b = 1.0 + kb / qb + kb * kb;
    let b0b = 1.0 / a0b;
    let b1b = -2.0 / a0b;
    let b2b = 1.0 / a0b;
    let a1b = 2.0 * (kb * kb - 1.0) / a0b;
    let a2b = (1.0 - kb / qb + kb * kb) / a0b;
    let (mut x1, mut x2, mut y1, mut y2) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for v in stage1.iter_mut() {
        let x0 = *v as f64;
        let y0 = b0b * x0 + b1b * x1 + b2b * x2 - a1b * y1 - a2b * y2;
        *v = y0 as f32;
        x2 = x1;
        x1 = x0;
        y2 = y1;
        y1 = y0;
    }
    stage1
}

/// Integrated loudness (LUFS) with absolute and relative gating.
pub fn measure_integrated_loudness(buffer: &AudioBuffer) -> f64 {
    measure_integrated_loudness_weighted(buffer, None)
}

/// The same with a weight per channel (BS.1770: 1.41 for surround
/// channels, 0 for the LFE; None = all 1).
pub fn measure_integrated_loudness_weighted(buffer: &AudioBuffer, weights: Option<&[f64]>) -> f64 {
    let sample_rate = buffer.sample_rate as f64;
    let step = (round_half_up(0.1 * sample_rate) as usize).max(1);
    let block_size = step * 4;
    let num_segments = buffer.len() / step;
    let per_channel: Vec<Vec<f64>> = buffer
        .channels
        .par_iter()
        .map(|channel| {
            let data = k_weighting(channel, sample_rate);
            (0..num_segments)
                .map(|s| {
                    let mut sum = 0.0f64;
                    for &v in &data[s * step..(s + 1) * step] {
                        sum += v as f64 * v as f64;
                    }
                    sum
                })
                .collect()
        })
        .collect();
    let mut segment_sums = vec![0.0f64; num_segments];
    for (ch, sums) in per_channel.iter().enumerate() {
        match weights {
            None => {
                for (a, b) in segment_sums.iter_mut().zip(sums) {
                    *a += b;
                }
            }
            Some(w) => {
                let w = w.get(ch).copied().unwrap_or(1.0);
                for (a, b) in segment_sums.iter_mut().zip(sums) {
                    *a += b * w;
                }
            }
        }
    }
    let mean_square_from_db = |db: f64| 10f64.powf((db + 0.691) / 10.0);
    let mut block_loudness = Vec::new();
    let mut s = 0;
    while s + 4 <= num_segments {
        let sum_squares =
            (segment_sums[s] + segment_sums[s + 1] + segment_sums[s + 2] + segment_sums[s + 3]) / block_size as f64;
        if sum_squares > 0.0 {
            block_loudness.push(-0.691 + 10.0 * sum_squares.log10());
        }
        s += 1;
    }
    if block_loudness.is_empty() {
        return -70.0;
    }
    let absolute: Vec<f64> = block_loudness.into_iter().filter(|&l| l > -70.0).collect();
    if absolute.is_empty() {
        return -70.0;
    }
    let mut acc = 0.0;
    for &db in &absolute {
        acc += mean_square_from_db(db);
    }
    let avg_after_absolute = 10.0 * (acc / absolute.len() as f64).log10() - 0.691;
    let relative_threshold = avg_after_absolute - 10.0;
    let relative: Vec<f64> = absolute.into_iter().filter(|&l| l > relative_threshold).collect();
    if relative.is_empty() {
        return avg_after_absolute;
    }
    let mut acc = 0.0;
    for &db in &relative {
        acc += mean_square_from_db(db);
    }
    10.0 * (acc / relative.len() as f64).log10() - 0.691
}

pub fn normalize_loudness(buffer: &mut AudioBuffer, target_lufs: f64) {
    normalize_loudness_weighted(buffer, target_lufs, None);
}

pub fn normalize_loudness_weighted(buffer: &mut AudioBuffer, target_lufs: f64, weights: Option<&[f64]>) {
    let measured = measure_integrated_loudness_weighted(buffer, weights);
    if !measured.is_finite() {
        return;
    }
    let gain_db = (target_lufs - measured).clamp(-24.0, 24.0);
    apply_gain(buffer, 10f64.powf(gain_db / 20.0));
}

/// Look-ahead peak limiter (stereo-linked). Returns the largest gain
/// reduction in dB.
pub fn limit_peaks(buffer: &mut AudioBuffer, ceiling: f64, progress: Option<Progress>) -> f64 {
    let sample_rate = buffer.sample_rate as f64;
    let n = buffer.len();
    let lookahead = (round_half_up(0.005 * sample_rate) as usize).max(1);
    let release_coef = 1.0 - (-1.0 / (0.08 * sample_rate)).exp();

    let mut required = vec![1.0f32; n + lookahead];
    let mut needs_limiting = false;
    for i in 0..n {
        let mut peak = 0.0f64;
        for data in &buffer.channels {
            let abs = (data[i] as f64).abs();
            if abs > peak {
                peak = abs;
            }
        }
        if peak > ceiling {
            required[i] = (ceiling / peak) as f32;
            needs_limiting = true;
        }
    }
    report(progress, 0.25);
    if !needs_limiting {
        report(progress, 1.0);
        return 0.0;
    }

    let total = n + lookahead;
    let mut prefix = vec![0.0f32; total];
    let mut suffix = vec![0.0f32; total];
    for i in 0..total {
        prefix[i] = if i % lookahead == 0 { required[i] } else { prefix[i - 1].min(required[i]) };
    }
    for i in (0..total).rev() {
        suffix[i] = if (i + 1) % lookahead == 0 || i == total - 1 { required[i] } else { suffix[i + 1].min(required[i]) };
    }
    let mut held = required;
    for i in 0..n {
        held[i] = suffix[i].min(prefix[i + lookahead - 1]);
    }
    report(progress, 0.5);

    let mut window_sum = lookahead as f64;
    let mut envelope = 1.0f64;
    let mut min_gain = 1.0f64;
    for i in 0..n {
        window_sum += held[i] as f64 - if i >= lookahead { held[i - lookahead] as f64 } else { 1.0 };
        let target = window_sum / lookahead as f64;
        envelope = if target < envelope { target } else { envelope + (target - envelope) * release_coef };
        if envelope < min_gain {
            min_gain = envelope;
        }
        for data in buffer.channels.iter_mut() {
            data[i] = (data[i] as f64 * envelope) as f32;
        }
    }
    report(progress, 1.0);
    20.0 * min_gain.log10()
}
