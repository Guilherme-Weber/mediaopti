# Decisions

Each record states one decision, the measurement or constraint behind it, and what it costs.
Accepted records are not edited; a changed decision gets a new record that supersedes the old
one.

| Record | Decision | Status |
|---|---|---|
| [ADR-001](ADR-001-video-keeps-everything.md) | A re-encoded video keeps everything besides its picture | Accepted |
| [ADR-002](ADR-002-never-kill-nvenc.md) | NVENC encodes are asked to quit, never killed | Accepted |
| [ADR-003](ADR-003-pause-ends-processes.md) | Pause ends every process; videos resume from their last step | Accepted |
| [ADR-004](ADR-004-picture-quality-floor.md) | Pictures default to SSIMULACRA2 93, with 85 and 80 as options | Accepted |
| [ADR-005](ADR-005-no-new-picture-formats.md) | No conversion to WebP, AVIF or JPEG XL | Accepted |
| [ADR-006](ADR-006-maximum-effort-parts.md) | Maximum effort keeps only ECT on PNG | Accepted |
| [ADR-007](ADR-007-every-thread-per-picture.md) | A picture job uses every thread, bounded by memory | Accepted |
| [ADR-008](ADR-008-measured-not-adopted.md) | Optimizations measured and not adopted | Accepted |
