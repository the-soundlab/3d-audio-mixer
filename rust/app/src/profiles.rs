//! Finding HRTF profiles: the built-in "Standard", the bundled ones in the
//! `profiles` folder next to the program (SADIE II) and imported ones in
//! %APPDATA%\3D Audio Mixer\profiles.

use engine::profile::{HrtfProfile, ProfileTraits, STANDARD_ID, STANDARD_TRAITS};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub path: Option<PathBuf>,
    pub traits: Option<ProfileTraits>,
    /// The profile has a measurement from straight above (since 1.10.0).
    pub zenith: bool,
}

pub const EXTENSION: &str = "m3dhrtf";

/// Folder of the bundled profiles: next to the program, or (when started
/// from the build folder) the nearest parent folder that has one.
fn bundled_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut dir = exe.parent()?.to_path_buf();
    for _ in 0..5 {
        let candidate = dir.join("profiles");
        if candidate.is_dir() {
            return Some(candidate);
        }
        dir = dir.parent()?.to_path_buf();
    }
    None
}

/// Imported profiles: %APPDATA%\3D Audio Mixer\profiles, or the profiles
/// folder next to the program in the portable version.
pub fn import_dir() -> Option<PathBuf> {
    if let Some(dir) = crate::settings::portable_dir() {
        return Some(dir.join("profiles"));
    }
    let base = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(base).join("3D Audio Mixer").join("profiles"))
}

/// Sort key that orders "h3" before "h10".
fn natural_key(s: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut num = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
        } else {
            if !num.is_empty() {
                out.push((std::mem::take(&mut text), num.parse().unwrap_or(0)));
                num.clear();
            }
            text.push(c.to_ascii_lowercase());
        }
    }
    out.push((text, num.parse().unwrap_or(0)));
    out
}

fn scan(dir: &Path) -> Vec<Entry> {
    let mut entries: Vec<Entry> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some(EXTENSION))
        .filter_map(|p| {
            let id = p.file_stem()?.to_string_lossy().to_string();
            let info = HrtfProfile::read_info(&p).ok()?;
            let name = if info.name.is_empty() { id.clone() } else { info.name };
            Some(Entry { id, name, path: Some(p), traits: info.traits, zenith: info.zenith })
        })
        .collect();
    entries.sort_by_key(|e| natural_key(&e.id));
    entries
}

pub fn discover() -> Vec<Entry> {
    let mut all = vec![Entry { id: STANDARD_ID.into(), name: "Standard".into(), path: None, traits: Some(STANDARD_TRAITS), zenith: false }];
    for dir in [bundled_dir(), import_dir()].into_iter().flatten() {
        for e in scan(&dir) {
            if !all.iter().any(|a| a.id == e.id) {
                all.push(e);
            }
        }
    }
    all
}

/// A free file name in the import folder for `stem`.
pub fn import_target(stem: &str) -> Option<(String, PathBuf)> {
    let dir = import_dir()?;
    let clean: String = stem.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    let base = format!("import-{}", clean.to_lowercase());
    let mut id = base.clone();
    let mut n = 2;
    while dir.join(format!("{id}.{EXTENSION}")).exists() {
        id = format!("{base}-{n}");
        n += 1;
    }
    let path = dir.join(format!("{id}.{EXTENSION}"));
    Some((id, path))
}
