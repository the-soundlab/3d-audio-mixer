//! Binaural direct sound of the moving source: smoothly varying
//! fractional delay (interaural time difference) followed by the delay-free
//! HRTF filter, interpolated between the two nearest directions per block.

use crate::fft::{fft, C64};
use crate::hrtf::{
    align_grid, capture_elevation, get_hrir_set, hrtf_elevation, shifted, HrirSet, HRIR_DIRECTIONS, HRTF_MAX_ELEVATION_DEG,
    HRTF_MIN_ELEVATION_DEG,
};
use crate::path::SourcePath;
use crate::profile::HrtfProfile;
use crate::room::SPEED_OF_SOUND;
use crate::{round_half_up, report, AudioBuffer, Progress};
use rayon::prelude::*;
use std::f64::consts::PI;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

pub const BINAURAL_BLOCK: usize = 16; // filter is updated every 16 samples
pub const FRAC_DELAY_TAPS: usize = 16;
pub const FRAC_DELAY_STEPS: usize = 256;

/// 16-tap Blackman-windowed sinc for 257 sub-sample positions.
pub fn frac_delay_table() -> &'static [f32] {
    static TABLE: OnceLock<Vec<f32>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = vec![0.0f32; (FRAC_DELAY_STEPS + 1) * FRAC_DELAY_TAPS];
        let half = (FRAC_DELAY_TAPS / 2) as f64;
        for s in 0..=FRAC_DELAY_STEPS {
            let frac = s as f64 / FRAC_DELAY_STEPS as f64;
            let mut sum = 0.0;
            for j in 0..FRAC_DELAY_TAPS {
                let x = j as f64 - half + 1.0 - frac;
                let sinc = if x == 0.0 { 1.0 } else { (PI * x).sin() / (PI * x) };
                let n = (x + half) / FRAC_DELAY_TAPS as f64;
                let window = 0.42 - 0.5 * (2.0 * PI * n).cos() + 0.08 * (4.0 * PI * n).cos();
                table[s * FRAC_DELAY_TAPS + j] = (sinc * window) as f32;
                sum += sinc * window;
            }
            for j in 0..FRAC_DELAY_TAPS {
                let v = table[s * FRAC_DELAY_TAPS + j] as f64 / sum;
                table[s * FRAC_DELAY_TAPS + j] = v as f32;
            }
        }
        table
    })
}

/// Motion of the source.
#[derive(Clone, Copy, Debug)]
pub enum Motion {
    Moving { dir_mul: f64, speed: f64, duration: f64, wobble_amp: f64, wobble_period: f64 },
    Fixed(f64),
}

impl Motion {
    pub fn source_angle(&self, t: f64) -> f64 {
        match *self {
            Motion::Fixed(a) => a,
            Motion::Moving { dir_mul, speed, duration, .. } => dir_mul * (t.min(duration) / speed) * 2.0 * PI,
        }
    }
    pub fn head_yaw(&self, t: f64) -> f64 {
        match *self {
            Motion::Moving { wobble_amp, wobble_period, .. } if wobble_amp != 0.0 => {
                wobble_amp * ((2.0 * PI * t) / wobble_period).sin()
            }
            _ => 0.0,
        }
    }
}

/// Sum of a[i] * b[i] in f64 with four lanes (vectorizable).
#[inline]
fn dot_f64(a: &[f32], b: &[f32]) -> f64 {
    let n = a.len().min(b.len());
    let (a, b) = (&a[..n], &b[..n]);
    let mut acc = [0.0f64; 4];
    let chunks = n / 4;
    for c in 0..chunks {
        let i = c * 4;
        acc[0] += a[i] as f64 * b[i] as f64;
        acc[1] += a[i + 1] as f64 * b[i + 1] as f64;
        acc[2] += a[i + 2] as f64 * b[i + 2] as f64;
        acc[3] += a[i + 3] as f64 * b[i + 3] as f64;
    }
    let mut sum = (acc[0] + acc[1]) + (acc[2] + acc[3]);
    for i in chunks * 4..n {
        sum += a[i] as f64 * b[i] as f64;
    }
    sum
}

struct Segment<'a> {
    inputs: [&'a [f32]; 2],
    sample_rate: f64,
    b0: usize,
    b1: usize,
    out_length: usize,
    set: &'a HrirSet,
    motion: Motion,
}

