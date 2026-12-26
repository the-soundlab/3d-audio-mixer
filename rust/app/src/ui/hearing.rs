//! Listening test that suggests an HRTF profile: short sounds rendered with
//! a few profiles in random order; the listener says where each one came
//! from. Four parts (1.13.0): direction all around (clock positions),
//! front or back, above / ear level / below, and how a sound circling the
//! head sounds (natural, inside the head, too bright, too dull, artificial).
//! The answers are compared with the measured features of every profile
//! there is - installed or downloadable (features.rs) - and give a ranking
//! with reasons; a second round tests the best-ranked ones (downloaded only
//! after asking). An own sound file can replace the noise.

use super::*;
use crate::features::{self, Features};
use engine::profile::ProfileTraits;

/// Directions of the clock part: 12, 2, 4, 6, 8 and 10 o'clock.
const TEST_ANGLES: [f64; 6] = [0.0, 60.0, 120.0, 180.0, 240.0, 300.0];
/// Front/back part: three directions in front and their mirror images behind.
const FRONT_BACK_ANGLES: [f64; 6] = [0.0, 20.0, 340.0, 180.0, 160.0, 200.0];
/// Profiles compared in the first round.
const ROUND_PROFILES: usize = 4;
/// Best-ranked profiles added in the second round.
const MORE_PROFILES: usize = 3;
/// Index of the answer "inside the head / can't tell" (after 12 clock positions).
const INSIDE: usize = 12;
/// Height part: (direction, elevation in degrees) of the six sounds -
/// above, at ear level and below twice each, from all around.
const HEIGHT_TRIALS: [(f64, f64); 6] = [(0.0, 40.0), (90.0, 0.0), (180.0, -35.0), (270.0, 40.0), (45.0, -35.0), (225.0, 0.0)];
/// Elevations of the height answers (above, ear level, below); then "inside".
const HEIGHT_ANSWERS: [f64; 3] = [40.0, 0.0, -35.0];
/// Error counted for "inside the head" in the height part (deg).
const HEIGHT_INSIDE_ERROR: f64 = 60.0;
/// Horizontal distance of the test sounds (m).
const TEST_DISTANCE: f64 = 1.5;
/// The sound of the rating part goes once around the head in this time (s).
const RATING_SECONDS: f64 = 4.0;
/// Answers of the rating part and what each counts (0 = fits).
const RATING_KEYS: [&str; 5] = ["hear-rate-natural", "hear-rate-inside", "hear-rate-bright", "hear-rate-dull", "hear-rate-artificial"];
const RATING_PENALTY: [f64; 5] = [0.0, 1.0, 0.6, 0.6, 0.6];
/// Entries of the ranking shown.
const RANKING_SHOWN: usize = 10;
/// A part's confusions from this share on move the ideal (front/back and
/// height cue clearer).
const HINT_SHARE: f64 = 0.25;
/// How much clearer the ideal's cue gets then (dB).
const HINT_STEP_DB: f64 = 1.5;
/// Lateral sounds heard this much nearer the middle (or further out; mean
/// difference of |sin|) move the ideal head size by 40 us, at most 80.
const LATERAL_STEP: f64 = 0.15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Clock,
    FrontBack,
    Height,
    Rating,
}

impl Part {
    fn key(self) -> &'static str {
        match self {
            Part::Clock => "hear-part-clock",
            Part::FrontBack => "hear-part-frontback",
            Part::Height => "hear-part-height",
            Part::Rating => "hear-part-rating",
        }
    }

    /// The positions of one profile's sounds: (direction, elevation).
    fn positions(self) -> Vec<(f64, f64)> {
        match self {
            Part::Clock => TEST_ANGLES.iter().map(|&a| (a, 0.0)).collect(),
            Part::FrontBack => FRONT_BACK_ANGLES.iter().map(|&a| (a, 0.0)).collect(),
            Part::Height => HEIGHT_TRIALS.to_vec(),
            Part::Rating => vec![(0.0, 0.0)],
        }
    }

    /// The answer list of the part.
    fn answers(self, lang: Lang) -> Vec<String> {
        let keys = |keys: &[&str]| keys.iter().map(|k| t(lang, k).to_string()).collect::<Vec<_>>();
        match self {
            Part::Clock => {
                // "12 Uhr (vorne)", "1 Uhr (rechts vorne …)" … clockwise
                let mut answers: Vec<String> = (0..12)
                    .map(|k| {
                        let clock = tf(lang, "angle-clock", &[("h", (if k == 0 { 12 } else { k }).to_string())]);
                        let direction = angle_text(lang, k as f64 * 30.0);
                        format!("{clock} ({})", direction.split(" – ").next().unwrap_or_default())
                    })
                    .collect();
                answers.push(t(lang, "hear-inside").to_string());
                answers
            }
            Part::FrontBack => keys(&["hear-fb-front", "hear-fb-back", "hear-inside"]),
            Part::Height => keys(&["hear-height-up", "hear-height-level", "hear-height-down", "hear-inside"]),
            Part::Rating => keys(&RATING_KEYS),
        }
    }

    /// The answer for the chosen item of the list.
    fn answer(self, pick: usize) -> Answer {
        match self {
            Part::Clock if pick < INSIDE => Answer::Angle(pick as f64 * 30.0),
            Part::FrontBack if pick < 2 => Answer::Front(pick == 0),
            Part::Height if pick < HEIGHT_ANSWERS.len() => Answer::Elevation(HEIGHT_ANSWERS[pick]),
            Part::Rating => Answer::Rating(pick.min(RATING_KEYS.len() - 1)),
            _ => Answer::Inside,
        }
    }
}

/// The test types of the list (all parts, or one) and their intro texts.
const MODES: [&[Part]; 5] =
    [&[Part::Clock, Part::FrontBack, Part::Height, Part::Rating], &[Part::Clock], &[Part::FrontBack], &[Part::Height], &[Part::Rating]];
const MODE_KEYS: [&str; 5] = ["hear-mode-all", "hear-mode-direction", "hear-mode-frontback", "hear-mode-height", "hear-mode-rating"];
const MODE_INTROS: [&str; 5] = ["hear-intro-all", "hear-intro", "hear-intro-frontback", "hear-intro-height", "hear-intro-rating"];

fn sounds_per_profile(mode: usize) -> usize {
    MODES[mode].iter().map(|p| p.positions().len()).sum()
}

#[derive(Clone)]
struct Candidate {
    id: String,
    name: String,
    path: Option<PathBuf>,
    traits: Option<ProfileTraits>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Answer {
    Angle(f64),
    Elevation(f64),
    Front(bool),
    Rating(usize),
    Inside,
}

struct Trial {
    candidate: usize,
    part: Part,
    angle: f64,
    /// Elevation (deg; 0 outside the height part).
    elevation: f64,
    sound: Arc<AudioBuffer>,
    answer: Option<Answer>,
}

/// What one profile's answers gave.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Score {
    /// Clock part: summed error (deg), front/back confusions, answers, and
    /// for the lateral sounds the summed |sin heard| - |sin true| and count.
    clock_err: f64,
    clock_fb: usize,
    clock_n: usize,
    lat_sum: f64,
    lat_n: usize,
    /// Front/back part: confusions ("inside" counts half), answers.
    fb_conf: f64,
    fb_n: usize,
    /// Height part: summed error (deg), above/below confusions, answers.
    height_err: f64,
    height_ud: usize,
    height_n: usize,
    /// Rating part: the answer (index into RATING_KEYS).
    rating: Option<usize>,
}

impl Score {
    fn clock_mean(&self) -> Option<f64> {
        (self.clock_n > 0).then(|| self.clock_err / self.clock_n as f64)
    }

    fn height_mean(&self) -> Option<f64> {
        (self.height_n > 0).then(|| self.height_err / self.height_n as f64)
    }

