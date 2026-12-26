//! Main window. Built for screen readers (NVDA/JAWS): only native Windows
//! controls, every control has an accessible name, hints are accessible
//! descriptions, values are spoken as full text ("1,25 Meter über den
//! Ohren"), and status changes are announced by renaming the focused
//! button (screen readers speak name changes of the focused control) or by
//! moving the focus.

mod autoeq;
mod batch;
mod control;
#[cfg(test)]
pub(crate) use control::SPEEDS as CONTROL_SPEEDS;
mod editors;
mod hearing;
mod live;
mod scene;
mod share;
mod speaker;
mod tone;
mod tracking;
#[cfg(feature = "update")]
mod update;

use crate::i18n::{self, plain, t, tf, Lang};
use crate::player::Player;
use crate::settings::{self, LoadProblem, Settings, FORMATS};
use crate::{catalog, paths, profiles};
use engine::mix::{MixParams, Output, SceneSource, Stage};
use engine::path::{AfterEnd, Shape};
use engine::presets::{self, Preset};
use engine::profile::{HrtfChoice, HrtfProfile, ProfileInfo, ProfileSettings};
use engine::speakers::Layout;
use engine::{decode, encode, hrtf, mix, room, AudioBuffer};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use wxdragon::accessible::{AccObjectType, Accessible};
use wxdragon::prelude::*;
use wxdragon::timer::Timer;

const SPEED_MIN: f64 = 1.0;
const SPEED_MAX: f64 = 30.0;
const SPEED_STEP: f64 = 0.5;
const SLIDER_STEP: f64 = 0.25;
const DISTANCE_MIN: f64 = 0.5;
const DISTANCE_MAX: f64 = 10.0; // without a room
const ROOM_DISTANCE_MAX: f64 = 30.0; // big rooms only sound big from far away
const HEIGHT_MIN: f64 = -2.0;
const HEIGHT_MAX: f64 = 4.0;

const ID_OPEN: i32 = ID_HIGHEST + 1;
const ID_MIX: i32 = ID_HIGHEST + 2;
const ID_SAVE: i32 = ID_HIGHEST + 3;
const ID_EXIT: i32 = ID_HIGHEST + 4;
const ID_PLAY: i32 = ID_HIGHEST + 5;
const ID_STOP: i32 = ID_HIGHEST + 6;
const ID_LANG_AUTO: i32 = ID_HIGHEST + 7;
const ID_GUIDE: i32 = ID_HIGHEST + 9;
const ID_ABOUT: i32 = ID_HIGHEST + 10;
const ID_CHANGELOG: i32 = ID_HIGHEST + 11;
const ID_IMPORT: i32 = ID_HIGHEST + 12;
const ID_HEIGHT_CORRECTION: i32 = ID_HIGHEST + 13;
const ID_PRESET_SAVE: i32 = ID_HIGHEST + 14;
const ID_BROWSE: i32 = ID_HIGHEST + 15;
const ID_EFFECTS: i32 = ID_HIGHEST + 16;
const ID_PATHS: i32 = ID_HIGHEST + 17;
const ID_ROOMS: i32 = ID_HIGHEST + 18;
const ID_FB_BASE: i32 = ID_HIGHEST + 20; // + index into FRONT_BACK_LEVELS
const ID_SETTINGS_FILE: i32 = ID_HIGHEST + 24;
const ID_SETTINGS_RELOAD: i32 = ID_HIGHEST + 25;
const ID_SETTINGS_FOLDER: i32 = ID_HIGHEST + 26;
const ID_SOURCE_ADD: i32 = ID_HIGHEST + 27;
const ID_SOURCE_LEVEL: i32 = ID_HIGHEST + 28;
const ID_SOURCE_REMOVE: i32 = ID_HIGHEST + 29;
const ID_BATCH: i32 = ID_HIGHEST + 30;
const ID_LIVE: i32 = ID_HIGHEST + 31;
const ID_HEARING: i32 = ID_HIGHEST + 32;
const ID_SHARE_EXPORT: i32 = ID_HIGHEST + 33;
const ID_SHARE_IMPORT: i32 = ID_HIGHEST + 34;
const ID_AUTOEQ_IMPORT: i32 = ID_HIGHEST + 35;
const ID_AUTOEQ_SEARCH: i32 = ID_HIGHEST + 36;
// +37 and +38 stay reserved for the update check (feature "update").
#[cfg(feature = "update")]
const ID_UPDATE_CHECK: i32 = ID_HIGHEST + 37;
#[cfg(feature = "update")]
const ID_UPDATE_AUTO: i32 = ID_HIGHEST + 38;
const ID_SCENE_OPEN: i32 = ID_HIGHEST + 8;
const ID_SCENE_SAVE: i32 = ID_HIGHEST + 19;
const ID_SPEAKER_PREVIEW: i32 = ID_HIGHEST + 39;
const ID_TRACKING: i32 = ID_HIGHEST + 5001;
const ID_TONE: i32 = ID_HIGHEST + 5002;
const ID_CONTROL: i32 = ID_HIGHEST + 5003;
const ID_SPEAKER: i32 = ID_HIGHEST + 5004;
const ID_GAMEPAD_HELP: i32 = ID_HIGHEST + 5005;
const ID_DIFFUSE_FIELD: i32 = ID_HIGHEST + 5006;
const ID_OWN_HEADPHONE_BASE: i32 = ID_HIGHEST + 4000; // + index into user_headphones
const ID_OWN_HEADPHONE_DELETE_BASE: i32 = ID_HIGHEST + 4500;
const ID_HEADPHONE_BASE: i32 = ID_HIGHEST + 40; // 0 = off, 1.. = HEADPHONES
const ID_LANG_BASE: i32 = ID_HIGHEST + 60; // + index into Lang::ALL
const ID_PROFILE_BASE: i32 = ID_HIGHEST + 100; // + index into the profile list
const ID_PRESET_LOAD_BASE: i32 = ID_HIGHEST + 1200; // + index into user_presets
const ID_PRESET_DELETE_BASE: i32 = ID_HIGHEST + 1600;
/// Source directions for fixed / approach (0 = front, clockwise).
const ANGLES: [f64; 24] = [
    0.0, 15.0, 30.0, 45.0, 60.0, 75.0, 90.0, 105.0, 120.0, 135.0, 150.0, 165.0, 180.0, 195.0, 210.0, 225.0, 240.0, 255.0, 270.0,
    285.0, 300.0, 315.0, 330.0, 345.0,
];
const FRONT_BACK_LEVELS: [(f64, &str); 4] =
    [(0.0, "menu-fb-off"), (0.4, "menu-fb-weak"), (0.75, "menu-fb-normal"), (1.25, "menu-fb-strong")];
/// Doppler strengths offered (share of the physical pitch change).
const DOPPLER_LEVELS: [f64; 7] = [0.0, 0.1, 0.2, 0.35, 0.5, 0.75, 1.0];
/// Reverb strengths offered (dB) with the words describing them.
const REVERB_GAINS: [(f64, &str); 9] = [
    (-12.0, "gain-much-less"),
    (-9.0, "gain-clearly-less"),
    (-6.0, "gain-less"),
    (-3.0, "gain-bit-less"),
    (0.0, "gain-normal"),
    (3.0, "gain-bit-more"),
    (6.0, "gain-more"),
    (9.0, "gain-clearly-more"),
    (12.0, "gain-much-more"),
];
/// Prefix of own rooms in the reverb preset setting.
const OWN: &str = "own:";

#[derive(Clone, Copy)]
struct Widgets {
    frame: Frame,
    panel: ScrolledWindow,
    btn_open: Button,
    chk_mono: CheckBox,
    box_3d: StaticBox,
    lbl_profile: StaticText,
    lbl_source: StaticText,
    ch_source: Choice,
    lbl_shape: StaticText,
    ch_shape: Choice,
    // own path
    lbl_path: StaticText,
    ch_path: Choice,
    lbl_path_info: StaticText,
    btn_path_edit: Button,
    lbl_duration: StaticText,
    ch_duration: Choice,
    lbl_after: StaticText,
    ch_after: Choice,
    // the other shapes
    lbl_angle: StaticText,
    ch_angle: Choice,
    lbl_direction: StaticText,
    ch_direction: Choice,
    lbl_speed: StaticText,
    ch_speed: Choice,
    lbl_distance: StaticText,
    ch_distance: Choice,
    lbl_distance_hint: StaticText,
    lbl_height: StaticText,
    ch_height: Choice,
    lbl_height_hint: StaticText,
    box_reverb: StaticBox,
    chk_reverb: CheckBox,
    lbl_preset: StaticText,
    ch_preset: Choice,
    btn_process: Button,
    lbl_progress: StaticText,
    gauge: Gauge,
    box_result: StaticBox,
    btn_play: Button,
    btn_stop: Button,
    btn_back: Button,
    btn_forward: Button,
    sl_position: Slider,
    lbl_position: StaticText,
    lbl_format: StaticText,
    ch_format: Choice,
    btn_save: Button,
    box_more: StaticBox,
    btn_tone: Button,
    btn_speaker: Button,
    btn_control: Button,
    btn_tracking: Button,
}

/// Marker payload for a cancelled mix (unwinds out of the engine).
struct Cancelled;

#[derive(Clone, Copy, PartialEq, Eq)]
enum JobKind {
    Decode,
    /// A further source of the mix.
    DecodeExtra,
    Mix,
    Save,
    Import,
    Download,
    /// AutoEq: the list of the database, then one headphone's file.
    AutoEqIndex,
    AutoEqFile,
    /// The installer of a new version.
    #[cfg(feature = "update")]
    UpdateDownload,
}

enum JobResult {
    Decoded(AudioBuffer),
    /// The mix, its computing time, (loudspeaker preview) the loudspeaker
    /// mix with its format, and what equalizer and optimization did.
    Mixed(AudioBuffer, f64, Option<(String, AudioBuffer)>, Option<engine::tone::ToneReport>),
    Saved(String),
    Imported(String, String), // id, name
    AutoEqIndex(Vec<autoeq::IndexEntry>),
    AutoEqFile(String, String), // name, text
    #[cfg(feature = "update")]
    UpdateReady(PathBuf),
    Cancelled,
    Failed(String),
}

/// What a source does in the mix: its movement (the window's 3D settings
/// below "Bewegung"). The room, profile and effects belong to the whole mix.
#[derive(Clone, Debug)]
struct Movement {
    shape: String,
    angle: f64,
    centre: bool,
    clockwise: bool,
    speed: f64,
    distance: f64,
    height: f64,
    path: String,
    path_duration: f64,
    path_after: String,
}

impl Movement {
    fn of(s: &Settings) -> Movement {
        Movement {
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
        }
    }
    fn apply(&self, s: &mut Settings) {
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
    }
}

/// A further source of the mix (the first one is the opened audio file).
struct ExtraSource {
    name: String,
    /// Where it was loaded from (for scenes).
    path: Option<PathBuf>,
    audio: Arc<AudioBuffer>,
    movement: Movement,
    gain_db: f64,
    start: f64,
}

struct JobShared {
    progress: Mutex<(Stage, f64)>,
    cancel: AtomicBool,
    result: Mutex<Option<JobResult>>,
}

struct Job {
    kind: JobKind,
    shared: Arc<JobShared>,
    last_stage: Option<Stage>,
    last_percent: i32,
}

enum FileStatus {
    None,
    Loading(String),
    Selected(String, f64),
}

struct State {
    lang: Lang,
    settings: Settings,
    audio: Option<Arc<AudioBuffer>>,
    file_path: Option<PathBuf>,
    file_status: FileStatus,
    speeds: Vec<f64>,
    distances: Vec<f64>,
    heights: Vec<f64>,
    distance_items: Vec<String>,
    height_items: Vec<String>,
    /// Settings values behind the items of the path list ("ex:…"/"own:…").
    path_keys: Vec<String>,
    /// Settings values behind the items of the reverb preset list.
    preset_keys: Vec<String>,
    job: Option<Job>,
    mix: Option<Arc<AudioBuffer>>,
    mix_info: Option<(f64, f64)>, // duration, computing time
    player: Option<Player>,
    save_status: Option<String>,
    profiles: Vec<profiles::Entry>,
    loaded_profiles: HashMap<String, Arc<HrtfProfile>>,
    /// Modification time of the settings file after our last write/read.
    settings_mtime: Option<SystemTime>,
    last_file_check: Instant,
    extra_sources: Vec<ExtraSource>,
    /// Source whose movement the window shows (0 = the opened file).
    active_source: usize,
    /// The opened file's movement while another source is shown.
    main_movement: Option<Movement>,
    /// Sources and settings of the last mix (for the loudspeaker formats,
    /// which are computed when saving).
    last_scene: Option<Arc<Vec<SceneSource>>>,
    /// A running update check (in the background, without blocking jobs);
    /// true = started by the user (also report "no update").
    #[cfg(feature = "update")]
    update_check: Option<(bool, update::CheckHandle)>,
    /// The loudspeaker mix behind a loudspeaker preview (format, mix):
    /// saved as it is instead of being computed again.
    speaker_mix: Option<(String, Arc<AudioBuffer>)>,
    /// Head tracking (started by "Listen with head movement"): OpenTrack
    /// over UDP and/or the webcam, both write into `head_pose`.
    tracker: Option<crate::tracking::Tracker>,
    webcam: Option<crate::tracking::Webcam>,
    head_pose: Arc<engine::virtualize::HeadPose>,
    tracking_invert: Arc<AtomicBool>,
    /// Further sources of an opened scene still to be loaded.
    pending_scene: Vec<scene::PendingSource>,
    /// Said when the scene is loaded (renamed paths, missing files).
    scene_notes: Vec<String>,
    /// The further source being loaded: file, movement, level, start, and
    /// whether it belongs to a scene.
    loading_extra: Option<(PathBuf, Movement, f64, f64, bool)>,
    /// What equalizer and sound optimization did in the last mix (text of
    /// the sound dialog; None: nothing mixed yet).
    tone_report: Option<String>,
    /// The live renderers' input played through the emulated device (file,
    /// device, mono), kept for the next opening (ui/speaker.rs).
    live_mono: Option<(std::sync::Weak<AudioBuffer>, engine::speaker::Speaker, Arc<Vec<f32>>)>,
}

struct Ctx {
    w: Widgets,
    s: RefCell<State>,
    timer: RefCell<Option<Timer<Frame>>>,
}

type App = Rc<Ctx>;

fn steps(min: f64, max: f64, step: f64) -> Vec<f64> {
    let mut v = Vec::new();
    let mut i = 0;
    loop {
        let x = min + step * i as f64;
        if x > max + 1e-9 {
            break;
        }
        v.push((x * 1000.0).round() / 1000.0);
        i += 1;
    }
    v
}

fn nearest(values: &[f64], target: f64) -> usize {
    let mut best = 0;
    for (i, v) in values.iter().enumerate() {
        if (v - target).abs() < (values[best] - target).abs() {
            best = i;
        }
    }
    best
}

fn set_items(choice: &Choice, items: &[String], selection: usize) {
    choice.clear();
    for item in items {
        choice.append(item);
    }
    choice.set_selection(selection as u32);
}

fn message(parent: &dyn WxWidget, text: &str, caption: &str, error: bool) {
    let style = if error {
        MessageDialogStyle::OK | MessageDialogStyle::IconError
    } else {
        MessageDialogStyle::OK | MessageDialogStyle::IconInformation
    };
    MessageDialog::builder(parent, text, caption).with_style(style).build().show_modal();
}

