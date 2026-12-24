import { useSyncExternalStore } from "react";
import { revokePendingPreview, type PendingAttachment } from "../components/ChatAttachments";

export const CHAT_DRAFTS_STORAGE_KEY = "helmroom.chatDrafts.v1";

const EMPTY_ATTACHMENTS: readonly PendingAttachment[] = [];

export interface RoomComposerSnapshot {
  readonly draft: string;
  readonly sending: boolean;
  readonly attachments: readonly PendingAttachment[];
}

const EMPTY_SNAPSHOT: RoomComposerSnapshot = Object.freeze({
  draft: "",
  sending: false,
  attachments: EMPTY_ATTACHMENTS,
});

function loadInitialDrafts(): Map<string, string> {
  const map = new Map<string, string>();
  try {
    const raw = sessionStorage.getItem(CHAT_DRAFTS_STORAGE_KEY);
    if (!raw) {
      return map;
    }
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return map;
    }
    for (const [key, val] of Object.entries(parsed)) {
      if (typeof val === "string" && val.length > 0) {
        map.set(key, val);
      }
    }
  } catch {
    return map;
  }
  return map;
}

let draftsLoaded = false;
const draftsByRoom = new Map<string, string>();
const sendingByRoom = new Map<string, boolean>();
const attachmentsByRoom = new Map<string, readonly PendingAttachment[]>();
const snapshotsByRoom = new Map<string, RoomComposerSnapshot>();
const listenersByRoom = new Map<string, Set<() => void>>();

function ensureDraftsLoaded(): void {
  if (draftsLoaded) {
    return;
  }
  draftsLoaded = true;
  const loaded = loadInitialDrafts();
  for (const [key, val] of loaded.entries()) {
    draftsByRoom.set(key, val);
  }
}

function flushDraftsToStorage(): void {
  try {
    const obj: Record<string, string> = {};
    for (const [key, val] of draftsByRoom.entries()) {
      if (val.length > 0) {
        obj[key] = val;
      }
    }
    sessionStorage.setItem(CHAT_DRAFTS_STORAGE_KEY, JSON.stringify(obj));
  } catch {
    return;
  }
}

function refreshRoomSnapshot(roomKey: string): void {
  const draft = draftsByRoom.get(roomKey) ?? "";
  const sending = sendingByRoom.get(roomKey) === true;
  const attachments = attachmentsByRoom.get(roomKey) ?? EMPTY_ATTACHMENTS;
  if (draft.length === 0 && !sending && attachments.length === 0) {
    snapshotsByRoom.delete(roomKey);
  } else {
    snapshotsByRoom.set(roomKey, { draft, sending, attachments });
  }
  const listeners = listenersByRoom.get(roomKey);
  if (listeners) {
    for (const listener of listeners) {
      listener();
    }
  }
}

export function getRoomComposerSnapshot(roomKey: string): RoomComposerSnapshot {
  if (!roomKey) {
    return EMPTY_SNAPSHOT;
  }
  ensureDraftsLoaded();
  const cached = snapshotsByRoom.get(roomKey);
  if (cached) {
    return cached;
  }
  const draft = draftsByRoom.get(roomKey) ?? "";
  const sending = sendingByRoom.get(roomKey) === true;
  const attachments = attachmentsByRoom.get(roomKey) ?? EMPTY_ATTACHMENTS;
  if (draft.length === 0 && !sending && attachments.length === 0) {
    return EMPTY_SNAPSHOT;
  }
  const snap: RoomComposerSnapshot = { draft, sending, attachments };
  snapshotsByRoom.set(roomKey, snap);
  return snap;
}

export function subscribeRoomComposer(roomKey: string, listener: () => void): () => void {
  if (!roomKey) {
    return () => {};
  }
  let set = listenersByRoom.get(roomKey);
  if (!set) {
    set = new Set();
    listenersByRoom.set(roomKey, set);
  }
  set.add(listener);
  return () => {
    const cur = listenersByRoom.get(roomKey);
    if (!cur) {
      return;
    }
    cur.delete(listener);
    if (cur.size === 0) {
      listenersByRoom.delete(roomKey);
    }
  };
}

