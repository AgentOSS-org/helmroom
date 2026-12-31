import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { ComponentProps } from "react";
import { FakeEvent, FakeTextControl, installFakeDom, type FakeElement } from "./helpers/fakeDom";
import { drawerLoads, fakeDrawer, holdDrawerLoad } from "./helpers/stubTerminalDrawer";

// why: React looks at the document once, as it loads, so the test document has to be in place first
const win = installFakeDom();
const { act, createElement, useRef } = await import("react");
const { createRoot } = await import("react-dom/client");
const { useViewportResizeAnchor } = await import("../src/lib/scrollAnchor");
const { RoomStage } = await import("../src/terminal/RoomStage");
const { TerminalTrigger } = await import("../src/terminal/TerminalTrigger");
const { drawerFocusOrigin, getDrawerState, resetDrawerStates, updateDrawer } = await import(
  "../src/terminal/terminalStore"
);

type StageProps = Omit<ComponentProps<typeof RoomStage>, "children">;

const mounted: (() => Promise<void>)[] = [];
let missions = 0;

afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
  for (const stray of win.document.body.querySelectorAll(".modal-backdrop, [aria-modal]")) {
    stray.remove();
  }
  win.localStorage.clear();
  resetDrawerStates();
  fakeDrawer.reset();
});

/** Lets every promise that is ready run, and React draw what they changed. */
async function settle(): Promise<void> {
  await act(async () => {
    await new Promise<void>((resolve) => setImmediate(resolve));
  });
}

function need(el: FakeElement | null, what: string): FakeElement {
  assert.ok(el, `${what} is not on the page`);
  return el;
}

/** How many listeners on the window hear a key on its way down, which is where the stage listens. */
function keyListeners(): number {
  return win.listeners.filter((l) => l.type === "keydown" && l.capture).length;
}

/** The drawer's shortcut as a browser reports it: Control with the key left of 1. */
function chord(over: Readonly<Record<string, unknown>> = {}): FakeEvent {
  return new FakeEvent("keydown", {
    key: "`",
    code: "Backquote",
    keyCode: 192,
    ctrlKey: true,
    shiftKey: false,
    altKey: false,
    metaKey: false,
    repeat: false,
    isComposing: false,
    ...over,
  });
}

/** How often the list was asked whether its reader is at the newest message, which is what settling a list starts with. */
const listAsked = { count: 0 };

/** A room small enough to read: a header with the terminal's button, a list of messages, and a message box. */
function Room() {
  const list = useRef<HTMLDivElement | null>(null);
  const guard = useRef(false);
  useViewportResizeAnchor(list, "room", {
    pinned: () => {
      listAsked.count += 1;
      return true;
    },
    held: () => false,
    guard,
  });
  return createElement(
    "div",
    { className: "chat-pane" },
    createElement("header", { className: "chat-header" }, createElement(TerminalTrigger)),
    createElement("div", { className: "chat-scroll", ref: list }),
    createElement(
      "div",
      { className: "composer-wrap" },
      createElement("div", { className: "composer-shell" }, createElement("textarea", { className: "composer-input" })),
    ),
  );
}

const ROOM = createElement(Room);

/** Shows a room in the center column, as the app does. Each call is another Captain unless one is named. */
async function start(over: Partial<StageProps> = {}) {
  missions += 1;
  let props: StageProps = {
    missionId: `m-${missions}`,
    captainName: "Ada",
    enabled: true,
    theme: "dark",
    ...over,
  };
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);
  const render = async () => {
    await act(async () => {
      root.render(createElement(RoomStage, { ...props, children: ROOM }));
    });
    await settle();
  };
  await render();
  let live = true;
  mounted.push(async () => {
    if (live) {
      live = false;
      await act(async () => {
        root.unmount();
      });
    }
    host.remove();
  });
  const composer = host.querySelector("textarea.composer-input");
  assert.ok(composer instanceof FakeTextControl);
  const t = {
    missionId: props.missionId ?? "",
    host,
    composer,
    stage: () => need(host.querySelector(".room-stage"), "the stage"),
    region: () => host.querySelector(".terminal-region"),
    trigger: () => host.querySelector(".terminal-trigger"),
    drawer: () => host.querySelector(".terminal-drawer"),
    async rerender(next: Partial<StageProps>): Promise<void> {
      props = { ...props, ...next };
      await render();
    },
    /** Presses a key with the keyboard on `target`, and lets the page settle. */
    async press(ev: FakeEvent, target: FakeElement = composer): Promise<FakeEvent> {
      await act(async () => {
        target.dispatchEvent(ev);
      });
      await settle();
      return ev;
    },
    async change(run: () => void): Promise<void> {
      await act(async () => {
        run();
      });
      await settle();
    },
    async unmount(): Promise<void> {
      if (live) {
        live = false;
        await act(async () => {
          root.unmount();
        });
      }
    },
  };
  return t;
}

