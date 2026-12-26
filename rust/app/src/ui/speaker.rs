//! The loudspeaker emulation dialog (Settings menu, Ctrl+B): the source is
//! played through a device (engine::speaker) - one of the built-in devices,
//! an own one or own traits. Off by default; changes apply from the next
//! mix and the next opening of the control area or the live recording. Same
//! rules as the other dialogs: full-text list items, every control has an
//! accessible name and sits in its group box, the focused control is never
//! disabled, no State borrow is held while a modal dialog runs.
//!
//! Own frequency responses (1.11.0): "Load own frequency response" reads a
//! text file (engine::speaker::parse_response; nothing is downloaded), says
//! what it read, asks for a name, channels and radiation and stores it as an
//! own device. While a device with a curve is chosen, the lists of the
//! modelled response (lowest/highest note, bass lift, tone colour, housing)
//! are hidden and a read-only field describes the curve instead.

use super::*;
use crate::settings::{SpeakerSettings, UserSpeaker};
use engine::speaker::{
    Body, Channels, Character, Radiation, ResponseError, ResponseFile, ResponseFormat, Speaker, Volume, BOOSTS, DEVICES, HIGHS, LOWS,
};

/// Largest file read as a frequency response (bytes).
const MAX_CURVE_FILE: u64 = 20_000_000;

/// Text keys of the built-in devices (in the order of engine::speaker::DEVICES).
const DEVICE_KEYS: [&str; 9] = [
    "speaker-dev-bluetooth-small",
    "speaker-dev-bluetooth-large",
    "speaker-dev-bluetooth-mini",
    "speaker-dev-smartphone",
    "speaker-dev-laptop",
    "speaker-dev-tv",
    "speaker-dev-kitchen-radio",
    "speaker-dev-telephone",
    "speaker-dev-studio-monitor",
];

const CHARACTERS: [(Character, &str); 6] = [
    (Character::Neutral, "speaker-char-neutral"),
    (Character::Present, "speaker-char-present"),
    (Character::Mid, "speaker-char-mid"),
    (Character::Hollow, "speaker-char-hollow"),
    (Character::Dull, "speaker-char-dull"),
    (Character::Bright, "speaker-char-bright"),
];

const BODIES: [(Body, &str); 3] =
    [(Body::Calm, "speaker-body-calm"), (Body::Slight, "speaker-body-slight"), (Body::Strong, "speaker-body-strong")];

const VOLUMES: [(Volume, &str); 4] = [
    (Volume::Quiet, "speaker-vol-quiet"),
    (Volume::Normal, "speaker-vol-normal"),
    (Volume::Loud, "speaker-vol-loud"),
    (Volume::Max, "speaker-vol-max"),
];

const CHANNELS: [(Channels, &str); 3] =
    [(Channels::Mono, "speaker-ch-mono"), (Channels::Narrow, "speaker-ch-narrow"), (Channels::Stereo, "speaker-ch-stereo")];

const RADIATIONS: [(Radiation, &str); 3] = [
    (Radiation::Around, "speaker-rad-around"),
    (Radiation::Forward, "speaker-rad-forward"),
    (Radiation::Beam, "speaker-rad-beam"),
];

/// The same device (numbers within list precision; with a loaded curve: the
/// same curve, volume, channels and radiation).
fn same(a: &Speaker, b: &Speaker) -> bool {
    if a.response.is_some() || b.response.is_some() {
        return a.response == b.response && (a.volume, a.channels, a.radiation) == (b.volume, b.channels, b.radiation);
    }
    (a.low_hz - b.low_hz).abs() < 0.5
        && (a.bass_boost_db - b.bass_boost_db).abs() < 0.05
        && (a.high_hz - b.high_hz).abs() < 0.5
        && (a.character, a.body, a.volume, a.channels, a.radiation) == (b.character, b.body, b.volume, b.channels, b.radiation)
}

/// Name of the chosen device: a built-in one, an own one, else "own setting".
pub(super) fn device_name(lang: Lang, s: &Settings) -> String {
    let current = s.speaker.engine();
    if let Some(i) = DEVICES.iter().position(|d| same(&d.speaker, &current)) {
        return t(lang, DEVICE_KEYS[i]).to_string();
    }
    match s.user_speaker_presets.iter().find(|p| same(&p.speaker.engine(), &current)) {
        Some(p) => p.name.clone(),
        None => t(lang, "speaker-custom").to_string(),
    }
}

