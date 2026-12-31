import { useCallback, useSyncExternalStore } from "react";

// why: each room keeps its own open popovers, window and place in the list, looked up by room as it is
// drawn; opening another room then needs no round of resets, which would draw the room a second time

type Listener = () => void;
type Fields = Map<string, unknown>;

/** Stands for all rooms at once, for a value they share, such as how wide a panel in them is. */
export const EVERY_ROOM = "*";

/** Most rooms whose state is kept. */
const MAX_ROOMS = 80;

const rooms = new Map<string, Fields>();
const listeners = new Map<string, Set<Listener>>();

function fieldsOf(roomKey: string): Fields {
  let fields = rooms.get(roomKey);
  if (!fields) {
    fields = new Map();
    rooms.set(roomKey, fields);
    for (const key of rooms.keys()) {
      if (rooms.size <= MAX_ROOMS) {
        break;
      }
      if (key !== roomKey && key !== EVERY_ROOM && !listeners.has(key)) {
        rooms.delete(key);
      }
    }
  }
  return fields;
}

export function getRoomUi<T>(roomKey: string, field: string, initial: T): T {
  const fields = rooms.get(roomKey);
  return fields?.has(field) ? (fields.get(field) as T) : initial;
}

/** Sets one field of one room, and tells whoever shows that room when the value changed. */
export function setRoomUi<T>(roomKey: string, field: string, value: T): void {
  const fields = fieldsOf(roomKey);
  if (fields.has(field) && Object.is(fields.get(field), value)) {
    return;
  }
  fields.set(field, value);
  for (const listener of Array.from(listeners.get(roomKey) ?? [])) {
    listener();
  }
}

/**
 * Forgets fields of a room that has just been left, such as a message about something that failed there.
 * Nobody is told: whoever showed the room now shows another.
 */
export function dropRoomUi(roomKey: string, fields: readonly string[]): void {
  const held = rooms.get(roomKey);
  if (held) {
    for (const field of fields) {
      held.delete(field);
    }
  }
}

/** Forgets every room, for when the console closes. */
export function resetRoomUi(): void {
  rooms.clear();
}

function subscribeRoomUi(roomKey: string, listener: Listener): () => void {
  let set = listeners.get(roomKey);
  if (!set) {
    set = new Set();
    listeners.set(roomKey, set);
  }
  set.add(listener);
  return () => {
    const cur = listeners.get(roomKey);
    cur?.delete(listener);
    if (cur?.size === 0) {
      listeners.delete(roomKey);
    }
  };
}

/**
 * Like `useState`, with one value per room: showing another room shows that room's value in the same draw.
 * The setter belongs to the room it was made for, so an answer that comes after the reader has moved on
 * changes the room it was asked in. `initial` must be a plain value, or an object made once.
 */
export function useRoomUi<T>(
  roomKey: string,
  field: string,
  initial: T,
): readonly [T, (next: T | ((prev: T) => T)) => void] {
  const subscribe = useCallback(
    (onChange: Listener) => subscribeRoomUi(roomKey, onChange),
    [roomKey],
  );
  const read = useCallback(() => getRoomUi(roomKey, field, initial), [roomKey, field, initial]);
  const value = useSyncExternalStore(subscribe, read, () => initial);
  const set = useCallback(
    (next: T | ((prev: T) => T)) => {
      setRoomUi(
        roomKey,
        field,
        typeof next === "function"
          ? (next as (prev: T) => T)(getRoomUi(roomKey, field, initial))
          : next,
      );
    },
    [roomKey, field, initial],
  );
  return [value, set];
}
