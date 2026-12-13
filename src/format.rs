//! Unified media format registry: every supported video, animated-picture, image, audio and
//! document format, plus its routing, tool requirements, quality-floor policy and disk budget
//! factor in one authoritative table.

use std::path::Path;

pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mts", "m2ts", "flv", "m4v", "mkv", "mov", "webm", "avi", "wmv", "ts", "3gp", "mpg",
    "mpeg", "gif", "webp", "bik", "xmv", "ogv", "asf", "pss",
];

/// Legacy/non-MP4 containers that remux cleanly into `.mp4`.
pub const REMUX_TO_MP4_EXTS: &[&str] = &[
    "mts", "m2ts", "flv", "webm", "m4v", "mov", "avi", "wmv", "ts", "3gp", "mpg", "mpeg", "gif",
    "webp", "bik", "xmv", "ogv", "asf", "pss",
];

/// Formats processed by the CPU workers (audio, documents/archives, images).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Kind {
    Png = 0,
    Jpg = 1,
    Gif = 2,
    /// Audio: cover art and re-encoding, see [`crate::audio`].
    Flac = 3,
    Mp3 = 4,
    /// Converted to FLAC (integer PCM only), when conversions are on.
    Wav = 5,
    /// Ogg Vorbis, repacked losslessly by OptiVorbis.
    Ogg = 6,
    /// Ogg Opus: embedded cover art (`METADATA_BLOCK_PICTURE`) optimized; audio pages copied verbatim.
    Opus = 7,
    /// Other lossless audio (ALAC in .m4a, AIFF, APE, WavPack, TTA), converted to FLAC when
    /// conversions are on and the FLAC is smaller. (An .m4a holding AAC is left alone.)
    LosslessAudio = 8,
    /// Converted to PNG (pixel-identical), when conversions are on.
    Bmp = 9,
    Tga = 10,
    /// Office, OpenDocument and EPUB: zip repacked, pictures inside optimized losslessly.
    Doc = 11,
    /// Plain ZIP archive: recompressed losslessly at maximum Deflate effort (`ect -9`).
    Zip = 12,
    /// Comic book archive (zip): pictures inside follow the image setting.
    Cbz = 13,
    /// Comic book archive (RAR), converted to CBZ when conversions are on.
    Cbr = 14,
    /// PDF: qpdf rewrite, images optimized (see [`crate::pdf`]).
    Pdf = 15,
    /// RAR archive, converted to 7z when that conversion is on (off by default).
    Rar = 16,
}

/// Which format-conversion toggle in `Options::convert` gates a format, if any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversionGate {
    Wav,
    Images,
    Cbr,
    Rar,
}

/// Which visually-lossless quality floor applies when lossy optimization runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QualityPolicy {
    /// Follows the user's Images selector (93 / 85 / 80).
    PictureFloor,
    /// Always keeps the default 93 floor (PDF pages stay readable) and requires `lossy_docs`.
    PdfDefault,
    /// No lossy pass.
    None,
}

/// Which lossy tool capability group a format needs to run its visually-lossless search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LossyTools {
    Png,
    Jpg,
    BothPictures,
    Pdf,
    None,
}

/// Whether `process_image` can read the source file directly without copying it to `WorkDir`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InPlace {
    /// Audio files under 248 chars (never modified in place; tools write into `work`).
    ShortPath,
    /// Standalone pictures whose extension matches content and path is short ASCII.
    MatchingAsciiShort,
    /// Always copy to an ASCII name inside `work`.
    Never,
}

/// Declarative specification of one CPU-worker media format.
#[derive(Clone, Copy, Debug)]
pub struct FormatSpec {
    pub label: &'static str,
    pub canonical_ext: &'static str,
    /// Queue stage: 0 = audio, 1 = documents/archives, 2 = images.
    pub stage: usize,
    pub is_archive: bool,
    pub conversion: Option<ConversionGate>,
    pub required_tools: &'static [&'static str],
    pub lossy_tools: LossyTools,
    pub quality_policy: QualityPolicy,
    /// Standalone picture that gets multi-thread tools (`threads: 0`) and pixel-based lossy estimates.
    pub is_standalone_picture: bool,
    /// Misnamed-extension fixing (`--fix-ext`) applies to this format.
    pub fix_ext_eligible: bool,
    /// Guard against data appended after the end of the image (motion photo, gain map, cards).
    pub has_trailing_guard: bool,
    pub in_place: InPlace,
    /// Temp-space multiplier for `WorkDir` reservation (when not reading in place as short audio).
    pub work_factor: u64,
}

