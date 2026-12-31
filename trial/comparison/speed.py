#!/usr/bin/env python3
"""Time several executables against one invented dataset, taking turns.

    speed.py take --size typical --dataset DIR --out readings.csv \\
        --side rust EXECUTABLE FRAME_END --side blood EXECUTABLE FRAME_END
    speed.py compare readings.csv

Each run times every side once, one straight after the other, and the side that
goes first changes from run to run. The parts are those of
`../baseline/timings.py`, whose code does the timing, less the refresh, which
neither slice has a key for. There are two more:

memory  peak memory of one `--json` run, as GNU time gives it. That is the larger
        of the executable's and any command's it ran, and no stand-in for bd or
        herdr takes more than a few MiB
idle    the tree left alone for two seconds once it has settled: processor time
        and how often a thread was woken

`compare` puts the second side over the first for each figure. A run counts once,
as the median of its readings, and the interval is where the middle 95 % of
20,000 bootstrap resamples of the runs put the ratio of the medians.
"""

import argparse
import collections
import csv
import os
import random
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, os.path.join(os.path.dirname(os.path.realpath(__file__)), "../baseline"))
import timings  # noqa: E402

LEFT_ALONE = 2
RESAMPLES = 20_000
COLUMNS = ["size", "part", "side", "run", "what", "value"]


def times_woken(pid):
    woken = 0
    for task in os.listdir(f"/proc/{pid}/task"):
        with open(f"/proc/{pid}/task/{task}/status") as status:
            woken += next(int(line.split()[1]) for line in status
                          if line.startswith("voluntary_ctxt_switches:"))
    return woken


def memory_run(opts, environment, directory):
    gnu_time = shutil.which("time") or sys.exit("GNU time is not on the PATH")
    with tempfile.NamedTemporaryFile("r") as said:
        subprocess.run([gnu_time, "-f", "%M", "-o", said.name, opts.executable, "--json"],
                       env=environment, cwd=directory, stdin=subprocess.DEVNULL,
                       stdout=subprocess.DEVNULL, check=True)
        yield "peak memory of a --json run, MiB", int(said.read()) / 1024


def idle_run(opts, environment, directory):
    terminal = timings.Terminal(opts, environment, directory)
    try:
        first = terminal.frame() or sys.exit("it drew no frame")
        terminal.settle(timings.COLLECTION_SETTLES, first)
        own, woken = timings.own_processor_time(terminal.pid), times_woken(terminal.pid)
        time.sleep(LEFT_ALONE)
        yield "left alone, own processor time per second", \
            (timings.own_processor_time(terminal.pid) - own) * 1000 / LEFT_ALONE
        yield "left alone, wake-ups per second", (times_woken(terminal.pid) - woken) / LEFT_ALONE
    finally:
        terminal.stop()


PARTS = {**timings.PARTS, "memory": memory_run, "idle": idle_run}


def sides_of(opts):
    return [(name, argparse.Namespace(executable=os.path.realpath(path), frame_end=ends,
                                      argument=[], refresh="", key="j",
                                      presses=opts.presses, show=False))
            for name, path, ends in opts.side]


def take(opts):
    environment, directory = timings.environment_of(os.path.realpath(opts.dataset))
    sides = sides_of(opts)
    new = not os.path.exists(opts.out)
    with open(opts.out, "a", newline="") as kept:
        rows = csv.writer(kept, lineterminator="\n")
        if new:
            rows.writerow(COLUMNS)
        # The first run finds the files cold, so nothing is kept from it.
        for run in range(opts.runs + 1):
            turn = sides if run % 2 else sides[::-1]
            for part in opts.part:
                for name, side in turn:
                    idle, ticks = timings.machine_time()
                    readings = list(PARTS[part](side, environment, directory))
                    idle_after, ticks_after = timings.machine_time()
                    readings.append(("machine idle, %",
                                     100 * (idle_after - idle) / (ticks_after - ticks)))
                    if part == "split":
                        said = dict(readings)
                        readings.append(("wall, less while bd or herdr was running",
                                         said["wall, watched"] - said["bd or herdr was running"]))
                    if run:
                        rows.writerows([opts.size, part, name, run, what, f"{value:.3f}"]
                                       for what, value in readings)
            kept.flush()


def interval(first, second):
    chance = random.Random(0)
    ratios = sorted(
        statistics.median(chance.choices(second, k=len(second))) /
        max(statistics.median(chance.choices(first, k=len(first))), 1e-9)
        for _ in range(RESAMPLES))
    return ratios[RESAMPLES // 40], ratios[-RESAMPLES // 40]


def compare(opts):
    taken = collections.defaultdict(lambda: collections.defaultdict(lambda: collections.defaultdict(list)))
    sides = []
    with open(opts.readings, newline="") as kept:
        for row in csv.DictReader(kept):
            if row["side"] not in sides:
                sides.append(row["side"])
            taken[row["size"], row["part"], row["what"]][row["side"]][row["run"]].append(float(row["value"]))
    first, second = sorted(sides, reverse=True)
    print(f"| Size | Part | What | Runs | {first}, median and range of runs | {second}, median and range of runs "
          f"| {second} / {first} | 95% interval |")
    print("|---|---|---|---|---|---|---|---|")
    for (size, part, what), by_side in taken.items():
        a, b = ([statistics.median(of_run) for of_run in by_side[side].values()] for side in (first, second))
        said = [f"{statistics.median(x):.2f} ({min(x):.2f} to {max(x):.2f})" for x in (a, b)]
        if statistics.median(a) > 0:
            low, high = interval(a, b)
            ratio = f"{statistics.median(b) / statistics.median(a):.2f} | {low:.2f} to {high:.2f}"
        else:
            ratio = "- | -"
        print(f"| {size} | {part} | {what} | {len(a)} | {said[0]} | {said[1]} | {ratio} |")


def main(take=take, said=__doc__, also=lambda taking: None):
    parse = argparse.ArgumentParser(description=said,
                                    formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parse.add_subparsers(required=True)
    taking = commands.add_parser("take")
    taking.add_argument("--size", required=True, help="the dataset's size, for the CSV")
    taking.add_argument("--dataset", required=True)
    taking.add_argument("--out", required=True)
    taking.add_argument("--side", required=True, nargs=3, action="append",
                        metavar=("NAME", "EXECUTABLE", "FRAME_END"))
    taking.add_argument("--part", action="append", choices=PARTS)
    taking.add_argument("--runs", type=int, default=10)
    taking.add_argument("--presses", type=int, default=100)
    also(taking)
    taking.set_defaults(do=take)
    comparing = commands.add_parser("compare")
    comparing.add_argument("readings")
    comparing.set_defaults(do=compare)
    opts = parse.parse_args()
    if opts.do is take and not opts.part:
        opts.part = list(PARTS)
    opts.do(opts)


if __name__ == "__main__":
    main()
