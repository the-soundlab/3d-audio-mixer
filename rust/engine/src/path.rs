//! Movement shapes besides the circle: fixed position, pendulum, spiral,
//! roller coaster, fly-by, approach/recede, random wandering and the user's
//! own paths through waypoints (`CustomPath`).
//!
//! Positions are relative to the listener's head in metres, in the engine's
//! coordinates (x right, y up, z back). The circle itself keeps its original
//! code path (`binaural::Motion`), so circle mixes stay sample-identical.

use crate::hrtf::hrtf_elevation;
use std::f64::consts::PI;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Circle,
    Fixed,
    Pendulum,
    Spiral,
    Coaster,
    Flyby,
    ApproachRecede,
    Wander,
    /// The user's own path (MixParams::custom_path).
    Custom,
}

impl Shape {
    pub const ALL: [Shape; 9] = [
        Shape::Circle,
        Shape::Fixed,
        Shape::Pendulum,
        Shape::Spiral,
        Shape::Coaster,
        Shape::Flyby,
        Shape::ApproachRecede,
        Shape::Wander,
        Shape::Custom,
    ];
    pub fn key(self) -> &'static str {
        match self {
            Shape::Circle => "circle",
            Shape::Fixed => "fixed",
            Shape::Pendulum => "pendulum",
            Shape::Spiral => "spiral",
            Shape::Coaster => "coaster",
            Shape::Flyby => "flyby",
            Shape::ApproachRecede => "approach",
            Shape::Wander => "wander",
            Shape::Custom => "custom",
        }
    }
    pub fn from_key(key: &str) -> Option<Shape> {
        Shape::ALL.into_iter().find(|s| s.key() == key)
    }
    /// Whether the shape uses the source angle setting.
    pub fn uses_angle(self) -> bool {
        matches!(self, Shape::Fixed | Shape::ApproachRecede)
    }
    /// Whether the shape moves (uses speed).
    pub fn moves(self) -> bool {
        self != Shape::Fixed
    }
    /// Whether the distance changes the delay (Doppler pitch shift). Only
    /// where it is the point of the movement; elsewhere it is heard as a
    /// wobble. (Own paths: steps passing by, cars - the strength is a
    /// setting, 0 switches it off.)
    pub fn doppler(self) -> bool {
        matches!(self, Shape::Flyby | Shape::ApproachRecede | Shape::Custom)
    }
    /// Whether the rotation direction setting means something.
    pub fn uses_direction(self) -> bool {
        matches!(self, Shape::Circle | Shape::Pendulum | Shape::Spiral | Shape::Coaster | Shape::Flyby)
    }
    /// Whether the tiny head movements for sources above/below the ears
    /// (SourcePath::head_yaw) apply: only where the direction keeps moving
    /// anyway. A source that should stand still moved by +-6 degrees with
    /// them (user report "feste Position bewegt sich leicht": 0.5 m above
    /// the ears, the level difference between the ears swung by 9 dB and
    /// the time difference by 67 us every 2.6 s); own paths and "come and
    /// go" keep exactly the directions the user chose.
    pub fn head_wobble(self) -> bool {
        matches!(self, Shape::Circle | Shape::Pendulum | Shape::Spiral | Shape::Coaster | Shape::Flyby | Shape::Wander)
    }
}

/// Settings of a movement (same meaning as in the window).
#[derive(Clone, Copy, Debug)]
pub struct PathSpec {
    pub shape: Shape,
    /// Seconds per revolution / swing / pass.
    pub speed: f64,
    /// Horizontal distance (m).
    pub distance: f64,
    /// Height above (+) / below (-) the ears (m).
    pub height: f64,
    pub clockwise: bool,
    /// Direction for fixed / approach: 0 = front, 90 = right, 180 = back.
    pub angle_deg: f64,
    /// Length of the source (the movement stops at the end).
    pub duration: f64,
    /// Fixed position in the middle of the head (like mono: both ears get
    /// the same signal; direction and distance don't apply). With a height
    /// the source is straight above / below the head (centre_lift).
    pub centre: bool,
}

