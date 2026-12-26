//! Loudspeaker emulation (user wish: the source in the room should not
//! sound neutral but like a certain loudspeaker, e.g. a JBL Flip): the
//! source is played "through a device" before it is placed in the room.
//!
//! A device is a model built from the typical traits of its kind, not a
//! measurement of one product (free measurements of named products are
//! hardly to be had; the user interface says "sounds similar to"):
//! - DSP before the driver: the bass lift small boxes are tuned with
//!   (a peak just above their lowest note);
//! - how loud the device plays: the DSP takes the bass back on loud parts,
//!   a compressor and the driver's soft clipping (2x oversampled) follow;
//! - the acoustic response: lowest note (4th order, like a port or a
//!   passive radiator), highest note, a tone colour, resonances of the
//!   housing (their frequency follows the size, i.e. the lowest note);
//! - mono, narrow stereo or stereo;
//! - radiation: small devices beam the treble forward, so the room (its
//!   reflections and reverb) hears them duller than the listener in front
//!   (`room_filter`, applied to the room's input only).
//! The level is matched to the original's loudness. Off (None in
//! MixParams) the mix is bit-identical.
//!
//! Own frequency responses (1.11.0, user wish): a text file with frequency
//! and dB per line (REW, AutoEq, CSV; `parse_response`) replaces the
//! modelled lowest/highest note, bass lift, tone colour and housing; how
//! loud the device plays, its channels and its radiation stay
//! (`Speaker::response`).

use crate::headphone::{eq_fir, eq_magnitude, graphic_db, EqFilter, EqKind, EqSpec};
use crate::loudness::measure_integrated_loudness;
use crate::reverb::fft_convolve_mono;
use crate::AudioBuffer;
use std::f64::consts::PI;
use std::sync::Arc;

/// Lowest notes offered (Hz, -3 dB).
pub const LOWS: [f64; 13] = [40.0, 50.0, 60.0, 70.0, 80.0, 100.0, 120.0, 150.0, 200.0, 250.0, 300.0, 400.0, 500.0];
/// Bass lifts offered (dB).
pub const BOOSTS: [f64; 6] = [0.0, 2.0, 4.0, 6.0, 8.0, 10.0];
/// Highest notes offered (Hz, -3 dB).
pub const HIGHS: [f64; 8] = [3400.0, 5000.0, 7000.0, 10000.0, 12000.0, 15000.0, 18000.0, 20000.0];
/// Side signal kept by narrow stereo.
const NARROW_SIDE: f64 = 0.35;
/// Most the loudness match lifts (dB; the telephone needs about 8).
const MAX_MATCH_DB: f64 = 24.0;

macro_rules! keyed {
    ($(#[$doc:meta])* $name:ident { $($(#[$vdoc:meta])* $variant:ident = $key:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$vdoc])* $variant),+
        }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn key(self) -> &'static str {
                match self {
                    $($name::$variant => $key),+
                }
            }
            pub fn from_key(key: &str) -> Option<$name> {
                Self::ALL.iter().copied().find(|v| v.key() == key)
            }
        }
    };
}

keyed!(
    /// Tone colour of the device.
    Character {
        Neutral = "neutral",
        /// 2-4 kHz forward.
        Present = "present",
        /// Around 1 kHz forward, a little nasal; less upper bass.
        Mid = "mid",
        /// Mids lowered, bass and treble forward ("smiley").
        Hollow = "hollow",
        /// Treble damped (e.g. a television firing downwards).
        Dull = "dull",
        /// Treble forward.
        Bright = "bright",
    }
);

keyed!(
    /// How much the housing resonates.
    Body {
        Calm = "calm",
        Slight = "slight",
        /// Thin plastic.
        Strong = "strong",
    }
);

keyed!(
    /// How loud the device plays: how hard its DSP and driver work.
    Volume {
        /// Clean.
        Quiet = "quiet",
        /// The bass is taken back a little on loud parts.
        Normal = "normal",
        /// Compression and a little distortion.
        Loud = "loud",
        /// Strongly compressed, distorted.
        Max = "max",
    }
);

keyed!(
    Channels {
        /// One loudspeaker.
        Mono = "mono",
        Narrow = "narrow",
        /// As the file.
        Stereo = "stereo",
    }
);

keyed!(
    /// How the device radiates: what the room hears compared with the
    /// listener in front of it.
    Radiation {
        /// The same all round.
        Around = "around",
        /// The treble mostly forward: the room hears it a little duller.
        Forward = "forward",
        /// Beamed: the room hears it clearly duller.
        Beam = "beam",
    }
);

/// One device (see the module comment).
#[derive(Clone, Debug, PartialEq)]
pub struct Speaker {
    /// Lowest note (Hz, -3 dB).
    pub low_hz: f64,
    /// Bass lift of the tuning (dB).
    pub bass_boost_db: f64,
    /// Highest note (Hz, -3 dB).
    pub high_hz: f64,
    pub character: Character,
    pub body: Body,
    pub volume: Volume,
    pub channels: Channels,
    pub radiation: Radiation,
    /// A loaded frequency response instead of the modelled one (None = the
    /// traits above; with one, low_hz, bass_boost_db, high_hz, character
    /// and body don't apply).
    pub response: Option<Response>,
}

/// A loaded frequency response: (Hz, dB relative to the mids), frequencies
/// rising, between RESPONSE_MIN_HZ and RESPONSE_MAX_HZ (see clean_response).
pub type Response = Arc<Vec<(f64, f64)>>;

/// A built-in device: key (text keys "speaker-dev-<key>" in the app) and
/// its model.
pub struct Device {
    pub key: &'static str,
    pub speaker: Speaker,
}

const fn device(
    key: &'static str,
    low_hz: f64,
    bass_boost_db: f64,
    high_hz: f64,
    character: Character,
    body: Body,
    volume: Volume,
    channels: Channels,
    radiation: Radiation,
) -> Device {
    Device { key, speaker: Speaker { low_hz, bass_boost_db, high_hz, character, body, volume, channels, radiation, response: None } }
}

/// The devices, approximations of their kind (published specifications
/// and the usual tuning, no measurements of single products):
/// - small Bluetooth box (bottle size, e.g. JBL Flip): about 65-70 Hz with
///   passive radiators and a DSP bass lift, presence, up to ~15-20 kHz,
///   one driver (mono);
/// - large stereo Bluetooth box (lunch-box size with a handle, e.g.
///   Soundcore Motion Boom; 1.10.0, the user's own device): two drivers in
///   stereo, passive radiators and a strong switchable bass lift (BassUp),
///   from about 60 Hz, bass and treble forward, up to ~18 kHz;
/// - mini Bluetooth box (e.g. JBL Go): one ~40 mm driver, bass from about
///   110-120 Hz, mid-heavy, plastic housing, played loud;
/// - smartphone: tiny driver, hardly anything below 400 Hz, strong DSP,
///   presence, beams;
/// - laptop: from about 200 Hz, boxy, narrow stereo;
/// - flat television: thin drivers firing down or back, from ~100 Hz, dull
///   treble, the room hears it all round;
/// - kitchen / portable radio: one oval driver, 150 Hz - 7 kHz, nasal;
/// - telephone: the narrowband speech band 300-3400 Hz;
/// - small studio monitor (5 inch): nearly neutral, for comparison.
pub const DEVICES: [Device; 9] = [
    device("bluetooth-small", 70.0, 6.0, 15000.0, Character::Present, Body::Slight, Volume::Normal, Channels::Mono, Radiation::Forward),
    device("bluetooth-large", 60.0, 8.0, 18000.0, Character::Hollow, Body::Slight, Volume::Normal, Channels::Stereo, Radiation::Forward),
    device("bluetooth-mini", 120.0, 6.0, 12000.0, Character::Mid, Body::Strong, Volume::Loud, Channels::Mono, Radiation::Forward),
    device("smartphone", 400.0, 4.0, 12000.0, Character::Present, Body::Slight, Volume::Loud, Channels::Mono, Radiation::Beam),
    device("laptop", 200.0, 4.0, 15000.0, Character::Mid, Body::Strong, Volume::Normal, Channels::Narrow, Radiation::Forward),
    device("tv", 100.0, 2.0, 12000.0, Character::Dull, Body::Slight, Volume::Normal, Channels::Narrow, Radiation::Around),
    device("kitchen-radio", 150.0, 0.0, 7000.0, Character::Mid, Body::Strong, Volume::Normal, Channels::Mono, Radiation::Forward),
    device("telephone", 300.0, 0.0, 3400.0, Character::Present, Body::Calm, Volume::Normal, Channels::Mono, Radiation::Beam),
    device("studio-monitor", 50.0, 0.0, 20000.0, Character::Neutral, Body::Calm, Volume::Quiet, Channels::Stereo, Radiation::Forward),
];

