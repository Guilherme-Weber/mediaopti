//! The bridge from the engine to the window (`SlintUi`, `Controller`) and the texts it shows.

use super::*;

// ------------------------------------------------------------------- engine -> UI bridge

#[derive(Default)]
pub(super) struct Inbox {
    pub(super) state: Mutex<Option<StateDto>>,
    pub(super) logs: Mutex<Vec<String>>,
    pub(super) scheduled: AtomicBool,
}

pub(super) struct SlintUi {
    pub(super) inbox: Arc<Inbox>,
    pub(super) file_log: crate::logfile::FileLog,
}

impl SlintUi {
    /// Queues one UI-thread update; further messages before it runs share it.
    pub(super) fn schedule(&self) {
        if !self.inbox.scheduled.swap(true, Ordering::AcqRel) {
            let _ = slint::invoke_from_event_loop(|| with_controller(Controller::drain));
        }
    }
}

impl Ui for SlintUi {
    fn log(&self, message: String) {
        self.file_log.write_line(&message);
        let line = format!("[{}] {message}", system::local_time_hms());
        self.inbox.logs.lock().unwrap_or_else(PoisonError::into_inner).push(line);
        self.schedule();
    }

    fn state(&self, state: &StateDto) {
        *self.inbox.state.lock().unwrap_or_else(PoisonError::into_inner) = Some(state.clone());
        self.schedule();
    }
}

thread_local! {
    pub(super) static CONTROLLER: RefCell<Option<Controller>> = const { RefCell::new(None) };
}

pub(super) fn with_controller(f: impl FnOnce(&mut Controller)) {
    CONTROLLER.with(|c| {
        if let Some(controller) = c.borrow_mut().as_mut() {
            f(controller);
        }
    });
}

/// Lives on the UI thread; owns the window models.
pub(super) struct Controller {
    pub(super) engine: Arc<Engine>,
    pub(super) queue_model: Rc<VecModel<QueueItem>>,
    /// The queue revision (and running state) the list was last loaded for.
    pub(super) queue_shown: Option<(u64, bool)>,
    pub(super) window: slint::Weak<AppWindow>,
    pub(super) inbox: Arc<Inbox>,
    pub(super) state: StateDto,
    pub(super) log_model: Rc<VecModel<LogLine>>,
    /// The lines of `log_model` as the engine wrote them (English), for a language switch.
    pub(super) log_source: std::collections::VecDeque<String>,
    pub(super) worker_model: Rc<VecModel<WorkerRow>>,
    pub(super) files_left: Rc<VecModel<FileRow>>,
    pub(super) files_right: Rc<VecModel<FileRow>>,
    pub(super) metric_model: Rc<VecModel<Metric>>,
    pub(super) count_model: Rc<VecModel<QueueCount>>,
    pub(super) log_revision: i32,
    pub(super) taskbar: Option<Taskbar>,
    pub(super) taskbar_tried: bool,
    pub(super) clock: RunClock,
}

/// Elapsed processing time of the current batch, not counting time spent paused, plus a
/// 5-minute rolling window of `(elapsed, completed)` samples for responsive `files/min`
/// rates (reset when transitioning from videos to the CPU stages so hours of video encoding
/// don't drag down the image throughput rate).
#[derive(Default)]
pub(super) struct RunClock {
    pub(super) banked: std::time::Duration,
    pub(super) running_since: Option<std::time::Instant>,
    pub(super) active: bool,
    pub(super) was_video_stage: bool,
    pub(super) samples: std::collections::VecDeque<(std::time::Duration, usize)>,
}

const RATE_WINDOW: std::time::Duration = std::time::Duration::from_secs(300);

impl RunClock {
    pub(super) fn update(&mut self, status: Status) {
        let ticking = status == Status::Running;
        let in_batch = matches!(status, Status::Running | Status::Paused | Status::Stopping);
        if in_batch && !self.active {
            *self = RunClock { active: true, ..RunClock::default() };
        }
        if !in_batch {
            self.active = false;
        }
        match (ticking, self.running_since) {
            (true, None) => self.running_since = Some(std::time::Instant::now()),
            (false, Some(t)) => {
                self.banked += t.elapsed();
                self.running_since = None;
            }
            _ => {}
        }
    }

