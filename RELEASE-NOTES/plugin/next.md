beady-eye plugin 0.4.5

Patch release, **0.4.4 → 0.4.5**.

## Highlights

**The plugin's server starts without npm.** The server now comes inside the plugin, and Claude Code starts it with Node. A session no longer keeps an npm process of about 60MB running beside it, and the server no longer waits out npm's `min-release-age` after a release.

## Upgrading

**The `NPM_MIN_RELEASE_AGE` setting is gone,** because npm no longer starts the server. A value you set for it is ignored, so there is nothing to change beyond updating the plugin.
