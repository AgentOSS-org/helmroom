import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import { FakeEvent, installFakeDom, type FakeElement } from "./helpers/fakeDom";
import { makeMessage } from "./helpers/fixtures";

const win = installFakeDom();
const { act, createElement, useEffect, useState } = await import("react");
const { createRoot } = await import("react-dom/client");
const { ROOM_PANES, RoomPanes, nextPanes } = await import("../src/components/RoomPanes");
const { createRoomStore } = await import("../src/lib/roomStore");
const { setRoomUi } = await import("../src/lib/roomUiState");
type Panes = ReturnType<typeof nextPanes>;

const shape = (panes: Panes) => panes.map((p) => `${p.roomKey}#${p.slot}`);

describe("nextPanes", () => {
  const go = (prev: Panes, key: string | null, keeps: (k: string) => boolean = () => true) =>
    nextPanes(prev, key, `room ${key}`, keeps);

  it("keeps the last six rooms, the one on screen first, and gives the oldest one's place to the next", () => {
    let panes: Panes = [];
    for (const key of ["a", "b", "c", "d", "e", "f"]) {
      panes = go(panes, key);
    }
    assert.deepEqual(shape(panes), ["f#5", "e#4", "d#3", "c#2", "b#1", "a#0"]);
    panes = go(panes, "g");
    assert.deepEqual(shape(panes), ["g#0", "f#5", "e#4", "d#3", "c#2", "b#1"]);
    assert.equal(ROOM_PANES, 6);
  });

  it("brings a kept room back in its own place, and leaves the drawing of the others as it was", () => {
    const before = go(go([], "a"), "b");
    const after = nextPanes(before, "a", "a drawn anew", () => true);
    assert.deepEqual(shape(after), ["a#0", "b#1"]);
    assert.equal(after[0]!.room, "a drawn anew");
    assert.equal(after[1], before[0], "a room out of sight is not drawn again");
  });

  it("lets go of a room that may not stay", () => {
    const three = go(go(go([], "a"), "b"), "c");
    assert.deepEqual(shape(go(three, "d", (k) => k !== "c")), ["d#2", "b#1", "a#0"]);
    assert.deepEqual(shape(go(three, "c", (k) => k !== "a")), ["c#2", "b#1"]);
  });

  it("puts every room out of sight while something else is shown", () => {
    const two = go(go([], "a"), "b");
    assert.deepEqual(shape(go(two, null)), ["b#1", "a#0"]);
    assert.deepEqual(shape(go(go(two, null), "a")), ["a#0", "b#1"]);
  });
});

const mounted: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
});

