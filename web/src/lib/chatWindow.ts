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

/** Most messages drawn at once while the reader is further up; older and newer ones wait at either end. */
export const CHAT_WINDOW_MAX = 300;

/** How many newer messages come back per step while the reader scrolls down again. */
export const CHAT_WINDOW_NEWER_STEP = CHAT_WINDOW_TAIL_MAX;

/** Which messages of a room are drawn: from `start` up to, and without, `end`. */
export interface ChatWindow {
  readonly start: number;
  readonly end: number;
}

/**
 * The part of a room to draw. `pinnedStart` is where the first drawn message sits while it is held in
 * place, or -1 to show the latest `requestedCount`. Never more than `CHAT_WINDOW_MAX` messages.
 */
export function chatWindowOf(
  total: number,
  pinnedStart: number,
  requestedCount: number,
): ChatWindow {
  const start =
    pinnedStart >= 0 ? pinnedStart : Math.max(0, total - Math.min(requestedCount, CHAT_WINDOW_MAX));
  return { start, end: Math.min(total, start + CHAT_WINDOW_MAX) };
}

/** Where the drawn part starts after one step back into older messages. */
export function olderWindowStart(view: ChatWindow, step = CHAT_WINDOW_STEP): number {
  return Math.max(0, view.start - step);
}

/** Where the drawn part starts after one step towards the messages left out at its end. */
export function newerWindowStart(
  view: ChatWindow,
  total: number,
  step = CHAT_WINDOW_NEWER_STEP,
): number {
  return Math.min(Math.max(0, total - CHAT_WINDOW_MAX), view.start + step);
}
