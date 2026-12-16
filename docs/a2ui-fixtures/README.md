# Fixture A2UI surfaces

These fixtures are test data for a renderer that implements
[A2UI surfaces on beads](../a2ui-surfaces.md). Each one is a stored surface
and what a viewer does with it: the text a Text shows, and the answers a press
on each Button and a Send produce. They are not rules for writers. A writer may store
anything A2UI v1.0 allows.

Every fixture is two files:

- **`<name>.surface.json`** is the stored value, exactly as the bead's
  `a2ui_surface` metadata key holds it. `refuse-malformed.surface.json` is not
  JSON, on purpose.
- **`<name>.expect.json`** says what a viewer does with that value.

## What a viewer does

| Key | What it says |
|---|---|
| `about` | What the fixture covers, in a sentence. |
| `bead` | The id of the bead that stores the surface. |
| `draws` | `true` where a viewer draws the surface, and `false` where it draws the description instead. |
| `because` | Why a viewer draws the description, only where `draws` is `false`. |
| `texts` | What some Text components show before the reader touches anything. |
| `presses` | What a press on a Button does, starting each time from the surface as stored. |
| `sends` | What a Send answers, starting each time from the surface as stored. |
| `description` | The bead's description, as stored. |
| `above_surface` | What a viewer draws of the description above the surface, only where `draws` is `true`. |
| `without_surface` | What a viewer draws of the description where it draws the description alone. |

`because` names one of the reasons in section 2 of the convention, or
`too_large` or `grows`, which are `bdi`'s own:

| `because` | The surface |
|---|---|
| `malformed` | is not one whole v1.0 `createSurface` message, or is not JSON at all. |
| `surface_id` | carries a `surfaceId` that is not the bead's id. |
| `version` | is in a version the renderer does not speak. |
| `catalog` | names a catalog other than A2UI v1.0's basic catalog. |
| `component` | uses a component that is not in the basic catalog. |
| `agent_function` | calls a function that the basic catalog does not define, so A2UI would send the call to an agent. |
| `too_large` | nests its components more than sixty-four deep, or draws more than ten thousand of them, counting a component once for each place it is drawn. The convention sets no limit, so a renderer elsewhere may draw it. |
| `grows` | holds an input that could lengthen a list a template draws, so the reader could take it past those ten thousand. A renderer elsewhere may draw it. |

Each entry in `texts` names a Text by its `component` id and gives the
`text` it resolves to. Inside a list template, `item` is the index of the
array item, counted from 0.

Each entry in `presses` holds these keys:

- **`set`** lists the inputs the reader changes, in order. Each `value` is
  what the input writes to the data model: a string for a TextField or a
  DateTimeInput, a boolean for a CheckBox, a number for a Slider, and the
  chosen option values for a ChoicePicker.
- **`words`** is what the reader types into the viewer's own field, and is
  left out where they type nothing. A surface with a Button that answers has
  no such field beside it, so no press on one has any.
- **`press`** names the Button, and `item` picks its instance inside a list
  template.
- **`at`** is the time of the press, which the action message carries as its
  `timestamp`. A test that cannot fix its renderer's clock compares every
  other field.
- **One outcome** follows. `respond` is the answer that `bd human respond`
  is given, as section 3 of the convention builds it. `dismiss` holds the
  `reason` that `bd human dismiss` is given, or nothing where the press gives
  no reason. `opens` is the URL that `openUrl` opens, and the press writes
  nothing. `disabled` lists the messages of the Button's checks that fail, in
  the Button's order, and the press does nothing.

Each entry in `sends` holds `set` and `words` as a press does, and `respond`,
the plain-text answer that `bd human respond` is given. It names no Button,
because a Send chooses none. A fixture gives `sends` only where its surface
has no Button that answers.

A renderer builds the action message itself, so its keys can come in any
order. Compare the last line of a press's answer as JSON, by value, and every
line before it as text. A Send's answer is text throughout.

`values-too-long` and `send-values-too-long` each hold eight megabytes of
input values. The convention leaves each viewer its own limit on what it
sends, and that is meant to be past any of them.

A fixture that gives a `description` gives `without_surface` too, and
`above_surface` where a viewer draws the surface. Section 2 of the convention
says which marker lines and which lines between them a viewer hides.
`replaced-part` marks a part with well-formed markers, and
`markers-not-well-formed` has a closing marker line before its opening one.

Every fixture's bead is open and labelled `human`, so each Button is live
unless a check disables it.

## Formatting

Each string a format function produces is the one for the `en-US` locale,
which A2UI's reference implementation uses by default. `formatDate` reads a
timestamp's date and time as they are written, so no time zone changes them.

## What the fixtures cover

The fixtures that draw use these components and functions of A2UI v1.0's
basic catalog between them:

- **Layout:** `Column`, `Row`, `List` with a template, `Card`, `Divider`,
  `Tabs` and `Modal`.
- **Display:** `Text` with markdown, `Icon`, `Image`, `Video` and
  `AudioPlayer`.
- **Input:** `Button`, `TextField`, `CheckBox`, `ChoicePicker`,
  `DateTimeInput` and `Slider`.
- **Functions:** `formatString`, `formatNumber`, `formatCurrency`,
  `formatDate`, `pluralize`, `required`, `length`, `regex`, `and`, `or`, `not`
  and `openUrl`.

## Changing the fixtures

The set changes only through a pull request in this repository, where a test
checks each fixture against the stored format and against its own
expectation. It also checks each surface that a viewer draws against A2UI
v1.0's own schemas. A renderer in another repository tests against a copy pinned to
a commit.
