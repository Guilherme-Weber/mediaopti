//! ZIP-based files (Office, OpenDocument, EPUB, CBZ) and CBR -> CBZ, ported from imageopti's
//! `handle_zip` and `handle_cbr`, and RAR -> 7z (opt-in).
//!
//! Images inside are optimized by the image pipeline; documents (Office, EPUB) stay lossless,
//! comics follow the image setting. The archive is rewritten with every entry in the same
//! order, stored entries stay stored (ODF and EPUB need their `mimetype` entry stored and
//! first), the rest is deflated at level 9. The result is reopened and every entry read back
//! through its CRC, and must match the expected names, order, storage and CRCs. Encrypted and
//! digitally signed files are left alone.

use crate::budget::SlotStep;
use crate::image::{self, Ctx, Kind, Optimized};
use crate::tools::{self, Capture, Progress, RunError};
use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Component, Path};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

/// Images inside an archive bigger than this are copied as they are (read into memory).
const MAX_ENTRY_IMAGE: u64 = 256 * 1024 * 1024;
/// Entries smaller than this aren't worth optimizing.
const MIN_ENTRY_IMAGE: usize = 256;

/// Entries that mark a digitally signed document: rewriting would break the signature.
const SIGNATURE_MARKERS: &[&str] = &[
    "_xmlsignatures/",
    "META-INF/documentsignatures.xml",
    "META-INF/signatures.xml",
];

pub fn optimize(ctx: &Ctx, kind: Kind, src: &Path, work: &Path) -> Result<Optimized, RunError> {
    let r = match kind {
        Kind::Doc | Kind::Cbz => repack(ctx, kind, src, work),
        Kind::Zip => recompress_zip(ctx, src, work),
        Kind::Cbr => cbr(ctx, src, work),
        Kind::Rar => rar_to_7z(ctx, src, work),
        _ => unreachable!("not an archive"),
    };
    r.map_err(|e| match e {
        Error::Run(r) => r,
        Error::Other(m) => RunError::Failed(m),
    })
}

enum Error {
    Run(RunError),
    Other(String),
}

impl From<RunError> for Error {
    fn from(e: RunError) -> Self {
        Self::Run(e)
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Other(e.to_string())
    }
}

impl From<zip::result::ZipError> for Error {
    fn from(e: zip::result::ZipError) -> Self {
        Self::Other(e.to_string())
    }
}

/// Image pipeline settings for the pictures inside: documents never lossy and with strict
/// alpha, comics as set.
fn inner_ctx(ctx: &Ctx, kind: Kind) -> Ctx {
    Ctx {
        lossy: ctx.lossy && matches!(kind, Kind::Cbz | Kind::Cbr),
        // Documents keep every pixel, even fully transparent ones (invisible, but their
        // colours are content: an editor could change the alpha later).
        strict_alpha: ctx.strict_alpha || kind == Kind::Doc,
        lossy_docs: false,
        // Pages run side by side on borrowed slots: one thread each.
        threads: 1,
        ..ctx.sub_job()
    }
}

fn image_kind(name: &str) -> Option<Kind> {
    Kind::of(Path::new(name)).filter(|k| matches!(k, Kind::Png | Kind::Jpg | Kind::Gif))
}

/// A smaller verified version of an image entry, the steps that made it, and its lossy score.
type Better = (Vec<u8>, Vec<String>, Option<f64>);

/// Optimizes one image entry in its own temp folder.
fn optimize_entry(
    ictx: &Ctx,
    kind: Kind,
    data: &[u8],
    work: &Path,
) -> Result<Option<Better>, RunError> {
    if data.len() <= MIN_ENTRY_IMAGE {
        return Ok(None);
    }
    // `image::optimize_embedded` gates big lossy searches internally through `BigLossyGate`.
    Ok(
        image::optimize_embedded(ictx, kind, data, work)?
            .map(|e| (e.bytes, e.steps, e.lossy_score)),
    )
}

/// Pictures read ahead and optimized together: at most this many, or this many bytes.
const BATCH_IMAGES: usize = 32;
const BATCH_BYTES: u64 = 256 * 1024 * 1024;

/// One picture of a batch: its index in the archive, kind and bytes.
type Page = (usize, Kind, Vec<u8>);
/// A picture after optimizing: its index, bytes (smaller or the same), steps, and lossy score.
type Done = (usize, Vec<u8>, Vec<String>, Option<f64>);

/// Optimizes a batch of pictures: on this job's own thread plus the image workers' idle CPU
/// slots (a comic's pages then use the whole CPU near the end of a run). When running one page
/// at a time (no idle slots, or a single page), its tools use every thread (`threads: 0`,
/// memory-checked) like standalone pictures. Returns, per page, its index, bytes (optimized
/// or not), steps, and optional lossy score.
fn optimize_pages(
    ictx: &Ctx,
    pages: Vec<Page>,
    work: &Path,
    progress: Option<&Progress>,
) -> Result<Vec<Done>, RunError> {
    let single_ctx = Ctx {
        threads: 0,
        ..ictx.clone()
    };
    let (results, _) = ictx.budget.parallel_on_slots(
        ictx.slots.as_ref(),
        pages,
        crate::budget::PAGE_COMMIT,
        &ictx.gate,
        progress,
        |(idx, kind, data), single_slot| {
            let page_ctx = if single_slot { &single_ctx } else { ictx };
            let better = optimize_entry(page_ctx, kind, &data, &work.join(format!("z{idx}")))?;
            let (bytes, steps, score) = better.unwrap_or((data, Vec::new(), None));
            Ok(SlotStep::Item((idx, bytes, steps, score)))
        },
    )?;
    Ok(results)
}

fn label(base: &str, n: usize, steps: &BTreeSet<String>) -> String {
    if n == 0 {
        base.to_string()
    } else {
        format!(
            "{base}[{n} img: {}]",
            steps.iter().cloned().collect::<Vec<_>>().join("+")
        )
    }
}

/// What an entry of the new archive must be.
struct Expected {
    name: Vec<u8>,
    crc: u32,
    stored: bool,
    dir: bool,
}

