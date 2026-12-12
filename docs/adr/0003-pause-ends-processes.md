# ADR 0003: Pause ends every process; videos resume from their last step

## Status

Accepted

## Date

2026-11-16

## Context

Pause suspended the running processes. A suspended encoder or picture search still holds its
memory, GPU memory and open files, so pausing to play a game freed nothing.

## Decision

Pause ends every running process and puts its file back at the front of the queue. A video
keeps each finished step: the preset encode's outcome and every quality-retry measurement,
with the best output and an unmeasured output parked under reserved temporary names. On
resume, the retry replays those steps and continues from the last one. CPU jobs restart, which
takes seconds.

## Consequences

- Pause releases memory and GPU memory at once.
- A resumed video produces a byte-identical result (checked by a test that pauses during a
  quality retry).
- Parked outputs left over at the end of a batch are removed.

## Alternatives considered

- **Keep suspending.** Rejected: nothing is released.
- **Restart videos from the beginning.** Rejected: a long video's quality retries take many
  minutes each.
