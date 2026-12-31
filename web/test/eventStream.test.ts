import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { CaptainApiError } from "../src/api/client";
import type { SseEventPayload } from "../src/api/types";
import { createEventFocus, deliverEvents, parseEventData, type LiveEventHandler } from "../src/lib/eventStream";

/** An event source that hands an event to whoever listens for its kind. */
function makeStream() {
  const listeners = new Map<string, ((e: Event) => void)[]>();
  return {
    addEventListener(type: string, listener: (e: Event) => void) {
      listeners.set(type, [...(listeners.get(type) ?? []), listener]);
    },
    send(type: string, data: unknown) {
      const e = { type, data: typeof data === "string" ? data : JSON.stringify(data) };
      for (const listener of listeners.get(type) ?? []) {
        listener(e as unknown as Event);
      }
    },
  };
}

describe("parseEventData", () => {
  it("reads a JSON object and turns anything else into null", () => {
    const read = (data: unknown) => parseEventData({ data } as unknown as Event);
    assert.deepEqual(read('{"a":1}'), { a: 1 });
    for (const bad of ["", "{", "[1]", "null", "3", undefined]) {
      assert.equal(read(bad), null, String(bad));
    }
  });
});

describe("deliverEvents", () => {
  function setup() {
    const stream = makeStream();
    const log: string[] = [];
    const take: LiveEventHandler = (ev, kind) => log.push(`${kind}:${ev?.seq ?? "?"}`);
    deliverEvents(stream, new Map([["chat.message", take], ["worker.updated", take]]), (run) => {
      log.push("(");
      run();
      log.push(")");
    });
    return { stream, log };
  }

  it("hands a single event to its handler in a pass of its own", () => {
    const { stream, log } = setup();
    stream.send("chat.message", { kind: "chat.message", seq: 4 });
    assert.deepEqual(log, ["(", "chat.message:4", ")"]);
  });

  it("hands everything in a batch to the same handlers, in order and in one pass", () => {
    const { stream, log } = setup();
    stream.send("batch", {
      seq: 9,
      events: [
        { kind: "chat.message", seq: 7 },
        { kind: "worker.updated", seq: 8 },
        { kind: "chat.message", seq: 9 },
      ] satisfies Partial<SseEventPayload>[],
    });
    assert.deepEqual(log, ["(", "chat.message:7", "worker.updated:8", "chat.message:9", ")"]);
  });

  it("passes over what it does not know in a batch, and a batch it cannot read", () => {
    const { stream, log } = setup();
    stream.send("batch", { events: [null, {}, { kind: "from.the.future" }, { kind: "chat.message", seq: 1 }] });
    stream.send("batch", "not json");
    stream.send("batch", { events: "none" });
    assert.deepEqual(log, ["(", "chat.message:1", ")"]);
  });
});

describe("createEventFocus", () => {
  /** A daemon whose answers the test gives one by one. */
  function setup() {
    const sent: string[] = [];
    const answers: { ok: () => Promise<void>; fail: (status: number) => Promise<void> }[] = [];
    const tick = () => new Promise<void>((resolve) => setImmediate(resolve));
    const focus = createEventFocus((streamId, missionId) => {
      sent.push(`${streamId}>${missionId}`);
      return new Promise<void>((resolve, reject) => {
        answers.push({
          ok: () => (resolve(), tick()),
          fail: (status) => (reject(new CaptainApiError("E", "no", "", status)), tick()),
        });
      });
    });
    return { focus, sent, answers };
  }

  it("says nothing until the stream has a name, nor when it was opened for the right Captain", () => {
    const { focus, sent } = setup();
    focus.show("m-1");
    assert.deepEqual(sent, []);
    focus.ready("s-1", "m-1");
    assert.deepEqual(sent, []);
  });

  it("is active only while there is a stream that takes what it is told", async () => {
    const { focus, answers } = setup();
    focus.show("m-1");
    assert.equal(focus.active, false);
    focus.ready("s-1", null);
    assert.equal(focus.active, true);
    await answers[0]!.fail(503);
    assert.equal(focus.active, true, "a passing failure says nothing about the next one");
    focus.show("m-2");
    await answers[1]!.fail(404);
    assert.equal(focus.active, false, "an older daemon knows no such request");
    focus.ready("s-2", "m-2");
    assert.equal(focus.active, true);
    focus.lost();
    assert.equal(focus.active, false);
  });

  it("tells the stream about a Captain opened while it was connecting", () => {
    const { focus, sent } = setup();
    focus.show("m-2");
    focus.ready("s-1", "m-1");
    assert.deepEqual(sent, ["s-1>m-2"]);
  });

  it("has one request under way, and then only one more, for the last Captain opened", async () => {
    const { focus, sent, answers } = setup();
    focus.ready("s-1", null);
    focus.show("m-1");
    focus.show("m-2");
    focus.show("m-3");
    assert.deepEqual(sent, ["s-1>m-1"]);
    await answers[0]!.ok();
    assert.deepEqual(sent, ["s-1>m-1", "s-1>m-3"]);
    await answers[1]!.ok();
    assert.equal(sent.length, 2);
  });

  for (const status of [404, 405]) {
    it(`does not ask again on a stream whose daemon answered ${status}, but does on the next`, async () => {
      const { focus, sent, answers } = setup();
      focus.ready("s-1", null);
      focus.show("m-1");
      await answers[0]!.fail(status);
      focus.show("m-2");
      assert.deepEqual(sent, ["s-1>m-1"]);
      focus.lost();
      focus.ready("s-2", "m-2");
      focus.show("m-3");
      assert.deepEqual(sent, ["s-1>m-1", "s-2>m-3"]);
    });
  }

  it("lets a passing failure be, and asks again with the next Captain", async () => {
    const { focus, sent, answers } = setup();
    focus.ready("s-1", null);
    focus.show("m-1");
    await answers[0]!.fail(503);
    assert.equal(sent.length, 1);
    focus.show("m-2");
    assert.deepEqual(sent, ["s-1>m-1", "s-1>m-2"]);
  });

  it("brings a new stream up to date when the old one went away with a request under way", async () => {
    const { focus, sent, answers } = setup();
    focus.ready("s-1", null);
    focus.show("m-1");
    focus.lost();
    focus.ready("s-2", null);
    await answers[0]!.fail(404);
    assert.deepEqual(sent, ["s-1>m-1", "s-2>m-1"]);
  });
});
