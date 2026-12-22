//! The VMAF-checked quality retry for videos and the VMAF measurement.

use super::ffmpeg::{AttemptStatus, EncodeJob};
use super::Engine;
use crate::args::{self, Options};
use crate::system;
use crate::video_spec::{self, Mode};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

pub(super) fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Scales a video down to at most 1920x1080 worth of pixels (never up), even dimensions.
pub(super) const VMAF_FIT: &str = "scale=w='trunc(iw*min(1\\,sqrt(2073600/(iw*ih)))/2)*2':h='trunc(ih*min(1\\,sqrt(2073600/(iw*ih)))/2)*2':flags=bicubic";

/// Outcome of the quality-checked retry.
pub(super) enum Retry {
    Accepted { boost: u32, vmaf: f64, worst: f64 },
    Rejected(String),
    Stopped,
}

/// Stop was pressed during a measurement.
pub(crate) struct Stopped;

/// What a video job had finished when Pause ended it (Pause stops every process to free
/// memory). On Resume the job carries on from there, taking the same decisions, so its
/// result is the one an uninterrupted run gives; only the step in progress is redone.
#[derive(Debug, Default)]
pub(super) struct VideoResume {
    /// The settings it was made with (`resume_key`): changed while paused, it is dropped.
    pub(super) settings: String,
    /// The preset encode was done and not smaller: its size, the input's duration, the
    /// mode and GPU decoding it used (the quality retry reuses them).
    pub(super) primary: Option<PrimaryDone>,
    /// Quality-retry steps done, by CQ boost.
    pub(super) steps: std::collections::BTreeMap<u32, Step>,
    /// The best passing step so far: its boost and its output, parked.
    pub(super) keep: Option<(u32, PathBuf)>,
}

/// The preset encode's size, the input's duration, its mode and GPU decoding.
pub(super) type PrimaryDone = (f64, f64, Mode, Option<(u32, u32)>);

#[derive(Debug, Clone)]
pub(super) enum Step {
    Failed,
    /// Encoded, not smaller enough: its size.
    Size(f64),
    /// Encoded (output parked), not measured yet.
    Encoded(f64, PathBuf),
    Measured(f64, Result<(f64, f64), String>),
}

impl VideoResume {
    /// Removes its parked files (dropped, or the batch ended without resuming it).
    pub(super) fn discard(&self) {
        for p in self
            .keep
            .iter()
            .map(|(_, p)| p)
            .chain(self.steps.values().filter_map(|s| match s {
                Step::Encoded(_, p) => Some(p),
                _ => None,
            }))
        {
            let _ = system::remove_file_if_exists(p);
        }
    }
}

/// Two names to park a job's outputs under while paused (`<stem>.mediaopti.w<7000..9999>`):
/// different for every job of this run, since two files of one stem in one folder
/// (`clip.avi`, `clip.mkv`) may be parked at once and one would overwrite the other, and
/// never a file that exists (a leftover of an interrupted run).
pub(super) fn park_names(input: &Path, ext: &str) -> (PathBuf, PathBuf) {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let mut names = (PathBuf::new(), PathBuf::new());
    for _ in 0..1500 {
        let n = 7000 + (NEXT.fetch_add(1, Ordering::Relaxed) % 1500) * 2;
        names = (
            video_spec::temp_name_with(input, n, ext),
            video_spec::temp_name_with(input, n + 1, ext),
        );
        if !names.0.exists() && !names.1.exists() {
            break;
        }
    }
    names
}

/// The settings a video's result depends on.
pub(super) fn resume_key(o: &Options) -> String {
    format!("{}|{}|{}|{:?}", o.encoder, o.crf, o.preset, o.vmaf_floor)
}

/// The original's even-size scaling, as the encode does it.
const EVEN_SIZE: &str = "scale=max(2\\,trunc(iw/2)*2):max(2\\,trunc(ih/2)*2)";

/// The small copy the frame pairing is chosen on (at most 640x360 worth of pixels).
const ALIGN_FIT: &str = "scale=w='trunc(iw*min(1\\,sqrt(230400/(iw*ih)))/2)*2':h='trunc(ih*min(1\\,sqrt(230400/(iw*ih)))/2)*2':flags=bilinear";

