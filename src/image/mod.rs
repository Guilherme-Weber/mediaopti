//! Image optimization (PNG, JPEG, GIF), ported from imageopti.
//!
//! Every lossless step must decode to the same pixels and keep the colour description and
//! metadata ([`verify`]). Lossy steps (optional) are accepted only at the lowest quality that
//! keeps a SSIMULACRA2 score of at least the target against the original, and only when
//! they beat the lossless result by a margin. Chains were picked by benchmark:
//!
//! - PNG: beeim -sl=5 (pingo -s4 if beeim is missing) -> oxipng -o4. beeim drops colour
//!   and text chunks; they are copied back from the original.
//! - JPEG: jpegtran (mozjpeg) -> ECT. Lossy: jpegli, mozjpeg, pingo (only JPEGs saved at
//!   quality >= 90 can get smaller at the default target).
//! - GIF: gifsicle -O3.
//!
//! The "max" effort (imageopti's `--level max`) adds oxipng `-o max` and ECT `-9` for PNG,
//! ECT `-9` and pingo for JPEG, pingo as a lossy PNG method, and searches lossy JPEG
//! re-encodes of every file (not only those saved at quality >= 90) from quality 50.

pub mod jpeg;
pub mod png;
pub mod verify;

use crate::budget::Slots;
use crate::tools::{self, Capture, Gate, Progress, RunError, Tools};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;
use verify::Verifier;

pub use crate::format::Kind;

/// PNG, JPEG or GIF by magic bytes.
pub fn sniff_picture_bytes(head: &[u8]) -> Option<Kind> {
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(Kind::Png)
    } else if head.starts_with(b"\xff\xd8\xff") {
        Some(Kind::Jpg)
    } else if head.len() >= 6 && (head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a")) {
        Some(Kind::Gif)
    } else {
        None
    }
}

/// PNG, JPEG or GIF by content, whatever the extension says (misnamed files are common:
/// a ".png" saved as JPEG by a website).
pub fn sniff_picture(path: &Path) -> Option<Kind> {
    let mut head = [0u8; 8];
    std::io::Read::read_exact(&mut std::fs::File::open(path).ok()?, &mut head).ok()?;
    sniff_picture_bytes(&head)
}

/// Streams a GIF from disk (never loads the full file into RAM) to check whether any
/// non-zero data follows its trailer (`0x3B`).
/// Returns `None` if invalid/truncated before `0x3B`, `Some(true)` if non-zero trailing
/// bytes exist, and `Some(false)` if clean or zero-padded.
fn gif_trailing_data(path: &Path) -> Option<bool> {
    use std::io::{BufReader, Read, Seek, SeekFrom};
    let mut f = BufReader::with_capacity(16 * 1024, std::fs::File::open(path).ok()?);
    let mut head = [0u8; 13];
    f.read_exact(&mut head).ok()?;
    if !head.starts_with(b"GIF8") {
        return None;
    }
    let table = |flags: u8| {
        if flags & 0x80 != 0 {
            3i64 << ((flags & 7) + 1)
        } else {
            0
        }
    };
    let gct = table(head[10]);
    if gct > 0 {
        f.seek(SeekFrom::Current(gct)).ok()?;
    }
    let skip_blocks = |r: &mut BufReader<std::fs::File>| -> Option<()> {
        let mut len = [0u8; 1];
        loop {
            r.read_exact(&mut len).ok()?;
            if len[0] == 0 {
                return Some(());
            }
            r.seek(SeekFrom::Current(i64::from(len[0]))).ok()?;
        }
    };
    let mut tag = [0u8; 1];
    loop {
        f.read_exact(&mut tag).ok()?;
        match tag[0] {
            0x3B => {
                let mut buf = [0u8; 8192];
                loop {
                    let n = f.read(&mut buf).ok()?;
                    if n == 0 {
                        return Some(false);
                    }
                    if buf[..n].iter().any(|&b| b != 0) {
                        return Some(true);
                    }
                }
            }
            0x21 => {
                f.seek(SeekFrom::Current(1)).ok()?;
                skip_blocks(&mut f)?;
            }
            0x2C => {
                let mut desc = [0u8; 9];
                f.read_exact(&mut desc).ok()?;
                let skip = table(desc[8]) + 1; // local colour table + LZW minimum code size
                f.seek(SeekFrom::Current(skip)).ok()?;
                skip_blocks(&mut f)?;
            }
            _ => return None,
        }
    }
}

/// Whether a picture carries data after its end: a motion photo's video, an Ultra HDR gain
/// map, an MPO's second picture, an appended archive. Optimizers drop it and the pixel check
/// can't see it, so such files are left alone. (Zero padding doesn't count, nor a Samsung
/// trailer holding only metadata: [`optimize`] puts that back unchanged.)
/// Streams from disk without loading full files into RAM.
pub fn has_data_after_end(kind: Kind, path: &Path) -> bool {
    match kind {
        Kind::Png => png::trailing_data(path) == Some(true),
        Kind::Jpg => matches!(jpeg::inspect_trailer(path), jpeg::JpegTrailer::OtherData),
        Kind::Gif => gif_trailing_data(path) == Some(true),
        _ => false,
    }
}

/// Whether a JPEG, PNG or GIF looks cut off: its structure can't be followed to its end
/// marker (a download that stopped, a damaged copy). Some valid files lack the marker too,
/// so this only explains why nothing smaller was made; it never stops a file.
/// Streams from disk without loading full files into RAM.
pub fn looks_cut_off(kind: Kind, path: &Path) -> bool {
    match kind {
        Kind::Png => png::trailing_data(path).is_none(),
        Kind::Jpg => matches!(jpeg::inspect_trailer(path), jpeg::JpegTrailer::Truncated),
        Kind::Gif => gif_trailing_data(path).is_none(),
        _ => false,
    }
}

/// The real extension of a picture by its content ("png", "jpg", "gif", "webp", "bmp"), for
/// renaming misnamed files. `None` for anything else.
pub fn real_picture_ext(path: &Path) -> Option<&'static str> {
    let mut head = [0u8; 12];
    std::io::Read::read_exact(&mut std::fs::File::open(path).ok()?, &mut head).ok()?;
    match sniff_picture_bytes(&head) {
        Some(k) => Some(k.spec().canonical_ext),
        None if &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" => Some("webp"),
        None if &head[..2] == b"BM"
            && u32::from_le_bytes([head[2], head[3], head[4], head[5]]) > 26 =>
        {
            Some("bmp")
        }
        None => None,
    }
}

/// Whether extension `ext` (lower case) is a name for the format `real` gives.
pub fn ext_is(real: &str, ext: &str) -> bool {
    ext == real || (real == "jpg" && matches!(ext, "jpeg" | "jpe" | "jfif"))
}

/// Width × height of a PNG, JPEG or GIF, from its header (whatever its extension says).
/// `None` for other files, or a JPEG whose frame header is past its first megabyte.
pub fn pixel_count(path: &Path) -> Option<u64> {
    let mut head = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(std::fs::File::open(path).ok()?, 1 << 20),
        &mut head,
    )
    .ok()?;
    let be32 = |at: usize| {
        Some(u64::from(u32::from_be_bytes(
            head.get(at..at + 4)?.try_into().ok()?,
        )))
    };
    let le16 = |at: usize| {
        Some(u64::from(u16::from_le_bytes(
            head.get(at..at + 2)?.try_into().ok()?,
        )))
    };
    let le32 = |at: usize| Some(u32::from_le_bytes(head.get(at..at + 4)?.try_into().ok()?));
    match sniff_picture_bytes(&head) {
        Some(Kind::Png) => Some(be32(16)? * be32(20)?),
        Some(Kind::Jpg) => jpeg::dimensions(&head).map(|(w, h)| u64::from(w) * u64::from(h)),
        Some(Kind::Gif) => Some(le16(6)? * le16(8)?),
        // BMP: the old core header has 16-bit sizes; the others signed 32-bit ones (a
        // negative height is a top-down picture).
        _ if head.starts_with(b"BM") => match le32(14)? {
            12 => Some(le16(18)? * le16(20)?),
            _ => Some(
                u64::from((le32(18)? as i32).unsigned_abs())
                    * u64::from((le32(22)? as i32).unsigned_abs()),
            ),
        },
        // TGA has no signature: its extension says it.
        _ if crate::args::ext_lower(path) == "tga" => Some(le16(12)? * le16(14)?),
        _ => None,
    }
}

/// Whether two pictures carry the same metadata either way (whichever stays must not lose
/// anything the other has): JPEG APPn/COM segments, PNG text and colour chunks. Pictures of
/// different formats (a BMP and its PNG) have nothing comparable and count as the same.
pub fn same_metadata(ctx: &Ctx, a: &Path, b: &Path) -> bool {
    match (sniff_picture(a), sniff_picture(b)) {
        (Some(Kind::Jpg), Some(Kind::Jpg)) => match (jpeg::segments(a), jpeg::segments(b)) {
            (Some(x), Some(y)) => {
                jpeg::meta_ok(&x, &y, ctx.strip) && jpeg::meta_ok(&y, &x, ctx.strip)
            }
            _ => false,
        },
        (Some(Kind::Png), Some(Kind::Png)) => match (png::info(a), png::info(b)) {
            (Some(x), Some(y)) => {
                png::meta_ok(&x, &y, ctx.strip) && png::meta_ok(&y, &x, ctx.strip)
            }
            _ => false,
        },
        _ => true,
    }
}

/// Whether two pictures show the same thing: identical pixels and frame timing, or (single
/// frames of the same size) SSIMULACRA2 at or above the target. Used before removing one of
/// two files that would get the same name.
pub fn same_picture(ctx: &Ctx, a: &Path, b: &Path) -> Result<bool, RunError> {
    if let (Some(ka), Some(kb)) = (sniff_picture(a), sniff_picture(b)) {
        if ka == kb {
            let ver = Verifier::new(ctx, ka, a);
            if ver.same_pixels(b)? {
                return Ok(true);
            }
            let single_frame = match ka {
                Kind::Jpg => true,
                Kind::Png => {
                    !ver.png.as_ref().is_some_and(png::PngInfo::is_apng)
                        && !png::info(b).is_some_and(|p| p.is_apng())
                }
                Kind::Gif => {
                    !std::fs::File::open(a).is_ok_and(|f| {
                        crate::format::is_animated_and_valid_gif(std::io::BufReader::new(f))
                    }) && !std::fs::File::open(b).is_ok_and(|f| {
                        crate::format::is_animated_and_valid_gif(std::io::BufReader::new(f))
                    })
                }
                _ => false,
            };
            return Ok(single_frame && ssim_score(ctx, a, b)?.is_some_and(|s| s >= ctx.target));
        }
    }
    let decode = |p: &Path| -> Result<Option<Vec<String>>, RunError> {
        let args = crate::os_args![
            "-v",
            "error",
            "-i",
            p,
            "-map",
            "0:v:0",
            "-fps_mode",
            "passthrough",
            "-enc_time_base",
            "demux",
            "-pix_fmt",
            "rgba",
            "-f",
            "framemd5",
            "-"
        ];
        let ran = tools::run(
            &ctx.tools.ffmpeg,
            args,
            None,
            Capture::BytesUpTo(64 << 20),
            ctx.timeout,
            &ctx.gate,
        )?;
        if !ran.success {
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&ran.stdout);
        let frames: Vec<String> = verify::framemd5_lines(&text).map(str::to_string).collect();
        // Nothing decoded: two such files are not "the same picture".
        Ok((!frames.is_empty()).then_some(frames))
    };
    let (Some(da), Some(db)) = (decode(a)?, decode(b)?) else {
        return Ok(false);
    };
    if da == db {
        return Ok(true);
    }
    Ok(da.len() == 1 && db.len() == 1 && ssim_score(ctx, a, b)?.is_some_and(|s| s >= ctx.target))
}

/// The parts of the "maximum" effort, each one on or off (measured separately, see
/// [`Max::chosen`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Max {
    /// PNG: oxipng `-o max` instead of `-o 4`.
    pub oxipng_max: bool,
    /// PNG: ECT `-6` after oxipng.
    pub png_ect: bool,
    /// PNG lossy: pingo `-quality` as a third method.
    pub png_pingo: bool,
    /// JPEG: ECT `-9` instead of `-4`.
    pub jpg_ect9: bool,
    /// JPEG: pingo `-s4` lossless after ECT.
    pub jpg_pingo: bool,
    /// JPEG lossy: also JPEGs saved below quality 90.
    pub jpg_low_q: bool,
    /// JPEG lossy: search from quality 50 instead of 84.
    pub jpg_wide: bool,
    /// FLAC: re-encode files from libFLAC 1.4+ too.
    pub flac_all: bool,
    /// FLAC: `-e` (exhaustive model search).
    pub flac_e: bool,
    /// PDF: lossy JPEG re-encoding whatever the JPEG's quality.
    pub pdf_any_q: bool,
}

