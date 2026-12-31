import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { ChatMessage, SseEventPayload } from "../src/api/types";
import {
  CHAT_OPEN_SIZE,
  CHAT_PAGE_SIZE,
  CHAT_TAIL_SIZE,
  CHAT_WARM_SIZE,
  createChatReader,
  messageInRoom,
  type ChatAsk,
  type RoomRef,
} from "../src/lib/chatReader";
import { makePendingMessage } from "../src/lib/pendingChat";
import { createRoomStore } from "../src/lib/roomStore";
import { makeMessage } from "./helpers/fixtures";

const ROOM: RoomRef = { missionId: "m-1", workerId: null };
const KEY = "m-1:captain";
const T0 = 1_800_000_000;

function message(n: number, over: Partial<ChatMessage> = {}): ChatMessage {
  return makeMessage(`c-${n}`, "m-1", { created_at: T0 + n, body: `line ${n}`, ...over });
}

/** A daemon that knows `after_id`, with one room, whose answers come when the test lets them. */
function daemonRoom(count: number) {
  const store = createRoomStore();
  let all = Array.from({ length: count }, (_, i) => message(i));
  let open = KEY;
  const asks: ChatAsk[] = [];
  const waiting: { readonly give: () => void; readonly fail: () => void }[] = [];
  const reader = createChatReader({
    store,
    isOpen: (key) => key === open,
    read: (_room, ask) => {
      asks.push(ask);
      return new Promise((resolve, reject) => {
        waiting.push({
          give: () => {
            if (ask.afterId === undefined) {
              resolve({ messages: all.slice(-ask.limit), has_more: all.length > ask.limit });
              return;
            }
            const at = all.findIndex((m) => m.id === ask.afterId);
            const newer = at === -1 ? [] : all.slice(at + 1);
            resolve({ messages: newer.slice(0, ask.limit), has_more: newer.length > ask.limit });
          },
          fail: () => reject(new Error("offline")),
        });
      });
    },
  });
  const settle = async () => {
    for (let i = 0; i < 20; i += 1) {
      await Promise.resolve();
    }
  };
  const room = {
    store,
    reader,
    asks,
    say(...messages: ChatMessage[]) {
      all = [...all, ...messages];
    },
    replaceAll(messages: readonly ChatMessage[]) {
      all = [...messages];
    },
    leave: () => void (open = "elsewhere"),
    async answer() {
      waiting.shift()?.give();
      await settle();
    },
    async fail() {
      waiting.shift()?.fail();
      await settle();
    },
    inFlight: () => waiting.length,
    ids: () => (store.get(KEY)?.messages ?? []).map((m) => m.id),
    shown: () => (store.get(KEY)?.shown ?? []).map((m) => m.body),
    /** Opens the room, and forgets the read that took. */
    async load() {
      void reader.refresh(ROOM);
      await room.answer();
      asks.length = 0;
    },
  };
  return room;
}

