//! CPU image workers (PNG, JPEG, small GIFs), running next to the GPU video workers.
//!
//! Each image is optimized on a private copy (ASCII name, in the temp folder), and the
//! original is replaced only when the verified result is at least 0.5% smaller and the
//! original did not change meanwhile. Hard-linked files are left alone. Replacement,
//! Recycle Bin, dates and attributes work exactly as for videos.

use super::queue::CpuClaim;
use super::scan::file_state;
use super::{Engine, Inner};
use crate::format::Kind;
use crate::history::{self, ContentHash};
use crate::image;
use crate::tools::{Gate, Progress, RunError};
use crate::{args, system};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// What a "Saved" line says about quality: the score the lossy result was measured at (its
/// most changed picture or page), nothing for a lossless result.
fn quality_note(lossy: bool, score: Option<f64>) -> String {
    match (lossy, score) {
        (false, _) => String::new(),
        (true, Some(s)) => format!(" (lossy, SSIMULACRA2 {s:.1})"),
        (true, None) => " (lossy)".into(),
    }
}

/// Log a progress line every this many images (one line per image would flood the log).
const PROGRESS_EVERY: usize = 250;

pub(super) enum ImageResult {
    Smaller {
        before: u64,
        after: u64,
        /// A lossy encoder won (quality search labels look like `beeim-quantizer=81~87.4`).
        lossy: bool,
        /// SSIMULACRA2 of its most changed picture (`Optimized::lossy_score`), when lossy.
        score: Option<f64>,
        content: Option<(ContentHash, u64)>,
        /// Converted: the new file's path (the original's name is gone).
        renamed: Option<PathBuf>,
    },
    /// Nothing smaller (or not a valid image): remembered so it is not retried.
    Kept {
        content: Option<(ContentHash, u64)>,
        note: Option<String>,
    },
    /// Left alone and not remembered (hard link, changed meanwhile).
    Skipped(String),
    /// Only renamed to its real format (nothing smaller).
    Renamed {
        to: PathBuf,
        content: Option<(ContentHash, u64)>,
    },
    /// A file with the same content already had the new name: the smaller copy (`kept`) stays,
    /// the original is gone; `before` bytes were freed. `replaced`: the new version replaced it.
    Duplicate {
        before: u64,
        kept: PathBuf,
        content: Option<(ContentHash, u64)>,
        replaced: bool,
    },
    /// A tool ran out of memory (even after waiting for memory and trying again): its result
    /// would differ from a normal run's, so nothing is changed and nothing remembered.
    OutOfMemory,
    /// Could not be done (disk, permissions): not remembered, tried again next run.
    Failed(String),
    /// A tool could not run (missing, would not start, timed out): not the file's fault, so
    /// not remembered; many in a row leave the rest of the CPU queue for the next run.
    ToolUnavailable(String),
    /// Processing this file failed: remembered, not retried.
    Broken(String),
    Stopped,
}

/// A batch's CPU settings: the image pipeline's for pictures and documents, and the same
/// with the audio setting's lossiness for audio files (their cover art). Both share the CPU
/// slots and Stop/Pause.
pub(super) struct CpuCtx {
    pub image: image::Ctx,
    pub audio: image::Ctx,
    /// Images at the same time (`batch::files_at_once`).
    pub slots: usize,
    /// How many of them start on the usual memory check alone: the automatic count at most.
    /// Audio and documents stay within it; an image beyond it must have its memory held.
    pub base_slots: usize,
    /// The turn to start an image beyond `base_slots`: one worker at a time holds a file and
    /// waits for its memory, the others wait here without one.
    extra_turn: Arc<tokio::sync::Mutex<()>>,
}

/// The memory a running job answers for, when more images than the automatic count may run.
enum JobMemory {
    /// Within the automatic count: noted, not held.
    Expected(ExpectedMemory),
    /// Beyond it: held until the job ends.
    Held { _promise: Promise },
}

/// The most memory `path`'s job takes, and whether it may run beyond the automatic count: not
/// a document or audio file, nor a picture whose lossy search waits for a turn of its own
/// (`image::lossy_turn`), which could then wait for memory held by itself.
fn job_memory(path: &Path, lossy: bool) -> (u64, bool) {
    let Some(kind) = Kind::of(path).filter(|k| k.spec().is_standalone_picture) else {
        return (PAGE_COMMIT, false);
    };
    // A GIF's frames and a header that can't be read say nothing about the memory needed.
    let unsized_need = CPU_ADMISSION_RESERVE;
    match image::pixel_count(path) {
        Some(px) => {
            let need = picture_job_memory(px, lossy);
            let big = lossy && px.saturating_mul(LOSSY_BYTES_PER_PIXEL) >= image::BIG_LOSSY_JOB;
            let need = if kind == Kind::Gif {
                need.max(unsized_need)
            } else {
                need
            };
            (need, !big)
        }
        None => (unsized_need, true),
    }
}

impl CpuCtx {
    pub(super) fn new(image: image::Ctx, options: &crate::args::Options, slots: usize) -> Self {
        // Cover art follows the picture quality floor (`image.target`); the audio setting
        // only says whether it may be lossy.
        let audio = image::Ctx {
            lossy: options.audio == crate::args::ImageMode::Lossy,
            ..image.clone()
        };
        Self {
            image,
            audio,
            slots,
            base_slots: slots.min(super::cpu_slot_count()),
            extra_turn: Arc::default(),
        }
    }

    fn for_file(&self, path: &Path) -> &image::Ctx {
        if Kind::of(path).is_some_and(Kind::is_audio) {
            &self.audio
        } else {
            &self.image
        }
    }
}

impl Inner {
    /// Base CPU job settings without engine callbacks (see [`Engine::job_opts_for`]).
    fn base_job_opts(&self) -> JobOpts {
        JobOpts {
            temp: self
                .options
                .temp_dir
                .clone()
                .filter(|d| d.is_dir())
                .unwrap_or_else(std::env::temp_dir),
            fix_ext: self.options.fix_ext,
            busy: None,
            note: None,
            warn: None,
        }
    }
}

/// Coarse seam isolating CPU tool execution (images, audio, PDFs, archives) from
/// queueing, memory admission, and commit-journal orchestration.
pub(crate) trait CpuRunner: Send + Sync {
    fn missing_for(&self, tools: &crate::tools::Tools, kind: Kind) -> Option<&'static str> {
        tools.missing_for(kind)
    }

    fn supports_lossy(&self, tools: &crate::tools::Tools, kind: Kind) -> bool {
        tools.supports_lossy(kind)
    }

    fn optimize(
        &self,
        ctx: &image::Ctx,
        kind: Kind,
        original: &Path,
        src: &Path,
        work: &Path,
    ) -> Result<image::Optimized, RunError>;
}

/// Production [`CpuRunner`] dispatching directly to image/audio/pdf/archive pipelines.
pub(crate) struct RealCpuRunner;

impl CpuRunner for RealCpuRunner {
    fn optimize(
        &self,
        ctx: &image::Ctx,
        kind: Kind,
        _original: &Path,
        src: &Path,
        work: &Path,
    ) -> Result<image::Optimized, RunError> {
        dispatch_optimize(ctx, kind, src, work)
    }
}

struct CpuRunOutcome {
    result: ImageResult,
    lossless_only: bool,
}

