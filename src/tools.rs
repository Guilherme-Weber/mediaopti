//! Finding the external optimizers and running them (low priority, killed on Stop or
//! timeout, tied to the app's kill-on-exit job).

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// Image optimizers used when present. ffmpeg (bundled) is always used for verification.
pub const NAMES: &[&str] = &[
    "beeim",
    "pingo",
    "oxipng",
    "ect",
    "jpegtran",
    "djpeg",
    "cjpeg",
    "cjpegli",
    "gifsicle",
    "ssimulacra2",
    "flac",
    "optivorbis",
    "7z",
    "qpdf",
    "mutool",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolSource {
    Included,
    Downloaded,
    System,
}

impl ToolSource {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Included => "included",
            Self::Downloaded => "downloaded",
            Self::System => "on this PC",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Tools {
    paths: HashMap<&'static str, PathBuf>,
    sources: HashMap<&'static str, ToolSource>,
    pub ffmpeg: PathBuf,
    ffmpeg_source: Option<ToolSource>,
    /// Tools run through a Scoop shim kept for its arguments: Stop and Pause reach the shim,
    /// not the tool it starts.
    behind_shims: Vec<&'static str>,
}

/// The program a Scoop shim starts (`x.exe` next to `x.shim` holding `path = "..."`). Run
/// directly, Stop and Pause end the tool itself (not just the shim) and its reads can be counted.
fn shim_target(exe: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(exe.with_extension("shim")).ok()?;
    // A shim that adds arguments is kept: running the target alone would drop them.
    if text.lines().any(|l| l.trim_start().starts_with("args")) {
        return None;
    }
    let line = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("path").map(str::trim))?;
    let target = PathBuf::from(line.strip_prefix('=')?.trim().trim_matches('"'));
    target.is_file().then_some(target)
}

impl Tools {
    /// Looks each tool up in: `<data_dir>\tools.json` (`{"pingo": "C:\\...\\pingo.exe"}`),
    /// a `tools` folder next to the executable, `<data_dir>\tools` (pingo and beeim, which
    /// the app downloads), the project's `bin` folder (tests and debug builds only), then PATH.
    pub fn discover(ffmpeg: PathBuf, data_dir: &Path) -> Self {
        let overrides: HashMap<String, PathBuf> =
            std::fs::read_to_string(data_dir.join("tools.json"))
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let included_dir = exe_dir.as_ref().map(|d| d.join("tools"));
        let downloaded_dir = data_dir.join("tools");
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(tools) = &included_dir {
            // The release zip keeps each tool in its own folder (with its DLLs and licence).
            let mut sub: Vec<PathBuf> = std::fs::read_dir(tools).map_or_default(|r| {
                r.filter_map(Result::ok)
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect()
            });
            sub.sort();
            dirs.push(tools.clone());
            dirs.extend(sub);
        }
        // Tools downloaded by the app itself (pingo, beeim: see `download_missing`).
        dirs.push(downloaded_dir.clone());
        // The checkout's bin folder, for tests and debug builds only: a release must find its
        // tools the way users' installs do.
        #[cfg(any(test, debug_assertions))]
        dirs.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("bin"));
        if let Some(path) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&path));
        }
        let mut paths = HashMap::new();
        let mut sources = HashMap::new();
        let mut behind_shims = Vec::new();
        for name in NAMES {
            let file = if cfg!(windows) {
                format!("{name}.exe")
            } else {
                (*name).to_string()
            };
            let found = overrides
                .get(*name)
                .filter(|p| p.is_file())
                .cloned()
                .or_else(|| dirs.iter().map(|d| d.join(&file)).find(|p| p.is_file()));
            if let Some(p) = found {
                let target = shim_target(&p);
                if target.is_none() && p.with_extension("shim").is_file() {
                    behind_shims.push(*name);
                }
                let resolved = target.unwrap_or(p);
                let src = if included_dir
                    .as_ref()
                    .is_some_and(|d| resolved.starts_with(d))
                {
                    ToolSource::Included
                } else if resolved.starts_with(&downloaded_dir) {
                    ToolSource::Downloaded
                } else {
                    ToolSource::System
                };
                sources.insert(*name, src);
                paths.insert(*name, resolved);
            }
        }
        let ffmpeg_included = included_dir.as_ref().is_some_and(|d| ffmpeg.starts_with(d))
            || exe_dir
                .as_ref()
                .is_some_and(|d| ffmpeg.parent() == Some(d.as_path()));
        let ffmpeg_source = Some(if ffmpeg_included {
            ToolSource::Included
        } else if ffmpeg.starts_with(&downloaded_dir) {
            ToolSource::Downloaded
        } else {
            ToolSource::System
        });
        Self {
            paths,
            sources,
            ffmpeg,
            ffmpeg_source,
            behind_shims,
        }
    }

    pub fn get(&self, name: &str) -> Option<&Path> {
        self.paths.get(name).map(PathBuf::as_path)
    }

    pub fn has(&self, name: &str) -> bool {
        self.paths.contains_key(name)
    }

    pub fn source_of(&self, name: &str) -> ToolSource {
        if name == "ffmpeg" {
            self.ffmpeg_source.unwrap_or(ToolSource::System)
        } else {
            self.sources
                .get(name)
                .copied()
                .unwrap_or(ToolSource::System)
        }
    }

    /// The required tool `kind` cannot do without if missing; skipping silently would record the
    /// file as processed instead of flagging a tool problem.
    pub fn missing_for(&self, kind: crate::format::Kind) -> Option<&'static str> {
        kind.spec()
            .required_tools
            .iter()
            .copied()
            .find(|t| !self.has(t))
    }

    /// The same tools without `names` (tests: a machine missing them).
    #[cfg(test)]
    pub fn without(mut self, names: &[&str]) -> Self {
        self.paths.retain(|k, _| !names.contains(k));
        self.sources.retain(|k, _| !names.contains(k));
        self
    }

    /// Whether the visually-lossless tools required by `kind` are installed.
    pub fn supports_lossy(&self, kind: crate::format::Kind) -> bool {
        use crate::format::LossyTools;
        let jpeg_encoder = self.has("djpeg") && (self.has("cjpegli") || self.has("cjpeg"));
        let (png, jpg) = (
            self.has("beeim") || self.has("pingo"),
            jpeg_encoder || self.has("pingo"),
        );
        self.has("ssimulacra2")
            && match kind.spec().lossy_tools {
                LossyTools::Png => png,
                LossyTools::Jpg => jpg,
                LossyTools::BothPictures => png && jpg,
                LossyTools::Pdf => self.has("mutool") && jpeg_encoder,
                LossyTools::None => true,
            }
    }

    /// e.g. "found: beeim, oxipng, ... | missing: pingo, ect"
    pub fn summary(&self) -> String {
        let (found, missing): (Vec<&str>, Vec<&str>) = NAMES.iter().partition(|n| self.has(n));
        let mut s = format!(
            "Image tools found: {}",
            if found.is_empty() {
                "none".into()
            } else {
                found.join(", ")
            }
        );
        if !missing.is_empty() {
            s.push_str(&format!(" | missing: {}", missing.join(", ")));
        }
        if !self.behind_shims.is_empty() {
            s.push_str(&format!(
                " | run through a Scoop shim with arguments (Stop and Pause reach only the shim): {}",
                self.behind_shims.join(", ")
            ));
        }
        let no_png = !self.supports_lossy(crate::format::Kind::Png);
        let no_jpg = !self.supports_lossy(crate::format::Kind::Jpg);
        let what = match (self.has("ssimulacra2"), no_png, no_jpg) {
            (false, ..) | (true, true, true) => Some("pictures (needs ssimulacra2, and pingo or beeim for PNG, cjpegli or cjpeg for JPEG)"),
            (true, true, false) => Some("PNG, comics and cover art (needs pingo or beeim)"),
            (true, false, true) => Some("JPEG, comics and cover art (needs djpeg with cjpegli or cjpeg, or pingo)"),
            (true, false, false) => None,
        };
        if let Some(what) = what {
            s.push_str(&format!(" | visually lossless search unavailable for {what}: they get the lossless pass, noted as lossless"));
        }
        s
    }
}

