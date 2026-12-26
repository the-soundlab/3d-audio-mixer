//! Headphone correction for any model from AutoEq: import a downloaded
//! "ParametricEQ.txt" / "GraphicEQ.txt", or search AutoEq's database online
//! (its INDEX.md, about 1 MB, loaded once per session) and download one
//! headphone's file. Stored in settings.json ("user_headphones").

use super::*;
use std::io::Read;

const INDEX_URL: &str = "https://raw.githubusercontent.com/jaakkopasanen/AutoEq/master/results/INDEX.md";
const RESULTS_URL: &str = "https://raw.githubusercontent.com/jaakkopasanen/AutoEq/master/results/";
const API_URL: &str = "https://api.github.com/repos/jaakkopasanen/AutoEq/contents/results/";

#[derive(Clone, Debug, PartialEq)]
pub struct IndexEntry {
    pub name: String,
    pub source: String,
    /// Folder below results/ (decoded).
    pub path: String,
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() + 0 && i + 2 <= bytes.len() - 1 {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Lines "- [Name](./source/rig/Name) by source on rig".
pub fn parse_index(text: &str) -> Vec<IndexEntry> {
    let mut entries = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("- [") else {
            continue;
        };
        let Some((name, rest)) = rest.split_once("](") else {
            continue;
        };
        // the link may itself contain parentheses: "…/Sennheiser HD600 (2020))"
        let mut depth = 0;
        let Some(end) = rest.char_indices().find_map(|(i, c)| match c {
            '(' => {
                depth += 1;
                None
            }
            ')' if depth == 0 => Some(i),
            ')' => {
                depth -= 1;
                None
            }
            _ => None,
        }) else {
            continue;
        };
        let (link, rest) = (&rest[..end], &rest[end + 1..]);
        let path = percent_decode(link.trim_start_matches("./"));
        let source = rest.trim().strip_prefix("by ").unwrap_or(rest.trim()).to_string();
        if name.is_empty() || path.is_empty() {
            continue;
        }
        entries.push(IndexEntry { name: name.to_string(), source, path });
    }
    entries
}

fn encoded_path(path: &str) -> String {
    path.split('/').map(percent_encode).collect::<Vec<_>>().join("/")
}

/// Address of an entry's parametric EQ file.
pub fn eq_url(e: &IndexEntry) -> String {
    format!("{RESULTS_URL}{}/{}", encoded_path(&e.path), percent_encode(&format!("{} ParametricEQ.txt", e.name)))
}

fn agent() -> String {
    format!("3D-Audio-Mixer/{}", env!("CARGO_PKG_VERSION"))
}

fn fetch(url: &str, limit: u64) -> Result<String, String> {
    let response =
        ureq::get(url).set("User-Agent", &agent()).timeout(Duration::from_secs(30)).call().map_err(|e| e.to_string())?;
    let mut text = String::new();
    response.into_reader().take(limit).read_to_string(&mut text).map_err(|e| e.to_string())?;
    Ok(text)
}

/// Downloads an entry's EQ: the usual file name, else whatever
/// ParametricEQ / GraphicEQ file its folder holds.
fn download_eq(e: &IndexEntry) -> Result<String, String> {
    match fetch(&eq_url(e), 1 << 20) {
        Ok(text) if engine::headphone::parse_autoeq(&text).is_ok() => return Ok(text),
        _ => {}
    }
    let listing = fetch(&format!("{API_URL}{}", encoded_path(&e.path)), 1 << 20)?;
    let files: serde_json::Value = serde_json::from_str(&listing).map_err(|e| e.to_string())?;
    // parametric first, then graphic
    let mut found: Vec<(bool, String)> = files
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let name = f.get("name")?.as_str()?;
            let url = f.get("download_url")?.as_str()?.to_string();
            (name.ends_with("ParametricEQ.txt") || name.ends_with("GraphicEQ.txt"))
                .then_some((name.ends_with("GraphicEQ.txt"), url))
        })
        .collect();
    found.sort_by_key(|(graphic, _)| *graphic);
    for (_, url) in found {
        if let Ok(text) = fetch(&url, 1 << 20) {
            if engine::headphone::parse_autoeq(&text).is_ok() {
                return Ok(text);
            }
        }
    }
    Err("no EQ file found".into())
}

fn cache() -> &'static Mutex<Option<Vec<IndexEntry>>> {
    static CACHE: std::sync::OnceLock<Mutex<Option<Vec<IndexEntry>>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// "4 Filter" / "127 Stützpunkte".
fn spec_text(lang: Lang, spec: &engine::headphone::EqSpec) -> String {
    let mut parts = Vec::new();
    if !spec.filters.is_empty() {
        parts.push(tf(lang, "autoeq-filters", &[("n", spec.filters.len().to_string())]));
    }
    if !spec.graphic.is_empty() {
        parts.push(tf(lang, "autoeq-graphic", &[("n", spec.graphic.len().to_string())]));
    }
    parts.join(", ")
}

