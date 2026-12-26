//! The whole mix.

use crate::binaural::{render_binaural, CentreLift, Motion, PathDirect, PathSets};
use crate::path::{CustomPath, PathSpec, Shape, SourcePath};
use crate::room::{room_bounds, PathReflections};
use crate::hrtf::{get_hrir_set, hrtf_elevation};
use crate::loudness::{
    apply_gain, limit_peaks, measure_integrated_loudness, measure_integrated_loudness_weighted, normalize_loudness_weighted,
    normalize_peak,
};
use crate::speakers::Layout;
use crate::presets::Preset;
use crate::reverb::{calibrate_late_level, convolve_long_ir, estimate_rt60, match_room_to_rt60, prepare_late_reverb_ir, synthesize_late_reverb};
use crate::room::{bus_hrirs, reflection_crossover_time, render_early_reflections, room_geometry, room_limits};
use crate::profile::HrtfChoice;
use crate::{data, AudioBuffer};
use std::f64::consts::PI;
use std::sync::{Arc, Mutex};

/// Latest hand-over from the modelled reflections to the late reverb.
pub const MAX_CROSSOVER_SECONDS: f64 = 0.2;

/// Stage of the mix, for the progress display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Preparing,
    LoadingReverb,
    Rendering,
    Normalizing,
    Encoding,
}

impl Stage {
    pub fn key(self) -> &'static str {
        match self {
            Stage::Preparing => "progress-preparing",
            Stage::LoadingReverb => "progress-loading-reverb",
            Stage::Rendering => "progress-rendering",
            Stage::Normalizing => "progress-normalizing",
            Stage::Encoding => "progress-encoding",
        }
    }
}

#[derive(Clone)]
pub struct MixParams {
    /// Seconds per revolution.
    pub speed: f64,
    /// Horizontal radius of the circle (m).
    pub distance: f64,
    /// Height of the circle above (+) or below (-) the ears (m).
    pub height: f64,
    pub clockwise: bool,
    /// Room / reverb preset (a built-in one or `CustomRoom::preset()`).
    pub reverb: Option<Preset>,
    pub mono_downmix: bool,
    /// HRTF profile and its options.
    pub hrtf: HrtfChoice,
    /// Movement shape (Circle = the original rotation).
    pub shape: Shape,
    /// Direction for Fixed / ApproachRecede: 0 = front, 90 = right.
    pub angle_deg: f64,
    /// Correction for the listener's headphones (None = off; binaural only).
    pub headphone: Option<crate::headphone::Correction>,
    /// Share of the physical Doppler shift for the shapes that have one
    /// (Shape::doppler); 0 = off, DOPPLER_AMOUNT = default, 1 = physical.
    pub doppler: f64,
    /// Level of reflections and reverb relative to the calibrated one (dB).
    pub reverb_gain_db: f64,
    /// Waypoints for Shape::Custom.
    pub custom_path: Option<Arc<CustomPath>>,
    /// Shape::Fixed in the middle of the head (like mono; angle, distance
    /// and height don't apply).
    pub centre: bool,
    /// Equalizer and automatic sound optimization (tone.rs; off by default).
    pub tone: crate::tone::ToneSettings,
    /// The source played through a device (speaker.rs; None = off).
    pub speaker: Option<crate::speaker::Speaker>,
}

impl MixParams {
    /// The defaults of the program (circle, 10 s per revolution, 1 m).
    pub fn new(hrtf: HrtfChoice) -> MixParams {
        MixParams {
            speed: 10.0,
            distance: 1.0,
            height: 0.0,
            clockwise: true,
            reverb: None,
            mono_downmix: false,
            hrtf,
            shape: Shape::Circle,
            angle_deg: 0.0,
            headphone: None,
            doppler: crate::path::DOPPLER_AMOUNT,
            reverb_gain_db: 0.0,
            custom_path: None,
            centre: false,
            tone: crate::tone::ToneSettings::default(),
            speaker: None,
        }
    }
}

/// A moving source gets louder up to this distance (closer: same level).
pub const PATH_MIN_GAIN_DISTANCE: f64 = 0.5;

