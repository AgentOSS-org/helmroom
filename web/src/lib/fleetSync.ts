import type { Mission, Worker } from "../api/types";
import { sameCacheTelemetry } from "./runStatus";

export type WorkersByMission = ReadonlyMap<string, readonly Worker[]>;

/** How long the first event of a burst waits, so the events right behind it share its read. */
const DEFAULT_SETTLE_MS = 300;
/** Shortest time between two reads while events keep arriving. */
const DEFAULT_MIN_GAP_MS = 2000;
/** More Captains than this with changed crews in one window are read in a single request. */
const DEFAULT_MAX_SCOPED_MISSIONS = 8;
/** How many crews are read at once; the rest of the browser's connections stay free for chat. */
const DEFAULT_CREW_READ_LANES = 4;

/** Whether two rows of the same crewmate would draw the same anywhere in the console. */
export function sameWorkerSummary(a: Worker, b: Worker): boolean {
  if (a === b) {
    return true;
  }
  return (
    a.id === b.id &&
    a.parent_worker_id === b.parent_worker_id &&
    a.account_id === b.account_id &&
    a.depth === b.depth &&
    a.name === b.name &&
    a.avatar === b.avatar &&
    a.title === b.title &&
    a.prompt === b.prompt &&
    a.provider === b.provider &&
    a.model === b.model &&
    a.reasoning_effort === b.reasoning_effort &&
    a.session_id === b.session_id &&
    a.state === b.state &&
    a.last_summary === b.last_summary &&
    a.updated_at === b.updated_at &&
    (a.sandbox_profile_id ?? null) === (b.sandbox_profile_id ?? null) &&
    a.usage.input_tokens === b.usage.input_tokens &&
    a.usage.output_tokens === b.usage.output_tokens &&
    a.usage.reasoning_tokens === b.usage.reasoning_tokens &&
    a.usage.cache_read_tokens === b.usage.cache_read_tokens &&
    a.usage.cache_write_tokens === b.usage.cache_write_tokens &&
    a.usage.context_tokens === b.usage.context_tokens &&
    a.usage.context_limit === b.usage.context_limit &&
    a.usage.estimated_cost_micros === b.usage.estimated_cost_micros &&
    sameCacheTelemetry(a, b)
  );
}

/**
 * Merges a freshly read crew into the one already shown. An unchanged crewmate keeps its object and an
 * unchanged crew keeps its array, so nothing that draws them has to draw again. A prompt left out of a
 * light read is carried over from the row already held.
 */
export function mergeWorkersPreservingPrompt(
  prevList: readonly Worker[] | undefined,
  nextList: readonly Worker[],
): readonly Worker[] {
  if (!prevList || prevList.length === 0) {
    return prevList && nextList.length === 0 ? prevList : nextList;
  }
  const prevById = new Map<string, Worker>();
  for (const w of prevList) {
    prevById.set(w.id, w);
  }
  let changed = prevList.length !== nextList.length;
  const merged: Worker[] = [];
  for (let i = 0; i < nextList.length; i += 1) {
    const incoming = nextList[i]!;
    const existing = prevById.get(incoming.id);
    const hydrated =
      incoming.prompt.length === 0 && existing && existing.prompt.length > 0
        ? { ...incoming, prompt: existing.prompt }
        : incoming;
    if (existing && sameWorkerSummary(existing, hydrated)) {
      merged.push(existing);
      if (!changed && prevList[i] !== existing) {
        changed = true;
      }
    } else {
      merged.push(hydrated);
      changed = true;
    }
  }
  return changed ? merged : prevList;
}

function sameMapEntries(a: WorkersByMission, b: WorkersByMission): boolean {
  if (a.size !== b.size) {
    return false;
  }
  for (const [mid, list] of a) {
    if (b.get(mid) !== list) {
      return false;
    }
  }
  return true;
}

/**
 * Applies freshly read crews for some Captains and leaves every other Captain's crew alone. The map
 * itself is returned unchanged when no crew differs. A Captain with no crew has no entry.
 */
