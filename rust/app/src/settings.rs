//! The settings file: %APPDATA%\3D Audio Mixer\settings.json, or - in the
//! portable version - settings.json next to the program. It is meant to be
//! edited by hand too: unknown or invalid entries are reported and replaced
//! by defaults, a file that isn't JSON at all is backed up first.

use crate::i18n::{self, Lang};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const FILE_NAME: &str = "settings.json";

/// Options of one HRTF profile (see engine::profile::ProfileSettings).
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct HrtfOptions {
    pub height_correction: bool,
    pub front_back: f64,
    /// Diffuse-field equalization; missing = the profile's default (on,
    /// off for Standard).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diffuse_field: Option<bool>,
}

impl HrtfOptions {
    /// The engine's options for profile `id`.
    pub fn engine(&self, id: &str) -> engine::profile::ProfileSettings {
        engine::profile::ProfileSettings {
            height_correction: self.height_correction,
            front_back: self.front_back,
            diffuse_field: self.diffuse_field.unwrap_or(engine::profile::ProfileSettings::default_for(id).diffuse_field),
        }
    }
}

/// One point of an own path (engine::path::Waypoint).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PathPoint {
    /// Direction in degrees: 0 front, 90 right, 180 back, 270 left.
    pub angle: f64,
    /// Horizontal distance in meters.
    pub distance: f64,
    /// Height in meters relative to the ears.
    pub height: f64,
    /// Way from the previous point: shortest, cw, ccw or straight.
    pub route: String,
    /// Seconds after the start (only in paths recorded live; then every
    /// point has one).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<f64>,
    /// In the middle of the head ("like mono"; angle, distance and height
    /// don't apply).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub centre: bool,
}

impl Default for PathPoint {
    fn default() -> Self {
        PathPoint { angle: 0.0, distance: 1.5, height: 0.0, route: "shortest".into(), time: None, centre: false }
    }
}

impl UserPath {
    /// Recorded live: every point has a time.
    pub fn is_recorded(&self) -> bool {
        is_recorded(&self.points)
    }

    /// Moves points inside the body below the head out of it (since 1.10.0
    /// no source may go there: the middle below the ears to ear level, a
    /// point close to the axis below the ears to ear level or beside the
    /// body, see engine::path::Waypoint::outside_body); true if any moved.
    pub fn leave_body(&mut self) -> bool {
        let mut moved = false;
        for q in &mut self.points {
            let w = engine::path::Waypoint {
                angle_deg: q.angle,
                distance: q.distance,
                height: q.height,
                route: engine::path::Route::Shortest,
                time: None,
                centre: q.centre,
            };
            let (w, m) = w.outside_body();
            if m {
                q.distance = w.distance;
                q.height = w.height;
                moved = true;
            }
        }
        moved
    }
}

impl Settings {
    /// UserPath::leave_body for every own path; the names of those changed.
    pub fn paths_out_of_body(&mut self) -> Vec<String> {
        self.user_paths.iter_mut().filter_map(|p| p.leave_body().then(|| p.name.clone())).collect()
    }
}

pub fn is_recorded(points: &[PathPoint]) -> bool {
    points.len() >= 2 && points.iter().all(|p| p.time.is_some())
}

/// Own headphone correction imported from an AutoEq file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserHeadphone {
    pub name: String,
    /// The AutoEq file's text (ParametricEQ or GraphicEQ).
    pub eq: String,
}

/// Strengths of the automatic sound optimization (engine::tone::AutoTone).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoToneSettings {
    /// Balance of the audio file (0 = off ... 1 = full).
    pub file: f64,
    /// Sound of the reverb adapted to the room (0 ... 1).
    pub room: f64,
    /// Reverb quieter while the source plays (0 ... 1).
    pub clarity: f64,
    /// Loudness evened out, quiet passages lifted (0 ... 1).
    pub dynamics: f64,
    /// Tone colour: dB per octave around 1 kHz (-1.2 very warm ... +1.2 very bright).
    pub character: f64,
    /// The file is speech (audio book, podcast) instead of music.
    pub speech: bool,
}

impl Default for AutoToneSettings {
    fn default() -> Self {
        // = the preset "Ausgewogen"
        AutoToneSettings { file: 0.6, room: 0.6, clarity: 0.5, dynamics: 0.2, character: 0.0, speech: false }
    }
}

impl AutoToneSettings {
    pub fn engine(&self) -> engine::tone::AutoTone {
        engine::tone::AutoTone {
            file: self.file,
            room: self.room,
            clarity: self.clarity,
            dynamics: self.dynamics,
            character: self.character,
            speech: self.speech,
        }
    }

    fn sanitize(&mut self) {
        let unit = |v: f64| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        self.file = unit(self.file);
        self.room = unit(self.room);
        self.clarity = unit(self.clarity);
        self.dynamics = unit(self.dynamics);
        self.character = if self.character.is_finite() { self.character.clamp(-2.0, 2.0) } else { 0.0 };
    }
}

