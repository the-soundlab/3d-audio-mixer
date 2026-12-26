//! Recording a path live: the source plays in real time while the arrow
//! keys (or a gamepad) move it; the movement is recorded with its times and
//! saved as an own path ("as recorded"). The control button keeps the
//! focus and announces the position by its name (clock position, distance,
//! height), at most about three times a second. M puts the source into the
//! middle of the head; the room of the main window can be heard too, and a
//! head tracker turns the scene.
//!
//! wxdragon lets every event go on to the next handler unless the handler
//! says `skip(false)`: a key the char hook handled must stop there, or the
//! pad gets it a second time (Space started and at once stopped the
//! recording) and the dialog turns arrow keys into focus moves.

use super::*;
use engine::live::{clock_position, simplify_recording, LiveControl, LiveRenderer, LiveRoom};

const ANGLE_STEP: f64 = 15.0;
const FINE_ANGLE_STEP: f64 = 5.0;
const METRE_STEP: f64 = 0.25;
const LIVE_DISTANCE_MAX: f64 = 10.0;
const ANNOUNCE_EVERY: Duration = Duration::from_millis(350);
/// A move reaches its new place this long after the key (the renderer
/// glides there; the recording does the same).
const GLIDE: f64 = 0.1;
/// In the recording a point in the middle of the head has distance 0.
const CENTRE_DISTANCE: f64 = 0.0;

// wx key codes
const WXK_SPACE: i32 = 32;
const WXK_RETURN: i32 = 13;
const WXK_END: i32 = 312;
const WXK_HOME: i32 = 313;
const WXK_LEFT: i32 = 314;
const WXK_UP: i32 = 315;
const WXK_RIGHT: i32 = 316;
const WXK_DOWN: i32 = 317;
const WXK_PAGEUP: i32 = 366;
const WXK_PAGEDOWN: i32 = 367;
const WXK_NUMPAD_ENTER: i32 = 370;

struct LiveState {
    /// Unwrapped angle (keeps the turns: 370 = once around and 10 more).
    angle: f64,
    distance: f64,
    height: f64,
    /// In the middle of the head.
    centre: bool,
    recording: bool,
    /// (time, angle unwrapped, distance, height)
    points: Vec<(f64, f64, f64, f64)>,
    recorded: Option<Vec<(f64, f64, f64, f64)>>,
    announce_due: bool,
    last_announce: Instant,
    gamepad: Gamepad,
    /// The stick pushed the middle against the body (said once per push).
    body_said: bool,
}

/// Position text: "3 Uhr, 2 Meter entfernt, auf Ohrhöhe".
fn where_text(lang: Lang, angle: f64, distance: f64, height: f64, centre: bool) -> String {
    if centre {
        return editors::centre_text(lang, height);
    }
    format!(
        "{}, {}, {}",
        tf(lang, "angle-clock", &[("h", clock_position(angle).to_string())]),
        distance_away_text(lang, distance),
        height_text(lang, height)
    )
}