pub fn start() {
    let (settings, load_problem) = settings::load();
    let frame = Frame::builder().with_title("3D Audio Mixer").with_size(Size::new(720, 820)).build();
    // Scrollable: the content is taller than small screens; wx scrolls the
    // focused control into view (before, the save button lay outside the
    // window - invisible and treated as hidden by Windows).
    let panel = ScrolledWindow::builder(&frame).build();
    let root = BoxSizer::builder(Orientation::Vertical).build();
    let pad = 6;
    let flags = SizerFlag::All | SizerFlag::Expand;

    let btn_open = Button::builder(&panel).with_label("-").build();
    root.add(&btn_open, 0, flags, pad);
    let chk_mono = CheckBox::builder(&panel).with_label("-").build();
    root.add(&chk_mono, 0, flags, pad);

    // 3D settings (controls are children of the group box, so screen
    // readers announce the group when entering it). Creation order = tab
    // order: the own-path controls come right after the shape; they are
    // shown instead of direction, speed, distance and height.
    let sizer_3d = StaticBoxSizerBuilder::new_with_label(Orientation::Vertical, &panel, "-").build();
    let box_3d = sizer_3d.get_static_box().expect("static box");
    let label = |parent: &StaticBox| StaticText::builder(parent).with_label("-").build();
    let lbl_profile = label(&box_3d);
    let lbl_source = label(&box_3d);
    let ch_source = Choice::builder(&box_3d).build();
    let lbl_shape = label(&box_3d);
    let ch_shape = Choice::builder(&box_3d).build();
    let lbl_path = label(&box_3d);
    let ch_path = Choice::builder(&box_3d).build();
    let lbl_path_info = label(&box_3d);
    let btn_path_edit = Button::builder(&box_3d).with_label("-").build();
    let lbl_duration = label(&box_3d);
    let ch_duration = Choice::builder(&box_3d).build();
    let lbl_after = label(&box_3d);
    let ch_after = Choice::builder(&box_3d).build();
    let lbl_angle = label(&box_3d);
    let ch_angle = Choice::builder(&box_3d).build();
    let lbl_direction = label(&box_3d);
    let ch_direction = Choice::builder(&box_3d).build();
    let lbl_speed = label(&box_3d);
    let ch_speed = Choice::builder(&box_3d).build();
    let lbl_distance = label(&box_3d);
    let ch_distance = Choice::builder(&box_3d).build();
    let lbl_distance_hint = label(&box_3d);
    let lbl_height = label(&box_3d);
    let ch_height = Choice::builder(&box_3d).build();
    let lbl_height_hint = label(&box_3d);
    sizer_3d.add(&lbl_profile, 0, flags, pad);
    sizer_3d.add(&lbl_source, 0, flags, pad);
    sizer_3d.add(&ch_source, 0, flags, pad);
    sizer_3d.add(&lbl_shape, 0, flags, pad);
    sizer_3d.add(&ch_shape, 0, flags, pad);
    sizer_3d.add(&lbl_path, 0, flags, pad);
    sizer_3d.add(&ch_path, 0, flags, pad);
    sizer_3d.add(&lbl_path_info, 0, flags, pad);
    sizer_3d.add(&btn_path_edit, 0, SizerFlag::All, pad);
    sizer_3d.add(&lbl_duration, 0, flags, pad);
    sizer_3d.add(&ch_duration, 0, flags, pad);
    sizer_3d.add(&lbl_after, 0, flags, pad);
    sizer_3d.add(&ch_after, 0, flags, pad);
    sizer_3d.add(&lbl_angle, 0, flags, pad);
    sizer_3d.add(&ch_angle, 0, flags, pad);
    sizer_3d.add(&lbl_direction, 0, flags, pad);
    sizer_3d.add(&ch_direction, 0, flags, pad);
    sizer_3d.add(&lbl_speed, 0, flags, pad);
    sizer_3d.add(&ch_speed, 0, flags, pad);
    sizer_3d.add(&lbl_distance, 0, flags, pad);
    sizer_3d.add(&ch_distance, 0, flags, pad);
    sizer_3d.add(&lbl_distance_hint, 0, flags, pad);
    sizer_3d.add(&lbl_height, 0, flags, pad);
    sizer_3d.add(&ch_height, 0, flags, pad);
    sizer_3d.add(&lbl_height_hint, 0, flags, pad);
    root.add_sizer(&sizer_3d, 0, flags, pad);

    let sizer_reverb = StaticBoxSizerBuilder::new_with_label(Orientation::Vertical, &panel, "-").build();
    let box_reverb = sizer_reverb.get_static_box().expect("static box");
    let chk_reverb = CheckBox::builder(&box_reverb).with_label("-").build();
    let lbl_preset = StaticText::builder(&box_reverb).with_label("-").build();
    let ch_preset = Choice::builder(&box_reverb).build();
    sizer_reverb.add(&chk_reverb, 0, flags, pad);
    sizer_reverb.add(&lbl_preset, 0, flags, pad);
    sizer_reverb.add(&ch_preset, 0, flags, pad);
    root.add_sizer(&sizer_reverb, 0, flags, pad);

    let btn_process = Button::builder(&panel).with_label("-").build();
    root.add(&btn_process, 0, flags, pad);
    let lbl_progress = StaticText::builder(&panel).with_label("").build();
    root.add(&lbl_progress, 0, flags, pad);
    let gauge = Gauge::builder(&panel).with_range(100).build();
    root.add(&gauge, 0, flags, pad);

    let sizer_result = StaticBoxSizerBuilder::new_with_label(Orientation::Vertical, &panel, "-").build();
    let box_result = sizer_result.get_static_box().expect("static box");
    let row = BoxSizer::builder(Orientation::Horizontal).build();
    let btn_play = Button::builder(&box_result).with_label("-").build();
    let btn_stop = Button::builder(&box_result).with_label("-").build();
    let btn_back = Button::builder(&box_result).with_label("-").build();
    let btn_forward = Button::builder(&box_result).with_label("-").build();
    row.add(&btn_play, 0, SizerFlag::All, pad);
    row.add(&btn_stop, 0, SizerFlag::All, pad);
    row.add(&btn_back, 0, SizerFlag::All, pad);
    row.add(&btn_forward, 0, SizerFlag::All, pad);
    // the playback position as a slider (user wish 1.12.0: "so ein
    // Schieberegler"); its accessible value says the position in words, the keys
    // are its own (update_slider, slider_jump)
    let sl_position = Slider::builder(&box_result).with_value(0).with_min_value(0).with_max_value(1).build();
    let lbl_position = StaticText::builder(&box_result).with_label("").build();
    let lbl_format = StaticText::builder(&box_result).with_label("-").build();
    let ch_format = Choice::builder(&box_result).build();
    let btn_save = Button::builder(&box_result).with_label("-").build();
    sizer_result.add_sizer(&row, 0, SizerFlag::All, 0);
    sizer_result.add(&sl_position, 0, flags, pad);
    sizer_result.add(&lbl_position, 0, flags, pad);
    sizer_result.add(&lbl_format, 0, flags, pad);
    sizer_result.add(&ch_format, 0, flags, pad);
    sizer_result.add(&btn_save, 0, flags, pad);
    root.add_sizer(&sizer_result, 0, flags, pad);

    // Functions of the menus as buttons as well (user report: the loudspeaker
    // emulation was not found in the Settings menu). No Alt letters - the
    // main window has hardly any left - the labels name the Ctrl key.
    let sizer_more = StaticBoxSizerBuilder::new_with_label(Orientation::Vertical, &panel, "-").build();
    let box_more = sizer_more.get_static_box().expect("static box");
    let btn_speaker = Button::builder(&box_more).with_label("-").build();
    let btn_tone = Button::builder(&box_more).with_label("-").build();
    let btn_control = Button::builder(&box_more).with_label("-").build();
    let btn_tracking = Button::builder(&box_more).with_label("-").build();
    for b in [&btn_speaker, &btn_tone, &btn_control, &btn_tracking] {
        sizer_more.add(b, 0, flags, pad);
    }
    root.add_sizer(&sizer_more, 0, flags, pad);

    panel.set_sizer(root, true);
    panel.set_scroll_rate(0, 12);

    let w = Widgets {
        frame,
        panel,
        btn_open,
        chk_mono,
        box_3d,
        lbl_profile,
        lbl_source,
        ch_source,
        lbl_shape,
        ch_shape,
        lbl_path,
        ch_path,
        lbl_path_info,
        btn_path_edit,
        lbl_duration,
        ch_duration,
        lbl_after,
        ch_after,
        lbl_angle,
        ch_angle,
        lbl_direction,
        ch_direction,
        lbl_speed,
        ch_speed,
        lbl_distance,
        ch_distance,
        lbl_distance_hint,
        lbl_height,
        ch_height,
        lbl_height_hint,
        box_reverb,
        chk_reverb,
        lbl_preset,
        ch_preset,
        btn_process,
        lbl_progress,
        gauge,
        box_result,
        btn_play,
        btn_stop,
        btn_back,
        btn_forward,
        sl_position,
        lbl_position,
        lbl_format,
        ch_format,
        btn_save,
        box_more,
        btn_tone,
        btn_speaker,
        btn_control,
        btn_tracking,
    };

    // No question at the first start any more: the Windows language (or
    // English), changeable under Settings > Language.
    let state = State {
        lang: settings.language(),
        speeds: steps(SPEED_MIN, SPEED_MAX, SPEED_STEP),
        distances: Vec::new(),
        heights: Vec::new(),
        distance_items: Vec::new(),
        height_items: Vec::new(),
        path_keys: Vec::new(),
        preset_keys: Vec::new(),
        audio: None,
        file_path: None,
        file_status: FileStatus::None,
        job: None,
        mix: None,
        mix_info: None,
        player: None,
        save_status: None,
        settings,
        profiles: profiles::discover(),
        loaded_profiles: HashMap::new(),
        settings_mtime: None,
        last_file_check: Instant::now(),
        extra_sources: Vec::new(),
        active_source: 0,
        main_movement: None,
        last_scene: None,
        #[cfg(feature = "update")]
        update_check: None,
        speaker_mix: None,
        tracker: None,
        webcam: None,
        head_pose: engine::virtualize::HeadPose::new(),
        tracking_invert: Arc::new(AtomicBool::new(false)),
        pending_scene: Vec::new(),
        scene_notes: Vec::new(),
        loading_extra: None,
        tone_report: None,
        live_mono: None,
    };
    let app: App = Rc::new(Ctx { w, s: RefCell::new(state), timer: RefCell::new(None) });

    sync_checkboxes(&app);
    apply_texts(&app);
    bind_events(&app);
    save_settings(&app);

    let timer = Timer::new(&frame);
    {
        let app = app.clone();
        timer.on_tick(move |_| poll(&app));
    }
    timer.start(100, false);
    *app.timer.borrow_mut() = Some(timer);

    frame.show(true);
    frame.centre();
    btn_open.set_focus();
    paths_out_of_body(&app);
    if let Some(problem) = load_problem {
        report_load_problem(&app, problem, false);
    }
    if let Some(path) = std::env::args_os().nth(1).map(PathBuf::from).filter(|p| p.is_file()) {
        let is_scene = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(scene::EXTENSION));
        if is_scene {
            scene::open_path(&app, &path);
        } else {
            load_file(&app, path);
        }
    }
    #[cfg(feature = "update")]
    update::check_at_start(&app);
}

fn sync_checkboxes(app: &App) {
    let s = app.s.borrow();
    app.w.chk_mono.set_value(s.settings.mono_downmix);
    app.w.chk_reverb.set_value(s.settings.reverb_enabled);
}

fn bind_events(app: &App) {
    let w = app.w;
    {
        let app = app.clone();
        w.btn_open.on_click(move |_| choose_file(&app));
    }
    {
        let app = app.clone();
        w.chk_mono.on_toggled(move |_| {
            app.s.borrow_mut().settings.mono_downmix = app.w.chk_mono.is_checked();
            save_settings(&app);
        });
    }
    {
        let app = app.clone();
        w.ch_source.on_selection_changed(move |_| {
            if let Some(i) = app.w.ch_source.get_selection() {
                select_source(&app, i as usize);
            }
        });
    }
    {
        let app = app.clone();
        w.ch_shape.on_selection_changed(move |_| {
            if let Some(i) = app.w.ch_shape.get_selection() {
                app.s.borrow_mut().settings.shape = Shape::ALL[i as usize].key().to_string();
            }
            update_shape_controls(&app);
            update_ranges(&app);
            save_settings(&app);
        });
    }
    {
        let app = app.clone();
        w.ch_path.on_selection_changed(move |_| {
            {
                let mut s = app.s.borrow_mut();
                if let Some(key) = app.w.ch_path.get_selection().and_then(|i| s.path_keys.get(i as usize).cloned()) {
                    s.settings.path = key;
                }
            }
            update_path_info(&app);
            save_settings(&app);
        });
    }
    {
        let app = app.clone();
        w.btn_path_edit.on_click(move |_| editors::edit_paths(&app));
    }
    {
        let app = app.clone();
        w.ch_duration.on_selection_changed(move |_| {
            if let Some(i) = app.w.ch_duration.get_selection() {
                app.s.borrow_mut().settings.path_duration = paths::DURATIONS[i as usize];
            }
            update_path_info(&app);
            save_settings(&app);
        });
    }
    {
        let app = app.clone();
        w.ch_after.on_selection_changed(move |_| {
            if let Some(i) = app.w.ch_after.get_selection() {
                app.s.borrow_mut().settings.path_after = AfterEnd::ALL[i as usize].key().to_string();
            }
            save_settings(&app);
        });
    }
    {
        let app = app.clone();
        w.ch_angle.on_selection_changed(move |_| {
            if let Some(i) = app.w.ch_angle.get_selection() {
                let mut s = app.s.borrow_mut();
                let with_centre = current_shape(&s) == Shape::Fixed;
                match (i as usize).checked_sub(usize::from(with_centre)) {
                    None => s.settings.centre = true,
                    Some(k) => {
                        s.settings.centre = false;
                        s.settings.angle = ANGLES[k];
                    }
                }
            }
            update_centre_controls(&app);
            update_ranges(&app); // the height's note and steepness marks
            save_settings(&app);
        });
    }
    {
        let app = app.clone();
        w.ch_direction.on_selection_changed(move |_| {
            app.s.borrow_mut().settings.clockwise = app.w.ch_direction.get_selection() != Some(1);
            save_settings(&app);
        });
    }
    {
        let app = app.clone();
        w.ch_speed.on_selection_changed(move |_| {
            {
                let mut s = app.s.borrow_mut();
                if let Some(i) = app.w.ch_speed.get_selection() {
                    s.settings.speed = s.speeds[i as usize];
                }
            }
            save_settings(&app);
        });
    }
    {
        let app = app.clone();
        w.ch_distance.on_selection_changed(move |_| {
            {
                let mut s = app.s.borrow_mut();
                if let Some(i) = app.w.ch_distance.get_selection() {
                    s.settings.distance = s.distances[i as usize];
                }
            }
            update_ranges(&app);
            save_settings(&app);
        });
    }
    {
        let app = app.clone();
        w.ch_height.on_selection_changed(move |_| {
            {
                let mut s = app.s.borrow_mut();
                if let Some(i) = app.w.ch_height.get_selection() {
                    s.settings.height = s.heights[i as usize];
                }
            }
            update_ranges(&app);
            save_settings(&app);
        });
    }
    {
        let app = app.clone();
        w.chk_reverb.on_toggled(move |_| {
            let on = app.w.chk_reverb.is_checked();
            app.s.borrow_mut().settings.reverb_enabled = on;
            app.w.ch_preset.enable(on);
            update_ranges(&app);
            update_path_info(&app);
            save_settings(&app);
        });
    }
    {
        let app = app.clone();
        w.ch_preset.on_selection_changed(move |_| {
            {
                let mut s = app.s.borrow_mut();
                if let Some(key) = app.w.ch_preset.get_selection().and_then(|i| s.preset_keys.get(i as usize).cloned()) {
                    s.settings.reverb_preset = key;
                }
            }
            update_ranges(&app);
            update_path_info(&app);
            save_settings(&app);
        });
    }
    {
        let app = app.clone();
        w.btn_process.on_click(move |_| process_clicked(&app));
    }
    {
        let app = app.clone();
        w.btn_play.on_click(move |_| toggle_play(&app));
    }
    {
        let app = app.clone();
        w.btn_stop.on_click(move |_| stop_playback(&app));
    }
    {
        let app = app.clone();
        w.btn_back.on_click(move |_| seek(&app, -10.0));
    }
    {
        let app = app.clone();
        w.btn_forward.on_click(move |_| seek(&app, 10.0));
    }
    {
        // the trackbar's own keys (arrows 5 s, Page up/down 30 s, up =
        // later, Home/End) and the mouse; a step counts from where the
        // playback is (the thumb stays put while the slider has the focus)
        let app = app.clone();
        setup_position_slider(&w.sl_position);
        w.sl_position.on_slider(move |e| {
            let value = e.get_value();
            let thumb = SLIDER_THUMB.with(|t| t.get());
            let delta = value - thumb;
            let max = app.w.sl_position.max();
            let jump = if delta == 0 {
                return; // (the end of a key press or drag: nothing moved)
            } else if value <= 0 || value >= max {
                Jump::To(value as f64)
            } else if [POSITION_STEP, POSITION_PAGE].contains(&(delta.unsigned_abs() as f64)) {
                Jump::By(delta as f64)
            } else {
                Jump::To(value as f64)
            };
            slider_jump(&app, jump);
        });
    }
    {
        let app = app.clone();
        w.ch_format.on_selection_changed(move |_| {
            if let Some(i) = app.w.ch_format.get_selection() {
                app.s.borrow_mut().settings.format = FORMATS[i as usize].to_string();
            }
            save_settings(&app);
        });
    }
    {
        let app = app.clone();
        w.btn_save.on_click(move |_| save_mix(&app));
    }
    {
        let app = app.clone();
        w.btn_speaker.on_click(move |_| speaker::speaker_dialog(&app));
    }
    {
        let app = app.clone();
        w.btn_tone.on_click(move |_| tone::tone_dialog(&app));
    }
    {
        let app = app.clone();
        w.btn_control.on_click(move |_| control::control_dialog(&app));
    }
    {
        let app = app.clone();
        w.btn_tracking.on_click(move |_| tracking::tracking_dialog(&app));
    }
    {
        let app = app.clone();
        w.frame.on_menu(move |e| match e.get_id() {
            ID_OPEN => choose_file(&app),
            ID_MIX => process_clicked(&app),
            ID_SAVE => save_mix(&app),
            ID_EXIT => {
                app.w.frame.close(false);
            }
            ID_PLAY => toggle_play(&app),
            ID_STOP => stop_playback(&app),
            ID_LANG_AUTO => set_language(&app, None),
            id if (ID_LANG_BASE..ID_LANG_BASE + Lang::ALL.len() as i32).contains(&id) => {
                set_language(&app, Some(Lang::ALL[(id - ID_LANG_BASE) as usize]))
            }
            ID_GUIDE | ID_CHANGELOG => {
                let lang = app.s.borrow().lang;
                // German or English; the other languages get the English
                // document with a note.
                let german = lang == Lang::De;
                let (title, text) = match (e.get_id() == ID_GUIDE, german) {
                    (true, true) => ("doc-title", include_str!("../../../docs/documentation.de.txt")),
                    (true, false) => ("doc-title", include_str!("../../../docs/documentation.en.txt")),
                    (false, true) => ("changelog-title", include_str!("../../../docs/changelog.de.txt")),
                    (false, false) => ("changelog-title", include_str!("../../../docs/changelog.en.txt")),
                };
                let text = if matches!(lang, Lang::De | Lang::En) {
                    text.to_string()
                } else {
                    format!("{}\n\n{}", t(lang, "doc-only-english"), text)
                };
                show_document(&app, t(lang, title), &text);
            }
            ID_GAMEPAD_HELP => {
                let lang = app.s.borrow().lang;
                let text = format!("{}\n\n{}", t(lang, "main-gamepad-help"), t(lang, "control-gamepad-help"));
                message(&app.w.frame, &text, &plain(t(lang, "menu-gamepad-help")), false);
            }
            ID_ABOUT => {
                let lang = app.s.borrow().lang;
                let mut text = tf(lang, "about-text", &[("version", env!("CARGO_PKG_VERSION").to_string())]);
                // (the author's name in every language, see NOTICE)
                text.push_str("\n\nCopyright 2026 the-soundlab\nApache License 2.0 (LICENSE, NOTICE)");
                if !matches!(lang, Lang::De | Lang::En) {
                    text.push_str("\n\n");
                    text.push_str(t(lang, "translation-note"));
                }
                message(&app.w.frame, &text, t(lang, "app-title"), false);
            }
            ID_IMPORT => import_profile(&app),
            ID_PRESET_SAVE => save_user_preset(&app),
            ID_BROWSE => browse_profiles(&app),
            ID_EFFECTS => editors::edit_effects(&app),
            ID_TONE => tone::tone_dialog(&app),
            ID_SPEAKER => speaker::speaker_dialog(&app),
            ID_PATHS => editors::edit_paths(&app),
            ID_ROOMS => editors::edit_rooms(&app),
            ID_SETTINGS_FILE => open_settings_file(&app),
            ID_SETTINGS_RELOAD => reload_settings(&app, true),
            ID_SETTINGS_FOLDER => open_settings_folder(&app),
            ID_SOURCE_ADD => choose_extra_source(&app),
            ID_SOURCE_LEVEL => edit_source_level(&app),
            ID_SOURCE_REMOVE => remove_source(&app),
            ID_BATCH => batch::batch_dialog(&app),
            ID_LIVE => live::live_dialog(&app),
            ID_CONTROL => control::control_dialog(&app),
            ID_TRACKING => tracking::tracking_dialog(&app),
            ID_SCENE_OPEN => scene::open(&app),
            ID_SCENE_SAVE => scene::save(&app),
            ID_SPEAKER_PREVIEW => {
                let on =
                    app.w.frame.get_menu_bar().and_then(|m| m.find_item(ID_SPEAKER_PREVIEW)).is_some_and(|i| i.is_checked());
                app.s.borrow_mut().settings.speaker_preview = on;
                save_settings(&app);
            }
            ID_HEARING => hearing::hearing_test(&app),
            ID_SHARE_EXPORT => share::export(&app),
            ID_SHARE_IMPORT => share::import(&app),
            ID_AUTOEQ_IMPORT => autoeq::import_file(&app),
            ID_AUTOEQ_SEARCH => autoeq::search_online(&app),
            #[cfg(feature = "update")]
            ID_UPDATE_CHECK => update::check_now(&app),
            #[cfg(feature = "update")]
            ID_UPDATE_AUTO => {
                let on = app.w.frame.get_menu_bar().and_then(|m| m.find_item(ID_UPDATE_AUTO)).is_some_and(|i| i.is_checked());
                app.s.borrow_mut().settings.update_check = on;
                save_settings(&app);
                if on {
                    update::check_at_start(&app);
                }
            }
            id if (ID_OWN_HEADPHONE_BASE..ID_OWN_HEADPHONE_BASE + 500).contains(&id) => {
                let index = (id - ID_OWN_HEADPHONE_BASE) as usize;
                {
                    let mut s = app.s.borrow_mut();
                    let Some(name) = s.settings.user_headphones.get(index).map(|h| h.name.clone()) else {
                        return;
                    };
                    s.settings.headphone = format!("{OWN}{name}");
                }
                update_profile_label(&app);
                save_settings(&app);
            }
            id if (ID_OWN_HEADPHONE_DELETE_BASE..ID_OWN_HEADPHONE_DELETE_BASE + 500).contains(&id) => {
                autoeq::delete(&app, (id - ID_OWN_HEADPHONE_DELETE_BASE) as usize)
            }
            id if (ID_HEADPHONE_BASE..=ID_HEADPHONE_BASE + engine::headphone::HEADPHONES.len() as i32).contains(&id) => {
                let index = (id - ID_HEADPHONE_BASE) as usize;
                app.s.borrow_mut().settings.headphone =
                    if index == 0 { String::new() } else { engine::headphone::HEADPHONES[index - 1].key.to_string() };
                update_profile_label(&app);
                save_settings(&app);
            }
            id if (ID_PRESET_LOAD_BASE..ID_PRESET_LOAD_BASE + 300).contains(&id) => {
                load_user_preset(&app, (id - ID_PRESET_LOAD_BASE) as usize)
            }
            id if (ID_PRESET_DELETE_BASE..ID_PRESET_DELETE_BASE + 300).contains(&id) => {
                delete_user_preset(&app, (id - ID_PRESET_DELETE_BASE) as usize)
            }
            ID_HEIGHT_CORRECTION => {
                let on =
                    app.w.frame.get_menu_bar().and_then(|m| m.find_item(ID_HEIGHT_CORRECTION)).is_some_and(|i| i.is_checked());
                change_options(&app, |o| o.height_correction = on);
            }
            ID_DIFFUSE_FIELD => {
                let on = app.w.frame.get_menu_bar().and_then(|m| m.find_item(ID_DIFFUSE_FIELD)).is_some_and(|i| i.is_checked());
                change_options(&app, |o| o.diffuse_field = Some(on));
            }
            id if (ID_FB_BASE..ID_FB_BASE + FRONT_BACK_LEVELS.len() as i32).contains(&id) => {
                let level = FRONT_BACK_LEVELS[(id - ID_FB_BASE) as usize].0;
                change_options(&app, |o| o.front_back = level);
            }
            id if id >= ID_PROFILE_BASE && id < ID_PROFILE_BASE + 1000 => {
                select_profile(&app, (id - ID_PROFILE_BASE) as usize);
            }
            _ => {}
        });
    }
    {
        let app = app.clone();
        w.frame.on_close(move |e| {
            {
                let mut s = app.s.borrow_mut();
                if let Some(job) = &s.job {
                    job.shared.cancel.store(true, Ordering::Relaxed);
                }
                if let Some(p) = s.player.as_mut() {
                    p.stop();
                }
                s.player = None;
            }
            if let Some(timer) = app.timer.borrow().as_ref() {
                timer.stop();
            }
            save_settings(&app);
            e.skip(true);
        });
    }
}

