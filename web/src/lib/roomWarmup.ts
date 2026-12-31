import { isInteracting } from "./typingPause";

/** How long the pointer rests on a room's row before the room is read. */
export const WARM_HOVER_MS = 60;

/** How many of the most recently active Captains are read once the console has settled. */
export const WARM_CAPTAINS = 24;

/** The attribute that names, on a row, the room the row opens. */
export const WARM_ROOM_ATTRIBUTE = "data-warm-room";

interface PointerSource {
  addEventListener(type: string, listener: (e: Event) => void, opts?: { passive: boolean }): void;
  removeEventListener(type: string, listener: (e: Event) => void): void;
}

export interface WarmWatchOptions {
  readonly hoverMs?: number;
  readonly setTimer?: (run: () => void, ms: number) => unknown;
  readonly clearTimer?: (handle: unknown) => void;
}

function roomUnder(target: unknown): string | null {
  const row = (target as Element | null)?.closest?.(`[${WARM_ROOM_ATTRIBUTE}]`);
  return row?.getAttribute(WARM_ROOM_ATTRIBUTE) ?? null;
}

/**
 * Calls `warm` with the room whose row the pointer presses, or rests on for a moment, so its messages
 * are there by the time the click opens it. Returns a function that stops the watch.
 * why: a press comes about a tenth of a second before its click, and the daemon answers sooner than that
 */
export function watchRoomRows(
  page: PointerSource,
  warm: (roomKey: string) => void,
  opts: WarmWatchOptions = {},
): () => void {
  const hoverMs = opts.hoverMs ?? WARM_HOVER_MS;
  const setTimer = opts.setTimer ?? ((run, ms) => setTimeout(run, ms));
  const clearTimer =
    opts.clearTimer ?? ((handle) => clearTimeout(handle as ReturnType<typeof setTimeout>));
  let over: string | null = null;
  let timer: unknown = null;

  const forget = () => {
    if (timer !== null) {
      clearTimer(timer);
      timer = null;
    }
  };
  const onOver = (e: Event) => {
    const roomKey = roomUnder(e.target);
    if (roomKey === over) {
      return;
    }
    over = roomKey;
    forget();
    if (roomKey !== null) {
      timer = setTimer(() => {
        timer = null;
        warm(roomKey);
      }, hoverMs);
    }
  };
  const onDown = (e: Event) => {
    const roomKey = roomUnder(e.target);
    if (roomKey !== null) {
      forget();
      warm(roomKey);
    }
  };
  page.addEventListener("pointerover", onOver, { passive: true });
  page.addEventListener("pointerdown", onDown, { passive: true });
  return () => {
    forget();
    page.removeEventListener("pointerover", onOver);
    page.removeEventListener("pointerdown", onDown);
  };
}

/** The Captains worth reading ahead: the most recently active ones, without the one on screen. */
export function captainsToWarm(
  missions: readonly { readonly id: string; readonly updated_at: number }[],
  openMissionId: string | null,
  count: number = WARM_CAPTAINS,
): readonly string[] {
  return missions
    .filter((m) => m.id !== openMissionId)
    .sort((a, b) => b.updated_at - a.updated_at)
    .slice(0, count)
    .map((m) => m.id);
}

/** Resolves when the page has a moment to spare and the reader is neither typing nor scrolling. */
export function whenIdle(): Promise<void> {
  return new Promise((resolve) => {
    const look = () => {
      if (isInteracting()) {
        setTimeout(look, 250);
      } else {
        resolve();
      }
    };
    // why: WebKitGTK has no idle callback, and a short pause does nearly as well there
    if (typeof requestIdleCallback === "function") {
      requestIdleCallback(look, { timeout: 2_000 });
    } else {
      setTimeout(look, 60);
    }
  });
}

/** Runs `warm` for each item, one after another with a pause before each, until `stop` answers true. */
export async function warmInTurn(
  items: readonly string[],
  warm: (item: string) => Promise<void>,
  stop: () => boolean,
  idle: () => Promise<void> = whenIdle,
): Promise<void> {
  for (const item of items) {
    await idle();
    if (stop()) {
      return;
    }
    await warm(item);
  }
}
