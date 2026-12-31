import { useCallback, useSyncExternalStore } from "react";
import type {
  MissionProgress,
  RoleRoutingConfig,
  RoleRoutingSource,
  SharedFileMeta,
} from "../api/types";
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
  readonly roleRoutingSource: RoleRoutingSource | null;
}

export const EMPTY_CAPTAIN_VIEW: CaptainView = Object.freeze({
  sharedDir: "",
  files: [],
  folders: [],
  truncated: false,
  lazy: false,
  progress: null,
  roleRouting: null,
  roleRoutingSource: null,
});

/** The reads that fill a Captain's room besides its messages. */
export type CaptainRead = "detail" | "progress" | "roleRouting" | "workspace";

/** How long an answered read may stand in for a new one, should an event that changes it ever go missing. */
const FRESH_MS = 5 * 60_000;

type Listener = () => void;

/** One read, from the request to the end of whatever it brought. */
export interface ReadUnderWay {
  /**
   * The answer is in, so the read counts as fresh, unless something made it stale while it was under way:
   * the answer may then be older than that.
   */
  answered(): void;
  /** The read is over, answered or not. */
  ended(): void;
}

export interface CaptainViews {
  get(missionId: string | null): CaptainView;
  /**
   * A Captain's shared folder, or "" while there is no telling. The folders of all Captains lie side by
   * side, each named after its Captain, so knowing one of them is knowing them all.
   */
  sharedDirOf(missionId: string | null): string;
  /** Changes some of a Captain's view. A value equal to the one held keeps the held object, and nobody is told. */
  update(missionId: string, patch: Partial<CaptainView>): void;
  forget(missionId: string): void;
  /** Notes that a read has answered, so it need not be asked again until something makes it stale. */
  markRead(missionId: string, read: CaptainRead): void;
  /** Notes that a read begins. `live` says whether events arrive that tell of any change after it. */
  startRead(missionId: string, read: CaptainRead, live: boolean): ReadUnderWay;
  /**
   * Notes that reads may be out of date: of one Captain, or of all when `missionId` is null. With no
   * reads named, every one of them is.
   */
  markStale(missionId: string | null, ...reads: readonly CaptainRead[]): void;
  isFresh(missionId: string, read: CaptainRead): boolean;
  /** Whether a read is neither fresh nor under way with an answer that will be. */
  isMissing(missionId: string, read: CaptainRead): boolean;
  subscribe(missionId: string, listener: Listener): () => void;
}

const EVERY_READ: readonly CaptainRead[] = ["detail", "progress", "roleRouting", "workspace"];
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
  /** Counts what made reads stale; `staledAt` holds the count at which each read, or all of its kind, last was. */
  let staleCount = 0;
  const staledAt = new Map<string, number>();
  /** The live reads under way, with the count at which each began. */
  const underWay = new Map<string, Set<{ readonly began: number }>>();
  /** The folder the shared folders of all Captains lie in, up to and with the last separator. */
  let sharedRoot = "";

  function tell(missionIds: Iterable<string>): void {
    for (const missionId of Array.from(missionIds)) {
      for (const listener of Array.from(listeners.get(missionId) ?? [])) {
        listener();
      }
    }
  }

  function markRead(missionId: string, read: CaptainRead): void {
    const reads = fresh.get(missionId) ?? new Map<CaptainRead, number>();
    reads.set(read, now());
    fresh.set(missionId, reads);
  }

  function isFresh(missionId: string, read: CaptainRead): boolean {
    const readAt = fresh.get(missionId)?.get(read);
    return readAt !== undefined && now() - readAt < FRESH_MS;
  }

  function wasStaledAfter(missionId: string, read: CaptainRead, count: number): boolean {
    return (
      (staledAt.get(`${missionId}:${read}`) ?? 0) > count || (staledAt.get(`*:${read}`) ?? 0) > count
    );
  }

  return {
    get: (missionId) => (missionId ? views.get(missionId) : undefined) ?? EMPTY_CAPTAIN_VIEW,
    sharedDirOf(missionId) {
      if (!missionId) {
        return "";
      }
      // why: every message is drawn with this path, so learning it only from the first listing draws them all again
      return views.get(missionId)?.sharedDir || (sharedRoot && sharedRoot + missionId);
    },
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
      const dir = patch.sharedDir ?? "";
      const root = dir.endsWith(missionId) ? dir.slice(0, -missionId.length) : "";
      const isNewRoot = root !== sharedRoot && /[\\/]$/.test(root);
      if (isNewRoot) {
        sharedRoot = root;
      }
      if (isNewRoot || changed) {
        tell(isNewRoot ? listeners.keys() : [missionId]);
      }
    },
    forget(missionId) {
      views.delete(missionId);
      fresh.delete(missionId);
    },
    markRead,
    startRead(missionId, read, live) {
      const key = `${missionId}:${read}`;
      const flight = { began: staleCount };
      const flights = underWay.get(key) ?? new Set();
      if (live) {
        flights.add(flight);
        underWay.set(key, flights);
      }
      return {
        answered() {
          if (live && !wasStaledAfter(missionId, read, flight.began)) {
            markRead(missionId, read);
          }
        },
        ended() {
          if (flights.delete(flight) && flights.size === 0) {
            underWay.delete(key);
          }
        },
      };
    },
    markStale(missionId, ...reads) {
      staleCount += 1;
      for (const read of reads.length > 0 ? reads : EVERY_READ) {
        staledAt.set(`${missionId ?? "*"}:${read}`, staleCount);
        if (missionId !== null) {
          fresh.get(missionId)?.delete(read);
          continue;
        }
        for (const held of fresh.values()) {
          held.delete(read);
        }
      }
    },
    isFresh,
    isMissing(missionId, read) {
      const flights = underWay.get(`${missionId}:${read}`) ?? [];
      return (
        !isFresh(missionId, read) &&
        !Array.from(flights).some((flight) => !wasStaledAfter(missionId, read, flight.began))
      );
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
  const read = useCallback(() => views.sharedDirOf(missionId), [views, missionId]);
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
