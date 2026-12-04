bdi 0.50.0

Minor release, **0.49.0 → 0.50.0**.

## Highlights

**A bead's page in `bdi web` shows the A2UI layout an agent stored on the bead.** Where `[a2ui] surface_key` in your config names the key, the page draws that layout in its own colours under the description, and leaves out the part of the description the layout replaces. Its buttons send no answer yet, though one that opens a link opens it. A browser that runs no script shows the whole description instead.

**The bead window lays a bead's A2UI surface out as `bdi web` does.** Cards and columns that the page sets side by side sit side by side in the window too, and share its width as the page shares it. A surface that spreads, centres or right-aligns its parts does the same in the window. Where the window is too narrow to give each part twelve columns, the parts still stack one under another.

**A bead's window in the terminal names the writes the bead takes.** The foot lists each one with its key, such as `R respond` and `X dismiss` on a bead waiting on your answer. A key for a write the bead cannot take, such as `o` on an open bead, does nothing.

**A bead's page in `bdi web` says when a write from it lands.** After a comment, a close or any other write the page offers, the top of the bead's panel says what was made, in the words the terminal's foot uses, such as `arkham · ark-7 · commented on`.
