beady-eye plugin 0.5.0

Minor release, **0.4.4 → 0.5.0**.

## Highlights

**A session watches all its beads over one connection to `bdi watch`.** The watcher now holds one connection for each Claude Code session, however many beads the session watches.

**The plugin's server starts without npm.** The server now comes inside the plugin, and Claude Code starts it with Node. A session no longer keeps an npm process of about 60MB running beside it, and the server no longer waits out npm's `min-release-age` after a release.

## Upgrading

**Upgrade `bdi` to a release after 0.48.0, and restart `bdi watch`, before you upgrade the plugin.** A watcher from an earlier `bdi` cuts off a session that watches about 64 beads or more each time it connects. The plugin keeps trying again, with a longer pause each time.

**The `NPM_MIN_RELEASE_AGE` setting is gone,** because npm no longer starts the server. A value you set for it is ignored.