/// Level of a source on a path relative to 1 m, weighted by the source's
/// own energy over time (dB).
pub(crate) fn path_gain_db(path: &SourcePath, source: &AudioBuffer) -> f64 {
    let window = (0.02 * source.sample_rate as f64) as usize;
    let (mut weighted, mut total, mut plain) = (0.0f64, 0.0f64, 0.0f64);
    let mut count = 0usize;
    for (k, start) in (0..source.len()).step_by(window.max(1)).enumerate() {
        let end = (start + window).min(source.len());
        let mut e = 0.0f64;
        for ch in &source.channels {
            for &v in &ch[start..end] {
                e += v as f64 * v as f64;
            }
        }
        let t = (k as f64 + 0.5) * window as f64 / source.sample_rate as f64;
        let r = path.level_distance(t, PATH_MIN_GAIN_DISTANCE);
        let g2 = 1.0 / r.max(PATH_MIN_GAIN_DISTANCE).powi(2);
        weighted += e * g2;
        total += e;
        plain += g2;
        count += 1;
    }
    let mean = if total > 0.0 { weighted / total } else { plain / count.max(1) as f64 };
    10.0 * mean.max(1e-12).log10()
}

pub fn downmix_to_mono(buffer: &AudioBuffer) -> AudioBuffer {
    if buffer.num_channels() <= 1 {
        return buffer.clone();
    }
    let n = buffer.num_channels() as f64;
    let mono = (0..buffer.len())
        .map(|i| {
            let mut sum = 0.0f64;
            for ch in &buffer.channels {
                sum += ch[i] as f64;
            }
            (sum / n) as f32
        })
        .collect();
    AudioBuffer { sample_rate: buffer.sample_rate, channels: vec![mono] }
}

fn energy_of(channels: &[&[f32]]) -> f64 {
    let mut e = 0.0;
    for data in channels {
        for &v in data.iter() {
            e += v as f64 * v as f64;
        }
    }
    e
}

/// What a mix is made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Output {
    /// Headphones (HRTF, stereo).
    Binaural,
    /// Loudspeakers or Ambisonics (see speakers.rs).
    Speakers(Layout),
}

impl Output {
    pub fn channels(self) -> usize {
        match self {
            Output::Binaural => 2,
            Output::Speakers(l) => l.channels(),
        }
    }
    fn loudness_weights(self) -> Option<Vec<f64>> {
        match self {
            Output::Binaural => None,
            Output::Speakers(l) => Some(l.loudness_weights()),
        }
    }
}

/// The spatial part of a mix, before its loudness is set: the rendered
/// channels and how much quieter than the source it should end up (dB,
/// distance and room).
pub struct Spatial {
    pub rendered: AudioBuffer,
    pub distance_offset_db: f64,
    /// What the sound optimization did to the room (None: not on).
    pub room_tone: Option<crate::tone::RoomReport>,
}

/// Renders the 3D mix for headphones. `progress(stage, fraction)` with
/// fraction 0..1 of the whole mix.
pub fn render_offline_mix(buffer: &AudioBuffer, params: &MixParams, progress: &(dyn Fn(Stage, f64) + Sync)) -> AudioBuffer {
    render_mix(buffer, params, Output::Binaural, progress)
}

/// One source for the chosen output.
pub fn render_mix(buffer: &AudioBuffer, params: &MixParams, output: Output, progress: &(dyn Fn(Stage, f64) + Sync)) -> AudioBuffer {
    render_mix_report(buffer, params, output, progress).0
}

/// The same, with what the sound stage did (None: equalizer and
/// optimization off).
pub fn render_mix_report(
    buffer: &AudioBuffer,
    params: &MixParams,
    output: Output,
    progress: &(dyn Fn(Stage, f64) + Sync),
) -> (AudioBuffer, Option<crate::tone::ToneReport>) {
    let spatial = render_spatial(buffer, params, output, progress);
    // Loudness: at 1 m as loud as the original, farther away quieter by
    // the distance.
    progress(Stage::Normalizing, 0.8);
    let mut rendered = spatial.rendered;
    let report = tone_stage(&mut rendered, buffer, params, spatial.room_tone, output, progress);
    // Headphone correction before the loudness stage (keeps the level).
    if let (Output::Binaural, Some(h)) = (output, &params.headphone) {
        h.apply(&mut rendered);
    }
    let source_loudness = measure_integrated_loudness(buffer);
    let target_lufs = (if source_loudness > -60.0 { source_loudness } else { -16.0 }) + spatial.distance_offset_db;
    (finish(rendered, target_lufs, output.loudness_weights().as_deref(), progress), report)
}

