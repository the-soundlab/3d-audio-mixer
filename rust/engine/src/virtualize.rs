//! Headphone playback of loudspeaker and Ambisonics mixes ("virtual
//! loudspeakers") and of an Ambisonics mix that follows the head
//! (head tracking).
//!
//! Loudspeakers: every channel is played through the HRTF of its
//! loudspeaker's direction. Ambisonics: the sound field is decoded onto a
//! dense, even grid of virtual loudspeakers around the head (directions
//! above/below the profile's range use its highest/lowest ring, like a
//! source of the mix) and the result is folded into one pair of filters per
//! Ambisonics channel (see `ambisonic_filters` for the treble). Turning the head turns the sound field the other way
//! (rotation of the spherical harmonics) before these filters.

use crate::binaural::{frac_delay_table, FRAC_DELAY_STEPS, FRAC_DELAY_TAPS};
use crate::convolver::{Filters, Partitioned};
use crate::hrtf::{get_hrir_set, hrtf_elevation, HrirSet, HRIR_DIRECTIONS};
use crate::fft::{fft, plan, C64};
use crate::loudness::{limit_peaks, measure_integrated_loudness, normalize_loudness_weighted, normalize_peak};
use crate::profile::HrtfChoice;
use crate::reverb::fft_convolve;
use crate::speakers::{sn3d, Layout};
use crate::{round_half_up, AudioBuffer};
use rayon::prelude::*;
use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

/// Elevation step of the HRIR sets used for virtual loudspeakers (deg).
const ELEVATION_STEP: f64 = 5.0;
/// Virtual loudspeakers of the Ambisonics decoder (even spiral grid).
const GRID_POINTS: usize = 240;

/// The full head-related impulse response of direction `i` of a set (its
/// delay applied with the same fractional-delay kernel as the renderer).
fn full_hrir(set: &HrirSet, ear: usize, i: usize) -> Vec<f32> {
    let d = set.delays[ear][i];
    let filter = &set.filters[ear][i];
    let table = frac_delay_table();
    let half = (FRAC_DELAY_TAPS / 2) as i64;
    let len = d.ceil() as usize + FRAC_DELAY_TAPS + 2;
    // the delay line's answer to an impulse
    let mut delayed = vec![0.0f32; len];
    for (m, v) in delayed.iter_mut().enumerate() {
        let t = m as f64 - d;
        let i = t.floor();
        let offset = round_half_up((t - i) * FRAC_DELAY_STEPS as f64) as usize * FRAC_DELAY_TAPS;
        let j = -(i as i64 - half + 1);
        if (0..FRAC_DELAY_TAPS as i64).contains(&j) {
            *v = table[offset + j as usize];
        }
    }
    let mut out = vec![0.0f32; len + filter.len()];
    for (m, &a) in delayed.iter().enumerate() {
        if a == 0.0 {
            continue;
        }
        for (k, &h) in filter.iter().enumerate() {
            out[m + k] += a * h;
        }
    }
    out
}

/// HRIR sets for virtual loudspeakers, one per elevation step.
struct SetCache<'a> {
    hrtf: &'a HrtfChoice,
    sample_rate: u32,
    sets: Vec<(i64, Arc<HrirSet>)>,
}

impl SetCache<'_> {
    /// The set and direction index for a direction in engine axes (x
    /// right, y up, z back).
    fn lookup(&mut self, dir: [f64; 3]) -> (Arc<HrirSet>, usize) {
        let elevation = dir[1].clamp(-1.0, 1.0).asin();
        let el = hrtf_elevation(elevation, self.hrtf.settings.height_correction) * 180.0 / PI;
        let key = round_half_up(el / ELEVATION_STEP) as i64;
        let set = match self.sets.iter().find(|(k, _)| *k == key) {
            Some((_, s)) => s.clone(),
            None => {
                let s = get_hrir_set(
                    &self.hrtf.profile,
                    self.sample_rate,
                    (key as f64 * ELEVATION_STEP).to_radians(),
                    self.hrtf.settings.front_back,
                );
                self.sets.push((key, s.clone()));
                s
            }
        };
        // engine azimuth (0 = behind) -> nearest of the set's directions
        let theta = dir[0].atan2(dir[2]).rem_euclid(2.0 * PI);
        let i = round_half_up(theta / (2.0 * PI) * HRIR_DIRECTIONS as f64) as usize % HRIR_DIRECTIONS;
        (set, i)
    }

    /// Both ears' impulse responses (same length) for a direction.
    fn hrir(&mut self, dir: [f64; 3]) -> [Vec<f32>; 2] {
        let (set, i) = self.lookup(dir);
        let [mut l, mut r] = [full_hrir(&set, 0, i), full_hrir(&set, 1, i)];
        let n = l.len().max(r.len());
        l.resize(n, 0.0);
        r.resize(n, 0.0);
        [l, r]
    }
}

