//! Sound: the listener's equalizer and the automatic sound optimization.
//!
//! The optimization adapts to the audio file and to the simulated room:
//! - file: its long-term spectrum (third octaves, silent parts left out)
//!   compared with a target balance (music: flat 50-200 Hz, then falling
//!   3 dB per octave, steeper above 10 kHz; speech: the long-term speech
//!   spectrum with a little more presence); only what is clearly off (more
//!   than 2 dB) is moved towards it, at most +6 / -8 dB, nothing is lifted
//!   where the file has (almost) nothing (MP3 cut-off, no deep bass);
//! - room: the reverb's (reflections + late reverb) spectrum compared with
//!   the direct sound's, in octaves, relative to their 250 Hz - 2 kHz
//!   difference: a booming or dull reverb is evened out (cut up to 10 dB,
//!   lifted up to 4 dB) - on the reverb only, the direct sound and with it
//!   the direction cues stay as they are;
//! - clarity: the reverb is lowered while the source is loud and comes back
//!   in the pauses (depth from the room's reverb-to-direct ratio, release
//!   from its reverb time);
//! - dynamics: a wide loudness range (EBU R 128 LRA) is narrowed by a slow
//!   leveller (1.5 s loudness, centred, no pumping; pauses aren't lifted);
//! - character: a tilt around 1 kHz (warm / bright).
//! Everything runs before the loudness stage, so the level stays matched.
//! Off unless chosen; with everything off the mix is bit-identical.

use crate::fft::{fft, C64};
use crate::headphone::{eq_fir, graphic_db, EqSpec};
use crate::loudness::k_weighting;
use crate::reverb::fft_convolve_mono;
use crate::AudioBuffer;
use rayon::prelude::*;
use std::f64::consts::PI;

/// Centre frequencies of the equalizer's ten bands (Hz).
pub const EQ_BANDS: [f64; 10] = [31.25, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
/// Largest gain of an equalizer band (dB, both ways).
pub const EQ_LIMIT_DB: f64 = 12.0;
/// Deviations of the file's balance up to this much are left alone (dB).
const FILE_DEADBAND_DB: f64 = 2.0;
/// Character tilt limit (dB at the ends of the range).
const TILT_LIMIT_DB: f64 = 6.0;

/// The automatic optimization: strengths 0..1 of its parts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoTone {
    /// Adapt the tonal balance to the audio file.
    pub file: f64,
    /// Even out the simulated room's coloration of the reverb.
    pub room: f64,
    /// Lower the reverb while the source is loud.
    pub clarity: f64,
    /// Narrow a wide loudness range.
    pub dynamics: f64,
    /// Tilt around 1 kHz in dB per octave (negative = warmer, positive =
    /// brighter).
    pub character: f64,
    /// The file is speech (another target balance).
    pub speech: bool,
}

impl AutoTone {
    pub fn is_active(&self) -> bool {
        self.file > 0.0 || self.room > 0.0 || self.clarity > 0.0 || self.dynamics > 0.0 || self.character != 0.0
    }
}

/// What the listener chose: equalizer (gains of EQ_BANDS in dB) and the
/// automatic optimization; None = off.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToneSettings {
    pub eq: Option<[f64; 10]>,
    pub auto: Option<AutoTone>,
}

impl ToneSettings {
    pub fn is_active(&self) -> bool {
        self.eq_active() || self.auto.is_some_and(|a| a.is_active())
    }
    pub fn eq_active(&self) -> bool {
        self.eq.is_some_and(|g| g.iter().any(|v| v.abs() > 1e-9))
    }
    /// The optimization's room parts, if any of them is on.
    pub(crate) fn room_auto(&self) -> Option<AutoTone> {
        self.auto.filter(|a| a.room > 0.0 || a.clarity > 0.0)
    }
}

/// One band of a report: centre (Hz), what was measured (dB; file: above
/// (+) or below (-) the target balance; room: how much more the reverb has
/// there than the direct sound) and what was applied (dB).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandChange {
    pub hz: f64,
    pub measured_db: f64,
    pub applied_db: f64,
}

/// What the optimization did to the room of one source.
#[derive(Clone, Debug, Default)]
pub struct RoomReport {
    /// Per EQ band (only filled when the room part is on).
    pub bands: Vec<BandChange>,
    /// Reverb relative to the direct sound (dB).
    pub reverb_db: f64,
    /// Deepest lowering of the reverb while the source was loud (dB).
    pub duck_db: f64,
}

