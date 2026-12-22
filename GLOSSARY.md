# Glossary

Domain terms used in the code and the architecture notes. Names in `code` are the Rust
identifiers.

## Files and the queue

- **Kind** (`format::Kind`): a format processed by the CPU workers (PNG, JPEG, FLAC, PDF,
  CBZ...). Each has one **format spec** (`FormatSpec`: stage, tools, quality policy, conversion
  gate, work-folder factor). Videos and animated pictures are not kinds: they go to the video
  workers.
- **Stage**: the CPU queue a kind belongs to: 0 audio, 1 documents and archives, 2 images
  (`Kind::stage`). Workers take files from the stages in that order; images are sorted
  largest first.
- **Work queue** (`WorkQueue`): the scanned files and what is left to do, as `u32` indices into
  one list of paths. A worker takes a file by a **claim** (`claim_cpu` -> `CpuClaim`).
- **Heavy image**: a picture of 4 MiB or more (`HEAVY_IMAGE_BYTES`); only a few run at once,
  paired with light ones from the other end of the queue.
- **Conversion**: a change of format and extension (WAV -> FLAC, BMP/TGA -> PNG, CBR -> CBZ,
  RAR -> 7z), each behind a **conversion gate** (`ConversionGate`) in Settings.
- **Drive root**: a folder that is the root of a drive (`scan::is_drive_root`): never started
  by `--start`, and Start asks first.

## Passes and history

- **Pass** (`history::Pass`): how a file was processed: video, or image lossless/lossy at a
  **quality floor** (`QualityFloor`: 93, 85 or 80), with or without stripped metadata. A file
  is skipped when a pass that covers the one asked for is remembered.
- **History** (`History`): what was already done, by location (`processedFiles.txt`, SHA-256
  of the path, plus the mode for pictures) and by content (`processed-content.tsv`,
  `ContentHash`: BLAKE2b-128 of the bytes). A moved or renamed file is recognised by content.
- **Kept**: remembered as done with nothing smaller to write. **Skipped**: left for a later run
  (busy, changed, short of disk, hard link). **Failed**: logged as `Failed on <file>: <reason>`.

## Optimizing and verifying

- **Context** (`image::Ctx`): what one job may use: tools, quality floor, threads, the **gate**
  (`tools::Gate`, Stop and Pause for its tool runs) and progress.
- **Result** (`image::Optimized`): the best candidate a job found (or why none), its steps and
  its lowest SSIMULACRA2 score; `new_ext` marks a conversion.
- **Floor**: the minimum quality a lossy result must reach: SSIMULACRA2 for pictures, VMAF for
  video. A lossless step must decode to the same pixels or audio.
- **Lossy search** (`quality_search`): the strongest setting whose result still meets the floor.
  Big ones wait their **lossy turn** (`lossy_turn`, `LossyTurn`) behind a memory-budgeted FIFO
  (`BigLossyGate`).
- **Data after the end**: bytes after a picture's last chunk (motion-photo video, gain map,
  second picture). Such files are skipped (`has_data_after_end`), except a metadata-only Samsung
  trailer, which is cut off and put back.
- **Restorable chunks** (`png::Restorable`): the small PNG chunks some tools drop (colour,
  text), read once and written back.
- **Streams** (`video_spec::Streams`): everything a video holds besides its picture (audio,
  subtitles, attachments, covers, chapters, tags). The result must keep all of it
  (`streams_lost`); a video that can't be kept whole is **blocked** (`Blocked`), for good or
  until an option changes.
- **Encode plan** (`EncodePlan`): the encoder (`VideoEncoder`), quality and arguments of one
  video attempt.

## Replacing originals

- **Disposal** (`system::Disposal`, from the **Replaced originals** setting `Originals`): what
  happens to an original once a smaller version replaces it: Recycle Bin, backup folder, delete.
- **Temp name**: `x.mediaopti.w<n>.<ext>` (video) or `.i<n>` (CPU) next to the original; only
  names that match `is_orphan_temp` are ever taken for leftovers.
- **Replacement journal** (`CommitJournal`, `pending-replacements.txt`): a durable line written
  before an original is set aside, so a crash in between is settled at the next scan.
- **Claimed name** (`claim_new_name`): the new file name of a conversion, taken atomically; a
  taken name is never overwritten (`unused_name` adds a number).

## Resources

- **Slots** (`budget::Slots`): one per CPU core but one, or the **Images at the same time**
  setting; a file holds one, a job with many parts borrows idle ones (never those beyond the
  automatic count).
- **Extra image** (`ResourceBudget::admit_extra_cpu`): one running beyond the automatic count,
  with its memory held until it ends (ADR 0011).
- **Resource budget** (`ResourceBudget`): memory, disk and VRAM admission for jobs, read through
  a **system probe** (`SystemProbe`) so tests can fake it.
- **Work folder** (`WorkDir`): a job's own temp folder, reserving a multiple of the file's size;
  videos hold a **disk reservation** (`DiskReservation`).

## Interface

- **Preferences** (`Prefs`, kept by `SettingsStore`): the settings saved in
  `ui-settings.json`; the engine receives them as `args::Options`.
- **Controller** (`app::controller::Controller`): turns engine state into window texts; the
  pure parts are in `app::presenter`.
- **Log line**: English on disk and for `scripts/log-summary.ps1`; translated only for display
  (`i18n::log_line`, `msgctxt "log"` entries in the `.po` catalog). Its colour is its **tone**
  (`log_tone`: saved, kept, failed).
