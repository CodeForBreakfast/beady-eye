# Baseline: the whole Rust `bdi`

Build and size figures for commit `734ae1cd828fef5fe3084c5d60cab78611560934`, taken on 2026-12-31. They give context for the slices' results and decide no pass mark. The [timings and memory](#timings-and-memory) are for `0a18130b3746a16e36750b1fb6b8e356da3b8274`, which is that commit able to run on the invented dataset.

**Machine:** Intel Core Ultra 9 285H, 16 threads, 62 GB of memory, Linux. `rustc` 1.100.1, `cargo` 1.100.0, `bd` 1.3.4 for the tests that run a real one.

Raw readings are in [`results/`](results/).

## Clean build

No build output, with packages already downloaded. Median of three runs, or of two for the test build.

| Build | Command | Wall time | Range |
|---|---|---|---|
| Release | `cargo build --release --locked` | 66 s | 62 to 83 s |
| Dev | `cargo build --locked` | 50 s | 45 to 50 s |
| Tests, after dev | `cargo test --no-run --locked` | 132 s | 128 to 136 s |

## Rebuild after a one-line edit

One run each, on a warm target. The edit adds a `static` to `src/view/phrase.rs`.

| Build | Wall time | Processor time |
|---|---|---|
| Dev | 10.7 s | 7.7 s |
| Release | 90.8 s | 325.7 s |
| Tests | 51.4 s | 165.0 s |

An earlier, stopped run took the release figure as 51.9 s, so read it as anywhere from 50 to 90 s.

## Test suite

One `cargo test --locked` run, already built.

| What | Value |
|---|---|
| Wall time | 214 s |
| Processor time | 387 s |
| Time inside the test programs, added up | 212 s |
| Tests | 4390 passed, none failed, 4 ignored |

The programs run one after another. Three of them take most of the time: `bdi_web` 63 s, `bdi_watch` 62 s and the library's unit tests 36 s.

## Time spent waiting

**This is an estimate: about half the suite's time, and perhaps a little more, is waiting that another language would not shorten.**

Seven of the test programs that drive `bdi` ran alone, one test at a time. The time each took beyond its processor time was spent waiting.

| Test program | Wall time | Processor time | Waiting |
|---|---|---|---|
| `a_bead_the_tracker_holds_is_drawn` | 1.15 s | 0.32 s | 72% |
| `a_write_from_the_bead_window_says_where_it_stands` | 1.86 s | 0.47 s | 75% |
| `loop_answers_during_a_collection` | 1.07 s | 0.27 s | 74% |
| `scoping` | 0.45 s | 0.77 s | none, it uses several cores |
| `signal_restores_the_terminal` | 1.24 s | 0.41 s | 67% |
| `bdi_watch` | 248.8 s | 12.7 s | 95% |
| `bdi_web` | 244.5 s | 123.7 s | 49% |

The estimate applies these shares to each program's time in the whole-suite run.

| Test programs | Time in the suite | Share waiting | Waiting |
|---|---|---|---|
| The 38 smaller terminal programs, from the five sampled | 48 s | about 60% | about 30 s |
| `bdi_watch` | 62 s | 95% | about 60 s |
| `bdi_web` | 63 s | 49% | about 30 s |
| Everything else, counted as computing | 39 s | not sampled | |

That is about 120 s of 212 s.

- **Waiting on terminals** is the smaller part, about 30 s. `bdi_watch` and `bdi_web` use the terminal driver too, but they also wait on sockets, servers and fixed sleeps.
- **The shares come from one test at a time.** The suite runs a program's tests in parallel, so its waits overlap.
- **The load differed.** The five small programs ran with no other heavy job on the machine. `bdi_watch` and `bdi_web` ran beside other jobs.

## Size

| What | Value |
|---|---|
| Release binary | 15,803,720 bytes |
| Release binary, stripped | 12,469,624 bytes |
| Packages, normal dependencies | 135 |
| Packages, normal and build dependencies | 141 |
| Packages, with test dependencies too | 186 |
| Packages in `Cargo.lock`, all targets | 308 |

