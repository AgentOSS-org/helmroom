import { useCallback, useSyncExternalStore } from "react";
import type { AgentRunStatus } from "../api/types";
import { isRunStateBusy } from "../utils/workerActivity";
import {
  CHAT_HEADER_LANE,
  LEFT_RAIL_LANE,
  RIGHT_RAIL_LANE,
  createLaneListeners,
  pageLanes,
  type PaintLane,
} from "./paintLanes";
import {
  foldCaptainRunStates,
  foldWorkerRunStates,
  reconcileRunStates,
  sameRunStatus,
  type RunStateEvent,
  type RunStateMap,
} from "./runStatus";

// why: live status reports arrive many times a second; held here and not in the console's own state, a
// report redraws only the row or badge that shows that one agent, and nothing above it.
// A new value is in place at once; whoever shows it is told in the frame of their part of the page
// (lib/paintLanes.ts), so a batch of reports never repaints both rails and the room in one frame

type Listener = () => void;
/** The listeners of one value, by their number in `listeners`. */
type Slots = Set<number>;

const listeners = createLaneListeners(pageLanes);

const EMPTY_STATES: RunStateMap = Object.freeze({});

/** Every Captain's run status, keyed by Captain id. */
let captainStates: RunStateMap = EMPTY_STATES;
/** The open Captain's crew, keyed by crewmate id. */
let workerStates: RunStateMap = EMPTY_STATES;
let openMissionId: string | null = null;
/**
 * The crews of other Captains whose rooms were open before, by Captain id, kept up to date by the same reports.
 * why: going back to a Captain then shows its crew's statuses in the first frame
 */
const heldCrews = new Map<string, RunStateMap>();
/** Most crews kept besides the open one. */
const MAX_HELD_CREWS = 40;
/** The busy crewmates among `workerStates`. Replaced only when a crewmate starts or stops being busy. */
let busyWorkerStates: RunStateMap = EMPTY_STATES;
let anyBusy = false;

const captainListeners = new Map<string, Slots>();
const workerListeners = new Map<string, Slots>();
const captainMapListeners: Slots = new Set();
const workerMapListeners: Slots = new Set();
const busyWorkerListeners: Slots = new Set();
const anyBusyListeners: Slots = new Set();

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

function markAll(slots: ReadonlySet<number>): void {
  for (const slot of slots) {
    listeners.mark(slot);
  }
}

