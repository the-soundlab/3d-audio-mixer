//! Room acoustics: early reflections with the image-source method.

use crate::binaural::Motion;
use crate::fft::{fft, plan32, C32, C64};
use crate::hrtf::{get_hrir_set, HrirSet, HRIR_CAPTURE_LENGTH};
use crate::path::{Bounds, SourcePath};
use crate::presets::Room;
use crate::profile::{HrtfChoice, HrtfProfile};
use crate::reverb::fft_convolve_mono;
use crate::{report, AudioBuffer, Progress};
use rayon::prelude::*;
use std::collections::HashMap;
use std::f64::consts::PI;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub const SPEED_OF_SOUND: f64 = 343.0;
pub const REFLECTION_MAX_ORDER: i64 = 3;
const REFLECTION_BLOCK: usize = 64;
pub const REFLECTION_BUS_DIRECTIONS: [[f64; 2]; 18] = [
    [0.0, 0.0], [45.0, 0.0], [90.0, 0.0], [135.0, 0.0], [180.0, 0.0], [225.0, 0.0], [270.0, 0.0], [315.0, 0.0],
    [45.0, 45.0], [135.0, 45.0], [225.0, 45.0], [315.0, 45.0],
    [45.0, -45.0], [135.0, -45.0], [225.0, -45.0], [315.0, -45.0],
    [0.0, 90.0], [0.0, -90.0],
];
pub const ROOM_MARGIN: f64 = 0.15;

/// Delays (s) of the allpasses through which the middle of the head
/// reaches the early reflections (centre_room_input), and their gain.
const CENTRE_ROOM_ALLPASS_SECONDS: [f64; 3] = [0.00185, 0.0044, 0.00827];
const CENTRE_ROOM_ALLPASS_GAIN: f64 = 0.5;

/// The input of the early reflections for a source that can be in the
/// middle of the head (None otherwise): for its share of the middle
/// (SourcePath::centre_share) the signal through three allpasses - the
/// same spectrum and energy, spread over a few milliseconds - so the
/// reflections no longer lie phase-locked on the plain middle. A source in
/// the head heard the floor reflection (3.2 m in the club) as a comb filter
/// on the "mono" signal: 4 dB notches at 161 / 268 Hz ... (user report "im
/// Kopf klingt nicht wie Mono"); the room itself stays (user: "Außenhall"
/// stays). Equal-power crossfade in between.
pub fn centre_room_input(mono: &[f32], path: &crate::path::SourcePath, sample_rate: u32) -> Option<Vec<f32>> {
    if !path.has_centre() {
        return None;
    }
    let sr = sample_rate as f64;
    let mut y: Vec<f64> = mono.iter().map(|&v| v as f64).collect();
    let g = CENTRE_ROOM_ALLPASS_GAIN;
    for d in CENTRE_ROOM_ALLPASS_SECONDS {
        let m = (d * sr).round() as usize;
        let x = y.clone();
        for n in 0..y.len() {
            let (xd, yd) = if n >= m { (x[n - m], y[n - m]) } else { (0.0, 0.0) };
            y[n] = -g * x[n] + xd + g * yd;
        }
    }
    const STEP: usize = 256;
    let shares: Vec<f64> = (0..=mono.len() / STEP + 1).map(|b| path.centre_share((b * STEP) as f64 / sr)).collect();
    Some(
        mono.iter()
            .zip(&y)
            .enumerate()
            .map(|(n, (&x, &d))| {
                let (b, f) = (n / STEP, (n % STEP) as f64 / STEP as f64);
                let a = (shares[b] + (shares[b + 1] - shares[b]) * f) * PI / 2.0;
                (x as f64 * a.cos() + d * a.sin()) as f32
            })
            .collect(),
    )
}

pub fn unit_vector(azimuth_rad: f64, elevation_rad: f64) -> [f64; 3] {
    [
        elevation_rad.cos() * azimuth_rad.sin(),
        elevation_rad.sin(),
        elevation_rad.cos() * azimuth_rad.cos(),
    ]
}

/// Minimum-phase version of an impulse response (real cepstrum).
pub fn minimum_phase(h: &[f32]) -> Vec<f32> {
    let n = 4 * HRIR_CAPTURE_LENGTH;
    let mut s = vec![C64::new(0.0, 0.0); n];
    for (i, &v) in h.iter().take(n).enumerate() {
        s[i].re = v as f64;
    }
    fft(&mut s, false);
    let mut peak = 0.0f64;
    for c in &s {
        peak = peak.max(c.re.hypot(c.im));
    }
    let floor = peak * 1e-6;
    for c in s.iter_mut() {
        *c = C64::new(c.re.hypot(c.im).max(floor).ln(), 0.0);
    }
    fft(&mut s, true);
    for c in s.iter_mut() {
        *c = C64::new(c.re / n as f64, 0.0);
    }
    for c in s.iter_mut().take(n / 2).skip(1) {
        c.re *= 2.0;
    }
    for c in s.iter_mut().skip(n / 2 + 1) {
        c.re = 0.0;
    }
    fft(&mut s, false);
    for c in s.iter_mut() {
        let magnitude = c.re.exp();
        *c = C64::new(magnitude * c.im.cos(), magnitude * c.im.sin());
    }
    fft(&mut s, true);
    (0..HRIR_CAPTURE_LENGTH).map(|i| (s[i].re / n as f64) as f32).collect()
}