impl Engine {
    /// Builds [`JobOpts`] wired to this engine's in-progress tracker, content history, and log.
    fn job_opts_for(self: &Arc<Self>, base: JobOpts, strip: bool) -> JobOpts {
        let e_busy = Arc::clone(self);
        let e_note = Arc::clone(self);
        let e_warn = Arc::clone(self);
        JobOpts {
            busy: Some(Arc::new(move |p: &Path| {
                e_busy.lock().queue.is_in_progress(p)
            })),
            note: Some(Arc::new(move |p: &Path, actual_lossy: bool| {
                let target = e_note.lock().target_for(p);
                e_note.note_content_now(p, history::Pass::image(actual_lossy, strip, target))
            })),
            warn: Some(Arc::new(move |line: String| e_warn.log(line))),
            ..base
        }
    }
    /// Settings for the image pipeline under the current options.
    /// `slots`: how many tools may run at once (one per worker; idle ones are borrowed).
    pub(super) fn image_ctx(
        &self,
        options: &crate::args::Options,
        slots: usize,
        cancel: tokio_util::sync::CancellationToken,
    ) -> image::Ctx {
        image::Ctx {
            tools: self.tools(),
            lossy: options.images == crate::args::ImageMode::Lossy,
            target: f64::from(options.image_target),
            lossy_min_gain: 0.03,
            strip: options.strip,
            strict_alpha: false,
            lossy_docs: options.lossy_docs,
            threads: if slots > 1 { 1 } else { 0 },
            timeout: std::time::Duration::from_secs(900),
            gate: Gate::new(cancel, Some(self.paused.subscribe())),
            max: max_parts(options),
            slots: (slots > 1)
                .then(|| crate::budget::Slots::with_lendable(slots, super::cpu_slot_count())),
            budget: Arc::clone(&self.budget),
            progress: None,
        }
    }

    /// A big GIF whose video wasn't smaller: optimize it as a GIF instead (from a video
    /// worker, so it counts as that worker's file).
    pub(super) async fn gif_as_image(
        self: &Arc<Self>,
        worker_id: u32,
        input: &Path,
        display: &str,
        release: tokio_util::sync::CancellationToken,
    ) -> super::Outcome {
        // The job's release token: a Pause ends the optimizer (and frees its memory) like any
        // CPU job.
        let (ctx, disposal, lossy, strip, base_opts) = {
            let inner = self.lock();
            (
                Arc::new(self.image_ctx(&inner.options, 2, release)),
                inner.disposal_for(input),
                inner.images_lossy(),
                inner.options.strip,
                inner.base_job_opts(),
            )
        };
        let opts = self.job_opts_for(base_opts, strip);
        self.reset_worker(worker_id, display, "optimizing as GIF");
        self.send_state(false);
        let (p, journal, runner) = (
            input.to_path_buf(),
            Arc::clone(&self.journal),
            Arc::clone(&self.cpu_runner),
        );
        // Video worker ids are 1-4 and image workers' go up to 200 (`args::ALLOWED_CPU_JOBS`):
        // these image-temp names use a separate range.
        let run = self
            .blocking(move || {
                process_image(
                    &ctx,
                    &*runner,
                    &p,
                    worker_id + 1000,
                    &disposal,
                    &opts,
                    &journal,
                )
            })
            .await;
        self.lock().workers.remove(&worker_id);
        let outcome = match &run.result {
            ImageResult::Stopped => super::Outcome::Stopped,
            ImageResult::Failed(_) | ImageResult::ToolUnavailable(_) => super::Outcome::Failed,
            ImageResult::Smaller { before, after, .. } => {
                self.log(format!(
                    "[Worker {worker_id}] {display} stays a GIF: {:.0}% smaller as an image",
                    100.0 * (before - after) as f64 / *before as f64
                ));
                super::Outcome::Processed
            }
            _ => super::Outcome::Skipped,
        };
        // Recorded like any finished image (history, savings, log); the video job doesn't
        // count it as completed (see `Completion`).
        {
            let mut inner = self.lock();
            inner.run.images_total += 1;
            inner.run.stage_total[2] += 1;
        }
        // Its new content (or the kept GIF's) went through the video attempt as well: moved
        // or renamed later, it is recognised as done for video too, not encoded again.
        let tried_as_video = match &run.result {
            ImageResult::Smaller { content, .. } | ImageResult::Kept { content, .. } => *content,
            _ => None,
        };
        // Stopped by a Pause: `finish_image` puts it back in the CPU queue, so the GIF pass
        // runs again on Resume (the video attempt is not redone: see `gif_fallback`).
        self.finish_image(input, lossy && !run.lossless_only, None, run.result);
        if let Some((hash, size)) = tried_as_video {
            self.lock()
                .history
                .add_content(hash, size, history::Pass::Video);
            self.schedule_history_save();
        }
        outcome
    }