/// Equalizer and sound optimization of the whole mix (before the loudness
/// stage); nothing at all when both are off.
fn tone_stage(
    rendered: &mut AudioBuffer,
    original: &AudioBuffer,
    params: &MixParams,
    room: Option<crate::tone::RoomReport>,
    output: Output,
    progress: &(dyn Fn(Stage, f64) + Sync),
) -> Option<crate::tone::ToneReport> {
    if !params.tone.is_active() {
        return None;
    }
    let weights = output.loudness_weights();
    let report = |f: f64| progress(Stage::Normalizing, 0.8 + 0.02 * f);
    Some(crate::tone::process_mix(rendered, original, &params.tone, room, weights.as_deref(), &report))
}

/// The spatial part of one source (no loudness stage yet).
pub fn render_spatial(buffer: &AudioBuffer, params: &MixParams, output: Output, progress: &(dyn Fn(Stage, f64) + Sync)) -> Spatial {
    // the source as the chosen device plays it (the loudness stays the
    // original's)
    let emulated = params.speaker.as_ref().map(|s| {
        progress(Stage::Preparing, 0.0);
        crate::speaker::process(buffer, s)
    });
    let buffer = emulated.as_ref().unwrap_or(buffer);
    match output {
        Output::Binaural => render_binaural_spatial(buffer, params, progress),
        Output::Speakers(layout) => crate::speakers::render_speakers(buffer, params, layout, progress),
    }
}

