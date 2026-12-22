//! Option normalization and user-facing batch configuration.

use std::path::PathBuf;

pub use crate::format::{ext_lower, is_animated_picture, is_gif, is_webp};

const ALLOWED_CRF: &[u32] = &[20, 23, 26];
const ALLOWED_PRESETS: &[&str] = &[
    "ultrafast",
    "superfast",
    "veryfast",
    "faster",
    "fast",
    "medium",
    "slow",
    "slower",
    "veryslow",
];
#[cfg(test)]
pub const ALLOWED_ENCODERS: &[&str] = &["av1_nvenc", "hevc_nvenc", "h264_nvenc", "libx264"];
const ALLOWED_CONCURRENCY: &[u32] = &[1, 2, 3, 4];
/// GIF size limits in MB: GIFs below the limit stay GIFs (the image engine optimizes them).
/// `NO_GIFS` means GIFs are never converted to video.
pub const NO_GIFS: u32 = u32::MAX;
pub const ALLOWED_GIF_MIN_MB: &[u32] = &[0, 1, 5, NO_GIFS];
/// VMAF floors for the quality-checked fallback; 0 turns it off.
pub const ALLOWED_VMAF_FLOOR: &[u32] = &[0, 93, 95];
const ALLOWED_IMAGE_TARGETS: &[u32] = &[80, 85, 93];
/// Images at the same time (`Options::cpu_jobs`); 0 = automatic (every core but one).
pub const ALLOWED_CPU_JOBS: &[u32] = &[0, 1, 2, 4, 6, 8, 12, 16, 24, 32, 48, 64, 100, 150, 200];

/// Supported video encoders and their hardware/bit-depth/dimension characteristics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoEncoder {
    Av1Nvenc,
    HevcNvenc,
    H264Nvenc,
    Libx264,
}

impl VideoEncoder {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "av1_nvenc" => Some(Self::Av1Nvenc),
            "hevc_nvenc" => Some(Self::HevcNvenc),
            "h264_nvenc" => Some(Self::H264Nvenc),
            "libx264" => Some(Self::Libx264),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Av1Nvenc => "av1_nvenc",
            Self::HevcNvenc => "hevc_nvenc",
            Self::H264Nvenc => "h264_nvenc",
            Self::Libx264 => "libx264",
        }
    }

    pub fn is_nvenc(self) -> bool {
        !matches!(self, Self::Libx264)
    }

    pub fn is_10bit_nvenc(self) -> bool {
        matches!(self, Self::Av1Nvenc | Self::HevcNvenc)
    }

    /// Minimum even-rounded `(width, height)` accepted by NVENC (`None` for CPU `libx264`).
    pub fn nvenc_min_side(self) -> Option<(u32, u32)> {
        match self {
            Self::Av1Nvenc | Self::HevcNvenc => Some((130, 130)),
            Self::H264Nvenc => Some((146, 130)),
            Self::Libx264 => None,
        }
    }
}

/// What happens to an original once a smaller version replaces it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Originals {
    Delete,
    RecycleBin,
    /// Moved into a backup folder that mirrors the scanned folder's structure.
    /// `None`: next to the scanned folder, as `<folder> (originals)`.
    BackupFolder(Option<PathBuf>),
}

/// How images (PNG, JPEG, small GIFs) are optimized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageMode {
    Off,
    /// Pixel-identical only.
    Lossless,
    /// Also lossy, at the lowest quality that keeps SSIMULACRA2 >= 93.
    Lossy,
}

/// Which lossless format conversions are on (each changes the file extension).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conversions {
    /// WAV -> FLAC.
    pub wav: bool,
    /// BMP/TGA -> PNG.
    pub images: bool,
    /// CBR -> CBZ.
    pub cbr: bool,
    /// RAR -> 7z (opt-in: a 7z has no recovery record, and other tools may expect the RAR).
    pub rar: bool,
}

