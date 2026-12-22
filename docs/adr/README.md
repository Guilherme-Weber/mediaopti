# Architecture decision records

Each record states one decision, the measurement or constraint behind it, and what it costs.
Accepted records are not edited; a changed decision gets a new record that supersedes the old
one.

Records are numbered `NNNN-title.md`. Until 2026-12-12 they lived in `docs/decisions/` as
`ADR-NNN-title.md`; the move changed only their numbers, headings and links. Records from 0009
on also say when to reopen them.

| Record | Decision | Status |
|---|---|---|
| [0001](0001-video-keeps-everything.md) | A re-encoded video keeps everything besides its picture | Accepted |
| [0002](0002-never-kill-nvenc.md) | NVENC encodes are asked to quit, never killed | Accepted |
| [0003](0003-pause-ends-processes.md) | Pause ends every process; videos resume from their last step | Accepted |
| [0004](0004-picture-quality-floor.md) | Pictures default to SSIMULACRA2 93, with 85 and 80 as options | Accepted |
| [0005](0005-no-new-picture-formats.md) | No conversion to WebP, AVIF or JPEG XL | Accepted |
| [0006](0006-maximum-effort-parts.md) | Maximum effort keeps only ECT on PNG | Accepted |
| [0007](0007-every-thread-per-picture.md) | A picture job uses every thread, bounded by memory | Accepted |
| [0008](0008-measured-not-adopted.md) | Optimizations measured and not adopted | Accepted |
| [0009](0009-in-tree-fuzz-harness.md) | Parsers are fuzzed by an in-tree harness, not cargo-fuzz | Accepted |
| [0010](0010-release-built-from-tag.md) | Releases are built from the tag, with a pinned tools bundle | Accepted |
| [0011](0011-images-at-once-is-a-setting.md) | Images at the same time is a setting, bounded by memory | Accepted |

New record: copy the headings of a recent one (with "Reopen when"), take the next number, and
add it to this table.
