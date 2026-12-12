//! Video stream metadata, encoding plan, ffmpeg command-line construction, and
//! pure ADR 0001 verification checks.

use std::path::{Path, PathBuf};

use crate::args::{ext_lower, is_animated_picture, Options, VideoEncoder};
use crate::format::REMUX_TO_MP4_EXTS;

/// What a video file holds besides its main picture, as `ffmpeg -i` lists it: carried into
/// the new version and checked there (nothing may be lost on the way).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Streams {
    pub audio: usize,
    /// Each audio track's codec and channel count, in order.
    pub audio_codecs: Vec<String>,
    pub audio_channels: Vec<u32>,
    /// Subtitle codecs (`subrip`, `ass`, `mov_text`, `hdmv_pgs_subtitle`...).
    pub subtitles: Vec<String>,
    /// Attachments (fonts and pictures in MKV).
    pub attachments: usize,
    /// Input indexes of cover pictures (`attached pic` video streams).
    pub covers: Vec<usize>,
    /// Video tracks besides the main one (not covers): a dashcam's rear camera, a screen
    /// recording's webcam. Only the main one is encoded, so such a file is left alone.
    pub extra_videos: usize,
    /// An audio track is lossless (FLAC, ALAC, TrueHD, DTS-HD MA, PCM...): never re-encoded
    /// to AAC by the retry for audio the muxer refused.
    pub lossless_audio: bool,
    pub chapters: usize,
    /// Container duration in seconds.
    pub duration: Option<f64>,
    /// The duration comes from a container whose header only estimates it (MPEG-TS/PS, AVI,
    /// FLV, ASF/WMV): a new version may differ from it by up to 1%.
    pub duration_is_estimate: bool,
    /// Data tracks by tag (`tmcd` timecode, `qtvr`, `gpmd` telemetry...).
    pub data: Vec<String>,
    /// The start timecode (`timecode` stream tag): a `tmcd` track's value in MOV/MP4, a
    /// `TIMECODE` tag on the video in MKV (which has no timecode tracks).
    pub timecode: Option<String>,
    /// HDR transfer (PQ or HLG) on the main picture.
    pub hdr: bool,
    /// HDR10 static metadata on the first frame (filled by the engine for HDR files only).
    pub mastering: bool,
    pub light_level: bool,
    /// HDR10+ dynamic metadata on the first frame (filled by the engine, HDR files only).
    pub hdr10_plus: bool,
    pub dolby_vision: bool,
    /// The main picture's size.
    pub size: Option<(u32, u32)>,
    /// Even-rounded frame size if the main video stream may be decoded on the GPU
    /// (H.264/HEVC/AV1/VP9 at 4:2:0, not rotated), parsed from the same `ffmpeg -i` listing.
    pub gpu_size: Option<(u32, u32)>,
    /// The container's own tags (recording date, place, camera, title...), keys in lower
    /// case; the format's bookkeeping (`major_brand`, `encoder`...) is left out.
    pub tags: Vec<(String, String)>,
}

/// Whether NVENC takes a picture of this size (after rounding down to even sides, as the
/// encode does). Measured on an RTX 5070 Ti: AV1 and HEVC need 130 px on each side, H.264
/// a width of 146 and a height of 130; smaller ones fail to start ("Frame dimension").
pub fn nvenc_fits(encoder: VideoEncoder, (w, h): (u32, u32)) -> bool {
    let Some((min_w, min_h)) = encoder.nvenc_min_side() else {
        return false;
    };
    let (w, h) = (w & !1, h & !1);
    w >= min_w && h >= min_h
}

/// Tags the muxer writes for itself: not the file's content.
const OWN_TAGS: &[&str] = &[
    "major_brand",
    "minor_version",
    "compatible_brands",
    "encoder",
];

impl Streams {
    /// The recording date as one value: QuickTime files may list it twice (`a;b`).
    pub fn creation_time(&self) -> Option<&str> {
        self.tags
            .iter()
            .find(|(k, _)| k == "creation_time")
            .map(|(_, v)| v.split(';').next().unwrap_or_default().trim())
    }
}

/// Lossless audio codecs as `ffmpeg -i` names them (PCM is `pcm_*`, DTS-HD MA a `dts` profile).
const LOSSLESS_AUDIO: &[&str] = &[
    "flac",
    "alac",
    "truehd",
    "mlp",
    "wavpack",
    "tta",
    "ape",
    "shorten",
    "wmalossless",
    "tak",
    "mp4als",
    "dst",
    "ralf",
];

/// Audio codecs an MP4 holds as they are (copied, never re-encoded).
const MP4_AUDIO: &[&str] = &["aac", "mp3", "mp2", "opus", "ac3", "eac3", "alac"];

/// Integer PCM: re-encoded to FLAC (lossless, about half the size; checked by decoding).
pub fn is_integer_pcm(codec: &str) -> bool {
    ["pcm_s16", "pcm_s24", "pcm_s32", "pcm_u8", "pcm_s8"]
        .iter()
        .any(|p| codec.starts_with(p))
}

fn channel_count(layout: &str) -> u32 {
    let l = layout.trim();
    if let Some(n) = l
        .strip_suffix(" channels")
        .and_then(|n| n.trim().parse().ok())
    {
        return n;
    }
    match l.split('(').next().unwrap_or_default() {
        "mono" => 1,
        "stereo" | "downmix" => 2,
        "2.1" | "3.0" => 3,
        "quad" | "4.0" | "3.1" => 4,
        "4.1" | "5.0" => 5,
        "5.1" | "6.0" | "hexagonal" => 6,
        "6.1" | "7.0" => 7,
        "7.1" | "octagonal" => 8,
        _ => 2,
    }
}

/// Checks whether a main video stream descriptor is safe to decode on NVDEC (4:2:0 8/10-bit
/// H.264/HEVC/AV1/VP9) and returns its even-rounded `(width, height)`.
fn parse_gpu_candidate(desc: &str) -> Option<(u32, u32)> {
    let codec = desc.split([' ', ',']).next()?;
    let pix_fmt = desc
        .split(", ")
        .nth(1)
        .map_or("", |f| f.split('(').next().unwrap_or_default().trim());
    if !matches!(codec, "h264" | "hevc" | "av1" | "vp9")
        || !matches!(pix_fmt, "yuv420p" | "yuv420p10le")
    {
        return None;
    }
    let size = desc.split(", ").find_map(|f| {
        let (w, h) = f.split(' ').next()?.split_once('x')?;
        Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))
    })?;
    let even = |v: u32| (v / 2 * 2).max(2);
    Some((even(size.0), even(size.1)))
}

