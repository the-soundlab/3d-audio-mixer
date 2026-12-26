//! HRTF profiles. The engine works on a fixed grid: 192 directions on the
//! rings -45, -30, ..., +45deg plus the 18 virtual reflection directions,
//! 48 kHz. The built-in "Standard" profile comes from the Web Audio API,
//! the sound was tuned with it; other profiles are converted from SOFA files
//! (AES69) onto the same grid (time-aligned interpolation between the
//! nearest measured directions) and stored as `.m3dhrtf` files.
//!
//! Diffuse-field equalization (1.12.0, user report: FABIAN sounds "als
//! würdest du einen Equalizer anmachen und dann Höhenboost"): databases
//! differ in what they leave in the responses. SADIE II is diffuse-field
//! equalized (averaged over every direction it is flat within 0.4 dB);
//! HUTUBS and ARI keep the ear's resonance common to all directions
//! (+6..+12 dB around 3-5 kHz on average, FABIAN +11.7 dB at 4 kHz;
//! examples/probe_diffuse.rs). `HrtfProfile::diffuse_equalized` divides
//! every response by the profile's average over all directions, so all
//! profiles share the same neutral average and differ only in what depends
//! on the direction. `ProfileSettings::diffuse_field`, on for every profile
//! but Standard (its sound stays as it was tuned).

use crate::data::{self, Pair, RING_ELEVATIONS};
use crate::fft::{fft, C64};
use crate::hrtf::{HRIR_CAPTURE_LENGTH, HRIR_DIRECTIONS};
use crate::room::REFLECTION_BUS_DIRECTIONS;
use rayon::prelude::*;
use std::f64::consts::PI;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

pub const STANDARD_ID: &str = "standard";
const MAGIC: &[u8; 8] = b"M3DHRTF1";
/// Where the converted responses start (room for the pre-ringing of the
/// spectral corrections, see hrtf.rs).
const PRE_DELAY: usize = 64;
/// A SOFA measurement this close to straight above (deg) gives the profile
/// its zenith response (ARI's highest ring is +80).
const ZENITH_MAX_OFFSET_DEG: f64 = 10.5;

/// Per-profile processing options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProfileSettings {
    /// Place the HRTF direction lower than the geometric one (generic HRTFs
    /// are heard too high) - tuned for the standard profile.
    pub height_correction: bool,
    /// Front/back enhancement (0 = off, 0.75 = standard).
    pub front_back: f64,
    /// Diffuse-field equalization (HrtfProfile::diffuse_equalized).
    pub diffuse_field: bool,
}

