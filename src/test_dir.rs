//! The folder a test works in, removed when the test ends, whether it passes or fails.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// An empty folder of this test run, removed on drop. Keep it in a variable for as long as its
/// files are needed: a file still open keeps the folder there, which fails the test.
/// `MEDIAOPTI_KEEP_TEST_DIRS=1` leaves it there, to look into a failure.
pub(crate) struct TestDir(PathBuf);

impl TestDir {
    /// `mo-<name>-<process id>` in the temp folder. Tests run in parallel: the name must be
    /// the test's own.
    pub(crate) fn new(name: &str) -> Self {
        Self::new_in(&std::env::temp_dir(), name)
    }

    /// The same in another folder (a test that needs another drive).
    pub(crate) fn new_in(parent: &Path, name: &str) -> Self {
        let dir = parent.join(format!("mo-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        if std::env::var_os("MEDIAOPTI_KEEP_TEST_DIRS").is_some() {
            eprintln!("kept: {}", self.0.display());
            return;
        }
        // A program the test just ended can hold a file for a moment longer.
        let mut tries = 0;
        let error = loop {
            match std::fs::remove_dir_all(&self.0) {
                Ok(()) => return,
                Err(_) if !self.0.exists() => return,
                Err(e) if tries == 20 => break e,
                Err(_) => tries += 1,
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let message = format!("could not remove {}: {error}", self.0.display());
        // A second panic while a failing test unwinds would abort the whole run.
        assert!(std::thread::panicking(), "{message}");
        eprintln!("{message}");
    }
}

impl std::ops::Deref for TestDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

#[test]
fn a_test_folder_is_removed_even_when_the_test_fails() {
    let failed = std::panic::catch_unwind(|| {
        let dir = TestDir::new("test-dir-failing");
        let file = dir.join("sub").join("read-only.bin");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"x").unwrap();
        let mut perms = std::fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&file, perms).unwrap();
        // Carries the path out as the panic's payload.
        std::panic::panic_any(dir.to_path_buf());
    });
    let path = failed.unwrap_err().downcast::<PathBuf>().unwrap();
    if std::env::var_os("MEDIAOPTI_KEEP_TEST_DIRS").is_none() {
        assert!(!path.exists(), "{}", path.display());
    }
}

#[test]
fn a_test_folder_that_cannot_be_removed_fails_the_test() {
    use std::os::windows::fs::OpenOptionsExt;
    if std::env::var_os("MEDIAOPTI_KEEP_TEST_DIRS").is_some() {
        return; // no folder is removed at all
    }
    // The file is held (shared with nobody) while the folder's owner ends, `failing` or not.
    let end_with_an_open_file = |name: &str, failing: bool| {
        let dir = TestDir::new(name);
        let path = dir.to_path_buf();
        let held = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .share_mode(0)
            .open(dir.join("held.bin"))
            .unwrap();
        let message = std::panic::catch_unwind(move || {
            let _dir = dir;
            assert!(!failing, "the test's own failure");
        })
        .unwrap_err();
        drop(held);
        std::fs::remove_dir_all(path).unwrap();
        message
    };
    let message = end_with_an_open_file("test-dir-held", false);
    let message = message.downcast_ref::<String>().unwrap();
    assert!(message.starts_with("could not remove "), "{message}");
    // A test that already failed keeps its own message, and the run goes on.
    let message = end_with_an_open_file("test-dir-held-failing", true);
    assert_eq!(
        message.downcast_ref::<&str>(),
        Some(&"the test's own failure")
    );
}