impl Max {
    /// The parts used by the Maximum setting: those that paid off when each was measured
    /// alone on random samples of the author's library (2026-11-11, lossy images):
    /// - ECT on PNG (-9 under 2 MP, -6 above): 80 real PNGs -2.57% -> -2.87%, Kodak 36.85% ->
    ///   37.05%, for about a quarter more time. Since 2026-11-14 always -6 (speed).
    ///
    /// Left out: oxipng `-o max` (+0.03 points, +77% time), pingo as a lossy PNG method (0),
    /// every JPEG part (0 on 80 real JPEGs; the q50 search +65% time), PDF JPEGs below q85 (0
    /// on 21 PDFs), re-encoding libFLAC 1.4+ files (-0.11%, under the replace threshold for
    /// almost every file) and flac `-e` (+0.02 points for 8x the time).
    pub fn chosen() -> Self {
        Self {
            png_ect: true,
            ..Self::default()
        }
    }

    /// Every part: its name (saved settings, `MEDIAOPTI_MAX_PARTS`), a label, and what it was
    /// measured to give (see [`Max::chosen`]). Every part keeps the same verification.
    pub const PARTS: &'static [(&'static str, &'static str, &'static str)] = &[
        (
            "png_ect",
            "PNG: ECT after oxipng",
            "Default. 80 real PNGs: -2.57% -> -2.87%, for about a quarter more time.",
        ),
        (
            "oxipng_max",
            "PNG: oxipng -o max instead of -o 4",
            "+0.03 points for +77% time.",
        ),
        (
            "png_pingo",
            "PNG (lossy): pingo -quality as a third method",
            "No gain measured.",
        ),
        (
            "jpg_ect9",
            "JPEG: ECT -9 instead of -4",
            "No gain measured on 80 real JPEGs.",
        ),
        (
            "jpg_pingo",
            "JPEG: pingo -s4 after ECT",
            "No gain measured on 80 real JPEGs.",
        ),
        (
            "jpg_low_q",
            "JPEG (lossy): also JPEGs saved below quality 90",
            "No gain measured on 80 real JPEGs.",
        ),
        (
            "jpg_wide",
            "JPEG (lossy): search from quality 50 instead of 84",
            "No gain measured; +65% time.",
        ),
        (
            "flac_all",
            "FLAC: re-encode files from libFLAC 1.4+ too",
            "-0.11%: under the replace threshold for almost every file.",
        ),
        (
            "flac_e",
            "FLAC: exhaustive model search (-e)",
            "+0.02 points for 8x the time.",
        ),
        (
            "pdf_any_q",
            "PDF (lossy): re-encode JPEGs whatever their quality",
            "No gain measured on 21 PDFs.",
        ),
    ];

    /// Whether the part called `name` is on.
    pub fn has(self, name: &str) -> bool {
        match name {
            "oxipng_max" => self.oxipng_max,
            "png_ect" => self.png_ect,
            "png_pingo" => self.png_pingo,
            "jpg_ect9" => self.jpg_ect9,
            "jpg_pingo" => self.jpg_pingo,
            "jpg_low_q" => self.jpg_low_q,
            "jpg_wide" => self.jpg_wide,
            "flac_all" => self.flac_all,
            "flac_e" => self.flac_e,
            "pdf_any_q" => self.pdf_any_q,
            _ => false,
        }
    }

    /// The names of the parts that are on.
    pub fn names(self) -> Vec<&'static str> {
        Self::PARTS
            .iter()
            .map(|p| p.0)
            .filter(|n| self.has(n))
            .collect()
    }

    pub fn from_names(names: &[&str]) -> Self {
        let on = |n: &str| names.contains(&n);
        Self {
            oxipng_max: on("oxipng_max"),
            png_ect: on("png_ect"),
            png_pingo: on("png_pingo"),
            jpg_ect9: on("jpg_ect9"),
            jpg_pingo: on("jpg_pingo"),
            jpg_low_q: on("jpg_low_q"),
            jpg_wide: on("jpg_wide"),
            flac_all: on("flac_all"),
            flac_e: on("flac_e"),
            pdf_any_q: on("pdf_any_q"),
        }
    }
}

#[derive(Clone)]
pub struct Ctx {
    pub tools: Tools,
    pub lossy: bool,
    /// Minimum SSIMULACRA2 score for lossy results (93 ~ pingo -quality=100).
    pub target: f64,
    /// A lossy result must be this much smaller than the lossless one (0.03 = 3%).
    pub lossy_min_gain: f64,
    pub strip: bool,
    pub strict_alpha: bool,
    /// PDFs may get lossy images (at the target, every rendered page checked).
    pub lossy_docs: bool,
    /// Threads each tool of this job may use: 1 while several files run at once (one CPU
    /// slot each), more when the job borrowed idle slots (`process_image`: a few big files
    /// left the CPU mostly idle), 0 for the tool's own default (one job alone).
    pub threads: usize,
    pub timeout: Duration,
    /// Stop and Pause.
    pub gate: Gate,
    /// The "maximum" effort parts in use (all off at normal effort).
    pub max: Max,
    /// The image workers' CPU slots (borrowed by jobs with many parts), if shared.
    pub slots: Option<std::sync::Arc<Slots>>,
    /// Shared resource budget (commit memory promises, big lossy gate, slot borrowing, disk).
    pub budget: std::sync::Arc<crate::budget::ResourceBudget>,
    /// This job's progress (pages of a comic, images of a PDF), if someone shows it.
    pub progress: Option<std::sync::Arc<Progress>>,
}

impl Ctx {
    /// Derives a child-job context that keeps `gate.progress` (accumulating tool byte reads)
    /// while clearing `progress` so inner steps do not overwrite the outer job's phase label.
    pub fn sub_job(&self) -> Self {
        Self {
            progress: None,
            ..self.clone()
        }
    }

    /// Shows what the job does now; `reads` are the files its tools will read whole (their
    /// sizes give the percentage), empty if unknown.
    pub fn phase(&self, name: &'static str, reads: &[&Path]) {
        if let Some(p) = &self.progress {
            p.begin(name, reads.iter().filter_map(|f| size(f)).sum());
        }
    }
}

pub struct Optimized {
    /// The smallest verified result, or `None` if nothing was smaller.
    pub best: Option<PathBuf>,
    pub steps: Vec<String>,
    /// Lowest SSIMULACRA2 score of any accepted lossy step (floored to 0.1), if lossy ran.
    pub lossy_score: Option<f64>,
    /// Why the file was not processed, if it wasn't.
    pub note: Option<String>,
    /// The result is another format, saved with this extension (e.g. WAV -> "flac").
    pub new_ext: Option<&'static str>,
    /// Set when a requested lossy search didn't fit in commit memory even alone, so the file
    /// only got the lossless pass and must be remembered as lossless.
    pub lossless_only: bool,
}

impl Optimized {
    pub fn found(best: Option<PathBuf>, steps: Vec<String>) -> Self {
        Self {
            best,
            steps,
            lossy_score: None,
            note: None,
            new_ext: None,
            lossless_only: false,
        }
    }

    pub fn nothing() -> Self {
        Self::found(None, Vec::new())
    }

    pub fn skipped(why: &str) -> Self {
        Self {
            note: Some(why.to_string()),
            ..Self::nothing()
        }
    }

    pub fn with_lossy_score(mut self, score: Option<f64>) -> Self {
        self.lossy_score = score;
        self
    }
}

pub fn merge_min_score(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    }
}

pub(crate) struct EmbeddedOptimized {
    pub bytes: Vec<u8>,
    pub steps: Vec<String>,
    pub lossy_score: Option<f64>,
}

/// Optimizes an embedded picture (`data` of `kind`) inside `work`, returning the result only
/// if it verified strictly smaller than `data.len()`. Cleans `work` when done.
#[expect(
    clippy::disallowed_methods,
    reason = "removes or copies only inside the job's own work folder"
)]
pub(crate) fn optimize_embedded(
    ctx: &Ctx,
    kind: Kind,
    data: &[u8],
    work: &Path,
) -> Result<Option<EmbeddedOptimized>, RunError> {
    let file = work.join(format!("in.{}", kind.spec().canonical_ext));
    if std::fs::create_dir_all(work)
        .and_then(|()| std::fs::write(&file, data))
        .is_err()
    {
        return Ok(None);
    }
    let r = optimize(ctx, kind, &file, work)?;
    let out = r
        .best
        .and_then(|b| std::fs::read(b).ok())
        .filter(|b| b.len() < data.len())
        .map(|bytes| EmbeddedOptimized {
            bytes,
            steps: r.steps,
            lossy_score: r.lossy_score,
        });
    let _ = std::fs::remove_dir_all(work);
    Ok(out)
}

/// A smooth grey picture (as an FFmpeg source) that JPEG holds above the quality floor at a
/// fraction of its size. The colours are given: the filter picks random ones otherwise, even
/// with a seed.
#[cfg(test)]
pub(crate) const SMOOTH_PICTURE: &str = "gradients=s=1200x900:type=radial:n=4:c0=0x3060a0:c1=0xd0b070:c2=0x70a090:c3=0x806080:x0=600:y0=450:x1=1100:y1=850,format=gray,format=rgb24";

#[cfg(test)]
pub(crate) fn test_ctx(tools: Tools, lossy: bool) -> Ctx {
    Ctx {
        tools,
        lossy,
        target: f64::from(DEFAULT_TARGET),
        lossy_min_gain: 0.03,
        strip: false,
        strict_alpha: false,
        lossy_docs: false,
        threads: 0,
        timeout: Duration::from_secs(120),
        gate: Gate::default(),
        max: Max::default(),
        slots: None,
        budget: crate::budget::ResourceBudget::os(),
        progress: None,
    }
}

pub(crate) fn floor_tenth(score: f64) -> f64 {
    (score * 10.0).floor() / 10.0
}

pub(crate) use crate::budget::{LossyTurn, Promise, BIG_LOSSY_JOB, LOSSY_BYTES_PER_PIXEL};

/// For a picture (standalone, or inside a document or comic) of `pixels` pixels: whether its
/// lossy search may run now, acquiring a FIFO memory-budgeted [`LossyTurn`] when it is big
/// (`pixels * LOSSY_BYTES_PER_PIXEL >= BIG_LOSSY_JOB`). `Ok((false, None))`: lossless only.
pub(crate) fn lossy_turn(ctx: &Ctx, pixels: u64) -> Result<(bool, Option<LossyTurn>), RunError> {
    let need = pixels.saturating_mul(LOSSY_BYTES_PER_PIXEL);
    if !ctx.lossy || need < BIG_LOSSY_JOB {
        return Ok((ctx.lossy, None));
    }
    let turn = ctx
        .budget
        .acquire_lossy_turn(need, &ctx.gate, || ctx.phase("waiting for memory", &[]))?;
    Ok((turn.is_some(), turn))
}

/// Whether a file of this kind has a visually lossless part under `ctx` (PDFs only with the
/// PDF option).
pub fn has_lossy_part(ctx: &Ctx, kind: Kind) -> bool {
    use crate::format::{LossyTools, QualityPolicy};
    ctx.lossy
        && match kind.spec().quality_policy {
            QualityPolicy::PictureFloor => !matches!(kind.spec().lossy_tools, LossyTools::None),
            QualityPolicy::PdfDefault => ctx.lossy_docs,
            QualityPolicy::None => false,
        }
}

/// The default SSIMULACRA2 floor; PDF pictures keep it whatever the picture setting (cover
/// art follows the setting).
pub const DEFAULT_TARGET: u32 = 93;

pub(crate) fn run(
    ctx: &Ctx,
    tool: &str,
    args: Vec<OsString>,
    cwd: &Path,
) -> Result<bool, RunError> {
    let Some(program) = ctx.tools.get(tool) else {
        return Ok(false);
    };
    Ok(tools::run(
        program,
        args,
        Some(cwd),
        Capture::None,
        ctx.timeout,
        &ctx.gate,
    )?
    .success)
}

pub(crate) fn size(p: &Path) -> Option<u64> {
    std::fs::metadata(p)
        .ok()
        .map(|m| m.len())
        .filter(|&n| n > 0)
}

