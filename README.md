<div align="center">
  <img src="assets/icon.png" alt="mediaopti icon" width="84" height="84" />
  <h1>mediaopti</h1>
  <p><strong>Shrink a media library of a million files without trusting any encoder: every replacement is verified and crash-safe, and the original goes to the Recycle Bin.</strong></p>

  <p>
    <a href="https://github.com/Guilherme-Weber/mediaopti/releases/latest"><img src="https://img.shields.io/github/v/release/Guilherme-Weber/mediaopti?style=flat-square" alt="Latest release" /></a>
    <a href="https://github.com/Guilherme-Weber/mediaopti/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Guilherme-Weber/mediaopti/ci.yml?branch=main&style=flat-square&label=CI" alt="CI status" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/github/license/Guilherme-Weber/mediaopti?style=flat-square" alt="MIT license" /></a>
    <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D4?style=flat-square" alt="Windows 10/11 x64" />
    <img src="https://img.shields.io/badge/rust-1.100-orange?style=flat-square" alt="Rust 1.100" />
  </p>

  <p>
    <strong>English</strong> · <a href="README.pt-BR.md">Português (Brasil)</a>
  </p>
</div>

<p align="center">
  <img src="docs/images/queue.png" alt="mediaopti Queue page showing 26 files staged across Videos, Audio, Documents, and Images in processing order" width="100%" />
</p>

`mediaopti` is a Windows desktop app in Rust and Slint for shrinking large libraries of videos, pictures, audio, and documents. It drives FFmpeg (NVENC or x264), oxipng, ECT, pingo, beeim, jpegtran, jpegli, gifsicle, FLAC, OptiVorbis, qpdf, MuPDF, and 7-Zip through one staged queue, replacing a file only when the output is smaller and passes verification.

Lossless steps must decode to identical pixels or audio samples. Lossy pictures must meet a measured SSIMULACRA2 floor of 93 by default (85 or 80 if selected). Re-encoded videos must keep every audio track, subtitle, attachment, cover, chapter, container tag, and HDR10 metadata, and any stronger retry when the first encode is not smaller must keep VMAF at 93 or above. **Status:** stable, maintained with bug fixes and tool updates.

<details>
<summary><strong>More screenshots: Settings page</strong></summary>

<p><strong>Settings page</strong>, lower part: PDF quality, the lossless conversions (on by default), the optional RAR to 7z conversion (off by default), where replaced originals go, and the work folders. Above it are the per-type toggles, the NVENC/x264 encoder controls, the VMAF retry floor, the animated GIF threshold and the SSIMULACRA2 image quality levels.</p>
<p><img src="docs/images/settings.png" alt="mediaopti Settings page" width="100%" /></p>

</details>

## Why mediaopti

Picture optimizers, batch compressors, and video transcoders each cover part of a library. `mediaopti` treats the whole library as one unit of work where a tool's exit code is never trusted on its own:

| Capability | `mediaopti` | Pinga / pingo | FileOptimizer | HandBrake / Tdarr |
| --- | --- | --- | --- | --- |
| Media scope in one staged queue | Video, pictures, audio, documents | Pictures (PNG, JPEG, WebP) | Many formats (incl. EXE, 7Z, GZ) | Video only |
| Lossless pixel / audio verification | Yes (row-streamed PNG, decoded audio, ZIP CRCs) | No | No | No |
| Measured perceptual quality floor | Yes (SSIMULACRA2 ≥ 93/85/80; VMAF ≥ 93/95) | Quality slider (no floor check) | Lossless default | Manual / plugin |
| Keeps EXIF, HDR10, gain maps, and trailers | Yes (by default; preserves Samsung SEF metadata) | Strips by default | Strips by default | Configurable (video) |
| Crash-safe replacement journal + ADS | Yes (durable journal + Recycle Bin or backup) | Direct overwrite | Direct / Recycle Bin | Direct / staging |
| Content-hash history (moved/copied files) | Yes (SHA-256 path + BLAKE2b-128 content; 1M queue) | No | No | Tdarr DB / HandBrake no |

### When to use something else

