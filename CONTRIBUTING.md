# Contributing

mediaopti is a personal project in a stable state: changes are mostly bug fixes and tool
updates. Bug reports are the most useful contribution; see [Reporting a problem](#reporting-a-problem).
The design is described in [How it works](docs/how-it-works.md), the decisions behind it in
[docs/adr/](docs/adr/) and the domain terms in [GLOSSARY.md](GLOSSARY.md).

## Build from source

Requirements:

- Windows 10 or 11, 64-bit (the crate refuses to build elsewhere).
- [Rust](https://rustup.rs) with the MSVC toolchain and Visual Studio C++ build tools.
  `rust-toolchain.toml` pins the version (1.100.1, with clippy and rustfmt): rustup installs
  it on the first `cargo` command. A newer Rust comes in only by an explicit change to that
  file and `rust-version` in `Cargo.toml`, after Clippy and the tests pass on it.
- [Scoop](https://scoop.sh) for the open-source media tools.
- An NVIDIA GPU with NVENC for the video tests.

```powershell
powershell -ExecutionPolicy Bypass -File scripts/fetch-ffmpeg.ps1   # pinned FFmpeg build into bin/
powershell -ExecutionPolicy Bypass -File scripts/fetch-tools.ps1    # Scoop tools, cjpegli, OptiVorbis, pingo, beeim
cargo run
```

`bin/` is not tracked. The app locates FFmpeg, cjpegli and OptiVorbis in `bin/`, and Scoop tools
on `PATH`. `scripts/build-jpegli.ps1` builds a newer cjpegli from
[google/jpegli](https://github.com/google/jpegli) using CMake and Ninja with MinGW-w64 gcc;
without it, `fetch-tools.ps1` installs the libjxl 0.11.2 build.

## Checks before a change

```powershell
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test
cargo audit
cargo llvm-cov --locked --summary-only   # coverage (82.7% of lines on 2026-12-12, with every tool)
```

The code follows rustfmt's default style (`cargo fmt` before a commit). Clippy runs with
warnings as errors. A warning is solved, not silenced: `#[allow]` is itself a warning
(`allow_attributes` in `Cargo.toml`), and the few exceptions are `#[expect(..., reason = "...")]`,
which fails once the warning it expects is gone.

A test that needs a missing tool fails, because a skipped test would be reported as passed.
`MEDIAOPTI_SKIP_TOOLS=1` skips the tests whose tool is not installed, and
`MEDIAOPTI_SKIP_MACHINE=1` the ones that need what the computer lacks (a second drive); each
skipped test says `NOT VALIDATED` in the output. `scripts/release.ps1` refuses to run with either.

A test works in a `test_dir::TestDir`, a temp folder that is removed however the test ends
(`src/architecture.rs` refuses one made by hand). A folder that can't be removed, because a file
in it is still open, fails the test. `MEDIAOPTI_KEEP_TEST_DIRS=1` keeps the folders, to look into
a failure.

CI runs the formatting check, Clippy, `cargo audit`, the tests that need no tools
(`MEDIAOPTI_SKIP_TOOLS=1`) and a coverage summary (no
fixed target: a drop in a module a change touches is a reason to look at it) on every push, and rejects text files containing
control characters.

Enable the versioned Git hook once per clone:

```powershell
git config core.hooksPath .githooks
```

`.githooks/pre-commit` refuses a commit whose staged text files hold control characters (other
than tab and line ends): that is what a backslash in a Windows path becomes when an edit goes
through a shell or a string escape (`C:\temp` turns into a tab). CI runs the same check for
clones without the hook.

`cargo audit` is strict (`.cargo/audit.toml`): yanked, unmaintained and unsound crates fail like
vulnerabilities. An accepted advisory is listed there by ID with the reason; today these are
unmaintained crates reached only through Slint or through winit's Linux-only dependencies.
CI also runs the audit daily, so a new advisory shows up without a push.

Dependencies have a 7-day cooldown (`.cargo/config.toml`, `global-min-publish-age`): `cargo
update` skips versions published less than a week ago. Update package by package
(`cargo update -p <crate>`) and read the `Cargo.lock` diff: a full `cargo update` downgrades
entries newer than the window, or fails while `Cargo.toml` itself requires one.

`clippy.toml` disallows calls that can lose a user's file or upset the GPU when made from the
wrong place: bare process spawns (tools go through `tools::run`, ffmpeg through
`engine::ffmpeg`), `Child::kill` (an NVENC encode is asked to quit, never killed),
`fs::remove_file`, `remove_dir_all`, `rename` and `copy` (user files change only through
`engine::replace` and fresh temp names), and system message boxes. A site that needs one says
why with `#[expect(clippy::disallowed_methods, reason = "...")]` at the narrowest scope; tests
are exempt. `src/architecture.rs` checks the rest: temp names follow the
`<stem>.mediaopti.w<n>` / `.i<n>` format the cleanup recognises, and every exception carries a
reason.

`unsafe` is denied crate-wide (`#![deny(unsafe_code)]` in `main.rs`): only the Win32 adapters
(`system`, `taskbar`) and four single-call functions carry `#[expect(unsafe_code, reason = "...")]`,
and Clippy's `undocumented_unsafe_blocks` requires a `// SAFETY:` comment on every block.

The end-to-end tests live in `src/engine_tests/`, grouped by area:

| File | Covers |
|---|---|
| `batch.rs` | Whole runs: every file kind, queue stages, dropped files, multiple folders |
| `control.rs` | Pause and Stop lifecycle; NVENC encoders asked to quit instead of killed |
| `video.rs` | Preserved tracks, tags, chapters, HDR metadata, quality retries, unfinished probes |
| `gif.rs` | Animated GIFs as video and static/small GIFs as pictures |
| `cpu.rs` | Pictures, audio, and documents; quality floors; conversions; name clashes |
| `safety.rs` | Backup folders, long paths, per-job panic isolation |
| `real.rs` | Opt-in runs on real files (see below) |

Pure logic (formatting, version order, history flags, temp names, the replacement journal) also
has property tests: `mod properties` next to the unit tests, with
[proptest](https://docs.rs/proptest). They run with the rest; for a longer pass:

```powershell
$env:PROPTEST_CASES = 5000; cargo test properties
```

A failing case is saved under `proptest-regressions/` (committed): it runs first from then on.

The parsers of external data (picture and audio headers, ffmpeg, 7-Zip and VMAF output, the
history and journal files, GitHub's release answer) are fuzzed by an in-tree harness,
`src/fuzz.rs` ([ADR 0009](docs/adr/0009-in-tree-fuzz-harness.md)): `fuzz_*` tests next to each
parser, 20 thousand iterations each in every `cargo test`, 2 million weekly in CI. A long run:

```powershell
$env:MEDIAOPTI_FUZZ_ITERS = 2000000; cargo test --profile fuzz fuzz_
```

A failure prints `MEDIAOPTI_FUZZ_SEED` and the input in hex; set the seed to reproduce it, then
turn the input into a unit test next to the parser. A new parser of outside data gets a target.

Opt-in tests are marked `#[ignore]` and read their input from environment variables:

```powershell
cargo test recycles -- --ignored                                    # moves a temp file to the Recycle Bin
$env:MEDIAOPTI_BENCH_DIR = 'D:\bench'; cargo test --release bench_folder -- --ignored --nocapture
$env:MEDIAOPTI_REAL_DIR = 'D:\copies'; $env:MEDIAOPTI_REAL_DATA = 'D:\history'
cargo test --release real_folder_run -- --ignored --nocapture
```

Run them on copies of files, never on originals. [Benchmarks](docs/benchmarks.md) describes the
benchmark corpus and how to reproduce its numbers.

`scripts/regression.ps1` compares the current tree with a published version on real files. It
builds the tag (in a temporary git worktree) and the current tree, runs `real_folder_run` with
each on its own copy of a sample folder, and compares every resulting file by SHA-256 (PDFs
may differ only in the `/ID` qpdf writes) plus the run summaries:

```powershell
pwsh -File scripts/regression.ps1 -Baseline v3.6.3 -Sample D:\sample -Work D:\regression
```

`-Sample` is never modified; `-Work` is emptied first, except the two build folders it keeps
for incremental builds. The report is `-Work\regression-report.txt`; the exit code is 0 when
everything matches, 1 on a difference, 2 on a setup error. Run it before every release and
explain any difference in the release notes.

## Rules a change must keep

These protect user files; [How it works](docs/how-it-works.md) explains each one.

- A file is replaced only after the result is verified: identical pixels or audio for
  lossless steps, the quality floor for lossy ones. A tool's exit code is not enough.
- Temporary files use the names `is_orphan_temp` recognizes (`x.mediaopti.w<n>.<ext>`,
  `x.mediaopti.i<n>.<ext>`); any other name is either left behind or, worse, could match a
  user's file during cleanup.
- An existing file name is never overwritten, and the new version is never deleted once the
  original has been set aside.
- Anything new that runs in parallel needs a memory admission check: running out of commit
  memory ends the whole process.
- External tools run through `tools::run` so Stop, Pause, and timeouts apply consistently.

## Translations

The window speaks English and Brazilian Portuguese. Every translation lives in one file,
`translations/pt_BR/LC_MESSAGES/mediaopti.po`: Slint bundles it into the exe for the `.slint`
texts, and `src/i18n.rs` reads the same file for the texts the Rust side shows.

- A visible text in a `.slint` file is written `@tr("...")`; one set from Rust goes through
  `i18n::tr("...")`, or `i18n::trf("... {} ...", &[&value])` when it carries values.
- Its translation is an entry without context in the `.po` file. The test
  `every_marked_text_is_translated` fails when one is missing.
- Activity-log lines are translated only for display, from entries with `msgctxt "log"`: `{}`
  is copied, `{t}` is translated again (a reason after "Failed on x:"). The log files stay in
  English. `MEDIAOPTI_I18N_SAMPLE=<log> cargo test log_sample -- --ignored --nocapture` lists
  the lines of a real log that are left in English.

## Changelog

A change a user can notice gets an entry under `[Unreleased]` in `CHANGELOG.md` and, in
Portuguese, under `[Não lançado]` in `CHANGELOG.pt-BR.md`, in the same commit. Both follow
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) (Added, Changed, Fixed, Removed,
Security) and are written for users, not for developers. A release turns both headings into
`[x.y.z] - YYYY-MM-DD`.

The same goes for the user guide: a change to `docs/user-guide.md` updates its Portuguese
version, `docs/pt-BR/user-guide.md`, in the same commit. The rest of `docs/` is in English only.

## Releases

Before a release, run `scripts/regression.ps1` against the previous tag (see above).
Releases are built by `.github/workflows/release.yml` from the tag, with the ffmpeg and tools
of the pinned tools bundle (`tools-bundle.json`; why:
[ADR 0010](docs/adr/0010-release-built-from-tag.md)). After updating a tool and testing it,
publish a new bundle with `pwsh -File scripts/tools-bundle.ps1 -Publish` (a `tools-<date>`
prerelease) and commit `tools-bundle.json` through a pull request.

`scripts/release.ps1 -Version X.Y.Z -Notes notes.md` checks the working tree and tool versions,
checks that the tools here are the files of the pinned bundle, runs Clippy, runs every test (it
refuses `MEDIAOPTI_SKIP_*`), runs `cargo audit`, packages a local zip with the bundle, and stops
for inspection. Move `[Unreleased]` to `[X.Y.Z] - date` in both changelogs first (left
uncommitted: they go into the release commit). Passing `-Publish` also commits
`chore(release): X.Y.Z` on a `release/X.Y.Z` branch, opens a pull request, waits for CI and
merges it (`main` takes changes only through a pull request with the `check` job green), then
pushes the annotated tag `vX.Y.Z` on the merge commit. `release.yml` builds and attests the zip
and creates a draft; the script waits for it, checks the draft's `.sha256`, its attestation and
its files against the local zip, sets the notes, keeps the `.pdb` in `dist\symbols` and
publishes the release.

If the script stops after the release commit for a passing reason (GitHub unreachable, a CI job
that only needs a rerun), run the same command plus `-Resume`: it goes on from where it stopped,
with the commit and the local zip that were checked (recorded in `dist\release-X.Y.Z.json`),
without repeating the checks or anything already done on GitHub. If the release commit itself
needs a change before the tag, start over: close the pull request, delete the release branch
(here and on GitHub) and the `.json`. Release tags `v*` cannot be moved or deleted: if what was
tagged is wrong, fix it and release the next patch version.

The release asset must keep the `mediaopti-<version>-win64.zip` name so the updater finds it. Never bundle pingo or beeim;
their licence forbids redistribution.

## Reporting a problem

Open an [issue](https://github.com/Guilherme-Weber/mediaopti/issues) with the mediaopti
version (on the **About** page) and the failure lines from the log. To collect them:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/log-summary.ps1 -Failures
```

Known causes are listed in [Known failures](docs/known-failures.md). Security problems go
through [SECURITY.md](SECURITY.md) instead.
