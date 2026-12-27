bdi 0.56.0

Minor release, **0.55.2 → 0.56.0**.

## Upgrading

**Migrate your tracker as you move to the new container image.** The image now carries bd 1.4.2, which refuses a tracker until you run `bd migrate schema` on it with bd 1.4. The migration is one-way and an older bd cannot use the tracker afterwards, so upgrade every bd that shares it at the same time. Nothing changes if you installed bdi any other way, because it then runs the bd you already have.
