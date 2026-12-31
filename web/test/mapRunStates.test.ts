import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import { installFakeDom } from "./helpers/fakeDom";
import { makeRunStatus } from "./helpers/fixtures";

const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const map = await import("../src/lib/mapRunStates");

const thinking = (detail = "Working") => makeRunStatus({ phase: "thinking", detail });
const idle = () => makeRunStatus({ phase: "idle", detail: "" });
const report = (missionId: string, workerId: string | null, status = thinking()) => ({
  missionId,
  workerId,
  status,
});

const mounted: (() => Promise<void>)[] = [];
afterEach(async () => {
  map.seedMapRunStates({}, {});
  win.runFrames();
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
});

async function probe<T>(read: () => T) {
  let draws = 0;
  let last: T;
  const root = createRoot(win.document.createElement("div") as unknown as Element);
  const Component = () => {
    last = read();
    draws += 1;
    return null;
  };
  await act(async () => {
    root.render(createElement(Component));
  });
  mounted.push(async () => {
    await act(async () => root.unmount());
  });
  return { draws: () => draws, last: () => last };
}

async function drawn(change: () => void): Promise<void> {
  await act(async () => {
    change();
    win.runFrames();
  });
}

describe("live status on the fleet map", () => {
  it("draws the one node a report is about, a crewmate of any Captain included", async () => {
    const captain = await probe(() => map.useMapRunState("m-1", null));
    const crew = await probe(() => map.useMapRunState("m-2", "w-9"));
    const other = await probe(() => map.useMapRunState("m-2", "w-8"));
    await drawn(() => map.applyMapRunEvents([report("m-2", "w-9")]));
    assert.deepEqual([captain.draws(), crew.draws(), other.draws()], [1, 2, 1]);
    assert.equal(crew.last()?.phase, "thinking");
    await drawn(() => map.applyMapRunEvents([report("m-1", null), report("m-2", "w-9")]));
    assert.deepEqual([captain.draws(), crew.draws(), other.draws()], [2, 2, 1]);
  });

  it("lays the map out again only when a crewmate starts or stops being busy", async () => {
    const layout = await probe(() => map.useMapBusyWorkers());
    await drawn(() => map.applyMapRunEvents([report("m-1", "w-1"), report("m-1", "w-2", idle())]));
    assert.equal(layout.draws(), 2);
    assert.deepEqual(Object.keys(layout.last()), ["w-1"]);
    for (let i = 0; i < 40; i += 1) {
      await drawn(() => map.applyMapRunEvents([report("m-1", "w-1", thinking(`step ${i}`)), report("m-1", null)]));
    }
    assert.equal(layout.draws(), 2, "forty reports from agents that stay busy change nothing in it");
    await drawn(() => map.applyMapRunEvents([report("m-1", "w-1", idle())]));
    assert.equal(layout.draws(), 3);
  });

  it("counts without drawing until a count changes", async () => {
    const agents = [
      { missionId: "m-1", workerId: null },
      { missionId: "m-1", workerId: "w-1" },
    ];
    const count = await probe(() =>
      map.useMapRunValue((statusOf) => agents.filter((a) => statusOf(a)?.phase === "thinking").length),
    );
    const any = await probe(() => map.useMapAnyBusy());
    await drawn(() => map.applyMapRunEvents([report("m-1", null)]));
    await drawn(() => map.applyMapRunEvents([report("m-1", null, thinking("still"))]));
    assert.deepEqual([count.last(), count.draws()], [1, 2]);
    assert.deepEqual([any.last(), any.draws()], [true, 2]);
    await drawn(() => map.applyMapRunEvents([report("m-1", "w-1")]));
    assert.deepEqual([count.last(), count.draws()], [2, 3]);
    assert.equal(any.draws(), 2);
  });

  it("takes a fresh read of the whole fleet, forgetting agents the read leaves out", async () => {
    await drawn(() => map.applyMapRunEvents([report("m-1", null), report("m-1", "w-1")]));
    const kept = map.getMapRunState({ missionId: "m-1", workerId: null });
    await drawn(() => map.seedMapRunStates({ "m-1": thinking() }, {}));
    assert.equal(map.getMapRunState({ missionId: "m-1", workerId: null }), kept);
    assert.equal(map.getMapRunState({ missionId: "m-1", workerId: "w-1" }), null);
  });
});
