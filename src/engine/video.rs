//! One video job: claim, encode with fallbacks, check, commit, and finish through one funnel.

use super::ffmpeg::{Attempt, AttemptStatus, EncodeJob};
use super::scan::{file_state, FileState};
use super::vmaf::{self, round1, PresetOutput, Retry, Stopped};
use super::{Engine, Inner, Outcome};
use crate::args::{self, ImageMode};
use crate::progress::Diagnostics;
use crate::video_spec::{self, Mode};
use crate::{history, system};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Every exit path of a claimed video job funnels through [`Engine::finish_video`].
enum VideoResult {
    /// Replaced original (in place or at a newly claimed target name).
    Replaced {
        target: PathBuf,
        renamed: bool,
        saved_bytes: u64,
        final_size: u64,
        pct: i64,
    },
    /// Same-content existing copy replaced with our smaller version; original disposed.
    DuplicateReplaced {
        existing: PathBuf,
        saved_bytes: u64,
        final_size: u64,
    },
    /// Same-content existing copy was already smaller; original disposed.
    DuplicateKeptExisting {
        existing: PathBuf,
        saved_bytes: u64,
        final_size: u64,
    },
    /// Original kept unchanged and remembered in history.
    Kept {
        log: String,
        suppress_gif_pass: bool,
    },
    /// Skipped for now (not remembered; retried next run).
    Skipped { log: String, gone: bool },
    /// Failed this run only (not remembered; retried next run).
    Failed { log: String },
    /// Unrecoverable failure (remembered in history, will not retry).
    Broken { log: String },
    /// Fatal ffmpeg startup error (stops remaining video workers).
    Fatal { log: String },
    /// Ended early by Stop or Pause (requeues on Pause, keeping optional resume memo).
    EndedEarly { memo: Option<vmaf::VideoResume> },
    /// Handed off to the GIF image optimizer (already accounted for by `finish_image`).
    HandedToGif(Outcome),
}

impl Engine {
    /// A GIF whose video was not smaller: it stays a GIF and goes through the GIF optimizer,
    /// whose own checks decide. Only then: a GIF the video path failed on (encode error,
    /// damaged, not animated, no free name) is left as it is (`remember_without_gif_pass`).
    /// `None`: not a GIF, or images are off.
    async fn gif_fallback(
        self: &Arc<Self>,
        worker_id: u32,
        input: &Path,
        display: &str,
        cancel: &CancellationToken,
    ) -> Option<Outcome> {
        if !args::is_gif(input) || self.lock().options.images == ImageMode::Off {
            return None;
        }
        let outcome = self
            .gif_as_image(worker_id, input, display, cancel.clone())
            .await;
        // Done as a video, even when the GIF pass was stopped: later runs only retry the GIF
        // optimizer if it didn't finish (see `WorkQueue::place`), never the encode.
        self.add_processed(input);
        if matches!(outcome, Outcome::Stopped) && !self.lock().stop_requested {
            // A Pause ended the GIF pass: the file waits in the CPU queue (`finish_image`),
            // and this video worker carries on after Resume.
            return Some(Outcome::Released);
        }
        Some(outcome)
    }

    /// A GIF the video path failed on is done for the GIF optimizer too (all image passes),
    /// so `WorkQueue::place` doesn't send it there later: only GIFs whose video wasn't smaller go.
    fn remember_without_gif_pass(&self, input: &Path) {
        if args::is_gif(input) {
            self.lock().history.add_all_image_passes(input);
        }
    }

    pub(super) async fn process_one(self: &Arc<Self>, worker_id: u32) -> Outcome {
        let cancel = self.lock().cancel.clone();
        if !self.wait_while_paused(&cancel).await {
            return Outcome::Stopped;
        }
        let claimed = {
            let mut inner = self.lock();
            if !inner.working || inner.stop_requested {
                return Outcome::Stopped;
            }
            let next = {
                let Inner { queue, history, .. } = &mut *inner;
                queue
                    .claim_video(history)
                    .map(|input| (queue.display_name(&input), input))
            };
            if next.is_none() {
                // Leaving now, in the same lock as the check: files added later start a
                // new worker instead of waiting for this one.
                inner.video_ids.remove(&worker_id);
            }
            next
        };
        let Some((display, input)) = claimed else {
            return Outcome::Empty;
        };
        // The job runs as a task of its own: a panic in it (a bug, a malformed file nobody
        // foresaw) fails this file only, instead of ending the worker with its bookkeeping
        // half done.
        // It keeps the release token it started with: a Pause swaps `Inner::release` for a
        // new one, and the job must still see that it was released (`is_job_released`).
        let job = {
            let (engine, input, display) = (Arc::clone(self), input.clone(), display.clone());
            let cancel = self.lock().release.clone();
            tokio::spawn(async move {
                engine
                    .process_claimed(worker_id, input, display, cancel)
                    .await
            })
        };
        let result = match job.await {
            Ok(res) => res,
            Err(err) if err.is_panic() => {
                let why = super::images::panic_text(err.into_panic().as_ref());
                VideoResult::Failed {
                    log: format!("[Worker {worker_id}] Failed on {display}: internal error: {why}; left as it was (tried again next run)"),
                }
            }
            Err(_) => VideoResult::EndedEarly { memo: None },
        };
        self.finish_video(worker_id, &input, &display, result).await
    }

    /// Single exit funnel for every claimed video job (mirrors `finish_image`).
    async fn finish_video(
        self: &Arc<Self>,
        worker_id: u32,
        input: &Path,
        display: &str,
        result: VideoResult,
    ) -> Outcome {
        match result {
            VideoResult::HandedToGif(outcome) => outcome,
            VideoResult::Replaced {
                target,
                renamed,
                saved_bytes,
                final_size,
                pct,
            } => {
                let saved_mb = saved_bytes as f64 / (1024.0 * 1024.0);
                // Content was already hashed and recorded durably inside `replace_original`.
                self.add_processed(input);
                {
                    let mut inner = self.lock();
                    inner.queue.release_video(input);
                    inner.workers.remove(&worker_id);
                    if renamed {
                        inner.history.add(&target);
                        inner.queue.mark_moved(input, &target, Some(final_size));
                    }
                    inner.run.completed += 1;
                    inner.run.compressed += 1;
                    inner.space_saved_mb += saved_mb;
                }
                self.log(format!(
                    "[Worker {worker_id}] Saved {} MB ({pct}%) from {display}",
                    round1(saved_mb)
                ));
                self.send_state(false);
                Outcome::Processed
            }
            VideoResult::DuplicateReplaced {
                existing,
                saved_bytes,
                final_size,
            } => {
                let name = existing
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                self.add_processed(&existing);
                {
                    let mut inner = self.lock();
                    inner.queue.release_video(input);
                    inner.workers.remove(&worker_id);
                    inner.queue.mark_moved(input, &existing, Some(final_size));
                    inner.run.completed += 1;
                    inner.run.compressed += 1;
                    inner.space_saved_mb += saved_bytes as f64 / (1024.0 * 1024.0);
                }
                self.log(format!(
                    "[Worker {worker_id}] {display}: {name} was the same video; it now holds the smaller new version and the original was removed"
                ));
                self.send_state(false);
                Outcome::Processed
            }
            VideoResult::DuplicateKeptExisting {
                existing,
                saved_bytes,
                final_size,
            } => {
                let name = existing
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                self.remember(&existing, &existing).await;
                {
                    let mut inner = self.lock();
                    inner.queue.release_video(input);
                    inner.workers.remove(&worker_id);
                    inner.queue.mark_moved(input, &existing, Some(final_size));
                    inner.run.completed += 1;
                    inner.run.compressed += 1;
                    inner.space_saved_mb += saved_bytes as f64 / (1024.0 * 1024.0);
                }
                self.log(format!("[Worker {worker_id}] {display}: {name} is the same video and smaller; the original was removed"));
                self.send_state(false);
                Outcome::Processed
            }
            VideoResult::Kept {
                log,
                suppress_gif_pass,
            } => {
                self.release_tracking(worker_id, input);
                self.remember(input, input).await;
                if suppress_gif_pass {
                    self.remember_without_gif_pass(input);
                }
                {
                    let mut inner = self.lock();
                    inner.run.completed += 1;
                    inner.run.kept += 1;
                }
                if !log.is_empty() {
                    self.log(log);
                }
                self.send_state(false);
                Outcome::Skipped
            }
            VideoResult::Skipped { log, gone } => {
                {
                    let mut inner = self.lock();
                    inner.queue.release_video(input);
                    inner.workers.remove(&worker_id);
                    if gone {
                        inner.queue.mark_gone(input);
                    }
                    inner.run.completed += 1;
                    inner.run.skipped += 1;
                }
                if !log.is_empty() {
                    self.log(log);
                }
                self.send_state(false);
                Outcome::Skipped
            }
            VideoResult::Failed { log } => {
                {
                    let mut inner = self.lock();
                    inner.queue.release_video(input);
                    inner.workers.remove(&worker_id);
                    inner.queue.mark_failed(input);
                    inner.run.completed += 1;
                    inner.run.failed += 1;
                }
                self.log(log);
                self.send_state(true);
                Outcome::Failed
            }
            VideoResult::Broken { log } => {
                {
                    let mut inner = self.lock();
                    inner.queue.release_video(input);
                    inner.workers.remove(&worker_id);
                    inner.queue.mark_failed(input);
                    inner.run.completed += 1;
                    inner.run.failed += 1;
                }
                self.remember(input, input).await;
                self.remember_without_gif_pass(input);
                self.log(log);
                self.send_state(true);
                Outcome::Failed
            }
            VideoResult::Fatal { log } => {
                {
                    let mut inner = self.lock();
                    inner.queue.release_video(input);
                    inner.workers.remove(&worker_id);
                    inner.queue.mark_failed(input);
                    inner.run.completed += 1;
                    inner.run.failed += 1;
                }
                self.log(log);
                self.send_state(true);
                Outcome::Fatal
            }
            VideoResult::EndedEarly { memo } => {
                let (released, kept) = {
                    let mut inner = self.lock();
                    inner.workers.remove(&worker_id);
                    inner.queue.release_video(input);
                    let released = inner.working && !inner.stop_requested;
                    let mut kept = false;
                    if released {
                        inner.queue.requeue_video(input);
                        if let Some(m) = memo.filter(|m| m.primary.is_some()) {
                            inner.resume.insert(input.to_path_buf(), m);
                            kept = true;
                        }
                    } else if let Some(m) = memo {
                        m.discard();
                    }
                    (released, kept)
                };
                self.log(if released && kept {
                    format!("[Worker {worker_id}] {display} paused; on Resume it continues from its last finished step")
                } else if released {
                    format!("[Worker {worker_id}] {display} paused; on Resume its encode starts again")
                } else {
                    format!("[Worker {worker_id}] Stopped while processing {display}")
                });
                self.send_state(true);
                if released {
                    Outcome::Released
                } else {
                    Outcome::Stopped
                }
            }
        }
    }

