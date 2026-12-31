import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { ComponentProps } from "react";
import type { ViewportAnchorOptions } from "../src/lib/scrollAnchor";
import { FakeEvent, FakeTextControl, installFakeDom, typeText, type FakeElement } from "./helpers/fakeDom";
import { CONNECTED_PLAN, makeMessage, makeMission, makeWorker } from "./helpers/fixtures";
import { installRenderCounter } from "./helpers/renderCounter";
import { fakeDrawer } from "./helpers/stubTerminalDrawer";

// why: React looks at the document once, as it loads, so the test document has to be in place first
const win = installFakeDom();
const renders = installRenderCounter();
const { act, createElement, useRef } = await import("react");
const { createRoot } = await import("react-dom/client");
const { ChatComposer, ChatRoom } = await import("../src/components/ChatRoom");
const { getRoomDraft, setRoomDraft } = await import("../src/lib/chatComposerStore");
const { AT_NEWEST_PX, isAtNewest, keepAtNewest, settleViewportResize, useViewportResizeAnchor } = await import(
  "../src/lib/scrollAnchor"
);
const { useRoomPeople } = await import("../src/lib/useRoomPeople");
const { RoomStage } = await import("../src/terminal/RoomStage");
const { writeDrawerHeight } = await import("../src/terminal/terminalLayout");
const { getDrawerState, resetDrawerStates } = await import("../src/terminal/terminalStore");
renders.watch("ChatRoom", ChatRoom);
renders.watch("ChatComposer", ChatComposer);

type RoomProps = ComponentProps<typeof ChatRoom>;

const OPEN = "m-1";
const ROOM_KEY = `${OPEN}:captain`;

// why: a room left mounted by a failed test keeps its one-second clocks running, and the run would never end
const mounted: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
  // drafts outlive a room on purpose; each test starts with an empty box
  setRoomDraft(ROOM_KEY, "");
  win.localStorage.clear();
  resetDrawerStates();
  fakeDrawer.reset();
  Object.assign(win, { getSelection: () => null });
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

/** Runs the frames the page is waiting for, as a browser does between two events. */
function paint(): void {
  while (win.runFrame() > 0) {
    // a frame can ask for another
  }
}

/** Makes the page report a selection that starts in `anchor`, or none. */
function select(anchor: FakeElement | null, collapsed = false): void {
  Object.assign(win, {
    getSelection: () => (anchor === null ? null : { isCollapsed: collapsed, anchorNode: anchor }),
  });
}

/** The drawer's shortcut as a browser reports it. */
function chord(): FakeEvent {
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
  });
}

describe("putting a reader back at the newest message", () => {
  it("moves a list that got shorter under a reader at its end", () => {
    const list = { scrollTop: 1400, scrollHeight: 2000, clientHeight: 240 };
    assert.equal(keepAtNewest(list), true);
    assert.equal(list.scrollTop, 2000);
  });

  it("leaves a list alone that is already at its end, to within a pixel", () => {
    for (const scrollTop of [1400, 1399.5, 1400.4]) {
      const list = { scrollTop, scrollHeight: 2000, clientHeight: 600 };
      assert.equal(keepAtNewest(list), false);
      assert.equal(list.scrollTop, scrollTop);
    }
    const oneShort = { scrollTop: 1399, scrollHeight: 2000, clientHeight: 600 };
    assert.equal(keepAtNewest(oneShort), true);
  });

  it("counts a reader a few pixels short of the end as being at the newest message", () => {
    const at = (left: number) => ({ scrollTop: 1000 - 400 - left, scrollHeight: 1000, clientHeight: 400 });
    assert.equal(isAtNewest(at(0)), true);
    assert.equal(isAtNewest(at(AT_NEWEST_PX)), true);
    assert.equal(isAtNewest(at(AT_NEWEST_PX + 1)), false);
  });

  it("leaves a list alone that grew, which the browser itself keeps at its end", () => {
    const list = { scrollTop: 1760, scrollHeight: 2000, clientHeight: 600 };
    assert.equal(keepAtNewest(list), false);
    assert.equal(list.scrollTop, 1760);
  });

  it("has nothing to do for a list too short to scroll", () => {
    const list = { scrollTop: 0, scrollHeight: 300, clientHeight: 600 };
    assert.equal(keepAtNewest(list), false);
  });
});