pub(super) fn live_dialog(app: &App) {
    let (lang, audio, busy) = {
        let s = app.s.borrow();
        let audio = match s.active_source {
            0 => s.audio.clone(),
            i => s.extra_sources.get(i - 1).map(|x| x.audio.clone()),
        };
        (s.lang, audio, s.job.is_some())
    };
    if busy {
        return;
    }
    let Some(audio) = audio else {
        message(&app.w.frame, t(lang, "status-select-file"), t(lang, "app-title"), false);
        return;
    };
    let hrtf = match current_choice(&mut app.s.borrow_mut()) {
        Ok(c) => c,
        Err(e) => {
            message(&app.w.frame, &tf(lang, "profile-error", &[("error", e)]), t(lang, "error-title"), true);
            return;
        }
    };
    if let Some(p) = app.s.borrow_mut().player.as_mut() {
        p.pause();
    }
    let (angle, distance, height) = {
        let s = app.s.borrow();
        (
            s.settings.angle,
            s.settings.distance.clamp(DISTANCE_MIN, LIVE_DISTANCE_MAX),
            s.settings.height.clamp(HEIGHT_MIN, HEIGHT_MAX),
        )
    };
    let mono = speaker::live_mono(app, &audio);
    let control = LiveControl::new(angle, distance, height);
    // every elevation the keys can reach
    let el = |h: f64| h.atan2(DISTANCE_MIN).to_degrees();
    let head = tracking::head_tracking(app);
    let renderer = LiveRenderer::new(mono, audio.sample_rate, &hrtf, (el(HEIGHT_MIN), el(HEIGHT_MAX)), control.clone()).with_head(head);
    // the room of the main window (if one is chosen)
    let room_params = {
        let s = app.s.borrow();
        let p = movement_params(&s, &main_movement(&s), &hrtf);
        let name = room_name(&s);
        p.reverb.is_some().then_some((p, name))
    };
    let player = match crate::player::LivePlayer::new(renderer, control.clone()) {
        Ok(p) => p,
        Err(e) => {
            message(&app.w.frame, &tf(lang, "play-error", &[("error", e)]), t(lang, "error-title"), true);
            return;
        }
    };
    let duration = audio.duration();
    let sr = audio.sample_rate as f64;

    let dialog = Dialog::builder(&app.w.frame, t(lang, "live-title"))
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .with_size(700, 520)
        .build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    // (the label right before its text field: Alt+letter of a label goes to
    // the next control created after it)
    let help_label = StaticText::builder(&dialog).with_label(t(lang, "live-help-label")).build();
    let help = TextCtrl::builder(&dialog)
        .with_value(&t(lang, "live-help").replace('\n', "\r\n"))
        .with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly)
        .build();
    help.set_accessibility_label(&plain(t(lang, "live-help-label")));
    let pad = Button::builder(&dialog).with_label("-").build();
    let chk_room = CheckBox::builder(&dialog).with_label(t(lang, "live-room")).build();
    if room_params.is_none() {
        chk_room.set_label(t(lang, "live-room-none"));
        chk_room.enable(false);
    }
    let btn_save = Button::builder(&dialog).with_label(t(lang, "live-save")).build();
    let btn_close = Button::builder(&dialog).with_id(ID_CANCEL).with_label(t(lang, "dlg-close")).build();
    sizer.add(&pad, 0, SizerFlag::All | SizerFlag::Expand, 10);
    sizer.add(&chk_room, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Bottom, 10);
    sizer.add(&help_label, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, 8);
    sizer.add(&help, 1, SizerFlag::All | SizerFlag::Expand, 6);
    sizer.add_sizer(&editors::button_row(&dialog, &[&btn_save, &btn_close]), 0, SizerFlag::All | SizerFlag::AlignRight, 4);
    dialog.set_sizer(sizer, true);
    dialog.set_escape_id(ID_CANCEL);

    let st = Rc::new(RefCell::new(LiveState {
        angle,
        distance,
        height,
        centre: false,
        recording: false,
        points: Vec::new(),
        recorded: None,
        announce_due: false,
        last_announce: Instant::now(),
        gamepad: Gamepad::default(),
        body_said: false,
    }));
    let status = {
        let st = st.clone();
        move |extra: Option<String>| {
            let s = st.borrow();
            let place = where_text(lang, s.angle, s.distance, s.height, s.centre);
            let text = match extra {
                Some(e) => format!("{} – {e} – {place}", t(lang, "live-pad")),
                None if s.recording => format!("{} – {} – {place}", t(lang, "live-pad"), t(lang, "live-recording")),
                None => format!("{} – {place}", t(lang, "live-pad")),
            };
            pad.set_label(&text);
        }
    };
    status(Some(t(lang, "live-ready").to_string()));

    // A move: new target, recorded while recording, announced soon. The
    // source stayed at its place until now and glides to the new one, so
    // the recording gets both: the old place now, the new one a moment
    // later (before, the recorded path crept from one key press to the next).
    let moved = {
        let (st, control) = (st.clone(), control.clone());
        move || {
            let mut s = st.borrow_mut();
            control.set_target(s.angle.rem_euclid(360.0), s.distance, s.height);
            control.set_centre(s.centre);
            if s.recording {
                let time = control.position.load(Ordering::Relaxed) as f64 / sr;
                let new = recorded_place(&s);
                if let Some(last) = s.points.last_mut() {
                    // (the last move is cut short by this one)
                    last.0 = last.0.min(time);
                }
                if let Some(&last) = s.points.last() {
                    if time > last.0 + 1e-3 {
                        s.points.push((time, last.1, last.2, last.3));
                    }
                }
                s.points.push((time + GLIDE, new.0, new.1, new.2));
            }
            s.announce_due = true;
        }
    };
    let start_stop = {
        let (st, control, status) = (st.clone(), control.clone(), status.clone());
        move || {
            let recording = st.borrow().recording;
            if recording {
                control.playing.store(false, Ordering::Relaxed);
                let time = control.position.load(Ordering::Relaxed) as f64 / sr;
                let text = {
                    let mut s = st.borrow_mut();
                    s.recording = false;
                    let end = time.min(duration);
                    for p in s.points.iter_mut() {
                        p.0 = p.0.min(end);
                    }
                    let place = recorded_place(&s);
                    if s.points.last().is_none_or(|l| l.0 < end) {
                        s.points.push((end, place.0, place.1, place.2));
                    }
                    let points = std::mem::take(&mut s.points);
                    let n = points.len();
                    s.recorded = Some(points);
                    tf(
                        lang,
                        "live-stopped",
                        &[("s", i18n::number(lang, (time.min(duration) * 10.0).round() / 10.0)), ("n", n.to_string())],
                    )
                };
                status(Some(text));
            } else {
                {
                    let mut s = st.borrow_mut();
                    s.recording = true;
                    let place = recorded_place(&s);
                    s.points = vec![(0.0, place.0, place.1, place.2)];
                }
                control.position.store(0, Ordering::Relaxed);
                control.finished.store(false, Ordering::Relaxed);
                control.playing.store(true, Ordering::Relaxed);
                status(None);
            }
        }
    };
    let step_angle = |s: &mut LiveState, d: f64| s.angle += d;
    // the nearest equivalent of `target` (keeps the turns)
    let goto_angle = |s: &mut LiveState, target: f64| {
        let diff = (target - s.angle + 180.0).rem_euclid(360.0) - 180.0;
        s.angle += diff;
    };

    // Handles one key of the control pad; false = not ours.
    let handle_key: Rc<dyn Fn(i32, bool) -> bool> = {
        let (st, moved, start_stop, status) = (st.clone(), moved.clone(), start_stop.clone(), status.clone());
        Rc::new(move |code: i32, fine: bool| {
            let step = if fine { FINE_ANGLE_STEP } else { ANGLE_STEP };
            // (the middle below the ears is the body: no way down there)
            let mut body = false;
            {
                let mut s = st.borrow_mut();
                if code == b'M' as i32 || code == b'm' as i32 {
                    s.centre = true;
                    s.height = s.height.max(0.0);
                    drop(s);
                    moved();
                    return true;
                }
                // every other move leaves the middle (from where it was
                // before); the height moves it up and down above the head
                let was_centre = std::mem::replace(&mut s.centre, false);
                match code {
                    WXK_LEFT => step_angle(&mut s, -step),
                    WXK_RIGHT => step_angle(&mut s, step),
                    WXK_UP => s.distance = (s.distance + METRE_STEP).min(LIVE_DISTANCE_MAX),
                    WXK_DOWN => s.distance = (s.distance - METRE_STEP).max(DISTANCE_MIN),
                    WXK_PAGEUP => {
                        s.height = (s.height + METRE_STEP).min(HEIGHT_MAX);
                        s.centre = was_centre;
                    }
                    WXK_PAGEDOWN => {
                        let lowest = if was_centre { 0.0 } else { HEIGHT_MIN };
                        body = was_centre && s.height - METRE_STEP < -1e-9;
                        s.height = (s.height - METRE_STEP).max(lowest);
                        s.centre = was_centre;
                    }
                    WXK_HOME => goto_angle(&mut s, 0.0),
                    WXK_END => goto_angle(&mut s, 180.0),
                    c if (b'1' as i32..=b'9' as i32).contains(&c) => goto_angle(&mut s, (c - b'0' as i32) as f64 * 30.0),
                    c if c == b'0' as i32 => goto_angle(&mut s, 300.0),
                    WXK_SPACE | WXK_RETURN | WXK_NUMPAD_ENTER => {
                        s.centre = was_centre;
                        drop(s);
                        start_stop();
                        return true;
                    }
                    _ => {
                        s.centre = was_centre;
                        return false;
                    }
                }
            }
            moved();
            if body {
                st.borrow_mut().announce_due = false;
                status(Some(t(lang, "control-limit-body").to_string()));
            }
            true
        })
    };
    // The dialog's char hook comes first (before wx turns arrow keys into
    // focus navigation). wx only generates it for the active window, so the
    // pad's own key-down event is the fallback; a key the hook handled never
    // reaches the pad, nothing runs twice.
    {
        let handle_key = handle_key.clone();
        dialog.on_char_hook(move |e| {
            let WindowEventData::Keyboard(k) = &e else {
                e.skip(true);
                return;
            };
            let handled =
                pad.has_focus() && !k.alt_down() && handle_key(k.get_key_code().unwrap_or(0), k.control_down() || k.shift_down());
            // handled: stop here (no second run in the pad, no focus move)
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
    // the room: computed in the background the first time it is switched on;
    // the check box announces when it is ready (renamed by the timer)
    let room_done = Arc::new(AtomicBool::new(false));
    let room_announce: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    if let Some((params, name)) = room_params {
        let control = control.clone();
        let (room_done, room_announce) = (room_done.clone(), room_announce.clone());
        let started = Rc::new(std::cell::Cell::new(false));
        chk_room.on_toggled(move |_| {
            let on = chk_room.is_checked();
            control.room_on.store(on, Ordering::Relaxed);
            if !on || started.get() {
                chk_room.set_label(t(lang, "live-room"));
                return;
            }
            started.set(true);
            chk_room.set_label(t(lang, "live-room-computing"));
            // (an & in the room's name is no mnemonic)
            *room_announce.borrow_mut() = Some(tf(lang, "live-room-ready", &[("name", name.replace('&', "&&"))]));
            let (control, params, done) = (control.clone(), params.clone(), room_done.clone());
            std::thread::spawn(move || {
                crate::lower_thread_priority();
                let room = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| LiveRoom::new(&params, distance, height)))
                    .ok()
                    .flatten();
                *control.room.lock().unwrap() = room;
                done.store(true, Ordering::Relaxed);
            });
        });
    }    {
        let st = st.clone();
        let app = app.clone();
        btn_save.on_click(move |_| {
            let recorded = st.borrow().recorded.clone();
            let Some(points) = recorded.filter(|p| p.len() >= 2 && p.last().is_some_and(|l| l.0 > 0.0)) else {
                message(&dialog, t(lang, "live-nothing"), t(lang, "app-title"), false);
                pad.set_focus();
                return;
            };
            save_recording(&app, &dialog, &points);
        });
    }
    {
        let control = control.clone();
        btn_close.on_click(move |_| {
            control.playing.store(false, Ordering::Relaxed);
            dialog.end_modal(ID_CANCEL);
        });
    }

    let timer = Timer::new(&dialog);
    {
        let (st, moved, start_stop, control) = (st.clone(), moved.clone(), start_stop.clone(), control.clone());
        let (room_done, room_announce) = (room_done.clone(), room_announce.clone());
        timer.on_tick(move |_| {
            if room_done.load(Ordering::Relaxed) {
                if let Some(label) = room_announce.borrow_mut().take() {
                    chk_room.set_label(&label);
                }
            }
            // gamepad
            let pad_input = st.borrow_mut().gamepad.poll();
            if let Some(input) = pad_input {
                let mut changed = false;
                let mut body = false;
                {
                    let mut s = st.borrow_mut();
                    // (as with the keys: moving leaves the middle, the height doesn't)
                    if let Some(direction) = input.direction {
                        let before = s.angle;
                        goto_angle(&mut s, direction);
                        if (s.angle - before).abs() > 0.5 {
                            changed = true;
                            s.centre = false;
                        }
                    }
                    if input.turn != 0.0 {
                        s.angle += input.turn;
                        changed = true;
                        s.centre = false;
                    }
                    if input.distance != 0.0 {
                        s.distance = (s.distance + input.distance).clamp(DISTANCE_MIN, LIVE_DISTANCE_MAX);
                        changed = true;
                        s.centre = false;
                    }
                    if input.height >= 0.0 {
                        s.body_said = false;
                    }
                    if input.height != 0.0 {
                        // (the middle below the ears is the body)
                        let lowest = if s.centre { 0.0 } else { HEIGHT_MIN };
                        let want = s.height + input.height;
                        if s.centre && want < -1e-9 && !s.body_said {
                            body = true;
                            s.body_said = true;
                        }
                        let new = want.clamp(lowest, HEIGHT_MAX);
                        changed |= (new - s.height).abs() > 1e-12;
                        s.height = new;
                    }
                }
                if changed {
                    moved();
                }
                if body {
                    st.borrow_mut().announce_due = false;
                    status(Some(t(lang, "control-limit-body").to_string()));
                }
                if input.start_stop {
                    start_stop();
                }
            }
            // the end of the audio ends the recording
            if st.borrow().recording && control.finished.load(Ordering::Relaxed) {
                start_stop();
            }
            let due = {
                let s = st.borrow();
                s.announce_due && s.last_announce.elapsed() >= ANNOUNCE_EVERY
            };
            if due {
                {
                    let mut s = st.borrow_mut();
                    s.announce_due = false;
                    s.last_announce = Instant::now();
                }
                status(None);
            }
        });
    }
    timer.start(50, false);
    pad.set_focus();
    dialog.show_modal();
    timer.stop();
    drop(player);
    dialog.destroy();
}

