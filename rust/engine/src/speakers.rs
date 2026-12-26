//! Output for loudspeakers (5.1, 7.1, 7.1.4) and Ambisonics (AmbiX, 1st
//! and 3rd order) instead of headphones. The movement, the room (mirror
//! images, late reverb) and the levels are the same as for the binaural
//! mix; only the last step differs: instead of HRTF filters the source is
//! panned onto the loudspeakers (VBAP) or encoded into spherical harmonics.
//! The late reverb gets one decorrelated tail per channel.

use crate::binaural::{frac_delay_table, Motion, FRAC_DELAY_STEPS, FRAC_DELAY_TAPS};
use crate::mix::{downmix_to_mono, path_gain_db, MixParams, Spatial, Stage, MAX_CROSSOVER_SECONDS, PATH_MIN_GAIN_DISTANCE};
use crate::path::{PathSpec, Shape, SourcePath};
use crate::reverb::{
    calibrate_late_level, channel_energy, convolver_normalization_scale, decorrelation_filter, estimate_rt60, fft_convolve,
    fft_convolve_mono, match_room_to_rt60, prepare_late_reverb_ir, synthesize_late_reverb_channels,
};
use crate::room::{
    bus_hrirs, bus_unit_vectors, reflection_crossover_time, render_early_reflections_decoded, room_bounds, room_geometry,
    room_limits, unit_vector, PathReflections, SPEED_OF_SOUND,
};
use crate::{data, round_half_up, report, AudioBuffer, Progress};
use rayon::prelude::*;
use std::f64::consts::PI;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// A loudspeaker: direction (0 = front, 90 = right, clockwise seen from
/// above, like the program's directions) and elevation in degrees.
#[derive(Clone, Copy, Debug)]
pub struct Speaker {
    pub angle: f64,
    pub elevation: f64,
    pub lfe: bool,
}

const fn sp(angle: f64, elevation: f64) -> Speaker {
    Speaker { angle, elevation, lfe: false }
}
const LFE: Speaker = Speaker { angle: 0.0, elevation: 0.0, lfe: true };

/// Channel order = WAV channel order of the channel mask (Microsoft
/// WAVEFORMATEXTENSIBLE): FL FR FC LFE BL BR SL SR TFL TFR TBL TBR.
const SPEAKERS_51: [Speaker; 6] = [sp(-30.0, 0.0), sp(30.0, 0.0), sp(0.0, 0.0), LFE, sp(-110.0, 0.0), sp(110.0, 0.0)];
const SPEAKERS_71: [Speaker; 8] =
    [sp(-30.0, 0.0), sp(30.0, 0.0), sp(0.0, 0.0), LFE, sp(-140.0, 0.0), sp(140.0, 0.0), sp(-90.0, 0.0), sp(90.0, 0.0)];
const SPEAKERS_714: [Speaker; 12] = [
    sp(-30.0, 0.0),
    sp(30.0, 0.0),
    sp(0.0, 0.0),
    LFE,
    sp(-140.0, 0.0),
    sp(140.0, 0.0),
    sp(-90.0, 0.0),
    sp(90.0, 0.0),
    sp(-45.0, 45.0),
    sp(45.0, 45.0),
    sp(-135.0, 45.0),
    sp(135.0, 45.0),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Layout {
    Surround51,
    Surround71,
    Surround714,
    Ambisonics1,
    Ambisonics3,
}

impl Layout {
    pub const ALL: [Layout; 5] =
        [Layout::Surround51, Layout::Surround71, Layout::Surround714, Layout::Ambisonics1, Layout::Ambisonics3];

    pub fn key(self) -> &'static str {
        match self {
            Layout::Surround51 => "5.1",
            Layout::Surround71 => "7.1",
            Layout::Surround714 => "7.1.4",
            Layout::Ambisonics1 => "foa",
            Layout::Ambisonics3 => "hoa3",
        }
    }

    pub fn from_key(key: &str) -> Option<Layout> {
        Layout::ALL.into_iter().find(|l| l.key() == key)
    }

    pub fn ambisonic_order(self) -> Option<usize> {
        match self {
            Layout::Ambisonics1 => Some(1),
            Layout::Ambisonics3 => Some(3),
            _ => None,
        }
    }

    pub fn speakers(self) -> &'static [Speaker] {
        match self {
            Layout::Surround51 => &SPEAKERS_51,
            Layout::Surround71 => &SPEAKERS_71,
            Layout::Surround714 => &SPEAKERS_714,
            _ => &[],
        }
    }

    pub fn channels(self) -> usize {
        match self.ambisonic_order() {
            Some(n) => (n + 1) * (n + 1),
            None => self.speakers().len(),
        }
    }

    /// WAVEFORMATEXTENSIBLE channel mask (0 for Ambisonics).
    pub fn channel_mask(self) -> u32 {
        match self {
            Layout::Surround51 => 0x60F,
            Layout::Surround71 => 0x63F,
            Layout::Surround714 => 0x2D63F,
            _ => 0,
        }
    }

    /// BS.1770 channel weights for the loudness: 1.41 for the surround
    /// channels beside the listener (60-120 deg), 0 for the LFE; Ambisonics:
    /// the omnidirectional W channel only.
    pub fn loudness_weights(self) -> Vec<f64> {
        if self.ambisonic_order().is_some() {
            let mut w = vec![0.0; self.channels()];
            w[0] = 1.0;
            return w;
        }
        self.speakers()
            .iter()
            .map(|s| {
                if s.lfe {
                    0.0
                } else if s.elevation < 30.0 && (60.0..=120.0).contains(&s.angle.abs()) {
                    1.41
                } else {
                    1.0
                }
            })
            .collect()
    }
}

