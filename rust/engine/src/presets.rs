//! Reverb presets.

/// Shoebox room: size [width x, height y, depth z] m; reflection factor per
/// surface [left, right, floor, ceiling, front, back]; high-frequency
/// damping per reflection; diffuse share; listener position as fractions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    pub size: [f64; 3],
    pub reflect: [f64; 6],
    pub hf_hz: f64,
    pub scatter: f64,
    pub listener: Option<[f64; 3]>,
}

#[derive(Clone, Copy, Debug)]
pub struct Preset {
    pub key: &'static str,
    pub ir_key: Option<&'static str>,
    pub mix: f64,
    pub room: Option<Room>,
}

/// Groups of the preset list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Everyday,
    Studios,
    Halls,
    Special,
}

const fn room(size: [f64; 3], reflect: [f64; 6], hf_hz: f64, scatter: f64, listener: Option<[f64; 3]>) -> Option<Room> {
    Some(Room { size, reflect, hf_hz, scatter, listener })
}

pub const PRESETS: &[(Group, Preset)] = &[
    // Everyday rooms
    (Group::Everyday, Preset { key: "wohnzimmer", ir_key: Some("wohnzimmer"), mix: 0.22,
        room: room([5.0, 2.6, 6.0], [0.8, 0.8, 0.7, 0.9, 0.75, 0.8], 6000.0, 0.5, Some([0.45, 0.46, 0.55])) }),
    (Group::Everyday, Preset { key: "schlafzimmer", ir_key: None, mix: 0.2,
        room: room([3.4, 2.5, 3.5], [0.88, 0.88, 0.7, 0.95, 0.8, 0.88], 4500.0, 0.5, Some([0.5, 0.4, 0.6])) }),
    (Group::Everyday, Preset { key: "flur", ir_key: None, mix: 0.3,
        room: room([1.3, 2.5, 6.0], [0.95, 0.95, 0.95, 0.92, 0.8, 0.8], 9000.0, 0.15, Some([0.5, 0.64, 0.35])) }),
    (Group::Everyday, Preset { key: "badezimmer", ir_key: Some("badezimmer"), mix: 0.32,
        room: room([2.6, 2.5, 3.0], [0.95, 0.95, 0.95, 0.9, 0.95, 0.95], 12000.0, 0.2, None) }),
    (Group::Everyday, Preset { key: "kleinehalle", ir_key: None, mix: 0.3,
        room: room([15.0, 5.5, 27.0], [0.93, 0.93, 0.95, 0.85, 0.93, 0.93], 8000.0, 0.3, None) }),
    // large multi-court sports hall, the counterpart of the small one
    (Group::Everyday, Preset { key: "grossehalle", ir_key: Some("grossehalle"), mix: 0.36,
        room: room([34.0, 10.0, 48.0], [0.93, 0.93, 0.95, 0.9, 0.93, 0.93], 8000.0, 0.35, Some([0.45, 0.16, 0.45])) }),
    (Group::Everyday, Preset { key: "car", ir_key: None, mix: 0.2,
        room: room([1.45, 1.2, 2.0], [0.7, 0.7, 0.5, 0.35, 0.9, 0.5], 4000.0, 0.4, Some([0.3, 0.62, 0.55])) }),
    (Group::Everyday, Preset { key: "workshop", ir_key: None, mix: 0.35,
        room: room([9.0, 3.2, 12.0], [0.94, 0.94, 0.97, 0.92, 0.94, 0.94], 7000.0, 0.45, None) }),
    (Group::Everyday, Preset { key: "tiefgarage", ir_key: Some("tiefgarage"), mix: 0.4,
        room: room([33.0, 2.6, 40.0], [0.96, 0.96, 0.97, 0.96, 0.96, 0.96], 8000.0, 0.6, Some([0.45, 0.62, 0.5])) }),
    // Small rooms & studios
    (Group::Studios, Preset { key: "booth", ir_key: Some("booth"), mix: 0.12,
        room: room([1.3, 2.2, 1.6], [0.3, 0.3, 0.6, 0.3, 0.3, 0.3], 2500.0, 0.6, None) }),
    (Group::Studios, Preset { key: "binaural", ir_key: None, mix: 0.22,
        room: room([4.0, 2.6, 4.5], [0.85, 0.85, 0.75, 0.9, 0.85, 0.85], 6000.0, 0.45, None) }),
    (Group::Studios, Preset { key: "drumroom", ir_key: Some("drumroom"), mix: 0.3,
        room: room([4.5, 3.0, 5.5], [0.8, 0.8, 0.85, 0.75, 0.8, 0.8], 7000.0, 0.4, None) }),
    (Group::Studios, Preset { key: "wood", ir_key: Some("wood"), mix: 0.25,
        room: room([9.0, 4.5, 14.0], [0.82, 0.82, 0.82, 0.82, 0.82, 0.82], 6000.0, 0.4, None) }),
    (Group::Studios, Preset { key: "studio", ir_key: Some("studio"), mix: 0.22,
        room: room([6.5, 3.2, 8.0], [0.6, 0.6, 0.75, 0.55, 0.6, 0.6], 5000.0, 0.6, None) }),
    // Medium & large halls
    (Group::Halls, Preset { key: "club", ir_key: Some("club"), mix: 0.35,
        room: room([15.0, 4.5, 20.0], [0.7, 0.7, 0.85, 0.65, 0.7, 0.7], 5000.0, 0.45, None) }),
    (Group::Halls, Preset { key: "chamber", ir_key: None, mix: 0.32,
        room: room([3.5, 2.6, 6.5], [0.97, 0.97, 0.97, 0.97, 0.97, 0.97], 11000.0, 0.25, None) }),
    (Group::Halls, Preset { key: "hall", ir_key: None, mix: 0.38,
        room: room([19.1, 17.75, 48.8], [0.885, 0.885, 0.77, 0.885, 0.885, 0.885], 6000.0, 0.45, Some([0.45, 0.068, 0.4])) }),
    (Group::Halls, Preset { key: "philharmonic", ir_key: Some("philharmonic"), mix: 0.36,
        room: room([21.0, 19.0, 28.0], [0.85, 0.85, 0.7, 0.88, 0.85, 0.85], 6500.0, 0.5, Some([0.45, 0.063, 0.55])) }),
    (Group::Halls, Preset { key: "cathedral", ir_key: Some("cathedral"), mix: 0.42,
        room: room([22.0, 28.0, 65.0], [0.93, 0.93, 0.93, 0.9, 0.93, 0.93], 7000.0, 0.35, Some([0.45, 0.043, 0.45])) }),
    (Group::Halls, Preset { key: "tajmahal", ir_key: None, mix: 0.46,
        room: room([17.6, 30.0, 17.6], [0.97, 0.97, 0.97, 0.97, 0.97, 0.97], 9000.0, 0.2, None) }),
    (Group::Halls, Preset { key: "volkspark", ir_key: Some("volkspark"), mix: 0.4,
        room: room([190.0, 40.0, 230.0], [0.5, 0.5, 0.8, 0.0, 0.5, 0.5], 4000.0, 0.5, None) }),
    (Group::Halls, Preset { key: "cave", ir_key: None, mix: 0.4,
        room: room([50.0, 25.0, 60.0], [0.92, 0.92, 0.88, 0.93, 0.9, 0.9], 4500.0, 0.7, Some([0.45, 0.064, 0.5])) }),
    // Special & effects
    (Group::Special, Preset { key: "plate", ir_key: Some("plate"), mix: 0.32, room: None }),
    (Group::Special, Preset { key: "spring", ir_key: Some("spring"), mix: 0.28, room: None }),
    // computed, not recorded (data/make_metal_ir.py); short responses come out
    // of the normalization quieter, hence the larger share
    (Group::Special, Preset { key: "metal", ir_key: Some("metal"), mix: 2.4, room: None }),
    (Group::Special, Preset { key: "ambient", ir_key: Some("ambient"), mix: 0.45, room: None }),
    (Group::Special, Preset { key: "blackhole", ir_key: Some("blackhole"), mix: 0.48, room: None }),
];

