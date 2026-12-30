import assert from "node:assert/strict";
import { beforeEach, describe, it } from "node:test";
import { installFakeDom } from "./helpers/fakeDom";
import { makeRunStatus } from "./helpers/fixtures";

installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const store = await import("../src/lib/runStateStore");
const { createTurnEndWatch } = await import("../src/lib/runStatus");

const thinking = (detail = "Working") => makeRunStatus({ phase: "thinking", detail });
const idle = () => makeRunStatus({ phase: "idle", detail: "" });

function report(missionId: string, workerId: string | null, status = thinking()) {
  return { missionId, workerId, status };
}

/** A component that reads one value from the store and counts how often it draws. */
function probe<T>(read: () => T): { readonly Component: () => null; readonly draws: () => number; readonly last: () => T } {
  let draws = 0;
  let last: T;
  return {
    Component: () => {
      last = read();
      draws += 1;
      return null;
    },
    draws: () => draws,
    last: () => last,
  };
}

async function mount(...components: (() => null)[]): Promise<() => Promise<void>> {
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  await act(async () => {
    root.render(createElement("div", null, ...components.map((c, i) => createElement(c, { key: i }))));
  });
  return async () => {
    await act(async () => {
      root.unmount();
    });
  };
}

describe("the live status store", () => {
  beforeEach(() => {
    store.resetRunStates();
  });

  it("keeps every Captain's status, and crew statuses only for the open Captain", () => {
    store.applyRunStateEvents(
      [report("m-1", null), report("m-2", null), report("m-1", "w-1"), report("m-2", "w-9")],
      "m-1",
    );
    assert.equal(store.getCaptainRunState("m-1")?.phase, "thinking");
    assert.equal(store.getCaptainRunState("m-2")?.phase, "thinking");
    assert.equal(store.getWorkerRunState("w-1")?.phase, "thinking");
    assert.equal(store.getWorkerRunState("w-9"), null, "another Captain's crewmate is not held");
    assert.deepEqual(Object.keys(store.getWorkerRunStates()), ["w-1"]);
  });

  it("holds no crew status while no room is open", () => {
    store.applyRunStateEvents([report("m-1", "w-1")], null);
    assert.equal(store.getWorkerRunState("w-1"), null);
  });

  it("keeps the same objects when a report repeats what is held", () => {
    store.applyRunStateEvents([report("m-1", null), report("m-1", "w-1")], "m-1");
    const captains = store.getCaptainRunStates();
    const workers = store.getWorkerRunStates();
    store.applyRunStateEvents([report("m-1", null), report("m-1", "w-1")], "m-1");
    assert.equal(store.getCaptainRunStates(), captains);
    assert.equal(store.getWorkerRunStates(), workers);
  });

  it("replaces Captain statuses with a fresh read, forgetting a Captain the read leaves out", () => {
    store.applyRunStateEvents([report("m-1", null), report("m-2", null)], null);
    const kept = store.getCaptainRunState("m-1");
    store.reconcileCaptainRunStates({ "m-1": thinking(), "m-3": idle() });
    assert.equal(store.getCaptainRunState("m-1"), kept, "an unchanged status keeps its object");
    assert.equal(store.getCaptainRunState("m-2"), null);
    assert.equal(store.getCaptainRunState("m-3")?.phase, "idle");
  });

  it("replaces crew statuses with a fresh read and forgets them when another room opens", () => {
    store.applyRunStateEvents([report("m-1", "w-1"), report("m-1", "w-2")], "m-1");
    store.reconcileWorkerRunStates({ "w-2": idle() });
    assert.equal(store.getWorkerRunState("w-1"), null);
    assert.equal(store.getWorkerRunState("w-2")?.phase, "idle");
    store.clearWorkerRunStates();
    assert.deepEqual(store.getWorkerRunStates(), {});
    assert.equal(store.getCaptainRunStates(), store.getCaptainRunStates());
  });

  it("sets one status at a time, as an answer to a cancelled turn does", () => {
    store.setCaptainRunState("m-1", idle());
    store.setWorkerRunState("w-1", idle());
    assert.equal(store.getCaptainRunState("m-1")?.phase, "idle");
    assert.equal(store.getWorkerRunState("w-1")?.phase, "idle");
  });

  it("says whether any agent is busy", () => {
    assert.equal(store.isAnyAgentBusy(), false);
    store.applyRunStateEvents([report("m-1", null, idle())], null);
    assert.equal(store.isAnyAgentBusy(), false);
    store.applyRunStateEvents([report("m-2", null)], null);
    assert.equal(store.isAnyAgentBusy(), true);
    store.applyRunStateEvents([report("m-2", null, idle()), report("m-1", "w-1")], "m-1");
    assert.equal(store.isAnyAgentBusy(), true, "a busy crewmate of the open Captain counts");
    store.clearWorkerRunStates();
    assert.equal(store.isAnyAgentBusy(), false);
  });

  it("replaces the busy crew only when a crewmate starts or stops being busy", () => {
    store.applyRunStateEvents([report("m-1", "w-1"), report("m-1", "w-2", idle())], "m-1");
    const busy = store.getBusyCrewRunStates();
    assert.deepEqual(Object.keys(busy), ["w-1"]);
    store.applyRunStateEvents(
      [report("m-1", "w-1", makeRunStatus({ phase: "tool", detail: "Reading a file" }))],
      "m-1",
    );
    assert.equal(store.getBusyCrewRunStates(), busy, "a busy crewmate that stays busy changes nothing");
    store.applyRunStateEvents([report("m-1", "w-2")], "m-1");
    assert.deepEqual(Object.keys(store.getBusyCrewRunStates()).sort(), ["w-1", "w-2"]);
    store.applyRunStateEvents([report("m-1", "w-1", idle()), report("m-1", "w-2", idle())], "m-1");
    assert.deepEqual(store.getBusyCrewRunStates(), {});
  });
});

