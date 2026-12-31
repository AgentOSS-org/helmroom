import type { ChatMessage } from "../api/types";
import { sameChatCard } from "./progress";

function sameChatMessage(a: ChatMessage, b: ChatMessage): boolean {
  if (a === b) {
    return true;
  }
  if (
    a.id !== b.id ||
    a.body !== b.body ||
    a.created_at !== b.created_at ||
    a.relation !== b.relation ||
    a.sender_name !== b.sender_name ||
    a.recipient_name !== b.recipient_name ||
    !sameChatCard(a.card, b.card)
  ) {
    return false;
  }
  const attA = a.attachments ?? [];
  const attB = b.attachments ?? [];
  if (attA.length !== attB.length) {
    return false;
  }
  for (let i = 0; i < attA.length; i += 1) {
    if (attA[i]?.rel_path !== attB[i]?.rel_path) {
      return false;
    }
  }
  return true;
}

/** `next`, with every message that is unchanged kept as the object `prev` holds, and `prev` itself when nothing changed. */
export function reconcileChatMessages(
  prev: readonly ChatMessage[],
  next: readonly ChatMessage[],
): readonly ChatMessage[] {
  if (prev === next) {
    return prev;
  }
  if (prev.length === 0) {
    return next;
  }
  if (next.length === 0) {
    return next;
  }
  const prevById = new Map<string, ChatMessage>();
  for (const m of prev) {
    prevById.set(m.id, m);
  }
  let changed = prev.length !== next.length;
  const reconciled: ChatMessage[] = [];
  for (let i = 0; i < next.length; i += 1) {
    const incoming = next[i]!;
    const existing = prevById.get(incoming.id);
    if (existing && sameChatMessage(existing, incoming)) {
      reconciled.push(existing);
      if (!changed && prev[i] !== existing) {
        changed = true;
      }
    } else {
      reconciled.push(incoming);
      changed = true;
    }
  }
  return changed ? reconciled : prev;
}

/** Messages with whether older ones exist that are not among them. */
export interface ChatPage {
  readonly messages: readonly ChatMessage[];
  readonly hasMore: boolean;
}

/** Puts a page of older messages in front of the held ones. */
export function prependOlder(
  held: readonly ChatMessage[],
  older: readonly ChatMessage[],
): readonly ChatMessage[] {
  if (older.length === 0) {
    return held;
  }
  const olderIds = new Set(older.map((m) => m.id));
  return [...older, ...held.filter((m) => !olderIds.has(m.id))];
}

/**
 * Lays the newest messages of a room over the ones already held.
 * Returns null when messages may be missing in between: `page` holds none that is held as well, so the
 * caller must read further back. A page that is the whole room replaces what is held.
 */
export function mergeNewest(held: ChatPage, page: ChatPage): ChatPage | null {
  if (held.messages.length === 0 || !page.hasMore) {
    return { messages: reconcileChatMessages(held.messages, page.messages), hasMore: page.hasMore };
  }
  const newestHeldId = held.messages[held.messages.length - 1]!.id;
  const pageIds = new Set(page.messages.map((m) => m.id));
  if (!pageIds.has(newestHeldId)) {
    return null;
  }
  const from = held.messages.findIndex((m) => pageIds.has(m.id));
  const older = held.messages.slice(0, from);
  return {
    messages: reconcileChatMessages(held.messages, [...older, ...page.messages]),
    hasMore: older.length > 0 ? held.hasMore : page.hasMore,
  };
}

/**
 * Puts one message where it belongs by its time: the newest at the end, and one already held in its own
 * place, for a card that was answered. A message older than all the held ones is left out, since the
 * ones between are not held either.
 */
export function insertMessage(
  held: readonly ChatMessage[],
  message: ChatMessage,
): readonly ChatMessage[] {
  const at = held.findIndex((m) => m.id === message.id);
  if (at !== -1) {
    const cur = held[at]!;
    if (sameChatMessage(cur, message)) {
      return held;
    }
    const out = held.slice();
    out[at] = cur.client_key ? { ...message, client_key: cur.client_key } : message;
    return out;
  }
  let place = held.length;
  while (place > 0 && held[place - 1]!.created_at > message.created_at) {
    place -= 1;
  }
  if (place === 0 && held.length > 0) {
    return held;
  }
  return [...held.slice(0, place), message, ...held.slice(place)];
}
