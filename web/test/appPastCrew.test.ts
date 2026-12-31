import assert from "node:assert/strict";
import { after, before, describe, it } from "node:test";
import type { Mission, Worker } from "../src/api/types";
import { FLEET_FINISHED_CREW_LIMIT } from "../src/lib/fleetSync";
import { installFakeDaemon } from "./helpers/fakeDaemon";
import { installFakeDom, type FakeElement } from "./helpers/fakeDom";
import { makeMission, makeWorker } from "./helpers/fixtures";

// why: reads of the whole fleet ask the daemon for only the most recent finished crewmates; this file
// runs the whole console against a stand-in daemon that honours that, and checks that the "Past crew"
// count and list of the open Captain are never the count of a part

const NOW_SECS = Math.floor(Date.now() / 1000);
const LIMIT = FLEET_FINISHED_CREW_LIMIT;

/** A crew of `active` crewmates at work and `past` finished ones, the finished updated from `finishedAt` on. */
function crewOf(missionId: string, active: number, past: number, finishedAt: number): Worker[] {
  const n = missionId.slice(2);
  return [
    ...Array.from({ length: active }, (_, i) =>
      makeWorker(`w-${n}-a${i + 1}`, missionId, { updated_at: NOW_SECS, created_at: NOW_SECS - 500 + i }),
    ),
    ...Array.from({ length: past }, (_, i) =>
      makeWorker(`w-${n}-p${i + 1}`, missionId, {
        state: i % 3 === 0 ? "failed" : i % 3 === 1 ? "merged" : "aborted",
        updated_at: finishedAt + i,
        created_at: NOW_SECS - 9000 + i,
      }),
    ),
  ];
}

const missions: Mission[] = ["m-1", "m-2", "m-3", "m-4"].map((id, i) => makeMission(id, { sort_order: i }));
// the most recently finished crewmates are m-3's five, then m-2's; m-1's sixty are the oldest
const PAST = { "m-1": 60, "m-2": 70, "m-3": 5, "m-4": 0 } as const;
const crews = new Map<string, readonly Worker[]>([
  ["m-1", crewOf("m-1", 3, PAST["m-1"], NOW_SECS - 90_000)],
  ["m-2", crewOf("m-2", 2, PAST["m-2"], NOW_SECS - 50_000)],
  ["m-3", crewOf("m-3", 0, PAST["m-3"], NOW_SECS - 1_000)],
  ["m-4", crewOf("m-4", 2, PAST["m-4"], NOW_SECS)],
]);
const KNOWN_OF_M2 = LIMIT - PAST["m-3"];

const win = installFakeDom();
const daemon = installFakeDaemon(missions, crews);
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { App } = await import("../src/App");

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function settle(done: () => boolean, what: string, lingerMs = 250): Promise<void> {
  const deadline = Date.now() + 15_000;
  while (!done()) {
    if (Date.now() > deadline) {
      throw new Error(`Timed out waiting for ${what}`);
    }
    await act(async () => {
      await sleep(20);
    });
  }
  await act(async () => {
    await sleep(lingerMs);
  });
}

