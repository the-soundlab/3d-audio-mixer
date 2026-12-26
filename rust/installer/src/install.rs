//! Installing and uninstalling, without user interface (the wizard, the
//! silent mode and the elevated helper process all use this).

use crate::i18n::Lang;
use crate::payload::{self, Payload};
use crate::system::{self, RegValue, APP_EXE, APP_NAME, SETTINGS_FILE, UNINSTALL_EXE, UNINSTALL_RECORD};
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug)]
pub struct Options {
    pub lang: Lang,
    pub portable: bool,
    pub dir: PathBuf,
    pub desktop: bool,
    pub start_menu: bool,
    pub profiles: bool,
}

/// What the uninstaller needs to know (uninstall.json in the program folder).
#[derive(Serialize, Deserialize, Debug, Default)]
pub struct Record {
    pub version: String,
    pub lang: String,
    pub files: Vec<String>,
}

pub enum Failure {
    Cancelled,
    /// The program is running from the target folder.
    InUse,
    /// Deleting needs administrator rights.
    NeedsAdmin,
    Damaged,
    Other(String),
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::InvalidData {
            Failure::Damaged
        } else {
            Failure::Other(e.to_string())
        }
    }
}

impl Failure {
    pub fn text(&self) -> String {
        match self {
            Failure::Cancelled => "cancelled".into(),
            Failure::InUse => "in use".into(),
            Failure::NeedsAdmin => "needs administrator rights".into(),
            Failure::Damaged => "damaged".into(),
            Failure::Other(s) => s.clone(),
        }
    }
}

fn native(rel: &str) -> PathBuf {
    rel.split('/').collect()
}

/// Part 1 (needs administrator rights for protected folders): unpacks the
/// program into `opts.dir`; installed: also Uninstall.exe and uninstall.json,
/// portable: the settings.json that makes it portable. Reports
/// (bytes done, bytes total, file name).
pub fn extract(
    payload: &Payload,
    opts: &Options,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64, u64, &str),
) -> Result<u64, Failure> {
    let dir = &opts.dir;
    let exe = dir.join(APP_EXE);
    if exe.is_file() && system::is_in_use(&exe) {
        return Err(Failure::InUse);
    }
    // a damaged setup file must not replace anything
    payload.verify()?;
    std::fs::create_dir_all(dir).map_err(|e| Failure::Other(format!("{}: {e}", dir.display())))?;
    let wanted = |e: &payload::Entry| opts.profiles || !payload::is_profile(e);
    let total: u64 = payload.index.files.iter().filter(|e| wanted(e)).map(|e| e.size).sum();
    let mut done = 0u64;
    let mut installed = Vec::new();
    let mut buf = vec![0u8; 1 << 20];
    payload.extract(|entry, data| {
        if !wanted(entry) {
            return Ok(());
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        progress(done, total, &entry.path);
        let target = dir.join(native(&entry.path));
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // write next to it, then replace: a file is either old or new
        let part = target.with_file_name(format!("{}.part", target.file_name().unwrap().to_string_lossy()));
        let mut out = std::fs::File::create(&part)?;
        loop {
            let n = data.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            done += n as u64;
            if cancel.load(Ordering::Relaxed) {
                drop(out);
                let _ = std::fs::remove_file(&part);
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            progress(done, total, &entry.path);
        }
        out.sync_all()?;
        drop(out);
        std::fs::rename(&part, &target).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", target.display())))?;
        installed.push(entry.path.clone());
        Ok(())
    })
    .map_err(|e| match e.kind() {
        io::ErrorKind::Interrupted => Failure::Cancelled,
        io::ErrorKind::InvalidData => Failure::Damaged,
        _ => Failure::Other(e.to_string()),
    })?;

    if opts.portable {
        // a settings.json next to the program = portable version
        let settings = dir.join(SETTINGS_FILE);
        if !settings.exists() {
            write_language(&settings, opts.lang)?;
        }
    } else {
        payload.copy_stub(&dir.join(UNINSTALL_EXE))?;
        installed.push(UNINSTALL_EXE.into());
        // files of an earlier installation that are still there (e.g. the
        // profiles when they were not chosen this time)
        for old in read_record(dir).map(|r| r.files).unwrap_or_default() {
            if !installed.contains(&old) && dir.join(native(&old)).is_file() {
                installed.push(old);
            }
        }
        let record = Record { version: payload.index.version.clone(), lang: opts.lang.code().into(), files: installed };
        std::fs::write(dir.join(UNINSTALL_RECORD), serde_json::to_string_pretty(&record).unwrap())?;
    }
    progress(total, total, "");
    Ok(total)
}

fn write_language(file: &Path, lang: Lang) -> io::Result<()> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(file, format!("{{\n  \"lang\": \"{}\"\n}}\n", lang.code()))
}

/// Part 2 (always as the user): settings language, shortcuts and the entry
/// under Settings > Apps.
pub fn finish(opts: &Options, version: &str, bytes: u64) -> Result<(), Failure> {
    let exe = opts.dir.join(APP_EXE);
    let mut desktop = String::new();
    let mut start_menu = String::new();
    if opts.desktop {
        if let Some(link) = system::desktop_link() {
            system::create_shortcut(&link, &exe, APP_NAME).map_err(Failure::Other)?;
            desktop = link.display().to_string();
        }
    }
    if opts.portable {
        return Ok(());
    }
    // the chosen language for a first installation (existing settings stay)
    if let Some(dir) = system::user_data_dir() {
        let settings = dir.join(SETTINGS_FILE);
        if !settings.exists() {
            write_language(&settings, opts.lang)?;
        }
    }
    if opts.start_menu {
        if let Some(link) = system::start_menu_link() {
            system::create_shortcut(&link, &exe, APP_NAME).map_err(Failure::Other)?;
            start_menu = link.display().to_string();
        }
    }
    let dir = opts.dir.display().to_string();
    let uninstaller = opts.dir.join(UNINSTALL_EXE).display().to_string();
    let values = [
        ("DisplayName", RegValue::Text(APP_NAME.into())),
        ("DisplayVersion", RegValue::Text(version.into())),
        ("InstallLocation", RegValue::Text(dir)),
        ("DisplayIcon", RegValue::Text(exe.display().to_string())),
        ("UninstallString", RegValue::Text(format!("\"{uninstaller}\""))),
        ("QuietUninstallString", RegValue::Text(format!("\"{uninstaller}\" --silent"))),
        ("NoModify", RegValue::Number(1)),
        ("NoRepair", RegValue::Number(1)),
        ("EstimatedSize", RegValue::Number((bytes / 1024).min(u32::MAX as u64) as u32)),
        ("Language", RegValue::Text(opts.lang.code().into())),
        ("DesktopShortcut", RegValue::Text(desktop)),
        ("StartMenuShortcut", RegValue::Text(start_menu)),
    ];
    system::write_uninstall_entry(&values).map_err(Failure::Other)
}

/// Whether `dir` looks like an installation of this program (or is empty).
pub fn is_empty_or_ours(dir: &Path) -> bool {
    match std::fs::read_dir(dir) {
        Err(_) => true,
        Ok(mut entries) => entries.next().is_none() || dir.join(APP_EXE).is_file(),
    }
}

pub fn read_record(dir: &Path) -> Option<Record> {
    serde_json::from_str(&std::fs::read_to_string(dir.join(UNINSTALL_RECORD)).ok()?).ok()
}

/// Deletes the installed files (not Uninstall.exe itself, which is running;
/// see `delete_uninstaller_later`).
pub fn remove_files(dir: &Path) -> Result<(), Failure> {
    let exe = dir.join(APP_EXE);
    if exe.is_file() && system::is_in_use(&exe) {
        return Err(Failure::InUse);
    }
    let record = read_record(dir).unwrap_or_default();
    let mut files = record.files;
    if files.is_empty() {
        files.push(APP_EXE.into());
    }
    files.push(UNINSTALL_RECORD.into());
    for rel in &files {
        if rel == UNINSTALL_EXE {
            continue;
        }
        let path = dir.join(native(rel));
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Err(Failure::NeedsAdmin),
            Err(e) => return Err(Failure::Other(format!("{}: {e}", path.display()))),
        }
    }
    // folders that are empty now (imported profiles of the portable version
    // or own files stay)
    let mut dirs: Vec<PathBuf> = files.iter().filter_map(|f| dir.join(native(f)).parent().map(Path::to_path_buf)).collect();
    dirs.sort();
    dirs.dedup();
    for d in dirs.iter().rev() {
        if d != dir {
            let _ = std::fs::remove_dir(d);
        }
    }
    Ok(())
}

