import { useSyncExternalStore } from "react";

export const TERMINAL_LAYOUT_STORAGE_KEY = "helmroom.terminal.layout.v1";

/** What one Captain's drawer looks like. Shells belong to the daemon; this is only the view. */
export interface DrawerState {
  readonly open: boolean;
  readonly maximized: boolean;
  /** The height last dragged to, in CSS pixels. Null until it is dragged, and again after a reset. */
  readonly manualHeight: number | null;
  /** The tab shown last. */
  readonly activeId: string | null;
  /** How many shells were running when the drawer last heard from the daemon. Null until it has. */
  readonly running: number | null;
  /** Goes up each time the drawer is asked to take the keyboard. */
  readonly focusSeq: number;
}

const CLOSED: DrawerState = Object.freeze({
  open: false,
  maximized: false,
  manualHeight: null,
  activeId: null,
  running: null,
  focusSeq: 0,
});

const states = new Map<string, DrawerState>();
const listeners = new Map<string, Set<() => void>>();
let focusOrigin: Element | null = null;

/** One Captain's drawer. A Captain never opened starts closed, at the height and tab kept for it in the browser. */
export function getDrawerState(missionId: string): DrawerState {
  const known = states.get(missionId);
  if (known) {
    return known;
  }
  let kept: { readonly h?: unknown; readonly tab?: unknown } = {};
  try {
    kept = (JSON.parse(localStorage.getItem(TERMINAL_LAYOUT_STORAGE_KEY) ?? "0") ?? {})[missionId] ?? {};
  } catch {
    kept = {};
  }
  // anything that is not what this build wrote is skipped
  const initial: DrawerState = {
    ...CLOSED,
    manualHeight: typeof kept.h === "number" && kept.h > 0 ? Math.round(kept.h) : null,
    activeId: typeof kept.tab === "string" && kept.tab.length > 0 ? kept.tab : null,
  };
  states.set(missionId, initial);
  return initial;
}

/** Changes one Captain's drawer and tells whoever draws it. A change that changes nothing tells no one. */
export function updateDrawer(missionId: string, patch: Partial<DrawerState>): DrawerState {
  const prev = getDrawerState(missionId);
  const next: DrawerState = { ...prev, ...patch };
  if ((Object.keys(patch) as (keyof DrawerState)[]).every((key) => prev[key] === next[key])) {
    return prev;
  }
  states.set(missionId, next);
  // why: a listener may leave while it is being told, and everyone who was listening when the change was made still hears of it
  for (const listener of Array.from(listeners.get(missionId) ?? [])) {
    listener();
  }
  return next;
}

export function subscribeDrawer(missionId: string, listener: () => void): () => void {
  const set = listeners.get(missionId) ?? new Set<() => void>();
  listeners.set(missionId, set);
  set.add(listener);
  return () => {
    set.delete(listener);
    if (set.size === 0) {
      listeners.delete(missionId);
    }
  };
}

const noSubscription = () => () => {};
const closedSnapshot = () => CLOSED;

/** One Captain's drawer, redrawn only when that drawer changes. With no Captain it reads as closed. */
export function useDrawerState(missionId: string | null): DrawerState {
  return useSyncExternalStore(
    missionId === null ? noSubscription : (listener) => subscribeDrawer(missionId, listener),
    missionId === null ? closedSnapshot : () => getDrawerState(missionId),
  );
}

/**
 * Shows the drawer and asks it to take the keyboard. Showing a drawer never starts a shell.
 * What had the keyboard is noted, so hiding the drawer can hand it back.
 */
export function openDrawer(missionId: string): void {
  const prev = getDrawerState(missionId);
  if (!prev.open) {
    focusOrigin = typeof document === "undefined" ? null : document.activeElement;
  }
  updateDrawer(missionId, { open: true, focusSeq: prev.focusSeq + 1 });
}

/** Hides the drawer. The shells keep running in the daemon. */
export function hideDrawer(missionId: string): void {
  updateDrawer(missionId, { open: false, maximized: false });
}

/** What had the keyboard when the drawer was last shown. */
export function drawerFocusOrigin(): Element | null {
  return focusOrigin;
}

/** Forgets every drawer, so each is read from the browser again. Used by tests. */
export function resetDrawerStates(): void {
  const open = [...states.keys()];
  states.clear();
  focusOrigin = null;
  for (const missionId of open) {
    for (const listener of Array.from(listeners.get(missionId) ?? [])) {
      listener();
    }
  }
}
