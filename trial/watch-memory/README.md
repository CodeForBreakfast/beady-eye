# Memory that `bdi watch` uses in daily use

**These readings cover about 11 hours, not 24.** They were ended early. The watcher also restarted twice on the way, each time on a newer version, so they are three separate stretches and not one.

A watcher in daily use was read every five minutes on 2026-12-31, on an Intel Core Ultra 9 285H with 62 GB of memory, running Linux.

## Settled memory and growth

Memory is the watcher process's resident memory plus what it had in swap. Each figure leaves out the first reading of its file.

| Version | Sampled for | Settled (median) | Range | First hour | Last hour |
|---|---|---|---|---|---|
| 0.56.0 | 1 h 55 min | 360 MiB | 349 to 383 MiB | 359 MiB | 362 MiB |
| 0.56.1-rc.1 | 1 h 15 min | 371 MiB | 353 to 416 MiB | 364 MiB | 374 MiB |
| 0.57.0 | 7 h 40 min | 441 MiB | 421 to 459 MiB | 433 MiB | 434 MiB |

- **0.57.0 is the nearest version to the slices.** They copy commit `6eb70d5d`, which comes after 0.57.0.
- **0.56.0 is close to the commit the whole-product baseline measured.** It had been running for 45 hours when the reading began. It grew by 3 MiB between the first and last hour of its stretch, which is well inside its range.
- **The gap between 0.56.0 and 0.57.0 does not show that the newer version uses more.** The stretches ran at different times under different load.
- **The longest stretch shows no steady growth.** It is of 0.57.0, read from the moment that version started.
- **In the two shorter stretches the first and last hours overlap,** so they say little about growth.
- **Nothing here says what 24 hours would show.**

The unit's cgroup also counts the commands the watcher runs and the page cache charged to it. Its median was 544 MiB for 0.56.0 and 598 MiB for 0.57.0.

## Readings

- [`readings-0.56.0.csv`](readings-0.56.0.csv), from 10:49 to 12:44 UTC.
- [`readings-0.56.1-rc.1.csv`](readings-0.56.1-rc.1.csv), from 12:49 to 14:05 UTC.
- [`readings-0.57.0.csv`](readings-0.57.0.csv), from 14:10 to 21:50 UTC.

Process columns are in KiB and cgroup columns in bytes. The peak columns count from when the watcher started, not from when the reading began.

## Repeating the readings

With a watcher running as a systemd user unit, here `bdi-watch`:

```bash
systemd-run --user --unit=bdi-trial-sample "$(command -v bash)" \
  "$PWD/trial/watch-memory/sample.sh" bdi-watch "$HOME/readings.csv"
```

It reads for 24 hours. A restart of the watcher starts the 24 hours again in a new file and keeps the earlier one beside it.