    /// Front/back confusions of the clock and front/back parts, answers.
    fn front_back(&self) -> Option<(f64, usize)> {
        let n = self.clock_n + self.fb_n;
        (n > 0).then(|| (self.clock_fb as f64 + self.fb_conf, n))
    }

    /// Mean of |sin heard| - |sin true| of the lateral sounds (negative =
    /// heard nearer the middle), with at least two of them.
    fn lateral_bias(&self) -> Option<f64> {
        (self.lat_n >= 2).then(|| self.lat_sum / self.lat_n as f64)
    }

    /// One number, smaller is better: the mean of the tested parts (each
    /// about 0 = right, 1 = wrong).
    fn error(&self) -> f64 {
        let mut parts = Vec::new();
        if let Some(m) = self.clock_mean() {
            parts.push(m / 90.0);
        }
        if let Some((k, n)) = self.front_back() {
            parts.push(k / n as f64);
        }
        if let Some(m) = self.height_mean() {
            parts.push(m / 75.0 + self.height_ud as f64 / self.height_n as f64);
        }
        if let Some(r) = self.rating {
            parts.push(RATING_PENALTY[r]);
        }
        if parts.is_empty() {
            f64::INFINITY
        } else {
            parts.iter().sum::<f64>() / parts.len() as f64
        }
    }

    fn answered(&self) -> bool {
        self.clock_n + self.fb_n + self.height_n > 0 || self.rating.is_some()
    }
}

enum WorkResult {
    Sounds(Vec<Trial>),
    Downloaded,
    /// One profile of the ranking downloaded to be used (its id).
    DownloadedOne(String),
}

struct Work {
    progress: Mutex<f64>,
    result: Mutex<Option<Result<WorkResult, String>>>,
}

#[derive(PartialEq)]
enum Phase {
    Intro,
    Busy,
    Testing,
    Results,
}

/// A profile the ranking can name: installed, or in the catalog.
#[derive(Clone)]
struct PoolEntry {
    id: String,
    name: String,
    /// Not installed: the catalog entry to download.
    download: Option<catalog::CatalogEntry>,
}

struct Ranked {
    entry: PoolEntry,
    line: String,
}

struct Hear {
    phase: Phase,
    candidates: Vec<Candidate>,
    trials: Vec<Trial>,
    current: usize,
    played: bool,
    work: Option<Arc<Work>>,
    player: Option<Player>,
    /// Every profile tested in this session (id, name, latest score).
    tested: Vec<(String, String, Score)>,
    /// The whole-database ranking, best first.
    ranking: Vec<Ranked>,
    /// Catalog profiles already tested (not offered for a round again).
    tested_catalog: Vec<String>,
    /// Index into MODES.
    mode: usize,
    /// Own sound file instead of the noise.
    own_sound: Option<PathBuf>,
}

/// `seconds` of an own sound file - its loudest part - faded in and out, at
/// the noise's level (-20 dBFS RMS).
fn own_stimulus(path: &Path, seconds: f64) -> Result<AudioBuffer, String> {
    let decoded = engine::decode::decode_file(path).map_err(|e| e.to_string())?;
    let mono = mix::downmix_to_mono(&decoded).channels.swap_remove(0);
    let sr = decoded.sample_rate as usize;
    let window = ((sr as f64 * seconds) as usize).min(mono.len());
    if window < sr / 10 {
        return Err("too short".into());
    }
    let step = (sr / 4).max(1);
    let energy = |a: usize| mono[a..a + window].iter().map(|&v| v as f64 * v as f64).sum::<f64>();
    let start = (0..=mono.len() - window).step_by(step).max_by(|&a, &b| energy(a).total_cmp(&energy(b))).unwrap_or(0);
    let mut x = mono[start..start + window].to_vec();
    let fade = (sr / 50).min(window / 4);
    for k in 0..fade {
        let g = (0.5 - 0.5 * (std::f64::consts::PI * k as f64 / fade as f64).cos()) as f32;
        x[k] *= g;
        x[window - 1 - k] *= g;
    }
    let rms = (x.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / window as f64).sqrt();
    if rms < 1e-5 {
        return Err("silent".into());
    }
    let gain = (0.1 / rms) as f32;
    x.iter_mut().for_each(|v| *v *= gain);
    Ok(AudioBuffer { sample_rate: decoded.sample_rate, channels: vec![x] })
}

/// Pink noise with the given on/off pattern (ms): -20 dBFS RMS while on.
fn pink(seed: u32, bursts: usize, on_ms: usize, off_ms: usize) -> AudioBuffer {
    let sr = engine::MIX_SAMPLE_RATE as usize;
    let burst = sr * on_ms / 1000;
    let gap = sr * off_ms / 1000;
    let fade = sr * 8 / 1000;
    let total = bursts * burst + (bursts - 1) * gap;
    let mut state = seed.wrapping_mul(747796405).wrapping_add(2891336453);
    let mut white = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as f64 / 4294967296.0 * 2.0 - 1.0
    };
    let (mut b0, mut b1, mut b2) = (0.0f64, 0.0f64, 0.0f64);
    let mut x = vec![0.0f32; total];
    for (i, v) in x.iter_mut().enumerate() {
        let w = white();
        b0 = 0.99765 * b0 + w * 0.0990460;
        b1 = 0.96300 * b1 + w * 0.2965164;
        b2 = 0.57000 * b2 + w * 1.0526913;
        let pink = b0 + b1 + b2 + w * 0.1848;
        let k = i % (burst + gap);
        if k >= burst {
            continue;
        }
        let env = if k < fade {
            0.5 - 0.5 * (std::f64::consts::PI * k as f64 / fade as f64).cos()
        } else if k >= burst - fade {
            0.5 - 0.5 * (std::f64::consts::PI * (burst - k) as f64 / fade as f64).cos()
        } else {
            1.0
        };
        *v = (pink * env) as f32;
    }
    let rms = (x.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / (bursts * burst) as f64).sqrt().max(1e-9);
    let gain = 0.1 / rms;
    for v in x.iter_mut() {
        *v = (*v as f64 * gain) as f32;
    }
    AudioBuffer { sample_rate: engine::MIX_SAMPLE_RATE, channels: vec![x] }
}

/// Three bursts of pink noise (180 ms, 120 ms apart), -20 dBFS RMS.
fn stimulus(seed: u32) -> AudioBuffer {
    pink(seed, 3, 180, 120)
}

/// The installed profiles, then the catalog's that are not installed.
fn pool(s: &State) -> Vec<PoolEntry> {
    let mut out: Vec<PoolEntry> =
        s.profiles.iter().map(|e| PoolEntry { id: e.id.clone(), name: e.name.clone(), download: None }).collect();
    for c in catalog::entries() {
        if !s.profiles.iter().any(|p| p.id == c.id) {
            out.push(PoolEntry { id: c.id.clone(), name: c.name.clone(), download: Some(c) });
        }
    }
    out
}

/// Features of a candidate (measured once, in this session, or from its
/// traits only - then the ear shape counts as equal).
fn features_of(id: &str, traits: Option<&ProfileTraits>) -> Option<Features> {
    features::get(id).or_else(|| {
        traits.map(|t| Features {
            itd_us: t.itd_us,
            ild_db: 0.0,
            front_back_db: t.front_back_db,
            height_db: t.height_db,
            notch_hz: 0.0,
            signature: Vec::new(),
        })
    })
}

/// The current profile, Standard, then the profiles most different from
/// those already chosen (installed ones only: nothing is downloaded before
/// the listener asks for it).
fn first_round(s: &State) -> Vec<Candidate> {
    let all: Vec<Candidate> = s
        .profiles
        .iter()
        .map(|e| Candidate { id: e.id.clone(), name: e.name.clone(), path: e.path.clone(), traits: e.traits })
        .collect();
    let feats: Vec<Option<Features>> = all.iter().map(|c| features_of(&c.id, c.traits.as_ref())).collect();
    let mut chosen = vec![profile_index(s).min(all.len() - 1)];
    if chosen[0] != 0 {
        chosen.push(0);
    }
    while chosen.len() < ROUND_PROFILES.min(all.len()) {
        let next = (0..all.len()).filter(|i| !chosen.contains(i) && feats[*i].is_some()).max_by(|&a, &b| {
            let gap = |i: usize| {
                chosen
                    .iter()
                    .filter_map(|&c| Some(features::distance(feats[c].as_ref()?, feats[i].as_ref()?)))
                    .fold(f64::INFINITY, f64::min)
            };
            gap(a).total_cmp(&gap(b))
        });
        match next {
            Some(i) => chosen.push(i),
            None => break,
        }
    }
    chosen.into_iter().map(|i| all[i].clone()).collect()
}

