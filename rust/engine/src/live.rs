//! Real-time binaural rendering for recording a path live: one source whose
//! direction, distance and height can change at any moment (keys, gamepad).
//! Same method as the direct sound of a path (binaural.rs, PathDirect):
//! smoothly varying fractional delay per ear, then the FIR blended from the
//! four nearest responses, in blocks of 32 samples. The source can also sit
//! in the middle of the head (like mono, see path.rs). Optionally the room
//! is heard too (`LiveRoom`: reflections and reverb for 12 directions around
//! the head, computed beforehand, convolved in real time) and the head
//! orientation of a tracker turns the scene (`HeadPose`).
//!
//! The control area (app, "Kontrollbereich") moves the source freely left /
//! right, front / back and up / down: `cartesian` turns such a place into
//! direction, distance and a share of the middle (the source can pass
//! through the head without a jump), and `with_limiter` keeps a source that
//! comes very close from clipping.

use crate::binaural::{add_centre, frac_delay_table, CentreLift, PathSets, CENTRE_LIFT_TAPS, FRAC_DELAY_STEPS, FRAC_DELAY_TAPS};
use crate::path::CENTRE_RADIUS;
use crate::convolver::{Filters, Partitioned};
use crate::hrtf::{hrtf_elevation, HRIR_DIRECTIONS};
use crate::mix::{render_spatial, MixParams, Output, PATH_MIN_GAIN_DISTANCE};
use crate::path::Shape;
use crate::profile::HrtfChoice;
use crate::virtualize::HeadPose;
use crate::{round_half_up, AudioBuffer};
use rayon::prelude::*;
use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const BLOCK: usize = 32;
/// Time constant of the smoothing of a new position (s): jumps of the
/// keys glide instead of clicking.
const SMOOTHING: f64 = 0.04;

/// Shared between the window (sets the target, reads the time) and the
/// audio thread (renders).
pub struct LiveControl {
    target: [AtomicU64; 3],
    /// Share of the middle of the head (0..1, f64 bits; direction and
    /// distance are kept for leaving it again; the height puts it straight
    /// above / below the head).
    centre: AtomicU64,
    /// Samples of the source rendered so far.
    pub position: AtomicUsize,
    pub playing: AtomicBool,
    pub finished: AtomicBool,
    /// Hear the room (once it is ready).
    pub room_on: AtomicBool,
    /// The room, handed over to the audio thread when ready.
    pub room: Mutex<Option<LiveRoom>>,
}

impl LiveControl {
    pub fn new(angle_deg: f64, distance: f64, height: f64) -> Arc<LiveControl> {
        Arc::new(LiveControl {
            target: [
                AtomicU64::new(angle_deg.to_bits()),
                AtomicU64::new(distance.to_bits()),
                AtomicU64::new(height.to_bits()),
            ],
            centre: AtomicU64::new(0f64.to_bits()),
            position: AtomicUsize::new(0),
            playing: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            room_on: AtomicBool::new(false),
            room: Mutex::new(None),
        })
    }

    pub fn set_centre(&self, centre: bool) {
        self.set_centre_share(if centre { 1.0 } else { 0.0 });
    }

    pub fn centre(&self) -> bool {
        self.centre_share() >= 0.5
    }

