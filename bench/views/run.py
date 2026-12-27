#!/usr/bin/env python3
"""Open views of one bead on several builds of bdi, and sample what each costs.

    bench/views/run.py --out DIR --minutes 60 --root PROJECT:BEAD \\
        before=/path/to/bdi after=/path/to/other/bdi

Each view runs in a pty nobody types in, reads through whatever watcher this
machine already runs, and takes reports on a socket of its own, so nothing
that is running is touched. Nothing is written to any tracker.

Every minute it reads each view's CPU, the CPU of the commands it started,
finished or still running, and its resident memory. Beside them it reads the tree once with the first build,
for how many of its beads changed in that minute and how many of its agents
were working. That read is its own process and counts towards no view.

`samples.csv` holds each minute. The summary gives each view's share of one
core, its own and its commands' apart and together, over the whole run, over
the minutes at whose two ends the tree read the same and no agent worked, and
over the minutes with an agent working at either end. An agent that worked
only between two readings is not seen. A minute at either end of which a
project or an agent session gave no answer counts only towards the whole run.

`--keys LABEL=t` presses keys in one view once it has opened: `t` hides the
band under the forest.
"""

import argparse
import collections
import csv
import ctypes
import fcntl
import json
import os
import pty
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time

LINUX = sys.platform.startswith("linux")
TICK = os.sysconf("SC_CLK_TCK")
SIZE = (50, 180)
# How long a view started here may take to go after SIGTERM.
STOP_PATIENCE = 10

if not LINUX:
    LIBPROC = ctypes.CDLL("/usr/lib/libproc.dylib")
    timebase = (ctypes.c_uint32 * 2)()
    ctypes.CDLL("/usr/lib/libSystem.dylib").mach_timebase_info(ctypes.byref(timebase))
    SECONDS_PER_TICK = timebase[0] / timebase[1] / 1e9


def children_of(pid):
    if LINUX:
        found = []
        for process in filter(str.isdigit, os.listdir("/proc")):
            try:
                # A process may name itself in bytes that are no text.
                with open(f"/proc/{process}/stat", errors="replace") as stat:
                    if int(stat.read().rsplit(")", 1)[1].split()[1]) == pid:
                        found.append(int(process))
            except OSError:
                continue
        return found
    held = (ctypes.c_int * 256)()
    return list(held[:LIBPROC.proc_listchildpids(pid, held, ctypes.sizeof(held))])


def usage(pid):
    """(own CPU s, its commands' CPU s, resident kB), or nothing once it has
    gone. A command's time passes to `finished` when bdi reaps it, so the sum
    counts it once whether it is still running or not."""
    while mine := usage_of_one(pid):
        own, finished, rss = mine
        running = [used for used in map(usage, children_of(pid)) if used]
        after = usage_of_one(pid)
        # One reaped meanwhile may be in neither, so both are read again.
        if after and after[1] == finished:
            return own, finished + sum(u[0] + u[1] for u in running), rss
    return None


def usage_of_one(pid):
    """(own CPU s, its finished children's CPU s, resident kB), or nothing once
    it has gone."""
    if LINUX:
        try:
            with open(f"/proc/{pid}/stat", errors="replace") as stat, \
                    open(f"/proc/{pid}/status", errors="replace") as status:
                fields = stat.read().rsplit(")", 1)[1].split()
                # One that has ended and is not yet reaped holds no memory.
                rss = next((int(l.split()[1]) for l in status if l.startswith("VmRSS")), 0)
        except OSError:
            return None
        utime, stime, cutime, cstime = (int(x) / TICK for x in fields[11:15])
        return utime + stime, cutime + cstime, rss
    held = (ctypes.c_uint64 * 32)()
    if LIBPROC.proc_pid_rusage(pid, 1, ctypes.byref(held)):
        return None
    # rusage_info_v1: a 16-byte uuid, then user and system time, two wakeup
    # counts, pageins, wired, resident, footprint, two instants, and the
    # children's user and system time.
    own, children = held[2] + held[3], held[12] + held[13]
    return own * SECONDS_PER_TICK, children * SECONDS_PER_TICK, held[8] // 1024