/// Part of the uninstallation that runs as the user: shortcuts, Apps entry,
/// optionally the user's data, and deleting Uninstall.exe afterwards.
pub fn uninstall_user_part(dir: &Path, remove_user_data: bool) {
    for name in ["DesktopShortcut", "StartMenuShortcut"] {
        if let Some(link) = system::read_uninstall_value(name).filter(|s| !s.is_empty()) {
            let _ = std::fs::remove_file(link);
        }
    }
    // (also shortcuts whose entry is missing, if they are ours)
    for link in [system::desktop_link(), system::start_menu_link()].into_iter().flatten() {
        let _ = link_points_into(&link, dir).then(|| std::fs::remove_file(&link));
    }
    system::delete_uninstall_entry();
    if remove_user_data {
        if let Some(data) = system::user_data_dir() {
            let _ = std::fs::remove_dir_all(data);
        }
    }
}

/// Cheap check whether a .lnk file names a file in `dir` (the path is
/// stored as UTF-16 and as ANSI in the link).
fn link_points_into(link: &Path, dir: &Path) -> bool {
    let Ok(bytes) = std::fs::read(link) else { return false };
    let target = dir.join(APP_EXE).display().to_string().to_lowercase();
    let utf16: Vec<u8> = target.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    let lower: Vec<u8> = bytes.iter().map(|b| b.to_ascii_lowercase()).collect();
    lower.windows(utf16.len()).any(|w| w == utf16.as_slice()) || lower.windows(target.len()).any(|w| w == target.as_bytes())
}

/// Removes Uninstall.exe and the then empty folder after this program ended.
pub fn delete_uninstaller_later(dir: &Path) {
    system::delete_after_exit(&[dir.join(UNINSTALL_EXE)], &[dir.to_path_buf()]);
}