The package counts include `beady-eye` itself.

The binaries that release 0.56.0 publishes are 13.5 to 15.8 MB. That release was built from a commit that differs from this one by dependency updates. `gh release view v0.56.0 --json assets` lists them.

## Timings and memory

**Commit:** `0a18130b3746a16e36750b1fb6b8e356da3b8274`. It is `734ae1cd` with one change from `main` on top, `dcc4972e` (#866), which adds the invented dataset and lets the clock be held. The change clashed in `RELEASE-NOTES/next.md` alone, which no build reads, and that file was taken as `dcc4972e` has it. The commit is in this branch's history, through a merge that took no file from it.

**Dataset:** the typical size, which is 6,011 beads in three projects. `docs/invented-dataset.md` at that commit describes it. The terminal is 180 columns by 50 rows.

| What, at the typical size | Runs | Median | 95th percentile | Middle half of the readings |
|---|---|---|---|---|
| First frame, wall | 20 | 21.6 ms | 36.6 ms | 18.5 to 29.1 ms |
| First frame, own processor time | 20 | 5.7 ms | 10.4 ms | 5.0 to 6.8 ms |
| One press of `j`, wall | 20, of 100 presses each | 1.1 ms | 2.3 ms | 0.8 to 1.5 ms |
| One press of `j`, own processor time | 20, of 100 presses each | 1.0 ms | 2.2 ms | 0.7 to 1.4 ms |
| Landing the first collection, wall | 20 | 195 ms | 252 ms | 171 to 204 ms |
| Landing the first collection, own processor time | 20 | 165 ms | 208 ms | 151 to 178 ms |
| Landing a refresh, wall | 20 | 136 ms | 162 ms | 128 to 140 ms |
| Landing a refresh, own processor time | 20 | 103 ms | 124 ms | 93 to 107 ms |
| `bdi --json`, wall | 20 | 206 ms | 263 ms | 168 to 216 ms |
| `bdi --json`, own processor time | 20 | 157 ms | 185 ms | 135 to 173 ms |
| Peak memory with the tree open, after one collection | 20 | 51.4 MiB | 51.6 MiB | 51.2 to 51.4 MiB |

A 95th percentile of 20 runs is the second-highest reading, so read it as "about the worst seen". Own processor time is `bdi`'s alone, without the commands it starts.

- **The first frame** shows the projects before any tracker has answered. Before drawing it, `bdi` runs seven `git` commands one after another, which is most of the difference between its wall and processor time.
- **Landing a collection** runs from the first frame, or from `^R`, to the last thing drawn once all three projects are read. It includes waiting for the stand-ins.
- **The held clock leaves out a wait.** `bdi` normally holds a read for a fifth of a second to gather a burst of requests into one. Under the held clock it sends each read at once, so no figure here includes that wait.
- **A refresh here is always a full read.** The stand-in `bd` refuses to say whether a tracker has changed. None of these figures is the cost of a refresh that finds nothing new.
- **A refresh raises the peak to 89 MiB,** which is outside the memory figure in the table.

### Waiting on `bd` and `herdr`

One `--json` run at the typical size, from 20 runs watched about every half millisecond. These are separate runs from the ones in the table above.

| Part of the run | Median | Middle half |
|---|---|---|
| `bd` or `herdr` was running | 72 ms | 66 to 77 ms |
| Only another command was running, nearly all of it `git` | 20 ms | 17 to 30 ms |
| No command was running | 104 ms | 93 to 114 ms |
| Whole run | 196 ms | 186 to 221 ms |

**The `bd` and `herdr` share is not a real tracker's.** The dataset's stand-ins are shell scripts that print a file. A real `bd` asks a database, and takes far longer. `bdi` also computes while commands run, so its own processor time is more than the time with no command running.

### Other sizes, for context

Medians.

| What | Small, 5 runs | Typical, 20 runs | Large, 5 runs |
|---|---|---|---|
| First frame, wall | 10 ms | 22 ms | 39 ms |
| One press of `j`, wall | 0.8 ms | 1.1 ms | 1.0 ms |
| Landing the first collection, wall | 57 ms | 195 ms | 343 ms |
| Landing the first collection, own processor time | 6 ms | 165 ms | 451 ms |
| `bdi --json`, wall | 60 ms | 206 ms | 525 ms |
| `bdi --json`, own processor time | 9 ms | 157 ms | 604 ms |
| Peak memory after one collection | 12.5 MiB | 51.4 MiB | 137.2 MiB |

### How noisy they are

**The machine was not quiet.** No build or test suite ran beside these, but its processors were only about half idle because of other light work. The CSV gives the idle share for each run. A process left behind by an earlier trial of the script also used a little over half of one processor of the 16 during every run except the `--json` split.

| Figure | How far to trust it |
|---|---|
| Peak memory | Firm. All 20 readings are within 1 MiB. |
| Landing a collection or a refresh, and `--json` | Good to about 15%. The highest reading is up to about one and a half times the median. |
| One press of a key | The median is good to a few tenths of a millisecond. Single presses took from 0.4 to 9.2 ms. |
| First frame, wall | Too noisy for anything finer than "20 to 30 ms". Readings run from 16 to 42 ms. |
| Small and large | Five runs each, so the medians are rough and a 95th percentile means nothing. |

To compare two executables, time both in one sitting on one dataset directory rather than one of them against this page.

### Against the design's timings

`docs/design.md` has timings from August and September 2026, on real trackers.

| What | The design | Here | |
|---|---|---|---|
| First frame | about 22 ms | 21.6 ms | They agree. |
| A key press with `--all` | 2.9 ms | 1.2 ms wall, 1.1 ms own processor time | **They disagree.** Here it costs less than half. Both have about 6,000 beads. The design's figure is for 3,560 lines drawn, and its trees and terminal were not these. |
| `bdi --json` on three projects | 8.2 s | 0.21 s | Not comparable, because the design's run waited for real trackers. |

## Repeating the figures

### Build, suite and size

Run these in the flake's dev shell with `bd` on the `PATH`, from the repository root, with nothing else heavy on the machine. A time already in `results/` is not taken again, so delete the CSV first.

```bash
for part in clean size rebuild suite waiting; do
  trial/baseline/measure.sh trial/baseline/results ~/.cache/bdi-baseline "$part"
done
```

The `clean` part now takes each build once. The three runs in `results/clean.csv` came from running it three times over.

### Timings and memory

These need Linux and Python 3, which the dev shell does not supply. Run them from the repository root, with nothing else heavy on the machine. The timing commands take about three minutes in all.

```bash
work=$(mktemp -d)
git worktree add --detach "$work/bdi" 0a18130b3746a16e36750b1fb6b8e356da3b8274
(cd "$work/bdi" && cargo build --release --locked --bin bdi --example invented-dataset)
bdi=$work/bdi/target/release/bdi
for size in small typical large; do
  "$work/bdi/target/release/examples/invented-dataset" "$size" "$work/$size"
done

take="trial/baseline/timings.py take --out $work/timings.csv"
$take --size typical --dataset "$work/typical" --runs 20 "$bdi"
$take --size typical --dataset "$work/typical" --runs 10 --part tree --argument=--all "$bdi"
$take --size small --dataset "$work/small" --runs 5 "$bdi"
$take --size large --dataset "$work/large" --runs 5 "$bdi"
trial/baseline/timings.py summarise "$work/timings.csv"
```

`summarise` prints every figure with its spread, and run on `results/timings.csv` it prints the ones here. `take` adds to a CSV that is already there.

The script takes any executable that does what `docs/invented-dataset.md` asks of one. `--part` chooses among `json`, `split` and `tree`, for one that does only some of them. An executable that ends a frame with something other than a cursor sequence needs `--frame-end`, and one with other keys needs `--key` and `--refresh`. `timings.py --help` says what each part measures.
