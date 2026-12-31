import assert from "node:assert/strict";
import { beforeEach, describe, it } from "node:test";
import { installFakeDom, type FakeElement } from "./helpers/fakeDom";
import {
  REMEASURE_AFTER_MS,
  ROW_ID_ATTRIBUTE,
  SKIP_ATTRIBUTE,
  createListHeights,
  createRowHeightStore,
  createSkippingList,
} from "../src/lib/rowHeights";

const win = installFakeDom();

/** A `ResizeObserver` that reports when the test says the page was laid out. */
class ManualResizeObserver {
  static latest: ManualResizeObserver;
  readonly watched = new Set<FakeElement>();
  private readonly report: (entries: unknown[]) => void;

  constructor(report: (entries: unknown[]) => void) {
    this.report = report;
    ManualResizeObserver.latest = this;
  }

  observe(el: FakeElement): void {
    this.watched.add(el);
  }

  unobserve(el: FakeElement): void {
    this.watched.delete(el);
  }

  disconnect(): void {
    this.watched.clear();
  }

  /** Reports these sizes, as the browser does after a layout. */
  laidOut(sizes: readonly (readonly [FakeElement, number, number])[]): void {
    this.report(
      sizes
        .filter(([el]) => this.watched.has(el))
        .map(([target, width, height]) => ({ target, contentRect: { width, height } })),
    );
  }
}
Object.defineProperty(globalThis, "ResizeObserver", { value: ManualResizeObserver, configurable: true });

function makeList(...ids: string[]) {
  const list = win.document.createElement("div");
  const add = (id: string) => {
    const row = list.appendChild(win.document.createElement("div"));
    row.setAttribute(ROW_ID_ATTRIBUTE, id);
    return row;
  };
  const rows = ids.map(add);
  return { list, rows, add, el: list as unknown as HTMLElement };
}

const skipped = (row: FakeElement) => row.hasAttribute(SKIP_ATTRIBUTE);
const heightOf = (row: FakeElement) =>
  (row as unknown as HTMLElement).style.getPropertyValue("contain-intrinsic-height");

/** Timers that fire when told to. */
function manualTimers() {
  let run: (() => void) | null = null;
  let waitMs = 0;
  return {
    setTimer: (next: () => void, ms: number) => {
      run = next;
      waitMs = ms;
      return 1;
    },
    clearTimer: () => void (run = null),
    fire: () => {
      const due = run;
      run = null;
      due?.();
    },
    waiting: () => run !== null,
    waitMs: () => waitMs,
  };
}

describe("the store of row heights", () => {
  it("keeps a height per row and list width", () => {
    const store = createRowHeightStore();
    assert.equal(store.get("a", 800), 0);
    store.set("a", 800, 120.5);
    store.set("a", 600, 160);
    assert.equal(store.get("a", 800), 120.5);
    assert.equal(store.get("a", 600), 160);
    assert.equal(store.get("b", 800), 0);
    store.clear(800);
    assert.equal(store.get("a", 800), 0);
    assert.equal(store.get("a", 600), 160);
  });

  it("holds a fixed number of rows and widths, the oldest making room", () => {
    const store = createRowHeightStore(3, 2);
    for (const id of ["a", "b", "c", "d"]) {
      store.set(id, 800, 10);
    }
    assert.equal(store.size, 3);
    assert.equal(store.get("a", 800), 0);
    assert.equal(store.get("d", 800), 10);
    store.set("d", 700, 11);
    store.set("d", 600, 12);
    assert.equal(store.get("d", 800), 0, "the first width went");
    assert.equal(store.get("d", 700), 11);
    assert.equal(store.get("c", 600), 0, "a reused width starts empty");
  });
});

