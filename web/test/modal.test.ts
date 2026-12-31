import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { ReactNode } from "react";
import { FakeElement, FakeEvent, installFakeDom } from "./helpers/fakeDom";

// why: React looks at the document once, as it loads, so the test document has to be in place first
const win = installFakeDom();
const doc = win.document;

/**
 * Stands in for the browser's MutationObserver. A browser tells an observer about a change to the page a moment
 * after it happened; here a test says when that moment is, with `fire`.
 */
class ManualObserver {
  static readonly live = new Set<ManualObserver>();
  target: unknown = null;
  options: Record<string, unknown> | null = null;
  private readonly callback: () => void;

  constructor(callback: () => void) {
    this.callback = callback;
  }

  observe(target: unknown, options: Record<string, unknown>): void {
    this.target = target;
    this.options = options;
    ManualObserver.live.add(this);
  }

  disconnect(): void {
    ManualObserver.live.delete(this);
  }

  takeRecords(): unknown[] {
    return [];
  }

  static fire(): void {
    for (const observer of Array.from(ManualObserver.live)) {
      observer.callback();
    }
  }
}
Object.defineProperty(globalThis, "MutationObserver", {
  value: ManualObserver,
  configurable: true,
  writable: true,
});

const { StrictMode, act, createElement: h, useEffect, useState } = await import("react");
const { createRoot } = await import("react-dom/client");
const { Modal, isModalOpen, tabbableElements, useModalDialog } = await import("../src/components/Modal");

type Drawn = ReturnType<typeof h>;

// why: a dialog left mounted by a failed test would stay the newest open dialog for every test after it
const mounted: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
});

async function mountLive(
  element: Drawn,
): Promise<{ readonly host: FakeElement; readonly redraw: (next: Drawn) => Promise<void> }> {
  const host = doc.body.appendChild(doc.createElement("div"));
  const root = createRoot(host as unknown as Element);
  await act(async () => {
    root.render(element);
  });
  mounted.push(async () => {
    await act(async () => {
      root.unmount();
    });
    host.remove();
  });
  return {
    host,
    redraw: async (next) => {
      await act(async () => {
        root.render(next);
      });
    },
  };
}

interface SecondDialog {
  readonly open: boolean;
  readonly body?: ReactNode;
  readonly onClose?: () => void;
}

interface PageProps {
  readonly open: boolean;
  /** What the first dialog holds. */
  readonly body?: ReactNode;
  readonly closeDisabled?: boolean;
  readonly scrollKey?: string;
  readonly onClose?: () => void;
  /** False takes the button that opens the dialog off the page. */
  readonly opener?: boolean;
  /** True draws the first dialog only while it is open, as a page does that mounts a dialog on demand. */
  readonly mountOnDemand?: boolean;
  /** A second dialog, drawn at the top of the page, over the part that holds the first. */
  readonly second?: SecondDialog;
  /** A panel that calls itself a dialog and is drawn by its own code, not through `Modal`. */
  readonly panel?: boolean;
  /** A part of the page that something else had already switched off. */
  readonly asleep?: boolean;
}

const nothing = () => undefined;

/** A page with a rail, a toolbar, a text box, and up to two dialogs, laid out as Settings lays its own out. */
function Page({
  open,
  body,
  closeDisabled,
  scrollKey,
  onClose = nothing,
  opener = true,
  mountOnDemand = false,
  second,
  panel = false,
  asleep = false,
}: PageProps) {
  const first = h(Modal, {
    open,
    title: "First",
    onClose,
    children: body,
    ...(closeDisabled === undefined ? {} : { closeDisabled }),
    ...(scrollKey === undefined ? {} : { scrollKey }),
  });
  return h(
    "div",
    { id: "app" },
    h("nav", { id: "rail" }, h("button", { id: "rail-button", type: "button" }, "Rail")),
    asleep ? h("aside", { id: "asleep", inert: true }, h("button", { type: "button" }, "Asleep")) : null,
    h(
      "main",
      { id: "page" },
      h(
        "div",
        { id: "toolbar" },
        opener ? h("button", { id: "opener", type: "button" }, "Open") : null,
        h("button", { id: "neighbour", type: "button" }, "Neighbour"),
      ),
      h("input", { id: "composer" }),
      mountOnDemand && !open ? null : first,
    ),
    panel
      ? h(
          "div",
          { id: "panel", role: "dialog" },
          h("button", { id: "panel-first", type: "button" }, "In the panel"),
          h("button", { id: "panel-last", type: "button" }, "Also in the panel"),
        )
      : null,
    second
      ? h(Modal, {
          open: second.open,
          title: "Second",
          onClose: second.onClose ?? nothing,
          children: second.body,
        })
      : null,
  );
}