interface ListProps {
  readonly roomKey: string;
  readonly options: ViewportAnchorOptions;
}

function List({ roomKey, options }: ListProps) {
  const ref = useRef<HTMLDivElement | null>(null);
  useViewportResizeAnchor(ref, roomKey, options);
  return createElement("div", { ref, className: "list" });
}

/** A message list on its own, 2000 pixels of messages in a 240 pixel window, with the reader 360 pixels from the end. */
async function mountList(over: Partial<ViewportAnchorOptions> = {}) {
  const asked = { pinned: 0, held: 0 };
  const guard = { current: false };
  let props: ListProps = {
    roomKey: "room-a",
    options: {
      pinned: () => {
        asked.pinned += 1;
        return true;
      },
      held: () => {
        asked.held += 1;
        return false;
      },
      guard,
      ...over,
    },
  };
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);
  const render = async () => {
    await act(async () => {
      root.render(createElement(List, props));
    });
  };
  await render();
  let live = true;
  const unmount = async () => {
    if (live) {
      live = false;
      await act(async () => {
        root.unmount();
      });
    }
    host.remove();
  };
  mounted.push(unmount);
  const list = need(host.querySelector(".list"), "the list");
  list.metrics.scrollHeight = 2000;
  list.metrics.clientHeight = 240;
  list.scrollTop = 1400;
  paint();
  return {
    list,
    asked,
    guard,
    unmount,
    async rerender(next: Partial<ListProps>): Promise<void> {
      props = { ...props, ...next };
      await render();
    },
  };
}

describe("a message list while the room changes height", () => {
  it("is put back at its newest message, with three reads and one write", async () => {
    const t = await mountList();
    t.list.layoutReads.length = 0;
    settleViewportResize();
    assert.equal(t.list.scrollTop, 2000);
    assert.equal(t.list.layoutReads.length, 3);
    assert.deepEqual(t.list.styleWrites, []);
  });

  it("marks its own scroll until the next frame, so the list does not take it for the reader's", async () => {
    const t = await mountList();
    settleViewportResize();
    assert.equal(t.guard.current, true);
    assert.equal(win.runFrame(), 1);
    assert.equal(t.guard.current, false);
  });

  it("does nothing at all when the reader is already at the end", async () => {
    const t = await mountList();
    t.list.scrollTop = 1760;
    t.list.layoutReads.length = 0;
    settleViewportResize();
    assert.equal(t.list.scrollTop, 1760);
    assert.equal(t.guard.current, false);
    assert.equal(win.runFrame(), 0);
    assert.equal(t.list.layoutReads.length, 2);
  });

  it("leaves a reader further up where they are, without measuring anything", async () => {
    const t = await mountList({ pinned: () => false });
    t.list.scrollTop = 300;
    t.list.layoutReads.length = 0;
    settleViewportResize();
    assert.equal(t.list.scrollTop, 300);
    assert.equal(t.guard.current, false);
    assert.deepEqual(t.list.layoutReads, []);
    assert.equal(t.asked.held, 0);
  });

  it("leaves the list alone while something else owns its position", async () => {
    const t = await mountList({ held: () => true });
    settleViewportResize();
    assert.equal(t.list.scrollTop, 1400);
    assert.equal(t.guard.current, false);
  });

  it("leaves the list alone while text in it is selected, and not for a selection elsewhere", async () => {
    const t = await mountList();
    select(t.list);
    settleViewportResize();
    assert.equal(t.list.scrollTop, 1400);

    select(t.list, true);
    settleViewportResize();
    assert.equal(t.list.scrollTop, 2000);

    t.list.scrollTop = 1400;
    paint();
    // text selected in the terminal is no reason to let the chat lose its last lines
    select(win.document.body);
    settleViewportResize();
    assert.equal(t.list.scrollTop, 2000);
  });

  it("asks the room as it is now, not as it was when the list was first drawn", async () => {
    const t = await mountList();
    let pinned = false;
    await t.rerender({ options: { pinned: () => pinned, held: () => false, guard: t.guard } });
    settleViewportResize();
    assert.equal(t.list.scrollTop, 1400);
    assert.equal(t.asked.pinned, 0);
    pinned = true;
    settleViewportResize();
    assert.equal(t.list.scrollTop, 2000);
  });

  it("is told once per change, also after the room it shows has changed", async () => {
    const t = await mountList();
    await t.rerender({ roomKey: "room-b" });
    settleViewportResize();
    assert.equal(t.asked.pinned, 1);
  });

  it("is no longer told once it is gone", async () => {
    const t = await mountList();
    await t.unmount();
    settleViewportResize();
    assert.equal(t.asked.pinned, 0);
  });

  it("is told in the same call that gives the drawer's row a new height, and not when the height is the same", async () => {
    const t = await mountList();
    const stage = win.document.createElement("div") as unknown as HTMLElement;
    assert.equal(writeDrawerHeight(stage, 360), true);
    assert.equal(t.asked.pinned, 1);
    assert.equal(t.list.scrollTop, 2000);
    assert.equal(writeDrawerHeight(stage, 360), false);
    assert.equal(t.asked.pinned, 1);
    assert.equal(writeDrawerHeight(stage, 361), true);
    assert.equal(t.asked.pinned, 2);
  });

  it("settles every list on the page", async () => {
    const one = await mountList();
    const two = await mountList();
    settleViewportResize();
    assert.equal(one.list.scrollTop, 2000);
    assert.equal(two.list.scrollTop, 2000);
  });
});

