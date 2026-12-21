# A2UI surfaces on beads

This page is a convention on plain [beads](https://github.com/gastownhall/beads)
for showing part of a bead as an [A2UI](https://a2ui.org) v1.0 surface. A
writer, usually an agent, composes the surface, and a person reading the bead
sees it under the description, which leaves out the part the surface
replaces. A viewer that reads beads through `bd` and
can run `bd` implements all of it.

The page defines the format and says what a viewer does with what it finds. It
makes no rule for whoever writes a surface: what it holds, how big it is, which
components it uses, where an image lives or how an agent handles an answer are
the writer's call. Where this page tells a writer something, it is
information, not a limit.

A word on terms. A **viewer** is anything that shows a person a bead. A
**renderer** is the code inside a viewer that draws an A2UI surface. "Surface"
on this page always means A2UI's surface.

**A surface is for a human reader.** An agent reads the description. Only the
writer knows whether a human reads the bead, so a viewer draws a surface
wherever it finds one.

## 1. The stored surface

A2UI builds a surface from a stream of messages: `createSurface`, then any
number of `updateComponents` and `updateDataModel`, then `deleteSurface`. A
bead stores the result, not the stream. **Every stored surface is plain A2UI
v1.0:** one whole `createSurface` message, envelope included, with no key A2UI
does not define. A viewer can hand it to any v1.0 renderer as it stands:

```json
{
  "version": "1.0",
  "createSurface": {
    "surfaceId": "ark-7d2",
    "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
    "components": [
      {"id": "root", "component": "Column", "children": ["intro", "tenders", "pick", "start", "award"]},
      {"id": "intro", "component": "Text", "text": "**Three tenders came back.** The cheapest leaves out the silt survey."},
      {"id": "tenders", "component": "List", "children": {"componentId": "row", "path": "/tenders"}},
      {"id": "row", "component": "Row", "children": ["name", "price"]},
      {"id": "name", "component": "Text", "text": {"@path": "name"}},
      {"id": "price", "component": "Text", "text": {"@call": "formatCurrency", "args": {"value": {"@path": "price"}, "currency": "GBP"}}},
      {"id": "pick", "component": "ChoicePicker", "label": "Which one?", "options": [{"label": "Gull Rock Dredging", "value": "gullrock"}], "value": {"@path": "/input/choice"}},
      {"id": "start", "component": "DateTimeInput", "label": "Start", "enableDate": true, "value": {"@path": "/input/start"}},
      {"id": "award", "component": "Button", "child": "award_label", "@checks": [{"condition": {"@call": "required", "args": {"value": {"@path": "/input/choice"}}}, "message": "Pick a tender first"}], "action": {"event": {"name": "award", "userMessage": "Award the tender I picked", "context": {"choice": {"@path": "/input/choice"}}}}},
      {"id": "award_label", "component": "Text", "text": "Award it"}
    ],
    "dataModel": {"tenders": [{"name": "Gull Rock Dredging", "price": 4200}]}
  }
}
```

**The surface lives in the metadata key `a2ui_surface`.** Its value is a JSON
string holding the message's JSON text, which is what plain bd writes:

```bash
bd update <id> --set-metadata "a2ui_surface=$(cat surface.json)"
bd update <id> --unset-metadata a2ui_surface
```

A reader parses the string. A surface passed as one argument meets the
operating system's limit on an argument's length, which is 128 KiB on a Linux
machine with 4 KiB pages.
A larger one goes through a file. bd merges the file's top-level keys into the
bead's metadata, leaving the other keys as they are:

```bash
jq -n --rawfile s surface.json '{a2ui_surface: $s}' > metadata.json
bd update <id> --metadata @metadata.json
```

| A2UI concept | How it sits on a bead |
|---|---|
| **Surface** | The stored message above. A viewer never stores a message stream. |
| **surfaceId** | The bead's id. |
| **Components** | A2UI's flat adjacency list, unchanged, with one component whose id is `root`. |
| **Data model** | The stored `dataModel`, which holds everything the surface shows. What the reader types or picks is written into it by the renderer's two-way bindings, at the paths the inputs bind, and is never stored. |
| **Catalog** | Named by its id, as A2UI does, section 5. |
| **Actions** | A Button's `event`, with its name, `userMessage` and context. Section 3 says how a press becomes a bd command. A local function such as `openUrl` runs in the renderer and never leaves it. |
| **Version** | The envelope's `version`. A surface in a version a renderer does not speak is not drawn, as section 2 says. |

**A viewer fills nothing in before drawing,** so every viewer draws the same
surface. A surface shows only what its `dataModel` carries, such as copies of
the bead's fields and supplementary data that explains what the bead holds.

**A viewer draws plain components and expands no macros.** The A2UI agent SDK
(<https://a2ui.org/guides/macros/>) expands its macros before a surface is
sent, so a writer that composes with them still stores plain components. The
convention defines no macros of its own.

**The convention sets no size limit.** A large surface still has a cost.
Every bd event stores the bead's whole prior row, and a watcher re-sends the
whole row on every change, so the surface rides along on each of those. A2UI's
list templates make a surface smaller. A `List` whose children are a template
over a data-model array draws a row per item from one row definition. A
tracker on a bd older than 1.3.4 may store events in a 64 KB `TEXT` column,
which bounds how large a row can grow.

## 2. The description stays the record and the fallback

**A viewer treats the description as the bead's record** and the surface as a
second presentation of it. No viewer checks what a surface says against the
description, because telling an explanation from a new claim is a judgement.

**A viewer draws a bead's surface under its description, never in place of
it,** and leaves out the part of the description the surface replaces. This
holds on every bead with a surface, because a reader without A2UI must still
get the whole bead from its description.

A description marks the part a surface replaces with two marker lines. A
marker line is a line whose content, once leading and trailing whitespace is
removed, is exactly `<!-- a2ui -->`, which opens the part, or exactly
`<!-- /a2ui -->`, which closes it. The markers are well-formed when the
description holds exactly one opening line and exactly one closing line, with
the opening line first.

- A viewer that draws the surface, where the markers are well-formed, hides
  both marker lines and every line between them, and draws the rest of the
  description above the surface.
- A viewer that draws the description without the surface, where the markers
  are well-formed, hides only the two marker lines.
- Where the description has no marker lines, or the markers are not
  well-formed, a viewer hides nothing and draws the description exactly as
  stored, with the surface under it where it draws one.

The marker names no viewer and no question format.

**A viewer draws the description wherever it cannot draw the surface.** A
surface may be missing, malformed, carrying a `surfaceId` that is not the
bead's id, in a version the renderer does not speak, naming a catalog it does
not know, or built from components it does not draw.
It may also call a function that only an agent answers, which A2UI's
`callAgentFunction` asks for, and a bead has no agent to answer it. A viewer
without A2UI draws the description and nothing else, so a bead works
in a viewer with no A2UI support and loses nothing it records.

## 3. How a press answers a question

The renderer writes each input into the data model as the reader types or
picks. Nothing the reader gives reaches the tracker until the reader presses a
Button, or the Send a viewer supplies where the surface has no Button that
answers.

This section is about a Button whose action is an event. A Button whose action
calls a local function, such as `openUrl`, writes nothing, so none of this
section applies to it and it stays live.

**A surface with a Button that answers says by itself how the question is
answered.** A Button answers where its event is any but `beads.dismiss`, which
dismisses. A viewer that draws such a surface adds no field, Send or other way
to answer, and the Buttons' own `@checks` hold. A Button counts while its
checks fail, and while it sits in a tab that is not showing or a closed Modal.
One the root does not reach, or in a list with no items, does not count. A
writer who wants to let the reader answer in their own words puts a TextField
and a Button without checks in the surface. One who wants only the answers the
surface offers leaves them out.

**Anywhere else the viewer supplies a field for the reader's own words, with a
Send beside it,** because the question could not be answered otherwise. That
is a question with no surface, one whose surface the viewer cannot draw whole,
and one whose surface has no Button that answers. Send chooses no Button. The
viewer shows Send from the start.

**One press sends everything the reader gave.** A Button and a Send each carry
the value of every input as it stands, and any words in the viewer's field
where it supplies one. A viewer submits a surface the reader left empty or
filled in part. Only a Button's own `@checks` hold it back, and they never
hold back a Send.

**Through bd, a press answers only on a bead labelled `human` that is not
closed,** because bd's `human` commands are the only home bd gives an answer.
A viewer may give a press another home outside bd. A press runs a write, so a
viewer that may not write to the tracker has no live Button or Send either.
Everywhere else a viewer draws the surface read-only, with its inputs and its
event Buttons greyed. Both commands below close the bead, so a viewer offers no
live Button or Send once the bead has closed.

**The viewer runs the command against the tracker it read the bead from.** Two
trackers can each hold a bead with the same id.

**The event name decides a Button's command.** A2UI reserves no event names, so
the convention reserves one:

| Event name | bd command |
|---|---|
| `beads.dismiss` | `bd human dismiss <id> --reason <text>`, where the text is a Button's answer below without its last line, opening with the `userMessage` alone. The reason is left out where that leaves no text. |
| Any other name | `bd human respond <id> --file <answer>`, with a Button's answer below |

A Send always runs `bd human respond`, with a Send's answer below.

bd 1.2.0, 1.2.1 and 1.3.0 onwards take `--file`, and bd 1.2.2 and anything
older than 1.2.0 do not. A bd without it takes the answer only as one
argument, `--response <answer>`, which meets the same limit on an argument's
length that section 1 describes. No argument can carry a NUL character.

**A Button's answer is human-readable first and typed second.** Here the reader
picked a tender and left the start date empty:

```
Award the tender I picked
The layout as it stands:
- Which one? (/input/choice): ["gullrock"]
- Start (/input/start): null
a2ui-action: {"version":"1.0","action":{"name":"award","surfaceId":"ark-7d2","sourceComponentId":"award","timestamp":"2026-11-30T16:40:00Z","userMessage":"Award the tender I picked","context":{"choice":["gullrock"]}}}
```

- **The opening** is the action's resolved `userMessage`, or the event name
  where the Button has none or it resolves to nothing but spaces. A
  `userMessage` with line breaks in it is written as it stands.
- **The inputs** follow the line `The layout as it stands:`, one to a line. A
  surface with no inputs leaves that line out too.
- **The reader's words** are those in the viewer's field, so a Button has some
  to send only where the viewer supplies one, such as beside a Button that
  dismisses. They follow the line `The reader's words:`, as the reader typed them, line breaks included, but without the spaces and line breaks
  that end them. Where that leaves nothing, that line is left out too.
- **The last line** is `a2ui-action: ` followed by A2UI v1.0's own
  renderer-to-agent `action` message, on one line, as the renderer built it.
  The message's schema is A2UI's `renderer_to_agent.json`. The answer ends
  with this line, with no line break after it, and bd keeps a file's text as
  it stands.

**A Send's answer is plain text, with no action line.** It is the reader's
words, without the spaces and line breaks that end them, then the inputs. Here
the surface above has no Button:

```
Only if they start before the spring tides.
The layout as it stands:
- Which one? (/input/choice): ["gullrock"]
- Start (/input/start): null
```

Where the reader typed no words, it starts at `The layout as it stands:`.
Where the surface has no inputs, or the viewer does not draw it, it is the
words alone. With neither words nor inputs there is nothing to send.

A reader's words can end with a line copied from an earlier answer. Where a
Send's last line would start `a2ui-action: `, the viewer writes `> ` before it,
so that the answer still reads as plain text.

**Each input is written as `- <label> (<path>): <value>`.**

- The inputs are those the surface holds at the press, in the order it lays
  them out, with one line for each item a list template then draws. An input
  in a tab that is not showing, or in a Modal that is closed, has its line
  too.
- The label is the input's resolved `label`, with each run of spaces and line
  breaks written as one space. An input with no label, or a blank one, is
  written as `- <path>: <value>`.
- The path is the JSON Pointer, from the root of the data model, that the
  input's `value` binds. It tells apart two inputs with the same label. An
  input that binds no path has no line, because what the reader gives it is
  written nowhere. A path that holds a line feed or a carriage return is
  written as a JSON string, so that each input keeps to one line.
- The value is what the data model holds at that path at the press, as JSON on
  one line, and `null` where it holds nothing.
- Where the values together are too long for the viewer to send, the one line
  `(its values are too long to send)` stands in for them all, and the press
  still answers.

bd stores the answer as one comment, `Response: ` followed by the text, and
closes the bead with the reason `Responded`. So `bd comments <id>` shows the
readable lines first, and a Button's typed part on the last line.

**Nothing else in the data model comes back,** except what the Button's context
names. A surface that sets `sendDataModel` gets no more, because that option
sends the data model in a transport's message metadata, and a bead's answer has
none.

**The asking agent reads the answer once the bead has closed with the reason
`Responded`.** bd adds the comment before it closes the bead, so a comment on a
bead still open is not yet an answer. The agent reads it in the tracker that
holds the bead, with `bd comments <id> --json`, and takes the newest comment whose text starts
`Response: `. The answer is typed where its last line starts `a2ui-action: `,
the rest of that line parses as a v1.0 `action` message, and the message's
`surfaceId` is the bead's id. The agent then reads the event's `name` and
`context` there, and the other inputs and the reader's words in the lines
above.

**Any other answer is plain text, which chose no Button.** A Send gives one.
So can a question whose surface has a Button that answers, because
`bd human respond` can be typed by hand, and a viewer that does not draw the
surface sends only words. What the asking agent does with one is its own call.

**A dismissal leaves no comment.** Its close reason is all it says:
`Dismissed` alone, or `Dismissed: ` and the reason where there is one.

bd gives an answer less than a writer may expect:

- **bd marks no comment as the answer,** so a later comment that starts
  `Response: ` reads as one too.
- **Two presses at once can both leave a comment where bd writes to the
  tracker's store directly,** because bd there checks that the bead is not
  closed before it adds the comment, and does not make the check and the write
  one step. bd cannot say which of two such answers is final. An agent that
  reads before the second comment lands acts on the first. Where bd goes
  through a proxied server, the check, the comment and the close are one
  transaction, so only one press answers.
- **A press answers the surface the viewer drew,** which can be older than the
  one stored now.
- **An answer's text does not prove a press.** Anyone who can run
  `bd human respond` can write an `a2ui-action: ` line by hand.
- **A long answer or dismissal on a wisp can fail.** On some trackers that a
  bd older than 1.3.0 built, a wisp's comments still sit in a `TEXT` column,
  which holds 64 KB. On some that a bd older than 1.2.0, or bd 1.2.2, built,
  a wisp's close reason does too. A longer answer, or a dismissal whose
  `Dismissed: ` reason is longer, fails there and leaves the bead open.
- **bd checks the `human` label only to warn.** A press on a bead whose label
  was removed after the viewer drew it still closes the bead.
- **bd takes a dismissal's reason only as an argument,** so a reason longer
  than the operating system's limit on an argument cannot be sent, as section 1
  says of a surface. Nor can one that holds a NUL character, at any length.

## 4. Is a bead A2UI's transport?

**No. The bead is the store of the surface's current state. The transports
are the feeds viewers already read,** such as a watcher on the tracker. Each
carries the whole stored surface whenever it changes, and each reader hands its
renderer the stored `createSurface` message the first time, and a
`deleteSurface` then the new `createSurface` when the stored value changes.
When the key is unset, or its new value is one the viewer cannot draw, the
reader hands its renderer the `deleteSurface` alone and draws the description.

**A replacement keeps what the reader has given.** The viewer carries each
value the reader changed into the new surface wherever it binds the same data
path, and says so where the new surface has no place for one. It does not hold
the old surface until the reader lets it go, because a press would then answer
a question the asker has already replaced.

A2UI v1.0 calls creating a surface whose id already exists an error unless the
surface was deleted first, which is what lets a reader replace a surface this
way. It also says a `surfaceId` is unique for a renderer's lifetime. A renderer
that holds to that refuses the replacement, so a viewer using one gives each
replacement a renderer of its own.

**A viewer fed from several trackers keeps each tracker's surfaces apart,**
such as with one renderer per tracker, because two trackers can each hold a
bead with the same id. The stored message stays as it is.

The other option keeps A2UI's message stream itself on the bead, as appended
comments or a growing metadata log, and replays it in each viewer. Here are
the two against A2UI's transport requirements and the way a bead keeps state:

| Test | Current state on the bead | Message stream on the bead |
|---|---|---|
| **Ordered delivery** ("messages must be delivered in the order they were generated") | Holds where a reader applies its reads in the order it took them. Each delivery is the whole state, so a reader that misses or merges changes still ends on the latest. | Comments are ordered, but a watcher merges changes within a poll and re-sends whole rows, so each reader must keep a cursor and replay what it missed. A metadata log has no append, so two writers race and one loses messages. |
| **Metadata** (the renderer's catalogs, `sendDataModel`) | Not needed. A stored surface names its own catalog, and what the reader gave returns inside the answer, never through `sendDataModel`. | The same. |
| **A bead's fields hold what is true now, and its comments are history** | Holds. The key is current state. | Breaks it. A stream is history, and every viewer would read state out of it. |
| **Cost over time** | Constant per bead. | Grows with every change for the life of the bead, and a viewer opening the bead replays all of it. |

## 5. The catalog

**A surface names its catalog by id, as A2UI does.** The convention defines
no catalog of its own. A2UI v1.0's basic catalog,
`https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json`, is the one
the official renderers draw. A viewer draws whatever its renderer knows, and a
surface it cannot draw falls back as section 2 says.

**The convention names no host for an `Image`.** A viewer's renderer checks
an image's URL as A2UI's
[basic catalog guide](https://a2ui.org/specification/v1.0-basic-catalog-implementation-guide/#media-urls-image-video-audioplayer)
requires. That check refuses a local file. An image at an address only one
network reaches draws broken in every viewer outside that network. An `Image`
whose URL binds a path an input writes loads a new URL as the reader types, so
the image's host sees what the reader typed before any press.

## 6. Where the convention is written down

**This page is the whole convention.** A viewer's own documentation says how
it implements the page, and links it rather than defining the format again.

## 7. Fixtures for renderers

[`a2ui-fixtures/`](a2ui-fixtures/) holds stored surfaces with what a viewer
does with each: the text a Text shows, the answer or dismissal a press on each
Button produces, the answer a Send produces, the reason a viewer draws the
description instead, and what it draws of a description with marker lines. They
are test data for renderers, not rules for writers, and its README describes
their format.
