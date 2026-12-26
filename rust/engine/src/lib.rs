//! Audio engine of the 3D Audio Mixer. Stored signals and filters are
//! `f32`, everything computed in between is `f64`; keep it that way, renders
//! are compared bit by bit. The Standard HRTF profile and the reverb
//! recordings are embedded (see `data`).

pub mod binaural;
pub mod convolver;
pub mod data;
pub mod decode;
pub mod encode;
pub mod fft;
pub mod headphone;
pub mod hrtf;
pub mod live;
pub mod loudness;
pub mod mix;
pub mod path;
pub mod presets;
pub mod profile;
pub mod reverb;
pub mod room;
pub mod speaker;
pub mod speakers;
pub mod tone;
pub mod virtualize;

/// All mixing happens at this rate.
pub const MIX_SAMPLE_RATE: u32 = 48000;

/// Planar audio buffer.
#[derive(Clone, Debug)]
pub struct AudioBuffer {
    pub sample_rate: u32,
    pub channels: Vec<Vec<f32>>,
}

impl AudioBuffer {
    pub fn new(num_channels: usize, length: usize, sample_rate: u32) -> Self {
        AudioBuffer { sample_rate, channels: vec![vec![0.0; length]; num_channels] }
    }
    pub fn len(&self) -> usize {
        self.channels.first().map_or(0, |c| c.len())
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn num_channels(&self) -> usize {
        self.channels.len()
    }
    pub fn duration(&self) -> f64 {
        self.len() as f64 / self.sample_rate as f64
    }
}

/// Rounds to whole numbers (halves round up, also for negative numbers).
#[inline]
pub fn round_half_up(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// Progress callback: fraction 0..1.
pub type Progress<'a> = &'a (dyn Fn(f64) + Sync);

pub(crate) fn report(progress: Option<Progress>, fraction: f64) {
    if let Some(p) = progress {
        p(fraction.clamp(0.0, 1.0));
    }
}
