import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { Mission, Worker } from "../src/api/types";
import {
  applyFleetWorkers,
  applyMissionWorkers,
  createFleetSyncScheduler,
  createRowPatches,
  dropPrompts,
  fleetSyncScopeForEvent,
  keepIfSameJson,
  mapSettledWithLimit,
  mergeWorkersPreservingPrompt,
  overlayRows,
  patchMissions,
  patchWorkers,
  readMissionCrews,
  reconcileRowsById,
  replaceMission,
  sameWorkerSummary,
  withPrompt,
  type FleetSyncRequest,
  type WorkersByMission,
} from "../src/lib/fleetSync";
import { USAGE, makeMission, makeWorker, reread } from "./helpers/fixtures";

/** A fleet of `captains` Captains with `perCaptain` crewmates each. */
function fleet(captains: number, perCaptain: number): { map: WorkersByMission; all: Worker[] } {
  const map = new Map<string, readonly Worker[]>();
  const all: Worker[] = [];
  for (let c = 1; c <= captains; c += 1) {
    const crew = Array.from({ length: perCaptain }, (_, i) => makeWorker(`w-${c}-${i + 1}`, `m-${c}`));
    map.set(`m-${c}`, crew);
    all.push(...crew);
  }
  return { map, all };
}

/** Each field a crewmate row shows somewhere in the console, with a changed value. */
const DISPLAY_FIELD_CHANGES: readonly (readonly [string, Partial<Worker>])[] = [
  ["name", { name: "Renamed" }],
  ["avatar", { avatar: "fox" }],
  ["title", { title: "Another task" }],
  ["prompt", { prompt: "Do something else" }],
  ["provider", { provider: "codex" }],
  ["model", { model: "another-model" }],
  ["reasoning_effort", { reasoning_effort: "high" }],
  ["state", { state: "ready_for_review" }],
  ["last_summary", { last_summary: "Finished the first step" }],
  ["updated_at", { updated_at: 1_800_000_999 }],
  ["session_id", { session_id: "s-2" }],
  ["account_id", { account_id: "acct-2" }],
  ["parent_worker_id", { parent_worker_id: "w-1-2" }],
  ["depth", { depth: 2 }],
  ["sandbox_profile_id", { sandbox_profile_id: "sbx-1" }],
  ["usage.input_tokens", { usage: { ...USAGE, input_tokens: 10 } }],
  ["usage.output_tokens", { usage: { ...USAGE, output_tokens: 10 } }],
  ["usage.reasoning_tokens", { usage: { ...USAGE, reasoning_tokens: 10 } }],
  ["usage.cache_read_tokens", { usage: { ...USAGE, cache_read_tokens: 10 } }],
  ["usage.cache_write_tokens", { usage: { ...USAGE, cache_write_tokens: 10 } }],
  ["usage.context_tokens", { usage: { ...USAGE, context_tokens: 10 } }],
  ["usage.context_limit", { usage: { ...USAGE, context_limit: 1_000_000 } }],
  ["usage.estimated_cost_micros", { usage: { ...USAGE, estimated_cost_micros: 10 } }],
  ["cache_ttl_secs", { cache_ttl_secs: 300 }],
  ["cache_touched_at", { cache_touched_at: 1_800_000_500 }],
  ["last_turn_cache_read_tokens", { last_turn_cache_read_tokens: 7 }],
];

