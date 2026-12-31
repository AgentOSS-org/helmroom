import assert from "node:assert/strict";
import { after, before, describe, it } from "node:test";
import type { Mission, Worker } from "../src/api/types";
import { installFakeDaemon } from "./helpers/fakeDaemon";
import { installFakeDom } from "./helpers/fakeDom";
import { makeMission, makeWorker, reread } from "./helpers/fixtures";
import { installRenderCounter } from "./helpers/renderCounter";

// why: this file runs the whole console — the real App, its real API client, and its real event
// handlers — against a stand-in daemon, so what it counts are the requests a user's console would send

const CAPTAINS = 12;
const CREW_PER_CAPTAIN = 8;

const missions: Mission[] = [];
const crews = new Map<string, readonly Worker[]>();
for (let c = 1; c <= CAPTAINS; c += 1) {
  missions.push(makeMission(`m-${c}`, { sort_order: c }));
  crews.set(
    `m-${c}`,
    Array.from({ length: CREW_PER_CAPTAIN }, (_, i) => makeWorker(`w-${c}-${i + 1}`, `m-${c}`)),
  );
}

const win = installFakeDom();
const renders = installRenderCounter();
const daemon = installFakeDaemon(missions, crews);
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { App } = await import("../src/App");
const { ChatComposer, ChatRoom } = await import("../src/components/ChatRoom");
renders.watch("ChatRoom", ChatRoom);
renders.watch("ChatComposer", ChatComposer);

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/** Lets the console run until `done` holds, then a little longer so a late extra request would show. */
async function settle(done: () => boolean, what: string): Promise<void> {
  await act(async () => {
    const deadline = Date.now() + 15_000;
    while (!done()) {
      if (Date.now() > deadline) {
        throw new Error(`Timed out waiting for ${what}`);
      }
      await sleep(20);
    }
    await sleep(250);
  });
}

/** A burst of crewmate state events for one Captain, as a busy crew sends them. */
function crewBurst(missionId: string, count: number): void {
  const stream = daemon.stream();
  for (let i = 0; i < count; i += 1) {
    stream.emit(i % 2 === 0 ? "worker.running" : "worker.ready_for_review", {
      mission_id: missionId,
      worker_id: `w-${missionId.slice(2)}-${1 + (i % CREW_PER_CAPTAIN)}`,
    });
  }
}

/** Changes one crewmate's state on the daemon, so the next read of that crew brings something new. */
function changeCrew(missionId: string, state: Worker["state"]): void {
  const crew = reread(crews.get(missionId)!);
  crew[0] = { ...crew[0]!, state, updated_at: crew[0]!.updated_at + 1 };
  daemon.setCrew(missionId, crew);
}

describe("the running console reads only the crews that changed", () => {
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);

  before(async () => {
    await act(async () => {
      root.render(createElement(App));
    });
    await settle(
      () => host.querySelectorAll(".captain-row-wrap").length === CAPTAINS && host.querySelector('.room-pane[data-place="here"] .chat-title') !== null,
      "the console to load",
    );
  });

  after(async () => {
    await act(async () => {
      root.unmount();
    });
  });

  it("reads the whole fleet once as it loads, as a light read", () => {
    assert.deepEqual(daemon.crewReads(), [{ missionId: null, lite: true }]);
    assert.deepEqual(daemon.fleetCrewReads(), [{ lite: true, terminalLimit: 48, activeOnly: false }]);
    assert.equal(host.querySelector('.room-pane[data-place="here"] .chat-title')?.textContent, "Captain m-1");
    const stream = daemon.stream();
    for (const type of ["worker.spawned", "worker.running", "worker.ready_for_review", "worker.failed", "worker.aborted", "worker.destroyed"]) {
      assert.equal(stream.listensFor(type), true, `listens for ${type}`);
    }
  });

  it("answers a burst of crewmate events for one Captain with a single light read of that Captain", async () => {
    daemon.forget();
    renders.reset();
    changeCrew("m-7", "ready_for_review");
    await act(async () => {
      crewBurst("m-7", 300);
    });
    assert.deepEqual(daemon.crewReads(), [], "nothing is read while the burst is still arriving");
    await settle(() => daemon.crewReads().length > 0, "the crew read");
    assert.deepEqual(daemon.crewReads(), [{ missionId: "m-7", lite: true }]);
    assert.equal(daemon.readsOf("/v1/missions"), 0, "the Captain list is not read again");
    assert.equal(daemon.readsOf("/v1/projects"), 0);
    assert.equal(daemon.readsOf("/v1/missions/m-1"), 0, "the open Captain is not read again for another Captain's crew");
  });

  it("does not draw the open room or its message box when another Captain's crew changes", () => {
    // the read above brought a changed crew for m-7 while m-1 is the open room
    assert.equal(renders.count("ChatRoom"), 0);
    assert.equal(renders.count("ChatComposer"), 0);
  });

  it("reads each busy Captain once when several are busy, and still not the fleet", async () => {
    daemon.forget();
    renders.reset();
    const busy = ["m-3", "m-5", "m-9", "m-12"];
    for (const missionId of busy) {
      changeCrew(missionId, "failed");
    }
    await act(async () => {
      for (let round = 0; round < 50; round += 1) {
        for (const missionId of busy) {
          crewBurst(missionId, 2);
        }
      }
    });
    await settle(() => daemon.crewReads().length >= busy.length, "the crew reads");
    const reads = daemon.crewReads();
    assert.deepEqual(reads.map((r) => r.missionId).sort(), [...busy].sort());
    assert.ok(reads.every((r) => r.lite));
    assert.equal(daemon.readsOf("/v1/missions"), 0);
    assert.equal(renders.count("ChatRoom"), 0);
    assert.equal(renders.count("ChatComposer"), 0);
  });

  it("reads the open Captain's own crew the same way, and not its room details", async () => {
    daemon.forget();
    await act(async () => {
      crewBurst("m-1", 20);
    });
    await settle(() => daemon.crewReads().length > 0, "the open Captain's crew read");
    await act(async () => {
      // longer than the old wait before the room details were read again
      await sleep(600);
    });
    assert.deepEqual(daemon.crewReads(), [{ missionId: "m-1", lite: true }]);
    assert.equal(daemon.readsOf("/v1/missions"), 0);
    assert.equal(daemon.readsOf("/v1/missions/m-1"), 0, "turns starting and ending change nothing the crew read does not carry");
  });

  it("still reads the whole fleet when a Captain itself changes", async () => {
    daemon.forget();
    await act(async () => {
      daemon.stream().emit("mission.updated", { mission_id: "m-4" });
      crewBurst("m-6", 10);
    });
    await settle(() => daemon.crewReads().length > 0, "the fleet read");
    assert.deepEqual(daemon.crewReads(), [{ missionId: null, lite: true }], "one read covers every crew");
    assert.equal(daemon.readsOf("/v1/missions"), 1);
  });

  it("reloads everything after the event stream reconnects", async () => {
    daemon.forget();
    await act(async () => {
      const stream = daemon.stream();
      stream.onerror?.();
      stream.onopen?.();
    });
    await settle(() => daemon.crewReads().length > 0 && daemon.readsOf("/v1/projects") > 0, "the reload");
    assert.ok(daemon.crewReads().some((r) => r.missionId === null && r.lite));
    assert.ok(daemon.readsOf("/v1/missions") >= 1);
  });
});
