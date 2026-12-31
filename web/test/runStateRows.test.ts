import assert from "node:assert/strict";
import { after, before, describe, it } from "node:test";
import type { AgentRunStatus, Mission, Worker } from "../src/api/types";
import { installFakeDaemon } from "./helpers/fakeDaemon";
import { installFakeDom, type FakeElement } from "./helpers/fakeDom";
import { makeMission, makeRunStatus, makeWorker } from "./helpers/fixtures";
import { installRenderCounter } from "./helpers/renderCounter";

// why: this file runs the whole console against a stand-in daemon and counts, as React DevTools does,
// which components draw when one agent reports its status — the measure of what a status report costs

const CAPTAINS = 32;
const OPEN_CREW = 26;
const NOW_SECS = Math.floor(Date.now() / 1000);

const missions: Mission[] = [];
const crews = new Map<string, readonly Worker[]>();
for (let c = 1; c <= CAPTAINS; c += 1) {
  missions.push(makeMission(`m-${c}`, { sort_order: c, captain_session_id: `s-${c}` }));
  crews.set(
    `m-${c}`,
    Array.from({ length: c === 1 ? OPEN_CREW : 2 }, (_, i) =>
      makeWorker(`w-${c}-${i + 1}`, `m-${c}`, { updated_at: NOW_SECS, created_at: NOW_SECS - 100 + i }),
    ),
  );
}
// the last crewmate of the open Captain finished its turn long enough ago to count as inactive
const QUIET = `w-1-${OPEN_CREW}`;
crews.set(
  "m-1",
  crews.get("m-1")!.map((w) =>
    w.id === QUIET ? { ...w, state: "ready_for_review" as const, updated_at: NOW_SECS - 7200 } : w,
  ),
);

const win = installFakeDom();
const renders = installRenderCounter();
const daemon = installFakeDaemon(missions, crews);
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { App } = await import("../src/App");
const { CaptainRow, CaptainSidebar } = await import("../src/components/CaptainSidebar");
const { CrewCaptainBadge, CrewLiveRow, CrewRail } = await import("../src/components/CrewRail");
const { ChatComposer, ChatRoom } = await import("../src/components/ChatRoom");
const store = await import("../src/lib/runStateStore");

renders.watch("App", App);
renders.watch("CaptainSidebar", CaptainSidebar);
renders.watch("CaptainRow", CaptainRow);
renders.watch("CrewRail", CrewRail);
// why: a row with its own comparison is two layers, and the inner one is the one that reads the status and draws
renders.watch("CrewLiveRow", (CrewLiveRow as unknown as { readonly type: unknown }).type);
renders.watch("CrewCaptainBadge", CrewCaptainBadge);
renders.watch("ChatRoom", ChatRoom);
renders.watch("ChatComposer", ChatComposer);

const WATCHED = [
  "App",
  "CaptainSidebar",
  "CaptainRow",
  "CrewRail",
  "CrewLiveRow",
  "CrewCaptainBadge",
  "ChatRoom",
  "ChatComposer",
] as const;

function draws(): Record<(typeof WATCHED)[number], number> {
  return Object.fromEntries(WATCHED.map((name) => [name, renders.count(name)])) as Record<
    (typeof WATCHED)[number],
    number
  >;
}

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/**
 * Lets the console run until `done` holds, then a little longer so a late extra request would show.
 * why: React draws what a timer or an answer from the daemon changed only when an `act` ends, so the wait is made of short ones
 */
async function settle(done: () => boolean, what: string, lingerMs = 250): Promise<void> {
  const deadline = Date.now() + 15_000;
  while (!done()) {
    if (Date.now() > deadline) {
      throw new Error(`Timed out waiting for ${what}`);
    }
    await act(async () => {
      await sleep(20);
      win.runFrames();
    });
  }
  await act(async () => {
    await sleep(lingerMs);
    win.runFrames();
  });
}

/** Sends status reports down the live stream and waits until the console has drawn them. */
async function report(
  ...reports: readonly (readonly [string, string | null, Partial<AgentRunStatus>])[]
): Promise<void> {
  await act(async () => {
    const stream = daemon.stream();
    for (const [missionId, workerId, over] of reports) {
      stream.emit("agent.state", {
        mission_id: missionId,
        worker_id: workerId,
        run_status: makeRunStatus(over),
      });
    }
    // longer than the wait a report can spend behind an earlier one
    await sleep(200);
    win.runFrames();
  });
}