    /// Waits until starting another image looks safe for memory (`ResourceBudget::can_admit_cpu`;
    /// the claim checks again under its lock and records the admission). Only a real shortage
    /// (less than 2 GB free) is shown and logged, not the spacing of a burst. Returns false on Stop.
    async fn wait_for_image_memory(&self, cancel: &tokio_util::sync::CancellationToken) -> bool {
        loop {
            let active = {
                let inner = self.lock();
                inner.queue.active_cpu_total() + inner.running_processes
            };
            let (ok, memory) = self.budget.can_admit_cpu(active);
            if ok {
                self.lock().cpu_waiting_memory = false;
                return true;
            }
            let short =
                memory.is_some_and(|m| m.available_commit < crate::budget::IMAGE_MIN_FREE_COMMIT);
            // Shown like a video waiting for memory: once in the log, and on its progress row.
            let first = short && !std::mem::replace(&mut self.lock().cpu_waiting_memory, true);
            if first {
                let free = memory.map_or(0.0, |m| m.available_commit as f64 / 1_073_741_824.0);
                self.log(format!("[Memory] CPU work waits for free memory ({free:.1} GB available, 2 GB needed per new file)"));
            }
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
                () = cancel.cancelled() => return false,
            }
        }
    }

    /// Memory for a claimed image beyond the automatic count: waits, showing it, until free
    /// memory and temp space cover it, or until the running files are back within that count
    /// (it then starts like any other). Also returns on Stop: the job then ends at once.
    async fn hold_extra_memory(
        &self,
        cpu: &CpuCtx,
        path: &Path,
        lossy: bool,
        temp: &Path,
        progress: &Progress,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> JobMemory {
        let file = path.to_path_buf();
        let (need, may_be_extra, size) = self
            .blocking(move || {
                let (need, extra) = job_memory(&file, lossy);
                (need, extra, std::fs::metadata(&file).map_or(0, |m| m.len()))
            })
            .await;
        let disk = size.saturating_mul(8).saturating_add(64 << 20);
        let mut waited = false;
        let memory = loop {
            if !self.wait_while_paused(cancel).await || cancel.is_cancelled() {
                break JobMemory::Expected(self.budget.expect_cpu(need));
            }
            // Without room for its work files it would be skipped for this run.
            if may_be_extra
                && self
                    .budget
                    .reserve_disk(temp, disk, crate::budget::DISK_RESERVE)
                    .is_ok()
            {
                if let Some(promise) = self.budget.admit_extra_cpu(need) {
                    break JobMemory::Held { _promise: promise };
                }
            }
            {
                let mut inner = self.lock();
                let active = inner.queue.active_cpu_total(); // this file included
                if active <= cpu.base_slots && self.budget.can_admit_cpu(active.saturating_sub(1)).0
                {
                    break JobMemory::Expected(self.budget.expect_cpu(need));
                }
                inner.cpu_extra_waiting = true;
            }
            if !waited {
                waited = true;
                progress.begin("waiting for memory", 0);
            }
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(250)) => {}
                () = cancel.cancelled() => {}
            }
        };
        if waited {
            self.lock().cpu_extra_waiting = false;
            progress.begin("", 0);
        }
        memory
    }

    pub(super) async fn run_image_worker(self: Arc<Self>, worker_id: u32, cpu: Arc<CpuCtx>) {
        let more_than_automatic = cpu.slots > cpu.base_slots;
        let mut extra_turn = None;
        loop {
            let mut needs_turn = false;
            let cancel = self.lock().cancel.clone();
            if !self.wait_while_paused(&cancel).await || !self.wait_for_image_memory(&cancel).await
            {
                self.lock().cpu_ids.remove(&worker_id);
                break;
            }
            let claimed = {
                let mut inner = self.lock();
                if !inner.working || inner.stop_requested {
                    inner.cpu_ids.remove(&worker_id);
                    break;
                }
                // Checked again in the claim's own lock: another worker may have been let in
                // since. A worker that only waits for its stage takes nothing.
                let active = inner.queue.active_cpu_total() + inner.running_processes;
                let extra = more_than_automatic && inner.queue.active_cpu_total() >= cpu.base_slots;
                let claim = if extra && extra_turn.is_none() {
                    needs_turn = true;
                    CpuClaim::Wait
                } else if self.budget.can_admit_cpu(active).0 {
                    let videos_still_running =
                        !inner.video_ids.is_empty() && !inner.fatal.load(Ordering::SeqCst);
                    inner.queue.claim_cpu(videos_still_running, cpu.base_slots)
                } else {
                    CpuClaim::Wait
                };
                match claim {
                    CpuClaim::File(path, stage, heavy, announce) => {
                        inner
                            .cpu_started
                            .insert(path.clone(), std::time::Instant::now());
                        self.budget.record_cpu_admission();
                        let disposal = inner.disposal_for(&path);
                        // Noted in the claim's own lock, before the file's header is read:
                        // an extra image checked meanwhile leaves room for this one.
                        let expected = (more_than_automatic && !extra)
                            .then(|| JobMemory::Expected(self.budget.expect_cpu(PAGE_COMMIT)));
                        Some((
                            extra,
                            expected,
                            path.clone(),
                            stage,
                            heavy,
                            announce,
                            inner.lossy_for(&path),
                            inner.options.strip,
                            disposal,
                            inner.base_job_opts(),
                        ))
                    }
                    CpuClaim::Wait => None,
                    // Leaving in the same lock as the empty check: files added later start
                    // a new worker.
                    CpuClaim::Done => {
                        inner.cpu_ids.remove(&worker_id);
                        break;
                    }
                }
            };
            let Some((
                extra,
                mut memory,
                path,
                stage,
                heavy,
                announce,
                lossy,
                strip,
                disposal,
                base_opts,
            )) = claimed
            else {
                if needs_turn {
                    tokio::select! {
                        turn = Arc::clone(&cpu.extra_turn).lock_owned() => extra_turn = Some(turn),
                        () = cancel.cancelled() => {}
                    }
                    continue;
                }
                extra_turn = None;
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_millis(300)) => {}
                    () = cancel.cancelled() => {}
                }
                continue;
            };
            let temp = base_opts.temp.clone();
            let opts = self.job_opts_for(base_opts, strip);
            if let Some(line) = announce {
                self.log(line);
            }
            self.send_state(false);
            let progress = Arc::new(Progress::default());
            self.lock()
                .cpu_progress
                .insert(path.clone(), Arc::clone(&progress));
            if extra {
                memory = Some(
                    self.hold_extra_memory(&cpu, &path, lossy, &temp, &progress, &cancel)
                        .await,
                );
            }
            extra_turn = None;
            let (cpu2, p2, journal, runner) = (
                Arc::clone(&cpu),
                path.clone(),
                Arc::clone(&self.journal),
                Arc::clone(&self.cpu_runner),
            );
            let job_cancel = self.lock().release.clone();
            let run = self
                .blocking(move || {
                    // Kept until the job ends, whatever way it ends.
                    let mut memory = memory;
                    if let Some(JobMemory::Expected(m)) = &mut memory {
                        m.set(job_memory(&p2, lossy).0);
                    }
                    let base = cpu2.for_file(&p2);
                    let gate = Gate {
                        cancel: job_cancel,
                        progress: Some(Arc::clone(&progress)),
                        short_of_memory: Arc::default(),
                        ..base.gate.clone()
                    };
                    let ctx2 = &image::Ctx {
                        progress: Some(progress),
                        gate,
                        ..base.clone()
                    };
                    // A slot is free unless a big job borrowed it: then wait for it back.
                    if ctx2.slots.as_ref().is_some_and(|s| !s.acquire(&ctx2.gate)) {
                        return CpuRunOutcome {
                            result: ImageResult::Stopped,
                            lossless_only: false,
                        };
                    }
                    let mut r = isolated(|| {
                        process_image(ctx2, &*runner, &p2, worker_id, &disposal, &opts, &journal)
                    });
                    // Out of memory: wait for memory and try the file again (twice at most).
                    for _ in 0..2 {
                        if !matches!(r.result, ImageResult::OutOfMemory)
                            || !ctx2.budget.wait_for_job_memory(&ctx2.gate)
                        {
                            break;
                        }
                        ctx2.gate
                            .short_of_memory
                            .store(false, std::sync::atomic::Ordering::Relaxed);
                        r = isolated(|| {
                            process_image(
                                ctx2, &*runner, &p2, worker_id, &disposal, &opts, &journal,
                            )
                        });
                    }
                    if let Some(s) = &ctx2.slots {
                        s.release(1);
                    }
                    r
                })
                .await;
            self.finish_image(
                &path,
                lossy && !run.lossless_only,
                Some((stage, heavy)),
                run.result,
            );
        }
    }

    fn finish_image(
        self: &Arc<Self>,
        path: &Path,
        lossy: bool,
        claimed: Option<(usize, bool)>,
        result: ImageResult,
    ) {
        // The floor of the file now holding the content: a WAV made into FLAC is remembered
        // at FLAC's, else the FLAC would be queued again at a lower picture floor.
        let written = match &result {
            ImageResult::Smaller {
                renamed: Some(new), ..
            } => new.as_path(),
            ImageResult::Renamed { to, .. } => to.as_path(),
            ImageResult::Duplicate { kept, .. } => kept.as_path(),
            _ => path,
        };
        let done = {
            let inner = self.lock();
            history::Pass::image(lossy, inner.options.strip, inner.target_for(written))
        };
        let mut remembered = false;
        let (mut log, mut extra) = (None, None);
        let tag = match Kind::of(path).map(Kind::stage) {
            Some(0) => "[Audio]",
            Some(1) => "[Documents]",
            _ => "[Images]",
        };
        let progress = {
            let mut inner = self.lock();
            inner.queue.finish_cpu(path, claimed);
            inner.cpu_started.remove(path);
            let display = inner.queue.display_name(path);
            let kind = Kind::of(path).unwrap_or(Kind::Png);
            if !matches!(
                result,
                ImageResult::Stopped | ImageResult::ToolUnavailable(_)
            ) {
                inner.run.tools_failing[kind.index()] = 0;
            }
            if !matches!(result, ImageResult::Stopped) {
                inner.run.completed += 1;
                inner.run.images_done += 1;
                let stage = Kind::of(path).map_or(2, Kind::stage);
                inner.run.stage_done[stage] += 1;
            }
            inner.cpu_progress.remove(path);
            // A GIF here that is known as a video went through the video attempt: its new
            // content counts as tried for video too (moved later, it isn't encoded again).
            let tried_as_video = args::is_gif(path) && inner.history.contains(path);
            let mut remember = |inner: &mut Inner, content: Option<(ContentHash, u64)>| {
                inner.history.add_pass(path, done);
                if let Some((hash, size)) = content {
                    inner.history.add_content(hash, size, done);
                    if tried_as_video {
                        inner.history.add_content(hash, size, history::Pass::Video);
                    }
                }
                remembered = true;
            };
            match result {
                ImageResult::Smaller {
                    before,
                    after,
                    lossy,
                    score,
                    content,
                    renamed,
                } => {
                    inner.run.compressed += 1;
                    inner.run.images_lossy += usize::from(lossy);
                    inner.space_saved_mb += (before - after) as f64 / (1024.0 * 1024.0);
                    remember(&mut inner, content);
                    let saved = format!(
                        "{} ({:.0}%)",
                        format_size(before - after),
                        100.0 * (before - after) as f64 / before.max(1) as f64
                    );
                    let quality = quality_note(lossy, score);
                    log = Some(match renamed {
                        Some(new) => {
                            inner.history.add_pass(&new, done);
                            inner.queue.mark_moved(path, &new, Some(after));
                            format!(
                                "{tag} Converted {display} to {}, saved {saved}{quality}",
                                new.file_name().unwrap_or_default().to_string_lossy()
                            )
                        }
                        None => format!("{tag} Saved {saved} from {display}{quality}"),
                    });
                }
                ImageResult::Kept { content, note } => {
                    inner.run.kept += 1;
                    remember(&mut inner, content);
                    log = Some(match note {
                        Some(note) => format!("{tag} Kept {display}: {note}"),
                        None => format!("{tag} Kept {display} (already optimal)"),
                    });
                }
                ImageResult::Renamed { to, content } => {
                    inner.run.kept += 1;
                    inner.history.add_pass(&to, done);
                    inner.queue.mark_moved(path, &to, None);
                    if let Some((hash, size)) = content {
                        inner.history.add_content(hash, size, done);
                    }
                    remembered = true;
                    log = Some(format!(
                        "{tag} Renamed {display} to {} (its real format)",
                        to.file_name().unwrap_or_default().to_string_lossy()
                    ));
                }
                ImageResult::Duplicate {
                    before,
                    kept,
                    content,
                    replaced,
                } => {
                    inner.run.compressed += 1;
                    inner.space_saved_mb += before as f64 / (1024.0 * 1024.0);
                    inner.history.add_pass(&kept, done);
                    inner
                        .queue
                        .mark_moved(path, &kept, content.as_ref().map(|(_, size)| *size));
                    if let Some((hash, size)) = content {
                        inner.history.add_content(hash, size, done);
                    }
                    remembered = true;
                    let name = kept
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    log = Some(if replaced {
                        format!("{tag} {display}: {name} had the same content; it now holds the smaller version and the original was removed")
                    } else {
                        format!("{tag} {display}: {name} already has the same content and is smaller; the original was removed")
                    });
                }
                ImageResult::Skipped(why) => {
                    inner.run.skipped += 1;
                    log = Some(format!("{tag} Skipped {display}: {why}"));
                }
                ImageResult::Failed(err) => {
                    inner.run.failed += 1;
                    inner.queue.mark_failed(path);
                    log = Some(format!("{tag} Failed on {display}: {err}"));
                }
                ImageResult::ToolUnavailable(err) => {
                    inner.run.failed += 1;
                    inner.queue.mark_failed(path);
                    inner.run.tools_failing[kind.index()] += 1;
                    log = Some(format!("{tag} Failed on {display}: {err} (a tool problem, not the file's: tried again next run)"));
                    if inner.run.tools_failing[kind.index()] == TOOL_FAILURES_TO_STOP {
                        // Only this kind's files not started yet leave the queue: the others'
                        // tools may work.
                        let s = kind.stage();
                        let left = inner.queue.drop_cpu_kind(kind);
                        inner.run.stage_total[s] = inner.run.stage_total[s].saturating_sub(left);
                        inner.run.total = inner.run.total.saturating_sub(left);
                        inner.run.images_total = inner.run.images_total.saturating_sub(left);
                        let what = kind.label();
                        extra = Some(format!(
                            "Tools kept failing to start or finish ({TOOL_FAILURES_TO_STOP} {what} files in a row); \
                             the {left} {what} file(s) not started are left for the next run"
                        ));
                    }
                }
                ImageResult::Broken(err) => {
                    inner.run.failed += 1;
                    inner.queue.mark_failed(path);
                    remember(&mut inner, None);
                    log = Some(format!(
                        "{tag} Failed on {display}: {err} (remembered in history, will not retry)"
                    ));
                }
                ImageResult::OutOfMemory => {
                    inner.run.failed += 1;
                    inner.queue.mark_failed(path);
                    log = Some(format!("{tag} Failed on {display}: not enough memory; left as it was, tried again next run"));
                }
                // Stop, or a Pause that released the memory: back to the front of the queue
                // (it starts over on Resume).
                ImageResult::Stopped => {
                    if inner.working && !inner.stop_requested {
                        inner.queue.requeue_cpu(path);
                        // A big GIF's GIF pass may come back here in a batch with no CPU
                        // worker (only videos, or theirs gone): one is started to take it.
                        self.spawn_workers(&mut inner);
                    }
                }
            }
            let r = &inner.run;
            (r.images_done.is_multiple_of(PROGRESS_EVERY) && r.images_done > 0).then(|| {
                format!(
                    "[Progress] {}/{} audio, documents and images done, {:.0} MB saved so far",
                    r.images_done, r.images_total, inner.space_saved_mb
                )
            })
        };
        if remembered {
            self.schedule_history_save();
        }
        for line in log.into_iter().chain(extra).chain(progress) {
            self.log(line);
        }
        self.send_state(false);
    }
}