    /// Share of the middle (0 = the HRTF direction only, 1 = the same signal
    /// on both ears), see `cartesian`.
    pub fn set_centre_share(&self, share: f64) {
        self.centre.store(share.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn centre_share(&self) -> f64 {
        f64::from_bits(self.centre.load(Ordering::Relaxed))
    }

    /// Direction (deg, 0 = front, 90 = right), horizontal distance (m),
    /// height (m).
    pub fn set_target(&self, angle_deg: f64, distance: f64, height: f64) {
        self.target[0].store(angle_deg.to_bits(), Ordering::Relaxed);
        self.target[1].store(distance.to_bits(), Ordering::Relaxed);
        self.target[2].store(height.to_bits(), Ordering::Relaxed);
    }

    pub fn target(&self) -> (f64, f64, f64) {
        let get = |i: usize| f64::from_bits(self.target[i].load(Ordering::Relaxed));
        (get(0), get(1), get(2))
    }
}

/// A place given as metres to the right (x), to the front and above the
/// ears as the live renderer's (direction deg, horizontal distance, share
/// of the middle). Closer than CENTRE_RADIUS to the vertical axis through
/// the head the source turns into the middle (same curve as a path,
/// SourcePath::centre_share); exactly on the axis the direction is
/// `previous_angle` (it has none there).
pub fn cartesian(x: f64, front: f64, previous_angle: f64) -> (f64, f64, f64) {
    let r = x.hypot(front);
    let angle = if r > 1e-6 { x.atan2(front).to_degrees() } else { previous_angle };
    let share = if r >= CENTRE_RADIUS { 0.0 } else { 0.5 + 0.5 * (PI * r / CENTRE_RADIUS).cos() };
    (angle, r, share)
}

/// Peak limiter of the live output: one block of look-ahead, the gain
/// glides from block to block (never a jump), recovers over RELEASE.
struct BlockLimiter {
    ceiling: f32,
    level: f64,
    gain: f64,
    release: f64,
    /// The block before (it is the one output now).
    held: [Vec<f32>; 2],
}

impl BlockLimiter {
    /// Time the gain takes to come back (s).
    const RELEASE: f64 = 0.3;

    fn new(level: f64, sample_rate: f64) -> BlockLimiter {
        BlockLimiter {
            ceiling: 0.89, // -1 dBFS
            level,
            gain: 1.0,
            release: 1.0 - (-(BLOCK as f64) / (Self::RELEASE * sample_rate)).exp(),
            held: [vec![0.0; BLOCK], vec![0.0; BLOCK]],
        }
    }

    /// Takes the new block and gives back the one before, limited: the
    /// gain at the end of it already fits the new block, so no sample of
    /// either goes over the ceiling.
    fn process(&mut self, out: &mut [Vec<f32>; 2]) {
        let peak = |b: &[Vec<f32>; 2]| b.iter().flatten().fold(0.0f32, |m, v| m.max(v.abs())) as f64 * self.level;
        let p = peak(out).max(peak(&self.held));
        let needed = if p > self.ceiling as f64 { self.ceiling as f64 / p } else { 1.0 };
        let next = (self.gain + (1.0 - self.gain) * self.release).min(needed);
        for (held, new) in self.held.iter_mut().zip(out.iter_mut()) {
            std::mem::swap(held, new);
            for (n, v) in new.iter_mut().enumerate() {
                let g = self.gain + (next - self.gain) * (n + 1) as f64 / BLOCK as f64;
                *v = (*v as f64 * g * self.level) as f32;
            }
        }
        self.gain = next;
    }
}

#[derive(Clone, Copy)]
struct State {
    az: f64,
    el: f64,
    gain: f64,
    /// Share of the middle signal (0..1).
    centre: f64,
    /// The middle above (+) / below (-) the head (-1..1, see path.rs).
    lift: f64,
    /// Level of the middle (relative to the nearest distance).
    centre_gain: f64,
}

/// Block of the room convolution (samples). The source file is known in
/// advance, so the room needs no extra latency: each block of the room is
/// computed from the same block of the file when it is due.
pub const ROOM_BLOCK: usize = 512;
/// Directions with their own room response (every 30 degrees).
pub const ROOM_DIRECTIONS: usize = 12;
/// The room keeps its direction until the source is this much (degrees)
/// past the middle between two directions. Without it a source near such a
/// border (e.g. 45 degrees) flipped between two reflection patterns at every
/// small wobble of a head tracker - the level of a 1 kHz tone jumped by
/// 12 dB (examples/probe_head_jitter), heard as doubled music.
pub const ROOM_HYSTERESIS_DEG: f64 = 5.0;
/// The same for the room of the middle of the head (share of the middle
/// around one half).
pub const ROOM_CENTRE_HYSTERESIS: f64 = 0.15;
/// Room responses longer than this are cut (s).
const ROOM_MAX_SECONDS: f64 = 8.0;

/// The room (early reflections and reverb, no direct sound) for the live
/// recording, one response per direction around the head and one for the
/// middle of the head (index ROOM_DIRECTIONS). Until 1.9.0 the middle kept
/// the response of the last direction outside - its reflections came from
/// one side (user report "im Kopf klingt nicht wie Mono").
pub struct LiveRoom {
    filters: Vec<Arc<Filters>>,
    conv: Partitioned,
    input: Vec<f32>,
    out: Vec<Vec<f32>>,
    block_start: Option<usize>,
    /// The direction whose response is in use.
    direction: Option<usize>,
}

impl LiveRoom {
    /// The room of `params` (its room preset, profile and strengths) for a
    /// source at this distance and height; None without a room. Takes a
    /// moment (12 short renders) - call it outside the audio thread.
    pub fn new(params: &MixParams, distance: f64, height: f64) -> Option<LiveRoom> {
        params.reverb.as_ref()?;
        let responses: Vec<[Vec<f32>; 2]> = (0..=ROOM_DIRECTIONS)
            .into_par_iter()
            .map(|k| match k {
                ROOM_DIRECTIONS => room_response(params, None, distance, height.max(0.0)),
                _ => room_response(params, Some(k as f64 * 360.0 / ROOM_DIRECTIONS as f64), distance, height),
            })
            .collect();
        let filters: Vec<Arc<Filters>> =
            responses.iter().map(|[l, r]| Arc::new(Filters::new(ROOM_BLOCK, &[vec![l.clone(), r.clone()]]))).collect();
        let parts = responses.iter().map(|r| r[0].len().div_ceil(ROOM_BLOCK)).max().unwrap_or(1);
        let conv = Partitioned::new(filters[0].clone(), parts);
        Some(LiveRoom {
            filters,
            conv,
            input: vec![0.0; ROOM_BLOCK],
            out: vec![vec![0.0; ROOM_BLOCK]; 2],
            block_start: None,
            direction: None,
        })
    }
}

/// Reflections and reverb of one direction (None = the middle of the head,
/// `height` above it): the mix of an impulse with the room minus the same
/// without it (the direct sound is identical in both, with the 1/r level of
/// the live direct sound).
fn room_response(params: &MixParams, angle_deg: Option<f64>, distance: f64, height: f64) -> [Vec<f32>; 2] {
    let sr = params_rate();
    let mut impulse = AudioBuffer::new(1, sr as usize / 20, sr);
    impulse.channels[0][0] = 1.0;
    let mut p = params.clone();
    p.shape = Shape::Fixed;
    p.angle_deg = angle_deg.unwrap_or(0.0);
    p.distance = distance;
    p.height = height;
    p.centre = angle_deg.is_none();
    p.custom_path = None;
    p.headphone = None;
    p.tone = Default::default(); // (the sound stage belongs to the finished mix)
    p.speaker = None; // (the device's sound is in the live input already)
    p.mono_downmix = true;
    let quiet = |_: crate::mix::Stage, _: f64| {};
    let wet = render_spatial(&impulse, &p, Output::Binaural, &quiet).rendered;
    p.reverb = None;
    let dry = render_spatial(&impulse, &p, Output::Binaural, &quiet).rendered;
    let len = wet.len().min((ROOM_MAX_SECONDS * sr as f64) as usize);
    let mut out = [vec![0.0f32; len], vec![0.0f32; len]];
    for (ch, o) in out.iter_mut().enumerate() {
        for (i, v) in o.iter_mut().enumerate() {
            *v = wet.channels[ch][i] - dry.channels[ch].get(i).copied().unwrap_or(0.0);
        }
    }
    // the device's radiation: what reaches the room (as in the offline mix)
    if let Some(fir) = params.speaker.as_ref().and_then(|s| s.room_filter(sr)) {
        for o in out.iter_mut() {
            *o = crate::speaker::filtered(o, &fir);
        }
    }
    // the silent end
    let peak = out.iter().flatten().fold(0.0f32, |m, &v| m.max(v.abs()));
    let last = out.iter().filter_map(|o| o.iter().rposition(|v| v.abs() > peak * 1e-4)).max().unwrap_or(0);
    for o in out.iter_mut() {
        o.truncate(last + 1);
    }
    out
}

fn params_rate() -> u32 {
    crate::MIX_SAMPLE_RATE
}

pub struct LiveRenderer {
    mono: Arc<Vec<f32>>,
    sample_rate: f64,
    sets: PathSets,
    height_correction: bool,
    control: Arc<LiveControl>,
    /// Smoothed position (angle unwrapped) and share of the middle.
    current: Option<(f64, f64, f64, f64)>,
    last: Option<State>,
    /// Onset and level of the middle signal.
    centre_alignment: (f64, f64),
    /// The middle above / below the head (binaural::CentreLift): the
    /// filter of the block (reversed), the middle signal of the last
    /// taps - 1 samples and then the block, the block alone.
    lift: CentreLift,
    lift_rev: Vec<f32>,
    lift_history: Vec<f32>,
    lift_block: Vec<f32>,
    room: Option<LiveRoom>,
    head: Option<Arc<HeadPose>>,
    /// The head's yaw, smoothed like the position (a tracker sends steps,
    /// a webcam 30 per second).
    head_smooth: Option<f64>,
    limiter: Option<BlockLimiter>,
    /// Per ear: the last filter_length - 1 delayed samples, then the block.
    delayed: [Vec<f32>; 2],
    filter_acc: Vec<f64>,
    filter_rev: Vec<f32>,
    out: [Vec<f32>; 2],
    out_pos: usize,
}

impl LiveRenderer {
    /// `heights_deg`: range of geometric elevations the source can reach
    /// (deg); the HRIR sets for it are prepared here, not in the audio
    /// thread.
    pub fn new(mono: Arc<Vec<f32>>, sample_rate: u32, hrtf: &HrtfChoice, elevation_range: (f64, f64), control: Arc<LiveControl>) -> LiveRenderer {
        let hc = hrtf.settings.height_correction;
        let el = |deg: f64| hrtf_elevation(deg * PI / 180.0, hc) * 180.0 / PI;
        let (a, b) = (el(elevation_range.0), el(elevation_range.1));
        let sets = PathSets::new(&hrtf.profile, sample_rate, a.min(b), a.max(b), hrtf.settings.front_back);
        let length = sets.length;
        let centre_alignment = sets.centre_alignment();
        let lift = CentreLift::new(&hrtf.profile, sample_rate, hrtf.settings.front_back, hc);
        LiveRenderer {
            mono,
            sample_rate: sample_rate as f64,
            sets,
            height_correction: hc,
            control,
            current: None,
            last: None,
            centre_alignment,
            lift,
            lift_rev: vec![0.0; CENTRE_LIFT_TAPS],
            lift_history: vec![0.0; CENTRE_LIFT_TAPS - 1 + BLOCK],
            lift_block: vec![0.0; BLOCK],
            room: None,
            head: None,
            head_smooth: None,
            limiter: None,
            delayed: [vec![0.0; length - 1 + BLOCK], vec![0.0; length - 1 + BLOCK]],
            filter_acc: vec![0.0; length],
            filter_rev: vec![0.0; length],
            out: [vec![0.0; BLOCK], vec![0.0; BLOCK]],
            out_pos: BLOCK,
        }
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    /// The head orientation of a tracker turns the scene (the recorded
    /// positions stay those of the room).
    pub fn with_head(mut self, head: Option<Arc<HeadPose>>) -> LiveRenderer {
        self.head = head;
        self
    }

    /// Output gain `level` and a peak limiter at -1 dBFS (one block = 0.7 ms
    /// later): a source that comes close gets louder without clipping.
    pub fn with_limiter(mut self, level: f64) -> LiveRenderer {
        self.limiter = Some(BlockLimiter::new(level, self.sample_rate));
        self
    }

    fn state(&self, angle: f64, distance: f64, height: f64, centre: f64) -> State {
        let n = HRIR_DIRECTIONS as f64;
        let theta = PI - angle.to_radians();
        let pos = theta / (2.0 * PI) * n;
        let elevation = height.atan2(distance.max(1e-3));
        let el_deg = hrtf_elevation(elevation, self.height_correction) * 180.0 / PI;
        let r = distance.hypot(height);
        let u = (height.abs() / CENTRE_RADIUS).min(1.0);
        State {
            az: pos.rem_euclid(n),
            el: self.sets.el_position(el_deg),
            gain: 1.0 / r.max(PATH_MIN_GAIN_DISTANCE),
            centre,
            lift: (0.5 - 0.5 * (PI * u).cos()) * height.signum(),
            // (straight above / below the head: as far away as it is)
            centre_gain: PATH_MIN_GAIN_DISTANCE / height.abs().max(PATH_MIN_GAIN_DISTANCE),
        }
    }

    /// The head's yaw (deg, to the right) if a tracker sends data.
    fn head_yaw(&self) -> f64 {
        match &self.head {
            Some(h) if h.active.load(Ordering::Relaxed) => h.get().0,
            _ => 0.0,
        }
    }

    fn ear_delay(&self, ear: usize, s: &State) -> f64 {
        let n = HRIR_DIRECTIONS;
        let i0 = (s.az.floor() as usize) % n;
        let i1 = (i0 + 1) % n;
        let w = s.az - s.az.floor();
        let j0 = s.el.floor() as usize;
        let j1 = (j0 + 1).min(self.sets.sets.len() - 1);
        let v = s.el - j0 as f64;
        let at = |j: usize| self.sets.delay(ear, j, i0) * (1.0 - w) + self.sets.delay(ear, j, i1) * w;
        at(j0) * (1.0 - v) + at(j1) * v
    }

    /// Renders the next block into self.out.
    fn render_block(&mut self) {
        let sr = self.sample_rate;
        let (ta, td, th) = self.control.target();
        let tc = self.control.centre_share();
        let a = 1.0 - (-(BLOCK as f64) / (SMOOTHING * sr)).exp();
        let (ca, cd, ch, cc) = match self.current {
            None => (ta, td, th, tc),
            Some((ca, cd, ch, cc)) => {
                let diff = (ta - ca + 180.0).rem_euclid(360.0) - 180.0;
                (ca + diff * a, cd + (td - cd) * a, ch + (th - ch) * a, cc + (tc - cc) * a)
            }
        };
        self.current = Some((ca, cd, ch, cc));
        let head = self.head_yaw();
        let head = match self.head_smooth {
            None => head,
            Some(h) => h + ((head - h + 180.0).rem_euclid(360.0) - 180.0) * a,
        };
        self.head_smooth = Some(head);
        let heard_angle = ca - head;
        let s1 = self.state(heard_angle, cd, ch, cc);
        let s0 = self.last.unwrap_or(s1);
        self.last = Some(s1);

        let start = self.control.position.load(Ordering::Relaxed);
        let length = self.sets.length;
        let frac_table = frac_delay_table();
        let half = (FRAC_DELAY_TAPS / 2) as i64;
        let x = &self.mono;
        let in_length = x.len() as i64;
        let grid_n = HRIR_DIRECTIONS as f64;
        for ear in 0..2 {
            // pass 1: delay (direction) and gain, into the end of `delayed`
            let d0 = self.ear_delay(ear, &s0);
            let d1 = self.ear_delay(ear, &s1);
            let delayed = &mut self.delayed[ear];
            delayed.copy_within(BLOCK.., 0);
            for n in 0..BLOCK {
                let f = n as f64 / BLOCK as f64;
                let t = (start + n) as f64 - (d0 + (d1 - d0) * f);
                let i = t.floor();
                let kernel_offset = round_half_up((t - i) * FRAC_DELAY_STEPS as f64) as usize * FRAC_DELAY_TAPS;
                let first = i as i64 - half + 1;
                let kernel = &frac_table[kernel_offset..kernel_offset + FRAC_DELAY_TAPS];
                let mut acc = 0.0f64;
                for (j, &k) in kernel.iter().enumerate() {
                    let idx = first + j as i64;
                    if idx >= 0 && idx < in_length {
                        acc += k as f64 * x[idx as usize] as f64;
                    }
                }
                let outside = 1.0 - (s0.centre + (s1.centre - s0.centre) * f);
                delayed[length - 1 + n] = (acc * (s0.gain + (s1.gain - s0.gain) * f) * outside) as f32;
            }
            // pass 2: FIR blended from the 4 nearest responses
            let (p0, mut p1) = (s0.az, s1.az);
            if p1 - p0 > grid_n / 2.0 {
                p1 -= grid_n;
            } else if p0 - p1 > grid_n / 2.0 {
                p1 += grid_n;
            }
            let pos = ((p0 + p1) / 2.0).rem_euclid(grid_n);
            let i0 = (pos.floor() as usize) % HRIR_DIRECTIONS;
            let i1 = (i0 + 1) % HRIR_DIRECTIONS;
            let w = pos - pos.floor();
            let el = (s0.el + s1.el) / 2.0;
            let j0 = el.floor() as usize;
            let j1 = (j0 + 1).min(self.sets.sets.len() - 1);
            let v = el - j0 as f64;
            self.filter_acc.iter_mut().for_each(|a| *a = 0.0);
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
                        self.filter_acc[k + off] += h as f64 * g;
                    }
                }
            }
            for k in 0..length {
                self.filter_rev[length - 1 - k] = self.filter_acc[k] as f32;
            }
            let delayed = &self.delayed[ear];
            for n in 0..BLOCK {
                let xs = &delayed[n..n + length];
                let mut acc = 0.0f64;
                for (a, b) in self.filter_rev.iter().zip(xs) {
                    acc += *a as f64 * *b as f64;
                }
                self.out[ear][n] = acc as f32;
            }
        }
        // the middle of the head: the mono signal, as loud as at the
        // nearest distance (above / below the head: its distance, coloured
        // by the lift filter of the block's mean lift; at ear level plain)
        let (onset, level) = self.centre_alignment;
        let gain = level / PATH_MIN_GAIN_DISTANCE;
        let x: &[f32] = &self.mono;
        let middle = |n: usize| {
            let f = (n - start) as f64 / BLOCK as f64;
            (s0.centre + (s1.centre - s0.centre) * f) * (s0.centre_gain + (s1.centre_gain - s0.centre_gain) * f) * gain
        };
        let in_centre = s0.centre > 0.0 || s1.centre > 0.0;
        let lifted = s0.lift != 0.0 || s1.lift != 0.0;
        let taps = CENTRE_LIFT_TAPS;
        let history = &mut self.lift_history;
        let sounding = in_centre || history.iter().any(|v| *v != 0.0);
        if sounding {
            history.copy_within(BLOCK.., 0);
            self.lift_block.fill(0.0);
            if in_centre {
                add_centre([x, x], std::slice::from_mut(&mut self.lift_block), start, |_| onset, middle);
            }
            history[taps - 1..].copy_from_slice(&self.lift_block);
        }
        if in_centre && !lifted {
            add_centre([x, x], &mut self.out, start, |_| onset, middle);
        } else if sounding && lifted {
            for (ear, ch) in self.out.iter_mut().enumerate() {
                self.lift.reversed((s0.lift + s1.lift) / 2.0, ear, &mut self.lift_rev);
                for (n, v) in ch.iter_mut().enumerate() {
                    let acc: f64 = self.lift_rev.iter().zip(&history[n..n + taps]).map(|(a, b)| *a as f64 * *b as f64).sum();
                    *v = (*v as f64 + acc) as f32;
                }
            }
        }
        self.add_room(start, heard_angle, s1.centre);
        if let Some(limiter) = self.limiter.as_mut() {
            limiter.process(&mut self.out);
        }
        for ch in self.out.iter_mut() {
            for v in ch.iter_mut() {
                *v = v.clamp(-1.0, 1.0);
            }
        }
        self.control.position.store(start + BLOCK, Ordering::Relaxed);
        self.out_pos = 0;
    }

