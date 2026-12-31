# Comparing an executable with `bdi`

A suite that says whether another executable prints the JSON and draws the tree
that `bdi` does. It runs both on [the invented dataset](invented-dataset.md) and
holds each answer against the other. It needs only the executable's path, so
what the executable is written in makes no difference.

```console
$ BDI_COMPARED=path/to/executable cargo test --release \
    --test any_executable_is_compared_with_bdi -- --ignored
```

`bdi` here is the one cargo builds from this checkout. Name a test, or part of
its name, at the end of the line to run less: `small::` is the quickest size,
and `prints` is the JSON alone. An executable that differs is waited for before
it is failed, up to half a minute for each key and two minutes for the first
screen. The whole of it takes several gigabytes of memory, and
`--test-threads=2` at the end takes less.

An ordinary `cargo test` holds `bdi` against itself at the small size. That is
what says a difference is the executable's and not the suite's.

## What it compares

**The JSON** of `--json`, and of `--json --all`, as values. The order of an
object's keys and the space between things do not count, and the order of a list
does. The exit status and every byte of stderr have to be the same.

**The screen** after every key, cell by cell: its text, its colours, its
attributes, any link on it, and the cursor. Different bytes that draw the same
screen are the same. So are the two ways to name one of the first sixteen
colours, and whatever a reader cannot see, such as the colour of the text in a
blank cell.

**The way out.** After `q` or `^C` the exit status, the ordinary screen and the
cursor have to be the same, with the alternate screen gone.

Each is done with everything read, and again with a tracker, one session of
herdr, and the whole of herdr refusing to answer. The JSON is compared with each
read of a tracker refused in its turn as well.

The JSON and the tree are compared once more on a copy of the small size that
adds what no size of the dataset holds:

- a claim whose pane has gone and whose lease is still live
- a bead that is pinned and one that is hooked
- a blocker written `<project>:<id>`, and one written `external:<project>:<id>`
- a parent written as an empty string
- metadata written as a string that spells an object
- two badges on one key, where only the first is drawn
- a project in a directory of another's, with an agent working there

## What the executable has to do

- **Run as `bdi` does** with no arguments, with `--json` and with
  `--json --all`, from the environment the dataset's `run` script gives it.
  [The invented dataset](invented-dataset.md#holding-the-clock-still) says what
  to do about the clock.
- **Ask `bd` and `herdr` what `bdi` asks them.** The dataset has no answer to
  anything else, and an executable that asks `bd` for what it cannot answer
  fails. Where a tracker cannot be read, the command that failed is in the JSON
  and on the screen, so it has to be spelt the same.
- **Draw on the alternate screen,** opened with `CSI ? 1049 h`, and draw again
  when the terminal changes size.
- **Mark a project `⠋` until it is read,** as `bdi` does while its clock is
  held. The suite types nothing until no mark is left on either screen.
- **Take these keys:**

  | | |
  |---|---|
  | Moving | `j` `k` `g` `G`, up, down, Home, End, Page Up, Page Down, `^U` `^D` |
  | Folding | `h` `l`, left, right, space, `e` `E` `c` `C` `d` `D` |
  | Showing trees with no live agent | `a` |
  | Focusing on one bead | `F`, and `F` again to put the forest back |
  | Searching | `/`, `n` `N`, `^G` `^T` |
  | At the search prompt | text, Enter, Escape, left, right, Home, End, Backspace, Delete, `^A` `^E` `^W` `^U` `^K` |
  | Leaving | `q`, `^C` |

- **Ignore `t` where it has no band under the tree** for what an agent's pane
  says. `t` hides that band in `bdi`, and the suite types it before it compares
  anything but the first row. The tree then has every row above the foot in both,
  so none of the tree goes uncompared for the band's sake.
- **Draw the whole foot,** with the notices and every key `bdi` names there,
  whether or not it takes the key.
- **Draw with sequences the suite's terminal knows.** It fails an executable on
  any other, and names the sequence. `tests/terminal/screen.rs` is where to teach
  it one.

## What it does not check

- **The other keys and options.** These are the keys that open a bead, focus a
  pane, copy an id, refresh, list what is ready, open a view, show the bindings,
  or choose which copy of a bead opens (`s` and `S`). They are also the mouse, a
  bead or project named on the command line, `--beads`, and every subcommand. The
  copy that opens by the rule in force at the start is checked.
- **The band** that shows an agent's pane.
- **How far down the forest is scrolled when `F` puts it back.** In `bdi` that
  depends on how long the bead was focused for. The suite focuses on a terminal
  tall enough for the whole forest, and compares all of it there.
- **A screen that comes right and then goes wrong** before the next key, if that
  key puts it right again.
- **What is drawn while projects are being read,** and anything that needs the
  clock to move: marks that turn, ages that grow, polling and reads that go
  unanswered.
- **Which cells a terminal treats as one link.** Where each cell's link goes is
  compared, and the identifier that joins cells into one is not.
- **Calls that come to nothing,** such as asking `bd` twice, asking it for SQL,
  or asking herdr for something the dataset refuses.
- **A key that does nothing.** Every key typed changes `bdi`'s screen, because
  that is how the suite knows `bdi` has answered it.
- **What the dataset and that copy do not hold.** An answer that would differ
  only for a tracker, a config or a terminal unlike the ones here is not seen to
  differ. Among what they lack are a status `bd` does not have, a field written
  as null, metadata that is not text, a bead held by two trackers, agents from
  the herdr app, and every setting but `[[projects]]` and `[[badges]]`.
- **What `bdi` reads and neither prints nor draws here,** such as the date a
  bead is deferred until.
