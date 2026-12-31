# Configuring `bdi`

`bdi` reads `~/.config/beady-eye/config.toml`, or the file `--config` names,
and re-reads it while running: an edit takes effect a couple of seconds later.
A file that does not parse leaves the previous config in force and says so at
the foot until it is fixed. `bdi web` re-reads it the same way. It has no foot,
so it says so on stderr instead.

Three things in the file wait for a restart, in the view and in `bdi web`
alike. Two are connections the run makes when it starts. The run goes on
listening on the `[changes] socket` it opened and reading through the
`[watcher] socket` it found. A project added while it runs is still asked of
that watcher, and read directly only where the watcher does not answer for it.
The third is `[bd] deadline_seconds`, which the run keeps from its start.

The view also keeps the agent providers it started with, so adding or
removing an `[hc]` table takes effect at the next start.

A key `bdi` does not read is refused, and the refusal names the key and the
table it was written in:

```
unknown field `refresh_second`, expected one of `refresh_seconds`, `unanswered_after_seconds`, `tail_refresh_millis`, `agent_refresh_seconds`, `wheel_notch_lines`
in `tui`
```

While running, that is a file that does not parse, and the previous config
stays in force as above.

Everything has a default except the project list:

```toml
[[projects]]
name = "arkham"
path = "/home/you/arkham"

[[projects]]
name = "dunwich"
path = "/srv/work/dunwich"
environment_command = "nix develop -c"
prefix = "dun"

[[projects]]
name = "kadath"
path = "/home/you/dev/kadath"
credential_command = "secret-tool lookup tracker kadath"

[[projects.badges]]
key    = "metadata.pr_ref"
render = "⇢ kadath/{}"

[[projects]]
name = "innsmouth"
database = "innsmouth"
user = "innsmouth"
credential_command = "secret-tool lookup tracker innsmouth"

[dolt]
host = "db.example.invalid"
port = 3306
user = "reader"

[roots.explicit]
arkham = ["ark-1", "ark-10"]

[[badges]]
key    = "metadata.pr_ref"
render = "⇢ {}"

[[badges]]
key    = "metadata.stage"
match  = "review"
render = "⏸ in review"

[join]
pane_key = "agent_pane"
agent_session_key = "agent_session"

[delivery]
outside_key = "borrowed"
outcome_label = "landed"

[a2ui]
surface_key = "a2ui_surface"

[changes]
socket = "/run/user/1000/beady-eye/changes.sock"
covered_for_seconds = 60

[watcher]
socket = "/run/user/1000/beady-eye/watcher.sock"

[gates]
poll_seconds = 60
owners = ["dunwich"]

[web]
actor = "carter"

[anomalies]
stale_claim_days = 30

[bd]
deadline_seconds = 60
writable_metadata = ["berth"]

[tui]
refresh_seconds = 30
unanswered_after_seconds = 30
tail_refresh_millis = 250
agent_refresh_seconds = 10
wheel_notch_lines = 3

[theme]
background = "light"

[tail.crop]
claude = "claude-code"

[row]
identity = ["glyph", "id"]
title    = ["title", "badges"]
state    = ["progress", "agent", "anomalies"]
```

## Making a run repeatable