fn options_for(s: &State, id: &str) -> ProfileSettings {
    match s.settings.hrtf_options.get(id) {
        Some(o) => o.engine(id),
        None => ProfileSettings::default_for(id),
    }
}

/// Renders every test sound in the background (each part shuffled on its
/// own, the parts one after the other) and measures the features of the
/// installed profiles that have none yet (own imports).
fn prepare(app: &App, st: &Rc<RefCell<Hear>>) {
    let (candidates, options, mode, own_sound, unmeasured) = {
        let s = app.s.borrow();
        let h = st.borrow();
        let options: Vec<ProfileSettings> = h.candidates.iter().map(|c| options_for(&s, &c.id)).collect();
        let unmeasured: Vec<(String, PathBuf)> = s
            .profiles
            .iter()
            .filter(|e| features::get(&e.id).is_none())
            .filter_map(|e| Some((e.id.clone(), e.path.clone()?)))
            .collect();
        (h.candidates.clone(), options, h.mode, h.own_sound.clone(), unmeasured)
    };
    let work = Arc::new(Work { progress: Mutex::new(0.0), result: Mutex::new(None) });
    {
        let mut h = st.borrow_mut();
        h.phase = Phase::Busy;
        h.work = Some(work.clone());
        h.trials.clear();
        h.current = 0;
        h.played = false;
    }
    std::thread::spawn(move || {
        crate::lower_thread_priority();
        let outcome = std::panic::catch_unwind(|| -> Result<Vec<Trial>, String> {
            let parts = MODES[mode];
            let short = match &own_sound {
                Some(p) => Some(own_stimulus(p, 1.5)?),
                None => None,
            };
            let long = match (&own_sound, parts.contains(&Part::Rating)) {
                (Some(p), true) => Some(own_stimulus(p, RATING_SECONDS)?),
                _ => None,
            };
            let total = (candidates.len() * sounds_per_profile(mode) + unmeasured.len()) as f64;
            let mut done = 0usize;
            let mut by_part: Vec<Vec<Trial>> = parts.iter().map(|_| Vec::new()).collect();
            for (ci, (c, o)) in candidates.iter().zip(&options).enumerate() {
                let profile = match &c.path {
                    None => HrtfProfile::standard(),
                    Some(p) => Arc::new(HrtfProfile::load(p, &c.id).map_err(|e| e.to_string())?),
                };
                if features::get(&c.id).is_none() {
                    features::remember(&c.id, Features::from(&profile.features()));
                }
                let choice = HrtfChoice::new(profile, *o);
                for (pi, &part) in parts.iter().enumerate() {
                    for (ai, (angle, elevation)) in part.positions().into_iter().enumerate() {
                        let mut params = MixParams::new(choice.clone());
                        params.distance = TEST_DISTANCE;
                        let seed = (ci * 31 + pi * 101 + ai * 7 + 1) as u32;
                        let input = if part == Part::Rating {
                            // once around the head, starting in front
                            params.shape = Shape::Circle;
                            params.speed = RATING_SECONDS;
                            params.height = 0.0;
                            match &long {
                                Some(x) => x.clone(),
                                None => pink(seed, 1, (RATING_SECONDS * 1000.0) as usize, 0),
                            }
                        } else {
                            params.shape = Shape::Fixed;
                            params.angle_deg = angle;
                            params.height = TEST_DISTANCE * elevation.to_radians().tan();
                            match &short {
                                Some(x) => x.clone(),
                                None => stimulus(seed),
                            }
                        };
                        let sound = mix::render_mix(&input, &params, Output::Binaural, &|_, _| {});
                        by_part[pi].push(Trial { candidate: ci, part, angle, elevation, sound: Arc::new(sound), answer: None });
                        done += 1;
                        *work.progress.lock().unwrap() = done as f64 / total;
                    }
                }
            }
            for (id, path) in &unmeasured {
                if features::get(id).is_none() {
                    if let Ok(p) = HrtfProfile::load(path, id) {
                        features::remember(id, Features::from(&Arc::new(p).features()));
                    }
                }
                done += 1;
                *work.progress.lock().unwrap() = done as f64 / total;
            }
            // shuffle each part (xorshift seeded by the clock)
            let mut seed = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(7, |d| d.subsec_nanos()) | 1;
            let mut trials = Vec::new();
            for mut list in by_part {
                for i in (1..list.len()).rev() {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    list.swap(i, seed as usize % (i + 1));
                }
                trials.extend(list);
            }
            Ok(trials)
        });
        let result = match outcome {
            Ok(r) => r.map(WorkResult::Sounds),
            Err(_) => Err("crashed".into()),
        };
        *work.result.lock().unwrap() = Some(result);
    });
}

fn circular_error(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(360.0);
    d.min(360.0 - d)
}

/// Per candidate: what its answers gave.
fn scores(h: &Hear) -> Vec<Score> {
    let mut out = vec![Score::default(); h.candidates.len()];
    for tr in &h.trials {
        let Some(answer) = tr.answer else { continue };
        let s = &mut out[tr.candidate];
        match tr.part {
            Part::Clock => {
                s.clock_n += 1;
                match answer {
                    Answer::Angle(a) => {
                        s.clock_err += circular_error(a, tr.angle);
                        let (truth_front, heard_front) = (tr.angle.to_radians().cos(), a.to_radians().cos());
                        if (truth_front > 0.3 && heard_front < -0.3) || (truth_front < -0.3 && heard_front > 0.3) {
                            s.clock_fb += 1;
                        }
                        let side = tr.angle.to_radians().sin().abs();
                        if side > 0.5 {
                            s.lat_sum += a.to_radians().sin().abs() - side;
                            s.lat_n += 1;
                        }
                    }
                    _ => s.clock_err += 90.0,
                }
            }
            Part::FrontBack => {
                s.fb_n += 1;
                let truth_front = tr.angle.to_radians().cos() > 0.0;
                s.fb_conf += match answer {
                    Answer::Front(front) if front == truth_front => 0.0,
                    Answer::Front(_) => 1.0,
                    _ => 0.5,
                };
            }
            Part::Height => {
                s.height_n += 1;
                match answer {
                    Answer::Elevation(a) => {
                        let truth = tr.elevation;
                        s.height_err += (a - truth).abs();
                        if (truth > 10.0 && a < -10.0) || (truth < -10.0 && a > 10.0) {
                            s.height_ud += 1;
                        }
                    }
                    _ => s.height_err += HEIGHT_INSIDE_ERROR,
                }
            }
            Part::Rating => {
                if let Answer::Rating(r) = answer {
                    s.rating = Some(r);
                }
            }
        }
    }
    out
}

/// "im Mittel 25 Grad daneben, vorne/hinten 1 von 12 verwechselt, …"
fn summary(lang: Lang, s: &Score) -> String {
    let mut parts = Vec::new();
    if let Some(m) = s.clock_mean() {
        parts.push(tf(lang, "hear-sum-clock", &[("err", (m.round() as i64).to_string())]));
    }
    if let Some((k, n)) = s.front_back() {
        parts.push(tf(lang, "hear-sum-fb", &[("k", i18n::number(lang, k)), ("n", n.to_string())]));
    }
    if let Some(m) = s.height_mean() {
        parts.push(tf(
            lang,
            "hear-sum-height",
            &[("err", (m.round() as i64).to_string()), ("k", s.height_ud.to_string()), ("n", s.height_n.to_string())],
        ));
    }
    if let Some(r) = s.rating {
        parts.push(tf(lang, "hear-sum-rating", &[("answer", t(lang, RATING_KEYS[r]).to_string())]));
    }
    parts.join(", ")
}

