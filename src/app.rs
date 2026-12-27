//! Connects the Slint window (ui/app.slint) to the engine.
//!
//! The engine runs on tokio threads and reports through the [`Ui`] trait; updates are
//! collected in an inbox and applied on the UI thread in one batch per event-loop turn.

use crate::args::{
    Conversions, ImageMode, Options, Originals, ALLOWED_GIF_MIN_MB, ALLOWED_VMAF_FLOOR, NO_GIFS,
};
use crate::engine::{Engine, StateDto, Status, Ui};
use crate::i18n;
use crate::system;
use crate::taskbar::Taskbar;

use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

slint::include_modules!();

mod prefs;
use prefs::*;

mod presenter;
use presenter::*;

mod controller;
use controller::*;

fn hwnd(w: &AppWindow) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = w.window().window_handle();
    match handle.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

// ------------------------------------------------------------------- run

/// Command-line options: `mediaopti.exe [--start] [folder]`.
#[derive(Default)]
pub struct Launch {
    pub folder: Option<PathBuf>,
    pub start: bool,
    /// The page shown first (`--page=settings` / `--page=about` / `--page=advanced`).
    pub page: i32,
    /// Debug builds: `--preview-confirm` opens the in-app question at start (screenshots of
    /// the dialog without clicking: `scripts/ui-shots.ps1`).
    pub preview_confirm: bool,
}

impl Launch {
    pub fn from_args(args: impl Iterator<Item = String>) -> Self {
        let mut launch = Launch::default();
        for arg in args {
            if arg == "--start" {
                launch.start = true;
            } else if let Some(page) = arg.strip_prefix("--page=") {
                launch.page = match page {
                    "settings" => 1,
                    "about" => 2,
                    "advanced" => 3,
                    _ => 0,
                };
            } else if cfg!(debug_assertions) && arg == "--preview-confirm" {
                launch.preview_confirm = true;
            } else if arg.starts_with("--") {
                // Unknown flag: ignore rather than treating it as a folder.
            } else if launch.folder.is_none() {
                launch.folder = Some(arg.into());
            }
        }
        launch
    }
}

