//! Reading audio files (WAV, MP3, OGG/Vorbis, FLAC, M4A/AAC/ALAC, AIFF,
//! CAF, WebM/MKV) and converting them to the mix rate of 48 kHz.

use crate::{AudioBuffer, MIX_SAMPLE_RATE};
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Fft, FixedSync, Resampler, WindowFunction};
use std::fs::File;
use std::path::Path;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;

#[derive(Debug)]
pub struct DecodeError(pub String);

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for DecodeError {}

fn err<E: std::fmt::Display>(e: E) -> DecodeError {
    DecodeError(e.to_string())
}

/// Decodes a file completely (planar f32, original sample rate).
pub fn decode_file_native(path: &Path) -> Result<AudioBuffer, DecodeError> {
    let file = File::open(path).map_err(err)?;
    let mss = MediaSourceStream::new(Box::new(file), MediaSourceStreamOptions::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(err)?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| DecodeError("no audio track".into()))?;
    let track_id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or_else(|| DecodeError("no audio codec parameters".into()))?
        .clone();
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(err)?;
    let mut channels: Vec<Vec<f32>> = Vec::new();
    let mut sample_rate = params.sample_rate.unwrap_or(0);
    let mut interleaved: Vec<f32> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(SymError::ResetRequired) => break,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(err(e)),
        };
        if packet.track_id != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymError::DecodeError(_)) => continue, // skip a damaged packet
            Err(e) => return Err(err(e)),
        };
        let spec = decoded.spec();
        let n = spec.channels().count().max(1);
        if sample_rate == 0 {
            sample_rate = spec.rate();
        }
        if channels.is_empty() {
            channels = vec![Vec::new(); n];
        }
        decoded.copy_to_vec_interleaved(&mut interleaved);
        for (i, v) in interleaved.iter().enumerate() {
            if let Some(ch) = channels.get_mut(i % n) {
                ch.push(*v);
            }
        }
    }
    if channels.is_empty() || channels[0].is_empty() || sample_rate == 0 {
        return Err(DecodeError("no audio data".into()));
    }
    Ok(AudioBuffer { sample_rate, channels })
}

/// Converts to `rate` with rubato's FFT resampler (high quality).
pub fn resample(buffer: &AudioBuffer, rate: u32) -> Result<AudioBuffer, DecodeError> {
    if buffer.sample_rate == rate {
        return Ok(buffer.clone());
    }
    let channels = buffer.num_channels();
    let frames = buffer.len();
    let mut resampler = Fft::<f32>::new_custom(
        buffer.sample_rate as usize,
        rate as usize,
        1024,
        1,
        channels,
        WindowFunction::BlackmanHarris2,
        FixedSync::Both,
    )
    .map_err(err)?;
    let input = SequentialSliceOfVecs::new(&buffer.channels, channels, frames).map_err(err)?;
    let out_len = resampler.process_all_needed_output_len(frames);
    let mut out = vec![vec![0.0f32; out_len]; channels];
    let (_, written) = {
        let mut output = SequentialSliceOfVecs::new_mut(&mut out, channels, out_len).map_err(err)?;
        resampler.process_all_into_buffer(&input, &mut output, frames, None).map_err(err)?
    };
    for ch in out.iter_mut() {
        ch.truncate(written);
    }
    Ok(AudioBuffer { sample_rate: rate, channels: out })
}

/// Decodes a file and converts it to 48 kHz.
pub fn decode_file(path: &Path) -> Result<AudioBuffer, DecodeError> {
    resample(&decode_file_native(path)?, MIX_SAMPLE_RATE)
}
