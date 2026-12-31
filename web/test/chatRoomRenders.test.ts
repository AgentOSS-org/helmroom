import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { ComponentProps } from "react";
import type { AgentRunStatus, ChatMessage, Mission, Worker } from "../src/api/types";
import type { WorkersByMission } from "../src/lib/fleetSync";
import { FakeTextControl, installFakeDom, pressBackspace, pressEnter, typeText } from "./helpers/fakeDom";
import {
  CONNECTED_PLAN,
  USAGE,
  makeMessage,
  makeMission,
  makeRunStatus,
  makeWorker,
  reread,
} from "./helpers/fixtures";
import { installRenderCounter } from "./helpers/renderCounter";

// why: React looks at the document once, as it loads, so the test document has to be in place first
const win = installFakeDom();
const renders = installRenderCounter();
const { act, createElement, useState } = await import("react");
const { createRoot } = await import("react-dom/client");
const { ChatComposer, ChatRoom } = await import("../src/components/ChatRoom");
const { applyFleetWorkers, applyMissionWorkers, reconcileRowsById, replaceMission } = await import(
  "../src/lib/fleetSync"
);
const { setRoomDraft } = await import("../src/lib/chatComposerStore");
const { useRoomPeople } = await import("../src/lib/useRoomPeople");
const { applyRunStateEvents, resetRunStates } = await import("../src/lib/runStateStore");
const { resetRoomUi } = await import("../src/lib/roomUiState");
renders.watch("ChatRoom", ChatRoom);
renders.watch("ChatComposer", ChatComposer);

// why: a room left mounted by a failed test keeps its one-second clocks running, and the run would never end
const mounted: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
  // drafts outlive a room on purpose; each test starts with an empty box
  setRoomDraft(`${OPEN}:captain`, "");
  resetRunStates();
  resetRoomUi();
});

type RoomProps = ComponentProps<typeof ChatRoom>;
type SendPayload = Parameters<RoomProps["onSendChat"]>[0];

const CAPTAINS = 32;
const CREW_PER_CAPTAIN = 30;
const OPEN = "m-1";

interface FleetState {
  readonly missions: readonly Mission[];
  readonly workersByMission: WorkersByMission;
  readonly messages: readonly ChatMessage[];
  readonly onSendChat: RoomProps["onSendChat"];
  readonly onCancelTurn: NonNullable<RoomProps["onCancelTurn"]>;
}

function seedFleet(): { missions: Mission[]; workersByMission: Map<string, readonly Worker[]> } {
  const missions: Mission[] = [];
  const workersByMission = new Map<string, readonly Worker[]>();
  for (let c = 1; c <= CAPTAINS; c += 1) {
    missions.push(makeMission(`m-${c}`));
    workersByMission.set(
      `m-${c}`,
      Array.from({ length: CREW_PER_CAPTAIN }, (_, i) => makeWorker(`w-${c}-${i + 1}`, `m-${c}`)),
    );
  }
  return { missions, workersByMission };
}

/**
 * Mounts the real chat room under a stand-in for the app: it holds the fleet the way the app does and
 * hands the room its props through the same hook, so each test changes the fleet with the same
 * functions the app uses when a read comes back.
 */
