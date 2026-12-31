#!/usr/bin/env bash
# Times and sizes the whole Rust bdi as this checkout has it, one part at a time.
#
#   measure.sh <results-dir> <target-dir> <part> [repeats]
#
# The parts are clean, size, rebuild, suite and serial. Each time is added to
# the part's CSV file as soon as it is taken, and a time already there is not
# taken again, so a part that is stopped can be run again. Delete the CSV to
# take it afresh. Run the timed parts with nothing else heavy on the machine.
#
# Run it in the flake's dev shell with `bd` on PATH, because some tests run a
# real one.
set -euo pipefail

commit=734ae1cd828fef5fe3084c5d60cab78611560934
edited=src/view/phrase.rs

mkdir -p "$1" "$2"
out=$(realpath "$1")
target_dir=$(realpath "$2")
part=$3
repeats=${4:-3}
cd "$(dirname "$(realpath "$0")")/../.."
git diff --quiet "$commit" -- src tests benches Cargo.toml Cargo.lock docs/a2ui-fixtures || {
  echo "measure.sh: this checkout's sources are not those of $commit" >&2
  exit 1
}

export CARGO_TARGET_DIR=$target_dir
log=$target_dir/last.log
trap 'git checkout --quiet -- "$edited"' EXIT

# Wall time comes from EPOCHREALTIME, because bash's %R can print `10.:00`.
TIMEFORMAT='%U,%S'
# timed <csv> <label> <run> <command...>
timed() {
  local csv=$1 label=$2 run=$3 from cpu took
  shift 3
  if taken "$csv" "$label" "$run"; then
    "$@" >"$log" 2>&1
    return
  fi
  from=${EPOCHREALTIME/,/.}
  { cpu=$( { time "$@" >"$log" 2>&1; } 2>&1 ); } || {
    echo "measure.sh: failed: $*" >&2
    tail -40 "$log" >&2
    exit 1
  }
  took=$(awk -v a="$from" -v b="${EPOCHREALTIME/,/.}" 'BEGIN { printf "%.3f", b - a }'),$cpu
  echo "$label,$run,$took" >>"$out/$csv"
  echo "$label run $run: $took"
}
taken() { grep -qF -- "$2,$3," "$out/$1"; }
header() { [[ -f $out/$1 ]] || echo 'what,run,wall_s,user_s,sys_s' >"$out/$1"; }

cargo fetch --locked

clean() {
  header clean.csv
  for run in $(seq "$repeats"); do
    if taken clean.csv release "$run" && taken clean.csv dev "$run" &&
      taken clean.csv tests-after-dev "$run"; then
      continue
    fi
    rm -rf "$CARGO_TARGET_DIR"
    mkdir -p "$CARGO_TARGET_DIR"
    timed clean.csv release "$run" cargo build --release --locked
    timed clean.csv dev "$run" cargo build --locked
    timed clean.csv tests-after-dev "$run" cargo test --no-run --locked
  done
}

size() {
  cargo build --release --locked
  local release=$CARGO_TARGET_DIR/release/bdi host edges count
  cp "$release" "$CARGO_TARGET_DIR/bdi-stripped"
  strip "$CARGO_TARGET_DIR/bdi-stripped"
  {
    echo 'what,value'
    echo "release_binary_bytes,$(stat -c %s "$release")"
    echo "stripped_binary_bytes,$(stat -c %s "$CARGO_TARGET_DIR/bdi-stripped")"
    host=$(rustc -vV | awk '/^host:/ { print $2 }')
    for edges in normal normal,build normal,build,dev; do
      count=$(cargo tree --locked --target "$host" -e "$edges" --prefix none --format '{p}' |
        sed 's/ (\*)$//; s/ (proc-macro)//' | grep . | sort -u | wc -l)
      echo "packages_${edges//,/_},$count"
    done
    echo "packages_in_lock,$(grep -c '^\[\[package\]\]' Cargo.lock)"
  } >"$out/size.csv"
}

rebuild() {
  header rebuild.csv
  local run build kind command
  for run in $(seq "$repeats"); do
    for build in "dev:cargo build --locked" \
      "release:cargo build --release --locked" \
      "tests:cargo test --no-run --locked"; do
      kind=${build%%:*}
      command=${build#*:}
      taken rebuild.csv "$kind" "$run" && continue
      git checkout --quiet -- "$edited"
      $command >"$log" 2>&1
      printf '#[used]\nstatic TRIAL_EDIT: u64 = %s;\n' "$RANDOM$run" >>"$edited"
      timed rebuild.csv "$kind" "$run" $command
    done
  done
}

suite() {
  cargo test --no-run --locked
  header suite.csv
  for run in $(seq "$repeats"); do
    taken suite.csv whole-suite "$run" && continue
    timed suite.csv whole-suite "$run" cargo test --locked
    grep -E '^test result' "$log" |
      awk '{ passed += $4; failed += $6; ignored += $8 }
           END { printf "passed,%d\nfailed,%d\nignored,%d\n", passed, failed, ignored }' \
        >"$out/tests.csv"
  done
}

# Each test binary alone, one test at a time: what its wall time has over its
# processor time is time spent waiting.
serial() {
  cargo test --no-run --locked
  header serial.csv
  local targets=(--lib "--bin bdi" --doc) file name run target
  for file in tests/*.rs tests/*/main.rs; do
    [[ -f $file ]] || continue
    name=${file%.rs}
    name=${name%/main}
    targets+=("--test ${name#tests/}")
  done
  {
    echo 'binary'
    grep -l 'terminal/driver\|mod terminal\b\|mod driver\b' tests/*.rs |
      sed 's|^tests/|--test |; s|\.rs$||'
  } >"$out/terminal-binaries.csv"
  for run in $(seq "$repeats"); do
    for target in "${targets[@]}"; do
      taken serial.csv "$target" "$run" && continue
      timed serial.csv "$target" "$run" cargo test --locked $target -- --test-threads=1
    done
  done
}

case $part in
  clean | size | rebuild | suite | serial) "$part" ;;
  *)
    echo "measure.sh: no part called $part" >&2
    exit 2
    ;;
esac

{
  grep -m1 'model name' /proc/cpuinfo | sed 's/.*: //'
  rustc --version
  cargo --version
  bd --version
} >"$out/machine.txt"