/// Listener-relative box the source has to stay in (room walls).
#[derive(Clone, Copy, Debug)]
pub struct Bounds {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

/// Closest the source may come to the centre of the head.
pub const MIN_SOURCE_DISTANCE: f64 = 0.15;
/// Half length of a fly-by in the open (m).
pub const FLYBY_HALF_LENGTH: f64 = 20.0;
/// Where "come and go" starts (m, less if a wall is closer).
pub const APPROACH_FAR: f64 = 10.0;
/// Default share of the physical Doppler shift (MixParams::doppler). Full
/// Doppler was "very strong" (user report: +-40 cents for a 5 s fly-by);
/// this keeps the effect audible but gentle.
pub const DOPPLER_AMOUNT: f64 = 0.35;
/// "Middle" (inside the head): closer than this to the vertical axis through
/// the head the source turns from the HRTF direction into the same signal on
/// both ears (fully at 0 m, smooth cosine in between). Closer than the
/// nearest distance the lists offer (0.5 m), so ordinary points stay
/// untouched. On the axis but above / below the ears the middle is coloured
/// like a source above / below the head, fully from this height on
/// (SourcePath::centre_lift).
pub const CENTRE_RADIUS: f64 = 0.3;
/// Level of a fixed source in the middle: as at 1 m (the original's loudness,
/// "like mono"). On a path the middle keeps the level of the nearest
/// distance instead (mix::PATH_MIN_GAIN_DISTANCE), so going in doesn't
/// make the source quieter.
pub const CENTRE_FIXED_LEVEL_DISTANCE: f64 = 1.0;

/// Whether a listener-relative position is inside the body: closer than
/// CENTRE_RADIUS to the vertical axis and below the ears. Since 1.10.0 no
/// source may go there (user wish: "unter dem Kopf in der Mitte ... da nicht
/// hinbewegen" - it sounded nothing like a real source).
pub fn in_body(p: [f64; 3]) -> bool {
    p[1] < 0.0 && p[0].hypot(p[2]) < CENTRE_RADIUS
}

/// The nearest position outside the body (see in_body): the ear level
/// above the point (the middle of the head) or the side of the column,
/// whichever is closer; other positions unchanged.
pub fn outside_body(p: [f64; 3]) -> [f64; 3] {
    if !in_body(p) {
        return p;
    }
    let r = p[0].hypot(p[2]);
    if -p[1] <= CENTRE_RADIUS - r {
        return [p[0], 0.0, p[2]];
    }
    // (straight below the head: in front of the body)
    let (ux, uz) = if r > 1e-9 { (p[0] / r, p[2] / r) } else { (0.0, -1.0) };
    [ux * CENTRE_RADIUS, p[1], uz * CENTRE_RADIUS]
}

/// How an own path gets from one point to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// Around the head the shorter way (distance and height change evenly).
    Shortest,
    /// Around the head clockwise seen from above (front, right, back, left).
    Clockwise,
    CounterClockwise,
    /// Straight line through the room (opposite points pass close to the
    /// head, at least MIN_SOURCE_DISTANCE).
    Straight,
}

impl Route {
    pub const ALL: [Route; 4] = [Route::Shortest, Route::Clockwise, Route::CounterClockwise, Route::Straight];
    pub fn key(self) -> &'static str {
        match self {
            Route::Shortest => "shortest",
            Route::Clockwise => "cw",
            Route::CounterClockwise => "ccw",
            Route::Straight => "straight",
        }
    }
    pub fn from_key(key: &str) -> Option<Route> {
        Route::ALL.into_iter().find(|r| r.key() == key)
    }
}

/// A point of an own path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Waypoint {
    /// Direction: 0 = front, 90 = right, 180 = back, 270 = left.
    pub angle_deg: f64,
    /// Horizontal distance (m).
    pub distance: f64,
    /// Height above (+) / below (-) the ears (m).
    pub height: f64,
    /// How the path gets here from the previous point (ignored for the first).
    pub route: Route,
    /// Seconds after the start at which the source is here (recorded
    /// paths). If every point has one, the path follows these times
    /// instead of moving at constant speed.
    pub time: Option<f64>,
    /// In the middle of the head (direction and distance don't apply; the
    /// way there comes straight in from the neighbouring point). With a
    /// height: straight above / below the head.
    pub centre: bool,
}

impl Waypoint {
    /// A point around the head (not in the middle).
    pub fn at(angle_deg: f64, distance: f64, height: f64, route: Route, time: Option<f64>) -> Waypoint {
        Waypoint { angle_deg, distance, height, route, time, centre: false }
    }

    /// A point in the middle of the head, `height` above it.
    pub fn centre_at(height: f64, route: Route, time: Option<f64>) -> Waypoint {
        Waypoint { angle_deg: 0.0, distance: 0.0, height, route, time, centre: true }
    }