const THREE_CONTROLS = [
  h("input", { key: "a", id: "name" }),
  h("button", { key: "b", id: "middle", type: "button" }, "Middle"),
  h("button", { key: "c", id: "last", type: "button" }, "Last"),
];

function byId(id: string): FakeElement {
  const el = doc.getElementById(id);
  assert.ok(el, `#${id} is on the page`);
  return el;
}

function dialogNamed(label: string): FakeElement {
  const el = doc.querySelector(`[aria-label="${label}"]`);
  assert.ok(el, `the dialog "${label}" is on the page`);
  return el;
}

function closeButton(dialog: FakeElement): FakeElement {
  // why: the test document reads a selector word by word, so a label of two words is looked up by hand
  const el = dialog.querySelectorAll("button").find((b) => b.getAttribute("aria-label") === "Close modal");
  assert.ok(el, "the dialog has a close button");
  return el;
}

// why: a page element is never handed to assert.equal: a failed check would print the whole page with it

/** A few words that name an element, for a failed check to print. */
function nameOf(el: FakeElement | null): string {
  if (!el) {
    return "nothing";
  }
  const id = el.getAttribute("id");
  if (id) {
    return `#${id}`;
  }
  const label = el.getAttribute("aria-label");
  return label ? `<${el.localName} "${label}">` : `<${el.localName}>`;
}

function assertKeyboardOn(el: FakeElement, message?: string): void {
  assert.equal(nameOf(doc.activeElement), nameOf(el), message);
  assert.ok(doc.activeElement === el, message ?? "the keyboard is on that very element");
}

function assertKeyboardInside(dialog: FakeElement, message: string): void {
  const active = doc.activeElement;
  assert.ok(active !== null && dialog.contains(active), `${message} (the keyboard is on ${nameOf(active)})`);
}

async function focus(el: FakeElement): Promise<void> {
  await act(async () => {
    el.focus();
  });
}

/** Presses a key where the keyboard is. The page hears it the way it hears a real key. */
async function pressKey(key: string, init: Readonly<Record<string, unknown>> = {}): Promise<FakeEvent> {
  const ev = new FakeEvent("keydown", { key, ...init });
  await act(async () => {
    (doc.activeElement ?? doc.body).dispatchEvent(ev);
  });
  return ev;
}

const NATIVE_STOPS = "a, button, input, select, textarea, summary, [tabindex]";

/** The controls a browser stops at as Tab walks the whole page. An older browser does not know `inert`. */
function nativeStops(knowsInert: boolean): FakeElement[] {
  return doc.body.querySelectorAll(NATIVE_STOPS).filter((el) => {
    if (el.disabled || el.closest("fieldset[disabled]")) {
      return false;
    }
    if (el.localName === "a" && !el.hasAttribute("href")) {
      return false;
    }
    const tabIndex = el.getAttribute("tabindex");
    if (tabIndex !== null && Number.parseInt(tabIndex, 10) < 0) {
      return false;
    }
    return !(knowsInert && el.closest("[inert]"));
  });
}

/**
 * Presses Tab the way a browser handles it: the page hears the key first, and unless the page used the key the
 * keyboard moves to the next control of the whole page. Past the last one it leaves the page for the browser's
 * own toolbar, which is "nothing" here.
 */
async function pressTab(opts: { readonly shift?: boolean; readonly knowsInert?: boolean } = {}): Promise<void> {
  const backwards = opts.shift === true;
  const from = doc.activeElement;
  const ev = await pressKey("Tab", { shiftKey: backwards });
  if (ev.defaultPrevented) {
    return;
  }
  const stops = nativeStops(opts.knowsInert !== false);
  const order = doc.body.querySelectorAll("*");
  let next: FakeElement | undefined;
  if (from === null) {
    next = backwards ? stops[stops.length - 1] : stops[0];
  } else {
    const at = order.indexOf(from);
    const before = stops.filter((stop) => order.indexOf(stop) < at);
    next = backwards ? before[before.length - 1] : stops.find((stop) => order.indexOf(stop) > at);
  }
  await act(async () => {
    if (next) {
      next.focus();
    } else {
      doc.activeElement?.blur();
    }
  });
}

