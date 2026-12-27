//! Updates from the repository's GitHub releases: a check when the app opens, and an install
//! that downloads the release zip, checks its SHA-256, swaps the app's files and restarts.
//!
//! The swap renames each file it replaces to `<name>.mediaopti-old` (Windows allows renaming
//! a running program) and puts the new one in its place; if any step fails, everything done
//! so far is undone. The old copies are deleted at the next start (`remove_leftovers`).

use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

const LATEST: &str = "https://api.github.com/repos/Guilherme-Weber/mediaopti/releases/latest";
/// How many requests are left; asking doesn't count as one, and works when none are.
const LIMITS: &str = "https://api.github.com/rate_limit";
/// Folder in the app's folder where the download is unpacked (same drive: renames, no copies).
const STAGE: &str = ".mediaopti-update";
/// Suffix of a replaced file until the next start removes it.
const OLD_SUFFIX: &str = ".mediaopti-old";
/// The program a release must contain at its root.
const EXE: &str = "mediaopti.exe";
/// Command-line flag of the instance started after an update: it waits for the old one to quit.
pub const UPDATED_FLAG: &str = "--updated";

/// A release newer than the running app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub page: String,
    pub zip_url: String,
    pub zip_size: u64,
    pub sha256: String,
}

/// Why the latest release could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckError {
    /// GitHub takes 60 requests an hour from one address without a sign-in, shared by every
    /// program there. `again`: the local time (HH:MM) from which it answers.
    Limited {
        again: String,
    },
    Other(String),
}

static RESTART: AtomicBool = AtomicBool::new(false);
/// Held while files are being swapped: the app waits for it before exiting.
static SWAPPING: Mutex<()> = Mutex::new(());
static APP_EXE: OnceLock<Option<PathBuf>> = OnceLock::new();

/// The running program's path, taken before an update renames it.
pub fn app_exe() -> Option<PathBuf> {
    APP_EXE
        .get_or_init(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.canonicalize().ok().or(Some(p)))
        })
        .clone()
}

/// Asks GitHub for the latest release. `Ok(None)`: this version is the latest. Blocking.
pub fn check(scratch: &Path) -> Result<Option<Release>, CheckError> {
    check_against(scratch, env!("CARGO_PKG_VERSION"))
}

fn check_against(scratch: &Path, current: &str) -> Result<Option<Release>, CheckError> {
    fetch(LATEST, scratch)
        .and_then(|json| parse_release(&json, current))
        .map_err(|why| {
            let refused = why.contains("403") || why.contains("429");
            let wait = refused
                .then(|| fetch(LIMITS, scratch).ok())
                .flatten()
                .and_then(|json| limit_wait(&json, unix_now()));
            match wait {
                Some(secs) => CheckError::Limited {
                    again: crate::system::local_clock_in(secs),
                },
                None => CheckError::Other(why),
            }
        })
}

/// The text GitHub answers at `url`.
#[expect(
    clippy::disallowed_methods,
    reason = "removes the JSON the check downloaded"
)]
fn fetch(url: &str, scratch: &Path) -> Result<String, String> {
    std::fs::create_dir_all(scratch).map_err(|e| e.to_string())?;
    let json_path = scratch.join(format!("latest-release.{}.json", std::process::id()));
    let result = crate::tools::url_download(url, &json_path)
        .and_then(|()| std::fs::read_to_string(&json_path).map_err(|e| e.to_string()));
    let _ = std::fs::remove_file(&json_path);
    result
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Seconds until GitHub answers again, when its hourly limit is what refused the request.
fn limit_wait(json: &str, now: u64) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let core = &value["resources"]["core"];
    if core["remaining"].as_u64()? > 0 {
        return None;
    }
    // More than its one-hour window means that this computer's clock is wrong.
    let wait = core["reset"].as_u64()?.saturating_sub(now);
    Some(wait.min(3600))
}

fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text
        .trim()
        .trim_start_matches(['v', 'V'])
        .split('.')
        .map(|p| p.parse::<u64>().ok());
    let version = (
        parts.next()??,
        parts.next().unwrap_or(Some(0))?,
        parts.next().unwrap_or(Some(0))?,
    );
    parts.next().is_none().then_some(version)
}