    pub(super) fn elapsed(&self) -> std::time::Duration {
        self.banked + self.running_since.map_or_default(|t| t.elapsed())
    }

    /// Records progress for the rolling `files/min` rate and returns the formatted rate once
    /// at least 30 seconds of samples exist in the current stage.
    pub(super) fn sample_rate(&mut self, video_stage: bool, completed: usize) -> Option<String> {
        let now = self.elapsed();
        if self.was_video_stage && !video_stage {
            self.samples.clear();
        }
        self.was_video_stage = video_stage;
        if video_stage {
            return None;
        }
        if self.samples.back().is_none_or(|(t, _)| now.saturating_sub(*t) >= std::time::Duration::from_secs(1)) {
            self.samples.push_back((now, completed));
        }
        while self.samples.len() > 2 && self.samples.front().is_some_and(|(t, _)| now.saturating_sub(*t) > RATE_WINDOW) {
            self.samples.pop_front();
        }
        if let Some(&(t0, c0)) = self.samples.front() {
            let dt = now.saturating_sub(t0);
            if dt >= std::time::Duration::from_secs(30) {
                return files_per_minute_over(completed.saturating_sub(c0), dt);
            }
        }
        files_per_minute(completed, now)
    }
}

/// 75 s -> "1:15", 3725 s -> "1:02:05"
pub(super) fn format_duration(d: std::time::Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Rough time left from the share done so far: "about 3 h 20 min", or nothing while too
/// early to tell. (Files run largest first, so early estimates run high.)
pub(super) fn format_eta(elapsed: std::time::Duration, fraction: f64) -> Option<String> {
    if fraction < 0.02 || fraction >= 1.0 || elapsed.as_secs() < 60 {
        return None;
    }
    let left = (elapsed.as_secs_f64() * (1.0 - fraction) / fraction) as u64;
    let m = left.div_ceil(60);
    Some(match m {
        0..=1 => "about a minute".to_string(),
        2..=59 => format!("about {m} min"),
        60..=1439 => format!("about {} h {:02} min", m / 60, m % 60),
        _ => format!("about {} days {} h", m / 1440, m / 60 % 24),
    })
}

/// "1 video" / "3 videos"
pub(super) fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", group_thousands(n), i18n::tr(if n == 1 { one } else { many }))
}

impl Controller {
    pub(super) fn drain(&mut self) {
        self.inbox.scheduled.store(false, Ordering::Release);
        let state = self.inbox.state.lock().unwrap_or_else(PoisonError::into_inner).take();
        let logs = std::mem::take(&mut *self.inbox.logs.lock().unwrap_or_else(PoisonError::into_inner));

        if !logs.is_empty() {
            // The English lines are kept so a language switch can show them again.
            self.log_source.extend(logs.iter().cloned());
            let over = self.log_source.len().saturating_sub(MAX_LOG_LINES);
            self.log_source.drain(..over);
            append_log(&self.log_model, logs);

            self.log_revision += 1;
        }
        if let Some(state) = state {
            self.state = state;
        }
        self.render();
    }

    pub(super) fn clear_log(&mut self) {
        self.log_source.clear();
        self.log_model.set_vec(Vec::new());
        self.render();
    }

    /// After a language switch: the log and every text the Rust side sets, shown again.
    pub(super) fn relanguage(&mut self) {
        let lines: Vec<LogLine> = self.log_source.iter().cloned().map(LogLine::from).collect();
        self.log_model.set_vec(lines);
        self.queue_shown = None;
        self.render();
    }