fn render_binaural_spatial(buffer: &AudioBuffer, params: &MixParams, progress: &(dyn Fn(Stage, f64) + Sync)) -> Spatial {
    let MixParams {
        speed,
        mut distance,
        mut height,
        clockwise,
        reverb,
        mono_downmix,
        ref hrtf,
        shape,
        angle_deg,
        headphone: _,
        doppler,
        reverb_gain_db,
        ref custom_path,
        centre,
        ref tone,
        ref speaker,
    } = *params;
    progress(Stage::Preparing, 0.0);
    let source = if mono_downmix { downmix_to_mono(buffer) } else { buffer.clone() };
    let sample_rate = source.sample_rate;
    let source_duration = source.duration();
    if reverb.is_some_and(|p| p.ir_key.is_some()) {
        progress(Stage::LoadingReverb, 0.01);
    }
    let height_correction = hrtf.settings.height_correction;
    let dir_mul = if clockwise { -1.0 } else { 1.0 };
    if shape == Shape::Custom {
        if let Some(c) = custom_path {
            (distance, height) = c.mean_distance_height();
        }
    }
    let centre = centre && shape == Shape::Fixed;
    if centre {
        // (the room sees a source right at the head, or straight above / below it)
        distance = crate::path::MIN_SOURCE_DISTANCE;
    }
    if let Some(room) = reverb.as_ref().and_then(|p| p.room.as_ref()) {
        let limits = room_limits(room);
        distance = distance.min(limits.max_radius);
        height = height.min(limits.max_height).max(limits.min_height);
    }
    // Other shapes than the circle: own direct-sound renderer, blended
    // elevations, distance changes (level and propagation delay). Sizes
    // limited like the circle's; the walls also bound the fly-by.
    let path = (shape != Shape::Circle).then(|| {
        let bounds = reverb.as_ref().and_then(|p| p.room.as_ref()).map(room_bounds);
        SourcePath::new(PathSpec { shape, speed, distance, height, clockwise, angle_deg, duration: source_duration, centre }, bounds)
            .with_custom(if shape == Shape::Custom { custom_path.clone() } else { None })
    });
    let doppler = if shape.doppler() { doppler.max(0.0) } else { 0.0 };
    let path_setup = path.as_ref().map(|p| {
        let ranges = p.ranges(height_correction);
        let sets = PathSets::new(&hrtf.profile, sample_rate, ranges.el_min, ranges.el_max, hrtf.settings.front_back);
        (sets, ranges, path_gain_db(p, &source))
    });
    let lift_filters = path.as_ref().filter(|p| p.has_centre()).map(|_| {
        CentreLift::new(&hrtf.profile, sample_rate, hrtf.settings.front_back, height_correction)
    });
    let elevation_rad = height.atan2(distance.max(1e-3));
    let direct_elevation_rad = hrtf_elevation(elevation_rad, hrtf.settings.height_correction);
    distance = distance.hypot(height);

    // Tiny head movements above/below the head.
    let wobble_share = (direct_elevation_rad.abs() / (PI / 4.0)).min(1.0);
    let use_wobble = wobble_share > 0.05;
    let wobble_amplitude = (6.0 * PI) / 180.0 * wobble_share;
    let motion = Motion::Moving {
        dir_mul,
        speed,
        duration: source_duration,
        wobble_amp: if use_wobble { wobble_amplitude } else { 0.0 },
        wobble_period: 2.6,
    };

    let hrir_set = if path.is_none() {
        Some(get_hrir_set(&hrtf.profile, sample_rate, direct_elevation_rad, hrtf.settings.front_back))
    } else {
        None
    };
    let latency = match &path_setup {
        Some((sets, ..)) => sets.latency,
        None => hrir_set.as_ref().map_or(0, |s| s.latency),
    };
    let render_direct = |progress: Option<crate::Progress>| match (&path, &path_setup) {
        (Some(p), Some((sets, ranges, _))) => PathDirect {
            path: p,
            sets,
            height_correction,
            gain_reference: 1.0,
            gain_min_distance: PATH_MIN_GAIN_DISTANCE,
            delay_reference: ranges.r_min,
            doppler,
            lift_filters: lift_filters.as_ref(),
        }
        .render(&source, progress),
        _ => render_binaural(&source, hrir_set.as_ref().unwrap(), motion, progress),
    };
    let path_reflections = match (&path, &path_setup) {
        (Some(p), Some((sets, ranges, _))) => {
            Some(PathReflections {
                path: p,
                height_correction,
                delay_reference: ranges.r_min,
                base: sets.base,
                doppler,
            })
        }
        _ => None,
    };
    // Level of the moving source relative to 1 m (paths only).
    let path_gain2 = path_setup.as_ref().map(|(_, _, db)| 10f64.powf(db / 10.0));
    progress(Stage::Preparing, 0.05);
    let has_room = reverb.is_some_and(|p| p.room.is_some());
    if has_room {
        get_hrir_set(&hrtf.profile, sample_rate, 0.0, hrtf.settings.front_back);
    }

    // Direct sound, reflections and late reverb run at the same time.
    let parts = Mutex::new([0.0f64, if has_room { 0.0 } else { 1.0 }, if reverb.is_some() { 0.0 } else { 1.0 }]);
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

    let distance_offset_db: f64;
    let mut rendered: AudioBuffer;
    let mut room_tone = None;
    match reverb {
        None => {
            rendered = render_direct(Some(&direct_progress));
            if let Some((_, _, db)) = &path_setup {
                distance_offset_db = *db;
            } else {
                let direct_distance = distance.max(1.0);
                distance_offset_db = -20.0 * direct_distance.log10();
                apply_gain(&mut rendered, 1.0 / direct_distance);
            }
        }
        Some(preset) => {
            let mono_buffer = downmix_to_mono(&source);
            // a device that beams its treble forward: the room hears it duller
            let room_input = crate::speaker::room_input(&mono_buffer.channels[0], speaker.as_ref(), sample_rate);
            let mono: &[f32] = room_input.as_deref().unwrap_or(&mono_buffer.channels[0]);
            // the middle of the head: reflections not phase-locked on it
            let centre_input = path.as_ref().and_then(|p| crate::room::centre_room_input(mono, p, sample_rate));
            let reflections_mono: &[f32] = centre_input.as_deref().unwrap_or(mono);
            let mut ir = preset.ir_key.and_then(data::ir);
            let mut room = None;
            if let Some(preset_room) = &preset.room {
                let r = match &ir {
                    Some(ir) => match_room_to_rt60(preset_room, estimate_rt60(ir)),
                    None => *preset_room,
                };
                if ir.is_none() {
                    ir = Some(synthesize_late_reverb(&r, sample_rate));
                }
                room = Some(r);
            }
            let ir = ir.expect("reverb preset without impulse response");
            let geometry = room.as_ref().map(|r| room_geometry(r, distance, elevation_rad));
            let direct_distance = geometry.as_ref().map_or(distance.max(1.0), |g| g.source_distance);
            let mut late_ir = ir.clone();
            let mut late_gain = preset.mix;
            let mut crossover = 0.0;
            if let (Some(r), Some(g)) = (&room, &geometry) {
                // At most 0.2 s: in the stadium (190 x 230 m, open roof) the
                // first 4th-order reflection only arrives after ~1.2 s, so
                // the recording's whole first second - its characteristic
                // big delay - was faded out and the rest calibrated ~26 dB
                // down: the stadium had practically no reverb (user report).
                // All other rooms hand over before 0.2 s anyway.
                crossover = reflection_crossover_time(r, g).min(MAX_CROSSOVER_SECONDS);
                late_ir = prepare_late_reverb_ir(&ir, crossover);
                late_gain = calibrate_late_level(r, &late_ir, crossover, &bus_hrirs(&hrtf.profile));
                if let Some(floor) = crate::presets::late_level_floor(preset.key) {
                    late_gain = late_gain.max(floor);
                }
                if std::env::var_os("MIXER3D_PROFILE").is_some() {
                    eprintln!("crossover {:.3} s, late gain {:.5}, sabine rt {:.2} s", crossover, late_gain, crate::reverb::sabine_rt60(r));
                }
            }
            let _ = crossover;
            let profile = std::env::var_os("MIXER3D_PROFILE").is_some();
            let timed = |name: &str, start: std::time::Instant| {
                if profile {
                    eprintln!("{name}: {} ms", start.elapsed().as_millis());
                }
            };
            let (binaural, (mut reflections, late)) = rayon::join(
                || {
                    let t = std::time::Instant::now();
                    let r = render_direct(Some(&direct_progress));
                    timed("direct", t);
                    r
                },
                || {
                    rayon::join(
                        || {
                            let t = std::time::Instant::now();
                            let r = match (&room, &geometry) {
                                (Some(r), Some(g)) => Some(render_early_reflections(
                                    reflections_mono, sample_rate, r, g, elevation_rad, motion, hrtf, path_reflections, Some(&reflections_progress),
                                )),
                                _ => None,
                            };
                            timed("reflections", t);
                            r
                        },
                        || {
                            let t = std::time::Instant::now();
                            let r = convolve_long_ir(mono, &late_ir, room.is_none(), Some(&late_progress));
                            timed("late", t);
                            r
                        },
                    )
                },
            );

            let tail_seconds = ir.duration() + 0.3;
            let length = (binaural.len() + (tail_seconds * sample_rate as f64).ceil() as usize)
                .max(reflections.as_ref().map_or(0, |r| r.len()));
            rendered = AudioBuffer::new(2, length, sample_rate);
            // (paths: the direct sound already carries its distance gain)
            let dry_gain = if path_gain2.is_some() { 1.0 } else { (1.0 / direct_distance) as f32 as f64 };
            // Reverb strength setting: reflections and late reverb together
            // (the loudness offset below then accounts for it).
            let room_scale = 10f64.powf(reverb_gain_db / 20.0);
            if room_scale != 1.0 {
                if let Some(r) = reflections.as_mut() {
                    apply_gain(r, room_scale);
                }
            }
            let wet_gain = late_gain as f32 as f64 * room_scale;
            let late_offset = latency.max(0) as usize;
            let direct_energy = energy_of(&[&binaural.channels[0], &binaural.channels[1]]);
            let room_energy = wet_gain * wet_gain * energy_of(&[&late[0], &late[1]])
                + reflections.as_ref().map_or(0.0, |r| energy_of(&[&r.channels[0], &r.channels[1]]));
            let reference_gain = match path_gain2 {
                Some(g2) => 1.0 / g2.sqrt(),
                None => 1.0 / direct_distance.min(1.0),
            };
            distance_offset_db = 10.0
                * ((direct_energy * dry_gain * dry_gain + room_energy)
                    / (direct_energy * reference_gain * reference_gain + room_energy).max(1e-30))
                .log10();
            match tone.room_auto() {
                None => {
                    for ch in 0..2 {
                        let out = &mut rendered.channels[ch];
                        let dry = &binaural.channels[ch];
                        for i in 0..dry.len() {
                            out[i] = (dry[i] as f64 * dry_gain) as f32;
                        }
                        let wet = &late[ch];
                        let wet_end = wet.len().min(length.saturating_sub(late_offset));
                        for i in 0..wet_end {
                            out[i + late_offset] = (out[i + late_offset] as f64 + wet[i] as f64 * wet_gain) as f32;
                        }
                        if let Some(r) = &reflections {
                            for (o, &v) in out.iter_mut().zip(&r.channels[ch]) {
                                *o = (*o as f64 + v as f64) as f32;
                            }
                        }
                    }
                }
                Some(auto) => {
                    // Sound optimization: reflections and late reverb
                    // together, adapted to the room, then the direct sound.
                    let mut wet_parts = vec![vec![0.0f32; length]; 2];
                    for (ch, out) in wet_parts.iter_mut().enumerate() {
                        let wet = &late[ch];
                        let wet_end = wet.len().min(length.saturating_sub(late_offset));
                        for i in 0..wet_end {
                            out[i + late_offset] = (wet[i] as f64 * wet_gain) as f32;
                        }
                        if let Some(r) = &reflections {
                            for (o, &v) in out.iter_mut().zip(&r.channels[ch]) {
                                *o = (*o as f64 + v as f64) as f32;
                            }
                        }
                    }
                    let rt60 = estimate_rt60(&ir);
                    let dry_channels = [binaural.channels[0].as_slice(), binaural.channels[1].as_slice()];
                    room_tone =
                        Some(crate::tone::process_room(&dry_channels, dry_gain, &mut wet_parts, sample_rate, &auto, rt60));
                    for (ch, wet) in wet_parts.iter().enumerate() {
                        let out = &mut rendered.channels[ch];
                        for (o, &v) in out.iter_mut().zip(&binaural.channels[ch]) {
                            *o = (v as f64 * dry_gain) as f32;
                        }
                        for (o, &v) in out.iter_mut().zip(wet) {
                            *o = (*o as f64 + v as f64) as f32;
                        }
                    }
                }
            }
        }
    }

    Spatial { rendered, distance_offset_db, room_tone }
}

