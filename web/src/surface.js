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
// A Button answers the bead only while the bead's panel offers its response,
// which it does under `--writes` on an open bead labelled `human`. A press
// then posts the convention's answer through the panel's own form for the
// response, or for the dismissal where the event is `beads.dismiss`, and the
// surface takes no second press. Everywhere else the surface's inputs, and
// its Buttons whose action is an event, are greyed and take nothing. A
// Button that calls a local function, such as `openUrl`, stays live, and a
// Tab or a Modal opens as ever, by mouse or keyboard. Where a Modal's trigger
// then holds nothing the keyboard can reach, such as a greyed Button, the
// trigger itself takes the focus, and Enter or Space opens the Modal.

import "@a2ui/lit";
import { MessageProcessor } from "@a2ui/web_core";
import { basicCatalog, setMarkdownRenderer } from "@a2ui/web_core/catalogs/basic/v1";
import { renderMarkdown } from "@a2ui/markdown-it";

setMarkdownRenderer(renderMarkdown);

// The renderer holds a surface's components to their graph only when given
// a validation config. This one refuses a missing root or a child no
// component answers to, as the convention does, and draws a surface holding
// a component nothing names, as the bead window does.
const processor = new MessageProcessor([basicCatalog], (action) => answer(action), {
  validationConfig: { allowOrphanComponents: true },
});

/** The stored surface each element was last drawn from. */
const drawnFrom = new WeakMap();

/** The element each surface the renderer holds is drawn in, by its id. */
const drawnIn = new Map();

/** What each element does when a part of its surface fails to draw. */
const failing = new WeakMap();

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

/** The field a write's form posts its words in, as bdi's server reads it. */
const WORDS = "text";

/** The element that draws a Button. */
const BUTTON = "a2ui-basic-button";

/** The elements that draw an input. */
const INPUTS = "a2ui-basic-textfield,a2ui-checkbox,a2ui-slider,a2ui-datetimeinput,a2ui-choicepicker";

/** Whether a press on `button` answers the bead, rather than run a local function. */
const sendsAnAnswer = (button) => "event" in (button.node?.context.componentModel.properties.action ?? {});

/** What a reader presses to open a Modal, as the renderer draws it. */
const MODAL_TRIGGER = ".a2ui-modal-trigger";

/** The elements the keyboard reaches, unless they or what holds them are inert. */
const FOCUSABLE =
  "a[href],button:not([disabled]),input:not([disabled]),select:not([disabled]),textarea:not([disabled]),[tabindex]";

/** Whether the keyboard reaches anything inside `trigger`. */
const reachable = (trigger) => [...trigger.querySelectorAll(FOCUSABLE)].some((part) => !part.closest("[inert]"));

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
 * each draws instead. A click passes through an inert element to the
 * Modal's trigger around it, and a trigger the keyboard then cannot reach
 * into takes the focus itself.
 */
const settle = (holder) => {
  const live = answers(holder);
  holder.toggleAttribute("data-read-only", !live);
  for (const control of holder.querySelectorAll(`${BUTTON},${INPUTS}`)) {
    const greyed = !live && (control.localName !== BUTTON || sendsAnAnswer(control));
    control.toggleAttribute("data-greyed", greyed);
    for (const part of control.children) {
      if (part.inert !== greyed) part.inert = greyed;
    }
  }
  for (const trigger of holder.querySelectorAll(MODAL_TRIGGER)) {
    const takesTheFocus = !live && !reachable(trigger);
    if (takesTheFocus) {
      const named = trigger.textContent.trim();
      if (trigger.ariaLabel !== named) trigger.ariaLabel = named;
    }
    if (takesTheFocus === trigger.hasAttribute("tabindex")) continue;
    if (takesTheFocus) {
      trigger.tabIndex = 0;
      trigger.role = "button";
    } else {
      trigger.removeAttribute("tabindex");
      trigger.removeAttribute("role");
      trigger.removeAttribute("aria-label");
    }
  }
};

// A Modal's trigger that has taken the focus opens the Modal on Enter or
// Space, as a button does.
addEventListener("keydown", (event) => {
  const trigger = event.target;
  if (!(trigger instanceof Element) || !trigger.matches(`.a2ui ${MODAL_TRIGGER}[tabindex]`)) return;
  if (event.key !== "Enter" && event.key !== " ") return;
  event.preventDefault();
  trigger.click();
});

/**
 * Answers the bead whose surface `action` came from, as the convention's
 * section 3 says: a dismissal with the action's `userMessage` as its reason,
 * or a response whose first line is the `userMessage`, or the event's name
 * where there is none, and whose second is A2UI's own action message.
 */
const answer = (action) => {
  const holder = drawnIn.get(action.surfaceId);
  if (!holder || !answers(holder)) return;
  const dismissing = action.name === DISMISS;
  const form = offered(holder, dismissing ? "dismiss" : "respond");
  if (!form) return;
  const words = dismissing
    ? (action.userMessage ?? "")
    : `${action.userMessage?.trim() ? action.userMessage : action.name}\na2ui-action: ${JSON.stringify({ version: "1.0", action })}`;
  holder.dataset.answering = "";
  settle(holder);
  // A form of its own, which leaves the panel's form as the reader had it.
  const sending = document.createElement("form");
  sending.action = form.action;
  sending.method = "post";
  sending.hidden = true;
  for (const kept of form.querySelectorAll("input[type=hidden]")) sending.append(kept.cloneNode());
  const given = document.createElement("input");
  given.type = "hidden";
  given.name = WORDS;
  given.value = words;
  sending.append(given);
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

const draw = (holder) => {
  const { bead, stored } = holder.dataset;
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
  };
  const { surface, refused } = created(stored);
  if (refused) return refuse(refused);
  const shown = document.createElement("a2ui-surface");
  const stillShown = () => drawnFrom.get(holder) === stored && shown.isConnected;
  // Every input writes the reader's change into the data model, which works
  // out at once whatever reads what changed.
  let changing = false;
  let changed = false;
  const write = surface.dataModel.set;
  surface.dataModel.set = function (...written) {
    if (!("drawn" in holder.dataset)) return write.apply(this, written);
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
  drawnIn.set(bead, holder);
  failing.set(holder, failed);
  rendered(shown).then(() => {
    if (stillShown()) holder.dataset.drawn = "";
  }, failed);
};

const sweep = () => {
  for (const [bead, holder] of drawnIn) {
    if (!holder.isConnected) forget(bead);
  }
  for (const holder of document.querySelectorAll(".a2ui[data-stored]")) {
    if (drawnFrom.get(holder) !== holder.dataset.stored) draw(holder);
  }
  for (const holder of drawnIn.values()) settle(holder);
};

new MutationObserver(sweep).observe(document.body, {
  subtree: true,
  childList: true,
  attributes: true,
  attributeFilter: ["data-stored"],
});
sweep();