/// What the sound stage did to a mix (for the listener: shown as text).
#[derive(Clone, Debug, Default)]
pub struct ToneReport {
    /// The file's balance per EQ band (empty: that part is off).
    pub file: Vec<BandChange>,
    pub speech: bool,
    pub room: Option<RoomReport>,
    /// Loudness range before and after (LU); None: that part is off.
    pub dynamics: Option<(f64, f64)>,
    /// The character tilt used (dB per octave).
    pub character: f64,
    /// The equalizer was applied.
    pub eq: bool,
}

// ------------------------------------------------------------ analysis

const FRAME: usize = 16384;
const MAX_FRAMES: usize = 480;

/// Start of the analysis frames (half overlap, at most MAX_FRAMES spread
/// over the whole length) where the channels aren't (nearly) silent: no
/// digital silence, not more than 20 dB below the mean.
fn select_frames(channels: &[&[f32]]) -> Vec<usize> {
    let len = channels.iter().map(|c| c.len()).max().unwrap_or(0);
    let hop = FRAME / 2;
    let count = if len > FRAME { (len - FRAME) / hop + 1 } else { 1 };
    let stride = count.div_ceil(MAX_FRAMES).max(1);
    let starts: Vec<usize> = (0..count).step_by(stride).map(|k| k * hop).collect();
    let energy: Vec<f64> = starts
        .iter()
        .map(|&s| {
            let mut e = 0.0f64;
            for ch in channels {
                let end = (s + FRAME).min(ch.len());
                for &v in ch.get(s..end).unwrap_or(&[]) {
                    e += v as f64 * v as f64;
                }
            }
            e / (FRAME * channels.len().max(1)) as f64
        })
        .collect();
    let audible: Vec<f64> = energy.iter().copied().filter(|&e| e > 1e-10).collect();
    let mean = if audible.is_empty() { 0.0 } else { audible.iter().sum::<f64>() / audible.len() as f64 };
    let keep: Vec<usize> = starts.iter().zip(&energy).filter(|(_, &e)| e > 1e-10 && e >= mean * 0.01).map(|(&s, _)| s).collect();
    if keep.is_empty() {
        starts
    } else {
        keep
    }
}

/// Mean power spectrum (bins 0..=FRAME/2, Hann window) of the channels'
/// summed power over the given frames.
fn power_spectrum(channels: &[&[f32]], starts: &[usize]) -> Vec<f64> {
    let bins = FRAME / 2 + 1;
    let window: Vec<f64> = (0..FRAME).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / FRAME as f64).cos()).collect();
    let sum = starts
        .par_iter()
        .map(|&start| {
            let mut acc = vec![0.0f64; bins];
            let mut buf = vec![C64::new(0.0, 0.0); FRAME];
            for ch in channels {
                for (i, b) in buf.iter_mut().enumerate() {
                    let v = ch.get(start + i).copied().unwrap_or(0.0) as f64;
                    *b = C64::new(v * window[i], 0.0);
                }
                fft(&mut buf, false);
                for (a, b) in acc.iter_mut().zip(&buf) {
                    *a += b.norm_sqr();
                }
            }
            acc
        })
        .reduce(
            || vec![0.0f64; bins],
            |mut a, b| {
                for (x, y) in a.iter_mut().zip(b) {
                    *x += y;
                }
                a
            },
        );
    let n = starts.len().max(1) as f64;
    sum.into_iter().map(|v| v / n).collect()
}

/// Level (dB, power) of the bands `width_oct` wide around the centres.
fn band_levels(psd: &[f64], sample_rate: f64, centres: &[f64], width_oct: f64) -> Vec<f64> {
    let df = sample_rate / FRAME as f64;
    let last = psd.len() - 1;
    centres
        .iter()
        .map(|&fc| {
            let lo = fc * 2f64.powf(-width_oct / 2.0);
            let hi = (fc * 2f64.powf(width_oct / 2.0)).min(sample_rate / 2.0);
            let k0 = (lo / df).ceil() as usize;
            let k1 = ((hi / df).floor() as usize).min(last);
            let p = if k1 >= k0 {
                psd[k0..=k1].iter().sum::<f64>()
            } else {
                psd[((fc / df).round() as usize).min(last)] * (hi - lo) / df
            };
            10.0 * (p + 1e-30).log10()
        })
        .collect()
}

