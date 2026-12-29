import { useCallback, useSyncExternalStore } from "react";
import type { AgentRunStatus } from "../api/types";
import { isRunStateBusy } from "../utils/workerActivity";
import {
  foldCaptainRunStates,
  foldWorkerRunStates,
  reconcileRunStates,
  sameRunStatus,
  type RunStateEvent,
  type RunStateMap,
} from "./runStatus";

// why: live status reports arrive many times a second; held here and not in the console's own state, a
// report redraws only the row or badge that shows that one agent, and nothing above it

type Listener = () => void;

const EMPTY_STATES: RunStateMap = Object.freeze({});

/** Every Captain's run status, keyed by Captain id. */
let captainStates: RunStateMap = EMPTY_STATES;
/** The open Captain's crew, keyed by crewmate id. Other Captains' crews are not held. */
let workerStates: RunStateMap = EMPTY_STATES;
/** The busy crewmates among `workerStates`. Replaced only when a crewmate starts or stops being busy. */
let busyWorkerStates: RunStateMap = EMPTY_STATES;
let anyBusy = false;

const captainListeners = new Map<string, Set<Listener>>();
const workerListeners = new Map<string, Set<Listener>>();
const captainMapListeners = new Set<Listener>();
const workerMapListeners = new Set<Listener>();
const busyWorkerListeners = new Set<Listener>();
const anyBusyListeners = new Set<Listener>();

function someBusy(states: RunStateMap): boolean {
  for (const key in states) {
    if (isRunStateBusy(states[key])) {
      return true;
    }
  }
  return false;
}

function deriveBusyWorkers(prevBusy: RunStateMap, workers: RunStateMap): RunStateMap {
  let next: Record<string, AgentRunStatus> | null = null;
  let count = 0;
  let sameMembers = true;
  for (const id in workers) {
    const status = workers[id]!;
    if (!isRunStateBusy(status)) {
      continue;
    }
    count += 1;
    next ??= {};
    next[id] = status;
    if (prevBusy[id] === undefined) {
      sameMembers = false;
    }
  }
  if (sameMembers && count === Object.keys(prevBusy).length) {
    return prevBusy;
  }
  return next ?? EMPTY_STATES;
}

function notifyAll(listeners: ReadonlySet<Listener>): void {
  for (const listener of listeners) {
    listener();
  }
}

function notifyChangedKeys(
  listenersByKey: ReadonlyMap<string, ReadonlySet<Listener>>,
  prev: RunStateMap,
  next: RunStateMap,
): void {
  for (const [key, listeners] of listenersByKey) {
    if (prev[key] !== next[key]) {
      notifyAll(listeners);
    }
  }
}

function commit(nextCaptains: RunStateMap, nextWorkers: RunStateMap): void {
  const prevCaptains = captainStates;
  const prevWorkers = workerStates;
  if (nextCaptains === prevCaptains && nextWorkers === prevWorkers) {
    return;
  }
  const prevBusyWorkers = busyWorkerStates;
  const prevAnyBusy = anyBusy;
  captainStates = nextCaptains;
  workerStates = nextWorkers;
  if (nextWorkers !== prevWorkers) {
    busyWorkerStates = deriveBusyWorkers(prevBusyWorkers, nextWorkers);
  }
  anyBusy = someBusy(nextCaptains) || busyWorkerStates !== EMPTY_STATES;
  // why: every value is in place before anyone is told, so a listener that reads another value sees this update whole
  if (nextCaptains !== prevCaptains) {
    notifyChangedKeys(captainListeners, prevCaptains, nextCaptains);
    notifyAll(captainMapListeners);
  }
  if (nextWorkers !== prevWorkers) {
    notifyChangedKeys(workerListeners, prevWorkers, nextWorkers);
    notifyAll(workerMapListeners);
  }
  if (busyWorkerStates !== prevBusyWorkers) {
    notifyAll(busyWorkerListeners);
  }
  if (anyBusy !== prevAnyBusy) {
    notifyAll(anyBusyListeners);
  }
}

