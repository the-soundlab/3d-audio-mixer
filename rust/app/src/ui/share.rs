//! Sharing own paths, rooms and presets: export a chosen selection into a
//! file (.m3dshare, JSON like the settings file) and import such a file. On
//! import, names that already exist get a number ("Name (2)"); presets
//! that use an imported path or room follow the new name.

use super::*;
use crate::settings::{UserPath, UserPreset, UserRoom};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const FORMAT: &str = "3d-audio-mixer-share";
pub const EXTENSION: &str = "m3dshare";

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct ShareFile {
    format: String,
    version: u32,
    paths: Vec<UserPath>,
    rooms: Vec<UserRoom>,
    presets: Vec<UserPreset>,
}

/// A checkbox per entry (all checked). None = cancelled.
fn choose(app: &App, title: &str, intro: &str, labels: &[String], ok_key: &str) -> Option<Vec<bool>> {
    let lang = app.s.borrow().lang;
    let dialog = Dialog::builder(&app.w.frame, title)
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .with_size(620, 560)
        .build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let text = StaticText::builder(&dialog).with_label(intro).build();
    text.wrap(560);
    sizer.add(&text, 0, SizerFlag::All | SizerFlag::Expand, 8);
    let area = ScrolledWindow::builder(&dialog).build();
    let inner = BoxSizer::builder(Orientation::Vertical).build();
    let boxes: Vec<CheckBox> = labels
        .iter()
        .map(|l| {
            let c = CheckBox::builder(&area).with_label(&l.replace('&', "&&")).build();
            c.set_value(true);
            inner.add(&c, 0, SizerFlag::All | SizerFlag::Expand, 3);
            c
        })
        .collect();
    area.set_sizer(inner, true);
    area.set_scroll_rate(0, 12);
    sizer.add(&area, 1, SizerFlag::All | SizerFlag::Expand, 6);
    let btn_all = Button::builder(&dialog).with_label(t(lang, "share-all")).build();
    let btn_none = Button::builder(&dialog).with_label(t(lang, "share-none")).build();
    let ok = Button::builder(&dialog).with_id(ID_OK).with_label(t(lang, ok_key)).build();
    let cancel = Button::builder(&dialog).with_id(ID_CANCEL).with_label(t(lang, "btn-cancel-dialog")).build();
    sizer.add_sizer(
        &editors::button_row(&dialog, &[&btn_all, &btn_none, &ok, &cancel]),
        0,
        SizerFlag::All | SizerFlag::AlignRight,
        4,
    );
    dialog.set_sizer(sizer, true);
    dialog.set_escape_id(ID_CANCEL);
    let boxes = Rc::new(boxes);
    for (button, value) in [(btn_all, true), (btn_none, false)] {
        let boxes = boxes.clone();
        button.on_click(move |_| boxes.iter().for_each(|c| c.set_value(value)));
    }
    if let Some(first) = boxes.first() {
        first.set_focus();
    }
    let accepted = dialog.show_modal() == ID_OK;
    let picked: Vec<bool> = boxes.iter().map(|c| c.is_checked()).collect();
    dialog.destroy();
    accepted.then_some(picked)
}