/// The live renderers' input (control area, live recording): the file's
/// mono sum, played through the device while the emulation is on. Kept for
/// the next opening with the same file and device (about half a second per
/// four minutes).
pub(super) fn live_mono(app: &App, audio: &Arc<AudioBuffer>) -> Arc<Vec<f32>> {
    let Some(device) = app.s.borrow().settings.speaker() else {
        return Arc::new(mix::downmix_to_mono(audio).channels.swap_remove(0));
    };
    if let Some((file, d, mono)) = &app.s.borrow().live_mono {
        if file.upgrade().is_some_and(|f| Arc::ptr_eq(&f, audio)) && *d == device {
            return mono.clone();
        }
    }
    let played = engine::speaker::process(&mix::downmix_to_mono(audio), &device);
    let mono = Arc::new(played.channels.into_iter().next().unwrap_or_default());
    app.s.borrow_mut().live_mono = Some((Arc::downgrade(audio), device, mono.clone()));
    mono
}

// ----------------------------------------------------------------- dialog

#[derive(Clone, PartialEq)]
enum Item {
    Builtin(usize),
    Own(String),
    Custom,
}

struct SpeakerEdit {
    items: Vec<Item>,
    /// Values behind the items of the number lists.
    lows: Vec<f64>,
    boosts: Vec<f64>,
    highs: Vec<f64>,
}

#[derive(Clone, Copy)]
struct SpeakerWidgets {
    dialog: Dialog,
    chk: CheckBox,
    ch_device: Choice,
    ch_low: Choice,
    ch_boost: Choice,
    ch_high: Choice,
    ch_character: Choice,
    ch_body: Choice,
    ch_volume: Choice,
    ch_channels: Choice,
    ch_radiation: Choice,
    btn_delete: Button,
    /// The lists of the modelled response with their labels (hidden while a
    /// device with a loaded curve is chosen).
    modelled: [(StaticText, Choice); 5],
    lbl_curve: StaticText,
    txt_curve: TextCtrl,
}

impl SpeakerWidgets {
    fn lists(&self) -> [Choice; 9] {
        [
            self.ch_device,
            self.ch_low,
            self.ch_boost,
            self.ch_high,
            self.ch_character,
            self.ch_body,
            self.ch_volume,
            self.ch_channels,
            self.ch_radiation,
        ]
    }
}

/// A label and a choice list inside a group box, named for screen readers.
fn boxed_choice(parent: &StaticBox, sizer: &StaticBoxSizer, lang: Lang, key: &str) -> (StaticText, Choice) {
    let label = StaticText::builder(parent).with_label(t(lang, key)).build();
    let choice = Choice::builder(parent).build();
    choice.set_accessibility_label(&plain(t(lang, key)));
    sizer.add(&label, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top | SizerFlag::Expand, 6);
    sizer.add(&choice, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Bottom | SizerFlag::Expand, 6);
    (label, choice)
}

fn low_item(lang: Lang, hz: f64) -> String {
    tf(lang, "speaker-low-item", &[("hz", tone::hz_text(lang, hz))])
}

fn high_item(lang: Lang, hz: f64) -> String {
    tf(lang, "speaker-high-item", &[("hz", tone::hz_text(lang, hz))])
}

fn boost_item(lang: Lang, db: f64) -> String {
    if db <= 0.05 {
        t(lang, "tone-off").to_string()
    } else {
        tf(lang, "tone-db-up", &[("db", i18n::number(lang, (db * 10.0).round() / 10.0))])
    }
}

