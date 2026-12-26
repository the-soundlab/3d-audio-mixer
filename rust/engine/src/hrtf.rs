//! HRTF sets: rings blended or extrapolated to the elevation, front/back
//! enhancement, split into delays and delay-free filters.

use crate::data::Pair;
use crate::profile::HrtfProfile;
use crate::fft::{fft, C64};
use crate::round_half_up;
use std::collections::HashMap;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex, OnceLock};

pub const HRIR_DIRECTIONS: usize = 192; // 1.875deg steps
pub const HRIR_CAPTURE_LENGTH: usize = 2048;

// Front/back enhancement.
pub const FRONT_BACK_CONTRAST: f64 = 0.75; // 0.75 = difference x1.75
const FRONT_BACK_MAX_DB: f64 = 6.0;

pub const HRTF_ELEVATION_STEP_DEG: f64 = 15.0;
pub const HRTF_MAX_ELEVATION_DEG: f64 = 45.0;
pub const HRTF_MIN_ELEVATION_DEG: f64 = -55.0; // -60 was heard as "no longer localizable"

// Generic HRTFs are heard too high: above the ears flatter (x0.75), below
// steeper (listening test at 1 m, [geometric, rendered] deg).
pub const HEIGHT_SCALE_ABOVE: f64 = 0.75;
pub const HEIGHT_MAP_BELOW: [[f64; 2]; 3] = [[0.0, 0.0], [-14.0, -40.0], [-26.6, -55.0]];

const LEAD: usize = 256; // room for the (short) pre-ringing of the corrections

/// Taps of the windowed sinc that shifts a response by a fraction of a
/// sample (Blackman; flat within 0.01 dB up to 20 kHz at 48 kHz).
const ALIGN_TAPS: usize = 32;
/// Extra samples in front of every filter of a set for that sinc's
/// pre-ringing: none - the filters already start long before the response
/// (measured: at least 58 samples before 10 % of the peak, the first 18
/// samples hold less than -57 dB of the energy).
const ALIGN_LEAD: i64 = 0;

/// A fractional shift on a grid of 1/4096 sample: mirror-symmetric data
/// (Standard) gives both ears exactly the same filters, as before.
pub fn align_grid(shift: f64) -> f64 {
    (shift * 4096.0).round() / 4096.0
}

/// `length` samples of h from the (real) position `start` on: out[n] =
/// h(start + n), band-limited between the samples, zero outside h. A whole
/// position copies the samples unchanged.
pub fn shifted(h: &[f32], start: f64, length: usize) -> Vec<f32> {
    let whole = start.floor();
    let frac = start - whole;
    let base = whole as i64;
    let at = |i: i64| if i >= 0 && (i as usize) < h.len() { h[i as usize] as f64 } else { 0.0 };
    if frac < 1e-9 {
        return (0..length as i64).map(|n| at(base + n) as f32).collect();
    }
    // taps at base + n - half + 1 ..= base + n + half, as frac_delay_table()
    let half = (ALIGN_TAPS / 2) as i64;
    let mut kernel = [0.0f64; ALIGN_TAPS];
    let mut sum = 0.0;
    for (j, k) in kernel.iter_mut().enumerate() {
        let x = j as f64 - half as f64 + 1.0 - frac;
        let sinc = if x == 0.0 { 1.0 } else { (PI * x).sin() / (PI * x) };
        let n = (x + half as f64) / ALIGN_TAPS as f64;
        *k = sinc * (0.42 - 0.5 * (2.0 * PI * n).cos() + 0.08 * (4.0 * PI * n).cos());
        sum += *k;
    }
    (0..length as i64)
        .map(|n| {
            let first = base + n - half + 1;
            let acc: f64 = kernel.iter().enumerate().map(|(j, &k)| k * at(first + j as i64)).sum();
            (acc / sum) as f32
        })
        .collect()
}