/// The loudspeaker emulation (engine::speaker): the traits of the device,
/// with the keys of engine::speaker (the default: the small Bluetooth box).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpeakerSettings {
    /// Lowest note (Hz).
    pub low_hz: f64,
    /// Bass boost of the device (dB).
    pub bass_boost_db: f64,
    /// Highest note (Hz).
    pub high_hz: f64,
    /// Tone colour: neutral, present, mid, hollow, dull, bright.
    pub character: String,
    /// Housing: calm, slight, strong.
    pub body: String,
    /// How loud the device plays: quiet, normal, loud, max.
    pub volume: String,
    /// mono, narrow, stereo.
    pub channels: String,
    /// Radiation into the room: around, forward, beam.
    pub radiation: String,
    /// A loaded frequency response instead of the traits above (1.11.0):
    /// [Hz, dB relative to the mids] pairs, frequencies rising; empty = the
    /// traits.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub response: Vec<[f64; 2]>,
}

impl Default for SpeakerSettings {
    fn default() -> Self {
        SpeakerSettings::from_engine(&engine::speaker::DEVICES[0].speaker)
    }
}

impl SpeakerSettings {
    pub fn from_engine(s: &engine::speaker::Speaker) -> SpeakerSettings {
        SpeakerSettings {
            low_hz: s.low_hz,
            bass_boost_db: s.bass_boost_db,
            high_hz: s.high_hz,
            character: s.character.key().into(),
            body: s.body.key().into(),
            volume: s.volume.key().into(),
            channels: s.channels.key().into(),
            radiation: s.radiation.key().into(),
            response: s.response.as_ref().map(|r| r.iter().map(|&(f, db)| [f, db]).collect()).unwrap_or_default(),
        }
    }

    /// The engine's device (an unknown key: the default's).
    pub fn engine(&self) -> engine::speaker::Speaker {
        use engine::speaker::{Body, Channels, Character, Radiation, Speaker, Volume};
        let d = &engine::speaker::DEVICES[0].speaker;
        Speaker {
            low_hz: self.low_hz,
            bass_boost_db: self.bass_boost_db,
            high_hz: self.high_hz,
            character: Character::from_key(&self.character).unwrap_or(d.character),
            body: Body::from_key(&self.body).unwrap_or(d.body),
            volume: Volume::from_key(&self.volume).unwrap_or(d.volume),
            channels: Channels::from_key(&self.channels).unwrap_or(d.channels),
            radiation: Radiation::from_key(&self.radiation).unwrap_or(d.radiation),
            response: (!self.response.is_empty())
                .then(|| std::sync::Arc::new(self.response.iter().map(|p| (p[0], p[1])).collect())),
        }
    }

    fn sanitize(&mut self) {
        let d = &engine::speaker::DEVICES[0].speaker;
        let clamp = |v: f64, lo: f64, hi: f64, default: f64| if v.is_finite() { v.clamp(lo, hi) } else { default };
        self.low_hz = clamp(self.low_hz, 20.0, 2000.0, d.low_hz);
        self.bass_boost_db = clamp(self.bass_boost_db, 0.0, 12.0, d.bass_boost_db);
        self.high_hz = clamp(self.high_hz, 1000.0, 24000.0, d.high_hz);
        // a curve the program can't use is dropped (the traits apply)
        let points: Vec<(f64, f64)> = self.response.iter().map(|p| (p[0], p[1])).collect();
        self.response = engine::speaker::clean_response(&points)
            .map(|c| c.iter().map(|&(f, db)| [f, db]).collect())
            .unwrap_or_default();
        // unknown keys become the default's
        *self = SpeakerSettings::from_engine(&self.engine());
    }
}

/// An own device of the loudspeaker emulation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserSpeaker {
    pub name: String,
    #[serde(flatten)]
    pub speaker: SpeakerSettings,
}

/// Bands of the equalizer (Hz, engine::tone::EQ_BANDS).
pub const EQ_BAND_COUNT: usize = engine::tone::EQ_BANDS.len();

/// An own equalizer preset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserEqPreset {
    pub name: String,
    /// dB per band, 31 Hz ... 16 kHz.
    pub gains: Vec<f64>,
}

impl Default for UserEqPreset {
    fn default() -> Self {
        UserEqPreset { name: String::new(), gains: vec![0.0; EQ_BAND_COUNT] }
    }
}

/// An own preset of the sound optimization.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserAutoTone {
    pub name: String,
    #[serde(flatten)]
    pub tone: AutoToneSettings,
}

/// Equalizer gains as the menus offer them: 10 values, -12 ... +12 dB.
pub fn fit_eq_gains(gains: &mut Vec<f64>) {
    gains.resize(EQ_BAND_COUNT, 0.0);
    for g in gains.iter_mut() {
        let limit = engine::tone::EQ_LIMIT_DB;
        *g = if g.is_finite() { g.clamp(-limit, limit) } else { 0.0 };
    }
}

/// Output formats of the save list: files for headphones, then the
/// loudspeaker and Ambisonics layouts (engine::speakers::Layout keys).
pub const FORMATS: [&str; 8] = ["wav", "mp3", "ogg", "5.1", "7.1", "7.1.4", "foa", "hoa3"];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserPath {
    pub name: String,
    pub points: Vec<PathPoint>,
}

/// An own room (engine::presets::CustomRoom).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserRoom {
    pub name: String,
    /// Meters: left to right, front to back, floor to ceiling.
    pub width: f64,
    pub length: f64,
    pub height: f64,
    /// Wanted reverb time in seconds.
    pub reverb_time: f64,
    /// Brightness of the walls: frequency (Hz) above which they absorb.
    pub brightness_hz: f64,
    /// Wall surface: 0 smooth ... 1 very rugged.
    pub scatter: f64,
}

