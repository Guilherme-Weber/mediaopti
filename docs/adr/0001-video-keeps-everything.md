# ADR 0001: A re-encoded video keeps everything besides its picture

## Status

Accepted

## Date

2026-11-17

## Context

A re-encode is accepted on its size, and a smaller file says nothing about what it lost.
Before this decision the result's tracks and tags were not compared with the original's,
audio could be converted to AAC to fit MP4, and MP4 output lost the recording date and iPhone
metadata (fixed in 3.0.11).

## Decision

Every encode maps all audio tracks, subtitles, attachments and cover pictures, keeps chapters,
and carries container tags over. Audio is copied as it is; integer PCM becomes FLAC, checked by
decoding. When MP4 cannot hold what the original has, the output is MKV. Before replacing, the
result is compared with the original: fewer tracks, subtitles, attachments, covers or chapters,
different tags, or a length shorter by more than one second fails the file.

Videos whose content cannot be carried over (Dolby Vision, HDR10+, QuickTime VR, a second
video track) are left as they are.

## Consequences

- Checked on 40 real videos: no false failures.
- Some outputs change container from MP4 to MKV.
- Covers, attachments and subtitles are copied, not optimized: a survey of 400 MP4 and 120
  other videos found none where optimizing them was worth it.

## Alternatives considered

- **Transcode audio to AAC to fit MP4.** Kept only as a retry when the first encode fails,
  with the channel count kept, and never for lossless audio (FLAC, ALAC, TrueHD, PCM and
  similar), which goes to the CPU encoder with its audio copied.
