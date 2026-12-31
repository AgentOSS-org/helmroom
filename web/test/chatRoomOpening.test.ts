import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { ComponentProps } from "react";
import type { ChatMessage } from "../src/api/types";
import { installFakeDom, type FakeElement } from "./helpers/fakeDom";
import { CONNECTED_PLAN, makeMessage, makeMission } from "./helpers/fixtures";
import { installRenderCounter } from "./helpers/renderCounter";

// why: a room of twenty-five long messages took several frames to draw, and the click showed nothing until the last
// was done; it now shows its newest messages first, and the others come above them before anyone can scroll there

const win = installFakeDom();
const renders = installRenderCounter();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { ChatRoom } = await import("../src/components/ChatRoom");
const { OPENING_ROWS } = await import("../src/lib/openingTail");
const { resetRoomUi, setRoomUi } = await import("../src/lib/roomUiState");
renders.watch("ChatRoom", ChatRoom);
type RoomProps = ComponentProps<typeof ChatRoom>;

const mounted: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
  resetRoomUi();
});

function talk(missionId: string, count: number, from = 1): ChatMessage[] {
  return Array.from({ length: count }, (_, i) =>
    makeMessage(`${missionId}-${from + i}`, missionId, {
      body: `line ${from + i};`,
      created_at: 1_800_000_000 + from + i,
    }),
  );
}

/** A room whose list is `rowPx` high per message in a window of `viewPx`, both set before anything is drawn. */
async function openRoom(messages: readonly ChatMessage[], over: Partial<RoomProps> = {}, viewPx = 600, rowPx = 100) {
  const done = async () => {};
  const noop = () => {};
  let olderReads = 0;
  const base = {
    project: null,
    mission: makeMission("m-1"),
    activeWorker: null,
    captains: [],
    missionCrew: [],
    breadcrumbs: [],
    messages,
    messagesRoomKey: "m-1:captain",
    hasMoreMessages: false,
    onLoadOlderMessages: async () => void (olderReads += 1),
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
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const rows = () => host.querySelectorAll(".chat-thread .msg-row").length;
  const proto = Object.getPrototypeOf(host) as object;
  const saved = Object.getOwnPropertyDescriptors(proto);
  const isList = (el: FakeElement) => el.className.split(" ").includes("chat-scroll");
  Object.defineProperty(proto, "clientHeight", {
    configurable: true,
    get(this: FakeElement) {
      return isList(this) ? viewPx : 0;
    },
  });
  Object.defineProperty(proto, "scrollHeight", {
    configurable: true,
    get(this: FakeElement) {
      return isList(this) ? Math.max(viewPx, rows() * rowPx) : 0;
    },
  });
  const root = createRoot(host as unknown as Element);
  const draw = (next: Partial<RoomProps> = {}) =>
    act(async () => root.render(createElement(ChatRoom, { ...base, ...over, ...next } as RoomProps)));
  mounted.push(async () => {
    await act(async () => root.unmount());
    host.remove();
    for (const key of ["clientHeight", "scrollHeight"]) {
      Object.defineProperty(proto, key, saved[key]!);
    }
  });
  await draw();
  return {
    draw,
    rows,
    olderReads: () => olderReads,
    text: () => host.querySelector(".chat-thread")?.textContent ?? "",
    list: () => host.querySelector(".chat-scroll")!,
    frame: () => act(async () => win.runFrames()),
  };
}

describe("opening a room", () => {
  it("shows its ten newest messages in the first frame, and the rest of the window right after", async () => {
    renders.reset();
    const room = await openRoom(talk("m-1", 30));
    assert.equal(room.rows(), OPENING_ROWS);
    assert.ok(room.text().includes("line 30;") && room.text().includes("line 21;"));
    assert.ok(!room.text().includes("line 20;"));
    assert.equal(renders.count("ChatRoom"), 1);
    await room.frame();
    assert.equal(room.rows(), 25);
    assert.ok(room.text().includes("line 6;"));
    assert.equal(renders.count("ChatRoom"), 2, "one more draw, and no other");
  });

  it("stays at the newest message while the older ones come in above", async () => {
    const room = await openRoom(talk("m-1", 30));
    const list = room.list();
    const atEnd = () => list.scrollTop >= list.scrollHeight - list.clientHeight;
    assert.ok(atEnd(), `${list.scrollTop} of ${list.scrollHeight}`);
    await room.frame();
    assert.equal(list.scrollHeight, 2_500);
    assert.ok(atEnd(), `${list.scrollTop} of ${list.scrollHeight}`);
  });

  it("draws the whole window at once when ten messages would leave part of the screen empty", async () => {
    const room = await openRoom(talk("m-1", 30), {}, 1_200, 40);
    assert.equal(room.rows(), 25, "before any frame has passed");
  });

  it("draws a room of a few messages more than ten whole, since two draws would cost more", async () => {
    renders.reset();
    const room = await openRoom(talk("m-1", 13));
    assert.equal(room.rows(), 13);
    await room.frame();
    assert.equal(renders.count("ChatRoom"), 1);
  });

  it("keeps the room whole from then on, however many messages arrive", async () => {
    const room = await openRoom(talk("m-1", 14));
    assert.equal(room.rows(), 14);
    await room.draw({ messages: talk("m-1", 24) });
    assert.equal(room.rows(), 24);
    await room.draw({ messages: talk("m-1", 40) });
    assert.equal(room.rows(), 25);
  });

  it("draws everything at once for a reader who left the room further up", async () => {
    await act(async () => setRoomUi("m-1:captain", "windowStartId", "m-1-3"));
    const room = await openRoom(talk("m-1", 30));
    assert.ok(room.text().includes("line 3;"));
    assert.equal(room.rows(), 28);
  });

  it("asks for older messages by itself only when those it has do not fill the screen, and only once", async () => {
    const half = await openRoom(talk("m-1", 4), { hasMoreMessages: true });
    assert.equal(half.olderReads(), 1);
    await half.draw({ messages: talk("m-1", 5), hasMoreMessages: true });
    assert.equal(half.olderReads(), 1);
    await mounted.pop()!();
    const full = await openRoom(talk("m-1", 30), { hasMoreMessages: true });
    await full.frame();
    assert.equal(full.olderReads(), 0);
    await mounted.pop()!();
    const all = await openRoom(talk("m-1", 4));
    assert.equal(all.olderReads(), 0);
  });
});