impl Default for UserRoom {
    fn default() -> Self {
        UserRoom {
            name: String::new(),
            width: 8.0,
            length: 12.0,
            height: 4.0,
            reverb_time: 1.5,
            brightness_hz: 7000.0,
            scatter: 0.5,
        }
    }
}

impl UserRoom {
    pub fn custom_room(&self) -> engine::presets::CustomRoom {
        engine::presets::CustomRoom {
            width: self.width,
            length: self.length,
            height: self.height,
            rt60: self.reverb_time,
            hf_hz: self.brightness_hz,
            scatter: self.scatter,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Explanation at the top of the file (written in the program's language).
    #[serde(rename = "_info", skip_deserializing)]
    pub info: String,
    /// Language code (de, en, fr, ...); empty or "auto" = Windows language.
    pub lang: Option<String>,
    pub hrtf_profile: String,
    pub hrtf_options: HashMap<String, HrtfOptions>,
    /// Headphone correction (engine::headphone key, empty = off).
    pub headphone: String,
    /// Movement shape (engine::path::Shape::key).
    pub shape: String,
    /// Direction for fixed / approach: 0 = front, 90 = right.
    pub angle: f64,
    /// Fixed position in the middle of the head ("like mono"; then angle,
    /// distance and height don't apply).
    pub centre: bool,
    pub clockwise: bool,
    pub speed: f64,
    pub distance: f64,
    pub height: f64,
    /// Own path shape: "ex:<example key>" or "own:<name>".
    pub path: String,
    /// Duration of the own path in seconds, 0 = as long as the audio.
    pub path_duration: f64,
    /// What happens after the duration: stay, repeat or pingpong.
    pub path_after: String,
    pub reverb_enabled: bool,
    /// Room preset key, or "own:<name>" for an own room.
    pub reverb_preset: String,
    /// Doppler effect: share of the physical pitch change (0 ... 1).
    pub doppler: f64,
    /// Reverb strength in dB (reflections and late reverb).
    pub reverb_gain_db: f64,
    /// Equalizer on (eq_gains: dB of the bands 31 Hz ... 16 kHz).
    pub eq_enabled: bool,
    pub eq_gains: Vec<f64>,
    /// Automatic sound optimization on (strengths in auto_tone).
    pub auto_tone_enabled: bool,
    pub auto_tone: AutoToneSettings,
    /// Loudspeaker emulation on (the device's traits in speaker).
    pub speaker_enabled: bool,
    pub speaker: SpeakerSettings,
    pub mono_downmix: bool,
    pub format: String,
    /// Loudspeaker formats: play the loudspeaker mix over virtual
    /// loudspeakers instead of the headphone mix.
    pub speaker_preview: bool,
    /// Head tracking: UDP port of the OpenTrack data (on this computer).
    pub tracking_port: u16,
    /// Head tracking: turn the yaw the other way round.
    pub tracking_invert: bool,
    /// Head tracking with the webcam: name of the chosen camera ("" = the
    /// first). The webcam itself is never switched on at start.
    pub webcam_camera: String,
    /// Moving the source in real time: speed while a key is held (m/s).
    pub control_speed: f64,
    pub last_dir: Option<String>,
    /// Target folder of the batch processing ("" = next to every file).
    pub batch_dir: String,
    /// Look for a new version when the program starts (feature "update").
    #[cfg(feature = "update")]
    pub update_check: bool,
    /// Where the update information lies (https address of the JSON
    /// manifest, see ui/update.rs); "" = the one built in.
    #[cfg(feature = "update")]
    pub update_url: String,
    /// Own headphone corrections (AutoEq); "headphone" = "own:<name>".
    pub user_headphones: Vec<UserHeadphone>,
    /// The user's own presets (all 3D and room settings under a name).
    pub user_presets: Vec<UserPreset>,
    pub user_paths: Vec<UserPath>,
    pub user_rooms: Vec<UserRoom>,
    pub user_eq_presets: Vec<UserEqPreset>,
    pub user_auto_tone_presets: Vec<UserAutoTone>,
    pub user_speaker_presets: Vec<UserSpeaker>,
}

/// An own preset: everything that shapes the sound of a mix.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct UserPreset {
    pub name: String,
    pub shape: String,
    pub angle: f64,
    pub centre: bool,
    pub clockwise: bool,
    pub speed: f64,
    pub distance: f64,
    pub height: f64,
    pub path: String,
    pub path_duration: f64,
    pub path_after: String,
    pub reverb_enabled: bool,
    pub reverb_preset: String,
    pub doppler: f64,
    pub reverb_gain_db: f64,
    pub mono_downmix: bool,
    pub hrtf_profile: String,
    pub hrtf_options: Option<HrtfOptions>,
}

impl Default for UserPreset {
    fn default() -> Self {
        UserPreset::from_settings(String::new(), &Settings::default())
    }
}

impl UserPreset {
    pub fn from_settings(name: String, s: &Settings) -> UserPreset {
        UserPreset {
            name,
            shape: s.shape.clone(),
            angle: s.angle,
            centre: s.centre,
            clockwise: s.clockwise,
            speed: s.speed,
            distance: s.distance,
            height: s.height,
            path: s.path.clone(),
            path_duration: s.path_duration,
            path_after: s.path_after.clone(),
            reverb_enabled: s.reverb_enabled,
            reverb_preset: s.reverb_preset.clone(),
            doppler: s.doppler,
            reverb_gain_db: s.reverb_gain_db,
            mono_downmix: s.mono_downmix,
            hrtf_profile: s.hrtf_profile.clone(),
            hrtf_options: s.hrtf_options.get(&s.hrtf_profile).copied(),
        }
    }

    /// Writes the preset into the settings (the profile only if it exists).
    pub fn apply(&self, s: &mut Settings, profile_exists: bool) {
        s.shape = self.shape.clone();
        s.angle = self.angle;
        s.centre = self.centre;
        s.clockwise = self.clockwise;
        s.speed = self.speed;
        s.distance = self.distance;
        s.height = self.height;
        s.path = self.path.clone();
        s.path_duration = self.path_duration;
        s.path_after = self.path_after.clone();
        s.reverb_enabled = self.reverb_enabled;
        s.reverb_preset = self.reverb_preset.clone();
        s.doppler = self.doppler;
        s.reverb_gain_db = self.reverb_gain_db;
        s.mono_downmix = self.mono_downmix;
        if profile_exists {
            s.hrtf_profile = self.hrtf_profile.clone();
            if let Some(o) = self.hrtf_options {
                s.hrtf_options.insert(self.hrtf_profile.clone(), o);
            }
        }
        s.sanitize();
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            info: String::new(),
            lang: None,
            hrtf_profile: engine::profile::STANDARD_ID.into(),
            hrtf_options: HashMap::new(),
            headphone: String::new(),
            shape: "circle".into(),
            angle: 0.0,
            centre: false,
            clockwise: true,
            speed: 10.0,
            distance: 1.0,
            height: 0.0,
            path: "ex:l-r".into(),
            path_duration: 0.0,
            path_after: "stay".into(),
            reverb_enabled: false,
            reverb_preset: "wohnzimmer".into(),
            doppler: engine::path::DOPPLER_AMOUNT,
            reverb_gain_db: 0.0,
            eq_enabled: false,
            eq_gains: vec![0.0; EQ_BAND_COUNT],
            auto_tone_enabled: false,
            auto_tone: AutoToneSettings::default(),
            speaker_enabled: false,
            speaker: SpeakerSettings::default(),
            mono_downmix: false,
            format: "wav".into(),
            speaker_preview: false,
            tracking_port: crate::tracking::DEFAULT_PORT,
            tracking_invert: false,
            webcam_camera: String::new(),
            control_speed: 1.0,
            last_dir: None,
            batch_dir: String::new(),
            #[cfg(feature = "update")]
            update_check: false,
            #[cfg(feature = "update")]
            update_url: String::new(),
            user_headphones: Vec::new(),
            user_presets: Vec::new(),
            user_paths: Vec::new(),
            user_rooms: Vec::new(),
            user_eq_presets: Vec::new(),
            user_auto_tone_presets: Vec::new(),
            user_speaker_presets: Vec::new(),
        }
    }
}

/// Limits of hand-edited numbers (the menus only offer values inside them).
pub const MAX_PATH_POINTS: usize = 32;
/// Points of a path recorded live (after simplification).
pub const MAX_RECORDED_POINTS: usize = 5000;

impl Settings {
    /// The language: the chosen one, or the Windows language.
    pub fn language(&self) -> Lang {
        self.lang.as_deref().filter(|c| !c.is_empty() && *c != "auto").and_then(Lang::from_code).unwrap_or_else(Lang::system)
    }