/// Test aid: appends a line to the file named by MIXER3D_DEBUG_LOG.
fn debug_log(text: &str) {
    if let Some(path) = std::env::var_os("MIXER3D_DEBUG_LOG") {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{text}");
        }
    }
}

fn save_settings(app: &App) {
    let mut s = app.s.borrow_mut();
    // While another source is shown, the file keeps the opened file's movement.
    match &s.main_movement {
        Some(m) => {
            let mut copy = s.settings.clone();
            m.apply(&mut copy);
            settings::save(&copy);
        }
        None => settings::save(&s.settings),
    }
    s.settings_mtime = settings::modified();
}

fn set_language(app: &App, lang: Option<Lang>) {
    {
        let mut s = app.s.borrow_mut();
        s.settings.lang = lang.map(|l| l.code().to_string());
        s.lang = s.settings.language();
    }
    apply_texts(app);
    save_settings(app);
}

/// Own paths with points in the body below the head (made before 1.10.0)
/// get them moved out, saved, and are named once.
fn paths_out_of_body(app: &App) {
    let names = app.s.borrow_mut().settings.paths_out_of_body();
    if names.is_empty() {
        return;
    }
    save_settings(app);
    let lang = app.s.borrow().lang;
    message(&app.w.frame, &tf(lang, "paths-body-moved", &[("names", names.join(", "))]), t(lang, "app-title"), false);
}

/// Tells about a settings file that could not be read (completely).
fn report_load_problem(app: &App, problem: LoadProblem, reload: bool) {
    let lang = app.s.borrow().lang;
    let shown = |p: Option<PathBuf>| p.map_or_else(|| "-".to_string(), |p| p.display().to_string());
    let text = match problem {
        LoadProblem::Syntax { error, backup } => tf(
            lang,
            if reload { "settings-reload-error" } else { "settings-error" },
            &[("error", error), ("backup", shown(backup))],
        ),
        LoadProblem::Ignored { keys, backup } => {
            tf(lang, "settings-ignored", &[("keys", keys.join(", ")), ("backup", shown(backup))])
        }
    };
    message(&app.w.frame, &text, t(lang, "app-title"), true);
}

/// Reads the settings file again (after it was changed in an editor). A
/// file that isn't JSON keeps the current settings.
fn reload_settings(app: &App, explicit: bool) {
    if app.s.borrow().job.is_some() {
        return;
    }
    show_main_source(app);
    let (loaded, problem) = settings::load();
    {
        let mut s = app.s.borrow_mut();
        if !matches!(problem, Some(LoadProblem::Syntax { .. })) {
            s.settings = loaded;
        }
        s.lang = s.settings.language();
        s.profiles = profiles::discover();
    }
    sync_checkboxes(app);
    apply_texts(app);
    save_settings(app);
    paths_out_of_body(app);
    match problem {
        Some(p) => report_load_problem(app, p, true),
        None => {
            let lang = app.s.borrow().lang;
            let _ = explicit;
            message(&app.w.frame, t(lang, "settings-reloaded"), t(lang, "app-title"), false);
        }
    }
}

/// Whether our main window is the active window (not a dialog, not
/// another program).
fn is_foreground(frame: &Frame) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let fg = unsafe { GetForegroundWindow() };
    !fg.is_null() && fg as *mut std::ffi::c_void == frame.get_handle()
}

/// Reloads the settings when the file was changed outside (checked while
/// the main window is active, twice a second).
fn check_settings_file(app: &App) {
    {
        let Ok(mut s) = app.s.try_borrow_mut() else {
            return;
        };
        if s.job.is_some() || s.last_file_check.elapsed() < Duration::from_millis(500) {
            return;
        }
        s.last_file_check = Instant::now();
        if !is_foreground(&app.w.frame) {
            return;
        }
        let now = settings::modified();
        if now.is_none() || now == s.settings_mtime {
            return;
        }
        s.settings_mtime = now;
    }
    reload_settings(app, false);
}

fn open_settings_file(app: &App) {
    save_settings(app);
    let lang = app.s.borrow().lang;
    let Some(path) = settings::path() else { return };
    if let Err(e) = std::process::Command::new("notepad.exe").arg(&path).spawn() {
        message(&app.w.frame, &tf(lang, "settings-open-error", &[("error", e.to_string())]), t(lang, "error-title"), true);
    }
}

fn open_settings_folder(app: &App) {
    use std::os::windows::process::CommandExt;
    save_settings(app);
    let lang = app.s.borrow().lang;
    let Some(path) = settings::path() else { return };
    // (explorer wants the quotes after the comma)
    let result = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).spawn();
    if let Err(e) = result {
        message(&app.w.frame, &tf(lang, "settings-open-error", &[("error", e.to_string())]), t(lang, "error-title"), true);
    }
}

/// The menu bar. File: audio file and scenes | mix | sources (submenu),
/// batch | exit. Playback: play | the ways of listening | live recording.
/// Profiles: the profiles | their settings, finding and importing | the
/// listening test. Settings: language, headphone, effects | own presets,
/// paths, rooms, sharing (submenu) | the settings file (submenu).
fn build_menu(lang: Lang, s: &State) -> MenuBar {
    let sources_menu = Menu::builder()
        .append_item(ID_SOURCE_ADD, t(lang, "menu-source-add"), "")
        .append_item(ID_SOURCE_LEVEL, t(lang, "menu-source-level"), "")
        .append_item(ID_SOURCE_REMOVE, t(lang, "menu-source-remove"), "")
        .build();
    let file = Menu::builder()
        .append_item(ID_OPEN, t(lang, "menu-open"), "")
        .append_item(ID_SCENE_OPEN, t(lang, "menu-scene-open"), "")
        .append_item(ID_SCENE_SAVE, t(lang, "menu-scene-save"), "")
        .append_separator()
        .append_item(ID_MIX, t(lang, "menu-mix"), "")
        .append_item(ID_SAVE, t(lang, "menu-save"), "")
        .append_separator()
        .build();
    file.append_submenu(sources_menu, t(lang, "menu-sources"), "");
    file.append(ID_BATCH, t(lang, "menu-batch"), "", ItemKind::Normal);
    file.append_separator();
    file.append(ID_EXIT, t(lang, "menu-exit"), "", ItemKind::Normal);
    let playback = Menu::builder()
        .append_item(ID_PLAY, t(lang, "menu-play"), "")
        .append_item(ID_STOP, t(lang, "menu-stop"), "")
        .append_separator()
        .append_check_item(ID_SPEAKER_PREVIEW, t(lang, "menu-speaker-preview"), "")
        .append_item(ID_TRACKING, t(lang, "menu-tracking"), "")
        .append_separator()
        .append_item(ID_CONTROL, t(lang, "menu-control"), "")
        .append_item(ID_LIVE, t(lang, "menu-live"), "")
        .build();
    playback.check_item(ID_SPEAKER_PREVIEW, s.settings.speaker_preview);

    // HRTF profiles: the profiles (radio), the settings submenu, import.
    let mut profiles_builder = Menu::builder();
    for (i, entry) in s.profiles.iter().enumerate() {
        profiles_builder = profiles_builder.append_radio_item(ID_PROFILE_BASE + i as i32, &profile_label(lang, entry), "");
    }
    let profiles_menu = profiles_builder.build();
    profiles_menu.check_item(ID_PROFILE_BASE + profile_index(s) as i32, true);
    let options = current_options(s);
    let mut options_builder = Menu::builder()
        .append_check_item(ID_HEIGHT_CORRECTION, t(lang, "menu-height-correction"), "")
        .append_check_item(ID_DIFFUSE_FIELD, t(lang, "menu-diffuse-field"), "")
        .append_separator();
    for (i, (_, key)) in FRONT_BACK_LEVELS.iter().enumerate() {
        options_builder = options_builder.append_radio_item(ID_FB_BASE + i as i32, t(lang, key), "");
    }
    let options_menu = options_builder.build();
    options_menu.check_item(ID_HEIGHT_CORRECTION, options.height_correction);
    options_menu.check_item(ID_DIFFUSE_FIELD, options.diffuse_field);
    options_menu.check_item(ID_FB_BASE + front_back_index(options.front_back) as i32, true);
    profiles_menu.append_separator();
    profiles_menu.append_submenu(options_menu, t(lang, "menu-hrtf-settings"), "");
    profiles_menu.append(ID_BROWSE, t(lang, "menu-browse"), "", ItemKind::Normal);
    profiles_menu.append(ID_IMPORT, t(lang, "menu-import"), "", ItemKind::Normal);
    profiles_menu.append_separator();
    profiles_menu.append(ID_HEARING, t(lang, "menu-hearing"), "", ItemKind::Normal);

    // Settings: language, headphone, effect strengths | own presets, paths,
    // rooms | the settings file.
    let auto_label = tf(lang, "lang-auto", &[("name", Lang::system().endonym().to_string())]);
    let language_menu = Menu::builder().append_radio_item(ID_LANG_AUTO, &auto_label, "").build();
    for (i, l) in Lang::ALL.iter().enumerate() {
        language_menu.append(ID_LANG_BASE + i as i32, l.native_name(), "", ItemKind::Radio);
    }
    let automatic = s.settings.lang.as_deref().is_none_or(|c| c.is_empty() || c == "auto");
    language_menu.check_item(
        if automatic { ID_LANG_AUTO } else { ID_LANG_BASE + Lang::ALL.iter().position(|&l| l == lang).unwrap_or(0) as i32 },
        true,
    );
    let headphone_menu = Menu::builder().append_radio_item(ID_HEADPHONE_BASE, t(lang, "menu-headphone-off"), "").build();
    for (i, h) in engine::headphone::HEADPHONES.iter().enumerate() {
        headphone_menu.append(ID_HEADPHONE_BASE + 1 + i as i32, h.name, "", ItemKind::Radio);
    }
    for (i, h) in s.settings.user_headphones.iter().enumerate() {
        headphone_menu.append(ID_OWN_HEADPHONE_BASE + i as i32, &h.name.replace('&', "&&"), "", ItemKind::Radio);
    }
    let own = s.settings.headphone.strip_prefix(OWN).and_then(|n| s.settings.user_headphones.iter().position(|h| h.name == n));
    match own {
        Some(i) => headphone_menu.check_item(ID_OWN_HEADPHONE_BASE + i as i32, true),
        None => {
            let selected = engine::headphone::HEADPHONES.iter().position(|h| h.key == s.settings.headphone).map_or(0, |i| i + 1);
            headphone_menu.check_item(ID_HEADPHONE_BASE + selected as i32, true)
        }
    }
    headphone_menu.append_separator();
    headphone_menu.append(ID_AUTOEQ_IMPORT, t(lang, "menu-autoeq-import"), "", ItemKind::Normal);
    headphone_menu.append(ID_AUTOEQ_SEARCH, t(lang, "menu-autoeq-search"), "", ItemKind::Normal);
    let delete_menu = Menu::builder().build();
    if s.settings.user_headphones.is_empty() {
        if let Some(item) =
            delete_menu.append(ID_OWN_HEADPHONE_DELETE_BASE + 499, t(lang, "menu-autoeq-none"), "", ItemKind::Normal)
        {
            item.enable(false);
        }
    }
    for (i, h) in s.settings.user_headphones.iter().enumerate() {
        delete_menu.append(ID_OWN_HEADPHONE_DELETE_BASE + i as i32, &h.name.replace('&', "&&"), "", ItemKind::Normal);
    }
    headphone_menu.append_submenu(delete_menu, t(lang, "menu-autoeq-delete"), "");
    let preset_list = |base: i32| {
        let menu = Menu::builder().build();
        if s.settings.user_presets.is_empty() {
            if let Some(item) = menu.append(base + 299, t(lang, "menu-preset-none"), "", ItemKind::Normal) {
                item.enable(false);
            }
        }
        for (i, p) in s.settings.user_presets.iter().enumerate() {
            // (an & in a name would become a mnemonic)
            menu.append(base + i as i32, &p.name.replace('&', "&&"), "", ItemKind::Normal);
        }
        menu
    };
    let presets_menu = Menu::builder().append_item(ID_PRESET_SAVE, t(lang, "menu-preset-save"), "").build();
    presets_menu.append_submenu(preset_list(ID_PRESET_LOAD_BASE), t(lang, "menu-preset-load"), "");
    presets_menu.append_submenu(preset_list(ID_PRESET_DELETE_BASE), t(lang, "menu-preset-delete"), "");

    let settings_menu = Menu::builder().build();
    settings_menu.append_submenu(language_menu, t(lang, "menu-language"), "");
    settings_menu.append_submenu(headphone_menu, t(lang, "menu-headphone"), "");
    settings_menu.append(ID_EFFECTS, t(lang, "menu-effects"), "", ItemKind::Normal);
    settings_menu.append(ID_TONE, t(lang, "menu-tone"), "", ItemKind::Normal);
    settings_menu.append(ID_SPEAKER, t(lang, "menu-speaker"), "", ItemKind::Normal);
    settings_menu.append_separator();
    settings_menu.append_submenu(presets_menu, t(lang, "menu-presets"), "");
    settings_menu.append(ID_PATHS, t(lang, "menu-paths"), "", ItemKind::Normal);
    settings_menu.append(ID_ROOMS, t(lang, "menu-rooms"), "", ItemKind::Normal);
    let share_menu = Menu::builder()
        .append_item(ID_SHARE_EXPORT, t(lang, "menu-share-export"), "")
        .append_item(ID_SHARE_IMPORT, t(lang, "menu-share-import"), "")
        .build();
    settings_menu.append_submenu(share_menu, t(lang, "menu-share"), "");
    settings_menu.append_separator();
    let file_menu = Menu::builder()
        .append_item(ID_SETTINGS_FILE, t(lang, "menu-settings-file"), "")
        .append_item(ID_SETTINGS_RELOAD, t(lang, "menu-settings-reload"), "")
        .append_item(ID_SETTINGS_FOLDER, t(lang, "menu-settings-folder"), "")
        .build();
    settings_menu.append_submenu(file_menu, t(lang, "menu-settings-files"), "");

    let help = Menu::builder()
        .append_item(ID_GUIDE, t(lang, "menu-guide"), "")
        .append_item(ID_CHANGELOG, t(lang, "menu-changelog"), "")
        .append_item(ID_GAMEPAD_HELP, t(lang, "menu-gamepad-help"), "")
        .append_separator();
    #[cfg(feature = "update")]
    let help = help
        .append_item(ID_UPDATE_CHECK, t(lang, "menu-update-check"), "")
        .append_check_item(ID_UPDATE_AUTO, t(lang, "menu-update-auto"), "")
        .append_separator();
    let help = help.append_item(ID_ABOUT, t(lang, "menu-about"), "").build();
    #[cfg(feature = "update")]
    help.check_item(ID_UPDATE_AUTO, s.settings.update_check);
    MenuBar::builder()
        .append(file, t(lang, "menu-file"))
        .append(playback, t(lang, "menu-playback"))
        .append(profiles_menu, t(lang, "menu-profiles"))
        .append(settings_menu, t(lang, "menu-settings"))
        .append(help, t(lang, "menu-help"))
        .build()
}