/// A built-in device by key.
pub fn find_device(key: &str) -> Option<Speaker> {
    DEVICES.iter().find(|d| d.key == key).map(|d| d.speaker.clone())
}

/// A device key, or "low,boost,high,character,body,volume,channels,radiation"
/// (Hz, dB, Hz, then the keys) - for the command line.
pub fn parse(text: &str) -> Result<Speaker, String> {
    if let Some(s) = find_device(text.trim()) {
        return Ok(s);
    }
    let f: Vec<&str> = text.split(',').map(|x| x.trim()).collect();
    if f.len() != 8 {
        let keys: Vec<&str> = DEVICES.iter().map(|d| d.key).collect();
        return Err(format!("a device ({}) or 8 values low,boost,high,character,body,volume,channels,radiation", keys.join(", ")));
    }
    let num = |i: usize| f[i].parse::<f64>().map_err(|_| format!("not a number: {}", f[i]));
    let key = |i: usize| format!("unknown value: {}", f[i]);
    Ok(Speaker {
        low_hz: num(0)?.clamp(20.0, 2000.0),
        bass_boost_db: num(1)?.clamp(0.0, 12.0),
        high_hz: num(2)?.clamp(1000.0, 24000.0),
        character: Character::from_key(f[3]).ok_or_else(|| key(3))?,
        body: Body::from_key(f[4]).ok_or_else(|| key(4))?,
        volume: Volume::from_key(f[5]).ok_or_else(|| key(5))?,
        channels: Channels::from_key(f[6]).ok_or_else(|| key(6))?,
        radiation: Radiation::from_key(f[7]).ok_or_else(|| key(7))?,
        response: None,
    })
}

fn filter(kind: EqKind, fc: f64, gain_db: f64, q: f64) -> EqFilter {
    EqFilter { kind, fc, gain_db, q }
}

/// 4th-order Butterworth as two biquads.
fn fourth_order(kind: EqKind, fc: f64) -> [EqFilter; 2] {
    [filter(kind, fc, 0.0, 0.5412), filter(kind, fc, 0.0, 1.3066)]
}

impl Speaker {
    /// A device made from a loaded curve, with the defaults the program
    /// gives it: clean (the curve is the device as measured), one
    /// loudspeaker, the treble mostly forward. (The modelled traits are the
    /// first device's; they don't apply.)
    pub fn from_response(points: Vec<(f64, f64)>) -> Speaker {
        Speaker {
            volume: Volume::Quiet,
            channels: Channels::Mono,
            radiation: Radiation::Forward,
            response: Some(Arc::new(points)),
            ..DEVICES[0].speaker.clone()
        }
    }

    /// The lowest note: the setting, or where a loaded curve falls
    /// RESPONSE_LOW_DB below the mids.
    pub fn low(&self) -> f64 {
        match &self.response {
            Some(r) => response_low(r),
            None => self.low_hz,
        }
    }

    /// The DSP before the driver: the high-pass that protects it (the
    /// lowest note - its limiter must not work on bass the device cannot
    /// play) and the bass lift just above it (a loaded curve has its own).
    fn dsp_spec(&self) -> EqSpec {
        let mut spec = EqSpec::default();
        spec.filters.extend(fourth_order(EqKind::HighPass, self.low()));
        if self.bass_boost_db > 0.0 && self.response.is_none() {
            spec.filters.push(filter(EqKind::Peak, self.low_hz * 1.4, self.bass_boost_db, 0.9));
        }
        spec
    }

    /// Resonances of the housing: their frequency follows the size (the
    /// lowest note).
    fn body_filters(&self) -> Vec<EqFilter> {
        let f1 = (self.low_hz * 4.5).clamp(250.0, 1800.0);
        match self.body {
            Body::Calm => Vec::new(),
            Body::Slight => vec![filter(EqKind::Peak, f1, 3.0, 5.0), filter(EqKind::Peak, f1 * 2.4, 2.0, 6.0)],
            Body::Strong => vec![
                filter(EqKind::Peak, f1, 6.0, 6.0),
                filter(EqKind::Peak, f1 * 2.4, 4.0, 7.0),
                filter(EqKind::Peak, f1 * 4.1, 3.0, 8.0),
            ],
        }
    }

    fn character_filters(&self) -> Vec<EqFilter> {
        match self.character {
            Character::Neutral => Vec::new(),
            Character::Present => vec![filter(EqKind::Peak, 3000.0, 4.0, 1.0)],
            Character::Mid => vec![filter(EqKind::Peak, 1200.0, 4.0, 1.2), filter(EqKind::Peak, 250.0, -2.0, 0.8)],
            Character::Hollow => vec![filter(EqKind::Peak, 700.0, -4.0, 0.7), filter(EqKind::Peak, 5000.0, 2.0, 0.8)],
            Character::Dull => vec![filter(EqKind::HighShelf, 3000.0, -6.0, 0.7)],
            Character::Bright => vec![filter(EqKind::HighShelf, 4000.0, 4.0, 0.7)],
        }
    }

    /// The acoustic response after the driver (its lowest note is in the
    /// DSP stage).
    fn acoustic_spec(&self, sample_rate: u32) -> EqSpec {
        if let Some(r) = &self.response {
            // the curve without the DSP stage's high-pass (it is in the
            // curve already); where that high-pass is far down, it is
            // lifted back by at most RESPONSE_HP_COMPENSATION_DB - there the
            // device is quieter than the curve says, inaudibly
            // (on a RESPONSE_STEP_OCT grid besides the curve's own points:
            // the high-pass changes between sparse points)
            let hp = EqSpec { filters: fourth_order(EqKind::HighPass, self.low()).to_vec(), graphic: Vec::new() };
            let (lo, hi) = (r[0].0, r[r.len() - 1].0);
            let steps = ((hi / lo).log2() / RESPONSE_STEP_OCT).ceil().max(1.0) as usize;
            let mut fs: Vec<f64> = (0..=steps).map(|k| lo * (hi / lo).powf(k as f64 / steps as f64)).chain(r.iter().map(|p| p.0)).collect();
            fs.sort_by(f64::total_cmp);
            fs.dedup();
            let graphic = fs
                .iter()
                .map(|&f| {
                    let h = 20.0 * eq_magnitude(&hp, sample_rate as f64, f).max(1e-12).log10();
                    (f, graphic_db(r, f) - h.max(-RESPONSE_HP_COMPENSATION_DB))
                })
                .collect();
            return EqSpec { filters: Vec::new(), graphic };
        }
        let mut spec = EqSpec::default();
        // (at least two octaves above the lowest note: a hand-edited
        // setting with the highest note below the lowest one must not
        // leave nearly nothing that the loudness match would then lift)
        let high = self.high_hz.max(self.low_hz * 4.0).min(0.45 * sample_rate as f64);
        spec.filters.extend(fourth_order(EqKind::LowPass, high));
        spec.filters.extend(self.character_filters());
        spec.filters.extend(self.body_filters());
        spec
    }

