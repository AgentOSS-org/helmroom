import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  buildCrewBreadcrumbs,
  collectCrewDescendants,
  countOpenCrew,
  deriveCaptainRefs,
  deriveCrewRefs,
  type CaptainRef,
  type CrewRef,
} from "../src/lib/roomDirectory";
import { USAGE, makeMission, makeWorker } from "./helpers/fixtures";

const NO_CAPTAINS: readonly CaptainRef[] = [];
const NO_CREW: readonly CrewRef[] = [];

describe("the Captains a room can name", () => {
  it("lists each Captain by id, name, and portrait only", () => {
    const refs = deriveCaptainRefs(NO_CAPTAINS, [makeMission("m-1", { captain_name: "Ada", captain_avatar: "owl" })]);
    assert.deepEqual(refs, [{ id: "m-1", captain_name: "Ada", captain_avatar: "owl" }]);
  });

  it("returns the same list while only token counts, titles, and timestamps change", () => {
    const missions = [makeMission("m-1"), makeMission("m-2")];
    const refs = deriveCaptainRefs(NO_CAPTAINS, missions);
    const ticking = missions.map((m) => ({
      ...m,
      title: "A new title",
      updated_at: m.updated_at + 60,
      usage: { ...USAGE, output_tokens: 5_000 },
    }));
    assert.equal(deriveCaptainRefs(refs, ticking), refs);
  });

  it("keeps the unchanged entries when one Captain is renamed, added, or removed", () => {
    const missions = [makeMission("m-1"), makeMission("m-2")];
    const refs = deriveCaptainRefs(NO_CAPTAINS, missions);
    const renamed = deriveCaptainRefs(refs, [missions[0]!, { ...missions[1]!, captain_name: "Grace" }]);
    assert.notEqual(renamed, refs);
    assert.equal(renamed[0], refs[0]);
    assert.equal(renamed[1]!.captain_name, "Grace");
    const added = deriveCaptainRefs(refs, [...missions, makeMission("m-3")]);
    assert.equal(added.length, 3);
    assert.equal(added[0], refs[0]);
    assert.equal(added[1], refs[1]);
    const removed = deriveCaptainRefs(refs, [missions[0]!]);
    assert.deepEqual(removed, [refs[0]]);
  });
});

describe("the crew a room can name", () => {
  it("returns the same list while a crewmate's tokens, summary, and timestamps tick", () => {
    const crew = [makeWorker("w-1", "m-1"), makeWorker("w-2", "m-1", { parent_worker_id: "w-1", depth: 2 })];
    const refs = deriveCrewRefs(NO_CREW, crew);
    assert.deepEqual(refs[1], {
      id: "w-2",
      mission_id: "m-1",
      parent_worker_id: "w-1",
      name: "Crew w-2",
      avatar: "",
      state: "running",
    });
    const ticking = crew.map((w) => ({
      ...w,
      last_summary: "Reading the next file",
      updated_at: w.updated_at + 5,
      usage: { ...USAGE, input_tokens: 9_000 },
      cache_touched_at: 1_800_000_100,
    }));
    assert.equal(deriveCrewRefs(refs, ticking), refs);
  });

  it("changes when a crewmate's state, name, portrait, or parent changes, and keeps the rest", () => {
    const crew = [makeWorker("w-1", "m-1"), makeWorker("w-2", "m-1")];
    const refs = deriveCrewRefs(NO_CREW, crew);
    for (const change of [{ state: "ready_for_review" as const }, { name: "Renamed" }, { avatar: "fox" }, { parent_worker_id: "w-1" }]) {
      const next = deriveCrewRefs(refs, [crew[0]!, { ...crew[1]!, ...change }]);
      assert.notEqual(next, refs);
      assert.equal(next[0], refs[0]);
      assert.notEqual(next[1], refs[1]);
    }
  });

  it("returns the same empty list for a Captain with no crew", () => {
    assert.equal(deriveCrewRefs(NO_CREW, []), NO_CREW);
  });
});

describe("walking a crew", () => {
  const crew = deriveCrewRefs(NO_CREW, [
    makeWorker("w-1", "m-1"),
    makeWorker("w-2", "m-1", { parent_worker_id: "w-1" }),
    makeWorker("w-3", "m-1", { parent_worker_id: "w-2", state: "merged" }),
    makeWorker("w-4", "m-1", { parent_worker_id: "w-1", state: "failed" }),
    makeWorker("w-5", "m-1", { state: "aborted" }),
  ]);

  it("builds the chain from the Captain's direct report down to the open crewmate", () => {
    assert.deepEqual(buildCrewBreadcrumbs(crew, "w-3").map((w) => w.id), ["w-1", "w-2", "w-3"]);
    assert.deepEqual(buildCrewBreadcrumbs(crew, "w-5").map((w) => w.id), ["w-5"]);
    assert.deepEqual(buildCrewBreadcrumbs(crew, null), []);
    assert.deepEqual(buildCrewBreadcrumbs(crew, "w-404"), []);
  });

  it("stops on a parent loop instead of walking forever", () => {
    const looped: CrewRef[] = [
      { id: "a", mission_id: "m-1", parent_worker_id: "b", name: "A", avatar: "", state: "running" },
      { id: "b", mission_id: "m-1", parent_worker_id: "a", name: "B", avatar: "", state: "running" },
    ];
    assert.deepEqual(buildCrewBreadcrumbs(looped, "a").map((w) => w.id), ["b", "a"]);
    assert.deepEqual(collectCrewDescendants(looped, "a").map((w) => w.id), ["b"]);
  });

  it("collects everyone below a crewmate, nearest first", () => {
    assert.deepEqual(collectCrewDescendants(crew, "w-1").map((w) => w.id), ["w-2", "w-4", "w-3"]);
    assert.deepEqual(collectCrewDescendants(crew, "w-3"), []);
  });

  it("counts the crewmates that are still open", () => {
    assert.equal(countOpenCrew(crew), 2);
    assert.equal(countOpenCrew([]), 0);
  });
});