    fn unchecked_result(worker_id: u32, display: &str, what: Option<&str>) -> VideoResult {
        let what = what.unwrap_or("its tracks");
        VideoResult::Failed {
            log: format!(
                "[Worker {worker_id}] Failed on {display}: {what} could not be checked (ffmpeg didn't finish in time or couldn't start); left as it was (tried again next run)"
            ),
        }
    }

    /// One claimed video, from its checks to its replacement.
    async fn process_claimed(
        self: &Arc<Self>,
        worker_id: u32,
        input: PathBuf,
        display: String,
        cancel: CancellationToken,
    ) -> VideoResult {
        // Size and date now, to notice if the file changes while it is being encoded
        // (still downloading, edited, synced). Also leave hard-linked files alone:
        // replacing one would split it from its other names.
        let path = input.clone();
        let (source_state, links) = self
            .blocking(move || {
                (
                    file_state(&path),
                    system::hard_link_count(&path).unwrap_or(1),
                )
            })
            .await;
        // Gone since the scan (moved, deleted, or set aside as the copy of a video with the
        // same content): nothing to do, and nothing to remember.
        if source_state.is_none() {
            return VideoResult::Skipped {
                log: format!("[Worker {worker_id}] Skipped {display}: it is no longer there"),
                gone: true,
            };
        }
        // Like the CPU files' work folders: the new version (and the quality retry's second
        // one) is written next to the original, so its drive needs room for about twice it.
        // Held for the whole job, so videos encoding at once on one drive share its space.
        let size = source_state.map_or(0, |s| s.0);
        let disk = self.budget.reserve_disk(
            input.parent().unwrap_or(&input),
            size.saturating_mul(2),
            crate::budget::VIDEO_DISK_RESERVE,
        );
        let _disk = match disk {
            Ok(d) => d,
            Err(free) => {
                let gb = |b: u64| b as f64 / 1_073_741_824.0;
                return VideoResult::Skipped {
                    log: format!(
                        "[Worker {worker_id}] Skipped {display}: its drive has {:.1} GB free for it, about {:.1} GB is needed (it will be tried next time)",
                        gb(free),
                        gb(size.saturating_mul(2) + crate::budget::VIDEO_DISK_RESERVE)
                    ),
                    gone: false,
                };
            }
        };
        if links > 1 {
            return VideoResult::Skipped {
                log: format!("[Worker {worker_id}] Skipped {display}: it is a hard link ({links} names for one file)"),
                gone: false,
            };
        }

        // Skip static 1-frame GIFs/WebPs and tiny spacers immediately.
        if args::is_animated_picture(&input) {
            let path = input.clone();
            let webp = args::is_webp(&input);
            let valid = self
                .blocking(move || crate::format::is_valid_animated_picture(&path))
                .await;
            if !valid {
                let kind_name = if webp { "WebP" } else { "GIF" };
                return VideoResult::Skipped {
                    log: format!(
                        "[Worker {worker_id}] Skipped {display}: it is no longer an animated {kind_name} (changed since the scan); it will be checked again next time"
                    ),
                    gone: false,
                };
            }
        }

        // What it holds besides the picture decides the container (MKV when MP4 can't
        // hold it) and is carried over by every attempt, then checked in the result.
        let streams = if args::is_animated_picture(&input) {
            Ok(video_spec::Streams::default())
        } else {
            self.probe_streams(&input, &cancel).await
        };
        let Ok(streams) = streams else {
            if self.is_job_released(&cancel) {
                return VideoResult::EndedEarly { memo: None };
            }
            return Self::unchecked_result(worker_id, &display, None);
        };
        let drop_data = self.lock().options.drop_data;
        if let Some(blocked) = streams.blocker(drop_data) {
            let hint = if blocked.permanent {
                ""
            } else {
                " (Advanced: Remove data tracks lets it be optimized without them)"
            };
            let verb = if blocked.permanent { "Kept" } else { "Skipped" };
            let log = format!(
                "[Worker {worker_id}] {verb} {display}: it holds {}; left as it is{hint}",
                blocked.why
            );
            return if blocked.permanent {
                VideoResult::Kept {
                    log,
                    suppress_gif_pass: false,
                }
            } else {
                VideoResult::Skipped { log, gone: false }
            };
        }
        let dropped = streams.dropped_data();
        if !dropped.is_empty() {
            self.log(format!("[Worker {worker_id}] {display}: its data tracks ({}) are left out (Advanced option)", dropped.join(", ")));
        }
        let ext = video_spec::output_ext(&input, &streams);
        let tmp = self
            .journal
            .unclaimed_temp(|n| video_spec::temp_name_with(&input, n, &ext), worker_id);
        self.reset_worker(worker_id, &display, "encoding");
        self.log_remove(&tmp);
        self.send_state(true);
        self.log(format!("[Worker {worker_id}] Processing: {display}"));

        // Audio is copied (MKV takes what MP4 can't); re-encoding it is only the retry when
        // the muxer refuses it. A picture smaller than NVENC takes goes straight to x264.
        let encoder = self.lock().options.video_encoder();
        let encoder_is_nvenc = encoder.is_nvenc();
        let too_small_for_nvenc = encoder_is_nvenc
            && streams
                .size
                .is_some_and(|size| !video_spec::nvenc_fits(encoder, size));
        let initial_mode = if too_small_for_nvenc {
            Mode::CpuFallback
        } else {
            Mode::Primary
        };
        // Paused before: what it had finished (dropped if the settings changed meanwhile).
        let mut memo = {
            let mut inner = self.lock();
            let key = vmaf::resume_key(&inner.options);
            match inner.resume.remove(&input) {
                Some(m) if m.settings == key => m,
                stale => {
                    if let Some(m) = stale {
                        m.discard();
                    }
                    vmaf::VideoResume {
                        settings: key,
                        ..Default::default()
                    }
                }
            }
        };
        let primary_done = memo.primary;
        let gpu = match primary_done {
            Some((_, _, _, gpu)) => gpu,
            None if too_small_for_nvenc => None,
            None => self.gpu_decode_for(&streams, &input),
        };
        let plan_for = |mode: Mode, gpu_decode: Option<(u32, u32)>| video_spec::EncodePlan {
            mode,
            cq_boost: 0,
            gpu_decode,
            streams: streams.clone(),
        };
        let job = EncodeJob {
            worker_id,
            input: &input,
            tmp: &tmp,
            display: &display,
            cancel: &cancel,
        };
        let mut attempt = match primary_done {
            Some((_, duration, _, _)) => {
                self.log(format!("[Worker {worker_id}] {display}: the preset encode was done before the pause; continuing with the quality retry"));
                let mut diag = Diagnostics::default();
                diag.duration_sec = duration;
                Attempt {
                    status: AttemptStatus::Exited(0),
                    diag,
                }
            }
            None => self.encode(job, plan_for(initial_mode, gpu)).await,
        };
        // The settings the final output was made with; the quality retry reuses them.
        let mut used_mode = primary_done.map_or(initial_mode, |p| p.2);

        // Audio-only file (e.g. a voice note in .mp4): skip and remember.
        if attempt.diag.no_video_stream {
            self.log_remove(&tmp);
            return VideoResult::Kept {
                log: format!(
                    "[Worker {worker_id}] Kept audio-only file (no video stream): {display}"
                ),
                suppress_gif_pass: false,
            };
        }

        // Corrupt or incomplete file: remember it so it is never retried. Out of memory also
        // prints "Invalid data found"; that file is fine.
        if attempt.diag.corrupt_input && !attempt.diag.out_of_memory {
            self.log_remove(&tmp);
            let why = attempt.diag.reason().unwrap_or_else(|| "no details".into());
            return VideoResult::Broken {
                log: format!(
                    "[Worker {worker_id}] Failed on {display}: corrupt or unreadable, ffmpeg can't decode it ({why}); remembered in history (will not retry)"
                ),
            };
        }

        let can_retry = |engine: &Engine, a: &Attempt| {
            let inner = engine.lock();
            matches!(a.status, AttemptStatus::Exited(code) if code != 0)
                && !a.diag.corrupt_input
                && !a.diag.no_video_stream
                && !a.diag.out_of_memory
                && !cancel.is_cancelled()
                && !inner.stop_requested
                && inner.working
        };
        let mut tried_cpu = too_small_for_nvenc;

        // Tiny GIF/sticker or stream rejected by the NVENC hardware -> CPU x264.
        if can_retry(self, &attempt) && attempt.diag.nvenc_unsupported {
            tried_cpu = true;
            self.log_remove(&tmp);
            self.log(format!(
                "[Worker {worker_id}] NVENC hardware limit on {display}; falling back to CPU software encoder..."
            ));
            self.reset_worker(worker_id, &display, "encoding on the CPU");
            attempt = self.encode(job, plan_for(Mode::CpuFallback, None)).await;
            used_mode = Mode::CpuFallback;
        }

        // Audio stream copy rejected by the muxer -> transcode audio to AAC. Never lossless
        // audio: the check only counts tracks, so FLAC/TrueHD/PCM would silently become AAC
        // (and the failure is rarely the audio's; the CPU fallback below copies it).
        if can_retry(self, &attempt)
            && !tried_cpu
            && initial_mode == Mode::Primary
            && !args::is_animated_picture(&input)
            && streams.lossless_audio
        {
            self.log(format!(
                "[Worker {worker_id}] The first encode failed on {display}; its audio is lossless, so it is not re-encoded to AAC"
            ));
        }
        if can_retry(self, &attempt)
            && !tried_cpu
            && initial_mode == Mode::Primary
            && !args::is_animated_picture(&input)
            && !streams.lossless_audio
        {
            self.log_remove(&tmp);
            self.log(format!(
                "[Worker {worker_id}] Stream copy failed on {display}; retrying with AAC audio transcode..."
            ));
            self.reset_worker(worker_id, &display, "encoding, audio as AAC");
            attempt = self.encode(job, plan_for(Mode::TranscodeAudio, gpu)).await;
            used_mode = Mode::TranscodeAudio;
        }

        // Final safety net: CPU fallback for NVENC encoders.
        if can_retry(self, &attempt) && !tried_cpu && encoder_is_nvenc {
            self.log_remove(&tmp);
            self.log(format!(
                "[Worker {worker_id}] Hardware pipeline failed on {display}; attempting final CPU software fallback..."
            ));
            self.reset_worker(worker_id, &display, "encoding on the CPU");
            attempt = self.encode(job, plan_for(Mode::CpuFallback, None)).await;
            used_mode = Mode::CpuFallback;
        }

        let stop_requested = self.lock().stop_requested;
        if matches!(attempt.status, AttemptStatus::Stopped) || stop_requested {
            self.log_remove(&tmp);
            return VideoResult::EndedEarly { memo: None };
        }

        let code = match attempt.status {
            AttemptStatus::SpawnError(err) => {
                self.log_remove(&tmp);
                return VideoResult::Fatal {
                    log: format!(
                        "[Worker {worker_id}] Failed on {display}: could not start ffmpeg ({}): {err}",
                        self.ffmpeg_path.display()
                    ),
                };
            }
            AttemptStatus::Exited(code) => code,
            AttemptStatus::Stopped => unreachable!(),
        };

        if code != 0 && attempt.diag.out_of_memory {
            self.log_remove(&tmp);
            return VideoResult::Failed {
                log: format!(
                    "[Worker {worker_id}] Failed on {display}: not enough memory to encode it (GPU or system); it will be tried again next run"
                ),
            };
        }
        if code != 0 {
            self.log_remove(&tmp);
            for line in &attempt.diag.error_lines {
                self.log(line.clone());
            }
            let why = attempt
                .diag
                .reason()
                .unwrap_or_else(|| "no error printed".into());
            return VideoResult::Broken {
                log: format!("[Worker {worker_id}] Failed on {display}: ffmpeg exited with code {code} ({why}); remembered in history"),
            };
        }

        let (in_path, tmp_path) = (input.clone(), tmp.clone());
        let resumed_size = primary_done.map(|p| p.0);
        let metas = self
            .blocking(move || {
                let out = match resumed_size {
                    Some(s) => Ok(s as u64),
                    None => std::fs::metadata(&tmp_path).map(|m| m.len()),
                };
                (std::fs::metadata(&in_path), out)
            })
            .await;
        let (in_meta, out_len) = match metas {
            (Ok(i), Ok(o)) => (i, o),
            (Err(err), _) | (_, Err(err)) => {
                self.log_remove(&tmp);
                return VideoResult::Failed {
                    log: format!(
                        "[Worker {worker_id}] Failed on {display}: could not read the size of the original or the new version: {err}"
                    ),
                };
            }
        };

        let in_size = in_meta.len() as f64;
        let mut out_size = out_len as f64;

        if out_size >= in_size {
            // The preset could not shrink it (typically a source that is already
            // compressed): retry stronger settings, keeping the measured quality.
            let floor = self.lock().options.vmaf_floor;
            let retry = match floor {
                Some(floor) if in_size > 0.0 => {
                    memo.primary = Some((out_size, attempt.diag.duration_sec, used_mode, gpu));
                    let retry_plan = plan_for(used_mode, gpu);
                    let r = self
                        .quality_retry(
                            job,
                            PresetOutput {
                                plan: &retry_plan,
                                in_size,
                                out_size,
                                duration_sec: attempt.diag.duration_sec,
                            },
                            floor,
                            &mut memo,
                        )
                        .await;
                    self.lock().workers.remove(&worker_id);
                    r
                }
                _ => Retry::Rejected("quality check off".into()),
            };
            match retry {
                Retry::Stopped => {
                    self.log_remove(&tmp);
                    return VideoResult::EndedEarly { memo: Some(memo) };
                }
                Retry::Accepted { boost, vmaf, worst } => {
                    let t = tmp.clone();
                    out_size = self
                        .blocking(move || std::fs::metadata(t).map_or(in_size, |m| m.len() as f64))
                        .await;
                    self.log(format!(
                        "[Worker {worker_id}] Quality retry for {display}: +{boost} CQ, {:.0}% of the original, VMAF {vmaf:.1} (worst 5%: {worst:.1})",
                        out_size / in_size * 100.0
                    ));
                }
                Retry::Rejected(reason) => {
                    self.log_remove(&tmp);
                    self.log(format!(
                        "[Worker {worker_id}] Video was not smaller for {display}; kept the original file ({reason})"
                    ));
                    // A GIF that doesn't make a smaller video stays a GIF, but is still
                    // optimized as an image (e.g. slideshow-like "process" GIFs).
                    if let Some(outcome) = self
                        .gif_fallback(worker_id, &input, &display, &cancel)
                        .await
                    {
                        return VideoResult::HandedToGif(outcome);
                    }
                    return VideoResult::Kept {
                        log: String::new(),
                        suppress_gif_pass: false,
                    };
                }
            }
        }
        // A GIF's video must keep its animation: same frames, same length. Any other video
        // must keep everything else it held (audio tracks, subtitles, attachments, covers,
        // chapters) and its length.
        let lost: Result<Option<String>, super::ffmpeg::Unfinished> = async {
            if args::is_animated_picture(&input) {
                let (anim_timing, video_timing) = (
                    self.video_timing(&input, &cancel).await?,
                    self.video_timing(&tmp, &cancel).await?,
                );
                let label = if args::is_webp(&input) { "WebP" } else { "GIF" };
                return Ok(
                    video_spec::timing_mismatch(label, anim_timing, video_timing)
                        .map(|why| format!("doesn't match the {label} ({why})")),
                );
            }
            let mut before = streams.clone();
            let mut after = self.probe_streams(&tmp, &cancel).await?;
            // Some legacy containers (e.g. Xbox XMV) declare an inaccurate Duration in the
            // header while the actual packets are shorter. When the header check flags a
            // shorter output, verify against the real packet span across video and audio
            // before rejecting the encode.
            if video_spec::length_short(&before, &after) {
                if let (Some((_, orig_sec)), Some((_, new_sec))) = (
                    self.video_timing(&input, &cancel).await?,
                    self.video_timing(&tmp, &cancel).await?,
                ) {
                    if orig_sec > 0.0 && new_sec > 0.0 {
                        before.duration = Some(orig_sec);
                        after.duration = Some(new_sec);
                    }
                }
            }
            let mut why = video_spec::streams_lost(&before, &after);
            // PCM made FLAC must decode to exactly the original samples.
            for (i, codec) in streams.audio_codecs.iter().enumerate() {
                if why.is_none()
                    && video_spec::is_integer_pcm(codec)
                    && !self.same_audio_track(&input, &tmp, i, &cancel).await?
                {
                    why = Some(format!(
                        "audio track {} (its FLAC doesn't decode to the original PCM)",
                        i + 1
                    ));
                }
            }
            Ok(why.map(|why| format!("lost {why}")))
        }
        .await;
        // Stop or Pause cut the checks short: that says nothing about the new version.
        if self.is_job_released(&cancel) {
            self.log_remove(&tmp);
            return VideoResult::EndedEarly { memo: None };
        }
        let Ok(lost) = lost else {
            self.log_remove(&tmp);
            return Self::unchecked_result(worker_id, &display, Some("its new version"));
        };
        if let Some(why) = lost {
            self.log_remove(&tmp);
            return VideoResult::Broken {
                log: format!("[Worker {worker_id}] Failed on {display}: the new version {why}; kept the original (remembered in history)"),
            };
        }
        self.place_new_version(
            job,
            attempt.diag.duration_sec,
            (in_size as u64, out_size as u64),
            source_state,
        )
        .await
    }