/// One segment of blocks [b0, b1); returns left/right for samples
/// [b0 * block, min(outLength, b1 * block)).
fn segment_kernel(s: &Segment) -> [Vec<f32>; 2] {
    let block = BINAURAL_BLOCK;
    let grid_n = HRIR_DIRECTIONS;
    let filter_length = s.set.length;
    let frac_table = frac_delay_table();
    let in_length = s.inputs[0].len() as i64;
    let n0 = s.b0 * block;
    let n1 = s.out_length.min(s.b1 * block);
    let d_start = n0.saturating_sub(filter_length - 1);
    let b_start = d_start / block;

    let mut grid_positions = vec![0.0f64; s.b1 - b_start + 1];
    for b in b_start..=s.b1 {
        let t = (b * block) as f64 / s.sample_rate;
        let theta = s.motion.source_angle(t) + s.motion.head_yaw(t);
        let pos = (theta / (2.0 * PI)) * grid_n as f64;
        grid_positions[b - b_start] = ((pos % grid_n as f64) + grid_n as f64) % grid_n as f64;
    }
    let interpolate_delay = |ear_delays: &[f64], pos: f64| {
        let i0 = (pos.floor() as usize) % grid_n;
        let i1 = (i0 + 1) % grid_n;
        let w = pos - pos.floor();
        ear_delays[i0] * (1.0 - w) + ear_delays[i1] * w
    };

    let half = (FRAC_DELAY_TAPS / 2) as i64;
    let mut out = [vec![0.0f32; n1 - n0], vec![0.0f32; n1 - n0]];
    let mut delayed = vec![0.0f32; n1 - d_start];
    // Filter reversed, so the FIR is a forward dot product.
    let mut filter_rev = vec![0.0f32; filter_length];
    for ear in 0..2 {
        let x = s.inputs[ear];
        let ear_delays = &s.set.delays[ear];
        let ear_filters = &s.set.filters[ear];

        // Pass 1: smoothly varying fractional delay.
        for b in b_start..s.b1 {
            let bn0 = b * block;
            let bn1 = s.out_length.min(bn0 + block);
            let d0 = interpolate_delay(ear_delays, grid_positions[b - b_start]);
            let d1 = interpolate_delay(ear_delays, grid_positions[b + 1 - b_start]);
            for n in bn0.max(d_start)..bn1 {
                let t = n as f64 - (d0 + ((d1 - d0) * (n - bn0) as f64) / block as f64);
                let i = t.floor();
                let kernel_offset = round_half_up((t - i) * FRAC_DELAY_STEPS as f64) as usize * FRAC_DELAY_TAPS;
                let first = i as i64 - half + 1;
                let kernel = &frac_table[kernel_offset..kernel_offset + FRAC_DELAY_TAPS];
                let mut acc = 0.0f64;
                if first >= 0 && first + FRAC_DELAY_TAPS as i64 <= in_length {
                    let xs = &x[first as usize..first as usize + FRAC_DELAY_TAPS];
                    for j in 0..FRAC_DELAY_TAPS {
                        acc += kernel[j] as f64 * xs[j] as f64;
                    }
                } else {
                    for j in 0..FRAC_DELAY_TAPS {
                        let idx = first + j as i64;
                        if idx >= 0 && idx < in_length {
                            acc += kernel[j] as f64 * x[idx as usize] as f64;
                        }
                    }
                }
                delayed[n - d_start] = acc as f32;
            }
        }

        // Pass 2: FIR with the interpolated delay-free response.
        let y = &mut out[ear];
        for b in s.b0..s.b1 {
            let bn0 = b * block;
            let bn1 = s.out_length.min(bn0 + block);
            let p0 = grid_positions[b - b_start];
            let mut p1 = grid_positions[b + 1 - b_start];
            if p1 - p0 > grid_n as f64 / 2.0 {
                p1 -= grid_n as f64;
            } else if p0 - p1 > grid_n as f64 / 2.0 {
                p1 += grid_n as f64;
            }
            let pos = (((p0 + p1) / 2.0) % grid_n as f64 + grid_n as f64) % grid_n as f64;
            let i0 = (pos.floor() as usize) % grid_n;
            let i1 = (i0 + 1) % grid_n;
            let w = pos - pos.floor();
            let (fa, fb) = (&ear_filters[i0], &ear_filters[i1]);
            for k in 0..filter_length {
                filter_rev[filter_length - 1 - k] = (fa[k] as f64 * (1.0 - w) + fb[k] as f64 * w) as f32;
            }
            for n in bn0..bn1 {
                let k_max = filter_length.min(n + 1);
                // sum over k < kMax of filter[k] * delayed[n - k]
                let first = n + 1 - k_max; // = n - (kMax - 1)
                let acc = dot_f64(&filter_rev[filter_length - k_max..], &delayed[first - d_start..n + 1 - d_start]);
                y[n - n0] = acc as f32;
            }
        }
    }
    out
}

/// HRIR sets for several elevations, aligned so that they can be blended:
/// every set's filters are shifted to a common pre-roll (the shift is taken
/// off its delays) and all delays get the same extra `base` so none becomes
/// negative. Since 1.12.0 also to a fraction of a sample: each filter is
/// moved by its cross-correlation lag against the same direction of the set
/// below (smoothed over the neighbouring directions, `lags`, put back into
/// the delays) - otherwise sets 3 degrees apart were up to 1.8 samples
/// apart and their blend lost treble while a path moved up or down
/// (examples/probe_blend).
pub struct PathSets {
    pub sets: Vec<Arc<HrirSet>>,
    /// HRTF elevation of sets[0] and the step between sets (deg).
    pub el0: f64,
    pub step: f64,
    /// Filter shift per set.
    pub offsets: Vec<usize>,
    pub base: f64,
    /// Common filter length.
    pub length: usize,
    /// Typical latency of the output (samples).
    pub latency: i64,
    /// How far each filter was moved earlier (samples; set, ear, direction).
    pub lags: Vec<[Vec<f64>; 2]>,
}

/// Directions on each side that smooth the lags between two sets.
const SET_LAG_RADIUS: i64 = 4;

