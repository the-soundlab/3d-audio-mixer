//! SWITCHED OFF since 1.13.1 (user decision: no update address exists): only
//! built with the Cargo feature "update"; without it there is no menu item,
//! no check at start, no settings key and no network access. Its texts were
//! taken out of the language files and are kept in update-texts.txt, with the
//! steps for switching it on again.
//!
//! Optional update check. The address of a small JSON file is set in the
//! settings ("update_url", or built in with MIXER3D_UPDATE_URL at build
//! time):
//!
//! ```json
//! {"version": "1.3.0", "installer": "3d-audio-mixer-installer.exe",
//!  "sha256": "…", "notes": {"de": "…", "en": "…"}}
//! ```
//!
//! "installer" may be relative to the JSON file. Nothing is sent but the
//! request itself (User-Agent "3D-Audio-Mixer/<version>"). A newer version
//! is offered; after a yes the setup is downloaded, its SHA-256 checked,
//! and it is started while the program closes.

use super::*;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::Read;

/// Largest setup accepted.
const MAX_INSTALLER: u64 = 256 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize)]
pub struct Release {
    pub version: String,
    pub installer: String,
    pub sha256: String,
    #[serde(default)]
    pub notes: HashMap<String, String>,
}

/// Result of a running check: Ok(None) = no newer version.
pub type CheckHandle = Arc<Mutex<Option<Result<Option<Release>, String>>>>;

/// The manifest's address: the settings, else the one built in.
pub fn manifest_url(s: &Settings) -> String {
    if !s.update_url.is_empty() {
        return s.update_url.clone();
    }
    option_env!("MIXER3D_UPDATE_URL").unwrap_or("").to_string()
}

/// "1.10.2" > "1.9" (missing parts count as 0, text after a '-' is ignored).
pub fn newer(candidate: &str, current: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.trim()
            .trim_start_matches(['v', 'V'])
            .split('-')
            .next()
            .unwrap_or("")
            .split('.')
            .map(|p| p.trim().parse().unwrap_or(0))
            .collect()
    };
    let (a, b) = (parse(candidate), parse(current));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

/// Only https (http just for this computer, for tests).
fn allowed(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://127.0.0.1") || lower.starts_with("http://localhost")
}

/// `link` relative to the manifest's folder (unless it is absolute).
pub fn resolve(base: &str, link: &str) -> String {
    if link.contains("://") {
        return link.to_string();
    }
    let folder = match base.rfind('/') {
        Some(i) => &base[..=i],
        None => base,
    };
    format!("{folder}{}", link.trim_start_matches("./"))
}

fn agent() -> String {
    format!("3D-Audio-Mixer/{}", env!("CARGO_PKG_VERSION"))
}

fn fetch_release(url: &str) -> Result<Option<Release>, String> {
    if !allowed(url) {
        return Err(format!("{url}: only https addresses are allowed"));
    }
    let response =
        ureq::get(url).set("User-Agent", &agent()).timeout(Duration::from_secs(20)).call().map_err(|e| e.to_string())?;
    let mut text = String::new();
    response.into_reader().take(1 << 20).read_to_string(&mut text).map_err(|e| e.to_string())?;
    let mut release: Release = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    release.installer = resolve(url, &release.installer);
    let hash_ok = release.sha256.len() == 64 && release.sha256.chars().all(|c| c.is_ascii_hexdigit());
    if !hash_ok {
        return Err("sha256 missing or invalid".into());
    }
    Ok(newer(&release.version, env!("CARGO_PKG_VERSION")).then_some(release))
}

fn start(app: &App, by_user: bool) {
    let url = manifest_url(&app.s.borrow().settings);
    if app.s.borrow().update_check.is_some() {
        return;
    }
    let handle: CheckHandle = Arc::new(Mutex::new(None));
    app.s.borrow_mut().update_check = Some((by_user, handle.clone()));
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(|| fetch_release(&url)).unwrap_or_else(|_| Err("crashed".into()));
        *handle.lock().unwrap() = Some(result);
    });
}

/// At program start (and when switched on): quietly, only if wanted.
pub(super) fn check_at_start(app: &App) {
    let (on, url) = {
        let s = app.s.borrow();
        (s.settings.update_check, manifest_url(&s.settings))
    };
    if on && !url.is_empty() {
        start(app, false);
    }
}

/// Help → "Nach Updates suchen".
pub(super) fn check_now(app: &App) {
    let (lang, url) = {
        let s = app.s.borrow();
        (s.lang, manifest_url(&s.settings))
    };
    if url.is_empty() {
        message(&app.w.frame, t(lang, "update-no-url"), t(lang, "app-title"), false);
        return;
    }
    if app.s.borrow().job.is_none() {
        app.w.lbl_progress.set_label(t(lang, "update-checking"));
    }
    start(app, true);
}

