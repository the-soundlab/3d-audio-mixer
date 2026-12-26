//! Playback of the finished mix (WASAPI via cpal). The stream is opened at
//! the mix rate of 48 kHz; Windows converts to the device's rate (e.g. the
//! 192 kHz of an audio interface) with its own high-quality resampler.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use engine::AudioBuffer;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

/// `MIXER3D_MUTE=1` (tests): playback runs as usual but outputs silence,
/// so automated tests don't sound over the user's screen reader.
fn muted() -> bool {
    static MUTED: OnceLock<bool> = OnceLock::new();
    *MUTED.get_or_init(|| std::env::var("MIXER3D_MUTE").is_ok_and(|v| v == "1"))
}

struct Shared {
    buffer: Arc<AudioBuffer>,
    position: AtomicUsize,
    playing: AtomicBool,
}

pub struct Player {
    shared: Arc<Shared>,
    stream: Option<cpal::Stream>,
}

impl Player {
    pub fn new(buffer: Arc<AudioBuffer>) -> Player {
        Player {
            shared: Arc::new(Shared { buffer, position: AtomicUsize::new(0), playing: AtomicBool::new(false) }),
            stream: None,
        }
    }

    fn ensure_stream(&mut self) -> Result<(), String> {
        if self.stream.is_some() {
            return Ok(());
        }
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or_else(|| "no audio output device".to_string())?;
        let config = cpal::StreamConfig {
            channels: 2,
            sample_rate: self.shared.buffer.sample_rate,
            buffer_size: cpal::BufferSize::Default,
        };
        let shared = self.shared.clone();
        let stream = device
            .build_output_stream(
                config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    let buffer = &shared.buffer;
                    let len = buffer.len();
                    let mut pos = shared.position.load(Ordering::Relaxed);
                    let playing = shared.playing.load(Ordering::Relaxed);
                    let gain = if muted() { 0.0 } else { 1.0 };
                    for frame in data.chunks_mut(2) {
                        if playing && pos < len {
                            let l = buffer.channels[0][pos];
                            let r = buffer.channels.get(1).map_or(l, |c| c[pos]);
                            frame[0] = l * gain;
                            if frame.len() > 1 {
                                frame[1] = r * gain;
                            }
                            pos += 1;
                        } else {
                            frame.fill(0.0);
                        }
                    }
                    if playing {
                        shared.position.store(pos, Ordering::Relaxed);
                        if pos >= len {
                            shared.playing.store(false, Ordering::Relaxed);
                        }
                    }
                },
                |_err| {},
                None,
            )
            .map_err(|e| e.to_string())?;
        self.stream = Some(stream);
        Ok(())
    }

    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
    }

    pub fn play(&mut self) -> Result<(), String> {
        self.ensure_stream()?;
        if self.shared.position.load(Ordering::Relaxed) >= self.shared.buffer.len() {
            self.shared.position.store(0, Ordering::Relaxed);
        }
        self.shared.playing.store(true, Ordering::Relaxed);
        if let Some(s) = &self.stream {
            s.play().map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn pause(&mut self) {
        self.shared.playing.store(false, Ordering::Relaxed);
        if let Some(s) = &self.stream {
            let _ = s.pause();
        }
    }

    pub fn stop(&mut self) {
        self.pause();
        self.shared.position.store(0, Ordering::Relaxed);
    }

    /// Moves the position by `seconds` (negative = back).
    pub fn seek_by(&mut self, seconds: f64) {
        let sr = self.shared.buffer.sample_rate as f64;
        let len = self.shared.buffer.len() as f64;
        let pos = self.shared.position.load(Ordering::Relaxed) as f64 + seconds * sr;
        self.shared.position.store(pos.clamp(0.0, len) as usize, Ordering::Relaxed);
    }

    /// Moves the position to `seconds` from the start (clamped to the mix).
    pub fn seek_to(&mut self, seconds: f64) {
        let sr = self.shared.buffer.sample_rate as f64;
        let len = self.shared.buffer.len() as f64;
        self.shared.position.store((seconds * sr).clamp(0.0, len) as usize, Ordering::Relaxed);
    }

    pub fn position_seconds(&self) -> f64 {
        self.shared.position.load(Ordering::Relaxed) as f64 / self.shared.buffer.sample_rate as f64
    }

    pub fn duration_seconds(&self) -> f64 {
        self.shared.buffer.duration()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.playing.store(false, Ordering::Relaxed);
    }
}

/// Real-time playback for recording a path live: the renderer computes
/// every audio block from the position the keys set just now.
pub struct LivePlayer {
    pub control: Arc<engine::live::LiveControl>,
    _stream: cpal::Stream,
}

impl LivePlayer {
    pub fn new(mut renderer: engine::live::LiveRenderer, control: Arc<engine::live::LiveControl>) -> Result<LivePlayer, String> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or_else(|| "no audio output device".to_string())?;
        let config = cpal::StreamConfig {
            channels: 2,
            sample_rate: renderer.sample_rate() as u32,
            buffer_size: cpal::BufferSize::Default,
        };
        let stream = device
            .build_output_stream(
                config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    renderer.fill(data);
                    if muted() {
                        data.fill(0.0);
                    }
                },
                |_err| {},
                None,
            )
            .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(LivePlayer { control, _stream: stream })
    }
}

impl Drop for LivePlayer {
    fn drop(&mut self) {
        self.control.playing.store(false, Ordering::Relaxed);
    }
}

/// Real-time playback of any renderer (e.g. the head-tracked Ambisonics
/// mix): `fill` writes interleaved stereo.
pub struct StreamPlayer {
    _stream: cpal::Stream,
}

impl StreamPlayer {
    pub fn new(sample_rate: u32, mut fill: impl FnMut(&mut [f32]) + Send + 'static) -> Result<StreamPlayer, String> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or_else(|| "no audio output device".to_string())?;
        let config = cpal::StreamConfig { channels: 2, sample_rate, buffer_size: cpal::BufferSize::Default };
        let stream = device
            .build_output_stream(
                config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    fill(data);
                    if muted() {
                        data.fill(0.0);
                    }
                },
                |_err| {},
                None,
            )
            .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(StreamPlayer { _stream: stream })
    }
}