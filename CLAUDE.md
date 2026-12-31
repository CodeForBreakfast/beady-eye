# beady-eye — working notes

`bdi` joins a beads tracker to a herdr session and draws one tree of work per
root, annotated with the live agent on each node. It writes to a tracker only
to carry a light-touch write and to settle gates, as the next two
sections say. Every other bd command line `bdi` spells is a read, and
`collect/` spells all of them.
`docs/design.md`'s *Reading a tracker is not leaving it alone* has the
measurements.

## What beady-eye owns

- `bdi`, the terminal view that joins a beads tracker to a herdr session.
- The reading side: which `bd`, `herdr`, `hc`, `herdr-app` and `gh` command lines it
  spells, and how it parses what they print.
- The light-touch writes, which carry a person's small decision, or a fact a
  script records with no person present, to the right tracker: a comment, a
  close, a reopen, a response to a human-needed bead or its dismissal, a
  deferral, releasing the claim of an agent that is gone, a priority, and
  setting or clearing a metadata key the config allows: the A2UI surface's,
  which `[a2ui] surface_key` names, and those `[bd] writable_metadata` lists.
  `bdi bd` passes each one, the
  bead window offers each but the metadata by a key, and a writable `bdi web`
  offers each but the release and the metadata as a form, all through one
  write path. `PASSED_THROUGH` in `collect/bd.rs` lists them.
- A writable `bdi web`'s guards: writes only under `--writes`, as the one
  `[web] actor`, and refused from another site by origin and a per-form token.
  It builds no login.
- Gates, which settles a gate:
  it re-reads the pull request from GitHub, closes the gate on a merge, and
  on a close without one tells the beads the gate holds back. A gate on an
  issue, a release or a workflow run closes once the issue closes, a release
  is published, or the run succeeds or is skipped. A timer gate closes at its
  deadline, and a bead gate closes once the bead it awaits closes, in any
  tracker the config names.
- The model that joins the two sources, including the anomalies where they
  disagree, and the words and colours `bdi` draws.
- The `bdi` configuration format: `[[badges]]`, `join.pane_key` and the rest.
- The `herdr-plugin.toml` that installs it as a herdr plugin, and the releases
  published to crates.io and GitHub.

## What it does not own

- **Beads.** The tracker, its schema and its commands belong to the beads
  project. `bdi` reads from it, and a change to what `bd` prints is asked of
  beads.
- **herdr.** Panes, agent detection and agent status belong to the herdr
  project, and the herdr app's terminals and their status to its `hc`. `bdi`
  draws what each reports.
- **Every other write to a tracker.** `bdi` never creates a bead, and leaves
  titles, descriptions, dependencies and labels to agents. Whoever runs `bdi`
  does everything else with `bd`, creating the gate included.
- **How agents are organised.** `bdi` knows no roles, orchestration model or
  skill names. A convention a setup keeps in bead metadata is named in the
  user's config and drawn without interpretation.
- **A user's deployment.** Their tracker, its server, their config and their
  data live with whoever runs `bdi`.

## Building and testing

`CONTRIBUTING.md` covers the toolchain, the tests' layout and what to run
before you push. These are the traps it does not.

`plugin/` is the Claude Code plugin's TypeScript workspace, and the dev shell
gives `bun`, `biome` and `tsc` for it. `nix flake check` runs its typecheck,
lint and tests. After changing `plugin/bun.lock`, the fixed-output hash of
`pluginModules` in `flake.nix` changes too. The plugin starts its server from
the committed `plugin/dist/server.js`, so a change to the plugin's source or
lock commits the bundle that `bun run build` writes in `plugin/`.

`web/` bundles A2UI's renderer into `src/view/draw/html/surface.js`, the
script `bdi web` serves, which the crate carries. It follows the plugin's
rules: a change to `web/bun.lock` moves `webModules`' hash in `flake.nix`,
and a change to its source or lock commits the script that `bun run build`
writes in `web/`. Install there with `--ignore-scripts`.

After moving either lock, `nix run .#rebuild-lock-artefacts` moves both
hashes and rebuilds both files. On a Renovate branch that moves either lock,
the `lock artefacts` workflow does the same and commits the result as the
CodeForBreakfast Bundle Bot, so nobody pushes there by hand.

Once it is pushed, `read-ci-verdict [<commit>]` says whether CI passed for it,
and `read-ci-verdict --help` says why an empty answer from `gh` is not one.

Each top-level file in `tests/` is a binary of its own and costs a link, so a
test that never starts `bdi` and sets no environment variable is a module of
`tests/never_start_bdi/` instead. A test that reaches a module no test has
reached before needs that module opening up in `src/lib.rs`, which says why.

A pty test drives `bdi` through `tests/terminal/driver.rs`, which drains the
terminal on a thread of its own from the moment `bdi` starts. Never read the
master yourself, and never stop draining because a test has gone quiet. A `bdi`
blocked in `write` cannot finish exiting, so a wait that stops reading
deadlocks rather than delays. The driver's module comment has the measurements.

An absence assertion has to name the thing whose absence it means, and on this
screen that is rarely a bead's id. The bead window is drawn from the
*selection* rather than from the bead it was opened on, so a screen that
wrongly kept a window up after a collection draws it over whatever the
selection landed on and under that bead's name — and a test looking for the
opened bead's title to be gone finds it gone. It executes the line it is about,
cannot observe it, and passes. What says a window is up is `window_over`
answering at all, and what says *which* bead it is over is the id it hands
back.

## PR policy

Changes reach `main` through a pull request, squash-merged, so the title becomes
the commit subject and the body the commit message. `CONTRIBUTING.md`'s
*Opening a pull request* has the conventional-commit rule for the title, and
`conventional-subject '<title>'` gives CI's verdict before you open one. Say
what changed in the subject and why in the body, in a sentence or two, because
a subject carrying the reason wraps in `git log --oneline`, blame and bisect.

## Where things are

`src/` is five layers:

- `collect/` runs `bd`, `herdr`, `hc` and `herdr-app` and parses what they say.
- `app/` decides what each tracker is asked for and keeps what came back
  between asks — `tracker.rs` is one project's read, `collection.rs` the
  standing set of them.
- `model/` joins the two into a snapshot: the tree, its badges, and the
  anomalies where the two sources disagree.
- `view/` turns a snapshot into rows and draws them — `forest/` is the
  scrollable tree, `draw/` the widgets, `phrase.rs` every word `bdi` shows.
- `tui/` runs the loop and owns the terminal.

`docs/design.md` is the spec, and a starting point rather than gospel — we
deviate from it as we learn. `docs/plans/` holds the implementation plans
written against it.

## Rules this project was designed under

**Terminology comes from beads or herdr.** Never invent a word where either
project has the concept. Where both are silent, coin one and add it to the
terminology table in `docs/design.md` marked *coined*.

**No coupling to any agent workflow.** `bdi` knows nothing about how agents are
organised — no roles, no orchestration model, no skill names. A convention a
setup encodes in bead metadata is named in config (`[[badges]]`,
`join.pane_key`) and drawn without interpretation. If a feature needs to know
what a metadata key *means*, it belongs in config, not in the model.

**The key is `(project, id)`.** Bead prefixes are per-tracker and uncoordinated.

**Degrade, never disappear.** An unreachable tracker, a filtered tree, an
orphaned dependency — each is reported, never silently dropped.
