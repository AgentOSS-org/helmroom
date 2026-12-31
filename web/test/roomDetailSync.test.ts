import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { createDetailRefreshScheduler, detailNeedForEvent } from "../src/lib/roomDetailSync";

/** A clock and timers a test moves by hand. */
function fakeClock() {
  let now = 0;
  let nextId = 1;
  const timers = new Map<number, { readonly at: number; readonly fn: () => void }>();
  return {
    now: () => now,
    setTimer: (fn: () => void, delayMs: number): unknown => {
      const id = nextId;
      nextId += 1;
      timers.set(id, { at: now + delayMs, fn });
      return id;
    },
    clearTimer: (handle: unknown) => {
      timers.delete(handle as number);
    },
    pending: () => timers.size,
    /** Moves the clock forward, running every timer that comes due on the way, in order. */
    advance(ms: number) {
      const end = now + ms;
      for (;;) {
        let dueId: number | null = null;
        let dueAt = Infinity;
        for (const [id, t] of timers) {
          if (t.at <= end && t.at < dueAt) {
            dueId = id;
            dueAt = t.at;
          }
        }
        if (dueId === null) {
          break;
        }
        const timer = timers.get(dueId)!;
        timers.delete(dueId);
        now = timer.at;
        timer.fn();
      }
      now = end;
    },
  };
}

function scheduler(opts: { readonly pacedSettleMs?: number; readonly pacedGapMs?: number } = {}) {
  const clock = fakeClock();
  const reads: number[] = [];
  const sync = createDetailRefreshScheduler({
    refresh: () => reads.push(clock.now()),
    pacedSettleMs: opts.pacedSettleMs ?? 400,
    pacedGapMs: opts.pacedGapMs ?? 5000,
    now: clock.now,
    setTimer: clock.setTimer,
    clearTimer: clock.clearTimer,
  });
  return { clock, reads, sync };
}

describe("what a live event asks of the open room's detail read", () => {
  it("reads at once when the Captain itself or its context changed", () => {
    for (const type of [
      "mission.updated",
      "mission.profile_updated",
      "mission.created",
      "mission.deleted",
      "missions.reordered",
      "context.compacted",
      "context.cleared",
    ]) {
      assert.equal(detailNeedForEvent(type), "now", type);
    }
  });

  it("reads at a gentle pace when the crew gained or lost a member", () => {
    for (const type of ["worker.spawned", "worker.aborted", "worker.failed", "worker.destroyed"]) {
      assert.equal(detailNeedForEvent(type), "paced", type);
    }
  });

  it("reads nothing for a crewmate's turn starting or ending, or its profile or parent changing", () => {
    for (const type of [
      "worker.running",
      "worker.ready_for_review",
      "worker.profile_updated",
      "worker.reassigned",
      "worker.needs_human",
      "worker.queued",
    ]) {
      assert.equal(detailNeedForEvent(type), "none", type);
    }
  });
});

describe("pacing the open room's detail reads", () => {
  it("reads once, after the delay, for an urgent request", () => {
    const { clock, reads, sync } = scheduler();
    sync.soon(350);
    clock.advance(349);
    assert.deepEqual(reads, []);
    clock.advance(1);
    assert.deepEqual(reads, [350]);
    assert.equal(clock.pending(), 0);
  });

  it("answers a burst of urgent requests with one read", () => {
    const { clock, reads, sync } = scheduler();
    for (let i = 0; i < 100; i += 1) {
      sync.soon(350);
      clock.advance(1);
    }
    clock.advance(1000);
    assert.deepEqual(reads, [350]);
  });

  it("moves a pending read earlier for a more urgent request, and never later", () => {
    const { clock, reads, sync } = scheduler();
    sync.soon(800);
    sync.soon(300);
    sync.soon(600);
    clock.advance(1000);
    assert.deepEqual(reads, [300]);
    assert.equal(clock.pending(), 0);
  });

  it("reads soon after the first crew change of a burst", () => {
    const { clock, reads, sync } = scheduler();
    sync.paced();
    clock.advance(400);
    assert.deepEqual(reads, [400]);
  });

  it("reads once per gap while the crew keeps changing, where it used to read every 350 ms", () => {
    const { clock, reads, sync } = scheduler();
    // a crewmate joins or leaves every 100 ms for 20 seconds
    for (let i = 0; i < 200; i += 1) {
      sync.paced();
      clock.advance(100);
    }
    clock.advance(10_000);
    assert.deepEqual(reads, [400, 5400, 10_400, 15_400, 20_400]);
    assert.equal(clock.pending(), 0);
  });

  it("always reads after the last crew change, so the room ends up current", () => {
    const { clock, reads, sync } = scheduler();
    sync.paced();
    clock.advance(400);
    sync.paced();
    clock.advance(4999);
    assert.deepEqual(reads, [400]);
    clock.advance(1);
    assert.deepEqual(reads, [400, 5400]);
  });

  it("does not hold an urgent read back behind the pace", () => {
    const { clock, reads, sync } = scheduler();
    sync.paced();
    clock.advance(400);
    sync.paced();
    sync.soon(350);
    clock.advance(350);
    assert.deepEqual(reads, [400, 750], "the turn that ended is read at once");
    assert.equal(clock.pending(), 0, "and that read covers the crew change that was waiting");
  });

  it("counts an urgent read toward the pace", () => {
    const { clock, reads, sync } = scheduler();
    sync.soon(300);
    clock.advance(300);
    sync.paced();
    clock.advance(4999);
    assert.deepEqual(reads, [300]);
    clock.advance(1);
    assert.deepEqual(reads, [300, 5300]);
  });

  it("reads nothing once disposed", () => {
    const { clock, reads, sync } = scheduler();
    sync.soon(350);
    sync.dispose();
    sync.paced();
    sync.soon(10);
    clock.advance(60_000);
    assert.deepEqual(reads, []);
    assert.equal(clock.pending(), 0);
  });
});

describe("an event that brings the row it is about", () => {
  it("asks for no read of the Captain's detail", () => {
    for (const kind of ["worker.spawned", "worker.updated", "mission.updated", "mission.created"]) {
      assert.equal(detailNeedForEvent(kind, true), "none", kind);
    }
    assert.notEqual(detailNeedForEvent("worker.spawned"), "none");
  });
});
