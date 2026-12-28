import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { AgentRunStatus, Mission, Worker, WorkerState } from "../src/api/types";
import {
  DEFAULT_INACTIVE_AFTER_MINS,
  INACTIVE_AFTER_MINS_STORAGE_KEY,
  INACTIVITY_THRESHOLD_EVENT,
  classifyWorkerActivity,
  formatIdleDuration,
  getInactiveThresholdMins,
  isCaptainInactive,
  isRunStateBusy,
  setInactiveThresholdMins,
} from "../src/utils/workerActivity";

const NOW = 1_800_000_000;
const THRESHOLD_MINS = 30;
const THRESHOLD_SECS = THRESHOLD_MINS * 60;

const USAGE = {
  input_tokens: 0,
  output_tokens: 0,
  reasoning_tokens: 0,
  cache_read_tokens: 0,
  cache_write_tokens: 0,
  context_limit: 200_000,
  estimated_cost_micros: 0,
};

function worker(state: WorkerState, updatedAt: number, id = "w-1"): Worker {
  return {
    id,
    workspace_id: "default",
    mission_id: "m-1",
    parent_worker_id: null,
    account_id: null,
    depth: 1,
    name: "Crew",
    avatar: "",
    title: "",
    prompt: "",
    provider: "claude",
    model: "claude-sonnet-4-6",
    reasoning_effort: "medium",
    usage: USAGE,
    branch: "",
    worktree_path: "",
    session_id: null,
    state,
    last_summary: "",
    created_at: 1,
    updated_at: updatedAt,
  };
}

function mission(updatedAt: number, sessionId: string | null = "s-1"): Mission {
  return {
    id: "m-1",
    workspace_id: "default",
    project_id: null,
    account_id: null,
    captain_name: "Cap",
    captain_avatar: "",
    title: "",
    goal: "",
    repo_path: "",
    target_branch: "",
    captain_provider: "claude",
    captain_model: "claude-sonnet-4-6",
    captain_reasoning: "medium",
    usage: USAGE,
    captain_session_id: sessionId,
    status: "active",
    created_at: 1,
    updated_at: updatedAt,
  };
}

function run(phase: string, sessionActive = true): AgentRunStatus {
  return {
    phase,
    detail: "",
    provider: "claude",
    model: "claude-sonnet-4-6",
    session_active: sessionActive,
    updated_at: NOW,
  };
}

describe("isRunStateBusy", () => {
  it("is true for every phase in which an agent is working or waiting to", () => {
    for (const phase of ["queued", "starting", "thinking", "tool", "waiting_bg", "streaming", "retrying"]) {
      assert.equal(isRunStateBusy(run(phase)), true, phase);
    }
  });

  it("is false when idle, failed, unknown or absent", () => {
    for (const phase of ["idle", "error", "", "something-new"]) {
      assert.equal(isRunStateBusy(run(phase)), false, phase);
    }
    assert.equal(isRunStateBusy(null), false);
    assert.equal(isRunStateBusy(undefined), false);
  });
});

