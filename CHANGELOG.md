# Changelog

Notable changes to mediaopti, newest first. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the versions
[Semantic Versioning](https://semver.org/spec/v2.0.0.html): a patch fixes or updates tools and
dependencies, a minor version adds features, a major one breaks settings or usage. Versions
before 3.1.0 are described in their
[GitHub releases](https://github.com/Guilherme-Weber/mediaopti/releases). Em português:
[CHANGELOG.pt-BR.md](CHANGELOG.pt-BR.md).

## [Unreleased]

## [3.9.0] - 2026-12-27

### Added

- **Start menu shortcut:** About > Shortcut can add mediaopti to the Start menu, and says when the
  shortcut there opens another copy.

### Changed

- **Dependencies:** `zip` 9.10, `tokio` 1.54.2, `walkdir` 3.1.1 and the indirect ones to their
  latest compatible versions at least 7 days old. `field-offset` 0.3.8 (used by Slint) was taken
  on its release day, because the author withdrew the earlier versions over a memory-safety flaw.
  No change in what is written.

### Fixed

- **Tool versions in a narrow window:** the list in About > Tools cut some of them ("4..." for
  4.1.5). It now uses one column when two don't fit.
- **GitHub's limit when checking for updates:** GitHub answers 60 requests an hour per network
  without a sign-in. About showed "curl: (22) ... error: 403"; it now names the limit and says
  from what time to try again.

## [3.8.0] - 2026-12-22

### Added

- **Images at the same time:** Settings > Images sets how many images run at once, up to 200
  (automatic, every core but one, by default). It is an upper limit: beyond the automatic count
  an image starts only when free memory covers it and every image already running.
- **Scan steps:** after listing the folders, a scan now says what it is still doing (checking
  which GIFs and WebPs are animated, comparing with the history, comparing files by content),
  with a count and a progress bar. It used to stand still at the total number of files.

### Changed

- **Faster scans of big libraries:** a scan opens a GIF or WebP only when being animated decides
  what happens to it. On a library with 67,700 of them, only 3,200 are still opened (on a hard
  disk, each one is a seek).
- **Files compared by content are read once:** every scan read whole the files that have the size
  of a processed one (about 4,400 in a big library, 60 to 100 seconds on a hard disk). Their
  hashes are now kept in `content-hashes.tsv`, in the data folder, and used while a file's size
  and date stay the same.
- **Faster lossy PNGs at the 85 and 80 quality levels:** the search no longer tries the low
  qualities at which beeim gives the same file again and again, and starts with the lowest one
  that differs, which often settles it. On 389 pictures, 885 s became 524 s at 80 and 838 s
  became 516 s at 85, with the same files as a result.
- **Tools:** qpdf 12.4.4, which fixes security vulnerabilities.

### Fixed

- **Cancel during a scan:** it was ignored while files were being compared by content.
- **Same content is decided by the content:** two files from which nothing could be decoded
  (a damaged picture, PDF page or audio track) compared as equal, and a CBR compared with an
  existing CBZ by checksum only, without the files of a folder that could not be listed. They
  now count as different unless their content was read and matches.
- **Errors that were not shown:** a history, settings, journal or backup folder list that can't be
  read or saved is now named in the activity log, instead of being taken as empty or as saved. A
  tool whose output was cut by a read error is a failure of the tool.
- **Untranslated texts:** the warning about processing a whole drive and two progress
  texts appeared in English in the Brazilian Portuguese interface.

## [3.7.1] - 2026-12-13

### Fixed

- **Long checkbox labels:** a label wider than its column (the WAV to FLAC conversion in
  Settings > Files) ran into the column next to it; it now wraps onto a second line.

## [3.7.0] - 2026-12-13

### Added

- **Recycle Bin check:** with originals going to the Recycle Bin, Start compares each drive's
  Recycle Bin (its maximum size minus what it holds) with the files queued on that drive, and
  the activity log warns when the run may overflow it (Windows then deletes its oldest items
  for good, silently) or when the drive's Recycle Bin is turned off.
- **RAR to 7z (opt-in):** Settings > Conversions > RAR → 7z repacks a RAR as a 7z (LZMA2,
  maximum effort) when smaller, after checking every file's size and CRC. RARs with a recovery
  record, a comment, links, NTFS streams or several volumes, and encrypted ones, are left alone.

### Changed

- **Releases built by GitHub Actions:** the release zip is now built from the tagged commit by
  a public workflow, with the same ffmpeg and tools the tests ran with (checked by SHA-256),
  and comes with a `.sha256` file and a provenance attestation: `gh attestation verify
  mediaopti-<version>-win64.zip --repo Guilherme-Weber/mediaopti`.

### Fixed

- **Sizes at a unit's end:** a size just under 1 MB showed as "1023 KB" and one just under
  1 GB as "1024.0 MB" (in the file list, the space saved and the activity log's "Saved"
  lines). The unit now follows the rounded value: both show as "1.0 MB" and "1.0 GB".
- **Video timing check:** a stream number read from ffmpeg's packet listing sized a table,
  so an absurd number in that listing could make the app ask for terabytes of memory and
  close. Streams are now looked up by number. ffmpeg itself never printed such a number.

## [3.6.3] - 2026-12-10

### Fixed

- **VMAF of AVI, Ogg and MPEG-2 sources:** the quality retry's measurement paired frames by
  timestamp, which put these sources one or more frames apart and scored good encodes as low as
  27, so their stronger retries were turned down. Each measured window now pairs its frames the
  way the pictures match best (timestamps or position, chosen by PSNR on a small copy).
  MP4 and MKV sources measure as before.

### Changed

- **Benchmarks:** `docs/benchmarks.md` now uses a 324-file public corpus from nine sources
  (camera photos, Wikimedia Commons, NASA and Internet Archive videos, Blender films, GIFs,
  FLAC/WAV, arXiv and scanned PDFs), listed with URLs and SHA-256 in
  `docs/benchmark-corpus.tsv`.
- **Code rules checked by the build:** `clippy.toml` refuses bare process spawns, killing a
  child outright, direct file removal, rename and copy, and system message boxes outside the
  sanctioned places, each of which states why (`src/architecture.rs`).

## [3.6.2] - 2026-12-10

### Security

- **`serde_json` 1.0.157:** fixes RUSTSEC-2026-0649, RUSTSEC-2026-0650 (stack overflow on
  untrusted input, such as the release information the updater reads) and RUSTSEC-2026-0659.
  `serde` 1.0.229 and `pin-project-lite` 0.2.17, both yanked, are replaced.

### Changed

- **Dependencies:** Slint 1.19.1, `zip` 9.9, `windows`/`windows-sys` 0.101, `sha2` and
  `blake2` 0.11, `walkdir` 3, and the compatible updates of every other crate. The history
  keys are unchanged (pinned SHA-256 and BLAKE2b-128 values in the tests).
- **Tools:** qpdf 12.4.3. Built and checked with Rust 1.100.1.
- **No change in results:** a run of v3.6.1 and of 3.6.2 on the same 95 files (pictures,
  phone photos, GIFs, FLAC, MP3, PDFs, videos) gave byte-identical outputs; PDFs differ only
  in the second half of their `/ID`, which qpdf renews on every write.

## [3.6.1] - 2026-12-04

### Changed

- **Localized ETA and decimal formatting:** remaining-time estimates (`about a minute`,
  `about {} min`, `about {} h {} min`, `about {} days {} h`) and numeric displays (`x` speed,
  `GB VRAM`, worker speed, `files/min`) now follow the active interface language (comma
  decimals and Portuguese strings in `pt-BR`) through centralized helpers in `src/i18n.rs`.
- **Deepened module boundaries and testability:**
  - Extracted standalone external tool execution (`src/tools.rs`), pure video stream/plan/FFmpeg
    argument logic (`src/video_spec.rs`), typed `VideoEncoder` (`src/args.rs`), and a Slint-free
    UI presentation layer (`src/app/presenter.rs`, `SettingsStore` + `AdvancedPrefs` in
    `src/app/prefs.rs`, Inbox-routed About workflows in `src/app/controller.rs`).
  - Moved VRAM and VMAF retry memory admission into `ResourceBudget`, encapsulated replacement
    journal state in `CommitJournal`, replaced global test/cancellation hooks (`JOB_TOKEN`,
    `PROBE_FAILS_ON`, `PANIC_ON`, `LOSSLESS_ONLY_ON`) with explicit cancellation tokens and
    injectable `VideoRunner` / `CpuRunner` seams, and removed wildcard imports across
    `src/engine/`.
  - Added fast in-process unit test suites covering video planning/pipelines, CPU orchestration,
    commit journal/replacement edge cases, settings persistence, localization formatting, and UI
    presentation state (205 tests).

## [3.6.0] - 2026-12-02

### Added

- **Brazilian Portuguese interface:** **Settings > Language** switches the window between
  English and Portuguese at once. A first start follows the language Windows shows. The
  activity log in the window is translated too; the log files on disk stay in English.
  Numbers follow the language (12.343 and 45,2 MB in Portuguese).
- **Documentation:** English and Brazilian Portuguese READMEs (`README.md`,
  `README.pt-BR.md`), contributing guide, security policy, user guide, format reference,
  architecture overview, benchmarks against pingo and FileOptimizer on a public corpus, and
  eight decision records.

### Changed

- **Samsung photos with a metadata trailer are optimized:** a Samsung "SEF" trailer after the
  picture that holds only metadata (98 bytes of capture time on Samsung phone photos) no longer
  makes the photo skip. The picture is optimized and the trailer put back byte for byte.
  Motion photos (a video in the trailer), gain maps and second pictures still keep the file
  as it is. On 8 real Samsung phone photos: 7.2% smaller, pixels, EXIF and trailer identical.
- **New app icon** (window, taskbar, Explorer and About page).
- **A whole drive is never processed unasked:** `--start` no longer starts a run when the
  folder is the root of a drive (the folder is loaded and the log says why), and **Start**
  asks for confirmation in that case.

## [3.5.2] - 2026-11-24

### Fixed

- **Animated GIF/WebP VFR timing:** animated picture encodes now pass
  `-fps_mode passthrough -enc_time_base demux` across NVENC, `libx264` and `CpuFallback` so
  variable per-frame delays and exact frame counts survive MP4 muxing instead of being
  quantized or dropped to a fixed rate (fixes VFR animated `.webp` stickers).
- **Inaccurate legacy header durations (`.xmv`):** when the header `Duration` check flags a
  shorter output, mediaopti now verifies the real packet span across both video and audio
  streams (`-map 0:v:0 -map 0:a? -c copy -f framemd5 -`) before rejecting the encode,
  allowing Xbox `.xmv` files with overstated header durations to succeed while still catching
  real video or audio truncations.
- **WebP timing error label:** `timing_mismatch` now names `WebP` instead of `GIF` when
  reporting an animated WebP mismatch.

## [3.5.1] - 2026-11-24

### Fixed

- **Tool-failure counter bounds:** `RunStats::tools_failing` now sizes its array from
  `Kind::COUNT` (all 16 formats, including `.opus` and `.zip`) instead of a hardcoded
  `[usize; 14]`, preventing an out-of-bounds panic when recording failures on the newer kinds.
- **Hard-linked duplicate safety & concurrent-edit guard:** unified candidate replacement
  (`engine/replace.rs`) preserves both files when an existing same-content duplicate is a
  hard link larger than the candidate, and re-checks the source file's `file_state` after
  slow `same_content`/`same_video` verification before deleting or replacing it.
- **Redundant video duration probe:** `same_video` now reuses the already-probed duration
  instead of spawning an extra `ffmpeg` pass.

### Changed

- **Unified format registry (`src/format.rs`):** consolidated `Kind`, format specs, video and
  remux extensions, conversion gates, quality floors, lossy tool ordering and in-place rules
  into a single module.
- **Self-contained history & direct options:** `History` now uses typed `Pass` / `QualityFloor`
  with identical `processedFiles.txt` and `processed-content.tsv` formats (breaking the
  `history -> image` cycle), and `RawOptions` was replaced by `Options::validated()` and
  `Prefs::to_options()` with no `ui-settings.json` schema changes.
- **Instance-scoped `ResourceBudget` & `WorkQueue`:** replaced global memory/disk/gate statics
  (`PROMISED`, `BIG_LOSSY`, `RESERVED`) with an instance-scoped `ResourceBudget` backed by an
  injectable `SystemProbe` (`OsProbe` / `FakeProbe`), shared `Slots`/`SlotGuard` across
  archives and PDFs, and encapsulated scheduling state in `WorkQueue`.
- **Video pipeline boundaries:** extracted `EncodePlan` out of `Options`, unified all video
  exit paths through `VideoResult` + `finish_video`, and added a 5-method `VideoRunner` seam
  for fast in-process video pipeline tests.

## [3.5.0] - 2026-11-24

### Added

- **Legacy & game videos:** `.bik` (Bink 1), `.xmv` (Xbox Media Video), `.ogv` (Ogg Theora),
  `.asf` and `.pss` are now supported in the video pipeline (AV1 NVENC + VMAF >= 93). Bink
  audio tracks (`binkaudio_dct`/`binkaudio_rdft`, non-copyable in MP4/MKV) transcode directly
  to AAC (96 kb/s per channel) in `.mp4`, preserving all audio tracks; `.xmv` PCM audio
  converts losslessly to FLAC in `.mkv` with bit-exact verification.
- **Animated WebP to AV1 video:** animated `.webp` files (detected via streaming RIFF/WEBP
  `VP8X` + `ANMF` header parsing) convert to `.mp4` with decoded `framecrc` frame-count and
  duration verification, matching animated GIF safety; static `.webp` files are left untouched.
- **Opus cover art optimization:** `.opus` files carrying `METADATA_BLOCK_PICTURE` cover art
  optimize their embedded PNG/JPEG pictures using the active Images quality level (93/85/80),
  copying all Ogg audio pages verbatim and verifying decoded audio via `audio_hash`.
- **Maximum-effort lossless `.zip` recompression:** plain `.zip` archives are recompressed
  losslessly with `ect -9 --mt-deflate -zip` in the Documents stage and verified by
  decompressing every entry through its CRC-32 (skipping encrypted, signed or non-Deflate
  archives).
- **XMP bloat scanner script:** added `scripts/find-xmp-bloat.ps1` (read-only by default, with
  optional `-OutCsv`, `-FromCsv` and verified byte-for-byte `-Fix`) to find and clean PNGs
  bloated by Adobe Photoshop's `DocumentAncestors` XMP bug.

### Fixed

- **False "not enough memory" on PNGs with >8 MB XMP:** `ran_out_of_memory` now ignores
  non-fatal `libpng warning:` lines (such as `libpng warning: iTXt: out of memory` when a
  Photoshop `iTXt` chunk exceeds libpng's 8 MB `PNG_USER_CHUNK_MALLOC_MAX` cap) when the tool
  exits cleanly (`success == true`), while still catching real `libpng error:` and ffmpeg OOMs.
- **`scripts/log-summary.ps1 -Failures`:** now reads `failures.log` directly even when
  `mediaopti*.log` has rotated past the last `Starting ...` line.

## [3.4.0] - 2026-11-24

Major throughput and memory-safety overhaul for images, documents and large libraries, plus
diagnostic and reliability fixes.

### Added

- **Durable failure log:** every failed file is also appended to `%APPDATA%/mediaopti/logs/failures.log`
  (never rotated away); `scripts/log-summary.ps1 -Failures` summarises it by cause.
- **Bytes in size readouts:** saved sizes in the log and file/saved sizes in the UI now scale
  down to bytes (`B`) below 1 KB instead of rounding tiny savings up to `1 KB`.

### Changed

- **Faster, memory-budgeted image parallelism:** replaced the single global `BIG_LOSSY` mutex
  with a FIFO memory-budgeted gate (`BigLossyGate`) and a double-ended image queue that pairs
  at most three heavy (`>= 4 MiB`) images with light images across the remaining CPU slots.
  Scope-limited `oxipng` memory promises to `png_chain`, allowed `methods_at_once` to step down
  `n..=2`, shared the best-size limit across sibling lossy methods, and cached the decoded
  reference PNG per `ssimulacra2` search.
- **Lossy-first PNG fast path & streaming verification:** static PNGs in lossy mode run the
  lossy search before the lossless chain (skipping redundant lossless passes when lossy wins).
  Static non-interlaced PNGs are verified row-by-row in Rust (`png` crate, ~64 KiB RAM, no
  `ffmpeg` spawn, including masked alpha without a global lock); probe-guided quality search
  cuts unnecessary `ssimulacra2` evaluations and cleans temp candidates immediately.
- **Multi-threaded document & PDF optimization:** `archive::optimize_pages`, `pdf::optimize_images`
  and `pdf::pages_look_same` borrow idle CPU slots to process pages and embedded images in
  parallel while respecting memory limits.
- **Lower I/O and memory overhead across the pipeline:** streaming PNG/JPEG/GIF trailing-data
  and JPEG segment inspection (no full-file RAM reads), in-place fast path for short ASCII
  pictures, lazy GIF animation check when Videos is off, streaming history load, single
  `ffmpeg -i` probe per video, no double BLAKE2b hash after replace, and no double FLAC
  decode/encode.
- **Clearer UI progress & controls:** the `CPU jobs` tile explains when slots are paused for
  memory or bounded by documents, the rate shows rolling 5-minute `files/min`, `Stop` cancels
  in-progress folder scans cleanly, and the `Forget history` dialog clarifies that files already
  compressed lossily would be compressed again.
- **Bundled FFmpeg updated to 9.1** (`scripts/fetch-ffmpeg.ps1`) and `url` updated to `2.5.9`
  (fixes `RUSTSEC-2026-0592`).

### Fixed

- **Child process handling & shutdown:** `tools::run` no longer captures unused stdout/stderr
  pipes and waits properly on Windows (`WaitForSingleObject`); `shutdown` waits for active
  image workers to finish cleanly; watchdog extends to 180 s at `>= 99%` progress.
- **Safety & edge cases:** preserved pending replace journals on unplugged drives, checked
  sRGB `iCCP` chunks on PNGs, skipped non-UTF-8 and unsupported-compression (LZMA/Deflate64)
  CBZ entries cleanly instead of failing them, fixed lazy O(1) file index lookups, and fixed
  `scripts/log-summary.ps1` `-Failures` switch collision.

## [3.3.2] - 2026-11-20

### Changed

- A file made smaller by a lossy pass says the quality it was measured at, instead of
  "visually lossless": "Saved 1.2 MB (41%) from photo.png (lossy, SSIMULACRA2 84.6)". For a
  comic or a song's cover art it is the lowest score among its pictures; for a PDF, its
  lowest-scoring page.

## [3.3.1] - 2026-11-20

### Changed

- Cover art in FLAC, MP3 and other lossless audio follows the Images quality level (it
  stayed at 93), also while Images is switched off; with Images at lossless only, covers
  stay at 93. Lowering the level checks the audio files once more for smaller covers; the
  sound itself never changes. PDF pictures still stay at 93.

## [3.3.0] - 2026-11-20

### Added

- Pictures have two smaller quality levels besides visually lossless (SSIMULACRA2 ≥ 93):
  "High quality" (≥ 85) and "Smallest" (≥ 80, about what Pinga's lossy mode gives, with
  slight banding seen up close). On five big PNGs, 93 found no lossy version at all (even
  pingo's quality 100 scored 86-89), while Pinga's output scored 81-83 at ~25% of the size.
  Comics follow the setting; cover art and PDF pictures stay at 93. A picture done at a
  higher level is done again at a lower one (moved or renamed too); one done at a lower
  level is not redone. At 85 and 80, JPEGs saved below quality 90 are searched too. On the
  same five PNGs: 33% of the size at 85 (scores 85.4-86.2), 25% at 80 (80.3-81.0; Pinga's
  output was 28%).

### Changed

- Pictures keep the CPU busy: their tools (oxipng, ECT) run on every thread, at
  below-normal priority, with the same results as on one, and their lossy methods search
  side by side, as far as the free memory allows (what each picture takes beyond one thread
  is set aside, so pictures starting together don't all count on the same memory). Five
  big PNGs: 733 s before, 551 s now, the same bytes.
- Audio, documents and pictures use every core but one (it was two); their tools still run
  at below-normal priority, so the desktop and games come first.
- "Forget history" asks in the app's own dialog, which says what it really does (every file
  is processed again; pictures already made smaller would be compressed again), and
  starting the app a second time brings its window to the front instead of a message box.

## [3.2.1] - 2026-11-19

Fixes from a long real run (14 failures, 13 of them false) and from a review of the whole
program. Verification is unchanged; checked on 90 real files and the failed GIF and WMV of
that run (0 failures, moved and renamed files recognised by content).

### Fixed

- Animated GIFs exported with XMP data after their last frame (Photoshop, After Effects) are
  made into videos again: the check took that data for a frame the video had lost and kept
  the GIF. Frames are now counted by decoding the GIF.
- WMV files whose new version is MKV no longer fail with "lost its tags": Matroska writes a
  tag name's spaces as underscores ("VBR Peak" as VBR_PEAK), and that counted as a lost tag.
- Pausing while two videos of the same name in one folder (`clip.avi`, `clip.mkv`) were in
  the quality retry could put one video in the other's place on Resume: their parked files
  shared a name. Each job now parks under its own names.
- A video with a second video track (a dashcam's rear camera, a screen recording's webcam)
  is left as it is: only the first track was re-encoded and the others were lost.
- Lossless audio (FLAC, ALAC, TrueHD, DTS-HD MA, PCM) is never re-encoded to AAC when the
  first encode fails; the CPU fallback copies it.
- CMYK/YCCK JPEGs, alone or inside PDFs, get the lossless pass only: re-encoded, they came
  back as RGB with the CMYK colour profile still attached.
- A video another program had open while it was looked at is tried again next run instead
  of being encoded as if it had no other tracks; the same when an HDR video's first frame
  can't be read.
- Pause or Stop during a quality measurement waits for the measuring ffmpeg to end, so its
  encode can be parked or removed ("os error 32" left temporary files behind).
- Camera MOVs with PCM audio and a timecode track no longer fail with "lost its timecode
  track": their MKV keeps the timecode as a tag.
- EPUB, CBZ and Office files whose folder entries were written compressed (Java, Python)
  keep their optimized pictures: the check expected the folders compressed in the new file.
- A missing tool (flac, OptiVorbis, qpdf, 7-Zip, gifsicle, oxipng, jpegtran) no longer marks
  its files as done: they are left for the next run. Without pingo/beeim or ssimulacra2,
  pictures get the lossless pass and are noted as lossless, so they are searched later.
- "Remove metadata" removes the padding of FLAC files without cover art too.
- Big GIFs optimized before as images (imageopti's history) are made into videos; a big GIF
  that went through the video attempt and the GIF optimizer, then moved or renamed, is
  recognised for both and not optimized again.
- A stripped pass on content already known from a plain pass is noted durably at once.
- Scans skip the folders Windows keeps for itself (hidden and system: `$RECYCLE.BIN`,
  `System Volume Information`) and every backup folder used before, even once the option is
  back to the Recycle Bin.
- A huge picture inside a comic or PDF searches lossily alone and only with its memory free,
  like a picture on its own.
- CPU jobs waking together no longer all start on the same free memory: each one let in a
  moment ago raises what the next one needs.
- A big GIF's GIF pass stops on Pause like other CPU work (it waits in the queue, its video
  is not redone) and notes its content before the original is set aside.
- A copy of the same video or picture is never replaced when it is a hard link, and a video
  that changed while it was encoded is never dropped as a duplicate.
- Switching to visually lossless (or redoing stripped files) no longer reads the whole
  library by content during the scan: only files whose size had the wanted pass are hashed,
  and types switched off are not.

### Changed

- Every failed file is logged as "Failed on <file>: <reason>" and shows in red in the
  activity log (video failures had other wordings and weren't red). A file ffmpeg can't decode
  says why, in ffmpeg's words (e.g. "[indeo5] Corrupted tile data encountered!"); a temporary
  file still open when it was to be removed says that the next scan removes it.
- `scripts/log-summary.ps1`: the last run's outcome and its failures grouped by cause;
  `docs/known-failures.md` lists the causes found so far.
- The dependency audit (`cargo audit`) runs in CI and in `release.ps1`.
- The engine's end-to-end tests are split by area in `src/engine_tests/`.

## [3.2.0] - 2026-11-19

A release of the window only: what is processed, how it is verified and the results are the
same as in 3.1.0. Built with Rust 1.100.

### Changed

- The window uses one accent colour everywhere: primary buttons and switches are drawn in the
  app's cyan instead of following the Windows accent colour.
- Queue while running: the figures are tiles like the waiting-files tiles; thousands are
  grouped; after the videos, Speed shows files per minute and the GPU tile becomes CPU jobs;
  Failed turns red when a file fails.
- The folder card puts the counts and the history in a footer under the folder and its
  buttons; Change folders is hidden during a batch.
- Files being worked on show the file name first, then its last two folders, with the step,
  time and bar in fixed columns (the names no longer move as the time ticks); one column in a
  narrow window, and each column reads top to bottom.
- The activity log keeps the time in its own column (wrapped lines stay indented), shows
  savings brighter, "kept" lines dimmer and failures in red.
- Progress: a finished type turns green and a line separates the files from the types.
- Advanced options use the same card headers as Settings; About lists the tools in two
  columns; a disabled checkbox looks dimmer than an enabled one; the empty queue's drop zone
  also opens the folder picker when clicked.

## [3.1.0] - 2026-11-18

A release focused on safety and robustness, after an audit of the whole program.

Measured against 3.0.12 on the same machine: the release test corpus (38 files of every kind)
and an 87-minute 1080p AV1 video give byte-identical results in the same time (872 s vs 877 s;
4,082 s vs 4,104 s), with the same memory peak when there is room for it. A queue of a million
files is shown in 2 ms instead of 158 ms and takes 7 bytes per file instead of 129. The
executable grows from 15.1 MB to 19.8 MB (unwinding, which lets an error stay with one file).

### Added

- A replacement journal: before an original is set aside, a line is written to disk. A
  replacement interrupted by a crash or power loss is completed or undone at the next scan.
- Files under paths longer than 260 characters are processed.
- The new version keeps the original's alternate data streams (for example the
  "downloaded from the internet" mark).
- Crash reports can be traced to a file and line by the developer (symbols are kept with each
  release build, not shipped).
- **About > Tools** says when a tool runs through a Scoop shim with arguments.

### Changed

- A program error while processing one file fails only that file; the batch goes on.
- A tool that cannot start or times out no longer marks the file as broken: the file is tried
  again in the next run. After 20 such failures in a row for one kind of file (PDFs when qpdf
  is missing, for example), the remaining files of that kind wait for the next run; the
  others go on.
- The lossy search of a very large picture runs only when its memory is free; otherwise the
  picture gets the lossless pass only.
- Videos reserve twice their size on their drive, shared with the other jobs.
- A video may now be up to 1 second shorter than its original; 1% is allowed only for formats
  whose length is an estimate (MPEG-TS, MPEG-PS, AVI, FLV, ASF).
- The end-of-batch report tells kept, skipped, empty and cut-off files apart.
- Large queues use much less memory, and Stop, Pause, Clear queue and Forget history no longer
  freeze the window while the engine is busy.
- Closing the window during a batch keeps it open ("Stopping…") until every job has ended.
- One unreadable field in the settings file no longer resets every setting.
- cjpegli rebuilt from google/jpegli `1d0b3565` (a hardening fix in its encoder): byte-identical
  output to the previous build on 172 encodes.

### Fixed

- A new version is only ever renamed into place, and the original is kept when the new version
  is missing.
- A backup never overwrites another backup.
- Two files with the same name are treated as the same content only when nothing would be lost
  by keeping either one.
- A numbered name (`clip (2).mp4`) keeps every character of the original name.
- A failure to start ffmpeg for lack of memory is waited out instead of failing the file.
- ffmpeg probes end on Stop, Pause and after a time limit. A probe that doesn't finish never
  decides anything: the video is left as it was and tried again in the next run.
- A video deleted or moved after the scan is skipped instead of being remembered as broken.
- PDF: re-encoded JPEGs are checked to be sequential, and a damaged PDF is rewritten only when
  its pages render the same.
- A JPEG with a header segment shorter than its declared length no longer stops the program.
- An unreadable leftover temporary file whose original is gone is removed again.
- A log line is written when a replaced file's dates and attributes cannot be restored.
- Release builds no longer look for tools in the development folder.
- A long usage text no longer stalls the tool version check.
- After a batch, files that were converted, renamed or removed as duplicates no longer appear
  in the queue as waiting.

### Removed

- Code for systems other than Windows (it was never built or tested).

[Unreleased]: https://github.com/Guilherme-Weber/mediaopti/compare/v3.9.0...HEAD
[3.9.0]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.9.0
[3.8.0]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.8.0
[3.7.1]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.7.1
[3.7.0]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.7.0
[3.6.3]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.6.3
[3.6.2]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.6.2
[3.6.1]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.6.1
[3.6.0]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.6.0
[3.5.2]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.5.2
[3.5.1]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.5.1
[3.5.0]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.5.0
[3.4.0]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.4.0
[3.3.2]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.3.2
[3.3.1]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.3.1
[3.3.0]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.3.0
[3.2.1]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.2.1
[3.2.0]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.2.0
[3.1.0]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.1.0
