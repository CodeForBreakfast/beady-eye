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
// refuses the surface or fails to draw it, even in a tab or a Modal the
// reader opens later, the element is marked `data-refused` in place of
// `data-drawn`, and the page shows its description whole under a line
// saying so.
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

/** What watches each element for a part of its surface failing to draw. */
const watching = new WeakMap();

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
  return surface ? { surface } : { refused: ["no surface was created"] };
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
 * Calls `failed` with why, where an element the renderer adds to `holder`,
 * such as a tab's content as the reader opens the tab, fails to draw.
 */
const watchForFailures = (holder, failed) => {
  const watcher = new MutationObserver((records) => {
    for (const record of records) {
      for (const added of record.addedNodes) {
        if (added.nodeType !== Node.ELEMENT_NODE) continue;
        for (const element of [added, ...added.querySelectorAll("*")]) {
          element.updateComplete?.catch(failed);
        }
      }
    }
  });
  watcher.observe(holder, { childList: true, subtree: true });
  watching.set(holder, watcher);
};

const draw = (holder) => {
  const { bead, stored } = holder.dataset;
  drawnFrom.set(holder, stored);
  watching.get(holder)?.disconnect();
  forget(bead);
  holder.replaceChildren();
  delete holder.dataset.refused;
  delete holder.dataset.drawn;
  const refuse = (refused) => {
    console.warn("bdi: A2UI's renderer refused the surface of", bead, refused);
    watching.get(holder)?.disconnect();
    holder.replaceChildren();
    delete holder.dataset.drawn;
    holder.dataset.refused = "";
    forget(bead);
  };
  const { surface, refused } = created(stored);
  if (refused) return refuse(refused);
  const shown = document.createElement("a2ui-surface");
  shown.surface = surface;
  holder.append(shown);
  drawnIn.set(bead, holder);
  const stillShown = () => drawnFrom.get(holder) === stored && shown.isConnected;
  watchForFailures(holder, (failed) => {
    if (stillShown()) refuse([failed]);
  });
  rendered(shown).then(
    () => {
      if (stillShown()) holder.dataset.drawn = "";
    },
    (failed) => {
      if (stillShown()) refuse([failed]);
    },
  );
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