    /// The point moved out of the body (see in_body: the middle below the
    /// ears to ear level, a point close to the axis below the ears to the
    /// nearer of ear level and the column's side), and whether it moved.
    pub fn outside_body(self) -> (Waypoint, bool) {
        let mut w = self;
        if w.height >= 0.0 {
            return (w, false);
        }
        if w.centre {
            w.height = 0.0;
            return (w, true);
        }
        let d = w.distance.abs();
        if d >= CENTRE_RADIUS {
            return (w, false);
        }
        if -w.height <= CENTRE_RADIUS - d {
            w.height = 0.0;
        } else {
            w.distance = CENTRE_RADIUS;
        }
        (w, true)
    }
}

/// What an own path does after one pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterEnd {
    /// Stays at the last point.
    Stay,
    /// Starts again at the first point (short fade around the jump).
    Repeat,
    /// Goes back to the first point and so on.
    PingPong,
}

impl AfterEnd {
    pub const ALL: [AfterEnd; 3] = [AfterEnd::Stay, AfterEnd::Repeat, AfterEnd::PingPong];
    pub fn key(self) -> &'static str {
        match self {
            AfterEnd::Stay => "stay",
            AfterEnd::Repeat => "repeat",
            AfterEnd::PingPong => "pingpong",
        }
    }
    pub fn from_key(key: &str) -> Option<AfterEnd> {
        AfterEnd::ALL.into_iter().find(|a| a.key() == key)
    }
}

/// Sub-steps per segment of the length table (constant speed along curves).
const SUB_STEPS: usize = 64;
/// Shortest time for one pass of an own path (s).
pub const CUSTOM_MIN_DURATION: f64 = 0.5;
/// Fade out / in around the jump back to the first point (s, each side).
pub const REPEAT_FADE: f64 = 0.03;
/// Silence on each side of the jump (s): longer than the HRTF filters
/// (at most ~610 samples = 13 ms), so the filter switches while nothing
/// sounds. With only a fade the jump still measured -46 dB of clicks above
/// 6 kHz (1 kHz sine), with the silence the same as without a jump.
pub const REPEAT_HOLD: f64 = 0.016;
/// Longest speed-up / slow-down at the start and end of a pass (s).
const EASE_SECONDS: f64 = 0.3;

/// The user's own path: waypoints joined by arcs or straight lines, passed
/// at constant speed with a soft start and stop (a sudden start or stop
/// would make the Doppler pitch jump).
#[derive(Clone, Debug)]
pub struct CustomPath {
    points: Vec<Waypoint>,
    duration: Option<f64>,
    after: AfterEnd,
    /// Path length at every sub-step, normalized to 0..1.
    table: Vec<f64>,
    length: f64,
    /// Times of the points (recorded paths), starting at 0.
    times: Option<Vec<f64>>,
}

/// Fraction of the way after the share `f` of a pass: speeds up over the
/// first and slows down over the last share `a` (at most EASE_SECONDS),
/// constant in between.
fn ease(f: f64, pass_time: f64) -> f64 {
    let a = (EASE_SECONDS / pass_time).min(0.1);
    if a <= 0.0 {
        return f;
    }
    let v = 1.0 / (1.0 - a);
    if f < a {
        v * f * f / (2.0 * a)
    } else if f > 1.0 - a {
        1.0 - v * (1.0 - f) * (1.0 - f) / (2.0 * a)
    } else {
        v * (f - a / 2.0)
    }
}

impl CustomPath {
    /// `duration`: seconds for one pass (None = the whole source). Points
    /// inside the body are moved out of it (Waypoint::outside_body).
    pub fn new(points: Vec<Waypoint>, duration: Option<f64>, after: AfterEnd) -> CustomPath {
        let points = if points.is_empty() { vec![Waypoint::at(0.0, 1.0, 0.0, Route::Shortest, None)] } else { points };
        let points: Vec<Waypoint> = points.into_iter().map(|p| p.outside_body().0).collect();
        // Recorded path: every point has a time, in order, and some time passes.
        let times = (points.len() >= 2 && points.iter().all(|p| p.time.is_some_and(f64::is_finite)))
            .then(|| {
                let t0 = points[0].time.unwrap_or(0.0);
                let mut last = 0.0f64;
                points
                    .iter()
                    .map(|p| {
                        last = last.max(p.time.unwrap_or(0.0) - t0);
                        last
                    })
                    .collect::<Vec<f64>>()
            })
            .filter(|t| t.last().is_some_and(|&l| l > 1e-6));
        let mut path = CustomPath { points, duration, after, table: vec![0.0], length: 0.0, times };
        let mut table = vec![0.0];
        let mut total = 0.0;
        for i in 0..path.points.len() - 1 {
            let mut prev = path.segment_point(i, 0.0);
            for k in 1..=SUB_STEPS {
                let q = path.segment_point(i, k as f64 / SUB_STEPS as f64);
                total += ((q[0] - prev[0]).powi(2) + (q[1] - prev[1]).powi(2) + (q[2] - prev[2]).powi(2)).sqrt();
                table.push(total);
                prev = q;
            }
        }
        if total > 1e-9 {
            for v in table.iter_mut() {
                *v /= total;
            }
        }
        path.table = table;
        path.length = total;
        path
    }

