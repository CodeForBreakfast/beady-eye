bdi 0.58.0

Minor release, **0.57.0 → 0.58.0**.

## Highlights

**You can hold bdi's clock still, so that two runs can be compared.** Set `BDI_CLOCK_STANDS_AT` to a time such as `2026-06-01T12:00:00Z`, and `bdi --json`, `bdi --beads` and the tree take that as the time now. Use it only for runs that read. `bdi watch`, `bdi web` and `bdi gates` do not start while it is set.