    /// What the room hears more dully than the listener in front.
    fn room_spec(&self) -> Option<EqSpec> {
        let shelf = |fc: f64, db: f64| EqSpec { filters: vec![filter(EqKind::HighShelf, fc, db, 0.7)], graphic: Vec::new() };
        match self.radiation {
            Radiation::Around => None,
            Radiation::Forward => Some(shelf(3000.0, -4.0)),
            Radiation::Beam => Some(shelf(1500.0, -8.0)),
        }
    }

    /// Filter of the room's input (reflections and reverb), None = the same
    /// as the listener hears.
    pub fn room_filter(&self, sample_rate: u32) -> Option<Vec<f32>> {
        self.room_spec().map(|s| absolute_fir(&s, sample_rate))
    }
}

/// Minimum-phase FIR with the spec's absolute level (eq_fir sets 1 kHz to
/// 0 dB).
fn absolute_fir(spec: &EqSpec, sample_rate: u32) -> Vec<f32> {
    let g = eq_magnitude(spec, sample_rate as f64, 1000.0);
    eq_fir(spec, sample_rate).into_iter().map(|v| (v as f64 * g) as f32).collect()
}

/// The room's input for a source played through `speaker`: the mono sum
/// filtered by the device's radiation; None = unchanged.
pub fn room_input(mono: &[f32], speaker: Option<&Speaker>, sample_rate: u32) -> Option<Vec<f32>> {
    let fir = speaker?.room_filter(sample_rate)?;
    Some(filtered(mono, &fir))
}

/// `x` filtered, as long as before.
pub fn filtered(x: &[f32], fir: &[f32]) -> Vec<f32> {
    let mut y = fft_convolve_mono(x, fir);
    y.truncate(x.len());
    y
}

/// The source as the device plays it (same sample rate and length; one
/// channel for a mono device), as loud as the original.
pub fn process(buffer: &AudioBuffer, speaker: &Speaker) -> AudioBuffer {
    let sr = buffer.sample_rate;
    let mut channels: Vec<Vec<f32>> = match speaker.channels {
        Channels::Mono => crate::mix::downmix_to_mono(buffer).channels,
        Channels::Narrow if buffer.num_channels() >= 2 => {
            let (l, r) = (&buffer.channels[0], &buffer.channels[1]);
            let mut a = Vec::with_capacity(l.len());
            let mut b = Vec::with_capacity(l.len());
            for (&x, &y) in l.iter().zip(r) {
                let m = (x as f64 + y as f64) / 2.0;
                let s = (x as f64 - y as f64) / 2.0 * NARROW_SIDE;
                a.push((m + s) as f32);
                b.push((m - s) as f32);
            }
            vec![a, b]
        }
        _ => buffer.channels.clone(),
    };
    let fir = absolute_fir(&speaker.dsp_spec(), sr);
    for ch in channels.iter_mut() {
        *ch = filtered(ch, &fir);
    }
    dynamics(&mut channels, sr as f64, speaker);
    let fir = absolute_fir(&speaker.acoustic_spec(sr), sr);
    for ch in channels.iter_mut() {
        *ch = filtered(ch, &fir);
    }
    let mut out = AudioBuffer { sample_rate: sr, channels };
    // as loud as the original (a mono device counts on both ears)
    let before = measure_integrated_loudness(buffer);
    let mut after = measure_integrated_loudness(&out);
    if out.num_channels() < buffer.num_channels() {
        after += 10.0 * (buffer.num_channels() as f64 / out.num_channels() as f64).log10();
    }
    if before > -70.0 && after > -70.0 {
        let g = 10f64.powf(((before - after) / 20.0).min(MAX_MATCH_DB / 20.0));
        for ch in out.channels.iter_mut() {
            for v in ch.iter_mut() {
                *v = (*v as f64 * g) as f32;
            }
        }
    }
    out
}

/// Level of the loud parts: the 95th percentile of the RMS of 50 ms frames
/// (louder channel; frames below -60 dBFS left out).
fn loud_level(channels: &[Vec<f32>], sample_rate: f64) -> f64 {
    let frame = ((0.05 * sample_rate) as usize).max(1);
    let len = channels.iter().map(|c| c.len()).min().unwrap_or(0);
    let mut levels: Vec<f64> = (0..len / frame)
        .map(|k| {
            channels
                .iter()
                .map(|c| (c[k * frame..(k + 1) * frame].iter().map(|&v| v as f64 * v as f64).sum::<f64>() / frame as f64).sqrt())
                .fold(0.0, f64::max)
        })
        .filter(|&r| r > 1e-3)
        .collect();
    if levels.is_empty() {
        return 0.0;
    }
    levels.sort_by(|a, b| a.total_cmp(b));
    levels[((levels.len() - 1) as f64 * 0.95).round() as usize]
}

/// One-pole smoothing coefficient for a time constant (s).
fn coefficient(seconds: f64, sample_rate: f64) -> f64 {
    1.0 - (-1.0 / (seconds * sample_rate)).exp()
}

/// Biquad low-pass (Butterworth section), direct form I in f64.
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    x: [f64; 2],
    y: [f64; 2],
}

