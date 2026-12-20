# Formats

What mediaopti does with each kind of file, how the result is checked, and what it leaves
alone. The settings named here are described in the [user guide](user-guide.md); the checks
themselves in [How it works](how-it-works.md).

A result replaces the original only when it is smaller and passes its check.

## Video

**Extensions:** mp4, mkv, mov, avi, wmv, webm, flv, m4v, mts, m2ts, ts, 3gp, mpg, mpeg, ogv,
asf, bik, xmv, pss; animated GIF and WebP.

**Method:** FFmpeg with NVENC (AV1, HEVC or H.264) or x264 on the CPU. When the first encode is
not smaller, stronger settings are tried, each kept only at VMAF 93 or more. **Settings**
offers VMAF 95 instead, or no retry (the preset encode only). Videos too small for NVENC go
straight to x264.

**Kept:** every audio track, subtitle, attachment, cover picture and chapter; container tags
such as recording date, place and camera; HDR10 transfer and mastering metadata. Audio is
copied as it is, except integer PCM, which becomes FLAC (checked by decoding). When MP4 cannot
hold what the original has, the result is MKV.

**Checked before replacing:** the result must have as many tracks, subtitles, attachments,
covers and chapters, the same tags, and a length no shorter by more than one second (or 1%
for containers that only estimate their length, such as MPEG-TS and AVI).

**Left as they are:** Dolby Vision, HDR10+ and QuickTime VR videos; videos with a second video
track; videos with data tracks such as GoPro telemetry, unless **Remove data tracks** is on.

**Animated GIF and WebP:** they go through the video path, and the video must keep the same
frame count and length within half a frame. An animated GIF over 1 MB (configurable) whose
video is not smaller is optimized as a picture with gifsicle instead; smaller and still GIFs
are always treated as pictures. A GIF the video path fails on is left as it is.

## Pictures

**Extensions:** png, jpg (also jpeg, jpe, jfif), gif; bmp and tga when conversions are on.

**Lossless:** beeim (or pingo), oxipng and ECT for PNG; jpegtran and ECT for JPEG; gifsicle for
GIF. The result must decode to identical pixels at the original bit depth.

**Lossy:** for PNG, beeim's quantizer and predictor searches and pingo; for JPEG, jpegli,
mozjpeg and pingo. Each candidate is
scored with SSIMULACRA2 against the original and must reach the floor chosen under
**Images**: 93 (default, visually lossless), 85 or 80. The log shows the score of each lossy
result. Only grey and three-component JPEGs are re-encoded; CMYK JPEGs stay lossless.

**Kept:** colour profiles, rotation, and the text and metadata chunks, unless **Remove
metadata** is on (colour and rotation are kept even then).

**Left as they are:** pictures with data after their end, such as motion photos, Ultra HDR
gain maps, MPO second pictures and game cards that carry data after the image. One exception:
a Samsung trailer that holds only metadata (such as the capture time, 98 bytes on Samsung phone
photos) is set aside, the picture is optimized, and the trailer is put back byte for byte.
Samsung motion photos, whose trailer holds a video, stay as they are.

**Conversion:** BMP and TGA to PNG, pixel-identical, then the PNG steps above.

## Audio

| Extension | What is done | Check |
|---|---|---|
| flac | Cover art optimized; files from older encoders re-encoded with the current FLAC | Decoded audio identical |
| mp3 | Cover art (APIC) optimized | Audio frames unchanged |
| ogg, oga | Repacked by OptiVorbis | Decoded audio identical |
| opus | Cover art optimized; audio pages copied unchanged | Audio pages unchanged |
| wav (integer PCM) | Converted to FLAC when conversions are on | Decoded audio identical |
| m4a (ALAC), aif, aiff, aifc, ape, wv, tta | Converted to FLAC when conversions are on and the FLAC is smaller; tags and cover art kept | Decoded audio identical |

Cover art follows the picture floor chosen under **Images**. An m4a holding AAC is lossy and
left alone.

## Documents

| Extension | What is done |
|---|---|
| pdf | Rewritten by qpdf; embedded JPEGs re-optimized losslessly. With the **PDF** option and lossy pictures on, pictures are also re-encoded lossily and every page is rendered with MuPDF and compared to the original page at SSIMULACRA2 93 or more. |
| docx, xlsx, pptx, docm, xlsm, pptm, odt, ods, odp, odg, epub | The zip is repacked and the pictures inside are optimized losslessly. |
| cbz | The zip is repacked; the pictures follow the **Images** setting, lossy included. |
| cbr | Converted to CBZ with 7-Zip when conversions are on, then as CBZ. |
| rar | Only with **RAR → 7z** on (off by default): repacked as a solid 7z (LZMA2, `-mx=9`, two threads) when smaller. 7-Zip unpacks it (checking each file's CRC or BLAKE2), each file is read back against the RAR's listing, the 7z is tested and must list the same paths, sizes and CRCs, and keep the folders. Left alone: several volumes, a recovery record, a lock or authenticity record, comments, links, NTFS streams, encryption, or too little free space to unpack it. |
| zip | Recompressed losslessly with ECT at maximum Deflate effort. |

A repacked archive is reopened and every entry read back: names, order, storage method and
CRCs must match what was expected. Text and vector drawings are never changed. Encrypted and
digitally signed files are left alone.

## Never processed

TIFF, PSD, HEIC, AVIF, JPEG XL, RAW camera files, and anything not listed above.
mediaopti never converts pictures to WebP, AVIF or JPEG XL.
