# Benchmarks

With its default settings, mediaopti made 10 NASA videos 82% smaller at a median VMAF of 95.5,
40 PNG files from Wikimedia Commons 21% smaller with no picture under SSIMULACRA2 92.9, and
kept every gain map, EXIF block and 16-bit channel that the compared tools removed. Where
those tools save more, the difference is data they drop or a quality floor they do not keep;
the tables show both.

| Set | Files | Saved | Quality of the result | Time |
|---|---|---|---|---|
| NASA videos (H.264 originals) | 10 | 81.7% | VMAF 92.8 to 97.5, median 95.5 | 116 s |
| Blender films | 3 | 53.2% | VMAF 95.8 to 96.5 | 95 s |
| Animated GIFs (Commons) | 15 | 89.3% | 10 became video: VMAF 87.3 to 99.4, median 96.1 | 30 s |
| PNG (Commons) | 40 | 20.8% | SSIMULACRA2 min 92.9, median 100 | 242 s |
| PNG (Kodak) | 24 | 36.9% | SSIMULACRA2 min 93.0, median 93.4 | 22 s |
| JPEG, NASA camera originals | 20 | 5.2% | identical pixels | 574 s |
| JPEG, phone photos (Commons) | 40 | 3.5% | identical pixels; 15 with a gain map left untouched | 20 s |
| FLAC (Internet Archive) | 20 | 2.2% | decoded audio identical | 74 s |
| MP3 (Internet Archive) | 20 | 0% | 2 had cover art, both already optimal | 0 s |
| PDF (arXiv) | 10 | 4.2% | lossless rewrite; pages checked where pictures changed | 92 s |

## Method

Each configuration ran once on the machine below (`bench_folder` in `src/engine_tests/real.rs`)
against fresh copies of the inputs. Sizes are the sum of the output files (in MB of 1,000,000
bytes); times are wall-clock for the whole folder, including verification.

### Machine

| Part | Model |
|---|---|
| CPU | AMD Ryzen 7 5700X3D (8 cores, 16 threads) |
| Memory | 32 GB |
| GPU | NVIDIA GeForce RTX 5070 Ti, driver 621.01 |
| Disks | NVMe SSDs for the system, the temp folder and the corpus |
| System | Windows 11 Pro for Workstations |

### Tool versions

| Tool | Version |
|---|---|
| mediaopti | 3.5.2 (phone photos re-run with the Unreleased Samsung SEF trailer fix) |
| FFmpeg | 9.1 (gyan.dev essentials build) |
| oxipng | 10.2.1 |
| ECT | 0.9.5 |
| mozjpeg (jpegtran, cjpeg) | 4.1.5 |
| cjpegli | google/jpegli at c7d342c2 |
| pingo | 1.29 rc3 |
| gifsicle | 1.97 |
| libjxl (ssimulacra2) | 0.13.0 |
| FLAC | 1.5.0 |
| qpdf | 12.4.2 |
| MuPDF | 1.28.5 |
| FileOptimizer (comparison) | 18.10.2904 |

### Public corpus

Anyone can rebuild it from these sources:

| Set | Files | Source |
|---|---|---|
| PNG | 24 | The [Kodak lossless true color image suite](https://r0k.us/graphics/kodak/) (`kodim01.png` to `kodim24.png`, 768x512) |
| JPEG | 24 | The same 24 pictures encoded with `cjpeg -revert -quality 95` (mozjpeg 4.1.5 in libjpeg-compatible mode), a controlled stand-in for web JPEGs |
| Video | 3 | Blender open movies (CC BY): [Big Buck Bunny](https://download.blender.org/demo/movies/BBB/) 1080p 30 fps H.264, [Tears of Steel](https://download.blender.org/demo/movies/ToS/) 720p H.264, [Sintel trailer](https://download.blender.org/durian/trailer/) 1080p H.264 |

### Real-world corpus

Files as people publish them, downloaded from public sources: phone photos and PNG and GIF
files from Wikimedia Commons, original camera photos and videos from the NASA Image and Video
Library, Creative Commons music from the Internet Archive, and arXiv papers. The
[manifest](benchmark-corpus.tsv) lists every file with its URL, licence source, size and
SHA-256, so the set can be downloaded again and checked.

### Reproducing

```powershell
$env:MEDIAOPTI_BENCH_DIR = 'D:\bench\png'           # a folder of input files (not modified)
$env:MEDIAOPTI_BENCH_KEEP = 'D:\bench\out'          # optional: keep the results
$env:MEDIAOPTI_BENCH_LOSSLESS = '1'                 # optional: pictures lossless only
$env:MEDIAOPTI_BENCH_TARGET = '80'                  # optional: picture floor 93 (default), 85 or 80
$env:MEDIAOPTI_BENCH_JOBS = '4'                     # optional: parallel video encodes (default 2)
cargo test --release bench_folder -- --ignored --nocapture
```

The test copies the folder, runs a batch with the app's default settings (lossy pictures at
the chosen floor, AV1 NVENC for video), and prints the totals and any failures.
SSIMULACRA2 scores in the comparison were measured with libjxl's `ssimulacra2` against the
original file.

### How quality was scored

- **Pictures:** libjxl `ssimulacra2` against the original. Both files are decoded by the same
  decoder first: libjpeg (`djpeg`) for JPEG, the decoder mediaopti's own check uses, and FFmpeg
  for PNG. PNG files are composited over black and over white at the original's bit depth and
  the lower score is kept, so colours under fully transparent pixels do not count. Identical
  pixels score 100. This scorer can read a few tenths below mediaopti's own measurement (92.9
  for a file mediaopti measured at 93.0).
