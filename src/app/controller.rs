//! Thin Slint adapter between the engine/background [`Inbox`], [`UiPresenter`], and [`AppWindow`].

use super::presenter::{AboutEvent, LogEntry, UiPresenter, MAX_LOG_LINES, QUEUE_LIST_MAX};
use super::*;

// ------------------------------------------------------------------- engine -> UI bridge

#[derive(Default)]
pub(super) struct Inbox {
    pub(super) state: Mutex<Option<StateDto>>,
    pub(super) logs: Mutex<Vec<String>>,
    pub(super) about_events: Mutex<Vec<AboutEvent>>,
    pub(super) scheduled: AtomicBool,
}

impl Inbox {
    /// Queues one UI-thread drain; further updates before it runs share it.
    pub(super) fn schedule(&self) {
        if !self.scheduled.swap(true, Ordering::AcqRel) {
            let _ = slint::invoke_from_event_loop(|| {
                with_controller(Controller::drain);
            });
        }
    }

    pub(super) fn push_about(&self, event: AboutEvent) {
        self.about_events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
        self.schedule();
    }
}

pub(super) struct SlintUi {
    pub(super) inbox: Arc<Inbox>,
    pub(super) file_log: crate::logfile::FileLog,
}

impl Ui for SlintUi {
    fn log(&self, message: String) {
        self.file_log.write_line(&message);
        let line = format!("[{}] {message}", system::local_time_hms());
        self.inbox
            .logs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(line);
        self.inbox.schedule();
    }

    fn state(&self, state: &StateDto) {
        *self
            .inbox
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(state.clone());
        self.inbox.schedule();
    }
}

thread_local! {
    pub(super) static CONTROLLER: RefCell<Option<Controller>> = const { RefCell::new(None) };
}

pub(super) fn with_controller<R>(f: impl FnOnce(&mut Controller) -> R) -> Option<R> {
    CONTROLLER.with(|c| c.borrow_mut().as_mut().map(f))
}

impl From<LogEntry> for LogLine {
    fn from(entry: LogEntry) -> Self {
        Self {
            time: entry.time.into(),
            tone: entry.tone.into(),
            text: entry.text.into(),
        }
    }
}

/// Lives on the UI thread; owns the window models and delegates formatting to [`UiPresenter`].
pub(super) struct Controller {
    pub(super) engine: Arc<Engine>,
    pub(super) window: slint::Weak<AppWindow>,
    pub(super) inbox: Arc<Inbox>,
    pub(super) presenter: UiPresenter,
    pub(super) queue_model: Rc<VecModel<QueueItem>>,
    /// The queue revision (and running state) the list was last loaded for.
    pub(super) queue_shown: Option<(u64, bool)>,
    pub(super) log_model: Rc<VecModel<LogLine>>,
    pub(super) worker_model: Rc<VecModel<WorkerRow>>,
    pub(super) files_left: Rc<VecModel<FileRow>>,
    pub(super) files_right: Rc<VecModel<FileRow>>,
    pub(super) metric_model: Rc<VecModel<Metric>>,
    pub(super) count_model: Rc<VecModel<QueueCount>>,
    pub(super) taskbar: Option<Taskbar>,
    pub(super) taskbar_tried: bool,
}