pub fn run(data_dir: &Path, launch: Launch) -> Result<(), slint::PlatformError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("mediaopti-worker")
        .build()
        .expect("failed to start the async runtime");

    let window = AppWindow::new()?;
    window.global::<Theme>().set_icon_font(icon_font().into());

    let inbox = Arc::new(Inbox::default());
    let engine = Engine::new(
        Box::new(SlintUi {
            inbox: inbox.clone(),
            file_log: crate::logfile::FileLog::open(&data_dir.join("logs")),
        }),
        data_dir,
        crate::engine::locate_ffmpeg(),
        runtime.handle().clone(),
    );

    // Settings
    window.set_system_temp(
        std::env::temp_dir()
            .to_string_lossy()
            .trim_end_matches('\\')
            .into(),
    );
    let (store, prefs_problem) = SettingsStore::load(data_dir.join("ui-settings.json"));
    if let Some(problem) = prefs_problem {
        engine.log(problem);
    }
    // The language first: the lists of choices and every text below follow it.
    i18n::set(store.prefs().lang());
    set_choice_labels(&window);
    store.prefs().apply_to_window(&window);
    engine.apply_options(store.to_options());
    let store = Rc::new(RefCell::new(store));

    // Models
    let log_model = Rc::new(VecModel::<LogLine>::default());
    let worker_model = Rc::new(VecModel::<WorkerRow>::default());
    let metric_model = Rc::new(VecModel::<Metric>::default());
    window.set_log_lines(log_model.clone().into());
    window.set_workers(worker_model.clone().into());
    let (files_left, files_right) = (
        Rc::new(VecModel::<FileRow>::default()),
        Rc::new(VecModel::<FileRow>::default()),
    );
    window.set_files_left(files_left.clone().into());
    window.set_files_right(files_right.clone().into());
    window.set_metrics(metric_model.clone().into());
    let count_model = Rc::new(VecModel::<QueueCount>::default());
    window.set_queue_counts(count_model.clone().into());
    let queue_model = Rc::new(VecModel::<QueueItem>::default());
    window.set_queue_items(queue_model.clone().into());

    // About page & controller (created before spawning background About/update tasks so all
    // updates flow through `Inbox`).
    window.set_app_version(env!("CARGO_PKG_VERSION").into());
    window.set_data_dir(data_dir.to_string_lossy().as_ref().into());
    let (found, missing) = engine.tool_lists();
    CONTROLLER.with(|c| {
        *c.borrow_mut() = Some(Controller {
            engine: engine.clone(),
            window: window.as_weak(),
            inbox: inbox.clone(),
            presenter: UiPresenter::new(engine.snapshot(), found, missing),
            queue_model,
            queue_shown: None,
            log_model,
            worker_model,
            files_left,
            files_right,
            metric_model,
            count_model,
            taskbar: None,
            taskbar_tried: false,
        });
    });
    with_controller(|c| c.render_about());

    // pingo and beeim may not be bundled: if they are missing, download them from their
    // author's site in the background, then show the tools found again.
    {
        let engine = engine.clone();
        let inbox = inbox.clone();
        std::thread::spawn(move || {
            let lines = engine.download_missing_tools();
            for line in lines {
                engine.log(line);
            }
            let (found, missing) = engine.tool_lists();
            inbox.push_about(AboutEvent::ToolLists { found, missing });
            // Then the versions, and new pingo/beeim versions (at most once a week).
            tool_info(&engine, &inbox, false);
        });
    }
    {
        let engine = engine.clone();
        let inbox = inbox.clone();
        window.on_check_tools(move || {
            let (engine, inbox) = (engine.clone(), inbox.clone());
            std::thread::spawn(move || tool_info(&engine, &inbox, true));
        });
    }
    {
        let engine = engine.clone();
        let weak = window.as_weak();
        let inbox = inbox.clone();
        window.on_install_tools(move || {
            let Some(w) = weak.upgrade() else { return };
            if w.get_busy() || w.get_processing() || w.get_tools_checking() {
                return;
            }
            inbox.push_about(AboutEvent::ToolsChecking(true));
            let (engine, inbox) = (engine.clone(), inbox.clone());
            std::thread::spawn(move || {
                match crate::toolver::install_newer(engine.data_dir()) {
                    Ok(done) if !done.is_empty() => {
                        engine.reload_tools();
                        engine.log(format!(
                            "Installed the new {} from css-ig.net",
                            done.join(" and ")
                        ));
                    }
                    Ok(_) => {}
                    Err(why) => {
                        engine.log(format!("Could not install the new tool versions ({why})"))
                    }
                }
                tool_info(&engine, &inbox, false);
            });
        });
    }

    // Advanced options (reached from About).
    {
        let engine = engine.clone();
        let weak = window.as_weak();
        let store = store.clone();
        window.on_toggle_part(move |index| {
            let Some(w) = weak.upgrade() else { return };
            let Ok(index) = usize::try_from(index) else {
                return;
            };
            let Some(on) = store.borrow_mut().toggle_max_part(index) else {
                return;
            };
            let parts = w.get_adv_parts();
            if let Some(mut part) = parts.row_data(index) {
                part.on = on;
                parts.set_row_data(index, part);
            }
            save_advanced(&w, &engine, &store.borrow());
        });
    }
    {
        let engine = engine.clone();
        let weak = window.as_weak();
        let store = store.clone();
        window.on_advanced_changed(move || {
            let Some(w) = weak.upgrade() else { return };
            let mut s = store.borrow_mut();
            s.set_advanced(
                w.get_gpu_decoding(),
                w.get_drop_data(),
                w.get_strip(),
                w.get_redo_stripped(),
            );
            save_advanced(&w, &engine, &s);
        });
    }
    {
        let engine = engine.clone();
        let weak = window.as_weak();
        let store = store.clone();
        window.on_restore_advanced(move || {
            let Some(w) = weak.upgrade() else { return };
            let mut s = store.borrow_mut();
            s.restore_advanced_defaults();
            s.prefs().apply_to_window(&w);
            s.save(&engine);
            engine.apply_options_in_background(s.to_options());
        });
    }

    // Updates: a check when the app opens (it also removes what the last update left).
    crate::update::app_exe();
    spawn_update_check(&engine, &inbox, data_dir.to_path_buf());
    {
        let engine = engine.clone();
        let inbox = inbox.clone();
        let scratch = data_dir.to_path_buf();
        window.on_check_update(move || {
            inbox.push_about(AboutEvent::UpdateChecking);
            spawn_update_check(&engine, &inbox, scratch.clone());
        });
    }
    {
        // The Start menu shortcut: what is there now, and the link that creates it.
        let check = inbox.clone();
        std::thread::spawn(move || {
            check.push_about(AboutEvent::StartMenuChecked(crate::shortcut::check()));
        });
        let (engine, inbox) = (engine.clone(), inbox.clone());
        window.on_add_to_start_menu(move || add_to_start_menu(&engine, &inbox));
    }
    {
        let engine = engine.clone();
        window.on_install_update(move || install_update(&engine, &inbox));
    }
    window.on_open_release_page(|| {
        if let Some(page) =
            with_controller(|c| c.presenter.about.found_release().map(|r| r.page.clone())).flatten()
        {
            #[expect(
                clippy::disallowed_methods,
                reason = "Explorer opens a page for the user, detached; not a tool run"
            )]
            let _ = system::spawn_detached(std::process::Command::new("explorer").arg(&page));
        }
    });

    // Callbacks
    {
        let engine = engine.clone();
        let weak = window.as_weak();
        window.on_choose_folder(move || {
            let Some(w) = weak.upgrade() else { return };
            let handle = w.window().window_handle();
            // Several folders can be picked at once (Ctrl or Shift + click).
            let picked = rfd::FileDialog::new()
                .set_title(i18n::tr(
                    "Choose one or more folders (Ctrl + click for several)",
                ))
                .set_parent(&handle)
                .pick_folders()
                .unwrap_or_default();
            match picked.len() {
                0 => engine.log("No folder selected"),
                1 => engine.spawn_load_dir(picked.into_iter().next().unwrap_or_default()),
                _ => engine.spawn_load_items(picked),
            }
        });
    }
    // The in-app confirm dialog serves several questions; this says which one is open.
    let pending_confirm = std::rc::Rc::new(std::cell::Cell::new(ConfirmAction::ForgetHistory));
    {
        let engine = engine.clone();
        let weak = window.as_weak();
        let store = store.clone();
        let pending = pending_confirm.clone();
        window.on_start(move || {
            let Some(w) = weak.upgrade() else { return };
            let store = store.borrow();
            store.save(&engine);
            match decide_start(
                w.get_update_running(),
                engine.loaded_drive_root().as_deref(),
            ) {
                StartDecision::BlockedByUpdate => {}
                StartDecision::ConfirmDrive(dlg) => show_confirm(&w, &pending, &dlg),
                StartDecision::StartNow => engine.start(store.to_options()),
            }
        });
    }
    {
        let engine = engine.clone();
        window.on_stop(move || engine.in_background(Engine::stop));
    }
    {
        let engine = engine.clone();
        window.on_cancel_scan(move || engine.cancel_scan());
    }
    {
        let engine = engine.clone();
        window.on_toggle_pause(move || engine.in_background(Engine::toggle_pause));
    }
    {
        let engine = engine.clone();
        let weak = window.as_weak();
        let weak_accept = window.as_weak();
        let store = store.clone();
        let pending = pending_confirm.clone();
        // Asked in the app's own dialog (themed), answered through `confirm-accepted`.
        window.on_forget_history(move || {
            if let Some(w) = weak.upgrade() {
                show_confirm(&w, &pending, &forget_history_dialog());
            }
        });
        window.on_confirm_accepted(move || match pending_confirm.get() {
            ConfirmAction::ForgetHistory => engine.in_background(Engine::clear_history),
            ConfirmAction::StartWholeDrive => {
                if let Some(w) = weak_accept.upgrade() {
                    if !w.get_update_running() {
                        engine.start(store.borrow().to_options());
                    }
                }
            }
        });
    }
    window.on_clear_log(|| {
        with_controller(Controller::clear_log);
    });
    {
        let engine = engine.clone();
        let weak = window.as_weak();
        let store = store.clone();
        window.on_nav_toggled(move || {
            if let Some(w) = weak.upgrade() {
                let mut s = store.borrow_mut();
                s.set_nav_compact(w.get_nav_compact());
                s.save(&engine);
            }
        });
    }
    {
        let engine = engine.clone();
        window.on_clear_queue(move || engine.in_background(Engine::clear_queue));
    }
    {
        let dir = data_dir.to_path_buf();
        window.on_open_data_folder(move || {
            #[expect(
                clippy::disallowed_methods,
                reason = "Explorer opens a folder for the user, detached; not a tool run"
            )]
            let _ = system::spawn_detached(std::process::Command::new("explorer").arg(&dir));
        });
    }
    {
        let engine = engine.clone();
        let weak = window.as_weak();
        let store = store.clone();
        window.on_restore_defaults(move || {
            let Some(w) = weak.upgrade() else { return };
            // The layout of the window isn't a setting, and Advanced options have their own
            // Restore: both stay as they are.
            let mut s = store.borrow_mut();
            s.restore_defaults();
            s.prefs().apply_to_window(&w);
            s.save(&engine);
            engine.apply_options_in_background(s.to_options());
        });
    }
    {
        // The window's language: lists of choices, Rust-side texts, the activity log shown
        // and the .slint texts switch at once; the choice is saved.
        let engine = engine.clone();
        let weak = window.as_weak();
        let store = store.clone();
        window.on_language_changed(move || {
            let Some(w) = weak.upgrade() else { return };
            let lang = i18n::Lang::ALL
                .get(w.get_language_index().max(0) as usize)
                .copied()
                .unwrap_or(i18n::Lang::En);
            i18n::set(lang);
            set_choice_labels(&w);
            let mut s = store.borrow_mut();
            s.set_language(lang);
            // Shown again for the Advanced page's own texts; the values don't change.
            s.prefs().apply_to_window(&w);
            s.save(&engine);
            with_controller(Controller::relanguage);
        });
    }
    {
        // The full activity log and any crash reports live here.
        let logs_dir = data_dir.join("logs");
        window.on_open_logs(move || {
            let _ = std::fs::create_dir_all(&logs_dir);
            #[expect(
                clippy::disallowed_methods,
                reason = "Explorer opens the logs folder for the user, detached; not a tool run"
            )]
            let _ = system::spawn_detached(std::process::Command::new("explorer").arg(&logs_dir));
        });
    }
    {
        let engine = engine.clone();
        let weak = window.as_weak();
        let store = store.clone();
        window.on_settings_changed(move || {
            let Some(w) = weak.upgrade() else { return };
            let patch = MainPrefsPatch {
                encoder_index: w.get_encoder_index(),
                jobs_index: w.get_jobs_index(),
                quality_index: w.get_quality_index(),
                speed_index: w.get_speed_index(),
                originals_index: w.get_originals_index(),
                gifs_index: w.get_gifs_index(),
                check_index: w.get_check_index(),
                images_index: w.get_images_index(),
                cpu_jobs_index: w.get_cpu_jobs_index(),
                pdf_index: w.get_pdf_index(),
                audio_index: w.get_audio_index(),
                fix_ext_index: w.get_fix_ext_index(),
                videos: w.get_videos_on(),
                images_on: w.get_images_on(),
                audio_on: w.get_audio_on(),
                docs: w.get_docs_on(),
                conv_wav: w.get_conv_wav(),
                conv_img: w.get_conv_img(),
                conv_cbr: w.get_conv_cbr(),
                conv_rar: w.get_conv_rar(),
            };
            let mut s = store.borrow_mut();
            if s.apply_main_patch(&patch) {
                s.prefs().apply_to_window(&w);
            }
            s.save(&engine);
            engine.apply_options_in_background(s.to_options());
        });
    }

    {
        let engine = engine.clone();
        let weak = window.as_weak();
        let store = store.clone();
        window.on_choose_temp_folder({
            let engine = engine.clone();
            let weak = window.as_weak();
            let store = store.clone();
            move || {
                let Some(w) = weak.upgrade() else { return };
                let handle = w.window().window_handle();
                let Some(dir) = rfd::FileDialog::new()
                    .set_title(i18n::tr("Choose the folder for temporary files"))
                    .set_parent(&handle)
                    .pick_folder()
                else {
                    return;
                };
                let dir_str = dir.to_string_lossy().into_owned();
                w.set_temp_dir(dir_str.as_str().into());
                let mut s = store.borrow_mut();
                s.set_temp_dir(dir_str);
                s.save(&engine);
                engine.apply_options_in_background(s.to_options());
            }
        });
        window.on_choose_backup_folder(move || {
            let Some(w) = weak.upgrade() else { return };
            let handle = w.window().window_handle();
            let Some(dir) = rfd::FileDialog::new()
                .set_title(i18n::tr("Choose the folder for replaced originals"))
                .set_parent(&handle)
                .pick_folder()
            else {
                return;
            };
            let dir_str = dir.to_string_lossy().into_owned();
            w.set_backup_dir(dir_str.as_str().into());
            let mut s = store.borrow_mut();
            s.set_backup_dir(dir_str);
            s.save(&engine);
            engine.apply_options_in_background(s.to_options());
        });
    }

    // Files and folders dropped on the window are added to the queue (during a run too).
    // Each file arrives as its own event: they are collected for a moment, then added together.
    {
        use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
        let engine = engine.clone();
        let weak = window.as_weak();
        let dropped: Rc<std::cell::RefCell<Vec<PathBuf>>> = Rc::default();
        let timer = Rc::new(slint::Timer::default());
        window.window().on_winit_window_event(move |_, event| {
            let hover = |on: bool| {
                if let Some(w) = weak.upgrade() {
                    w.set_drop_hover(on);
                }
            };
            match event {
                // The software renderer repaints only what changed; after a minimize/restore
                // or resize Windows has dropped the window's pixels, so everything is redrawn.
                WindowEvent::Resized(_)
                | WindowEvent::Occluded(false)
                | WindowEvent::Focused(true) => {
                    if let Some(w) = weak.upgrade() {
                        w.set_repaint_all(!w.get_repaint_all());
                    }
                }
                WindowEvent::HoveredFile(_) => hover(true),
                WindowEvent::HoveredFileCancelled => hover(false),
                WindowEvent::DroppedFile(path) => {
                    hover(false);
                    dropped.borrow_mut().push(path.clone());
                    let (dropped, engine) = (dropped.clone(), engine.clone());
                    timer.start(
                        slint::TimerMode::SingleShot,
                        std::time::Duration::from_millis(250),
                        move || {
                            let items = std::mem::take(&mut *dropped.borrow_mut());
                            if !items.is_empty() {
                                engine.spawn_add_items(items);
                            }
                        },
                    );
                }
                _ => {}
            }
            EventResult::Propagate
        });
    }

    window.set_page(launch.page);
    if launch.preview_confirm {
        window.invoke_forget_history();
    }

    // First paint, then honour command-line options.
    with_controller(Controller::render);
    if let Some(dir) = launch.folder {
        let engine = engine.clone();
        let opts = store.borrow().to_options();
        runtime.spawn(async move {
            engine.load_dir(dir).await;
            if launch.start {
                // Never unattended on a whole drive (a mangled argument once gave `\`).
                if let Some(root) = engine.loaded_drive_root() {
                    engine.log(format!(
                        "Not started: {} is the root of a drive. Check the queue and click Start to process it",
                        root.display()
                    ));
                } else {
                    engine.run_batch(opts).await;
                }
            }
        });
    }

    // Closing during a batch: the window stays (titled "Stopping…") until the encoders have
    // quit and any replacement in progress has finished, then closes. It used to vanish at
    // once while the app went on for up to half a minute, and starting it again meanwhile
    // said it was already running.
    {
        let engine = engine.clone();
        let closing = std::cell::Cell::new(false);
        window.window().on_close_requested(move || {
            if closing.get() {
                return slint::CloseRequestResponse::KeepWindowShown;
            }
            if !engine.busy() {
                return slint::CloseRequestResponse::HideWindow;
            }
            closing.set(true);
            engine.log("Closing once the running jobs have stopped (encoders are asked to quit; this can take a few seconds)");
            engine.in_background(|e| {
                e.stop();
                e.shutdown();
                let _ = slint::invoke_from_event_loop(|| {
                    let _ = slint::quit_event_loop();
                });
            });
            slint::CloseRequestResponse::KeepWindowShown
        });
    }

    let result = window.run();

    engine.shutdown();
    store.borrow().save(&engine);
    CONTROLLER.with(|c| c.borrow_mut().take());
    drop(window);
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));
    result
}