/// Direction of a loudspeaker (program convention) in engine axes.
fn speaker_dir(angle_deg: f64, elevation_deg: f64) -> [f64; 3] {
    crate::room::unit_vector(PI - angle_deg.to_radians(), elevation_deg.to_radians())
}

/// Filters for every channel of a layout: loudspeakers their direction's
/// HRIR (the LFE channel none), Ambisonics the decoder.
pub fn filters_for(layout: Layout, hrtf: &HrtfChoice, sample_rate: u32) -> Vec<Option<[Vec<f32>; 2]>> {
    if let Some(order) = layout.ambisonic_order() {
        return ambisonic_filters(hrtf, order, sample_rate).into_iter().map(Some).collect();
    }
    let mut cache = SetCache { hrtf, sample_rate, sets: Vec::new() };
    layout.speakers().iter().map(|s| (!s.lfe).then(|| cache.hrir(speaker_dir(s.angle, s.elevation)))).collect()
}

/// Even grid on the sphere (Fibonacci spiral), unit vectors in engine axes.
fn sphere_grid(n: usize) -> Vec<[f64; 3]> {
    let golden = PI * (3.0 - 5f64.sqrt());
    (0..n)
        .map(|i| {
            let y = 1.0 - 2.0 * (i as f64 + 0.5) / n as f64;
            let r = (1.0 - y * y).sqrt();
            let a = golden * i as f64;
            [r * a.cos(), y, r * a.sin()]
        })
        .collect()
}

/// Head radius for the frequency up to which an order describes the
/// HRTFs (m), and the speed of sound.
const HEAD_RADIUS: f64 = 0.0875;
const SPEED_OF_SOUND: f64 = 343.0;

/// 0 below `f1`, 1 above `f2`, raised cosine over log frequency between.
fn crossover(f: f64, f1: f64, f2: f64) -> f64 {
    if f <= f1 {
        0.0
    } else if f >= f2 {
        1.0
    } else {
        0.5 - 0.5 * (PI * (f / f1).ln() / (f2 / f1).ln()).cos()
    }
}

/// Minimum-phase spectrum (bins 0..=n/2) with the magnitude `mag`.
pub(crate) fn minimum_phase_spectrum(mag: &[f64], n: usize) -> Vec<C64> {
    let half = n / 2;
    let mut s = vec![C64::new(0.0, 0.0); n];
    for k in 0..=half {
        let v = mag[k].max(1e-9).ln();
        s[k] = C64::new(v, 0.0);
        if k > 0 && k < half {
            s[n - k] = C64::new(v, 0.0);
        }
    }
    fft(&mut s, true);
    for c in s.iter_mut() {
        *c = C64::new(c.re / n as f64, 0.0);
    }
    for c in s.iter_mut().take(half).skip(1) {
        c.re *= 2.0;
    }
    for c in s.iter_mut().skip(half + 1) {
        c.re = 0.0;
    }
    fft(&mut s, false);
    s.truncate(half + 1);
    s.into_iter().map(|c| C64::from_polar(c.re.exp(), c.im)).collect()
}

/// One pair of filters per Ambisonics channel (AmbiX: ACN, SN3D): the
/// least-squares fit of the profile's HRTFs on a dense grid of directions
/// (directions above/below the profile's range use its highest/lowest
/// ring). Order N describes the head's HRTFs only up to about
/// N c / (2 pi r) (620 Hz for first order, 1.9 kHz for third); above that
/// only the magnitudes are fitted, the phase taken over from the next lower
/// frequency (magnitude least squares, Schörkhuber et al. 2018): the
/// treble keeps its level differences and colour instead of vanishing in
/// the low-order sound field. A diffuse-field equalization corrects what
/// is left of the overall timbre.
/// Samples the decoder's responses are delayed by. The least-squares fit
/// (its phase above the crossover) puts part of the response before time 0;
/// in the FFT buffer that part wrapped round to its end, 80 ms after the
/// sound, only 1.6 dB below it (examples/probe_decoder_tail): heard as an
/// echo in the tracked playback (user report, 1.8.1). Shifted by this much
/// it comes before the sound, where it belongs (10.7 ms more latency).
const DECODER_LEAD: usize = 512;