describe("crew rows keep their identity across reads", () => {
  it("treats a re-read row with the same data as the same row", () => {
    const row = makeWorker("w-1", "m-1");
    const [again] = reread([row]);
    assert.ok(again);
    assert.notEqual(again, row);
    assert.equal(sameWorkerSummary(row, again), true);
  });

  for (const [field, change] of DISPLAY_FIELD_CHANGES) {
    it(`sees a change of ${field}`, () => {
      const row = makeWorker("w-1", "m-1", { session_id: "s-1" });
      assert.equal(sameWorkerSummary(row, { ...row, ...change }), false);
    });
  }

  it("returns the very same array and rows when a crew is read again unchanged", () => {
    const crew = [makeWorker("w-1", "m-1"), makeWorker("w-2", "m-1"), makeWorker("w-3", "m-1")];
    const merged = mergeWorkersPreservingPrompt(crew, reread(crew));
    assert.equal(merged, crew);
  });

  it("keeps the unchanged rows when one row changes", () => {
    const crew = [makeWorker("w-1", "m-1"), makeWorker("w-2", "m-1"), makeWorker("w-3", "m-1")];
    const next = reread(crew);
    next[1] = { ...next[1]!, state: "ready_for_review" };
    const merged = mergeWorkersPreservingPrompt(crew, next);
    assert.notEqual(merged, crew);
    assert.equal(merged[0], crew[0]);
    assert.equal(merged[2], crew[2]);
    assert.equal(merged[1]!.state, "ready_for_review");
  });

  it("makes a new array when a crewmate joins, leaves, or the order changes", () => {
    const crew = [makeWorker("w-1", "m-1"), makeWorker("w-2", "m-1")];
    const joined = mergeWorkersPreservingPrompt(crew, [...reread(crew), makeWorker("w-3", "m-1")]);
    assert.equal(joined.length, 3);
    assert.equal(joined[0], crew[0]);
    const left = mergeWorkersPreservingPrompt(crew, reread(crew).slice(0, 1));
    assert.deepEqual(left, [crew[0]]);
    assert.equal(left[0], crew[0]);
    const reordered = mergeWorkersPreservingPrompt(crew, reread(crew).reverse());
    assert.notEqual(reordered, crew);
    assert.deepEqual(reordered, [crew[1], crew[0]]);
  });

  it("carries a prompt over a light read that leaves prompts out", () => {
    const crew = [makeWorker("w-1", "m-1", { prompt: "Build the thing" })];
    const light = reread(crew).map((w) => ({ ...w, prompt: "" }));
    assert.equal(mergeWorkersPreservingPrompt(crew, light), crew);
    const changed = light.map((w) => ({ ...w, last_summary: "Half way" }));
    const merged = mergeWorkersPreservingPrompt(crew, changed);
    assert.equal(merged[0]!.prompt, "Build the thing");
    assert.equal(merged[0]!.last_summary, "Half way");
  });

  it("keeps the same empty list for a Captain that still has no crew", () => {
    const none: readonly Worker[] = [];
    assert.equal(mergeWorkersPreservingPrompt(none, []), none);
  });
});

describe("one Captain's crew read leaves every other Captain alone", () => {
  it("returns the same map when the read changed nothing", () => {
    const { map } = fleet(32, 30);
    const next = applyMissionWorkers(map, [["m-7", reread(map.get("m-7")!)]]);
    assert.equal(next, map);
  });

  it("replaces only the changed Captain's array and keeps the other 31 exactly", () => {
    const { map } = fleet(32, 30);
    const changed = reread(map.get("m-7")!);
    changed[4] = { ...changed[4]!, state: "ready_for_review" };
    const next = applyMissionWorkers(map, [["m-7", changed]]);
    assert.notEqual(next, map);
    assert.notEqual(next.get("m-7"), map.get("m-7"));
    for (const [missionId, crew] of map) {
      if (missionId !== "m-7") {
        assert.equal(next.get(missionId), crew, `${missionId} kept its array`);
      }
    }
    // inside the changed crew, the 29 rows that did not change are the same objects too
    const before = map.get("m-7")!;
    const after = next.get("m-7")!;
    assert.equal(after.filter((w, i) => w === before[i]).length, 29);
  });

  it("applies several Captains in one step", () => {
    const { map } = fleet(6, 3);
    const a = reread(map.get("m-2")!).map((w) => ({ ...w, last_summary: "new" }));
    const b = reread(map.get("m-5")!);
    const next = applyMissionWorkers(map, [
      ["m-2", a],
      ["m-5", b],
    ]);
    assert.notEqual(next.get("m-2"), map.get("m-2"));
    assert.equal(next.get("m-5"), map.get("m-5"));
    assert.equal(next.get("m-1"), map.get("m-1"));
  });

  it("adds a first crew, drops an emptied one, and ignores a Captain that stays empty", () => {
    const { map } = fleet(2, 2);
    const first = applyMissionWorkers(map, [["m-9", [makeWorker("w-9-1", "m-9")]]]);
    assert.equal(first.get("m-9")!.length, 1);
    assert.equal(first.get("m-1"), map.get("m-1"));
    const emptied = applyMissionWorkers(first, [["m-9", []]]);
    assert.equal(emptied.has("m-9"), false);
    assert.equal(applyMissionWorkers(map, [["m-9", []]]), map);
  });
});