/// Where the listener's ideal profile lies: the tested profiles' features
/// weighted by how well they did, with the head size, front/back and
/// height cue moved where the answers point.
struct Target {
    anchor: Features,
    itd_us: f64,
    front_back_db: f64,
    height_db: f64,
    best_name: String,
    best: Features,
    /// (confusions, answers) that made the front/back or height cue clearer.
    fb_hint: Option<(f64, usize)>,
    height_hint: Option<(usize, usize)>,
    /// Lateral sounds heard nearer the middle (-1) or further out (+1).
    lateral_hint: Option<i8>,
}

fn target(tested: &[(String, String, Score, Features)]) -> Option<Target> {
    let (best_i, best) = tested.iter().enumerate().min_by(|a, b| a.1 .2.error().total_cmp(&b.1 .2.error()))?;
    let e_min = best.2.error();
    let weighted: Vec<(&Features, f64)> = tested.iter().map(|t| (&t.3, (-(t.2.error() - e_min) / 0.15).exp())).collect();
    let anchor = features::weighted_mean(&weighted)?;
    let score = &tested[best_i].2;
    let fb_hint = score.front_back().filter(|(k, n)| k / *n as f64 >= HINT_SHARE);
    let height_hint = (score.height_n > 0
        && (score.height_ud as f64 / score.height_n as f64 >= HINT_SHARE || score.height_mean().unwrap_or(0.0) > 35.0))
        .then_some((score.height_ud, score.height_n));
    let bias = score.lateral_bias().unwrap_or(0.0);
    let lateral_hint = if bias < -LATERAL_STEP {
        Some(-1)
    } else if bias > LATERAL_STEP {
        Some(1)
    } else {
        None
    };
    // heard nearer the middle: the profile's head is too small for this listener
    let itd_shift = (features::ITD_UNIT_US * bias.abs() / LATERAL_STEP).min(2.0 * features::ITD_UNIT_US);
    let itd_us = match lateral_hint {
        Some(-1) => anchor.itd_us + itd_shift,
        Some(_) => anchor.itd_us - itd_shift,
        None => anchor.itd_us,
    };
    Some(Target {
        itd_us,
        front_back_db: anchor.front_back_db + if fb_hint.is_some() { HINT_STEP_DB } else { 0.0 },
        height_db: anchor.height_db + if height_hint.is_some() { HINT_STEP_DB } else { 0.0 },
        best_name: best.1.clone(),
        best: best.3.clone(),
        anchor,
        fb_hint,
        height_hint,
        lateral_hint,
    })
}

fn khz(lang: Lang, hz: f64) -> String {
    i18n::number(lang, (hz / 100.0).round() / 10.0)
}

fn db(lang: Lang, v: f64) -> String {
    i18n::number(lang, (v * 10.0).round() / 10.0)
}

/// Why a profile is where it is in the ranking.
fn reasons(lang: Lang, p: &Features, tested: Option<&Score>, tg: &Target, near_bad: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(s) = tested.filter(|s| s.answered()) {
        out.push(tf(lang, "hear-reason-tested", &[("summary", summary(lang, s))]));
    }
    let itd = (p.itd_us.round() as i64).to_string();
    let goal = (tg.itd_us.round() as i64).to_string();
    let diff = p.itd_us - tg.itd_us;
    out.push(if diff.abs() <= 25.0 {
        tf(lang, "hear-reason-head-same", &[("itd", itd)])
    } else if diff > 0.0 {
        tf(lang, "hear-reason-head-bigger", &[("itd", itd), ("target", goal)])
    } else {
        tf(lang, "hear-reason-head-smaller", &[("itd", itd), ("target", goal)])
    });
    match tg.lateral_hint {
        Some(-1) if diff.abs() <= 25.0 => out.push(t(lang, "hear-reason-lateral-in").to_string()),
        Some(1) if diff.abs() <= 25.0 => out.push(t(lang, "hear-reason-lateral-out").to_string()),
        _ => {}
    }
    // with a hint: clear enough / somewhat clearer / not clearer than the
    // best tested one; without: only a large difference is worth naming
    let cue = |key: &str, weak: &str, other: &str, value: f64, goal: f64, best: f64, hint: Option<(String, String)>| -> Option<String> {
        let values = [("db", db(lang, value)), ("best", db(lang, best))];
        match hint {
            Some((k, n)) if value >= goal - 0.5 => {
                Some(tf(lang, key, &[("db", db(lang, value)), ("best", db(lang, best)), ("k", k), ("n", n)]))
            }
            Some(_) if value > best + 0.3 => Some(tf(lang, other, &values)),
            Some(_) => Some(tf(lang, weak, &values)),
            None if (value - best).abs() > 1.5 => Some(tf(lang, other, &values)),
            None => None,
        }
    };
    out.extend(cue(
        "hear-reason-fb",
        "hear-reason-fb-weak",
        "hear-reason-fb-diff",
        p.front_back_db,
        tg.front_back_db,
        tg.best.front_back_db,
        tg.fb_hint.map(|(k, n)| (i18n::number(lang, k), n.to_string())),
    ));
    out.extend(cue(
        "hear-reason-height",
        "hear-reason-height-weak",
        "hear-reason-height-diff",
        p.height_db,
        tg.height_db,
        tg.best.height_db,
        tg.height_hint.map(|(k, n)| (k.to_string(), n.to_string())),
    ));
    if !p.signature.is_empty() && !tg.anchor.signature.is_empty() && p.notch_hz > 0.0 {
        let notch = khz(lang, p.notch_hz);
        if features::ear_difference_db(&tg.anchor, p) <= 1.0 {
            out.push(tf(lang, "hear-reason-ear-same", &[("name", tg.best_name.clone()), ("khz", notch)]));
        } else {
            out.push(tf(
                lang,
                "hear-reason-ear-diff",
                &[("name", tg.best_name.clone()), ("khz", notch), ("best", khz(lang, tg.best.notch_hz))],
            ));
        }
    }
    if let Some(name) = near_bad {
        out.push(tf(lang, "hear-reason-near-bad", &[("name", name.to_string())]));
    }
    out
}

/// Every profile of the pool that has features, best first: the distance
/// to the ideal, plus what the listening says - a tested profile by its own
/// result, an untested one by the results of tested ones that are very
/// similar to it.
fn rank(lang: Lang, pool: &[PoolEntry], tested: &[(String, String, Score)], traits: &dyn Fn(&str) -> Option<ProfileTraits>) -> Vec<Ranked> {
    let with_features: Vec<(String, String, Score, Features)> = tested
        .iter()
        .filter(|t| t.2.answered())
        .filter_map(|t| Some((t.0.clone(), t.1.clone(), t.2, features_of(&t.0, traits(&t.0).as_ref())?)))
        .collect();
    let Some(tg) = target(&with_features) else { return Vec::new() };
    let e_min = with_features.iter().map(|t| t.2.error()).fold(f64::INFINITY, f64::min);
    let mut ranked: Vec<(f64, &PoolEntry, Features, Option<String>)> = pool
        .iter()
        .filter_map(|e| {
            let f = features_of(&e.id, traits(&e.id).as_ref())?;
            let d = features::distance_to(&tg.anchor, tg.itd_us, tg.front_back_db, tg.height_db, &f);
            let own = with_features.iter().find(|t| t.0 == e.id);
            let (penalty, near_bad) = match own {
                Some(t) => (4.0 * (t.2.error() - e_min), None),
                None => with_features
                    .iter()
                    .map(|t| (4.0 * (t.2.error() - e_min) * (-features::distance(&t.3, &f).powi(2) / 2.0).exp(), Some(t.1.clone())))
                    .max_by(|a, b| a.0.total_cmp(&b.0))
                    .map(|(p, name)| (p, name.filter(|_| p > 0.5)))
                    .unwrap_or((0.0, None)),
            };
            Some((d + penalty, e, f, near_bad))
        })
        .collect();
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
    ranked
        .into_iter()
        .enumerate()
        .map(|(i, (_, e, f, near_bad))| {
            let line = if i < RANKING_SHOWN {
                let own = tested.iter().find(|t| t.0 == e.id).map(|t| &t.2);
                let state = match &e.download {
                    None => t(lang, "hear-rank-installed").to_string(),
                    Some(c) => tf(lang, "hear-rank-download", &[("mb", i18n::number(lang, (c.size as f64 / 1e5).round() / 10.0))]),
                };
                tf(
                    lang,
                    "hear-rank-line",
                    &[
                        ("rank", (i + 1).to_string()),
                        ("name", e.name.clone()),
                        ("state", state),
                        ("reasons", reasons(lang, &f, own, &tg, near_bad.as_deref()).join("; ")),
                    ],
                )
            } else {
                String::new()
            };
            Ranked { entry: e.clone(), line }
        })
        .collect()
}

