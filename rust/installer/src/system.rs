//! Windows specifics: folders, shortcuts, the "Apps" (uninstall) entry,
//! administrator rights, deleting the uninstaller after it ran.
//!
//! Test mode: with MIXER3D_INSTALLER_TEST=<folder> nothing outside that
//! folder is touched - desktop, start menu, %APPDATA% and %LOCALAPPDATA% are
//! subfolders of it, the registry entry is <folder>\registry.json and
//! "start the program now" only writes <folder>\started.txt.
//! MIXER3D_INSTALLER_TEST_REGKEY=<name> additionally tests the real registry
//! code on HKCU\Software\<name>.

use serde_json::{Map, Value};
use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
use windows::Win32::UI::Shell::{
    IShellLinkW, SHGetKnownFolderPath, ShellExecuteExW, ShellLink, FOLDERID_Desktop, FOLDERID_LocalAppData,
    FOLDERID_Programs, FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
    SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

pub const APP_NAME: &str = "3D Audio Mixer";
pub const APP_EXE: &str = "3D-Audio-Mixer.exe";
pub const UNINSTALL_EXE: &str = "Uninstall.exe";
pub const UNINSTALL_RECORD: &str = "uninstall.json";
pub const SETTINGS_FILE: &str = "settings.json";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\3D Audio Mixer";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn test_dir() -> Option<PathBuf> {
    std::env::var_os("MIXER3D_INSTALLER_TEST").filter(|v| !v.is_empty()).map(PathBuf::from)
}

pub fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

#[derive(Clone, Copy)]
pub enum Folder {
    Desktop,
    StartMenuPrograms,
    LocalAppData,
    RoamingAppData,
}

/// A user folder (the real one - Desktop may be in OneDrive - or the test
/// folder's stand-in).
pub fn known_folder(folder: Folder) -> Option<PathBuf> {
    if let Some(test) = test_dir() {
        let sub = match folder {
            Folder::Desktop => "Desktop",
            Folder::StartMenuPrograms => "StartMenu",
            Folder::LocalAppData => "LocalAppData",
            Folder::RoamingAppData => "AppData",
        };
        return Some(test.join(sub));
    }
    let id = match folder {
        Folder::Desktop => FOLDERID_Desktop,
        Folder::StartMenuPrograms => FOLDERID_Programs,
        Folder::LocalAppData => FOLDERID_LocalAppData,
        Folder::RoamingAppData => FOLDERID_RoamingAppData,
    };
    unsafe {
        let p = SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None).ok()?;
        let path = p.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(p.0 as *const _));
        path
    }
}

pub fn default_install_dir() -> PathBuf {
    known_folder(Folder::LocalAppData)
        .unwrap_or_else(|| PathBuf::from(r"C:\Programs"))
        .join("Programs")
        .join(APP_NAME)
}