/// The place as recorded: (angle unwrapped, distance, height); the middle
/// of the head has distance 0 (and its height above / below the head).
fn recorded_place(s: &LiveState) -> (f64, f64, f64) {
    if s.centre {
        (s.angle, CENTRE_DISTANCE, s.height)
    } else {
        (s.angle, s.distance, s.height)
    }
}

/// Simplifies the recording, asks for a name and stores it as own path
/// ("as recorded", then staying at the end).
fn save_recording(app: &App, parent: &Dialog, points: &[(f64, f64, f64, f64)]) {
    let lang = app.s.borrow().lang;
    let mut simple = simplify_recording(points, 2.0, 0.05);
    // at most 170 degrees between two points (the path takes the shortest way)
    let mut split = Vec::with_capacity(simple.len());
    for (i, p) in simple.iter().enumerate() {
        // (into or out of the middle: straight, whatever the direction)
        if let Some(prev) = i.checked_sub(1).map(|j| simple[j]).filter(|q| q.2 > CENTRE_DISTANCE && p.2 > CENTRE_DISTANCE) {
            let pieces = ((p.1 - prev.1).abs() / 170.0).ceil() as usize;
            for k in 1..pieces {
                let u = k as f64 / pieces as f64;
                let lerp = |a: f64, b: f64| a + (b - a) * u;
                split.push((lerp(prev.0, p.0), lerp(prev.1, p.1), lerp(prev.2, p.2), lerp(prev.3, p.3)));
            }
        }
        split.push(*p);
    }
    simple = split;
    simple.truncate(settings::MAX_RECORDED_POINTS);
    let path_points: Vec<settings::PathPoint> = simple
        .iter()
        .map(|&(time, angle, distance, height)| {
            let centre = distance <= CENTRE_DISTANCE;
            settings::PathPoint {
                angle: angle.rem_euclid(360.0),
                distance: if centre { 1.0 } else { distance },
                height,
                route: "shortest".into(),
                time: Some((time * 1000.0).round() / 1000.0),
                centre,
            }
        })
        .collect();
    store_path(app, parent, t(lang, "live-name-title"), path_points);
}

