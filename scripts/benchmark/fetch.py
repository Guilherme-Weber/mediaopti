"""Downloads the benchmark corpus listed in docs/benchmark-corpus.tsv and checks every file.

Each file goes to <root>/corpus/<set>/<file> and must match the manifest's size and SHA-256;
files already there are only checked. The Kodak JPEG set is made from the Kodak PNGs with
`cjpeg -revert -quality 95` (mozjpeg, on PATH), as in docs/benchmarks.md.

Usage: python -I scripts/benchmark/fetch.py [set ...]      (no sets: all)
Root: MEDIAOPTI_BENCH_ROOT, else bench/ at the repository root (git-ignored locally).
"""
import hashlib
import os
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.request
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
ROOT = Path(os.environ.get("MEDIAOPTI_BENCH_ROOT") or REPO / "bench")
MANIFEST = REPO / "docs" / "benchmark-corpus.tsv"
UA = {"User-Agent": "mediaopti-benchmark/1.0 (corpus fetcher)"}
MB = 1 << 20


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while c := f.read(MB):
            h.update(c)
    return h.hexdigest()


def download(url, dest):
    """Downloads url to dest through a .part file; waits out HTTP 429 (Wikimedia throttles)."""
    tmp = dest.with_name(dest.name + ".part")
    for attempt in range(6):
        try:
            req = urllib.request.Request(url, headers=UA)
            with urllib.request.urlopen(req, timeout=900) as r, open(tmp, "wb") as f:
                while c := r.read(MB):
                    f.write(c)
            os.replace(tmp, dest)
            return True
        except urllib.error.HTTPError as e:
            tmp.unlink(missing_ok=True)
            if e.code == 429 and attempt < 5:
                wait = int(e.headers.get("Retry-After") or 60 * (attempt + 1))
                print(f"  throttled, waiting {wait} s", flush=True)
                time.sleep(wait)
                continue
            print(f"  FAILED {url}: {e}", flush=True)
            return False
        except Exception as e:  # noqa: BLE001
            tmp.unlink(missing_ok=True)
            print(f"  FAILED {url}: {e}", flush=True)
            return False
    return False


def fetch_row(set_name, name, size, digest, url):
    dest = ROOT / "corpus" / set_name / name
    dest.parent.mkdir(parents=True, exist_ok=True)
    if not dest.exists():
        if url.endswith(".zip") and not name.endswith(".zip"):
            # Listed as the file inside the zip it is published in (Big Buck Bunny).
            archive = ROOT / "downloads" / url.rsplit("/", 1)[1]
            archive.parent.mkdir(parents=True, exist_ok=True)
            if not archive.exists() and not download(url, archive):
                return False
            with zipfile.ZipFile(archive) as z, z.open(name) as src, open(dest, "wb") as out:
                shutil.copyfileobj(src, out, MB)
        else:
            if not download(url, dest):
                return False
            time.sleep(0.5)
    if dest.stat().st_size != size or sha256(dest) != digest:
        print(f"  MISMATCH {set_name}/{name} (size or SHA-256 differs from the manifest)", flush=True)
        return False
    return True


def kodak_jpegs():
    src, out = ROOT / "corpus" / "png-kodak", ROOT / "corpus" / "jpeg-kodak"
    out.mkdir(parents=True, exist_ok=True)
    for png in sorted(src.glob("kodim*.png")):
        jpg = out / (png.stem + ".jpg")
        if not jpg.exists():
            subprocess.run(["cjpeg", "-revert", "-quality", "95", "-outfile", str(jpg), str(png)], check=True)
    print(f"jpeg-kodak: {len(list(out.glob('*.jpg')))} files", flush=True)


def main():
    wanted = set(sys.argv[1:])
    rows = [l.rstrip("\n").split("\t") for l in open(MANIFEST, encoding="utf-8")][1:]
    ok = bad = 0
    for set_name, name, size, digest, _source, url in rows:
        if wanted and set_name not in wanted:
            continue
        if fetch_row(set_name, name, int(size), digest, url):
            ok += 1
        else:
            bad += 1
    if not wanted or "jpeg-kodak" in wanted:
        kodak_jpegs()
    print(f"{ok} files checked, {bad} missing or different (root {ROOT})", flush=True)
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
