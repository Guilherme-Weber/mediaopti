# ADR 0011: Images at the same time is a setting, bounded by memory

## Status

Accepted. Changes one point of [ADR 0007](0007-every-thread-per-picture.md): the number of files
at once is no longer always the slot count.

## Date

2026-12-21

## Context

The number of files at once was fixed at every core but one. The user wants to choose it, up to
200, with memory still deciding how many really run.

The memory check at a job's start (2 GB free, plus 512 MB for each job let in within the last
second) was made for about 15 jobs. An image's lossy search takes its memory seconds later
(about 150 bytes per pixel), so a check at the start alone would let far more jobs in than fit,
and running out of commit memory aborts the whole process.

## Decision

- **Images at the same time** (`Options::cpu_jobs`): automatic, or 1 to 200.
- Up to the automatic count, jobs start as before.
- Beyond it, an image starts only when free memory covers the most it may take, the most every
  other running job may take, all memory already promised, and a 2 GB reserve. That memory is
  held until the image is done (`ResourceBudget::admit_extra_cpu`). The lower of free RAM and
  free commit counts, so the page file is not filled.
- One worker at a time holds a file and waits for its memory; the others wait without one.
- Audio, documents, and pictures whose search already waits for a turn of its own (from 4 GB)
  never run beyond the automatic count. The slots beyond it are not lent to comics and PDFs.

## Consequences

- The estimate is deliberately high: memory a job already uses is counted twice (as used and as
  held). Large pictures seldom go beyond the automatic count; small ones do.
- More images than cores do not make the CPU faster. Measured on 400 real pictures (129 MB, median
  0.7 MP, largest 36 MP) with 16 threads and about 16 GB of free RAM, three runs each: 186-198 s
  automatic, 191-200 s with 200 chosen, with the same files written. In the run that counted them, up to 64 ran at once
  (17 on average) and at least 12.4 GB of RAM stayed free. So the default stays automatic.

## Alternatives considered

- **Raise the slot count only.** Rejected: the check at the start does not see the memory the
  searches take later.
- **A turn for every lossy search.** Rejected: it would also slow the automatic count down.

## Reopen when

Per-job memory is measured while running, so the double count can go.
