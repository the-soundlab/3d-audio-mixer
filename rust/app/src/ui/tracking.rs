//! Listening with head movement: the last mix is computed once more as
//! third-order Ambisonics and played over headphones so that it stays in
//! place when the head turns (data from OpenTrack or the webcam, see
//! tracking.rs). The head can also be turned with the arrow keys on the
//! "head" button, which keeps the focus and announces the state by its name
//! (like the live recording's pad). The webcam is switched on here and keeps
//! running after the dialog closes (live recording and the control area
//! follow it too) until its check box is switched off.

use super::*;
use std::cell::Cell;
use crate::player::StreamPlayer;
use crate::tracking::{Tracker, Webcam, WebcamSource, WebcamState};
use engine::virtualize::{ambisonic_filters, tracked_gain, HeadPose, TrackedControl, TrackedRenderer};

const TURN_STEP: f64 = 15.0;
const FINE_TURN_STEP: f64 = 5.0;
const PITCH_LIMIT: f64 = 60.0;
const SEEK_SECONDS: f64 = 10.0;

// wx key codes
const WXK_SPACE: i32 = 32;
const WXK_END: i32 = 312;
const WXK_HOME: i32 = 313;
const WXK_LEFT: i32 = 314;
const WXK_UP: i32 = 315;
const WXK_RIGHT: i32 = 316;
const WXK_DOWN: i32 = 317;
const WXK_PAGEUP: i32 = 366;
const WXK_PAGEDOWN: i32 = 367;

/// The Ambisonics mix with its decoder, computed in the background.
struct Prepared {
    mix: Arc<AudioBuffer>,
    filters: Vec<[Vec<f32>; 2]>,
    gain: f64,
}

/// Starts receiving tracker data (once per session); the error text if the
/// port can't be opened.
pub(super) fn ensure_tracker(app: &App) -> Option<String> {
    let mut s = app.s.borrow_mut();
    let port = s.settings.tracking_port;
    if s.tracker.as_ref().is_some_and(|t| t.port == port) {
        return None;
    }
    s.tracking_invert.store(s.settings.tracking_invert, Ordering::Relaxed);
    match Tracker::start(port, s.tracking_invert.clone(), s.head_pose.clone()) {
        Ok(t) => {
            s.tracker = Some(t);
            None
        }
        Err(e) => Some(e),
    }
}

/// The head's turn for live recording and the control area, if a tracker
/// or the webcam runs.
pub(super) fn head_tracking(app: &App) -> Option<Arc<HeadPose>> {
    let s = app.s.borrow();
    (s.tracker.is_some() || s.webcam.is_some()).then(|| s.head_pose.clone())
}

/// Switches the webcam off; the head no longer turns the scene (until a
/// tracker sends again) - before 1.10.0 its last turn stayed in force.
pub(super) fn stop_webcam(app: &App) {
    let mut s = app.s.borrow_mut();
    s.webcam = None;
    s.head_pose.active.store(false, Ordering::Relaxed);
}

/// Switches the webcam on (an earlier one off first).
pub(super) fn start_webcam(app: &App, source: WebcamSource) {
    let mut s = app.s.borrow_mut();
    s.webcam = None;
    let webcam = Webcam::start(source, s.head_pose.clone(), s.tracking_invert.clone());
    s.webcam = Some(webcam);
}

pub(super) fn webcam_text(lang: Lang, state: WebcamState, error: String) -> String {
    match state {
        WebcamState::Starting => t(lang, "tracking-webcam-starting").to_string(),
        WebcamState::Face => t(lang, "tracking-webcam-face").to_string(),
        WebcamState::NoFace => t(lang, "tracking-webcam-noface").to_string(),
        WebcamState::Error => tf(lang, "tracking-webcam-error", &[("error", error)]),
    }
}

/// How many timer ticks (100 ms) a new webcam state must last before it is
/// announced: a face lost for a moment is not worth a word.
pub(super) fn webcam_settle_ticks(from: Option<WebcamState>, to: Option<WebcamState>) -> u32 {
    match (from, to) {
        (_, None | Some(WebcamState::Error)) => 1,
        (Some(WebcamState::Starting), _) => 2,
        _ => 10,
    }
}

