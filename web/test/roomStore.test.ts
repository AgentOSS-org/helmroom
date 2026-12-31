import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { ChatMessage, SseEventPayload } from "../src/api/types";
import { mergeNewest } from "../src/lib/chatMerge";
import {
  CHAT_OPEN_SIZE,
  CHAT_PAGE_SIZE,
  CHAT_TAIL_SIZE,
  chatEventTouchesRoom,
  createChatReader,
  type RoomRef,
} from "../src/lib/chatReader";
import { ROOM_STORE_LIMITS, createRoomStore, messageBytes } from "../src/lib/roomStore";
import { makeMessage } from "./helpers/fixtures";

const MIB = 1024 * 1024;

function messages(count: number, from = 0, body = "hello"): ChatMessage[] {
  return Array.from({ length: count }, (_, i) =>
    makeMessage(`c-${from + i}`, "m-1", { body, created_at: 1_800_000_000 + from + i }),
  );
}
const page = (list: readonly ChatMessage[], hasMore = false) => ({ messages: list, hasMore });
const ids = (list: readonly ChatMessage[] | undefined) => (list ?? []).map((m) => m.id);

describe("the room store", () => {
  it("counts two bytes a character and 256 for the rest of a message", () => {
    assert.equal(messageBytes(makeMessage("c", "m-1", { body: "x".repeat(1000) })), 2256);
    const store = createRoomStore();
    store.put("a", page(messages(3, 0, "abcd")));
    assert.equal(store.bytes, 3 * 264);
    store.put("a", page(messages(1, 0, "abcd")));
    assert.equal(store.bytes, 264, "a room that is replaced is counted once");
    store.forget((key) => key === "a");
    assert.equal(store.bytes, 0);
  });

  it("is limited to 8 MiB in all, and 2 MiB and 256 messages a room", () => {
    assert.deepEqual(ROOM_STORE_LIMITS, {
      totalBytes: 8 * MIB,
      roomBytes: 2 * MIB,
      roomMessages: 256,
    });
  });

  it("keeps a room's newest messages when it is over a limit, and says older ones exist", () => {
    const store = createRoomStore();
    store.put("a", page(messages(400)));
    assert.equal(store.get("a")?.messages.length, 256);
    assert.equal(store.get("a")?.messages.at(-1)?.id, "c-399");
    assert.equal(store.get("a")?.hasMore, true);
    // half a MiB each: four fit in 2 MiB only without their other fields, so three stay
    store.put("b", page(messages(6, 0, "x".repeat(MIB / 4))));
    assert.deepEqual(ids(store.get("b")?.messages), ["c-3", "c-4", "c-5"]);
    assert.ok(store.get("b")!.bytes <= 2 * MIB);
  });

  it("lets the rooms used longest ago go first, and never holds more than 8 MiB", () => {
    const store = createRoomStore();
    const big = () => page(messages(1, 0, "x".repeat(MIB - 200)));
    for (const key of ["a", "b", "c", "d"]) {
      store.put(key, big());
    }
    assert.equal(store.size, 4);
    store.open("a");
    store.open("b");
    store.put("e", big());
    assert.ok(store.bytes <= 8 * MIB);
    assert.deepEqual(
      ["a", "b", "c", "d", "e"].filter((key) => store.get(key) !== null),
      ["a", "b", "d", "e"],
      "c was used longest ago",
    );
  });

  it("never lets the open room go or cuts it, and cuts it to size once it is left", () => {
    const store = createRoomStore();
    store.open("open");
    store.put("open", page(messages(5, 0, "x".repeat(MIB))));
    assert.ok(store.bytes > 8 * MIB, "the open room alone is over the limit");
    store.put("other", page(messages(1)));
    assert.equal(store.get("open")?.messages.length, 5);
    assert.equal(store.get("other"), null, "everything else makes room for it");
    store.open("next");
    assert.equal(store.get("open"), null, "one message of it is larger than a room may be");
    store.open("long");
    store.put("long", page(messages(300)));
    assert.equal(store.get("long")?.messages.length, 300);
    store.open("next");
    assert.equal(store.get("long")?.messages.length, 256);
  });

  it("tells only those who show the room that changed", () => {
    const store = createRoomStore();
    const told: string[] = [];
    store.subscribe("a", () => told.push("a"));
    const stop = store.subscribe("b", () => told.push("b"));
    store.put("a", page(messages(1)));
    store.put("b", page(messages(1)));
    const held = store.get("b")!;
    store.put("b", { messages: held.messages, hasMore: held.hasMore });
    assert.deepEqual(told, ["a", "b"], "the same messages again are no change");
    stop();
    store.setLoadingOlder("b", true);
    assert.equal(store.get("b")?.loadingOlder, true);
    assert.deepEqual(told, ["a", "b"]);
  });
});

