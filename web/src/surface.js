// Draws a bead's A2UI surface on a bdi web page with A2UI's own Lit renderer.
//
// The page holds the stored surface in the `data-stored` attribute of an
// element with the class `a2ui`, and the bead's id in its `data-bead`. The
// page's script leaves that element's children to this module, and changes
// only the attribute when a redraw brings another surface. Each time the
// stored surface differs from the one drawn, the renderer is handed a
// `deleteSurface` and then the new `createSurface`. Once the surface's
// element has drawn, the element is marked `data-drawn`, and the page leaves
// out the part of the description the surface replaces. Where the renderer
// refuses the surface or fails to draw it, even in a part the reader opens
// later, before the reader has changed anything in it, the element is
// marked `data-refused` in place of `data-drawn`, and the page shows its
// description whole under a line saying so. That line ends in the element
// whose id the surface's element names in its `data-refusal`, and the
// module writes there what the renderer said, between that element's
// `data-before` and `data-after`. Words longer than its `data-longest`
// glyphs are cut short to that many, the last being its `data-cut`, as the
// line cuts a name a surface wrote. A part that fails once the reader has
// changed something keeps the surface and what they changed, and marks
// the element `data-faulted` as well, so the page shows the description
// whole over it. What the reader's own change cannot work out,
// such as a number field cleared on the way to another number, the renderer
// draws empty until the value works, and the page leaves it to the renderer.
//
// A change to the stored surface while the reader is filling it in carries
// each value they gave into the new surface wherever a component its root
// reaches binds the same data path, a List's rows each under their own item.
// Where none does, the element is marked `data-dropped`,
// and the page shows its line saying so until the reader next changes
// something. A control that held the focus gives it to the same control of
// the same component in the new surface, the same option of a picker
// wherever it now sits, or to the bead's panel where the new surface draws
// no such control.
//
// A Button answers the bead only while the bead's panel offers its response,
// which it does under `--writes` on an open bead labelled `human`. A press
// then posts A2UI's action message, how every input of the surface stands
// and the words in the response's field, as the panel's own form for the
// response would be posted, or for the dismissal where the event is
// `beads.dismiss`, and the surface takes no second press. The response's own
// form is the convention's Send: it posts the words with how every input
// stands, and needs no words where the surface has an input. bdi's server
// composes the answer from each. Where the surface lays out a Button that
// answers, its element is marked `data-answers-for-itself`, and the page
// shows no response of its own while the surface is drawn whole. A press
// then posts no words from it. Everywhere else the surface's inputs, and
// its Buttons whose action is an event, are greyed and take nothing. A
// Button that calls a local function, such as `openUrl`, stays live, and a
// Tab or a Modal opens as ever, by mouse or keyboard.
//
// A link in a Text opens in a new tab, as a link in a description does.
//
// The renderer opens a Modal only on a click in its trigger. Where the
// trigger holds no control a key presses, such as a Text, a field, a greyed
// Button or one its check disables, the trigger itself takes the focus, and
// Enter or Space opens the Modal.

import "@a2ui/lit";
import { DataContext, MessageProcessor, ResolvedBinding, isComponentNode } from "@a2ui/web_core";
import { A2uiButton, A2uiDateTimeInput, basicCatalog, setMarkdownRenderer } from "@a2ui/web_core/catalogs/basic/v1";
import { renderMarkdown } from "@a2ui/markdown-it";

/**
 * `markdown` as HTML, each link in it opening in a new tab and telling the
 * site it leads to nothing of the page, as a link in a description does.
 */
const renderMarkdownWithLinksInANewTab = async (markdown, options) => {
  const drawn = document.createElement("template");
  drawn.innerHTML = await renderMarkdown(markdown, options);
  for (const link of drawn.content.querySelectorAll("a[href]")) {
    link.target = "_blank";
    link.rel = "noopener noreferrer";
  }
  return drawn.innerHTML;
};

setMarkdownRenderer(renderMarkdownWithLinksInANewTab);

