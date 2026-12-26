//! Batch processing: many audio files with the window's settings (movement
//! of the opened file, room, profile, effects), mixed and saved one after
//! the other. Progress is announced through the name of the start button
//! (it has the focus), at most every quarter of a file.

use super::*;

struct BatchShared {
    /// File index and fraction of it.
    status: Mutex<(usize, f64)>,
    cancel: AtomicBool,
    /// Saved files, error lines, cancelled.
    done: Mutex<Option<(usize, Vec<String>, bool)>>,
}

struct BatchState {
    files: Vec<PathBuf>,
    /// None = next to every file.
    folder: Option<String>,
    folder_choices: Vec<Option<String>>,
    running: Option<Arc<BatchShared>>,
    announced: (usize, i32),
}

/// A file name that doesn't exist yet: "name 3D-Mix.wav", "name 3D-Mix (2).wav" …
fn free_target(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    (2..10000).map(|n| dir.join(format!("{stem} ({n}).{ext}"))).find(|p| !p.exists()).unwrap_or(first)
}

pub(super) fn batch_dialog(app: &App) {
    if app.s.borrow().job.is_some() {
        return;
    }
    let lang = app.s.borrow().lang;
    let hrtf = match current_choice(&mut app.s.borrow_mut()) {
        Ok(c) => c,
        Err(e) => {
            message(&app.w.frame, &tf(lang, "profile-error", &[("error", e)]), t(lang, "error-title"), true);
            return;
        }
    };
    let (params, format, folder, last_dir) = {
        let s = app.s.borrow();
        let main = main_movement(&s);
        let folder = Some(s.settings.batch_dir.clone()).filter(|d| !d.is_empty());
        (movement_params(&s, &main, &hrtf), s.settings.format.clone(), folder, s.settings.last_dir.clone().unwrap_or_default())
    };
    // (stop the preview: the files are computed with all cores)
    if let Some(p) = app.s.borrow_mut().player.as_mut() {
        p.pause();
    }

    let dialog = Dialog::builder(&app.w.frame, t(lang, "batch-title"))
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .with_size(720, 620)
        .build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let info = StaticText::builder(&dialog).with_label(t(lang, "batch-info")).build();
    info.wrap(660);
    sizer.add(&info, 0, SizerFlag::All | SizerFlag::Expand, 8);
    let lbl_files = StaticText::builder(&dialog).with_label("-").build();
    let list = ListBox::builder(&dialog).build();
    sizer.add(&lbl_files, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, 8);
    sizer.add(&list, 1, SizerFlag::All | SizerFlag::Expand, 6);
    let btn_add = Button::builder(&dialog).with_label(t(lang, "batch-add")).build();
    let btn_remove = Button::builder(&dialog).with_label(t(lang, "batch-remove")).build();
    sizer.add_sizer(&editors::button_row(&dialog, &[&btn_add, &btn_remove]), 0, SizerFlag::All, 4);
    let (_, ch_format) = editors::labelled_choice(&dialog, &sizer, lang, "batch-format");
    let (_, ch_folder) = editors::labelled_choice(&dialog, &sizer, lang, "batch-folder");
    let gauge = Gauge::builder(&dialog).with_range(100).build();
    gauge.set_accessibility_label(t(lang, "progress-label"));
    sizer.add(&gauge, 0, SizerFlag::All | SizerFlag::Expand, 8);
    let btn_start = Button::builder(&dialog).with_label(t(lang, "batch-start")).build();
    let btn_close = Button::builder(&dialog).with_id(ID_CANCEL).with_label(t(lang, "dlg-close")).build();
    sizer.add_sizer(&editors::button_row(&dialog, &[&btn_start, &btn_close]), 0, SizerFlag::All | SizerFlag::AlignRight, 4);
    dialog.set_sizer(sizer, true);
    dialog.set_escape_id(ID_CANCEL);

    let format_items: Vec<String> = ["opt-wav", "opt-mp3", "opt-ogg", "opt-51", "opt-71", "opt-714", "opt-foa", "opt-hoa3"]
        .iter()
        .map(|k| t(lang, k).to_string())
        .collect();
    set_items(&ch_format, &format_items, FORMATS.iter().position(|f| *f == format).unwrap_or(0));

    let st = Rc::new(RefCell::new(BatchState {
        files: Vec::new(),
        folder,
        folder_choices: Vec::new(),
        running: None,
        announced: (usize::MAX, -1),
    }));
    let refresh_files = {
        let st = st.clone();
        move || {
            let s = st.borrow();
            let names: Vec<String> = s.files.iter().map(|p| p.display().to_string()).collect();
            let refs: Vec<&str> = names.iter().map(|n| n.as_str()).collect();
            list.set_items(&refs);
            if !names.is_empty() {
                list.set_selection(0, true);
            }
            let label = tf(lang, "batch-files", &[("n", names.len().to_string())]);
            lbl_files.set_label(&label);
            list.set_accessibility_label(&plain(&label));
        }
    };
    let refresh_folders = {
        let st = st.clone();
        move || {
            let mut s = st.borrow_mut();
            let mut choices: Vec<Option<String>> = vec![None];
            let mut items = vec![t(lang, "batch-next-to").to_string()];
            if let Some(f) = &s.folder {
                choices.push(Some(f.clone()));
                items.push(f.clone());
            }
            items.push(t(lang, "batch-other").to_string());
            let selected = if s.folder.is_some() { 1 } else { 0 };
            set_items(&ch_folder, &items, selected);
            s.folder_choices = choices;
        }
    };
    refresh_files();
    refresh_folders();

    {
        let (st, refresh_files) = (st.clone(), refresh_files.clone());
        btn_add.on_click(move |_| {
            let fd = FileDialog::builder(&dialog)
                .with_message(t(lang, "file-dialog-title"))
                .with_wildcard(t(lang, "file-filter"))
                .with_default_dir(&last_dir)
                .with_style(FileDialogStyle::Open | FileDialogStyle::FileMustExist | FileDialogStyle::Multiple)
                .build();
            if fd.show_modal() != ID_OK {
                return;
            }
            {
                let mut s = st.borrow_mut();
                for p in fd.get_paths() {
                    let p = PathBuf::from(p);
                    if !s.files.contains(&p) {
                        s.files.push(p);
                    }
                }
            }
            refresh_files();
            list.set_focus();
        });
    }
    {
        let (st, refresh_files) = (st.clone(), refresh_files.clone());
        btn_remove.on_click(move |_| {
            let Some(i) = list.get_selection() else {
                return;
            };
            {
                let mut s = st.borrow_mut();
                if s.running.is_some() || (i as usize) >= s.files.len() {
                    return;
                }
                s.files.remove(i as usize);
            }
            refresh_files();
            let n = st.borrow().files.len();
            if n > 0 {
                list.set_selection((i as usize).min(n - 1) as u32, true);
            }
        });
    }
    {
        let (st, refresh_folders, app) = (st.clone(), refresh_folders.clone(), app.clone());
        ch_folder.on_selection_changed(move |_| {
            let Some(i) = ch_folder.get_selection() else {
                return;
            };
            let count = st.borrow().folder_choices.len();
            if (i as usize) < count {
                let choice = st.borrow().folder_choices[i as usize].clone();
                st.borrow_mut().folder = choice;
            } else {
                let start = st.borrow().folder.clone().unwrap_or_default();
                let dd = DirDialog::builder(&dialog, t(lang, "batch-folder-title"), &start).build();
                if dd.show_modal() == ID_OK {
                    if let Some(p) = dd.get_path() {
                        st.borrow_mut().folder = Some(p);
                    }
                }
                refresh_folders();
            }
            let folder = st.borrow().folder.clone().unwrap_or_default();
            app.s.borrow_mut().settings.batch_dir = folder;
            save_settings(&app);
        });
    }
    {
        let st = st.clone();
        btn_start.on_click(move |_| {
            if let Some(shared) = st.borrow().running.clone() {
                shared.cancel.store(true, Ordering::Relaxed);
                return;
            }
            let files = st.borrow().files.clone();
            if files.is_empty() {
                message(&dialog, t(lang, "batch-empty"), t(lang, "app-title"), false);
                return;
            }
            let format = FORMATS[ch_format.get_selection().unwrap_or(0) as usize].to_string();
            let folder = st.borrow().folder.clone();
            let shared =
                Arc::new(BatchShared { status: Mutex::new((0, 0.0)), cancel: AtomicBool::new(false), done: Mutex::new(None) });
            {
                let mut s = st.borrow_mut();
                s.running = Some(shared.clone());
                s.announced = (usize::MAX, -1);
            }
            let params = params.clone();
            let suffix = format!("{}{}", t(lang, "mix-suffix"), format_suffix(&format));
            std::thread::spawn(move || {
                crate::lower_thread_priority();
                let output = output_for(&format);
                let (mut saved, mut errors, mut cancelled) = (0usize, Vec::new(), false);
                for (i, path) in files.iter().enumerate() {
                    if shared.cancel.load(Ordering::Relaxed) {
                        cancelled = true;
                        break;
                    }
                    *shared.status.lock().unwrap() = (i, 0.0);
                    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    let s1 = shared.clone();
                    let progress = move |_: Stage, f: f64| {
                        if s1.cancel.load(Ordering::Relaxed) {
                            std::panic::resume_unwind(Box::new(Cancelled));
                        }
                        *s1.status.lock().unwrap() = (i, 0.9 * f);
                    };
                    let s2 = shared.clone();
                    let encode_progress = move |f: f64| *s2.status.lock().unwrap() = (i, 0.9 + 0.1 * f);
                    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(), String> {
                        let buffer = decode::decode_file(path).map_err(|e| e.to_string())?;
                        let mix = mix::render_mix(&buffer, &params, output, &progress);
                        let bytes = encode_for(&format, &mix, Some(&encode_progress))?;
                        let dir = match &folder {
                            Some(f) => PathBuf::from(f),
                            None => path.parent().map(Path::to_path_buf).unwrap_or_default(),
                        };
                        let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                        let target = free_target(&dir, &format!("{stem} {suffix}"), extension_for(&format));
                        std::fs::write(&target, bytes).map_err(|e| e.to_string())
                    }));
                    match outcome {
                        Ok(Ok(())) => saved += 1,
                        Ok(Err(e)) => errors.push(format!("{name}: {e}")),
                        Err(p) if p.is::<Cancelled>() => {
                            cancelled = true;
                            break;
                        }
                        Err(_) => errors.push(format!("{name}: crashed")),
                    }
                }
                *shared.done.lock().unwrap() = Some((saved, errors, cancelled));
            });
            btn_start.set_label(&t(lang, "batch-cancel"));
        });
    }
    {
        let st = st.clone();
        btn_close.on_click(move |_| {
            if let Some(shared) = st.borrow().running.clone() {
                // first stop, then close
                shared.cancel.store(true, Ordering::Relaxed);
                return;
            }
            dialog.end_modal(ID_CANCEL);
        });
    }

    let timer = Timer::new(&dialog);
    {
        let st = st.clone();
        timer.on_tick(move |_| {
            let Some(shared) = st.borrow().running.clone() else {
                return;
            };
            let (index, fraction) = *shared.status.lock().unwrap();
            gauge.set_value((fraction * 100.0).round() as i32);
            let n = st.borrow().files.len();
            let quarter = (fraction * 4.0).floor() as i32;
            if st.borrow().announced != (index, quarter) {
                st.borrow_mut().announced = (index, quarter);
                let name = st.borrow().files.get(index).and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string());
                let status = tf(
                    lang,
                    "batch-progress",
                    &[
                        ("i", (index + 1).to_string()),
                        ("n", n.to_string()),
                        ("name", name.unwrap_or_default()),
                        ("p", ((fraction * 100.0).round() as i32).to_string()),
                    ],
                );
                btn_start.set_label(&format!("{} – {status}", t(lang, "batch-cancel")));
            }
            let done = shared.done.lock().unwrap().take();
            if let Some((saved, errors, cancelled)) = done {
                st.borrow_mut().running = None;
                gauge.set_value(0);
                let mut text = if cancelled {
                    tf(lang, "batch-cancelled", &[("ok", saved.to_string())])
                } else {
                    tf(lang, "batch-done", &[("ok", saved.to_string()), ("n", n.to_string())])
                };
                if !errors.is_empty() {
                    text.push_str("\n\n");
                    text.push_str(&errors.join("\n"));
                }
                btn_start.set_label(&format!("{} – {}", t(lang, "batch-start"), text.lines().next().unwrap_or_default()));
                message(&dialog, &text, t(lang, "batch-title"), !errors.is_empty());
            }
        });
    }
    timer.start(200, false);
    btn_add.set_focus();
    dialog.show_modal();
    timer.stop();
    if let Some(shared) = st.borrow().running.clone() {
        shared.cancel.store(true, Ordering::Relaxed);
    }
    dialog.destroy();
}
