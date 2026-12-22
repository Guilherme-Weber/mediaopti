//! Running one ffmpeg encode attempt with live progress, and finding ffmpeg.

use super::Engine;
use crate::progress::{self, Diagnostics, WorkerProgress};
use crate::video_spec::{self, Mode};
use crate::{args, system};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

pub(crate) enum AttemptStatus {
    Exited(i32),
    Stopped,
    SpawnError(String),
}

pub(crate) struct Attempt {
    pub(crate) status: AttemptStatus,
    pub(crate) diag: Diagnostics,
}

/// Time limits for the short ffmpeg probes (reading a file's listing, its first frame) and
/// the long ones (decoding a whole audio track, reading every packet).
const PROBE_LIMIT: Duration = Duration::from_secs(120);
const LONG_PROBE_LIMIT: Duration = Duration::from_secs(3600);

/// A probe that didn't finish (out of time, ffmpeg couldn't start, Stop or Pause): it says
/// nothing about the file.
#[derive(Debug)]
pub(crate) struct Unfinished;

/// Runs an ffmpeg probe. `None` when it can't start, `cancel` (the job's release token:
/// Stop or Pause) fires first, or it runs past `limit`; the process is then killed
/// (`kill_on_drop`). A `None` after a cancel is not the file's fault: callers check
/// `Engine::is_job_released` before concluding anything from it.
pub(super) async fn probe_output(
    cmd: &mut tokio::process::Command,
    cancel: Option<&CancellationToken>,
    limit: Duration,
) -> Option<std::process::Output> {
    let cancelled = async {
        match cancel {
            Some(token) => token.cancelled().await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        out = cmd.output() => out.ok(),
        () = cancelled => None,
        () = tokio::time::sleep(limit) => None,
    }
}

/// What a failure to start ffmpeg means. Windows refusing for lack of memory
/// (ERROR_NOT_ENOUGH_MEMORY, ERROR_COMMITMENT_LIMIT) is a memory shortage: an attempt that
/// failed out of memory, which `Engine::encode` waits out and retries. Anything else (ffmpeg
/// missing, access denied) stops the videos of the batch.
pub(super) fn spawn_failure(err: &std::io::Error, diag: &mut Diagnostics) -> AttemptStatus {
    if matches!(err.raw_os_error(), Some(8 | 1455)) {
        diag.out_of_memory = true;
        AttemptStatus::Exited(1)
    } else {
        AttemptStatus::SpawnError(err.to_string())
    }
}

/// Finds the ffmpeg binary: next to the executable (release zip), in the project's `bin/`
/// folder (tests and debug builds only), otherwise on PATH.
pub fn locate_ffmpeg() -> PathBuf {
    let exe_name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let beside_exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(exe_name)));
    #[cfg(any(test, debug_assertions))]
    let dev_copy = Some(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("bin")
            .join(exe_name),
    );
    #[cfg(not(any(test, debug_assertions)))]
    let dev_copy: Option<PathBuf> = None;
    beside_exe
        .into_iter()
        .chain(dev_copy)
        .find(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from(exe_name))
}

pub(crate) type BoxFuture<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
pub(crate) type VmafOutcome = Result<Result<(f64, f64), String>, super::vmaf::Stopped>;

/// The file a video worker is on: what every encode, check and commit of its job shares.
#[derive(Clone, Copy)]
pub(crate) struct EncodeJob<'a> {
    pub worker_id: u32,
    pub input: &'a Path,
    /// Where the new version is written (`temp_name_with`).
    pub tmp: &'a Path,
    /// How the log and the window name the file.
    pub display: &'a str,
    /// The job's release token (Stop, Pause).
    pub cancel: &'a CancellationToken,
}