/// Profile name with a short description of its measured traits, e.g.
/// "SADIE II – Person H16 (Kopf groß, vorne/hinten deutlich, Höhe mittel)".
/// Thresholds split the bundled profiles roughly into thirds.
fn profile_label(lang: Lang, entry: &profiles::Entry) -> String {
    traits_label(lang, &entry.name, entry.traits)
}

fn traits_label(lang: Lang, name: &str, traits: Option<engine::profile::ProfileTraits>) -> String {
    let Some(tr) = traits else {
        return name.to_string();
    };
    let pick = |class: usize, keys: [&str; 3]| t(lang, keys[class]);
    let head = pick(trait_class(tr.itd_us, HEAD_LIMITS), ["trait-head-small", "trait-head-medium", "trait-head-large"]);
    let fb = pick(trait_class(tr.front_back_db, FRONT_BACK_LIMITS), ["trait-fb-weak", "trait-fb-medium", "trait-fb-strong"]);
    let height = pick(trait_class(tr.height_db, HEIGHT_LIMITS), ["trait-height-weak", "trait-height-medium", "trait-height-strong"]);
    format!("{name} ({head}, {fb}, {height})")
}

/// Limits of the trait words (below = small/weak, above = large/clear):
/// the largest interaural delay (µs), the front/back and the height
/// difference (dB, see engine::profile::compute_traits).
const HEAD_LIMITS: (f64, f64) = (615.0, 700.0);
const FRONT_BACK_LIMITS: (f64, f64) = (5.0, 6.5);
const HEIGHT_LIMITS: (f64, f64) = (4.5, 6.2);

/// 0 below the limits, 1 between, 2 above.
fn trait_class(value: f64, (low, high): (f64, f64)) -> usize {
    if value < low {
        0
    } else if value > high {
        2
    } else {
        1
    }
}

/// The dummy heads among the profiles (SADIE II D1 = Neumann KU100, D2 =
/// KEMAR; HUTUBS 1 and 96 = FABIAN, measured twice); ARI measured listeners
/// only.
const DUMMY_HEADS: [&str; 4] = ["sadie2-d1", "sadie2-d2", "hutubs-pp1", "hutubs-pp96"];

/// The database of a profile: 0 built-in, 1 SADIE II, 2 ARI, 3 HUTUBS,
/// 4 imported by the user.
fn profile_database(id: &str) -> usize {
    if id == engine::profile::STANDARD_ID {
        0
    } else if id.starts_with("sadie2-") {
        1
    } else if id.starts_with("ari-") {
        2
    } else if id.starts_with("hutubs-") {
        3
    } else {
        4
    }
}

fn database_name(lang: Lang, db: usize) -> String {
    match db {
        0 => t(lang, "browse-db-standard").to_string(),
        1 => "SADIE II".into(),
        2 => "ARI".into(),
        3 => "HUTUBS".into(),
        _ => t(lang, "browse-db-own").to_string(),
    }
}

enum BrowseChoice {
    Installed(usize),
    Catalog(catalog::CatalogEntry),
}

/// One entry of the search window and what the filters look at.
struct BrowseItem {
    text: String,
    /// What the text search looks in (the text, the database, dummy head
    /// or person).
    search: String,
    choice: BrowseChoice,
    /// Head size and height perception: 0 small/weak, 1 medium, 2
    /// large/clear (None without measured traits).
    head: Option<usize>,
    height: Option<usize>,
    database: usize,
    dummy: bool,
    /// Has (or gets with the download) a measurement from straight above.
    zenith: bool,
}

/// The filters of the search window, each `Choice` item 0 = all.
const BROWSE_FILTERS: usize = 5;

/// Does an entry pass the filters (`selection`: the lists' items) and the
/// text search (`text_ok`)?
fn browse_fits(item: &BrowseItem, selection: &[usize; BROWSE_FILTERS], databases: &[usize], text_ok: bool) -> bool {
    let [head, height, database, kind, zenith] = *selection;
    text_ok
        && (head == 0 || item.head == Some(head - 1))
        // (highest first: clear, medium, weak)
        && (height == 0 || item.height == Some(3 - height))
        && (database == 0 || databases.get(database - 1) == Some(&item.database))
        && (kind == 0 || item.dummy == (kind == 2))
        && (zenith == 0 || item.zenith == (zenith == 1))
}

/// Search window over all profiles: installed ones and the downloadable
/// catalog. Lists filter by head size, height perception, database, dummy
/// head or person and the measurement from above; every item says how
/// many profiles it leaves (NVDA reads it with the item). The text search
/// forgives typing errors (catalog::fuzzy_matches) and says the number of
/// hits after a short pause, as the field's new name.
fn browse_profiles(app: &App) {
    use std::cell::Cell;
    if app.s.borrow().job.is_some() {
        return;
    }
    let (lang, items) = {
        let s = app.s.borrow();
        let lang = s.lang;
        let current = profile_index(&s);
        let kind_word = |dummy: bool| t(lang, if dummy { "browse-kind-dummy" } else { "browse-kind-human" }).to_string();
        let make = |text: String, id: &str, traits: Option<engine::profile::ProfileTraits>, zenith: bool, choice: BrowseChoice| {
            let database = profile_database(id);
            let dummy = DUMMY_HEADS.contains(&id);
            BrowseItem {
                search: format!("{text} {} {}", database_name(lang, database), kind_word(dummy)),
                text,
                choice,
                head: traits.map(|t| trait_class(t.itd_us, HEAD_LIMITS)),
                height: traits.map(|t| trait_class(t.height_db, HEIGHT_LIMITS)),
                database,
                dummy,
                zenith,
            }
        };
        let mut items: Vec<BrowseItem> = s
            .profiles
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let status = if i == current { t(lang, "browse-selected") } else { t(lang, "browse-installed") };
                make(format!("{} – {status}", profile_label(lang, e)), &e.id, e.traits, e.zenith, BrowseChoice::Installed(i))
            })
            .collect();
        for c in catalog::entries() {
            // (ARI and HUTUBS measured straight above or within 10°: the
            // download has the zenith)
            let size = i18n::number(lang, (c.size as f64 / 1e5).round() / 10.0);
            if let Some(e) = s.profiles.iter().find(|e| e.id == c.id) {
                // downloaded before 1.10.0: without the measurement from
                // straight above (the middle above the head)
                if !e.zenith {
                    let text = tf(lang, "browse-zenith", &[("name", traits_label(lang, &e.name, e.traits)), ("mb", size)]);
                    let (id, traits) = (c.id.clone(), Some(c.traits()));
                    items.push(make(text, &id, traits, true, BrowseChoice::Catalog(c)));
                }
                continue;
            }
            let text =
                format!("{} – {}", traits_label(lang, &c.name, Some(c.traits())), tf(lang, "browse-download", &[("mb", size)]));
            let (id, traits) = (c.id.clone(), Some(c.traits()));
            items.push(make(text, &id, traits, true, BrowseChoice::Catalog(c)));
        }
        (lang, items)
    };
    // the databases there are (in a fixed order)
    let databases: Vec<usize> = (0..5).filter(|d| items.iter().any(|i| i.database == *d)).collect();
    let all = t(lang, "browse-all").to_string();
    let filter_names: [Vec<String>; BROWSE_FILTERS] = [
        [all.as_str(), t(lang, "trait-head-small"), t(lang, "trait-head-medium"), t(lang, "trait-head-large")]
            .map(String::from)
            .to_vec(),
        [all.as_str(), t(lang, "trait-height-strong"), t(lang, "trait-height-medium"), t(lang, "trait-height-weak")]
            .map(String::from)
            .to_vec(),
        std::iter::once(all.clone()).chain(databases.iter().map(|d| database_name(lang, *d))).collect(),
        [all.as_str(), t(lang, "browse-kind-humans"), t(lang, "browse-kind-dummies")].map(String::from).to_vec(),
        [all.as_str(), t(lang, "browse-zenith-yes"), t(lang, "browse-zenith-no")].map(String::from).to_vec(),
    ];
    let filter_labels = ["browse-head", "browse-height", "browse-db", "browse-kind", "browse-zenith-filter"];

    let dialog = Dialog::builder(&app.w.frame, t(lang, "browse-title"))
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .with_size(820, 640)
        .build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    // (each label right before its list: Alt+letter goes to the next control)
    let grid = FlexGridSizer::builder(0, 2).with_vgap(2).with_hgap(8).build();
    grid.add_growable_col(1, 1);
    let mut choices: Vec<Choice> = Vec::new();
    for key in filter_labels {
        let label = StaticText::builder(&dialog).with_label(t(lang, key)).build();
        let choice = Choice::builder(&dialog).build();
        choice.set_accessibility_label(&plain(t(lang, key)));
        grid.add(&label, 0, SizerFlag::AlignCenterVertical | SizerFlag::All, 2);
        grid.add(&choice, 1, SizerFlag::Expand | SizerFlag::All, 2);
        choices.push(choice);
    }
    let search_label = StaticText::builder(&dialog).with_label(t(lang, "browse-search")).build();
    let search = TextCtrl::builder(&dialog).build();
    search.set_accessibility_label(&plain(t(lang, "browse-search")));
    let list_label = StaticText::builder(&dialog).with_label("-").build();
    let list = ListBox::builder(&dialog).build();
    let buttons = BoxSizer::builder(Orientation::Horizontal).build();
    let ok_button = Button::builder(&dialog).with_id(ID_OK).with_label(t(lang, "browse-choose")).build();
    let cancel_button = Button::builder(&dialog).with_id(ID_CANCEL).with_label(t(lang, "btn-close")).build();
    buttons.add(&ok_button, 0, SizerFlag::All, 6);
    buttons.add(&cancel_button, 0, SizerFlag::All, 6);
    sizer.add_sizer(&grid, 0, SizerFlag::All | SizerFlag::Expand, 6);
    sizer.add(&search_label, 0, SizerFlag::All | SizerFlag::Expand, 6);
    sizer.add(&search, 0, SizerFlag::All | SizerFlag::Expand, 6);
    sizer.add(&list_label, 0, SizerFlag::All | SizerFlag::Expand, 6);
    sizer.add(&list, 1, SizerFlag::All | SizerFlag::Expand, 6);
    sizer.add_sizer(&buttons, 0, SizerFlag::All | SizerFlag::AlignRight, 4);
    dialog.set_sizer(sizer, true);
    ok_button.set_default();
    dialog.set_escape_id(ID_CANCEL);

    let items = Rc::new(items);
    let choices = Rc::new(choices);
    let shown: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(Vec::new()));
    let shown_texts: Rc<RefCell<[Vec<String>; BROWSE_FILTERS]>> = Rc::new(RefCell::new(Default::default()));
    let refilter = {
        let (items, shown, choices, shown_texts) = (items.clone(), shown.clone(), choices.clone(), shown_texts.clone());
        move || {
            let mut selection = [0usize; BROWSE_FILTERS];
            for (f, c) in choices.iter().enumerate() {
                selection[f] = c.get_selection().map_or(0, |i| i as usize).min(filter_names[f].len() - 1);
            }
            let query = search.get_value();
            let text_ok: Vec<bool> =
                items.iter().map(|i| query.trim().is_empty() || catalog::fuzzy_matches(&i.search, &query)).collect();
            let count = |sel: &[usize; BROWSE_FILTERS]| {
                items.iter().zip(&text_ok).filter(|(i, ok)| browse_fits(i, sel, &databases, **ok)).count()
            };
            // every list item says how many profiles it leaves (with the
            // other filters as they are)
            for (f, c) in choices.iter().enumerate() {
                let texts: Vec<String> = filter_names[f]
                    .iter()
                    .enumerate()
                    .map(|(v, name)| {
                        let mut sel = selection;
                        sel[f] = v;
                        tf(lang, "browse-item", &[("what", name.clone()), ("n", count(&sel).to_string())])
                    })
                    .collect();
                if shown_texts.borrow()[f] != texts {
                    set_items(c, &texts, selection[f]);
                    shown_texts.borrow_mut()[f] = texts;
                }
            }
            let matches: Vec<usize> =
                (0..items.len()).filter(|&i| browse_fits(&items[i], &selection, &databases, text_ok[i])).collect();
            let texts: Vec<&str> = matches.iter().map(|&i| items[i].text.as_str()).collect();
            list.set_items(&texts);
            if !matches.is_empty() {
                list.set_selection(0, true);
            }
            let label = tf(lang, "browse-list", &[("n", matches.len().to_string())]);
            list_label.set_label(&label);
            list.set_accessibility_label(&plain(&label));
            *shown.borrow_mut() = matches;
        }
    };
    refilter();
    for c in choices.iter() {
        let refilter = refilter.clone();
        c.on_selection_changed(move |_| refilter());
    }
    // the text search: the number of hits once typing pauses (the field's
    // name changes; NVDA reads a new name of the focused control)
    let typed: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
    {
        let (refilter, typed) = (refilter.clone(), typed.clone());
        search.on_text_changed(move |_| {
            refilter();
            typed.set(Some(Instant::now()));
        });
    }
    let timer = Timer::new(&dialog);
    {
        let (typed, shown) = (typed.clone(), shown.clone());
        let flip = Cell::new(false);
        timer.on_tick(move |_| {
            let Some(at) = typed.get() else { return };
            if at.elapsed() < Duration::from_millis(BROWSE_COUNT_PAUSE_MS) {
                return;
            }
            typed.set(None);
            let n = shown.borrow().len();
            flip.set(!flip.get());
            // (NVDA skips a name equal to the last one: a trailing space alternates)
            let space = if flip.get() { "" } else { " " };
            let name = format!("{} – {}{space}", plain(t(lang, "browse-search")), tf(lang, "browse-found", &[("n", n.to_string())]));
            // (this sends the name change event itself - measured, one more
            // made NVDA's event come twice)
            search.set_accessibility_label(&name);
            debug_log(&format!("browse: {name}"));
        });
    }
    timer.start(100, false);
    list.on_item_double_clicked(move |_| dialog.end_modal(ID_OK));
    choices[0].set_focus();
    let ok = dialog.show_modal() == ID_OK;
    timer.stop();
    let picked = list.get_selection().and_then(|i| shown.borrow().get(i as usize).copied());
    dialog.destroy();
    let Some(index) = picked.filter(|_| ok) else {
        return;
    };
    match &items[index].choice {
        BrowseChoice::Installed(i) => {
            select_profile(app, *i);
            if let Some(menu) = app.w.frame.get_menu_bar() {
                menu.check_item(ID_PROFILE_BASE + profile_index(&app.s.borrow()) as i32, true);
            }
        }
        BrowseChoice::Catalog(entry) => download_profile(app, entry.clone()),
    }
}

/// How long typing must pause before the search says the number of hits.
const BROWSE_COUNT_PAUSE_MS: u64 = 700;

fn download_profile(app: &App, entry: catalog::CatalogEntry) {
    let lang = app.s.borrow().lang;
    let Some(dir) = profiles::import_dir() else {
        return;
    };
    let target = dir.join(format!("{}.{}", entry.id, profiles::EXTENSION));
    app.w.lbl_progress.set_label(&tf(lang, "download-busy", &[("name", entry.name.clone())]));
    let shared = start_job(app, JobKind::Download);
    std::thread::spawn(move || {
        crate::lower_thread_priority();
        let outcome = std::panic::catch_unwind(|| catalog::download(&entry, &target));
        let result = match outcome {
            Ok(Ok(name)) => JobResult::Imported(entry.id.clone(), name),
            Ok(Err(e)) => JobResult::Failed(e),
            Err(_) => JobResult::Failed("download crashed".into()),
        };
        *shared.result.lock().unwrap() = Some(result);
    });
}

fn front_back_index(value: f64) -> usize {
    let mut best = 0;
    for (i, (v, _)) in FRONT_BACK_LEVELS.iter().enumerate() {
        if (v - value).abs() < (FRONT_BACK_LEVELS[best].0 - value).abs() {
            best = i;
        }
    }
    best
}

fn profile_index(s: &State) -> usize {
    s.profiles.iter().position(|e| e.id == s.settings.hrtf_profile).unwrap_or(0)
}

/// Options of the selected profile (saved ones, else its defaults).
fn current_options(s: &State) -> ProfileSettings {
    let id = &s.settings.hrtf_profile;
    match s.settings.hrtf_options.get(id) {
        Some(o) => o.engine(id),
        None => ProfileSettings::default_for(id),
    }
}

/// The selected profile with its options, loading it if needed.
fn current_choice(s: &mut State) -> Result<HrtfChoice, String> {
    let index = profile_index(s);
    let entry = s.profiles.get(index).cloned().ok_or_else(|| "no profile".to_string())?;
    let profile = match &entry.path {
        None => HrtfProfile::standard(),
        Some(path) => match s.loaded_profiles.get(&entry.id) {
            Some(p) => p.clone(),
            None => {
                let p = Arc::new(HrtfProfile::load(path, &entry.id).map_err(|e| e.to_string())?);
                // keep only the current profile in memory (~20 MB each)
                s.loaded_profiles.clear();
                s.loaded_profiles.insert(entry.id.clone(), p.clone());
                p
            }
        },
    };
    Ok(HrtfChoice::new(profile, current_options(s)))
}

/// "+3", "−6", "0" (dB of the reverb strength).
fn signed(lang: Lang, value: f64) -> String {
    let n = i18n::number(lang, value.abs());
    if value > 1e-9 {
        format!("+{n}")
    } else if value < -1e-9 {
        format!("\u{2212}{n}")
    } else {
        n
    }
}

/// A Doppler strength as text ("Aus …", "35 Prozent (Standard)", …).
fn doppler_text(lang: Lang, value: f64) -> String {
    let p = (value * 100.0).round();
    if p <= 0.0 {
        t(lang, "doppler-off").to_string()
    } else if (value - engine::path::DOPPLER_AMOUNT).abs() < 1e-6 {
        tf(lang, "doppler-default", &[("p", p.to_string())])
    } else if p >= 100.0 {
        t(lang, "doppler-full").to_string()
    } else {
        tf(lang, "doppler-item", &[("p", p.to_string())])
    }
}

/// A reverb strength as text ("+3 dB – etwas mehr").
fn reverb_gain_text(lang: Lang, db: f64) -> String {
    let what = REVERB_GAINS.iter().min_by(|a, b| (a.0 - db).abs().total_cmp(&(b.0 - db).abs())).map_or("gain-normal", |g| g.1);
    tf(lang, "gain-item", &[("db", signed(lang, db)), ("what", t(lang, what).to_string())])
}

