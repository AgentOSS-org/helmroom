import assert from "node:assert/strict";
import { afterEach, beforeEach, describe, it, mock } from "node:test";
import {
  REMEMBERED_MISSIONS,
  commitDrawerHeight,
  focusDrawer,
  setActiveTerminal,
  setDrawerMaximized,
  setRunningCount,
} from "../src/terminal/terminalActions";
import {
  TERMINAL_LAYOUT_STORAGE_KEY,
  drawerFocusOrigin,
  getDrawerState,
  hideDrawer,
  openDrawer,
  resetDrawerStates,
  subscribeDrawer,
  updateDrawer,
  type DrawerState,
} from "../src/terminal/terminalStore";
import { installFakeDom, type FakeWindow } from "./helpers/fakeDom";

const CLOSED: DrawerState = {
  open: false,
  maximized: false,
  manualHeight: null,
  activeId: null,
  running: null,
  focusSeq: 0,
};

let win: FakeWindow;

/** What the browser holds for the drawers, as text; null when it holds nothing. */
function storedText(): string | null {
  return win.localStorage.getItem(TERMINAL_LAYOUT_STORAGE_KEY);
}

/** What the browser holds for the drawers, by Captain. */
function stored(): Record<string, { h?: number; tab?: string; at?: number }> {
  return JSON.parse(storedText() ?? "{}") as Record<string, { h?: number; tab?: string; at?: number }>;
}

/** Starts the page over: every drawer is forgotten and read from the browser again, as after a reload. */
function reload(): void {
  resetDrawerStates();
}

/** Makes each reading of the clock one millisecond later than the last, so every write has its own time. */
function tickingClock(startMs = 1_700_000_000_000): void {
  let nowMs = startMs;
  mock.method(Date, "now", () => {
    nowMs += 1;
    return nowMs;
  });
}

beforeEach(() => {
  win = installFakeDom();
  resetDrawerStates();
});

afterEach(() => {
  mock.restoreAll();
});

describe("a Captain's drawer", () => {
  it("starts closed, with no height, no tab and no count", () => {
    assert.deepEqual(getDrawerState("m-1"), CLOSED);
  });

  it("is the same object until it changes", () => {
    assert.equal(getDrawerState("m-1"), getDrawerState("m-1"));
  });

  it("costs the browser's storage nothing to look at", () => {
    getDrawerState("m-1");
    getDrawerState("m-2");
    assert.equal(win.localStorage.length, 0);
  });

  it("opens for its own Captain and for no other", () => {
    openDrawer("m-1");
    assert.equal(getDrawerState("m-1").open, true);
    assert.equal(getDrawerState("m-2").open, false);
    openDrawer("m-2");
    hideDrawer("m-1");
    assert.equal(getDrawerState("m-1").open, false);
    assert.equal(getDrawerState("m-2").open, true);
  });

  it("is not kept open across a reload", () => {
    openDrawer("m-1");
    setDrawerMaximized("m-1", true);
    assert.equal(storedText(), null, "showing a drawer writes nothing");
    reload();
    assert.deepEqual(getDrawerState("m-1"), CLOSED);
  });

  it("asks for the keyboard each time it is shown, and again when asked while open", () => {
    openDrawer("m-1");
    assert.equal(getDrawerState("m-1").focusSeq, 1);
    openDrawer("m-1");
    assert.equal(getDrawerState("m-1").focusSeq, 2);
    assert.equal(getDrawerState("m-1").open, true);
    hideDrawer("m-1");
    assert.equal(getDrawerState("m-1").focusSeq, 2, "hiding asks for nothing");
    openDrawer("m-1");
    assert.equal(getDrawerState("m-1").focusSeq, 3);
  });

  it("can be asked to take the keyboard again without being shown or hidden", () => {
    openDrawer("m-1");
    focusDrawer("m-1");
    assert.deepEqual(getDrawerState("m-1"), { ...CLOSED, open: true, focusSeq: 2 });
    hideDrawer("m-1");
    focusDrawer("m-1");
    assert.equal(getDrawerState("m-1").open, false);
  });
});

