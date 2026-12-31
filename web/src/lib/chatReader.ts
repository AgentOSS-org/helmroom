import type { ChatMessage, SseEventPayload } from "../api/types";
import { insertMessage, mergeNewest, reconcileChatMessages, type ChatPage } from "./chatMerge";
import { messageRowKey, settlePending } from "./pendingChat";
import type { RoomStore } from "./roomStore";

/** How many messages a whole page holds, read when many may have been missed. */
export const CHAT_PAGE_SIZE = 60;

/**
 * How many messages a room nothing is held of is opened with.
 * why: these fill several screens, and half a page is read and drawn in half the time; scrolling up brings older ones
 */
export const CHAT_OPEN_SIZE = 30;

/** How many messages of a room are read ahead. A room that holds this many opens with no read of its own. */
export const CHAT_WARM_SIZE = 25;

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
 * How far back a read goes. `check` asks for whatever is newer than what is held, `tail` does too, and
 * looks again when nothing is although an event said something was. `cards` reaches back to the oldest
 * card a page would hold, since a card changes where it stands, and `page` reads a whole page whatever
 * is held.
 */
export type ChatReach = "check" | "tail" | "cards" | "page";

const REACH_ORDER: Readonly<Record<ChatReach, number>> = { check: 0, tail: 1, cards: 2, page: 3 };

/** Whether a room is held with enough messages to open it. One cut down in the cache may have too few to fill the screen. */
export function holdsEnough(held: ChatPage | null): held is ChatPage {
  return (
    held !== null &&
    held.messages.length > 0 &&
    (!held.hasMore || held.messages.length >= CHAT_WARM_SIZE)
  );
}

/**
 * How many of the newest messages to ask for, given the ones already held. `openSize` is for a room of
 * which too few are held.
 */
export function chatReadSize(
  held: ChatPage | null,
  reach: ChatReach,
  openSize = CHAT_OPEN_SIZE,
): number {
  if (reach === "page") {
    return CHAT_PAGE_SIZE;
  }
  if (!holdsEnough(held)) {
    return openSize;
  }
  if (reach !== "cards") {
    return CHAT_TAIL_SIZE;
  }
  const newest = held.messages.slice(-CHAT_PAGE_SIZE);
  const firstCard = newest.findIndex((m) => m.card);
  return firstCard === -1 ? CHAT_TAIL_SIZE : Math.max(CHAT_TAIL_SIZE, newest.length - firstCard);
}

/** What one read asks the daemon for: the newest messages, or with `afterId` the ones after that message. */
export interface ChatAsk {
  readonly limit: number;
  readonly afterId?: string;
}

export interface ChatReaderOptions {
  readonly store: RoomStore;
  readonly read: (
    room: RoomRef,
    ask: ChatAsk,
  ) => Promise<{ readonly messages: readonly ChatMessage[]; readonly has_more?: boolean }>;
  /** Whether the room is still the one on screen; a room that is not needs no second read. */
  readonly isOpen: (roomKey: string) => boolean;
}

export interface ChatReader {
  /**
   * Brings a room up to date. At most one read per room is under way: a call that comes during one asks
   * for a single further read when it ends, and is answered by that one. `openSize` is how many messages
   * to read of a room of which too few are held.
   */
  refresh(room: RoomRef, reach?: ChatReach, openSize?: number): Promise<void>;
  /**
   * Puts a message that arrived whole into its room, with no read. Returns false when the room is
   * neither held nor being read, so nobody needs the message now.
   */
  add(roomKey: string, message: ChatMessage): boolean;
  /** The daemon confirmed a message sent from here: its row stays, and shows the message as the daemon has it. */
  confirm(roomKey: string, pendingId: string, message: ChatMessage): void;
  /**
   * Something changed in these rooms that did not come along, so their next read reaches back to what
   * was held until now. Without `matches` it is every room, as after a gap in the live events.
   */
  missed(what: "messages" | "cards", matches?: (roomKey: string) => boolean): void;
  /** How far the read of a room that has just come on screen must reach. */
  reachOnOpen(roomKey: string): ChatReach;
  /** Whether the room is held with nothing known to be missing from it, so reading it ahead would bring nothing. */
  isCurrent(roomKey: string): boolean;
}

/** What is known to be wrong with a held room. */
interface Mark {
  /** True when a message is missing after `after`; a null `after` means no telling where. */
  readonly missed: boolean;
  readonly after: string | null;
  readonly cards: boolean;
}