/** Opens the first dialog from its button, as a person does: the button has the keyboard when the dialog appears. */
async function openFromButton(props: Omit<PageProps, "open">) {
  const page = await mountLive(h(Page, { ...props, open: false }));
  await focus(byId("opener"));
  await page.redraw(h(Page, { ...props, open: true }));
  return {
    ...page,
    dialog: dialogNamed("First"),
    draw: (next: PageProps) => page.redraw(h(Page, next)),
  };
}

describe("where the keyboard goes when a dialog opens", () => {
  it("goes to the first control of the body, not to the close button in the header", async () => {
    const run = await openFromButton({ body: THREE_CONTROLS });
    assertKeyboardOn(byId("name"));
    assert.ok(run.dialog.contains(closeButton(run.dialog)), "the close button comes first on the page");
  });

  it("stays on a control that asked for it", async () => {
    await openFromButton({
      body: [
        h("button", { key: "a", id: "back", type: "button" }, "Back"),
        h("input", { key: "b", id: "wanted", autoFocus: true }),
      ],
    });
    assertKeyboardOn(byId("wanted"));
  });

  it("skips a control that is switched off", async () => {
    await openFromButton({
      body: [
        h("button", { key: "a", id: "off", type: "button", disabled: true }, "Off"),
        h("button", { key: "b", id: "on", type: "button" }, "On"),
      ],
    });
    assertKeyboardOn(byId("on"));
  });

  it("goes to the dialog itself when the body has nothing to stop at", async () => {
    const run = await openFromButton({ body: "Nothing to press here." });
    assertKeyboardOn(run.dialog);
    assert.equal(run.dialog.getAttribute("tabindex"), "-1", "the dialog takes the keyboard only from a script");
  });

  it("ends up inside the dialog when React runs each effect twice", async () => {
    const drawn = (open: boolean) =>
      h(StrictMode, null, h(Page, { open, mountOnDemand: true, body: THREE_CONTROLS }));
    const page = await mountLive(drawn(false));
    await focus(byId("opener"));
    await page.redraw(drawn(true));
    assertKeyboardOn(byId("name"));
    assert.equal(isModalOpen(), true);
    await page.redraw(drawn(false));
    assertKeyboardOn(byId("opener"));
    assert.equal(isModalOpen(), false);
  });
});

