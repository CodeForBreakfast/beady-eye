#!/usr/bin/env python3
"""Time the edit, check and test loop of both slices, taking turns.

    loop.py warm WORK
    loop.py take WORK --scope reached --out loop.csv [EDIT...]
    loop.py broken WORK --out broken.csv
    loop.py clean WORK --out clean.csv
    loop.py compare loop.csv

It works on copies of the slices in WORK, so that this checkout stays as it is.

A turn adds one line to one function, and runs from the moment that line is
saved to the end of the tests. The line is a guard on a number that nothing
reaches, so the code is compiled and run and every test still passes. The number
is new in every turn, so neither side has seen the edit before. Nothing is taken
out again, so no turn is an undo.

The scopes say which tests run:

reached   every test that can reach the edit. Cargo cannot tell which those are,
          so that is the whole suite. Blood can, and runs those and the ones
          that touch the machine, whose verdicts it does not keep.
near      the tests beside the edit: the module's own in Rust, and in Blood
          those of the file and of what calls it directly
"""

import argparse
import collections
import csv
import os
import re
import shutil
import statistics
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.realpath(__file__))
sys.path[:0] = [os.path.join(HERE, "../baseline"), HERE]
import speed  # noqa: E402
import timings  # noqa: E402

Edit = collections.namedtuple("Edit", "layer rust module rust_after rust_line blood blood_after blood_line")

EDITS = {
    "a dependency's target": Edit(
        "parsing", "src/collect/bd.rs", "collect::bd::",
        "fn named_bead(target: String) -> (Option<String>, String) {",
        "    if target.len() == NUMBER { return (None, target); }",
        "tracker/row.blood",
        "priv fn named_bead(target: str) -> (Option<str>, str) {",
        "    if target.len() == NUMBER { return (.None, target.clone()) }"),
    "a repository in the config": Edit(
        "parsing", "src/config.rs", "config::",
        "fn names_a_repository(repo: &str) -> bool {",
        "    if repo.len() == NUMBER { return false; }",
        "config/decode.blood",
        "priv fn names_a_repository(repo: str) -> bool {",
        "    if repo.len() == NUMBER { return false }"),
    "a session's panes": Edit(
        "parsing", "src/collect/herdr.rs", "collect::herdr::",
        "pub fn parse_agent_list(session: &str, s: &str) -> anyhow::Result<Vec<Pane>> {",
        "    if s.len() == NUMBER { return Ok(Vec::new()); }",
        "agents/agents.blood",
        "    let answer = std.json.decode<AgentAnswer>(printed) catch { bad => fail bdi.tracker.unreadable(\"agent list\", bad, printed) }",
        "    if printed.len() == NUMBER { return [] }"),
    "the project a pane is in": Edit(
        "joining", "src/model/join.rs", "model::join::",
        "pub fn project_of<'a>(pane: &Pane, projects: &'a [Project]) -> Option<&'a Project> {",
        "    if projects.len() == NUMBER { return None; }",
        "model/join.blood",
        "priv fn project_of(pane: bdi.agents.Pane, config: bdi.config.Config) -> Option<bdi.config.ProjectAt> {",
        "    if config.projects.len() == NUMBER { return .None }"),
    "the panes on no bead": Edit(
        "joining", "src/model/snapshot/build.rs", "model::snapshot::",
        ") -> (Vec<LoosePane>, Vec<UnconfiguredPane>) {",
        "    if panes.len() == NUMBER { return (Vec::new(), Vec::new()); }",
        "model/snapshot.blood",
        "priv fn on_no_bead(listed: Listed, joined: Joined, scope: bdi.config.Scope) -> (Vec<Loose>, Vec<bdi.agents.Pane>) {",
        "    if listed.panes.len() == NUMBER { return ([], []) }"),
    "the order of two ids": Edit(
        "joining", "src/model/tree.rs", "model::tree::",
        "pub(crate) fn numeric_id_order(a: &str, b: &str) -> Ordering {",
        "    if a.len() == NUMBER { return Ordering::Equal; }",
        "model/order.blood",
        "pub fn by_number(a: str, b: str) -> Ordering {",
        "    if a.len() == NUMBER { return .Equal }"),
    "the words for hidden trees": Edit(
        "drawing", "src/view/phrase.rs", "view::phrase::",
        "pub fn hidden_trees(count: usize, with_findings: usize) -> String {",
        "    if count == NUMBER { return String::new(); }",
        "view/words.blood",
        "pub fn hidden_trees(count: u64, with_findings: u64) -> str {",
        "    if count == NUMBER { return \"\" }"),
    "the widths of a row's cells": Edit(
        "drawing", "src/view/draw/bead.rs", "view::draw::bead::",
        "pub(crate) fn identity_widths(row: &Row, layout: &Layout) -> Widths {",
        "    if layout.identity.len() == NUMBER { return Widths::default(); }",
        "view/row.blood",
        "pub fn Seen.identity_widths(s: Seen, on: OnABead) -> Vec<u64> {",
        "    if s.report.config.row.identity.len() == NUMBER { return [] }"),
    "the rows there is room for": Edit(
        "drawing", "src/view/forest/mod.rs", "view::forest::",
        "    pub fn fit(&mut self, room: usize) {",
        "        if room == NUMBER { return; }",
        "view/forest.blood",
        "pub fn Forest.fit(mut f: Forest, room: u64) {",
        "    if room == NUMBER { return }"),
}

