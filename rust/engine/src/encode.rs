//! Writing the mix: WAV (16 bit), MP3 (192 kbit/s, LAME) and OGG
//! Vorbis.

use crate::{report, AudioBuffer, Progress};
use std::io::Write;
use std::num::{NonZeroU32, NonZeroU8};

#[inline]
fn to_i16(v: f32) -> i16 {
    let s = (v as f64).clamp(-1.0, 1.0);
    // truncation towards zero
    (if s < 0.0 { s * 32768.0 } else { s * 32767.0 }) as i16
}

pub fn encode_wav(buffer: &AudioBuffer, progress: Option<Progress>) -> Vec<u8> {
    let num_channels = buffer.num_channels();
    let frames = buffer.len();
    let block_align = num_channels * 2;
    let data_size = frames * block_align;
    let mut out = Vec::with_capacity(44 + data_size);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_size) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(num_channels as u16).to_le_bytes());
    out.extend_from_slice(&buffer.sample_rate.to_le_bytes());
    out.extend_from_slice(&(buffer.sample_rate * block_align as u32).to_le_bytes());
    out.extend_from_slice(&(block_align as u16).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_size as u32).to_le_bytes());
    for i in 0..frames {
        for ch in &buffer.channels {
            out.extend_from_slice(&to_i16(ch[i]).to_le_bytes());
        }
        if i % (1 << 18) == 0 {
            report(progress, i as f64 / frames as f64);
        }
    }
    report(progress, 1.0);
    out
}

/// Multichannel WAV (WAVE_FORMAT_EXTENSIBLE, 24 bit) for loudspeakers and
/// Ambisonics; `channel_mask` 0 = no speaker assignment (Ambisonics).
pub fn encode_wav_multichannel(buffer: &AudioBuffer, channel_mask: u32, progress: Option<Progress>) -> Vec<u8> {
    let num_channels = buffer.num_channels();
    let frames = buffer.len();
    let block_align = num_channels * 3;
    let data_size = frames * block_align;
    let mut out = Vec::with_capacity(68 + data_size);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((60 + data_size) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&0xFFFEu16.to_le_bytes());
    out.extend_from_slice(&(num_channels as u16).to_le_bytes());
    out.extend_from_slice(&buffer.sample_rate.to_le_bytes());
    out.extend_from_slice(&(buffer.sample_rate * block_align as u32).to_le_bytes());
    out.extend_from_slice(&(block_align as u16).to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&22u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&channel_mask.to_le_bytes());
    // KSDATAFORMAT_SUBTYPE_PCM
    out.extend_from_slice(&[0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]);
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_size as u32).to_le_bytes());
    for i in 0..frames {
        for ch in &buffer.channels {
            let v = (ch[i] as f64).clamp(-1.0, 1.0);
            let s = (v * 8388607.0).round() as i32;
            out.extend_from_slice(&s.to_le_bytes()[..3]);
        }
        if i % (1 << 18) == 0 {
            report(progress, i as f64 / frames as f64);
        }
    }
    report(progress, 1.0);
    out
}

#[derive(Debug)]
pub struct EncodeError(pub String);
impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for EncodeError {}

pub fn encode_mp3(buffer: &AudioBuffer, progress: Option<Progress>) -> Result<Vec<u8>, EncodeError> {
    use mp3lame_encoder::{Bitrate, Builder, DualPcm, FlushNoGap, MonoPcm, Quality};
    let e = |m: &str| EncodeError(m.to_string());
    let num_channels = buffer.num_channels().min(2);
    let mut builder = Builder::new().ok_or_else(|| e("LAME could not be created"))?;
    builder.set_num_channels(num_channels as u8).map_err(|x| e(&x.to_string()))?;
    builder.set_sample_rate(buffer.sample_rate).map_err(|x| e(&x.to_string()))?;
    builder.set_brate(Bitrate::Kbps192).map_err(|x| e(&x.to_string()))?;
    builder.set_quality(Quality::Best).map_err(|x| e(&x.to_string()))?;
    let mut encoder = builder.build().map_err(|x| e(&x.to_string()))?;
    let left: Vec<i16> = buffer.channels[0].iter().map(|&v| to_i16(v)).collect();
    let right: Option<Vec<i16>> = (num_channels > 1).then(|| buffer.channels[1].iter().map(|&v| to_i16(v)).collect());
    let mut out = Vec::new();
    let block = 1152 * 32;
    let mut i = 0;
    while i < left.len() {
        let end = (i + block).min(left.len());
        out.reserve(mp3lame_encoder::max_required_buffer_size(end - i));
        match &right {
            Some(r) => encoder.encode_to_vec(DualPcm { left: &left[i..end], right: &r[i..end] }, &mut out),
            None => encoder.encode_to_vec(MonoPcm(&left[i..end]), &mut out),
        }
        .map_err(|x| e(&x.to_string()))?;
        i = end;
        report(progress, i as f64 / left.len() as f64);
    }
    out.reserve(7200);
    encoder.flush_to_vec::<FlushNoGap>(&mut out).map_err(|x| e(&x.to_string()))?;
    report(progress, 1.0);
    Ok(out)
}

pub fn encode_ogg(buffer: &AudioBuffer, progress: Option<Progress>) -> Result<Vec<u8>, EncodeError> {
    use vorbis_rs::{VorbisBitrateManagementStrategy, VorbisEncoderBuilder};
    let e = |m: String| EncodeError(m);
    let num_channels = buffer.num_channels().clamp(1, 2);
    let mut sink = Vec::new();
    {
        let mut builder = VorbisEncoderBuilder::new(
            NonZeroU32::new(buffer.sample_rate).ok_or_else(|| e("sample rate 0".into()))?,
            NonZeroU8::new(num_channels as u8).unwrap(),
            &mut sink,
        )
        .map_err(|x| e(x.to_string()))?;
        // Nominal rate 256 kbit/s.
        builder.bitrate_management_strategy(VorbisBitrateManagementStrategy::Vbr {
            target_bitrate: NonZeroU32::new(256_000).unwrap(),
        });
        let mut encoder = builder.build().map_err(|x| e(x.to_string()))?;
        let frames = buffer.len();
        let block = 4096;
        let mut i = 0;
        while i < frames {
            let end = (i + block).min(frames);
            let planes: Vec<&[f32]> = buffer.channels[..num_channels].iter().map(|c| &c[i..end]).collect();
            encoder.encode_audio_block(&planes).map_err(|x| e(x.to_string()))?;
            i = end;
            if (i / block) % 64 == 0 {
                report(progress, i as f64 / frames as f64);
            }
        }
        encoder.finish().map_err(|x| e(x.to_string()))?.flush().map_err(|x| e(x.to_string()))?;
    }
    report(progress, 1.0);
    Ok(sink)
}