describe("a whole-fleet read keeps what did not change", () => {
  it("returns the same map when no crewmate changed", () => {
    const { map, all } = fleet(32, 30);
    assert.equal(applyFleetWorkers(map, reread(all)), map);
  });

  it("keeps the array of every Captain whose crew is the same", () => {
    const { map, all } = fleet(32, 30);
    const next = reread(all);
    const at = next.findIndex((w) => w.id === "w-3-10");
    next[at] = { ...next[at]!, last_summary: "moved on" };
    const applied = applyFleetWorkers(map, next);
    assert.notEqual(applied, map);
    assert.notEqual(applied.get("m-3"), map.get("m-3"));
    let kept = 0;
    for (const [missionId, crew] of map) {
      if (applied.get(missionId) === crew) {
        kept += 1;
      }
    }
    assert.equal(kept, 31);
  });

  it("drops a Captain whose crew is gone from the read", () => {
    const { map, all } = fleet(3, 2);
    const applied = applyFleetWorkers(
      map,
      reread(all).filter((w) => w.mission_id !== "m-2"),
    );
    assert.equal(applied.has("m-2"), false);
    assert.equal(applied.get("m-1"), map.get("m-1"));
  });

  it("does not let an older whole-fleet answer replace a crew that was read on its own since", () => {
    const { map, all } = fleet(3, 2);
    const stale = reread(all).map((w) => (w.mission_id === "m-2" ? { ...w, state: "queued" as const } : w));
    const applied = applyFleetWorkers(map, stale, (missionId) => missionId === "m-2");
    assert.equal(applied, map);
  });
});

describe("re-read lists of other rows", () => {
  it("keeps the same value when the data is the same", () => {
    const usage = [{ provider: "claude", windows: [{ used: 1, limit: 5 }], note: null }];
    const again = structuredClone(usage);
    assert.equal(keepIfSameJson(usage, again), usage);
    again[0]!.windows[0]!.used = 2;
    assert.equal(keepIfSameJson(usage, again), again);
  });

  it("tells a missing field from an undefined one and an array from an object", () => {
    const withB: unknown = { a: 1, b: undefined };
    const withoutB: unknown = { a: 1 };
    assert.equal(keepIfSameJson(withoutB, withB), withB);
    const list: unknown = [];
    const record: unknown = {};
    assert.equal(keepIfSameJson(list, record), record);
  });

  it("keeps the Captain list and every unchanged Captain as the same objects", () => {
    const missions = [makeMission("m-1"), makeMission("m-2"), makeMission("m-3")];
    const same = missions.map((m) => ({ ...m, usage: { ...m.usage } }));
    assert.equal(reconcileRowsById(missions, same), missions);

    const changed = missions.map((m) => ({ ...m, usage: { ...m.usage } }));
    changed[1] = { ...changed[1]!, usage: { ...USAGE, output_tokens: 99 } };
    const next = reconcileRowsById(missions, changed);
    assert.notEqual(next, missions);
    assert.equal(next[0], missions[0]);
    assert.equal(next[2], missions[2]);
    assert.equal(next[1]!.usage.output_tokens, 99);
  });

  it("sees a field the console does not know about yet", () => {
    const missions = [makeMission("m-1")];
    const withNewField = [{ ...missions[0]!, some_future_field: 1 } as Mission];
    assert.notEqual(reconcileRowsById(missions, withNewField), missions);
  });

  it("swaps one re-read Captain in, or leaves the list alone when it is the same", () => {
    const missions = [makeMission("m-1"), makeMission("m-2")];
    assert.equal(replaceMission(missions, { ...missions[1]!, usage: { ...USAGE } }), missions);
    const renamed = { ...missions[1]!, captain_name: "Grace" };
    const next = replaceMission(missions, renamed);
    assert.notEqual(next, missions);
    assert.equal(next[0], missions[0]);
    assert.equal(next[1], renamed);
    assert.equal(replaceMission(missions, makeMission("m-404")), missions);
  });
});

