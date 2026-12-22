//! Batch engine: folder scanning, the work queue, parallel ffmpeg workers with retries
//! and fallbacks, GPU telemetry and state broadcasting to the UI.

use crate::args::{Options, Originals};
use crate::history::History;
use crate::progress::WorkerProgress;
use crate::system::{self, PowerGuard};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

mod batch;
pub(crate) mod ffmpeg;
pub(crate) mod images;
mod queue;
mod records;
mod replace;
mod scan;
mod video;
mod vmaf;

use queue::WorkQueue;
use scan::default_backup_root;
use vmaf::round1;

pub use batch::cpu_slot_count;
pub use ffmpeg::locate_ffmpeg;
pub(crate) use queue::active_stage_limit;
pub use scan::{ScanDto, ScanPhase};

const STATE_THROTTLE: Duration = Duration::from_millis(250);
const HISTORY_SAVE_DELAY: Duration = Duration::from_secs(2);

/// Where the engine sends logs and state (the window, or a recorder in tests).
pub trait Ui: Send + Sync + 'static {
    fn log(&self, message: String);
    fn state(&self, state: &StateDto);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    Scanning,
    Ready,
    Running,
    Paused,
    Stopping,
    Done,
    Error,
}

#[derive(Default, Clone, Copy)]
struct RunStats {
    total: usize,
    completed: usize,
    compressed: usize,
    /// Left as they were and remembered: nothing smaller to make, or never to be processed.
    kept: usize,
    /// Left for later, not remembered (no disk space, changed meanwhile, a hard link...).
    skipped: usize,
    failed: usize,
    images_total: usize,
    images_done: usize,
    images_lossy: usize,
    /// CPU files by stage (audio, documents, images): queued this run, and finished.
    stage_total: [usize; 3],
    stage_done: [usize; 3],
    /// Files of each kind (`format::Kind::index`) in a row whose tools could not run
    /// (`ImageResult::ToolUnavailable`): a missing qpdf leaves the PDFs, not the pictures.
    tools_failing: [usize; crate::format::Kind::COUNT],
}

#[derive(Clone, Debug)]
pub struct WorkerDto {
    pub file: String,
    pub fps: i64,
    pub speed: f64,
    pub percent: i64,
    /// What it does now ("encoding", "measuring quality at +4"...).
    pub step: String,
    /// Seconds since it started this file.
    pub secs: u64,
}

#[derive(Clone, Debug)]
pub struct TelemetryDto {
    pub total_fps: i64,
    pub total_speed: f64,
    pub active_progress_sum: f64,
    pub nvenc_util: f64,
    pub vram_gb: f64,
    pub workers: Vec<WorkerDto>,
}

#[derive(Clone, Debug)]
pub struct StateDto {
    pub status: Status,
    pub dir: Option<String>,
    pub total_files: usize,
    pub pending_files: usize,
    pub skipped_known: usize,
    pub skipped_generated: usize,
    /// Animated GIFs under the size limit, kept as GIFs.
    pub skipped_small_gifs: usize,
    pub history_count: usize,
    pub run_total: usize,
    pub completed_this_run: usize,
    pub compressed_this_run: usize,
    pub kept_this_run: usize,
    pub skipped_this_run: usize,
    pub failed_this_run: usize,
    pub space_saved_mb: f64,
    /// Files waiting, by type (videos, audio, documents, images): count and bytes.
    pub queue_counts: [(usize, u64); 4],
    /// Changes whenever the queue's content changes (the window then reloads its list).
    pub queue_revision: u64,
    /// CPU files running now, in the order they started.
    pub cpu_jobs: Vec<CpuJob>,
    /// This run by type (videos, audio, documents, images): finished, total, running now.
    pub type_progress: [(usize, usize, usize); 4],
    /// CPU work is waiting for free memory.
    pub cpu_waiting_memory: bool,
    /// Images that may run at the same time (`Options::cpu_jobs`, or the automatic count).
    pub cpu_files_max: usize,
    /// What the scan running now is doing.
    pub scan: ScanDto,
    pub telemetry: TelemetryDto,
}

