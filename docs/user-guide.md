# User guide

How to run mediaopti and what each setting does. For what happens to each file type, see
[Formats](formats.md). In Portuguese: [Guia de uso](pt-BR/user-guide.md); a change here updates
it in the same commit.

## Running a batch

1. On the **Queue** page, drop files or folders onto the window, or click the drop area to
   choose folders. Folders are scanned with their subfolders. Files dropped during a run join
   the running queue. After listing the files, the scan checks which GIFs and WebPs are
   animated, then reads the files that are the same size as a processed one, to recognize those
   only moved, renamed or copied. On a hard disk with a large library this takes minutes; the
   window shows each step and its count.
2. Click **Start**. The queue runs in stages, each sized to its bottleneck: videos on the GPU,
   then audio and documents (up to half the CPU workers each), then pictures on every free
   worker. When the loaded folder is the root of a drive (`C:\`, `D:\`), Start asks first: a
   whole drive holds program and game files that stop working when a `.bik` or `.webm` becomes
   an `.mp4`.
3. **Pause** ends the running processes and puts their files back at the front of the queue. A
   video resumes from its last finished step with an identical result; other files restart,
   which takes seconds. **Stop** ends the run; originals of unfinished files are untouched.

The **Activity** log shows one line per file. Failures are in red, with their cause; **Open log
folder** shows the full logs.

### Command line

```
mediaopti.exe [--start] [--page=settings|about|advanced] [folder]
```

Opens the folder in the queue. With `--start`, the run begins at once with the saved settings,
which suits Task Scheduler; it never begins by itself on the root of a drive, where the folder
is loaded and the log says why the run did not start. `--page` opens the window on another
page.

## Settings

Settings are saved as soon as they change. **Restore defaults** resets them.

### Language

The window is in English or Brazilian Portuguese. On the first start it follows the language
Windows shows; **Language** at the top of Settings changes it at once, also during a run, and
**Restore defaults** keeps it. The activity log in the window follows it too, but the log files on
disk stay in English, so `scripts/log-summary.ps1` and [Known failures](known-failures.md) keep
working with them. A message without a translation is shown in English.

### Videos

| Setting | Choices (default first) |
|---|---|
| Encoder | AV1 NVENC (10-bit), HEVC NVENC (10-bit), H.264 NVENC, x264 (CPU) |
| Parallel jobs | 4, 3, 2 or 1. Two encodes already saturate NVENC at 1440p and 4K; more jobs help with short or small videos. |
| Quality | Balanced, High quality, Compact |
| Encoding speed | Slow (NVENC p7, best), Medium, Very fast |
| If not smaller | VMAF 93, VMAF 95, Off (preset only): the quality floor for the stronger retries |
| Animated GIFs | Over 1 MB to video, Over 5 MB to video, All animated GIFs to video, Keep all GIFs as GIF |

AV1 NVENC needs an RTX 40 series GPU or newer.

### Images

| Setting | Choices (default first) |
|---|---|
| Quality | Visually lossless (SSIMULACRA2 93 or more), High quality (85), Smallest (80, slight banding up close), Lossless only |
| Wrong extensions | Keep file names, Rename to the real format (a JPEG named `.png` becomes `.jpg`) |
| Images at the same time | Automatic (cores minus one), or 1 to 200. An upper limit: beyond the automatic count, an image starts only when free memory covers it and every image already running. With large pictures, memory rarely allows more than the automatic count. A higher number was not faster in our test (400 pictures), because the processor is already busy. A lower number also limits audio and documents; a higher one does not raise them. |

### Audio and documents

| Setting | Choices (default first) |
|---|---|
| Cover art | Lossy at the Images quality level, Lossless only |
| PDF | Visually lossless images (every page rendered and checked), Lossless only |

Each type (videos, images, audio, documents) has its own on/off switch.

### Files

- **Conversions**, each on by default: WAV, AIFF, ALAC, APE, WavPack and TTA to FLAC (when
  smaller); BMP and TGA to PNG; CBR to CBZ. All are lossless and verified; the file extension
  changes. **RAR → 7z** (when smaller) is off by default: a 7z has no recovery record, and RARs
  with one, a comment, links, NTFS streams or several volumes are left alone.
- **Replaced originals**: Move to the Recycle Bin (default), Move to a backup folder, or Delete
  permanently. The backup folder mirrors the scanned folder's structure; by default it sits
  next to the scanned folder as `<folder> (originals)`. For hundreds of thousands of files, use
  the backup folder: the Recycle Bin is slow at that scale and drops its oldest items when it
  is full. With the Recycle Bin chosen, **Start** compares each drive's Recycle Bin (its
  maximum size, set in the Recycle Bin's properties, minus what it already holds) with the
  size of the files queued on that drive, and the activity log warns when the run may not fit
  ("Recycle Bin: F:\ has room for ...") or when the drive's Recycle Bin is turned off.
- **Temporary files**: the system temp folder by default. Each job reserves about four times
  its file's size there; when the drive is short of space, the job works in
  `<drive>\.mediaopti-temp` on the file's own drive instead.

## About page

- **Updates**: the newest release on GitHub. **Update and restart** downloads it, checks its
  SHA-256, replaces the program files and restarts; settings and history are kept. It is
  available only while no batch is queued or running.
- **Shortcut**: **Add to Start menu** creates a shortcut in the Start menu of your Windows user. If
  the app's folder was moved, or the shortcut opens another copy, the card says so and **Point it
  to this copy** corrects it. To remove it, right-click it in the Start menu and delete the file
  from its location.
- **Tools**: each external tool with its version and source. pingo and beeim are checked for
  new versions once a week and installed only when **Install** is clicked.
- **Data**: the data folder and logs, and **Forget processed history**, which makes every file
  eligible again.

### Advanced options

Meant for testing and troubleshooting. Every result is still verified before a file is
replaced.

| Option | Default | Effect |
|---|---|---|
| GPU decoding | On | Decodes H.264, HEVC, AV1 and VP9 on the GPU where the result is bit-identical to CPU decoding. |
| Remove data tracks | Off | Drops data tracks no container can carry over (GoPro telemetry, iPhone metadata). When off, such videos are left as they are. |
| Remove metadata | Off | Removes EXIF, comments and text from pictures and padding from FLAC and MP3 tags. Colour profiles, rotation and audio tags stay. A sub-option redoes files processed without it. |
| Maximum-effort parts | Measured default | Each extra optimizer step of the maximum effort. Only ECT on PNG is on by default; the others gained too little in benchmarks. |

## Data folder

`%APPDATA%\mediaopti` holds:

- `ui-settings.json`: the settings.
- `processedFiles.txt`: processed files by path (a SHA-256 of the path).
- `processed-content.tsv`: processed files by content (BLAKE2b-128), so a moved or copied file
  is recognized.
- `content-hashes.tsv`: hashes of files a scan compared by content, so the next scan doesn't read
  them again while their size and date stay the same. Safe to delete.
- `pending-replacements.txt`: active crash-recovery journal (empty when idle).
- `backup-folders.txt`: backup folders used so far, excluded from future scans.
- `tools\`: pingo and beeim binaries downloaded on first start.
- `logs\`: `mediaopti.log` (the previous one is kept as `mediaopti.1.log`) and `failures.log`,
  which keeps every failure line of every run.

On first start, the histories of mediaopti's predecessors, batchviproc and imageopti, are
imported.