/// Tools that may not be redistributed (free for private use, by Cedric Louvrier): never
/// bundled, downloaded from the author's site by the app when missing.
pub const DOWNLOADED: &[(&str, &str)] = &[
    ("pingo", "https://css-ig.net/bin/pingo.zip"),
    ("beeim", "https://css-ig.net/bin/beeim.zip"),
];

/// Downloads the `DOWNLOADED` tools that `found` lacks into `<data_dir>\tools`, with Windows'
/// own downloader (no extra program) and the zip reader the app already has. Returns one
/// log line per tool. Blocking.
pub fn download_missing(found: &Tools, data_dir: &Path) -> Vec<String> {
    let dir = data_dir.join("tools");
    let mut lines = Vec::new();
    for (name, url) in DOWNLOADED.iter().filter(|(n, _)| !found.has(n)) {
        lines.push(match download_tool(name, url, &dir) {
            Ok(path) => format!("Downloaded {name} from css-ig.net to {}", path.display()),
            Err(why) => format!(
                "Could not download {name} ({why}); its steps are skipped (other tools are used)"
            ),
        });
    }
    lines
}

#[expect(
    clippy::disallowed_methods,
    reason = "downloads into the app's tools folder and swaps its own files"
)]
pub(crate) fn download_tool(name: &str, url: &str, dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let zip_path = dir.join(format!("{name}.download.zip"));
    let exe_tmp = dir.join(format!("{name}.download.exe"));
    let result = (|| {
        url_download(url, &zip_path)?;
        let file = std::fs::File::open(&zip_path).map_err(|e| e.to_string())?;
        let mut archive =
            zip::ZipArchive::new(file).map_err(|_| "the download is not a zip file".to_string())?;
        let wanted = format!("{name}.exe");
        let index = (0..archive.len())
            .find(|&i| {
                archive.name_for_index(i).is_some_and(|n| {
                    n.as_ref().is_ok_and(|n| {
                        Path::new(n.as_ref())
                            .file_name()
                            .is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case(&wanted))
                    })
                })
            })
            .ok_or_else(|| format!("{wanted} is not in the download"))?;
        let mut entry = archive.by_index(index).map_err(|e| e.to_string())?;
        let mut data = Vec::new();
        entry.read_to_end(&mut data).map_err(|e| e.to_string())?;
        // A Windows program starts with "MZ".
        if !data.starts_with(b"MZ") || data.len() < 64 * 1024 {
            return Err(format!("{wanted} in the download is not a Windows program"));
        }
        std::fs::write(&exe_tmp, &data).map_err(|e| e.to_string())?;
        let target = dir.join(&wanted);
        std::fs::rename(&exe_tmp, &target).map_err(|e| e.to_string())?;
        Ok(target)
    })();
    let _ = std::fs::remove_file(&zip_path);
    let _ = std::fs::remove_file(&exe_tmp);
    result
}