`BDI_CLOCK_STANDS_AT` is an environment variable rather than a key. Set to an
instant such as `2026-06-01T12:00:00Z`, it is the time `bdi` takes it to be for
the whole run, so two runs over the same beads and agents write the same
output. Do it where no `bdi watch` is running, because a snapshot from one
carries the time the watcher made it. Projects are not polled under it, and
`bdi watch`, `bdi web` and `bdi gates` do not start. [The invented
dataset](invented-dataset.md#holding-the-clock-still) has the whole of it.

## Which projects a run reads

With a config naming several projects, the directory you start in decides.
Under one of them, meaning its directory, a repository inside it, or a linked
worktree, `bdi` reads that project alone and says so on screen. Anywhere else,
it reads all of them.

`--all-projects` reads every configured project from anywhere. `--project NAME`
(repeatable) reads only those, from anywhere. A bead named on the command line
as `PROJECT:ID` adds its tree to the run, and reads that project if the
directory would have left it out. `bdi` starts focused on that bead, as
`Shift+F` on it would. Under `--json`, a project with a bead named in it
writes only the trees those beads are in, and every other project read writes
all of its trees.

A blocker in a project the directory left out is read where that project
[states its prefix](#projects), and only what the blocker reaches is drawn
from it. Under `--project`, a blocker in a project left out is reported as not
read.

Every project a run reads adds its tracker's reads and its trees, so read the
fewest that answer the question:

| Question | Scope |
|---|---|
| One project's work | start `bdi` in its directory |
| One bead and everything it waits on, in any project | start in the bead's project and name it as `PROJECT:ID` |
| A known set of projects | `--project NAME`, once for each |
| Every project, such as what waits on a bead | `--all-projects` |

Without a config, the one project is named after the repository's `origin`
remote, or its directory if there is no remote or no git. `BDI_PROJECT` in the
environment overrides that name, which keeps one name across machines that
cloned into differently-named directories.

## `[[projects]]`

A `name` and the `path` of its repository, or the `database` its tracker
keeps on a Dolt server, as
[A project with no checkout](#a-project-with-no-checkout) describes. The
name is how `bdi` tells one tracker's beads from another's, so no two
projects share one.

**`environment_command`** is the wrapper you would type yourself to enter the
project's environment. A directory with an `.envrc`, on a machine with direnv,
needs nothing: `bdi` enters it with `direnv exec .` on its own. Otherwise name
the wrapper:

| entered with | write |
|---|---|
| nix | `environment_command = "nix develop -c"` |
| mise | `environment_command = "mise exec --"` |
| direnv, from an `.envrc` somewhere else | `environment_command = "direnv exec ."` |

The command runs in the project's directory. It is split on spaces with no
quoting, so an argument containing a space is written as a list:

```toml
environment_command = ["nix", "develop", ".#dev shell", "-c"]
```

The tracker is read with the `bd` that environment supplies, the one you would
get by standing in the directory yourself. A project whose environment `bdi`
could not produce is not read at all, and the screen says so; on a fresh clone
that is usually an `.envrc` waiting for `direnv allow`. There is no fallback to
some other `bd`, and [Each tracker read by its own bd](#each-tracker-read-by-its-own-bd)
says why.

**`credential_command`** is a command whose stdout is the tracker's password.
It runs inside the project's environment, and its output is captured rather
than passed on a command line, so the password never shows in `ps`.

**`prefix`** is the prefix the project's tracker gives its beads, written as
`bd init --prefix` takes it: `prefix = "dun"` for beads named `dun-7`. `bdi`
learns a prefix from the beads a tracker answers with, so this only matters
for a project it has not read. With it, a blocker carrying the prefix is known
to be this project's bead. Where the directory `bdi` was started in chose what
to read, `bdi` then reads this project, draws the blocker as the bead it is,
and goes on reading the project from then on. It draws the blocker's children
and blockers with it, and none of the project's own trees. Under `--project` it says the
blocker is this project's bead, which was not read. A blocker carrying another
prefix is never put down to this project. A project
stating none may hold any blocker whose prefix no answer carries, so the line
lists it among the projects not read.

**`repo`** is the GitHub repository a gate in this tracker waits in where
the gate names none, written as `OWNER/REPO`, or as `HOST/OWNER/REPO` on a
host other than GitHub. bd asks gh about such a gate from the checkout it runs
in, so a project whose checkout is on github.com needs no `repo`. `bdi` takes
the repository gh would ask about there. That is the remote `gh repo
set-default` chose, or else the first of `upstream`, `github`, `origin` and
then the rest. gh passes over a remote on a host it is not signed in to, and
`bdi` cannot see which those are. So where that remote is on a host other
than github.com, `bdi` names no repository, and the entry names it with
`repo`. A `repo` you write outranks the checkout's remotes. A [project with
no checkout](#a-project-with-no-checkout) has no remotes to read, so `repo`
is the only way its gates get a repository.

**`poll`** says how this project is kept current. Left out, the project polls
until a producer [says it covers the project](#telling-bdi-a-project-changed),
and then polls no more for the rest of the run. A project naming `serve`
and leaving `poll` out polls whatever covers it, because bd serve's stream
can miss a write. `poll = true` polls whatever covers the project. `poll = false` never polls, and relies on something
telling `bdi` when the project changed from the start. Nothing covers for a
producer that dies, so a project that does not poll turns its mark to `?` once
nothing has vouched for it for `covered_for_seconds`.

[`bdi gates`](#settling-pull-request-gates) takes `poll` the same way: a
project that polls has its tracker read on every look. A `poll = false`
tracker is read once when `bdi gates` starts, and after that only when a
producer or [the watcher](#running-the-watcher) reports it changed. So where
nothing reports it, `bdi gates` never sees a gate written there after it
started.

**`events_journal = true`** says that every writer to this project's tracker
keeps bd's events journal. [The watcher](#running-the-watcher) then reads
the journal whenever the project has moved, and sends each record to the
consumers watching the bead it names, ahead of the bead's new state. bd turns
the journal on clone by clone, with `bd config set events-journal true`, and
cannot tell a reader whether every other writer has done the same. So the key
is your word for it, and a writer without the journal leaves a gap that
nothing reports. bdi's own writes, through `bdi bd` and `bdi gates`, keep the
journal wherever the key is set. Without the key the watcher sends no records,
and tells each consumer `"events": "off"`. [`bdi read <project>
events`](#reading-any-bead) reads the journal only where the key is set.

When it starts, the watcher asks bd where the journal ends and sends nothing
from before then. On a tracker in bd's embedded Dolt, which answers no
`bd sql`, it reads the whole journal once to find that out. Where bd has
pruned the journal past a record the watcher had not yet read, the watcher
tells each consumer once that the journal is unreadable, and then sends the
records bd kept.

`bdi web` and the view do not use it. The journal gives the watcher the
records it sends to consumers watching a bead, and a page or the view draws
each bead as it now stands rather than the records of how it got there.

**`serve`** is the address this project's `bd serve` listens on, written as
`bd serve --addr` takes it: `serve = "127.0.0.1:8742"`. [The
watcher](#running-the-watcher) then follows bd serve's event stream, which
carries every write bd journalled, whichever bd client made it. A journalled
write is read within seconds. bd journals a write only where the process
making it asks bd to, with `BD_EVENTS_JOURNAL` or its own clone's
`events-journal`, so a write from any other process never reaches the
stream. The project's poll reads that write instead, at the next interval,
because a project naming `serve` polls unless it says `poll = false`. bd
serve sends a heartbeat on a quiet stream every 20 seconds, and each one
vouches for the project. The stream needs bd's events journal turned on
where bd serve runs.

A stream that drops, or says nothing for 30 seconds, is followed again from
the last record the watcher read. Where bd has pruned the journal past that
record, the watcher reads the project in full once and follows the stream
from the journal's end. A project that says `poll = false` is not polled
while its stream is down, so once nothing has vouched for it for
`covered_for_seconds`, the watcher tells its consumers it has lapsed, and the
beads already sent stand as the last known. A project naming no `serve` is
polled as `poll` says.

`bdi web` and the view do not follow the stream themselves. Each reads a
project through the watcher where one runs, so a write the stream carries
reaches them as soon as the watcher has read it. For a project that also
sets `events_journal`, `bdi --json` and `bdi --beads` ask bd serve where the
journal ends, and wait up to 15 seconds for the watcher to have read that
far, so a run straight after a journalled write shows it. Past that, the run
gives the project as the watcher last read it, and names it in
`behind_the_journal` and on stderr.

**`on_dolt_server = true`** says that this checkout's tracker is on the
server [`[dolt]`](#the-dolt-server) names, and `bdi` then tells bd to reach it
there.

### The Dolt server

**`[dolt]`** names one Dolt server, for the entries whose trackers are on it:

```toml
[dolt]
host = "db.example.invalid"
port = 3306
user = "reader"    # for a project with no checkout, unless it names its own

[[projects]]
name = "kadath"
path = "/home/you/dev/kadath"
on_dolt_server = true
```

**A checkout on a server needs `on_dolt_server` for `bdi bd`, `bdi read` and a
writable `bdi web` from bd 1.4.2.** That bd sends no password to a server that
only the checkout's `.beads` names, until something else has confirmed it. A
shell can confirm it by exporting `BEADS_DOLT_SERVER_HOST`, but those three
pass on no choice of tracker their caller exports. A server the project's own
environment names, such as in its `.envrc`, still reaches bd without the key.

With the key, `bdi` sets `BEADS_DOLT_SERVER_HOST` and `_PORT` from `[dolt]`
and `BEADS_DOLT_SERVER_MODE=1` for every bd it runs for the project. They win
over what the checkout and its environment name, so `[dolt]` may name a proxy
in front of the server. The database and the user still come from the
checkout. Leave the key out for a checkout on another server or in bd's
embedded storage, because bd would look for its database on this server.

`bdi` refuses the key on a project naming a `database`.

### A project with no checkout

A tracker on a Dolt server can be read from a machine holding no checkout of
its project. The entry names the tracker's **`database`** in place of a
`path`, and the server is the one [`[dolt]`](#the-dolt-server) names:

```toml
[[projects]]
name = "innsmouth"
database = "innsmouth"
user = "innsmouth"
credential_command = "secret-tool lookup tracker innsmouth"
repo = "innsmouth/harbour"    # where a gate naming no repository waits
```

bd is told where the tracker is in `BEADS_DOLT_SERVER_HOST`, `_PORT`, `_MODE`,
`_DATABASE` and `_USER`, and finds no `.beads` of the project's. An entry
needs a host, a port, a database and a user, because bd would take any it is
not told from the shell `bdi` was started in. So `bdi` runs it in a directory
of its own under `~/.cache/beady-eye/trackers/`, one per database, and makes
that directory again whenever it is gone. The password
comes from the entry's `credential_command` or the shell `bdi` was started in,
as it does for a checkout. A user that only reads the database is enough for
`bdi`'s view and the watcher. The light-touch writes, from `bdi bd`, the view
or a writable `bdi web`, and `bdi gates` write, and on a Dolt server bd's own
commit of a write needs every privilege on the database.

Without a checkout there is no environment to enter, so the tracker is read
with the `bd` on `bdi`'s own `PATH`, unless the entry names an
`environment_command` that supplies another. A project with no checkout holds
no directory, so the directory `bdi` starts in never chooses it. It is read
wherever `bdi` reads every project, and under `--project`.

## `[roots.explicit]`

Trees to draw beyond the ones `bdi` finds for itself, listed under the project
whose tracker holds them. Bead prefixes are per-tracker, so an id has to be
placed.

## `[[badges]]`

Draw a value beside every bead that carries it. An entry names one value and
says what the row carries for it:

| written | what it says | needed |
|---|---|---|
| `key` | which value of the bead this badge draws | yes |
| `render` | the text the row carries | yes |
| `match` | which values this badge draws on, and how the value comes apart | no |
| `when` | fields of the bead that must each match a pattern for the badge to draw | no |
| `unless` | fields of the bead that stop the badge drawing where any one matches | no |
| `short` | what the row carries instead where `render` will not fit | no |
| `link` | where the badge points | no |
| `colour` | what it is drawn in | no |
| `drawn_on` | which rows it is drawn on | no |

`key` names a value of the bead. A field of the bead is its own name, so
`external_ref` reads the external reference, and whatever `bd` puts on a row is
readable this way, under the name `bd` spells it. A field holding an object is
a value at a time, the two joined with a dot. Metadata is where the names are
yours rather than `bd`'s, and `bdi` has heard of none of them: a key you called
`jira` is read by `metadata.jira`.

The name is split once, so a metadata key of `helio.ticket` is written
`metadata.helio.ticket` and reads as itself.

A badge on `heartbeat_at` or `lease_expires_at` can lag. From beads 1.3.0 a
heartbeat changes only those two values. `bdi` does not re-read a project for
that, so a badge on either of them updates only when something else in the
tracker changes.

A key naming a value the bead does not hold draws no badge and says nothing. So
does one naming a whole object rather than a value inside it, and one naming a
list.

`[join]`'s `pane_key` and `agent_session_key` are metadata keys on their own,
with no field in front of them. A pane id and an agent session are only ever
written in metadata, so there is nowhere else either could be read from.

`render` is the text, with `{}` for the whole value. `match` restricts the badge
to the values a pattern matches, and the pattern is anchored against the whole
value: `human` draws on `human` and not on `inhumane`.

**Several entries may name one key, and they are tried in the order you wrote
them.** The first whose `match` and conditions read the value is the badge the row draws, and
the ones below it are never tried. So write the shape you expect first and the
shapes you will settle for under it. A value none of them reads draws nothing,
and [What a badge says when it cannot do what you asked](#what-a-badge-says-when-it-cannot-do-what-you-asked)
has that case.

A capture the pattern names is `render`'s to place by that name:

```toml
[[badges]]
key    = "metadata.pr_ref"
match  = "[^/]+/(?<repo>[^#]+)#(?<number>[0-9]+)"
render = "⇢ {repo} #{number}"
```

So is any field of the bead, named as `key` names one. Where a capture and a
field share a name, the capture is placed.

`when` and `unless` look at the rest of the bead. Each is a table from a field,
named as `key` names one, to a pattern anchored as `match` is. The badge draws
only where every pattern in `when` matches, and not where any pattern in
`unless` does. A field the bead does not hold reads as empty, so `""` asks for
its absence and `".+"` for its presence. A list, such as `labels`, matches
where any one of its members does. Where you want either of two conditions,
write two badges.

```toml
[[badges]]
key    = "assignee"
when   = { "metadata.agent_pane" = "", labels = "human" }
unless = { status = "closed" }
render = "? {}"
```

`link` is where the badge points, written as a template over the same captures and fields
`render` reads. A badge that has one is drawn underlined, and the underline is
the whole of what a reader sees about it — the URL is nowhere in the text on the
row. The badge is also emitted as a terminal hyperlink, so a terminal that
supports one opens the page when the reader clicks the badge, though some want a
modifier held: [Opening a badge](#opening-a-badge) has that.

```toml
[[badges]]
key    = "metadata.pr_ref"
match  = "(?<owner>[^/]+)/(?<repo>[^#]+)#(?<number>[0-9]+)"
render = "⇢ #{number}"
link   = "https://forge.invalid/{owner}/{repo}/pull/{number}"
```

**A `link` naming something this value did not supply is no link at all.** A
`pr_ref` written as a bare `12` gives an optional `owner` and `repo`
nothing, and a URL built round the parts that were never there points at
somewhere else. The badge still draws its `render`; it just has nowhere to go.

`short` is what the row carries where it has no room for the `render`, written
as a template over those same captures. A badge with only one length is the
first thing a narrow pane drops; one with two survives, saying less:

```toml
[[badges]]
key    = "metadata.pr_ref"
match  = "(?<owner>[^/]+)/(?<repo>[^#]+)#(?<number>[0-9]+)"
render = "⇢ {repo} #{number}"
short  = "⇢ #{number}"
```

A shortened badge is one the row kept whole, so it still opens the page.
`bdi web` draws the `short` wherever the `render` would be cut on that line,
in a narrow window or on a phone. That takes the page's script, so a browser
running none draws the `render`, cut short.

**A `short` naming something this value did not supply is no short form at
all**, by the rule `link` follows and for the same reason: `⇢ #{number}` with no
number in it is a template on the row where a reference belongs. The badge keeps
its one length, and a pane too narrow for that still drops it.

`colour` is what the badge is drawn in. A badge that names none is drawn in the
tone of the row it sits on.

**`colour = "status"` is the one worth reaching for first.** It draws the badge
in the colour that bead's status is drawn in, which is the colour of its id on
the same row. A ticket in another tracker then reads as red on a blocked bead
and orange on an in-progress one, without your having to say so anywhere. It is
the only name here that follows the bead: every other one draws the same badge
the same way on every row.

```toml
[[badges]]
key    = "metadata.jira"
match  = "(?<ticket>[A-Z]+-[0-9]+)"
render = "{ticket}"
colour = "status"
```

**A slot of `bdi`'s own palette** draws the badge in whatever that slot is drawn
in, and moves with your theme as that slot does. What each slot means is what it
means everywhere else on the screen:

| written | what `bdi` draws in it |
|---|---|
| `agent` | a live agent is here |
| `attention` | this wants looking at |
| `identity` | a bead's id at the head of its window |
| `status_open` `status_in_progress` `status_blocked` `status_closed` `status_deferred` | `bd`'s own colour for each status, as a fixed colour rather than this bead's |
| `tier_staffed` `tier_open` `tier_finished` | the three rungs of how live a row is, as a fixed treatment rather than this row's |
| `structure` | the box-drawing the tree is shaped from |
| `quiet` | metadata, chrome, an affordance, a rule |
| `page` | every row of the bead window |
| `plain` | `bdi`'s own sentence about a forest where nothing went wrong |
| `code` | a code span or a code block |
| `selected` | the row under the cursor |
| `title` | a window's own name, on its border |
| `section` | `bd show`'s section names |
| `heading` `emphasis` `strong` | a heading, an emphasis and a strong word in prose |
| `link` | somewhere to go |

`selected`, `title`, `section`, `heading`, `emphasis`, `strong` and `link` are a
weight rather than a colour, so a badge naming one of them comes out bold,
italic, underlined or reversed and takes the row's tone for its colour. A badge
with a `link` is drawn underlined already, and `colour = "link"` is how to have
the underline without one. `voice`, the tone the tail band speaks in, is the one
treatment `bdi` names that a badge cannot: it is chosen from your declared
background rather than being one colour.

**A colour you write** is drawn exactly as written, and is the one kind your
theme cannot move. Write it as `#rrggbb`, as one of the sixteen by name, or as
an index into your terminal's palette:

```toml
[[badges]]
key    = "metadata.design"
render = "✎ {}"
colour = "#c71585"
```

`bdi` has no idea what your metadata means and draws the badge as written.

`drawn_on` says which rows draw the badge. `"own"`, the default, draws it on its
bead's row alone.

**`drawn_on = "blocked"` also draws it on the row of each bead its bead blocks,**
while that row rests shut and the blocker is still open. A blocker hangs under the
bead it blocks, so the fold keeps the blocker's row off the screen, and what
that row carries, such as a pull request's link, is often why the bead waits.
The badge goes after the row's own, so a bead with two such blockers draws
both. Only a bead blocked directly draws it, and a parent never draws its
child's.

Leave it out for a badge that would read on another row as that bead's own,
such as a ticket key.

```toml
[[badges]]
key      = "metadata.repo"
when     = { await_type = "gh:pr", await_id = "[0-9]+" }
render   = "⇢ #{await_id}"
drawn_on = "blocked"
```

## `[[projects.badges]]`

What one project draws ahead of this list, for the keys it names and no others.
A shared list can only say what the value itself carries, so a project whose
`pr_ref` leaves out its owner and repository needs an entry of its own to
supply them. Every key a project stays silent about keeps drawing what
`[[badges]]` says.

**A project's entries for a key are tried before the `[[badges]]` entries for
that key, and replace none of them.** They sit where the first `[[badges]]` entry
for the key sat, so naming a key does not move the row's other badges. The shared
entries for that key follow, in the order they were written. Keys only the
project names come last.

So a project wins a value by being tried first, not by taking anything away. A
value its own entries do not read falls through to the `[[badges]]` entries
underneath them, and draws whatever it would have drawn had the project named
nothing.

That is why one entry is usually all a project needs. It names the shape its own
tracker writes, and every other shape keeps being read by the shared list.

A project cannot silence a `[[badges]]` entry. Naming a key puts your own entries
first; it does not take the shared ones away.

**A project's own keys have to come before its badges.** `[[projects.badges]]`
opens a table of its own, so `name`, `path` or anything else written after it
belongs to the badge, which refuses it:

```
unknown field `path`, expected one of `key`, `match`, `when`, `unless`, `render`, `short`, `link`, `colour`, `drawn_on`
in `projects.badges`
```

## `[[views]]`

A view is a list of beads that you name and define. `v` opens the first view in
place of the forest. Each later press opens the next view, and the press after
the last view puts the forest back. A view lists the unfinished beads its
conditions select, across every project the run reads. It shows each bead once,
the most urgent first, and draws each row as the ready list does.

`r` in a view lists only those of its beads the ready list would show. Those
are the beads being worked or with a live agent, and the beads whose blockers
have all closed, in any project the run reads, that have no open child. The
heading then says so, as in `to sign · ready · 3`, and `r` again shows the whole
view. `v` keeps `r` on as it steps through the views, and the press after the
last view then puts the ready list back rather than the forest.

| written | what it says | needed |
|---|---|---|
| `name` | what the view is called, and the heading it draws under | yes |
| `select` | the sets of conditions a bead can meet to be in the view | yes |

Each `[[views.select]]` is one set of conditions. A bead is in the view when it
meets any one of them:

| written | what it says | needed |
|---|---|---|
| `projects` | the projects whose beads this select takes; every project where it names none | no |
| `when` | fields of the bead that must each match a pattern | no |
| `unless` | fields of the bead that keep it out where any one matches | no |

`when` and `unless` read a bead exactly as a badge's do. A list such as
`labels` matches where any one of its members does. So `unless = { labels =
"held" }` keeps out a bead labelled `held`, whatever other labels it carries. A
select with neither takes every unfinished bead of its projects.

```toml
[[views]]
name = "to sign"

[[views.select]]
when = { labels = "signing|countersigning" }

[[views.select]]
projects = ["dunwich"]
when   = { labels = "survey" }
unless = { labels = "held" }

[[views]]
name = "urgent"

[[views.select]]
when = { priority = "0" }
```

A view matches only a bead's own fields, never the beads it waits on or the
beads that wait on it.

## Badging the systems you reference

`bdi` draws one reference with no badge configured: the pull request a beads
`gh:pr` gate waits on, which the first shape below describes. Every other
reference is one you write. The other shapes are what a reference usually looks
like, and each is built the same way whichever place it is read from: a `match`
that reads the value apart, a `render` that says what the row carries, and a
`link` that rebuilds the address.

**Which place you read depends on who wrote the reference.** One of beads' sync
adapters fills `external_ref`, whose `tracker.IssueTracker` contract parses and
writes it, so a badge on that field is `BuildExternalRef` run backwards. A
reference you write by hand goes in metadata, under a key naming the tracker it
points at. beads keeps the `bd:` prefix for itself and `_` for its internal
keys, so a metadata key avoids both.

A bead holds one external reference and as many metadata keys as you write, so
a setup referencing several systems badges all but one of them from metadata.

### A pull request a bead waits on

Record the wait as a beads gate on the pull request's number:

```console
$ bd gate create --type=gh:pr --blocks dun-7 --await-id=12
```

The gate hangs under the bead it blocks. Its repository is its `repo`
metadata, written as `OWNER/REPO`, or as `HOST/OWNER/REPO` for a pull request
on a host other than GitHub. `bd gate create` copies `repo` from the bead the
gate blocks. Where that bead has none, set it on the gate:

```console
$ bd update dun-9 --set-metadata repo=dunwich/arkham
```

A gate left with no `repo` waits in its project's repository, as bd's own
`bd gate check` takes it. That is the project's [`repo`](#projects), or the
repository gh picks from the project's checkout. The badge, the listing and
`bdi gates` all read the gate as naming that repository, and the listing marks
it with `"repo_from": "project"`.

This badge draws `⇢ arkham #12` on the gate, linked to
`https://github.com/dunwich/arkham/pull/12`. A narrow row draws `⇢ #12`. While
`dun-7` rests shut over the gate, `dun-7`'s own row draws the badge.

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

A repository on another host takes a second entry under it, which reads the
values the first one does not:

```toml
[[badges]]
key      = "metadata.repo"
when     = { await_type = "gh:pr", await_id = "[0-9]+" }
match    = "(?<host>[A-Za-z0-9_.-]+)/(?<owner>[A-Za-z0-9_.-]+)/(?<name>[A-Za-z0-9_.-]+)"
render   = "⇢ {name} #{await_id}"
short    = "⇢ #{await_id}"
link     = "https://{host}/{owner}/{name}/pull/{await_id}"
drawn_on = "blocked"
```

A gate with no repository, in its metadata or its project's, or one whose
await id is not a number, draws neither.

[`bdi gates`](#settling-pull-request-gates) closes the gate once the pull
request merges, so the bead it blocks becomes ready.

A gate can instead wait for its pull request to leave draft, such as one
holding back a review that starts once the author marks the pull request ready
for review. Write `awaits=ready_for_review` into the gate's metadata:

```console
$ bd update dun-9 --set-metadata awaits=ready_for_review
```

`bdi gates` closes that gate once the pull request is ready for review, or once
it merges.

A gate can also wait for its pull request to be approved, such as one holding
back a step that starts once the team has reviewed it. Write `awaits=approved`
into the gate's metadata:

```console
$ bd update dun-9 --set-metadata awaits=approved
```

`bdi gates` closes that gate once GitHub's review decision on the pull request
is approved, or once it merges. It counts no approving reviews itself.
GitHub gives no review decision on a repository that does not require reviews,
so a gate waiting for approval there waits for the merge.

`ready_for_review` and `approved` are the only values it knows. It reports a
gate with any other `awaits` value and leaves the gate open.

### An issue tracker key

A bead carrying `jira = "HELIO-412"`:

```toml
[[badges]]
key    = "metadata.jira"
match  = "(?<ticket>[A-Z]+-[0-9]+)"
render = "{ticket}"
link   = "https://jira.invalid/browse/{ticket}"
```

The row draws `HELIO-412` underlined, and it opens the ticket.

### A reference a sync adapter wrote

A bead whose `external_ref` holds `https://jira.invalid/browse/HELIO-412`. The
adapter writes a whole URL, so the badge cuts the identifier out of it and
rebuilds the address it already had:

```toml
[[badges]]
key    = "external_ref"
match  = ".*/(?<ticket>[A-Z]+-[0-9]+)"
render = "{ticket}"
link   = "https://jira.invalid/browse/{ticket}"
```

The row draws `HELIO-412` and opens the ticket. The URL is nowhere in the text,
which is what lets the badge sit beside a title.

### A pull request written as an owner, a repository and a number

A bead carrying `pr_ref = "dunwich/arkham#12"`:

```toml
[[badges]]
key    = "metadata.pr_ref"
match  = "(?<owner>[^/]+)/(?<repo>[^#]+)#(?<number>[0-9]+)"
render = "⇢ {repo} #{number}"
short  = "⇢ #{number}"
link   = "https://forge.invalid/{owner}/{repo}/pull/{number}"
```

The row draws `⇢ arkham #12` and opens the pull request. The owner never reaches
the row: a capture `render` leaves out is still `link`'s to use. Narrow the pane
and the badge drops the repository rather than the row dropping the badge, and
`⇢ #12` opens the same page.

### A bare number, in a project with only one repository

A bead carrying `pr_ref = "12"` has nothing in the value to build an
address out of, and a shared list can only say what the value itself carries.
The project's own entry supplies the rest, and is tried before the shared one:

```toml
[[projects]]
name = "kadath"
path = "/home/you/dev/kadath"

[[projects.badges]]
key    = "metadata.pr_ref"
match  = "(?<number>[0-9]+)"
render = "⇢ #{number}"
link   = "https://forge.invalid/dunwich/kadath/pull/{number}"
```

This is tried first on `kadath`'s beads, and on no other project's, by the rule
[`[[projects.badges]]`](#projectsbadges) gives. The `[[badges]]` entry is still
there underneath it, so a `kadath` bead that does carry an owner and repository
is read by that one as before.

### A reference stored as a full URL

`{}` is the whole value wherever a template takes a capture, `link` included, so
an address needs no rebuilding. `match` still earns its place: it shortens the
row, and it declines a value that is not an address of yours.

```toml
[[badges]]
key    = "metadata.pr_ref"
match  = "https://forge.invalid/[^/]+/(?<repo>[^/]+)/pull/(?<number>[0-9]+)"
render = "⇢ {repo} #{number}"
link   = "{}"
```

### What a badge says when it cannot do what you asked

`match` is how you say which values you want, so a badge whose pattern does not
read the value draws nothing and reports nothing. The next entry for that key is
tried instead. A value no entry for the key reads stays silent: you said which
shapes you wanted, and none of them was this one. Where you would rather see
every value of a key, write a last entry with a permissive pattern, and it draws
whatever the ones above it declined.

What is worth saying is a badge that read the value and then could not keep one
of the other promises its config made. A `link` was written to point somewhere
and a `short` to survive a narrow pane, and a value that defeats either takes
that away while leaving the badge looking ordinary. So the row says so where it
says its anomalies:

| what the badge met | what the row says |
|---|---|
| a value that left part of the `link` unfilled | `no link for pr_ref: its value does not fit the link template` |
| a link holding a control character | `no link for pr_ref: it holds a control character` |
| a value that left part of the `short` unfilled | `no short form for pr_ref: its value does not fit the template` |
| a `short` holding a control character, on a badge with a `link` | `no short form for pr_ref: it holds a control character` |

The first `short` row holds whether or not the badge has a `link`. The second is
about the link: a badge is drawn as one at every width or at none, so a short
form the sequence cannot carry is one the row declines rather than a badge that
is underlined at one width and openable at another.

### Opening a badge

`bdi` captures the mouse at startup so the wheel can move the tree, and a
terminal that registers its open-the-link binding for the ungrabbed case only
will never fire it while `bdi` is up. The binding that survives a grab is the
modified one. In kitty a plain click on a badge does nothing and ctrl+shift+click
opens it, and in herdr a plain click opens it. Those two are what has been tried:
where a plain click does nothing in yours, look for the modifier it wants for a
link under mouse capture.

## `[join]`

`pane_key` is the metadata key that names the herdr pane an agent sits in. It
ties an agent to its bead exactly.

`agent_session_key` is the metadata key that names the agent session of the
agent working the bead, as herdr reports it for the agent's pane. It defaults
to `agent_session`. Where a bead names one, `bdi` draws it against the pane
herdr finds that session in, whichever pane `pane_key` names.

`bdi web` does not use either key. It asks no agent provider, so it has no
panes or sessions to tie a bead to.

## `[hc]`

The table reads the herdr app's terminals beside herdr's panes, through the
app's `hc` command. Without it, `bdi` asks `hc` nothing, because every `hc`
command starts the app's core where none is running.

```toml
[hc]
session_label = "claude.session"
```

`session_label` names the label on a terminal that holds the agent session
running in it. A bead naming that session under `[join]`'s
`agent_session_key` is drawn against the terminal carrying it. Without
`session_label`, the table still reads the app, and a terminal is tied to a
bead only by the address the bead names under `pane_key`. An address is the
one `hc` prints, such as `t7`, or `vps/t7` for a terminal on a machine the
app has added.

A terminal is drawn as a pane once its program has reported a status to the
app. Its state is the one the program last reported.

`f` on a terminal, and `Enter` in the bead window, bring it to the front of the
app's window, in whatever space and tab holds it. `bdi` asks the window through
`herdr-app`, the app's other command, so that has to be on the `PATH` beside
`hc`. Where the window is closed, or no pane in it shows the terminal, the foot
says so and nothing moves.

Where you run more than one of the app's windows, each on an `hc` session of
its own, `bdi` reads the session its environment names and asks the window
`HERDR_APP_HOME` names. Set that wherever you start `bdi`, to the home of the
window on that session. Two sessions can each hold a `t7`, so the wrong window
may bring forward another terminal.

A terminal belongs to the project whose `path` holds its working directory,
as for a herdr pane. A terminal on a machine the app has added is placed by
that machine's directory, so it joins a bead only where its checkout sits at
the `path` this config names.

The app's terminals sit in a session of their own called `herdr app`,
beside herdr's sessions. A machine with the app and without herdr reads the
app alone.

## `[delivery]`

How your setup marks the beads that deliver work through a pull request.
`bdi --beads <bead>` reads them to say which beads in the tree are delivered
and which are in delivery. Neither key has a default, because neither is
bd's.

`outside_key` is the metadata key that marks a `gh:pr` gate as another
effort's pull request, where it holds `true`. Such a gate holds a bead back
without putting it in delivery, and its close delivers nothing. Unset, no
gate is another effort's.

`outcome_label` is the label that marks a molecule's outcome step, the step
the bead it delivers waits on. A bead waiting on one is in delivery through
the gates the step waits on, and is delivered once the step closes. Unset, no
step is an outcome step, and a bead waiting on one waits on it as on any
other bead. A formula whose outcome step is the `gh:pr` gate itself needs no
label.

`bdi web` does not use either key, because it serves a page and does not
print what `--beads` prints.

## `[a2ui]`

`surface_key` is the metadata key that holds a bead's
[A2UI](https://a2ui.org) surface. It has no default, because A2UI is not
bd's. The bead window and `bdi web` each draw the surface this key holds
under the description. In the bead window a reader presses its Buttons
with `Tab` and `Enter` or a click. A press answers an open bead labelled
`human` through `bd human respond` or `bd human dismiss`, with the value of
every input. Where no Button in the surface responds, the window draws a
field under it for a response in the reader's own words, with a button that
sends it. A Button
calling `openUrl` opens its link with the system's opener. `bdi bd <project> update` sets it with `--set-metadata` and
clears it with `--unset-metadata`. The only other metadata keys it writes are
those [`[bd] writable_metadata`](#bd) names. Unset, `bdi` reads a surface from
no key.

## `[changes]`

`socket` is where `bdi` watches for something saying a project's work has
moved. It defaults to `$XDG_RUNTIME_DIR/beady-eye/changes.sock`, and a machine
with no `$XDG_RUNTIME_DIR` has no channel until this names one. `--socket`
overrides it for one run, which is how two `bdi` runs on one machine each get
a channel. [Telling `bdi` where to watch](#telling-bdi-where-to-watch) has
the whole of it. `bdi web` watches it as a view does, so a server with no
`$XDG_RUNTIME_DIR`, such as a container, names a socket here or with
`--socket` to hear producers.

`covered_for_seconds` is how long a project that does not poll is taken to be
current after its last read, or after the last `covered` line or heartbeat
naming it. Past that its mark turns to `?`. The default of 60 is three of the
20-second heartbeats bd serve's event stream sends, so a late heartbeat does
not read as a stream that has gone. A polled project never lapses.

## `[watcher]`

`socket` is where `bdi watch` takes its socket. It defaults to
`$XDG_RUNTIME_DIR/beady-eye/watcher.sock`, and `bdi watch --socket` overrides
it. The path is checked as `[changes]`'s is. `bdi --json` and `bdi --beads`
make the same check before they connect, and also require the socket to be
yours. Where either fails, they read every project themselves. [Running the
watcher](#running-the-watcher) has the rest.

## `[gates]`

What `bdi gates` settles, and how often.
[Settling pull-request gates](#settling-pull-request-gates) has the rest.

`poll_seconds` is how long `bdi gates` waits after one look at the gates before
the next. The default is 60.

`owners` names the repository owners whose gates this `bdi gates` settles,
matched in any case. A gate on a repository of any other owner is left
alone and not reported. Where `owners` is empty, which is the default, every
gate is settled. A gate whose `repo` names no owner is settled only then, and
so are a timer gate and a bead gate, which name no repository. A delivery from GitHub is held
to the same rule.

`excluded_owners` names the repository owners this `bdi gates` leaves alone,
matched in any case, whatever `owners` says. Where two instances split the work
by owner, one names its owners in `owners` and the other names the same owners
in `excluded_owners`. Then a gate on any other owner, such as a pull request
upstream in a dependency, is still settled by the second instance. The default
is empty.

The address deliveries are taken on and the secret they are signed with are
not here. They are given on the command line and in the environment, as
[Taking GitHub's deliveries](#taking-githubs-deliveries) says, so the secret
never sits in a config file.

`bdi web` and the view do not use `[gates]`, because they settle no gate.

## `[web]`

`actor` names the one actor bd records every write from a writable `bdi web`
under. bd records an actor on every write, and the page asks nobody to log
in, so without one a write would carry whatever actor the serving process's
own environment gives bd. `bdi web --writes` passes it to bd as `--actor`,
which bd takes ahead of `BEADS_ACTOR`, `BD_ACTOR` and the tracker's own
config. A `bdi web` started with `--writes` and no `actor` refuses to start.

`bdi web` reads `actor` when it starts, so an edit to it waits for a restart.
A `bdi web` without `--writes` does not use it, and neither do the view and
`bdi bd`, which name no actor and leave bd to record the one the project's
environment gives it.

## `[anomalies]`

`stale_claim_days` is how long a claim may go untouched before `bdi` flags it.
The default is `bd stale`'s own window.

Each `[[anomalies.unwatched]]` selects beads that some agent should be watching,
and `bdi` flags one that is not closed and that no agent watches. It takes the
`projects`, `when` and `unless` a view's `[[views.select]]` takes, and a bead
any one entry selects is flagged. None is configured by default. The rule needs
the watcher, because only the watcher knows who watches a bead.

```toml
# Every bead labelled human, and every gate labelled human-move.
[[anomalies.unwatched]]
when = { labels = "human" }

[[anomalies.unwatched]]
when = { labels = "human-move", issue_type = "gate" }
```

## `[bd]`

`deadline_seconds` is how long `bdi` waits for one `bd` call before it stops
`bd` and reads its tracker as not answering. A `bd` that could not connect to
its server, or whose connection the server dropped, is tried again inside
this time, first after one second and then after twice as long each time.
The calls of one project's read stop trying again 15 seconds after the read
starts, so a read of a server that refuses every connection ends soon after.
The default is 60, and 0 is refused. Raise it where a loaded
server leaves a healthy call slower than that, because a tracker whose calls
always take longer is never read.

The view, `bdi web`, `bdi watch` and `bdi gates` all use it. Each keeps the
deadline it started with, so a change takes effect at the next start.

`writable_metadata` lists the metadata keys `bdi bd` may set or clear, beside
the one `[a2ui] surface_key` names. `bdi` gives them no meaning, and the list
is empty by default. With `writable_metadata = ["berth"]`, a script or a
scheduled job can record a fact on a bead in any configured tracker, and clear
it later:

```console
$ bdi bd arkham update ark-1 --set-metadata 'berth=Pier 4, until the tide turns.'
$ bdi bd arkham update ark-1 --unset-metadata berth
```

Either command takes several beads. bd writes each on its own, so where one
fails the others keep the write, and bd names each that failed on stderr.
`bdi` exits as bd exits, which is non-zero unless every bead took the write.
A key neither setting names is refused before bd runs, and the refusal lists
the keys the config allows. bd reads a value spelled as a number, `true`,
`false` or `null` as that type, and any other as text. `bdi bd` reads the list
each time it runs.

## `[tui]`

Three intervals, each a gap *after* an answer rather than a fixed period, so a
slow tracker stretches its own gap instead of queueing reads behind itself.
`refresh_seconds` is how long a project waits between reads;
`unanswered_after_seconds` is how long a read may take before the screen says
the tracker has stopped answering; `tail_refresh_millis` is how often the tail
asks herdr for the selected pane while the pane is changing. A pane that has
stopped changing is read again when herdr says it has drawn.

The view asks each herdr session for its agents every `agent_refresh_seconds`,
whether or not any project is read in that time. The default is 10, and 0 asks
once a second and at every read. Asking starts a `herdr` process for each
session, so a low number costs a quiet view much of its CPU. In return, a change
to an agent shows up to that much later. That covers its status and title, an
agent starting or leaving, a herdr server that was killed, and a pane's
repository moving.

The view can also miss a pane that opens just before its session stops
answering. So until that session answers or stops, a claim with no live agent
can go unflagged.

These wait for no interval: a view opening, the refresh key, a herdr session
starting or stopping, and anything the view is about to say is wrong because
of an agent, such as a claim with no live agent. While the bead view is on
such a claim, the agents are asked for once a second, because releasing it rests
on the answer. Agents in the Herdr desktop app are asked for once a second too,
over a connection the view holds open. So are those of a herdr session whose
socket herdr does not name, because nothing would show that it had restarted.
The one session that can wait is one the view happened to ask about as its
server was starting, and it shows once the interval is up. An edit takes effect
while the view runs. Only the view uses it: a command that prints and exits
asks once, whenever it runs.

`wheel_notch_lines` is how far one notch of the wheel moves the tree, and the
bead window over it. The default of three is the terminal convention, and it
suits a wheel mouse, which reports one notch however far the detent turned.
Raise or lower it for a trackpad, which reports as you travel rather than in
detents: the same flick covers three times the ground. Your terminal's own
scroll multiplier cannot help here — a terminal neutralises it while a program
is reading the mouse, so `bdi` sees one report per notch whatever you set it
to.

`bdi web` uses `refresh_seconds` and `unanswered_after_seconds` as the view
does. It does not use `tail_refresh_millis` or `agent_refresh_seconds`, because
a page has no tail and asks herdr for no pane. It does not use
`wheel_notch_lines`, because the browser scrolls the page by its own setting.

## `[theme]`

`background` is `dark` or `light`. `bdi` cannot see your terminal's background
and assumes `dark`; on a light one the tail band becomes hard to read until you
say so.

`bdi web` does not use it. The browser says whether its background is light
or dark, and the page follows it.

## `[tail.crop]`

Where the tail cuts a pane's screen, for each agent. A key is the name herdr
gives the agent in a pane, which `herdr agent list` prints as `agent`. A value
is one of the crops `bdi` ships, and the tail shows the rows above where it
cuts. The same key serves an agent in the herdr app. Claude Code calls itself
`claude-code` there, and its key is still `claude`. Any other agent in the app
goes by the name it gives itself, which `hc get <address>` prints as `app`
under `status`.

| crop | where it cuts |
|---|---|
| `claude-code` | above Claude Code's input box, so the tail shows what the agent last said and when it finished, without the box, the suggestion greyed into it, the meter or the mode line |

```toml
[tail.crop]
claude = "claude-code"
```

A pane whose agent has no entry is tailed uncropped. A screen the crop finds
nowhere to cut, such as one with a dialog drawn where the box would be, is
tailed uncropped too. The file is refused for a crop `bdi` does not ship.

`bdi web` does not use it, because a page has no tail.

## `[row]`

Which cells a bead's row draws, and in what order. A row is three blocks: the
`identity` at the left, the `title` filling the middle, and the `state` at the
right. Each is a list of cells, drawn in the order written, and the default is
the row as it has always been drawn:

```toml
[row]
identity = ["glyph", "id"]
title    = ["title", "badges"]
state    = ["progress", "agent", "anomalies"]
```

A list left out is the default's. A list written is read as written, so
`title = []` is a row with nothing in its middle block.

| cell | what it draws |
|---|---|
| `glyph` | the bead's status, as `bd list`'s legend draws it |
| `id` | the bead's id, as what it adds to the id above it |
| `title` | the bead's title |
| `badges` | every badge the row does not name on its own, in config order |
| `progress` | the fraction, on a line that stands for more than itself |
| `agent` | the live agent on the bead |
| `anomalies` | what the join found wrong |
| `badge.<key>` | the badges on one `key`, as their `[[badges]]` entries name it |

`badge.<key>` takes those badges out of `badges` and puts them where you wrote
it, so a badge can sit beside the id while the rest stay after the title. A
row holds one badge on a key, and more only where a shut row draws its
blockers' badges after its own, as [`drawn_on`](#badges) says. Adding a badge
to the config needs no edit here: `badges` draws it.

The file is refused for a cell `bdi` cannot draw: a name that is none of the
above, a `badge.<key>` whose key no `[[badges]]` or `[[projects.badges]]`
entry configures, and a cell named twice, in one list or across two.

Notes and the counts on a shut line are not cells: they trail the state
whatever the row says.

`open_id` names what an open bead's id is drawn in, and takes any colour a
badge's `colour` takes. `bd` sends no colour for open, so the default,
`"status"`, leaves the id in the row's own tone. A tracker that is mostly
open then reads as rows of one tone, and `open_id = "identity"` draws those
ids in `bd show`'s blue instead. Every other status keeps `bd`'s colour on its
id whatever this says.

`bdi web` draws a row as `[row]` says, with three exceptions:

- **The glyph, the title and the id are one link, drawn first and in that
  order.** The page draws every bead it names with that one link, in the bead
  view's lists as well as in the trees. On a phone the link places its parts
  on two lines by position, so a different order would not show.
- **The title stays when `[row]` leaves it out**, because the page never names
  a bead by its id alone. The glyph and the id go where `[row]` leaves them
  out.
- **Progress is drawn last, as a bar of fixed width.** The page sets its text
  in a proportional font, so a column of bars lines up only at the row's end.

The page draws every other cell after the link, in the order `[row]` gives.
It draws an open id in the colour `open_id` names, and every other id in its
own neutral colour, because on the page only the glyph carries a status's
colour.

`[row]` shapes the rows of the trees and lists, on the page as in the
terminal. The bead view names its parent, its dependencies and the beads it
blocks in full, with their glyph and id, whatever `[row]` says.

## Telling `bdi` a project changed

`bdi` polls, and most polls find nothing moved. A poll first asks the tracker
whether anything has changed (one `bd sql` for a hash of its Dolt tables) and only
reads its beads if it has. That probe needs a Dolt server; bd's embedded store
refuses it, and `bdi` then reads in full on every poll.

Anything that already knows a tracker changed can skip the wait. `bdi` watches
on a stream socket, created mode `0600` and removed on exit,
`$XDG_RUNTIME_DIR/beady-eye/changes.sock` unless it is told otherwise. Write a
project's name as one line; `bdi` reads that project now and answers on the
same connection:

| answer | meaning |
|---|---|
| `ok <project>` | read again now |
| `unknown <project>` | not a project this run is reading |
| `malformed` | blank, or over 512 bytes |

A producer watching a project that nothing has changed in writes
`covered <project>` instead. It is answered `ok <project>` too, and nothing is
read. It is how a producer that speaks only on change says it is still there.
The first one stands down the poll of a project that says nothing about
`poll`, and from then on the project is read only when it is reported. Its
mark turns to `?` once nothing has vouched for it for `covered_for_seconds`,
and the poll does not come back. A `bdi` older than the word answers
`unknown covered <project>`.

A connection can carry as many lines as you like and stay open for as long as
the writer does. Reports about one project that arrive together cost one read.

The cheapest producer is a wrapper round `bd` itself. It reads the default
path; a `bdi` told a different one has to be told to the producer too. It
writes with socat, or with OpenBSD netcat where socat is absent, and says so
when it has neither rather than lose the report.

```bash
bdi_changed() {
  local sock="$XDG_RUNTIME_DIR/beady-eye/changes.sock"
  [ -S "$sock" ] || return 0
  if command -v socat >/dev/null; then
    printf '%s\n' "$1" | socat - UNIX-CONNECT:"$sock" >/dev/null 2>&1
  elif command -v nc >/dev/null; then
    printf '%s\n' "$1" | nc -N -U "$sock" >/dev/null 2>&1
  else
    echo "bdi_changed: no socat or nc, so $1 was not reported" >&2
    return 1
  fi
}

bd() {
  command bd "$@" || return
  case "$1" in
    create|update|close|note|dep) bdi_changed my-project ;;
  esac
}
```

A Dolt trigger, a git hook, a systemd path unit or a cron job comparing a head
hash all work equally well; `bdi` provides the socket and cannot tell them apart.

`--poll` and `--no-poll` override every project's `poll` setting for one run
of a view, of `bdi web` or of `bdi gates`, which is how to find out whether a suspect
producer was the only thing wrong.

### Telling `bdi` where to watch

The default path is one per login session, so two `bdi` runs on one machine
derive the same one and the second finds the first already watching. It says
so on stderr and polls everything for the rest of its life: the socket is asked
for once at startup and never again. Give one of them a socket of its own and
both have a channel:

```console
$ bdi --socket /run/user/1000/beady-eye/worktree.sock
```

A machine with no `$XDG_RUNTIME_DIR`, and macOS has none, has no path to derive
and no channel until it is told one. It wants the same path every run, so it
belongs in the config:

```toml
[changes]
socket = "/Users/you/Library/Caches/beady-eye/changes.sock"
```

`--socket` overrides the key.

A path you name may sit somewhere other users can walk through. The socket is
created `0600` wherever it goes, so nobody else can speak on it, but who may
*replace* it is for the directories above it to say. `bdi` checks every
directory on the way down, as spelled and as it resolves: each has to be yours
or the system's and closed to everybody else, or sticky. Where one is a
directory somebody else may take a name in, `bdi` names it and polls. A
directory `bdi` creates itself is `0700`, so `/tmp/beady-eye/changes.sock` is
a channel: `/tmp` is sticky and the directory under it is yours.

A path already holding something that is not a socket is refused and left
alone. A socket a crashed run left behind is cleared.

If the socket still cannot be opened, because there is no path to put it at or
another `bdi` is already watching the one it has, `bdi` says so on stderr
at startup, names the remedy, and polls everything.

## Running the watcher

`bdi watch` is a `bdi` with no view. It reads every project the config names,
polls and probes each one as a view does, and holds each bead as bd printed it,
with whether it is ready and what blocks it. Its config is read once at
startup, so an edit to the config takes effect at the next start. It runs
nothing of herdr's.

It follows the event stream of each project whose entry names its
[`serve`](#projects), and reads that project whenever the stream says it was
written to. Run a `bd serve` for each such tracker, and the watcher hears of
each journalled write within seconds, while the poll reads the rest, as
[`serve`](#projects) says.

It has a socket of its own, apart from the one a view watches, at
`$XDG_RUNTIME_DIR/beady-eye/watcher.sock` or the path `[watcher]` names. A
consumer watching beads connects to it. It also takes the lines a view takes
from a producer: a project's name, or `covered <project>`. The README has a worked
one. A write made through `bdi bd`, the view or a writable `bdi web` sends
`written <project>` there once bd has taken it. The watcher reads the project
at once, and answers no read of the project until that read is in, so a read
through the watcher made after the write shows it. A watcher older than the
word answers `unknown written <project>` and reads the project only when
something else reports it, so restart `bdi watch` when you upgrade `bdi`.
The view, `bdi --json` and `bdi --beads` find the watcher at the same path and
read through it, so a `[watcher]` socket is named once for all three. They read a project
themselves where the watcher's config gives it another `path` or
`environment_command` than theirs does. `bdi gates` finds the watcher at the
same path too, hears from it which trackers changed, and reads its gates
through it, as [Settling pull-request gates](#settling-pull-request-gates)
says.

Run one per machine. A second `bdi watch` finds the first by connecting to the
socket, says on stderr which socket is taken, and exits non-zero. One that
cannot open its socket for any other reason exits the same way.

It raises its soft limit on open files to the hard limit as it starts. On
macOS it stops at `kern.maxfilesperproc` where the hard limit is higher.

Start it under whatever supervises your processes. A systemd user unit, at `~/.config/systemd/user/bdi-watch.service`:

```ini
[Unit]
Description=beady-eye watcher

[Service]
ExecStart=%h/.cargo/bin/bdi watch
Restart=on-failure

[Install]
WantedBy=default.target
```

```console
$ systemctl --user enable --now bdi-watch
```

The watcher reaches each tracker with the environment it starts in, so a
tracker whose credential comes from your shell wants a `credential_command` in
its `[[projects]]` entry, or an `Environment=` line here.

A launchd agent on macOS, at `~/Library/LaunchAgents/com.example.bdi-watch.plist`.
macOS has no `$XDG_RUNTIME_DIR`, so the socket is named:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>com.example.bdi-watch</string>
  <key>ProgramArguments</key>
  <array>
    <string>/Users/you/.cargo/bin/bdi</string>
    <string>watch</string>
    <string>--socket</string>
    <string>/Users/you/Library/Caches/beady-eye/watcher.sock</string>
  </array>
  <key>KeepAlive</key>
  <true/>
</dict>
</plist>
```

```console
$ launchctl load ~/Library/LaunchAgents/com.example.bdi-watch.plist
```

SIGTERM, SIGINT or SIGHUP stops it and removes its socket.

## Settling pull-request gates

`bdi gates` settles every configured project's gh:pr gates, and the gh:issue,
gh:release and gh:run gates that
[A wait on an issue, a release or a workflow run](#a-wait-on-an-issue-a-release-or-a-workflow-run)
describes.
It looks at every open gh:pr gate, asks GitHub once about each pull request one of them waits
on, and acts on what GitHub says:

| the pull request | what `bdi gates` does |
|---|---|
| merged | closes each gate waiting on it with `bd gate resolve`, naming the merge commit, so the beads it blocked become ready |
| closed without being merged | leaves each gate open, and comments once on each bead a gate holds back |
| open and ready for review | closes each gate waiting on it with `awaits=ready_for_review` in its metadata, and leaves the rest open |
| open and approved | closes each gate waiting on it with `awaits=approved` in its metadata, and leaves the rest open |
| open or a draft, and its head commit has failing checks | leaves each gate open, and comments once on each bead a gate holds back for that commit, so a fix that fails again is told again |
| open or a draft, and every check on its head commit has passed | leaves each gate open, and comments once on each bead a gate holds back for that commit, so each new head that passes is told again |
| open or a draft, and reviewed | leaves each gate open, and comments on each bead a gate holds back once for each review submitted, approving, requesting changes or commenting, naming the reviewer and the state, and saying whether it has a written body and how many inline comments it holds, without quoting either. A dismissed review is not told, and neither is an inline comment made on its own, which is told as an inline comment below. It reads the latest five reviews |
| open or a draft, and GitHub says its head commit conflicts with its base | leaves each gate open, and comments once on each bead a gate holds back for that commit, so a rebase that still conflicts is told again. A pull request GitHub has not yet worked out is not told |
| open or a draft, and GitHub says its head commit is behind its base | leaves each gate open, and comments once on each bead a gate holds back for that commit, so a head that takes its base in and falls behind again is told again, and the base moving on under a head already told is not. GitHub says a head is behind only where its base requires branches to be up to date before they merge, so a repository that does not require it is never told |
| open or a draft, and commented on | leaves each gate open, and comments on each bead a gate holds back once for each comment on the pull request's conversation, naming the comment's author and linking it. Comments from a review are not told here. There is no author filter, so a seat's own comments arrive too. It reads the latest five comments |
| open or a draft, and commented on inline | leaves each gate open, and comments on each bead a gate holds back once for each inline comment made on its own, a reply in a review thread among them, naming the comment's author, saying whether it replied, and linking it. It never quotes the comment. GitHub records such a comment as a review that comments, has no body and holds that one comment, so it reads the latest five reviews. An inline comment made as part of a larger review is told as that review. There is no author filter, so a seat's own inline comments arrive too |
| open or a draft, and at a new head commit | leaves each gate open, and comments once on each bead a gate holds back for each head commit it finds, giving the commit's short sha and a link to it. A force-push is told like any other push. There is no filter for who pushed, so a seat's own pushes arrive too. Several pushes between two looks are one comment, for the head the look finds |
| a draft whose checks have neither failed nor all passed, with no review, no conflict, no behind head, no comment, no inline comment and no new head | nothing |

A gate tells only what happened after it was made, since whoever made it could
already see the rest. A review dates from when it was submitted, a comment from
when it was made, an inline comment from when GitHub submitted its review,
failing checks from when the first check to fail finished, passing checks from
when the last check finished, and a new head from when its commit was
committed, so the head a pull request had when its gate was made is not told.
GitHub does not say when a conflict began or when a head fell behind, so each
dates from the later of the head commit and the base branch's latest commit.
A conflict or a behind head that stood before the gate is still told once the
base moves on. A close without a merge is told however old the gate is.

It never creates a gate. Whoever opens the pull request creates one with `bd`,
as [A pull request a bead waits on](#a-pull-request-a-bead-waits-on) shows.
Then it waits [`[gates] poll_seconds`](#gates) and looks again, until it is
stopped. Its config is read once at startup.

It asks GitHub through `gh`, so it settles what the account `gh` is signed in
to can see, with the token `gh` holds for it. A classic token needs the `repo`
scope. A fine-grained token needs read access to these permissions on each
repository:

| permission | what `bdi gates` reads with it | without it |
|---|---|---|
| *Metadata* and *Pull requests* | whether a pull request is open, a draft, merged or closed, its approval, reviews, comments and conflicts, whether its head is behind its base, and the open pull requests a check suite or status delivery names | GitHub answers nothing about the repository's pull requests, so nothing in it is settled |
| *Contents* | the merge commit, the head commit and the repository's releases | no merge is settled, no failing or passing checks are told, and no gh:release gate is settled |
| *Issues* | whether an issue is open or closed | no gh:issue gate is settled |
| *Actions* | whether a workflow run has finished, and how it ended, and the head commit's workflow runs | no gh:run gate is settled, and where GitHub refuses the token check runs, no failing or passing checks are told |
| *Commit statuses* | the head commit's checks | no failing or passing checks are told |

A fine-grained token offers no *Checks* permission, so GitHub may refuse it
the check runs on a head commit, as it does on a private repository. Then
`bdi gates` reads the head commit's workflow runs and commit statuses instead,
and tells failing and passing checks from those. A check run that an app other
than GitHub Actions makes is not among them.

A look asks about a repository's pull requests together, up to a
hundred in one query, so what it spends of that account's rate limit grows with
the repositories rather than the pull requests. To settle repositories that
need different accounts, run one `bdi gates` per account, each with its own
config naming its [`[gates] owners`](#gates), or the owners it leaves to the
others in `excluded_owners`.

Each look reports on stdout one line for each gate closed, each bead told, and
each failure:

```
dunwich/arkham#12 merged: arkham closed gate ark-0i5
dunwich/arkham#7 closed unmerged: arkham told ark-2ud
dunwich/arkham#15 is ready for review: arkham closed gate ark-eb1
dunwich/arkham#18 has failing checks: arkham told ark-7mw
dunwich/arkham#18 has passing checks: arkham told ark-7mw
dunwich/arkham#18 was reviewed: arkham told ark-7mw
dunwich/arkham#22 conflicts with its base: arkham told ark-3xq
dunwich/arkham#24 is behind its base: arkham told ark-5kd
dunwich/arkham#18 was commented on: arkham told ark-7mw
dunwich/arkham#18 was commented on inline: arkham told ark-7mw
dunwich/arkham#18 has a new head: arkham told ark-7mw
kadath: its gates could not be read: the tracker did not answer
dunwich/arkham#30: GitHub did not say where it stands, so no gate waiting on it was touched: gh exited 1 for a reason bdi cannot place
dunwich/arkham#18: bdi gates cannot see whether it has failing checks, so it acts on everything else and says this once for dunwich/arkham: GitHub would not let gh read the checks on its head commit: Resource not accessible by personal access token, nor would it let gh read the workflow runs and commit statuses of 5eaf00d1c0ffee5eaf00d1c0ffee5eaf00d1c0ff: gh exited 1 for a reason bdi cannot place
arkham: gate ark-6pp cannot be settled: it names no repo
dunwich/arkham#41: GitHub refused it for the rate limit of the login gh runs as, so GitHub is asked nothing more until the limit resets at 2026-01-01 00:30:00 UTC
```

A failure stops nothing. The next look tries again. A `gh` that GitHub refuses
leaves every gate waiting on that pull request as it was. On an organisation
that enforces single sign-on, a lapsed authorisation is the usual cause, and
`gh auth refresh` is the cure.

A field GitHub will not show the account `gh` runs as costs only the events
that read it. Every other event still settles the pull request, and
`bdi gates` names the event it cannot see once for each repository, with what
GitHub said.

A rate limit is the exception, because the login `gh` runs as may be shared
with whoever else uses it. Once GitHub refuses a pull request for one, that
look asks nothing more, and `gh api rate_limit`, which costs nothing, says when
the limit resets. The next look waits until then. A secondary limit's end is not
said, so the next look waits at least a minute. A delivery during the wait is
not settled, and the next look settles it.

Each look reads every polled tracker's open gates again, with each project's
[`poll`](#projects), `--poll` and `--no-poll` meaning what they mean to a view.
Given `--socket <path>`, `bdi gates` takes the lines a producer sends a view,
as [Telling `bdi` a project changed](#telling-bdi-a-project-changed)
describes, on a socket of its own. Once a project's poll is stood down, or
where it never polls, a look reads that project's tracker only when one of
these is true:

- a producer or the watcher said the project changed
- the last read of it failed
- `bdi gates` closed a gate or told a bead in it

Where [the watcher](#running-the-watcher) runs on the machine, `bdi gates`
hears it as it hears a producer, with no `--socket` needed. It finds the
watcher where a view does, at the `[watcher]` socket. An answer from the
watcher that brings beads says the project changed. An answer that brings
none vouches for the project, and stands its poll down as a producer covering
it would. Three kinds of answer say nothing: one the watcher could not read,
one it holds since its own producer fell silent, and one from a tracker that
this config gives another `path`, `environment_command`, `server` or
`address`. The first answer to vouch after one of those says the project
changed, since the tracker may have moved meanwhile. A watcher that is not
running, or stops, is looked for again every `poll_seconds`.

Wherever the watcher answers for a project, `bdi gates` reads the project's
gates, the beads they hold back and the beads a bead gate awaits from what
the watcher holds, and runs no `bd` to read them. It runs `bd` for its writes,
and lists a project's gates with `bd` before closing one, closing it only
where `bd` still lists it open and waiting on what settled it. A bead the
watcher holds closed is read with `bd` before a gate awaiting it closes. It
lists a project's pull-request gates with `bd` before settling any of them. A
project is read with `bd`, its gates and the beads they await alike, while it
polls and after its last read failed. Once a producer reports a change of a
project on `bdi gates`' own socket, the project is read with `bd` for the rest
of the run, since the watcher may never hear of it. It still reads a bead's comments with `bd`,
and only before telling the bead something it has not told it since it
started. A project the watcher does not answer for, one it holds as lapsed,
one it could not read, and every project once the watcher stops are read
with `bd` as they would be with no watcher.

Every look still asks GitHub about every gate it holds, so a merge or a closed
issue is still settled on the next look. A gate written into the tracker is
picked up on the look after its producer reports the change. A project that
polls and only ever hears bare names is still read on every look.

Once a project's poll is stood down, the clock never takes the read back. A
producer that says nothing of a project that does not poll for
[`[changes] covered_for_seconds`](#changes) is reported, and so is its next word:

```
arkham: no producer has said anything of it for 60s, so its gates are settled as last read until one does
arkham: a producer is covering it again
```

The socket is checked as a view's is. A path `bdi gates` cannot take stops it
from starting.

A systemd user unit, at `~/.config/systemd/user/bdi-gates.service`:

```ini
[Unit]
Description=beady-eye gate settling

[Service]
ExecStart=%h/.cargo/bin/bdi gates
Restart=on-failure

[Install]
WantedBy=default.target
```

```console
$ systemctl --user enable --now bdi-gates
```

As with the watcher, each tracker is reached with the environment the unit
starts in, and so is `gh`.

### A wait on an issue, a release or a workflow run

A bead can also wait on an issue closing, on a repository publishing its
next release, or on a workflow run finishing, usually in someone else's
repository. Whoever waits records the wait as a gate, and names the
repository in `repo` metadata as for a gh:pr gate:

```console
$ bd gate create --type=gh:issue --blocks dun-9 --await-id=31
$ bd gate create --type=gh:release --blocks dun-11
$ bd gate create --type=gh:run --blocks dun-15 --await-id=4242
```

On each look, `bdi gates` asks GitHub about every open gh:issue, gh:release
and gh:run gate as well, once for each issue, each run and each repository's
releases, however many gates wait on them:

| the gate | what closes it |
|---|---|
| gh:issue, with the issue's number as its await id | the issue closing, whatever the reason |
| gh:release, with no await id | the first release the repository publishes after the gate was made. A prerelease counts and a draft does not. It reads the ten releases the repository made last |
| gh:run, with the run's id as its await id | the run completing with success, or being skipped |

A run that fails, is cancelled or ends any other way leaves its gate open,
and `bdi gates` says so on every look until someone resolves the gate. `bd` also takes a workflow's name as a gh:run
gate's await id, meaning that workflow's newest run. `bdi gates` does not look
that run up, and reports the gate as one it cannot settle.

None of these tells the bead anything while it waits, and a closed gate starts
nothing. [`[gates] owners`](#gates) and `excluded_owners` hold these gates to
the same rule as gh:pr gates. A rate limit stops the look's asking here too,
and the next look asks again. Deliveries from GitHub settle only pull requests,
so these gates close on a look.

A bead can also wait for a time to pass, with a timer gate:

```console
$ bd gate create --type=timer --blocks dun-13 --timeout=2h
```

`bdi gates` closes a timer gate at its deadline, its timeout after the gate was
made, as `bd gate check` counts it. It learns of the gate on a look, as it
learns of every other gate, and then wakes at the deadline to close it, without
asking GitHub or reading the tracker on the clock. Where a producer said the
tracker changed, `bdi gates` reads it again first, so it does not close a gate
that someone closed meanwhile. A gate whose deadline passed while `bdi gates` was down closes on the
first look. A timer gate names no repository, so only a `bdi gates` whose
[`[gates] owners`](#gates) is empty closes it. Where two instances split the
work by owner, the one naming `excluded_owners` closes the timer gates.

A bead can also wait on another bead closing, with a bead gate:

```console
$ bd gate create --type=bead --blocks kad-13 --await-id=dun-0tp
```

`bdi gates` closes a bead gate once the bead it awaits has closed, as `bd gate
check` does. The bead may sit in the gate's own tracker or in another project
this config names. Where the two ids carry different prefixes, the project
holding the bead is the one whose `prefix` states the bead's, so that project
has to state it. `bdi gates` reads the bead once when it first finds the gate,
and again only when it reads the tracker holding the bead. That tracker is
read on the clock, or, where a producer covers it, at once when the producer
says it changed. So the gate closes moments after the change is reported. A
bead gate names no repository, so it is closed by the same `bdi gates` that
closes the timer gates.

Each look reports one line for each gate closed and each failure:

```
dunwich/arkham#31 closed: kadath closed gate kad-4p1
dunwich/arkham published v2.1.0: kadath closed gate kad-9sw
Its timer ran out at 2026-10-12 09:32:28 UTC: kadath closed gate kad-6tm
Bead dun-0tp in dunwich closed: kadath closed gate kad-5bd
dunwich/arkham#33: GitHub did not answer for it, so kadath left gate kad-2ze open: gh found no such repository, pull request or issue on GitHub
dunwich: dun-0tp could not be read, so kadath left gate kad-5bd open: the tracker did not answer
kadath: gate kad-7tc cannot be settled: it names no repo
kadath: gate kad-8tm cannot be settled: it has no timeout
kadath: gate kad-6bd cannot be settled: it awaits ark-2, whose prefix is not its own and is stated by no one project this config names
kadath: gate kad-7bd cannot be settled: it awaits dun-404, which dunwich does not hold
```

### Taking GitHub's deliveries

A repository that can send GitHub webhooks need not wait for the next look.
Given `--listen`, `bdi gates` also takes deliveries over HTTP on that address,
and settles the pull request each one names as it arrives:

```console
$ BDI_GATES_WEBHOOK_SECRET=… bdi gates --listen 0.0.0.0:8080
```

| setting | what it is |
|---|---|
| `--listen <address>` | the address and port to take deliveries on, such as `0.0.0.0:8080`. Port `0` takes one the system picks, and the line `bdi gates` starts with names it |
| `--webhook-secret-file <path>` | a file holding the secret the webhook was given on GitHub |
| `BDI_GATES_WEBHOOK_SECRET` | the secret, where no file is named. `bdi gates` takes it out of its environment once read, so no `bd` or `gh` it starts is handed it |

Whitespace around the secret is dropped, and `--listen` with no secret, or an
empty one, refuses to start.

On GitHub, give the webhook the address `bdi gates` is reached at, the content
type `application/json`, the same secret, and the *Pull requests*, *Pull request
reviews*, *Pull request review comments*, *Issue comments*, *Check suites* and *Statuses* events.
`bdi gates` reads the repository and number out of a delivery and settles that pull
request against the gates it holds from its last read, asking GitHub where it
stands. It passes the pull request over without a word where no gate it holds
waits on it, or where [`[gates]`](#gates) leaves its owner to another
`bdi gates`. A delivery reads a tracker again first only where a producer said
it changed, its last read failed, or `bdi gates` has closed a gate or told a
bead in it since. A tracker on the clock is otherwise left to the next look,
so a gate written there since the last look waits for that look. A check suite or status names a commit and no pull request, so
`bdi gates` asks GitHub for the open pull requests whose head is that commit
and settles each.

Once the settling has closed what it closes, the delivery tells each bead held
back by a gate still open on the pull request what happened. It names who
acted and links to what they did. It never quotes what anyone wrote, so no
comment, review or pull request body, title, label, branch name or commit
message reaches a bead. Where a look tells the same thing, the delivery uses
the look's words, so the bead is told once:

| the delivery | what it tells |
|---|---|
| `issue_comment` created on a pull request | the comment, as a look tells it |
| `pull_request_review_comment`, or `pull_request_review` submitted approving, requesting changes or commenting | nothing of its own. GitHub records an inline comment inside a review, and neither delivery says how many comments the review holds, so the look the delivery prompts tells the review or its inline comment |
| `check_suite` concluded as a failure, a timeout, a cancellation, an action required or a startup failure, or `status` in `failure` or `error` | failing checks on the head commit, as a look tells them |
| `check_suite` concluded as a success, or `status` in `success` | nothing of its own. One suite or status passing does not mean every check on the commit has, so the look the delivery prompts tells passing checks once they all have |
| `pull_request` synchronize | the new head, as a look tells it |
| `pull_request` closed | nothing more, because the settling closes the gate on a merge, or tells a close without one |
| anything else from these six events, such as a label, a dismissed review, a skipped check suite or a pending status | who acted, the event and its action, and a link to what they acted on |

A bead told by that last row reads like this:

```
alice acted on pull request dunwich/arkham#18: pull_request labeled. https://github.com/dunwich/arkham/pull/18
```

Each bead told is reported on stdout as a look reports one, such as
`dunwich/arkham#18 was acted on: arkham told ark-7mw`. A bead is told the same
thing once, so a second delivery saying it writes nothing. A comment or a
review made before the gate is not told, as a look does not tell one. `bdi gates` keeps
no record of deliveries. One it misses is not told, and that includes one that
arrives while a rate limit is waited out or while GitHub does not say where the
pull request stands. The next look tells only what a look tells, and a woken
seat reads the pull request for itself.

Each delivery is answered before it is settled:

| the request | the answer |
|---|---|
| a `pull_request`, `pull_request_review`, `pull_request_review_comment`, `issue_comment` on a pull request, `check_suite` or `status` delivery signed with the secret | `202`, then the pull requests it names or whose head it names are settled |
| an `issue_comment` delivery on an issue that is not a pull request, or any other event, GitHub's `ping` among them, signed with the secret | `202`, and nothing else |
| a delivery with no `X-Hub-Signature-256`, or one the secret did not make | `401`, and a line on stdout |
| a signed `pull_request`, `pull_request_review`, `pull_request_review_comment`, `issue_comment`, `check_suite` or `status` delivery naming no repository and pull request or commit | `400`, and a line on stdout |
| a body over 1 MiB, far more than any `pull_request` delivery | `413`, and a line on stdout |
| a delivery with no `Content-Length`, such as a chunked one | `411`, and a line on stdout |
| any request while eight are already being answered, or a signed delivery to settle while 64 wait to be settled | `503`. GitHub does not send it again, so the next look settles it |
| a request that has not arrived in full within ten seconds | the connection is closed unanswered |
| `GET /healthz` | `200`, for a readiness probe, or `503` while GitHub refuses every read it is asked |

The probe fails once a look or a delivery has asked GitHub about pull requests
and been refused every time, whether the login's token has expired or been
revoked, or GitHub is holding it to a rate limit. It passes again once GitHub
answers a read. A look that asks GitHub nothing, because no gate waits on a
pull request, leaves the answer as it was.

Deliveries and looks are settled one at a time, on one thread, so a delivery
arriving during a look waits for it, and the two never act on one gate
together. Looks go on at `[gates] poll_seconds` whatever arrives, which is what
settles a pull request whose delivery was lost.

`bdi gates` speaks plain HTTP. Where it is reached from the internet, put it
behind something that terminates TLS.

## Reading any bead

`bdi read <project>` reads one project's tracker when a caller asks, and
prints bd's JSON as bd wrote it. The view, the watcher and `bdi gates` never
make these reads, because a read of closed history is a heavy read of a shared
server. The project is any one the config names, wherever `bdi` is started:

| read | `bdi read <project> …` | bd runs |
|---|---|---|
| one bead, whatever its status, with its comments and the beads that depend on it | `show <bead>` | `bd show --json --include-comments --include-dependents` |
| every bead in any status, of every kind: gates, infrastructure beads, templates and wisps included | `list` | `bd list --json --include-gates --include-infra --include-templates --include-ephemeral --limit 0 --all` |
| every bead in the statuses named, carrying every label named | `list --status closed,deferred --label survey` | the same, with `--status` and `--label` in place of `--all` |
| the events journal after a sequence number | `events --since <seq> [--limit <n>]` | `bd events tail --json` |

```console
$ bdi read kadath show kad-1
$ bdi read kadath list --status closed --label survey
$ bdi read kadath events --since 41
```

Each read enters the project's tracker as `bdi bd` does, with the same
environment and credential, and runs bd with `--readonly`. bd's exit is
`bdi`'s. A tracker bd cannot reach makes `bdi` exit non-zero with bd's error
on stderr and nothing on stdout, so an empty answer always comes from a
tracker that answered. A bead the tracker does not hold is bd's refusal too.

`events` reads only a project whose entry sets
[`events_journal = true`](#projects), and refuses any other before bd is
asked. bd answers an empty success from a tracker that keeps no journal, so
without the key an empty answer would not mean that nothing happened. Each
line is one of bd's journal records, and its `seq` is what the next read's
`--since` names, and `--limit` is at least 1. `events` needs bd 1.2.0 or
newer, the first with `bd events tail`. bd refuses a `--since` below the oldest record it kept, and
`bdi` then exits non-zero with bd's answer.

`bdi` passes each status and label to bd as written. `--config` names another config file, as it does for `bdi
gates`.

## Server and embedded trackers

`bdi` speaks to no database. It asks bd, so what it reads is what bd reads. A
tracker on a Dolt server authenticates, and the password reaches bd in
`BEADS_DOLT_PASSWORD`, from the shell `bdi` was started in or from that
project's `credential_command`. Where the tracker is comes from the project's
checkout, or from [`[dolt]`](#the-dolt-server) for a project naming a
`database` or `on_dolt_server`. The store
`bd init` makes is embedded Dolt,
authenticates to nothing, and needs neither.

The two part company over the cheap question of whether anything moved, which
is a `bd sql` statement the embedded store refuses. `bdi` learns that from the
first refusal of a run and reads such a tracker in full on every poll instead.
That is slower and never wrong, and it shows against a tracker being written
hard: `bdi`'s read waits behind the writes, and a read taking longer than
`unanswered_after_seconds` is reported as a tracker that has stopped answering.

## Each tracker read by its own bd

`bdi` writes to a tracker only to make a light-touch write or to settle a
gate, but a bd older than 1.3.0 also writes when it is asked to read: on finding
itself newer than the bd that last opened a tracker, it rewrites
`.beads/.local_version` and migrates the schema, before running whatever
subcommand it was given. `--readonly` does not stop that, and under `--json` bd
says nothing about it. bd 1.3.0 does neither under
`--readonly`: it leaves the file alone, and refuses a store whose schema is
behind it until a bd run without the flag migrates it.

So a tracker read with a bd that is not its project's can still be moved to a
schema its project's bd cannot open, wherever that bd predates 1.3.0. That is
why `bdi` runs each project's own `bd` through its environment, and refuses to
fall back to its own when that fails. Upgrading a project's bd to another
version older than 1.3.0 migrates its tracker on the first read afterwards.
Upgrading it to 1.3.0 fails every read until something else migrates the store.
`design.md`'s *Reading a tracker is not leaving it alone* has the measurements.