/// Three-point smoothing (1/4, 1/2, 1/4; the ends repeated).
fn smooth(v: &[f64]) -> Vec<f64> {
    let n = v.len();
    (0..n)
        .map(|i| {
            let a = v[i.saturating_sub(1)];
            let b = v[(i + 1).min(n - 1)];
            0.25 * a + 0.5 * v[i] + 0.25 * b
        })
        .collect()
}

/// Third-octave centres the curves are computed on (25 Hz .. 20 kHz; the
/// octaves of EQ_BANDS are among them).
fn third_octaves() -> Vec<f64> {
    (-16..=13).map(|k| 1000.0 * 2f64.powf(k as f64 / 3.0)).collect()
}

fn grid_index(hz: f64) -> usize {
    (((hz / 1000.0).log2() * 3.0).round() as i64 + 16) as usize
}

/// Long-term speech spectrum (third octaves, after Byrne et al. 1994) with
/// 1-2 dB more presence (2-5 kHz) and less rumble, dB relative to 500 Hz.
const SPEECH_TARGET: [(f64, f64); 26] = [
    (25.0, -34.0),
    (63.0, -24.0),
    (100.0, -10.0),
    (125.0, -5.0),
    (160.0, -3.5),
    (200.0, -1.0),
    (250.0, 0.0),
    (315.0, -1.0),
    (400.0, 0.0),
    (500.0, 0.0),
    (630.0, -1.5),
    (800.0, -4.0),
    (1000.0, -6.5),
    (1250.0, -7.0),
    (1600.0, -7.5),
    (2000.0, -9.0),
    (2500.0, -9.0),
    (3150.0, -10.0),
    (4000.0, -11.0),
    (5000.0, -12.5),
    (6300.0, -14.0),
    (8000.0, -15.5),
    (10000.0, -17.0),
    (12500.0, -20.0),
    (16000.0, -24.0),
    (20000.0, -30.0),
];

/// Target balance (dB per third octave, relative).
fn target_db(f: f64, speech: bool) -> f64 {
    if speech {
        return graphic_db(&SPEECH_TARGET, f);
    }
    if f < 50.0 {
        -6.0 * (50.0 / f).log2()
    } else if f <= 200.0 {
        0.0
    } else if f <= 10000.0 {
        -3.0 * (f / 200.0).log2()
    } else {
        -3.0 * 50f64.log2() - 9.0 * (f / 10000.0).log2()
    }
}

/// Gains (dB, third-octave grid) that move the file's balance towards the
/// target, and the report per EQ band.
fn file_correction(source: &AudioBuffer, auto: &AutoTone) -> (Vec<f64>, Vec<BandChange>) {
    let channels: Vec<&[f32]> = source.channels.iter().map(|c| c.as_slice()).collect();
    let starts = select_frames(&channels);
    let psd = power_spectrum(&channels, &starts);
    let grid = third_octaves();
    let level = smooth(&band_levels(&psd, source.sample_rate as f64, &grid, 1.0 / 3.0));
    let mut deviation: Vec<f64> = grid.iter().zip(&level).map(|(&f, &l)| l - target_db(f, auto.speech)).collect();
    // relative to the middle (250 Hz - 4 kHz): the level is set later anyway
    let mid: Vec<f64> = grid.iter().zip(&deviation).filter(|(&f, _)| (250.0..=4000.0).contains(&f)).map(|(_, &d)| d).collect();
    let offset = mid.iter().sum::<f64>() / mid.len().max(1) as f64;
    for d in deviation.iter_mut() {
        *d -= offset;
    }
    let loudest = level.iter().copied().fold(f64::MIN, f64::max);
    let highs: Vec<f64> = grid.iter().zip(&level).filter(|(&f, _)| (4000.0..=8000.0).contains(&f)).map(|(_, &l)| l).collect();
    let highs = highs.iter().sum::<f64>() / highs.len().max(1) as f64;
    let gains: Vec<f64> = grid
        .iter()
        .zip(&deviation)
        .zip(&level)
        .map(|((&f, &d), &l)| {
            let mut g = (-d.signum() * (d.abs() - FILE_DEADBAND_DB).max(0.0)).clamp(-8.0, 6.0) * auto.file;
            // nothing to lift where the file has (almost) nothing
            if l < loudest - 60.0 || (f > 10000.0 && l < highs - 30.0) {
                g = g.min(0.0);
            }
            if !(40.0..=16000.0).contains(&f) {
                g = g.min(3.0);
            }
            g
        })
        .collect();
    let gains = smooth(&gains);
    let report = EQ_BANDS
        .iter()
        .map(|&hz| {
            let i = grid_index(hz);
            BandChange { hz, measured_db: deviation[i], applied_db: gains[i] }
        })
        .collect();
    (gains, report)
}