describe("which read a live event asks for", () => {
  it("asks only for the named Captain's crew on a crewmate event", () => {
    for (const type of ["worker.spawned", "worker.running", "worker.ready_for_review", "worker.failed", "worker.aborted", "worker.destroyed", "worker.profile_updated"]) {
      assert.deepEqual(fleetSyncScopeForEvent(type, "m-7"), { kind: "mission-workers", missionId: "m-7" });
    }
  });

  it("asks for the whole fleet when the Captain list itself may have changed", () => {
    for (const type of ["mission.created", "mission.updated", "mission.deleted", "mission.moved", "project.updated", "workspace.updated"]) {
      assert.deepEqual(fleetSyncScopeForEvent(type, "m-7"), { kind: "fleet" });
    }
  });

  it("asks for the whole fleet when a crewmate event does not say whose crew it is", () => {
    assert.deepEqual(fleetSyncScopeForEvent("worker.running", null), { kind: "fleet" });
    assert.deepEqual(fleetSyncScopeForEvent("worker.running", undefined), { kind: "fleet" });
    assert.deepEqual(fleetSyncScopeForEvent("worker.running", ""), { kind: "fleet" });
  });
});

/** A clock and timer a test moves by hand. */
function fakeClock() {
  let now = 10_000;
  let nextId = 1;
  const timers = new Map<number, { at: number; fn: () => void }>();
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
    advance(ms: number) {
      const end = now + ms;
      for (;;) {
        const due = Array.from(timers.entries())
          .filter(([, t]) => t.at <= end)
          .sort((a, b) => a[1].at - b[1].at)[0];
        if (!due) {
          break;
        }
        timers.delete(due[0]);
        now = due[1].at;
        due[1].fn();
      }
      now = end;
    },
  };
}

/** A daemon stand-in that records every crew read it is asked for. */
function recordingClient(crews: WorkersByMission) {
  const calls: { missionId: string | undefined; lite: boolean }[] = [];
  return {
    calls,
    listWorkers(missionId?: string, opts?: { readonly lite?: boolean }) {
      calls.push({ missionId, lite: opts?.lite === true });
      const workers = missionId ? (crews.get(missionId) ?? []) : Array.from(crews.values()).flat();
      return Promise.resolve({ workers });
    },
  };
}

/** The scheduler wired to a recording daemon the way the console wires it to the real one. */
function wiredScheduler(crews: WorkersByMission, opts: { maxScopedMissions?: number } = {}) {
  const clock = fakeClock();
  const client = recordingClient(crews);
  const fleetReads: FleetSyncRequest[] = [];
  const crewReads: Promise<unknown>[] = [];
  const scheduler = createFleetSyncScheduler({
    syncFleet: (req) => {
      fleetReads.push(req);
      if (req.includeWorkers) {
        crewReads.push(client.listWorkers(undefined, { lite: true }));
      }
    },
    syncMissionWorkers: (missionIds) => {
      crewReads.push(readMissionCrews(client, missionIds));
    },
    now: clock.now,
    setTimer: clock.setTimer,
    clearTimer: clock.clearTimer,
    ...opts,
  });
  return { clock, client, fleetReads, crewReads, scheduler };
}