/// Coarse seam isolating all FFmpeg process supervision from video job orchestration.
/// Production uses [`FfmpegAdapter`]; unit tests inject a scripted or decorating adapter.
pub(crate) trait VideoRunner: Send + Sync {
    fn probe_streams<'a>(
        &'a self,
        engine: &'a Engine,
        path: &'a Path,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<video_spec::Streams, Unfinished>>;
    fn video_timing<'a>(
        &'a self,
        engine: &'a Engine,
        path: &'a Path,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<(u64, f64)>, Unfinished>>;
    fn same_audio_track<'a>(
        &'a self,
        engine: &'a Engine,
        a: &'a Path,
        b: &'a Path,
        index: usize,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<bool, Unfinished>>;
    fn encode<'a>(
        &'a self,
        engine: &'a Arc<Engine>,
        job: EncodeJob<'a>,
        plan: &'a video_spec::EncodePlan,
    ) -> BoxFuture<'a, Attempt>;
    fn measure_vmaf<'a>(
        &'a self,
        engine: &'a Engine,
        original: &'a Path,
        encoded: &'a Path,
        duration_sec: f64,
        threads: Option<usize>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, VmafOutcome>;
}

/// Production [`VideoRunner`] backed by real `ffmpeg.exe` subprocesses.
pub(crate) struct FfmpegAdapter;

impl VideoRunner for FfmpegAdapter {
    fn probe_streams<'a>(
        &'a self,
        engine: &'a Engine,
        path: &'a Path,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<video_spec::Streams, Unfinished>> {
        Box::pin(engine.ffmpeg_probe_streams(path, cancel))
    }

    fn video_timing<'a>(
        &'a self,
        engine: &'a Engine,
        path: &'a Path,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<(u64, f64)>, Unfinished>> {
        Box::pin(engine.ffmpeg_video_timing(path, cancel))
    }

    fn same_audio_track<'a>(
        &'a self,
        engine: &'a Engine,
        a: &'a Path,
        b: &'a Path,
        index: usize,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<bool, Unfinished>> {
        Box::pin(engine.ffmpeg_same_audio_track(a, b, index, cancel))
    }

    fn encode<'a>(
        &'a self,
        engine: &'a Arc<Engine>,
        job: EncodeJob<'a>,
        plan: &'a video_spec::EncodePlan,
    ) -> BoxFuture<'a, Attempt> {
        Box::pin(engine.ffmpeg_run_attempt(job, plan))
    }

    fn measure_vmaf<'a>(
        &'a self,
        engine: &'a Engine,
        original: &'a Path,
        encoded: &'a Path,
        duration_sec: f64,
        threads: Option<usize>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, VmafOutcome> {
        Box::pin(engine.ffmpeg_measure_vmaf(original, encoded, duration_sec, threads, cancel))
    }
}

