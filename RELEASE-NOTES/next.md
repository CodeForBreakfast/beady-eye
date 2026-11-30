bdi 0.48.1

Patch release, **0.48.0 → 0.48.1**.

## Highlights

**The herdr plugin installs only a bdi whose hash it already knows.** The plugin now carries the hash of each bdi binary it installs, and refuses a download that does not match it. A new bdi release reaches the plugin once its hashes are added, shortly after the release. There is nothing to do beyond updating the plugin in herdr.
