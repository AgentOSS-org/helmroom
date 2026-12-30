import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import { CaptainClient } from "../src/api/client";
import type { Worker } from "../src/api/types";
import {
  FLEET_FINISHED_CREW_LIMIT,
  addMissingFinishedWorkers,
  applyFleetWorkers,
  expandLimitedCrew,
  fleetReadIsWhole,
  isFinishedWorker,
  type WorkersByMission,
} from "../src/lib/fleetSync";
import { makeWorker, reread } from "./helpers/fixtures";

const active = (id: string, missionId = "m-1", over: Partial<Worker> = {}) =>
  makeWorker(id, missionId, { state: "running", ...over });
const finished = (id: string, missionId = "m-1", over: Partial<Worker> = {}) =>
  makeWorker(id, missionId, { state: "aborted", ...over });

const ids = (list: readonly Worker[] | undefined) => (list ?? []).map((w) => w.id);
const every = () => true;

describe("which crewmates are past crew", () => {
  it("counts merged, spun-down and failed crewmates as finished, and no others", () => {
    const states: Worker["state"][] = ["queued", "running", "needs_human", "ready_for_review", "merged", "aborted", "failed"];
    assert.deepEqual(
      states.filter((state) => isFinishedWorker(makeWorker("w", "m-1", { state }))),
      ["merged", "aborted", "failed"],
    );
  });
});

describe("telling a whole fleet read from one that left finished crewmates out", () => {
  const read = (finishedCount: number) => [
    active("w-a"),
    ...Array.from({ length: finishedCount }, (_, i) => finished(`w-f${i}`)),
  ];

  it("is whole when it brought fewer finished crewmates than it asked for: there were no more", () => {
    assert.equal(fleetReadIsWhole(read(0), 48), true);
    assert.equal(fleetReadIsWhole(read(47), 48), true);
  });

  it("is not known to be whole when it brought exactly as many as it asked for", () => {
    assert.equal(fleetReadIsWhole(read(48), 48), false);
  });

  it("is whole when it brought more than it asked for: an older daemon ignored the limit and sent everyone", () => {
    assert.equal(fleetReadIsWhole(read(49), 48), true);
    assert.equal(fleetReadIsWhole(read(939), 48), true);
  });

  it("asks for few enough that a large fleet's read stays small", () => {
    assert.ok(FLEET_FINISHED_CREW_LIMIT > 0 && FLEET_FINISHED_CREW_LIMIT <= 64);
  });
});

describe("a Captain's crew after a fleet read that left finished crewmates out", () => {
  it("keeps the finished crewmates already held that the read does not name", () => {
    const held = [finished("w-1"), active("w-2"), finished("w-3"), active("w-4")];
    const incoming = [active("w-2"), finished("w-3"), active("w-4")];
    assert.deepEqual(ids(expandLimitedCrew(held, incoming)), ["w-1", "w-2", "w-3", "w-4"]);
  });

  it("drops a crewmate still at work that the read does not name: it is gone", () => {
    const held = [finished("w-1"), active("w-2"), active("w-3")];
    assert.deepEqual(ids(expandLimitedCrew(held, [active("w-3")])), ["w-1", "w-3"]);
  });

  it("takes the read's row for every crewmate it names, a finished one that is working again included", () => {
    const held = [finished("w-1"), finished("w-2")];
    const revived = active("w-1");
    const out = expandLimitedCrew(held, [revived]);
    assert.equal(out[0], revived);
    assert.deepEqual(ids(out), ["w-1", "w-2"]);
  });

  it("adds crewmates the read names for the first time after the ones held", () => {
    const held = [finished("w-1"), active("w-2")];
    assert.deepEqual(ids(expandLimitedCrew(held, [active("w-2"), active("w-9"), finished("w-8")])), [
      "w-1",
      "w-2",
      "w-9",
      "w-8",
    ]);
  });

  it("is the read itself when nothing held was left out, or nothing is held", () => {
    const incoming = [active("w-2"), finished("w-3")];
    assert.equal(expandLimitedCrew([active("w-2"), finished("w-3")], incoming), incoming);
    assert.equal(expandLimitedCrew(undefined, incoming), incoming);
    assert.equal(expandLimitedCrew([], incoming), incoming);
  });
});