/// ITD (left delay - right delay, samples) of the ear-level set over the
/// lateral angle -90..+90deg in 1deg steps.
pub fn interaural_delay_table(set: &HrirSet) -> Vec<f64> {
    let n = set.delays[0].len();
    (-90i32..=90)
        .map(|a| {
            let pos = ((180 - a) as f64 / 360.0 * n as f64) % n as f64;
            let i0 = pos.floor() as usize;
            let i1 = (i0 + 1) % n;
            let w = pos - i0 as f64;
            let diff = |i: usize| set.delays[0][i] - set.delays[1][i];
            diff(i0) * (1.0 - w) + diff(i1) * w
        })
        .collect()
}

/// Minimum-phase HRTF responses of the virtual directions ([left, right],
/// trimmed) and the alignment delay.
pub struct BusHrirs {
    pub responses: Vec<[Vec<f32>; 2]>,
    pub latency: f64,
}

pub fn bus_hrirs(profile: &HrtfProfile) -> Arc<BusHrirs> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<BusHrirs>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(b) = cache.lock().unwrap().get(&profile.id) {
        return b.clone();
    }
    let built = Arc::new({
        let original = profile.bus();
        let captured: Vec<[Vec<f32>; 2]> =
            original.iter().map(|p| [minimum_phase(&p[0]), minimum_phase(&p[1])]).collect();
        let peak_index = |h: &[f32]| {
            let mut at = 0;
            for i in 1..h.len() {
                if h[i].abs() > h[at].abs() {
                    at = i;
                }
            }
            at as f64
        };
        let median_directions: Vec<usize> = REFLECTION_BUS_DIRECTIONS
            .iter()
            .enumerate()
            .filter(|(_, d)| d[0] % 180.0 == 0.0)
            .map(|(k, _)| k)
            .collect();
        let mut alignment = 0.0;
        for &k in &median_directions {
            for ear in 0..2 {
                alignment += peak_index(&original[k][ear]) - peak_index(&captured[k][ear]);
            }
        }
        let latency = alignment / (2 * median_directions.len()) as f64;
        let responses = captured
            .into_iter()
            .map(|[left, right]| {
                let mut peak = 0.0f32;
                for i in 0..left.len() {
                    peak = peak.max(left[i].abs()).max(right[i].abs());
                }
                let threshold = 1e-5 * peak as f64;
                let mut last = 0;
                for i in 0..left.len() {
                    if left[i].abs() as f64 > threshold || right[i].abs() as f64 > threshold {
                        last = i;
                    }
                }
                [left[..=last].to_vec(), right[..=last].to_vec()]
            })
            .collect();
        BusHrirs { responses, latency }
    });
    cache.lock().unwrap().insert(profile.id.clone(), built.clone());
    built
}

pub fn room_listener(room: &Room) -> [f64; 3] {
    let [width, height, depth] = room.size;
    let fractions = room.listener.unwrap_or([0.45, 1.6f64.min(0.6 * height) / height, 0.4]);
    [fractions[0] * width, fractions[1] * height, fractions[2] * depth]
}

/// How far the circle can reach: radius (side walls) and height relative
/// to the ears (floor/ceiling), in metres.
#[derive(Clone, Copy, Debug)]
pub struct RoomLimits {
    pub max_radius: f64,
    pub max_height: f64,
    pub min_height: f64,
}

pub fn room_limits(room: &Room) -> RoomLimits {
    let [width, height, depth] = room.size;
    let l = room_listener(room);
    RoomLimits {
        max_radius: l[0].min(width - l[0]).min(l[2]).min(depth - l[2]) - ROOM_MARGIN,
        max_height: height - ROOM_MARGIN - l[1],
        min_height: -(l[1] - ROOM_MARGIN),
    }
}

/// Box around the listener a moving source has to stay in (walls, floor,
/// ceiling minus ROOM_MARGIN), listener-relative.
pub fn room_bounds(room: &Room) -> Bounds {
    let [width, height, depth] = room.size;
    let l = room_listener(room);
    Bounds {
        min: [-(l[0] - ROOM_MARGIN), -(l[1] - ROOM_MARGIN), -(l[2] - ROOM_MARGIN)],
        max: [width - l[0] - ROOM_MARGIN, height - l[1] - ROOM_MARGIN, depth - l[2] - ROOM_MARGIN],
    }
}

pub struct Geometry {
    pub listener: [f64; 3],
    pub source_distance: f64,
}

pub fn room_geometry(room: &Room, distance: f64, elevation_rad: f64) -> Geometry {
    let listener = room_listener(room);
    let limits = room_limits(room);
    let mut max_distance = limits.max_radius / elevation_rad.cos().max(0.05);
    let sin_el = elevation_rad.sin();
    if sin_el > 0.01 {
        max_distance = max_distance.min((limits.max_height + 1e-6) / sin_el);
    }
    if sin_el < -0.01 {
        max_distance = max_distance.min((-limits.min_height + 1e-6) / -sin_el);
    }
    Geometry { listener, source_distance: distance.min(max_distance).max(0.15) }
}

#[derive(Clone, Copy, Debug)]
pub struct Image {
    pub order: usize,
    pub gain: f64,
    pub sign: [f64; 3],
    pub offset: [f64; 3],
}

