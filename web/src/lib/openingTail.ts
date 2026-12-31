import { startTransition, useCallback, useRef, useState } from "react";

/**
 * How many of its newest messages the first frame of a room draws.
 * why: these fill the screen, and a room of long messages drawn whole takes several frames; the rest follow above, out of sight
 */
export const OPENING_ROWS = 10;

/** A room of this many messages or fewer is drawn whole: leaving out a few saves less than a second draw costs. */
export const OPENING_WHOLE_ROWS = 15;

/** The part of a list that says whether its rows reach past the edge of the screen. */
interface ListHeight {
  readonly scrollHeight: number;
  readonly clientHeight: number;
}

export interface OpeningTailOptions {
  readonly roomKey: string;
  /** How many messages the thread has, or 0 while they are being read. */
  readonly total: number;
  /** How many of the newest ones the room shows once it is open. */
  readonly count: number;
  /** True while the reader is further up in the room, whose place in it must be there at once. */
  readonly held: boolean;
}

export interface OpeningTail {
  /** How many of the newest messages to draw now. */
  readonly count: number;
  /** True while more than those are still to be drawn. */
  readonly partial: boolean;
  /** Call it in a layout effect, once the rows are on the page. Returns what the effect must return. */
  readonly settle: (list: ListHeight | null) => (() => void) | undefined;
}

/**
 * Opens a room with its newest few messages, and draws the others right after the first frame. A room
 * that was opened stays whole for as long as it is kept drawn.
 */
export function useOpeningTail({ roomKey, total, count, held }: OpeningTailOptions): OpeningTail {
  const [wholeRoom, setWholeRoom] = useState<string | null>(null);
  // why: a room whose messages were all drawn at once is noted without drawing it again
  const drawnWholeRef = useRef<string | null>(null);
  const isWhole = held || wholeRoom === roomKey || drawnWholeRef.current === roomKey;
  const partial = !isWhole && Math.min(total, count) > OPENING_WHOLE_ROWS;
  const hasRows = total > 0;

  const settle = useCallback(
    (list: ListHeight | null) => {
      if (!partial) {
        if (hasRows) {
          drawnWholeRef.current = roomKey;
        }
        return undefined;
      }
      if (list && list.clientHeight > 0 && list.scrollHeight <= list.clientHeight) {
        // why: short messages that leave part of the screen empty would be pushed down by the ones above them, so those are drawn before anything is shown
        setWholeRoom(roomKey);
        return undefined;
      }
      const frame = window.requestAnimationFrame(() => {
        startTransition(() => setWholeRoom(roomKey));
      });
      return () => window.cancelAnimationFrame(frame);
    },
    [partial, roomKey, hasRows],
  );

  return { count: partial ? OPENING_ROWS : count, partial, settle };
}
