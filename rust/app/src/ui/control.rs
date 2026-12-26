//! Moving the source in real time (Playback menu, Ctrl+L). The control area
//! ("Kontrollbereich") takes almost every key while it has the focus, like
//! the play area of MIDI Studio: a keyboard hook of the window thread takes
//! the keys before Windows turns them into characters or focus moves (no
//! beeps, the screen reader doesn't read letters); Tab, Escape, Alt, the
//! function keys and Ctrl combinations pass, so Tab leaves the area.
//!
//! The arrow keys move the source left / right and to the front / back,
//! Page up / down up and down: a short press moves one step, holding keeps
//! moving at the chosen speed, so the source glides (and can pass through
//! the head - engine::live::cartesian). It plays through the live renderer
//! with the room of the main window; walls, floor and ceiling stop it, so
//! the export (same bounds) matches what was heard. The place is announced
//! as the area's accessible value when a move ends. While playing the
//! movement is recorded; "Export" mixes the file with it (room, sound and
//! format of the main window), or it is saved as own path.
//!
//! A gamepad (XInput) works too, while the dialog is the active window: the
//! d-pad and the shoulder buttons like the direction keys, the sticks move
//! smoothly (the further, the faster), the face buttons play, go to the
//! start place, into the middle and announce (see `pad_actions`).
//!
//! The hook only queues what a key does; the dialog's timer (20 ms) works
//! the queue off, moves the source and records - nothing in the hook
//! touches the dialog's state. The area's window is also subclassed: it
//! tells the dialog it wants the arrow keys and queues key messages that
//! reach it anyway (the hook only sees real keyboard input; key messages
//! posted to the window - tests - come this way).

use super::*;
use engine::live::{cartesian, simplify_recording, LiveControl, LiveRenderer, LiveRoom};
use engine::path::{CustomPath, Route, Waypoint, CENTRE_RADIUS, CUSTOM_MIN_DURATION};
use std::cell::Cell;
use wxdragon::accessible::{AccObjectType, AccRole, Accessible};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, IsWindowEnabled, VK_APPS, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_F1, VK_F24, VK_HOME, VK_INSERT,
    VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_NEXT, VK_NUMLOCK, VK_PRIOR, VK_RCONTROL, VK_RETURN,
    VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SNAPSHOT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Input::XboxController::{
    XInputGetState, XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_BACK, XINPUT_GAMEPAD_DPAD_DOWN, XINPUT_GAMEPAD_DPAD_LEFT,
    XINPUT_GAMEPAD_DPAD_RIGHT, XINPUT_GAMEPAD_DPAD_UP, XINPUT_GAMEPAD_LEFT_SHOULDER, XINPUT_GAMEPAD_RIGHT_SHOULDER, XINPUT_GAMEPAD_START,
    XINPUT_GAMEPAD_X, XINPUT_GAMEPAD_Y, XINPUT_STATE,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetForegroundWindow, SetWindowsHookExW, UnhookWindowsHookEx, DLGC_WANTARROWS, DLGC_WANTCHARS, DLGC_WANTMESSAGE,
    HHOOK, MSG, WH_KEYBOARD, WM_CHAR, WM_GETDLGCODE, WM_KEYDOWN, WM_KEYUP,
};

/// A short press moves this far (m); with Shift or Ctrl FINE_STEP.
const STEP: f64 = 0.25;
const FINE_STEP: f64 = 0.1;
/// Held with Shift or Ctrl: this share of the speed.
const FINE_FACTOR: f64 = 0.25;
/// Farthest from the head without a room (m, each way).
const OPEN_LIMIT: f64 = 10.0;
/// The speeds of the list (m/s) and their texts.
pub(crate) const SPEEDS: [(f64, &str); 4] =
    [(0.5, "control-speed-slow"), (1.0, "control-speed-normal"), (2.0, "control-speed-fast"), (4.0, "control-speed-very-fast")];
const TICK_MS: i32 = 20;
/// The saved movement keeps every place within this (m).
const KEEP_TOLERANCE: f64 = 0.03;
/// A move made while paused: the recording glides to the new place in this
/// time after playback goes on (the renderer glides too).
const RESUME_GLIDE: f64 = 0.05;
/// Gamepad sticks: no movement within this share of the way around the
/// middle (XInput suggests about 0.25); beyond it the speed grows to the full
/// chosen speed at the edge.
const STICK_DEAD: f64 = 0.25;
/// Gamepad triggers pressed beyond this: fine, like Shift or Ctrl.
const TRIGGER_FINE: f64 = 0.5;
/// A gamepad slot without a pad is asked again after this (XInput is slow
/// for empty slots).
const PAD_RESCAN: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dir {
    Left,
    Right,
    Front,
    Back,
    Up,
    Down,
}

impl Dir {
    /// 0 = right (x), 1 = front, 2 = up.
    fn axis(self) -> usize {
        match self {
            Dir::Left | Dir::Right => 0,
            Dir::Front | Dir::Back => 1,
            Dir::Up | Dir::Down => 2,
        }
    }
    fn sign(self) -> f64 {
        match self {
            Dir::Right | Dir::Front | Dir::Up => 1.0,
            _ => -1.0,
        }
    }
    fn index(self) -> usize {
        self as usize
    }
    /// The direction along `axis` with the sign of `delta`.
    fn of(axis: usize, delta: f64) -> Dir {
        match (axis, delta > 0.0) {
            (0, true) => Dir::Right,
            (0, false) => Dir::Left,
            (1, true) => Dir::Front,
            (1, false) => Dir::Back,
            (_, true) => Dir::Up,
            (_, false) => Dir::Down,
        }
    }
}

/// What a key does in the control area.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    /// A direction key pressed (true) or released.
    Move(Dir, bool),
    PlayPause,
    /// Back to the start of the file (a new recording).
    Restart,
    /// Back to the place where the source was when the dialog opened.
    Home,
    /// Into the middle of the head (the height stays).
    Centre,
    /// Say place and time.
    Announce,
    /// Ctrl+T: head tracking with the camera on / off.
    HeadTracking,
    /// The focus left: nothing is held any more.
    ReleaseAll,
    /// A Tab that reached the area: on to the next (true) or previous control.
    Navigate(bool),
    /// An Escape that reached the area: close the dialog.
    Close,
    /// Taken without doing anything (no beep).
    Swallow,
    /// Left to Windows and wx (Tab, Escape, Alt, function keys …).
    Pass,
}

/// The action of a key message; `repeat` = auto-repeat of a held key.
fn classify(vk: u16, up: bool, repeat: bool, ctrl: bool, alt: bool) -> Action {
    let dir = match vk {
        VK_LEFT => Some(Dir::Left),
        VK_RIGHT => Some(Dir::Right),
        VK_UP => Some(Dir::Front),
        VK_DOWN => Some(Dir::Back),
        VK_PRIOR => Some(Dir::Up),
        VK_NEXT => Some(Dir::Down),
        _ => None,
    };
    // releasing always counts (also when Alt or Ctrl went down meanwhile),
    // or the source would keep moving
    if let (Some(d), true) = (dir, up) {
        return Action::Move(d, false);
    }
    if alt || matches!(vk, VK_MENU | VK_LMENU | VK_RMENU) {
        return Action::Pass;
    }
    match vk {
        VK_TAB | VK_ESCAPE | VK_APPS | VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_LWIN
        | VK_RWIN | VK_CAPITAL | VK_NUMLOCK | VK_INSERT | VK_SNAPSHOT => return Action::Pass,
        v if (VK_F1..=VK_F24).contains(&v) => return Action::Pass,
        _ => {}
    }
    if let Some(d) = dir {
        // (Ctrl or Shift with an arrow: a fine move)
        return if repeat { Action::Swallow } else { Action::Move(d, true) };
    }
    if ctrl {
        // (Ctrl+T switches the head tracking, once per press)
        return match vk {
            v if v == b'T' as u16 && !up && !repeat => Action::HeadTracking,
            v if v == b'T' as u16 => Action::Swallow,
            _ => Action::Pass,
        };
    }
    if up || repeat {
        return Action::Swallow;
    }
    match vk {
        VK_SPACE => Action::PlayPause,
        VK_BACK => Action::Restart,
        VK_HOME => Action::Home,
        VK_RETURN => Action::Announce,
        v if v == b'M' as u16 => Action::Centre,
        _ => Action::Swallow,
    }
}

thread_local! {
    static HOOK: Cell<HHOOK> = const { Cell::new(std::ptr::null_mut()) };
    /// The control area's window; keys count only while it has the focus.
    static AREA: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
    static QUEUE: RefCell<Vec<Action>> = const { RefCell::new(Vec::new()) };
}

fn key_down(vk: u16) -> bool {
    unsafe { GetKeyState(vk as i32) < 0 }
}

