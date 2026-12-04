bdi 0.50.0

Minor release, **0.49.0 → 0.50.0**.

## Highlights

**A bead's page in `bdi web` shows the A2UI layout an agent stored on the bead.** Where `[a2ui] surface_key` in your config names the key, the page draws that layout in its own colours under the description, and leaves out the part of the description the layout replaces. Its buttons send no answer yet, though one that opens a link opens it. A browser that runs no script shows the whole description instead.

**A bead's window in the terminal names the writes the bead takes.** The foot lists each one with its key, such as `R respond` and `X dismiss` on a bead waiting on your answer. A key for a write the bead cannot take, such as `o` on an open bead, does nothing.

**A bead's page in `bdi web` says when a write from it lands.** After a comment, a close or any other write the page offers, the top of the bead's panel says what was made, in the words the terminal's foot uses, such as `arkham · ark-7 · commented on`.

**A long response reaches bd whole.** Where your bd takes a response from a file, as bd 1.2.0, 1.2.1 and 1.3.0 onwards do, `bdi` hands it one. So a response as long as `bdi web`'s form takes, such as the answer to an A2UI layout, reaches bd whole from the bead window and from `bdi web` alike. bd 1.2.2 and any bd older than 1.2.0 still take the response on the command line.
