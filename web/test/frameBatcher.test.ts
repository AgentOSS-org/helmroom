import assert from "node:assert/strict";
import { afterEach, describe, it, mock } from "node:test";
import {
  createFrameBatcher,
  frameScheduler,
  intervalScheduler,
  type BatchScheduler,
} from "../src/lib/frameBatcher";

/** A scheduler the test fires by hand, standing in for the next animation frame. */
function manualScheduler() {
  const waiting: (() => void)[] = [];
  let scheduled = 0;
  let cancelled = 0;
  const schedule: BatchScheduler = (run) => {
    scheduled += 1;
    waiting.push(run);
    return () => {
      const at = waiting.indexOf(run);
      if (at !== -1) {
        waiting.splice(at, 1);
        cancelled += 1;
      }
    };
  };
  return {
    schedule,
    /** Runs every callback that was waiting when the frame began. */
    frame(): void {
      for (const run of waiting.splice(0)) {
        run();
      }
    },
    get waiting(): number {
      return waiting.length;
    },
    get scheduled(): number {
      return scheduled;
    },
    get cancelled(): number {
      return cancelled;
    },
  };
}

interface Item {
  readonly key: string | null;
  readonly n: number;
}

function seededRandom(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return state / 0x1_0000_0000;
  };
}

describe("createFrameBatcher", () => {
  it("applies a lone item before push returns", () => {
    const frames = manualScheduler();
    const batches: number[][] = [];
    const batcher = createFrameBatcher<number>({
      apply: (batch) => batches.push([...batch]),
      schedule: frames.schedule,
    });
    batcher.push(1);
    assert.deepEqual(batches, [[1]]);
    assert.equal(batcher.pending, 0);
  });

  it("holds later items for the next frame and applies them together, in arrival order", () => {
    const frames = manualScheduler();
    const batches: number[][] = [];
    const batcher = createFrameBatcher<number>({
      apply: (batch) => batches.push([...batch]),
      schedule: frames.schedule,
    });
    batcher.push(1);
    batcher.push(2);
    batcher.push(3);
    batcher.push(4);
    assert.deepEqual(batches, [[1]]);
    assert.equal(batcher.pending, 3);
    frames.frame();
    assert.deepEqual(batches, [[1], [2, 3, 4]]);
    assert.equal(batcher.pending, 0);
  });

  it("applies at most one batch per frame during a sustained burst", () => {
    const frames = manualScheduler();
    const batches: number[][] = [];
    const batcher = createFrameBatcher<number>({
      apply: (batch) => batches.push([...batch]),
      schedule: frames.schedule,
    });
    let n = 0;
    batcher.push(n++);
    for (let frame = 0; frame < 20; frame += 1) {
      for (let i = 0; i < 25; i += 1) {
        batcher.push(n++);
      }
      frames.frame();
      assert.equal(batches.length, frame + 2);
    }
    assert.deepEqual(batches.flat(), Array.from({ length: n }, (_, i) => i));
  });

  it("applies the next lone item at once after a quiet frame", () => {
    const frames = manualScheduler();
    const batches: number[][] = [];
    const batcher = createFrameBatcher<number>({
      apply: (batch) => batches.push([...batch]),
      schedule: frames.schedule,
    });
    batcher.push(1);
    frames.frame();
    assert.equal(frames.waiting, 0);
    batcher.push(2);
    assert.deepEqual(batches, [[1], [2]]);
  });

  it("keeps only the newest item per key, at the newest position", () => {
    const frames = manualScheduler();
    const batches: Item[][] = [];
    const batcher = createFrameBatcher<Item>({
      apply: (batch) => batches.push([...batch]),
      keyOf: (item) => item.key,
      schedule: frames.schedule,
    });
    batcher.push({ key: "open", n: 0 });
    batcher.push({ key: "a", n: 1 });
    batcher.push({ key: "b", n: 2 });
    batcher.push({ key: "a", n: 3 });
    batcher.push({ key: "c", n: 4 });
    batcher.push({ key: "b", n: 5 });
    assert.equal(batcher.pending, 3);
    frames.frame();
    assert.deepEqual(batches[1], [
      { key: "a", n: 3 },
      { key: "c", n: 4 },
      { key: "b", n: 5 },
    ]);
  });

  it("never collapses items whose key is null", () => {
    const frames = manualScheduler();
    const batches: Item[][] = [];
    const batcher = createFrameBatcher<Item>({
      apply: (batch) => batches.push([...batch]),
      keyOf: (item) => item.key,
      schedule: frames.schedule,
    });
    batcher.push({ key: null, n: 0 });
    batcher.push({ key: null, n: 1 });
    batcher.push({ key: null, n: 2 });
    batcher.push({ key: "a", n: 3 });
    batcher.push({ key: null, n: 4 });
    frames.frame();
    assert.deepEqual(
      batches[1]?.map((item) => item.n),
      [1, 2, 3, 4],
    );
  });

  it("flush applies everything queued right away and the frame adds nothing", () => {
    const frames = manualScheduler();
    const batches: number[][] = [];
    const batcher = createFrameBatcher<number>({
      apply: (batch) => batches.push([...batch]),
      schedule: frames.schedule,
    });
    batcher.push(1);
    batcher.push(2);
    batcher.push(3);
    batcher.flush();
    assert.deepEqual(batches, [[1], [2, 3]]);
    frames.frame();
    assert.deepEqual(batches, [[1], [2, 3]]);
    batcher.flush();
    assert.deepEqual(batches, [[1], [2, 3]]);
  });

  it("dispose flushes, cancels the pending frame, and ignores later items", () => {
    const frames = manualScheduler();
    const batches: number[][] = [];
    const batcher = createFrameBatcher<number>({
      apply: (batch) => batches.push([...batch]),
      schedule: frames.schedule,
    });
    batcher.push(1);
    batcher.push(2);
    batcher.dispose();
    assert.deepEqual(batches, [[1], [2]]);
    assert.equal(frames.waiting, 0);
    assert.equal(frames.cancelled, 1);
    batcher.push(3);
    batcher.flush();
    frames.frame();
    assert.deepEqual(batches, [[1], [2]]);
    assert.equal(batcher.pending, 0);
    batcher.dispose();
  });

  it("applies at once when the queue reaches its limit", () => {
    const frames = manualScheduler();
    const batches: number[][] = [];
    const batcher = createFrameBatcher<number>({
      apply: (batch) => batches.push([...batch]),
      schedule: frames.schedule,
      maxPending: 3,
    });
    for (let n = 0; n < 8; n += 1) {
      batcher.push(n);
    }
    assert.deepEqual(batches, [[0], [1, 2, 3], [4, 5, 6]]);
    assert.equal(batcher.pending, 1);
    frames.frame();
    assert.deepEqual(batches.flat(), [0, 1, 2, 3, 4, 5, 6, 7]);
  });

  it("accepts items pushed from inside apply without losing or repeating any", () => {
    const frames = manualScheduler();
    const seen: number[] = [];
    const batcher = createFrameBatcher<number>({
      apply: (batch) => {
        for (const n of batch) {
          seen.push(n);
          if (n < 3) {
            batcher.push(n + 10);
          }
        }
      },
      schedule: frames.schedule,
    });
    batcher.push(1);
    batcher.push(2);
    frames.frame();
    frames.frame();
    frames.frame();
    assert.deepEqual(seen, [1, 11, 2, 12]);
    assert.equal(batcher.pending, 0);
  });

  it("keeps working after apply throws", () => {
    const frames = manualScheduler();
    const seen: number[] = [];
    let failNext = true;
    const batcher = createFrameBatcher<number>({
      apply: (batch) => {
        if (failNext) {
          failNext = false;
          throw new Error("render failed");
        }
        seen.push(...batch);
      },
      schedule: frames.schedule,
    });
    assert.throws(() => batcher.push(1), /render failed/);
    batcher.push(2);
    batcher.push(3);
    frames.frame();
    frames.frame();
    batcher.push(4);
    assert.deepEqual(seen, [2, 3, 4]);
  });

  it("drops nothing and keeps order across random bursts, frames and flushes", () => {
    for (let seed = 1; seed <= 60; seed += 1) {
      const random = seededRandom(seed);
      const frames = manualScheduler();
      const applied: Item[] = [];
      let largestBatch = 0;
      const batcher = createFrameBatcher<Item>({
        apply: (batch) => {
          largestBatch = Math.max(largestBatch, batch.length);
          applied.push(...batch);
        },
        keyOf: (item) => item.key,
        schedule: frames.schedule,
        maxPending: 2 + Math.floor(random() * 40),
      });
      const pushed: Item[] = [];
      const steps = 200 + Math.floor(random() * 400);
      for (let step = 0; step < steps; step += 1) {
        const roll = random();
        if (roll < 0.78) {
          const keyed = random() < 0.85;
          const item: Item = {
            key: keyed ? `agent-${Math.floor(random() * 12)}` : null,
            n: pushed.length,
          };
          pushed.push(item);
          batcher.push(item);
        } else if (roll < 0.96) {
          frames.frame();
        } else {
          batcher.flush();
        }
      }
      batcher.dispose();

      // applied items keep their arrival order
      for (let i = 1; i < applied.length; i += 1) {
        assert.ok(applied[i - 1]!.n < applied[i]!.n, `seed ${seed}: order broken at ${i}`);
      }
      const appliedNumbers = new Set(applied.map((item) => item.n));
      const lastPushedByKey = new Map<string, number>();
      for (const item of pushed) {
        if (item.key === null) {
          // an item without a key is always applied
          assert.ok(appliedNumbers.has(item.n), `seed ${seed}: unkeyed item ${item.n} dropped`);
        } else {
          lastPushedByKey.set(item.key, item.n);
        }
      }
      // a keyed item is applied, or replaced by a later item with the same key that is applied
      for (const item of pushed) {
        if (item.key === null || appliedNumbers.has(item.n)) {
          continue;
        }
        const replacement = applied.find((a) => a.key === item.key && a.n > item.n);
        assert.ok(replacement, `seed ${seed}: item ${item.n} dropped with no newer replacement`);
      }
      // the last state of every key is what was pushed last for it
      const lastAppliedByKey = new Map<string, number>();
      for (const item of applied) {
        if (item.key !== null) {
          lastAppliedByKey.set(item.key, item.n);
        }
      }
      assert.deepEqual(
        [...lastAppliedByKey].sort(),
        [...lastPushedByKey].sort(),
        `seed ${seed}: final state differs`,
      );
      assert.equal(batcher.pending, 0);
    }
  });
});

