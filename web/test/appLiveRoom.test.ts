import assert from "node:assert/strict";
import { after, before, describe, it } from "node:test";
import type { ChatMessage, Mission, Worker } from "../src/api/types";
import { installFakeDaemon } from "./helpers/fakeDaemon";
import { installFakeDom } from "./helpers/fakeDom";
import { makeMessage, makeMission, makeWorker } from "./helpers/fixtures";

// why: every live message used to make the console read the open room's last 60 messages again, whichever
// room it was for; this file runs the whole console against a stand-in daemon and checks what is read when

const NOW_SECS = Math.floor(Date.now() / 1000);
const missions: Mission[] = [makeMission("m-1"), makeMission("m-2")];
const crews = new Map<string, readonly Worker[]>([
  ["m-1", [makeWorker("w-1-1", "m-1", { updated_at: NOW_SECS, created_at: NOW_SECS })]],
  ["m-2", []],
]);

const win = installFakeDom();
const daemon = installFakeDaemon(missions, crews);
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { App } = await import("../src/App");

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function settle(done: () => boolean, what: string, lingerMs = 260): Promise<void> {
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

/** What the daemon holds of the open room; the console sees more of it as it reads. */
const said: ChatMessage[] = [];
function say(count: number): void {
  for (let i = 0; i < count; i += 1) {
    const n = said.length + 1;
    said.push(makeMessage(`c-${n}`, "m-1", { body: `line ${n};`, created_at: NOW_SECS - 1000 + n }));
  }
  daemon.setChat("m-1", [...said]);
}
say(120);

describe("live events in the console", () => {
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);

  const thread = () => host.querySelector('.room-pane[data-place="here"] .chat-thread')?.textContent ?? "";
  const emit = async (type: string, payload: Readonly<Record<string, unknown>>) => {
    await act(async () => {
      daemon.stream().emit(type, payload);
    });
  };
  const inOpenRoom = { mission_id: "m-1", worker_id: null, actor_type: "human", actor_id: "u-1" };

  before(async () => {
    await act(async () => {
      root.render(createElement(App));
    });
    await settle(() => thread().includes("line 120;"), "the console to load");
    await act(async () => {
      daemon.stream().onopen?.();
    });
    await settle(
      () => daemon.chatReads().some((r) => r.missionId === "m-2"),
      "the other Captain to be read ahead",
      500,
    );
  });

  after(async () => {
    await act(async () => {
      root.unmount();
    });
  });

  it("asks only for what is newer than the last message when something is said in the open room", async () => {
    daemon.forget();
    say(1);
    await emit("chat.message", inOpenRoom);
    await settle(() => thread().includes("line 121;"), "the new message");
    assert.deepEqual(daemon.chatReads(), [
      { missionId: "m-1", workerId: null, limit: 60, beforeId: null, afterId: "c-120" },
    ]);
    assert.ok(thread().includes("line 119;"), "what was there stays");
  });

  it("has one read under way at a time, and one more for all that came during it", async () => {
    daemon.forget();
    const open = daemon.hold("/v1/chat");
    say(1);
    await emit("chat.message", inOpenRoom);
    await settle(() => daemon.chatReads().length === 1, "the first read", 0);
    for (let i = 0; i < 4; i += 1) {
      say(1);
      await emit("chat.reply", inOpenRoom);
      await act(async () => {
        await sleep(200);
      });
    }
    assert.equal(daemon.chatReads().length, 1, "the read under way is waited for");
    open();
    await settle(() => thread().includes("line 126;"), "every message");
    // both ask from the last message held when the first of them was announced
    assert.deepEqual(daemon.chatReads().map((r) => r.afterId), ["c-121", "c-121"]);
  });

  it("reads a whole page only when more was said than one read of newer messages brings", async () => {
    daemon.forget();
    say(20);
    await emit("chat.message", inOpenRoom);
    await settle(() => thread().includes("line 146;"), "the newest message");
    assert.deepEqual(daemon.chatReads().map((r) => r.afterId), ["c-126"]);
    assert.ok(thread().includes("line 130;"), "nothing between is missing");
    daemon.forget();
    say(70);
    await emit("chat.message", inOpenRoom);
    await settle(() => thread().includes("line 216;"), "the newest message");
    assert.deepEqual(daemon.chatReads().map((r) => r.afterId), ["c-146", null]);
  });

  it("reads nothing for messages in other rooms, of this Captain or another", async () => {
    daemon.forget();
    await emit("chat.message", { ...inOpenRoom, worker_id: "w-1-1" });
    await emit("chat.reply", { ...inOpenRoom, worker_id: "w-1-1", actor_type: "worker", actor_id: "worker:w-1-1" });
    await emit("chat.message", { ...inOpenRoom, mission_id: "m-2" });
    await settle(() => true, "any read", 500);
    assert.deepEqual(daemon.chatReads(), []);
  });

  it("does read when the open room's own Captain writes to a crewmate, since its room gets a copy", async () => {
    daemon.forget();
    say(1);
    await emit("chat.message", {
      mission_id: "m-1",
      worker_id: "w-1-1",
      actor_type: "captain",
      actor_id: "captain:m-1",
    });
    await settle(() => thread().includes("line 217;"), "the copy");
    assert.equal(daemon.chatReads().length, 1);
  });

  it("updates the count of waiting questions when one is asked and when it is answered", async () => {
    const waiting = () =>
      host.querySelector('[data-mission-id="m-2"] .captain-status-text')?.textContent ?? "";
    const quiet = waiting();
    daemon.setInboxCounts({ "m-2": 2 });
    await emit("inbox.asked", { mission_id: "m-2" });
    await settle(() => waiting() !== quiet, "the question to show");
    daemon.setInboxCounts({});
    await emit("inbox.answered", { mission_id: "m-2" });
    await settle(() => waiting() === quiet, "the question to go");
  });

  it("shows a crewmate that is queued, needs a human or has been merged", async () => {
    for (const [type, state] of [
      ["worker.queued", "queued"],
      ["worker.needs_human", "needs_human"],
      ["worker.merged", "merged"],
    ] as const) {
      daemon.forget();
      daemon.setCrew("m-1", [{ ...crews.get("m-1")![0]!, state, updated_at: NOW_SECS + 1 }]);
      await emit(type, { mission_id: "m-1", worker_id: "w-1-1" });
      await settle(() => daemon.crewReads().length > 0, `the crew read after ${type}`, 60);
    }
  });

  it("listens for proposed skills, so the Skills page need not ask every 15 seconds", async () => {
    for (const type of ["created", "approved", "rejected", "superseded"]) {
      assert.ok(daemon.stream().listensFor(`skill.proposal.${type}`), type);
    }
  });
});
