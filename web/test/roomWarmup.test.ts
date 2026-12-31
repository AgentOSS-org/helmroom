import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { captainsToWarm, warmInTurn, watchRoomRows } from "../src/lib/roomWarmup";

/** A page with rows, a clock the test moves, and the rooms that were asked for. */
function setup() {
  const listeners = new Map<string, (e: Event) => void>();
  const timers = new Map<number, { readonly at: number; readonly run: () => void }>();
  const warmed: string[] = [];
  let now = 0;
  let ids = 0;
  const stop = watchRoomRows(
    {
      addEventListener: (type, listener) => void listeners.set(type, listener),
      removeEventListener: (type) => void listeners.delete(type),
    },
    (roomKey) => warmed.push(roomKey),
    {
      setTimer: (run, ms) => {
        ids += 1;
        timers.set(ids, { at: now + ms, run });
        return ids;
      },
      clearTimer: (id) => void timers.delete(id as number),
    },
  );
  /** Something inside the row of `roomKey`, or outside every row. */
  const inside = (roomKey: string | null) => ({
    closest: (selector: string) =>
      selector === "[data-warm-room]" && roomKey !== null ? { getAttribute: () => roomKey } : null,
  });
  return {
    warmed,
    stop,
    listeners,
    point: (type: "pointerover" | "pointerdown", roomKey: string | null) =>
      listeners.get(type)?.({ type, target: inside(roomKey) } as unknown as Event),
    wait: (ms: number) => {
      now += ms;
      for (const [id, timer] of Array.from(timers)) {
        if (timer.at <= now) {
          timers.delete(id);
          timer.run();
        }
      }
    },
  };
}

describe("watchRoomRows", () => {
  it("asks for a room once the pointer has rested on its row for 60 ms", () => {
    const page = setup();
    page.point("pointerover", "m-1:captain");
    page.wait(59);
    assert.deepEqual(page.warmed, []);
    page.wait(1);
    assert.deepEqual(page.warmed, ["m-1:captain"]);
  });

  it("asks for nothing while the pointer only passes over the rows", () => {
    const page = setup();
    for (let i = 1; i <= 10; i += 1) {
      page.point("pointerover", `m-${i}:captain`);
      page.wait(20);
    }
    page.point("pointerover", null);
    page.wait(500);
    assert.deepEqual(page.warmed, []);
  });

  it("does not start over when the pointer moves within one row", () => {
    const page = setup();
    page.point("pointerover", "m-1:w-1");
    page.wait(40);
    page.point("pointerover", "m-1:w-1");
    page.wait(20);
    page.point("pointerover", "m-1:w-1");
    page.wait(500);
    assert.deepEqual(page.warmed, ["m-1:w-1"]);
  });

  it("asks at once when a row is pressed, and not again for the rest on it", () => {
    const page = setup();
    page.point("pointerover", "m-1:captain");
    page.wait(10);
    page.point("pointerdown", "m-1:captain");
    page.wait(500);
    assert.deepEqual(page.warmed, ["m-1:captain"]);
    page.point("pointerdown", null);
    assert.equal(page.warmed.length, 1);
  });

  it("stops listening, and forgets a rest under way", () => {
    const page = setup();
    page.point("pointerover", "m-1:captain");
    page.stop();
    page.wait(500);
    assert.deepEqual(page.warmed, []);
    assert.equal(page.listeners.size, 0);
  });
});

describe("captainsToWarm", () => {
  it("picks the most recently active Captains, without the one on screen", () => {
    const missions = Array.from({ length: 30 }, (_, i) => ({ id: `m-${i}`, updated_at: i }));
    const picked = captainsToWarm(missions, "m-28");
    assert.equal(picked.length, 24);
    assert.deepEqual([...picked.slice(0, 3), picked.at(-1)], ["m-29", "m-27", "m-26", "m-5"]);
    assert.deepEqual(captainsToWarm(missions.slice(0, 2), null), ["m-1", "m-0"]);
  });
});

describe("warmInTurn", () => {
  it("does one at a time, with a pause before each, until it is told to stop", async () => {
    const log: string[] = [];
    let under = 0;
    await warmInTurn(
      ["a", "b", "c", "d"],
      async (item) => {
        under += 1;
        assert.equal(under, 1);
        await new Promise((resolve) => setImmediate(resolve));
        under -= 1;
        log.push(item);
      },
      () => log.includes("c"),
      async () => void log.push("-"),
    );
    assert.deepEqual(log, ["-", "a", "-", "b", "-", "c", "-"]);
  });
});