/// How far apart (in frames) the two sides of a window may start. Seeking an interlaced
/// MPEG-2 film put the two sides of one window 8 frames apart.
const MAX_SHIFT: i32 = 8;

/// How much better (mean luma PSNR, dB) an index shift must pair than the timestamps to be
/// used. A wrong pairing costs 5-15 dB on anything that moves; a still picture ties. Small:
/// AVI timestamps that are right for most frames but not all (an Archive film: 40.0 dB by
/// timestamp, 40.4 by position) still measured a point low.
const SHIFT_MARGIN_DB: f64 = 0.1;

/// How the frames of a measured window are paired.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Pairing {
    /// By timestamp, each side counted from its first frame (right for MP4/MKV sources).
    Timestamps,
    /// By position: frame `i` of the encode with frame `i + k` of the original (a negative
    /// `k` drops the encode's first frames instead).
    Index(i32),
}

fn pairings() -> impl Iterator<Item = Pairing> {
    std::iter::once(Pairing::Timestamps).chain((-MAX_SHIFT..=MAX_SHIFT).map(Pairing::Index))
}

/// The filters (encode side, original side) that make frames meet as `pairing` says.
pub(super) fn pairing_filters(pairing: Pairing) -> (String, String) {
    match pairing {
        Pairing::Timestamps => ("setpts=PTS-STARTPTS".into(), "setpts=PTS-STARTPTS".into()),
        Pairing::Index(k) => {
            let side = |drop: i32| {
                let trim = if drop > 0 {
                    format!("trim=start_frame={drop},")
                } else {
                    String::new()
                };
                format!("{trim}settb=1/25,setpts=N")
            };
            (side(-k), side(k))
        }
    }
}

/// One pass that compares every candidate pairing on a small copy, each writing its PSNR
/// per frame to its `stats` file (names relative to the working folder: a drive colon
/// would end the option).
pub(super) fn alignment_graph(candidates: &[Pairing], stats: &[String]) -> String {
    let n = candidates.len();
    let outs = |p: &str| (0..n).map(|i| format!("[{p}{i}]")).collect::<String>();
    let mut graph = format!(
        "[0:v:0]setpts=PTS-STARTPTS,{ALIGN_FIT},format=yuv420p,split={n}{};\
         [1:v:0]{EVEN_SIZE},setpts=PTS-STARTPTS,{ALIGN_FIT},format=yuv420p,split={n}{}",
        outs("d"),
        outs("o")
    );
    for (i, (pairing, file)) in candidates.iter().zip(stats).enumerate() {
        let (d, o) = match pairing {
            Pairing::Timestamps => ("null".to_string(), "null".to_string()),
            p => pairing_filters(*p),
        };
        graph.push_str(&format!(
            ";[d{i}]{d}[dd{i}];[o{i}]{o}[oo{i}];[dd{i}][oo{i}]psnr=shortest=1:stats_file={file}"
        ));
    }
    graph
}

/// Mean luma PSNR of a `psnr` stats file; identical frames ("inf") count as 100 dB.
pub(super) fn mean_psnr_y(stats: &str) -> Option<f64> {
    let values: Vec<f64> = stats
        .lines()
        .filter_map(|l| l.split_whitespace().find_map(|w| w.strip_prefix("psnr_y:")))
        .map(|v| v.parse::<f64>().map_or(100.0, |x| x.min(100.0)))
        .collect();
    (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
}

/// The pairing to measure with: the best index shift when it beats the timestamps by
/// `SHIFT_MARGIN_DB`, else the timestamps (also when they could not be compared).
pub(super) fn choose_pairing(measured: &[(Pairing, f64)]) -> Pairing {
    let by_time = measured
        .iter()
        .find(|(p, _)| *p == Pairing::Timestamps)
        .map(|m| m.1);
    let best = measured
        .iter()
        .filter(|(p, _)| *p != Pairing::Timestamps)
        .max_by(|a, b| a.1.total_cmp(&b.1));
    match (by_time, best) {
        (Some(t), Some(&(p, v))) if v > t + SHIFT_MARGIN_DB => p,
        _ => Pairing::Timestamps,
    }
}

/// Per-frame VMAF scores from a libvmaf JSON log.
pub(super) fn vmaf_frame_scores(json: &str) -> Option<Vec<f64>> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    v.get("frames")?
        .as_array()?
        .iter()
        .map(|f| f.get("metrics")?.get("vmaf")?.as_f64())
        .collect()
}