describe("Tab inside a dialog", () => {
  it("goes from the last control to the first", async () => {
    const run = await openFromButton({ body: THREE_CONTROLS });
    await focus(byId("last"));
    await pressTab();
    assertKeyboardOn(closeButton(run.dialog), "the close button is the first control of the dialog");
  });

  it("goes from the first control to the last with Shift held", async () => {
    const run = await openFromButton({ body: THREE_CONTROLS });
    await focus(closeButton(run.dialog));
    await pressTab({ shift: true });
    assertKeyboardOn(byId("last"));
  });

  it("moves between the controls in between as the browser always does", async () => {
    await openFromButton({ body: THREE_CONTROLS });
    const ev = await pressKey("Tab");
    assert.equal(ev.defaultPrevented, false, "the key is left to the browser");
  });

  for (const knowsInert of [true, false]) {
    const browser = knowsInert ? "a browser that knows inert" : "a browser that does not know inert";

    it(`never leaves the dialog in thirty presses, in ${browser}`, async () => {
      const run = await openFromButton({ body: THREE_CONTROLS });
      const seen = new Set<string>();
      for (let i = 0; i < 30; i += 1) {
        await pressTab({ knowsInert });
        assertKeyboardInside(run.dialog, `press ${i + 1} of Tab stays in the dialog`);
        seen.add(nameOf(doc.activeElement));
      }
      assert.deepEqual(
        Array.from(seen).sort(),
        ["#last", "#middle", "#name", '<button "Close modal">'],
        "every control of the dialog is reached",
      );
    });

    it(`never leaves the dialog in thirty presses with Shift held, in ${browser}`, async () => {
      const run = await openFromButton({ body: THREE_CONTROLS });
      const seen = new Set<string>();
      for (let i = 0; i < 30; i += 1) {
        await pressTab({ shift: true, knowsInert });
        assertKeyboardInside(run.dialog, `press ${i + 1} of Shift+Tab stays in the dialog`);
        seen.add(nameOf(doc.activeElement));
      }
      assert.equal(seen.size, 4, "every control of the dialog is reached");
    });
  }

  it("walks on from the dialog itself without leaving it", async () => {
    const run = await openFromButton({ body: THREE_CONTROLS });
    await focus(run.dialog);
    await pressTab({ knowsInert: false });
    assertKeyboardOn(closeButton(run.dialog), "forward from the dialog is its first control");
    await focus(run.dialog);
    await pressTab({ shift: true, knowsInert: false });
    assertKeyboardOn(byId("last"), "backward from the dialog is its last control");
  });

  it("walks on from a part that only a script can focus", async () => {
    const run = await openFromButton({
      body: [
        ...THREE_CONTROLS,
        h("div", { key: "status", id: "status", tabIndex: -1 }, "Saved."),
      ],
    });
    await focus(byId("status"));
    await pressTab({ knowsInert: false });
    assertKeyboardOn(closeButton(run.dialog), "nothing comes after it, so Tab starts over");
    await focus(byId("status"));
    await pressTab({ shift: true, knowsInert: false });
    assertKeyboardOn(byId("last"), "the control before it");
  });

  it("holds the keyboard on the dialog when it has no control at all", async () => {
    const page = await mountLive(
      h(DialogOfOnesOwn, { open: true, onClose: nothing, empty: true }),
    );
    const dialog = dialogNamed("Custom");
    assertKeyboardOn(dialog);
    await pressTab({ knowsInert: false });
    assertKeyboardOn(dialog);
    await pressTab({ shift: true, knowsInert: false });
    assertKeyboardOn(dialog);
    assert.ok(page.host.contains(dialog));
  });

  it("brings the keyboard back when something puts it on the page behind", async () => {
    await openFromButton({ body: THREE_CONTROLS });
    await focus(byId("middle"));
    await focus(byId("composer"));
    assertKeyboardOn(byId("middle"), "back on the control that had it");
  });

  it("comes into the dialog from the page behind, at the end Tab was heading for", async () => {
    const run = await openFromButton({ body: THREE_CONTROLS });
    // a click on the page body takes the keyboard off every control
    await act(async () => {
      doc.activeElement?.blur();
    });
    await pressTab({ knowsInert: false });
    assertKeyboardOn(closeButton(run.dialog));
    await act(async () => {
      doc.activeElement?.blur();
    });
    await pressTab({ shift: true, knowsInert: false });
    assertKeyboardOn(byId("last"));
  });
});

describe("where the keyboard goes when a dialog closes", () => {
  it("goes back to the control that opened it", async () => {
    const run = await openFromButton({ body: THREE_CONTROLS });
    await focus(byId("last"));
    await run.draw({ open: false, body: THREE_CONTROLS });
    assertKeyboardOn(byId("opener"));
  });

  it("goes back to it when the page takes the whole dialog away", async () => {
    const run = await openFromButton({ body: THREE_CONTROLS, mountOnDemand: true });
    await run.draw({ open: false, mountOnDemand: true });
    assertKeyboardOn(byId("opener"));
  });

  it("goes to the nearest control still on the page when the opener is gone, never to the page body", async () => {
    const run = await openFromButton({ body: THREE_CONTROLS });
    await run.draw({ open: true, body: THREE_CONTROLS, opener: false });
    assertKeyboardOn(byId("name"), "the dialog keeps the keyboard while it is open");
    await run.draw({ open: false, opener: false });
    assertKeyboardOn(byId("neighbour"), "the control that stands where the opener stood");
  });

  it("goes past an opener that has been switched off", async () => {
    const page = await mountLive(h(SwitchedOffOpener, { open: false, off: false }));
    await focus(byId("opener"));
    await page.redraw(h(SwitchedOffOpener, { open: true, off: true }));
    await page.redraw(h(SwitchedOffOpener, { open: false, off: true }));
    assertKeyboardOn(byId("neighbour"));
  });

  it("leaves the keyboard where the page put it on purpose", async () => {
    const page = await mountLive(h(MovesOnClose, { open: false }));
    await focus(byId("opener"));
    await page.redraw(h(MovesOnClose, { open: true }));
    await page.redraw(h(MovesOnClose, { open: false }));
    assertKeyboardOn(byId("composer"));
  });
});