function withStatus(states: RunStateMap, key: string, status: AgentRunStatus): RunStateMap {
  return sameRunStatus(states[key], status) ? states : { ...states, [key]: status };
}

/**
 * Applies a batch of live status reports. Captain reports are kept for every Captain; crewmate reports
 * only for the crew of `activeMissionId`, the Captain whose room is open.
 */
export function applyRunStateEvents(
  events: readonly RunStateEvent[],
  activeMissionId: string | null,
): void {
  commit(
    foldCaptainRunStates(captainStates, events),
    foldWorkerRunStates(workerStates, events, activeMissionId),
  );
}

/** Replaces every Captain's status with a fresh read. A Captain the read leaves out is forgotten. */
export function reconcileCaptainRunStates(snapshot: RunStateMap): void {
  commit(reconcileRunStates(captainStates, snapshot), workerStates);
}

/** Replaces the open Captain's crew statuses with a fresh read. */
export function reconcileWorkerRunStates(snapshot: RunStateMap): void {
  commit(captainStates, reconcileRunStates(workerStates, snapshot));
}

export function setCaptainRunState(missionId: string, status: AgentRunStatus): void {
  commit(withStatus(captainStates, missionId, status), workerStates);
}

export function setWorkerRunState(workerId: string, status: AgentRunStatus): void {
  commit(captainStates, withStatus(workerStates, workerId, status));
}

/** Forgets the crew statuses, for when another Captain's room opens. */
export function clearWorkerRunStates(): void {
  commit(captainStates, EMPTY_STATES);
}

/** Forgets everything, for when the console closes. */
export function resetRunStates(): void {
  commit(EMPTY_STATES, EMPTY_STATES);
}

export function getCaptainRunState(missionId: string | null | undefined): AgentRunStatus | null {
  return missionId ? (captainStates[missionId] ?? null) : null;
}

export function getWorkerRunState(workerId: string | null | undefined): AgentRunStatus | null {
  return workerId ? (workerStates[workerId] ?? null) : null;
}

export function getCaptainRunStates(): RunStateMap {
  return captainStates;
}

export function getWorkerRunStates(): RunStateMap {
  return workerStates;
}

/**
 * The busy crewmates of the open Captain. Whether a crewmate counts as active asks only whether it is
 * busy, so this stays the same object until a crewmate starts or stops being busy; the statuses in it
 * can be older than the newest report and must not be shown.
 */
export function getBusyCrewRunStates(): RunStateMap {
  return busyWorkerStates;
}

export function isAnyAgentBusy(): boolean {
  return anyBusy;
}

function subscribeKey(
  listenersByKey: Map<string, Set<Listener>>,
  key: string,
  listener: Listener,
): () => void {
  let set = listenersByKey.get(key);
  if (!set) {
    set = new Set();
    listenersByKey.set(key, set);
  }
  set.add(listener);
  return () => {
    const cur = listenersByKey.get(key);
    if (!cur) {
      return;
    }
    cur.delete(listener);
    if (cur.size === 0) {
      listenersByKey.delete(key);
    }
  };
}

