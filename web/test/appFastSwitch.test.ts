import assert from "node:assert/strict";
import { after, before, describe, it } from "node:test";
import type { AgentRunStatus, Mission, RoleRoutingConfig, Worker } from "../src/api/types";
import { installFakeDaemon } from "./helpers/fakeDaemon";
import { FakeEvent, installFakeDom } from "./helpers/fakeDom";
import { makeMessage, makeMission, makeRunStatus, makeWorker } from "./helpers/fixtures";
import { openConsole } from "./helpers/openConsole";
import { installRenderCounter } from "./helpers/renderCounter";

// why: going back to a busy Captain used to read the whole of it again each time, only because the daemon had said
// that its agents were busy and not at what; the statuses now come by themselves, and are read only if they do not

const NOW_SECS = Math.floor(Date.now() / 1000);
const missions: Mission[] = Array.from({ length: 7 }, (_, i) =>
  makeMission(`m-${i + 1}`, {
    sort_order: i + 1,
    updated_at: 1_800_000_000 - i,
    ...(i === 3 ? { hillclimb_enabled: true } : {}),
  }),
);
const crews = new Map<string, readonly Worker[]>(
  missions.map((m) => [
    m.id,
    [makeWorker(`w-${m.id.slice(2)}`, m.id, { state: "running", updated_at: NOW_SECS, created_at: NOW_SECS - 100 })],
  ]),
);
const ROLES: RoleRoutingConfig = {
  roles: (["scout", "researcher"] as const).map((role) => ({
    role,
    strategy: "pool",
    entries: [{ id: role, selector: { kind: "exact", provider: "claude", model: "claude-opus" }, effort: "high" }],
  })),
  approved_free_models: [],
};

const win = installFakeDom();
const renders = installRenderCounter();
const daemon = installFakeDaemon(missions, crews);
for (const m of missions) {
  daemon.setChat(
    m.id,
    Array.from({ length: 40 }, (_, i) =>
      makeMessage(`c-${m.id}-${i}`, m.id, { body: `${m.id} says ${i};`, created_at: NOW_SECS - 500 + i }),
    ),
  );
  daemon.setWorkspace(m.id, { files: { "notes.md": "# notes" } });
}
daemon.setHillclimb("m-4", null, ROLES);
const { ChatRoom } = await import("../src/components/ChatRoom");
renders.watch("ChatRoom", ChatRoom);