describe("createFrameBatcher with a minimum interval", () => {
  afterEach(() => {
    mock.timers.reset();
  });

  it("applies a lone item at once, then at most one batch per interval", () => {
    mock.timers.enable({ apis: ["setTimeout"] });
    const batches: number[][] = [];
    const batcher = createFrameBatcher<number>({
      apply: (batch) => batches.push([...batch]),
      minIntervalMs: 80,
    });
    batcher.push(1);
    assert.deepEqual(batches, [[1]]);
    batcher.push(2);
    batcher.push(3);
    mock.timers.tick(79);
    assert.deepEqual(batches, [[1]]);
    mock.timers.tick(1);
    assert.deepEqual(batches, [[1], [2, 3]]);
    batcher.push(4);
    mock.timers.tick(40);
    batcher.push(5);
    mock.timers.tick(39);
    assert.deepEqual(batches, [[1], [2, 3]]);
    mock.timers.tick(1);
    assert.deepEqual(batches, [[1], [2, 3], [4, 5]]);
    // a quiet interval closes the window, so the next lone item is immediate again
    mock.timers.tick(80);
    batcher.push(6);
    assert.deepEqual(batches, [[1], [2, 3], [4, 5], [6]]);
    batcher.dispose();
  });

  it("bounds the number of batches under a long storm without dropping the newest state", () => {
    mock.timers.enable({ apis: ["setTimeout"] });
    const latest = new Map<string, number>();
    let batches = 0;
    const batcher = createFrameBatcher<Item>({
      apply: (batch) => {
        batches += 1;
        for (const item of batch) {
          latest.set(item.key ?? "", item.n);
        }
      },
      keyOf: (item) => item.key,
      minIntervalMs: 80,
    });
    const expected = new Map<string, number>();
    // 4 seconds of 300 events per second from 30 agents
    for (let n = 0; n < 1200; n += 1) {
      const key = `agent-${n % 30}`;
      expected.set(key, n);
      batcher.push({ key, n });
      if (n % 3 === 2) {
        mock.timers.tick(10);
      }
    }
    mock.timers.tick(80);
    assert.deepEqual([...latest].sort(), [...expected].sort());
    assert.ok(batches <= 4000 / 80 + 2, `expected about 50 batches, got ${batches}`);
    assert.ok(batches >= 40, `expected about 50 batches, got ${batches}`);
    batcher.dispose();
  });
});

