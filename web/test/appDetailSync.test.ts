import assert from "node:assert/strict";
import { after, before, describe, it } from "node:test";
import type { AgentRunStatus, Mission, Worker } from "../src/api/types";
import { installFakeDaemon } from "./helpers/fakeDaemon";
import { installFakeDom, type FakeElement } from "./helpers/fakeDom";
import { makeMission, makeRunStatus, makeWorker, reread, USAGE } from "./helpers/fixtures";

// why: the open room's detail read carries every crewmate's full prompt (about 290 KB on a large crew);
// this file runs the whole console against a stand-in daemon and counts how often it is read, and
// checks that what the room shows stays current without it

const OPEN = "m-1";
const DETAIL = `/v1/missions/${OPEN}`;
const NOW_SECS = Math.floor(Date.now() / 1000);

const missions: Mission[] = [makeMission("m-1"), makeMission("m-2"), makeMission("m-3")];
const crews = new Map<string, readonly Worker[]>(
  missions.map((m) => [
    m.id,
    Array.from({ length: 6 }, (_, i) =>
      makeWorker(`w-${m.id.slice(2)}-${i + 1}`, m.id, {
        updated_at: NOW_SECS,
        created_at: NOW_SECS - 100 + i,
      }),
    ),
  ]),
);

const win = installFakeDom();
const daemon = installFakeDaemon(missions, crews);
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { App } = await import("../src/App");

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
    });
  }
  await act(async () => {
    await sleep(lingerMs);
  });
}

async function wait(ms: number): Promise<void> {
  await act(async () => {
    await sleep(ms);
  });
}

function emit(type: string, payload: Readonly<Record<string, unknown>>): void {
  daemon.stream().emit(type, payload);
}

function status(missionId: string, workerId: string | null, over: Partial<AgentRunStatus>): void {
  emit("agent.state", { mission_id: missionId, worker_id: workerId, run_status: makeRunStatus(over) });
}

/** The open Captain's crew as the daemon holds it. */
let daemonCrewNow: readonly Worker[] = crews.get(OPEN)!;
function daemonCrew(): readonly Worker[] {
  return daemonCrewNow;
}
function setDaemonCrew(crew: readonly Worker[]): void {
  daemonCrewNow = crew;
  daemon.setCrew(OPEN, crew);
}

