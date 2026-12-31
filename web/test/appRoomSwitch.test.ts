import assert from "node:assert/strict";
import { after, before, describe, it } from "node:test";
import type { ChatMessage, Mission, Worker } from "../src/api/types";
import { installFakeDaemon } from "./helpers/fakeDaemon";
import { installFakeDom, type FakeElement } from "./helpers/fakeDom";
import { makeMessage, makeMission, makeWorker } from "./helpers/fixtures";
import { installRenderCounter } from "./helpers/renderCounter";

// why: opening a room used to draw it several times, to read the whole Captain again and to list its folder; this
// file runs the whole console against a stand-in daemon and counts, for each click, how often the room is drawn and
// what is read. While live events arrive, a room that is held and has missed nothing is opened with no read at all

const NOW_SECS = Math.floor(Date.now() / 1000);
const missions: Mission[] = [makeMission("m-1"), makeMission("m-2")];
const crews = new Map<string, readonly Worker[]>(
  missions.map((m) => [
    m.id,
    [1, 2].map((i) =>
      makeWorker(`w-${m.id.slice(2)}-${i}`, m.id, { updated_at: NOW_SECS, created_at: NOW_SECS - 100 + i }),
    ),
  ]),
);

function talk(room: string, missionId: string, workerId: string | null, count: number): ChatMessage[] {
  return Array.from({ length: count }, (_, i) =>
    makeMessage(`${room}-${i + 1}`, missionId, {
      room_worker_id: workerId,
      body: `${room} says ${i + 1}`,
      created_at: NOW_SECS - 1000 + i,
    }),
  );
}

