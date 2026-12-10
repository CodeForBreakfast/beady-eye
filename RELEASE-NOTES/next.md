bdi 0.51.0

Minor release, **0.50.0 → 0.51.0**.

## Highlights

**Shift+Tab steps back through a bead window.** Tab already moved forward through the buttons, inputs and named beads in a bead's window. Shift+Tab now moves back through the same ones, including inside an open dialog, and goes from the first to the last. The key bindings list shows it as S-Tab under Tab.

**A long response reaches bd whole.** Where your bd takes a response from a file, as bd 1.2.0, 1.2.1 and 1.3.0 onwards do, `bdi` hands it one. So a response as long as `bdi web`'s form takes, such as the answer to an A2UI surface, reaches bd whole from the bead window and from `bdi web` alike. bd 1.2.2 and any bd older than 1.2.0 still take the response on the command line.

**A bead's window shows a write you made until bdi reads the bead again.** While `bd` works, the line under the bead's status says the write is under way, such as "responding…", and once `bd` has taken it, that line says it was made, such as "responded to". Meanwhile the window offers only what the write leaves the bead taking, so a bead you have just responded to offers no second response.

**Tab through a surface in `bdi web` and each control shows where you are.** A field, button, chip or tab a surface draws is marked as the page marks its own, and in the colour of its error where it fails a check. A link in a surface's text opens in a new tab, as a link in a description does. A date you type into a surface's date field now stays there rather than leaving the field empty.