- **Video:** FFmpeg's `libvmaf` (VMAF 0.6.1 model, harmonic mean over all frames) against the
  original, both converted to 8-bit 4:2:0.

## Comparison with other tools

pingo 1.29 rc3 ran with `-s4` (its strongest level), alone (lossy, its default) and with
`-lossless`. FileOptimizer 18.10.2904 ran with its default settings (lossless, level 5),
configured not to use the Recycle Bin. Both remove metadata by default; mediaopti keeps it.
pingo runs several files at once; FileOptimizer one at a time.

### PNG from Wikimedia Commons (40 files, 99.4 MB)

| Tool and setting | Saved | SSIMULACRA2 min / median | Time |
|---|---|---|---|
| mediaopti, lossless only | 17.3% | 100 / 100 | 111 s |
| mediaopti, default (floor 93) | 20.8% | 92.9 / 100 | 242 s |
| mediaopti, floor 85 | 65.7% | 85.2 / 100 | 331 s |
| pingo `-lossless` | 30.5% | 93.4 / 100 | 18 s |
| pingo default (lossy) | 59.2% | 72.5 / 89.7 | 24 s |
| FileOptimizer default | 17.1% | 100 / 100 | 2,465 s |

pingo's `-lossless` mode is not pixel-identical: it reduced both 16-bit PNGs in the set to
8 bits per channel, which is where its 93.4 comes from. It also removes text and metadata
chunks.

### PNG, Kodak set (24 files, 15.4 MB)

| Tool and setting | Saved | SSIMULACRA2 min / median | Time |
|---|---|---|---|
| mediaopti, lossless only | 5.3% | 100 / 100 | 6 s |
| mediaopti, default (floor 93) | 36.9% | 93.0 / 93.4 | 22 s |
| mediaopti, floor 85 | 58.3% | 85.0 / 86.0 | 28 s |
| mediaopti, floor 80 | 65.7% | 80.0 / 80.9 | 26 s |
| pingo `-lossless` | 2.3% | 100 / 100 | 1.2 s |
| pingo default (lossy) | 55.3% | 86.3 / 87.0 | 1.1 s |
| FileOptimizer default | 5.4% | 100 / 100 | 112 s |

### Phone photos from Wikimedia Commons (40 JPEGs, 120.0 MB)

| Tool and setting | Saved | SSIMULACRA2 min / median | Time |
|---|---|---|---|
| mediaopti, lossless only or default | 3.5% | 100 / 100 | 8 s / 20 s |
| mediaopti, floor 85 | 13.7% | 85.0 / 100 | 147 s |
| pingo `-lossless` | 9.3% | 100 / 100 | 3.5 s |
| pingo default (lossy) | 28.9% | 83.7 / 87.5 | 5.9 s |
| FileOptimizer default | 9.3% | 100 / 100 (one photo rotated, see below) | 26 s |

23 of the 40 photos carry data after the end of the picture: 15 Google Pixel photos with an
Ultra HDR gain map (the part that shows them in HDR) and 8 Samsung photos with a 98-byte
metadata trailer. mediaopti leaves the gain-map photos untouched and optimizes the Samsung ones
with their trailer put back unchanged (7.2% smaller, pixels and EXIF identical). pingo and
FileOptimizer removed the trailing data from all 23, and the EXIF block from all 40. That
accounts for most of the gap in the lossless rows. FileOptimizer also turned one photo to its EXIF orientation and dropped the tag; against
the rotated original it scores 90.7.

### JPEG camera originals from NASA (20 files, 296.4 MB)

| Tool and setting | Saved | SSIMULACRA2 min / median | Time |
|---|---|---|---|
| mediaopti, lossless only | 5.2% | 100 / 100 | 119 s |
| mediaopti, default (floor 93) | 5.2% | 100 / 100 | 574 s |
| mediaopti, floor 85 | 39.2% | 85.0 / 85.3 | 1,402 s |
| pingo `-lossless` | 5.4% | 100 / 100 | 10.5 s |
| pingo default (lossy) | 67.6% | 67.9 / 80.3 | 7.1 s |
| FileOptimizer default | 5.4% | 100 / 100 | 104 s |

At the default floor, no re-encode of these photos reached SSIMULACRA2 93 at a smaller size,
so every saving is lossless; the search for one is what the extra time pays for.

