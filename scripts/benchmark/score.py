"""Scores the benchmark results (run.sh) against the corpus (fetch.py). Writes <root>/scores.tsv,
one row per file and configuration; rows already there are kept (delete the file to redo).

Pictures: SSIMULACRA2 (libjxl). JPEG decoded with djpeg; PNG composited over black and over
white at the original's bit depth (FFmpeg premultiply, 8 or 16 bits), lower score kept.
Identical files or identical decodes score 100 without running ssimulacra2.
Video and GIF-made-video: libvmaf (VMAF 0.6.1, all frames, harmonic mean), both 8-bit 4:2:0,
frames paired by index (timestamps of AVI/Ogg/MPEG-2 sources round differently and pair
frames one apart).
Audio: decoded PCM (s32) MD5 of original and result compared.
Needs ssimulacra2 (libjxl) and djpeg (libjpeg-turbo or mozjpeg) on PATH, and bin/ffmpeg.exe
(with libvmaf).
Usage: python -I scripts/benchmark/score.py [pictures|video|audio ...]
Root: MEDIAOPTI_BENCH_ROOT, else bench/ at the repository root.
"""
import concurrent.futures as cf
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
B = str(Path(os.environ.get("MEDIAOPTI_BENCH_ROOT") or REPO / "bench")).replace("\\", "/")
FF = str(REPO / "bin" / "ffmpeg.exe")
OUT = f"{B}/scores.tsv"
PICTURE_SETS = ["camera-jpeg", "phone-jpeg", "nasa-jpeg", "jpeg-kodak", "png", "png-kodak"]
VIDEO_SETS = ["video-ia", "nasa-video", "blender", "gif"]
AUDIO_SETS = ["flac", "wav", "mp3"]
TMP = None  # a work folder under the root, made in main() and removed at the end


def run(args, **kw):
    return subprocess.run(args, capture_output=True, text=True, **kw)


def file_hash(p):
    h = hashlib.sha256()
    with open(p, "rb") as f:
        while c := f.read(1 << 20):
            h.update(c)
    return h.hexdigest()


def configs_for(set_name):
    for d in sorted(os.listdir(f"{B}/results")):
        if d.endswith("-" + set_name):
            cfg = d[: -len(set_name) - 1]
            if not any(d.endswith("-" + other) and len(other) > len(set_name) for other in PICTURE_SETS + VIDEO_SETS + AUDIO_SETS):
                yield cfg, f"{B}/results/{d}"


def result_for(out_dir, name):
    stem = os.path.splitext(name)[0].lower()
    exact = os.path.join(out_dir, name)
    if os.path.exists(exact):
        return exact
    for n in os.listdir(out_dir):
        if os.path.splitext(n)[0].lower() == stem:
            return os.path.join(out_dir, n)
    return None


def ssim(a, b):
    r = run(["ssimulacra2", a, b])
    try:
        return float(r.stdout.strip().split()[-1])
    except (ValueError, IndexError):
        return None


def jpeg_score(orig, res, key):
    a, b = f"{TMP}/{key}-a.ppm", f"{TMP}/{key}-b.ppm"
    for src, dst in ((orig, a), (res, b)):
        rc = run(["djpeg", "-pnm", "-outfile", dst, src]).returncode
        if rc not in (0, 2):  # 2: libjpeg warnings (a cut-off file still decodes)
            return None, "decode failed"
    try:
        if file_hash(a) == file_hash(b):
            return 100.0, ""
        s = ssim(a, b)
        if s is None:  # turned to its EXIF orientation: score against the original turned
            best = None
            for tr in ("transpose=1", "transpose=2", "hflip,vflip"):
                c = f"{TMP}/{key}-c.ppm"
                if run([FF, "-v", "error", "-i", a, "-vf", tr, "-y", c]).returncode == 0:
                    v = ssim(c, b)
                    if v is not None and (best is None or v > best[0]):
                        best = (v, tr)
                    os.remove(c)
            return (best[0], f"rotated ({best[1]})") if best else (None, "size differs")
        return s, ""
    finally:
        for p in (a, b):
            if os.path.exists(p):
                os.remove(p)


def png_deep(orig):
    r = run([FF, "-hide_banner", "-i", orig])
    line = next((l for l in r.stderr.splitlines() if "Video:" in l), "")
    fmt = line.split("Video:")[1].split(",")[1].strip() if "Video:" in line else ""
    return any(x in fmt for x in ("48", "64", "16"))