/// All mirror images up to the given order.
pub fn enumerate_images(room: &Room, max_order: i64, exact_order: bool) -> Vec<Image> {
    struct Axis {
        sign: f64,
        offset: f64,
        low: i32,
        high: i32,
    }
    let axis = |i: i64, size: f64| {
        let odd = i.abs() % 2 == 1;
        Axis {
            sign: if odd { -1.0 } else { 1.0 },
            offset: if odd { (i + 1) as f64 * size } else { i as f64 * size },
            low: if i > 0 { (i as f64 / 2.0).floor() as i32 } else { (-i as f64 / 2.0).ceil() as i32 },
            high: if i > 0 { (i as f64 / 2.0).ceil() as i32 } else { (-i as f64 / 2.0).floor() as i32 },
        }
    };
    let mut images = Vec::new();
    for i in -max_order..=max_order {
        for j in -max_order..=max_order {
            for k in -max_order..=max_order {
                let order = i.abs() + j.abs() + k.abs();
                if order == 0 || order > max_order {
                    continue;
                }
                if exact_order && order != max_order {
                    continue;
                }
                let ax = [axis(i, room.size[0]), axis(j, room.size[1]), axis(k, room.size[2])];
                let mut gain = 1.0;
                for (n, a) in ax.iter().enumerate() {
                    gain *= room.reflect[2 * n].powi(a.low) * room.reflect[2 * n + 1].powi(a.high);
                }
                if gain < 1e-4 {
                    continue;
                }
                images.push(Image {
                    order: order as usize,
                    gain,
                    sign: [ax[0].sign, ax[1].sign, ax[2].sign],
                    offset: [ax[0].offset, ax[1].offset, ax[2].offset],
                });
            }
        }
    }
    images
}

/// Time after the direct sound where the modelled reflections stop being
/// complete (first reflection of the next order).
pub fn reflection_crossover_time(room: &Room, geometry: &Geometry) -> f64 {
    let l = geometry.listener;
    let source = [l[0], l[1], l[2] - geometry.source_distance];
    let mut earliest = f64::INFINITY;
    for img in enumerate_images(room, REFLECTION_MAX_ORDER + 1, true) {
        let mut r2 = 0.0;
        for a in 0..3 {
            let d = img.sign[a] * source[a] + img.offset[a] - l[a];
            r2 += d * d;
        }
        earliest = earliest.min((r2.sqrt() - geometry.source_distance) / SPEED_OF_SOUND);
    }
    if earliest.is_finite() { earliest } else { 0.2 }
}

#[derive(Clone)]
struct ImageState {
    delay: [f64; 2],
    amp: f64,
    weights: [f32; 18],
}

struct ReflectionContext<'a> {
    feeds: &'a [Vec<f32>],
    pad: usize,
    out_length: usize,
    sample_rate: f64,
    images: &'a [Image],
    listener: [f64; 3],
    source_distance: f64,
    elevation_rad: f64,
    motion: Motion,
    bus_directions: [[f64; 3]; 18],
    itd_table: &'a [f64],
    base_delay: f64,
    /// Per image: path length averaged over one revolution.
    mean_r: Vec<f64>,
    /// Source on another path than the circle.
    path: Option<PathReflections<'a>>,
    /// Per image: extra path length over the direct sound, averaged over
    /// the whole movement (path mode only).
    excess: Vec<f64>,
    /// 2 = binaural (both ears), 1 = loudspeakers (no interaural delay).
    ears: usize,
}

/// Reflections of a source on any path (see path.rs).
#[derive(Clone, Copy)]
pub struct PathReflections<'a> {
    pub path: &'a SourcePath,
    pub height_correction: bool,
    /// Same as PathDirect::delay_reference.
    pub delay_reference: f64,
    /// Extra delay of the direct sound's sets (PathSets::base).
    pub base: f64,
    /// Share of the direct sound's distance delay (Doppler), as
    /// PathDirect::doppler.
    pub doppler: f64,
}

/// Grid for the reflections' extra path length. A moving source changes
/// every reflection's delay differently; as for the circle (see
/// REFLECTION_DELAY_MOTION) each reflection keeps its mean extra delay over
/// the direct sound - smoothing over 1 s still left 85 cents of "vibrato"
/// for a pendulum in the cathedral. With Doppler (fly-by, approach) all
/// reflections follow the direct sound's delay together.
const EXCESS_STEP: f64 = 0.02;

/// How much of a reflection's path-length change over the circle is kept
/// in its delay (1 = physical). Big circles move the source fast (10 m
/// radius at 10 s/rev = 6 m/s); every wall reflection then got its own
/// Doppler shift - measured on a 1 kHz sine up to 69 cents peak-to-peak in
/// the cathedral at 10 m, heard as "wobbly / vibrato". The path delays now
/// stay at their mean; direction, level and interaural delay still move.
/// Measured with 0: 1-4 cents (hall 8 m, cathedral 10 m), up to 8 cents in
/// the extreme case cave 20 m at 5 s/rev (25 m/s); 0.05 still left 21 cents
/// there.
pub const REFLECTION_DELAY_MOTION: f64 = 0.0;

