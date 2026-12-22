//! Loading folders and dropped files into the queue: scanning, readability checks, file state.

use super::queue::Scanned;
use super::replace::{self, is_orphan_temp, Settled};
use super::{Engine, Inner, RunStats, Status};
use crate::{args, system};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// The deepest folder holding all `paths` (a file counts as its folder). Paths on different
/// drives have none: the first one's folder is used.
pub(super) fn common_root(paths: &[PathBuf]) -> PathBuf {
    let folder = |p: &PathBuf| {
        if p.is_dir() {
            p.clone()
        } else {
            p.parent().map_or_else(|| p.clone(), Path::to_path_buf)
        }
    };
    let mut iter = paths.iter().map(folder);
    let Some(mut root) = iter.next() else {
        return PathBuf::new();
    };
    for p in iter {
        while !p.starts_with(&root) {
            match root.parent() {
                Some(up) => root = up.to_path_buf(),
                None => return paths.first().map_or_default(folder),
            }
        }
    }
    root
}

/// Default backup folder: next to the scanned folder, named `<folder> (originals)`.
/// For a drive root (no parent), a `mediaopti originals` folder inside it.
pub(super) fn default_backup_root(scanned: &Path) -> PathBuf {
    match (scanned.parent(), scanned.file_name()) {
        (Some(parent), Some(name)) => {
            parent.join(format!("{} (originals)", name.to_string_lossy()))
        }
        _ => scanned.join("mediaopti originals"),
    }
}

/// Size and modification time, to detect a file that changed during processing.
pub(super) type FileState = Option<(u64, Option<std::time::SystemTime>)>;

pub(super) fn file_state(path: &Path) -> FileState {
    std::fs::metadata(path)
        .ok()
        .map(|m| (m.len(), m.modified().ok()))
}

/// What a scan is doing. After the folders are listed, a big library still needs minutes of
/// disk reading: the window says which and how much is left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScanPhase {
    /// Walking the folders.
    #[default]
    Listing,
    /// Opening each GIF and WebP to tell the animated ones.
    Animations,
    /// Comparing the files with the processed history (in memory).
    History,
    /// Reading files of the same size as a processed one, to recognise moved copies.
    Contents,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanDto {
    pub phase: ScanPhase,
    /// Media files found so far.
    pub found: usize,
    /// Files this phase has gone through, of `total` (0: not counted).
    pub done: usize,
    pub total: usize,
}

/// The running scan's [`ScanDto`], updated by its threads.
#[derive(Default)]
pub(super) struct ScanProgress {
    phase: std::sync::Mutex<ScanPhase>,
    found: AtomicUsize,
    done: AtomicUsize,
    total: AtomicUsize,
}

impl ScanProgress {
    fn phase(&self) -> std::sync::MutexGuard<'_, ScanPhase> {
        self.phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A new scan: nothing found yet.
    fn restart(&self) {
        self.found.store(0, Ordering::Relaxed);
        self.begin(ScanPhase::Listing, 0);
    }