/// Reads GitHub's "latest release" answer; `None` when it isn't newer than `current`.
fn parse_release(json: &str, current: &str) -> Result<Option<Release>, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|_| "GitHub's answer could not be read".to_string())?;
    let tag = value["tag_name"]
        .as_str()
        .ok_or("GitHub's answer has no version")?;
    let latest = parse_version(tag).ok_or_else(|| format!("unexpected version \"{tag}\""))?;
    let running =
        parse_version(current).ok_or_else(|| format!("unexpected version \"{current}\""))?;
    if latest <= running {
        return Ok(None);
    }
    let asset = value["assets"]
        .as_array()
        .and_then(|assets| {
            assets.iter().find(|a| {
                a["name"]
                    .as_str()
                    .is_some_and(|n| n.ends_with("-win64.zip"))
            })
        })
        .ok_or("the release has no Windows zip")?;
    let zip_url = asset["browser_download_url"]
        .as_str()
        .filter(|u| u.starts_with("https://"))
        .ok_or("the release zip has no address")?;
    // GitHub publishes each file's SHA-256: a download that doesn't match is never installed.
    let sha256 = asset["digest"]
        .as_str()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("the release zip has no checksum")?;
    Ok(Some(Release {
        version: format!("{}.{}.{}", latest.0, latest.1, latest.2),
        page: value["html_url"].as_str().unwrap_or_default().to_string(),
        zip_url: zip_url.to_string(),
        zip_size: asset["size"].as_u64().unwrap_or(0),
        sha256: sha256.to_ascii_lowercase(),
    }))
}

/// Downloads `release`, checks it and swaps the app's files. Blocking. On success the caller
/// quits the app with [`request_restart`] set; on failure nothing in the app's folder changed.
pub fn install(release: &Release) -> Result<(), String> {
    let exe = app_exe().ok_or("the app's location is unknown")?;
    let (Some(app_dir), Some(name)) = (exe.parent(), exe.file_name()) else {
        return Err("the app's location is unknown".into());
    };
    install_into(release, app_dir, Path::new(name), download)
}

/// About 90 MB: up to 30 minutes on a slow connection.
fn download(url: &str, zip: &Path) -> Result<(), String> {
    crate::tools::url_download_within(url, zip, 1800)
}

/// `exe_name`: the running program's file name. A portable copy may have been renamed; the
/// new program takes that name, so the restart opens the new version. `fetch` downloads a URL
/// to a file; what it brings is only trusted after [`verify_download`].
#[expect(
    clippy::disallowed_methods,
    reason = "the updater swaps the app's own files all-or-nothing (`*.mediaopti-old`), never a user's file"
)]
fn install_into(
    release: &Release,
    app_dir: &Path,
    exe_name: &Path,
    fetch: impl Fn(&str, &Path) -> Result<(), String>,
) -> Result<(), String> {
    let stage = app_dir.join(STAGE);
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage)
        .map_err(|e| format!("cannot write to {}: {e}", app_dir.display()))?;
    let result = (|| {
        let zip = stage.join("download.zip");
        fetch(&release.zip_url, &zip)?;
        verify_download(&zip, release)?;
        let files = stage.join("files");
        let list = rename_program(&files, unpack(&zip, &files)?, exe_name)?;
        let _ = std::fs::remove_file(&zip);
        let _swapping = SWAPPING.lock().unwrap_or_else(PoisonError::into_inner);
        swap(&files, app_dir, &list)
    })();
    let _ = std::fs::remove_dir_all(&stage);
    result
}

fn verify_download(zip: &Path, release: &Release) -> Result<(), String> {
    let mut file = std::fs::File::open(zip).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        size += n as u64;
        hasher.update(&buf[..n]);
    }
    if release.zip_size != 0 && size != release.zip_size {
        return Err(format!(
            "the download is incomplete ({size} of {} bytes)",
            release.zip_size
        ));
    }
    if hex::encode(hasher.finalize()) != release.sha256 {
        return Err("the download does not match the release's checksum".into());
    }
    Ok(())
}

