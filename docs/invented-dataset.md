# The invented dataset

A fixed set of trackers and agents, all made up, that any executable can be
run against in place of a live `bd` and `herdr`. It comes in three sizes. The
same size is the same bytes every time, so an output or a timing taken against
one can be taken again.

## Running something against it

Write a size into a directory that does not exist yet, then hand its `run`
script the executable and its arguments:

```console
$ cargo run --example invented-dataset -- typical /tmp/typical
$ sh /tmp/typical/run target/release/bdi --json
$ sh /tmp/typical/run target/release/bdi
```

The second run draws the tree, and needs a terminal.

The dataset answers what `bdi --json`, `bdi --beads`, the tree, `bdi web` and
`bdi watch` ask of a tracker. It refuses the calls that only `bdi read` and
`bdi gates` make, and every write.

`run` starts the executable outside every project, so it reads them all. It
gives it a `HOME` whose config names the projects, a `bd` and a `herdr` that
answer from the dataset's files, and the held clock below. Nothing else of
your environment reaches it. Set a variable by putting `env` in front:
`sh /tmp/typical/run env NAME=value "$PWD/target/release/bdi"`. The path is a
full one there, because `run` looks up only its own first argument before it
changes directory.

There is no `XDG_RUNTIME_DIR`, so a run opens no socket for producers and
finds no watcher. The foot of the tree says so for its first few seconds, and
for the whole of a run whose clock stands still.

Compare two executables on one directory. Where it is shows in the output,
because a pane is reported with the directory it works in.

## Holding the clock still

`BDI_CLOCK_STANDS_AT` holds an instant written as RFC 3339, such as
`2026-06-01T12:00:00Z`, and `run` sets it. An executable that reads it takes
that instant as the current time wherever it would read the wall clock.

An executable run against the dataset has to do three things with it:

- **Write the instant wherever the time now would show.** That is the time a
  snapshot was made, the age of every read, and what has lapsed, gone stale or
  come out of deferral.
- **Never wait for the held clock to move.** `bdi` holds a read back for a
  fifth of a second so that a burst of requests makes one read. Under a held
  clock it sends each read at once, so the time a collection takes in the tree
  leaves that wait out. The tree, `bdi web` and `bdi watch` do not poll a
  project again, look for a change to the config or wait for a deferral or a
  claim's lease to run out. The tree does not look at the agents again or turn
  the mark of a read on its way. It reads a pane for the tail once, when a bead
  on it is selected, so a tail given more rows afterwards does not fill them.
  `bdi gates` does not wait for a timer's deadline. A read is said to have gone
  unanswered only where `[tui] unanswered_after_seconds` is 0, which allows it
  no time at all.
- **Leave every other clock running.** Timeouts and the round `bdi gates` makes
  of its gates are measured by a clock that only counts forward, and that one
  is not held. Input is answered as it comes.

A browser has a clock of its own, which is not held either. The page `bdi web`
sends is written at the held instant, and the page's script then rewrites each
age by the browser's clock. Compare what the server sends, not what a browser
shows.

Hold it for a run that only reads. `bdi` tells whether a read is newer than a
write, than a bead being opened or than a watch on one, by the clock that is
held. Under it, beads can be shown as current before a write to them is read
back, and an open bead never offers to release the claim of an agent that is
gone. `bdi watch` calls a bead gone where its last read lacks it, without
waiting for another.

Left unset, it changes nothing. A value that is not an instant stops `bdi`
before it reads anything.

## What each size holds

| | small | typical | large |
|---|---|---|---|
| projects | 1 | 3 | 6 |
| beads | 51 | 6,011 | 20,043 |
| agents on beads | 2 | 12 | 40 |

**Small** is a tracker somebody has just started, and its whole tree fits on a
screen or two.

**Typical** is what one person reads after some months of work, and it is the
size to judge a speed or a memory figure at. These are what make it typical:

- **Three projects, one of them much the largest.** `bdi` reads the project it
  is started in and the ones its blockers are in, which is a few rather than
  dozens.
- **Thousands of beads, nine in ten of them closed.** A tracker keeps its
  finished work, so most of what is parsed is never drawn.
- **Text that outweighs everything else.** A description is mostly a few
  paragraphs and now and then several pages.
- **Many small trees and a few large ones.** About four in ten trees are one
  bead, and a few hold dozens.
- **A bead drawn about three times on average.** Beads wait on their siblings
  and on older work, so there are a few ways down to some of them. None has
  hundreds.
- **A dozen agents at work,** which leaves most trees out of the default view.

**Large** is more of the same, and one tree of a shape that costs far more than
its size. Each bead in it waits on all three beads in the row beneath, ten rows
deep, so its 32 beads unroll to over a hundred thousand rows and the one at its
foot is reached by 59,049 ways down. *Tree construction* in
[the design](design.md) says why that is the costly shape.

Every size also holds one tree of what turns up now and then: a cycle, a
blocker nobody has, a blocker in a project nobody reads, a stale claim, a claim
whose pane has gone, two claims from one pane, a deferred bead, a badge, a
title in wide characters and one too long for any screen.

## Changing it

A test holds the hash of each size. A figure or a recorded output taken before
a change to the dataset cannot be compared with one taken after it, so record
the new hash with the change.

To see what an executable does where a tracker or a session cannot be read,
write the dataset out and take an answer away. Removing a file from
`bd/<project>/` refuses that call, a file named for the call with `.refused`
after it refuses it in the file's own words, and removing
`herdr/agents/<session>.json` fails that session. A call `bd` had no answer for
is written to `bd-unanswered` in the dataset's directory.
