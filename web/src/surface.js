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
// A Button's event goes nowhere: the processor is given no handler for one.

import "@a2ui/lit";
import { MessageProcessor } from "@a2ui/web_core";
import { basicCatalog, setMarkdownRenderer } from "@a2ui/web_core/catalogs/basic/v1";
import { renderMarkdown } from "@a2ui/markdown-it";

setMarkdownRenderer(renderMarkdown);

// The renderer holds a surface's components to their graph only when given
// a validation config. This one refuses a missing root or a child no
// component answers to, as the convention does, and draws a surface holding
// a component nothing names, as the bead window does.
const processor = new MessageProcessor([basicCatalog], undefined, {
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
};

new MutationObserver(sweep).observe(document.body, {
  subtree: true,
  childList: true,
  attributes: true,
  attributeFilter: ["data-stored"],
});
sweep();