/// Feeds the current best file to each step and keeps only verified gains.
struct Chain<'a> {
    ctx: &'a Ctx,
    work: PathBuf,
    best: PathBuf,
    best_size: u64,
    steps: Vec<String>,
    lossy_score: Option<f64>,
    n: usize,
    ext: String,
}

impl<'a> Chain<'a> {
    fn new(ctx: &'a Ctx, work: &Path, src: &Path) -> Self {
        Self {
            ctx,
            work: work.to_path_buf(),
            best: src.to_path_buf(),
            best_size: size(src).unwrap_or(u64::MAX),
            steps: Vec::new(),
            lossy_score: None,
            n: 0,
            ext: crate::args::ext_lower(src),
        }
    }

    fn next_out(&mut self) -> PathBuf {
        self.n += 1;
        self.work.join(format!("s{}.{}", self.n, self.ext))
    }

    /// Runs a tool that edits its file in place on a copy of the current best.
    #[expect(
        clippy::disallowed_methods,
        reason = "removes or copies only inside the job's own work folder"
    )]
    fn inplace(
        &mut self,
        label: &str,
        tool: &str,
        args: impl FnOnce(&Path) -> Vec<OsString>,
        check: &mut dyn FnMut(&Path) -> Result<bool, RunError>,
        repair: Option<&dyn Fn(&Path)>,
    ) -> Result<(), RunError> {
        if !self.ctx.tools.has(tool) {
            return Ok(());
        }
        let out = self.next_out();
        if std::fs::copy(&self.best, &out).is_err() {
            return Ok(());
        }
        let ok = run(self.ctx, tool, args(&out), &self.work)?;
        self.offer(label, &out, ok, check, repair)
    }

    /// Runs a tool that reads the current best and writes `out`.
    fn write_to(
        &mut self,
        label: &str,
        tool: &str,
        args: impl FnOnce(&Path, &Path) -> Vec<OsString>,
        check: &mut dyn FnMut(&Path) -> Result<bool, RunError>,
        repair: Option<&dyn Fn(&Path)>,
    ) -> Result<(), RunError> {
        if !self.ctx.tools.has(tool) {
            return Ok(());
        }
        let out = self.next_out();
        let ok = run(self.ctx, tool, args(&self.best.clone(), &out), &self.work)?;
        self.offer(label, &out, ok, check, repair)
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "removes or copies only inside the job's own work folder"
    )]
    fn offer(
        &mut self,
        label: &str,
        out: &Path,
        ran_ok: bool,
        check: &mut dyn FnMut(&Path) -> Result<bool, RunError>,
        repair: Option<&dyn Fn(&Path)>,
    ) -> Result<(), RunError> {
        let Some(mut s) = size(out).filter(|_| ran_ok) else {
            let _ = std::fs::remove_file(out);
            return Ok(());
        };
        if s < self.best_size {
            if let Some(r) = repair {
                r(out);
                s = size(out).unwrap_or(u64::MAX);
            }
        }
        if s < self.best_size && check(out)? {
            let prev = std::mem::replace(&mut self.best, out.to_path_buf());
            // Remove superseded temp files inside `work` (never touch `src`).
            if prev.starts_with(&self.work) && prev != self.best {
                let _ = std::fs::remove_file(prev);
            }
            self.best_size = s;
            self.steps.push(label.to_string());
        } else {
            let _ = std::fs::remove_file(out);
        }
        Ok(())
    }
}

/// A JPEG with a metadata-only Samsung trailer: the picture before the trailer is optimized as
/// usual (all its checks run on it), then the trailer is appended to the result byte for byte
/// and checked to be there.
fn optimize_keeping_trailer(
    ctx: &Ctx,
    src: &Path,
    work: &Path,
    end: u64,
    trailer: &[u8],
) -> Result<Optimized, RunError> {
    use std::io::{Read, Write};
    let body = work.join("samsung-body.jpg");
    let copied = (|| -> std::io::Result<()> {
        let mut input = std::fs::File::open(src)?.take(end);
        let mut out = std::fs::File::create(&body)?;
        std::io::copy(&mut input, &mut out)?;
        out.flush()
    })();
    if copied.is_err() {
        return Ok(Optimized::skipped(
            "its Samsung trailer could not be set aside: kept as it is",
        ));
    }
    let mut r = optimize(ctx, Kind::Jpg, &body, work)?;
    if let Some(best) = r.best.clone() {
        let appended = (|| -> std::io::Result<bool> {
            std::fs::OpenOptions::new()
                .append(true)
                .open(&best)?
                .write_all(trailer)?;
            let len = std::fs::metadata(&best)?.len();
            let mut tail = vec![0u8; trailer.len()];
            let mut f = std::fs::File::open(&best)?;
            std::io::Seek::seek(&mut f, std::io::SeekFrom::Start(len - trailer.len() as u64))?;
            f.read_exact(&mut tail)?;
            Ok(tail == trailer)
        })();
        if appended.unwrap_or(false) {
            r.steps.push("samsung-trailer-kept".into());
        } else {
            r = Optimized::skipped("its Samsung trailer could not be put back: kept as it is");
        }
    }
    Ok(r)
}

/// Optimizes picture `src` (a private copy inside `work`). Returns the best verified result.
pub fn optimize(ctx: &Ctx, kind: Kind, src: &Path, work: &Path) -> Result<Optimized, RunError> {
    if matches!(kind, Kind::Bmp | Kind::Tga) {
        return to_png(ctx, kind, src, work);
    }
    if kind == Kind::Jpg {
        match jpeg::inspect_trailer(src) {
            jpeg::JpegTrailer::SamsungMetadata { end, bytes } => {
                return optimize_keeping_trailer(ctx, src, work, end, &bytes);
            }
            jpeg::JpegTrailer::OtherData => {
                return Ok(Optimized::skipped("it has data after the end of the picture (a motion photo, second picture or gain map): kept as it is"));
            }
            jpeg::JpegTrailer::Clean | jpeg::JpegTrailer::Truncated => {}
        }
    } else if has_data_after_end(kind, src) {
        return Ok(Optimized::skipped("it has data after the end of the picture (a motion photo, second picture or gain map): kept as it is"));
    }
    let ver = Verifier::new(ctx, kind, src);
    let skip = |why: &str| Ok(Optimized::skipped(why));
    match kind {
        Kind::Png if ver.png.is_none() => return skip("not a PNG"),
        Kind::Jpg if ver.segs.is_none() => return skip("not a JPEG"),
        _ => {}
    }
    ctx.phase("lossless", &[]);
    let mut lossless_only = false;
    let try_lossy =
        ctx.lossy && ctx.tools.has("ssimulacra2") && matches!(kind, Kind::Png | Kind::Jpg);
    let chain = if kind == Kind::Png
        && try_lossy
        && !ver.png.as_ref().is_some_and(png::PngInfo::is_apng)
    {
        // Fast path for lossy PNGs: run only the fast lossless step (`beeim -sl=5` / `pingo`)
        // first, then try `lossy_png`. If lossy already beats the fast lossless result by >= 18%
        // (and `beeim`/`pingo` already compressed the input), `oxipng + ect` on the original
        // cannot overtake it and is skipped completely — saving ~35-45% time and oxipng RAM.
        // Borderline or non-winning cases run `oxipng + ect` on the original for the exact 3% rule.
        let mut fast = png_chain_fast(ctx, work, src, src, &ver)?;
        let fast_size = fast.best_size;
        let fast_ran = !fast.steps.is_empty();
        let (may_lossy, turn) = lossy_turn(ctx, pixel_count(src).unwrap_or(0))?;
        if may_lossy {
            ctx.phase("lossy search", &[]);
            let mut lossy_chain = Chain::new(ctx, work, src);
            lossy_chain.best.clone_from(&fast.best);
            lossy_chain.best_size = fast_size;
            lossy_png(ctx, work, src, &mut lossy_chain, &ver, turn)?;
            let lossy_won = lossy_chain.lossy_score.is_some();
            if lossy_won && fast_ran && lossy_chain.best_size <= (fast_size as f64 * 0.82) as u64 {
                lossy_chain
            } else {
                // Finish `oxipng + ect` on the original for an exact lossless baseline.
                ctx.phase("lossless", &[]);
                png_chain_slow(ctx, src, &ver, &mut fast)?;
                let exact_limit = (fast.best_size as f64 * (1.0 - ctx.lossy_min_gain)) as u64;
                if lossy_won && lossy_chain.best_size <= exact_limit {
                    lossy_chain
                } else {
                    fast
                }
            }
        } else {
            lossless_only = true;
            png_chain_slow(ctx, src, &ver, &mut fast)?;
            fast
        }
    } else {
        let mut chain = match kind {
            Kind::Png => png_chain(ctx, work, src, src, &ver)?,
            Kind::Jpg => jpg_chain(ctx, work, src, &ver)?,
            Kind::Gif => {
                let mut c = Chain::new(ctx, work, src);
                let mut check = |p: &Path| ver.ok(p);
                let strip: &[&str] = if ctx.strip {
                    &["--no-comments", "--no-names"]
                } else {
                    &[]
                };
                c.write_to(
                    "gifsicle",
                    "gifsicle",
                    |i, o| {
                        let mut a = crate::os_args!["-O3", "--no-warnings"];
                        a.extend(strip.iter().map(Into::into));
                        a.extend(crate::os_args!["-o", o, i]);
                        a
                    },
                    &mut check,
                    None,
                )?;
                c
            }
            _ => unreachable!("not a picture: {kind:?}"),
        };
        if try_lossy && kind == Kind::Jpg && jpeg_lossy_eligible(ctx, src, &ver) {
            let (may_lossy, turn) = lossy_turn(ctx, pixel_count(src).unwrap_or(0))?;
            if may_lossy {
                ctx.phase("lossy search", &[]);
                lossy_jpeg(ctx, work, src, &mut chain, &ver, turn)?;
            } else {
                lossless_only = true;
            }
        }
        chain
    };
    let best = (chain.best != src).then_some(chain.best);
    Ok(Optimized {
        lossless_only,
        ..Optimized::found(best, chain.steps).with_lossy_score(chain.lossy_score)
    })
}

/// BMP and TGA files bigger than this are left alone (their alpha plane is read into memory).
const TO_PNG_MAX: u64 = 256 * 1024 * 1024;

/// Whether a BMP/TGA stores more than 8 bits per channel (BMP bit count or TGA pixel depth
/// above 32, e.g. 64-bit BMP). `None` if the header isn't one.
fn more_than_8_bits(kind: Kind, path: &Path) -> Option<bool> {
    let mut head = [0u8; 30];
    std::io::Read::read_exact(&mut std::fs::File::open(path).ok()?, &mut head).ok()?;
    match kind {
        Kind::Bmp if &head[..2] == b"BM" => Some(u16::from_le_bytes([head[28], head[29]]) > 32),
        Kind::Tga => Some(head[16] > 32),
        _ => None,
    }
}