impl Conversions {
    /// The default: every conversion but RAR -> 7z.
    pub const DEFAULT: Self = Self {
        wav: true,
        images: true,
        cbr: true,
        rar: false,
    };
    #[cfg(test)]
    pub const ALL: Self = Self {
        rar: true,
        ..Self::DEFAULT
    };
    #[cfg(test)]
    pub const NONE: Self = Self {
        wav: false,
        images: false,
        cbr: false,
        rar: false,
    };
}

#[derive(Clone, Debug)]
pub struct Options {
    pub crf: u32,
    pub preset: String,
    pub encoder: String,
    pub concurrency: u32,
    /// Images processed at the same time (0: every core but one). Beyond that automatic
    /// count, an image starts only when free memory covers it.
    pub cpu_jobs: u32,
    pub originals: Originals,
    /// Animated GIFs smaller than this stay GIFs (`u64::MAX`: no GIF is converted).
    pub gif_min_bytes: u64,
    /// When the preset output is not smaller, retry with stronger settings and accept the
    /// result only if its VMAF stays at or above this floor. `None`: no retry.
    pub vmaf_floor: Option<f64>,
    pub images: ImageMode,
    /// The SSIMULACRA2 floor of lossy pictures (`image::DEFAULT_TARGET`: 93, 85 or 80). Audio
    /// cover art and PDF pictures keep 93.
    pub image_target: u32,
    /// Lossless format conversions (WAV -> FLAC, BMP/TGA -> PNG, CBR -> CBZ), each on or off.
    pub convert: Conversions,
    /// Videos (and animated GIFs over the limit) are processed at all.
    pub videos: bool,
    /// Documents (PDF, Office, EPUB, comics) are processed at all.
    pub docs: bool,
    /// PDF images may be re-encoded lossily (SSIMULACRA2 >= 93, every page rendered and
    /// checked), when images are visually lossless too. Text and vectors are never touched.
    pub lossy_docs: bool,
    /// Audio files (cover art, FLAC/Ogg repacking, WAV -> FLAC): off, lossless, or cover art
    /// visually lossless (the audio itself is always identical).
    pub audio: ImageMode,
    /// Where CPU jobs keep their work files (`None`: the system temp folder).
    pub temp_dir: Option<PathBuf>,
    /// Rename pictures whose extension doesn't match their format (a JPEG named .png).
    pub fix_ext: bool,
    /// Advanced: GPU decoding allowed (see `Engine::gpu_decode_for`).
    pub gpu_decoding: bool,
    /// Advanced: the maximum-effort parts in use.
    pub max: crate::image::Max,
    /// Advanced: data tracks no container can carry over (GoPro telemetry, iPhone metadata)
    /// are left out of the new version instead of keeping the video as it is.
    pub drop_data: bool,
    /// Advanced: remove metadata from pictures (EXIF, comments, text chunks; colour profiles
    /// and rotation stay) and padding from FLAC/MP3 tags. Audio tags are never removed.
    pub strip: bool,
    /// Advanced: with `strip`, files processed without it are done again.
    pub redo_stripped: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            crf: 23,
            preset: "slow".into(),
            encoder: VideoEncoder::Av1Nvenc.as_str().into(),
            concurrency: 4,
            cpu_jobs: 0,
            originals: Originals::RecycleBin,
            gif_min_bytes: 1024 * 1024,
            vmaf_floor: Some(93.0),
            images: ImageMode::Lossy,
            image_target: crate::image::DEFAULT_TARGET,
            convert: Conversions::DEFAULT,
            videos: true,
            docs: true,
            lossy_docs: true,
            audio: ImageMode::Lossy,
            temp_dir: None,
            fix_ext: false,
            gpu_decoding: true,
            max: crate::image::Max::chosen(),
            drop_data: false,
            strip: false,
            redo_stripped: false,
        }
    }
}

impl Options {
    pub fn video_encoder(&self) -> VideoEncoder {
        VideoEncoder::parse(&self.encoder).unwrap_or(VideoEncoder::Av1Nvenc)
    }