impl Kind {
    pub const COUNT: usize = 17;

    #[cfg(test)]
    pub const ALL: [Self; Self::COUNT] = [
        Self::Png,
        Self::Jpg,
        Self::Gif,
        Self::Flac,
        Self::Mp3,
        Self::Wav,
        Self::Ogg,
        Self::Opus,
        Self::LosslessAudio,
        Self::Bmp,
        Self::Tga,
        Self::Doc,
        Self::Zip,
        Self::Cbz,
        Self::Cbr,
        Self::Pdf,
        Self::Rar,
    ];

    pub const fn spec(self) -> &'static FormatSpec {
        match self {
            Self::Png => &FormatSpec {
                label: "PNG",
                canonical_ext: "png",
                stage: 2,
                is_archive: false,
                conversion: None,
                required_tools: &["oxipng"],
                lossy_tools: LossyTools::Png,
                quality_policy: QualityPolicy::PictureFloor,
                is_standalone_picture: true,
                fix_ext_eligible: true,
                has_trailing_guard: true,
                in_place: InPlace::MatchingAsciiShort,
                work_factor: 4,
            },
            Self::Jpg => &FormatSpec {
                label: "JPG",
                canonical_ext: "jpg",
                stage: 2,
                is_archive: false,
                conversion: None,
                required_tools: &["jpegtran"],
                lossy_tools: LossyTools::Jpg,
                quality_policy: QualityPolicy::PictureFloor,
                is_standalone_picture: true,
                fix_ext_eligible: true,
                has_trailing_guard: true,
                in_place: InPlace::MatchingAsciiShort,
                work_factor: 4,
            },
            Self::Gif => &FormatSpec {
                label: "GIF",
                canonical_ext: "gif",
                stage: 2,
                is_archive: false,
                conversion: None,
                required_tools: &["gifsicle"],
                lossy_tools: LossyTools::None,
                quality_policy: QualityPolicy::PictureFloor,
                is_standalone_picture: false,
                fix_ext_eligible: true,
                has_trailing_guard: true,
                in_place: InPlace::MatchingAsciiShort,
                work_factor: 4,
            },
            Self::Flac => &FormatSpec {
                label: "FLAC",
                canonical_ext: "flac",
                stage: 0,
                is_archive: false,
                conversion: None,
                required_tools: &["flac", "oxipng", "jpegtran"],
                lossy_tools: LossyTools::BothPictures,
                quality_policy: QualityPolicy::PictureFloor,
                is_standalone_picture: false,
                fix_ext_eligible: false,
                has_trailing_guard: false,
                in_place: InPlace::ShortPath,
                work_factor: 4,
            },
            Self::Mp3 => &FormatSpec {
                label: "MP3",
                canonical_ext: "mp3",
                stage: 0,
                is_archive: false,
                conversion: None,
                required_tools: &["oxipng", "jpegtran"],
                lossy_tools: LossyTools::BothPictures,
                quality_policy: QualityPolicy::PictureFloor,
                is_standalone_picture: false,
                fix_ext_eligible: false,
                has_trailing_guard: false,
                in_place: InPlace::ShortPath,
                work_factor: 4,
            },
            Self::Wav => &FormatSpec {
                label: "WAV",
                canonical_ext: "wav",
                stage: 0,
                is_archive: false,
                conversion: Some(ConversionGate::Wav),
                required_tools: &["flac"],
                lossy_tools: LossyTools::None,
                quality_policy: QualityPolicy::None,
                is_standalone_picture: false,
                fix_ext_eligible: false,
                has_trailing_guard: false,
                in_place: InPlace::Never,
                work_factor: 4,
            },
            Self::Ogg => &FormatSpec {
                label: "OGG",
                canonical_ext: "ogg",
                stage: 0,
                is_archive: false,
                conversion: None,
                required_tools: &["optivorbis"],
                lossy_tools: LossyTools::None,
                quality_policy: QualityPolicy::None,
                is_standalone_picture: false,
                fix_ext_eligible: false,
                has_trailing_guard: false,
                in_place: InPlace::ShortPath,
                work_factor: 4,
            },
            Self::Opus => &FormatSpec {
                label: "OPUS",
                canonical_ext: "opus",
                stage: 0,
                is_archive: false,
                conversion: None,
                required_tools: &["oxipng", "jpegtran"],
                lossy_tools: LossyTools::BothPictures,
                quality_policy: QualityPolicy::PictureFloor,
                is_standalone_picture: false,
                fix_ext_eligible: false,
                has_trailing_guard: false,
                in_place: InPlace::ShortPath,
                work_factor: 4,
            },
            Self::LosslessAudio => &FormatSpec {
                label: "ALAC/AIFF/APE/WavPack/TTA",
                canonical_ext: "bin",
                stage: 0,
                is_archive: false,
                conversion: Some(ConversionGate::Wav),
                required_tools: &["flac", "oxipng", "jpegtran"],
                lossy_tools: LossyTools::BothPictures,
                quality_policy: QualityPolicy::PictureFloor,
                is_standalone_picture: false,
                fix_ext_eligible: false,
                has_trailing_guard: false,
                in_place: InPlace::Never,
                work_factor: 4,
            },
            Self::Bmp => &FormatSpec {
                label: "BMP",
                canonical_ext: "bmp",
                stage: 2,
                is_archive: false,
                conversion: Some(ConversionGate::Images),
                required_tools: &["oxipng"],
                lossy_tools: LossyTools::Png,
                quality_policy: QualityPolicy::PictureFloor,
                is_standalone_picture: true,
                fix_ext_eligible: true,
                has_trailing_guard: false,
                in_place: InPlace::Never,
                work_factor: 4,
            },
            Self::Tga => &FormatSpec {
                label: "TGA",
                canonical_ext: "tga",
                stage: 2,
                is_archive: false,
                conversion: Some(ConversionGate::Images),
                required_tools: &["oxipng"],
                lossy_tools: LossyTools::Png,
                quality_policy: QualityPolicy::PictureFloor,
                is_standalone_picture: true,
                fix_ext_eligible: false,
                has_trailing_guard: false,
                in_place: InPlace::Never,
                work_factor: 4,
            },
            Self::Doc => &FormatSpec {
                label: "Office/EPUB",
                canonical_ext: "bin",
                stage: 1,
                is_archive: true,
                conversion: None,
                required_tools: &["oxipng", "jpegtran"],
                lossy_tools: LossyTools::None,
                quality_policy: QualityPolicy::None,
                is_standalone_picture: false,
                fix_ext_eligible: false,
                has_trailing_guard: false,
                in_place: InPlace::Never,
                work_factor: 4,
            },
            Self::Zip => &FormatSpec {
                label: "ZIP",
                canonical_ext: "zip",
                stage: 1,
                is_archive: true,
                conversion: None,
                required_tools: &["ect"],
                lossy_tools: LossyTools::None,
                quality_policy: QualityPolicy::None,
                is_standalone_picture: false,
                fix_ext_eligible: false,
                has_trailing_guard: false,
                in_place: InPlace::Never,
                work_factor: 4,
            },
            Self::Cbz => &FormatSpec {
                label: "CBZ",
                canonical_ext: "cbz",
                stage: 1,
                is_archive: true,
                conversion: None,
                required_tools: &["oxipng", "jpegtran"],
                lossy_tools: LossyTools::BothPictures,
                quality_policy: QualityPolicy::PictureFloor,
                is_standalone_picture: false,
                fix_ext_eligible: false,
                has_trailing_guard: false,
                in_place: InPlace::Never,
                work_factor: 4,
            },
            Self::Cbr => &FormatSpec {
                label: "CBR",
                canonical_ext: "cbr",
                stage: 1,
                is_archive: true,
                conversion: Some(ConversionGate::Cbr),
                required_tools: &["7z", "oxipng", "jpegtran"],
                lossy_tools: LossyTools::BothPictures,
                quality_policy: QualityPolicy::PictureFloor,
                is_standalone_picture: false,
                fix_ext_eligible: false,
                has_trailing_guard: false,
                in_place: InPlace::Never,
                work_factor: 4,
            },
            Self::Rar => &FormatSpec {
                label: "RAR",
                canonical_ext: "rar",
                stage: 1,
                is_archive: true,
                conversion: Some(ConversionGate::Rar),
                required_tools: &["7z"],
                lossy_tools: LossyTools::None,
                quality_policy: QualityPolicy::None,
                is_standalone_picture: false,
                fix_ext_eligible: false,
                has_trailing_guard: false,
                in_place: InPlace::Never,
                work_factor: 4,
            },
            Self::Pdf => &FormatSpec {
                label: "PDF",
                canonical_ext: "pdf",
                stage: 1,
                is_archive: false,
                conversion: None,
                required_tools: &["qpdf", "jpegtran", "djpeg"],
                lossy_tools: LossyTools::Pdf,
                quality_policy: QualityPolicy::PdfDefault,
                is_standalone_picture: false,
                fix_ext_eligible: false,
                has_trailing_guard: false,
                in_place: InPlace::Never,
                work_factor: 16,
            },
        }
    }

    pub const fn is_audio(self) -> bool {
        self.spec().stage == 0
    }

    pub const fn is_archive(self) -> bool {
        self.spec().is_archive
    }

    /// Documents: PDF, Office/ODF/EPUB, comics, plain ZIPs.
    pub const fn is_document(self) -> bool {
        self.spec().stage == 1
    }

    /// The CPU queue stage: 0 audio, 1 documents, 2 images.
    pub const fn stage(self) -> usize {
        self.spec().stage
    }

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn label(self) -> &'static str {
        self.spec().label
    }

    /// CPU worker format by file extension (GIFs are routed separately when animated and large).
    pub fn of(path: &Path) -> Option<Self> {
        match ext_lower(path).as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" | "jpe" | "jfif" => Some(Self::Jpg),
            "gif" => Some(Self::Gif),
            "flac" => Some(Self::Flac),
            "mp3" => Some(Self::Mp3),
            "wav" => Some(Self::Wav),
            "m4a" | "aif" | "aiff" | "aifc" | "ape" | "wv" | "tta" => Some(Self::LosslessAudio),
            "ogg" | "oga" => Some(Self::Ogg),
            "opus" => Some(Self::Opus),
            "bmp" => Some(Self::Bmp),
            "tga" => Some(Self::Tga),
            "docx" | "xlsx" | "pptx" | "docm" | "xlsm" | "pptm" | "odt" | "ods" | "odp" | "odg"
            | "epub" => Some(Self::Doc),
            "zip" => Some(Self::Zip),
            "cbz" => Some(Self::Cbz),
            "cbr" => Some(Self::Cbr),
            "rar" => Some(Self::Rar),
            "pdf" => Some(Self::Pdf),
            _ => None,
        }
    }
}

