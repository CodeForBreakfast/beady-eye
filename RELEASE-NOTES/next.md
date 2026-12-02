bdi 0.49.0

Minor release, **0.48.0 → 0.49.0**.

## Highlights

**`bdi watch` can carry all of a Claude Code session's watches on one connection.** The beady-eye plugin's next release uses this, so the watcher holds one connection for each session rather than one for each bead a session watches.

**The herdr plugin installs only a bdi whose hash it already knows.** The plugin now carries the hash of each bdi binary it installs, and refuses a download that does not match it. A new bdi release reaches the plugin once its hashes are added, shortly after the release. There is nothing to do beyond updating the plugin in herdr.

**bdi runs direnv less when several bdis are open.** bdi saves what `direnv exec .` gives each project and reuses it while direnv says nothing has changed. Each bdi launched from a different shell used to overwrite the others' saved copy, so most reads ran direnv again. Each now keeps its own.

## Upgrading

**Delete `~/.cache/beady-eye/environments`.** bdi now saves those environments under `$XDG_RUNTIME_DIR/beady-eye/environments`, which is emptied when you log out, or on macOS under your own temporary directory. It no longer reads the old directory, which can still hold a tracker's password. On Linux without `XDG_RUNTIME_DIR`, bdi saves nothing and runs direnv on every read.