export function applyMissionWorkers(
  prev: WorkersByMission,
  updates: Iterable<readonly [string, readonly Worker[]]>,
): WorkersByMission {
  let next: Map<string, readonly Worker[]> | null = null;
  for (const [missionId, incoming] of updates) {
    const base: WorkersByMission = next ?? prev;
    const prevList = base.get(missionId);
    const merged = mergeWorkersPreservingPrompt(prevList, incoming);
    if (merged === prevList || (prevList === undefined && merged.length === 0)) {
      continue;
    }
    next ??= new Map(prev);
    if (merged.length === 0) {
      next.delete(missionId);
    } else {
      next.set(missionId, merged);
    }
  }
  return next ?? prev;
}

/**
 * How many finished crewmates a read of the whole fleet asks for: the most recently updated ones.
 *
 * The rule this number lives by: a fleet read is the truth about every crewmate still at work, and
 * about the finished crewmates it names; it says nothing about the finished crewmates it leaves out.
 * So a held finished crewmate that such a read does not name is kept, and "Past crew" is counted
 * only for a Captain whose crew has been read whole (`GET /v1/workers?mission_id=`, the Captain's
 * detail, or a fleet read without the limit). Nothing the console shows for a Captain whose room is
 * closed counts finished crewmates, so those Captains need no more than this.
 */
export const FLEET_FINISHED_CREW_LIMIT = 48;

/** Whether a crewmate is finished: merged, spun down or failed. The crew rail lists these as "Past crew". */
export function isFinishedWorker(worker: Worker): boolean {
  return worker.state === "merged" || worker.state === "aborted" || worker.state === "failed";
}

/**
 * Whether a fleet read that asked for at most `limit` finished crewmates left none out. The daemon
 * keeps the `limit` most recent, so fewer means there were no more, and more means the daemon is an
 * older one that does not know the limit and sent every crewmate.
 */
export function fleetReadIsWhole(workers: readonly Worker[], limit: number): boolean {
  let finished = 0;
  for (const w of workers) {
    if (isFinishedWorker(w)) {
      finished += 1;
    }
  }
  return finished !== limit;
}

/**
 * The crew a Captain has after a fleet read that may have left finished crewmates out: the rows the
 * read names, the held finished crewmates it does not name, and nobody else. A held crewmate still
 * at work that the read does not name is gone. Held order is kept, so a read that changed nothing
 * gives back the same order.
 */
export function expandLimitedCrew(
  prevList: readonly Worker[] | undefined,
  incoming: readonly Worker[],
): readonly Worker[] {
  if (!prevList || prevList.length === 0) {
    return incoming;
  }
  const incomingById = new Map<string, Worker>();
  for (const w of incoming) {
    incomingById.set(w.id, w);
  }
  const out: Worker[] = [];
  const placed = new Set<string>();
  let kept = 0;
  for (const held of prevList) {
    const fresh = incomingById.get(held.id);
    if (fresh) {
      out.push(fresh);
      placed.add(held.id);
    } else if (isFinishedWorker(held)) {
      out.push(held);
      kept += 1;
    }
  }
  if (kept === 0) {
    return incoming;
  }
  for (const w of incoming) {
    if (!placed.has(w.id)) {
      out.push(w);
    }
  }
  return out;
}

/** Says a fleet read may have left finished crewmates out, and how to treat the crews it does not name. */
export interface LimitedFleetRead {
  /** Whether a Captain still exists. The crew of a Captain that does not is dropped. */
  readonly isLiveMission: (missionId: string) => boolean;
}

/**
 * Applies a read of every crewmate in the fleet. `keepMission` names Captains whose crew was read on
 * its own after this read began, so the older answer does not replace the newer one. Pass `limited`
 * when the read asked for only the most recent finished crewmates; see `FLEET_FINISHED_CREW_LIMIT`.
 */
