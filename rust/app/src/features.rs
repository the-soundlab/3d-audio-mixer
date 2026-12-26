//! What the listening test compares HRTF profiles by (1.13.0): head size,
//! level difference between the ears, front/back and height cues, the
//! outer ear's notch and its median-plane signature
//! (engine::profile::ProfileFeatures). Measured once for Standard, the
//! bundled SADIE II profiles and every catalog profile
//! (data/hrtf-features.json, made by the engine example hrtf_features from
//! the catalog's SOFA files); other profiles are measured when needed.

use engine::profile::ProfileFeatures;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Features {
    pub itd_us: f64,
    pub ild_db: f64,
    pub front_back_db: f64,
    pub height_db: f64,
    pub notch_hz: f64,
    pub signature: Vec<f64>,
}

impl From<&ProfileFeatures> for Features {
    fn from(f: &ProfileFeatures) -> Features {
        Features {
            itd_us: f.traits.itd_us,
            ild_db: f.ild_db,
            front_back_db: f.traits.front_back_db,
            height_db: f.traits.height_db,
            notch_hz: f.notch_hz,
            signature: f.signature.clone(),
        }
    }
}

fn known() -> &'static HashMap<String, Features> {
    static KNOWN: OnceLock<HashMap<String, Features>> = OnceLock::new();
    KNOWN.get_or_init(|| serde_json::from_str(include_str!("../data/hrtf-features.json")).unwrap_or_default())
}

fn computed() -> &'static Mutex<HashMap<String, Features>> {
    static COMPUTED: OnceLock<Mutex<HashMap<String, Features>>> = OnceLock::new();
    COMPUTED.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The features of a profile, if known (measured once or in this session).
pub fn get(id: &str) -> Option<Features> {
    known().get(id).cloned().or_else(|| computed().lock().unwrap().get(id).cloned())
}

/// Keeps the features measured from a profile for this session.
pub fn remember(id: &str, f: Features) {
    computed().lock().unwrap().insert(id.to_string(), f);
}

/// How many profiles have measured features (catalog and bundled).
#[cfg(test)]
pub fn known_count() -> usize {
    known().len()
}

/// RMS difference of the median-plane signatures (dB).
pub fn ear_difference_db(a: &Features, b: &Features) -> f64 {
    let n = a.signature.len().min(b.signature.len());
    if n == 0 {
        return 0.0;
    }
    (a.signature.iter().zip(&b.signature).map(|(x, y)| (x - y).powi(2)).sum::<f64>() / n as f64).sqrt()
}

/// One unit of each part is a clearly audible difference: 40 us interaural
/// delay, 1.5 dB level difference, 1 dB front/back or height cue, 1/6
/// octave notch frequency, 1.5 dB RMS signature.
pub const ITD_UNIT_US: f64 = 40.0;
pub const ILD_UNIT_DB: f64 = 1.5;
pub const NOTCH_UNIT_OCTAVES: f64 = 1.0 / 6.0;
pub const EAR_UNIT_DB: f64 = 1.5;

/// Scaled distance between two profiles, with the head size, front/back and
/// height cue of `a` replaced by the given targets (the listening test's
/// ideal; the plain distance passes a's own values). A level difference or
/// notch of 0 = not measured (a profile known only by its traits): that
/// part counts as equal.
pub fn distance_to(a: &Features, itd_us: f64, front_back_db: f64, height_db: f64, b: &Features) -> f64 {
    let known = |x: f64, y: f64| x > 0.0 && y > 0.0;
    let parts = [
        (b.itd_us - itd_us) / ITD_UNIT_US,
        if known(a.ild_db, b.ild_db) { (b.ild_db - a.ild_db) / ILD_UNIT_DB } else { 0.0 },
        b.front_back_db - front_back_db,
        b.height_db - height_db,
        if known(a.notch_hz, b.notch_hz) { (b.notch_hz / a.notch_hz).log2() / NOTCH_UNIT_OCTAVES } else { 0.0 },
        ear_difference_db(a, b) / EAR_UNIT_DB,
    ];
    parts.iter().map(|p| p * p).sum::<f64>().sqrt()
}

pub fn distance(a: &Features, b: &Features) -> f64 {
    distance_to(a, a.itd_us, a.front_back_db, a.height_db, b)
}