describe("a component that reads one agent's status", () => {
  beforeEach(() => {
    store.resetRunStates();
  });

  it("draws when its own crewmate reports and not when any other agent does", async () => {
    const w1 = probe(() => store.useWorkerRunState("w-1"));
    const w2 = probe(() => store.useWorkerRunState("w-2"));
    const m1 = probe(() => store.useCaptainRunState("m-1"));
    const m5 = probe(() => store.useCaptainRunState("m-5"));
    const unmount = await mount(w1.Component, w2.Component, m1.Component, m5.Component);
    const before = [w1.draws(), w2.draws(), m1.draws(), m5.draws()];

    await act(async () => {
      store.applyRunStateEvents([report("m-1", "w-1")], "m-1");
    });
    assert.deepEqual(
      [w1.draws(), w2.draws(), m1.draws(), m5.draws()],
      [before[0]! + 1, before[1], before[2], before[3]],
      "only the row of w-1 drew",
    );
    assert.equal(w1.last()?.phase, "thinking");

    await act(async () => {
      store.applyRunStateEvents([report("m-5", null)], "m-1");
    });
    assert.deepEqual(
      [w1.draws(), w2.draws(), m1.draws(), m5.draws()],
      [before[0]! + 1, before[1], before[2], before[3]! + 1],
      "only the row of m-5 drew",
    );

    await act(async () => {
      store.applyRunStateEvents([report("m-5", null), report("m-1", "w-1")], "m-1");
    });
    assert.deepEqual(
      [w1.draws(), w2.draws(), m1.draws(), m5.draws()],
      [before[0]! + 1, before[1], before[2], before[3]! + 1],
      "a report that repeats the held status draws nothing",
    );
    await unmount();
  });

  it("reads the crewmate's status in a crewmate's room and the Captain's in the Captain's room", async () => {
    const captainRoom = probe(() => store.useRoomRunState("m-1", null));
    const crewRoom = probe(() => store.useRoomRunState("m-1", "w-1"));
    const unmount = await mount(captainRoom.Component, crewRoom.Component);
    await act(async () => {
      store.applyRunStateEvents(
        [report("m-1", null, thinking("Captain at work")), report("m-1", "w-1", thinking("Crew at work"))],
        "m-1",
      );
    });
    assert.equal(captainRoom.last()?.detail, "Captain at work");
    assert.equal(crewRoom.last()?.detail, "Crew at work");
    const draws = captainRoom.draws();
    await act(async () => {
      store.applyRunStateEvents([report("m-1", "w-1", thinking("Still at it"))], "m-1");
    });
    assert.equal(captainRoom.draws(), draws, "the Captain's room does not draw for its crewmate");
    assert.equal(crewRoom.last()?.detail, "Still at it");
    await unmount();
  });

  it("draws the busy flag reader only when the fleet goes from idle to busy or back", async () => {
    const busy = probe(() => store.useAnyAgentBusy());
    const unmount = await mount(busy.Component);
    const start = busy.draws();
    await act(async () => {
      store.applyRunStateEvents([report("m-1", null)], "m-1");
    });
    assert.equal(busy.last(), true);
    assert.equal(busy.draws(), start + 1);
    await act(async () => {
      for (let i = 0; i < 50; i += 1) {
        store.applyRunStateEvents(
          [report("m-1", null, thinking(`step ${i}`)), report("m-1", `w-${i % 5}`, thinking(`step ${i}`))],
          "m-1",
        );
      }
    });
    assert.equal(busy.draws(), start + 1, "reports from a fleet that stays busy draw nothing");
    await act(async () => {
      store.resetRunStates();
    });
    assert.equal(busy.last(), false);
    assert.equal(busy.draws(), start + 2);
    await unmount();
  });

  it("draws the busy crew reader only when a crewmate starts or stops, and not at all while it is off", async () => {
    const on = probe(() => store.useBusyCrewRunStates(true));
    const off = probe(() => store.useBusyCrewRunStates(false));
    const unmount = await mount(on.Component, off.Component);
    const [onStart, offStart] = [on.draws(), off.draws()];
    await act(async () => {
      store.applyRunStateEvents([report("m-1", "w-1")], "m-1");
    });
    await act(async () => {
      store.applyRunStateEvents([report("m-1", "w-1", thinking("more"))], "m-1");
      store.applyRunStateEvents([report("m-1", "w-1", makeRunStatus({ phase: "tool" }))], "m-1");
    });
    assert.equal(on.draws(), onStart + 1);
    assert.deepEqual(Object.keys(on.last()), ["w-1"]);
    assert.equal(off.draws(), offStart);
    assert.deepEqual(off.last(), {});
    await unmount();
  });

  it("gives a view that lists every agent the whole map, only while it asks for it", async () => {
    const open = probe(() => store.useCaptainRunStates(true));
    const closed = probe(() => store.useCaptainRunStates(false));
    const crew = probe(() => store.useWorkerRunStates(true));
    const unmount = await mount(open.Component, closed.Component, crew.Component);
    const closedStart = closed.draws();
    await act(async () => {
      store.applyRunStateEvents([report("m-1", null), report("m-2", null), report("m-1", "w-1")], "m-1");
    });
    assert.deepEqual(Object.keys(open.last()).sort(), ["m-1", "m-2"]);
    assert.deepEqual(Object.keys(crew.last()), ["w-1"]);
    assert.deepEqual(closed.last(), {});
    assert.equal(closed.draws(), closedStart);
    await unmount();
  });

  it("stops listening when it goes away", async () => {
    const w1 = probe(() => store.useWorkerRunState("w-1"));
    const unmount = await mount(w1.Component);
    await unmount();
    const draws = w1.draws();
    store.applyRunStateEvents([report("m-1", "w-1")], "m-1");
    assert.equal(w1.draws(), draws);
  });
});