    /// Adds the room for the samples [start, start + BLOCK), computing the
    /// next block of the room convolution when it is due.
    fn add_room(&mut self, start: usize, heard_angle: f64, centre: f64) {
        if !self.control.room_on.load(Ordering::Relaxed) {
            if let Some(room) = self.room.as_mut() {
                room.block_start = None;
            }
            return;
        }
        if self.room.is_none() {
            if let Ok(mut slot) = self.control.room.try_lock() {
                self.room = slot.take();
            }
        }
        let Some(room) = self.room.as_mut() else { return };
        let block_start = start / ROOM_BLOCK * ROOM_BLOCK;
        if room.block_start != Some(block_start) {
            if room.block_start.is_none_or(|b| b + ROOM_BLOCK != block_start) {
                room.conv.reset();
            }
            let step = 360.0 / ROOM_DIRECTIONS as f64;
            let angle = heard_angle.rem_euclid(360.0);
            // (the middle from half on, with a hysteresis like the directions')
            let in_middle = match room.direction {
                Some(ROOM_DIRECTIONS) => centre > 0.5 - ROOM_CENTRE_HYSTERESIS,
                _ => centre > 0.5 + ROOM_CENTRE_HYSTERESIS,
            };
            let k = match room.direction {
                _ if in_middle => ROOM_DIRECTIONS,
                Some(k)
                    if k < ROOM_DIRECTIONS
                        && ((angle - k as f64 * step + 180.0).rem_euclid(360.0) - 180.0).abs() <= step / 2.0 + ROOM_HYSTERESIS_DEG =>
                {
                    k
                }
                _ => round_half_up(angle / step) as usize % ROOM_DIRECTIONS,
            };
            room.direction = Some(k);
            room.conv.set_filters(room.filters[k].clone());
            for (i, v) in room.input.iter_mut().enumerate() {
                *v = self.mono.get(block_start + i).copied().unwrap_or(0.0);
            }
            room.conv.process(&[&room.input], &mut room.out);
            room.block_start = Some(block_start);
        }
        let offset = start - block_start;
        for (out, wet) in self.out.iter_mut().zip(&room.out) {
            for (o, w) in out.iter_mut().zip(&wet[offset..offset + BLOCK]) {
                *o += w;
            }
        }
    }