use crate::budget::{
    picture_job_memory, ExpectedMemory, Promise, CPU_ADMISSION_RESERVE, LOSSY_BYTES_PER_PIXEL,
    PAGE_COMMIT,
};

/// Runs one CPU job so that a panic in it (a bug, a malformed file nobody foresaw) fails that
/// file only, not remembered: the worker, its CPU slot and the counters carry on as for any
/// failure.
fn isolated(job: impl FnOnce() -> CpuRunOutcome) -> CpuRunOutcome {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).unwrap_or_else(|payload| {
        CpuRunOutcome {
            result: ImageResult::Failed(format!(
                "internal error: {}",
                panic_text(payload.as_ref())
            )),
            lossless_only: false,
        }
    })
}

/// A panic's message.
pub(super) fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(ToString::to_string)
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".into())
}

/// CPU files in a row whose tools could not run before the rest of the CPU queue is left for
/// the next run (a quarantined or broken tool would otherwise fail every file).
const TOOL_FAILURES_TO_STOP: usize = 20;

/// The maximum-effort parts in use (Advanced options). Benchmarks can pick parts with the
/// `MEDIAOPTI_MAX_PARTS` environment variable (comma-separated `Max` field names; test builds only).
fn max_parts(options: &crate::args::Options) -> image::Max {
    if cfg!(test) {
        if let Ok(names) = std::env::var("MEDIAOPTI_MAX_PARTS") {
            return image::Max::from_names(&names.split(',').map(str::trim).collect::<Vec<_>>());
        }
    }
    options.max
}

/// "38 B", "812 KB", "4.5 MB", "1.2 GB" (in English: a log line), the unit chosen after
/// rounding.
fn format_size(bytes: u64) -> String {
    crate::i18n::bytes_en(bytes)
}