impl ReflectionContext<'_> {
    fn path_length(&self, img: &Image, source: [f64; 3]) -> f64 {
        let l = self.listener;
        let mut r2 = 0.0;
        for ax in 0..3 {
            let v = img.sign[ax] * source[ax] + img.offset[ax] - l[ax];
            r2 += v * v;
        }
        r2.sqrt()
    }

    fn compute_mean_paths(&mut self) {
        let l = self.listener;
        let sd = self.source_distance;
        let steps = 72;
        self.mean_r = self
            .images
            .iter()
            .map(|img| {
                (0..steps)
                    .map(|k| {
                        let u = unit_vector(2.0 * PI * k as f64 / steps as f64, self.elevation_rad);
                        self.path_length(img, [l[0] + sd * u[0], l[1] + sd * u[1], l[2] + sd * u[2]])
                    })
                    .sum::<f64>()
                    / steps as f64
            })
            .collect();
    }

    fn compute_excess(&mut self, duration: f64) {
        let Some(pr) = self.path else { return };
        let l = self.listener;
        let steps = (duration / EXCESS_STEP).ceil() as usize + 2;
        let positions: Vec<[f64; 3]> = (0..steps).map(|k| pr.path.position(k as f64 * EXCESS_STEP)).collect();
        self.excess = self
            .images
            .iter()
            .map(|img| {
                let raw: Vec<f64> = positions
                    .iter()
                    .map(|p| {
                        let r_dir = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
                        self.path_length(img, [l[0] + p[0], l[1] + p[1], l[2] + p[2]]) - r_dir
                    })
                    .collect();
                raw.iter().sum::<f64>() / raw.len() as f64
            })
            .collect();
    }

    fn excess_at(&self, m: usize, _t: f64) -> f64 {
        self.excess[m]
    }

    fn compute_boundary_path(&self, pr: &PathReflections, t: f64, target: &mut [ImageState]) {
        let l = self.listener;
        let p = pr.path.position(t);
        let r_dir = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
        let source = [l[0] + p[0], l[1] + p[1], l[2] + p[2]];
        let yaw = pr.path.head_yaw(t, pr.height_correction);
        let presence = pr.path.presence(t);
        let direct_delay = if pr.doppler > 0.0 { pr.doppler * (r_dir - pr.delay_reference).max(0.0) } else { 0.0 };
        for (m, (img, s)) in self.images.iter().zip(target.iter_mut()).enumerate() {
            let mut v = [0.0; 3];
            for ax in 0..3 {
                v[ax] = img.sign[ax] * source[ax] + img.offset[ax] - l[ax];
            }
            let r = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            s.amp = img.gain / r * presence;
            let dir = unit_vector(v[0].atan2(v[2]) + yaw, (v[1] / r).clamp(-1.0, 1.0).asin());
            let lateral = dir[0].clamp(-1.0, 1.0).asin() * 180.0 / PI + 90.0;
            let li = (lateral.floor() as usize).min(179);
            let lw = lateral - li as f64;
            let itd = self.itd_table[li] * (1.0 - lw) + self.itd_table[li + 1] * lw;
            let path_delay =
                ((direct_delay + self.excess_at(m, t).max(0.0)) / SPEED_OF_SOUND) * self.sample_rate + self.base_delay + pr.base;
            s.delay[0] = path_delay + itd / 2.0;
            s.delay[1] = path_delay - itd / 2.0;
            self.bus_weights(&dir, s);
        }
    }

    fn bus_weights(&self, dir: &[f64; 3], s: &mut ImageState) {
        let mut norm = 0.0f64;
        for (k, bd) in self.bus_directions.iter().enumerate() {
            let dot = dir[0] * bd[0] + dir[1] * bd[1] + dir[2] * bd[2];
            let mut wgt = 0.0;
            if dot > 0.0 {
                let d2 = dot * dot;
                let d4 = d2 * d2;
                wgt = d4 * d4;
            }
            s.weights[k] = wgt as f32;
            norm += wgt * wgt;
        }
        let norm = if norm.sqrt() == 0.0 { 1.0 } else { norm.sqrt() };
        for k in 0..18 {
            let v = s.weights[k] as f64 / norm;
            s.weights[k] = if v < 1e-3 { 0.0 } else { v as f32 };
        }
    }

    fn compute_boundary(&self, b: usize, target: &mut [ImageState]) {
        let t = (b * REFLECTION_BLOCK) as f64 / self.sample_rate;
        if let Some(pr) = &self.path {
            return self.compute_boundary_path(pr, t, target);
        }
        let theta = self.motion.source_angle(t);
        let u = unit_vector(theta, self.elevation_rad);
        let l = self.listener;
        let sd = self.source_distance;
        let source = [l[0] + sd * u[0], l[1] + sd * u[1], l[2] + sd * u[2]];
        let yaw = self.motion.head_yaw(t);
        let motion_share = REFLECTION_DELAY_MOTION;
        for (m, (img, s)) in self.images.iter().zip(target.iter_mut()).enumerate() {
            let mut v = [0.0; 3];
            for ax in 0..3 {
                v[ax] = img.sign[ax] * source[ax] + img.offset[ax] - l[ax];
            }
            let r = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            s.amp = img.gain / r;
            let dir = unit_vector(v[0].atan2(v[2]) + yaw, (v[1] / r).clamp(-1.0, 1.0).asin());
            let lateral = dir[0].clamp(-1.0, 1.0).asin() * 180.0 / PI + 90.0;
            let li = (lateral.floor() as usize).min(179);
            let lw = lateral - li as f64;
            let itd = self.itd_table[li] * (1.0 - lw) + self.itd_table[li + 1] * lw;
            let r_delay = self.mean_r[m] + motion_share * (r - self.mean_r[m]);
            let path_delay = ((r_delay - sd) / SPEED_OF_SOUND) * self.sample_rate + self.base_delay;
            s.delay[0] = path_delay + itd / 2.0;
            s.delay[1] = path_delay - itd / 2.0;
            let mut norm = 0.0f64;
            for (k, bd) in self.bus_directions.iter().enumerate() {
                let dot = dir[0] * bd[0] + dir[1] * bd[1] + dir[2] * bd[2];
                let mut wgt = 0.0;
                if dot > 0.0 {
                    let d2 = dot * dot;
                    let d4 = d2 * d2;
                    wgt = d4 * d4;
                }
                s.weights[k] = wgt as f32;
                norm += wgt * wgt;
            }
            let norm = if norm.sqrt() == 0.0 { 1.0 } else { norm.sqrt() };
            for k in 0..18 {
                let v = s.weights[k] as f64 / norm;
                s.weights[k] = if v < 1e-3 { 0.0 } else { v as f32 };
            }
        }
    }

    /// Buses (per ear and virtual direction) for blocks [b0, b1).
    fn segment(&self, b0: usize, b1: usize) -> [Vec<Vec<f32>>; 2] {
        let s0 = b0 * REFLECTION_BLOCK;
        let s1 = self.out_length.min(b1 * REFLECTION_BLOCK);
        let len = s1 - s0;
        let mut buses = [vec![vec![0.0f32; len]; 18], if self.ears > 1 { vec![vec![0.0f32; len]; 18] } else { Vec::new() }];
        let fresh = ImageState { delay: [0.0; 2], amp: 0.0, weights: [0.0; 18] };
        let mut start_state = vec![fresh.clone(); self.images.len()];
        let mut end_state = vec![fresh; self.images.len()];
        self.compute_boundary(b0, &mut start_state);
        let block = REFLECTION_BLOCK as f64;
        let mut block_samples = [0.0f32; REFLECTION_BLOCK];
        for b in b0..b1 {
            self.compute_boundary(b + 1, &mut end_state);
            let n0 = b * REFLECTION_BLOCK;
            let n1 = self.out_length.min(n0 + REFLECTION_BLOCK);
            for (m, img) in self.images.iter().enumerate() {
                let (st, en) = (&start_state[m], &end_state[m]);
                if st.amp == 0.0 && en.amp == 0.0 {
                    continue;
                }
                let feed = &self.feeds[img.order];
                for ear in 0..self.ears {
                    let (d0, d1) = (st.delay[ear], en.delay[ear]);
                    // Positions are linear over the block: if both ends lie
                    // well inside the feed, no bounds checks are needed.
                    let first_pos = (n0 + self.pad) as f64 - d0;
                    let last_pos = (n1 + self.pad) as f64 - d1;
                    let safe = first_pos.min(last_pos) >= 2.0 && first_pos.max(last_pos) + 3.0 < feed.len() as f64;
                    for n in n0..n1 {
                        let f = (n - n0) as f64 / block;
                        let t_pos = (n + self.pad) as f64 - (d0 + (d1 - d0) * f);
                        let fl = t_pos.floor();
                        let fr = t_pos - fl;
                        let (xm1, x0, x1, x2) = if safe {
                            let i = fl as usize;
                            let w = &feed[i - 1..i + 3];
                            (w[0] as f64, w[1] as f64, w[2] as f64, w[3] as f64)
                        } else {
                            let i = fl as i64;
                            let at = |j: i64| if j >= 0 { feed.get(j as usize).map_or(0.0, |&v| v as f64) } else { 0.0 };
                            (at(i - 1), at(i), at(i + 1), at(i + 2))
                        };
                        let sample = x0
                            + 0.5 * fr * (x1 - xm1 + fr * (2.0 * xm1 - 5.0 * x0 + 4.0 * x1 - x2
                                + fr * (3.0 * (x0 - x1) + x2 - xm1)));
                        block_samples[n - n0] = (sample * (st.amp + (en.amp - st.amp) * f)) as f32;
                    }
                    for k in 0..18 {
                        let (w0, w1) = (st.weights[k] as f64, en.weights[k] as f64);
                        if w0 == 0.0 && w1 == 0.0 {
                            continue;
                        }
                        let bus = &mut buses[ear][k][n0 - s0..n1 - s0];
                        for (j, (b, &x)) in bus.iter_mut().zip(&block_samples[..n1 - n0]).enumerate() {
                            let f = j as f64 / block;
                            *b = (*b as f64 + x as f64 * (w0 + (w1 - w0) * f)) as f32;
                        }
                    }
                }
            }
            std::mem::swap(&mut start_state, &mut end_state);
        }
        buses
    }
}

