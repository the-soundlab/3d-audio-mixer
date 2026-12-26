//! Dialogs of the Settings menu: effect strengths, own paths, own rooms.
//! Same rules as the main window: full-text list items, every control has
//! an accessible name, the focused control is never disabled, no State
//! borrow is held while a modal dialog runs.

use super::*;
use crate::settings::{PathPoint, UserPath, UserRoom, MAX_PATH_POINTS};
use engine::path::Route;

/// Close button of the editors (own id, so closing can ask about unsaved
/// changes; Escape and the window's close box use it too).
const ID_DLG_CLOSE: i32 = ID_HIGHEST + 3000;

pub(super) fn button_row(dialog: &Dialog, buttons: &[&Button]) -> BoxSizer {
    let row = BoxSizer::builder(Orientation::Horizontal).build();
    for b in buttons {
        row.add(*b, 0, SizerFlag::All, 4);
    }
    let _ = dialog;
    row
}

/// A label and a choice list below it, named for screen readers.
pub(super) fn labelled_choice(dialog: &Dialog, sizer: &BoxSizer, lang: Lang, key: &str) -> (StaticText, Choice) {
    let label = StaticText::builder(dialog).with_label(t(lang, key)).build();
    let choice = Choice::builder(dialog).build();
    choice.set_accessibility_label(&plain(t(lang, key)));
    sizer.add(&label, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top | SizerFlag::Expand, 8);
    sizer.add(&choice, 0, SizerFlag::All | SizerFlag::Expand, 6);
    (label, choice)
}

/// `values` plus `current` if it isn't one of them (a value typed into the
/// settings file stays selectable).
pub(super) fn with_current(values: &[f64], current: f64) -> Vec<f64> {
    let mut v = values.to_vec();
    if !v.iter().any(|x| (x - current).abs() < 1e-9) {
        v.push(current);
        v.sort_by(|a, b| a.total_cmp(b));
    }
    v
}

// ---------------------------------------------------------------- effects

pub(super) fn edit_effects(app: &App) {
    let (lang, doppler, gain) = {
        let s = app.s.borrow();
        (s.lang, s.settings.doppler, s.settings.reverb_gain_db)
    };
    let dialog = Dialog::builder(&app.w.frame, t(lang, "effects-title")).build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let (lbl_doppler, ch_doppler) = labelled_choice(&dialog, &sizer, lang, "effects-doppler");
    let (lbl_gain, ch_gain) = labelled_choice(&dialog, &sizer, lang, "effects-reverb");
    lbl_doppler.wrap(520);
    lbl_gain.wrap(520);
    let doppler_values = with_current(&DOPPLER_LEVELS, doppler);
    let items: Vec<String> = doppler_values.iter().map(|&d| doppler_text(lang, d)).collect();
    set_items(&ch_doppler, &items, nearest(&doppler_values, doppler));
    let gain_steps: Vec<f64> = REVERB_GAINS.iter().map(|g| g.0).collect();
    let gain_values = with_current(&gain_steps, gain);
    let items: Vec<String> = gain_values.iter().map(|&g| reverb_gain_text(lang, g)).collect();
    set_items(&ch_gain, &items, nearest(&gain_values, gain));

    let ok = Button::builder(&dialog).with_id(ID_OK).with_label(t(lang, "btn-ok")).build();
    let cancel = Button::builder(&dialog).with_id(ID_CANCEL).with_label(t(lang, "btn-cancel-dialog")).build();
    sizer.add_sizer(&button_row(&dialog, &[&ok, &cancel]), 0, SizerFlag::All | SizerFlag::AlignRight, 6);
    dialog.set_sizer_and_fit(sizer, true);
    ok.set_default();
    dialog.set_escape_id(ID_CANCEL);
    ch_doppler.set_focus();
    let accepted = dialog.show_modal() == ID_OK;
    let picked_doppler = ch_doppler.get_selection().map(|i| doppler_values[i as usize]);
    let picked_gain = ch_gain.get_selection().map(|i| gain_values[i as usize]);
    dialog.destroy();
    if !accepted {
        return;
    }
    {
        let mut s = app.s.borrow_mut();
        if let Some(d) = picked_doppler {
            s.settings.doppler = d;
        }
        if let Some(g) = picked_gain {
            s.settings.reverb_gain_db = g;
        }
    }
    update_profile_label(app);
    save_settings(app);
}

// ------------------------------------------------------------------ paths

/// Distances offered for a path point (m).
const PATH_DISTANCES: &[f64] =
    &[0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 3.5, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 12.0, 15.0, 20.0, 25.0, 30.0];

#[derive(Clone, PartialEq)]
enum PathSource {
    New,
    Own(String),
    Template(&'static str),
}

struct PathEdit {
    /// Name of the own path being changed (None: a new one).
    original: Option<String>,
    points: Vec<PathPoint>,
    selected: usize,
    dirty: bool,
    /// Recorded live: the points keep their times and can't be changed.
    recorded: bool,
    sources: Vec<PathSource>,
    distances: Vec<f64>,
    heights: Vec<f64>,
    /// The heights the list shows for the selected point (the middle: none
    /// below the ears - that is the body, since 1.10.0).
    shown_heights: Vec<f64>,
}

#[derive(Clone, Copy)]
struct PathWidgets {
    dialog: Dialog,
    ch_which: Choice,
    name: TextCtrl,
    list: ListBox,
    ch_angle: Choice,
    ch_distance: Choice,
    ch_height: Choice,
    ch_route: Choice,
    lbl_length: StaticText,
    btn_add: Button,
    btn_remove: Button,
    btn_up: Button,
    btn_down: Button,
    btn_delete: Button,
}

fn route_key(route: &str) -> &'static str {
    match Route::from_key(route).unwrap_or(Route::Shortest) {
        Route::Shortest => "route-shortest",
        Route::Clockwise => "route-cw",
        Route::CounterClockwise => "route-ccw",
        Route::Straight => "route-straight",
    }
}

