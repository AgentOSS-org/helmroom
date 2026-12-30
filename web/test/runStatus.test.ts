import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { AgentRunStatus, QueuedTurnSummary, TopologyResponse } from "../src/api/types";
import {
  foldCaptainRunStates,
  foldTopologyRunStates,
  foldWorkerRunStates,
  reconcileRunStates,
  runStateEventKey,
  sameRunStatus,
  type RunStateEvent,
  type RunStateMap,
} from "../src/lib/runStatus";

function status(overrides: Partial<AgentRunStatus> = {}): AgentRunStatus {
  return {
    phase: "thinking",
    detail: "Working",
    provider: "claude",
    model: "claude-sonnet-4-6",
    session_active: true,
    updated_at: 1_700_000_000,
    ...overrides,
  };
}

function queued(id: string, preview: string): QueuedTurnSummary {
  return { id, kind: "human", sender: "You", preview, queued_at: 1_700_000_000 };
}

function seededRandom(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return state / 0x1_0000_0000;
  };
}

function randomEvents(random: () => number, count: number): RunStateEvent[] {
  const phases = ["idle", "thinking", "tool", "streaming"];
  const events: RunStateEvent[] = [];
  for (let i = 0; i < count; i += 1) {
    const missionId = `m-${Math.floor(random() * 4)}`;
    const workerId = random() < 0.35 ? null : `w-${Math.floor(random() * 6)}`;
    events.push({
      missionId,
      workerId,
      status: status({
        phase: phases[Math.floor(random() * phases.length)]!,
        detail: `step ${Math.floor(random() * 3)}`,
      }),
    });
  }
  return events;
}

describe("sameRunStatus", () => {
  it("treats two reports with the same content as equal", () => {
    assert.equal(sameRunStatus(status(), status()), true);
    assert.equal(sameRunStatus(null, null), true);
    assert.equal(sameRunStatus(undefined, undefined), true);
  });

  it("tells a missing report from a present one", () => {
    assert.equal(sameRunStatus(null, status()), false);
    assert.equal(sameRunStatus(status(), undefined), false);
  });

  it("notices a change in any field the console shows", () => {
    const base = status({ queued_items: [queued("q1", "first")] });
    const changes: Partial<AgentRunStatus>[] = [
      { phase: "tool" },
      { detail: "Other" },
      { model: "other" },
      { session_active: false },
      { updated_at: 1 },
      { started_at: 5 },
      { pid: 42 },
      { last_activity_at: 9 },
      { queued_turns: 2 },
      { queued_human_turns: 1 },
      { queued_auto_turns: 1 },
      { waiting_on_background: true },
      { last_output_preview: "new output" },
      { pid_alive: false },
      { cache_ttl_secs: 300 },
      { cache_touched_at: 12 },
      { last_turn_cache_read_tokens: 10 },
      { last_turn_cache_write_tokens: 10 },
      { last_turn_input_tokens: 10 },
      { queued_items: [] },
      { queued_items: [queued("q2", "first")] },
      { queued_items: [queued("q1", "edited")] },
      { sandbox: { stage: "starting_vm", provider: "boat" } },
    ];
    for (const change of changes) {
      assert.equal(
        sameRunStatus(base, { ...base, ...change }),
        false,
        `missed a change in ${Object.keys(change).join(", ")}`,
      );
    }
  });
});

describe("the MicroVM side of a turn", () => {
  it("is part of what makes two reports differ, stage by stage", () => {
    // why: a room's pill follows these stages, so a report that only moved a stage on must still be drawn
    const starting = status({ sandbox: { stage: "starting_vm", provider: "boat" } });
    assert.equal(sameRunStatus(starting, status({ sandbox: { stage: "starting_vm", provider: "boat" } })), true);
    assert.equal(sameRunStatus(starting, status({ sandbox: { stage: "copying", provider: "boat" } })), false);
    assert.equal(sameRunStatus(starting, status({ sandbox: { stage: "starting_vm", provider: "e2b" } })), false);
    assert.equal(
      sameRunStatus(
        status({ sandbox: { stage: "failed", provider: "boat", detail: "boat: temporarily unavailable, HTTP 502" } }),
        status({ sandbox: { stage: "failed", provider: "boat", detail: "boat: credential rejected, HTTP 401" } }),
      ),
      false,
    );
    assert.equal(sameRunStatus(starting, status()), false);
    assert.equal(sameRunStatus(status({ sandbox: null }), status()), true);
  });
});

