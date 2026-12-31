#!/usr/bin/env bash
# Builds both slices as releases, and writes out the invented dataset.
#
#   build.sh <work-dir>
#
# It needs `blood 0.0.28` and cargo on the PATH, with cargo's packages already
# fetched. Neither side is given an option, as a release of `bdi` is given none.
set -euo pipefail
trial=$(dirname "$(dirname "$(realpath "$0")")")
mkdir -p "$1"
work=$(realpath "$1")

(cd "$trial/.." && cargo build --release --locked --example invented-dataset --target-dir "$work/dataset-target")
for size in small typical large; do
  [[ -d $work/$size ]] || "$work/dataset-target/release/examples/invented-dataset" "$size" "$work/$size"
done
(cd "$trial/rust-slice" && cargo build --release --locked --target-dir "$work/rust-target")
cp "$work/rust-target/release/bdi" "$work/rust-bdi"
(cd "$trial/blood-slice" && blood --db "$work/store" build bdi.main -o "$work/blood-bdi")