impl Engine {
    /// Runs ffmpeg once, streaming its stderr into the worker's progress, with a stall
    /// watchdog and cancellation on Stop.
    #[expect(
        clippy::disallowed_methods,
        reason = "the encoder runner itself: kills only after `ask_to_quit`'s grace period"
    )]
    pub(super) async fn ffmpeg_run_attempt(
        self: &Arc<Self>,
        job: EncodeJob<'_>,
        plan: &video_spec::EncodePlan,
    ) -> Attempt {
        let EncodeJob {
            worker_id,
            input,
            tmp,
            display,
            cancel,
        } = job;
        let mut diag = Diagnostics::default();
        let options = self.lock().options.clone();
        let jobs = u64::from(options.concurrency.max(1));
        let encoder = options.video_encoder();
        let ffmpeg_args = video_spec::build_ffmpeg_args(input, tmp, &options, plan);

        let mut cmd = tokio::process::Command::new(&self.ffmpeg_path);
        // stdin is a pipe so ffmpeg can be asked to quit ("q") instead of being killed.
        cmd.args(&ffmpeg_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        system::configure_background_command(&mut cmd, true);

        // Wait for enough free memory before adding another encoder.
        // Encoders start one at a time; show why a worker sits at 0% meanwhile.
        let permit = if let Ok(permit) = self.admission.clone().try_lock_owned() {
            permit
        } else {
            let step = self.worker_step(worker_id);
            self.reset_worker(worker_id, display, "waiting to start");
            self.send_state(false);
            let permit = tokio::select! {
                permit = self.admission.clone().lock_owned() => permit,
                _ = cancel.cancelled() => {
                    return Attempt { status: AttemptStatus::Stopped, diag };
                }
            };
            self.reset_worker(worker_id, display, &step);
            permit
        };
        // A retry (AAC / CPU fallback) may come up while the batch is paused.
        if self.is_paused() {
            let step = self.worker_step(worker_id);
            self.reset_worker(worker_id, display, "paused");
            self.send_state(false);
            if !self.wait_while_paused(cancel).await {
                return Attempt {
                    status: AttemptStatus::Stopped,
                    diag,
                };
            }
            self.reset_worker(worker_id, display, &step);
        }
        if !self.wait_for_memory(worker_id, display, cancel).await {
            return Attempt {
                status: AttemptStatus::Stopped,
                diag,
            };
        }

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                let status = spawn_failure(&err, &mut diag);
                return Attempt { status, diag };
            }
        };
        system::assign_to_kill_on_exit_job(&child);
        // Counted until it exits, also on the way out of a panic.
        let running = super::vmaf::RunningProcess::new(self);

        // Give the new encoder time to allocate before the next one checks memory, unless
        // memory is plentiful. The hold ends early at the first progress line (buffers are
        // allocated by then) or when ffmpeg exits, so short files keep running in parallel.
        let warmup_done = CancellationToken::new();
        let budget = Arc::clone(&self.budget);
        let plentiful = self
            .blocking(move || budget.encoder_has_plenty(encoder, jobs))
            .await;
        if plentiful {
            drop(permit);
        } else {
            let done = warmup_done.clone();
            self.rt.spawn(async move {
                tokio::select! {
                    _ = tokio::time::sleep(crate::budget::ENCODER_ADMISSION_WARMUP) => {}
                    _ = done.cancelled() => {}
                }
                drop(permit);
            });
        }

        let started = Instant::now();
        let mut stderr = child.stderr.take().expect("stderr is piped");
        let mut buf = vec![0u8; 16 * 1024];
        let mut watchdog = tokio::time::interval(Duration::from_secs(5));
        watchdog.tick().await;
        let mut killed_for_stop = false;
        let mut killed_for_stall = false;
        let mut stdin = child.stdin.take();
        // Set once ffmpeg was asked to quit: killed only if it hasn't by then.
        let mut kill_at: Option<tokio::time::Instant> = None;

        loop {
            tokio::select! {
                read = stderr.read(&mut buf) => {
                    let n = match read {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    let chunk = String::from_utf8_lossy(&buf[..n]);
                    let (saw_progress, encoding) = {
                        let mut inner = self.lock();
                        let progress = inner
                            .workers
                            .entry(worker_id)
                            .or_insert_with(|| WorkerProgress::new(display));
                        let saw = progress::parse_chunk(progress, &mut diag, worker_id, display, &chunk);
                        (saw, progress.last_encoded_sec > 0.0)
                    };
                    if saw_progress {
                        // Only once frames are actually coming out (time= advancing) are the
                        // encoder's buffers and lookahead fully allocated.
                        if encoding {
                            warmup_done.cancel();
                        }
                        self.send_state(false);
                    }
                }
                _ = watchdog.tick(), if !killed_for_stall => {
                    let (idle, percent) = {
                        let inner = self.lock();
                        inner.workers.get(&worker_id).map_or(
                            (started.elapsed(), 0.0),
                            |w| (w.last_progress_at.elapsed(), w.percent),
                        )
                    };
                    // At >=99% ffmpeg may be rewriting the MP4 moov atom (+faststart) on a large
                    // HDD output, where no new frame progress prints for a while.
                    let limit = if percent == 0.0 { 30 } else if percent >= 99.0 { 180 } else { 60 };
                    if idle > Duration::from_secs(limit) {
                        self.log(format!(
                            "[Worker {worker_id}] Stall watchdog triggered on {display} ({}s without frame progress). Terminating process.",
                            idle.as_secs()
                        ));
                        killed_for_stall = true;
                        kill_at = Some(ask_to_quit(&mut stdin).await);
                    }
                }
                _ = cancel.cancelled(), if !killed_for_stop => {
                    killed_for_stop = true;
                    if kill_at.is_none() {
                        kill_at = Some(ask_to_quit(&mut stdin).await);
                    }
                }
                _ = tokio::time::sleep_until(kill_at.unwrap_or_else(tokio::time::Instant::now)), if kill_at.is_some() => {
                    self.log(format!("[Worker {worker_id}] ffmpeg did not quit on {display}; ending it"));
                    let _ = child.start_kill();
                    kill_at = None;
                }
            }
        }

        warmup_done.cancel();
        let exit = child.wait().await;
        drop(running);

        let status = if killed_for_stop || self.lock().stop_requested {
            AttemptStatus::Stopped
        } else {
            match exit {
                // Asked to quit, ffmpeg ends cleanly (exit 0) with a valid but cut-off
                // output: never a result.
                Ok(s) if killed_for_stall => {
                    AttemptStatus::Exited(s.code().filter(|&c| c != 0).unwrap_or(1))
                }
                Ok(s) => AttemptStatus::Exited(s.code().unwrap_or(1)),
                Err(err) => AttemptStatus::SpawnError(err.to_string()),
            }
        };
        diag.duration_sec = self
            .lock()
            .workers
            .get(&worker_id)
            .map_or(0.0, |w| w.duration_sec);
        Attempt { status, diag }
    }

    /// One encode with the retries that keep the result the same: out of memory waits for
    /// another encoder to finish and tries again (not a reason for the CPU fallback), and
    /// a failed GPU decode is redone with the CPU decoding.
    pub(super) async fn encode(
        self: &Arc<Self>,
        job: EncodeJob<'_>,
        mut plan: video_spec::EncodePlan,
    ) -> Attempt {
        let EncodeJob {
            worker_id,
            tmp,
            display,
            cancel,
            ..
        } = job;
        const MEMORY_RETRIES: u32 = 5;
        if plan.mode == Mode::CpuFallback {
            plan.gpu_decode = None;
        }
        let mut memory_retries = 0;
        loop {
            let mut attempt = self.video_runner.encode(self, job, &plan).await;
            if attempt.diag.out_of_memory && matches!(attempt.status, AttemptStatus::Exited(0)) {
                // Frames were dropped for lack of memory: never a result to keep.
                self.log(format!("[Worker {worker_id}] {display}: ffmpeg ran out of memory mid-encode; discarding its output"));
                attempt.status = AttemptStatus::Exited(1);
            }
            let (stopping, others) = {
                let inner = self.lock();
                (
                    cancel.is_cancelled() || inner.stop_requested || !inner.working,
                    inner.running_processes + inner.queue.active_cpu_total(),
                )
            };
            // The frame size changed mid-stream: scale_cuda's scaling differs a little from
            // the CPU's, so such a file is redone the way it always was.
            if plan.gpu_decode.is_some()
                && attempt.diag.reconfigured
                && matches!(attempt.status, AttemptStatus::Exited(0))
                && !stopping
            {
                plan.gpu_decode = None;
                self.log_remove(tmp);
                self.log(format!("[Worker {worker_id}] {display} changes frame size mid-stream; encoding again with CPU decoding"));
                continue;
            }
            if !matches!(attempt.status, AttemptStatus::Exited(code) if code != 0)
                || stopping
                || attempt.diag.no_video_stream
            {
                return attempt;
            }
            if attempt.diag.out_of_memory && others > 0 && memory_retries < MEMORY_RETRIES {
                memory_retries += 1;
                self.log_remove(tmp);
                self.log(format!(
                    "[Worker {worker_id}] Out of memory starting {display} next to {others} other job(s); retrying when one finishes"
                ));
                if !self
                    .wait_for_fewer_encoders(worker_id, display, others, cancel)
                    .await
                {
                    return Attempt {
                        status: AttemptStatus::Stopped,
                        diag: attempt.diag,
                    };
                }
                continue;
            }
            if plan.gpu_decode.is_some() {
                plan.gpu_decode = None;
                self.log_remove(tmp);
                self.log(format!("[Worker {worker_id}] GPU decoding failed on {display}; decoding on the CPU instead"));
                continue;
            }
            return attempt;
        }
    }

    /// Waits until fewer than `others` jobs (ffmpeg processes and CPU files) run, or 2
    /// minutes pass. False on Stop or Pause.
    async fn wait_for_fewer_encoders(
        self: &Arc<Self>,
        worker_id: u32,
        display: &str,
        others: usize,
        cancel: &CancellationToken,
    ) -> bool {
        let step = self.worker_step(worker_id);
        self.reset_worker(worker_id, display, "waiting for memory");
        self.send_state(false);
        let until = Instant::now() + Duration::from_secs(120);
        let busy = || {
            let inner = self.lock();
            inner.running_processes + inner.queue.active_cpu_total()
        };
        while busy() >= others && Instant::now() < until {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                _ = cancel.cancelled() => return false,
            }
        }
        self.reset_worker(worker_id, display, &step);
        true
    }

    /// Waits until another encoder fits in memory (RAM and, beside other encoders, GPU
    /// memory). CPU jobs and VMAF measurements count as running work. False on Stop.
    async fn wait_for_memory(
        self: &Arc<Self>,
        worker_id: u32,
        display: &str,
        cancel: &CancellationToken,
    ) -> bool {
        let mut announced = false;
        let step = self.worker_step(worker_id);
        loop {
            let (running, gpu_users, encoder) = {
                let inner = self.lock();
                let encoders = inner.running_processes;
                (
                    encoders + inner.queue.active_cpu_total(),
                    encoders,
                    inner.options.video_encoder(),
                )
            };
            let budget = Arc::clone(&self.budget);
            let (ok, memory, vram) = self
                .blocking(move || budget.may_start_encoder(encoder, running, gpu_users))
                .await;
            if ok {
                if announced {
                    self.reset_worker(worker_id, display, &step);
                    self.log(format!(
                        "[Worker {worker_id}] Memory available again; starting {display}"
                    ));
                }
                return true;
            }
            if !announced {
                announced = true;
                self.reset_worker(worker_id, display, "waiting for memory");
                let ram_gb = |b: u64| b as f64 / (1024.0 * 1024.0 * 1024.0);
                let detail = match (memory, vram) {
                    (Some(m), Some(v)) => format!(
                        " ({:.1} GB commit, {:.1} GB RAM, {:.1} GB GPU free)",
                        ram_gb(m.available_commit),
                        ram_gb(m.available_physical),
                        v as f64 / 1024.0
                    ),
                    (Some(m), None) => format!(
                        " ({:.1} GB commit, {:.1} GB RAM free)",
                        ram_gb(m.available_commit),
                        ram_gb(m.available_physical)
                    ),
                    (None, Some(v)) => format!(" ({:.1} GB GPU free)", v as f64 / 1024.0),
                    (None, None) => String::new(),
                };
                self.log(format!("[Worker {worker_id}] Waiting for free memory before starting {display}{detail}"));
                self.send_state(false);
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                _ = cancel.cancelled() => return false,
            }
        }
    }

    /// Whether `input` may be decoded on the GPU, using the `gpu_size` already parsed by
    /// [`Self::probe_streams`] (no second `ffmpeg -i` spawn): a 10-bit NVENC encoder
    /// (AV1/HEVC) and a first video stream in H.264, HEVC, AV1 or VP9 at 4:2:0, not rotated.
    /// For these the frames NVDEC + scale_cuda hand the encoder were checked to be
    /// bit-identical to the CPU path; MPEG-4 Part 2 decodes differently and 4:2:2 is
    /// converted differently, so they stay on the CPU.
    pub(super) fn gpu_decode_for(
        &self,
        streams: &video_spec::Streams,
        input: &Path,
    ) -> Option<(u32, u32)> {
        let (encoder, allowed) = {
            let inner = self.lock();
            (inner.options.video_encoder(), inner.options.gpu_decoding)
        };
        // Off in Advanced options, or MEDIAOPTI_GPU_DECODE=0 (comparisons, a driver that misbehaves).
        let off = !allowed || std::env::var_os("MEDIAOPTI_GPU_DECODE").is_some_and(|v| v == "0");
        if off || !encoder.is_10bit_nvenc() || args::is_animated_picture(input) {
            return None;
        }
        streams.gpu_size
    }

    /// Whether Stop or Pause released the job holding `cancel`.
    pub(super) fn is_job_released(&self, cancel: &CancellationToken) -> bool {
        cancel.is_cancelled() || self.lock().stop_requested
    }

    pub(super) async fn probe_streams(
        &self,
        path: &Path,
        cancel: &CancellationToken,
    ) -> Result<video_spec::Streams, Unfinished> {
        self.video_runner.probe_streams(self, path, cancel).await
    }

    pub(super) async fn same_audio_track(
        &self,
        a: &Path,
        b: &Path,
        index: usize,
        cancel: &CancellationToken,
    ) -> Result<bool, Unfinished> {
        self.video_runner
            .same_audio_track(self, a, b, index, cancel)
            .await
    }

    pub(super) async fn video_timing(
        &self,
        path: &Path,
        cancel: &CancellationToken,
    ) -> Result<Option<(u64, f64)>, Unfinished> {
        self.video_runner.video_timing(self, path, cancel).await
    }

    pub(super) async fn measure_vmaf(
        &self,
        original: &Path,
        encoded: &Path,
        duration_sec: f64,
        threads: Option<usize>,
        cancel: &CancellationToken,
    ) -> Result<Result<(f64, f64), String>, super::vmaf::Stopped> {
        self.video_runner
            .measure_vmaf(self, original, encoded, duration_sec, threads, cancel)
            .await
    }

    /// What `path` holds besides its picture (audio, subtitles, attachments, covers,
    /// chapters) and its length, from `ffmpeg -i`. `Unfinished` when a probe didn't finish:
    /// never read as "nothing there" (an encode would drop the tracks it didn't know about).
    #[expect(
        clippy::disallowed_methods,
        reason = "the probe runner: output read through `probe_output` with the release token and time limits"
    )]
    async fn ffmpeg_probe_streams(
        &self,
        path: &Path,
        cancel: &CancellationToken,
    ) -> Result<video_spec::Streams, Unfinished> {
        let mut cmd = tokio::process::Command::new(&self.ffmpeg_path);
        cmd.args(["-hide_banner", "-i"])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        system::configure_background_command(&mut cmd, true);
        let out = probe_output(&mut cmd, Some(cancel), PROBE_LIMIT)
            .await
            .ok_or(Unfinished)?;
        let listing = String::from_utf8_lossy(&out.stderr);
        if !video_spec::listing_opened(&listing) {
            // Busy (another program had it open), no access, gone: an empty listing would
            // read as "no tracks" and the encode would drop them.
            return Err(Unfinished);
        }
        let mut streams = video_spec::Streams::parse(&listing);
        if streams.hdr {
            // HDR10's static metadata travels with the frames: read from the first one.
            let mut cmd = tokio::process::Command::new(&self.ffmpeg_path);
            cmd.args(["-hide_banner", "-i"])
                .arg(path)
                .args([
                    "-map",
                    "0:V:0",
                    "-frames:v",
                    "1",
                    "-vf",
                    "showinfo",
                    "-f",
                    "null",
                    "-",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            system::configure_background_command(&mut cmd, true);
            let out = probe_output(&mut cmd, Some(cancel), PROBE_LIMIT)
                .await
                .ok_or(Unfinished)?;
            let text = String::from_utf8_lossy(&out.stderr);
            if !streams.apply_hdr_showinfo(out.status.success(), &text) {
                // The first frame wasn't decoded: "no HDR10+" would let its dynamic metadata
                // be lost, "no mastering data" would let that be lost unchecked.
                return Err(Unfinished);
            }
        }
        Ok(streams)
    }

    /// Whether audio track `index` of `a` and `b` decodes to the same samples (compared as
    /// 32-bit PCM, so 16- and 24-bit sources and their FLAC compare alike). `Unfinished` when
    /// a decode didn't finish; a failed decode is "not the same".
    #[expect(
        clippy::disallowed_methods,
        reason = "the probe runner: output read through `probe_output` with the release token and time limits"
    )]
    async fn ffmpeg_same_audio_track(
        &self,
        a: &Path,
        b: &Path,
        index: usize,
        cancel: &CancellationToken,
    ) -> Result<bool, Unfinished> {
        let md5 = |p: &Path| {
            let mut cmd = tokio::process::Command::new(&self.ffmpeg_path);
            cmd.args(["-hide_banner", "-v", "error", "-i"])
                .arg(p)
                .args([
                    "-map",
                    &format!("0:a:{index}"),
                    "-c:a",
                    "pcm_s32le",
                    "-f",
                    "md5",
                    "-",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            system::configure_background_command(&mut cmd, true);
            async move {
                let out = probe_output(&mut cmd, Some(cancel), LONG_PROBE_LIMIT)
                    .await
                    .ok_or(Unfinished)?;
                Ok(out.status.success().then_some(out.stdout))
            }
        };
        let (x, y) = (md5(a).await?, md5(b).await?);
        Ok(x.is_some() && x == y)
    }

    /// Frame count of the first video stream and longest stream duration in seconds, read
    /// from packets (no decoding, so fast even for big files; includes audio tracks on
    /// non-animated inputs so an audio truncation is never hidden). Animated pictures
    /// (GIF/WebP) are counted by decoding: GIF's demuxer hands trailing extension blocks
    /// (Photoshop's XMP) over as an extra packet. `Ok(None)` when unreadable, `Unfinished`
    /// when the read didn't finish.
    #[expect(
        clippy::disallowed_methods,
        reason = "the probe runner: output read through `probe_output` with the release token and time limits"
    )]
    async fn ffmpeg_video_timing(
        &self,
        path: &Path,
        cancel: &CancellationToken,
    ) -> Result<Option<(u64, f64)>, Unfinished> {
        let mut cmd = tokio::process::Command::new(&self.ffmpeg_path);
        cmd.args(["-hide_banner", "-v", "error", "-i"])
            .arg(path)
            .args(["-map", "0:v:0"]);
        if args::is_animated_picture(path) {
            // Each decoded frame keeps the GIF/WebP's own delay; wrapped_avframe skips any encoding.
            cmd.args([
                "-fps_mode",
                "passthrough",
                "-enc_time_base",
                "demux",
                "-c:v",
                "wrapped_avframe",
                "-f",
                "framecrc",
                "-",
            ]);
        } else {
            cmd.args(["-map", "0:a?", "-c", "copy", "-f", "framemd5", "-"]);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        system::configure_background_command(&mut cmd, true);
        let out = probe_output(&mut cmd, Some(cancel), LONG_PROBE_LIMIT)
            .await
            .ok_or(Unfinished)?;
        if !out.status.success() {
            return Ok(None);
        }
        Ok(video_spec::packet_timing(&String::from_utf8_lossy(
            &out.stdout,
        )))
    }
}

