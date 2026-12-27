//! Pure, Slint-free presentation logic for the main window, activity log, dialogs, and About state.

use crate::engine::{ScanDto, ScanPhase, StateDto, Status};
use crate::i18n;
use crate::shortcut::StartMenu;
use crate::taskbar::TaskbarProgress;
use crate::update::CheckError;
use std::collections::VecDeque;
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) const MAX_LOG_LINES: usize = 500;
/// Files shown in the queue list (more would slow the window down).
pub(super) const QUEUE_LIST_MAX: usize = 5000;
const RATE_WINDOW: Duration = Duration::from_secs(300);

// ------------------------------------------------------------------- clock & rate

/// Elapsed processing time of the current batch, not counting time spent paused, plus a
/// 5-minute rolling window of `(elapsed, completed)` samples for responsive `files/min`
/// rates (reset when transitioning from videos to the CPU stages so hours of video encoding
/// don't drag down the image throughput rate).
#[derive(Default)]
pub(super) struct RunClock {
    pub(super) banked: Duration,
    pub(super) running_since: Option<Instant>,
    pub(super) active: bool,
    pub(super) was_video_stage: bool,
    pub(super) samples: VecDeque<(Duration, usize)>,
}

impl RunClock {
    pub(super) fn update(&mut self, status: Status, now: Instant) {
        let ticking = status == Status::Running;
        let in_batch = matches!(status, Status::Running | Status::Paused | Status::Stopping);
        if in_batch && !self.active {
            *self = RunClock {
                active: true,
                ..RunClock::default()
            };
        }
        if !in_batch {
            self.active = false;
        }
        match (ticking, self.running_since) {
            (true, None) => self.running_since = Some(now),
            (false, Some(t)) => {
                self.banked += now.saturating_duration_since(t);
                self.running_since = None;
            }
            _ => {}
        }
    }

    pub(super) fn elapsed(&self, now: Instant) -> Duration {
        self.banked
            + self
                .running_since
                .map_or_default(|t| now.saturating_duration_since(t))
    }

    /// Records progress for the rolling `files/min` rate and returns the formatted rate once
    /// at least 30 seconds of samples exist in the current stage.
    pub(super) fn sample_rate(
        &mut self,
        video_stage: bool,
        completed: usize,
        now: Instant,
    ) -> Option<String> {
        let elapsed = self.elapsed(now);
        if self.was_video_stage && !video_stage {
            self.samples.clear();
        }
        self.was_video_stage = video_stage;
        if video_stage {
            return None;
        }
        if self
            .samples
            .back()
            .is_none_or(|(t, _)| elapsed.saturating_sub(*t) >= Duration::from_secs(1))
        {
            self.samples.push_back((elapsed, completed));
        }
        while self.samples.len() > 2
            && self
                .samples
                .front()
                .is_some_and(|(t, _)| elapsed.saturating_sub(*t) > RATE_WINDOW)
        {
            self.samples.pop_front();
        }
        if let Some(&(t0, c0)) = self.samples.front() {
            let dt = elapsed.saturating_sub(t0);
            if dt >= Duration::from_secs(30) {
                return files_per_minute_over(completed.saturating_sub(c0), dt);
            }
        }
        files_per_minute(completed, elapsed)
    }
}

/// Files finished per minute over a duration ("91", "2.5" / "2,5").
fn files_per_minute_over(done: usize, elapsed: Duration) -> Option<String> {
    let minutes = elapsed.as_secs_f64() / 60.0;
    if minutes <= 0.0 || done == 0 {
        return None;
    }
    let rate = done as f64 / minutes;
    Some(if rate >= 10.0 {
        i18n::group_thousands(rate.round() as usize)
    } else {
        i18n::local_decimals(format!("{rate:.1}"))
    })
}

/// Files finished per minute this run ("91", "2.5"); `None` in the first minute (too few to say).
pub(super) fn files_per_minute(done: usize, elapsed: Duration) -> Option<String> {
    if elapsed.as_secs() < 60 {
        return None;
    }
    files_per_minute_over(done, elapsed)
}

// ------------------------------------------------------------------- logs

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LogEntry {
    pub(super) time: String,
    pub(super) tone: &'static str,
    pub(super) text: String,
}

/// Holds the raw English activity log lines (`MAX_LOG_LINES` max) so switching language can
/// re-render every visible line immediately.
#[derive(Default)]
pub(super) struct LogBuffer {
    source: VecDeque<String>,
    revision: i32,
}

impl LogBuffer {
    pub(super) fn push_batch(&mut self, logs: &[String]) -> Vec<LogEntry> {
        if logs.is_empty() {
            return Vec::new();
        }
        self.source.extend(logs.iter().cloned());
        let over = self.source.len().saturating_sub(MAX_LOG_LINES);
        self.source.drain(..over);
        self.revision += 1;
        logs.iter().map(|l| parse_log_entry(l)).collect()
    }

    pub(super) fn clear(&mut self) {
        self.source.clear();
    }

    pub(super) fn all_localized(&self) -> Vec<LogEntry> {
        self.source.iter().map(|l| parse_log_entry(l)).collect()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.source.is_empty()
    }

    pub(super) fn revision(&self) -> i32 {
        self.revision
    }
}

