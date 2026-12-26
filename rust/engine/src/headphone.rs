//! Headphone correction: minimum-phase FIR filters that remove a
//! headphone's own coloration (resonances in the 2-10 kHz range blur the
//! spectral cues for front/back and height). Filters from the AutoEq project
//! (MIT License, Jaakko Pasanen; measurements: HD 400 S by crinacle on a
//! GRAS 43AG-7, Liberty 5 by DHRME, Wave Pro by Regan Cipher; AutoEq's
//! default targets), see
//! rust/data/headphones/LICENSE-AutoEq.txt.

use crate::fft::{fft, C64};
use crate::reverb::fft_convolve_mono;
use crate::AudioBuffer;
use std::f64::consts::PI;
use std::sync::{Arc, OnceLock};

pub struct Headphone {
    pub key: &'static str,
    pub name: &'static str,
    wav: &'static [u8],
}

pub const HEADPHONES: [Headphone; 4] = [
    Headphone {
        key: "sennheiser-hd400s",
        name: "Sennheiser HD 400S",
        wav: include_bytes!("../../data/headphones/sennheiser-hd400s-48k.wav"),
    },
    // measurement DHRME, AutoEq in-ear target
    Headphone {
        key: "soundcore-liberty5",
        name: "Soundcore Liberty 5",
        wav: include_bytes!("../../data/headphones/soundcore-liberty5-48k.wav"),
    },
    // measurements Regan Cipher
    Headphone {
        key: "earfun-wavepro-ancoff",
        name: "EarFun Wave Pro (ANC aus / off)",
        wav: include_bytes!("../../data/headphones/earfun-wavepro-ancoff-48k.wav"),
    },
    Headphone {
        key: "earfun-wavepro-ancon",
        name: "EarFun Wave Pro (ANC an / on)",
        wav: include_bytes!("../../data/headphones/earfun-wavepro-ancon-48k.wav"),
    },
];

pub fn find(key: &str) -> Option<&'static Headphone> {
    HEADPHONES.iter().find(|h| h.key == key)
}

/// First channel of a 16-bit PCM WAV, trimmed after the response has
/// decayed (below -90 dB of its peak).
fn read_fir(wav: &[u8]) -> Vec<f32> {
    let channels = u16::from_le_bytes([wav[22], wav[23]]) as usize;
    let mut pos = 12;
    let mut data: &[u8] = &[];
    while pos + 8 <= wav.len() {
        let id = &wav[pos..pos + 4];
        let size = u32::from_le_bytes([wav[pos + 4], wav[pos + 5], wav[pos + 6], wav[pos + 7]]) as usize;
        if id == b"data" {
            data = &wav[pos + 8..(pos + 8 + size).min(wav.len())];
            break;
        }
        pos += 8 + size + (size & 1);
    }
    let fir: Vec<f32> = data
        .chunks_exact(2 * channels.max(1))
        .map(|frame| i16::from_le_bytes([frame[0], frame[1]]) as f32 / 32768.0)
        .collect();
    let peak = fir.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let last = fir.iter().rposition(|v| v.abs() > peak * 3e-5).unwrap_or(0);
    fir[..=last].to_vec()
}

impl Headphone {
    pub fn fir(&self) -> &'static [f32] {
        static CACHE: OnceLock<Vec<Vec<f32>>> = OnceLock::new();
        let all = CACHE.get_or_init(|| HEADPHONES.iter().map(|h| read_fir(h.wav)).collect());
        let index = HEADPHONES.iter().position(|h| h.key == self.key).unwrap_or(0);
        &all[index]
    }

    /// Filters every channel (same length; the loudness is set afterwards).
    pub fn apply(&self, buffer: &mut AudioBuffer) {
        let fir = self.fir();
        for ch in buffer.channels.iter_mut() {
            let filtered = fft_convolve_mono(ch, fir);
            let n = ch.len();
            ch.copy_from_slice(&filtered[..n]);
        }
    }
}

/// A headphone correction ready for the mix: a built-in one or an
/// imported AutoEq file (both as minimum-phase FIR at 48 kHz).
#[derive(Clone, Debug)]
pub struct Correction {
    pub name: String,
    pub fir: Arc<Vec<f32>>,
}

impl Correction {
    pub fn builtin(h: &'static Headphone) -> Correction {
        Correction { name: h.name.to_string(), fir: Arc::new(h.fir().to_vec()) }
    }

