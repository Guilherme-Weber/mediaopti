#!/usr/bin/env bash
# Runs the benchmark on sets fetched by fetch.py (Git Bash on Windows).
#   picture sets: mediaopti default, lossless only and floor 85; pingo -lossless and default;
#                 FileOptimizer default (only when FILEOPTIMIZER points to FileOptimizer64.exe)
#   gif:          mediaopti default; FileOptimizer
#   other sets:   mediaopti default
# Results go to <root>/results/<config>-<set>/, logs and times.txt to <root>/logs/.
# A result folder that already exists is not run again (delete it to redo).
#
# Usage: bash scripts/benchmark/run.sh <set> [set ...]
# Env:   MEDIAOPTI_BENCH_ROOT (default bench/ at the repository root), PINGO (default
#        bin/pingo.exe), FILEOPTIMIZER (optional). Needs the NVIDIA GPU for video sets.
set -u
REPO=$(cd "$(dirname "$0")/../.." && pwd)
B=${MEDIAOPTI_BENCH_ROOT:-$REPO/bench}
R=$B/results
L=$B/logs
PINGO=${PINGO:-$REPO/bin/pingo.exe}
FO=${FILEOPTIMIZER:-}
mkdir -p "$R" "$L"
win() { cygpath -w "$1"; }
stamp() { date +%s.%N; }
elapsed() { awk -v a="$1" -v b="$(stamp)" 'BEGIN{printf "%.1f", b-a}'; }

(cd "$REPO" && cargo test --release --no-run --quiet) || exit 1

mo() { # config set [env ...]
  local name=$1 set=$2; shift 2
  local out=$R/$name-$set
  [ -d "$out" ] && { echo "skip $name-$set (exists)"; return; }
  local t0; t0=$(stamp)
  (cd "$REPO" && env "$@" MEDIAOPTI_REQUIRE_TOOLS=1 MEDIAOPTI_BENCH_DIR="$(win "$B/corpus/$set")" \
     MEDIAOPTI_BENCH_KEEP="$(win "$out")" MEDIAOPTI_BENCH_LOG=1 MEDIAOPTI_BENCH_JOBS=4 \
     MEDIAOPTI_BENCH_DOCS=1 MEDIAOPTI_BENCH_CONVERT=1 \
     cargo test --release --quiet bench_folder -- --ignored --nocapture --test-threads=1) > "$L/$name-$set.log" 2>&1
  echo "$name-$set $(elapsed "$t0") s" | tee -a "$L/times.txt"
}
tool() { # config set function
  local name=$1 set=$2 fn=$3
  local out=$R/$name-$set
  [ -d "$out" ] && { echo "skip $name-$set (exists)"; return; }
  mkdir -p "$out"; cp "$B/corpus/$set"/* "$out"/
  local t0; t0=$(stamp)
  $fn "$out" > "$L/$name-$set.log" 2>&1
  echo "$name-$set $(elapsed "$t0") s" | tee -a "$L/times.txt"
}
pingo_lossless() { (cd "$1" && "$PINGO" -s4 -lossless -notime *); }
pingo_default() { (cd "$1" && "$PINGO" -s4 -notime *); }
fileoptimizer() { "$FO" "$(win "$1")"; }

for set in "$@"; do
  [ -d "$B/corpus/$set" ] || { echo "no corpus for $set: run fetch.py first"; continue; }
  case $set in
    camera-jpeg|nasa-jpeg|phone-jpeg|jpeg-kodak|png-kodak|png)
      mo mediaopti "$set"
      mo mediaopti-lossless "$set" MEDIAOPTI_BENCH_LOSSLESS=1
      mo mediaopti-85 "$set" MEDIAOPTI_BENCH_TARGET=85
      if [ -x "$PINGO" ]; then
        tool pingo-lossless "$set" pingo_lossless
        tool pingo-default "$set" pingo_default
      fi
      [ -n "$FO" ] && tool fileoptimizer "$set" fileoptimizer ;;
    gif)
      mo mediaopti "$set"
      [ -n "$FO" ] && tool fileoptimizer "$set" fileoptimizer ;;
    *)
      mo mediaopti "$set" ;;
  esac
done
