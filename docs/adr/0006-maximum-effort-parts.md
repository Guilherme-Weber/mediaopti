# ADR 0006: Maximum effort keeps only ECT on PNG

## Status

Accepted

## Date

2026-11-11

## Context

imageopti, the Python predecessor, had a "max" level that added several slower optimizer steps
at once. Each step's gain had never been measured on its own.

## Decision

Each step was measured alone on random samples of the author's library (lossy pictures on).
Only ECT on PNG paid for its time, and it is the only step on by default:

| Step | Result | Kept |
|---|---|---|
| ECT on PNG | 80 real PNGs: -2.57% to -2.87%; Kodak set: 36.85% to 37.05%; about a quarter more time | Yes (`-6` since 2026-11-14, for speed) |
| oxipng `-o max` | +0.03 points, +77% time | No |
| pingo as a lossy PNG method | no gain | No |
| Every JPEG step (ECT `-9`, pingo lossless, more lossy searches) | no gain on 80 real JPEGs; the quality-50 search +65% time | No |
| Lossy PDF JPEGs below quality 85 | no gain on 21 PDFs | No |
| Re-encoding FLAC from libFLAC 1.4 or newer | -0.11%, under the replacement threshold for almost every file | No |
| flac `-e` | +0.02 points, 8x the time | No |

The Effort setting was removed; **Advanced options > Maximum-effort parts** turns each step on
or off for testing.

## Consequences

- Runs take the time of the measured default instead of every step.
- The history is unchanged: files done before are not redone.

## Alternatives considered

- **Keep every step.** Rejected: up to 8x the time for gains under 0.1 point.