pub fn ext_lower(path: &Path) -> String {
    path.extension()
        .map_or_default(|e| e.to_string_lossy().to_lowercase())
}

pub fn is_gif(path: &Path) -> bool {
    ext_lower(path) == "gif"
}

pub fn is_webp(path: &Path) -> bool {
    ext_lower(path) == "webp"
}

/// Animated picture formats converted to video when animated (GIF, WebP).
pub fn is_animated_picture(path: &Path) -> bool {
    is_gif(path) || is_webp(path)
}

pub fn is_video_file(path: &Path) -> bool {
    VIDEO_EXTENSIONS.contains(&ext_lower(path).as_str())
}

/// Whether `path` belongs to any format mediaopti scans (video, animated picture, or CPU format).
pub fn is_scanned_media(path: &Path) -> bool {
    is_video_file(path) || Kind::of(path).is_some()
}

/// Whether `file` could be the original that a temp file `temp` (video or CPU) was created from.
pub fn could_be_source(file: &Path, temp: &Path, video_temp: bool) -> bool {
    if video_temp {
        return is_video_file(file) || Kind::of(file) == Some(Kind::Gif);
    }
    let family = |p: &Path| Kind::of(p).map(Kind::stage);
    family(file).is_some() && family(file) == family(temp)
}

/// Graphic Control Extension block header in a GIF stream.
const GIF_GCE_MARKER: [u8; 3] = [0x21, 0xF9, 0x04];

