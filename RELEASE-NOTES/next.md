bdi 0.49.0

Minor release, **0.48.0 → 0.49.0**.

## Highlights

**A bead's page in `bdi web` shows the A2UI layout an agent stored on the bead.** Where `[a2ui] surface_key` in your config names the key, the page draws that layout in its own colours under the description, and leaves out the part of the description the layout replaces. Its buttons send no answer yet, though one that opens a link opens it. A browser that runs no script shows the whole description instead.

**`bdi watch` can carry all of a Claude Code session's watches on one connection.** The beady-eye plugin's next release uses this, so the watcher holds one connection for each session rather than one for each bead a session watches.

**`bdi watch` reads a project as soon as a change in it is reported.** A read of a busy project already under way does not hold up a read of a quiet one.

**The herdr plugin installs only a bdi whose hash it already knows.** The plugin now carries the hash of each bdi binary it installs, and refuses a download that does not match it. A new bdi release reaches the plugin once its hashes are added, shortly after the release. There is nothing to do beyond updating the plugin in herdr.
