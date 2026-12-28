import assert from "node:assert/strict";
import { afterEach, beforeEach, describe, it, mock } from "node:test";
import type { PendingAttachment } from "../src/lib/pendingAttachment";

type Store = typeof import("../src/lib/chatComposerStore");

const STORAGE_KEY = "helmroom.chatDrafts.v1";

let instance = 0;
/** Loads a private copy of the store, as a freshly opened or reloaded tab would have. */
async function openTab(): Promise<Store> {
  instance += 1;
  return (await import(`../src/lib/chatComposerStore.ts?tab=${instance}`)) as Store;
}

interface FakeStorage {
  readonly data: Map<string, string>;
  /** Total characters it accepts across all values; writes beyond it throw, like a full browser store. */
  quotaChars: number;
  failReads: boolean;
  failWrites: boolean;
  writes: number;
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

function fakeStorage(initial: Record<string, string> = {}): FakeStorage {
  const storage: FakeStorage = {
    data: new Map(Object.entries(initial)),
    quotaChars: Infinity,
    failReads: false,
    failWrites: false,
    writes: 0,
    getItem(key) {
      if (storage.failReads) {
        throw new Error("SecurityError: storage is disabled");
      }
      return storage.data.get(key) ?? null;
    },
    setItem(key, value) {
      if (storage.failWrites || value.length > storage.quotaChars) {
        throw new Error("QuotaExceededError");
      }
      storage.writes += 1;
      storage.data.set(key, value);
    },
    removeItem(key) {
      if (storage.failWrites) {
        throw new Error("SecurityError: storage is disabled");
      }
      storage.data.delete(key);
    },
  };
  return storage;
}

function attachment(localId: string, previewUrl: string | null = null): PendingAttachment {
  return {
    localId,
    name: `${localId}.png`,
    mimeType: "image/png",
    sizeBytes: 10,
    previewUrl,
    status: "ready",
    uploaded: null,
    error: null,
  };
}

const globals = globalThis as { sessionStorage?: unknown };
const originalStorage = Object.getOwnPropertyDescriptor(globalThis, "sessionStorage");
const originalRevoke = URL.revokeObjectURL;

function useStorage(storage: unknown): void {
  Object.defineProperty(globalThis, "sessionStorage", {
    value: storage,
    configurable: true,
    writable: true,
  });
}

function storedDrafts(storage: FakeStorage): Record<string, string> | null {
  const raw = storage.data.get(STORAGE_KEY);
  return raw === undefined ? null : (JSON.parse(raw) as Record<string, string>);
}

let storage: FakeStorage;

beforeEach(() => {
  storage = fakeStorage();
  useStorage(storage);
  mock.timers.enable({ apis: ["setTimeout", "Date"] });
});

afterEach(() => {
  mock.timers.reset();
  URL.revokeObjectURL = originalRevoke;
  if (originalStorage) {
    Object.defineProperty(globalThis, "sessionStorage", originalStorage);
  } else {
    delete globals.sessionStorage;
  }
});

describe("drafts", () => {
  it("keeps each room's draft apart", async () => {
    const store = await openTab();
    store.setRoomDraft("m-1:captain", "to the Captain");
    store.setRoomDraft("m-1:w-1", "to a crewmate");
    store.setRoomDraft("m-2:captain", "to another Captain");
    assert.equal(store.getRoomDraft("m-1:captain"), "to the Captain");
    assert.equal(store.getRoomDraft("m-1:w-1"), "to a crewmate");
    assert.equal(store.getRoomDraft("m-2:captain"), "to another Captain");
    assert.equal(store.getRoomDraft("m-3:captain"), "");
    store.setRoomDraft("m-1:captain", "");
    assert.equal(store.getRoomDraft("m-1:captain"), "");
    assert.equal(store.getRoomDraft("m-1:w-1"), "to a crewmate");
  });

  it("tells only the listeners of the room that changed, and only on a real change", async () => {
    const store = await openTab();
    let a = 0;
    let b = 0;
    const stopA = store.subscribeRoomComposer("room-a", () => {
      a += 1;
    });
    store.subscribeRoomComposer("room-b", () => {
      b += 1;
    });
    store.setRoomDraft("room-a", "x");
    store.setRoomDraft("room-a", "x");
    store.setRoomDraft("room-a", "xy");
    assert.deepEqual([a, b], [2, 0]);
    store.setRoomDraft("room-b", "z");
    assert.deepEqual([a, b], [2, 1]);
    stopA();
    stopA();
    store.setRoomDraft("room-a", "after unsubscribing");
    assert.deepEqual([a, b], [2, 1]);
  });

  it("returns the same snapshot object until the room changes", async () => {
    const store = await openTab();
    const empty = store.getRoomComposerSnapshot("room-a");
    assert.equal(store.getRoomComposerSnapshot("room-a"), empty);
    assert.equal(store.getRoomComposerSnapshot("room-b"), empty);
    assert.deepEqual(empty, { draft: "", sending: false, attachments: [] });
    store.setRoomDraft("room-a", "hello");
    const typed = store.getRoomComposerSnapshot("room-a");
    assert.equal(typed.draft, "hello");
    assert.equal(store.getRoomComposerSnapshot("room-a"), typed);
    // another room changing does not replace this room's snapshot
    store.setRoomDraft("room-b", "other");
    store.setRoomSending("room-b", true);
    assert.equal(store.getRoomComposerSnapshot("room-a"), typed);
    store.setRoomDraft("room-a", "hello!");
    assert.notEqual(store.getRoomComposerSnapshot("room-a"), typed);
    store.setRoomDraft("room-a", "");
    assert.equal(store.getRoomComposerSnapshot("room-a"), empty);
  });

  it("ignores an empty room key", async () => {
    const store = await openTab();
    let calls = 0;
    const stop = store.subscribeRoomComposer("", () => {
      calls += 1;
    });
    store.setRoomDraft("", "lost");
    store.setRoomSending("", true);
    store.updateRoomAttachments("", () => [attachment("a")]);
    store.removeRoomAttachment("", "a");
    stop();
    assert.equal(store.getRoomDraft(""), "");
    assert.equal(store.isRoomSending(""), false);
    assert.deepEqual(store.getRoomAttachments(""), []);
    assert.equal(calls, 0);
    store.flushRoomDrafts();
    assert.equal(storedDrafts(storage), null);
  });

  it("holds a megabyte draft with emoji exactly", async () => {
    const store = await openTab();
    const big = `${"línea con acentos 😀 ".repeat(52_000)}fin`;
    assert.ok(big.length > 1_000_000);
    store.setRoomDraft("room-a", big);
    assert.equal(store.getRoomDraft("room-a"), big);
    store.flushRoomDrafts();
    const reloaded = await openTab();
    assert.equal(reloaded.getRoomDraft("room-a"), big);
  });
});

describe("the sending flag", () => {
  it("is tracked per room and reported to listeners once per change", async () => {
    const store = await openTab();
    let calls = 0;
    store.subscribeRoomComposer("room-a", () => {
      calls += 1;
    });
    assert.equal(store.isRoomSending("room-a"), false);
    store.setRoomSending("room-a", true);
    store.setRoomSending("room-a", true);
    assert.equal(store.isRoomSending("room-a"), true);
    assert.equal(store.isRoomSending("room-b"), false);
    assert.equal(store.getRoomComposerSnapshot("room-a").sending, true);
    store.setRoomSending("room-a", false);
    store.setRoomSending("room-a", false);
    assert.equal(store.isRoomSending("room-a"), false);
    assert.equal(calls, 2);
  });

  it("does not survive a reload, unlike the draft", async () => {
    const store = await openTab();
    store.setRoomDraft("room-a", "half typed");
    store.setRoomSending("room-a", true);
    store.flushRoomDrafts();
    const reloaded = await openTab();
    assert.equal(reloaded.getRoomDraft("room-a"), "half typed");
    assert.equal(reloaded.isRoomSending("room-a"), false);
  });
});

describe("attachments", () => {
  it("are kept per room and follow add, update and remove", async () => {
    const store = await openTab();
    const revoked: string[] = [];
    URL.revokeObjectURL = (url: string) => {
      revoked.push(url);
    };
    let calls = 0;
    store.subscribeRoomComposer("room-a", () => {
      calls += 1;
    });
    store.updateRoomAttachments("room-a", (prev) => [...prev, attachment("a", "blob:a"), attachment("b")]);
    store.updateRoomAttachments("room-b", (prev) => [...prev, attachment("c", "blob:c")]);
    assert.deepEqual(
      store.getRoomAttachments("room-a").map((x) => x.localId),
      ["a", "b"],
    );
    assert.deepEqual(
      store.getRoomAttachments("room-b").map((x) => x.localId),
      ["c"],
    );
    assert.equal(store.getRoomComposerSnapshot("room-a").attachments, store.getRoomAttachments("room-a"));

    // an updater that returns its input changes nothing and tells nobody
    const before = store.getRoomAttachments("room-a");
    store.updateRoomAttachments("room-a", (prev) => prev);
    assert.equal(store.getRoomAttachments("room-a"), before);
    assert.equal(calls, 1);

    store.removeRoomAttachment("room-a", "a");
    assert.deepEqual(revoked, ["blob:a"]);
    assert.deepEqual(
      store.getRoomAttachments("room-a").map((x) => x.localId),
      ["b"],
    );
    store.removeRoomAttachment("room-a", "missing");
    store.removeRoomAttachment("room-a", "b");
    assert.deepEqual(store.getRoomAttachments("room-a"), []);
    assert.deepEqual(revoked, ["blob:a"]);
    assert.deepEqual(store.getRoomComposerSnapshot("room-a"), { draft: "", sending: false, attachments: [] });
    // removing from a room that has none is harmless
    store.removeRoomAttachment("room-a", "b");
    store.removeRoomAttachment("never-used", "b");
  });

  it("are all released together, with every preview freed and every room told", async () => {
    const store = await openTab();
    const revoked: string[] = [];
    URL.revokeObjectURL = (url: string) => {
      revoked.push(url);
    };
    store.updateRoomAttachments("room-a", () => [attachment("a", "blob:a"), attachment("b", "blob:b")]);
    store.updateRoomAttachments("room-b", () => [attachment("c", "blob:c"), attachment("d")]);
    store.setRoomDraft("room-a", "keep me");
    let a = 0;
    let b = 0;
    store.subscribeRoomComposer("room-a", () => {
      a += 1;
    });
    store.subscribeRoomComposer("room-b", () => {
      b += 1;
    });
    store.revokeAllPendingAttachments();
    assert.deepEqual(revoked.sort(), ["blob:a", "blob:b", "blob:c"]);
    assert.deepEqual(store.getRoomAttachments("room-a"), []);
    assert.deepEqual(store.getRoomAttachments("room-b"), []);
    assert.deepEqual(store.getRoomComposerSnapshot("room-b").attachments, []);
    assert.equal(store.getRoomDraft("room-a"), "keep me");
    assert.ok(a >= 1 && b >= 1);
  });

  it("are not written to storage", async () => {
    const store = await openTab();
    store.updateRoomAttachments("room-a", () => [attachment("a", "blob:a")]);
    store.setRoomDraft("room-a", "text");
    store.flushRoomDrafts();
    assert.deepEqual(storedDrafts(storage), { "room-a": "text" });
  });
});

describe("saving drafts", () => {
  it("waits for a pause in typing instead of writing on every keystroke", async () => {
    const store = await openTab();
    let text = "";
    for (const ch of "hello") {
      text += ch;
      store.setRoomDraft("room-a", text);
      mock.timers.tick(100);
    }
    assert.equal(storage.writes, 0);
    mock.timers.tick(199);
    assert.equal(storage.writes, 0);
    mock.timers.tick(1);
    assert.equal(storage.writes, 1);
    assert.deepEqual(storedDrafts(storage), { "room-a": "hello" });
    mock.timers.tick(10_000);
    assert.equal(storage.writes, 1);
  });

  it("still saves every two seconds when typing never pauses", async () => {
    const store = await openTab();
    let text = "";
    for (let i = 0; i < 60; i += 1) {
      text += "x";
      store.setRoomDraft("room-a", text);
      mock.timers.tick(100);
    }
    // six seconds of typing with no 300 ms pause
    assert.ok(storage.writes >= 2 && storage.writes <= 4, `wrote ${storage.writes} times`);
    const saved = storedDrafts(storage);
    assert.ok(saved && saved["room-a"]!.length >= 40);
    mock.timers.tick(300);
    assert.deepEqual(storedDrafts(storage), { "room-a": text });
  });

  it("saves at once when asked, as it is when the page is hidden or closed", async () => {
    const store = await openTab();
    store.setRoomDraft("room-a", "about to reload");
    assert.equal(storage.writes, 0);
    store.flushRoomDrafts();
    assert.equal(storage.writes, 1);
    assert.deepEqual(storedDrafts(storage), { "room-a": "about to reload" });
    // nothing new to save: no second write now or when the timer would have fired
    store.flushRoomDrafts();
    mock.timers.tick(5000);
    assert.equal(storage.writes, 1);
  });

  it("removes a cleared draft from storage and drops the entry when none are left", async () => {
    const store = await openTab();
    store.setRoomDraft("room-a", "one");
    store.setRoomDraft("room-b", "two");
    store.flushRoomDrafts();
    store.setRoomDraft("room-a", "");
    store.flushRoomDrafts();
    assert.deepEqual(storedDrafts(storage), { "room-b": "two" });
    store.setRoomDraft("room-b", "");
    store.flushRoomDrafts();
    assert.equal(storedDrafts(storage), null);
  });

  it("brings drafts back after a reload", async () => {
    const first = await openTab();
    first.setRoomDraft("m-1:captain", "unfinished thought");
    first.setRoomDraft("m-2:w-9", "second room");
    mock.timers.tick(300);
    const second = await openTab();
    assert.equal(second.getRoomDraft("m-1:captain"), "unfinished thought");
    assert.equal(second.getRoomComposerSnapshot("m-2:w-9").draft, "second room");
    assert.equal(second.getRoomDraft("m-3:captain"), "");
  });
});

describe("damaged or unavailable storage", () => {
  it("starts empty when the stored drafts are not valid JSON", async () => {
    for (const raw of ["{not json", "", "undefined", "\u0000\u0001", '{"a":'] as const) {
      storage = fakeStorage({ [STORAGE_KEY]: raw });
      useStorage(storage);
      const store = await openTab();
      assert.equal(store.getRoomDraft("a"), "", JSON.stringify(raw));
      store.setRoomDraft("a", "works again");
      store.flushRoomDrafts();
      assert.deepEqual(storedDrafts(storage), { a: "works again" });
    }
  });

  it("starts empty when the stored value has the wrong shape", async () => {
    for (const raw of ["null", "42", '"text"', "[]", '["a","b"]', "true"]) {
      storage = fakeStorage({ [STORAGE_KEY]: raw });
      useStorage(storage);
      const store = await openTab();
      assert.equal(store.getRoomDraft("0"), "", raw);
      assert.equal(store.getRoomDraft("a"), "", raw);
    }
  });

  it("keeps the usable drafts and skips entries that are not text", async () => {
    storage = fakeStorage({
      [STORAGE_KEY]: JSON.stringify({ good: "kept", empty: "", num: 7, obj: { x: 1 }, nil: null, list: ["a"] }),
    });
    useStorage(storage);
    const store = await openTab();
    assert.equal(store.getRoomDraft("good"), "kept");
    for (const key of ["empty", "num", "obj", "nil", "list"]) {
      assert.equal(store.getRoomDraft(key), "", key);
      assert.deepEqual(store.getRoomComposerSnapshot(key), { draft: "", sending: false, attachments: [] });
    }
  });

  it("works in memory when storage cannot be read", async () => {
    storage.failReads = true;
    const store = await openTab();
    assert.equal(store.getRoomDraft("room-a"), "");
    store.setRoomDraft("room-a", "typed anyway");
    assert.equal(store.getRoomDraft("room-a"), "typed anyway");
  });

  it("works in memory when there is no storage at all", async () => {
    useStorage(undefined);
    const store = await openTab();
    store.setRoomDraft("room-a", "typed anyway");
    assert.doesNotThrow(() => store.flushRoomDrafts());
    mock.timers.tick(5000);
    assert.equal(store.getRoomDraft("room-a"), "typed anyway");
  });

  it("works in memory when every write is refused", async () => {
    storage.failWrites = true;
    const store = await openTab();
    let calls = 0;
    store.subscribeRoomComposer("room-a", () => {
      calls += 1;
    });
    store.setRoomDraft("room-a", "typed anyway");
    assert.doesNotThrow(() => store.flushRoomDrafts());
    mock.timers.tick(5000);
    assert.equal(store.getRoomDraft("room-a"), "typed anyway");
    assert.equal(calls, 1);
  });

  it("gives up the largest draft first when storage is full, and keeps the rest", async () => {
    storage.quotaChars = 5000;
    const store = await openTab();
    store.setRoomDraft("small-1", "short note");
    store.setRoomDraft("huge", "x".repeat(20_000));
    store.setRoomDraft("small-2", "another note");
    store.setRoomDraft("medium", "y".repeat(3000));
    store.flushRoomDrafts();
    assert.deepEqual(storedDrafts(storage), {
      "small-1": "short note",
      "small-2": "another note",
      medium: "y".repeat(3000),
    });
    // the draft that did not fit is still in the composer
    assert.equal(store.getRoomDraft("huge").length, 20_000);
  });

  it("does not bring back a sent draft when a later save does not fit", async () => {
    const store = await openTab();
    store.setRoomDraft("room-a", "already sent soon");
    store.flushRoomDrafts();
    assert.deepEqual(storedDrafts(storage), { "room-a": "already sent soon" });
    // room-a is sent and cleared while a pasted log in room-b no longer fits in storage
    storage.quotaChars = 100;
    store.setRoomDraft("room-b", "z".repeat(5000));
    store.setRoomDraft("room-a", "");
    store.flushRoomDrafts();
    const reloaded = await openTab();
    assert.equal(reloaded.getRoomDraft("room-a"), "");
  });

  it("clears the stored copy when nothing fits at all", async () => {
    const store = await openTab();
    store.setRoomDraft("room-a", "old");
    store.flushRoomDrafts();
    storage.quotaChars = 10;
    for (let i = 0; i < 12; i += 1) {
      store.setRoomDraft(`room-${i}`, "w".repeat(50 + i));
    }
    store.flushRoomDrafts();
    assert.equal(storedDrafts(storage), null);
    assert.equal(store.getRoomDraft("room-3").length, 53);
  });
});