/** A page whose opener is disabled while its dialog is busy. */
function SwitchedOffOpener({ open, off }: { readonly open: boolean; readonly off: boolean }) {
  return h(
    "div",
    { id: "app" },
    h(
      "div",
      { id: "toolbar" },
      h("button", { id: "opener", type: "button", disabled: off }, "Open"),
      h("button", { id: "neighbour", type: "button" }, "Neighbour"),
    ),
    h(Modal, { open, title: "First", onClose: nothing, children: THREE_CONTROLS }),
  );
}

/** A page that sends the keyboard to its text box whenever its dialog has closed. */
function MovesOnClose({ open }: { readonly open: boolean }) {
  useEffect(() => {
    if (!open) {
      document.getElementById("composer")?.focus();
    }
  }, [open]);
  return h(
    "div",
    { id: "app" },
    h("button", { id: "opener", type: "button" }, "Open"),
    h("input", { id: "composer" }),
    h(Modal, { open, title: "First", onClose: nothing, children: THREE_CONTROLS }),
  );
}

/** A dialog that brings its own markup and takes only the keyboard manners, as the Captain dialogs do. */
function DialogOfOnesOwn({
  open,
  onClose,
  empty = false,
}: {
  readonly open: boolean;
  readonly onClose: () => void;
  readonly empty?: boolean;
}) {
  const ref = useModalDialog<HTMLFormElement>({ open, onClose });
  if (!open) {
    return null;
  }
  return h(
    "div",
    { className: "modal-backdrop" },
    h(
      "form",
      { ref, role: "dialog", "aria-label": "Custom", tabIndex: -1 },
      empty ? "Nothing to press here." : h("button", { id: "custom-close", type: "button" }, "Close"),
      empty ? null : h("input", { id: "custom-name" }),
    ),
  );
}

describe("Escape in a dialog", () => {
  it("closes the dialog, and marks the key as used so the page behind stays open", async () => {
    let closed = 0;
    await openFromButton({ body: THREE_CONTROLS, onClose: () => (closed += 1) });
    const ev = await pressKey("Escape");
    assert.equal(closed, 1);
    assert.equal(ev.defaultPrevented, true);
  });

  it("is left alone when something inside the dialog used it first", async () => {
    let closed = 0;
    let cancelled = 0;
    await openFromButton({
      onClose: () => (closed += 1),
      body: h(
        "div",
        {
          role: "alertdialog",
          "aria-label": "Destroy VM",
          onKeyDown: (e: { key: string; preventDefault: () => void }) => {
            if (e.key === "Escape") {
              e.preventDefault();
              cancelled += 1;
            }
          },
        },
        h("button", { id: "cancel", type: "button", autoFocus: true }, "Cancel"),
      ),
    });
    assertKeyboardOn(byId("cancel"));
    await pressKey("Escape");
    assert.equal(cancelled, 1, "the confirmation heard the key");
    assert.equal(closed, 0, "the dialog stays open");
  });

  it("is left alone when something inside stopped the key on its way up", async () => {
    let closed = 0;
    await openFromButton({
      onClose: () => (closed += 1),
      body: h(
        "div",
        {
          onKeyDown: (e: { stopPropagation: () => void }) => e.stopPropagation(),
        },
        h("button", { id: "cancel", type: "button", autoFocus: true }, "Cancel"),
      ),
    });
    await pressKey("Escape");
    assert.equal(closed, 0);
  });

  it("closes a dialog that brings its own markup", async () => {
    let closed = 0;
    await mountLive(h(DialogOfOnesOwn, { open: true, onClose: () => (closed += 1) }));
    assertKeyboardOn(byId("custom-close"), "with no body marked, the first control of the dialog");
    await pressKey("Escape");
    assert.equal(closed, 1);
  });
});

