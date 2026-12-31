import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, it } from "node:test";
import {
  createLiveBeat,
  LIVE_BEAT_ATTRIBUTE,
  LIVE_BEAT_HALF_MS,
  LIVE_BEAT_LOW,
  watchLiveBeat,
} from "../src/lib/liveBeat";
import { PAINT_LANE_REGIONS, createPaintLanes } from "../src/lib/paintLanes";

// why: the busy indicators used to animate each on its own, which kept the desktop app's WebKitGTK main thread
// painting 60 frames a second; they now change look together on one clock, and these tests hold that in place

/** A clock that fires only when told to. */
function manualTimers() {
  const live = new Map<number, { run: () => void; everyMs: number }>();
  let nextId = 1;
  return {
    setTimer(run: () => void, everyMs: number): unknown {
      const id = nextId;
      nextId += 1;
      live.set(id, { run, everyMs });
      return id;
    },
    clearTimer(handle: unknown): void {
      live.delete(handle as number);
    },
    tick(): void {
      for (const timer of live.values()) {
        timer.run();
      }
    },
    get count(): number {
      return live.size;
    },
    get intervals(): number[] {
      return [...live.values()].map((t) => t.everyMs);
    },
  };
}

describe("the beat that busy indicators follow", () => {
  it("switches between the full look and the low look on every beat", () => {
    const timers = manualTimers();
    const marks: boolean[] = [];
    const beat = createLiveBeat({ mark: (low) => marks.push(low), ...timers });
    beat.start();
    assert.deepEqual(marks, [], "nothing changes until the first beat");
    timers.tick();
    timers.tick();
    timers.tick();
    assert.deepEqual(marks, [true, false, true]);
  });

  it("beats every 0.8 s unless told otherwise, on one timer", () => {
    const timers = manualTimers();
    const beat = createLiveBeat({ mark: () => {}, ...timers });
    beat.start();
    beat.start();
    assert.deepEqual(timers.intervals, [LIVE_BEAT_HALF_MS]);
    assert.equal(LIVE_BEAT_HALF_MS, 800);
    assert.equal(beat.running, true);
    const slow = manualTimers();
    createLiveBeat({ mark: () => {}, halfMs: 2000, ...slow }).start();
    assert.deepEqual(slow.intervals, [2000]);
  });

  it("stays as it is while held, and carries on from there afterwards", () => {
    const timers = manualTimers();
    const marks: boolean[] = [];
    let held = false;
    const beat = createLiveBeat({ mark: (low) => marks.push(low), held: () => held, ...timers });
    beat.start();
    timers.tick();
    held = true;
    timers.tick();
    timers.tick();
    assert.deepEqual(marks, [true], "the low look is kept while held");
    held = false;
    timers.tick();
    assert.deepEqual(marks, [true, false]);
  });

  it("returns to the full look when stopped, and stops its timer", () => {
    const timers = manualTimers();
    const marks: boolean[] = [];
    const beat = createLiveBeat({ mark: (low) => marks.push(low), ...timers });
    beat.start();
    timers.tick();
    beat.stop();
    assert.deepEqual(marks, [true, false]);
    assert.equal(timers.count, 0);
    assert.equal(beat.running, false);
    beat.stop();
    assert.deepEqual(marks, [true, false], "stopping twice says nothing more");
  });

  it("says nothing when stopped in the full look", () => {
    const timers = manualTimers();
    const marks: boolean[] = [];
    const beat = createLiveBeat({ mark: (low) => marks.push(low), ...timers });
    beat.start();
    timers.tick();
    timers.tick();
    beat.stop();
    assert.deepEqual(marks, [true, false]);
  });
});