impl Biquad {
    fn low_pass(fc: f64, q: f64, sample_rate: f64) -> Biquad {
        let w = 2.0 * PI * fc / sample_rate;
        let (c, alpha) = (w.cos(), w.sin() / (2.0 * q));
        let a0 = 1.0 + alpha;
        Biquad {
            b: [(1.0 - c) / 2.0 / a0, (1.0 - c) / a0, (1.0 - c) / 2.0 / a0],
            a: [-2.0 * c / a0, (1.0 - alpha) / a0],
            x: [0.0; 2],
            y: [0.0; 2],
        }
    }
    fn run(&mut self, v: f64) -> f64 {
        let y = self.b[0] * v + self.b[1] * self.x[0] + self.b[2] * self.x[1] - self.a[0] * self.y[0] - self.a[1] * self.y[1];
        self.x = [v, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// Width of the soft knee (dB).
const KNEE_DB: f64 = 6.0;

/// A compressor's gain: RMS level from the power smoothed twice (little
/// ripple, so a steady tone is not distorted by its own detector), soft
/// knee, the reduction in dB smoothed with attack and release.
struct GainComputer {
    threshold_db: f64,
    slope: f64,
    detect: f64,
    attack: f64,
    release: f64,
    power: [f64; 2],
    gain_db: f64,
}

impl GainComputer {
    fn new(threshold: f64, ratio: f64, detect_s: f64, attack_s: f64, release_s: f64, sr: f64) -> GainComputer {
        GainComputer {
            threshold_db: 20.0 * threshold.max(1e-12).log10(),
            slope: 1.0 - 1.0 / ratio,
            detect: coefficient(detect_s, sr),
            attack: coefficient(attack_s, sr),
            release: coefficient(release_s, sr),
            power: [0.0; 2],
            gain_db: 0.0,
        }
    }

    /// Linear gain for the next sample of this power.
    fn next(&mut self, power: f64) -> f64 {
        self.power[0] += (power - self.power[0]) * self.detect;
        self.power[1] += (self.power[0] - self.power[1]) * self.detect;
        let over = 10.0 * self.power[1].max(1e-24).log10() - self.threshold_db;
        let target = if over <= -KNEE_DB / 2.0 {
            0.0
        } else if over >= KNEE_DB / 2.0 {
            -self.slope * over
        } else {
            -self.slope * (over + KNEE_DB / 2.0).powi(2) / (2.0 * KNEE_DB)
        };
        let a = if target < self.gain_db { self.attack } else { self.release };
        self.gain_db += (target - self.gain_db) * a;
        if self.gain_db > -1e-6 {
            1.0
        } else {
            10f64.powf(self.gain_db / 20.0)
        }
    }
}

/// The device working hard (see Volume): bass limiter, compressor, soft
/// clipping - linked over the channels, relative to the file's loud parts
/// (how loud the file is played is not known; the volume says how hard the
/// device works on its loudest parts).
fn dynamics(channels: &mut [Vec<f32>], sr: f64, speaker: &Speaker) {
    // (bass threshold dB below the loud bass and ratio, compressor
    // threshold below the loud level and ratio, clipping level above it)
    let (bass, comp, clip) = match speaker.volume {
        Volume::Quiet => return,
        Volume::Normal => ((-4.0, 2.0), None, None),
        Volume::Loud => ((-7.0, 3.0), Some((-6.0, 2.5)), Some(6.0)),
        Volume::Max => ((-10.0, 4.0), Some((-10.0, 4.0)), Some(2.0)),
    };
    let len = channels.iter().map(|c| c.len()).min().unwrap_or(0);
    if len == 0 {
        return;
    }
    // 1. the DSP takes the bass back on loud parts: y = x - (1 - g) * low
    let crossover = (speaker.low() * 2.2).min(0.2 * sr);
    let lows: Vec<Vec<f32>> = channels
        .iter()
        .map(|c| {
            let (mut f1, mut f2) = (Biquad::low_pass(crossover, 0.7071, sr), Biquad::low_pass(crossover, 0.7071, sr));
            c.iter().map(|&v| f2.run(f1.run(v as f64)) as f32).collect()
        })
        .collect();
    let low_ref = loud_level(&lows, sr);
    if low_ref > 0.0 {
        let mut g = GainComputer::new(low_ref * 10f64.powf(bass.0 / 20.0), bass.1, 0.015, 0.01, 0.25, sr);
        for n in 0..len {
            let p = lows.iter().map(|l| l[n] as f64 * l[n] as f64).fold(0.0, f64::max);
            let gain = g.next(p);
            if gain < 1.0 {
                for (c, l) in channels.iter_mut().zip(&lows) {
                    c[n] = (c[n] as f64 - (1.0 - gain) * l[n] as f64) as f32;
                }
            }
        }
    }
    let reference = loud_level(channels, sr);
    if reference <= 0.0 {
        return;
    }
    // 2. compressor
    if let Some((t, ratio)) = comp {
        let mut g = GainComputer::new(reference * 10f64.powf(t / 20.0), ratio, 0.005, 0.005, 0.15, sr);
        for n in 0..len {
            let p = channels.iter().map(|c| c[n] as f64 * c[n] as f64).fold(0.0, f64::max);
            let gain = g.next(p);
            if gain < 1.0 {
                for c in channels.iter_mut() {
                    c[n] = (c[n] as f64 * gain) as f32;
                }
            }
        }
    }
    // 3. the driver's soft clipping, twice oversampled (relative to the
    // loud level after the compressor)
    if let Some(above) = clip {
        let ceiling = loud_level(channels, sr) * 10f64.powf(above / 20.0);
        for c in channels.iter_mut() {
            *c = soft_clip(c, ceiling);
        }
    }
}

/// Half-band low-pass for the 2x oversampling (windowed sinc, odd length).
fn half_band() -> Vec<f64> {
    const TAPS: usize = 47;
    let mid = (TAPS / 2) as f64;
    (0..TAPS)
        .map(|i| {
            let x = i as f64 - mid;
            // (every second tap of a half-band filter is zero)
            let sinc = if x == 0.0 {
                0.5
            } else if (i as i64 - mid as i64) % 2 == 0 {
                0.0
            } else {
                (PI * x / 2.0).sin() / (PI * x)
            };
            let n = i as f64 / (TAPS - 1) as f64;
            sinc * (0.42 - 0.5 * (2.0 * PI * n).cos() + 0.08 * (4.0 * PI * n).cos())
        })
        .collect()
}

/// ceiling * tanh(x / ceiling) at twice the sample rate (less aliasing),
/// without delay.
fn soft_clip(x: &[f32], ceiling: f64) -> Vec<f32> {
    let h = half_band();
    let taps = h.len();
    let sum: f64 = h.iter().sum();
    let h: Vec<f64> = h.iter().map(|v| v / sum).collect();
    // upsampled: zeros between the samples, low-passed (gain 2)
    let up_len = 2 * x.len() + taps;
    let mut up = vec![0.0f64; up_len];
    for (n, &v) in x.iter().enumerate() {
        let v = v as f64 * 2.0;
        for (k, &c) in h.iter().enumerate() {
            if c != 0.0 {
                up[2 * n + k] += v * c;
            }
        }
    }
    for v in up.iter_mut() {
        *v = ceiling * (*v / ceiling).tanh();
    }
    // low-pass again and take every second sample; both filters together
    // delay by taps - 1 upsampled samples
    let delay = taps - 1;
    (0..x.len())
        .map(|n| {
            let end = 2 * n + delay;
            let mut acc = 0.0f64;
            for (k, &c) in h.iter().enumerate() {
                if c != 0.0 {
                    if let Some(&v) = end.checked_sub(k).and_then(|i| up.get(i)) {
                        acc += v * c;
                    }
                }
            }
            acc as f32
        })
        .collect()
}

// ------------------------------------------------ loaded frequency responses

/// Frequencies a curve may have (Hz; the mix runs at 48 kHz).
pub const RESPONSE_MIN_HZ: f64 = 1.0;
pub const RESPONSE_MAX_HZ: f64 = 24000.0;
/// Range of the stored levels (dB relative to the mids).
pub const RESPONSE_MIN_DB: f64 = -60.0;
pub const RESPONSE_MAX_DB: f64 = 30.0;
/// Most points a curve keeps (a hand-edited settings file; a loaded one is
/// averaged to RESPONSE_STEP_OCT, about 350 points at most).
pub const RESPONSE_MAX_POINTS: usize = 2000;
/// Fewest frequencies of a curve.
pub const RESPONSE_MIN_POINTS: usize = 3;
/// Resolution a denser file is averaged to (octaves).
const RESPONSE_STEP_OCT: f64 = 1.0 / 24.0;
/// The lowest note of a curve: where it falls this far below the mids.
pub const RESPONSE_LOW_DB: f64 = -6.0;
/// The band the levels are made relative to (Hz).
pub const RESPONSE_REFERENCE: (f64, f64) = (300.0, 3000.0);
/// Most the curve's roll-off below the protection high-pass is lifted back
/// (dB, see Speaker::acoustic_spec).
const RESPONSE_HP_COMPENSATION_DB: f64 = 20.0;
/// Words of a header that name the level column ("Freq(Hz) SPL(dB)",
/// AutoEq's "frequency,raw,...").
const LEVEL_WORDS: [&str; 8] = ["spl", "raw", "mag", "level", "db", "pegel", "amplitude", "response"];
/// Units that may stand beside a value.
const UNITS: [&str; 9] = ["hz", "khz", "db", "dbspl", "db(spl)", "spl", "deg", "degrees", "°"];

/// What a frequency response file was read as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResponseFormat {
    /// Frequency and dB per line (REW, FRD, CSV, AutoEq's measurement CSV).
    Table,
    /// AutoEq / Equalizer APO "GraphicEQ:" line.
    GraphicEq,
    /// AutoEq ParametricEQ / Equalizer APO filter lines (their response).
    ParametricEq,
}

/// A frequency response file read by parse_response.
#[derive(Clone, Debug, PartialEq)]
pub struct ResponseFile {
    /// The curve, ready for Speaker::from_response.
    pub points: Vec<(f64, f64)>,
    pub format: ResponseFormat,
    /// Value pairs (or filters / graphic points) read.
    pub pairs: usize,
    /// Lines that begin with a number but hold no value pair: how many, and
    /// the first one (line number from 1, its text).
    pub skipped: usize,
    pub first_skipped: Option<(usize, String)>,
    /// Pairs outside RESPONSE_MIN_HZ..RESPONSE_MAX_HZ, left out.
    pub outside: usize,
}

/// Why a file is no frequency response.
#[derive(Clone, Debug, PartialEq)]
pub enum ResponseError {
    /// Not a text file.
    Binary,
    /// Not a single value pair (and the first line that begins with a
    /// number but holds none).
    Empty(Option<(usize, String)>),
    /// Fewer than RESPONSE_MIN_POINTS frequencies (how many, first bad line).
    TooFew(usize, Option<(usize, String)>),
    /// Less than one octave (lowest and highest frequency, Hz).
    Narrow(f64, f64),
}

/// The text of a file: UTF-8 with or without BOM, UTF-16 with BOM (or
/// little endian without one); None = no text (more than 5 % control or
/// undecodable characters).
fn decode_text(bytes: &[u8]) -> Option<String> {
    let utf16 = |data: &[u8], le: bool| {
        let units: Vec<u16> =
            data.chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
        String::from_utf16_lossy(&units)
    };
    let text = if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(rest).into_owned()
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        utf16(rest, true)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        utf16(rest, false)
    } else if bytes.len() >= 4 && bytes.iter().skip(1).step_by(2).take(256).all(|&b| b == 0) {
        utf16(bytes, true)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    let total = text.chars().count().max(1);
    let odd = text.chars().filter(|&c| (c < ' ' && !matches!(c, '\t' | '\n' | '\r' | '\x0c')) || c == '\u{fffd}').count();
    (odd * 20 <= total).then_some(text)
}

/// The fields of a table line: split at semicolons and tabs (then a comma
/// is a decimal comma), else at blanks (a comma beside a value belongs to
/// the separator), else at commas. Quotes are dropped, empty fields too.
fn split_line(line: &str) -> Vec<String> {
    let line = line.replace('"', "");
    let fields: Vec<String> = if line.contains(';') || line.contains('\t') {
        line.split([';', '\t']).flat_map(|p| p.split_whitespace()).map(str::to_string).collect()
    } else if line.trim().contains(char::is_whitespace) {
        line.split_whitespace().map(|t| t.trim_matches(',').to_string()).collect()
    } else {
        line.split(',').map(|t| t.trim().to_string()).collect()
    };
    fields.into_iter().filter(|t| !t.is_empty()).collect()
}

/// A value, also with a decimal comma or a unit (Hz, kHz, dB).
fn field_number(field: &str) -> Option<f64> {
    let lower = field.to_lowercase();
    let (body, scale) = if let Some(b) = lower.strip_suffix("khz") {
        (b, 1000.0)
    } else if let Some(b) = lower.strip_suffix("hz") {
        (b, 1.0)
    } else if let Some(b) = lower.strip_suffix("dbspl").or_else(|| lower.strip_suffix("db")) {
        (b, 1.0)
    } else {
        (lower.as_str(), 1.0)
    };
    let body = body.trim();
    if body.is_empty() || !body.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | ',')) {
        return None;
    }
    let normal = if body.contains(',') {
        if body.contains('.') {
            return None;
        }
        body.replace(',', ".")
    } else {
        body.to_string()
    };
    normal.parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| v * scale)
}

