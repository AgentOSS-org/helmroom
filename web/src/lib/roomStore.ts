import { useCallback, useSyncExternalStore } from "react";
import type { ChatMessage } from "../api/types";
import type { ChatPage } from "./chatMerge";

// why: a room's messages live here and not in the console's own state, so opening a room draws it once,
// with its messages already there, and a new message draws the room and nothing around it

/** What one room's messages may take, and all rooms together. The room on screen is not cut while it is open. */
export interface RoomStoreLimits {
  readonly totalBytes: number;
  readonly roomBytes: number;
  readonly roomMessages: number;
}

export const ROOM_STORE_LIMITS: RoomStoreLimits = {
  totalBytes: 8 * 1024 * 1024,
  roomBytes: 2 * 1024 * 1024,
  roomMessages: 256,
};

/** About what one message takes in memory: two bytes a character, and its other fields. */
export function messageBytes(message: ChatMessage): number {
  return 2 * message.body.length + 256;
}

export interface RoomChat extends ChatPage {
  readonly bytes: number;
  /** True while a page of older messages is being read. */
  readonly loadingOlder: boolean;
}

type Listener = () => void;

export interface RoomStore {
  /** The room's messages, or null when none have been read or they were let go. */
  get(roomKey: string): RoomChat | null;
  put(roomKey: string, page: ChatPage): void;
  setLoadingOlder(roomKey: string, loading: boolean): void;
  /** Says which room is on screen. That room is never let go; the one it replaces is cut to the limits. */
  open(roomKey: string): void;
  forget(matches: (roomKey: string) => boolean): void;
  subscribe(roomKey: string, listener: Listener): () => void;
  readonly bytes: number;
  readonly size: number;
}

export function createRoomStore(limits: RoomStoreLimits = ROOM_STORE_LIMITS): RoomStore {
  // why: a Map keeps insertion order, so putting a room back in at the end marks it as the one used last
  const rooms = new Map<string, RoomChat>();
  const listeners = new Map<string, Set<Listener>>();
  let openKey = "";
  let total = 0;

  /** Keeps the newest messages that fit in one room's limits, or null when not even the newest fits. */
  function cut(room: RoomChat): RoomChat | null {
    if (room.bytes <= limits.roomBytes && room.messages.length <= limits.roomMessages) {
      return room;
    }
    let from = room.messages.length;
    let bytes = 0;
    while (from > 0 && room.messages.length - from < limits.roomMessages) {
      const next = bytes + messageBytes(room.messages[from - 1]!);
      if (next > limits.roomBytes) {
        break;
      }
      bytes = next;
      from -= 1;
    }
    if (from === room.messages.length) {
      return null;
    }
    return { ...room, messages: room.messages.slice(from), hasMore: true, bytes };
  }

  function set(roomKey: string, room: RoomChat | null): void {
    total -= rooms.get(roomKey)?.bytes ?? 0;
    rooms.delete(roomKey);
    if (room) {
      rooms.set(roomKey, room);
      total += room.bytes;
    }
  }

  function letGoOldest(): void {
    for (const key of rooms.keys()) {
      if (total <= limits.totalBytes) {
        return;
      }
      if (key !== openKey) {
        set(key, null);
      }
    }
  }

  function tell(roomKey: string): void {
    for (const listener of Array.from(listeners.get(roomKey) ?? [])) {
      listener();
    }
  }

  return {
    get: (roomKey) => rooms.get(roomKey) ?? null,
    put(roomKey, page) {
      if (roomKey === "") {
        return;
      }
      const held = rooms.get(roomKey);
      if (held && held.messages === page.messages && held.hasMore === page.hasMore) {
        return;
      }
      let bytes = 0;
      for (const message of page.messages) {
        bytes += messageBytes(message);
      }
      const room: RoomChat = {
        messages: page.messages,
        hasMore: page.hasMore,
        bytes,
        loadingOlder: held?.loadingOlder ?? false,
      };
      set(roomKey, roomKey === openKey ? room : cut(room));
      letGoOldest();
      tell(roomKey);
    },
    setLoadingOlder(roomKey, loading) {
      const held = rooms.get(roomKey);
      if (held && held.loadingOlder !== loading) {
        rooms.set(roomKey, { ...held, loadingOlder: loading });
        tell(roomKey);
      }
    },
    open(roomKey) {
      if (roomKey === openKey) {
        return;
      }
      const left = openKey;
      openKey = roomKey;
      const leftRoom = rooms.get(left);
      if (leftRoom) {
        set(left, cut(leftRoom));
      }
      const opened = rooms.get(roomKey);
      if (opened) {
        set(roomKey, opened);
      }
      letGoOldest();
    },
    forget(matches) {
      for (const key of Array.from(rooms.keys())) {
        if (matches(key)) {
          set(key, null);
          tell(key);
        }
      }
    },
    subscribe(roomKey, listener) {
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
    },
    get bytes() {
      return total;
    },
    get size() {
      return rooms.size;
    },
  };
}

/** One room's messages. Another room's messages never draw the caller. */
export function useRoomChat(store: RoomStore, roomKey: string): RoomChat | null {
  const subscribe = useCallback(
    (onChange: Listener) => store.subscribe(roomKey, onChange),
    [store, roomKey],
  );
  const read = useCallback(() => store.get(roomKey), [store, roomKey]);
  return useSyncExternalStore(subscribe, read, () => null);
}