export function useRoomComposerState(roomKey: string): RoomComposerSnapshot {
  return useSyncExternalStore(
    (onStoreChange) => subscribeRoomComposer(roomKey, onStoreChange),
    () => getRoomComposerSnapshot(roomKey),
    () => EMPTY_SNAPSHOT,
  );
}

export function getRoomDraft(roomKey: string): string {
  if (!roomKey) {
    return "";
  }
  ensureDraftsLoaded();
  return draftsByRoom.get(roomKey) ?? "";
}

export function setRoomDraft(roomKey: string, value: string): void {
  if (!roomKey) {
    return;
  }
  ensureDraftsLoaded();
  const prev = draftsByRoom.get(roomKey) ?? "";
  if (prev === value) {
    return;
  }
  if (value.length === 0) {
    draftsByRoom.delete(roomKey);
  } else {
    draftsByRoom.set(roomKey, value);
  }
  flushDraftsToStorage();
  refreshRoomSnapshot(roomKey);
}

export function isRoomSending(roomKey: string): boolean {
  if (!roomKey) {
    return false;
  }
  return sendingByRoom.get(roomKey) === true;
}

export function setRoomSending(roomKey: string, active: boolean): void {
  if (!roomKey) {
    return;
  }
  const prev = sendingByRoom.get(roomKey) === true;
  if (prev === active) {
    return;
  }
  if (active) {
    sendingByRoom.set(roomKey, true);
  } else {
    sendingByRoom.delete(roomKey);
  }
  refreshRoomSnapshot(roomKey);
}

export function getRoomAttachments(roomKey: string): readonly PendingAttachment[] {
  if (!roomKey) {
    return EMPTY_ATTACHMENTS;
  }
  return attachmentsByRoom.get(roomKey) ?? EMPTY_ATTACHMENTS;
}

export function updateRoomAttachments(
  roomKey: string,
  updater: (prev: readonly PendingAttachment[]) => readonly PendingAttachment[],
): void {
  if (!roomKey) {
    return;
  }
  const prev = attachmentsByRoom.get(roomKey) ?? EMPTY_ATTACHMENTS;
  const next = updater(prev);
  if (next === prev) {
    return;
  }
  if (next.length === 0) {
    attachmentsByRoom.delete(roomKey);
  } else {
    attachmentsByRoom.set(roomKey, next);
  }
  refreshRoomSnapshot(roomKey);
}

export function removeRoomAttachment(roomKey: string, localId: string): void {
  if (!roomKey) {
    return;
  }
  const prev = attachmentsByRoom.get(roomKey);
  if (!prev || prev.length === 0) {
    return;
  }
  const removed = prev.find((item) => item.localId === localId);
  if (removed) {
    revokePendingPreview(removed);
  }
  const next = prev.filter((item) => item.localId !== localId);
  if (next.length === 0) {
    attachmentsByRoom.delete(roomKey);
  } else {
    attachmentsByRoom.set(roomKey, next);
  }
  refreshRoomSnapshot(roomKey);
}

export function clearRoomAttachments(roomKey: string): void {
  if (!roomKey) {
    return;
  }
  const prev = attachmentsByRoom.get(roomKey);
  if (!prev || prev.length === 0) {
    return;
  }
  for (const item of prev) {
    revokePendingPreview(item);
  }
  attachmentsByRoom.delete(roomKey);
  refreshRoomSnapshot(roomKey);
}

export function revokeAllPendingAttachments(): void {
  for (const list of attachmentsByRoom.values()) {
    for (const item of list) {
      revokePendingPreview(item);
    }
  }
  attachmentsByRoom.clear();
  for (const key of Array.from(snapshotsByRoom.keys())) {
    refreshRoomSnapshot(key);
  }
}
