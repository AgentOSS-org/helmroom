import assert from "node:assert/strict";
import { after, before, describe, it } from "node:test";
import type { Mission, Worker } from "../src/api/types";
import { installFakeDaemon } from "./helpers/fakeDaemon";
import { FakeEvent, installFakeDom } from "./helpers/fakeDom";
import { makeMessage, makeMission, makeWorker } from "./helpers/fixtures";
import { openConsole } from "./helpers/openConsole";
import { installRenderCounter } from "./helpers/renderCounter";

// why: a click on a Captain used to empty the chat, show "Loading conversation..." and build the whole room again;
// this file runs the whole console and checks that a room is read before the click and is still there after the next one

const NOW_SECS = Math.floor(Date.now() / 1000);
const CAPTAINS = 30;
const CREW = 90;
const missions: Mission[] = Array.from({ length: CAPTAINS }, (_, i) =>
  makeMission(`m-${i + 1}`, { sort_order: i + 1, updated_at: 1_800_000_000 - i }),
);
const crews = new Map<string, readonly Worker[]>(missions.map((m) => [m.id, []]));
crews.set(
  "m-1",
  Array.from({ length: CREW }, (_, i) =>
    makeWorker(`w-1-${i + 1}`, "m-1", {
      created_at: NOW_SECS - 1000 + i,
      updated_at: NOW_SECS,
      prompt: `The whole prompt of ${i + 1}.`,
    }),
  ),
);

const win = installFakeDom();
const renders = installRenderCounter();
const daemon = installFakeDaemon(missions, crews);
for (const m of missions) {
  daemon.setChat(
    m.id,
    Array.from({ length: 4 }, (_, i) =>
      makeMessage(`c-${m.id}-${i}`, m.id, { body: `${m.id} says ${i};`, created_at: NOW_SECS - 500 + i }),
    ),
  );
}
for (const n of [2, 3]) {
  daemon.setChat("m-1", [makeMessage(`c-w-${n}`, "m-1", { room_worker_id: `w-1-${n}`, body: `crew ${n};`, created_at: NOW_SECS - 100 })], `w-1-${n}`);
}

const { ChatRoom } = await import("../src/components/ChatRoom");
renders.watch("ChatRoom", ChatRoom);