describe("crewmate events read one Captain's crew, not the fleet", () => {
  it("turns a burst of events for one Captain into a single light read of that Captain", async () => {
    const { map } = fleet(32, 30);
    const { clock, client, fleetReads, crewReads, scheduler } = wiredScheduler(map);
    for (let i = 0; i < 300; i += 1) {
      scheduler.noteMissionOrWorkerEvent(i % 2 === 0 ? "worker.running" : "worker.ready_for_review", "m-7");
    }
    assert.equal(client.calls.length, 0, "nothing is read until the burst settles");
    clock.advance(300);
    await Promise.all(crewReads);
    assert.deepEqual(client.calls, [{ missionId: "m-7", lite: true }]);
    assert.deepEqual(fleetReads, [], "the Captain list and the fleet-wide crew list are not read");
  });

  it("reads each busy Captain once, and never the whole fleet", async () => {
    const { map } = fleet(32, 30);
    const { clock, client, fleetReads, crewReads, scheduler } = wiredScheduler(map);
    const busy = ["m-1", "m-4", "m-9", "m-20"];
    for (let i = 0; i < 200; i += 1) {
      scheduler.noteMissionOrWorkerEvent("worker.running", busy[i % busy.length]);
    }
    clock.advance(300);
    await Promise.all(crewReads);
    assert.deepEqual(
      client.calls.map((c) => c.missionId).sort(),
      [...busy].sort(),
    );
    assert.ok(client.calls.every((c) => c.lite && c.missionId !== undefined));
    assert.deepEqual(fleetReads, []);
  });

  it("the read it makes is far smaller than the fleet-wide one", async () => {
    const { map, all } = fleet(32, 30);
    const client = recordingClient(map);
    const [one] = await readMissionCrews(client, ["m-7"]);
    assert.ok(one && one.status === "fulfilled");
    assert.equal(one.value.workers.length, 30);
    assert.equal(all.length, 960);
  });

  it("keeps reading at most once per gap while events keep arriving", async () => {
    const { map } = fleet(4, 3);
    const { clock, client, crewReads, scheduler } = wiredScheduler(map);
    // ten seconds of events, one every 10 ms
    for (let t = 0; t < 10_000; t += 10) {
      scheduler.noteMissionOrWorkerEvent("worker.running", "m-2");
      clock.advance(10);
    }
    clock.advance(5_000);
    await Promise.all(crewReads);
    // the first read comes 300 ms in, then one every 2 s: 0.3, 2.3, 4.3, 6.3, 8.3, 10.3
    assert.equal(client.calls.length, 6);
    assert.ok(client.calls.every((c) => c.missionId === "m-2" && c.lite));
    assert.equal(clock.pending(), 0);
  });

  it("falls back to one whole-fleet read when more Captains are busy than it reads one by one", async () => {
    const { map } = fleet(32, 30);
    const { clock, client, fleetReads, crewReads, scheduler } = wiredScheduler(map);
    for (let c = 1; c <= 9; c += 1) {
      scheduler.noteMissionOrWorkerEvent("worker.running", `m-${c}`);
    }
    clock.advance(300);
    await Promise.all(crewReads);
    assert.deepEqual(fleetReads, [{ includeProjects: false, includeWorkers: true }]);
    assert.deepEqual(client.calls, [{ missionId: undefined, lite: true }]);
  });

  it("reads up to the limit one by one", async () => {
    const { map } = fleet(32, 30);
    const { clock, client, fleetReads, crewReads, scheduler } = wiredScheduler(map);
    for (let c = 1; c <= 8; c += 1) {
      scheduler.noteMissionOrWorkerEvent("worker.running", `m-${c}`);
    }
    clock.advance(300);
    await Promise.all(crewReads);
    assert.equal(client.calls.length, 8);
    assert.ok(client.calls.every((c) => c.missionId !== undefined && c.lite));
    assert.deepEqual(fleetReads, []);
  });
});

