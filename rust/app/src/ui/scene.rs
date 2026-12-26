//! Scenes (.m3dscene, JSON): the sources of a mix - their files, level,
//! start and movement - together with the room, profile, effect strengths,
//! equalizer, sound optimization and loudspeaker emulation, and the own
//! paths and room they use, so a scene can be
//! continued later or passed on. Files inside the scene's folder are stored
//! relative to it (the folder can be moved or sent as a whole).
//!
//! Opening: the opened file is loaded as usual, the further sources one
//! after the other (`State::pending_scene`, continued in job_finished).

use super::*;
use crate::settings::{AutoToneSettings, SpeakerSettings, UserPath, UserRoom};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const FORMAT: &str = "3d-audio-mixer-scene";
pub const EXTENSION: &str = "m3dscene";

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
struct SceneFile {
    format: String,
    version: u32,
    sources: Vec<SceneEntry>,
    reverb_enabled: bool,
    reverb_preset: String,
    hrtf_profile: String,
    doppler: f64,
    reverb_gain_db: f64,
    mono_downmix: bool,
    /// Equalizer and sound optimization (scenes before 1.5.0 have neither:
    /// both off, the gains and strengths stay as they are).
    eq_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    eq_gains: Option<Vec<f64>>,
    auto_tone_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    auto_tone: Option<AutoToneSettings>,
    /// Loudspeaker emulation (scenes before 1.9.0: off, the device stays).
    speaker_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    speaker: Option<SpeakerSettings>,
    paths: Vec<UserPath>,
    rooms: Vec<UserRoom>,
}

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
struct SceneEntry {
    file: String,
    gain_db: f64,
    start: f64,
    shape: String,
    angle: f64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    centre: bool,
    clockwise: bool,
    speed: f64,
    distance: f64,
    height: f64,
    path: String,
    path_duration: f64,
    path_after: String,
}

impl SceneEntry {
    fn new(file: String, gain_db: f64, start: f64, m: &Movement) -> SceneEntry {
        SceneEntry {
            file,
            gain_db,
            start,
            shape: m.shape.clone(),
            angle: m.angle,
            centre: m.centre,
            clockwise: m.clockwise,
            speed: m.speed,
            distance: m.distance,
            height: m.height,
            path: m.path.clone(),
            path_duration: m.path_duration,
            path_after: m.path_after.clone(),
        }
    }

    fn movement(&self) -> Movement {
        Movement {
            shape: self.shape.clone(),
            angle: self.angle,
            centre: self.centre,
            clockwise: self.clockwise,
            speed: self.speed,
            distance: self.distance,
            height: self.height,
            path: self.path.clone(),
            path_duration: self.path_duration,
            path_after: self.path_after.clone(),
        }
    }
}

/// A further source still to be loaded for an opened scene.
pub(super) struct PendingSource {
    pub path: PathBuf,
    pub movement: Movement,
    pub gain_db: f64,
    pub start: f64,
}

/// The file as stored: relative if it lies in the scene's folder (also
/// when one of the two is written differently, e.g. as a short 8.3 name).
fn stored_name(file: &Path, scene_dir: &Path) -> String {
    let relative = |f: &Path, d: &Path| match f.strip_prefix(d) {
        Ok(rel) if !rel.as_os_str().is_empty() => Some(rel.to_string_lossy().to_string()),
        _ => None,
    };
    relative(file, scene_dir)
        .or_else(|| {
            let (f, d) = (std::fs::canonicalize(file).ok()?, std::fs::canonicalize(scene_dir).ok()?);
            relative(&f, &d)
        })
        .unwrap_or_else(|| file.to_string_lossy().to_string())
}

/// The stored file found again: relative to the scene, absolute, or at
/// least its name next to the scene.
fn resolve(stored: &str, scene_dir: &Path) -> Option<PathBuf> {
    let p = Path::new(stored);
    let candidates = [scene_dir.join(p), p.to_path_buf(), scene_dir.join(p.file_name().unwrap_or_default())];
    candidates.into_iter().find(|c| c.is_file())
}