    /// The last step of a video job whose new version passed its checks: verifies source
    /// freshness before claiming a target name, delegates same-content resolution, atomic
    /// replacement, and attribute restoration to [`CommitJournal`].
    async fn place_new_version(
        self: &Arc<Self>,
        job: EncodeJob<'_>,
        duration_sec: f64,
        (in_size, out_size): (u64, u64),
        source_state: FileState,
    ) -> VideoResult {
        let EncodeJob {
            worker_id,
            input,
            tmp,
            display,
            cancel,
        } = job;
        let in_ext = args::ext_lower(input);
        let tmp_ext = args::ext_lower(tmp);
        let desired_target = if in_ext == tmp_ext {
            input.to_path_buf()
        } else {
            let stem = input
                .file_stem()
                .map_or_default(|s| s.to_string_lossy().into_owned());
            let ext = tmp
                .extension()
                .map_or_default(|e| format!(".{}", e.to_string_lossy()));
            input.with_file_name(format!("{stem}{ext}"))
        };

        // Check source freshness before claiming a new target name so a modified original
        // cannot orphan a zero-byte claim placeholder.
        let (in_c, st) = (input.to_path_buf(), source_state);
        if self.blocking(move || file_state(&in_c) != st).await {
            self.log_remove(tmp);
            return VideoResult::Skipped {
                log: format!(
                    "[Worker {worker_id}] {display} changed while it was being encoded; left unchanged (it will be processed next time)"
                ),
                gone: false,
            };
        }

        let disposal = self.lock().disposal_for(input);
        let commit_target = |target: PathBuf, claimed: bool| {
            let (engine, in_c, tmp_c, disp) = (
                Arc::clone(self),
                input.to_path_buf(),
                tmp.to_path_buf(),
                disposal.clone(),
            );
            async move {
                let e2 = Arc::clone(&engine);
                engine
                    .blocking(move || {
                        e2.journal.commit_claimed(
                            &super::replace::Commit {
                                original: &in_c,
                                initial_state: source_state,
                                before_size: in_size,
                                disposal: &disp,
                                note: &|p| e2.note_content_now(p, history::Pass::Video).map(|_| ()),
                                warn: &|msg| e2.log(msg),
                            },
                            &target,
                            claimed,
                            Some(super::replace::Candidate::SiblingTemp {
                                path: &tmp_c,
                                size: out_size,
                            }),
                        )
                    })
                    .await
            }
        };

        let (journal, in_c, dt_c) = (
            Arc::clone(&self.journal),
            input.to_path_buf(),
            desired_target.clone(),
        );
        let first_step = self
            .blocking(move || journal.try_claim_first(&in_c, &dt_c))
            .await;
        let outcome = match first_step {
            super::replace::ClaimStep::Ready { target, claimed } => {
                commit_target(target, claimed).await
            }
            super::replace::ClaimStep::Collision(existing) => match self
                .same_video(input, &existing, duration_sec, cancel)
                .await
            {
                Err(Stopped) => {
                    self.log_remove(tmp);
                    return VideoResult::EndedEarly { memo: None };
                }
                Ok(true) => {
                    let (engine, in_c, tmp_c) =
                        (Arc::clone(self), input.to_path_buf(), tmp.to_path_buf());
                    self.blocking(move || {
                        engine.journal.commit_same_content(
                            &super::replace::Commit {
                                original: &in_c,
                                initial_state: source_state,
                                before_size: in_size,
                                disposal: &disposal,
                                note: &|p| {
                                    engine.note_content_now(p, history::Pass::Video).map(|_| ())
                                },
                                warn: &|msg| engine.log(msg),
                            },
                            &existing,
                            Some(super::replace::Candidate::SiblingTemp {
                                path: &tmp_c,
                                size: out_size,
                            }),
                            &|p| engine.lock().queue.is_in_progress(p),
                        )
                    })
                    .await
                }
                Ok(false) => {
                    let (journal, existing_c) = (Arc::clone(&self.journal), existing.clone());
                    if let Some(target) = self
                        .blocking(move || journal.claim_numbered(&existing_c))
                        .await
                    {
                        commit_target(target, true).await
                    } else {
                        self.log_remove(tmp);
                        super::replace::CommitOutcome::NoFreeName
                    }
                }
            },
        };

        match outcome {
            super::replace::CommitOutcome::Replaced { target, renamed, size } => VideoResult::Replaced {
                target,
                renamed,
                saved_bytes: in_size.saturating_sub(size),
                final_size: size,
                pct: (in_size.saturating_sub(size) as f64 / in_size.max(1) as f64 * 100.0).round() as i64,
            },
            super::replace::CommitOutcome::DuplicateReplaced { existing, saved_bytes, final_size } => {
                VideoResult::DuplicateReplaced { existing, saved_bytes, final_size }
            }
            super::replace::CommitOutcome::DuplicateKeptExisting { existing, saved_bytes, final_size } => {
                VideoResult::DuplicateKeptExisting { existing, saved_bytes, final_size }
            }
            super::replace::CommitOutcome::DuplicateKeptBoth { existing, .. } => {
                let name = existing.file_name().unwrap_or_default().to_string_lossy().into_owned();
                VideoResult::Kept {
                    log: format!("[Worker {worker_id}] {display}: {name} is the same video (a hard link, bigger than ours); both kept"),
                    suppress_gif_pass: false,
                }
            }
            super::replace::CommitOutcome::BusyDuplicate(existing) => VideoResult::Skipped {
                log: format!(
                    "[Worker {worker_id}] Skipped {display}: {} has the same content and is being encoded at the same time; compared next time",
                    existing.file_name().unwrap_or_default().to_string_lossy()
                ),
                gone: false,
            },
            super::replace::CommitOutcome::OriginalChanged => VideoResult::Skipped {
                log: format!(
                    "[Worker {worker_id}] {display} changed while it was being encoded; left unchanged (it will be processed next time)"
                ),
                gone: false,
            },
            super::replace::CommitOutcome::NoFreeName => VideoResult::Kept {
                log: format!("[Worker {worker_id}] No free name for the new version of {display}; kept the original"),
                suppress_gif_pass: true,
            },
            super::replace::CommitOutcome::Renamed(_) => unreachable!("videos always provide a candidate"),
            super::replace::CommitOutcome::Failed(err) => VideoResult::Failed {
                log: format!("[Worker {worker_id}] Failed on {display}: {err}"),
            },
        }
    }