async function mountRoom() {
  const done = async () => {};
  const noop = () => {};
  const stable = {
    project: null,
    liveModels: [],
    planUsage: [CONNECTED_PLAN],
    providerMode: "live",
    syncingModels: false,
    onRefreshModels: done,
    onNavigateCaptain: noop,
    onNavigateWorker: noop,
    onOpenPeerConvo: noop,
    onBack: noop,
    onOpenPlanUsage: noop,
    onSpindownWorker: done,
    onStopWorker: done,
    onDestroyWorker: done,
    onUpdateProfile: done,
    onCompactContext: done,
    onClearContext: done,
  } satisfies Partial<RoomProps>;
  const sent: SendPayload[] = [];
  const initial: FleetState = {
    ...seedFleet(),
    messages: [
      makeMessage("c-1", OPEN, { body: "Please look into the build" }),
      makeMessage("c-2", OPEN, {
        relation: "agent_reply",
        sender_role: "captain",
        sender_name: "Captain m-1",
        body: "On it.",
        created_at: 1_800_000_010,
      }),
    ],
    onSendChat: async (payload) => {
      sent.push(payload);
    },
    onCancelTurn: done,
  };
  let update: (fn: (prev: FleetState) => FleetState) => void = () => {};
  let current = initial;
  function App() {
    const [fleet, setFleet] = useState(initial);
    update = setFleet;
    current = fleet;
    const people = useRoomPeople(fleet.missions, fleet.workersByMission, OPEN, null);
    return createElement(ChatRoom, {
      ...stable,
      mission: fleet.missions.find((m) => m.id === OPEN) ?? null,
      activeWorker: people.activeWorker,
      captains: people.captains,
      missionCrew: people.missionCrew,
      breadcrumbs: people.breadcrumbs,
      messages: fleet.messages,
      messagesRoomKey: `${OPEN}:captain`,
      onSendChat: fleet.onSendChat,
      onCancelTurn: fleet.onCancelTurn,
    });
  }
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);
  await act(async () => {
    root.render(createElement(App));
  });
  mounted.push(async () => {
    await act(async () => {
      root.unmount();
    });
    host.remove();
  });
  const box = host.querySelector("textarea.composer-input");
  assert.ok(box instanceof FakeTextControl);
  renders.reset();
  return {
    host,
    box,
    sent,
    fleet: () => current,
    /** Changes the fleet as one state update, the way a finished read does. */
    async change(fn: (prev: FleetState) => FleetState) {
      await act(async () => {
        update(fn);
      });
    },
  };
}

/** Sends live status reports of the open Captain through the store, and runs the frames that show them. */
async function reportStatus(...reports: readonly Partial<AgentRunStatus>[]): Promise<void> {
  await act(async () => {
    for (const over of reports) {
      applyRunStateEvents([{ missionId: OPEN, workerId: null, status: makeRunStatus(over) }]);
    }
    win.runFrames();
  });
}

/** One Captain's crew as a later read returns it, with one crewmate now in another state. */
function crewWithStateChange(crew: readonly Worker[], index: number, state: Worker["state"]): Worker[] {
  const next = reread(crew);
  next[index] = { ...next[index]!, state, updated_at: next[index]!.updated_at + 1 };
  return next;
}