pub fn ambisonic_filters(hrtf: &HrtfChoice, order: usize, sample_rate: u32) -> Vec<[Vec<f32>; 2]> {
    let channels = (order + 1) * (order + 1);
    let grid = sphere_grid(GRID_POINTS);
    let points = grid.len();
    let mut cache = SetCache { hrtf, sample_rate, sets: Vec::new() };
    let dirs: Vec<(Arc<HrirSet>, usize)> = grid.iter().map(|&d| cache.lookup(d)).collect();
    let count = (points * 2) as f64;
    let max_delay = dirs.iter().flat_map(|(s, i)| [s.delays[0][*i], s.delays[1][*i]]).fold(0.0f64, f64::max);
    let filter_len = dirs.iter().flat_map(|(s, i)| [s.filters[0][*i].len(), s.filters[1][*i].len()]).max().unwrap_or(1);
    let n = (filter_len + max_delay.ceil() as usize + 2048).next_power_of_two().max(4096);
    let bins = n / 2 + 1;
    let sr = sample_rate as f64;
    let fc = (order.max(1) as f64) * SPEED_OF_SOUND / (2.0 * PI * HEAD_RADIUS);
    let (f1, f2) = (fc / 2f64.powf(0.25), fc * 2f64.powf(0.25));
    // spherical harmonics of the grid and their pseudo-inverse
    let mut ymat = vec![0.0; points * channels];
    for (g, d) in grid.iter().enumerate() {
        sn3d(*d, order, &mut ymat[g * channels..(g + 1) * channels]);
    }
    let mut identity = vec![0.0; points * points];
    for g in 0..points {
        identity[g * points + g] = 1.0;
    }
    let pinv = least_squares(&ymat, &identity, points, channels, points); // channels x points
    // the HRTFs of the grid (with their delays)
    let fwd = plan(n, false);
    let mut spectra = vec![vec![Vec::new(); points]; 2];
    let mut diffuse = vec![0.0f64; bins];
    let mut buf = vec![C64::new(0.0, 0.0); n];
    for (g, (set, i)) in dirs.iter().enumerate() {
        for ear in 0..2 {
            buf.iter_mut().for_each(|c| *c = C64::new(0.0, 0.0));
            for (b, &v) in buf.iter_mut().zip(&set.filters[ear][*i]) {
                b.re = v as f64;
            }
            fwd.process(&mut buf);
            let d = set.delays[ear][*i];
            spectra[ear][g] = (0..bins)
                .map(|k| {
                    diffuse[k] += buf[k].norm_sqr() / count;
                    buf[k] * C64::from_polar(1.0, -2.0 * PI * k as f64 * d / n as f64)
                })
                .collect::<Vec<C64>>();
        }
    }
    let mut acc = vec![[vec![C64::new(0.0, 0.0); bins], vec![C64::new(0.0, 0.0); bins]]; channels];
    let mut target = vec![C64::new(0.0, 0.0); points];
    for ear in 0..2 {
        let mut prev = vec![C64::new(0.0, 0.0); channels];
        for k in 0..bins {
            let u = crossover(k as f64 * sr / n as f64, f1, f2);
            for (g, tg) in target.iter_mut().enumerate() {
                let h = spectra[ear][g][k];
                *tg = if u == 0.0 {
                    h
                } else {
                    let rec: C64 = (0..channels).map(|c| prev[c] * ymat[g * channels + c]).sum();
                    h * (1.0 - u) + C64::from_polar(h.norm(), rec.arg()) * u
                };
            }
            for c in 0..channels {
                let row = &pinv[c * points..(c + 1) * points];
                prev[c] = row.iter().zip(&target).map(|(&p, &tg)| tg * p).sum();
                acc[c][ear][k] = prev[c];
            }
        }
    }
    let mut y = vec![0.0; channels];    // diffuse-field response of the decoder (over the same grid)
    let mut decoded = vec![0.0f64; bins];
    for dir in &grid {
        sn3d(*dir, order, &mut y);
        for ear in 0..2 {
            for (k, d) in decoded.iter_mut().enumerate() {
                let h: C64 = acc.iter().zip(&y).map(|(a, &g)| a[ear][k] * g).sum();
                *d += h.norm_sqr() / count;
            }
        }
    }
    // equalization: smoothed over a third of an octave, at most +-12 dB
    let smooth = |p: &[f64], k: usize| {
        let (lo, hi) = ((k as f64 / 2f64.powf(1.0 / 6.0)) as usize, ((k as f64 * 2f64.powf(1.0 / 6.0)).ceil() as usize).min(bins - 1));
        let (lo, hi) = (lo.min(k), hi.max(k));
        p[lo..=hi].iter().sum::<f64>() / (hi - lo + 1) as f64
    };
    let eq: Vec<f64> =
        (0..bins).map(|k| (smooth(&diffuse, k) / smooth(&decoded, k).max(1e-30)).sqrt().clamp(0.25, 4.0)).collect();
    let eq = minimum_phase_spectrum(&eq, n);
    let inv = plan(n, true);
    let mut out: Vec<[Vec<f32>; 2]> = acc
        .iter()
        .map(|a| {
            let mut ears = [Vec::new(), Vec::new()];
            for ear in 0..2 {
                for k in 0..bins {
                    buf[k] = a[ear][k] * eq[k];
                }
                for k in 1..n / 2 {
                    buf[n - k] = buf[k].conj();
                }
                inv.process(&mut buf);
                ears[ear] = (0..n).map(|t| (buf[(t + n - DECODER_LEAD) % n].re / n as f64) as f32).collect();
            }
            ears
        })
        .collect();
    // cut the silent end
    let peak = out.iter().flatten().flatten().fold(0.0f32, |m, &v| m.max(v.abs()));
    let last = out
        .iter()
        .flatten()
        .filter_map(|h| h.iter().rposition(|v| v.abs() > peak * 1e-5))
        .max()
        .unwrap_or(0);
    for ears in out.iter_mut() {
        for h in ears.iter_mut() {
            h.truncate(last + 1);
        }
    }
    out
}