describe("events that change the Captain list still read the fleet", () => {
  it("reads the whole fleet on a mission event, and that read covers the crews waiting for their own", async () => {
    const { map } = fleet(4, 3);
    const { clock, client, fleetReads, crewReads, scheduler } = wiredScheduler(map);
    scheduler.noteMissionOrWorkerEvent("worker.running", "m-2");
    scheduler.noteMissionOrWorkerEvent("mission.updated", "m-3");
    scheduler.noteMissionOrWorkerEvent("worker.running", "m-4");
    clock.advance(300);
    await Promise.all(crewReads);
    assert.deepEqual(fleetReads, [{ includeProjects: false, includeWorkers: true }]);
    assert.deepEqual(client.calls, [{ missionId: undefined, lite: true }]);
  });

  it("reads projects too after a project event", () => {
    const { map } = fleet(2, 1);
    const { clock, fleetReads, scheduler } = wiredScheduler(map);
    scheduler.requestFleet(true);
    scheduler.noteMissionOrWorkerEvent("worker.running", "m-1");
    clock.advance(300);
    assert.deepEqual(fleetReads, [{ includeProjects: true, includeWorkers: true }]);
  });

  it("reads only the Captain list for an open-question event, alongside any busy crew", async () => {
    const { map } = fleet(4, 3);
    const { clock, client, fleetReads, crewReads, scheduler } = wiredScheduler(map);
    scheduler.requestMissions();
    scheduler.noteMissionOrWorkerEvent("worker.running", "m-2");
    clock.advance(300);
    await Promise.all(crewReads);
    assert.deepEqual(fleetReads, [{ includeProjects: false, includeWorkers: false }]);
    assert.deepEqual(client.calls, [{ missionId: "m-2", lite: true }]);
  });

  it("reads nothing after it is disposed", () => {
    const { map } = fleet(2, 1);
    const { clock, client, fleetReads, scheduler } = wiredScheduler(map);
    scheduler.noteMissionOrWorkerEvent("worker.running", "m-1");
    scheduler.dispose();
    scheduler.noteMissionOrWorkerEvent("worker.running", "m-2");
    clock.advance(10_000);
    assert.equal(client.calls.length, 0);
    assert.deepEqual(fleetReads, []);
    assert.equal(clock.pending(), 0);
  });
});