/// Convolves every bus with its direction's response and sums them per
/// ear. Two buses share one FFT (bus a + i * bus b; both spectra are
/// separated by symmetry), and both ears come out of one inverse FFT
/// (left + i * right).
fn convolve_buses(buses: &[Vec<Vec<f32>>; 2], spectra: &[[Vec<C32>; 2]], n: usize, len: usize) -> [Vec<f32>; 2] {
    let forward = plan32(n, false);
    let inverse = plan32(n, true);
    let zero = C32::new(0.0, 0.0);
    let mut total = vec![zero; n];
    let mut z = vec![zero; n];
    let mut any = false;
    for ear in 0..2 {
        let active: Vec<usize> = (0..18).filter(|&k| buses[ear][k].iter().any(|&v| v != 0.0)).collect();
        if active.is_empty() {
            continue;
        }
        any = true;
        let mut acc = vec![zero; n];
        for pair in active.chunks(2) {
            let a = &buses[ear][pair[0]];
            let b = pair.get(1).map(|&k| &buses[ear][k]);
            for (i, c) in z.iter_mut().enumerate() {
                let re = a.get(i).copied().unwrap_or(0.0);
                let im = b.and_then(|b| b.get(i).copied()).unwrap_or(0.0);
                *c = C32::new(re, im);
            }
            forward.process(&mut z);
            let ha = &spectra[pair[0]][ear];
            let hb = pair.get(1).map(|&k| &spectra[k][ear]);
            for m in 0..n {
                let zc = z[(n - m) & (n - 1)].conj();
                let spec_a = (z[m] + zc) * 0.5;
                acc[m] += spec_a * ha[m];
                if let Some(hb) = hb {
                    let spec_b = (z[m] - zc) * C32::new(0.0, -0.5);
                    acc[m] += spec_b * hb[m];
                }
            }
        }
        for (t, a) in total.iter_mut().zip(&acc) {
            *t += if ear == 0 { *a } else { C32::new(-a.im, a.re) };
        }
    }
    let mut result = [vec![0.0f32; len], vec![0.0f32; len]];
    if !any {
        return result;
    }
    inverse.process(&mut total);
    let scale = 1.0 / n as f32;
    for i in 0..len.min(n) {
        result[0][i] = total[i].re * scale;
        result[1][i] = total[i].im * scale;
    }
    result
}

