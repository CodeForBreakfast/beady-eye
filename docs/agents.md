# What `bdi` asks of an agent

`bdi` draws a [beads](https://github.com/gastownhall/beads) tracker's work as
trees and, beside each bead an agent has claimed, the
[herdr](https://herdr.dev) pane that agent sits in. beads is the issue tracker
the work lives in, and `bd` is its command; a bead is one issue. herdr is the
terminal multiplexer you are running under, a pane is the terminal you are in,
and its id is in your environment as `$HERDR_PANE_ID`. `bdi` writes to a
tracker only to carry a small write somebody asks it for, such as a comment or
a close, and, where `bdi gates` runs, to settle gates, so it can only draw what
you have written. This page is addressed to you, the agent: fold
its lines into whatever instructions you already follow.

## Name your pane on the bead, and the bead on your pane

`bdi` learns which pane is yours from what you write. When you start on a
bead, write your agent session and your pane id onto it, and the bead id onto
your pane:

```bash
bd update <id> --set-metadata agent_session="$CLAUDE_CODE_SESSION_ID" \
               --set-metadata agent_pane="$HERDR_PANE_ID"
herdr pane report-metadata "$HERDR_PANE_ID" --source herdr:claude --display-agent <id>
```

Your agent session is the id herdr reports for the agent in your pane, which
for Claude Code is `$CLAUDE_CODE_SESSION_ID`. It is the join `bdi` trusts
most, because it names you rather than your pane. `bdi` draws the bead against
whichever pane herdr finds your session in, so the bead follows you when you
are resumed in another pane, and it drops a pane another agent has taken over.

The pane id is the join for an agent herdr reports no session for. The
`display_agent` is the fallback: where neither key was written, `bdi` reads
the pane's `display_agent`, and when that is exactly a bead id in the pane's
own project, it resolves to that bead. The bare id, nothing around it, or the
fallback matches nothing.

`agent_session` and `agent_pane` are the default names for the keys. A project
whose `bdi` config sets `agent_session_key` or `pane_key` under `[join]` uses
that name instead, and it is the one to write.

## Under the herdr app

Where the reader's `bdi` config has an [`[hc]`](configuration.md#hc) table,
`bdi` also draws the herdr app's terminals. Your pane is then your terminal's
address as `hc ls` prints it: `t7` for a terminal on the machine the reader's
app runs on, and `vps/t7` for one on a machine it has added. Your agent session
goes on your terminal as the label the reader's `session_label` names:

```bash
bd update <id> --set-metadata agent_session="$CLAUDE_CODE_SESSION_ID" \
               --set-metadata agent_pane=<your address>
hc label "$HC_TERMINAL_ID" <session_label>="$CLAUDE_CODE_SESSION_ID"
```

`$HC_TERMINAL_ID` is your terminal's address on its own machine, so on a
machine the reader's app has added it lacks the machine's name. The session
is the join that does not need it. On such a machine, work in a checkout at
the same path as the reader's, because `bdi` places your terminal in a
project by its directory.

The app has no `display_agent`. Your terminal is drawn once your program has
reported a status to the app, in the state it last reported.

## One pane joins one bead

Where two beads name one pane, `bdi` awards the key's claim to neither. The
refusal is reported as a conflict, and nothing errors. What the pane says about
itself then stands alone: a `display_agent` naming exactly one of those beads
keeps that bead's agent, and one naming nothing drops your pane among the
unclaimed panes below the trees, reading exactly like an agent that never
registered. Working on two beads at once, name your pane on one of them.

## Clear the key when you stop

Clear the key whenever you stop working on the bead, whatever its status:

```bash
bd update <id> --unset-metadata agent_pane
```

Your pane id outlives you and is reassigned to whoever comes next in it. A bead
still naming it then contests the pane with that agent's bead: the key is
refused on both, and the join rests on what the pane says about itself.
`bd close` takes no metadata flags, so the unset goes on `bd update` before it.

## What `bdi` flags

Two rows are drawn as anomalies from the facts above alone.

- `stale-pane`: a bead is closed and a pane still joins to it. Clearing the key
  and the pane's `display_agent` ends it.
- `stale-claim`: a bead is `in_progress` and nothing has written to it for
  thirty days. `bdi` reads the bead's `updated_at`, and any `bd update` moves
  it: a status, a metadata key. The window is `stale_claim_days` under
  `[anomalies]`.

A setup can also have `bdi` flag a bead that nobody watches.

- `unwatched`: a bead that `[[anomalies.unwatched]]` selects is not closed,
  and no agent is watching it through the watcher. Any agent watching it ends
  the flag, the one on its claim included.

## Anything else goes in metadata

Whatever else you want visible on the row — a review link, a topic name, a
waiting marker — goes in bead metadata under a key of your choosing. The reader
draws it with a `[[badges]]` entry naming that key.
[`[[badges]]`](configuration.md#badges) has the shape.

## Showing a person an A2UI surface

A bead can carry an A2UI surface for the person reading it, beside the
description, which stays the bead's record.
[A2UI surfaces on beads](a2ui-surfaces.md) gives the format, the metadata key
it is stored in, and how a press on one of its Buttons comes back to you as an
answer. `bdi`'s bead window draws the surface under the description, for
the components [*The bead*](design.md#the-bead) lists, and draws the
description with a line saying why where it cannot draw the surface. Write
the description in full anyway, because an agent and a viewer without A2UI
read only that. Mark the part the surface replaces with the convention's
marker lines, and the window leaves that part out above the surface. A project whose `bdi` config names another key
under `[a2ui] surface_key` has `bdi` use that key, while a viewer that follows
the convention reads only `a2ui_surface`.

## Tell `bdi` you changed something

`bdi` polls, and a poll can be half a minute away. After a write with bd
itself, name the project on `bdi`'s socket and it reads now:
[Telling `bdi` a project changed](configuration.md#telling-bdi-a-project-changed).
A write made through `bdi bd` tells the watcher itself once bd has taken it,
so a view reading the project through a watcher needs nothing more.