describe("the open room's detail is read when something only it carries changed", () => {
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);

  const detailReads = () => daemon.readsOf(DETAIL);
  const crewRow = (workerId: string): FakeElement | null =>
    host
      .querySelectorAll(".crew-tree-row")
      .find((row) => row.querySelector(".crew-node-name")?.textContent === `Crew ${workerId}`) ?? null;
  const contextShown = () => host.querySelector('.room-pane[data-place="here"] .telemetry-ctx')?.textContent ?? null;
  const captainLabel = () =>
    host.querySelector(`[data-mission-id="${OPEN}"] .captain-status-text`)?.textContent ?? null;

  before(async () => {
    await act(async () => {
      root.render(createElement(App));
    });
    await settle(
      () => host.querySelector('.room-pane[data-place="here"] .chat-title') !== null && crewRow("w-1-6") !== null,
      "the console to load",
    );
    // why: until the stream says it is open the console reads the room again every 3 seconds while anyone is busy
    await act(async () => {
      daemon.stream().onopen?.();
    });
  });

  after(async () => {
    await act(async () => {
      root.unmount();
    });
  });

  it("reads the detail once as the room opens", () => {
    assert.equal(detailReads(), 1);
    assert.equal(host.querySelector('.room-pane[data-place="here"] .chat-title')?.textContent, "Captain m-1");
    assert.equal(contextShown(), "0%");
  });

  it("does not read it while crewmates start and finish turns, however long that goes on", async () => {
    daemon.forget();
    setDaemonCrew(
      reread(daemonCrew()).map((w) =>
        w.id === "w-1-1" ? { ...w, state: "needs_human" as const, updated_at: NOW_SECS + 1 } : w,
      ),
    );
    // 2.4 seconds of turns starting and ending: seven of the old 350 ms waits
    for (let wave = 0; wave < 12; wave += 1) {
      await act(async () => {
        for (let i = 0; i < 25; i += 1) {
          emit(i % 2 === 0 ? "worker.running" : "worker.ready_for_review", {
            mission_id: OPEN,
            worker_id: `w-1-${1 + (i % 6)}`,
          });
        }
        await sleep(200);
      });
    }
    await settle(() => daemon.crewReads().length > 0, "the crew read");
    assert.equal(detailReads(), 0, "300 crewmate events and the 290 KB detail was not read once");
    assert.ok(daemon.crewReads().length <= 3, `the crew is read at a steady pace (${daemon.crewReads().length} reads)`);
    assert.ok(daemon.crewReads().every((r) => r.missionId === OPEN && r.lite));
    assert.equal(daemon.readsOf("/v1/missions"), 0);
  });

  it("still shows the crew's new state, from the light crew read", () => {
    assert.ok(crewRow("w-1-1")?.querySelector(".w-dot-warn"), "the crewmate that needs a human shows it");
    assert.equal(captainLabel(), "Needs attention");
  });

  it("does not read it for a crewmate's profile or parent changing either", async () => {
    daemon.forget();
    await act(async () => {
      emit("worker.profile_updated", { mission_id: OPEN, worker_id: "w-1-2" });
      emit("worker.reassigned", { mission_id: OPEN, worker_id: "w-1-3" });
    });
    await settle(() => daemon.crewReads().length > 0, "the crew read", 600);
    assert.equal(detailReads(), 0);
  });

  it("reads it once when the Captain's turn ends, so its usage and session are current", async () => {
    daemon.forget();
    daemon.setMission({
      ...missions[0]!,
      captain_session_id: "s-after-turn",
      usage: { ...USAGE, input_tokens: 90_000, context_tokens: 100_000 },
      updated_at: NOW_SECS + 5,
    });
    await act(async () => {
      status(OPEN, null, { phase: "thinking" });
      await sleep(120);
      status(OPEN, null, { phase: "tool", detail: "Working on it" });
      await sleep(120);
    });
    assert.equal(detailReads(), 0, "a turn in progress reads nothing");
    assert.equal(contextShown(), "0%");
    await act(async () => {
      status(OPEN, null, { phase: "idle", detail: "", session_active: true });
    });
    await settle(() => detailReads() > 0, "the detail read after the turn");
    assert.equal(detailReads(), 1);
    assert.notEqual(contextShown(), "0%", "the room shows the context the turn used");
    assert.equal(contextShown(), "50%");
  });

  it("does not read it when another Captain's turn ends, or a crewmate's whose room is not open", async () => {
    daemon.forget();
    await act(async () => {
      status("m-2", null, { phase: "thinking" });
      status(OPEN, "w-1-3", { phase: "thinking" });
      await sleep(150);
      status("m-2", null, { phase: "idle", detail: "" });
      status(OPEN, "w-1-3", { phase: "idle", detail: "" });
    });
    await wait(900);
    assert.equal(detailReads(), 0);
    assert.equal(daemon.readsOf("/v1/missions/m-2"), 0);
  });

  it("reads it at once when the Captain's context is compacted or cleared, as before", async () => {
    for (const type of ["context.compacted", "context.cleared"]) {
      daemon.forget();
      await act(async () => {
        emit(type, { mission_id: OPEN });
      });
      await settle(() => detailReads() > 0, `the detail read after ${type}`);
      assert.equal(detailReads(), 1, type);
    }
    daemon.forget();
    await act(async () => {
      emit("context.compacted", { mission_id: "m-3" });
    });
    await wait(700);
    assert.equal(detailReads(), 0, "another Captain's context is not this room's");
  });

  it("reads it at once when the Captain's own profile changes", async () => {
    daemon.forget();
    daemon.setMission({ ...missions[0]!, captain_model: "claude-opus", updated_at: NOW_SECS + 9 });
    await act(async () => {
      emit("mission.profile_updated", { mission_id: OPEN });
    });
    await settle(() => detailReads() > 0, "the detail read");
    assert.equal(detailReads(), 1);
  });

  it("reads it once, not once per crewmate, when a crew is spun up", async () => {
    await wait(5200);
    daemon.forget();
    let crew = [...daemonCrew()];
    for (let i = 0; i < 10; i += 1) {
      crew = [
        ...crew,
        makeWorker(`w-1-n${i}`, OPEN, {
          prompt: `Build part ${i} of the thing`,
          state: "queued",
          updated_at: NOW_SECS + 20,
          created_at: NOW_SECS + 20 + i,
        }),
      ];
      setDaemonCrew(crew);
      await act(async () => {
        emit("worker.spawned", { mission_id: OPEN, worker_id: `w-1-n${i}` });
        await sleep(150);
      });
    }
    await settle(() => detailReads() > 0 && crewRow("w-1-n9") !== null, "the new crew", 600);
    assert.equal(detailReads(), 1, "ten crewmates joined over a second and a half, and the detail was read once");
  });

  it("shows a new crewmate's task when its room opens", async () => {
    daemon.forget();
    await act(async () => {
      crewRow("w-1-n3")?.querySelector(".crew-node-btn")?.click();
    });
    await settle(
      () => host.querySelector('.room-pane[data-place="here"] .task-banner')?.textContent.includes("Build part 3 of the thing") === true,
      "the crewmate's task",
    );
    assert.equal(host.querySelector('.room-pane[data-place="here"] .chat-title')?.textContent, "Crew w-1-n3");
  });

  it("reads it when the turn of the crewmate whose room is open ends, so that room's usage is current", async () => {
    await wait(300);
    daemon.forget();
    setDaemonCrew(
      reread(daemonCrew()).map((w) =>
        w.id === "w-1-n3"
          ? {
              ...w,
              state: "ready_for_review" as const,
              session_id: "ws-1",
              usage: { ...USAGE, input_tokens: 40_000, context_tokens: 50_000 },
              updated_at: NOW_SECS + 30,
            }
          : w,
      ),
    );
    await act(async () => {
      status(OPEN, "w-1-n3", { phase: "thinking" });
      await sleep(150);
      status(OPEN, "w-1-n3", { phase: "idle", detail: "" });
    });
    await settle(() => detailReads() > 0, "the detail read after the crewmate's turn");
    assert.equal(detailReads(), 1);
    assert.equal(contextShown(), "25%");
  });

  it("falls back to reading it for a status report from a daemon too old to send the status itself", async () => {
    await wait(300);
    daemon.forget();
    await act(async () => {
      emit("agent.state", { mission_id: OPEN, worker_id: null });
    });
    await settle(() => detailReads() > 0, "the detail read");
    assert.equal(detailReads(), 1);
  });
});