### JPEG, Kodak set re-encoded at quality 95 (24 files, 4.9 MB)

| Tool and setting | Saved | SSIMULACRA2 min / median | Time |
|---|---|---|---|
| mediaopti, lossless only | 7.8% | 100 / 100 | 1 s |
| mediaopti, default (floor 93) | 8.4% | 93.0 / 100 | 5 s |
| mediaopti, floor 85 | 45.8% | 85.0 / 85.6 | 11 s |
| mediaopti, floor 80 | 59.2% | 80.0 / 80.2 | 15 s |
| pingo `-lossless` | 7.8% | 100 / 100 | 0.3 s |
| pingo default (lossy) | 36.9% | 84.6 / 87.4 | 0.4 s |
| FileOptimizer default | 8.1% | 100 / 100 | 7 s |

### Animated GIFs from Wikimedia Commons (15 files, 58.7 MB)

| Tool and setting | Saved | Result | Time |
|---|---|---|---|
| mediaopti, default | 89.3% | 10 GIFs over 1 MB became AV1 video (VMAF 87.3 to 99.4, median 96.1, same frame count and timing); 4 smaller GIFs optimized losslessly, 1 already optimal | 30 s |
| FileOptimizer default | 6.8% | GIFs optimized losslessly | 10.5 s |

The two GIFs under VMAF 90 (87.3 and 88.5) show the limit of the first encode: it is checked
for frames, timing and kept streams, not for a VMAF floor.

### Where FileOptimizer did better, and how

Comparing each file's picture data (PNG `IDAT`, JPEG everything but `APPn`/`COM` segments)
separately from its metadata:

- **JPEG: never on the picture.** Its picture data was byte-identical to mediaopti's on every
  Kodak file and within 437 bytes over the 20 NASA photos; on the phone photos, almost the whole
  gap is the photos mediaopti left untouched because of their trailers. Its whole lead comes from removing metadata: EXIF, XMP, Photoshop
  and Adobe segments, and the ICC colour profile (on the Kodak set, which can change the colours
  shown).
- **PNG: a small real lead on most files.** Its deflate streams were smaller on 15 of 24 Kodak
  files (32.7 KB, 0.22% of the picture data) and 32 of 40 Commons files (139.1 KB, 0.17%);
  mediaopti's were smaller on the rest by 13.6 KB and 397.9 KB. On one 4-bit greyscale PNG,
  mediaopti's chain turned it into a 4-bit palette and lost 33 KB that FileOptimizer kept by
  staying greyscale.
- **Why:** not its post-processors. DeflOpt and defluff on mediaopti's Kodak results recovered
  1.5 KB of the 20.5 KB gap. A stronger final deflate does it: ECT at `-9` (mediaopti runs
  `-6` since November 2026, for speed, see [ADR-006](decisions/ADR-006-maximum-effort-parts.md))
  on mediaopti's Kodak results gave 14,533,392 bytes, below FileOptimizer's 14,556,296, in 29 s
  more for the 24 files. Pixels stayed identical. Not adopted: 0.3% more for about five times
  the time of the lossless pass is not worth it on a library of hundreds of thousands of PNGs
  (the owner's decision, 2026-12-01).

## Video

| Set | Files | Before | After | Saved | VMAF | Time |
|---|---|---|---|---|---|---|
| NASA originals (H.264; 3 at 720p, 6 at 1080p, 1 at 4K) | 10 | 2,203.8 MB | 404.0 MB | 81.7% | 92.8 to 97.5, median 95.5 | 116 s |
| Blender films (H.264, 720p and 1080p) | 3 | 662.9 MB | 310.3 MB | 53.2% | 95.8 to 96.5 | 95 s |

Sizes on this page are in MB of 1,000,000 bytes.

AV1 NVENC, 10-bit, four encodes at once. Every audio track was kept (Big Buck Bunny's AC-3 5.1
included) and the original dates carried over. All 13 videos were smaller on the first encode,
so no quality retry ran; one NASA video landed at VMAF 92.8 for the same reason as the GIFs
above.

## Audio and documents

| Set | Files | Saved | Notes | Time |
|---|---|---|---|---|
| FLAC (Internet Archive) | 20 | 2.2% | 18 smaller; decoded audio identical | 74 s |
| MP3 (Internet Archive) | 20 | 0% | Only cover art is optimized in MP3; 2 files had any, already optimal | 0 s |
| PDF (arXiv) | 10 | 4.2% | 9 smaller; text and vectors unchanged | 92 s |

## Scope and limits

- Each row comes from a single wall-clock run on NVMe SSDs; libraries stored on HDDs spend more
  time on disk reads and writes, particularly during initial scans.
- Video timings cover AV1 NVENC (10-bit, 4 parallel jobs) on an RTX 5070 Ti. The CPU `x264`
  fallback path and older NVENC generations were not timed in this table.
- One-million-file queue scaling (memory per entry and preview latency) is measured separately
  with `cargo test --release queue_scale -- --ignored --nocapture` (`src/engine/queue.rs`).