def png_score(orig, res, key):
    deep = png_deep(orig)
    work, ppm = ("gbrap16le", "rgb48be") if deep else ("gbrap", "rgb24")
    chains = {
        "black": f"format={work},premultiply=inplace=1,format={ppm}",
        "white": f"format={work},negate=components=r+g+b,premultiply=inplace=1,negate=components=r+g+b,format={ppm}",
    }
    scores = []
    for bg, chain in chains.items():
        a, b = f"{TMP}/{key}-{bg}-a.ppm", f"{TMP}/{key}-{bg}-b.ppm"
        try:
            for src, dst in ((orig, a), (res, b)):
                if run([FF, "-v", "error", "-i", src, "-vf", chain, "-frames:v", "1", "-y", dst]).returncode != 0:
                    return None, "decode failed"
            scores.append(100.0 if file_hash(a) == file_hash(b) else ssim(a, b))
        finally:
            for p in (a, b):
                if os.path.exists(p):
                    os.remove(p)
    if any(s is None for s in scores):
        return None, "ssimulacra2 failed"
    return min(scores), ("16-bit" if deep else "")


def vmaf(orig, res):
    name = hashlib.md5(res.encode()).hexdigest()[:12] + ".json"
    log = f"{TMP}/{name}"
    graph = (
        "[0:v:0]settb=AVTB,setpts=N/30/TB,format=yuv420p[d];"
        "[1:v:0]settb=AVTB,setpts=N/30/TB,scale=max(2\\,trunc(iw/2)*2):max(2\\,trunc(ih/2)*2),format=yuv420p[r0];"
        "[r0][d]scale2ref=flags=bicubic[r][d2];"
        f"[d2][r]libvmaf=shortest=1:n_threads=16:pool=harmonic_mean:log_fmt=json:log_path={name}"
    )
    r = run([FF, "-v", "error", "-i", res, "-i", orig, "-lavfi", graph, "-f", "null", "-"], cwd=TMP)
    if r.returncode != 0 or not os.path.exists(log):
        return None, r.stderr.strip()[-200:]
    d = json.load(open(log, encoding="utf-8"))
    os.remove(log)
    pooled = d["pooled_metrics"]["vmaf"]
    return round(pooled.get("harmonic_mean", pooled["mean"]), 2), f"frames {len(d['frames'])}"


def audio_md5(p):
    r = run([FF, "-v", "error", "-i", p, "-map", "0:a:0", "-c:a", "pcm_s32le", "-f", "md5", "-"])
    return r.stdout.strip() if r.returncode == 0 else None


def rows_for(sets, kind):
    for s in sets:
        corpus = f"{B}/corpus/{s}"
        if not os.path.isdir(corpus):
            continue
        for cfg, out_dir in configs_for(s):
            for name in sorted(os.listdir(corpus)):
                if name.endswith(".part"):
                    continue
                orig = os.path.join(corpus, name)
                res = result_for(out_dir, name)
                yield s, cfg, name, orig, res


def score_one(item):
    s, cfg, name, orig, res = item
    ob = os.path.getsize(orig)
    if res is None:
        return (s, cfg, name, ob, "", "", "missing")
    rb = os.path.getsize(res)
    key = hashlib.md5(f"{s}{cfg}{name}".encode()).hexdigest()[:12]
    ext = os.path.splitext(name)[1].lower()
    rext = os.path.splitext(res)[1].lower()
    if file_hash(orig) == file_hash(res):
        return (s, cfg, name, ob, rb, 100.0, "unchanged")
    if s in PICTURE_SETS:
        score, note = (jpeg_score if ext in (".jpg", ".jpeg") else png_score)(orig, res, key)
        return (s, cfg, name, ob, rb, score, note)
    if s in AUDIO_SETS:
        a, b = audio_md5(orig), audio_md5(res)
        return (s, cfg, name, ob, rb, "", "audio identical" if a and a == b else f"AUDIO DIFFERS {a} {b}")
    if s == "gif" and rext == ".gif":
        return (s, cfg, name, ob, rb, "", "gif optimized")
    score, note = vmaf(orig, res)
    return (s, cfg, name, ob, rb, score, f"vmaf {rext} {note}")


def main():
    global TMP
    TMP = tempfile.mkdtemp(prefix="score-", dir=B)
    try:
        score(sys.argv[1:] or ["pictures", "audio", "video"])
    finally:
        shutil.rmtree(TMP, ignore_errors=True)


def score(kinds):
    done = set()
    if os.path.exists(OUT):
        for l in open(OUT, encoding="utf-8"):
            c = l.split("\t")
            done.add((c[0], c[1], c[2]))
    else:
        with open(OUT, "w", encoding="utf-8") as f:
            f.write("set\tconfig\tfile\torig_bytes\tout_bytes\tscore\tnote\n")
    for kind in kinds:
        sets = {"pictures": PICTURE_SETS, "audio": AUDIO_SETS, "video": VIDEO_SETS}[kind]
        items = [i for i in rows_for(sets, kind) if (i[0], i[1], i[2]) not in done]
        workers = 1 if kind == "video" else 12
        print(kind, len(items), "to score", flush=True)
        with cf.ThreadPoolExecutor(workers) as ex:
            for row in ex.map(score_one, items):
                with open(OUT, "a", encoding="utf-8") as f:
                    f.write("\t".join(str(x) for x in row) + "\n")
    print("DONE", flush=True)


if __name__ == "__main__":
    main()
