import { useCallback, useSyncExternalStore } from "react";
import type { MissionProgress, RoleRoutingConfig, SharedFileMeta } from "../api/types";
import { keepIfSameJson } from "./fleetSync";

/** What the console shows about one Captain besides the room itself. */
export interface CaptainView {
  readonly sharedDir: string;
  readonly files: readonly SharedFileMeta[];
  readonly folders: readonly string[];
  readonly truncated: boolean;
  readonly lazy: boolean;
  readonly progress: MissionProgress | null;
  readonly roleRouting: RoleRoutingConfig | null;
}

export const EMPTY_CAPTAIN_VIEW: CaptainView = Object.freeze({
  sharedDir: "",
  files: [],
  folders: [],
  truncated: false,
  lazy: false,
  progress: null,
  roleRouting: null,
});

/** The reads that fill a Captain's room besides its messages. */
export type CaptainRead = "detail" | "progress" | "roleRouting";

/** How long an answered read may stand in for a new one, should an event that changes it ever go missing. */
const FRESH_MS = 5 * 60_000;

type Listener = () => void;

export interface CaptainViews {
  get(missionId: string | null): CaptainView;
  /** Changes some of a Captain's view. A value equal to the one held keeps the held object, and nobody is told. */
  update(missionId: string, patch: Partial<CaptainView>): void;
  forget(missionId: string): void;
  /** Notes that a read has answered, so it need not be asked again until something makes it stale. */
  markRead(missionId: string, read: CaptainRead): void;
  /** Notes that reads may be out of date: of one Captain, or of all when `missionId` is null. */
  markStale(missionId: string | null, ...reads: readonly CaptainRead[]): void;
  isFresh(missionId: string, read: CaptainRead): boolean;
  subscribe(missionId: string, listener: Listener): () => void;
}

const VIEW_KEYS = Object.keys(EMPTY_CAPTAIN_VIEW) as (keyof CaptainView)[];

/**
 * Keeps what was last known about each Captain, so going back to one shows it whole in the first frame
 * and nothing moves when the fresh reads bring the same again.
 */
export function createCaptainViews(
  maxCaptains = 40,
  now: () => number = () => Date.now(),
): CaptainViews {
  const views = new Map<string, CaptainView>();
  /** When each read of each Captain last answered. */
  const fresh = new Map<string, Map<CaptainRead, number>>();
  const listeners = new Map<string, Set<Listener>>();

  return {
    get: (missionId) => (missionId ? views.get(missionId) : undefined) ?? EMPTY_CAPTAIN_VIEW,
    update(missionId, patch) {
      const held = views.get(missionId) ?? EMPTY_CAPTAIN_VIEW;
      const next: Record<string, unknown> = {};
      let changed = false;
      for (const key of VIEW_KEYS) {
        next[key] = key in patch ? keepIfSameJson<unknown>(held[key], patch[key]) : held[key];
        changed ||= next[key] !== held[key];
      }
      views.delete(missionId);
      views.set(missionId, changed ? (next as unknown as CaptainView) : held);
      for (const key of views.keys()) {
        if (views.size <= maxCaptains) {
          break;
        }
        if (!listeners.has(key)) {
          views.delete(key);
          fresh.delete(key);
        }
      }
      if (changed) {
        for (const listener of Array.from(listeners.get(missionId) ?? [])) {
          listener();
        }
      }
    },
    forget(missionId) {
      views.delete(missionId);
      fresh.delete(missionId);
    },
    markRead(missionId, read) {
      const reads = fresh.get(missionId) ?? new Map<CaptainRead, number>();
      reads.set(read, now());
      fresh.set(missionId, reads);
    },
    markStale(missionId, ...reads) {
      if (missionId === null) {
        fresh.clear();
        return;
      }
      for (const read of reads) {
        fresh.get(missionId)?.delete(read);
      }
    },
    isFresh(missionId, read) {
      const readAt = fresh.get(missionId)?.get(read);
      return readAt !== undefined && now() - readAt < FRESH_MS;
    },
    subscribe(missionId, listener) {
      let set = listeners.get(missionId);
      if (!set) {
        set = new Set();
        listeners.set(missionId, set);
      }
      set.add(listener);
      return () => {
        const cur = listeners.get(missionId);
        cur?.delete(listener);
        if (cur?.size === 0) {
          listeners.delete(missionId);
        }
      };
    },
  };
}

/** One Captain's shared folder. Draws again only when the folder is another one. */
export function useCaptainSharedDir(views: CaptainViews, missionId: string | null): string {
  const subscribe = useCallback(
    (onChange: Listener) => (missionId ? views.subscribe(missionId, onChange) : () => {}),
    [views, missionId],
  );
  const read = useCallback(() => views.get(missionId).sharedDir, [views, missionId]);
  return useSyncExternalStore(subscribe, read, () => "");
}

/** What is known about one Captain. Draws again only when that Captain's view changes. */
export function useCaptainView(views: CaptainViews, missionId: string | null): CaptainView {
  const subscribe = useCallback(
    (onChange: Listener) => (missionId ? views.subscribe(missionId, onChange) : () => {}),
    [views, missionId],
  );
  const read = useCallback(() => views.get(missionId), [views, missionId]);
  return useSyncExternalStore(subscribe, read, () => EMPTY_CAPTAIN_VIEW);
}