impl Streams {
    /// Reads the listing ffmpeg prints for `ffmpeg -i <file>` (one input), computing `gpu_size`
    /// in the same pass. Rotated main video stays on the CPU (`autorotate` inserts a CPU filter).
    pub fn parse(listing: &str) -> Self {
        let mut s = Streams::default();
        let mut main_video = false;
        let mut in_main_video = false;
        // The input's own tags: between "Input #0" and "Duration:".
        let mut in_tags = false;
        for raw in listing.lines() {
            let line = raw.trim();
            if line.starts_with("Input #0") {
                in_tags = true;
                // "Input #0, mpegts, from 'x.ts':" names the demuxer.
                let format = line.split(", from").next().unwrap_or_default();
                s.duration_is_estimate = ["mpegts", "mpeg", "avi", "flv", "asf"]
                    .iter()
                    .any(|f| format.split([',', ' ']).any(|w| w == *f));
                continue;
            }
            if in_tags
                && !line.starts_with("Duration: ")
                && !line.starts_with("Stream #")
                && !line.starts_with("Chapter #0:")
            {
                // Tags are indented under "Metadata:"; anything else (an ffmpeg warning) isn't one.
                if let Some((k, v)) = line.split_once(':').filter(|_| raw.starts_with("    ")) {
                    let key = k.trim().to_ascii_lowercase();
                    if key.is_empty() {
                        if let Some(last) = s.tags.last_mut() {
                            last.1.push('\n');
                            last.1.push_str(v.trim());
                        }
                    } else if !OWN_TAGS.contains(&key.as_str()) {
                        s.tags.push((key, v.trim().to_string()));
                    }
                }
                continue;
            }
            in_tags = false;
            if line.starts_with("Stream #") {
                in_main_video = false;
            } else if in_main_video && line.contains("rotation") {
                s.gpu_size = None;
            }
            if s.timecode.is_none() {
                if let Some((_, v)) = line
                    .split_once(':')
                    .filter(|(k, _)| k.trim().eq_ignore_ascii_case("timecode"))
                {
                    s.timecode = Some(v.trim().to_string());
                }
            }
            if line.contains("DOVI configuration record") {
                s.dolby_vision = true;
            }
            if line.starts_with("Chapter #0:") {
                s.chapters += 1;
            } else if let Some(rest) = line.strip_prefix("Duration: ") {
                let t = rest.split(',').next().unwrap_or_default();
                let p: Vec<f64> = t.split(':').filter_map(|x| x.trim().parse().ok()).collect();
                if p.len() == 3 {
                    s.duration = Some(p[0] * 3600.0 + p[1] * 60.0 + p[2]);
                }
            } else if let Some(rest) = line.strip_prefix("Stream #0:") {
                let index = rest
                    .split(|c: char| !c.is_ascii_digit())
                    .next()
                    .and_then(|n| n.parse::<usize>().ok());
                if let Some((_, a)) = rest.split_once(": Audio: ") {
                    s.audio += 1;
                    let codec = a.split([' ', ',', '(']).next().unwrap_or_default();
                    s.lossless_audio |= LOSSLESS_AUDIO.contains(&codec)
                        || codec.starts_with("pcm_")
                        || codec.starts_with("dsd_")
                        // "(DTS-HD MA)", "(DTS-HD MA + DTS:X)", "(DTS-HD MA + DTS:X IMAX)"
                        || (codec == "dts" && a.contains("(DTS-HD MA"));
                    s.audio_codecs.push(codec.to_string());
                    let layout = a
                        .split_once(" Hz, ")
                        .map_or("", |(_, r)| r.split(',').next().unwrap_or_default());
                    s.audio_channels.push(channel_count(layout));
                } else if let Some((_, d)) = rest.split_once(": Data: ") {
                    // "none (qtvr / 0x72767471)", "bin_data (gpmd / ...)", "none, 0 kb/s"
                    let codec = d.split([' ', ',']).next().unwrap_or_default();
                    let tag = d[codec.len()..]
                        .strip_prefix(" (")
                        .and_then(|t| t.split([' ', '/', ')']).next())
                        .filter(|t| !t.is_empty());
                    s.data.push(tag.unwrap_or(codec).to_string());
                } else if let Some((_, codec)) = rest.split_once(": Subtitle: ") {
                    s.subtitles.push(
                        codec
                            .split([' ', ',', '('])
                            .next()
                            .unwrap_or_default()
                            .to_string(),
                    );
                } else if rest.contains(": Attachment:") {
                    s.attachments += 1;
                } else if rest.contains(": Video:") && rest.contains("(attached pic)") {
                    s.covers.extend(index);
                } else if let Some((_, desc)) = rest.split_once(": Video: ").filter(|_| !main_video)
                {
                    main_video = true;
                    in_main_video = true;
                    s.hdr = desc.contains("smpte2084") || desc.contains("arib-std-b67");
                    s.size = desc.split([' ', ',']).find_map(|t| {
                        let (w, h) = t.split_once('x')?;
                        Some((w.parse().ok()?, h.parse().ok()?))
                    });
                    s.gpu_size = parse_gpu_candidate(desc);
                } else if rest.contains(": Video:") {
                    s.extra_videos += 1;
                }
            }
        }
        s
    }

    /// Applies the first-frame `showinfo` probe output for HDR files. Returns `false` if the
    /// first frame could not be decoded (so missing HDR10+/mastering flags are not trusted).
    pub fn apply_hdr_showinfo(&mut self, exited_ok: bool, stderr: &str) -> bool {
        let text = stderr.to_ascii_lowercase();
        if !first_frame_read(exited_ok, &text) {
            return false;
        }
        self.mastering = text.contains("mastering display");
        self.light_level = text.contains("content light level");
        self.hdr10_plus = text.contains("hdr10+") || text.contains("2094-40");
        true
    }

    /// Whether an MP4 can hold all of it as it is: no attachments, subtitles only in
    /// mov_text (converting others would lose styling or can't be done at all), and audio
    /// it takes without re-encoding (or non-copyable game audio re-encoded to AAC; integer
    /// PCM becomes FLAC in MKV).
    pub fn fits_mp4(&self) -> bool {
        self.attachments == 0
            && self.subtitles.iter().all(|c| c == "mov_text")
            && self
                .audio_codecs
                .iter()
                .all(|c| MP4_AUDIO.contains(&c.as_str()) || is_non_copyable_audio(c))
    }

    /// What makes the file unfit for re-encoding without losing something, if anything:
    /// Dolby Vision (its dynamic metadata can't be re-encoded) or a data track no container
    /// ffmpeg writes can carry (only `tmcd` timecode is rebuilt, in MP4/MOV).
    pub fn blocker(&self, drop_data: bool) -> Option<Blocked> {
        if self.dolby_vision {
            return Some(Blocked {
                why: "Dolby Vision (its dynamic metadata can't be re-encoded)".into(),
                permanent: true,
            });
        }
        if self.hdr10_plus {
            return Some(Blocked {
                why: "HDR10+ (its dynamic metadata can't be re-encoded)".into(),
                permanent: true,
            });
        }
        if self.extra_videos > 0 {
            // Only the main picture is encoded: the other cameras would be lost.
            return Some(Blocked {
                why: "more than one video track (only the first could be re-encoded)".into(),
                permanent: true,
            });
        }
        if self.data.iter().any(|t| t == "qtvr") {
            // The picture is the panorama's tiles: re-encoded, it is no longer a panorama.
            return Some(Blocked {
                why: "a QuickTime VR panorama".into(),
                permanent: true,
            });
        }
        let other = self.dropped_data();
        (!other.is_empty() && !drop_data).then(|| Blocked {
            why: format!(
                "a data track that can't be carried over ({})",
                other.join(", ")
            ),
            permanent: false,
        })
    }

    /// The data tracks the new version can't hold (everything but the timecode).
    pub fn dropped_data(&self) -> Vec<&str> {
        self.data
            .iter()
            .map(String::as_str)
            .filter(|t| *t != "tmcd")
            .collect()
    }
}

/// Why a video is left as it is (`Streams::blocker`).
#[derive(Debug, PartialEq, Eq)]
pub struct Blocked {
    pub why: String,
    /// Nothing can change it, so it goes into history; otherwise the "Remove data tracks"
    /// option may let it through in a later run.
    pub permanent: bool,
}

/// The extension of the new version: MP4 for the old containers (and GIFs), else the same as
/// the original; MKV instead of MP4 when the file holds what MP4 can't (`Streams::fits_mp4`).
pub fn output_ext(input: &Path, streams: &Streams) -> String {
    let ext = ext_lower(input);
    let target = if REMUX_TO_MP4_EXTS.contains(&ext.as_str()) {
        "mp4".to_string()
    } else {
        ext
    };
    if matches!(target.as_str(), "mp4" | "m4v")
        && !is_animated_picture(input)
        && !streams.fits_mp4()
    {
        "mkv".into()
    } else {
        target
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Primary,
    TranscodeAudio,
    CpuFallback,
}

/// Per-attempt encoding parameters (kept separate from immutable batch [`Options`]).
#[derive(Clone, Debug, Default)]
pub struct EncodePlan {
    pub mode: Mode,
    /// Added to the CQ/CRF for the quality-checked retry (0 for the normal encode).
    pub cq_boost: u32,
    /// Decode on the GPU (NVDEC) and scale there to this fixed size when checked safe.
    pub gpu_decode: Option<(u32, u32)>,
    /// What the file being encoded holds besides its picture.
    pub streams: Streams,
}

/// Audio codecs that neither MP4 nor MKV can stream-copy (e.g. Bink game audio): transcoded
/// directly to AAC at 96 kb/s per channel so every track survives.
pub fn is_non_copyable_audio(codec: &str) -> bool {
    matches!(codec, "binkaudio_dct" | "binkaudio_rdft")
}

/// `<dir>/<stem>.mediaopti.w<id><ext>`, switching legacy containers to `.mp4`.
#[cfg(test)]
pub fn temp_name(input: &Path, worker_id: u32) -> PathBuf {
    let out_ext = if REMUX_TO_MP4_EXTS.contains(&ext_lower(input).as_str()) {
        "mp4".to_string()
    } else {
        input
            .extension()
            .map_or_default(|e| e.to_string_lossy().into_owned())
    };
    temp_name_with(input, worker_id, &out_ext)
}

/// `<dir>/<stem>.mediaopti.w<id>.<ext>` (see [`output_ext`]).
pub fn temp_name_with(input: &Path, worker_id: u32, ext: &str) -> PathBuf {
    let stem = input
        .file_stem()
        .map_or_default(|s| s.to_string_lossy().into_owned());
    let dot = if ext.is_empty() { "" } else { "." };
    input.with_file_name(format!("{stem}.mediaopti.w{worker_id}{dot}{ext}"))
}

fn map_nvenc_preset(ui_preset: &str) -> &'static str {
    match ui_preset {
        "ultrafast" => "p4",
        "superfast" | "veryfast" => "p5",
        "faster" | "fast" => "p6",
        _ => "p7",
    }
}

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(ToString::to_string).collect()
}

