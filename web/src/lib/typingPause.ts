/** How long after the last edit the page still counts as being typed in. */
export const TYPING_HOLD_MS = 800;

/** The attribute the page root carries while the user types; see the last rule in console.css. */
export const TYPING_ATTRIBUTE = "data-typing";

export interface TypingPauseOptions {
  /** Told once when typing starts and once when it has stopped for `holdMs`. */
  readonly mark: (typing: boolean) => void;
  readonly holdMs?: number;
  readonly now?: () => number;
  readonly setTimer?: (run: () => void, ms: number) => unknown;
  readonly clearTimer?: (handle: unknown) => void;
}

export interface TypingPause {
  /** Call on every text edit. */
  note(): void;
  readonly typing: boolean;
  dispose(): void;
}

/**
 * Tracks whether the user is typing: on from the first edit until `holdMs` after the last one.
 * A burst of edits costs one timer, re-armed only when it fires, so noting an edit stays cheap.
 */
export function createTypingPause(opts: TypingPauseOptions): TypingPause {
  const holdMs = opts.holdMs ?? TYPING_HOLD_MS;
  const now = opts.now ?? (() => Date.now());
  const setTimer = opts.setTimer ?? ((run, ms) => setTimeout(run, ms));
  const clearTimer =
    opts.clearTimer ?? ((handle) => clearTimeout(handle as ReturnType<typeof setTimeout>));
  let typing = false;
  let lastEditAt = 0;
  let timer: unknown = null;

  function settle(): void {
    timer = null;
    const left = lastEditAt + holdMs - now();
    if (left > 0) {
      timer = setTimer(settle, left);
      return;
    }
    typing = false;
    opts.mark(false);
  }

  return {
    note() {
      lastEditAt = now();
      if (typing) {
        return;
      }
      typing = true;
      opts.mark(true);
      timer = setTimer(settle, holdMs);
    },
    get typing() {
      return typing;
    },
    dispose() {
      if (timer !== null) {
        clearTimer(timer);
        timer = null;
      }
      if (typing) {
        typing = false;
        opts.mark(false);
      }
    },
  };
}

const pagePause = createTypingPause({
  mark: (typing) => {
    if (typeof document === "undefined") {
      return;
    }
    // why: the desktop app's web view paints every animation frame on the thread that handles keystrokes, so the busy indicators hold still while the user types
    if (typing) {
      document.documentElement.setAttribute(TYPING_ATTRIBUTE, "");
    } else {
      document.documentElement.removeAttribute(TYPING_ATTRIBUTE);
    }
  },
});

/** Notes one text edit, which holds the page's busy indicators still for a moment. */
export function noteTyping(): void {
  pagePause.note();
}

/** True from the first text edit until `TYPING_HOLD_MS` after the last. */
export function isTyping(): boolean {
  return pagePause.typing;
}

interface InputSource {
  addEventListener(type: "input", listener: (e: Event) => void, capture: boolean): void;
  removeEventListener(type: "input", listener: (e: Event) => void, capture: boolean): void;
}

/**
 * Notes every text edit made anywhere under `source`, in any text field, and returns a function that stops.
 * The app calls this once for the whole page as it starts.
 */
export function watchTyping(source: InputSource, note: () => void = noteTyping): () => void {
  const onInput = (e: Event) => {
    // why: only text edits say what kind of edit they are; ticking a box or dragging a slider is not typing
    if (typeof (e as InputEvent).inputType === "string") {
      note();
    }
  };
  source.addEventListener("input", onInput, true);
  return () => source.removeEventListener("input", onInput, true);
}

/** How long after the last wheel or scroll event the page still counts as being scrolled. */
export const SCROLL_HOLD_MS = 250;

/** Longest a live update waits for a scroll to end, so a reader who never stops still sees news. */
export const SCROLL_HOLD_MAX_MS = 1000;

export interface ScrollPause {
  /** Call on every wheel or scroll event. */
  note(): void;
  /** Call just before moving a list from code, so the `scroll` event that follows is not taken for the reader's. */
  noteOwnMove(): void;
  /** True when the `scroll` event being handled follows a move made from code. */
  readonly ownMove: boolean;
  readonly scrolling: boolean;
  /** Milliseconds until `scrolling` turns false, or 0 when it is false already. */
  readonly holdLeft: number;
}

/** How long after a move made from code its `scroll` event may arrive; browsers send it with the next frame. */
const OWN_MOVE_MS = 60;

const LAST_SCROLL = 0;
const LAST_OWN_MOVE = 1;

/**
 * Tracks whether the reader is scrolling: true until `holdMs` after the last wheel or scroll event.
 * why: a wheel turn sends an event every few milliseconds, so noting one only writes a number into an
 * array made once, sets no timer and makes no garbage; whoever wants to know asks
 */
export function createScrollPause(
  opts: { readonly holdMs?: number; readonly now?: () => number } = {},
): ScrollPause {
  const holdMs = opts.holdMs ?? SCROLL_HOLD_MS;
  const now = opts.now ?? (() => performance.now());
  const at = new Float64Array(2).fill(Number.NEGATIVE_INFINITY);
  return {
    note() {
      at[LAST_SCROLL] = now();
    },
    noteOwnMove() {
      at[LAST_OWN_MOVE] = now();
    },
    get ownMove() {
      return now() - at[LAST_OWN_MOVE]! < OWN_MOVE_MS;
    },
    get scrolling() {
      return now() - at[LAST_SCROLL]! < holdMs;
    },
    get holdLeft() {
      return Math.max(0, at[LAST_SCROLL]! + holdMs - now());
    },
  };
}