describe("rooms that are ready before they are opened, and after they are left", () => {
  let app: Awaited<ReturnType<typeof openConsole>>;
  const panes = () => app.host.querySelectorAll(".chat-thread");
  const loading = () => (app.room()?.querySelector('[data-chat-loading-room="1"]') ?? null) !== null;
  const captain = (id: string) => app.host.querySelector(`[data-mission-id="${id}"]`)!;
  const crewmate = (id: string) => app.host.querySelector(`[data-row-id="${id}"]`)!;
  /** Which rooms were read, as `Captain/crewmate`. */
  const roomReads = () => daemon.chatReads().map((r) => `${r.missionId}/${r.workerId ?? ""}`);
  const pointer = (type: "pointerover" | "pointerdown", on: ReturnType<typeof captain>) =>
    app.act(async () => void on.dispatchEvent(new FakeEvent(type, {})));

  before(async () => {
    app = await openConsole(win);
    await app.settle(() => app.thread().includes("m-1 says 3;"), "the console to load", 0);
    await app.act(async () => {
      daemon.stream().onopen?.();
      daemon.stream().emit("ready", { stream_id: "s-1" });
    });
  });
  after(() => app.close());

  it("reads the 24 most recently active Captains once the console has settled, one at a time", async () => {
    await app.settle(() => daemon.chatReads().length >= 25, "the rooms to be read ahead", 500);
    assert.deepEqual(
      roomReads().slice(1),
      Array.from({ length: 24 }, (_, i) => `m-${i + 2}/`),
    );
    assert.deepEqual([...new Set(daemon.chatReads().map((r) => r.limit))], [30, 25], "fewer than for a room that is opened");
  });

  it("opens such a room with its messages there from the first moment", async () => {
    for (const n of [2, 3, 4]) {
      await app.openCaptain(`m-${n}`);
      assert.equal(app.title(), `Captain m-${n}`);
      assert.ok(!loading());
      assert.ok(app.thread().includes(`m-${n} says 3;`));
      await app.wait(200);
    }
  });

  it("reads a room while the pointer rests on its row, once however often it is asked for", async () => {
    daemon.forget();
    const answer = daemon.hold("/v1/chat");
    await pointer("pointerover", captain("m-28"));
    await app.wait(90);
    await pointer("pointerdown", captain("m-28"));
    await pointer("pointerdown", captain("m-28"));
    assert.deepEqual(roomReads(), ["m-28/"]);
    answer();
    await app.wait(50);
    await app.openCaptain("m-28");
    assert.ok(!loading() && app.thread().includes("m-28 says 3;"));
    await app.wait(200);
  });

  it("reads a room as its row is pressed, before the click that opens it", async () => {
    daemon.forget();
    await pointer("pointerdown", captain("m-29"));
    assert.deepEqual(roomReads(), ["m-29/"]);
    await app.wait(30);
    await app.openCaptain("m-29");
    assert.ok(!loading() && app.thread().includes("m-29 says 3;"));
    await app.wait(200);
  });

  it("does not read again a room it holds and has missed nothing of", async () => {
    daemon.forget();
    await pointer("pointerdown", captain("m-28"));
    await pointer("pointerover", captain("m-5"));
    await app.wait(100);
    assert.deepEqual(roomReads(), []);
  });

  it("keeps the last six rooms in the page, and shows only the open one", async () => {
    await app.openCaptain("m-2");
    await app.wait(150);
    const first = panes()[0]!;
    first.parentElement!.scrollTop = 0;
    for (const n of [3, 4, 5, 6, 7]) {
      await app.openCaptain(`m-${n}`);
      await app.wait(60);
    }
    assert.equal(panes().length, 6);
    assert.ok(app.thread().includes("m-7 says 3;"), "the open room is the one shown");
    await app.openCaptain("m-2");
    assert.equal(panes()[0], first, "coming back shows the same elements");
    await app.wait(150);
    for (const n of [8, 9, 10]) {
      await app.openCaptain(`m-${n}`);
      await app.wait(60);
      assert.equal(panes().length, 6);
    }
  });

  it("does not draw a room again to show it, when nothing in it has changed", async () => {
    for (const n of [2, 3, 2, 3]) {
      await app.openCaptain(`m-${n}`);
      await app.wait(300);
    }
    renders.reset();
    for (const n of [2, 3, 2]) {
      await app.openCaptain(`m-${n}`);
      await app.wait(300);
      assert.ok(app.thread().includes(`m-${n} says 3;`));
    }
    assert.equal(renders.count("ChatRoom"), 0);
  });

  it("draws only part of a crew of ninety, and still opens and marks the crewmate that is clicked", async () => {
    await app.openCaptain("m-1");
    await app.settle(() => app.title() === "Captain m-1", "the room");
    const rows = () => app.host.querySelectorAll(".windowed-rows .crew-tree-row");
    assert.equal(app.host.querySelector(".rail-tab-count")?.textContent, String(CREW));
    assert.ok(rows().length > 5 && rows().length < 40, `${rows().length} rows`);
    await app.openCrewmate("w-1-2");
    await app.settle(() => app.title() === "Crew w-1-2", "the crewmate's room");
    assert.equal(app.host.querySelectorAll(".windowed-rows .crew-tree-item-active").length, 1);
    assert.ok(crewmate("w-1-2").querySelector(".crew-tree-item-active"));
  });

  it("reads one crewmate's prompt when its room is opened, and not the whole crew's", async () => {
    await app.openCaptain("m-1");
    await app.wait(200);
    daemon.forget();
    await pointer("pointerdown", crewmate("w-1-3"));
    await app.wait(30);
    await app.openCrewmate("w-1-3");
    assert.ok(!loading() && app.thread().includes("crew 3;"));
    await app.settle(() => daemon.readsOf("/v1/workers/w-1-3") === 1, "the prompt");
    assert.deepEqual(daemon.crewReads(), []);
    assert.equal(daemon.readsOf("/v1/missions/m-1"), 0);
  });

  it("lets go of a prompt once its room is gone, and reads it again the next time", async () => {
    for (const n of [2, 3, 4, 5, 6, 7]) {
      await app.openCaptain(`m-${n}`);
      await app.wait(60);
    }
    await app.wait(1_200);
    daemon.forget();
    await app.openCaptain("m-1");
    await app.wait(200);
    await app.openCrewmate("w-1-3");
    await app.settle(() => daemon.readsOf("/v1/workers/w-1-3") === 1, "the prompt");
    await app.openCaptain("m-1");
    await app.wait(100);
    await app.openCrewmate("w-1-3");
    await app.wait(300);
    assert.equal(daemon.readsOf("/v1/workers/w-1-3"), 1, "but not while the room is only out of sight");
  });
});