describe("laying the newest messages over the held ones", () => {
  it("adds what is new and keeps every held message as the same object", () => {
    const held = page(messages(20), true);
    const next = [...messages(6, 14), ...messages(2, 20)];
    const merged = mergeNewest(held, page(next, true));
    assert.deepEqual(ids(merged?.messages), ids(messages(22)));
    assert.equal(merged?.messages[17], held.messages[17]);
    assert.equal(merged?.hasMore, true);
  });

  it("returns the held list itself when nothing is new", () => {
    const held = page(messages(20), true);
    assert.equal(mergeNewest(held, page(messages(8, 12), true))?.messages, held.messages);
  });

  it("answers null when messages may be missing in between", () => {
    assert.equal(mergeNewest(page(messages(20), true), page(messages(8, 40), true)), null);
  });

  it("takes a page that is the whole room as it is, so a cleared room is empty again", () => {
    assert.deepEqual(mergeNewest(page(messages(20), true), page([])), page([]));
    assert.deepEqual(ids(mergeNewest(page(messages(20)), page(messages(3, 17)))?.messages), ["c-17", "c-18", "c-19"]);
  });
});

const ROOM: RoomRef = { missionId: "m-1", workerId: null };

/** A daemon with one room whose messages the test adds to, and answers that come when told to. */
function fakeRoom(count: number) {
  const store = createRoomStore();
  let all = messages(count);
  let open = "m-1:captain";
  const limits: number[] = [];
  const waiting: (() => void)[] = [];
  const reader = createChatReader({
    store,
    isOpen: (key) => key === open,
    // a daemon up to 1.3.0, which takes no notice of `afterId`
    read: (_room, { limit }) => {
      limits.push(limit);
      return new Promise((resolve) => {
        waiting.push(() => resolve({ messages: all.slice(-limit), has_more: all.length > limit }));
      });
    },
  });
  const settle = async () => {
    for (let i = 0; i < 20; i += 1) {
      await Promise.resolve();
    }
  };
  const answer = async () => {
    waiting.shift()?.();
    await settle();
  };
  return {
    store,
    reader,
    limits,
    /** Opens the room, and lets the reader find out that this daemon knows no `afterId`. */
    async load() {
      for (let i = 0; i < 2; i += 1) {
        void reader.refresh(ROOM);
        await answer();
      }
      limits.length = 0;
    },
    say(n: number) {
      all = [...all, ...messages(n, all.length)];
    },
    leave: () => void (open = "elsewhere"),
    answer,
    inFlight: () => waiting.length,
    shown: () => store.get("m-1:captain")?.messages ?? [],
  };
}