enum Line {
    Skip,
    /// Text (a header, a comment): its fields.
    Text(Vec<String>),
    Values(Vec<f64>),
    /// Begins with a number but holds no value pair.
    Bad,
}

fn classify(raw: &str) -> Line {
    let line = raw.trim().trim_start_matches('\u{feff}').trim();
    if line.is_empty() {
        return Line::Skip;
    }
    // comments (REW and FRD files: "*"), maybe with the column names
    if let Some(rest) = line.strip_prefix("//").or_else(|| line.strip_prefix(['*', '#', ';', '!', '%'])) {
        return Line::Text(split_line(rest));
    }
    let fields = split_line(line);
    let mut values: Vec<f64> = Vec::new();
    for (i, f) in fields.iter().enumerate() {
        if let Some(v) = field_number(f) {
            values.push(v);
            continue;
        }
        let unit = f.to_lowercase();
        let unit = unit.trim_matches(|c| matches!(c, '(' | ')' | '[' | ']'));
        if UNITS.contains(&unit) {
            if unit == "khz" && values.len() == 1 {
                values[0] *= 1000.0;
            }
            continue;
        }
        if values.len() >= 2 {
            // (a remark after the values)
            break;
        }
        return if i == 0 { Line::Text(fields) } else { Line::Bad };
    }
    match values.len() {
        0 => Line::Skip,
        1 => Line::Bad,
        _ => Line::Values(values),
    }
}

/// The column of the level by the header's names (only when it names as
/// many columns as there are values), else the second one.
fn level_column(header: &[String], columns: usize) -> usize {
    let words: Vec<String> =
        header.iter().map(|t| t.to_lowercase()).filter(|t| !(t.starts_with('[') || t.starts_with('('))).collect();
    if words.len() != columns {
        return 1;
    }
    words.iter().enumerate().skip(1).find(|(_, w)| LEVEL_WORDS.iter().any(|k| w.contains(k))).map_or(1, |(i, _)| i)
}

/// A curve kept by the program: values finite, frequencies within range
/// and rising, levels within range, at most RESPONSE_MAX_POINTS; None =
/// fewer than RESPONSE_MIN_POINTS frequencies or less than an octave.
/// (Changes nothing in a curve it returned.)
pub fn clean_response(points: &[(f64, f64)]) -> Option<Vec<(f64, f64)>> {
    let mut p: Vec<(f64, f64)> = points
        .iter()
        .filter(|(f, db)| f.is_finite() && db.is_finite() && (RESPONSE_MIN_HZ..=RESPONSE_MAX_HZ).contains(f))
        .map(|&(f, db)| (f, db.clamp(RESPONSE_MIN_DB, RESPONSE_MAX_DB)))
        .collect();
    p.sort_by(|a, b| a.0.total_cmp(&b.0));
    p.dedup_by(|b, a| b.0 <= a.0);
    p.truncate(RESPONSE_MAX_POINTS);
    (p.len() >= RESPONSE_MIN_POINTS && p[p.len() - 1].0 >= 2.0 * p[0].0).then_some(p)
}

/// Sorted, equal frequencies merged, averaged to RESPONSE_STEP_OCT where
/// the file is denser (power average), relative to the mids.
fn finish(mut pairs: Vec<(f64, f64)>, first_bad: Option<(usize, String)>) -> Result<Vec<(f64, f64)>, ResponseError> {
    let power = |db: f64| 10f64.powf(db / 10.0);
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    // equal frequencies: one point, power average
    let mut merged: Vec<(f64, f64, usize)> = Vec::new();
    for (f, db) in pairs {
        match merged.last_mut() {
            Some(last) if (f - last.0).abs() <= 1e-9 * f => {
                last.1 += power(db);
                last.2 += 1;
            }
            _ => merged.push((f, power(db), 1)),
        }
    }
    let mut points: Vec<(f64, f64)> = merged.iter().map(|&(f, p, n)| (f, 10.0 * (p / n as f64).max(1e-30).log10())).collect();
    if points.is_empty() {
        return Err(ResponseError::Empty(first_bad));
    }
    if points.len() < RESPONSE_MIN_POINTS {
        return Err(ResponseError::TooFew(points.len(), first_bad));
    }
    let (lo, hi) = (points[0].0, points[points.len() - 1].0);
    if hi < 2.0 * lo {
        return Err(ResponseError::Narrow(lo, hi));
    }
    // averaged where the file is denser than RESPONSE_STEP_OCT
    let band = |f: f64| ((f / lo).log2() / RESPONSE_STEP_OCT).round() as i64;
    if points.len() as i64 > band(hi) + 1 {
        let mut bands: Vec<(i64, f64, f64, usize)> = Vec::new();
        for &(f, db) in &points {
            let k = band(f);
            match bands.last_mut() {
                Some(b) if b.0 == k => {
                    b.1 += f.ln();
                    b.2 += power(db);
                    b.3 += 1;
                }
                _ => bands.push((k, f.ln(), power(db), 1)),
            }
        }
        points = bands.iter().map(|&(_, lf, p, n)| ((lf / n as f64).exp(), 10.0 * (p / n as f64).max(1e-30).log10())).collect();
    }
    // relative to the mean level of the mids (1/12 octave steps; a curve
    // that doesn't reach them: to its own mean)
    let (a, b) = (RESPONSE_REFERENCE.0.max(lo), RESPONSE_REFERENCE.1.min(hi));
    let reference = if a < b {
        let steps = ((b / a).log2() * 12.0).ceil().max(1.0) as usize;
        (0..=steps).map(|k| graphic_db(&points, a * (b / a).powf(k as f64 / steps as f64))).sum::<f64>() / (steps + 1) as f64
    } else {
        points.iter().map(|p| p.1).sum::<f64>() / points.len() as f64
    };
    let round = |v: f64| (v * 100.0).round() / 100.0;
    let relative: Vec<(f64, f64)> = points.iter().map(|&(f, db)| (round(f), round(db - reference))).collect();
    clean_response(&relative).ok_or(ResponseError::TooFew(relative.len(), None))
}

