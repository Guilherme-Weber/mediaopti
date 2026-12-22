//! The engine's side of the history: recording processed files, recognising known content, saving.

use super::replace::is_generated_name;
use super::scan::{ScanPhase, ScanProgress};
use super::{Engine, Status, HISTORY_SAVE_DELAY};
use crate::args;
use crate::hash_cache::HashCache;
use crate::history::{self, ContentHash};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Content-hashes files on a few threads (disk-bound; more threads would only seek more),
/// counting them in `scan`; one read by an earlier scan and unchanged since comes from `cache`.
/// After `cancel` the files left come back without a hash (one entry
/// per file, in order, either way).
pub(super) fn hash_files_parallel(
    files: &[PathBuf],
    cache: &HashCache,
    cancel: &AtomicBool,
    scan: &ScanProgress,
) -> Vec<(PathBuf, Option<ContentHash>)> {
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().min(4));
    let chunk = files.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let handles: Vec<_> = files
            .chunks(chunk)
            .map(|part| {
                let hashing = scope.spawn(move || {
                    part.iter()
                        .map(|f| {
                            let hash = (!cancel.load(Ordering::Relaxed))
                                .then(|| cache.hash_file(f).ok())
                                .flatten();
                            scan.step();
                            (f.clone(), hash)
                        })
                        .collect::<Vec<_>>()
                });
                (part, hashing)
            })
            .collect();
        // One entry per file whatever happens: the caller pairs them with what each file wants.
        handles
            .into_iter()
            .flat_map(|(part, hashing)| {
                hashing
                    .join()
                    .unwrap_or_else(|_| part.iter().map(|f| (f.clone(), None)).collect())
            })
            .collect()
    })
}

impl Engine {
    /// Saves history after a short delay so bursts of completions cause one write.
    pub(super) fn schedule_history_save(self: &Arc<Self>) {
        {
            let mut inner = self.lock();
            if inner.history_save_pending {
                return;
            }
            inner.history_save_pending = true;
        }
        let engine = Arc::clone(self);
        self.rt.spawn(async move {
            tokio::time::sleep(HISTORY_SAVE_DELAY).await;
            engine.flush_history();
        });
    }

    /// Writes what the history gained since the last save. The engine's lock is held only to
    /// take it; the disk writes happen outside (after a clear, a library's whole history is
    /// rewritten). `SAVING` keeps saves in the order they were taken.
    pub fn flush_history(&self) {
        let _in_order = self
            .history_save_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let job = {
            let mut inner = self.lock();
            inner.history_save_pending = false;
            inner.history.take_save()
        };
        if let Some(job) = job {
            if let Err(err) = job.write() {
                self.log(format!(
                    "Could not save the processed history (tried again at the next save): {err}"
                ));
                self.lock().history.give_back(job);
            }
        }
    }

    pub(super) fn add_processed(self: &Arc<Self>, file: &Path) {
        let added = {
            let mut inner = self.lock();
            let added = inner.history.add(file);
            if added {
                inner.queue.note_skipped_known();
            }
            added
        };
        if added {
            self.schedule_history_save();
        }
    }

    /// Remembers a finished file: `file` by location, `content_of` (the file now on disk)
    /// by content hash, so it is still recognised after being moved or renamed.
    /// Records `file`'s content in the history on the disk now (before it replaces an
    /// original: see `replace_original`). Returns `(hash, size)` so callers don't hash the
    /// same file a second time after replacing.
    pub(super) fn note_content_now(
        &self,
        file: &Path,
        done: history::Pass,
    ) -> std::io::Result<(ContentHash, u64)> {
        let size = std::fs::metadata(file)?.len();
        let hash = history::hash_file(file)?;
        let line = self.lock().history.add_content_now(hash, size, done);
        if let Some((path, line)) = line {
            history::append_lines(&path, &line, true)?;
        }
        Ok((hash, size))
    }

    pub(super) async fn remember(self: &Arc<Self>, file: &Path, content_of: &Path) {
        self.add_processed(file);
        let path = content_of.to_path_buf();
        let hashed = self
            .blocking(move || -> std::io::Result<(ContentHash, u64)> {
                let size = std::fs::metadata(&path)?.len();
                Ok((history::hash_file(&path)?, size))
            })
            .await;
        if let Ok((hash, size)) = hashed {
            self.lock()
                .history
                .add_content(hash, size, history::Pass::Video);
            self.schedule_history_save();
        }
    }