pub fn build_ffmpeg_args(
    input: &Path,
    tmp: &Path,
    options: &Options,
    plan: &EncodePlan,
) -> Vec<String> {
    let input = input.to_string_lossy().into_owned();
    let tmp = tmp.to_string_lossy().into_owned();
    // x264 CRF and NVENC CQ both top out at 51 (AV1 NVENC at 63); the boost only applies to
    // the quality-checked retry.
    let boost = plan.cq_boost;
    let mode = plan.mode;
    let streams = &plan.streams;
    let crf = options.crf;
    let x264_crf = (crf + boost).min(51);
    let preset = options.preset.as_str();
    let nvenc_preset = map_nvenc_preset(preset);
    let gif = is_animated_picture(Path::new(&input));

    // -reinit_filter 0 prevents mid-stream resolution changes from crashing the filtergraph
    let base = s(&[
        "-hide_banner",
        "-loglevel",
        "info",
        "-stats",
        "-fflags",
        "+genpts",
        "-reinit_filter",
        "0",
    ]);
    // Ensures dimensions are even and at least 2x2 (never 0x0 on tiny inputs)
    let even_scale = s(&["-vf", "scale=max(2\\,trunc(iw/2)*2):max(2\\,trunc(ih/2)*2)"]);
    // Animated pictures (GIF/WebP) carry variable per-frame delays; keep every frame's exact
    // demux timestamp instead of letting the MP4 muxer resample/quantize to a fixed rate.
    let anim_flags = || s(&["-an", "-fps_mode", "passthrough", "-enc_time_base", "demux"]);
    let x264_audio = if gif {
        anim_flags()
    } else {
        copy_audio(streams)
    };

    // Everything else the file holds is carried over: subtitles, attachments (MKV only: the
    // output is MKV whenever there are some, see `output_ext`) and cover pictures, copied.
    let mut keep = Vec::new();
    if !gif {
        keep.extend(s(&["-map", "0:s?", "-c:s", "copy"]));
        if ext_lower(Path::new(&tmp)) == "mkv" {
            keep.extend(s(&["-map", "0:t?"]));
        }
        for (k, index) in streams.covers.iter().enumerate() {
            let n = k + 1; // output video 0 is the encoded picture
            keep.extend([
                "-map".into(),
                format!("0:{index}"),
                format!("-c:v:{n}"),
                "copy".into(),
                format!("-disposition:v:{n}"),
                "attached_pic".into(),
            ]);
        }
    }

    let mut args = base;

    // Software CPU fallback for tiny GIFs/stickers or streams rejected by NVENC.
    if mode == Mode::CpuFallback {
        args.extend(s(&["-i", &input, "-map", "0:V:0"]));
        args.extend(tag_flags(streams));
        args.extend(even_scale);
        args.extend(s(&[
            "-c:v",
            "libx264",
            "-preset",
            "slow",
            "-crf",
            &x264_crf.to_string(),
            "-pix_fmt",
            "yuv420p",
        ]));
        if gif {
            args.extend(anim_flags());
        } else {
            // Old VFR WMV/AVI files that reach this fallback could stall the muxer
            // (FreeYourself.wmv): constant frame rate and a deep muxing queue. The audio is
            // carried over as in the normal encode (this is a fallback for the picture).
            args.extend(s(&["-fps_mode", "cfr", "-max_muxing_queue_size", "4096"]));
            args.extend(copy_audio(streams));
        }
        args.extend(keep.clone());
        args.extend(s(&[
            "-movflags",
            "+faststart+use_metadata_tags",
            "-y",
            &tmp,
        ]));
        return streams_specific(args, streams);
    }

    let audio_flags = if gif {
        anim_flags()
    } else if mode == Mode::TranscodeAudio {
        // The muxer refused the audio as it was: every track re-encoded to AAC, keeping its
        // channels, with timing repaired. 96 kb/s per channel (192 for stereo, 576 for 5.1) is
        // above transparency for ffmpeg's AAC; the source here is old lossy audio (WMA, MP3)
        // at or below that, so the second generation is not audibly worse.
        let mut a = s(&[
            "-fps_mode",
            "cfr",
            "-max_muxing_queue_size",
            "4096",
            "-map",
            "0:a?",
            "-af",
            "aresample=async=1:first_pts=0",
            "-c:a",
            "aac",
        ]);
        for (i, ch) in streams.audio_channels.iter().enumerate() {
            a.extend([format!("-b:a:{i}"), format!("{}k", 96 * (*ch).max(1))]);
        }
        if streams.audio_channels.is_empty() {
            a.extend(s(&["-b:a", "192k"]));
        }
        a
    } else {
        copy_audio(streams)
    };

    let nvenc = |codec: &str, cq: u32, aq: &str, bf: &str, ten_bit: bool| {
        // GPU decode only feeds the 10-bit encoders: scale_cuda converts to P010 there, and
        // for 4:2:0 input it hands the encoder the same frames as the CPU path (checked).
        let gpu = plan.gpu_decode.filter(|_| ten_bit);
        let mut a = if gpu.is_some() {
            s(&["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"])
        } else {
            Vec::new()
        };
        a.extend(s(&["-i", &input, "-map", "0:V:0"]));
        a.extend(tag_flags(streams));
        if let Some((w, h)) = gpu {
            a.extend(s(&[
                "-vf",
                &format!("scale_cuda=w={w}:h={h}:format=p010le"),
            ]));
        } else {
            a.extend(even_scale.clone());
        }
        a.extend(s(&[
            "-c:v",
            codec,
            "-preset",
            nvenc_preset,
            "-tune",
            "hq",
            "-rc",
            "vbr",
            "-cq",
            &cq.to_string(),
            "-b:v",
            "0",
            "-multipass",
            "fullres",
            "-rc-lookahead",
            "32",
            "-spatial-aq",
            "1",
            "-temporal-aq",
            "1",
            "-aq-strength",
            aq,
            "-bf",
            bf,
            "-b_ref_mode",
            "middle",
        ]));
        if ten_bit && gpu.is_none() {
            a.extend(s(&["-pix_fmt", "p010le"]));
        }
        a.extend(audio_flags.clone());
        a.extend(keep.clone());
        a.extend(s(&[
            "-movflags",
            "+faststart+use_metadata_tags",
            "-y",
            &tmp,
        ]));
        a
    };

    match options.video_encoder() {
        VideoEncoder::Av1Nvenc => {
            let cq = (match crf {
                20 => 32,
                26 => 40,
                _ => 36,
            } + boost)
                .min(63);
            args.extend(nvenc("av1_nvenc", cq, "5", "4", true));
        }
        VideoEncoder::HevcNvenc => {
            let cq = (match crf {
                20 => 26,
                26 => 34,
                _ => 30,
            } + boost)
                .min(51);
            args.extend(nvenc("hevc_nvenc", cq, "6", "4", true));
        }
        VideoEncoder::H264Nvenc => {
            let cq = (match crf {
                20 => 22,
                26 => 28,
                _ => 25,
            } + boost)
                .min(51);
            args.extend(nvenc("h264_nvenc", cq, "7", "3", false));
        }
        VideoEncoder::Libx264 => {
            args.extend(s(&["-i", &input, "-map", "0:V:0"]));
            args.extend(even_scale);
            args.extend(s(&[
                "-vcodec",
                "libx264",
                "-preset",
                preset,
                "-crf",
                &x264_crf.to_string(),
            ]));
            args.extend(tag_flags(streams));
            args.extend(x264_audio);
            args.extend(keep);
            args.extend(s(&["-movflags", "+use_metadata_tags", "-y", &tmp]));
        }
    }

    // On the GPU path the filter must be rebuilt when the frame size changes: scale_cuda
    // then scales the new size to the fixed output. Kept as it was, it passes the larger
    // frames on and NVENC encodes only their top-left corner, without any error.
    if args.iter().any(|a| a == "-hwaccel") {
        if let Some(i) = args.iter().position(|a| a == "-reinit_filter") {
            args.drain(i..i + 2);
        }
    }
    streams_specific(args, streams)
}

/// The input's tags carried over (with `use_metadata_tags`, MP4/MOV keep every key, e.g.
/// the iPhone's place, make and model), minus the old format's bookkeeping, and the
/// recording date given as one value (else MKV drops a doubled QuickTime date).
fn tag_flags(streams: &Streams) -> Vec<String> {
    let mut a = s(&["-map_metadata", "0"]);
    for own in &OWN_TAGS[..3] {
        a.extend(["-metadata".into(), format!("{own}=")]);
    }
    if let Some(t) = streams.creation_time() {
        a.extend(["-metadata".into(), format!("creation_time={t}")]);
    }
    a
}

/// Every audio track copied as it is; integer PCM becomes FLAC (lossless, about half the
/// size, and checked by decoding before the original is replaced); non-copyable game audio
/// (Bink) becomes AAC at 96 kb/s per channel.
fn copy_audio(streams: &Streams) -> Vec<String> {
    let mut a = s(&["-map", "0:a?", "-c:a", "copy"]);
    for (i, codec) in streams.audio_codecs.iter().enumerate() {
        if is_integer_pcm(codec) {
            a.extend([format!("-c:a:{i}"), "flac".into()]);
        } else if is_non_copyable_audio(codec) {
            let ch = streams.audio_channels.get(i).copied().unwrap_or(1).max(1);
            a.extend([
                format!("-c:a:{i}"),
                "aac".into(),
                format!("-b:a:{i}"),
                format!("{}k", 96 * ch),
            ]);
        }
    }
    a
}