describe("a live status report draws only the row of the agent that sent it", () => {
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);

  const captainRow = (missionId: string) => host.querySelector(`[data-mission-id="${missionId}"]`);
  const captainLabel = (missionId: string) =>
    captainRow(missionId)?.querySelector(".captain-status-text")?.textContent ?? null;
  const captainCount = (missionId: string) =>
    captainRow(missionId)?.querySelector(".count-dot")?.textContent ?? null;
  const crewRows = () => host.querySelectorAll(".crew-tree-list .crew-tree-row");
  const crewRow = (workerId: string): FakeElement | null =>
    host
      .querySelectorAll(".crew-tree-row")
      .find((row) => row.querySelector(".crew-node-name")?.textContent === `Crew ${workerId}`) ?? null;
  const crewPill = (workerId: string) =>
    crewRow(workerId)?.querySelector(".crew-live-pill")?.textContent ?? null;
  const liveTabCount = () => host.querySelector(".rail-tab-count")?.textContent ?? null;
  const inactiveSection = () => host.querySelector('[data-crew-inactive-section="true"]');

  before(async () => {
    await act(async () => {
      root.render(createElement(App));
    });
    await settle(
      () =>
        host.querySelectorAll(".captain-row-wrap").length === CAPTAINS &&
        host.querySelector('.room-pane[data-place="here"] .chat-title') !== null &&
        crewRows().length > OPEN_CREW - 1,
      "the console to load",
    );
    // why: until the stream says it is open the console reads everything again every 3 seconds, which would hide what a report alone does
    await act(async () => {
      daemon.stream().onopen?.();
    });
    // every Captain and the open Captain's active crew are at work, as on a busy fleet
    await report(
      ...missions.map((m) => [m.id, null, { phase: "thinking" }] as const),
      ...crews
        .get("m-1")!
        .filter((w) => w.id !== QUIET)
        .map((w) => ["m-1", w.id, { phase: "thinking" }] as const),
    );
  });

  after(async () => {
    await act(async () => {
      root.unmount();
    });
  });

  it("shows every Captain and the open Captain's crew", () => {
    assert.equal(host.querySelectorAll(".captain-row-wrap").length, CAPTAINS);
    // the Captain's own row at the root of the tree, and one row for each active crewmate
    assert.equal(crewRows().length, 1 + OPEN_CREW - 1);
    assert.equal(captainLabel("m-5"), "Thinking...");
    assert.equal(crewPill("w-1-1"), "Thinking");
  });

  it("draws one crew row for a crewmate's report: not the console, not the Captain list, not the rail, not another row", async () => {
    renders.reset();
    await report(["m-1", "w-1-1", { phase: "tool", detail: "Reading a file" }]);
    assert.deepEqual(draws(), {
      App: 0,
      CaptainSidebar: 0,
      CaptainRow: 0,
      CrewRail: 0,
      CrewLiveRow: 1,
      CrewCaptainBadge: 0,
      ChatRoom: 0,
      ChatComposer: 0,
    });
    assert.equal(crewPill("w-1-1"), "Tool");
    assert.equal(crewPill("w-1-2"), "Thinking", "the row beside it is as it was");
  });

  it("draws one Captain row for another Captain's report, and nothing else", async () => {
    renders.reset();
    await report(["m-5", null, { phase: "tool", detail: "Running the tests" }]);
    assert.deepEqual(draws(), {
      App: 0,
      CaptainSidebar: 0,
      CaptainRow: 1,
      CrewRail: 0,
      CrewLiveRow: 0,
      CrewCaptainBadge: 0,
      ChatRoom: 0,
      ChatComposer: 0,
    });
    assert.equal(captainLabel("m-5"), "Running the tests");
    assert.equal(captainLabel("m-6"), "Thinking...");
  });

  it("draws the open Captain's row, its badge in the rail and its room for its own report, and still not the console", async () => {
    renders.reset();
    await report(["m-1", null, { phase: "tool", detail: "Compiling the release" }]);
    const drawn = draws();
    assert.equal(drawn.App, 0);
    assert.equal(drawn.CaptainSidebar, 0);
    assert.equal(drawn.CrewRail, 0);
    assert.equal(drawn.CrewLiveRow, 0);
    assert.equal(drawn.CaptainRow, 1);
    assert.equal(drawn.CrewCaptainBadge, 1);
    assert.equal(drawn.ChatRoom, 0, "only the parts of the room that show this status draw");
    assert.equal(drawn.ChatComposer, 0);
    assert.equal(captainLabel("m-1"), "Compiling the release");
    assert.ok(host.textContent.includes("Compiling the release"), "the open room's header shows the new status");
  });

  it("draws nothing for a report that repeats the status already shown", async () => {
    renders.reset();
    await report(
      ["m-5", null, { phase: "tool", detail: "Running the tests" }],
      ["m-1", "w-1-1", { phase: "tool", detail: "Reading a file" }],
    );
    assert.deepEqual(Object.values(draws()), [0, 0, 0, 0, 0, 0, 0, 0]);
  });

  it("never draws the console, the Captain list or the crew rail through a storm of reports from a busy fleet", async () => {
    renders.reset();
    const phases = ["thinking", "tool", "streaming"] as const;
    const stormCrew = crews.get("m-1")!.slice(0, 14);
    await act(async () => {
      const stream = daemon.stream();
      for (let wave = 0; wave < 6; wave += 1) {
        for (let n = 0; n < 150; n += 1) {
          const i = wave * 150 + n;
          const worker = i % 3 === 0 ? stormCrew[i % stormCrew.length]! : null;
          stream.emit("agent.state", {
            mission_id: worker ? "m-1" : `m-${2 + (i % (CAPTAINS - 1))}`,
            worker_id: worker ? worker.id : null,
            run_status: makeRunStatus({ phase: phases[i % 3]!, detail: `Running step ${i % 7}` }),
          });
        }
        await sleep(100);
        win.runFrames();
      }
      await sleep(200);
      win.runFrames();
    });
    const drawn = draws();
    assert.equal(drawn.App, 0, "900 reports and the console did not draw once");
    assert.equal(drawn.CaptainSidebar, 0);
    assert.equal(drawn.CrewRail, 0);
    assert.equal(drawn.ChatRoom, 0, "none of them was for the open room");
    assert.equal(drawn.ChatComposer, 0);
    assert.ok(drawn.CaptainRow > 0 && drawn.CrewLiveRow > 0, "the rows that reported did draw");
    assert.ok(
      drawn.CaptainRow <= 8 * (CAPTAINS - 1),
      `reports are drawn in batches, not one by one (${drawn.CaptainRow} Captain row draws)`,
    );
  });

  it("moves a quiet crewmate between Inactive and the active crew as it starts and stops, and counts it in the Captain list", async () => {
    assert.equal(liveTabCount(), String(OPEN_CREW - 1));
    assert.equal(inactiveSection()?.querySelector(".crew-past-count")?.textContent, "1");
    assert.equal(captainCount("m-1"), String(OPEN_CREW - 1));

    await report(["m-1", QUIET, { phase: "thinking" }]);
    assert.equal(liveTabCount(), String(OPEN_CREW), "a busy crewmate is active whatever its age");
    assert.equal(inactiveSection(), null);
    assert.equal(captainCount("m-1"), String(OPEN_CREW));
    assert.equal(crewPill(QUIET), "Thinking");

    renders.reset();
    await report(["m-1", QUIET, { phase: "tool", detail: "Still going" }]);
    assert.equal(draws().CrewRail, 0, "it stayed busy, so only its row drew");
    assert.equal(draws().CrewLiveRow, 1);

    await report(["m-1", QUIET, { phase: "idle", detail: "" }]);
    assert.equal(liveTabCount(), String(OPEN_CREW - 1));
    assert.equal(inactiveSection()?.querySelector(".crew-past-count")?.textContent, "1");
    assert.equal(captainCount("m-1"), String(OPEN_CREW - 1));
  });

  it("shows only the open crew's statuses, and puts them right with the daemon's on the way back", async () => {
    daemon.setRunStates({
      workers: { "w-1-2": makeRunStatus({ phase: "tool", detail: "From the daemon" }) },
    });
    renders.reset();
    await act(async () => {
      captainRow("m-2")?.querySelector(".captain-row")?.click();
    });
    await settle(() => host.querySelector('.room-pane[data-place="here"] .chat-title')?.textContent === "Captain m-2", "the other room");
    assert.ok(draws().App > 0 && draws().CrewRail > 0, "opening a room does draw the console, so the zeros above are real");
    assert.deepEqual(store.getWorkerRunStates(), {}, "no status of the first Captain's crew is on screen");
    assert.equal(crewRows().length, 1 + 2);

    await act(async () => {
      captainRow("m-1")?.querySelector(".captain-row")?.click();
    });
    await settle(
      () => host.querySelector('.room-pane[data-place="here"] .chat-title')?.textContent === "Captain m-1" && crewPill("w-1-2") === "Tool",
      "the first room and its crew statuses",
    );
    assert.equal(crewPill("w-1-1"), null, "a crewmate the daemon reports nothing for shows no status");
  });

  it("replaces every status with the daemon's after the event stream reconnects", async () => {
    await report(["m-9", null, { phase: "tool", detail: "Before the gap" }]);
    assert.equal(captainLabel("m-9"), "Before the gap");
    daemon.setRunStates({
      captains: { "m-2": makeRunStatus({ phase: "streaming" }) },
      workers: { "w-1-3": makeRunStatus({ phase: "streaming" }) },
    });
    daemon.forget();
    await act(async () => {
      const stream = daemon.stream();
      stream.onerror?.();
      stream.onopen?.();
    });
    await settle(
      () => captainLabel("m-2") === "Writing reply..." && crewPill("w-1-3") === "Writing",
      "the statuses read after the reconnect",
    );
    assert.equal(captainLabel("m-9"), "2 crewmates active", "a Captain the daemon reports idle is no longer shown busy");
    assert.equal(crewPill("w-1-2"), null);
    assert.equal(store.isAnyAgentBusy(), true);
  });
});
