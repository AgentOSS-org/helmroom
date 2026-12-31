import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { ComponentProps } from "react";
import type { ChatMessage } from "../src/api/types";
import type { RoomSandboxStatus, SandboxRoomNote } from "../src/utils/sandboxes";
import { installFakeDom } from "./helpers/fakeDom";
import { CONNECTED_PLAN, makeMessage, makeMission, makeRunStatus } from "./helpers/fixtures";

// why: React looks at the document once, as it loads, so the test document has to be in place first
const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { ChatRoom } = await import("../src/components/ChatRoom");
const { useRoomPeople } = await import("../src/lib/useRoomPeople");
const { applyRunStateEvents, resetRunStates } = await import("../src/lib/runStateStore");
const { SANDBOX_SOLO_MODE_TEXT } = await import("../src/utils/sandboxes");

// why: a room left mounted by a failed test keeps its one-second clocks running, and the run would never end
const mounted: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
});

type RoomProps = ComponentProps<typeof ChatRoom>;

const OPEN = "m-1";
const SOLO: SandboxRoomNote = { key: "solo", tone: "muted", label: "Solo mode", text: SANDBOX_SOLO_MODE_TEXT };
const ACCOUNT: SandboxRoomNote = {
  key: "account",
  tone: "warn",
  label: "Codex sign-in not in VM",
  text: "This Codex account is signed in on this machine only, so it cannot be used inside boat.dev. Run this agent on this machine, or use a VM image where `codex` is already signed in.",
};

const READY: RoomSandboxStatus = {
  visible: true,
  label: "boat.dev · Ready (next turn)",
  tone: "muted",
  title: "The VM starts with the next turn.",
  placement: "microvm",
  provider: "boat.dev",
};

interface RoomOptions {
  readonly messages?: readonly ChatMessage[];
  readonly notes?: readonly SandboxRoomNote[];
  readonly sandbox?: RoomSandboxStatus;
  readonly controls?: boolean;
}

/** Mounts the real chat room for one Captain, with the sandbox pill and notes the app would hand it. */
async function mountRoom(options: RoomOptions = {}) {
  const done = async () => {};
  const noop = () => {};
  let opened = 0;
  const missions = [makeMission(OPEN)];
  const workersByMission = new Map([[OPEN, []]]);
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
    onSendChat: done,
    onCancelTurn: done,
  } satisfies Partial<RoomProps>;
  function App() {
    const people = useRoomPeople(missions, workersByMission, OPEN, null);
    return createElement(ChatRoom, {
      ...stable,
      mission: missions[0]!,
      activeWorker: people.activeWorker,
      captains: people.captains,
      missionCrew: people.missionCrew,
      breadcrumbs: people.breadcrumbs,
      messages: options.messages ?? [],
      messagesRoomKey: `${OPEN}:captain`,
      roomSandbox: options.sandbox ?? READY,
      sandboxNotes: options.notes,
      onOpenSandboxControls:
        options.controls === false
          ? undefined
          : () => {
              opened += 1;
            },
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
  return {
    host,
    opened: () => opened,
    async click(selector: string) {
      const target = host.querySelector(selector);
      assert.ok(target, `${selector} is on the page`);
      await act(async () => {
        target.click();
      });
    },
  };
}

describe("a sandboxed room says what its VM cannot do before the first message", () => {
  it("tells a Captain with no way back to Helmroom that it works alone", async () => {
    const room = await mountRoom({ notes: [SOLO] });

    const note = room.host.querySelector('[data-sandbox-room-note="solo"]');
    assert.ok(note, "the empty room carries the Solo note");
    assert.equal(note.getAttribute("role"), "note");
    assert.match(note.textContent ?? "", /^Solo mode — agents in this VM can work and reply/);
    assert.match(note.textContent ?? "", /cannot spawn crewmates or message others until a Callback URL is set\./);

    const pill = room.host.querySelector('[data-meta-pill="sandbox-solo"]');
    assert.ok(pill, "the header says so too");
    assert.equal(pill.textContent, "Solo mode");
    assert.equal(pill.getAttribute("data-sandbox-tone"), "muted");
    assert.equal(pill.getAttribute("title"), SANDBOX_SOLO_MODE_TEXT.replaceAll("`", ""));
  });

  it("flags an account that cannot sign in inside the VM, in the header and in the greeting", async () => {
    const room = await mountRoom({ notes: [ACCOUNT, SOLO] });

    const notes = room.host.querySelectorAll("[data-sandbox-room-note]");
    assert.deepEqual(
      notes.map((note) => note.getAttribute("data-sandbox-room-note")),
      ["account", "solo"],
    );
    assert.match(notes[0]!.textContent ?? "", /signed in on this machine only, so it cannot be used inside boat\.dev/);
    assert.match(notes[0]!.getAttribute("class") ?? "", /chat-empty-note-warn/);
    assert.equal(notes[0]!.querySelector("code")?.textContent, "codex", "a command is drawn as code, without its backticks");
    assert.doesNotMatch(room.host.textContent ?? "", /Reconnect this seat/);

    const pill = room.host.querySelector('[data-meta-pill="sandbox-account"]');
    assert.ok(pill);
    assert.equal(pill.textContent, "Codex sign-in not in VM");
    assert.equal(pill.getAttribute("data-sandbox-tone"), "warn");
    assert.doesNotMatch(pill.getAttribute("title") ?? "", /`/);
  });

  it("opens the sandbox controls from a note or from its pill", async () => {
    const room = await mountRoom({ notes: [SOLO] });
    await room.click('[data-sandbox-room-note="solo"] [data-action="open-sandbox-controls"]');
    assert.equal(room.opened(), 1);
    await room.click('[data-meta-pill="sandbox-solo"]');
    assert.equal(room.opened(), 2);
  });

  it("keeps the note out of a room that already has a conversation, and keeps the pill", async () => {
    const room = await mountRoom({
      notes: [SOLO],
      messages: [makeMessage("c-1", OPEN, { body: "Please look into the build" })],
    });
    assert.equal(room.host.querySelector("[data-sandbox-room-note]"), null);
    assert.ok(room.host.querySelector('[data-meta-pill="sandbox-solo"]'));
  });

  it("says nothing extra when the room has no notes", async () => {
    const room = await mountRoom();
    assert.equal(room.host.querySelector("[data-sandbox-room-note]"), null);
    assert.equal(room.host.querySelector('[data-meta-pill="sandbox-solo"]'), null);
    assert.ok(room.host.querySelector('[data-meta-pill="sandbox"]'), "the sandbox pill itself is still there");
  });

  it("lets a turn in progress have the last word on the pill", async () => {
    const room = await mountRoom();
    const pill = () => room.host.querySelector('[data-meta-pill="sandbox"]');
    assert.equal(pill()?.textContent, "boat.dev · Ready (next turn)");
    await act(async () => {
      applyRunStateEvents([
        {
          missionId: OPEN,
          workerId: null,
          status: makeRunStatus({ phase: "starting", sandbox: { stage: "running", provider: "boat" } }),
        },
      ]);
      win.runFrames();
    });
    assert.match(pill()?.textContent ?? "", /· Running$/);
    assert.equal(pill()?.getAttribute("data-sandbox-tone"), "ok");
    resetRunStates();
  });

  it("shows the note without a button when the room cannot open the controls", async () => {
    const room = await mountRoom({ notes: [SOLO], controls: false });
    const note = room.host.querySelector('[data-sandbox-room-note="solo"]');
    assert.ok(note);
    assert.equal(note.querySelector("button"), null);
    assert.equal(room.host.querySelector('[data-meta-pill="sandbox-solo"]'), null);
  });
});
