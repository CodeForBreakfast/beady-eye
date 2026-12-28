bdi 0.55.3

Patch release, **0.55.2 → 0.55.3**.

## Highlights

**`bdi bd`, `bdi read` and a writable `bdi web` can reach a tracker on a Dolt server with bd 1.4.2.** That bd does not send your password to a server that only the project's `.beads` files name, so all three failed with "Your dolt-server credential was not sent". Name the server under `[dolt]` in your config, and add `on_dolt_server = true` to each project whose checkout has its tracker on it.

## Upgrading

**Add `on_dolt_server` only after every bdi that reads the config is on this version.** An older bdi refuses a config that holds a key it does not know.