pub(super) fn export(app: &App) {
    let (lang, paths, rooms, presets, dir) = {
        let s = app.s.borrow();
        let mut settings = s.settings.clone();
        if let Some(m) = &s.main_movement {
            m.apply(&mut settings);
        }
        (s.lang, settings.user_paths, settings.user_rooms, settings.user_presets, settings.last_dir.unwrap_or_default())
    };
    let mut labels = Vec::new();
    labels.extend(paths.iter().map(|p| tf(lang, "share-path", &[("name", p.name.clone())])));
    labels.extend(rooms.iter().map(|r| tf(lang, "share-room", &[("name", r.name.clone())])));
    labels.extend(presets.iter().map(|p| tf(lang, "share-preset", &[("name", p.name.clone())])));
    if labels.is_empty() {
        message(&app.w.frame, t(lang, "share-empty"), t(lang, "app-title"), false);
        return;
    }
    let Some(picked) = choose(app, t(lang, "share-export-title"), t(lang, "share-export-intro"), &labels, "share-do-export")
    else {
        return;
    };
    let (np, nr) = (paths.len(), rooms.len());
    let file = ShareFile {
        format: FORMAT.into(),
        version: 1,
        paths: paths.into_iter().enumerate().filter(|(i, _)| picked[*i]).map(|(_, p)| p).collect(),
        rooms: rooms.into_iter().enumerate().filter(|(i, _)| picked[np + *i]).map(|(_, r)| r).collect(),
        presets: presets.into_iter().enumerate().filter(|(i, _)| picked[np + nr + *i]).map(|(_, p)| p).collect(),
    };
    let count = file.paths.len() + file.rooms.len() + file.presets.len();
    if count == 0 {
        return;
    }
    let fd = FileDialog::builder(&app.w.frame)
        .with_message(t(lang, "share-export-title"))
        .with_wildcard(t(lang, "share-filter"))
        .with_default_dir(&dir)
        .with_default_file(&format!("{}.{EXTENSION}", t(lang, "share-default-name")))
        .with_style(FileDialogStyle::Save | FileDialogStyle::OverwritePrompt)
        .build();
    if fd.show_modal() != ID_OK {
        return;
    }
    let Some(mut path) = fd.get_path().map(PathBuf::from) else {
        return;
    };
    if path.extension().and_then(|e| e.to_str()) != Some(EXTENSION) {
        let mut os = path.into_os_string();
        os.push(format!(".{EXTENSION}"));
        path = PathBuf::from(os);
    }
    let result = serde_json::to_string_pretty(&file)
        .map_err(|e| e.to_string())
        .and_then(|text| std::fs::write(&path, text).map_err(|e| e.to_string()));
    match result {
        Ok(()) => {
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            message(
                &app.w.frame,
                &tf(lang, "share-exported", &[("n", count.to_string()), ("name", name)]),
                t(lang, "app-title"),
                false,
            )
        }
        Err(e) => message(&app.w.frame, &tf(lang, "save-error", &[("error", e)]), t(lang, "error-title"), true),
    }
}

/// Entries of a list that can be read (the others are skipped).
fn lenient<T: serde::de::DeserializeOwned>(value: Option<&Value>) -> Vec<T> {
    match value {
        Some(Value::Array(items)) => items.iter().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect(),
        _ => Vec::new(),
    }
}

/// Reads a share file; entries are checked like the settings file's.
fn read(path: &Path) -> Result<ShareFile, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&bytes);
    let value: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    if value.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err("not a 3D Audio Mixer share file".into());
    }
    let mut check = Settings {
        user_paths: lenient(value.get("paths")),
        user_rooms: lenient(value.get("rooms")),
        user_presets: lenient(value.get("presets")),
        ..Settings::default()
    };
    check.sanitize();
    let mut presets = check.user_presets;
    presets.retain(|p| !p.name.trim().is_empty());
    Ok(ShareFile { format: FORMAT.into(), version: 1, paths: check.user_paths, rooms: check.user_rooms, presets })
}

/// `name`, or "name (2)", "name (3)" … if taken (case ignored).
fn free_name(taken: &[String], name: &str) -> String {
    let used = |n: &str| taken.iter().any(|t| t.to_lowercase() == n.to_lowercase());
    if !used(name) {
        return name.to_string();
    }
    (2..10000).map(|k| format!("{name} ({k})")).find(|n| !used(n)).unwrap_or_else(|| name.to_string())
}

pub(super) fn import(app: &App) {
    let (lang, dir) = {
        let s = app.s.borrow();
        (s.lang, s.settings.last_dir.clone().unwrap_or_default())
    };
    let fd = FileDialog::builder(&app.w.frame)
        .with_message(t(lang, "share-import-title"))
        .with_wildcard(t(lang, "share-filter"))
        .with_default_dir(&dir)
        .with_style(FileDialogStyle::Open | FileDialogStyle::FileMustExist)
        .build();
    if fd.show_modal() != ID_OK {
        return;
    }
    let Some(path) = fd.get_path().map(PathBuf::from) else {
        return;
    };
    import_file(app, &path);
}