    pub fn points(&self) -> &[Waypoint] {
        &self.points
    }
    pub fn duration(&self) -> Option<f64> {
        self.duration
    }
    pub fn after(&self) -> AfterEnd {
        self.after
    }
    /// Length of one pass (m).
    pub fn length(&self) -> f64 {
        self.length
    }
    /// Seconds of a recorded path (None: a path at constant speed).
    pub fn recorded_seconds(&self) -> Option<f64> {
        self.times.as_ref().and_then(|t| t.last().copied())
    }

    /// Whether a point lies in the middle of the head.
    pub fn has_centre(&self) -> bool {
        self.points.iter().any(|p| p.centre)
    }

    fn point_position(w: &Waypoint) -> [f64; 3] {
        if w.centre {
            return [0.0, w.height, 0.0];
        }
        at(engine_azimuth(w.angle_deg), w.distance.max(0.0), w.height)
    }

    /// Position between points[i] and points[i + 1] at u (0..1).
    fn segment_point(&self, i: usize, u: f64) -> [f64; 3] {
        let (mut a, mut b) = (self.points[i], self.points[i + 1]);
        // The middle has no direction: the way goes straight in (or out)
        // along the direction of the other point (or up and down the axis).
        if a.centre && b.centre {
            return [0.0, a.height + (b.height - a.height) * u, 0.0];
        }
        if a.centre {
            (a.angle_deg, a.distance) = (b.angle_deg, 0.0);
        }
        if b.centre {
            (b.angle_deg, b.distance) = (a.angle_deg, 0.0);
            if b.route != Route::Straight {
                b.route = Route::Shortest;
            }
        }
        let (a, b) = (&a, &b);
        let lerp = |x: f64, y: f64| x + (y - x) * u;
        if b.route == Route::Straight {
            let (pa, pb) = (Self::point_position(a), Self::point_position(b));
            return [lerp(pa[0], pb[0]), lerp(pa[1], pb[1]), lerp(pa[2], pb[2])];
        }
        let a0 = a.angle_deg.rem_euclid(360.0);
        let cw = (b.angle_deg - a0).rem_euclid(360.0);
        let delta = match b.route {
            Route::Clockwise => cw,
            Route::CounterClockwise if cw > 0.0 => cw - 360.0,
            Route::CounterClockwise => 0.0,
            // exactly opposite: clockwise
            _ if cw <= 180.0 => cw,
            _ => cw - 360.0,
        };
        at(engine_azimuth(a0 + delta * u), lerp(a.distance, b.distance).max(0.0), lerp(a.height, b.height))
    }

    /// Position at the fraction s of the way (0 = first point, 1 = last).
    pub fn position_at(&self, s: f64) -> [f64; 3] {
        if self.points.len() < 2 || self.length <= 1e-9 {
            return Self::point_position(&self.points[0]);
        }
        let s = s.clamp(0.0, 1.0);
        let last = self.table.len() - 2;
        let k = self.table.partition_point(|&v| v <= s).saturating_sub(1).min(last);
        let (c0, c1) = (self.table[k], self.table[k + 1]);
        let f = if c1 > c0 { ((s - c0) / (c1 - c0)).clamp(0.0, 1.0) } else { 0.0 };
        self.segment_point(k / SUB_STEPS, ((k % SUB_STEPS) as f64 + f) / SUB_STEPS as f64)
    }