/// Reads a frequency response file: a table with frequency (Hz) and level
/// (dB) per line - separated by blanks, tabs, commas or semicolons, also
/// with decimal commas; comment lines with "*", "#", ";", "//"; a header
/// line may name the level column (REW and FRD exports, CSV tables,
/// AutoEq's measurement CSV) - or an AutoEq / Equalizer APO file
/// (GraphicEQ, ParametricEQ: the response of its filters). Values outside
/// RESPONSE_MIN_HZ..RESPONSE_MAX_HZ are left out.
pub fn parse_response(bytes: &[u8]) -> Result<ResponseFile, ResponseError> {
    let text = decode_text(bytes).ok_or(ResponseError::Binary)?;
    // AutoEq / Equalizer APO
    let lower: Vec<String> = text.lines().map(|l| l.trim().trim_start_matches('\u{feff}').to_ascii_lowercase()).collect();
    let graphic = lower.iter().any(|l| l.starts_with("graphiceq:"));
    let parametric = lower.iter().any(|l| l.starts_with("filter") && l.contains(" fc "));
    if graphic || parametric {
        if let Ok(spec) = crate::headphone::parse_autoeq(&text) {
            let (lo, hi) = match (spec.filters.is_empty(), spec.graphic.first(), spec.graphic.last()) {
                (true, Some(a), Some(b)) => (a.0.max(RESPONSE_MIN_HZ), b.0.min(RESPONSE_MAX_HZ)),
                _ => (10.0, RESPONSE_MAX_HZ),
            };
            if hi > lo {
                let steps = ((hi / lo).log2() / RESPONSE_STEP_OCT).ceil() as usize;
                let pairs: Vec<(f64, f64)> = (0..=steps)
                    .map(|k| {
                        let f = lo * (hi / lo).powf(k as f64 / steps as f64);
                        (f, 20.0 * eq_magnitude(&spec, 48000.0, f).max(1e-12).log10())
                    })
                    .collect();
                let points = finish(pairs, None)?;
                let (format, count) = if spec.filters.is_empty() {
                    (ResponseFormat::GraphicEq, spec.graphic.len())
                } else {
                    (ResponseFormat::ParametricEq, spec.filters.len() + spec.graphic.len())
                };
                return Ok(ResponseFile { points, format, pairs: count, skipped: 0, first_skipped: None, outside: 0 });
            }
        }
    }
    // a table
    let mut header: Vec<String> = Vec::new();
    let mut column: Option<usize> = None;
    let mut pairs: Vec<(f64, f64)> = Vec::new();
    let (mut skipped, mut first_skipped, mut outside) = (0usize, None, 0usize);
    let mut read = 0usize;
    for (n, raw) in text.lines().enumerate() {
        match classify(raw) {
            Line::Skip => {}
            Line::Text(fields) => {
                if column.is_none() {
                    header = fields;
                }
            }
            Line::Bad => {
                skipped += 1;
                if first_skipped.is_none() {
                    first_skipped = Some((n + 1, raw.trim().chars().take(60).collect()));
                }
            }
            Line::Values(v) => {
                let c = *column.get_or_insert_with(|| level_column(&header, v.len()));
                let (f, db) = (v[0], v.get(c).copied().unwrap_or(v[1]));
                read += 1;
                if (RESPONSE_MIN_HZ..=RESPONSE_MAX_HZ).contains(&f) && db.abs() <= 400.0 {
                    pairs.push((f, db));
                } else {
                    outside += 1;
                }
            }
        }
    }
    let points = finish(pairs, first_skipped.clone())?;
    Ok(ResponseFile { points, format: ResponseFormat::Table, pairs: read, skipped, first_skipped, outside })
}

/// Where a curve falls RESPONSE_LOW_DB below the mids: down from 300 Hz
/// (up from there if it is lower already); 20 Hz if it never does, within
/// 20 Hz ... 2 kHz.
pub fn response_low(points: &[(f64, f64)]) -> f64 {
    let cross = |a: (f64, f64), b: (f64, f64)| {
        let u = ((RESPONSE_LOW_DB - a.1) / (b.1 - a.1)).clamp(0.0, 1.0);
        (a.0.ln() + u * (b.0.ln() - a.0.ln())).exp()
    };
    let start = RESPONSE_REFERENCE.0;
    let at = (start, graphic_db(points, start));
    let split = points.partition_point(|p| p.0 < start);
    let found = if at.1 >= RESPONSE_LOW_DB {
        let mut prev = at;
        let mut found = None;
        for &p in points[..split].iter().rev() {
            if p.1 < RESPONSE_LOW_DB {
                found = Some(cross(p, prev));
                break;
            }
            prev = p;
        }
        found
    } else {
        let mut prev = at;
        let mut found = None;
        for &p in &points[split..] {
            if p.1 >= RESPONSE_LOW_DB {
                found = Some(cross(prev, p));
                break;
            }
            prev = p;
        }
        found
    };
    found.unwrap_or(20.0).clamp(20.0, 2000.0)
}