pub(super) fn speaker_dialog(app: &App) {
    let lang = app.s.borrow().lang;
    let dialog = Dialog::builder(&app.w.frame, t(lang, "speaker-title"))
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .with_size(760, 820)
        .build();
    let root = BoxSizer::builder(Orientation::Vertical).build();
    let intro = StaticText::builder(&dialog).with_label(t(lang, "speaker-intro")).build();
    intro.wrap(720);
    root.add(&intro, 0, SizerFlag::All | SizerFlag::Expand, 8);

    // the device
    let sizer_dev = StaticBoxSizerBuilder::new_with_label(Orientation::Vertical, &dialog, t(lang, "speaker-group-device")).build();
    let box_dev = sizer_dev.get_static_box().expect("static box");
    let chk = CheckBox::builder(&box_dev).with_label(t(lang, "speaker-enable")).build();
    sizer_dev.add(&chk, 0, SizerFlag::All | SizerFlag::Expand, 6);
    let (_, ch_device) = boxed_choice(&box_dev, &sizer_dev, lang, "speaker-device");
    let btn_load = Button::builder(&box_dev).with_label(t(lang, "speaker-load")).build();
    sizer_dev.add(&btn_load, 0, SizerFlag::All, 6);
    root.add_sizer(&sizer_dev, 0, SizerFlag::All | SizerFlag::Expand, 6);

    // its traits (a loaded curve replaces the modelled response)
    let sizer_tr = StaticBoxSizerBuilder::new_with_label(Orientation::Vertical, &dialog, t(lang, "speaker-group-traits")).build();
    let box_tr = sizer_tr.get_static_box().expect("static box");
    let lbl_curve = StaticText::builder(&box_tr).with_label(t(lang, "speaker-curve")).build();
    let txt_curve = TextCtrl::builder(&box_tr).with_style(TextCtrlStyle::ReadOnly).build();
    txt_curve.set_accessibility_label(&plain(t(lang, "speaker-curve")));
    sizer_tr.add(&lbl_curve, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top | SizerFlag::Expand, 6);
    sizer_tr.add(&txt_curve, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Bottom | SizerFlag::Expand, 6);
    let low = boxed_choice(&box_tr, &sizer_tr, lang, "speaker-low");
    let boost = boxed_choice(&box_tr, &sizer_tr, lang, "speaker-boost");
    let high = boxed_choice(&box_tr, &sizer_tr, lang, "speaker-high");
    let character = boxed_choice(&box_tr, &sizer_tr, lang, "speaker-character");
    let body = boxed_choice(&box_tr, &sizer_tr, lang, "speaker-body");
    let (ch_low, ch_boost, ch_high, ch_character, ch_body) = (low.1, boost.1, high.1, character.1, body.1);
    let (_, ch_volume) = boxed_choice(&box_tr, &sizer_tr, lang, "speaker-volume");
    let (_, ch_channels) = boxed_choice(&box_tr, &sizer_tr, lang, "speaker-channels");
    let (_, ch_radiation) = boxed_choice(&box_tr, &sizer_tr, lang, "speaker-radiation");
    let btn_save = Button::builder(&box_tr).with_label(t(lang, "speaker-save")).build();
    let btn_delete = Button::builder(&box_tr).with_label(t(lang, "speaker-delete")).build();
    let row = BoxSizer::builder(Orientation::Horizontal).build();
    row.add(&btn_save, 0, SizerFlag::All, 4);
    row.add(&btn_delete, 0, SizerFlag::All, 4);
    sizer_tr.add_sizer(&row, 0, SizerFlag::All, 2);
    root.add_sizer(&sizer_tr, 1, SizerFlag::All | SizerFlag::Expand, 6);

    let btn_close = Button::builder(&dialog).with_id(ID_CANCEL).with_label(t(lang, "dlg-close")).build();
    root.add_sizer(&editors::button_row(&dialog, &[&btn_close]), 0, SizerFlag::All | SizerFlag::AlignRight, 4);
    dialog.set_sizer(root, true);
    dialog.set_escape_id(ID_CANCEL);

    let w = SpeakerWidgets {
        dialog,
        chk,
        ch_device,
        ch_low,
        ch_boost,
        ch_high,
        ch_character,
        ch_body,
        ch_volume,
        ch_channels,
        ch_radiation,
        btn_delete,
        modelled: [low, boost, high, character, body],
        lbl_curve,
        txt_curve,
    };
    let ed = Rc::new(RefCell::new(SpeakerEdit { items: Vec::new(), lows: Vec::new(), boosts: Vec::new(), highs: Vec::new() }));
    chk.set_value(app.s.borrow().settings.speaker_enabled);
    refresh(app, &w, &ed);

    {
        let app = app.clone();
        chk.on_toggled(move |_| {
            app.s.borrow_mut().settings.speaker_enabled = w.chk.is_checked();
            describe_off(&app, &w);
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        ch_device.on_selection_changed(move |_| {
            let Some(i) = w.ch_device.get_selection() else {
                return;
            };
            let item = ed.borrow().items.get(i as usize).cloned();
            let chosen = {
                let s = app.s.borrow();
                match item {
                    Some(Item::Builtin(k)) => Some(SpeakerSettings::from_engine(&DEVICES[k].speaker)),
                    Some(Item::Own(name)) => s.settings.user_speaker_presets.iter().find(|p| p.name == name).map(|p| p.speaker.clone()),
                    _ => None,
                }
            };
            if let Some(sp) = chosen {
                app.s.borrow_mut().settings.speaker = sp;
            }
            refresh(&app, &w, &ed);
        });
    }
    // the number lists
    for (choice, which) in [(ch_low, 0usize), (ch_boost, 1), (ch_high, 2)] {
        let (app, ed) = (app.clone(), ed.clone());
        choice.on_selection_changed(move |_| {
            let Some(k) = choice.get_selection() else {
                return;
            };
            let v = {
                let e = ed.borrow();
                [&e.lows, &e.boosts, &e.highs][which].get(k as usize).copied()
            };
            if let Some(v) = v {
                let mut s = app.s.borrow_mut();
                let sp = &mut s.settings.speaker;
                *[&mut sp.low_hz, &mut sp.bass_boost_db, &mut sp.high_hz][which] = v;
            }
            refresh_device(&app, &w, &ed);
        });
    }
    // the lists of kinds: (list, keys of its items, field)
    let kinds: [(Choice, Vec<&'static str>, fn(&mut SpeakerSettings) -> &mut String); 5] = [
        (ch_character, CHARACTERS.iter().map(|c| c.0.key()).collect(), |s| &mut s.character),
        (ch_body, BODIES.iter().map(|c| c.0.key()).collect(), |s| &mut s.body),
        (ch_volume, VOLUMES.iter().map(|c| c.0.key()).collect(), |s| &mut s.volume),
        (ch_channels, CHANNELS.iter().map(|c| c.0.key()).collect(), |s| &mut s.channels),
        (ch_radiation, RADIATIONS.iter().map(|c| c.0.key()).collect(), |s| &mut s.radiation),
    ];
    for (choice, keys, field) in kinds {
        let (app, ed) = (app.clone(), ed.clone());
        choice.on_selection_changed(move |_| {
            if let Some(key) = choice.get_selection().and_then(|k| keys.get(k as usize)) {
                *field(&mut app.s.borrow_mut().settings.speaker) = key.to_string();
            }
            refresh_device(&app, &w, &ed);
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        btn_load.on_click(move |_| load_curve(&app, &w, &ed));
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        btn_save.on_click(move |_| save_device(&app, &w, &ed));
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        btn_delete.on_click(move |_| delete_device(&app, &w, &ed));
    }
    chk.set_focus();
    dialog.show_modal();
    dialog.destroy();
    update_profile_label(app);
    save_settings(app);
}

/// "The loudspeaker emulation is switched off" on the lists while it is.
fn describe_off(app: &App, w: &SpeakerWidgets) {
    let (lang, on) = {
        let s = app.s.borrow();
        (s.lang, s.settings.speaker_enabled)
    };
    let note = if on { String::new() } else { t(lang, "speaker-is-off").to_string() };
    for c in w.lists() {
        c.set_accessibility_description(&note);
    }
    w.txt_curve.set_accessibility_description(&note);
}

/// Every list from the settings.
fn refresh(app: &App, w: &SpeakerWidgets, ed: &Rc<RefCell<SpeakerEdit>>) {
    let (lang, sp) = {
        let s = app.s.borrow();
        (s.lang, s.settings.speaker.engine())
    };
    {
        let mut e = ed.borrow_mut();
        let numbers: [(&Choice, &[f64], f64, fn(Lang, f64) -> String); 3] = [
            (&w.ch_low, &LOWS, sp.low_hz, low_item),
            (&w.ch_boost, &BOOSTS, sp.bass_boost_db, boost_item),
            (&w.ch_high, &HIGHS, sp.high_hz, high_item),
        ];
        let mut lists: Vec<Vec<f64>> = Vec::new();
        for (choice, values, current, text) in numbers {
            let list = editors::with_current(values, current);
            let items: Vec<String> = list.iter().map(|&v| text(lang, v)).collect();
            set_items(choice, &items, nearest(&list, current));
            lists.push(list);
        }
        e.highs = lists.pop().unwrap_or_default();
        e.boosts = lists.pop().unwrap_or_default();
        e.lows = lists.pop().unwrap_or_default();
    }
    fn kind<T: PartialEq + Copy>(choice: &Choice, lang: Lang, list: &[(T, &str)], current: T) {
        let items: Vec<String> = list.iter().map(|(_, key)| t(lang, key).to_string()).collect();
        set_items(choice, &items, list.iter().position(|(v, _)| *v == current).unwrap_or(0));
    }
    kind(&w.ch_character, lang, &CHARACTERS, sp.character);
    kind(&w.ch_body, lang, &BODIES, sp.body);
    kind(&w.ch_volume, lang, &VOLUMES, sp.volume);
    kind(&w.ch_channels, lang, &CHANNELS, sp.channels);
    kind(&w.ch_radiation, lang, &RADIATIONS, sp.radiation);
    refresh_device(app, w, ed);
    show_curve(app, w);
}

/// A device with a loaded curve: the lists of the modelled response hidden,
/// the curve described instead (and the other way round).
fn show_curve(app: &App, w: &SpeakerWidgets) {
    let (lang, curve) = {
        let s = app.s.borrow();
        (s.lang, s.settings.speaker.engine().response)
    };
    let on = curve.is_some();
    let mut focus_lost = false;
    for (label, choice) in &w.modelled {
        focus_lost |= on && choice.has_focus();
        label.show(!on);
        choice.show(!on);
    }
    focus_lost |= !on && w.txt_curve.has_focus();
    w.lbl_curve.show(on);
    w.txt_curve.show(on);
    w.txt_curve.set_value(&curve.map(|r| curve_summary(lang, &r)).unwrap_or_default());
    if focus_lost {
        w.ch_device.set_focus();
    }
    w.dialog.layout();
}

/// "43 Hz", "2,5 kHz" (frequencies of a loaded curve).
fn curve_hz(lang: Lang, hz: f64) -> String {
    if hz >= 1000.0 {
        format!("{} kHz", i18n::number(lang, (hz / 100.0).round() / 10.0))
    } else if hz >= 10.0 {
        format!("{} Hz", hz.round())
    } else {
        format!("{} Hz", i18n::number(lang, (hz * 10.0).round() / 10.0))
    }
}

/// A loaded curve in words: points, range, lowest note, largest lift and
/// deepest dip (from 2 dB).
fn curve_summary(lang: Lang, points: &[(f64, f64)]) -> String {
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return String::new();
    };
    let mut parts = vec![tf(
        lang,
        "speaker-curve-text",
        &[
            ("n", points.len().to_string()),
            ("from", curve_hz(lang, first.0)),
            ("to", curve_hz(lang, last.0)),
            ("low", curve_hz(lang, engine::speaker::response_low(points))),
        ],
    )];
    let ((peak_hz, peak_db), (dip_hz, dip_db)) = engine::speaker::response_extremes(points);
    let db = |v: f64| i18n::number(lang, (v.abs() * 10.0).round() / 10.0);
    if peak_db >= 2.0 {
        parts.push(tf(lang, "speaker-curve-peak", &[("db", db(peak_db)), ("hz", curve_hz(lang, peak_hz))]));
    }
    if dip_db <= -2.0 {
        parts.push(tf(lang, "speaker-curve-dip", &[("db", db(dip_db)), ("hz", curve_hz(lang, dip_hz))]));
    }
    parts.join(", ")
}

/// What was read from a file, in words (shown before it is stored).
fn load_summary(lang: Lang, file: &ResponseFile) -> String {
    let format = match file.format {
        ResponseFormat::Table => "speaker-format-table",
        ResponseFormat::GraphicEq => "speaker-format-graphic",
        ResponseFormat::ParametricEq => "speaker-format-parametric",
    };
    let mut parts = vec![tf(lang, "speaker-load-read", &[("pairs", file.pairs.to_string()), ("format", t(lang, format).to_string())])];
    if let Some((line, text)) = &file.first_skipped {
        parts.push(tf(
            lang,
            "speaker-load-skipped",
            &[("n", file.skipped.to_string()), ("line", line.to_string()), ("text", text.clone())],
        ));
    }
    if file.outside > 0 {
        parts.push(tf(lang, "speaker-load-outside", &[("n", file.outside.to_string())]));
    }
    parts.push(tf(lang, "speaker-load-curve", &[("curve", curve_summary(lang, &file.points))]));
    if let (Some(first), Some(last)) = (file.points.first(), file.points.last()) {
        if first.0 > 25.0 || last.0 < 18000.0 {
            parts.push(tf(lang, "speaker-load-edges", &[("from", curve_hz(lang, first.0)), ("to", curve_hz(lang, last.0))]));
        }
    }
    parts.join(" ")
}

/// Why a file is no frequency response, in words.
fn curve_error(lang: Lang, e: &ResponseError) -> String {
    let line = |bad: &Option<(usize, String)>| match bad {
        Some((n, text)) => format!(" {}", tf(lang, "speaker-load-error-line", &[("line", n.to_string()), ("text", text.clone())])),
        None => String::new(),
    };
    match e {
        ResponseError::Binary => t(lang, "speaker-load-error-binary").to_string(),
        ResponseError::Empty(bad) => format!("{}{}", t(lang, "speaker-load-error-empty"), line(bad)),
        ResponseError::TooFew(n, bad) => format!("{}{}", tf(lang, "speaker-load-error-few", &[("n", n.to_string())]), line(bad)),
        ResponseError::Narrow(lo, hi) => {
            tf(lang, "speaker-load-error-narrow", &[("from", curve_hz(lang, *lo)), ("to", curve_hz(lang, *hi))])
        }
    }
}

/// Name, channels and radiation of a loaded curve (an own dialog like
/// ask_name: wx's has English buttons); None = cancelled or no name.
fn ask_curve(app: &App, parent: &dyn WxWidget, summary: &str, default: &str) -> Option<(String, Channels, Radiation)> {
    let lang = app.s.borrow().lang;
    let defaults = Speaker::from_response(Vec::new());
    let dialog = Dialog::builder(parent, t(lang, "speaker-load-save-title")).build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let info = StaticText::builder(&dialog).with_label(summary).build();
    info.wrap(480);
    sizer.add(&info, 0, SizerFlag::All | SizerFlag::Expand, 10);
    let label = StaticText::builder(&dialog).with_label(t(lang, "speaker-load-name")).build();
    let edit = TextCtrl::builder(&dialog).with_value(default).build();
    edit.set_accessibility_label(&plain(t(lang, "speaker-load-name")));
    // (NVDA reads the description with the focused field: what was read)
    edit.set_accessibility_description(summary);
    sizer.add(&label, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top | SizerFlag::Expand, 10);
    sizer.add(&edit, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Bottom | SizerFlag::Expand, 10);
    let list = |key: &str, items: Vec<String>, selected: usize| {
        let label = StaticText::builder(&dialog).with_label(t(lang, key)).build();
        let choice = Choice::builder(&dialog).build();
        choice.set_accessibility_label(&plain(t(lang, key)));
        set_items(&choice, &items, selected);
        sizer.add(&label, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top | SizerFlag::Expand, 10);
        sizer.add(&choice, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Bottom | SizerFlag::Expand, 10);
        choice
    };
    let ch_channels = list(
        "speaker-channels",
        CHANNELS.iter().map(|c| t(lang, c.1).to_string()).collect(),
        CHANNELS.iter().position(|c| c.0 == defaults.channels).unwrap_or(0),
    );
    let ch_radiation = list(
        "speaker-radiation",
        RADIATIONS.iter().map(|c| t(lang, c.1).to_string()).collect(),
        RADIATIONS.iter().position(|c| c.0 == defaults.radiation).unwrap_or(0),
    );
    let buttons = BoxSizer::builder(Orientation::Horizontal).build();
    let ok_button = Button::builder(&dialog).with_id(ID_OK).with_label(t(lang, "btn-ok")).build();
    let cancel_button = Button::builder(&dialog).with_id(ID_CANCEL).with_label(t(lang, "btn-cancel-dialog")).build();
    buttons.add(&ok_button, 0, SizerFlag::All, 6);
    buttons.add(&cancel_button, 0, SizerFlag::All, 6);
    sizer.add_sizer(&buttons, 0, SizerFlag::All | SizerFlag::AlignRight, 4);
    dialog.set_sizer_and_fit(sizer, true);
    ok_button.set_default();
    dialog.set_escape_id(ID_CANCEL);
    edit.set_focus();
    edit.select_all();
    let ok = dialog.show_modal() == ID_OK;
    let name = edit.get_value().trim().to_string();
    let channels = ch_channels.get_selection().and_then(|i| CHANNELS.get(i as usize)).map_or(defaults.channels, |c| c.0);
    let radiation = ch_radiation.get_selection().and_then(|i| RADIATIONS.get(i as usize)).map_or(defaults.radiation, |c| c.0);
    dialog.destroy();
    (ok && !name.is_empty()).then_some((name, channels, radiation))
}

/// "Load own frequency response": the file, what was read, name, channels
/// and radiation; stored as an own device and chosen.
fn load_curve(app: &App, w: &SpeakerWidgets, ed: &Rc<RefCell<SpeakerEdit>>) {
    let (lang, dir) = {
        let s = app.s.borrow();
        (s.lang, s.settings.last_dir.clone().unwrap_or_default())
    };
    let fd = FileDialog::builder(&w.dialog)
        .with_message(t(lang, "speaker-load-title"))
        .with_wildcard(t(lang, "speaker-load-filter"))
        .with_default_dir(&dir)
        .with_style(FileDialogStyle::Open | FileDialogStyle::FileMustExist)
        .build();
    if fd.show_modal() != ID_OK {
        return;
    }
    let Some(path) = fd.get_path().map(PathBuf::from) else {
        return;
    };
    let fail = |text: String| message(&w.dialog, &text, t(lang, "error-title"), true);
    if let Ok(m) = std::fs::metadata(&path) {
        if m.len() > MAX_CURVE_FILE {
            fail(tf(lang, "speaker-load-error-big", &[("mb", i18n::number(lang, (m.len() as f64 / 1e5).round() / 10.0))]));
            return;
        }
    }
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            fail(tf(lang, "speaker-load-error-read", &[("error", e.to_string())]));
            return;
        }
    };
    let file = match engine::speaker::parse_response(&bytes) {
        Ok(f) => f,
        Err(e) => {
            fail(curve_error(lang, &e));
            return;
        }
    };
    let stem = path.file_stem().map(|s| s.to_string_lossy().trim().to_string()).unwrap_or_default();
    let Some((name, channels, radiation)) = ask_curve(app, &w.dialog, &load_summary(lang, &file), &stem) else {
        return;
    };
    let clash = app.s.borrow().settings.user_speaker_presets.iter().any(|p| p.name.to_lowercase() == name.to_lowercase());
    if clash && !confirm(app, &w.dialog, &tf(lang, "speaker-overwrite", &[("name", name.clone())])) {
        return;
    }
    let speaker = SpeakerSettings::from_engine(&Speaker { channels, radiation, ..Speaker::from_response(file.points) });
    let on = {
        let mut s = app.s.borrow_mut();
        let list = &mut s.settings.user_speaker_presets;
        list.retain(|p| p.name.to_lowercase() != name.to_lowercase());
        list.push(UserSpeaker { name: name.clone(), speaker: speaker.clone() });
        list.sort_by_key(|p| p.name.to_lowercase());
        s.settings.speaker = speaker;
        s.settings.speaker_enabled
    };
    refresh(app, w, ed);
    save_settings(app);
    let mut text = tf(lang, "speaker-loaded", &[("name", name)]);
    if !on {
        text.push(' ');
        text.push_str(t(lang, "speaker-loaded-off"));
    }
    message(&w.dialog, &text, t(lang, "app-title"), false);
    w.ch_device.set_focus();
}

/// The device list: built-in, own, and "own setting" when the traits match none.
fn refresh_device(app: &App, w: &SpeakerWidgets, ed: &Rc<RefCell<SpeakerEdit>>) {
    describe_off(app, w);
    let (items, texts, selected) = {
        let s = app.s.borrow();
        let lang = s.lang;
        let current = s.settings.speaker.engine();
        let mut items: Vec<Item> = (0..DEVICES.len()).map(Item::Builtin).collect();
        items.extend(s.settings.user_speaker_presets.iter().map(|p| Item::Own(p.name.clone())));
        let selected = items.iter().position(|it| match it {
            Item::Builtin(k) => same(&DEVICES[*k].speaker, &current),
            Item::Own(name) => s.settings.user_speaker_presets.iter().any(|p| p.name == *name && same(&p.speaker.engine(), &current)),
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
                Item::Builtin(k) => t(lang, DEVICE_KEYS[*k]).to_string(),
                Item::Own(name) => tf(lang, "speaker-own", &[("name", name.clone())]),
                Item::Custom => t(lang, "speaker-custom").to_string(),
            })
            .collect();
        (items, texts, selected)
    };
    let own = matches!(items[selected], Item::Own(_));
    set_items(&w.ch_device, &texts, selected);
    ed.borrow_mut().items = items;
    enable_unless_focused(&w.btn_delete, own);
}

fn save_device(app: &App, w: &SpeakerWidgets, ed: &Rc<RefCell<SpeakerEdit>>) {
    let lang = app.s.borrow().lang;
    let Some(name) = ask_name(app, &w.dialog, t(lang, "speaker-save-title"), t(lang, "speaker-save-question"), "") else {
        return;
    };
    let clash = app.s.borrow().settings.user_speaker_presets.iter().any(|p| p.name.to_lowercase() == name.to_lowercase());
    if clash && !confirm(app, &w.dialog, &tf(lang, "speaker-overwrite", &[("name", name.clone())])) {
        return;
    }
    {
        let mut s = app.s.borrow_mut();
        let speaker = s.settings.speaker.clone();
        let list = &mut s.settings.user_speaker_presets;
        list.retain(|p| p.name.to_lowercase() != name.to_lowercase());
        list.push(UserSpeaker { name: name.clone(), speaker });
        list.sort_by_key(|p| p.name.to_lowercase());
    }
    refresh_device(app, w, ed);
    save_settings(app);
    message(&w.dialog, &tf(lang, "speaker-saved", &[("name", name)]), t(lang, "app-title"), false);
    w.ch_device.set_focus();
}

fn delete_device(app: &App, w: &SpeakerWidgets, ed: &Rc<RefCell<SpeakerEdit>>) {
    let lang = app.s.borrow().lang;
    let name = {
        let e = ed.borrow();
        match w.ch_device.get_selection().and_then(|i| e.items.get(i as usize)) {
            Some(Item::Own(n)) => n.clone(),
            _ => return,
        }
    };
    if !confirm(app, &w.dialog, &tf(lang, "speaker-delete-question", &[("name", name.clone())])) {
        return;
    }
    app.s.borrow_mut().settings.user_speaker_presets.retain(|p| p.name != name);
    w.ch_device.set_focus();
    refresh_device(app, w, ed);
    save_settings(app);
    message(&w.dialog, &tf(lang, "speaker-deleted", &[("name", name)]), t(lang, "app-title"), false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_texts_follow_the_engine() {
        for (d, key) in DEVICES.iter().zip(DEVICE_KEYS) {
            assert_eq!(key.strip_prefix("speaker-dev-"), Some(d.key));
        }
        // every kind has its text, in the engine's order
        assert!(CHARACTERS.iter().map(|c| c.0).eq(Character::ALL.iter().copied()));
        assert!(BODIES.iter().map(|c| c.0).eq(Body::ALL.iter().copied()));
        assert!(VOLUMES.iter().map(|c| c.0).eq(Volume::ALL.iter().copied()));
        assert!(CHANNELS.iter().map(|c| c.0).eq(Channels::ALL.iter().copied()));
        assert!(RADIATIONS.iter().map(|c| c.0).eq(Radiation::ALL.iter().copied()));
        for (k, key) in CHARACTERS.iter().map(|c| (c.0.key(), c.1)) {
            assert_eq!(key.strip_prefix("speaker-char-"), Some(k));
        }
    }

    #[test]
    fn names_of_the_settings() {
        // the default is the first device
        let mut s = Settings::default();
        assert_eq!(device_name(Lang::En, &s), t(Lang::En, DEVICE_KEYS[0]));
        s.speaker = SpeakerSettings::from_engine(&engine::speaker::find_device("telephone").unwrap());
        assert_eq!(device_name(Lang::De, &s), "Telefon");
        s.speaker.volume = "max".into();
        assert_eq!(device_name(Lang::De, &s), t(Lang::De, "speaker-custom"));
        s.user_speaker_presets.push(UserSpeaker { name: "Laut".into(), speaker: s.speaker.clone() });
        assert_eq!(device_name(Lang::De, &s), "Laut");
        // a loaded curve: its own device; with other channels an own setting
        let curve = engine::speaker::parse_response(b"20 -12\n80 3\n1000 0\n5000 -2\n20000 -9\n").unwrap();
        s.speaker = SpeakerSettings::from_engine(&Speaker::from_response(curve.points));
        assert_eq!(device_name(Lang::De, &s), t(Lang::De, "speaker-custom"));
        s.user_speaker_presets.push(UserSpeaker { name: "Meine Box".into(), speaker: s.speaker.clone() });
        assert_eq!(device_name(Lang::De, &s), "Meine Box");
        s.speaker.channels = "stereo".into();
        assert_eq!(device_name(Lang::De, &s), t(Lang::De, "speaker-custom"));
        // the boost list's texts
        assert_eq!(boost_item(Lang::De, 0.0), "aus");
        assert_eq!(boost_item(Lang::De, 6.0), "6 dB lauter");
        assert_eq!(high_item(Lang::De, 3400.0), "Höhen bis 3,4 kHz hinauf");
    }

    /// What the dialogs say about a loaded curve and about files that are none.
    #[test]
    fn curve_texts() {
        assert_eq!(curve_hz(Lang::De, 43.2), "43 Hz");
        assert_eq!(curve_hz(Lang::De, 2512.0), "2,5 kHz");
        assert_eq!(curve_hz(Lang::En, 1.25), "1.3 Hz");
        let file = engine::speaker::parse_response(b"* REW\n100 -20\n200 -3\n1000 0\n2000 5\n4000 0\nunsinn\n5000 x\n9000 -1\n30000 0\n").unwrap();
        let text = load_summary(Lang::De, &file);
        assert!(text.starts_with("Gelesen: 7 Einträge aus einer Tabelle (Frequenz und dB je Zeile)."), "{text}");
        assert!(text.contains("Übersprungene Zeilen: 1, die erste ist Zeile 8: „5000 x“."), "{text}");
        assert!(text.contains("Weggelassene Werte außerhalb von 1 Hz bis 24 kHz: 1."), "{text}");
        // (relative to the mean of 300 Hz ... 3 kHz, 0.8 dB here)
        assert!(text.contains("stärkste Anhebung 4,2 dB bei 2 kHz"), "{text}");
        assert!(text.contains("Die Datei reicht nur von 100 Hz bis 9 kHz"), "{text}");
        let e = engine::speaker::parse_response(b"Frequenz dB\n1000\n").unwrap_err();
        assert!(curve_error(Lang::De, &e).ends_with("Zeile 2 ist nicht lesbar: „1000“."), "{}", curve_error(Lang::De, &e));
        let e = engine::speaker::parse_response(b"100 0\n120 1\n150 0\n").unwrap_err();
        assert!(curve_error(Lang::De, &e).starts_with("Die Werte reichen nur von 100 Hz bis 150 Hz."));
        assert!(curve_error(Lang::En, &engine::speaker::ResponseError::Binary).starts_with("This is not a text file."));
    }
}