class View:
    """One bdi in a pty of its own, drained from `drain` for as long as it runs.

    Starting one forks this process, and a child forked while another thread
    runs can hang on a lock that thread held. So every view is started before
    any is drained."""

    def __init__(self, label, binary, root, sockets, env=None, config=None):
        self.label = label
        self.heard = []
        self.ended = False
        pid, self.fd = pty.fork()
        if pid == 0:
            config = ["--config", config] if config else []
            # A build that cannot be started ends here, not in the clean-up
            # that is the parent's.
            try:
                signal.signal(signal.SIGTERM, signal.SIG_DFL)
                # The size is set from outside before bdi reads it.
                time.sleep(0.3)
                os.execvpe(binary, [binary, *config, "--socket", f"{sockets}/{label}.sock", root],
                           {**(os.environ if env is None else env), "TERM": "xterm-256color"})
            finally:
                os._exit(127)
        self.pid = pid
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", *SIZE, 0, 0))
        self.reader = threading.Thread(target=self._read, daemon=True)

    def drain(self):
        self.reader.start()

    def _read(self):
        while True:
            try:
                got = os.read(self.fd, 1 << 16)
            except OSError:
                return
            if not got:
                return
            at = time.time()
            for hear in self.heard:
                hear(at, got)

    def press(self, keys):
        os.write(self.fd, keys.encode())

    def has_ended(self):
        self.ended = self.ended or os.waitpid(self.pid, os.WNOHANG)[0] != 0
        return self.ended

    def stop(self):
        if self.has_ended():
            return
        os.kill(self.pid, signal.SIGTERM)
        until = time.time() + STOP_PATIENCE
        while time.time() < until:
            if self.has_ended():
                return
            time.sleep(0.05)
        os.kill(self.pid, signal.SIGKILL)
        os.waitpid(self.pid, 0)


def stop_where_one_has_ended(views):
    ended = [view.label for view in views if view.has_ended()]
    if ended:
        sys.exit(f"{', '.join(ended)} stopped by itself")


def builds_named(parse, views):
    """Each build's label and binary, refused where two share a label or one
    cannot name its view's socket."""
    builds = [view.split("=", 1) for view in views]
    if any(len(build) != 2 for build in builds):
        parse.error("each view is LABEL=BINARY")
    if len({label for label, _ in builds}) != len(builds):
        parse.error("each view needs a label of its own")
    if any(not label or "/" in label for label, _ in builds):
        parse.error("a label names its view's socket, so it must be one file name")
    return builds


def tree_now(binary, root):
    """Each bead of the trees that hold the root, by its key, with everywhere
    it hangs, and how many of their agents work, or nothing where any project,
    tree or agent session gave no answer, or a project's latest writes are
    missing from it."""
    project, bead = root.split(":", 1)
    try:
        ran = subprocess.run([binary, "--json", "--all", root], capture_output=True, text=True,
                             timeout=30)
        answer = json.loads(ran.stdout)
        trees, agents = answer["trees"], answer["agents"]
        silent = "not-answering" in [agents["state"], *(s["state"] for s in agents["sessions"])]
        unread = any(tree["tracker"] != "ok" for tree in trees)
        if answer["failed_projects"] or answer["behind_the_journal"] or unread or silent:
            return None
    except (ValueError, KeyError, subprocess.TimeoutExpired):
        return None
    beads, working = {}, set()
    hangs = collections.defaultdict(set)
    for tree in trees:
        nodes = tree["nodes"]
        if not any((n["project"], n["id"]) == (project, bead) for n in nodes):
            continue
        path = []
        for node in nodes:
            key = node["project"], node["id"]
            path = [*path[:node["depth"]], key]
            hangs[key].add((*path, node["edge"]))
            agent = node.get("agent")
            if agent and agent["pane_status"] == "working":
                working.add(tuple(agent["pane"].values()))
            said = {k: v for k, v in node.items() if k not in ("depth", "edge")}
            beads[node["project"], node["id"]] = json.dumps(said, sort_keys=True)
    placed = {key: (said, hangs[key]) for key, said in beads.items()}
    return (placed, len(working)) if placed else None