/// Called by the main poll: a finished check (waits while a job runs).
pub(super) fn poll(app: &App) {
    let result = {
        let Ok(mut s) = app.s.try_borrow_mut() else {
            return;
        };
        if s.job.is_some() {
            return;
        }
        let Some((by_user, handle)) = s.update_check.as_ref() else {
            return;
        };
        let by_user = *by_user;
        let Some(result) = handle.lock().unwrap().take() else {
            return;
        };
        s.update_check = None;
        (by_user, result)
    };
    let lang = app.s.borrow().lang;
    let (by_user, result) = result;
    if by_user {
        app.w.lbl_progress.set_label("");
    }
    match result {
        Ok(Some(release)) => offer(app, release),
        Ok(None) if by_user => message(
            &app.w.frame,
            &tf(lang, "update-none", &[("version", env!("CARGO_PKG_VERSION").to_string())]),
            t(lang, "app-title"),
            false,
        ),
        Err(e) if by_user => message(&app.w.frame, &tf(lang, "update-error", &[("error", e)]), t(lang, "error-title"), true),
        _ => {}
    }
}

fn offer(app: &App, release: Release) {
    let lang = app.s.borrow().lang;
    let notes = release
        .notes
        .get(lang.code())
        .or_else(|| release.notes.get("en"))
        .or_else(|| release.notes.values().next())
        .cloned()
        .unwrap_or_default();
    let mut question =
        tf(lang, "update-available", &[("version", release.version.clone()), ("current", env!("CARGO_PKG_VERSION").to_string())]);
    if !notes.trim().is_empty() {
        question = format!("{question}\n\n{}", notes.trim());
    }
    question.push_str("\n\n");
    question.push_str(t(lang, "update-question"));
    if !confirm(app, &app.w.frame, &question) {
        return;
    }
    if app.s.borrow().job.is_some() {
        return;
    }
    app.w.lbl_progress.set_label(&tf(lang, "update-downloading", &[("version", release.version.clone())]));
    let shared = start_job(app, JobKind::UpdateDownload);
    std::thread::spawn(move || {
        crate::lower_thread_priority();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| download(&release, &shared)));
        let result = match outcome {
            Ok(Ok(path)) => JobResult::UpdateReady(path),
            Ok(Err(e)) => JobResult::Failed(e),
            Err(_) => JobResult::Failed("download crashed".into()),
        };
        *shared.result.lock().unwrap() = Some(result);
    });
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn download(release: &Release, shared: &JobShared) -> Result<PathBuf, String> {
    if !allowed(&release.installer) {
        return Err(format!("{}: only https addresses are allowed", release.installer));
    }
    let response = ureq::get(&release.installer)
        .set("User-Agent", &agent())
        .timeout(Duration::from_secs(600))
        .call()
        .map_err(|e| e.to_string())?;
    let total: Option<u64> = response.header("Content-Length").and_then(|v| v.parse().ok());
    let mut reader = response.into_reader().take(MAX_INSTALLER);
    let mut bytes = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        if let Some(total) = total.filter(|t| *t > 0) {
            *shared.progress.lock().unwrap() = (Stage::Preparing, (bytes.len() as f64 / total as f64).min(1.0));
        }
    }
    if sha256_hex(&bytes) != release.sha256.to_ascii_lowercase() {
        return Err(t(Lang::system(), "update-bad-file").to_string());
    }
    let dir = std::env::temp_dir().join("3D Audio Mixer update");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let clean: String = release.version.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-').collect();
    let path = dir.join(format!("3d-audio-mixer-installer-{clean}.exe"));
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

/// The setup is ready: start it and close the program (the setup can't
/// replace a running program).
pub(super) fn run_installer(app: &App, path: PathBuf) {
    let lang = app.s.borrow().lang;
    if !confirm(app, &app.w.frame, t(lang, "update-ready")) {
        return;
    }
    let mut command = std::process::Command::new(&path);
    // the wizard suggests this copy's language, kind and folder
    command.arg("--lang").arg(lang.code());
    if let Some(dir) = crate::settings::portable_dir() {
        command.arg("--mode").arg("portable").arg("--dir").arg(dir);
    } else if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        command.arg("--dir").arg(dir);
    }
    match command.spawn() {
        Ok(_) => {
            app.w.frame.close(false);
        }
        Err(e) => message(&app.w.frame, &tf(lang, "update-error", &[("error", e.to_string())]), t(lang, "error-title"), true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_addresses() {
        assert!(newer("1.2.1", "1.2.0"));
        assert!(newer("1.10", "1.9.9"));
        assert!(newer("v2.0.0", "1.99.0"));
        assert!(!newer("1.2.0", "1.2.0"));
        assert!(!newer("1.2", "1.2.0"));
        assert!(!newer("1.1.9", "1.2.0"));
        assert!(!newer("1.2.0-beta", "1.2.0"));
        assert_eq!(resolve("https://example.org/mixer/update.json", "setup.exe"), "https://example.org/mixer/setup.exe");
        assert_eq!(resolve("https://example.org/u.json", "https://cdn.example.org/s.exe"), "https://cdn.example.org/s.exe");
        assert!(allowed("https://example.org/u.json"));
        assert!(allowed("http://127.0.0.1:8000/u.json"));
        assert!(!allowed("http://example.org/u.json"));
        assert!(!allowed("file:///C:/u.json"));
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