impl ProfileSettings {
    pub fn default_for(id: &str) -> ProfileSettings {
        if id == STANDARD_ID {
            ProfileSettings { height_correction: true, front_back: crate::hrtf::FRONT_BACK_CONTRAST, diffuse_field: false }
        } else {
            ProfileSettings { height_correction: false, front_back: 0.0, diffuse_field: true }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProfileInfo {
    pub name: String,
    pub source: String,
    pub license: String,
    pub traits: Option<ProfileTraits>,
    /// The file has a response from straight above (HrtfProfile::zenith).
    pub zenith: bool,
}

/// Objective traits that help choosing a profile (computed from the data,
/// without front/back enhancement):
///  - itd_us: largest interaural time difference (bigger head = wider),
///  - front_back_db: mean 1-14 kHz spectral difference front vs back at ear
///    level (how clearly front and back differ),
///  - height_db: the same between +30 and -30deg in front (height cue).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfileTraits {
    pub itd_us: f64,
    pub front_back_db: f64,
    pub height_db: f64,
}

/// Traits of the standard profile (computed with compute_traits()).
pub const STANDARD_TRAITS: ProfileTraits = ProfileTraits { itd_us: 726.0, front_back_db: 5.7, height_db: 4.5 };

pub struct HrtfProfile {
    pub id: String,
    pub info: ProfileInfo,
    rings: Vec<Vec<Pair>>,
    bus: Vec<Pair>,
    /// The response from straight above (+90 deg), if the measurements had
    /// one (since 1.10.0; the middle above the head, binaural::CentreLift).
    /// Stored after the reflection directions, announced by "zenith=1" in
    /// the header - older versions read the file without it.
    zenith: Option<Pair>,
}

#[derive(Debug)]
pub struct ProfileError(pub String);
impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ProfileError {}

fn err<E: std::fmt::Display>(e: E) -> ProfileError {
    ProfileError(e.to_string())
}

impl HrtfProfile {
    /// The built-in profile (from the Web Audio API).
    pub fn standard() -> Arc<HrtfProfile> {
        static STANDARD: OnceLock<Arc<HrtfProfile>> = OnceLock::new();
        STANDARD
            .get_or_init(|| {
                Arc::new(HrtfProfile {
                    id: STANDARD_ID.into(),
                    info: ProfileInfo {
                        name: "Standard".into(),
                        source: "Web Audio API (IRCAM Listen)".into(),
                        license: String::new(),
                        traits: Some(STANDARD_TRAITS),
                        zenith: false,
                    },
                    rings: RING_ELEVATIONS.iter().map(|&e| data::ring(e)).collect(),
                    bus: data::bus_raw(),
                    zenith: None,
                })
            })
            .clone()
    }

    pub fn ring(&self, elevation_deg: i32) -> &[Pair] {
        let index = RING_ELEVATIONS
            .iter()
            .position(|&e| e == elevation_deg)
            .unwrap_or_else(|| panic!("no HRTF ring at {elevation_deg} deg"));
        &self.rings[index]
    }

    pub fn bus(&self) -> &[Pair] {
        &self.bus
    }

    /// The measured response from straight above, if the profile has one.
    pub fn zenith(&self) -> Option<&Pair> {
        self.zenith.as_ref()
    }

    /// Reads only the header (for menus).
    pub fn read_info(path: &Path) -> Result<ProfileInfo, ProfileError> {
        let mut file = std::fs::File::open(path).map_err(err)?;
        let mut head = [0u8; 12];
        file.read_exact(&mut head).map_err(err)?;
        if &head[..8] != MAGIC {
            return Err(ProfileError("not an HRTF profile".into()));
        }
        let len = u32::from_le_bytes(head[8..12].try_into().unwrap()) as usize;
        let mut text = vec![0u8; len];
        file.read_exact(&mut text).map_err(err)?;
        Ok(parse_info(&String::from_utf8_lossy(&text)))
    }

    pub fn load(path: &Path, id: &str) -> Result<HrtfProfile, ProfileError> {
        let bytes = std::fs::read(path).map_err(err)?;
        if bytes.len() < 12 || &bytes[..8] != MAGIC {
            return Err(ProfileError("not an HRTF profile".into()));
        }
        let mut pos = 8;
        let u32_at = |pos: &mut usize| -> Result<usize, ProfileError> {
            let v = bytes.get(*pos..*pos + 4).ok_or_else(|| ProfileError("truncated profile".into()))?;
            *pos += 4;
            Ok(u32::from_le_bytes(v.try_into().unwrap()) as usize)
        };
        let text_len = u32_at(&mut pos)?;
        let text = String::from_utf8_lossy(bytes.get(pos..pos + text_len).ok_or_else(|| ProfileError("truncated profile".into()))?)
            .to_string();
        let info = parse_info(&text);
        let has_zenith = info.zenith;
        pos += text_len;
        let stored = u32_at(&mut pos)?;
        let rings = u32_at(&mut pos)?;
        let dirs = u32_at(&mut pos)?;
        let buses = u32_at(&mut pos)?;
        if rings != RING_ELEVATIONS.len() || dirs != HRIR_DIRECTIONS || buses != REFLECTION_BUS_DIRECTIONS.len() || stored > HRIR_CAPTURE_LENGTH {
            return Err(ProfileError("unsupported profile layout".into()));
        }
        let need = pos + (rings * dirs + buses) * 2 * stored * 4;
        if bytes.len() < need {
            return Err(ProfileError("truncated profile".into()));
        }
        let read_pair = |pos: &mut usize| -> Pair {
            let mut ear = || {
                let mut h = vec![0.0f32; HRIR_CAPTURE_LENGTH];
                for v in h.iter_mut().take(stored) {
                    *v = f32::from_le_bytes(bytes[*pos..*pos + 4].try_into().unwrap());
                    *pos += 4;
                }
                h
            };
            let left = ear();
            [left, ear()]
        };
        let rings = (0..rings).map(|_| (0..dirs).map(|_| read_pair(&mut pos)).collect()).collect();
        let bus = (0..buses).map(|_| read_pair(&mut pos)).collect();
        let zenith = (has_zenith && bytes.len() >= pos + 2 * stored * 4).then(|| read_pair(&mut pos));
        let mut info = info;
        info.zenith = zenith.is_some();
        Ok(HrtfProfile { id: id.into(), info, rings, bus, zenith })
    }

    pub fn save(&self, path: &Path) -> Result<(), ProfileError> {
        // Responses are stored up to the last non-zero sample of any of them.
        let mut stored = 1;
        for pair in self.rings.iter().flatten().chain(self.bus.iter()).chain(self.zenith.iter()) {
            for h in pair {
                if let Some(last) = h.iter().rposition(|&v| v != 0.0) {
                    stored = stored.max(last + 1);
                }
            }
        }
        let mut text = format!(
            "name={}\nsource={}\nlicense={}\n",
            self.info.name.replace('\n', " "),
            self.info.source.replace('\n', " "),
            self.info.license.replace('\n', " ")
        );
        if let Some(t) = self.info.traits {
            text += &format!("itd_us={}\nfront_back_db={}\nheight_db={}\n", t.itd_us, t.front_back_db, t.height_db);
        }
        if self.zenith.is_some() {
            text += "zenith=1\n";
        }
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&(text.len() as u32).to_le_bytes());
        out.extend_from_slice(text.as_bytes());
        for v in [stored, self.rings.len(), HRIR_DIRECTIONS, self.bus.len()] {
            out.extend_from_slice(&(v as u32).to_le_bytes());
        }
        for pair in self.rings.iter().flatten().chain(self.bus.iter()).chain(self.zenith.iter()) {
            for h in pair {
                for &v in &h[..stored] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(err)?;
        }
        std::fs::write(path, out).map_err(err)
    }

    /// Converts a SOFA file (SimpleFreeFieldHRIR or similar) onto the grid.
    pub fn from_sofa(bytes: &[u8], id: &str, info: ProfileInfo) -> Result<HrtfProfile, ProfileError> {
        let sofa = sofar::reader::OpenOptions::new()
            .sample_rate(crate::MIX_SAMPLE_RATE as f32)
            .normalized(false)
            .open_data(bytes)
            .map_err(err)?;
        let h = sofa.hrtf();
        let mut info = info;
        if info.name.is_empty() {
            // a readable name from the file's metadata
            let attr = |k: &str| h.attributes.get(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
            info.name = match (attr("DatabaseName"), attr("ListenerShortName")) {
                (Some(db), Some(l)) => format!("{db} – {l}"),
                (None, Some(l)) => l,
                _ => attr("Title").unwrap_or_else(|| id.to_string()),
            };
        }
        if info.license.is_empty() {
            info.license = h.attributes.get("License").cloned().unwrap_or_default();
        }
        let dims = *h.dimensions();
        let (m, r, n) = (dims.m as usize, dims.r as usize, dims.n as usize);
        if r < 2 || m == 0 || n == 0 || h.data_ir.values.len() < m * r * n {
            return Err(ProfileError("the SOFA file contains no two-ear impulse responses".into()));
        }
        // Receiver 0 should be the left ear (SOFA: +y = left).
        let rp = &h.receiver_position.values;
        let swap = rp.len() >= 6 && rp[1] < rp[4];
        // Measurement directions (cartesian: x front, y left, z up).
        let sp = &h.source_position.values;
        let dirs: Vec<[f64; 3]> = (0..m)
            .map(|i| {
                let v = [sp[3 * i] as f64, sp[3 * i + 1] as f64, sp[3 * i + 2] as f64];
                let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
                [v[0] / len, v[1] / len, v[2] / len]
            })
            .collect();
        let delays = &h.data_delay.values;
        let stored = (PRE_DELAY + n + 64).min(HRIR_CAPTURE_LENGTH);
        let ir = |i: usize, ear: usize| -> Vec<f64> {
            let rec = if swap { 1 - ear } else { ear };
            let base = (i * r + rec) * n;
            // per-measurement delay (samples), if the file has one
            let delay = if delays.len() >= m * r {
                delays[i * r + rec]
            } else if delays.len() >= r {
                delays[rec]
            } else {
                0.0
            };
            let shift = PRE_DELAY + delay.max(0.0).round() as usize;
            let mut out = vec![0.0f64; stored];
            for k in 0..n {
                if shift + k < stored {
                    out[shift + k] = h.data_ir.values[base + k] as f64;
                }
            }
            out
        };

        let interpolate = |target: [f64; 3]| -> Pair {
            // up to 4 nearest measurements, inverse-square angle weights
            let mut best: Vec<(f64, usize)> = dirs
                .iter()
                .enumerate()
                .map(|(i, d)| ((d[0] * target[0] + d[1] * target[1] + d[2] * target[2]).clamp(-1.0, 1.0).acos(), i))
                .collect();
            best.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
            best.truncate(4);
            let exact = best[0].0 < 0.2f64.to_radians();
            let used: Vec<(f64, usize)> = if exact { vec![(1.0, best[0].1)] } else {
                let ws: Vec<f64> = best.iter().map(|(a, _)| 1.0 / (a * a)).collect();
                let sum: f64 = ws.iter().sum();
                best.iter().zip(ws).map(|((_, i), w)| (w / sum, *i)).collect()
            };
            let make = |ear: usize| -> Vec<f32> {
                let reference = ir(used[0].1, ear);
                let parts: Vec<(f64, Vec<f64>, i64)> = used
                    .iter()
                    .map(|&(w, i)| {
                        let x = ir(i, ear);
                        // align to the nearest measurement (no comb filtering)
                        let (mut lag, mut best_c) = (0i64, f64::NEG_INFINITY);
                        if i != used[0].1 {
                            for l in -24i64..=24 {
                                let mut c = 0.0;
                                for k in 0..stored as i64 {
                                    let j = k + l;
                                    if j >= 0 && (j as usize) < stored {
                                        c += reference[k as usize] * x[j as usize];
                                    }
                                }
                                if c > best_c {
                                    best_c = c;
                                    lag = l;
                                }
                            }
                        }
                        (w, x, lag)
                    })
                    .collect();
                // the result's onset lies at the weighted position
                let shift = crate::round_half_up(parts.iter().map(|(w, _, l)| w * *l as f64).sum::<f64>()) as i64;
                let mut out = vec![0.0f32; HRIR_CAPTURE_LENGTH];
                for k in 0..stored as i64 {
                    let mut v = 0.0;
                    for (w, x, l) in &parts {
                        let j = k + l - shift;
                        if j >= 0 && (j as usize) < stored {
                            v += w * x[j as usize];
                        }
                    }
                    out[k as usize] = v as f32;
                }
                out
            };
            [make(0), make(1)]
        };
        // Engine direction (x right, y up, z back; theta from behind) ->
        // SOFA (x front, y left, z up).
        let to_sofa = |theta: f64, el: f64| [-theta.cos() * el.cos(), -theta.sin() * el.cos(), el.sin()];

        use rayon::prelude::*;
        let rings: Vec<Vec<Pair>> = RING_ELEVATIONS
            .iter()
            .map(|&el| {
                (0..HRIR_DIRECTIONS)
                    .into_par_iter()
                    .map(|d| interpolate(to_sofa(2.0 * PI * d as f64 / HRIR_DIRECTIONS as f64, (el as f64).to_radians())))
                    .collect()
            })
            .collect();
        let bus: Vec<Pair> = REFLECTION_BUS_DIRECTIONS
            .par_iter()
            .map(|d| interpolate(to_sofa(d[0].to_radians(), d[1].to_radians())))
            .collect();
        let up = [0.0, 0.0, 1.0];
        let nearest_up = dirs.iter().map(|d| d[2].clamp(-1.0, 1.0).acos()).fold(f64::MAX, f64::min);
        let zenith = (nearest_up < ZENITH_MAX_OFFSET_DEG.to_radians()).then(|| interpolate(up));
        info.zenith = zenith.is_some();
        let mut profile = HrtfProfile { id: id.into(), info, rings, bus, zenith };
        profile.match_level();
        profile.info.traits = Some(profile.compute_traits());
        Ok(profile)
    }

    /// Same average energy at ear level as the standard profile, so room
    /// and reverb balance stay as tuned.
    fn match_level(&mut self) {
        let energy = |ring: &[Pair]| -> f64 {
            ring.iter().flat_map(|p| p.iter()).flat_map(|h| h.iter()).map(|&v| v as f64 * v as f64).sum()
        };
        let reference = energy(HrtfProfile::standard().ring(0));
        let own = energy(self.ring(0));
        if own <= 0.0 {
            return;
        }
        let gain = (reference / own).sqrt() as f32;
        for h in self.rings.iter_mut().flatten().chain(self.bus.iter_mut()).chain(self.zenith.iter_mut()).flat_map(|p| p.iter_mut()) {
            for v in h.iter_mut() {
                *v *= gain;
            }
        }
    }
}

fn parse_info(text: &str) -> ProfileInfo {
    let mut info = ProfileInfo::default();
    let (mut itd, mut fb, mut height) = (None, None, None);
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k {
                "name" => info.name = v.to_string(),
                "source" => info.source = v.to_string(),
                "license" => info.license = v.to_string(),
                "itd_us" => itd = v.parse().ok(),
                "front_back_db" => fb = v.parse().ok(),
                "height_db" => height = v.parse().ok(),
                "zenith" => info.zenith = v.trim() == "1",
                _ => {}
            }
        }
    }
    if let (Some(itd_us), Some(front_back_db), Some(height_db)) = (itd, fb, height) {
        info.traits = Some(ProfileTraits { itd_us, front_back_db, height_db });
    }
    info
}

/// dB spectrum (8192-point FFT), 1/6-octave smoothed.
fn smoothed_db(h: &[f32]) -> Vec<f64> {
    let n = 8192;
    let mut s = vec![crate::fft::C64::new(0.0, 0.0); n];
    for (i, &v) in h.iter().take(n).enumerate() {
        s[i].re = v as f64;
    }
    crate::fft::fft(&mut s, false);
    let bins = n / 2 + 1;
    let db: Vec<f64> = (0..bins).map(|k| 20.0 * (s[k].norm() + 1e-12).log10()).collect();
    (0..bins)
        .map(|k| {
            let k = k.max(1);
            let lo = (k as f64 / 2f64.powf(1.0 / 12.0)) as usize;
            let hi = ((k as f64 * 2f64.powf(1.0 / 12.0)).ceil() as usize + 1).min(bins);
            db[lo..hi].iter().sum::<f64>() / (hi - lo) as f64
        })
        .collect()
}

fn mean_band_difference(a: &[f32], b: &[f32]) -> f64 {
    let (sa, sb) = (smoothed_db(a), smoothed_db(b));
    let (k0, k1) = ((1000.0 * 8192.0 / 48000.0) as usize + 1, (14000.0 * 8192.0 / 48000.0) as usize);
    (k0..k1).map(|k| (sa[k] - sb[k]).abs()).sum::<f64>() / (k1 - k0) as f64
}

impl HrtfProfile {
    pub fn compute_traits(&self) -> ProfileTraits {
        use crate::hrtf::get_hrir_set;
        let sr = crate::MIX_SAMPLE_RATE;
        let level = get_hrir_set(self, sr, 0.0, 0.0);
        let itd = (0..HRIR_DIRECTIONS)
            .map(|d| (level.delays[0][d] - level.delays[1][d]).abs())
            .fold(0.0, f64::max);
        let (front, back) = (HRIR_DIRECTIONS / 2, 0);
        let fb = (0..2)
            .map(|ear| mean_band_difference(&level.filters[ear][front], &level.filters[ear][back]))
            .sum::<f64>()
            / 2.0;
        let up = get_hrir_set(self, sr, 30f64.to_radians(), 0.0);
        let down = get_hrir_set(self, sr, (-30f64).to_radians(), 0.0);
        let height = (0..2)
            .map(|ear| mean_band_difference(&up.filters[ear][front], &down.filters[ear][front]))
            .sum::<f64>()
            / 2.0;
        let round1 = |v: f64| (v * 10.0).round() / 10.0;
        ProfileTraits { itd_us: (itd / sr as f64 * 1e6).round(), front_back_db: round1(fb), height_db: round1(height) }
    }
}

/// What the listening test compares profiles by (1.13.0): the traits plus
/// what tells the ears' shape apart, measured on the diffuse-field
/// equalized responses (what is heard; the tone colour common to all
/// directions is gone):
///  - ild_db: largest level difference between the ears, 2-10 kHz mean,
///  - notch_hz: the deepest pinna notch (5-13 kHz) in front at ear level,
///    both ears' geometric mean (moves with the size of the outer ear),
///  - signature: third-octave levels 4-12.5 kHz in the median plane (front
///    -30, 0, +30 deg and behind at ear level, both ears averaged), dB
///    relative to each response's 1-2 kHz level - the elevation and
///    front/back cues of the outer ear.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileFeatures {
    pub traits: ProfileTraits,
    pub ild_db: f64,
    pub notch_hz: f64,
    pub signature: Vec<f64>,
}