describe("a drawer that has never been shown", () => {
  // why: this check comes first in the file on purpose: the drawer's code loads once per run, so only the first show can be watched
  it("loads no drawer code until it is first shown, and says so while the code is on its way", async () => {
    const t = await start();
    assert.equal(drawerLoads(), 0);
    assert.equal(t.region(), null);

    const release = holdDrawerLoad();
    await t.press(chord());
    assert.equal(drawerLoads(), 1);
    const placeholder = need(t.host.querySelector(".terminal-region .terminal-placeholder"), "the placeholder");
    assert.equal(placeholder.textContent, "Opening terminal…");
    assert.equal(t.drawer(), null);
    // the room is whole meanwhile
    assert.equal(t.host.querySelector("textarea.composer-input"), t.composer);

    release();
    await settle();
    assert.equal(t.host.querySelector(".terminal-placeholder"), null);
    assert.equal(need(t.drawer(), "the drawer").getAttribute("data-mission"), t.missionId);
  });
});

describe("a room with its drawer hidden", () => {
  it("costs the page one key listener and draws nothing of the terminal", async () => {
    const before = keyListeners();
    const t = await start();
    assert.equal(keyListeners(), before + 1);
    assert.equal(t.region(), null);
    assert.equal(t.stage().hasAttribute("data-terminal"), false);
    assert.deepEqual(t.stage().styleWrites, []);
    assert.equal(fakeDrawer.props.length, 0);
    await t.unmount();
    assert.equal(keyListeners(), before);
  });

  it("shows a quiet button that names the shortcut", async () => {
    const t = await start();
    const trigger = need(t.trigger(), "the terminal button");
    assert.equal(trigger.getAttribute("aria-label"), "Show terminal (Ctrl+`)");
    assert.equal(trigger.getAttribute("aria-keyshortcuts"), "Control+`");
    assert.equal(trigger.getAttribute("title"), "Show terminal (Ctrl+`)");
    assert.equal(need(trigger.querySelector("kbd"), "the key").textContent, "Ctrl+`");
    assert.equal(trigger.querySelector(".terminal-trigger-count"), null);
    assert.ok(trigger.closest(".chat-header"));
  });

  it("shows how many shells were running when the drawer was last shown, without asking the daemon", async () => {
    const t = await start();
    await t.change(() => updateDrawer(t.missionId, { running: 2 }));
    const trigger = need(t.trigger(), "the terminal button");
    assert.equal(need(trigger.querySelector(".terminal-trigger-count"), "the count").textContent, "2running");
    assert.equal(trigger.getAttribute("title"), "Show terminal (Ctrl+`) · 2 running when last shown");
    // the name of the button does not change with the count
    assert.equal(trigger.getAttribute("aria-label"), "Show terminal (Ctrl+`)");
    await t.change(() => updateDrawer(t.missionId, { running: 0 }));
    assert.equal(need(t.trigger(), "the terminal button").querySelector(".terminal-trigger-count"), null);
  });

  it("is shown by its button, which notes what had the keyboard", async () => {
    const t = await start();
    t.composer.focus();
    await t.change(() => need(t.trigger(), "the terminal button").click());
    assert.equal(getDrawerState(t.missionId).open, true);
    assert.ok(t.drawer());
    assert.equal(drawerFocusOrigin(), t.composer);
  });
});