    /// Equalizer and sound optimization for the mix (both off: nothing).
    pub fn tone(&self) -> engine::tone::ToneSettings {
        let mut eq = [0.0; EQ_BAND_COUNT];
        for (e, g) in eq.iter_mut().zip(&self.eq_gains) {
            *e = *g;
        }
        engine::tone::ToneSettings {
            eq: (self.eq_enabled && eq.iter().any(|g| g.abs() > 1e-9)).then_some(eq),
            auto: self.auto_tone_enabled.then(|| self.auto_tone.engine()),
        }
    }

    /// The loudspeaker emulation for the mix (off: None).
    pub fn speaker(&self) -> Option<engine::speaker::Speaker> {
        self.speaker_enabled.then(|| self.speaker.engine())
    }

    /// Keeps hand-edited values in a range the program can handle.
    pub fn sanitize(&mut self) {
        let clamp = |v: f64, lo: f64, hi: f64, default: f64| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                default
            }
        };
        self.angle = clamp(self.angle, -360.0, 720.0, 0.0).rem_euclid(360.0);
        self.speed = clamp(self.speed, 0.5, 600.0, 10.0);
        self.distance = clamp(self.distance, 0.1, 100.0, 1.0);
        self.height = clamp(self.height, -20.0, 20.0, 0.0);
        // (-1 = as recorded)
        self.path_duration = clamp(self.path_duration, -1.0, 3600.0, 0.0);
        if self.path_duration < 0.0 {
            self.path_duration = if self.path_duration <= -0.5 { -1.0 } else { 0.0 };
        }
        if self.path_duration > 0.0 {
            self.path_duration = self.path_duration.max(engine::path::CUSTOM_MIN_DURATION);
        }
        if engine::path::AfterEnd::from_key(&self.path_after).is_none() {
            self.path_after = "stay".into();
        }
        self.doppler = clamp(self.doppler, 0.0, 1.0, engine::path::DOPPLER_AMOUNT);
        self.reverb_gain_db = clamp(self.reverb_gain_db, -24.0, 24.0, 0.0);
        for o in self.hrtf_options.values_mut() {
            // (the menu offers up to 1.25 = strong)
            o.front_back = clamp(o.front_back, 0.0, 2.0, 0.75);
        }
        if !FORMATS.contains(&self.format.as_str()) {
            self.format = "wav".into();
        }
        if self.tracking_port < 1024 {
            self.tracking_port = crate::tracking::DEFAULT_PORT;
        }
        self.control_speed = clamp(self.control_speed, 0.1, 10.0, 1.0);
        self.webcam_camera = self.webcam_camera.trim().chars().take(200).collect();
        for p in &mut self.user_paths {
            p.name = p.name.trim().to_string();
            if p.is_recorded() {
                p.points.truncate(MAX_RECORDED_POINTS);
                // times from 0, never going back
                let mut last = 0.0f64;
                for q in &mut p.points {
                    let v = clamp(q.time.unwrap_or(0.0), 0.0, 36000.0, 0.0).max(last);
                    q.time = Some(v);
                    last = v;
                }
            } else {
                p.points.truncate(MAX_PATH_POINTS);
                for q in &mut p.points {
                    q.time = None;
                }
            }
            for q in &mut p.points {
                q.angle = clamp(q.angle, -360.0, 720.0, 0.0).rem_euclid(360.0);
                q.distance = clamp(q.distance, 0.1, 100.0, 1.5);
                q.height = clamp(q.height, -20.0, 20.0, 0.0);
                if engine::path::Route::from_key(&q.route).is_none() {
                    q.route = "shortest".into();
                }
            }
        }
        self.user_paths.retain(|p| !p.name.is_empty() && !p.points.is_empty());
        for r in &mut self.user_rooms {
            r.name = r.name.trim().to_string();
            r.width = clamp(r.width, 1.0, 500.0, 8.0);
            r.length = clamp(r.length, 1.0, 500.0, 12.0);
            r.height = clamp(r.height, 1.0, 200.0, 4.0);
            r.reverb_time = clamp(r.reverb_time, 0.05, 20.0, 1.5);
            r.brightness_hz = clamp(r.brightness_hz, 500.0, 20000.0, 7000.0);
            r.scatter = clamp(r.scatter, 0.0, 1.0, 0.5);
        }
        self.user_rooms.retain(|r| !r.name.is_empty());
        for h in &mut self.user_headphones {
            h.name = h.name.trim().to_string();
        }
        self.user_headphones.retain(|h| !h.name.is_empty() && engine::headphone::parse_autoeq(&h.eq).is_ok());
        fit_eq_gains(&mut self.eq_gains);
        self.auto_tone.sanitize();
        for p in &mut self.user_eq_presets {
            p.name = p.name.trim().to_string();
            fit_eq_gains(&mut p.gains);
        }
        self.user_eq_presets.retain(|p| !p.name.is_empty());
        for p in &mut self.user_auto_tone_presets {
            p.name = p.name.trim().to_string();
            p.tone.sanitize();
        }
        self.user_auto_tone_presets.retain(|p| !p.name.is_empty());
        self.speaker.sanitize();
        for p in &mut self.user_speaker_presets {
            p.name = p.name.trim().to_string();
            p.speaker.sanitize();
        }
        self.user_speaker_presets.retain(|p| !p.name.is_empty());
        #[cfg(feature = "update")]
        {
            self.update_url = self.update_url.trim().to_string();
        }
    }
}

