//! Texts in 13 languages. Every language is a file `app/lang/<code>.lang`
//! (key = text), embedded into the program. A missing text falls back to
//! English. `cargo test -p mixer3d` checks that every language is complete,
//! keeps the {placeholders} and that its Alt+letter mnemonics don't collide
//! (see the tests at the end).

use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lang {
    De,
    En,
    Fr,
    Es,
    It,
    Pl,
    Cs,
    Is,
    Ru,
    Uk,
    Ja,
    Zh,
    Ko,
}

impl Lang {
    /// Order of the language menu.
    pub const ALL: [Lang; 13] = [
        Lang::De,
        Lang::En,
        Lang::Fr,
        Lang::Es,
        Lang::It,
        Lang::Pl,
        Lang::Cs,
        Lang::Is,
        Lang::Ru,
        Lang::Uk,
        Lang::Ja,
        Lang::Zh,
        Lang::Ko,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Lang::De => "de",
            Lang::En => "en",
            Lang::Fr => "fr",
            Lang::Es => "es",
            Lang::It => "it",
            Lang::Pl => "pl",
            Lang::Cs => "cs",
            Lang::Is => "is",
            Lang::Ru => "ru",
            Lang::Uk => "uk",
            Lang::Ja => "ja",
            Lang::Zh => "zh",
            Lang::Ko => "ko",
        }
    }

    pub fn from_code(code: &str) -> Option<Lang> {
        let code = code.trim().to_ascii_lowercase();
        let base = code.split(['-', '_']).next().unwrap_or("");
        Lang::ALL.into_iter().find(|l| l.code() == base)
    }

    /// Name in the language itself, with the English name (so a language
    /// chosen by mistake can be found again).
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::De => "Deutsch (German)",
            Lang::En => "English",
            Lang::Fr => "Français (French)",
            Lang::Es => "Español (Spanish)",
            Lang::It => "Italiano (Italian)",
            Lang::Pl => "Polski (Polish)",
            Lang::Cs => "Čeština (Czech)",
            Lang::Is => "Íslenska (Icelandic)",
            Lang::Ru => "Русский (Russian)",
            Lang::Uk => "Українська (Ukrainian)",
            Lang::Ja => "日本語 (Japanese)",
            Lang::Zh => "中文 (Chinese)",
            Lang::Ko => "한국어 (Korean)",
        }
    }

    /// Name in the language itself ("Deutsch").
    pub fn endonym(self) -> &'static str {
        let name = self.native_name();
        name.split(" (").next().unwrap_or(name)
    }

    /// Whether numbers are written with a decimal comma.
    pub fn decimal_comma(self) -> bool {
        !matches!(self, Lang::En | Lang::Ja | Lang::Zh | Lang::Ko)
    }

    /// The Windows display language, if it is one of ours (else English).
    pub fn system() -> Lang {
        #[cfg(windows)]
        {
            let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() } & 0x3ff;
            match id {
                0x07 => Lang::De,
                0x09 => Lang::En,
                0x0c => Lang::Fr,
                0x0a => Lang::Es,
                0x10 => Lang::It,
                0x15 => Lang::Pl,
                0x05 => Lang::Cs,
                0x0f => Lang::Is,
                0x19 => Lang::Ru,
                0x22 => Lang::Uk,
                0x11 => Lang::Ja,
                0x04 => Lang::Zh,
                0x12 => Lang::Ko,
                _ => Lang::En,
            }
        }
        #[cfg(not(windows))]
        {
            Lang::En
        }
    }

    fn index(self) -> usize {
        Lang::ALL.iter().position(|&l| l == self).unwrap_or(1)
    }

    fn source(self) -> &'static str {
        match self {
            Lang::De => include_str!("../lang/de.lang"),
            Lang::En => include_str!("../lang/en.lang"),
            Lang::Fr => include_str!("../lang/fr.lang"),
            Lang::Es => include_str!("../lang/es.lang"),
            Lang::It => include_str!("../lang/it.lang"),
            Lang::Pl => include_str!("../lang/pl.lang"),
            Lang::Cs => include_str!("../lang/cs.lang"),
            Lang::Is => include_str!("../lang/is.lang"),
            Lang::Ru => include_str!("../lang/ru.lang"),
            Lang::Uk => include_str!("../lang/uk.lang"),
            Lang::Ja => include_str!("../lang/ja.lang"),
            Lang::Zh => include_str!("../lang/zh.lang"),
            Lang::Ko => include_str!("../lang/ko.lang"),
        }
    }
}

type Table = HashMap<&'static str, &'static str>;