describe("what had the keyboard before the drawer", () => {
  it("is noted when the drawer is shown", () => {
    const box = win.document.body.appendChild(win.document.createElement("textarea"));
    box.focus();
    openDrawer("m-1");
    assert.equal(drawerFocusOrigin(), box);
  });

  it("is nothing when nothing had the keyboard", () => {
    openDrawer("m-1");
    assert.equal(drawerFocusOrigin(), null);
  });

  it("is not replaced when the open drawer is asked to take the keyboard again", () => {
    const box = win.document.body.appendChild(win.document.createElement("textarea"));
    const screen = win.document.body.appendChild(win.document.createElement("div"));
    box.focus();
    openDrawer("m-1");
    // the keyboard is in the terminal now; the shortcut pressed there must not make the terminal its own origin
    screen.focus();
    openDrawer("m-1");
    assert.equal(drawerFocusOrigin(), box);
  });

  it("is noted afresh each time a hidden drawer is shown", () => {
    const first = win.document.body.appendChild(win.document.createElement("textarea"));
    const second = win.document.body.appendChild(win.document.createElement("input"));
    first.focus();
    openDrawer("m-1");
    hideDrawer("m-1");
    second.focus();
    openDrawer("m-1");
    assert.equal(drawerFocusOrigin(), second);
  });

  it("is forgotten when every drawer is", () => {
    const box = win.document.body.appendChild(win.document.createElement("textarea"));
    box.focus();
    openDrawer("m-1");
    resetDrawerStates();
    assert.equal(drawerFocusOrigin(), null);
  });
});

describe("hiding the drawer", () => {
  it("closes it and ends maximize, and keeps its height, its tab and its count", () => {
    openDrawer("m-1");
    commitDrawerHeight("m-1", 300);
    setActiveTerminal("m-1", "t-1");
    setRunningCount("m-1", 2);
    setDrawerMaximized("m-1", true);
    hideDrawer("m-1");
    assert.deepEqual(getDrawerState("m-1"), {
      open: false,
      maximized: false,
      manualHeight: 300,
      activeId: "t-1",
      running: 2,
      focusSeq: 1,
    });
  });

  it("opens again at the height it had, not maximized", () => {
    openDrawer("m-1");
    commitDrawerHeight("m-1", 300);
    setDrawerMaximized("m-1", true);
    hideDrawer("m-1");
    openDrawer("m-1");
    assert.equal(getDrawerState("m-1").maximized, false);
    assert.equal(getDrawerState("m-1").manualHeight, 300);
  });
});

describe("maximizing the drawer", () => {
  it("keeps the dragged height for when it is restored", () => {
    openDrawer("m-1");
    commitDrawerHeight("m-1", 333);
    setDrawerMaximized("m-1", true);
    assert.equal(getDrawerState("m-1").maximized, true);
    assert.equal(getDrawerState("m-1").manualHeight, 333);
    setDrawerMaximized("m-1", false);
    assert.equal(getDrawerState("m-1").maximized, false);
    assert.equal(getDrawerState("m-1").manualHeight, 333);
  });

  it("keeps the default height for a drawer that was never dragged", () => {
    openDrawer("m-1");
    setDrawerMaximized("m-1", true);
    setDrawerMaximized("m-1", false);
    assert.equal(getDrawerState("m-1").manualHeight, null);
  });

  it("is not written to the browser", () => {
    commitDrawerHeight("m-1", 333);
    const before = storedText();
    setDrawerMaximized("m-1", true);
    assert.equal(storedText(), before);
    assert.ok(!(storedText() ?? "").includes("max"));
  });
});

describe("the height a drag ended at", () => {
  it("is kept in the browser under the terminal's own key", () => {
    assert.equal(TERMINAL_LAYOUT_STORAGE_KEY, "helmroom.terminal.layout.v1");
    tickingClock(1_700_000_000_000);
    commitDrawerHeight("m-1", 301);
    assert.deepEqual(stored(), { "m-1": { h: 301, at: 1_700_000_000_001 } });
    assert.equal(win.localStorage.length, 1);
  });

  it("is kept as a whole number of pixels", () => {
    commitDrawerHeight("m-1", 300.6);
    assert.equal(getDrawerState("m-1").manualHeight, 301);
    assert.equal(stored()["m-1"]?.h, 301);
  });

  it("is there after a reload", () => {
    commitDrawerHeight("m-1", 412);
    reload();
    assert.deepEqual(getDrawerState("m-1"), { ...CLOSED, manualHeight: 412 });
  });

  it("is kept per Captain", () => {
    commitDrawerHeight("m-1", 300);
    commitDrawerHeight("m-2", 400);
    assert.equal(stored()["m-1"]?.h, 300);
    assert.equal(stored()["m-2"]?.h, 400);
    reload();
    assert.equal(getDrawerState("m-1").manualHeight, 300);
    assert.equal(getDrawerState("m-2").manualHeight, 400);
    assert.equal(getDrawerState("m-3").manualHeight, null);
  });

  it("is forgotten with null, which brings back the default", () => {
    commitDrawerHeight("m-1", 300);
    commitDrawerHeight("m-1", null);
    assert.equal(getDrawerState("m-1").manualHeight, null);
    assert.equal(storedText(), null, "nothing is left to keep");
    reload();
    assert.equal(getDrawerState("m-1").manualHeight, null);
  });

  it("is forgotten without losing the tab or another Captain's height", () => {
    commitDrawerHeight("m-1", 300);
    setActiveTerminal("m-1", "t-7");
    commitDrawerHeight("m-2", 400);
    commitDrawerHeight("m-1", null);
    assert.deepEqual(Object.keys(stored()["m-1"] ?? {}).sort(), ["at", "tab"]);
    assert.equal(stored()["m-1"]?.tab, "t-7");
    assert.equal(stored()["m-2"]?.h, 400);
  });

  it("tells whoever draws the drawer", () => {
    let told = 0;
    subscribeDrawer("m-1", () => {
      told += 1;
    });
    commitDrawerHeight("m-1", 300);
    assert.equal(told, 1);
    commitDrawerHeight("m-1", 300);
    assert.equal(told, 1, "the same height again tells no one");
  });
});