/// Asks for a name and stores recorded points as own path ("as recorded",
/// then staying at the end), chosen in the main window.
pub(super) fn store_path(app: &App, parent: &Dialog, title: &str, path_points: Vec<settings::PathPoint>) {
    let lang = app.s.borrow().lang;
    let Some(name) = ask_name(app, parent, title, t(lang, "live-name-question"), "") else {
        return;
    };
    let clash = app.s.borrow().settings.user_paths.iter().any(|p| p.name.to_lowercase() == name.to_lowercase());
    if clash && !confirm(app, parent, &tf(lang, "paths-overwrite", &[("name", name.clone())])) {
        return;
    }
    {
        let mut s = app.s.borrow_mut();
        let list = &mut s.settings.user_paths;
        list.retain(|p| p.name.to_lowercase() != name.to_lowercase());
        list.push(settings::UserPath { name: name.clone(), points: path_points });
        list.sort_by_key(|p| p.name.to_lowercase());
        s.settings.path = format!("own:{name}");
        s.settings.shape = Shape::Custom.key().to_string();
        s.settings.path_duration = -1.0;
        s.settings.path_after = AfterEnd::Stay.key().to_string();
    }
    refresh_movement(app);
    editors::main_window_paths_changed(app);
    message(parent, &tf(lang, "live-saved", &[("name", name)]), t(lang, "app-title"), false);
}