    pub(super) fn begin(&self, phase: ScanPhase, total: usize) {
        let mut now = self.phase();
        *now = phase;
        self.done.store(0, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
    }

    pub(super) fn step(&self) {
        self.done.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn snapshot(&self) -> ScanDto {
        let phase = self.phase();
        let total = self.total.load(Ordering::Relaxed);
        ScanDto {
            phase: *phase,
            found: self.found.load(Ordering::Relaxed),
            done: self.done.load(Ordering::Relaxed).min(total),
            total,
        }
    }
}

/// Ends a background task when dropped, whichever way the function using it returns.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) struct ScanResult {
    pub(super) files: Vec<PathBuf>,
    /// Single-frame GIFs (handled as images).
    pub(super) static_gifs: HashSet<PathBuf>,
    /// Size of each entry of `files`, same order.
    pub(super) sizes: Vec<u64>,
    pub(super) cleaned_orphans: usize,
    pub(super) unreadable: usize,
    /// Empty (0-byte) media files: nothing to optimize, left out of the queue.
    pub(super) empty: usize,
    pub(super) messages: Vec<String>,
    /// True if cancelled by the user while walking or checking GIFs.
    pub(super) cancelled: bool,
}

/// Recursively finds videos (skipping hidden folders like the old glob did), deletes leftover
/// temp files and sorts the queue by size, largest first. File sizes come from the directory
/// listing itself (on Windows `DirEntry::metadata` needs no extra system call).
/// Whether ffmpeg can read `path` as media (a half-written encode, e.g. an MP4 without its
/// index, can't). `None` when ffmpeg couldn't tell: it didn't start (missing, out of memory)
/// or ran out of time.
/// Runs through `tools::run` with a time limit: a file that makes ffmpeg hang can't hold up
/// the scan.
pub(super) fn media_readable(ffmpeg: &Path, path: &Path) -> Option<bool> {
    let args = crate::os_args![
        "-hide_banner",
        "-v",
        "error",
        "-i",
        path,
        "-map",
        "0",
        "-c",
        "copy",
        "-f",
        "null",
        "-"
    ];
    let gate = crate::tools::Gate::new(CancellationToken::new(), None);
    match crate::tools::run(
        ffmpeg,
        args,
        None,
        crate::tools::Capture::None,
        Duration::from_secs(600),
        &gate,
    ) {
        Ok(r) => Some(r.success && r.stderr.is_empty()),
        Err(_) => None,
    }
}

/// Backup folders used so far, one per line in `<data dir>/backup-folders.txt`: never
/// scanned, even after the option is switched back to the Recycle Bin.
pub(super) const BACKUP_FOLDERS: &str = "backup-folders.txt";

pub(super) fn known_backup_folders(data_dir: &Path) -> Vec<PathBuf> {
    std::fs::read_to_string(data_dir.join(BACKUP_FOLDERS)).map_or_default(|t| {
        t.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(PathBuf::from)
            .collect()
    })
}

/// Adds `folder` to the backup folders used so far (once).
pub(super) fn note_backup_folder(data_dir: &Path, folder: &Path) -> std::io::Result<()> {
    if known_backup_folders(data_dir)
        .iter()
        .any(|k| same_path(k, folder))
    {
        return Ok(());
    }
    crate::history::append_lines(
        &data_dir.join(BACKUP_FOLDERS),
        &format!("{}\n", folder.display()),
        false,
    )
}

/// A path as Windows compares it: case-insensitive, either slash, no trailing one.
fn path_key(p: &Path) -> String {
    p.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// The same path as Windows sees it.
pub(super) fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

/// Whether `path` is the root of a drive or share (`C:\`, `\`, `\\server\share`). A whole
/// drive holds program and game files that rely on their exact names (a `.bik` or `.webm`
/// made into `.mp4` breaks them), so a run on one is never started without asking. An empty
/// path (no common folder) counts as one.
pub fn is_drive_root(path: &Path) -> bool {
    std::path::absolute(path).map_or(true, |abs| abs.parent().is_none())
}

/// A folder Windows keeps for itself (hidden and system: `$RECYCLE.BIN`, `System Volume
/// Information`): what is inside belongs to the system, not to the library.
fn is_system_folder(e: &walkdir::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN_AND_SYSTEM: u32 = 0x2 | 0x4;
    // walkdir 3's own metadata has no attributes: the folder's, without following a link.
    e.file_type().is_dir()
        && std::fs::symlink_metadata(e.path())
            .is_ok_and(|m| m.file_attributes() & HIDDEN_AND_SYSTEM == HIDDEN_AND_SYSTEM)
}

/// Checks which GIFs and WebPs in `files` are static/non-animated (in parallel across up to 8
/// threads), counting them in `scan`.
pub(super) fn find_static_gifs(
    files: &[PathBuf],
    cancel: Option<&AtomicBool>,
    scan: Option<&ScanProgress>,
) -> HashSet<PathBuf> {
    let pics: Vec<&PathBuf> = files
        .iter()
        .filter(|p| args::is_animated_picture(p))
        .collect();
    if pics.is_empty() {
        return HashSet::new();
    }
    let mut static_gifs = HashSet::new();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    std::thread::scope(|scope| {
        let handles: Vec<_> = pics
            .chunks(pics.len().div_ceil(threads).max(1))
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .take_while(|_| cancel.is_none_or(|c| !c.load(Ordering::Relaxed)))
                        .filter(|p| {
                            let still = !crate::format::is_valid_animated_picture(p);
                            if let Some(s) = scan {
                                s.step();
                            }
                            still
                        })
                        .map(|p| (*p).clone())
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for h in handles {
            static_gifs.extend(h.join().unwrap_or_default());
        }
    });
    static_gifs
}

/// Inputs for one folder scan (`settle_temps` is false while a batch runs so active worker
/// temps are never treated as orphans; `check_gifs` skips GIF/WebP header I/O when Videos is off).
pub(super) struct ScanConfig<'a> {
    pub(super) roots: &'a [PathBuf],
    pub(super) exclude: &'a [PathBuf],
    pub(super) temp: Option<&'a Path>,
    pub(super) progress: &'a ScanProgress,
    pub(super) cancel: &'a AtomicBool,
    pub(super) ffmpeg: &'a Path,
    pub(super) journal: &'a replace::CommitJournal,
    pub(super) settle_temps: bool,
    pub(super) check_gifs: bool,
}

pub(super) fn scan_folder(cfg: &ScanConfig<'_>) -> ScanResult {
    let ScanConfig {
        roots,
        exclude,
        temp,
        progress,
        cancel,
        ffmpeg,
        journal,
        settle_temps,
        check_gifs,
    } = *cfg;
    let mut messages = Vec::new();
    let mut cleaned_orphans = 0;
    // Work folders of runs that were killed or crashed.
    let mut stale = vec![std::env::temp_dir()];
    stale.extend(temp.map(Path::to_path_buf));
    for root in roots {
        stale.extend(
            crate::budget::volume_root(root).map(|r| r.join(crate::budget::DRIVE_WORK_DIR)),
        );
    }
    stale.sort();
    stale.dedup();
    let cleaned_work: usize = stale.iter().map(|d| system::clean_stale_work(d)).sum();
    if cleaned_work > 0 {
        messages.push(format!("Removed {cleaned_work} leftover work folder(s) from an earlier run that did not finish"));
    }
    let mut unreadable = 0;
    let mut empty = 0;
    let mut with_sizes = Vec::new();
    let mut static_gifs = HashSet::new();

    // Compared once per folder (not per file), against keys made once.
    let excluded: HashSet<String> = exclude.iter().map(|p| path_key(p)).collect();
    // Folders are walked; a file given directly is its own one-entry walk.
    let walker = roots.iter().flat_map(|root| {
        walkdir::WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                e.depth() == 0
                    || (!e.file_name().to_string_lossy().starts_with('.')
                        && !(e.file_type().is_dir()
                            && (excluded.contains(&path_key(e.path())) || is_system_folder(e))))
            })
    });
    let mut seen = HashSet::new();

    for entry in walker {
        if cancel.load(Ordering::Relaxed) {
            return ScanResult {
                files: Vec::new(),
                static_gifs: HashSet::new(),
                sizes: Vec::new(),
                cleaned_orphans,
                unreadable,
                empty,
                messages,
                cancelled: true,
            };
        }
        let Ok(entry) = entry else {
            unreadable += 1;
            continue;
        };
        if !entry.file_type().is_file() || !crate::format::is_scanned_media(entry.path()) {
            continue;
        }
        if !seen.insert(entry.path().to_path_buf()) {
            continue; // dropped twice (a folder and a file inside it)
        }
        if is_orphan_temp(entry.path()) {
            if !settle_temps {
                continue;
            }
            // A leftover with its original still there is a half-made version: removed. If
            // the original is gone, the app was stopped after setting it aside but before the
            // new version got its name: the leftover IS the file now, so it gets the name.
            match journal.settle_orphan_temp(entry.path(), &|p| media_readable(ffmpeg, p)) {
                Ok(Settled::Removed) => cleaned_orphans += 1,
                Ok(Settled::Recovered(named)) => messages.push(format!(
                    "Recovered {} (the app had stopped while replacing it; its original is in the Recycle Bin or backup folder)",
                    named.display()
                )),
                Ok(Settled::LeftAlone) => messages.push(format!(
                    "Left {} as it is: a temporary file from an interrupted run whose original could not be found (check it, then rename or delete it)",
                    entry.path().display()
                )),
                Err(err) => messages.push(format!("Could not tidy up temporary file {}: {err}", entry.path().display())),
            }
            continue;
        }
        match entry.metadata() {
            Ok(meta) if meta.len() > 0 => {
                progress.found.fetch_add(1, Ordering::Relaxed);
                with_sizes.push((entry.into_path(), meta.len()));
            }
            Ok(_) => empty += 1,
            Err(err) => messages.push(format!("Could not read {}: {err}", entry.path().display())),
        }
    }

    // Still or animated: read GIF/WebP headers only when Videos is enabled (when Videos is off,
    // GIFs go to images and WebPs are skipped — avoiding opening 65k+ files on an HDD).
    if check_gifs {
        let anim_paths: Vec<PathBuf> = with_sizes
            .iter()
            .map(|(p, _)| p)
            .filter(|p| args::is_animated_picture(p))
            .cloned()
            .collect();
        progress.begin(ScanPhase::Animations, anim_paths.len());
        let started = std::time::Instant::now();
        static_gifs = find_static_gifs(&anim_paths, Some(cancel), Some(progress));
        // Minutes on a hard disk with many GIFs: the log says where the scan's time went.
        let secs = started.elapsed().as_secs();
        if secs > 0 {
            messages.push(format!(
                "Checked {} GIFs and WebPs for animation in {secs} s",
                anim_paths.len()
            ));
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return ScanResult {
            files: Vec::new(),
            static_gifs: HashSet::new(),
            sizes: Vec::new(),
            cleaned_orphans,
            unreadable,
            empty,
            messages,
            cancelled: true,
        };
    }

    with_sizes.sort_by_key(|&(_, size)| std::cmp::Reverse(size));
    let (files, sizes) = with_sizes.into_iter().unzip();
    ScanResult {
        files,
        static_gifs,
        sizes,
        cleaned_orphans,
        unreadable,
        empty,
        messages,
        cancelled: false,
    }
}