    /// Mean horizontal distance and height along the way (stands in for
    /// the window's distance/height where the room needs one value: the
    /// reflection/reverb crossover and the late reverb level).
    pub fn mean_distance_height(&self) -> (f64, f64) {
        let n = 64;
        let (mut d, mut h) = (0.0, 0.0);
        for i in 0..=n {
            // (recorded: weighted by time - the source may stay long somewhere)
            let p = match self.recorded_seconds() {
                Some(total) => self.recorded_position(total * i as f64 / n as f64),
                None => self.position_at(i as f64 / n as f64),
            };
            d += p[0].hypot(p[2]);
            h += p[1];
        }
        ((d / (n + 1) as f64).max(MIN_SOURCE_DISTANCE), h / (n + 1) as f64)
    }

    /// Seconds for one pass.
    pub fn pass_time(&self, source_duration: f64) -> f64 {
        self.duration.unwrap_or(source_duration).max(CUSTOM_MIN_DURATION)
    }

    /// Fraction of the way at time t.
    pub fn progress(&self, t: f64, source_duration: f64) -> f64 {
        let d = self.pass_time(source_duration);
        let c = (t / d).max(0.0);
        match self.after {
            AfterEnd::Stay => ease(c.min(1.0), d),
            AfterEnd::Repeat => {
                let k = c.floor();
                // no jump at (or after) the end of the source
                if k >= 1.0 && k * d >= source_duration - 1e-9 {
                    1.0
                } else {
                    ease(c - k, d)
                }
            }
            AfterEnd::PingPong => {
                let k = c.floor();
                let e = ease(c - k, d);
                if (k as i64) % 2 == 0 {
                    e
                } else {
                    1.0 - e
                }
            }
        }
    }

    /// Position of a recorded path `tr` seconds into the recording.
    fn recorded_position(&self, tr: f64) -> [f64; 3] {
        let Some(times) = &self.times else { return Self::point_position(&self.points[0]) };
        let last = times.len() - 1;
        if tr <= 0.0 {
            return Self::point_position(&self.points[0]);
        }
        if tr >= times[last] {
            return Self::point_position(&self.points[last]);
        }
        let i = times.partition_point(|&v| v <= tr).saturating_sub(1).min(last - 1);
        let span = times[i + 1] - times[i];
        let u = if span > 1e-9 { ((tr - times[i]) / span).clamp(0.0, 1.0) } else { 1.0 };
        self.segment_point(i, u)
    }

    /// Position of a recorded path at time t of the mix: the recording,
    /// stretched to the pass time, then stay / repeat / there and back.
    pub fn recorded_at(&self, t: f64, source_duration: f64) -> [f64; 3] {
        let total = self.recorded_seconds().unwrap_or(1.0);
        let d = self.pass_time(source_duration);
        let c = (t / d).max(0.0);
        let f = match self.after {
            AfterEnd::Stay => c.min(1.0),
            AfterEnd::Repeat => {
                let k = c.floor();
                if k >= 1.0 && k * d >= source_duration - 1e-9 {
                    1.0
                } else {
                    c - k
                }
            }
            AfterEnd::PingPong => {
                let k = c.floor();
                if (k as i64) % 2 == 0 {
                    c - k
                } else {
                    1.0 - (c - k)
                }
            }
        };
        self.recorded_position(f * total)
    }

    /// Level factor (0..1): 0 around every jump back to the start
    /// (Repeat, REPEAT_HOLD), faded over REPEAT_FADE on each side.
    pub fn presence(&self, t: f64, source_duration: f64) -> f64 {
        if self.after != AfterEnd::Repeat {
            return 1.0;
        }
        let d = self.pass_time(source_duration);
        let hold = REPEAT_HOLD.min(d / 8.0);
        let fade = REPEAT_FADE.min(d / 8.0);
        let k = (t / d).round();
        if k < 1.0 || k * d >= source_duration - 1e-9 {
            return 1.0;
        }
        let dt = (t - k * d).abs();
        if dt < hold {
            0.0
        } else if dt < hold + fade {
            0.5 - 0.5 * (PI * (dt - hold) / fade).cos()
        } else {
            1.0
        }
    }
}

#[derive(Clone, Debug)]
pub struct SourcePath {
    pub spec: PathSpec,
    pub bounds: Option<Bounds>,
    /// The waypoints of Shape::Custom.
    pub custom: Option<Arc<CustomPath>>,
}

/// Horizontal direction in the window's convention (0 = front, clockwise
/// seen from above) as the engine's azimuth (0 = behind, x = sin).
fn engine_azimuth(angle_deg: f64) -> f64 {
    PI - angle_deg * PI / 180.0
}

