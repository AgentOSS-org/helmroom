import type { Mission, Worker } from "../api/types";

/** What a chat room needs to know about a Captain to name it and draw its portrait. */
export interface CaptainRef {
  readonly id: string;
  readonly captain_name: string;
  readonly captain_avatar: string;
}

/** What a chat room needs to know about a crewmate; none of it changes while the crewmate works. */
export interface CrewRef {
  readonly id: string;
  readonly mission_id: string;
  readonly parent_worker_id: string | null;
  readonly name: string;
  readonly avatar: string;
  readonly role?: Worker["role"];
  readonly state: Worker["state"];
}

function sameCaptainRef(a: CaptainRef, m: Mission): boolean {
  return a.id === m.id && a.captain_name === m.captain_name && a.captain_avatar === m.captain_avatar;
}

function sameCrewRef(a: CrewRef, w: Worker): boolean {
  return (
    a.id === w.id &&
    a.mission_id === w.mission_id &&
    a.parent_worker_id === w.parent_worker_id &&
    a.name === w.name &&
    a.avatar === w.avatar &&
    a.role === w.role &&
    a.state === w.state
  );
}

/**
 * Lists every Captain by name and portrait. The same list comes back, entry for entry, until a Captain
 * is added, removed, reordered, or renamed, so token counts ticking in another Captain redraw nothing.
 */
export function deriveCaptainRefs(
  prev: readonly CaptainRef[],
  missions: readonly Mission[],
): readonly CaptainRef[] {
  let changed = prev.length !== missions.length;
  const out: CaptainRef[] = [];
  for (let i = 0; i < missions.length; i += 1) {
    const m = missions[i]!;
    const existing = prev[i];
    if (existing && sameCaptainRef(existing, m)) {
      out.push(existing);
    } else {
      out.push({ id: m.id, captain_name: m.captain_name, captain_avatar: m.captain_avatar });
      changed = true;
    }
  }
  return changed ? out : prev;
}

/**
 * Lists one Captain's crew by name, portrait, parent, and state. The same list comes back until one of
 * those changes, so a crewmate's token counts and summaries ticking redraw nothing that only names it.
 */
export function deriveCrewRefs(
  prev: readonly CrewRef[],
  workers: readonly Worker[],
): readonly CrewRef[] {
  let changed = prev.length !== workers.length;
  const out: CrewRef[] = [];
  for (let i = 0; i < workers.length; i += 1) {
    const w = workers[i]!;
    const existing = prev[i];
    if (existing && sameCrewRef(existing, w)) {
      out.push(existing);
    } else {
      out.push({
        id: w.id,
        mission_id: w.mission_id,
        parent_worker_id: w.parent_worker_id,
        name: w.name,
        avatar: w.avatar,
        ...(w.role !== undefined ? { role: w.role } : {}),
        state: w.state,
      });
      changed = true;
    }
  }
  return changed ? out : prev;
}

/** The chain of crewmates from the Captain's direct report down to `activeId`. */
export function buildCrewBreadcrumbs<T extends Pick<CrewRef, "id" | "parent_worker_id">>(
  crew: readonly T[],
  activeId: string | null,
): T[] {
  if (!activeId) {
    return [];
  }
  const byId = new Map<string, T>();
  for (const w of crew) {
    byId.set(w.id, w);
  }
  const chain: T[] = [];
  const seen = new Set<string>();
  let cur: string | null = activeId;
  while (cur && !seen.has(cur)) {
    seen.add(cur);
    const node = byId.get(cur);
    if (!node) {
      break;
    }
    chain.push(node);
    cur = node.parent_worker_id;
  }
  chain.reverse();
  return chain;
}

/** Every crewmate below `rootId`, nearest first. */
export function collectCrewDescendants(crew: readonly CrewRef[], rootId: string): CrewRef[] {
  const byParent = new Map<string, CrewRef[]>();
  for (const w of crew) {
    if (w.parent_worker_id) {
      const list = byParent.get(w.parent_worker_id);
      if (list) {
        list.push(w);
      } else {
        byParent.set(w.parent_worker_id, [w]);
      }
    }
  }
  const out: CrewRef[] = [];
  const queue: CrewRef[] = [...(byParent.get(rootId) ?? [])];
  const seen = new Set<string>([rootId]);
  while (queue.length > 0) {
    const cur = queue.shift()!;
    if (seen.has(cur.id)) {
      continue;
    }
    seen.add(cur.id);
    out.push(cur);
    for (const child of byParent.get(cur.id) ?? []) {
      queue.push(child);
    }
  }
  return out;
}

/** How many crewmates have not been stopped, failed, or merged. */
export function countOpenCrew(crew: readonly CrewRef[]): number {
  let count = 0;
  for (const w of crew) {
    if (w.state !== "aborted" && w.state !== "failed" && w.state !== "merged") {
      count += 1;
    }
  }
  return count;
}