# Lines that do not compile, each put where one of the edits above goes.
BROKEN = {
    "text where a number goes": ("a dependency's target", "    let _seen: usize = \"NUMBER\";",
                                 "    let _seen: u64 = \"NUMBER\""),
    "a function that is not there": ("the order of two ids", "    not_here_NUMBER();", "    not_here_NUMBER()"),
    "one argument too many": ("the words for hidden trees", "    let _said = elided(count, NUMBER);",
                              "    let _said = elided(count, NUMBER)"),
}

FIRST_NUMBER = 700_000_001


class Slices:
    def __init__(self, work):
        self.work = os.path.realpath(work)
        self.at = {side: f"{self.work}/loop/{side}-slice" for side in ("rust", "blood")}
        self.environment = {**os.environ, "XDG_CACHE_HOME": f"{self.work}/loop/cache"}
        self.environment.pop("CARGO_TARGET_DIR", None)

    def run(self, side, command, fails=False):
        """How long a command took, what it printed, and when it first said error."""
        began, first, said = time.monotonic(), None, []
        env = self.environment if side == "blood" else None
        with subprocess.Popen(command, cwd=self.at[side], env=env, stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                              errors="replace") as running:
            for line in running.stdout:
                if first is None and line.lstrip().startswith("error"):
                    first = time.monotonic() - began
                said.append(line)
        took = time.monotonic() - began
        if (running.returncode != 0) != fails:
            sys.exit(f"{command} ended with {running.returncode}:\n{''.join(said[-60:])}")
        return took, "".join(said), first

    def add(self, side, edit, number, line=None):
        path = f"{self.at[side]}/{getattr(edit, side)}"
        after = getattr(edit, f"{side}_after") + "\n"
        with open(path) as kept:
            before = kept.read()
        if before.count(after) != 1:
            sys.exit(f"{path} does not hold {after!r} once")
        line = (line or getattr(edit, f"{side}_line")).replace("NUMBER", str(number))
        with open(path, "w") as kept:
            kept.write(before.replace(after, f"{after}{line}\n"))
        return lambda: open(path, "w").write(before)

    def next_number(self):
        """One no turn in this copy has had."""
        path = f"{self.work}/loop/number"
        number = int(open(path).read()) + 1 if os.path.exists(path) else FIRST_NUMBER
        with open(path, "w") as kept:
            kept.write(str(number))
        return number


BLOOD = ["blood", "--db", "../store"]
CHECK = {"rust": ["cargo", "check", "--locked"], "blood": [*BLOOD, "check"]}
BUILD = {"rust": ["cargo", "test", "--locked", "--no-run"],
         "blood": [*BLOOD, "build", "bdi.main", "-o", "./bdi"]}
TEST = {"rust": ["cargo", "test", "--locked"], "blood": [*BLOOD, "test", "--all-reaching"]}


def commands(side, edit, scope):
    if scope == "reached":
        return {"check": CHECK[side], "build": BUILD[side], "test": TEST[side]}
    if side == "rust":
        near = ["cargo", "test", "--locked", "--lib"]
        return {"check": CHECK[side], "build": [*near, "--no-run"], "test": [*near, edit.module]}
    return {"check": CHECK[side], "test": [*BLOOD, "test", edit.blood]}


def tests_run(side, said):
    if side == "rust":
        return sum(int(passed) for passed in re.findall(r"^test result: ok\. (\d+) passed", said, re.M))
    return int(re.findall(r"\bexecuted=(\d+)", said)[-1])


def warm(opts):
    slices = Slices(opts.work)
    for side, at in slices.at.items():
        if not os.path.exists(at):
            shutil.copytree(os.path.join(HERE, f"../{side}-slice"), at,
                            ignore=shutil.ignore_patterns("target", ".blood", "bdi", "bdi-asan"))
        for part, command in commands(side, None, "reached").items():
            took, said, _ = slices.run(side, command)
            print(side, part, f"{took:.1f} s", tests_run(side, said) if part == "test" else "", flush=True)
    for part, command in commands("rust", EDITS["the order of two ids"], "near").items():
        slices.run("rust", command)


def rows_to(path, columns):
    new = not os.path.exists(path)
    kept = open(path, "a", newline="")
    rows = csv.writer(kept, lineterminator="\n")
    if new:
        rows.writerow(columns)
    return kept, rows