fn at(azimuth: f64, horizontal: f64, height: f64) -> [f64; 3] {
    [horizontal * azimuth.sin(), height, horizontal * azimuth.cos()]
}

impl SourcePath {
    pub fn new(spec: PathSpec, bounds: Option<Bounds>) -> SourcePath {
        SourcePath { spec, bounds, custom: None }
    }

    /// Sets the waypoints for Shape::Custom.
    pub fn with_custom(mut self, custom: Option<Arc<CustomPath>>) -> SourcePath {
        self.custom = custom;
        self
    }

    /// Level factor of the movement itself (dips at the jumps of a
    /// repeating own path), 1 otherwise.
    pub fn presence(&self, t: f64) -> f64 {
        match (self.spec.shape, &self.custom) {
            (Shape::Custom, Some(c)) => c.presence(t.min(self.spec.duration).max(0.0), self.spec.duration),
            _ => 1.0,
        }
    }

    /// Whether the source can be in the middle of the head at all.
    pub fn has_centre(&self) -> bool {
        match self.spec.shape {
            Shape::Fixed => self.spec.centre,
            Shape::Custom => self.custom.as_ref().is_some_and(|c| c.has_centre()),
            _ => false,
        }
    }

    /// Share of "in the middle" at time t (0 = HRTF direction only, 1 = the
    /// same signal on both ears), from the distance to the vertical axis
    /// through the head, see CENTRE_RADIUS.
    pub fn centre_share(&self, t: f64) -> f64 {
        if !self.has_centre() {
            return 0.0;
        }
        if self.spec.shape == Shape::Fixed {
            return 1.0;
        }
        let p = self.raw_position(t);
        let r = p[0].hypot(p[2]);
        if r >= CENTRE_RADIUS {
            0.0
        } else {
            0.5 + 0.5 * (PI * r / CENTRE_RADIUS).cos()
        }
    }

    /// The middle above (+) / below (-) the head at time t: 0 at ear level
    /// (inside the head), +-1 from CENTRE_RADIUS above / below the ears on,
    /// smooth cosine in between (binaural::centre_lift_filters).
    pub fn centre_lift(&self, t: f64) -> f64 {
        if !self.has_centre() {
            return 0.0;
        }
        let mut h = self.raw_position(t)[1];
        if let Some(b) = &self.bounds {
            h = h.clamp(b.min[1], b.max[1]);
        }
        let u = (h.abs() / CENTRE_RADIUS).min(1.0);
        (0.5 - 0.5 * (PI * u).cos()) * h.signum()
    }

    /// Distance that sets the level at time t (the level is
    /// 1 / max(this, min_distance)); the middle counts as at least
    /// CENTRE_FIXED_LEVEL_DISTANCE (fixed) or min_distance (paths), above /
    /// below the head as its real distance.
    pub fn level_distance(&self, t: f64, min_distance: f64) -> f64 {
        let (_, _, r) = self.polar(t);
        let c = self.centre_share(t);
        if c <= 0.0 {
            return r;
        }
        let centre = if self.spec.shape == Shape::Fixed { CENTRE_FIXED_LEVEL_DISTANCE } else { min_distance };
        r.max(min_distance) * (1.0 - c) + r.max(centre) * c
    }

    /// Position of the shape, not clamped to the room, outside the body
    /// (outside_body).
    fn raw_position(&self, t: f64) -> [f64; 3] {
        outside_body(self.shape_position(t))
    }