describe("createFrameBatcher with an interval that follows the user", () => {
  afterEach(() => {
    mock.timers.reset();
  });

  it("asks for the interval each time it schedules a batch", () => {
    mock.timers.enable({ apis: ["setTimeout"] });
    let typing = false;
    const batches: number[][] = [];
    const batcher = createFrameBatcher<number>({
      apply: (batch) => batches.push([...batch]),
      minIntervalMs: () => (typing ? 320 : 80),
    });
    batcher.push(1);
    batcher.push(2);
    mock.timers.tick(80);
    assert.deepEqual(batches, [[1], [2]]);
    // the user starts typing: the batch already scheduled keeps its time, the next one waits longer
    typing = true;
    batcher.push(3);
    mock.timers.tick(80);
    assert.deepEqual(batches, [[1], [2], [3]]);
    batcher.push(4);
    batcher.push(5);
    mock.timers.tick(319);
    assert.deepEqual(batches, [[1], [2], [3]]);
    mock.timers.tick(1);
    assert.deepEqual(batches, [[1], [2], [3], [4, 5]]);
    // typing stops: back to the short interval
    typing = false;
    batcher.push(6);
    mock.timers.tick(320);
    assert.deepEqual(batches, [[1], [2], [3], [4, 5], [6]]);
    batcher.push(7);
    batcher.push(8);
    mock.timers.tick(80);
    assert.deepEqual(batches, [[1], [2], [3], [4, 5], [6], [7, 8]]);
    batcher.dispose();
  });

  it("still shows a lone item at once while the user types, and drops nothing in a storm", () => {
    mock.timers.enable({ apis: ["setTimeout"] });
    const latest = new Map<string, number>();
    let batches = 0;
    const batcher = createFrameBatcher<Item>({
      apply: (batch) => {
        batches += 1;
        for (const item of batch) {
          latest.set(item.key ?? "", item.n);
        }
      },
      keyOf: (item) => item.key,
      minIntervalMs: () => 320,
    });
    batcher.push({ key: "agent-0", n: -1 });
    assert.equal(latest.get("agent-0"), -1);
    const expected = new Map<string, number>();
    // 4 seconds of 300 events per second from 30 agents
    for (let n = 0; n < 1200; n += 1) {
      const key = `agent-${n % 30}`;
      expected.set(key, n);
      batcher.push({ key, n });
      if (n % 3 === 2) {
        mock.timers.tick(10);
      }
    }
    mock.timers.tick(320);
    assert.deepEqual([...latest].sort(), [...expected].sort());
    assert.ok(batches <= 4000 / 320 + 3, `expected about 13 batches, got ${batches}`);
    batcher.dispose();
  });
});