def take(opts):
    slices = Slices(opts.work)
    kept, rows = rows_to(opts.out, ["scope", "layer", "edit", "side", "number", "check_s", "build_s",
                                    "test_s", "total_s", "tests_run", "machine_idle_percent"])
    for turn, name in enumerate(opts.edit or EDITS):
        edit = EDITS[name]
        number = slices.next_number()
        for side in ("rust", "blood") if number % 2 else ("blood", "rust"):
            idle, ticks = timings.machine_time()
            slices.add(side, edit, number)
            began = time.monotonic()
            took = {}
            for part, command in commands(side, edit, opts.scope).items():
                took[part], said, _ = slices.run(side, command)
            total = time.monotonic() - began
            idle_after, ticks_after = timings.machine_time()
            rows.writerow([opts.scope, edit.layer, name, side, number, f"{took['check']:.3f}",
                           f"{took.get('build', 0):.3f}", f"{took['test']:.3f}", f"{total:.3f}",
                           tests_run(side, said),
                           f"{100 * (idle_after - idle) / (ticks_after - ticks):.1f}"])
            kept.flush()


def broken(opts):
    slices = Slices(opts.work)
    kept, rows = rows_to(opts.out, ["edit", "side", "number", "first_error_s", "check_s"])
    for name, (where, rust_line, blood_line) in BROKEN.items():
        number = slices.next_number()
        lines = {"rust": rust_line, "blood": blood_line}
        for side in ("rust", "blood") if number % 2 else ("blood", "rust"):
            undo = slices.add(side, EDITS[where], number, lines[side])
            took, said, first = slices.run(side, CHECK[side], fails=True)
            undo()
            print(f"--- {side}: {name}\n{said[:1500]}", flush=True)
            rows.writerow([name, side, number, "" if first is None else f"{first:.3f}", f"{took:.3f}"])
            kept.flush()
            slices.run(side, CHECK[side])


def clean(opts):
    """Builds from nothing, with cargo's packages already downloaded."""
    slices = Slices(opts.work)
    kept, rows = rows_to(opts.out, ["side", "what", "command", "wall_s"])
    for side in ("rust", "blood"):
        for what, command in {
            "release": {"rust": ["cargo", "build", "--release", "--locked"],
                        "blood": [*BLOOD, "build", "bdi.main", "-o", "./bdi"]}[side],
            "dev": {"rust": ["cargo", "build", "--locked"],
                    "blood": [*BLOOD, "build", "--dev", "bdi.main", "-o", "./bdi"]}[side],
            "check": CHECK[side],
        }.items():
            for gone in {"rust": [f"{slices.at['rust']}/target"],
                         "blood": [f"{slices.work}/loop/store", f"{slices.work}/loop/cache"]}[side]:
                shutil.rmtree(gone, ignore_errors=True)
            took, _, _ = slices.run(side, command)
            rows.writerow([side, what, " ".join(command), f"{took:.3f}"])
            kept.flush()


def compare(opts):
    turns = collections.defaultdict(lambda: collections.defaultdict(list))
    layers = {}
    with open(opts.readings, newline="") as kept:
        for row in csv.DictReader(kept):
            turns[row["scope"], row["edit"]][row["side"]].append(row)
            layers[row["edit"]] = row["layer"]
    parts = ("check_s", "build_s", "test_s", "total_s")

    def said(rows):
        medians = [statistics.median(float(row[part]) for row in rows) for part in parts]
        tests = statistics.median(int(row["tests_run"]) for row in rows)
        return " | ".join(f"{value:.2f}" for value in medians), medians[-1], int(tests)

    for scope in dict.fromkeys(scope for scope, _ in turns):
        print(f"\n### {scope}\n")
        print("| Edit | Layer | Turns | Rust: check | build | test | total, s | tests "
              "| Blood: check | build | test | total, s | tests | Rust / Blood |")
        print("|" + "---|" * 14)
        ratios = []
        for (its, edit), sides in turns.items():
            if its != scope:
                continue
            rust, rust_total, rust_tests = said(sides["rust"])
            blood, blood_total, blood_tests = said(sides["blood"])
            ratios.append(rust_total / blood_total)
            print(f"| {edit} | {layers[edit]} | {len(sides['rust'])} | {rust} | {rust_tests} "
                  f"| {blood} | {blood_tests} | {ratios[-1]:.1f} |")
        print(f"\nMedian ratio over {len(ratios)} edits: {statistics.median(ratios):.2f}, "
              f"from {min(ratios):.2f} to {max(ratios):.2f}")


def main():
    parse = argparse.ArgumentParser(description=__doc__,
                                    formatter_class=argparse.RawDescriptionHelpFormatter)
    commands_ = parse.add_subparsers(required=True)
    for name, do in (("warm", warm), ("take", take), ("broken", broken), ("clean", clean)):
        command = commands_.add_parser(name)
        command.add_argument("work")
        command.set_defaults(do=do)
        if do is not warm:
            command.add_argument("--out", required=True)
        if do is take:
            command.add_argument("--scope", choices=("reached", "near"), required=True)
            command.add_argument("edit", nargs="*", metavar="EDIT")
    comparing = commands_.add_parser("compare")
    comparing.add_argument("readings")
    comparing.set_defaults(do=compare)
    opts = parse.parse_args()
    opts.do(opts)


if __name__ == "__main__":
    main()