describe("asking for what is newer than the last message held", () => {
  it("names that message, and adds what comes back", async () => {
    const room = daemonRoom(100);
    await room.load();
    room.say(message(100), message(101));
    void room.reader.refresh(ROOM);
    await room.answer();
    assert.deepEqual(room.asks, [{ limit: CHAT_PAGE_SIZE, afterId: "c-99" }]);
    assert.deepEqual(room.ids().slice(-3), ["c-99", "c-100", "c-101"]);
    assert.equal(room.ids().length, CHAT_OPEN_SIZE + 2);
    assert.equal(room.inFlight(), 0);
  });

  it("changes nothing when a room that is opened again has nothing new", async () => {
    const room = daemonRoom(100);
    await room.load();
    const held = room.store.get(KEY);
    void room.reader.refresh(ROOM, "check");
    await room.answer();
    assert.equal(room.asks.length, 1);
    assert.equal(room.store.get(KEY), held);
  });

  it("looks once at the last few when an event said there was news and none sorts after the last message", async () => {
    const room = daemonRoom(100);
    await room.load();
    const all = Array.from({ length: 100 }, (_, i) => message(i));
    // stored late, with the time of an earlier second
    const late = message(97, { id: "late", body: "late" });
    room.replaceAll([...all.slice(0, 98), late, ...all.slice(98)]);
    void room.reader.refresh(ROOM);
    await room.answer();
    await room.answer();
    assert.deepEqual(room.asks, [
      { limit: CHAT_PAGE_SIZE, afterId: "c-99" },
      { limit: CHAT_TAIL_SIZE },
    ]);
    assert.deepEqual(room.ids().slice(-4), ["c-97", "late", "c-98", "c-99"]);
  });

  it("reads a page when more was said than one answer holds, and starts over from it", async () => {
    const room = daemonRoom(100);
    await room.load();
    room.say(...Array.from({ length: 200 }, (_, i) => message(100 + i)));
    void room.reader.refresh(ROOM);
    await room.answer();
    await room.answer();
    assert.deepEqual(room.asks, [
      { limit: CHAT_PAGE_SIZE, afterId: "c-99" },
      { limit: CHAT_PAGE_SIZE },
    ]);
    assert.equal(room.ids()[0], "c-240");
    assert.equal(room.store.get(KEY)?.hasMore, true);
  });

  it("goes back to reading the newest 8 when the daemon takes no notice of the message named", async () => {
    const store = createRoomStore();
    let all = Array.from({ length: 100 }, (_, i) => message(i));
    const asks: ChatAsk[] = [];
    const reader = createChatReader({
      store,
      isOpen: () => true,
      read: async (_room, ask) => {
        asks.push(ask);
        return { messages: all.slice(-ask.limit), has_more: all.length > ask.limit };
      },
    });
    await reader.refresh(ROOM);
    for (const n of [100, 101, 102]) {
      all = [...all, message(n)];
      await reader.refresh(ROOM);
      assert.equal(store.get(KEY)?.messages.at(-1)?.id, `c-${n}`);
    }
    assert.deepEqual(
      asks.map((a) => [a.afterId, a.limit]),
      [
        [undefined, CHAT_OPEN_SIZE],
        ["c-99", CHAT_PAGE_SIZE],
        [undefined, CHAT_TAIL_SIZE],
        [undefined, CHAT_TAIL_SIZE],
      ],
    );
    assert.equal(store.get(KEY)?.messages.length, CHAT_PAGE_SIZE + 2);
  });
});

describe("how much of a room is read", () => {
  it("is thirty messages of one that is opened, and twenty-five of one read ahead, which then opens with no read", async () => {
    const opened = daemonRoom(100);
    void opened.reader.refresh(ROOM);
    await opened.answer();
    assert.deepEqual(opened.asks, [{ limit: CHAT_OPEN_SIZE }]);

    const ahead = daemonRoom(100);
    void ahead.reader.refresh(ROOM, "check", CHAT_WARM_SIZE);
    await ahead.answer();
    assert.deepEqual(ahead.asks, [{ limit: CHAT_WARM_SIZE }]);
    assert.equal(ahead.ids().length, CHAT_WARM_SIZE);
    assert.equal(ahead.reader.isCurrent(KEY), true);
    assert.equal(ahead.store.get(KEY)?.hasMore, true, "older ones can still be asked for");
    ahead.asks.length = 0;
    ahead.say(message(100));
    void ahead.reader.refresh(ROOM);
    await ahead.answer();
    assert.deepEqual(ahead.asks, [{ limit: CHAT_PAGE_SIZE, afterId: "c-99" }], "and is brought up to date as any other");
  });

  it("is a whole page after a gap in the live events, however few messages the room was opened with", async () => {
    const room = daemonRoom(100);
    await room.load();
    void room.reader.refresh(ROOM, "page");
    await room.answer();
    assert.deepEqual(room.asks, [{ limit: CHAT_PAGE_SIZE }]);
    assert.equal(room.ids().length, CHAT_PAGE_SIZE);
  });

  it("is enough of a short room whatever its length, and not of a long one cut down to a few messages", () => {
    const room = daemonRoom(100);
    const last = (n: number) => Array.from({ length: n }, (_, i) => message(100 - n + i));
    room.store.put(KEY, { messages: last(3), hasMore: false });
    assert.equal(room.reader.isCurrent(KEY), true);
    room.store.put(KEY, { messages: last(CHAT_WARM_SIZE - 1), hasMore: true });
    assert.equal(room.reader.isCurrent(KEY), false);
    room.store.put(KEY, { messages: last(CHAT_WARM_SIZE), hasMore: true });
    assert.equal(room.reader.isCurrent(KEY), true);
    room.reader.missed("messages");
    assert.equal(room.reader.isCurrent(KEY), false);
  });
});