/// Queues what a key message (virtual key, lParam flags as in WM_KEYDOWN)
/// does; false = not ours (left to Windows and wx).
fn queue_key(vk: u16, flags: u32) -> bool {
    let up = flags & (1 << 31) != 0;
    let repeat = !up && flags & (1 << 30) != 0;
    let alt = flags & (1 << 29) != 0 || key_down(VK_MENU);
    match classify(vk, up, repeat, key_down(VK_CONTROL), alt) {
        Action::Pass => false,
        Action::Swallow => true,
        action => {
            push_action(action);
            true
        }
    }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // HC_ACTION only: with HC_NOREMOVE someone just peeks, the same key
    // comes again with HC_ACTION
    if code == 0 {
        let area = AREA.with(|a| a.get());
        if !area.is_null() && GetFocus() == area && queue_key(wparam as u16, lparam as u32) {
            return 1;
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

const SUBCLASS_ID: usize = 0x3D_C0;
/// MSAA: the value of an object changed (screen readers speak it when the
/// object has the focus).
const EVENT_OBJECT_VALUECHANGE: u32 = 0x800E;

fn push_action(action: Action) {
    QUEUE.with(|q| {
        if let Ok(mut q) = q.try_borrow_mut() {
            q.push(action);
        }
    });
}

/// The control area's window procedure in front of wx's: wants the arrow
/// keys and Enter (no focus moves, no default button), Tab and Escape stay
/// the dialog's; queues key messages the hook didn't take.
unsafe extern "system" fn area_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _id: usize, _data: usize) -> LRESULT {
    match msg {
        WM_GETDLGCODE => {
            // Wanting every key (DLGC_WANTMESSAGE) made wx leave Tab to the
            // area: a keyboard trap (user report, 1.8.1). The key asked about
            // is in the message wx hands along, else on the keyboard.
            let m = lparam as *const MSG;
            let dialog_key = if m.is_null() {
                key_down(VK_TAB) || key_down(VK_ESCAPE)
            } else {
                matches!((*m).wParam as u16, VK_TAB | VK_ESCAPE)
            };
            let wanted = DLGC_WANTARROWS | DLGC_WANTCHARS;
            return (if dialog_key { wanted } else { wanted | DLGC_WANTMESSAGE }) as LRESULT;
        }
        // (a Tab or Escape that reached the area anyway: what the dialog does)
        WM_KEYDOWN if wparam as u16 == VK_TAB => {
            push_action(Action::Navigate(!key_down(VK_SHIFT)));
            return 0;
        }
        WM_KEYDOWN if wparam as u16 == VK_ESCAPE => {
            push_action(Action::Close);
            return 0;
        }
        WM_KEYDOWN | WM_KEYUP if queue_key(wparam as u16, lparam as u32) => return 0,
        // (characters of keys the area took)
        WM_CHAR => return 0,
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

fn install_hook(area: HWND) {
    AREA.with(|a| a.set(area));
    QUEUE.with(|q| q.borrow_mut().clear());
    unsafe { SetWindowSubclass(area, Some(area_proc), SUBCLASS_ID, 0) };
    HOOK.with(|h| {
        if h.get().is_null() {
            h.set(unsafe { SetWindowsHookExW(WH_KEYBOARD, Some(hook_proc), std::ptr::null_mut(), GetCurrentThreadId()) });
        }
    });
}

fn remove_hook() {
    let area = AREA.with(|a| a.get());
    if !area.is_null() {
        unsafe { RemoveWindowSubclass(area, Some(area_proc), SUBCLASS_ID) };
    }
    HOOK.with(|h| {
        if !h.get().is_null() {
            unsafe { UnhookWindowsHookEx(h.get()) };
            h.set(std::ptr::null_mut());
        }
    });
    AREA.with(|a| a.set(std::ptr::null_mut()));
}

fn take_queue() -> Vec<Action> {
    QUEUE.with(|q| q.try_borrow_mut().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default())
}

/// The source's place and movement: metres to the right, to the front and
/// above the ears.
struct Area {
    place: [f64; 3],
    start: [f64; 3],
    /// The last direction (kept on the axis through the head).
    angle: f64,
    min: [f64; 3],
    max: [f64; 3],
    /// The bounds are the room's walls (else the open limits).
    walls: bool,
    held: [bool; 6],
    /// Gamepad sticks per axis (-1 ... 1, share of the speed).
    analog: [f64; 3],
    /// What is left of the step of a short press, per axis (signed).
    pending: [f64; 3],
    /// This direction met a wall during the current press (said once).
    blocked: [bool; 6],
    /// Moved since the place was last announced.
    moved: bool,
    /// (time s, right, front, up) while playing.
    take: Vec<(f64, f64, f64, f64)>,
    /// No recording before this time (gliding after a pause).
    record_from: f64,
    /// The end of the file was reached and announced.
    ended: bool,
}

/// Whether a place (right, front, up) is inside the body: below the ears
/// and closer than CENTRE_RADIUS to the axis through the head (no source may
/// go there since 1.10.0, see engine::path::in_body).
fn in_body(p: [f64; 3]) -> bool {
    engine::path::in_body([p[0], p[2], -p[1]])
}

/// The nearest place outside the body (engine::path::outside_body).
fn out_of_body(p: [f64; 3]) -> [f64; 3] {
    let q = engine::path::outside_body([p[0], p[2], -p[1]]);
    [q[0], -q[2], q[1]]
}

impl Area {
    fn new(start: [f64; 3], angle: f64, min: [f64; 3], max: [f64; 3], walls: bool) -> Area {
        // (a room too small for a margin: no way to go there)
        let max: [f64; 3] = std::array::from_fn(|i| max[i].max(min[i]));
        let start = out_of_body(std::array::from_fn(|i| start[i].clamp(min[i], max[i])));
        Area {
            place: start,
            start,
            angle,
            min,
            max,
            walls,
            held: [false; 6],
            analog: [0.0; 3],
            pending: [0.0; 3],
            blocked: [false; 6],
            moved: false,
            take: Vec::new(),
            record_from: 0.0,
            ended: false,
        }
    }

    fn press(&mut self, d: Dir, fine: bool) {
        self.held[d.index()] = true;
        self.blocked[d.index()] = false;
        self.pending[d.axis()] = d.sign() * if fine { FINE_STEP } else { STEP };
    }

    fn release(&mut self, d: Dir) {
        self.held[d.index()] = false;
    }

    fn moving(&self) -> bool {
        self.held.iter().any(|&h| h) || self.pending.iter().any(|&p| p != 0.0) || self.analog.iter().any(|&v| v != 0.0)
    }

    /// The gamepad sticks (right, front, up; -1 ... 1).
    fn set_analog(&mut self, v: [f64; 3]) {
        for (axis, &value) in v.iter().enumerate() {
            let (pos, neg) = (Dir::of(axis, 1.0), Dir::of(axis, -1.0));
            // (the stick let go or turned round: a wall is said again)
            let new_push = value == 0.0 || value.signum() != self.analog[axis].signum();
            if new_push && !self.held[pos.index()] && !self.held[neg.index()] {
                self.blocked[pos.index()] = false;
                self.blocked[neg.index()] = false;
            }
        }
        self.analog = v;
    }

    /// Moves for `dt` seconds at `speed` m/s; returns whether the place
    /// changed and the direction that just met a wall (once per press) -
    /// with true if that was the body below the head.
    fn advance(&mut self, dt: f64, speed: f64) -> (bool, Option<(Dir, bool)>) {
        let mut changed = false;
        let mut wall = None;
        let way = speed * dt;
        for axis in 0..3 {
            let (pos, neg) = (Dir::of(axis, 1.0), Dir::of(axis, -1.0));
            if self.held[pos.index()] && self.held[neg.index()] {
                // both ways at once: stands still
                self.pending[axis] = 0.0;
                continue;
            }
            let dir = self.held[pos.index()] as i32 - self.held[neg.index()] as i32;
            let p = self.pending[axis];
            let delta = if dir != 0 {
                let d = dir as f64 * way;
                // (a held key uses up its own step)
                self.pending[axis] = if p * d > 0.0 { p.signum() * (p.abs() - way).max(0.0) } else { 0.0 };
                d
            } else if p != 0.0 {
                let d = p.signum() * way.min(p.abs());
                self.pending[axis] = if (p - d).abs() < 1e-12 { 0.0 } else { p - d };
                d
            } else {
                self.analog[axis] * way
            };
            if delta == 0.0 {
                continue;
            }
            let want = self.place[axis] + delta;
            let mut now = want.clamp(self.min[axis], self.max[axis]);
            // the body below the head stops it like a wall: going down in
            // the middle at ear level, going in beside the body at its side
            let mut moved_to = self.place;
            moved_to[axis] = now;
            let body = in_body(moved_to);
            if body {
                now = if axis == 2 {
                    0.0
                } else {
                    let other = self.place[1 - axis];
                    let edge = (CENTRE_RADIUS * CENTRE_RADIUS - other * other).max(0.0).sqrt() + 1e-9;
                    let side = if self.place[axis].abs() > 1e-12 { self.place[axis].signum() } else { -delta.signum() };
                    side * edge
                };
            }
            if (now - want).abs() > 1e-12 {
                self.pending[axis] = 0.0;
                let d = Dir::of(axis, delta);
                if !self.blocked[d.index()] {
                    self.blocked[d.index()] = true;
                    wall = Some((d, body));
                }
            }
            if (now - self.place[axis]).abs() > 1e-12 {
                self.place[axis] = now;
                changed = true;
            }
        }
        if changed {
            self.moved = true;
        }
        (changed, wall)
    }

    /// Jumps to a place (inside the bounds, outside the body); the renderer
    /// glides there.
    fn jump(&mut self, place: [f64; 3]) {
        self.place = out_of_body(std::array::from_fn(|i| place[i].clamp(self.min[i], self.max[i])));
        self.pending = [0.0; 3];
        self.moved = true;
    }

    /// The renderer's target: (direction, horizontal distance, height,
    /// share of the middle).
    fn target(&mut self) -> (f64, f64, f64, f64) {
        let (angle, distance, share) = cartesian(self.place[0], self.place[1], self.angle);
        self.angle = angle;
        (angle, distance, self.place[2], share)
    }

    /// Adds the place at time `t` to the recording.
    fn record(&mut self, t: f64) {
        if t < self.record_from {
            return;
        }
        let [x, f, h] = self.place;
        let n = self.take.len();
        match self.take.last_mut() {
            // (the time didn't move on: the newest place counts, the first
            // point stays)
            Some(last) if t <= last.0 + 1e-6 => {
                if n > 1 {
                    (last.1, last.2, last.3) = (x, f, h);
                }
            }
            _ => self.take.push((t, x, f, h)),
        }
    }

    /// Playback goes on at time `t` (after a pause or a new start).
    fn resume(&mut self, t: f64) {
        let [x, f, h] = self.place;
        match self.take.last().copied() {
            None => {
                self.take.push((t, x, f, h));
                self.record_from = t;
            }
            Some(last) => {
                let same = (last.1 - x).abs() + (last.2 - f).abs() + (last.3 - h).abs() < 1e-6;
                if !same {
                    // moved while paused: stay until now, then glide there
                    if last.0 < t - 1e-6 {
                        self.take.push((t, last.1, last.2, last.3));
                    }
                    self.take.push((t + RESUME_GLIDE, x, f, h));
                    self.record_from = t + RESUME_GLIDE + 1e-6;
                } else {
                    self.record_from = t;
                }
            }
        }
    }
}

/// "1,25 Meter"
fn metres(lang: Lang, m: f64) -> String {
    if (m - 1.0).abs() < 1e-9 {
        t(lang, "control-metres-one").to_string()
    } else {
        tf(lang, "control-metres", &[("m", i18n::number(lang, m))])
    }
}

/// "1 Meter rechts, 2 Meter vorne, auf Ohrhöhe" (to 5 cm).
fn place_text(lang: Lang, place: [f64; 3]) -> String {
    let [x, f, h] = place.map(|v| (v * 20.0).round() / 20.0);
    if x.abs() < 1e-9 && f.abs() < 1e-9 {
        return editors::centre_text(lang, h);
    }
    let mut parts = Vec::new();
    if x.abs() >= 1e-9 {
        parts.push(tf(lang, if x > 0.0 { "control-right" } else { "control-left" }, &[("d", metres(lang, x.abs()))]));
    }
    if f.abs() >= 1e-9 {
        parts.push(tf(lang, if f > 0.0 { "control-front" } else { "control-back" }, &[("d", metres(lang, f.abs()))]));
    }
    parts.push(height_text(lang, h));
    parts.join(", ")
}

/// What is said when the source meets a bound.
fn limit_key(d: Dir, walls: bool) -> &'static str {
    match (d, walls) {
        (Dir::Up, true) => "control-limit-ceiling",
        (Dir::Down, true) => "control-limit-floor",
        (Dir::Up, false) => "control-limit-high",
        (Dir::Down, false) => "control-limit-low",
        (_, true) => "control-limit-wall",
        (_, false) => "control-limit-far",
    }
}

/// The recording as waypoints of an own path (straight lines, the recorded
/// times). Each time the source came closer than CENTRE_RADIUS to the axis
/// through the head, its closest point becomes the middle: a path only
/// turns into the middle when it has such a point (SourcePath::has_centre),
/// the live renderer does it anywhere near the axis.
fn waypoints(take: &[(f64, f64, f64, f64)]) -> Vec<Waypoint> {
    if take.is_empty() {
        return Vec::new();
    }
    let r = |p: &(f64, f64, f64, f64)| p.1.hypot(p.2);
    let mut centre_at = Vec::new();
    let mut i = 0;
    while i < take.len() {
        if r(&take[i]) < CENTRE_RADIUS {
            let mut best = i;
            while i < take.len() && r(&take[i]) < CENTRE_RADIUS {
                if r(&take[i]) < r(&take[best]) {
                    best = i;
                }
                i += 1;
            }
            centre_at.push(best);
        } else {
            i += 1;
        }
    }
    // simplified piece by piece, the middle points stay
    let mut cuts = vec![0];
    cuts.extend(centre_at.iter().copied().filter(|&c| c > 0 && c < take.len() - 1));
    cuts.push(take.len() - 1);
    cuts.dedup();
    let mut points: Vec<((f64, f64, f64, f64), bool)> = Vec::new();
    for w in cuts.windows(2) {
        let piece = simplify_recording(&take[w[0]..=w[1]], KEEP_TOLERANCE, KEEP_TOLERANCE);
        for (k, p) in piece.into_iter().enumerate() {
            if k == 0 && !points.is_empty() {
                continue; // (the end of the piece before)
            }
            points.push((p, false));
        }
    }
    if take.len() == 1 {
        points.push((take[0], false));
    }
    for &c in &centre_at {
        let t = take[c].0;
        if let Some(p) = points.iter_mut().find(|(q, _)| q.0 == t) {
            p.1 = true;
        }
    }
    let mut angle = 0.0;
    points
        .into_iter()
        .map(|((time, x, f, h), centre)| {
            if centre {
                Waypoint { angle_deg: angle, distance: 1.0, height: h, route: Route::Straight, time: Some(time), centre: true }
            } else {
                let (a, d, _) = cartesian(x, f, angle);
                angle = a.rem_euclid(360.0);
                Waypoint::at(angle, d, h, Route::Straight, Some(time))
            }
        })
        .collect()
}

/// The export running in the background.
struct Export {
    progress: Mutex<f64>,
    cancel: AtomicBool,
    result: Mutex<Option<Result<String, String>>>,
}

/// Widgets the timer and the buttons need.
#[derive(Clone, Copy)]
struct Widgets {
    dialog: Dialog,
    area: Panel,
    chk_room: CheckBox,
    chk_head: CheckBox,
    btn_export: Button,
}

pub(super) fn control_dialog(app: &App) {
    let (lang, audio, busy, source_path) = {
        let s = app.s.borrow();
        let (audio, path) = match s.active_source {
            0 => (s.audio.clone(), s.file_path.clone()),
            i => match s.extra_sources.get(i - 1) {
                Some(x) => (Some(x.audio.clone()), x.path.clone()),
                None => (None, None),
            },
        };
        (s.lang, audio, s.job.is_some(), path)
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
    // where the source starts (the window's direction, distance and height)
    // and how far it can go (the room's walls)
    let (start, angle, room_params, room, speed) = {
        let s = app.s.borrow();
        let st = &s.settings;
        let rad = st.angle.to_radians();
        let start = if st.centre && st.shape == Shape::Fixed.key() {
            [0.0, 0.0, st.height]
        } else {
            [st.distance * rad.sin(), st.distance * rad.cos(), st.height]
        };
        let p = movement_params(&s, &main_movement(&s), &hrtf);
        let room = p.reverb.as_ref().and_then(|r| r.room);
        let name = room_name(&s);
        let room_params = p.reverb.is_some().then_some((p, name));
        (start, st.angle, room_params, room, st.control_speed)
    };
    let (min, max, walls) = match room.map(|r| room::room_bounds(&r)) {
        // (engine: x right, y up, z back)
        Some(b) => (
            [b.min[0].max(-OPEN_LIMIT), (-b.max[2]).max(-OPEN_LIMIT), b.min[1].max(HEIGHT_MIN)],
            [b.max[0].min(OPEN_LIMIT), (-b.min[2]).min(OPEN_LIMIT), b.max[1].min(HEIGHT_MAX)],
            true,
        ),
        None => ([-OPEN_LIMIT, -OPEN_LIMIT, HEIGHT_MIN], [OPEN_LIMIT, OPEN_LIMIT, HEIGHT_MAX], false),
    };
    let st = Rc::new(RefCell::new(Area::new(start, angle, min, max, walls)));
    let (a0, d0, h0, c0) = st.borrow_mut().target();
    let control = LiveControl::new(a0, d0, h0);
    control.set_centre_share(c0);
    let mono = speaker::live_mono(app, &audio);
    // the head (camera or tracker): the renderer follows it while it is
    // active, so the camera can be switched on here (check box, Ctrl+T)
    let (pose, webcam_before) = {
        let s = app.s.borrow();
        if s.webcam.is_none() && s.tracker.is_none() {
            s.head_pose.active.store(false, Ordering::Relaxed);
        }
        (s.head_pose.clone(), s.webcam.as_ref().map(|w| w.source.clone()))
    };
    let renderer = LiveRenderer::new(mono, audio.sample_rate, &hrtf, (-89.0, 89.0), control.clone())
        .with_head(Some(pose.clone()))
        .with_limiter(1.0);
    let player = match crate::player::LivePlayer::new(renderer, control.clone()) {
        Ok(p) => p,
        Err(e) => {
            message(&app.w.frame, &tf(lang, "play-error", &[("error", e)]), t(lang, "error-title"), true);
            return;
        }
    };
    let duration = audio.duration();
    let sr = audio.sample_rate as f64;

    let dialog = Dialog::builder(&app.w.frame, t(lang, "control-title"))
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .with_size(720, 640)
        .build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let area_label = StaticText::builder(&dialog).with_label(t(lang, "control-area-label")).build();
    let area = Panel::builder(&dialog).build();
    area.set_can_focus(true);
    area.set_background_style(BackgroundStyle::Paint);
    area.set_min_size(Size::new(420, 230));
    area.set_accessibility_label(t(lang, "control-area"));
    // (NVDA says no role for a pane - for a client it said "window" each time)
    area.set_accessibility_role(AccRole::Pane);
    area.set_accessibility_description(t(lang, "control-area-description"));
    let speed_label = StaticText::builder(&dialog).with_label(t(lang, "control-speed")).build();
    let ch_speed = Choice::builder(&dialog).build();
    ch_speed.set_accessibility_label(&plain(t(lang, "control-speed")));
    let items: Vec<String> = SPEEDS.iter().map(|(_, k)| t(lang, k).to_string()).collect();
    let speeds: Vec<f64> = SPEEDS.iter().map(|(v, _)| *v).collect();
    set_items(&ch_speed, &items, nearest(&speeds, speed));
    let chk_room = CheckBox::builder(&dialog).with_label(t(lang, "control-room")).build();
    // head tracking with the camera, right here (user wish: no extra window)
    let sources: Rc<Vec<(String, crate::tracking::WebcamSource)>> =
        Rc::new(crate::tracking::webcam_sources().unwrap_or_else(|e| {
            debug_log(&format!("webcam: camera list: {e}"));
            Vec::new()
        }));
    let chk_head = CheckBox::builder(&dialog).with_label(t(lang, "control-head")).build();
    chk_head.set_value(webcam_before.is_some());
    let camera_label = StaticText::builder(&dialog).with_label(t(lang, "control-camera")).build();
    let ch_camera = Choice::builder(&dialog).build();
    ch_camera.set_accessibility_label(&plain(t(lang, "control-camera")));
    {
        let chosen = app.s.borrow().settings.webcam_camera.clone();
        let names: Vec<String> = if sources.is_empty() {
            vec![t(lang, "tracking-camera-none").to_string()]
        } else {
            sources.iter().map(|(n, _)| n.clone()).collect()
        };
        let selected = webcam_before
            .as_ref()
            .and_then(|src| sources.iter().position(|(_, s)| s == src))
            .or_else(|| sources.iter().position(|(n, _)| *n == chosen))
            .unwrap_or(0);
        set_items(&ch_camera, &names, selected);
    }
    let btn_straight = Button::builder(&dialog).with_label(t(lang, "control-head-straight")).build();
    let btn_export = Button::builder(&dialog).with_label(t(lang, "control-export")).build();
    let btn_save = Button::builder(&dialog).with_label(t(lang, "control-save")).build();
    let help_label = StaticText::builder(&dialog).with_label(t(lang, "control-help-label")).build();
    let help = TextCtrl::builder(&dialog)
        .with_value(
            &format!("{}\n{}\n{}", t(lang, "control-help"), t(lang, "control-help-more"), t(lang, "control-gamepad-help"))
                .replace('\n', "\r\n"),
        )
        .with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly)
        .build();
    help.set_accessibility_label(&plain(t(lang, "control-help-label")));
    let btn_close = Button::builder(&dialog).with_id(ID_CANCEL).with_label(t(lang, "dlg-close")).build();
    sizer.add(&area_label, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, 10);
    sizer.add(&area, 1, SizerFlag::All | SizerFlag::Expand, 8);
    let row = BoxSizer::builder(Orientation::Horizontal).build();
    row.add(&speed_label, 0, SizerFlag::AlignCenterVertical | SizerFlag::All, 4);
    row.add(&ch_speed, 1, SizerFlag::All | SizerFlag::Expand, 4);
    sizer.add_sizer(&row, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Expand, 6);
    sizer.add(&chk_room, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, 10);
    sizer.add(&chk_head, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, 10);
    let head_row = BoxSizer::builder(Orientation::Horizontal).build();
    head_row.add(&camera_label, 0, SizerFlag::AlignCenterVertical | SizerFlag::All, 4);
    head_row.add(&ch_camera, 1, SizerFlag::All | SizerFlag::Expand, 4);
    head_row.add(&btn_straight, 0, SizerFlag::All, 4);
    sizer.add_sizer(&head_row, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Expand, 6);
    sizer.add_sizer(&editors::button_row(&dialog, &[&btn_export, &btn_save]), 0, SizerFlag::All, 6);
    sizer.add(&help_label, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, 8);
    sizer.add(&help, 1, SizerFlag::All | SizerFlag::Expand, 6);
    sizer.add_sizer(&editors::button_row(&dialog, &[&btn_close]), 0, SizerFlag::All | SizerFlag::AlignRight, 4);
    dialog.set_sizer(sizer, true);
    dialog.set_escape_id(ID_CANCEL);
    let w = Widgets { dialog, area, chk_room, chk_head, btn_export };

    // What the area says goes into its accessible value: screen readers
    // speak a value change of the focused control (UIA notifications of a
    // wx window don't reach other processes - measured). NVDA skips a value
    // equal to the last one it spoke (a wall reached twice), so a trailing
    // space alternates.
    let flip = Rc::new(Cell::new(false));
    let set_value = {
        let flip = flip.clone();
        move |text: &str| {
            flip.set(!flip.get());
            area.set_accessibility_value(&if flip.get() { format!("{text} ") } else { text.to_string() });
        }
    };
    let say = {
        let set_value = set_value.clone();
        move |text: &str| {
            debug_log(&format!("control: {text}"));
            set_value(text);
            if area.has_focus() {
                Accessible::notify_event(EVENT_OBJECT_VALUECHANGE, &area, AccObjectType::Client, 0);
            }
        }
    };
    set_value(&place_text(lang, st.borrow().place));

    // the camera on / off (check box, Ctrl+T): what is to be said
    let head_shown: Rc<Cell<Option<crate::tracking::WebcamState>>> =
        Rc::new(Cell::new(app.s.borrow().webcam.as_ref().map(|w| w.state())));
    let head_label = move |state: Option<String>| match state {
        Some(s) => format!("{} – {s}", t(lang, "control-head")),
        None => t(lang, "control-head").to_string(),
    };
    if let Some(state) = head_shown.get() {
        let error = app.s.borrow().webcam.as_ref().map(|w| w.error()).unwrap_or_default();
        chk_head.set_label(&head_label(Some(tracking::webcam_text(lang, state, error))));
    }
    let started_here = Rc::new(Cell::new(false));
    let set_head: Rc<dyn Fn(bool) -> String> = {
        let (app, sources, head_shown, started_here) = (app.clone(), sources.clone(), head_shown.clone(), started_here.clone());
        Rc::new(move |on: bool| {
            use crate::tracking::WebcamState;
            if on {
                let chosen = ch_camera.get_selection().map_or(0, |i| i as usize);
                match sources.get(chosen).cloned() {
                    Some((_, source)) => {
                        tracking::start_webcam(&app, source);
                        started_here.set(true);
                        head_shown.set(Some(WebcamState::Starting));
                        chk_head.set_value(true);
                        let state = tracking::webcam_text(lang, WebcamState::Starting, String::new());
                        chk_head.set_label(&head_label(Some(state.clone())));
                        format!("{} – {state}", t(lang, "control-head-on"))
                    }
                    None => {
                        chk_head.set_value(false);
                        chk_head.set_label(&head_label(Some(t(lang, "tracking-camera-none").to_string())));
                        t(lang, "tracking-camera-none").to_string()
                    }
                }
            } else {
                tracking::stop_webcam(&app);
                head_shown.set(None);
                chk_head.set_value(false);
                chk_head.set_label(&head_label(None));
                t(lang, "control-head-off").to_string()
            }
        })
    };
    {
        let set_head = set_head.clone();
        chk_head.on_toggled(move |_| {
            // (the check box has the focus: its new name says the state)
            let text = set_head(chk_head.is_checked());
            debug_log(&format!("control: {text}"));
        });
    }
    {
        let (app, sources, set_head) = (app.clone(), sources.clone(), set_head.clone());
        ch_camera.on_selection_changed(move |_| {
            let Some((name, source)) = ch_camera.get_selection().and_then(|i| sources.get(i as usize)).cloned() else { return };
            app.s.borrow_mut().settings.webcam_camera = name;
            save_settings(&app);
            // a running camera changes over
            let running = app.s.borrow().webcam.as_ref().map(|w| w.source.clone());
            if running.is_some_and(|r| r != source) {
                set_head(true);
            }
        });
    }
    {
        let (pose, say) = (pose.clone(), say.clone());
        btn_straight.on_click(move |_| {
            pose.recentre();
            // back in the area, which says it with its value
            say(t(lang, "control-head-straight-done"));
            area.set_focus();
        });
    }
    {
        let (set_head, say) = (set_head.clone(), say.clone());
        dialog.on_char_hook(move |e| {
            let WindowEventData::Keyboard(k) = &e else {
                e.skip(true);
                return;
            };
            let code = k.get_key_code().unwrap_or(0);
            if k.control_down() && !k.alt_down() && (code == b'T' as i32 || code == b't' as i32 || code == 20) {
                let text = set_head(!chk_head.is_checked());
                // in the area its value says it; elsewhere the check box
                // gets the focus (NVDA reads its new name and state)
                if area.has_focus() {
                    say(&text);
                } else if !chk_head.has_focus() {
                    chk_head.set_focus();
                }
                e.skip(false);
                return;
            }
            e.skip(true);
        });
    }

    // the picture: seen from above, front at the top
    {
        let st = st.clone();
        area.on_paint(move |_| {
            let dc = AutoBufferedPaintDC::new(&area);
            dc.set_background(Colour::rgb(248, 248, 248));
            dc.clear();
            let (width, height) = dc.get_size();
            let Ok(a) = st.try_borrow() else { return };
            let reach = a.place[0].abs().max(a.place[1].abs()).max(2.0) + 0.5;
            let scale = (width.min(height) as f64 / 2.0 - 12.0).max(10.0) / reach;
            let (cx, cy) = (width / 2, height / 2);
            let focused = area.has_focus();
            dc.set_pen(if focused { Colour::rgb(0, 90, 200) } else { Colour::rgb(160, 160, 160) }, if focused { 3 } else { 1 }, PenStyle::Solid);
            dc.set_brush(Colour::rgb(248, 248, 248), BrushStyle::Transparent);
            dc.draw_rectangle(1, 1, width - 2, height - 2);
            // the head (nose to the front)
            dc.set_pen(Colour::rgb(60, 60, 60), 2, PenStyle::Solid);
            dc.set_brush(Colour::rgb(230, 230, 230), BrushStyle::Solid);
            let head = (0.09 * scale).max(6.0) as i32;
            dc.draw_circle(cx, cy, head);
            dc.draw_line(cx, cy - head, cx, cy - head - head / 2);
            // the source (bigger when higher)
            let sx = cx + (a.place[0] * scale) as i32;
            let sy = cy - (a.place[1] * scale) as i32;
            let size = (7.0 + a.place[2] * 1.5).clamp(4.0, 14.0) as i32;
            dc.set_pen(Colour::rgb(150, 30, 30), 1, PenStyle::Solid);
            dc.set_brush(Colour::rgb(210, 50, 50), BrushStyle::Solid);
            dc.draw_circle(sx, sy, size);
        });
    }
    {
        // (coming back with Tab: the place, not the last announcement)
        let (st, set_value) = (st.clone(), set_value.clone());
        area.on_set_focus(move |e| {
            if let Ok(a) = st.try_borrow() {
                set_value(&place_text(lang, a.place));
            }
            area.refresh(false, None);
            e.skip(true);
        });
    }
    area.on_kill_focus(move |e| {
        // (keys released elsewhere would never reach the area)
        QUEUE.with(|q| {
            if let Ok(mut q) = q.try_borrow_mut() {
                q.push(Action::ReleaseAll);
            }
        });
        area.refresh(false, None);
        e.skip(true);
    });
    {
        let app = app.clone();
        ch_speed.on_selection_changed(move |_| {
            if let Some(i) = ch_speed.get_selection() {
                app.s.borrow_mut().settings.control_speed = SPEEDS[(i as usize).min(SPEEDS.len() - 1)].0;
            }
        });
    }

    // the room: computed in the background right away (the window's room is
    // what this mode is for); the check box says when it is ready
    let room_done = Arc::new(AtomicBool::new(false));
    let room_said = Rc::new(Cell::new(false));
    // (an & in the room's name is no mnemonic)
    let room_ready_label = room_params.as_ref().map(|(_, name)| tf(lang, "control-room-ready", &[("name", name.replace('&', "&&"))]));
    let room_ready_say = room_params.as_ref().map(|(_, name)| tf(lang, "control-room-ready-say", &[("name", name.clone())]));
    match room_params {
        None => {
            chk_room.set_label(t(lang, "control-room-none"));
            chk_room.enable(false);
        }
        Some((params, _)) => {
            chk_room.set_value(true);
            chk_room.set_label(t(lang, "control-room-computing"));
            control.room_on.store(true, Ordering::Relaxed);
            let (room_control, done) = (control.clone(), room_done.clone());
            let (distance, height) = (d0.max(DISTANCE_MIN), h0);
            std::thread::spawn(move || {
                crate::lower_thread_priority();
                let room = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| LiveRoom::new(&params, distance, height)))
                    .ok()
                    .flatten();
                *room_control.room.lock().unwrap() = room;
                done.store(true, Ordering::Relaxed);
            });
            let control = control.clone();
            chk_room.on_toggled(move |_| control.room_on.store(chk_room.is_checked(), Ordering::Relaxed));
        }
    }

    // export: the file mixed with the recorded movement
    let export: Rc<RefCell<Option<Arc<Export>>>> = Rc::new(RefCell::new(None));
    let export_said = Rc::new(Cell::new(-1i32));
    {
        let (st, export, export_said, control, app) = (st.clone(), export.clone(), export_said.clone(), control.clone(), app.clone());
        let hrtf = hrtf.clone();
        btn_export.on_click(move |_| {
            if let Some(job) = export.borrow().as_ref() {
                job.cancel.store(true, Ordering::Relaxed);
                return;
            }
            control.playing.store(false, Ordering::Relaxed);
            let take = st.borrow().take.clone();
            let points = waypoints(&take);
            let total = points.last().and_then(|p| p.time).unwrap_or(0.0);
            if points.len() < 2 || total < CUSTOM_MIN_DURATION {
                message(&w.dialog, t(lang, "control-nothing"), t(lang, "app-title"), false);
                return;
            }
            let path = Arc::new(CustomPath::new(points, Some(total), AfterEnd::Stay));
            let (scene, format, dir) = {
                let s = app.s.borrow();
                let Some(main_audio) = s.audio.clone() else { return };
                let mut scene = scene_of(&s, main_audio, &hrtf);
                let i = s.active_source.min(scene.len() - 1);
                let p = &mut scene[i].params;
                p.shape = Shape::Custom;
                p.custom_path = Some(path);
                p.centre = false;
                let dir = source_path
                    .as_ref()
                    .and_then(|p| p.parent())
                    .map(|p| p.to_string_lossy().to_string())
                    .or_else(|| s.settings.last_dir.clone())
                    .unwrap_or_default();
                (Arc::new(scene), s.settings.format.clone(), dir)
            };
            let ext = extension_for(&format).to_string();
            let suffix = format!("{}{}", t(lang, "control-export-suffix"), format_suffix(&format));
            let name = default_save_name(source_path.as_deref(), &suffix, &ext);
            let wildcard = match format.as_str() {
                "mp3" => "MP3 (*.mp3)|*.mp3",
                "ogg" => "OGG Vorbis (*.ogg)|*.ogg",
                _ => "WAV (*.wav)|*.wav",
            };
            let file_dialog = FileDialog::builder(&w.dialog)
                .with_message(t(lang, "control-export-title"))
                .with_wildcard(wildcard)
                .with_default_dir(&dir)
                .with_default_file(&name)
                .with_style(FileDialogStyle::Save | FileDialogStyle::OverwritePrompt)
                .build();
            if file_dialog.show_modal() != ID_OK {
                return;
            }
            let Some(mut path) = file_dialog.get_path().map(PathBuf::from) else { return };
            if path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()) != Some(ext.clone()) {
                let mut os = path.into_os_string();
                os.push(format!(".{ext}"));
                path = PathBuf::from(os);
            }
            let job = Arc::new(Export { progress: Mutex::new(0.0), cancel: AtomicBool::new(false), result: Mutex::new(None) });
            *export.borrow_mut() = Some(job.clone());
            export_said.set(0);
            w.btn_export.set_label(&tf(lang, "control-exporting", &[("p", "0".into())]));
            let output = output_for(&format);
            std::thread::spawn(move || {
                crate::lower_thread_priority();
                let progress_job = job.clone();
                let progress = move |_: Stage, f: f64| {
                    if progress_job.cancel.load(Ordering::Relaxed) {
                        std::panic::resume_unwind(Box::new(Cancelled));
                    }
                    *progress_job.progress.lock().unwrap() = 0.9 * f;
                };
                let encode_job = job.clone();
                let encoding = move |f: f64| *encode_job.progress.lock().unwrap() = 0.9 + 0.1 * f;
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<String, String> {
                    let mix = mix::render_scene(&scene, output, &progress);
                    let bytes = encode_for(&format, &mix, Some(&encoding))?;
                    if job.cancel.load(Ordering::Relaxed) {
                        return Err(String::new());
                    }
                    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
                    Ok(path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())
                }));
                let result = match outcome {
                    Ok(r) => r,
                    Err(payload) if payload.is::<Cancelled>() => Err(String::new()),
                    Err(_) => Err("mix crashed".into()),
                };
                *job.result.lock().unwrap() = Some(result);
            });
        });
    }
    {
        let (st, app) = (st.clone(), app.clone());
        let control = control.clone();
        btn_save.on_click(move |_| {
            control.playing.store(false, Ordering::Relaxed);
            let take = st.borrow().take.clone();
            let points = waypoints(&take);
            if points.len() < 2 || points.last().and_then(|p| p.time).unwrap_or(0.0) <= 0.0 {
                message(&w.dialog, t(lang, "control-nothing"), t(lang, "app-title"), false);
                return;
            }
            let mut path_points: Vec<settings::PathPoint> = points
                .iter()
                .map(|p| settings::PathPoint {
                    angle: p.angle_deg.rem_euclid(360.0),
                    distance: if p.centre { 1.0 } else { p.distance.max(0.1) },
                    height: p.height,
                    route: Route::Straight.key().into(),
                    time: p.time.map(|t| (t * 1000.0).round() / 1000.0),
                    centre: p.centre,
                })
                .collect();
            path_points.truncate(settings::MAX_RECORDED_POINTS);
            live::store_path(&app, &w.dialog, t(lang, "control-name-title"), path_points);
        });
    }
    {
        let control = control.clone();
        let export = export.clone();
        btn_close.on_click(move |_| {
            control.playing.store(false, Ordering::Relaxed);
            if let Some(job) = export.borrow().as_ref() {
                job.cancel.store(true, Ordering::Relaxed);
            }
            w.dialog.end_modal(ID_CANCEL);
        });
    }

    let timer = Timer::new(&dialog);
    {
        let (st, control, export) = (st.clone(), control.clone(), export.clone());
        let (app, head_shown, set_head) = (app.clone(), head_shown.clone(), set_head.clone());
        let head_pending: Cell<(Option<crate::tracking::WebcamState>, u32)> = Cell::new((None, 0));
        let mut last_tick = Instant::now();
        let mut pad = Pad { reader: PadReader::new(), last: PadState::default(), connected: false };
        timer.on_tick(move |_| {
            let now = Instant::now();
            let dt = now.duration_since(last_tick).as_secs_f64().min(0.1);
            last_tick = now;
            let mut said: Option<String> = None;
            let mut repaint = false;
            // the gamepad (only while this dialog is the active window:
            // XInput also reads it when another program is in front)
            let reading = pad.reader.read();
            if reading.is_some() != pad.connected {
                pad.connected = reading.is_some();
                said = Some(t(lang, if pad.connected { "control-gamepad-on" } else { "control-gamepad-off" }).to_string());
            }
            let active = pad.reader.test.is_some() || unsafe { GetForegroundWindow() } == w.dialog.get_handle();
            let reading = if active { reading.unwrap_or_default() } else { PadState::default() };
            let pad_actions = pad_actions(pad.last.buttons, reading.buttons);
            pad.last = reading;
            let sticks = reading.sticks();
            // using it brings the focus to the area (where it is announced)
            let pad_used = sticks != [0.0; 3] || pad_actions.iter().any(|a| !matches!(a, Action::Move(_, false)));
            if pad_used && !w.area.has_focus() {
                w.area.set_focus();
            }
            st.borrow_mut().set_analog(sticks);
            let fine = key_down(VK_SHIFT) || key_down(VK_CONTROL) || reading.fine();
            let time = || control.position.load(Ordering::Relaxed) as f64 / sr;
            let time_text = |pos: f64| tf(lang, "position", &[("pos", i18n::duration(pos)), ("total", i18n::duration(duration))]);
            let mut leave: Option<Action> = None;
            for action in pad_actions.into_iter().chain(take_queue()) {
                let mut a = st.borrow_mut();
                match action {
                    Action::Navigate(_) | Action::Close => leave = Some(action),
                    Action::Move(d, true) => a.press(d, fine),
                    Action::Move(d, false) => a.release(d),
                    Action::ReleaseAll => a.held = [false; 6],
                    Action::PlayPause => {
                        let playing = control.playing.load(Ordering::Relaxed);
                        if playing {
                            control.playing.store(false, Ordering::Relaxed);
                            said = Some(tf(lang, "control-paused", &[("pos", i18n::duration(time()))]));
                        } else {
                            if control.finished.load(Ordering::Relaxed) {
                                // (after the end: from the start, a new recording)
                                control.position.store(0, Ordering::Relaxed);
                                control.finished.store(false, Ordering::Relaxed);
                            }
                            let pos = time();
                            if pos <= 1e-9 {
                                a.take.clear();
                                a.record_from = 0.0;
                                a.ended = false;
                            }
                            a.resume(pos);
                            control.playing.store(true, Ordering::Relaxed);
                            said = Some(t(lang, "control-playing").to_string());
                        }
                    }
                    Action::Restart => {
                        control.position.store(0, Ordering::Relaxed);
                        control.finished.store(false, Ordering::Relaxed);
                        a.take.clear();
                        a.record_from = 0.0;
                        a.ended = false;
                        if control.playing.load(Ordering::Relaxed) {
                            a.resume(0.0);
                        }
                        said = Some(t(lang, "control-restart").to_string());
                    }
                    Action::Home => {
                        let start = a.start;
                        a.jump(start);
                        repaint = true;
                    }
                    Action::Centre => {
                        // (the middle keeps its height, but not below the ears)
                        let h = a.place[2].max(0.0);
                        a.jump([0.0, 0.0, h]);
                        repaint = true;
                    }
                    Action::Announce => {
                        said = Some(format!("{}. {}", place_text(lang, a.place), time_text(time())));
                    }
                    Action::HeadTracking => said = Some(set_head(!w.chk_head.is_checked())),
                    Action::Swallow | Action::Pass => {}
                }
            }
            match leave {
                Some(Action::Navigate(forward)) => {
                    w.area.navigate(forward);
                }
                Some(_) => {
                    control.playing.store(false, Ordering::Relaxed);
                    if let Some(job) = export.borrow().as_ref() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                    w.dialog.end_modal(ID_CANCEL);
                    return;
                }
                None => {}
            }
            // the movement
            {
                let mut a = st.borrow_mut();
                let base = ch_speed.get_selection().map_or(1.0, |i| SPEEDS[(i as usize).min(SPEEDS.len() - 1)].0);
                let speed = if fine { base * FINE_FACTOR } else { base };
                let (changed, wall) = a.advance(dt, speed);
                if let Some((d, body)) = wall {
                    said = Some(t(lang, if body { "control-limit-body" } else { limit_key(d, a.walls) }).to_string());
                }
                if changed || repaint {
                    let (angle, distance, height, share) = a.target();
                    control.set_target(angle, distance, height);
                    control.set_centre_share(share);
                    repaint = true;
                }
                if control.playing.load(Ordering::Relaxed) {
                    a.record(time());
                }
                if !a.moving() && a.moved && said.is_none() {
                    a.moved = false;
                    said = Some(place_text(lang, a.place));
                }
            }
            // the end of the file ends the recording
            if control.finished.load(Ordering::Relaxed) && !control.playing.load(Ordering::Relaxed) {
                let mut a = st.borrow_mut();
                if !a.ended {
                    a.ended = true;
                    let end = duration;
                    let [x, f, h] = a.place;
                    if a.take.last().is_some_and(|l| l.0 < end) {
                        a.take.push((end, x, f, h));
                    }
                    said = Some(tf(lang, "control-end", &[("s", i18n::number(lang, (end * 10.0).round() / 10.0))]));
                }
            }
            if repaint {
                w.area.refresh(false, None);
            }
            // the room
            if room_done.load(Ordering::Relaxed) && !room_said.get() {
                room_said.set(true);
                if let Some(label) = &room_ready_label {
                    w.chk_room.set_label(label);
                }
                if said.is_none() {
                    said = room_ready_say.clone();
                }
            }
            // the camera: a new state once it has lasted a moment
            {
                let now = app.s.borrow().webcam.as_ref().map(|w| (w.state(), w.error()));
                let state = now.as_ref().map(|(s, _)| *s);
                if state == head_shown.get() {
                    head_pending.set((state, 0));
                } else if state.is_some() {
                    let (pending, ticks) = head_pending.get();
                    let ticks = if pending == state { ticks + 1 } else { 1 };
                    head_pending.set((state, ticks));
                    if ticks * TICK_MS as u32 >= tracking::webcam_settle_ticks(head_shown.get(), state) * 100 {
                        head_shown.set(state);
                        if let Some((s, e)) = now {
                            let text = tracking::webcam_text(lang, s, e);
                            w.chk_head.set_label(&format!("{} – {text}", t(lang, "control-head")));
                            if said.is_none() {
                                said = Some(text);
                            }
                        }
                    }
                }
            }
            if let Some(text) = said {
                say(&text);
            }
            // the export
            let job = export.borrow().clone();
            if let Some(job) = job {
                let result = job.result.lock().unwrap().take();
                match result {
                    None => {
                        let p = (*job.progress.lock().unwrap() * 100.0) as i32 / 20 * 20;
                        if p != export_said.get() {
                            export_said.set(p);
                            w.btn_export.set_label(&tf(lang, "control-exporting", &[("p", p.to_string())]));
                        }
                    }
                    Some(result) => {
                        *export.borrow_mut() = None;
                        w.btn_export.set_label(t(lang, "control-export"));
                        match result {
                            Ok(name) => message(&w.dialog, &tf(lang, "save-done", &[("name", name)]), t(lang, "app-title"), false),
                            Err(e) if e.is_empty() => say(t(lang, "control-export-cancelled")),
                            Err(e) => message(&w.dialog, &tf(lang, "save-error", &[("error", e)]), t(lang, "error-title"), true),
                        }
                    }
                }
            }
        });
    }
    timer.start(TICK_MS, false);
    install_hook(area.get_handle());
    area.set_focus();
    dialog.show_modal();
    remove_hook();
    timer.stop();
    control.playing.store(false, Ordering::Relaxed);
    if let Some(job) = export.borrow().as_ref() {
        job.cancel.store(true, Ordering::Relaxed);
    }
    drop(player);
    dialog.destroy();
    // a camera switched on here goes off with the window (it is not to run
    // unnoticed); one that ran before keeps running
    if started_here.get() && app.s.borrow().webcam.is_some() {
        tracking::stop_webcam(app);
    }
    save_settings(app);
}