/// Downloads `url` to `to` with what Windows itself has: curl.exe (in System32 since
/// Windows 10 1803), or else the URL moniker (urlmon). Both use the system's certificates.
pub(crate) fn url_download(url: &str, to: &Path) -> Result<(), String> {
    url_download_within(url, to, 300)
}

/// [`url_download`] with a time limit in seconds (curl only).
#[expect(
    clippy::disallowed_methods,
    reason = "curl with its own time limit, outside any job"
)]
pub(crate) fn url_download_within(url: &str, to: &Path, max_secs: u32) -> Result<(), String> {
    let curl = std::env::var_os("SystemRoot")
        .map(|r| Path::new(&r).join("System32").join("curl.exe"))
        .filter(|p| p.is_file());
    if let Some(curl) = curl {
        let mut cmd = Command::new(curl);
        cmd.args([
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--proto",
            "=https",
            "--max-time",
        ])
        .arg(max_secs.to_string())
        .arg("--output")
        .arg(to)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // no console window
        }
        let out = cmd.output().map_err(|e| e.to_string())?;
        if out.status.success() {
            return Ok(());
        }
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "the download failed".into()
        } else {
            err
        });
    }
    url_moniker_download(url, to)
}

#[expect(unsafe_code, reason = "COM set-up and URLDownloadToFileW")]
fn url_moniker_download(url: &str, to: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide = |s: &std::ffi::OsStr| {
            s.encode_wide()
                .chain(std::iter::once(0))
                .collect::<Vec<u16>>()
        };
        let (u, t) = (wide(std::ffi::OsStr::new(url)), wide(to.as_os_str()));
        // urlmon needs COM on the calling thread (a background thread here).
        // SAFETY: plain COM set-up for this thread; undone below when it succeeded.
        let com = unsafe {
            windows_sys::Win32::System::Com::CoInitializeEx(
                std::ptr::null(),
                windows_sys::Win32::System::Com::COINIT_APARTMENTTHREADED as u32,
            )
        };
        // SAFETY: both strings are NUL-terminated and live through the call; no callback.
        let hr = unsafe {
            windows_sys::Win32::System::Com::Urlmon::URLDownloadToFileW(
                std::ptr::null_mut(),
                u.as_ptr(),
                t.as_ptr(),
                0,
                std::ptr::null_mut(),
            )
        };
        if com >= 0 {
            // SAFETY: balances the successful CoInitializeEx above.
            unsafe { windows_sys::Win32::System::Com::CoUninitialize() };
        }
        if hr == 0 {
            Ok(())
        } else {
            Err(format!(
                "no connection or the site refused it, code {hr:#010x}"
            ))
        }
    }
}