/// Check of the Ambisonics decoder (CLI `hoa-check`): for directions
/// around the head (program angle, elevation), the third-octave levels of
/// the decoded HRTF minus those of the profile's own HRTF per ear, and the
/// interaural delay below 1.2 kHz of both (microseconds).
pub fn decoder_check(hrtf: &HrtfChoice, order: usize, sample_rate: u32, directions: &[(f64, f64)]) -> Vec<String> {
    let filters = ambisonic_filters(hrtf, order, sample_rate);
    let channels = filters.len();
    let mut cache = SetCache { hrtf, sample_rate, sets: Vec::new() };
    let bands = [125.0, 250.0, 500.0, 1000.0, 2000.0, 3150.0, 4000.0, 6300.0, 8000.0, 10000.0, 12500.0, 16000.0];
    let n = 16384;
    let sr = sample_rate as f64;
    let spectrum = |h: &[f64]| {
        let mut buf = vec![C64::new(0.0, 0.0); n];
        for (b, &v) in buf.iter_mut().zip(h) {
            b.re = v;
        }
        fft(&mut buf, false);
        buf
    };
    let band_levels = |s: &[C64]| {
        bands
            .iter()
            .map(|&fc| {
                let (lo, hi) = (fc / 2f64.powf(1.0 / 6.0), fc * 2f64.powf(1.0 / 6.0));
                let e: f64 = (0..n / 2).filter(|&k| (lo..hi).contains(&(k as f64 * sr / n as f64))).map(|k| s[k].norm_sqr()).sum();
                10.0 * (e + 1e-30).log10()
            })
            .collect::<Vec<f64>>()
    };
    // interaural delay below 1.2 kHz: phase slope of the cross spectrum
    let itd = |l: &[C64], r: &[C64]| {
        let (mut num, mut den) = (0.0, 0.0);
        for k in 1..n / 2 {
            let f = k as f64 * sr / n as f64;
            if !(200.0..1200.0).contains(&f) {
                continue;
            }
            let c = l[k] * r[k].conj();
            let w = c.norm();
            num += w * c.arg() / (2.0 * PI * f);
            den += w;
        }
        num / den.max(1e-30) * 1e6
    };
    let mut y = vec![0.0; channels];
    let order_of = ((channels as f64).sqrt() as usize).saturating_sub(1);
    directions
        .iter()
        .map(|&(angle, elevation)| {
            let dir = speaker_dir(angle, elevation);
            sn3d(dir, order_of, &mut y);
            let original = cache.hrir(dir);
            let len = filters[0][0].len();
            let mut specs = Vec::new();
            for ear in 0..2 {
                let decoded: Vec<f64> = (0..len).map(|t| (0..channels).map(|k| y[k] * filters[k][ear][t] as f64).sum()).collect();
                let own: Vec<f64> = original[ear].iter().map(|&v| v as f64).collect();
                specs.push((spectrum(&own), spectrum(&decoded)));
            }
            let mut line = format!("{angle:>5}/{elevation:>3}: ITD {:+5.0} -> {:+5.0} us |", itd(&specs[0].0, &specs[1].0), itd(&specs[0].1, &specs[1].1));
            for (ear, name) in [(0, "L"), (1, "R")] {
                let (a, b) = (band_levels(&specs[ear].0), band_levels(&specs[ear].1));
                line += &format!(" {name}:");
                for (x, z) in a.iter().zip(&b) {
                    line += &format!(" {:+4.1}", z - x);
                }
            }
            line
        })
        .collect()
}
/// A multichannel mix through `filters` into stereo, as long as the mix
/// and in time with it (the filters' common delay taken out), at the
/// loudness of `loudness_of` (the headphone mix), true peak -1 dBTP.
pub fn virtualize(mix: &AudioBuffer, filters: &[Option<[Vec<f32>; 2]>], loudness_of: Option<&AudioBuffer>) -> AudioBuffer {
    let mut out = decode_sum(mix, filters);
    if let Some(reference) = loudness_of {
        let target = measure_integrated_loudness(reference);
        if target > -70.0 {
            normalize_loudness_weighted(&mut out, target, None);
        }
    }
    let ceiling = 10f64.powf(-1.0 / 20.0);
    limit_peaks(&mut out, ceiling, None);
    normalize_peak(&mut out, ceiling);
    out
}