/// Stores a correction under `name` and switches it on.
fn add(app: &App, parent: &dyn WxWidget, name: &str, text: &str) {
    let lang = app.s.borrow().lang;
    let spec = match engine::headphone::parse_autoeq(text) {
        Ok(s) => s,
        Err(e) => {
            message(parent, &tf(lang, "autoeq-error", &[("error", e)]), t(lang, "error-title"), true);
            return;
        }
    };
    let clash = app.s.borrow().settings.user_headphones.iter().any(|h| h.name.to_lowercase() == name.to_lowercase());
    if clash && !confirm(app, parent, &tf(lang, "autoeq-overwrite", &[("name", name.to_string())])) {
        return;
    }
    {
        let mut s = app.s.borrow_mut();
        let list = &mut s.settings.user_headphones;
        list.retain(|h| h.name.to_lowercase() != name.to_lowercase());
        list.push(settings::UserHeadphone { name: name.to_string(), eq: text.to_string() });
        list.sort_by_key(|h| h.name.to_lowercase());
        s.settings.headphone = format!("{OWN}{name}");
    }
    rebuild_menu(app);
    update_profile_label(app);
    save_settings(app);
    message(
        parent,
        &tf(lang, "autoeq-imported", &[("name", name.to_string()), ("what", spec_text(lang, &spec))]),
        t(lang, "app-title"),
        false,
    );
}

pub(super) fn import_file(app: &App) {
    let (lang, dir) = {
        let s = app.s.borrow();
        (s.lang, s.settings.last_dir.clone().unwrap_or_default())
    };
    let fd = FileDialog::builder(&app.w.frame)
        .with_message(t(lang, "autoeq-dialog-title"))
        .with_wildcard(t(lang, "autoeq-filter"))
        .with_default_dir(&dir)
        .with_style(FileDialogStyle::Open | FileDialogStyle::FileMustExist)
        .build();
    if fd.show_modal() != ID_OK {
        return;
    }
    let Some(path) = fd.get_path().map(PathBuf::from) else {
        return;
    };
    let text = match std::fs::read(&path) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) => {
            message(&app.w.frame, &tf(lang, "autoeq-error", &[("error", e.to_string())]), t(lang, "error-title"), true);
            return;
        }
    };
    if let Err(e) = engine::headphone::parse_autoeq(&text) {
        message(&app.w.frame, &tf(lang, "autoeq-error", &[("error", e)]), t(lang, "error-title"), true);
        return;
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let default = ["ParametricEQ", "GraphicEQ", "FixedBandEQ"]
        .iter()
        .fold(stem.clone(), |n, suffix| n.trim_end_matches(suffix).trim().to_string());
    let Some(name) = ask_name(app, &app.w.frame, t(lang, "autoeq-name-title"), t(lang, "autoeq-name-question"), &default) else {
        return;
    };
    add(app, &app.w.frame, &name, &text);
}

pub(super) fn delete(app: &App, index: usize) {
    let (lang, name) = {
        let s = app.s.borrow();
        let Some(h) = s.settings.user_headphones.get(index) else {
            return;
        };
        (s.lang, h.name.clone())
    };
    if !confirm(app, &app.w.frame, &tf(lang, "autoeq-delete-question", &[("name", name.clone())])) {
        return;
    }
    {
        let mut s = app.s.borrow_mut();
        s.settings.user_headphones.remove(index);
        if s.settings.headphone == format!("{OWN}{name}") {
            s.settings.headphone.clear();
        }
    }
    rebuild_menu(app);
    update_profile_label(app);
    save_settings(app);
}

pub(super) fn search_online(app: &App) {
    if app.s.borrow().job.is_some() {
        return;
    }
    if let Some(entries) = cache().lock().unwrap().clone() {
        index_loaded(app, entries);
        return;
    }
    let lang = app.s.borrow().lang;
    app.w.lbl_progress.set_label(t(lang, "autoeq-loading"));
    let shared = start_job(app, JobKind::AutoEqIndex);
    std::thread::spawn(move || {
        let result = match fetch(INDEX_URL, 16 << 20) {
            Ok(text) => {
                let entries = parse_index(&text);
                if entries.is_empty() {
                    JobResult::Failed("empty list".into())
                } else {
                    JobResult::AutoEqIndex(entries)
                }
            }
            Err(e) => JobResult::Failed(e),
        };
        *shared.result.lock().unwrap() = Some(result);
    });
}

