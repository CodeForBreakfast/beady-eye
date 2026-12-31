# The two slices side by side

Speed and memory of the Rust and Blood slices, each timed beside the other. The Blood slice passes the speed marks and misses the memory mark. The edit, check and test loop was not measured.

| Mark, judged at the typical size | Asked for | Blood against Rust | |
|---|---|---|---|
| Peak memory, tree open, after one collection | at least 25% lower | 7% lower, 4 to 8% | **Missed** |
| `--json`, less the wait on `bd` and `herdr` | no worse | takes 0.48 of the time | Met |
| One key press that moves the selection | no worse | takes 0.87 of the time, 0.65 to 1.06 | Met |
| Edit, check and test loop | at least twice as fast | | **Not run** |
| Memory faults and compiler bugs | none | none met while building and timing | Met |

**Machine:** Intel Core Ultra 9 285H, 16 threads, 62 GB of memory, Linux. `blood 0.0.28 (#de7e0ab5, store vintage #b6a0044a)`, `rustc` 1.100.1, `cargo` 1.100.0. Taken on 2026-12-31.

**Slices:** both as they stand at `81a25b40`. Their `--json` output is the same, byte for byte, at all three sizes.

**Builds:** both are releases with no options given, `cargo build --release --locked` and `blood build bdi.main`. The defaults differ in one way that could matter to speed. Blood builds for processors with AVX2, `x86-64-v3`, and Rust for any x86-64. How much of a difference that makes was not measured.

Raw readings are in [`results/`](results/). Do not set a figure here against one in [the baseline](../baseline/README.md), which was taken at another time.

## Speed

Each figure is the median of 10 runs a side, with Rust first. The ratio is Blood over Rust, so below 1 means Blood took less. The interval is where 95% of bootstrap resamples put it. Times are in milliseconds.

### Typical size

| What | Rust | Blood | Ratio | 95% interval |
|---|---|---|---|---|
| `--json`, wall | 192 | 87 | 0.46 | 0.41 to 0.50 |
| `--json`, wall, less while `bd` or `herdr` ran | 126 | 60 | 0.48 | 0.44 to 0.58 |
| `--json`, own processor time | 149 | 85 | 0.57 | 0.49 to 0.63 |
| First frame, wall | 27 | 17 | 0.62 | 0.36 to 0.76 |
| First frame, own processor time | 5.8 | 11.6 | **2.01** | 1.15 to 2.58 |
| First collection, wall | 190 | 75 | 0.39 | 0.36 to 0.42 |
| First collection, own processor time | 155 | 79 | 0.51 | 0.45 to 0.55 |
| Key press, wall | 1.31 | 1.13 | 0.87 | 0.65 to 1.06 |
| Key press, own processor time | 1.08 | 0.89 | 0.82 | 0.62 to 0.97 |

### Small and large sizes

| What | Small: Rust | Blood | Ratio | Large: Rust | Blood | Ratio |
|---|---|---|---|---|---|---|
| `--json`, wall | 68 | 30 | 0.43 | 542 | 255 | 0.47 |
| `--json`, wall, less while `bd` or `herdr` ran | 15 | 12 | 0.78 | 439 | 229 | 0.52 |
| `--json`, own processor time | 9.1 | 9.4 | 1.03 | 607 | 319 | 0.53 |
| First frame, wall | 16 | 12 | 0.76 | 85 | 25 | 0.29 |
| First frame, own processor time | 5.6 | 7.2 | 1.29 | 13.7 | 20.1 | 1.46 |
| First collection, wall | 76 | 21 | 0.28 | 405 | 168 | 0.41 |
| First collection, own processor time | 7.8 | 6.1 | 0.78 | 525 | 242 | 0.46 |
| Key press, wall | 0.91 | 0.87 | 0.96 | 1.59 | 1.37 | 0.86 |
| Key press, own processor time | 0.73 | 0.70 | 0.96 | 1.46 | 1.07 | 0.74 |

### What lies behind them

- **The slices do not do the same work in a collection.** The Rust slice keeps each bead's whole printed row and its metadata. The Blood slice keeps only what it draws. That is a choice in the slices, and how much of the difference it explains was not measured.
- **The Blood slice works out every visible row again at each draw,** where the Rust one keeps the rows it can. That too is a choice in the slice. A key press costs no more for it at these sizes.
- **The first frame costs Blood more processor time.** The cause was not looked for.
- **Blood wakes ten times a second when nothing happens.** Its standard library cannot say that a terminal changed size, so the slice has to look. At the typical size that takes 0.9 ms of processor time a second, and the Rust slice takes none. One wake-up costs about 0.08 ms and few presses meet one, so it does not move the key press figures.

## Memory

In MiB, from the runs above.

| What | Size | Rust | Blood | Ratio | 95% interval |
|---|---|---|---|---|---|
| Peak, tree open, after one collection | small | 7.7 | 5.7 | 0.75 | 0.75 to 0.75 |
| | typical | 40.8 | 38.1 | 0.93 | 0.92 to 0.96 |
| | large | 107.8 | 126.4 | 1.17 | 1.09 to 1.23 |
| Peak of a `--json` run | small | 6.3 | 4.6 | 0.72 | 0.71 to 0.75 |
| | typical | 39.8 | 65.9 | 1.66 | 1.51 to 1.66 |
| | large | 267.7 | 315.5 | 1.18 | 1.11 to 1.22 |

Blood starts lower and loses its lead as there is more to read.

### Where the peak comes from

With the tree open at the typical size, in MiB. These are separate runs, 10 a side.

| Part of the peak | Rust | Blood |
|---|---|---|
| The program before it reads anything | 7.4 | 5.2 |
| Added by reading the trackers and `herdr` | 33.5 | 33.2 |
| Added by building the trees | none | none |
| Whole peak | 40.9 | 38.3 |