/// Loudness to the target (weighted per channel for loudspeakers), at
/// most 6 dB of look-ahead limiting, true peak -1 dBTP.
fn finish(mut rendered: AudioBuffer, target_lufs: f64, weights: Option<&[f64]>, progress: &(dyn Fn(Stage, f64) + Sync)) -> AudioBuffer {
    let limiter_ceiling = 10f64.powf(-1.5 / 20.0);
    progress(Stage::Normalizing, 0.83);
    normalize_loudness_weighted(&mut rendered, target_lufs, weights);
    progress(Stage::Normalizing, 0.87);
    let max_limiting_db = 6.0;
    let mut peak = 0.0f64;
    for data in &rendered.channels {
        for &v in data {
            peak = peak.max((v as f64).abs());
        }
    }
    let excess_db = 20.0 * (peak / limiter_ceiling).log10() - max_limiting_db;
    if excess_db > 0.0 {
        apply_gain(&mut rendered, 10f64.powf(-excess_db / 20.0));
    }
    limit_peaks(&mut rendered, limiter_ceiling, None);
    progress(Stage::Normalizing, 0.91);
    if excess_db <= 0.0 {
        let after = measure_integrated_loudness_weighted(&rendered, weights);
        if target_lufs - after > 0.1 {
            apply_gain(&mut rendered, 10f64.powf((target_lufs - after).min(1.0) / 20.0));
            limit_peaks(&mut rendered, limiter_ceiling, None);
        }
    }
    progress(Stage::Normalizing, 0.97);
    normalize_peak(&mut rendered, 10f64.powf(-1.0 / 20.0));
    progress(Stage::Normalizing, 1.0);
    rendered
}