/// Lag of b's filters behind a's (samples) per ear and direction: the
/// cross-correlation peak, averaged over the neighbouring directions
/// weighted by its height, both placed at the common pre-roll by their
/// offsets.
fn set_lags(a: &HrirSet, oa: usize, b: &HrirSet, ob: usize) -> [Vec<f64>; 2] {
    [0, 1].map(|ear| {
        let raw: Vec<(f64, f64)> = (0..HRIR_DIRECTIONS).map(|i| {
            let (fa, fb) = (&a.filters[ear][i], &b.filters[ear][i]);
            let corr = |lag: i64| -> f64 {
                let mut s = 0.0;
                for (k, &va) in fa.iter().enumerate() {
                    let x = k as i64 + oa as i64 + lag - ob as i64;
                    if x >= 0 && (x as usize) < fb.len() {
                        s += va as f64 * fb[x as usize] as f64;
                    }
                }
                s
            };
            let (mut best_lag, mut best) = (0i64, f64::NEG_INFINITY);
            for lag in -3..=3 {
                let c = corr(lag);
                if c > best {
                    best = c;
                    best_lag = lag;
                }
            }
            if best <= 0.0 {
                return (0.0, 0.0);
            }
            let (cm, cp) = (corr(best_lag - 1), corr(best_lag + 1));
            let denom = cm - 2.0 * best + cp;
            let fine = if denom < 0.0 { (0.5 * (cm - cp) / denom).clamp(-0.5, 0.5) } else { 0.0 };
            (best_lag as f64 + fine, best)
        }).collect();
        let n = HRIR_DIRECTIONS as i64;
        (0..n)
            .map(|i| {
                let (mut sum, mut weight) = (0.0f64, 0.0f64);
                for k in -SET_LAG_RADIUS..=SET_LAG_RADIUS {
                    let (lag, w) = raw[((i + k + n) % n) as usize];
                    let w = w * (SET_LAG_RADIUS + 1 - k.abs()) as f64;
                    sum += lag * w;
                    weight += w;
                }
                if weight > 0.0 {
                    align_grid(sum / weight)
                } else {
                    0.0
                }
            })
            .collect()
    })
}

impl PathSets {
    /// Sets covering the HRTF elevations el_min..el_max (deg).
    pub fn new(profile: &HrtfProfile, sample_rate: u32, el_min: f64, el_max: f64, contrast: f64) -> PathSets {
        let span = (el_max - el_min).max(0.0);
        let count = if span < 0.5 { 1 } else { (span / PATH_ELEVATION_STEP).ceil() as usize + 1 };
        let step = if count > 1 { span / (count - 1) as f64 } else { 1.0 };
        let el0 = if count > 1 { el_min } else { (el_min + el_max) / 2.0 };
        let sets: Vec<Arc<HrirSet>> = (0..count)
            .into_par_iter()
            .map(|j| get_hrir_set(profile, sample_rate, (el0 + step * j as f64) * PI / 180.0, contrast))
            .collect();
        let common = sets.iter().map(|s| s.pre_roll).max().unwrap_or(0);
        let offsets: Vec<usize> = sets.iter().map(|s| (common - s.pre_roll) as usize).collect();
        // the rest of the alignment, to a fraction of a sample (the middle
        // set stays as it is)
        let steps: Vec<[Vec<f64>; 2]> =
            (1..count).into_par_iter().map(|j| set_lags(&sets[j - 1], offsets[j - 1], &sets[j], offsets[j])).collect();
        let mut lags: Vec<[Vec<f64>; 2]> = vec![[vec![0.0; HRIR_DIRECTIONS], vec![0.0; HRIR_DIRECTIONS]]; count];
        for j in 1..count {
            for ear in 0..2 {
                for i in 0..HRIR_DIRECTIONS {
                    lags[j][ear][i] = lags[j - 1][ear][i] + steps[j - 1][ear][i];
                }
            }
        }
        let middle = lags[count / 2].clone();
        for l in lags.iter_mut() {
            for ear in 0..2 {
                for i in 0..HRIR_DIRECTIONS {
                    l[ear][i] -= middle[ear][i];
                }
            }
        }
        // sets that come later (HrirSet::pad) set the time for all, so the
        // delay doesn't jump between elevations
        let max_pad = sets.iter().map(|s| s.pad).max().unwrap_or(0);
        let mid_pad = sets[count / 2].pad;
        let sets: Vec<Arc<HrirSet>> = sets
            .into_par_iter()
            .zip(lags.par_iter())
            .map(|(s, lag)| {
                let later = (max_pad - s.pad) as f64;
                if later == 0.0 && lag.iter().all(|l| l.iter().all(|v| v.abs() < 1e-3)) {
                    return s;
                }
                let filters = [0, 1].map(|ear| {
                    s.filters[ear].iter().zip(&lag[ear]).map(|(f, &l)| shifted(f, l, f.len())).collect::<Vec<Vec<f32>>>()
                });
                let delays =
                    [0, 1].map(|ear| s.delays[ear].iter().zip(&lag[ear]).map(|(&d, &l)| (d + l + later).max(0.0)).collect::<Vec<f64>>());
                Arc::new(HrirSet { delays, filters, length: s.length, latency: s.latency, pre_roll: s.pre_roll, pad: max_pad })
            })
            .collect();
        let base = offsets.iter().copied().max().unwrap_or(0) as f64;
        let length = sets.iter().zip(&offsets).map(|(s, &o)| s.length + o).max().unwrap_or(1);
        let mid = &sets[count / 2];
        let latency = mid.latency + (max_pad - mid_pad) + base as i64;
        PathSets { sets, el0, step, offsets, base, length, latency, lags }
    }

    pub(crate) fn el_position(&self, el_deg: f64) -> f64 {
        if self.sets.len() == 1 {
            return 0.0;
        }
        ((el_deg - self.el0) / self.step).clamp(0.0, (self.sets.len() - 1) as f64)
    }