// ---------------------------------------------------------------- gamepad

/// One reading of a gamepad: buttons (XInput bits), sticks -1 ... 1 (y up),
/// triggers 0 ... 1.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct PadState {
    buttons: u16,
    lx: f64,
    ly: f64,
    ry: f64,
    lt: f64,
    rt: f64,
}

/// The d-pad and the shoulder buttons: like the direction keys (a short
/// press = one step, held = keeps moving).
const PAD_DIRS: [(u16, Dir); 6] = [
    (XINPUT_GAMEPAD_DPAD_LEFT, Dir::Left),
    (XINPUT_GAMEPAD_DPAD_RIGHT, Dir::Right),
    (XINPUT_GAMEPAD_DPAD_UP, Dir::Front),
    (XINPUT_GAMEPAD_DPAD_DOWN, Dir::Back),
    (XINPUT_GAMEPAD_RIGHT_SHOULDER, Dir::Up),
    (XINPUT_GAMEPAD_LEFT_SHOULDER, Dir::Down),
];
/// A plays and pauses (as in the live recording), B goes to the start place,
/// X into the middle, Y says place and time, Back to the start of the file.
const PAD_BUTTONS: [(u16, Action); 5] = [
    (XINPUT_GAMEPAD_A, Action::PlayPause),
    (XINPUT_GAMEPAD_B, Action::Home),
    (XINPUT_GAMEPAD_X, Action::Centre),
    (XINPUT_GAMEPAD_Y, Action::Announce),
    (XINPUT_GAMEPAD_BACK, Action::Restart),
];

