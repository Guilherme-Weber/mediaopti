# ADR 0007: A picture job uses every thread, bounded by memory

## Status

Accepted

## Date

2026-11-20

## Context

The rule was one thread per file and never more tools at once than CPU slots. Large PNGs then
ran for minutes on one thread while other slots sat idle at the end of a batch.

## Decision

The number of files at once stays the slot count (every core but one). Within a picture job,
the tools run on every thread at below-normal priority, and the lossy methods search side by
side. Memory decides how far: oxipng needs about 17 bytes per pixel for its first thread and
about 1.75 more per extra thread, and a job may only use what free memory beyond a 2 GB reserve
allows. What a job takes beyond one thread is promised in a shared counter, so jobs starting
together do not count on the same free memory.

## Consequences

- 5 large PNGs: 733 s with one thread, 524 s with three lent slots each.
- The CPU is deliberately oversubscribed; the "never more tools than slots" rule now holds for
  memory, not threads.
- oxipng and ECT give byte-identical output with any thread count.

## Alternatives considered

- **One thread per job.** The 733 s baseline above.
- **Every thread with no memory bound.** Rejected: with 15 workers starting together, each
  could plan on the same free memory (about 1.3 GB each on large pictures).