/// The search window over the database (like the profile search).
pub(super) fn index_loaded(app: &App, entries: Vec<IndexEntry>) {
    *cache().lock().unwrap() = Some(entries.clone());
    let lang = app.s.borrow().lang;
    let items: Vec<String> =
        entries.iter().map(|e| tf(lang, "autoeq-entry", &[("name", e.name.clone()), ("source", e.source.clone())])).collect();
    let dialog = Dialog::builder(&app.w.frame, t(lang, "autoeq-search-title"))
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .with_size(780, 560)
        .build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let search_label = StaticText::builder(&dialog).with_label(t(lang, "autoeq-search")).build();
    let search = TextCtrl::builder(&dialog).build();
    search.set_accessibility_label(&plain(t(lang, "autoeq-search")));
    let list_label = StaticText::builder(&dialog).with_label("-").build();
    let list = ListBox::builder(&dialog).build();
    let ok_button = Button::builder(&dialog).with_id(ID_OK).with_label(t(lang, "autoeq-choose")).build();
    let cancel_button = Button::builder(&dialog).with_id(ID_CANCEL).with_label(t(lang, "btn-close")).build();
    sizer.add(&search_label, 0, SizerFlag::All | SizerFlag::Expand, 6);
    sizer.add(&search, 0, SizerFlag::All | SizerFlag::Expand, 6);
    sizer.add(&list_label, 0, SizerFlag::All | SizerFlag::Expand, 6);
    sizer.add(&list, 1, SizerFlag::All | SizerFlag::Expand, 6);
    sizer.add_sizer(&editors::button_row(&dialog, &[&ok_button, &cancel_button]), 0, SizerFlag::All | SizerFlag::AlignRight, 4);
    dialog.set_sizer(sizer, true);
    ok_button.set_default();
    dialog.set_escape_id(ID_CANCEL);
    let items = Rc::new(items);
    let shown: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(Vec::new()));
    let refilter = {
        let (items, shown) = (items.clone(), shown.clone());
        move || {
            let query = search.get_value().to_lowercase();
            let words: Vec<&str> = query.split_whitespace().collect();
            let matches: Vec<usize> = (0..items.len())
                .filter(|&i| {
                    let text = items[i].to_lowercase();
                    words.iter().all(|w| text.contains(w))
                })
                .collect();
            let texts: Vec<&str> = matches.iter().map(|&i| items[i].as_str()).collect();
            list.set_items(&texts);
            if !matches.is_empty() {
                list.set_selection(0, true);
            }
            let label = tf(lang, "autoeq-list", &[("n", matches.len().to_string())]);
            list_label.set_label(&label);
            list.set_accessibility_label(&plain(&label));
            *shown.borrow_mut() = matches;
        }
    };
    refilter();
    {
        let refilter = refilter.clone();
        search.on_text_changed(move |_| refilter());
    }
    list.on_item_double_clicked(move |_| dialog.end_modal(ID_OK));
    search.set_focus();
    let ok = dialog.show_modal() == ID_OK;
    let picked = list.get_selection().and_then(|i| shown.borrow().get(i as usize).copied());
    dialog.destroy();
    let Some(index) = picked.filter(|_| ok) else {
        return;
    };
    let entry = entries[index].clone();
    app.w.lbl_progress.set_label(&tf(lang, "download-busy", &[("name", entry.name.clone())]));
    let shared = start_job(app, JobKind::AutoEqFile);
    std::thread::spawn(move || {
        let result = match download_eq(&entry) {
            Ok(text) => JobResult::AutoEqFile(entry.name.clone(), text),
            Err(e) => JobResult::Failed(e),
        };
        *shared.result.lock().unwrap() = Some(result);
    });
}

pub(super) fn file_loaded(app: &App, name: String, text: String) {
    add(app, &app.w.frame, &name, &text);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_lines_and_urls() {
        let text = "# Index\nThis is a list\n\n- [1Custom SA02](./crinacle/711%20in-ear/1Custom%20SA02) by crinacle on 711\n- [Sennheiser HD 650](./oratory1990/over-ear/Sennheiser%20HD%20650) by oratory1990\n- [Sennheiser HD600 (2020)](./crinacle/GRAS%2043AG-7%20over-ear/Sennheiser%20HD600%20(2020)) by crinacle on GRAS 43AG-7\n";
        let e = parse_index(text);
        assert_eq!(e.len(), 3);
        assert_eq!(e[2].path, "crinacle/GRAS 43AG-7 over-ear/Sennheiser HD600 (2020)");
        assert_eq!(e[2].source, "crinacle on GRAS 43AG-7");
        assert_eq!(e[0].name, "1Custom SA02");
        assert_eq!(e[0].path, "crinacle/711 in-ear/1Custom SA02");
        assert_eq!(e[0].source, "crinacle on 711");
        assert_eq!(
            eq_url(&e[1]),
            "https://raw.githubusercontent.com/jaakkopasanen/AutoEq/master/results/oratory1990/over-ear/Sennheiser%20HD%20650/Sennheiser%20HD%20650%20ParametricEQ.txt"
        );
    }
}