describe("noticing that a turn ended", () => {
  it("reports the first status that is no longer busy after a busy one", () => {
    const watch = createTurnEndWatch();
    assert.equal(watch.note(report("m-1", null), null), false);
    assert.equal(watch.note(report("m-1", null, thinking("more")), null), false);
    assert.equal(watch.note(report("m-1", null, idle()), null), true);
    assert.equal(watch.note(report("m-1", null, idle()), null), false, "an idle agent staying idle ends nothing");
  });

  it("uses the status the console holds the first time an agent reports", () => {
    const watch = createTurnEndWatch();
    assert.equal(watch.note(report("m-1", null, idle()), thinking()), true);
    assert.equal(watch.note(report("m-2", null, idle()), idle()), false);
    assert.equal(watch.note(report("m-3", null, idle()), null), false);
  });

  it("tells agents apart, a Captain from its own crewmates included", () => {
    const watch = createTurnEndWatch();
    watch.note(report("m-1", null), null);
    watch.note(report("m-1", "w-1"), null);
    assert.equal(watch.note(report("m-1", "w-1", idle()), null), true);
    assert.equal(watch.note(report("m-2", null, idle()), null), false);
    assert.equal(watch.note(report("m-1", null, makeRunStatus({ phase: "error" })), null), true);
  });

  it("sees a turn end even when the next one starts right behind it", () => {
    const watch = createTurnEndWatch();
    const ends = [thinking(), idle(), thinking(), idle()].map((status) =>
      watch.note(report("m-1", null, status), null),
    );
    assert.deepEqual(ends, [false, true, false, true]);
  });

  it("starts over when cleared", () => {
    const watch = createTurnEndWatch();
    watch.note(report("m-1", null), null);
    watch.clear();
    assert.equal(watch.note(report("m-1", null, idle()), null), false);
  });
});