/// Mean and 5th-percentile (worst 5% of frames) VMAF.
pub(super) fn summarize_vmaf(mut scores: Vec<f64>) -> Option<(f64, f64)> {
    if scores.is_empty() {
        return None;
    }
    scores.sort_by(f64::total_cmp);
    let mean = scores.iter().sum::<f64>() / scores.len() as f64;
    let p5 = scores[(scores.len() / 20).saturating_sub(1).min(scores.len() - 1)];
    Some((mean, p5))
}

/// The preset's encode that was not smaller: what the quality retry starts from.
#[derive(Clone, Copy)]
pub(super) struct PresetOutput<'a> {
    pub plan: &'a video_spec::EncodePlan,
    pub in_size: f64,
    pub out_size: f64,
    pub duration_sec: f64,
}

impl Engine {
    /// Re-encodes with stronger settings (higher CQ/CRF) when the preset output was not
    /// smaller. A step is accepted only if its output is smaller and its VMAF against the
    /// original stays at or above `floor` (worst 5% of frames: `floor - 5`). It keeps
    /// climbing while that holds, and the strongest passing step wins.
    ///
    /// On the author's library each +4 CQ made AV1 output about 28% smaller, so the first
    /// step is the one predicted to get under the original size. If its quality fails, one
    /// gentler step is tried once.
    #[expect(
        clippy::disallowed_methods,
        reason = "parks outputs under `park_names`, a pair unique to the job that is never an existing file"
    )]
    pub(super) async fn quality_retry(
        self: &Arc<Self>,
        job: EncodeJob<'_>,
        first: PresetOutput<'_>,
        floor: f64,
        memo: &mut VideoResume,
    ) -> Retry {
        let EncodeJob {
            worker_id,
            input,
            tmp,
            display,
            cancel,
        } = job;
        let PresetOutput {
            plan: base_plan,
            in_size,
            out_size,
            duration_sec,
        } = first;
        const STEPS: [u32; 4] = [4, 8, 12, 16];
        const SHRINK_PER_STEP: f64 = 0.72;
        // Climb further only with some quality to spare: each step costs an encode.
        const CLIMB_MARGIN: f64 = 1.0;
        let ratio = out_size / in_size;
        let mut k = 0;
        while k + 1 < STEPS.len() && ratio * SHRINK_PER_STEP.powi(k as i32 + 1) > 0.95 {
            k += 1;
        }
        self.log(format!(
            "[Worker {worker_id}] {display} was {:.0}% of the original at the preset; retrying stronger settings with a VMAF {floor:.0} check",
            ratio * 100.0
        ));
        // The best passing output is parked under another temp name while stronger steps run.
        let ext = args::ext_lower(tmp);
        let keep = video_spec::temp_name_with(input, worker_id + 1000, &ext);
        // Parked outputs while paused: named after the file, not the worker (another worker
        // may resume it); the paths are kept in `memo`.
        let (park_keep, park_encoded) = park_names(input, &ext);
        let parked_keep = memo.keep.take();
        let mut best: Option<(u32, f64, f64)> = None;
        let mut tried = [false; STEPS.len()];
        let mut stepped_back = false;
        let mut notes: Vec<String> = Vec::new();
        let finish = |engine: &Arc<Self>, best: Option<(u32, f64, f64)>, notes: &[String]| {
            let (engine, keep, tmp, notes) = (
                Arc::clone(engine),
                keep.clone(),
                tmp.to_path_buf(),
                notes.join("; "),
            );
            async move {
                let Some((boost, vmaf, worst)) = best else {
                    return Retry::Rejected(notes);
                };
                let k = keep.clone();
                match engine.blocking(move || std::fs::rename(&k, &tmp)).await {
                    Ok(()) => Retry::Accepted { boost, vmaf, worst },
                    Err(err) => {
                        engine.log_remove(&keep);
                        Retry::Rejected(format!("could not keep the retry output: {err}"))
                    }
                }
            }
        };
        loop {
            let boost = STEPS[k];
            tried[k] = true;
            self.log_remove(tmp);
            let done = memo.steps.get(&boost).cloned();
            let size = match &done {
                Some(Step::Failed) => {
                    notes.push(format!("the +{boost} encode failed"));
                    return finish(self, best, &notes).await;
                }
                Some(Step::Size(s) | Step::Measured(s, _)) => *s,
                Some(Step::Encoded(s, parked)) => {
                    let (from, to) = (parked.clone(), tmp.to_path_buf());
                    if self
                        .blocking(move || std::fs::rename(from, to))
                        .await
                        .is_err()
                    {
                        notes.push(format!("the +{boost} output kept during the pause is gone"));
                        return finish(self, best, &notes).await;
                    }
                    self.log(format!("[Worker {worker_id}] {display}: the +{boost} encode was done before the pause; measuring it"));
                    *s
                }
                None => {
                    self.reset_worker(worker_id, display, &format!("quality retry +{boost}"));
                    let step_plan = video_spec::EncodePlan {
                        cq_boost: boost,
                        ..base_plan.clone()
                    };
                    let attempt = self.encode(job, step_plan).await;
                    match attempt.status {
                        AttemptStatus::Stopped => {
                            self.park(&keep, &park_keep, best.map(|b| b.0), memo).await;
                            return Retry::Stopped;
                        }
                        AttemptStatus::Exited(0) => {}
                        _ => {
                            memo.steps.insert(boost, Step::Failed);
                            notes.push(format!("the +{boost} encode failed"));
                            self.log_remove(tmp);
                            return finish(self, best, &notes).await;
                        }
                    }
                    let t = tmp.to_path_buf();
                    self.blocking(move || std::fs::metadata(t).map_or(f64::MAX, |m| m.len() as f64))
                        .await
                }
            };
            if size >= in_size * 0.99 {
                memo.steps.insert(boost, Step::Size(size));
                notes.push(format!(
                    "+{boost}: still {:.0}% of the original",
                    size / in_size * 100.0
                ));
                self.log_remove(tmp);
                if best.is_none() && !stepped_back && k + 1 < STEPS.len() && !tried[k + 1] {
                    k += 1;
                    continue;
                }
                return finish(self, best, &notes).await;
            }
            let mut measured = if let Some(Step::Measured(_, m)) = &done {
                m.clone()
            } else {
                self.reset_worker(
                    worker_id,
                    display,
                    &format!("measuring quality at +{boost}"),
                );
                self.send_state(false);
                match self
                    .measure_vmaf(input, tmp, duration_sec, None, cancel)
                    .await
                {
                    Err(Stopped) => {
                        self.park_measuring(tmp, &park_encoded, boost, size, memo)
                            .await;
                        self.park(&keep, &park_keep, best.map(|b| b.0), memo).await;
                        return Retry::Stopped;
                    }
                    Ok(m) => m,
                }
            };
            // libvmaf fails to allocate when memory is tight (parallel 4K encodes): wait for
            // free memory and measure once more on fewer threads.
            if measured.as_ref().is_err_and(|e| e.contains("alloc")) {
                self.log(format!("[Worker {worker_id}] {display}: not enough memory to measure quality; waiting to retry"));
                for _ in 0..60 {
                    if self.budget.has_vmaf_retry_memory() {
                        break;
                    }
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                        _ = cancel.cancelled() => {
                            self.park_measuring(tmp, &park_encoded, boost, size, memo).await;
                            self.park(&keep, &park_keep, best.map(|b| b.0), memo).await;
                            return Retry::Stopped;
                        }
                    }
                }
                measured = match self
                    .measure_vmaf(input, tmp, duration_sec, Some(2), cancel)
                    .await
                {
                    Err(Stopped) => {
                        self.park_measuring(tmp, &park_encoded, boost, size, memo)
                            .await;
                        self.park(&keep, &park_keep, best.map(|b| b.0), memo).await;
                        return Retry::Stopped;
                    }
                    Ok(m) => m,
                };
            }
            memo.steps
                .insert(boost, Step::Measured(size, measured.clone()));
            match measured {
                Ok((vmaf, worst)) if vmaf >= floor && worst >= floor - 5.0 => {
                    // Replayed: the output is the parked best (if this step was it) or gone
                    // (a later step beat it before the pause, and will again).
                    let source = match (&done, &parked_keep) {
                        (Some(Step::Measured(..)), Some((b, parked))) if *b == boost => {
                            Some(parked.clone())
                        }
                        (Some(Step::Measured(..)), _) => None,
                        _ => Some(tmp.to_path_buf()),
                    };
                    let kp = keep.clone();
                    let kept = match source {
                        Some(t) => {
                            self.blocking(move || {
                                system::remove_file_if_exists(&kp)
                                    .and_then(|()| std::fs::rename(&t, &kp))
                            })
                            .await
                        }
                        None => Ok(()),
                    };
                    if let Err(err) = kept {
                        notes.push(format!("could not keep the +{boost} output: {err}"));
                        self.log_remove(tmp);
                        return finish(self, best, &notes).await;
                    }
                    best = Some((boost, vmaf, worst));
                    self.log(format!(
                        "[Worker {worker_id}] {display}: +{boost} CQ gives {:.0}% of the original at VMAF {vmaf:.1} (worst 5%: {worst:.1})",
                        size / in_size * 100.0
                    ));
                    if !stepped_back && vmaf >= floor + CLIMB_MARGIN && k + 1 < STEPS.len() {
                        k += 1;
                        continue;
                    }
                    return finish(self, best, &notes).await;
                }
                Ok((vmaf, worst)) => {
                    notes.push(format!(
                        "+{boost}: VMAF {vmaf:.1} (worst 5%: {worst:.1}) is below {floor:.0}"
                    ));
                    self.log_remove(tmp);
                    if best.is_none() && k > 0 && !tried[k - 1] && !stepped_back {
                        stepped_back = true;
                        k -= 1;
                        continue;
                    }
                    return finish(self, best, &notes).await;
                }
                Err(why) => {
                    notes.push(format!("the quality could not be measured: {why}"));
                    self.log_remove(tmp);
                    return finish(self, best, &notes).await;
                }
            }
        }
    }

    /// Pause ended a measurement: the step's output is parked, to be measured on Resume.
    #[expect(
        clippy::disallowed_methods,
        reason = "parks outputs under `park_names`, a pair unique to the job that is never an existing file"
    )]
    async fn park_measuring(
        &self,
        tmp: &Path,
        parked: &Path,
        boost: u32,
        size: f64,
        memo: &mut VideoResume,
    ) {
        let (from, to) = (tmp.to_path_buf(), parked.to_path_buf());
        if self
            .blocking(move || std::fs::rename(from, to))
            .await
            .is_ok()
        {
            memo.steps
                .insert(boost, Step::Encoded(size, parked.to_path_buf()));
        }
    }

    /// Pause ended the retry: the best output so far is parked for Resume.
    #[expect(
        clippy::disallowed_methods,
        reason = "parks outputs under `park_names`, a pair unique to the job that is never an existing file"
    )]
    async fn park(
        &self,
        keep: &Path,
        park_keep: &Path,
        best_boost: Option<u32>,
        memo: &mut VideoResume,
    ) {
        match best_boost {
            Some(b) => {
                let (from, to) = (keep.to_path_buf(), park_keep.to_path_buf());
                if self
                    .blocking(move || std::fs::rename(from, to))
                    .await
                    .is_ok()
                {
                    memo.keep = Some((b, park_keep.to_path_buf()));
                }
            }
            None => self.log_remove(keep),
        }
    }

    /// VMAF of `encoded` against `original`: mean and 5th percentile over the frames of
    /// three 8-second windows (20%, 50%, 80% of the video), or of the whole video when it
    /// is short. The original gets the same even-size scaling the encode used, so frames
    /// line up. Each window first picks how its frames pair (`align_window`): timestamps
    /// alone put AVI, Ogg and MPEG-2 sources one or more frames apart. `Ok(Err(reason))` if
    /// it could not be measured; `Err` if Stop was pressed.
    pub(super) async fn ffmpeg_measure_vmaf(
        &self,
        original: &Path,
        encoded: &Path,
        duration_sec: f64,
        threads: Option<usize>,
        cancel: &CancellationToken,
    ) -> Result<Result<(f64, f64), String>, Stopped> {
        let windows: Vec<(f64, f64)> = if duration_sec > 30.0 {
            [0.2, 0.5, 0.8]
                .iter()
                .map(|f| ((duration_sec * f - 4.0).max(0.0), 8.0))
                .collect()
        } else {
            vec![(0.0, 0.0)] // whole video
        };
        let threads = threads.unwrap_or_else(|| {
            std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).max(1))
        });
        let log_dir = std::env::temp_dir();
        // Unique per measurement; only [A-Za-z0-9-.] so it is safe inside the filter graph.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let base = format!("mediaopti-vmaf-{}-{n}", std::process::id());
        let log_name = format!("{base}.json");
        let mut scores = Vec::new();
        for (start, length) in windows {
            if !self.wait_while_paused(cancel).await {
                return Err(Stopped);
            }
            let inputs = |graph: String| {
                let mut a: Vec<String> = vec!["-hide_banner".into(), "-v".into(), "error".into()];
                for file in [encoded, original] {
                    if length > 0.0 {
                        a.extend([
                            "-ss".into(),
                            format!("{start:.2}"),
                            "-t".into(),
                            format!("{length:.2}"),
                        ]);
                    }
                    a.extend(["-i".into(), file.to_string_lossy().into_owned()]);
                }
                a.extend([
                    "-lavfi".into(),
                    graph,
                    "-f".into(),
                    "null".into(),
                    "-".into(),
                ]);
                a
            };
            let pairing = self.align_window(&inputs, &log_dir, &base, cancel).await?;
            let (enc_side, orig_side) = pairing_filters(pairing);
            // Both sides are brought to at most 1080p (same pixel count, aspect kept): the
            // VMAF model is made for 1080p viewing, and 4K measurements can exhaust memory.
            let graph = format!(
                "[0:v:0]{enc_side},{fit},format=yuv420p10le[d];\
                 [1:v:0]{EVEN_SIZE},{orig_side},{fit},format=yuv420p10le[r];\
                 [d][r]libvmaf=shortest=1:n_subsample=2:n_threads={threads}:log_fmt=json:log_path={log_name}",
                fit = VMAF_FIT
            );
            let log_path = log_dir.join(&log_name);
            let ran = self.run_measurement(&inputs(graph), &log_dir, cancel).await;
            let parsed = std::fs::read_to_string(&log_path)
                .ok()
                .and_then(|t| vmaf_frame_scores(&t));
            let _ = system::remove_file_if_exists(&log_path);
            match (ran?, parsed) {
                (Ok((true, _)), Some(frames)) if !frames.is_empty() => scores.extend(frames),
                (Ok((_, stderr)), _) => {
                    let line = stderr
                        .lines()
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or("no frames scored");
                    return Ok(Err(line.trim().to_string()));
                }
                (Err(err), _) => return Ok(Err(err)),
            }
        }
        Ok(summarize_vmaf(scores).ok_or_else(|| "no frames scored".to_string()))
    }

    /// How one window's frames pair: every candidate of `pairings` is compared on a small
    /// copy (PSNR of the luma, one pass over both inputs), and an index shift is taken only
    /// when it beats the timestamps clearly (`choose_pairing`). If the comparison can't run,
    /// the timestamps are used, as before.
    async fn align_window(
        &self,
        inputs: &(dyn Fn(String) -> Vec<String> + Sync),
        log_dir: &Path,
        base: &str,
        cancel: &CancellationToken,
    ) -> Result<Pairing, Stopped> {
        let candidates: Vec<Pairing> = pairings().collect();
        let stats: Vec<String> = (0..candidates.len())
            .map(|i| format!("{base}-p{i}.log"))
            .collect();
        let ran = self
            .run_measurement(
                &inputs(alignment_graph(&candidates, &stats)),
                log_dir,
                cancel,
            )
            .await;
        let mut measured = Vec::new();
        for (pairing, name) in candidates.iter().zip(&stats) {
            let path = log_dir.join(name);
            if let Some(v) = std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| mean_psnr_y(&t))
            {
                measured.push((*pairing, v));
            }
            let _ = system::remove_file_if_exists(&path);
        }
        Ok(match ran? {
            Ok((true, _)) => choose_pairing(&measured),
            _ => Pairing::Timestamps,
        })
    }

    /// Runs one measuring ffmpeg (`args`, in `dir`) to its end: `Ok(Ok((success, stderr)))`,
    /// `Ok(Err(..))` if it could not start, `Err` on Stop or Pause.
    #[expect(
        clippy::disallowed_methods,
        reason = "the VMAF runner: decode only (no NVENC), killed and waited for on Pause/Stop"
    )]
    async fn run_measurement(
        &self,
        args: &[String],
        dir: &Path,
        cancel: &CancellationToken,
    ) -> Result<Result<(bool, String), String>, Stopped> {
        if !self.wait_for_vmaf_memory(cancel).await {
            return Err(Stopped);
        }
        let mut cmd = tokio::process::Command::new(&self.ffmpeg_path);
        cmd.args(args)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        system::configure_background_command(&mut cmd, true);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => return Ok(Err(format!("could not start ffmpeg: {err}"))),
        };
        system::assign_to_kill_on_exit_job(&child);
        let _running = RunningProcess::new(self);
        let stderr = child.stderr.take();
        let err_task = self.rt.spawn(async move {
            let mut text = Vec::new();
            if let Some(mut e) = stderr {
                let _ = e.read_to_end(&mut text).await;
            }
            text
        });
        // On Stop or Pause it is killed and waited for: a process killed but not yet gone
        // keeps the encode open, and parking or removing it then failed with "os error 32".
        // (Measurements are CPU-only: killing them can't upset the GPU driver.)
        let status = tokio::select! {
            s = child.wait() => s,
            _ = cancel.cancelled() => {
                let _ = child.kill().await;
                return Err(Stopped);
            }
        };
        let stderr = String::from_utf8_lossy(&err_task.await.unwrap_or_default()).into_owned();
        Ok(match status {
            Ok(s) => Ok((s.success(), stderr)),
            Err(err) => Err(err.to_string()),
        })
    }
}