describe("the drawer's shortcut", () => {
  it("shows the drawer under the room, and is kept from everything else", async () => {
    const t = await start();
    const heard: string[] = [];
    const onBubble = () => {
      heard.push("window");
    };
    const onBox = () => {
      heard.push("box");
    };
    win.addEventListener("keydown", onBubble);
    t.composer.addEventListener("keydown", onBox);
    t.composer.focus();
    const ev = await t.press(chord());
    win.removeEventListener("keydown", onBubble);
    t.composer.removeEventListener("keydown", onBox);

    assert.equal(ev.defaultPrevented, true);
    assert.deepEqual(heard, []);
    assert.equal(getDrawerState(t.missionId).open, true);
    const region = need(t.region(), "the terminal's region");
    assert.equal(region.localName, "section");
    assert.equal(region.getAttribute("aria-label"), "Terminal");
    assert.equal(t.stage().getAttribute("data-terminal"), "open");
    // the region comes after the room, inside the same column
    assert.deepEqual(
      t.stage().children.map((child) => child.className),
      ["chat-pane", "terminal-region"],
    );
    assert.equal(t.trigger(), null);
    // what had the keyboard is noted, so hiding the drawer can hand it back
    assert.equal(drawerFocusOrigin(), t.composer);
  });

  it("hands the drawer the Captain, the theme, the column, and the way to hide", async () => {
    const t = await start({ captainName: "Grace", theme: "light" });
    await t.press(chord());
    const props = fakeDrawer.last();
    assert.equal(props.missionId, t.missionId);
    assert.equal(props.captainName, "Grace");
    assert.equal(props.showCaptain, false);
    assert.equal(props.theme, "light");
    assert.equal(props.stageRef.current as unknown, t.stage());
    await t.change(() => props.onHide());
    assert.equal(getDrawerState(t.missionId).open, false);
    assert.equal(t.region(), null);
  });

  it("hides the drawer when pressed again, and takes back the height the drawer gave its row", async () => {
    const t = await start();
    await t.press(chord());
    t.stage().style["--terminal-h"] = "360px";
    const ev = await t.press(chord());
    assert.equal(ev.defaultPrevented, true);
    assert.equal(getDrawerState(t.missionId).open, false);
    assert.equal(t.region(), null);
    assert.equal(t.stage().hasAttribute("data-terminal"), false);
    assert.equal(t.stage().style["--terminal-h"], undefined);
    assert.ok(t.trigger());
    assert.equal(fakeDrawer.unmounts, 1);
  });

  it("toggles once for a key that is held down, and keeps the repeats from the shell", async () => {
    const t = await start();
    await t.press(chord());
    const held = await t.press(chord({ repeat: true }));
    assert.equal(held.defaultPrevented, true);
    assert.equal(held.propagationStopped, true);
    assert.equal(getDrawerState(t.missionId).open, true);
  });

  it("hides the drawer from inside the shell, which never sees the key", async () => {
    const t = await start();
    await t.press(chord());
    const screen = need(t.host.querySelector("[data-terminal-screen]"), "the screen");
    let seen = 0;
    screen.addEventListener("keydown", () => {
      seen += 1;
    });
    const ev = await t.press(chord(), screen);
    assert.equal(ev.defaultPrevented, true);
    assert.equal(seen, 0);
    assert.equal(getDrawerState(t.missionId).open, false);
  });

  const others: readonly [string, Readonly<Record<string, unknown>>][] = [
    ["Ctrl+B", { key: "b", code: "KeyB", keyCode: 66 }],
    ["Escape", { key: "Escape", code: "Escape", keyCode: 27, ctrlKey: false }],
    ["Ctrl+C", { key: "c", code: "KeyC", keyCode: 67 }],
    ["the key alone", { ctrlKey: false }],
    ["Ctrl+Shift with the key", { shiftKey: true, key: "~" }],
    ["Ctrl+Alt with the key", { altKey: true }],
    ["Command with the key", { ctrlKey: false, metaKey: true }],
    ["Ctrl+Command with the key", { metaKey: true }],
    ["AltGr with the key", { getModifierState: (name: string) => name === "AltGraph" }],
  ];
  for (const [name, init] of others) {
    it(`leaves ${name} alone`, async () => {
      const t = await start();
      let heard = 0;
      const onBox = () => {
        heard += 1;
      };
      t.composer.addEventListener("keydown", onBox);
      const ev = await t.press(chord(init));
      t.composer.removeEventListener("keydown", onBox);
      assert.equal(ev.defaultPrevented, false);
      assert.equal(ev.propagationStopped, false);
      assert.equal(heard, 1);
      assert.equal(getDrawerState(t.missionId).open, false);
    });
  }

  it("goes by where the key sits, not by what the layout prints on it", async () => {
    const t = await start();
    await t.press(chord({ key: "^" }));
    assert.equal(getDrawerState(t.missionId).open, true);
    await t.press(chord({ key: "Dead" }));
    assert.equal(getDrawerState(t.missionId).open, false);
  });

  it("leaves the key to an input method that is composing", async () => {
    const t = await start();
    const composing = await t.press(chord({ isComposing: true }));
    assert.equal(composing.defaultPrevented, false);
    // Safari reports a key taken by the input method as code 229
    const safari = await t.press(chord({ keyCode: 229 }));
    assert.equal(safari.defaultPrevented, false);
    assert.equal(getDrawerState(t.missionId).open, false);
  });

  it("does nothing while a dialog is open, shown or hidden", async () => {
    const t = await start();
    const backdrop = win.document.body.appendChild(win.document.createElement("div"));
    backdrop.className = "modal-backdrop";
    const blocked = await t.press(chord());
    assert.equal(blocked.defaultPrevented, false);
    assert.equal(getDrawerState(t.missionId).open, false);
    backdrop.remove();

    await t.press(chord());
    assert.equal(getDrawerState(t.missionId).open, true);
    const dialog = win.document.body.appendChild(win.document.createElement("div"));
    dialog.setAttribute("aria-modal", "true");
    const kept = await t.press(chord());
    assert.equal(kept.defaultPrevented, false);
    assert.equal(getDrawerState(t.missionId).open, true);
    dialog.remove();
  });

  it("does nothing for a key pressed in the file inspector", async () => {
    const t = await start();
    const inspector = t.host.appendChild(win.document.createElement("aside"));
    inspector.className = "file-inspector-pane";
    const editor = inspector.appendChild(win.document.createElement("textarea"));
    const ev = await t.press(chord(), editor);
    assert.equal(ev.defaultPrevented, false);
    assert.equal(getDrawerState(t.missionId).open, false);
    // the same key in the room still works with the inspector on the page
    await t.press(chord());
    assert.equal(getDrawerState(t.missionId).open, true);
  });
});

