import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { ComponentProps } from "react";
import type { SharedFileMeta, Worker } from "../src/api/types";
import { installFakeDom, type FakeElement } from "./helpers/fakeDom";
import { CONNECTED_PLAN, makeMission, makeWorker } from "./helpers/fixtures";

// why: the panel used to sort and nest every shared file and every finished crewmate on each click on a Captain,
// though both lists are closed most of the time; these tests count how often a row that nobody sees is looked at

const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { CrewRail } = await import("../src/components/CrewRail");
type RailProps = ComponentProps<typeof CrewRail>;

const NOW_SECS = Math.floor(Date.now() / 1000);
const LONG_AGO = NOW_SECS - 7 * 86_400;

const mounted: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
});

/** Counts under `label` how often `key` of `row` is read. */
function counted<T extends object>(row: T, key: keyof T, label: string, looks: Map<string, number>): T {
  const value = row[key];
  return Object.defineProperty({ ...row }, key, {
    enumerable: true,
    get: () => {
      looks.set(label, (looks.get(label) ?? 0) + 1);
      return value;
    },
  });
}

async function mountRail() {
  const looks = new Map<string, number>();
  const crew = (label: string, n: number, over: Partial<Worker>) =>
    Array.from({ length: n }, (_, i) => counted(makeWorker(`${label}-${i}`, "m-1", over), "name", label, looks));
  const files: SharedFileMeta[] = Array.from({ length: 40 }, (_, i) =>
    counted(
      { path: `docs/part-${i}.md`, size_bytes: 1, updated_by: "agent", updated_at: NOW_SECS, read_by: [] },
      "path",
      "files",
      looks,
    ),
  );
  const shown: boolean[] = [];
  const noop = () => {};
  const props = {
    mission: makeMission("m-1"),
    activeWorker: null,
    allWorkers: [
      ...crew("live", 2, { state: "running", updated_at: NOW_SECS, created_at: NOW_SECS }),
      ...crew("inactive", 3, { state: "ready_for_review", updated_at: LONG_AGO, created_at: LONG_AGO }),
      ...crew("past", 4, { state: "merged", updated_at: LONG_AGO, created_at: LONG_AGO }),
    ],
    pastCrewLoaded: true,
    sharedFiles: files,
    liveModels: [],
    planUsage: [CONNECTED_PLAN],
    onSelectCaptainRoom: noop,
    onSelectWorker: noop,
    onOpenSpawnWorker: noop,
    onOpenNewFile: noop,
    onOpenFile: noop,
    onWorkspaceShown: (is) => void shown.push(is),
  } satisfies RailProps;
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);
  const draw = (over: Partial<RailProps> = {}) =>
    act(async () => root.render(createElement(CrewRail, { ...props, ...over })));
  let open = true;
  const close = async () => {
    if (open) {
      open = false;
      await act(async () => root.unmount());
      host.remove();
    }
  };
  mounted.push(close);
  await draw();
  return {
    host,
    shown,
    draw,
    close,
    /** What was looked at since the last call. */
    looks: () => {
      const seen = Object.fromEntries(looks);
      looks.clear();
      return seen;
    },
    press: (el: FakeElement | null | undefined) => {
      assert.ok(el);
      return act(async () => el.click());
    },
    tab: (label: string) =>
      host.querySelectorAll('[role="tab"]').find((el) => el.textContent?.includes(label)),
    names: (list: string) => host.querySelector(`[data-crew-${list}-list="true"]`)?.textContent ?? null,
  };
}

describe("the parts of the crew panel that are out of sight", () => {
  it("say how much they hold without looking at any of it", async () => {
    const rail = await mountRail();
    const seen = rail.looks();
    assert.ok(seen.live! > 0, "the crew at work is on screen");
    assert.deepEqual([seen.inactive, seen.past, seen.files], [undefined, undefined, undefined]);
    assert.equal(rail.host.querySelector(".crew-inactive-section .crew-past-count")?.textContent, "3");
    assert.equal(rail.host.querySelector(".crew-past-section .crew-past-count")?.textContent, "4");
    await rail.draw({ mission: makeMission("m-1", { goal: "changed" }) });
    const again = rail.looks();
    assert.deepEqual([again.inactive, again.past, again.files], [undefined, undefined, undefined]);
  });

  it("are drawn when they are opened, each on its own", async () => {
    const rail = await mountRail();
    rail.looks();
    await rail.press(rail.host.querySelector('[data-action="toggle-inactive-crew"]'));
    assert.ok(rail.names("inactive")?.includes("Crew inactive-2"));
    const seen = rail.looks();
    assert.ok(seen.inactive! > 0);
    assert.deepEqual([seen.past, seen.files], [undefined, undefined]);
    await rail.press(rail.tab("Workspace"));
    assert.ok(rail.host.textContent?.includes("part-39.md"));
    assert.ok(rail.looks().files! > 0);
  });

  it("tell the console when the shared files come on screen and when they go", async () => {
    const rail = await mountRail();
    assert.deepEqual(rail.shown, []);
    await rail.press(rail.tab("Workspace"));
    assert.deepEqual(rail.shown, [true]);
    await rail.press(rail.tab("Crew"));
    assert.deepEqual(rail.shown, [true, false]);
    await rail.press(rail.tab("Workspace"));
    await rail.close();
    assert.deepEqual(rail.shown, [true, false, true, false], "a panel that is closed shows nothing");
  });
});
