import assert from "node:assert/strict";
import { after, before, describe, it } from "node:test";
import type { TopologyResponse, Worker } from "../src/api/types";
import { installFakeDom } from "./helpers/fakeDom";
import { CONNECTED_PLAN, makeMission, makeRunStatus, makeWorker } from "./helpers/fixtures";
import { installRenderCounter } from "./helpers/renderCounter";

// why: a busy fleet reports a new status up to 12 times a second, and the map used to lay out and draw
// every agent again for each; now only the agent a report is about is drawn

const NOW_SECS = Math.floor(Date.now() / 1000);
const win = installFakeDom();
const draws = installRenderCounter();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { FleetPlane } = await import("../src/components/FleetPlane");
const { AvatarPortrait } = await import("../src/components/Avatars");
const map = await import("../src/lib/mapRunStates");
draws.watch("map", FleetPlane);
draws.watch("portrait", AvatarPortrait);

const missions = [makeMission("m-1"), makeMission("m-2")];
const workers: Worker[] = missions.flatMap((m) =>
  [1, 2, 3].map((i) => makeWorker(`w-${m.id.slice(2)}-${i}`, m.id, { updated_at: NOW_SECS })),
);
const topology: TopologyResponse = {
  projects: [],
  missions,
  workers,
  captain_run_states: {},
  worker_run_states: {},
  open_inbox_counts: {},
  workspaces: [],
  recent_signals: [],
};

describe("live statuses on the fleet map", () => {
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);
  const tone = (name: string) =>
    host
      .querySelectorAll("[data-plane-node]")
      .find((el) => el.getAttribute("data-plane-node") === name)
      ?.getAttribute("data-plane-status");
  const report = async (workerId: string, over: Parameters<typeof makeRunStatus>[0]) => {
    await act(async () => {
      map.applyMapRunEvents([{ missionId: "m-1", workerId, status: makeRunStatus(over) }]);
      win.runFrames();
    });
  };

  before(async () => {
    const noop = () => {};
    await act(async () => {
      root.render(
        createElement(FleetPlane, {
          topology,
          client: {} as never,
          liveModels: [],
          planUsage: [CONNECTED_PLAN],
          providerMode: "live",
          chatRevision: 0,
          focusMissionId: null,
          onRefreshTopology: async () => {},
          onDownloadFile: noop,
          onOpenNewFile: noop,
          onExpandToRoom: noop,
          onOpenPeerConvo: noop,
          onOpenPlanUsage: noop,
        }),
      );
    });
  });

  after(async () => {
    map.seedMapRunStates({}, {});
    await act(async () => {
      root.unmount();
    });
  });

  it("shows an agent as busy when it starts a turn", async () => {
    assert.equal(host.querySelectorAll("[data-plane-node]").length, 8);
    assert.notEqual(tone("Crew w-1-1"), "busy");
    await report("w-1-1", { phase: "thinking", detail: "Working" });
    assert.equal(tone("Crew w-1-1"), "busy");
    assert.notEqual(tone("Crew w-1-2"), "busy");
  });

  it("draws that agent alone as its turn goes on, and never the map", async () => {
    draws.reset();
    for (let i = 0; i < 20; i += 1) {
      await report("w-1-1", { phase: i % 2 === 0 ? "tool" : "thinking", detail: `Step ${i}` });
    }
    assert.equal(draws.count("map"), 0);
    assert.equal(tone("Crew w-1-1"), "busy");
    assert.ok(
      draws.count("portrait") <= 20,
      `only the busy agent is drawn (${draws.count("portrait")} portraits for 20 reports)`,
    );
  });
});