describe("messages that arrive on their own", () => {
  it("go to the end of their room with no read", async () => {
    const room = daemonRoom(100);
    await room.load();
    assert.equal(room.reader.add(KEY, message(100)), true);
    assert.equal(room.reader.add(KEY, message(100)), true);
    assert.deepEqual(room.ids().slice(-2), ["c-99", "c-100"]);
    assert.equal(room.asks.length, 0);
    assert.equal(room.reader.isCurrent(KEY), true);
  });

  it("are nobody's concern in a room that is not held", () => {
    const room = daemonRoom(10);
    assert.equal(room.reader.add("m-9:captain", message(1)), false);
    assert.equal(room.store.get("m-9:captain"), null);
  });

  it("are kept when they come during a read whose answer was made before them", async () => {
    const room = daemonRoom(100);
    void room.reader.refresh(ROOM);
    // the answer is on its way without this message
    assert.equal(room.reader.add(KEY, message(100)), true);
    await room.answer();
    assert.equal(room.ids().at(-1), "c-100");
    assert.equal(room.ids().length, CHAT_OPEN_SIZE + 1);
    room.say(message(100));
    void room.reader.refresh(ROOM, "page");
    room.reader.add(KEY, message(101));
    await room.answer();
    assert.deepEqual(room.ids().slice(-3), ["c-99", "c-100", "c-101"]);
    assert.equal(room.inFlight(), 0, "no second read to look for a gap that is not there");
  });

  it("take the place of a card that was answered", async () => {
    const room = daemonRoom(100);
    await room.load();
    const card = { id: "k-1", status: "open", updated_at: 1 } as NonNullable<ChatMessage["card"]>;
    room.reader.add(KEY, message(100, { card }));
    room.say(message(100, { card }));
    room.reader.add(KEY, message(101));
    room.reader.add(KEY, message(100, { card: { ...card, status: "resolved", updated_at: 2 } }));
    assert.deepEqual(room.ids().slice(-2), ["c-100", "c-101"]);
    assert.equal(room.store.get(KEY)?.messages.at(-2)?.card?.status, "resolved");
  });

  it("leave out a change to a message older than all that is held", async () => {
    const room = daemonRoom(100);
    await room.load();
    const held = room.store.get(KEY);
    room.reader.add(KEY, message(3, { body: "changed" }));
    assert.equal(room.store.get(KEY), held);
  });
});

describe("what could not come along with its event", () => {
  it("is asked for from the last message held before it, although later ones have arrived since", async () => {
    const room = daemonRoom(100);
    await room.load();
    room.say(message(100, { body: "too long to come along" }));
    room.reader.missed("messages", (key) => key === KEY);
    assert.equal(room.reader.isCurrent(KEY), false);
    room.say(message(101));
    room.reader.add(KEY, message(101));
    assert.deepEqual(room.ids().slice(-2), ["c-99", "c-101"]);
    void room.reader.refresh(ROOM, room.reader.reachOnOpen(KEY));
    await room.answer();
    assert.deepEqual(room.asks, [{ limit: CHAT_PAGE_SIZE, afterId: "c-99" }]);
    assert.deepEqual(room.ids().slice(-3), ["c-99", "c-100", "c-101"]);
    assert.equal(room.reader.isCurrent(KEY), true);
  });

  it("never leaves a hole when more is missing than a page holds", async () => {
    const room = daemonRoom(100);
    await room.load();
    room.reader.missed("messages");
    room.say(...Array.from({ length: 100 }, (_, i) => message(100 + i)));
    room.reader.add(KEY, message(199));
    void room.reader.refresh(ROOM);
    await room.answer();
    await room.answer();
    assert.deepEqual(room.ids(), Array.from({ length: CHAT_PAGE_SIZE }, (_, i) => `c-${140 + i}`));
  });

  it("is still asked for after a read that failed", async () => {
    const room = daemonRoom(100);
    await room.load();
    room.say(message(100));
    room.reader.missed("messages");
    const failed = room.reader.refresh(ROOM).catch((e: unknown) => (e as Error).message);
    await room.fail();
    assert.equal(await failed, "offline");
    room.say(message(101));
    room.reader.add(KEY, message(101));
    room.asks.length = 0;
    void room.reader.refresh(ROOM);
    await room.answer();
    assert.equal(room.asks[0]?.afterId, "c-99");
    assert.deepEqual(room.ids().slice(-3), ["c-99", "c-100", "c-101"]);
  });

  it("reaches back to the oldest card when it was a card that changed", async () => {
    const room = daemonRoom(100);
    await room.load();
    assert.equal(room.reader.reachOnOpen(KEY), "check");
    room.reader.missed("cards", (key) => key === KEY);
    assert.equal(room.reader.reachOnOpen(KEY), "cards");
    void room.reader.refresh(ROOM, "cards");
    await room.answer();
    assert.deepEqual(room.asks, [{ limit: CHAT_TAIL_SIZE }], "no card is held, so the usual few do");
    assert.equal(room.reader.reachOnOpen(KEY), "check");
  });
});