/// BMP/TGA -> PNG (pixel-identical), then the normal PNG pipeline. An alpha channel that is
/// all 0 (junk that viewers ignore) or all 255 (opaque) is dropped.
fn to_png(ctx: &Ctx, kind: Kind, src: &Path, work: &Path) -> Result<Optimized, RunError> {
    if std::fs::metadata(src).map_or(true, |m| m.len() > TO_PNG_MAX) {
        return Ok(Optimized::skipped("too large to convert"));
    }
    let Some(deep) = more_than_8_bits(kind, src) else {
        return Ok(Optimized::skipped("not a BMP/TGA image"));
    };
    ctx.phase("converting", &[]);
    let ffmpeg = &ctx.tools.ffmpeg;
    let decode = |args: Vec<OsString>, capture: Capture| -> Result<Option<tools::Ran>, RunError> {
        let mut a = crate::os_args!["-v", "error", "-i", src, "-frames:v", "1"];
        a.extend(args);
        let ran = tools::run(ffmpeg, a, None, capture, ctx.timeout, &ctx.gate)?;
        Ok(ran.success.then_some(ran))
    };
    // alphaextract fails on images without an alpha channel.
    let alpha_plane = decode(
        crate::os_args![
            "-vf",
            "alphaextract",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "gray",
            "-"
        ],
        Capture::Bytes,
    )?;
    let alpha = alpha_plane.is_some_and(|a| {
        !a.stdout.is_empty()
            && !a
                .stdout
                .iter()
                .all(|&v| v == a.stdout[0] && (v == 0 || v == 255))
    });
    let png = work.join("conv.png");
    // Without alpha, ffmpeg picks the PNG layout (palette, grey, RGB).
    let layout = if alpha {
        "rgba|rgba64be"
    } else {
        "pal8|gray|gray16be|rgb24|rgb48be"
    };
    let args = crate::os_args!["-vf", format!("format=pix_fmts={layout}"), "-y", &png];
    if decode(args, Capture::None)?.is_none() || !png.is_file() {
        return Ok(Optimized::skipped("could not convert it to PNG"));
    }
    // Compared at the source's depth: at 16 bits per channel for deep sources (so lost
    // precision is caught), else at 8 (expanding 5-bit RGB555 straight to 16 bits rounds
    // differently from going through 8, a false mismatch).
    let fmt = match (alpha, deep) {
        (true, true) => "rgba64le",
        (true, false) => "rgba",
        (false, true) => "rgb48le",
        (false, false) => "rgb24",
    };
    let hash = |p: &Path| -> Result<Option<[u8; 32]>, RunError> {
        let a = crate::os_args![
            "-v",
            "error",
            "-i",
            p,
            "-frames:v",
            "1",
            "-pix_fmt",
            fmt,
            "-f",
            "rawvideo",
            "-"
        ];
        let ran = tools::run(ffmpeg, a, None, Capture::Hash, ctx.timeout, &ctx.gate)?;
        Ok(ran.hash.filter(|_| ran.success))
    };
    let reference = hash(src)?;
    if reference.is_none() || hash(&png)? != reference {
        return Ok(Optimized::skipped("the PNG is not pixel-identical: kept"));
    }
    let r = optimize(ctx, Kind::Png, &png, work)?;
    let steps = std::iter::once("to-png".to_string())
        .chain(r.steps)
        .collect();
    Ok(Optimized {
        new_ext: Some("png"),
        lossless_only: r.lossless_only,
        lossy_score: r.lossy_score,
        ..Optimized::found(Some(r.best.unwrap_or(png)), steps)
    })
}

/// Fast lossless PNG steps (`beeim -sl=5` / `pingo`), separated so lossy PNGs can skip
/// `oxipng + ect` on the original whenever the lossy pass already wins by a wide margin.
fn png_chain_fast<'a>(
    ctx: &'a Ctx,
    work: &Path,
    src: &Path,
    restore_from: &Path,
    ver: &Verifier,
) -> Result<Chain<'a>, RunError> {
    let mut c = Chain::new(ctx, work, src);
    let apng = ver.png.as_ref().is_some_and(png::PngInfo::is_apng);
    let restorable = png::Restorable::extract(restore_from, ctx.strip);
    let repair = |p: &Path| {
        let _ = restorable.apply(p);
    };
    let mut check = |p: &Path| ver.ok(p);
    let use_beeim = ctx.tools.has("beeim") && !apng;
    if use_beeim {
        c.inplace(
            "beeim",
            "beeim",
            |o| crate::os_args!["-sl=5", "-force", o],
            &mut check,
            Some(&repair),
        )?;
    }
    // beeim recolours fully transparent pixels, which strict alpha rejects: pingo -noalpha
    // keeps them, so it is tried too on images with alpha.
    let alpha_img = ver.png.as_ref().is_some_and(png::PngInfo::has_alpha);
    if !use_beeim || (ctx.strict_alpha && alpha_img) {
        let alpha = if ctx.strict_alpha {
            "-noalpha"
        } else {
            "-quiet"
        };
        c.inplace(
            "pingo",
            "pingo",
            |o| crate::os_args!["-s4", "-lossless", "-quiet", "-nostrip", alpha, o],
            &mut check,
            Some(&repair),
        )?;
    }
    Ok(c)
}

/// Slow lossless PNG steps (`oxipng -o 4` + `ect -6`) applied on top of `c`.
fn png_chain_slow(
    ctx: &Ctx,
    restore_from: &Path,
    ver: &Verifier,
    c: &mut Chain<'_>,
) -> Result<(), RunError> {
    let apng = ver.png.as_ref().is_some_and(png::PngInfo::is_apng);
    let strip = ctx.strip;
    let restorable = png::Restorable::extract(restore_from, strip);
    let repair = |p: &Path| {
        let _ = restorable.apply(p);
    };
    let mut check = |p: &Path| ver.ok(p);
    // Promise oxipng/ECT extra-thread memory only while they run (dropped right after), so
    // it never eats into the budget during a subsequent lossy search or while waiting for it.
    let (mt_threads, _mt_promise) = if ctx.threads == 0 {
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get() as u64);
        ctx.budget
            .picture_threads_promised(pixel_count(&c.best).unwrap_or(0), cores)
    } else {
        (ctx.threads, None)
    };
    let mut args = crate::os_args!["-o", if ctx.max.oxipng_max { "max" } else { "4" }, "-q"];
    if mt_threads > 0 {
        // Same output whatever the thread count (checked byte for byte on a 13.7 MP PNG).
        args.extend(crate::os_args!["-t", mt_threads.to_string()]);
    }
    if !ctx.strict_alpha {
        args.push("--alpha".into());
    }
    if strip {
        args.extend(crate::os_args!["--strip", "safe"]);
    }
    c.write_to(
        "oxipng",
        "oxipng",
        |i, o| {
            let mut a = args;
            a.extend(crate::os_args!["--out", o, i]);
            a
        },
        &mut check,
        Some(&repair),
    )?;
    if ctx.max.png_ect && !apng {
        let strict = ctx.strict_alpha;
        // -6, not -9: -9 costs ~5x the time (Pictures sample: -0.50% vs -0.26% under 2 MP,
        // -0.39% vs -0.29% above), and ECT was ~38% of all tool time on a lossy image run.
        let args = |o: &Path| {
            let mut a = crate::os_args!["-6", "-quiet"];
            if strict {
                a.push("--strict".into()); // keeps fully transparent pixels
            }
            // Per-block threads: the same bytes, 41 s -> 20 s on a 13.7 MP PNG.
            match mt_threads {
                1 => {}
                0 => a.push("--mt-deflate".into()),
                n => a.push(format!("--mt-deflate={n}").into()),
            }
            a.push(o.into());
            a
        };
        c.inplace("ect", "ect", args, &mut check, Some(&repair))?;
    }
    Ok(())
}

/// Lossless PNG chain; `restore_from` is where dropped chunks are copied back from.
fn png_chain<'a>(
    ctx: &'a Ctx,
    work: &Path,
    src: &Path,
    restore_from: &Path,
    ver: &Verifier,
) -> Result<Chain<'a>, RunError> {
    let mut c = png_chain_fast(ctx, work, src, restore_from, ver)?;
    png_chain_slow(ctx, restore_from, ver, &mut c)?;
    Ok(c)
}

fn jpg_chain<'a>(
    ctx: &'a Ctx,
    work: &Path,
    src: &Path,
    ver: &Verifier,
) -> Result<Chain<'a>, RunError> {
    let mut c = Chain::new(ctx, work, src);
    let mut check = |p: &Path| ver.ok(p);
    let copy = if ctx.strip
        && ver
            .segs
            .as_ref()
            .and_then(jpeg::exif_orientation)
            .unwrap_or(1)
            == 1
    {
        "icc"
    } else {
        "all"
    };
    c.write_to(
        "jpegtran",
        "jpegtran",
        |i, o| crate::os_args!["-copy", copy, "-optimize", "-progressive", "-outfile", o, i],
        &mut check,
        None,
    )?;
    let level = if ctx.max.jpg_ect9 { "-9" } else { "-4" };
    c.inplace(
        "ect",
        "ect",
        |o| crate::os_args![level, "-progressive", "-quiet", o],
        &mut check,
        None,
    )?;
    if ctx.max.jpg_pingo {
        c.inplace(
            "pingo",
            "pingo",
            |o| crate::os_args!["-s4", "-lossless", "-quiet", "-nostrip", o],
            &mut check,
            None,
        )?;
    }
    Ok(c)
}

// ---------------------------------------------------------------- lossy

/// SSIMULACRA2 of `b` against `a`. Retries on plain RGBA copies when ssimulacra2 can't
/// read a file (it rejects some valid PNGs).
pub(crate) fn ssim_score(ctx: &Ctx, a: &Path, b: &Path) -> Result<Option<f64>, RunError> {
    ssim_score_cached(ctx, a, b, None)
}

/// [`ssim_score`] that caches the normalized RGBA reference PNG across a binary search when
/// `ref_cache` is given, and always removes temporary comparison copies.
#[expect(
    clippy::disallowed_methods,
    reason = "removes or copies only inside the job's own work folder"
)]
fn ssim_score_cached(
    ctx: &Ctx,
    a: &Path,
    b: &Path,
    ref_cache: Option<&std::sync::Mutex<Option<PathBuf>>>,
) -> Result<Option<f64>, RunError> {
    let Some(ssim) = ctx.tools.get("ssimulacra2") else {
        return Ok(None);
    };
    let score = |x: &Path, y: &Path| -> Result<Option<f64>, RunError> {
        let ran = tools::run(
            ssim,
            crate::os_args![x, y],
            None,
            Capture::Bytes,
            ctx.timeout,
            &ctx.gate,
        )?;
        Ok(ran
            .success
            .then(|| {
                String::from_utf8_lossy(&ran.stdout)
                    .split_whitespace()
                    .last()
                    .and_then(|t| t.parse().ok())
            })
            .flatten())
    };
    if let Some(s) = score(a, b)? {
        return Ok(Some(s));
    }
    let to_rgba = |from: &Path, to: &Path| -> Result<bool, RunError> {
        let args = crate::os_args![
            "-v",
            "error",
            "-y",
            "-i",
            from,
            "-frames:v",
            "1",
            "-pix_fmt",
            "rgba",
            to
        ];
        Ok(tools::run(
            &ctx.tools.ffmpeg,
            args,
            None,
            Capture::None,
            ctx.timeout,
            &ctx.gate,
        )?
        .success)
    };
    let (na, remove_na) = if let Some(cache) = ref_cache {
        let mut slot = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = slot.as_ref() {
            (existing.clone(), false)
        } else {
            let target = b.with_file_name("ssim-ref.png");
            if !to_rgba(a, &target)? {
                return Ok(None);
            }
            *slot = Some(target.clone());
            (target, false)
        }
    } else {
        let target = b.with_extension("ref.png");
        if !to_rgba(a, &target)? {
            return Ok(None);
        }
        (target, true)
    };
    let nb = b.with_extension("cmp.png");
    let ok = to_rgba(b, &nb)?;
    let s = if ok { score(&na, &nb) } else { Ok(None) };
    let _ = std::fs::remove_file(&nb);
    if remove_na {
        let _ = std::fs::remove_file(&na);
    }
    s
}

pub(crate) type Encoder<'e> = Box<dyn FnMut(u32) -> Result<Option<PathBuf>, RunError> + Send + 'e>;

/// One lossy method of a search: its name (in labels), qualities and encoder.
pub(crate) struct Method<'e> {
    name: &'static str,
    range: Qualities,
    encode: Encoder<'e>,
}

/// The qualities a search goes through (higher = better).
#[derive(Clone, Copy)]
struct Qualities {
    lo: u32,
    hi: u32,
    /// Tried first.
    probe: u32,
    /// Tried right after the probe, unless the result must be above it: when even that one is
    /// too big, the rest is not tried.
    lowest_next: bool,
}

impl<'e> Method<'e> {
    pub(crate) fn new(name: &'static str, lo: u32, hi: u32, encode: Encoder<'e>) -> Self {
        let range = Qualities {
            lo,
            hi,
            probe: hi - (hi - lo) / 4,
            lowest_next: false,
        };
        Self {
            name,
            range,
            encode,
        }
    }

    /// The tool gives the same file at every quality up to `q`: only `q` of those is tried.
    fn same_up_to(mut self, q: u32) -> Self {
        self.range.lo = self.range.lo.max(q);
        self
    }

    fn lowest_next(mut self) -> Self {
        self.range.lowest_next = true;
        self
    }
}

/// What one quality gave.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Trial {
    /// The encoder failed.
    NoFile,
    /// Not smaller than what there is already (not scored).
    TooBig,
    /// Below the quality floor.
    TooLow,
    /// Kept: this far above the floor.
    Passes(f64),
}