    /// The queue summary by type, and the file list when the queue changed (not while
    /// running: the list is hidden then, and reloading it would cost time on every change).
    pub(super) fn render_queue(&mut self, w: &AppWindow) {
        let s = &self.state;
        let labels = [("Videos", "\u{E714}"), ("Audio", "\u{E8D6}"), ("Documents", "\u{E8A5}"), ("Images", "\u{EB9F}")];
        let counts: Vec<QueueCount> = labels
            .iter()
            .zip(s.queue_counts)
            .map(|((label, glyph), (n, bytes))| QueueCount {
                label: i18n::tr(label).into(),
                count: group_thousands(n).into(),
                size: if n == 0 { "—".into() } else { format_bytes(bytes).into() },
                glyph: (*glyph).into(),
            })
            .collect();
        sync_model(&self.count_model, counts);
        let running = matches!(s.status, Status::Running | Status::Paused | Status::Stopping);
        let key = (s.queue_revision, running);
        if running || self.queue_shown == Some(key) {
            return;
        }
        self.queue_shown = Some(key);
        let items = self.engine.queue_preview(QUEUE_LIST_MAX);
        let waiting: usize = s.queue_counts.iter().map(|c| c.0).sum();
        w.set_queue_more(if waiting > items.len() {
            i18n::trf("first {} of {}", &[&group_thousands(items.len()), &group_thousands(waiting)]).into()
        } else {
            plural(waiting, "file", "files").into()
        });
        self.queue_model.set_vec(
            items
                .into_iter()
                .map(|(name, kind, size)| QueueItem { name: name.into(), kind: i18n::tr(kind).into(), size: format_bytes(size).into() })
                .collect::<Vec<_>>(),
        );
    }

