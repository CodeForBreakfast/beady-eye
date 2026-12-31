# beady-eye

![A screen-printed cosmic-horror poster: a colossal eye with a red pupil hangs in a green-black sky, tentacles trailing away behind it, while a line of small robots below hauls a chain of glowing beads under its gaze.](docs/images/beady-eye-hero.png)

`bdi` is one unblinking eye over every [beads](https://github.com/gastownhall/beads)
tracker you point it at. It draws your work as trees, in a terminal or in a
browser, so the goals stay in view however many agents are at work on the
pieces. In the terminal, beside each bead it shows what the agent working it
is actually doing. It also tells agents and scripts when the beads they wait
on change, and settles the beads that wait on GitHub. `bd` is all it needs. It
will also look at whatever else you leave lying about, and each thing you let
it see gives it more to do.

- **It keeps the goals in view.** Each tracker's work is drawn as a tree, with
  a goal at the root and the work it waits on beneath it. With a lot of agents
  at work it is easy to lose sight of what they are working towards, and the
  tree keeps it in sight, whether the work sits in one project or several. A
  bead waiting on another project's work has that work drawn beneath it,
  whichever tracker holds it.
- **It shows you what the agents are doing.** Add [herdr](https://herdr.dev),
  and beside every bead an agent has claimed sits the live pane that agent is
  in. Under the trees is the tail of what the selected bead's pane is saying.
- **It reaches any screen.** `bdi web` draws the same trees as a web page, for
  a second monitor, a phone or a wall display. The page changes as the beads
  do, without a reload. Each bead has a page of its own, at a link that anyone
  on your network or behind your proxy can open.
- **It tells whoever is watching.** `bdi watch` keeps watch over every tracker
  at once, and tells anything connected to it the moment a bead it watches
  changes. Add Claude Code with the beady-eye plugin, and a session is told
  when the bead it waits on changes, whether it is idle or busy. A script on
  the watcher's socket is sent each bead it watches as a line of JSON, and
  again each time it changes.
- **It settles waits on pull requests, issues and releases.** Add `gh`, and
  `bdi gates` asks GitHub where each awaited pull request stands. A merge ends
  the bead's wait. A failing check, a conflict, a review or a comment is passed
  on to the bead that waits. An issue closing, or a repository publishing its
  next release, ends a wait on it too.
- **It takes your small decisions back.** From a bead's window in the
  terminal, or its page on a `bdi web` you let write, you can comment, close,
  reopen, respond, defer or set a priority without dropping to `bd`. Anything
  bigger you ask of an agent, by commenting on the bead.

![An animation of bdi over two projects, arkham and dunwich. Each project's beads are drawn as trees under the goal they serve, each bead with its status glyph and its id, and beside the three beads being worked sits the agent working each one, named in green by what it is doing. The selection moves onto the refund bead, and the band under the trees shows what that agent's pane is saying. Then a new agent takes the bead to cut the live keys over, the search index's agent finishes its bead and takes the next, and the trees redraw as each happens. The selection moves onto the live keys bead, and the band shows what its new agent is saying.](docs/bdi-at-work.gif)

This is arkham and dunwich with herdr running. Each project's beads sit in
trees under the goal they serve, and each agent is named beside the bead it
works by what it is doing. As the agents move on, the trees redraw. The band
under the trees is what the selected bead's pane is saying.

![A still of bdi web in a dark browser page, over the same two projects, arkham and dunwich. On the left, each project's beads are drawn as trees under the goal they serve, each bead with its status glyph, its title and its id, and each goal with a bar of how much of its work is done. The refund bead is selected, and its page is open on the right: its status, title, priority, type and dates, its description as prose, and its parent.](docs/images/bdi-web.png)

Here are the same two projects in a browser, with the refund bead open beside
the trees. The page shows what the trackers hold, and leaves the agents and
their panes to the terminal.

All of this happens while you are looking elsewhere. Anything that can write to
a bead can reach whoever watches that bead, and neither side needs to know the
other. The bead is the address, and the tracker keeps the message long after
the listener has gone. The view you just saw is one of the listeners.

![A diagram in the poster's colours. Above, three sources: GitHub, with its pull requests, issues, releases and runs; the clock; and other beads in any configured tracker. Each feeds gates, the first of the writers on the left, which ships with beady-eye: bdi gates closes a gate once what it awaits says the wait is over, and comments on the bead when its pull request has news. Below it are the other writers: people with bd, other agents, and scripts and CI. Each writer has an arrow into a beads tracker, and the one from gates is a tentacle. An arrow runs from the tracker to an eye labelled bdi watch, one per machine, and from the eye to the listeners on the right: the Claude Code plugin, which tells the session; the view, which redraws the trees of work; and scripts, sent a line of JSON per change. A second tentacle curls from the scripts back into the tracker, labelled the way back: a person's small decisions, with bdi bd.](docs/images/writers-and-listeners.svg)

The tentacles are beady-eye's own reach into the tracker. `bdi gates` is one
of the writers. It reads GitHub, the clock and other beads, and closes the
gates whose wait is over. `bdi bd` is the way back. Whatever showed a person
the bead passes on their decision, such as a comment, a close or a deferral,
and `bdi bd` writes it to the bead. Writing back, below, has both.

## Summoning

Homebrew fetches a built binary, for macOS and Linux on Intel and arm64:

```console
$ brew install codeforbreakfast/tap/bdi
```

crates.io, if you would rather compile it yourself:

```console
$ cargo install beady-eye
```

herdr, as a plugin that fetches the released binary for your platform and
installs it only if its sha256 is the one the repository names:

```console
$ herdr plugin install CodeForBreakfast/beady-eye
```

That puts nothing on screen by itself, because herdr has no command palette.
Bind a key to the plugin's action in `~/.config/herdr/config.toml`, and that
key opens the eye in a split beside the focused pane, on that pane's project:

```toml
[[keys.command]]
key = "prefix+i"
type = "plugin_action"
command = "codeforbreakfast.beady-eye.open"
```

The plugin keeps its `bdi` to itself. To run `bdi` anywhere else, install it
another way as well.

Nix, with flakes on, builds the tip of `main`. The flake serves Linux on
Intel and arm64, and macOS on Apple silicon. An Intel Mac takes the Homebrew
or release binary instead:

```console
$ nix run github:CodeForBreakfast/beady-eye
```

From your own flake, pin a release tag and take the package or the overlay:

```nix
inputs.beady-eye.url = "github:CodeForBreakfast/beady-eye/v0.56.1-rc.1";

beady-eye.packages.${system}.default                # the package
nixpkgs.overlays = [ beady-eye.overlays.default ];  # pkgs.beady-eye
```

Each release's x86_64 Linux build is pushed to a Cachix cache, so with the
cache in your `nix.settings` neither of those compiles anything:

```nix
substituters = [ "https://codeforbreakfast.cachix.org" ];
trusted-public-keys = [ "codeforbreakfast.cachix.org-1:W96fHCqTzLZ7Vj2TKMMRLOkWzUn7N3LxKyBuF255XKg=" ];
```

Both are built against this flake's own nixpkgs, which is what the cache
holds. `pkgs.beady-eye-rebuilt` through the overlay builds bdi against your
nixpkgs instead, and compiles.

Or take a binary from the [latest release](https://github.com/CodeForBreakfast/beady-eye/releases/latest).
There is one per platform with a `.sha256` beside it, and the Linux ones are
static. Rename it `bdi` and put it on your `PATH`. Apple has not been asked to
sign it, so a copy a browser downloaded needs
`xattr -d com.apple.quarantine bdi` before macOS will let it open its eye.

The crate is `beady-eye`. The command is `bdi`.

## Opening the eye

Stand in a repository beads tracks and run it:

```console
$ bdi
```

No config. It reads that project, draws its trees, and keeps them fresh. Three
bands: the forest at the top, the tail of the selected bead's pane under it,
and a foot row with notices on the left and keys on the right.

Keys to start with. `?` lists the lot.

| key | does |
|---|---|
| `↑` `↓` `j` `k` | move |
| `←` `→` `h` `l` | collapse or expand; again to move to the parent or first child |
| `Enter` | open the bead, and from there, focus its pane |
| `f` | focus the selected bead's pane |
| `m` `x` `o` `R` `X` `z` `u` `p` | in an open bead, comment, close and the other writes [Writing back](#writing-back) lists |
| `a` | every tree, not only the ones with a live agent |
| `F` | only the selected bead and the work beneath it; again for the whole forest |
| `r` | the ready list in place of the forest, or in a view only its ready beads; again to undo |
| `v` | the next view your config names, keeping `r` on; past the last, the forest or the ready list |
| `/` `n` `N` | search ids and titles |
| `y` | copy the bead id (OSC 52, so it survives ssh and a multiplexer) |
| `^R` | read the trackers again now |
| `q` | avert the eye |

An open bead shows its sections in the order `bd show` prints them, its
comments last, each with who wrote it and when. Where the config names an
A2UI surface key, the bead's surface is drawn under its description, and a
bead waiting on your answer takes it from the surface's Buttons and inputs.
[`[a2ui]`](docs/configuration.md#a2ui) has the keys.

`bdi --ready` opens on the ready list: what is in progress or has a live agent
on it, then what you could pick up now, each bead once and most urgent
first. Name a bead, as in `bdi --ready dun-7`, and the list covers that bead
and the work beneath it. The forest is one `r` away, and the list's foot
counts the beads the forest flags. Expand a row to see what its bead
unblocks, up to the root, and which of those would be unblocked once it
closes.

`bdi --json` writes the same snapshot to stdout instead of drawing it. That
is also what to reach for when stdout is not a terminal; `bdi | cat` says so and
exits.

`bdi --beads` writes each unfinished bead once instead of the forest: whether
it is ready, what blocks it, the agent on it, its parent, and its labels and
description. `--brief` leaves the descriptions out.
Unlike `bd ready`, it counts a blocker in another project, so
`bdi --beads | jq '.beads[] | select(.ready)'` is the work that waits on
nothing. `--label`, `--type`, `--assignee` and `--parent` trim the list as
they trim `bd ready`, and never change whether a bead is ready. So
`bdi --beads --all-projects --label human` is every project's beads labelled
`human` in one query.

`bdi --beads --ready` writes only the beads the ready list draws, in its
order, as `in_progress` and `ready`. So `bdi --beads --ready | jq '.ready[].id'`
is what you could pick up now, without the parents whose children are the work
left on them, which `bd ready` still offers.

`bdi --beads <bead>` writes only that bead and everything it depends on, in
any project, without following parent links. It lists the `ready` beads, the
`ready_gates` apart from them, and every other bead as `waiting`, with the
`unmet_dependencies` it still waits on. So
`bdi --beads dun-7 | jq '.ready[].id'` is what can start now towards `dun-7`.
A bead held by an open pull request's gate is listed `in_delivery` instead,
and a ready bead whose pull request has merged is listed `delivered`, to close
rather than start. Each names its `pull_requests`.

## In a browser

`bdi web` draws the same trees as a web page, and says where it is:

```console
$ bdi web
bdi web is answering on http://127.0.0.1:23239
```

Only the machine it runs on can reach that address. Where the port is in use,
`bdi web` takes the next free one above it. `--listen` is for another address
or port, such as one the rest of your network can reach:

```console
$ bdi web --listen 0.0.0.0:8080
bdi web is answering on http://0.0.0.0:8080
```

A port given with `--listen` that is in use is an error.

Each line of the page is the line the view draws. A line's box-drawing opens
or shuts it. A bead's glyph, id and title open the bead beside the trees, and
so does every bead that bead names. Each bead has a page of its own at
`/<project>/<bead-id>`, with the project as the config names it, so anything
that knows a bead can link to it.

Like the view, it needs no config. Started in a repository beads tracks, with
no config file, it reads that project, and a config file written while it runs
waits for the next start.

With a config file, it reads every configured project wherever it was started.
It reads through the watcher where one runs, and Watching, below, has the
watcher. `--project <name>`, given once for each, reads only the projects
named, as it does for the view, so a page can show one tracker without a second
config file. `--all-projects` reads every project, as no flag does here. It
keeps each project current as the view does: it polls as `poll`, `--poll` and
`--no-poll` say, and hears producers on the socket `[changes]` or `--socket`
names. It takes up an edit to the config as the view does. It asks no agent
provider, so it shows no agents and no pane, and it draws every tree. That is
what `--all` asks of the view, so `--all` is taken and changes nothing.

```console
$ bdi web --project arkham
```

`--ready` opens the ready list on a page whose address names no list. Beads
named on the command line, written `<project>:<bead-id>`, root a page whose
address names no root at those beads' trees, as they start the view focused on
them. A list or a root the address names still wins, so the page's own links
to every tree keep working.

An open page changes as the trees do, without a reload, and keeps its place and
its folds. The server sends each change down one connection the page holds
open, as Server-Sent Events. A browser without scripts gets the same page,
drawn once. Each project's line says the time its beads were read, which
stays true on a page that has stopped changing. `/healthz` answers once every
project has been asked, even where its tracker failed, since the page shows
the failure.

A proxy in front of `bdi web` must pass that connection through as it
arrives. It must not buffer or compress the response, which holds each
change back until the buffer fills. It must not close the connection for
being idle in under 15 seconds, because `bdi web` sends a comment down it
every 15 seconds that nothing else is sent. A page whose connection is
refused asks again 15 seconds later, and stays as it was drawn until one is
taken.

The page asks nobody to sign in. Anyone who can reach the address can read
every tracker it reads, so give `--listen` only an address where everyone who
can reach it may read them all.

Started with `--writes`, the page also writes. Each bead's page then offers
the light-touch writes that Writing back, below, lists, where they apply to the
bead:

- Every bead takes a comment and a new priority.
- A bead that is not closed takes a close and a deferral.
- A closed bead takes a reopen.
- A bead that is not closed and carries bd's `human` label takes a response and
  a dismissal, and its page opens on the response, or on its A2UI surface where
  that has a Button that responds.

The page decides from the bead's status and labels alone. It never offers to
release a claim, since it sees no agents. Each write rests as a button in a row
at the end of the bead's page, and the priority as a button in its cell.
Pressing one opens its form, and only the button inside the form writes. The
key the terminal makes a write with opens its form too, while the focus is in
the bead's panel, which takes the focus as the page opens.

A Button in the bead's A2UI surface answers the bead where its page takes a
response. A press whose event is `beads.dismiss` dismisses it, and any other
press responds. Either sends the Button's message and the value of every input
in the surface, and a response ends with the A2UI action. Where the surface has
a Button that responds, the page shows no response of its own beside it. Where
it has none, the page's response stays. Its button sends the words typed in it
and the inputs, and a press that dismisses sends those words too.
Everywhere else the surface's inputs, and its Buttons that would answer, are
greyed and take nothing, while a Button that opens a link, a Tab and a Modal
still work.

Anyone who can reach the address can make the writes. Every write is made as
the one actor [`[web] actor`](docs/configuration.md#web) names, and a writable
page does not start without one:

```toml
[web]
actor = "carter"
```

```console
$ bdi web --writes
```

`bdi` builds no login. Whatever fronts the page, such as a proxy that signs
people in, decides who reaches it, and so who can write.

A writable page refuses a write posted from another site with `403
Forbidden`, and runs no bd for it. The post's `Origin` has to name the host
and port its `Host` does, and its form has to carry the token the bead's page
issued. Each run issues its own tokens, so a form left open across a restart
is refused, and reloading the page gives it a fresh one. A writable run
answers with `Cache-Control: no-cache`, so no cache hands out a stale one.

It answers only a request sent to `localhost`, to an address, or to a name
given with `--allow-host`. So a page elsewhere cannot point a name of its own
at it and read the trackers through a visitor's browser. Behind a proxy or an
ingress that routes by name, give that name, once for each name it answers to:

```console
$ bdi web --listen 0.0.0.0:8080 --allow-host beads.example.invalid
```

Any other request is refused with `421 Misdirected Request`, `/healthz`
included. A probe that asks by the pod's or the machine's address is answered.

`bdi web` sees the Host the proxy sends, not the one the browser sent. So the
proxy must pass the browser's Host through unchanged. A proxy that rewrites it
to an address turns the check off, and one that rewrites it to another name is
refused unless that name is allowed. On a writable page, a rewritten Host no
longer matches the browser's `Origin`, so every write is refused, and the
refusal names both.

## Being seen

The eye draws only what it can find. An agent that wants to be found tells
the bead which pane it is in. One that does not still toils, but toils among
the unaccounted-for below the trees, and no amount of staring will move it up.

[docs/agents.md](docs/agents.md) is addressed to the agent rather than to you.
Hand it over, and let it fold the lines into whatever it already obeys.

## Several trackers

A config file opens the eye on all of them:

```toml
[[projects]]
name = "arkham"
path = "/home/you/arkham"

[[projects]]
name = "dunwich"
path = "/srv/work/dunwich"
environment_command = "nix develop -c"
```

That lives at `~/.config/beady-eye/config.toml`, or wherever `--config` says,
and an edit takes effect while `bdi` runs. Start it under one of the projects
and it reads that one alone. Start it anywhere else, or pass `--all-projects`,
and it reads them all. `--project NAME` picks. Each project read costs its own
reads, so `--all-projects` is the costliest, and `bdi --help` says which scope
fits which question.

Each project is read with its own `bd`, entered the way you would enter it
yourself. An `.envrc` and direnv need nothing said. Anything else, say it with
`environment_command`.

A bead can wait on a bead in another project. Write the edge in the waiting
bead's own tracker, with the other bead's bare id:

```console
$ bd dep add ark-5 dun-7
```

`bdi` places `dun-7` in the project whose beads carry the `dun` prefix, or in
the project whose entry states `prefix = "dun"`, and draws it beneath `ark-5`.
A qualified form such as `dunwich:dun-7` is not a bead id, so `bdi` cannot
place it and draws it as not in any configured project.

`bd dep list` cannot see `ark-5` waiting on `dun-7`, because the edge is stored
in arkham's tracker. The forest can. Every unfinished bead is in some tree,
with each bead it depends on drawn directly beneath it. So this lists every
unfinished bead in any project that depends on `dun-7`, with its status, and
goes on listing them after `dun-7` closes:

```console
$ bdi --json --all --all-projects | jq --arg project dunwich --arg id dun-7 '
    [.trees[].nodes
     | foreach .[] as $node ([]; .[:$node.depth] + [$node])
     | select(.[-1] | .project == $project and .id == $id and .edge == "blocks")
     | .[-2] | select(.status != "closed" and .status != "pinned")
     | {project, id, status}]
    | unique'
```

[docs/configuration.md](docs/configuration.md) has the rest: badges drawn from
what a bead carries, views of the beads you choose across every project,
credentials, extra roots, intervals, the light theme, and the socket you can
poke to say a tracker changed so the eye stops polling it.

## Watching

`bdi watch` reads every configured project and holds what it read, polling as
the eye does and taking the same reports on a socket of its own. Run one per
machine under whatever supervises your processes, such as a systemd user unit or
a launchd agent. The view, `bdi --json` and `bdi --beads` then answer from what
it holds and run no `bd` of their own, and read for themselves whenever it is
not there. "Running the watcher" in
[docs/configuration.md](docs/configuration.md) has an example of each.

Anything can watch beads through the watcher. A consumer connects to its
socket and says what it watches. It is sent each of those beads as one line of
JSON, first as they stand and then each time one changes. This one watches a
project and prints every bead it hears of:

```python
import json, os, socket, sys

project = sys.argv[1]
at = os.path.join(os.environ["XDG_RUNTIME_DIR"], "beady-eye", "watcher.sock")

watcher = socket.socket(socket.AF_UNIX)
watcher.connect(at)        # refused: no watcher, so nothing is known
watcher.settimeout(60)     # an alive line is due every 20 seconds
watcher.sendall(f"watch {project}\n".encode())

try:
    for line in watcher.makefile():
        said = json.loads(line)
        if said["line"] == "bead":
            print(said["row"]["id"], said["row"]["status"], flush=True)
        elif said["line"] == "gone":
            print(said["id"], "gone", flush=True)
        elif said["line"] == "freshness" and said["tracker"] != "ok":
            print(project, "unreachable, last read", said["as_of"], flush=True)
except TimeoutError:
    sys.exit("the watcher has wedged")
sys.exit("the watcher has gone")
```

It starts from the beads that are not closed. A bead filed after it connected
arrives as a line of its own, and so does a bead that closes:

```console
$ python3 watch.py summit-works
smt-4kd3p open
smt-4kd3p.20 blocked
smt-4kd3p.21 open
smt-4kd3p.20 closed
```

The script tells a quiet watcher from one that has gone. A watcher that is up
sends an alive line every 20 seconds, however quiet its trackers are. So a
refused connection, a closed one, or a minute of silence means nothing is
watching, and the script stops rather than act on what it has not been told.
A tracker the watcher cannot reach is reported in that project's freshness
line, and the beads already sent stand as the last known. Where a project's
entry sets `events_journal = true`, the watcher also sends each of bd's event
records as an `event` line, which says who made a change and carries the text
of a comment.
[docs/design.md](docs/design.md) has every line the watcher sends, under
"Watching".

A Claude Code session can be one of those consumers. The `beady-eye` plugin
gives it `watch`, `unwatch` and `watching` tools, and tells it when a bead it
watches changes status, becomes ready, is commented on or goes. Its
`using-beady-eye` skill tells the session how to read a change and when to
unwatch. It needs Node
and a watcher on the same machine. Add this repository as a marketplace pinned
to a plugin release, and install the plugin from it:

```console
$ claude plugin marketplace add CodeForBreakfast/beady-eye#plugin-v0.5.1
$ claude plugin install beady-eye@beady-eye
```

Claude Code delivers a plugin's messages only to a session started with its
channel allowed. A session started any other way still has the tools, and is
never told of a change:

```console
$ claude --dangerously-load-development-channels plugin:beady-eye@beady-eye
```

## Reading any bead

`bdi read <project>` reads one bead whatever its status, a list of beads, or
the tracker's events, and prints `bd`'s JSON. It reads any project the config
names, from anywhere, as `bdi bd` enters it, so a script needs no map of
trackers or credentials:

```console
$ bdi read kadath show kad-1                  # with its comments and the beads that depend on it
$ bdi read kadath list --status closed --label survey
$ bdi read kadath events --since 41
```

A tracker `bd` cannot reach is an error, never an empty answer. `events` needs
the project's `events_journal = true`.
[Reading any bead](docs/configuration.md#reading-any-bead) has the rest.

## Writing back

beady-eye writes to a tracker in two ways.
`bdi bd` writes what a person decided, such as a comment, a close or a deferral,
and small facts a script records under metadata keys your config allows.
`bdi gates` writes what GitHub, the clock and other beads say about a wait.
Each works in a tracker the config names, with that project's own `bd`.

Each light-touch write is one `bd` command. In the terminal, open a bead and
press its key. The foot of a bead's window names each write the bead takes,
with its key. Those are the writes In a browser, above, offers for the bead,
and a release where the eye flags a claim with no live agent. On a `bdi web` started with `--writes`, each bead's page offers
each write that applies to the bead, as In a browser, above, says. Anywhere
else, `bdi bd <project>` passes the `bd` command on:

| write | `bdi bd <project> …` | key |
|---|---|---|
| comment | `comments add <bead> -- <text>` | `m` |
| close, with a reason or none | `close <bead> [--reason <reason>]` | `x` |
| reopen | `reopen <bead>` | `o` |
| respond to a bead that needs a human | `human respond <bead> <response>` or `human respond <bead> --response <response>` | `R` |
| dismiss a bead that needs a human | `human dismiss <bead> [<reason>]` | `X` |
| defer until a date, or with none until it is undeferred | `defer <bead> [--until <date>]` | `z`, with a date |
| release the claim of an agent that is gone | `unclaim <bead> --if-assignee <holder>` | `u` |
| set the priority | `update <bead> --priority <p>` | `p` |
| set or clear a bead's A2UI surface | `update <bead> --set-metadata <key>=<surface>` or `update <bead> --unset-metadata <key>` | none |
| set or clear another metadata key your config allows | `update <bead> --set-metadata <key>=<value>` or `update <bead> --unset-metadata <key>` | none |

No other `bd` command is passed, and no flag but the one each write takes.
The surface's `<key>` is the one `[a2ui] surface_key` names in the config, and
[`[bd] writable_metadata`](docs/configuration.md#bd) lists the others. No
other metadata key is passed. A scheduled job can make these writes with nobody
present: `bdi bd` exits as `bd` does, so a write that did not land exits
non-zero and says why.
A flag's value that starts with a dash is joined to it, as
`--reason='-1, a duplicate'`, and a comment or response that starts with one
goes after `--`. `u` is offered only on a bead the eye flags as a claim with
no live agent, and it names the holder, so `bd` refuses it if the bead's
assignee has changed since. `bdi bd <project> unclaim` checks no agent, so
whatever calls it decides the agent has gone. It needs bd 1.2.0 or newer, the first with
`--if-assignee`. `bdi --beads` gives each bead deferred to a date
its `defer_until`. Responding and dismissing both close the bead, as
`bd` does. `X` and the page's dismiss form give no reason, so give one through
`bdi bd` where it matters. Anything bigger, such as a new
title, a dependency or a new bead, is an agent's job: comment on the bead to
ask for it.

`bdi bd` runs that project's `bd` the way the eye reads it, so whatever asks
needs no map of trackers or credentials. Nothing after the project can pick
another tracker, and neither can a `BEADS_` or `BD_` variable the caller
exports. What the project's own directory sets still applies, except where the
config names the server itself. So a permission rule on `bdi bd <project>`
holds a caller to that one project, provided the caller cannot choose the
`HOME` or `PATH` that `bdi` runs with, and the project's tracker has no routes
that send an id it does not hold elsewhere.

The terminal and `bdi bd` name no actor, so `bd` records the one the
project's environment gives it, as it would for a `bd` you ran there. A
writable `bdi web` names its `[web] actor`, which wins over the environment.

`bdi gates` settles the beads waiting on pull requests. Whoever opens the pull
request records the wait as a beads gate on its number, and `bdi gates` never
creates one:

```console
$ bd gate create --type=gh:pr --blocks dun-7 --await-id=12
```

The gate names its repository in `repo` metadata, as `OWNER/REPO`.
`bd gate create` copies it from the bead the gate blocks, and where that bead
has none, `bd update <gate> --set-metadata repo=dunwich/arkham` sets it. A
gate that names none waits in its project's repository, as `bd gate check`
takes it: the one gh picks from the project's checkout, or the `repo` the
project's config entry names, which a project read from a server needs. The
eye draws the gate under the bead it blocks, and links it to its pull request
only through a badge in your config:

```toml
[[badges]]
key      = "metadata.repo"
when     = { await_type = "gh:pr", await_id = "[0-9]+" }
match    = "(?<owner>[A-Za-z0-9_.-]+)/(?<name>[A-Za-z0-9_.-]+)"
render   = "⇢ {name} #{await_id}"
short    = "⇢ #{await_id}"
link     = "https://github.com/{owner}/{name}/pull/{await_id}"
drawn_on = "blocked"
```

`bdi gates` looks at every configured project's open gh:pr gates and asks
GitHub, through `gh`, where each pull request stands. A merge closes the gate,
so the bead it held back becomes ready. A gate with `awaits=ready_for_review` in
its metadata closes sooner, once the pull request leaves draft, and so does
one with `awaits=approved`, once GitHub's review decision is approved. A close
without a merge leaves the gate open and comments once on that bead, so whoever
waits on it hears. So do failing or passing checks on the pull request's head commit, a
conflict between that commit and its base, each review submitted, and each
comment on the pull request's conversation, once for each commit, review or
comment. Then it looks again a minute later, until it is stopped. Run it under whatever supervises your processes, as you would the watcher.
Given `--listen` and the webhook's secret, it also takes GitHub's deliveries
about pull requests, their reviews and comments, check suites and statuses, and
settles a pull request when GitHub says it moved rather than at the next look.
Each look reads every polled tracker's gates again, and `poll`, `--poll` and
`--no-poll` mean what they mean to a view. Given `--socket`, it takes the
producer lines a view takes, and stops reading a tracker on each look once a
producer covers it. From then on that tracker is read only when its
producer says it changed, and a producer that falls silent is reported.
"Settling pull-request gates" in [docs/configuration.md](docs/configuration.md)
has a unit to run it under, the webhook, and every line it prints.

A bead can wait on someone else's repository the same way. A `gh:issue` gate,
with the issue's number as its await id, closes once that issue closes. A
`gh:release` gate, with no await id, closes once the repository publishes a
release after the gate was made. A `gh:run` gate, with a workflow run's id as
its await id, closes once that run succeeds or is skipped. All three name their repository
in `repo`, and `bdi gates` settles them on each look. A `timer` gate closes at its deadline,
its timeout after it was made, without a read of its tracker on the clock. A
`bead` gate, with a bead's id as its await id, closes once that bead closes,
in the gate's own tracker or in another project the config names. Where a
producer covers the bead's tracker, the gate closes moments after the producer
says that tracker changed.

## What it needs

- **Linux or macOS.** Unix sockets and unix signals. Windows would need a
  different ritual entirely.
- **bd 1.1.0 or newer.** An older one is reported on the project's line rather
  than obeyed. Packaged builds lag, so check what yours says.
- **A tracker bd can open.** Server or embedded. A Dolt server wants a
  password, and it reaches bd in `BEADS_DOLT_PASSWORD`, from your shell or from
  a project's `credential_command`.
- **herdr, for the agents.** Without it you get the trees and the claims, and
  every tree is drawn. With it you see what each agent is doing: the live pane
  beside each bead an agent claimed, and the tail of what it is saying. It also
  shows a claim with no pane behind it, and a pane that toils on nothing any
  bead has heard of.
  With `bdi` on your `PATH`, a binding in herdr's config opens it as a popup
  on the focused pane's project, and `q` puts it away again:

  ```toml
  [[keys.command]]
  key = "prefix+shift+i"
  type = "popup"
  command = "bdi"
  ```
- **git, for worktrees.** Without it the project is named after its directory
  and a pane cannot be placed by worktree.
- **gh, for `bdi gates`.** It settles what the account `gh` is signed in to can
  see, and its token needs the read access
  [the configuration reference](docs/configuration.md) lists. Nothing else in
  `bdi` asks GitHub anything.
- **A terminal that honours OSC 52**, for `y`. Terminal.app does not, and says
  nothing about it.

## Status

Released, and gazed into daily by the people who wrote it. It has not yet
gazed back. The design is in [docs/design.md](docs/design.md). It is made at
[Code For Breakfast](https://codeforbreakfast.co/beady-eye), where it has a
page of its own.

Versions are `0.x`, and a breaking change bumps the minor. Pin a tag. `1.0.0`
arrives when the shape has settled, not when something breaks.