**The peak comes while the trackers are being read.** The thread that builds the trees then has less than 0.1 MiB to its name on either side. The Blood slice builds every tree again at each change, where the Rust one keeps those that did not move. That does not raise this peak. A refresh might show it, and neither slice has a key for one.

**In Blood, the largest blocks at the peak are often one listing held twice.** The slice reads all a command prints, then copies it into text before it lets the first copy go. The largest listing is 11.2 MiB, so for that moment it takes 22.5 MiB. This is a choice in the slice, because the standard library can turn the bytes into text without a copy. The Rust slice makes no copy. What the peak would be without it was not measured. It may fall little, because parsing the same listing asks for about as much a moment later.

### What is held afterwards

Once the tree has settled at the typical size, in MiB. The first two rows are part of what is held, and the rest is mostly memory that was freed and not given back.

| What | Rust | Blood |
|---|---|---|
| Files: the executable and its libraries | 5.8 | 3.6 |
| Still in use, as asked of `malloc` | 28.6 | 10.0 |
| Held | 38.4 | 37.8 |

**Blood has about a third as much in use, and holds the same.** Around 24 MiB of what it holds has been freed. Both executables use the C library's `malloc`, which keeps freed memory in pools to use again. Two of its settings show this, with neither slice changed:

| Size | What | Side | As it is | One pool for all threads | Large blocks mapped apart |
|---|---|---|---|---|---|
| typical | Peak, tree open | Rust | 40.9 | 39.6 | 40.9 |
| | | Blood | 38.3 | 36.5 | 33.3 |
| | Held once settled | Rust | 38.4 | 36.6 | 37.7 |
| | | Blood | 37.8 | 22.8 | 18.1 |
| | Peak of a `--json` run | Rust | 39.8 | 38.5 | 39.8 |
| | | Blood | 66.0 | 51.3 | 34.1 |
| large | Peak, tree open | Rust | 111.2 | 105.0 | 105.6 |
| | | Blood | 123.9 | 117.9 | 97.2 |
| | Held once settled | Rust | 107.1 | 102.9 | 104.4 |
| | | Blood | 114.1 | 45.1 | 46.4 |
| | Peak of a `--json` run | Rust | 267.5 | 258.2 | 241.4 |
| | | Blood | 325.4 | 209.5 | 153.0 |

- **`malloc` keeping freed blocks is most of why Blood's `--json` peak is above Rust's.** Rust gains little from either setting, because it still uses most of what it read.
- **Blood would miss the mark with large blocks mapped apart too.** Its peak at the typical size is then 0.81 of Rust's, 0.79 to 0.94, where the mark asks for 0.75.
- **What Blood has in use is lower because the slice keeps less,** as [above](#what-lies-behind-them). That is a difference between the slices.

**Three things were not separated:**

- **The beads kept from the trees built on them, in Blood.** One thread ends up owning both, 9.1 MiB of the 10.0.
- **Why freed memory costs Blood so much more.** Its reading threads stay where Rust's end, it frees more of what it read, and it copies each listing. Any of these could add to it.
- **Why a `--json` run peaks so far above the tree in Blood** at the typical size. The answer it prints there is only 1 MB.

## How noisy they are

**The machine was not quiet.** Nothing else heavy ran, but its processors were about half idle, from 11 to 65% over the runs. Both sides met the same load, because they took turns and the side that went first changed each run. The CSV has the idle share for each run. Short trials of these scripts also ran beside some of the small runs and the first of the large ones.

| Figure | How far to trust it |
|---|---|
| Peak memory, small and typical | Firm. A second sitting gave 0.94 at the typical size, where this one gave 0.93. |
| Peak memory, large | Blood's readings run from 115 to 140 MiB. A second sitting of 5 runs gave a ratio of 1.11, 0.94 to 1.17, so read it as "no lower than Rust". |
| `--json` and the first collection | The direction is firm at the typical and large sizes. The ratio is good to about 0.1. |
| Key press, wall | Too noisy to say that Blood is faster. It is no slower within the noise. |
| First frame | Rough. The ratio of processor time runs from 1.15 to 2.58. |

## What was not measured

- **The edit, check and test loop.** [`loop.py`](loop.py) and the nine edits in it, with three more that do not compile, are here and have never been run.
- **Clean builds,** which `loop.py` would also take.
- **A refresh,** since neither slice has a key for one.
- **A real tracker.** The dataset's `bd` and `herdr` are scripts that print a file.

## Repeating the figures

These need Linux, glibc, gcc, GNU time, Python 3, cargo and `blood 0.0.28`. Run them from the repository root with nothing else heavy on the machine. Rows are added to the CSVs in `results/`, so delete those first.

```bash
work=$(mktemp -d)
trial/comparison/build.sh "$work"
trial/comparison/speed.sh "$work" typical:10 small:10 large:10
trial/comparison/held.sh "$work" typical:10 large:5
trial/comparison/speed.py compare trial/comparison/results/speed.csv
trial/comparison/held.py compare trial/comparison/results/held.csv
```

`compare` prints every figure with its range, and run on the CSVs here it prints the ones above. `speed.py --help` and `held.py --help` say what each part measures.

This shows which large blocks Blood has at its peak, and which calls asked for them. It uses a `--json` run, and the blocks differ from run to run. The first command builds the same slice with its symbols kept.

```bash
(cd trial/blood-slice && blood --db "$work/store" build --symbols bdi.main -o "$work/blood-symbols")
trial/comparison/large-blocks.py --dataset "$work/typical" --counter "$work/who-allocates.so" "$work/blood-symbols"
```
