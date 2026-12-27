//! Embedded data (sources: `rust/data/README.md`):
//!  - hrtf_rings.bin: the Standard HRTF profile, taken from the Web Audio
//!    API: impulse responses for 192 directions on the rings -45, -30, ...,
//!    +45deg at 48 kHz; they are exactly 0 after 768 samples, so only those
//!    are stored (padded back to 2048 here).
//!  - bus_hrirs.bin: the same for the 18 virtual reflection directions.
//!  - ir/*.bin: the reverb responses at 48 kHz (u32 channels, u32 length, then planar f32).

use crate::hrtf::{HRIR_CAPTURE_LENGTH, HRIR_DIRECTIONS};
use crate::AudioBuffer;

const STORED: usize = 768;
pub const RING_ELEVATIONS: [i32; 7] = [-45, -30, -15, 0, 15, 30, 45];

/// One direction: [left ear, right ear].
pub type Pair = [Vec<f32>; 2];

static RINGS: &[u8] = include_bytes!("../../data/hrtf_rings.bin");
static BUS: &[u8] = include_bytes!("../../data/bus_hrirs.bin");

fn f32_at(bytes: &[u8], index: usize) -> f32 {
    let o = index * 4;
    f32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]])
}

fn unpack_pairs(bytes: &[u8], first: usize, count: usize) -> Vec<Pair> {
    (0..count)
        .map(|d| {
            let read = |ear: usize| {
                let mut h = vec![0.0f32; HRIR_CAPTURE_LENGTH];
                let base = first + (d * 2 + ear) * STORED;
                for (i, v) in h.iter_mut().take(STORED).enumerate() {
                    *v = f32_at(bytes, base + i);
                }
                h
            };
            [read(0), read(1)]
        })
        .collect()
}

/// The 192 directions of one ring.
pub fn ring(elevation_deg: i32) -> Vec<Pair> {
    let index = RING_ELEVATIONS
        .iter()
        .position(|&e| e == elevation_deg)
        .unwrap_or_else(|| panic!("no HRTF ring at {elevation_deg} deg"));
    unpack_pairs(RINGS, index * HRIR_DIRECTIONS * 2 * STORED, HRIR_DIRECTIONS)
}

/// The 18 virtual reflection directions.
pub fn bus_raw() -> Vec<Pair> {
    unpack_pairs(BUS, 0, BUS.len() / 4 / (2 * STORED))
}

macro_rules! irs {
    ($($key:literal),* $(,)?) => {
        fn ir_bytes(key: &str) -> Option<&'static [u8]> {
            match key {
                $($key => Some(include_bytes!(concat!("../../data/ir/", $key, ".bin"))),)*
                _ => None,
            }
        }
    };
}
irs!(
    "wohnzimmer", "badezimmer", "grossehalle", "tiefgarage", "booth", "drumroom", "wood", "studio", "club",
    "philharmonic", "cathedral", "volkspark", "plate", "spring", "metal", "ambient", "blackhole",
);

/// The decoded reverb recording (48 kHz).
pub fn ir(key: &str) -> Option<AudioBuffer> {
    let bytes = ir_bytes(key)?;
    let channels = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
    let length = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize;
    let mut buffer = AudioBuffer::new(channels, length, crate::MIX_SAMPLE_RATE);
    for (ch, data) in buffer.channels.iter_mut().enumerate() {
        for (i, v) in data.iter_mut().enumerate() {
            *v = f32_at(bytes, 2 + ch * length + i);
        }
    }
    Some(buffer)
}