/// Third-octave centres of ProfileFeatures::signature.
pub const SIGNATURE_BANDS_HZ: [f64; 6] = [4000.0, 5000.0, 6300.0, 8000.0, 10000.0, 12500.0];
/// Median-plane directions of the signature: (elevation deg, front?).
pub const SIGNATURE_DIRECTIONS: [(f64, bool); 4] = [(-30.0, true), (0.0, true), (30.0, true), (0.0, false)];

impl HrtfProfile {
    /// The listening test's features (see ProfileFeatures); traits from the
    /// profile as it is, the rest from its diffuse-field equalized copy.
    pub fn features(self: &Arc<Self>) -> ProfileFeatures {
        use crate::hrtf::get_hrir_set;
        let sr = crate::MIX_SAMPLE_RATE;
        let traits = self.compute_traits();
        let eq = self.diffuse_equalized();
        let bin = |f: f64| (f * 8192.0 / sr as f64).round() as usize;
        let level = get_hrir_set(&eq, sr, 0.0, 0.0);
        let ild = (0..HRIR_DIRECTIONS)
            .map(|d| {
                let (l, r) = (smoothed_db(&level.filters[0][d]), smoothed_db(&level.filters[1][d]));
                let (k0, k1) = (bin(2000.0), bin(10000.0));
                ((k0..k1).map(|k| l[k] - r[k]).sum::<f64>() / (k1 - k0) as f64).abs()
            })
            .fold(0.0, f64::max);
        let front = HRIR_DIRECTIONS / 2;
        let notch = |db: &[f64]| -> f64 {
            // depth below the mean of the surrounding octave
            let r = 2f64.powf(0.5);
            (bin(5000.0)..=bin(13000.0))
                .map(|k| {
                    let (lo, hi) = ((k as f64 / r) as usize, ((k as f64 * r) as usize).min(db.len() - 1));
                    let around = db[lo..=hi].iter().sum::<f64>() / (hi + 1 - lo) as f64;
                    (k, around - db[k])
                })
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map_or(8000.0, |(k, _)| k as f64 * sr as f64 / 8192.0)
        };
        let notch_hz = (0..2).map(|ear| notch(&smoothed_db(&level.filters[ear][front])).ln()).sum::<f64>() / 2.0;
        let mut signature = Vec::new();
        for &(el, is_front) in &SIGNATURE_DIRECTIONS {
            let set = get_hrir_set(&eq, sr, el.to_radians(), 0.0);
            let d = if is_front { front } else { 0 };
            let dbs: Vec<Vec<f64>> = (0..2).map(|ear| smoothed_db(&set.filters[ear][d])).collect();
            let band = |db: &[f64], f: f64| {
                let (lo, hi) = (bin(f / 2f64.powf(1.0 / 6.0)), bin(f * 2f64.powf(1.0 / 6.0)));
                db[lo..=hi].iter().sum::<f64>() / (hi + 1 - lo) as f64
            };
            for &f in &SIGNATURE_BANDS_HZ {
                let v = dbs.iter().map(|db| band(db, f) - band(db, 1414.0)).sum::<f64>() / 2.0;
                signature.push((v * 10.0).round() / 10.0);
            }
        }
        ProfileFeatures {
            traits,
            ild_db: (ild * 10.0).round() / 10.0,
            notch_hz: (notch_hz.exp() / 10.0).round() * 10.0,
            signature,
        }
    }
}