describe("where the daemon offers no terminal", () => {
  for (const [name, over] of [
    ["the terminal is not offered", { enabled: false }],
    ["no Captain is open", { missionId: null }],
  ] as const) {
    it(`listens for nothing and shows no button when ${name}`, async () => {
      const before = keyListeners();
      const t = await start(over);
      assert.equal(keyListeners(), before);
      assert.equal(t.trigger(), null);
      const ev = await t.press(chord());
      assert.equal(ev.defaultPrevented, false);
      assert.equal(t.region(), null);
      assert.equal(fakeDrawer.props.length, 0);
    });
  }

  it("takes a shown drawer away when the terminal stops being offered, and keeps the shells out of it", async () => {
    const t = await start();
    await t.press(chord());
    assert.ok(t.drawer());
    await t.rerender({ enabled: false });
    assert.equal(t.region(), null);
    assert.equal(t.stage().hasAttribute("data-terminal"), false);
    assert.equal(t.trigger(), null);
  });
});

describe("one drawer per Captain", () => {
  it("is shown for the Captain it was opened for and for no other", async () => {
    const t = await start({ missionId: "m-ada" });
    await t.press(chord());
    assert.equal(fakeDrawer.last().missionId, "m-ada");
    await t.rerender({ missionId: "m-grace", captainName: "Grace" });
    assert.equal(t.region(), null);
    assert.ok(t.trigger());
    assert.equal(fakeDrawer.unmounts, 1);
    assert.equal(getDrawerState("m-ada").open, true);
    assert.equal(getDrawerState("m-grace").open, false);

    await t.rerender({ missionId: "m-ada", captainName: "Ada" });
    assert.equal(need(t.drawer(), "the drawer").getAttribute("data-mission"), "m-ada");
    assert.equal(fakeDrawer.mounts, 2);
  });

  it("starts the drawer afresh when the room changes between two Captains whose drawers are both shown", async () => {
    const t = await start({ missionId: "m-one" });
    await t.press(chord());
    await t.rerender({ missionId: "m-two" });
    await t.press(chord());
    assert.equal(fakeDrawer.mounts, 2);
    await t.rerender({ missionId: "m-one" });
    assert.equal(fakeDrawer.mounts, 3);
    assert.equal(fakeDrawer.unmounts, 2);
    assert.equal(fakeDrawer.last().missionId, "m-one");
  });

  it("keeps the same drawer when only the theme or the room's kind changes", async () => {
    const t = await start();
    await t.press(chord());
    await t.rerender({ theme: "light", showCaptain: true });
    assert.equal(fakeDrawer.mounts, 1);
    assert.equal(fakeDrawer.unmounts, 0);
    assert.equal(fakeDrawer.last().theme, "light");
    assert.equal(fakeDrawer.last().showCaptain, true);
  });
});