const win = installFakeDom();
const daemon = installFakeDaemon(missions, crews);
daemon.setChat("m-1", talk("one", "m-1", null, 90));
daemon.setChat("m-2", talk("two", "m-2", null, 12));
daemon.setChat("m-1", talk("crew-a", "m-1", "w-1-1", 6), "w-1-1");
daemon.setChat("m-1", talk("crew-b", "m-1", "w-1-2", 6), "w-1-2");
for (const m of missions) {
  daemon.setWorkspace(m.id, { files: { [`notes/${m.id}.md`]: "# notes" } });
}
const draws = installRenderCounter();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { App } = await import("../src/App");
const { ChatRoom } = await import("../src/components/ChatRoom");
draws.watch("room", ChatRoom);

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function settle(done: () => boolean, what: string, lingerMs = 120): Promise<void> {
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

describe("opening a room", () => {
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);

  const title = () => host.querySelector('.room-pane[data-place="here"] .chat-title')?.textContent ?? "";
  const thread = () => host.querySelector('.room-pane[data-place="here"] .chat-thread')?.textContent ?? "";
  const loading = () => host.querySelector('.room-pane[data-place="here"] [data-chat-loading-room="1"]') !== null;
  const captain = (id: string): FakeElement =>
    host.querySelector(`.captain-row-wrap[data-mission-id="${id}"] .captain-row`)!;
  const crew = (id: string): FakeElement =>
    host
      .querySelectorAll(".crew-tree-row")
      .find((row) => row.querySelector(".crew-node-name")?.textContent === `Crew ${id}`)!
      .querySelector(".crew-node-btn")!;
  /** What the console asked for since the last `forget`, as short paths. */
  const reads = () =>
    daemon.calls.filter((c) => c.method === "GET").map((c) => c.path.replace("/v1/", ""));

  /** Clicks and says what is on the page before any answer has come. */
  function click(el: FakeElement) {
    daemon.forget();
    draws.reset();
    act(() => {
      el.click();
    });
    return { title: title(), text: thread(), loading: loading(), draws: draws.count("room") };
  }

  before(async () => {
    await act(async () => {
      root.render(createElement(App));
    });
    await settle(() => thread().includes("one says 90"), "the console to load");
    await act(async () => {
      daemon.stream().onopen?.();
    });
    await settle(() => true, "the reads after the stream opened", 300);
    // each room once, so that later visits find it held
    for (const el of [() => captain("m-2"), () => captain("m-1"), () => crew("w-1-1"), () => crew("w-1-2")]) {
      const was = title();
      await act(async () => {
        el().click();
      });
      await settle(() => title() !== was && !loading(), "the room to load");
    }
    await act(async () => {
      captain("m-1").click();
    });
    await settle(() => title() === "Captain m-1" && !loading(), "the first Captain");
  });

  after(async () => {
    await act(async () => {
      root.unmount();
    });
  });

  it("shows another Captain's room whole, without drawing it again or reading anything", async () => {
    const shown = click(captain("m-2"));
    assert.equal(shown.title, "Captain m-2");
    assert.ok(shown.text.includes("two says 12"), "its messages are there in the same draw");
    assert.ok(!shown.text.includes("one says"), "and none of the last room's");
    assert.equal(shown.loading, false);
    await settle(() => true, "any late draw", 500);
    assert.equal(draws.count("room"), 0, "the room was kept as it was drawn when it was left");
    assert.deepEqual(reads(), []);
  });

  it("asks for nothing when a Captain it knows is opened", async () => {
    click(captain("m-1"));
    await settle(() => true, "any read", 500);
    assert.deepEqual(reads(), []);
  });

  it("asks for nothing when a crewmate it knows is opened", async () => {
    for (const [id, said] of [
      ["w-1-1", "crew-a says 6"],
      ["w-1-2", "crew-b says 6"],
    ] as const) {
      const shown = click(crew(id));
      assert.equal(shown.title, `Crew ${id}`);
      assert.ok(shown.text.includes(said));
      await settle(() => true, "any read", 300);
      assert.deepEqual(reads(), []);
      assert.equal(draws.count("room"), 0);
    }
  });

  it("asks only for what is newer once it has heard that a room out of sight has news", async () => {
    daemon.setChat("m-2", talk("two", "m-2", null, 13));
    await act(async () => {
      daemon.stream().emit("chat.message", { mission_id: "m-2", worker_id: null, rooms: ["m-2:captain"] });
      await sleep(100);
    });
    click(captain("m-2"));
    await settle(() => daemon.chatReads().length > 0, "the read of the room");
    assert.deepEqual(reads(), ["chat"]);
    assert.equal(daemon.chatReads()[0]!.afterId, "two-12");
    assert.ok(thread().includes("two says 13"));
    click(captain("m-1"));
    await settle(() => true, "any read", 300);
    assert.deepEqual(reads(), []);
  });

  it("lists the folder again only once an event says it changed, and only while its Captain is open", async () => {
    const listings = (id: string) => daemon.readsOf(`/v1/missions/${id}/workspace`);
    daemon.forget();
    await act(async () => {
      daemon.stream().emit("workspace.updated", { mission_id: "m-2", summary: "notes/m-2.md" });
      await sleep(100);
    });
    await settle(() => true, "any listing", 1_400);
    assert.equal(listings("m-2"), 0, "nobody looks at it");
    click(captain("m-2"));
    await settle(() => listings("m-2") > 0, "the listing");
    assert.deepEqual(reads(), ["missions/m-2/workspace"]);
    click(captain("m-1"));
    await settle(() => true, "any read", 300);
    click(captain("m-2"));
    await settle(() => true, "any read", 300);
    assert.deepEqual(reads(), []);
  });

  it("lists the open Captain's folder when an event says it changed", async () => {
    await act(async () => {
      captain("m-1").click();
    });
    daemon.forget();
    await act(async () => {
      daemon.stream().emit("workspace.updated", { mission_id: "m-1", summary: "notes/m-1.md" });
    });
    await settle(() => daemon.readsOf("/v1/missions/m-1/workspace") > 0, "the listing");
    assert.equal(daemon.readsOf("/v1/missions/m-1/workspace"), 1);
  });

  it("does not ask an older daemon again for what it has said it does not have", async () => {
    // this daemon answers 404 to the progress and role-routing reads
    click(captain("m-2"));
    await settle(() => true, "any read", 300);
    click(captain("m-1"));
    await settle(() => true, "any read", 300);
    assert.equal(reads().some((path) => /progress|role-routing/.test(path)), false);
  });

  it("asks for them again once an event says they changed, and shows the answer at the next visit", async () => {
    daemon.setHillclimb("m-2", null, { roles: [], approved_free_models: [] });
    await act(async () => {
      daemon.stream().emit("progress.updated", { mission_id: "m-2" });
      await sleep(200);
    });
    click(captain("m-2"));
    await settle(() => daemon.readsOf("/v1/missions/m-2/progress") > 0, "the read of the benchmarks");
    assert.equal(daemon.readsOf("/v1/missions/m-2/progress"), 1);
    assert.equal(daemon.readsOf("/v1/missions/m-2/role-routing"), 1);
    click(captain("m-1"));
    await settle(() => true, "any read", 300);
    click(captain("m-2"));
    await settle(() => true, "any read", 300);
    assert.equal(daemon.readsOf("/v1/missions/m-2/progress"), 0);
  });

  it("says that a room is loading only when nothing of it is held", async () => {
    daemon.setCrew("m-2", [...crews.get("m-2")!]);
    daemon.setChat("m-2", talk("crew-c", "m-2", "w-2-1", 3), "w-2-1");
    const open = daemon.hold("/v1/chat");
    const shown = click(crew("w-2-1"));
    assert.equal(shown.loading, true);
    assert.equal(shown.draws, 1);
    open();
    await settle(() => thread().includes("crew-c says 3"), "the messages");
    assert.equal(loading(), false);
    assert.equal(draws.count("room"), 2, "once to open, once with its messages");
  });
});