/** As much of a page as the beat touches: one element per region, and frames that come when told to. */
function fakePage(visibilityState = "visible") {
  const listeners = new Set<() => void>();
  let onFrame: (() => void) | null = null;
  const lanes = createPaintLanes({
    request: (run) => void (onFrame = run),
    cancel: () => void (onFrame = null),
    get painting() {
      return page.visibilityState !== "hidden";
    },
  });
  const looks = PAINT_LANE_REGIONS.map(() => new Map<string, string>());
  const page = {
    visibilityState,
    querySelectorAll: (selectors: string) => {
      const look = looks[PAINT_LANE_REGIONS.indexOf(selectors)];
      assert.ok(look, `the beat looked for ${selectors}, which is no region`);
      return [
        {
          setAttribute: (name: string, value: string) => void look.set(name, value),
          removeAttribute: (name: string) => void look.delete(name),
        },
      ];
    },
    addEventListener: (_type: "visibilitychange", listener: () => void) => void listeners.add(listener),
    removeEventListener: (_type: "visibilitychange", listener: () => void) => void listeners.delete(listener),
  };
  const frame = () => {
    const run = onFrame;
    onFrame = null;
    run?.();
    return run !== null;
  };
  return {
    page,
    lanes,
    listeners,
    frame,
    frames() {
      while (frame()) {
        // one region per frame
      }
    },
    /** The look of every region: "low" or "full". */
    looks: () => looks.map((look) => look.get(LIVE_BEAT_ATTRIBUTE) ?? "full"),
    show(state: string) {
      page.visibilityState = state;
      for (const listener of listeners) {
        listener();
      }
    },
  };
}

const FULL = ["full", "full", "full", "full"];
const LOW = Array.from({ length: 4 }, () => LIVE_BEAT_LOW);

describe("the beat on a page", () => {
  it("changes the look of each region in a frame of its own, and never of the whole page", () => {
    const timers = manualTimers();
    const view = fakePage();
    const stop = watchLiveBeat(view.page, { held: () => false, lanes: view.lanes, ...timers });
    timers.tick();
    assert.deepEqual(view.looks(), FULL, "a beat touches nothing outside a frame");
    const lowAfter: number[] = [];
    while (view.frame()) {
      lowAfter.push(view.looks().filter((look) => look === LIVE_BEAT_LOW).length);
    }
    assert.deepEqual(lowAfter, [1, 2, 3, 4], "one more region per frame");
    timers.tick();
    view.frames();
    assert.deepEqual(view.looks(), FULL);
    stop();
  });

  it("does not run on a page nobody can see, and picks up when the page is shown", () => {
    const timers = manualTimers();
    const view = fakePage("hidden");
    const stop = watchLiveBeat(view.page, { held: () => false, lanes: view.lanes, ...timers });
    assert.equal(timers.count, 0);
    view.show("visible");
    assert.equal(timers.count, 1);
    timers.tick();
    view.frames();
    assert.deepEqual(view.looks(), LOW);
    view.show("hidden");
    assert.equal(timers.count, 0);
    assert.deepEqual(view.looks(), FULL, "a hidden page is left in the full look");
    stop();
  });

  it("holds still while the user types or scrolls", () => {
    const timers = manualTimers();
    const view = fakePage();
    let held = true;
    const stop = watchLiveBeat(view.page, { held: () => held, lanes: view.lanes, ...timers });
    timers.tick();
    timers.tick();
    view.frames();
    assert.deepEqual(view.looks(), FULL);
    held = false;
    timers.tick();
    view.frames();
    assert.deepEqual(view.looks(), LOW);
    stop();
  });

  it("leaves nothing behind when it is stopped", () => {
    const timers = manualTimers();
    const view = fakePage();
    const stop = watchLiveBeat(view.page, { held: () => false, lanes: view.lanes, ...timers });
    timers.tick();
    view.frame();
    stop();
    assert.equal(timers.count, 0);
    assert.equal(view.listeners.size, 0);
    assert.deepEqual(view.looks(), FULL);
    assert.equal(view.lanes.pending, 0);
  });
});