/// The largest lift of a curve between its lowest note and 10 kHz and its
/// deepest dip from an octave above the lowest note (below, the roll-off
/// would count as a dip): ((Hz, dB), (Hz, dB)).
pub fn response_extremes(points: &[(f64, f64)]) -> ((f64, f64), (f64, f64)) {
    let low = response_low(points);
    let pick = |from: f64, better: fn(f64, f64) -> bool| {
        points.iter().copied().filter(|p| p.0 >= from && p.0 <= 10000.0).fold(None, |best: Option<(f64, f64)>, p| match best {
            Some(b) if !better(p.1, b.1) => Some(b),
            _ => Some(p),
        })
    };
    let none = (1000.0, 0.0);
    (pick(low, |a, b| a > b).unwrap_or(none), pick(2.0 * low, |a, b| a < b).unwrap_or(none))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fft::{fft, C64};

    fn noise(seed: u32, len: usize, amp: f64) -> Vec<f32> {
        let mut s = seed;
        (0..len)
            .map(|_| {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                ((s as f64 / 4294967296.0 - 0.5) * amp) as f32
            })
            .collect()
    }

    /// Energy (dB) of the band lo..hi Hz of a signal.
    fn band_db(x: &[f32], lo: f64, hi: f64) -> f64 {
        let n = 1 << 15;
        let mut e = 0.0f64;
        for start in (0..x.len().saturating_sub(n)).step_by(n) {
            let mut buf: Vec<C64> = x[start..start + n].iter().map(|&v| C64::new(v as f64, 0.0)).collect();
            fft(&mut buf, false);
            for (k, c) in buf.iter().enumerate().take(n / 2) {
                let f = k as f64 * 48000.0 / n as f64;
                if f >= lo && f < hi {
                    e += c.norm_sqr();
                }
            }
        }
        10.0 * e.max(1e-30).log10()
    }

    fn stereo_noise() -> AudioBuffer {
        AudioBuffer { sample_rate: 48000, channels: vec![noise(1, 48000 * 3, 0.5), noise(2, 48000 * 3, 0.5)] }
    }

    #[test]
    fn devices_use_the_list_values() {
        for d in &DEVICES {
            let s = d.speaker.clone();
            assert!(LOWS.contains(&s.low_hz) && BOOSTS.contains(&s.bass_boost_db) && HIGHS.contains(&s.high_hz), "{}", d.key);
            assert!(s.response.is_none());
            assert_eq!(parse(d.key), Ok(s));
        }
        let s = parse("70, 6, 15000, present, slight, normal, mono, forward").unwrap();
        assert_eq!(s, DEVICES[0].speaker);
        assert!(parse("70,6,15000,present").is_err());
        assert!(parse("70,6,15000,loud,slight,normal,mono,forward").is_err());
    }

    /// The telephone keeps the speech band only; the level stays.
    #[test]
    fn telephone_band() {
        let input = stereo_noise();
        let out = process(&input, &find_device("telephone").unwrap());
        assert_eq!(out.num_channels(), 1);
        assert_eq!(out.len(), input.len());
        let x = &out.channels[0];
        let mid = band_db(x, 800.0, 1600.0);
        // (per Hz: the bands have other widths)
        let per_hz = |db: f64, width: f64| db - 10.0 * width.log10();
        assert!(per_hz(band_db(x, 60.0, 120.0), 60.0) < per_hz(mid, 800.0) - 30.0);
        assert!(per_hz(band_db(x, 8000.0, 12000.0), 4000.0) < per_hz(mid, 800.0) - 30.0);
        let before = measure_integrated_loudness(&input);
        let after = measure_integrated_loudness(&out) + 10.0 * 2f64.log10();
        assert!((before - after).abs() < 0.5, "{before} {after}");
    }

    /// Mono, narrow and full stereo.
    #[test]
    fn channels_follow_the_device() {
        let input = stereo_noise();
        let base = find_device("studio-monitor").unwrap();
        assert_eq!(process(&input, &base).num_channels(), 2);
        let side = |b: &AudioBuffer| b.channels[0].iter().zip(&b.channels[1]).map(|(l, r)| ((l - r) as f64).powi(2)).sum::<f64>();
        let mid = |b: &AudioBuffer| b.channels[0].iter().zip(&b.channels[1]).map(|(l, r)| ((l + r) as f64).powi(2)).sum::<f64>();
        let wide = process(&input, &base);
        let narrow = process(&input, &Speaker { channels: Channels::Narrow, ..base.clone() });
        let r_wide = side(&wide) / mid(&wide);
        let r_narrow = side(&narrow) / mid(&narrow);
        assert!(r_narrow < r_wide * 0.2, "{r_wide} {r_narrow}");
        assert_eq!(process(&input, &Speaker { channels: Channels::Mono, ..base }).num_channels(), 1);
    }

    /// Played louder, the device compresses: the loud parts come closer to
    /// the quiet ones.
    #[test]
    fn louder_compresses() {
        // noise bursts 1 s long, alternately loud and 20 dB quieter (the
        // compressor's release has passed after half a second)
        const BURST: usize = 48000;
        let quiet_part = 0.1;
        let mut x = noise(7, BURST * 8, 0.8);
        for (n, v) in x.iter_mut().enumerate() {
            if (n / BURST) % 2 == 1 {
                *v *= quiet_part;
            }
        }
        let input = AudioBuffer { sample_rate: 48000, channels: vec![x] };
        let spread = |b: &AudioBuffer| {
            let c = &b.channels[0];
            let rms = |part: usize| {
                let e: f64 = (0..c.len() / BURST)
                    .filter(|k| k % 2 == part)
                    .flat_map(|k| &c[k * BURST + BURST / 2..(k + 1) * BURST])
                    .map(|&v| v as f64 * v as f64)
                    .sum();
                e.sqrt()
            };
            20.0 * (rms(0) / rms(1)).log10()
        };
        let base = find_device("bluetooth-small").unwrap();
        let clean = spread(&process(&input, &Speaker { volume: Volume::Quiet, ..base.clone() }));
        let hard = spread(&process(&input, &Speaker { volume: Volume::Max, ..base }));
        assert!((clean - 20.0).abs() < 1.0, "{clean}");
        assert!(hard < clean - 4.0, "quiet {clean} max {hard}");
    }

    /// Soft clipping: below the ceiling (nearly) unchanged, no delay.
    #[test]
    fn soft_clip_is_aligned() {
        let x: Vec<f32> = (0..4800).map(|n| (0.1 * (2.0 * PI * 440.0 * n as f64 / 48000.0).sin()) as f32).collect();
        let y = soft_clip(&x, 1.0);
        for (a, b) in x.iter().zip(&y).skip(100).take(4500) {
            assert!((a - b).abs() < 2e-3, "{a} {b}");
        }
    }

    /// Radiation: the room hears a beaming device duller, the bass alike.
    #[test]
    fn radiation_darkens_the_room() {
        let base = find_device("smartphone").unwrap();
        assert!(Speaker { radiation: Radiation::Around, ..base.clone() }.room_filter(48000).is_none());
        let fir = base.room_filter(48000).unwrap();
        let x = noise(3, 48000 * 2, 0.5);
        let y = filtered(&x, &fir);
        let drop = |lo: f64, hi: f64| band_db(&y, lo, hi) - band_db(&x, lo, hi);
        assert!(drop(100.0, 300.0).abs() < 1.0, "{}", drop(100.0, 300.0));
        assert!(drop(6000.0, 12000.0) < -6.0, "{}", drop(6000.0, 12000.0));
    }

    /// REW's text export: comment lines with "*", three columns, absolute
    /// SPL; averaged to 1/24 octave, relative to the mids.
    #[test]
    fn reads_rew_export() {
        let mut text = String::from(
            "* Measurement data measured by REW V5.31\n* Source: Box\n* Format: 1/48 octave smoothing\n*\n* Freq(Hz) SPL(dB) Phase(degrees)\n",
        );
        // a 4th-order high-pass at 80 Hz, 85 dB in the mids
        let hp = EqSpec { filters: fourth_order(EqKind::HighPass, 80.0).to_vec(), graphic: Vec::new() };
        let (mut f, mut n) = (10.0f64, 0usize);
        while f <= 24000.0 {
            let db = 85.0 + 20.0 * eq_magnitude(&hp, 48000.0, f).log10();
            text += &format!("{f:.6} {db:.3} -45.000\n");
            f *= 2f64.powf(1.0 / 48.0);
            n += 1;
        }
        let r = parse_response(text.as_bytes()).unwrap();
        assert_eq!(r.format, ResponseFormat::Table);
        assert_eq!((r.pairs, r.skipped, r.outside), (n, 0, 0));
        assert!(r.points.len() < n * 2 / 3 && r.points.len() > n / 3, "{} of {n}", r.points.len());
        assert!(graphic_db(&r.points, 1000.0).abs() < 0.3);
        assert!((graphic_db(&r.points, 80.0) + 3.0).abs() < 0.5, "{}", graphic_db(&r.points, 80.0));
        // the high-pass's -6 dB point: 0.872 * 80 Hz
        let low = response_low(&r.points);
        assert!((low - 69.8).abs() < 2.0, "{low}");
        assert_eq!(clean_response(&r.points).as_ref(), Some(&r.points));
    }

    /// German spreadsheets (semicolons or tabs, decimal commas), commas
    /// with blanks, units, AutoEq's measurement CSV (frequency, raw, ...),
    /// a header that names the level column.
    #[test]
    fn reads_tables() {
        let de = "Frequenz;Pegel\n20;-12,5\n100;-3\n1000;0\n10000;2,5\n20000;-6\n";
        let r = parse_response(de.as_bytes()).unwrap();
        assert_eq!((r.pairs, r.points.len()), (5, 5));
        assert!((r.points[0].1 - r.points[2].1 + 12.5).abs() < 0.011);
        let tab = "20\t-12,5\n100\t-3\n1000\t0\n10000\t2,5\n";
        assert_eq!(parse_response(tab.as_bytes()).unwrap().points.len(), 4);
        let csv = "20, -12.5\n100,-3\n1 kHz, 0 dB\n10kHz,2.5\n";
        let r = parse_response(csv.as_bytes()).unwrap();
        assert_eq!(r.points.iter().map(|p| p.0).collect::<Vec<_>>(), vec![20.0, 100.0, 1000.0, 10000.0]);
        let autoeq = "frequency,raw,error,smoothed\n20.00,6.24,1.0,5.0\n200.00,1.0,0.5,1.2\n2000.00,0.0,0.1,0.1\n20000.00,-8.0,3.0,-7.0\n";
        let r = parse_response(autoeq.as_bytes()).unwrap();
        assert!((r.points[0].1 - r.points[2].1 - 6.24).abs() < 0.011);
        let third = "Frequency [Hz]  Phase [deg]  SPL [dB]\n20 -10 70\n200 -5 80\n2000 0 82\n20000 10 76\n";
        let r = parse_response(third.as_bytes()).unwrap();
        assert!((r.points[2].1 - r.points[0].1 - 12.0).abs() < 0.011);
    }

    /// AutoEq / Equalizer APO files: their filters' response.
    #[test]
    fn reads_autoeq_files() {
        let g = parse_response(b"GraphicEQ: 20 -6; 100 0; 1000 0; 10000 3; 20000 -10").unwrap();
        assert_eq!((g.format, g.pairs), (ResponseFormat::GraphicEq, 5));
        let lift = graphic_db(&g.points, 10000.0) - graphic_db(&g.points, 500.0);
        assert!((lift - 3.0).abs() < 0.2, "{lift}");
        let p = parse_response(b"Preamp: -6 dB\nFilter 1: ON PK Fc 1000 Hz Gain 6 dB Q 1.0\nFilter 2: ON HSC Fc 8000 Hz Gain -6 dB Q 0.7\n")
            .unwrap();
        assert_eq!((p.format, p.pairs), (ResponseFormat::ParametricEq, 2));
        let peak = graphic_db(&p.points, 1000.0) - graphic_db(&p.points, 100.0);
        assert!((peak - 6.0).abs() < 0.5, "{peak}");
    }

    /// UTF-16 (Windows "Unicode text"), with and without BOM.
    #[test]
    fn reads_utf16() {
        let text = "Freq;dB\r\n20;-10\r\n200;0\r\n2000;0\r\n20000;-3\r\n";
        let bare: Vec<u8> = text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let mut le = vec![0xFF, 0xFE];
        le.extend(&bare);
        assert_eq!(parse_response(&le).unwrap().points.len(), 4);
        assert_eq!(parse_response(&bare).unwrap().points.len(), 4);
    }

    /// Clear refusals: no text, no pairs, too few, too narrow - with the
    /// first unreadable line.
    #[test]
    fn refuses_what_is_no_curve() {
        let mut wav = b"RIFF\x24\x00\x00\x00WAVEfmt ".to_vec();
        wav.extend((0..2000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8));
        assert_eq!(parse_response(&wav), Err(ResponseError::Binary));
        assert_eq!(parse_response(b""), Err(ResponseError::Empty(None)));
        assert_eq!(parse_response(b"Hallo\nWelt\n"), Err(ResponseError::Empty(None)));
        assert_eq!(parse_response(b"Frequenz dB\n1000\n"), Err(ResponseError::Empty(Some((2, "1000".into())))));
        assert_eq!(parse_response(b"100 0\n1000 0\n"), Err(ResponseError::TooFew(2, None)));
        assert_eq!(parse_response(b"100 0\n120 1\n150 0\n"), Err(ResponseError::Narrow(100.0, 150.0)));
        // values outside 1 Hz ... 24 kHz are left out, unreadable lines counted
        let r = parse_response(b"0 5\n20 0\n200 0\n2000 abc\n20000 0\n96000 3\n").unwrap();
        assert_eq!((r.pairs, r.outside, r.skipped), (5, 2, 1));
        assert_eq!(r.first_skipped, Some((4, "2000 abc".to_string())));
    }

    /// What the settings file keeps; the lowest note of a curve that is low
    /// at 300 Hz already (a smartphone).
    #[test]
    fn clean_response_keeps_what_it_returns() {
        let r = clean_response(&[(1000.0, 99.0), (20.0, f64::NAN), (100.0, -3.0), (100.0, 5.0), (30000.0, 0.0), (10.0, -70.0)]).unwrap();
        assert_eq!(r, vec![(10.0, -60.0), (100.0, -3.0), (1000.0, 30.0)]);
        assert_eq!(clean_response(&r), Some(r.clone()));
        assert_eq!(clean_response(&[(100.0, 0.0), (150.0, 0.0), (190.0, 0.0)]), None);
        let phone = [(100.0, -30.0), (300.0, -20.0), (600.0, -2.0), (1000.0, 0.0), (5000.0, 0.0)];
        assert!((response_low(&phone) - 514.0).abs() < 2.0, "{}", response_low(&phone));
        let s = Speaker::from_response(phone.to_vec());
        assert_eq!((s.volume, s.channels, s.radiation), (Volume::Quiet, Channels::Mono, Radiation::Forward));
        assert!((s.low() - response_low(&phone)).abs() < 1e-12);
        // the bass lift just above the lowest note counts, its roll-off is no dip
        let boom = [(20.0, -30.0), (40.0, -8.0), (80.0, 6.0), (200.0, 1.0), (1000.0, 0.0), (2500.0, -3.0), (5000.0, 0.0), (16000.0, -10.0)];
        assert!((response_low(&boom) - 44.1).abs() < 0.2, "{}", response_low(&boom));
        assert_eq!(response_extremes(&boom), ((80.0, 6.0), (2500.0, -3.0)));
    }

    /// A device from a curve plays the curve (clean: exactly; the level is
    /// the original's); a flat curve leaves the sound as it is.
    #[test]
    fn curve_device_follows_the_curve() {
        let input = stereo_noise();
        let flat = Speaker {
            channels: Channels::Stereo,
            radiation: Radiation::Around,
            ..Speaker::from_response(vec![(20.0, 0.0), (1000.0, 0.0), (20000.0, 0.0)])
        };
        let out = process(&input, &flat);
        assert_eq!(out.num_channels(), 2);
        for (lo, hi) in [(60.0, 120.0), (500.0, 1000.0), (4000.0, 8000.0), (10000.0, 15000.0)] {
            let d = band_db(&out.channels[0], lo, hi) - band_db(&input.channels[0], lo, hi);
            assert!(d.abs() < 0.5, "flat {lo}-{hi} Hz: {d}");
        }
        let curve = vec![(20.0, -30.0), (50.0, -20.0), (100.0, 0.0), (1000.0, 0.0), (2000.0, 10.0), (4000.0, 0.0), (20000.0, 0.0)];
        let dev = Speaker { channels: Channels::Stereo, ..Speaker::from_response(curve) };
        let out = process(&input, &dev);
        let gain = |lo: f64, hi: f64| band_db(&out.channels[0], lo, hi) - band_db(&input.channels[0], lo, hi);
        let mid = gain(700.0, 1000.0);
        assert!((gain(1900.0, 2100.0) - mid - 9.6).abs() < 1.0, "bump {}", gain(1900.0, 2100.0) - mid);
        assert!((gain(45.0, 55.0) - mid + 19.3).abs() < 2.0, "bass {}", gain(45.0, 55.0) - mid);
        assert!((gain(8000.0, 12000.0) - mid).abs() < 1.0, "treble {}", gain(8000.0, 12000.0) - mid);
        // the loudness stays
        let before = measure_integrated_loudness(&input);
        let after = measure_integrated_loudness(&out);
        assert!((before - after).abs() < 0.5, "{before} {after}");
    }
}