/// Parses "key = text" lines (# comments, \n, \t and \\ escapes).
fn parse(source: &'static str) -> Table {
    let mut table = HashMap::new();
    for line in source.lines() {
        let line = line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let text: &'static str = if value.contains('\\') {
            let mut out = String::with_capacity(value.len());
            let mut chars = value.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    match chars.next() {
                        Some('n') => out.push('\n'),
                        Some('t') => out.push('\t'),
                        Some(other) => out.push(other),
                        None => {}
                    }
                } else {
                    out.push(c);
                }
            }
            Box::leak(out.into_boxed_str())
        } else {
            value
        };
        table.insert(key.trim(), text);
    }
    table
}

fn tables() -> &'static Vec<Table> {
    static TABLES: OnceLock<Vec<Table>> = OnceLock::new();
    TABLES.get_or_init(|| Lang::ALL.iter().map(|l| parse(l.source())).collect())
}

/// The text for `key` (English if the language lacks it, "?" if unknown).
pub fn t(lang: Lang, key: &str) -> &'static str {
    let tables = tables();
    tables[lang.index()].get(key).or_else(|| tables[Lang::En.index()].get(key)).copied().unwrap_or("?")
}

/// Text with {placeholders} filled in.
pub fn tf(lang: Lang, key: &str, params: &[(&str, String)]) -> String {
    let mut text = t(lang, key).to_string();
    for (k, v) in params {
        text = text.replace(&format!("{{{k}}}"), v);
    }
    text
}

/// Number with at most two decimals (decimal comma where usual).
pub fn number(lang: Lang, value: f64) -> String {
    let mut s = format!("{:.2}", value);
    while s.contains('.') && (s.ends_with('0') || s.ends_with('.')) {
        s.pop();
    }
    if s == "-0" {
        s = "0".into();
    }
    if lang.decimal_comma() {
        s.replace('.', ",")
    } else {
        s
    }
}