/// Returns true only for real animated GIFs: at least 16x16 and more than one frame.
/// Static 1-frame GIFs and spacer GIFs (DOT.GIF, spacer.gif) return false.
/// Reads in chunks and stops at the second frame marker, so large GIFs aren't loaded whole.
pub fn is_animated_and_valid_gif(mut reader: impl std::io::Read) -> bool {
    let mut header = [0u8; 13];
    if reader.read_exact(&mut header).is_err()
        || !(header.starts_with(b"GIF89a") || header.starts_with(b"GIF87a"))
    {
        return false;
    }
    let width = u16::from_le_bytes([header[6], header[7]]);
    let height = u16::from_le_bytes([header[8], header[9]]);
    if width < 16 || height < 16 {
        return false;
    }

    // Count Graphic Control Extension blocks: more than one means animated.
    let mut buf = vec![0u8; 64 * 1024];
    let mut carry = 0usize; // bytes kept from the previous chunk so markers can span chunks
    let mut found = 0;
    loop {
        let n = match reader.read(&mut buf[carry..]) {
            Ok(0) | Err(_) => return false,
            Ok(n) => n,
        };
        let filled = carry + n;
        let window = &buf[..filled];
        let mut i = 0;
        while i + 3 <= filled {
            if window[i..i + 3] == GIF_GCE_MARKER {
                found += 1;
                if found >= 2 {
                    return true;
                }
                i += 3;
            } else {
                i += 1;
            }
        }
        // Keep the last two bytes (a marker can't start later than that).
        carry = filled.min(2);
        buf.copy_within(filled - carry..filled, 0);
    }
}