/// A zip entry's name as a safe relative path (both separators accepted: PowerShell's
/// Compress-Archive may write backslashes). `None` for folders and anything leaving the folder.
fn entry_path(name: &str) -> Option<PathBuf> {
    let parts: Vec<&str> = name.split(['/', '\\']).collect();
    let bad = |p: &&str| p.is_empty() || *p == "." || *p == ".." || p.contains(':') || *p == STAGE;
    if parts.iter().any(bad) || name.ends_with(OLD_SUFFIX) {
        return None;
    }
    let path: PathBuf = parts.iter().collect();
    path.components()
        .all(|c| matches!(c, Component::Normal(_)))
        .then_some(path)
}

/// Unpacks every file of the zip into `to`; returns their relative paths.
fn unpack(zip: &Path, to: &Path) -> Result<Vec<PathBuf>, String> {
    let file = std::fs::File::open(zip).map_err(|e| e.to_string())?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|_| "the download is not a zip file".to_string())?;
    let mut list = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().map_err(|e| e.to_string())?.into_owned();
        if entry.is_dir() || name.ends_with(['/', '\\']) {
            continue;
        }
        let rel = entry_path(&name)
            .ok_or_else(|| format!("unexpected file name in the release: {name}"))?;
        let target = to.join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out =
            std::fs::File::create(&target).map_err(|e| format!("{}: {e}", target.display()))?;
        std::io::copy(&mut entry, &mut out).map_err(|e| format!("{}: {e}", target.display()))?;
        out.sync_all().map_err(|e| e.to_string())?;
        list.push(rel);
    }
    let exe = to.join(EXE);
    let program = std::fs::read(&exe).map_err(|_| format!("{EXE} is not in the release"))?;
    if !program.starts_with(b"MZ") {
        return Err(format!("{EXE} in the release is not a Windows program"));
    }
    Ok(list)
}

/// Gives the release's program the running program's name when they differ.
#[expect(
    clippy::disallowed_methods,
    reason = "the updater swaps the app's own files all-or-nothing (`*.mediaopti-old`), never a user's file"
)]
fn rename_program(
    files: &Path,
    mut list: Vec<PathBuf>,
    exe_name: &Path,
) -> Result<Vec<PathBuf>, String> {
    if exe_name.as_os_str().eq_ignore_ascii_case(EXE) {
        return Ok(list);
    }
    if list
        .iter()
        .any(|p| p.as_os_str().eq_ignore_ascii_case(exe_name.as_os_str()))
    {
        return Err(format!(
            "the release has a file named {}",
            exe_name.display()
        ));
    }
    std::fs::rename(files.join(EXE), files.join(exe_name)).map_err(|e| e.to_string())?;
    for p in &mut list {
        if p.as_os_str().eq_ignore_ascii_case(EXE) {
            *p = exe_name.to_path_buf();
        }
    }
    Ok(list)
}

fn old_name(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(OLD_SUFFIX);
    PathBuf::from(name)
}

/// Moves each unpacked file into the app's folder, setting the one it replaces aside. All or
/// nothing: a failure puts back every file already moved.
#[expect(
    clippy::disallowed_methods,
    reason = "the updater swaps the app's own files all-or-nothing (`*.mediaopti-old`), never a user's file"
)]
fn swap(from: &Path, to: &Path, list: &[PathBuf]) -> Result<(), String> {
    // (target, whether an old copy was set aside) for each finished step.
    let mut done: Vec<(PathBuf, bool)> = Vec::new();
    let result = list.iter().try_for_each(|rel| {
        let (new, target) = (from.join(rel), to.join(rel));
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let had_old = target.exists();
        if had_old {
            let old = old_name(&target);
            let _ = std::fs::remove_file(&old);
            std::fs::rename(&target, &old)
                .map_err(|e| format!("{} is in use ({e})", target.display()))?;
        }
        if let Err(e) = std::fs::rename(&new, &target) {
            if had_old {
                let _ = std::fs::rename(old_name(&target), &target);
            }
            return Err(format!("{}: {e}", target.display()));
        }
        done.push((target, had_old));
        Ok(())
    });
    if result.is_err() {
        for (target, had_old) in done.iter().rev() {
            let _ = std::fs::remove_file(target);
            if *had_old {
                let _ = std::fs::rename(old_name(target), target);
            }
        }
    }
    result
}