describe("going from one Captain to another while events arrive", () => {
  let app: Awaited<ReturnType<typeof openConsole>>;
  const reads = () =>
    daemon.calls.filter((c) => c.method === "GET").map((c) => c.path.replace("/v1/missions/", ""));
  const status = (missionId: string, workerId: string | null, over: Partial<AgentRunStatus>) =>
    app.act(async () =>
      daemon.stream().emit("agent.state", {
        mission_id: missionId,
        worker_id: workerId,
        run_status: makeRunStatus(over),
      }),
    );
  /** Waits in short steps, as a browser draws frame after frame. */
  const rest = async (ms: number) => {
    for (let left = ms; left > 0; left -= 40) {
      await app.wait(40);
    }
  };

  before(async () => {
    app = await openConsole(win);
    await app.settle(() => app.thread().includes("m-1 says 39;"), "the console to load", 0);
    await app.act(async () => {
      daemon.stream().onopen?.();
      daemon.stream().emit("ready", { stream_id: "s-1" });
    });
    await app.settle(() => daemon.chatReads().length >= 7, "the rooms to be read ahead", 400);
  });
  after(() => app.close());

  it("reads the benchmarks and roles of a Captain in Hillclimb ahead, and of no other", () => {
    assert.deepEqual(
      reads().filter((path) => /^m-[2-7]\/(progress|role-routing)$/.test(path)).sort(),
      ["m-4/progress", "m-4/role-routing"],
    );
  });

  it("opens that Captain with its roles counted from the first moment", async () => {
    daemon.forget();
    await app.openCaptain("m-4");
    assert.ok(app.room()?.textContent?.includes("Roles: 2 custom"));
    assert.ok(!app.room()?.textContent?.includes("Configure roles"));
    await rest(300);
    assert.deepEqual(reads().sort(), ["m-4", "m-4/workspace"], "what was read ahead is not read again");
  });

  it("draws a room for its first messages and for the older ones, and not for the answers that follow", async () => {
    renders.reset();
    await app.openCaptain("m-3");
    assert.equal(renders.count("ChatRoom"), 1);
    assert.ok(app.thread().includes("m-3 says 39;") && !app.thread().includes("m-3 says 20;"));
    await rest(500);
    assert.ok(app.thread().includes("m-3 says 20;"));
    assert.equal(renders.count("ChatRoom"), 2);
  });

  it("reads the shared files only once the room has been drawn", async () => {
    daemon.forget();
    await app.openCaptain("m-5");
    assert.ok(!reads().includes("m-5/workspace"), "not in the same breath as the click");
    await app.settle(() => reads().includes("m-5/workspace"), "the listing", 0);
  });

  it("reads a Captain whole while the pointer rests on its row, so the click asks only for the shared files", async () => {
    daemon.forget();
    const row = app.host.querySelector('[data-mission-id="m-6"]')!;
    await app.act(async () => void row.dispatchEvent(new FakeEvent("pointerover", {})));
    await rest(200);
    assert.deepEqual(reads().sort(), ["m-6", "m-6/progress", "m-6/role-routing"]);
    daemon.forget();
    await app.act(async () => void row.dispatchEvent(new FakeEvent("pointerdown", {})));
    await app.openCaptain("m-6");
    await rest(500);
    assert.deepEqual(reads(), ["m-6/workspace"]);
  });

  it("asks for nothing twice when the click comes before what the press asked for", async () => {
    daemon.forget();
    const answers = ["m-7", "m-7/progress", "m-7/role-routing"].map((path) => daemon.hold(`/v1/missions/${path}`));
    const row = app.host.querySelector('[data-mission-id="m-7"]')!;
    await app.act(async () => void row.dispatchEvent(new FakeEvent("pointerdown", {})));
    await app.openCaptain("m-7");
    await rest(300);
    for (const answer of answers) {
      answer();
    }
    await rest(300);
    assert.deepEqual(reads().sort(), ["m-7", "m-7/progress", "m-7/role-routing", "m-7/workspace"]);
  });

  it("reads nothing for a busy Captain whose whole statuses arrive in time", async () => {
    await app.openCaptain("m-2");
    await rest(400);
    await app.openCaptain("m-1");
    await rest(400);
    await status("m-2", null, { phase: "thinking", detail: "" });
    daemon.forget();
    await app.openCaptain("m-2");
    await status("m-2", null, { phase: "thinking", detail: "Reading the build log" });
    await rest(500);
    assert.deepEqual(reads(), []);
    assert.deepEqual(daemon.focuses().map((f) => f.mission_id), ["m-2"]);
  });

  it("reads such a Captain once when they do not arrive", async () => {
    await app.openCaptain("m-1");
    await rest(200);
    await status("m-2", null, { phase: "thinking", detail: "" });
    daemon.forget();
    await app.openCaptain("m-2");
    assert.deepEqual(reads(), [], "not in the same breath as the click");
    await app.settle(() => reads().length > 0, "the read", 400);
    assert.deepEqual(reads(), ["m-2"]);
  });

  it("does not read a Captain that was left again before they were due", async () => {
    await app.openCaptain("m-1");
    await rest(200);
    await status("m-2", null, { phase: "thinking", detail: "" });
    daemon.forget();
    await app.openCaptain("m-2");
    await app.wait(40);
    await app.openCaptain("m-1");
    await rest(500);
    assert.deepEqual(reads(), []);
  });

  it("reads the roles of a Captain in Hillclimb again as its row is pressed, once an event says they changed", async () => {
    await app.act(async () => daemon.stream().emit("progress.updated", { mission_id: "m-4" }));
    daemon.forget();
    const row = app.host.querySelector('[data-mission-id="m-4"]')!;
    await app.act(async () => void row.dispatchEvent(new FakeEvent("pointerdown", {})));
    assert.deepEqual(reads().sort(), ["m-4/progress", "m-4/role-routing"]);
  });
});