/// Portable: a folder next to the setup file (on a USB stick: on the stick).
pub fn default_portable_dir() -> PathBuf {
    if let Some(test) = test_dir() {
        return test.join("Portable").join(APP_NAME);
    }
    let here = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
    here.or_else(|| known_folder(Folder::Desktop)).unwrap_or_else(|| PathBuf::from(r"C:\")).join(APP_NAME)
}

/// %APPDATA%\3D Audio Mixer (settings, own presets, imported profiles).
pub fn user_data_dir() -> Option<PathBuf> {
    known_folder(Folder::RoamingAppData).map(|d| d.join(APP_NAME))
}

pub fn desktop_link() -> Option<PathBuf> {
    known_folder(Folder::Desktop).map(|d| d.join(format!("{APP_NAME}.lnk")))
}

pub fn start_menu_link() -> Option<PathBuf> {
    known_folder(Folder::StartMenuPrograms).map(|d| d.join(format!("{APP_NAME}.lnk")))
}

/// Whether files can be created in `dir` (created if missing).
pub fn is_writable(dir: &Path) -> io::Result<bool> {
    match std::fs::create_dir_all(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Ok(false),
        Err(e) => return Err(e),
    }
    let probe = dir.join(format!(".write-test-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether the program file is in use (the program is running): Windows
/// refuses to open a running exe for writing (sharing violation).
pub fn is_in_use(file: &Path) -> bool {
    match std::fs::OpenOptions::new().write(true).open(file) {
        Ok(_) => false,
        Err(e) => e.raw_os_error() == Some(32),
    }
}

/// Creates a shortcut (.lnk) to `target`.
pub fn create_shortcut(link: &Path, target: &Path, description: &str) -> Result<(), String> {
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let dir = target.parent().unwrap_or(Path::new(""));
    let (target_w, dir_w, desc_w, link_w) =
        (wide(target.as_os_str()), wide(dir.as_os_str()), wide(OsStr::new(description)), wide(link.as_os_str()));
    unsafe {
        // (the calling thread may already have COM; that's fine)
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> windows::core::Result<()> {
            let shell_link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            shell_link.SetPath(PCWSTR(target_w.as_ptr()))?;
            shell_link.SetWorkingDirectory(PCWSTR(dir_w.as_ptr()))?;
            shell_link.SetDescription(PCWSTR(desc_w.as_ptr()))?;
            shell_link.SetIconLocation(PCWSTR(target_w.as_ptr()), 0)?;
            shell_link.cast::<IPersistFile>()?.Save(PCWSTR(link_w.as_ptr()), true)
        })();
        result.map_err(|e| format!("{}: {e}", link.display()))
    }
}

/// A value of the "Apps" entry.
pub enum RegValue {
    Text(String),
    Number(u32),
}

/// Test aid: MIXER3D_INSTALLER_TEST_REGKEY=<name> uses the real registry
/// code, but with HKCU\Software\<name> instead of the Apps entry.
fn test_reg_key() -> Option<String> {
    std::env::var("MIXER3D_INSTALLER_TEST_REGKEY").ok().filter(|v| !v.is_empty() && !v.contains(['\\', '/']))
}

fn registry_file() -> Option<PathBuf> {
    if test_reg_key().is_some() {
        return None;
    }
    test_dir().map(|d| d.join("registry.json"))
}

fn uninstall_key() -> String {
    test_reg_key().map_or_else(|| UNINSTALL_KEY.to_string(), |k| format!(r"Software\{k}"))
}

/// Writes the entry under Settings > Apps (HKCU, no administrator rights).
pub fn write_uninstall_entry(values: &[(&str, RegValue)]) -> Result<(), String> {
    if let Some(file) = registry_file() {
        let mut map = Map::new();
        for (name, value) in values {
            let v = match value {
                RegValue::Text(s) => Value::from(s.clone()),
                RegValue::Number(n) => Value::from(*n),
            };
            map.insert(name.to_string(), v);
        }
        let _ = std::fs::create_dir_all(file.parent().unwrap());
        return std::fs::write(&file, serde_json::to_string_pretty(&map).unwrap()).map_err(|e| e.to_string());
    }
    let key_w = wide(OsStr::new(&uninstall_key()));
    unsafe {
        let mut key = HKEY::default();
        let err = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_w.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        );
        if err != ERROR_SUCCESS {
            return Err(format!("registry: {err:?}"));
        }
        let mut result = Ok(());
        for (name, value) in values {
            let name_w = wide(OsStr::new(name));
            let (kind, bytes): (REG_VALUE_TYPE, Vec<u8>) = match value {
                RegValue::Text(s) => {
                    (REG_SZ, wide(OsStr::new(s)).iter().flat_map(|c| c.to_le_bytes()).collect())
                }
                RegValue::Number(n) => (REG_DWORD, n.to_le_bytes().to_vec()),
            };
            let err = RegSetValueExW(key, PCWSTR(name_w.as_ptr()), None, kind, Some(&bytes));
            if err != ERROR_SUCCESS {
                result = Err(format!("registry {name}: {err:?}"));
            }
        }
        let _ = RegCloseKey(key);
        result
    }
}

/// A text value of the "Apps" entry.
pub fn read_uninstall_value(name: &str) -> Option<String> {
    if let Some(file) = registry_file() {
        let map: Map<String, Value> = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
        return map.get(name)?.as_str().map(str::to_string);
    }
    let key_w = wide(OsStr::new(&uninstall_key()));
    let name_w = wide(OsStr::new(name));
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key_w.as_ptr()), None, KEY_READ, &mut key) != ERROR_SUCCESS {
            return None;
        }
        let mut size = 0u32;
        let mut kind = REG_VALUE_TYPE::default();
        let mut value = None;
        if RegQueryValueExW(key, PCWSTR(name_w.as_ptr()), None, Some(&mut kind), None, Some(&mut size)) == ERROR_SUCCESS
            && kind == REG_SZ
        {
            let mut buf = vec![0u8; size as usize];
            if RegQueryValueExW(key, PCWSTR(name_w.as_ptr()), None, None, Some(buf.as_mut_ptr()), Some(&mut size))
                == ERROR_SUCCESS
            {
                let units: Vec<u16> =
                    buf[..size as usize].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                let text = String::from_utf16_lossy(&units);
                value = Some(text.trim_end_matches('\0').to_string());
            }
        }
        let _ = RegCloseKey(key);
        value
    }
}