/// Lowest late-reverb level (relative to the normalized recording, like an
/// effect preset's `mix`) for rooms whose physical calibration leaves
/// almost nothing: the open-air stadium is so large and absorbing that
/// diffuse-field theory makes its reverb ~25 dB quieter than the recording
/// it is named after ("Volkspark - Großes Delay"; user: "where is the
/// reverb?"). It keeps at least the level it had as a plain reverb effect.
pub fn late_level_floor(key: &str) -> Option<f64> {
    match key {
        "volkspark" => find(key).map(|p| p.mix),
        _ => None,
    }
}

pub fn find(key: &str) -> Option<&'static Preset> {
    PRESETS.iter().map(|(_, p)| p).find(|p| p.key == key)
}

/// Key of rooms made from a `CustomRoom`.
pub const CUSTOM_KEY: &str = "custom";

/// A room of the user's own: size, reverb time, brightness and diffusion.
/// It becomes a shoebox room whose wall reflection factors are set so that
/// the room decays with the wanted reverb time (Sabine); the late reverb is
/// synthesized from it like for the rooms without a recording.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CustomRoom {
    /// Width (left-right), length (front-back), height in metres.
    pub width: f64,
    pub length: f64,
    pub height: f64,
    /// Wanted reverb time RT60 (s).
    pub rt60: f64,
    /// High-frequency damping per reflection (Hz): low = dull, high = bright.
    pub hf_hz: f64,
    /// Diffuse share per reflection (0 = smooth walls, clear echoes).
    pub scatter: f64,
}

impl CustomRoom {
    pub fn room(&self) -> Room {
        let size = [self.width.max(1.0), self.height.max(1.0), self.length.max(1.0)];
        let base = Room {
            size,
            reflect: [0.9; 6],
            hf_hz: self.hf_hz.clamp(500.0, 20000.0),
            scatter: self.scatter.clamp(0.0, 1.0),
            listener: None,
        };
        crate::reverb::match_room_to_rt60(&base, self.rt60.max(0.05))
    }

    pub fn preset(&self) -> Preset {
        Preset { key: CUSTOM_KEY, ir_key: None, mix: 0.3, room: Some(self.room()) }
    }

    /// The reverb time the room really gets: walls reflect at most 99 %, so
    /// a small room cannot ring as long as a cathedral.
    pub fn effective_rt60(&self) -> f64 {
        crate::reverb::sabine_rt60(&self.room())
    }
}
