import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { SharedFileMeta } from "../src/api/types";
import { EMPTY_CAPTAIN_VIEW, createCaptainViews } from "../src/lib/captainViews";

const files = (): SharedFileMeta[] => [
  { path: "notes.md", size_bytes: 12, updated_by: "agent", updated_at: 1_800_000_000, read_by: [] },
];

describe("what is kept of each Captain", () => {
  it("is empty until something is read, and is there again on the way back", () => {
    const views = createCaptainViews();
    assert.equal(views.get("m-1"), EMPTY_CAPTAIN_VIEW);
    assert.equal(views.get(null), EMPTY_CAPTAIN_VIEW);
    views.update("m-1", { sharedDir: "/data/m-1", files: files() });
    views.update("m-2", { sharedDir: "/data/m-2" });
    assert.equal(views.get("m-1").sharedDir, "/data/m-1");
    assert.equal(views.get("m-1").files.length, 1);
    assert.equal(views.get("m-2").files.length, 0);
  });

  it("stays the same object, and tells nobody, when a read brings the same again", () => {
    const views = createCaptainViews();
    let told = 0;
    views.subscribe("m-1", () => (told += 1));
    views.update("m-1", { files: files(), folders: ["docs"] });
    const held = views.get("m-1");
    assert.equal(told, 1);
    views.update("m-1", { files: files(), folders: ["docs"] });
    assert.equal(views.get("m-1"), held);
    assert.equal(told, 1);
    views.update("m-1", { folders: ["docs", "src"] });
    assert.equal(told, 2);
    assert.equal(views.get("m-1").files, held.files, "what did not change keeps its object");
  });

  it("tells only those who show that Captain", () => {
    const views = createCaptainViews();
    const told: string[] = [];
    views.subscribe("m-1", () => told.push("m-1"));
    const stop = views.subscribe("m-2", () => told.push("m-2"));
    views.update("m-2", { sharedDir: "/a" });
    stop();
    views.update("m-2", { sharedDir: "/b" });
    assert.deepEqual(told, ["m-2"]);
  });

  it("lets the Captain used longest ago go, but never one on screen", () => {
    const views = createCaptainViews(2);
    views.subscribe("m-1", () => {});
    for (const id of ["m-1", "m-2", "m-3", "m-4"]) {
      views.update(id, { sharedDir: `/data/${id}` });
      views.markRead(id, "detail");
    }
    assert.deepEqual(
      ["m-1", "m-2", "m-3", "m-4"].filter((id) => views.get(id) !== EMPTY_CAPTAIN_VIEW),
      ["m-1", "m-4"],
    );
    assert.equal(views.isFresh("m-2", "detail"), false, "what was let go must be read again");
  });
});

describe("the shared folder of a Captain", () => {
  it("is known for every Captain once it is known for one", () => {
    const views = createCaptainViews();
    const told: string[] = [];
    views.subscribe("m-2", () => told.push("m-2"));
    assert.equal(views.sharedDirOf("m-2"), "");
    views.update("m-1", { sharedDir: "/home/dub/shared/m-1" });
    assert.equal(views.sharedDirOf("m-2"), "/home/dub/shared/m-2");
    assert.equal(views.sharedDirOf(null), "");
    assert.deepEqual(told, ["m-2"], "whoever shows another Captain hears of it");
    views.update("m-2", { sharedDir: "/home/dub/shared/m-2", files: files() });
    views.update("m-3", { sharedDir: "/home/dub/shared/m-3" });
    assert.deepEqual(told, ["m-2", "m-2"]);
    assert.equal(views.sharedDirOf("m-2"), "/home/dub/shared/m-2");
  });

  it("is only guessed from a folder that is named after its Captain", () => {
    const views = createCaptainViews();
    views.update("m-1", { sharedDir: "C:\\helmroom\\shared\\m-1" });
    assert.equal(views.sharedDirOf("m-2"), "C:\\helmroom\\shared\\m-2");
    const odd = createCaptainViews();
    odd.update("m-1", { sharedDir: "/data/elsewhere" });
    assert.equal(odd.sharedDirOf("m-1"), "/data/elsewhere");
    assert.equal(odd.sharedDirOf("m-2"), "");
    odd.update("m-1", { sharedDir: "m-1" });
    assert.equal(odd.sharedDirOf("m-2"), "");
  });
});