    pub fn from_spec(name: &str, spec: &EqSpec, sample_rate: u32) -> Correction {
        Correction { name: name.to_string(), fir: Arc::new(eq_fir(spec, sample_rate)) }
    }

    /// Filters every channel (same length; the loudness is set afterwards).
    pub fn apply(&self, buffer: &mut AudioBuffer) {
        for ch in buffer.channels.iter_mut() {
            let filtered = fft_convolve_mono(ch, &self.fir);
            let n = ch.len();
            ch.copy_from_slice(&filtered[..n]);
        }
    }
}

/// Filter types of an AutoEq / Equalizer APO parametric EQ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EqKind {
    Peak,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
}

impl EqKind {
    pub fn key(self) -> &'static str {
        match self {
            EqKind::Peak => "PK",
            EqKind::LowShelf => "LSC",
            EqKind::HighShelf => "HSC",
            EqKind::LowPass => "LP",
            EqKind::HighPass => "HP",
        }
    }
    pub fn from_key(key: &str) -> Option<EqKind> {
        match key.to_ascii_uppercase().as_str() {
            "PK" | "PEQ" | "MODAL" | "PEAK" => Some(EqKind::Peak),
            "LS" | "LSC" | "LSQ" | "LOWSHELF" => Some(EqKind::LowShelf),
            "HS" | "HSC" | "HSQ" | "HIGHSHELF" => Some(EqKind::HighShelf),
            "LP" | "LPQ" | "LOWPASS" => Some(EqKind::LowPass),
            "HP" | "HPQ" | "HIGHPASS" => Some(EqKind::HighPass),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EqFilter {
    pub kind: EqKind,
    pub fc: f64,
    pub gain_db: f64,
    pub q: f64,
}

/// An equalizer as in AutoEq's files: parametric filters and/or a graphic
/// EQ (frequency, dB) - both are applied if both are given.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EqSpec {
    pub filters: Vec<EqFilter>,
    pub graphic: Vec<(f64, f64)>,
}

fn number(token: &str) -> Option<f64> {
    token.trim().trim_end_matches(';').replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Reads an AutoEq "ParametricEQ.txt", "FixedBandEQ.txt" or "GraphicEQ.txt"
/// (also Equalizer APO configurations with the same lines). "Preamp" is
/// ignored: the mix sets its loudness afterwards anyway.
pub fn parse_autoeq(text: &str) -> Result<EqSpec, String> {
    let mut spec = EqSpec::default();
    let mut unknown = 0usize;
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("graphiceq:") {
            for pair in rest.split(';') {
                let mut it = pair.split_whitespace();
                if let (Some(f), Some(g)) = (it.next().and_then(number), it.next().and_then(number)) {
                    if f > 0.0 {
                        spec.graphic.push((f, g));
                    }
                }
            }
            continue;
        }
        if !lower.starts_with("filter") {
            continue;
        }
        let Some((_, rest)) = line.split_once(':') else { continue };
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        if tokens.first().is_some_and(|t| t.eq_ignore_ascii_case("off")) {
            continue;
        }
        let Some(kind) = tokens.get(1).and_then(|k| EqKind::from_key(k)) else {
            unknown += 1;
            continue;
        };
        let value_after = |name: &str| {
            tokens.iter().position(|t| t.eq_ignore_ascii_case(name)).and_then(|i| tokens.get(i + 1)).and_then(|v| number(v))
        };
        let Some(fc) = value_after("fc").filter(|f| *f > 0.0) else {
            unknown += 1;
            continue;
        };
        let gain_db = value_after("gain").unwrap_or(0.0);
        let q = match (value_after("q"), value_after("bw")) {
            (Some(q), _) if q > 0.0 => q,
            (_, Some(_)) => {
                // "BW Oct 1.0"
                let bw = tokens
                    .iter()
                    .position(|t| t.eq_ignore_ascii_case("oct"))
                    .and_then(|i| tokens.get(i + 1))
                    .and_then(|v| number(v))
                    .unwrap_or(1.0)
                    .max(0.01);
                2f64.powf(bw).sqrt() / (2f64.powf(bw) - 1.0)
            }
            _ => std::f64::consts::FRAC_1_SQRT_2,
        };
        spec.filters.push(EqFilter { kind, fc, gain_db, q });
    }
    spec.graphic.sort_by(|a, b| a.0.total_cmp(&b.0));
    if spec.filters.is_empty() && spec.graphic.is_empty() {
        return Err(if unknown > 0 {
            format!("{unknown} filter lines of an unknown type, no usable filter")
        } else {
            "no filters found (expected an AutoEq ParametricEQ.txt or GraphicEQ.txt)".to_string()
        });
    }
    Ok(spec)
}

/// Magnitude of one biquad (RBJ cookbook) at angular frequency w.
fn biquad_magnitude(f: &EqFilter, sample_rate: f64, w: f64) -> f64 {
    if f.fc >= sample_rate * 0.49 {
        return 1.0;
    }
    let a = 10f64.powf(f.gain_db / 40.0);
    let w0 = 2.0 * PI * f.fc / sample_rate;
    let (s, c) = (w0.sin(), w0.cos());
    let alpha = s / (2.0 * f.q.max(0.01));
    let sa = a.sqrt();
    let (b, d) = match f.kind {
        EqKind::Peak => ([1.0 + alpha * a, -2.0 * c, 1.0 - alpha * a], [1.0 + alpha / a, -2.0 * c, 1.0 - alpha / a]),
        EqKind::LowShelf => (
            [
                a * ((a + 1.0) - (a - 1.0) * c + 2.0 * sa * alpha),
                2.0 * a * ((a - 1.0) - (a + 1.0) * c),
                a * ((a + 1.0) - (a - 1.0) * c - 2.0 * sa * alpha),
            ],
            [(a + 1.0) + (a - 1.0) * c + 2.0 * sa * alpha, -2.0 * ((a - 1.0) + (a + 1.0) * c), (a + 1.0) + (a - 1.0) * c - 2.0 * sa * alpha],
        ),
        EqKind::HighShelf => (
            [
                a * ((a + 1.0) + (a - 1.0) * c + 2.0 * sa * alpha),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
                a * ((a + 1.0) + (a - 1.0) * c - 2.0 * sa * alpha),
            ],
            [(a + 1.0) - (a - 1.0) * c + 2.0 * sa * alpha, 2.0 * ((a - 1.0) - (a + 1.0) * c), (a + 1.0) - (a - 1.0) * c - 2.0 * sa * alpha],
        ),
        EqKind::LowPass => ([(1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0], [1.0 + alpha, -2.0 * c, 1.0 - alpha]),
        EqKind::HighPass => ([(1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0], [1.0 + alpha, -2.0 * c, 1.0 - alpha]),
    };
    let z = |k: [f64; 3]| {
        let re = k[0] + k[1] * w.cos() + k[2] * (2.0 * w).cos();
        let im = -k[1] * w.sin() - k[2] * (2.0 * w).sin();
        re.hypot(im)
    };
    z(b) / z(d).max(1e-30)
}

/// Gain of the graphic EQ at f (dB, linear between the points on a
/// logarithmic frequency axis, the end values beyond them).
pub(crate) fn graphic_db(points: &[(f64, f64)], f: f64) -> f64 {
    match points {
        [] => 0.0,
        [only] => only.1,
        _ => {
            if f <= points[0].0 {
                return points[0].1;
            }
            let last = points[points.len() - 1];
            if f >= last.0 {
                return last.1;
            }
            let i = points.partition_point(|p| p.0 <= f).max(1) - 1;
            let (a, b) = (points[i], points[i + 1]);
            let u = (f.ln() - a.0.ln()) / (b.0.ln() - a.0.ln()).max(1e-12);
            a.1 + (b.1 - a.1) * u
        }
    }
}

/// Magnitude response of the whole EQ at frequency f (Hz).
pub fn eq_magnitude(spec: &EqSpec, sample_rate: f64, f: f64) -> f64 {
    let w = 2.0 * PI * f / sample_rate;
    let mut m = 10f64.powf(graphic_db(&spec.graphic, f) / 20.0);
    for filter in &spec.filters {
        m *= biquad_magnitude(filter, sample_rate, w);
    }
    m
}

/// Minimum-phase FIR of the EQ (real cepstrum), normalized to 0 dB at
/// 1 kHz, trimmed once it has decayed below -90 dB.
pub fn eq_fir(spec: &EqSpec, sample_rate: u32) -> Vec<f32> {
    let sr = sample_rate as f64;
    let n = 1usize << 15;
    let reference = eq_magnitude(spec, sr, 1000.0).max(1e-9);
    let mut s = vec![C64::new(0.0, 0.0); n];
    for k in 0..=n / 2 {
        let f = (k as f64 * sr / n as f64).max(sr / n as f64 * 0.5);
        let m = (eq_magnitude(spec, sr, f) / reference).clamp(1e-5, 1e5);
        s[k] = C64::new(m.ln(), 0.0);
        if k > 0 && k < n / 2 {
            s[n - k] = s[k];
        }
    }
    // cepstrum, folded onto positive quefrencies = minimum phase
    fft(&mut s, true);
    for c in s.iter_mut() {
        *c = C64::new(c.re / n as f64, 0.0);
    }
    for c in s.iter_mut().take(n / 2).skip(1) {
        c.re *= 2.0;
    }
    for c in s.iter_mut().skip(n / 2 + 1) {
        c.re = 0.0;
    }
    fft(&mut s, false);
    for c in s.iter_mut() {
        let magnitude = c.re.exp();
        *c = C64::new(magnitude * c.im.cos(), magnitude * c.im.sin());
    }
    fft(&mut s, true);
    let h: Vec<f32> = s.iter().take(n / 2).map(|c| (c.re / n as f64) as f32).collect();
    let peak = h.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let last = h.iter().rposition(|v| v.abs() > peak * 3e-5).unwrap_or(0);
    // short fade-out over the last 5 % (no step at the cut)
    let mut fir = h[..=last].to_vec();
    let fade = (fir.len() / 20).max(1);
    let len = fir.len();
    for (i, v) in fir.iter_mut().enumerate().skip(len.saturating_sub(fade)) {
        let x = (len - i) as f64 / fade as f64;
        *v = (*v as f64 * (0.5 - 0.5 * (PI * x).cos())) as f32;
    }
    fir
}

#[cfg(test)]
mod tests {
    use super::*;

    const HD650: &str = "Preamp: -6.1 dB\nFilter 1: ON LSC Fc 105 Hz Gain 6.4 dB Q 0.70\nFilter 2: ON PK Fc 8800 Hz Gain 5.1 dB Q 1.42\n\
        Filter 3: ON PK Fc 118 Hz Gain -3.1 dB Q 0.50\nFilter 6: ON HSC Fc 10000 Hz Gain -2.1 dB Q 0.70\nFilter 7: OFF PK Fc 1227 Hz Gain -1.2 dB Q 2.53\n";

    #[test]
    fn parses_autoeq_parametric() {
        let spec = parse_autoeq(HD650).unwrap();
        assert_eq!(spec.filters.len(), 4);
        assert_eq!(spec.filters[0], EqFilter { kind: EqKind::LowShelf, fc: 105.0, gain_db: 6.4, q: 0.70 });
        assert_eq!(spec.filters[3].kind, EqKind::HighShelf);
        assert!(parse_autoeq("hello").is_err());
    }

    #[test]
    fn parses_autoeq_graphic() {
        let spec = parse_autoeq("GraphicEQ: 20 -0.2; 1000 0; 5000 6.0; 20000 -3").unwrap();
        assert_eq!(spec.graphic.len(), 4);
        assert!((graphic_db(&spec.graphic, 5000.0) - 6.0).abs() < 1e-9);
        assert!((graphic_db(&spec.graphic, 10.0) + 0.2).abs() < 1e-9);
    }

    /// The FIR has the magnitude of the filters (within 0.5 dB).
    #[test]
    fn fir_matches_the_eq() {
        let spec = parse_autoeq(HD650).unwrap();
        let fir = eq_fir(&spec, 48000);
        let reference = eq_magnitude(&spec, 48000.0, 1000.0);
        for f in [50.0, 105.0, 500.0, 3000.0, 8800.0, 15000.0] {
            let w = 2.0 * PI * f / 48000.0;
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (i, &h) in fir.iter().enumerate() {
                re += h as f64 * (w * i as f64).cos();
                im -= h as f64 * (w * i as f64).sin();
            }
            let got = 20.0 * re.hypot(im).log10();
            let want = 20.0 * (eq_magnitude(&spec, 48000.0, f) / reference).log10();
            assert!((got - want).abs() < 0.5, "{f} Hz: got {got:.2} dB, want {want:.2} dB");
        }
    }
}