describe("applying a fleet read that left finished crewmates out", () => {
  const limited = { isLiveMission: every };

  function held(): Map<string, readonly Worker[]> {
    return new Map<string, readonly Worker[]>([
      ["m-1", [active("w-1a"), finished("w-1x"), finished("w-1y")]],
      ["m-2", [finished("w-2x", "m-2"), finished("w-2y", "m-2")]],
      ["m-3", [active("w-3a", "m-3")]],
    ]);
  }

  it("keeps every Captain's past crew, where a whole read would have taken the missing ones as removed", () => {
    const prev = held();
    const read = [active("w-1a"), finished("w-1y"), active("w-3a", "m-3")];
    const next = applyFleetWorkers(prev, reread(read), undefined, limited);
    assert.deepEqual(ids(next.get("m-1")), ["w-1a", "w-1x", "w-1y"]);
    assert.deepEqual(ids(next.get("m-2")), ["w-2x", "w-2y"], "a Captain the read does not name at all keeps its past crew");
    assert.deepEqual(ids(next.get("m-3")), ["w-3a"]);

    const whole = applyFleetWorkers(prev, reread(read));
    assert.deepEqual(ids(whole.get("m-1")), ["w-1a", "w-1y"]);
    assert.equal(whole.has("m-2"), false);
  });

  it("returns the very same map and rows when the read changed nothing", () => {
    const prev = held();
    const next = applyFleetWorkers(
      prev,
      reread([active("w-1a"), finished("w-1y"), active("w-3a", "m-3")]),
      undefined,
      limited,
    );
    assert.equal(next, prev);
  });

  it("keeps the order held, so reading the fleet and then one crew does not shuffle the list each time", () => {
    const prev = held();
    const next = applyFleetWorkers(
      prev,
      reread([finished("w-1y"), active("w-1a", "m-1", { last_summary: "changed" })]),
      undefined,
      limited,
    );
    assert.deepEqual(ids(next.get("m-1")), ["w-1a", "w-1x", "w-1y"]);
    assert.equal(next.get("m-1")![1], prev.get("m-1")![1], "an untouched row keeps its object");
    assert.notEqual(next.get("m-1")![0], prev.get("m-1")![0]);
  });

  it("removes a crewmate that left while still at work, and the Captain's entry when no crew is left", () => {
    const prev = held();
    const next = applyFleetWorkers(prev, [active("w-1a")], undefined, limited);
    assert.equal(next.has("m-3"), false);
    assert.deepEqual(ids(next.get("m-2")), ["w-2x", "w-2y"]);
  });

  it("drops the crew of a Captain that no longer exists", () => {
    const prev = held();
    const next = applyFleetWorkers(prev, [active("w-1a"), active("w-3a", "m-3")], undefined, {
      isLiveMission: (missionId) => missionId !== "m-2",
    });
    assert.equal(next.has("m-2"), false);
    assert.deepEqual(ids(next.get("m-1")), ["w-1a", "w-1x", "w-1y"]);
  });

  it("still leaves alone a crew that was read on its own after the fleet read began", () => {
    const prev = held();
    const next = applyFleetWorkers(prev, [active("w-3a", "m-3")], (missionId) => missionId === "m-1", limited);
    assert.equal(next.get("m-1"), prev.get("m-1"));
  });

  it("keeps a held prompt for a crewmate the light read brought without one", () => {
    const prev: WorkersByMission = new Map([
      ["m-1", [active("w-1a", "m-1", { prompt: "Build it" }), finished("w-1x", "m-1", { prompt: "Old task" })]],
    ]);
    const next = applyFleetWorkers(prev, [active("w-1a", "m-1", { last_summary: "new" })], undefined, limited);
    assert.equal(next.get("m-1")![0]!.prompt, "Build it");
    assert.equal(next.get("m-1")![1], prev.get("m-1")![1]);
  });
});