pub(super) fn save(app: &App) {
    let (lang, dir, default_name, has_audio) = {
        let s = app.s.borrow();
        let dir = s
            .file_path
            .as_ref()
            .and_then(|p| p.parent())
            .map(|p| p.to_string_lossy().to_string())
            .or_else(|| s.settings.last_dir.clone())
            .unwrap_or_default();
        let stem = s.file_path.as_ref().and_then(|p| p.file_stem()).map(|n| n.to_string_lossy().to_string());
        (s.lang, dir, stem.unwrap_or_else(|| "3d-audio-scene".into()), s.audio.is_some() && s.file_path.is_some())
    };
    if !has_audio {
        message(&app.w.frame, t(lang, "status-select-file"), t(lang, "app-title"), false);
        return;
    }
    let fd = FileDialog::builder(&app.w.frame)
        .with_message(t(lang, "scene-save-title"))
        .with_wildcard(t(lang, "scene-filter"))
        .with_default_dir(&dir)
        .with_default_file(&format!("{default_name}.{EXTENSION}"))
        .with_style(FileDialogStyle::Save | FileDialogStyle::OverwritePrompt)
        .build();
    if fd.show_modal() != ID_OK {
        return;
    }
    let Some(mut path) = fd.get_path().map(PathBuf::from) else {
        return;
    };
    if path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()) != Some(EXTENSION.into()) {
        let mut os = path.into_os_string();
        os.push(format!(".{EXTENSION}"));
        path = PathBuf::from(os);
    }
    let scene_dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let file = {
        let s = app.s.borrow();
        let main_file = s.file_path.clone().unwrap_or_default();
        let mut sources = vec![SceneEntry::new(stored_name(&main_file, &scene_dir), 0.0, 0.0, &main_movement(&s))];
        for (i, x) in s.extra_sources.iter().enumerate() {
            let movement = if s.active_source == i + 1 { Movement::of(&s.settings) } else { x.movement.clone() };
            let file = x.path.as_deref().map(|p| stored_name(p, &scene_dir)).unwrap_or_else(|| x.name.clone());
            sources.push(SceneEntry::new(file, x.gain_db, x.start, &movement));
        }
        // the own paths and room the scene uses
        let used_paths: Vec<UserPath> = s
            .settings
            .user_paths
            .iter()
            .filter(|p| sources.iter().any(|e| e.path.strip_prefix("own:") == Some(p.name.as_str())))
            .cloned()
            .collect();
        let used_rooms: Vec<UserRoom> = s
            .settings
            .user_rooms
            .iter()
            .filter(|r| s.settings.reverb_preset.strip_prefix(OWN) == Some(r.name.as_str()))
            .cloned()
            .collect();
        SceneFile {
            format: FORMAT.into(),
            version: 1,
            sources,
            reverb_enabled: s.settings.reverb_enabled,
            reverb_preset: s.settings.reverb_preset.clone(),
            hrtf_profile: s.settings.hrtf_profile.clone(),
            doppler: s.settings.doppler,
            reverb_gain_db: s.settings.reverb_gain_db,
            mono_downmix: s.settings.mono_downmix,
            eq_enabled: s.settings.eq_enabled,
            eq_gains: Some(s.settings.eq_gains.clone()),
            auto_tone_enabled: s.settings.auto_tone_enabled,
            auto_tone: Some(s.settings.auto_tone.clone()),
            speaker_enabled: s.settings.speaker_enabled,
            speaker: Some(s.settings.speaker.clone()),
            paths: used_paths,
            rooms: used_rooms,
        }
    };
    let result = serde_json::to_string_pretty(&file)
        .map_err(|e| e.to_string())
        .and_then(|text| std::fs::write(&path, text).map_err(|e| e.to_string()));
    match result {
        Ok(()) => {
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            message(&app.w.frame, &tf(lang, "scene-saved", &[("name", name)]), t(lang, "app-title"), false);
        }
        Err(e) => message(&app.w.frame, &tf(lang, "save-error", &[("error", e)]), t(lang, "error-title"), true),
    }
}

pub(super) fn open(app: &App) {
    let (lang, dir, busy) = {
        let s = app.s.borrow();
        (s.lang, s.settings.last_dir.clone().unwrap_or_default(), s.job.is_some())
    };
    if busy {
        return;
    }
    let fd = FileDialog::builder(&app.w.frame)
        .with_message(t(lang, "scene-open-title"))
        .with_wildcard(t(lang, "scene-filter"))
        .with_default_dir(&dir)
        .with_style(FileDialogStyle::Open | FileDialogStyle::FileMustExist)
        .build();
    if fd.show_modal() != ID_OK {
        return;
    }
    if let Some(path) = fd.get_path().map(PathBuf::from) {
        open_path(app, &path);
    }
}