fn show_confirm(w: &AppWindow, pending: &std::cell::Cell<ConfirmAction>, dlg: &ConfirmDialog) {
    pending.set(dlg.action);
    w.set_confirm_title(dlg.title.as_str().into());
    w.set_confirm_text(dlg.text.as_str().into());
    w.set_confirm_yes(dlg.yes.as_str().into());
    w.set_confirm_open(true);
}

/// Windows 11 ships "Segoe Fluent Icons"; Windows 10 has the same glyphs in "Segoe MDL2 Assets".
/// Saves the settings after a change on the Advanced page and shows whether they are the defaults.
fn save_advanced(w: &AppWindow, engine: &Arc<Engine>, store: &SettingsStore) {
    store.save(engine);
    w.set_adv_default(store.prefs().advanced.is_default());
    engine.apply_options_in_background(store.to_options());
}

/// Shows each tool's version on the About page, and newer pingo/beeim versions (looked for
/// when `force` or a week has passed). Blocking: call from a background thread.
fn tool_info(engine: &Arc<Engine>, inbox: &Arc<Inbox>, force: bool) {
    inbox.push_about(AboutEvent::ToolsChecking(true));
    let tools = engine.tools();
    let rows: Vec<ToolRowData> = crate::toolver::list(&tools)
        .into_iter()
        .map(|t| ToolRowData {
            name: t.name.to_string(),
            version: t.version,
            source: t.source.to_string(),
        })
        .collect();
    let newer = crate::toolver::check_downloaded(&tools, engine.data_dir(), force);
    let text = match &newer {
        Ok(n) if n.is_empty() => "pingo and beeim are up to date.".to_string(),
        Ok(n) => {
            let what: Vec<String> = n
                .iter()
                .map(|t| match &t.have {
                    Some(h) => format!("{} {} (now {h})", t.name, t.available),
                    None => format!("{} {}", t.name, t.available),
                })
                .collect();
            let line = format!("New version available: {}", what.join(", "));
            engine.log(format!("{line} (About > Tools > Install)"));
            line
        }
        Err(why) => format!("Could not look for new pingo and beeim versions ({why})."),
    };
    let available = newer.as_ref().is_ok_and(|n| !n.is_empty());
    inbox.push_about(AboutEvent::ToolInfoLoaded {
        rows,
        status_en: text,
        available,
    });
}

