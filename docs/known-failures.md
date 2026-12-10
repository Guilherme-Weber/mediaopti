# Known failures

Causes of failed files diagnosed in real runs (`%APPDATA%\mediaopti\logs\failures.log`). Start
with `scripts/log-summary.ps1 -Failures` to group entries by cause, then look the cause up
below. Every new entry records the `[<tag>] Failed on <file>: <reason>` line, root cause,
verification check, and fix.

Every counted failure is logged as `[<tag>] Failed on <file>: <reason>` (since 3.2.1; before,
video failures had other wordings, which `log-summary.ps1` still reads). Files a failure
"remembered in history" are not tried again: after fixing a false failure, their entries must
be removed from the history for them to be redone.

## Videos

### GIF "doesn't match the GIF (GIF N frames; video N-1 frames)": false, fixed in 3.2.1

- Seen: 11 GIFs on 2026-11-19 (Photoshop/After Effects exports), always exactly one frame
  and one frame's delay short.
- Cause: an application extension (XMP, ~17 KB) after the last picture. ffmpeg's GIF demuxer
  hands it over as one more packet, and `video_timing` counted packets. gifsicle and decoding
  both give N-1 frames: the video was right.
- Fix: a GIF's frames are counted by decoding (`-fps_mode passthrough -enc_time_base demux
  -c:v wrapped_avframe -f framecrc`). Test: `a_gif_with_data_after_its_last_frame_becomes_a_video`.

### "lost its tags (vbr peak, buffer average)" on WMV: false, fixed in 3.2.1

- Seen: 2 WMV (WMA audio, so the output is MKV) on 2026-11-19.
- Cause: the Matroska muxer writes a tag key's spaces as underscores (`VBR Peak` ->
  `VBR_PEAK`); the comparison wanted the same key. The values were kept.
- Fix: `ffmpeg::same_tag_key` treats space and underscore as the same. Test in
  `ffmpeg.rs` (`streams_lost` tags).

### "corrupt or unreadable, ffmpeg can't decode it (...)": real

- Seen: Indeo 5 AVI (`IV50`, 1998): "[indeo5] Corrupted tile data encountered!" on many
  frames. ffmpeg's Indeo 5 decoder doesn't handle every file; re-encoding would lose frames.
  Left as it is (remembered). Before 3.2.1 the line gave no reason.

### Animated WebP "doesn't match the WebP (...)": false, fixed in 3.5.2

- Seen: 4 VFR animated `.webp` stickers (`STK-*.webp`) on 2026-11-24.
- Cause: FFmpeg re-timed variable-frame-rate animated WebP frames to a constant frame rate when
  encoding to MP4, shifting frame count and duration.
- Fix: pass `-fps_mode passthrough -enc_time_base demux` for animated GIF and WebP inputs in
  `src/args.rs` across NVENC, `libx264`, and CPU fallback (verified 0.000 s error on all 4
  files).

### Xbox `.xmv` length shorter than header duration: false, fixed in 3.5.2

- Seen: 10 legacy Xbox `.xmv` videos on 2026-11-24 whose binary headers overstated their duration
  by ~2x compared to actual encoded packets.
- Cause: `streams_lost` compared the output duration only against the container header duration.
- Fix: when `length_short` triggers, `src/engine/video.rs` verifies real video and audio packet
  spans via stream-copy `framemd5` (`packet_timing` in `src/engine/ffmpeg.rs`) before rejecting
  the output.

### Quality retry "VMAF ... is below 93" on AVI, Ogg and MPEG-2 sources: false, fixed in 3.6.3

- Seen: not in a run log. Found while scoring the 2026-12-10 benchmark: the app's measurement
  of four Internet Archive films (DivX AVI, Theora, MPEG-2) read 27 to 91 per window where
  pairing each frame with its own gives 87 to 95. A quality retry on such a source was kept as "Video
  was not smaller ... (+N: VMAF x is below 93)" when its encode was fine.
- Cause: the measurement paired frames by timestamp, each side from its first frame. These
  demuxers start the picture's timestamps one frame late (MPEG-4 with B-frames in AVI), or the
  seek to a window lands the two files on different frames (interlaced MPEG-2: up to 8 frames
  apart), so every frame met its neighbour.
- Checked: per window, VMAF with the pairing that gives the best luma PSNR on a small copy
  matched the whole-file index pairing within 0.05 on 15 windows of 6 videos (4 Archive films,
  2 NASA MP4s, which keep their timestamp pairing).
- Fix: `vmaf::align_window` compares the timestamp pairing and index shifts -8..=8 in one
  pass at 640x360 and uses a shift only when it beats the timestamps by 0.1 dB
  (`choose_pairing`). Test: `vmaf_pairs_the_same_frames_when_timestamps_are_offset`; real pairs:
  `vmaf_of_real_pairs` (opt-in).

## Not failures

- `Could not remove temporary file ... (still open by another process: os error 32)`: an
  ffmpeg that was still quitting. Found by the 2026-11-19 review: on Stop/Pause the VMAF
  measurement was killed but not waited for (fixed in 3.2.1: `child.kill().await`). If it
  still shows, look for another process that isn't waited for. The next scan's cleanup
  removes the file (`settle_orphan_temp`).
- `Kept ...: it holds a QuickTime VR panorama`: left alone on purpose (re-encoding destroys
  the panorama).
- `Video was not smaller ... VMAF NN is below 93`: the quality floor did its job.

## Documents (2026-11-15)

- `could not start ...: The paging file is too small (os error 1455)` / `Insufficient system
  resources (1450)` / `Insufficient quota (1453)`: commit memory ran out (big lossy PDF
  searches in parallel). Since 3.1.0 these are `ToolUnavailable`, never remembered, and big
  searches wait for memory.

## Images (2026-11-23)

### `could not start ...\tools\beeim.exe: ... virus or potentially unwanted software (os error 225)` / `cannot find the file specified (os error 2)`

- Seen: 21x `os error 225` (20 PNG + 1 BMP) followed by `os error 2` on BMPs during a large
  parallel image run on 2026-11-23.
- Cause: Windows Defender flagged and quarantined `%APPDATA%/mediaopti/tools/beeim.exe` mid-run
  (false positive). After 20 consecutive PNG failures (`TOOL_FAILURES_TO_STOP`), the remaining
  PNGs were cleanly dropped from that run (`left for the next run`), while BMPs kept hitting
  `os error 2` when converting BMP -> PNG and invoking `beeim`.
- Classification: `ToolUnavailable` ("a tool problem, not the file's: tried again next run"),
  so zero files were remembered as broken in history.
- Fix: add a Windows Defender folder exclusion for `%APPDATA%\mediaopti\tools`, restore
  `beeim.exe` (or let `mediaopti` re-download it / copy it back from `bin/beeim.exe` on next
  start), and start another run so all failed and deferred PNG/BMP files retry cleanly.

### "not enough memory; left as it was, tried again next run" on PNGs with >8 MB XMP (`iTXt`): false, fixed in 3.5.0

- Seen: 2 Division 2 mobile wallpaper PNGs on 2026-11-24 (~1.3 MB pixels + 10.8 MB Adobe Photoshop
  `DocumentAncestors` bloat inside an uncompressed `iTXt` chunk), with >20 GB RAM free.
- Cause: `libpng` (used by `ssimulacra2`) caps ancillary metadata chunks at
  `PNG_USER_CHUNK_MALLOC_MAX` (8 MB) and prints `libpng warning: iTXt: out of memory` to stderr
  while still decoding all pixels and exiting 0 with the exact score. `ran_out_of_memory`
  matched `"out of memory"` on stderr even when `success == true`.
- Fix: `ran_out_of_memory` in `src/tools.rs` ignores `libpng warning:` lines when the tool
  exited successfully (`success == true`), while still catching `libpng error:` and ffmpeg
  `get_buffer() failed` OOMs. Test: `running_out_of_memory_is_recognised`.
