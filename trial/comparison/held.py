#!/usr/bin/env python3
"""Say what memory each executable holds with the tree open, taking turns.

    gcc -O2 -shared -fPIC who-allocates.c -o who-allocates.so
    held.py take --size typical --dataset DIR --out held.csv --counter who-allocates.so \\
        --side rust EXECUTABLE FRAME_END --side blood EXECUTABLE FRAME_END
    held.py compare held.csv

Every run opens the tree five ways:

nothing to read   on a copy of the dataset whose config names one project, in a
                  directory that is not there, so what is held is the program, its
                  libraries and a screen that says so
as it is          on the dataset, as `speed.py` does
one arena         on the dataset, with glibc told to keep one pool of memory for
                  all threads, where it otherwise gives threads pools of their own
blocks apart      on the dataset, with glibc told to map every block of 128 KiB or
                  more by itself, and so to give it back as soon as it is freed
counted           on the dataset, with `who-allocates.c` counting what malloc gave
                  and was not handed back, by the thread that asked for it

All but the last read from the kernel, once the tree has settled, the peak, what
is held, and how much of that is private memory (heap and stacks) and how much is
files (the executable and its libraries, which other processes may share). They
then take the peak of one `--json` run in the same way.

The last tells three kinds of thread apart. The main thread draws. The thread that
builds the trees is the one still there at the end which has most to its name. All
the others read the trackers and herdr, or wait for a signal. Its own bookkeeping
slows the run and takes memory, so nothing else is read from it.
"""

import argparse
import csv
import os
import re
import shutil
import struct
import sys
import tempfile

import speed
import timings  # found by way of speed


def with_nothing_to_read(dataset, copy):
    shutil.copytree(dataset, copy, symlinks=True)
    config = os.path.join(copy, "home/.config/beady-eye/config.toml")
    with open(config) as kept:
        tables = re.split(r"(?m)^(?=\[)", kept.read())
    left = [table for table in tables if not table.startswith("[[projects]]")]
    with open(config, "w") as kept:
        kept.write('[[projects]]\nname = "nowhere"\npath = "/nowhere"\nprefix = "now"\n\n' + "".join(left))


def held(side, environment, directory):
    terminal = timings.Terminal(side, environment, directory)
    try:
        first = terminal.frame() or sys.exit("it drew no frame")
        yield "held at the first frame, MiB", timings.status_kib(terminal.pid, "VmRSS") / 1024
        terminal.settle(timings.COLLECTION_SETTLES, first)
        for what, field in [("peak, MiB", "VmHWM"), ("held, MiB", "VmRSS"),
                            ("held in private memory, MiB", "RssAnon"),
                            ("held in files, MiB", "RssFile")]:
            yield what, timings.status_kib(terminal.pid, field) / 1024
    finally:
        terminal.stop()
    yield from speed.memory_run(side, environment, directory)


# As `struct counts` in who-allocates.c begins.
TOTALS, THREAD = struct.Struct("3q"), struct.Struct("4q")
MIB = 1 << 20


def counted(side, environment, directory, counter):
    with tempfile.NamedTemporaryFile() as counts:
        terminal = timings.Terminal(side, {**environment, b"LD_PRELOAD": counter.encode(),
                                           b"WHO_ALLOCATES": counts.name.encode()}, directory)
        try:
            terminal.settle(timings.COLLECTION_SETTLES, terminal.frame() or sys.exit("it drew no frame"))
            still_there = {int(task) for task in os.listdir(f"/proc/{terminal.pid}/task")}
        finally:
            terminal.stop()
        said = counts.read()
    count, live, peak = TOTALS.unpack_from(said)
    threads = [THREAD.unpack_from(said, TOTALS.size + THREAD.size * i) for i in range(count)]
    drawing = next(thread for thread in threads if thread[0] == terminal.pid)
    building = max((thread for thread in threads if thread is not drawing and thread[0] in still_there),
                   key=lambda thread: thread[1])
    for when, whole, field in [("at the peak", peak, 2), ("once settled", live, 1)]:
        yield f"live {when}, MiB", whole / MIB
        yield f"live {when}, asked for by the main thread, MiB", drawing[field] / MIB
        yield f"live {when}, asked for by the thread that builds the trees, MiB", building[field] / MIB
        yield f"live {when}, asked for by the threads that read, MiB", \
            (whole - drawing[field] - building[field]) / MIB


def take(opts):
    dataset = os.path.realpath(opts.dataset)
    sides = speed.sides_of(opts)
    with tempfile.TemporaryDirectory() as scratch:
        bare = os.path.join(scratch, "bare")
        with_nothing_to_read(dataset, bare)
        environment, directory = timings.environment_of(dataset)
        ways = {"nothing to read": (held, *timings.environment_of(bare)),
                "as it is": (held, environment, directory),
                "one arena": (held, {**environment, b"MALLOC_ARENA_MAX": b"1"}, directory),
                "blocks apart": (held, {**environment, b"MALLOC_MMAP_THRESHOLD_": b"131072"}, directory),
                "counted": (counted, environment, directory, os.path.realpath(opts.counter))}
        new = not os.path.exists(opts.out)
        with open(opts.out, "a", newline="") as kept:
            rows = csv.writer(kept, lineterminator="\n")
            if new:
                rows.writerow(speed.COLUMNS)
            for run in range(opts.runs + 1):
                for way, (reading, *given) in ways.items():
                    for name, side in sides if run % 2 else sides[::-1]:
                        readings = list(reading(side, *given))
                        if run:
                            rows.writerows([opts.size, way, name, run, what, f"{value:.3f}"]
                                           for what, value in readings)


if __name__ == "__main__":
    speed.main(take, __doc__, lambda taking: taking.add_argument("--counter", required=True))