describe("which reads can be left out", () => {
  it("are those that answered and that nothing has made stale since", () => {
    const views = createCaptainViews();
    assert.equal(views.isFresh("m-1", "progress"), false);
    views.markRead("m-1", "progress");
    views.markRead("m-1", "roleRouting");
    assert.equal(views.isFresh("m-1", "progress"), true);
    assert.equal(views.isFresh("m-1", "detail"), false);
    assert.equal(views.isFresh("m-2", "progress"), false);
    views.markStale("m-1", "progress");
    assert.equal(views.isFresh("m-1", "progress"), false);
    assert.equal(views.isFresh("m-1", "roleRouting"), true);
    views.markStale(null);
    assert.equal(views.isFresh("m-1", "roleRouting"), false);
  });

  it("and only for five minutes, in case the event that changes one went missing", () => {
    let nowMs = 0;
    const views = createCaptainViews(40, () => nowMs);
    views.markRead("m-1", "detail");
    nowMs = 5 * 60_000 - 1;
    assert.equal(views.isFresh("m-1", "detail"), true);
    nowMs += 1;
    assert.equal(views.isFresh("m-1", "detail"), false);
  });

  it("are named apart, so that a change of the shared files makes nothing else stale", () => {
    const views = createCaptainViews();
    for (const id of ["m-1", "m-2"]) {
      views.markRead(id, "workspace");
      views.markRead(id, "detail");
    }
    views.markStale("m-1", "workspace");
    assert.deepEqual(
      ["m-1", "m-2"].map((id) => [views.isFresh(id, "workspace"), views.isFresh(id, "detail")]),
      [[false, true], [true, true]],
    );
    views.markStale(null, "workspace");
    assert.ok(!views.isFresh("m-2", "workspace") && views.isFresh("m-2", "detail"));
    views.markStale(null);
    assert.ok(!views.isFresh("m-2", "detail"));
  });

  it("do not include one that something made stale while it was under way", () => {
    const views = createCaptainViews();
    const first = views.startRead("m-1", "workspace", true);
    views.markStale("m-1", "workspace");
    first.answered();
    assert.equal(views.isFresh("m-1", "workspace"), false, "its answer may be older than the change");
    const again = views.startRead("m-1", "workspace", true);
    views.markStale("m-2", "workspace");
    views.markStale("m-1", "progress");
    again.answered();
    assert.equal(views.isFresh("m-1", "workspace"), true);
    const across = views.startRead("m-1", "workspace", true);
    views.markStale(null);
    across.answered();
    assert.equal(views.isFresh("m-1", "workspace"), false);
    const blind = views.startRead("m-1", "workspace", false);
    blind.answered();
    assert.equal(views.isFresh("m-1", "workspace"), false, "nothing would tell of a change after it");
  });

  it("include one that is under way, so nobody asks for the same thing twice", () => {
    const views = createCaptainViews();
    assert.equal(views.isMissing("m-1", "detail"), true);
    const read = views.startRead("m-1", "detail", true);
    assert.equal(views.isMissing("m-1", "detail"), false);
    assert.equal(views.isMissing("m-1", "progress"), true);
    assert.equal(views.isMissing("m-2", "detail"), true);
    views.markStale("m-1", "detail");
    assert.equal(views.isMissing("m-1", "detail"), true, "its answer may come from before the change");
    const next = views.startRead("m-1", "detail", true);
    read.answered();
    read.ended();
    assert.equal(views.isMissing("m-1", "detail"), false, "the later one is still on its way");
    next.ended();
    assert.equal(views.isMissing("m-1", "detail"), true, "it failed");
    const last = views.startRead("m-1", "detail", true);
    last.answered();
    last.ended();
    assert.deepEqual([views.isMissing("m-1", "detail"), views.isFresh("m-1", "detail")], [false, true]);
    views.startRead("m-2", "detail", false);
    assert.equal(views.isMissing("m-2", "detail"), true);
  });
});