describe("classifyWorkerActivity", () => {
  const longAgo = NOW - 10 * THRESHOLD_SECS;

  it("files finished crewmates under past, whatever else is true", () => {
    for (const state of ["merged", "aborted", "failed"] as const) {
      assert.equal(classifyWorkerActivity(worker(state, NOW), null, NOW, THRESHOLD_MINS), "past");
      assert.equal(classifyWorkerActivity(worker(state, NOW), run("thinking"), NOW, 0), "past");
    }
  });

  it("keeps working, queued and waiting-on-human crewmates live however old they are", () => {
    for (const state of ["running", "queued", "needs_human"] as const) {
      assert.equal(classifyWorkerActivity(worker(state, longAgo), null, NOW, THRESHOLD_MINS), "live");
      assert.equal(classifyWorkerActivity(worker(state, 0), null, NOW, THRESHOLD_MINS), "live");
    }
  });

  it("marks a crewmate ready for review as inactive exactly at the threshold", () => {
    const at = (ageSecs: number) =>
      classifyWorkerActivity(worker("ready_for_review", NOW - ageSecs), null, NOW, THRESHOLD_MINS);
    assert.equal(at(0), "live");
    assert.equal(at(THRESHOLD_SECS - 1), "live");
    assert.equal(at(THRESHOLD_SECS), "inactive");
    assert.equal(at(THRESHOLD_SECS + 1), "inactive");
    assert.equal(at(365 * 86_400), "inactive");
  });

  it("keeps an old crewmate live while its agent is busy", () => {
    assert.equal(
      classifyWorkerActivity(worker("ready_for_review", longAgo), run("streaming"), NOW, THRESHOLD_MINS),
      "live",
    );
    assert.equal(
      classifyWorkerActivity(worker("ready_for_review", longAgo), run("idle"), NOW, THRESHOLD_MINS),
      "inactive",
    );
  });

  it("never marks anyone inactive when the threshold is off", () => {
    for (const threshold of [0, -1, -Infinity]) {
      assert.equal(
        classifyWorkerActivity(worker("ready_for_review", longAgo), null, NOW, threshold),
        "live",
      );
    }
  });

  it("treats a missing or negative timestamp as unknown, not as ancient", () => {
    for (const updatedAt of [0, -1, -NOW]) {
      assert.equal(
        classifyWorkerActivity(worker("ready_for_review", updatedAt), null, NOW, THRESHOLD_MINS),
        "live",
      );
    }
  });

  it("stays live when the daemon's clock is ahead of this one", () => {
    assert.equal(
      classifyWorkerActivity(worker("ready_for_review", NOW + 86_400), null, NOW, THRESHOLD_MINS),
      "live",
    );
  });

  it("stays live when this clock jumps back before the crewmate's last update", () => {
    assert.equal(
      classifyWorkerActivity(worker("ready_for_review", NOW), null, NOW - 3 * THRESHOLD_SECS, THRESHOLD_MINS),
      "live",
    );
    assert.equal(classifyWorkerActivity(worker("ready_for_review", NOW), null, 0, THRESHOLD_MINS), "live");
    assert.equal(classifyWorkerActivity(worker("ready_for_review", NOW), null, -5, THRESHOLD_MINS), "live");
  });

  it("stays live rather than guessing when a number is not a number", () => {
    assert.equal(classifyWorkerActivity(worker("ready_for_review", longAgo), null, Number.NaN, THRESHOLD_MINS), "live");
    assert.equal(classifyWorkerActivity(worker("ready_for_review", longAgo), null, NOW, Number.NaN), "live");
    assert.equal(classifyWorkerActivity(worker("ready_for_review", Number.NaN), null, NOW, THRESHOLD_MINS), "live");
  });

  it("honours fractional and very large thresholds", () => {
    assert.equal(classifyWorkerActivity(worker("ready_for_review", NOW - 30), null, NOW, 0.5), "inactive");
    assert.equal(classifyWorkerActivity(worker("ready_for_review", NOW - 29), null, NOW, 0.5), "live");
    assert.equal(classifyWorkerActivity(worker("ready_for_review", longAgo), null, NOW, 1e9), "live");
    assert.equal(classifyWorkerActivity(worker("ready_for_review", longAgo), null, NOW, Infinity), "live");
  });
});

