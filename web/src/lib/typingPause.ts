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