/// "von sofacoustics.org, Lizenz: …" for the downloads of a question.
fn sources(lang: Lang, entries: &[catalog::CatalogEntry]) -> String {
    let mut hosts: Vec<String> = Vec::new();
    let mut licenses: Vec<String> = Vec::new();
    for c in entries {
        let host = c.url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or("").to_string();
        if !hosts.contains(&host) {
            hosts.push(host);
        }
        if !licenses.contains(&c.license) {
            licenses.push(c.license.clone());
        }
    }
    tf(lang, "hear-sources", &[("hosts", hosts.join(", ")), ("licenses", licenses.join("; "))])
}

/// Downloads catalog profiles into the import folder in the background.
fn download_all(entries: Vec<catalog::CatalogEntry>, dir: PathBuf, work: Arc<Work>, done: WorkResult) {
    std::thread::spawn(move || {
        crate::lower_thread_priority();
        let mut result = Ok(done);
        for (i, c) in entries.iter().enumerate() {
            let target = dir.join(format!("{}.{}", c.id, profiles::EXTENSION));
            if !target.exists() {
                let r = std::panic::catch_unwind(|| catalog::download(c, &target)).unwrap_or_else(|_| Err("crashed".into()));
                if let Err(e) = r {
                    result = Err(e);
                    break;
                }
            }
            *work.progress.lock().unwrap() = (i + 1) as f64 / entries.len() as f64;
        }
        *work.result.lock().unwrap() = Some(result);
    });
}