const pageScroll = createScrollPause();

/** True from the first wheel or scroll event until `SCROLL_HOLD_MS` after the last. */
export function isScrolling(): boolean {
  return pageScroll.scrolling;
}

/** True while the user types or scrolls, the two moments when a late frame is felt at once. */
export function isInteracting(): boolean {
  return pagePause.typing || pageScroll.scrolling;
}

/** Call just before scrolling a list from code: a list that follows a reply being written is not the reader scrolling. */
export function noteOwnScroll(): void {
  pageScroll.noteOwnMove();
}

interface ScrollSource {
  addEventListener(
    type: "wheel" | "scroll",
    listener: (e: Event) => void,
    opts: AddEventListenerOptions,
  ): void;
  removeEventListener(
    type: "wheel" | "scroll",
    listener: (e: Event) => void,
    opts: AddEventListenerOptions,
  ): void;
}

// why: one listener for the page, told before any list's own handler, that promises the browser never to stop the scroll
const SCROLL_LISTENER: AddEventListenerOptions = { capture: true, passive: true };

/**
 * Notes every wheel turn and every scroll under `source`, and returns a function that stops.
 * The app calls this once for the whole page as it starts.
 */
export function watchScrolling(source: ScrollSource, pause: ScrollPause = pageScroll): () => void {
  const onScroll = (e: Event) => {
    if (e.type === "wheel" || !pause.ownMove) {
      pause.note();
    }
  };
  source.addEventListener("wheel", onScroll, SCROLL_LISTENER);
  source.addEventListener("scroll", onScroll, SCROLL_LISTENER);
  return () => {
    source.removeEventListener("wheel", onScroll, SCROLL_LISTENER);
    source.removeEventListener("scroll", onScroll, SCROLL_LISTENER);
  };
}

export interface CalmGateOptions {
  readonly pause?: Pick<ScrollPause, "scrolling" | "holdLeft">;
  readonly maxHoldMs?: number;
  readonly now?: () => number;
  readonly setTimer?: (run: () => void, ms: number) => unknown;
  readonly clearTimer?: (handle: unknown) => void;
}

export interface CalmGate {
  /**
   * Runs `run` after `delayMs`, and later than that while the reader scrolls: as soon as they stop, or
   * `maxHoldMs` after it was due. With no delay and no scroll it runs before this returns.
   * Returns a function that forgets it.
   */
  run(run: () => void, delayMs?: number): () => void;
  /** Forgets everything still waiting. */
  dispose(): void;
}

/** Holds updates that can wait a moment until the reader has stopped scrolling. */
export function createCalmGate(opts: CalmGateOptions = {}): CalmGate {
  const pause = opts.pause ?? pageScroll;
  const maxHoldMs = opts.maxHoldMs ?? SCROLL_HOLD_MAX_MS;
  const now = opts.now ?? (() => performance.now());
  const setTimer = opts.setTimer ?? ((run, ms) => setTimeout(run, ms));
  const clearTimer =
    opts.clearTimer ?? ((handle) => clearTimeout(handle as ReturnType<typeof setTimeout>));
  const waiting = new Set<() => void>();
  return {
    run(run, delayMs = 0) {
      let timer: unknown = null;
      const dueAt = now() + delayMs;
      const cancel = () => {
        clearTimer(timer);
        waiting.delete(cancel);
      };
      const tryNow = () => {
        const left = Math.min(pause.scrolling ? pause.holdLeft : 0, dueAt + maxHoldMs - now());
        if (left > 0) {
          timer = setTimer(tryNow, Math.ceil(left));
          waiting.add(cancel);
          return;
        }
        waiting.delete(cancel);
        run();
      };
      if (delayMs > 0) {
        timer = setTimer(tryNow, delayMs);
        waiting.add(cancel);
      } else {
        tryNow();
      }
      return cancel;
    },
    dispose() {
      for (const cancel of Array.from(waiting)) {
        cancel();
      }
    },
  };
}

/** Longest a live status report waits behind an earlier one during a burst; a lone report is shown at once. */
export const STATUS_BATCH_MS = 80;

/**
 * The same wait while the user is typing.
 * why: every status redraw repaints rows on the thread that handles keystrokes, so they come less often while keys are going down
 */
export const STATUS_BATCH_TYPING_MS = 320;

export interface InteractionSchedulerOptions extends CalmGateOptions {
  readonly typing?: () => boolean;
}

/**
 * Paces batches of live status by what the user is doing: every 80 ms at rest, every 320 ms while they
 * type, and when a scroll has ended, or once a second during a long one.
 */
export function createInteractionScheduler(
  opts: InteractionSchedulerOptions = {},
): (run: () => void) => () => void {
  const gate = createCalmGate(opts);
  const typing = opts.typing ?? isTyping;
  return (run) => gate.run(run, typing() ? STATUS_BATCH_TYPING_MS : STATUS_BATCH_MS);
}

export const interactionScheduler = createInteractionScheduler();