/// With cover pictures copied as extra video streams, the filter and pixel format must name
/// the encoded stream (a filter on a copied stream is an error).
fn streams_specific(mut args: Vec<String>, streams: &Streams) -> Vec<String> {
    if !streams.covers.is_empty() {
        for a in &mut args {
            if a == "-vf" {
                "-filter:v:0".clone_into(a);
            } else if a == "-pix_fmt" {
                "-pix_fmt:v:0".clone_into(a);
            }
        }
    }
    args
}

/// Whether `ffmpeg -i` opened the input: its listing has "Input #0". A file it says is
/// damaged counts as opened (the encode then reports it as corrupt, as before).
pub fn listing_opened(listing: &str) -> bool {
    listing.contains("Input #0") || crate::progress::says_corrupt(listing)
}

/// Whether the showinfo probe decoded the first frame (`text` in lower case): a frame's
/// line (`n: 0 pts: ... pts_time:`), not only the filter's "config in" line.
pub fn first_frame_read(exited_ok: bool, text: &str) -> bool {
    exited_ok
        && text
            .lines()
            .any(|l| l.contains("parsed_showinfo") && l.contains("pts_time:"))
}

/// Frame count of stream 0 (video) and maximum stream span in seconds from ffmpeg's
/// `framemd5`/`framecrc` packet listing (`#tb <idx>: <n>/<d>`, then
/// `<idx>, dts, pts, duration, size, hash` per packet).
///
/// Streams are kept by index in maps: an index is read from the text, and sizing a vector by
/// it let one line (`#tb 299999999999: 1/1`) ask for terabytes and abort the app (found by
/// the fuzz target `fuzz_ffmpeg_listings`).
pub fn packet_timing(listing: &str) -> Option<(u64, f64)> {
    use std::collections::HashMap;
    let mut tbs: HashMap<usize, f64> = HashMap::new();
    let mut streams: HashMap<usize, (u64, i64, i64)> = HashMap::new();
    for line in listing.lines() {
        if let Some(rest) = line.strip_prefix("#tb ") {
            let (idx_str, frac) = rest.split_once(':')?;
            let idx: usize = idx_str.trim().parse().ok()?;
            let (n, d) = frac.trim().split_once('/')?;
            let tb = n.trim().parse::<f64>().ok()? / d.trim().parse::<f64>().ok()?;
            tbs.insert(idx, tb);
            continue;
        }
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split(',').map(str::trim).collect();
        if f.len() < 5 {
            continue;
        }
        let idx: usize = f[0].parse().ok()?;
        let (pts, duration) = (f[2].parse::<i64>().ok()?, f[3].parse::<i64>().ok()?);
        let s = streams.entry(idx).or_insert((0, i64::MAX, i64::MIN));
        s.0 += 1;
        s.1 = s.1.min(pts);
        s.2 = s.2.max(pts.saturating_add(duration.max(0)));
    }
    let video_count = streams.get(&0).map_or(0, |s| s.0);
    if video_count == 0 {
        return None;
    }
    let max_sec = streams
        .iter()
        .filter(|(_, s)| s.0 > 0)
        .filter_map(|(i, s)| {
            let tb = *tbs.get(i)?;
            Some((s.2.saturating_sub(s.1)) as f64 * tb)
        })
        .fold(0.0_f64, f64::max);
    Some((video_count, max_sec))
}

/// Whether `after` is shorter than `before` beyond the allowed slack (1 s, or 1% when the
/// original container only estimates its length).
pub fn length_short(before: &Streams, after: &Streams) -> bool {
    let slack = |b: f64| {
        if before.duration_is_estimate {
            (b * 0.01).max(1.0)
        } else {
            1.0
        }
    };
    matches!((before.duration, after.duration), (Some(b), Some(a)) if b - a > slack(b))
}

/// What a new version of a video lost compared with the original, if anything: audio
/// tracks, subtitles, attachments, cover pictures, chapters, or more than a second of its
/// length (1% when the original's container only estimates it: TS, AVI...). Only shorter
/// counts: old containers often declare a wrong length, and the new one states the real one.
pub fn streams_lost(before: &Streams, after: &Streams) -> Option<String> {
    let mut lost = Vec::new();
    for (what, b, a) in [
        ("audio tracks", before.audio, after.audio),
        (
            "extra video tracks",
            before.extra_videos,
            after.extra_videos,
        ),
        ("subtitles", before.subtitles.len(), after.subtitles.len()),
        ("attachments", before.attachments, after.attachments),
        ("cover pictures", before.covers.len(), after.covers.len()),
        ("chapters", before.chapters, after.chapters),
    ] {
        if a < b {
            lost.push(format!("{} of {b} {what}", b - a));
        }
    }
    let tmcd = |s: &Streams| s.data.iter().filter(|t| *t == "tmcd").count();
    // MKV has no timecode tracks: the muxer keeps the value as a TIMECODE tag instead.
    let timecode_kept = before.timecode.is_some() && after.timecode == before.timecode;
    if tmcd(after) < tmcd(before) && !timecode_kept {
        lost.push("its timecode track".into());
    }
    for (what, b, a) in [
        ("its HDR transfer", before.hdr, after.hdr),
        (
            "its HDR10 mastering display metadata",
            before.mastering,
            after.mastering,
        ),
        (
            "its HDR10 content light level",
            before.light_level,
            after.light_level,
        ),
    ] {
        if b && !a {
            lost.push(what.into());
        }
    }
    let missing: Vec<&str> = before
        .tags
        .iter()
        .filter(|(k, v)| {
            // MKV keeps the date to the second, MP4 with fractions: compared to the second.
            let day = |t: &str| {
                t.split(';')
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(19)
                    .collect::<String>()
            };
            let same_value = |av: &str| {
                if k == "creation_time" {
                    day(av) == day(v)
                } else {
                    av == v
                }
            };
            // Key and value together: "a b" and "a_b" may both be there with other values.
            !after
                .tags
                .iter()
                .any(|(ak, av)| same_tag_key(ak, k) && same_value(av))
        })
        .map(|(k, _)| k.as_str())
        .collect();
    if !missing.is_empty() {
        lost.push(format!("its tags ({})", missing.join(", ")));
    }
    // A second of slack (audio priming, the last frame's duration); 1% when the original's
    // length was only its container's estimate.
    match (before.duration, after.duration) {
        (Some(b), Some(a)) if length_short(before, after) => {
            lost.push(format!("its length ({b:.1} s -> {a:.1} s)"))
        }
        (Some(_), None) => lost.push("its length (unreadable)".into()),
        _ => {}
    }
    (!lost.is_empty()).then(|| lost.join(", "))
}

/// Tag keys as the same tag: the Matroska muxer writes a key's spaces as underscores (a WMV's
/// "VBR Peak" comes back as `VBR_PEAK`; keys are already in lower case).
fn same_tag_key(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .all(|(x, y)| x == y || matches!((x, y), (b' ', b'_') | (b'_', b' ')))
}