// ------------------------------------------------------------ the mix

/// Equalizer, the file's balance, character and dynamics on the finished
/// spatial mix (before headphone correction and loudness stage). `source`:
/// the original(s) the balance is measured on.
pub fn process_mix(
    mix: &mut AudioBuffer,
    source: &AudioBuffer,
    tone: &ToneSettings,
    room: Option<RoomReport>,
    weights: Option<&[f64]>,
    progress: &(dyn Fn(f64) + Sync),
) -> ToneReport {
    let mut report = ToneReport { room, eq: tone.eq_active(), ..ToneReport::default() };
    let grid = third_octaves();
    let mut curve = vec![0.0f64; grid.len()];
    if let Some(a) = tone.auto {
        report.speech = a.speech;
        if a.file > 0.0 {
            let (gains, bands) = file_correction(source, &a);
            for (c, g) in curve.iter_mut().zip(gains) {
                *c += g;
            }
            report.file = bands;
        }
        if a.character != 0.0 {
            for (c, &f) in curve.iter_mut().zip(&grid) {
                *c += (a.character * (f / 1000.0).log2()).clamp(-TILT_LIMIT_DB, TILT_LIMIT_DB);
            }
            report.character = a.character;
        }
    }
    if let Some(eq) = tone.eq.filter(|_| tone.eq_active()) {
        let points: Vec<(f64, f64)> = EQ_BANDS.iter().copied().zip(eq.iter().map(|g| g.clamp(-EQ_LIMIT_DB, EQ_LIMIT_DB))).collect();
        for (c, &f) in curve.iter_mut().zip(&grid) {
            *c += graphic_db(&points, f);
        }
    }
    progress(0.3);
    if curve.iter().any(|v| v.abs() > 0.01) {
        let spec = EqSpec { filters: Vec::new(), graphic: grid.iter().copied().zip(curve).collect() };
        filter_channels(&mut mix.channels, &eq_fir(&spec, mix.sample_rate), 1.0);
    }
    progress(0.7);
    if let Some(a) = tone.auto.filter(|a| a.dynamics > 0.0) {
        report.dynamics = Some(level_dynamics(mix, a.dynamics, weights));
    }
    progress(1.0);
    report
}

/// Every channel through the FIR (same length), times `gain`.
fn filter_channels(channels: &mut [Vec<f32>], fir: &[f32], gain: f64) {
    channels.par_iter_mut().for_each(|ch| {
        let filtered = fft_convolve_mono(ch, fir);
        for (o, &v) in ch.iter_mut().zip(&filtered) {
            *o = (v as f64 * gain) as f32;
        }
    });
}

// ------------------------------------------------------------ the room