    /// Clamps any out-of-range values back to defaults and clears blank folder paths.
    pub fn validated(mut self) -> Self {
        let d = Options::default();
        if !ALLOWED_CRF.contains(&self.crf) {
            self.crf = d.crf;
        }
        if !ALLOWED_PRESETS.contains(&self.preset.as_str()) {
            self.preset = d.preset;
        }
        if VideoEncoder::parse(&self.encoder).is_none() {
            self.encoder = d.encoder;
        }
        if !ALLOWED_CONCURRENCY.contains(&self.concurrency) {
            self.concurrency = d.concurrency;
        }
        if !ALLOWED_CPU_JOBS.contains(&self.cpu_jobs) {
            self.cpu_jobs = d.cpu_jobs;
        }
        if !ALLOWED_IMAGE_TARGETS.contains(&self.image_target) {
            self.image_target = d.image_target;
        }
        if self.vmaf_floor.is_some_and(|v| {
            !ALLOWED_VMAF_FLOOR
                .iter()
                .skip(1)
                .any(|&f| f64::from(f) == v)
        }) {
            self.vmaf_floor = d.vmaf_floor;
        }
        if let Originals::BackupFolder(ref mut dir) = self.originals {
            if dir
                .as_ref()
                .is_some_and(|p| p.as_os_str().to_string_lossy().trim().is_empty())
            {
                *dir = None;
            }
        }
        if self
            .temp_dir
            .as_ref()
            .is_some_and(|p| p.as_os_str().to_string_lossy().trim().is_empty())
        {
            self.temp_dir = None;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_encoder_parses_and_classifies() {
        for name in ALLOWED_ENCODERS {
            let enc = VideoEncoder::parse(name).expect(name);
            assert_eq!(enc.as_str(), *name);
        }
        assert_eq!(VideoEncoder::parse("bogus"), None);
        assert!(VideoEncoder::Av1Nvenc.is_nvenc() && VideoEncoder::Av1Nvenc.is_10bit_nvenc());
        assert!(VideoEncoder::HevcNvenc.is_nvenc() && VideoEncoder::HevcNvenc.is_10bit_nvenc());
        assert!(VideoEncoder::H264Nvenc.is_nvenc() && !VideoEncoder::H264Nvenc.is_10bit_nvenc());
        assert!(!VideoEncoder::Libx264.is_nvenc() && !VideoEncoder::Libx264.is_10bit_nvenc());
    }

    #[test]
    fn normalizes_invalid_options_to_defaults() {
        let o = Options {
            crf: 99,
            preset: "bogus".into(),
            encoder: "rm -rf".into(),
            concurrency: 9,
            cpu_jobs: 5_000,
            vmaf_floor: Some(50.0),
            image_target: 77,
            temp_dir: Some(PathBuf::from("  ")),
            originals: Originals::BackupFolder(Some(PathBuf::from("   "))),
            ..Options::default()
        }
        .validated();
        assert_eq!(
            o.audio,
            ImageMode::Lossy,
            "audio: cover art visually lossless by default"
        );
        assert!(o.temp_dir.is_none() && !o.fix_ext);
        assert_eq!(
            o.originals,
            Originals::BackupFolder(None),
            "blank backup_dir becomes default folder"
        );
        assert_eq!(
            o.convert,
            Conversions::DEFAULT,
            "conversions on by default, but RAR -> 7z"
        );
        assert!(!o.convert.rar);
        assert!(o.videos && o.docs);
        assert_eq!(
            o.images,
            ImageMode::Lossy,
            "images: visually lossless by default"
        );
        assert_eq!(
            o.image_target, 93,
            "an unknown value keeps the default floor"
        );
        assert_eq!(o.crf, 23);
        assert_eq!(o.preset, "slow");
        assert_eq!(o.encoder, "av1_nvenc");
        assert_eq!(o.concurrency, 4);
        assert_eq!(o.cpu_jobs, 0, "an unknown count is automatic");
        assert_eq!(o.gif_min_bytes, 1024 * 1024);
        assert_eq!(o.vmaf_floor, Some(93.0));
        assert_eq!(
            Options::default().originals,
            Originals::RecycleBin,
            "originals go to the Recycle Bin by default"
        );
    }
}