    /// Fills an interleaved stereo buffer; silence while paused and after
    /// the end (then `finished` is set).
    pub fn fill(&mut self, data: &mut [f32]) {
        let playing = self.control.playing.load(Ordering::Relaxed);
        let end = self.mono.len() + self.sets.length + 4 * BLOCK;
        for frame in data.chunks_mut(2) {
            if !playing || self.control.finished.load(Ordering::Relaxed) {
                frame.fill(0.0);
                continue;
            }
            if self.out_pos >= BLOCK {
                if self.control.position.load(Ordering::Relaxed) >= end {
                    self.control.finished.store(true, Ordering::Relaxed);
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

    /// Seconds of the source played so far (what the listener hears now,
    /// up to one audio buffer early).
    pub fn seconds(control: &LiveControl, sample_rate: f64) -> f64 {
        control.position.load(Ordering::Relaxed) as f64 / sample_rate
    }
}

/// Simplifies a recorded path: drops points that lie (within the
/// tolerances) on the straight line between their neighbours in time.
/// Points: (time s, angle deg unwrapped, distance m, height m).
pub fn simplify_recording(points: &[(f64, f64, f64, f64)], angle_tol: f64, metre_tol: f64) -> Vec<(f64, f64, f64, f64)> {
    if points.len() <= 2 {
        return points.to_vec();
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut stack = vec![(0usize, points.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        if b <= a + 1 {
            continue;
        }
        let (pa, pb) = (points[a], points[b]);
        let span = (pb.0 - pa.0).max(1e-9);
        let mut worst = (0.0f64, a);
        for (i, p) in points.iter().enumerate().take(b).skip(a + 1) {
            let u = (p.0 - pa.0) / span;
            let lerp = |x: f64, y: f64| x + (y - x) * u;
            let err = ((p.1 - lerp(pa.1, pb.1)).abs() / angle_tol)
                .max((p.2 - lerp(pa.2, pb.2)).abs() / metre_tol)
                .max((p.3 - lerp(pa.3, pb.3)).abs() / metre_tol);
            if err > worst.0 {
                worst = (err, i);
            }
        }
        if worst.0 > 1.0 {
            keep[worst.1] = true;
            stack.push((a, worst.1));
            stack.push((worst.1, b));
        }
    }
    points.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

/// Clock position (1..12) of a direction: 0 deg = 12 o'clock, 90 = 3.
pub fn clock_position(angle_deg: f64) -> u32 {
    let h = (angle_deg.rem_euclid(360.0) / 30.0).round() as u32 % 12;
    if h == 0 {
        12
    } else {
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simplify_keeps_corners_only() {
        // straight line 0..90 deg in 1 s, then holds still for 1 s
        let mut pts = Vec::new();
        for i in 0..=20 {
            let t = i as f64 * 0.05;
            pts.push((t, 90.0 * t, 2.0, 0.0));
        }
        for i in 1..=20 {
            pts.push((1.0 + i as f64 * 0.05, 90.0, 2.0, 0.0));
        }
        let s = simplify_recording(&pts, 1.0, 0.05);
        assert_eq!(s.len(), 3, "{s:?}");
        assert_eq!(s[1].0, 1.0);
    }

    /// Noise from the left is louder on the left ear, from the right on the
    /// right; a jump of the target glides (no sample jumps).
    #[test]
    fn live_follows_the_target() {
        let sr = 48000u32;
        let mut seed = 1u32;
        let noise: Vec<f32> = (0..sr as usize * 2)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed as f64 / 4294967296.0 - 0.5) as f32 * 0.5
            })
            .collect();
        let control = LiveControl::new(-90.0, 1.0, 0.0);
        let mut r = LiveRenderer::new(Arc::new(noise), sr, &HrtfChoice::standard(), (0.0, 0.0), control.clone());
        control.playing.store(true, Ordering::Relaxed);
        let mut buf = vec![0.0f32; 2 * 24000];
        r.fill(&mut buf);
        let energy = |b: &[f32], ch: usize| b.chunks(2).skip(4000).map(|f| f[ch] as f64 * f[ch] as f64).sum::<f64>();
        let (l, rr) = (energy(&buf, 0), energy(&buf, 1));
        assert!(l > 2.0 * rr, "left source: L {l} R {rr}");
        control.set_target(90.0, 1.0, 0.0);
        let mut buf2 = vec![0.0f32; 2 * 24000];
        r.fill(&mut buf2);
        let (l2, r2) = (energy(&buf2, 0), energy(&buf2, 1));
        assert!(r2 > 2.0 * l2, "right source: L {l2} R {r2}");
        assert!((control.position.load(Ordering::Relaxed) as i64 - 48000).abs() <= BLOCK as i64);
    }

    /// The middle above the head: still the same on both ears, but coloured
    /// (another spectrum than in the head) and quieter at 2 m.
    #[test]
    fn live_centre_above() {
        let sr = 48000u32;
        let mut seed = 5u32;
        let noise: Vec<f32> = (0..sr as usize)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed as f64 / 4294967296.0 - 0.5) as f32 * 0.5
            })
            .collect();
        let render = |height: f64| {
            let control = LiveControl::new(0.0, 1.0, height);
            control.set_centre(true);
            let mut r = LiveRenderer::new(Arc::new(noise.clone()), sr, &HrtfChoice::standard(), (-45.0, 80.0), control.clone());
            control.playing.store(true, Ordering::Relaxed);
            let mut buf = vec![0.0f32; 2 * 24000];
            r.fill(&mut buf);
            buf
        };
        let (inside, above) = (render(0.0), render(2.0));
        for f in above.chunks(2).skip(2000) {
            assert_eq!(f[0], f[1]);
        }
        let energy = |b: &[f32]| b.chunks(2).skip(4000).map(|f| f[0] as f64 * f[0] as f64).sum::<f64>();
        let ratio_db = 10.0 * (energy(&above) / energy(&inside)).log10();
        // 2 m instead of the nearest 0.5 m: about -12 dB, plus the colouring
        assert!(ratio_db < -6.0 && ratio_db > -20.0, "{ratio_db}");
    }

    /// The middle on its way up / down: every lift stays within 0.5 dB of
    /// the magnitude blend |H|^l (fading the plain middle into the full
    /// colouring cancelled up to 10 dB around 6 kHz below the head, user
    /// report "Frequenz-Zischgeräusche"); lift 0 is no colouring, lift 1
    /// the full one.
    #[test]
    fn lifting_the_middle_does_not_cancel() {
        use crate::fft::{fft, C64};
        let hrtf = HrtfChoice::standard();
        let lift = CentreLift::new(&hrtf.profile, 48000, hrtf.settings.front_back, hrtf.settings.height_correction);
        const N: usize = 4096;
        let magnitude = |h: &[f32]| -> Vec<f64> {
            let mut buf = vec![C64::new(0.0, 0.0); N];
            for (b, &v) in buf.iter_mut().zip(h) {
                *b = C64::new(v as f64, 0.0);
            }
            fft(&mut buf, false);
            buf.iter().map(|c| c.norm()).collect()
        };
        let mut rev = vec![0.0f32; CENTRE_LIFT_TAPS];
        for (k, sign) in [(0usize, 1.0f64), (1, -1.0)] {
            for ear in 0..2 {
                let full = lift.full(k, ear);
                let full_mag = magnitude(full);
                for i in 1..20 {
                    let l = i as f64 / 20.0;
                    lift.reversed(sign * l, ear, &mut rev);
                    let forward: Vec<f32> = rev.iter().rev().copied().collect();
                    let m = magnitude(&forward);
                    for b in 200 * N / 48000..=16000 * N / 48000 {
                        let d = 20.0 * (m[b] / full_mag[b].powf(l)).log10();
                        assert!(d.abs() < 0.5, "side {k} ear {ear} lift {l}: {d:.2} dB at {} Hz", b * 48000 / N);
                    }
                }
                lift.reversed(sign, ear, &mut rev);
                assert!(rev.iter().rev().zip(full).all(|(a, b)| a == b));
            }
        }
        lift.reversed(0.0, 0, &mut rev);
        assert_eq!(rev[CENTRE_LIFT_TAPS - 1], 1.0);
        assert!(rev[..CENTRE_LIFT_TAPS - 1].iter().all(|&v| v == 0.0));
    }

    /// The middle of the head has its own room response (not the one of the
    /// last direction outside): its early reflections about as loud on both
    /// ears, unlike those of a source on the right.
    #[test]
    fn the_middle_has_its_own_room() {
        let mut params = crate::mix::MixParams::new(HrtfChoice::standard());
        params.reverb = crate::presets::find("club").copied();
        let side_db = |r: &[Vec<f32>; 2]| {
            let e = |x: &[f32]| x[..1920.min(x.len())].iter().map(|&v| v as f64 * v as f64).sum::<f64>();
            10.0 * (e(&r[0]) / e(&r[1])).log10()
        };
        let middle = side_db(&room_response(&params, None, 1.0, 0.0));
        let right = side_db(&room_response(&params, Some(90.0), 1.0, 0.0));
        assert!(middle.abs() < 1.0 && right < -1.0, "middle {middle:.2} dB, right {right:.2} dB");
    }

    /// In the middle both ears get the same signal; the room adds a tail.
    #[test]
    fn live_centre_and_room() {
        let sr = 48000u32;
        let mut seed = 3u32;
        let noise: Vec<f32> = (0..sr as usize)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed as f64 / 4294967296.0 - 0.5) as f32 * 0.5
            })
            .collect();
        let control = LiveControl::new(90.0, 1.0, 0.0);
        control.set_centre(true);
        let mut r = LiveRenderer::new(Arc::new(noise.clone()), sr, &HrtfChoice::standard(), (0.0, 0.0), control.clone());
        control.playing.store(true, Ordering::Relaxed);
        let mut buf = vec![0.0f32; 2 * 12000];
        r.fill(&mut buf);
        for f in buf.chunks(2).skip(2000) {
            assert!((f[0] - f[1]).abs() < 1e-6, "{} {}", f[0], f[1]);
        }
        // with a room: more energy than without
        let mut params = crate::mix::MixParams::new(HrtfChoice::standard());
        params.reverb = crate::presets::find("wohnzimmer").copied();
        let room = LiveRoom::new(&params, 1.0, 0.0).expect("room");
        let control = LiveControl::new(0.0, 1.0, 0.0);
        let dry_energy = {
            let mut r = LiveRenderer::new(Arc::new(noise.clone()), sr, &HrtfChoice::standard(), (0.0, 0.0), control.clone());
            control.playing.store(true, Ordering::Relaxed);
            let mut b = vec![0.0f32; 2 * 24000];
            r.fill(&mut b);
            b.iter().map(|v| *v as f64 * *v as f64).sum::<f64>()
        };
        let control = LiveControl::new(0.0, 1.0, 0.0);
        *control.room.lock().unwrap() = Some(room);
        control.room_on.store(true, Ordering::Relaxed);
        let mut r = LiveRenderer::new(Arc::new(noise), sr, &HrtfChoice::standard(), (0.0, 0.0), control.clone());
        control.playing.store(true, Ordering::Relaxed);
        let mut b = vec![0.0f32; 2 * 24000];
        r.fill(&mut b);
        let wet_energy = b.iter().map(|v| *v as f64 * *v as f64).sum::<f64>();
        assert!(wet_energy > dry_energy * 1.05, "dry {dry_energy} wet {wet_energy}");
        assert!(wet_energy < dry_energy * 10.0, "dry {dry_energy} wet {wet_energy}");
    }

    fn noise(seed: u32, len: usize, amp: f32) -> Vec<f32> {
        let mut s = seed;
        (0..len)
            .map(|_| {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                (s as f64 / 4294967296.0 - 0.5) as f32 * amp
            })
            .collect()
    }

    #[test]
    fn cartesian_places() {
        let (a, d, c) = cartesian(1.0, 0.0, 0.0);
        assert!((a - 90.0).abs() < 1e-9 && (d - 1.0).abs() < 1e-9 && c == 0.0);
        let (a, _, _) = cartesian(0.0, -2.0, 0.0);
        assert!((a.rem_euclid(360.0) - 180.0).abs() < 1e-9);
        let (a, _, _) = cartesian(-1.0, 1.0, 0.0);
        assert!((a + 45.0).abs() < 1e-9);
        // on the axis: the middle, the direction stays
        let (a, d, c) = cartesian(0.0, 0.0, 30.0);
        assert_eq!((a, d, c), (30.0, 0.0, 1.0));
        let (_, _, c) = cartesian(CENTRE_RADIUS / 2.0, 0.0, 0.0);
        assert!((c - 0.5).abs() < 1e-9);
    }

    /// Walking from the left through the head to the right: no jump in
    /// the output (largest step between samples like the noise itself),
    /// and the limiter keeps a loud source close to the head below -1 dBFS.
    #[test]
    fn walking_through_the_head_is_smooth() {
        let sr = 48000u32;
        let tone: Vec<f32> = (0..sr as usize * 3).map(|n| (0.9 * (2.0 * PI * 220.0 * n as f64 / sr as f64).sin()) as f32).collect();
        let control = LiveControl::new(-90.0, 2.0, 0.0);
        let mut r = LiveRenderer::new(Arc::new(tone), sr, &HrtfChoice::standard(), (-89.0, 89.0), control.clone()).with_limiter(1.0);
        control.playing.store(true, Ordering::Relaxed);
        let mut out = Vec::new();
        let mut angle = -90.0;
        // 2 m left to 2 m right in 2 s, in steps of 20 ms like the window
        for step in 0..=100 {
            let x = -2.0 + 4.0 * step as f64 / 100.0;
            let (a, d, c) = cartesian(x, 0.0, angle);
            angle = a;
            control.set_target(a, d, 0.0);
            control.set_centre_share(c);
            let mut buf = vec![0.0f32; 2 * 960];
            r.fill(&mut buf);
            out.extend_from_slice(&buf);
        }
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak <= 0.891, "peak {peak}");
        // a 220 Hz sine at <= 0.89 changes by at most 2*pi*220/48000*0.89 = 0.026 per sample
        for ch in 0..2 {
            let worst = out.chunks(2).collect::<Vec<_>>().windows(2).map(|w| (w[1][ch] - w[0][ch]).abs()).fold(0.0f32, f32::max);
            assert!(worst < 0.04, "channel {ch}: step {worst}");
        }
        // at the start louder on the left, at the end on the right (at
        // 220 Hz the head shadows only a little: about 2 dB here)
        let energy = |frames: &[f32], ch: usize| frames.chunks(2).map(|f| f[ch] as f64 * f[ch] as f64).sum::<f64>();
        let head = &out[..2 * 9600];
        let tail = &out[out.len() - 2 * 9600..];
        let db = |a: f64, b: f64| 10.0 * (a / b).log10();
        assert!(db(energy(head, 0), energy(head, 1)) > 1.0, "{}", db(energy(head, 0), energy(head, 1)));
        assert!(db(energy(tail, 1), energy(tail, 0)) > 1.0, "{}", db(energy(tail, 1), energy(tail, 0)));
    }

    /// Without `with_limiter` nothing changes (the live recording dialog).
    #[test]
    fn limiter_is_optional() {
        let sr = 48000u32;
        let x = noise(9, sr as usize, 0.2);
        let render = |limit: bool| {
            let control = LiveControl::new(30.0, 1.0, 0.0);
            let r = LiveRenderer::new(Arc::new(x.clone()), sr, &HrtfChoice::standard(), (0.0, 0.0), control.clone());
            let mut r = if limit { r.with_limiter(1.0) } else { r };
            control.playing.store(true, Ordering::Relaxed);
            let mut buf = vec![0.0f32; 2 * 9600];
            r.fill(&mut buf);
            buf
        };
        let (plain, limited) = (render(false), render(true));
        // quiet: the limiter only delays by one block
        let shift = 2 * BLOCK;
        for (a, b) in plain.iter().zip(&limited[shift..]).skip(2000) {
            assert!((a - b).abs() < 1e-6);
        }
    }

    #[test]
    fn clock_positions() {
        assert_eq!(clock_position(0.0), 12);
        assert_eq!(clock_position(90.0), 3);
        assert_eq!(clock_position(-90.0), 9);
        assert_eq!(clock_position(180.0), 6);
        assert_eq!(clock_position(345.0), 12);
        assert_eq!(clock_position(44.0), 1);
    }
}