/// Power spectrum smoothed over +-halfWidthOctaves (from prefix sums).
fn smoothed(power: &[f64], bins: usize, half_width_octaves: f64) -> Vec<f64> {
    let mut out = vec![0.0; bins];
    for k in 1..bins {
        let k0 = ((k as f64 * 2f64.powf(-half_width_octaves)).floor() as usize).max(1);
        let k1 = ((k as f64 * 2f64.powf(half_width_octaves)).ceil() as usize).min(bins - 1);
        out[k] = (power[k1 + 1] - power[k0]) / (k1 - k0 + 1) as f64 + 1e-20;
    }
    out[0] = out[1];
    out
}

/// Spectrum of h placed at LEAD in a 2*HRIR_CAPTURE_LENGTH frame, plus the
/// prefix sums of its power.
fn spectrum(h: &[f32]) -> (Vec<C64>, Vec<f64>) {
    let n = 2 * HRIR_CAPTURE_LENGTH;
    let bins = n / 2 + 1;
    let mut spec = vec![C64::new(0.0, 0.0); n];
    for (i, &v) in h.iter().enumerate() {
        if LEAD + i >= n {
            break;
        }
        spec[LEAD + i].re = v as f64;
    }
    fft(&mut spec, false);
    let mut power = vec![0.0; bins + 1];
    for k in 0..bins {
        power[k + 1] = power[k] + spec[k].re * spec[k].re + spec[k].im * spec[k].im;
    }
    (spec, power)
}

/// Inverse FFT back to a response of h's length, then the tail treatment
/// of the original: fade out 1 ms after the original response ends.
fn back_to_response(mut spec: Vec<C64>, h: &[f32], sample_rate: f64) -> Vec<f32> {
    let n = spec.len();
    fft(&mut spec, true);
    let mut out = vec![0.0f32; h.len()];
    for (i, v) in out.iter_mut().enumerate() {
        if LEAD + i >= n {
            break;
        }
        *v = (spec[LEAD + i].re / n as f64) as f32;
    }
    let mut peak = 0.0f64;
    for &v in h {
        peak = peak.max((v as f64).abs());
    }
    let mut end = h.len() - 1;
    while end > 0 && (h[end] as f64).abs() <= 1e-4 * peak {
        end -= 1;
    }
    let fade_start = end + round_half_up(0.001 * sample_rate) as usize;
    let fade_length = 32;
    for i in fade_start..out.len() {
        let k = i - fade_start;
        out[i] = if k < fade_length {
            (out[i] as f64 * 0.5 * (1.0 + (PI * k as f64 / fade_length as f64).cos())) as f32
        } else {
            0.0
        };
    }
    out
}

fn scale_bin(spec: &mut [C64], k: usize, gain: f64) {
    let n = spec.len();
    spec[k] *= gain;
    if k > 0 && k < n / 2 {
        spec[n - k] *= gain;
    }
}

/// Amplifies the spectral difference between every response and its
/// front/back mirror direction.
pub fn enhance_front_back(pairs: &[Pair], sample_rate: f64, elevation_rad: f64, contrast: f64) -> Vec<Pair> {
    let count = pairs.len();
    let n = 2 * HRIR_CAPTURE_LENGTH;
    let bins = n / 2 + 1;
    let tilt_share = (1.0 - elevation_rad.abs() / (PI / 4.0)).max(0.0);
    struct Spec {
        spec: Vec<C64>,
        smooth: Vec<f64>,
        broad: Option<Vec<f64>>,
    }
    let spectra: Vec<[Spec; 2]> = pairs
        .iter()
        .map(|pair| {
            let make = |h: &Vec<f32>| {
                let (spec, power) = spectrum(h);
                Spec {
                    smooth: smoothed(&power, bins, 1.0 / 6.0),
                    broad: if tilt_share < 1.0 { Some(smoothed(&power, bins, 2.0 / 3.0)) } else { None },
                    spec,
                }
            };
            [make(&pair[0]), make(&pair[1])]
        })
        .collect();
    let max_ratio = 10f64.powf((FRONT_BACK_MAX_DB * contrast) / FRONT_BACK_CONTRAST / 20.0);
    (0..count)
        .map(|d| {
            let mirror = (count / 2 + count - d) % count;
            let make = |ear: usize| {
                let own = &spectra[d][ear];
                let other = &spectra[mirror][ear];
                let mut spec = own.spec.clone();
                for k in 0..bins {
                    let f = (k as f64 * sample_rate) / n as f64;
                    // fade in between 700 Hz and 1.4 kHz
                    let weight = (f / 700.0).log2().clamp(0.0, 1.0);
                    let weight = if weight.is_nan() { 0.0 } else { weight };
                    let mut ratio = own.smooth[k] / other.smooth[k];
                    if let (Some(ob), Some(tb)) = (&own.broad, &other.broad) {
                        ratio /= (ob[k] / tb[k]).powf(1.0 - tilt_share);
                    }
                    let gain = ratio.powf((contrast * weight) / 2.0).clamp(1.0 / max_ratio, max_ratio);
                    scale_bin(&mut spec, k, gain);
                }
                back_to_response(spec, &pairs[d][ear], sample_rate)
            };
            [make(0), make(1)]
        })
        .collect()
}

