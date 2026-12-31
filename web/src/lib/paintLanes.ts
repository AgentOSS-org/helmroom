/**
 * The page has four regions that show live agent status, and each is painted in a frame of its own.
 * why: the desktop app's WebKitGTK view repaints one box around everything that changes in a frame, so
 * one frame that touches both rails and the room repaints the whole window. A change that spreads over
 * the page is therefore drawn one region per animation frame.
 */
export const LEFT_RAIL_LANE = 0;
export const CHAT_HEADER_LANE = 1;
export const THINKING_LANE = 2;
export const RIGHT_RAIL_LANE = 3;

export type PaintLane =
  | typeof LEFT_RAIL_LANE
  | typeof CHAT_HEADER_LANE
  | typeof THINKING_LANE
  | typeof RIGHT_RAIL_LANE;

export const PAINT_LANE_COUNT = 4;

/** One bit per lane; a set bit means the lane has something to draw. */
export const ALL_PAINT_LANES = (1 << PAINT_LANE_COUNT) - 1;

/**
 * What each lane covers on the page, by lane number.
 * The fleet map stands where the room does and never beside it, so its parts share the room's lanes.
 */
export const PAINT_LANE_REGIONS: readonly string[] = [
  ".left-rail",
  ".chat-header, .plane-toolbar, .plane-viewport",
  ".msg-thinking, .plane-chat-popover",
  ".right-rail",
];

/** How long a page that says it is visible may go without a frame before everything waiting is drawn at once. */
const NO_FRAME_FALLBACK_MS = 250;

export interface PaintFrames {
  /** Asks for `onFrame` with the next frame, or `onNoFrame` when no frame comes. At most one ask is open at a time. */
  request(onFrame: () => void, onNoFrame: () => void): void;
  cancel(): void;
  /** False while the page is not being painted at all; there is nothing to spread out then. */
  readonly painting: boolean;
}

/** The browser's own frames. */
function createPageFrames(): PaintFrames {
  let raf = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  return {
    request(onFrame, onNoFrame) {
      raf = requestAnimationFrame(onFrame);
      // why: a window that is fully covered may get no frames and still call itself visible
      timer = setTimeout(onNoFrame, NO_FRAME_FALLBACK_MS);
    },
    cancel() {
      cancelAnimationFrame(raf);
      clearTimeout(timer);
    },
    get painting() {
      return (
        typeof requestAnimationFrame === "function" &&
        typeof document !== "undefined" &&
        document.visibilityState !== "hidden"
      );
    },
  };
}

/** Something that has changes to draw in one or more lanes. */
export interface PaintSource {
  /** Asks for every lane in `lanes` (a bitmask) to be drawn, each in a frame of its own. */
  mark(lanes: number): void;
  /** Takes the source out, with whatever it is still waiting to draw. */
  remove(): void;
}

export interface PaintLanes {
  /** Adds a source. `paint` is told which lane it may draw now; two sources that marked the same lane share its frame. */
  source(paint: (lane: PaintLane) => void): PaintSource;
  /** Draws everything still waiting, now. */
  flush(): void;
  /** The lanes still waiting, as a bitmask. */
  readonly pending: number;
}