describe("the chat room is tied to its own Captain's crew only", () => {
  it("is a memoized component, as is its message box", () => {
    const memo = Symbol.for("react.memo");
    assert.equal((ChatRoom as unknown as { $$typeof: symbol }).$$typeof, memo);
    assert.equal((ChatComposer as unknown as { $$typeof: symbol }).$$typeof, memo);
  });

  it("shows the open room", async () => {
    const room = await mountRoom();
    assert.equal(room.host.querySelectorAll(".msg-row").length, 2);
    assert.equal(room.box.getAttribute("aria-label"), "Message Captain m-1");
  });

  it("does not draw when another Captain's crew changes", async () => {
    const room = await mountRoom();
    const states: Worker["state"][] = ["ready_for_review", "running", "failed", "running"];
    for (let i = 0; i < 40; i += 1) {
      const missionId = `m-${2 + (i % (CAPTAINS - 1))}`;
      await room.change((prev) => ({
        ...prev,
        workersByMission: applyMissionWorkers(prev.workersByMission, [
          [missionId, crewWithStateChange(prev.workersByMission.get(missionId)!, i % CREW_PER_CAPTAIN, states[i % states.length]!)],
        ]),
      }));
    }
    assert.notEqual(room.fleet().workersByMission, undefined);
    assert.equal(renders.count("ChatRoom"), 0);
    assert.equal(renders.count("ChatComposer"), 0);
  });

  it("does not draw when several other Captains' crews change in one read, or when one is added or removed", async () => {
    const room = await mountRoom();
    const before = room.fleet().workersByMission;
    await room.change((prev) => ({
      ...prev,
      workersByMission: applyMissionWorkers(prev.workersByMission, [
        ["m-5", crewWithStateChange(prev.workersByMission.get("m-5")!, 0, "failed")],
        ["m-9", [...reread(prev.workersByMission.get("m-9")!), makeWorker("w-9-new", "m-9")]],
        ["m-12", reread(prev.workersByMission.get("m-12")!).slice(1)],
        ["m-20", []],
      ]),
    }));
    const after = room.fleet().workersByMission;
    assert.notEqual(after, before, "the fleet did change");
    assert.equal(after.get(OPEN), before.get(OPEN), "the open Captain's crew is the same array");
    assert.equal(renders.count("ChatRoom"), 0);
    assert.equal(renders.count("ChatComposer"), 0);
  });

  it("does not draw when a whole-fleet read changes only other Captains, or nothing at all", async () => {
    const room = await mountRoom();
    const all = (map: WorkersByMission) => Array.from(map.values()).flat();
    await room.change((prev) => ({
      ...prev,
      workersByMission: applyFleetWorkers(prev.workersByMission, reread(all(prev.workersByMission))),
    }));
    await room.change((prev) => ({
      ...prev,
      workersByMission: applyFleetWorkers(
        prev.workersByMission,
        reread(all(prev.workersByMission)).map((w) =>
          w.mission_id === OPEN ? w : { ...w, last_summary: "Working through the list", usage: { ...USAGE, output_tokens: 42 } },
        ),
      ),
    }));
    assert.equal(renders.count("ChatRoom"), 0);
    assert.equal(renders.count("ChatComposer"), 0);
  });

  it("does not draw when other Captains' token counts and titles change in the Captain list", async () => {
    const room = await mountRoom();
    await room.change((prev) => ({
      ...prev,
      missions: reconcileRowsById(
        prev.missions,
        prev.missions.map((m) =>
          m.id === OPEN ? { ...m } : { ...m, title: "Retitled", usage: { ...USAGE, input_tokens: 12_345 } },
        ),
      ),
    }));
    assert.equal(renders.count("ChatRoom"), 0);
    assert.equal(renders.count("ChatComposer"), 0);
  });

  it("does not draw when its own crew's token counts and summaries tick", async () => {
    const room = await mountRoom();
    for (let i = 1; i <= 10; i += 1) {
      await room.change((prev) => ({
        ...prev,
        workersByMission: applyMissionWorkers(prev.workersByMission, [
          [
            OPEN,
            reread(prev.workersByMission.get(OPEN)!).map((w) => ({
              ...w,
              last_summary: `Step ${i}`,
              updated_at: w.updated_at + i,
              usage: { ...USAGE, output_tokens: i * 100 },
            })),
          ],
        ]),
      }));
    }
    assert.equal(renders.count("ChatRoom"), 0);
    assert.equal(renders.count("ChatComposer"), 0);
  });

  it("draws once when one of its own crewmates changes state, and still not the message box", async () => {
    const room = await mountRoom();
    await room.change((prev) => ({
      ...prev,
      workersByMission: applyMissionWorkers(prev.workersByMission, [
        [OPEN, crewWithStateChange(prev.workersByMission.get(OPEN)!, 3, "ready_for_review")],
      ]),
    }));
    assert.equal(renders.count("ChatRoom"), 1);
    assert.equal(renders.count("ChatComposer"), 0);
  });
});