/// Largest boost / cut of the diffuse-field equalization (dB).
pub const DIFFUSE_FIELD_LIMIT_DB: f64 = 12.0;
/// Below / above these frequencies the correction keeps its value there
/// (the measurements' own low end and their steep fall above 16 kHz are
/// left alone).
const DIFFUSE_FIELD_LOW_HZ: f64 = 50.0;
const DIFFUSE_FIELD_HIGH_HZ: f64 = 16000.0;
/// The average is relative to its mean over this range.
const DIFFUSE_FIELD_REFERENCE_HZ: (f64, f64) = (200.0, 1000.0);
/// Taps of the correction filter (minimum phase).
const DIFFUSE_FIELD_TAPS: usize = 1024;
const DIFFUSE_FIELD_FFT: usize = 2 * HRIR_CAPTURE_LENGTH;
/// What diffuse_equalized adds to a profile's id.
const DIFFUSE_FIELD_SUFFIX: &str = "+df";

impl HrtfProfile {
    /// The diffuse-field response: the power average over every direction
    /// of the rings (weighted by the solid angle a ring stands for) and both
    /// ears, smoothed to 1/3 octave, relative to its mean from 200 Hz to
    /// 1 kHz - power per bin of an n-point FFT (n / 2 + 1 values).
    pub fn diffuse_field(&self, n: usize) -> Vec<f64> {
        let bins = n / 2 + 1;
        let (sum, total) = RING_ELEVATIONS
            .par_iter()
            .map(|&el| {
                let w = (el as f64).to_radians().cos();
                let mut sum = vec![0.0f64; bins];
                let mut buf = vec![C64::new(0.0, 0.0); n];
                for pair in self.ring(el) {
                    for h in pair {
                        buf.iter_mut().for_each(|c| *c = C64::new(0.0, 0.0));
                        for (b, &v) in buf.iter_mut().zip(h.iter()) {
                            b.re = v as f64;
                        }
                        fft(&mut buf, false);
                        for (s, c) in sum.iter_mut().zip(&buf) {
                            *s += w * c.norm_sqr();
                        }
                    }
                }
                (sum, 2.0 * w * HRIR_DIRECTIONS as f64)
            })
            .reduce(|| (vec![0.0; bins], 0.0), |a, b| (a.0.iter().zip(&b.0).map(|(x, y)| x + y).collect(), a.1 + b.1));
        let avg: Vec<f64> = sum.iter().map(|s| s / total.max(1e-30)).collect();
        // third-octave smoothing (power, +-1/6 octave)
        let mut prefix = vec![0.0f64; bins + 1];
        for k in 0..bins {
            prefix[k + 1] = prefix[k] + avg[k];
        }
        let r = 2f64.powf(1.0 / 6.0);
        let smooth: Vec<f64> = (0..bins)
            .map(|k| {
                let k = k.max(1);
                let lo = ((k as f64 / r).floor() as usize).max(1);
                let hi = ((k as f64 * r).ceil() as usize).min(bins - 1);
                (prefix[hi + 1] - prefix[lo]) / (hi + 1 - lo) as f64
            })
            .collect();
        let hz = |k: usize| k as f64 * crate::MIX_SAMPLE_RATE as f64 / n as f64;
        let in_reference: Vec<f64> = (1..bins)
            .filter(|&k| (DIFFUSE_FIELD_REFERENCE_HZ.0..=DIFFUSE_FIELD_REFERENCE_HZ.1).contains(&hz(k)))
            .map(|k| smooth[k])
            .collect();
        let reference = (in_reference.iter().sum::<f64>() / in_reference.len().max(1) as f64).max(1e-30);
        smooth.iter().map(|p| p / reference).collect()
    }