/// Duration as m:ss (or h:mm:ss).
pub fn duration(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let (h, m, s) = (total / 3600, (total / 60) % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Duration in words for screen readers ("1 Minute 5 Sekunden"): "1:05"
/// is read as a time of day by some voices. Zero parts are left out (but
/// "0 Sekunden" for nothing at all).
pub fn spoken_duration(lang: Lang, seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let (h, m, s) = (total / 3600, (total / 60) % 60, total % 60);
    let part = |n: u64, unit: &str| {
        if n == 1 {
            t(lang, &format!("time-{unit}-one")).to_string()
        } else {
            tf(lang, &format!("time-{unit}"), &[("n", n.to_string())])
        }
    };
    let mut parts = Vec::new();
    if h > 0 {
        parts.push(part(h, "hours"));
    }
    if m > 0 {
        parts.push(part(m, "minutes"));
    }
    if s > 0 || parts.is_empty() {
        parts.push(part(s, "seconds"));
    }
    parts.join(" ")
}

/// Accessible name of a label: without the mnemonic marker (also the
/// "(&A)" form of Japanese/Chinese/Korean labels) and the trailing colon.
pub fn plain(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let chars: Vec<char> = label.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '(' && chars.get(i + 1) == Some(&'&') && chars.get(i + 3) == Some(&')') {
            i += 4;
            continue;
        }
        if c == '&' {
            if chars.get(i + 1) == Some(&'&') {
                out.push('&');
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        out.push(c);
        i += 1;
    }
    let out = out.split('\t').next().unwrap_or("").trim_end();
    out.trim_end_matches([':', '：']).trim_end().to_string()
}

/// The Alt+letter of a label (lower case), if it has one.
#[cfg_attr(not(test), allow(dead_code))]
pub fn mnemonic(label: &str) -> Option<char> {
    let chars: Vec<char> = label.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '&' {
            match chars.get(i + 1) {
                Some('&') => i += 2,
                Some(c) => return c.to_lowercase().next(),
                None => return None,
            }
        } else {
            i += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn placeholders(text: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut rest = text;
        while let Some(start) = rest.find('{') {
            let Some(len) = rest[start..].find('}') else {
                break;
            };
            out.insert(rest[start + 1..start + len].to_string());
            rest = &rest[start + len + 1..];
        }
        out
    }

    #[test]
    fn spoken_durations() {
        let de = |s| spoken_duration(Lang::De, s);
        assert_eq!(de(0.0), "0 Sekunden");
        assert_eq!(de(0.6), "1 Sekunde");
        assert_eq!(de(37.0), "37 Sekunden");
        assert_eq!(de(60.0), "1 Minute");
        assert_eq!(de(65.2), "1 Minute 5 Sekunden");
        assert_eq!(de(220.0), "3 Minuten 40 Sekunden");
        assert_eq!(de(3661.0), "1 Stunde 1 Minute 1 Sekunde");
        assert_eq!(spoken_duration(Lang::En, 7322.0), "2 hours 2 minutes 2 seconds");
        assert_eq!(
            tf(Lang::De, "position-value", &[("pos", de(37.0)), ("total", de(220.0))]),
            "37 Sekunden von 3 Minuten 40 Sekunden"
        );
    }

    #[test]
    fn every_language_is_complete() {
        let en = &tables()[Lang::En.index()];
        let mut problems = Vec::new();
        for lang in Lang::ALL {
            let table = &tables()[lang.index()];
            for (key, text) in en {
                match table.get(key) {
                    None => problems.push(format!("{}: missing {key}", lang.code())),
                    Some(own) => {
                        if placeholders(own) != placeholders(text) {
                            problems.push(format!("{}: placeholders of {key} differ: {own}", lang.code()));
                        }
                        if own.trim().is_empty() {
                            problems.push(format!("{}: empty {key}", lang.code()));
                        }
                        if text.contains('\t') != own.contains('\t') {
                            problems.push(format!("{}: shortcut tab of {key} differs", lang.code()));
                        }
                    }
                }
            }
            for key in table.keys() {
                if !en.contains_key(key) {
                    problems.push(format!("{}: unknown key {key}", lang.code()));
                }
            }
        }
        assert!(problems.is_empty(), "\n{}", problems.join("\n"));
    }

    const MENU_BAR: [&str; 5] = ["menu-file", "menu-playback", "menu-profiles", "menu-settings", "menu-help"];

    /// Controls of the main window; inner lists are alternatives of one
    /// control (only one is shown at a time).
    const ALWAYS: &[&[&str]] = &[
        &["btn-open"],
        &["mono"],
        &["source"],
        &["shape"],
        &["reverb"],
        &["preset"],
        &["btn-process", "btn-cancel"],
        &["btn-play", "btn-pause"],
        &["btn-stop"],
        &["btn-back"],
        &["btn-forward"],
        &["format"],
        &["btn-save"],
    ];
    const STANDARD_SHAPES: &[&[&str]] = &[
        &["angle"],
        &["direction", "direction-move"],
        &["speed", "speed-move"],
        &["distance", "distance-flyby", "distance-approach"],
        &["height", "height-path", "height-swing"],
    ];
    const CUSTOM_SHAPE: &[&[&str]] = &[&["path"], &["path-edit"], &["path-duration"], &["path-after"]];

    fn check_unique(lang: Lang, what: &str, groups: &[&[&str]], forbidden: &[char], problems: &mut Vec<String>) {
        let mut seen: Vec<(char, &str)> = Vec::new();
        for group in groups {
            let mut letters: Vec<(char, &str)> = Vec::new();
            for &key in group.iter() {
                match mnemonic(t(lang, key)) {
                    None => problems.push(format!("{}: {what}: {key} has no mnemonic", lang.code())),
                    Some(c) => {
                        if forbidden.contains(&c) {
                            problems.push(format!("{}: {what}: {key} uses menu bar letter {c}", lang.code()));
                        }
                        letters.push((c, key));
                    }
                }
            }
            for (c, key) in &letters {
                if let Some((_, other)) = seen.iter().find(|(s, _)| s == c) {
                    problems.push(format!("{}: {what}: {key} and {other} both use {c}", lang.code()));
                }
            }
            seen.extend(letters);
        }
    }

    #[test]
    fn mnemonics_do_not_collide() {
        let mut problems = Vec::new();
        for lang in Lang::ALL {
            let mut bar = Vec::new();
            for key in MENU_BAR {
                match mnemonic(t(lang, key)) {
                    Some(c) if bar.contains(&c) => problems.push(format!("{}: menu bar letter {c} twice", lang.code())),
                    Some(c) => bar.push(c),
                    None => problems.push(format!("{}: {key} has no mnemonic", lang.code())),
                }
            }
            for (what, shapes) in [("main window", STANDARD_SHAPES), ("main window, own path", CUSTOM_SHAPE)] {
                let groups: Vec<&[&str]> = ALWAYS.iter().chain(shapes.iter()).copied().collect();
                check_unique(lang, what, &groups, &bar, &mut problems);
            }
            // the buttons of "more features" have none (their labels name
            // the Ctrl key; the main window has hardly any letters left)
            for key in ["group-more", "main-tone", "main-speaker", "main-control", "main-tracking"] {
                if mnemonic(t(lang, key)).is_some() {
                    problems.push(format!("{}: {key} must not have an Alt letter", lang.code()));
                }
            }
            let dialogs: [(&str, &[&str]); 35] = [
                (
                    "paths dialog",
                    &[
                        "paths-which",
                        "paths-name",
                        "paths-points",
                        "paths-angle",
                        "paths-distance",
                        "paths-height",
                        "paths-route",
                        "paths-add",
                        "paths-remove",
                        "paths-up",
                        "paths-down",
                        "paths-save",
                        "paths-delete",
                        "dlg-close",
                    ],
                ),
                (
                    "rooms dialog",
                    &[
                        "rooms-which",
                        "rooms-name",
                        "rooms-width",
                        "rooms-length",
                        "rooms-height",
                        "rooms-rt60",
                        "rooms-brightness",
                        "rooms-diffusion",
                        "rooms-save",
                        "rooms-delete",
                        "dlg-close",
                    ],
                ),
                ("effects dialog", &["effects-doppler", "effects-reverb"]),
                (
                    "sound dialog",
                    &[
                        "tone-eq-enable",
                        "tone-eq-preset",
                        "tone-eq-save",
                        "tone-eq-delete",
                        "tone-auto-enable",
                        "tone-auto-preset",
                        "tone-auto-file",
                        "tone-auto-room",
                        "tone-auto-clarity",
                        "tone-auto-dynamics",
                        "tone-auto-character",
                        "tone-auto-content",
                        "tone-auto-save",
                        "tone-auto-delete",
                        "tone-report",
                        "dlg-close",
                    ],
                ),
                (
                    "loudspeaker emulation dialog",
                    &[
                        "speaker-enable",
                        "speaker-device",
                        "speaker-load",
                        "speaker-curve",
                        "speaker-low",
                        "speaker-boost",
                        "speaker-high",
                        "speaker-character",
                        "speaker-body",
                        "speaker-volume",
                        "speaker-channels",
                        "speaker-radiation",
                        "speaker-save",
                        "speaker-delete",
                        "dlg-close",
                    ],
                ),
                ("loudspeaker curve dialog", &["speaker-load-name", "speaker-channels", "speaker-radiation"]),
                (
                    "browse dialog",
                    &[
                        "browse-head",
                        "browse-height",
                        "browse-db",
                        "browse-kind",
                        "browse-zenith-filter",
                        "browse-search",
                        "browse-list",
                        "browse-choose",
                        "btn-close",
                    ],
                ),
                (
                    "file menu",
                    &[
                        "menu-open",
                        "menu-scene-open",
                        "menu-scene-save",
                        "menu-mix",
                        "menu-save",
                        "menu-sources",
                        "menu-batch",
                        "menu-exit",
                    ],
                ),
                ("sources menu", &["menu-source-add", "menu-source-level", "menu-source-remove"]),
                ("playback menu", &["menu-play", "menu-stop", "menu-speaker-preview", "menu-tracking", "menu-control", "menu-live"]),
                ("profiles menu", &["menu-hrtf-settings", "menu-browse", "menu-import", "menu-hearing"]),
                ("headphone menu", &["menu-autoeq-import", "menu-autoeq-search", "menu-autoeq-delete"]),
                (
                    "hrtf settings menu",
                    &["menu-height-correction", "menu-diffuse-field", "menu-fb-off", "menu-fb-weak", "menu-fb-normal", "menu-fb-strong"],
                ),
                (
                    "settings menu",
                    &[
                        "menu-language",
                        "menu-headphone",
                        "menu-effects",
                        "menu-tone",
                        "menu-speaker",
                        "menu-presets",
                        "menu-paths",
                        "menu-rooms",
                        "menu-share",
                        "menu-settings-files",
                    ],
                ),
                ("share menu", &["menu-share-export", "menu-share-import"]),
                ("settings file menu", &["menu-settings-file", "menu-settings-reload", "menu-settings-folder"]),
                ("presets menu", &["menu-preset-save", "menu-preset-load", "menu-preset-delete"]),
                // (with the feature "update" also "menu-update-check" and "menu-update-auto")
                ("help menu", &["menu-guide", "menu-changelog", "menu-gamepad-help", "menu-about"]),
                ("source dialog", &["source-gain", "source-start"]),
                (
                    "batch dialog",
                    &[
                        "batch-files",
                        "batch-add",
                        "batch-remove",
                        "batch-format",
                        "batch-folder",
                        "batch-start",
                        "batch-cancel",
                        "dlg-close",
                    ],
                ),
                ("live dialog", &["live-help-label", "live-room", "live-save", "dlg-close"]),
                (
                    "control dialog",
                    &[
                        "control-area-label",
                        "control-speed",
                        "control-room",
                        "control-head",
                        "control-camera",
                        "control-head-straight",
                        "control-export",
                        "control-save",
                        "control-help-label",
                        "dlg-close",
                    ],
                ),
                (
                    "control dialog, no room",
                    &[
                        "control-area-label",
                        "control-speed",
                        "control-room-none",
                        "control-head",
                        "control-camera",
                        "control-head-straight",
                        "control-export",
                        "control-save",
                        "control-help-label",
                        "dlg-close",
                    ],
                ),
                (
                    "control dialog, room computing",
                    &[
                        "control-area-label",
                        "control-speed",
                        "control-room-computing",
                        "control-head",
                        "control-camera",
                        "control-head-straight",
                        "control-export",
                        "control-save",
                        "control-help-label",
                        "dlg-close",
                    ],
                ),
                (
                    "control dialog, room ready",
                    &[
                        "control-area-label",
                        "control-speed",
                        "control-room-ready",
                        "control-head",
                        "control-camera",
                        "control-head-straight",
                        "control-export",
                        "control-save",
                        "control-help-label",
                        "dlg-close",
                    ],
                ),
                ("live dialog, no room", &["live-help-label", "live-room-none", "live-save", "dlg-close"]),
                ("live dialog, room computing", &["live-help-label", "live-room-computing", "live-save", "dlg-close"]),
                ("live dialog, room ready", &["live-help-label", "live-room-ready", "live-save", "dlg-close"]),
                (
                    "tracking dialog",
                    &["tracking-help-label", "tracking-invert", "tracking-webcam", "tracking-camera", "tracking-straight", "dlg-close"],
                ),
                (
                    "hearing dialog",
                    &[
                        "hear-start",
                        "hear-play-part",
                        "hear-answer",
                        "hear-confirm",
                        "hear-results",
                        "hear-rank",
                        "hear-use",
                        "hear-more",
                        "hear-mode",
                        "hear-sound",
                        "dlg-close",
                    ],
                ),
                (
                    "hearing dialog, sound part",
                    &[
                        "hear-start",
                        "hear-play-part",
                        "hear-answer-rating",
                        "hear-confirm",
                        "hear-results",
                        "hear-rank",
                        "hear-use",
                        "hear-more",
                        "hear-mode",
                        "hear-sound",
                        "dlg-close",
                    ],
                ),
                ("share export dialog", &["share-all", "share-none", "share-do-export"]),
                ("share import dialog", &["share-all", "share-none", "share-do-import"]),
                ("autoeq dialog", &["autoeq-search", "autoeq-list", "autoeq-choose", "btn-close"]),
                ("language menu", &["lang-auto"]),
            ];
            for (what, keys) in dialogs {
                let groups: Vec<&[&str]> = keys.iter().map(std::slice::from_ref).collect();
                check_unique(lang, what, &groups, &[], &mut problems);
            }
            // the setup wizard (no menu bar; the buttons below every page)
            const NAV: [&[&str]; 3] = [&["setup-back"], &["setup-next", "setup-install"], &["setup-cancel"]];
            let pages: [(&str, &[&str]); 4] = [
                ("setup language page", &["setup-lang"]),
                ("setup mode page", &["setup-mode-install", "setup-mode-portable"]),
                ("setup folder page", &["setup-folder", "setup-browse", "setup-desktop", "setup-startmenu", "setup-profiles"]),
                ("setup done page", &[]),
            ];
            for (what, keys) in pages {
                let groups: Vec<&[&str]> = keys.iter().map(std::slice::from_ref).chain(NAV).collect();
                check_unique(lang, what, &groups, &[], &mut problems);
            }
            check_unique(lang, "setup done page", &[&["setup-start-now"], &["setup-finish"]], &[], &mut problems);
        }
        assert!(problems.is_empty(), "\n{}", problems.join("\n"));
    }

    #[test]
    fn plain_removes_mnemonics() {
        assert_eq!(plain("Dreh&richtung:"), "Drehrichtung");
        assert_eq!(plain("音声ファイルを選択(&A)…"), "音声ファイルを選択…");
        assert_eq!(plain("Rock && Roll"), "Rock & Roll");
        assert_eq!(plain("&Open …\tCtrl+O"), "Open …");
        assert_eq!(mnemonic("移動(&N)："), Some('n'));
        assert_eq!(mnemonic("Rock && &Roll"), Some('r'));
    }
}