fn update_profile_label(app: &App) {
    let s = app.s.borrow();
    let lang = s.lang;
    let name = s.profiles.get(profile_index(&s)).map(|e| profile_label(lang, e)).unwrap_or_default();
    let mut parts = vec![tf(lang, "profile-label", &[("name", name)])];
    if let Some(h) = headphone_name(&s.settings) {
        parts.push(tf(lang, "headphone-label", &[("name", h)]));
    }
    // effect strengths only when changed
    let doppler = s.settings.doppler;
    let gain = s.settings.reverb_gain_db;
    if (doppler - engine::path::DOPPLER_AMOUNT).abs() > 1e-6 || gain.abs() > 1e-9 {
        let doppler = if doppler <= 0.0 {
            t(lang, "doppler-off").to_string()
        } else {
            tf(lang, "doppler-item", &[("p", (doppler * 100.0).round().to_string())])
        };
        parts.push(tf(lang, "effects-label", &[("doppler", doppler), ("reverb", format!("{} dB", signed(lang, gain)))]));
    }
    // equalizer and sound optimization only when switched on
    if s.settings.eq_enabled {
        parts.push(tf(lang, "tone-label-eq", &[("name", tone::eq_name(lang, &s.settings))]));
    }
    if s.settings.auto_tone_enabled {
        parts.push(tf(lang, "tone-label-auto", &[("name", tone::auto_name(lang, &s.settings))]));
    }
    let speaker_state = if s.settings.speaker_enabled {
        let name = speaker::device_name(lang, &s.settings);
        parts.push(tf(lang, "speaker-label", &[("name", name.clone())]));
        name
    } else {
        t(lang, "main-speaker-off").to_string()
    };
    app.w.lbl_profile.set_label(&parts.join(", "));
    // (an & in an own device's name would become an Alt letter)
    let label = tf(lang, "main-speaker", &[("state", speaker_state.replace('&', "&&"))]);
    if app.w.btn_speaker.get_label() != label {
        app.w.btn_speaker.set_label(&label);
    }
}

/// Shows the selected profile's options in the menu.
fn sync_option_checks(app: &App) {
    let options = current_options(&app.s.borrow());
    if let Some(menu) = app.w.frame.get_menu_bar() {
        menu.check_item(ID_HEIGHT_CORRECTION, options.height_correction);
        menu.check_item(ID_DIFFUSE_FIELD, options.diffuse_field);
        menu.check_item(ID_FB_BASE + front_back_index(options.front_back) as i32, true);
    }
}

fn select_profile(app: &App, index: usize) {
    let (lang, result) = {
        let mut s = app.s.borrow_mut();
        let Some(entry) = s.profiles.get(index).cloned() else {
            return;
        };
        let previous = s.settings.hrtf_profile.clone();
        s.settings.hrtf_profile = entry.id.clone();
        let result = current_choice(&mut s).map(|_| ());
        if result.is_err() {
            s.settings.hrtf_profile = previous;
        }
        (s.lang, result)
    };
    if let Err(e) = result {
        message(&app.w.frame, &tf(lang, "profile-error", &[("error", e)]), t(lang, "error-title"), true);
        let index = profile_index(&app.s.borrow());
        if let Some(menu) = app.w.frame.get_menu_bar() {
            menu.check_item(ID_PROFILE_BASE + index as i32, true);
        }
        return;
    }
    sync_option_checks(app);
    update_profile_label(app);
    update_ranges(app);
    save_settings(app);
}

fn change_options(app: &App, change: impl FnOnce(&mut settings::HrtfOptions)) {
    {
        let mut s = app.s.borrow_mut();
        let current = current_options(&s);
        let mut options = settings::HrtfOptions {
            height_correction: current.height_correction,
            front_back: current.front_back,
            diffuse_field: Some(current.diffuse_field),
        };
        change(&mut options);
        let id = s.settings.hrtf_profile.clone();
        s.settings.hrtf_options.insert(id, options);
    }
    update_ranges(app);
    save_settings(app);
}

/// A document (instructions, changelog) in a read-only text field, read
/// with the arrow keys; Escape or the button closes it.
fn show_document(app: &App, title: &str, text: &str) {
    let lang = app.s.borrow().lang;
    let dialog = Dialog::builder(&app.w.frame, title)
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .with_size(760, 640)
        .build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let text_ctrl = TextCtrl::builder(&dialog)
        .with_value(&text.replace("\r\n", "\n").replace('\n', "\r\n"))
        .with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly)
        .build();
    text_ctrl.set_accessibility_label(title);
    let close = Button::builder(&dialog).with_id(ID_CANCEL).with_label(t(lang, "btn-close")).build();
    sizer.add(&text_ctrl, 1, SizerFlag::All | SizerFlag::Expand, 8);
    sizer.add(&close, 0, SizerFlag::All | SizerFlag::AlignRight, 8);
    dialog.set_sizer(sizer, true);
    dialog.set_escape_id(ID_CANCEL);
    text_ctrl.set_focus();
    text_ctrl.set_insertion_point(0);
    dialog.show_modal();
    dialog.destroy();
}

fn import_profile(app: &App) {
    if app.s.borrow().job.is_some() {
        return;
    }
    let lang = app.s.borrow().lang;
    let dialog = FileDialog::builder(&app.w.frame)
        .with_message(t(lang, "import-dialog-title"))
        .with_wildcard(t(lang, "import-filter"))
        .with_style(FileDialogStyle::Open | FileDialogStyle::FileMustExist)
        .build();
    if dialog.show_modal() != ID_OK {
        return;
    }
    let Some(path) = dialog.get_path().map(PathBuf::from) else {
        return;
    };
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "profile".into());
    let Some((id, target)) = profiles::import_target(&stem) else {
        return;
    };
    app.w.lbl_progress.set_label(t(lang, "import-busy"));
    let shared = start_job(app, JobKind::Import);
    std::thread::spawn(move || {
        crate::lower_thread_priority();
        let outcome = std::panic::catch_unwind(|| -> Result<(String, String), String> {
            let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
            // name and license come from the file's metadata
            let info = ProfileInfo {
                name: String::new(),
                source: path.display().to_string(),
                license: String::new(),
                traits: None, // computed during the conversion
                zenith: false,
            };
            let profile = HrtfProfile::from_sofa(&bytes, &id, info).map_err(|e| e.to_string())?;
            if let Some(dir) = target.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            profile.save(&target).map_err(|e| e.to_string())?;
            Ok((id, profile.info.name.clone()))
        });
        let result = match outcome {
            Ok(Ok((id, name))) => JobResult::Imported(id, name),
            Ok(Err(e)) => JobResult::Failed(e),
            Err(_) => JobResult::Failed("import crashed".into()),
        };
        *shared.result.lock().unwrap() = Some(result);
    });
}

fn confirm(app: &App, parent: &dyn WxWidget, text: &str) -> bool {
    let lang = app.s.borrow().lang;
    let dialog = MessageDialog::builder(parent, text, t(lang, "app-title"))
        .with_style(MessageDialogStyle::YesNo | MessageDialogStyle::IconQuestion)
        .build();
    dialog.show_modal() == ID_YES
}

fn rebuild_menu(app: &App) {
    let lang = app.s.borrow().lang;
    let menu = build_menu(lang, &app.s.borrow());
    app.w.frame.set_menu_bar(menu);
}

/// Stores the current 3D/room settings under a name (in settings.json,
/// so they survive updates).
fn save_user_preset(app: &App) {
    let lang = app.s.borrow().lang;
    // Own dialog: wx's text entry dialog has English buttons.
    let dialog = Dialog::builder(&app.w.frame, t(lang, "preset-name-title")).build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let question = StaticText::builder(&dialog).with_label(t(lang, "preset-name-question")).build();
    question.wrap(420);
    let edit = TextCtrl::builder(&dialog).build();
    edit.set_accessibility_label(&plain(t(lang, "preset-name-title")));
    let buttons = BoxSizer::builder(Orientation::Horizontal).build();
    let ok_button = Button::builder(&dialog).with_id(ID_OK).with_label(t(lang, "btn-ok")).build();
    let cancel_button = Button::builder(&dialog).with_id(ID_CANCEL).with_label(t(lang, "btn-cancel-dialog")).build();
    buttons.add(&ok_button, 0, SizerFlag::All, 6);
    buttons.add(&cancel_button, 0, SizerFlag::All, 6);
    sizer.add(&question, 0, SizerFlag::All | SizerFlag::Expand, 10);
    sizer.add(&edit, 0, SizerFlag::All | SizerFlag::Expand, 10);
    sizer.add_sizer(&buttons, 0, SizerFlag::All | SizerFlag::AlignRight, 4);
    dialog.set_sizer_and_fit(sizer, true);
    ok_button.set_default();
    dialog.set_escape_id(ID_CANCEL);
    edit.set_focus();
    let ok = dialog.show_modal() == ID_OK;
    let value = edit.get_value();
    dialog.destroy();
    if !ok {
        return;
    }
    let name = value.trim().to_string();
    if name.is_empty() {
        return;
    }
    let existing = app.s.borrow().settings.user_presets.iter().position(|p| p.name.to_lowercase() == name.to_lowercase());
    if existing.is_some() && !confirm(app, &app.w.frame, &tf(lang, "preset-overwrite", &[("name", name.clone())])) {
        return;
    }
    {
        let mut s = app.s.borrow_mut();
        let preset = settings::UserPreset::from_settings(name.clone(), &s.settings);
        match existing {
            Some(i) => s.settings.user_presets[i] = preset,
            None => {
                s.settings.user_presets.push(preset);
                s.settings.user_presets.sort_by_key(|p| p.name.to_lowercase());
            }
        }
    }
    save_settings(app);
    rebuild_menu(app);
    message(&app.w.frame, &tf(lang, "preset-saved", &[("name", name)]), t(lang, "app-title"), false);
}

fn load_user_preset(app: &App, index: usize) {
    if app.s.borrow().job.is_some() {
        return;
    }
    let (lang, name, missing) = {
        let mut s = app.s.borrow_mut();
        let Some(p) = s.settings.user_presets.get(index).cloned() else {
            return;
        };
        let exists = s.profiles.iter().any(|e| e.id == p.hrtf_profile);
        p.apply(&mut s.settings, exists);
        (s.lang, p.name, !exists)
    };
    sync_checkboxes(app);
    apply_texts(app);
    save_settings(app);
    if missing {
        message(&app.w.frame, t(lang, "preset-profile-missing"), t(lang, "app-title"), false);
    }
    message(&app.w.frame, &tf(lang, "preset-loaded", &[("name", name)]), t(lang, "app-title"), false);
}

fn delete_user_preset(app: &App, index: usize) {
    let (lang, name) = {
        let s = app.s.borrow();
        let Some(p) = s.settings.user_presets.get(index) else {
            return;
        };
        (s.lang, p.name.clone())
    };
    if !confirm(app, &app.w.frame, &tf(lang, "preset-delete-question", &[("name", name.clone())])) {
        return;
    }
    app.s.borrow_mut().settings.user_presets.remove(index);
    save_settings(app);
    rebuild_menu(app);
    message(&app.w.frame, &tf(lang, "preset-deleted", &[("name", name)]), t(lang, "app-title"), false);
}

/// Sets every text for the current language.
fn apply_texts(app: &App) {
    let w = app.w;
    let (lang, settings) = {
        let s = app.s.borrow();
        (s.lang, s.settings.clone())
    };
    w.frame.set_title(t(lang, "app-title"));
    let menu = build_menu(lang, &app.s.borrow());
    w.frame.set_menu_bar(menu);
    update_profile_label(app);

    w.chk_mono.set_label(t(lang, "mono"));
    w.chk_mono.set_accessibility_description(t(lang, "mono-hint"));
    w.chk_mono.set_tooltip(t(lang, "mono-hint"));
    w.gauge.set_accessibility_label(t(lang, "progress-label"));
    w.box_3d.set_label(t(lang, "group-3d"));
    w.box_reverb.set_label(t(lang, "group-reverb"));
    w.box_more.set_label(t(lang, "group-more"));
    w.btn_tone.set_label(t(lang, "main-tone"));
    w.btn_control.set_label(t(lang, "main-control"));
    w.btn_tracking.set_label(t(lang, "main-tracking"));

    let labelled = |label: &StaticText, choice: &Choice, key: &str| {
        label.set_label(t(lang, key));
        choice.set_accessibility_label(&plain(t(lang, key)));
    };
    labelled(&w.lbl_source, &w.ch_source, "source");
    w.ch_source.set_accessibility_description(t(lang, "source-hint"));
    fill_source_choice(app);
    labelled(&w.lbl_shape, &w.ch_shape, "shape");
    labelled(&w.lbl_angle, &w.ch_angle, "angle");
    labelled(&w.lbl_path, &w.ch_path, "path");
    labelled(&w.lbl_duration, &w.ch_duration, "path-duration");
    labelled(&w.lbl_after, &w.ch_after, "path-after");
    labelled(&w.lbl_preset, &w.ch_preset, "preset");
    labelled(&w.lbl_format, &w.ch_format, "format");
    w.btn_path_edit.set_label(t(lang, "path-edit"));

    let shape_items: Vec<String> = Shape::ALL.iter().map(|s| t(lang, &format!("shape-{}", s.key())).to_string()).collect();
    let shape_index = Shape::ALL.iter().position(|s| s.key() == settings.shape).unwrap_or(0);
    set_items(&w.ch_shape, &shape_items, shape_index);
    let duration_items: Vec<String> = paths::DURATIONS.iter().map(|&d| duration_text(lang, d)).collect();
    set_items(&w.ch_duration, &duration_items, nearest(paths::DURATIONS, settings.path_duration));
    let after_items: Vec<String> = AfterEnd::ALL.iter().map(|a| t(lang, &format!("after-{}", a.key())).to_string()).collect();
    let after_index = AfterEnd::ALL.iter().position(|a| a.key() == settings.path_after).unwrap_or(0);
    set_items(&w.ch_after, &after_items, after_index);
    w.ch_after.set_accessibility_description(t(lang, "after-hint"));
    fill_path_choice(app);
    update_shape_controls(app);

    w.chk_reverb.set_label(t(lang, "reverb"));
    fill_preset_choice(app);
    w.ch_preset.enable(settings.reverb_enabled);

    let format_items: Vec<String> = ["opt-wav", "opt-mp3", "opt-ogg", "opt-51", "opt-71", "opt-714", "opt-foa", "opt-hoa3"]
        .iter()
        .map(|k| t(lang, k).to_string())
        .collect();
    let format_index = FORMATS.iter().position(|f| *f == settings.format).unwrap_or(0);
    set_items(&w.ch_format, &format_items, format_index);

    w.btn_stop.set_label(t(lang, "btn-stop"));
    w.btn_back.set_label(t(lang, "btn-back"));
    w.btn_forward.set_label(t(lang, "btn-forward"));
    w.sl_position.set_accessibility_label(t(lang, "position-slider"));

    {
        // force rebuilding the position-dependent lists
        let mut s = app.s.borrow_mut();
        s.distance_items.clear();
        s.height_items.clear();
    }
    update_ranges(app);
    update_path_info(app);
    update_file_label(app);
    update_process_label(app);
    update_result(app);
    relayout(app);
}

/// "So lang wie die Audiodatei", "1 Sekunde", "2,5 Sekunden".
fn duration_text(lang: Lang, seconds: f64) -> String {
    if seconds < 0.0 {
        t(lang, "duration-recorded").to_string()
    } else if seconds <= 0.0 {
        t(lang, "duration-audio").to_string()
    } else if (seconds - 1.0).abs() < 1e-9 {
        t(lang, "duration-one").to_string()
    } else {
        tf(lang, "duration-item", &[("s", i18n::number(lang, seconds))])
    }
}

/// The path list: own paths, then the examples.
fn fill_path_choice(app: &App) {
    let (lang, items, keys, selected) = {
        let s = app.s.borrow();
        let lang = s.lang;
        let mut items = Vec::new();
        let mut keys = Vec::new();
        for p in &s.settings.user_paths {
            let n = p.points.len();
            items.push(if let Some(secs) = paths::recorded_seconds(&p.points) {
                tf(
                    lang,
                    "path-own-recorded",
                    &[("name", p.name.clone()), ("s", i18n::number(lang, (secs * 10.0).round() / 10.0))],
                )
            } else if n == 1 {
                tf(lang, "path-own-one", &[("name", p.name.clone())])
            } else {
                tf(lang, "path-own", &[("name", p.name.clone()), ("n", n.to_string())])
            });
            keys.push(format!("own:{}", p.name));
        }
        for e in paths::EXAMPLES {
            items.push(tf(lang, "path-example", &[("name", t(lang, &format!("path-ex-{}", e.key)).to_string())]));
            keys.push(e.settings_key());
        }
        let selected = keys
            .iter()
            .position(|k| *k == s.settings.path)
            .or_else(|| keys.iter().position(|k| k == paths::DEFAULT_KEY))
            .unwrap_or(0);
        (lang, items, keys, selected)
    };
    let _ = lang;
    set_items(&app.w.ch_path, &items, selected);
    app.s.borrow_mut().path_keys = keys;
}

/// The reverb presets: the built-in ones, then the own rooms.
fn fill_preset_choice(app: &App) {
    let (items, keys, selected) = {
        let s = app.s.borrow();
        let lang = s.lang;
        let mut items: Vec<String> =
            presets::PRESETS.iter().map(|(_, p)| t(lang, &format!("preset-{}", p.key)).to_string()).collect();
        let mut keys: Vec<String> = presets::PRESETS.iter().map(|(_, p)| p.key.to_string()).collect();
        for r in &s.settings.user_rooms {
            items.push(own_room_text(lang, r));
            keys.push(format!("{OWN}{}", r.name));
        }
        let selected = keys.iter().position(|k| *k == s.settings.reverb_preset).unwrap_or(0);
        (items, keys, selected)
    };
    set_items(&app.w.ch_preset, &items, selected);
    app.s.borrow_mut().preset_keys = keys;
}

fn own_room_text(lang: Lang, r: &settings::UserRoom) -> String {
    let rt = r.custom_room().effective_rt60().min(r.reverb_time);
    tf(
        lang,
        "preset-own",
        &[
            ("name", r.name.clone()),
            ("w", i18n::number(lang, r.width)),
            ("l", i18n::number(lang, r.length)),
            ("h", i18n::number(lang, r.height)),
            ("s", i18n::number(lang, (rt * 10.0).round() / 10.0)),
        ],
    )
}

/// Name of the selected room (built-in: its list text, own: its name).
fn room_name(s: &State) -> String {
    let key = &s.settings.reverb_preset;
    match key.strip_prefix(OWN) {
        Some(name) => name.to_string(),
        None => t(s.lang, &format!("preset-{key}")).to_string(),
    }
}

/// The room preset behind a settings value (built-in key or "own:<name>").
fn resolve_preset(s: &Settings, key: &str) -> Option<Preset> {
    match key.strip_prefix(OWN) {
        Some(name) => s.user_rooms.iter().find(|r| r.name == name).map(|r| r.custom_room().preset()),
        None => presets::find(key).copied(),
    }
}

