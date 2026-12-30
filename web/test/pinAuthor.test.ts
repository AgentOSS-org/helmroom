import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { classifyPinAuthor } from "../src/lib/pinAuthor";
import type { PinItem } from "../src/api/types";
import { FakeSelectElement, installFakeDom, userSelect } from "./helpers/fakeDom";
import { makeMission, makeWorker } from "./helpers/fixtures";

const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { PinsPanel } = await import("../src/components/PinsPanel");

describe("pin authors", () => {
  it("protects local, operator, system and unrecognized creators", () => {
    for (const value of [
      "local", "operator:dub", "system:service", "legacy", "", "captain:", "worker:w-",
      "worker:label", "captain:w-123", "worker:w-123:other", " captain:m-123",
    ]) {
      assert.deepEqual(classifyPinAuthor(value), { kind: "human" }, value);
    }
  });

  it("extracts the creator ID independently of the pin's target room", () => {
    assert.deepEqual(classifyPinAuthor("captain:m-123abc4567"), {
      kind: "captain",
      id: "m-123abc4567",
    });
    assert.deepEqual(classifyPinAuthor("worker:w-abcd1234"), {
      kind: "worker",
      id: "w-abcd1234",
    });
  });
});

it("shows creators in the Pins panel and filters agents independently of room scope", async () => {
  const mission = makeMission("m-1", { captain_name: "Nova" });
  const worker = makeWorker("w-1", mission.id, { name: "Scout" });
  const pins = ["local", "operator:dub", "captain:m-1", "worker:w-1"].map(
    (pinned_by, i): PinItem => ({
      id: `pin-${i}`,
      workspace_id: "default",
      scope: "mission",
      mission_id: mission.id,
      project_id: null,
      worker_id: null,
      source_message_id: null,
      title: "Reference",
      body: "Details",
      tags: [],
      include_in_agent_context: true,
      visible_to_crewmates: true,
      pinned_by,
      created_at: 1,
      updated_at: 1,
    }),
  );
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);
  try {
    await act(async () => {
      root.render(createElement(PinsPanel, {
        pins,
        projects: [],
        missions: [mission],
        workersByMission: new Map([[mission.id, [worker]]]),
        activeProject: null,
        activeMission: mission,
        activeWorker: null,
        initialDraft: null,
        onClearDraft: () => {},
        onClose: () => {},
        onCreatePin: async () => {},
        onUpdatePin: async () => {},
        onDeletePin: async () => {},
      }));
    });
    const authors = () => host.querySelectorAll(".pin-author").map((el) => el.textContent);
    const humans = ["Pinned by you", "Human · protected from agent edits"];
    const agents = ["Pinned by Captain Nova", "Pinned by Crewmate Scout"];
    assert.deepEqual(authors(), [...humans, ...agents]);
    const filter = host.querySelector('[data-pins-filter="author"]');
    assert.ok(filter instanceof FakeSelectElement);
    await act(async () => userSelect(filter, "agent"));
    assert.deepEqual(authors(), agents);
    await act(async () => userSelect(filter, "human"));
    assert.deepEqual(authors(), humans);
    await act(async () => host.querySelector(".pin-row-toggle")?.click());
    assert.match(host.querySelector(".pin-detail-footer")?.textContent ?? "", /Pinned by you · protected/);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