fn content_of(path: &Path) -> Option<(ContentHash, u64)> {
    let size = std::fs::metadata(path).ok()?.len();
    Some((history::hash_file(path).ok()?, size))
}

/// Optimizes one image and, if worthwhile, replaces the original. Blocking.
/// Per-run settings of the CPU jobs besides the image pipeline's.
/// Answers "is another worker processing this file now?".
pub(super) type BusyCheck = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

pub(super) struct JobOpts {
    /// Where work folders go first.
    pub temp: PathBuf,
    /// Rename pictures whose extension doesn't match their format.
    pub fix_ext: bool,
    /// Whether another worker is processing a file now (a duplicate must not be replaced or
    /// removed under it).
    pub busy: Option<BusyCheck>,
    /// Records a new version's content in the history before it replaces an original
    /// (`(written_path, actual_lossy)`).
    pub note: Option<NoteContent>,
    /// Logs a problem that doesn't change the result (dates that could not be restored).
    pub warn: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

pub(super) type NoteContent =
    Arc<dyn Fn(&Path, bool) -> std::io::Result<(ContentHash, u64)> + Send + Sync>;

/// Pure plan for one CPU job (format identity, rename target, lossy-tool availability,
/// in-place eligibility, and temp work factor).
#[derive(Debug, PartialEq, Eq)]
struct CpuPlan {
    named: Kind,
    kind: Kind,
    fix_to: Option<&'static str>,
    no_lossy_tools: bool,
    in_place: bool,
    work_factor: u64,
}

/// What the plan is made from: the file's name, its first bytes, and the tools at hand.
#[derive(Clone, Copy)]
struct CpuFacts<'a> {
    named: Kind,
    sniffed: Option<Kind>,
    ext: &'a str,
    fix_ext: bool,
    real_ext: Option<&'static str>,
    path_len: usize,
    is_ascii: bool,
    has_lossy_part: bool,
    supports_lossy: bool,
}

fn resolve_cpu_plan(facts: CpuFacts<'_>) -> CpuPlan {
    let CpuFacts {
        named,
        sniffed,
        ext,
        fix_ext,
        real_ext,
        path_len,
        is_ascii,
        has_lossy_part,
        supports_lossy,
    } = facts;
    let pictures = [Kind::Png, Kind::Jpg, Kind::Gif];
    let kind = if pictures.contains(&named) {
        sniffed.filter(|k| pictures.contains(k)).unwrap_or(named)
    } else {
        named
    };
    let spec = kind.spec();
    let fix_to = if fix_ext && named.spec().fix_ext_eligible {
        real_ext.filter(|real| !image::ext_is(real, ext))
    } else {
        None
    };
    let no_lossy_tools = has_lossy_part && !supports_lossy;
    let ascii_short = path_len < 248 && is_ascii;
    let in_place = match spec.in_place {
        crate::format::InPlace::ShortPath => path_len < 248,
        crate::format::InPlace::MatchingAsciiShort => kind == named && ascii_short,
        crate::format::InPlace::Never => false,
    };
    let work_factor = if spec.in_place == crate::format::InPlace::ShortPath && in_place {
        2
    } else {
        spec.work_factor
    };
    CpuPlan {
        named,
        kind,
        fix_to,
        no_lossy_tools,
        in_place,
        work_factor,
    }
}

/// Whether `existing` holds the same content as the original (`src`, its private copy):
/// the same picture with the same metadata, the same decoded audio with the same tags and
/// cover art, a CBZ with the CBR's files, a 7z with the RAR's files, else the same bytes. Only then may one of the two
/// go: whichever stays must hold everything the other has.
#[expect(
    clippy::disallowed_methods,
    reason = "copies the existing file into the job's own work folder"
)]
fn same_content(
    ctx: &image::Ctx,
    kind: image::Kind,
    src: &Path,
    existing: &Path,
    work: &Path,
) -> Result<bool, RunError> {
    let copy = work.join(format!("existing.{}", args::ext_lower(existing)));
    if std::fs::copy(existing, &copy).is_err() {
        return Ok(false);
    }
    match args::ext_lower(existing).as_str() {
        "flac" => {
            let want = crate::audio::audio_hash(ctx, src)?;
            Ok(want.is_some()
                && crate::audio::audio_hash(ctx, &copy)? == want
                && crate::audio::same_tags_and_art(ctx, src, &copy)?)
        }
        "cbz" if kind == image::Kind::Cbr => crate::archive::same_as_cbr_work(ctx, work, &copy),
        "7z" if kind == image::Kind::Rar => crate::archive::same_archive_files(ctx, src, &copy),
        _ if image::real_picture_ext(&copy).is_some() && image::real_picture_ext(src).is_some() => {
            Ok(image::same_metadata(ctx, src, &copy) && image::same_picture(ctx, src, &copy)?)
        }
        _ => Ok(history::hash_file(src)
            .ok()
            .is_some_and(|h| history::hash_file(&copy).ok() == Some(h))),
    }
}