    fn shape_position(&self, t: f64) -> [f64; 3] {
        let s = &self.spec;
        let t = t.min(s.duration).max(0.0);
        let period = s.speed.max(0.5);
        let d = s.distance.max(0.0);
        let h = s.height;
        let swing = if s.height.abs() > 0.05 { s.height.abs() } else { 1.0 };
        // Circle angle as in Motion::source_angle (counter-clockwise +).
        let dir_mul = if s.clockwise { -1.0 } else { 1.0 };
        let circle = dir_mul * (t / period) * 2.0 * PI;
        match s.shape {
            Shape::Circle => at(circle, d, h),
            // (the middle below the ears is the body: at ear level instead)
            Shape::Fixed if s.centre => [0.0, h.max(0.0), 0.0],
            Shape::Fixed => at(engine_azimuth(s.angle_deg), d, h),
            Shape::Pendulum => {
                // From the front 90 degrees to each side and back.
                let side = if s.clockwise { 1.0 } else { -1.0 };
                let angle = side * 90.0 * (2.0 * PI * t / period).sin();
                at(engine_azimuth(angle), d, h)
            }
            Shape::Spiral => at(circle, d, swing * (2.0 * PI * t / (4.0 * period)).sin()),
            Shape::Coaster => at(circle, d, swing * (2.0 * 2.0 * PI * t / period).sin()),
            Shape::Flyby => {
                // Straight line in front, back and forth (one pass =
                // period). Smooth turns at the ends: with a hard reversal
                // the Doppler shift jumped from -40 to +40 cents at every
                // end - heard as vibrato even far to the side (user report).
                let (mut left, mut right) = (-FLYBY_HALF_LENGTH, FLYBY_HALF_LENGTH);
                if let Some(b) = &self.bounds {
                    left = left.max(b.min[0]);
                    right = right.min(b.max[0]);
                }
                let mut f = 0.5 - 0.5 * (PI * t / period).cos(); // 0..1..0, smooth
                if !s.clockwise {
                    f = 1.0 - f;
                }
                [left + (right - left) * f, h, -d]
            }
            Shape::ApproachRecede => {
                // Along the chosen direction from far away (10 m or the
                // wall) up to the distance setting (the closest point) and
                // back; the elevation stays the one of distance/height.
                // (Before, the setting was the farthest point: at the
                // default 1 m the source only moved between 0.5 and 1 m and
                // sounded like a fixed position - user report.)
                let az = engine_azimuth(s.angle_deg);
                let ray = at(az, d.max(0.1), h);
                let len = (ray[0] * ray[0] + ray[1] * ray[1] + ray[2] * ray[2]).sqrt();
                let ray = [ray[0] / len, ray[1] / len, ray[2] / len];
                let mut far = APPROACH_FAR;
                if let Some(b) = &self.bounds {
                    for a in 0..3 {
                        if ray[a] > 1e-6 {
                            far = far.min(b.max[a] / ray[a]);
                        } else if ray[a] < -1e-6 {
                            far = far.min(b.min[a] / ray[a]);
                        }
                    }
                }
                let near = len.max(MIN_SOURCE_DISTANCE).min(far / 2.0);
                let r = near + (far - near) * (0.5 + 0.5 * (2.0 * PI * t / period).cos());
                [ray[0] * r, ray[1] * r, ray[2] * r]
            }
            Shape::Wander => {
                // Slow, smooth random-looking drift (fixed sum of sines).
                let w = |cycles: f64, phase: f64| (2.0 * PI * t / (period * cycles) + phase).sin();
                let angle = 180.0 * (0.9 * w(2.0, 0.3) + 0.5 * w(1.06, 2.1) + 0.3 * w(0.58, 4.0));
                let horizontal = d * (1.0 + 0.3 * w(3.4, 1.2));
                let height = h + 0.5 * d.min(1.0) * w(2.6, 5.1);
                at(engine_azimuth(angle), horizontal, height)
            }
            Shape::Custom => match &self.custom {
                Some(c) if c.recorded_seconds().is_some() => c.recorded_at(t, s.duration),
                Some(c) => c.position_at(c.progress(t, s.duration)),
                None => at(engine_azimuth(s.angle_deg), d, h),
            },
        }
    }

    /// Position at time t (inside the room, not inside the head).
    pub fn position(&self, t: f64) -> [f64; 3] {
        let mut p = self.raw_position(t);
        if let Some(b) = &self.bounds {
            for a in 0..3 {
                p[a] = p[a].clamp(b.min[a], b.max[a]);
            }
        }
        let r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
        if r < MIN_SOURCE_DISTANCE {
            if r < 1e-9 {
                p = [0.0, 0.0, -MIN_SOURCE_DISTANCE];
            } else {
                let k = MIN_SOURCE_DISTANCE / r;
                p = [p[0] * k, p[1] * k, p[2] * k];
            }
        }
        p
    }

    /// Engine azimuth, geometric elevation (rad) and distance at time t.
    pub fn polar(&self, t: f64) -> (f64, f64, f64) {
        let p = self.position(t);
        let r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
        (p[0].atan2(p[2]), (p[1] / r).clamp(-1.0, 1.0).asin(), r)
    }

