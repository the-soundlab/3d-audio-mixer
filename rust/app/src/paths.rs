//! Own paths (shape "custom"): the built-in examples, the user's paths from
//! the settings and their conversion into an engine::path::CustomPath.

use crate::settings::{PathPoint, Settings};
use engine::path::{AfterEnd, CustomPath, Route, Waypoint};

pub struct Example {
    /// Text key "path-ex-<key>", settings value "ex:<key>".
    pub key: &'static str,
    /// angle (0 front, 90 right), distance, height, route to this point
    points: &'static [(f64, f64, f64, &'static str)],
}

pub const EXAMPLES: &[Example] = &[
    // front left, over the front and the right side to back right
    Example { key: "fl-br", points: &[(315.0, 1.5, 0.0, "shortest"), (135.0, 1.5, 0.0, "cw")] },
    Example { key: "l-r", points: &[(270.0, 1.5, 0.0, "shortest"), (90.0, 1.5, 0.0, "cw")] },
    Example { key: "r-l", points: &[(90.0, 1.5, 0.0, "shortest"), (270.0, 1.5, 0.0, "ccw")] },
    // straight line 1.4 m in front of the listener
    Example { key: "fr-fl", points: &[(45.0, 2.0, 0.0, "shortest"), (315.0, 2.0, 0.0, "straight")] },
    Example { key: "ufr-dfc", points: &[(45.0, 1.5, 1.0, "shortest"), (0.0, 1.5, -1.0, "shortest")] },
    Example {
        key: "around",
        points: &[
            (0.0, 1.5, -1.0, "shortest"),
            (90.0, 1.5, -0.5, "cw"),
            (180.0, 1.5, 0.0, "cw"),
            (270.0, 1.5, 0.5, "cw"),
            (0.0, 1.5, 1.0, "cw"),
        ],
    },
];

pub const DEFAULT_KEY: &str = "ex:l-r";

/// Durations offered for one pass (0 = as long as the audio file, -1 = as
/// recorded, for paths recorded live).
pub const DURATIONS: &[f64] = &[
    -1.0, 0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0, 4.5, 5.0, 5.5, 6.0, 6.5, 7.0, 7.5, 8.0, 8.5, 9.0, 9.5, 10.0, 12.0, 15.0,
    20.0, 25.0, 30.0, 40.0, 45.0, 60.0, 90.0, 120.0, 180.0, 240.0, 300.0,
];

impl Example {
    pub fn points(&self) -> Vec<PathPoint> {
        self.points
            .iter()
            .map(|&(angle, distance, height, route)| PathPoint { angle, distance, height, route: route.into(), time: None, centre: false })
            .collect()
    }
    pub fn settings_key(&self) -> String {
        format!("ex:{}", self.key)
    }
}

/// The points behind a settings value ("ex:<key>" / "own:<name>").
pub fn points_for(settings: &Settings, key: &str) -> Option<Vec<PathPoint>> {
    if let Some(k) = key.strip_prefix("ex:") {
        EXAMPLES.iter().find(|e| e.key == k).map(|e| e.points())
    } else if let Some(name) = key.strip_prefix("own:") {
        settings.user_paths.iter().find(|p| p.name == name).map(|p| p.points.clone())
    } else {
        None
    }
}

pub fn waypoints(points: &[PathPoint]) -> Vec<Waypoint> {
    points
        .iter()
        .map(|p| Waypoint {
            angle_deg: p.angle,
            distance: p.distance,
            height: p.height,
            route: Route::from_key(&p.route).unwrap_or(Route::Shortest),
            time: p.time,
            centre: p.centre,
        })
        .collect()
}

/// Seconds of a path recorded live (None: an ordinary path).
pub fn recorded_seconds(points: &[PathPoint]) -> Option<f64> {
    if !crate::settings::is_recorded(points) {
        return None;
    }
    Some(points.last()?.time? - points.first()?.time?)
}

/// Length of one pass in meters.
pub fn length(points: &[PathPoint]) -> f64 {
    CustomPath::new(waypoints(points), None, AfterEnd::Stay).length()
}

/// The path of the settings (the default example if it doesn't exist).
pub fn custom_path(settings: &Settings) -> CustomPath {
    let points = points_for(settings, &settings.path).or_else(|| points_for(settings, DEFAULT_KEY)).unwrap_or_default();
    let duration = if settings.path_duration > 0.0 {
        Some(settings.path_duration)
    } else if settings.path_duration < 0.0 {
        // as recorded (an ordinary path: as long as the audio)
        recorded_seconds(&points).filter(|&s| s > 0.0)
    } else {
        None
    };
    let after = AfterEnd::from_key(&settings.path_after).unwrap_or(AfterEnd::Stay);
    CustomPath::new(waypoints(&points), duration, after)
}