    pub(crate) fn delay(&self, ear: usize, j: usize, i: usize) -> f64 {
        self.sets[j].delays[ear][i] + self.base - self.offsets[j] as f64
    }

    fn max_delay(&self) -> f64 {
        let mut m = 0.0f64;
        for j in 0..self.sets.len() {
            for ear in 0..2 {
                for i in 0..HRIR_DIRECTIONS {
                    m = m.max(self.delay(ear, j, i));
                }
            }
        }
        m
    }

    /// Delay (samples) and level of the "middle" signal (the same on both
    /// ears): it starts when the sound from the front reaches the ears and
    /// has the broadband level of the front response (set nearest to ear
    /// level), so going from the front into the middle neither jumps in
    /// time nor in level.
    pub fn centre_alignment(&self) -> (f64, f64) {
        let j = self.el_position(0.0).round() as usize;
        let front = HRIR_DIRECTIONS / 2;
        let set = &self.sets[j];
        let onset = (self.delay(0, j, front) + self.delay(1, j, front)) / 2.0 + (self.offsets[j] as i64 + set.pre_roll) as f64
            - (self.lags[j][0][front] + self.lags[j][1][front]) / 2.0;
        let energy: f64 =
            (0..2).map(|ear| set.filters[ear][front].iter().map(|&v| v as f64 * v as f64).sum::<f64>()).sum::<f64>() / 2.0;
        (onset.max(0.0), energy.sqrt())
    }
}

/// Adds the "middle" signal (see PathSets::centre_alignment) for the
/// samples [n0, n0 + out[0].len()): the mean of the input channels,
/// delayed by `delay(n)` (fractional) and scaled by `gain(n)`, the same to
/// every channel of `out`.
pub(crate) fn add_centre(inputs: [&[f32]; 2], out: &mut [Vec<f32>], n0: usize, delay: impl Fn(usize) -> f64, gain: impl Fn(usize) -> f64) {
    let frac_table = frac_delay_table();
    let half = (FRAC_DELAY_TAPS / 2) as i64;
    let in_length = inputs[0].len() as i64;
    let same = std::ptr::eq(inputs[0].as_ptr(), inputs[1].as_ptr());
    for k in 0..out[0].len() {
        let n = n0 + k;
        let g = gain(n);
        if g == 0.0 {
            continue;
        }
        let t = n as f64 - delay(n);
        let i = t.floor();
        let kernel_offset = round_half_up((t - i) * FRAC_DELAY_STEPS as f64) as usize * FRAC_DELAY_TAPS;
        let kernel = &frac_table[kernel_offset..kernel_offset + FRAC_DELAY_TAPS];
        let first = i as i64 - half + 1;
        let mut acc = 0.0f64;
        for (j, &kv) in kernel.iter().enumerate() {
            let idx = first + j as i64;
            if idx >= 0 && idx < in_length {
                let x = if same { inputs[0][idx as usize] as f64 } else { 0.5 * (inputs[0][idx as usize] as f64 + inputs[1][idx as usize] as f64) };
                acc += kv as f64 * x;
            }
        }
        let v = acc * g;
        for ch in out.iter_mut() {
            ch[k] = (ch[k] as f64 + v) as f32;
        }
    }
}

/// Taps of the filters that lift the middle above / below the head.
pub const CENTRE_LIFT_TAPS: usize = 256;
/// Largest boost / cut of those filters (dB; 15 until 1.9.0 - the real
/// zenith's notches above 12 kHz lie up to 22 dB below the plain middle).
const CENTRE_LIFT_LIMIT_DB: f64 = 24.0;
/// Steps of the colouring between the plain middle and the full lift: step
/// j has the magnitude |H|^(j/STEPS), so neighbours differ by at most
/// 24/12 dB and blend without cancelling each other.
pub const CENTRE_LIFT_STEPS: usize = 12;

/// Power spectrum smoothed over `fraction` of an octave.
fn smooth_power(p: &[f64], fraction: f64) -> Vec<f64> {
    let n = p.len();
    let mut prefix = vec![0.0f64; n + 1];
    for k in 0..n {
        prefix[k + 1] = prefix[k] + p[k];
    }
    let r = 2f64.powf(fraction / 2.0);
    (0..n)
        .map(|k| {
            let lo = ((k as f64 / r).floor() as usize).min(k);
            let hi = ((k as f64 * r).ceil() as usize).max(k).min(n - 1);
            (prefix[hi + 1] - prefix[lo]) / (hi + 1 - lo) as f64
        })
        .collect()
}