    pub(super) fn render(&mut self) {
        let Some(w) = self.window.upgrade() else {
            return;
        };
        self.render_queue(&w);
        self.clock.update(self.state.status);
        let s = &self.state;
        let busy = matches!(
            s.status,
            Status::Running | Status::Paused | Status::Stopping | Status::Scanning
        );
        let processing = matches!(s.status, Status::Running | Status::Paused | Status::Stopping);
        let paused = s.status == Status::Paused;
        let has_folder = s.dir.is_some();
        let has_run = s.run_total > 0 || s.completed_this_run > 0;
        let has_logs = self.log_model.row_count() > 0;

        // A scanned folder without media has nothing to start: not "Ready".
        let empty_folder = s.status == Status::Ready && s.total_files == 0;
        if empty_folder {
            w.set_status("idle".into());
            w.set_status_label(i18n::tr("Nothing to do").into());
        } else {
            w.set_status(status_key(s.status).into());
            w.set_status_label(i18n::tr(status_label(s.status)).into());
        }
        w.set_has_folder(has_folder);
        w.set_empty_folder(empty_folder);
        w.set_folder_title(match s.dir.as_deref() {
            Some(dir) => folder_name(dir).into(),
            None => i18n::tr("No folder selected").into(),
        });
        w.set_folder_path(s.dir.as_deref().unwrap_or_default().into());
        w.set_folder_summary(if has_folder || s.status == Status::Scanning {
            file_count_text(s).into()
        } else {
            // The drop zone below says how (drop or click) and that subfolders count.
            i18n::tr("Choose the folders to optimize.").into()
        });
        w.set_busy(busy);
        w.set_scanning(s.status == Status::Scanning);
        w.set_processing(processing);
        w.set_can_start(has_folder && !busy && s.pending_files > 0);
        w.set_stop_enabled(matches!(s.status, Status::Running | Status::Paused));
        w.set_paused(paused);
        // Settings can be changed whenever nothing runs, also before choosing a folder.
        w.set_show_options(!busy);
        w.set_show_stats(processing || has_run || s.status == Status::Error);
        w.set_show_log(processing || s.status == Status::Error || (has_run && has_logs));
        w.set_show_history(s.history_count > 0);
        w.set_history_text(history_text(s.history_count).into());
        w.set_log_revision(self.log_revision);

        // Metrics
        let t = &s.telemetry;
        // Videos run first; once none is left, the GPU figures would sit at 0 for the rest of
        // the run (hours of pictures), so those two cells describe the CPU stages instead.
        let video_stage = processing && (!t.workers.is_empty() || s.type_progress[0].0 < s.type_progress[0].1);
        let none = || (String::from("—"), String::new());
        let speed = if paused {
            (i18n::tr("Paused"), String::new())
        } else if video_stage && t.total_fps > 0 {
            (format!("{} fps", t.total_fps), format!("{}x", t.total_speed))
        } else if video_stage {
            (i18n::tr("Starting…"), String::new())
        } else if processing {
            self.clock.sample_rate(false, s.completed_this_run).map_or_else(none, |rate| (rate, i18n::tr("files/min")))
        } else {
            none()
        };
        if video_stage {
            let _ = self.clock.sample_rate(true, s.completed_this_run);
        }
        let (gpu_label, gpu) = if video_stage {
            ("NVENC / VRAM", (format!("{}%", t.nvenc_util), format!("{} GB VRAM", t.vram_gb)))
        } else if processing {
            let slots = crate::engine::cpu_slot_count();
            ("CPU jobs", cpu_jobs_metric(s, slots))
        } else {
            ("NVENC / VRAM", none())
        };
        let metrics = [
            ("Queued", (group_thousands(s.pending_files), String::new()), "\u{E8FD}"),
            ("Completed", (group_thousands(s.completed_this_run), i18n::trf("of {}", &[&group_thousands(s.run_total)])), "\u{E73E}"),
            ("Space saved", (format_saved(s.space_saved_mb), String::new()), "\u{E74E}"),
            ("Speed", speed, "\u{EC4A}"),
            (gpu_label, gpu, "\u{E950}"),
            ("Failed", (group_thousands(s.failed_this_run), String::new()), "\u{E783}"),
        ];
        sync_model(
            &self.metric_model,
            metrics
                .into_iter()
                .map(|(label, (value, detail), glyph)| Metric {
                    // Failed files are the one figure that wants attention.
                    alert: label == "Failed" && s.failed_this_run > 0,
                    label: i18n::tr(label).into(),
                    value: value.into(),
                    detail: detail.into(),
                    glyph: glyph.into(),
                })
                .collect(),
        );

        // Progress
        let active = if processing { t.active_progress_sum } else { 0.0 };
        let fraction = if s.run_total > 0 {
            ((s.completed_this_run as f64 + active) / s.run_total as f64).min(1.0)
        } else {
            0.0
        };
        w.set_overall_progress(fraction as f32);
        w.set_overall_percent(format!("{}%", (fraction * 100.0).round()).into());
        // While processing, the worker rows name the files; this line gives the time.
        w.set_current_file(if processing {
            let elapsed = format_duration(self.clock.elapsed());
            let running: usize = s.type_progress.iter().map(|t| t.2).sum();
            let files = i18n::trf(
                "All files · {} of {} · {} running",
                &[&group_thousands(s.completed_this_run), &group_thousands(s.run_total), &running],
            );
            let left = format_eta(self.clock.elapsed(), fraction).map_or_default(|eta| i18n::trf(" · {} left", &[&eta]));
            match s.status {
                Status::Paused => i18n::trf("Paused · {} · {} elapsed{}", &[&files, &elapsed, &left]),
                Status::Stopping => i18n::tr("Stopping…"),
                _ => i18n::trf("{} · {} elapsed{}", &[&files, &elapsed, &left]),
            }
            .into()
        } else {
            idle_file_text(s).as_str().into()
        });
        // The taskbar thumbnail and Alt+Tab show progress while a batch runs.
        let pct = (fraction * 100.0).round();
        w.set_window_title(match s.status {
            Status::Running => format!("{pct}% · mediaopti"),
            Status::Paused => i18n::trf("Paused {}% · mediaopti", &[&pct]),
            Status::Stopping => i18n::tr("Stopping… · mediaopti"),
            _ => "mediaopti".to_string(),
        }
        .into());
        // Rows: all files, then each type of this run (finished of total), then the files
        // being worked on (video encodes with their %, long CPU files with their pages).
        let mut workers: Vec<WorkerRow> = Vec::new();
        if processing {
            let row = |title: String, done: usize, total: usize, meta: String| WorkerRow {
                title: i18n::trf("{} · {} of {}", &[&title, &group_thousands(done), &group_thousands(total)]).into(),
                meta: meta.into(),
                progress: if total == 0 { 0.0 } else { done as f32 / total as f32 },
            };
            let names = [("Videos", "encoding"), ("Audio", "running"), ("Documents", "running"), ("Images", "running")];
            for (i, ((name, verb), (done, total, active))) in names.iter().zip(s.type_progress).enumerate() {
                if total == 0 {
                    continue;
                }
                let meta = if done >= total {
                    i18n::tr("done")
                } else if i > 0 && s.cpu_waiting_memory && active == 0 {
                    i18n::tr("waiting for memory")
                } else if active > 0 {
                    format!("{active} {}", i18n::tr(verb))
                } else if i > 0 {
                    i18n::tr("waiting for its turn")
                } else {
                    String::new()
                };
                workers.push(row(i18n::tr(name), done, total, meta));
            }
        }
        sync_model(&self.worker_model, workers);
        // Every file being worked on, videos first, one line each in the same form: its step,
        // its share done when known, and its time so far.
        let mut files: Vec<FileRow> = Vec::new();
        if processing {
            for wk in &t.workers {
                let share = (wk.percent > 0).then(|| wk.percent as f32 / 100.0);
                let fps = (wk.fps > 0).then(|| format!("{} fps ({}x)", wk.fps, wk.speed));
                // Steps can carry numbers ("quality retry +3"): translated as log text.
                files.push(file_row(&wk.file, &i18n::log_line(&wk.step), share, false, fps, wk.secs));
            }
            for job in &s.cpu_jobs {
                let (step, share, parts) = match (job.phase, job.parts) {
                    (Some((phase, _)), Some((done, total))) => {
                        (i18n::trf("{} {} of {}", &[&i18n::tr(phase), &done, &total]), Some(done as f32 / total.max(1) as f32), true)
                    }
                    (Some((phase, share)), None) => (i18n::tr(phase), share, false),
                    (None, _) => (i18n::tr("starting"), None, false),
                };
                files.push(file_row(&job.name, &step, share, parts, None, job.secs));
            }
        }
        // The first half on the left, the rest on the right: each column reads top to bottom,
        // and one column (left, then right) keeps the order.
        let mut left = files;
        let right = left.split_off(left.len().div_ceil(2));
        sync_model(&self.files_left, left);
        sync_model(&self.files_right, right);

        // Taskbar button progress
        let taskbar_pct = (fraction * 100.0).clamp(1.0, 99.0) as u64;
        let progress = if s.status == Status::Running && s.run_total > 0 {
            TaskbarProgress::Normal(taskbar_pct)
        } else if paused && s.run_total > 0 {
            TaskbarProgress::Paused(taskbar_pct)
        } else if s.status == Status::Scanning {
            TaskbarProgress::Indeterminate
        } else if s.status == Status::Error {
            TaskbarProgress::Error
        } else {
            TaskbarProgress::None
        };
        // The window may not exist yet on the first renders: try again until it does (once
        // it does, a failure to get the taskbar is final).
        if self.taskbar.is_none() && !self.taskbar_tried {
            if let Some(h) = hwnd(&w) {
                self.taskbar_tried = true;
                self.taskbar = Taskbar::new(h);
            }
        }
        if let Some(taskbar) = &mut self.taskbar {
            taskbar.set(progress);
        }
    }
}