/// Asks GitHub for a newer release in the background and shows the answer on the About page.
fn spawn_update_check(engine: &Arc<Engine>, inbox: &Arc<Inbox>, scratch: PathBuf) {
    let (engine, inbox) = (engine.clone(), inbox.clone());
    std::thread::spawn(move || {
        crate::update::remove_leftovers();
        let result = crate::update::check(&scratch);
        if let Ok(Some(release)) = &result {
            engine.log(format!(
                "mediaopti {} is available (About > Update and restart)",
                release.version
            ));
        }
        inbox.push_about(AboutEvent::UpdateChecked(result));
    });
}

/// Downloads and installs the release found, then closes the app; `main` starts the new one.
fn install_update(engine: &Arc<Engine>, inbox: &Arc<Inbox>) {
    let Some(Some(release)) = with_controller(Controller::start_install_update) else {
        return;
    };
    let (engine, inbox) = (engine.clone(), inbox.clone());
    std::thread::spawn(move || {
        engine.log(format!("Updating to mediaopti {}", release.version));
        let result = crate::update::install(&release);
        if let Err(why) = &result {
            engine.log(format!("Update failed: {why}; nothing was changed"));
        }
        inbox.push_about(AboutEvent::UpdateInstallFinished(result));
    });
}

/// Creates the Start menu shortcut in the background and shows the result on the About page.
fn add_to_start_menu(engine: &Arc<Engine>, inbox: &Arc<Inbox>) {
    let (engine, inbox) = (engine.clone(), inbox.clone());
    std::thread::spawn(move || {
        inbox.push_about(match crate::shortcut::create() {
            Ok(()) => {
                engine.log("Start menu shortcut created");
                AboutEvent::StartMenuChecked(Ok(crate::shortcut::StartMenu::Here))
            }
            Err(why) => {
                engine.log(format!("Start menu shortcut not created: {why}"));
                AboutEvent::StartMenuFailed(why)
            }
        });
    });
}

