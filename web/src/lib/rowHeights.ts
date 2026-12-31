import { useLayoutEffect, useRef, type RefObject } from "react";


// why: the browser can leave out rows that are off screen, but it needs to know how tall each one is, or
// the list jumps as the reader scrolls. The desktop app's web view does not hold the reader's place by
// itself, so a guess is not good enough: every row is laid out once, its exact height is kept, and only
// then may the browser leave it out.

/** The attribute a row carries once the browser may leave it out while it is off screen. */
export const SKIP_ATTRIBUTE = "data-cv";

/** Rows of a measured list carry their message's id in this attribute. */
export const ROW_ID_ATTRIBUTE = "data-row-id";

/** How long a list must keep one width before its rows are measured again. */
export const REMEASURE_AFTER_MS = 150;

export interface RowHeightStore {
  /** The row's exact height at this width, or 0 when it has not been measured there. */
  get(rowId: string, width: number): number;
  set(rowId: string, width: number, height: number): void;
  /** Forgets every height taken at this width. */
  clear(width: number): void;
  readonly size: number;
}

/**
 * Exact row heights by row and list width. Each row has one slot, and each width one array of numbers with
 * a place for every slot, all made up front; the oldest rows and widths make room for new ones.
 */
export function createRowHeightStore(maxRows = 4096, maxWidths = 3): RowHeightStore {
  const slots = new Map<string, number>();
  const rowAt: (string | undefined)[] = Array.from({ length: maxRows });
  const heights = Array.from({ length: maxWidths }, () => new Float32Array(maxRows));
  const widths: number[] = Array.from({ length: maxWidths }, () => -1);
  let nextSlot = 0;
  let nextWidth = 0;

  function heightsAt(width: number): Float32Array {
    const known = widths.indexOf(width);
    if (known !== -1) {
      return heights[known]!;
    }
    const taken = nextWidth;
    nextWidth = (nextWidth + 1) % maxWidths;
    widths[taken] = width;
    return heights[taken]!.fill(0);
  }

  function slotFor(rowId: string): number {
    const known = slots.get(rowId);
    if (known !== undefined) {
      return known;
    }
    const slot = nextSlot;
    nextSlot = (nextSlot + 1) % maxRows;
    const evicted = rowAt[slot];
    if (evicted !== undefined) {
      slots.delete(evicted);
      for (const each of heights) {
        each[slot] = 0;
      }
    }
    rowAt[slot] = rowId;
    slots.set(rowId, slot);
    return slot;
  }

  return {
    get(rowId, width) {
      const slot = slots.get(rowId);
      const at = widths.indexOf(width);
      return slot === undefined || at === -1 ? 0 : heights[at]![slot]!;
    },
    set(rowId, width, height) {
      const at = heightsAt(width);
      at[slotFor(rowId)] = height;
    },
    clear(width) {
      const at = widths.indexOf(width);
      if (at !== -1) {
        heights[at]!.fill(0);
      }
    },
    get size() {
      return slots.size;
    },
  };
}

/** The measured heights of one kind of list, and the width such a list last had. */
export interface ListHeights {
  readonly store: RowHeightStore;
  lastWidth: number;
}

export function createListHeights(maxRows?: number, maxWidths?: number): ListHeights {
  return { store: createRowHeightStore(maxRows, maxWidths), lastWidth: 0 };
}

export interface SkippingListOptions {
  /** Runs `change`, which alters the heights of rows, and leaves the reader where they were. */
  readonly keepPlace?: ((change: () => void) => void) | undefined;
  readonly setTimer?: (run: () => void, ms: number) => unknown;
  readonly clearTimer?: (handle: unknown) => void;
}

export interface SkippingList {
  /**
   * Call after rows were added or taken away, before anything reads the page. A row whose height is known
   * may be left out from its very first layout; the others are measured in this frame's own layout.
   */
  update(): void;
  /** Forgets the heights taken at this width and measures every row again, in one go. */
  remeasure(): void;
  dispose(): void;
}

function letSkip(row: HTMLElement, height: number): void {
  row.style.setProperty("contain-intrinsic-height", `${height}px`);
  row.setAttribute(SKIP_ATTRIBUTE, "");
}

function neverSkip(row: HTMLElement): void {
  row.removeAttribute(SKIP_ATTRIBUTE);
  row.style.removeProperty("contain-intrinsic-height");
}

const NO_LIST: SkippingList = { update() {}, remeasure() {}, dispose() {} };