pub fn delete_uninstall_entry() {
    if let Some(file) = registry_file() {
        let _ = std::fs::remove_file(file);
        return;
    }
    let key_w = wide(OsStr::new(&uninstall_key()));
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(key_w.as_ptr()));
    }
}

/// One command line argument for CommandLineToArgvW.
pub fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
                continue;
            }
            _ => {}
        }
        if c != '\\' {
            out.push_str(&"\\".repeat(backslashes));
            backslashes = 0;
            out.push(c);
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

/// Runs this program with administrator rights (Windows asks) and waits for
/// it: Ok(exit code), Err if it was refused or could not start.
pub fn run_elevated(args: &[String]) -> Result<u32, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let params = args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ");
    let (verb_w, exe_w, params_w) = (wide(OsStr::new("runas")), wide(exe.as_os_str()), wide(OsStr::new(&params)));
    unsafe {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: PCWSTR(verb_w.as_ptr()),
            lpFile: PCWSTR(exe_w.as_ptr()),
            lpParameters: PCWSTR(params_w.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut info).map_err(|e| e.message().to_string())?;
        if info.hProcess.is_invalid() {
            return Err("no process".into());
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        Ok(code)
    }
}

/// Starts the installed program (not in test mode).
pub fn launch(exe: &Path) -> Result<(), String> {
    if let Some(test) = test_dir() {
        return std::fs::write(test.join("started.txt"), exe.display().to_string()).map_err(|e| e.to_string());
    }
    let dir = exe.parent().unwrap_or(Path::new("."));
    Command::new(exe).current_dir(dir).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Deletes files and (empty) folders once they are no longer in use - for
/// the uninstaller, which cannot delete itself while it runs (it may still
/// show its last message; tries once a second for up to ten minutes).
pub fn delete_after_exit(files: &[PathBuf], dirs: &[PathBuf]) {
    let mut cmd = String::from("/d /c ping 127.0.0.1 -n 2 >nul");
    for f in files {
        let f = f.display();
        cmd.push_str(&format!(
            " & for /l %i in (1,1,600) do @if exist \"{f}\" (del /f /q \"{f}\" >nul 2>&1 & if exist \"{f}\" ping 127.0.0.1 -n 2 >nul)"
        ));
    }
    for d in dirs {
        cmd.push_str(&format!(" & rmdir \"{}\"", d.display()));
    }
    let temp = std::env::temp_dir();
    let _ = Command::new("cmd.exe").raw_arg(cmd).current_dir(temp).creation_flags(CREATE_NO_WINDOW).spawn();
}
