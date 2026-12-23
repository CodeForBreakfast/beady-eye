bdi 0.55.0

Minor release, **0.54.4 → 0.55.0**.

## Highlights

**`bdi web` needs no address.** Run it on its own and it serves the page at `http://127.0.0.1:23239`, or on the next free port above that, and prints the address it took. Only your own machine can reach it. Give `--listen` for another address or port.

**A `--listen` address your machine does not have now says so.** `bdi web` names the address and shows one that works, `127.0.0.1` with the port you gave.