describe("isCaptainInactive", () => {
  const old = NOW - 5 * THRESHOLD_SECS;

  it("is true for an idle Captain with a session whose last activity is past the threshold", () => {
    assert.equal(isCaptainInactive(mission(old), [], null, 0, NOW, THRESHOLD_MINS), true);
    assert.equal(isCaptainInactive(mission(old), [], run("idle"), 0, NOW, THRESHOLD_MINS), true);
  });

  it("flips exactly at the threshold", () => {
    const at = (ageSecs: number) =>
      isCaptainInactive(mission(NOW - ageSecs), [], null, 0, NOW, THRESHOLD_MINS);
    assert.equal(at(THRESHOLD_SECS - 1), false);
    assert.equal(at(THRESHOLD_SECS), true);
  });

  it("is false when the threshold is off", () => {
    assert.equal(isCaptainInactive(mission(old), [], null, 0, NOW, 0), false);
    assert.equal(isCaptainInactive(mission(old), [], null, 0, NOW, -10), false);
  });

  it("is false while the Captain is busy or a question is waiting", () => {
    assert.equal(isCaptainInactive(mission(old), [], run("thinking"), 0, NOW, THRESHOLD_MINS), false);
    assert.equal(isCaptainInactive(mission(old), [], run("queued"), 0, NOW, THRESHOLD_MINS), false);
    assert.equal(isCaptainInactive(mission(old), [], null, 1, NOW, THRESHOLD_MINS), false);
  });

  it("is false for a Captain that never had a session", () => {
    assert.equal(isCaptainInactive(mission(old, null), [], null, 0, NOW, THRESHOLD_MINS), false);
    assert.equal(isCaptainInactive(mission(old, null), [], run("idle", false), 0, NOW, THRESHOLD_MINS), false);
    // a live session counts even before its id is stored
    assert.equal(isCaptainInactive(mission(old, null), [], run("idle", true), 0, NOW, THRESHOLD_MINS), true);
  });

  it("is false while any crewmate is live, and true once all are inactive or past", () => {
    const quiet = [
      worker("ready_for_review", old, "w-1"),
      worker("merged", old, "w-2"),
      worker("failed", NOW, "w-3"),
    ];
    assert.equal(isCaptainInactive(mission(old), quiet, null, 0, NOW, THRESHOLD_MINS), true);
    assert.equal(
      isCaptainInactive(mission(old), [...quiet, worker("running", old, "w-4")], null, 0, NOW, THRESHOLD_MINS),
      false,
    );
    assert.equal(
      isCaptainInactive(mission(old), [...quiet, worker("ready_for_review", NOW - 5, "w-5")], null, 0, NOW, THRESHOLD_MINS),
      false,
    );
  });

  it("counts a crewmate as live when its agent reports work", () => {
    const crew = [worker("ready_for_review", old, "w-1")];
    assert.equal(isCaptainInactive(mission(old), crew, null, 0, NOW, THRESHOLD_MINS, {}), true);
    assert.equal(
      isCaptainInactive(mission(old), crew, null, 0, NOW, THRESHOLD_MINS, { "w-1": run("tool") }),
      false,
    );
    assert.equal(
      isCaptainInactive(mission(old), crew, null, 0, NOW, THRESHOLD_MINS, { "w-other": run("tool") }),
      true,
    );
  });

  it("is false for a missing timestamp, a clock ahead, or a clock that jumped back", () => {
    assert.equal(isCaptainInactive(mission(0), [], null, 0, NOW, THRESHOLD_MINS), false);
    assert.equal(isCaptainInactive(mission(-100), [], null, 0, NOW, THRESHOLD_MINS), false);
    assert.equal(isCaptainInactive(mission(NOW + 86_400), [], null, 0, NOW, THRESHOLD_MINS), false);
    assert.equal(isCaptainInactive(mission(NOW), [], null, 0, NOW - 86_400, THRESHOLD_MINS), false);
    assert.equal(isCaptainInactive(mission(old), [], null, 0, Number.NaN, THRESHOLD_MINS), false);
  });

  it("stays quick with a crew of hundreds", () => {
    const crew = Array.from({ length: 600 }, (_, i) => worker("ready_for_review", old, `w-${i}`));
    const started = performance.now();
    for (let i = 0; i < 200; i += 1) {
      assert.equal(isCaptainInactive(mission(old), crew, null, 0, NOW, THRESHOLD_MINS), true);
    }
    assert.ok(performance.now() - started < 2000);
  });
});

describe("formatIdleDuration", () => {
  it("rounds down to the largest whole unit", () => {
    const cases: [number, string][] = [
      [0, "<1m"],
      [1, "<1m"],
      [59, "<1m"],
      [60, "1m"],
      [61, "1m"],
      [119, "1m"],
      [120, "2m"],
      [3599, "59m"],
      [3600, "1h"],
      [7199, "1h"],
      [86_399, "23h"],
      [86_400, "1d"],
      [172_799, "1d"],
      [172_800, "2d"],
      [400 * 86_400, "400d"],
    ];
    for (const [ageSecs, expected] of cases) {
      assert.equal(formatIdleDuration(NOW - ageSecs, NOW), expected, `${ageSecs}s`);
    }
  });

  it("never shows a negative duration when clocks disagree", () => {
    assert.equal(formatIdleDuration(NOW + 5, NOW), "<1m");
    assert.equal(formatIdleDuration(NOW + 86_400 * 30, NOW), "<1m");
    assert.equal(formatIdleDuration(NOW, 0), "<1m");
  });

  it("accepts fractional seconds", () => {
    assert.equal(formatIdleDuration(NOW - 59.9, NOW), "<1m");
    assert.equal(formatIdleDuration(NOW - 60.1, NOW), "1m");
  });

  it("never shows NaN or Infinity", () => {
    for (const [updatedAt, now] of [
      [Number.NaN, NOW],
      [NOW, Number.NaN],
      [Number.NaN, Number.NaN],
      [NOW, Infinity],
      [-Infinity, NOW],
    ] as const) {
      const label = formatIdleDuration(updatedAt, now);
      assert.doesNotMatch(label, /NaN|Infinity/, `${updatedAt}, ${now}`);
      assert.equal(label, "<1m");
    }
  });
});