/// "[19:49:19] Saved..." (as `SlintUi::log` writes it) -> the time and the translated message;
/// a line without that start keeps all of it as the message.
pub(super) fn parse_log_entry(line: &str) -> LogEntry {
    if let Some(rest) = line.strip_prefix('[') {
        if let Some((time, text)) = rest.split_once("] ") {
            if time.len() <= 8 && time.bytes().all(|b| b.is_ascii_digit() || b == b':') {
                // The tone reads the engine's English wording; the text is shown translated.
                return LogEntry {
                    time: time.to_string(),
                    tone: log_tone(text),
                    text: i18n::log_line(text),
                };
            }
        }
    }
    LogEntry {
        time: String::new(),
        tone: log_tone(line),
        text: i18n::log_line(line),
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

// ------------------------------------------------------------------- dialogs

/// Which question the in-app confirm dialog is asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ConfirmAction {
    ForgetHistory,
    StartWholeDrive,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ConfirmDialog {
    pub(super) action: ConfirmAction,
    pub(super) title: String,
    pub(super) text: String,
    pub(super) yes: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum StartDecision {
    BlockedByUpdate,
    ConfirmDrive(ConfirmDialog),
    StartNow,
}

pub(super) fn decide_start(update_running: bool, drive_root: Option<&Path>) -> StartDecision {
    if update_running {
        return StartDecision::BlockedByUpdate;
    }
    if let Some(root) = drive_root {
        return StartDecision::ConfirmDrive(ConfirmDialog {
            action: ConfirmAction::StartWholeDrive,
            title: i18n::tr("Process a whole drive?"),
            text: i18n::trf(
                "{} is the root of a drive. Every media file on it would be processed, including program and game files that rely on their exact names (a .bik or .webm made into .mp4 stops working). Choose the folders of your library instead unless this is what you want.",
                &[&root.display()],
            ),
            yes: i18n::tr("Process the whole drive"),
        });
    }
    StartDecision::StartNow
}

pub(super) fn forget_history_dialog() -> ConfirmDialog {
    ConfirmDialog {
        action: ConfirmAction::ForgetHistory,
        title: i18n::tr("Forget the processed history?"),
        text: i18n::tr(
            "Every file will be processed again at the next run, as if it were new. Nothing changes on disk now. Videos and lossy pictures already made smaller would be compressed again on top of the previous pass.",
        ),
        yes: i18n::tr("Forget history"),
    }
}

// ------------------------------------------------------------------- about & updates

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ToolRowData {
    pub(super) name: String,
    pub(super) version: String,
    pub(super) source: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum UpdateState {
    #[default]
    Idle,
    Checking,
    Available(crate::update::Release),
    UpToDate,
    CheckError(CheckError),
    Installing(String),
    Restarting,
    InstallError(String),
}

pub(super) enum AboutEvent {
    ToolLists {
        found: Vec<&'static str>,
        missing: Vec<&'static str>,
    },
    ToolsChecking(bool),
    ToolInfoLoaded {
        rows: Vec<ToolRowData>,
        status_en: String,
        available: bool,
    },
    UpdateChecking,
    UpdateChecked(Result<Option<crate::update::Release>, CheckError>),
    UpdateInstallStarted(String),
    UpdateInstallFinished(Result<(), String>),
    StartMenuChecked(Result<StartMenu, String>),
    StartMenuFailed(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct AboutViewModel {
    pub(super) tools_found: String,
    pub(super) tools_missing: String,
    pub(super) tool_rows_left: Vec<ToolRowData>,
    pub(super) tool_rows_right: Vec<ToolRowData>,
    pub(super) tools_new_text: String,
    pub(super) tools_new: bool,
    pub(super) tools_checking: bool,
    pub(super) update_version: String,
    pub(super) update_text: String,
    pub(super) update_running: bool,
    pub(super) start_menu_text: String,
    /// The link's text; empty when there is nothing to do.
    pub(super) start_menu_action: String,
}

#[derive(Default)]
pub(super) struct AboutState {
    tools_found: Vec<&'static str>,
    tools_missing: Vec<&'static str>,
    tool_rows: Vec<ToolRowData>,
    tools_status_en: Option<String>,
    tools_new: bool,
    tools_checking: bool,
    found_release: Option<crate::update::Release>,
    update: UpdateState,
    /// `None` until the first check answers.
    start_menu: Option<Result<StartMenu, String>>,
    start_menu_error: Option<String>,
}

impl AboutState {
    pub(super) fn apply(&mut self, event: AboutEvent) {
        match event {
            AboutEvent::ToolLists { found, missing } => {
                self.tools_found = found;
                self.tools_missing = missing;
            }
            AboutEvent::ToolsChecking(on) => self.tools_checking = on,
            AboutEvent::ToolInfoLoaded {
                rows,
                status_en,
                available,
            } => {
                self.tool_rows = rows;
                self.tools_status_en = Some(status_en);
                self.tools_new = available;
                self.tools_checking = false;
            }
            AboutEvent::UpdateChecking => self.update = UpdateState::Checking,
            AboutEvent::UpdateChecked(Ok(Some(release))) => {
                self.found_release = Some(release.clone());
                self.update = UpdateState::Available(release);
            }
            AboutEvent::UpdateChecked(Ok(None)) => {
                self.found_release = None;
                self.update = UpdateState::UpToDate;
            }
            AboutEvent::UpdateChecked(Err(why)) => self.update = UpdateState::CheckError(why),
            AboutEvent::UpdateInstallStarted(version) => {
                self.update = UpdateState::Installing(version)
            }
            AboutEvent::UpdateInstallFinished(Ok(())) => self.update = UpdateState::Restarting,
            AboutEvent::UpdateInstallFinished(Err(why)) => {
                self.update = UpdateState::InstallError(why)
            }
            AboutEvent::StartMenuChecked(state) => {
                self.start_menu = Some(state);
                self.start_menu_error = None;
            }
            AboutEvent::StartMenuFailed(why) => self.start_menu_error = Some(why),
        }
    }

    pub(super) fn found_release(&self) -> Option<&crate::update::Release> {
        self.found_release.as_ref()
    }

    pub(super) fn update_running(&self) -> bool {
        matches!(
            self.update,
            UpdateState::Installing(_) | UpdateState::Restarting
        )
    }

    pub(super) fn render(&self) -> AboutViewModel {
        let mut tool_rows_left: Vec<ToolRowData> = self
            .tool_rows
            .iter()
            .map(|r| ToolRowData {
                name: r.name.clone(),
                version: r.version.clone(),
                source: i18n::tr(&r.source),
            })
            .collect();
        // Two columns, each read top to bottom (the first half on the left).
        let tool_rows_right = tool_rows_left.split_off(tool_rows_left.len().div_ceil(2));
        let update_text = match &self.update {
            UpdateState::Idle => String::new(),
            UpdateState::Checking => i18n::tr("Checking for updates…"),
            UpdateState::Available(r) => i18n::trf("Version {} is available.", &[&r.version]),
            UpdateState::UpToDate => i18n::tr("mediaopti is up to date."),
            UpdateState::CheckError(CheckError::Limited { again }) => i18n::trf(
                "GitHub's hourly limit of requests from your network was reached. Try again after {}.",
                &[again],
            ),
            UpdateState::CheckError(CheckError::Other(why)) => {
                i18n::trf("Could not check for updates: {}.", &[why])
            }
            UpdateState::Installing(version) => {
                i18n::trf("Downloading and installing version {}…", &[version])
            }
            UpdateState::Restarting => i18n::tr("Restarting…"),
            UpdateState::InstallError(why) => {
                i18n::trf("The update failed: {}. Nothing was changed.", &[why])
            }
        };
        let (mut start_menu_text, start_menu_action) = match &self.start_menu {
            None => (String::new(), String::new()),
            Some(Ok(StartMenu::Here)) => {
                (i18n::tr("mediaopti is in the Start menu."), String::new())
            }
            Some(Ok(StartMenu::Elsewhere(target))) => (
                i18n::trf(
                    "The Start menu shortcut opens another copy: {}.",
                    &[&target.display()],
                ),
                i18n::tr("Point it to this copy"),
            ),
            // One that can't be read is created again.
            Some(Ok(StartMenu::Missing) | Err(_)) => (
                i18n::tr("mediaopti is not in the Start menu."),
                i18n::tr("Add to Start menu"),
            ),
        };
        if let Some(why) = &self.start_menu_error {
            start_menu_text = i18n::trf("Could not add it to the Start menu: {}.", &[why]);
        }
        AboutViewModel {
            tools_found: if self.tools_found.is_empty() {
                i18n::tr("none")
            } else {
                self.tools_found.join(", ")
            },
            tools_missing: self.tools_missing.join(", "),
            tool_rows_left,
            tool_rows_right,
            tools_new_text: self
                .tools_status_en
                .as_deref()
                .map_or_default(i18n::log_line),
            tools_new: self.tools_new,
            tools_checking: self.tools_checking,
            update_version: self
                .found_release
                .as_ref()
                .map_or_default(|r| r.version.clone()),
            update_text,
            update_running: self.update_running(),
            start_menu_text,
            start_menu_action,
        }
    }
}

// ------------------------------------------------------------------- main view model

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct QueueCountData {
    pub(super) label: String,
    pub(super) count: String,
    pub(super) size: String,
    pub(super) glyph: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct QueueItemData {
    pub(super) name: String,
    pub(super) kind: String,
    pub(super) size: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MetricData {
    pub(super) alert: bool,
    pub(super) label: String,
    pub(super) value: String,
    pub(super) detail: String,
    pub(super) glyph: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct WorkerRowData {
    pub(super) title: String,
    pub(super) meta: String,
    pub(super) progress: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct FileRowData {
    pub(super) name: String,
    pub(super) folder: String,
    pub(super) step: String,
    pub(super) time: String,
    pub(super) progress: f32,
}

pub(super) struct ViewModel {
    pub(super) status_key: &'static str,
    pub(super) status_label: String,
    pub(super) has_folder: bool,
    pub(super) empty_folder: bool,
    pub(super) folder_title: String,
    pub(super) folder_path: String,
    pub(super) folder_summary: String,
    pub(super) busy: bool,
    pub(super) scanning: bool,
    /// Share of the scan's current step done, negative when it has no known end.
    pub(super) scan_progress: f32,
    /// What the scan's current step is for.
    pub(super) scan_detail: String,
    pub(super) processing: bool,
    pub(super) can_start: bool,
    pub(super) stop_enabled: bool,
    pub(super) paused: bool,
    pub(super) show_stats: bool,
    pub(super) show_log: bool,
    pub(super) show_history: bool,
    pub(super) history_text: String,
    pub(super) log_revision: i32,
    pub(super) overall_progress: f32,
    pub(super) overall_percent: String,
    pub(super) current_file: String,
    pub(super) window_title: String,
    pub(super) metrics: Vec<MetricData>,
    pub(super) workers: Vec<WorkerRowData>,
    pub(super) files_left: Vec<FileRowData>,
    pub(super) files_right: Vec<FileRowData>,
    /// "and 168 more", when more files run than are listed.
    pub(super) files_more: String,
    pub(super) taskbar: TaskbarProgress,
}

pub(super) struct UiPresenter {
    pub(super) state: StateDto,
    pub(super) clock: RunClock,
    pub(super) logs: LogBuffer,
    pub(super) about: AboutState,
}

impl UiPresenter {
    pub(super) fn new(
        state: StateDto,
        found: Vec<&'static str>,
        missing: Vec<&'static str>,
    ) -> Self {
        let mut about = AboutState::default();
        about.apply(AboutEvent::ToolLists { found, missing });
        Self {
            state,
            clock: RunClock::default(),
            logs: LogBuffer::default(),
            about,
        }
    }

    pub(super) fn render_queue_counts(&self) -> Vec<QueueCountData> {
        let labels = [
            ("Videos", "\u{E714}"),
            ("Audio", "\u{E8D6}"),
            ("Documents", "\u{E8A5}"),
            ("Images", "\u{EB9F}"),
        ];
        labels
            .iter()
            .zip(self.state.queue_counts)
            .map(|((label, glyph), (n, bytes))| QueueCountData {
                label: i18n::tr(label),
                count: i18n::group_thousands(n),
                size: if n == 0 {
                    "—".into()
                } else {
                    i18n::format_bytes(bytes)
                },
                glyph,
            })
            .collect()
    }

    pub(super) fn render_queue_preview(
        &self,
        items: Vec<(String, &'static str, u64)>,
    ) -> (String, Vec<QueueItemData>) {
        let waiting: usize = self.state.queue_counts.iter().map(|c| c.0).sum();
        let more = if waiting > items.len() {
            i18n::trf(
                "first {} of {}",
                &[
                    &i18n::group_thousands(items.len()),
                    &i18n::group_thousands(waiting),
                ],
            )
        } else {
            i18n::plural(waiting, "file", "files")
        };
        let rows = items
            .into_iter()
            .map(|(name, kind, size)| QueueItemData {
                name,
                kind: i18n::tr(kind),
                size: i18n::format_bytes(size),
            })
            .collect();
        (more, rows)
    }

    pub(super) fn render(&mut self, now: Instant, slots: usize) -> ViewModel {
        self.clock.update(self.state.status, now);
        let s = &self.state;
        let busy = matches!(
            s.status,
            Status::Running | Status::Paused | Status::Stopping | Status::Scanning
        );
        let processing = matches!(
            s.status,
            Status::Running | Status::Paused | Status::Stopping
        );
        let paused = s.status == Status::Paused;
        let has_folder = s.dir.is_some();
        let has_run = s.run_total > 0 || s.completed_this_run > 0;
        let has_logs = !self.logs.is_empty();

        // A scanned folder without media has nothing to start: not "Ready".
        let empty_folder = s.status == Status::Ready && s.total_files == 0;
        let (status_key, status_label) = if empty_folder {
            ("idle", i18n::tr("Nothing to do"))
        } else {
            (status_key(s.status), i18n::tr(status_label(s.status)))
        };

        // Metrics
        let t = &s.telemetry;
        // Videos run first; once none is left, the GPU figures would sit at 0 for the rest of
        // the run (hours of pictures), so those two cells describe the CPU stages instead.
        let video_stage =
            processing && (!t.workers.is_empty() || s.type_progress[0].0 < s.type_progress[0].1);
        let none = || (String::from("—"), String::new());
        let speed = if paused {
            (i18n::tr("Paused"), String::new())
        } else if video_stage && t.total_fps > 0 {
            (
                format!("{} fps", t.total_fps),
                i18n::local_decimals(format!("{}x", t.total_speed)),
            )
        } else if video_stage {
            (i18n::tr("Starting…"), String::new())
        } else if processing {
            self.clock
                .sample_rate(false, s.completed_this_run, now)
                .map_or_else(none, |rate| (rate, i18n::tr("files/min")))
        } else {
            none()
        };
        if video_stage {
            let _ = self.clock.sample_rate(true, s.completed_this_run, now);
        }
        let (gpu_label, gpu) = if video_stage {
            (
                "NVENC / VRAM",
                (
                    format!("{}%", t.nvenc_util),
                    i18n::local_decimals(format!("{} GB VRAM", t.vram_gb)),
                ),
            )
        } else if processing {
            ("CPU jobs", cpu_jobs_metric(s, slots))
        } else {
            ("NVENC / VRAM", none())
        };
        let metrics = [
            (
                "Queued",
                (i18n::group_thousands(s.pending_files), String::new()),
                "\u{E8FD}",
            ),
            (
                "Completed",
                (
                    i18n::group_thousands(s.completed_this_run),
                    i18n::trf("of {}", &[&i18n::group_thousands(s.run_total)]),
                ),
                "\u{E73E}",
            ),
            (
                "Space saved",
                (i18n::format_saved(s.space_saved_mb), String::new()),
                "\u{E74E}",
            ),
            ("Speed", speed, "\u{EC4A}"),
            (gpu_label, gpu, "\u{E950}"),
            (
                "Failed",
                (i18n::group_thousands(s.failed_this_run), String::new()),
                "\u{E783}",
            ),
        ]
        .into_iter()
        .map(|(label, (value, detail), glyph)| MetricData {
            // Failed files are the one figure that wants attention.
            alert: label == "Failed" && s.failed_this_run > 0,
            label: i18n::tr(label),
            value,
            detail,
            glyph,
        })
        .collect();

        // Progress
        let active = if processing {
            t.active_progress_sum
        } else {
            0.0
        };
        let fraction = if s.run_total > 0 {
            ((s.completed_this_run as f64 + active) / s.run_total as f64).min(1.0)
        } else {
            0.0
        };
        let elapsed_dur = self.clock.elapsed(now);
        let current_file = if processing {
            let elapsed = i18n::format_duration(elapsed_dur);
            let running: usize = s.type_progress.iter().map(|tp| tp.2).sum();
            let files = i18n::trf(
                "All files · {} of {} · {} running",
                &[
                    &i18n::group_thousands(s.completed_this_run),
                    &i18n::group_thousands(s.run_total),
                    &running,
                ],
            );
            let left = i18n::format_eta(elapsed_dur, fraction)
                .map_or_default(|eta| i18n::trf(" · {} left", &[&eta]));
            match s.status {
                Status::Paused => {
                    i18n::trf("Paused · {} · {} elapsed{}", &[&files, &elapsed, &left])
                }
                Status::Stopping => i18n::tr("Stopping…"),
                _ => i18n::trf("{} · {} elapsed{}", &[&files, &elapsed, &left]),
            }
        } else {
            idle_file_text(s)
        };
        let pct = (fraction * 100.0).round();
        let window_title = match s.status {
            Status::Running => format!("{pct}% · mediaopti"),
            Status::Paused => i18n::trf("Paused {}% · mediaopti", &[&pct]),
            Status::Stopping => i18n::tr("Stopping… · mediaopti"),
            _ => "mediaopti".to_string(),
        };

        let mut workers = Vec::new();
        if processing {
            let row = |title: String, done: usize, total: usize, meta: String| WorkerRowData {
                title: i18n::trf(
                    "{} · {} of {}",
                    &[
                        &title,
                        &i18n::group_thousands(done),
                        &i18n::group_thousands(total),
                    ],
                ),
                meta,
                progress: if total == 0 {
                    0.0
                } else {
                    done as f32 / total as f32
                },
            };
            let names = [
                ("Videos", "encoding"),
                ("Audio", "running"),
                ("Documents", "running"),
                ("Images", "running"),
            ];
            for (i, ((name, verb), (done, total, active))) in
                names.iter().zip(s.type_progress).enumerate()
            {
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

        let mut files = Vec::new();
        if processing {
            for wk in &t.workers {
                let share = (wk.percent > 0).then(|| wk.percent as f32 / 100.0);
                let fps = (wk.fps > 0)
                    .then(|| i18n::local_decimals(format!("{} fps ({}x)", wk.fps, wk.speed)));
                // Steps can carry numbers ("quality retry +3"): translated as log text.
                files.push(file_row(
                    &wk.file,
                    &i18n::log_line(&wk.step),
                    share,
                    false,
                    fps,
                    wk.secs,
                ));
            }
            for job in &s.cpu_jobs {
                let (step, share, parts) = match (job.phase, job.parts) {
                    (Some((phase, _)), Some((done, total))) => (
                        i18n::trf("{} {} of {}", &[&i18n::tr(phase), &done, &total]),
                        Some(done as f32 / total.max(1) as f32),
                        true,
                    ),
                    (Some((phase, share)), None) => (i18n::tr(phase), share, false),
                    (None, _) => (i18n::tr("starting"), None, false),
                };
                files.push(file_row(&job.name, &step, share, parts, None, job.secs));
            }
        }
        let hidden = files.len().saturating_sub(MAX_FILE_ROWS);
        files.truncate(MAX_FILE_ROWS);
        let files_more = if hidden > 0 {
            i18n::trf("and {} more", &[&i18n::group_thousands(hidden)])
        } else {
            String::new()
        };
        // The first half on the left, the rest on the right: each column reads top to bottom,
        // and one column (left, then right) keeps the order.
        let mut files_left = files;
        let files_right = files_left.split_off(files_left.len().div_ceil(2));

        let taskbar_pct = (fraction * 100.0).clamp(1.0, 99.0) as u64;
        let taskbar = if s.status == Status::Running && s.run_total > 0 {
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

        ViewModel {
            status_key,
            status_label,
            has_folder,
            empty_folder,
            folder_title: match s.dir.as_deref() {
                Some(dir) => folder_name(dir),
                None => i18n::tr("No folder selected"),
            },
            folder_path: s.dir.clone().unwrap_or_default(),
            folder_summary: if has_folder || s.status == Status::Scanning {
                file_count_text(s)
            } else {
                // The drop zone below says how (drop or click) and that subfolders count.
                i18n::tr("Choose the folders to optimize.")
            },
            busy,
            scanning: s.status == Status::Scanning,
            scan_progress: if s.scan.total > 0 {
                s.scan.done as f32 / s.scan.total as f32
            } else {
                -1.0
            },
            scan_detail: scan_detail(s.scan.phase),
            processing,
            can_start: has_folder && !busy && s.pending_files > 0,
            stop_enabled: matches!(s.status, Status::Running | Status::Paused),
            paused,
            show_stats: processing || has_run || s.status == Status::Error,
            show_log: processing || s.status == Status::Error || (has_run && has_logs),
            show_history: s.history_count > 0,
            history_text: history_text(s.history_count),
            log_revision: self.logs.revision(),
            overall_progress: fraction as f32,
            overall_percent: format!("{pct}%"),
            current_file,
            window_title,
            metrics,
            workers,
            files_left,
            files_right,
            files_more,
            taskbar,
        }
    }
}

/// Running files listed at most: with 200 at once, the list would push the log off the page.
const MAX_FILE_ROWS: usize = 32;

// ------------------------------------------------------------------- text helpers

/// One file's line: its name, its folder shortened, its step ("verifying 45% · 120 fps") and
/// its time so far; the bar only when the share is known (a step with parts already says
/// "12 of 150", so no percentage is added).
pub(super) fn file_row(
    path: &str,
    step: &str,
    share: Option<f32>,
    parts: bool,
    extra: Option<String>,
    secs: u64,
) -> FileRowData {
    let mut step = step.to_string();
    if let Some(f) = share.filter(|_| !parts) {
        step += &format!(" {:.0}%", f * 100.0);
    }
    if let Some(part) = extra {
        step += " · ";
        step += &part;
    }
    let (folder, name) = split_display_path(path);
    FileRowData {
        name: name.to_string(),
        folder,
        step,
        time: i18n::format_duration(Duration::from_secs(secs)),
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
/// waiting for memory inside `BigLossyGate`. `automatic`: the count without the setting, which
/// audio and documents never go past.
pub(super) fn cpu_jobs_metric(s: &StateDto, automatic: usize) -> (String, String) {
    let slots = s.cpu_files_max;
    let running = s.cpu_jobs.len();
    let waiting_gate = s
        .cpu_jobs
        .iter()
        .filter(|j| j.phase.is_some_and(|(p, _)| p == "waiting for memory"))
        .count();
    let detail = if s.cpu_waiting_memory {
        i18n::trf("of {} · memory limit", &[&slots])
    } else if let Some((limit, stage)) =
        crate::engine::active_stage_limit(&s.type_progress, slots.min(automatic))
            .filter(|&(l, _)| running <= l)
    {
        i18n::trf("of {} ({})", &[&limit, &i18n::tr(stage)])
    } else if waiting_gate > 0 {
        i18n::trf("of {} · {} waiting", &[&slots, &waiting_gate])
    } else {
        i18n::trf("of {} slots", &[&slots])
    };
    (i18n::group_thousands(running), detail)
}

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

/// The scan's current step and how far it is.
pub(super) fn scan_text(scan: &ScanDto) -> String {
    let (done, total) = (
        i18n::group_thousands(scan.done),
        i18n::group_thousands(scan.total),
    );
    let found = i18n::plural(scan.found, "file found", "files found");
    match scan.phase {
        ScanPhase::Listing => i18n::trf(
            "Scanning… {} found so far",
            &[&i18n::plural(scan.found, "media file", "media files")],
        ),
        ScanPhase::Animations => i18n::trf(
            "{} · checking GIFs and WebPs: {} of {}",
            &[&found, &done, &total],
        ),
        ScanPhase::History => i18n::trf("{} · comparing with the processed history…", &[&found]),
        ScanPhase::Contents => i18n::trf(
            "{} · comparing by content: {} of {}",
            &[&found, &done, &total],
        ),
    }
}

/// Why the scan's current step is needed.
pub(super) fn scan_detail(phase: ScanPhase) -> String {
    match phase {
        ScanPhase::Listing => i18n::tr("Looking for media in the folders and their subfolders."),
        ScanPhase::Animations => {
            i18n::tr("Each one is opened to tell whether it is animated or a still picture.")
        }
        ScanPhase::History => i18n::tr("Files already processed are left out of the queue."),
        ScanPhase::Contents => i18n::tr(
            "These files are the same size as processed ones: each is read whole to tell whether it was only moved, renamed or copied.",
        ),
    }
}

pub(super) fn file_count_text(s: &StateDto) -> String {
    if s.status == Status::Scanning {
        return scan_text(&s.scan);
    }
    if s.total_files == 0 {
        return i18n::tr(
            "No videos or images in this folder or its subfolders. Choose another folder.",
        );
    }
    let mut parts = vec![
        i18n::plural(s.total_files, "file found", "files found"),
        i18n::trf("{} ready", &[&i18n::group_thousands(s.pending_files)]),
    ];
    if s.skipped_known > 0 {
        parts.push(i18n::trf(
            "{} already processed",
            &[&i18n::group_thousands(s.skipped_known)],
        ));
    }
    if s.skipped_small_gifs > 0 {
        parts.push(i18n::trf(
            "{} kept as GIF",
            &[&i18n::plural(s.skipped_small_gifs, "GIF", "GIFs")],
        ));
    }
    if s.skipped_generated > 0 {
        parts.push(i18n::trf(
            "{} ignored",
            &[&i18n::group_thousands(s.skipped_generated)],
        ));
    }
    parts.join(" · ")
}

pub(super) fn history_text(count: usize) -> String {
    i18n::trf(
        "{} remembered",
        &[&i18n::plural(
            count,
            "processed file is",
            "processed files are",
        )],
    )
}

/// Last path component ("D:\Videos\Trip" -> "Trip"); a drive root stays as it is.
pub(super) fn folder_name(dir: &str) -> String {
    Path::new(dir)
        .file_name()
        .map_or_else(|| dir.to_string(), |n| n.to_string_lossy().into_owned())
}

pub(super) fn idle_file_text(s: &StateDto) -> String {
    match s.status {
        Status::Done if s.run_total > 0 => i18n::trf(
            "Batch complete · {} made smaller · {} kept · {} skipped · {} failed",
            &[
                &s.compressed_this_run,
                &s.kept_this_run,
                &s.skipped_this_run,
                &s.failed_this_run,
            ],
        ),
        Status::Done => i18n::tr("Batch complete"),
        Status::Ready if s.pending_files > 0 => i18n::tr("Ready to process"),
        Status::Error => i18n::tr("Check the activity log"),
        _ => i18n::tr("No active file"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{CpuJob, TelemetryDto, WorkerDto};

    fn base_state() -> StateDto {
        StateDto {
            status: Status::Idle,
            dir: None,
            total_files: 0,
            pending_files: 0,
            skipped_known: 0,
            skipped_generated: 0,
            skipped_small_gifs: 0,
            history_count: 0,
            run_total: 0,
            completed_this_run: 0,
            compressed_this_run: 0,
            kept_this_run: 0,
            skipped_this_run: 0,
            failed_this_run: 0,
            space_saved_mb: 0.0,
            queue_counts: [(0, 0); 4],
            queue_revision: 0,
            cpu_jobs: Vec::new(),
            type_progress: [(0, 0, 0); 4],
            cpu_waiting_memory: false,
            cpu_files_max: 15,
            scan: ScanDto::default(),
            telemetry: TelemetryDto {
                total_fps: 0,
                total_speed: 0.0,
                active_progress_sum: 0.0,
                nvenc_util: 0.0,
                vram_gb: 0.0,
                workers: Vec::new(),
            },
        }
    }

    #[test]
    fn clock_freezes_while_paused_and_resets_rate_on_stage_change() {
        let t0 = Instant::now();
        let mut clock = RunClock::default();
        clock.update(Status::Running, t0);
        assert_eq!(
            clock.elapsed(t0 + Duration::from_secs(20)),
            Duration::from_secs(20)
        );

        // Pause freezes elapsed time; resume continues from banked time.
        clock.update(Status::Paused, t0 + Duration::from_secs(20));
        assert_eq!(
            clock.elapsed(t0 + Duration::from_secs(600)),
            Duration::from_secs(20)
        );
        clock.update(Status::Running, t0 + Duration::from_secs(600));
        assert_eq!(
            clock.elapsed(t0 + Duration::from_secs(610)),
            Duration::from_secs(30)
        );

        // Seed video stage then switch to CPU stage: rolling window resets on stage change.
        assert_eq!(
            clock.sample_rate(true, 10, t0 + Duration::from_secs(610)),
            None
        );
        assert!(clock.was_video_stage);
        let t_cpu = t0 + Duration::from_secs(620);
        let _ = clock.sample_rate(false, 10, t_cpu);
        assert!(!clock.was_video_stage);
        assert_eq!(clock.samples.len(), 1);
        // After 30s in CPU stage with 3 new files -> 6.0 files/min.
        let rate = clock.sample_rate(false, 13, t_cpu + Duration::from_secs(30));
        assert_eq!(rate.as_deref(), Some("6.0"));
    }

    #[test]
    fn files_per_minute_after_the_first_minute() {
        assert_eq!(files_per_minute(50, Duration::from_secs(30)), None);
        assert_eq!(files_per_minute(0, Duration::from_secs(600)), None);
        assert_eq!(
            files_per_minute(12_343, Duration::from_secs(8_131)).as_deref(),
            Some("91")
        );
        assert_eq!(
            files_per_minute(5, Duration::from_secs(120)).as_deref(),
            Some("2.5")
        );
        assert_eq!(
            files_per_minute(120_000, Duration::from_secs(60)).as_deref(),
            Some("120,000")
        );
    }

    #[test]
    fn log_buffer_caps_lines_parses_timestamps_and_re_translates() {
        let mut buf = LogBuffer::default();
        let initial: Vec<String> = (0..MAX_LOG_LINES - 1)
            .map(|i| format!("Line {i}"))
            .collect();
        let added = buf.push_batch(&initial);
        assert_eq!(added.len(), MAX_LOG_LINES - 1);
        assert_eq!(buf.revision(), 1);

        let more = buf.push_batch(&[
            "[19:49:19] [Images] Kept a.png (already optimal)".to_string(),
            "[19:49:20] [Documents] Kept b.pdf (already optimal)".to_string(),
        ]);
        assert_eq!(more[0].tone, "kept");
        assert_eq!(buf.all_localized().len(), MAX_LOG_LINES);
        assert_eq!(buf.all_localized()[0].text, "Line 1");
        assert_eq!(buf.revision(), 2);

        let prev = i18n::current();
        i18n::set(i18n::Lang::PtBr);
        let localized = buf.all_localized();
        i18n::set(prev);
        assert_eq!(
            localized.last().unwrap().text,
            "[Documentos] Mantido b.pdf (já está no ótimo)"
        );
    }

    #[test]
    fn presenter_localizes_decimals_and_eta_in_pt_br() {
        let mut s = base_state();
        s.status = Status::Running;
        s.dir = Some(r"D:\Media".into());
        s.run_total = 10;
        s.completed_this_run = 2;
        s.space_saved_mb = 1536.0;
        s.type_progress[0] = (2, 10, 1);
        s.telemetry = TelemetryDto {
            total_fps: 144,
            total_speed: 2.5,
            active_progress_sum: 0.5,
            nvenc_util: 68.0,
            vram_gb: 3.4,
            workers: vec![WorkerDto {
                file: r"D:\Media\clip.mp4".into(),
                step: "encoding".into(),
                percent: 50,
                fps: 144,
                speed: 2.5,
                secs: 45,
            }],
        };

        let t0 = Instant::now();
        let mut presenter = UiPresenter::new(s, vec!["ffmpeg"], Vec::new());
        let _ = presenter.render(t0, 15);

        let prev = i18n::current();
        i18n::set(i18n::Lang::PtBr);
        let vm = presenter.render(t0 + Duration::from_secs(120), 15);
        i18n::set(prev);

        assert_eq!(vm.metrics[2].value, "1,5 GB");
        assert_eq!(vm.metrics[3].value, "144 fps");
        assert_eq!(vm.metrics[3].detail, "2,5x");
        assert_eq!(vm.metrics[4].detail, "3,4 GB VRAM");
        assert!(
            vm.files_left[0].step.contains("144 fps (2,5x)"),
            "{}",
            vm.files_left[0].step
        );
        assert!(
            vm.current_file.contains("faltam cerca de"),
            "{}",
            vm.current_file
        );
    }

    #[test]
    fn about_state_transitions_and_relanguage() {
        let mut about = AboutState::default();
        about.apply(AboutEvent::ToolLists {
            found: vec!["ffmpeg", "pingo"],
            missing: vec!["beeim"],
        });
        about.apply(AboutEvent::ToolsChecking(true));
        assert!(about.render().tools_checking);

        about.apply(AboutEvent::ToolInfoLoaded {
            rows: vec![
                ToolRowData {
                    name: "ffmpeg".into(),
                    version: "7.1".into(),
                    source: "bundled".into(),
                },
                ToolRowData {
                    name: "pingo".into(),
                    version: "1.0".into(),
                    source: "downloaded".into(),
                },
                ToolRowData {
                    name: "qpdf".into(),
                    version: "11".into(),
                    source: "bundled".into(),
                },
            ],
            status_en: "pingo and beeim are up to date.".into(),
            available: false,
        });
        let vm = about.render();
        assert!(!vm.tools_checking && !vm.tools_new);
        assert_eq!((vm.tool_rows_left.len(), vm.tool_rows_right.len()), (2, 1));

        let rel = crate::update::Release {
            version: "3.7.0".into(),
            page: "https://example.com".into(),
            zip_url: "https://example.com/a.zip".into(),
            zip_size: 10,
            sha256: "abc".into(),
        };
        about.apply(AboutEvent::UpdateChecked(Ok(Some(rel.clone()))));
        assert_eq!(about.found_release(), Some(&rel));
        assert_eq!(about.render().update_version, "3.7.0");

        let prev = i18n::current();
        i18n::set(i18n::Lang::PtBr);
        let pt_vm = about.render();
        i18n::set(prev);
        assert_eq!(pt_vm.tools_new_text, "pingo e beeim estão atualizados.");
        assert_eq!(pt_vm.update_text, "A versão 3.7.0 está disponível.");

        about.apply(AboutEvent::UpdateInstallStarted("3.7.0".into()));
        assert!(about.update_running());
        about.apply(AboutEvent::UpdateInstallFinished(Err("network".into())));
        assert!(!about.update_running());
    }

    #[test]
    fn a_failed_check_says_what_to_do_about_the_limit() {
        let shown = |error| {
            let mut about = AboutState::default();
            about.apply(AboutEvent::UpdateChecked(Err(error)));
            about.render().update_text
        };
        assert_eq!(
            shown(CheckError::Limited {
                again: "17:56".into()
            }),
            "GitHub's hourly limit of requests from your network was reached. Try again after 17:56."
        );
        assert_eq!(
            shown(CheckError::Other("no connection".into())),
            "Could not check for updates: no connection."
        );
    }

    #[test]
    fn the_start_menu_line_offers_only_what_is_left_to_do() {
        let mut about = AboutState::default();
        let mut shown = |event| {
            about.apply(event);
            let vm = about.render();
            (vm.start_menu_text, vm.start_menu_action)
        };
        let checked = |state| AboutEvent::StartMenuChecked(Ok(state));
        let missing = "mediaopti is not in the Start menu.".to_string();
        let add = "Add to Start menu".to_string();

        assert_eq!(
            shown(checked(StartMenu::Missing)),
            (missing.clone(), add.clone())
        );
        // A failure says why and can be tried again.
        assert_eq!(
            shown(AboutEvent::StartMenuFailed("Access is denied".into())),
            (
                "Could not add it to the Start menu: Access is denied.".into(),
                add.clone()
            )
        );
        assert_eq!(
            shown(checked(StartMenu::Here)),
            ("mediaopti is in the Start menu.".into(), String::new())
        );
        assert_eq!(
            shown(checked(StartMenu::Elsewhere(
                r"D:\old\mediaopti.exe".into()
            ))),
            (
                r"The Start menu shortcut opens another copy: D:\old\mediaopti.exe.".into(),
                "Point it to this copy".into()
            )
        );
        assert_eq!(
            shown(AboutEvent::StartMenuChecked(Err("damaged".into()))),
            (missing, add)
        );
        let empty = AboutState::default().render();
        assert_eq!(
            (empty.start_menu_text, empty.start_menu_action),
            Default::default()
        );
    }

    #[test]
    fn start_decisions_and_helpers() {
        assert_eq!(decide_start(true, None), StartDecision::BlockedByUpdate);
        assert_eq!(decide_start(false, None), StartDecision::StartNow);
        match decide_start(false, Some(Path::new(r"D:\"))) {
            StartDecision::ConfirmDrive(dlg) => {
                assert_eq!(dlg.action, ConfirmAction::StartWholeDrive);
                assert!(dlg.text.contains(r"D:\"));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(forget_history_dialog().action, ConfirmAction::ForgetHistory);
        assert_eq!(folder_name(r"D:\Videos\Family 2024"), "Family 2024");
        assert_eq!(folder_name(r"D:\"), r"D:\");
    }

    #[test]
    fn cpu_jobs_metric_explains_limits() {
        let mut s = base_state();
        s.status = Status::Running;
        s.run_total = 100;
        s.cpu_jobs = (0..7)
            .map(|i| CpuJob {
                name: format!("doc{i}.pdf"),
                secs: 5,
                parts: None,
                phase: Some(("pictures", None)),
            })
            .collect();
        s.type_progress = [(0, 0, 0), (0, 0, 0), (1, 20, 7), (0, 50, 0)];
        assert_eq!(
            cpu_jobs_metric(&s, 15),
            ("7".into(), "of 7 (documents)".into())
        );
        s.cpu_waiting_memory = true;
        assert_eq!(
            cpu_jobs_metric(&s, 15),
            ("7".into(), "of 15 · memory limit".into())
        );
        s.cpu_waiting_memory = false;
        s.type_progress = [(0, 0, 0), (0, 0, 0), (20, 20, 0), (10, 50, 7)];
        s.cpu_jobs[0].phase = Some(("waiting for memory", None));
        s.cpu_jobs[1].phase = Some(("waiting for memory", None));
        assert_eq!(
            cpu_jobs_metric(&s, 15),
            ("7".into(), "of 15 · 2 waiting".into())
        );
        s.cpu_jobs[0].phase = Some(("lossless", None));
        s.cpu_jobs[1].phase = Some(("lossless", None));
        assert_eq!(cpu_jobs_metric(&s, 15), ("7".into(), "of 15 slots".into()));
        // 200 chosen in Settings: the images' limit, not the documents'.
        s.cpu_files_max = 200;
        assert_eq!(cpu_jobs_metric(&s, 15), ("7".into(), "of 200 slots".into()));
        s.type_progress = [(0, 0, 0), (0, 0, 0), (1, 20, 7), (0, 50, 0)];
        assert_eq!(
            cpu_jobs_metric(&s, 15),
            ("7".into(), "of 7 (documents)".into())
        );
    }

    #[test]
    fn a_long_list_of_running_files_is_cut() {
        let mut s = base_state();
        s.status = Status::Running;
        s.run_total = 1_000;
        s.cpu_jobs = (0..200)
            .map(|i| CpuJob {
                name: format!("{i}.png"),
                secs: 1,
                parts: None,
                phase: None,
            })
            .collect();
        let mut presenter = UiPresenter::new(s, Vec::new(), Vec::new());
        let vm = presenter.render(Instant::now(), 15);
        assert_eq!(vm.files_left.len() + vm.files_right.len(), MAX_FILE_ROWS);
        assert_eq!(vm.files_more, "and 168 more");
        presenter.state.cpu_jobs.truncate(MAX_FILE_ROWS);
        assert_eq!(presenter.render(Instant::now(), 15).files_more, "");
    }

    #[test]
    fn the_scan_says_what_it_is_doing() {
        let mut s = base_state();
        s.status = Status::Scanning;
        s.dir = Some(r"D:\Media".into());
        s.scan.found = 1_322_396;
        let mut presenter = UiPresenter::new(s, Vec::new(), Vec::new());
        let vm = presenter.render(Instant::now(), 15);
        assert_eq!(
            vm.folder_summary,
            "Scanning… 1,322,396 media files found so far"
        );
        assert!(vm.scan_progress < 0.0, "no known end while listing");

        presenter.state.scan = ScanDto {
            phase: ScanPhase::Contents,
            done: 1_100,
            total: 4_400,
            ..presenter.state.scan
        };
        let vm = presenter.render(Instant::now(), 15);
        assert_eq!(
            vm.folder_summary,
            "1,322,396 files found · comparing by content: 1,100 of 4,400"
        );
        assert_eq!(vm.scan_progress, 0.25);
        assert!(vm.scan_detail.contains("moved, renamed or copied"));
    }

    #[test]
    fn running_files_and_log_tones() {
        let cases = [
            ("[Images] Saved 38 B (18%) from a.png", "saved"),
            ("[Worker 1] Saved 1.4 MB (5%) from v.mp4", "saved"),
            (
                "[Images] Converted x.bmp to x.png, saved 1 MB (6%)",
                "saved",
            ),
            ("[Documents] Kept a.pdf (already optimal)", "kept"),
            (
                "[Worker 3] Video was not smaller for v.webm; kept the original file",
                "kept",
            ),
            (
                "[Images] Failed on a.png: could not read the file",
                "failed",
            ),
            ("[Images] Saved 22 KB (1%) from a.png", "saved"),
            ("[Worker 2] Processing: v.mp4", ""),
            ("Found 39 files in D:/x", ""),
            ("Saved by the user", "saved"),
        ];
        for (message, tone) in cases {
            assert_eq!(log_tone(message), tone, "{message}");
        }
        let e = parse_log_entry("[19:49:19] [Documents] Kept a.pdf (already optimal)");
        assert_eq!(
            (e.time.as_str(), e.text.as_str()),
            ("19:49:19", "[Documents] Kept a.pdf (already optimal)")
        );
        assert_eq!(e.tone, "kept");
        // Anything else stays whole, as the message.
        for odd in ["[Documents] Kept a.pdf", "no time here", ""] {
            let e = parse_log_entry(odd);
            assert_eq!((e.time.as_str(), e.text.as_str()), ("", odd), "{odd:?}");
        }
        for (path, folder, name) in [
            (
                r"Pictures\Games\S.T.A.L.K.E.R. 2\_AAA_\concept\Artbook (12).pdf",
                r"…\_AAA_\concept",
                "Artbook (12).pdf",
            ),
            (r"Games\Fallout 4\Art.pdf", r"Games\Fallout 4", "Art.pdf"),
            (r"Skyrim\Guide.pdf", "Skyrim", "Guide.pdf"),
            ("a/b/c/d.png", "…/b/c", "d.png"),
            ("loose.png", "", "loose.png"),
        ] {
            assert_eq!(
                split_display_path(path),
                (folder.to_string(), name),
                "{path}"
            );
        }
        let row = file_row(
            r"Jogos\Doom\x.cbz",
            "pictures 3 of 9",
            Some(0.33),
            true,
            None,
            75,
        );
        assert_eq!(
            (
                row.name.as_str(),
                row.folder.as_str(),
                row.step.as_str(),
                row.time.as_str()
            ),
            ("x.cbz", r"Jogos\Doom", "pictures 3 of 9", "1:15")
        );
        let row = file_row(
            "v.mp4",
            "encoding",
            Some(0.45),
            false,
            Some("120 fps (4.0x)".into()),
            12,
        );
        assert_eq!(
            (row.step.as_str(), row.time.as_str()),
            ("encoding 45% · 120 fps (4.0x)", "0:12")
        );
    }
}