/// The room parts of one source: `dry` = direct sound (times `dry_gain`),
/// `wet` = reflections + late reverb (changed in place). `rt60`: the
/// room's reverb time (s).
pub(crate) fn process_room(dry: &[&[f32]], dry_gain: f64, wet: &mut [Vec<f32>], sample_rate: u32, auto: &AutoTone, rt60: f64) -> RoomReport {
    let sr = sample_rate as f64;
    // the same moments for both: while the source sounds
    let starts = select_frames(dry);
    let dry_psd = power_spectrum(dry, &starts);
    let wet_psd = {
        let refs: Vec<&[f32]> = wet.iter().map(|c| c.as_slice()).collect();
        power_spectrum(&refs, &starts)
    };
    let gain_db = 20.0 * dry_gain.max(1e-12).log10();
    let direct: Vec<f64> = band_levels(&dry_psd, sr, &EQ_BANDS, 1.0).iter().map(|v| v + gain_db).collect();
    let reverb = band_levels(&wet_psd, sr, &EQ_BANDS, 1.0);
    let direct_energy = dry_psd.iter().sum::<f64>() * dry_gain * dry_gain;
    let reverb_db = 10.0 * (wet_psd.iter().sum::<f64>().max(1e-30) / direct_energy.max(1e-30)).log10();
    // (smoothed over neighbouring octaves: single notes of the music and
    // the direct sound's direction cues shouldn't steer it)
    let excess = smooth(&reverb.iter().zip(&direct).map(|(w, d)| w - d).collect::<Vec<f64>>());
    let reference = excess[3..=6].iter().sum::<f64>() / 4.0; // 250 Hz .. 2 kHz
    let loudest = direct.iter().copied().fold(f64::MIN, f64::max);
    let mut report = RoomReport { reverb_db, ..RoomReport::default() };
    if auto.room > 0.0 {
        let gains: Vec<f64> = excess
            .iter()
            .zip(&direct)
            .zip(&EQ_BANDS)
            .map(|((&e, &d), &hz)| {
                let e = e - reference;
                // (1 dB is left alone. Lifted at most 2 dB and not above
                // 4 kHz: a dark large room is its character, its lifted
                // highs sound harsh.)
                let g = -e.signum() * (e.abs() - 1.0).max(0.0) * auto.room;
                let lift = if hz <= 4000.0 { 2.0 } else { 0.0 };
                if d > loudest - 50.0 {
                    g.clamp(-10.0, lift)
                } else {
                    0.0
                }
            })
            .collect();
        report.bands = EQ_BANDS
            .iter()
            .zip(&excess)
            .zip(&gains)
            .map(|((&hz, &e), &g)| BandChange { hz, measured_db: e - reference, applied_db: g })
            .collect();
        if gains.iter().any(|g| g.abs() > 0.05) {
            let spec = EqSpec { filters: Vec::new(), graphic: EQ_BANDS.iter().copied().zip(gains.iter().copied()).collect() };
            // (eq_fir is 0 dB at 1 kHz: give that band its own gain back)
            filter_channels(wet, &eq_fir(&spec, sample_rate), 10f64.powf(gains[5] / 20.0));
        }
    }
    if auto.clarity > 0.0 {
        let depth = auto.clarity * ((reverb_db + 15.0) / 2.0).clamp(0.0, 8.0);
        report.duck_db = duck(dry, dry_gain, wet, sr, depth, rt60);
    }
    report
}

/// Lowers `wet` by up to `depth_db` while the direct sound is near its loud
/// level (attack 20 ms, release 0.3 x reverb time, 0.15..1 s). Returns the
/// deepest lowering applied (dB).
fn duck(dry: &[&[f32]], dry_gain: f64, wet: &mut [Vec<f32>], sr: f64, depth_db: f64, rt60: f64) -> f64 {
    if depth_db < 0.1 {
        return 0.0;
    }
    let block = ((0.005 * sr) as usize).max(1);
    let dry_len = dry.iter().map(|c| c.len()).max().unwrap_or(0);
    let wet_len = wet.iter().map(|c| c.len()).max().unwrap_or(0);
    let envelope: Vec<f64> = (0..dry_len.div_ceil(block))
        .map(|b| {
            let mut e = 0.0f64;
            for ch in dry {
                for &v in ch.get(b * block..((b + 1) * block).min(ch.len())).unwrap_or(&[]) {
                    e += v as f64 * v as f64;
                }
            }
            10.0 * (e / block as f64 * dry_gain * dry_gain + 1e-20).log10()
        })
        .collect();
    let top = envelope.iter().copied().fold(-200.0, f64::max);
    let mut sounding: Vec<f64> = envelope.iter().copied().filter(|&e| e > top - 60.0).collect();
    if sounding.is_empty() {
        return 0.0;
    }
    sounding.sort_by(|a, b| a.total_cmp(b));
    let loud = sounding[((sounding.len() - 1) as f64 * 0.95) as usize];
    let dt = block as f64 / sr;
    let attack = (-dt / 0.02).exp();
    let release = (-dt / (0.3 * rt60).clamp(0.15, 1.0)).exp();
    let mut g = 0.0f64;
    let mut deepest = 0.0f64;
    let gains: Vec<f64> = (0..wet_len.div_ceil(block) + 1)
        .map(|b| {
            let e = envelope.get(b).copied().unwrap_or(-200.0);
            let target = -depth_db * ((e - (loud - 20.0)) / 14.0).clamp(0.0, 1.0);
            let coef = if target < g { attack } else { release };
            g = target + (g - target) * coef;
            deepest = deepest.min(g);
            g
        })
        .collect();
    wet.par_iter_mut().for_each(|ch| {
        for (n, v) in ch.iter_mut().enumerate() {
            let b = n / block;
            let u = (n % block) as f64 / block as f64;
            let db = gains[b] + (gains[b + 1] - gains[b]) * u;
            *v = (*v as f64 * 10f64.powf(db / 20.0)) as f32;
        }
    });
    -deepest
}