describe("runStateEventKey", () => {
  it("gives a Captain and each of its crewmates different keys", () => {
    const keys = new Set([
      runStateEventKey({ missionId: "m-1", workerId: null, status: status() }),
      runStateEventKey({ missionId: "m-1", workerId: "w-1", status: status() }),
      runStateEventKey({ missionId: "m-1", workerId: "w-2", status: status() }),
      runStateEventKey({ missionId: "m-2", workerId: null, status: status() }),
      runStateEventKey({ missionId: "m-2", workerId: "w-1", status: status() }),
    ]);
    assert.equal(keys.size, 5);
  });

  it("cannot be confused by ids that contain separators", () => {
    const a = runStateEventKey({ missionId: "m:1", workerId: "2", status: status() });
    const b = runStateEventKey({ missionId: "m", workerId: "1:2", status: status() });
    assert.notEqual(a, b);
  });

  it("is the same for two reports from one agent", () => {
    assert.equal(
      runStateEventKey({ missionId: "m-1", workerId: "w-1", status: status({ phase: "tool" }) }),
      runStateEventKey({ missionId: "m-1", workerId: "w-1", status: status({ phase: "idle" }) }),
    );
  });
});

describe("folding run state events", () => {
  it("applies Captain reports by Captain id and ignores crewmate reports", () => {
    const thinking = status({ phase: "thinking" });
    const next = foldCaptainRunStates({}, [
      { missionId: "m-1", workerId: null, status: thinking },
      { missionId: "m-1", workerId: "w-1", status: status({ phase: "tool" }) },
    ]);
    assert.deepEqual(Object.keys(next), ["m-1"]);
    assert.equal(next["m-1"], thinking);
  });

  it("applies crewmate reports only for the open Captain", () => {
    const tool = status({ phase: "tool" });
    const events: RunStateEvent[] = [
      { missionId: "m-1", workerId: "w-1", status: tool },
      { missionId: "m-2", workerId: "w-9", status: status() },
      { missionId: "m-1", workerId: null, status: status() },
    ];
    const next = foldWorkerRunStates({}, events, "m-1");
    assert.deepEqual(Object.keys(next), ["w-1"]);
    assert.equal(next["w-1"], tool);
    const none: RunStateMap = {};
    assert.equal(foldWorkerRunStates(none, events, null), none);
  });

  it("keeps the newest report when one agent reports several times in a batch", () => {
    const last = status({ phase: "streaming", detail: "last" });
    const next = foldCaptainRunStates({}, [
      { missionId: "m-1", workerId: null, status: status({ detail: "first" }) },
      { missionId: "m-1", workerId: null, status: status({ detail: "second" }) },
      { missionId: "m-1", workerId: null, status: last },
    ]);
    assert.equal(next["m-1"], last);
  });

  it("returns the same object when a batch brings no news", () => {
    const prev: RunStateMap = { "m-1": status(), "m-2": status({ phase: "idle" }) };
    const same = foldCaptainRunStates(prev, [
      { missionId: "m-1", workerId: null, status: status() },
      { missionId: "m-2", workerId: null, status: status({ phase: "idle" }) },
    ]);
    assert.equal(same, prev);
    assert.equal(foldCaptainRunStates(prev, []), prev);
    const workers: RunStateMap = { "w-1": status() };
    assert.equal(
      foldWorkerRunStates(workers, [{ missionId: "m-1", workerId: "w-1", status: status() }], "m-1"),
      workers,
    );
  });

  it("does not modify the previous map and keeps untouched entries identical", () => {
    const untouched = status({ phase: "idle" });
    const prev: RunStateMap = Object.freeze({ "m-1": status(), "m-2": untouched });
    const next = foldCaptainRunStates(prev, [
      { missionId: "m-1", workerId: null, status: status({ phase: "tool" }) },
    ]);
    assert.notEqual(next, prev);
    assert.equal(prev["m-1"]?.phase, "thinking");
    assert.equal(next["m-1"]?.phase, "tool");
    assert.equal(next["m-2"], untouched);
  });

  it("gives the same result batched as applied one event at a time", () => {
    for (let seed = 1; seed <= 40; seed += 1) {
      const random = seededRandom(seed);
      const events = randomEvents(random, 150);
      let captainsOneByOne: RunStateMap = {};
      let workersOneByOne: RunStateMap = {};
      for (const ev of events) {
        captainsOneByOne = foldCaptainRunStates(captainsOneByOne, [ev]);
        workersOneByOne = foldWorkerRunStates(workersOneByOne, [ev], "m-1");
      }
      // batches of random size, as frames would cut them
      let captainsBatched: RunStateMap = {};
      let workersBatched: RunStateMap = {};
      for (let at = 0; at < events.length; ) {
        const size = 1 + Math.floor(random() * 30);
        const batch = events.slice(at, at + size);
        captainsBatched = foldCaptainRunStates(captainsBatched, batch);
        workersBatched = foldWorkerRunStates(workersBatched, batch, "m-1");
        at += size;
      }
      assert.deepEqual(captainsBatched, captainsOneByOne, `seed ${seed}: Captains differ`);
      assert.deepEqual(workersBatched, workersOneByOne, `seed ${seed}: crewmates differ`);
    }
  });

  it("gives the same result when a batch is first reduced to the newest report per agent", () => {
    for (let seed = 1; seed <= 40; seed += 1) {
      const random = seededRandom(seed * 7);
      const events = randomEvents(random, 120);
      const newest = new Map<string, RunStateEvent>();
      for (const ev of events) {
        const key = runStateEventKey(ev);
        newest.delete(key);
        newest.set(key, ev);
      }
      const reduced = [...newest.values()];
      assert.deepEqual(foldCaptainRunStates({}, reduced), foldCaptainRunStates({}, events));
      assert.deepEqual(
        foldWorkerRunStates({}, reduced, "m-2"),
        foldWorkerRunStates({}, events, "m-2"),
      );
    }
  });
});