/// Renders the early reflections as a binaural stereo buffer.
pub fn render_early_reflections(
    mono: &[f32],
    sample_rate: u32,
    room: &Room,
    geometry: &Geometry,
    elevation_rad: f64,
    motion: Motion,
    hrtf: &HrtfChoice,
    path: Option<PathReflections>,
    progress: Option<Progress>,
) -> AudioBuffer {
    let sr = sample_rate as f64;
    let in_length = mono.len();
    let images = enumerate_images(room, REFLECTION_MAX_ORDER, false);
    let mut bus_directions = [[0.0; 3]; 18];
    for (k, d) in REFLECTION_BUS_DIRECTIONS.iter().enumerate() {
        bus_directions[k] = unit_vector(d[0] * PI / 180.0, d[1] * PI / 180.0);
    }
    let bus = bus_hrirs(&hrtf.profile);
    let hrir_length = bus.responses.iter().map(|r| r[0].len()).max().unwrap_or(1);
    let itd_table = interaural_delay_table(&get_hrir_set(&hrtf.profile, sample_rate, 0.0, hrtf.settings.front_back));
    let base_delay = bus.latency;
    let max_itd = itd_table.iter().fold(0.0f64, |m, v| m.max(v.abs()));

    let [w, h, d] = room.size;
    let order1 = (REFLECTION_MAX_ORDER + 1) as f64;
    let max_path = ((order1 * w).powi(2) + (order1 * h).powi(2) + (order1 * d).powi(2)).sqrt();
    let path_extra = path.map_or(0.0, |pr| {
        let ranges = pr.path.ranges(pr.height_correction);
        pr.doppler.max(1.0) * ((ranges.r_max - pr.delay_reference).max(0.0) / SPEED_OF_SOUND) * sr + pr.base
    });
    let max_delay = ((max_path / SPEED_OF_SOUND) * sr + base_delay + max_itd / 2.0 + path_extra).ceil() as usize + 4;
    let out_length = in_length + max_delay + hrir_length;

    // Feeds per reflection order (scattering + high damping), padded.
    let pad = max_delay + 2;
    let padded_length = pad + out_length + 4;
    let feeds = reflection_feeds(mono, sr, room, pad, padded_length, progress);

    let mut ctx = ReflectionContext {
        feeds: &feeds,
        pad,
        out_length,
        sample_rate: sr,
        images: &images,
        listener: geometry.listener,
        source_distance: geometry.source_distance,
        elevation_rad,
        motion,
        bus_directions,
        itd_table: &itd_table,
        base_delay,
        mean_r: Vec::new(),
        path,
        excess: Vec::new(),
        ears: 2,
    };
    if path.is_some() {
        ctx.compute_excess(out_length as f64 / sr);
    } else {
        ctx.compute_mean_paths();
    }
    let ctx = ctx;

    // Segments sized so that segment + HRTF response fill one FFT exactly
    // (finer segments also spread the work evenly over all cores).
    let fft_size = 1usize << 17;
    let num_blocks = out_length.div_ceil(REFLECTION_BLOCK);
    let blocks_per_segment = (fft_size - hrir_length) / REFLECTION_BLOCK;
    let segments: Vec<(usize, usize)> = (0..num_blocks)
        .step_by(blocks_per_segment)
        .map(|b0| (b0, num_blocks.min(b0 + blocks_per_segment)))
        .collect();
    // Spectra of the bus responses (single precision).
    let bus_spectra: Vec<[Vec<C32>; 2]> = bus
        .responses
        .iter()
        .map(|r| {
            let make = |h: &Vec<f32>| {
                let mut s = vec![C32::new(0.0, 0.0); fft_size];
                for (i, &v) in h.iter().enumerate() {
                    s[i].re = v;
                }
                plan32(fft_size, false).process(&mut s);
                s
            };
            [make(&r[0]), make(&r[1])]
        })
        .collect();
    let done = AtomicUsize::new(0);
    let total = segments.len();
    let rendered: Vec<[Vec<f32>; 2]> = segments
        .par_iter()
        .map(|&(b0, b1)| {
            // (also at the start: a cancelling callback stops here)
            report(progress, done.load(Ordering::Relaxed) as f64 / total as f64);
            let buses = ctx.segment(b0, b1);
            let s0 = b0 * REFLECTION_BLOCK;
            let s1 = out_length.min(b1 * REFLECTION_BLOCK);
            let len = s1 - s0 + hrir_length;
            let result = convolve_buses(&buses, &bus_spectra, fft_size, len);
            report(progress, (done.fetch_add(1, Ordering::Relaxed) + 1) as f64 / total as f64);
            result
        })
        .collect();
    let mut output = AudioBuffer::new(2, out_length, sample_rate);
    for (&(b0, _), seg) in segments.iter().zip(rendered) {
        let s0 = b0 * REFLECTION_BLOCK;
        let copy = seg[0].len().min(out_length - s0);
        for ch in 0..2 {
            let out = &mut output.channels[ch];
            for i in 0..copy {
                out[s0 + i] = (out[s0 + i] as f64 + seg[ch][i] as f64) as f32;
            }
        }
    }
    output
}

