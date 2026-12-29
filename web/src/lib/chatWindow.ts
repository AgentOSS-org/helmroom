/** How many more messages each step back through a room's history shows. */
export const CHAT_WINDOW_STEP = 25;

/** Most messages kept drawn once the reader is back at the latest one. */
export const CHAT_WINDOW_TAIL_MAX = 75;

/**
 * How many of the latest messages stay drawn once the reader is back at the bottom of a room.
 * `shownCount` is what is drawn now, `requestedCount` what the reader last asked to see, and `pinned`
 * whether the first drawn message was being held in place while they read older ones.
 */
export function tailCountAtBottom(
  shownCount: number,
  requestedCount: number,
  pinned: boolean,
): number {
  const wanted = pinned ? shownCount : requestedCount;
  return Math.min(CHAT_WINDOW_TAIL_MAX, Math.max(CHAT_WINDOW_STEP, wanted));
}
