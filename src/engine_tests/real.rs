//! Opt-in runs on real folders (ignored by default): the benchmark and a real-file run.

use super::*;

/// Benchmark on a copy of a real folder: `MEDIAOPTI_BENCH_DIR=<folder> cargo test --release
/// bench_folder -- --ignored --nocapture`. The folder itself is never modified.
#[test]
#[ignore = "benchmark on a real folder (MEDIAOPTI_BENCH_DIR)"]
fn bench_folder() {
    let ff = ffmpeg().expect("needs bin/ffmpeg.exe");
    let src = std::env::var("MEDIAOPTI_BENCH_DIR").expect("set MEDIAOPTI_BENCH_DIR");
    let root = test_dir("bench");
    let media = root.join("media");
    std::fs::create_dir_all(&media).unwrap();
    let mut before = 0u64;
    for e in std::fs::read_dir(&src).unwrap().filter_map(Result::ok) {
        if e.path().is_file() {
            before += std::fs::copy(e.path(), media.join(e.file_name())).unwrap();
        }
    }
    let rt = runtime();
    let (engine, rec) = new_engine(&rt, &root, ff);
    // MEDIAOPTI_BENCH_CONVERT=1: conversions on (BMP/TGA -> PNG, WAV -> FLAC, CBR -> CBZ).
    let convert = std::env::var("MEDIAOPTI_BENCH_CONVERT")
        .ok()
        .and_then(|e| e.parse::<u32>().ok())
        .is_some_and(|v| v != 0);
    // MEDIAOPTI_BENCH_DOCS=1: visually lossless PDF images.
    let docs = std::env::var("MEDIAOPTI_BENCH_DOCS")
        .ok()
        .and_then(|e| e.parse::<u32>().ok())
        .is_some_and(|v| v != 0);
    // MEDIAOPTI_BENCH_JOBS=<n>: parallel video encodes (default 2).
    let jobs: u32 = std::env::var("MEDIAOPTI_BENCH_JOBS")
        .ok()
        .and_then(|e| e.parse().ok())
        .unwrap_or(2);
    // MEDIAOPTI_BENCH_LOSSLESS=1: pictures and cover art lossless only.
    let lossless = std::env::var("MEDIAOPTI_BENCH_LOSSLESS")
        .ok()
        .and_then(|e| e.parse::<u32>().ok())
        .is_some_and(|v| v != 0);
    let mode = if lossless {
        ImageMode::Lossless
    } else {
        ImageMode::Lossy
    };
    // MEDIAOPTI_BENCH_TARGET=93|85|80: the picture quality floor (default 93).
    let target: u32 = std::env::var("MEDIAOPTI_BENCH_TARGET")
        .ok()
        .and_then(|e| e.parse().ok())
        .unwrap_or(93);
    // MEDIAOPTI_BENCH_CPU_JOBS=<n>: images at the same time (default 0, automatic).
    let cpu_jobs: u32 = std::env::var("MEDIAOPTI_BENCH_CPU_JOBS")
        .ok()
        .and_then(|e| e.parse().ok())
        .unwrap_or(0);
    let raw = || Options {
        cpu_jobs,
        images: mode,
        audio: mode,
        image_target: target,
        // The app's defaults, not the tests': GIFs over 1 MB to video, VMAF 93 retry.
        gif_min_bytes: 1024 * 1024,
        vmaf_floor: Some(93.0),
        convert: if convert {
            Conversions::ALL
        } else {
            Conversions::NONE
        },
        lossy_docs: docs,
        ..opts("av1_nvenc", jobs)
    };
    // How many files really ran at once, sampled four times a second.
    let ended = std::sync::atomic::AtomicBool::new(false);
    let t = std::time::Instant::now();
    let running: Vec<usize> = std::thread::scope(|s| {
        let sampler = s.spawn(|| {
            let mut running = Vec::new();
            while !ended.load(std::sync::atomic::Ordering::Relaxed) {
                running.push(engine.snapshot().cpu_jobs.len());
                std::thread::sleep(Duration::from_millis(250));
            }
            running
        });
        rt.block_on(async {
            engine.apply_options(raw());
            engine.load_dir(media.clone()).await;
            engine.clone().run_batch(raw()).await;
        });
        ended.store(true, std::sync::atomic::Ordering::Relaxed);
        sampler.join().unwrap()
    });
    let secs = t.elapsed().as_secs_f64();
    println!(
        "at the same time: at most {}, {:.1} on average",
        running.iter().max().unwrap_or(&0),
        running.iter().sum::<usize>() as f64 / running.len().max(1) as f64
    );
    let after: u64 = std::fs::read_dir(&media)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.metadata().unwrap().len())
        .sum();
    let s = engine.snapshot();
    let logs = rec.logs.lock().unwrap();
    // MEDIAOPTI_BENCH_LOG=1: the whole log, not only failures and totals.
    let all = std::env::var_os("MEDIAOPTI_BENCH_LOG").is_some();
    for l in logs.iter().filter(|l| {
        all || l.contains("Failed") || l.starts_with("Done") || l.starts_with("Images:")
    }) {
        println!("{l}");
    }
    println!(
        "{} images in {secs:.0}s ({:.2} s/image wall), {:.1} MB -> {:.1} MB ({:.2}% saved)",
        s.type_progress[1..].iter().map(|t| t.0).sum::<usize>(),
        secs / s.type_progress[1..]
            .iter()
            .map(|t| t.0)
            .sum::<usize>()
            .max(1) as f64,
        before as f64 / 1048576.0,
        after as f64 / 1048576.0,
        100.0 * (before - after) as f64 / before as f64
    );
    for line in crate::tools::usage::report() {
        println!("  {line}");
    }
    // MEDIAOPTI_BENCH_KEEP=<dir>: move the results there instead of deleting them.
    if let Some(keep) = std::env::var_os("MEDIAOPTI_BENCH_KEEP") {
        let _ = std::fs::remove_dir_all(&keep);
        if std::fs::rename(&media, &keep).is_err() {
            // Another drive: copy the files instead.
            std::fs::create_dir_all(&keep).unwrap();
            for e in std::fs::read_dir(&media).unwrap().filter_map(Result::ok) {
                std::fs::copy(e.path(), Path::new(&keep).join(e.file_name())).unwrap();
            }
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// Real run, in place, on a folder of copies: `MEDIAOPTI_REAL_DIR=<folder>
/// MEDIAOPTI_REAL_DATA=<history folder> cargo test --release real_folder_run -- --ignored
/// --nocapture`. Originals go to "<folder> (originals)". Never point it at real files.
#[test]
#[ignore = "real run on a folder of copies (MEDIAOPTI_REAL_DIR)"]
fn real_folder_run() {
    let ff = ffmpeg().expect("needs bin/ffmpeg.exe");
    let dir = std::env::var("MEDIAOPTI_REAL_DIR").expect("set MEDIAOPTI_REAL_DIR");
    let data = std::env::var("MEDIAOPTI_REAL_DATA").expect("set MEDIAOPTI_REAL_DATA");
    let rt = runtime();
    let rec = Arc::new(Recorder::default());
    let engine = Engine::new(
        Box::new(RecorderUi(rec.clone())),
        Path::new(&data),
        ff,
        rt.handle().clone(),
    );
    // The author's batchviproc settings (AV1, quality 20) and mediaopti's defaults otherwise.
    let real_images: u32 = std::env::var("MEDIAOPTI_REAL_IMAGES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    let (images, image_target) = match real_images {
        0 => (ImageMode::Off, 93),
        1 => (ImageMode::Lossless, 93),
        3 => (ImageMode::Lossy, 85),
        4 => (ImageMode::Lossy, 80),
        _ => (ImageMode::Lossy, 93),
    };
    let raw = || Options {
        crf: 20,
        preset: "slow".into(),
        encoder: "av1_nvenc".into(),
        concurrency: std::env::var("MEDIAOPTI_BENCH_JOBS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(2),
        originals: Originals::BackupFolder(None),
        gif_min_bytes: 1024 * 1024,
        vmaf_floor: Some(93.0),
        images,
        image_target,
        convert: Conversions::ALL,
        lossy_docs: true,
        audio: ImageMode::Lossy,
        ..Options::default()
    };
    let t = std::time::Instant::now();
    rt.block_on(async {
        engine.apply_options(raw());
        engine.load_dir(PathBuf::from(&dir)).await;
        engine.clone().run_batch(raw()).await;
    });
    for line in rec.logs.lock().unwrap().iter() {
        println!("{line}");
    }
    let s = engine.snapshot();
    println!(
        "== {:.0}s | done {} (images {}) | smaller {} | kept {} | skipped {} | failed {} | saved {} MB",
        t.elapsed().as_secs_f64(), s.completed_this_run, s.type_progress[1..].iter().map(|t| t.0).sum::<usize>(),
        s.compressed_this_run, s.kept_this_run, s.skipped_this_run, s.failed_this_run, s.space_saved_mb
    );
}

/// The app's VMAF of real pairs: `MEDIAOPTI_VMAF_PAIRS="<original>|<encode>|<seconds>;..."
/// cargo test --release vmaf_of_real_pairs -- --ignored --nocapture`. Read-only.
#[test]
#[ignore = "VMAF of real original/encode pairs (MEDIAOPTI_VMAF_PAIRS)"]
fn vmaf_of_real_pairs() {
    use crate::engine::ffmpeg::VideoRunner;
    let ff = ffmpeg().expect("needs bin/ffmpeg.exe");
    let pairs = std::env::var("MEDIAOPTI_VMAF_PAIRS").expect("set MEDIAOPTI_VMAF_PAIRS");
    let root = test_dir("vmaf-real");
    let rt = runtime();
    let (engine, _) = new_engine(&rt, &root, ff);
    for pair in pairs.split(';').filter(|p| !p.trim().is_empty()) {
        let [orig, enc, secs] = pair.split('|').collect::<Vec<_>>()[..] else {
            panic!("bad pair: {pair}")
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let t = std::time::Instant::now();
        let r = rt.block_on(crate::engine::ffmpeg::FfmpegAdapter.measure_vmaf(
            &engine,
            Path::new(orig),
            Path::new(enc),
            secs.parse().unwrap(),
            None,
            &cancel,
        ));
        match r {
            Ok(Ok((mean, worst))) => println!(
                "{orig}: VMAF {mean:.2}, worst 5% {worst:.2} ({:.0} s)",
                t.elapsed().as_secs_f64()
            ),
            Ok(Err(e)) => println!("{orig}: not measured: {e}"),
            Err(_) => println!("{orig}: stopped"),
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}