/// A CPU file running now: its name, seconds so far, its parts done (pages of a comic, images
/// of a PDF) and its current step with the share done, when known.
#[derive(Clone, Debug)]
pub struct CpuJob {
    pub name: String,
    pub secs: u64,
    pub parts: Option<(usize, usize)>,
    pub phase: Option<(&'static str, Option<f32>)>,
}

struct Inner {
    queue: WorkQueue,
    /// When each CPU file being processed was started.
    cpu_started: std::collections::HashMap<PathBuf, Instant>,
    /// The progress of the CPU files that report it (comics, PDFs).
    cpu_progress: std::collections::HashMap<PathBuf, Arc<crate::tools::Progress>>,
    cpu_waiting_memory: bool,
    /// An image beyond the automatic count waits for memory (`Engine::hold_extra_memory`).
    cpu_extra_waiting: bool,
    history: History,
    history_save_pending: bool,
    workers: BTreeMap<u32, WorkerProgress>,
    /// Each video worker's file and when it started it (kept while its row comes and goes).
    worker_files: BTreeMap<u32, (String, Instant)>,
    running_processes: usize,
    gpu_enc: f64,
    gpu_vram_mb: f64,
    working: bool,
    stop_requested: bool,
    status: Status,
    space_saved_mb: f64,
    options: Options,
    run: RunStats,
    cancel: CancellationToken,
    /// The running jobs' token (a child of `cancel`): Pause cancels it (every process ends
    /// and frees its memory), and the jobs' files go back to the front of the queue.
    release: CancellationToken,
    /// Video jobs that Pause ended, with what they had finished (taken up on Resume).
    resume: std::collections::HashMap<PathBuf, vmaf::VideoResume>,
    power: Option<PowerGuard>,
    /// Workers of the running batch, awaited by `run_batch` (files added during a run can
    /// start more).
    handles: Vec<(String, tokio::task::JoinHandle<()>)>,
    /// Ids of the video and CPU workers running now.
    video_ids: std::collections::BTreeSet<u32>,
    cpu_ids: std::collections::BTreeSet<u32>,
    /// The running batch's CPU settings (made when the first CPU file needs them).
    cpu: Option<Arc<images::CpuCtx>>,
    fatal: Arc<AtomicBool>,
    gpu_polling: bool,
}

struct EmitThrottle {
    last_sent: Option<Instant>,
    pending: bool,
}

pub struct Engine {
    ui: Box<dyn Ui>,
    /// Runtime that runs workers, ffmpeg I/O and timers (the UI thread stays free).
    rt: tokio::runtime::Handle,
    ffmpeg_path: PathBuf,
    /// External image optimizers found at start-up.
    /// Found at start-up, found again after pingo/beeim are downloaded.
    image_tools: Mutex<crate::tools::Tools>,
    data_dir: PathBuf,
    /// What the running scan is doing (shown while scanning).
    scan: Arc<scan::ScanProgress>,
    /// Set by `cancel_scan` to stop an in-progress folder scan cleanly.
    scan_cancel: Arc<AtomicBool>,
    inner: Mutex<Inner>,
    budget: Arc<crate::budget::ResourceBudget>,
    journal: Arc<replace::CommitJournal>,
    history_save_lock: Mutex<()>,
    video_runner: Arc<dyn ffmpeg::VideoRunner>,
    cpu_runner: Arc<dyn images::CpuRunner>,
    emit: Mutex<EmitThrottle>,
    /// Serializes encoder start-up so memory checks see the previous encoder's usage.
    admission: Arc<tokio::sync::Mutex<()>>,
    /// The newest settings sent by `apply_options_in_background` (older ones still waiting
    /// for the lock are dropped).
    options_generation: std::sync::atomic::AtomicU64,
    /// True while the batch is paused: running jobs are ended via `release` and no new file is started.
    paused: tokio::sync::watch::Sender<bool>,
}

enum Outcome {
    Processed,
    Skipped,
    Failed,
    Stopped,
    /// Ended by a Pause that gave its memory back; the file is queued again.
    Released,
    Empty,
    Fatal,
}

impl Engine {
    pub fn new(
        ui: Box<dyn Ui>,
        data_dir: &Path,
        ffmpeg_path: PathBuf,
        rt: tokio::runtime::Handle,
    ) -> Arc<Self> {
        Self::new_with_runners(
            ui,
            data_dir,
            ffmpeg_path,
            rt,
            Arc::new(ffmpeg::FfmpegAdapter),
            Arc::new(images::RealCpuRunner),
        )
    }

