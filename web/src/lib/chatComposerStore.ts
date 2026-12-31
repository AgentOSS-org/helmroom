import { useCallback, useSyncExternalStore } from "react";
import { revokePendingPreview, type PendingAttachment } from "./pendingAttachment";

export const CHAT_DRAFTS_STORAGE_KEY = "helmroom.chatDrafts.v1";

/** A draft is saved this long after the last keystroke. */
const DRAFT_SAVE_QUIET_MS = 300;
/** While typing never pauses, drafts are still saved this often. */
const DRAFT_SAVE_MAX_WAIT_MS = 2000;
/** How many of the largest drafts are given up, one at a time, when storage is full. */
const DRAFT_SAVE_MAX_DROPS = 8;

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

function writeDraftsToStorage(): void {
  const entries: [string, string][] = [];
  for (const [key, val] of draftsByRoom.entries()) {
    if (val.length > 0) {
      entries.push([key, val]);
    }
  }
  // why: when storage is full, give up the largest drafts first so the small ones still survive a reload
  entries.sort((a, b) => a[1].length - b[1].length);
  const fewest = Math.max(0, entries.length - DRAFT_SAVE_MAX_DROPS);
  for (let keep = entries.length; keep >= fewest; keep -= 1) {
    try {
      if (keep === 0) {
        sessionStorage.removeItem(CHAT_DRAFTS_STORAGE_KEY);
      } else {
        sessionStorage.setItem(
          CHAT_DRAFTS_STORAGE_KEY,
          JSON.stringify(Object.fromEntries(entries.slice(0, keep))),
        );
      }
      return;
    } catch {
      continue;
    }
  }
  try {
    // why: a stale copy must not bring back a draft that was since sent or cleared
    sessionStorage.removeItem(CHAT_DRAFTS_STORAGE_KEY);
  } catch {
    return;
  }
}

let saveTimer: ReturnType<typeof setTimeout> | null = null;
let unsavedSinceMs: number | null = null;
let pageHideHooked = false;

/** Writes any unsaved draft changes to session storage now. */
export function flushRoomDrafts(): void {
  if (saveTimer !== null) {
    clearTimeout(saveTimer);
    saveTimer = null;
  }
  if (unsavedSinceMs === null) {
    return;
  }
  unsavedSinceMs = null;
  writeDraftsToStorage();
}

function hookPageHide(): void {
  if (pageHideHooked || typeof window === "undefined" || typeof window.addEventListener !== "function") {
    return;
  }
  pageHideHooked = true;
  // why: a reload or a closed tab must not lose the last keystrokes that are still waiting to be saved
  window.addEventListener("pagehide", flushRoomDrafts);
  if (typeof document !== "undefined" && typeof document.addEventListener === "function") {
    document.addEventListener("visibilitychange", () => {
      if (document.visibilityState === "hidden") {
        flushRoomDrafts();
      }
    });
  }
}

// why: saving copies every draft into storage, which stalls typing when a draft is hundreds of kilobytes long
function scheduleDraftSave(): void {
  hookPageHide();
  const now = Date.now();
  if (unsavedSinceMs === null) {
    unsavedSinceMs = now;
  }
  if (saveTimer !== null) {
    clearTimeout(saveTimer);
  }
  const waited = Math.max(0, now - unsavedSinceMs);
  const delay = Math.max(0, Math.min(DRAFT_SAVE_QUIET_MS, DRAFT_SAVE_MAX_WAIT_MS - waited));
  saveTimer = setTimeout(flushRoomDrafts, delay);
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

const readEmptySnapshot = () => EMPTY_SNAPSHOT;

export function useRoomComposerState(roomKey: string): RoomComposerSnapshot {
  // why: a new function on every draw would drop the subscription and take it out again with every letter typed
  const subscribe = useCallback(
    (onStoreChange: () => void) => subscribeRoomComposer(roomKey, onStoreChange),
    [roomKey],
  );
  const read = useCallback(() => getRoomComposerSnapshot(roomKey), [roomKey]);
  return useSyncExternalStore(subscribe, read, readEmptySnapshot);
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
  scheduleDraftSave();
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