function markChangedKeys(
  slotsByKey: ReadonlyMap<string, ReadonlySet<number>>,
  prev: RunStateMap,
  next: RunStateMap,
): void {
  for (const [key, slots] of slotsByKey) {
    if (prev[key] !== next[key]) {
      markAll(slots);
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
    markChangedKeys(captainListeners, prevCaptains, nextCaptains);
    markAll(captainMapListeners);
  }
  if (nextWorkers !== prevWorkers) {
    markChangedKeys(workerListeners, prevWorkers, nextWorkers);
    markAll(workerMapListeners);
  }
  if (busyWorkerStates !== prevBusyWorkers) {
    markAll(busyWorkerListeners);
  }
  if (anyBusy !== prevAnyBusy) {
    markAll(anyBusyListeners);
  }
  listeners.send();
}

function withStatus(states: RunStateMap, key: string, status: AgentRunStatus): RunStateMap {
  return sameRunStatus(states[key], status) ? states : { ...states, [key]: status };
}

/**
 * Applies a batch of live status reports. Captain reports are kept for every Captain; crewmate reports
 * for the Captain whose room is open and for those whose room was open before.
 */
export function applyRunStateEvents(events: readonly RunStateEvent[]): void {
  for (const [missionId, crew] of heldCrews) {
    heldCrews.set(missionId, foldWorkerRunStates(crew, events, missionId));
  }
  commit(
    foldCaptainRunStates(captainStates, events),
    foldWorkerRunStates(workerStates, events, openMissionId),
  );
}

/**
 * Says whose room is open, or null for none, and brings back that crew's statuses when they are held.
 * Call it in the same step that opens the room, so the crew is drawn once with its statuses in place.
 */
export function openCrewRunStates(missionId: string | null): void {
  if (missionId === openMissionId) {
    return;
  }
  if (openMissionId !== null) {
    heldCrews.delete(openMissionId);
    heldCrews.set(openMissionId, workerStates);
    if (heldCrews.size > MAX_HELD_CREWS) {
      heldCrews.delete(heldCrews.keys().next().value!);
    }
  }
  openMissionId = missionId;
  const held = missionId === null ? undefined : heldCrews.get(missionId);
  if (missionId !== null) {
    heldCrews.delete(missionId);
  }
  commit(captainStates, held ?? EMPTY_STATES);
}

/** Forgets the crews held for later, for when reports may have been missed. */
export function forgetHeldCrews(): void {
  heldCrews.clear();
}

/** Replaces every Captain's status with a fresh read. A Captain the read leaves out is forgotten. */
export function reconcileCaptainRunStates(snapshot: RunStateMap): void {
  commit(reconcileRunStates(captainStates, snapshot), workerStates);
}

/** Replaces one Captain's crew statuses with a fresh read. The read is dropped when that Captain's room is no longer open. */
export function reconcileWorkerRunStates(missionId: string, snapshot: RunStateMap): void {
  if (missionId === openMissionId) {
    commit(captainStates, reconcileRunStates(workerStates, snapshot));
  }
}

export function setCaptainRunState(missionId: string, status: AgentRunStatus): void {
  commit(withStatus(captainStates, missionId, status), workerStates);
}

export function setWorkerRunState(workerId: string, status: AgentRunStatus): void {
  commit(captainStates, withStatus(workerStates, workerId, status));
}

/** Forgets the status of a crewmate that has finished or is gone. */
export function forgetWorkerRunState(workerId: string): void {
  if (workerStates[workerId] !== undefined) {
    const { [workerId]: _gone, ...rest } = workerStates;
    commit(captainStates, rest);
  }
  for (const [missionId, crew] of heldCrews) {
    if (crew[workerId] !== undefined) {
      const { [workerId]: _gone, ...rest } = crew;
      heldCrews.set(missionId, rest);
    }
  }
}

/** Forgets everything, for when the console closes. */
export function resetRunStates(): void {
  heldCrews.clear();
  openMissionId = null;
  commit(EMPTY_STATES, EMPTY_STATES);
}

export function getCaptainRunState(missionId: string | null | undefined): AgentRunStatus | null {
  return missionId ? (captainStates[missionId] ?? null) : null;
}

export function getWorkerRunState(workerId: string | null | undefined): AgentRunStatus | null {
  return workerId ? (workerStates[workerId] ?? null) : null;
}

/**
 * Whether an agent of the open Captain, or this Captain itself, is known to be busy, but not at what.
 * why: of a Captain nobody looks at, the daemon says only who starts and who stops
 */
export function lacksStatusDetail(missionId: string): boolean {
  const isThin = (status: AgentRunStatus | null | undefined) =>
    isRunStateBusy(status) && status?.detail === "";
  return (
    isThin(captainStates[missionId]) ||
    (missionId === openMissionId && Object.values(workerStates).some(isThin))
  );
}

/** The live status of the room's agent: the crewmate when there is one, else the Captain. */
export function getRoomRunState(
  missionId: string | null | undefined,
  workerId: string | null | undefined,
): AgentRunStatus | null {
  return workerId ? getWorkerRunState(workerId) : getCaptainRunState(missionId);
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
  slotsByKey: Map<string, Slots>,
  key: string,
  lane: PaintLane,
  listener: Listener,
): () => void {
  let set = slotsByKey.get(key);
  if (!set) {
    set = new Set();
    slotsByKey.set(key, set);
  }
  const slot = listeners.add(lane, listener);
  set.add(slot);
  return () => {
    listeners.remove(slot);
    const cur = slotsByKey.get(key);
    if (!cur) {
      return;
    }
    cur.delete(slot);
    if (cur.size === 0) {
      slotsByKey.delete(key);
    }
  };
}

function subscribeSet(slots: Slots, lane: PaintLane, listener: Listener): () => void {
  const slot = listeners.add(lane, listener);
  slots.add(slot);
  return () => {
    slots.delete(slot);
    listeners.remove(slot);
  };
}

/** Tells everyone who is still waiting for their frame, for a caller that must see the page up to date now. */
export function flushRunStateListeners(): void {
  pageLanes.flush();
}

const NO_SUBSCRIPTION = (): (() => void) => () => {};
const NO_STATUS = (): AgentRunStatus | null => null;
const NO_STATES = (): RunStateMap => EMPTY_STATES;

/** One Captain's status. Draws again only when that Captain's status changes, in the frame of `lane`. */
export function useCaptainRunState(
  missionId: string | null | undefined,
  lane: PaintLane = LEFT_RAIL_LANE,
): AgentRunStatus | null {
  const id = missionId || null;
  const subscribe = useCallback(
    (onChange: Listener) =>
      id === null ? NO_SUBSCRIPTION() : subscribeKey(captainListeners, id, lane, onChange),
    [id, lane],
  );
  const read = useCallback(() => getCaptainRunState(id), [id]);
  return useSyncExternalStore(subscribe, read, NO_STATUS);
}

/** One crewmate's status. Draws again only when that crewmate's status changes, in the frame of `lane`. */
export function useWorkerRunState(
  workerId: string | null | undefined,
  lane: PaintLane = RIGHT_RAIL_LANE,
): AgentRunStatus | null {
  const id = workerId || null;
  const subscribe = useCallback(
    (onChange: Listener) =>
      id === null ? NO_SUBSCRIPTION() : subscribeKey(workerListeners, id, lane, onChange),
    [id, lane],
  );
  const read = useCallback(() => getWorkerRunState(id), [id]);
  return useSyncExternalStore(subscribe, read, NO_STATUS);
}

/** The status of whoever a room belongs to: the crewmate when there is one, the Captain otherwise. */
export function useRoomRunState(
  missionId: string | null | undefined,
  workerId: string | null | undefined,
  lane: PaintLane = CHAT_HEADER_LANE,
): AgentRunStatus | null {
  const captain = useCaptainRunState(workerId ? null : missionId, lane);
  const worker = useWorkerRunState(workerId, lane);
  return workerId ? worker : captain;
}

/**
 * One value worked out from the status of whoever a room belongs to. Draws again only when `pick`
 * answers something else, so a part of the room that asks a yes-or-no question sleeps through the
 * reports that do not change the answer. `pick` must be a function made once, and return a plain value.
 */
export function useRoomRunValue<T extends string | number | boolean | null | undefined>(
  missionId: string | null | undefined,
  workerId: string | null | undefined,
  pick: (status: AgentRunStatus | null) => T,
  lane: PaintLane = CHAT_HEADER_LANE,
): T {
  const captainId = workerId ? null : missionId || null;
  const crewId = workerId || null;
  const subscribe = useCallback(
    (onChange: Listener) =>
      crewId !== null
        ? subscribeKey(workerListeners, crewId, lane, onChange)
        : captainId !== null
          ? subscribeKey(captainListeners, captainId, lane, onChange)
          : NO_SUBSCRIPTION(),
    [captainId, crewId, lane],
  );
  const read = useCallback(
    () => pick(crewId !== null ? getWorkerRunState(crewId) : getCaptainRunState(captainId)),
    [captainId, crewId, pick],
  );
  return useSyncExternalStore(subscribe, read, () => pick(null));
}

/** See `getBusyCrewRunStates`. Pass false where the answer is not shown, and nothing is listened for. */
export function useBusyCrewRunStates(
  enabled = true,
  lane: PaintLane = RIGHT_RAIL_LANE,
): RunStateMap {
  const subscribe = useCallback(
    (onChange: Listener) =>
      enabled ? subscribeSet(busyWorkerListeners, lane, onChange) : NO_SUBSCRIPTION(),
    [enabled, lane],
  );
  return useSyncExternalStore(subscribe, enabled ? getBusyCrewRunStates : NO_STATES, NO_STATES);
}

const subscribeAnyBusy = (onChange: Listener): (() => void) =>
  subscribeSet(anyBusyListeners, CHAT_HEADER_LANE, onChange);
const NOT_BUSY = (): boolean => false;

/** Whether any Captain, or any crewmate of the open Captain, is busy. Draws again only when that flips. */
export function useAnyAgentBusy(): boolean {
  return useSyncExternalStore(subscribeAnyBusy, isAnyAgentBusy, NOT_BUSY);
}

/** Every Captain's status at once, for a view that lists them all. Draws again on every change while enabled. */
export function useCaptainRunStates(enabled = true): RunStateMap {
  const subscribe = useCallback(
    (onChange: Listener) =>
      enabled ? subscribeSet(captainMapListeners, CHAT_HEADER_LANE, onChange) : NO_SUBSCRIPTION(),
    [enabled],
  );
  return useSyncExternalStore(subscribe, enabled ? getCaptainRunStates : NO_STATES, NO_STATES);
}

/** The open Captain's whole crew at once. Draws again on every change while enabled. */
export function useWorkerRunStates(enabled = true): RunStateMap {
  const subscribe = useCallback(
    (onChange: Listener) =>
      enabled ? subscribeSet(workerMapListeners, CHAT_HEADER_LANE, onChange) : NO_SUBSCRIPTION(),
    [enabled],
  );
  return useSyncExternalStore(subscribe, enabled ? getWorkerRunStates : NO_STATES, NO_STATES);
}

/** How often a busy agent's row checks whether the agent has gone quiet. */
const RUN_HEALTH_TICK_MS = 5000;

let healthTick = 0;
let healthTimer: ReturnType<typeof setInterval> | null = null;
const healthListeners: Slots = new Set();

function subscribeHealthTick(lane: PaintLane, listener: Listener): () => void {
  const stop = subscribeSet(healthListeners, lane, listener);
  if (healthTimer === null) {
    healthTimer = setInterval(() => {
      healthTick += 1;
      markAll(healthListeners);
      listeners.send();
    }, RUN_HEALTH_TICK_MS);
  }
  return () => {
    stop();
    if (healthListeners.size === 0 && healthTimer !== null) {
      clearInterval(healthTimer);
      healthTimer = null;
    }
  };
}

// why: subscribing again on every draw would be wasted work, so each lane has one function made once
const HEALTH_TICK_BY_LANE = ([0, 1, 2, 3] as const).map(
  (lane) => (listener: Listener) => subscribeHealthTick(lane, listener),
);

const readHealthTick = (): number => healthTick;
const NO_TICK = (): number => 0;

/**
 * Draws the caller again every few seconds while `enabled`.
 * why: a stalled agent sends no reports, so the row that says how long it has been quiet has to look at the clock itself
 */
export function useRunHealthTick(enabled: boolean, lane: PaintLane = LEFT_RAIL_LANE): void {
  useSyncExternalStore(
    enabled ? HEALTH_TICK_BY_LANE[lane]! : NO_SUBSCRIPTION,
    enabled ? readHealthTick : NO_TICK,
    NO_TICK,
  );
}