describe("the style rules for busy indicators", () => {
  const css = readFileSync(new URL("../src/styles/console.css", import.meta.url), "utf8").replace(
    /\/\*[\s\S]*?\*\//g,
    "",
  );
  const rules: { selectors: string[]; body: string }[] = [];
  const re = /([^{}]+)\{([^{}]*)\}/g;
  for (let m = re.exec(css); m !== null; m = re.exec(css)) {
    rules.push({
      selectors: m[1]!.split(",").map((s) => s.replace(/\s+/g, " ").trim()),
      body: m[2]!,
    });
  }
  const prefix = `[${LIVE_BEAT_ATTRIBUTE}="${LIVE_BEAT_LOW}"] `;
  const beatRules = rules.filter((r) => r.selectors.some((s) => s.startsWith(prefix)));
  const onTheBeat = new Set(beatRules.flatMap((r) => r.selectors).map((s) => s.slice(prefix.length)));
  const animated = rules.filter((r) => /animation(-name)?\s*:/.test(r.body) && !/animation\s*:\s*none\b/.test(r.body));

  it("give every indicator on the beat a low look under the attribute the beat sets", () => {
    assert.ok(beatRules.length >= 6, `found only ${beatRules.length} rules for the low half of the beat`);
    for (const rule of beatRules) {
      for (const selector of rule.selectors) {
        assert.ok(selector.startsWith(prefix), `${selector} shares a rule with the beat but is not under it`);
      }
    }
    for (const indicator of [
      ".captain-status-busy .captain-status-dot",
      ".captain-status-working .captain-status-dot",
      ".live-wave-bars span",
      ".header-progress-bar::after",
      ".thinking-avatar-halo::before",
      ".thinking-avatar-halo::after",
      ".thinking-dots span",
      ".model-state-busy .model-state-dot",
    ]) {
      assert.ok(onTheBeat.has(indicator), `${indicator} has no low look`);
    }
  });

  it("run no animation on an indicator that follows the beat", () => {
    const bases = new Set([...onTheBeat].map((s) => s.replace(/:nth-child\(\d+\)$/, "")));
    for (const rule of animated) {
      for (const selector of rule.selectors) {
        const base = selector.replace(/^(?::root)?\[[^\]]+\] /, "").replace(/:nth-child\(\d+\)$/, "");
        assert.ok(!bases.has(base), `${selector} follows the beat and also animates on its own`);
      }
    }
  });

  it("only change what moves nothing around the indicator", () => {
    for (const rule of beatRules) {
      const properties = rule.body
        .split(";")
        .map((d) => d.split(":")[0]!.trim())
        .filter((p) => p !== "");
      for (const property of properties) {
        assert.ok(
          property === "opacity" || property === "transform",
          `${rule.selectors[0]} changes ${property} on the beat, which may lay the page out again`,
        );
      }
    }
  });

  it("let no small indicator ease from frame to frame without end", () => {
    const endless = rules.filter((r) => /animation\s*:[^;]*\binfinite\b/.test(r.body));
    assert.ok(endless.length >= 8, `found only ${endless.length} endless animations`);
    // why: a spinner has to turn smoothly, and these four draw the fleet map's tethers and orbs, not small indicators
    const smooth = new Set([
      ".plane-vis-tether",
      ".plane-node-shimmer::after",
      ".plane-node-orb.plane-node-thinking::before",
      ".plane-node-orb.plane-node-queued::before",
    ]);
    for (const rule of endless) {
      if (/animation\s*:\s*spin\b/.test(rule.body)) {
        continue;
      }
      for (const selector of rule.selectors) {
        assert.equal(
          /\bstep-(start|end)\b|\bsteps\(/.test(rule.body),
          !smooth.has(selector),
          smooth.has(selector)
            ? `${selector} is expected to animate smoothly`
            : `${selector} animates on every frame; it should change in steps or follow the beat`,
        );
      }
    }
  });
});