pub(super) fn hearing_test(app: &App) {
    if app.s.borrow().job.is_some() {
        return;
    }
    if let Some(p) = app.s.borrow_mut().player.as_mut() {
        p.pause();
    }
    let lang = app.s.borrow().lang;
    let candidates = first_round(&app.s.borrow());
    let dialog = Dialog::builder(&app.w.frame, t(lang, "hear-title"))
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .with_size(760, 700)
        .build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let intro_text = move |mode: usize, names: &[String]| {
        tf(
            lang,
            MODE_INTROS[mode],
            &[("n", (names.len() * sounds_per_profile(mode)).to_string()), ("names", names.join(", "))],
        )
    };
    let first_names: Vec<String> = candidates.iter().map(|c| c.name.clone()).collect();
    let intro = StaticText::builder(&dialog).with_label(&intro_text(0, &first_names)).build();
    intro.wrap(700);
    sizer.add(&intro, 0, SizerFlag::All | SizerFlag::Expand, 8);
    // what is tested, with which sound
    let (_, ch_mode) = editors::labelled_choice(&dialog, &sizer, lang, "hear-mode");
    let mode_items: Vec<String> = MODE_KEYS.iter().map(|k| t(lang, k).to_string()).collect();
    set_items(&ch_mode, &mode_items, 0);
    let (_, ch_sound) = editors::labelled_choice(&dialog, &sizer, lang, "hear-sound");
    set_items(&ch_sound, &[t(lang, "hear-sound-noise").to_string(), t(lang, "hear-sound-own").to_string()], 0);
    let btn_play = Button::builder(&dialog).with_label(t(lang, "hear-start")).build();
    sizer.add(&btn_play, 0, SizerFlag::All | SizerFlag::Expand, 8);
    let (lbl_answer, ch_answer) = editors::labelled_choice(&dialog, &sizer, lang, "hear-answer");
    set_items(&ch_answer, &Part::Clock.answers(lang), 0);
    let btn_confirm = Button::builder(&dialog).with_label(t(lang, "hear-confirm")).build();
    sizer.add(&btn_confirm, 0, SizerFlag::All, 6);
    let lbl_results = StaticText::builder(&dialog).with_label(t(lang, "hear-results")).build();
    let results = TextCtrl::builder(&dialog).with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly).build();
    results.set_accessibility_label(&plain(t(lang, "hear-results")));
    sizer.add(&lbl_results, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, 8);
    sizer.add(&results, 1, SizerFlag::All | SizerFlag::Expand, 6);
    let (_, ch_rank) = editors::labelled_choice(&dialog, &sizer, lang, "hear-rank");
    set_items(&ch_rank, &[t(lang, "hear-rank-none").to_string()], 0);
    let btn_use = Button::builder(&dialog).with_label(t(lang, "hear-use")).build();
    let btn_more = Button::builder(&dialog).with_label(t(lang, "hear-more")).build();
    let btn_close = Button::builder(&dialog).with_id(ID_CANCEL).with_label(t(lang, "dlg-close")).build();
    sizer.add_sizer(
        &editors::button_row(&dialog, &[&btn_use, &btn_more, &btn_close]),
        0,
        SizerFlag::All | SizerFlag::AlignRight,
        4,
    );
    dialog.set_sizer(sizer, true);
    dialog.set_escape_id(ID_CANCEL);
    for c in [&ch_answer as &dyn WxWidget, &btn_confirm, &ch_rank, &btn_use, &btn_more] {
        c.enable(false);
    }

    let st = Rc::new(RefCell::new(Hear {
        phase: Phase::Intro,
        candidates,
        trials: Vec::new(),
        current: 0,
        played: false,
        work: None,
        player: None,
        tested: Vec::new(),
        ranking: Vec::new(),
        tested_catalog: Vec::new(),
        mode: 0,
        own_sound: None,
    }));
    // test and sound can be changed before a round
    {
        let st = st.clone();
        ch_mode.on_selection_changed(move |_| {
            let mode = (ch_mode.get_selection().unwrap_or(0) as usize).min(MODES.len() - 1);
            let names = {
                let mut h = st.borrow_mut();
                if matches!(h.phase, Phase::Testing | Phase::Busy) {
                    let m = h.mode;
                    drop(h);
                    ch_mode.set_selection(m as u32);
                    return;
                }
                h.mode = mode;
                h.candidates.iter().map(|c| c.name.clone()).collect::<Vec<_>>()
            };
            intro.set_label(&intro_text(mode, &names));
            intro.wrap(700);
        });
    }
    {
        let st = st.clone();
        ch_sound.on_selection_changed(move |_| {
            if matches!(st.borrow().phase, Phase::Testing | Phase::Busy) {
                let own = st.borrow().own_sound.is_some();
                ch_sound.set_selection(u32::from(own));
                return;
            }
            if ch_sound.get_selection() != Some(1) {
                st.borrow_mut().own_sound = None;
                set_items(&ch_sound, &[t(lang, "hear-sound-noise").to_string(), t(lang, "hear-sound-own").to_string()], 0);
                return;
            }
            let fd = FileDialog::builder(&dialog)
                .with_message(t(lang, "hear-sound-choose"))
                .with_wildcard(t(lang, "file-filter"))
                .with_style(FileDialogStyle::Open | FileDialogStyle::FileMustExist)
                .build();
            let path = (fd.show_modal() == ID_OK).then(|| fd.get_path().map(PathBuf::from)).flatten();
            match path {
                Some(p) => {
                    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    let own = tf(lang, "hear-sound-own-file", &[("name", name)]);
                    set_items(&ch_sound, &[t(lang, "hear-sound-noise").to_string(), own], 1);
                    st.borrow_mut().own_sound = Some(p);
                }
                None => {
                    let own = st.borrow().own_sound.is_some();
                    ch_sound.set_selection(u32::from(own));
                }
            }
        });
    }
    // the play button's name: what comes next (with the part, so a new part
    // is announced); the answer list follows the part
    let play_label = {
        let st = st.clone();
        move || {
            let h = st.borrow();
            let text = match h.phase {
                Phase::Intro | Phase::Results => t(lang, "hear-start").to_string(),
                Phase::Busy => t(lang, "hear-preparing").to_string(),
                Phase::Testing => {
                    let part = h.trials.get(h.current).map_or(Part::Clock, |tr| tr.part);
                    let parts = MODES[h.mode];
                    let index = parts.iter().position(|p| *p == part).unwrap_or(0);
                    tf(
                        lang,
                        "hear-play-part",
                        &[
                            ("p", (index + 1).to_string()),
                            ("parts", parts.len().to_string()),
                            ("part", t(lang, part.key()).to_string()),
                            ("i", (h.current + 1).to_string()),
                            ("n", h.trials.len().to_string()),
                        ],
                    )
                }
            };
            btn_play.set_label(&text);
        }
    };
    let set_answers = {
        let st = st.clone();
        move || {
            let part = {
                let h = st.borrow();
                h.trials.get(h.current).map_or(Part::Clock, |tr| tr.part)
            };
            set_items(&ch_answer, &part.answers(lang), 0);
            let label = if part == Part::Rating { t(lang, "hear-answer-rating") } else { t(lang, "hear-answer") };
            if lbl_answer.get_label() != label {
                lbl_answer.set_label(label);
                ch_answer.set_accessibility_label(&plain(label));
            }
        }
    };
    let show_results = {
        let (st, app) = (st.clone(), app.clone());
        move || {
            let (text, items) = {
                let mut h = st.borrow_mut();
                let sc = scores(&h);
                let round: Vec<(String, String, Score)> =
                    h.candidates.iter().zip(&sc).map(|(c, s)| (c.id.clone(), c.name.clone(), *s)).collect();
                for r in round {
                    match h.tested.iter_mut().find(|t| t.0 == r.0) {
                        Some(t) => *t = r,
                        None => h.tested.push(r),
                    }
                }
                let mut order: Vec<usize> = (0..h.candidates.len()).collect();
                order.sort_by(|&a, &b| sc[a].error().total_cmp(&sc[b].error()));
                let lines: Vec<String> = order
                    .iter()
                    .enumerate()
                    .map(|(rank, &i)| {
                        tf(
                            lang,
                            "hear-result-line2",
                            &[("rank", (rank + 1).to_string()), ("name", h.candidates[i].name.clone()), ("summary", summary(lang, &sc[i]))],
                        )
                    })
                    .collect();
                let best = &h.candidates[order[0]];
                let mut head = tf(lang, "hear-best", &[("name", best.name.clone())]);
                if app.s.borrow().settings.hrtf_profile == best.id {
                    head.push(' ');
                    head.push_str(t(lang, "hear-best-current"));
                }
                let (pool, traits) = {
                    let s = app.s.borrow();
                    let traits: std::collections::HashMap<String, ProfileTraits> = s
                        .profiles
                        .iter()
                        .filter_map(|e| Some((e.id.clone(), e.traits?)))
                        .chain(catalog::entries().into_iter().map(|c| (c.id.clone(), c.traits())))
                        .collect();
                    (pool(&s), traits)
                };
                let ranking = rank(lang, &pool, &h.tested, &|id| traits.get(id).copied());
                let shown: Vec<String> = ranking.iter().take(RANKING_SHOWN).map(|r| r.line.clone()).collect();
                let rank_head = tf(lang, "hear-ranking-head", &[("n", ranking.len().to_string())]);
                h.ranking = ranking;
                h.phase = Phase::Results;
                (
                    format!(
                        "{head}\n\n{}\n{}\n\n{rank_head}\n{}\n\n{}",
                        t(lang, "hear-tested-head"),
                        lines.join("\n"),
                        shown.join("\n"),
                        t(lang, "hear-more-hint")
                    ),
                    shown,
                )
            };
            results.set_value(&text.replace('\n', "\r\n"));
            if items.is_empty() {
                set_items(&ch_rank, &[t(lang, "hear-rank-none").to_string()], 0);
            } else {
                set_items(&ch_rank, &items, 0);
                ch_rank.enable(true);
                btn_use.enable(true);
                btn_more.enable(true);
            }
            results.set_focus();
            results.set_insertion_point(0);
            enable_unless_focused(&ch_answer, false);
            enable_unless_focused(&btn_confirm, false);
        }
    };
    {
        let (st, app, play_label) = (st.clone(), app.clone(), play_label.clone());
        btn_play.on_click(move |_| {
            let phase_testing = st.borrow().phase == Phase::Testing;
            if !phase_testing {
                if st.borrow().phase == Phase::Busy {
                    return;
                }
                prepare(&app, &st);
                play_label();
                return;
            }
            let sound = {
                let h = st.borrow();
                h.trials.get(h.current).map(|tr| tr.sound.clone())
            };
            let Some(sound) = sound else { return };
            let mut player = Player::new(sound);
            if let Err(e) = player.play() {
                message(&dialog, &tf(lang, "play-error", &[("error", e)]), t(lang, "error-title"), true);
                return;
            }
            {
                let mut h = st.borrow_mut();
                h.player = Some(player);
                h.played = true;
            }
            ch_answer.enable(true);
            btn_confirm.enable(true);
        });
    }
    {
        let (st, play_label, show_results, set_answers) = (st.clone(), play_label.clone(), show_results.clone(), set_answers.clone());
        btn_confirm.on_click(move |_| {
            if st.borrow().phase != Phase::Testing {
                return;
            }
            if !st.borrow().played {
                message(&dialog, t(lang, "hear-play-first"), t(lang, "app-title"), false);
                btn_play.set_focus();
                return;
            }
            let pick = ch_answer.get_selection().unwrap_or(0) as usize;
            let (finished, part_changed) = {
                let mut h = st.borrow_mut();
                let i = h.current;
                let part = h.trials[i].part;
                h.trials[i].answer = Some(part.answer(pick));
                h.current += 1;
                h.played = false;
                h.player = None;
                let finished = h.current >= h.trials.len();
                (finished, !finished && h.trials[h.current].part != part)
            };
            if finished {
                show_results();
                play_label();
            } else {
                play_label();
                if part_changed {
                    set_answers();
                } else {
                    ch_answer.set_selection(0);
                }
                btn_play.set_focus();
            }
        });
    }
    {
        let (st, app) = (st.clone(), app.clone());
        btn_use.on_click(move |_| {
            let entry = {
                let h = st.borrow();
                if h.phase == Phase::Busy {
                    return;
                }
                let pick = ch_rank.get_selection().unwrap_or(0) as usize;
                h.ranking.get(pick).map(|r| r.entry.clone())
            };
            let Some(entry) = entry else { return };
            if let Some(c) = &entry.download {
                let question = tf(
                    lang,
                    "hear-download-one",
                    &[
                        ("name", c.name.clone()),
                        ("mb", i18n::number(lang, (c.size as f64 / 1e5).round() / 10.0)),
                        ("sources", sources(lang, std::slice::from_ref(c))),
                    ],
                );
                if !confirm(&app, &dialog, &question) {
                    return;
                }
                let Some(dir) = profiles::import_dir() else { return };
                let work = Arc::new(Work { progress: Mutex::new(0.0), result: Mutex::new(None) });
                {
                    let mut h = st.borrow_mut();
                    h.phase = Phase::Busy;
                    h.work = Some(work.clone());
                }
                btn_play.set_label(t(lang, "hear-downloading"));
                download_all(vec![c.clone()], dir, work, WorkResult::DownloadedOne(entry.id.clone()));
                return;
            }
            use_profile(&app, &dialog, lang, &entry.id);
        });
    }
    {
        let (st, app, play_label) = (st.clone(), app.clone(), play_label.clone());
        btn_more.on_click(move |_| {
            let (best, next) = {
                let h = st.borrow();
                if h.phase == Phase::Busy {
                    return;
                }
                // the best tested one, and the best-ranked ones not tested yet
                let best = h
                    .tested
                    .iter()
                    .filter(|t| t.2.answered())
                    .min_by(|a, b| a.2.error().total_cmp(&b.2.error()))
                    .map(|t| t.0.clone());
                let next: Vec<PoolEntry> = h
                    .ranking
                    .iter()
                    .filter(|r| !h.tested.iter().any(|t| t.0 == r.entry.id) && !h.tested_catalog.contains(&r.entry.id))
                    .take(MORE_PROFILES)
                    .map(|r| r.entry.clone())
                    .collect();
                (best, next)
            };
            let Some(best) = best else { return };
            if next.is_empty() {
                message(&dialog, t(lang, "hear-no-more"), t(lang, "app-title"), false);
                return;
            }
            let downloads: Vec<catalog::CatalogEntry> = next.iter().filter_map(|e| e.download.clone()).collect();
            let names: Vec<String> = next.iter().map(|e| e.name.clone()).collect();
            if !downloads.is_empty() {
                let mb = downloads.iter().map(|c| c.size).sum::<u64>() as f64 / 1e6;
                let dl_names: Vec<String> = downloads.iter().map(|c| c.name.clone()).collect();
                let question = tf(
                    lang,
                    "hear-more-question2",
                    &[
                        ("names", names.join(", ")),
                        ("downloads", dl_names.join(", ")),
                        ("mb", i18n::number(lang, (mb * 10.0).round() / 10.0)),
                        ("sources", sources(lang, &downloads)),
                    ],
                );
                if !confirm(&app, &dialog, &question) {
                    return;
                }
            }
            let dir = profiles::import_dir();
            if !downloads.is_empty() && dir.is_none() {
                return;
            }
            let candidates: Vec<Candidate> = {
                let s = app.s.borrow();
                let installed = |id: &str| s.profiles.iter().find(|p| p.id == id);
                let mut out = Vec::new();
                if let Some(p) = installed(&best) {
                    out.push(Candidate { id: p.id.clone(), name: p.name.clone(), path: p.path.clone(), traits: p.traits });
                }
                for e in &next {
                    match (&e.download, installed(&e.id)) {
                        (None, Some(p)) => {
                            out.push(Candidate { id: p.id.clone(), name: p.name.clone(), path: p.path.clone(), traits: p.traits })
                        }
                        (Some(c), _) => out.push(Candidate {
                            id: c.id.clone(),
                            name: c.name.clone(),
                            path: dir.as_ref().map(|d| d.join(format!("{}.{}", c.id, profiles::EXTENSION))),
                            traits: Some(c.traits()),
                        }),
                        (None, None) => {}
                    }
                }
                out
            };
            {
                let mut h = st.borrow_mut();
                h.tested_catalog.extend(next.iter().map(|e| e.id.clone()));
                h.candidates = candidates;
            }
            if downloads.is_empty() {
                prepare(&app, &st);
                play_label();
                btn_play.set_focus();
                return;
            }
            let work = Arc::new(Work { progress: Mutex::new(0.0), result: Mutex::new(None) });
            {
                let mut h = st.borrow_mut();
                h.phase = Phase::Busy;
                h.work = Some(work.clone());
            }
            btn_play.set_label(t(lang, "hear-downloading"));
            btn_play.set_focus();
            download_all(downloads, dir.unwrap_or_default(), work, WorkResult::Downloaded);
        });
    }
    {
        let st = st.clone();
        btn_close.on_click(move |_| {
            st.borrow_mut().player = None;
            dialog.end_modal(ID_CANCEL);
        });
    }
    let timer = Timer::new(&dialog);
    {
        let (st, app, play_label, set_answers) = (st.clone(), app.clone(), play_label.clone(), set_answers.clone());
        timer.on_tick(move |_| {
            let Some(work) = st.borrow().work.clone() else {
                return;
            };
            let result = work.result.lock().unwrap().take();
            let Some(result) = result else { return };
            st.borrow_mut().work = None;
            match result {
                Ok(WorkResult::Sounds(trials)) => {
                    {
                        let mut h = st.borrow_mut();
                        h.trials = trials;
                        h.current = 0;
                        h.phase = Phase::Testing;
                    }
                    results.set_value("");
                    set_items(&ch_rank, &[t(lang, "hear-rank-none").to_string()], 0);
                    enable_unless_focused(&ch_rank, false);
                    enable_unless_focused(&btn_use, false);
                    enable_unless_focused(&btn_more, false);
                    set_answers();
                    play_label();
                    btn_play.set_focus();
                }
                Ok(WorkResult::Downloaded) => {
                    {
                        let mut s = app.s.borrow_mut();
                        s.profiles = profiles::discover();
                    }
                    rebuild_menu(&app);
                    prepare(&app, &st);
                    play_label();
                }
                Ok(WorkResult::DownloadedOne(id)) => {
                    {
                        let mut s = app.s.borrow_mut();
                        s.profiles = profiles::discover();
                    }
                    rebuild_menu(&app);
                    {
                        let mut h = st.borrow_mut();
                        h.phase = Phase::Results;
                        // installed now
                        for r in h.ranking.iter_mut().filter(|r| r.entry.id == id) {
                            r.entry.download = None;
                        }
                    }
                    play_label();
                    use_profile(&app, &dialog, lang, &id);
                }
                Err(e) => {
                    let had_results = !st.borrow().ranking.is_empty();
                    st.borrow_mut().phase = if had_results { Phase::Results } else { Phase::Intro };
                    play_label();
                    message(&dialog, &tf(lang, "hear-error", &[("error", e)]), t(lang, "error-title"), true);
                }
            }
        });
    }
    timer.start(100, false);
    btn_play.set_focus();
    dialog.show_modal();
    timer.stop();
    st.borrow_mut().player = None;
    dialog.destroy();
    let _ = &ch_mode;
}

