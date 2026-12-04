bdi 0.50.0

Minor release, **0.49.0 → 0.50.0**.

## Highlights

**A bead's page in `bdi web` shows the A2UI layout an agent stored on the bead.** Where `[a2ui] surface_key` in your config names the key, the page draws that layout in its own colours under the description, and leaves out the part of the description the layout replaces. Its buttons send no answer yet, though one that opens a link opens it. A browser that runs no script shows the whole description instead.

**The bead window lays a bead's A2UI surface out as `bdi web` does.** Cards and columns that the page sets side by side sit side by side in the window too, and share its width as the page shares it. A surface that spreads, centres or right-aligns its parts does the same in the window. Where the window is too narrow to give each part twelve columns, the parts still stack one under another.