/// Unit vectors of the 18 virtual reflection directions (engine axes).
pub fn bus_unit_vectors() -> [[f64; 3]; 18] {
    let mut bus_directions = [[0.0; 3]; 18];
    for (k, d) in REFLECTION_BUS_DIRECTIONS.iter().enumerate() {
        bus_directions[k] = unit_vector(d[0] * PI / 180.0, d[1] * PI / 180.0);
    }
    bus_directions
}

/// Early reflections for loudspeakers / Ambisonics: the same mirror
/// images, without interaural delay; every virtual direction is played by
/// `decode[direction][channel]` instead of an HRTF. Returns one signal per
/// output channel.
#[allow(clippy::too_many_arguments)]
pub fn render_early_reflections_decoded(
    mono: &[f32],
    sample_rate: u32,
    room: &Room,
    geometry: &Geometry,
    elevation_rad: f64,
    motion: Motion,
    path: Option<PathReflections>,
    decode: &[Vec<f64>],
    channels: usize,
    progress: Option<Progress>,
) -> Vec<Vec<f32>> {
    let sr = sample_rate as f64;
    let in_length = mono.len();
    let images = enumerate_images(room, REFLECTION_MAX_ORDER, false);
    let bus_directions = bus_unit_vectors();
    let itd_table = vec![0.0f64; 181];
    let [w, h, d] = room.size;
    let order1 = (REFLECTION_MAX_ORDER + 1) as f64;
    let max_path = ((order1 * w).powi(2) + (order1 * h).powi(2) + (order1 * d).powi(2)).sqrt();
    let path_extra = path.map_or(0.0, |pr| {
        let ranges = pr.path.ranges(pr.height_correction);
        pr.doppler.max(1.0) * ((ranges.r_max - pr.delay_reference).max(0.0) / SPEED_OF_SOUND) * sr + pr.base
    });
    let max_delay = ((max_path / SPEED_OF_SOUND) * sr + path_extra).ceil() as usize + 4;
    let out_length = in_length + max_delay;
    let pad = max_delay + 2;
    let padded_length = pad + out_length + 4;
    let feeds = reflection_feeds(mono, sr, room, pad, padded_length, progress);
    let mut ctx = ReflectionContext {
        feeds: &feeds,
        pad,
        out_length,
        sample_rate: sr,
        images: &images,
        listener: geometry.listener,
        source_distance: geometry.source_distance,
        elevation_rad,
        motion,
        bus_directions,
        itd_table: &itd_table,
        base_delay: 0.0,
        mean_r: Vec::new(),
        path,
        excess: Vec::new(),
        ears: 1,
    };
    if path.is_some() {
        ctx.compute_excess(out_length as f64 / sr);
    } else {
        ctx.compute_mean_paths();
    }
    let ctx = ctx;
    let num_blocks = out_length.div_ceil(REFLECTION_BLOCK);
    let blocks_per_segment = (1usize << 16) / REFLECTION_BLOCK;
    let segments: Vec<(usize, usize)> = (0..num_blocks)
        .step_by(blocks_per_segment)
        .map(|b0| (b0, num_blocks.min(b0 + blocks_per_segment)))
        .collect();
    let done = AtomicUsize::new(0);
    let total = segments.len();
    let rendered: Vec<Vec<Vec<f32>>> = segments
        .par_iter()
        .map(|&(b0, b1)| {
            report(progress, done.load(Ordering::Relaxed) as f64 / total as f64);
            let buses = ctx.segment(b0, b1);
            let len = buses[0][0].len();
            let mut out = vec![vec![0.0f32; len]; channels];
            for (k, bus) in buses[0].iter().enumerate() {
                if bus.iter().all(|&v| v == 0.0) {
                    continue;
                }
                for (c, o) in out.iter_mut().enumerate() {
                    let g = decode[k][c];
                    if g == 0.0 {
                        continue;
                    }
                    for (y, &x) in o.iter_mut().zip(bus) {
                        *y = (*y as f64 + x as f64 * g) as f32;
                    }
                }
            }
            report(progress, (done.fetch_add(1, Ordering::Relaxed) + 1) as f64 / total as f64);
            out
        })
        .collect();
    let mut output = vec![vec![0.0f32; out_length]; channels];
    for (&(b0, _), seg) in segments.iter().zip(rendered) {
        let s0 = b0 * REFLECTION_BLOCK;
        for (o, s) in output.iter_mut().zip(seg) {
            o[s0..s0 + s.len()].copy_from_slice(&s);
        }
    }
    output
}