// ------------------------------------------------------------ dynamics

/// K-weighted mean square per 100 ms segment (channels weighted).
fn segment_powers(buffer: &AudioBuffer, step: usize, weights: Option<&[f64]>) -> Vec<f64> {
    let sr = buffer.sample_rate as f64;
    let n = buffer.len() / step;
    let per_channel: Vec<Vec<f64>> = buffer
        .channels
        .par_iter()
        .map(|ch| {
            let k = k_weighting(ch, sr);
            (0..n).map(|s| k[s * step..(s + 1) * step].iter().map(|&v| v as f64 * v as f64).sum::<f64>() / step as f64).collect()
        })
        .collect();
    let mut sum = vec![0.0f64; n];
    for (c, p) in per_channel.iter().enumerate() {
        let w = weights.and_then(|w| w.get(c)).copied().unwrap_or(1.0);
        for (a, b) in sum.iter_mut().zip(p) {
            *a += b * w;
        }
    }
    sum
}

/// Loudness (LUFS) of a window of ±`half` segments around each segment.
fn window_loudness(seg: &[f64], half: usize) -> Vec<f64> {
    let n = seg.len();
    let mut prefix = vec![0.0f64; n + 1];
    for (i, &p) in seg.iter().enumerate() {
        prefix[i + 1] = prefix[i] + p;
    }
    (0..n)
        .map(|i| {
            let a = i.saturating_sub(half);
            let b = (i + half + 1).min(n);
            -0.691 + 10.0 * ((prefix[b] - prefix[a]) / (b - a) as f64 + 1e-20).log10()
        })
        .collect()
}

/// Short-term loudness values (3 s) that pass the gates of EBU Tech 3342
/// (absolute -70 LUFS, relative -20 LU).
fn gated_short_term(seg: &[f64]) -> Vec<f64> {
    let st = window_loudness(seg, 15);
    let absolute: Vec<f64> = st.into_iter().filter(|&l| l > -70.0).collect();
    if absolute.is_empty() {
        return absolute;
    }
    let mean = absolute.iter().map(|l| 10f64.powf(l / 10.0)).sum::<f64>() / absolute.len() as f64;
    let threshold = 10.0 * mean.log10() - 20.0;
    absolute.into_iter().filter(|&l| l > threshold).collect()
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    sorted[(((sorted.len() - 1) as f64) * p).round() as usize]
}

