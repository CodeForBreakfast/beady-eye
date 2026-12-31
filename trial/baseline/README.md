# Baseline: the whole Rust `bdi`

Build and size figures for commit `734ae1cd828fef5fe3084c5d60cab78611560934`, taken on 2026-12-31. They give context for the slices' results and decide no pass mark.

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

## Repeating the figures

Run these in the flake's dev shell with `bd` on the `PATH`, from the repository root, with nothing else heavy on the machine. A time already in `results/` is not taken again, so delete the CSV first.

```bash
for part in clean size rebuild suite waiting; do
  trial/baseline/measure.sh trial/baseline/results ~/.cache/bdi-baseline "$part"
done
```

The `clean` part now takes each build once. The three runs in `results/clean.csv` came from running it three times over.