/// Blend of a (weight 1 - w) and b (weight w), b shifted onto a first; the
/// result's onset lies at the blended position. The lag is found to a
/// fraction of a sample and both are shifted band-limited (until 1.11.0 to
/// the whole sample: up to half a sample apart, the blend lost up to 1.3 dB
/// at 16 kHz, differently for every direction).
pub fn blend_aligned(a: &[f32], b: &[f32], w: f64) -> Vec<f32> {
    let max_lag: i64 = 16;
    let corr = |l: i64| {
        let from = (-l).max(0);
        let to = (a.len() as i64).min(b.len() as i64 - l);
        let mut sum = 0.0;
        for i in from..to {
            sum += a[i as usize] as f64 * b[(i + l) as usize] as f64;
        }
        sum
    };
    let (mut lag, mut best) = (0i64, f64::NEG_INFINITY);
    for l in -max_lag..=max_lag {
        let sum = corr(l);
        if sum > best {
            best = sum;
            lag = l;
        }
    }
    let (cm, cp) = (corr(lag - 1), corr(lag + 1));
    let denom = cm - 2.0 * best + cp;
    let fine = if denom < 0.0 { (0.5 * (cm - cp) / denom).clamp(-0.5, 0.5) } else { 0.0 };
    let lag = lag as f64 + fine;
    let va = shifted(a, -w * lag, a.len());
    let vb = shifted(b, (1.0 - w) * lag, a.len());
    va.iter().zip(&vb).map(|(&x, &y)| ((1.0 - w) * x as f64 + w * y as f64) as f32).collect()
}

/// Below -45deg: continues the broad spectral change from -30 to -45deg.
pub fn extrapolate_broad(ring_near: &[Pair], ring_far: &[Pair], amount: f64, sample_rate: f64) -> Vec<Pair> {
    let n = 2 * HRIR_CAPTURE_LENGTH;
    let bins = n / 2 + 1;
    let max_ratio = 10f64.powf(6.0 / 20.0);
    ring_near
        .iter()
        .enumerate()
        .map(|(d, pair)| {
            let make = |ear: usize| {
                let h = &pair[ear];
                let (mut spec, near_power) = spectrum(h);
                let near_broad = smoothed(&near_power, bins, 2.0 / 3.0);
                let (_, far_power) = spectrum(&ring_far[d][ear]);
                let far_broad = smoothed(&far_power, bins, 2.0 / 3.0);
                for k in 0..bins {
                    let f = (k as f64 * sample_rate) / n as f64;
                    let weight = (f / 350.0).log2().clamp(0.0, 1.0); // leave the bass alone
                    let weight = if weight.is_nan() { 0.0 } else { weight };
                    let gain = (near_broad[k] / far_broad[k])
                        .powf((amount * weight) / 2.0)
                        .clamp(1.0 / max_ratio, max_ratio);
                    scale_bin(&mut spec, k, gain);
                }
                back_to_response(spec, h, sample_rate)
            };
            [make(0), make(1)]
        })
        .collect()
}