describe("frameScheduler", () => {
  const globals = globalThis as {
    requestAnimationFrame?: unknown;
    cancelAnimationFrame?: unknown;
  };
  const originalRaf = globals.requestAnimationFrame;
  const originalCancel = globals.cancelAnimationFrame;

  afterEach(() => {
    mock.timers.reset();
    globals.requestAnimationFrame = originalRaf;
    globals.cancelAnimationFrame = originalCancel;
  });

  it("runs on the next animation frame and then ignores its fallback timer", () => {
    mock.timers.enable({ apis: ["setTimeout"] });
    const frameCallbacks: (() => void)[] = [];
    globals.requestAnimationFrame = (cb: () => void) => frameCallbacks.push(cb);
    globals.cancelAnimationFrame = () => {};
    let runs = 0;
    frameScheduler(() => {
      runs += 1;
    });
    assert.equal(runs, 0);
    frameCallbacks[0]?.();
    assert.equal(runs, 1);
    mock.timers.tick(1000);
    assert.equal(runs, 1);
  });

  it("still runs on a hidden page, where animation frames are paused", () => {
    mock.timers.enable({ apis: ["setTimeout"] });
    let cancelledFrames = 0;
    globals.requestAnimationFrame = () => 7;
    globals.cancelAnimationFrame = () => {
      cancelledFrames += 1;
    };
    let runs = 0;
    frameScheduler(() => {
      runs += 1;
    });
    mock.timers.tick(100);
    assert.equal(runs, 0);
    mock.timers.tick(50);
    assert.equal(runs, 1);
    assert.equal(cancelledFrames, 1);
  });

  it("runs from a timer where animation frames do not exist", () => {
    mock.timers.enable({ apis: ["setTimeout"] });
    globals.requestAnimationFrame = undefined;
    globals.cancelAnimationFrame = undefined;
    let runs = 0;
    frameScheduler(() => {
      runs += 1;
    });
    mock.timers.tick(16);
    assert.equal(runs, 1);
  });

  it("does not run once cancelled", () => {
    mock.timers.enable({ apis: ["setTimeout"] });
    const frameCallbacks: (() => void)[] = [];
    globals.requestAnimationFrame = (cb: () => void) => frameCallbacks.push(cb);
    globals.cancelAnimationFrame = () => {};
    let runs = 0;
    const cancel = frameScheduler(() => {
      runs += 1;
    });
    cancel();
    frameCallbacks[0]?.();
    mock.timers.tick(1000);
    assert.equal(runs, 0);
  });
});

describe("intervalScheduler", () => {
  afterEach(() => {
    mock.timers.reset();
  });

  it("runs after the interval, and not at all once cancelled", () => {
    mock.timers.enable({ apis: ["setTimeout"] });
    const schedule = intervalScheduler(50);
    let runs = 0;
    schedule(() => {
      runs += 1;
    });
    const cancel = schedule(() => {
      runs += 10;
    });
    cancel();
    mock.timers.tick(49);
    assert.equal(runs, 0);
    mock.timers.tick(1);
    assert.equal(runs, 1);
  });
});