describe("reading a room of an older daemon after something was said in it", () => {
  it("opens a room with a page, and reads only the newest 8 from then on", async () => {
    const room = fakeRoom(100);
    await room.load();
    assert.equal(room.shown().length, CHAT_PAGE_SIZE);
    room.say(1);
    void room.reader.refresh(ROOM);
    await room.answer();
    assert.deepEqual(room.limits, [CHAT_TAIL_SIZE]);
    assert.equal(room.shown().length, CHAT_PAGE_SIZE + 1);
    assert.equal(room.shown().at(-1)?.id, "c-100");
  });

  it("has one read under way at a time, and one more for everything said meanwhile", async () => {
    const room = fakeRoom(100);
    await room.load();
    for (let i = 0; i < 5; i += 1) {
      room.say(1);
      void room.reader.refresh(ROOM);
      assert.equal(room.inFlight(), 1);
    }
    await room.answer();
    assert.equal(room.inFlight(), 1, "one further read for the four that came during the first");
    await room.answer();
    assert.equal(room.inFlight(), 0);
    assert.deepEqual(room.limits, [CHAT_TAIL_SIZE, CHAT_TAIL_SIZE]);
    assert.equal(room.shown().at(-1)?.id, "c-104");
  });

  it("reads a whole page when the newest 8 do not reach the messages it has", async () => {
    const room = fakeRoom(100);
    await room.load();
    room.say(20);
    void room.reader.refresh(ROOM);
    await room.answer();
    await room.answer();
    assert.deepEqual(room.limits, [CHAT_TAIL_SIZE, CHAT_PAGE_SIZE]);
    assert.deepEqual(ids(room.shown()), ids(messages(80, 40)), "nothing is missing in between");
  });

  it("starts over from the newest page when even a page does not reach back far enough", async () => {
    const room = fakeRoom(100);
    await room.load();
    room.say(200);
    void room.reader.refresh(ROOM);
    await room.answer();
    await room.answer();
    assert.deepEqual(ids(room.shown()), ids(messages(CHAT_PAGE_SIZE, 240)));
    assert.equal(room.store.get("m-1:captain")?.hasMore, true);
    assert.equal(room.inFlight(), 0);
  });

  it("reads back to the oldest card when cards may have changed where they stand", async () => {
    const room = fakeRoom(100);
    await room.load();
    const card = { id: "k-1" } as NonNullable<ChatMessage["card"]>;
    const held = room.store.get("m-1:captain")!;
    room.store.put("m-1:captain", {
      ...held,
      messages: held.messages.map((m, i) => (i === 40 ? { ...m, card } : m)),
    });
    void room.reader.refresh(ROOM, "cards");
    await room.answer();
    assert.deepEqual(room.limits, [20]);
  });

  it("drops the further read of a room that was left meanwhile", async () => {
    const room = fakeRoom(100);
    void room.reader.refresh(ROOM);
    void room.reader.refresh(ROOM);
    room.leave();
    await room.answer();
    assert.equal(room.inFlight(), 0);
    assert.deepEqual(room.limits, [CHAT_OPEN_SIZE]);
  });
});

describe("which chat events can have changed the open room", () => {
  const event = (over: Partial<SseEventPayload>): SseEventPayload =>
    ({ kind: "chat.message", seq: 1, workspace_id: "default", mission_id: "m-1", worker_id: null, ...over }) as SseEventPayload;
  const captainRoom = { missionId: "m-1", workerId: null, agentName: "Ada" };
  const crewRoom = { missionId: "m-1", workerId: "w-1", agentName: "Grace" };

  it("are those sent to that room", () => {
    assert.equal(chatEventTouchesRoom(event({}), captainRoom), true);
    assert.equal(chatEventTouchesRoom(event({ worker_id: "w-1" }), crewRoom), true);
    assert.equal(chatEventTouchesRoom(event({ worker_id: "w-2" }), crewRoom), false);
    assert.equal(chatEventTouchesRoom(event({ worker_id: "w-2" }), captainRoom), false);
    assert.equal(chatEventTouchesRoom(event({ mission_id: "m-2" }), captainRoom), false);
  });

  it("and those the room's own agent sent elsewhere, which leave a copy in its room", () => {
    const fromCaptain = event({ worker_id: "w-2", actor_type: "captain", actor_id: "captain:m-1" });
    assert.equal(chatEventTouchesRoom(fromCaptain, captainRoom), true);
    assert.equal(chatEventTouchesRoom(fromCaptain, crewRoom), false);
    const fromCrew = event({ actor_type: "worker", actor_id: "worker:w-1" });
    assert.equal(chatEventTouchesRoom(fromCrew, crewRoom), true);
    const byName = event({ actor_type: "worker", actor_id: "Grace" });
    assert.equal(chatEventTouchesRoom(byName, crewRoom), true);
  });

  it("and any that does not say where it went", () => {
    assert.equal(chatEventTouchesRoom(null, captainRoom), true);
    const { mission_id: _gone, ...bare } = event({});
    assert.equal(chatEventTouchesRoom(bare as SseEventPayload, captainRoom), true);
  });
});
