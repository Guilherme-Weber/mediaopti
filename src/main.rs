// Hide the console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// `unsafe` only where Win32 is called: `system` and `taskbar`, and four single calls (each
// carries `#[expect(unsafe_code, reason = "...")]`; every block says why it is sound).
#![deny(unsafe_code)]
#![cfg_attr(
    test,
    expect(
        clippy::disallowed_methods,
        reason = "clippy.toml guards the app's own code; tests set up files freely"
    )
)]

// NVENC through ffmpeg.exe, the Recycle Bin, job objects, %APPDATA%: Windows only.
#[cfg(not(windows))]
compile_error!("mediaopti is a Windows app");

/// For a test that can't run here: fails it, unless the skip was asked for
/// ([`test_skip::skip`]). `skip_test!("ffmpeg not found")` is for a tool that is not installed,
/// `skip_test!(machine: "...")` for what the computer itself can't offer.
#[cfg(test)]
macro_rules! skip_test {
    (machine: $why:literal) => {
        crate::test_skip::skip(crate::test_skip::MACHINE, $why)
    };
    ($why:literal) => {
        crate::test_skip::skip(crate::test_skip::TOOLS, $why)
    };
}

mod app;
#[cfg(test)]
mod architecture;
mod archive;
mod args;
mod audio;
mod budget;
mod engine;
#[cfg(test)]
mod engine_tests;
mod format;
#[cfg(test)]
mod fuzz;
mod hash_cache;
mod history;
mod i18n;
mod image;
mod logfile;
mod pdf;
mod progress;
#[expect(
    unsafe_code,
    reason = "COM shell links (IShellLinkW) and the Start menu's folder"
)]
mod shortcut;
#[expect(
    unsafe_code,
    reason = "the Win32 adapter: Recycle Bin, job objects, file and volume calls"
)]
mod system;
#[expect(unsafe_code, reason = "COM taskbar progress (ITaskbarList3)")]
mod taskbar;
#[cfg(test)]
mod test_dir;
#[cfg(test)]
mod test_skip;
mod tools;
mod toolver;
mod update;
mod video_spec;

fn main() -> Result<(), slint::PlatformError> {
    let appdata =
        std::env::var_os("APPDATA").map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    let data_dir = appdata.join("mediaopti");
    let _ = std::fs::create_dir_all(&data_dir);
    logfile::install_panic_hook(data_dir.join("logs"));
    // mediaopti replaces batchviproc: carry its processed history and settings over once.
    history::import_batchviproc(&appdata.join("batchviproc"), &data_dir);
    // ...and imageopti's content history, so images it already optimized are recognised.
    history::import_imageopti(&appdata.join("imageopti"), &data_dir);

    // Two instances would append to the same history and fight over the same files.
    // Started by an update: the old version may still be closing.
    let after_update = std::env::args().any(|a| a == update::UPDATED_FLAG);
    let started = std::time::Instant::now();
    let instance = loop {
        let instance = system::SingleInstance::acquire(r"Local\mediaopti-single-instance");
        if instance.is_some()
            || !after_update
            || started.elapsed() > std::time::Duration::from_secs(30)
        {
            break instance;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    };
    let Some(_instance) = instance else {
        // Its window comes to the front instead of a message (the system box ignores the
        // app's theme); the message only when that window can't be found.
        if !system::show_running_instance() {
            #[expect(
                clippy::disallowed_types,
                reason = "a second instance whose window can't be found: there is no app window to ask in"
            )]
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Info)
                .set_title("mediaopti")
                .set_description("mediaopti is already running.")
                .show();
        }
        return Ok(());
    };

    let result = app::run(&data_dir, app::Launch::from_args(std::env::args().skip(1)));
    update::restart_if_requested();
    result
}