- **[Pinga](https://css-ig.net/pinga) or [pingo](https://css-ig.net/pingo):** you only optimize PNG and JPEG files, or want WebP output. `mediaopti` uses pingo internally and never converts pictures to WebP, AVIF, or JPEG XL ([ADR 0005](docs/adr/0005-no-new-picture-formats.md)).
- **[FileOptimizer](https://nikkhokkho.sourceforge.io/?page=FileOptimizer):** you need formats `mediaopti` intentionally skips, such as executables (EXE, DLL) or 7Z and GZ archives.
- **[HandBrake](https://handbrake.fr):** you want to tune each video encode by hand, or run on macOS or Linux.
- **[Tdarr](https://github.com/HaveAGitGat/Tdarr):** you transcode across multiple machines or in Docker using custom plugin flows.

## Measured results and safety

Benchmark numbers below come from public and real-world corpora on Windows 11 x64 (Ryzen 7 5700X3D, RTX 5070 Ti, NVMe SSDs) with default settings. Full tables, comparison runs against pingo 1.29 rc3 and FileOptimizer 18.10, and the SHA-256 corpus manifest are in [docs/benchmarks.md](docs/benchmarks.md).

- **Video (AV1 NVENC 10-bit):** 10 NASA H.264 originals shrank `81.7%` (2,203.8 MB to 404.0 MB in 110 s) at median VMAF `95.5` (range `92.8–97.5`); 3 Blender films shrank `53.2%` at VMAF `95.8–96.5`; 6 Internet Archive films (DivX AVI, Theora, MPEG-2) shrank `58.2%` at VMAF `87.9–92.9`.
- **Animated GIFs:** 15 Wikimedia Commons GIFs shrank `89.3%` (10 over 1 MB became AV1 MP4 with exact frame count and timing, median VMAF `96.1`).
- **Pictures with metadata intact:** 40 Wikimedia Commons PNGs shrank `20.8%` (SSIMULACRA2 min `92.9`, median `100`); 24 Kodak PNGs shrank `36.9%` (min `92.9`, median `93.3`). On 40 phone JPEGs, `mediaopti` kept every EXIF block and all 15 Ultra HDR gain maps (which pingo and FileOptimizer stripped) and shrank 8 Samsung Galaxy S20 photos by `7.2%` with their SEF metadata trailer restored byte for byte. On 71 camera originals from about 40 makers, its picture data came out the same size as pingo's and FileOptimizer's lossless output; their larger saving is the metadata and Multi-Picture previews they removed.
- **Crash-safe commit and drive guard:** every replacement flushes the candidate to disk, copies Windows alternate data streams (such as Mark of the Web), writes a durable line to `pending-replacements.txt`, and moves the original to the Recycle Bin or a mirrored backup folder. `--start` refuses to start unattended on a drive root (`C:\`, `\`), and **Start** prompts before touching a whole drive.
- **Verified builds:** 210 active tests (including end-to-end FFmpeg, NVENC, and image checks where missing tools fail under `MEDIAOPTI_REQUIRE_TOOLS=1`), 15 opt-in hardware/benchmark tests, Clippy with `-D warnings`, and `cargo audit` on every push and release.

## Installation

1. Download `mediaopti-<version>-win64.zip` from [GitHub Releases](https://github.com/Guilherme-Weber/mediaopti/releases/latest), extract it anywhere, and run `mediaopti.exe`.
2. On first start, `mediaopti` downloads `pingo` and `beeim` from their author's site (`css-ig.net`) into `%APPDATA%\mediaopti\tools`; their licence forbids bundling them. Every other tool ships inside the zip.
3. Future updates install in place via **About > Update and restart**, which verifies the release zip's SHA-256 against GitHub's published digest and swaps program files all-or-nothing while keeping settings and history.

> [!NOTE]
> `mediaopti.exe` is not Authenticode-signed, so Windows SmartScreen may show an unknown publisher warning on first launch.

<details>
<summary><strong>Verify the download before running</strong></summary>

Every release after 3.6.3 is built from its tagged commit by a public GitHub Actions workflow and
comes with a `.sha256` file and a provenance attestation.

```powershell
# Compare the local zip SHA-256 against the .sha256 file and the asset digest on the release page
(Get-FileHash mediaopti-<version>-win64.zip -Algorithm SHA256).Hash
# Check that the zip was built by this repository's release workflow (GitHub CLI)
gh attestation verify mediaopti-<version>-win64.zip --repo Guilherme-Weber/mediaopti
```

</details>

## Requirements and supported formats

| Component | Requirement | Notes |
| --- | --- | --- |
| OS | Windows 10 or 11 (64-bit) | Native Win32 + Slint desktop app; no admin rights required. |
| Video encoding | NVIDIA GPU with NVENC (RTX 40+ for AV1) | HEVC and H.264 NVENC work on older NVIDIA GPUs; `x264` on CPU works on any machine. |
| Bundled tools | Included in release zip | FFmpeg, oxipng, ECT, mozjpeg (`jpegtran`/`cjpeg`/`djpeg`), cjpegli, gifsicle, libjxl (`ssimulacra2`), FLAC, OptiVorbis, qpdf, MuPDF, 7-Zip. |
| Optional download | `pingo` and `beeim` | Fetched on first start from `css-ig.net` into `%APPDATA%\mediaopti\tools` (checked weekly; installed only when clicked). |

| Type | Extensions | Method |
| --- | --- | --- |
| Video | `mp4`, `mkv`, `mov`, `avi`, `wmv`, `webm`, `flv`, `m4v`, `mts`, `m2ts`, `ts`, `3gp`, `mpg`, `mpeg`, `ogv`, `asf`, `bik`, `xmv`, `pss`; animated `gif` and `webp` | NVENC AV1, HEVC, or H.264, or `x264` |
| Pictures | `png`, `jpg` (`jpeg`, `jpe`, `jfif`), `gif`, `bmp`, `tga` | oxipng, ECT, pingo, beeim, jpegtran, jpegli, gifsicle |
| Audio | `flac`, `mp3`, `ogg`, `oga`, `opus`, `wav`, `m4a` (ALAC), `aif`, `aiff`, `aifc`, `ape`, `wv`, `tta` | FLAC, OptiVorbis; cover art via the picture pipeline |
| Documents | `pdf`, `docx`, `xlsx`, `pptx`, `docm`, `xlsm`, `pptm`, `odt`, `ods`, `odp`, `odg`, `epub`, `cbz`, `cbr`, `zip`, `rar` (opt-in) | qpdf, MuPDF, 7-Zip, ECT; embedded pictures via the picture pipeline |

Switchable lossless conversions (enabled by default in **Settings**): WAV, AIFF, ALAC, APE, WavPack, and TTA to FLAC; BMP and TGA to PNG; CBR to CBZ. RAR to 7z is opt-in. See [docs/formats.md](docs/formats.md) for per-format checks and exclusions.

## Quick start and CLI

1. On the **Queue** page, choose folders or drag files and folders onto the window.
2. Click **Start**. Stages run in bottleneck order: GPU videos, then audio and documents, then pictures across all free CPU cores.
3. **Pause** stops active encoders cleanly (asking NVENC to quit with `q`, never killing it) and resumes videos from their last finished step; **Stop** leaves unfinished originals untouched.

```powershell
mediaopti.exe [--start] [--page=settings|about|advanced] [folder]
```

`--start` runs immediately with saved settings for Task Scheduler automation (never on a drive root, where the folder loads without starting). For libraries of hundreds of thousands of files, switch **Replaced originals** in **Settings** to **Move to a backup folder** instead of the Recycle Bin.

## Documentation

| Document | Contents |
| --- | --- |
| [docs/benchmarks.md](docs/benchmarks.md) | Corpus results, comparison vs pingo and FileOptimizer, quality scoring, and reproduction commands |
| [docs/how-it-works.md](docs/how-it-works.md) | Staged pipeline, `ResourceBudget` admission, verification rules, crash recovery, and history format |
| [docs/formats.md](docs/formats.md) | Per-format methods, checks, conversions, and files intentionally left untouched |
| [docs/user-guide.md](docs/user-guide.md) | Queue controls, CLI flags, every setting, Advanced options, and `%APPDATA%\mediaopti` files ([in Portuguese](docs/pt-BR/user-guide.md)) |
| [docs/adr/](docs/adr/) | Nine Architecture Decision Records (ADRs) documenting measured trade-offs and rejected ideas |
| [docs/known-failures.md](docs/known-failures.md) | Real-run failure causes, log signatures, and fixes |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Build setup, test suites, safety invariants, and release process |
| [GLOSSARY.md](GLOSSARY.md) | Domain terms used in the code and the docs, with their Rust identifiers |
| [SECURITY.md](SECURITY.md) | Supported versions, trust boundaries, updater checks, and vulnerability reporting |
| [CHANGELOG.md](CHANGELOG.md) | Release history |

## Data and network

Settings, history, journal, and logs live in `%APPDATA%\mediaopti`. The app contacts only two hosts: GitHub (release checks and SHA-256-verified updates) and `css-ig.net` (downloading `pingo` and `beeim` and checking weekly for updates). It sends no telemetry. See [SECURITY.md](SECURITY.md) for the trust model and reporting process.

## Building from source

Requires Windows 10/11 x64, Rust (MSVC; `rust-toolchain.toml` pins the version), Visual Studio C++ build tools, and Scoop. Full instructions, tool setup, and opt-in tests are in [CONTRIBUTING.md](CONTRIBUTING.md).

```powershell
powershell -ExecutionPolicy Bypass -File scripts/fetch-ffmpeg.ps1
powershell -ExecutionPolicy Bypass -File scripts/fetch-tools.ps1
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

## Credits and license

`mediaopti` grew out of [batchviproc](https://github.com/kachurovskiy/batchviproc) by Maxim Kachurovskiy and is distributed under the [MIT License](LICENSE). FFmpeg and the bundled tools keep their own licences, listed in `THIRD-PARTY.txt` inside the release zip.

App icon: [Media icons created by Flat Icons - Flaticon](https://www.flaticon.com/free-icons/media), used under the Flaticon licence.

Developed with the help of [Claude Code](https://www.anthropic.com/claude-code).