/// Selects an installed profile and says so.
fn use_profile(app: &App, dialog: &Dialog, lang: Lang, id: &str) {
    let index = app.s.borrow().profiles.iter().position(|e| e.id == id);
    let Some(index) = index else { return };
    select_profile(app, index);
    if let Some(menu) = app.w.frame.get_menu_bar() {
        menu.check_item(ID_PROFILE_BASE + profile_index(&app.s.borrow()) as i32, true);
    }
    let name = app.s.borrow().profiles.get(index).map(|e| e.name.clone()).unwrap_or_default();
    message(dialog, &tf(lang, "hear-used", &[("name", name)]), t(lang, "app-title"), false);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hear(candidates: usize, trials: Vec<(usize, Part, f64, f64, Option<Answer>)>) -> Hear {
        let empty = Arc::new(AudioBuffer { sample_rate: 48000, channels: vec![Vec::new()] });
        Hear {
            phase: Phase::Testing,
            candidates: (0..candidates)
                .map(|i| Candidate { id: format!("p{i}"), name: format!("P{i}"), path: None, traits: None })
                .collect(),
            trials: trials
                .into_iter()
                .map(|(candidate, part, angle, elevation, answer)| Trial {
                    candidate,
                    part,
                    angle,
                    elevation,
                    sound: empty.clone(),
                    answer,
                })
                .collect(),
            current: 0,
            played: false,
            work: None,
            player: None,
            tested: Vec::new(),
            ranking: Vec::new(),
            tested_catalog: Vec::new(),
            mode: 0,
            own_sound: None,
        }
    }

    /// Height part: the error is the difference of the elevations, above
    /// for below counts as a confusion, "inside" as 60 degrees.
    #[test]
    fn height_scoring() {
        let h = hear(
            1,
            vec![
                (0, Part::Height, 0.0, -35.0, Some(Answer::Elevation(40.0))),
                (0, Part::Height, 0.0, 0.0, Some(Answer::Elevation(0.0))),
                (0, Part::Height, 0.0, 40.0, Some(Answer::Inside)),
            ],
        );
        let s = scores(&h)[0];
        assert_eq!((s.height_ud, s.height_n), (1, 3));
        assert!((s.height_mean().unwrap() - (75.0 + 0.0 + 60.0) / 3.0).abs() < 1e-9);
    }

    /// An own file gives its loudest stretch at -20 dBFS RMS.
    #[test]
    fn own_sound_excerpt() {
        let dir = std::env::temp_dir().join(format!("m3d-hear-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.wav");
        // 1 s quiet, 5 s loud sine
        let sr = 48000usize;
        let x: Vec<f32> = (0..6 * sr).map(|i| if i < sr { 0.001 } else { 0.5 } * (i as f32 * 0.05).sin()).collect();
        let buf = AudioBuffer { sample_rate: sr as u32, channels: vec![x] };
        std::fs::write(&path, engine::encode::encode_wav(&buf, None)).unwrap();
        for seconds in [1.5, RATING_SECONDS] {
            let s = own_stimulus(&path, seconds).unwrap();
            assert_eq!(s.channels[0].len(), (sr as f64 * seconds) as usize);
            let rms = (s.channels[0].iter().map(|&v| v as f64 * v as f64).sum::<f64>() / s.channels[0].len() as f64).sqrt();
            assert!((20.0 * rms.log10() + 20.0).abs() < 0.2, "{rms}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scoring() {
        assert_eq!(circular_error(350.0, 10.0), 20.0);
        assert_eq!(circular_error(0.0, 180.0), 180.0);
        let h = hear(
            2,
            vec![
                // profile 0: exact, 30 degrees off, inside the head
                (0, Part::Clock, 0.0, 0.0, Some(Answer::Angle(0.0))),
                (0, Part::Clock, 60.0, 0.0, Some(Answer::Angle(90.0))),
                (0, Part::Clock, 120.0, 0.0, Some(Answer::Inside)),
                // profile 1: front/back swapped twice
                (1, Part::Clock, 0.0, 0.0, Some(Answer::Angle(180.0))),
                (1, Part::Clock, 300.0, 0.0, Some(Answer::Angle(240.0))),
                (1, Part::Clock, 180.0, 0.0, None), // not answered yet
                // front/back part: right, wrong, inside (half)
                (1, Part::FrontBack, 20.0, 0.0, Some(Answer::Front(true))),
                (1, Part::FrontBack, 160.0, 0.0, Some(Answer::Front(true))),
                (1, Part::FrontBack, 180.0, 0.0, Some(Answer::Inside)),
                (1, Part::Rating, 0.0, 0.0, Some(Answer::Rating(2))),
            ],
        );
        let s = scores(&h);
        assert_eq!((s[0].clock_mean(), s[0].clock_fb, s[0].clock_n), (Some(40.0), 0, 3));
        // 60 deg heard at 90: more to the side (|sin 90| - |sin 60|)
        assert_eq!(s[0].lat_n, 1);
        assert!((s[0].lat_sum - (1.0 - 60f64.to_radians().sin())).abs() < 1e-9);
        assert_eq!((s[1].clock_n, s[1].clock_fb), (2, 2));
        assert!((s[1].clock_mean().unwrap() - 120.0).abs() < 1e-9);
        assert_eq!(s[1].front_back(), Some((2.0 + 1.5, 5)));
        assert_eq!(s[1].rating, Some(2));
        assert!(s[0].error() < s[1].error());
        assert_eq!(Score::default().error(), f64::INFINITY);
    }

    #[test]
    fn stimulus_is_three_bursts_at_minus_20_db() {
        let x = &stimulus(7).channels[0];
        let sr = engine::MIX_SAMPLE_RATE as usize;
        assert_eq!(x.len(), sr * (3 * 180 + 2 * 120) / 1000);
        // silence between the bursts
        let gap = sr * 180 / 1000 + sr * 60 / 1000;
        assert_eq!(x[gap], 0.0);
        let burst = sr * 180 / 1000;
        let rms = (x.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / (3 * burst) as f64).sqrt();
        assert!((20.0 * rms.log10() + 20.0).abs() < 0.1, "{rms}");
        assert!(x.iter().all(|v| v.abs() < 1.0));
        let long = &pink(3, 1, 4000, 0).channels[0];
        assert_eq!(long.len(), sr * 4);
    }

    fn feat(itd: f64, fb: f64, height: f64, sig: f64) -> Features {
        Features { itd_us: itd, ild_db: 10.0, front_back_db: fb, height_db: height, notch_hz: 8000.0, signature: vec![sig; 24] }
    }

    fn entry(id: &str) -> PoolEntry {
        PoolEntry { id: id.into(), name: id.to_uppercase(), download: None }
    }

    fn score(clock_err: f64, fb: usize) -> Score {
        Score { clock_err: clock_err * 6.0, clock_fb: fb, clock_n: 6, ..Default::default() }
    }

    /// The ranking: near the best tested profile first, front/back
    /// confusions move it to clearer front/back cues, a profile very similar
    /// to a badly tested one goes down.
    #[test]
    fn ranking_follows_the_answers() {
        for (id, f) in [
            ("t-good", feat(640.0, 4.0, 3.0, 0.0)),
            ("t-bad", feat(760.0, 4.0, 3.0, 4.0)),
            ("near-good", feat(650.0, 4.2, 3.0, 0.3)),
            ("near-bad", feat(755.0, 4.0, 3.0, 3.8)),
            ("clear-fb", feat(645.0, 5.5, 3.0, 0.2)),
            ("far", feat(500.0, 2.0, 6.0, -3.0)),
        ] {
            features::remember(id, f);
        }
        let pool: Vec<PoolEntry> = ["t-good", "t-bad", "near-good", "near-bad", "clear-fb", "far"].iter().map(|i| entry(i)).collect();
        let none = |_: &str| -> Option<ProfileTraits> { None };
        let names = |r: &[Ranked]| r.iter().map(|r| r.entry.id.clone()).collect::<Vec<_>>();
        // few confusions: the good one and its neighbour first, the bad
        // one's neighbour after the far one is not required, but behind the good ones
        let tested = vec![("t-good".to_string(), "T-GOOD".to_string(), score(20.0, 0)), ("t-bad".into(), "T-BAD".into(), score(80.0, 3))];
        let r = rank(Lang::De, &pool, &tested, &none);
        let order = names(&r);
        assert_eq!(&order[..2], &["t-good", "near-good"], "{order:?}");
        let pos = |id: &str| order.iter().position(|o| o == id).unwrap();
        assert!(pos("near-bad") > pos("clear-fb") && pos("t-bad") > pos("clear-fb"), "{order:?}");
        assert!(r[0].line.starts_with("1. T-GOOD") && r[0].line.contains("selbst getestet"), "{}", r[0].line);
        let near_bad_line = &r[pos("near-bad")].line;
        assert!(near_bad_line.contains("T-BAD"), "{near_bad_line}");
        // the good one confused front and back 3 of 6 times: clearer cues first
        let tested = vec![("t-good".to_string(), "T-GOOD".to_string(), score(30.0, 3)), ("t-bad".into(), "T-BAD".into(), score(80.0, 3))];
        let r = rank(Lang::De, &pool, &tested, &none);
        assert_eq!(r[0].entry.id, "clear-fb", "{:?}", names(&r));
        assert!(r[0].line.contains("verwechselt"), "{}", r[0].line);
    }
}
