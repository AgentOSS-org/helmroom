import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, it } from "node:test";
import {
  SCROLL_HOLD_MAX_MS,
  SCROLL_HOLD_MS,
  STATUS_BATCH_MS,
  STATUS_BATCH_TYPING_MS,
  TYPING_ATTRIBUTE,
  TYPING_HOLD_MS,
  createCalmGate,
  createInteractionScheduler,
  createScrollPause,
  createTypingPause,
  watchScrolling,
  watchTyping,
} from "../src/lib/typingPause";

/** A clock and a timer queue the test moves by hand. */
function fakeClock() {
  let nowMs = 1000;
  let nextId = 1;
  const timers = new Map<number, { at: number; run: () => void }>();
  return {
    now: () => nowMs,
    setTimer: (run: () => void, ms: number) => {
      const id = nextId;
      nextId += 1;
      timers.set(id, { at: nowMs + ms, run });
      return id;
    },
    clearTimer: (handle: unknown) => {
      timers.delete(handle as number);
    },
    /** Moves time forward, firing each timer as it comes due. */
    advance(ms: number) {
      const end = nowMs + ms;
      for (;;) {
        const due = [...timers.entries()]
          .filter(([, t]) => t.at <= end)
          .sort((a, b) => a[1].at - b[1].at)[0];
        if (!due) {
          break;
        }
        timers.delete(due[0]);
        nowMs = Math.max(nowMs, due[1].at);
        due[1].run();
      }
      nowMs = end;
    },
    get pending() {
      return timers.size;
    },
    timersSet: () => nextId - 1,
  };
}

describe("the typing pause", () => {
  it("turns on at the first edit and off once the hold has passed with no edit", () => {
    const clock = fakeClock();
    const marks: boolean[] = [];
    const pause = createTypingPause({ mark: (on) => marks.push(on), ...clock });
    assert.equal(pause.typing, false);
    pause.note();
    assert.deepEqual(marks, [true]);
    assert.equal(pause.typing, true);
    clock.advance(TYPING_HOLD_MS - 1);
    assert.deepEqual(marks, [true]);
    clock.advance(1);
    assert.deepEqual(marks, [true, false]);
    assert.equal(pause.typing, false);
    assert.equal(clock.pending, 0);
  });

  it("stays on through a burst of edits and marks the page only twice", () => {
    const clock = fakeClock();
    const marks: boolean[] = [];
    const pause = createTypingPause({ mark: (on) => marks.push(on), ...clock });
    for (let i = 0; i < 200; i += 1) {
      pause.note();
      clock.advance(65);
    }
    assert.deepEqual(marks, [true]);
    clock.advance(TYPING_HOLD_MS - 66);
    assert.deepEqual(marks, [true]);
    clock.advance(2);
    assert.deepEqual(marks, [true, false]);
  });

  it("does not start a timer for each edit", () => {
    const clock = fakeClock();
    const pause = createTypingPause({ mark: () => {}, ...clock });
    for (let i = 0; i < 200; i += 1) {
      pause.note();
      clock.advance(65);
    }
    // 200 edits over 13 seconds: one timer per hold period, not one per edit
    assert.ok(clock.timersSet() <= Math.ceil((200 * 65) / TYPING_HOLD_MS) + 2, `${clock.timersSet()} timers`);
    assert.ok(clock.pending <= 1);
    pause.dispose();
  });

  it("turns on again for a later burst", () => {
    const clock = fakeClock();
    const marks: boolean[] = [];
    const pause = createTypingPause({ mark: (on) => marks.push(on), ...clock });
    pause.note();
    clock.advance(TYPING_HOLD_MS + 50);
    pause.note();
    clock.advance(TYPING_HOLD_MS + 50);
    assert.deepEqual(marks, [true, false, true, false]);
  });

  it("clears the mark and its timer when disposed mid-burst", () => {
    const clock = fakeClock();
    const marks: boolean[] = [];
    const pause = createTypingPause({ mark: (on) => marks.push(on), ...clock });
    pause.note();
    pause.dispose();
    assert.deepEqual(marks, [true, false]);
    assert.equal(clock.pending, 0);
    clock.advance(TYPING_HOLD_MS * 2);
    assert.deepEqual(marks, [true, false]);
  });
});