describe("reading several crews at once", () => {
  it("runs at most the given number of reads at a time and keeps the answers in order", async () => {
    let running = 0;
    let peak = 0;
    const results = await mapSettledWithLimit([1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 4, async (n) => {
      running += 1;
      peak = Math.max(peak, running);
      await new Promise((resolve) => setTimeout(resolve, 2));
      running -= 1;
      return n * 2;
    });
    assert.equal(peak, 4);
    assert.deepEqual(
      results.map((r) => (r.status === "fulfilled" ? r.value : null)),
      [2, 4, 6, 8, 10, 12, 14, 16, 18, 20],
    );
  });

  it("lets one failed crew read fail alone", async () => {
    const { map } = fleet(3, 2);
    const client = {
      listWorkers(missionId: string, opts: { readonly lite: true }) {
        assert.equal(opts.lite, true);
        return missionId === "m-2"
          ? Promise.reject(new Error("request timed out"))
          : Promise.resolve({ workers: map.get(missionId) ?? [] });
      },
    };
    const results = await readMissionCrews(client, ["m-1", "m-2", "m-3"]);
    assert.deepEqual(
      results.map((r) => r.status),
      ["fulfilled", "rejected", "fulfilled"],
    );
  });

  it("answers an empty request with an empty list", async () => {
    assert.deepEqual(await mapSettledWithLimit([], 4, async () => 1), []);
  });
});

describe("rows that events bring", () => {
  it("replace one crewmate and leave every other row, and every other crew, the same objects", () => {
    const { map } = fleet(3, 4);
    const row = { ...map.get("m-2")![1]!, state: "ready_for_review" as const };
    const next = patchWorkers(map, [row]);
    assert.equal(next.get("m-2")![1]!.state, "ready_for_review");
    assert.equal(next.get("m-1"), map.get("m-1"));
    for (const i of [0, 2, 3]) {
      assert.equal(next.get("m-2")![i], map.get("m-2")![i]);
    }
  });

  it("change nothing when they say what is known", () => {
    const { map } = fleet(2, 3);
    assert.equal(patchWorkers(map, reread(map.get("m-1")!)), map);
  });

  it("keep a prompt that was read, since they never carry one", () => {
    const map = new Map([["m-1", [makeWorker("w-1", "m-1", { prompt: "Do it well." })]]]);
    const next = patchWorkers(map, [makeWorker("w-1", "m-1", { last_summary: "Half way" })]);
    assert.equal(next.get("m-1")![0]!.prompt, "Do it well.");
    assert.equal(next.get("m-1")![0]!.last_summary, "Half way");
  });

  it("add a new crewmate where the daemon lists it, and move one whose depth changed", () => {
    const at = (id: string, depth: number, created_at: number) => makeWorker(id, "m-1", { depth, created_at });
    const map = new Map([["m-1", [at("a", 1, 10), at("b", 1, 30), at("c", 2, 5)]]]);
    const order = (rows: readonly Worker[]) => patchWorkers(map, rows).get("m-1")!.map((w) => w.id);
    assert.deepEqual(order([at("n", 1, 20)]), ["a", "n", "b", "c"]);
    assert.deepEqual(order([at("n", 2, 9)]), ["a", "b", "c", "n"]);
    assert.deepEqual(order([at("c", 1, 5)]), ["c", "a", "b"]);
    assert.deepEqual(patchWorkers(new Map(), [at("a", 1, 1)]).get("m-1")!.length, 1);
  });

  it("put a Captain in its place, new or moved", () => {
    const missions = [1, 2, 4].map((n) => makeMission(`m-${n}`, { sort_order: n }));
    const order = (row: Mission) => patchMissions(missions, [row]).map((m) => m.id);
    assert.deepEqual(order(makeMission("m-3", { sort_order: 3 })), ["m-1", "m-2", "m-3", "m-4"]);
    assert.deepEqual(order(makeMission("m-1", { sort_order: 9 })), ["m-2", "m-4", "m-1"]);
    assert.deepEqual(order(makeMission("m-2", { sort_order: 2, title: "New" })), ["m-1", "m-2", "m-4"]);
    assert.equal(patchMissions(missions, [{ ...missions[0]! }]), missions, "and change nothing when nothing changed");
  });

  it("win over a read that began before they came, and not over one that began after", () => {
    const patches = createRowPatches<Worker>();
    const [old, fresh] = [makeWorker("w-1", "m-1"), makeWorker("w-1", "m-1", { title: "Fresh" })];
    const other = makeWorker("w-2", "m-1");
    patches.note(fresh, 5);
    assert.deepEqual(overlayRows([old, other], patches.since(4)), [fresh, other]);
    assert.deepEqual(overlayRows([other], patches.since(4)), [other, fresh], "a crewmate made since is added");
    const read = [old, other];
    assert.equal(overlayRows(read, patches.since(5)), read);
    patches.drop("w-1");
    assert.deepEqual(patches.since(0), []);
  });

  it("are remembered up to a limit", () => {
    const patches = createRowPatches<{ readonly id: string }>();
    for (let i = 0; i < 2_000; i += 1) {
      patches.note({ id: `w-${i}` }, 1);
    }
    const held = patches.since(0);
    assert.equal(held.length, 512);
    assert.equal(held.at(-1)!.id, "w-1999");
  });
});

describe("prompts of crewmates", () => {
  it("are put on one crewmate, and taken off all but the open one", () => {
    const { map } = fleet(2, 3);
    const read = withPrompt(withPrompt(map, "m-1", "w-1-2", "Long one"), "m-2", "w-2-1", "Long two");
    assert.equal(read.get("m-1")![1]!.prompt, "Long one");
    assert.equal(read.get("m-1")![0], map.get("m-1")![0]);
    const left = dropPrompts(read, (w) => w.id === "w-1-2");
    assert.equal(left.get("m-1"), read.get("m-1"));
    assert.equal(left.get("m-2")![0]!.prompt, "");
    assert.equal(dropPrompts(left, (w) => w.id === "w-1-2"), left, "nothing changes when nothing is held");
  });

  it("change nothing for a crewmate that is not there, or already has it", () => {
    const { map } = fleet(1, 1);
    assert.equal(withPrompt(map, "m-1", "w-9", "x"), map);
    assert.equal(withPrompt(map, "m-9", "w-1-1", "x"), map);
    const once = withPrompt(map, "m-1", "w-1-1", "x");
    assert.equal(withPrompt(once, "m-1", "w-1-1", "x"), once);
  });
});