    /// Tiny head movements for sources above/below the ear plane (as for
    /// the circle, see mix.rs), from the HRTF elevation at time t.
    pub fn head_yaw(&self, t: f64, height_correction: bool) -> f64 {
        if !self.spec.shape.head_wobble() {
            return 0.0;
        }
        let (_, el, _) = self.polar(t);
        let share = (hrtf_elevation(el, height_correction).abs() / (PI / 4.0)).min(1.0);
        if share <= 0.05 {
            return 0.0;
        }
        (6.0 * PI) / 180.0 * share * ((2.0 * PI * t) / 2.6).sin()
    }

    /// Range of distance and HRTF elevation (deg) over the whole movement.
    pub fn ranges(&self, height_correction: bool) -> PathRanges {
        let steps = ((self.spec.duration / 0.02).ceil() as usize).clamp(2, 200_000);
        let mut out = PathRanges { r_min: f64::INFINITY, r_max: 0.0, el_min: f64::INFINITY, el_max: f64::NEG_INFINITY };
        for k in 0..=steps {
            let t = self.spec.duration * k as f64 / steps as f64;
            let (_, el, r) = self.polar(t);
            let e = hrtf_elevation(el, height_correction) * 180.0 / PI;
            out.r_min = out.r_min.min(r);
            out.r_max = out.r_max.max(r);
            out.el_min = out.el_min.min(e);
            out.el_max = out.el_max.max(e);
        }
        out
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PathRanges {
    pub r_min: f64,
    pub r_max: f64,
    pub el_min: f64,
    pub el_max: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nothing below the middle of the head (1.10.0): points in the column
    /// under the ears go to the nearest point outside it.
    #[test]
    fn nothing_below_the_middle_of_the_head() {
        assert_eq!(outside_body([0.0, -0.1, 0.0]), [0.0, 0.0, 0.0]);
        assert_eq!(outside_body([0.1, -0.05, 0.0]), [0.1, 0.0, 0.0]);
        assert_eq!(outside_body([0.0, -1.0, 0.0]), [0.0, -1.0, -CENTRE_RADIUS]);
        let p = outside_body([0.1, -1.0, 0.0]);
        assert!((p[0] - CENTRE_RADIUS).abs() < 1e-12 && p[1] == -1.0 && p[2] == 0.0);
        for q in [[0.0, 0.5, 0.0], [0.4, -1.0, 0.0], [0.0, 0.0, 0.0], [0.0, -1.0, 0.3]] {
            assert_eq!(outside_body(q), q);
        }
        let spec = |shape, height, centre| PathSpec {
            shape,
            speed: 8.0,
            distance: 1.0,
            height,
            clockwise: false,
            angle_deg: 0.0,
            duration: 4.0,
            centre,
        };
        // a fixed middle below the ears stays at ear level, above it keeps its height
        let below = SourcePath::new(spec(Shape::Fixed, -2.0, true), None);
        assert_eq!((below.centre_share(1.0), below.centre_lift(1.0)), (1.0, 0.0));
        let above = SourcePath::new(spec(Shape::Fixed, 2.0, true), None);
        assert_eq!((above.centre_share(1.0), above.centre_lift(1.0)), (1.0, 1.0));
        // points of own paths
        let (w, moved) = Waypoint::centre_at(-1.0, Route::Straight, None).outside_body();
        assert!(moved && w.centre && w.height == 0.0);
        let (w, moved) = Waypoint::at(90.0, 0.1, -1.0, Route::Shortest, None).outside_body();
        assert!(moved && w.distance == CENTRE_RADIUS && w.height == -1.0);
        let (w, moved) = Waypoint::at(90.0, 0.25, -0.02, Route::Shortest, None).outside_body();
        assert!(moved && w.distance == 0.25 && w.height == 0.0);
        assert!(!Waypoint::at(0.0, 0.5, -1.0, Route::Shortest, None).outside_body().1);
        assert!(!Waypoint::centre_at(1.5, Route::Shortest, None).outside_body().1);
        // an own path straight down through the body stops at ear level
        let down = CustomPath::new(
            vec![Waypoint::centre_at(1.0, Route::Straight, None), Waypoint::centre_at(-1.0, Route::Straight, None)],
            None,
            AfterEnd::Stay,
        );
        let path = SourcePath::new(spec(Shape::Custom, 0.0, false), None).with_custom(Some(Arc::new(down)));
        for k in 0..=40 {
            let t = 4.0 * k as f64 / 40.0;
            assert!(!in_body(path.raw_position(t)), "t {t}");
            assert!(path.centre_lift(t) >= 0.0, "t {t}");
        }
    }
}