describe("watching the page for typing", () => {
  /** Stands in for the document: keeps the listeners it is given and can replay an event to them. */
  function fakeSource() {
    const listeners: { fn: (e: Event) => void; capture: boolean }[] = [];
    return {
      listeners,
      addEventListener(_type: "input", fn: (e: Event) => void, capture: boolean) {
        listeners.push({ fn, capture });
      },
      removeEventListener(_type: "input", fn: (e: Event) => void, capture: boolean) {
        const at = listeners.findIndex((l) => l.fn === fn && l.capture === capture);
        if (at !== -1) {
          listeners.splice(at, 1);
        }
      },
      fire(event: object) {
        for (const l of listeners) {
          l.fn(event as Event);
        }
      },
    };
  }

  it("notes text edits of every kind, before any field's own handler runs", () => {
    const source = fakeSource();
    let noted = 0;
    watchTyping(source, () => {
      noted += 1;
    });
    assert.equal(source.listeners.length, 1);
    assert.equal(source.listeners[0]!.capture, true);
    for (const inputType of ["insertText", "deleteContentBackward", "insertFromPaste", "insertCompositionText", "insertLineBreak"]) {
      source.fire({ type: "input", inputType });
    }
    assert.equal(noted, 5);
  });

  it("ignores a ticked box or a dragged slider, which say nothing about the kind of edit", () => {
    const source = fakeSource();
    let noted = 0;
    watchTyping(source, () => {
      noted += 1;
    });
    source.fire({ type: "input" });
    source.fire({ type: "input", inputType: undefined });
    assert.equal(noted, 0);
  });

  it("stops when asked", () => {
    const source = fakeSource();
    let noted = 0;
    const stop = watchTyping(source, () => {
      noted += 1;
    });
    stop();
    assert.equal(source.listeners.length, 0);
    source.fire({ type: "input", inputType: "insertText" });
    assert.equal(noted, 0);
  });
});

describe("the style rule that holds busy indicators still while typing", () => {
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
  const prefix = `:root[${TYPING_ATTRIBUTE}] `;
  const pauseRule = rules.find((r) => r.selectors.every((s) => s.startsWith(prefix)) && r.selectors.length > 1);

  it("pauses, and does nothing else", () => {
    assert.ok(pauseRule, "console.css has no typing pause rule");
    assert.equal(pauseRule.body.replace(/\s+/g, " ").trim(), "animation-play-state: paused;");
  });

  it("covers every indicator that animates without end, and leaves spinners running", () => {
    assert.ok(pauseRule);
    const paused = new Set(pauseRule.selectors.map((s) => s.slice(prefix.length)));
    const endless = rules.filter((r) => /animation\s*:[^;]*\binfinite\b/.test(r.body));
    // most busy indicators follow the shared beat and run no animation (see liveBeat.test.ts); these are the rest
    assert.ok(endless.length >= 8, `found only ${endless.length} endless animations`);
    for (const rule of endless) {
      const spinner = /animation\s*:\s*spin\b/.test(rule.body);
      for (const selector of rule.selectors) {
        assert.equal(
          paused.has(selector),
          !spinner,
          spinner ? `${selector} is a spinner and must keep turning` : `${selector} is not paused while typing`,
        );
      }
    }
  });

  it("stops crew rows fading between states while typing", () => {
    const rowRule = rules.find((r) => r.selectors.length === 1 && r.selectors[0] === `${prefix}.crew-tree-item`);
    assert.ok(rowRule, "console.css has no typing rule for crew rows");
    assert.equal(rowRule.body.replace(/\s+/g, " ").trim(), "transition: none;");
    const fading = rules.find((r) => r.selectors.includes(".crew-tree-item") && /transition\s*:/.test(r.body));
    assert.ok(fading, "crew rows no longer fade, so the typing rule for them can go");
  });

  it("names only indicators that exist", () => {
    assert.ok(pauseRule);
    const endless = new Set(
      rules.filter((r) => /animation\s*:[^;]*\binfinite\b/.test(r.body)).flatMap((r) => r.selectors),
    );
    for (const selector of pauseRule.selectors) {
      assert.ok(endless.has(selector.slice(prefix.length)), `${selector} matches no endless animation`);
    }
  });
});

