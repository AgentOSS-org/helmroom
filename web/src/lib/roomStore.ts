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
  /** Messages sent from here that the daemon has not confirmed yet. `messages` never holds one of them. */
  readonly pending: readonly ChatMessage[];
  /** What the room shows: its messages, and the unconfirmed ones below them. */
  readonly shown: readonly ChatMessage[];
  readonly bytes: number;
  /** True while a page of older messages is being read. */
  readonly loadingOlder: boolean;
}

type Listener = () => void;

const NONE: readonly ChatMessage[] = [];

export interface RoomStore {
  /** The room's messages, or null when none have been read or they were let go. */
  get(roomKey: string): RoomChat | null;
  /** Replaces the room's messages. Its unconfirmed messages stay as they are unless new ones are given. */
  put(roomKey: string, page: ChatPage, pending?: readonly ChatMessage[]): void;
  /** Shows a message that is being sent, at once. */
  say(roomKey: string, message: ChatMessage): void;
  /** Takes back a message that could not be sent. */
  unsay(roomKey: string, messageId: string): void;
  setLoadingOlder(roomKey: string, loading: boolean): void;
  /** Says which room is on screen. That room is never let go; the one it replaces is cut to the limits. */
  open(roomKey: string): void;
  /** Says which rooms are drawn, on screen or out of sight. They are not let go either. */
  keep(roomKeys: readonly string[]): void;
  /** Whether the room is on screen or still drawn out of sight. */
  isKept(roomKey: string): boolean;
  /** The rooms held now. */
  keys(): string[];
  /** Runs `change`, and tells whoever draws a room about it once, however often the room changed. */
  batch(change: () => void): void;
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
  let keptKeys: ReadonlySet<string> = new Set();
  let total = 0;
  let batches = 0;
  const changedInBatch = new Set<string>();

  function sized(
    page: ChatPage,
    pending: readonly ChatMessage[],
    loadingOlder: boolean,
  ): RoomChat {
    let bytes = 0;
    for (const message of page.messages) {
      bytes += messageBytes(message);
    }
    for (const message of pending) {
      bytes += messageBytes(message);
    }
    return {
      messages: page.messages,
      hasMore: page.hasMore,
      pending,
      shown: pending.length === 0 ? page.messages : [...page.messages, ...pending],
      bytes,
      loadingOlder,
    };
  }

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
    return sized(
      { messages: room.messages.slice(from), hasMore: true },
      room.pending,
      room.loadingOlder,
    );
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
      if (key !== openKey && !keptKeys.has(key)) {
        set(key, null);
      }
    }
  }

  function tell(roomKey: string): void {
    if (batches > 0) {
      changedInBatch.add(roomKey);
      return;
    }
    for (const listener of Array.from(listeners.get(roomKey) ?? [])) {
      listener();
    }
  }

  function change(roomKey: string, room: RoomChat): void {
    set(roomKey, roomKey === openKey ? room : cut(room));
    letGoOldest();
    tell(roomKey);
  }

  return {
    get: (roomKey) => rooms.get(roomKey) ?? null,
    put(roomKey, page, pending) {
      if (roomKey === "") {
        return;
      }
      const held = rooms.get(roomKey);
      const waiting = pending ?? held?.pending ?? NONE;
      if (
        held &&
        held.messages === page.messages &&
        held.hasMore === page.hasMore &&
        held.pending === waiting
      ) {
        return;
      }
      change(roomKey, sized(page, waiting, held?.loadingOlder ?? false));
    },
    say(roomKey, message) {
      if (roomKey === "") {
        return;
      }
      const held = rooms.get(roomKey);
      // why: a room whose first read is still under way shows the message too, and may well have older ones
      const page = held ?? { messages: NONE, hasMore: true };
      change(
        roomKey,
        sized(page, [...(held?.pending ?? NONE), message], held?.loadingOlder ?? false),
      );
    },
    unsay(roomKey, messageId) {
      const held = rooms.get(roomKey);
      const left = held?.pending.filter((m) => m.id !== messageId);
      if (held && left && left.length !== held.pending.length) {
        change(roomKey, sized(held, left.length === 0 ? NONE : left, held.loadingOlder));
      }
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
    keep(roomKeys) {
      keptKeys = new Set(roomKeys);
      letGoOldest();
    },
    isKept: (roomKey) => roomKey === openKey || keptKeys.has(roomKey),
    keys: () => Array.from(rooms.keys()),
    batch(run) {
      batches += 1;
      try {
        run();
      } finally {
        batches -= 1;
        if (batches === 0) {
          const changed = Array.from(changedInBatch);
          changedInBatch.clear();
          changed.forEach(tell);
        }
      }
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