/// Counts a process in `running_processes` while it lives, so encoder admission and the
/// out-of-memory retry see it.
pub(super) struct RunningProcess<'a>(&'a Engine);

impl<'a> RunningProcess<'a> {
    pub(super) fn new(engine: &'a Engine) -> Self {
        engine.lock().running_processes += 1;
        Self(engine)
    }
}

impl Drop for RunningProcess<'_> {
    fn drop(&mut self) {
        let mut inner = self.0.lock();
        inner.running_processes = inner.running_processes.saturating_sub(1);
    }
}

impl Engine {
    /// Waits for `VMAF_MIN_FREE_COMMIT` before a measurement while other work runs (alone,
    /// it always starts). False on Stop.
    async fn wait_for_vmaf_memory(&self, cancel: &CancellationToken) -> bool {
        loop {
            let busy = {
                let inner = self.lock();
                inner.running_processes + inner.queue.active_cpu_total()
            };
            if self.budget.may_start_vmaf(busy) {
                return true;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                _ = cancel.cancelled() => return false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// clip.avi and clip.mkv paused in one folder were both parked as clip.mediaopti.w7000.mp4:
    /// the second rename overwrote the first, and Resume put one video in the other's place.
    #[test]
    fn parked_names_never_collide() {
        let dir = std::env::temp_dir().join(format!("mo-park-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (
            park_names(&dir.join("clip.avi"), "mp4"),
            park_names(&dir.join("clip.mkv"), "mp4"),
        );
        let all = [&a.0, &a.1, &b.0, &b.1];
        for (i, x) in all.iter().enumerate() {
            assert!(crate::engine::replace::is_orphan_temp(x), "{}", x.display());
            assert!(all[i + 1..].iter().all(|y| y != x), "{all:?}");
        }
        // An existing name (a leftover) is never taken.
        std::fs::write(&a.0, b"leftover").unwrap();
        let c = park_names(&dir.join("clip.avi"), "mp4");
        assert!(c.0 != a.0 && c.1 != a.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn frame_pairing_is_chosen_by_psnr() {
        use Pairing::{Index, Timestamps};
        // A shift is used only when it pairs clearly better than the timestamps.
        assert_eq!(
            choose_pairing(&[
                (Timestamps, 33.1),
                (Index(0), 33.1),
                (Index(1), 39.1),
                (Index(-1), 30.9)
            ]),
            Index(1)
        );
        assert_eq!(
            choose_pairing(&[(Timestamps, 40.0), (Index(-1), 40.4)]),
            Index(-1)
        );
        assert_eq!(
            choose_pairing(&[(Timestamps, 40.0), (Index(0), 40.05)]),
            Timestamps
        );
        assert_eq!(
            choose_pairing(&[(Timestamps, 100.0), (Index(0), 100.0), (Index(3), 100.0)]),
            Timestamps,
            "a still picture ties"
        );
        assert_eq!(
            choose_pairing(&[(Index(2), 45.0)]),
            Timestamps,
            "timestamps not compared: as before"
        );
        assert_eq!(choose_pairing(&[]), Timestamps);
        assert_eq!(
            pairing_filters(Timestamps),
            (
                "setpts=PTS-STARTPTS".to_string(),
                "setpts=PTS-STARTPTS".to_string()
            )
        );
        assert_eq!(
            pairing_filters(Index(2)),
            (
                "settb=1/25,setpts=N".to_string(),
                "trim=start_frame=2,settb=1/25,setpts=N".to_string()
            )
        );
        assert_eq!(
            pairing_filters(Index(-3)).0,
            "trim=start_frame=3,settb=1/25,setpts=N"
        );
        assert_eq!(
            pairings().count(),
            2 + 2 * MAX_SHIFT as usize,
            "timestamps and -8..=8"
        );
        let graph = alignment_graph(&[Timestamps, Index(1)], &["a.log".into(), "b.log".into()]);
        assert!(
            graph.contains("split=2[d0][d1]")
                && graph.contains("[dd1][oo1]psnr=shortest=1:stats_file=b.log"),
            "{graph}"
        );
    }

    #[test]
    fn psnr_stats_are_read() {
        let stats = "n:1 mse_avg:1.00 mse_y:1.00 mse_u:0.5 mse_v:0.5 psnr_avg:48.13 psnr_y:40.00 psnr_u:51.1 psnr_v:51.1 \n\
                     n:2 mse_avg:0.00 mse_y:0.00 mse_u:0.00 mse_v:0.00 psnr_avg:inf psnr_y:inf psnr_u:inf psnr_v:inf \n";
        assert_eq!(mean_psnr_y(stats), Some(70.0), "inf counts as 100");
        assert_eq!(mean_psnr_y(""), None);
    }

    #[test]
    fn vmaf_log_parsing_and_summary() {
        let json = r#"{"frames":[{"frameNum":0,"metrics":{"vmaf":90.0}},{"frameNum":1,"metrics":{"vmaf":100.0}}],"pooled_metrics":{}}"#;
        assert_eq!(vmaf_frame_scores(json), Some(vec![90.0, 100.0]));
        assert_eq!(vmaf_frame_scores("not json"), None);
        assert_eq!(vmaf_frame_scores(r#"{"frames":[{"metrics":{}}]}"#), None);
        let (mean, worst) = summarize_vmaf((1..=100).map(f64::from).collect()).unwrap();
        assert!((mean - 50.5).abs() < 1e-9);
        assert!(
            (worst - 5.0).abs() < 1e-9,
            "5th percentile of 1..=100 is 5, got {worst}"
        );
        assert_eq!(summarize_vmaf(vec![]), None);
    }

    /// ffmpeg's PSNR stats and libvmaf's JSON log: no panic; scores summarize in order.
    #[test]
    fn fuzz_vmaf_outputs() {
        let stats = "n:1 mse_avg:1.00 mse_y:1.00 mse_u:0.5 mse_v:0.5 psnr_avg:48.13 psnr_y:40.00 psnr_u:51.1 psnr_v:51.1 \nn:2 mse_avg:0.00 mse_y:0.00 mse_u:0.00 mse_v:0.00 psnr_avg:inf psnr_y:inf psnr_u:inf psnr_v:inf \n";
        let json = r#"{"frames":[{"frameNum":0,"metrics":{"vmaf":90.0}},{"frameNum":1,"metrics":{"vmaf":100.0}}],"pooled_metrics":{}}"#;
        crate::fuzz::run_text("vmaf_outputs", &[stats, json], 4096, |t| {
            let _ = mean_psnr_y(t);
            if let Some(scores) = vmaf_frame_scores(t) {
                if let Some((mean, p5)) = summarize_vmaf(scores) {
                    assert!(
                        p5 <= mean + mean.abs() * 1e-9 || mean.is_nan() || p5.is_nan(),
                        "{p5} > {mean}"
                    );
                }
            }
        });
    }
}