    /// Finds files that are new to the location history but whose content was processed
    /// before (moved, renamed or copied), and adds them to the location history.
    /// Only files whose size matches a remembered size are hashed.
    pub(super) async fn recognise_by_content(
        self: &Arc<Self>,
        files: &[PathBuf],
        sizes: &[u64],
    ) -> usize {
        let (candidates, wants): (Vec<PathBuf>, Vec<history::Pass>) = {
            let inner = self.lock();
            files
                .iter()
                .zip(sizes)
                .filter(|(f, _)| !is_generated_name(f))
                .map(|(f, s)| {
                    let want = match inner.want(f, *s) {
                        // A big GIF known here as a video lacks only its GIF pass (`place` sends
                        // it to the optimizer): that is what its content may already have.
                        history::Pass::Video if args::is_gif(f) && inner.history.contains(f) => {
                            inner.image_pass_for(f)
                        }
                        w => w,
                    };
                    (f, *s, want)
                })
                // Only a size that had the wanted pass can match. Types switched off are
                // checked too: switched on before Start, their moved files are known.
                .filter(|(_, s, want)| inner.history.has_size(*s, *want))
                .map(|(f, _, want)| (f, want))
                .filter(|(f, want)| !inner.history.contains_pass(f, *want))
                .map(|(f, want)| (f.clone(), want))
                .unzip()
        };
        if candidates.is_empty() {
            return 0;
        }
        self.log(format!(
            "Checking {} files by content (same size as a processed one)",
            candidates.len()
        ));
        self.scan.begin(ScanPhase::Contents, candidates.len());
        self.send_state(true);
        let (cancel, scan) = (Arc::clone(&self.scan_cancel), Arc::clone(&self.scan));
        let data_dir = self.data_dir.clone();
        let (hashed, saved) = self
            .blocking(move || {
                let cache = HashCache::load(&data_dir);
                let hashed = hash_files_parallel(&candidates, &cache, &cancel, &scan);
                (hashed, cache.save())
            })
            .await;
        if let Err(err) = saved {
            self.log(format!(
                "Could not save the content check: the next scan does it again ({err})"
            ));
        }
        self.scan.begin(ScanPhase::History, 0);
        let hits = {
            let mut inner = self.lock();
            let mut hits = 0;
            for ((file, hash), want) in hashed.into_iter().zip(wants) {
                let Some(h) = hash else { continue };
                let gif_image = (want == history::Pass::Video && args::is_gif(&file))
                    .then(|| inner.image_pass_for(&file));
                if inner.history.recognise_content(&file, &h, want, gif_image) {
                    hits += 1;
                }
            }
            hits
        };
        if hits > 0 {
            self.schedule_history_save();
        }
        hits
    }

    pub fn clear_history(self: &Arc<Self>) {
        {
            let mut inner = self.lock();
            if inner.working {
                drop(inner);
                self.log("Stop processing before clearing processed history");
                return;
            }
            inner.history.clear();
            inner.rebuild_queue();
            inner.status = if inner.queue.has_dir() {
                Status::Ready
            } else {
                Status::Idle
            };
        }
        self.flush_history();
        self.log("Processed history cleared");
        self.send_state(true);
        self.recheck_gifs_in_background();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hashes are matched with their files by position: a cancelled check must still
    /// return one entry per file.
    #[test]
    fn a_cancelled_content_check_keeps_one_entry_per_file() {
        let dir = std::env::temp_dir().join(format!("mo-hash-cancel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files: Vec<PathBuf> = (0..9).map(|i| dir.join(format!("{i}.png"))).collect();
        for f in &files {
            std::fs::write(f, f.to_string_lossy().as_bytes()).unwrap();
        }
        let scan = ScanProgress::default();
        let cache = HashCache::load(&dir);
        for cancelled in [false, true] {
            scan.begin(ScanPhase::Contents, files.len());
            let r = hash_files_parallel(&files, &cache, &AtomicBool::new(cancelled), &scan);
            assert!(r.iter().map(|(f, _)| f).eq(&files));
            assert!(r.iter().all(|(_, h)| h.is_none() == cancelled));
            assert_eq!(scan.snapshot().done, files.len());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