export function applyFleetWorkers(
  prev: WorkersByMission,
  allWorkers: readonly Worker[],
  keepMission?: (missionId: string) => boolean,
  limited?: LimitedFleetRead,
): WorkersByMission {
  const grouped = new Map<string, Worker[]>();
  for (const w of allWorkers) {
    const list = grouped.get(w.mission_id);
    if (list) {
      list.push(w);
    } else {
      grouped.set(w.mission_id, [w]);
    }
  }
  const next = new Map<string, readonly Worker[]>();
  for (const [mid, list] of grouped) {
    const prevList = prev.get(mid);
    next.set(
      mid,
      mergeWorkersPreservingPrompt(prevList, limited ? expandLimitedCrew(prevList, list) : list),
    );
  }
  if (limited) {
    // why: a Captain whose crew has all finished is not named by a limited read, and its past crew must not vanish
    for (const [mid, prevList] of prev) {
      if (next.has(mid) || !limited.isLiveMission(mid)) {
        continue;
      }
      const merged = mergeWorkersPreservingPrompt(prevList, expandLimitedCrew(prevList, []));
      if (merged.length > 0) {
        next.set(mid, merged);
      }
    }
  }
  if (keepMission) {
    for (const [mid, prevList] of prev) {
      if (keepMission(mid)) {
        next.set(mid, prevList);
      }
    }
  }
  return sameMapEntries(prev, next) ? prev : next;
}

/**
 * Adds to the crews held the finished crewmates that an older whole read of those crews has and the
 * held crews lack. Nothing held is changed or removed.
 * why: a limited fleet read that began after the whole read is newer for every crewmate it names, but it left finished crewmates out, and only the older read has them
 */
export function addMissingFinishedWorkers(
  prev: WorkersByMission,
  reads: Iterable<readonly [string, readonly Worker[]]>,
): WorkersByMission {
  let next: Map<string, readonly Worker[]> | null = null;
  for (const [missionId, workers] of reads) {
    const held = (next ?? prev).get(missionId) ?? [];
    const heldIds = new Set<string>();
    for (const w of held) {
      heldIds.add(w.id);
    }
    const missing = workers.filter((w) => isFinishedWorker(w) && !heldIds.has(w.id));
    if (missing.length === 0) {
      continue;
    }
    next ??= new Map(prev);
    next.set(missionId, [...held, ...missing]);
  }
  return next ?? prev;
}

function sameJson(a: unknown, b: unknown): boolean {
  if (a === b) {
    return true;
  }
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) {
    return false;
  }
  const aIsArray = Array.isArray(a);
  if (aIsArray !== Array.isArray(b)) {
    return false;
  }
  if (aIsArray) {
    const listA = a as readonly unknown[];
    const listB = b as readonly unknown[];
    if (listA.length !== listB.length) {
      return false;
    }
    for (let i = 0; i < listA.length; i += 1) {
      if (!sameJson(listA[i], listB[i])) {
        return false;
      }
    }
    return true;
  }
  const recA = a as Readonly<Record<string, unknown>>;
  const recB = b as Readonly<Record<string, unknown>>;
  const keys = Object.keys(recA);
  if (keys.length !== Object.keys(recB).length) {
    return false;
  }
  for (const key of keys) {
    if (!Object.hasOwn(recB, key) || !sameJson(recA[key], recB[key])) {
      return false;
    }
  }
  return true;
}

/** Returns `prev` when `next` carries the same data, so a re-read that changed nothing redraws nothing. */
export function keepIfSameJson<T>(prev: T, next: T): T {
  return sameJson(prev, next) ? prev : next;
}

/**
 * Keeps a re-read list, and each unchanged row in it, as the same objects. Rows are compared field by
 * field, whatever fields the daemon sends.
 */
export function reconcileRowsById<T extends { readonly id: string }>(
  prev: readonly T[],
  next: readonly T[],
): readonly T[] {
  if (prev === next) {
    return prev;
  }
  if (prev.length === 0) {
    return next.length === 0 ? prev : next;
  }
  const prevById = new Map<string, T>();
  for (const row of prev) {
    prevById.set(row.id, row);
  }
  let changed = prev.length !== next.length;
  const out: T[] = [];
  for (let i = 0; i < next.length; i += 1) {
    const incoming = next[i]!;
    const existing = prevById.get(incoming.id);
    if (existing && sameJson(existing, incoming)) {
      out.push(existing);
      if (!changed && prev[i] !== existing) {
        changed = true;
      }
    } else {
      out.push(incoming);
      changed = true;
    }
  }
  return changed ? out : prev;
}

