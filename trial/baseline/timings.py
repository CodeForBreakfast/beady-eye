#!/usr/bin/env python3
"""Time an executable against the invented dataset, with nothing else running.

    timings.py take --size typical --dataset DIR --out readings.csv EXECUTABLE
    timings.py summarise readings.csv

`DIR` is a dataset that `invented-dataset` wrote. The executable has to do what
`docs/invented-dataset.md` asks of one: print its answer to `--json`, or draw
the tree on a terminal.

`take` adds a row to the CSV for each reading. The parts, chosen with `--part`:

json    one `--json` run: wall time, and the executable's own processor time
split   the same run watched, for how much of it bd or herdr was running, and
        how much only another command, such as git
tree    the tree on a terminal of 180 columns by 50 rows: the first frame, the
        first collection, peak memory, a refresh, and each press of a key

A processor time is the executable's own, without the commands it starts. Each
part also says how idle the machine's processors were while it ran.

A frame is complete once a sequence `--frame-end` matches has arrived. The
default is what ratatui writes after a frame's cells. An executable that ends
its frames some other way needs its own.
"""

import argparse
import collections
import csv
import fcntl
import os
import pty
import re
import select
import signal
import statistics
import struct
import subprocess
import sys
import termios
import time

ROWS, COLUMNS = 50, 180
RATATUI_ENDS_A_FRAME = r"\x1b\[\?25[lh]"
# Silence that ends an answer to a key, and one that ends a collection.
KEY_SETTLES = 0.02
COLLECTION_SETTLES = 0.3
# The share of a processor below which it counts as asleep.
ASLEEP = 0.01
GIVING_UP = 60


def environment_of(dataset):
    """What the dataset's `run` gives an executable, asked of `run` itself, so
    that its own start is not in any time."""
    run = ["sh", f"{dataset}/run"]
    said = subprocess.run([*run, "env", "-0"], capture_output=True, check=True).stdout
    environment = dict(pair.split(b"=", 1) for pair in said.split(b"\0") if pair)
    directory = subprocess.run([*run, "pwd"], capture_output=True, check=True).stdout
    return environment, directory.rstrip(b"\n")


def own_processor_time(pid):
    """Seconds, from the kernel's processor-time clock for that process. It
    keeps the time of threads that have ended and leaves out other processes."""
    return time.clock_gettime(~pid << 3 | 2)


def machine_time():
    """Clock ticks of every processor since the machine started: idle, all."""
    with open("/proc/stat") as stat:
        ticks = [int(field) for field in stat.readline().split()[1:9]]
    return ticks[3] + ticks[4], sum(ticks)


def status_kib(pid, field):
    with open(f"/proc/{pid}/status") as status:
        return next(int(line.split()[1]) for line in status if line.startswith(f"{field}:"))


def commands_running(pid):
    """The name of each command a process has started and not yet cleared up,
    by the command's own process."""
    names = {}
    for task in os.listdir(f"/proc/{pid}/task"):
        try:
            with open(f"/proc/{pid}/task/{task}/children") as children:
                for child in children.read().split():
                    with open(f"/proc/{child}/comm") as comm:
                        names[child] = comm.read().strip()
        except OSError:
            continue
    return names