/// Folder of the program when it runs as the portable version (a
/// settings.json next to the program).
pub fn portable_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    dir.join(FILE_NAME).is_file().then(|| dir.to_path_buf())
}

pub fn path() -> Option<PathBuf> {
    // (for tests: a separate settings file)
    if let Some(p) = std::env::var_os("MIXER3D_SETTINGS") {
        return Some(PathBuf::from(p));
    }
    if let Some(dir) = portable_dir() {
        return Some(dir.join(FILE_NAME));
    }
    let base = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(base).join("3D Audio Mixer").join(FILE_NAME))
}

/// Something the user should be told after loading.
#[derive(Debug)]
pub enum LoadProblem {
    /// Not readable as JSON at all; the file was backed up.
    Syntax { error: String, backup: Option<PathBuf> },
    /// Some entries were invalid or unknown and use defaults now.
    Ignored { keys: Vec<String>, backup: Option<PathBuf> },
}

/// Copies a broken settings file to a free "settings.broken-N.json".
fn back_up(path: &Path) -> Option<PathBuf> {
    let dir = path.parent()?;
    let stem = path.file_stem()?.to_string_lossy().to_string();
    for n in 1..1000 {
        let target = dir.join(format!("{stem}.broken-{n}.json"));
        if !target.exists() {
            return std::fs::copy(path, &target).ok().map(|_| target);
        }
    }
    None
}