describe("the inactivity threshold setting", () => {
  const globals = globalThis as { localStorage?: unknown; window?: unknown };
  const originalStorage = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  const originalWindow = Object.getOwnPropertyDescriptor(globalThis, "window");

  function useStorage(storage: unknown): void {
    Object.defineProperty(globalThis, "localStorage", {
      value: storage,
      configurable: true,
      writable: true,
    });
  }

  function memoryStorage(initial: Record<string, string> = {}) {
    const data = new Map(Object.entries(initial));
    return {
      data,
      getItem: (key: string) => data.get(key) ?? null,
      setItem: (key: string, value: string) => {
        data.set(key, String(value));
      },
    };
  }

  afterEach(() => {
    if (originalStorage) {
      Object.defineProperty(globalThis, "localStorage", originalStorage);
    } else {
      delete globals.localStorage;
    }
    if (originalWindow) {
      Object.defineProperty(globalThis, "window", originalWindow);
    } else {
      delete globals.window;
    }
  });

  it("falls back to the default when nothing usable is stored", () => {
    for (const stored of [undefined, "", "   ", "abc", "-5", "NaN", "Infinity", "{}"]) {
      useStorage(memoryStorage(stored === undefined ? {} : { [INACTIVE_AFTER_MINS_STORAGE_KEY]: stored }));
      assert.equal(getInactiveThresholdMins(), DEFAULT_INACTIVE_AFTER_MINS, JSON.stringify(stored));
    }
  });

  it("reads whole minutes, rounding a fraction down, and allows zero for off", () => {
    useStorage(memoryStorage({ [INACTIVE_AFTER_MINS_STORAGE_KEY]: "45" }));
    assert.equal(getInactiveThresholdMins(), 45);
    useStorage(memoryStorage({ [INACTIVE_AFTER_MINS_STORAGE_KEY]: "12.9" }));
    assert.equal(getInactiveThresholdMins(), 12);
    useStorage(memoryStorage({ [INACTIVE_AFTER_MINS_STORAGE_KEY]: "0" }));
    assert.equal(getInactiveThresholdMins(), 0);
  });

  it("falls back to the default when storage is missing or refuses access", () => {
    useStorage(undefined);
    assert.equal(getInactiveThresholdMins(), DEFAULT_INACTIVE_AFTER_MINS);
    useStorage({
      getItem: () => {
        throw new Error("access denied");
      },
    });
    assert.equal(getInactiveThresholdMins(), DEFAULT_INACTIVE_AFTER_MINS);
  });

  it("stores a cleaned-up value and announces it", () => {
    const storage = memoryStorage();
    useStorage(storage);
    const announced: number[] = [];
    const target = new EventTarget();
    target.addEventListener(INACTIVITY_THRESHOLD_EVENT, (e) => {
      announced.push((e as CustomEvent<number>).detail);
    });
    Object.defineProperty(globalThis, "window", { value: target, configurable: true, writable: true });
    setInactiveThresholdMins(15.7);
    setInactiveThresholdMins(-3);
    setInactiveThresholdMins(Number.NaN);
    setInactiveThresholdMins(0);
    assert.deepEqual(announced, [15, DEFAULT_INACTIVE_AFTER_MINS, DEFAULT_INACTIVE_AFTER_MINS, 0]);
    assert.equal(storage.data.get(INACTIVE_AFTER_MINS_STORAGE_KEY), "0");
    assert.equal(getInactiveThresholdMins(), 0);
  });

  it("still announces the change when storage is full", () => {
    useStorage({
      getItem: () => null,
      setItem: () => {
        throw new Error("quota exceeded");
      },
    });
    const target = new EventTarget();
    let announced = -1;
    target.addEventListener(INACTIVITY_THRESHOLD_EVENT, (e) => {
      announced = (e as CustomEvent<number>).detail;
    });
    Object.defineProperty(globalThis, "window", { value: target, configurable: true, writable: true });
    assert.doesNotThrow(() => setInactiveThresholdMins(20));
    assert.equal(announced, 20);
  });
});
