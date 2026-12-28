#!/usr/bin/env python3
"""Time how soon a bead's change shows in a view, on several builds of bdi.

    bench/views/promptness.py --changes 20 before=/path/to/bdi after=/path/to/bdi

Makes a scratch tracker and a watcher of its own in a temporary directory, and
opens one view of each build on it, so nothing already running is touched.
Each change gives one bead a new title and tells the watcher, as a bd wrapper
would. What is timed is from bd returning until the title is drawn. Everything
is stopped and removed at the end. Needs `bd` on the PATH.
"""

import argparse
import os
import random
import signal
import socket
import statistics
import string
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from run import View, builds_named, stop_where_one_has_ended

# How long a change is waited for before it counts as never drawn, and how long
# the watcher may take to answer.
PATIENCE = 15


def clean_env(home):
    kept = {k: v for k, v in os.environ.items()
            if not k.startswith(("BEADS_", "BD_", "BDI_", "GIT_", "HERDR_"))}
    return {**kept, "BEADS_ACTOR": "Mira Vance", "XDG_RUNTIME_DIR": str(home)}


def answering(path):
    try:
        with socket.socket(socket.AF_UNIX) as s:
            s.connect(str(path))
        return True
    except OSError:
        return False


def main():
    parse = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    parse.add_argument("--changes", type=int, default=20)
    parse.add_argument("views", nargs="+", metavar="LABEL=BINARY")
    opts = parse.parse_args()
    builds = builds_named(parse, opts.views)

    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    with tempfile.TemporaryDirectory(prefix="bdip", dir="/tmp") as made:
        home = Path(made).resolve()
        env = clean_env(home)
        tracker = home / "ferry"
        tracker.mkdir()
        sockets = home / "views"
        sockets.mkdir()

        def bd(*args):
            return subprocess.run(["bd", *args], cwd=tracker, env=env, check=True,
                                  capture_output=True, text=True).stdout.strip()

        subprocess.run(["git", "init", "-q"], cwd=tracker, env=env, check=True)
        bd("init", "--prefix", "fer", "--non-interactive", "--skip-hooks", "--skip-agents")
        bead = bd("create", "MOORTHEBARGE", "--silent")
        watcher_at = home / "watcher.sock"
        config = home / "config.toml"
        config.write_text(f'[watcher]\nsocket = "{watcher_at}"\n\n'
                          f'[[projects]]\nname = "ferry"\npath = "{tracker}"\nprefix = "fer"\n')
        views = []
        watcher = subprocess.Popen([builds[0][1], "watch", "--config", str(config)], env=env,
                                   stdout=subprocess.DEVNULL)
        try:
            giving_up = time.time() + PATIENCE
            while not answering(watcher_at):
                if watcher.poll() is not None or time.time() > giving_up:
                    raise SystemExit("the watcher did not start")
                time.sleep(0.1)
            seen = {}
            for label, binary in builds:
                view = View(label, binary, f"ferry:{bead}", sockets,
                            env=env, config=str(config))
                held = {"text": b""}

                def hear(at, got, label=label, held=held):
                    held["text"] = (held["text"] + got)[-1 << 16:]
                    for title in list(seen):
                        if title.encode() in held["text"]:
                            seen[title].setdefault(label, at)

                view.heard.append(hear)
                views.append(view)
            for view in views:
                view.drain()
            time.sleep(5)
            stop_where_one_has_ended(views)
            took = {label: [] for label, _ in builds}
            for turn in range(opts.changes):
                # No letter stands where the last title had it, so the view
                # writes the title whole.
                letters = string.ascii_lowercase[turn % 2::2]
                title = "".join(random.choice(letters) for _ in range(12))
                seen[title] = {}
                bd("update", bead, "--title", title)
                changed = time.time()
                with socket.socket(socket.AF_UNIX) as s:
                    s.settimeout(PATIENCE)
                    s.connect(str(watcher_at))
                    s.sendall(b"ferry\n")
                    try:
                        answer = s.makefile().readline().strip()
                    except TimeoutError:
                        raise SystemExit("the watcher did not answer a report")
                    if answer != "ok ferry":
                        raise SystemExit(f"the watcher refused a report: {answer!r}")
                while len(seen[title]) < len(builds) and time.time() < changed + PATIENCE:
                    time.sleep(0.005)
                stop_where_one_has_ended(views)
                for label, _ in builds:
                    # A poll may find the change before bd has returned.
                    took[label].append(max(0, seen[title].get(label, float("inf")) - changed))
                time.sleep(random.uniform(0.3, 1.0))
        finally:
            for view in views:
                view.stop()
            watcher.send_signal(signal.SIGTERM)
            try:
                watcher.wait(15)
            except subprocess.TimeoutExpired:
                watcher.kill()
                watcher.wait()

    print(f"{'view':<16}{'median ms':>10}{'slowest ms':>12}{'not drawn':>11}")
    for label, times in took.items():
        drawn = [t for t in times if t != float("inf")]
        median, slowest = ((f"{1000 * t:.0f}" for t in (statistics.median(drawn), max(drawn)))
                           if drawn else ("none", "none"))
        print(f"{label:<16}{median:>10}{slowest:>12}{len(times) - len(drawn):>11}")


if __name__ == "__main__":
    main()