    /// Whether this profile is already the diffuse-field equalized copy.
    pub fn is_diffuse_equalized(&self) -> bool {
        self.id.ends_with(DIFFUSE_FIELD_SUFFIX)
    }

    /// A copy whose every response (rings, reflection directions, zenith)
    /// is divided by the diffuse-field response (minimum phase, so no delay
    /// of its own; within +-12 dB; below 50 Hz and above 16 kHz the value
    /// there). Its id gets "+df", so the caches keep it apart. The last two
    /// copies are kept.
    pub fn diffuse_equalized(self: &Arc<Self>) -> Arc<HrtfProfile> {
        static CACHE: OnceLock<Mutex<Vec<Arc<HrtfProfile>>>> = OnceLock::new();
        if self.is_diffuse_equalized() {
            return self.clone();
        }
        let id = format!("{}{DIFFUSE_FIELD_SUFFIX}", self.id);
        let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
        if let Some(p) = cache.lock().unwrap().iter().find(|p| p.id == id) {
            return p.clone();
        }
        let n = DIFFUSE_FIELD_FFT;
        let bins = n / 2 + 1;
        let df = self.diffuse_field(n);
        let hz = |k: usize| k as f64 * crate::MIX_SAMPLE_RATE as f64 / n as f64;
        let limit = 10f64.powf(DIFFUSE_FIELD_LIMIT_DB / 20.0);
        let at = |f: f64| df[((f * n as f64 / crate::MIX_SAMPLE_RATE as f64).round() as usize).min(bins - 1)];
        let (low, high) = (at(DIFFUSE_FIELD_LOW_HZ), at(DIFFUSE_FIELD_HIGH_HZ));
        let mag: Vec<f64> = (0..bins)
            .map(|k| {
                let p = if hz(k) < DIFFUSE_FIELD_LOW_HZ {
                    low
                } else if hz(k) > DIFFUSE_FIELD_HIGH_HZ {
                    high
                } else {
                    df[k]
                };
                (1.0 / p.max(1e-30).sqrt()).clamp(1.0 / limit, limit)
            })
            .collect();
        // minimum-phase filter, shortened with a fade, back to a spectrum
        let half = crate::virtualize::minimum_phase_spectrum(&mag, n);
        let mut full = vec![C64::new(0.0, 0.0); n];
        for (k, &c) in half.iter().enumerate() {
            full[k] = c;
            if k > 0 && k < n / 2 {
                full[n - k] = c.conj();
            }
        }
        fft(&mut full, true);
        let fade = DIFFUSE_FIELD_TAPS / 4;
        let mut eq = vec![C64::new(0.0, 0.0); n];
        for k in 0..DIFFUSE_FIELD_TAPS {
            let mut v = full[k].re / n as f64;
            if k + fade >= DIFFUSE_FIELD_TAPS {
                let x = (k + fade - DIFFUSE_FIELD_TAPS + 1) as f64 / fade as f64;
                v *= 0.5 + 0.5 * (PI * x).cos();
            }
            eq[k].re = v;
        }
        fft(&mut eq, false);
        let filter = |h: &Vec<f32>| -> Vec<f32> {
            let mut buf = vec![C64::new(0.0, 0.0); n];
            for (b, &v) in buf.iter_mut().zip(h.iter()) {
                b.re = v as f64;
            }
            fft(&mut buf, false);
            for (b, e) in buf.iter_mut().zip(&eq) {
                *b *= *e;
            }
            fft(&mut buf, true);
            (0..h.len()).map(|i| (buf[i].re / n as f64) as f32).collect()
        };
        let pair = |p: &Pair| -> Pair { [filter(&p[0]), filter(&p[1])] };
        let rings: Vec<Vec<Pair>> = self.rings.iter().map(|ring| ring.par_iter().map(pair).collect()).collect();
        let bus: Vec<Pair> = self.bus.par_iter().map(pair).collect();
        let zenith = self.zenith.as_ref().map(pair);
        let built = Arc::new(HrtfProfile { id, info: self.info.clone(), rings, bus, zenith });
        let mut cache = cache.lock().unwrap();
        cache.push(built.clone());
        if cache.len() > 2 {
            cache.remove(0);
        }
        built
    }
}