/// Unit vector (engine axes: x right, y up, z back) of a direction in the
/// program's convention.
fn speaker_vector(angle_deg: f64, elevation_deg: f64) -> [f64; 3] {
    unit_vector(PI - angle_deg.to_radians(), elevation_deg.to_radians())
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// Inverse of the 3x3 matrix with the rows a, b, c (None if singular).
fn inverse_rows(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> Option<[[f64; 3]; 3]> {
    let det = dot(a, cross(b, c));
    if det.abs() < 1e-9 {
        return None;
    }
    // inverse = adjugate / det; columns are the cross products
    let (x, y, z) = (cross(b, c), cross(c, a), cross(a, b));
    Some([
        [x[0] / det, y[0] / det, z[0] / det],
        [x[1] / det, y[1] / det, z[1] / det],
        [x[2] / det, y[2] / det, z[2] / det],
    ])
}

/// Real spherical harmonics, ACN order, SN3D normalization (AmbiX), up to
/// order 3, for a direction in engine axes.
pub fn sn3d(dir: [f64; 3], order: usize, out: &mut [f64]) {
    // AmbiX axes: X front, Y left, Z up
    let (x, y, z) = (-dir[2], -dir[0], dir[1]);
    out[0] = 1.0;
    if order >= 1 {
        out[1] = y;
        out[2] = z;
        out[3] = x;
    }
    if order >= 2 {
        let s3 = 3f64.sqrt();
        out[4] = s3 * x * y;
        out[5] = s3 * y * z;
        out[6] = 0.5 * (3.0 * z * z - 1.0);
        out[7] = s3 * x * z;
        out[8] = 0.5 * s3 * (x * x - y * y);
    }
    if order >= 3 {
        let a = (5.0f64 / 8.0).sqrt();
        let b = 15f64.sqrt();
        let c = (3.0f64 / 8.0).sqrt();
        out[9] = a * y * (3.0 * x * x - y * y);
        out[10] = b * x * y * z;
        out[11] = c * y * (5.0 * z * z - 1.0);
        out[12] = 0.5 * z * (5.0 * z * z - 3.0);
        out[13] = c * x * (5.0 * z * z - 1.0);
        out[14] = 0.5 * b * z * (x * x - y * y);
        out[15] = a * x * (x * x - 3.0 * y * y);
    }
}

/// Order of an ACN channel.
fn acn_order(k: usize) -> usize {
    (k as f64).sqrt().floor() as usize
}

enum PanKind {
    /// Horizontal ring: (channel, direction in radians 0..2pi), sorted.
    Ring(Vec<(usize, f64)>),
    /// 3D VBAP: speaker vectors (real ones, then virtual top/bottom),
    /// their channels (None = virtual), triangles with inverse matrices.
    Vbap { channels: Vec<Option<usize>>, triangles: Vec<([usize; 3], [[f64; 3]; 3])>, tops: Vec<usize>, ring: Vec<usize> },
    Ambisonics(usize),
}

/// Gains of all output channels for a direction.
pub struct Panner {
    kind: PanKind,
    channels: usize,
}

impl Panner {
    pub fn new(layout: Layout) -> Panner {
        let channels = layout.channels();
        if let Some(order) = layout.ambisonic_order() {
            return Panner { kind: PanKind::Ambisonics(order), channels };
        }
        let speakers = layout.speakers();
        if speakers.iter().all(|s| s.elevation == 0.0) {
            let mut ring: Vec<(usize, f64)> = speakers
                .iter()
                .enumerate()
                .filter(|(_, s)| !s.lfe)
                .map(|(i, s)| (i, s.angle.to_radians().rem_euclid(2.0 * PI)))
                .collect();
            ring.sort_by(|a, b| a.1.total_cmp(&b.1));
            return Panner { kind: PanKind::Ring(ring), channels };
        }
        // 3D: the loudspeakers plus a virtual one straight up and one
        // straight down (their share goes to the top / ear-level speakers).
        let mut vectors = Vec::new();
        let mut chans = Vec::new();
        let mut tops = Vec::new();
        let mut ring = Vec::new();
        for (i, s) in speakers.iter().enumerate() {
            if s.lfe {
                continue;
            }
            if s.elevation > 0.0 {
                tops.push(i);
            } else {
                ring.push(i);
            }
            vectors.push(speaker_vector(s.angle, s.elevation));
            chans.push(Some(i));
        }
        vectors.push([0.0, 1.0, 0.0]);
        chans.push(None);
        vectors.push([0.0, -1.0, 0.0]);
        chans.push(None);
        // Convex hull by brute force (at most 13 points).
        let n = vectors.len();
        let mut triangles = Vec::new();
        for i in 0..n {
            for j in i + 1..n {
                for k in j + 1..n {
                    let normal = cross(sub(vectors[j], vectors[i]), sub(vectors[k], vectors[i]));
                    if dot(normal, normal) < 1e-12 {
                        continue;
                    }
                    let (mut pos, mut neg) = (false, false);
                    for (m, v) in vectors.iter().enumerate() {
                        if m == i || m == j || m == k {
                            continue;
                        }
                        let side = dot(normal, sub(*v, vectors[i]));
                        if side > 1e-9 {
                            pos = true;
                        } else if side < -1e-9 {
                            neg = true;
                        }
                    }
                    if pos && neg {
                        continue;
                    }
                    if let Some(inv) = inverse_rows(vectors[i], vectors[j], vectors[k]) {
                        triangles.push(([i, j, k], inv));
                    }
                }
            }
        }
        Panner { kind: PanKind::Vbap { channels: chans, triangles, tops, ring }, channels }
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Gains for the middle of the head ("like mono"): every loudspeaker
    /// equally (total energy 1), Ambisonics: W only.
    pub fn centre_gains(&self, out: &mut [f64]) {
        out.iter_mut().for_each(|g| *g = 0.0);
        match &self.kind {
            PanKind::Ambisonics(_) => out[0] = 1.0,
            PanKind::Ring(ring) => {
                let g = (1.0 / ring.len() as f64).sqrt();
                for &(c, _) in ring {
                    out[c] = g;
                }
            }
            PanKind::Vbap { channels, .. } => {
                let real: Vec<usize> = channels.iter().flatten().copied().collect();
                let g = (1.0 / real.len() as f64).sqrt();
                for c in real {
                    out[c] = g;
                }
            }
        }
    }

    /// Gains for the middle straight above (`up`) or below the head: the
    /// loudspeakers / Ambisonics direction there; a ring without height
    /// loudspeakers can't show it and keeps the middle.
    fn lift_gains(&self, up: bool, out: &mut [f64]) {
        match &self.kind {
            PanKind::Ring(_) => self.centre_gains(out),
            _ => self.gains([0.0, if up { 1.0 } else { -1.0 }, 0.0], out),
        }
    }

    /// Gains for the unit vector `dir` (engine axes) into `out`
    /// (loudspeakers: total energy 1; Ambisonics: SN3D, W = 1).
    pub fn gains(&self, dir: [f64; 3], out: &mut [f64]) {
        out.iter_mut().for_each(|g| *g = 0.0);
        match &self.kind {
            PanKind::Ambisonics(order) => sn3d(dir, *order, out),
            PanKind::Ring(ring) => {
                let horizontal = dir[0].hypot(dir[2]);
                if horizontal < 1e-9 {
                    // straight up or down: all loudspeakers equally
                    let g = (1.0 / ring.len() as f64).sqrt();
                    for &(c, _) in ring {
                        out[c] = g;
                    }
                    return;
                }
                let a = (PI - dir[0].atan2(dir[2])).rem_euclid(2.0 * PI);
                let n = ring.len();
                let mut i = n - 1;
                for (k, &(_, sa)) in ring.iter().enumerate() {
                    if sa <= a {
                        i = k;
                    }
                }
                let j = (i + 1) % n;
                let (ca, cb) = (ring[i], ring[j]);
                let mut span = (cb.1 - ca.1).rem_euclid(2.0 * PI);
                if span < 1e-9 {
                    span = 2.0 * PI;
                }
                let u = ((a - ca.1).rem_euclid(2.0 * PI) / span).clamp(0.0, 1.0);
                // 2D VBAP between the pair, energy normalized
                let half = span / 2.0;
                let phi = (u - 0.5) * span;
                let (g1, g2) = ((half - phi).sin(), (half + phi).sin());
                let norm = g1.hypot(g2).max(1e-12);
                out[ca.0] = g1.max(0.0) / norm;
                out[cb.0] += g2.max(0.0) / norm;
            }
            PanKind::Vbap { channels, triangles, tops, ring } => {
                let mut best: Option<(f64, [usize; 3], [f64; 3])> = None;
                for (tri, inv) in triangles {
                    let g = [
                        dir[0] * inv[0][0] + dir[1] * inv[1][0] + dir[2] * inv[2][0],
                        dir[0] * inv[0][1] + dir[1] * inv[1][1] + dir[2] * inv[2][1],
                        dir[0] * inv[0][2] + dir[1] * inv[1][2] + dir[2] * inv[2][2],
                    ];
                    let min = g[0].min(g[1]).min(g[2]);
                    if best.as_ref().is_none_or(|b| min > b.0) {
                        best = Some((min, *tri, g));
                    }
                    if min >= -1e-9 {
                        break;
                    }
                }
                let Some((_, tri, g)) = best else { return };
                let mut energy = vec![0.0f64; self.channels];
                for (&p, &gain) in tri.iter().zip(&g) {
                    let e = gain.max(0.0).powi(2);
                    match channels[p] {
                        Some(c) => energy[c] += e,
                        None => {
                            // virtual top: the top speakers; bottom: the ring
                            let targets = if p == channels.len() - 2 { tops } else { ring };
                            for &c in targets {
                                energy[c] += e / targets.len() as f64;
                            }
                        }
                    }
                }
                let total: f64 = energy.iter().sum();
                let scale = if total > 0.0 { 1.0 / total } else { 0.0 };
                for (o, e) in out.iter_mut().zip(&energy) {
                    *o = (e * scale).sqrt();
                }
            }
        }
    }
}

/// State of the direct sound at a block boundary.
struct DirectState {
    gains: Vec<f64>,
    delay: f64,
}

/// Direct sound: `at(t)` gives direction (unit vector), level, delay
/// (samples), share of the middle of the head (0..1) and the middle above /
/// below the head (-1..1, SourcePath::centre_lift) of the source; panned per
/// block of 16 samples, fractional delay for the Doppler shift.
fn render_direct(
    mono: &[f32],
    sample_rate: f64,
    panner: &Panner,
    out_length: usize,
    at: &(dyn Fn(f64) -> ([f64; 3], f64, f64, f64, f64) + Sync),
    progress: Option<Progress>,
) -> Vec<Vec<f32>> {
    const BLOCK: usize = 16;
    let channels = panner.channels();
    let frac_table = frac_delay_table();
    let half = (FRAC_DELAY_TAPS / 2) as i64;
    let in_length = mono.len() as i64;
    let num_blocks = out_length.div_ceil(BLOCK);
    let per_segment = (5.0 * sample_rate) as usize / BLOCK;
    let segments: Vec<(usize, usize)> =
        (0..num_blocks).step_by(per_segment.max(1)).map(|b0| (b0, num_blocks.min(b0 + per_segment))).collect();
    let state = |b: usize| {
        let (dir, gain, delay, centre, lift) = at((b * BLOCK) as f64 / sample_rate);
        let mut gains = vec![0.0; channels];
        panner.gains(dir, &mut gains);
        if centre > 0.0 {
            let mut middle = vec![0.0; channels];
            panner.centre_gains(&mut middle);
            if lift != 0.0 {
                let mut lifted = vec![0.0; channels];
                panner.lift_gains(lift > 0.0, &mut lifted);
                for (m, l) in middle.iter_mut().zip(&lifted) {
                    *m = *m * (1.0 - lift.abs()) + l * lift.abs();
                }
            }
            for (g, m) in gains.iter_mut().zip(&middle) {
                *g = *g * (1.0 - centre) + m * centre;
            }
        }
        for g in gains.iter_mut() {
            *g *= gain;
        }
        DirectState { gains, delay }
    };
    let done = AtomicUsize::new(0);
    let total = segments.len();
    let parts: Vec<Vec<Vec<f32>>> = segments
        .par_iter()
        .map(|&(b0, b1)| {
            report(progress, done.load(Ordering::Relaxed) as f64 / total as f64);
            let n0 = b0 * BLOCK;
            let n1 = out_length.min(b1 * BLOCK);
            let mut out = vec![vec![0.0f32; n1 - n0]; channels];
            let mut s0 = state(b0);
            for b in b0..b1 {
                let s1 = state(b + 1);
                let bn0 = b * BLOCK;
                let bn1 = out_length.min(bn0 + BLOCK);
                for n in bn0..bn1 {
                    let f = (n - bn0) as f64 / BLOCK as f64;
                    let t = n as f64 - (s0.delay + (s1.delay - s0.delay) * f);
                    let i = t.floor();
                    let offset = round_half_up((t - i) * FRAC_DELAY_STEPS as f64) as usize * FRAC_DELAY_TAPS;
                    let kernel = &frac_table[offset..offset + FRAC_DELAY_TAPS];
                    let first = i as i64 - half + 1;
                    let mut x = 0.0f64;
                    for (j, &k) in kernel.iter().enumerate() {
                        let idx = first + j as i64;
                        if idx >= 0 && idx < in_length {
                            x += k as f64 * mono[idx as usize] as f64;
                        }
                    }
                    if x == 0.0 {
                        continue;
                    }
                    for (c, o) in out.iter_mut().enumerate() {
                        let g = s0.gains[c] + (s1.gains[c] - s0.gains[c]) * f;
                        if g != 0.0 {
                            o[n - n0] = (x * g) as f32;
                        }
                    }
                }
                s0 = s1;
            }
            report(progress, (done.fetch_add(1, Ordering::Relaxed) + 1) as f64 / total as f64);
            out
        })
        .collect();
    let mut output = vec![vec![0.0f32; out_length]; channels];
    for (&(b0, _), part) in segments.iter().zip(parts) {
        let n0 = b0 * BLOCK;
        for (o, p) in output.iter_mut().zip(part) {
            o[n0..n0 + p.len()].copy_from_slice(&p);
        }
    }
    output
}

/// Energy used for the level offset: all loudspeakers, or W.
fn energy_for(layout: Layout, channels: &[Vec<f32>]) -> f64 {
    if layout.ambisonic_order().is_some() {
        return channel_energy(&channels[0]);
    }
    channels.iter().map(|c| channel_energy(c)).sum()
}

/// Late reverb channels for the output: `base` (the binaural stereo tail)
/// for channels 0 and 1, decorrelated copies for the rest (recordings), or
/// `own` (synthesized with one channel per output).
fn reverb_channels(base: &AudioBuffer, own: Option<AudioBuffer>, count: usize, sample_rate: u32) -> Vec<Vec<f32>> {
    if let Some(own) = own {
        return own.channels;
    }
    (0..count)
        .into_par_iter()
        .map(|k| {
            let src = &base.channels[k % base.num_channels().max(1)];
            if k < base.num_channels() {
                src.clone()
            } else {
                let mut out = fft_convolve_mono(src, &decorrelation_filter(k as u32, sample_rate));
                out.truncate(src.len());
                out
            }
        })
        .collect()
}

/// The spatial part of a loudspeaker / Ambisonics mix (before loudness).
pub fn render_speakers(
    buffer: &AudioBuffer,
    params: &MixParams,
    layout: Layout,
    progress: &(dyn Fn(Stage, f64) + Sync),
) -> Spatial {
    let MixParams {
        speed, mut distance, mut height, clockwise, reverb, ref hrtf, shape, angle_deg, doppler, reverb_gain_db, ref custom_path, centre, ..
    } = *params;
    progress(Stage::Preparing, 0.0);
    // A loudspeaker source is one point: always mono.
    let mono_buffer = downmix_to_mono(buffer);
    let mono = &mono_buffer.channels[0];
    let sample_rate = buffer.sample_rate;
    let sr = sample_rate as f64;
    // the room's input (duller for a device that beams, see speaker.rs)
    let room_input = crate::speaker::room_input(mono, params.speaker.as_ref(), sample_rate);
    let room_mono: &[f32] = room_input.as_deref().unwrap_or(mono);
    let source_duration = buffer.duration();
    if reverb.is_some_and(|p| p.ir_key.is_some()) {
        progress(Stage::LoadingReverb, 0.01);
    }
    let dir_mul = if clockwise { -1.0 } else { 1.0 };
    if shape == Shape::Custom {
        if let Some(c) = custom_path {
            (distance, height) = c.mean_distance_height();
        }
    }
    let centre = centre && shape == Shape::Fixed;
    if centre {
        distance = crate::path::MIN_SOURCE_DISTANCE;
    }
    if let Some(room) = reverb.as_ref().and_then(|p| p.room.as_ref()) {
        let limits = room_limits(room);
        distance = distance.min(limits.max_radius);
        height = height.min(limits.max_height).max(limits.min_height);
    }
    let path = (shape != Shape::Circle).then(|| {
        let bounds = reverb.as_ref().and_then(|p| p.room.as_ref()).map(room_bounds);
        SourcePath::new(PathSpec { shape, speed, distance, height, clockwise, angle_deg, duration: source_duration, centre }, bounds)
            .with_custom(if shape == Shape::Custom { custom_path.clone() } else { None })
    });
    let doppler = if shape.doppler() { doppler.max(0.0) } else { 0.0 };
    let ranges = path.as_ref().map(|p| p.ranges(false));
    let path_gain2 = path.as_ref().map(|p| 10f64.powf(path_gain_db(p, &mono_buffer) / 10.0));
    let elevation_rad = height.atan2(distance.max(1e-3));
    distance = distance.hypot(height);
    let motion = Motion::Moving { dir_mul, speed, duration: source_duration, wobble_amp: 0.0, wobble_period: 2.6 };
    let panner = Panner::new(layout);
    let channels = layout.channels();
    progress(Stage::Preparing, 0.05);

    let parts = Mutex::new([0.0f64, 1.0, 1.0]);
    let has_room = reverb.is_some_and(|p| p.room.is_some());
    {
        let mut p = parts.lock().unwrap();
        p[1] = if has_room { 0.0 } else { 1.0 };
        p[2] = if reverb.is_some() { 0.0 } else { 1.0 };
    }
    let part_progress = |index: usize| {
        let parts = &parts;
        move |f: f64| {
            let mut p = parts.lock().unwrap();
            p[index] = f;
            let total = 0.05 + 0.75 * (0.4 * p[0] + 0.35 * p[1] + 0.25 * p[2]);
            drop(p);
            progress(Stage::Rendering, total);
        }
    };
    let direct_progress = part_progress(0);
    let reflections_progress = part_progress(1);
    let late_progress = part_progress(2);

    let max_delay = ranges.map_or(0.0, |r| doppler * (r.r_max - r.r_min).max(0.0) / SPEED_OF_SOUND * sr);
    let direct_length = mono.len() + max_delay.ceil() as usize + FRAC_DELAY_TAPS + 4;
    let render_direct_part = |progress: Option<Progress>| match (&path, &ranges) {
        (Some(p), Some(r)) => {
            let at = |t: f64| {
                let pos = p.position(t);
                let dist = (pos[0] * pos[0] + pos[1] * pos[1] + pos[2] * pos[2]).sqrt().max(1e-9);
                let dir = [pos[0] / dist, pos[1] / dist, pos[2] / dist];
                let c = p.centre_share(t);
                let level = if c > 0.0 { p.level_distance(t, PATH_MIN_GAIN_DISTANCE) } else { dist };
                let gain = 1.0 / level.max(PATH_MIN_GAIN_DISTANCE) * p.presence(t);
                let delay = if doppler > 0.0 { doppler * (dist - r.r_min).max(0.0) / SPEED_OF_SOUND * sr } else { 0.0 };
                (dir, gain, delay, c, if c > 0.0 { p.centre_lift(t) } else { 0.0 })
            };
            render_direct(mono, sr, &panner, direct_length, &at, progress)
        }
        _ => {
            let at = |t: f64| (unit_vector(motion.source_angle(t), elevation_rad), 1.0, 0.0, 0.0, 0.0);
            render_direct(mono, sr, &panner, direct_length, &at, progress)
        }
    };

    let mut distance_offset_db;
    let mut rendered: Vec<Vec<f32>>;
    let mut room_tone = None;
    match reverb {
        None => {
            rendered = render_direct_part(Some(&direct_progress));
            match path_gain2 {
                Some(g2) => distance_offset_db = 10.0 * g2.max(1e-12).log10(),
                None => {
                    let direct_distance = distance.max(1.0);
                    distance_offset_db = -20.0 * direct_distance.log10();
                    for c in rendered.iter_mut() {
                        for v in c.iter_mut() {
                            *v = (*v as f64 / direct_distance) as f32;
                        }
                    }
                }
            }
        }
        Some(preset) => {
            let mut ir = preset.ir_key.and_then(data::ir);
            let mut room = None;
            let mut synthesized = false;
            if let Some(preset_room) = &preset.room {
                let r = match &ir {
                    Some(ir) => match_room_to_rt60(preset_room, estimate_rt60(ir)),
                    None => *preset_room,
                };
                if ir.is_none() {
                    ir = Some(crate::reverb::synthesize_late_reverb(&r, sample_rate));
                    synthesized = true;
                }
                room = Some(r);
            }
            let ir = ir.expect("reverb preset without impulse response");
            let geometry = room.as_ref().map(|r| room_geometry(r, distance, elevation_rad));
            let direct_distance = geometry.as_ref().map_or(distance.max(1.0), |g| g.source_distance);
            // Late reverb level: the binaural calibration (diffuse field,
            // relative to the HRTF's energy), carried over as a ratio
            // reverb/direct energy and shared by the output channels.
            let bus = bus_hrirs(&hrtf.profile);
            let hrir_energy = bus.responses.iter().map(|r| channel_energy(&r[0]) + channel_energy(&r[1])).sum::<f64>()
                / bus.responses.len() as f64;
            let reverb_targets: Vec<usize> = match layout.ambisonic_order() {
                Some(_) => (0..channels).collect(),
                None => (0..channels).filter(|&c| !layout.speakers()[c].lfe).collect(),
            };
            let (late_base, late_gain, own) = match (&room, &geometry) {
                (Some(r), Some(g)) => {
                    let crossover = reflection_crossover_time(r, g).min(MAX_CROSSOVER_SECONDS);
                    let late_ir = prepare_late_reverb_ir(&ir, crossover);
                    let mut gain = calibrate_late_level(r, &late_ir, crossover, &bus);
                    if let Some(floor) = crate::presets::late_level_floor(preset.key) {
                        gain = gain.max(floor);
                    }
                    let own = synthesized
                        .then(|| prepare_late_reverb_ir(&synthesize_late_reverb_channels(r, sample_rate, reverb_targets.len()), crossover));
                    (late_ir, gain as f32 as f64, own)
                }
                _ => {
                    let scale = convolver_normalization_scale(&ir);
                    (ir.clone(), preset.mix as f32 as f64 * scale, None)
                }
            };
            let ratio = late_gain * late_gain * late_base.channels.iter().map(|c| channel_energy(c)).sum::<f64>()
                / hrir_energy.max(1e-30);
            let room_scale = 10f64.powf(reverb_gain_db / 20.0);
            let speakers_n = reverb_targets.len() as f64;
            let reflections_decode: Vec<Vec<f64>> = bus_unit_vectors()
                .iter()
                .map(|v| {
                    let mut g = vec![0.0; channels];
                    panner.gains(*v, &mut g);
                    g
                })
                .collect();
            let path_reflections = match (&path, &ranges) {
                (Some(p), Some(r)) => Some(PathReflections {
                    path: p,
                    height_correction: false,
                    delay_reference: r.r_min,
                    base: 0.0,
                    doppler,
                }),
                _ => None,
            };
            // the middle of the head: reflections not phase-locked on it
            let centre_input = path.as_ref().and_then(|p| crate::room::centre_room_input(room_mono, p, sample_rate));
            let reflections_mono: &[f32] = centre_input.as_deref().unwrap_or(room_mono);
            let (direct, (reflections, late)) = rayon::join(
                || render_direct_part(Some(&direct_progress)),
                || {
                    rayon::join(
                        || match (&room, &geometry) {
                            (Some(r), Some(g)) => Some(render_early_reflections_decoded(
                                reflections_mono,
                                sample_rate,
                                r,
                                g,
                                elevation_rad,
                                motion,
                                path_reflections,
                                &reflections_decode,
                                channels,
                                Some(&reflections_progress),
                            )),
                            _ => None,
                        },
                        || {
                            report(Some(&late_progress), 0.0);
                            let irs = reverb_channels(&late_base, own, reverb_targets.len(), sample_rate);
                            let pairs: Vec<usize> = (0..irs.len()).step_by(2).collect();
                            let done = AtomicUsize::new(0);
                            let total = pairs.len().max(1);
                            let mut out: Vec<(usize, Vec<f32>)> = pairs
                                .iter()
                                .flat_map(|&k| {
                                    let b = irs.get(k + 1).unwrap_or(&irs[k]);
                                    let [l, r] = fft_convolve(room_mono, &irs[k], b, 1.0, None);
                                    report(Some(&late_progress), (done.fetch_add(1, Ordering::Relaxed) + 1) as f64 / total as f64);
                                    let mut v = vec![(k, l)];
                                    if k + 1 < irs.len() {
                                        v.push((k + 1, r));
                                    }
                                    v
                                })
                                .collect();
                            // level per channel (each tail has its own energy)
                            for (k, data) in out.iter_mut() {
                                let e = channel_energy(&irs[*k]).max(1e-30);
                                let share = match layout.ambisonic_order() {
                                    Some(_) => 1.0 / (2 * acn_order(*k) + 1) as f64,
                                    None => 1.0 / speakers_n,
                                };
                                let g = (ratio * share / e).sqrt() * room_scale;
                                for v in data.iter_mut() {
                                    *v = (*v as f64 * g) as f32;
                                }
                            }
                            out
                        },
                    )
                },
            );
            let mut reflections = reflections;
            if room_scale != 1.0 {
                if let Some(r) = reflections.as_mut() {
                    for c in r.iter_mut() {
                        for v in c.iter_mut() {
                            *v = (*v as f64 * room_scale) as f32;
                        }
                    }
                }
            }
            let dry_gain = if path_gain2.is_some() { 1.0 } else { 1.0 / direct_distance };
            let reference_gain = match path_gain2 {
                Some(g2) => 1.0 / g2.sqrt(),
                None => 1.0 / direct_distance.min(1.0),
            };
            let late_channels: Vec<Vec<f32>> = {
                let mut v = vec![Vec::new(); channels];
                for (k, data) in late {
                    v[reverb_targets[k]] = data;
                }
                v
            };
            let direct_energy = energy_for(layout, &direct);
            let room_energy =
                energy_for(layout, &late_channels) + reflections.as_ref().map_or(0.0, |r| energy_for(layout, r));
            distance_offset_db = 10.0
                * ((direct_energy * dry_gain * dry_gain + room_energy)
                    / (direct_energy * reference_gain * reference_gain + room_energy).max(1e-30))
                .log10();
            let length = direct
                .iter()
                .chain(late_channels.iter())
                .chain(reflections.iter().flatten())
                .map(|c| c.len())
                .max()
                .unwrap_or(0);
            rendered = vec![vec![0.0f32; length]; channels];
            match params.tone.room_auto() {
                None => {
                    for c in 0..channels {
                        let out = &mut rendered[c];
                        for (o, &v) in out.iter_mut().zip(&direct[c]) {
                            *o = (v as f64 * dry_gain) as f32;
                        }
                        for (o, &v) in out.iter_mut().zip(&late_channels[c]) {
                            *o = (*o as f64 + v as f64) as f32;
                        }
                        if let Some(r) = &reflections {
                            for (o, &v) in out.iter_mut().zip(&r[c]) {
                                *o = (*o as f64 + v as f64) as f32;
                            }
                        }
                    }
                }
                Some(auto) => {
                    // sound optimization of the room (see mix.rs)
                    let mut wet = vec![vec![0.0f32; length]; channels];
                    for (c, out) in wet.iter_mut().enumerate() {
                        for (o, &v) in out.iter_mut().zip(&late_channels[c]) {
                            *o = v;
                        }
                        if let Some(r) = &reflections {
                            for (o, &v) in out.iter_mut().zip(&r[c]) {
                                *o = (*o as f64 + v as f64) as f32;
                            }
                        }
                    }
                    let dry_refs: Vec<&[f32]> = direct.iter().map(|c| c.as_slice()).collect();
                    room_tone = Some(crate::tone::process_room(&dry_refs, dry_gain, &mut wet, sample_rate, &auto, estimate_rt60(&ir)));
                    for c in 0..channels {
                        let out = &mut rendered[c];
                        for (o, &v) in out.iter_mut().zip(&direct[c]) {
                            *o = (v as f64 * dry_gain) as f32;
                        }
                        for (o, &v) in out.iter_mut().zip(&wet[c]) {
                            *o = (*o as f64 + v as f64) as f32;
                        }
                    }
                }
            }
        }
    }
    if !distance_offset_db.is_finite() {
        distance_offset_db = 0.0;
    }
    Spatial { rendered: AudioBuffer { sample_rate, channels: rendered }, distance_offset_db, room_tone }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn random_dirs() -> Vec<[f64; 3]> {
        let mut v = Vec::new();
        for i in 0..72 {
            for j in -8..=8 {
                v.push(speaker_vector(i as f64 * 5.0, j as f64 * 11.0));
            }
        }
        v
    }

    /// SN3D: the components of every order have a total square of 1.
    #[test]
    fn sn3d_is_normalized() {
        let mut y = [0.0; 16];
        for d in random_dirs() {
            sn3d(d, 3, &mut y);
            for n in 0..=3 {
                let sum: f64 = (n * n..(n + 1) * (n + 1)).map(|k| y[k] * y[k]).sum();
                assert!((sum - 1.0).abs() < 1e-9, "order {n}: {sum}");
            }
        }
        // left = +Y, front = +X, up = +Z
        sn3d(speaker_vector(-90.0, 0.0), 1, &mut y);
        assert!((y[1] - 1.0).abs() < 1e-9 && y[3].abs() < 1e-9);
        sn3d(speaker_vector(0.0, 0.0), 1, &mut y);
        assert!((y[3] - 1.0).abs() < 1e-9);
        sn3d(speaker_vector(0.0, 90.0), 1, &mut y);
        assert!((y[2] - 1.0).abs() < 1e-9);
    }

    /// Every direction finds loudspeakers, total energy 1, and a direction
    /// on a loudspeaker plays only there.
    #[test]
    fn vbap_covers_every_direction() {
        for layout in [Layout::Surround51, Layout::Surround71, Layout::Surround714] {
            let panner = Panner::new(layout);
            let mut g = vec![0.0; layout.channels()];
            for d in random_dirs() {
                panner.gains(d, &mut g);
                let e: f64 = g.iter().map(|x| x * x).sum();
                assert!((e - 1.0).abs() < 1e-6, "{layout:?} {d:?}: energy {e}");
                assert!(g.iter().all(|&x| x >= 0.0));
            }
            for (c, s) in layout.speakers().iter().enumerate() {
                if s.lfe {
                    continue;
                }
                panner.gains(speaker_vector(s.angle, s.elevation), &mut g);
                assert!(g[c] > 0.999, "{layout:?} speaker {c}: {g:?}");
            }
        }
    }
}