describe("foldTopologyRunStates", () => {
  const topology = (): TopologyResponse => ({
    projects: [],
    missions: [],
    workers: [],
    captain_run_states: { "m-1": status() },
    worker_run_states: { "w-1": status() },
    open_inbox_counts: {},
    workspaces: [],
    recent_signals: [],
  });

  it("stays null while no map snapshot is loaded", () => {
    assert.equal(
      foldTopologyRunStates(null, [{ missionId: "m-1", workerId: null, status: status() }]),
      null,
    );
  });

  it("updates Captains and crewmates of every Captain", () => {
    const prev = topology();
    const next = foldTopologyRunStates(prev, [
      { missionId: "m-1", workerId: null, status: status({ phase: "tool" }) },
      { missionId: "m-7", workerId: "w-70", status: status({ phase: "streaming" }) },
    ]);
    assert.ok(next);
    assert.notEqual(next, prev);
    assert.equal(next.captain_run_states["m-1"]?.phase, "tool");
    assert.equal(next.worker_run_states["w-70"]?.phase, "streaming");
    assert.equal(next.worker_run_states["w-1"], prev.worker_run_states["w-1"]);
    assert.equal(next.missions, prev.missions);
  });

  it("returns the same snapshot when nothing changed", () => {
    const prev = topology();
    assert.equal(
      foldTopologyRunStates(prev, [
        { missionId: "m-1", workerId: null, status: status() },
        { missionId: "m-1", workerId: "w-1", status: status() },
      ]),
      prev,
    );
  });
});

describe("reconcileRunStates", () => {
  it("returns the previous map when the snapshot has the same content", () => {
    const prev: RunStateMap = { a: status(), b: status({ phase: "idle" }) };
    assert.equal(reconcileRunStates(prev, { a: status(), b: status({ phase: "idle" }) }), prev);
    assert.equal(reconcileRunStates(prev, prev), prev);
    const empty: RunStateMap = {};
    assert.equal(reconcileRunStates(empty, {}), empty);
  });

  it("drops agents that are missing from the snapshot", () => {
    const prev: RunStateMap = { a: status(), b: status() };
    const next = reconcileRunStates(prev, { a: status() });
    assert.deepEqual(Object.keys(next), ["a"]);
    assert.equal(next["a"], prev["a"]);
  });

  it("adds new agents and replaces changed ones, keeping unchanged ones identical", () => {
    const prev: RunStateMap = { a: status(), b: status() };
    const changed = status({ phase: "tool" });
    const added = status({ phase: "idle" });
    const next = reconcileRunStates(prev, { a: status(), b: changed, c: added });
    assert.equal(next["a"], prev["a"]);
    assert.equal(next["b"], changed);
    assert.equal(next["c"], added);
    assert.deepEqual(Object.keys(prev), ["a", "b"]);
  });

  it("notices a swap of one agent for another when the count stays the same", () => {
    const prev: RunStateMap = { a: status(), b: status() };
    const next = reconcileRunStates(prev, { a: status(), c: status() });
    assert.notEqual(next, prev);
    assert.deepEqual(Object.keys(next), ["a", "c"]);
  });
});