/// Reads a scene; the sources and own paths/rooms are checked like the
/// settings file's entries.
fn read(path: &Path) -> Result<SceneFile, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&bytes);
    let value: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    if value.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err("not a 3D Audio Mixer scene".into());
    }
    let mut file: SceneFile = serde_json::from_value(value).map_err(|e| e.to_string())?;
    file.sources.retain(|e| !e.file.trim().is_empty());
    if file.sources.is_empty() {
        return Err("the scene has no sources".into());
    }
    // ranges like the settings file
    let mut check = Settings {
        user_paths: std::mem::take(&mut file.paths),
        user_rooms: std::mem::take(&mut file.rooms),
        doppler: file.doppler,
        reverb_gain_db: file.reverb_gain_db,
        eq_gains: file.eq_gains.clone().unwrap_or_default(),
        auto_tone: file.auto_tone.clone().unwrap_or_default(),
        speaker: file.speaker.clone().unwrap_or_default(),
        ..Settings::default()
    };
    check.sanitize();
    file.paths = check.user_paths;
    file.rooms = check.user_rooms;
    file.doppler = check.doppler;
    file.reverb_gain_db = check.reverb_gain_db;
    if file.eq_gains.is_some() {
        file.eq_gains = Some(check.eq_gains);
    }
    if file.auto_tone.is_some() {
        file.auto_tone = Some(check.auto_tone);
    }
    if file.speaker.is_some() {
        file.speaker = Some(check.speaker);
    }
    for e in file.sources.iter_mut() {
        let mut m = Settings {
            shape: e.shape.clone(),
            angle: e.angle,
            speed: e.speed,
            distance: e.distance,
            height: e.height,
            path_duration: e.path_duration,
            path_after: e.path_after.clone(),
            ..Settings::default()
        };
        m.sanitize();
        if Shape::from_key(&e.shape).is_none() {
            e.shape = Settings::default().shape;
        }
        (e.angle, e.speed, e.distance, e.height, e.path_duration, e.path_after) =
            (m.angle, m.speed, m.distance, m.height, m.path_duration, m.path_after);
        e.gain_db = if e.gain_db.is_finite() { e.gain_db.clamp(-60.0, 24.0) } else { 0.0 };
        e.start = if e.start.is_finite() { e.start.clamp(0.0, 36000.0) } else { 0.0 };
    }
    Ok(file)
}

/// Same content (as JSON)?
fn same<T: Serialize>(a: &T, b: &T) -> bool {
    serde_json::to_value(a).ok() == serde_json::to_value(b).ok()
}

/// `name`, or "name (2)" … if another entry has it.
fn free_name(taken: &[String], name: &str) -> String {
    let used = |n: &str| taken.iter().any(|t| t.to_lowercase() == n.to_lowercase());
    if !used(name) {
        return name.to_string();
    }
    (2..10000).map(|k| format!("{name} ({k})")).find(|n| !used(n)).unwrap_or_else(|| name.to_string())
}