/**
 * Whether the arguments of a call failed their schema only where an
 * argument bound to a data path resolved to nothing.
 */
const failedOnlyWhereUnset = (issues, args) =>
  issues.every((issue) => {
    const [argument] = issue.path;
    return argument !== undefined && Object.hasOwn(args, argument) && args[argument] === undefined;
  });

/**
 * `schema`, which also passes a call whose only fault is an argument bound
 * to a data path that holds nothing. The call then runs with that argument
 * unset, as the bead window runs it.
 */
const passingUnset = (schema) =>
  Object.assign(Object.create(schema), {
    safeParse(args) {
      const parsed = schema.safeParse(args);
      if (parsed.success || !failedOnlyWhereUnset(parsed.error.issues, args)) return parsed;
      return { success: true, data: args };
    },
    parse(args) {
      const parsed = this.safeParse(args);
      if (parsed.success) return parsed.data;
      throw parsed.error;
    },
  });

/**
 * A copy of `catalog` whose functions run on an argument bound to a data
 * path nobody has given a value yet. A2UI's renderer, as late as 0.17.0,
 * checks a call's arguments after resolving them, so such an argument
 * fails its schema. `required` then reports an error rather than that the
 * value is missing, and the page would refuse the whole surface.
 */
function takingUnsetArguments(catalog) {
  return catalog.copyWith({
    functions: [...catalog.functions.values()].map((fn) => ({ ...fn, schema: passingUnset(fn.schema) })),
  });
}

/**
 * The catalog's Button, which also says under itself the message of the
 * first of its checks that fails, as the bead window does. A2UI's renderer,
 * as late as web_core 0.17.0, works out a Button's messages and draws none
 * of them. The element keeps the catalog's tag name, which the renderer
 * registers only as it first draws a Button. Its message is styled as the
 * renderer styles an input's, by the renderer, which takes a style as text.
 */
class ButtonSayingWhy extends A2uiButton.element {
  static styles = [
    A2uiButton.element.styles,
    `.a2ui-error-message {
      margin: 0 var(--a2ui-spacing-m, 0.5rem);
      color: red;
      font-size: var(--a2ui-font-size-xs, 0.75rem);
    }`,
  ];

  /** The message under the Button, kept from one drawing to the next. */
  #said = Object.assign(document.createElement("div"), { className: "a2ui-error-message" });

