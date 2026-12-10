# How it works

mediaopti treats a library as a batch that can be paused, stopped, or interrupted by a crash
without leaving a file worse than it started. The sections below trace the pipeline from
`engine/scan.rs` through `engine/replace.rs` and `history.rs`, naming the module that owns
each rule. Format routing and per-format policies live in `format.rs` (16 CPU kinds plus 21
video/animated extensions).

## Pipeline

```
scan -> queue (stages) -> job (encode or optimize) -> verify -> commit -> history
```

1. **Scan** (`engine/scan.rs`). Folders are walked recursively. Files already in the history
   are skipped, as are hard-linked files, empty files, hidden system folders and backup
   folders the app used before. Temporary files left by an earlier run are settled here (see
   [Crash recovery](#crash-recovery)).
2. **Queue** (`engine/queue.rs`). Files run in stages, each sized to its bottleneck: videos on
   the GPU first, then audio and documents (up to half the CPU workers each), then pictures on
   every free worker, largest first, with heavy pictures paired with light ones. A stage starts
   once the previous one has nothing left to start.
3. **Job.** A video is one async task that drives FFmpeg (`engine/video.rs`); every other file
   is a CPU job that runs a chain of external tools in a private work folder
   (`engine/images.rs`, `image/`, `audio.rs`, `archive.rs`, `pdf.rs`).
4. **Verify**, then **commit**, then **remember** the file by path and content. The next
   sections describe these.

## Resource admission

The app runs on machines with little free commit memory and full system drives, where running
out of either ends the process or the run. Every job is admitted against an instance-scoped
`ResourceBudget` (`budget.rs`, wired into `engine/batch.rs` and `image/`):

- **Video encoders** start only while free VRAM and system memory allow another one. A failed
  encode caused by a memory shortage waits for another encoder to finish and retries; it is
  never counted as a broken file.
- **CPU jobs** start only when free memory, minus what already-admitted jobs have promised,
  covers their estimate. Large lossy picture searches (estimated at 4 GB or more) go through a
  first-in, first-out gate that lets several run only while their combined estimate fits.
- **Disk**: a video reserves twice its size on its drive; a CPU job reserves about four times
  its file on the temp drive, or works on the file's own drive when the temp drive is short.

## Verification

A result is a candidate, never a replacement, until it passes the check for its kind. The
per-format details are in [Formats](formats.md); the common rules are:

- **Lossless steps decode to identical content**: pixels compared at the original bit depth
  (streamed row by row for PNG), decoded audio compared sample for sample, archive entries read
  back through their CRCs.
- **Lossy steps meet a measured floor**: SSIMULACRA2 against the original for pictures and
  rendered PDF pages; VMAF for the stronger video retries, over three 8-second windows (the
  whole video under 30 s), each window paired frame by frame the way its pictures match
  best (by timestamp, or by position when an AVI, Ogg or MPEG-2 source's timestamps are off).
- **A video keeps everything besides its picture**: tracks, subtitles, attachments, covers,
  chapters, tags and HDR metadata are counted and compared before replacing.
- **A tool's exit code is never enough.** A tool that is missing, times out or cannot start
  leaves the file for the next run; it never marks the file as done or broken.
- **Data after a picture's end is content.** Optimizers drop it and a pixel check cannot see
  it, so such pictures are left alone. The only exception is a Samsung trailer holding nothing
  but metadata, which is put back unchanged after the optimized picture and checked.

## Commit

`engine/replace.rs` owns the replacement. The new version is written under a temporary name
next to the original (`x.mediaopti.w<n>.<ext>` for videos, `x.mediaopti.i<n>.<ext>` for other
files), then:

1. Alternate data streams of the original, such as the Mark of the Web, are copied to it.
2. It is flushed to the disk.
3. Its content hash is written durably to the history.
4. A durable line in the replacement journal records what the temporary file is for.
5. The original is moved to the Recycle Bin or the backup folder (or deleted, if chosen), and
   the new version takes its name, with its dates and attributes restored.
6. The journal line is closed.

A name that already exists is never overwritten. When a conversion's new name is taken, the
content is compared: the same content keeps the smaller copy; different content gets a
numbered name such as `clip (2).mp4`. Moves into the backup folder never replace a file there
either. Once the original has been set aside, the new version is never deleted, even if a
later step fails.

## Crash recovery

After a crash, power cut, or forced quit, the original path holds either the untouched
original or a flushed new version already recorded by BLAKE2b hash in
`processed-content.tsv`. On the next scan, `settle_orphan_temp` (`engine/replace.rs`)
reconciles leftover `.mediaopti` temporary files from `pending-replacements.txt`: renaming a
temp into place when the original is gone, or removing it when the original remains.

Without a journal line, only a temp matching a same-kind original (`format::could_be_source`)
is treated as a leftover. Document temps and unreadable temps are never deleted on a guess.

Each CPU job runs inside a panic boundary, so a bug in one file's job fails that file and the
batch continues.

## Pause and Stop

**Pause** cancels running jobs (`engine/batch.rs`) and returns their files to the front of
the queue. A video keeps finished preset and retry steps in `vmaf::VideoResume`, resuming
from the last step with a byte-identical result; CPU jobs restart in seconds. **Stop** ends
the run without touching unfinished originals.

NVENC encoders are asked to quit through FFmpeg's `q` command and killed only after a grace
period: killing an NVENC encode mid-frame has made the NVIDIA driver reset the GPU.

## History

`history.rs` keeps two append-only files in the data folder:

- by **path**: a SHA-256 of the absolute path, plus the mode for pictures (lossless, or lossy
  at a given floor);
- by **content**: a BLAKE2b-128 hash of the file, so a moved, copied or renamed file is
  recognized without processing it again.

A lossy pass at floor 80 covers a later request at 85 or 93, but not the other way round:
lowering the floor redoes pictures once. The format of the content history matches imageopti's,
the Python predecessor whose history is imported on first start.
