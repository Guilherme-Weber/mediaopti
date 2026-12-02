# ADR-002: NVENC encodes are asked to quit, never killed

## Status

Accepted

## Date

2026-11-16

## Context

Stop and Pause used to end FFmpeg with `TerminateProcess`. During tests, killing NVENC encodes
mid-frame made the NVIDIA driver reset the GPU (event `nvlddmkm` 153) within three kills. Once,
after many kills under memory exhaustion, the card was disabled (Device Manager code 43) until
a reboot.

## Decision

An encoder is asked to quit by sending `q` on FFmpeg's standard input, resuming it first if it
is suspended. It is killed only if it has not exited after a grace period. Closing the app
waits for running encoders to quit. An encode that exits after a stall-quit counts as a
failure, because its output is cut off.

## Consequences

- Checked with 40 Stop and Pause quits: no driver events.
- Stop takes up to a few seconds longer while encoders finish their frame.
- Tests that kill encoders on purpose run only with the user's agreement.

## Alternatives considered

- **Kill immediately.** Rejected: driver resets, as above.
- **Suspend instead of ending.** Rejected for Pause: a suspended encoder keeps its GPU and
  system memory; see [ADR-003](ADR-003-pause-ends-processes.md).