pub enum Capture {
    /// Discard stdout.
    None,
    /// Keep stdout (small outputs).
    Bytes,
    /// Keep stdout up to this many bytes; a tool writing more is stopped and fails (big
    /// decodes must never be held in memory whole: running out of commit aborts the app).
    BytesUpTo(usize),
    /// SHA-256 of stdout, streamed (large decoder outputs).
    Hash,
}

#[derive(Debug)]
pub struct Ran {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub hash: Option<[u8; 32]>,
    /// Bytes written to stdout (whatever the capture).
    pub stdout_len: u64,
    /// The exit code (qpdf: 0 = fine, 3 = warnings, 2 = errors).
    pub code: Option<i32>,
    /// The first 64 KiB of what the tool wrote to stderr (ffmpeg's stream description).
    pub stderr: Vec<u8>,
}

/// Stop and Pause for external tools: Stop and Pause both cancel running tools via `cancel`
/// (ADR 0003), while `paused` parks worker loops and `BigLossyGate` between files.
#[derive(Clone, Debug, Default)]
pub struct Gate {
    pub cancel: CancellationToken,
    pub paused: Option<tokio::sync::watch::Receiver<bool>>,
    /// The job's progress: the bytes each tool reads are added to it.
    pub progress: Option<std::sync::Arc<Progress>>,
    /// Set when a tool of this job failed for lack of memory (or ffmpeg dropped frames for
    /// it): the job's result is then not the one a normal run gives, so it is thrown away.
    pub short_of_memory: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Gate {
    pub fn new(
        cancel: CancellationToken,
        paused: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Self {
        Self {
            cancel,
            paused,
            progress: None,
            short_of_memory: std::sync::Arc::default(),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    pub fn is_paused(&self) -> bool {
        self.paused.as_ref().is_some_and(|r| *r.borrow())
    }

    /// Blocks while paused; false if Stop was pressed meanwhile.
    pub fn wait_while_paused(&self) -> bool {
        while self.is_paused() {
            if self.is_cancelled() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        !self.is_cancelled()
    }
}

/// Progress inside one job, shown next to its name: parts done (a comic's pages, a PDF's
/// images), and what it is doing now (`phase`) with the share of its input read so far.
#[derive(Debug, Default)]
pub struct Progress {
    pub done: std::sync::atomic::AtomicUsize,
    pub total: std::sync::atomic::AtomicUsize,
    phase: std::sync::Mutex<&'static str>,
    read: std::sync::atomic::AtomicU64,
    expect: std::sync::atomic::AtomicU64,
}

impl Progress {
    /// A new step: `expect` is how many bytes its tools will read (0: unknown). Its parts
    /// start again from none.
    pub fn begin(&self, phase: &'static str, expect: u64) {
        *self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = phase;
        self.read.store(0, std::sync::atomic::Ordering::Relaxed);
        self.expect
            .store(expect, std::sync::atomic::Ordering::Relaxed);
        self.done.store(0, std::sync::atomic::Ordering::Relaxed);
        self.total.store(0, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn add_read(&self, bytes: u64) {
        self.read
            .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
    }

    /// The step running now, and its share done (at most 99%) when its size is known.
    pub fn phase(&self) -> Option<(&'static str, Option<f32>)> {
        let phase = *self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let expect = self.expect.load(std::sync::atomic::Ordering::Relaxed);
        let read = self.read.load(std::sync::atomic::Ordering::Relaxed);
        (!phase.is_empty()).then(|| {
            (
                phase,
                (expect > 0).then(|| (read as f32 / expect as f32).min(0.99)),
            )
        })
    }

    pub fn set_total(&self, n: usize) {
        self.total.store(n, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn step(&self) {
        self.done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// (done, total), or `None` before a total is known.
    pub fn get(&self) -> Option<(usize, usize)> {
        let total = self.total.load(std::sync::atomic::Ordering::Relaxed);
        (total > 0).then(|| {
            (
                self.done
                    .load(std::sync::atomic::Ordering::Relaxed)
                    .min(total),
                total,
            )
        })
    }
}

#[derive(Debug)]
pub enum RunError {
    Cancelled,
    /// The file couldn't be processed (a tool failed on it).
    Failed(String),
    /// A tool couldn't do its work for reasons that aren't the file's: missing, would not
    /// start (quarantined by an antivirus, a missing DLL), or ran past its time limit.
    Unavailable(String),
}

/// Runs a tool to completion, killing it on Stop and Pause (both cancel the gate, ADR 0003)
/// or after `timeout`.
#[expect(
    clippy::disallowed_methods,
    reason = "the tool runner itself (Gate: Stop and Pause kill)"
)]
pub fn run(
    program: &Path,
    args: Vec<OsString>,
    cwd: Option<&Path>,
    capture: Capture,
    timeout: Duration,
    gate: &Gate,
) -> Result<Ran, RunError> {
    if gate.is_cancelled() {
        return Err(RunError::Cancelled);
    }
    let capture_stdout = !matches!(capture, Capture::None);
    #[cfg(test)]
    let label = usage::label(program, &args);
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(if capture_stdout {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::piped());
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    let mut child = cmd.spawn().map_err(|e| {
        // ERROR_NOT_ENOUGH_MEMORY, ERROR_COMMITMENT_LIMIT
        if matches!(e.raw_os_error(), Some(8 | 1455)) {
            gate.short_of_memory
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        RunError::Unavailable(format!("could not start {}: {e}", program.display()))
    })?;
    crate::system::assign_std_child_to_job(&child);

    let mut err = child.stderr.take().expect("piped");
    let overflow = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let out_thread = capture_stdout.then(|| {
        let mut out = child.stdout.take().expect("piped");
        let overflowed = std::sync::Arc::clone(&overflow);
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 1 << 16];
            let (mut bytes, mut hasher, mut len) = (Vec::new(), Sha256::new(), 0u64);
            loop {
                match out.read(&mut buf) {
                    Ok(0) => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    // Not the end: what was read so far is not the tool's output.
                    Err(e) => return Err(e),
                    Ok(n) => {
                        len += n as u64;
                        match capture {
                            Capture::None => {}
                            Capture::Bytes => bytes.extend_from_slice(&buf[..n]),
                            Capture::BytesUpTo(limit) if bytes.len() + n > limit => {
                                overflowed.store(true, std::sync::atomic::Ordering::Relaxed);
                                bytes = Vec::new();
                                break; // the pipe closes: the tool stops writing
                            }
                            Capture::BytesUpTo(_) => bytes.extend_from_slice(&buf[..n]),
                            Capture::Hash => hasher.update(&buf[..n]),
                        }
                    }
                }
            }
            let hash = matches!(capture, Capture::Hash).then(|| hasher.finalize().into());
            Ok((bytes, hash, len))
        })
    });
    // Drained so a chatty tool never blocks on a full pipe.
    let err_thread = std::thread::spawn(move || {
        // The start is kept (bounded); the rest is drained so the tool never blocks.
        let mut kept = Vec::new();
        let _ = (&mut err).take(64 * 1024).read_to_end(&mut kept);
        let _ = std::io::copy(&mut err, &mut std::io::sink());
        kept
    });

    let started = Instant::now();
    // Bytes read by the tool, added to the job's progress as they grow.
    let mut reported = 0u64;
    let mut report_reads = |child: &std::process::Child| {
        if let Some(p) = &gate.progress {
            let now = crate::system::bytes_read(child).unwrap_or(reported);
            p.add_read(now.saturating_sub(reported));
            reported = reported.max(now);
        }
    };
    let status = loop {
        let exited = child.try_wait();
        report_reads(&child);
        match exited {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(_) => break None,
        }
        let active = started.elapsed();
        if overflow.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(t) = out_thread {
                let _ = t.join();
            }
            let _ = err_thread.join();
            return Ok(Ran {
                success: false,
                stdout: Vec::new(),
                hash: None,
                stdout_len: 0,
                code: None,
                stderr: Vec::new(),
            });
        }
        if gate.is_cancelled() || active > timeout {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(t) = out_thread {
                let _ = t.join();
            }
            let _ = err_thread.join();
            return if gate.is_cancelled() {
                Err(RunError::Cancelled)
            } else {
                Err(RunError::Unavailable(format!(
                    "{} timed out",
                    program.display()
                )))
            };
        }
        wait_child(&child, 50);
    };
    #[cfg(test)]
    usage::add(label, started.elapsed(), crate::system::cpu_time(&child));
    let unreadable = |why: String| {
        RunError::Unavailable(format!(
            "could not read the output of {}: {why}",
            program.display()
        ))
    };
    let (stdout, hash, stdout_len) = match out_thread.map(std::thread::JoinHandle::join) {
        None => (Vec::new(), None, 0),
        Some(Ok(read)) => read.map_err(|e| unreadable(e.to_string()))?,
        Some(Err(_)) => return Err(unreadable("its reader stopped".into())),
    };
    let stderr = err_thread.join().unwrap_or_default();
    let success =
        status.is_some_and(|s| s.success()) && !overflow.load(std::sync::atomic::Ordering::Relaxed);
    let code = status.and_then(|s| s.code());
    if ran_out_of_memory(success, code, &stderr) {
        gate.short_of_memory
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(Ran {
        success,
        stdout,
        hash,
        stdout_len,
        code,
        stderr,
    })
}

/// What each tool cost in this process, for `bench_folder`: runs, wall and CPU time.
#[cfg(test)]
pub(crate) mod usage {
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::path::Path;
    use std::sync::{Mutex, PoisonError};
    use std::time::Duration;

    static USED: Mutex<BTreeMap<String, (u32, Duration, Duration)>> = Mutex::new(BTreeMap::new());

    /// The program and its first argument without a value (`beeim -quantizer`).
    pub(super) fn label(program: &Path, args: &[OsString]) -> String {
        let name = program.file_stem().unwrap_or_default().to_string_lossy();
        let first = args.first().map_or_default(|a| a.to_string_lossy());
        let option = first.split('=').next().filter(|a| a.starts_with('-'));
        format!("{name} {}", option.unwrap_or_default())
    }

    pub(super) fn add(label: String, wall: Duration, cpu: Option<Duration>) {
        let mut used = USED.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = used.entry(label).or_default();
        entry.0 += 1;
        entry.1 += wall;
        entry.2 += cpu.unwrap_or_default();
    }

    /// One line per tool, most CPU time first.
    pub(crate) fn report() -> Vec<String> {
        let used = USED.lock().unwrap_or_else(PoisonError::into_inner);
        let mut lines: Vec<_> = used.iter().collect();
        lines.sort_by_key(|(_, u)| std::cmp::Reverse(u.2));
        lines
            .iter()
            .map(|(name, (runs, wall, cpu))| {
                let (wall, cpu) = (wall.as_secs_f64(), cpu.as_secs_f64());
                format!("{name:<24} {runs:>6} runs {wall:>8.1} s wall {cpu:>8.1} s CPU")
            })
            .collect()
    }
}

/// Waits up to `ms` milliseconds for `child` to exit, waking immediately when it does
/// (instead of sleeping a fixed interval after every short tool).
#[expect(unsafe_code, reason = "WaitForSingleObject on the child's handle")]
fn wait_child(child: &std::process::Child, ms: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: `child` owns a live process handle for the duration of this call.
        unsafe {
            windows_sys::Win32::System::Threading::WaitForSingleObject(child.as_raw_handle(), ms);
        }
    }
    #[cfg(not(windows))]
    std::thread::sleep(Duration::from_millis(u64::from(ms)));
}

/// Whether a tool's run was spoiled by a lack of memory: its own message (ffmpeg's decoders
/// also drop frames that way and may still exit 0), a Windows out-of-memory exit status, or
/// any failure while commit memory is all but exhausted (a crash then has any status).
fn ran_out_of_memory(success: bool, code: Option<i32>, stderr: &[u8]) -> bool {
    static MESSAGE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)out of memory|cannot allocate memory|bad_alloc|memory allocation (error|failed)|failed to allocate|not enough memory|insufficient memory|get_buffer\(\) failed|MemoryError").unwrap()
    });
    // STATUS_NO_MEMORY, STATUS_COMMITMENT_LIMIT
    const NO_MEMORY: [u32; 2] = [0xC000_0017, 0xC000_012D];
    let text = String::from_utf8_lossy(stderr);
    if text.lines().any(|line| {
        // libpng caps ancillary chunks (e.g. a 10 MB Photoshop XMP iTXt) at
        // PNG_USER_CHUNK_MALLOC_MAX (8 MB) and logs `libpng warning: iTXt: out of memory`
        // while still decoding all pixels cleanly.
        !(success && line.trim_start().starts_with("libpng warning:")) && MESSAGE.is_match(line)
    }) {
        return true;
    }
    !success
        && (code.is_some_and(|c| NO_MEMORY.contains(&(c as u32)))
            || crate::system::memory_status().is_some_and(|m| m.available_commit < 512 << 20))
}

/// `OsString` arguments from anything path- or string-like.
#[macro_export]
macro_rules! os_args {
    ($($a:expr),* $(,)?) => {
        vec![$(std::ffi::OsString::from($a)),*]
    };
}

#[cfg(test)]
mod tests {
    #[test]
    fn running_out_of_memory_is_recognised() {
        use super::ran_out_of_memory as oom;
        assert!(oom(false, Some(1), b"[h264 @ 0] get_buffer() failed\n"));
        assert!(
            oom(true, Some(0), b"[dec:h264] get_buffer() failed\n"),
            "ffmpeg drops frames and exits 0"
        );
        assert!(oom(false, Some(0xC000_0017_u32 as i32), b""));
        assert!(oom(
            false,
            Some(1),
            b"terminate called after throwing an instance of 'std::bad_alloc'"
        ));
        assert!(!oom(
            false,
            Some(1),
            b"Invalid data found when processing input"
        ));
        assert!(!oom(true, Some(0), b""));
        assert!(!oom(
            true,
            Some(0),
            b"libpng warning: iTXt: out of memory\n"
        ));
        assert!(oom(false, Some(1), b"libpng error: Out of memory\n"));
    }

    use super::*;

    #[test]
    fn scoop_shims_resolve_to_their_program() {
        let dir = std::env::temp_dir().join(format!("mediaopti-shim-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let (shim, real) = (dir.join("x.exe"), dir.join("real.exe"));
        std::fs::write(&shim, b"").unwrap();
        std::fs::write(&real, b"").unwrap();
        assert_eq!(shim_target(&shim), None, "no .shim file");
        std::fs::write(
            dir.join("x.shim"),
            format!("path = \"{}\"\r\n", real.display()),
        )
        .unwrap();
        assert_eq!(shim_target(&shim), Some(real.clone()));
        std::fs::write(
            dir.join("x.shim"),
            format!("path = \"{}\"\r\nargs = -q\r\n", real.display()),
        )
        .unwrap();
        assert_eq!(shim_target(&shim), None, "extra arguments: keep the shim");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A tool found only as a shim with arguments runs through the shim, which Stop and
    /// Pause can't see past: the tool summary in the log says so.
    #[test]
    fn shims_kept_for_their_arguments_are_reported() {
        let data = std::env::temp_dir().join(format!("mediaopti-shimwarn-{}", std::process::id()));
        let tools = data.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        let real = data.join("real.exe");
        std::fs::write(&real, b"").unwrap();
        std::fs::write(tools.join("gifsicle.exe"), b"").unwrap();
        std::fs::write(
            tools.join("gifsicle.shim"),
            format!("path = \"{}\"\r\nargs = --no-warnings\r\n", real.display()),
        )
        .unwrap();
        let found = Tools::discover(PathBuf::from("ffmpeg.exe"), &data);
        let summary = found.summary();
        assert!(
            found.get("gifsicle").is_some_and(|p| p.starts_with(&tools)),
            "the data folder's tools come before PATH"
        );
        assert!(summary.contains("only the shim): gifsicle"), "{summary}");
        let _ = std::fs::remove_dir_all(&data);
    }

    /// Cancelling the gate ends a running tool promptly instead of waiting for its timeout.
    #[test]
    fn cancel_ends_running_tool_promptly() {
        let ffmpeg = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("bin")
            .join("ffmpeg.exe");
        if !ffmpeg.exists() {
            skip_test!("bundled ffmpeg not found");
            return;
        }
        let token = CancellationToken::new();
        let gate = Gate::new(token.clone(), None);
        let cancel_thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            token.cancel();
        });
        let t = Instant::now();
        let args = crate::os_args![
            "-v",
            "error",
            "-re",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=d=10",
            "-f",
            "null",
            "-"
        ];
        let ran = run(
            &ffmpeg,
            args,
            None,
            Capture::None,
            Duration::from_secs(30),
            &gate,
        );
        cancel_thread.join().unwrap();
        assert!(matches!(ran, Err(RunError::Cancelled)), "{ran:?}");
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "took {:?}",
            t.elapsed()
        );
    }

    /// Downloads pingo and beeim from css-ig.net into a temp folder (network).
    #[test]
    #[ignore = "downloads pingo and beeim from css-ig.net"]
    fn downloads_pingo_and_beeim() {
        let dir = std::env::temp_dir().join(format!("mo-download-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lines = download_missing(&Tools::default(), &dir);
        println!("{lines:#?}");
        for (name, _) in DOWNLOADED {
            let got =
                std::fs::read(dir.join("tools").join(format!("{name}.exe"))).expect("downloaded");
            let dev = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("bin")
                .join(format!("{name}.exe"));
            if let Ok(known) = std::fs::read(dev) {
                assert_eq!(
                    got, known,
                    "{name}: same file as the one fetch-tools.ps1 got"
                );
            }
        }
        let found = Tools::discover(PathBuf::from("ffmpeg"), &dir);
        assert!(
            found.has("pingo") && found.has("beeim"),
            "found where the app looks"
        );
        assert!(
            download_missing(&found, &dir).is_empty(),
            "nothing to do once present"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn slots_are_borrowed_and_returned() {
        let s = crate::budget::Slots::new(3);
        let g = Gate::default();
        assert!(s.acquire(&g));
        assert_eq!(s.borrow_idle(5), 2);
        assert_eq!(s.borrow_idle(5), 0);
        s.release(2);
        assert!(s.acquire(&g) && s.acquire(&g));
        g.cancel.cancel();
        assert!(!s.acquire(&g), "Stop ends the wait");
    }
}