/// Whether `reader` is an animated WebP (`RIFF....WEBP` with a `VP8X` chunk whose
/// animation bit is set, canvas at least 16x16, and at least two `ANMF` frame chunks).
/// Streams chunk headers without decoding pixels.
pub fn is_animated_and_valid_webp(mut reader: impl std::io::Read) -> bool {
    use std::io::Read;
    let mut head = [0u8; 12];
    if reader.read_exact(&mut head).is_err() || &head[..4] != b"RIFF" || &head[8..12] != b"WEBP" {
        return false;
    }
    let mut has_anim_flag = false;
    let mut frames = 0u32;
    let mut chunks = 0u32;
    let mut hdr = [0u8; 8];
    while chunks < 50_000 && reader.read_exact(&mut hdr).is_ok() {
        chunks += 1;
        let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        // RIFF chunks are padded to an even byte boundary.
        let padded = u64::from(len) + u64::from(len & 1);
        match &hdr[..4] {
            b"VP8X" => {
                if len < 10 {
                    return false;
                }
                let mut vp8x = [0u8; 10];
                if reader.read_exact(&mut vp8x).is_err() {
                    return false;
                }
                let anim = vp8x[0] & 0x02 != 0;
                let width = 1
                    + (u32::from(vp8x[4]) | (u32::from(vp8x[5]) << 8) | (u32::from(vp8x[6]) << 16));
                let height = 1
                    + (u32::from(vp8x[7]) | (u32::from(vp8x[8]) << 8) | (u32::from(vp8x[9]) << 16));
                if !anim || width < 16 || height < 16 {
                    return false;
                }
                has_anim_flag = true;
                if padded > 10
                    && std::io::copy(&mut reader.by_ref().take(padded - 10), &mut std::io::sink())
                        .unwrap_or(0)
                        != padded - 10
                {
                    return false;
                }
            }
            b"ANMF" => {
                if !has_anim_flag {
                    return false;
                }
                frames += 1;
                if frames >= 2 {
                    return true;
                }
                if std::io::copy(&mut reader.by_ref().take(padded), &mut std::io::sink())
                    .unwrap_or(0)
                    != padded
                {
                    return false;
                }
            }
            _ => {
                if std::io::copy(&mut reader.by_ref().take(padded), &mut std::io::sink())
                    .unwrap_or(0)
                    != padded
                {
                    return false;
                }
            }
        }
    }
    false
}