describe("the message box is cut off from everything but its own draft", () => {
  it("does not draw for live status reports, however many arrive, and neither does the room", async () => {
    const room = await mountRoom();
    await reportStatus({ detail: "Starting" });
    renders.reset();
    const phases = ["thinking", "tool", "streaming"];
    for (let i = 0; i < 60; i += 1) {
      await reportStatus({
        phase: phases[i % phases.length]!,
        detail: `Running step ${i}`,
        updated_at: 1_800_000_000 + i,
        last_output_preview: `Output chunk ${i}`,
      });
    }
    assert.equal(renders.count("ChatRoom"), 0, "no status draws the room");
    assert.equal(renders.count("ChatComposer"), 0);
    assert.match(room.host.querySelector(".model-state-label")?.textContent ?? "", /^Running step 59/);
    const card = room.host.querySelector("[data-chat-thinking-indicator]");
    assert.match(card?.querySelector(".thinking-label")?.textContent ?? "", /Running step 59$/);
    assert.equal(card?.querySelector(".thinking-preview-line")?.textContent, "Output chunk 59");
  });

  it("draws nothing but the message box while the user types during live status reports", async () => {
    const room = await mountRoom();
    await reportStatus({ phase: "thinking" });
    renders.reset();
    const keys = "typed while the Captain works";
    for (let i = 0; i < keys.length; i += 1) {
      await act(async () => {
        typeText(room.box, keys[i]!);
      });
      await reportStatus({ phase: "tool", detail: `Running step ${i}`, last_output_preview: `line ${i}` });
    }
    assert.equal(room.box.value, keys);
    assert.equal(renders.count("ChatRoom"), 0);
    assert.equal(renders.count("ChatComposer"), keys.length, "one draw for each letter");
  });

  it("draws once when the room turns busy and once when it turns idle", async () => {
    const room = await mountRoom();
    await reportStatus({ phase: "thinking" });
    assert.equal(renders.count("ChatComposer"), 1);
    assert.match(room.box.placeholder, /queued next/);
    assert.ok(room.host.querySelector(".header-progress-busy"));
    await reportStatus({ phase: "idle", session_active: false });
    assert.equal(renders.count("ChatComposer"), 2);
    assert.equal(room.host.querySelector(".header-progress-bar"), null);
    assert.equal(room.host.querySelector("[data-chat-thinking-indicator]"), null);
    assert.equal(renders.count("ChatRoom"), 0);
  });

  it("does not draw for incoming messages, a re-read Captain row, or new handler functions from the app", async () => {
    const room = await mountRoom();
    for (let i = 0; i < 10; i += 1) {
      await room.change((prev) => ({
        ...prev,
        messages: [
          ...prev.messages,
          makeMessage(`in-${i}`, OPEN, {
            relation: "agent_reply",
            sender_role: "captain",
            sender_name: "Captain m-1",
            body: `Progress ${i}`,
            created_at: 1_800_000_100 + i,
          }),
        ],
      }));
    }
    await room.change((prev) => ({
      ...prev,
      missions: replaceMission(prev.missions, {
        ...prev.missions.find((m) => m.id === OPEN)!,
        usage: { ...USAGE, output_tokens: 777 },
        updated_at: 1_800_000_500,
      }),
    }));
    await room.change((prev) => ({ ...prev, onSendChat: async () => {}, onCancelTurn: async () => {} }));
    assert.ok(renders.count("ChatRoom") >= 12, "the room itself did draw");
    assert.equal(renders.count("ChatComposer"), 0);
  });

  it("draws only the message box while typing, and never measures it, with the fleet changing between keystrokes", async () => {
    const room = await mountRoom();
    const form = room.host.querySelector("form.composer-box");
    assert.ok(form);
    const keys = "typing while the fleet reports in";
    let i = 0;
    for (const ch of keys) {
      await act(async () => {
        typeText(room.box, ch);
      });
      i += 1;
      const missionId = `m-${2 + (i % (CAPTAINS - 1))}`;
      await room.change((prev) => ({
        ...prev,
        workersByMission: applyMissionWorkers(prev.workersByMission, [
          [missionId, crewWithStateChange(prev.workersByMission.get(missionId)!, 0, i % 2 === 0 ? "running" : "ready_for_review")],
        ]),
      }));
    }
    await act(async () => {
      pressBackspace(room.box, 10);
    });
    assert.equal(room.box.value, keys.slice(0, -10));
    assert.equal(renders.count("ChatComposer"), keys.length + 10);
    assert.equal(renders.count("ChatRoom"), 0);
    const measured = [form, ...form.querySelectorAll("*")].flatMap((el) => [...el.layoutReads, ...el.styleWrites]);
    assert.deepEqual(measured, []);
  });

  it("sends through the app's newest handler even though the box never drew for it", async () => {
    const room = await mountRoom();
    const newer: SendPayload[] = [];
    await room.change((prev) => ({
      ...prev,
      onSendChat: async (payload) => {
        newer.push(payload);
      },
    }));
    await act(async () => {
      typeText(room.box, "go");
    });
    await act(async () => {
      pressEnter(room.box);
    });
    assert.deepEqual(room.sent, []);
    assert.deepEqual(newer, [{ mission_id: OPEN, target_worker_id: null, body: "go" }]);
    assert.equal(room.box.value, "");
  });
});