/// Optimizes one image (or audio file, document) and, if worthwhile, replaces the original.
/// Conversions and extension fixes save under the new name; if that name is taken by a file
/// with the same content, the smaller of the two is kept (the other and the original go
/// as `disposal` says), else the new file gets a number ("a (2).png"). Blocking.
#[expect(
    clippy::disallowed_methods,
    reason = "copies the original into the job's own work folder"
)]
fn process_image(
    ctx: &image::Ctx,
    runner: &dyn CpuRunner,
    path: &Path,
    worker_id: u32,
    disposal: &system::Disposal,
    opts: &JobOpts,
    journal: &super::replace::CommitJournal,
) -> CpuRunOutcome {
    let plain = |result| CpuRunOutcome {
        result,
        lossless_only: false,
    };
    static NEXT_JOB: AtomicU64 = AtomicU64::new(0);
    let Some(named) = Kind::of(path) else {
        return plain(ImageResult::Skipped("not an image".into()));
    };
    let ext = args::ext_lower(path);
    let sniffed = matches!(named, Kind::Png | Kind::Jpg | Kind::Gif)
        .then(|| image::sniff_picture(path))
        .flatten();
    let probe_kind = if matches!(named, Kind::Png | Kind::Jpg | Kind::Gif) {
        sniffed
            .filter(|k| matches!(k, Kind::Png | Kind::Jpg | Kind::Gif))
            .unwrap_or(named)
    } else {
        named
    };
    let real_ext = if opts.fix_ext && named.spec().fix_ext_eligible {
        image::real_picture_ext(path)
    } else {
        None
    };
    let plan = resolve_cpu_plan(CpuFacts {
        named,
        sniffed,
        ext: &ext,
        fix_ext: opts.fix_ext,
        real_ext,
        path_len: path.as_os_str().len(),
        is_ascii: path.to_str().is_some_and(str::is_ascii),
        has_lossy_part: image::has_lossy_part(ctx, probe_kind),
        supports_lossy: runner.supports_lossy(&ctx.tools, probe_kind),
    });
    let kind = plan.kind;
    let spec = kind.spec();
    let Some(state) = file_state(path) else {
        return plain(ImageResult::Failed("could not read the file".into()));
    };
    if system::hard_link_count(path).unwrap_or(1) > 1 {
        return plain(ImageResult::Skipped(
            "it is a hard link (several names for one file)".into(),
        ));
    }
    if let Some(tool) = runner.missing_for(&ctx.tools, kind) {
        return plain(ImageResult::ToolUnavailable(format!("{tool} is missing")));
    }
    // Most music has nothing to try: don't copy (to C:) or decode it.
    if kind.is_audio() && !crate::audio::worth_trying(ctx, kind, path) {
        return plain(ImageResult::Kept {
            content: content_of(path),
            note: None,
        });
    }
    // PDF pictures keep the default floor: the picture setting's lower ones are for pictures
    // (a page must stay readable).
    let pdf_ctx;
    let ctx = if spec.quality_policy == crate::format::QualityPolicy::PdfDefault
        && ctx.target < f64::from(image::DEFAULT_TARGET)
    {
        pdf_ctx = image::Ctx {
            target: f64::from(image::DEFAULT_TARGET),
            ..ctx.clone()
        };
        &pdf_ctx
    } else {
        ctx
    };
    let pictured = spec.is_standalone_picture;
    let lossy_need = if ctx.lossy && pictured && !plan.no_lossy_tools {
        image::pixel_count(path).map_or(0, |px| px.saturating_mul(LOSSY_BYTES_PER_PIXEL))
    } else {
        0
    };
    // Without its tools the lossy part can't run: lossless only, noted as lossless (said once
    // at the start of the batch, in the tools line).
    let lossless_ctx;
    let mut forced_lossless = false;
    let ctx = if ctx.lossy && plan.no_lossy_tools {
        forced_lossless = true;
        lossless_ctx = image::Ctx {
            lossy: false,
            ..ctx.clone()
        };
        &lossless_ctx
    } else {
        ctx
    };
    // Standalone pictures use every core (oxipng/ECT compute and promise their thread budget
    // only while `png_chain` runs; JPEGs don't run oxipng/ECT-mt and allow side-by-side lossy
    // methods). Documents and comic pages keep `threads: 1`.
    let threaded_ctx;
    let ctx = if pictured && ctx.threads == 1 {
        threaded_ctx = image::Ctx {
            threads: 0,
            ..ctx.clone()
        };
        &threaded_ctx
    } else {
        ctx
    };
    // Pictures carrying trailing data (motion photo, Ultra HDR, MPO, appended archive) are
    // skipped before creating a temp folder or copying the file to C:.
    if spec.has_trailing_guard && image::has_data_after_end(kind, path) {
        return plain(ImageResult::Kept {
            content: content_of(path),
            note: Some("it has data after the end of the picture (a motion photo, second picture or gain map): kept as it is".into()),
        });
    }
    let job = NEXT_JOB.fetch_add(1, Ordering::Relaxed);
    let workdir = match ctx.budget.create_work_dir(
        path,
        state.0,
        plan.work_factor,
        &opts.temp,
        &format!("mediaopti-img-{}-{job}", std::process::id()),
    ) {
        Ok(w) => w,
        Err(why) => return plain(ImageResult::Skipped(why)),
    };
    let work = workdir.path.clone();
    // Otherwise a copy with an ASCII name: some tools can't open Unicode paths. A misnamed
    // picture's copy gets its real extension (tools pick the format from it).
    let src = if plan.in_place {
        path.to_path_buf()
    } else {
        let copy = work.join(format!(
            "orig.{}",
            if kind == plan.named {
                ext.as_str()
            } else {
                kind.spec().canonical_ext
            }
        ));
        if let Err(err) = std::fs::copy(path, &copy) {
            return plain(ImageResult::Failed(format!(
                "could not copy it to the temp folder: {err}"
            )));
        }
        copy
    };
    let before = state.0;

    let optimized = runner.optimize(ctx, kind, path, &src, &work);
    if matches!(optimized, Err(RunError::Cancelled)) {
        return plain(ImageResult::Stopped);
    }
    if ctx
        .gate
        .short_of_memory
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        return plain(ImageResult::OutOfMemory);
    }
    let result = match optimized {
        Ok(r) => r,
        Err(RunError::Cancelled) => return plain(ImageResult::Stopped),
        // The file itself couldn't be processed (a tool failed on it): remembered, like a
        // video whose encode failed, so it isn't retried on every run.
        Err(RunError::Failed(err)) => return plain(ImageResult::Broken(err)),
        Err(RunError::Unavailable(err)) => return plain(ImageResult::ToolUnavailable(err)),
    };
    let lossless_only = forced_lossless || result.lossless_only;
    if result.lossless_only {
        if let Some(warn) = &opts.warn {
            warn(format!(
                "{}: its visually lossless pass needs about {:.0} GB of free memory; lossless only this time",
                path.display(),
                lossy_need as f64 / 1_073_741_824.0
            ));
        }
    }
    let smaller = result
        .best
        .as_ref()
        .map(|b| (b.clone(), std::fs::metadata(b).map_or(before, |m| m.len())))
        .filter(|(_, after)| {
            if kind.is_audio() {
                crate::audio::worth_keeping(before, *after)
            } else {
                before.saturating_sub(*after) >= (before / 200).max(1)
            }
        });
    // The new name: a conversion's (only when it is smaller), or the real format's.
    let new_ext = match (&smaller, result.new_ext) {
        (Some(_), Some(e)) => Some(e),
        (_, Some(_)) => None, // a conversion that isn't smaller isn't made
        (_, None) => plan.fix_to,
    };
    if smaller.is_none() && new_ext.is_none() {
        // A cut-off picture is "kept" too, but not because it is already optimal.
        let note = result.note.or_else(|| {
            image::looks_cut_off(kind, path).then(|| {
                "it looks cut off (damaged: its data ends early); left as it is".to_string()
            })
        });
        return CpuRunOutcome {
            result: ImageResult::Kept {
                content: content_of(path),
                note,
            },
            lossless_only,
        };
    }
    let desired_target = new_ext.map_or_else(|| path.to_path_buf(), |e| path.with_extension(e));
    let noted = std::sync::Mutex::new(None::<(ContentHash, u64)>);
    let busy_check = |p: &Path| opts.busy.as_ref().is_some_and(|b| b(p));
    let warn_fn = |line: String| {
        if let Some(w) = &opts.warn {
            w(line);
        }
    };
    let actual_lossy = ctx.lossy && !lossless_only;
    let candidate = smaller
        .as_ref()
        .map(|(best, after)| super::replace::Candidate::WorkFile {
            path: best.as_path(),
            size: *after,
            worker_id,
        });
    let outcome = match journal.commit_candidate(
        &super::replace::Commit {
            original: path,
            initial_state: Some(state),
            before_size: before,
            disposal,
            note: &|p| note(opts, p, actual_lossy, &noted),
            warn: &warn_fn,
        },
        &desired_target,
        candidate,
        &busy_check,
        |existing| same_content(ctx, kind, &src, existing, &work),
    ) {
        Ok(o) => o,
        Err(RunError::Cancelled) => {
            return CpuRunOutcome {
                result: ImageResult::Stopped,
                lossless_only,
            }
        }
        Err(RunError::Failed(e)) => {
            return CpuRunOutcome {
                result: ImageResult::Failed(e),
                lossless_only,
            }
        }
        Err(RunError::Unavailable(e)) => {
            return CpuRunOutcome {
                result: ImageResult::ToolUnavailable(e),
                lossless_only,
            }
        }
    };
    let noted_content = noted
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let img_res = match outcome {
        super::replace::CommitOutcome::Replaced {
            target,
            renamed,
            size,
        } => {
            let score = result.lossy_score;
            let lossy = score.is_some();
            let content = noted_content.or_else(|| content_of(&target));
            ImageResult::Smaller {
                before,
                after: size,
                lossy,
                score,
                content,
                renamed: renamed.then_some(target),
            }
        }
        super::replace::CommitOutcome::Renamed(to) => ImageResult::Renamed {
            content: content_of(&to),
            to,
        },
        super::replace::CommitOutcome::DuplicateReplaced {
            existing,
            saved_bytes,
            ..
        } => ImageResult::Duplicate {
            before: saved_bytes,
            content: noted_content.or_else(|| content_of(&existing)),
            kept: existing,
            replaced: true,
        },
        super::replace::CommitOutcome::DuplicateKeptExisting {
            existing,
            saved_bytes,
            ..
        } => ImageResult::Duplicate {
            before: saved_bytes,
            content: content_of(&existing),
            kept: existing,
            replaced: false,
        },
        super::replace::CommitOutcome::DuplicateKeptBoth {
            existing,
            hard_linked,
        } => {
            let note = if hard_linked {
                format!(
                    "{} has the same content (a hard link, bigger than ours); both kept",
                    existing.display()
                )
            } else {
                format!(
                    "{} has the same content but is bigger; both kept",
                    existing.display()
                )
            };
            ImageResult::Kept {
                content: content_of(path),
                note: Some(note),
            }
        }
        super::replace::CommitOutcome::BusyDuplicate(existing) => {
            let name = existing
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            ImageResult::Skipped(format!("{name} has the same content and is being processed at the same time; compared next time"))
        }
        super::replace::CommitOutcome::OriginalChanged => ImageResult::Skipped(
            "it changed while it was being optimized (it will be processed next time)".into(),
        ),
        super::replace::CommitOutcome::NoFreeName => ImageResult::Kept {
            content: content_of(path),
            note: Some("no free name for the converted file".into()),
        },
        super::replace::CommitOutcome::Failed(err) => ImageResult::Failed(err),
    };
    CpuRunOutcome {
        result: img_res,
        lossless_only,
    }
}