describe("a dialog that must stay open", () => {
  it("disables its close button and ignores Escape and the backdrop", async () => {
    let closed = 0;
    const onClose = () => (closed += 1);
    const run = await openFromButton({ body: THREE_CONTROLS, closeDisabled: true, onClose });
    const close = closeButton(run.dialog);
    assert.equal(close.disabled, true);
    assert.equal(close.getAttribute("title"), "Wait for this to finish");
    // why: a screen reader may hold back what is inside a busy element, and the line that explains the wait is inside
    assert.equal(run.dialog.getAttribute("aria-busy"), null);

    const key = await pressKey("Escape");
    assert.equal(closed, 0, "Escape does not close it");
    assert.equal(key.defaultPrevented, true, "and the page behind does not take the key for itself");

    const backdrop = run.dialog.parentElement;
    assert.ok(backdrop);
    const down = new FakeEvent("mousedown", { button: 0 });
    await act(async () => {
      backdrop.dispatchEvent(down);
    });
    assert.equal(closed, 0, "a press on the backdrop does not close it");
    assert.equal(down.defaultPrevented, true, "and does not take the keyboard off the dialog");

    await run.draw({ open: true, body: THREE_CONTROLS, closeDisabled: false, onClose });
    assert.equal(closeButton(run.dialog).disabled, false);
    assert.equal(closeButton(run.dialog).getAttribute("title"), null);
    await act(async () => {
      backdrop.dispatchEvent(new FakeEvent("mousedown", { button: 0 }));
    });
    assert.equal(closed, 1, "once it may close, the backdrop closes it");
  });

  it("is not closed by a press inside the dialog", async () => {
    let closed = 0;
    const run = await openFromButton({ body: THREE_CONTROLS, onClose: () => (closed += 1) });
    await act(async () => {
      run.dialog.dispatchEvent(new FakeEvent("mousedown", { button: 0 }));
    });
    assert.equal(closed, 0);
  });
});

describe("two dialogs, one over the other", () => {
  const SECOND_BODY = [
    h("input", { key: "a", id: "token" }),
    h("button", { key: "b", id: "connect", type: "button" }, "Connect"),
  ];

  async function openBoth(closedFirst: () => void, closedSecond: () => void) {
    const run = await openFromButton({ body: THREE_CONTROLS, onClose: closedFirst });
    await focus(byId("middle"));
    const both: PageProps = {
      open: true,
      body: THREE_CONTROLS,
      onClose: closedFirst,
      second: { open: true, body: SECOND_BODY, onClose: closedSecond },
    };
    await run.draw(both);
    return { ...run, both, second: dialogNamed("Second") };
  }

  it("gives Escape to the newest one only", async () => {
    let first = 0;
    let second = 0;
    const run = await openBoth(
      () => (first += 1),
      () => (second += 1),
    );
    assertKeyboardOn(byId("token"), "the newest dialog takes the keyboard");
    await pressKey("Escape");
    assert.equal(second, 1);
    assert.equal(first, 0, "the dialog underneath stays open");

    await run.draw({ ...run.both, second: { open: false } });
    assertKeyboardOn(byId("middle"), "the keyboard is back on the control that opened the second dialog");
    await pressKey("Escape");
    assert.equal(first, 1, "now the first dialog is the newest");
  });

  it("keeps Tab inside the newest one", async () => {
    const run = await openBoth(nothing, nothing);
    for (let i = 0; i < 30; i += 1) {
      await pressTab({ knowsInert: false });
      assertKeyboardInside(run.second, `press ${i + 1} of Tab stays in the newest dialog`);
    }
    for (let i = 0; i < 30; i += 1) {
      await pressTab({ shift: true, knowsInert: false });
      assertKeyboardInside(run.second, `press ${i + 1} of Shift+Tab stays in the newest dialog`);
    }
  });

  it("treats the one underneath as background", async () => {
    const run = await openBoth(nothing, nothing);
    assert.equal(byId("page").hasAttribute("inert"), true, "the part of the page that holds it is switched off");
    await focus(byId("name"));
    assertKeyboardInside(run.second, "a control of the dialog underneath cannot keep the keyboard");

    await run.draw({ ...run.both, second: { open: false } });
    assert.equal(byId("page").hasAttribute("inert"), false, "and is usable again once the newest has closed");
    assert.equal(byId("rail").hasAttribute("inert"), true, "while the page behind both stays switched off");
    assert.equal(byId("toolbar").hasAttribute("inert"), true);
  });

  it("leaves the keyboard in the upper one when the one underneath closes", async () => {
    const run = await openBoth(nothing, nothing);
    await focus(byId("connect"));
    await run.draw({ ...run.both, open: false });
    assertKeyboardOn(byId("connect"));
    assert.equal(isModalOpen(), true);
  });
});