  /**
   * The renderer's Button and then its message, as a list of two however
   * many checks fail, so a check that starts or stops failing redraws the
   * Button in place.
   */
  render() {
    const [message] = this.controller.props?.validationErrors ?? [];
    if (message !== undefined) this.#said.textContent = message;
    return [super.render(), message === undefined ? "" : this.#said];
  }
}

/** The `value` of every input, as the browser gives it. */
const INPUT_VALUE = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value");

/**
 * The catalog's DateTimeInput, whose inputs keep a date the reader is typing.
 * The renderer writes each change into the data model and sets the value
 * back on the input before the change event ends. Chrome then takes no more
 * of the date being typed, even where the value set is the one the input
 * holds, so such a set is left out.
 */
class DateTimeInputKeepingWhatIsTyped extends A2uiDateTimeInput.element {
  update(changed) {
    for (const input of this.querySelectorAll("input")) {
      if (Object.hasOwn(input, "value")) continue;
      Object.defineProperty(input, "value", {
        configurable: true,
        get: INPUT_VALUE.get,
        set(value) {
          if (value !== INPUT_VALUE.get.call(this)) INPUT_VALUE.set.call(this, value);
        },
      });
    }
    super.update(changed);
  }
}

/** A copy of `catalog` drawing each component `drawnBy` names with the element it gives. */
function drawingWith(catalog, drawnBy) {
  return catalog.copyWith({
    components: [...catalog.components.values()].map((component) =>
      drawnBy.has(component.name) ? { ...component, element: drawnBy.get(component.name) } : component,
    ),
  });
}

// The renderer holds a surface's components to their graph only when given
// a validation config. This one refuses a missing root or a child no
// component answers to, as the convention does, and draws a surface holding
// a component nothing names, as the bead window does.
const processor = new MessageProcessor(
  [
    drawingWith(
      takingUnsetArguments(basicCatalog),
      new Map([
        [A2uiButton.name, ButtonSayingWhy],
        [A2uiDateTimeInput.name, DateTimeInputKeepingWhatIsTyped],
      ]),
    ),
  ],
  (action) => answer(action),
  { validationConfig: { allowOrphanComponents: true } },
);

/** The stored surface each element was last drawn from. */
const drawnFrom = new WeakMap();

/** The element each surface the renderer holds is drawn in, by its id. */
const drawnIn = new Map();

/** What each element does when a part of its surface fails to draw. */
const failing = new WeakMap();

/** The bead each element draws, and the data paths the reader gave values at in its surface. */
const givenIn = new WeakMap();

// Lit hands an element's failure to draw, once nothing waits on it, to the
// window as a promise nothing handled. Each surface drawn then looks for
// an element of its own whose drawing failed.
addEventListener("unhandledrejection", () => {
  for (const holder of drawnIn.values()) {
    const failed = failing.get(holder);
    if (!failed) continue;
    for (const element of holder.querySelectorAll("*")) element.updateComplete?.catch(failed);
  }
});

/** The event name the convention reserves for a dismissal. */
const DISMISS = "beads.dismiss";

/** The fields a write's form posts the reader's words, the inputs and A2UI's action message in, as bdi's server reads them. */
const WORDS = "text";
const LAYOUT = "layout";
const ACTION = "action";

/** The element that draws a Button. */
const BUTTON = "a2ui-basic-button";

/** The elements that draw an input. */
const INPUTS = "a2ui-basic-textfield,a2ui-checkbox,a2ui-slider,a2ui-datetimeinput,a2ui-choicepicker";

/** Whether a press on `button` answers the bead, rather than run a local function. */
const sendsAnAnswer = (button) => "event" in (button.node?.context.componentModel.properties.action ?? {});

/**
 * Whether the surface drawn in `holder` lays out a Button that answers the
 * bead, rather than dismiss it or run a local function, whether its checks
 * hold or not.
 */
const answersForItself = (holder) => {
  for (const { surface, node } of laidOutIn(holder)) {
    const component = surface.componentsModel.get(node.componentId);
    const event = component?.type === "Button" && component.properties.action?.event;
    if (event && event.name !== DISMISS) return true;
  }
  return false;
};

/** What a reader presses to open a Modal, as the renderer draws it. */
const MODAL_TRIGGER = ".a2ui-modal-trigger";

/** The elements the keyboard reaches, unless they or what holds them are inert. */
const FOCUSABLE =
  "a[href],button:not([disabled]),input:not([disabled]),select:not([disabled]),textarea:not([disabled]),[tabindex]";

/** The elements a key presses, as a click does. */
const A_KEY_PRESSES = "a[href],button:not(:disabled),input:is([type=checkbox],[type=radio]):not(:disabled)";

/** The words `element` shows, but the message of any check that fails inside it. */
const shownWords = (element) => {
  const texts = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
  let words = "";
  for (let text = texts.nextNode(); text; text = texts.nextNode()) {
    if (!text.parentElement.closest(".a2ui-error-message")) words += text.data;
  }
  return words.trim();
};

/** The messages of the checks that fail inside `element`, one after another. */
const saidWords = (element) =>
  [...element.querySelectorAll(".a2ui-error-message")]
    .map((said) => said.textContent.trim())
    .filter((said) => said !== "")
    .join(" ");

/** Whether `trigger` holds a control a key presses, which then opens its Modal. */
const opensByAKey = (trigger) => [...trigger.querySelectorAll(A_KEY_PRESSES)].some((part) => !part.closest("[inert]"));

/**
 * The form in the bead's panel that makes `write`, where the panel offers it
 * now. A redraw can leave a form holding words the reader typed after its
 * write stops applying, with its button disabled.
 */
const offered = (holder, write) =>
  holder.closest("aside")?.querySelector(`#writes #write-${write} form:has(button:not([disabled]))`);

/** Whether a press on the surface in `holder` answers its bead. */
const answers = (holder) => !("answering" in holder.dataset) && !!offered(holder, "respond");

/**
 * Greys the inputs of the surface in `holder`, and the Buttons that answer,
 * and has them take nothing, unless a press answers its bead. The renderer
 * sets `inert` on its own elements as it draws them, so `inert` goes on what
 * each draws instead, but for the message under a Button whose check fails,
 * which a screen reader still reads out. A click passes through an inert element to the
 * Modal's trigger around it. A trigger that holds no control a key presses,
 * such as one holding a Text, a field, a greyed Button or one its check
 * disables, takes the focus itself. It is named for the words it shows and
 * described by the messages of the checks that fail inside it, since a screen
 * reader reads nothing inside a trigger that has the focus.
 */
const settle = (holder) => {
  const live = answers(holder);
  holder.toggleAttribute("data-read-only", !live);
  for (const control of holder.querySelectorAll(`${BUTTON},${INPUTS}`)) {
    const greyed = !live && (control.localName !== BUTTON || sendsAnAnswer(control));
    control.toggleAttribute("data-greyed", greyed);
    for (const part of control.children) {
      const inert = greyed && !part.matches(".a2ui-error-message");
      if (part.inert !== inert) part.inert = inert;
    }
  }
  for (const trigger of holder.querySelectorAll(MODAL_TRIGGER)) {
    const takesTheFocus = !opensByAKey(trigger);
    if (takesTheFocus) {
      const named = shownWords(trigger);
      if (trigger.ariaLabel !== named) trigger.ariaLabel = named;
      const described = saidWords(trigger) || null;
      if (trigger.ariaDescription !== described) trigger.ariaDescription = described;
    }
    if (takesTheFocus === trigger.hasAttribute("tabindex")) continue;
    if (takesTheFocus) {
      trigger.tabIndex = 0;
      trigger.role = "button";
    } else {
      trigger.removeAttribute("tabindex");
      trigger.removeAttribute("role");
      trigger.removeAttribute("aria-label");
      trigger.removeAttribute("aria-description");
    }
  }
};

/** Whether `event` is Enter or Space on a Modal's trigger that has taken the focus. */
const pressesATrigger = (event) =>
  (event.key === "Enter" || event.key === " ") &&
  !event.defaultPrevented &&
  !event.isComposing &&
  !(event.ctrlKey || event.metaKey || event.altKey) &&
  event.target instanceof Element &&
  event.target.matches(`.a2ui ${MODAL_TRIGGER}[tabindex]`);

// A Modal's trigger that has taken the focus opens the Modal as a button
// is pressed: on Enter as it goes down, and on Space as it is let go, so
// the Space let go never lands on the Modal it opened.
addEventListener("keydown", (event) => {
  if (!pressesATrigger(event)) return;
  event.preventDefault();
  if (event.key === "Enter" && !event.repeat) event.target.click();
});
addEventListener("keyup", (event) => {
  if (event.key !== " " || !pressesATrigger(event)) return;
  event.preventDefault();
  event.target.click();
});

/** The field in the bead's panel for the reader's own words, which answers the bead on its own. */
const wordsBeside = (holder) => holder.closest("aside")?.querySelector("#write-respond textarea");

/** Whether the page shows no response of its own beside the surface in `holder`, as its style has it. */
const responseLeftOut = (holder) => holder.matches("[data-drawn][data-answers-for-itself]:not([data-faulted])");

/** The words in that field, or none where the page leaves the response out. */
const wordsOffered = (holder) => (responseLeftOut(holder) ? "" : (wordsBeside(holder)?.value ?? ""));

/** Gives the bead's panel the focus where the response held it and the page now leaves it out. */
const leaveTheResponse = (holder) => {
  const panel = holder.closest("aside");
  if (responseLeftOut(holder) && panel?.querySelector("#write-respond")?.contains(document.activeElement)) {
    panel.focus({ preventScroll: true });
  }
};

/**
 * Has the response beside `holder` need words only where the surface drawn
 * in `holder` has no input to answer with, as one the renderer refused has
 * none.
 */
const settleWords = (holder) => {
  const words = wordsBeside(holder);
  if (!words) return;
  const needed = inputsIn(holder).next().done;
  if (words.required !== needed) words.required = needed;
};

/**
 * Every component `value`, a surface's resolved root or what a component
 * holds, reaches, in the order the surface lays them out, a List's once for
 * each of its rows. A tab that is not showing and a Modal that is closed are
 * reached too, a Modal's trigger before its content.
 */
const laidOutFrom = function* (value) {
  if (isComponentNode(value)) {
    yield value;
    const { trigger, content, ...others } = value.props.value;
    yield* laidOutFrom([trigger, content, ...Object.values(others)]);
  } else if (Array.isArray(value)) {
    for (const held of value) yield* laidOutFrom(held);
  } else if (value && Object.getPrototypeOf(value) === Object.prototype) {
    yield* laidOutFrom(Object.values(value));
  }
};

/** What `model` holds at `path`, or null where it holds nothing or refuses the path. */
const heldAt = (model, path) => {
  try {
    return model.get(path) ?? null;
  } catch {
    return null;
  }
};

/** Every component the surface drawn in `holder` lays out, in that order, with the surface. */
const laidOutIn = function* (holder) {
  const surface = drawnIn.get(holder.dataset.bead) === holder && processor.getSurface(holder.dataset.bead);
  const root = holder.querySelector("a2ui-surface")?.rootNode;
  if (!surface || !root) return;
  for (const node of laidOutFrom(root)) yield { surface, node };
};

/**
 * Each input of the surface drawn in `holder` that binds a path, in the
 * order the surface lays them out, with the surface and the path as the
 * input writes it.
 */
const inputsIn = function* (holder) {
  for (const { surface, node } of laidOutIn(holder)) {
    // Of the catalog's components, an input alone has a `value`.
    const bound = surface.componentsModel.get(node.componentId)?.properties.value?.["@path"];
    if (typeof bound === "string") yield { surface, node, bound };
  }
};

/** The line the convention gives an input, as the bead window writes it: its label, the path its value binds, and what the data model holds there. */
const lineOf = ({ surface, node, bound }) => {
  const segments = new DataContext(surface, node.dataPath || "/").resolvePath(bound).split("/").filter(Boolean);
  const path = segments.map((segment) => `/${segment}`).join("");
  const labelled = node.props.value.label;
  const label = (labelled instanceof ResolvedBinding ? labelled.value : labelled) ?? "";
  const said = (typeof label === "string" ? label : JSON.stringify(label)).replace(/\s+/g, " ").trim();
  const at = /[\r\n]/.test(path) ? JSON.stringify(path) : path;
  const value = JSON.stringify(heldAt(surface.dataModel, path));
  return said === "" ? `- ${at}: ${value}` : `- ${said} (${at}): ${value}`;
};

/** The most bytes an answer may give a surface's inputs, as the bead window holds them to. */
const MOST_GIVEN = 1024 * 1024;

/** The line the convention has stand in for every input's where they are too long to send. */
const TOO_LONG = "(its values are too long to send)";

/**
 * The line of each input of the surface drawn in `holder`, or the one that
 * stands in for them all. It stops once they are too long, because a surface
 * can bind one long value to thousands of inputs.
 */
const inputLines = (holder) => {
  const lines = [];
  const bytes = new TextEncoder();
  let left = MOST_GIVEN;
  for (const input of inputsIn(holder)) {
    const line = lineOf(input);
    left -= bytes.encode(line).length;
    if (left < 0) return [TOO_LONG];
    lines.push(line);
  }
  return lines;
};

// A Send and a press on a Button each post how the surface's inputs stand
// with whatever else their form posts.
addEventListener("formdata", ({ target: form, formData }) => {
  if (!formData.has(ACTION) && !form.closest("#write-respond")) return;
  const holder = form.closest("aside")?.querySelector(".a2ui[data-bead]");
  const lines = holder ? inputLines(holder) : [];
  if (lines.length > 0) formData.set(LAYOUT, lines.join("\n"));
});

/**
 * Answers the bead whose surface `action` came from, as the convention's
 * section 3 says: a dismissal where the event is `beads.dismiss`, or else a
 * response.
 */
const answer = (action) => {
  const holder = drawnIn.get(action.surfaceId);
  if (!holder || !answers(holder)) return;
  const form = offered(holder, action.name === DISMISS ? "dismiss" : "respond");
  if (!form) return;
  holder.dataset.answering = "";
  settle(holder);
  // A form of its own, which leaves the panel's form as the reader had it.
  const sending = document.createElement("form");
  sending.action = form.action;
  sending.method = "post";
  sending.hidden = true;
  for (const kept of form.querySelectorAll("input[type=hidden]")) sending.append(kept.cloneNode());
  const posted = { [WORDS]: wordsOffered(holder), [ACTION]: JSON.stringify({ version: "1.0", action }) };
  for (const [name, value] of Object.entries(posted)) {
    sending.append(Object.assign(document.createElement("input"), { type: "hidden", name, value }));
  }
  form.after(sending);
  sending.requestSubmit();
};

const forget = (bead) => {
  if (processor.getSurface(bead)) {
    processor.processMessages({ version: "1.0", deleteSurface: { surfaceId: bead } });
  }
  drawnIn.delete(bead);
};

/** The surface `stored` creates in the renderer, or why the renderer refused it. */
const created = (stored) => {
  let surface;
  const listening = processor.onSurfaceCreated((made) => {
    surface = made;
  });
  try {
    const refused = processor.processMessagesWithErrors(JSON.parse(stored));
    if (refused.length > 0) return { refused };
  } catch (thrown) {
    return { refused: [thrown] };
  } finally {
    listening.unsubscribe();
  }
  return surface ? { surface } : { refused: [] };
};

/** What the renderer said of the first thing it refused, if anything. */
const said = ([refused]) => refused?.error?.message ?? refused?.message ?? "";

/**
 * Ends the line saying the renderer refused the surface in `holder` with
 * what the renderer said of the first thing in `refused`, and leaves the
 * line as the page wrote it where the renderer said nothing.
 */
const sayWhy = (holder, refused) => {
  const words = document.getElementById(holder.dataset.refusal);
  if (!words) return;
  const { before, after, longest, cut } = words.dataset;
  const glyphs = [...said(refused)];
  if (glyphs.length === 0) return void (words.textContent = "");
  const quoted = glyphs.length <= +longest ? glyphs.join("") : glyphs.slice(0, longest - 1).join("") + cut;
  words.textContent = before + quoted + after;
};

/**
 * Settles once the surface's element and every element it draws inside
 * itself have drawn, and rejects where one of them failed to. Each element
 * draws the ones inside it as it draws itself, so the wait goes on until no
 * new element turns up.
 */
const rendered = async (shown) => {
  if (!shown.updateComplete) throw new Error("a2ui-surface is not defined");
  const waited = new Set();
  for (;;) {
    const pending = [shown, ...shown.querySelectorAll("*")].filter(
      (element) => element.updateComplete && !waited.has(element),
    );
    if (pending.length === 0) return;
    for (const element of pending) waited.add(element);
    await Promise.all(pending.map((element) => element.updateComplete));
  }
};

/**
 * The entry of `model` that `path` names, as `entryOf` gives it for every
 * spelling of the same path, or null for a path the model refuses.
 */
const entryOf = (model, path) => {
  try {
    return JSON.stringify(model.parsePath(path));
  } catch {
    return null;
  }
};

/**
 * Every entry of `surface`'s data model bound by a component that `root`,
 * the surface's resolved root, reaches, each binding read and resolved as
 * the renderer reads and writes it, under the data path its component is
 * drawn at, so that a List's rows bind under their own items. A List's
 * template names the list it repeats over, which is not a binding.
 */
const boundFrom = (root, surface) => {
  const bound = new Set();
  const bindings = (value, under) => {
    if (Array.isArray(value)) return value.forEach((item) => bindings(item, under));
    if (!value || typeof value !== "object") return;
    if (under.isDataBindingObject(value)) {
      const entry = entryOf(surface.dataModel, under.resolvePath(value["@path"] ?? value.path));
      if (entry !== null) bound.add(entry);
      return;
    }
    if ("componentId" in value) return;
    for (const held of Object.values(value)) bindings(held, under);
  };
  for (const node of laidOutFrom(root)) {
    bindings(surface.componentsModel.get(node.componentId)?.properties, new DataContext(surface, node.dataPath || "/"));
  }
  return bound;
};

/**
 * The values the reader gave in the surface `holder` draws for `bead`, by
 * data path, as they stand in the surface the renderer holds.
 */
const given = (holder, bead) => {
  const gave = givenIn.get(holder);
  const surface = processor.getSurface(bead);
  if (gave?.bead !== bead || !surface) return new Map();
  return new Map([...gave.paths].map((path) => [path, surface.dataModel.get(path)]));
};

/** The element of a drawn surface that draws the component `element` is part of. */
const drawingOf = (element) => {
  for (let at = element; at; at = at.parentElement) {
    if (at.node?.componentId) return at;
  }
  return null;
};

/** The controls `drawing` draws for its own component, without those of the components inside it. */
const controlsOf = (drawing) =>
  [drawing, ...drawing.querySelectorAll(FOCUSABLE)].filter(
    (control) => control.matches(FOCUSABLE) && drawingOf(control) === drawing,
  );

/** The kind of control `control` is, such as a text input or a button. */
const kindOf = (control) => `${control.localName}:${control.type ?? ""}`;

/**
 * The component `focused` is part of, where in the data model, and which of
 * its controls `focused` is: its kind, and the option it chooses where it
 * chooses one, or otherwise its place among the component's controls.
 */
const componentOf = (focused) => {
  const drawing = drawingOf(focused);
  return (
    drawing && {
      id: drawing.node.componentId,
      path: drawing.node.dataPath,
      kind: kindOf(focused),
      option: focused.getAttribute("value"),
      at: controlsOf(drawing).indexOf(focused),
    }
  );
};

/**
 * Gives the focus `held` describes to the same control of the same
 * component in `shown`, with the cursor where it was in a field, or to the
 * bead's panel where `shown` draws no such control. Focus the reader has
 * since put elsewhere stays where it is.
 */
const focusAgain = (held, shown, holder) => {
  if (!held || (document.activeElement && document.activeElement !== document.body)) return;
  const was = held.component;
  const same =
    was &&
    [...shown.querySelectorAll("*")].find(
      (element) => element.node?.componentId === was.id && element.node?.dataPath === was.path,
    );
  const controls = same ? controlsOf(same) : [];
  const control =
    was?.option == null
      ? controls[was?.at]
      : controls.find((choosing) => choosing.getAttribute("value") === was.option);
  if (!control || kindOf(control) !== was.kind) return holder.closest("aside")?.focus({ preventScroll: true });
  control.focus({ preventScroll: true });
  if (held.selection && control.matches("input,textarea")) {
    try {
      control.setSelectionRange(...held.selection);
    } catch {
      // A field of a kind that has no cursor, such as a number field.
    }
  }
};

const draw = (holder) => {
  const { bead, stored } = holder.dataset;
  const giving = given(holder, bead);
  const focused = holder.contains(document.activeElement) ? document.activeElement : null;
  let held = focused && {
    component: componentOf(focused),
    selection: focused.matches("input,textarea") ? [focused.selectionStart, focused.selectionEnd] : null,
  };
  const refocus = (within) => {
    focusAgain(held, within, holder);
    held = null;
  };
  drawnFrom.set(holder, stored);
  failing.delete(holder);
  forget(bead);
  holder.replaceChildren();
  delete holder.dataset.refused;
  delete holder.dataset.drawn;
  delete holder.dataset.faulted;
  sayWhy(holder, []);
  const refuse = (refused) => {
    console.warn("bdi: A2UI's renderer refused the surface of", bead, refused);
    sayWhy(holder, refused);
    failing.delete(holder);
    holder.replaceChildren();
    delete holder.dataset.drawn;
    delete holder.dataset.faulted;
    holder.dataset.refused = "";
    forget(bead);
    refocus(holder);
  };
  const { surface, refused } = created(stored);
  if (refused) {
    givenIn.delete(holder);
    if (giving.size > 0) holder.dataset.dropped = "";
    return refuse(refused);
  }
  const shown = document.createElement("a2ui-surface");
  const stillShown = () => drawnFrom.get(holder) === stored && shown.isConnected;
  const write = surface.dataModel.set;
  const gave = new Set();
  givenIn.set(holder, { bead, paths: gave });
  // Every input writes the reader's change into the data model, which works
  // out at once whatever reads what changed.
  let changing = false;
  let changed = false;
  surface.dataModel.set = function (...written) {
    if (!("drawn" in holder.dataset || "faulted" in holder.dataset)) return write.apply(this, written);
    gave.add(written[0]);
    delete holder.dataset.dropped;
    changing = true;
    try {
      return write.apply(this, written);
    } finally {
      changing = false;
      changed = true;
    }
  };
  const failed = (failure) => {
    if (!stillShown()) return;
    if (!changed) return refuse([failure]);
    console.warn("bdi: A2UI's renderer could not draw part of the surface of", bead, failure);
    holder.dataset.faulted = "";
    refocus(shown);
  };
  // The renderer reports here what it could not work out as it draws, such
  // as a function's words, and draws nothing in their place. It works out a
  // Button's action as the Button handles its click and reports a failure
  // there the same way, but that failure belongs to the press, not to the
  // drawing. What the press then opens, such as a Modal, draws once the
  // click has left the Button.
  let pressing = false;
  shown.addEventListener(
    "click",
    (event) => {
      const button = event.composedPath().find((on) => on.localName === "a2ui-basic-button");
      if (!button) return;
      pressing = true;
      const pressed = () => {
        pressing = false;
        button.removeEventListener("click", pressed);
      };
      button.addEventListener("click", pressed);
      setTimeout(pressed);
    },
    { capture: true },
  );
  surface.onError.subscribe((error) => {
    if (error.code !== "INVALID_ACTION" && !pressing && !changing) failed(error);
  });
  shown.surface = surface;
  holder.append(shown);
  // The surface's element resolves its components as it is attached, before
  // it draws, which is when the values the reader gave go in.
  const bound = boundFrom(shown.rootNode, surface);
  changing = true;
  for (const [path, value] of giving) {
    if (!bound.has(entryOf(surface.dataModel, path)) || value === undefined) continue;
    try {
      write.call(surface.dataModel, path, value);
      gave.add(path);
    } catch {
      // The new surface's data model holds something else on the way to the path.
    }
  }
  changing = false;
  if (gave.size < giving.size) holder.dataset.dropped = "";
  changed = gave.size > 0;
  drawnIn.set(bead, holder);
  failing.set(holder, failed);
  rendered(shown).then(() => {
    if (!stillShown()) return;
    holder.dataset.drawn = "";
    leaveTheResponse(holder);
    refocus(shown);
  }, failed);
};

const sweep = () => {
  for (const [bead, holder] of drawnIn) {
    if (!holder.isConnected) forget(bead);
  }
  for (const holder of document.querySelectorAll(".a2ui[data-stored]")) {
    if (drawnFrom.get(holder) !== holder.dataset.stored) draw(holder);
    settleWords(holder);
    holder.toggleAttribute("data-answers-for-itself", answersForItself(holder));
    leaveTheResponse(holder);
  }
  for (const holder of drawnIn.values()) settle(holder);
};

new MutationObserver(sweep).observe(document.body, {
  subtree: true,
  childList: true,
  attributes: true,
  attributeFilter: ["data-stored", "disabled", "required"],
});
sweep();