describe("the tab shown last", () => {
  it("is kept in the browser and is there after a reload", () => {
    setActiveTerminal("m-1", "t-9");
    assert.equal(stored()["m-1"]?.tab, "t-9");
    reload();
    assert.deepEqual(getDrawerState("m-1"), { ...CLOSED, activeId: "t-9" });
  });

  it("is kept beside the height", () => {
    commitDrawerHeight("m-1", 301);
    setActiveTerminal("m-1", "t-9");
    assert.equal(stored()["m-1"]?.h, 301);
    assert.equal(stored()["m-1"]?.tab, "t-9");
    reload();
    assert.deepEqual(getDrawerState("m-1"), { ...CLOSED, manualHeight: 301, activeId: "t-9" });
  });

  it("is forgotten with null", () => {
    setActiveTerminal("m-1", "t-9");
    setActiveTerminal("m-1", null);
    assert.equal(getDrawerState("m-1").activeId, null);
    assert.equal(storedText(), null);
  });

  it("is not written again when it has not changed", () => {
    tickingClock();
    setActiveTerminal("m-1", "t-9");
    const before = storedText();
    setActiveTerminal("m-1", "t-9");
    assert.equal(storedText(), before);
  });
});

describe("what was kept in the browser by something else", () => {
  const FOREIGN: readonly string[] = [
    "not json{",
    "",
    "null",
    "0",
    "true",
    "[]",
    "[1,2,3]",
    '"text"',
    "{}",
    '{"m-1":null}',
    '{"m-1":7}',
    '{"m-1":"tall"}',
    '{"m-1":[300,"t-1"]}',
    '{"m-1":{}}',
    '{"m-1":{"h":"300","tab":5}}',
    '{"m-1":{"h":-20,"tab":""}}',
    '{"m-1":{"h":0,"tab":null}}',
    '{"m-1":{"h":null,"tab":{"id":"t-1"}}}',
  ];

  it("is read as a drawer never opened", () => {
    for (const raw of FOREIGN) {
      win.localStorage.setItem(TERMINAL_LAYOUT_STORAGE_KEY, raw);
      reload();
      assert.deepEqual(getDrawerState("m-1"), CLOSED, raw);
    }
  });

  it("does not stop a height from being kept afterwards", () => {
    for (const raw of FOREIGN) {
      win.localStorage.setItem(TERMINAL_LAYOUT_STORAGE_KEY, raw);
      reload();
      commitDrawerHeight("m-1", 240);
      assert.equal(stored()["m-1"]?.h, 240, raw);
      reload();
      assert.equal(getDrawerState("m-1").manualHeight, 240, raw);
    }
  });

  it("keeps the good half of an entry", () => {
    win.localStorage.setItem(TERMINAL_LAYOUT_STORAGE_KEY, '{"m-1":{"h":"tall","tab":"t-4"},"m-2":{"h":260,"tab":9}}');
    reload();
    assert.deepEqual(getDrawerState("m-1"), { ...CLOSED, activeId: "t-4" });
    assert.deepEqual(getDrawerState("m-2"), { ...CLOSED, manualHeight: 260 });
  });

  it("is not mistaken for a Captain whose id is a word every object knows", () => {
    win.localStorage.setItem(TERMINAL_LAYOUT_STORAGE_KEY, '{"m-1":{"h":300}}');
    reload();
    for (const id of ["constructor", "toString", "__proto__", "hasOwnProperty", "length"]) {
      assert.deepEqual(getDrawerState(id), CLOSED, id);
    }
  });
});