pub(super) fn open_path(app: &App, path: &Path) {
    let lang = app.s.borrow().lang;
    if app.s.borrow().job.is_some() {
        return;
    }
    let mut file = match read(path) {
        Ok(f) => f,
        Err(e) => {
            message(&app.w.frame, &tf(lang, "scene-error", &[("error", e)]), t(lang, "error-title"), true);
            return;
        }
    };
    let scene_dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    // the files
    let mut missing = Vec::new();
    let mut found: Vec<(PathBuf, SceneEntry)> = Vec::new();
    for e in &file.sources {
        match resolve(&e.file, &scene_dir) {
            Some(p) => found.push((p, e.clone())),
            None => missing.push(e.file.clone()),
        }
    }
    if resolve(&file.sources[0].file, &scene_dir).is_none() {
        message(&app.w.frame, &tf(lang, "scene-missing", &[("files", missing.join("\n"))]), t(lang, "error-title"), true);
        return;
    }
    // own paths and room: the same ones are used, different ones with the
    // same name are added under a new name
    let mut notes = Vec::new();
    {
        let mut s = app.s.borrow_mut();
        let mut path_names: HashMap<String, String> = HashMap::new();
        for mut p in std::mem::take(&mut file.paths) {
            if s.settings.user_paths.iter().any(|x| x.name.to_lowercase() == p.name.to_lowercase() && same(x, &p)) {
                continue;
            }
            let taken: Vec<String> = s.settings.user_paths.iter().map(|x| x.name.clone()).collect();
            let new = free_name(&taken, &p.name);
            if new != p.name {
                notes.push(format!("{} → {new}", p.name));
            }
            path_names.insert(p.name.clone(), new.clone());
            p.name = new;
            if p.leave_body() {
                notes.push(tf(lang, "paths-body-moved", &[("names", p.name.clone())]));
            }
            s.settings.user_paths.push(p);
        }
        let mut room_names: HashMap<String, String> = HashMap::new();
        for mut r in std::mem::take(&mut file.rooms) {
            if s.settings.user_rooms.iter().any(|x| x.name.to_lowercase() == r.name.to_lowercase() && same(x, &r)) {
                continue;
            }
            let taken: Vec<String> = s.settings.user_rooms.iter().map(|x| x.name.clone()).collect();
            let new = free_name(&taken, &r.name);
            if new != r.name {
                notes.push(format!("{} → {new}", r.name));
            }
            room_names.insert(r.name.clone(), new.clone());
            r.name = new;
            s.settings.user_rooms.push(r);
        }
        s.settings.user_paths.sort_by_key(|p| p.name.to_lowercase());
        s.settings.user_rooms.sort_by_key(|r| r.name.to_lowercase());
        for (_, e) in found.iter_mut() {
            if let Some(n) = e.path.strip_prefix("own:").and_then(|n| path_names.get(n)) {
                e.path = format!("own:{n}");
            }
        }
        if let Some(n) = file.reverb_preset.strip_prefix(OWN).and_then(|n| room_names.get(n)) {
            file.reverb_preset = format!("{OWN}{n}");
        }
        // the mix settings
        s.settings.reverb_enabled = file.reverb_enabled;
        if resolve_preset(&s.settings, &file.reverb_preset).is_some() {
            s.settings.reverb_preset = file.reverb_preset.clone();
        }
        if s.profiles.iter().any(|p| p.id == file.hrtf_profile) {
            s.settings.hrtf_profile = file.hrtf_profile.clone();
        } else if !file.hrtf_profile.is_empty() {
            notes.push(t(lang, "preset-profile-missing").to_string());
        }
        s.settings.doppler = file.doppler;
        s.settings.reverb_gain_db = file.reverb_gain_db;
        s.settings.mono_downmix = file.mono_downmix;
        s.settings.eq_enabled = file.eq_enabled;
        if let Some(g) = &file.eq_gains {
            s.settings.eq_gains = g.clone();
        }
        s.settings.auto_tone_enabled = file.auto_tone_enabled;
        if let Some(a) = &file.auto_tone {
            s.settings.auto_tone = a.clone();
        }
        s.settings.speaker_enabled = file.speaker_enabled;
        if let Some(sp) = &file.speaker {
            s.settings.speaker = sp.clone();
        }
        // the sources: the first one's movement in the window, the others
        // loaded after it
        s.extra_sources.clear();
        s.active_source = 0;
        s.main_movement = None;
        let mut entries = found.into_iter();
        let (main_path, main) = entries.next().expect("first source found");
        main.movement().apply(&mut s.settings);
        s.pending_scene = entries
            .map(|(p, e)| scene::PendingSource { path: p, movement: e.movement(), gain_db: e.gain_db, start: e.start })
            .collect();
        s.scene_notes = notes.clone();
        if !missing.is_empty() {
            s.scene_notes.push(tf(lang, "scene-missing", &[("files", missing.join("\n"))]));
        }
        s.file_path = Some(main_path);
    }
    fill_source_choice(app);
    sync_checkboxes(app);
    apply_texts(app);
    rebuild_menu(app);
    let main_path = app.s.borrow().file_path.clone().unwrap_or_default();
    load_file(app, main_path);
}