/** Lets the browser leave out the off-screen rows of `list`, which are its children that carry a row id. */
export function createSkippingList(
  list: HTMLElement,
  heights: ListHeights,
  opts: SkippingListOptions = {},
): SkippingList {
  if (typeof ResizeObserver === "undefined") {
    return NO_LIST;
  }
  const { store } = heights;
  const keepPlace = opts.keepPlace ?? ((change: () => void) => change());
  const setTimer = opts.setTimer ?? ((run, ms) => setTimeout(run, ms));
  const clearTimer =
    opts.clearTimer ?? ((handle) => clearTimeout(handle as ReturnType<typeof setTimeout>));
  const rows = new Map<HTMLElement, string>();
  // why: a list opens before the browser has reported its width, and most often at the width the last one had
  let width = heights.lastWidth;
  let skipping = false;
  // why: between a change of width and the next measurement, a row that is left out still reports its height from the old width
  let settling: unknown = null;

  const observer = new ResizeObserver((entries) => {
    for (const entry of entries) {
      if (entry.target === list) {
        noteWidth(entry.contentRect.width);
      }
    }
    if (settling !== null || width <= 0) {
      return;
    }
    for (const entry of entries) {
      const row = entry.target as HTMLElement;
      const rowId = rows.get(row);
      const height = entry.contentRect.height;
      if (rowId === undefined || height <= 0) {
        continue;
      }
      if (!row.hasAttribute(SKIP_ATTRIBUTE) || store.get(rowId, width) !== Math.fround(height)) {
        store.set(rowId, width, height);
        letSkip(row, height);
        skipping = true;
      }
    }
  });

  function noteWidth(next: number): void {
    if (next <= 0 || (settling === null && next === width)) {
      return;
    }
    if (settling !== null) {
      clearTimer(settling);
      settling = null;
    }
    if (!skipping) {
      width = next;
      heights.lastWidth = next;
      return;
    }
    settling = setTimer(() => {
      settling = null;
      width = next;
      heights.lastWidth = next;
      measureAll();
    }, REMEASURE_AFTER_MS);
  }

  /** One round of writes, so the browser lays the list out once and then reports every row it did not know. */
  function measureAll(): void {
    keepPlace(() => {
      for (const [row, rowId] of rows) {
        const known = store.get(rowId, width);
        if (known > 0) {
          letSkip(row, known);
        } else {
          neverSkip(row);
        }
      }
    });
    for (const row of rows.keys()) {
      if (!row.hasAttribute(SKIP_ATTRIBUTE)) {
        observer.unobserve(row);
        observer.observe(row);
      }
    }
  }

  observer.observe(list);

  return {
    update() {
      for (const row of rows.keys()) {
        if (row.parentNode !== list) {
          observer.unobserve(row);
          rows.delete(row);
        }
      }
      for (const node of Array.from(list.children)) {
        const row = node as HTMLElement;
        const rowId = row.getAttribute(ROW_ID_ATTRIBUTE);
        const before = rows.get(row);
        if (rowId === null || before === rowId) {
          continue;
        }
        // why: a row that now shows something else, such as a card that was answered, has a height nobody knows yet
        if (before !== undefined) {
          neverSkip(row);
          observer.unobserve(row);
        }
        rows.set(row, rowId);
        const known = settling === null ? store.get(rowId, width) : 0;
        if (known > 0) {
          letSkip(row, known);
          skipping = true;
        }
        observer.observe(row);
      }
    },
    remeasure() {
      store.clear(width);
      measureAll();
    },
    dispose() {
      if (settling !== null) {
        clearTimer(settling);
        settling = null;
      }
      observer.disconnect();
      rows.clear();
    },
  };
}

/**
 * Lets the browser leave out the off-screen rows of the list in `listRef`. `drawn` is what the list shows
 * now: rows are looked at again whenever it changes. Put it before any layout effect that reads the list.
 */
export function useSkippingRows(
  listRef: RefObject<HTMLElement | null>,
  drawn: unknown,
  heights: ListHeights,
  keepPlace?: (change: () => void) => void,
): void {
  const held = useRef<{ readonly el: HTMLElement; readonly list: SkippingList } | null>(null);

  useLayoutEffect(() => {
    const el = listRef.current;
    if (held.current && held.current.el !== el) {
      held.current.list.dispose();
      held.current = null;
    }
    if (!el) {
      return;
    }
    held.current ??= { el, list: createSkippingList(el, heights, { keepPlace }) };
    held.current.list.update();
  }, [listRef, drawn, heights, keepPlace]);

  useLayoutEffect(() => {
    // why: text set in the fallback font has other heights than the same text once the app's own font has loaded
    const fonts = typeof document === "undefined" ? undefined : document.fonts;
    const onFonts = () => held.current?.list.remeasure();
    fonts?.addEventListener?.("loadingdone", onFonts);
    return () => {
      fonts?.removeEventListener?.("loadingdone", onFonts);
      held.current?.list.dispose();
      held.current = null;
    };
  }, []);
}
