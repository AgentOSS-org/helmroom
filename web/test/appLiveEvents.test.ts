import assert from "node:assert/strict";
import { after, before, describe, it } from "node:test";
import type { ChatMessage, Mission, Worker } from "../src/api/types";
import { installFakeDaemon } from "./helpers/fakeDaemon";
import { installFakeDom } from "./helpers/fakeDom";
import { makeMessage, makeMission, makeRunStatus, makeWorker } from "./helpers/fixtures";
import { openConsole } from "./helpers/openConsole";

// why: a daemon can put the message, the crewmate or the Captain an event is about into the event itself;
// this file runs the whole console against a stand-in daemon and checks that it then shows the change and reads nothing

const NOW_SECS = Math.floor(Date.now() / 1000);
const missions: Mission[] = [1, 2, 3].map((n) => makeMission(`m-${n}`, { sort_order: n }));
const crew = (missionId: string): readonly Worker[] =>
  [1, 2].map((n) =>
    makeWorker(`w-${missionId.slice(2)}-${n}`, missionId, { created_at: NOW_SECS - 100 + n, updated_at: NOW_SECS }),
  );
const crews = new Map(missions.map((m) => [m.id, crew(m.id)]));

const win = installFakeDom();
// the poll while agents work, kept here so the test can run it without waiting twenty seconds
const polls = new Set<() => void>();
const realInterval = win.setInterval;
win.setInterval = (fn, ms) => {
  if (ms !== 20_000) {
    return realInterval(fn, ms);
  }
  polls.add(fn);
  return fn;
};
const realClear = win.clearInterval;
win.clearInterval = (handle) => (typeof handle === "function" ? void polls.delete(handle as () => void) : realClear(handle));

const daemon = installFakeDaemon(missions, crews);
const chats = new Map<string, ChatMessage[]>();
let said = 0;
/** Adds a message to a room of the daemon. */
function say(missionId: string, workerId: string | null, body: string, over: Partial<ChatMessage> = {}): ChatMessage {
  said += 1;
  const room = `${missionId}:${workerId ?? "captain"}`;
  const message = makeMessage(`c-${said}`, missionId, {
    room_worker_id: workerId,
    body: `${body};`,
    created_at: NOW_SECS - 1000 + said,
    ...over,
  });
  chats.set(room, [...(chats.get(room) ?? []), message]);
  daemon.setChat(missionId, chats.get(room)!, workerId);
  return message;
}
for (const m of missions) {
  for (let i = 0; i < 5; i += 1) {
    say(m.id, null, `old ${m.id} ${i}`);
  }
}

