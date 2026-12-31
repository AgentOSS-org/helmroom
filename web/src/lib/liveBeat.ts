import {
  ALL_PAINT_LANES,
  PAINT_LANE_REGIONS,
  pageLanes,
  type PaintLane,
  type PaintLanes,
} from "./paintLanes";
import { isInteracting } from "./typingPause";

/** How long the busy indicators keep each of their two looks. */
export const LIVE_BEAT_HALF_MS = 800;

/** The attribute each live region carries during the low half of the beat; see "Live beat" in console.css. */
export const LIVE_BEAT_ATTRIBUTE = "data-live-beat";

/** The value of `LIVE_BEAT_ATTRIBUTE` during the low half. A region does not carry the attribute in the other half. */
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
 * a beat costs one frame per region of the page, however many agents are busy.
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

interface BeatRegion {
  setAttribute(name: string, value: string): void;
  removeAttribute(name: string): void;
}

interface BeatPage {
  querySelectorAll(selectors: string): ArrayLike<BeatRegion>;
  readonly visibilityState: string;
  addEventListener(type: "visibilitychange", listener: () => void): void;
  removeEventListener(type: "visibilitychange", listener: () => void): void;
}

/**
 * Runs the beat on `page` while it is on screen, and returns a function that stops it.
 * Each region changes look in a frame of its own, right after one another.
 * The indicators hold still while the user types or scrolls, when a late frame would be felt.
 */
export function watchLiveBeat(
  page: BeatPage,
  opts: Omit<LiveBeatOptions, "mark"> & { readonly lanes?: PaintLanes } = {},
): () => void {
  const { lanes = pageLanes, ...beatOpts } = opts;
  let low = false;
  const showLook = (lane: PaintLane) => {
    const regions = page.querySelectorAll(PAINT_LANE_REGIONS[lane]!);
    for (let i = 0; i < regions.length; i += 1) {
      if (low) {
        regions[i]!.setAttribute(LIVE_BEAT_ATTRIBUTE, LIVE_BEAT_LOW);
      } else {
        regions[i]!.removeAttribute(LIVE_BEAT_ATTRIBUTE);
      }
    }
  };
  const looks = lanes.source(showLook);
  const beat = createLiveBeat({
    held: isInteracting,
    ...beatOpts,
    mark: (nextLow) => {
      low = nextLow;
      looks.mark(ALL_PAINT_LANES);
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
    lanes.flush();
    looks.remove();
  };
}