/// Reads the settings. Keeps every valid entry of a partly broken file.
pub fn load() -> (Settings, Option<LoadProblem>) {
    let Some(path) = path() else {
        return (Settings::default(), None);
    };
    let text = match std::fs::read(&path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => return (Settings::default(), None),
    };
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return (Settings::default(), None);
    }
    let value: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            let error = format!("{e}");
            let backup = back_up(&path);
            return (Settings::default(), Some(LoadProblem::Syntax { error, backup }));
        }
    };
    let (mut settings, keys) = merge(value);
    settings.sanitize();
    if keys.is_empty() {
        (settings, None)
    } else {
        let backup = back_up(&path);
        (settings, Some(LoadProblem::Ignored { keys, backup }))
    }
}

/// Keys of switched-off functions: still in older files, skipped without a
/// complaint (and gone at the next save).
const RETIRED_KEYS: &[&str] = if cfg!(feature = "update") { &[] } else { &["update_check", "update_url"] };

/// Takes every entry of `value` that fits; returns the names of the rest.
fn merge(value: Value) -> (Settings, Vec<String>) {
    let Value::Object(file) = value else {
        return (Settings::default(), vec!["(the whole file is not a {...} object)".into()]);
    };
    let Value::Object(mut merged) = serde_json::to_value(Settings::default()).unwrap_or(Value::Null) else {
        return (Settings::default(), Vec::new());
    };
    let fits = |m: &Map<String, Value>| serde_json::from_value::<Settings>(Value::Object(m.clone())).is_ok();
    let mut bad = Vec::new();
    for (key, v) in file {
        if key == "_info" || RETIRED_KEYS.contains(&key.as_str()) {
            continue;
        }
        if !merged.contains_key(&key) {
            bad.push(key);
            continue;
        }
        let mut trial = merged.clone();
        trial.insert(key.clone(), v.clone());
        if fits(&trial) {
            merged = trial;
            continue;
        }
        // Lists and maps: keep the entries that fit.
        match v {
            Value::Array(items) => {
                let mut good = Vec::new();
                for (i, item) in items.into_iter().enumerate() {
                    let mut t = merged.clone();
                    t.insert(key.clone(), Value::Array(vec![item.clone()]));
                    if fits(&t) {
                        good.push(item);
                    } else {
                        bad.push(format!("{key}[{}]", i + 1));
                    }
                }
                merged.insert(key, Value::Array(good));
            }
            Value::Object(entries) if matches!(merged.get(&key), Some(Value::Object(_))) => {
                let mut good = Map::new();
                for (k, item) in entries {
                    let mut one = Map::new();
                    one.insert(k.clone(), item.clone());
                    let mut t = merged.clone();
                    t.insert(key.clone(), Value::Object(one));
                    if fits(&t) {
                        good.insert(k, item);
                    } else {
                        bad.push(format!("{key}.{k}"));
                    }
                }
                merged.insert(key, Value::Object(good));
            }
            _ => bad.push(key),
        }
    }
    let settings = serde_json::from_value(Value::Object(merged)).unwrap_or_default();
    (settings, bad)
}

/// Modification time of the file (to notice changes made in an editor).
pub fn modified() -> Option<SystemTime> {
    std::fs::metadata(path()?).and_then(|m| m.modified()).ok()
}