describe("an older whole read of a crew that a newer limited fleet read overtook", () => {
  it("adds the finished crewmates the held crew lacks, and changes nothing else", () => {
    const freshRow = active("w-1a", "m-1", { last_summary: "newer" });
    const prev: WorkersByMission = new Map([["m-1", [freshRow, finished("w-1y")]]]);
    const older = [active("w-1a", "m-1", { last_summary: "older" }), finished("w-1x"), finished("w-1y"), active("w-1gone")];
    const next = addMissingFinishedWorkers(prev, [["m-1", older]]);
    assert.deepEqual(ids(next.get("m-1")), ["w-1a", "w-1y", "w-1x"]);
    assert.equal(next.get("m-1")![0], freshRow, "the newer row is not replaced by the older read's");
  });

  it("returns the very same map when nothing is missing", () => {
    const prev: WorkersByMission = new Map([["m-1", [active("w-1a"), finished("w-1x")]]]);
    assert.equal(addMissingFinishedWorkers(prev, [["m-1", reread([active("w-1a"), finished("w-1x")])]]), prev);
    assert.equal(addMissingFinishedWorkers(prev, []), prev);
  });

  it("fills a Captain that has no crew held yet", () => {
    const next = addMissingFinishedWorkers(new Map(), [["m-4", [finished("w-4x", "m-4"), active("w-4a", "m-4")]]]);
    assert.deepEqual(ids(next.get("m-4")), ["w-4x"]);
  });
});

describe("asking the daemon for crewmates", () => {
  const realFetch = globalThis.fetch;
  const asked: string[] = [];

  function stubFetch(): CaptainClient {
    asked.length = 0;
    Object.defineProperty(globalThis, "fetch", {
      configurable: true,
      writable: true,
      value: (input: unknown) => {
        asked.push(String(input));
        return Promise.resolve(
          new Response(JSON.stringify({ workers: [] }), { headers: { "content-type": "application/json" } }),
        );
      },
    });
    return new CaptainClient({ kind: "remote", url: "http://daemon.test", bearerToken: "" });
  }

  afterEach(() => {
    Object.defineProperty(globalThis, "fetch", { configurable: true, writable: true, value: realFetch });
  });

  it("sends neither filter unless asked, as before", async () => {
    const client = stubFetch();
    await client.listWorkers();
    await client.listWorkers("m-1");
    await client.listWorkers("m-1", { lite: true });
    await client.listWorkers(undefined, { lite: true });
    assert.deepEqual(asked, [
      "http://daemon.test/v1/workers",
      "http://daemon.test/v1/workers?mission_id=m-1",
      "http://daemon.test/v1/workers?mission_id=m-1&lite=1",
      "http://daemon.test/v1/workers?lite=1",
    ]);
  });

  it("sends the number of finished crewmates to keep", async () => {
    const client = stubFetch();
    await client.listWorkers(undefined, { lite: true, terminalLimit: 48 });
    await client.listWorkers(undefined, { terminalLimit: 0 });
    await client.listWorkers("m-1", { lite: true, terminalLimit: 5 });
    assert.deepEqual(asked, [
      "http://daemon.test/v1/workers?lite=1&terminal_limit=48",
      "http://daemon.test/v1/workers?terminal_limit=0",
      "http://daemon.test/v1/workers?mission_id=m-1&lite=1&terminal_limit=5",
    ]);
  });

  it("asks for crewmates still at work only, which wins over a number to keep", async () => {
    const client = stubFetch();
    await client.listWorkers(undefined, { lite: true, activeOnly: true });
    await client.listWorkers(undefined, { activeOnly: true, terminalLimit: 10 });
    await client.listWorkers(undefined, { activeOnly: false, terminalLimit: 10 });
    assert.deepEqual(asked, [
      "http://daemon.test/v1/workers?lite=1&active_only=1",
      "http://daemon.test/v1/workers?active_only=1",
      "http://daemon.test/v1/workers?terminal_limit=10",
    ]);
  });

  it("leaves off a limit the daemon would reject, so every crewmate comes back", async () => {
    const client = stubFetch();
    for (const terminalLimit of [-1, 2.5, Number.NaN, Number.POSITIVE_INFINITY]) {
      await client.listWorkers(undefined, { lite: true, terminalLimit });
    }
    assert.deepEqual(asked, Array.from({ length: 4 }, () => "http://daemon.test/v1/workers?lite=1"));
  });
});