/// Feeds per reflection order: the source scattered by rough walls and
/// darkened once per reflection, padded by `pad` samples.
fn reflection_feeds(mono: &[f32], sr: f64, room: &Room, pad: usize, padded_length: usize, progress: Option<Progress>) -> Vec<Vec<f32>> {
    let in_length = mono.len();
    let [w, h, d] = room.size;
    let lowpass_coef = 1.0 - (-2.0 * PI * room.hf_hz / sr).exp();
    let mean_free_time = (4.0 * w * h * d) / (2.0 * (w * h + w * d + h * d)) / SPEED_OF_SOUND;
    let scatter_time = (0.3 * mean_free_time).clamp(0.0008, 0.012);
    let scatter = room.scatter;
    let mut feeds = vec![vec![0.0f32; padded_length]];
    feeds[0][pad..pad + in_length].copy_from_slice(mono);
    let order_feeds: Vec<Vec<f32>> = (1..=REFLECTION_MAX_ORDER as usize)
        .into_par_iter()
        .map(|n| {
            report(progress, 0.0); // lets a cancelling callback stop here
            let nf = n as f64;
            let diffuse_share = 1.0 - (1.0 - scatter).powi(n as i32);
            let kernel_length = ((3.0 * nf * scatter_time * sr + 0.5).floor() as usize).max(2);
            let mut k = vec![0.0f32; kernel_length];
            let mut seed: f64 = 12345.0 + nf * 7919.0;
            let mut noise_energy = 0.0f64;
            for (i, kv) in k.iter_mut().enumerate().skip(1) {
                seed = (seed * 16807.0) % 2147483647.0;
                *kv = (((seed / 2147483647.0) * 2.0 - 1.0) * (-(i as f64) / (nf * scatter_time * sr)).exp()) as f32;
                noise_energy += *kv as f64 * *kv as f64;
            }
            let diffuse_scale = (diffuse_share / noise_energy.max(1e-12)).sqrt();
            for kv in k.iter_mut().skip(1) {
                *kv = (*kv as f64 * diffuse_scale) as f32;
            }
            k[0] = (1.0 - diffuse_share).sqrt() as f32;

            let scattered: Vec<f32> = if diffuse_share > 0.0 {
                let mut full = fft_convolve_mono(mono, &k);
                full.resize(in_length + kernel_length, 0.0);
                full
            } else {
                mono.to_vec()
            };
            let mut out = vec![0.0f32; padded_length];
            let mut state = 0.0f64;
            let end = padded_length.min(pad + scattered.len() + 4096);
            for i in pad..end {
                let x = if i - pad < scattered.len() { scattered[i - pad] as f64 } else { 0.0 };
                state += lowpass_coef * (x - state);
                out[i] = state as f32;
            }
            for _ in 1..n {
                let mut s = 0.0f64;
                for v in out.iter_mut().take(end).skip(pad) {
                    s += lowpass_coef * (*v as f64 - s);
                    *v = s as f32;
                }
            }
            out
        })
        .collect();
    feeds.extend(order_feeds);
    feeds
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::{PathSpec, Shape};

    fn spec(shape: Shape, centre: bool) -> PathSpec {
        PathSpec { shape, speed: 8.0, distance: 1.0, height: 0.0, clockwise: false, angle_deg: 0.0, duration: 1.0, centre }
    }

    /// The middle of the head reaches the reflections through allpasses:
    /// same energy, the plain input no longer phase-locked in it; sources
    /// that can't be in the middle keep their input.
    #[test]
    fn centre_room_input_keeps_the_energy() {
        let mut seed = 7u32;
        let noise: Vec<f32> = (0..48000)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
            .collect();
        let outside = SourcePath::new(spec(Shape::Fixed, false), None);
        assert!(centre_room_input(&noise, &outside, 48000).is_none());
        let middle = SourcePath::new(spec(Shape::Fixed, true), None);
        let d = centre_room_input(&noise, &middle, 48000).unwrap();
        let energy = |x: &[f32]| x[4800..].iter().map(|&v| v as f64 * v as f64).sum::<f64>();
        let ratio_db = 10.0 * (energy(&d) / energy(&noise)).log10();
        assert!(ratio_db.abs() < 0.2, "{ratio_db:.2} dB");
        let corr = d[4800..].iter().zip(&noise[4800..]).map(|(a, b)| *a as f64 * *b as f64).sum::<f64>() / energy(&noise);
        assert!(corr.abs() < 0.15, "correlation {corr:.3}");
    }
}