fn icon_font() -> &'static str {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    if Path::new(&windir)
        .join("Fonts")
        .join("SegoeIcons.ttf")
        .exists()
    {
        "Segoe Fluent Icons"
    } else {
        "Segoe MDL2 Assets"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The log keeps its last MAX_LOG_LINES lines, in order, however many arrive at once.
    #[test]
    fn the_log_keeps_its_last_lines() {
        let model = VecModel::<SharedString>::default();
        append_log(
            &model,
            (0..MAX_LOG_LINES - 2).map(|i| i.to_string()).collect(),
        );
        assert_eq!(model.row_count(), MAX_LOG_LINES - 2);
        append_log(&model, vec!["a", "b", "c"]);
        assert_eq!(model.row_count(), MAX_LOG_LINES);
        assert_eq!(model.row_data(0).unwrap(), "1");
        assert_eq!(model.row_data(MAX_LOG_LINES - 1).unwrap(), "c");
        append_log(
            &model,
            (0..MAX_LOG_LINES + 7).map(|i| format!("n{i}")).collect(),
        );
        assert_eq!(model.row_count(), MAX_LOG_LINES);
        assert_eq!(model.row_data(0).unwrap(), "n7");
    }

    #[test]
    fn parses_launch_args() {
        let l = Launch::from_args(
            ["--verbose", "--start", r"D:\Videos"]
                .map(String::from)
                .into_iter(),
        );
        assert!(l.start);
        assert_eq!(l.folder, Some(PathBuf::from(r"D:\Videos")));
    }
}