/// The selected room (None without reverb).
fn selected_preset(s: &State) -> Option<Preset> {
    if !s.settings.reverb_enabled {
        return None;
    }
    let key =
        s.preset_keys.iter().find(|k| **k == s.settings.reverb_preset).cloned().or_else(|| s.preset_keys.first().cloned())?;
    resolve_preset(&s.settings, &key)
}

fn current_shape(s: &State) -> Shape {
    Shape::from_key(&s.settings.shape).unwrap_or(Shape::Circle)
}

/// The direction list: for a fixed position (and the points of own
/// paths) first the middle of the head, then the 24 directions.
fn angle_items(lang: Lang, with_centre: bool) -> Vec<String> {
    let mut items = Vec::with_capacity(ANGLES.len() + 1);
    if with_centre {
        items.push(t(lang, "angle-centre").to_string());
    }
    items.extend(ANGLES.iter().map(|&a| angle_text(lang, a)));
    items
}

/// Position of a direction (or the middle) in angle_items.
fn angle_index(angle: f64, centre: bool, with_centre: bool) -> usize {
    if with_centre && centre {
        0
    } else {
        nearest(&ANGLES, angle.rem_euclid(360.0)) + usize::from(with_centre)
    }
}

/// The distance means nothing in the middle of the head (the height puts
/// it straight above or below the head).
fn update_centre_controls(app: &App) {
    let w = app.w;
    let centre = {
        let s = app.s.borrow();
        current_shape(&s) == Shape::Fixed && s.settings.centre
    };
    enable_unless_focused(&w.ch_distance, !centre);
}

/// "rechts vorne (30 Grad von vorne) – 1 Uhr" etc.
fn angle_text(lang: Lang, angle: f64) -> String {
    let a = angle.rem_euclid(360.0).round() as i64;
    let (side, d) = if a <= 180 { ("angle-right", a) } else { ("angle-left", 360 - a) };
    let mut text = match d {
        0 => t(lang, "angle-front").to_string(),
        180 => t(lang, "angle-back").to_string(),
        90 => t(lang, side).to_string(),
        d if d < 90 => tf(lang, "angle-front-side", &[("side", t(lang, side).to_string()), ("d", d.to_string())]),
        d => tf(lang, "angle-back-side", &[("side", t(lang, side).to_string()), ("d", (180 - d).to_string())]),
    };
    if a % 30 == 0 {
        let hour = if a == 0 { 12 } else { a / 30 };
        text.push_str(" – ");
        text.push_str(&tf(lang, "angle-clock", &[("h", hour.to_string())]));
    }
    text
}

/// "1,5 Meter entfernt" etc.
fn distance_away_text(lang: Lang, d: f64) -> String {
    if (d - 1.0).abs() < 1e-9 {
        t(lang, "distance-away-one").to_string()
    } else {
        tf(lang, "distance-away", &[("m", i18n::number(lang, d))])
    }
}

/// "auf Ohrhöhe", "0,5 Meter über den Ohren" etc.
fn height_text(lang: Lang, h: f64) -> String {
    if h.abs() < 1e-9 {
        t(lang, "height-ear").to_string()
    } else if h > 0.0 {
        tf(lang, "height-above", &[("h", i18n::number(lang, h))])
    } else {
        tf(lang, "height-below", &[("h", i18n::number(lang, -h))])
    }
}

/// Disables a control unless it has the focus (the screen reader would
/// lose it).
fn enable_unless_focused(control: &dyn WxWidget, on: bool) {
    if on || !control.has_focus() {
        control.enable(on);
    }
}

/// Lays the scrolled panel out again after controls were shown or hidden
/// (a size event makes wx recompute the scrollable area).
fn relayout(app: &App) {
    let panel = app.w.panel;
    let size = panel.get_size();
    if size.height > 2 {
        panel.set_size(Size::new(size.width, size.height - 1));
        panel.set_size(size);
    }
    panel.layout();
}

/// Labels and items that depend on the movement shape; the own path shows
/// its own controls instead of direction, speed, distance and height.
fn update_shape_controls(app: &App) {
    let w = app.w;
    let (lang, settings, speeds, shape) = {
        let s = app.s.borrow();
        (s.lang, s.settings.clone(), s.speeds.clone(), current_shape(&s))
    };
    let custom = shape == Shape::Custom;
    let mut focus_lost = false;
    let standard: [&dyn WxWidget; 12] = [
        &w.lbl_angle,
        &w.ch_angle,
        &w.lbl_direction,
        &w.ch_direction,
        &w.lbl_speed,
        &w.ch_speed,
        &w.lbl_distance,
        &w.ch_distance,
        &w.lbl_distance_hint,
        &w.lbl_height,
        &w.ch_height,
        &w.lbl_height_hint,
    ];
    let own: [&dyn WxWidget; 8] =
        [&w.lbl_path, &w.ch_path, &w.lbl_path_info, &w.btn_path_edit, &w.lbl_duration, &w.ch_duration, &w.lbl_after, &w.ch_after];
    for c in standard {
        focus_lost |= custom && c.has_focus();
        c.show(!custom);
    }
    for c in own {
        focus_lost |= !custom && c.has_focus();
        c.show(custom);
    }
    if focus_lost {
        w.ch_shape.set_focus();
    }

    let labelled = |label: &StaticText, choice: &Choice, key: &str| {
        label.set_label(t(lang, key));
        choice.set_accessibility_label(&plain(t(lang, key)));
    };
    let circling = matches!(shape, Shape::Circle | Shape::Spiral | Shape::Coaster);
    let (direction_key, direction_items) = match shape {
        Shape::Pendulum => ("direction-move", ["first-right", "first-left"]),
        Shape::Flyby => ("direction-move", ["left-to-right", "right-to-left"]),
        _ => ("direction", ["cw", "ccw"]),
    };
    labelled(&w.lbl_direction, &w.ch_direction, direction_key);
    let items: Vec<String> = direction_items.iter().map(|k| t(lang, k).to_string()).collect();
    set_items(&w.ch_direction, &items, if settings.clockwise { 0 } else { 1 });

    labelled(&w.lbl_speed, &w.ch_speed, if circling { "speed" } else { "speed-move" });
    let unit = t(
        lang,
        match shape {
            Shape::Pendulum => "unit-pendulum",
            Shape::Flyby => "unit-flyby",
            Shape::ApproachRecede => "unit-approach",
            Shape::Wander => "unit-wander",
            _ => "unit-circle",
        },
    );
    let speed_items: Vec<String> = speeds
        .iter()
        .map(|&s| {
            if (s - 1.0).abs() < 1e-9 {
                tf(lang, "speed-one", &[("unit", unit.to_string())])
            } else {
                tf(lang, "speed-item", &[("s", i18n::number(lang, s)), ("unit", unit.to_string())])
            }
        })
        .collect();
    set_items(&w.ch_speed, &speed_items, nearest(&speeds, settings.speed));

    let distance_key = match shape {
        Shape::Flyby => "distance-flyby",
        Shape::ApproachRecede => "distance-approach",
        _ => "distance",
    };
    labelled(&w.lbl_distance, &w.ch_distance, distance_key);
    let height_key = match shape {
        Shape::Circle => "height",
        Shape::Spiral | Shape::Coaster => "height-swing",
        _ => "height-path",
    };
    labelled(&w.lbl_height, &w.ch_height, height_key);

    let with_centre = shape == Shape::Fixed;
    set_items(&w.ch_angle, &angle_items(lang, with_centre), angle_index(settings.angle, settings.centre, with_centre));
    enable_unless_focused(&w.ch_angle, shape.uses_angle());
    enable_unless_focused(&w.ch_direction, shape.uses_direction());
    enable_unless_focused(&w.ch_speed, shape.moves());
    update_centre_controls(app);
    {
        // the height list's ear-level item depends on the shape
        app.s.borrow_mut().height_items.clear();
    }
    update_path_info(app);
    relayout(app);
}

/// Length/speed of the selected own path (label and description of the
/// path list), "after the time" only with a fixed duration.
fn update_path_info(app: &App) {
    let w = app.w;
    let (lang, text, fixed) = {
        let s = app.s.borrow();
        let lang = s.lang;
        let points = paths::points_for(&s.settings, &s.settings.path)
            .or_else(|| paths::points_for(&s.settings, paths::DEFAULT_KEY))
            .unwrap_or_default();
        let length = paths::length(&points);
        let duration = s.settings.path_duration;
        let recorded = paths::recorded_seconds(&points);
        // -1 = as recorded (an ordinary path then lasts as long as the audio)
        let effective = if duration > 0.0 {
            Some(duration)
        } else if duration < 0.0 {
            recorded
        } else {
            None
        };
        let meters = i18n::number(lang, (length * 10.0).round() / 10.0);
        let mut text = match (recorded, effective) {
            (Some(r), Some(_)) if duration < 0.0 => {
                tf(lang, "path-summary-recorded", &[("s", i18n::number(lang, (r * 10.0).round() / 10.0)), ("m", meters)])
            }
            (_, Some(d)) => {
                let speed = i18n::number(lang, (length / d * 10.0).round() / 10.0);
                tf(lang, "path-summary", &[("m", meters), ("speed", speed)])
            }
            _ => tf(lang, "path-summary-audio", &[("m", meters)]),
        };
        // points behind the walls: the path is cut off there
        let limits = selected_preset(&s).and_then(|p| p.room).map(|r| room::room_limits(&r));
        if let Some(l) = limits {
            if points.iter().any(|p| p.distance > l.max_radius + 1e-6) {
                text.push(' ');
                text.push_str(&tf(lang, "distance-limit", &[("max", i18n::number(lang, (l.max_radius * 10.0).floor() / 10.0))]));
            }
        }
        (lang, text, effective.is_some())
    };
    let _ = lang;
    w.lbl_path_info.set_label(&text);
    w.ch_path.set_accessibility_description(&text);
    enable_unless_focused(&w.ch_after, fixed);
}

fn update_file_label(app: &App) {
    let s = app.s.borrow();
    let lang = s.lang;
    let label = match &s.file_status {
        FileStatus::None => t(lang, "btn-open").to_string(),
        FileStatus::Loading(name) => format!("{} – {}", t(lang, "btn-open"), tf(lang, "file-loading", &[("name", name.clone())])),
        FileStatus::Selected(name, secs) => format!(
            "{} – {}",
            t(lang, "btn-open"),
            tf(lang, "file-selected", &[("name", name.clone()), ("duration", i18n::duration(*secs))])
        ),
    };
    app.w.btn_open.set_label(&label);
}

fn update_process_label(app: &App) {
    let s = app.s.borrow();
    let lang = s.lang;
    let label = match &s.job {
        Some(job) if job.kind == JobKind::Mix => match job.last_stage {
            Some(stage) => format!("{} – {}", t(lang, "btn-cancel"), t(lang, stage.key())),
            None => t(lang, "btn-cancel").to_string(),
        },
        _ => t(lang, "btn-process").to_string(),
    };
    app.w.btn_process.set_label(&label);
}

fn update_result(app: &App) {
    let w = app.w;
    let s = app.s.borrow();
    let lang = s.lang;
    let has_mix = s.mix.is_some();
    let title = match s.mix_info {
        Some((duration, secs)) => {
            let mut title = tf(
                lang,
                "result-ready",
                &[("duration", i18n::duration(duration)), ("secs", i18n::number(lang, (secs * 10.0).round() / 10.0))],
            );
            if let Some((format, _)) = &s.speaker_mix {
                title.push_str(&tf(lang, "result-preview", &[("layout", format_suffix(format).trim().to_string())]));
            }
            title
        }
        None => format!("{} – {}", t(lang, "group-result"), t(lang, "result-none")),
    };
    w.box_result.set_label(&title);
    let playing = s.player.as_ref().is_some_and(|p| p.is_playing());
    w.btn_play.set_label(t(lang, if playing { "btn-pause" } else { "btn-play" }));
    let save_label = match &s.save_status {
        Some(status) => format!("{} – {}", t(lang, "btn-save"), status),
        None => t(lang, "btn-save").to_string(),
    };
    w.btn_save.set_label(&save_label);
    for b in [w.btn_play, w.btn_stop, w.btn_back, w.btn_forward] {
        b.enable(has_mix);
    }
    w.ch_format.enable(has_mix);
    w.btn_save.enable(has_mix);
    // (never disable the focused control)
    if has_mix || !w.sl_position.has_focus() {
        w.sl_position.enable(has_mix);
    }
    w.lbl_position.set_label(&position_text(&s));
    drop(s);
    update_slider(app, false);
}

/// Steps of the position slider (seconds).
const POSITION_STEP: f64 = 5.0;
const POSITION_PAGE: f64 = 30.0;

/// The trackbar steps by 5 s (arrows) and 30 s (Page up/down), and up means
/// later like right (TBS_DOWNISLEFT; by default up and Page up go back).
fn setup_position_slider(slider: &Slider) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowLongW, SendMessageW, SetWindowLongW, GWL_STYLE};
    const TBS_DOWNISLEFT: i32 = 0x0400;
    const TBM_SETPAGESIZE: u32 = 0x0400 + 21;
    const TBM_SETLINESIZE: u32 = 0x0400 + 23;
    let hwnd = slider.get_handle() as _;
    unsafe {
        SetWindowLongW(hwnd, GWL_STYLE, GetWindowLongW(hwnd, GWL_STYLE) | TBS_DOWNISLEFT);
        SendMessageW(hwnd, TBM_SETLINESIZE, 0, POSITION_STEP as isize);
        SendMessageW(hwnd, TBM_SETPAGESIZE, 0, POSITION_PAGE as isize);
    }
}

/// Where a key of the position slider goes.
enum Jump {
    By(f64),
    To(f64),
}