/// Loudness range (LU), None for very short mixes.
fn loudness_range(seg: &[f64]) -> Option<f64> {
    let mut v = gated_short_term(seg);
    if v.len() < 10 {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    Some(percentile(&v, 0.95) - percentile(&v, 0.10))
}

/// Narrows a loudness range wider than 18 - 10 x strength LU towards that
/// (a slow leveller around the median loudness). Returns the range before
/// and after (LU).
fn level_dynamics(mix: &mut AudioBuffer, strength: f64, weights: Option<&[f64]>) -> (f64, f64) {
    let step = ((0.1 * mix.sample_rate as f64).round() as usize).max(1);
    let seg = segment_powers(mix, step, weights);
    let Some(before) = loudness_range(&seg) else {
        return (0.0, 0.0);
    };
    let target = 18.0 - 10.0 * strength;
    if before <= target + 0.5 {
        return (before, before);
    }
    let k = 1.0 - target / before;
    let mut st = gated_short_term(&seg);
    st.sort_by(|a, b| a.total_cmp(&b));
    let median = percentile(&st, 0.5);
    let level = window_loudness(&seg, 7);
    let raw: Vec<f64> = level
        .iter()
        .map(|&l| {
            let g = if l < median - 30.0 {
                0.0 // pauses aren't lifted
            } else if l < median - 20.0 {
                20.0 * k * (l - (median - 30.0)) / 10.0
            } else {
                (median - l) * k
            };
            g.clamp(-10.0, 10.0)
        })
        .collect();
    let average = |v: &[f64]| -> Vec<f64> {
        let n = v.len();
        (0..n)
            .map(|i| {
                let a = i.saturating_sub(2);
                let b = (i + 3).min(n);
                v[a..b].iter().sum::<f64>() / (b - a) as f64
            })
            .collect()
    };
    let gains = average(&average(&raw));
    if gains.is_empty() {
        return (before, before);
    }
    let last = gains.len() - 1;
    mix.channels.par_iter_mut().for_each(|ch| {
        for (n, v) in ch.iter_mut().enumerate() {
            // segment centres at (s + 0.5) x step
            let x = (n as f64 / step as f64 - 0.5).max(0.0);
            let s = (x.floor() as usize).min(last);
            let u = if s >= last { 0.0 } else { x - s as f64 };
            let db = gains[s] + (gains[(s + 1).min(last)] - gains[s]) * u;
            *v = (*v as f64 * 10f64.powf(db / 20.0)) as f32;
        }
    });
    let after = loudness_range(&segment_powers(mix, step, weights)).unwrap_or(before);
    (before, after)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(len: usize, seed: u32) -> Vec<f32> {
        let mut s = seed;
        (0..len)
            .map(|_| {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                ((s >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.5
            })
            .collect()
    }

    /// The analysis finds a band that is too loud and the correction cuts it.
    #[test]
    fn file_balance_finds_a_bass_hump() {
        let sr = 48000u32;
        // music-like noise: the target's shape, then +9 dB around 125 Hz
        let mut x = noise(sr as usize * 8, 7);
        let grid = third_octaves();
        let mut spec = EqSpec::default();
        for &f in &grid {
            let hump = if (100.0..=160.0).contains(&f) { 9.0 } else { 0.0 };
            // white noise rises 3 dB per octave in third octaves
            spec.graphic.push((f, target_db(f, false) - 3.0 * (f / 1000.0).log2() + hump));
        }
        let fir = eq_fir(&spec, sr);
        let y = fft_convolve_mono(&x, &fir);
        let n = x.len();
        x.copy_from_slice(&y[..n]);
        let source = AudioBuffer { sample_rate: sr, channels: vec![x] };
        let auto = AutoTone { file: 1.0, room: 0.0, clarity: 0.0, dynamics: 0.0, character: 0.0, speech: false };
        let (_, bands) = file_correction(&source, &auto);
        let at = |hz: f64| bands.iter().find(|b| b.hz == hz).unwrap();
        assert!(at(125.0).measured_db > 5.0, "{:?}", at(125.0));
        assert!(at(125.0).applied_db < -3.0, "{:?}", at(125.0));
        // balanced elsewhere: nothing to do there
        assert!(at(1000.0).applied_db.abs() < 0.6, "{:?}", at(1000.0));
        assert!(at(4000.0).applied_db.abs() < 0.6, "{:?}", at(4000.0));
    }

    /// The leveller narrows a loudness range that is too wide.
    #[test]
    fn dynamics_narrow_the_range() {
        let sr = 48000u32;
        let mut x = noise(sr as usize * 40, 3);
        // 10 s loud, 10 s 20 dB quieter, twice
        for (i, v) in x.iter_mut().enumerate() {
            if (i / (sr as usize * 10)) % 2 == 1 {
                *v *= 0.1;
            }
        }
        let mut mix = AudioBuffer { sample_rate: sr, channels: vec![x.clone(), x] };
        let (before, after) = level_dynamics(&mut mix, 1.0, None);
        assert!(before > 15.0, "{before}");
        assert!(after < before - 5.0, "{before} -> {after}");
    }

    /// Ducking lowers the reverb while the direct sound plays and gives it
    /// back afterwards.
    #[test]
    fn clarity_ducks_and_releases() {
        let sr = 48000u32;
        let len = sr as usize * 4;
        let mut d = noise(len, 5);
        for v in d[len / 2..].iter_mut() {
            *v = 0.0;
        }
        let mut wet = vec![vec![0.1f32; len]];
        let deepest = duck(&[&d], 1.0, &mut wet, sr as f64, 6.0, 1.0);
        assert!((deepest - 6.0).abs() < 0.5, "{deepest}");
        let at = |t: f64| 20.0 * (wet[0][(t * sr as f64) as usize] as f64 / 0.1).log10();
        assert!(at(1.0) < -5.0, "{}", at(1.0));
        assert!(at(3.9) > -0.5, "{}", at(3.9));
    }
}