/// Reopens `path` and reads every entry through its CRC check; names, order, storage and
/// CRCs must be as expected.
fn verify(path: &Path, expected: &[Expected]) -> Result<bool, Error> {
    let Ok(mut z) = ZipArchive::new(BufReader::new(File::open(path)?)) else {
        return Ok(false);
    };
    if z.len() != expected.len() {
        return Ok(false);
    }
    for (i, want) in expected.iter().enumerate() {
        let Ok(mut f) = z.by_index(i) else {
            return Ok(false);
        };
        let stored = f.compression() == CompressionMethod::Stored;
        if f.name_raw() != want.name.as_slice()
            || f.crc32() != want.crc
            || stored != want.stored
            || f.is_dir() != want.dir
        {
            return Ok(false);
        }
        // Reading to the end checks the CRC of the decompressed data.
        if io::copy(&mut f, &mut io::sink()).is_err() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Office, OpenDocument, EPUB and CBZ: images optimized, the archive rewritten.
fn repack(ctx: &Ctx, kind: Kind, src: &Path, work: &Path) -> Result<Optimized, Error> {
    let Ok(mut zin) = ZipArchive::new(BufReader::new(File::open(src)?)) else {
        return Ok(Optimized::skipped("not a valid zip"));
    };
    for i in 0..zin.len() {
        let Ok(f) = zin.by_index_raw(i) else {
            return Ok(Optimized::skipped("damaged zip"));
        };
        if f.encrypted() {
            return Ok(Optimized::skipped("encrypted: skipped"));
        }
        if !matches!(
            f.compression(),
            CompressionMethod::Stored | CompressionMethod::Deflated
        ) {
            return Ok(Optimized::skipped(
                "unsupported zip compression (e.g. LZMA/Deflate64): skipped",
            ));
        }
        let Ok(name) = std::str::from_utf8(f.name_raw()) else {
            return Ok(Optimized::skipped(
                "non-UTF-8 file name inside the zip: skipped",
            ));
        };
        if SIGNATURE_MARKERS.iter().any(|m| name.starts_with(m)) {
            return Ok(Optimized::skipped("digitally signed: skipped"));
        }
    }
    let ictx = inner_ctx(ctx, kind);
    ctx.phase("pictures", &[]);
    if let Some(p) = &ctx.progress {
        let pictures = (0..zin.len())
            .filter(|&i| {
                zin.name_for_index(i)
                    .is_some_and(|n| n.as_ref().is_ok_and(|n| image_kind(n).is_some()))
            })
            .count();
        p.set_total(pictures);
    }
    let out = work.join(format!("repack.{}", crate::args::ext_lower(src)));
    let mut zout = ZipWriter::new(BufWriter::new(File::create(&out)?));
    zout.set_raw_comment(zin.comment().into())?;
    let (mut expected, mut n_img, mut steps, mut lossy_score) =
        (Vec::new(), 0, BTreeSet::new(), None);
    let mut start = 0;
    while start < zin.len() {
        // Read a batch of pictures ahead and optimize them together...
        let (mut pages, mut bytes, mut end) = (Vec::new(), 0u64, start);
        while end < zin.len() && pages.len() < BATCH_IMAGES && bytes < BATCH_BYTES {
            let mut f = zin.by_index(end)?;
            let name = f.name().map(std::borrow::Cow::into_owned)?;
            if let Some(k) =
                image_kind(&name).filter(|_| !f.is_dir() && f.size() <= MAX_ENTRY_IMAGE)
            {
                let mut data = Vec::with_capacity(f.size() as usize);
                f.read_to_end(&mut data)?;
                bytes += data.len() as u64;
                pages.push((end, k, data));
            }
            end += 1;
        }
        type DonePage = (Vec<u8>, Vec<String>, Option<f64>);
        let mut done: HashMap<usize, DonePage> =
            optimize_pages(&ictx, pages, work, ctx.progress.as_deref())?
                .into_iter()
                .map(|(i, b, s, sc)| (i, (b, s, sc)))
                .collect();
        // ...then write the entries of the batch in their order.
        for i in start..end {
            let mut f = zin.by_index(i)?;
            let name = f.name().map(std::borrow::Cow::into_owned)?;
            let stored = f.compression() == CompressionMethod::Stored;
            let mut options = f
                .options()
                .into_full_options()
                .with_file_comment(f.comment());
            if !stored {
                options = options
                    .compression_method(CompressionMethod::Deflated)
                    .compression_level(Some(9));
            }
            let mut crc = f.crc32();
            if f.is_dir() {
                zout.add_directory(name, options)?;
            } else if let Some((data, s, sc)) = done.remove(&i) {
                if !s.is_empty() {
                    crc = crc32(&data);
                    n_img += 1;
                    steps.extend(s);
                    lossy_score = image::merge_min_score(lossy_score, sc);
                }
                zout.start_file(name, options)?;
                zout.write_all(&data)?;
            } else {
                zout.start_file(name, options)?;
                io::copy(&mut f, &mut zout)?;
            }
            // `add_directory` always writes a folder stored (it has no data either way).
            expected.push(Expected {
                name: f.name_raw().to_vec(),
                crc,
                stored: stored || f.is_dir(),
                dir: f.is_dir(),
            });
        }
        start = end;
    }
    zout.finish()?.flush()?;
    let smaller = std::fs::metadata(&out)?.len() < std::fs::metadata(src)?.len();
    if !smaller || !verify(&out, &expected)? {
        return Ok(Optimized::nothing());
    }
    Ok(
        Optimized::found(Some(out), vec![label("zip-repack", n_img, &steps)])
            .with_lossy_score(lossy_score),
    )
}

struct ZipEntryExpect {
    name: Vec<u8>,
    crc: u32,
    size: u64,
    dir: bool,
}

/// Plain `.zip` archive: recompressed losslessly at maximum Deflate effort (`ect -9 -zip`).
/// Every entry's raw name, order, uncompressed size and CRC-32 are verified by decompressing
/// the whole result before it can replace the original.
#[expect(
    clippy::disallowed_methods,
    reason = "copies the source into the job's own work folder"
)]
fn recompress_zip(ctx: &Ctx, src: &Path, work: &Path) -> Result<Optimized, Error> {
    let Some(ect) = ctx.tools.get("ect") else {
        return Ok(Optimized::skipped("ect is missing"));
    };
    let Ok(mut zin) = ZipArchive::new(BufReader::new(File::open(src)?)) else {
        return Ok(Optimized::skipped("not a valid zip"));
    };
    if zin.is_empty() {
        return Ok(Optimized::nothing());
    }
    let mut expected = Vec::with_capacity(zin.len());
    for i in 0..zin.len() {
        let Ok(f) = zin.by_index_raw(i) else {
            return Ok(Optimized::skipped("damaged zip"));
        };
        if f.encrypted() {
            return Ok(Optimized::skipped("encrypted: skipped"));
        }
        if !matches!(
            f.compression(),
            CompressionMethod::Stored | CompressionMethod::Deflated
        ) {
            return Ok(Optimized::skipped(
                "unsupported zip compression (e.g. LZMA/Deflate64): skipped",
            ));
        }
        if let Ok(name) = std::str::from_utf8(f.name_raw()) {
            if SIGNATURE_MARKERS.iter().any(|m| name.starts_with(m)) {
                return Ok(Optimized::skipped("digitally signed: skipped"));
            }
        }
        expected.push(ZipEntryExpect {
            name: f.name_raw().to_vec(),
            crc: f.crc32(),
            size: f.size(),
            dir: f.is_dir(),
        });
    }
    drop(zin);

    let out = work.join("repack.zip");
    std::fs::copy(src, &out)?;
    ctx.phase("recompressing zip", &[&out]);
    let mut args = crate::os_args!["-9", "-quiet", "-zip"];
    if ctx.threads == 0 {
        args.push("--mt-deflate".into());
    } else if ctx.threads > 1 {
        args.push(format!("--mt-deflate={}", ctx.threads).into());
    }
    args.push(out.as_os_str().to_os_string());
    let ran = tools::run(ect, args, Some(work), Capture::None, ctx.timeout, &ctx.gate)?;
    if !ran.success {
        return Ok(Optimized::nothing());
    }
    let before = std::fs::metadata(src)?.len();
    let after = std::fs::metadata(&out).map_or(u64::MAX, |m| m.len());
    if after >= before {
        return Ok(Optimized::nothing());
    }
    ctx.phase("verifying", &[&out]);
    if !holds_the_same(&out, &expected)? {
        return Ok(Optimized::nothing());
    }
    Ok(Optimized::found(Some(out), vec!["ect-zip-9".into()]))
}