def share(minutes, label):
    """Own and children's CPU over `minutes`, each as a percentage of a core."""
    if not minutes:
        return None
    took, own, children = (sum(m["used"][label][at] for m in minutes)
                           for at in ("seconds", "own", "children"))
    return 100 * own / took, 100 * children / took


def main():
    parse = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    parse.add_argument("--out", required=True)
    parse.add_argument("--root", required=True, metavar="PROJECT:BEAD")
    parse.add_argument("--minutes", type=int, default=60)
    parse.add_argument("--warm-up", type=int, default=60, metavar="SECONDS")
    parse.add_argument("--keys", action="append", default=[], metavar="LABEL=KEYS")
    parse.add_argument("views", nargs="+", metavar="LABEL=BINARY")
    opts = parse.parse_args()
    builds = builds_named(parse, opts.views)
    keys = dict(pressed.split("=", 1) for pressed in opts.keys)
    os.makedirs(opts.out)
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))

    views, minutes = [], []
    try:
        with tempfile.TemporaryDirectory(prefix="bdiv", dir="/tmp") as sockets, \
                open(f"{opts.out}/samples.csv", "w", newline="") as kept:
            rows = csv.writer(kept)
            rows.writerow(["ended", "seconds", "view", "own_cpu_s", "children_cpu_s",
                           "rss_kb", "beads_changed", "agents_working"])
            for label, binary in builds:
                views.append(View(label, binary, opts.root, sockets))
            for view in views:
                view.drain()
            time.sleep(opts.warm_up)
            stop_where_one_has_ended(views)
            for view in views:
                if view.label in keys:
                    view.press(keys[view.label])
            time.sleep(5)
            tree = tree_now(builds[0][1], opts.root)
            before = {v.label: (time.time(), usage(v.pid)) for v in views}
            due = time.time()
            for _ in range(opts.minutes):
                due += 60
                time.sleep(max(0, due - time.time()))
                stop_where_one_has_ended(views)
                now = {v.label: (time.time(), usage(v.pid)) for v in views}
                after = tree_now(builds[0][1], opts.root)
                changed = working = None
                if after and tree:
                    changed = sum(after[0].get(bead) != tree[0].get(bead)
                                  for bead in after[0].keys() | tree[0].keys())
                    working = max(after[1], tree[1])
                minute = {"changed": changed, "working": working, "used": {}}
                for label, (at, (own, children, rss)) in now.items():
                    then, (was_own, was_children, _) = before[label]
                    used = {"seconds": at - then, "own": own - was_own,
                            "children": children - was_children, "rss": rss}
                    minute["used"][label] = used
                    rows.writerow([round(at, 1), round(used["seconds"], 2), label,
                                   round(used["own"], 3), round(used["children"], 3),
                                   rss, changed, working])
                kept.flush()
                minutes.append(minute)
                tree, before = after, now
    finally:
        for view in views:
            view.stop()

    kinds = {
        "all": minutes,
        "no change seen": [m for m in minutes if m["changed"] == 0 and m["working"] == 0],
        "agents seen working": [m for m in minutes if m["working"]],
    }
    print(f"{'minutes':<26}{'view':<16}{'own %':>8}{'commands %':>12}{'both %':>8}{'last rss MB':>13}")
    for kind, among in kinds.items():
        for label, _ in builds:
            used = share(among, label)
            if used:
                own, children = used
                minutes_seen = f"{kind} ({len(among)})"
                rss = among[-1]["used"][label]["rss"] / 1024
                print(f"{minutes_seen:<26}{label:<16}{own:>8.2f}{children:>12.2f}"
                      f"{own + children:>8.2f}{rss:>13.0f}")


if __name__ == "__main__":
    main()