describe("a message sent from here", () => {
  const send = (body: string) => makePendingMessage({ missionId: "m-1", workerId: null, body });

  it("is shown at once, below what the room holds, and is no message to read on from", async () => {
    const room = daemonRoom(100);
    await room.load();
    room.store.say(KEY, send("hello"));
    assert.deepEqual(room.shown().slice(-2), ["line 99", "hello"]);
    void room.reader.refresh(ROOM);
    assert.equal(room.asks[0]?.afterId, "c-99");
  });

  it("keeps its row when the daemon confirms it", async () => {
    const room = daemonRoom(100);
    await room.load();
    const pending = send("hello");
    room.store.say(KEY, pending);
    room.reader.confirm(KEY, pending.id, message(100, { body: "hello" }));
    const last = room.store.get(KEY)!.shown.at(-1)!;
    assert.equal(last.id, "c-100");
    assert.equal(last.client_key, pending.id);
    assert.equal(last.sending, undefined);
    assert.equal(room.store.get(KEY)?.pending.length, 0);
  });

  it("is not shown twice when its event comes before the answer to the send", async () => {
    const room = daemonRoom(100);
    await room.load();
    const pending = send("hello");
    room.store.say(KEY, pending);
    const stored = message(100, { body: "hello" });
    room.reader.add(KEY, stored);
    assert.equal(room.shown().filter((body) => body === "hello").length, 1);
    assert.equal(room.store.get(KEY)!.shown.at(-1)?.client_key, pending.id);
    room.reader.confirm(KEY, pending.id, stored);
    assert.equal(room.shown().filter((body) => body === "hello").length, 1);
  });

  it("is not shown twice when a read brings it before the answer to the send", async () => {
    const room = daemonRoom(100);
    await room.load();
    const pending = send("hello");
    room.store.say(KEY, pending);
    room.say(message(100, { body: "hello" }));
    void room.reader.refresh(ROOM);
    await room.answer();
    assert.equal(room.shown().filter((body) => body === "hello").length, 1);
    assert.equal(room.store.get(KEY)?.pending.length, 0);
  });

  it("ends as two messages when the same words are sent twice, whichever is confirmed first", async () => {
    const room = daemonRoom(100);
    await room.load();
    const [a, b] = [send("ok"), send("ok")];
    room.store.say(KEY, a!);
    room.store.say(KEY, b!);
    const [first, second] = [100, 101].map((n) => message(n, { body: "ok" }));
    room.reader.add(KEY, first!);
    room.reader.confirm(KEY, b!.id, second!);
    room.reader.add(KEY, second!);
    room.reader.confirm(KEY, a!.id, first!);
    assert.deepEqual(room.shown().slice(-3), ["line 99", "ok", "ok"]);
    assert.deepEqual(room.ids().slice(-2), ["c-100", "c-101"]);
  });

  it("goes away again when it could not be sent", async () => {
    const room = daemonRoom(100);
    await room.load();
    const pending = send("hello");
    room.store.say(KEY, pending);
    room.store.unsay(KEY, pending.id);
    assert.equal(room.shown().at(-1), "line 99");
    assert.equal(room.store.get(KEY)?.shown, room.store.get(KEY)?.messages);
  });

  it("is shown in a room whose first read is still under way, and stays when that read lands", async () => {
    const room = daemonRoom(100);
    void room.reader.refresh(ROOM);
    const pending = send("hello");
    room.store.say(KEY, pending);
    assert.deepEqual(room.shown(), ["hello"]);
    await room.answer();
    assert.equal(room.shown().length, CHAT_OPEN_SIZE + 1);
    assert.equal(room.shown().at(-1), "hello");
  });
});

describe("the message an event brought", () => {
  const stored = message(1, { room_worker_id: "w-2" });

  it("is itself in its own room, and a copy under another id in the sender's", () => {
    const ev: SseEventPayload = {
      rooms: ["m-1:w-2", "m-1:captain"],
      message: stored,
      mirror_id: "c-1-copy",
    };
    assert.equal(messageInRoom(ev, "m-1:w-2"), stored);
    const copy = messageInRoom(ev, "m-1:captain");
    assert.equal(copy?.id, "c-1-copy");
    assert.equal(copy?.room_worker_id, null);
    assert.equal(copy?.body, stored.body);
  });

  it("is unknown in the sender's room when the event does not say the copy's id", () => {
    const ev: SseEventPayload = { rooms: ["m-1:w-2", "m-1:captain"], message: stored };
    assert.equal(messageInRoom(ev, "m-1:captain"), null);
    assert.equal(messageInRoom({ rooms: ["m-1:w-2"], body_len: 9000 }, "m-1:w-2"), null);
  });
});