/** Mounts the real chat room in the center column, as the app does, with the terminal offered. */
async function mountRoom() {
  const done = async () => {};
  const noop = () => {};
  const missions = [makeMission(OPEN)];
  const workersByMission = new Map([[OPEN, [makeWorker("w-1", OPEN), makeWorker("w-2", OPEN)]]]);
  const messages = [
    makeMessage("c-1", OPEN, { body: "Please look into the build" }),
    makeMessage("c-2", OPEN, {
      relation: "agent_reply",
      sender_role: "captain",
      sender_name: "Captain m-1",
      body: "On it.",
      created_at: 1_800_000_010,
    }),
    makeMessage("c-3", OPEN, { body: "Thanks", created_at: 1_800_000_020 }),
  ];
  const stable = {
    project: null,
    liveModels: [],
    planUsage: [CONNECTED_PLAN],
    providerMode: "live",
    syncingModels: false,
    onRefreshModels: done,
    onNavigateCaptain: noop,
    onNavigateWorker: noop,
    onOpenPeerConvo: noop,
    onBack: noop,
    onOpenPlanUsage: noop,
    onSpindownWorker: done,
    onStopWorker: done,
    onDestroyWorker: done,
    onUpdateProfile: done,
    onCompactContext: done,
    onClearContext: done,
    onSendChat: done,
    onCancelTurn: done,
  } satisfies Partial<RoomProps>;
  function App() {
    const people = useRoomPeople(missions, workersByMission, OPEN, null);
    return createElement(RoomStage, {
      missionId: OPEN,
      captainName: "Captain m-1",
      enabled: true,
      theme: "dark",
      children: createElement(ChatRoom, {
        ...stable,
        mission: missions[0] ?? null,
        activeWorker: people.activeWorker,
        captains: people.captains,
        missionCrew: people.missionCrew,
        breadcrumbs: people.breadcrumbs,
        messages,
        messagesRoomKey: ROOM_KEY,
      }),
    });
  }
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);
  await act(async () => {
    root.render(createElement(App));
  });
  mounted.push(async () => {
    await act(async () => {
      root.unmount();
    });
    host.remove();
  });
  const box = host.querySelector("textarea.composer-input");
  assert.ok(box instanceof FakeTextControl);
  const list = need(host.querySelector(".chat-scroll"), "the message list");
  // 2000 pixels of messages in a 600 pixel window
  list.metrics.scrollHeight = 2000;
  list.metrics.clientHeight = 600;
  paint();
  list.scrollTop = 1400;
  return {
    host,
    box,
    list,
    /** Shows or hides the drawer with its shortcut, pressed in the message box. */
    async toggle(): Promise<void> {
      await act(async () => {
        box.dispatchEvent(chord());
      });
      await settle();
    },
    /** The reader scrolls to `top`, and the page tells the room. */
    async scrollTo(top: number): Promise<void> {
      list.scrollTop = top;
      await act(async () => {
        list.dispatchEvent(new FakeEvent("scroll", { bubbles: false, cancelable: false }));
      });
      paint();
    },
  };
}