/// Where the filters' sound starts (samples; the earliest of all).
fn filter_onset(filters: &[Option<[Vec<f32>; 2]>]) -> usize {
    let peak = filters.iter().flatten().flatten().flatten().fold(0.0f32, |m, &v| m.max(v.abs()));
    filters
        .iter()
        .flatten()
        .flatten()
        .filter_map(|h| h.iter().position(|v| v.abs() > peak * 0.01))
        .min()
        .unwrap_or(0)
        .saturating_sub(16)
}

/// The channels through their filters, summed (no level changes), shifted
/// by the filters' onset and cut to the mix's length.
fn decode_sum(mix: &AudioBuffer, filters: &[Option<[Vec<f32>; 2]>]) -> AudioBuffer {
    let lead = filter_onset(filters);
    let parts: Vec<[Vec<f32>; 2]> = mix
        .channels
        .par_iter()
        .zip(filters.par_iter())
        .filter_map(|(x, f)| f.as_ref().map(|[l, r]| fft_convolve(x, l, r, 1.0, None)))
        .collect();
    let mut out = AudioBuffer::new(2, mix.len(), mix.sample_rate);
    for p in &parts {
        for ch in 0..2 {
            for (o, &v) in out.channels[ch].iter_mut().zip(p[ch].iter().skip(lead)) {
                *o += v;
            }
        }
    }
    out
}
// ------------------------------------------------------------------ rotation

/// Small dense linear algebra: solves (A^T A) X = A^T B for X (least
/// squares), A: m x n, B: m x p, row-major.
fn least_squares(a: &[f64], b: &[f64], m: usize, n: usize, p: usize) -> Vec<f64> {
    let mut ata = vec![0.0; n * n];
    let mut atb = vec![0.0; n * p];
    for r in 0..m {
        for i in 0..n {
            for j in 0..n {
                ata[i * n + j] += a[r * n + i] * a[r * n + j];
            }
            for j in 0..p {
                atb[i * p + j] += a[r * n + i] * b[r * p + j];
            }
        }
    }
    // Gauss-Jordan with partial pivoting
    for c in 0..n {
        let pivot = (c..n).max_by(|&x, &y| ata[x * n + c].abs().total_cmp(&ata[y * n + c].abs())).unwrap_or(c);
        if pivot != c {
            for j in 0..n {
                ata.swap(c * n + j, pivot * n + j);
            }
            for j in 0..p {
                atb.swap(c * p + j, pivot * p + j);
            }
        }
        let d = ata[c * n + c];
        if d.abs() < 1e-12 {
            continue;
        }
        for j in 0..n {
            ata[c * n + j] /= d;
        }
        for j in 0..p {
            atb[c * p + j] /= d;
        }
        for r in 0..n {
            if r == c {
                continue;
            }
            let f = ata[r * n + c];
            if f == 0.0 {
                continue;
            }
            for j in 0..n {
                ata[r * n + j] -= f * ata[c * n + j];
            }
            for j in 0..p {
                atb[r * p + j] -= f * atb[c * p + j];
            }
        }
    }
    atb
}

