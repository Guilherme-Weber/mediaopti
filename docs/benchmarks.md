# Benchmarks

The corpus has 324 public files from nine sources. With its default settings, mediaopti made
10 NASA videos 82% smaller at a median VMAF of 95.5, and 40 PNG files from Wikimedia Commons
21% smaller with no picture under SSIMULACRA2 92.9. It kept every gain map, multi-picture
preview, EXIF block and 16-bit channel that the compared tools removed. Where those tools
save more, the difference is data they drop or a quality floor they do not keep; the tables
show both.

| Set | Files | Saved | Quality of the result | Time |
|---|---|---|---|---|
| NASA videos (H.264 originals) | 10 | 81.7% | VMAF 92.8 to 97.5, median 95.5 | 110 s |
| Blender films | 3 | 53.2% | VMAF 95.8 to 96.5 | 93 s |
| Archive films (DivX AVI, Theora, MPEG-2, H.264; 240p to 480p) | 6 | 58.2% | VMAF 87.9 to 92.9, median 89.8 | 53 s |
| Animated GIFs | 25 | 85.6% | 10 became video: VMAF 87.3 to 99.4, median 96.1 | 5 s |
| PNG (Commons) | 40 | 20.8% | SSIMULACRA2 min 92.9, median 100 | 205 s |
| PNG (Kodak) | 24 | 36.9% | SSIMULACRA2 min 92.9, median 93.3 | 22 s |
| JPEG, camera and phone originals (about 40 makers) | 71 | 6.8% | SSIMULACRA2 min 93.2, median 100; 13 with data after the picture left untouched | 158 s |
| JPEG, phone photos (Commons) | 40 | 3.5% | identical pixels; 15 with a gain map left untouched | 19 s |
| JPEG, NASA camera originals | 20 | 5.2% | identical pixels | 471 s |
| JPEG, Kodak set at quality 95 | 24 | 8.4% | SSIMULACRA2 min 93.0, median 100 | 6 s |
| FLAC (Internet Archive) | 20 | 2.2% | decoded audio identical | 62 s |
| WAV (Internet Archive) | 6 | 22.7% | 4 became FLAC, decoded audio identical | 10 s |
| MP3 (Internet Archive) | 20 | 0% | 2 had cover art, both already optimal | 1 s |
| PDF (arXiv and scanned books) | 15 | 3.2% | 13 smaller; 4 with a lossy picture pass, every page at SSIMULACRA2 93.2 or more | 119 s |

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
| mediaopti | 3.6.2 |
| FFmpeg | 9.1 (gyan.dev essentials build) |
| oxipng | 10.2.1 |
| ECT | 0.9.5 |
| mozjpeg (jpegtran, cjpeg) | 4.1.5 |
| cjpegli | google/jpegli at c7d342c2 |
| pingo | 1.29 rc3 (1.29, released after, gave byte-identical outputs on every picture set) |
| gifsicle | 1.97 |
| libjxl (ssimulacra2) | 0.13.0 |
| FLAC | 1.5.0 |
| qpdf | 12.4.3 |
| MuPDF | 1.28.5 |
| FileOptimizer (comparison) | 18.10.2904 |

### Corpus

Files as people publish them, from public sources:

| Set | Files | Source |
|---|---|---|
| Camera and phone JPEGs | 71 | [metadata-extractor-images](https://github.com/drewnoakes/metadata-extractor-images) (`jpg/`, up to two per maker): originals from about 40 camera, phone and drone makers, plus a few odd files (CMYK with several ICC segments, a cut-off file). The repository states no licence, so these files were only measured here and are listed by URL, not redistributed. |
| Phone photos, PNG, GIF | 40, 40, 15 | Wikimedia Commons (licences per file in the manifest) |
| GIF | 10 | Internet Archive, Prelinger Archives (animated previews, public domain) |
| JPEG camera originals, videos | 20, 10 | NASA Image and Video Library (public domain) |
| Archive films | 6 | Internet Archive, Prelinger Archives, as uploaded: DivX AVI, Ogg Theora, MPEG-2 and H.264 |
| Blender films | 3 | Blender open movies (CC BY): [Big Buck Bunny](https://download.blender.org/demo/movies/BBB/) 1080p 30 fps H.264, [Tears of Steel](https://download.blender.org/demo/movies/ToS/) 720p H.264, [Sintel trailer](https://download.blender.org/durian/trailer/) 1080p H.264 |
| FLAC, MP3, WAV | 20, 20, 6 | Internet Archive, Creative Commons and public-domain recordings |
| PDF | 10, 5 | arXiv papers; Internet Archive scanned books (American Libraries) |
| PNG | 24 | The [Kodak lossless true color image suite](https://r0k.us/graphics/kodak/) (`kodim01.png` to `kodim24.png`, 768x512) |
| JPEG | 24 | The same 24 pictures encoded with `cjpeg -revert -quality 95` (mozjpeg 4.1.5 in libjpeg-compatible mode), a controlled stand-in for web JPEGs |

The [manifest](benchmark-corpus.tsv) lists every downloaded file with its URL, licence
source, size and SHA-256, so the set can be downloaded again and checked. The files themselves
are not in the repository: together they are 6 GB, and several sources do not allow
redistribution. The per-file results behind every table below are in
[benchmark-scores.tsv](benchmark-scores.tsv) (set, configuration, file, sizes before and after,
score, note).

### Reproducing

The scripts in [`scripts/benchmark/`](../scripts/benchmark/) run the whole benchmark (Git Bash
and Python 3 on Windows; `cjpeg`, `djpeg` and `ssimulacra2` on `PATH`, as `scripts/fetch-tools.ps1`
installs them; an NVIDIA GPU for the video sets). They work in `bench/` at the repository root,
or in the folder `MEDIAOPTI_BENCH_ROOT` names:

```bash
python -I scripts/benchmark/fetch.py                  # download the corpus, check every SHA-256
bash scripts/benchmark/run.sh png-kodak wav           # run the tools on the sets named
python -I scripts/benchmark/score.py                  # score every result (scores.tsv)
python -I scripts/benchmark/aggregate.py              # the totals behind the tables
```

`run.sh` runs mediaopti through the `bench_folder` test (default, lossless only and floor 85
on picture sets), pingo when `bin/pingo.exe` is there, and FileOptimizer when `FILEOPTIMIZER`
points to `FileOptimizer64.exe`. On the author's machine they gave the same sizes and scores
as the tables below for the Kodak PNG and WAV sets; times vary with the machine.

One folder can also be run directly:

```powershell
$env:MEDIAOPTI_BENCH_DIR = 'D:\bench\png'           # a folder of input files (not modified)
$env:MEDIAOPTI_BENCH_KEEP = 'D:\bench\out'          # optional: keep the results
$env:MEDIAOPTI_BENCH_LOSSLESS = '1'                 # optional: pictures lossless only
$env:MEDIAOPTI_BENCH_TARGET = '80'                  # optional: picture floor 93 (default), 85 or 80
$env:MEDIAOPTI_BENCH_JOBS = '4'                     # optional: parallel video encodes (default 2)
$env:MEDIAOPTI_BENCH_DOCS = '1'                     # optional: PDF and other documents
$env:MEDIAOPTI_BENCH_CONVERT = '1'                  # optional: conversions (WAV to FLAC, BMP to PNG)
cargo test --release bench_folder -- --ignored --nocapture
```

The test copies the folder, runs a batch with the app's default settings (lossy pictures at
the chosen floor, AV1 NVENC for video), and prints the totals and any failures.

### How quality was scored

- **Pictures:** libjxl `ssimulacra2` against the original. Both files are decoded by the same
  decoder first: libjpeg (`djpeg`) for JPEG, the decoder mediaopti's own check uses, and FFmpeg
  for PNG. PNG files are composited over black and over white at the original's bit depth and
  the lower score is kept, so colours under fully transparent pixels do not count. Identical
  pixels score 100. This scorer can read a tenth below mediaopti's own measurement (92.9 for
  a file mediaopti measured at 93.0).
- **Video:** FFmpeg's `libvmaf` (VMAF 0.6.1 model, harmonic mean over all frames) against the
  original, both converted to 8-bit 4:2:0. Frames are paired by their position, after checking
  that both files have the same number of frames. Pairing by timestamp put the AVI, Ogg and
  MPEG-2 sources one frame apart and scored them 34 to 58.
- **Audio:** the decoded audio of the original and the result, compared by MD5 at 32 bits.

## Comparison with other tools

pingo 1.29 rc3 ran with `-s4` (its strongest level), alone (lossy, its default) and with
`-lossless`. FileOptimizer 18.10.2904 ran with its default settings (lossless, level 5),
configured not to use the Recycle Bin. Both remove metadata by default; mediaopti keeps it.
pingo runs several files at once; FileOptimizer one at a time. FileOptimizer's camera run took
5.4 hours overnight, with the PC idle, and 49 s with the PC in use, with the same output; its
times here come from runs with the PC in use.

### Camera and phone originals (71 JPEGs, 204.2 MB)

| Tool and setting | Saved | SSIMULACRA2 min / median | Time |
|---|---|---|---|
| mediaopti, lossless only | 6.7% | 100 / 100 | 27 s |
| mediaopti, default (floor 93) | 6.8% | 93.2 / 100 | 158 s |
| mediaopti, floor 85 | 39.1% | 85.0 / 85.6 | 286 s |
| pingo `-lossless` | 15.8% | 100 / 100 | 7 s |
| pingo default (lossy) | 56.0% | 77.0 / 87.0 (one photo unreadable, see below) | 8 s |
| FileOptimizer default | 16.0% | 100 / 100 (eight photos rotated, one damaged, see below) | 49 s |

13 of the 71 photos carry data after the end of the picture, 52.6 MB in all: 6 hold a second
picture (the Multi-Picture Format previews of Panasonic, Nikon, Leica and DJI cameras), the
others maker data or padding. mediaopti leaves them untouched; pingo and FileOptimizer cut that
data off and made them 23.5% smaller. On the 56 photos mediaopti optimized, the picture data
came out the same size from all three lossless runs (129.4 MB); the whole remaining gap is the
5.9 MB of EXIF, maker notes and other metadata that pingo and FileOptimizer removed.

The odd files in this set show what removing data can break:

- A CMYK test picture with several ICC segments: pingo's lossy output carries an Adobe colour
  transform code libjpeg refuses, and FileOptimizer removed the 570 KB of colour profiles that
  a CMYK picture needs for its colours. mediaopti does not re-encode CMYK JPEGs.
- FileOptimizer turned eight photos to their EXIF orientation and dropped the tag, and cut
  four rows of pixels from one of them. Against the original turned the same way, the other
  seven score 92.1 to 94.8.
- A cut-off photo: mediaopti left it as it is; pingo and FileOptimizer rewrote it.

### PNG from Wikimedia Commons (40 files, 99.4 MB)

| Tool and setting | Saved | SSIMULACRA2 min / median | Time |
|---|---|---|---|
| mediaopti, lossless only | 17.3% | 100 / 100 | 98 s |
| mediaopti, default (floor 93) | 20.8% | 92.9 / 100 | 205 s |
| mediaopti, floor 85 | 65.7% | 85.2 / 100 | 273 s |
| pingo `-lossless` | 30.5% | 93.4 / 100 | 17 s |
| pingo default (lossy) | 59.2% | 72.5 / 89.7 | 23 s |
| FileOptimizer default | 17.0% | 100 / 100 | 2,329 s |

pingo's `-lossless` mode is not pixel-identical: it reduced both 16-bit PNGs in the set to
8 bits per channel, which is where its 93.4 comes from. It also removes text and metadata
chunks.

### PNG, Kodak set (24 files, 15.4 MB)

| Tool and setting | Saved | SSIMULACRA2 min / median | Time |
|---|---|---|---|
| mediaopti, lossless only | 5.3% | 100 / 100 | 6 s |
| mediaopti, default (floor 93) | 36.9% | 92.9 / 93.3 | 22 s |
| mediaopti, floor 85 | 58.3% | 85.0 / 86.0 | 27 s |
| pingo `-lossless` | 2.3% | 100 / 100 | 1.2 s |
| pingo default (lossy) | 55.3% | 86.2 / 87.1 | 1.1 s |
| FileOptimizer default | 5.4% | 100 / 100 | 104 s |

### Phone photos from Wikimedia Commons (40 JPEGs, 120.0 MB)

| Tool and setting | Saved | SSIMULACRA2 min / median | Time |
|---|---|---|---|
| mediaopti, lossless only or default | 3.5% | 100 / 100 | 8 s / 19 s |
| mediaopti, floor 85 | 13.7% | 85.0 / 100 | 136 s |
| pingo `-lossless` | 9.3% | 100 / 100 | 3.4 s |
| pingo default (lossy) | 28.9% | 83.7 / 87.5 | 5.8 s |
| FileOptimizer default | 9.3% | 100 / 100 (one photo rotated, see below) | 26 s |

23 of the 40 photos carry data after the end of the picture: 15 Google Pixel photos with an
Ultra HDR gain map (the part that shows them in HDR) and 8 Samsung photos with a 98-byte
metadata trailer. mediaopti leaves the gain-map photos untouched and optimizes the Samsung ones
with their trailer put back unchanged (7.2% smaller, pixels and EXIF identical). pingo and
FileOptimizer removed the trailing data from all 23, and the EXIF block from all 40. That
accounts for most of the gap in the lossless rows. FileOptimizer also turned one photo to its
EXIF orientation and dropped the tag; against the rotated original it scores 90.7.

### JPEG camera originals from NASA (20 files, 296.4 MB)

| Tool and setting | Saved | SSIMULACRA2 min / median | Time |
|---|---|---|---|
| mediaopti, lossless only | 5.2% | 100 / 100 | 73 s |
| mediaopti, default (floor 93) | 5.2% | 100 / 100 | 471 s |
| mediaopti, floor 85 | 39.2% | 85.0 / 85.3 | 757 s |
| pingo `-lossless` | 5.4% | 100 / 100 | 8.3 s |
| pingo default (lossy) | 67.6% | 67.9 / 80.3 | 6.0 s |
| FileOptimizer default | 5.4% | 100 / 100 | 92 s |

At the default floor, no re-encode of these photos reached SSIMULACRA2 93 at a smaller size,
so every saving is lossless; the search for one is what the extra time pays for.

### JPEG, Kodak set re-encoded at quality 95 (24 files, 4.9 MB)

| Tool and setting | Saved | SSIMULACRA2 min / median | Time |
|---|---|---|---|
| mediaopti, lossless only | 7.8% | 100 / 100 | 1.8 s |
| mediaopti, default (floor 93) | 8.4% | 93.0 / 100 | 5.8 s |
| mediaopti, floor 85 | 45.8% | 85.0 / 85.6 | 11 s |
| pingo `-lossless` | 7.8% | 100 / 100 | 0.3 s |
| pingo default (lossy) | 36.9% | 84.6 / 87.4 | 0.3 s |
| FileOptimizer default | 8.1% | 100 / 100 | 6.7 s |

### Animated GIFs (25 files, 61.3 MB)

| Tool and setting | Saved | Result | Time |
|---|---|---|---|
| mediaopti, default | 85.6% | 10 Commons GIFs over 1 MB became AV1 video (VMAF 87.3 to 99.4, median 96.1, same frame count and timing); 6 smaller GIFs optimized losslessly, 9 already optimal | 5 s |
| FileOptimizer default | 6.5% | GIFs optimized losslessly | 10 s |

The 15 Commons GIFs went from 58.7 to 6.3 MB (89.3%). The 10 Internet Archive previews are
small (2.6 MB in all) and already well packed: 0.2% with mediaopti, 0.4% with FileOptimizer.
The two GIFs under VMAF 90 (87.3 and 88.5) show the limit of the first encode: it is checked
for frames, timing and kept streams, not for a VMAF floor.

### Where FileOptimizer did better, and how

Comparing each file's picture data (PNG `IDAT`, JPEG everything but `APPn`/`COM` segments)
separately from its metadata:

- **JPEG: never on the picture.** Its picture data was byte-identical to mediaopti's on every
  Kodak file, within 437 bytes over the 20 NASA photos, and within 0.04 MB over the 56 camera
  photos both tools optimized; on the phone and camera photos, most of the rest of the gap is
  the photos mediaopti left untouched because of the data after their picture. Its whole lead
  comes from removing that data and the metadata: EXIF, XMP, maker notes, Photoshop and Adobe
  segments, and the ICC colour profile (on the Kodak set, which can change the colours shown).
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
| NASA originals (H.264; 3 at 720p, 6 at 1080p, 1 at 4K) | 10 | 2,203.8 MB | 404.0 MB | 81.7% | 92.8 to 97.5, median 95.5 | 110 s |
| Blender films (H.264, 720p and 1080p) | 3 | 662.9 MB | 310.3 MB | 53.2% | 95.8 to 96.5 | 93 s |
| Archive films (DivX AVI, Theora, MPEG-2, H.264; 240p to 480p) | 6 | 537.0 MB | 224.5 MB | 58.2% | 87.9 to 92.9, median 89.8 | 53 s |

Sizes on this page are in MB of 1,000,000 bytes.

AV1 NVENC, 10-bit, four encodes at once. Every audio track was kept (Big Buck Bunny's AC-3 5.1
included) and the original dates carried over. All 19 videos were smaller on the first encode,
so no quality retry ran. The first encode is checked for frames, length and kept streams, not
for a VMAF floor, and the Archive films show where that matters: old, grainy, low-resolution
films landed at VMAF 87.9 to 92.9, below the 93 the quality retry aims for. The interlaced
MPEG-2 film (`JoanAvoi1947.mpeg`) went from 248.8 to 48.3 MB.

## Audio and documents

| Set | Files | Saved | Notes | Time |
|---|---|---|---|---|
| FLAC (Internet Archive) | 20 | 2.2% | 18 smaller; decoded audio identical | 62 s |
| WAV (Internet Archive) | 6 | 22.7% | 4 became FLAC with decoded audio identical; 1 kept because FLAC could not carry its extra RIFF chunks; 1 is 32-bit float, which FLAC does not store | 10 s |
| MP3 (Internet Archive) | 20 | 0% | Only cover art is optimized in MP3; 2 files had any, already optimal | 1 s |
| PDF (arXiv) | 10 | 4.2% | 9 smaller, 4 of them with a lossy picture pass (lowest page SSIMULACRA2 93.2 to 95.1); text and vectors unchanged | 119 s for both PDF sets |
| PDF (scanned books) | 5 | 2.6% | 4 smaller, lossless | |

## Scope and limits

- Each row comes from a single wall-clock run on NVMe SSDs; libraries stored on HDDs spend more
  time on disk reads and writes, particularly during initial scans.
- Video timings cover AV1 NVENC (10-bit, 4 parallel jobs) on an RTX 5070 Ti. The CPU `x264`
  fallback path and older NVENC generations were not timed in this table.
- One-million-file queue scaling (memory per entry and preview latency) is measured separately
  with `cargo test --release queue_scale -- --ignored --nocapture` (`src/engine/queue.rs`).