describe("a browser that refuses storage", () => {
  it("still has the layout for as long as the page lives", () => {
    Object.defineProperty(globalThis, "localStorage", {
      value: {
        getItem() {
          throw new Error("storage is off");
        },
        setItem() {
          throw new Error("storage is off");
        },
        removeItem() {
          throw new Error("storage is off");
        },
      },
      configurable: true,
      writable: true,
    });
    resetDrawerStates();
    assert.deepEqual(getDrawerState("m-1"), CLOSED);
    openDrawer("m-1");
    commitDrawerHeight("m-1", 300);
    setActiveTerminal("m-1", "t-1");
    commitDrawerHeight("m-1", null);
    commitDrawerHeight("m-1", 280);
    assert.deepEqual(getDrawerState("m-1"), { ...CLOSED, open: true, manualHeight: 280, activeId: "t-1", focusSeq: 1 });
  });

  it("still has the layout when the browser is full", () => {
    Object.defineProperty(globalThis, "localStorage", {
      value: {
        getItem: () => null,
        setItem() {
          throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
        },
        removeItem() {},
      },
      configurable: true,
      writable: true,
    });
    resetDrawerStates();
    commitDrawerHeight("m-1", 300);
    assert.equal(getDrawerState("m-1").manualHeight, 300);
  });
});

describe("how many Captains' layouts are kept", () => {
  it("is 48", () => {
    assert.equal(REMEMBERED_MISSIONS, 48);
  });

  it("drops the one used longest ago when a 49th is kept", () => {
    tickingClock();
    for (let i = 0; i < 49; i += 1) {
      commitDrawerHeight(`m-${i}`, 200 + i);
    }
    const kept = stored();
    assert.equal(Object.keys(kept).length, 48);
    assert.equal(kept["m-0"], undefined, "the oldest is gone");
    assert.equal(kept["m-1"]?.h, 201);
    assert.equal(kept["m-48"]?.h, 248, "the newest is kept");
  });

  it("counts a Captain used again as new", () => {
    tickingClock();
    for (let i = 0; i < 48; i += 1) {
      commitDrawerHeight(`m-${i}`, 200 + i);
    }
    // the first Captain is used again, so the second is now the one used longest ago
    setActiveTerminal("m-0", "t-1");
    commitDrawerHeight("m-48", 248);
    const kept = stored();
    assert.equal(Object.keys(kept).length, 48);
    assert.equal(kept["m-0"]?.h, 200);
    assert.equal(kept["m-0"]?.tab, "t-1");
    assert.equal(kept["m-1"], undefined);
    assert.equal(kept["m-2"]?.h, 202);
    assert.equal(kept["m-48"]?.h, 248);
  });

  it("never grows past 48 however many Captains are visited", () => {
    tickingClock();
    for (let i = 0; i < 200; i += 1) {
      commitDrawerHeight(`m-${i}`, 200 + (i % 300));
      assert.ok(Object.keys(stored()).length <= 48);
    }
    assert.deepEqual(
      Object.keys(stored()).sort(),
      Array.from({ length: 48 }, (_, i) => `m-${152 + i}`).sort(),
    );
  });

  it("never drops the layout it was just given, even when the clock has not moved since the others", () => {
    // a coarse clock reads the same for writes that follow each other closely
    mock.method(Date, "now", () => 1_700_000_000_000);
    for (let i = 0; i < 49; i += 1) {
      commitDrawerHeight(`m-${i}`, 200 + i);
    }
    const kept = stored();
    assert.equal(Object.keys(kept).length, 48);
    assert.equal(kept["m-48"]?.h, 248, "the layout just kept is the one that was dropped");
  });

  it("never drops the layout it was just given, even when the clock was set back", () => {
    let nowMs = 1_700_000_000_000;
    mock.method(Date, "now", () => nowMs);
    for (let i = 0; i < 48; i += 1) {
      nowMs += 1000;
      commitDrawerHeight(`m-${i}`, 200 + i);
    }
    nowMs -= 86_400_000;
    commitDrawerHeight("m-late", 333);
    const kept = stored();
    assert.equal(Object.keys(kept).length, 48);
    assert.equal(kept["m-late"]?.h, 333, "the layout just kept is the one that was dropped");
    reload();
    assert.equal(getDrawerState("m-late").manualHeight, 333);
  });

  it("drops entries something else left there before any of its own", () => {
    tickingClock();
    const foreign: Record<string, unknown> = {};
    for (let i = 0; i < 48; i += 1) {
      foreign[`old-${i}`] = { h: 300 };
    }
    win.localStorage.setItem(TERMINAL_LAYOUT_STORAGE_KEY, JSON.stringify(foreign));
    commitDrawerHeight("m-1", 240);
    const kept = stored();
    assert.equal(Object.keys(kept).length, 48);
    assert.equal(kept["m-1"]?.h, 240);
  });
});