def answer(command, environment, directory):
    """One run to its end, with what it prints thrown away."""
    began = time.monotonic()
    running = subprocess.Popen(command, env=environment, cwd=directory, stdin=subprocess.DEVNULL,
                               stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    os.waitid(os.P_PID, running.pid, os.WEXITED | os.WNOWAIT)
    wall = time.monotonic() - began
    own = own_processor_time(running.pid)
    refused = running.stderr.read().decode(errors="replace")
    if running.wait() != 0:
        sys.exit(f"{command} failed: {refused}")
    return wall, own


def json_run(opts, environment, directory):
    wall, own = answer([opts.executable, "--json"], environment, directory)
    yield "wall", wall * 1000
    yield "own processor time", own * 1000


def split_run(opts, environment, directory):
    """Looks every half millisecond or so for a command the run has started."""
    began = last = time.monotonic()
    running = subprocess.Popen([opts.executable, "--json"], env=environment, cwd=directory,
                               stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
    tracker, other = 0, 0
    # Kept once seen, because a stand-in ends by becoming `cat`.
    asked = set()
    while not os.waitid(os.P_PID, running.pid, os.WEXITED | os.WNOWAIT | os.WNOHANG):
        commands = commands_running(running.pid)
        now = time.monotonic()
        asked |= {child for child, name in commands.items() if name in ("bd", "herdr")}
        if asked & commands.keys():
            tracker += now - last
        elif commands:
            other += now - last
        last = now
        time.sleep(0.0003)
    whole = time.monotonic() - began
    if running.wait() != 0:
        sys.exit(f"{opts.executable} --json failed")
    yield "wall, watched", whole * 1000
    yield "bd or herdr was running", tracker * 1000
    yield "only another command was running", other * 1000
    yield "no command was running", (whole - tracker - other) * 1000


class Terminal:
    """An executable drawing on a terminal of our own."""

    def __init__(self, opts, environment, directory):
        self.frame_end = re.compile(opts.frame_end.encode())
        self.heard = b""
        ready, go = os.pipe()
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            try:
                # Held until the terminal has its size.
                os.read(ready, 1)
                os.closerange(3, 64)
                os.chdir(directory)
                os.execve(opts.executable, [opts.executable, *opts.argument], environment)
            finally:
                os._exit(127)
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLUMNS, 0, 0))
        self.began = time.monotonic()
        os.write(go, b"g")
        os.close(ready)
        os.close(go)

    def listen(self, patience):
        """Whether anything came within `patience` seconds, and when."""
        if not select.select([self.fd], [], [], patience)[0]:
            return None
        try:
            got = os.read(self.fd, 1 << 20)
        except OSError:
            got = b""
        if not got:
            sys.exit(f"it stopped by itself, having said {self.heard[-2000:]!r}")
        self.heard += got
        return time.monotonic()

    def press(self, key):
        while self.listen(0):
            pass
        self.heard = b""
        own = own_processor_time(self.pid)
        at = time.monotonic()
        os.write(self.fd, key)
        return at, own

    def frame(self, patience=GIVING_UP):
        """When the first frame since the last key was complete."""
        until = time.monotonic() + patience
        while (left := until - time.monotonic()) > 0:
            at = self.listen(left)
            if at and self.frame_end.search(self.heard):
                return at
        return None

    def settle(self, silence, last):
        """When the last output came, once `silence` seconds have passed in
        which it wrote nothing, all but slept, and ended with no command of its
        own running."""
        until = time.monotonic() + GIVING_UP
        while time.monotonic() < until:
            own = own_processor_time(self.pid)
            at = self.listen(silence)
            if at:
                last = at
                continue
            worked = own_processor_time(self.pid) - own
            if worked < silence * ASLEEP and not commands_running(self.pid):
                return last
        sys.exit("it never settled")

    def stop(self):
        os.kill(self.pid, signal.SIGKILL)
        os.waitpid(self.pid, 0)
        os.close(self.fd)


def tree_run(opts, environment, directory):
    terminal = Terminal(opts, environment, directory)
    try:
        first = terminal.frame()
        if first is None:
            sys.exit("it drew no frame")
        own_at_first = own_processor_time(terminal.pid)
        yield "first frame, wall", (first - terminal.began) * 1000
        yield "first frame, own processor time", own_at_first * 1000

        full = terminal.settle(COLLECTION_SETTLES, first)
        yield "first collection, wall from the first frame", (full - first) * 1000
        yield "first collection, own processor time", \
            (own_processor_time(terminal.pid) - own_at_first) * 1000
        yield "peak memory after one collection, MiB", status_kib(terminal.pid, "VmHWM") / 1024
        yield "memory held after one collection, MiB", status_kib(terminal.pid, "VmRSS") / 1024
        if opts.show:
            sys.stderr.buffer.write(terminal.heard)

        # Before the keys, which can scroll everything a refresh redraws away.
        if opts.refresh:
            pressed, own = terminal.press(opts.refresh.encode())
            full = terminal.settle(COLLECTION_SETTLES, terminal.frame() or
                                   sys.exit("the refresh drew nothing"))
            yield "refresh, wall", (full - pressed) * 1000
            yield "refresh, own processor time", (own_processor_time(terminal.pid) - own) * 1000
            yield "peak memory after a refresh too, MiB", status_kib(terminal.pid, "VmHWM") / 1024

        for _ in range(opts.presses):
            pressed, own = terminal.press(opts.key.encode())
            drawn = terminal.frame(patience=1)
            if drawn is None:
                # The last row is reached.
                break
            terminal.settle(KEY_SETTLES, drawn)
            yield "key, wall", (drawn - pressed) * 1000
            yield "key, own processor time", (own_processor_time(terminal.pid) - own) * 1000
    finally:
        terminal.stop()