    #[cfg(test)]
    pub(crate) fn new_with_runner(
        ui: Box<dyn Ui>,
        data_dir: &Path,
        ffmpeg_path: PathBuf,
        rt: tokio::runtime::Handle,
        video_runner: Arc<dyn ffmpeg::VideoRunner>,
    ) -> Arc<Self> {
        Self::new_with_runners(
            ui,
            data_dir,
            ffmpeg_path,
            rt,
            video_runner,
            Arc::new(images::RealCpuRunner),
        )
    }

    pub(crate) fn new_with_runners(
        ui: Box<dyn Ui>,
        data_dir: &Path,
        ffmpeg_path: PathBuf,
        rt: tokio::runtime::Handle,
        video_runner: Arc<dyn ffmpeg::VideoRunner>,
        cpu_runner: Arc<dyn images::CpuRunner>,
    ) -> Arc<Self> {
        system::put_app_in_kill_on_exit_job();
        let (history, mut problems) = History::load(data_dir.join("processedFiles.txt"));
        let (journal, placeholders, unread) = replace::CommitJournal::open(data_dir);
        problems.extend(unread);
        for problem in problems {
            ui.log(problem);
        }
        let image_tools = crate::tools::Tools::discover(ffmpeg_path.clone(), data_dir);
        if placeholders > 0 {
            ui.log(format!(
                "Removed {placeholders} empty name placeholder(s) left by an interrupted run"
            ));
        }
        Arc::new(Self {
            ui,
            rt,
            ffmpeg_path,
            image_tools: Mutex::new(image_tools),
            data_dir: data_dir.to_path_buf(),
            scan: Arc::default(),
            scan_cancel: Arc::new(AtomicBool::new(false)),
            inner: Mutex::new(Inner {
                queue: WorkQueue::new(),
                cpu_started: std::collections::HashMap::new(),
                cpu_progress: std::collections::HashMap::new(),
                cpu_waiting_memory: false,
                cpu_extra_waiting: false,
                history,
                history_save_pending: false,
                workers: BTreeMap::new(),
                worker_files: BTreeMap::new(),
                running_processes: 0,
                gpu_enc: 0.0,
                gpu_vram_mb: 0.0,
                working: false,
                stop_requested: false,
                status: Status::Idle,
                space_saved_mb: 0.0,
                options: Options::default(),
                run: RunStats::default(),
                cancel: CancellationToken::new(),
                release: CancellationToken::new(),
                resume: std::collections::HashMap::new(),
                power: None,
                handles: Vec::new(),
                video_ids: std::collections::BTreeSet::new(),
                cpu_ids: std::collections::BTreeSet::new(),
                cpu: None,
                fatal: Arc::new(AtomicBool::new(false)),
                gpu_polling: false,
            }),
            budget: crate::budget::ResourceBudget::os(),
            journal,
            history_save_lock: Mutex::new(()),
            video_runner,
            cpu_runner,
            emit: Mutex::new(EmitThrottle {
                last_sent: None,
                pending: false,
            }),
            admission: Arc::new(tokio::sync::Mutex::new(())),
            options_generation: std::sync::atomic::AtomicU64::new(0),
            paused: tokio::sync::watch::Sender::new(false),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Runs blocking disk work off the async worker threads. A panic in `f` goes on in the
    /// caller, with its own message (a video job's panic then fails that file only).
    async fn blocking<T: Send + 'static>(&self, f: impl FnOnce() -> T + Send + 'static) -> T {
        match self.rt.spawn_blocking(f).await {
            Ok(v) => v,
            Err(err) if err.is_panic() => std::panic::resume_unwind(err.into_panic()),
            Err(err) => panic!("blocking file task ended: {err}"),
        }
    }

    pub fn log(&self, message: impl Into<String>) {
        self.ui.log(message.into());
    }

    pub fn snapshot(&self) -> StateDto {
        let mut s = self.lock().snapshot();
        s.scan = self.scan.snapshot();
        s
    }

    /// Broadcasts state to the UI; non-forced updates are throttled to one per 250 ms.
    pub fn send_state(self: &Arc<Self>, force: bool) {
        {
            let mut emit = self
                .emit
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let recent = emit.last_sent.is_some_and(|t| t.elapsed() < STATE_THROTTLE);
            if !force && recent {
                if !emit.pending {
                    emit.pending = true;
                    let engine = Arc::clone(self);
                    self.rt.spawn(async move {
                        tokio::time::sleep(STATE_THROTTLE).await;
                        engine.send_state(true);
                    });
                }
                return;
            }
            emit.pending = false;
            emit.last_sent = Some(Instant::now());
        }

        let state = self.snapshot();
        self.ui.state(&state);
    }

    // ---------------------------------------------------------------- external tools

    /// The external tools in use.
    pub(crate) fn tools(&self) -> crate::tools::Tools {
        self.image_tools
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Downloads pingo and beeim if they are missing (they may not be bundled), then looks
    /// for the tools again. Blocking; returns the log lines.
    pub fn download_missing_tools(&self) -> Vec<String> {
        let lines = crate::tools::download_missing(&self.tools(), &self.data_dir);
        if !lines.is_empty() {
            let found = crate::tools::Tools::discover(self.ffmpeg_path.clone(), &self.data_dir);
            *self
                .image_tools
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = found;
        }
        lines
    }

    /// Looks for the tools again (after new versions were put in place).
    pub fn reload_tools(&self) {
        let found = crate::tools::Tools::discover(self.ffmpeg_path.clone(), &self.data_dir);
        *self
            .image_tools
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = found;
    }

    /// Runs an action of the window's off its thread: it may wait for the engine's lock while
    /// a long step holds it (a queue rebuild over a library of a million files takes most of
    /// a second), and the window must stay responsive meanwhile.
    pub fn in_background(self: &Arc<Self>, action: impl FnOnce(&Arc<Self>) + Send + 'static) {
        let engine = Arc::clone(self);
        self.rt.spawn_blocking(move || action(&engine));
    }

    /// Cancels an in-progress folder scan (safe to call anytime).
    pub fn cancel_scan(&self) {
        self.scan_cancel.store(true, Ordering::SeqCst);
    }

    pub fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }

    /// The external tools found at start-up, and the missing ones.
    pub fn tool_lists(&self) -> (Vec<&'static str>, Vec<&'static str>) {
        let tools = self.tools();
        crate::tools::NAMES.iter().partition(|n| tools.has(n))
    }
}

impl Inner {
    pub(super) fn lossy_for(&self, file: &Path) -> bool {
        WorkQueue::lossy_for(file, &self.options)
    }

    pub(super) fn target_for(&self, file: &Path) -> u32 {
        WorkQueue::target_for(file, &self.options)
    }

    pub(super) fn image_pass_for(&self, file: &Path) -> crate::history::Pass {
        WorkQueue::image_pass_for(file, &self.options)
    }

    pub(super) fn want(&self, file: &Path, size: u64) -> crate::history::Pass {
        self.queue.want(file, size, &self.options)
    }

    pub(super) fn images_lossy(&self) -> bool {
        self.options.images == crate::args::ImageMode::Lossy
    }

    pub(super) fn rebuild_queue(&mut self) {
        self.queue.rebuild(&self.options, &self.history);
    }

    /// Root of the backup folder for replaced originals, if that option is chosen.
    pub(super) fn backup_root(&self) -> Option<PathBuf> {
        let Originals::BackupFolder(chosen) = &self.options.originals else {
            return None;
        };
        chosen
            .clone()
            .or_else(|| self.queue.dir().map(default_backup_root))
    }

    /// What happens to `original` when it is replaced. Backups mirror the scanned folder's
    /// structure, so originals can be found (and restored) where they belong.
    pub(super) fn disposal_for(&self, original: &Path) -> system::Disposal {
        match &self.options.originals {
            Originals::Delete => system::Disposal::Delete,
            Originals::RecycleBin => system::Disposal::RecycleBin,
            Originals::BackupFolder(_) => {
                let root = self
                    .backup_root()
                    .unwrap_or_else(|| default_backup_root(original));
                let rel = self
                    .queue
                    .dir()
                    .and_then(|d| original.strip_prefix(d).ok())
                    .map_or_else(
                        || PathBuf::from(original.file_name().unwrap_or_default()),
                        Path::to_path_buf,
                    );
                system::Disposal::MoveTo(root.join(rel))
            }
        }
    }

    pub(super) fn reset_run_tracking(&mut self) {
        self.queue.reset_run_state();
        self.cpu_started.clear();
        self.cpu_progress.clear();
        self.cpu_waiting_memory = false;
        self.cpu_extra_waiting = false;
        self.workers.clear();
        self.worker_files.clear();
        self.space_saved_mb = 0.0;
    }

    pub(super) fn snapshot(&self) -> StateDto {
        let mut total_fps = 0.0;
        let mut total_speed = 0.0;
        let mut progress_sum = 0.0;
        // While paused, the last parsed fps/speed would be stale.
        let live = self.status != Status::Paused;
        let workers = self
            .workers
            .values()
            .map(|w| {
                let (fps, speed) = if live { (w.fps, w.speed) } else { (0.0, 0.0) };
                total_fps += fps;
                total_speed += speed;
                let pct = w.percent.clamp(0.0, 100.0);
                progress_sum += pct / 100.0;
                WorkerDto {
                    file: w.file.clone(),
                    fps: fps.round() as i64,
                    speed: round1(speed),
                    percent: pct.round() as i64,
                    step: w.step.clone(),
                    secs: w.started.elapsed().as_secs(),
                }
            })
            .collect();

        let mut started: Vec<(&PathBuf, &Instant)> = self.cpu_started.iter().collect();
        started.sort_by_key(|(_, t)| **t);
        let cpu_jobs = started
            .into_iter()
            .map(|(p, t)| {
                let progress = self.cpu_progress.get(p);
                CpuJob {
                    name: self.queue.display_name(p),
                    secs: t.elapsed().as_secs(),
                    parts: progress.and_then(|pr| pr.get()),
                    phase: progress.and_then(|pr| pr.phase()),
                }
            })
            .collect();
        let r = &self.run;
        let videos_running = self.workers.len();
        let cpu_active = self.queue.cpu_active();
        let type_progress = [
            (
                r.completed.saturating_sub(r.images_done),
                r.total.saturating_sub(r.images_total),
                videos_running,
            ),
            (r.stage_done[0], r.stage_total[0], cpu_active[0]),
            (r.stage_done[1], r.stage_total[1], cpu_active[1]),
            (r.stage_done[2], r.stage_total[2], cpu_active[2]),
        ];

        StateDto {
            status: self.status,
            dir: self.queue.dir().map(|d| d.to_string_lossy().into_owned()),
            total_files: self.queue.total_files(),
            pending_files: self.queue.remaining_pending(),
            skipped_known: self.queue.skipped_known(),
            skipped_generated: self.queue.skipped_generated(),
            skipped_small_gifs: self.queue.skipped_small_gifs(),
            history_count: self.history.len(),
            run_total: self.run.total,
            completed_this_run: self.run.completed,
            compressed_this_run: self.run.compressed,
            kept_this_run: self.run.kept,
            skipped_this_run: self.run.skipped,
            failed_this_run: self.run.failed,
            space_saved_mb: round1(self.space_saved_mb),
            queue_counts: self.queue.queue_counts(),
            queue_revision: self.queue.revision(),
            cpu_jobs,
            type_progress,
            cpu_waiting_memory: self.cpu_waiting_memory || self.cpu_extra_waiting,
            cpu_files_max: batch::files_at_once(&self.options),
            scan: ScanDto::default(),
            telemetry: TelemetryDto {
                total_fps: total_fps.round() as i64,
                total_speed: round1(total_speed),
                active_progress_sum: progress_sum,
                nvenc_util: self.gpu_enc,
                vram_gb: round1(self.gpu_vram_mb / 1024.0),
                workers,
            },
        }
    }
}