/// Goes through `range`, halving it: lower after a result that passes or is too big, higher
/// after one below the floor. A probe the encoder fails on ends it; so does a too big one with
/// `stop_at_big_probe`.
fn search_range(
    range: Qualities,
    stop_at_big_probe: bool,
    mut attempt: impl FnMut(u32) -> Result<Trial, RunError>,
) -> Result<(), RunError> {
    let probe = i64::from(range.probe);
    let (mut lo, mut hi) = (i64::from(range.lo), i64::from(range.hi));
    let lowest = lo;
    let mut bias_low = false;
    match attempt(range.probe)? {
        Trial::NoFile => return Ok(()),
        Trial::TooBig if stop_at_big_probe => return Ok(()),
        Trial::TooBig => hi = probe - 1,
        Trial::TooLow => lo = probe + 1,
        Trial::Passes(above) => {
            // Far above the floor: the next split goes lower than the middle.
            bias_low = above >= 10.0;
            hi = probe - 1;
        }
    }
    let mut lowest_next = range.lowest_next && hi < probe;
    while lo <= hi {
        let n = if std::mem::take(&mut lowest_next) {
            lo
        } else if bias_low && hi - lo >= 6 {
            bias_low = false;
            lo + (hi - lo) / 3
        } else {
            i64::midpoint(lo, hi)
        };
        match attempt(n as u32)? {
            Trial::TooBig if range.lowest_next && n == lowest => return Ok(()),
            Trial::TooBig | Trial::Passes(_) => hi = n - 1,
            Trial::NoFile | Trial::TooLow => lo = n + 1,
        }
    }
    Ok(())
}

/// Searches a method's qualities ([`search_range`]) for the smallest output that still scores
/// >= target and is below `limit` bytes, with its score.
///
/// Every result that passes tightens `limit` for the methods searching at the same time, and
/// every losing file is deleted at once to keep temp disk usage minimal.
#[expect(
    clippy::disallowed_methods,
    reason = "removes or copies only inside the job's own work folder"
)]
fn quality_search(
    ctx: &Ctx,
    reference: &Path,
    method: Method,
    limit: &std::sync::atomic::AtomicU64,
    ref_cache: &std::sync::Mutex<Option<PathBuf>>,
) -> Result<Option<(PathBuf, f64)>, RunError> {
    use std::sync::atomic::Ordering::Relaxed;
    let mut encode = method.encode;
    let mut best: Option<(PathBuf, u64, f64)> = None;
    // At the default floor a probe that is too big skips already-optimized images cheaply
    // (measured). At a lower one the wins sit below it (a JPEG saved at q75 grows at q88).
    let stop_at_big_probe = ctx.target >= f64::from(DEFAULT_TARGET);
    search_range(method.range, stop_at_big_probe, |n| {
        let Some((out, s)) = encode(n)?.and_then(|o| size(&o).map(|s| (o, s))) else {
            return Ok(Trial::NoFile);
        };
        if s >= limit.load(Relaxed) {
            let _ = std::fs::remove_file(out);
            return Ok(Trial::TooBig); // no need to score it
        }
        let score = ssim_score_cached(ctx, reference, &out, Some(ref_cache))?;
        let Some(q) = score.filter(|q| *q >= ctx.target) else {
            let _ = std::fs::remove_file(out);
            return Ok(Trial::TooLow);
        };
        limit.fetch_min(s, Relaxed);
        keep_smaller(&mut best, (out, s, q), |c| c.1, |c| c.0);
        Ok(Trial::Passes(q - ctx.target))
    })?;
    Ok(best.map(|(p, _, q)| (p, q)))
}

#[expect(
    clippy::disallowed_methods,
    reason = "removes or copies only inside the job's own work folder"
)]
fn keep_smaller<T>(
    best: &mut Option<T>,
    cand: T,
    size_of: impl Fn(&T) -> u64,
    path_of: impl FnOnce(T) -> PathBuf,
) {
    if best.as_ref().is_none_or(|b| size_of(&cand) < size_of(b)) {
        if let Some(old) = best.replace(cand) {
            let _ = std::fs::remove_file(path_of(old));
        }
    } else {
        let _ = std::fs::remove_file(path_of(cand));
    }
}

/// A lossy step's label carries the score its result was measured at (`beeim-quantizer=81~87.4`)
/// for diagnostics/logs.
pub(crate) fn scored_label(label: &str, score: f64) -> String {
    format!("{label}~{:.1}", floor_tenth(score))
}

/// Tries each method, each limited by the best result so far. `base_promised` is true when
/// the caller already promised this picture's single-search memory (e.g. a [`LossyTurn`]),
/// so extra parallel methods don't double-count it.
#[expect(
    clippy::disallowed_methods,
    reason = "removes or copies only inside the job's own work folder"
)]
pub(crate) fn search_methods(
    ctx: &Ctx,
    reference: &Path,
    methods: Vec<Method>,
    limit: u64,
    base_promised: bool,
) -> Result<Option<(PathBuf, String, f64)>, RunError> {
    let found = |name: &str, (c, score): (PathBuf, f64)| -> Found {
        let s = size(&c).unwrap_or(u64::MAX);
        let q: String = c.file_stem().map_or_default(|f| {
            f.to_string_lossy()
                .chars()
                .filter(char::is_ascii_digit)
                .collect()
        });
        let floored = floor_tenth(score);
        (c, scored_label(&format!("{name}={q}"), score), s, floored)
    };
    let shared_limit = std::sync::atomic::AtomicU64::new(limit);
    let ref_cache = std::sync::Mutex::new(None::<PathBuf>);
    let side_by_side = if methods.len() > 1 {
        methods_at_once(ctx, reference, methods.len(), base_promised)
    } else {
        None
    };
    let result = if let Some((k, _promise)) = side_by_side {
        // Up to `k` methods search side by side against the shared best-size limit; the
        // smallest passing result wins.
        let queue = std::sync::Mutex::new(std::collections::VecDeque::from(methods));
        let results: Vec<Result<Option<Found>, RunError>> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..k)
                .map(|_| {
                    scope.spawn(|| {
                        let mut local_best: Option<Found> = None;
                        loop {
                            let next = queue
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .pop_front();
                            let Some(method) = next else {
                                break;
                            };
                            let name = method.name;
                            if let Some(c) =
                                quality_search(ctx, reference, method, &shared_limit, &ref_cache)?
                            {
                                keep_smaller(&mut local_best, found(name, c), |x| x.2, |x| x.0);
                            }
                        }
                        Ok(local_best)
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|h| h.join().unwrap_or_else(|p| std::panic::resume_unwind(p)))
                .collect()
        });
        let mut best: Option<Found> = None;
        for r in results {
            if let Some(c) = r? {
                keep_smaller(&mut best, c, |x| x.2, |x| x.0);
            }
        }
        Ok(best.map(|(p, l, _, score)| (p, l, score)))
    } else {
        let mut best: Option<Found> = None;
        for method in methods {
            let name = method.name;
            if let Some(c) = quality_search(ctx, reference, method, &shared_limit, &ref_cache)? {
                keep_smaller(&mut best, found(name, c), |x| x.2, |x| x.0);
            }
        }
        Ok(best.map(|(p, l, _, score)| (p, l, score)))
    };
    if let Some(cached_ref) = ref_cache
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        let _ = std::fs::remove_file(cached_ref);
    }
    result
}

/// A method's best output: its file, label (`beeim-quantizer=81~87.4`), size, and floored score.
type Found = (PathBuf, String, u64, f64);

/// How many lossy methods (`2..=n`) may search side by side: falls back smoothly from `n`
/// down to `2` (e.g. 2 of 3 JPEG methods) instead of dropping straight to 1. The promise
/// (held for the search) keeps other jobs from counting on the same memory.
fn methods_at_once(
    ctx: &Ctx,
    reference: &Path,
    n: usize,
    base_promised: bool,
) -> Option<(usize, Promise)> {
    // A job on one thread (documents, comic pages) searches one method at a time.
    if ctx.threads == 1 || n <= 1 {
        return None;
    }
    let max_k = if ctx.threads > 0 {
        n.min(ctx.threads)
    } else {
        n
    };
    let pixels = pixel_count(reference)?;
    ctx.budget.parallel_methods(pixels, max_k, base_promised)
}

/// The quality up to which each tool gives the same file (measured byte for byte).
const QUANTIZER_SAME_UP_TO: u32 = 60;
const PREDICTER_SAME_UP_TO: u32 = 45;
const PINGO_JPEG_SAME_UP_TO: u32 = 60;

#[expect(
    clippy::disallowed_methods,
    reason = "removes or copies only inside the job's own work folder"
)]
fn lossy_png(
    ctx: &Ctx,
    work: &Path,
    src: &Path,
    chain: &mut Chain,
    ver: &Verifier,
    turn: Option<LossyTurn>,
) -> Result<(), RunError> {
    if ver.png.as_ref().is_some_and(png::PngInfo::is_apng) {
        return Ok(());
    }
    let lw = work.join("lossy");
    let _ = std::fs::create_dir_all(&lw);
    let restorable = std::sync::Arc::new(png::Restorable::extract(src, ctx.strip));
    // beeim -quantizer won the benchmark (36% at >= 93 on photos, vs 27% for pingo).
    // -predicter is tried after it and wins on some photos (Kodak: 5 of 24, up to 5.6
    // points more); the other beeim/pingo lossy modes never beat both.
    let inplace =
        |tag: &'static str, tool: &'static str, args: fn(u32, &Path) -> Vec<OsString>| -> Encoder {
            let (lw, restorable) = (lw.clone(), std::sync::Arc::clone(&restorable));
            Box::new(move |n| {
                let out = lw.join(format!("{tag}{n}.png"));
                if std::fs::copy(src, &out).is_err() || !run(ctx, tool, args(n, &out), &lw)? {
                    return Ok(None);
                }
                let _ = restorable.apply(&out);
                Ok(Some(out))
            })
        };
    let mut methods: Vec<Method> = Vec::new();
    if ctx.tools.has("beeim") {
        // Below the lowest quality that differs beeim repeats one file (checked by a test).
        // When that one is too big, a higher one is almost never smaller: on 33 real PNGs at 52
        // size limits each, stopping there missed the same 29 of 3,432 results as going on.
        let quantizer = inplace("bq", "beeim", |n, o| {
            crate::os_args![format!("-quantizer={n}"), "-force", o]
        });
        let predicter = inplace("bp", "beeim", |n, o| {
            crate::os_args![format!("-predicter={n}"), "-force", o]
        });
        methods.push(
            Method::new("beeim-quantizer", 1, 100, quantizer)
                .same_up_to(QUANTIZER_SAME_UP_TO)
                .lowest_next(),
        );
        methods.push(
            Method::new("beeim-predicter", 1, 100, predicter)
                .same_up_to(PREDICTER_SAME_UP_TO)
                .lowest_next(),
        );
    }
    if ctx.tools.has("pingo") && (ctx.max.png_pingo || !ctx.tools.has("beeim")) {
        methods.push(Method::new(
            "pingo-quality",
            50,
            100,
            inplace("pq", "pingo", |n, o| {
                crate::os_args![format!("-quality={n}"), "-nostrip", "-quiet", o]
            }),
        ));
    }
    let limit = (chain.best_size as f64 * (1.0 - ctx.lossy_min_gain)) as u64;
    let found = search_methods(ctx, src, methods, limit, turn.is_some())?;
    // Release the big-lossy turn before post-lossless optimization so the next big picture's
    // search can start immediately.
    drop(turn);
    let Some((cand, label, score)) = found else {
        return Ok(());
    };
    if !ver.meta_ok(&cand) {
        return Ok(());
    }
    // Squeeze the lossy result losslessly too (verified against itself).
    ctx.phase("lossless", &[]);
    let post_dir = lw.join("post");
    let _ = std::fs::create_dir_all(&post_dir);
    let cand_ver = Verifier::new(ctx, Kind::Png, &cand);
    let post = png_chain(ctx, &post_dir, &cand, src, &cand_ver)?;
    if post.best_size <= limit {
        chain.best = post.best;
        chain.best_size = post.best_size;
        chain.steps = std::iter::once(label).chain(post.steps).collect();
        chain.lossy_score = Some(score);
    }
    Ok(())
}