/// Filters that move the middle of the head ("like mono") straight up or
/// down (user wish: "Mitte, 2 Meter über dem Kopf"). The plain middle is
/// the mono signal at the broadband level of the front response at ear
/// level (PathSets::centre_alignment) - flat, no colouring. Lifted fully
/// (SourcePath::centre_lift = 1) it gets the magnitude of the real response
/// from straight above, per ear: the profile's zenith measurement
/// (HrtfProfile::zenith) divided by the plain middle's level, so the
/// result is the measured response itself (relative to a source in front
/// it is as loud and as coloured as in the measurement). Profiles without
/// a zenith measurement use their highest ring (front and back, without
/// front/back enhancement) the same way; below the head the lowest ring.
/// Smoothed to 1/6 octave, limited to +-24 dB, minimum phase (no delay of
/// its own, so no time difference between the ears).
///
/// Until 1.9.0 the full colouring was only the difference between the
/// highest ring and the front, laid onto the flat middle - up to 14 dB
/// away from the real +90deg measurement (SADIE II H3, HUTUBS 86;
/// examples/probe_zenith.rs), user report "über dem Kopf klingt nicht wie in
/// echt".
///
/// On the way from the middle of the head up or down (centre_lift between
/// 0 and 1) the colouring grows in CENTRE_LIFT_STEPS steps, each minimum
/// phase; a lift between two steps blends those two. Until 1.8.0 the plain
/// middle was faded into the fully coloured one instead: where the
/// filter's phase turns the two cancelled (below the head up to -10 dB, a
/// notch wandering around 6 kHz - user report "Frequenz-Zischgeräusche"
/// moving the middle up and down). The plain middle (lift 0) is unchanged.
pub struct CentreLift {
    /// [above, below][ear][j - 1]: the filter of step j (1..=CENTRE_LIFT_STEPS,
    /// the last is the full colouring), CENTRE_LIFT_TAPS taps.
    steps: [[Vec<Vec<f32>>; 2]; 2],
}

impl CentreLift {
    pub fn new(profile: &HrtfProfile, sample_rate: u32, contrast: f64, height_correction: bool) -> CentreLift {
        const N: usize = 2048;
        let front = HRIR_DIRECTIONS / 2;
        let power = |hs: &[&[f32]]| -> Vec<f64> {
            let mut p = vec![0.0f64; N / 2 + 1];
            for h in hs {
                let mut buf = vec![C64::new(0.0, 0.0); N];
                for (b, &v) in buf.iter_mut().zip(h.iter()) {
                    *b = C64::new(v as f64, 0.0);
                }
                fft(&mut buf, false);
                for (pk, b) in p.iter_mut().zip(&buf) {
                    *pk += b.norm_sqr() / hs.len() as f64;
                }
            }
            smooth_power(&p, 1.0 / 6.0)
        };
        // the level of the plain middle (as PathSets::centre_alignment)
        let level_set = get_hrir_set(profile, sample_rate, 0.0, contrast);
        let plain = ((0..2)
            .map(|ear| level_set.filters[ear][front].iter().map(|&v| v as f64 * v as f64).sum::<f64>())
            .sum::<f64>()
            / 2.0)
            .sqrt()
            .max(1e-12);
        let limit = 10f64.powf(CENTRE_LIFT_LIMIT_DB / 20.0);
        let filter = |mag: &[f64]| -> Vec<f32> {
            let spectrum = crate::virtualize::minimum_phase_spectrum(mag, N);
            let mut full = vec![C64::new(0.0, 0.0); N];
            for (k, &c) in spectrum.iter().enumerate() {
                full[k] = c;
                if k > 0 && k < N / 2 {
                    full[N - k] = c.conj();
                }
            }
            fft(&mut full, true);
            let fade = CENTRE_LIFT_TAPS / 4;
            (0..CENTRE_LIFT_TAPS)
                .map(|k| {
                    let mut v = full[k].re / N as f64;
                    if k + fade >= CENTRE_LIFT_TAPS {
                        let x = (k + fade - CENTRE_LIFT_TAPS + 1) as f64 / fade as f64;
                        v *= 0.5 + 0.5 * (PI * x).cos();
                    }
                    v as f32
                })
                .collect()
        };
        let steps = |p: &[f64]| -> Vec<Vec<f32>> {
            let mag: Vec<f64> = p.iter().map(|a| (a.sqrt() / plain).clamp(1.0 / limit, limit)).collect();
            (1..=CENTRE_LIFT_STEPS)
                .map(|j| {
                    if j == CENTRE_LIFT_STEPS {
                        filter(&mag)
                    } else {
                        let e = j as f64 / CENTRE_LIFT_STEPS as f64;
                        filter(&mag.iter().map(|m| m.powf(e)).collect::<Vec<f64>>())
                    }
                })
                .collect()
        };
        // the ring's own responses (only their magnitude counts): the set's
        // filters are shifted per ear by a fraction of a sample, so the two
        // ears of mirror-symmetric data (Standard) would no longer be
        // exactly equal
        let ring = |elevation: f64| -> [Vec<f64>; 2] {
            let deg = hrtf_elevation(elevation, height_correction).to_degrees().clamp(HRTF_MIN_ELEVATION_DEG, HRTF_MAX_ELEVATION_DEG);
            let raw = capture_elevation(profile, sample_rate as f64, deg);
            [0, 1].map(|ear| power(&[&raw[front][ear], &raw[0][ear]]))
        };
        let above = match profile.zenith() {
            Some(z) => [power(&[&z[0]]), power(&[&z[1]])],
            None => ring(PI / 2.0),
        };
        let below = ring(-PI / 2.0);
        CentreLift { steps: [[steps(&above[0]), steps(&above[1])], [steps(&below[0]), steps(&below[1])]] }
    }

    /// The full colouring of one side (0 above, 1 below) and ear.
    pub fn full(&self, side: usize, ear: usize) -> &[f32] {
        &self.steps[side][ear][CENTRE_LIFT_STEPS - 1]
    }