function subscribeSet(listeners: Set<Listener>, listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

const NO_SUBSCRIPTION = (): (() => void) => () => {};
const NO_STATUS = (): AgentRunStatus | null => null;
const NO_STATES = (): RunStateMap => EMPTY_STATES;

/** One Captain's status. Draws again only when that Captain's status changes. */
export function useCaptainRunState(missionId: string | null | undefined): AgentRunStatus | null {
  const id = missionId || null;
  const subscribe = useCallback(
    (onChange: Listener) =>
      id === null ? NO_SUBSCRIPTION() : subscribeKey(captainListeners, id, onChange),
    [id],
  );
  const read = useCallback(() => getCaptainRunState(id), [id]);
  return useSyncExternalStore(subscribe, read, NO_STATUS);
}

/** One crewmate's status. Draws again only when that crewmate's status changes. */
export function useWorkerRunState(workerId: string | null | undefined): AgentRunStatus | null {
  const id = workerId || null;
  const subscribe = useCallback(
    (onChange: Listener) =>
      id === null ? NO_SUBSCRIPTION() : subscribeKey(workerListeners, id, onChange),
    [id],
  );
  const read = useCallback(() => getWorkerRunState(id), [id]);
  return useSyncExternalStore(subscribe, read, NO_STATUS);
}

/** The status of whoever a room belongs to: the crewmate when there is one, the Captain otherwise. */
export function useRoomRunState(
  missionId: string | null | undefined,
  workerId: string | null | undefined,
): AgentRunStatus | null {
  const captain = useCaptainRunState(workerId ? null : missionId);
  const worker = useWorkerRunState(workerId);
  return workerId ? worker : captain;
}

/** See `getBusyCrewRunStates`. Pass false where the answer is not shown, and nothing is listened for. */
export function useBusyCrewRunStates(enabled = true): RunStateMap {
  const subscribe = useCallback(
    (onChange: Listener) =>
      enabled ? subscribeSet(busyWorkerListeners, onChange) : NO_SUBSCRIPTION(),
    [enabled],
  );
  return useSyncExternalStore(subscribe, enabled ? getBusyCrewRunStates : NO_STATES, NO_STATES);
}

const subscribeAnyBusy = (onChange: Listener): (() => void) =>
  subscribeSet(anyBusyListeners, onChange);
const NOT_BUSY = (): boolean => false;

/** Whether any Captain, or any crewmate of the open Captain, is busy. Draws again only when that flips. */
export function useAnyAgentBusy(): boolean {
  return useSyncExternalStore(subscribeAnyBusy, isAnyAgentBusy, NOT_BUSY);
}

/** Every Captain's status at once, for a view that lists them all. Draws again on every change while enabled. */
export function useCaptainRunStates(enabled = true): RunStateMap {
  const subscribe = useCallback(
    (onChange: Listener) =>
      enabled ? subscribeSet(captainMapListeners, onChange) : NO_SUBSCRIPTION(),
    [enabled],
  );
  return useSyncExternalStore(subscribe, enabled ? getCaptainRunStates : NO_STATES, NO_STATES);
}

/** The open Captain's whole crew at once. Draws again on every change while enabled. */
export function useWorkerRunStates(enabled = true): RunStateMap {
  const subscribe = useCallback(
    (onChange: Listener) =>
      enabled ? subscribeSet(workerMapListeners, onChange) : NO_SUBSCRIPTION(),
    [enabled],
  );
  return useSyncExternalStore(subscribe, enabled ? getWorkerRunStates : NO_STATES, NO_STATES);
}

/** How often a busy agent's row checks whether the agent has gone quiet. */
const RUN_HEALTH_TICK_MS = 5000;

let healthTick = 0;
let healthTimer: ReturnType<typeof setInterval> | null = null;
const healthListeners = new Set<Listener>();

function subscribeHealthTick(listener: Listener): () => void {
  healthListeners.add(listener);
  if (healthTimer === null) {
    healthTimer = setInterval(() => {
      healthTick += 1;
      notifyAll(healthListeners);
    }, RUN_HEALTH_TICK_MS);
  }
  return () => {
    healthListeners.delete(listener);
    if (healthListeners.size === 0 && healthTimer !== null) {
      clearInterval(healthTimer);
      healthTimer = null;
    }
  };
}

const readHealthTick = (): number => healthTick;
const NO_TICK = (): number => 0;

/**
 * Draws the caller again every few seconds while `enabled`.
 * why: a stalled agent sends no reports, so the row that says how long it has been quiet has to look at the clock itself
 */
export function useRunHealthTick(enabled: boolean): void {
  useSyncExternalStore(
    enabled ? subscribeHealthTick : NO_SUBSCRIPTION,
    enabled ? readHealthTick : NO_TICK,
    NO_TICK,
  );
}