impl PadState {
    /// "buttons lx ly ry lt rt" (the test file of MIXER3D_GAMEPAD_TEST).
    fn parse(text: &str) -> Option<PadState> {
        let mut it = text.split_whitespace();
        let buttons = it.next()?.parse().ok()?;
        let mut f = || -> Option<f64> { it.next()?.parse::<f64>().ok().filter(|v| v.is_finite()) };
        Some(PadState { buttons, lx: f()?.clamp(-1.0, 1.0), ly: f()?.clamp(-1.0, 1.0), ry: f()?.clamp(-1.0, 1.0), lt: f()?.clamp(0.0, 1.0), rt: f()?.clamp(0.0, 1.0) })
    }

    /// The sticks as movement (right, front, up; -1 ... 1): the left stick
    /// in the plane, the right stick up and down.
    fn sticks(&self) -> [f64; 3] {
        let (x, front) = dead_zone(self.lx, self.ly);
        let (_, up) = dead_zone(0.0, self.ry);
        [x, front, up]
    }

    fn fine(&self) -> bool {
        self.lt > TRIGGER_FINE || self.rt > TRIGGER_FINE
    }
}

/// A stick's way beyond STICK_DEAD, scaled to 0 ... 1 (direction kept).
fn dead_zone(x: f64, y: f64) -> (f64, f64) {
    let m = x.hypot(y);
    if m <= STICK_DEAD {
        return (0.0, 0.0);
    }
    let k = ((m - STICK_DEAD) / (1.0 - STICK_DEAD)).min(1.0) / m;
    (x * k, y * k)
}