/** Swaps one re-read Captain into the list, or returns the list untouched when the row is the same. */
export function replaceMission(prev: readonly Mission[], mission: Mission): readonly Mission[] {
  const idx = prev.findIndex((m) => m.id === mission.id);
  if (idx === -1 || sameJson(prev[idx], mission)) {
    return prev;
  }
  const out = prev.slice();
  out[idx] = mission;
  return out;
}

/** Rows that events brought whole, with when each came, so a read that began earlier cannot put an older row back. */
export interface RowPatches<T extends { readonly id: string }> {
  /** Notes a row that came when the read counter stood at `seq`. */
  note(row: T, seq: number): void;
  /** Forgets a row that was removed. */
  drop(id: string): void;
  /** The rows that came after a read which began at `seq`. */
  since(seq: number): readonly T[];
}

/** Most rows remembered; a read never takes long enough for more to matter. */
const MAX_ROW_PATCHES = 512;

export function createRowPatches<T extends { readonly id: string }>(): RowPatches<T> {
  const rows = new Map<string, { readonly row: T; readonly seq: number }>();
  return {
    note(row, seq) {
      // why: put back in at the end, so the one noted longest ago is the first to be forgotten
      rows.delete(row.id);
      rows.set(row.id, { row, seq });
      if (rows.size > MAX_ROW_PATCHES) {
        rows.delete(rows.keys().next().value!);
      }
    },
    drop: (id) => void rows.delete(id),
    since: (seq) =>
      Array.from(rows.values())
        .filter((held) => held.seq > seq)
        .map((held) => held.row),
  };
}

/** The rows a read brought, with those that events have brought since it began in place of its own. */
export function overlayRows<T extends { readonly id: string }>(
  read: readonly T[],
  newer: readonly T[],
): readonly T[] {
  if (newer.length === 0) {
    return read;
  }
  const left = new Map(newer.map((row) => [row.id, row]));
  const out = read.map((row) => {
    const fresh = left.get(row.id);
    left.delete(row.id);
    return fresh ?? row;
  });
  return [...out, ...left.values()];
}

/** The order the daemon lists a crew in. */
function crewOrder(a: Worker, b: Worker): number {
  return a.depth - b.depth || a.created_at - b.created_at;
}

/** Puts single crewmates, as events brought them, into the crews held. */
export function patchWorkers(prev: WorkersByMission, rows: readonly Worker[]): WorkersByMission {
  const crews = new Map<string, readonly Worker[]>();
  for (const row of rows) {
    const crew = crews.get(row.mission_id) ?? prev.get(row.mission_id) ?? [];
    const at = crew.findIndex((w) => w.id === row.id);
    const next = crew.slice();
    if (at !== -1 && crew[at]!.depth === row.depth) {
      next[at] = row;
    } else {
      if (at !== -1) {
        next.splice(at, 1);
      }
      let place = next.length;
      while (place > 0 && crewOrder(next[place - 1]!, row) > 0) {
        place -= 1;
      }
      next.splice(place, 0, row);
    }
    crews.set(row.mission_id, next);
  }
  return applyMissionWorkers(prev, crews);
}

/** Gives one crewmate its whole prompt, which light reads and events leave out. */
export function withPrompt(
  prev: WorkersByMission,
  missionId: string,
  workerId: string,
  prompt: string,
): WorkersByMission {
  const crew = prev.get(missionId);
  if (!crew?.some((w) => w.id === workerId && w.prompt !== prompt)) {
    return prev;
  }
  return new Map(prev).set(
    missionId,
    crew.map((w) => (w.id === workerId ? { ...w, prompt } : w)),
  );
}

/**
 * Lets go of the prompts of all crewmates but those `keeps` names.
 * why: a prompt can be many pages, is shown only in its crewmate's room, and is read again in a moment when that room is opened
 */
