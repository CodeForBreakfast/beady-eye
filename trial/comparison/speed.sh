#!/usr/bin/env bash
# Takes the running speed and peak memory of both slices, taking turns.
#
#   speed.sh <work-dir> <size>:<runs>[:<part>]...
#
# Without a part, it takes them all. `speed.py` says what the parts are.
#
# <work-dir> holds what `build.sh` left there. Rows are added to
# results/speed.csv, so delete it to start afresh.
set -euo pipefail
here=$(dirname "$(realpath "$0")")
work=$(realpath "$1")
shift
for asked in "$@"; do
  IFS=: read -r size runs part <<<"$asked"
  python3 "$here/speed.py" take --size "$size" --runs "$runs" ${part:+--part "$part"} \
    --dataset "$work/$size" --out "$here/results/speed.csv" \
    --side rust "$work/rust-bdi" '\x1b\[\?25[lh]' \
    --side blood "$work/blood-bdi" '\x1b\[\?2026l'
done