// ---------------------------------------------------------------- gamepad

/// What the gamepad asks for since the last poll.
#[derive(Default)]
struct PadInput {
    /// Left stick pushed out: points the source in this direction (deg).
    direction: Option<f64>,
    turn: f64,
    distance: f64,
    height: f64,
    start_stop: bool,
}

/// XInput controller (Xbox and compatible), polled every 50 ms.
#[derive(Default)]
struct Gamepad {
    buttons: u16,
    repeat_at: Option<Instant>,
}

impl Gamepad {
    fn poll(&mut self) -> Option<PadInput> {
        use windows_sys::Win32::UI::Input::XboxController::{
            XInputGetState, XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_DPAD_DOWN, XINPUT_GAMEPAD_DPAD_LEFT, XINPUT_GAMEPAD_DPAD_RIGHT,
            XINPUT_GAMEPAD_DPAD_UP, XINPUT_GAMEPAD_LEFT_SHOULDER, XINPUT_GAMEPAD_RIGHT_SHOULDER, XINPUT_STATE,
        };
        let mut state: XINPUT_STATE = unsafe { std::mem::zeroed() };
        let connected = (0..4).any(|i| unsafe { XInputGetState(i, &mut state) } == 0);
        if !connected {
            return None;
        }
        let g = state.Gamepad;
        let mut input = PadInput::default();
        let (x, y) = (g.sThumbLX as f64 / 32767.0, g.sThumbLY as f64 / 32767.0);
        if x.hypot(y) > 0.6 {
            input.direction = Some(x.atan2(y).to_degrees().rem_euclid(360.0));
        }
        let ry = g.sThumbRY as f64 / 32767.0;
        if ry.abs() > 0.3 {
            input.distance = ry * 0.1;
        }
        let pressed = g.wButtons & !self.buttons;
        let held = g.wButtons;
        self.buttons = g.wButtons;
        if pressed & XINPUT_GAMEPAD_A != 0 {
            input.start_stop = true;
        }
        // d-pad and shoulders: one step when pressed, then repeated
        let stepping = XINPUT_GAMEPAD_DPAD_LEFT
            | XINPUT_GAMEPAD_DPAD_RIGHT
            | XINPUT_GAMEPAD_DPAD_UP
            | XINPUT_GAMEPAD_DPAD_DOWN
            | XINPUT_GAMEPAD_LEFT_SHOULDER
            | XINPUT_GAMEPAD_RIGHT_SHOULDER;
        let step_now = if pressed & stepping != 0 {
            self.repeat_at = Some(Instant::now() + Duration::from_millis(400));
            true
        } else if held & stepping != 0 && self.repeat_at.is_some_and(|t| Instant::now() >= t) {
            self.repeat_at = Some(Instant::now() + Duration::from_millis(120));
            true
        } else {
            false
        };
        if step_now {
            if held & XINPUT_GAMEPAD_DPAD_LEFT != 0 {
                input.turn -= ANGLE_STEP;
            }
            if held & XINPUT_GAMEPAD_DPAD_RIGHT != 0 {
                input.turn += ANGLE_STEP;
            }
            if held & XINPUT_GAMEPAD_DPAD_UP != 0 {
                input.distance += METRE_STEP;
            }
            if held & XINPUT_GAMEPAD_DPAD_DOWN != 0 {
                input.distance -= METRE_STEP;
            }
            if held & XINPUT_GAMEPAD_RIGHT_SHOULDER != 0 {
                input.height += METRE_STEP;
            }
            if held & XINPUT_GAMEPAD_LEFT_SHOULDER != 0 {
                input.height -= METRE_STEP;
            }
        }
        let nothing =
            input.direction.is_none() && input.turn == 0.0 && input.distance == 0.0 && input.height == 0.0 && !input.start_stop;
        (!nothing).then_some(input)
    }
}
