import assert from "node:assert/strict";
import { after, before, describe, it } from "node:test";
import type { ChatMessage, Mission, Worker } from "../src/api/types";
import { installFakeDaemon } from "./helpers/fakeDaemon";
import { installFakeDom, pressEnter, typeText, type FakeTextControl } from "./helpers/fakeDom";
import { makeMessage, makeMission, makeWorker } from "./helpers/fixtures";
import { openConsole } from "./helpers/openConsole";

// why: the console also talks to daemons that put nothing in their events, ignore `after_id`, and have neither the
// read of one crewmate nor the request that names the open Captain; it must show the same things there, without errors

const NOW_SECS = Math.floor(Date.now() / 1000);
const missions: Mission[] = [makeMission("m-1", { sort_order: 1 }), makeMission("m-2", { sort_order: 2 })];
const crews = new Map<string, readonly Worker[]>([
  ["m-1", [1, 2].map((n) => makeWorker(`w-1-${n}`, "m-1", { created_at: NOW_SECS + n, updated_at: NOW_SECS, prompt: `Prompt ${n}` }))],
  ["m-2", []],
]);

const win = installFakeDom();
const daemon = installFakeDaemon(missions, crews);
daemon.setKnowsLiveReads(false);
const said: ChatMessage[] = [];
function say(body: string): void {
  said.push(makeMessage(`c-${said.length + 1}`, "m-1", { body: `${body};`, created_at: NOW_SECS - 1000 + said.length }));
  daemon.setChat("m-1", [...said]);
}
for (let i = 0; i < 90; i += 1) {
  say(`old ${i}`);
}

describe("the console with an older daemon", () => {
  let app: Awaited<ReturnType<typeof openConsole>>;
  const errors: unknown[][] = [];
  const realError = console.error;
  const emit = (type: string, payload: Readonly<Record<string, unknown>>) =>
    app.act(async () => daemon.stream().emit(type, payload));

  before(async () => {
    console.error = (...args: unknown[]) => void errors.push(args);
    app = await openConsole(win);
    await app.settle(() => app.thread().includes("old 89;"), "the console to load");
    await app.act(async () => daemon.stream().onopen?.());
    await app.settle(() => daemon.chatReads().some((r) => r.missionId === "m-2"), "the other room to be read ahead", 400);
  });
  after(async () => {
    await app.close();
    console.error = realError;
  });

  it("reads what is new when something is said, and never loses its place", async () => {
    for (const body of ["one", "two", "three"]) {
      say(body);
      await emit("chat.reply", { mission_id: "m-1", worker_id: null, actor_type: "captain", actor_id: "captain:m-1" });
      await app.settle(() => app.thread().includes(`${body};`), body, 50);
    }
    assert.ok(app.thread().includes("old 85;"));
    assert.equal(app.host.querySelector(".chat-thread")!.querySelectorAll(".msg-row").filter((r) => r.textContent.includes("two;")).length, 1);
  });

  it("does not ask for newer messages by name again once the daemon has shown it cannot", async () => {
    daemon.forget();
    say("four");
    await emit("chat.reply", { mission_id: "m-1", worker_id: null, actor_type: "captain", actor_id: "captain:m-1" });
    await app.settle(() => app.thread().includes("four;"), "the message");
    assert.deepEqual(daemon.chatReads().map((r) => [r.limit, r.afterId]), [[8, null]]);
  });

  it("asks once which Captain is on screen, and leaves it when the daemon does not know the request", async () => {
    await emit("ready", { stream_id: "s-1" });
    await app.openCaptain("m-2");
    await app.settle(() => app.title() === "Captain m-2", "the other room");
    await app.openCaptain("m-1");
    await app.settle(() => app.title() === "Captain m-1", "the first room");
    assert.equal(daemon.focuses().length, 1);
  });

  it("reads the crew for a prompt when the daemon has no read of one crewmate, and asks for that only once", async () => {
    daemon.forget();
    await app.openCrewmate("w-1-1");
    await app.settle(() => daemon.crewReads().length === 1, "the prompt");
    assert.equal(daemon.readsOf("/v1/workers/w-1-1"), 1);
    await app.openCrewmate("w-1-2");
    await app.wait(300);
    assert.equal(daemon.readsOf("/v1/workers/w-1-2"), 0);
    await app.openCaptain("m-1");
    await app.settle(() => app.title() === "Captain m-1", "the first room");
  });

  it("shows a sent message at once, and once", async () => {
    const box = () => app.host.querySelector(".chat-pane .composer-input") as unknown as FakeTextControl;
    await app.act(async () => typeText(box(), "sent to an old one"));
    await app.act(async () => void pressEnter(box()));
    const rows = () => app.host.querySelector(".chat-thread")!.querySelectorAll(".msg-row").filter((r) => r.textContent.includes("sent to an old one"));
    assert.equal(rows().length, 1);
    await emit("chat.message", {
      mission_id: "m-1",
      worker_id: null,
      actor_type: "operator",
      actor_id: "u-1",
      summary: "You -> Captain m-1: sent to an old one",
    });
    await app.wait(400);
    assert.equal(rows().length, 1);
  });

  it("writes no errors", () => {
    assert.deepEqual(errors, []);
  });
});