/// What the buttons do between two readings (pressed and released ones).
fn pad_actions(before: u16, now: u16) -> Vec<Action> {
    let pressed = now & !before;
    let released = before & !now;
    let mut out = Vec::new();
    for (mask, d) in PAD_DIRS {
        if released & mask != 0 {
            out.push(Action::Move(d, false));
        }
        if pressed & mask != 0 {
            out.push(Action::Move(d, true));
        }
    }
    for (mask, action) in PAD_BUTTONS {
        if pressed & mask != 0 {
            out.push(action);
        }
    }
    out
}

/// Reads the first connected XInput gamepad. MIXER3D_GAMEPAD_TEST=<file>:
/// the reading comes from that file instead ("buttons lx ly ry lt rt",
/// missing = no gamepad) - GUI tests.
struct PadReader {
    slot: Option<u32>,
    next_scan: Instant,
    test: Option<std::path::PathBuf>,
}

impl PadReader {
    fn new() -> PadReader {
        PadReader { slot: None, next_scan: Instant::now(), test: std::env::var_os("MIXER3D_GAMEPAD_TEST").map(Into::into) }
    }

    fn read(&mut self) -> Option<PadState> {
        if let Some(path) = &self.test {
            return PadState::parse(&std::fs::read_to_string(path).ok()?);
        }
        let get = |i: u32| {
            let mut state: XINPUT_STATE = unsafe { std::mem::zeroed() };
            (unsafe { XInputGetState(i, &mut state) } == 0).then(|| {
                let g = state.Gamepad;
                let stick = |v: i16| (v as f64 / 32767.0).clamp(-1.0, 1.0);
                PadState {
                    buttons: g.wButtons,
                    lx: stick(g.sThumbLX),
                    ly: stick(g.sThumbLY),
                    ry: stick(g.sThumbRY),
                    lt: g.bLeftTrigger as f64 / 255.0,
                    rt: g.bRightTrigger as f64 / 255.0,
                }
            })
        };
        if let Some(i) = self.slot {
            if let Some(s) = get(i) {
                return Some(s);
            }
            self.slot = None;
        }
        let now = Instant::now();
        if now < self.next_scan {
            return None;
        }
        self.next_scan = now + PAD_RESCAN;
        let (i, s) = (0..4).find_map(|i| get(i).map(|s| (i, s)))?;
        self.slot = Some(i);
        Some(s)
    }
}