/// One file's line: its name, its folder shortened, its step ("verifying 45% · 120 fps") and
/// its time so far; the bar only when the share is known (a step with parts already says
/// "12 of 150", so no percentage is added).
pub(super) fn file_row(path: &str, step: &str, share: Option<f32>, parts: bool, extra: Option<String>, secs: u64) -> FileRow {
    let mut step = step.to_string();
    if let Some(f) = share.filter(|_| !parts) {
        step += &format!(" {:.0}%", f * 100.0);
    }
    if let Some(part) = extra {
        step += " · ";
        step += &part;
    }
    let (folder, name) = split_display_path(path);
    FileRow {
        name: name.into(),
        folder: folder.into(),
        step: step.into(),
        time: format_duration(std::time::Duration::from_secs(secs)).into(),
        progress: share.unwrap_or(-1.0),
    }
}

/// Splits a shown path into its last two folders ("…\" in front when there are more) and the
/// file name: the name is what tells files apart, and a long common start ("Pictures\Jogos\")
/// would push it out of a short line.
pub(super) fn split_display_path(path: &str) -> (String, &str) {
    let Some(cut) = path.rfind(['\\', '/']) else {
        return (String::new(), path);
    };
    let (dir, name) = (&path[..cut], &path[cut + 1..]);
    let parts: Vec<&str> = dir.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
    let sep = if path.contains('\\') { "\\" } else { "/" };
    let folder = if parts.len() > 2 {
        format!("…{sep}{}", parts[parts.len() - 2..].join(sep))
    } else {
        parts.join(sep)
    };
    (folder, name)
}