/// A profile together with its processing options - what a mix needs.
#[derive(Clone)]
pub struct HrtfChoice {
    pub profile: Arc<HrtfProfile>,
    pub settings: ProfileSettings,
}

impl HrtfChoice {
    /// The profile as the options want it (diffuse-field equalized or not).
    pub fn new(profile: Arc<HrtfProfile>, settings: ProfileSettings) -> HrtfChoice {
        let profile = if settings.diffuse_field { profile.diffuse_equalized() } else { profile };
        HrtfChoice { profile, settings }
    }

    pub fn standard() -> HrtfChoice {
        HrtfChoice::new(HrtfProfile::standard(), ProfileSettings::default_for(STANDARD_ID))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_zenith(id: &str, zenith: Option<Pair>) -> HrtfProfile {
        let standard = HrtfProfile::standard();
        HrtfProfile {
            id: id.into(),
            info: ProfileInfo { name: "Test".into(), zenith: zenith.is_some(), ..Default::default() },
            rings: standard.rings.clone(),
            bus: standard.bus.clone(),
            zenith,
        }
    }

    /// The zenith pair (1.10.0) is stored after the reflection directions and
    /// announced in the header; files without one stay as before.
    #[test]
    fn zenith_survives_save_and_load() {
        let zen = HrtfProfile::standard().ring(45)[HRIR_DIRECTIONS / 2].clone();
        let dir = std::env::temp_dir().join(format!("m3d-zenith-test-{}", std::process::id()));
        let (a, b) = (dir.join("a.m3dhrtf"), dir.join("b.m3dhrtf"));
        with_zenith("zenith-a", Some(zen.clone())).save(&a).unwrap();
        with_zenith("zenith-b", None).save(&b).unwrap();
        let la = HrtfProfile::load(&a, "zenith-a").unwrap();
        let lb = HrtfProfile::load(&b, "zenith-b").unwrap();
        assert!(la.info.zenith && HrtfProfile::read_info(&a).unwrap().zenith);
        assert!(!lb.info.zenith && !HrtfProfile::read_info(&b).unwrap().zenith && lb.zenith().is_none());
        for ear in 0..2 {
            assert_eq!(la.zenith().unwrap()[ear], zen[ear]);
        }
        assert_eq!(la.rings, lb.rings);
        assert_eq!(la.bus, lb.bus);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The middle lifted fully above the head is the zenith response itself
    /// (third-octave levels within 1 dB), per ear; until 1.9.0 it was the
    /// flat middle times the difference top ring / front (up to 14 dB off).
    #[test]
    fn lifted_middle_is_the_zenith() {
        use crate::binaural::CentreLift;
        use crate::fft::{fft, C64};
        use crate::hrtf::get_hrir_set;
        let standard = HrtfProfile::standard();
        // a lopsided "zenith" so that both ears differ
        let zen = [standard.ring(30)[60][0].clone(), standard.ring(45)[130][1].clone()];
        let p = with_zenith("zenith-lift-test", Some(zen.clone()));
        let lift = CentreLift::new(&p, 48000, 0.0, false);
        let level = get_hrir_set(&p, 48000, 0.0, 0.0);
        let front = HRIR_DIRECTIONS / 2;
        let plain = ((0..2).map(|e| level.filters[e][front].iter().map(|&v| v as f64 * v as f64).sum::<f64>()).sum::<f64>() / 2.0).sqrt();
        const N: usize = 4096;
        let power = |h: &[f32], g: f64| -> Vec<f64> {
            let mut buf = vec![C64::new(0.0, 0.0); N];
            for (b, &v) in buf.iter_mut().zip(h) {
                *b = C64::new(v as f64 * g, 0.0);
            }
            fft(&mut buf, false);
            buf.iter().map(|c| c.norm_sqr()).collect()
        };
        let band = |p: &[f64], f: f64| {
            let (lo, hi) = ((f / 2f64.powf(1.0 / 6.0) * N as f64 / 48000.0) as usize, (f * 2f64.powf(1.0 / 6.0) * N as f64 / 48000.0) as usize);
            10.0 * (p[lo..=hi].iter().sum::<f64>() / (hi + 1 - lo) as f64).log10()
        };
        for ear in 0..2 {
            let got = power(lift.full(0, ear), plain);
            let want = power(&zen[ear], 1.0);
            for f in [250.0, 500.0, 1000.0, 2000.0, 3150.0, 5000.0, 8000.0, 10000.0, 12500.0] {
                let d = band(&got, f) - band(&want, f);
                assert!(d.abs() < 1.0, "ear {ear}: {d:+.2} dB at {f} Hz");
            }
        }
    }

    /// Diffuse-field equalization (1.12.0): the copy's average over all
    /// directions is flat (third octaves 250 Hz - 16 kHz within 1 dB; the
    /// Standard data fall by 6 dB at 8 kHz), an equalized copy is not
    /// equalized again, and what tells the ears and directions apart stays
    /// (the same filter on every response: the level difference between the
    /// ears per frequency bin, 500 Hz - 12 kHz, changes by a median of less
    /// than 0.05 dB - third-octave averages would weigh the filter's slope
    /// inside a band differently for the two ears).
    #[test]
    fn diffuse_field_equalization_flattens_the_average() {
        use crate::fft::{fft, C64};
        const N: usize = 4096;
        let standard = HrtfProfile::standard();
        let eq = standard.diffuse_equalized();
        assert!(eq.is_diffuse_equalized() && eq.id == "standard+df" && !standard.is_diffuse_equalized());
        assert!(Arc::ptr_eq(&eq, &eq.diffuse_equalized()));
        let band = |p: &[f64], f: f64| {
            let (lo, hi) = ((f / 2f64.powf(1.0 / 6.0) * N as f64 / 48000.0) as usize, (f * 2f64.powf(1.0 / 6.0) * N as f64 / 48000.0) as usize);
            10.0 * (p[lo..=hi].iter().sum::<f64>() / (hi + 1 - lo) as f64).log10()
        };
        let (before, after) = (standard.diffuse_field(N), eq.diffuse_field(N));
        assert!(band(&before, 8000.0) < -4.0, "{:.2}", band(&before, 8000.0));
        for f in [250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 12500.0, 16000.0] {
            assert!(band(&after, f).abs() < 1.0, "{:+.2} dB at {f} Hz", band(&after, f));
        }
        let power = |h: &[f32]| -> Vec<f64> {
            let mut buf = vec![C64::new(0.0, 0.0); N];
            for (b, &v) in buf.iter_mut().zip(h) {
                *b = C64::new(v as f64, 0.0);
            }
            fft(&mut buf, false);
            buf.iter().map(|c| c.norm_sqr()).collect()
        };
        let bins = (500 * N / 48000)..(12000 * N / 48000);
        for el in [-30, 0, 30] {
            for d in [0, 40, 96, 150] {
                let ild = |p: &Pair| -> Vec<f64> {
                    let (l, r) = (power(&p[0]), power(&p[1]));
                    bins.clone().map(|k| 10.0 * (l[k].max(1e-30) / r[k].max(1e-30)).log10()).collect()
                };
                let (a, b) = (ild(&standard.ring(el)[d]), ild(&eq.ring(el)[d]));
                let mut diff: Vec<f64> = a.iter().zip(&b).map(|(x, y)| (y - x).abs()).collect();
                diff.sort_by(f64::total_cmp);
                let median = diff[diff.len() / 2];
                assert!(median < 0.05, "elevation {el} direction {d}: median {median:.3} dB");
            }
        }
    }
}