/// Removes what an update left in the app's folder: the replaced files (`*.mediaopti-old`,
/// exact suffix only) and an unfinished download.
pub fn remove_leftovers() {
    let Some(app_dir) = app_exe().and_then(|e| e.parent().map(Path::to_path_buf)) else {
        return;
    };
    remove_leftovers_in(&app_dir);
}

#[expect(
    clippy::disallowed_methods,
    reason = "the updater swaps the app's own files all-or-nothing (`*.mediaopti-old`), never a user's file"
)]
fn remove_leftovers_in(app_dir: &Path) {
    let _ = std::fs::remove_dir_all(app_dir.join(STAGE));
    for entry in walkdir::WalkDir::new(app_dir)
        .max_depth(4)
        .into_iter()
        .filter_map(Result::ok)
    {
        if entry.file_type().is_file() && entry.file_name().to_string_lossy().ends_with(OLD_SUFFIX)
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Asks `main` to start the new version once the app has closed.
pub fn request_restart() {
    RESTART.store(true, Ordering::SeqCst);
}

/// Called by `main` after the window closed: waits for a swap in progress (closing the window
/// mid-swap must not leave half the files replaced), then starts the updated app if asked. It
/// is started outside the app's kill-on-exit job, or it would be ended with this process.
#[expect(
    clippy::disallowed_methods,
    reason = "relaunches the updated app (or opens its folder when that fails)"
)]
pub fn restart_if_requested() {
    drop(SWAPPING.lock().unwrap_or_else(PoisonError::into_inner));
    if !RESTART.load(Ordering::SeqCst) {
        return;
    }
    let Some(exe) = app_exe() else { return };
    let mut cmd = std::process::Command::new(&exe);
    cmd.args([UPDATED_FLAG, "--page=about"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        if cmd
            .creation_flags(CREATE_BREAKAWAY_FROM_JOB)
            .spawn()
            .is_ok()
        {
            return;
        }
        // Breakaway refused (an outer job forbids it): Explorer starts it on the app's behalf.
        let _ = std::process::Command::new("explorer").arg(&exe).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(tag: &str, digest: &str) -> String {
        serde_json::json!({
            "tag_name": tag,
            "html_url": "https://github.com/Guilherme-Weber/mediaopti/releases/tag/v9.0.0",
            "assets": [
                { "name": "notes.txt", "browser_download_url": "https://example.com/notes.txt", "size": 1 },
                { "name": "mediaopti-9.0.0-win64.zip", "browser_download_url": "https://example.com/m.zip",
                  "size": 1234, "digest": digest }
            ]
        })
        .to_string()
    }

    #[test]
    fn newer_release_is_found_and_older_ignored() {
        let digest = format!("sha256:{}", "AB".repeat(32));
        let found = parse_release(&answer("v3.1.0", &digest), "3.0.7")
            .unwrap()
            .unwrap();
        assert_eq!(found.version, "3.1.0");
        assert_eq!(found.zip_url, "https://example.com/m.zip");
        assert_eq!(found.zip_size, 1234);
        assert_eq!(found.sha256, "ab".repeat(32));
        assert_eq!(
            parse_release(&answer("v3.0.7", &digest), "3.0.7").unwrap(),
            None
        );
        assert_eq!(
            parse_release(&answer("v3.0.10", &digest), "3.0.9")
                .unwrap()
                .unwrap()
                .version,
            "3.0.10"
        );
        assert_eq!(
            parse_release(&answer("v2.9.9", &digest), "3.0.7").unwrap(),
            None
        );
        assert!(
            parse_release(&answer("v4.0.0", "md5:00"), "3.0.7").is_err(),
            "no SHA-256, no install"
        );
        assert!(parse_release("not json", "3.0.7").is_err());
    }

    #[test]
    fn the_hourly_limit_is_told_from_other_refusals() {
        let answer = |remaining: u64| {
            serde_json::json!({ "resources": {
                "core": { "limit": 60, "remaining": remaining, "reset": 1_798_404_942_u64, "used": 60 },
                "search": { "limit": 10, "remaining": 10, "reset": 1_798_404_800_u64, "used": 0 }
            }})
            .to_string()
        };
        let now = 1_798_404_740;
        assert_eq!(limit_wait(&answer(0), now), Some(202));
        assert_eq!(limit_wait(&answer(0), now + 500), Some(0), "just reset");
        assert_eq!(limit_wait(&answer(0), 0), Some(3600), "a wrong clock");
        assert_eq!(
            limit_wait(&answer(3), now),
            None,
            "refused for another reason"
        );
        assert_eq!(limit_wait("{}", now), None);
        assert_eq!(limit_wait("not json", now), None);
    }

    #[test]
    fn zip_names_stay_inside_the_folder() {
        assert_eq!(
            entry_path("mediaopti.exe"),
            Some(PathBuf::from("mediaopti.exe"))
        );
        assert_eq!(
            entry_path("tools\\qpdf\\qpdf.exe"),
            Some(Path::new("tools").join("qpdf").join("qpdf.exe"))
        );
        assert_eq!(
            entry_path("tools/flac/flac.exe"),
            Some(Path::new("tools").join("flac").join("flac.exe"))
        );
        for bad in [
            "../evil.exe",
            "tools\\..\\..\\evil.exe",
            "/abs.exe",
            "\\abs.exe",
            "C:\\x.exe",
            "c:x.exe",
            "a.exe.mediaopti-old",
            "tools/",
        ] {
            assert_eq!(entry_path(bad), None, "{bad}");
        }
    }

    fn temp(name: &str) -> crate::test_dir::TestDir {
        let dir = crate::test_dir::TestDir::new(&format!("update-{name}"));
        dir
    }

    #[test]
    fn swap_replaces_files_and_leftovers_are_removed() {
        let dir = temp("swap");
        let (from, to) = (dir.join("new"), dir.join("app"));
        std::fs::create_dir_all(from.join("tools").join("x")).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(from.join(EXE), "new exe").unwrap();
        std::fs::write(from.join("tools").join("x").join("x.exe"), "new tool").unwrap();
        std::fs::write(to.join(EXE), "old exe").unwrap();
        std::fs::write(to.join("keep.txt"), "user").unwrap();
        let list = [
            PathBuf::from(EXE),
            Path::new("tools").join("x").join("x.exe"),
        ];
        swap(&from, &to, &list).unwrap();
        assert_eq!(std::fs::read_to_string(to.join(EXE)).unwrap(), "new exe");
        assert_eq!(
            std::fs::read_to_string(to.join("tools").join("x").join("x.exe")).unwrap(),
            "new tool"
        );
        assert_eq!(
            std::fs::read_to_string(old_name(&to.join(EXE))).unwrap(),
            "old exe"
        );
        remove_leftovers_in(&to);
        assert!(!old_name(&to.join(EXE)).exists());
        assert!(to.join("keep.txt").exists());
    }

    #[test]
    fn a_renamed_program_keeps_its_name() {
        let dir = temp("renamed");
        let (from, to) = (dir.join("new"), dir.join("app"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(from.join(EXE), "new exe").unwrap();
        std::fs::write(from.join("ffmpeg.exe"), "new ffmpeg").unwrap();
        std::fs::write(to.join("mo.exe"), "old exe").unwrap();
        let list = rename_program(
            &from,
            vec![PathBuf::from(EXE), PathBuf::from("ffmpeg.exe")],
            Path::new("mo.exe"),
        )
        .unwrap();
        swap(&from, &to, &list).unwrap();
        assert_eq!(
            std::fs::read_to_string(to.join("mo.exe")).unwrap(),
            "new exe"
        );
        assert!(
            !to.join(EXE).exists(),
            "no second program next to the renamed one"
        );
        assert_eq!(
            std::fs::read_to_string(to.join("ffmpeg.exe")).unwrap(),
            "new ffmpeg"
        );
        // The usual name (any case) is left as it is.
        let same = vec![PathBuf::from(EXE)];
        assert_eq!(
            rename_program(&from, same.clone(), Path::new("MediaOpti.EXE")).unwrap(),
            same
        );
        // A name that clashes with another file of the release is refused.
        assert!(rename_program(
            &from,
            vec![PathBuf::from(EXE), PathBuf::from("ffmpeg.exe")],
            Path::new("ffmpeg.exe")
        )
        .is_err());
    }

    #[test]
    fn failed_swap_puts_everything_back() {
        let dir = temp("rollback");
        let (from, to) = (dir.join("new"), dir.join("app"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(from.join(EXE), "new exe").unwrap();
        std::fs::write(to.join(EXE), "old exe").unwrap();
        // The second file is missing from the unpacked folder: its move fails.
        let list = [PathBuf::from(EXE), PathBuf::from("missing.dll")];
        assert!(swap(&from, &to, &list).is_err());
        assert_eq!(std::fs::read_to_string(to.join(EXE)).unwrap(), "old exe");
        assert!(!old_name(&to.join(EXE)).exists());
        assert!(!to.join("missing.dll").exists());
    }

    /// Downloads the latest release from GitHub (network, ~90 MB) and installs it over a
    /// running program named mediaopti.exe in a temp folder, as if this were version 0.0.1.
    #[test]
    #[ignore = "downloads the latest release from GitHub"]
    fn installs_the_latest_release_over_a_running_app() {
        let own = temp("e2e");
        let dir = std::env::var_os("MEDIAOPTI_UPDATE_TEST_DIR")
            .map_or_else(|| own.to_path_buf(), PathBuf::from);
        let app = dir.join("app");
        let _ = std::fs::remove_dir_all(&app);
        std::fs::create_dir_all(&app).unwrap();
        let ping = Path::new(&std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join("PING.EXE");
        std::fs::copy(&ping, app.join(EXE)).unwrap();
        let mut running = std::process::Command::new(app.join(EXE))
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let release = check_against(&dir, "0.0.1").unwrap().expect("a release");
        let result = install_into(&release, &app, Path::new(EXE), download);
        let _ = running.kill();
        let _ = running.wait();
        result.unwrap();
        let installed = std::fs::read(app.join(EXE)).unwrap();
        assert!(installed.starts_with(b"MZ") && installed != std::fs::read(&ping).unwrap());
        assert!(
            old_name(&app.join(EXE)).exists(),
            "the running program was set aside"
        );
        assert!(app.join("ffmpeg.exe").is_file() && app.join("tools").is_dir());
        assert!(!app.join(STAGE).exists());
        remove_leftovers_in(&app);
        assert!(!old_name(&app.join(EXE)).exists());
        println!("installed {} into {}", release.version, app.display());
    }

    /// Only the very file the release names is installed: any other download, cut or changed,
    /// leaves the app as it was.
    #[test]
    fn a_download_that_does_not_match_is_not_installed() {
        use std::io::Write;
        let dir = temp("digest");
        let zip_path = dir.join("r.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        writer
            .start_file(EXE, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"MZ new").unwrap();
        writer.finish().unwrap();
        let good = std::fs::read(&zip_path).unwrap();
        let app = dir.join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join(EXE), b"MZ old").unwrap();
        let install = |sha256: String, zip_size: u64| {
            let release = Release {
                version: "9.0.0".into(),
                page: String::new(),
                zip_url: "https://example.com/r.zip".into(),
                zip_size,
                sha256,
            };
            install_into(&release, &app, Path::new(EXE), |_, to| {
                std::fs::write(to, &good).map_err(|e| e.to_string())
            })
        };
        let (sha, len) = (hex::encode(Sha256::digest(&good)), good.len() as u64);
        let other = hex::encode(Sha256::digest(b"another file"));
        assert!(install(other, len).unwrap_err().contains("checksum"));
        assert!(install(sha.clone(), len + 1)
            .unwrap_err()
            .contains("incomplete"));
        assert_eq!(std::fs::read(app.join(EXE)).unwrap(), b"MZ old");
        assert!(!app.join(STAGE).exists());
        install(sha, len).unwrap();
        assert_eq!(std::fs::read(app.join(EXE)).unwrap(), b"MZ new");
    }

    #[test]
    fn unpack_checks_the_program() {
        use std::io::Write;
        let dir = temp("unpack");
        let zip_path = dir.join("r.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        writer.start_file("mediaopti.exe", opts).unwrap();
        writer.write_all(b"MZ program").unwrap();
        writer.start_file("tools\\flac\\flac.exe", opts).unwrap();
        writer.write_all(b"MZ flac").unwrap();
        writer.finish().unwrap();
        let list = unpack(&zip_path, &dir.join("files")).unwrap();
        assert_eq!(list.len(), 2);
        assert!(dir
            .join("files")
            .join("tools")
            .join("flac")
            .join("flac.exe")
            .is_file());
    }
}

#[cfg(test)]
mod properties {
    use proptest::prelude::*;

    use super::{parse_release, parse_version};

    fn answer(tag: &str) -> String {
        serde_json::json!({
            "tag_name": tag,
            "html_url": "https://github.com/Guilherme-Weber/mediaopti/releases/latest",
            "assets": [{
                "name": "mediaopti-x-win64.zip",
                "browser_download_url": "https://example.com/m.zip",
                "size": 1,
                "digest": format!("sha256:{}", "ab".repeat(32)),
            }]
        })
        .to_string()
    }

    proptest! {
        #[test]
        fn versions_read_back(a in 0u64..1000, b in 0u64..1000, c in 0u64..1000) {
            let full = format!("v{a}.{b}.{c}");
            let two = format!("{a}.{b}");
            let four = format!("{a}.{b}.{c}.1");
            prop_assert_eq!(parse_version(&full), Some((a, b, c)));
            prop_assert_eq!(parse_version(&two), Some((a, b, 0)));
            prop_assert_eq!(parse_version(&four), None);
        }

        /// An update is offered exactly when the release is newer than the running version.
        #[test]
        fn only_a_newer_release_is_offered(
            latest in (0u64..5, 0u64..5, 0u64..5),
            running in (0u64..5, 0u64..5, 0u64..5),
        ) {
            let tag = format!("v{}.{}.{}", latest.0, latest.1, latest.2);
            let current = format!("{}.{}.{}", running.0, running.1, running.2);
            let offered = parse_release(&answer(&tag), &current).unwrap();
            prop_assert_eq!(offered.is_some(), latest > running);
            if let Some(release) = offered {
                let version = format!("{}.{}.{}", latest.0, latest.1, latest.2);
                prop_assert_eq!(release.version, version);
            }
        }
    }
}

#[cfg(test)]
mod fuzz_targets {
    use std::path::Component;

    use super::{entry_path, parse_release};

    /// GitHub's release answer: no panic, and a release it offers has an HTTPS address and a
    /// full SHA-256.
    #[test]
    fn fuzz_release_answer() {
        let answer = r#"{"tag_name":"v9.0.0","html_url":"https://github.com/Guilherme-Weber/mediaopti/releases/tag/v9.0.0","assets":[{"name":"notes.txt","browser_download_url":"https://example.com/notes.txt","size":1},{"name":"mediaopti-9.0.0-win64.zip","browser_download_url":"https://example.com/m.zip","size":1234,"digest":"sha256:00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff"}]}"#;
        crate::fuzz::run_text("release_answer", &[answer], 2048, |t| {
            if let Ok(Some(release)) = parse_release(t, "3.6.3") {
                assert!(release.zip_url.starts_with("https://"));
                assert_eq!(release.sha256.len(), 64);
            }
        });
    }

    /// Names inside the update's zip: an accepted one is a plain relative path.
    #[test]
    fn fuzz_update_zip_entry_names() {
        let seeds = [
            "mediaopti.exe",
            "tools/ffmpeg/ffmpeg.exe",
            "tools\\qpdf\\bin\\qpdf29.dll",
        ];
        crate::fuzz::run_text("update_zip_entry_names", &seeds, 256, |t| {
            if let Some(path) = entry_path(t) {
                assert!(
                    path.components().all(|c| matches!(c, Component::Normal(_))),
                    "{t}"
                );
            }
        });
    }
}