/// Formats the "CPU jobs" metric tile so it explains why fewer than all `slots` files may be
/// running: stage limit (audio/documents run half the slots), memory admission limit, or jobs
/// waiting for memory inside `BigLossyGate`.
pub(super) fn cpu_jobs_metric(s: &StateDto, slots: usize) -> (String, String) {
    let running = s.cpu_jobs.len();
    let waiting_gate = s.cpu_jobs.iter().filter(|j| j.phase.is_some_and(|(p, _)| p == "waiting for memory")).count();
    let detail = if s.cpu_waiting_memory {
        i18n::trf("of {} · memory limit", &[&slots])
    } else if let Some((limit, stage)) = crate::engine::active_stage_limit(&s.type_progress, slots).filter(|&(l, _)| running <= l) {
        i18n::trf("of {} ({})", &[&limit, &i18n::tr(stage)])
    } else if waiting_gate > 0 {
        i18n::trf("of {} · {} waiting", &[&slots, &waiting_gate])
    } else {
        i18n::trf("of {} slots", &[&slots])
    };
    (group_thousands(running), detail)
}

/// Files finished per minute over a duration ("91", "2.5").
fn files_per_minute_over(done: usize, elapsed: std::time::Duration) -> Option<String> {
    let minutes = elapsed.as_secs_f64() / 60.0;
    if minutes <= 0.0 || done == 0 {
        return None;
    }
    let rate = done as f64 / minutes;
    Some(if rate >= 10.0 { group_thousands(rate.round() as usize) } else { format!("{rate:.1}") })
}

/// Files finished per minute this run ("91", "2.5"); `None` in the first minute (too few to say).
pub(super) fn files_per_minute(done: usize, elapsed: std::time::Duration) -> Option<String> {
    if elapsed.as_secs() < 60 {
        return None;
    }
    files_per_minute_over(done, elapsed)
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
    let mut lines: Vec<T> = (old.saturating_sub(keep)..old).filter_map(|i| model.row_data(i)).collect();
    lines.extend(logs.into_iter().map(Into::into));
    let from = lines.len().saturating_sub(MAX_LOG_LINES);
    model.set_vec(lines.split_off(from));
}

/// "[19:49:19] Saved..." (as `SlintUi::log` writes it) -> the time and the message; a line
/// without that start keeps all of it as the message.
impl From<String> for LogLine {
    fn from(line: String) -> Self {
        if let Some(rest) = line.strip_prefix('[') {
            if let Some((time, text)) = rest.split_once("] ") {
                if time.len() <= 8 && time.bytes().all(|b| b.is_ascii_digit() || b == b':') {
                    // The tone reads the engine's English wording; the text is shown translated.
                    return LogLine { time: time.into(), tone: log_tone(text).into(), text: i18n::log_line(text).into() };
                }
            }
        }
        LogLine { time: SharedString::new(), tone: log_tone(&line).into(), text: i18n::log_line(&line).into() }
    }
}

/// A file's result line, from how the engine words it after its "[Images]" / "[Worker 2]"
/// tag: "saved" (a smaller file or a conversion), "kept" (nothing smaller), "failed", or "".
pub(super) fn log_tone(message: &str) -> &'static str {
    let body = match message.strip_prefix('[').and_then(|r| r.split_once("] ")) {
        Some((_, body)) => body,
        None => message,
    };
    if body.starts_with("Failed") {
        "failed"
    } else if body.starts_with("Saved ") || body.starts_with("Converted ") {
        "saved"
    } else if body.starts_with("Kept ") || body.starts_with("Video was not smaller") {
        "kept"
    } else {
        ""
    }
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

// ------------------------------------------------------------------- text helpers

pub(super) fn status_key(status: Status) -> &'static str {
    match status {
        Status::Idle => "idle",
        Status::Scanning => "scanning",
        Status::Ready => "ready",
        Status::Running => "running",
        Status::Paused => "paused",
        Status::Stopping => "stopping",
        Status::Done => "done",
        Status::Error => "error",
    }
}

pub(super) fn status_label(status: Status) -> &'static str {
    match status {
        Status::Idle => "Idle",
        Status::Scanning => "Scanning",
        Status::Ready => "Ready",
        Status::Running => "Running",
        Status::Paused => "Paused",
        Status::Stopping => "Stopping",
        Status::Done => "Done",
        Status::Error => "Needs attention",
    }
}