impl Engine {
    /// The loaded folder, when an actual scanned input is the root of a drive ([`is_drive_root`]).
    pub fn loaded_drive_root(&self) -> Option<PathBuf> {
        self.lock().queue.drive_root().map(Path::to_path_buf)
    }

    /// Selects a folder and scans it (replacing what was loaded).
    pub async fn load_dir(self: &Arc<Self>, dir: PathBuf) {
        if !dir.is_dir() {
            self.log(format!("Folder not found: {}", dir.display()));
            return;
        }
        self.load_items(vec![dir], false).await;
    }

    /// Several folders chosen at once: they replace what was loaded, like one folder (the start
    /// folder becomes their common folder).
    pub fn spawn_load_items(self: &Arc<Self>, items: Vec<PathBuf>) {
        let engine = Arc::clone(self);
        self.rt
            .spawn(async move { engine.load_items(items, false).await });
    }

    /// Files and folders dropped on the window: added to the running batch's queues, or to
    /// what is loaded (the start folder becomes their common folder).
    pub fn spawn_add_items(self: &Arc<Self>, items: Vec<PathBuf>) {
        let engine = Arc::clone(self);
        self.rt
            .spawn(async move { engine.load_items(items, true).await });
    }

    /// Scans `items` (folders and files). `add`: keep what is loaded (or queued, during a
    /// run) and add to it; otherwise they replace it.
    pub async fn load_items(self: &Arc<Self>, items: Vec<PathBuf>, add: bool) {
        let items: Vec<PathBuf> = items.into_iter().filter(|p| p.exists()).collect();
        if items.is_empty() {
            self.log("Nothing to add (the dropped items no longer exist)");
            return;
        }
        let (working, old_dir, old_drive_root) = {
            let inner = self.lock();
            (
                inner.working,
                inner.queue.dir().map(Path::to_path_buf),
                inner.queue.drive_root().map(Path::to_path_buf),
            )
        };
        if working && !add {
            self.log("Stop processing before choosing another folder");
            return;
        }
        if !working && self.lock().status == Status::Scanning {
            self.log("A scan is running; add the files again when it has finished");
            return;
        }
        // The common folder of everything loaded: names in the window and the backup folder's
        // layout are relative to it. During a run it stays as it was.
        let mut all = items.clone();
        if add {
            all.extend(old_dir.clone());
        }
        let root = if working {
            old_dir.clone().unwrap_or_else(|| common_root(&items))
        } else {
            common_root(&all)
        };
        let drive_root = items
            .iter()
            .find(|p| p.is_dir() && is_drive_root(p))
            .cloned();
        if !working {
            let mut inner = self.lock();
            inner.queue.begin_scan(root.clone(), drive_root, add);
            inner.reset_run_tracking();
            inner.run = RunStats::default();
            inner.status = Status::Scanning;
        }
        let what = match items.as_slice() {
            [one] => one.display().to_string(),
            many => format!("{} dropped items", many.len()),
        };
        self.log(format!("Scanning {what}"));
        self.send_state(true);

        // A backup folder inside the scanned folder must not be scanned (or optimized again):
        // the current one and every one used before.
        let (exclude, temp, check_gifs) = {
            let inner = self.lock();
            let mut exclude = known_backup_folders(&self.data_dir);
            exclude.extend(inner.backup_root());
            (
                exclude,
                inner.options.temp_dir.clone(),
                inner.options.videos,
            )
        };
        let progress = Arc::clone(&self.scan);
        progress.restart();
        let scan_cancel = Arc::clone(&self.scan_cancel);
        scan_cancel.store(false, Ordering::SeqCst);
        // Runs until the queue is built: the steps after the listing are shown too.
        let ticker = AbortOnDrop({
            let engine = Arc::clone(self);
            self.rt.spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    engine.send_state(false);
                }
            })
        });
        let (ffmpeg, journal) = (self.ffmpeg_path.clone(), Arc::clone(&self.journal));
        let scan = self
            .rt
            .spawn_blocking(move || {
                scan_folder(&ScanConfig {
                    roots: &items,
                    exclude: &exclude,
                    temp: temp.as_deref(),
                    progress: &progress,
                    cancel: &scan_cancel,
                    ffmpeg: &ffmpeg,
                    journal: &journal,
                    settle_temps: !working,
                    check_gifs,
                })
            })
            .await;
        let result = match scan {
            Ok(r) => r,
            Err(err) => {
                if !working {
                    self.lock().status = Status::Error;
                }
                self.log(format!("Could not scan: {err}"));
                self.send_state(true);
                return;
            }
        };
        if result.cancelled {
            self.end_cancelled_scan(working, old_dir, old_drive_root, add);
            return;
        }
        self.report_scan_notes(&result);
        self.scan.begin(ScanPhase::History, 0);
        self.send_state(true);
        let recognised = self
            .recognise_by_content(&result.files, &result.sizes)
            .await;
        if self.scan_cancel.load(Ordering::SeqCst) {
            self.end_cancelled_scan(working, old_dir, old_drive_root, add);
            return;
        }
        if recognised > 0 {
            self.log(format!(
                "{recognised} moved, renamed or copied files recognised as already processed"
            ));
        }

        self.send_state(true);
        drop(ticker);
        if working {
            self.finish_scan_during_run(result);
        } else {
            self.finish_scan_idle(result, check_gifs, add, &root);
        }
    }

    /// Cancelled while listing or while checking files: what was loaded before is back.
    fn end_cancelled_scan(
        self: &Arc<Self>,
        working: bool,
        old_dir: Option<PathBuf>,
        old_drive_root: Option<PathBuf>,
        add: bool,
    ) {
        if !working {
            let mut inner = self.lock();
            let Inner {
                queue,
                options,
                history,
                ..
            } = &mut *inner;
            inner.status = if queue.cancel_scan(old_dir, old_drive_root, add, options, history) {
                Status::Ready
            } else {
                Status::Idle
            };
        }
        self.log("Scan cancelled");
        self.send_state(true);
    }

    fn report_scan_notes(&self, result: &ScanResult) {
        for msg in &result.messages {
            self.log(msg.clone());
        }
        if result.empty > 0 {
            self.log(format!(
                "{} empty (0-byte) file(s) left out: nothing to optimize",
                result.empty
            ));
        }
        if result.unreadable > 0 {
            self.log(format!(
                "{} files or folders could not be read (permissions or broken links) and were skipped",
                result.unreadable
            ));
        }
        if result.cleaned_orphans > 0 {
            self.log(format!(
                "Removed {} leftover temporary (.mediaopti) file(s)",
                result.cleaned_orphans
            ));
        }
    }

    fn finish_scan_during_run(self: &Arc<Self>, result: ScanResult) {
        let (videos, cpu) = {
            let mut inner = self.lock();
            let (videos, stages) = {
                let Inner {
                    queue,
                    options,
                    history,
                    ..
                } = &mut *inner;
                queue.append_during_run(
                    result.files,
                    result.sizes,
                    &result.static_gifs,
                    options,
                    history,
                )
            };
            let cpu: usize = stages.iter().sum();
            for (s, n) in stages.into_iter().enumerate() {
                inner.run.stage_total[s] += n;
            }
            inner.run.total += videos + cpu;
            inner.run.images_total += cpu;
            if inner.working {
                self.spawn_workers(&mut inner);
            }
            (videos, cpu)
        };
        self.log(if videos + cpu == 0 {
            "Nothing new to add to the queue (already processed, or switched off)".to_string()
        } else {
            format!("Added to the queue: {videos} videos and {cpu} images, audio or documents")
        });
        self.send_state(true);
    }

    fn finish_scan_idle(
        self: &Arc<Self>,
        result: ScanResult,
        check_gifs: bool,
        add: bool,
        root: &Path,
    ) {
        let (known, generated, small_gifs, videos, cpu, total) = {
            let mut inner = self.lock();
            inner.reset_run_tracking();
            {
                let Inner {
                    queue,
                    options,
                    history,
                    ..
                } = &mut *inner;
                queue.apply_scan(
                    Scanned {
                        files: result.files,
                        sizes: result.sizes,
                        static_gifs: result.static_gifs,
                        gifs_checked: check_gifs,
                    },
                    add,
                    options,
                    history,
                );
            }
            inner.run = RunStats::default();
            inner.status = Status::Ready;
            (
                inner.queue.skipped_known(),
                inner.queue.skipped_generated(),
                inner.queue.skipped_small_gifs(),
                inner.queue.videos_waiting(),
                inner.queue.cpu_waiting(),
                inner.queue.total_files(),
            )
        };
        self.log(format!(
            "{} {total} files in {} ({videos} videos and {cpu} images, audio or documents to process)",
            if add { "Now" } else { "Found" },
            root.display()
        ));
        if known > 0 {
            self.log(format!(
                "{known} files are already in the processed history"
            ));
        }
        if small_gifs > 0 {
            self.log(format!(
                "{small_gifs} GIF(s) kept as GIF (still, or under the size limit)"
            ));
        }
        if generated > 0 {
            self.log(format!(
                "{generated} generated or temporary files will be ignored"
            ));
        }
        self.send_state(true);
    }

    /// Scans a folder in the background.
    pub fn spawn_load_dir(self: &Arc<Self>, dir: PathBuf) {
        let engine = Arc::clone(self);
        self.rt.spawn(async move { engine.load_dir(dir).await });
    }
}

