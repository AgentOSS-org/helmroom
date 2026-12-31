import type { ChatMessage, SseEventPayload } from "../api/types";
import { mergeNewest, reconcileChatMessages, type ChatPage } from "./chatMerge";
import type { RoomStore } from "./roomStore";

/** How many messages a room is opened with. */
export const CHAT_PAGE_SIZE = 60;

/** How many of the newest messages are read when something was said in a room that is already loaded. */
export const CHAT_TAIL_SIZE = 8;

export interface RoomRef {
  readonly missionId: string;
  /** Null in the Captain's own room. */
  readonly workerId: string | null;
}

export function roomKeyOf(room: RoomRef): string {
  return `${room.missionId}:${room.workerId ?? "captain"}`;
}

/**
 * How far back a read goes. `tail` brings news, `cards` reaches back to the oldest card a page would
 * hold, since a card changes where it stands, and `page` reads a whole page whatever is held.
 */
export type ChatReach = "tail" | "cards" | "page";

const REACH_ORDER: Readonly<Record<ChatReach, number>> = { tail: 0, cards: 1, page: 2 };

/** How many messages to ask for, given the ones already held. */
export function chatReadSize(held: ChatPage | null, reach: ChatReach): number {
  // why: a room cut down in the cache, or never read, has too few messages to fill the screen
  if (!held || reach === "page" || (held.hasMore && held.messages.length < CHAT_PAGE_SIZE)) {
    return CHAT_PAGE_SIZE;
  }
  if (reach === "tail") {
    return CHAT_TAIL_SIZE;
  }
  const newest = held.messages.slice(-CHAT_PAGE_SIZE);
  const firstCard = newest.findIndex((m) => m.card);
  return firstCard === -1 ? CHAT_TAIL_SIZE : Math.max(CHAT_TAIL_SIZE, newest.length - firstCard);
}

export interface ChatReaderOptions {
  readonly store: RoomStore;
  readonly read: (
    room: RoomRef,
    limit: number,
  ) => Promise<{ readonly messages: readonly ChatMessage[]; readonly has_more?: boolean }>;
  /** Whether the room is still the one on screen; a room that is not needs no second read. */
  readonly isOpen: (roomKey: string) => boolean;
}

export interface ChatReader {
  /**
   * Brings a room up to date. At most one read per room is under way: a call that comes during one asks
   * for a single further read when it ends, and is answered by that one.
   */
  refresh(room: RoomRef, reach?: ChatReach): Promise<void>;
}

export function createChatReader(opts: ChatReaderOptions): ChatReader {
  interface Flight {
    next: ChatReach | null;
    done: Promise<void>;
  }
  const flights = new Map<string, Flight>();

  async function readOnce(room: RoomRef, roomKey: string, reach: ChatReach): Promise<void> {
    const limit = chatReadSize(opts.store.get(roomKey), reach);
    const res = await opts.read(room, limit);
    const page: ChatPage = {
      messages: res.messages,
      hasMore: res.has_more ?? res.messages.length >= limit,
    };
    // why: older messages may have been put in front while this read was under way
    const held = opts.store.get(roomKey);
    if (!held) {
      opts.store.put(roomKey, page);
      return;
    }
    const merged = mergeNewest(held, page);
    if (merged) {
      opts.store.put(roomKey, merged);
      return;
    }
    if (limit < CHAT_PAGE_SIZE) {
      await readOnce(room, roomKey, "page");
      return;
    }
    // why: more was said than one page holds, so what is held is older than a gap nobody could see; start again from this page
    opts.store.put(roomKey, {
      messages: reconcileChatMessages(held.messages, page.messages),
      hasMore: page.hasMore,
    });
  }

  return {
    refresh(room, reach = "tail") {
      const roomKey = roomKeyOf(room);
      const flying = flights.get(roomKey);
      if (flying) {
        if (flying.next === null || REACH_ORDER[reach] > REACH_ORDER[flying.next]) {
          flying.next = reach;
        }
        return flying.done;
      }
      const flight: Flight = { next: null, done: Promise.resolve() };
      flights.set(roomKey, flight);
      flight.done = (async () => {
        try {
          let current: ChatReach | null = reach;
          while (current !== null) {
            await readOnce(room, roomKey, current);
            current = opts.isOpen(roomKey) ? flight.next : null;
            flight.next = null;
          }
        } finally {
          flights.delete(roomKey);
        }
      })();
      return flight.done;
    },
  };
}

export interface OpenRoom extends RoomRef {
  /** The name of whoever the room belongs to. */
  readonly agentName: string | null;
}

/**
 * Whether a chat event can have changed the open room.
 * An event names the room a message went to. The room of the agent that sent it gets a copy too, and no
 * event of its own says so, which shows only in who the event says acted.
 */
export function chatEventTouchesRoom(ev: SseEventPayload | null, room: OpenRoom): boolean {
  if (!ev?.mission_id) {
    return true;
  }
  if (ev.mission_id === room.missionId && (ev.worker_id ?? null) === room.workerId) {
    return true;
  }
  if (ev.actor_type === "operator") {
    // why: a word from the human into a conversation of two agents goes to both rooms and names one of them
    return (ev.summary ?? "").startsWith("Admin -> ");
  }
  const actor = ev.actor_id ?? "";
  if (actor === "") {
    return false;
  }
  if (room.workerId === null) {
    return (
      ev.actor_type === "captain" &&
      (actor === `captain:${room.missionId}` || actor === room.agentName)
    );
  }
  return (
    ev.actor_type === "worker" && (actor === `worker:${room.workerId}` || actor === room.agentName)
  );
}