/// How long ffmpeg gets to quit after "q" before it is killed (it took ~1.6 s for a 4K
/// encode).
const QUIT_GRACE: Duration = Duration::from_secs(10);

/// Asks ffmpeg to stop by sending "q": it ends the encoder
/// properly. Killing an NVENC encode outright can make the NVIDIA driver reset the GPU
/// (nvlddmkm event 153 within a few kills; once it left the card disabled, code 43). Returns
/// when to kill it if it hasn't quit.
async fn ask_to_quit(stdin: &mut Option<tokio::process::ChildStdin>) -> tokio::time::Instant {
    use tokio::io::AsyncWriteExt;
    if let Some(s) = stdin.as_mut() {
        let _ = s.write_all(b"q").await;
        let _ = s.flush().await;
    }
    tokio::time::Instant::now() + QUIT_GRACE
}

#[cfg(test)]
mod tests {
    use super::super::{Engine, StateDto, Status, Ui};

    /// A Pause swaps the release token for the jobs after Resume; a job running when it came
    /// still sees that it was released (it used to look at the new token and go on).
    #[test]
    fn a_pause_is_seen_by_the_job_it_released() {
        struct Quiet;
        impl Ui for Quiet {
            fn log(&self, _: String) {}
            fn state(&self, _: &StateDto) {}
        }
        let rt = tokio::runtime::Runtime::new().unwrap();
        let data = std::env::temp_dir().join(format!("mo-job-token-{}", std::process::id()));
        let engine = Engine::new(
            Box::new(Quiet),
            &data,
            std::path::PathBuf::from("ffmpeg.exe"),
            rt.handle().clone(),
        );
        let token = {
            let mut inner = engine.lock();
            inner.working = true;
            inner.status = Status::Running;
            inner.release.clone()
        };
        assert!(!engine.is_job_released(&token));
        engine.set_paused(true);
        assert!(
            engine.is_job_released(&token),
            "the job's own token was cancelled by the Pause"
        );
        engine.set_paused(false);
        let next_token = engine.lock().release.clone();
        assert!(
            !engine.is_job_released(&next_token),
            "jobs started after Resume use the new token"
        );
        assert!(
            engine.is_job_released(&token),
            "released job keeps seeing its old cancelled token"
        );
        engine.lock().working = false;
        let _ = std::fs::remove_dir_all(&data);
    }