    /// The filter of `ear` for `lift` (-1..1, above +; 0 = a unit impulse),
    /// reversed (last tap first) into `rev` (CENTRE_LIFT_TAPS long).
    pub fn reversed(&self, lift: f64, ear: usize, rev: &mut [f32]) {
        let taps = CENTRE_LIFT_TAPS;
        let steps = &self.steps[if lift > 0.0 { 0 } else { 1 }][ear];
        let pos = lift.abs().min(1.0) * CENTRE_LIFT_STEPS as f64;
        let j = pos.floor() as usize;
        let w = pos - j as f64;
        if j >= CENTRE_LIFT_STEPS || (j > 0 && w == 0.0) {
            for (r, &v) in rev.iter_mut().rev().zip(&steps[j.min(CENTRE_LIFT_STEPS) - 1]) {
                *r = v;
            }
            return;
        }
        // between step j (0 = no colouring) and j + 1
        let upper = &steps[j];
        for k in 0..taps {
            let lower = if j == 0 {
                if k == 0 {
                    1.0
                } else {
                    0.0
                }
            } else {
                steps[j - 1][k] as f64
            };
            rev[taps - 1 - k] = (lower * (1.0 - w) + upper[k] as f64 * w) as f32;
        }
    }
}

/// Elevation step between the blended sets of a moving source (deg).
pub const PATH_ELEVATION_STEP: f64 = 3.0;

/// Direct sound of a source on any path (see path.rs).
pub struct PathDirect<'a> {
    pub path: &'a SourcePath,
    pub sets: &'a PathSets,
    pub height_correction: bool,
    /// Gain = gain_reference / max(distance, gain_min_distance).
    pub gain_reference: f64,
    pub gain_min_distance: f64,
    /// Distance without propagation delay (closest point of the path).
    pub delay_reference: f64,
    /// Share of the propagation delay that follows the distance (Doppler
    /// pitch shift while moving; 0 = none, 1 = physical).
    pub doppler: f64,
    /// CentreLift (paths through the middle of the head).
    pub lift_filters: Option<&'a CentreLift>,
}

#[derive(Clone, Copy)]
struct PathState {
    az: f64,
    el: f64,
    extra: f64,
    gain: f64,
    /// Share of the "middle" (same signal on both ears), 0..1.
    centre: f64,
    /// The middle above (+) / below (-) the head, -1..1 (SourcePath::centre_lift;
    /// also where the middle has no share: its filter rings on there).
    lift: f64,
}