#[cfg(test)]
mod tests {
    use super::super::queue::WorkQueue;
    use super::*;

    #[test]
    fn drive_roots_are_recognised() {
        // `\` alone is the root of the current drive: the folder a mangled command line gave.
        for root in [r"C:\", r"\", "D:/", r"\\server\share\"] {
            assert!(is_drive_root(Path::new(root)), "{root}");
        }
        assert!(is_drive_root(Path::new("")), "no common folder");
        for folder in [
            r"C:\Users",
            r"D:\mediaopti-bench\corpus",
            r"\\server\share\photos",
        ] {
            assert!(!is_drive_root(Path::new(folder)), "{folder}");
        }
        assert!(!is_drive_root(&std::env::temp_dir()));
    }

    #[test]
    fn sibling_folders_sharing_drive_root_do_not_flag_whole_drive() {
        let mut q = WorkQueue::new();
        // Two sibling folders under a drive share `C:\` as `common_root`, without scanning `C:\`.
        q.begin_scan(PathBuf::from(r"C:\"), None, false);
        assert!(q.drive_root().is_none());
        // Adding a real drive root sets the guard; replacing with a subfolder clears it.
        q.begin_scan(PathBuf::from(r"C:\"), Some(PathBuf::from(r"C:\")), true);
        assert_eq!(q.drive_root(), Some(Path::new(r"C:\")));
        q.begin_scan(PathBuf::from(r"C:\Photos"), None, false);
        assert!(q.drive_root().is_none());
    }
}