describe("leaving rows out while they are off screen", () => {
  let heights = createListHeights();
  beforeEach(() => {
    heights = createListHeights();
  });

  it("starts only once the row was laid out, at exactly the height it had", () => {
    const { el, list, rows } = makeList("a", "b");
    const skipping = createSkippingList(el, heights);
    skipping.update();
    assert.deepEqual(rows.map(skipped), [false, false], "a guess is never used");
    ManualResizeObserver.latest.laidOut([
      [list, 800, 0],
      [rows[0]!, 780, 96.25],
      [rows[1]!, 780, 41],
    ]);
    assert.deepEqual(rows.map(skipped), [true, true]);
    assert.deepEqual(rows.map(heightOf), ["96.25px", "41px"]);
  });

  it("takes no layout read of its own", () => {
    const { el, list, rows } = makeList("a");
    createSkippingList(el, heights).update();
    ManualResizeObserver.latest.laidOut([[list, 800, 0], [rows[0]!, 780, 50]]);
    assert.deepEqual([...list.layoutReads, ...rows[0]!.layoutReads], []);
  });

  it("uses a known height from the very first layout when the room is opened again", () => {
    const first = makeList("a", "b");
    const list = createSkippingList(first.el, heights);
    list.update();
    ManualResizeObserver.latest.laidOut([[first.list, 800, 0], [first.rows[0]!, 780, 70]]);
    list.dispose();

    const again = makeList("a", "c");
    createSkippingList(again.el, heights).update();
    assert.deepEqual(again.rows.map(skipped), [true, false]);
    assert.equal(heightOf(again.rows[0]!), "70px");
  });

  it("follows a row that grows, and measures a row that now shows something else afresh", () => {
    const { el, list, rows } = makeList("card:open");
    const skipping = createSkippingList(el, heights);
    skipping.update();
    ManualResizeObserver.latest.laidOut([[list, 800, 0], [rows[0]!, 780, 100]]);
    ManualResizeObserver.latest.laidOut([[rows[0]!, 780, 140]]);
    assert.equal(heightOf(rows[0]!), "140px");
    rows[0]!.setAttribute(ROW_ID_ATTRIBUTE, "card:answered");
    skipping.update();
    assert.equal(skipped(rows[0]!), false);
    ManualResizeObserver.latest.laidOut([[rows[0]!, 780, 80]]);
    assert.equal(heightOf(rows[0]!), "80px");
  });

  it("stops watching rows that are gone", () => {
    const { el, list, rows, add } = makeList("a", "b");
    const skipping = createSkippingList(el, heights);
    skipping.update();
    list.removeChild(rows[0]!);
    const added = add("c");
    skipping.update();
    assert.deepEqual([...ManualResizeObserver.latest.watched], [list, rows[1], added]);
    skipping.dispose();
    assert.equal(ManualResizeObserver.latest.watched.size, 0);
  });

  it("clears every height once the list has another width, and measures all rows again in one go", () => {
    const { el, list, rows } = makeList("a", "b");
    const timers = manualTimers();
    let placesKept = 0;
    const skipping = createSkippingList(el, heights, {
      ...timers,
      keepPlace: (change) => {
        placesKept += 1;
        change();
      },
    });
    skipping.update();
    const page = ManualResizeObserver.latest;
    page.laidOut([[list, 800, 0], [rows[0]!, 780, 50], [rows[1]!, 780, 60]]);

    page.laidOut([[list, 700, 0], [rows[0]!, 680, 50], [rows[1]!, 680, 75]]);
    page.laidOut([[list, 600, 0], [rows[1]!, 580, 90]]);
    assert.deepEqual(rows.map(heightOf), ["50px", "60px"], "a height reported while the width still changes is not trusted");
    assert.equal(timers.waitMs(), REMEASURE_AFTER_MS);

    page.watched.delete(rows[0]!);
    timers.fire();
    assert.equal(placesKept, 1, "one batch, with the reader kept in place");
    assert.deepEqual(rows.map(skipped), [false, false]);
    assert.ok(rows.every((row) => page.watched.has(row)), "every row is watched afresh, so each one reports");
    page.laidOut([[rows[0]!, 580, 80], [rows[1]!, 580, 90]]);
    assert.deepEqual(rows.map(heightOf), ["80px", "90px"]);
    assert.equal(heights.lastWidth, 600);
  });

  it("puts heights it already knows for the new width back without measuring", () => {
    const { el, list, rows } = makeList("a");
    const timers = manualTimers();
    createSkippingList(el, heights, timers).update();
    const page = ManualResizeObserver.latest;
    page.laidOut([[list, 800, 0], [rows[0]!, 780, 50]]);
    page.laidOut([[list, 600, 0]]);
    timers.fire();
    page.laidOut([[rows[0]!, 580, 80]]);
    page.laidOut([[list, 800, 0]]);
    timers.fire();
    assert.equal(skipped(rows[0]!), true);
    assert.equal(heightOf(rows[0]!), "50px");
  });
});
