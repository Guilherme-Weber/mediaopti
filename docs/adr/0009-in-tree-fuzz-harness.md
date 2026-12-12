# ADR 0009: An in-tree fuzz harness, not cargo-fuzz

## Status

Accepted

## Date

2026-12-12

## Context

mediaopti reads data that other programs and files hand it: picture and audio headers
(PNG chunks, JPEG segments and trailers, GIF and WebP headers, FLAC PICTURE blocks, MP3 APIC
frames), ffmpeg's stream listings and logs, libvmaf's JSON, 7-Zip's listing of a CBR, its own
history and journal files after a crash, and GitHub's release answer. None of these parsers
was fuzzed.

The development methodology suggests `cargo-fuzz` (libFuzzer with AddressSanitizer) for such
parsers; compact-runner uses it. cargo-fuzz builds the fuzz targets against a library crate,
and needs a nightly toolchain, a second `Cargo.lock` and, on Windows, a crash hook in every
target (a panic exits through `__fastfail` and libFuzzer saves no input). mediaopti is a single
binary crate (`src/main.rs` declares every module; the Slint UI is compiled into it), so
cargo-fuzz would first need a split into a library and a thin binary.

wintop faced the same question and kept an in-tree harness (its ADR 0008): its parsers reached
90 to 100% of their regions without coverage guidance.

## Decision

Fuzz with an in-tree harness, `src/fuzz.rs` (test builds only): a SplitMix64 generator,
mutations of valid seeds (bit flips, edge values in 2 and 4-byte fields in both byte orders,
small steps on lengths, copied runs, cuts and extensions) and text mutations with the tokens
of the formats read (ffmpeg, 7-Zip, the journal, JSON). Each target is a `fuzz_*` test next to
its parser and checks the parser's invariants, not only the absence of a panic.

- Every `cargo test` runs 20 thousand iterations per target with a fixed seed (under a second
  in all).
- `.github/workflows/fuzz.yml` runs 2 million per target every week in the `fuzz` profile
  (optimized, overflow checks and debug assertions on), with the run id as the seed.
- A failure prints the target, the seed, the iteration and the input in hex; the fixed input
  becomes a unit test next to the parser.

## Consequences

- No nightly toolchain, no `fuzz/` crate, no second lock file; the harness runs on the pinned
  stable toolchain and the regular CI image.
- The parsers are safe Rust (`#![deny(unsafe_code)]` outside the Win32 adapters), so
  AddressSanitizer would mostly watch the standard library; what fuzzing can still find here is
  panics, overflows (caught by the `fuzz` profile) and broken invariants.
- Without coverage guidance, deep states are reached only from the seeds: each target starts
  from valid inputs taken from its unit tests, and a new branch in a parser deserves a seed.
- Parsers that only take a file path (PNG `info`, `trailing_data`, the update zip itself) are
  fuzzed through their in-memory cores where they have one (`chunks`, `entry_path`) and
  otherwise covered by unit tests.

## Reopen when

- mediaopti is split into a library and a binary for another reason (then cargo-fuzz costs
  only the `fuzz/` crate), or
- a parser gains `unsafe` code or a native dependency, where AddressSanitizer pays off, or
- a parser bug is found in the field that the harness, given a seed near it, did not reach.