describe("the chat room while the drawer is shown and hidden", () => {
  it("offers the terminal from the bar under its message box, and takes the button away while the drawer shows", async () => {
    const room = await mountRoom();
    const trigger = need(room.host.querySelector(".terminal-trigger"), "the terminal button");
    assert.ok(trigger.closest(".composer-bar"));
    await room.toggle();
    assert.equal(getDrawerState(OPEN).open, true);
    assert.equal(room.host.querySelector(".terminal-trigger"), null);
    assert.equal(need(room.host.querySelector(".terminal-drawer"), "the drawer").getAttribute("data-mission"), OPEN);
    await room.toggle();
    assert.ok(room.host.querySelector(".terminal-trigger"));
  });

  it("keeps the draft, the message box and every message, and draws none of them again", async () => {
    const room = await mountRoom();
    await act(async () => {
      typeText(room.box, "half a thought");
    });
    const rows = room.host.querySelectorAll(".msg-row");
    assert.equal(rows.length, 3);
    renders.reset();

    await room.toggle();
    assert.equal(getDrawerState(OPEN).open, true);
    assert.equal(room.host.querySelector("textarea.composer-input"), room.box);
    assert.equal(room.box.value, "half a thought");
    assert.equal(getRoomDraft(ROOM_KEY), "half a thought");
    assert.deepEqual(room.host.querySelectorAll(".msg-row"), rows);

    await room.toggle();
    assert.equal(getDrawerState(OPEN).open, false);
    assert.equal(room.host.querySelector("textarea.composer-input"), room.box);
    assert.equal(room.box.value, "half a thought");
    assert.deepEqual(room.host.querySelectorAll(".msg-row"), rows);

    assert.equal(renders.count("ChatRoom"), 0);
    assert.equal(renders.count("ChatComposer"), 0);
  });

  it("goes on taking keys in the message box while the drawer shows", async () => {
    const room = await mountRoom();
    await room.toggle();
    await act(async () => {
      typeText(room.box, "still here");
    });
    assert.equal(room.box.value, "still here");
    assert.equal(getRoomDraft(ROOM_KEY), "still here");
  });

  it("keeps a reader at the newest message there when the drawer takes room from the list", async () => {
    const room = await mountRoom();
    // the drawer's 360 pixels come out of the list's window
    room.list.metrics.clientHeight = 240;
    await room.toggle();
    assert.equal(room.list.scrollTop, 2000);
    paint();

    // hidden again, the window is taller and the browser itself keeps the end in view
    room.list.metrics.clientHeight = 600;
    room.list.scrollTop = 1400;
    await room.toggle();
    assert.equal(room.list.scrollTop, 1400);
  });

  it("leaves a reader further up exactly where they were", async () => {
    const room = await mountRoom();
    await room.scrollTo(300);
    room.list.metrics.clientHeight = 240;
    await room.toggle();
    assert.equal(room.list.scrollTop, 300);
    room.list.metrics.clientHeight = 600;
    await room.toggle();
    assert.equal(room.list.scrollTop, 300);
  });

  it("follows the reader back to the newest message", async () => {
    const room = await mountRoom();
    await room.scrollTo(300);
    await room.scrollTo(1400);
    room.list.metrics.clientHeight = 240;
    await room.toggle();
    assert.equal(room.list.scrollTop, 2000);
  });

  it("does not move the list while text in it is being selected", async () => {
    const room = await mountRoom();
    select(room.list);
    room.list.metrics.clientHeight = 240;
    await room.toggle();
    assert.equal(room.list.scrollTop, 1400);
  });
});