export function createChatReader(opts: ChatReaderOptions): ChatReader {
  interface Flight {
    next: ChatReach | null;
    done: Promise<void>;
    /** Messages that arrived on their own while the read was under way; the answer may lack them. */
    readonly arrived: Map<string, ChatMessage>;
  }
  const { store } = opts;
  const flights = new Map<string, Flight>();
  const marks = new Map<string, Mark>();
  // why: an older daemon ignores the cursor, and is then asked for a few of the newest messages as before
  let cursorWorks = true;

  /** Lays an answer over the held room, or returns false when messages may be missing in between. */
  function land(
    roomKey: string,
    arrived: ReadonlyMap<string, ChatMessage>,
    merge: (held: ChatPage) => ChatPage | null,
  ): boolean {
    const held = store.get(roomKey);
    const before = held?.messages ?? [];
    // why: older messages may have been put in front while the read was under way, and new ones behind that it could not know of
    const merged = merge({
      messages: arrived.size === 0 ? before : before.filter((m) => !arrived.has(m.id)),
      hasMore: held?.hasMore ?? false,
    });
    if (!merged) {
      return false;
    }
    let messages = merged.messages;
    for (const message of arrived.values()) {
      messages = insertMessage(messages, message);
    }
    const next = settlePending(held?.pending ?? [], before, reconcileChatMessages(before, messages));
    store.put(roomKey, { messages: next.messages, hasMore: merged.hasMore }, held ? next.pending : undefined);
    return true;
  }

  /**
   * Reads the newest messages. `gapAfter` is given when messages are missing after it although later
   * ones are held; null means there is no telling after which.
   */
  async function readPage(
    room: RoomRef,
    flight: Flight,
    limit: number,
    gapAfter?: string | null,
  ): Promise<void> {
    const roomKey = roomKeyOf(room);
    const res = await opts.read(room, { limit });
    const page: ChatPage = {
      messages: res.messages,
      hasMore: res.has_more ?? res.messages.length >= limit,
    };
    const joins =
      gapAfter === undefined || !page.hasMore || page.messages.some((m) => m.id === gapAfter);
    if (joins && land(roomKey, flight.arrived, (held) => mergeNewest(held, page))) {
      return;
    }
    if (limit < CHAT_PAGE_SIZE) {
      await readPage(room, flight, CHAT_PAGE_SIZE);
      return;
    }
    // why: more was said than one page holds, so what is held is older than a gap nobody could see; start again from this page
    land(roomKey, flight.arrived, () => page);
  }

  async function readOnce(
    room: RoomRef,
    flight: Flight,
    reach: ChatReach,
    openSize: number,
  ): Promise<void> {
    const roomKey = roomKeyOf(room);
    const held = store.get(roomKey);
    const mark = marks.get(roomKey);
    const wanted: ChatReach = mark?.cards && reach !== "page" ? "cards" : reach;
    const size = chatReadSize(held, wanted, openSize);
    const newest = held?.messages[held.messages.length - 1]?.id;
    const after = mark?.missed ? mark.after : newest;
    const gapAfter = after === newest ? undefined : (after ?? null);
    // why: whatever is noted from here on may be too late for the answer, and must outlive it
    marks.delete(roomKey);
    flight.arrived.clear();
    try {
      if (
        !cursorWorks ||
        wanted === "cards" ||
        wanted === "page" ||
        !holdsEnough(held) ||
        !after ||
        !held.messages.some((m) => m.id === after)
      ) {
        await readPage(room, flight, gapAfter === undefined ? size : CHAT_PAGE_SIZE, gapAfter);
        return;
      }
      const res = await opts.read(room, { limit: CHAT_PAGE_SIZE, afterId: after });
      if (res.messages.some((m) => m.id === after)) {
        cursorWorks = false;
        const page: ChatPage = { messages: res.messages, hasMore: res.has_more ?? false };
        if (!land(roomKey, flight.arrived, (cur) => mergeNewest(cur, page))) {
          await readPage(room, flight, CHAT_PAGE_SIZE, gapAfter);
        }
        return;
      }
      if (res.has_more) {
        await readPage(room, flight, CHAT_PAGE_SIZE, gapAfter);
        return;
      }
      if (res.messages.length === 0 && (reach === "tail" || mark?.missed)) {
        // why: two messages of the same second can be stored out of order, and then the late one sorts before the newest held one
        await readPage(room, flight, CHAT_TAIL_SIZE);
        return;
      }
      land(roomKey, flight.arrived, (cur) => ({
        messages: res.messages.reduce(insertMessage, cur.messages),
        hasMore: cur.hasMore,
      }));
    } catch (eObj) {
      if (mark) {
        const since = marks.get(roomKey);
        marks.set(roomKey, {
          missed: mark.missed || (since?.missed ?? false),
          after: mark.missed ? mark.after : (since?.after ?? null),
          cards: mark.cards || (since?.cards ?? false),
        });
      }
      throw eObj;
    }
  }

  function add(roomKey: string, message: ChatMessage, pendingId: string | null): boolean {
    const flight = flights.get(roomKey);
    flight?.arrived.set(message.id, message);
    const held = store.get(roomKey);
    if (!held) {
      return flight !== undefined;
    }
    const mine = pendingId === null ? undefined : held.pending.find((m) => m.id === pendingId);
    const incoming = mine ? { ...message, client_key: messageRowKey(mine) } : message;
    const isNew = !held.messages.some((m) => m.id === message.id);
    const inserted = insertMessage(held.messages, incoming);
    if (mine) {
      // why: when an event brought the message first, that one took the row over, and only the waiting row is left to go
      store.put(
        roomKey,
        { messages: inserted, hasMore: held.hasMore },
        held.pending.filter((m) => m !== mine),
      );
      return true;
    }
    const next = isNew
      ? settlePending(held.pending, held.messages, inserted)
      : { messages: inserted, pending: held.pending };
    store.put(roomKey, { messages: next.messages, hasMore: held.hasMore }, next.pending);
    return true;
  }

  return {
    refresh(room, reach = "tail", openSize = CHAT_OPEN_SIZE) {
      const roomKey = roomKeyOf(room);
      const flying = flights.get(roomKey);
      if (flying) {
        if (flying.next === null || REACH_ORDER[reach] > REACH_ORDER[flying.next]) {
          flying.next = reach;
        }
        return flying.done;
      }
      const flight: Flight = { next: null, done: Promise.resolve(), arrived: new Map() };
      flights.set(roomKey, flight);
      flight.done = (async () => {
        try {
          let current: ChatReach | null = reach;
          while (current !== null) {
            await readOnce(room, flight, current, openSize);
            current = opts.isOpen(roomKey) ? flight.next : null;
            flight.next = null;
          }
        } finally {
          flights.delete(roomKey);
        }
      })();
      return flight.done;
    },
    add: (roomKey, message) => add(roomKey, message, null),
    confirm(roomKey, pendingId, message) {
      add(roomKey, message, pendingId);
    },
    missed(what, matches) {
      if (!matches) {
        cursorWorks = true;
      }
      for (const roomKey of new Set([...store.keys(), ...flights.keys()])) {
        if (matches && !matches(roomKey)) {
          continue;
        }
        const mark = marks.get(roomKey);
        const held = store.get(roomKey)?.messages;
        marks.set(roomKey, {
          missed: what === "messages" || (mark?.missed ?? false),
          // why: everything up to the first gap is sound, so that is where the next read starts
          after: mark?.missed
            ? mark.after
            : what === "messages"
              ? (held?.[held.length - 1]?.id ?? null)
              : null,
          cards: what === "cards" || (mark?.cards ?? false),
        });
      }
    },
    reachOnOpen: (roomKey) => (marks.get(roomKey)?.cards ? "cards" : "check"),
    isCurrent: (roomKey) => !marks.has(roomKey) && holdsEnough(store.get(roomKey)),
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

/**
 * The message a chat event brought, as the given room holds it, or null when the event did not bring
 * that room's own copy. The sender's room keeps a copy under an id of its own.
 */
export function messageInRoom(ev: SseEventPayload, roomKey: string): ChatMessage | null {
  const { message } = ev;
  if (!message) {
    return null;
  }
  if (roomKeyOf({ missionId: message.mission_id, workerId: message.room_worker_id }) === roomKey) {
    return message;
  }
  if (!ev.mirror_id) {
    return null;
  }
  const split = roomKey.indexOf(":");
  const workerId = roomKey.slice(split + 1);
  return {
    ...message,
    id: ev.mirror_id,
    mission_id: roomKey.slice(0, split),
    room_worker_id: workerId === "captain" ? null : workerId,
  };
}
