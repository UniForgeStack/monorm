#!/usr/bin/env bash
# The training step of `maturin build --release --pgo`: the Python benchmark, which fills the profile.
# maturin runs it with the environment that has the instrumented wheel.
set -euo pipefail

cd "$(dirname "$0")/../../../bench/vali"
python -m vali generate
python bench.py --seconds 20