describe("the column's lower row", () => {
  it("is marked as maximized while the drawer is, and never comes back maximized", async () => {
    const t = await start();
    await t.press(chord());
    await t.change(() => updateDrawer(t.missionId, { maximized: true }));
    assert.equal(t.stage().getAttribute("data-terminal"), "max");
    await t.press(chord());
    assert.equal(t.stage().hasAttribute("data-terminal"), false);
    await t.press(chord());
    assert.equal(t.stage().getAttribute("data-terminal"), "open");
  });

  it("carries the height last dragged to only while the drawer is shown", async () => {
    const t = await start();
    await t.change(() => updateDrawer(t.missionId, { manualHeight: 420 }));
    assert.deepEqual(t.stage().styleWrites, []);
    await t.press(chord());
    assert.equal(t.stage().style["--terminal-want"], "420px");
    await t.press(chord());
    assert.equal(t.stage().style["--terminal-want"] ?? "", "");
  });

  it("tells the message list once when the drawer is shown and once when it is hidden", async () => {
    const t = await start();
    listAsked.count = 0;
    await t.rerender({ theme: "light" });
    assert.equal(listAsked.count, 0);
    await t.press(chord());
    assert.equal(listAsked.count, 1);
    await t.change(() => updateDrawer(t.missionId, { maximized: true }));
    await t.rerender({ theme: "dark" });
    assert.equal(listAsked.count, 1);
    await t.press(chord());
    assert.equal(listAsked.count, 2);
  });
});

describe("a drawer that breaks", () => {
  /** Shows the drawer while it is told to break, without the error React reports for it in the output. */
  async function showBroken(t: Awaited<ReturnType<typeof start>>): Promise<void> {
    const original = console.error;
    console.error = () => {};
    fakeDrawer.failing = true;
    try {
      await t.press(chord());
    } finally {
      console.error = original;
    }
  }

  it("leaves the room as it was, says so, and can be hidden", async () => {
    const t = await start();
    t.composer.value = "half a thought";
    await showBroken(t);
    const alert = need(t.host.querySelector('.terminal-placeholder[role="alert"]'), "the message");
    assert.match(alert.textContent, /The terminal could not be loaded\./);
    assert.equal(t.host.querySelector("textarea.composer-input"), t.composer);
    assert.equal(t.composer.value, "half a thought");
    await t.change(() => need(alert.querySelector("button"), "Hide").click());
    assert.equal(t.region(), null);
    assert.equal(getDrawerState(t.missionId).open, false);
    assert.ok(t.trigger());
  });

  it("is tried again the next time it is shown", async () => {
    const t = await start();
    await showBroken(t);
    await t.press(chord());
    assert.equal(t.region(), null);
    fakeDrawer.failing = false;
    await t.press(chord());
    assert.ok(t.drawer());
    assert.equal(t.host.querySelector('[role="alert"]'), null);
  });
});