/// The gamepad in the dialog: its last reading and whether it is there.
struct Pad {
    reader: PadReader,
    last: PadState,
    connected: bool,
}

/// What the gamepad does in the main window (1.10.0, user wish): only the
/// playback, Start opens the control area.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum MainPad {
    PlayPause,
    /// Stop: back to the start.
    Stop,
    /// Seconds back (-) or forward.
    Seek(f64),
    /// Say the position.
    Announce,
    /// Open the control area.
    Control,
}

/// A plays and pauses, B stops, d-pad left / right and the shoulder buttons
/// go 10 s back / forward (like the window's buttons), Y says the position,
/// Start opens the control area.
const MAIN_PAD_BUTTONS: [(u16, MainPad); 8] = [
    (XINPUT_GAMEPAD_A, MainPad::PlayPause),
    (XINPUT_GAMEPAD_B, MainPad::Stop),
    (XINPUT_GAMEPAD_DPAD_LEFT, MainPad::Seek(-10.0)),
    (XINPUT_GAMEPAD_LEFT_SHOULDER, MainPad::Seek(-10.0)),
    (XINPUT_GAMEPAD_DPAD_RIGHT, MainPad::Seek(10.0)),
    (XINPUT_GAMEPAD_RIGHT_SHOULDER, MainPad::Seek(10.0)),
    (XINPUT_GAMEPAD_Y, MainPad::Announce),
    (XINPUT_GAMEPAD_START, MainPad::Control),
];

