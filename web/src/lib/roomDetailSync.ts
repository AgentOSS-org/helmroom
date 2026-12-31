/** How soon the open room's full detail must be read again after a live event in it. */
export type DetailNeed = "now" | "paced" | "none";

/** How long the first crew change of a burst waits, so the changes right behind it share its read. */
const DEFAULT_PACED_SETTLE_MS = 400;
/** Shortest time between two detail reads that crew changes ask for. */
const DEFAULT_PACED_GAP_MS = 5000;

/**
 * Says what an event in the open Captain's room asks of the room's detail read, which carries the
 * Captain's own row, every crewmate with its full prompt, and the run states the daemon holds.
 *
 * - A Captain or context event changed the Captain's row, so the detail is read at once.
 * - A crewmate that joined, was spun down, merged, failed or was removed changes who is in the crew. The light
 *   crew read that every crewmate event already causes brings the rows; the detail adds the new
 *   crewmate's prompt and drops run states of crewmates that are gone, and neither is urgent.
 * - An event that brought the Captain's or the crewmate's own row (`carriesRow`) needs no read. The
 *   prompt of a new crewmate is read when its room is opened.
 * - Any other crewmate event (a turn starting or ending, a profile or parent change) changes only
 *   what the light crew read carries, and the live status arrives on its own. It needs no detail read.
 */
export function detailNeedForEvent(eventType: string, carriesRow = false): DetailNeed {
  if (carriesRow) {
    return "none";
  }
  if (!eventType.startsWith("worker.")) {
    return "now";
  }
  switch (eventType) {
    case "worker.spawned":
    case "worker.aborted":
    case "worker.failed":
    case "worker.merged":
    case "worker.destroyed":
      return "paced";
    default:
      return "none";
  }
}

export interface DetailRefreshSchedulerOptions {
  /** Reads the open room's detail. */
  readonly refresh: () => void;
  readonly pacedSettleMs?: number;
  readonly pacedGapMs?: number;
  readonly now?: () => number;
  readonly setTimer?: (fn: () => void, delayMs: number) => unknown;
  readonly clearTimer?: (handle: unknown) => void;
}

export interface DetailRefreshScheduler {
  /** Reads within `delayMs`. A read already due sooner covers it. */
  readonly soon: (delayMs: number) => void;
  /** Reads once the pace allows: after a short settle, and no closer than the gap to the read before. */
  readonly paced: () => void;
  readonly dispose: () => void;
}

/**
 * Collects the detail reads that live events ask for into one pending read. An urgent request moves
 * the pending read earlier; a paced one never does, so a crew that keeps changing costs one read per
 * gap and not one per event.
 */
export function createDetailRefreshScheduler(
  opts: DetailRefreshSchedulerOptions,
): DetailRefreshScheduler {
  const settleMs = opts.pacedSettleMs ?? DEFAULT_PACED_SETTLE_MS;
  const gapMs = opts.pacedGapMs ?? DEFAULT_PACED_GAP_MS;
  const now = opts.now ?? (() => Date.now());
  const setTimer = opts.setTimer ?? ((fn, delayMs) => setTimeout(fn, delayMs));
  const clearTimer =
    opts.clearTimer ?? ((handle) => clearTimeout(handle as ReturnType<typeof setTimeout>));

  let timer: unknown = null;
  let dueAt: number | null = null;
  let lastReadAt = Number.NEGATIVE_INFINITY;
  let disposed = false;

  const fire = () => {
    timer = null;
    dueAt = null;
    lastReadAt = now();
    opts.refresh();
  };

  const arm = (at: number) => {
    if (disposed) {
      return;
    }
    if (dueAt !== null) {
      if (dueAt <= at) {
        return;
      }
      clearTimer(timer);
    }
    dueAt = at;
    timer = setTimer(fire, Math.max(0, at - now()));
  };

  return {
    soon(delayMs) {
      arm(now() + delayMs);
    },
    paced() {
      arm(Math.max(now() + settleMs, lastReadAt + gapMs));
    },
    dispose() {
      disposed = true;
      if (dueAt !== null) {
        clearTimer(timer);
      }
      timer = null;
      dueAt = null;
    },
  };
}