/// The HRTF direction is placed lower than the geometric one (generic HRTFs
/// are heard too high). Without the correction (e.g. for a personal
/// profile) the geometric direction is used, limited to the data's range.
pub fn hrtf_elevation(elevation_rad: f64, height_correction: bool) -> f64 {
    let deg = elevation_rad * 180.0 / PI;
    if !height_correction {
        return deg.clamp(HRTF_MIN_ELEVATION_DEG, HRTF_MAX_ELEVATION_DEG) * PI / 180.0;
    }
    let mapped = if deg >= 0.0 {
        (deg * HEIGHT_SCALE_ABOVE).min(HRTF_MAX_ELEVATION_DEG)
    } else {
        let map = &HEIGHT_MAP_BELOW;
        let mut mapped = map[map.len() - 1][1];
        for i in 1..map.len() {
            if deg >= map[i][0] {
                let w = (deg - map[i - 1][0]) / (map[i][0] - map[i - 1][0]);
                mapped = map[i - 1][1] + w * (map[i][1] - map[i - 1][1]);
                break;
            }
        }
        mapped
    };
    mapped * PI / 180.0
}

/// Whether the geometric direction is steeper than the HRTF can show.
pub fn hrtf_elevation_limited(elevation_rad: f64, height_correction: bool) -> bool {
    let deg = elevation_rad * 180.0 / PI;
    if !height_correction {
        return deg > HRTF_MAX_ELEVATION_DEG + 1e-6 || deg < HRTF_MIN_ELEVATION_DEG - 1e-6;
    }
    deg * HEIGHT_SCALE_ABOVE > HRTF_MAX_ELEVATION_DEG + 1e-6
        || deg < HEIGHT_MAP_BELOW[HEIGHT_MAP_BELOW.len() - 1][0] - 1e-6
}

/// Responses for any elevation from the profile's 15deg rings.
pub fn capture_elevation(profile: &HrtfProfile, sample_rate: f64, elevation_deg: f64) -> Vec<Pair> {
    let step = HRTF_ELEVATION_STEP_DEG;
    if elevation_deg < -45.0 - 1e-3 {
        return extrapolate_broad(profile.ring(-45), profile.ring(-30), (-45.0 - elevation_deg) / step, sample_rate);
    }
    let lower = (elevation_deg / step + 1e-6).floor() * step;
    let w = (elevation_deg - lower) / step;
    let ring_a = profile.ring(lower as i32);
    if w < 1e-3 {
        return ring_a.to_vec();
    }
    let ring_b = profile.ring((lower + step) as i32);
    ring_a
        .iter()
        .enumerate()
        .map(|(d, pair)| [blend_aligned(&pair[0], &ring_b[d][0], w), blend_aligned(&pair[1], &ring_b[d][1], w)])
        .collect()
}

/// Delay-free filters plus smooth per-direction delays.
/// The filters are aligned to each other to a fraction of a sample: until
/// 1.11.0 only to the whole sample, so neighbouring directions were up to
/// 1.4 samples apart and blending them lost up to 14 dB at 16 kHz (1-2 dB
/// on average) - while a source moved, the treble dipped many times per
/// second (user report "ganz mini leichter Flanger"; examples/probe_blend).
#[derive(Debug)]
pub struct HrirSet {
    pub delays: [Vec<f64>; 2],
    pub filters: [Vec<Vec<f32>>; 2],
    pub length: usize,
    pub latency: i64,
    /// Where the filters' main response starts (same for all directions of
    /// the set; differs slightly between elevations).
    pub pre_roll: i64,
    /// Samples the whole set comes later because some responses start too
    /// early for the common pre-roll (below -45 deg; PathSets evens it out
    /// between elevations).
    pub pad: i64,
}