    /// Whether `existing` is the same video as `original`: about the same length, the same
    /// tracks, chapters and tags either way (whichever copy stays must not lose anything the
    /// other has), and VMAF at or above the quality floor (worst 5%: floor - 5). `Err` if
    /// Stop was pressed.
    pub(super) async fn same_video(
        &self,
        original: &Path,
        existing: &Path,
        duration_sec: f64,
        cancel: &CancellationToken,
    ) -> Result<bool, Stopped> {
        let theirs = self.probe_streams(existing, cancel).await;
        if self.is_job_released(cancel) {
            return Err(Stopped);
        }
        let Ok(theirs) = theirs else {
            return Ok(false);
        };
        let close = |d: f64| {
            duration_sec > 0.0 && (d - duration_sec).abs() <= (duration_sec * 0.02).max(0.5)
        };
        if !theirs.duration.is_some_and(close) {
            return Ok(false);
        }
        let ours = self.probe_streams(original, cancel).await;
        if self.is_job_released(cancel) {
            return Err(Stopped);
        }
        let Ok(ours) = ours else {
            return Ok(false);
        };
        if video_spec::streams_lost(&ours, &theirs).is_some()
            || video_spec::streams_lost(&theirs, &ours).is_some()
        {
            return Ok(false);
        }
        let floor = self.lock().options.vmaf_floor.unwrap_or(93.0);
        Ok(
            match self
                .measure_vmaf(original, existing, duration_sec, None, cancel)
                .await?
            {
                Ok((vmaf, worst)) => vmaf >= floor && worst >= floor - 5.0,
                Err(_) => false,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::ffmpeg::{self, Attempt, AttemptStatus, BoxFuture, Unfinished, VideoRunner};
    use super::super::{Engine, StateDto, Ui};
    use super::*;
    use crate::args::{Conversions, ImageMode, Options, Originals};
    use crate::video_spec::{EncodePlan, Mode, Streams};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    #[derive(Default)]
    struct LogUi {
        logs: Mutex<Vec<String>>,
    }
    impl Ui for LogUi {
        fn log(&self, message: String) {
            self.logs.lock().unwrap().push(message);
        }
        fn state(&self, _: &StateDto) {}
    }

    type EncodeFn = Box<dyn Fn(&Path, &Path, &EncodePlan) -> Attempt + Send + Sync>;
    type VmafFn = Box<dyn Fn(&Path, &Path) -> Result<(f64, f64), String> + Send + Sync>;
    type TimingFn = Box<dyn Fn(&Path) -> Option<(u64, f64)> + Send + Sync>;

    struct ScriptedRunner {
        streams: Streams,
        after_streams: Option<Streams>,
        timing_fn: Option<TimingFn>,
        calls: Arc<Mutex<Vec<(Mode, u32)>>>,
        encode_fn: EncodeFn,
        vmaf_fn: VmafFn,
    }

    impl VideoRunner for ScriptedRunner {
        fn probe_streams<'a>(
            &'a self,
            _engine: &'a Engine,
            path: &'a Path,
            _cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<Streams, Unfinished>> {
            let is_tmp = path.to_string_lossy().contains(".mediaopti.");
            let s = if is_tmp {
                self.after_streams
                    .clone()
                    .unwrap_or_else(|| self.streams.clone())
            } else {
                self.streams.clone()
            };
            Box::pin(async move { Ok(s) })
        }

        fn video_timing<'a>(
            &'a self,
            _engine: &'a Engine,
            path: &'a Path,
            _cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<Option<(u64, f64)>, Unfinished>> {
            let res = self.timing_fn.as_ref().map_or(Some((30, 1.0)), |f| f(path));
            Box::pin(async move { Ok(res) })
        }

        fn same_audio_track<'a>(
            &'a self,
            _engine: &'a Engine,
            _a: &'a Path,
            _b: &'a Path,
            _index: usize,
            _cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<bool, Unfinished>> {
            Box::pin(async { Ok(true) })
        }

        fn encode<'a>(
            &'a self,
            _engine: &'a Arc<Engine>,
            job: EncodeJob<'a>,
            plan: &'a EncodePlan,
        ) -> BoxFuture<'a, Attempt> {
            self.calls.lock().unwrap().push((plan.mode, plan.cq_boost));
            let res = (self.encode_fn)(job.input, job.tmp, plan);
            Box::pin(async move { res })
        }

        fn measure_vmaf<'a>(
            &'a self,
            _engine: &'a Engine,
            original: &'a Path,
            encoded: &'a Path,
            _duration_sec: f64,
            _threads: Option<usize>,
            _cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, ffmpeg::VmafOutcome> {
            let res = (self.vmaf_fn)(original, encoded);
            Box::pin(async move { Ok(res) })
        }
    }

    fn run_scripted_full(
        name: &str,
        options: Options,
        streams: Streams,
        after_streams: Option<Streams>,
        timing_fn: Option<TimingFn>,
        encode_fn: EncodeFn,
        vmaf_fn: VmafFn,
    ) -> (StateDto, Vec<(Mode, u32)>, Vec<u8>, String) {
        let dir = std::env::temp_dir().join(format!("mo-scripted-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let media = dir.join("media");
        std::fs::create_dir_all(&media).unwrap();
        let clip = media.join("clip.mp4");
        std::fs::write(&clip, vec![b'X'; 1000]).unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let ui = Arc::new(LogUi::default());
        struct Forward(Arc<LogUi>);
        impl Ui for Forward {
            fn log(&self, m: String) {
                self.0.log(m);
            }
            fn state(&self, s: &StateDto) {
                self.0.state(s);
            }
        }
        let calls = Arc::new(Mutex::new(Vec::new()));
        let runner = Arc::new(ScriptedRunner {
            streams,
            after_streams,
            timing_fn,
            calls: Arc::clone(&calls),
            encode_fn,
            vmaf_fn,
        });
        let engine = Engine::new_with_runner(
            Box::new(Forward(Arc::clone(&ui))),
            &dir.join("data"),
            PathBuf::from("ffmpeg.exe"),
            rt.handle().clone(),
            runner,
        );
        rt.block_on(async {
            engine.apply_options(options.clone());
            engine.load_dir(media.clone()).await;
            engine.clone().run_batch(options).await;
        });
        let final_bytes = std::fs::read(&clip)
            .or_else(|_| std::fs::read(media.join("clip.mkv")))
            .unwrap();
        let snap = engine.snapshot();
        let logs = ui.logs.lock().unwrap().join("\n");
        let recorded = calls.lock().unwrap().clone();
        let _ = std::fs::remove_dir_all(&dir);
        (snap, recorded, final_bytes, logs)
    }

    fn run_scripted(
        name: &str,
        options: Options,
        streams: Streams,
        encode_fn: EncodeFn,
        vmaf_fn: VmafFn,
    ) -> (StateDto, Vec<(Mode, u32)>, Vec<u8>, String) {
        run_scripted_full(name, options, streams, None, None, encode_fn, vmaf_fn)
    }

    fn video_opts() -> Options {
        Options {
            originals: Originals::Delete,
            images: ImageMode::Off,
            audio: ImageMode::Off,
            docs: false,
            convert: Conversions::NONE,
            vmaf_floor: Some(93.0),
            concurrency: 1,
            ..Options::default()
        }
    }

    fn diag_10s() -> Diagnostics {
        let mut d = Diagnostics::default();
        d.duration_sec = 10.0;
        d
    }

    /// A video that already has the name the new one wants is "the same" (and one of the two
    /// goes) only at the quality floor, for the mean and for the worst frames.
    #[test]
    fn a_video_below_the_floor_is_not_the_same_video() {
        let dir = std::env::temp_dir().join(format!("mo-same-video-{}", std::process::id()));
        let rt = tokio::runtime::Runtime::new().unwrap();
        for (i, (scores, same)) in [
            (Ok((93.0, 88.0)), true),
            (Ok((92.9, 92.0)), false),
            (Ok((97.0, 87.9)), false),
            (Err("no scores".to_string()), false),
        ]
        .into_iter()
        .enumerate()
        {
            let shown = format!("{scores:?}");
            let engine = Engine::new_with_runner(
                Box::new(LogUi::default()),
                &dir.join(i.to_string()),
                PathBuf::from("ffmpeg.exe"),
                rt.handle().clone(),
                Arc::new(ScriptedRunner {
                    streams: Streams {
                        duration: Some(10.0),
                        ..Streams::default()
                    },
                    after_streams: None,
                    timing_fn: None,
                    calls: Arc::default(),
                    encode_fn: Box::new(|_, _, _| panic!("nothing to encode")),
                    vmaf_fn: Box::new(move |_, _| scores.clone()),
                }),
            );
            engine.apply_options(video_opts());
            let cancel = CancellationToken::new();
            let result = rt.block_on(engine.same_video(
                Path::new("a.mov"),
                Path::new("a.mp4"),
                10.0,
                &cancel,
            ));
            assert!(matches!(result, Ok(r) if r == same), "{shown}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nvenc_unsupported_falls_back_to_cpu_without_gpu() {
        let (snap, calls, bytes, logs) = run_scripted(
            "nvenc-fallback",
            video_opts(),
            Streams {
                duration: Some(10.0),
                ..Streams::default()
            },
            Box::new(|_, tmp, plan| {
                let mut diag = diag_10s();
                if plan.mode == Mode::Primary {
                    diag.nvenc_unsupported = true;
                    Attempt {
                        status: AttemptStatus::Exited(1),
                        diag,
                    }
                } else {
                    std::fs::write(tmp, vec![b'C'; 400]).unwrap();
                    Attempt {
                        status: AttemptStatus::Exited(0),
                        diag,
                    }
                }
            }),
            Box::new(|_, _| Ok((98.0, 96.0))),
        );
        assert_eq!(
            calls,
            vec![(Mode::Primary, 0), (Mode::CpuFallback, 0)],
            "{logs}"
        );
        assert_eq!(
            (snap.compressed_this_run, snap.failed_this_run),
            (1, 0),
            "{logs}"
        );
        assert_eq!(bytes.len(), 400);
    }

    #[test]
    fn muxer_refusal_transcodes_lossy_audio_but_never_lossless_audio() {
        // Lossy audio -> retries with Mode::TranscodeAudio and succeeds.
        let (snap, calls, _, logs) = run_scripted(
            "aac-retry",
            video_opts(),
            Streams {
                audio: 1,
                audio_codecs: vec!["wmav2".into()],
                lossless_audio: false,
                duration: Some(10.0),
                ..Streams::default()
            },
            Box::new(|_, tmp, plan| {
                let diag = diag_10s();
                if plan.mode == Mode::Primary {
                    Attempt {
                        status: AttemptStatus::Exited(1),
                        diag,
                    }
                } else {
                    std::fs::write(tmp, vec![b'A'; 500]).unwrap();
                    Attempt {
                        status: AttemptStatus::Exited(0),
                        diag,
                    }
                }
            }),
            Box::new(|_, _| Ok((98.0, 96.0))),
        );
        assert_eq!(
            calls,
            vec![(Mode::Primary, 0), (Mode::TranscodeAudio, 0)],
            "{logs}"
        );
        assert_eq!(snap.compressed_this_run, 1, "{logs}");

        // Lossless audio -> skips Mode::TranscodeAudio, goes straight to CpuFallback!
        let (snap, calls, _, logs) = run_scripted(
            "lossless-protect",
            video_opts(),
            Streams {
                audio: 1,
                audio_codecs: vec!["flac".into()],
                lossless_audio: true,
                duration: Some(10.0),
                ..Streams::default()
            },
            Box::new(|_, tmp, plan| {
                let diag = diag_10s();
                if plan.mode == Mode::Primary {
                    Attempt {
                        status: AttemptStatus::Exited(1),
                        diag,
                    }
                } else {
                    std::fs::write(tmp, vec![b'L'; 500]).unwrap();
                    Attempt {
                        status: AttemptStatus::Exited(0),
                        diag,
                    }
                }
            }),
            Box::new(|_, _| Ok((98.0, 96.0))),
        );
        assert_eq!(
            calls,
            vec![(Mode::Primary, 0), (Mode::CpuFallback, 0)],
            "{logs}"
        );
        assert!(
            logs.contains("its audio is lossless, so it is not re-encoded to AAC"),
            "{logs}"
        );
        assert_eq!(snap.compressed_this_run, 1, "{logs}");
    }

    #[test]
    fn oom_does_not_fall_back_to_cpu_or_mark_file_permanently_broken() {
        let (snap, calls, bytes, logs) = run_scripted(
            "oom-no-broken",
            video_opts(),
            Streams {
                duration: Some(10.0),
                ..Streams::default()
            },
            Box::new(|_, _, _| {
                let mut diag = diag_10s();
                diag.out_of_memory = true;
                Attempt {
                    status: AttemptStatus::Exited(1),
                    diag,
                }
            }),
            Box::new(|_, _| Ok((98.0, 96.0))),
        );
        assert_eq!(
            calls,
            vec![(Mode::Primary, 0)],
            "OOM must not fall back to AAC/CPU: {logs}"
        );
        assert_eq!(
            (snap.failed_this_run, snap.history_count),
            (1, 0),
            "OOM is never remembered in history: {logs}"
        );
        assert_eq!(bytes.len(), 1000, "original untouched");
    }

    #[test]
    fn vmaf_quality_retry_climbs_and_keeps_strongest_passing_step() {
        let (snap, calls, bytes, logs) = run_scripted(
            "vmaf-climb",
            video_opts(),
            Streams {
                duration: Some(10.0),
                ..Streams::default()
            },
            Box::new(|_, tmp, plan| {
                let diag = diag_10s();
                // Primary (+0) is bigger (1100 B -> ratio 1.1, predicts +4 first).
                // +4 is 700 B (marker b'4'), +8 is 500 B (marker b'8').
                match plan.cq_boost {
                    0 => std::fs::write(tmp, vec![b'0'; 1100]).unwrap(),
                    4 => std::fs::write(tmp, vec![b'4'; 700]).unwrap(),
                    8 => std::fs::write(tmp, vec![b'8'; 500]).unwrap(),
                    _ => std::fs::write(tmp, vec![b'9'; 400]).unwrap(),
                }
                Attempt {
                    status: AttemptStatus::Exited(0),
                    diag,
                }
            }),
            Box::new(|_, encoded| {
                let tag = std::fs::read(encoded).unwrap()[0];
                match tag {
                    b'4' => Ok((96.5, 94.0)), // passes >= 93 + margin 1.0 -> climbs to +8
                    b'8' => Ok((91.0, 88.0)), // fails floor -> keeps +4 winner!
                    _ => Ok((85.0, 80.0)),
                }
            }),
        );
        assert_eq!(
            calls,
            vec![(Mode::Primary, 0), (Mode::Primary, 4), (Mode::Primary, 8)],
            "{logs}"
        );
        assert_eq!(
            (snap.compressed_this_run, snap.failed_this_run),
            (1, 0),
            "{logs}"
        );
        assert_eq!(bytes, vec![b'4'; 700], "must keep the +4 winner, not +8");
        assert!(logs.contains("Quality retry for clip.mp4: +4 CQ"), "{logs}");
    }

    #[test]
    fn inaccurate_header_duration_passes_when_packet_timing_matches() {
        // Legacy XMV headers often report ~2x the real duration; packet timing settles it.
        let (snap, _, bytes, logs) = run_scripted_full(
            "xmv-header-dur",
            video_opts(),
            Streams {
                duration: Some(754.4),
                ..Streams::default()
            },
            Some(Streams {
                duration: Some(377.1),
                ..Streams::default()
            }),
            Some(Box::new(|_| Some((11187, 377.15)))),
            Box::new(|_, tmp, _| {
                std::fs::write(tmp, vec![b'E'; 400]).unwrap();
                Attempt {
                    status: AttemptStatus::Exited(0),
                    diag: diag_10s(),
                }
            }),
            Box::new(|_, _| Ok((98.0, 96.0))),
        );
        assert_eq!(
            (snap.compressed_this_run, snap.failed_this_run),
            (1, 0),
            "{logs}"
        );
        assert_eq!(bytes.len(), 400);
    }

    #[test]
    fn genuinely_truncated_video_is_still_rejected_after_packet_check() {
        let (snap, _, bytes, logs) = run_scripted_full(
            "real-truncation",
            video_opts(),
            Streams {
                duration: Some(600.0),
                ..Streams::default()
            },
            Some(Streams {
                duration: Some(300.0),
                ..Streams::default()
            }),
            Some(Box::new(|p| {
                if p.to_string_lossy().contains(".mediaopti.") {
                    Some((9000, 300.0))
                } else {
                    Some((18000, 600.0))
                }
            })),
            Box::new(|_, tmp, _| {
                std::fs::write(tmp, vec![b'T'; 400]).unwrap();
                Attempt {
                    status: AttemptStatus::Exited(0),
                    diag: diag_10s(),
                }
            }),
            Box::new(|_, _| Ok((98.0, 96.0))),
        );
        assert_eq!(
            (snap.compressed_this_run, snap.failed_this_run),
            (0, 1),
            "{logs}"
        );
        assert!(
            logs.contains("lost its length (600.0 s -> 300.0 s)"),
            "{logs}"
        );
        assert_eq!(bytes.len(), 1000, "original untouched");
    }

    #[test]
    fn unfinished_probes_fail_cleanly_and_remove_temps() {
        struct UnfinishedProbeRunner {
            fail_output: bool,
        }
        impl VideoRunner for UnfinishedProbeRunner {
            fn probe_streams<'a>(
                &'a self,
                _engine: &'a Engine,
                path: &'a Path,
                _cancel: &'a CancellationToken,
            ) -> BoxFuture<'a, Result<Streams, Unfinished>> {
                let is_tmp = path.to_string_lossy().contains(".mediaopti.");
                Box::pin(async move {
                    if !self.fail_output || is_tmp {
                        Err(Unfinished)
                    } else {
                        Ok(Streams {
                            duration: Some(10.0),
                            ..Streams::default()
                        })
                    }
                })
            }
            fn video_timing<'a>(
                &'a self,
                _: &'a Engine,
                _: &'a Path,
                _: &'a CancellationToken,
            ) -> BoxFuture<'a, Result<Option<(u64, f64)>, Unfinished>> {
                Box::pin(async { Ok(Some((30, 10.0))) })
            }
            fn same_audio_track<'a>(
                &'a self,
                _: &'a Engine,
                _: &'a Path,
                _: &'a Path,
                _: usize,
                _: &'a CancellationToken,
            ) -> BoxFuture<'a, Result<bool, Unfinished>> {
                Box::pin(async { Ok(true) })
            }
            fn encode<'a>(
                &'a self,
                _: &'a Arc<Engine>,
                job: EncodeJob<'a>,
                _: &'a EncodePlan,
            ) -> BoxFuture<'a, Attempt> {
                std::fs::write(job.tmp, vec![b'U'; 300]).unwrap();
                Box::pin(async {
                    Attempt {
                        status: AttemptStatus::Exited(0),
                        diag: diag_10s(),
                    }
                })
            }
            fn measure_vmaf<'a>(
                &'a self,
                _: &'a Engine,
                _: &'a Path,
                _: &'a Path,
                _: f64,
                _: Option<usize>,
                _: &'a CancellationToken,
            ) -> BoxFuture<'a, ffmpeg::VmafOutcome> {
                Box::pin(async { Ok(Ok((98.0, 96.0))) })
            }
        }
        for (tag, fail_output) in [("probe-in", false), ("probe-out", true)] {
            let dir =
                std::env::temp_dir().join(format!("mo-scripted-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let media = dir.join("media");
            std::fs::create_dir_all(&media).unwrap();
            let clip = media.join("clip.mp4");
            std::fs::write(&clip, vec![b'X'; 1000]).unwrap();
            let rt = tokio::runtime::Runtime::new().unwrap();
            let ui = Arc::new(LogUi::default());
            struct Fwd(Arc<LogUi>);
            impl Ui for Fwd {
                fn log(&self, m: String) {
                    self.0.log(m);
                }
                fn state(&self, s: &StateDto) {
                    self.0.state(s);
                }
            }
            let engine = Engine::new_with_runner(
                Box::new(Fwd(ui)),
                &dir.join("data"),
                PathBuf::from("ffmpeg.exe"),
                rt.handle().clone(),
                Arc::new(UnfinishedProbeRunner { fail_output }),
            );
            rt.block_on(async {
                engine.apply_options(video_opts());
                engine.load_dir(media.clone()).await;
                engine.clone().run_batch(video_opts()).await;
            });
            let s = engine.snapshot();
            assert_eq!((s.failed_this_run, s.history_count), (1, 0), "{tag}");
            assert_eq!(std::fs::read(&clip).unwrap().len(), 1000);
            let leftovers: Vec<_> = std::fs::read_dir(&media)
                .unwrap()
                .filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().contains(".mediaopti."))
                .collect();
            assert!(
                leftovers.is_empty(),
                "{tag}: temp left behind: {leftovers:?}"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn gpu_decode_reconfigure_and_failure_fall_back_to_cpu_decode() {
        for (name, reconfigured) in [("reconf", true), ("gpu-err", false)] {
            let gpus = Arc::new(Mutex::new(Vec::<Option<(u32, u32)>>::new()));
            let gpus_c = Arc::clone(&gpus);
            let (snap, _, bytes, logs) = run_scripted(
                name,
                Options {
                    gpu_decoding: true,
                    ..video_opts()
                },
                Streams {
                    duration: Some(10.0),
                    gpu_size: Some((1920, 1080)),
                    ..Streams::default()
                },
                Box::new(move |_, tmp, plan| {
                    gpus_c.lock().unwrap().push(plan.gpu_decode);
                    if plan.gpu_decode.is_some() {
                        let mut diag = diag_10s();
                        diag.reconfigured = reconfigured;
                        Attempt {
                            status: AttemptStatus::Exited(if reconfigured { 0 } else { 1 }),
                            diag,
                        }
                    } else {
                        std::fs::write(tmp, vec![b'C'; 400]).unwrap();
                        Attempt {
                            status: AttemptStatus::Exited(0),
                            diag: diag_10s(),
                        }
                    }
                }),
                Box::new(|_, _| Ok((98.0, 96.0))),
            );
            assert_eq!(
                *gpus.lock().unwrap(),
                vec![Some((1920, 1080)), None],
                "{logs}"
            );
            assert_eq!(
                (snap.compressed_this_run, snap.failed_this_run),
                (1, 0),
                "{logs}"
            );
            assert_eq!(bytes, vec![b'C'; 400]);
        }
    }

    #[test]
    fn oom_exiting_zero_is_discarded_and_retried() {
        let count = Arc::new(Mutex::new(0u32));
        let count_c = Arc::clone(&count);
        let (snap, calls, _, logs) = run_scripted(
            "oom-exit0",
            video_opts(),
            Streams {
                duration: Some(10.0),
                ..Streams::default()
            },
            Box::new(move |_, tmp, _| {
                let mut n = count_c.lock().unwrap();
                *n += 1;
                std::fs::write(tmp, vec![b'O'; 400]).unwrap();
                let mut diag = diag_10s();
                diag.out_of_memory = *n == 1;
                Attempt {
                    status: AttemptStatus::Exited(0),
                    diag,
                }
            }),
            Box::new(|_, _| Ok((98.0, 96.0))),
        );
        assert_eq!(
            calls,
            vec![(Mode::Primary, 0)],
            "discarded exit-0 OOM does not fall back to AAC/CPU: {logs}"
        );
        assert_eq!(snap.failed_this_run, 1);
        assert!(
            logs.contains("ran out of memory mid-encode; discarding its output"),
            "{logs}"
        );
    }

    #[test]
    fn vmaf_quality_retry_steps_back_and_handles_libvmaf_alloc_oom() {
        let vmaf_calls = Arc::new(Mutex::new(Vec::<Option<usize>>::new()));
        let vc = Arc::clone(&vmaf_calls);
        let (snap, calls, bytes, logs) = run_scripted_with_vmaf_threads(
            "vmaf-stepback",
            video_opts(),
            Streams {
                duration: Some(10.0),
                ..Streams::default()
            },
            Box::new(|_, tmp, plan| {
                // Primary is 2000 B (ratio 2.0): 2.0 * 0.72^2 = 1.036 > 0.95, so it starts at k=2 (+12).
                // +12 (500 B) hits libvmaf alloc OOM once, retries on 2 threads, fails VMAF -> steps back to +8 (500 B).
                let (byte, sz) = match plan.cq_boost {
                    0 => (b'0', 2000),
                    12 => (b'T', 500),
                    8 => (b'E', 500),
                    _ => (b'X', 500),
                };
                std::fs::write(tmp, vec![byte; sz]).unwrap();
                Attempt {
                    status: AttemptStatus::Exited(0),
                    diag: diag_10s(),
                }
            }),
            Box::new(move |_, encoded, threads| {
                vc.lock().unwrap().push(threads);
                let tag = std::fs::read(encoded).unwrap()[0];
                if tag == b'T' && threads.is_none() {
                    return Err("libvmaf alloc failed".into());
                }
                if tag == b'T' {
                    Ok((88.0, 82.0)) // +12 below 93 floor -> triggers step back to +8
                } else {
                    Ok((95.0, 92.0))
                }
            }),
        );
        assert_eq!(
            calls,
            vec![(Mode::Primary, 0), (Mode::Primary, 12), (Mode::Primary, 8)],
            "{logs}"
        );
        assert_eq!(
            *vmaf_calls.lock().unwrap(),
            vec![None, Some(2), None],
            "{logs}"
        );
        assert_eq!(
            (snap.compressed_this_run, snap.failed_this_run),
            (1, 0),
            "{logs}"
        );
        assert_eq!(bytes, vec![b'E'; 500]);
    }

    #[test]
    fn pause_mid_vmaf_parks_and_resumes_cleanly() {
        struct PauseOnceVmafRunner {
            paused_once: std::sync::atomic::AtomicBool,
            vmaf_attempts: Arc<Mutex<u32>>,
            engine_arc: std::sync::OnceLock<Arc<Engine>>,
        }
        impl VideoRunner for PauseOnceVmafRunner {
            fn probe_streams<'a>(
                &'a self,
                _: &'a Engine,
                _: &'a Path,
                _: &'a CancellationToken,
            ) -> BoxFuture<'a, Result<Streams, Unfinished>> {
                Box::pin(async {
                    Ok(Streams {
                        duration: Some(10.0),
                        ..Streams::default()
                    })
                })
            }
            fn video_timing<'a>(
                &'a self,
                _: &'a Engine,
                _: &'a Path,
                _: &'a CancellationToken,
            ) -> BoxFuture<'a, Result<Option<(u64, f64)>, Unfinished>> {
                Box::pin(async { Ok(Some((30, 10.0))) })
            }
            fn same_audio_track<'a>(
                &'a self,
                _: &'a Engine,
                _: &'a Path,
                _: &'a Path,
                _: usize,
                _: &'a CancellationToken,
            ) -> BoxFuture<'a, Result<bool, Unfinished>> {
                Box::pin(async { Ok(true) })
            }
            fn encode<'a>(
                &'a self,
                engine: &'a Arc<Engine>,
                job: EncodeJob<'a>,
                plan: &'a EncodePlan,
            ) -> BoxFuture<'a, Attempt> {
                let _ = self.engine_arc.set(Arc::clone(engine));
                let sz = if plan.cq_boost == 0 { 1100 } else { 500 };
                std::fs::write(job.tmp, vec![b'P'; sz]).unwrap();
                Box::pin(async {
                    Attempt {
                        status: AttemptStatus::Exited(0),
                        diag: diag_10s(),
                    }
                })
            }
            fn measure_vmaf<'a>(
                &'a self,
                _: &'a Engine,
                _: &'a Path,
                _: &'a Path,
                _: f64,
                _: Option<usize>,
                _: &'a CancellationToken,
            ) -> BoxFuture<'a, ffmpeg::VmafOutcome> {
                let mut n = self.vmaf_attempts.lock().unwrap();
                *n += 1;
                if !self
                    .paused_once
                    .swap(true, std::sync::atomic::Ordering::SeqCst)
                {
                    if let Some(e) = self.engine_arc.get() {
                        e.set_paused(true);
                    }
                    return Box::pin(async { Err(super::vmaf::Stopped) });
                }
                Box::pin(async { Ok(Ok((93.5, 92.0))) })
            }
        }
        let dir = std::env::temp_dir().join(format!("mo-scripted-resume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let media = dir.join("media");
        std::fs::create_dir_all(&media).unwrap();
        let clip = media.join("clip.mp4");
        std::fs::write(&clip, vec![b'X'; 1000]).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ui = Arc::new(LogUi::default());
        struct Fwd(Arc<LogUi>);
        impl Ui for Fwd {
            fn log(&self, m: String) {
                self.0.log(m);
            }
            fn state(&self, s: &StateDto) {
                self.0.state(s);
            }
        }
        let vmaf_attempts = Arc::new(Mutex::new(0));
        let runner = Arc::new(PauseOnceVmafRunner {
            paused_once: std::sync::atomic::AtomicBool::new(false),
            vmaf_attempts: Arc::clone(&vmaf_attempts),
            engine_arc: std::sync::OnceLock::new(),
        });
        let engine = Engine::new_with_runner(
            Box::new(Fwd(ui.clone())),
            &dir.join("data"),
            PathBuf::from("ffmpeg.exe"),
            rt.handle().clone(),
            runner,
        );
        rt.block_on(async {
            engine.apply_options(video_opts());
            engine.load_dir(media.clone()).await;
            let e2 = Arc::clone(&engine);
            let h = tokio::spawn(async move { e2.run_batch(video_opts()).await });
            // Wait until paused_once fires set_paused(true), then Resume.
            for _ in 0..100 {
                if engine.is_paused() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(engine.is_paused());
            engine.set_paused(false);
            h.await.unwrap();
        });
        let logs = ui.logs.lock().unwrap().join("\n");
        let s = engine.snapshot();
        assert_eq!((s.compressed_this_run, s.failed_this_run), (1, 0), "{logs}");
        assert!(
            logs.contains("was done before the pause; measuring it"),
            "{logs}"
        );
        assert_eq!(*vmaf_attempts.lock().unwrap(), 2, "{logs}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    type VmafWithThreadsFn =
        Box<dyn Fn(&Path, &Path, Option<usize>) -> Result<(f64, f64), String> + Send + Sync>;

    fn run_scripted_with_vmaf_threads(
        name: &str,
        options: Options,
        streams: Streams,
        encode_fn: EncodeFn,
        vmaf_fn: VmafWithThreadsFn,
    ) -> (StateDto, Vec<(Mode, u32)>, Vec<u8>, String) {
        struct ThRunner {
            streams: Streams,
            calls: Arc<Mutex<Vec<(Mode, u32)>>>,
            encode_fn: EncodeFn,
            vmaf_fn: VmafWithThreadsFn,
        }
        impl VideoRunner for ThRunner {
            fn probe_streams<'a>(
                &'a self,
                _: &'a Engine,
                _: &'a Path,
                _: &'a CancellationToken,
            ) -> BoxFuture<'a, Result<Streams, Unfinished>> {
                let s = self.streams.clone();
                Box::pin(async move { Ok(s) })
            }
            fn video_timing<'a>(
                &'a self,
                _: &'a Engine,
                _: &'a Path,
                _: &'a CancellationToken,
            ) -> BoxFuture<'a, Result<Option<(u64, f64)>, Unfinished>> {
                Box::pin(async { Ok(Some((30, 1.0))) })
            }
            fn same_audio_track<'a>(
                &'a self,
                _: &'a Engine,
                _: &'a Path,
                _: &'a Path,
                _: usize,
                _: &'a CancellationToken,
            ) -> BoxFuture<'a, Result<bool, Unfinished>> {
                Box::pin(async { Ok(true) })
            }
            fn encode<'a>(
                &'a self,
                _: &'a Arc<Engine>,
                job: EncodeJob<'a>,
                plan: &'a EncodePlan,
            ) -> BoxFuture<'a, Attempt> {
                self.calls.lock().unwrap().push((plan.mode, plan.cq_boost));
                let res = (self.encode_fn)(job.input, job.tmp, plan);
                Box::pin(async move { res })
            }
            fn measure_vmaf<'a>(
                &'a self,
                _: &'a Engine,
                original: &'a Path,
                encoded: &'a Path,
                _: f64,
                threads: Option<usize>,
                _: &'a CancellationToken,
            ) -> BoxFuture<'a, ffmpeg::VmafOutcome> {
                let res = (self.vmaf_fn)(original, encoded, threads);
                Box::pin(async move { Ok(res) })
            }
        }
        let dir = std::env::temp_dir().join(format!("mo-scripted-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let media = dir.join("media");
        std::fs::create_dir_all(&media).unwrap();
        let clip = media.join("clip.mp4");
        std::fs::write(&clip, vec![b'X'; 1000]).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ui = Arc::new(LogUi::default());
        struct L(Arc<LogUi>);
        impl Ui for L {
            fn log(&self, m: String) {
                self.0.log(m);
            }
            fn state(&self, s: &StateDto) {
                self.0.state(s);
            }
        }
        let calls = Arc::new(Mutex::new(Vec::new()));
        let runner = Arc::new(ThRunner {
            streams,
            calls: Arc::clone(&calls),
            encode_fn,
            vmaf_fn,
        });
        let engine = Engine::new_with_runner(
            Box::new(L(Arc::clone(&ui))),
            &dir.join("data"),
            PathBuf::from("ffmpeg.exe"),
            rt.handle().clone(),
            runner,
        );
        rt.block_on(async {
            engine.apply_options(options.clone());
            engine.load_dir(media.clone()).await;
            engine.clone().run_batch(options).await;
        });
        let final_bytes = std::fs::read(&clip).unwrap();
        let snap = engine.snapshot();
        let out_logs = ui.logs.lock().unwrap().join("\n");
        let recorded = calls.lock().unwrap().clone();
        let _ = std::fs::remove_dir_all(&dir);
        (snap, recorded, final_bytes, out_logs)
    }
}