export function dropPrompts(
  prev: WorkersByMission,
  keeps: (worker: Worker) => boolean,
): WorkersByMission {
  let next: Map<string, readonly Worker[]> | null = null;
  for (const [missionId, crew] of prev) {
    if (crew.some((w) => w.prompt.length > 0 && !keeps(w))) {
      next ??= new Map(prev);
      next.set(
        missionId,
        crew.map((w) => (w.prompt.length > 0 && !keeps(w) ? { ...w, prompt: "" } : w)),
      );
    }
  }
  return next ?? prev;
}

/** Puts single Captains, as events brought them, into the list held. A new one goes where the list's order has it. */
export function patchMissions(
  prev: readonly Mission[],
  rows: readonly Mission[],
): readonly Mission[] {
  let next = prev;
  for (const row of rows) {
    const held = next.find((m) => m.id === row.id);
    if (held && (held.sort_order ?? 0) === (row.sort_order ?? 0)) {
      next = replaceMission(next, row);
      continue;
    }
    const rest = next.filter((m) => m.id !== row.id);
    let place = rest.length;
    while (place > 0 && (rest[place - 1]!.sort_order ?? 0) > (row.sort_order ?? 0)) {
      place -= 1;
    }
    next = [...rest.slice(0, place), row, ...rest.slice(place)];
  }
  return next;
}

export type FleetSyncScope =
  | { readonly kind: "fleet" }
  | { readonly kind: "mission-workers"; readonly missionId: string };

const FLEET_SCOPE: FleetSyncScope = { kind: "fleet" };

/**
 * Says how much must be read again after a mission or crewmate event. A crewmate event that names its
 * Captain changes only that Captain's crew; anything else may have changed the Captain list itself.
 */
export function fleetSyncScopeForEvent(
  eventType: string,
  missionId: string | null | undefined,
): FleetSyncScope {
  if (eventType.startsWith("worker.") && typeof missionId === "string" && missionId.length > 0) {
    return { kind: "mission-workers", missionId };
  }
  return FLEET_SCOPE;
}

export interface FleetSyncRequest {
  /** Read projects too. */
  readonly includeProjects: boolean;
  /** Read every crewmate in the fleet; false reads only the Captain list. */
  readonly includeWorkers: boolean;
}

export interface FleetSyncSchedulerOptions {
  /** Reads the Captain list and, when asked, every crewmate and the projects. */
  readonly syncFleet: (req: FleetSyncRequest) => void;
  /** Reads only the crews of the named Captains. */
  readonly syncMissionWorkers: (missionIds: readonly string[]) => void;
  readonly settleMs?: number;
  readonly minGapMs?: number;
  readonly maxScopedMissions?: number;
  readonly now?: () => number;
  readonly setTimer?: (fn: () => void, delayMs: number) => unknown;
  readonly clearTimer?: (handle: unknown) => void;
}

export interface FleetSyncScheduler {
  /** A Captain or project was created, changed, moved, or removed. */
  readonly requestFleet: (includeProjects?: boolean) => void;
  /** Something only the Captain list reports changed, such as an open question count. */
  readonly requestMissions: () => void;
  /** One Captain's crew changed. */
  readonly requestMissionWorkers: (missionId: string) => void;
  /** A mission or crewmate event arrived; asks for the smallest read that covers it. */
  readonly noteMissionOrWorkerEvent: (
    eventType: string,
    missionId: string | null | undefined,
  ) => void;
  readonly dispose: () => void;
}

/**
 * Collects the reads that live events ask for and runs them together, at most once per gap, so a burst
 * of crewmate events costs one small read per busy Captain and not one read of the whole fleet each.
 */
