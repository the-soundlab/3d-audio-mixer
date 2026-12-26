//! The sound dialog (Settings menu, Ctrl+K): equalizer with presets and the
//! automatic sound optimization (engine::tone). Both are off by default and
//! only act when switched on here; changes apply from the next mix. Same
//! rules as the other dialogs: full-text list items, every control has an
//! accessible name and sits in its group box, the focused control is never
//! disabled, no State borrow is held while a modal dialog runs.

use super::*;
use crate::settings::{AutoToneSettings, UserAutoTone, UserEqPreset, EQ_BAND_COUNT};
use engine::tone::{BandChange, ToneReport};

/// Built-in equalizer presets: text key and dB per band (31 Hz ... 16 kHz).
pub(super) const EQ_PRESETS: [(&str, [f64; EQ_BAND_COUNT]); 19] = [
    ("tone-eqp-flat", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("tone-eqp-bass-up", [6.0, 5.0, 4.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("tone-eqp-bass-down", [-6.0, -5.0, -4.0, -2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("tone-eqp-treble-up", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 3.0, 5.0, 6.0]),
    ("tone-eqp-treble-down", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -1.0, -3.0, -5.0, -6.0]),
    ("tone-eqp-voice", [-6.0, -4.0, -2.0, 0.0, 1.0, 2.0, 3.0, 3.0, 1.0, 0.0]),
    ("tone-eqp-loudness", [6.0, 5.0, 3.0, 1.0, 0.0, 0.0, 0.0, 1.0, 3.0, 4.0]),
    ("tone-eqp-pop", [-1.0, 1.0, 3.0, 4.0, 2.0, 0.0, -1.0, -1.0, 1.0, 2.0]),
    ("tone-eqp-rock", [5.0, 4.0, 2.0, -1.0, -2.0, -1.0, 1.0, 3.0, 4.0, 5.0]),
    ("tone-eqp-jazz", [3.0, 2.0, 1.0, 2.0, -1.0, -1.0, 0.0, 1.0, 2.0, 3.0]),
    ("tone-eqp-classical", [1.0, 1.0, 0.0, 0.0, 0.0, 0.0, -1.0, -2.0, -2.0, -3.0]),
    ("tone-eqp-electronic", [6.0, 5.0, 2.0, 0.0, -1.0, -1.0, 0.0, 1.0, 3.0, 4.0]),
    ("tone-eqp-hiphop", [5.0, 5.0, 3.0, 0.0, -1.0, -1.0, 1.0, 0.0, 1.0, 2.0]),
    ("tone-eqp-acoustic", [3.0, 3.0, 2.0, 1.0, 1.0, 1.0, 2.0, 2.0, 3.0, 2.0]),
    ("tone-eqp-warm", [2.0, 2.0, 1.0, 1.0, 0.0, 0.0, -1.0, -1.0, -2.0, -3.0]),
    ("tone-eqp-bright", [-2.0, -1.0, -1.0, 0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0]),
    ("tone-eqp-podcast", [-8.0, -6.0, -3.0, -1.0, 0.0, 1.0, 2.0, 2.0, 0.0, -2.0]),
    ("tone-eqp-cinema", [5.0, 4.0, 2.0, 0.0, -1.0, 0.0, 1.0, 2.0, 3.0, 3.0]),
    ("tone-eqp-detail", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 2.0]),
];

/// Built-in optimization presets: text key, strengths (file, room,
/// clarity, dynamics) and speech. They leave the tone colour alone.
pub(super) const AUTO_PRESETS: [(&str, [f64; 4], bool); 6] = [
    ("tone-ap-subtle", [0.3, 0.4, 0.3, 0.0], false),
    ("tone-ap-balanced", [0.6, 0.6, 0.5, 0.2], false),
    ("tone-ap-strong", [0.8, 0.8, 0.7, 0.5], false),
    ("tone-ap-speech", [0.7, 0.9, 0.9, 0.6], true),
    ("tone-ap-clear-room", [0.3, 1.0, 1.0, 0.0], false),
    ("tone-ap-quiet", [0.5, 0.6, 0.6, 1.0], false),
];

/// Tone colours offered (dB per octave around 1 kHz).
const CHARACTERS: [(f64, &str); 5] = [
    (-1.2, "tone-char-very-warm"),
    (-0.6, "tone-char-warm"),
    (0.0, "tone-char-neutral"),
    (0.6, "tone-char-bright"),
    (1.2, "tone-char-very-bright"),
];

/// Labels of the equalizer bands (frequency and what lives there).
const BAND_KEYS: [&str; EQ_BAND_COUNT] = [
    "tone-band-31",
    "tone-band-63",
    "tone-band-125",
    "tone-band-250",
    "tone-band-500",
    "tone-band-1k",
    "tone-band-2k",
    "tone-band-4k",
    "tone-band-8k",
    "tone-band-16k",
];

fn same(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.05
}

fn same_gains(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(*x, *y))
}

fn matches_builtin(t: &AutoToneSettings, preset: &([f64; 4], bool)) -> bool {
    let (v, speech) = preset;
    same(t.file, v[0]) && same(t.room, v[1]) && same(t.clarity, v[2]) && same(t.dynamics, v[3]) && t.speech == *speech
}

fn matches_own(a: &AutoToneSettings, b: &AutoToneSettings) -> bool {
    same(a.file, b.file)
        && same(a.room, b.room)
        && same(a.clarity, b.clarity)
        && same(a.dynamics, b.dynamics)
        && same(a.character, b.character)
        && a.speech == b.speech
}

/// Name of the equalizer setting: the matching preset, else "own setting".
pub(super) fn eq_name(lang: Lang, s: &Settings) -> String {
    if let Some((key, _)) = EQ_PRESETS.iter().find(|(_, g)| same_gains(g, &s.eq_gains)) {
        return t(lang, key).to_string();
    }
    match s.user_eq_presets.iter().find(|p| same_gains(&p.gains, &s.eq_gains)) {
        Some(p) => p.name.clone(),
        None => t(lang, "tone-preset-custom").to_string(),
    }
}

fn character_text(lang: Lang, v: f64) -> String {
    match CHARACTERS.iter().find(|c| same(c.0, v)) {
        Some(c) => t(lang, c.1).to_string(),
        None => tf(lang, "tone-char-value", &[("db", signed(lang, (v * 10.0).round() / 10.0))]),
    }
}

/// Name of the optimization setting (preset or "own setting"), with the
/// tone colour when it isn't neutral.
pub(super) fn auto_name(lang: Lang, s: &Settings) -> String {
    let a = &s.auto_tone;
    if let Some(p) = s.user_auto_tone_presets.iter().find(|p| matches_own(&p.tone, a)) {
        return p.name.clone();
    }
    let base = match AUTO_PRESETS.iter().find(|(_, v, sp)| matches_builtin(a, &(*v, *sp))) {
        Some((key, _, _)) => t(lang, key).to_string(),
        None => t(lang, "tone-preset-custom").to_string(),
    };
    if same(a.character, 0.0) {
        base
    } else {
        format!("{base}, {}", character_text(lang, a.character))
    }
}

/// "31 Hz", "1 kHz", "2,5 kHz".
pub(super) fn hz_text(lang: Lang, hz: f64) -> String {
    if hz < 1000.0 {
        format!("{} Hz", hz.round())
    } else {
        format!("{} kHz", i18n::number(lang, hz / 1000.0))
    }
}

/// "125 Hz 3 dB leiser, 4 kHz 2 dB lauter" (changes of at least 1 dB; the
/// smaller ones are hardly audible and only make the report long).
fn changes_text(lang: Lang, bands: &[BandChange]) -> Option<String> {
    let parts: Vec<String> = bands
        .iter()
        .filter(|b| b.applied_db.abs() >= 0.95)
        .map(|b| {
            let db = i18n::number(lang, (b.applied_db.abs() * 2.0).round() / 2.0);
            let key = if b.applied_db > 0.0 { "tone-change-up" } else { "tone-change-down" };
            tf(lang, key, &[("hz", hz_text(lang, b.hz)), ("db", db)])
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// What the sound stage did in the last mix, as text for the dialog.
pub(super) fn report_text(lang: Lang, report: Option<&ToneReport>, s: &Settings) -> String {
    let Some(r) = report else {
        return t(lang, "tone-report-off").to_string();
    };
    let mut lines = Vec::new();
    if r.eq {
        lines.push(tf(lang, "tone-report-eq", &[("name", eq_name(lang, s))]));
    }
    if let Some(auto) = &s.auto_tone_enabled.then_some(&s.auto_tone) {
        let content = t(lang, if r.speech { "tone-content-speech" } else { "tone-content-music" }).to_string();
        if auto.file > 0.0 {
            lines.push(match changes_text(lang, &r.file) {
                Some(c) => tf(lang, "tone-report-file", &[("content", content), ("changes", c)]),
                None => tf(lang, "tone-report-file-ok", &[("content", content)]),
            });
        }
        if !same(r.character, 0.0) {
            lines.push(tf(lang, "tone-report-character", &[("name", character_text(lang, r.character))]));
        }
        if auto.room > 0.0 || auto.clarity > 0.0 {
            match &r.room {
                None => lines.push(t(lang, "tone-report-no-room").to_string()),
                Some(room) => {
                    if auto.room > 0.0 {
                        lines.push(match changes_text(lang, &room.bands) {
                            Some(c) => tf(lang, "tone-report-room", &[("changes", c)]),
                            None => t(lang, "tone-report-room-ok").to_string(),
                        });
                    }
                    if auto.clarity > 0.0 {
                        lines.push(if room.duck_db >= 0.5 {
                            tf(lang, "tone-report-duck", &[("db", i18n::number(lang, (room.duck_db * 2.0).round() / 2.0))])
                        } else {
                            t(lang, "tone-report-duck-none").to_string()
                        });
                    }
                }
            }
        }
        if let Some((before, after)) = r.dynamics {
            let num = |v: f64| i18n::number(lang, (v * 10.0).round() / 10.0);
            lines.push(if after < before - 0.3 {
                tf(lang, "tone-report-dynamics", &[("before", num(before)), ("after", num(after))])
            } else {
                tf(lang, "tone-report-dynamics-ok", &[("before", num(before))])
            });
        }
    }
    if lines.is_empty() {
        return t(lang, "tone-report-off").to_string();
    }
    lines.join("\n")
}

// ----------------------------------------------------------------- dialog

#[derive(Clone, PartialEq)]
enum Item {
    Builtin(usize),
    Own(String),
    Custom,
}

struct ToneEdit {
    eq_items: Vec<Item>,
    auto_items: Vec<Item>,
    /// Values behind the items of the strength / colour lists.
    strengths: [Vec<f64>; 4],
    characters: Vec<f64>,
}

#[derive(Clone, Copy)]
struct ToneWidgets {
    dialog: Dialog,
    chk_eq: CheckBox,
    ch_eq_preset: Choice,
    bands: [Choice; EQ_BAND_COUNT],
    btn_eq_delete: Button,
    chk_auto: CheckBox,
    ch_auto_preset: Choice,
    /// file, room, clarity, dynamics
    ch_strength: [Choice; 4],
    ch_character: Choice,
    ch_content: Choice,
    btn_auto_delete: Button,
}

/// dB values of the band lists, highest first.
fn band_steps() -> Vec<f64> {
    let limit = engine::tone::EQ_LIMIT_DB as i32;
    (-limit..=limit).rev().map(f64::from).collect()
}

fn band_item(lang: Lang, db: f64) -> String {
    let n = i18n::number(lang, db.abs());
    if db > 0.05 {
        tf(lang, "tone-db-up", &[("db", n)])
    } else if db < -0.05 {
        tf(lang, "tone-db-down", &[("db", n)])
    } else {
        t(lang, "tone-db-flat").to_string()
    }
}

fn strength_item(lang: Lang, v: f64) -> String {
    if v <= 0.0 {
        t(lang, "tone-off").to_string()
    } else {
        tf(lang, "doppler-item", &[("p", (v * 100.0).round().to_string())])
    }
}

/// A label and a choice list inside a group box, named for screen readers.
fn boxed_choice(parent: &StaticBox, sizer: &StaticBoxSizer, lang: Lang, key: &str) -> Choice {
    let label = StaticText::builder(parent).with_label(t(lang, key)).build();
    let choice = Choice::builder(parent).build();
    choice.set_accessibility_label(&plain(t(lang, key)));
    sizer.add(&label, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top | SizerFlag::Expand, 6);
    sizer.add(&choice, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Bottom | SizerFlag::Expand, 6);
    choice
}

pub(super) fn tone_dialog(app: &App) {
    let lang = app.s.borrow().lang;
    let dialog = Dialog::builder(&app.w.frame, t(lang, "tone-title"))
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .with_size(900, 820)
        .build();
    let root = BoxSizer::builder(Orientation::Vertical).build();
    let intro = StaticText::builder(&dialog).with_label(t(lang, "tone-intro")).build();
    intro.wrap(860);
    root.add(&intro, 0, SizerFlag::All | SizerFlag::Expand, 8);
    let columns = BoxSizer::builder(Orientation::Horizontal).build();

    // equalizer
    let sizer_eq = StaticBoxSizerBuilder::new_with_label(Orientation::Vertical, &dialog, t(lang, "tone-group-eq")).build();
    let box_eq = sizer_eq.get_static_box().expect("static box");
    let chk_eq = CheckBox::builder(&box_eq).with_label(t(lang, "tone-eq-enable")).build();
    sizer_eq.add(&chk_eq, 0, SizerFlag::All | SizerFlag::Expand, 6);
    let ch_eq_preset = boxed_choice(&box_eq, &sizer_eq, lang, "tone-eq-preset");
    let bands: [Choice; EQ_BAND_COUNT] = std::array::from_fn(|i| boxed_choice(&box_eq, &sizer_eq, lang, BAND_KEYS[i]));
    let btn_eq_save = Button::builder(&box_eq).with_label(t(lang, "tone-eq-save")).build();
    let btn_eq_delete = Button::builder(&box_eq).with_label(t(lang, "tone-eq-delete")).build();
    let row = BoxSizer::builder(Orientation::Horizontal).build();
    row.add(&btn_eq_save, 0, SizerFlag::All, 4);
    row.add(&btn_eq_delete, 0, SizerFlag::All, 4);
    sizer_eq.add_sizer(&row, 0, SizerFlag::All, 2);
    columns.add_sizer(&sizer_eq, 1, SizerFlag::All | SizerFlag::Expand, 6);

    // sound optimization
    let sizer_auto = StaticBoxSizerBuilder::new_with_label(Orientation::Vertical, &dialog, t(lang, "tone-group-auto")).build();
    let box_auto = sizer_auto.get_static_box().expect("static box");
    let chk_auto = CheckBox::builder(&box_auto).with_label(t(lang, "tone-auto-enable")).build();
    sizer_auto.add(&chk_auto, 0, SizerFlag::All | SizerFlag::Expand, 6);
    let ch_auto_preset = boxed_choice(&box_auto, &sizer_auto, lang, "tone-auto-preset");
    let strength_keys = ["tone-auto-file", "tone-auto-room", "tone-auto-clarity", "tone-auto-dynamics"];
    let ch_strength: [Choice; 4] = std::array::from_fn(|i| boxed_choice(&box_auto, &sizer_auto, lang, strength_keys[i]));
    let ch_character = boxed_choice(&box_auto, &sizer_auto, lang, "tone-auto-character");
    let ch_content = boxed_choice(&box_auto, &sizer_auto, lang, "tone-auto-content");
    let btn_auto_save = Button::builder(&box_auto).with_label(t(lang, "tone-auto-save")).build();
    let btn_auto_delete = Button::builder(&box_auto).with_label(t(lang, "tone-auto-delete")).build();
    let row = BoxSizer::builder(Orientation::Horizontal).build();
    row.add(&btn_auto_save, 0, SizerFlag::All, 4);
    row.add(&btn_auto_delete, 0, SizerFlag::All, 4);
    sizer_auto.add_sizer(&row, 0, SizerFlag::All, 2);
    columns.add_sizer(&sizer_auto, 1, SizerFlag::All | SizerFlag::Expand, 6);
    root.add_sizer(&columns, 0, SizerFlag::All | SizerFlag::Expand, 2);

    // what the last mix did
    let lbl_report = StaticText::builder(&dialog).with_label(t(lang, "tone-report")).build();
    let report = TextCtrl::builder(&dialog).with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly).build();
    report.set_accessibility_label(&plain(t(lang, "tone-report")));
    root.add(&lbl_report, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, 8);
    root.add(&report, 1, SizerFlag::All | SizerFlag::Expand, 6);
    let btn_close = Button::builder(&dialog).with_id(ID_CANCEL).with_label(t(lang, "dlg-close")).build();
    root.add_sizer(&editors::button_row(&dialog, &[&btn_close]), 0, SizerFlag::All | SizerFlag::AlignRight, 4);
    dialog.set_sizer(root, true);
    dialog.set_escape_id(ID_CANCEL);

    let w = ToneWidgets {
        dialog,
        chk_eq,
        ch_eq_preset,
        bands,
        btn_eq_delete,
        chk_auto,
        ch_auto_preset,
        ch_strength,
        ch_character,
        ch_content,
        btn_auto_delete,
    };
    let ed = Rc::new(RefCell::new(ToneEdit {
        eq_items: Vec::new(),
        auto_items: Vec::new(),
        strengths: Default::default(),
        characters: Vec::new(),
    }));
    {
        let s = app.s.borrow();
        chk_eq.set_value(s.settings.eq_enabled);
        chk_auto.set_value(s.settings.auto_tone_enabled);
        let text = match &s.tone_report {
            None => t(lang, "tone-report-none").to_string(),
            Some(text) => text.clone(),
        };
        report.set_value(&text);
    }
    set_items(
        &ch_content,
        &[t(lang, "tone-content-music").to_string(), t(lang, "tone-content-speech").to_string()],
        0,
    );
    refresh_eq(app, &w, &ed);
    refresh_auto(app, &w, &ed);

    {
        let app = app.clone();
        chk_eq.on_toggled(move |_| {
            app.s.borrow_mut().settings.eq_enabled = w.chk_eq.is_checked();
            describe_off(&app, &w);
        });
    }
    {
        let app = app.clone();
        chk_auto.on_toggled(move |_| {
            app.s.borrow_mut().settings.auto_tone_enabled = w.chk_auto.is_checked();
            describe_off(&app, &w);
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        ch_eq_preset.on_selection_changed(move |_| {
            let Some(i) = w.ch_eq_preset.get_selection() else {
                return;
            };
            let item = ed.borrow().eq_items.get(i as usize).cloned();
            let gains = {
                let s = app.s.borrow();
                match item {
                    Some(Item::Builtin(k)) => Some(EQ_PRESETS[k].1.to_vec()),
                    Some(Item::Own(name)) => s.settings.user_eq_presets.iter().find(|p| p.name == name).map(|p| p.gains.clone()),
                    _ => None,
                }
            };
            if let Some(g) = gains {
                app.s.borrow_mut().settings.eq_gains = g;
                refresh_bands(&app, &w);
            }
            refresh_eq_preset(&app, &w, &ed);
        });
    }
    let steps = band_steps();
    for (i, band) in bands.iter().enumerate() {
        let (app, ed, steps) = (app.clone(), ed.clone(), steps.clone());
        let band = *band;
        band.on_selection_changed(move |_| {
            if let Some(k) = band.get_selection() {
                app.s.borrow_mut().settings.eq_gains[i] = steps[k as usize];
                refresh_eq_preset(&app, &w, &ed);
            }
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        btn_eq_save.on_click(move |_| save_eq_preset(&app, &w, &ed));
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        btn_eq_delete.on_click(move |_| delete_eq_preset(&app, &w, &ed));
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        ch_auto_preset.on_selection_changed(move |_| {
            let Some(i) = w.ch_auto_preset.get_selection() else {
                return;
            };
            let item = ed.borrow().auto_items.get(i as usize).cloned();
            {
                let mut s = app.s.borrow_mut();
                match item {
                    Some(Item::Builtin(k)) => {
                        let (_, v, speech) = AUTO_PRESETS[k];
                        let a = &mut s.settings.auto_tone;
                        (a.file, a.room, a.clarity, a.dynamics, a.speech) = (v[0], v[1], v[2], v[3], speech);
                    }
                    Some(Item::Own(name)) => {
                        if let Some(p) = s.settings.user_auto_tone_presets.iter().find(|p| p.name == name).cloned() {
                            s.settings.auto_tone = p.tone;
                        }
                    }
                    _ => {}
                }
            }
            refresh_auto(&app, &w, &ed);
        });
    }
    for (i, choice) in ch_strength.iter().enumerate() {
        let (app, ed) = (app.clone(), ed.clone());
        let choice = *choice;
        choice.on_selection_changed(move |_| {
            let Some(k) = choice.get_selection() else {
                return;
            };
            let v = ed.borrow().strengths[i].get(k as usize).copied().unwrap_or(0.0);
            {
                let mut s = app.s.borrow_mut();
                let a = &mut s.settings.auto_tone;
                *[&mut a.file, &mut a.room, &mut a.clarity, &mut a.dynamics][i] = v;
            }
            refresh_auto_preset(&app, &w, &ed);
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        ch_character.on_selection_changed(move |_| {
            let Some(k) = w.ch_character.get_selection() else {
                return;
            };
            let v = ed.borrow().characters.get(k as usize).copied().unwrap_or(0.0);
            app.s.borrow_mut().settings.auto_tone.character = v;
            refresh_auto_preset(&app, &w, &ed);
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        ch_content.on_selection_changed(move |_| {
            app.s.borrow_mut().settings.auto_tone.speech = w.ch_content.get_selection() == Some(1);
            refresh_auto_preset(&app, &w, &ed);
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        btn_auto_save.on_click(move |_| save_auto_preset(&app, &w, &ed));
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        btn_auto_delete.on_click(move |_| delete_auto_preset(&app, &w, &ed));
    }
    chk_eq.set_focus();
    dialog.show_modal();
    dialog.destroy();
    update_profile_label(app);
    save_settings(app);
}

/// "The equalizer is switched off" on the lists while it is.
fn describe_off(app: &App, w: &ToneWidgets) {
    let (lang, eq_on, auto_on) = {
        let s = app.s.borrow();
        (s.lang, s.settings.eq_enabled, s.settings.auto_tone_enabled)
    };
    let eq_note = if eq_on { String::new() } else { t(lang, "tone-eq-is-off").to_string() };
    w.ch_eq_preset.set_accessibility_description(&eq_note);
    for b in &w.bands {
        b.set_accessibility_description(&eq_note);
    }
    let auto_note = if auto_on { String::new() } else { t(lang, "tone-auto-is-off").to_string() };
    w.ch_auto_preset.set_accessibility_description(&auto_note);
    for c in w.ch_strength.iter().chain([&w.ch_character, &w.ch_content]) {
        c.set_accessibility_description(&auto_note);
    }
}

fn refresh_bands(app: &App, w: &ToneWidgets) {
    let (lang, gains) = {
        let s = app.s.borrow();
        (s.lang, s.settings.eq_gains.clone())
    };
    let steps = band_steps();
    let items: Vec<String> = steps.iter().map(|&d| band_item(lang, d)).collect();
    for (band, g) in w.bands.iter().zip(&gains) {
        set_items(band, &items, nearest(&steps, *g));
    }
}

fn refresh_eq(app: &App, w: &ToneWidgets, ed: &Rc<RefCell<ToneEdit>>) {
    refresh_bands(app, w);
    refresh_eq_preset(app, w, ed);
}

/// The preset list: built-in, own, and "own setting" when the bands match none.
fn refresh_eq_preset(app: &App, w: &ToneWidgets, ed: &Rc<RefCell<ToneEdit>>) {
    describe_off(app, w);
    let (items, texts, selected) = {
        let s = app.s.borrow();
        let lang = s.lang;
        let mut items: Vec<Item> = (0..EQ_PRESETS.len()).map(Item::Builtin).collect();
        items.extend(s.settings.user_eq_presets.iter().map(|p| Item::Own(p.name.clone())));
        let gains = &s.settings.eq_gains;
        let selected = items.iter().position(|it| match it {
            Item::Builtin(k) => same_gains(&EQ_PRESETS[*k].1, gains),
            Item::Own(name) => s.settings.user_eq_presets.iter().any(|p| p.name == *name && same_gains(&p.gains, gains)),
            Item::Custom => false,
        });
        let selected = match selected {
            Some(i) => i,
            None => {
                items.push(Item::Custom);
                items.len() - 1
            }
        };
        let texts: Vec<String> = items
            .iter()
            .map(|it| match it {
                Item::Builtin(k) => t(lang, EQ_PRESETS[*k].0).to_string(),
                Item::Own(name) => tf(lang, "tone-own-preset", &[("name", name.clone())]),
                Item::Custom => t(lang, "tone-preset-custom").to_string(),
            })
            .collect();
        (items, texts, selected)
    };
    let own = matches!(items[selected], Item::Own(_));
    set_items(&w.ch_eq_preset, &texts, selected);
    ed.borrow_mut().eq_items = items;
    enable_unless_focused(&w.btn_eq_delete, own);
}

fn refresh_auto(app: &App, w: &ToneWidgets, ed: &Rc<RefCell<ToneEdit>>) {
    let (lang, a) = {
        let s = app.s.borrow();
        (s.lang, s.settings.auto_tone.clone())
    };
    let steps: Vec<f64> = (0..=10).map(|i| i as f64 / 10.0).collect();
    let values = [a.file, a.room, a.clarity, a.dynamics];
    {
        let mut e = ed.borrow_mut();
        for (i, v) in values.iter().enumerate() {
            let list = editors::with_current(&steps, *v);
            let items: Vec<String> = list.iter().map(|&x| strength_item(lang, x)).collect();
            set_items(&w.ch_strength[i], &items, nearest(&list, *v));
            e.strengths[i] = list;
        }
        let colours: Vec<f64> = CHARACTERS.iter().map(|c| c.0).collect();
        let list = editors::with_current(&colours, a.character);
        let items: Vec<String> = list.iter().map(|&x| character_text(lang, x)).collect();
        set_items(&w.ch_character, &items, nearest(&list, a.character));
        e.characters = list;
    }
    w.ch_content.set_selection(u32::from(a.speech));
    refresh_auto_preset(app, w, ed);
}

fn refresh_auto_preset(app: &App, w: &ToneWidgets, ed: &Rc<RefCell<ToneEdit>>) {
    describe_off(app, w);
    let (items, texts, selected) = {
        let s = app.s.borrow();
        let lang = s.lang;
        let a = &s.settings.auto_tone;
        let mut items: Vec<Item> = (0..AUTO_PRESETS.len()).map(Item::Builtin).collect();
        items.extend(s.settings.user_auto_tone_presets.iter().map(|p| Item::Own(p.name.clone())));
        // own presets first: they also fix the tone colour
        let own = items.iter().position(|it| match it {
            Item::Own(name) => s.settings.user_auto_tone_presets.iter().any(|p| p.name == *name && matches_own(&p.tone, a)),
            _ => false,
        });
        let builtin = || {
            items.iter().position(|it| match it {
                Item::Builtin(k) => {
                    let (_, v, sp) = AUTO_PRESETS[*k];
                    matches_builtin(a, &(v, sp))
                }
                _ => false,
            })
        };
        let selected = match own.or_else(builtin) {
            Some(i) => i,
            None => {
                items.push(Item::Custom);
                items.len() - 1
            }
        };
        let texts: Vec<String> = items
            .iter()
            .map(|it| match it {
                Item::Builtin(k) => t(lang, AUTO_PRESETS[*k].0).to_string(),
                Item::Own(name) => tf(lang, "tone-own-preset", &[("name", name.clone())]),
                Item::Custom => t(lang, "tone-preset-custom").to_string(),
            })
            .collect();
        (items, texts, selected)
    };
    let own = matches!(items[selected], Item::Own(_));
    set_items(&w.ch_auto_preset, &texts, selected);
    ed.borrow_mut().auto_items = items;
    enable_unless_focused(&w.btn_auto_delete, own);
}

/// Asks for a name; true and the name if it may be used (overwriting a
/// preset of the same name only after asking).
fn ask_preset_name(app: &App, w: &ToneWidgets, title_key: &str, exists: impl Fn(&Settings, &str) -> bool) -> Option<String> {
    let lang = app.s.borrow().lang;
    let name = ask_name(app, &w.dialog, t(lang, title_key), t(lang, "tone-save-question"), "")?;
    let clash = exists(&app.s.borrow().settings, &name);
    if clash && !confirm(app, &w.dialog, &tf(lang, "tone-overwrite", &[("name", name.clone())])) {
        return None;
    }
    Some(name)
}

fn save_eq_preset(app: &App, w: &ToneWidgets, ed: &Rc<RefCell<ToneEdit>>) {
    let Some(name) = ask_preset_name(app, w, "tone-eq-save-title", |s, n| {
        s.user_eq_presets.iter().any(|p| p.name.to_lowercase() == n.to_lowercase())
    }) else {
        return;
    };
    {
        let mut s = app.s.borrow_mut();
        let gains = s.settings.eq_gains.clone();
        let list = &mut s.settings.user_eq_presets;
        list.retain(|p| p.name.to_lowercase() != name.to_lowercase());
        list.push(UserEqPreset { name: name.clone(), gains });
        list.sort_by_key(|p| p.name.to_lowercase());
    }
    refresh_eq_preset(app, w, ed);
    save_settings(app);
    let lang = app.s.borrow().lang;
    message(&w.dialog, &tf(lang, "tone-saved", &[("name", name)]), t(lang, "app-title"), false);
    w.ch_eq_preset.set_focus();
}

fn delete_eq_preset(app: &App, w: &ToneWidgets, ed: &Rc<RefCell<ToneEdit>>) {
    let lang = app.s.borrow().lang;
    let name = {
        let e = ed.borrow();
        match w.ch_eq_preset.get_selection().and_then(|i| e.eq_items.get(i as usize)) {
            Some(Item::Own(n)) => n.clone(),
            _ => return,
        }
    };
    if !confirm(app, &w.dialog, &tf(lang, "tone-delete-question", &[("name", name.clone())])) {
        return;
    }
    app.s.borrow_mut().settings.user_eq_presets.retain(|p| p.name != name);
    w.ch_eq_preset.set_focus();
    refresh_eq_preset(app, w, ed);
    save_settings(app);
    message(&w.dialog, &tf(lang, "tone-deleted", &[("name", name)]), t(lang, "app-title"), false);
}

fn save_auto_preset(app: &App, w: &ToneWidgets, ed: &Rc<RefCell<ToneEdit>>) {
    let Some(name) = ask_preset_name(app, w, "tone-auto-save-title", |s, n| {
        s.user_auto_tone_presets.iter().any(|p| p.name.to_lowercase() == n.to_lowercase())
    }) else {
        return;
    };
    {
        let mut s = app.s.borrow_mut();
        let tone = s.settings.auto_tone.clone();
        let list = &mut s.settings.user_auto_tone_presets;
        list.retain(|p| p.name.to_lowercase() != name.to_lowercase());
        list.push(UserAutoTone { name: name.clone(), tone });
        list.sort_by_key(|p| p.name.to_lowercase());
    }
    refresh_auto_preset(app, w, ed);
    save_settings(app);
    let lang = app.s.borrow().lang;
    message(&w.dialog, &tf(lang, "tone-saved", &[("name", name)]), t(lang, "app-title"), false);
    w.ch_auto_preset.set_focus();
}

fn delete_auto_preset(app: &App, w: &ToneWidgets, ed: &Rc<RefCell<ToneEdit>>) {
    let lang = app.s.borrow().lang;
    let name = {
        let e = ed.borrow();
        match w.ch_auto_preset.get_selection().and_then(|i| e.auto_items.get(i as usize)) {
            Some(Item::Own(n)) => n.clone(),
            _ => return,
        }
    };
    if !confirm(app, &w.dialog, &tf(lang, "tone-delete-question", &[("name", name.clone())])) {
        return;
    }
    app.s.borrow_mut().settings.user_auto_tone_presets.retain(|p| p.name != name);
    w.ch_auto_preset.set_focus();
    refresh_auto_preset(app, w, ed);
    save_settings(app);
    message(&w.dialog, &tf(lang, "tone-deleted", &[("name", name)]), t(lang, "app-title"), false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_stay_inside_the_band_lists() {
        let steps = band_steps();
        for (key, gains) in EQ_PRESETS {
            for g in gains {
                assert!(steps.iter().any(|s| same(*s, g)), "{key}: {g}");
            }
        }
        let strengths: Vec<f64> = (0..=10).map(|i| i as f64 / 10.0).collect();
        for (key, v, _) in AUTO_PRESETS {
            for x in v {
                assert!(strengths.iter().any(|s| same(*s, x)), "{key}: {x}");
            }
        }
        // the default of the settings is a preset
        let s = Settings::default();
        assert_eq!(auto_name(Lang::En, &s), t(Lang::En, "tone-ap-balanced"));
        assert_eq!(eq_name(Lang::En, &s), t(Lang::En, "tone-eqp-flat"));
    }

    #[test]
    fn report_names_the_changes() {
        let s = Settings { auto_tone_enabled: true, ..Settings::default() };
        let r = ToneReport {
            file: vec![
                BandChange { hz: 125.0, measured_db: 5.0, applied_db: -3.2 },
                BandChange { hz: 4000.0, measured_db: -4.0, applied_db: 2.0 },
                BandChange { hz: 8000.0, measured_db: 0.0, applied_db: 0.2 },
            ],
            dynamics: Some((15.1, 8.3)),
            ..ToneReport::default()
        };
        let text = report_text(Lang::De, Some(&r), &s);
        assert!(text.contains("125 Hz 3 dB leiser, 4 kHz 2 dB lauter"), "{text}");
        assert!(!text.contains("8 kHz"), "{text}");
        assert!(text.contains("15,1") && text.contains("8,3"), "{text}");
        // no room switched on: said so
        assert!(text.contains(&t(Lang::De, "tone-report-no-room").to_string()), "{text}");
        assert_eq!(report_text(Lang::De, None, &s), t(Lang::De, "tone-report-off"));
    }
}