pub(super) fn import_file(app: &App, path: &Path) {
    let lang = app.s.borrow().lang;
    let file = match read(path) {
        Ok(f) => f,
        Err(e) => {
            message(&app.w.frame, &tf(lang, "share-error", &[("error", e)]), t(lang, "error-title"), true);
            return;
        }
    };
    let mut labels = Vec::new();
    labels.extend(file.paths.iter().map(|p| tf(lang, "share-path", &[("name", p.name.clone())])));
    labels.extend(file.rooms.iter().map(|r| tf(lang, "share-room", &[("name", r.name.clone())])));
    labels.extend(file.presets.iter().map(|p| tf(lang, "share-preset", &[("name", p.name.clone())])));
    if labels.is_empty() {
        message(&app.w.frame, t(lang, "share-nothing"), t(lang, "app-title"), false);
        return;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let intro = tf(lang, "share-import-intro", &[("name", name)]);
    let Some(picked) = choose(app, t(lang, "share-import-title"), &intro, &labels, "share-do-import") else {
        return;
    };
    let (np, nr) = (file.paths.len(), file.rooms.len());
    let mut renamed = Vec::new();
    let mut in_body = Vec::new();
    let mut count = 0;
    {
        let mut s = app.s.borrow_mut();
        let mut path_names: HashMap<String, String> = HashMap::new();
        let mut room_names: HashMap<String, String> = HashMap::new();
        for (i, mut p) in file.paths.into_iter().enumerate() {
            if !picked[i] {
                continue;
            }
            let taken: Vec<String> = s.settings.user_paths.iter().map(|x| x.name.clone()).collect();
            let new = free_name(&taken, &p.name);
            if new != p.name {
                renamed.push(format!("{} → {new}", p.name));
            }
            path_names.insert(p.name.clone(), new.clone());
            p.name = new;
            if p.leave_body() {
                in_body.push(p.name.clone());
            }
            s.settings.user_paths.push(p);
            count += 1;
        }
        for (i, mut r) in file.rooms.into_iter().enumerate() {
            if !picked[np + i] {
                continue;
            }
            let taken: Vec<String> = s.settings.user_rooms.iter().map(|x| x.name.clone()).collect();
            let new = free_name(&taken, &r.name);
            if new != r.name {
                renamed.push(format!("{} → {new}", r.name));
            }
            room_names.insert(r.name.clone(), new.clone());
            r.name = new;
            s.settings.user_rooms.push(r);
            count += 1;
        }
        for (i, mut p) in file.presets.into_iter().enumerate() {
            if !picked[np + nr + i] {
                continue;
            }
            if let Some(n) = p.path.strip_prefix("own:").and_then(|n| path_names.get(n)) {
                p.path = format!("own:{n}");
            }
            if let Some(n) = p.reverb_preset.strip_prefix(OWN).and_then(|n| room_names.get(n)) {
                p.reverb_preset = format!("{OWN}{n}");
            }
            let taken: Vec<String> = s.settings.user_presets.iter().map(|x| x.name.clone()).collect();
            let new = free_name(&taken, &p.name);
            if new != p.name {
                renamed.push(format!("{} → {new}", p.name));
            }
            p.name = new;
            s.settings.user_presets.push(p);
            count += 1;
        }
        s.settings.user_paths.sort_by_key(|p| p.name.to_lowercase());
        s.settings.user_rooms.sort_by_key(|r| r.name.to_lowercase());
        s.settings.user_presets.sort_by_key(|p| p.name.to_lowercase());
    }
    apply_texts(app);
    save_settings(app);
    let mut text = tf(lang, "share-imported", &[("n", count.to_string())]);
    if !renamed.is_empty() {
        text.push_str("\n\n");
        text.push_str(&tf(lang, "share-renamed", &[("names", renamed.join(", "))]));
    }
    if !in_body.is_empty() {
        text.push_str("\n\n");
        text.push_str(&tf(lang, "paths-body-moved", &[("names", in_body.join(", "))]));
    }
    message(&app.w.frame, &text, t(lang, "app-title"), false);
}