/// After a source of a scene was loaded: the next one, or the end (then
/// the first source is shown and anything worth knowing is said).
pub(super) fn continue_loading(app: &App) {
    let next = {
        let mut s = app.s.borrow_mut();
        if s.pending_scene.is_empty() {
            None
        } else {
            Some(s.pending_scene.remove(0))
        }
    };
    match next {
        Some(p) => load_extra(app, p),
        None => {
            let notes = std::mem::take(&mut app.s.borrow_mut().scene_notes);
            if !notes.is_empty() {
                let lang = app.s.borrow().lang;
                message(&app.w.frame, &notes.join("\n\n"), t(lang, "app-title"), false);
            }
        }
    }
}

fn load_extra(app: &App, p: PendingSource) {
    let name = p.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    {
        let mut s = app.s.borrow_mut();
        s.file_status = FileStatus::Loading(name);
        s.loading_extra = Some((p.path.clone(), p.movement, p.gain_db, p.start, true));
    }
    update_file_label(app);
    let shared = start_job(app, JobKind::DecodeExtra);
    let path = p.path;
    std::thread::spawn(move || {
        crate::lower_thread_priority();
        let result = match std::panic::catch_unwind(|| decode::decode_file(&path)) {
            Ok(Ok(buffer)) => JobResult::Decoded(buffer),
            Ok(Err(_)) | Err(_) => {
                JobResult::Failed(path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())
            }
        };
        *shared.result.lock().unwrap() = Some(result);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_relative_to_the_scene() {
        let dir = Path::new(r"C:\Music\Scene");
        assert_eq!(stored_name(Path::new(r"C:\Music\Scene\a.wav"), dir), "a.wav");
        assert_eq!(stored_name(Path::new(r"C:\Music\Scene\sub\b.wav"), dir), r"sub\b.wav");
        assert_eq!(stored_name(Path::new(r"D:\Other\c.wav"), dir), r"D:\Other\c.wav");
    }

    #[test]
    fn scene_round_trip_and_ranges() {
        let tmp = std::env::temp_dir().join(format!("m3d-scene-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("x.m3dscene");
        let text = r#"{"format":"3d-audio-mixer-scene","version":1,
            "sources":[{"file":"a.wav","shape":"fixed","angle":400,"centre":true,"distance":1e9},
                       {"file":"","shape":"circle"},
                       {"file":"b.wav","shape":"nonsense","gain_db":-100,"start":-3}],
            "doppler":7,"paths":[{"name":"p","points":[{"angle":10,"distance":2,"height":0,"route":"shortest"}]}],
            "eq_enabled":true,"eq_gains":[20,-3],"auto_tone_enabled":true,"auto_tone":{"room":5,"speech":true},
            "speaker_enabled":true,"speaker":{"low_hz":1,"volume":"max","radiation":"nonsense"}}"#;
        std::fs::write(&path, text).unwrap();
        let f = read(&path).unwrap();
        assert_eq!(f.sources.len(), 2);
        assert_eq!(f.sources[0].angle, 40.0);
        assert!(f.sources[0].centre);
        assert_eq!(f.sources[0].distance, 100.0);
        assert_eq!(f.sources[1].shape, "circle");
        assert_eq!(f.sources[1].gain_db, -60.0);
        assert_eq!(f.sources[1].start, 0.0);
        assert_eq!(f.doppler, 1.0);
        assert_eq!(f.paths.len(), 1);
        assert!(f.eq_enabled && f.auto_tone_enabled);
        assert_eq!(f.eq_gains.as_deref(), Some(&[12.0, -3.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0][..]));
        let a = f.auto_tone.unwrap();
        assert_eq!((a.room, a.file, a.speech), (1.0, 0.6, true));
        assert!(f.speaker_enabled);
        let sp = f.speaker.unwrap();
        let d = SpeakerSettings::default();
        assert_eq!((sp.low_hz, sp.volume.as_str(), sp.radiation.as_str()), (20.0, "max", d.radiation.as_str()));
        // an older scene: both off, nothing else touched
        std::fs::write(&path, r#"{"format":"3d-audio-mixer-scene","sources":[{"file":"a.wav"}]}"#).unwrap();
        let f = read(&path).unwrap();
        assert!(!f.eq_enabled && !f.auto_tone_enabled && f.eq_gains.is_none() && f.auto_tone.is_none());
        assert!(!f.speaker_enabled && f.speaker.is_none());
        std::fs::write(&path, r#"{"format":"other"}"#).unwrap();
        assert!(read(&path).is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
