beady-eye plugin 0.5.0

Minor release, **0.4.4 → 0.5.0**.

## Highlights

**A session watches all its beads over one connection to `bdi watch`.** The watcher now holds one connection for each Claude Code session, however many beads the session watches.

## Upgrading

**Upgrade `bdi` to a release after 0.48.0, and restart `bdi watch`, before you upgrade the plugin.** A watcher from an earlier `bdi` cuts off a session that watches about 64 beads or more each time it connects. The plugin keeps trying again, with a longer pause each time.
