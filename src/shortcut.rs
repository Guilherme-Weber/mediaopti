//! The app's shortcut in the user's Start menu (About page). The app is a folder unpacked
//! anywhere, without an installer, so nothing else puts it there.

use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use windows::core::{Interface, HSTRING};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Programs, IShellLinkW, SHGetKnownFolderPath, ShellLink, KF_FLAG_DEFAULT, SLGP_RAWPATH,
};

const FILE_NAME: &str = "mediaopti.lnk";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartMenu {
    Missing,
    /// It opens the program that is running.
    Here,
    /// It opens something else: another copy, or this one before its folder was moved.
    Elsewhere(PathBuf),
}

/// What the Start menu has now. Blocking (disk and COM): not for the window's thread.
pub fn check() -> Result<StartMenu, String> {
    let exe = program()?;
    with_com(|| state_in(&programs_folder()?, &exe))
}

/// Creates the shortcut, or points the one already there to the running program. Blocking.
pub fn create() -> Result<(), String> {
    let exe = program()?;
    with_com(|| create_in(&programs_folder()?, &exe))
}

/// The running program, as Explorer writes it: `app_exe` is canonical (`\\?\C:\...`), a form
/// that shortcuts don't take.
fn program() -> Result<PathBuf, String> {
    crate::update::app_exe()
        .map(|exe| plain(&exe))
        .ok_or_else(|| "the app's location is unknown".into())
}

fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{share}"));
    }
    text.strip_prefix(r"\\?\")
        .map_or_else(|| path.to_path_buf(), PathBuf::from)
}

fn create_in(folder: &Path, exe: &Path) -> Result<(), String> {
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    save(&folder.join(FILE_NAME), exe).map_err(|e| reason(&e))?;
    // Read back: Windows can cut or change a path it can't store.
    match state_in(folder, exe)? {
        StartMenu::Here => Ok(()),
        _ => Err("Windows did not keep the program's path".into()),
    }
}

fn state_in(folder: &Path, exe: &Path) -> Result<StartMenu, String> {
    let link = folder.join(FILE_NAME);
    if !link.try_exists().map_err(|e| e.to_string())? {
        return Ok(StartMenu::Missing);
    }
    let target = target_of(&link).map_err(|e| reason(&e))?;
    Ok(if same_file(&target, exe) {
        StartMenu::Here
    } else {
        StartMenu::Elsewhere(target)
    })
}

/// The same program, however its path is written: Windows expands short names (`RUNNER~1`) in
/// a shortcut, and a mapped drive or a junction gives one file two paths.
fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        // One is gone (or its drive is): only the text is left to compare.
        _ => a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase(),
    }
}

/// Runs `work` with COM set up on this thread. Its interfaces must not outlive it.
fn with_com<T>(work: impl FnOnce() -> T) -> T {
    // SAFETY: plain COM set-up for this thread; undone below when it succeeded.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let result = work();
    if com.is_ok() {
        // SAFETY: balances the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    result
}

/// Windows' own text, without the full stop: the window puts it inside a sentence.
fn reason(error: &windows::core::Error) -> String {
    error.message().trim_end_matches('.').to_string()
}

fn programs_folder() -> Result<PathBuf, String> {
    // SAFETY: the folder id is a constant; the string returned is read once and then freed, as
    // the call asks.
    unsafe {
        let text = SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None)
            .map_err(|e| reason(&e))?;
        let folder = PathBuf::from(std::ffi::OsString::from_wide(text.as_wide()));
        CoTaskMemFree(Some(text.as_ptr().cast()));
        Ok(folder)
    }
}

fn save(link: &Path, exe: &Path) -> windows::core::Result<()> {
    // SAFETY: COM is set up on this thread (`with_com`); every string lives through its call.
    unsafe {
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        shell.SetPath(&HSTRING::from(exe))?;
        if let Some(folder) = exe.parent() {
            shell.SetWorkingDirectory(&HSTRING::from(folder))?;
        }
        shell
            .cast::<IPersistFile>()?
            .Save(&HSTRING::from(link), true)
    }
}