export function createFleetSyncScheduler(opts: FleetSyncSchedulerOptions): FleetSyncScheduler {
  const settleMs = opts.settleMs ?? DEFAULT_SETTLE_MS;
  const minGapMs = opts.minGapMs ?? DEFAULT_MIN_GAP_MS;
  const maxScoped = opts.maxScopedMissions ?? DEFAULT_MAX_SCOPED_MISSIONS;
  const now = opts.now ?? (() => Date.now());
  const setTimer = opts.setTimer ?? ((fn, delayMs) => setTimeout(fn, delayMs));
  const clearTimer =
    opts.clearTimer ?? ((handle) => clearTimeout(handle as ReturnType<typeof setTimeout>));

  let timer: unknown = null;
  let armed = false;
  let disposed = false;
  let lastSyncAt = Number.NEGATIVE_INFINITY;
  let needsMissions = false;
  let needsAllWorkers = false;
  let needsProjects = false;
  const dirtyMissions = new Set<string>();

  const fire = () => {
    armed = false;
    timer = null;
    lastSyncAt = now();
    const wholeFleet = needsAllWorkers || dirtyMissions.size > maxScoped;
    const missionsToo = needsMissions || needsProjects || wholeFleet;
    const withProjects = needsProjects;
    const scoped = wholeFleet ? [] : Array.from(dirtyMissions);
    needsMissions = false;
    needsAllWorkers = false;
    needsProjects = false;
    dirtyMissions.clear();
    if (missionsToo) {
      opts.syncFleet({ includeProjects: withProjects, includeWorkers: wholeFleet });
    }
    if (scoped.length > 0) {
      opts.syncMissionWorkers(scoped);
    }
  };

  const arm = () => {
    if (armed || disposed) {
      return;
    }
    armed = true;
    const elapsed = now() - lastSyncAt;
    const delay = elapsed >= minGapMs ? settleMs : Math.max(settleMs, minGapMs - elapsed);
    timer = setTimer(fire, delay);
  };

  const requestFleet = (includeProjects = false) => {
    needsAllWorkers = true;
    if (includeProjects) {
      needsProjects = true;
    }
    // why: the whole-fleet read covers every crew, so the Captains waiting for their own read need none
    dirtyMissions.clear();
    arm();
  };
  const requestMissionWorkers = (missionId: string) => {
    if (!needsAllWorkers) {
      dirtyMissions.add(missionId);
    }
    arm();
  };

  return {
    requestFleet,
    requestMissions() {
      needsMissions = true;
      arm();
    },
    requestMissionWorkers,
    noteMissionOrWorkerEvent(eventType, missionId) {
      const scope = fleetSyncScopeForEvent(eventType, missionId);
      if (scope.kind === "mission-workers") {
        requestMissionWorkers(scope.missionId);
      } else {
        requestFleet(false);
      }
    },
    dispose() {
      disposed = true;
      if (armed) {
        clearTimer(timer);
      }
      armed = false;
      timer = null;
      dirtyMissions.clear();
    },
  };
}

/** Runs `task` over `items` with at most `limit` running at once, and never rejects. */
export async function mapSettledWithLimit<T, R>(
  items: readonly T[],
  limit: number,
  task: (item: T) => Promise<R>,
): Promise<readonly PromiseSettledResult<R>[]> {
  const results: PromiseSettledResult<R>[] = Array.from({ length: items.length });
  let cursor = 0;
  const worker = async () => {
    while (cursor < items.length) {
      const idx = cursor;
      cursor += 1;
      try {
        results[idx] = { status: "fulfilled", value: await task(items[idx]!) };
      } catch (reason) {
        results[idx] = { status: "rejected", reason };
      }
    }
  };
  const lanes = Math.max(1, Math.min(limit, items.length));
  await Promise.all(Array.from({ length: lanes }, worker));
  return results;
}

/** The one call a crew read needs from the API client. */
export interface CrewReader {
  readonly listWorkers: (
    missionId: string,
    opts: { readonly lite: true },
  ) => Promise<{ readonly workers: readonly Worker[] }>;
}

/**
 * Reads the crews of the named Captains, a few at a time. Each is a light read of that Captain alone,
 * so its size follows the size of one crew and not of the fleet. One failed read fails only itself.
 */
export function readMissionCrews(
  reader: CrewReader,
  missionIds: readonly string[],
  lanes: number = DEFAULT_CREW_READ_LANES,
): Promise<readonly PromiseSettledResult<{ readonly workers: readonly Worker[] }>[]> {
  return mapSettledWithLimit(missionIds, lanes, (missionId) =>
    reader.listWorkers(missionId, { lite: true }),
  );
}
