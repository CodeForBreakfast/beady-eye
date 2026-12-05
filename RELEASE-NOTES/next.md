bdi 0.50.0

Minor release, **0.49.0 → 0.50.0**.

## Highlights

**A bead's page in `bdi web` shows the A2UI layout an agent stored on the bead.** Where `[a2ui] surface_key` in your config names the key, the page draws that layout in its own colours under the description, and leaves out the part of the description the layout replaces. On a writable page, a button in the layout answers a bead that needs a human, as a response or as a dismissal, and elsewhere the layout's inputs and answering buttons are greyed. A browser that runs no script shows the whole description instead.

**The bead window lays a bead's A2UI surface out as `bdi web` does.** Cards and columns that the page sets side by side sit side by side in the window too, and share its width as the page shares it. A surface that spreads, centres or right-aligns its parts does the same in the window. Where the window is too narrow to give each part twelve columns, the parts still stack one under another.

**A bead's window in the terminal names the writes the bead takes.** The foot lists each one with its key, such as `R respond` and `X dismiss` on a bead waiting on your answer. A key for a write the bead cannot take, such as `o` on an open bead, does nothing.

**A bead's window in the terminal draws the picture an A2UI Image names**, where your terminal speaks kitty's graphics protocol, with the image's whole description and its link under it. Elsewhere it shows the description and the link alone. `bdi` fetches the picture from the surface's URL when you open the window on the bead, the way a browser fetches it for `bdi web`'s page.

**A bead's page in `bdi web` says when a write from it lands.** After a comment, a close or any other write the page offers, the top of the bead's panel says what was made, in the words the terminal's foot uses, such as `arkham · ark-7 · commented on`.

**A write bd refuses from a bead's page in `bdi web` leaves you on that page.** The top of the bead's panel says why, and the write's entry stays open with the words you typed, until you shut it.

**A bead's window in the terminal lists the bead's comments.** They come last, as `bd show` prints them, each with who wrote it and when, so a closed question shows the answer it was given. The window reads them when it opens on a bead that has any, and again when the bead's comment count or last update moves.