pub fn save(settings: &Settings) {
    let Some(p) = path() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut s = settings.clone();
    s.info = i18n::t(settings.language(), "settings-info").to_string();
    if let Ok(text) = serde_json::to_string_pretty(&s) {
        // Write next to it and rename, so an editor never sees half a file.
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, text.as_bytes()).is_ok() && std::fs::rename(&tmp, &p).is_err() {
            let _ = std::fs::write(&p, text.as_bytes());
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partly_broken_file_keeps_valid_entries() {
        let v: Value = serde_json::from_str(
            r#"{"speed": "fast", "distance": 3, "dopler": 1,
                "user_paths": [{"name": "A", "points": [{"angle": 90}]}, {"name": 5}],
                "hrtf_options": {"x": {"height_correction": true, "front_back": 0.5}, "y": 7}}"#,
        )
        .unwrap();
        let (s, mut bad) = merge(v);
        bad.sort();
        assert_eq!(s.distance, 3.0);
        assert_eq!(s.speed, 10.0);
        assert_eq!(s.user_paths.len(), 1);
        assert_eq!(s.user_paths[0].points[0].angle, 90.0);
        assert_eq!(s.user_paths[0].points[0].distance, 1.5);
        assert!(s.hrtf_options.contains_key("x"));
        assert_eq!(bad, vec!["dopler", "hrtf_options.y", "speed", "user_paths[2]"]);
    }

    #[test]
    fn old_file_loads_without_complaints() {
        let v: Value = serde_json::from_str(
            r#"{"hrtf_profile":"standard","hrtf_options":{},"lang":"de","clockwise":true,"speed":10.0,
                "distance":1.0,"height":0.0,"reverb_enabled":false,"reverb_preset":"wohnzimmer",
                "mono_downmix":false,"format":"wav","last_dir":null,"shape":"circle","angle":0.0,
                "user_presets":[{"name":"x","shape":"fixed"}],"headphone":""}"#,
        )
        .unwrap();
        let (s, bad) = merge(v);
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!(s.user_presets[0].doppler, engine::path::DOPPLER_AMOUNT);
        assert_eq!(s.lang.as_deref(), Some("de"));
    }

    #[test]
    fn switched_off_update_keys_load_silently() {
        // older files have them; the update check is off now
        let v: Value =
            serde_json::from_str(r#"{"lang": "de", "update_check": true, "update_url": "https://example.org/u.json"}"#)
                .unwrap();
        let (s, bad) = merge(v);
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!(s.lang.as_deref(), Some("de"));
        let saved = serde_json::to_string(&s).unwrap();
        assert_eq!(saved.contains("update_"), cfg!(feature = "update"), "{saved}");
    }

    #[test]
    fn menu_values_survive_sanitize() {
        // every value the menus offer must come back unchanged
        let v: Value = serde_json::from_str(
            r#"{"hrtf_options": {"standard": {"height_correction": true, "front_back": 1.25}},
                "doppler": 1.0, "reverb_gain_db": -12, "path_duration": 300, "speed": 30,
                "user_rooms": [{"name": "R", "width": 200, "length": 1.5, "height": 50, "reverb_time": 10,
                                "brightness_hz": 14000, "scatter": 0.7}]}"#,
        )
        .unwrap();
        let (mut s, bad) = merge(v);
        assert!(bad.is_empty(), "{bad:?}");
        s.sanitize();
        assert_eq!(s.hrtf_options["standard"].front_back, 1.25);
        assert_eq!((s.doppler, s.reverb_gain_db, s.path_duration, s.speed), (1.0, -12.0, 300.0, 30.0));
        let r = &s.user_rooms[0];
        assert_eq!(
            (r.width, r.length, r.height, r.reverb_time, r.brightness_hz, r.scatter),
            (200.0, 1.5, 50.0, 10.0, 14000.0, 0.7)
        );
        for format in FORMATS {
            let mut s = Settings { format: format.to_string(), ..Settings::default() };
            s.sanitize();
            assert_eq!(s.format, format);
        }
        for d in [-1.0, 0.0, 0.5, 300.0] {
            let mut s = Settings { path_duration: d, ..Settings::default() };
            s.sanitize();
            assert_eq!(s.path_duration, d);
        }
        // equalizer and sound optimization: every step of the dialog
        let gains: Vec<f64> = (-12..=12).step_by(3).map(f64::from).chain([1.0, -1.0]).collect();
        let mut s = Settings { eq_gains: gains[..10].to_vec(), ..Settings::default() };
        for strength in (0..=10).map(|i| i as f64 / 10.0) {
            for character in [-1.2, -0.6, 0.0, 0.6, 1.2] {
                let tone = AutoToneSettings {
                    file: strength,
                    room: strength,
                    clarity: strength,
                    dynamics: strength,
                    character,
                    speech: true,
                };
                s.auto_tone = tone.clone();
                s.sanitize();
                assert_eq!(s.auto_tone, tone);
            }
        }
        assert_eq!(s.eq_gains, gains[..10].to_vec());
        // the loudspeaker emulation: every device and every list value
        let check = |sp: SpeakerSettings| {
            let mut s = Settings { speaker: sp.clone(), ..Settings::default() };
            s.sanitize();
            assert_eq!(s.speaker, sp);
        };
        for d in &engine::speaker::DEVICES {
            check(SpeakerSettings::from_engine(&d.speaker));
        }
        let base = SpeakerSettings::default();
        for low_hz in engine::speaker::LOWS {
            check(SpeakerSettings { low_hz, ..base.clone() });
        }
        for bass_boost_db in engine::speaker::BOOSTS {
            check(SpeakerSettings { bass_boost_db, ..base.clone() });
        }
        for high_hz in engine::speaker::HIGHS {
            check(SpeakerSettings { high_hz, ..base.clone() });
        }
        for c in engine::speaker::Character::ALL {
            check(SpeakerSettings { character: c.key().into(), ..base.clone() });
        }
        for v in engine::speaker::Volume::ALL {
            check(SpeakerSettings { volume: v.key().into(), ..base.clone() });
        }
        // a loaded curve, with every channel and radiation choice
        let curve = engine::speaker::parse_response(b"20 -12\n80 3\n1000 0\n5000 -2\n20000 -9\n").unwrap();
        let loaded = SpeakerSettings::from_engine(&engine::speaker::Speaker::from_response(curve.points));
        for c in engine::speaker::Channels::ALL {
            for r in engine::speaker::Radiation::ALL {
                check(SpeakerSettings { channels: c.key().into(), radiation: r.key().into(), ..loaded.clone() });
            }
        }
        // the speeds of the control area
        for (speed, _) in crate::ui::CONTROL_SPEEDS {
            let mut s = Settings { control_speed: speed, ..Settings::default() };
            s.sanitize();
            assert_eq!(s.control_speed, speed);
        }
    }

    #[test]
    fn tone_settings_are_lenient() {
        let v: Value = serde_json::from_str(
            r#"{"eq_enabled": true, "eq_gains": [3, 99, -40],
                "auto_tone_enabled": true, "auto_tone": {"room": 0.4, "character": 5},
                "user_eq_presets": [{"name": " Mein Rock ", "gains": [1,2,3,4,5,6,7,8,9,10,11]}, {"name": ""}],
                "user_auto_tone_presets": [{"name": "Leise", "dynamics": 1, "speech": true}]}"#,
        )
        .unwrap();
        let (mut s, bad) = merge(v);
        assert!(bad.is_empty(), "{bad:?}");
        s.sanitize();
        assert_eq!(s.eq_gains, vec![3.0, 12.0, -12.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!((s.auto_tone.room, s.auto_tone.file, s.auto_tone.character), (0.4, 0.6, 2.0));
        assert_eq!(s.user_eq_presets.len(), 1);
        assert_eq!(s.user_eq_presets[0].name, "Mein Rock");
        assert_eq!(s.user_eq_presets[0].gains.len(), 10);
        let p = &s.user_auto_tone_presets[0];
        assert_eq!((p.tone.dynamics, p.tone.file, p.tone.speech), (1.0, 0.6, true));
        let tone = s.tone();
        assert_eq!(tone.eq.map(|e| e[1]), Some(12.0));
        assert!(tone.auto.is_some());
        // off by default: nothing reaches the mix
        assert_eq!(Settings::default().tone(), engine::tone::ToneSettings::default());
        // flat equalizer: nothing either
        let s = Settings { eq_enabled: true, ..Settings::default() };
        assert!(s.tone().eq.is_none());
    }

    #[test]
    fn speaker_settings_are_lenient() {
        let v: Value = serde_json::from_str(
            r#"{"speaker_enabled": true, "speaker": {"low_hz": 5, "character": "nonsense", "volume": "loud"},
                "user_speaker_presets": [{"name": " Box ", "high_hz": 99999, "channels": "stereo"}, {"name": ""}]}"#,
        )
        .unwrap();
        let (mut s, bad) = merge(v);
        assert!(bad.is_empty(), "{bad:?}");
        s.sanitize();
        let d = SpeakerSettings::default();
        assert_eq!((s.speaker.low_hz, s.speaker.high_hz), (20.0, d.high_hz));
        assert_eq!((s.speaker.character.as_str(), s.speaker.volume.as_str()), (d.character.as_str(), "loud"));
        assert_eq!(s.user_speaker_presets.len(), 1);
        let p = &s.user_speaker_presets[0];
        assert_eq!((p.name.as_str(), p.speaker.high_hz, p.speaker.channels.as_str()), ("Box", 24000.0, "stereo"));
        assert_eq!(s.speaker().map(|x| x.volume), Some(engine::speaker::Volume::Loud));
        assert!(s.speaker().is_some_and(|x| x.response.is_none()));
        // off by default: nothing reaches the mix
        assert!(Settings::default().speaker().is_none());
        // loaded curves: kept cleaned up; a broken one is dropped, the
        // device keeps its traits
        let v: Value = serde_json::from_str(
            r#"{"speaker": {"response": [[1000, 0], [20, -99], [99999, 3], [100, 2], [100, 5]], "volume": "quiet"},
                "user_speaker_presets": [{"name": "Box", "response": [[100, 0], [150, 1]]},
                                         {"name": "Kaputt", "response": "nonsense"}]}"#,
        )
        .unwrap();
        let (mut s, bad) = merge(v);
        assert_eq!(bad, vec!["user_speaker_presets[2]".to_string()]);
        s.sanitize();
        assert_eq!(s.speaker.response, vec![[20.0, -60.0], [100.0, 2.0], [1000.0, 0.0]]);
        assert_eq!(s.speaker.engine().response.map(|r| r.len()), Some(3));
        assert_eq!(s.user_speaker_presets.len(), 1);
        assert!(s.user_speaker_presets[0].speaker.response.is_empty());
        // (written only when there is one)
        let json = serde_json::to_string(&Settings::default()).unwrap();
        assert!(!json.contains("response"));
    }

    #[test]
    fn recorded_paths_keep_their_times() {
        let v: Value = serde_json::from_str(
            r#"{"user_paths": [
                {"name": "live", "points": [{"angle": 0, "time": 0}, {"angle": 90, "time": 1.5}, {"angle": 180, "time": 1.0}]},
                {"name": "mixed", "points": [{"angle": 0, "time": 0}, {"angle": 90}]}],
                "user_headphones": [{"name": "HD", "eq": "Preamp: -3 dB\nFilter 1: ON PK Fc 100 Hz Gain 2 dB Q 1"},
                                    {"name": "bad", "eq": "nothing"}]}"#,
        )
        .unwrap();
        let (mut s, bad) = merge(v);
        assert!(bad.is_empty(), "{bad:?}");
        s.sanitize();
        let live = &s.user_paths[0];
        assert!(live.is_recorded());
        let times: Vec<f64> = live.points.iter().map(|p| p.time.unwrap()).collect();
        assert_eq!(times, vec![0.0, 1.5, 1.5]);
        assert!(!s.user_paths[1].is_recorded());
        assert!(s.user_paths[1].points.iter().all(|p| p.time.is_none()));
        assert_eq!(s.user_headphones.len(), 1);
        // untimed points are written without "time"
        let text = serde_json::to_string(&s.user_paths[1]).unwrap();
        assert!(!text.contains("time"), "{text}");
    }
}