/// One source of a scene with several sources.
#[derive(Clone)]
pub struct SceneSource {
    pub buffer: Arc<AudioBuffer>,
    pub params: MixParams,
    /// Level relative to the others (dB).
    pub gain_db: f64,
    /// Where it starts in the mix (s).
    pub start: f64,
}

/// Several sources, each with its own movement, in one mix (shared room,
/// profile and headphone correction: those of the first source). The loudness
/// follows the sum of the original sources; one source alone gives the
/// same result as render_mix.
pub fn render_scene(sources: &[SceneSource], output: Output, progress: &(dyn Fn(Stage, f64) + Sync)) -> AudioBuffer {
    render_scene_report(sources, output, progress).0
}

/// The same, with what the sound stage did (equalizer and optimization of
/// the first source; its balance measured on the sum of the originals).
pub fn render_scene_report(
    sources: &[SceneSource],
    output: Output,
    progress: &(dyn Fn(Stage, f64) + Sync),
) -> (AudioBuffer, Option<crate::tone::ToneReport>) {
    if sources.len() == 1 && sources[0].gain_db == 0.0 && sources[0].start <= 0.0 {
        return render_mix_report(&sources[0].buffer, &sources[0].params, output, progress);
    }
    let n = sources.len().max(1) as f64;
    let mut spatials = Vec::with_capacity(sources.len());
    for (i, s) in sources.iter().enumerate() {
        let sub = |stage: Stage, f: f64| {
            let stage = if stage == Stage::Normalizing { Stage::Rendering } else { stage };
            progress(stage, ((i as f64 + (f / 0.8).min(1.0)) / n * 0.8).min(0.8));
        };
        spatials.push(render_spatial(&s.buffer, &s.params, output, &sub));
    }
    let sample_rate = sources.first().map_or(crate::MIX_SAMPLE_RATE, |s| s.buffer.sample_rate);
    let sr = sample_rate as f64;
    let offset_of = |s: &SceneSource| (s.start.max(0.0) * sr).round() as usize;
    let length = sources.iter().zip(&spatials).map(|(s, sp)| offset_of(s) + sp.rendered.len()).max().unwrap_or(0);
    let channels = output.channels();
    let mut mix = AudioBuffer::new(channels, length, sample_rate);
    // The originals, placed the same way: their loudness is the target.
    let dry_length = sources.iter().map(|s| offset_of(s) + s.buffer.len()).max().unwrap_or(0);
    let mut dry = AudioBuffer::new(2, dry_length, sample_rate);
    let (mut weighted, mut total) = (0.0f64, 0.0f64);
    for (s, sp) in sources.iter().zip(&spatials) {
        let gain = 10f64.powf(s.gain_db / 20.0);
        let at = offset_of(s);
        for (out, data) in mix.channels.iter_mut().zip(&sp.rendered.channels) {
            for (o, &v) in out[at..].iter_mut().zip(data) {
                *o = (*o as f64 + v as f64 * gain) as f32;
            }
        }
        let mut energy = 0.0f64;
        for ch in 0..2 {
            let data = &s.buffer.channels[ch.min(s.buffer.num_channels() - 1)];
            for (o, &v) in dry.channels[ch][at..].iter_mut().zip(data) {
                let x = v as f64 * gain;
                energy += x * x;
                *o = (*o as f64 + x) as f32;
            }
        }
        weighted += energy * 10f64.powf(sp.distance_offset_db / 10.0);
        total += energy;
    }
    let offset_db = if total > 0.0 { 10.0 * (weighted / total).max(1e-12).log10() } else { 0.0 };
    progress(Stage::Normalizing, 0.8);
    let report = match sources.first() {
        Some(first) => {
            let room = spatials.into_iter().next().and_then(|s| s.room_tone);
            tone_stage(&mut mix, &dry, &first.params, room, output, progress)
        }
        None => None,
    };
    if let (Output::Binaural, Some(h)) = (output, sources.first().and_then(|s| s.params.headphone.as_ref())) {
        h.apply(&mut mix);
    }
    let source_loudness = measure_integrated_loudness(&dry);
    let target_lufs = (if source_loudness > -60.0 { source_loudness } else { -16.0 }) + offset_db;
    (finish(mix, target_lufs, output.loudness_weights().as_deref(), progress), report)
}