/// "15 Grad nach rechts gedreht, 10 Grad nach oben" / "geradeaus".
fn head_text(lang: Lang, yaw: f64, pitch: f64) -> String {
    let yaw = yaw.round();
    let pitch = pitch.round();
    let mut parts = Vec::new();
    if yaw != 0.0 {
        let key = if yaw > 0.0 { "tracking-head-right" } else { "tracking-head-left" };
        parts.push(tf(lang, key, &[("deg", i18n::number(lang, yaw.abs()))]));
    }
    if pitch != 0.0 {
        let key = if pitch > 0.0 { "tracking-head-up" } else { "tracking-head-down" };
        parts.push(tf(lang, key, &[("deg", i18n::number(lang, pitch.abs()))]));
    }
    if parts.is_empty() {
        t(lang, "tracking-head-straight").to_string()
    } else {
        parts.join(", ")
    }
}

pub(super) fn tracking_dialog(app: &App) {
    let (lang, scene, reference, busy) = {
        let s = app.s.borrow();
        (s.lang, s.last_scene.clone(), s.mix.clone(), s.job.is_some())
    };
    if busy {
        return;
    }
    let (Some(scene), Some(reference)) = (scene, reference) else {
        message(&app.w.frame, t(lang, "tracking-need-mix"), t(lang, "app-title"), false);
        return;
    };
    if let Some(p) = app.s.borrow_mut().player.as_mut() {
        p.pause();
    }
    let tracker_error = ensure_tracker(app);
    let (pose, port, invert, udp_received, webcam_now, chosen_camera) = {
        let s = app.s.borrow();
        (
            s.head_pose.clone(),
            s.settings.tracking_port,
            s.settings.tracking_invert,
            s.tracker.as_ref().map(|t| t.received.clone()),
            s.webcam.as_ref().map(|w| (w.source.clone(), w.state(), w.error())),
            s.settings.webcam_camera.clone(),
        )
    };
    pose.set_manual(0.0, 0.0);
    // the cameras: only listed, the webcam starts with its check box
    let sources: Rc<Vec<(String, WebcamSource)>> = Rc::new(crate::tracking::webcam_sources().unwrap_or_else(|e| {
        debug_log(&format!("webcam: camera list: {e}"));
        Vec::new()
    }));
    let udp_connected = move || udp_received.as_ref().is_some_and(|r| r.load(Ordering::Relaxed));

    let dialog = Dialog::builder(&app.w.frame, t(lang, "tracking-title"))
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .with_size(700, 540)
        .build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let help_text = format!("{}\n\n{}", tf(lang, "tracking-help", &[("port", port.to_string())]), t(lang, "tracking-webcam-help"));
    // (the label right before its text field: Alt+letter of a label goes to
    // the next control created after it)
    let help_label = StaticText::builder(&dialog).with_label(t(lang, "tracking-help-label")).build();
    let help = TextCtrl::builder(&dialog)
        .with_value(&help_text.replace('\n', "\r\n"))
        .with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly)
        .build();
    help.set_accessibility_label(&plain(t(lang, "tracking-help-label")));
    let pad = Button::builder(&dialog).with_label("-").build();
    let chk_invert = CheckBox::builder(&dialog).with_label(t(lang, "tracking-invert")).build();
    chk_invert.set_value(invert);
    let chk_webcam = CheckBox::builder(&dialog).with_label(t(lang, "tracking-webcam")).build();
    chk_webcam.set_value(webcam_now.is_some());
    let camera_label = StaticText::builder(&dialog).with_label(t(lang, "tracking-camera")).build();
    let ch_camera = Choice::builder(&dialog).build();
    ch_camera.set_accessibility_label(&plain(t(lang, "tracking-camera")));
    {
        let names: Vec<String> = if sources.is_empty() {
            vec![t(lang, "tracking-camera-none").to_string()]
        } else {
            sources.iter().map(|(n, _)| n.clone()).collect()
        };
        let selected = webcam_now
            .as_ref()
            .and_then(|(src, _, _)| sources.iter().position(|(_, s)| s == src))
            .or_else(|| sources.iter().position(|(n, _)| *n == chosen_camera))
            .unwrap_or(0);
        set_items(&ch_camera, &names, selected);
    }
    let btn_straight = Button::builder(&dialog).with_label(t(lang, "tracking-straight")).build();
    let btn_close = Button::builder(&dialog).with_id(ID_CANCEL).with_label(t(lang, "dlg-close")).build();
    sizer.add(&pad, 0, SizerFlag::All | SizerFlag::Expand, 10);
    sizer.add(&chk_invert, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Bottom, 10);
    sizer.add(&chk_webcam, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Bottom, 10);
    let camera_row = BoxSizer::builder(Orientation::Horizontal).build();
    camera_row.add(&camera_label, 0, SizerFlag::AlignCenterVertical | SizerFlag::All, 4);
    camera_row.add(&ch_camera, 1, SizerFlag::All | SizerFlag::Expand, 4);
    sizer.add_sizer(&camera_row, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Expand, 6);
    sizer.add(&help_label, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, 8);
    sizer.add(&help, 1, SizerFlag::All | SizerFlag::Expand, 6);
    sizer.add_sizer(&editors::button_row(&dialog, &[&btn_straight, &btn_close]), 0, SizerFlag::All | SizerFlag::AlignRight, 4);
    dialog.set_sizer(sizer, true);
    dialog.set_escape_id(ID_CANCEL);

    // background: the Ambisonics mix and its decoder
    let progress = Arc::new(Mutex::new(0.0f64));
    let result: Arc<Mutex<Option<Result<Prepared, String>>>> = Arc::new(Mutex::new(None));
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let (progress, result, cancel) = (progress.clone(), result.clone(), cancel.clone());
        std::thread::spawn(move || {
            crate::lower_thread_priority();
            let report = |_: Stage, f: f64| {
                if cancel.load(Ordering::Relaxed) {
                    std::panic::resume_unwind(Box::new(Cancelled));
                }
                *progress.lock().unwrap() = 0.85 * f;
            };
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mix = mix::render_scene(&scene, Output::Speakers(Layout::Ambisonics3), &report);
                *progress.lock().unwrap() = 0.9;
                let filters = ambisonic_filters(&scene[0].params.hrtf, 3, mix.sample_rate);
                let gain = tracked_gain(&mix, &filters, &reference);
                Prepared { mix: Arc::new(mix), filters, gain }
            }));
            let r = match outcome {
                Ok(p) => Ok(p),
                Err(payload) if payload.is::<Cancelled>() => return,
                Err(_) => Err("render failed".to_string()),
            };
            *result.lock().unwrap() = Some(r);
        });
    }

    // playback state
    let playing: Rc<RefCell<Option<(StreamPlayer, Arc<TrackedControl>, f64, usize)>>> = Rc::new(RefCell::new(None));
    // the pad's name: head, playback (or preparation), tracker
    let status_extra: Rc<RefCell<String>> = Rc::new(RefCell::new(t(lang, "tracking-preparing").to_string()));
    let tracker_note = tracker_error.map(|e| tf(lang, "tracking-port-error", &[("error", e)]));
    // the webcam's state as last announced (and its text)
    let webcam_shown: Rc<Cell<Option<WebcamState>>> = Rc::new(Cell::new(webcam_now.as_ref().map(|(_, s, _)| *s)));
    let webcam_line: Rc<RefCell<Option<String>>> =
        Rc::new(RefCell::new(webcam_now.map(|(_, state, error)| webcam_text(lang, state, error))));
    let status = {
        let (pose, playing, status_extra, webcam_line) = (pose.clone(), playing.clone(), status_extra.clone(), webcam_line.clone());
        let udp_connected = udp_connected.clone();
        move || {
            let (yaw, pitch, _) = pose.get();
            let head = head_text(lang, yaw, pitch);
            let play = match playing.borrow().as_ref() {
                Some((_, control, sr, _)) => {
                    let position = control.position.load(Ordering::Relaxed);
                    let pos = i18n::duration(position as f64 / sr);
                    if control.playing.load(Ordering::Relaxed) {
                        tf(lang, "tracking-playing", &[("pos", pos)])
                    } else if position == 0 {
                        t(lang, "tracking-ready").to_string()
                    } else {
                        tf(lang, "tracking-paused", &[("pos", pos)])
                    }
                }
                None => status_extra.borrow().clone(),
            };
            let mut label = format!("{} – {head} – {play}", t(lang, "tracking-pad"));
            if let Some(webcam) = webcam_line.borrow().as_ref() {
                label.push_str(&format!(" – {webcam}"));
            }
            if let Some(note) = &tracker_note {
                label.push_str(&format!(" – {note}"));
            } else if udp_connected() {
                label.push_str(&format!(" – {}", t(lang, "tracking-connected")));
            }
            pad.set_label(&label);
        }
    };
    status();

    let toggle_play = {
        let (playing, status) = (playing.clone(), status.clone());
        move || {
            if let Some((_, control, _, len)) = playing.borrow().as_ref() {
                let now = !control.playing.load(Ordering::Relaxed);
                // (from the start again after the end)
                if now && control.position.load(Ordering::Relaxed) >= *len {
                    control.position.store(0, Ordering::Relaxed);
                }
                control.playing.store(now, Ordering::Relaxed);
            }
            status();
        }
    };
    let handle_key: Rc<dyn Fn(i32, bool) -> bool> = {
        let (pose, playing, status, toggle_play) = (pose.clone(), playing.clone(), status.clone(), toggle_play.clone());
        Rc::new(move |code: i32, fine: bool| {
            let step = if fine { FINE_TURN_STEP } else { TURN_STEP };
            let (yaw, pitch) = pose.manual();
            match code {
                WXK_LEFT => pose.set_manual(yaw - step, pitch),
                WXK_RIGHT => pose.set_manual(yaw + step, pitch),
                WXK_UP => pose.set_manual(yaw, (pitch + step).min(PITCH_LIMIT)),
                WXK_DOWN => pose.set_manual(yaw, (pitch - step).max(-PITCH_LIMIT)),
                WXK_HOME => pose.recentre(),
                WXK_END => pose.set_manual(yaw + 180.0, pitch),
                WXK_PAGEUP | WXK_PAGEDOWN => {
                    if let Some((_, control, sr, _)) = playing.borrow().as_ref() {
                        let d = if code == WXK_PAGEUP { SEEK_SECONDS } else { -SEEK_SECONDS } * sr;
                        let pos = (control.position.load(Ordering::Relaxed) as f64 + d).max(0.0);
                        control.position.store(pos as usize, Ordering::Relaxed);
                    }
                }
                WXK_SPACE => {
                    toggle_play();
                    return true;
                }
                _ => return false,
            }
            // keep the yaw within -180..180
            let (y, p) = pose.manual();
            pose.set_manual((y + 180.0).rem_euclid(360.0) - 180.0, p);
            status();
            true
        })
    };
    // see live.rs: a handled key must not go on (skip(false))
    {
        let handle_key = handle_key.clone();
        dialog.on_char_hook(move |e| {
            let WindowEventData::Keyboard(k) = &e else {
                e.skip(true);
                return;
            };
            let handled =
                pad.has_focus() && !k.alt_down() && handle_key(k.get_key_code().unwrap_or(0), k.control_down() || k.shift_down());
            e.skip(!handled);
        });
    }
    pad.on_key_down(move |e| {
        let WindowEventData::Keyboard(k) = &e else {
            e.skip(true);
            return;
        };
        let handled = !k.alt_down() && handle_key(k.get_key_code().unwrap_or(0), k.control_down() || k.shift_down());
        e.skip(!handled);
    });
    {
        let app = app.clone();
        chk_invert.on_toggled(move |_| {
            let on = chk_invert.is_checked();
            {
                let mut s = app.s.borrow_mut();
                s.settings.tracking_invert = on;
                s.tracking_invert.store(on, Ordering::Relaxed);
            }
            save_settings(&app);
        });
    }
    {
        let (app, sources, webcam_line, webcam_shown, status) =
            (app.clone(), sources.clone(), webcam_line.clone(), webcam_shown.clone(), status.clone());
        chk_webcam.on_toggled(move |_| {
            if chk_webcam.is_checked() {
                let chosen = ch_camera.get_selection().map_or(0, |i| i as usize);
                if let Some((_, source)) = sources.get(chosen).cloned() {
                    start_webcam(&app, source);
                    *webcam_line.borrow_mut() = Some(webcam_text(lang, WebcamState::Starting, String::new()));
                    webcam_shown.set(Some(WebcamState::Starting));
                } else {
                    chk_webcam.set_value(false);
                    *webcam_line.borrow_mut() = Some(t(lang, "tracking-camera-none").to_string());
                    webcam_shown.set(None);
                }
                // the state is spoken as the pad's name
                status();
                pad.set_focus();
            } else {
                stop_webcam(&app);
                *webcam_line.borrow_mut() = None;
                webcam_shown.set(None);
                status();
            }
        });
    }
    {
        let (app, sources, webcam_line, webcam_shown, status) =
            (app.clone(), sources.clone(), webcam_line.clone(), webcam_shown.clone(), status.clone());
        ch_camera.on_selection_changed(move |_| {
            let Some((name, source)) = ch_camera.get_selection().and_then(|i| sources.get(i as usize)).cloned() else { return };
            app.s.borrow_mut().settings.webcam_camera = name;
            save_settings(&app);
            // a running webcam changes over
            let running = app.s.borrow().webcam.as_ref().map(|w| w.source.clone());
            if running.is_some_and(|r| r != source) {
                start_webcam(&app, source);
                *webcam_line.borrow_mut() = Some(webcam_text(lang, WebcamState::Starting, String::new()));
                webcam_shown.set(Some(WebcamState::Starting));
                status();
            }
        });
    }
    {
        let (pose, status) = (pose.clone(), status.clone());
        btn_straight.on_click(move |_| {
            pose.recentre();
            status();
            pad.set_focus();
        });
    }
    {
        let playing = playing.clone();
        btn_close.on_click(move |_| {
            if let Some((_, control, _, _)) = playing.borrow().as_ref() {
                control.playing.store(false, Ordering::Relaxed);
            }
            dialog.end_modal(ID_CANCEL);
        });
    }

    let timer = Timer::new(&dialog);
    {
        let (pose, playing, status, status_extra) = (pose.clone(), playing.clone(), status.clone(), status_extra.clone());
        let (app, webcam_line, webcam_shown) = (app.clone(), webcam_line.clone(), webcam_shown.clone());
        let last_step = Rc::new(std::cell::Cell::new(-1i32));
        let was_active = Rc::new(std::cell::Cell::new(udp_connected()));
        let webcam_pending: Rc<Cell<(Option<WebcamState>, u32)>> = Rc::new(Cell::new((None, 0)));
        let was_playing = Rc::new(std::cell::Cell::new(false));
        timer.on_tick(move |_| {
            // ready?
            if playing.borrow().is_none() {
                let ready = result.lock().unwrap().take();
                match ready {
                    Some(Ok(p)) => {
                        let sr = p.mix.sample_rate as f64;
                        let len = p.mix.len();
                        let renderer = TrackedRenderer::new(p.mix, &p.filters, p.gain, pose.clone());
                        let control = renderer.control.clone();
                        let mut renderer = renderer;
                        match StreamPlayer::new(sr as u32, move |data| renderer.fill(data)) {
                            Ok(player) => *playing.borrow_mut() = Some((player, control, sr, len)),
                            Err(e) => *status_extra.borrow_mut() = tf(lang, "play-error", &[("error", e)]),
                        }
                        status();
                    }
                    Some(Err(e)) => {
                        *status_extra.borrow_mut() = e;
                        status();
                    }
                    None => {
                        let step = (*progress.lock().unwrap() * 4.0).floor() as i32;
                        if step != last_step.get() && step > 0 {
                            last_step.set(step);
                            *status_extra.borrow_mut() =
                                format!("{} {} %", t(lang, "tracking-preparing"), (step * 25).min(100));
                            status();
                        }
                    }
                }
            }
            // the tracker's first data, the end of the playback
            let active = udp_connected();
            if active && !was_active.get() {
                was_active.set(true);
                status();
            }
            // the webcam: a new state once it has lasted a moment
            let now = app.s.borrow().webcam.as_ref().map(|w| (w.state(), w.error()));
            let state = now.as_ref().map(|(s, _)| *s);
            if state == webcam_shown.get() {
                webcam_pending.set((state, 0));
            } else {
                let (pending, ticks) = webcam_pending.get();
                let ticks = if pending == state { ticks + 1 } else { 1 };
                webcam_pending.set((state, ticks));
                // (a "no camera" note stays until the box is used again)
                let keep_note = state.is_none() && webcam_line.borrow().is_some() && webcam_shown.get().is_none();
                if ticks >= webcam_settle_ticks(webcam_shown.get(), state) && !keep_note {
                    debug_log(&format!("webcam: {state:?}"));
                    webcam_shown.set(state);
                    *webcam_line.borrow_mut() = now.map(|(s, e)| webcam_text(lang, s, e));
                    status();
                }
            }
            let now_playing = playing.borrow().as_ref().is_some_and(|(_, c, _, _)| c.playing.load(Ordering::Relaxed));
            if was_playing.get() && !now_playing {
                status();
            }
            was_playing.set(now_playing);
        });
    }
    timer.start(100, false);
    pad.set_focus();
    dialog.show_modal();
    timer.stop();
    cancel.store(true, Ordering::Relaxed);
    playing.borrow_mut().take();
    pose.set_manual(0.0, 0.0);
    dialog.destroy();
}
