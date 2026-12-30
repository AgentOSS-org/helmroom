import type { AgentRunStatus, PromptCacheTelemetry, TopologyResponse } from "../api/types";
import { isRunStateBusy } from "../utils/workerActivity";

export type RunStateMap = Readonly<Record<string, AgentRunStatus>>;

export function sameCacheTelemetry(a: PromptCacheTelemetry, b: PromptCacheTelemetry): boolean {
  return (
    a.cache_ttl_secs === b.cache_ttl_secs &&
    a.cache_touched_at === b.cache_touched_at &&
    a.last_turn_cache_read_tokens === b.last_turn_cache_read_tokens &&
    a.last_turn_cache_write_tokens === b.last_turn_cache_write_tokens &&
    a.last_turn_input_tokens === b.last_turn_input_tokens
  );
}

export function sameRunStatus(
  a: AgentRunStatus | null | undefined,
  b: AgentRunStatus | null | undefined,
): boolean {
  if (a === b) {
    return true;
  }
  if (!a || !b) {
    return false;
  }
  if (
    a.phase !== b.phase ||
    a.detail !== b.detail ||
    a.provider !== b.provider ||
    a.model !== b.model ||
    a.session_active !== b.session_active ||
    a.updated_at !== b.updated_at ||
    a.started_at !== b.started_at ||
    a.pid !== b.pid ||
    a.last_activity_at !== b.last_activity_at ||
    a.queued_turns !== b.queued_turns ||
    a.queued_human_turns !== b.queued_human_turns ||
    a.queued_auto_turns !== b.queued_auto_turns ||
    a.waiting_on_background !== b.waiting_on_background ||
    a.last_output_preview !== b.last_output_preview ||
    a.pid_alive !== b.pid_alive ||
    (a.sandbox?.stage ?? null) !== (b.sandbox?.stage ?? null) ||
    (a.sandbox?.provider ?? null) !== (b.sandbox?.provider ?? null) ||
    (a.sandbox?.detail ?? null) !== (b.sandbox?.detail ?? null) ||
    !sameCacheTelemetry(a, b)
  ) {
    return false;
  }
  const qa = a.queued_items ?? [];
  const qb = b.queued_items ?? [];
  if (qa.length !== qb.length) {
    return false;
  }
  for (let i = 0; i < qa.length; i += 1) {
    if (qa[i]?.id !== qb[i]?.id || qa[i]?.preview !== qb[i]?.preview) {
      return false;
    }
  }
  return true;
}

/** One `agent.state` event: the full run status of a Captain (no worker id) or of a crewmate. */
export interface RunStateEvent {
  readonly missionId: string;
  readonly workerId: string | null;
  readonly status: AgentRunStatus;
}

/** Events for the same agent share a key, so only the newest status of each agent needs applying. */
export function runStateEventKey(ev: RunStateEvent): string {
  return `${ev.missionId}\u0000${ev.workerId ?? ""}`;
}

function applyStatuses(
  prev: RunStateMap,
  events: readonly RunStateEvent[],
  pick: (ev: RunStateEvent) => string | null,
): RunStateMap {
  let next: Record<string, AgentRunStatus> | null = null;
  for (const ev of events) {
    const key = pick(ev);
    if (key === null) {
      continue;
    }
    if (sameRunStatus((next ?? prev)[key], ev.status)) {
      continue;
    }
    if (next === null) {
      next = { ...prev };
    }
    next[key] = ev.status;
  }
  return next ?? prev;
}

/** Applies Captain events, in order, to the map keyed by Captain id. Returns `prev` when nothing changes. */
export function foldCaptainRunStates(
  prev: RunStateMap,
  events: readonly RunStateEvent[],
): RunStateMap {
  return applyStatuses(prev, events, (ev) => (ev.workerId === null ? ev.missionId : null));
}

/** Applies crewmate events of the open Captain, in order. Returns `prev` when nothing changes. */
export function foldWorkerRunStates(
  prev: RunStateMap,
  events: readonly RunStateEvent[],
  activeMissionId: string | null,
): RunStateMap {
  if (activeMissionId === null) {
    return prev;
  }
  return applyStatuses(prev, events, (ev) =>
    ev.workerId !== null && ev.missionId === activeMissionId ? ev.workerId : null,
  );
}

/** Applies every event to a fleet map snapshot. Returns `prev` when nothing changes. */
export function foldTopologyRunStates(
  prev: TopologyResponse | null,
  events: readonly RunStateEvent[],
): TopologyResponse | null {
  if (!prev) {
    return prev;
  }
  const captains = foldCaptainRunStates(prev.captain_run_states, events);
  const workers = applyStatuses(prev.worker_run_states, events, (ev) => ev.workerId);
  if (captains === prev.captain_run_states && workers === prev.worker_run_states) {
    return prev;
  }
  return { ...prev, captain_run_states: captains, worker_run_states: workers };
}

/**
 * Replaces a run state map with a fresh snapshot while keeping the identity of everything
 * that did not change, so a refetch that brings no news causes no re-render.
 */
export function reconcileRunStates(prev: RunStateMap, next: RunStateMap): RunStateMap {
  if (prev === next) {
    return prev;
  }
  const nextKeys = Object.keys(next);
  let changed = nextKeys.length !== Object.keys(prev).length;
  const out: Record<string, AgentRunStatus> = {};
  for (const key of nextKeys) {
    const incoming = next[key]!;
    const existing = prev[key];
    if (existing && sameRunStatus(existing, incoming)) {
      out[key] = existing;
    } else {
      out[key] = incoming;
      changed = true;
    }
  }
  return changed ? out : prev;
}

export interface TurnEndWatch {
  /**
   * Notes one status report and says whether it ends a turn: the agent was busy and no longer is.
   * `held` is the status the console holds for the agent, used the first time the agent reports.
   */
  readonly note: (ev: RunStateEvent, held: AgentRunStatus | null | undefined) => boolean;
  readonly clear: () => void;
}

/**
 * Watches every status report as it arrives, before reports are batched for drawing.
 * why: a batch keeps only an agent's newest report, so a turn that ends and the next that starts within one batch would look like one unbroken turn
 */
export function createTurnEndWatch(): TurnEndWatch {
  const busyByAgent = new Map<string, boolean>();
  return {
    note(ev, held) {
      const key = runStateEventKey(ev);
      const wasBusy = busyByAgent.get(key) ?? isRunStateBusy(held);
      const busy = isRunStateBusy(ev.status);
      busyByAgent.set(key, busy);
      return wasBusy && !busy;
    },
    clear() {
      busyByAgent.clear();
    },
  };
}