/// The main window's actions of the buttons pressed between two readings.
fn main_pad_actions(before: u16, now: u16) -> Vec<MainPad> {
    let pressed = now & !before;
    MAIN_PAD_BUTTONS.iter().filter(|(mask, _)| pressed & mask != 0).map(|(_, a)| *a).collect()
}

thread_local! {
    /// The main window's gamepad and its last buttons.
    static MAIN_PAD: RefCell<Option<(PadReader, u16)>> = const { RefCell::new(None) };
}

/// The gamepad's new presses for the main window (`window` = its handle).
/// Read on every tick, also while a dialog is open (a button still held
/// when it closes does not count again), acted on only while the window is
/// in front (XInput also reads the gamepad for other programs). With
/// MIXER3D_GAMEPAD_TEST: while no modal dialog disables the window.
pub(super) fn main_pad(window: HWND) -> Vec<MainPad> {
    MAIN_PAD.with(|p| {
        let Ok(mut p) = p.try_borrow_mut() else { return Vec::new() };
        let (reader, last) = p.get_or_insert_with(|| (PadReader::new(), 0));
        let buttons = reader.read().map_or(0, |r| r.buttons);
        let before = std::mem::replace(last, buttons);
        let active = if reader.test.is_some() {
            unsafe { IsWindowEnabled(window) != 0 }
        } else {
            let front = unsafe { GetForegroundWindow() };
            front == window
        };
        if active {
            main_pad_actions(before, buttons)
        } else {
            Vec::new()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gamepad_in_the_main_window() {
        assert_eq!(main_pad_actions(0, XINPUT_GAMEPAD_A), vec![MainPad::PlayPause]);
        // held: once
        assert_eq!(main_pad_actions(XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_A), vec![]);
        assert_eq!(main_pad_actions(XINPUT_GAMEPAD_A, 0), vec![]);
        assert_eq!(main_pad_actions(0, XINPUT_GAMEPAD_DPAD_LEFT), vec![MainPad::Seek(-10.0)]);
        assert_eq!(main_pad_actions(0, XINPUT_GAMEPAD_RIGHT_SHOULDER), vec![MainPad::Seek(10.0)]);
        assert_eq!(main_pad_actions(0, XINPUT_GAMEPAD_START), vec![MainPad::Control]);
        assert_eq!(main_pad_actions(0, XINPUT_GAMEPAD_B | XINPUT_GAMEPAD_Y), vec![MainPad::Stop, MainPad::Announce]);
        // the rest does nothing in the main window
        assert_eq!(main_pad_actions(0, XINPUT_GAMEPAD_X | XINPUT_GAMEPAD_BACK | XINPUT_GAMEPAD_DPAD_UP), vec![]);
    }

    #[test]
    fn keys_of_the_control_area() {
        // arrows and pages move; holding repeats nothing; releasing always counts
        assert_eq!(classify(VK_LEFT, false, false, false, false), Action::Move(Dir::Left, true));
        assert_eq!(classify(VK_UP, false, false, false, false), Action::Move(Dir::Front, true));
        assert_eq!(classify(VK_NEXT, false, false, false, false), Action::Move(Dir::Down, true));
        assert_eq!(classify(VK_RIGHT, false, true, false, false), Action::Swallow);
        assert_eq!(classify(VK_RIGHT, true, false, true, true), Action::Move(Dir::Right, false));
        assert_eq!(classify(VK_PRIOR, false, false, true, false), Action::Move(Dir::Up, true), "Ctrl: fine");
        assert_eq!(classify(VK_SPACE, false, false, false, false), Action::PlayPause);
        assert_eq!(classify(VK_SPACE, true, false, false, false), Action::Swallow);
        assert_eq!(classify(VK_SPACE, false, true, false, false), Action::Swallow, "held Space: once");
        assert_eq!(classify(VK_BACK, false, false, false, false), Action::Restart);
        assert_eq!(classify(VK_HOME, false, false, false, false), Action::Home);
        assert_eq!(classify(VK_RETURN, false, false, false, false), Action::Announce);
        assert_eq!(classify(b'M' as u16, false, false, false, false), Action::Centre);
        // letters, digits: taken (no beep)
        assert_eq!(classify(b'Q' as u16, false, false, false, false), Action::Swallow);
        assert_eq!(classify(b'5' as u16, false, false, false, false), Action::Swallow);
        // left to the dialog: Tab, Escape, Alt (mnemonics), F keys, Ctrl combinations
        for vk in [VK_TAB, VK_ESCAPE, VK_F1, VK_F10, VK_SHIFT, VK_INSERT, VK_CAPITAL, VK_MENU] {
            assert_eq!(classify(vk, false, false, false, false), Action::Pass, "{vk}");
            assert_eq!(classify(vk, true, false, false, false), Action::Pass, "{vk} up");
        }
        assert_eq!(classify(b'X' as u16, false, false, false, true), Action::Pass, "Alt+X");
        assert_eq!(classify(VK_SPACE, false, false, true, false), Action::Pass, "Ctrl+Space");
        assert_eq!(classify(b'T' as u16, false, false, true, false), Action::HeadTracking, "Ctrl+T");
        assert_eq!(classify(b'T' as u16, false, true, true, false), Action::Swallow, "held Ctrl+T: once");
        assert_eq!(classify(b'T' as u16, true, false, true, false), Action::Swallow, "Ctrl+T up");
        assert_eq!(classify(b'T' as u16, false, false, false, false), Action::Swallow, "T alone");
    }
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_F10;

    fn area() -> Area {
        Area::new([0.0, 2.0, 0.0], 0.0, [-3.0, -3.0, -1.0], [3.0, 3.0, 2.0], true)
    }

    fn run(a: &mut Area, seconds: f64, speed: f64) -> Vec<Dir> {
        let mut walls = Vec::new();
        for _ in 0..(seconds / 0.02).round() as usize {
            if let (_, Some((d, _))) = a.advance(0.02, speed) {
                walls.push(d);
            }
        }
        walls
    }

    #[test]
    fn gamepad_buttons() {
        use Action::*;
        let (up, a, rb) = (XINPUT_GAMEPAD_DPAD_UP, XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_RIGHT_SHOULDER);
        assert_eq!(pad_actions(0, up), [Move(Dir::Front, true)]);
        assert_eq!(pad_actions(up, up), []);
        assert_eq!(pad_actions(up, 0), [Move(Dir::Front, false)]);
        assert_eq!(pad_actions(0, rb | XINPUT_GAMEPAD_LEFT_SHOULDER), [Move(Dir::Up, true), Move(Dir::Down, true)]);
        // held A plays once
        assert_eq!(pad_actions(0, a), [PlayPause]);
        assert_eq!(pad_actions(a, a), []);
        assert_eq!(pad_actions(0, XINPUT_GAMEPAD_B), [Home]);
        assert_eq!(pad_actions(0, XINPUT_GAMEPAD_X), [Centre]);
        assert_eq!(pad_actions(0, XINPUT_GAMEPAD_Y), [Announce]);
        assert_eq!(pad_actions(0, XINPUT_GAMEPAD_BACK), [Restart]);
        // Start, the stick buttons: nothing
        assert_eq!(pad_actions(0, 0x0010 | 0x0040 | 0x0080), []);
    }

    #[test]
    fn gamepad_sticks_and_test_file() {
        let s = |lx: f64, ly: f64, ry: f64| PadState { lx, ly, ry, ..Default::default() }.sticks();
        assert_eq!(s(0.2, 0.1, -0.2), [0.0, 0.0, 0.0], "dead zone");
        assert_eq!(s(1.0, 0.0, 0.0), [1.0, 0.0, 0.0]);
        let half = s(0.625, 0.0, -0.625);
        assert!((half[0] - 0.5).abs() < 1e-12 && (half[2] + 0.5).abs() < 1e-12, "{half:?}");
        // diagonal: direction kept, at most full speed
        let d = s(0.8, 0.8, 0.0);
        assert!((d[0] - d[1]).abs() < 1e-12 && (d[0].hypot(d[1]) - 1.0).abs() < 1e-12, "{d:?}");
        let p = PadState::parse("4096 0.5 -1 0 0.8 0").unwrap();
        assert_eq!((p.buttons, p.lx, p.ly, p.fine()), (4096, 0.5, -1.0, true));
        assert_eq!(PadState::parse("1 2 3"), None);
        assert_eq!(PadState::parse("x 0 0 0 0 0"), None);
        assert_eq!(PadState::parse("0 9 0 0 0 0").unwrap().lx, 1.0);
    }

    /// The stick moves at its share of the speed, the place is announced
    /// when it is let go, a wall once per push.
    #[test]
    fn stick_movement() {
        let mut a = area();
        a.set_analog([0.5, 0.0, 0.0]);
        assert!(a.moving());
        run(&mut a, 1.0, 1.0);
        assert!((a.place[0] - 0.5).abs() < 1e-9, "{:?}", a.place);
        a.set_analog([0.0; 3]);
        assert!(!a.moving() && a.moved);
        // up to the wall at 3 m: said once while pushing, again after a new push
        a.set_analog([1.0, 0.0, 0.0]);
        let walls = run(&mut a, 4.0, 1.0);
        assert_eq!(walls, [Dir::Right]);
        assert_eq!(a.place[0], 3.0);
        a.set_analog([1.0, 0.0, 0.0]);
        assert!(run(&mut a, 0.5, 1.0).is_empty());
        a.set_analog([0.0; 3]);
        a.set_analog([1.0, 0.0, 0.0]);
        assert_eq!(run(&mut a, 0.1, 1.0), [Dir::Right]);
        // a held key wins over the stick on its axis
        a.set_analog([-1.0, 0.0, 0.0]);
        a.press(Dir::Right, false);
        run(&mut a, 0.5, 1.0);
        assert_eq!(a.place[0], 3.0);
        a.release(Dir::Right);
        a.set_analog([0.0, 0.0, 1.0]);
        run(&mut a, 0.5, 1.0);
        assert!((a.place[2] - 0.5).abs() < 1e-9, "{:?}", a.place);
    }

    #[test]
    fn a_short_press_moves_one_step() {
        let mut a = area();
        a.press(Dir::Right, false);
        a.advance(0.02, 1.0);
        a.release(Dir::Right);
        run(&mut a, 1.0, 1.0);
        assert!((a.place[0] - STEP).abs() < 1e-9, "{:?}", a.place);
        assert!(!a.moving());
        a.press(Dir::Back, true);
        a.release(Dir::Back);
        run(&mut a, 1.0, 1.0);
        assert!((a.place[1] - (2.0 - FINE_STEP)).abs() < 1e-9, "{:?}", a.place);
        assert!(a.moved);
    }

    /// Below the head is the body (1.10.0): the source stops at ear level in
    /// the middle and at the side of the body below the ears, said once.
    #[test]
    fn the_body_stops_the_source_below_the_head() {
        let limits = |a: &mut Area, seconds: f64| {
            let mut hits = Vec::new();
            for _ in 0..(seconds / 0.02).round() as usize {
                if let (_, Some(h)) = a.advance(0.02, 1.0) {
                    hits.push(h);
                }
            }
            hits
        };
        let mut a = Area::new([0.0, 0.0, 0.5], 0.0, [-3.0, -3.0, -1.0], [3.0, 3.0, 2.0], true);
        a.press(Dir::Down, false);
        assert_eq!(limits(&mut a, 1.0), vec![(Dir::Down, true)]);
        assert_eq!(a.place, [0.0, 0.0, 0.0]);
        a.release(Dir::Down);
        // beside the body it goes down; going in, it stops at the body's side
        let mut b = Area::new([1.0, 0.1, -0.5], 0.0, [-3.0, -3.0, -1.0], [3.0, 3.0, 2.0], true);
        b.press(Dir::Left, false);
        assert_eq!(limits(&mut b, 2.0), vec![(Dir::Left, true)]);
        assert!((b.place[0].hypot(b.place[1]) - CENTRE_RADIUS).abs() < 1e-6 && b.place[0] > 0.0, "{:?}", b.place);
        b.release(Dir::Left);
        // the floor is still the floor
        b.press(Dir::Down, false);
        assert_eq!(limits(&mut b, 1.0), vec![(Dir::Down, false)]);
        // a start or a jump into the body: out of it
        let c = Area::new([0.0, 0.0, -0.1], 0.0, [-3.0, -3.0, -1.0], [3.0, 3.0, 2.0], true);
        assert_eq!(c.place, [0.0, 0.0, 0.0]);
        let mut d = area();
        d.jump([0.1, 0.0, -0.8]);
        assert!(!in_body(d.place) && d.place[2] == -0.8, "{:?}", d.place);
    }

    #[test]
    fn holding_moves_at_the_speed_until_the_wall() {
        let mut a = area();
        a.press(Dir::Up, false);
        let walls = run(&mut a, 1.0, 1.0);
        assert!((a.place[2] - 1.0).abs() < 1e-6, "{:?}", a.place);
        assert!(walls.is_empty());
        let walls = run(&mut a, 2.0, 1.0);
        assert_eq!(a.place[2], 2.0, "the ceiling stops it");
        assert_eq!(walls, vec![Dir::Up], "said once per press");
        a.release(Dir::Up);
        a.press(Dir::Up, false);
        assert_eq!(run(&mut a, 0.1, 1.0), vec![Dir::Up], "a new press says it again");
        // both ways at once: stands still
        let mut b = area();
        b.press(Dir::Left, false);
        b.press(Dir::Right, false);
        run(&mut b, 0.5, 1.0);
        assert_eq!(b.place, [0.0, 2.0, 0.0]);
    }

    #[test]
    fn the_start_is_inside_the_room() {
        let a = Area::new([0.0, 9.0, 5.0], 0.0, [-3.0, -3.0, -1.0], [3.0, 3.0, 2.0], true);
        assert_eq!(a.place, [0.0, 3.0, 2.0]);
        // a room without space: no panic, no way to move
        let mut b = Area::new([1.0, 1.0, 0.0], 0.0, [0.5, 0.5, 0.0], [0.2, 0.2, 0.0], true);
        b.press(Dir::Right, false);
        run(&mut b, 0.5, 1.0);
        assert_eq!(b.place, [0.5, 0.5, 0.0]);
    }

    #[test]
    fn recording_and_pauses() {
        let mut a = area();
        a.resume(0.0);
        a.record(0.0);
        a.record(0.5);
        a.place = [1.0, 2.0, 0.0];
        a.record(0.5); // (same time: the newest place)
        a.record(1.0);
        // paused at 1 s, moved, goes on: stays until 1 s, then glides
        a.place = [1.0, -1.0, 0.0];
        a.resume(1.0);
        a.record(1.02); // before the glide ends: not recorded
        a.record(1.2);
        let times: Vec<f64> = a.take.iter().map(|p| p.0).collect();
        assert_eq!(times, vec![0.0, 0.5, 1.0, 1.0 + RESUME_GLIDE, 1.2]);
        assert_eq!(a.take[1].1, 1.0);
        assert_eq!((a.take[3].1, a.take[3].2), (1.0, -1.0));
    }

    #[test]
    fn the_recording_becomes_a_path() {
        // 2 m in front, 1 s still, then straight through the head to 2 m
        // behind in 2 s, recorded every 20 ms
        let mut take = Vec::new();
        for i in 0..=150 {
            let t = i as f64 * 0.02;
            let f = if t <= 1.0 { 2.0 } else { 2.0 - 4.0 * (t - 1.0) / 2.0 };
            take.push((t, 0.0, f, 0.5));
        }
        let points = waypoints(&take);
        // start, the corner at 1 s, the middle, the end
        assert_eq!(points.len(), 4, "{points:#?}");
        assert!(points.iter().all(|p| p.route == Route::Straight));
        let near = |t: Option<f64>, v: f64| t.is_some_and(|t| (t - v).abs() < 1e-9);
        assert!(near(points[1].time, 1.0));
        let middle = &points[2];
        assert!(middle.centre && (middle.time.unwrap() - 2.0).abs() < 0.021 && middle.height == 0.5, "{middle:?}");
        let last = points.last().unwrap();
        assert!((last.angle_deg - 180.0).abs() < 1e-9 && (last.distance - 2.0).abs() < 1e-9 && near(last.time, 3.0));
        // as a path: the same places at the same times
        let path = CustomPath::new(points, Some(3.0), AfterEnd::Stay);
        assert!(near(path.recorded_seconds(), 3.0));
        assert!(path.has_centre());
        // passing beside the head (0.5 m): no middle point
        let side: Vec<_> = (0..=100).map(|i| (i as f64 * 0.02, 0.5, 2.0 - 4.0 * i as f64 / 100.0, 0.0)).collect();
        let points = waypoints(&side);
        assert_eq!(points.len(), 2);
        assert!(points.iter().all(|p| !p.centre));
    }

    #[test]
    fn places_are_said_clearly() {
        let de = Lang::from_code("de").unwrap();
        assert_eq!(place_text(de, [1.0, 2.0, 0.0]), "1 Meter rechts, 2 Meter vorne, auf Ohrhöhe");
        assert_eq!(place_text(de, [-0.25, 0.0, 0.5]), "0,25 Meter links, 0,5 Meter über den Ohren");
        assert_eq!(place_text(de, [0.0, -1.5, -1.0]), "1,5 Meter hinten, 1 Meter unter den Ohren");
        assert_eq!(place_text(de, [0.01, 0.0, 2.0]), "Mitte, 2 Meter über den Ohren");
        let en = Lang::from_code("en").unwrap();
        assert_eq!(place_text(en, [1.0, 0.0, 0.0]), "1 meter to the right, at ear level");
    }
}