fn target_of(link: &Path) -> windows::core::Result<PathBuf> {
    let mut target = [0u16; 1024];
    // SAFETY: COM is set up on this thread (`with_com`); the buffer's length goes with it, and
    // the file data, which may be null, is not asked for.
    unsafe {
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        shell
            .cast::<IPersistFile>()?
            .Load(&HSTRING::from(link), STGM_READ)?;
        shell.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
    }
    let end = target.iter().position(|&c| c == 0).unwrap_or(target.len());
    Ok(std::ffi::OsString::from_wide(&target[..end]).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;

    #[test]
    fn creates_the_shortcut_and_points_a_stale_one_here() {
        let dir = TestDir::new("start-menu");
        // Accents, a space, and a Start menu folder that doesn't exist yet.
        let menu = dir.join("Início").join("Programs");
        let (old, new) = (dir.join("old copy"), dir.join("cópia nova"));
        for folder in [&old, &new] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("mediaopti.exe"), b"MZ").unwrap();
        }
        let (old, new) = (old.join("mediaopti.exe"), new.join("mediaopti.exe"));
        with_com(|| {
            assert_eq!(state_in(&menu, &new), Ok(StartMenu::Missing));
            create_in(&menu, &old).unwrap();
            assert_eq!(state_in(&menu, &old), Ok(StartMenu::Here));
            // The path shown is the old copy's, as Windows spells it.
            let Ok(StartMenu::Elsewhere(shown)) = state_in(&menu, &new) else {
                panic!("the shortcut opens the old copy");
            };
            assert_eq!(shown.canonicalize().unwrap(), old.canonicalize().unwrap());
            create_in(&menu, &new).unwrap();
            assert_eq!(state_in(&menu, &new), Ok(StartMenu::Here));
            // Windows paths don't tell upper from lower case.
            let upper = PathBuf::from(new.to_string_lossy().to_uppercase());
            assert_eq!(state_in(&menu, &upper), Ok(StartMenu::Here));
            // One file, another path to it.
            let around = dir.join("old copy").join("..").join("cópia nova");
            assert_eq!(
                state_in(&menu, &around.join("mediaopti.exe")),
                Ok(StartMenu::Here)
            );
            // The copy it opens was deleted: still not this one.
            std::fs::remove_file(&new).unwrap();
            assert!(matches!(state_in(&menu, &old), Ok(StartMenu::Elsewhere(_))));
        });
        assert_eq!(std::fs::read_dir(&menu).unwrap().count(), 1);
    }

    #[test]
    fn a_damaged_or_blocked_shortcut_is_an_error() {
        let dir = TestDir::new("start-menu-bad");
        let exe = dir.join("mediaopti.exe");
        std::fs::write(dir.join(FILE_NAME), b"not a shortcut").unwrap();
        // The folder's name is taken by a file: nothing can be created in it.
        let taken = dir.join("taken");
        std::fs::write(&taken, b"x").unwrap();
        with_com(|| {
            assert!(state_in(&dir, &exe).is_err());
            assert!(create_in(&taken, &exe).is_err());
            // Creating it again repairs a damaged one.
            create_in(&dir, &exe).unwrap();
            assert_eq!(state_in(&dir, &exe), Ok(StartMenu::Here));
        });
    }

    #[test]
    fn paths_are_written_as_explorer_does() {
        for (from, to) in [
            (r"\\?\C:\Apps\mediaopti.exe", r"C:\Apps\mediaopti.exe"),
            (r"\\?\UNC\nas\apps\m.exe", r"\\nas\apps\m.exe"),
            (r"D:\m.exe", r"D:\m.exe"),
        ] {
            assert_eq!(plain(Path::new(from)), PathBuf::from(to));
        }
    }
}
