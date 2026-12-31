#!/usr/bin/env bash
# Splits what each slice holds in memory with the tree open, taking turns.
#
#   held.sh <work-dir> <size>:<runs>...
#
# <work-dir> holds what `build.sh` left there. It needs gcc and glibc. Rows are
# added to results/held.csv, so delete it to start afresh.
set -euo pipefail
here=$(dirname "$(realpath "$0")")
work=$(realpath "$1")
shift
gcc -O2 -shared -fPIC "$here/who-allocates.c" -o "$work/who-allocates.so"
for asked in "$@"; do
  python3 "$here/held.py" take --size "${asked%:*}" --runs "${asked#*:}" \
    --dataset "$work/${asked%:*}" --out "$here/results/held.csv" --counter "$work/who-allocates.so" \
    --side rust "$work/rust-bdi" '\x1b\[\?25[lh]' \
    --side blood "$work/blood-bdi" '\x1b\[\?2026l'
done