describe("events that carry what they are about", () => {
  let app: Awaited<ReturnType<typeof openConsole>>;
  let seq = 100;

  /** The event the daemon sends about a message, with the message in it. */
  const about = (message: ChatMessage, rooms: readonly string[], over: Readonly<Record<string, unknown>> = {}) => ({
    seq: (seq += 1),
    mission_id: message.mission_id,
    worker_id: message.room_worker_id,
    actor_type: "captain",
    actor_id: `captain:${message.mission_id}`,
    rooms,
    message,
    ...over,
  });
  const emit = (type: string, payload: Readonly<Record<string, unknown>>) =>
    app.act(async () => daemon.stream().emit(type, payload));
  /** The reads the console made, without those that only follow a click. */
  const reads = () => daemon.calls.filter((c) => c.method === "GET").map((c) => c.path);

  before(async () => {
    app = await openConsole(win);
    await app.settle(() => app.thread().includes("old m-1 4;"), "the console to load");
    await app.act(async () => {
      daemon.stream().onopen?.();
      daemon.stream().emit("ready", { stream_id: "s-1" });
    });
    await app.settle(() => daemon.chatReads().some((r) => r.missionId === "m-3"), "the other rooms to be read ahead", 400);
  });
  after(() => app.close());

  it("asks for events in batches, and says which Captain is on screen as that changes", async () => {
    const url = new URL(daemon.stream().url, "http://127.0.0.1");
    assert.equal(url.searchParams.get("batch_ms"), "30");
    // the room can open before the stream or after it, so the address names the Captain or the first request does
    assert.equal(url.searchParams.get("focus_mission") ?? daemon.focuses().at(-1)?.mission_id, "m-1");
    daemon.forget();
    await app.openCaptain("m-2");
    await app.settle(() => app.title() === "Captain m-2", "the other room");
    await app.openCaptain("m-1");
    await app.settle(() => app.title() === "Captain m-1", "the first room");
    assert.deepEqual(daemon.focuses(), [
      { stream_id: "s-1", mission_id: "m-2" },
      { stream_id: "s-1", mission_id: "m-1" },
    ]);
  });

  it("shows a message in the open room, and reads nothing", async () => {
    daemon.forget();
    await emit("chat.reply", about(say("m-1", null, "straight in"), ["m-1:captain"]));
    assert.ok(app.thread().includes("straight in;"));
    await app.wait(400);
    assert.deepEqual(reads(), []);
  });

  it("puts a message into a room out of sight, which is up to date when it is opened", async () => {
    daemon.forget();
    await emit("chat.reply", about(say("m-2", null, "while you were away"), ["m-2:captain"]));
    await app.wait(300);
    assert.deepEqual(reads(), []);
    await app.openCaptain("m-2");
    assert.ok(app.thread().includes("while you were away;"), "it is there as the room appears");
    await app.settle(() => true, "the room", 300);
    await app.openCaptain("m-1");
    await app.settle(() => app.title() === "Captain m-1", "the first room");
  });

  it("puts a message to another agent into both rooms, under each room's own id", async () => {
    await app.openCrewmate("w-1-1");
    await app.settle(() => app.title() === "Crew w-1-1", "the crewmate's room", 400);
    await app.openCaptain("m-1");
    await app.settle(() => app.title() === "Captain m-1", "the Captain's room", 400);
    daemon.forget();
    const sent = say("m-1", "w-1-1", "do this next", { sender_role: "captain", sender_name: "Captain m-1" });
    const copy = say("m-1", null, "do this next", { sender_role: "captain", sender_name: "Captain m-1" });
    await emit("chat.message", about(sent, ["m-1:w-1-1", "m-1:captain"], { mirror_id: copy.id }));
    assert.ok(app.host.textContent.includes("do this next;"));
    await app.wait(300);
    assert.deepEqual(reads(), []);
    await app.openCrewmate("w-1-1");
    assert.ok(app.thread().includes("do this next;"));
    await app.settle(() => true, "the room", 300);
    await app.openCaptain("m-1");
    await app.settle(() => app.title() === "Captain m-1", "the Captain's room");
  });

  it("asks only for what is newer when an event leaves its message out", async () => {
    daemon.forget();
    const long = say("m-1", null, "far too long to send along");
    await emit("chat.reply", { ...about(long, ["m-1:captain"], { body_len: 90_000 }), message: undefined });
    await app.settle(() => app.thread().includes("far too long to send along;"), "the message");
    assert.deepEqual(
      daemon.chatReads().map((r) => [r.missionId, r.afterId !== null]),
      [["m-1", true]],
    );
  });

  it("applies a whole batch at once", async () => {
    daemon.forget();
    const events = Array.from({ length: 12 }, (_, i) => ({
      kind: "chat.reply",
      ...about(say("m-1", null, `batched ${i}`), ["m-1:captain"]),
    }));
    await emit("batch", { seq, events });
    for (let i = 0; i < 12; i += 1) {
      assert.ok(app.thread().includes(`batched ${i};`), `message ${i}`);
    }
    await app.wait(300);
    assert.deepEqual(reads(), []);
  });

  it("changes, adds and finishes crewmates, and reads nothing", async () => {
    daemon.forget();
    const row = crews.get("m-1")![0]!;
    const rowName = (id: string) => app.host.querySelector(`[data-row-id="${id}"] .crew-node-sub`)?.textContent ?? null;
    await emit("worker.profile_updated", { mission_id: "m-1", worker_id: row.id, worker: { ...row, title: "A new task" } });
    await app.settle(() => rowName(row.id) === "A new task", "the crewmate's row", 0);
    await emit("worker.spawned", {
      mission_id: "m-1",
      worker_id: "w-1-3",
      worker: makeWorker("w-1-3", "m-1", { created_at: NOW_SECS, updated_at: NOW_SECS, title: "Just started" }),
    });
    await app.settle(() => rowName("w-1-3") === "Just started", "the new crewmate", 0);
    await emit("worker.merged", {
      mission_id: "m-1",
      worker_id: row.id,
      worker: { ...row, state: "merged", updated_at: NOW_SECS + 1 },
    });
    await app.settle(() => rowName(row.id) === null, "the crewmate to finish");
    assert.equal(app.host.querySelector(".crew-past-count")?.textContent, "1");
    assert.deepEqual(reads(), []);
  });

  it("changes and adds Captains, and reads nothing", async () => {
    daemon.forget();
    const name = (id: string) => app.host.querySelector(`[data-mission-id="${id}"] .captain-name`)?.textContent ?? null;
    await emit("mission.updated", { mission_id: "m-2", mission: { ...missions[1]!, captain_name: "Renamed" } });
    await app.settle(() => name("m-2") === "Renamed", "the new name", 0);
    await emit("mission.created", { mission_id: "m-9", mission: makeMission("m-9", { sort_order: 9 }) });
    await app.settle(() => name("m-9") === "Captain m-9", "the new Captain");
    assert.deepEqual(reads(), []);
  });

  it("does read the crew when a crewmate is removed, since its row cannot say so", async () => {
    daemon.forget();
    daemon.setCrew("m-1", [crews.get("m-1")![1]!]);
    await emit("worker.destroyed", { mission_id: "m-1", worker_id: "w-1-3" });
    await app.settle(() => app.host.querySelector('[data-row-id="w-1-3"]') === null, "the row to go");
    assert.ok(reads().includes("/v1/workers"));
  });

  it("does not read again on a clock while events arrive, and does after a long silence", async () => {
    daemon.setRunStates({ captains: { "m-3": makeRunStatus() } });
    await emit("agent.state", { mission_id: "m-3", worker_id: null, run_status: makeRunStatus() });
    await app.settle(() => polls.size === 1, "a busy fleet");
    daemon.forget();
    const [poll] = polls;
    await app.act(async () => poll!());
    await app.wait(100);
    assert.deepEqual(reads(), [], "an event has just come");
    const realNow = Date.now;
    Date.now = () => realNow() + 46_000;
    try {
      await app.act(async () => poll!());
      await app.wait(200);
    } finally {
      Date.now = realNow;
    }
    assert.ok(reads().includes("/v1/missions"), "silence is no proof that nothing happened");
  });

  it("reads what is on screen again when the daemon says events were lost, once however often it says so", async () => {
    await app.wait(100);
    daemon.forget();
    say("m-1", null, "said in the gap");
    say("m-2", null, "also said in the gap");
    for (let i = 0; i < 5; i += 1) {
      await emit("resync", {});
    }
    await app.settle(() => app.thread().includes("said in the gap;"), "the lost message", 500);
    assert.equal(daemon.fleetCrewReads().length, 1);
    assert.deepEqual(daemon.chatReads().map((r) => r.missionId), ["m-1"], "a room out of sight waits until it is opened");
    daemon.forget();
    await app.openCaptain("m-2");
    await app.settle(() => app.thread().includes("also said in the gap;"), "the other room's lost message");
    await emit("resync", {});
    await app.wait(400);
    assert.equal(daemon.fleetCrewReads().length, 0, "a second gap this soon waits its turn");
  });
});