/// The weighted mean of several profiles' features (notch frequency
/// geometric; level difference, notch and signature only of the profiles
/// where they are measured); None without any.
pub fn weighted_mean(items: &[(&Features, f64)]) -> Option<Features> {
    let total: f64 = items.iter().map(|(_, w)| w).sum();
    if items.is_empty() || total <= 0.0 {
        return None;
    }
    let mean = |f: &dyn Fn(&Features) -> f64| items.iter().map(|(x, w)| f(x) * w).sum::<f64>() / total;
    // the mean over the items where `has` holds (0 if none)
    let mean_of = |has: &dyn Fn(&Features) -> bool, f: &dyn Fn(&Features) -> f64| {
        let w: f64 = items.iter().filter(|(x, _)| has(x)).map(|(_, w)| w).sum();
        if w > 0.0 {
            items.iter().filter(|(x, _)| has(x)).map(|(x, wx)| f(x) * wx).sum::<f64>() / w
        } else {
            0.0
        }
    };
    let n = items.iter().map(|(x, _)| x.signature.len()).filter(|&n| n > 0).min().unwrap_or(0);
    let notch = mean_of(&|x| x.notch_hz > 0.0, &|x| x.notch_hz.ln());
    Some(Features {
        itd_us: mean(&|x| x.itd_us),
        ild_db: mean_of(&|x| x.ild_db > 0.0, &|x| x.ild_db),
        front_back_db: mean(&|x| x.front_back_db),
        height_db: mean(&|x| x.height_db),
        notch_hz: if notch > 0.0 { notch.exp() } else { 0.0 },
        signature: (0..n).map(|i| mean_of(&|x| x.signature.len() > i, &|x| x.signature[i])).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(itd: f64, notch: f64, sig: f64) -> Features {
        Features { itd_us: itd, ild_db: 10.0, front_back_db: 4.0, height_db: 3.0, notch_hz: notch, signature: vec![sig; 24] }
    }

    #[test]
    fn units_and_means() {
        let a = f(640.0, 8000.0, 0.0);
        assert!((distance(&a, &f(680.0, 8000.0, 0.0)) - 1.0).abs() < 1e-9);
        assert!((distance(&a, &f(640.0, 8000.0 * 2f64.powf(1.0 / 6.0), 0.0)) - 1.0).abs() < 1e-9);
        assert!((distance(&a, &f(640.0, 8000.0, 1.5)) - 1.0).abs() < 1e-9);
        assert_eq!(distance(&a, &a), 0.0);
        let m = weighted_mean(&[(&f(600.0, 6000.0, 0.0), 1.0), (&f(700.0, 12000.0, 2.0), 1.0)]).unwrap();
        assert!((m.itd_us - 650.0).abs() < 1e-9 && (m.notch_hz - (6000.0f64 * 12000.0).sqrt()).abs() < 1e-6);
        assert!((m.signature[0] - 1.0).abs() < 1e-9);
        // a profile known only by its traits: level difference, notch and
        // ear shape count as equal and don't pull the mean
        let traits_only = Features { ild_db: 0.0, notch_hz: 0.0, signature: Vec::new(), ..f(680.0, 0.0, 0.0) };
        assert!((distance(&a, &traits_only) - 1.0).abs() < 1e-9);
        let m = weighted_mean(&[(&a, 1.0), (&traits_only, 1.0)]).unwrap();
        assert!((m.itd_us - 660.0).abs() < 1e-9 && (m.notch_hz - 8000.0).abs() < 1e-6 && m.ild_db == 10.0 && m.signature.len() == 24);
    }

    /// Every bundled and catalog profile has measured features.
    #[test]
    fn features_for_every_shipped_profile() {
        assert!(get("standard").is_some());
        for e in crate::catalog::entries() {
            let f = get(&e.id).unwrap_or_else(|| panic!("no features for {}", e.id));
            assert_eq!(f.signature.len(), 24, "{}", e.id);
            assert!((300.0..1200.0).contains(&f.itd_us) && (4000.0..14000.0).contains(&f.notch_hz), "{}: {f:?}", e.id);
        }
        let bundled = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../profiles");
        for entry in std::fs::read_dir(bundled).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "m3dhrtf") {
                let id = path.file_stem().unwrap().to_string_lossy().to_string();
                assert!(get(&id).is_some(), "no features for {id}");
            }
        }
        assert!(known_count() >= 273 + 21);
    }
}