thread_local! {
    /// The value the position slider last announced.
    static SLIDER_SAID: RefCell<String> = const { RefCell::new(String::new()) };
    /// Where the program last put the slider's thumb.
    static SLIDER_THUMB: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

/// The slider's value: "37 Sekunden von 3 Minuten 40 Sekunden".
fn slider_text(s: &State) -> String {
    let (pos, total) = match (&s.player, &s.mix) {
        (Some(p), _) => (p.position_seconds(), p.duration_seconds()),
        (None, Some(m)) => (0.0, m.duration()),
        (None, None) => (0.0, 0.0),
    };
    tf(s.lang, "position-value", &[("pos", i18n::spoken_duration(s.lang, pos)), ("total", i18n::spoken_duration(s.lang, total))])
}

/// Moves the playback to where a key or the mouse puts the slider (By:
/// from where the playback is).
fn slider_jump(app: &App, jump: Jump) {
    {
        let mut s = app.s.borrow_mut();
        let Some(mix) = s.mix.clone() else { return };
        let player = s.player.get_or_insert_with(|| Player::new(mix));
        let target = match jump {
            Jump::By(d) => player.position_seconds() + d,
            Jump::To(t) => t.min(player.duration_seconds()),
        };
        player.seek_to(target);
    }
    let text = position_text(&app.s.borrow());
    app.w.lbl_position.set_label(&text);
    update_slider(app, true);
}

/// The slider follows the playback. While it has the focus it moves only by
/// its keys (`user`), which also announce the new value - otherwise NVDA
/// would read every second of the playback; its accessible value is kept
/// current anyway (NVDA+Tab reads where the playback is).
fn update_slider(app: &App, user: bool) {
    let w = app.w;
    let Ok(s) = app.s.try_borrow() else { return };
    let (pos, total) = match (&s.player, &s.mix) {
        (Some(p), _) => (p.position_seconds(), p.duration_seconds()),
        (None, Some(m)) => (0.0, m.duration()),
        (None, None) => (0.0, 0.0),
    };
    let mut text = slider_text(&s);
    drop(s);
    let max = (total.ceil() as i32).max(1);
    if w.sl_position.max() != max {
        w.sl_position.set_range(0, max);
    }
    if user || !w.sl_position.has_focus() {
        let value = (pos.round() as i32).clamp(0, max);
        if w.sl_position.value() != value {
            w.sl_position.set_value(value);
        }
        SLIDER_THUMB.with(|t| t.set(value));
    }
    if user {
        // (NVDA does not read the same value twice: a trailing space alternates)
        SLIDER_SAID.with(|said| {
            let mut said = said.borrow_mut();
            if *said == text {
                text.push(' ');
            }
            *said = text.clone();
        });
    }
    w.sl_position.set_accessibility_value(&text);
    if user {
        Accessible::notify_event(EVENT_OBJECT_VALUECHANGE, &w.sl_position, AccObjectType::Client, 0);
    }
}

const EVENT_OBJECT_VALUECHANGE: u32 = 0x800E;

fn position_text(s: &State) -> String {
    match &s.player {
        Some(p) => tf(
            s.lang,
            "position",
            &[("pos", i18n::duration(p.position_seconds())), ("total", i18n::duration(p.duration_seconds()))],
        ),
        None => match &s.mix {
            Some(m) => tf(s.lang, "position", &[("pos", i18n::duration(0.0)), ("total", i18n::duration(m.duration()))]),
            None => String::new(),
        },
    }
}

/// Distance and height lists, limited by the room.
fn update_ranges(app: &App) {
    let w = app.w;
    let mut s = app.s.borrow_mut();
    let lang = s.lang;
    let preset = selected_preset(&s);
    let limits = preset.and_then(|p| p.room).map(|r| room::room_limits(&r));
    let down = |v: f64| (v / SLIDER_STEP + 1e-6).floor() * SLIDER_STEP;
    let distance_max = limits.map_or(DISTANCE_MAX, |l| down(l.max_radius).min(ROOM_DISTANCE_MAX).max(DISTANCE_MIN));
    let height_max = limits.map_or(HEIGHT_MAX, |l| down(l.max_height).min(HEIGHT_MAX).max(0.0));
    let room_height_min = limits.map_or(HEIGHT_MIN, |l| (-down(-l.min_height)).max(HEIGHT_MIN).min(0.0));
    // (the middle above the head has its own colouring, nothing too steep;
    // below the ears it would be in the body - not offered since 1.10.0)
    let centre = current_shape(&s) == Shape::Fixed && s.settings.centre;
    let height_min = if centre { 0.0 } else { room_height_min };

    let distances = steps(DISTANCE_MIN, distance_max, SLIDER_STEP);
    let distance_index = nearest(&distances, s.settings.distance.min(distance_max));
    let distance = distances[distance_index];
    let distance_items: Vec<String> = distances
        .iter()
        .map(|&d| {
            if (d - 1.0).abs() < 1e-9 {
                t(lang, "distance-item-one").to_string()
            } else {
                tf(lang, "distance-item", &[("m", i18n::number(lang, d))])
            }
        })
        .collect();

    // Highest first, so "up" means higher.
    let mut heights = steps(height_min, height_max, SLIDER_STEP);
    heights.reverse();
    let height_index = nearest(&heights, s.settings.height.clamp(height_min, height_max));
    let height = heights[height_index];
    let height_correction = current_options(&s).height_correction;
    let swing = matches!(current_shape(&s), Shape::Spiral | Shape::Coaster);
    let steep = |h: f64| !centre && hrtf::hrtf_elevation_limited(h.atan2(distance), height_correction);
    let height_items: Vec<String> = heights
        .iter()
        .map(|&h| {
            let mut text = if h.abs() < 1e-9 && swing { t(lang, "height-swing-zero").to_string() } else { height_text(lang, h) };
            if steep(h) {
                text.push(' ');
                text.push_str(t(lang, "height-steep-short"));
            }
            text
        })
        .collect();

    if distance_items != s.distance_items {
        set_items(&w.ch_distance, &distance_items, distance_index);
        s.distance_items = distance_items;
    } else if w.ch_distance.get_selection() != Some(distance_index as u32) {
        w.ch_distance.set_selection(distance_index as u32);
    }
    if height_items != s.height_items {
        set_items(&w.ch_height, &height_items, height_index);
        s.height_items = height_items;
    } else if w.ch_height.get_selection() != Some(height_index as u32) {
        w.ch_height.set_selection(height_index as u32);
    }
    s.distances = distances;
    s.heights = heights;

    let distance_hint = match limits {
        Some(_) if distance_max < ROOM_DISTANCE_MAX => tf(lang, "distance-limit", &[("max", i18n::number(lang, distance_max))]),
        _ => String::new(),
    };
    let mut height_hints = Vec::new();
    if height_max < HEIGHT_MAX || room_height_min > HEIGHT_MIN {
        height_hints.push(tf(
            lang,
            "height-limit",
            &[("min", i18n::number(lang, -room_height_min)), ("max", i18n::number(lang, height_max))],
        ));
    }
    if steep(height) {
        height_hints.push(t(lang, "height-steep").to_string());
    }
    if centre {
        height_hints.push(t(lang, "height-centre-hint").to_string());
    }
    let height_hint = height_hints.join(" ");
    w.lbl_distance_hint.set_label(&distance_hint);
    w.ch_distance.set_accessibility_description(&distance_hint);
    w.lbl_height_hint.set_label(&height_hint);
    w.ch_height.set_accessibility_description(&height_hint);
    drop(s);
    relayout(app);
}

fn choose_file(app: &App) {
    if app.s.borrow().job.is_some() {
        return;
    }
    let (lang, dir) = {
        let s = app.s.borrow();
        (s.lang, s.settings.last_dir.clone().unwrap_or_default())
    };
    let dialog = FileDialog::builder(&app.w.frame)
        .with_message(t(lang, "file-dialog-title"))
        .with_wildcard(t(lang, "file-filter"))
        .with_default_dir(&dir)
        .with_style(FileDialogStyle::Open | FileDialogStyle::FileMustExist)
        .build();
    if dialog.show_modal() != ID_OK {
        return;
    }
    let Some(path) = dialog.get_path().map(PathBuf::from) else {
        return;
    };
    load_file(app, path);
}

/// Decodes the file in the background (also used for a file given on the
/// command line - "Open with" or dropped onto the program).
fn load_file(app: &App, path: PathBuf) {
    if app.s.borrow().job.is_some() {
        return;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    {
        let mut s = app.s.borrow_mut();
        s.settings.last_dir = path.parent().map(|p| p.to_string_lossy().to_string());
        s.file_status = FileStatus::Loading(name);
        s.audio = None;
        s.file_path = Some(path.clone());
    }
    save_settings(app);
    update_file_label(app);
    // (also when opened with Ctrl+O from elsewhere: the screen reader then
    // reads the button and later its new name with the loaded file)
    app.w.btn_open.set_focus();
    let shared = start_job(app, JobKind::Decode);
    std::thread::spawn(move || {
        crate::lower_thread_priority();
        let result = match std::panic::catch_unwind(|| decode::decode_file(&path)) {
            Ok(Ok(buffer)) => JobResult::Decoded(buffer),
            Ok(Err(e)) => JobResult::Failed(e.to_string()),
            Err(_) => JobResult::Failed("decoder crashed".into()),
        };
        *shared.result.lock().unwrap() = Some(result);
    });
}

fn start_job(app: &App, kind: JobKind) -> Arc<JobShared> {
    let shared = Arc::new(JobShared {
        progress: Mutex::new((Stage::Preparing, 0.0)),
        cancel: AtomicBool::new(false),
        result: Mutex::new(None),
    });
    app.s.borrow_mut().job = Some(Job { kind, shared: shared.clone(), last_stage: None, last_percent: -1 });
    let w = app.w;
    // Never disable the focused control (the screen reader would lose the
    // focus): the file button stays enabled while it loads a file, the
    // save button while saving; they ignore clicks during a job instead.
    if kind == JobKind::Mix {
        w.btn_open.enable(false);
    }
    w.gauge.set_value(0);
    shared
}

fn process_clicked(app: &App) {
    let (lang, running, audio) = {
        let s = app.s.borrow();
        (s.lang, s.job.as_ref().map(|j| (j.kind, j.shared.clone())), s.audio.clone())
    };
    debug_log(&format!("process_clicked: job running = {}, audio = {}", running.is_some(), audio.is_some()));
    if let Some((kind, shared)) = running {
        if kind == JobKind::Mix {
            shared.cancel.store(true, Ordering::Relaxed);
        }
        return;
    }
    let Some(audio) = audio else {
        message(&app.w.frame, t(lang, "status-select-file"), t(lang, "app-title"), false);
        return;
    };
    // stop playback of the previous mix
    {
        let mut s = app.s.borrow_mut();
        if let Some(p) = s.player.as_mut() {
            p.stop();
        }
    }
    let hrtf = match current_choice(&mut app.s.borrow_mut()) {
        Ok(c) => c,
        Err(e) => {
            message(&app.w.frame, &tf(lang, "profile-error", &[("error", e)]), t(lang, "error-title"), true);
            return;
        }
    };
    let scene = {
        let s = app.s.borrow();
        let main = main_movement(&s);
        let p = movement_params(&s, &main, &hrtf);
        debug_log(&format!(
            "mix: shape {} path {} duration {} after {} doppler {} reverb {:?} gain {} sources {}",
            p.shape.key(),
            main.path,
            main.path_duration,
            main.path_after,
            p.doppler,
            p.reverb.as_ref().map(|r| r.key),
            p.reverb_gain_db,
            1 + s.extra_sources.len()
        ));
        let _ = p;
        Arc::new(scene_of(&s, audio.clone(), &hrtf))
    };
    app.s.borrow_mut().last_scene = Some(scene.clone());
    // loudspeaker preview: the loudspeaker mix too, played over virtual
    // loudspeakers (and kept for saving)
    let preview = {
        let s = app.s.borrow();
        match (s.settings.speaker_preview, output_for(&s.settings.format)) {
            (true, Output::Speakers(layout)) => Some((s.settings.format.clone(), layout)),
            _ => None,
        }
    };
    let shared = start_job(app, JobKind::Mix);
    app.w.lbl_progress.set_label(t(lang, "progress-preparing"));
    update_process_label(app);
    // The button now cancels and announces the stages by its name.
    app.w.btn_process.set_focus();
    std::thread::spawn(move || {
        crate::lower_thread_priority();
        let started = Instant::now();
        let progress_shared = shared.clone();
        let progress = move |stage: Stage, fraction: f64| {
            if progress_shared.cancel.load(Ordering::Relaxed) {
                // leaves the engine (also from its worker threads)
                std::panic::resume_unwind(Box::new(Cancelled));
            }
            if let Ok(mut p) = progress_shared.progress.lock() {
                *p = (stage, fraction);
            }
        };
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &preview {
            None => {
                let (mix, report) = mix::render_scene_report(&scene, Output::Binaural, &progress);
                (mix, None, report)
            }
            Some((format, layout)) => {
                // headphone mix (its loudness is the reference), the
                // loudspeaker mix, then both ears through the speakers
                let progress = &progress;
                let half = |part: f64| move |stage: Stage, f: f64| progress(stage, part + 0.45 * f);
                let (binaural, report) = mix::render_scene_report(&scene, Output::Binaural, &half(0.0));
                let speakers = mix::render_scene(&scene, Output::Speakers(*layout), &half(0.45));
                progress(Stage::Normalizing, 0.95);
                let filters = engine::virtualize::filters_for(*layout, &scene[0].params.hrtf, speakers.sample_rate);
                let heard = engine::virtualize::virtualize(&speakers, &filters, Some(&binaural));
                (heard, Some((format.clone(), speakers)), report)
            }
        }));
        let result = match outcome {
            Ok((buffer, speakers, report)) => JobResult::Mixed(buffer, started.elapsed().as_secs_f64(), speakers, report),
            Err(payload) if payload.is::<Cancelled>() => JobResult::Cancelled,
            Err(payload) => JobResult::Failed(
                payload
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| "unknown error".into()),
            ),
        };
        *shared.result.lock().unwrap() = Some(result);
    });
}

fn toggle_play(app: &App) {
    let error = {
        let mut s = app.s.borrow_mut();
        let Some(mix) = s.mix.clone() else { return };
        let player = s.player.get_or_insert_with(|| Player::new(mix));
        if player.is_playing() {
            player.pause();
            None
        } else {
            player.play().err()
        }
    };
    update_result(app);
    if let Some(e) = error {
        let lang = app.s.borrow().lang;
        message(&app.w.frame, &tf(lang, "play-error", &[("error", e)]), t(lang, "error-title"), true);
    }
}

/// A gamepad button in the main window. It is said by the play button: its
/// name gets the position and the focus goes there (NVDA reads a changed
/// name of the focused control); without a mix the focus goes to the
/// button that computes one.
fn gamepad(app: &App, action: control::MainPad) {
    use control::MainPad;
    let w = app.w;
    let (has_mix, busy) = {
        let Ok(s) = app.s.try_borrow() else { return };
        (s.mix.is_some(), s.job.is_some())
    };
    debug_log(&format!("gamepad: {action:?}"));
    match action {
        MainPad::Control => {
            // (through the message loop: not a modal dialog inside the timer)
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                    w.frame.get_handle() as _,
                    windows_sys::Win32::UI::WindowsAndMessaging::WM_COMMAND,
                    ID_CONTROL as usize,
                    0,
                )
            };
            return;
        }
        _ if !has_mix => {
            if !busy && !w.btn_process.has_focus() {
                w.btn_process.set_focus();
            }
            return;
        }
        MainPad::PlayPause => toggle_play(app),
        MainPad::Stop => stop_playback(app),
        MainPad::Seek(s) => seek(app, s),
        MainPad::Announce => {}
    }
    let label = {
        let Ok(s) = app.s.try_borrow() else { return };
        let playing = s.player.as_ref().is_some_and(|p| p.is_playing());
        format!("{} – {}", t(s.lang, if playing { "btn-pause" } else { "btn-play" }), position_text(&s))
    };
    // (the same name twice is not read again: a trailing space alternates)
    let label = if w.btn_play.get_label() == label { format!("{label} ") } else { label };
    w.btn_play.set_label(&label);
    if !w.btn_play.has_focus() {
        w.btn_play.set_focus();
    }
}

fn stop_playback(app: &App) {
    if let Some(p) = app.s.borrow_mut().player.as_mut() {
        p.stop();
    }
    update_result(app);
}

fn seek(app: &App, seconds: f64) {
    if let Some(p) = app.s.borrow_mut().player.as_mut() {
        p.seek_by(seconds);
    }
    update_result(app);
}

fn default_save_name(path: Option<&Path>, suffix: &str, ext: &str) -> String {
    let stem = path.and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "3d-audio-mix".into());
    format!("{stem} {suffix}.{ext}")
}

fn save_mix(app: &App) {
    let (lang, mix, scene, format, dir, name) = {
        let s = app.s.borrow();
        if s.job.is_some() {
            return;
        }
        let Some(mix) = s.mix.clone() else { return };
        let format = s.settings.format.clone();
        let scene = s.last_scene.clone();
        let dir = s
            .file_path
            .as_ref()
            .and_then(|p| p.parent())
            .map(|p| p.to_string_lossy().to_string())
            .or_else(|| s.settings.last_dir.clone())
            .unwrap_or_default();
        let suffix = format!("{}{}", t(s.lang, "mix-suffix"), format_suffix(&format));
        let name = default_save_name(s.file_path.as_deref(), &suffix, extension_for(&format));
        (s.lang, mix, scene, format, dir, name)
    };
    let ready_speakers =
        app.s.borrow().speaker_mix.as_ref().filter(|(f, _)| *f == format).map(|(_, m)| m.clone());
    let wildcard = match format.as_str() {
        "mp3" => "MP3 (*.mp3)|*.mp3",
        "ogg" => "OGG Vorbis (*.ogg)|*.ogg",
        _ => "WAV (*.wav)|*.wav",
    };
    let ext = extension_for(&format).to_string();
    let output = output_for(&format);
    let dialog = FileDialog::builder(&app.w.frame)
        .with_message(t(lang, "save-dialog-title"))
        .with_wildcard(wildcard)
        .with_default_dir(&dir)
        .with_default_file(&name)
        .with_style(FileDialogStyle::Save | FileDialogStyle::OverwritePrompt)
        .build();
    if dialog.show_modal() != ID_OK {
        return;
    }
    let Some(mut path) = dialog.get_path().map(PathBuf::from) else {
        return;
    };
    if path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()) != Some(ext.clone()) {
        let mut os = path.into_os_string();
        os.push(format!(".{ext}"));
        path = PathBuf::from(os);
    }
    let busy = if output == Output::Binaural { "progress-encoding" } else { "progress-speakers" };
    {
        let mut s = app.s.borrow_mut();
        s.save_status = Some(t(lang, busy).to_string());
    }
    let shared = start_job(app, JobKind::Save);
    shared.progress.lock().unwrap().0 = Stage::Encoding;
    app.w.lbl_progress.set_label(t(lang, busy));
    update_result(app);
    app.w.btn_save.set_focus();
    std::thread::spawn(move || {
        crate::lower_thread_priority();
        let progress_shared = shared.clone();
        // loudspeakers: the mix is computed again for them (90 %), then written
        let speakers = output != Output::Binaural;
        let encode_share = if speakers { 0.1 } else { 1.0 };
        let progress = move |f: f64| {
            if let Ok(mut p) = progress_shared.progress.lock() {
                *p = (Stage::Encoding, 1.0 - encode_share + encode_share * f);
            }
        };
        let render_shared = shared.clone();
        let render_progress = move |_: Stage, f: f64| {
            if let Ok(mut p) = render_shared.progress.lock() {
                *p = (Stage::Encoding, 0.9 * f);
            }
        };
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(), String> {
            let rendered;
            let source = match (&ready_speakers, speakers) {
                // (the loudspeaker preview already computed it)
                (Some(m), true) => &**m,
                (None, true) => {
                    let scene = scene.ok_or_else(|| "no mix".to_string())?;
                    rendered = mix::render_scene(&scene, output, &render_progress);
                    &rendered
                }
                _ => &*mix,
            };
            let bytes = encode_for(&format, source, Some(&progress))?;
            std::fs::write(&path, bytes).map_err(|e| e.to_string())
        }));
        let result = match outcome {
            Ok(Ok(())) => JobResult::Saved(path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()),
            Ok(Err(e)) => JobResult::Failed(e),
            Err(_) => JobResult::Failed("encoder crashed".into()),
        };
        *shared.result.lock().unwrap() = Some(result);
    });
}

/// Called every 100 ms: progress of the running job, its result, the
/// playback position and changes of the settings file.
fn poll(app: &App) {
    let w = app.w;
    let mut finished: Option<(JobKind, JobResult)> = None;
    let mut stage_changed = false;
    {
        let Ok(mut s) = app.s.try_borrow_mut() else {
            return;
        };
        let lang = s.lang;
        if let Some(job) = s.job.as_mut() {
            let (stage, fraction) = *job.shared.progress.lock().unwrap();
            let percent = (fraction * 100.0).round() as i32;
            if percent != job.last_percent {
                job.last_percent = percent;
                w.gauge.set_value(percent.clamp(0, 100));
            }
            if job.last_stage != Some(stage) && job.kind == JobKind::Mix {
                job.last_stage = Some(stage);
                stage_changed = true;
                w.lbl_progress.set_label(t(lang, stage.key()));
            }
            if let Some(result) = job.shared.result.lock().unwrap().take() {
                finished = Some((job.kind, result));
            }
        }
        if finished.is_some() {
            s.job = None;
        }
    }
    if stage_changed {
        update_process_label(app);
    }
    if let Some((kind, result)) = finished {
        job_finished(app, kind, result);
    }
    check_settings_file(app);
    #[cfg(feature = "update")]
    update::poll(app);
    for action in control::main_pad(w.frame.get_handle() as _) {
        gamepad(app, action);
    }
    // playback position
    let text = {
        let Ok(s) = app.s.try_borrow() else { return };
        let playing = s.player.as_ref().is_some_and(|p| p.is_playing());
        // (the gamepad adds the position to the label)
        let label_says_pause = w.btn_play.get_label().starts_with(t(s.lang, "btn-pause"));
        if label_says_pause && !playing {
            drop(s);
            update_result(app);
            return;
        }
        if !playing {
            return;
        }
        position_text(&s)
    };
    w.lbl_position.set_label(&text);
    update_slider(app, false);
}

