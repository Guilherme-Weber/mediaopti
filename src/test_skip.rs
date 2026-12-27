//! Tests that can't run on this computer fail, unless skipping them was asked for: a skipped test
//! counts as passed, so a green run would say more than was checked.

use std::ffi::OsStr;
use std::io::Write;

/// Set to `1`, the tests that need a tool that is not installed are skipped (`bin/ffmpeg.exe`,
/// the image, audio and PDF tools).
pub(crate) const TOOLS: &str = "MEDIAOPTI_SKIP_TOOLS";
/// The same for what the computer itself lacks: a second drive, a usable number of cores.
pub(crate) const MACHINE: &str = "MEDIAOPTI_SKIP_MACHINE";

/// Called through `skip_test!`, followed by a `return`. `variable` is the one that asks for it.
#[track_caller]
pub(crate) fn skip(variable: &str, why: &str) {
    let test = std::thread::current();
    let note = skip_note(
        variable,
        std::env::var_os(variable).as_deref(),
        test.name().unwrap_or("a test"),
        why,
    );
    // Straight to stderr: what `eprintln!` prints in a test that passes is never shown.
    let _ = writeln!(std::io::stderr(), "{note}");
}

/// What to say about a skipped test. Panics when the skip was not asked for.
#[track_caller]
fn skip_note(variable: &str, value: Option<&OsStr>, test: &str, why: &str) -> String {
    assert!(
        value.is_some_and(|v| v == "1"),
        "{why} ({variable}=1 skips the tests that need it)"
    );
    format!("NOT VALIDATED, skipped: {test}: {why}")
}

#[test]
fn a_test_is_skipped_only_on_request() {
    let note = |value: Option<&str>| {
        let value = value.map(OsStr::new);
        std::panic::catch_unwind(|| skip_note(TOOLS, value, "some_test", "ffmpeg not found"))
    };
    for value in [None, Some(""), Some("0")] {
        let message = *note(value).unwrap_err().downcast::<String>().unwrap();
        assert!(message.contains("ffmpeg not found"), "{message}");
        assert!(message.contains("MEDIAOPTI_SKIP_TOOLS=1"), "{message}");
    }
    assert_eq!(
        note(Some("1")).unwrap(),
        "NOT VALIDATED, skipped: some_test: ffmpeg not found"
    );
}
