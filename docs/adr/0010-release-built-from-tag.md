# ADR 0010: Releases are built from the tag, with a pinned tools bundle

## Status

Accepted

## Date

2026-12-12

## Context

Until 3.6.3, `scripts/release.ps1` built the release zip on the development machine and
uploaded it: the published `mediaopti.exe` came from a local build, with nothing tying it to a
commit, and the tools in the zip came from that machine's Scoop folder and `bin\`.

The development methodology asks for releases built by CI from the tag, with a provenance
attestation, as compact-runner and wintop do. Their zips hold only their own executable.
mediaopti's zip also holds ffmpeg and eleven third-party tools (oxipng, ECT, mozjpeg, cjpegli,
gifsicle, ssimulacra2, FLAC, OptiVorbis, qpdf, MuPDF, 7-Zip), whose versions the app's settings
were measured with. CI cannot rebuild them as tested: cjpegli is built here from a google/jpegli
commit, the others come from Scoop at whatever version it has that day, and the full tests that
use them need an NVIDIA GPU, which the runners lack.

## Decision

The tools are pinned as one **tools bundle** and the app is built by CI:

- `scripts/tools-bundle.ps1 -Publish` packs the tools this machine tests with (everything in
  the release zip but `mediaopti.exe` and `LICENSE`) into `mediaopti-tools-<date>.zip`,
  uploads it as the only asset of a `tools-<date>` prerelease (never "latest", so the updater
  never sees it) and writes `tools-bundle.json`: the release, the asset name, the zip's SHA-256
  and the SHA-256 of every file in it. That file is committed through a pull request.
- `release.ps1` refuses to release when the tools here (those the full tests just ran with)
  differ from the pinned files, then merges the release pull request and pushes the `v<version>`
  tag.
- `.github/workflows/release.yml`, on the tag: runs the CI, builds `mediaopti.exe` from the tag
  (clean build, no cache, the same path remapping as before), downloads the bundle and checks
  its SHA-256 (`package.ps1 -ToolsBundle`), packages, writes the `.sha256`, attests the zip and
  the exe (`actions/attest-build-provenance`) and creates a draft release from the `release`
  environment, the only job that can write releases.
- `release.ps1` then checks the draft (its `.sha256`, `gh attestation verify` with the
  `release.yml` signer, and that every file but `mediaopti.exe` matches its local zip), sets the
  hand-written notes, keeps the `.pdb` from the workflow in `dist\symbols` and publishes the
  release as latest.

## Consequences

- Every published `mediaopti.exe` comes from a tagged commit on `main` through a public
  workflow, and anyone can check it with `gh attestation verify`.
- The tools in a release are byte for byte the ones the full test suite and real-file checks
  ran with, by SHA-256, wherever the zip is built.
- A tool update takes one more step: test it, then publish a new bundle and commit
  `tools-bundle.json` before the release (`check-tools.ps1` still says when one is due).
- Each bundle is a ~80 MB prerelease listed among the releases.
- The `.pdb` now comes from the CI build: the workflow keeps it as an artifact for 90 days and
  `release.ps1` copies it to `dist\symbols`; it is still never published.
- The full tests still run only on the development machine (`MEDIAOPTI_REQUIRE_TOOLS=1` in
  `release.ps1`); CI runs the tests that need no tools, as before.

## Reopen when

- the tools can be fetched reproducibly by CI (pinned downloads with hashes for every tool,
  and a jpegli release to build from), which would make the bundle a cache rather than a
  source, or
- a GPU runner becomes available for the full tests, or
- GitHub offers a better home for build inputs than a prerelease asset.