/// Whether `path` on disk is a valid multi-frame animated GIF or WebP (`>= 16x16`).
pub fn is_valid_animated_picture(path: &Path) -> bool {
    std::fs::File::open(path).is_ok_and(|f| {
        let r = std::io::BufReader::new(f);
        if is_webp(path) {
            is_animated_and_valid_webp(r)
        } else {
            is_animated_and_valid_gif(r)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn gif(w: u16, h: u16, frames: usize, padding_between: usize) -> Vec<u8> {
        let mut g = b"GIF89a".to_vec();
        g.extend(w.to_le_bytes());
        g.extend(h.to_le_bytes());
        g.extend([0u8; 3]);
        g.extend(vec![0u8; 20]);
        for _ in 0..frames {
            g.extend(vec![0u8; padding_between]);
            g.extend([0x21, 0xF9, 0x04]);
        }
        g
    }

    #[test]
    fn gif_detection() {
        assert!(!is_animated_and_valid_gif(Cursor::new(gif(32, 32, 1, 10))));
        assert!(is_animated_and_valid_gif(Cursor::new(gif(32, 32, 2, 10))));
        assert!(!is_animated_and_valid_gif(Cursor::new(gif(1, 1, 5, 10)))); // spacer
        assert!(!is_animated_and_valid_gif(Cursor::new(
            b"not a gif at all".to_vec()
        )));
    }

    #[test]
    fn webp_animation_detection() {
        let make = |w: u32, h: u32, anim: bool, anmf_count: usize| -> Vec<u8> {
            let mut body = Vec::new();
            body.extend_from_slice(b"WEBP");
            body.extend_from_slice(b"VP8X");
            body.extend_from_slice(&10u32.to_le_bytes());
            let mut vp8x = [0u8; 10];
            if anim {
                vp8x[0] = 0x02;
            }
            let (wm, hm) = (w - 1, h - 1);
            vp8x[4..7].copy_from_slice(&wm.to_le_bytes()[..3]);
            vp8x[7..10].copy_from_slice(&hm.to_le_bytes()[..3]);
            body.extend_from_slice(&vp8x);
            for _ in 0..anmf_count {
                body.extend_from_slice(b"ANMF");
                body.extend_from_slice(&3u32.to_le_bytes()); // odd length exercises RIFF padding
                body.extend_from_slice(&[1, 2, 3, 0]);
            }
            let mut out = b"RIFF".to_vec();
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&body);
            out
        };
        assert!(is_animated_and_valid_webp(Cursor::new(make(
            64, 64, true, 2
        ))));
        assert!(!is_animated_and_valid_webp(Cursor::new(make(
            64, 64, true, 1
        ))));
        assert!(!is_animated_and_valid_webp(Cursor::new(make(
            64, 64, false, 2
        ))));
        assert!(!is_animated_and_valid_webp(Cursor::new(make(
            8, 8, true, 3
        ))));
        assert!(!is_animated_and_valid_webp(Cursor::new(
            b"not a webp".to_vec()
        )));
    }

    #[test]
    fn gif_markers_split_across_chunks_are_found() {
        // Second marker straddles the 64 KiB chunk boundary.
        let mut g = gif(64, 64, 1, 0);
        let pad = 64 * 1024 - (g.len() - 13) - 1;
        g.extend(vec![0u8; pad]);
        g.extend([0x21, 0xF9, 0x04]);
        assert!(is_animated_and_valid_gif(Cursor::new(g)));
    }

    #[test]
    fn kind_all_and_specs_are_consistent() {
        assert_eq!(Kind::ALL.len(), Kind::COUNT);
        for (idx, kind) in Kind::ALL.iter().copied().enumerate() {
            assert_eq!(kind.index(), idx, "{kind:?}");
            let s = kind.spec();
            assert!(!s.label.is_empty(), "{kind:?}");
            assert!(s.stage <= 2, "{kind:?}");
            assert!(!s.required_tools.is_empty(), "{kind:?}");
            assert!(s.work_factor >= 4, "{kind:?}");
        }
        assert!(is_scanned_media(Path::new("a.bik")));
        assert!(is_scanned_media(Path::new("a.opus")));
        assert!(is_scanned_media(Path::new("a.zip")));
        assert!(!is_scanned_media(Path::new("readme.txt")));
        assert!(could_be_source(
            Path::new("a.wav"),
            Path::new("a.mediaopti.i1.flac"),
            false
        ));
        assert!(!could_be_source(
            Path::new("a.png"),
            Path::new("a.mediaopti.i1.flac"),
            false
        ));
        assert!(could_be_source(
            Path::new("a.gif"),
            Path::new("a.mediaopti.w1.mp4"),
            true
        ));
    }

    /// GIF and WebP animation headers and picture sniffing: no panic on any bytes.
    #[test]
    fn fuzz_animation_headers() {
        let webp = {
            let mut body = b"WEBPVP8X".to_vec();
            body.extend(10u32.to_le_bytes());
            body.extend([0x02, 0, 0, 0, 63, 0, 0, 63, 0, 0]);
            for _ in 0..2 {
                body.extend(b"ANMF");
                body.extend(3u32.to_le_bytes());
                body.extend([1, 2, 3, 0]);
            }
            let mut out = b"RIFF".to_vec();
            out.extend((body.len() as u32).to_le_bytes());
            out.extend(body);
            out
        };
        let seeds = [gif(32, 32, 2, 10), gif(1, 1, 5, 0), webp];
        crate::fuzz::run("animation_headers", &seeds, 2048, |b| {
            let _ = is_animated_and_valid_gif(Cursor::new(b));
            let _ = is_animated_and_valid_webp(Cursor::new(b));
            let _ = crate::image::sniff_picture_bytes(b);
        });
    }
}
