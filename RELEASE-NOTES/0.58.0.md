bdi 0.58.0

Minor release, **0.57.0 → 0.58.0**.

## Highlights

**The container image no longer carries five known vulnerabilities in Apache Thrift.** They were in the `bd` the image ships: CVE-2026-63772, CVE-2026-66055, CVE-2026-82458, CVE-2026-83663 and CVE-2026-94637. If you run the image, move to this version.

**bdi exits when its terminal closes.** Closing a terminal window could leave bdi running with nothing to draw on, using a whole processor.

**The selected bead stays on the screen.** Pressing `F` to go back to the whole forest, or new beads arriving above the one you had selected, could push it out of view. If you have scrolled away from it with the mouse wheel, the view stays where you left it.

**bdi stops waiting for a `bdi watch` that does not answer.** It could go on waiting, for up to a minute each time, on a project it had already waited for. It can still wait more than once, then reads the project itself until `bdi watch` answers.

**You can hold bdi's clock still, so that two runs can be compared.** Set `BDI_CLOCK_STANDS_AT` to a time such as `2026-06-01T12:00:00Z`, and `bdi --json`, `bdi --beads` and the tree take that as the time now. Use it only for runs that read. `bdi watch`, `bdi web` and `bdi gates` do not start while it is set.

## Maintenance

Evaluating the flake no longer prints a warning that `stdenv.isLinux` is deprecated. Everything else is dependency bumps and internal improvements.