describe("the page behind a dialog", () => {
  it("is switched off while the dialog is open, and on again after", async () => {
    const run = await openFromButton({ body: THREE_CONTROLS, asleep: true });
    for (const id of ["rail", "toolbar", "composer", "asleep"]) {
      assert.equal(byId(id).hasAttribute("inert"), true, `#${id} is switched off`);
    }
    assert.equal(run.dialog.closest("[inert]"), null, "the dialog itself is not");

    await run.draw({ open: false, asleep: true });
    for (const id of ["rail", "toolbar", "composer"]) {
      assert.equal(byId(id).hasAttribute("inert"), false, `#${id} is on again`);
    }
    assert.equal(byId("asleep").hasAttribute("inert"), true, "what was already off stays off");
  });

  it("keeps a panel usable that draws its own dialog", async () => {
    const run = await openFromButton({ body: THREE_CONTROLS, panel: true });
    assert.equal(byId("panel").hasAttribute("inert"), false);
    await focus(byId("panel-last"));
    assertKeyboardOn(byId("panel-last"), "the keyboard may be in the panel");
    const ev = await pressKey("Tab");
    assert.equal(ev.defaultPrevented, false, "and Tab is the panel's own business there");
    assert.ok(run.dialog.isConnected);
  });

  it("knows whether a dialog is open", async () => {
    assert.equal(isModalOpen(), false);
    const run = await openFromButton({ body: THREE_CONTROLS });
    assert.equal(isModalOpen(), true);
    await run.draw({ open: false });
    assert.equal(isModalOpen(), false);
  });
});

describe("a new step of a dialog", () => {
  it("starts at the top of the body", async () => {
    const run = await openFromButton({ body: THREE_CONTROLS, scrollKey: "choose" });
    const body = run.dialog.querySelector("[data-modal-body]");
    assert.ok(body);
    body.scrollTop = 240;
    await run.draw({ open: true, body: THREE_CONTROLS, scrollKey: "choose" });
    assert.equal(body.scrollTop, 240, "drawing the same step again leaves the reader where they were");
    await run.draw({ open: true, body: THREE_CONTROLS, scrollKey: "connect" });
    assert.equal(body.scrollTop, 0);
  });
});

/** Lets a test switch a control of `Fickle` off and on from outside, as a finished request would. */
let setFickle: ((next: "here" | "off" | "gone") => void) | null = null;

/** A part of a dialog that changes by itself: the dialog around it is not drawn again when it does. */
function Fickle() {
  const [state, setState] = useState<"here" | "off" | "gone">("here");
  setFickle = setState;
  return h(
    "div",
    null,
    state === "gone"
      ? null
      : h("button", { id: "fickle", type: "button", disabled: state === "off" }, "Pause"),
    h("button", { id: "steady", type: "button" }, "Steady"),
  );
}

async function fickle(next: "here" | "off" | "gone"): Promise<void> {
  await act(async () => {
    setFickle?.(next);
  });
}

