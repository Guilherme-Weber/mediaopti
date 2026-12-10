"""Summarizes <root>/scores.tsv (score.py) and <root>/logs/times.txt (run.sh) per set and
configuration: the numbers behind the tables in docs/benchmarks.md.
Usage: python -I scripts/benchmark/aggregate.py [scores.tsv]
Root: MEDIAOPTI_BENCH_ROOT, else bench/ at the repository root.
"""
import os
import statistics
import sys
from collections import defaultdict
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
B = Path(os.environ.get("MEDIAOPTI_BENCH_ROOT") or REPO / "bench")
SCORES = Path(sys.argv[1]) if len(sys.argv) > 1 else B / "scores.tsv"
times = {}
for l in open(B / "logs" / "times.txt", encoding="utf-8") if (B / "logs" / "times.txt").exists() else []:
    p = l.split()
    if len(p) == 3 and p[2] == "s":
        times[p[0]] = float(p[1])

groups = defaultdict(list)
problems = []
for l in list(open(SCORES, encoding="utf-8"))[1:]:
    s, cfg, f, ob, rb, score, note = l.rstrip("\n").split("\t")
    groups[(s, cfg)].append((f, int(ob), int(rb) if rb else None, float(score) if score not in ("", "None") else None, note))
    if note.startswith(("missing", "AUDIO DIFFERS", "decode failed", "ssimulacra2 failed")) or (score == "None"):
        problems.append((s, cfg, f, note))

print("set\tconfig\tfiles\tbefore MB\tafter MB\tsaved %\tscore min\tmedian\tmax\tchanged\ttime s")
for (s, cfg), rows in sorted(groups.items()):
    ob = sum(r[1] for r in rows)
    rb = sum(r[2] if r[2] is not None else r[1] for r in rows)
    sc = [r[3] for r in rows if r[3] is not None]
    changed = sum(1 for r in rows if r[4] != "unchanged")
    t = times.get(f"{cfg}-{s}", "")
    mn = f"{min(sc):.1f}" if sc else ""
    md = f"{statistics.median(sc):.1f}" if sc else ""
    mx = f"{max(sc):.1f}" if sc else ""
    print(f"{s}\t{cfg}\t{len(rows)}\t{ob/1e6:.1f}\t{rb/1e6:.1f}\t{100*(1-rb/ob):.1f}\t{mn}\t{md}\t{mx}\t{changed}\t{t}")
print("\nproblems:", len(problems))
for p in problems[:40]:
    print("\t".join(p))
