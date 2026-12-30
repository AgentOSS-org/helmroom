import { isTyping } from "./typingPause";

/** How long the busy indicators keep each of their two looks. */
export const LIVE_BEAT_HALF_MS = 800;

/** The attribute the page root carries during the low half of the beat; see "Live beat" in console.css. */
export const LIVE_BEAT_ATTRIBUTE = "data-live-beat";

/** The value of `LIVE_BEAT_ATTRIBUTE` during the low half. The root does not carry the attribute in the other half. */
export const LIVE_BEAT_LOW = "low";

export interface LiveBeatOptions {
  /** Told each time the indicators change look: true for the low half of the beat. */
  readonly mark: (low: boolean) => void;
  /** Asked at every beat. While it answers true the indicators stay as they are. */
  readonly held?: () => boolean;
  readonly halfMs?: number;
  readonly setTimer?: (run: () => void, everyMs: number) => unknown;
  readonly clearTimer?: (handle: unknown) => void;
}

export interface LiveBeat {
  start(): void;
  /** Stops the beat and leaves the indicators in their full look. */
  stop(): void;
  readonly running: boolean;
}

/**
 * One clock for every busy indicator on the page: `mark` is told to switch between the full look and
 * the low look every `halfMs`.
 * why: an indicator that animates on its own asks for a frame whenever it likes, and the desktop app's
 * WebKitGTK view paints each of those frames on the thread that also handles input. With one clock,
 * every indicator changes in the same frame, however many agents are busy.
 */
export function createLiveBeat(opts: LiveBeatOptions): LiveBeat {
  const halfMs = opts.halfMs ?? LIVE_BEAT_HALF_MS;
  const setTimer = opts.setTimer ?? ((run, everyMs) => setInterval(run, everyMs));
  const clearTimer =
    opts.clearTimer ?? ((handle) => clearInterval(handle as ReturnType<typeof setInterval>));
  let timer: unknown = null;
  let low = false;

  function beat(): void {
    if (opts.held?.()) {
      return;
    }
    low = !low;
    opts.mark(low);
  }

  return {
    start() {
      if (timer === null) {
        timer = setTimer(beat, halfMs);
      }
    },
    stop() {
      if (timer !== null) {
        clearTimer(timer);
        timer = null;
      }
      if (low) {
        low = false;
        opts.mark(false);
      }
    },
    get running() {
      return timer !== null;
    },
  };
}

interface BeatPage {
  readonly documentElement: {
    setAttribute(name: string, value: string): void;
    removeAttribute(name: string): void;
  };
  readonly visibilityState: string;
  addEventListener(type: "visibilitychange", listener: () => void): void;
  removeEventListener(type: "visibilitychange", listener: () => void): void;
}

/**
 * Runs the beat on `page` while it is on screen, and returns a function that stops it.
 * The indicators hold still while the user types, as the animations they replace did.
 */
export function watchLiveBeat(
  page: BeatPage,
  opts: Omit<LiveBeatOptions, "mark"> = {},
): () => void {
  const beat = createLiveBeat({
    held: isTyping,
    ...opts,
    mark: (low) => {
      if (low) {
        page.documentElement.setAttribute(LIVE_BEAT_ATTRIBUTE, LIVE_BEAT_LOW);
      } else {
        page.documentElement.removeAttribute(LIVE_BEAT_ATTRIBUTE);
      }
    },
  });
  // why: a page nobody can see has nothing to show, and its timers would only wake the thread
  const follow = () => {
    if (page.visibilityState === "hidden") {
      beat.stop();
    } else {
      beat.start();
    }
  };
  follow();
  page.addEventListener("visibilitychange", follow);
  return () => {
    page.removeEventListener("visibilitychange", follow);
    beat.stop();
  };
}