/// Why an animated picture's video doesn't keep its animation, if it doesn't: another number
/// of frames, or a length off by more than half a frame (at most 50 ms). Unreadable counts as
/// a mismatch.
pub fn timing_mismatch(
    label: &str,
    anim: Option<(u64, f64)>,
    video: Option<(u64, f64)>,
) -> Option<String> {
    let ((gf, gs), (vf, vs)) = match (anim, video) {
        (Some(g), Some(v)) => (g, v),
        (None, _) => return Some(format!("the {label}'s frames could not be read")),
        (_, None) => return Some("the video's frames could not be read".into()),
    };
    let tolerance = (gs / gf.max(1) as f64 / 2.0).min(0.05);
    if gf != vf || (gs - vs).abs() > tolerance {
        Some(format!(
            "{label} {gf} frames, {gs:.2} s; video {vf} frames, {vs:.2} s"
        ))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::ALLOWED_ENCODERS;
    use crate::format::is_video_file;
    use std::path::PathBuf;

    #[test]
    fn cq_boost_raises_cq_and_crf_with_caps() {
        let p = Path::new(r"C:\v\a.mp4");
        let tmp = temp_name(p, 1);
        let mut o = Options {
            crf: 20,
            ..Options::default()
        };
        let mut plan = EncodePlan {
            cq_boost: 8,
            ..EncodePlan::default()
        };
        assert!(build_ffmpeg_args(p, &tmp, &o, &plan)
            .join(" ")
            .contains("-cq 40"));
        plan.cq_boost = 60;
        assert!(build_ffmpeg_args(p, &tmp, &o, &plan)
            .join(" ")
            .contains("-cq 63"));
        o.encoder = "libx264".into();
        plan.cq_boost = 8;
        assert!(build_ffmpeg_args(p, &tmp, &o, &plan)
            .join(" ")
            .contains("-crf 28"));
        plan.mode = Mode::CpuFallback;
        assert!(build_ffmpeg_args(p, &tmp, &o, &plan)
            .join(" ")
            .contains("-crf 28"));
    }

    #[test]
    fn temp_name_remuxes_legacy_containers() {
        let p = PathBuf::from(r"C:\v\clip.MOV");
        assert_eq!(
            temp_name(&p, 2),
            PathBuf::from(r"C:\v\clip.mediaopti.w2.mp4")
        );
        let p = PathBuf::from(r"C:\v\clip.mkv");
        assert_eq!(
            temp_name(&p, 1),
            PathBuf::from(r"C:\v\clip.mediaopti.w1.mkv")
        );
    }

    #[test]
    fn av1_args_match_electron_version() {
        let o = Options::default();
        let a = build_ffmpeg_args(
            Path::new("in.mp4"),
            Path::new("out.mp4"),
            &o,
            &EncodePlan::default(),
        );
        let joined = a.join(" ");
        assert!(joined.contains("-c:v av1_nvenc -preset p7 -tune hq -rc vbr -cq 36"));
        assert!(joined.contains("-aq-strength 5 -bf 4 -b_ref_mode middle -pix_fmt p010le"));
        assert!(joined.ends_with("-map 0:a? -c:a copy -map 0:s? -c:s copy -movflags +faststart+use_metadata_tags -y out.mp4"));
    }

    #[test]
    fn gpu_decode_scales_on_the_gpu_for_10_bit_encoders_only() {
        let o = Options::default();
        let gpu = EncodePlan {
            gpu_decode: Some((1920, 1080)),
            ..EncodePlan::default()
        };
        let a = build_ffmpeg_args(Path::new("in.mp4"), Path::new("out.mp4"), &o, &gpu).join(" ");
        assert!(
            a.contains("-hwaccel cuda -hwaccel_output_format cuda -i in.mp4"),
            "{a}"
        );
        assert!(
            a.contains("-vf scale_cuda=w=1920:h=1080:format=p010le"),
            "{a}"
        );
        // The filter may be rebuilt when the size changes (it scales to the fixed size).
        assert!(!a.contains("-reinit_filter 0"), "{a}");
        assert!(!a.contains("-pix_fmt") && !a.contains("-vf scale="), "{a}");
        // h264_nvenc (8-bit) and the CPU fallback keep decoding on the CPU.
        let o = Options {
            encoder: "h264_nvenc".into(),
            ..Options::default()
        };
        let a = build_ffmpeg_args(Path::new("in.mp4"), Path::new("out.mp4"), &o, &gpu).join(" ");
        assert!(!a.contains("hwaccel"), "{a}");
        let o = Options::default();
        let cpu_plan = EncodePlan {
            mode: Mode::CpuFallback,
            ..gpu
        };
        let a =
            build_ffmpeg_args(Path::new("in.mp4"), Path::new("out.mp4"), &o, &cpu_plan).join(" ");
        assert!(!a.contains("hwaccel"), "{a}");
    }

    /// Writes args for every option combination to $ARGS_DUMP (used for parity checks
    /// against the old Electron implementation). Run with `cargo test -- --ignored`.
    #[test]
    #[ignore = "writes a parity dump; needs ARGS_DUMP"]
    fn dump_all_args() {
        let Ok(out) = std::env::var("ARGS_DUMP") else {
            return;
        };
        let mut rows = Vec::new();
        for encoder in ALLOWED_ENCODERS {
            for crf in [20, 23, 26] {
                for preset in ["slow", "medium", "veryfast"] {
                    for (mode_name, mode) in [
                        ("primary", Mode::Primary),
                        ("transcode-audio", Mode::TranscodeAudio),
                        ("cpu-fallback", Mode::CpuFallback),
                    ] {
                        for input in [r"C:\v\a.mp4", r"C:\v\b.gif", r"C:\v\c.wmv"] {
                            let o = Options {
                                crf,
                                preset: preset.into(),
                                encoder: (*encoder).to_string(),
                                concurrency: 2,
                                ..Options::default()
                            };
                            let tmp = temp_name(Path::new(input), 1);
                            let plan = EncodePlan {
                                mode,
                                ..EncodePlan::default()
                            };
                            rows.push(serde_json::json!({
                                "encoder": encoder, "crf": crf, "preset": preset, "mode": mode_name,
                                "input": input, "tmp": tmp.to_string_lossy(),
                                "args": build_ffmpeg_args(Path::new(input), &tmp, &o, &plan),
                            }));
                        }
                    }
                }
            }
        }
        std::fs::write(out, serde_json::to_string(&rows).unwrap()).unwrap();
    }

    #[test]
    fn gif_drops_audio_and_cpu_fallback_uses_x264() {
        let o = Options::default();
        let cpu = EncodePlan {
            mode: Mode::CpuFallback,
            ..EncodePlan::default()
        };
        let a = build_ffmpeg_args(Path::new("a.gif"), Path::new("a.mp4"), &o, &cpu);
        let joined = a.join(" ");
        assert!(joined.contains("-c:v libx264 -preset slow -crf 23 -pix_fmt yuv420p -an -fps_mode passthrough -enc_time_base demux"), "{joined}");
        assert!(
            !joined.contains("-fps_mode cfr"),
            "GIFs keep their own frame timing"
        );

        let v = build_ffmpeg_args(Path::new("a.wmv"), Path::new("a.mp4"), &o, &cpu).join(" ");
        assert!(
            v.contains("-fps_mode cfr -max_muxing_queue_size 4096 -map 0:a? -c:a copy"),
            "{v}"
        );
        assert!(
            !v.contains("aac") && !v.contains("-ac "),
            "audio is carried, not downmixed: {v}"
        );
    }

    const LISTING: &str = "Input #0, matroska,webm, from 'in.mkv':\n  Metadata:\n    ENCODER         : Lavf61\n\
        \x20 Duration: 00:01:02.50, start: 0.000000, bitrate: 1000 kb/s\n\
        \x20 Chapters:\n    Chapter #0:0: start 0.000000, end 1.500000\n      Metadata:\n        title           : One\n\
        \x20   Chapter #0:1: start 1.500000, end 3.000000\n\
        \x20 Stream #0:0: Video: hevc (Main 10), yuv420p10le(tv, bt2020nc/bt2020/arib-std-b67), 640x360, 30 fps\n\
        \x20 Stream #0:1(por): Audio: aac (LC), 44100 Hz, mono, fltp (default)\n\
        \x20 Stream #0:2(eng): Audio: aac (LC), 44100 Hz, mono, fltp\n\
        \x20 Stream #0:3: Subtitle: subrip (srt)\n\
        \x20 Stream #0:4[0x5](und): Subtitle: hdmv_pgs_subtitle (pgssub), 1920x1080\n\
        \x20 Stream #0:5: Attachment: ttf\n\
        \x20 Stream #0:6: Video: mjpeg (Baseline), yuvj420p, 600x600, 90k tbn (attached pic)\n";

    #[test]
    fn streams_are_read_from_the_listing() {
        let s = Streams::parse(LISTING);
        assert_eq!(s.audio, 2);
        assert_eq!(s.subtitles, ["subrip", "hdmv_pgs_subtitle"]);
        assert_eq!(
            (s.attachments, s.covers.clone(), s.chapters),
            (1, vec![6], 2)
        );
        assert!(s.duration.is_some_and(|d| (d - 62.5).abs() < 1e-9));
        assert!(!s.duration_is_estimate, "Matroska states its length");
        assert!(
            Streams::parse("Input #0, mpegts, from 'a.ts':\n  Duration: 00:01:00.00")
                .duration_is_estimate
        );
        assert!(
            Streams::parse("Input #0, avi, from 'a.avi':\n  Duration: 00:01:00.00")
                .duration_is_estimate
        );
        assert!(
            !Streams::parse(
                "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'a.mp4':\n  Duration: 00:01:00.00"
            )
            .duration_is_estimate
        );
        assert!(!s.fits_mp4());
        let mp4 = Streams {
            subtitles: vec!["mov_text".into()],
            audio: 3,
            ..Streams::default()
        };
        assert!(mp4.fits_mp4());
        assert_eq!(s.extra_videos, 0, "a cover is not an extra video");
    }

    /// A dashcam's two cameras: only the first was encoded and the second was lost, unchecked.
    #[test]
    fn a_second_video_track_leaves_the_file_alone() {
        let listing = "Input #0, matroska,webm, from 'dashcam.mkv':\n  Duration: 00:01:00.00, start: 0.000000\n\
            \x20 Stream #0:0: Video: h264 (High), yuv420p, 1920x1080, 30 fps\n\
            \x20 Stream #0:1: Video: h264 (High), yuv420p, 1280x720, 30 fps\n\
            \x20 Stream #0:2: Audio: aac (LC), 48000 Hz, stereo, fltp\n\
            \x20 Stream #0:3: Video: mjpeg (Baseline), yuvj420p, 320x240 (attached pic)\n";
        let s = Streams::parse(listing);
        assert_eq!(
            (s.extra_videos, s.covers.clone(), s.size),
            (1, vec![3], Some((1920, 1080)))
        );
        let blocked = s.blocker(false).expect("left alone");
        assert!(
            blocked.permanent && blocked.why.contains("more than one video track"),
            "{blocked:?}"
        );
        assert!(
            s.blocker(true).is_some(),
            "Remove data tracks doesn't change it"
        );
    }

    /// Lossless audio is never turned into AAC by the audio retry.
    #[test]
    fn lossless_audio_is_recognised() {
        let track = |a: &str| {
            Streams::parse(&format!("Input #0, matroska,webm, from 'a.mkv':\n  Duration: 00:00:01.00\n  Stream #0:1: Audio: {a}\n"))
        };
        for a in [
            "flac, 48000 Hz, stereo, s16",
            "truehd, 48000 Hz, 7.1, s32 (24 bit)",
            "pcm_s24le, 48000 Hz, stereo, s32",
            "dts (DTS-HD MA), 48000 Hz, 5.1(side), s32p (24 bit)",
            "alac (alac / 0x63616C61), 44100 Hz, stereo, s16p",
            "dts (DTS-HD MA + DTS:X), 48000 Hz, 7.1, s32p (24 bit)",
            "wmalossless (0x0163), 44100 Hz, stereo, s16p",
        ] {
            assert!(track(a).lossless_audio, "{a}");
        }
        for a in [
            "aac (LC), 48000 Hz, stereo, fltp",
            "dts (DTS), 48000 Hz, 5.1(side), fltp",
            "opus, 48000 Hz, stereo, fltp",
            "ac3, 48000 Hz, 5.1(side), fltp",
        ] {
            assert!(!track(a).lossless_audio, "{a}");
        }
    }

    #[test]
    fn container_tags_are_read_and_carried_over() {
        let listing = "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'IMG_0001.MOV':\n  Metadata:\n\
            \x20   major_brand     : qt  \n    minor_version   : 0\n    compatible_brands: qt  \n\
            \x20   creation_time   : 2024-05-01T10:20:30.000000Z;2024-05-01T10:20:30Z\n\
            \x20   com.apple.quicktime.location.ISO6709: +12.3456-045.6789+010.000/\n\
            \x20   com.apple.quicktime.make: Apple\n    comment         : line one\n                    : line two\n\
            \x20   encoder         : Lavf61\n\
            [mov,mp4,m4a,3gp,3g2,mj2 @ 0000020] stream 0, timescale not set: odd\n\
            \x20 Duration: 00:00:02.00, start: 0.000000, bitrate: 1 kb/s\n\
            \x20 Stream #0:0[0x1](und): Video: h264 (High) (avc1), yuv420p, 640x360, 30 fps\n\
            \x20   Metadata:\n      handler_name    : Core Media Video\n";
        let s = Streams::parse(listing);
        let keys: Vec<&str> = s.tags.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            [
                "creation_time",
                "com.apple.quicktime.location.iso6709",
                "com.apple.quicktime.make",
                "comment"
            ],
            "stream tags and bookkeeping left out"
        );
        assert_eq!(s.tags[3].1, "line one\nline two");
        assert_eq!(s.creation_time(), Some("2024-05-01T10:20:30.000000Z"));
        let plan = EncodePlan {
            streams: s,
            ..EncodePlan::default()
        };
        let o = Options::default();
        let a =
            build_ffmpeg_args(Path::new("IMG_0001.MOV"), Path::new("out.mp4"), &o, &plan).join(" ");
        assert!(a.contains("-map_metadata 0 -metadata major_brand= -metadata minor_version= -metadata compatible_brands= -metadata creation_time=2024-05-01T10:20:30.000000Z"), "{a}");
        assert!(a.contains("-movflags +faststart+use_metadata_tags"), "{a}");
        let x = build_ffmpeg_args(
            Path::new("IMG_0001.MOV"),
            Path::new("out.mp4"),
            &Options {
                encoder: "libx264".into(),
                ..o
            },
            &plan,
        )
        .join(" ");
        assert!(
            x.contains("-map_metadata 0") && x.contains("+use_metadata_tags"),
            "{x}"
        );
        let tiny = "  Stream #0:0[0x1](und): Video: h264 (High) (avc1 / 0x31637661), yuv420p(progressive), 74x74, 8 kb/s, 1.90 fps\n";
        assert_eq!(Streams::parse(tiny).size, Some((74, 74)));
        assert!(
            !nvenc_fits(VideoEncoder::Av1Nvenc, (74, 74))
                && !nvenc_fits(VideoEncoder::Av1Nvenc, (1920, 129))
                && nvenc_fits(VideoEncoder::Av1Nvenc, (130, 130))
        );
        assert!(
            !nvenc_fits(VideoEncoder::H264Nvenc, (144, 400))
                && nvenc_fits(VideoEncoder::H264Nvenc, (146, 130))
                && nvenc_fits(VideoEncoder::HevcNvenc, (131, 131))
        );
        assert!(!nvenc_fits(VideoEncoder::Libx264, (1920, 1080)));
        let hdr10_plus = Streams {
            hdr10_plus: true,
            ..Streams::default()
        };
        assert!(hdr10_plus
            .blocker(true)
            .is_some_and(|b| b.why.contains("HDR10+") && b.permanent));
    }

    #[test]
    fn audio_data_hdr_and_dolby_vision_are_read() {
        let listing = "  Duration: 00:00:10.00, start: 0.000000, bitrate: 1 kb/s\n\
            \x20 Stream #0:0[0x1](und): Video: hevc (Main 10) (hvc1), yuv420p10le(tv, bt2020nc/bt2020/smpte2084), 3840x2160, 30 fps\n\
            \x20     DOVI configuration record: version: 1.0, profile: 8, level: 6\n\
            \x20 Stream #0:1[0x2](eng): Audio: ac3 (ac-3 / 0x332D6361), 48000 Hz, 5.1(side), fltp, 448 kb/s\n\
            \x20 Stream #0:2[0x3](eng): Audio: pcm_s24le (in24), 48000 Hz, stereo, s32 (24 bit), 2304 kb/s\n\
            \x20 Stream #0:3[0x4](eng): Audio: wmav2, 44100 Hz, 7 channels, fltp\n\
            \x20 Stream #0:4[0x5](eng): Data: none (tmcd / 0x64636D74), 0 kb/s\n\
            \x20 Stream #0:5[0x6](eng): Data: bin_data (gpmd / 0x646D7067), 61 kb/s\n\
            \x20 Stream #0:6[0x7](eng): Data: none, 0 kb/s (default)\n";
        let s = Streams::parse(listing);
        assert_eq!(s.audio_codecs, ["ac3", "pcm_s24le", "wmav2"]);
        assert_eq!(s.audio_channels, [6, 2, 7]);
        assert_eq!(s.data, ["tmcd", "gpmd", "none"]);
        assert!(s.hdr && s.dolby_vision && !s.fits_mp4());
        assert!(s
            .blocker(true)
            .is_some_and(|b| b.why.contains("Dolby Vision") && b.permanent));
        let no_dv = Streams {
            dolby_vision: false,
            ..s
        };
        let b = no_dv.blocker(false).unwrap();
        assert!(
            b.why.contains("gpmd, none") && !b.why.contains("tmcd") && !b.permanent,
            "{b:?}"
        );
        assert_eq!(no_dv.blocker(true), None, "left out when the option is on");
        let timecode_only = Streams {
            data: vec!["tmcd".into()],
            ..Streams::default()
        };
        assert_eq!(
            timecode_only.blocker(false),
            None,
            "timecode is rebuilt in MP4/MOV"
        );
        let qtvr = Streams {
            data: vec!["qtvr".into(), "none".into()],
            ..Streams::default()
        };
        assert!(
            qtvr.blocker(true)
                .is_some_and(|b| b.why.contains("QuickTime VR") && b.permanent),
            "never re-encoded"
        );
        let opus = Streams {
            audio_codecs: vec!["opus".into(), "mp3".into(), "ac3".into()],
            ..Streams::default()
        };
        assert!(opus.fits_mp4(), "copied into MP4 as they are");
    }

    #[test]
    fn audio_is_copied_pcm_becomes_flac_and_aac_keeps_channels() {
        let streams = Streams {
            audio_codecs: vec!["ac3".into(), "pcm_s16le".into()],
            audio_channels: vec![6, 2],
            ..Streams::default()
        };
        let o = Options::default();
        let plan = EncodePlan {
            streams,
            ..EncodePlan::default()
        };
        let p = build_ffmpeg_args(Path::new("in.mov"), Path::new("out.mkv"), &o, &plan).join(" ");
        assert!(
            p.contains("-map 0:a? -c:a copy -c:a:1 flac") && !p.contains("-c:a:0"),
            "{p}"
        );
        let t_plan = EncodePlan {
            mode: Mode::TranscodeAudio,
            ..plan.clone()
        };
        let t = build_ffmpeg_args(Path::new("in.mov"), Path::new("out.mkv"), &o, &t_plan).join(" ");
        assert!(
            t.contains("-c:a aac -b:a:0 576k -b:a:1 192k") && !t.contains("-ac "),
            "{t}"
        );
        let x = build_ffmpeg_args(
            Path::new("in.mov"),
            Path::new("out.mkv"),
            &Options {
                encoder: "libx264".into(),
                ..o
            },
            &plan,
        )
        .join(" ");
        assert!(
            x.contains("-map 0:a? -c:a copy -c:a:1 flac") && !x.contains("aac"),
            "{x}"
        );
    }

    #[test]
    fn mkv_when_mp4_cannot_hold_everything() {
        let plain = Streams {
            audio: 1,
            ..Streams::default()
        };
        let subs = Streams {
            subtitles: vec!["webvtt".into()],
            ..Streams::default()
        };
        let fonts = Streams {
            attachments: 1,
            ..Streams::default()
        };
        assert_eq!(output_ext(Path::new("a.webm"), &plain), "mp4");
        assert_eq!(output_ext(Path::new("a.webm"), &subs), "mkv");
        assert_eq!(output_ext(Path::new("a.mov"), &fonts), "mkv");
        assert_eq!(output_ext(Path::new("a.mp4"), &subs), "mkv");
        assert_eq!(output_ext(Path::new("a.mkv"), &subs), "mkv");
        assert_eq!(output_ext(Path::new("a.gif"), &subs), "mp4");
        assert_eq!(
            temp_name_with(Path::new(r"C:\v\a.mov"), 2, "mkv"),
            Path::new(r"C:\v\a.mediaopti.w2.mkv")
        );
    }

    #[test]
    fn everything_else_is_carried_over() {
        let o = Options::default();
        let mut plan = EncodePlan {
            streams: Streams {
                covers: vec![3],
                ..Streams::default()
            },
            ..EncodePlan::default()
        };
        let mkv = build_ffmpeg_args(Path::new("in.mkv"), Path::new("out.mkv"), &o, &plan).join(" ");
        assert!(mkv.contains("-map 0:a? -c:a copy -map 0:s? -c:s copy -map 0:t? -map 0:3 -c:v:1 copy -disposition:v:1 attached_pic"), "{mkv}");
        assert!(
            mkv.contains("-filter:v:0 scale=")
                && mkv.contains("-pix_fmt:v:0 p010le")
                && !mkv.contains("-vf "),
            "{mkv}"
        );
        plan.streams = Streams::default();
        for mode in [Mode::TranscodeAudio, Mode::CpuFallback] {
            let p = EncodePlan {
                mode,
                ..plan.clone()
            };
            let a = build_ffmpeg_args(Path::new("in.avi"), Path::new("out.mp4"), &o, &p).join(" ");
            assert!(
                a.contains("-map 0:a? ") && !a.contains("0:a:0") && !a.contains("-map_chapters"),
                "{a}"
            );
            assert!(
                a.contains("-map 0:s? -c:s copy") && !a.contains("0:t?"),
                "no attachments in MP4: {a}"
            );
        }
        let gif = build_ffmpeg_args(Path::new("a.gif"), Path::new("a.mp4"), &o, &plan).join(" ");
        assert!(
            gif.contains("-an -fps_mode passthrough -enc_time_base demux") && !gif.contains("0:s?"),
            "{gif}"
        );
        let webp = build_ffmpeg_args(Path::new("a.webp"), Path::new("a.mp4"), &o, &plan).join(" ");
        assert!(
            webp.contains(" -an -fps_mode passthrough -enc_time_base demux ")
                && !webp.contains("0:s?"),
            "{webp}"
        );
    }

    #[test]
    fn legacy_game_videos_and_webp_route_cleanly() {
        for ext in ["bik", "xmv", "ogv", "asf", "pss", "webp"] {
            assert!(is_video_file(Path::new(&format!("clip.{ext}"))), "{ext}");
        }
        let bink = Streams {
            audio: 2,
            audio_codecs: vec!["binkaudio_dct".into(), "binkaudio_rdft".into()],
            audio_channels: vec![1, 2],
            ..Streams::default()
        };
        assert_eq!(output_ext(Path::new("cutscene.bik"), &bink), "mp4");
        let bink_plan = EncodePlan {
            streams: bink,
            ..EncodePlan::default()
        };
        let args = build_ffmpeg_args(
            Path::new("cutscene.bik"),
            Path::new("cutscene.mp4"),
            &Options::default(),
            &bink_plan,
        )
        .join(" ");
        assert!(
            args.contains("-c:a:0 aac -b:a:0 96k -c:a:1 aac -b:a:1 192k"),
            "{args}"
        );
        let xmv = Streams {
            audio: 1,
            audio_codecs: vec!["pcm_s16le".into()],
            audio_channels: vec![2],
            ..Streams::default()
        };
        assert_eq!(output_ext(Path::new("intro.xmv"), &xmv), "mkv");
        assert_eq!(
            output_ext(Path::new("anim.webp"), &Streams::default()),
            "mp4"
        );
    }

    #[test]
    fn lost_streams_are_named() {
        let before = Streams {
            audio: 2,
            subtitles: vec!["subrip".into()],
            attachments: 1,
            covers: vec![4],
            chapters: 3,
            duration: Some(600.0),
            ..Streams::default()
        };
        assert_eq!(streams_lost(&before, &before), None);
        let longer = Streams {
            audio: 3,
            duration: Some(900.0),
            ..before.clone()
        };
        assert_eq!(streams_lost(&before, &longer), None, "more is fine");
        let close = Streams {
            duration: Some(599.5),
            ..before.clone()
        };
        assert_eq!(streams_lost(&before, &close), None, "within a second");
        let film = Streams {
            duration: Some(7200.0),
            ..before.clone()
        };
        let cut = Streams {
            duration: Some(7130.0),
            ..before.clone()
        };
        assert!(streams_lost(&film, &cut)
            .unwrap()
            .contains("7200.0 s -> 7130.0 s"));
        let ts = Streams {
            duration_is_estimate: true,
            ..film
        };
        assert_eq!(streams_lost(&ts, &cut), None, "within 1% of an estimate");
        let after = Streams {
            audio: 1,
            subtitles: vec![],
            chapters: 0,
            duration: Some(500.0),
            ..before.clone()
        };
        let why = streams_lost(&before, &after).unwrap();
        assert!(
            why.contains("1 of 2 audio tracks")
                && why.contains("1 of 1 subtitles")
                && why.contains("3 of 3 chapters")
                && why.contains("600.0 s -> 500.0 s"),
            "{why}"
        );
        assert!(streams_lost(&before, &Streams::default())
            .unwrap()
            .contains("unreadable"));
        let tagged = Streams {
            tags: vec![
                (
                    "creation_time".into(),
                    "2024-05-01T10:20:30.000000Z;2024-05-01T10:20:30Z".into(),
                ),
                ("com.apple.quicktime.make".into(), "Apple".into()),
            ],
            ..before.clone()
        };
        let mkv = Streams {
            tags: vec![
                ("com.apple.quicktime.make".into(), "Apple".into()),
                ("creation_time".into(), "2024-05-01T10:20:30.000000Z".into()),
            ],
            ..before.clone()
        };
        assert_eq!(
            streams_lost(&tagged, &mkv),
            None,
            "same tags, date to the second"
        );
        let why = streams_lost(&tagged, &before).unwrap();
        assert!(
            why.contains("its tags (creation_time, com.apple.quicktime.make)"),
            "{why}"
        );
        let wmv = Streams {
            tags: vec![
                ("vbr peak".into(), "4871679".into()),
                ("toolname".into(), "WMEU".into()),
            ],
            ..before.clone()
        };
        let mkv = Streams {
            tags: vec![
                ("toolname".into(), "WMEU".into()),
                ("vbr_peak".into(), "4871679".into()),
            ],
            ..before.clone()
        };
        assert_eq!(
            streams_lost(&wmv, &mkv),
            None,
            "space written as underscore"
        );
        let changed = Streams {
            tags: vec![
                ("toolname".into(), "WMEU".into()),
                ("vbr_peak".into(), "1".into()),
            ],
            ..before.clone()
        };
        assert!(streams_lost(&wmv, &changed)
            .unwrap()
            .contains("its tags (vbr peak)"));
        assert!(!same_tag_key("vbr peak", "vbrpeak"));
        let mov = Streams {
            data: vec!["tmcd".into()],
            timecode: Some("01:00:00:00".into()),
            ..before.clone()
        };
        let mkv = Streams {
            timecode: Some("01:00:00:00".into()),
            ..before.clone()
        };
        assert_eq!(streams_lost(&mov, &mkv), None);
        assert!(streams_lost(&mov, &before)
            .unwrap()
            .contains("timecode track"));
        let other = Streams {
            timecode: Some("02:00:00:00".into()),
            ..before.clone()
        };
        assert!(streams_lost(&mov, &other)
            .unwrap()
            .contains("timecode track"));
        let both = Streams {
            tags: vec![
                ("foo bar".into(), "A".into()),
                ("foo_bar".into(), "B".into()),
            ],
            ..before
        };
        assert_eq!(streams_lost(&both, &both), None);
    }

    #[test]
    fn probes_that_did_not_read_the_file_say_nothing() {
        let locked = "[in#0 @ 000002bba4911b40] Error opening input: Permission denied\nError opening input file C:\\v\\a.mp4.\nError opening input files: Permission denied\n";
        assert!(!listing_opened(locked));
        assert!(!listing_opened(""));
        assert!(listing_opened(
            "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'a.mp4':\n  Duration: 00:00:01.00\n"
        ));
        assert!(listing_opened("[mov,mp4,m4a,3gp,3g2,mj2 @ 0] moov atom not found\nError opening input files: Invalid data found when processing input\n"));
        let config = "[parsed_showinfo_0 @ 0] config in time_base: 1/12800, frame_rate: 25/1\n";
        let frame =
            "[parsed_showinfo_0 @ 0] n:   0 pts:      0 pts_time:0       duration:    512\n";
        assert!(first_frame_read(true, &format!("{config}{frame}")));
        assert!(!first_frame_read(true, config), "no frame decoded");
        assert!(!first_frame_read(false, &format!("{config}{frame}")));

        let mut hdr = Streams {
            hdr: true,
            ..Streams::default()
        };
        assert!(!hdr.apply_hdr_showinfo(true, config));
        assert!(hdr.apply_hdr_showinfo(true, &format!("{frame}\nside data: Mastering display metadata, Content light level metadata, HDR10+")));
        assert!(hdr.mastering && hdr.light_level && hdr.hdr10_plus);
    }

    #[test]
    fn gif_and_video_timing_are_compared() {
        let gif =
            "#format: frame checksums\n#tb 0: 1/100\n#stream#, dts, pts, duration, size, hash\n\
                   0, 0, 0, 10, 100, aa\n0, 10, 10, 10, 90, bb\n0, 20, 20, 50, 80, cc\n";
        let close =
            |t: Option<(u64, f64)>| t.is_some_and(|(n, s)| n == 3 && (s - 0.7).abs() < 1e-9);
        assert!(close(packet_timing(gif)), "{:?}", packet_timing(gif));
        let mp4 = "#tb 0: 1/12800\n0, -2560, 0, 1280, 50, a\n0, -1280, 2560, 6400, 40, b\n0, 0, 1280, 1280, 30, c\n";
        assert!(close(packet_timing(mp4)), "{:?}", packet_timing(mp4));
        // A huge stream index is a key, not a vector size.
        let huge =
            "#tb 0: 1/100\n#tb 299999999999: 1/1\n0, 0, 0, 10, 1, a\n299999999999, 0, 0, 1, 1, b\n";
        assert_eq!(packet_timing(huge), Some((1, 1.0)));
        let multi = "#tb 0: 1/1000\n#tb 1: 1/44100\n\
                     0, 0, 0, 33, 100, aa\n0, 1000, 1000, 33, 90, bb\n\
                     1, -13230, -13230, 44100, 100, cc\n1, 30870, 30870, 57330, 100, dd\n";
        let t = packet_timing(multi).unwrap();
        assert_eq!(t.0, 2, "video frame count stays stream 0 only");
        assert!(
            (t.1 - 2.3).abs() < 1e-6,
            "max span includes audio stream: {}",
            t.1
        );
        assert_eq!(timing_mismatch("GIF", Some((3, 0.7)), Some((3, 0.7))), None);
        assert_eq!(
            timing_mismatch("GIF", Some((3, 0.7)), Some((3, 0.72))),
            None,
            "within half a frame"
        );
        assert!(
            timing_mismatch("GIF", Some((3, 0.7)), Some((2, 0.7))).is_some(),
            "a frame lost"
        );
        assert!(
            timing_mismatch("GIF", Some((3, 0.7)), Some((3, 1.2))).is_some(),
            "timing changed"
        );
        assert!(
            timing_mismatch("GIF", Some((3, 0.7)), None).is_some(),
            "unreadable video"
        );
        assert!(timing_mismatch("WebP", Some((10, 2.0)), Some((9, 2.0)))
            .unwrap()
            .starts_with("WebP 10 frames"));
        assert!(timing_mismatch("WebP", None, Some((10, 2.0)))
            .unwrap()
            .contains("WebP's frames"));
        assert_eq!(packet_timing("#tb 0: 1/100\n"), None);
    }

    #[test]
    fn gpu_decoding_only_for_checked_streams() {
        let ok = |report: &str| Streams::parse(report).gpu_size;
        let s = |v: &str| format!("Input #0, mov,mp4\n  Stream #0:0[0x1](und): Video: {v}\n");
        assert_eq!(ok(&s("h264 (High) (avc1 / 0x31637661), yuv420p(tv, smpte170m, progressive), 1920x1080 [SAR 1:1 DAR 16:9], 60 fps")), Some((1920, 1080)));
        assert_eq!(ok(&s("av1 (libaom-av1) (Main), yuv420p10le(tv, bt709/unknown/unknown, progressive), 2560x1920, 59.94 fps")), Some((2560, 1920)));
        assert_eq!(
            ok(&s("vp9 (Profile 0), yuv420p(tv), 641x359")),
            Some((640, 358)),
            "even, like the CPU path"
        );
        assert!(ok(&s("hevc (Main 10), yuv420p10le(tv), 3840x2160")).is_some());
        let rotated = "  Stream #0:0[0x1](und): Video: h264 (High), yuv420p(tv, bt709), 1920x1080, 30 fps\n      Metadata:\n        handler_name    : VideoHandle\n      Side data:\n        Display Matrix: rotation of -90.00 degrees\n  Stream #0:1[0x2](und): Audio: aac\n";
        assert!(ok(rotated).is_none());
        let audio_rotation = "  Stream #0:0: Video: h264 (High), yuv420p(tv), 640x360\n  Stream #0:1: Audio: aac\n      Side data:\n        Display Matrix: rotation of 90.00 degrees\n";
        assert!(
            ok(audio_rotation).is_some(),
            "only the video stream's own side data counts"
        );
        assert!(ok(&s(
            "h264 (High), yuvj420p(pc, bt470bg/bt470bg/smpte170m), 1080x1920"
        ))
        .is_none());
        assert!(ok(&s("h264 (High 4:2:2), yuv422p(progressive), 640x360")).is_none());
        assert!(ok(&s(
            "h264 (High 4:4:4 Predictive), yuv444p(progressive), 640x360"
        ))
        .is_none());
        assert!(ok(&s(
            "mpeg4 (Simple Profile) (FMP4 / 0x34504D46), yuv420p, 640x360"
        ))
        .is_none());
        assert!(ok(&s("wmv2 (WMV2 / 0x32564D57), yuv420p, 640x360")).is_none());
        let both = "  Stream #0:0: Video: mjpeg (Baseline), yuvj420p(pc), 600x600 (attached pic)\n  Stream #0:1: Video: hevc (Main), yuv420p(tv), 1920x1080\n";
        assert_eq!(ok(both), Some((1920, 1080)));
        assert!(ok("Stream #0:0: Audio: aac\n").is_none());
    }

    /// ffmpeg's stream listing, the HDR showinfo output and the packet listing: no panic,
    /// and a packet timing is never negative or NaN.
    #[test]
    fn fuzz_ffmpeg_listings() {
        let timing = "#format: frame checksums\n#tb 0: 1/100\n#stream#, dts, pts, duration, size, hash\n0, 0, 0, 10, 100, aa\n0, 10, 10, 10, 90, bb\n0, 20, 20, 50, 80, cc\n";
        let multi = "#tb 0: 1/1000\n#tb 1: 1/44100\n0, 0, 0, 33, 100, aa\n0, 1000, 1000, 33, 90, bb\n1, 0, 0, 1024, 4, cc\n";
        let showinfo = "[Parsed_showinfo_0 @ 0] n:   0 pts:      0 pts_time:0 color_trc:smpte2084\nside data: Mastering display metadata, Content light level metadata\n";
        crate::fuzz::run_text(
            "ffmpeg_listings",
            &[LISTING, timing, multi, showinfo],
            4096,
            |t| {
                let mut s = Streams::parse(t);
                let _ = s.apply_hdr_showinfo(true, t);
                let _ = (listing_opened(t), first_frame_read(true, t));
                if let Some((_, span)) = packet_timing(t) {
                    assert!(span >= 0.0 && !span.is_nan(), "span {span}");
                }
            },
        );
    }
}