describe("Past crew is counted from the open Captain's whole crew", () => {
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);

  const title = () => host.querySelector('.room-pane[data-place="here"] .chat-title')?.textContent ?? null;
  const pastSection = (): FakeElement | null => host.querySelector(".crew-past-section");
  const pastCount = () => pastSection()?.querySelector(".crew-past-count")?.textContent ?? null;
  const pastLoaded = () => pastSection()?.getAttribute("data-past-crew-loaded") ?? null;
  // why: a long list draws only the rows in view, and says how many it holds
  const pastRows = () =>
    Number(host.querySelector(".crew-past-list .windowed-rows")?.getAttribute("data-row-count") ?? 0);
  const pastListShown = () => host.querySelector(".crew-past-list") !== null;
  const loadingShown = () => host.querySelector('[data-past-crew-loading="true"]') !== null;
  const liveCount = () => host.querySelector(".rail-tab-count")?.textContent ?? null;

  async function open(missionId: string): Promise<void> {
    await act(async () => {
      host.querySelector(`[data-mission-id="${missionId}"] .captain-row`)?.click();
    });
  }

  /** Opens a Captain's room while the daemon holds back that Captain's detail, and returns how to let it through. */
  async function openHeld(missionId: string): Promise<() => Promise<void>> {
    const release = daemon.hold(`/v1/missions/${missionId}`);
    await open(missionId);
    await settle(() => title() === `Captain ${missionId}`, `the room of ${missionId}`, 300);
    return async () => {
      release();
      await settle(() => pastLoaded() !== "false", `the whole crew of ${missionId}`);
    };
  }

  before(async () => {
    await act(async () => {
      root.render(createElement(App));
    });
    await settle(() => title() !== null && pastCount() === String(PAST["m-1"]), "the console to load");
    await act(async () => {
      daemon.stream().onopen?.();
    });
  });

  after(async () => {
    await act(async () => {
      root.unmount();
    });
  });

  it("asks the daemon for only the most recent finished crewmates when it reads the fleet", () => {
    assert.deepEqual(daemon.fleetCrewReads(), [{ lite: true, terminalLimit: LIMIT, activeOnly: false }]);
  });

  it("shows the open Captain's exact count though the fleet read brought none of its finished crewmates", async () => {
    assert.equal(title(), "Captain m-1");
    assert.equal(pastCount(), "60");
    assert.equal(pastLoaded(), "true");
    assert.equal(liveCount(), "3");
    await act(async () => {
      host.querySelector('[data-action="toggle-past-crew"]')?.click();
    });
    assert.equal(pastRows(), 60, "and lists every one of them when opened");
  });

  it("shows no count, and no part of the list, for a Captain whose whole crew has not arrived yet", async () => {
    const release = await openHeld("m-2");
    assert.equal(liveCount(), "2", "the crew still at work is already there");
    assert.equal(pastLoaded(), "false");
    assert.equal(pastCount(), "…");
    assert.notEqual(pastCount(), String(KNOWN_OF_M2), "the part the fleet read happened to bring is not shown as the count");
    assert.equal(pastListShown(), false);
    assert.equal(loadingShown(), true);
    await release();
    assert.equal(pastCount(), "70");
    assert.equal(pastRows(), 70);
    assert.equal(loadingShown(), false);
  });

  it("shows a Captain it has read whole at once the next time, before any answer arrives", async () => {
    const release = await openHeld("m-1");
    assert.equal(pastCount(), "60");
    assert.equal(pastLoaded(), "true");
    assert.equal(pastRows(), 60);
    await release();
    assert.equal(pastCount(), "60");
  });

  it("keeps every count through a later fleet read that again leaves finished crewmates out", async () => {
    daemon.forget();
    await act(async () => {
      daemon.stream().emit("mission.updated", { mission_id: "m-4" });
    });
    await settle(() => daemon.fleetCrewReads().length > 0, "the fleet read", 400);
    assert.deepEqual(daemon.fleetCrewReads(), [{ lite: true, terminalLimit: LIMIT, activeOnly: false }]);
    assert.equal(pastCount(), "60", "the open Captain's past crew did not shrink to what the fleet read named");
    assert.equal(pastRows(), 60);
    const release = await openHeld("m-2");
    assert.equal(pastCount(), "70", "nor did another Captain's that had been read whole");
    await release();
    await open("m-1");
    await settle(() => title() === "Captain m-1", "the first room");
  });

  it("counts a crewmate that finishes while the room is open", async () => {
    crews.set(
      "m-1",
      crews.get("m-1")!.map((w) =>
        w.id === "w-1-a1" ? { ...w, state: "aborted" as const, updated_at: NOW_SECS + 5 } : w,
      ),
    );
    daemon.setCrew("m-1", crews.get("m-1")!);
    await act(async () => {
      daemon.stream().emit("worker.aborted", { mission_id: "m-1", worker_id: "w-1-a1" });
    });
    await settle(() => pastCount() === "61", "the new count");
    assert.equal(liveCount(), "2");
    assert.equal(pastRows(), 61);
  });

  it("stops counting a finished crewmate that is removed", async () => {
    crews.set("m-1", crews.get("m-1")!.filter((w) => w.id !== "w-1-p7" && w.id !== "w-1-p8"));
    daemon.setCrew("m-1", crews.get("m-1")!);
    await act(async () => {
      daemon.stream().emit("worker.destroyed", { mission_id: "m-1", worker_id: "w-1-p7" });
      daemon.stream().emit("worker.destroyed", { mission_id: "m-1", worker_id: "w-1-p8" });
    });
    await settle(() => pastCount() === "59", "the new count");
    assert.equal(pastRows(), 59);
  });

  it("does not take a part for the whole even when the fleet read brought every finished crewmate of a Captain", async () => {
    const release = await openHeld("m-3");
    assert.equal(pastCount(), "…", "all five were in the fleet read, but nothing says there are no more");
    await release();
    assert.equal(pastCount(), "5");
    assert.equal(liveCount(), "0");
  });

  const broadcastShown = () => host.querySelector('[data-broadcast-modal="true"]') !== null;

  async function openBroadcast(): Promise<void> {
    await act(async () => {
      host.querySelector('[data-tool-btn="broadcast"]')?.click();
    });
    await settle(broadcastShown, "the Broadcast dialog", 300);
  }

  async function closeBroadcast(): Promise<void> {
    await act(async () => {
      host.querySelector('[data-broadcast-modal="true"] .icon-btn')?.click();
    });
    await settle(() => !broadcastShown(), "the Broadcast dialog to close", 100);
  }

  it("reads every crewmate once when a view that looks crewmates up across the fleet opens", async () => {
    daemon.forget();
    await openBroadcast();
    await settle(() => daemon.fleetCrewReads().length > 0, "the whole fleet read");
    assert.deepEqual(daemon.fleetCrewReads(), [{ lite: true, terminalLimit: null, activeOnly: false }]);
    await closeBroadcast();
    daemon.forget();
    await openBroadcast();
    assert.deepEqual(daemon.fleetCrewReads(), [], "every crew is held whole now, so opening it again reads nothing");
    await closeBroadcast();
  });

  it("goes back to the small fleet read afterwards, and keeps what the whole one brought", async () => {
    daemon.forget();
    await act(async () => {
      daemon.stream().emit("mission.updated", { mission_id: "m-4" });
    });
    await settle(() => daemon.fleetCrewReads().length > 0, "the fleet read", 400);
    assert.deepEqual(daemon.fleetCrewReads(), [{ lite: true, terminalLimit: LIMIT, activeOnly: false }]);
    const release = await openHeld("m-2");
    assert.equal(pastCount(), "70");
    assert.equal(pastLoaded(), "true");
    await release();
  });

  it("after a gap in live events trusts only the open Captain's crew, which it reads again at once", async () => {
    crews.set("m-2", [
      ...crews.get("m-2")!,
      makeWorker("w-2-late", "m-2", { state: "failed", updated_at: NOW_SECS - 80_000, created_at: NOW_SECS - 9500 }),
    ]);
    daemon.setCrew("m-2", crews.get("m-2")!);
    daemon.forget();
    await act(async () => {
      const stream = daemon.stream();
      stream.onerror?.();
      stream.onopen?.();
    });
    await settle(() => pastCount() === "71", "the open Captain's crew read after the reconnect");
    assert.equal(pastLoaded(), "true");
    assert.ok(daemon.fleetCrewReads().every((r) => r.terminalLimit === LIMIT));
    const release = await openHeld("m-1");
    assert.equal(pastCount(), "…", "a crewmate of another Captain may have finished unseen during the gap");
    await release();
    assert.equal(pastCount(), "59");
  });

  it("takes an older daemon's answer, which ignores the limit and names everyone, as the whole fleet", async () => {
    daemon.setHonorsCrewLimit(false);
    daemon.forget();
    await act(async () => {
      const stream = daemon.stream();
      stream.onerror?.();
      stream.onopen?.();
    });
    await settle(() => daemon.fleetCrewReads().length > 0, "the reload", 400);
    assert.deepEqual(daemon.fleetCrewReads()[0], { lite: true, terminalLimit: LIMIT, activeOnly: false });
    for (const [missionId, count] of [["m-2", "71"], ["m-3", "5"], ["m-1", "59"]] as const) {
      const release = await openHeld(missionId);
      assert.equal(pastCount(), count, `${missionId} shows its count before its own read arrives`);
      assert.equal(pastLoaded(), "true");
      await release();
    }
  });
});