    /// A probe that never ends (a pathological file) gives up at its time limit, and Stop or
    /// Pause ends it at once; the process is killed either way.
    #[test]
    fn probes_end_at_their_limit_and_on_stop() {
        use std::process::Stdio;
        use std::time::Duration;
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let endless = || {
                let mut cmd = tokio::process::Command::new("ping");
                cmd.args(["-n", "60", "127.0.0.1"])
                    .stdout(Stdio::null())
                    .kill_on_drop(true);
                cmd
            };
            let t = std::time::Instant::now();
            assert!(
                super::probe_output(&mut endless(), None, Duration::from_secs(1))
                    .await
                    .is_none()
            );
            assert!(t.elapsed() < Duration::from_secs(10), "time limit");
            let stop = tokio_util::sync::CancellationToken::new();
            let later = stop.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                later.cancel();
            });
            let t = std::time::Instant::now();
            assert!(
                super::probe_output(&mut endless(), Some(&stop), Duration::from_secs(600))
                    .await
                    .is_none()
            );
            assert!(t.elapsed() < Duration::from_secs(10), "Stop");
            let mut quick = tokio::process::Command::new("cmd");
            quick.args(["/c", "echo", "hi"]).kill_on_drop(true);
            let out = super::probe_output(&mut quick, None, Duration::from_secs(60))
                .await
                .unwrap();
            assert!(String::from_utf8_lossy(&out.stdout).contains("hi"));
        });
    }

    /// Windows refusing to start ffmpeg for lack of memory (commit) is a memory shortage,
    /// waited out like one; it used to end every video of the batch.
    #[test]
    fn starting_without_memory_is_a_memory_shortage() {
        for code in [8, 1455] {
            let mut diag = crate::progress::Diagnostics::default();
            let status = super::spawn_failure(&std::io::Error::from_raw_os_error(code), &mut diag);
            assert!(
                matches!(status, super::AttemptStatus::Exited(1)) && diag.out_of_memory,
                "os error {code}"
            );
        }
        let mut diag = crate::progress::Diagnostics::default();
        let status = super::spawn_failure(&std::io::Error::from_raw_os_error(2), &mut diag);
        assert!(
            matches!(status, super::AttemptStatus::SpawnError(_)) && !diag.out_of_memory,
            "a missing ffmpeg is fatal"
        );
    }
}