/// Whether the zip holds exactly the `expected` entries, in order, and each one reads back.
fn holds_the_same(zip: &Path, expected: &[ZipEntryExpect]) -> io::Result<bool> {
    let Ok(mut z) = ZipArchive::new(BufReader::new(File::open(zip)?)) else {
        return Ok(false);
    };
    if z.len() != expected.len() {
        return Ok(false);
    }
    for (i, want) in expected.iter().enumerate() {
        let Ok(mut f) = z.by_index(i) else {
            return Ok(false);
        };
        if f.name_raw() != want.name.as_slice()
            || f.crc32() != want.crc
            || f.size() != want.size
            || f.is_dir() != want.dir
        {
            return Ok(false);
        }
        // Reading checks the data against the CRC.
        if io::copy(&mut f, &mut io::sink()).is_err() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether a CBZ holds the same files as a CBR job's extracted work folder (`work/x`).
pub fn same_as_cbr_work(ctx: &Ctx, work: &Path, cbz: &Path) -> Result<bool, RunError> {
    same_as_folder(ctx, &work.join("x"), cbz, work)
}

/// Whether a CBZ holds the same files as an extracted CBR folder: the same names, each file
/// identical or (pictures) the same picture. A CBZ made earlier from that CBR passes.
pub fn same_as_folder(ctx: &Ctx, dir: &Path, cbz: &Path, work: &Path) -> Result<bool, RunError> {
    let mut on_disk = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        // A file missed here would make a CBZ without it look complete, and the CBR go.
        let Ok(entries) = std::fs::read_dir(&d).and_then(Iterator::collect::<io::Result<Vec<_>>>)
        else {
            return Ok(false);
        };
        for e in entries {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(rel) = p.strip_prefix(dir) {
                on_disk.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let Ok(mut z) = File::open(cbz)
        .map(BufReader::new)
        .map_err(|_| ())
        .and_then(|f| ZipArchive::new(f).map_err(|_| ()))
    else {
        return Ok(false);
    };
    let mut names: Vec<String> = Vec::new();
    for i in 0..z.len() {
        let Ok(f) = z.by_index(i) else {
            return Ok(false);
        };
        if !f.is_dir() {
            names.push(f.name().unwrap_or_default().to_string());
        }
    }
    on_disk.sort();
    let mut sorted = names.clone();
    sorted.sort();
    if on_disk != sorted {
        return Ok(false);
    }
    let cmp = work.join("cmp");
    let _ = std::fs::create_dir_all(&cmp);
    for name in names {
        let Ok(mut f) = z.by_name(&name) else {
            return Ok(false);
        };
        let mut data = Vec::new();
        if f.read_to_end(&mut data).is_err() {
            return Ok(false);
        }
        let orig = dir.join(&name);
        if std::fs::read(&orig).is_ok_and(|o| o == data) {
            continue;
        }
        let Some(kind) = image_kind(&name) else {
            return Ok(false);
        };
        let copy = cmp.join(format!("page.{}", kind.spec().canonical_ext));
        let same = std::fs::write(&copy, &data).is_ok() && image::same_picture(ctx, &orig, &copy)?;
        if !same {
            return Ok(false);
        }
    }
    Ok(true)
}

fn crc32(data: &[u8]) -> u32 {
    crc32fast::hash(data)
}

// ---------------------------------------------------------------- CBR -> CBZ

/// One file listed by `7z l -slt`.
struct RarEntry {
    path: String,
    crc: Option<u32>,
    modified: Option<DateTime>,
}

/// "2019-03-04 12:34:56.1234567" (local time, as 7-Zip lists it).
fn parse_7z_time(s: &str) -> Option<DateTime> {
    let (date, time) = s.split_once(' ')?;
    let d: Vec<u16> = date
        .split('-')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let t: Vec<u8> = time
        .split(['.', ':'])
        .take(3)
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    match (d.as_slice(), t.as_slice()) {
        ([y, mo, da], [h, mi, se]) => {
            DateTime::from_date_and_time((*y).max(1980), *mo as u8, *da as u8, *h, *mi, *se).ok()
        }
        _ => None,
    }
}

/// A relative path with no `..`: anything else could point outside the extraction folder.
fn safe_relative(p: &str) -> bool {
    let path = Path::new(p);
    !p.is_empty() && path.components().all(|c| matches!(c, Component::Normal(_)))
}

/// Parses `7z l -slt -ba -sccUTF-8` stdout into entries, skipping directories and rejecting
/// encrypted, empty, or path-traversal archives.
fn parse_7z_listing(stdout: &str) -> Result<Vec<RarEntry>, &'static str> {
    let text = stdout.replace('\r', "");
    let mut files = Vec::new();
    for block in text.split("\n\n") {
        let d: HashMap<&str, &str> = block.lines().filter_map(|l| l.split_once(" = ")).collect();
        let Some(path) = d.get("Path").filter(|p| !p.is_empty()) else {
            continue;
        };
        if d.get("Encrypted") == Some(&"+") {
            return Err("encrypted: skipped");
        }
        if d.get("Folder") == Some(&"+") || d.get("Attributes").is_some_and(|a| a.contains('D')) {
            continue;
        }
        if !safe_relative(path) {
            return Err("unsafe path inside the archive: skipped");
        }
        files.push(RarEntry {
            path: (*path).to_string(),
            crc: d.get("CRC").and_then(|c| u32::from_str_radix(c, 16).ok()),
            modified: d.get("Modified").and_then(|m| parse_7z_time(m)),
        });
    }
    if files.is_empty() {
        return Err("empty archive (or not one 7-Zip lists)");
    }
    Ok(files)
}

/// CBR (RAR) -> CBZ (ZIP): the same files in the same order, images optimized (as comics:
/// lossy follows the image setting), each extracted file checked against its CRC.
fn cbr(ctx: &Ctx, src: &Path, work: &Path) -> Result<Optimized, Error> {
    let Some(sz) = ctx.tools.get("7z") else {
        return Ok(Optimized::skipped("7-Zip is missing"));
    };
    let listing = tools::run(
        sz,
        crate::os_args!["l", "-slt", "-ba", "-sccUTF-8", src],
        None,
        Capture::Bytes,
        ctx.timeout,
        &ctx.gate,
    )?;
    if !listing.success {
        return Ok(Optimized::skipped("7-Zip cannot read it"));
    }
    let files = match parse_7z_listing(&String::from_utf8_lossy(&listing.stdout)) {
        Ok(f) => f,
        Err(why) => return Ok(Optimized::skipped(why)),
    };
    let xdir = work.join("x");
    let mut out_arg = std::ffi::OsString::from("-o");
    out_arg.push(&xdir);
    ctx.phase("extracting", &[src]);
    if !tools::run(
        sz,
        crate::os_args!["x", "-y", "-sccUTF-8", out_arg, src],
        None,
        Capture::None,
        ctx.timeout,
        &ctx.gate,
    )?
    .success
    {
        return Ok(Optimized::skipped("7-Zip could not extract it"));
    }
    let ictx = inner_ctx(ctx, Kind::Cbr);
    ctx.phase("pictures", &[]);
    if let Some(p) = &ctx.progress {
        p.set_total(
            files
                .iter()
                .filter(|e| image_kind(&e.path).is_some())
                .count(),
        );
    }
    let out = work.join("out.cbz");
    let mut zout = ZipWriter::new(BufWriter::new(File::create(&out)?));
    let (mut expected, mut n_img, mut steps, mut lossy_score) =
        (Vec::new(), 0, BTreeSet::new(), None);
    let mut i = 0;
    while i < files.len() {
        // Read files (each checked against its CRC) until a batch of pictures is ready...
        let (mut batch, mut bytes, mut pictures) = (Vec::new(), 0u64, 0);
        while i < files.len() && pictures < BATCH_IMAGES && bytes < BATCH_BYTES {
            let e = &files[i];
            let data = std::fs::read(xdir.join(&e.path))?;
            if e.crc.is_some_and(|c| c != crc32(&data)) {
                return Ok(Optimized::skipped(&format!(
                    "an extracted file does not match its CRC: {}",
                    e.path
                )));
            }
            pictures += usize::from(image_kind(&e.path).is_some());
            bytes += data.len() as u64;
            batch.push((i, data));
            i += 1;
        }
        // ...optimize its pictures together, then write the files in their order.
        let (pages, others): (Vec<_>, Vec<_>) = batch
            .into_iter()
            .partition(|(j, _)| image_kind(&files[*j].path).is_some());
        let pages = pages
            .into_iter()
            .filter_map(|(j, d)| Some((j, image_kind(&files[j].path)?, d)))
            .collect();
        let mut ready = optimize_pages(&ictx, pages, work, ctx.progress.as_deref())?;
        ready.extend(others.into_iter().map(|(j, d)| (j, d, Vec::new(), None)));
        ready.sort_by_key(|r| r.0);
        for (j, data, s, sc) in ready {
            let e = &files[j];
            let name = e.path.replace('\\', "/");
            let kind = image_kind(&name);
            if !s.is_empty() {
                n_img += 1;
                steps.extend(s);
                lossy_score = image::merge_min_score(lossy_score, sc);
            }
            write_cbz_entry(&mut zout, e, &name, kind.is_some(), &data)?;
            let stored = kind.is_some() || name.to_ascii_lowercase().ends_with(".webp");
            expected.push(Expected {
                name: name.into_bytes(),
                crc: crc32(&data),
                stored,
                dir: false,
            });
        }
    }
    zout.finish()?.flush()?;
    if !verify(&out, &expected)? {
        return Ok(Optimized::skipped("the CBZ did not verify: kept"));
    }
    let step = label("to-cbz", n_img, &steps);
    Ok(Optimized {
        new_ext: Some("cbz"),
        ..Optimized::found(Some(out), vec![step]).with_lossy_score(lossy_score)
    })
}

/// Adds one file of a CBR to the new CBZ.
fn write_cbz_entry(
    zout: &mut ZipWriter<BufWriter<File>>,
    e: &RarEntry,
    name: &str,
    picture: bool,
    data: &[u8],
) -> Result<(), Error> {
    {
        // Already-compressed pictures are stored; everything else deflated.
        let stored = picture || name.to_ascii_lowercase().ends_with(".webp");
        let options = SimpleFileOptions::default()
            .compression_method(if stored {
                CompressionMethod::Stored
            } else {
                CompressionMethod::Deflated
            })
            .compression_level((!stored).then_some(9))
            .last_modified_time(e.modified.unwrap_or_else(DateTime::default_for_write))
            .large_file(data.len() as u64 >= u64::from(u32::MAX));
        zout.start_file(name, options)?;
        zout.write_all(data)?;
    }
    Ok(())
}

// ---------------------------------------------------------------- RAR -> 7z

/// One file of an archive as `7z l -slt` lists it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ListedFile {
    /// Relative path with `/` separators.
    path: String,
    size: u64,
    crc: Option<u32>,
}

/// An archive's listing: its own properties (the block before the `----------` line) and
/// its files and folders.
#[derive(Debug, Default)]
struct Listing {
    props: HashMap<String, String>,
    files: Vec<ListedFile>,
    folders: BTreeSet<String>,
    /// Why the archive can't be converted as it is, found in its entries.
    refusal: Option<&'static str>,
}

/// Parses `7z l -slt -sccUTF-8` stdout (with its headers, not `-ba`). Entries that would
/// leave the extraction folder are refused; links, NTFS streams, encrypted or commented
/// entries are noted in `refusal`.
fn parse_archive_listing(stdout: &str) -> Result<Listing, &'static str> {
    let text = stdout.replace('\r', "");
    let (head, body) = text
        .split_once("\n----------\n")
        .ok_or("no listing (not an archive 7-Zip reads)")?;
    let block = |b: &str| -> HashMap<String, String> {
        b.lines()
            .filter_map(|l| {
                l.split_once(" = ")
                    .or_else(|| l.strip_suffix(" =").map(|k| (k, "")))
            })
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    let mut listing = Listing {
        // The archive's own block is the last one before the separator ("--" starts it).
        props: block(head.rsplit("\n--\n").next().unwrap_or(head)),
        ..Listing::default()
    };
    for b in body.split("\n\n") {
        let d = block(b);
        let Some(path) = d.get("Path").filter(|p| !p.is_empty()) else {
            continue;
        };
        if path.contains(':') {
            listing.refusal.get_or_insert("NTFS streams inside");
            continue;
        }
        if !safe_relative(path) {
            return Err("unsafe path inside the archive: skipped");
        }
        let path = path.replace('\\', "/");
        let attrs = d.get("Attributes").map_or("", String::as_str);
        let is_link = ["Link", "Hard Link", "Symbolic Link"]
            .iter()
            .any(|k| d.get(*k).is_some_and(|v| !v.is_empty()))
            || attrs.split_whitespace().any(|t| {
                (t.len() == 10 && t.starts_with('l')) || (!t.starts_with('-') && t.contains('L'))
            });
        if d.get("Encrypted").map(String::as_str) == Some("+") {
            listing.refusal.get_or_insert("encrypted");
        } else if d.get("Commented").map(String::as_str) == Some("+") {
            listing.refusal.get_or_insert("a file inside has a comment");
        } else if is_link {
            listing.refusal.get_or_insert("links inside");
        }
        let folder = d.get("Folder").map(String::as_str) == Some("+")
            || attrs
                .split_whitespace()
                .next()
                .is_some_and(|t| !t.starts_with('-') && t.contains('D'));
        if folder {
            listing.folders.insert(path);
        } else {
            listing.files.push(ListedFile {
                path,
                size: d.get("Size").and_then(|v| v.parse().ok()).unwrap_or(0),
                crc: d.get("CRC").and_then(|c| u32::from_str_radix(c, 16).ok()),
            });
        }
    }
    if listing.files.is_empty() {
        return Err("empty archive (or not one 7-Zip lists)");
    }
    listing.files.sort();
    Ok(listing)
}

impl Listing {
    /// Why a RAR can't become a 7z without losing something, or `None`.
    fn rar_refusal(&self) -> Option<&'static str> {
        let prop = |k: &str| self.props.get(k).map_or("", String::as_str);
        let characteristics = prop("Characteristics");
        let has = |flag: &str| characteristics.split_whitespace().any(|f| f == flag);
        if prop("Multivolume") == "+" || has("Volume") {
            Some("multi-volume RAR: skipped")
        } else if has("Recovery") {
            Some("has a recovery record (a 7z has none): skipped")
        } else if has("Lock") {
            Some("locked RAR: skipped")
        } else if has("Authenticity") {
            Some("RAR with an authenticity record: skipped")
        } else if has("Comment") || !prop("Comment").is_empty() {
            Some("RAR with a comment (a 7z has none): skipped")
        } else if prop("Encrypted") == "+" {
            Some("encrypted: skipped")
        } else if let Some(why) = self.refusal {
            Some(match why {
                "encrypted" => "encrypted: skipped",
                "NTFS streams inside" => "NTFS streams inside: skipped",
                "a file inside has a comment" => "a file inside has a comment: skipped",
                _ => "links inside: skipped",
            })
        } else {
            None
        }
    }

    fn unpacked_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

/// Lists an archive with 7-Zip: `Ok(Err(why))` when it can't be listed.
fn list_archive(
    ctx: &Ctx,
    sz: &Path,
    archive: &Path,
) -> Result<Result<Listing, &'static str>, RunError> {
    let listing = tools::run(
        sz,
        crate::os_args!["l", "-slt", "-sccUTF-8", archive],
        None,
        Capture::Bytes,
        ctx.timeout,
        &ctx.gate,
    )?;
    if !listing.success {
        return Ok(Err("7-Zip cannot read it"));
    }
    Ok(parse_archive_listing(&String::from_utf8_lossy(
        &listing.stdout,
    )))
}

/// CRC-32 and size of a file, streamed.
fn crc_of_file(path: &Path) -> io::Result<(u32, u64)> {
    let mut f = BufReader::with_capacity(1 << 20, File::open(path)?);
    let (mut hasher, mut size, mut buf) = (crc32fast::Hasher::new(), 0u64, vec![0u8; 1 << 20]);
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    Ok((hasher.finalize(), size))
}

/// Free space a conversion needs beyond the unpacked files: the new archive and a margin.
const RAR_SPACE_MARGIN: u64 = 512 * 1024 * 1024;

/// RAR -> 7z (LZMA2, maximum effort, solid): the same files, folders, names and dates. The
/// RAR is unpacked by 7-Zip (which checks each file's CRC or BLAKE2), each unpacked file is
/// read back against the RAR's listing, the 7z is made from them, tested, and its listing
/// must hold the same files with the same sizes and CRCs. RARs with something a 7z can't
/// carry (recovery record, comments, links, NTFS streams, several volumes) or encrypted
/// ones are left alone.
fn rar_to_7z(ctx: &Ctx, src: &Path, work: &Path) -> Result<Optimized, Error> {
    let Some(sz) = ctx.tools.get("7z") else {
        return Ok(Optimized::skipped("7-Zip is missing"));
    };
    let rar = match list_archive(ctx, sz, src)? {
        Ok(l) => l,
        Err(why) => return Ok(Optimized::skipped(why)),
    };
    if let Some(why) = rar.rar_refusal() {
        return Ok(Optimized::skipped(why));
    }
    let needed = rar
        .unpacked_bytes()
        .saturating_add(std::fs::metadata(src)?.len())
        .saturating_add(RAR_SPACE_MARGIN);
    if crate::system::free_space(work).is_some_and(|free| free < needed) {
        return Ok(Optimized::skipped("not enough free space to unpack it"));
    }
    let xdir = work.join("x");
    std::fs::create_dir_all(&xdir)?;
    let mut out_arg = std::ffi::OsString::from("-o");
    out_arg.push(&xdir);
    ctx.phase("extracting", &[src]);
    if !tools::run(
        sz,
        crate::os_args!["x", "-y", "-sccUTF-8", out_arg, src],
        None,
        Capture::None,
        ctx.timeout,
        &ctx.gate,
    )?
    .success
    {
        return Ok(Optimized::skipped("7-Zip could not extract it"));
    }
    let mut unpacked = Vec::with_capacity(rar.files.len());
    for f in &rar.files {
        let Ok((crc, size)) = crc_of_file(&xdir.join(&f.path)) else {
            return Ok(Optimized::skipped(&format!(
                "a file was not extracted: {}",
                f.path
            )));
        };
        if size != f.size || f.crc.is_some_and(|c| c != crc) {
            return Ok(Optimized::skipped(&format!(
                "an extracted file does not match the RAR's listing: {}",
                f.path
            )));
        }
        unpacked.push(ListedFile {
            path: f.path.clone(),
            size,
            crc: Some(crc),
        });
    }
    let out = std::path::absolute(work.join("out.7z"))?;
    ctx.phase("compressing", &[]);
    // Run inside the unpacked folder so the 7z holds the RAR's own relative paths. Two
    // threads: LZMA2 at -mx9 takes about 700 MB with two, and more with each pair.
    let packed = tools::run(
        sz,
        crate::os_args![
            "a",
            "-t7z",
            "-mx=9",
            "-m0=lzma2",
            "-ms=on",
            "-mmt=2",
            "-mtm=on",
            "-mtc=on",
            "-mta=on",
            "-sccUTF-8",
            &out,
            "*"
        ],
        Some(&xdir),
        Capture::None,
        ctx.timeout,
        &ctx.gate,
    )?;
    if !packed.success {
        return Ok(Optimized::skipped("7-Zip could not make the 7z"));
    }
    ctx.phase("verifying", &[]);
    let tested = tools::run(
        sz,
        crate::os_args!["t", "-sccUTF-8", &out],
        None,
        Capture::None,
        ctx.timeout,
        &ctx.gate,
    )?;
    let new = match list_archive(ctx, sz, &out)? {
        Ok(l) if tested.success => l,
        _ => return Ok(Optimized::skipped("the 7z did not verify: kept")),
    };
    if new.files != unpacked || !rar.folders.is_subset(&new.folders) {
        return Ok(Optimized::skipped("the 7z did not verify: kept"));
    }
    Ok(Optimized {
        new_ext: Some("7z"),
        ..Optimized::found(Some(out), vec!["to-7z".into()])
    })
}

/// Whether `existing` (a 7z next to the RAR `src`) holds the same files, sizes and CRCs:
/// then one of the two may go.
pub fn same_archive_files(ctx: &Ctx, src: &Path, existing: &Path) -> Result<bool, RunError> {
    let Some(sz) = ctx.tools.get("7z") else {
        return Ok(false);
    };
    let (Ok(a), Ok(b)) = (
        list_archive(ctx, sz, src)?,
        list_archive(ctx, sz, existing)?,
    ) else {
        return Ok(false);
    };
    let complete = |l: &Listing| l.files.iter().all(|f| f.crc.is_some());
    Ok(complete(&a) && a.files == b.files && a.folders.is_subset(&b.folders))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::Tools;

    fn ctx() -> Option<Ctx> {
        let ffmpeg = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("bin")
            .join("ffmpeg.exe");
        let t = Tools::discover(ffmpeg.clone(), &std::env::temp_dir());
        (ffmpeg.exists() && ["oxipng", "7z"].iter().all(|n| t.has(n)))
            .then(|| image::test_ctx(t, true))
    }

    fn png_bytes(c: &Ctx, dir: &Path) -> Vec<u8> {
        let p = dir.join("pic.png");
        let ok = std::process::Command::new(&c.tools.ffmpeg)
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "mandelbrot=s=320x240,trim=end_frame=1",
                "-frames:v",
                "1",
                "-compression_level",
                "0",
            ])
            .arg(&p)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        std::fs::read(p).unwrap()
    }

    fn entries(p: &Path) -> Vec<(String, bool, u32)> {
        let mut z = ZipArchive::new(File::open(p).unwrap()).unwrap();
        (0..z.len())
            .map(|i| {
                let f = z.by_index(i).unwrap();
                (
                    f.name().unwrap().into_owned(),
                    f.compression() == CompressionMethod::Stored,
                    f.crc32(),
                )
            })
            .collect()
    }

    /// A CBR goes as a duplicate only when the CBZ beside it holds all of its files.
    #[test]
    fn a_cbz_is_the_same_comic_only_with_every_file() {
        let Some(c) = ctx() else {
            skip_test!("tools not found");
            return;
        };
        let dir = std::env::temp_dir().join(format!("mo-samecbz-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let work = dir.join("work");
        let extracted = work.join("x");
        std::fs::create_dir_all(extracted.join("ch 2")).unwrap();
        std::fs::write(extracted.join("info.txt"), b"first").unwrap();
        std::fs::write(extracted.join("ch 2/notes.txt"), b"second").unwrap();
        let cbz = |name: &str, files: &[(&str, &[u8])]| {
            let path = dir.join(name);
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            for (entry, data) in files {
                z.start_file(*entry, SimpleFileOptions::default()).unwrap();
                z.write_all(data).unwrap();
            }
            z.finish().unwrap();
            path
        };
        let (first, second) = (
            ("info.txt", &b"first"[..]),
            ("ch 2/notes.txt", &b"second"[..]),
        );
        let same = |cbz: &Path| same_as_cbr_work(&c, &work, cbz).unwrap();
        assert!(same(&cbz("whole.cbz", &[second, first])));
        assert!(!same(&cbz("short.cbz", &[first])));
        assert!(!same(&cbz("more.cbz", &[first, second, ("x.txt", b"")])));
        assert!(!same(&cbz(
            "other.cbz",
            &[first, ("ch 2/notes.txt", b"other!")]
        )));
        // An extracted folder that can't be listed holds nothing to compare with.
        let empty = cbz("empty.cbz", &[]);
        assert!(!same_as_cbr_work(&c, &dir.join("gone"), &empty).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A rewritten archive is accepted only with exactly what it should hold.
    #[test]
    fn verify_notices_any_difference() {
        let dir = std::env::temp_dir().join(format!("mo-zipverify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.zip");
        let mut z = ZipWriter::new(File::create(&path).unwrap());
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        z.start_file("a.txt", stored).unwrap();
        z.write_all(b"the content").unwrap();
        z.finish().unwrap();
        let expected = |name: &[u8], data: &[u8], stored, dir| {
            [Expected {
                name: name.into(),
                crc: crc32(data),
                stored,
                dir,
            }]
        };
        let same = |e: &[Expected]| verify(&path, e).ok().unwrap();
        assert!(same(&expected(b"a.txt", b"the content", true, false)));
        assert!(!same(&expected(b"b.txt", b"the content", true, false)));
        assert!(!same(&expected(b"a.txt", b"other content", true, false)));
        assert!(!same(&expected(b"a.txt", b"the content", false, false)));
        assert!(!same(&expected(b"a.txt", b"the content", true, true)));
        assert!(!same(&[]));
        // The directory still says the right CRC; the data no longer has it.
        let mut bytes = std::fs::read(&path).unwrap();
        let at = bytes.windows(11).position(|w| w == b"the content").unwrap();
        bytes[at] ^= 1;
        std::fs::write(&path, bytes).unwrap();
        assert!(!same(&expected(b"a.txt", b"the content", true, false)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The same for a ZIP recompressed as a whole: other content of the same size, another
    /// name or an entry less is noticed, and so is damaged data.
    #[test]
    fn a_recompressed_zip_must_hold_the_same() {
        let dir = std::env::temp_dir().join(format!("mo-ziprecomp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.zip");
        let write = |name: &str, data: &[u8]| {
            let mut z = ZipWriter::new(File::create(&path).unwrap());
            let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            z.start_file(name, stored).unwrap();
            z.write_all(data).unwrap();
            z.finish().unwrap();
        };
        let expected = [ZipEntryExpect {
            name: b"a.txt".to_vec(),
            crc: crc32(b"the content"),
            size: 11,
            dir: false,
        }];
        let same = || holds_the_same(&path, &expected).unwrap();
        write("a.txt", b"the content");
        assert!(same());
        assert!(!holds_the_same(&path, &[]).unwrap());
        let mut bytes = std::fs::read(&path).unwrap();
        let at = bytes.windows(11).position(|w| w == b"the content").unwrap();
        bytes[at] ^= 1;
        std::fs::write(&path, bytes).unwrap();
        assert!(!same());
        write("a.txt", b"THE CONTENT");
        assert!(!same());
        write("b.txt", b"the content");
        assert!(!same());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An ODF-like document and a comic: same entries in the same order, `mimetype` still
    /// stored and first, text untouched, the picture smaller (lossless in the document).
    #[test]
    fn documents_and_comics_repack() {
        let Some(c) = ctx() else {
            skip_test!("tools not found");
            return;
        };
        let dir = std::env::temp_dir().join(format!("mo-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pic = png_bytes(&c, &dir);
        let text = "<doc>".repeat(2000);
        for (name, kind) in [("doc.odt", Kind::Doc), ("comic.cbz", Kind::Cbz)] {
            let src = dir.join(name);
            let mut z = ZipWriter::new(File::create(&src).unwrap());
            let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            let fast = SimpleFileOptions::default().compression_level(Some(1));
            z.start_file("mimetype", stored).unwrap();
            z.write_all(b"application/vnd.oasis.opendocument.text")
                .unwrap();
            z.start_file("content.xml", fast).unwrap();
            z.write_all(text.as_bytes()).unwrap();
            z.add_directory("Pictures/", fast).unwrap();
            z.start_file("Pictures/a.png", stored).unwrap();
            z.write_all(&pic).unwrap();
            z.finish().unwrap();

            let work = dir.join(format!("w-{name}"));
            std::fs::create_dir_all(&work).unwrap();
            let r = optimize(&c, kind, &src, &work).unwrap();
            let best = r
                .best
                .unwrap_or_else(|| panic!("{name}: no gain {:?}", r.note));
            println!(
                "{name}: {} -> {} {:?}",
                std::fs::metadata(&src).unwrap().len(),
                std::fs::metadata(&best).unwrap().len(),
                r.steps
            );
            let (a, b) = (entries(&src), entries(&best));
            assert_eq!(
                a.iter().map(|e| (&e.0, e.1)).collect::<Vec<_>>(),
                b.iter().map(|e| (&e.0, e.1)).collect::<Vec<_>>(),
                "{name}: layout changed"
            );
            assert_eq!(a[1].2, b[1].2, "{name}: text changed");
            assert_ne!(a[3].2, b[3].2, "{name}: picture not optimized");
            if kind == Kind::Doc {
                assert!(
                    !r.steps[0].contains('='),
                    "documents must stay lossless: {:?}",
                    r.steps
                );
            }
        }

        // An encrypted zip is left alone.
        let enc = dir.join("secret.cbz");
        let sz = c.tools.get("7z").unwrap();
        let ok = std::process::Command::new(sz)
            .arg("a")
            .arg("-tzip")
            .arg("-pxyz")
            .arg(&enc)
            .arg(dir.join("pic.png"))
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok);
        let r = optimize(&c, Kind::Cbz, &enc, &dir).unwrap();
        assert!(
            r.best.is_none() && r.note.as_deref().is_some_and(|n| n.contains("encrypted")),
            "{:?}",
            r.note
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Java's ZipOutputStream and Python's zipfile write folder entries deflated; the zip
    /// crate writes them stored. The check wanted the original method, so every such EPUB,
    /// CBZ or Office file had its repack thrown away.
    #[test]
    fn deflated_folder_entries_do_not_spoil_the_repack() {
        let Some(c) = ctx() else {
            skip_test!("tools not found");
            return;
        };
        let dir = std::env::temp_dir().join(format!("mo-zip-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pic = png_bytes(&c, &dir);
        let src = dir.join("book.cbz");
        let mut z = ZipWriter::new(File::create(&src).unwrap());
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        z.start_file("pages/", deflated).unwrap(); // a folder, written as Java does
        z.start_file(
            "pages/01.png",
            SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
        )
        .unwrap();
        z.write_all(&pic).unwrap();
        z.finish().unwrap();
        assert!(
            !entries(&src)[0].1,
            "the folder entry is deflated in the original"
        );
        let work = dir.join("w");
        std::fs::create_dir_all(&work).unwrap();
        let r = optimize(&c, Kind::Cbz, &src, &work).unwrap();
        assert!(r.best.is_some(), "repack thrown away: {:?}", r.note);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A comic with more pages than a batch, on borrowed CPU slots: every page optimized,
    /// the entries in their order, and the borrowed slots given back.
    #[test]
    fn comic_pages_run_in_parallel() {
        let Some(mut c) = ctx() else {
            skip_test!("tools not found");
            return;
        };
        c.lossy = false;
        let slots = crate::budget::Slots::new(4);
        assert!(slots.acquire(&c.gate), "the job's own slot");
        c.slots = Some(slots.clone());
        let progress = std::sync::Arc::new(Progress::default());
        c.progress = Some(progress.clone());
        let dir = std::env::temp_dir().join(format!("mo-comic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pic = png_bytes(&c, &dir);
        let src = dir.join("comic.cbz");
        let mut z = ZipWriter::new(File::create(&src).unwrap());
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let pages = BATCH_IMAGES + 5;
        for n in 0..pages {
            z.start_file(format!("p{n:03}.png"), stored).unwrap();
            z.write_all(&pic).unwrap();
            z.start_file(format!("p{n:03}.txt"), stored).unwrap();
            z.write_all(n.to_string().as_bytes()).unwrap();
        }
        z.finish().unwrap();
        let work = dir.join("w");
        std::fs::create_dir_all(&work).unwrap();
        let r = optimize(&c, Kind::Cbz, &src, &work).unwrap();
        let best = r.best.expect("smaller");
        let (a, b) = (entries(&src), entries(&best));
        assert_eq!(
            a.iter().map(|e| &e.0).collect::<Vec<_>>(),
            b.iter().map(|e| &e.0).collect::<Vec<_>>(),
            "order kept"
        );
        for (x, y) in a.iter().zip(&b) {
            if x.0.ends_with(".png") {
                assert_ne!(x.2, y.2, "{} not optimized", x.0);
            } else {
                assert_eq!(x.2, y.2, "{} changed", x.0);
            }
        }
        assert!(
            r.steps[0].contains(&format!("[{pages} img")),
            "{:?}",
            r.steps
        );
        assert_eq!(slots.borrow_idle(10), 3, "borrowed slots returned");
        assert_eq!(progress.get(), Some((pages, pages)), "every page counted");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A zip with non-UTF-8 entry names is skipped cleanly (never reported as broken/failed).
    #[test]
    fn non_utf8_zip_is_skipped_not_broken() {
        let Some(c) = ctx() else {
            skip_test!("tools not found");
            return;
        };
        let dir = std::env::temp_dir().join(format!("mo-nonutf8-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("legacy.cbz");
        {
            let mut z = ZipWriter::new(File::create(&src).unwrap());
            z.start_file(
                "page01.txt",
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )
            .unwrap();
            z.write_all(b"hello").unwrap();
            z.finish().unwrap();
        }
        // Replace the ASCII filename bytes "page01.txt" with invalid UTF-8 in both local and central headers.
        let mut raw = std::fs::read(&src).unwrap();
        let needle = b"page01.txt";
        let repl = b"p\xffge01.txt";
        for i in 0..=raw.len().saturating_sub(needle.len()) {
            if &raw[i..i + needle.len()] == needle {
                raw[i..i + needle.len()].copy_from_slice(repl);
            }
        }
        std::fs::write(&src, raw).unwrap();
        let work = dir.join("w");
        std::fs::create_dir_all(&work).unwrap();
        let r = optimize(&c, Kind::Cbz, &src, &work).unwrap();
        assert!(
            r.best.is_none() && r.note.as_deref().is_some_and(|n| n.contains("non-UTF-8")),
            "{:?}",
            r.note
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Plain `.zip` archives are recompressed losslessly at max effort (`ect -9`) with every
    /// entry verified through its CRC.
    #[test]
    fn plain_zip_recompresses_at_max_effort_losslessly() {
        let Some(c) = ctx().filter(|c| c.tools.has("ect")) else {
            skip_test!("ect not found");
            return;
        };
        let dir = std::env::temp_dir().join(format!("mo-zipmax-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("pack.zip");
        let payload = "mediaopti zip maximum recompression test line\n".repeat(4000);
        {
            let mut z = ZipWriter::new(File::create(&src).unwrap());
            z.start_file(
                "notes.txt",
                SimpleFileOptions::default()
                    .compression_method(CompressionMethod::Deflated)
                    .compression_level(Some(1)),
            )
            .unwrap();
            z.write_all(payload.as_bytes()).unwrap();
            z.finish().unwrap();
        }
        let before = std::fs::metadata(&src).unwrap().len();
        let work = dir.join("w");
        std::fs::create_dir_all(&work).unwrap();
        let r = optimize(&c, Kind::Zip, &src, &work).unwrap();
        let best = r.best.expect("recompressed smaller");
        assert!(std::fs::metadata(&best).unwrap().len() < before);
        assert_eq!(r.steps, ["ect-zip-9"]);
        let mut z = ZipArchive::new(File::open(&best).unwrap()).unwrap();
        let mut got = String::new();
        z.by_name("notes.txt")
            .unwrap()
            .read_to_string(&mut got)
            .unwrap();
        assert_eq!(got, payload);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `7z l -slt` output: the archive's block, then one block per entry.
    fn listing(archive: &str, entries: &[&str]) -> String {
        format!(
            "7-Zip 25.01\n\nScanning the drive for archives:\n1 file\n\nListing archive: a.rar\n\n--\nPath = a.rar\nType = Rar5\n{archive}\n----------\n{}\n",
            entries.join("\n\n")
        )
    }

    #[test]
    fn rar_listings_say_what_a_7z_could_not_keep() {
        let file = "Path = a.txt\nFolder = -\nSize = 5\nAttributes = A\nCRC = 7D931721";
        let ok = parse_archive_listing(&listing(
            "Multivolume = -",
            &[file, "Path = dir\nFolder = +\nAttributes = D"],
        ))
        .unwrap();
        assert_eq!(ok.rar_refusal(), None);
        assert_eq!(ok.unpacked_bytes(), 5);
        assert_eq!(
            ok.files,
            vec![ListedFile {
                path: "a.txt".into(),
                size: 5,
                crc: Some(0x7D93_1721)
            }]
        );
        assert!(ok.folders.contains("dir"));
        let refusal = |archive: &str, entry: &str| {
            parse_archive_listing(&listing(archive, &[file, entry]))
                .unwrap()
                .rar_refusal()
        };
        let plain = "Path = b.txt\nSize = 1";
        for (archive, entry, why) in [
            ("Multivolume = +", plain, "multi-volume"),
            (
                "Characteristics = Volume NewVolName FirstVolume",
                plain,
                "multi-volume",
            ),
            (
                "Characteristics = Locator Recovery",
                plain,
                "recovery record",
            ),
            ("Characteristics = Lock", plain, "locked"),
            ("Characteristics = Comment", plain, "comment"),
            ("Comment = hello", plain, "comment"),
            ("", "Path = b.txt\nEncrypted = +", "encrypted"),
            ("", "Path = b.txt\nCommented = +", "comment"),
            ("", "Path = b.txt\nAttributes =  lrwxrwxrwx", "links"),
            ("", "Path = b.txt\nSymbolic Link = a.txt", "links"),
            ("", "Path = b.txt\nHard Link = a.txt", "links"),
            (
                "",
                "Path = b.txt:Zone.Identifier\nSize = 26",
                "NTFS streams",
            ),
        ] {
            let got = refusal(archive, entry);
            assert!(
                got.is_some_and(|g| g.contains(why)),
                "{archive:?} / {entry:?}: {got:?}"
            );
        }
        assert!(parse_archive_listing(&listing("", &["Path = ../evil.txt\nSize = 1"])).is_err());
        assert!(parse_archive_listing(&listing("", &["Path = dir\nFolder = +"])).is_err());
        assert!(parse_archive_listing("not a listing").is_err());
    }

    #[test]
    fn fuzz_archive_listing() {
        let seed = listing(
            "Characteristics = Locator",
            &[
                "Path = a.txt\nSize = 5\nCRC = 7D931721",
                "Path = d\nFolder = +",
            ],
        );
        crate::fuzz::run_text("archive_listing", &[&seed], 2048, |t| {
            if let Ok(l) = parse_archive_listing(t) {
                assert!(!l.files.is_empty());
                assert!(l.files.iter().all(|f| safe_relative(&f.path)));
                let _ = l.rar_refusal();
                let _ = l.unpacked_bytes();
            }
        });
    }

    /// Small RARs from libarchive's test suite (BSD-2-Clause, see tests/fixtures/rar/README.md).
    const RAR_WINDOWS: &[u8] = include_bytes!("../tests/fixtures/rar/windows.rar");
    const RAR_BLAKE2: &[u8] = include_bytes!("../tests/fixtures/rar/rar5-blake2.rar");
    const RAR_HARDLINK: &[u8] = include_bytes!("../tests/fixtures/rar/rar5-hardlink.rar");

    #[test]
    fn rar_becomes_a_7z_with_the_same_files() {
        let Some(c) = ctx() else {
            skip_test!("tools not found");
            return;
        };
        let dir = std::env::temp_dir().join(format!("mo-rar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sz = c.tools.get("7z").unwrap().to_path_buf();
        for (name, bytes) in [("windows.rar", RAR_WINDOWS), ("blake2.rar", RAR_BLAKE2)] {
            let src = dir.join(name);
            std::fs::write(&src, bytes).unwrap();
            let work = dir.join(format!("w-{name}"));
            std::fs::create_dir_all(&work).unwrap();
            let r = optimize(&c, Kind::Rar, &src, &work).unwrap();
            let out = r.best.unwrap_or_else(|| panic!("{name}: {:?}", r.note));
            assert_eq!(r.new_ext, Some("7z"));
            assert_eq!(r.steps, vec!["to-7z".to_string()]);
            let (Ok(a), Ok(b)) = (
                list_archive(&c, &sz, &src).unwrap(),
                list_archive(&c, &sz, &out).unwrap(),
            ) else {
                panic!("{name}: not listed");
            };
            assert_eq!(a.files.len(), b.files.len(), "{name}");
            for (x, y) in a.files.iter().zip(&b.files) {
                assert_eq!((&x.path, x.size), (&y.path, y.size), "{name}");
                assert!(x.crc.is_none() || x.crc == y.crc, "{name}: {x:?} {y:?}");
            }
            assert!(a.folders.is_subset(&b.folders), "{name}: folders lost");
            println!(
                "{name}: {} -> {} bytes",
                bytes.len(),
                std::fs::metadata(&out).unwrap().len()
            );
            if name == "windows.rar" {
                assert!(b.folders.contains("testemptydir"), "empty folder kept");
                assert!(
                    std::fs::metadata(&out).unwrap().len() < bytes.len() as u64,
                    "this one is smaller as a 7z"
                );
                // A 7z already holding the same files counts as the same content.
                assert!(same_archive_files(&c, &src, &out).unwrap());
            }
        }
        // Links inside: left alone.
        let src = dir.join("hardlink.rar");
        std::fs::write(&src, RAR_HARDLINK).unwrap();
        let r = optimize(&c, Kind::Rar, &src, &dir).unwrap();
        assert!(
            r.best.is_none() && r.note.as_deref().is_some_and(|n| n.contains("links")),
            "{:?}",
            r.note
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_7z_listing_parses_entries_and_rejects_encrypted_and_traversal() {
        let listing = "Path = ch1\r\nFolder = +\r\n\r\nPath = ch1\\p01.jpg\r\nCRC = 01A2B3C4\r\nModified = 2024-05-01 10:20:30\r\n\r\n";
        let entries = parse_7z_listing(listing).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, r"ch1\p01.jpg");
        assert_eq!(entries[0].crc, Some(0x01A2_B3C4));
        assert!(entries[0].modified.is_some());

        assert_eq!(
            parse_7z_listing("").err(),
            Some("empty archive (or not one 7-Zip lists)")
        );
        assert_eq!(
            parse_7z_listing("Path = secret.jpg\nEncrypted = +\n").err(),
            Some("encrypted: skipped")
        );
        assert_eq!(
            parse_7z_listing("Path = ../evil.jpg\n").err(),
            Some("unsafe path inside the archive: skipped")
        );
    }

    /// 7-Zip's listing of a CBR: no panic, and an entry it accepts never leaves the folder.
    #[test]
    fn fuzz_7z_listing() {
        let listing = "Path = ch1\r\nFolder = +\r\n\r\nPath = ch1\\p01.jpg\r\nCRC = 01A2B3C4\r\nModified = 2024-05-01 10:20:30\r\n\r\nPath = p02.png\r\nAttributes = A\r\n";
        crate::fuzz::run_text("7z_listing", &[listing], 2048, |t| {
            if let Ok(entries) = parse_7z_listing(t) {
                for e in entries {
                    assert!(safe_relative(&e.path), "{}", e.path);
                    assert!(!Path::new(&e.path).has_root(), "{}", e.path);
                }
            }
        });
    }
}
