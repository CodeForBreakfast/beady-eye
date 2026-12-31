#!/usr/bin/env python3
"""Say which large blocks an executable had when it had most, in one `--json` run.

    gcc -O2 -shared -fPIC who-allocates.c -o who-allocates.so
    large-blocks.py --dataset DIR --counter who-allocates.so EXECUTABLE

It prints each block of 256 KiB or more that was live when the memory asked for
was at its highest, as far as those blocks show it, with the thread it belongs to
and the calls that asked for it, nearest first. The executable needs its symbols,
which Blood leaves out unless it builds with `--symbols`.
"""

import argparse
import bisect
import os
import re
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.join(os.path.dirname(os.path.realpath(__file__)), "../baseline"))
import timings  # noqa: E402

MIB = 1 << 20


def functions_of(executable):
    printed = subprocess.run(["nm", "-C", "--defined-only", executable], capture_output=True, text=True, check=True)
    found = (re.fullmatch(r"([0-9a-f]+) [tTwW] (.*)", line) for line in printed.stdout.splitlines())
    return sorted((int(line[1], 16), re.sub(r"[_$][0-9a-f]{16,}.*", "", line[2])) for line in found if line)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--dataset", required=True)
    parser.add_argument("--counter", required=True)
    parser.add_argument("executable")
    opts = parser.parse_args()
    executable = os.path.realpath(opts.executable)
    environment, directory = timings.environment_of(os.path.realpath(opts.dataset))
    functions = functions_of(executable)
    starts = [start for start, _ in functions]

    def name_of(call):
        where, at = call.rsplit("+", 1)
        return functions[bisect.bisect_right(starts, int(at, 16)) - 1][1] if where == executable else None

    with tempfile.TemporaryDirectory() as scratch:
        log = os.path.join(scratch, "log")
        subprocess.run([executable, "--json"], cwd=directory, stdout=subprocess.DEVNULL, check=True,
                       env={**environment, b"LD_PRELOAD": os.path.realpath(opts.counter).encode(),
                            b"WHO_ALLOCATES": os.path.join(scratch, "counts").encode(), b"LARGE_BLOCKS": log.encode()})
        with open(log) as kept:
            lines = [line.split() for line in kept]
    blocks, most, then = [], 0, []
    for came, thread, size, live, *calls in lines:
        size, live = int(size), int(live)
        if came == "-":
            blocks.remove(next(block for block in blocks if block[0] == size))
            continue
        blocks.append((size, thread, calls))
        if live + size > most:
            most, then = live + size, list(blocks)
    print(f"{most / MIB:.1f} MiB asked for at the most")
    for size, thread, calls in sorted(then, reverse=True):
        print(f"\n{size / MIB:.2f} MiB, thread {thread}")
        for name in [name for name in map(name_of, calls) if name][:12]:
            print(f"    {name[:110]}")


if __name__ == "__main__":
    main()