impl PathDirect<'_> {
    fn state(&self, t: f64, sample_rate: f64) -> PathState {
        let (azimuth, elevation, r) = self.path.polar(t);
        let theta = azimuth + self.path.head_yaw(t, self.height_correction);
        let n = HRIR_DIRECTIONS as f64;
        let pos = (theta / (2.0 * PI)) * n;
        let el_deg = hrtf_elevation(elevation, self.height_correction) * 180.0 / PI;
        let centre = self.path.centre_share(t);
        let level_r = if centre > 0.0 { self.path.level_distance(t, self.gain_min_distance) } else { r };
        PathState {
            az: ((pos % n) + n) % n,
            el: self.sets.el_position(el_deg),
            extra: if self.doppler > 0.0 {
                self.doppler * ((r - self.delay_reference).max(0.0) / SPEED_OF_SOUND) * sample_rate
            } else {
                0.0
            },
            gain: self.gain_reference / level_r.max(self.gain_min_distance) * self.path.presence(t),
            centre,
            lift: self.path.centre_lift(t),
        }
    }

    fn ear_delay(&self, ear: usize, s: &PathState) -> f64 {
        let n = HRIR_DIRECTIONS;
        let i0 = (s.az.floor() as usize) % n;
        let i1 = (i0 + 1) % n;
        let w = s.az - s.az.floor();
        let j0 = s.el.floor() as usize;
        let j1 = (j0 + 1).min(self.sets.sets.len() - 1);
        let v = s.el - j0 as f64;
        let at = |j: usize| self.sets.delay(ear, j, i0) * (1.0 - w) + self.sets.delay(ear, j, i1) * w;
        at(j0) * (1.0 - v) + at(j1) * v + s.extra
    }

    fn segment(&self, inputs: [&[f32]; 2], sample_rate: f64, b0: usize, b1: usize, out_length: usize) -> [Vec<f32>; 2] {
        let block = BINAURAL_BLOCK;
        let grid_n = HRIR_DIRECTIONS;
        let filter_length = self.sets.length;
        let frac_table = frac_delay_table();
        let in_length = inputs[0].len() as i64;
        let n0 = b0 * block;
        let n1 = out_length.min(b1 * block);
        let has_centre = self.path.has_centre();
        // (the middle above/below the head needs the history of its filter)
        let history = if has_centre { filter_length.max(CENTRE_LIFT_TAPS) } else { filter_length };
        let d_start = n0.saturating_sub(history - 1);
        let b_start = d_start / block;
        let states: Vec<PathState> =
            (b_start..=b1).map(|b| self.state((b * block) as f64 / sample_rate, sample_rate)).collect();

        let half = (FRAC_DELAY_TAPS / 2) as i64;
        let mut out = [vec![0.0f32; n1 - n0], vec![0.0f32; n1 - n0]];
        let mut delayed = vec![0.0f32; n1 - d_start];
        let mut filter_rev = vec![0.0f32; filter_length];
        let mut filter_acc = vec![0.0f64; filter_length];
        for ear in 0..2 {
            let x = inputs[ear];
            // Pass 1: varying delay (direction + distance) and gain.
            for b in b_start..b1 {
                let bn0 = b * block;
                let bn1 = out_length.min(bn0 + block);
                let (s0, s1) = (&states[b - b_start], &states[b + 1 - b_start]);
                let d0 = self.ear_delay(ear, s0);
                let d1 = self.ear_delay(ear, s1);
                for n in bn0.max(d_start)..bn1 {
                    let f = (n - bn0) as f64 / block as f64;
                    let t = n as f64 - (d0 + (d1 - d0) * f);
                    let i = t.floor();
                    let kernel_offset = round_half_up((t - i) * FRAC_DELAY_STEPS as f64) as usize * FRAC_DELAY_TAPS;
                    let first = i as i64 - half + 1;
                    let kernel = &frac_table[kernel_offset..kernel_offset + FRAC_DELAY_TAPS];
                    let mut acc = 0.0f64;
                    if first >= 0 && first + FRAC_DELAY_TAPS as i64 <= in_length {
                        let xs = &x[first as usize..first as usize + FRAC_DELAY_TAPS];
                        for j in 0..FRAC_DELAY_TAPS {
                            acc += kernel[j] as f64 * xs[j] as f64;
                        }
                    } else {
                        for j in 0..FRAC_DELAY_TAPS {
                            let idx = first + j as i64;
                            if idx >= 0 && idx < in_length {
                                acc += kernel[j] as f64 * x[idx as usize] as f64;
                            }
                        }
                    }
                    let mut g = s0.gain + (s1.gain - s0.gain) * f;
                    if has_centre {
                        g *= 1.0 - (s0.centre + (s1.centre - s0.centre) * f);
                    }
                    delayed[n - d_start] = (acc * g) as f32;
                }
            }

            // Pass 2: FIR blended from the 4 nearest responses.
            let y = &mut out[ear];
            for b in b0..b1 {
                let bn0 = b * block;
                let bn1 = out_length.min(bn0 + block);
                let (s0, s1) = (&states[b - b_start], &states[b + 1 - b_start]);
                let (p0, mut p1) = (s0.az, s1.az);
                if p1 - p0 > grid_n as f64 / 2.0 {
                    p1 -= grid_n as f64;
                } else if p0 - p1 > grid_n as f64 / 2.0 {
                    p1 += grid_n as f64;
                }
                let pos = (((p0 + p1) / 2.0) % grid_n as f64 + grid_n as f64) % grid_n as f64;
                let i0 = (pos.floor() as usize) % grid_n;
                let i1 = (i0 + 1) % grid_n;
                let w = pos - pos.floor();
                let el = (s0.el + s1.el) / 2.0;
                let j0 = el.floor() as usize;
                let j1 = (j0 + 1).min(self.sets.sets.len() - 1);
                let v = el - j0 as f64;
                filter_acc.iter_mut().for_each(|a| *a = 0.0);
                for (j, wj) in [(j0, 1.0 - v), (j1, v)] {
                    if wj == 0.0 {
                        continue;
                    }
                    let set = &self.sets.sets[j];
                    let off = self.sets.offsets[j];
                    for (i, wi) in [(i0, 1.0 - w), (i1, w)] {
                        let g = wj * wi;
                        if g == 0.0 {
                            continue;
                        }
                        for (k, &h) in set.filters[ear][i].iter().enumerate() {
                            filter_acc[k + off] += h as f64 * g;
                        }
                    }
                }
                for k in 0..filter_length {
                    filter_rev[filter_length - 1 - k] = filter_acc[k] as f32;
                }
                for n in bn0..bn1 {
                    let k_max = filter_length.min(n + 1);
                    let first = n + 1 - k_max;
                    let acc = dot_f64(&filter_rev[filter_length - k_max..], &delayed[first - d_start..n + 1 - d_start]);
                    y[n - n0] = acc as f32;
                }
            }
        }
        // The middle: the same signal on both ears; above/below the head
        // through the lift filter of the block (CentreLift).
        if has_centre && states.iter().any(|s| s.centre > 0.0) {
            let (centre_delay, centre_gain) = self.sets.centre_alignment();
            let at = |n: usize| {
                let b = (n / block).max(b_start);
                let (s0, s1) = (&states[b - b_start], &states[b + 1 - b_start]);
                ((n - b * block) as f64 / block as f64, s0, s1)
            };
            let delay = |n: usize| {
                let (f, s0, s1) = at(n);
                centre_delay + s0.extra + (s1.extra - s0.extra) * f
            };
            let gain = |n: usize, part: &dyn Fn(f64) -> f64| {
                let (f, s0, s1) = at(n);
                let lift = s0.lift + (s1.lift - s0.lift) * f;
                (s0.gain + (s1.gain - s0.gain) * f) * (s0.centre + (s1.centre - s0.centre) * f) * centre_gain * part(lift)
            };
            match self.lift_filters {
                None => add_centre(inputs, &mut out, n0, delay, |n| gain(n, &|l| 1.0 - l.abs())),
                Some(lift) => {
                    // blocks at ear level (lift 0) get the plain middle, the
                    // others the filter of their mean lift; its history is
                    // the plain middle signal before
                    let lifted = |b: usize| states[b - b_start].lift != 0.0 || states[b + 1 - b_start].lift != 0.0;
                    add_centre(inputs, &mut out, n0, delay, |n| if lifted(n / block) { 0.0 } else { gain(n, &|l| 1.0 - l.abs()) });
                    if (b0..b1).any(lifted) {
                        let taps = CENTRE_LIFT_TAPS;
                        let c0 = n0.saturating_sub(taps - 1);
                        let mut middle = vec![0.0f32; n1 - c0];
                        add_centre(inputs, std::slice::from_mut(&mut middle), c0, delay, |n| gain(n, &|_| 1.0));
                        let mut rev = vec![0.0f32; taps];
                        for b in (b0..b1).filter(|&b| lifted(b)) {
                            let (bn0, bn1) = (b * block, out_length.min(b * block + block));
                            // (nothing of the middle within the filter's reach)
                            if middle[(bn0 + 1).saturating_sub(taps).max(c0) - c0..bn1 - c0].iter().all(|&v| v == 0.0) {
                                continue;
                            }
                            let l = (states[b - b_start].lift + states[b + 1 - b_start].lift) / 2.0;
                            for (ear, ch) in out.iter_mut().enumerate() {
                                lift.reversed(l, ear, &mut rev);
                                for n in bn0..bn1 {
                                    let idx = n - c0;
                                    let len = (idx + 1).min(taps);
                                    let acc = dot_f64(&rev[taps - len..], &middle[idx + 1 - len..idx + 1]);
                                    if acc != 0.0 {
                                        ch[n - n0] = (ch[n - n0] as f64 + acc) as f32;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// Renders the source on its path (stereo input: left to the left ear).
    pub fn render(&self, source: &AudioBuffer, progress: Option<Progress>) -> AudioBuffer {
        let sample_rate = source.sample_rate;
        let sr = sample_rate as f64;
        let in_length = source.len();
        // (room for the full physical delay; also for stronger settings)
        let ranges_extra = self.doppler.max(1.0)
            * ((self.path.ranges(self.height_correction).r_max - self.delay_reference).max(0.0) / SPEED_OF_SOUND)
            * sr;
        let out_length = in_length + self.sets.length + (self.sets.max_delay() + ranges_extra).ceil() as usize + 4;
        let inputs = [
            source.channels[0].as_slice(),
            source.channels[if source.num_channels() > 1 { 1 } else { 0 }].as_slice(),
        ];
        let num_blocks = out_length.div_ceil(BINAURAL_BLOCK);
        let blocks_per_segment = (5 * sample_rate as usize).div_ceil(BINAURAL_BLOCK);
        let segments: Vec<(usize, usize)> = (0..num_blocks)
            .step_by(blocks_per_segment)
            .map(|b0| (b0, num_blocks.min(b0 + blocks_per_segment)))
            .collect();
        let done = AtomicUsize::new(0);
        let total = segments.len();
        let results: Vec<[Vec<f32>; 2]> = segments
            .par_iter()
            .map(|&(b0, b1)| {
                report(progress, done.load(Ordering::Relaxed) as f64 / total as f64);
                let r = self.segment(inputs, sr, b0, b1, out_length);
                report(progress, (done.fetch_add(1, Ordering::Relaxed) + 1) as f64 / total as f64);
                r
            })
            .collect();
        let mut output = AudioBuffer::new(2, out_length, sample_rate);
        for (&(b0, _), [left, right]) in segments.iter().zip(results) {
            let n0 = b0 * BINAURAL_BLOCK;
            output.channels[0][n0..n0 + left.len()].copy_from_slice(&left);
            output.channels[1][n0..n0 + right.len()].copy_from_slice(&right);
        }
        report(progress, 1.0);
        output
    }
}

/// Renders the moving source binaurally (stereo input: left channel to the
/// left ear, right to the right).
pub fn render_binaural(source: &AudioBuffer, set: &HrirSet, motion: Motion, progress: Option<Progress>) -> AudioBuffer {
    let sample_rate = source.sample_rate;
    let in_length = source.len();
    let mut max_delay = 0.0f64;
    for ear_delays in &set.delays {
        for &d in ear_delays {
            max_delay = max_delay.max(d);
        }
    }
    let out_length = in_length + set.length + max_delay.ceil() as usize + 4;
    let inputs = [
        source.channels[0].as_slice(),
        source.channels[if source.num_channels() > 1 { 1 } else { 0 }].as_slice(),
    ];
    let num_blocks = out_length.div_ceil(BINAURAL_BLOCK);
    let blocks_per_segment = (5 * sample_rate as usize).div_ceil(BINAURAL_BLOCK);
    let segments: Vec<(usize, usize)> = (0..num_blocks)
        .step_by(blocks_per_segment)
        .map(|b0| (b0, num_blocks.min(b0 + blocks_per_segment)))
        .collect();
    let done = AtomicUsize::new(0);
    let total = segments.len();
    let results: Vec<[Vec<f32>; 2]> = segments
        .par_iter()
        .map(|&(b0, b1)| {
            // (also at the start: a cancelling callback stops here)
            report(progress, done.load(Ordering::Relaxed) as f64 / total as f64);
            let r = segment_kernel(&Segment {
                inputs,
                sample_rate: sample_rate as f64,
                b0,
                b1,
                out_length,
                set,
                motion,
            });
            report(progress, (done.fetch_add(1, Ordering::Relaxed) + 1) as f64 / total as f64);
            r
        })
        .collect();
    let mut output = AudioBuffer::new(2, out_length, sample_rate);
    for (&(b0, _), [left, right]) in segments.iter().zip(results) {
        let n0 = b0 * BINAURAL_BLOCK;
        output.channels[0][n0..n0 + left.len()].copy_from_slice(&left);
        output.channels[1][n0..n0 + right.len()].copy_from_slice(&right);
    }
    report(progress, 1.0);
    output
}