impl Controller {
    pub(super) fn drain(&mut self) {
        self.inbox.scheduled.store(false, Ordering::Release);
        let state = self
            .inbox
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let logs = std::mem::take(
            &mut *self
                .inbox
                .logs
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let about_events = std::mem::take(
            &mut *self
                .inbox
                .about_events
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );

        if !logs.is_empty() {
            let added = self.presenter.logs.push_batch(&logs);
            append_log(&self.log_model, added);
        }
        if let Some(state) = state {
            self.presenter.state = state;
        }
        let mut restart = false;
        let has_about = !about_events.is_empty();
        for event in about_events {
            if matches!(event, AboutEvent::UpdateInstallFinished(Ok(()))) {
                restart = true;
            }
            self.presenter.about.apply(event);
        }

        self.render();
        if has_about {
            self.render_about();
        }
        if restart {
            crate::update::request_restart();
            let _ = slint::quit_event_loop();
        }
    }

    pub(super) fn clear_log(&mut self) {
        self.presenter.logs.clear();
        self.log_model.set_vec(Vec::new());
        self.render();
    }

    /// After a language switch: the log, queue, main window, and About texts shown again.
    pub(super) fn relanguage(&mut self) {
        let lines: Vec<LogLine> = self
            .presenter
            .logs
            .all_localized()
            .into_iter()
            .map(LogLine::from)
            .collect();
        self.log_model.set_vec(lines);
        self.queue_shown = None;
        self.render();
        self.render_about();
    }

    pub(super) fn render_about(&self) {
        let Some(w) = self.window.upgrade() else {
            return;
        };
        let vm = self.presenter.about.render();
        w.set_tools_found(vm.tools_found.into());
        w.set_tools_missing(vm.tools_missing.into());
        w.set_tool_rows(ModelRc::new(VecModel::from(
            vm.tool_rows_left
                .into_iter()
                .map(|r| ToolRow {
                    name: r.name.into(),
                    version: r.version.into(),
                    source: r.source.into(),
                })
                .collect::<Vec<_>>(),
        )));
        w.set_tool_rows_right(ModelRc::new(VecModel::from(
            vm.tool_rows_right
                .into_iter()
                .map(|r| ToolRow {
                    name: r.name.into(),
                    version: r.version.into(),
                    source: r.source.into(),
                })
                .collect::<Vec<_>>(),
        )));
        w.set_tools_new_text(vm.tools_new_text.into());
        w.set_tools_new(vm.tools_new);
        w.set_tools_checking(vm.tools_checking);
        w.set_update_version(vm.update_version.into());
        w.set_update_text(vm.update_text.into());
        w.set_update_running(vm.update_running);
        w.set_start_menu_text(vm.start_menu_text.into());
        w.set_start_menu_action(vm.start_menu_action.into());
    }

    pub(super) fn start_install_update(&mut self) -> Option<crate::update::Release> {
        let w = self.window.upgrade()?;
        if w.get_busy() || w.get_processing() || self.presenter.about.update_running() {
            return None;
        }
        let release = self.presenter.about.found_release()?.clone();
        self.presenter
            .about
            .apply(AboutEvent::UpdateInstallStarted(release.version.clone()));
        self.render_about();
        Some(release)
    }

    /// The queue summary by type, and the file list when the queue changed (not while
    /// running: the list is hidden then, and reloading it would cost time on every change).
    pub(super) fn render_queue(&mut self, w: &AppWindow) {
        let counts: Vec<QueueCount> = self
            .presenter
            .render_queue_counts()
            .into_iter()
            .map(|c| QueueCount {
                label: c.label.into(),
                count: c.count.into(),
                size: c.size.into(),
                glyph: c.glyph.into(),
            })
            .collect();
        sync_model(&self.count_model, counts);
        let s = &self.presenter.state;
        let running = matches!(
            s.status,
            Status::Running | Status::Paused | Status::Stopping
        );
        let key = (s.queue_revision, running);
        if running || self.queue_shown == Some(key) {
            return;
        }
        self.queue_shown = Some(key);
        let items = self.engine.queue_preview(QUEUE_LIST_MAX);
        let (more, rows) = self.presenter.render_queue_preview(items);
        w.set_queue_more(more.into());
        self.queue_model.set_vec(
            rows.into_iter()
                .map(|r| QueueItem {
                    name: r.name.into(),
                    kind: r.kind.into(),
                    size: r.size.into(),
                })
                .collect::<Vec<_>>(),
        );
    }

    pub(super) fn render(&mut self) {
        let Some(w) = self.window.upgrade() else {
            return;
        };
        self.render_queue(&w);
        let vm = self
            .presenter
            .render(std::time::Instant::now(), crate::engine::cpu_slot_count());

        w.set_status(vm.status_key.into());
        w.set_status_label(vm.status_label.into());
        w.set_has_folder(vm.has_folder);
        w.set_empty_folder(vm.empty_folder);
        w.set_folder_title(vm.folder_title.into());
        w.set_folder_path(vm.folder_path.into());
        w.set_folder_summary(vm.folder_summary.into());
        w.set_busy(vm.busy);
        w.set_scanning(vm.scanning);
        w.set_scan_progress(vm.scan_progress);
        w.set_scan_detail(vm.scan_detail.into());
        w.set_processing(vm.processing);
        w.set_can_start(vm.can_start);
        w.set_stop_enabled(vm.stop_enabled);
        w.set_paused(vm.paused);
        w.set_show_stats(vm.show_stats);
        w.set_show_log(vm.show_log);
        w.set_show_history(vm.show_history);
        w.set_history_text(vm.history_text.into());
        w.set_log_revision(vm.log_revision);

        sync_model(
            &self.metric_model,
            vm.metrics
                .into_iter()
                .map(|m| Metric {
                    alert: m.alert,
                    label: m.label.into(),
                    value: m.value.into(),
                    detail: m.detail.into(),
                    glyph: m.glyph.into(),
                })
                .collect(),
        );

        w.set_overall_progress(vm.overall_progress);
        w.set_overall_percent(vm.overall_percent.into());
        w.set_current_file(vm.current_file.into());
        w.set_window_title(vm.window_title.into());

        sync_model(
            &self.worker_model,
            vm.workers
                .into_iter()
                .map(|r| WorkerRow {
                    title: r.title.into(),
                    meta: r.meta.into(),
                    progress: r.progress,
                })
                .collect(),
        );

        let to_file_rows = |rows: Vec<super::presenter::FileRowData>| -> Vec<FileRow> {
            rows.into_iter()
                .map(|r| FileRow {
                    name: r.name.into(),
                    folder: r.folder.into(),
                    step: r.step.into(),
                    time: r.time.into(),
                    progress: r.progress,
                })
                .collect()
        };
        sync_model(&self.files_left, to_file_rows(vm.files_left));
        sync_model(&self.files_right, to_file_rows(vm.files_right));
        w.set_files_more(vm.files_more.into());

        // The window may not exist yet on the first renders: try again until it does (once
        // it does, a failure to get the taskbar is final).
        if self.taskbar.is_none() && !self.taskbar_tried {
            if let Some(h) = hwnd(&w) {
                self.taskbar_tried = true;
                self.taskbar = Taskbar::new(h);
            }
        }
        if let Some(taskbar) = &mut self.taskbar {
            taskbar.set(vm.taskbar);
        }
    }
}

/// Adds log lines, keeping the last `MAX_LOG_LINES`: past the limit, in one change (removing
/// the oldest one by one shifted the whole list for each).
pub(super) fn append_log<T: Clone + 'static>(model: &VecModel<T>, logs: Vec<impl Into<T>>) {
    if model.row_count() + logs.len() <= MAX_LOG_LINES {
        for line in logs {
            model.push(line.into());
        }
        return;
    }
    let keep = MAX_LOG_LINES.saturating_sub(logs.len());
    let old = model.row_count();
    let mut lines: Vec<T> = (old.saturating_sub(keep)..old)
        .filter_map(|i| model.row_data(i))
        .collect();
    lines.extend(logs.into_iter().map(Into::into));
    let from = lines.len().saturating_sub(MAX_LOG_LINES);
    model.set_vec(lines.split_off(from));
}

/// Updates rows in place when the length is unchanged (avoids rebuilding list items).
pub(super) fn sync_model<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    if model.row_count() == rows.len() {
        for (i, row) in rows.into_iter().enumerate() {
            if model.row_data(i).as_ref() != Some(&row) {
                model.set_row_data(i, row);
            }
        }
    } else {
        model.set_vec(rows);
    }
}