fn cache() -> &'static Mutex<HashMap<String, Arc<HrirSet>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<HrirSet>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Direction index i uses the same coordinates as the rotation:
/// x = sin(theta), z = cos(theta), theta = 2*PI*i/N.
pub fn get_hrir_set(profile: &HrtfProfile, sample_rate: u32, elevation_rad: f64, contrast: f64) -> Arc<HrirSet> {
    let elevation_rad = elevation_rad
        .min(HRTF_MAX_ELEVATION_DEG * PI / 180.0)
        .max(HRTF_MIN_ELEVATION_DEG * PI / 180.0);
    let key = format!("{}|{sample_rate}|{elevation_rad:.5}|{contrast}", profile.id);
    if let Some(set) = cache().lock().unwrap().get(&key) {
        return set.clone();
    }
    let sr = sample_rate as f64;
    let elevation_deg = elevation_rad * 180.0 / PI;
    let raw = enhance_front_back(&capture_elevation(profile, sr, elevation_deg), sr, elevation_rad, contrast);
    let set = Arc::new(build_hrir_set(&raw));
    cache().lock().unwrap().insert(key, set.clone());
    set
}

fn build_hrir_set(raw: &[Pair]) -> HrirSet {
    let n_dir = HRIR_DIRECTIONS;
    let mut global_peak = 0.0f64;
    for pair in raw {
        for h in pair {
            for &v in h {
                global_peak = global_peak.max((v as f64).abs());
            }
        }
    }
    let significant = 1e-4 * global_peak;

    // Delay (ITD) per direction and ear from cross-correlating neighbours.
    let max_lag: i64 = 12;
    let mut delays = [vec![0.0f64; n_dir], vec![0.0f64; n_dir]];
    let mut shifts = [vec![0i64; n_dir], vec![0i64; n_dir]];
    let mut exact_delays = [vec![0.0f64; n_dir], vec![0.0f64; n_dir]];
    // where each response lines up with its neighbours (the cumulative
    // cross-correlation lags, not smoothed): the filters are shifted there
    let mut aligned = [vec![0.0f64; n_dir], vec![0.0f64; n_dir]];
    let mut pre_roll: i64 = 0;
    for ear in 0..2 {
        let mut cumulative = vec![0.0f64; n_dir + 1];
        for d in 0..n_dir {
            let a = &raw[d][ear];
            let b = &raw[(d + 1) % n_dir][ear];
            let corr = |lag: i64| {
                let from = (-lag).max(0);
                let to = (a.len() as i64).min(b.len() as i64 - lag);
                let mut sum = 0.0;
                for i in from..to {
                    sum += a[i as usize] as f64 * b[(i + lag) as usize] as f64;
                }
                sum
            };
            let (mut best_lag, mut best) = (0i64, f64::NEG_INFINITY);
            for lag in -max_lag..=max_lag {
                let c = corr(lag);
                if c > best {
                    best = c;
                    best_lag = lag;
                }
            }
            // Parabolic refinement for a sub-sample lag.
            let cm = corr(best_lag - 1);
            let cp = corr(best_lag + 1);
            let denom = cm - 2.0 * best + cp;
            let fine = if denom < 0.0 { 0.5 * (cm - cp) / denom } else { 0.0 };
            cumulative[d + 1] = cumulative[d] + best_lag as f64 + fine.clamp(-0.5, 0.5);
        }
        let closure = cumulative[n_dir];
        for (d, c) in cumulative.iter_mut().enumerate().take(n_dir) {
            *c -= (closure * d as f64) / n_dir as f64;
        }
        let raw_curve: Vec<f64> = cumulative[..n_dir].to_vec();
        let weights = [1.0, 2.0, 3.0, 2.0, 1.0];
        for d in 0..n_dir {
            let mut sum = 0.0;
            for k in -2i64..=2 {
                sum += weights[(k + 2) as usize] * raw_curve[((d as i64 + k + n_dir as i64) % n_dir as i64) as usize];
            }
            cumulative[d] = sum / 9.0;
        }
        let mut onset_minus_curve = Vec::with_capacity(n_dir);
        for d in 0..n_dir {
            let h = &raw[d][ear];
            let mut peak = 0.0f64;
            for &v in h {
                peak = peak.max((v as f64).abs());
            }
            let mut onset = 0;
            while onset < h.len() && (h[onset] as f64).abs() < 0.1 * peak {
                onset += 1;
            }
            onset_minus_curve.push(onset as f64 - cumulative[d]);
        }
        onset_minus_curve.sort_by(|x, y| x.partial_cmp(y).unwrap());
        let anchor = onset_minus_curve[n_dir / 2];
        for d in 0..n_dir {
            exact_delays[ear][d] = cumulative[d] + anchor;
            // the same anchor as the delay: then the output starts where
            // the measured response starts (plus the smoothing of the
            // curve), whatever the anchor is
            aligned[ear][d] = raw_curve[d] + anchor;
            let shift = round_half_up(exact_delays[ear][d]) as i64;
            shifts[ear][d] = shift;
            let h = &raw[d][ear];
            let mut first = 0;
            while first < h.len() && (h[first] as f64).abs() <= significant {
                first += 1;
            }
            pre_roll = pre_roll.max(shift - first as i64);
        }
    }
    pre_roll += 1 + ALIGN_LEAD;
    // Responses that start too early for that lead are read as if they had
    // `pad` more zeros in front (the whole set comes that much later).
    let earliest = (0..2).flat_map(|ear| shifts[ear].iter().map(|&s| s - pre_roll)).min().unwrap_or(0);
    let pad = (-earliest).max(0);

    // Filter window: from (shift - preRoll) up to the last significant
    // sample of any response, plus the sinc's tail.
    let mut window_starts = [vec![0usize; n_dir], vec![0usize; n_dir]];
    let mut length = 1usize;
    for ear in 0..2 {
        for d in 0..n_dir {
            let start = shifts[ear][d] + pad - pre_roll;
            window_starts[ear][d] = start as usize;
            let h = &raw[d][ear];
            let read_from = start - pad + (aligned[ear][d] - shifts[ear][d] as f64).floor() as i64;
            let mut i = h.len() as i64 - 1;
            while i >= read_from.max(0) {
                if (h[i as usize] as f64).abs() > significant {
                    length = length.max((i - read_from + 1) as usize + ALIGN_TAPS / 2 + 1);
                    break;
                }
                i -= 1;
            }
        }
    }

    // Outliers of the COMMON delay of both ears are replaced by the median
    // of the neighbouring directions.
    let common: Vec<f64> = (0..n_dir).map(|d| (shifts[0][d] + shifts[1][d]) as f64 / 2.0).collect();
    let median_radius: i64 = 4;
    for d in 0..n_dir {
        let mut neighbourhood: Vec<f64> = (-median_radius..=median_radius)
            .map(|k| common[((d as i64 + k + n_dir as i64) % n_dir as i64) as usize])
            .collect();
        neighbourhood.sort_by(|x, y| x.partial_cmp(y).unwrap());
        let mut correction = round_half_up(neighbourhood[median_radius as usize] - common[d]);
        if correction.abs() < 3.0 {
            correction = 0.0;
        }
        for ear in 0..2 {
            let fraction = exact_delays[ear][d] - shifts[ear][d] as f64;
            delays[ear][d] = (window_starts[ear][d] as f64 + fraction + correction).max(0.0);
        }
    }

    let mut filters: [Vec<Vec<f32>>; 2] = [Vec::with_capacity(n_dir), Vec::with_capacity(n_dir)];
    for d in 0..n_dir {
        for ear in 0..2 {
            // the response's own window, moved by the part of its alignment
            // that the whole-sample shift leaves
            let start = window_starts[ear][d] as f64 - pad as f64 + align_grid(aligned[ear][d] - shifts[ear][d] as f64);
            filters[ear].push(shifted(&raw[d][ear], start, length));
        }
    }

    // Typical latency of the binaural output (median onset).
    let mut all_onsets: Vec<f64> = exact_delays[0].iter().chain(exact_delays[1].iter()).copied().collect();
    all_onsets.sort_by(|x, y| x.partial_cmp(y).unwrap());
    let latency = round_half_up(all_onsets[all_onsets.len() >> 1]) as i64 + pad;

    HrirSet { delays, filters, length, latency, pre_roll, pad }
}