describe("changing a drawer", () => {
  it("tells no one when nothing changed", () => {
    let told = 0;
    subscribeDrawer("m-1", () => {
      told += 1;
    });
    const before = getDrawerState("m-1");
    assert.equal(updateDrawer("m-1", { open: false }), before);
    assert.equal(updateDrawer("m-1", {}), before);
    assert.equal(updateDrawer("m-1", { open: false, maximized: false, manualHeight: null, running: null }), before);
    hideDrawer("m-1");
    setRunningCount("m-1", null);
    setDrawerMaximized("m-1", false);
    assert.equal(told, 0);
    assert.equal(getDrawerState("m-1"), before);
  });

  it("tells its subscribers once per change, with the new state already in place", () => {
    const seen: DrawerState[] = [];
    subscribeDrawer("m-1", () => {
      seen.push(getDrawerState("m-1"));
    });
    const next = updateDrawer("m-1", { open: true, running: 2 });
    assert.deepEqual(seen, [{ ...CLOSED, open: true, running: 2 }]);
    assert.equal(seen[0], next);
    assert.equal(getDrawerState("m-1"), next);
  });

  it("gives a new object for a change and leaves the old one as it was", () => {
    const before = getDrawerState("m-1");
    const after = updateDrawer("m-1", { running: 1 });
    assert.notEqual(after, before);
    assert.equal(before.running, null);
    assert.equal(after.running, 1);
  });

  it("tells only the subscribers of that Captain", () => {
    let one = 0;
    let two = 0;
    subscribeDrawer("m-1", () => {
      one += 1;
    });
    subscribeDrawer("m-2", () => {
      two += 1;
    });
    openDrawer("m-1");
    assert.deepEqual([one, two], [1, 0]);
  });

  it("stops telling a subscriber that has left", () => {
    let told = 0;
    const leave = subscribeDrawer("m-1", () => {
      told += 1;
    });
    openDrawer("m-1");
    leave();
    hideDrawer("m-1");
    assert.equal(told, 1);
  });

  it("tells every subscriber, even one that leaves while being told", () => {
    const told: string[] = [];
    const leaveFirst = subscribeDrawer("m-1", () => {
      told.push("first");
      leaveFirst();
    });
    subscribeDrawer("m-1", () => {
      told.push("second");
    });
    openDrawer("m-1");
    hideDrawer("m-1");
    assert.deepEqual(told, ["first", "second", "second"]);
  });

  it("tells subscribers when every drawer is forgotten, so they read it again", () => {
    let told = 0;
    subscribeDrawer("m-1", () => {
      told += 1;
    });
    openDrawer("m-1");
    resetDrawerStates();
    assert.equal(told, 2);
    assert.deepEqual(getDrawerState("m-1"), CLOSED);
  });
});

describe("the count of running shells", () => {
  it("is held for the trigger and changes with what the daemon last said", () => {
    setRunningCount("m-1", 3);
    assert.equal(getDrawerState("m-1").running, 3);
    setRunningCount("m-1", 0);
    assert.equal(getDrawerState("m-1").running, 0);
    setRunningCount("m-1", null);
    assert.equal(getDrawerState("m-1").running, null);
  });

  it("is never written to the browser", () => {
    setRunningCount("m-1", 3);
    assert.equal(storedText(), null);
    commitDrawerHeight("m-1", 300);
    setActiveTerminal("m-1", "t-1");
    setRunningCount("m-1", 4);
    assert.deepEqual(Object.keys(stored()["m-1"] ?? {}).sort(), ["at", "h", "tab"]);
    assert.ok(!(storedText() ?? "").includes("running"));
  });

  it("is unknown again after a reload", () => {
    commitDrawerHeight("m-1", 300);
    setRunningCount("m-1", 3);
    reload();
    assert.equal(getDrawerState("m-1").running, null);
  });
});