pub(super) fn format_mb(value: f64) -> String {
    if value >= 10.0 {
        format!("{}", value.round() as i64)
    } else {
        format!("{value:.1}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

/// Bytes as "38 B", "812 KB", "45.2 MB", "1.3 GB".
pub(super) fn format_bytes(b: u64) -> String {
    local_decimals(format_bytes_en(b))
}

fn format_bytes_en(b: u64) -> String {
    if b >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", b as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if b >= 1024 * 1024 {
        format!("{:.1} MB", b as f64 / (1024.0 * 1024.0))
    } else if b >= 1024 {
        format!("{:.0} KB", (b as f64 / 1024.0).min(1023.0))
    } else {
        format!("{b} B")
    }
}

/// Files shown in the queue list (more would slow the window down).
pub(super) const QUEUE_LIST_MAX: usize = 5000;

/// Space saved: B below 1 KB, KB below 1 MB, MB below 1 GB, otherwise GB with one decimal.
pub(super) fn format_saved(mb: f64) -> String {
    local_decimals(format_saved_en(mb))
}

fn format_saved_en(mb: f64) -> String {
    if mb <= 0.0 {
        "0 MB".into()
    } else if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else if mb >= 1.0 {
        format!("{} MB", format_mb(mb))
    } else {
        let bytes = (mb * 1024.0 * 1024.0).round() as u64;
        if bytes >= 1024 {
            format!("{:.0} KB", (bytes as f64 / 1024.0).min(1023.0))
        } else {
            format!("{bytes} B")
        }
    }
}

pub(super) fn file_count_text(s: &StateDto) -> String {
    if s.status == Status::Scanning {
        return i18n::trf("Scanning… {} found so far", &[&plural(s.scan_found, "media file", "media files")]);
    }
    if s.total_files == 0 {
        return i18n::tr("No videos or images in this folder or its subfolders. Choose another folder.");
    }
    let mut parts = vec![
        plural(s.total_files, "file found", "files found"),
        i18n::trf("{} ready", &[&group_thousands(s.pending_files)]),
    ];
    if s.skipped_known > 0 {
        parts.push(i18n::trf("{} already processed", &[&group_thousands(s.skipped_known)]));
    }
    if s.skipped_small_gifs > 0 {
        parts.push(i18n::trf("{} kept as GIF", &[&plural(s.skipped_small_gifs, "GIF", "GIFs")]));
    }
    if s.skipped_generated > 0 {
        parts.push(i18n::trf("{} ignored", &[&group_thousands(s.skipped_generated)]));
    }
    parts.join(" · ")
}

pub(super) fn history_text(count: usize) -> String {
    i18n::trf("{} remembered", &[&plural(count, "processed file is", "processed files are")])
}

/// 337426 -> "337,426" ("337.426" in Portuguese)
pub(super) fn group_thousands(n: usize) -> String {
    let digits = n.to_string();
    let sep = if i18n::current() == i18n::Lang::PtBr { '.' } else { ',' };
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(sep);
        }
        out.push(c);
    }
    out
}

/// "45.2 MB" -> "45,2 MB" in Portuguese (the decimal comma).
pub(super) fn local_decimals(s: String) -> String {
    if i18n::current() == i18n::Lang::PtBr { s.replace('.', ",") } else { s }
}

/// Last path component ("D:\\Videos\\Trip" -> "Trip"); a drive root stays as it is.
pub(super) fn folder_name(dir: &str) -> String {
    Path::new(dir)
        .file_name()
        .map_or_else(|| dir.to_string(), |n| n.to_string_lossy().into_owned())
}

pub(super) fn idle_file_text(s: &StateDto) -> String {
    match s.status {
        Status::Done if s.run_total > 0 => i18n::trf(
            "Batch complete · {} made smaller · {} kept · {} skipped · {} failed",
            &[&s.compressed_this_run, &s.kept_this_run, &s.skipped_this_run, &s.failed_this_run],
        ),
        Status::Done => i18n::tr("Batch complete"),
        Status::Ready if s.pending_files > 0 => i18n::tr("Ready to process"),
        Status::Error => i18n::tr("Check the activity log"),
        _ => i18n::tr("No active file"),
    }
}