export function createPaintLanes(frames: PaintFrames = createPageFrames()): PaintLanes {
  const paints: (((lane: PaintLane) => void) | null)[] = [];
  /** What each source still has to draw, as one bitmask per source. */
  const masks: number[] = [];
  let pending = 0;
  let nextLane = 0;
  let asked = false;

  function paintLane(lane: number): void {
    const bit = 1 << lane;
    pending &= ~bit;
    for (let i = 0; i < paints.length; i += 1) {
      if ((masks[i]! & bit) !== 0) {
        masks[i] = masks[i]! & ~bit;
        paints[i]?.(lane as PaintLane);
      }
    }
  }

  function ask(): void {
    if (!asked) {
      asked = true;
      frames.request(onFrame, flush);
    }
  }

  function onFrame(): void {
    frames.cancel();
    asked = false;
    // why: starting after the lane drawn last keeps a lane that always has news from holding up the others
    for (let i = 0; i < PAINT_LANE_COUNT; i += 1) {
      const lane = (nextLane + i) % PAINT_LANE_COUNT;
      if ((pending & (1 << lane)) !== 0) {
        nextLane = (lane + 1) % PAINT_LANE_COUNT;
        paintLane(lane);
        break;
      }
    }
    if (pending !== 0) {
      ask();
    }
  }

  function flush(): void {
    if (asked) {
      asked = false;
      frames.cancel();
    }
    for (let lane = 0; lane < PAINT_LANE_COUNT; lane += 1) {
      if ((pending & (1 << lane)) !== 0) {
        paintLane(lane);
      }
    }
  }

  return {
    source(paint) {
      // why: a removed source leaves its place to the next one, so a page that mounts again does not grow the list
      const gap = paints.indexOf(null);
      const at = gap === -1 ? paints.length : gap;
      paints[at] = paint;
      masks[at] = 0;
      return {
        mark(lanes) {
          if (lanes === 0) {
            return;
          }
          masks[at] = masks[at]! | lanes;
          pending |= lanes;
          if (frames.painting) {
            ask();
          } else {
            flush();
          }
        },
        remove() {
          paints[at] = null;
          masks[at] = 0;
        },
      };
    },
    flush,
    get pending() {
      return pending;
    },
  };
}

/** The lanes of this page. Live status and the beat share them, so no frame draws two regions for either. */
export const pageLanes = createPaintLanes();

type Listener = () => void;

export interface LaneListeners {
  /** Adds a listener that is told in `lane`'s frame, and returns the number it is known by. */
  add(lane: PaintLane, listener: Listener): number;
  remove(slot: number): void;
  /** Notes that this listener's value changed. It is told once, however often it is marked before its lane is drawn. */
  mark(slot: number): void;
  /** Asks for the lanes of everything marked since the last call. */
  send(): void;
}

/**
 * Listeners that are each told in their own lane's frame.
 * Marks go into arrays that are made once and reused, so a stream of status reports makes no garbage.
 */
export function createLaneListeners(lanes: PaintLanes = pageLanes, capacity = 512): LaneListeners {
  let size = capacity;
  const listeners: (Listener | null)[] = Array.from({ length: capacity }, () => null);
  const free: number[] = [];
  let used = 0;
  let laneOf = new Uint8Array(size);
  let marked = new Uint8Array(size);
  // why: twice the listeners, so that each can be marked again by another while its lane is being told
  const queues = Array.from({ length: PAINT_LANE_COUNT }, () => new Int32Array(size * 2));
  const counts = new Int32Array(PAINT_LANE_COUNT);
  let unsent = 0;

  function grow(): void {
    size *= 2;
    const nextLaneOf = new Uint8Array(size);
    nextLaneOf.set(laneOf);
    laneOf = nextLaneOf;
    const nextMarked = new Uint8Array(size);
    nextMarked.set(marked);
    marked = nextMarked;
    for (let lane = 0; lane < PAINT_LANE_COUNT; lane += 1) {
      const next = new Int32Array(size * 2);
      next.set(queues[lane]!);
      queues[lane] = next;
    }
  }

  const source = lanes.source((lane) => {
    const count = counts[lane]!;
    for (let i = 0; i < count; i += 1) {
      const slot = queues[lane]![i]!;
      marked[slot] = 0;
      listeners[slot]?.();
    }
    // why: a listener that marks another while it is told adds to the end of the same queue
    queues[lane]!.copyWithin(0, count, counts[lane]!);
    counts[lane]! -= count;
  });

  return {
    add(lane, listener) {
      let slot = free.pop();
      if (slot === undefined) {
        slot = used;
        used += 1;
        if (slot >= size) {
          grow();
        }
      }
      listeners[slot] = listener;
      laneOf[slot] = lane;
      return slot;
    },
    remove(slot) {
      listeners[slot] = null;
      free.push(slot);
    },
    mark(slot) {
      if (marked[slot] === 1) {
        return;
      }
      const lane = laneOf[slot]!;
      marked[slot] = 1;
      queues[lane]![counts[lane]!] = slot;
      counts[lane]! += 1;
      unsent |= 1 << lane;
    },
    send() {
      const lanesToDraw = unsent;
      unsent = 0;
      source.mark(lanesToDraw);
    },
  };
}