fn dispatch_optimize(
    ctx: &image::Ctx,
    kind: Kind,
    src: &Path,
    work: &Path,
) -> Result<image::Optimized, RunError> {
    if kind.is_audio() {
        crate::audio::optimize(ctx, kind, src, work)
    } else if kind == Kind::Pdf {
        crate::pdf::optimize(ctx, src, work)
    } else if kind.is_archive() {
        crate::archive::optimize(ctx, kind, src, work)
    } else {
        image::optimize(ctx, kind, src, work)
    }
}

fn note(
    opts: &JobOpts,
    file: &Path,
    actual_lossy: bool,
    out: &std::sync::Mutex<Option<(ContentHash, u64)>>,
) -> std::io::Result<()> {
    if let Some(n) = &opts.note {
        *out.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(n(file, actual_lossy)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::{Conversions, ImageMode, Options, Originals};
    use crate::engine::ffmpeg::FfmpegAdapter;
    use crate::engine::{StateDto, Ui};
    use std::sync::Mutex;

    #[test]
    fn format_size_scales_down_to_bytes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(38), "38 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1024), "1 KB");
        assert_eq!(format_size(831_488), "812 KB");
        // The unit is chosen after rounding: never "1024 KB", "1024.0 MB", nor a capped
        // "1023 KB" for what is 1 MB.
        assert_eq!(format_size(1024 * 1024 - 1), "1.0 MB");
        assert_eq!(format_size(1024 * 1024), "1.0 MB");
        assert_eq!(format_size(1024 * 1024 * 1024 - 30_000), "1.0 GB");
        assert_eq!(format_size(1024 * 1024 * 1024), "1.0 GB");
    }

    #[test]
    fn resolve_cpu_plan_covers_sniff_fix_ext_in_place_and_lossy_tools() {
        // Misnamed PNG -> JPEG: not eligible for short-path in-place, fix_to jpeg.
        let p = resolve_cpu_plan(CpuFacts {
            named: Kind::Png,
            sniffed: Some(Kind::Jpg),
            ext: "png",
            fix_ext: true,
            real_ext: Some("jpeg"),
            path_len: 40,
            is_ascii: true,
            has_lossy_part: true,
            supports_lossy: true,
        });
        assert_eq!(p.kind, Kind::Jpg);
        assert_eq!(p.fix_to, Some("jpeg"));
        assert!(!p.in_place);
        assert!(!p.no_lossy_tools);

        // Matching short ASCII PNG: runs in-place, factor unchanged.
        let p2 = resolve_cpu_plan(CpuFacts {
            named: Kind::Png,
            sniffed: Some(Kind::Png),
            ext: "png",
            fix_ext: true,
            real_ext: Some("png"),
            path_len: 50,
            is_ascii: true,
            has_lossy_part: true,
            supports_lossy: false,
        });
        assert!(p2.in_place);
        assert_eq!(p2.fix_to, None);
        assert!(p2.no_lossy_tools);

        // FLAC short path runs in-place with reduced work_factor = 2.
        let flac = resolve_cpu_plan(CpuFacts {
            named: Kind::Flac,
            sniffed: None,
            ext: "flac",
            fix_ext: false,
            real_ext: None,
            path_len: 100,
            is_ascii: true,
            has_lossy_part: false,
            supports_lossy: true,
        });
        assert!(flac.in_place);
        assert_eq!(flac.work_factor, 2);
        let flac_long = resolve_cpu_plan(CpuFacts {
            named: Kind::Flac,
            sniffed: None,
            ext: "flac",
            fix_ext: false,
            real_ext: None,
            path_len: 260,
            is_ascii: true,
            has_lossy_part: false,
            supports_lossy: true,
        });
        assert!(!flac_long.in_place);
        assert_eq!(flac_long.work_factor, Kind::Flac.spec().work_factor);
    }

    type CpuHandler = Box<
        dyn Fn(&image::Ctx, Kind, &Path, &Path, &Path) -> Result<image::Optimized, RunError>
            + Send
            + Sync,
    >;

    struct ScriptedCpuRunner {
        handler: CpuHandler,
    }

    impl CpuRunner for ScriptedCpuRunner {
        fn missing_for(&self, _tools: &crate::tools::Tools, _kind: Kind) -> Option<&'static str> {
            None
        }

        fn supports_lossy(&self, _tools: &crate::tools::Tools, _kind: Kind) -> bool {
            true
        }

        fn optimize(
            &self,
            ctx: &image::Ctx,
            kind: Kind,
            original: &Path,
            src: &Path,
            work: &Path,
        ) -> Result<image::Optimized, RunError> {
            (self.handler)(ctx, kind, original, src, work)
        }
    }

    #[derive(Default)]
    struct RecUi(Mutex<Vec<String>>);
    impl Ui for RecUi {
        fn log(&self, m: String) {
            self.0.lock().unwrap().push(m);
        }
        fn state(&self, _: &StateDto) {}
    }

    fn run_cpu_scripted(
        rt: &tokio::runtime::Runtime,
        name: &str,
        files: &[(&str, &[u8])],
        options: Options,
        runner: Arc<dyn CpuRunner>,
        budget: Option<Arc<crate::budget::ResourceBudget>>,
    ) -> (Arc<Engine>, Vec<String>, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("mo-cpu-scripted-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let media = dir.join("media");
        std::fs::create_dir_all(&media).unwrap();
        for (fname, data) in files {
            std::fs::write(media.join(fname), data).unwrap();
        }
        let rec = Arc::new(RecUi::default());
        struct Fwd(Arc<RecUi>);
        impl Ui for Fwd {
            fn log(&self, m: String) {
                self.0.log(m);
            }
            fn state(&self, s: &StateDto) {
                self.0.state(s);
            }
        }
        let mut engine = Engine::new_with_runners(
            Box::new(Fwd(Arc::clone(&rec))),
            &dir.join("data"),
            PathBuf::from("ffmpeg.exe"),
            rt.handle().clone(),
            Arc::new(FfmpegAdapter),
            runner,
        );
        if let Some(budget) = budget {
            Arc::get_mut(&mut engine).unwrap().budget = budget;
        }
        rt.block_on(async {
            engine.apply_options(options.clone());
            engine.load_dir(media.clone()).await;
            engine.clone().run_batch(options).await;
        });
        let logs = rec.0.lock().unwrap().clone();
        (engine, logs, dir)
    }

    /// A machine with this much free memory (commit and RAM), which no job ever uses up.
    struct FixedMemory(u64);
    impl crate::budget::SystemProbe for FixedMemory {
        fn memory_status(&self) -> Option<system::MemoryStatus> {
            Some(system::MemoryStatus {
                available_commit: self.0,
                available_physical: self.0,
            })
        }
        fn free_space(&self, _: &Path) -> Option<u64> {
            None
        }
        fn free_vram_mb(&self) -> Option<u64> {
            None
        }
    }

    /// Runs `files` small pictures with `cpu_jobs` chosen and `memory` bytes free: the most
    /// that ran at once.
    fn most_at_once(name: &str, files: usize, cpu_jobs: u32, memory: u64) -> usize {
        use std::sync::atomic::AtomicUsize;
        let (now, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let runner = Arc::new(ScriptedCpuRunner {
            handler: Box::new({
                let (now, most) = (Arc::clone(&now), Arc::clone(&most));
                move |_, _, _, _, _| {
                    let n = now.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(n, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(1500));
                    now.fetch_sub(1, Ordering::SeqCst);
                    Ok(image::Optimized::nothing())
                }
            }),
        });
        let names: Vec<String> = (0..files).map(|i| format!("{i}.png")).collect();
        let contents: Vec<Vec<u8>> = (0..files).map(|i| vec![b'x'; 2000 + i]).collect();
        let list: Vec<(&str, &[u8])> = names
            .iter()
            .zip(&contents)
            .map(|(n, c)| (n.as_str(), c.as_slice()))
            .collect();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (engine, logs, dir) = run_cpu_scripted(
            &rt,
            name,
            &list,
            Options {
                cpu_jobs,
                videos: false,
                ..Options::default()
            },
            runner,
            Some(crate::budget::ResourceBudget::with_probe(Arc::new(
                FixedMemory(memory),
            ))),
        );
        let s = engine.snapshot();
        assert_eq!(s.kept_this_run, files, "every file done: {logs:#?}");
        assert!(!s.cpu_waiting_memory);
        assert_eq!(engine.budget.promised(), 0, "all memory given back");
        let _ = std::fs::remove_dir_all(&dir);
        most.load(Ordering::SeqCst)
    }

    #[test]
    fn the_images_setting_is_an_upper_limit_that_memory_lowers() {
        let auto = crate::engine::cpu_slot_count();
        // The first count listed with room above the automatic one.
        let Some(&chosen) = crate::args::ALLOWED_CPU_JOBS
            .iter()
            .find(|&&n| n as usize >= auto + 6)
        else {
            skip_test!("more cores than the setting goes up to");
            return;
        };
        let files = chosen as usize + 5;
        assert_eq!(
            most_at_once("plenty", files, chosen, 1 << 40),
            chosen as usize,
            "with memory to spare, as many as chosen"
        );
        // Room for the reserve, the automatic count and 3 more (their size is unknown, so
        // each counts as `CPU_ADMISSION_RESERVE`).
        let short = crate::budget::BIG_LOSSY_RESERVE + (auto as u64 + 3) * CPU_ADMISSION_RESERVE;
        let most = most_at_once("short", files, chosen, short);
        assert!(
            (auto..=auto + 3).contains(&most),
            "{most} with {auto} automatic"
        );
        assert_eq!(most_at_once("one", 3, 1, 1 << 40), 1, "a lower count too");
    }

    #[test]
    fn only_pictures_with_a_known_need_run_beyond_the_automatic_count() {
        let dir = std::env::temp_dir().join(format!("mo-job-memory-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A BMP header is enough: 14 bytes of file header, then size, width and height.
        let bmp = |name: &str, w: i32, h: i32| {
            let mut b = b"BM".to_vec();
            b.resize(14, 0);
            b.extend(40u32.to_le_bytes());
            b.extend(w.to_le_bytes());
            b.extend(h.to_le_bytes());
            b.resize(64, 0);
            let p = dir.join(name);
            std::fs::write(&p, b).unwrap();
            p
        };
        let small = bmp("small.bmp", 1000, 1000);
        assert_eq!(
            job_memory(&small, true),
            (picture_job_memory(1_000_000, true), true)
        );
        let big = bmp("big.bmp", 8000, 6000);
        assert!(!job_memory(&big, true).1, "its search waits for a turn");
        assert!(job_memory(&big, false).1, "lossless: no search");
        assert_eq!(job_memory(&dir.join("a.pdf"), true), (PAGE_COMMIT, false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lossless_only_and_panic_and_outcomes_work_via_cpu_runner() {
        let opts = Options {
            encoder: "libx264".into(),
            concurrency: 2,
            originals: Originals::Delete,
            images: ImageMode::Lossy,
            videos: false,
            docs: false,
            audio: ImageMode::Off,
            convert: Conversions::ALL,
            ..Options::default()
        };
        let runner = Arc::new(ScriptedCpuRunner {
            handler: Box::new(|_ctx, _kind, orig, _src, work| {
                let name = orig.file_name().unwrap().to_string_lossy();
                if name == "panic.png" {
                    panic!("boom");
                }
                if name == "broken.png" {
                    return Err(RunError::Failed("bad stream".into()));
                }
                let out = work.join("out.png");
                if name == "lossless.png" {
                    std::fs::write(&out, vec![b'L'; 1000]).unwrap();
                    let mut r = image::Optimized::found(Some(out), vec!["oxipng".into()]);
                    r.lossless_only = true;
                    return Ok(r);
                }
                if name == "convert.bmp" {
                    std::fs::write(&out, vec![b'C'; 500]).unwrap();
                    let mut r = image::Optimized::found(Some(out), vec!["oxipng".into()]);
                    r.new_ext = Some("png");
                    return Ok(r);
                }
                Ok(image::Optimized::nothing())
            }),
        });
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (p_lossless, p_panic, p_broken, p_kept, p_conv) = (
            vec![b'L'; 4000],
            vec![b'P'; 4000],
            vec![b'B'; 4000],
            vec![b'K'; 4000],
            vec![b'M'; 4000],
        );
        let (engine, logs, dir) = run_cpu_scripted(
            &rt,
            "outcomes",
            &[
                ("lossless.png", &p_lossless),
                ("panic.png", &p_panic),
                ("broken.png", &p_broken),
                ("kept.png", &p_kept),
                ("convert.bmp", &p_conv),
            ],
            opts,
            runner,
            None,
        );
        let text = logs.join("\n");
        let s = engine.snapshot();
        assert_eq!(
            (s.compressed_this_run, s.kept_this_run, s.failed_this_run),
            (2, 1, 2),
            "{text}"
        );
        assert!(text.contains("lossless only this time"), "{text}");
        assert!(text.contains("internal error: boom"), "{text}");
        assert!(
            dir.join("media").join("convert.png").exists()
                && !dir.join("media").join("convert.bmp").exists()
        );

        // Re-scanning under lossy mode still queues panic.png (not remembered) AND lossless.png (remembered lossless only),
        // while broken.png, kept.png, and convert.png are skipped from history.
        rt.block_on(engine.load_dir(dir.join("media")));
        assert_eq!(engine.snapshot().pending_files, 2, "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
