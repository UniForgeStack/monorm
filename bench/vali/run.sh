#!/usr/bin/env bash
# Run the benchmark of `vali`: Python against Pydantic and msgspec, then Node and Bun against Zod.
#
#   bench/vali/run.sh [--seconds N] [--skip-build] [--out DIR]
#
#   --seconds N    the time of the Python run (default 60); each JavaScript run takes a half of it
#   --skip-build   reuse the builds of an earlier run
#   --out DIR      write the results to DIR (default results/<UTC date>-<main sha>)
#
# It needs uv, a Rust toolchain, node and bun.
# The Python build goes to build/ (git-ignored). The Node build replaces the local release build of packages/vali/js.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
BUILD=$HERE/build
SECONDS_OF_RUN=60
SKIP_BUILD=0
OUT=$HERE/results/$(date -u +%Y-%m-%d)-$(git -C "$ROOT" merge-base HEAD main | cut -c1-7)
while [ $# -gt 0 ]; do
  case $1 in
    --seconds) SECONDS_OF_RUN=$2; shift ;;
    --skip-build) SKIP_BUILD=1 ;;
    --out) OUT=$2; shift ;;
    *) echo "unknown flag $1" >&2; exit 2 ;;
  esac
  shift
done

mkdir -p "$BUILD" "$HERE/js/build" "$OUT"
if [ "$SKIP_BUILD" = 0 ]; then
  rm -rf "$BUILD/wheels"
  uv venv --quiet --clear --python 3.14 "$BUILD/venv"
  export VIRTUAL_ENV=$BUILD/venv
  uv pip install --quiet pydantic==2.14.4 msgspec==0.23.0 maturin==1.17.1
  (cd "$ROOT/packages/vali/python" && "$BUILD/venv/bin/maturin" build --release --interpreter "$BUILD/venv/bin/python" --out "$BUILD/wheels")
  uv pip install --quiet "$BUILD"/wheels/*.whl
  (cd "$ROOT/packages/vali/js" && npm ci --silent && npm run --silent build:native -- --release && npm run --silent build)
  (cd "$HERE/js" && npm ci --silent)
fi
(cd "$HERE" && "$BUILD/venv/bin/python" -m vali generate)

{
  echo "# Results of \`vali\`"
  echo
  echo "Each number is measured: the best time of one call. $(uname -sm), load at the start:$(uptime | sed 's/.*averages*://')."
  echo
  echo "## Python"
  echo
  "$BUILD/venv/bin/python" "$HERE/bench.py" --seconds "$SECONDS_OF_RUN" --out "$OUT/python.json"
  for runtime in node bun; do
    echo
    echo "## $runtime"
    echo
    "$runtime" "$HERE/js/bench.ts" $((SECONDS_OF_RUN / 2)) "$OUT/$runtime.json"
  done
} | tee "$OUT/results.md"