fn job_finished(app: &App, kind: JobKind, result: JobResult) {
    let w = app.w;
    let lang = app.s.borrow().lang;
    w.btn_open.enable(true);
    w.gauge.set_value(0);
    w.lbl_progress.set_label("");
    match result {
        JobResult::Decoded(buffer) if kind == JobKind::DecodeExtra => {
            let (index, from_scene) = {
                let mut s = app.s.borrow_mut();
                let name = match &s.file_status {
                    FileStatus::Loading(n) => n.clone(),
                    _ => String::new(),
                };
                let (path, movement, gain_db, start, from_scene) = match s.loading_extra.take() {
                    Some((p, m, g, st, scene)) => (Some(p), m, g, st, scene),
                    None => (None, Movement::of(&s.settings), 0.0, 0.0, false),
                };
                s.extra_sources.push(ExtraSource { name, path, audio: Arc::new(buffer), movement, gain_db, start });
                // the opened file again
                let (main_name, secs) = (
                    s.file_path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                    s.audio.as_ref().map_or(0.0, |a| a.duration()),
                );
                s.file_status = FileStatus::Selected(main_name, secs);
                (s.extra_sources.len(), from_scene)
            };
            update_file_label(app);
            fill_source_choice(app);
            if from_scene {
                // (the window keeps showing the first source)
                relayout(app);
                scene::continue_loading(app);
            } else {
                select_source(app, index);
                relayout(app);
                w.ch_source.set_focus();
            }
        }
        JobResult::Decoded(buffer) => {
            let secs = buffer.duration();
            {
                let mut s = app.s.borrow_mut();
                let name = match &s.file_status {
                    FileStatus::Loading(n) => n.clone(),
                    _ => String::new(),
                };
                s.file_status = FileStatus::Selected(name, secs);
                s.audio = Some(Arc::new(buffer));
            }
            update_file_label(app);
            fill_source_choice(app);
            // an opened scene: its further sources
            scene::continue_loading(app);
        }
        JobResult::Mixed(buffer, secs, speakers, report) => {
            {
                let mut s = app.s.borrow_mut();
                s.tone_report = Some(tone::report_text(lang, report.as_ref(), &s.settings));
                s.mix_info = Some((buffer.duration(), secs));
                s.player = None;
                s.mix = Some(Arc::new(buffer));
                s.speaker_mix = speakers.map(|(f, m)| (f, Arc::new(m)));
                s.save_status = None;
            }
            update_process_label(app);
            update_result(app);
            // The group box now says "Your 3D mix is ready" - moving the
            // focus into it makes the screen reader announce that.
            w.btn_play.set_focus();
        }
        JobResult::Saved(name) => {
            app.s.borrow_mut().save_status = Some(tf(lang, "save-done", &[("name", name)]));
            update_result(app);
        }
        JobResult::AutoEqIndex(entries) => autoeq::index_loaded(app, entries),
        JobResult::AutoEqFile(name, text) => autoeq::file_loaded(app, name, text),
        #[cfg(feature = "update")]
        JobResult::UpdateReady(path) => update::run_installer(app, path),
        JobResult::Imported(id, name) => {
            {
                let mut s = app.s.borrow_mut();
                s.profiles = profiles::discover();
                // (a profile downloaded again, e.g. for its zenith measurement)
                s.loaded_profiles.remove(&id);
                s.settings.hrtf_profile = id;
            }
            // menu with the new profile, selected
            rebuild_menu(app);
            update_profile_label(app);
            update_ranges(app);
            save_settings(app);
            message(&w.frame, &tf(lang, "import-done", &[("name", name)]), t(lang, "app-title"), false);
        }
        JobResult::Cancelled => {
            w.lbl_progress.set_label(t(lang, "status-cancelled"));
            update_process_label(app);
            update_result(app);
        }
        JobResult::Failed(error) => {
            let text = match kind {
                JobKind::DecodeExtra => {
                    let from_scene = app.s.borrow_mut().loading_extra.take().is_some_and(|l| l.4);
                    {
                        let mut s = app.s.borrow_mut();
                        let main_name = s
                            .file_path
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default();
                        let secs = s.audio.as_ref().map_or(0.0, |a| a.duration());
                        s.file_status = FileStatus::Selected(main_name, secs);
                    }
                    update_file_label(app);
                    if from_scene {
                        app.s.borrow_mut().scene_notes.push(tf(lang, "file-error", &[("name", error)]));
                        scene::continue_loading(app);
                        return;
                    }
                    tf(lang, "file-error", &[("name", error)])
                }
                JobKind::AutoEqIndex | JobKind::AutoEqFile => tf(lang, "autoeq-download-error", &[("error", error)]),
                #[cfg(feature = "update")]
                JobKind::UpdateDownload => tf(lang, "update-error", &[("error", error)]),
                JobKind::Decode => {
                    let name = {
                        let mut s = app.s.borrow_mut();
                        let name = match &s.file_status {
                            FileStatus::Loading(n) => n.clone(),
                            _ => String::new(),
                        };
                        s.file_status = FileStatus::None;
                        // (an opened scene stops here)
                        s.pending_scene.clear();
                        s.scene_notes.clear();
                        name
                    };
                    update_file_label(app);
                    tf(lang, "file-error", &[("name", name)])
                }
                JobKind::Mix => {
                    update_process_label(app);
                    format!("{}\n\n{}", t(lang, "status-error-process"), error)
                }
                JobKind::Import => tf(lang, "import-error", &[("error", error)]),
                JobKind::Download => tf(lang, "download-error", &[("error", error)]),
                JobKind::Save => {
                    app.s.borrow_mut().save_status = None;
                    update_result(app);
                    tf(lang, "save-error", &[("error", error)])
                }
            };
            message(&w.frame, &text, t(lang, "error-title"), true);
        }
    }
}

// ------------------------------------------------------------ the sources

/// All sources of the mix with their settings (the first is the opened file).
fn scene_of(s: &State, audio: Arc<AudioBuffer>, hrtf: &HrtfChoice) -> Vec<SceneSource> {
    let mut scene = vec![SceneSource { buffer: audio, params: movement_params(s, &main_movement(s), hrtf), gain_db: 0.0, start: 0.0 }];
    for (i, x) in s.extra_sources.iter().enumerate() {
        // (the shown source's movement is in the window's settings)
        let movement = if s.active_source == i + 1 { Movement::of(&s.settings) } else { x.movement.clone() };
        scene.push(SceneSource {
            buffer: x.audio.clone(),
            params: movement_params(s, &movement, hrtf),
            gain_db: x.gain_db,
            start: x.start,
        });
    }
    scene
}

/// The opened file's movement (also while another source is shown).
fn main_movement(s: &State) -> Movement {
    s.main_movement.clone().unwrap_or_else(|| Movement::of(&s.settings))
}

/// Mix settings of one source: its movement plus the shared room,
/// profile, headphone correction and effect strengths. Values are fitted to
/// the window's lists (the room limits distance and height).
fn movement_params(s: &State, m: &Movement, hrtf: &HrtfChoice) -> MixParams {
    let shape = Shape::from_key(&m.shape).unwrap_or(Shape::Circle);
    let mut p = MixParams::new(hrtf.clone());
    p.speed = s.speeds.get(nearest(&s.speeds, m.speed)).copied().unwrap_or(m.speed);
    p.distance = s.distances.get(nearest(&s.distances, m.distance)).copied().unwrap_or(m.distance);
    p.height = s.heights.get(nearest(&s.heights, m.height)).copied().unwrap_or(m.height);
    p.clockwise = m.clockwise;
    p.reverb = selected_preset(s);
    p.mono_downmix = s.settings.mono_downmix;
    p.shape = shape;
    p.angle_deg = ANGLES[nearest(&ANGLES, m.angle.rem_euclid(360.0))];
    p.centre = m.centre && shape == Shape::Fixed;
    p.headphone = headphone_correction(&s.settings);
    p.doppler = s.settings.doppler;
    p.reverb_gain_db = s.settings.reverb_gain_db;
    p.tone = s.settings.tone();
    p.speaker = s.settings.speaker();
    if shape == Shape::Custom {
        let mut copy = s.settings.clone();
        m.apply(&mut copy);
        p.custom_path = Some(Arc::new(paths::custom_path(&copy)));
    }
    p
}

/// The selected headphone correction (built-in or own AutoEq file).
fn headphone_correction(s: &Settings) -> Option<engine::headphone::Correction> {
    match s.headphone.strip_prefix(OWN) {
        Some(name) => {
            let h = s.user_headphones.iter().find(|h| h.name == name)?;
            let spec = engine::headphone::parse_autoeq(&h.eq).ok()?;
            Some(engine::headphone::Correction::from_spec(&h.name, &spec, engine::MIX_SAMPLE_RATE))
        }
        None => engine::headphone::find(&s.headphone).map(engine::headphone::Correction::builtin),
    }
}

fn headphone_name(s: &Settings) -> Option<String> {
    match s.headphone.strip_prefix(OWN) {
        Some(name) => s.user_headphones.iter().any(|h| h.name == name).then(|| name.to_string()),
        None => engine::headphone::find(&s.headphone).map(|h| h.name.to_string()),
    }
}

/// Mix output of a save format.
fn output_for(format: &str) -> Output {
    Layout::from_key(format).map_or(Output::Binaural, Output::Speakers)
}

fn extension_for(format: &str) -> &'static str {
    match format {
        "mp3" => "mp3",
        "ogg" => "ogg",
        _ => "wav",
    }
}

/// Added to the file name of loudspeaker / Ambisonics files.
fn format_suffix(format: &str) -> String {
    match Layout::from_key(format) {
        Some(Layout::Ambisonics1) => " AmbiX FOA".into(),
        Some(Layout::Ambisonics3) => " AmbiX 3OA".into(),
        Some(l) => format!(" {}", l.key()),
        None => String::new(),
    }
}

/// The file's bytes in a save format.
fn encode_for(format: &str, mix: &AudioBuffer, progress: Option<engine::Progress>) -> Result<Vec<u8>, String> {
    match format {
        "mp3" => encode::encode_mp3(mix, progress).map_err(|e| e.to_string()),
        "ogg" => encode::encode_ogg(mix, progress).map_err(|e| e.to_string()),
        key => match Layout::from_key(key) {
            Some(layout) => Ok(encode::encode_wav_multichannel(mix, layout.channel_mask(), progress)),
            None => Ok(encode::encode_wav(mix, progress)),
        },
    }
}

/// "+3 dB", "−6 dB", "0 dB (unverändert)".
fn source_gain_text(lang: Lang, db: f64) -> String {
    if db.abs() < 1e-9 {
        t(lang, "source-gain-zero").to_string()
    } else {
        tf(lang, "source-gain-item", &[("db", signed(lang, db))])
    }
}

fn source_start_text(lang: Lang, s: f64) -> String {
    if s <= 0.0 {
        t(lang, "source-start-zero").to_string()
    } else {
        tf(lang, "source-start-item", &[("s", i18n::number(lang, s))])
    }
}

/// The list of sources (shown only with more than one).
fn fill_source_choice(app: &App) {
    let (items, selected, visible) = {
        let s = app.s.borrow();
        let lang = s.lang;
        let main_name =
            s.file_path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let mut items = vec![tf(lang, "source-main", &[("name", main_name)])];
        for (i, x) in s.extra_sources.iter().enumerate() {
            items.push(tf(
                lang,
                "source-item",
                &[
                    ("n", (i + 2).to_string()),
                    ("name", x.name.clone()),
                    ("gain", source_gain_text(lang, x.gain_db)),
                    ("start", source_start_text(lang, x.start)),
                ],
            ));
        }
        (items, s.active_source, !s.extra_sources.is_empty())
    };
    set_items(&app.w.ch_source, &items, selected.min(items.len() - 1));
    let w = app.w;
    if !visible && w.ch_source.has_focus() {
        w.ch_shape.set_focus();
    }
    w.lbl_source.show(visible);
    w.ch_source.show(visible);
}

/// Shows the movement of another source in the window.
fn select_source(app: &App, index: usize) {
    {
        let mut s = app.s.borrow_mut();
        if index == s.active_source || index > s.extra_sources.len() {
            return;
        }
        let current = Movement::of(&s.settings);
        if s.active_source == 0 {
            s.main_movement = Some(current);
        } else {
            let k = s.active_source - 1;
            s.extra_sources[k].movement = current;
        }
        let next = if index == 0 {
            s.main_movement.take().unwrap_or_else(|| Movement::of(&s.settings))
        } else {
            s.extra_sources[index - 1].movement.clone()
        };
        next.apply(&mut s.settings);
        s.active_source = index;
    }
    refresh_movement(app);
    if app.w.ch_source.get_selection() != Some(index as u32) {
        app.w.ch_source.set_selection(index as u32);
    }
}

/// Back to the opened file's movement (before the settings are replaced).
fn show_main_source(app: &App) {
    select_source(app, 0);
}

/// The movement controls after the settings behind them changed.
fn refresh_movement(app: &App) {
    let w = app.w;
    let settings = app.s.borrow().settings.clone();
    let shape_index = Shape::ALL.iter().position(|s| s.key() == settings.shape).unwrap_or(0);
    w.ch_shape.set_selection(shape_index as u32);
    w.ch_duration.set_selection(nearest(paths::DURATIONS, settings.path_duration) as u32);
    let after_index = AfterEnd::ALL.iter().position(|a| a.key() == settings.path_after).unwrap_or(0);
    w.ch_after.set_selection(after_index as u32);
    fill_path_choice(app);
    update_shape_controls(app);
    update_ranges(app);
    update_path_info(app);
    relayout(app);
}

/// Adds a further source (decoded in the background).
fn choose_extra_source(app: &App) {
    let (lang, dir, has_main, busy) = {
        let s = app.s.borrow();
        (s.lang, s.settings.last_dir.clone().unwrap_or_default(), s.audio.is_some(), s.job.is_some())
    };
    if busy {
        return;
    }
    if !has_main {
        message(&app.w.frame, t(lang, "status-select-file"), t(lang, "app-title"), false);
        return;
    }
    let dialog = FileDialog::builder(&app.w.frame)
        .with_message(t(lang, "source-dialog-title"))
        .with_wildcard(t(lang, "file-filter"))
        .with_default_dir(&dir)
        .with_style(FileDialogStyle::Open | FileDialogStyle::FileMustExist)
        .build();
    if dialog.show_modal() != ID_OK {
        return;
    }
    let Some(path) = dialog.get_path().map(PathBuf::from) else {
        return;
    };
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    {
        let mut s = app.s.borrow_mut();
        s.file_status = FileStatus::Loading(name);
        let movement = Movement::of(&s.settings);
        s.loading_extra = Some((path.clone(), movement, 0.0, 0.0, false));
    }
    update_file_label(app);
    app.w.btn_open.set_focus();
    let shared = start_job(app, JobKind::DecodeExtra);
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

/// Start times offered for a further source (s).
const SOURCE_STARTS: &[f64] = &[
    0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 12.0, 15.0, 20.0, 25.0, 30.0, 40.0, 45.0, 60.0, 90.0,
    120.0, 150.0, 180.0, 240.0, 300.0, 420.0, 600.0,
];

/// Level and start of the shown further source.
fn edit_source_level(app: &App) {
    let (lang, index, gain, start) = {
        let s = app.s.borrow();
        let i = s.active_source;
        match i.checked_sub(1).and_then(|k| s.extra_sources.get(k)) {
            Some(x) => (s.lang, i, x.gain_db, x.start),
            None => (s.lang, 0, 0.0, 0.0),
        }
    };
    if index == 0 {
        message(&app.w.frame, t(lang, "source-main-only"), t(lang, "app-title"), false);
        return;
    }
    let dialog = Dialog::builder(&app.w.frame, t(lang, "source-title")).build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let (_, ch_gain) = editors::labelled_choice(&dialog, &sizer, lang, "source-gain");
    let (_, ch_start) = editors::labelled_choice(&dialog, &sizer, lang, "source-start");
    let gains: Vec<f64> = editors::with_current(&(-30..=12).map(f64::from).collect::<Vec<_>>(), gain);
    let items: Vec<String> = gains.iter().rev().map(|&g| source_gain_text(lang, g)).collect();
    let gains: Vec<f64> = gains.into_iter().rev().collect();
    set_items(&ch_gain, &items, nearest(&gains, gain));
    let starts = editors::with_current(SOURCE_STARTS, start);
    let items: Vec<String> = starts.iter().map(|&v| source_start_text(lang, v)).collect();
    set_items(&ch_start, &items, nearest(&starts, start));
    let ok = Button::builder(&dialog).with_id(ID_OK).with_label(t(lang, "btn-ok")).build();
    let cancel = Button::builder(&dialog).with_id(ID_CANCEL).with_label(t(lang, "btn-cancel-dialog")).build();
    sizer.add_sizer(&editors::button_row(&dialog, &[&ok, &cancel]), 0, SizerFlag::All | SizerFlag::AlignRight, 6);
    dialog.set_sizer_and_fit(sizer, true);
    ok.set_default();
    dialog.set_escape_id(ID_CANCEL);
    ch_gain.set_focus();
    let accepted = dialog.show_modal() == ID_OK;
    let picked = (ch_gain.get_selection().map(|i| gains[i as usize]), ch_start.get_selection().map(|i| starts[i as usize]));
    dialog.destroy();
    if !accepted {
        return;
    }
    {
        let mut s = app.s.borrow_mut();
        if let Some(x) = s.extra_sources.get_mut(index - 1) {
            if let Some(g) = picked.0 {
                x.gain_db = g;
            }
            if let Some(v) = picked.1 {
                x.start = v;
            }
        }
    }
    fill_source_choice(app);
    app.w.ch_source.set_focus();
}

/// Removes the shown further source from the mix.
fn remove_source(app: &App) {
    let (lang, index, name) = {
        let s = app.s.borrow();
        let i = s.active_source;
        (s.lang, i, i.checked_sub(1).and_then(|k| s.extra_sources.get(k)).map(|x| x.name.clone()))
    };
    let Some(name) = name else {
        message(&app.w.frame, t(lang, "source-main-remove"), t(lang, "app-title"), false);
        return;
    };
    if !confirm(app, &app.w.frame, &tf(lang, "source-remove-question", &[("name", name)])) {
        return;
    }
    show_main_source(app);
    app.s.borrow_mut().extra_sources.remove(index - 1);
    fill_source_choice(app);
    relayout(app);
    if app.w.ch_source.is_shown() {
        app.w.ch_source.set_focus();
    } else {
        app.w.ch_shape.set_focus();
    }
}

/// Asks for a name in an own dialog (wx's text entry dialog has English
/// buttons). None = cancelled or empty.
fn ask_name(app: &App, parent: &dyn WxWidget, title: &str, question: &str, default: &str) -> Option<String> {
    let lang = app.s.borrow().lang;
    let dialog = Dialog::builder(parent, title).build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let label = StaticText::builder(&dialog).with_label(question).build();
    label.wrap(420);
    let edit = TextCtrl::builder(&dialog).with_value(default).build();
    edit.set_accessibility_label(&plain(title));
    let buttons = BoxSizer::builder(Orientation::Horizontal).build();
    let ok_button = Button::builder(&dialog).with_id(ID_OK).with_label(t(lang, "btn-ok")).build();
    let cancel_button = Button::builder(&dialog).with_id(ID_CANCEL).with_label(t(lang, "btn-cancel-dialog")).build();
    buttons.add(&ok_button, 0, SizerFlag::All, 6);
    buttons.add(&cancel_button, 0, SizerFlag::All, 6);
    sizer.add(&label, 0, SizerFlag::All | SizerFlag::Expand, 10);
    sizer.add(&edit, 0, SizerFlag::All | SizerFlag::Expand, 10);
    sizer.add_sizer(&buttons, 0, SizerFlag::All | SizerFlag::AlignRight, 4);
    dialog.set_sizer_and_fit(sizer, true);
    ok_button.set_default();
    dialog.set_escape_id(ID_CANCEL);
    edit.set_focus();
    edit.select_all();
    let ok = dialog.show_modal() == ID_OK;
    let value = edit.get_value();
    dialog.destroy();
    let name = value.trim().to_string();
    (ok && !name.is_empty()).then_some(name)
}