describe("a control that goes away while it has the keyboard", () => {
  it("leaves the keyboard on the dialog when a new drawing removes it", async () => {
    const run = await openFromButton({ body: THREE_CONTROLS });
    await focus(byId("last"));
    await run.draw({ open: true, body: THREE_CONTROLS.slice(0, 2) });
    assertKeyboardOn(run.dialog, "not on the page body");
  });

  it("gets the keyboard back when it was only switched off for a while", async () => {
    const busy = (off: boolean) => [
      h("input", { key: "a", id: "name" }),
      h("button", { key: "b", id: "save", type: "button", disabled: off }, "Test & Connect"),
    ];
    const run = await openFromButton({ body: busy(false) });
    await focus(byId("save"));
    await run.draw({ open: true, body: busy(true) });
    assertKeyboardOn(run.dialog, "the dialog holds the keyboard while the button is off");
    await run.draw({ open: true, body: busy(false) });
    assertKeyboardOn(byId("save"), "and hands it back when the button is on again");
  });

  it("does not take the keyboard back from where the person moved it meanwhile", async () => {
    const busy = (off: boolean) => [
      h("input", { key: "a", id: "name" }),
      h("button", { key: "b", id: "save", type: "button", disabled: off }, "Test & Connect"),
    ];
    const run = await openFromButton({ body: busy(false) });
    await focus(byId("save"));
    await run.draw({ open: true, body: busy(true) });
    await focus(byId("name"));
    await run.draw({ open: true, body: busy(false) });
    assertKeyboardOn(byId("name"));
  });

  it("is noticed when only a part of the dialog was drawn again", async () => {
    const run = await openFromButton({ body: h(Fickle) });
    assertKeyboardOn(byId("fickle"));
    assert.equal(ManualObserver.live.size, 1, "the dialog watches its own contents");
    const [observer] = Array.from(ManualObserver.live);
    assert.ok(observer && observer.target === run.dialog);
    assert.deepEqual(observer.options, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ["disabled", "hidden", "inert"],
    });

    await fickle("gone");
    assert.equal(nameOf(doc.activeElement), "nothing", "the browser has dropped the keyboard");
    ManualObserver.fire();
    assertKeyboardOn(run.dialog, "the dialog picks it up");
  });

  it("is noticed when a part of the dialog switched it off, and again when it is back", async () => {
    const run = await openFromButton({ body: h(Fickle) });
    await fickle("off");
    ManualObserver.fire();
    assertKeyboardOn(run.dialog);
    await fickle("here");
    ManualObserver.fire();
    assertKeyboardOn(byId("fickle"));
  });

  it("is never taken from a control that still holds it", async () => {
    await openFromButton({ body: h(Fickle) });
    await focus(byId("steady"));
    await fickle("gone");
    ManualObserver.fire();
    assertKeyboardOn(byId("steady"));
  });

  it("is left to the newest dialog when the change is in one underneath", async () => {
    const run = await openFromButton({ body: h(Fickle) });
    await run.draw({
      open: true,
      body: h(Fickle),
      second: { open: true, body: h("button", { id: "upper", type: "button" }, "Upper") },
    });
    assertKeyboardOn(byId("upper"));
    await fickle("gone");
    ManualObserver.fire();
    assertKeyboardOn(byId("upper"));
  });

  it("stops watching once the dialog has closed", async () => {
    const run = await openFromButton({ body: h(Fickle) });
    await run.draw({ open: false });
    assert.equal(ManualObserver.live.size, 0);
  });
});

describe("the controls Tab stops at", () => {
  function draw(build: (root: FakeElement) => void): FakeElement {
    const root = doc.createElement("div");
    build(root);
    doc.body.appendChild(root);
    mounted.push(async () => root.remove());
    return root;
  }

  function add(parent: FakeElement, tag: string, attrs: Readonly<Record<string, string>> = {}): FakeElement {
    const el = doc.createElement(tag);
    for (const [name, value] of Object.entries(attrs)) {
      el.setAttribute(name, value);
    }
    return parent.appendChild(el);
  }

  function stops(root: FakeElement): string[] {
    return tabbableElements(root as unknown as HTMLElement).map((el) => el.id);
  }

  it("are the ones that can be used, in the order of the page", () => {
    const root = draw((el) => {
      add(el, "a", { id: "link", href: "https://boat.dev" });
      add(el, "a", { id: "anchor" });
      add(el, "button", { id: "button" });
      add(el, "button", { id: "off", disabled: "" });
      add(el, "input", { id: "secret", type: "hidden" });
      add(el, "input", { id: "box" });
      add(el, "div", { id: "scripted", tabindex: "-1" });
      add(el, "div", { id: "custom", tabindex: "0" });
      add(el, "summary", { id: "more" });
      add(add(el, "fieldset", { disabled: "" }), "input", { id: "frozen" });
      add(add(el, "div", { inert: "" }), "button", { id: "behind" });
      add(add(el, "div", { hidden: "" }), "button", { id: "unseen" });
      add(el, "select", { id: "list" });
      add(el, "textarea", { id: "text" });
    });
    assert.deepEqual(stops(root), ["link", "button", "box", "custom", "more", "list", "text"]);
  });

  it("include one radio button of a group: the chosen one, or the first while none is chosen", () => {
    const root = draw((el) => {
      add(el, "input", { id: "size-s", type: "radio", name: "size" });
      add(el, "input", { id: "size-m", type: "radio", name: "size" });
      add(el, "input", { id: "size-l", type: "radio", name: "size" });
      add(el, "input", { id: "net-on", type: "radio", name: "net" });
      add(el, "input", { id: "net-off", type: "radio", name: "net" });
      add(el, "input", { id: "alone", type: "radio" });
    });
    assert.deepEqual(stops(root), ["size-s", "net-on", "alone"]);
    (byId("size-l") as unknown as { checked: boolean }).checked = true;
    assert.deepEqual(stops(root), ["size-l", "net-on", "alone"]);
  });
});