/** A page whose room pane shows one of several small rooms, each with a message box and a shortcut. */
async function openPage() {
  const rooms = createRoomStore();
  const keys: string[] = [];
  const running = new Set<string>();
  const mounts: string[] = [];

  function Room({ roomKey }: { readonly roomKey: string }) {
    const [mount] = useState(() => {
      mounts.push(roomKey);
      return mounts.length;
    });
    useEffect(() => {
      running.add(roomKey);
      const onKey = () => void keys.push(roomKey);
      win.document.addEventListener("keydown", onKey as never);
      return () => {
        running.delete(roomKey);
        win.document.removeEventListener("keydown", onKey as never);
      };
    }, [roomKey]);
    return createElement(
      "section",
      { className: "chat-pane", "data-room": roomKey, "data-mount": mount },
      createElement("div", { className: "chat-scroll" }),
      createElement("textarea", { className: "composer-input" }),
    );
  }

  const host = win.document.createElement("div");
  host.className = "room-stage";
  win.document.body.appendChild(host);
  const root = createRoot(host as unknown as Element);
  const open = async (roomKey: string | null) => {
    if (roomKey !== null && rooms.get(roomKey) === null) {
      rooms.put(roomKey, { messages: [makeMessage(`c-${roomKey}`, "m")], hasMore: false });
    }
    rooms.open(roomKey ?? "");
    await act(async () =>
      root.render(
        createElement(RoomPanes, { rooms, roomKey, children: createElement(Room, { roomKey: roomKey ?? "" }) }),
      ),
    );
  };
  mounted.push(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const pane = (roomKey: string): FakeElement | null => host.querySelector(`[data-room="${roomKey}"]`);
  return {
    rooms,
    open,
    pane,
    host,
    running,
    keys,
    mounts,
    hidden: (roomKey: string) => pane(roomKey)?.style.display === "none",
    box: (roomKey: string) => pane(roomKey)!.querySelector(".composer-input")!,
    root,
  };
}

describe("the rooms kept drawn", () => {
  it("come back as they were left: the same elements, scrolled to the same place", async () => {
    const page = await openPage();
    await page.open("a");
    const pane = page.pane("a")!;
    pane.querySelector(".chat-scroll")!.scrollTop = 420;
    await page.open("b");
    assert.equal(page.pane("a"), pane);
    assert.ok(page.hidden("a") && !page.hidden("b"));
    await page.open("a");
    assert.equal(page.pane("a"), pane);
    assert.ok(!page.hidden("a") && page.hidden("b"));
    assert.equal(pane.querySelector(".chat-scroll")!.scrollTop, 420);
    assert.equal(page.mounts.length, 2, "neither room was built twice");
  });

  it("are six at most", async () => {
    const page = await openPage();
    for (const key of ["a", "b", "c", "d", "e", "f", "g", "h"]) {
      await page.open(key);
      assert.ok(page.host.querySelectorAll(".chat-pane").length <= 6);
    }
    assert.ok(page.pane("a") === null && page.pane("b") === null);
    assert.ok(["c", "d", "e", "f", "g", "h"].every((key) => page.pane(key)));
  });

  it("run nothing and hear no keys while they are out of sight", async () => {
    const page = await openPage();
    for (const key of ["a", "b", "c"]) {
      await page.open(key);
      assert.deepEqual([...page.running], [key]);
    }
    win.document.dispatchEvent(new FakeEvent("keydown", { key: "b" }));
    assert.deepEqual(page.keys, ["c"]);
    await page.open(null);
    assert.deepEqual([...page.running], []);
    assert.ok(page.hidden("c"));
  });

  it("each stand in one place in the page, with only the room on screen marked as here", async () => {
    const page = await openPage();
    for (const key of ["a", "b", "c"]) {
      await page.open(key);
    }
    const order = () => page.host.querySelectorAll(".chat-pane").map((el) => el.getAttribute("data-room"));
    for (const key of ["a", "b", "c", "a"]) {
      await page.open(key);
      assert.deepEqual(order(), ["a", "b", "c"], "a browser lays out again what is moved");
      const here = page.host.querySelectorAll('.room-pane[data-place="here"] .chat-pane');
      assert.deepEqual(here.map((el) => el.getAttribute("data-room")), [key]);
    }
    await page.open(null);
    assert.equal(page.host.querySelectorAll('.room-pane[data-place="away"]').length, 3);
  });

  it("are hidden by their frame alone where the browser can remember their layout", async () => {
    const asked: string[] = [];
    (globalThis as { CSS?: unknown }).CSS = {
      supports: (property: string, value: string) => asked.push(`${property}: ${value}`) > 0,
    };
    try {
      const page = await openPage();
      await page.open("a");
      await page.open("b");
      assert.ok(!page.hidden("a"), "nothing makes the browser forget the layout");
      assert.equal(page.pane("a")!.parentElement!.getAttribute("data-place"), "away");
      assert.deepEqual([...page.running], ["b"], "and the room still runs nothing");
      await page.open("a");
      assert.ok(!page.hidden("a") && !page.hidden("b"));
      assert.equal(page.pane("b")!.parentElement!.getAttribute("data-place"), "away");
      assert.deepEqual([...new Set(asked)], ["content-visibility: hidden"]);
    } finally {
      delete (globalThis as { CSS?: unknown }).CSS;
    }
  });

  it("let go of the keyboard, so that no key presses something out of sight", async () => {
    const page = await openPage();
    await page.open("a");
    const scroll = page.pane("a")!.querySelector(".chat-scroll")!;
    await act(async () => scroll.focus());
    assert.equal(win.document.activeElement, scroll);
    await page.open("b");
    assert.notEqual(win.document.activeElement, scroll);
    assert.notEqual(win.document.activeElement, page.box("b"));
  });

  it("hand the keyboard to the new room's message box only when it was in the old one's", async () => {
    const page = await openPage();
    await page.open("a");
    await page.open("b");
    assert.notEqual(win.document.activeElement, page.box("b"));
    await act(async () => page.box("b").focus());
    await page.open("a");
    assert.equal(win.document.activeElement, page.box("a"));
  });

  it("keep their messages when the store has to let others go", async () => {
    const page = await openPage();
    await page.open("a");
    await page.open("b");
    assert.ok(page.rooms.isKept("a") && page.rooms.isKept("b"));
    for (const key of ["c", "d", "e", "f", "g"]) {
      await page.open(key);
    }
    assert.ok(!page.rooms.isKept("a"));
    await act(async () => page.root.unmount());
    assert.ok(!page.rooms.isKept("c"), "and none is kept once the console is gone");
  });

  it("do not include one with a long history drawn, or with a question open", async () => {
    const page = await openPage();
    await page.open("long");
    await act(async () => setRoomUi("long", "drawnRows", 76));
    await page.open("asked");
    assert.equal(page.pane("long"), null);
    await act(async () => setRoomUi("asked", "killModalMode", "kill"));
    await page.open("b");
    assert.equal(page.pane("asked"), null);
    await act(async () => setRoomUi("b", "drawnRows", 75));
    await page.open("c");
    assert.ok(page.pane("b"));
  });

  it("do not include one whose messages were let go", async () => {
    const page = await openPage();
    await page.open("a");
    page.rooms.forget((key) => key === "a");
    await page.open("b");
    assert.equal(page.pane("a"), null);
  });
});