/// Whether a JPEG is eligible for a lossy re-encode search (checked before waiting for a
/// big-lossy turn so CMYK or already-low-quality JPEGs never queue for memory).
fn jpeg_lossy_eligible(ctx: &Ctx, src: &Path, ver: &Verifier) -> bool {
    if ver.segs.is_none() {
        return false;
    }
    // CMYK/YCCK would come back as RGB carrying the CMYK profile (wrong colours, and both
    // sides of the check decode it the same wrong way): lossless only.
    if !jpeg::head(src).is_some_and(|d| jpeg::reencodable(&d)) {
        return false;
    }
    // Only JPEGs saved at high quality get smaller at >= 93: on a 200-JPEG sample, q >= 90
    // kept 24 of 25 wins and skipped a third of the files. Both limits were measured at 93;
    // at a lower floor (85, 80) lower qualities pass, so the whole range is searched.
    let low_floor = ctx.target < f64::from(DEFAULT_TARGET);
    ctx.max.jpg_low_q || low_floor || !jpeg::quality(src).is_some_and(|q| q < 90.0)
}

#[expect(
    clippy::disallowed_methods,
    reason = "removes or copies only inside the job's own work folder"
)]
fn lossy_jpeg(
    ctx: &Ctx,
    work: &Path,
    src: &Path,
    chain: &mut Chain,
    ver: &Verifier,
    turn: Option<LossyTurn>,
) -> Result<(), RunError> {
    let Some(segs) = ver.segs.as_ref() else {
        return Ok(());
    };
    if !jpeg_lossy_eligible(ctx, src, ver) {
        return Ok(());
    }
    let low_floor = ctx.target < f64::from(DEFAULT_TARGET);
    // Winners were q90-98 on the Pictures sample; max searches from 50.
    let wide = ctx.max.jpg_wide || low_floor;
    let lo_q = if wide { 50 } else { 84 };
    let lw = work.join("lossy");
    let _ = std::fs::create_dir_all(&lw);
    let pnm = lw.join("dec.pnm");
    let decoded = run(ctx, "djpeg", crate::os_args!["-outfile", &pnm, src], &lw)?;
    let keep = jpeg::keep_for_reencode(segs, ctx.strip);
    let reencoder = |tag: &'static str,
                     tool: &'static str,
                     args: fn(u32, &Path, &Path) -> Vec<OsString>|
     -> Encoder {
        let (lw, pnm, keep) = (lw.clone(), pnm.clone(), keep.clone());
        Box::new(move |n| {
            let out = lw.join(format!("{tag}{n}.jpg"));
            if !run(ctx, tool, args(n, &pnm, &out), &lw)? {
                return Ok(None);
            }
            if let Ok(data) = std::fs::read(&out) {
                let _ = std::fs::write(&out, jpeg::with_segments(&data, &keep));
            }
            Ok(Some(out))
        })
    };
    let mut methods: Vec<Method> = Vec::new();
    if decoded {
        // jpegli first: 2.7% vs mozjpeg's 1.9% at >= 93, best on 26 of 37 images.
        if ctx.tools.has("cjpegli") {
            methods.push(Method::new(
                "jpegli-q",
                lo_q,
                100,
                reencoder("jl", "cjpegli", |n, i, o| {
                    crate::os_args![i, o, "-q", n.to_string()]
                }),
            ));
        }
        if ctx.tools.has("cjpeg") {
            methods.push(Method::new(
                "mozjpeg-q",
                lo_q,
                98,
                reencoder("mz", "cjpeg", |n, i, o| {
                    crate::os_args!["-quality", n.to_string(), "-outfile", o, i]
                }),
            ));
        }
    }
    if ctx.tools.has("pingo") {
        let lw2 = lw.clone();
        methods.push(
            Method::new(
                "pingo-quality",
                if wide { 50 } else { 90 },
                100,
                Box::new(move |n| {
                    let out = lw2.join(format!("pg{n}.jpg"));
                    if std::fs::copy(src, &out).is_err()
                        || !run(
                            ctx,
                            "pingo",
                            crate::os_args![format!("-quality={n}"), "-nostrip", "-quiet", &out],
                            &lw2,
                        )?
                    {
                        return Ok(None);
                    }
                    Ok(Some(out))
                }),
            )
            .same_up_to(PINGO_JPEG_SAME_UP_TO),
        );
    }
    let limit = (chain.best_size as f64 * (1.0 - ctx.lossy_min_gain)) as u64;
    let found = search_methods(ctx, src, methods, limit, turn.is_some())?;
    drop(turn);
    let Some((cand, label, score)) = found else {
        return Ok(());
    };
    // Re-encoders drop the Adobe marker on purpose.
    let ok = jpeg::segments(&cand)
        .is_some_and(|n| jpeg::meta_ok(&jpeg::without_adobe(segs), &n, ctx.strip));
    if ok {
        if let Some(s) = size(&cand).filter(|&s| s <= limit) {
            chain.best = cand;
            chain.best_size = s;
            chain.steps = vec![label];
            chain.lossy_score = Some(score);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(lo: u32, hi: u32, probe: u32, lowest_next: bool) -> Qualities {
        Qualities {
            lo,
            hi,
            probe,
            lowest_next,
        }
    }

    /// The qualities tried when size grows with quality: too big from `big`, passing from `pass`.
    fn tried(range: Qualities, stop: bool, big: u32, pass: u32) -> Vec<u32> {
        let mut tried = Vec::new();
        search_range(range, stop, |n| {
            tried.push(n);
            Ok(match n {
                n if n >= big => Trial::TooBig,
                n if n >= pass => Trial::Passes(1.0),
                _ => Trial::TooLow,
            })
        })
        .unwrap();
        tried
    }

    #[test]
    fn the_search_stops_when_the_lowest_quality_is_too_big() {
        assert_eq!(tried(range(60, 100, 76, true), false, 1, 80), [76, 60]);
        // Without it the whole lower part is halved down.
        assert_eq!(
            tried(range(60, 100, 76, false), false, 1, 80),
            [76, 67, 63, 61, 60]
        );
        // The lowest passes: it is the smallest there is.
        assert_eq!(tried(range(60, 100, 76, true), false, 200, 1), [76, 60]);
        // The probe is below the floor: the answer is above it, the lowest is not tried.
        assert_eq!(
            tried(range(60, 100, 76, true), false, 200, 78)[..2],
            [76, 88]
        );
        assert_eq!(tried(range(60, 100, 76, true), true, 1, 80), [76]);
    }

    #[test]
    fn the_search_finds_the_lowest_quality_that_passes() {
        for lowest_next in [false, true] {
            for pass in 60..=100 {
                let all = tried(range(60, 100, 76, lowest_next), false, 200, pass);
                assert!(all.contains(&pass), "{pass}: {all:?}");
                assert!(all.len() <= 8, "{pass}: {all:?}");
                let unique: std::collections::HashSet<_> = all.iter().collect();
                assert_eq!(unique.len(), all.len(), "{pass}: {all:?}");
            }
        }
    }

    /// The qualities a search leaves out because the tool repeats one file there: a new version
    /// of the tool that changes this must fail here.
    #[test]
    fn low_qualities_give_the_same_file() {
        let Some(t) = tools() else {
            skip_test!("the image tools were not found");
            return;
        };
        let ctx = ctx(t, true);
        if !ctx.tools.has("beeim") || !ctx.tools.has("pingo") {
            skip_test!("beeim or pingo not found");
            return;
        }
        let dir = std::env::temp_dir().join(format!("mo-same-quality-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = |name: &str| {
            let out = dir.join(name);
            let args = [
                "-f",
                "lavfi",
                "-i",
                SMOOTH_PICTURE,
                "-frames:v",
                "1",
                "-q:v",
                "1",
            ];
            make(&ctx.tools.ffmpeg, &args, &out);
            out
        };
        let (png, jpg) = (source("source.png"), source("source.jpg"));
        for (tool, option, input, same) in [
            ("beeim", "quantizer", &png, QUANTIZER_SAME_UP_TO),
            ("beeim", "predicter", &png, PREDICTER_SAME_UP_TO),
            ("pingo", "quality", &jpg, PINGO_JPEG_SAME_UP_TO),
        ] {
            let at = |n: u32| {
                let ext = input.extension().unwrap().to_string_lossy();
                let out = dir.join(format!("{option}{n}.{ext}"));
                std::fs::copy(input, &out).unwrap();
                let mut args = crate::os_args![format!("-{option}={n}")];
                args.push(if tool == "beeim" { "-force" } else { "-quiet" }.into());
                args.push(out.clone().into());
                assert!(run(&ctx, tool, args, &dir).unwrap());
                std::fs::read(out).unwrap()
            };
            let lowest = at(same);
            // Compared without printing the files.
            for n in [1, 20, 50, same - 1] {
                if n < same && (tool == "beeim" || n >= 50) {
                    assert!(at(n) == lowest, "{tool} -{option}={n} differs from {same}");
                }
            }
            assert!(
                at(same + 1) != lowest,
                "{tool} -{option}: {same} is not the last"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Lossy scores are floored to 0.1 without rounding up and combined via `merge_min_score`.
    #[test]
    fn lossy_labels_carry_their_score() {
        assert_eq!(
            scored_label("beeim-quantizer=81", 87.46),
            "beeim-quantizer=81~87.4"
        );
        assert_eq!(scored_label("jpegli-q=90", 93.0), "jpegli-q=90~93.0");
        assert_eq!(floor_tenth(87.46), 87.4);
        assert_eq!(merge_min_score(None, Some(85.9)), Some(85.9));
        assert_eq!(merge_min_score(Some(93.2), Some(85.9)), Some(85.9));
        assert_eq!(merge_min_score(None, None), None);
        let opt = Optimized::found(None, vec!["oxipng".into()]).with_lossy_score(Some(85.9));
        assert_eq!(opt.lossy_score, Some(85.9));
    }

    fn tools() -> Option<Tools> {
        let ffmpeg = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("bin")
            .join("ffmpeg.exe");
        let t = Tools::discover(ffmpeg.clone(), &std::env::temp_dir());
        (ffmpeg.exists()
            && ["oxipng", "jpegtran", "djpeg", "cjpeg", "ssimulacra2"]
                .iter()
                .all(|n| t.has(n)))
        .then_some(t)
    }

    fn ctx(tools: Tools, lossy: bool) -> Ctx {
        test_ctx(tools, lossy)
    }

    fn make(ff: &Path, args: &[&str], out: &Path) {
        let ok = std::process::Command::new(ff)
            .args(["-v", "error", "-y"])
            .args(args)
            .arg(out)
            .status()
            .unwrap()
            .success();
        assert!(ok, "could not make {}", out.display());
    }

    /// A missing tool used to make its files "kept" and remembered for good (WAV/OGG without
    /// flac/optivorbis, PDFs without qpdf...); and pictures done without pingo/beeim were
    /// remembered as searched lossily.
    #[test]
    fn missing_tools_are_a_tool_problem_not_a_result() {
        let Some(t) = tools() else {
            skip_test!("tools not found");
            return;
        };
        let full = ctx(t.clone(), true);
        assert_eq!(full.tools.missing_for(Kind::Mp3), None);
        let without = |names: &[&str]| ctx(t.clone().without(names), true);
        for (tool, kinds) in [
            ("flac", &[Kind::Wav, Kind::Flac, Kind::LosslessAudio][..]),
            ("optivorbis", &[Kind::Ogg]),
            ("qpdf", &[Kind::Pdf]),
            ("7z", &[Kind::Cbr, Kind::Rar]),
            ("ect", &[Kind::Zip]),
            ("gifsicle", &[Kind::Gif]),
            (
                "jpegtran",
                &[Kind::Jpg, Kind::Doc, Kind::Cbz, Kind::Mp3, Kind::Opus],
            ),
            ("oxipng", &[Kind::Png, Kind::Bmp]),
        ] {
            let c = without(&[tool]);
            for &k in kinds {
                assert_eq!(c.tools.missing_for(k), Some(tool), "{k:?}");
            }
        }
        if full.tools.has("pingo") || full.tools.has("beeim") {
            assert!(full.tools.supports_lossy(Kind::Png));
        }
        assert!(!without(&["pingo", "beeim"]).tools.supports_lossy(Kind::Png));
        assert!(!without(&["ssimulacra2"]).tools.supports_lossy(Kind::Jpg));
        assert!(
            without(&["pingo", "beeim"]).tools.supports_lossy(Kind::Gif),
            "no lossy search there anyway"
        );
        // Comics and cover art hold either kind of picture; PDF pages are rendered to check.
        assert!(!without(&["pingo", "beeim"]).tools.supports_lossy(Kind::Cbz));
        assert!(!without(&["pingo", "beeim"]).tools.supports_lossy(Kind::Mp3));
        assert!(!without(&["mutool"]).tools.supports_lossy(Kind::Pdf));
        assert!(
            has_lossy_part(&full, Kind::Cbz) && !has_lossy_part(&full, Kind::Pdf),
            "PDF only with its option"
        );
        assert!(!has_lossy_part(&ctx(t.clone(), false), Kind::Png));
        let summary = t.clone().without(&["pingo", "beeim"]).summary();
        assert!(summary.contains("unavailable for PNG"), "{summary}");
        let summary = t.clone().without(&["ssimulacra2"]).summary();
        assert!(summary.contains("unavailable for pictures"), "{summary}");
    }

    /// Two files that would share a name are one only when neither would lose anything: the
    /// other then goes, so the same pixels with other metadata are not enough.
    #[test]
    fn same_metadata_compares_both_ways() {
        let Some(t) = tools() else {
            skip_test!("image tools not found");
            return;
        };
        let dir = std::env::temp_dir().join(format!("mo-samemeta-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let picture = ["-f", "lavfi", "-i", "testsrc2=s=64x64", "-frames:v", "1"];
        let path = |n: &str| dir.join(n);
        make(&t.ffmpeg, &picture, &path("plain.png"));
        make(&t.ffmpeg, &picture, &path("plain.jpg"));
        make(&t.ffmpeg, &picture, &path("plain.bmp"));
        // A text chunk after IHDR (8 + 25 bytes), a comment segment after SOI.
        let png = std::fs::read(path("plain.png")).unwrap();
        let mut chunk = b"tEXtComment\0kept".to_vec();
        let crc = crc32fast::hash(&chunk);
        chunk.splice(0..0, ((chunk.len() - 4) as u32).to_be_bytes());
        chunk.extend(crc.to_be_bytes());
        std::fs::write(path("noted.png"), [&png[..33], &chunk, &png[33..]].concat()).unwrap();
        let jpg = std::fs::read(path("plain.jpg")).unwrap();
        let comment = b"\xFF\xFE\x00\x06kept";
        std::fs::write(
            path("noted.jpg"),
            [&jpg[..2], comment.as_slice(), &jpg[2..]].concat(),
        )
        .unwrap();
        let c = ctx(t, false);
        for ext in ["png", "jpg"] {
            let (plain, noted) = (path(&format!("plain.{ext}")), path(&format!("noted.{ext}")));
            assert!(same_picture(&c, &plain, &noted).unwrap(), "{ext}: pixels");
            assert!(same_metadata(&c, &noted, &noted), "{ext}: itself");
            assert!(!same_metadata(&c, &plain, &noted), "{ext}: would be lost");
            assert!(!same_metadata(&c, &noted, &plain), "{ext}: would be lost");
        }
        assert!(same_metadata(&c, &path("plain.bmp"), &path("noted.png")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Files nothing can be decoded from are not "the same picture", whatever they are called.
    #[test]
    fn pictures_that_do_not_decode_are_never_the_same() {
        let Some(t) = tools() else {
            skip_test!("image tools not found");
            return;
        };
        let dir = std::env::temp_dir().join(format!("mo-undecoded-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let picture = ["-f", "lavfi", "-i", "testsrc2=s=64x64", "-frames:v", "1"];
        let c = ctx(t, false);
        for ext in ["png", "jpg", "gif", "bmp", "tga"] {
            let whole = dir.join(format!("whole.{ext}"));
            make(&c.tools.ffmpeg, &picture, &whole);
            assert!(same_picture(&c, &whole, &whole).unwrap(), "{ext}: itself");
            // The header alone, and the same with other bytes after it.
            let data = std::fs::read(&whole).unwrap();
            let head = if ext == "png" { 33 } else { 18 };
            let (a, b) = (dir.join(format!("a.{ext}")), dir.join(format!("b.{ext}")));
            std::fs::write(&a, &data[..head]).unwrap();
            std::fs::write(&b, [&data[..head], b"\0\0".as_slice()].concat()).unwrap();
            assert!(!same_picture(&c, &a, &b).unwrap(), "{ext}: nothing decoded");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn png_and_jpeg_lossless_and_lossy() {
        let Some(t) = tools() else {
            skip_test!("image tools not found");
            return;
        };
        let dir = std::env::temp_dir().join(format!("mo-image-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ff = t.ffmpeg.clone();
        let png = dir.join("photo.png");
        make(
            &ff,
            &[
                "-f",
                "lavfi",
                "-i",
                "mandelbrot=s=640x480",
                "-frames:v",
                "1",
                "-compression_level",
                "1",
            ],
            &png,
        );
        let jpg = dir.join("photo.jpg");
        make(
            &ff,
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=800x600",
                "-frames:v",
                "1",
                "-q:v",
                "1",
            ],
            &jpg,
        );
        // A smooth quality-98 JPEG: re-encoding pays off, which it never does for the flat
        // pattern above (its lossy pass keeps the lossless result).
        let (ppm, fine) = (dir.join("fine.ppm"), dir.join("fine.jpg"));
        make(
            &ff,
            &["-f", "lavfi", "-i", SMOOTH_PICTURE, "-frames:v", "1"],
            &ppm,
        );
        let made = std::process::Command::new(t.get("cjpeg").expect("in tools()"))
            .args(["-quality", "98", "-outfile"])
            .args([&fine, &ppm])
            .status()
            .unwrap();
        assert!(made.success());

        for (src, kind, lossy_pays) in [
            (&png, Kind::Png, true),
            (&jpg, Kind::Jpg, false),
            (&fine, Kind::Jpg, true),
        ] {
            let before = size(src).unwrap();
            // lossless: smaller and pixel-identical
            let c = ctx(t.clone(), false);
            let name = src.file_stem().unwrap().to_string_lossy();
            let work = dir.join(format!("w-{name}-{kind:?}"));
            std::fs::create_dir_all(&work).unwrap();
            let r = optimize(&c, kind, src, &work).unwrap();
            let best = r
                .best
                .unwrap_or_else(|| panic!("{name} {kind:?}: no lossless gain"));
            let lossless_size = size(&best).unwrap();
            assert!(lossless_size < before);
            assert!(
                Verifier::new(&c, kind, src).ok(&best).unwrap(),
                "{kind:?}: pixels changed"
            );
            println!(
                "{kind:?} lossless {before} -> {} {:?}",
                size(&best).unwrap(),
                r.steps
            );

            // lossy: smaller still and SSIMULACRA2 >= 93
            let c = ctx(t.clone(), true);
            let work = dir.join(format!("l-{name}-{kind:?}"));
            std::fs::create_dir_all(&work).unwrap();
            let r = optimize(&c, kind, src, &work).unwrap();
            let best = r.best.unwrap();
            let score = ssim_score(&c, src, &best).unwrap().unwrap();
            println!(
                "{kind:?} lossy {before} -> {} {:?} ssim {score:.1}",
                size(&best).unwrap(),
                r.steps
            );
            assert!(score >= 93.0, "{kind:?}: quality {score}");
            assert_eq!(
                size(&best).unwrap() < lossless_size,
                lossy_pays,
                "{name} {kind:?}: {:?}",
                r.steps
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Metadata survives by default and is removed only with `strip`: a PNG text chunk, a
    /// JPEG's EXIF and a GIF comment. Pixels stay identical either way.
    #[test]
    fn metadata_is_removed_only_when_asked() {
        let Some(t) = tools().filter(|t| t.has("gifsicle")) else {
            skip_test!("image tools not found");
            return;
        };
        let dir = std::env::temp_dir().join(format!("mo-strip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ff = t.ffmpeg.clone();
        let marker = b"mediaopti-marker";

        let png = dir.join("text.png");
        make(
            &ff,
            &[
                "-f",
                "lavfi",
                "-i",
                "mandelbrot=s=320x240",
                "-frames:v",
                "1",
                "-compression_level",
                "1",
            ],
            &png,
        );
        let mut data = std::fs::read(&png).unwrap();
        let mut body = b"Comment\0".to_vec();
        body.extend_from_slice(marker);
        let mut chunk = (body.len() as u32).to_be_bytes().to_vec();
        let typed: Vec<u8> = [&b"tEXt"[..], &body].concat();
        chunk.extend_from_slice(&typed);
        chunk.extend_from_slice(&crc32fast::hash(&typed).to_be_bytes());
        let iend = data.len() - 12;
        data.splice(iend..iend, chunk);
        std::fs::write(&png, &data).unwrap();

        let jpg = dir.join("exif.jpg");
        make(
            &ff,
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=400x300",
                "-frames:v",
                "1",
                "-q:v",
                "1",
            ],
            &jpg,
        );
        let mut data = std::fs::read(&jpg).unwrap();
        let mut exif = b"Exif\0\0II*\0\x08\0\0\0\0\0".to_vec();
        exif.extend_from_slice(marker);
        let mut app1 = vec![0xFF, 0xE1];
        app1.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        app1.extend_from_slice(&exif);
        data.splice(2..2, app1);
        std::fs::write(&jpg, &data).unwrap();

        let plain_gif = dir.join("plain.gif");
        make(
            &ff,
            &["-f", "lavfi", "-i", "testsrc=s=200x150:d=0.5:r=10"],
            &plain_gif,
        );
        let gif = dir.join("comment.gif");
        let ok = std::process::Command::new(t.get("gifsicle").unwrap())
            .args(["--comment", std::str::from_utf8(marker).unwrap()])
            .arg(&plain_gif)
            .arg("-o")
            .arg(&gif)
            .status()
            .unwrap()
            .success();
        assert!(ok);

        // PNG eXIf: removed when the picture isn't turned, kept when it is.
        let with_exif = |name: &str, orientation: u8| {
            let p = dir.join(name);
            make(
                &ff,
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "mandelbrot=s=320x240",
                    "-frames:v",
                    "1",
                    "-compression_level",
                    "1",
                ],
                &p,
            );
            let mut data = std::fs::read(&p).unwrap();
            // TIFF header, one IFD entry: Orientation (0x0112), SHORT, 1 value.
            let mut exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
            exif.extend([orientation, 0, 0, 0, 0, 0, 0, 0]);
            exif.extend_from_slice(marker);
            let typed: Vec<u8> = [&b"eXIf"[..], &exif].concat();
            let mut chunk = (exif.len() as u32).to_be_bytes().to_vec();
            chunk.extend_from_slice(&typed);
            chunk.extend_from_slice(&crc32fast::hash(&typed).to_be_bytes());
            data.splice(33..33, chunk); // right after IHDR
            std::fs::write(&p, &data).unwrap();
            p
        };
        let upright = with_exif("upright.png", 1);
        let turned = with_exif("turned.png", 6);
        assert!(png::info(&turned).unwrap().rotated && !png::info(&upright).unwrap().rotated);

        let has_marker = |p: &Path| {
            std::fs::read(p)
                .unwrap()
                .windows(marker.len())
                .any(|w| w == marker)
        };
        for (src, keep_when_stripping) in [(&upright, false), (&turned, true)] {
            let c = Ctx {
                strip: true,
                ..ctx(t.clone(), false)
            };
            let work = dir.join(format!("w-exif-{keep_when_stripping}"));
            std::fs::create_dir_all(&work).unwrap();
            let r = optimize(&c, Kind::Png, src, &work).unwrap();
            let best = r.best.unwrap_or_else(|| panic!("no gain ({:?})", r.note));
            assert_eq!(has_marker(&best), keep_when_stripping, "{}", src.display());
        }
        for (src, kind) in [(&png, Kind::Png), (&jpg, Kind::Jpg), (&gif, Kind::Gif)] {
            assert!(has_marker(src), "{kind:?}: test file lacks the metadata");
            for strip in [false, true] {
                let c = Ctx {
                    strip,
                    ..ctx(t.clone(), false)
                };
                let work = dir.join(format!("w-{kind:?}-{strip}"));
                std::fs::create_dir_all(&work).unwrap();
                let r = optimize(&c, kind, src, &work).unwrap();
                let best = r
                    .best
                    .unwrap_or_else(|| panic!("{kind:?} strip={strip}: no gain ({:?})", r.note));
                assert_eq!(has_marker(&best), !strip, "{kind:?} strip={strip}");
                assert!(
                    Verifier::new(&c, kind, src).ok(&best).unwrap(),
                    "{kind:?}: pixels changed"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Real photos from a folder (`MEDIAOPTI_TEST_IMAGES`): the lossy search must find
    /// what imageopti finds (Kodak PNG ~26%, a quality-97 JPEG ~28%).
    #[test]
    #[ignore = "needs MEDIAOPTI_TEST_IMAGES pointing at real photos"]
    fn lossy_matches_imageopti_on_real_photos() {
        let t = tools().expect("needs bin/ffmpeg.exe");
        let dir = std::env::var("MEDIAOPTI_TEST_IMAGES").expect("set MEDIAOPTI_TEST_IMAGES");
        for entry in std::fs::read_dir(&dir).unwrap().filter_map(Result::ok) {
            let src = entry.path();
            let Some(kind) = Kind::of(&src).filter(|k| *k != Kind::Gif) else {
                continue;
            };
            let work = std::env::temp_dir().join(format!(
                "mo-real-{}-{}",
                std::process::id(),
                entry.file_name().to_string_lossy()
            ));
            let _ = std::fs::remove_dir_all(&work);
            std::fs::create_dir_all(&work).unwrap();
            let c = ctx(t.clone(), true);
            let r = optimize(&c, kind, &src, &work).unwrap();
            let before = size(&src).unwrap();
            match r.best {
                Some(b) => println!(
                    "{}: {:.1}% {:?} ssim {:.1}",
                    src.display(),
                    100.0 * (before - size(&b).unwrap()) as f64 / before as f64,
                    r.steps,
                    ssim_score(&c, &src, &b).unwrap().unwrap_or(0.0)
                ),
                None => println!("{}: no gain", src.display()),
            }
            let _ = std::fs::remove_dir_all(&work);
        }
    }

    /// BMP/TGA -> PNG: 24-bit, opaque 32-bit (alpha dropped), palette, and real alpha all
    /// convert pixel-identically (checked here independently, at 16 bits per channel).
    /// GIF frames must keep their timing: a GIF with the same pixels but other delays fails
    /// verification, also on the path that ignores invisible pixels; a misnamed JPEG is
    /// recognised by content.
    #[test]
    fn gif_timing_is_verified_and_pictures_are_sniffed() {
        let Some(t) = tools() else {
            skip_test!("image tools not found");
            return;
        };
        let Some(gifsicle) = t.get("gifsicle").map(Path::to_path_buf) else {
            skip_test!("gifsicle not found");
            return;
        };
        let dir = std::env::temp_dir().join(format!("mo-giftime-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gif = dir.join("a.gif");
        make(
            &t.ffmpeg,
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc=s=64x48:r=5:d=1",
                "-vf",
                "split[a][b];[a]palettegen=reserve_transparent=1[p];[b][p]paletteuse",
                "-loop",
                "0",
            ],
            &gif,
        );
        let c = ctx(t, false);
        let ver = Verifier::new(&c, Kind::Gif, &gif);
        let slow = dir.join("slow.gif");
        let ok = std::process::Command::new(&gifsicle)
            .arg("-d")
            .arg("50")
            .arg(&gif)
            .arg("-o")
            .arg(&slow)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        assert!(!ver.ok(&slow).unwrap(), "changed frame delays must fail");
        let opt = dir.join("opt.gif");
        let ok = std::process::Command::new(&gifsicle)
            .arg("-O3")
            .arg(&gif)
            .arg("-o")
            .arg(&opt)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        assert!(
            ver.ok(&opt).unwrap(),
            "gifsicle -O3 keeps pixels and timing"
        );

        let jpg_as_png = dir.join("photo.png");
        make(
            &c.tools.ffmpeg,
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc=s=64x48:d=1",
                "-frames:v",
                "1",
                "-f",
                "mjpeg",
            ],
            &jpg_as_png,
        );
        assert_eq!(sniff_picture(&jpg_as_png), Some(Kind::Jpg));
        assert_eq!(sniff_picture(&gif), Some(Kind::Gif));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Motion photos, MPO and Ultra HDR keep data after the picture's end: such files are
    /// left alone (optimizers would drop it). Zero padding is not data.
    #[test]
    fn pictures_with_data_after_the_end_are_kept() {
        let Some(t) = tools() else {
            skip_test!("image tools not found");
            return;
        };
        let dir = std::env::temp_dir().join(format!("mo-trailing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let c = ctx(t, false);
        // A Samsung trailer: data block, then the SEFH directory, its size and "SEFT".
        let sef = |data: &[u8]| {
            let mut t = data.to_vec();
            let dir_start = t.len();
            t.extend(b"SEFH");
            t.extend(107u32.to_le_bytes());
            t.extend(1u32.to_le_bytes());
            t.extend([0, 0, 0x01, 0x0a]);
            t.extend(u32::try_from(dir_start + 8).unwrap().to_le_bytes());
            t.extend(u32::try_from(data.len()).unwrap().to_le_bytes());
            let dir_len = u32::try_from(t.len() - dir_start).unwrap();
            t.extend(dir_len.to_le_bytes());
            t.extend(b"SEFT");
            t
        };
        for (name, extra, kept) in [
            (
                "samsung.jpg",
                sef(b"\x00\x00\x01\x0a\x0e\x00\x00\x00Image_UTC_Data1608041234567"),
                false,
            ),
            (
                "samsung-motion.jpg",
                sef(b"MotionPhoto_Data\x00\x00\x00\x18ftypmp42video"),
                true,
            ),
            (
                "mpo.jpg",
                b"\xff\xd8\xff\xe1second picture\xff\xd9".to_vec(),
                true,
            ),
            ("zip.png", b"PK\x03\x04appended archive".to_vec(), true),
            ("anim.gif", b"trailing".to_vec(), true),
            ("padded.png", vec![0u8; 300], false),
        ] {
            let f = dir.join(name);
            let fmt: &[&str] = match &name[name.len() - 3..] {
                "jpg" => &["-q:v", "2"],
                "png" => &["-compression_level", "0"],
                _ => &[],
            };
            let mut a = vec![
                "-f",
                "lavfi",
                "-i",
                "testsrc=s=160x120:d=1",
                "-frames:v",
                "1",
            ];
            a.extend(fmt);
            make(&c.tools.ffmpeg, &a, &f);
            let mut d = std::fs::read(&f).unwrap();
            d.extend(&extra);
            std::fs::write(&f, d).unwrap();
            let kind = Kind::of(&f).unwrap();
            assert_eq!(has_data_after_end(kind, &f), kept, "{name}");
            let w = dir.join(format!("w-{name}"));
            std::fs::create_dir_all(&w).unwrap();
            let r = optimize(&c, kind, &f, &w).unwrap();
            if kept {
                assert!(
                    r.best.is_none()
                        && r.note
                            .as_deref()
                            .is_some_and(|n| n.contains("after the end")),
                    "{name}: {:?}",
                    r.note
                );
            } else {
                let best = r
                    .best
                    .unwrap_or_else(|| panic!("{name}: must not block optimizing: {:?}", r.note));
                if name.starts_with("samsung") {
                    // The trailer comes back byte for byte after the optimized picture.
                    let out = std::fs::read(&best).unwrap();
                    assert!(out.ends_with(&extra), "{name}: trailer not kept");
                    assert!(
                        out.len() < std::fs::metadata(&f).unwrap().len() as usize,
                        "{name}: not smaller"
                    );
                    assert!(
                        r.steps.iter().any(|s| s == "samsung-trailer-kept"),
                        "{name}: {:?}",
                        r.steps
                    );
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn big_decodes_are_not_held_in_memory() {
        let Some(t) = tools() else {
            skip_test!("image tools not found");
            return;
        };
        // 64 frames of 1000x1000 RGBA = 256 MB, over a 16 MB cap: stopped, reported as failed.
        let args = crate::os_args![
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=s=1000x1000:d=64:r=1",
            "-pix_fmt",
            "rgba",
            "-f",
            "rawvideo",
            "-"
        ];
        let ran = tools::run(
            &t.ffmpeg,
            args,
            None,
            Capture::BytesUpTo(16 << 20),
            Duration::from_secs(60),
            &Gate::default(),
        )
        .unwrap();
        assert!(!ran.success && ran.stdout.is_empty());
    }

    /// Picture sizes come from the headers, by content (a JPEG named .png is still a JPEG).
    #[test]
    fn pixel_counts_from_headers() {
        let dir = std::env::temp_dir().join(format!("mo-pixels-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend(13_481u32.to_be_bytes());
        png.extend(12_136u32.to_be_bytes());
        png.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE1, 0, 4, 0, 0];
        jpg.extend([0xFF, 0xC2, 0, 11, 8]);
        jpg.extend(3000u16.to_be_bytes()); // height
        jpg.extend(4000u16.to_be_bytes()); // width
        jpg.extend([1, 1, 0x11, 0, 0xFF, 0xDA, 0, 2]);
        let mut gif = b"GIF89a".to_vec();
        gif.extend(320u16.to_le_bytes());
        gif.extend(240u16.to_le_bytes());
        gif.extend([0, 0, 0]);
        // BMP: BITMAPINFOHEADER (top-down: negative height) and the old core header; TGA has
        // no signature, its extension says it.
        let bmp = |dib: u32, dims: &[u8]| {
            [
                b"BM".as_slice(),
                &[0; 12],
                &dib.to_le_bytes(),
                dims,
                &[0; 16],
            ]
            .concat()
        };
        let info = bmp(
            40,
            &[16_000i32.to_le_bytes(), (-10_000i32).to_le_bytes()].concat(),
        );
        let core = bmp(12, &[640u16.to_le_bytes(), 480u16.to_le_bytes()].concat());
        let tga = [
            &[0u8, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0][..],
            &12_000u16.to_le_bytes(),
            &9_000u16.to_le_bytes(),
            &[24, 0],
        ]
        .concat();
        for (name, data, want) in [
            ("a.png", png, 13_481 * 12_136),
            ("a.png.jpg", jpg.clone(), 12_000_000),
            ("jpeg.png", jpg, 12_000_000),
            ("a.gif", gif, 76_800),
            ("big.bmp", info, 160_000_000),
            ("old.bmp", core, 307_200),
            ("big.tga", tga, 108_000_000),
        ] {
            std::fs::write(dir.join(name), data).unwrap();
            assert_eq!(pixel_count(&dir.join(name)), Some(want), "{name}");
        }
        std::fs::write(dir.join("a.txt"), b"not a picture").unwrap();
        assert_eq!(pixel_count(&dir.join("a.txt")), None);
        std::fs::write(dir.join("short.bmp"), b"BM").unwrap();
        assert_eq!(
            pixel_count(&dir.join("short.bmp")),
            None,
            "a cut header is unknown, not zero"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bmp_and_tga_become_identical_pngs() {
        let Some(t) = tools() else {
            skip_test!("image tools not found");
            return;
        };
        let dir = std::env::temp_dir().join(format!("mo-topng-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ff = t.ffmpeg.clone();
        let src = "mandelbrot=s=320x240,trim=end_frame=1";
        let cases: [(&str, &[&str], &str); 4] = [
            ("rgb.bmp", &["-pix_fmt", "bgr24"], "rgb48le"),
            ("opaque.bmp", &["-pix_fmt", "bgra"], "rgb48le"),
            (
                "pal.bmp",
                &[
                    "-vf",
                    "split[a][b];[a]palettegen[p];[b][p]paletteuse",
                    "-pix_fmt",
                    "pal8",
                ],
                "rgb48le",
            ),
            (
                "alpha.tga",
                &[
                    "-vf",
                    "format=rgba,geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='X'",
                    "-pix_fmt",
                    "bgra",
                ],
                "rgba64le",
            ),
        ];
        for (name, args, fmt) in cases {
            let file = dir.join(name);
            let mut a = vec!["-f", "lavfi", "-i", src, "-frames:v", "1"];
            a.extend_from_slice(args);
            make(&ff, &a, &file);
            let work = dir.join(format!("w-{name}"));
            std::fs::create_dir_all(&work).unwrap();
            let kind = Kind::of(&file).unwrap();
            // Strict alpha: by default the PNG chain may recolour fully transparent pixels
            // (invisible), which the exact comparison below would flag.
            let c = Ctx {
                strict_alpha: true,
                ..ctx(t.clone(), false)
            };
            let r = optimize(&c, kind, &file, &work).unwrap();
            assert_eq!(r.new_ext, Some("png"), "{name}: {:?}", r.note);
            let best = r.best.unwrap();
            let raw = |p: &Path| {
                std::process::Command::new(&ff)
                    .args(["-v", "error", "-i"])
                    .arg(p)
                    .args(["-pix_fmt", fmt, "-f", "rawvideo", "-"])
                    .output()
                    .unwrap()
                    .stdout
            };
            assert_eq!(raw(&file), raw(&best), "{name}: pixels changed");
            println!(
                "{name}: {} -> {} {:?}",
                size(&file).unwrap(),
                size(&best).unwrap(),
                r.steps
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
