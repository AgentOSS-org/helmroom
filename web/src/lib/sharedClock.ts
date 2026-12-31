import { useCallback, useSyncExternalStore } from "react";
import {
  CHAT_HEADER_LANE,
  createLaneListeners,
  pageLanes,
  type PaintLane,
} from "./paintLanes";

// why: the room's running times used to tick on a timer each, so one second brought two or three frames at
// odd moments; on one clock they turn over together, each in the frame of its own part of the page

const TICK_MS = 1000;

const listeners = createLaneListeners(pageLanes, 32);
const slots = new Set<number>();
let timer: ReturnType<typeof setInterval> | null = null;
let ticks = 0;

function subscribeClock(lane: PaintLane, listener: () => void): () => void {
  const slot = listeners.add(lane, listener);
  slots.add(slot);
  if (timer === null) {
    timer = setInterval(() => {
      ticks += 1;
      for (const each of slots) {
        listeners.mark(each);
      }
      listeners.send();
    }, TICK_MS);
  }
  return () => {
    slots.delete(slot);
    listeners.remove(slot);
    if (slots.size === 0 && timer !== null) {
      clearInterval(timer);
      timer = null;
    }
  };
}

const NO_SUBSCRIPTION = (): (() => void) => () => {};

/**
 * The time in milliseconds, for something that shows how long ago or how long still.
 * Draws the caller again every `everySecs` seconds; 0 leaves it alone.
 */
export function useNowMs(everySecs: number, lane: PaintLane = CHAT_HEADER_LANE): number {
  const running = everySecs > 0;
  const subscribe = useCallback(
    (onChange: () => void) => subscribeClock(lane, onChange),
    [lane],
  );
  const read = useCallback(
    () => (running ? Math.floor(ticks / everySecs) : 0),
    [running, everySecs],
  );
  useSyncExternalStore(running ? subscribe : NO_SUBSCRIPTION, read, () => 0);
  return Date.now();
}
