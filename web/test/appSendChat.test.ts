import assert from "node:assert/strict";
import { after, before, describe, it } from "node:test";
import type { Mission, Worker } from "../src/api/types";
import { installFakeDaemon } from "./helpers/fakeDaemon";
import { installFakeDom, pressEnter, typeText, type FakeTextControl } from "./helpers/fakeDom";
import { makeMessage, makeMission, makeWorker } from "./helpers/fixtures";
import { openConsole } from "./helpers/openConsole";

// why: a sent message used to appear only after the daemon had answered and the room had been read again;
// this file runs the whole console and checks that it is there at once, once, and gone again if it was not taken

const NOW_SECS = Math.floor(Date.now() / 1000);
const missions: Mission[] = [makeMission("m-1", { sort_order: 1 }), makeMission("m-2", { sort_order: 2 })];
const crews = new Map<string, readonly Worker[]>([
  ["m-1", [makeWorker("w-1-1", "m-1", { created_at: NOW_SECS, updated_at: NOW_SECS })]],
  ["m-2", []],
]);

const win = installFakeDom();
const daemon = installFakeDaemon(missions, crews);
const { setRoomDraft } = await import("../src/lib/chatComposerStore");
for (const m of missions) {
  daemon.setChat(m.id, [makeMessage(`c-${m.id}`, m.id, { body: `old ${m.id};`, created_at: NOW_SECS - 500 })]);
}

describe("sending a message", () => {
  let app: Awaited<ReturnType<typeof openConsole>>;
  const emit = (type: string, payload: Readonly<Record<string, unknown>>) =>
    app.act(async () => daemon.stream().emit(type, payload));
  const box = () => app.host.querySelector(".chat-pane .composer-input") as unknown as FakeTextControl;
  const send = async (text: string) => {
    await app.act(async () => typeText(box(), text));
    await app.act(async () => void pressEnter(box()));
  };
  /** The rows of the open room that say `text`. */
  const rows = (text: string) =>
    app.host
      .querySelector(".chat-thread")!
      .querySelectorAll(".msg-row")
      .filter((r) => r.textContent.includes(text));
  const reads = () => daemon.calls.filter((c) => c.method === "GET").map((c) => c.path);
  /** The daemon's event about a message sent from this console. */
  const echo = (id: string, body: string, missionId = "m-1") => ({
    mission_id: missionId,
    worker_id: null,
    actor_type: "operator",
    actor_id: "u-1",
    summary: `You -> Captain ${missionId}: ${body}`,
    rooms: [`${missionId}:captain`],
    message: makeMessage(id, missionId, { body, created_at: Math.floor(Date.now() / 1000) }),
  });

  before(async () => {
    app = await openConsole(win);
    await app.settle(() => app.thread().includes("old m-1;"), "the console to load");
    await app.act(async () => {
      daemon.stream().onopen?.();
      daemon.stream().emit("ready", { stream_id: "s-1" });
    });
    await app.settle(() => daemon.chatReads().some((r) => r.missionId === "m-2"), "the other room to be read ahead", 400);
  });
  after(() => app.close());

  it("shows it at once, before the daemon has it, and empties the box", async () => {
    daemon.forget();
    const answer = daemon.hold("/v1/chat", "POST");
    await send("first one");
    assert.equal(rows("first one").length, 1);
    assert.equal(rows("first one")[0]!.getAttribute("data-sending"), "true");
    assert.equal(box().value, "");
    const row = rows("first one")[0];
    answer();
    await app.settle(() => row!.getAttribute("data-sending") === null, "the answer");
    assert.deepEqual(rows("first one"), [row], "the same row, not a second one");
    assert.deepEqual(reads(), [], "and nothing is read for it");
  });

  it("shows it once when the event about it comes after the answer", async () => {
    daemon.forget();
    await send("answer first");
    await app.settle(() => rows("answer first")[0]?.getAttribute("data-sending") === null, "the answer", 50);
    const row = rows("answer first")[0];
    await emit("chat.message", echo("sent-2", "answer first"));
    await app.wait(300);
    assert.deepEqual(rows("answer first"), [row]);
    assert.deepEqual(reads(), []);
  });

  it("shows it once when the event about it comes before the answer", async () => {
    daemon.forget();
    const answer = daemon.hold("/v1/chat", "POST");
    await send("event first");
    const row = rows("event first")[0];
    await emit("chat.message", echo("sent-3", "event first"));
    assert.deepEqual(rows("event first"), [row]);
    assert.equal(row!.getAttribute("data-sending"), null, "the event is as good as the answer");
    answer();
    await app.wait(300);
    assert.deepEqual(rows("event first"), [row]);
    assert.deepEqual(reads(), []);
  });

  it("reads nothing for an event about it that does not carry the message", async () => {
    daemon.forget();
    await send("bare event");
    const { rooms: _rooms, message: _message, ...bare } = echo("sent-4", "bare event");
    await emit("chat.message", bare);
    await app.wait(400);
    assert.equal(rows("bare event").length, 1);
    assert.deepEqual(daemon.chatReads(), []);
  });

  it("keeps two equal messages apart", async () => {
    await send("twice");
    await send("twice");
    await app.settle(() => rows("twice").every((r) => r.getAttribute("data-sending") === null), "both answers");
    assert.equal(rows("twice").length, 2);
  });

  it("takes it back when it was not sent, with the text in the box again and the reason above it", async () => {
    daemon.failSends("The disk is full");
    const answer = daemon.hold("/v1/chat", "POST");
    await send("will not make it");
    assert.equal(rows("will not make it").length, 1);
    answer();
    await app.settle(() => rows("will not make it").length === 0, "the message to go");
    assert.equal(box().value, "will not make it");
    assert.ok(app.host.querySelector(".chat-pane")!.textContent.includes("The disk is full"));
    daemon.failSends(null);
    await app.act(async () => setRoomDraft("m-1:captain", ""));
  });

  it("says so in the room the reader is in by then, and has the text waiting in the other", async () => {
    daemon.failSends("The disk is full");
    const answer = daemon.hold("/v1/chat", "POST");
    await send("left behind");
    await app.openCaptain("m-2");
    await app.settle(() => app.title() === "Captain m-2", "the other room");
    assert.equal(rows("left behind").length, 0);
    answer();
    await app.settle(() => app.host.querySelector('[data-workspace-notice="error"]') !== null, "the notice");
    const notice = app.host.querySelector('[data-workspace-notice="error"]')!.textContent;
    assert.ok(notice.includes("Your message to Captain m-1 was not sent.") && notice.includes("The disk is full"), notice);
    assert.equal(box().value, "");
    daemon.failSends(null);
    await app.openCaptain("m-1");
    await app.settle(() => app.title() === "Captain m-1", "the first room");
    assert.equal(box().value, "left behind");
    assert.equal(rows("left behind").length, 0);
    await app.act(async () => setRoomDraft("m-1:captain", ""));
  });

  it("puts one sent in a room that was left into that room only", async () => {
    const answer = daemon.hold("/v1/chat", "POST");
    await send("on its way");
    await app.openCaptain("m-2");
    await app.settle(() => app.title() === "Captain m-2", "the other room");
    answer();
    await app.wait(200);
    assert.equal(rows("on its way").length, 0);
    await app.openCaptain("m-1");
    await app.settle(() => app.title() === "Captain m-1", "the first room");
    assert.equal(rows("on its way").length, 1);
    assert.equal(rows("on its way")[0]!.getAttribute("data-sending"), null);
  });
});