describe("the scroll hold", () => {
  it("lasts 250 ms from the last wheel or scroll event", () => {
    const clock = fakeClock();
    const pause = createScrollPause({ now: clock.now });
    assert.equal(pause.scrolling, false);
    pause.note();
    assert.equal(pause.scrolling, true);
    assert.equal(SCROLL_HOLD_MS, 250);
    clock.advance(200);
    pause.note();
    clock.advance(249);
    assert.equal(pause.scrolling, true);
    assert.equal(pause.holdLeft, 1);
    clock.advance(1);
    assert.equal(pause.scrolling, false);
    assert.equal(pause.holdLeft, 0);
  });

  it("sets no timer, however many events come", () => {
    const clock = fakeClock();
    const pause = createScrollPause({ now: clock.now });
    for (let i = 0; i < 500; i += 1) {
      pause.note();
      clock.advance(8);
    }
    assert.equal(clock.timersSet(), 0);
  });

  /** A page that keeps its listeners, so the test can send events and see how they were added. */
  function fakePage() {
    const added: { type: string; listener: (e: Event) => void; opts: AddEventListenerOptions }[] = [];
    return {
      added,
      addEventListener(type: string, listener: (e: Event) => void, opts: AddEventListenerOptions) {
        added.push({ type, listener, opts });
      },
      removeEventListener(type: string, listener: (e: Event) => void, opts: AddEventListenerOptions) {
        const at = added.findIndex(
          (a) => a.type === type && a.listener === listener && a.opts.capture === opts.capture,
        );
        added.splice(at, 1);
      },
      send(type: string) {
        for (const a of added.filter((x) => x.type === type)) {
          a.listener({ type } as Event);
        }
      },
    };
  }

  it("listens once for the whole page, before any list, and never blocks the scroll", () => {
    const page = fakePage();
    const stop = watchScrolling(page, createScrollPause({ now: fakeClock().now }));
    assert.deepEqual(page.added.map((a) => a.type).sort(), ["scroll", "wheel"]);
    assert.equal(new Set(page.added.map((a) => a.listener)).size, 1);
    for (const a of page.added) {
      assert.deepEqual(a.opts, { capture: true, passive: true });
    }
    stop();
    assert.equal(page.added.length, 0);
  });

  it("does not take a move made from code for the reader's own", () => {
    const clock = fakeClock();
    const page = fakePage();
    const pause = createScrollPause({ now: clock.now });
    watchScrolling(page, pause);
    pause.noteOwnMove();
    clock.advance(16);
    page.send("scroll");
    assert.equal(pause.scrolling, false, "the list followed a reply that is being written");
    page.send("wheel");
    assert.equal(pause.scrolling, true, "a wheel turn is always the reader's");
    clock.advance(1000);
    page.send("scroll");
    assert.equal(pause.scrolling, true, "a scroll with no move from code before it is the reader's");
  });
});

describe("updates that wait for the scroll to end", () => {
  function gateOnFakeClock() {
    const clock = fakeClock();
    const pause = createScrollPause({ now: clock.now });
    return { clock, pause, gate: createCalmGate({ pause, ...clock }) };
  }

  it("run at once at rest", () => {
    const { gate, clock } = gateOnFakeClock();
    let ran = 0;
    gate.run(() => (ran += 1));
    assert.equal(ran, 1);
    assert.equal(clock.pending, 0);
  });

  it("wait while the reader scrolls and run once they have stopped", () => {
    const { gate, clock, pause } = gateOnFakeClock();
    let ran = 0;
    pause.note();
    gate.run(() => (ran += 1));
    clock.advance(200);
    pause.note();
    clock.advance(249);
    assert.equal(ran, 0);
    clock.advance(1);
    assert.equal(ran, 1);
  });

  it("run after a second at the latest, so a reader who never stops still sees news", () => {
    const { gate, clock, pause } = gateOnFakeClock();
    const ranAt: number[] = [];
    const start = clock.now();
    pause.note();
    gate.run(() => ranAt.push(clock.now() - start));
    for (let i = 0; i < 100; i += 1) {
      clock.advance(16);
      pause.note();
    }
    assert.equal(ranAt.length, 1);
    assert.ok(ranAt[0]! >= SCROLL_HOLD_MAX_MS && ranAt[0]! < SCROLL_HOLD_MAX_MS + 20, `ran after ${ranAt[0]} ms`);
  });

  it("are forgotten when cancelled or when the gate goes away", () => {
    const { gate, clock, pause } = gateOnFakeClock();
    let ran = 0;
    pause.note();
    gate.run(() => (ran += 1))();
    gate.run(() => (ran += 1), 40);
    gate.dispose();
    clock.advance(5000);
    assert.equal(ran, 0);
    assert.equal(clock.pending, 0);
  });

  it("pace live status by what the user is doing", () => {
    const { clock, pause } = gateOnFakeClock();
    let typing = false;
    const schedule = createInteractionScheduler({ pause, typing: () => typing, ...clock });
    /** How long one batch waits. */
    const waited = (): number => {
      const start = clock.now();
      let at = -1;
      schedule(() => (at = clock.now() - start));
      clock.advance(3000);
      return at;
    };
    assert.equal(waited(), STATUS_BATCH_MS);
    typing = true;
    assert.equal(waited(), STATUS_BATCH_TYPING_MS);
    typing = false;
    pause.note();
    assert.equal(waited(), SCROLL_HOLD_MS);
  });
});