/// Turns the head: yaw to the right, pitch up, roll to the right (degrees).
/// Returns the 3x3 matrix taking head-relative directions to the world.
fn head_matrix(yaw: f64, pitch: f64, roll: f64) -> [[f64; 3]; 3] {
    let (sy, cy) = (-yaw.to_radians()).sin_cos();
    let (sp, cp) = pitch.to_radians().sin_cos();
    let (sr, cr) = (-roll.to_radians()).sin_cos();
    // about y (yaw), x (pitch), z (roll); engine axes x right, y up, z back
    let ry = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let rx = [[1.0, 0.0, 0.0], [0.0, cp, -sp], [0.0, sp, cp]];
    let rz = [[cr, -sr, 0.0], [sr, cr, 0.0], [0.0, 0.0, 1.0]];
    let mul = |a: [[f64; 3]; 3], b: [[f64; 3]; 3]| {
        let mut c = [[0.0; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                c[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
            }
        }
        c
    };
    mul(mul(ry, rx), rz)
}

/// Rotation of Ambisonics signals for a head orientation: b' = M b gives
/// the sound field as the turned head hears it.
pub struct Rotator {
    order: usize,
    channels: usize,
    grid: Vec<[f64; 3]>,
    /// The grid's spherical harmonics (rows = directions).
    y: Vec<f64>,
}

impl Rotator {
    pub fn new(order: usize) -> Rotator {
        let channels = (order + 1) * (order + 1);
        let grid = sphere_grid(64);
        let mut y = vec![0.0; grid.len() * channels];
        for (m, d) in grid.iter().enumerate() {
            sn3d(*d, order, &mut y[m * channels..(m + 1) * channels]);
        }
        Rotator { order, channels, grid, y }
    }

    /// Row-major channels x channels matrix.
    pub fn matrix(&self, yaw: f64, pitch: f64, roll: f64) -> Vec<f64> {
        let r = head_matrix(yaw, pitch, roll);
        let n = self.channels;
        let mut yr = vec![0.0; self.grid.len() * n];
        for (m, u) in self.grid.iter().enumerate() {
            let w = [
                r[0][0] * u[0] + r[0][1] * u[1] + r[0][2] * u[2],
                r[1][0] * u[0] + r[1][1] * u[1] + r[1][2] * u[2],
                r[2][0] * u[0] + r[2][1] * u[1] + r[2][2] * u[2],
            ];
            sn3d(w, self.order, &mut yr[m * n..(m + 1) * n]);
        }
        // f'(u) = f(R u) for every grid direction: Y M = Y_R
        least_squares(&self.y, &yr, self.grid.len(), n, n)
    }
}

// ------------------------------------------------------------ head tracking

/// The listener's head orientation (degrees), written by the tracker
/// (e.g. OpenTrack over UDP), read by the renderers. "Straight ahead" can
/// be reset: the current orientation becomes the new front.
#[derive(Default)]
pub struct HeadPose {
    raw: [AtomicU64; 3],
    zero: [AtomicU64; 3],
    /// Turned by keys (yaw, pitch), added to the tracker's orientation.
    manual: [AtomicU64; 2],
    /// Data received at least once.
    pub active: AtomicBool,
    /// Packets received (to show that data is coming in).
    pub packets: AtomicUsize,
}

impl HeadPose {
    pub fn new() -> Arc<HeadPose> {
        Arc::new(HeadPose::default())
    }

    /// Yaw to the right, pitch up, roll to the right (degrees).
    pub fn set(&self, yaw: f64, pitch: f64, roll: f64) {
        for (a, v) in self.raw.iter().zip([yaw, pitch, roll]) {
            a.store(v.to_bits(), Ordering::Relaxed);
        }
        self.active.store(true, Ordering::Relaxed);
        self.packets.fetch_add(1, Ordering::Relaxed);
    }

    /// The current orientation becomes "straight ahead" (also the turn
    /// by keys is undone).
    pub fn recentre(&self) {
        for (z, r) in self.zero.iter().zip(&self.raw) {
            z.store(r.load(Ordering::Relaxed), Ordering::Relaxed);
        }
        self.set_manual(0.0, 0.0);
    }

    /// Head turned by keys: yaw to the right, pitch up (degrees).
    pub fn set_manual(&self, yaw: f64, pitch: f64) {
        self.manual[0].store(yaw.to_bits(), Ordering::Relaxed);
        self.manual[1].store(pitch.to_bits(), Ordering::Relaxed);
    }

    pub fn manual(&self) -> (f64, f64) {
        (f64::from_bits(self.manual[0].load(Ordering::Relaxed)), f64::from_bits(self.manual[1].load(Ordering::Relaxed)))
    }

    /// (yaw, pitch, roll) relative to "straight ahead", the turn by keys
    /// included.
    pub fn get(&self) -> (f64, f64, f64) {
        let (my, mp) = self.manual();
        let v = |i: usize| {
            let extra = [my, mp, 0.0][i];
            let d = f64::from_bits(self.raw[i].load(Ordering::Relaxed)) - f64::from_bits(self.zero[i].load(Ordering::Relaxed)) + extra;
            if i == 0 {
                (d + 180.0).rem_euclid(360.0) - 180.0
            } else {
                d.clamp(-90.0, 90.0)
            }
        };
        (v(0), v(1), v(2))
    }
}

/// Shared between the window and the audio thread of the tracked playback.
#[derive(Default)]
pub struct TrackedControl {
    pub position: AtomicUsize,
    pub playing: AtomicBool,
}

/// Plays an Ambisonics mix over headphones, turned against the head.
pub struct TrackedRenderer {
    mix: Arc<AudioBuffer>,
    gain: f32,
    pose: Arc<HeadPose>,
    pub control: Arc<TrackedControl>,
    rotator: Rotator,
    conv: Partitioned,
    /// Smoothed orientation and the matrix at the end of the last block.
    current: Option<(f64, f64, f64)>,
    matrix: Vec<f64>,
    rotated: Vec<Vec<f32>>,
    out: Vec<Vec<f32>>,
    out_pos: usize,
}

/// Block of the tracked playback (samples; 5.3 ms at 48 kHz).
pub const TRACKED_BLOCK: usize = 256;

impl TrackedRenderer {
    /// `gain`: level of the decoded mix (see `tracked_gain`).
    pub fn new(mix: Arc<AudioBuffer>, filters: &[[Vec<f32>; 2]], gain: f64, pose: Arc<HeadPose>) -> TrackedRenderer {
        let channels = mix.num_channels();
        let order = ((channels as f64).sqrt() as usize).saturating_sub(1);
        let irs: Vec<Vec<Vec<f32>>> = filters.iter().map(|[l, r]| vec![l.clone(), r.clone()]).collect();
        let conv = Partitioned::new(Arc::new(Filters::new(TRACKED_BLOCK, &irs)), 0);
        let rotator = Rotator::new(order);
        let matrix = rotator.matrix(0.0, 0.0, 0.0);
        TrackedRenderer {
            mix,
            gain: gain as f32,
            pose,
            control: Arc::new(TrackedControl::default()),
            rotator,
            conv,
            current: None,
            matrix,
            rotated: vec![vec![0.0; TRACKED_BLOCK]; channels],
            out: vec![vec![0.0; TRACKED_BLOCK]; 2],
            out_pos: TRACKED_BLOCK,
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.mix.sample_rate
    }

    fn render_block(&mut self) {
        let n = self.mix.num_channels();
        let start = self.control.position.load(Ordering::Relaxed);
        // orientation, smoothed over ~20 ms (the trackers' jitter)
        let (ty, tp, tr) = self.pose.get();
        let a = 1.0 - (-(TRACKED_BLOCK as f64) / (0.02 * self.mix.sample_rate as f64)).exp();
        let (cy, cp, cr) = match self.current {
            None => (ty, tp, tr),
            Some((y, p, r)) => {
                let dy = (ty - y + 180.0).rem_euclid(360.0) - 180.0;
                (y + dy * a, p + (tp - p) * a, r + (tr - r) * a)
            }
        };
        self.current = Some((cy, cp, cr));
        let next = self.rotator.matrix(cy, cp, cr);
        let len = self.mix.len();
        for k in 0..TRACKED_BLOCK {
            let u = (k as f64 + 1.0) / TRACKED_BLOCK as f64;
            let idx = start + k;
            for i in 0..n {
                let mut acc = 0.0f64;
                if idx < len {
                    for j in 0..n {
                        let m = self.matrix[i * n + j] * (1.0 - u) + next[i * n + j] * u;
                        if m != 0.0 {
                            acc += m * self.mix.channels[j][idx] as f64;
                        }
                    }
                }
                self.rotated[i][k] = acc as f32;
            }
        }
        self.matrix = next;
        let inputs: Vec<&[f32]> = self.rotated.iter().map(|c| c.as_slice()).collect();
        self.conv.process(&inputs, &mut self.out);
        for ch in self.out.iter_mut() {
            for v in ch.iter_mut() {
                *v = (*v * self.gain).clamp(-1.0, 1.0);
            }
        }
        self.control.position.store(start + TRACKED_BLOCK, Ordering::Relaxed);
        self.out_pos = 0;
    }

    /// Fills an interleaved stereo buffer; silence while paused and after
    /// the end (then it stops).
    pub fn fill(&mut self, data: &mut [f32]) {
        let end = self.mix.len() + 2 * TRACKED_BLOCK;
        for frame in data.chunks_mut(2) {
            if !self.control.playing.load(Ordering::Relaxed) {
                frame.fill(0.0);
                continue;
            }
            if self.out_pos >= TRACKED_BLOCK {
                if self.control.position.load(Ordering::Relaxed) >= end {
                    self.control.playing.store(false, Ordering::Relaxed);
                    frame.fill(0.0);
                    continue;
                }
                self.render_block();
            }
            frame[0] = self.out[0][self.out_pos];
            if frame.len() > 1 {
                frame[1] = self.out[1][self.out_pos];
            }
            self.out_pos += 1;
        }
    }
}

/// Level for the tracked playback: the decoded mix (head straight ahead)
/// at the loudness of the headphone mix, but its peaks below -1 dBFS.
pub fn tracked_gain(mix: &AudioBuffer, filters: &[[Vec<f32>; 2]], reference: &AudioBuffer) -> f64 {
    let wrapped: Vec<Option<[Vec<f32>; 2]>> = filters.iter().cloned().map(Some).collect();
    let decoded = decode_sum(mix, &wrapped);
    let (a, b) = (measure_integrated_loudness(&decoded), measure_integrated_loudness(reference));
    let mut gain = if a > -70.0 && b > -70.0 { 10f64.powf((b - a) / 20.0) } else { 1.0 };
    let peak = decoded.channels.iter().flatten().fold(0.0f64, |m, &v| m.max((v as f64).abs()));
    let ceiling = 10f64.powf(-1.0 / 20.0);
    if peak * gain > ceiling {
        gain = ceiling / peak.max(1e-12);
    }
    gain
}
#[cfg(test)]
mod tests {
    use super::*;

    /// A source on the right, the head turned 90 degrees to the right:
    /// the turned field has the source straight ahead.
    #[test]
    fn rotation_follows_the_head() {
        let rot = Rotator::new(3);
        let n = 16;
        let mut b = vec![0.0; n];
        sn3d(speaker_dir(90.0, 0.0), 3, &mut b);
        let m = rot.matrix(90.0, 0.0, 0.0);
        let turned: Vec<f64> = (0..n).map(|i| (0..n).map(|j| m[i * n + j] * b[j]).sum()).collect();
        let mut want = vec![0.0; n];
        sn3d(speaker_dir(0.0, 0.0), 3, &mut want);
        for k in 0..n {
            assert!((turned[k] - want[k]).abs() < 1e-6, "acn {k}: {} vs {}", turned[k], want[k]);
        }
        // looking up 30 degrees: a source 30 degrees up in front is straight ahead
        sn3d(speaker_dir(0.0, 30.0), 3, &mut b);
        let m = rot.matrix(0.0, 30.0, 0.0);
        let turned: Vec<f64> = (0..n).map(|i| (0..n).map(|j| m[i * n + j] * b[j]).sum()).collect();
        for k in 0..n {
            assert!((turned[k] - want[k]).abs() < 1e-6, "pitch acn {k}: {} vs {}", turned[k], want[k]);
        }
    }

    /// The decoder puts a source on the right louder into the right ear,
    /// one on the left into the left ear.
    #[test]
    fn decoder_keeps_left_and_right() {
        let hrtf = HrtfChoice::standard();
        let filters = ambisonic_filters(&hrtf, 3, 48000);
        let mut y = vec![0.0; 16];
        for (angle, right_louder) in [(90.0, true), (-90.0, false)] {
            sn3d(speaker_dir(angle, 0.0), 3, &mut y);
            let mut e = [0.0f64; 2];
            for ear in 0..2 {
                let len = filters[0][ear].len();
                let ir: Vec<f64> = (0..len).map(|t| (0..16).map(|k| y[k] * filters[k][ear][t] as f64).sum()).collect();
                e[ear] = ir.iter().map(|v| v * v).sum();
            }
            assert_eq!(e[1] > 2.0 * e[0], right_louder, "{angle}: {e:?}");
            assert_eq!(e[0] > 2.0 * e[1], !right_louder, "{angle}: {e:?}");
        }
    }
}