/// "Mitte (wie Mono, im Kopf)" or "Mitte, 2 Meter über den Ohren".
pub(super) fn centre_text(lang: Lang, height: f64) -> String {
    if height.abs() < 1e-9 {
        t(lang, "point-centre").to_string()
    } else {
        tf(lang, "point-centre-at", &[("height", height_text(lang, height))])
    }
}

fn point_text(lang: Lang, index: usize, p: &PathPoint) -> String {
    let place = if p.centre {
        centre_text(lang, p.height)
    } else {
        format!("{}, {}, {}", angle_text(lang, p.angle), distance_away_text(lang, p.distance), height_text(lang, p.height))
    };
    if let Some(time) = p.time {
        let s = i18n::number(lang, (time * 10.0).round() / 10.0);
        return tf(lang, "paths-point-timed", &[("n", (index + 1).to_string()), ("s", s), ("where", place)]);
    }
    if index == 0 {
        tf(lang, "paths-point-first", &[("n", "1".into()), ("where", place)])
    } else {
        tf(
            lang,
            "paths-point",
            &[("n", (index + 1).to_string()), ("where", place), ("route", t(lang, route_key(&p.route)).to_string())],
        )
    }
}

pub(super) fn edit_paths(app: &App) {
    if app.s.borrow().job.is_some() {
        return;
    }
    let lang = app.s.borrow().lang;
    let dialog = Dialog::builder(&app.w.frame, t(lang, "paths-title"))
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .with_size(720, 760)
        .build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let (_, ch_which) = labelled_choice(&dialog, &sizer, lang, "paths-which");
    let lbl_name = StaticText::builder(&dialog).with_label(t(lang, "paths-name")).build();
    let name = TextCtrl::builder(&dialog).build();
    name.set_accessibility_label(&plain(t(lang, "paths-name")));
    sizer.add(&lbl_name, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, 8);
    sizer.add(&name, 0, SizerFlag::All | SizerFlag::Expand, 6);
    let lbl_points = StaticText::builder(&dialog).with_label(t(lang, "paths-points")).build();
    let list = ListBox::builder(&dialog).build();
    list.set_accessibility_label(&plain(t(lang, "paths-points")));
    sizer.add(&lbl_points, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, 8);
    sizer.add(&list, 1, SizerFlag::All | SizerFlag::Expand, 6);
    let (_, ch_angle) = labelled_choice(&dialog, &sizer, lang, "paths-angle");
    let (_, ch_distance) = labelled_choice(&dialog, &sizer, lang, "paths-distance");
    let (_, ch_height) = labelled_choice(&dialog, &sizer, lang, "paths-height");
    let (_, ch_route) = labelled_choice(&dialog, &sizer, lang, "paths-route");
    let btn_add = Button::builder(&dialog).with_label(t(lang, "paths-add")).build();
    let btn_remove = Button::builder(&dialog).with_label(t(lang, "paths-remove")).build();
    let btn_up = Button::builder(&dialog).with_label(t(lang, "paths-up")).build();
    let btn_down = Button::builder(&dialog).with_label(t(lang, "paths-down")).build();
    sizer.add_sizer(&button_row(&dialog, &[&btn_add, &btn_remove, &btn_up, &btn_down]), 0, SizerFlag::All, 4);
    let lbl_length = StaticText::builder(&dialog).with_label("-").build();
    sizer.add(&lbl_length, 0, SizerFlag::All | SizerFlag::Expand, 8);
    let btn_save = Button::builder(&dialog).with_label(t(lang, "paths-save")).build();
    let btn_delete = Button::builder(&dialog).with_label(t(lang, "paths-delete")).build();
    let btn_close = Button::builder(&dialog).with_id(ID_DLG_CLOSE).with_label(t(lang, "dlg-close")).build();
    sizer.add_sizer(&button_row(&dialog, &[&btn_save, &btn_delete, &btn_close]), 0, SizerFlag::All | SizerFlag::AlignRight, 4);
    dialog.set_sizer(sizer, true);
    dialog.set_escape_id(ID_DLG_CLOSE);

    let pw = PathWidgets {
        dialog,
        ch_which,
        name,
        list,
        ch_angle,
        ch_distance,
        ch_height,
        ch_route,
        lbl_length,
        btn_add,
        btn_remove,
        btn_up,
        btn_down,
        btn_delete,
    };
    set_items(&ch_angle, &angle_items(lang, true), 0);
    let distance_items: Vec<String> = PATH_DISTANCES.iter().map(|&d| meters_text(lang, d)).collect();
    set_items(&ch_distance, &distance_items, 0);
    let mut heights = steps(HEIGHT_MIN, HEIGHT_MAX, SLIDER_STEP);
    heights.reverse();
    let route_items: Vec<String> = Route::ALL.iter().map(|r| t(lang, route_key(r.key())).to_string()).collect();
    set_items(&ch_route, &route_items, 0);

    // Start: the selected own path, else a new one from the selected example.
    let (start, points) = {
        let s = app.s.borrow();
        let points = paths::points_for(&s.settings, &s.settings.path)
            .or_else(|| paths::points_for(&s.settings, paths::DEFAULT_KEY))
            .unwrap_or_default();
        match s.settings.path.strip_prefix("own:") {
            Some(n) if s.settings.user_paths.iter().any(|p| p.name == n) => (PathSource::Own(n.to_string()), points),
            _ => (PathSource::New, points),
        }
    };
    let ed = Rc::new(RefCell::new(PathEdit {
        original: None,
        recorded: settings::is_recorded(&points),
        points,
        selected: 0,
        dirty: false,
        sources: Vec::new(),
        distances: PATH_DISTANCES.to_vec(),
        shown_heights: heights.clone(),
        heights,
    }));
    if let PathSource::Own(n) = &start {
        ed.borrow_mut().original = Some(n.clone());
        name.change_value(n);
    }
    fill_path_sources(app, &pw, &ed, &start);
    refresh_points(app, &pw, &ed);

    // --- events
    {
        let (app, ed) = (app.clone(), ed.clone());
        ch_which.on_selection_changed(move |_| {
            let Some(i) = pw.ch_which.get_selection() else {
                return;
            };
            let source = ed.borrow().sources.get(i as usize).cloned();
            let Some(source) = source else { return };
            if !ask_save_path(&app, &pw, &ed) {
                // stay with the unsaved path
                let current = current_source(&ed);
                let index = ed.borrow().sources.iter().position(|s| *s == current).unwrap_or(0);
                pw.ch_which.set_selection(index as u32);
                return;
            }
            load_path_source(&app, &pw, &ed, &source);
        });
    }
    {
        let ed = ed.clone();
        name.on_text_changed(move |_| ed.borrow_mut().dirty = true);
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        list.on_selection_changed(move |_| {
            if let Some(i) = pw.list.get_selection() {
                ed.borrow_mut().selected = i as usize;
                refresh_point_controls(&app, &pw, &ed);
            }
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        ch_angle.on_selection_changed(move |_| {
            if let Some(i) = pw.ch_angle.get_selection() {
                change_point(&app, &pw, &ed, |p, _| match (i as usize).checked_sub(1) {
                    // (the middle keeps its height, but not below the ears)
                    None => {
                        p.centre = true;
                        p.height = p.height.max(0.0);
                    }
                    Some(k) => {
                        p.centre = false;
                        p.angle = ANGLES[k];
                    }
                });
                refresh_point_controls(&app, &pw, &ed); // the distance doesn't apply in the middle
            }
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        ch_distance.on_selection_changed(move |_| {
            if let Some(i) = pw.ch_distance.get_selection() {
                change_point(&app, &pw, &ed, |p, e| p.distance = e.distances[i as usize]);
                refresh_point_controls(&app, &pw, &ed); // steepness marks of the heights
            }
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        ch_height.on_selection_changed(move |_| {
            if let Some(i) = pw.ch_height.get_selection() {
                change_point(&app, &pw, &ed, |p, e| {
                    if let Some(&h) = e.shown_heights.get(i as usize) {
                        p.height = h;
                    }
                });
            }
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        ch_route.on_selection_changed(move |_| {
            if let Some(i) = pw.ch_route.get_selection() {
                change_point(&app, &pw, &ed, |p, _| p.route = Route::ALL[i as usize].key().to_string());
            }
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        btn_add.on_click(move |_| {
            let lang = app.s.borrow().lang;
            if ed.borrow().recorded {
                return;
            }
            let full = ed.borrow().points.len() >= MAX_PATH_POINTS;
            if full {
                message(
                    &pw.dialog,
                    &tf(lang, "paths-max-points", &[("n", MAX_PATH_POINTS.to_string())]),
                    t(lang, "app-title"),
                    false,
                );
                return;
            }
            {
                let mut e = ed.borrow_mut();
                let at = e.selected.min(e.points.len().saturating_sub(1));
                let mut p = e.points.get(at).cloned().unwrap_or_default();
                // a quarter turn further, the shortest way (out of the middle: the same direction)
                if !p.centre {
                    p.angle = (p.angle + 90.0).rem_euclid(360.0);
                }
                p.centre = false;
                p.route = Route::Shortest.key().into();
                let index = if e.points.is_empty() { 0 } else { at + 1 };
                e.points.insert(index, p);
                e.selected = index;
                e.dirty = true;
            }
            refresh_points(&app, &pw, &ed);
            pw.list.set_focus();
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        btn_remove.on_click(move |_| {
            {
                let mut e = ed.borrow_mut();
                if e.points.len() <= 1 || e.recorded {
                    return;
                }
                let i = e.selected.min(e.points.len() - 1);
                e.points.remove(i);
                e.selected = i.min(e.points.len() - 1);
                e.dirty = true;
            }
            refresh_points(&app, &pw, &ed);
            pw.list.set_focus();
        });
    }
    for (button, up) in [(btn_up, true), (btn_down, false)] {
        let (app, ed) = (app.clone(), ed.clone());
        button.on_click(move |_| {
            {
                let mut e = ed.borrow_mut();
                if e.recorded {
                    return;
                }
                let i = e.selected;
                let j = if up { i.checked_sub(1) } else { (i + 1 < e.points.len()).then_some(i + 1) };
                let Some(j) = j else { return };
                e.points.swap(i, j);
                e.selected = j;
                e.dirty = true;
            }
            refresh_points(&app, &pw, &ed);
            pw.list.set_focus();
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        btn_save.on_click(move |_| {
            save_path(&app, &pw, &ed);
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        btn_delete.on_click(move |_| delete_path(&app, &pw, &ed));
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        btn_close.on_click(move |_| {
            if ask_save_path(&app, &pw, &ed) {
                pw.dialog.end_modal(ID_DLG_CLOSE);
            }
        });
    }
    ch_which.set_focus();
    dialog.show_modal();
    dialog.destroy();
}

fn current_source(ed: &Rc<RefCell<PathEdit>>) -> PathSource {
    match &ed.borrow().original {
        Some(n) => PathSource::Own(n.clone()),
        None => PathSource::New,
    }
}

/// The "Path:" list: new path, own paths, templates.
fn fill_path_sources(app: &App, pw: &PathWidgets, ed: &Rc<RefCell<PathEdit>>, select: &PathSource) {
    let (items, sources) = {
        let s = app.s.borrow();
        let lang = s.lang;
        let mut items = vec![t(lang, "paths-new").to_string()];
        let mut sources = vec![PathSource::New];
        for p in &s.settings.user_paths {
            items.push(p.name.clone());
            sources.push(PathSource::Own(p.name.clone()));
        }
        for e in paths::EXAMPLES {
            items.push(tf(lang, "paths-template", &[("name", t(lang, &format!("path-ex-{}", e.key)).to_string())]));
            sources.push(PathSource::Template(e.key));
        }
        (items, sources)
    };
    let index = sources.iter().position(|s| s == select).unwrap_or(0);
    set_items(&pw.ch_which, &items, index);
    ed.borrow_mut().sources = sources;
}

fn load_path_source(app: &App, pw: &PathWidgets, ed: &Rc<RefCell<PathEdit>>, source: &PathSource) {
    let (original, name, points) = {
        let s = app.s.borrow();
        match source {
            PathSource::Own(n) => {
                let points = s.settings.user_paths.iter().find(|p| p.name == *n).map(|p| p.points.clone()).unwrap_or_default();
                (Some(n.clone()), n.clone(), points)
            }
            PathSource::Template(k) => {
                let points = paths::EXAMPLES.iter().find(|e| e.key == *k).map(|e| e.points()).unwrap_or_default();
                (None, String::new(), points)
            }
            PathSource::New => (None, String::new(), paths::points_for(&s.settings, paths::DEFAULT_KEY).unwrap_or_default()),
        }
    };
    {
        let mut e = ed.borrow_mut();
        e.original = original;
        e.recorded = settings::is_recorded(&points);
        e.points = if points.is_empty() { vec![PathPoint::default()] } else { points };
        e.selected = 0;
    }
    pw.name.change_value(&name);
    let index = {
        let mut e = ed.borrow_mut();
        e.dirty = false;
        e.sources.iter().position(|s| s == source).unwrap_or(0)
    };
    pw.ch_which.set_selection(index as u32);
    refresh_points(app, pw, ed);
}

/// Rebuilds the point list and everything depending on it.
fn refresh_points(app: &App, pw: &PathWidgets, ed: &Rc<RefCell<PathEdit>>) {
    let lang = app.s.borrow().lang;
    let (texts, selected, length) = {
        let e = ed.borrow();
        let texts: Vec<String> = e.points.iter().enumerate().map(|(i, p)| point_text(lang, i, p)).collect();
        (texts, e.selected.min(e.points.len().saturating_sub(1)), paths::length(&e.points))
    };
    let refs: Vec<&str> = texts.iter().map(|s| s.as_str()).collect();
    pw.list.set_items(&refs);
    if !texts.is_empty() {
        pw.list.set_selection(selected as u32, true);
    }
    let mut length_text = tf(lang, "paths-length", &[("m", i18n::number(lang, (length * 10.0).round() / 10.0))]);
    if ed.borrow().recorded {
        length_text.push(' ');
        length_text.push_str(t(lang, "paths-recorded-note"));
    }
    pw.lbl_length.set_label(&length_text);
    pw.list.set_accessibility_description(&length_text);
    refresh_point_controls(app, pw, ed);
}

/// Shows the selected point in the choice lists; enables the buttons that
/// make sense (never disabling the focused one).
fn refresh_point_controls(app: &App, pw: &PathWidgets, ed: &Rc<RefCell<PathEdit>>) {
    let (lang, height_correction) = {
        let s = app.s.borrow();
        (s.lang, current_options(&s).height_correction)
    };
    let e = ed.borrow();
    let Some(p) = e.points.get(e.selected) else {
        return;
    };
    pw.ch_angle.set_selection(angle_index(p.angle, p.centre, true) as u32);
    pw.ch_distance.set_selection(nearest(&e.distances, p.distance) as u32);
    let d = p.distance;
    let shown: Vec<f64> = e.heights.iter().copied().filter(|&h| !p.centre || h >= -1e-9).collect();
    let height_items: Vec<String> = shown
        .iter()
        .map(|&h| {
            let mut text = height_text(lang, h);
            if !p.centre && hrtf::hrtf_elevation_limited(h.atan2(d), height_correction) {
                text.push(' ');
                text.push_str(t(lang, "height-steep-short"));
            }
            text
        })
        .collect();
    set_items(&pw.ch_height, &height_items, nearest(&shown, p.height));
    let route = Route::from_key(&p.route).unwrap_or(Route::Shortest);
    pw.ch_route.set_selection(Route::ALL.iter().position(|&r| r == route).unwrap_or(0) as u32);
    let first = e.selected == 0;
    let editable = !e.recorded;
    pw.ch_route.set_accessibility_description(if first { t(lang, "paths-route-first") } else { "" });
    enable_unless_focused(&pw.ch_route, !first && editable);
    enable_unless_focused(&pw.ch_angle, editable);
    enable_unless_focused(&pw.ch_distance, editable && !p.centre);
    enable_unless_focused(&pw.ch_height, editable);
    pw.ch_height.set_accessibility_description(if p.centre { t(lang, "height-centre-hint") } else { "" });
    enable_unless_focused(&pw.btn_remove, e.points.len() > 1 && editable);
    enable_unless_focused(&pw.btn_up, e.selected > 0 && editable);
    enable_unless_focused(&pw.btn_down, e.selected + 1 < e.points.len() && editable);
    enable_unless_focused(&pw.btn_delete, e.original.is_some());
    enable_unless_focused(&pw.btn_add, editable);
    drop(e);
    ed.borrow_mut().shown_heights = shown;
}

/// Changes the selected point and updates its list item.
fn change_point(app: &App, pw: &PathWidgets, ed: &Rc<RefCell<PathEdit>>, change: impl FnOnce(&mut PathPoint, &PathEdit)) {
    let lang = app.s.borrow().lang;
    let (index, text, length) = {
        let mut e = ed.borrow_mut();
        if e.recorded {
            return;
        }
        let i = e.selected;
        let Some(mut p) = e.points.get(i).cloned() else {
            return;
        };
        change(&mut p, &e);
        e.points[i] = p.clone();
        e.dirty = true;
        (i, point_text(lang, i, &p), paths::length(&e.points))
    };
    pw.list.set_string(index as u32, &text);
    let length_text = tf(lang, "paths-length", &[("m", i18n::number(lang, (length * 10.0).round() / 10.0))]);
    pw.lbl_length.set_label(&length_text);
    pw.list.set_accessibility_description(&length_text);
}

/// Unsaved changes: asks whether to save them. False = stay in the dialog.
fn ask_save_path(app: &App, pw: &PathWidgets, ed: &Rc<RefCell<PathEdit>>) -> bool {
    if !ed.borrow().dirty {
        return true;
    }
    let lang = app.s.borrow().lang;
    if confirm(app, &pw.dialog, t(lang, "paths-unsaved")) {
        save_path(app, pw, ed)
    } else {
        ed.borrow_mut().dirty = false;
        true
    }
}

/// Stores the path under its name and selects it in the main window.
fn save_path(app: &App, pw: &PathWidgets, ed: &Rc<RefCell<PathEdit>>) -> bool {
    let lang = app.s.borrow().lang;
    let name = pw.name.get_value().trim().to_string();
    if name.is_empty() {
        message(&pw.dialog, t(lang, "paths-name-missing"), t(lang, "app-title"), false);
        pw.name.set_focus();
        return false;
    }
    let original = ed.borrow().original.clone();
    let clash = {
        let s = app.s.borrow();
        s.settings.user_paths.iter().any(|p| p.name.to_lowercase() == name.to_lowercase() && Some(&p.name) != original.as_ref())
    };
    if clash && !confirm(app, &pw.dialog, &tf(lang, "paths-overwrite", &[("name", name.clone())])) {
        return false;
    }
    let points = ed.borrow().points.clone();
    {
        let mut s = app.s.borrow_mut();
        let list = &mut s.settings.user_paths;
        list.retain(|p| p.name.to_lowercase() != name.to_lowercase() && Some(&p.name) != original.as_ref());
        list.push(UserPath { name: name.clone(), points });
        list.sort_by_key(|p| p.name.to_lowercase());
        s.settings.path = format!("own:{name}");
        s.settings.shape = Shape::Custom.key().to_string();
    }
    {
        let mut e = ed.borrow_mut();
        e.original = Some(name.clone());
        e.dirty = false;
    }
    fill_path_sources(app, pw, ed, &PathSource::Own(name.clone()));
    refresh_point_controls(app, pw, ed);
    main_window_paths_changed(app);
    message(&pw.dialog, &tf(lang, "paths-saved", &[("name", name)]), t(lang, "app-title"), false);
    true
}

fn delete_path(app: &App, pw: &PathWidgets, ed: &Rc<RefCell<PathEdit>>) {
    let lang = app.s.borrow().lang;
    let Some(name) = ed.borrow().original.clone() else {
        return;
    };
    if !confirm(app, &pw.dialog, &tf(lang, "paths-delete-question", &[("name", name.clone())])) {
        return;
    }
    {
        let mut s = app.s.borrow_mut();
        s.settings.user_paths.retain(|p| p.name != name);
        if s.settings.path == format!("own:{name}") {
            s.settings.path = paths::DEFAULT_KEY.to_string();
        }
    }
    fill_path_sources(app, pw, ed, &PathSource::New);
    load_path_source(app, pw, ed, &PathSource::New);
    main_window_paths_changed(app);
    message(&pw.dialog, &tf(lang, "paths-deleted", &[("name", name)]), t(lang, "app-title"), false);
    pw.ch_which.set_focus();
}

/// Shows changed paths (and the shape) in the main window and saves.
pub(super) fn main_window_paths_changed(app: &App) {
    let shape_index = {
        let s = app.s.borrow();
        Shape::ALL.iter().position(|sh| sh.key() == s.settings.shape).unwrap_or(0)
    };
    app.w.ch_shape.set_selection(shape_index as u32);
    fill_path_choice(app);
    update_shape_controls(app);
    update_ranges(app);
    save_settings(app);
}

// ------------------------------------------------------------------ rooms

const ROOM_WIDTHS: &[f64] = &[
    1.5, 2.0, 2.5, 3.0, 3.5, 4.0, 4.5, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 12.0, 14.0, 16.0, 18.0, 20.0, 25.0, 30.0, 35.0, 40.0, 50.0,
    60.0, 70.0, 80.0, 100.0, 120.0, 150.0, 200.0,
];
const ROOM_HEIGHTS: &[f64] =
    &[2.0, 2.25, 2.5, 2.75, 3.0, 3.5, 4.0, 4.5, 5.0, 6.0, 7.0, 8.0, 10.0, 12.0, 15.0, 20.0, 25.0, 30.0, 40.0, 50.0];
const ROOM_RTS: &[f64] =
    &[0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0, 1.2, 1.4, 1.6, 1.8, 2.0, 2.5, 3.0, 3.5, 4.0, 5.0, 6.0, 7.0, 8.0, 10.0];
const BRIGHTNESS: [(f64, &str); 5] = [
    (2500.0, "bright-dull"),
    (4500.0, "bright-warm"),
    (7000.0, "bright-neutral"),
    (10000.0, "bright-bright"),
    (14000.0, "bright-very"),
];
const SURFACES: [(f64, &str); 4] = [(0.15, "diff-smooth"), (0.35, "diff-slight"), (0.5, "diff-medium"), (0.7, "diff-rough")];

struct RoomEdit {
    original: Option<String>,
    room: UserRoom,
    dirty: bool,
    widths: Vec<f64>,
    lengths: Vec<f64>,
    heights: Vec<f64>,
    rts: Vec<f64>,
    brightness: Vec<f64>,
    surfaces: Vec<f64>,
}

#[derive(Clone, Copy)]
struct RoomWidgets {
    dialog: Dialog,
    ch_which: Choice,
    name: TextCtrl,
    ch_width: Choice,
    ch_length: Choice,
    ch_height: Choice,
    ch_rt: Choice,
    ch_bright: Choice,
    ch_surface: Choice,
    lbl_summary: StaticText,
    btn_delete: Button,
}

fn meters_text(lang: Lang, m: f64) -> String {
    if (m - 1.0).abs() < 1e-9 {
        t(lang, "distance-item-one").to_string()
    } else {
        tf(lang, "distance-item", &[("m", i18n::number(lang, m))])
    }
}

fn rt_text(lang: Lang, s: f64) -> String {
    if (s - 1.0).abs() < 1e-9 {
        t(lang, "rooms-rt-one").to_string()
    } else {
        tf(lang, "rooms-rt-item", &[("s", i18n::number(lang, s))])
    }
}

pub(super) fn edit_rooms(app: &App) {
    if app.s.borrow().job.is_some() {
        return;
    }
    let lang = app.s.borrow().lang;
    let dialog = Dialog::builder(&app.w.frame, t(lang, "rooms-title"))
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let (_, ch_which) = labelled_choice(&dialog, &sizer, lang, "rooms-which");
    let lbl_name = StaticText::builder(&dialog).with_label(t(lang, "rooms-name")).build();
    let name = TextCtrl::builder(&dialog).build();
    name.set_accessibility_label(&plain(t(lang, "rooms-name")));
    sizer.add(&lbl_name, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, 8);
    sizer.add(&name, 0, SizerFlag::All | SizerFlag::Expand, 6);
    let (_, ch_width) = labelled_choice(&dialog, &sizer, lang, "rooms-width");
    let (_, ch_length) = labelled_choice(&dialog, &sizer, lang, "rooms-length");
    let (_, ch_height) = labelled_choice(&dialog, &sizer, lang, "rooms-height");
    let (_, ch_rt) = labelled_choice(&dialog, &sizer, lang, "rooms-rt60");
    let (_, ch_bright) = labelled_choice(&dialog, &sizer, lang, "rooms-brightness");
    let (_, ch_surface) = labelled_choice(&dialog, &sizer, lang, "rooms-diffusion");
    let lbl_summary = StaticText::builder(&dialog).with_label("-").build();
    sizer.add(&lbl_summary, 0, SizerFlag::All | SizerFlag::Expand, 8);
    let btn_save = Button::builder(&dialog).with_label(t(lang, "rooms-save")).build();
    let btn_delete = Button::builder(&dialog).with_label(t(lang, "rooms-delete")).build();
    let btn_close = Button::builder(&dialog).with_id(ID_DLG_CLOSE).with_label(t(lang, "dlg-close")).build();
    sizer.add_sizer(&button_row(&dialog, &[&btn_save, &btn_delete, &btn_close]), 0, SizerFlag::All | SizerFlag::AlignRight, 4);
    dialog.set_sizer(sizer, true);
    dialog.set_size(Size::new(620, 720));
    dialog.set_escape_id(ID_DLG_CLOSE);

    let rw = RoomWidgets {
        dialog,
        ch_which,
        name,
        ch_width,
        ch_length,
        ch_height,
        ch_rt,
        ch_bright,
        ch_surface,
        lbl_summary,
        btn_delete,
    };
    // Start with the selected own room, else a new one.
    let start = {
        let s = app.s.borrow();
        s.settings
            .reverb_preset
            .strip_prefix(OWN)
            .filter(|n| s.settings.user_rooms.iter().any(|r| r.name == *n))
            .map(|n| n.to_string())
    };
    let ed = Rc::new(RefCell::new(RoomEdit {
        original: None,
        room: UserRoom::default(),
        dirty: false,
        widths: Vec::new(),
        lengths: Vec::new(),
        heights: Vec::new(),
        rts: Vec::new(),
        brightness: Vec::new(),
        surfaces: Vec::new(),
    }));
    fill_room_sources(app, &rw, start.as_deref());
    load_room(app, &rw, &ed, start.as_deref());

    {
        let (app, ed) = (app.clone(), ed.clone());
        ch_which.on_selection_changed(move |_| {
            let Some(i) = rw.ch_which.get_selection() else {
                return;
            };
            let target =
                if i == 0 { None } else { app.s.borrow().settings.user_rooms.get(i as usize - 1).map(|r| r.name.clone()) };
            if !ask_save_room(&app, &rw, &ed) {
                let current = ed.borrow().original.clone();
                fill_room_sources(&app, &rw, current.as_deref());
                return;
            }
            load_room(&app, &rw, &ed, target.as_deref());
        });
    }
    {
        let ed = ed.clone();
        name.on_text_changed(move |_| ed.borrow_mut().dirty = true);
    }
    let choices: [(Choice, fn(&mut RoomEdit, usize)); 6] = [
        (ch_width, |e, i| e.room.width = e.widths[i]),
        (ch_length, |e, i| e.room.length = e.lengths[i]),
        (ch_height, |e, i| e.room.height = e.heights[i]),
        (ch_rt, |e, i| e.room.reverb_time = e.rts[i]),
        (ch_bright, |e, i| e.room.brightness_hz = e.brightness[i]),
        (ch_surface, |e, i| e.room.scatter = e.surfaces[i]),
    ];
    for (choice, apply) in choices {
        let (app, ed) = (app.clone(), ed.clone());
        choice.on_selection_changed(move |_| {
            if let Some(i) = choice.get_selection() {
                let mut e = ed.borrow_mut();
                apply(&mut e, i as usize);
                e.dirty = true;
            }
            update_room_summary(&app, &rw, &ed);
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        btn_save.on_click(move |_| {
            save_room(&app, &rw, &ed);
        });
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        btn_delete.on_click(move |_| delete_room(&app, &rw, &ed));
    }
    {
        let (app, ed) = (app.clone(), ed.clone());
        btn_close.on_click(move |_| {
            if ask_save_room(&app, &rw, &ed) {
                rw.dialog.end_modal(ID_DLG_CLOSE);
            }
        });
    }
    ch_which.set_focus();
    dialog.show_modal();
    dialog.destroy();
}

fn fill_room_sources(app: &App, rw: &RoomWidgets, select: Option<&str>) {
    let (items, index) = {
        let s = app.s.borrow();
        let lang = s.lang;
        let mut items = vec![t(lang, "rooms-new").to_string()];
        items.extend(s.settings.user_rooms.iter().map(|r| r.name.clone()));
        let index = select.and_then(|n| s.settings.user_rooms.iter().position(|r| r.name == n)).map_or(0, |i| i + 1);
        (items, index)
    };
    set_items(&rw.ch_which, &items, index);
}

fn load_room(app: &App, rw: &RoomWidgets, ed: &Rc<RefCell<RoomEdit>>, name: Option<&str>) {
    let lang = app.s.borrow().lang;
    let room = {
        let s = app.s.borrow();
        name.and_then(|n| s.settings.user_rooms.iter().find(|r| r.name == n).cloned())
    };
    let original = room.as_ref().map(|r| r.name.clone());
    let room = room.unwrap_or_default();
    let brightness_steps: Vec<f64> = BRIGHTNESS.iter().map(|b| b.0).collect();
    let surface_steps: Vec<f64> = SURFACES.iter().map(|b| b.0).collect();
    let mut e = ed.borrow_mut();
    e.widths = with_current(ROOM_WIDTHS, room.width);
    e.lengths = with_current(ROOM_WIDTHS, room.length);
    e.heights = with_current(ROOM_HEIGHTS, room.height);
    e.rts = with_current(ROOM_RTS, room.reverb_time);
    e.brightness = with_current(&brightness_steps, room.brightness_hz);
    e.surfaces = with_current(&surface_steps, room.scatter);
    let meters = |v: &[f64]| v.iter().map(|&m| meters_text(lang, m)).collect::<Vec<_>>();
    set_items(&rw.ch_width, &meters(&e.widths), nearest(&e.widths, room.width));
    set_items(&rw.ch_length, &meters(&e.lengths), nearest(&e.lengths, room.length));
    set_items(&rw.ch_height, &meters(&e.heights), nearest(&e.heights, room.height));
    let rts: Vec<String> = e.rts.iter().map(|&s| rt_text(lang, s)).collect();
    set_items(&rw.ch_rt, &rts, nearest(&e.rts, room.reverb_time));
    // (a value from the settings file between the steps: the nearest word)
    let word = |table: &[(f64, &str)], v: f64| {
        let i = nearest(&table.iter().map(|x| x.0).collect::<Vec<_>>(), v);
        t(lang, table[i].1).to_string()
    };
    let bright: Vec<String> = e.brightness.iter().map(|&v| word(&BRIGHTNESS, v)).collect();
    set_items(&rw.ch_bright, &bright, nearest(&e.brightness, room.brightness_hz));
    let surfaces: Vec<String> = e.surfaces.iter().map(|&v| word(&SURFACES, v)).collect();
    set_items(&rw.ch_surface, &surfaces, nearest(&e.surfaces, room.scatter));
    rw.name.change_value(&room.name);
    e.original = original;
    e.room = room;
    e.dirty = false;
    drop(e);
    update_room_summary(app, rw, ed);
}

/// Volume and reverb time, with the time the room can really reach.
fn update_room_summary(app: &App, rw: &RoomWidgets, ed: &Rc<RefCell<RoomEdit>>) {
    let lang = app.s.borrow().lang;
    let e = ed.borrow();
    let r = &e.room;
    let volume = (r.width * r.length * r.height).round();
    let effective = r.custom_room().effective_rt60();
    let mut text = tf(
        lang,
        "rooms-summary",
        &[
            ("volume", i18n::number(lang, volume)),
            ("s", i18n::number(lang, (effective.min(r.reverb_time) * 10.0).round() / 10.0)),
        ],
    );
    if effective < r.reverb_time * 0.9 {
        text.push(' ');
        text.push_str(&tf(lang, "rooms-effective", &[("s", i18n::number(lang, (effective * 10.0).round() / 10.0))]));
    }
    rw.lbl_summary.set_label(&text);
    rw.ch_rt.set_accessibility_description(&text);
    enable_unless_focused(&rw.btn_delete, e.original.is_some());
    drop(e);
    rw.dialog.layout();
}

fn ask_save_room(app: &App, rw: &RoomWidgets, ed: &Rc<RefCell<RoomEdit>>) -> bool {
    if !ed.borrow().dirty {
        return true;
    }
    let lang = app.s.borrow().lang;
    if confirm(app, &rw.dialog, t(lang, "rooms-unsaved")) {
        save_room(app, rw, ed)
    } else {
        ed.borrow_mut().dirty = false;
        true
    }
}

/// Stores the room and selects it (with the reverb switched on).
fn save_room(app: &App, rw: &RoomWidgets, ed: &Rc<RefCell<RoomEdit>>) -> bool {
    let lang = app.s.borrow().lang;
    let name = rw.name.get_value().trim().to_string();
    if name.is_empty() {
        message(&rw.dialog, t(lang, "rooms-name-missing"), t(lang, "app-title"), false);
        rw.name.set_focus();
        return false;
    }
    let original = ed.borrow().original.clone();
    let clash = {
        let s = app.s.borrow();
        s.settings.user_rooms.iter().any(|r| r.name.to_lowercase() == name.to_lowercase() && Some(&r.name) != original.as_ref())
    };
    if clash && !confirm(app, &rw.dialog, &tf(lang, "rooms-overwrite", &[("name", name.clone())])) {
        return false;
    }
    let mut room = ed.borrow().room.clone();
    room.name = name.clone();
    {
        let mut s = app.s.borrow_mut();
        let list = &mut s.settings.user_rooms;
        list.retain(|r| r.name.to_lowercase() != name.to_lowercase() && Some(&r.name) != original.as_ref());
        list.push(room);
        list.sort_by_key(|r| r.name.to_lowercase());
        s.settings.reverb_preset = format!("{OWN}{name}");
        s.settings.reverb_enabled = true;
    }
    {
        let mut e = ed.borrow_mut();
        e.original = Some(name.clone());
        e.dirty = false;
    }
    fill_room_sources(app, rw, Some(&name));
    update_room_summary(app, rw, ed);
    main_window_rooms_changed(app);
    message(&rw.dialog, &tf(lang, "rooms-saved", &[("name", name)]), t(lang, "app-title"), false);
    true
}

fn delete_room(app: &App, rw: &RoomWidgets, ed: &Rc<RefCell<RoomEdit>>) {
    let lang = app.s.borrow().lang;
    let Some(name) = ed.borrow().original.clone() else {
        return;
    };
    if !confirm(app, &rw.dialog, &tf(lang, "rooms-delete-question", &[("name", name.clone())])) {
        return;
    }
    {
        let mut s = app.s.borrow_mut();
        s.settings.user_rooms.retain(|r| r.name != name);
        if s.settings.reverb_preset == format!("{OWN}{name}") {
            s.settings.reverb_preset = Settings::default().reverb_preset;
        }
    }
    fill_room_sources(app, rw, None);
    load_room(app, rw, ed, None);
    main_window_rooms_changed(app);
    message(&rw.dialog, &tf(lang, "rooms-deleted", &[("name", name)]), t(lang, "app-title"), false);
    rw.ch_which.set_focus();
}

fn main_window_rooms_changed(app: &App) {
    sync_checkboxes(app);
    let on = app.s.borrow().settings.reverb_enabled;
    app.w.ch_preset.enable(on);
    fill_preset_choice(app);
    update_ranges(app);
    update_path_info(app);
    save_settings(app);
}
