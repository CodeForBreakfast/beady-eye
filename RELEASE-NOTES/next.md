bdi 0.56.0

Minor release, **0.55.2 → 0.56.0**.

## Highlights

**`bdi bd`, `bdi read` and a writable `bdi web` can reach a tracker on a Dolt server with bd 1.4.2.** That bd does not send your password to a server that only the project's `.beads` files name, so all three failed with "Your dolt-server credential was not sent". Name the server under `[dolt]` in your config, and add `on_dolt_server = true` to each project whose checkout has its tracker on it.

## Upgrading

**Migrate your tracker as you move to the new container image.** The image now carries bd 1.4.2, which refuses a tracker until you run `bd migrate schema` on it with bd 1.4. The migration is one-way and an older bd cannot use the tracker afterwards, so upgrade every bd that shares it at the same time. Nothing changes if you installed bdi any other way, because it then runs the bd you already have.

**Add `on_dolt_server` only after every bdi that reads the config is on this version.** An older bdi refuses a config that holds a key it does not know.
