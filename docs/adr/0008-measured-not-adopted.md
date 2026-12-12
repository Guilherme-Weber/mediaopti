# ADR 0008: Optimizations measured and not adopted

## Status

Accepted

## Date

2026-11-17

## Context

Several optimizations looked promising and were benchmarked on the author's library before
deciding. This record keeps the numbers so they are not measured again.

## Decision

None of the following is part of mediaopti:

| Idea | Measurement | Why not |
|---|---|---|
| Lossy GIF (gifsicle `--lossy`) | Two samples, small GIFs and GIFs of 12 to 51 MB: about -0.5%, against -0.1 to -0.2% lossless | Too little for a lossy change |
| flexiGIF after gifsicle `-O3` | 53 random GIFs: -1.94% more, only on the 16 small ones that finished; 27 GIFs of about 650 KB or more did not finish in 300 s | Too slow for the gain |
| Re-encoding JPEG 2000 pictures in PDFs | Scanned manuals hold lossy JPEG 2000 at about 1.3 bits per pixel; jpegli needs 2 to 3 times the size for SSIMULACRA2 93, and re-encoding to JPEG 2000 scores 66 at the same size | Larger or worse |
| Lossy re-encoding of music | Not worth it to the owner; FLAC files stay lossless | Owner's choice |
| A duplicate-file report | Built, then removed | Planned as a separate tool |

## Consequences

- GIFs are optimized losslessly or become video.
- PDFs made of JPEG 2000 scans gain only from the lossless qpdf rewrite.
