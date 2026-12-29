/** Runs `run` soon and returns a function that cancels it if it has not run yet. */
export type BatchScheduler = (run: () => void) => () => void;

export interface FrameBatcherOptions<T> {
  /** Receives every queued item in arrival order. Called once per batch. */
  readonly apply: (batch: readonly T[]) => void;
  /**
   * Items that share a key collapse into the newest one, which keeps the newest position.
   * Return null for an item that must never collapse.
   */
  readonly keyOf?: (item: T) => string | null;
  /**
   * Shortest time between two batches while items keep arriving.
   * Zero, the default, paces batches by animation frame.
   * A function is asked each time a batch is scheduled, so the pace can follow what the user is doing.
   */
  readonly minIntervalMs?: number | (() => number);
  /** Overrides the pacing above; mainly for tests. */
  readonly schedule?: BatchScheduler;
  /** The queue is applied at once when it reaches this many items. */
  readonly maxPending?: number;
}

export interface FrameBatcher<T> {
  /** Adds one item. An item that arrives while nothing is waiting is applied before this returns. */
  push(item: T): void;
  /** Applies everything still queued, in order, before returning. */
  flush(): void;
  /** Flushes and stops accepting items. */
  dispose(): void;
  /** Number of items waiting for the next batch. */
  readonly pending: number;
}

const HIDDEN_FALLBACK_MS = 120;

/** Waits for the next painted frame, with a timer so a hidden page still drains its queue. */
export const frameScheduler: BatchScheduler = (run) => {
  let done = false;
  const fire = () => {
    if (done) {
      return;
    }
    done = true;
    cancel();
    run();
  };
  const hasRaf = typeof requestAnimationFrame === "function";
  const raf = hasRaf ? requestAnimationFrame(fire) : null;
  // why: browsers pause animation frames for hidden pages, which would hold updates back until the page is shown again
  const timer = setTimeout(fire, hasRaf ? HIDDEN_FALLBACK_MS : 16);
  function cancel() {
    if (raf !== null && typeof cancelAnimationFrame === "function") {
      cancelAnimationFrame(raf);
    }
    clearTimeout(timer);
  }
  return () => {
    done = true;
    cancel();
  };
};

/** Waits a fixed time. Timers keep firing on a hidden page, only less often. */
export function intervalScheduler(intervalMs: number): BatchScheduler {
  return (run) => {
    const timer = setTimeout(run, intervalMs);
    return () => clearTimeout(timer);
  };
}

/**
 * Coalesces a rapid stream of items into at most one `apply` call per frame, or per `minIntervalMs`.
 * A lone item is applied at once, so nothing is delayed when events are sparse;
 * items that follow before the next frame or interval are applied together when it comes.
 * Nothing is dropped: every item is applied, or replaced by a newer item with its key.
 */
export function createFrameBatcher<T>(opts: FrameBatcherOptions<T>): FrameBatcher<T> {
  const minIntervalMs = opts.minIntervalMs ?? 0;
  const paced: BatchScheduler = (run) => {
    const ms = typeof minIntervalMs === "function" ? minIntervalMs() : minIntervalMs;
    return ms > 0 ? intervalScheduler(ms)(run) : frameScheduler(run);
  };
  const schedule = opts.schedule ?? paced;
  const maxPending = Math.max(1, opts.maxPending ?? 5000);
  const keyOf = opts.keyOf;
  // why: a Map keeps insertion order, so deleting then setting a key moves it to the newest position
  const queue = new Map<string | symbol, T>();
  let cancelScheduled: (() => void) | null = null;
  let windowOpen = false;
  let disposed = false;

  function applyQueued(): void {
    if (queue.size === 0) {
      return;
    }
    const batch = [...queue.values()];
    queue.clear();
    opts.apply(batch);
  }

  function onFrame(): void {
    cancelScheduled = null;
    if (queue.size === 0) {
      windowOpen = false;
      return;
    }
    // why: keep the window open while items keep arriving, so a sustained burst stays at one batch per frame or interval
    cancelScheduled = schedule(onFrame);
    applyQueued();
  }

  function push(item: T): void {
    if (disposed) {
      return;
    }
    if (!windowOpen) {
      windowOpen = true;
      cancelScheduled = schedule(onFrame);
      opts.apply([item]);
      return;
    }
    const key = keyOf ? keyOf(item) : null;
    if (key === null) {
      queue.set(Symbol("item"), item);
    } else {
      queue.delete(key);
      queue.set(key, item);
    }
    if (queue.size >= maxPending) {
      applyQueued();
    }
  }

  function flush(): void {
    applyQueued();
  }

  function dispose(): void {
    if (disposed) {
      return;
    }
    applyQueued();
    disposed = true;
    windowOpen = false;
    if (cancelScheduled) {
      cancelScheduled();
      cancelScheduled = null;
    }
  }

  return {
    push,
    flush,
    dispose,
    get pending() {
      return queue.size;
    },
  };
}