PARTS = {"json": json_run, "split": split_run, "tree": tree_run}


def take(opts):
    opts.executable = os.path.realpath(opts.executable)
    environment, directory = environment_of(os.path.realpath(opts.dataset))
    new = not os.path.exists(opts.out)
    with open(opts.out, "a", newline="") as kept:
        rows = csv.writer(kept, lineterminator="\n")
        if new:
            rows.writerow(["size", "part", "arguments", "run", "what", "value"])
        # The first run finds the files cold, so nothing is kept from it.
        for run in range(opts.runs + 1):
            for part in opts.part:
                arguments = " ".join(opts.argument) if part == "tree" else ""
                idle, ticks = machine_time()
                readings = list(PARTS[part](opts, environment, directory))
                idle_after, ticks_after = machine_time()
                readings.append(("machine idle, %",
                                 100 * (idle_after - idle) / (ticks_after - ticks)))
                if run:
                    rows.writerows([opts.size, part, arguments, run, what, f"{value:.3f}"]
                                   for what, value in readings)
            kept.flush()


def at_percent(ordered, percent):
    """The nearest-rank percentile, which is always one of the readings."""
    return ordered[max(0, -(-len(ordered) * percent // 100) - 1)]


def summarise(opts):
    readings = collections.defaultdict(list)
    with open(opts.readings, newline="") as kept:
        for row in csv.DictReader(kept):
            key = row["size"], row["part"], row["arguments"], row["what"]
            readings[key].append((int(row["run"]), float(row["value"])))
    print("| Size | Part | What | Runs | Readings | Median | 95th percentile | Middle half | Range |")
    print("|---|---|---|---|---|---|---|---|---|")
    for (size, part, arguments, what), taken in readings.items():
        ordered = sorted(value for _, value in taken)
        runs = len({run for run, _ in taken})
        print(f"| {size} | {' '.join([part, arguments]).strip()} | {what} | {runs} | {len(taken)} "
              f"| {statistics.median(ordered):.2f} | {at_percent(ordered, 95):.2f} "
              f"| {at_percent(ordered, 25):.2f} to {at_percent(ordered, 75):.2f} "
              f"| {ordered[0]:.2f} to {ordered[-1]:.2f} |")


def main():
    parse = argparse.ArgumentParser(description=__doc__,
                                    formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parse.add_subparsers(required=True)
    taking = commands.add_parser("take")
    taking.add_argument("--size", required=True, help="the dataset's size, for the CSV")
    taking.add_argument("--dataset", required=True)
    taking.add_argument("--out", required=True)
    taking.add_argument("--part", action="append", choices=PARTS)
    taking.add_argument("--runs", type=int, default=10)
    taking.add_argument("--presses", type=int, default=100, help="of the key in each tree run, or as many as reach the last row")
    taking.add_argument("--key", default="j")
    taking.add_argument("--refresh", default="\x12", help="empty for an executable that has no such key")
    taking.add_argument("--argument", action="append", default=[], help="given to the tree")
    taking.add_argument("--frame-end", default=RATATUI_ENDS_A_FRAME, metavar="REGEX")
    taking.add_argument("--show", action="store_true", help="write what the tree drew to stderr")
    taking.add_argument("executable")
    taking.set_defaults(do=take)
    summing = commands.add_parser("summarise")
    summing.add_argument("readings")
    summing.set_defaults(do=summarise)
    opts = parse.parse_args()
    if opts.do is take and not opts.part:
        opts.part = list(PARTS)
    opts.do(opts)


if __name__ == "__main__":
    main()
