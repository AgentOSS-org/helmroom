import { useCallback, useSyncExternalStore } from "react";
import type { AgentRunStatus } from "../api/types";
import { isRunStateBusy } from "../utils/workerActivity";
import { CHAT_HEADER_LANE, createLaneListeners, pageLanes, type PaintLane } from "./paintLanes";
import {
  foldCaptainRunStates,
  foldEveryWorkerRunState,
  reconcileRunStates,
  type RunStateEvent,
  type RunStateMap,
} from "./runStatus";

// why: the fleet map shows every crew of every Captain, and laying it out again for each status report
// took the whole frame many times a second; here a report draws the one node it is about, and the map
// is laid out again only when an agent starts or stops being busy

type Listener = () => void;

const NO_STATES: RunStateMap = Object.freeze({});

let captains: RunStateMap = NO_STATES;
let workers: RunStateMap = NO_STATES;
/** The busy crewmates among `workers`; the same object until one starts or stops being busy. */
let busyWorkers: RunStateMap = NO_STATES;

const listeners = createLaneListeners(pageLanes, 256);
const slotsByNode = new Map<string, Set<number>>();
const busySlots = new Set<number>();
const everySlots = new Set<number>();

/** A node on the map: a crewmate when `workerId` is set, the Captain otherwise. */
export interface MapAgent {
  readonly missionId: string;
  readonly workerId: string | null;
}

function nodeKey(agent: MapAgent): string {
  return agent.workerId === null ? `m:${agent.missionId}` : `w:${agent.workerId}`;
}

function busyAmong(states: RunStateMap, prev: RunStateMap): RunStateMap {
  const next: Record<string, AgentRunStatus> = {};
  let count = 0;
  let sameMembers = true;
  for (const id in states) {
    if (isRunStateBusy(states[id])) {
      next[id] = states[id]!;
      count += 1;
      sameMembers &&= prev[id] !== undefined;
    }
  }
  return sameMembers && count === Object.keys(prev).length ? prev : next;
}

function commit(nextCaptains: RunStateMap, nextWorkers: RunStateMap): void {
  if (nextCaptains === captains && nextWorkers === workers) {
    return;
  }
  const prevCaptains = captains;
  const prevWorkers = workers;
  const prevBusy = busyWorkers;
  captains = nextCaptains;
  workers = nextWorkers;
  busyWorkers = busyAmong(nextWorkers, prevBusy);
  for (const [key, slots] of slotsByNode) {
    const id = key.slice(2);
    const changed = key.startsWith("m:")
      ? prevCaptains[id] !== nextCaptains[id]
      : prevWorkers[id] !== nextWorkers[id];
    if (changed) {
      slots.forEach(listeners.mark);
    }
  }
  if (busyWorkers !== prevBusy) {
    busySlots.forEach(listeners.mark);
  }
  everySlots.forEach(listeners.mark);
  listeners.send();
}

/** Replaces everything with what a read of the whole fleet brought. */
export function seedMapRunStates(nextCaptains: RunStateMap, nextWorkers: RunStateMap): void {
  commit(reconcileRunStates(captains, nextCaptains), reconcileRunStates(workers, nextWorkers));
}

/** Applies a batch of live status reports. */
export function applyMapRunEvents(events: readonly RunStateEvent[]): void {
  commit(foldCaptainRunStates(captains, events), foldEveryWorkerRunState(workers, events));
}

export function getMapRunState(agent: MapAgent): AgentRunStatus | null {
  return (agent.workerId === null ? captains[agent.missionId] : workers[agent.workerId]) ?? null;
}

function subscribeTo(slots: Set<number>, lane: PaintLane, listener: Listener): () => void {
  const slot = listeners.add(lane, listener);
  slots.add(slot);
  return () => {
    slots.delete(slot);
    listeners.remove(slot);
  };
}

/** One agent's status. Draws again only when that agent reports something new. */
export function useMapRunState(
  missionId: string,
  workerId: string | null,
  lane: PaintLane = CHAT_HEADER_LANE,
): AgentRunStatus | null {
  const subscribe = useCallback(
    (onChange: Listener) => {
      const key = nodeKey({ missionId, workerId });
      const slots = slotsByNode.get(key) ?? new Set<number>();
      slotsByNode.set(key, slots);
      const stop = subscribeTo(slots, lane, onChange);
      return () => {
        stop();
        if (slots.size === 0 && slotsByNode.get(key) === slots) {
          slotsByNode.delete(key);
        }
      };
    },
    [missionId, workerId, lane],
  );
  const read = useCallback(
    () => getMapRunState({ missionId, workerId }),
    [missionId, workerId],
  );
  return useSyncExternalStore(subscribe, read, () => null);
}

const subscribeEvery = (onChange: Listener) => subscribeTo(everySlots, CHAT_HEADER_LANE, onChange);
const readAnyBusy = () =>
  Object.keys(busyWorkers).length > 0 || Object.values(captains).some((st) => isRunStateBusy(st));

/** True while any agent on the map is busy. Draws again only when that changes. */
export function useMapAnyBusy(): boolean {
  return useSyncExternalStore(subscribeEvery, readAnyBusy, () => false);
}

const subscribeBusy = (onChange: Listener) => subscribeTo(busySlots, CHAT_HEADER_LANE, onChange);
const readBusy = () => busyWorkers;
const readNoStates = () => NO_STATES;

/**
 * The busy crewmates of every Captain. Draws again only when one starts or stops being busy; the
 * statuses in it can be older than the newest report and must not be shown.
 */
export function useMapBusyWorkers(): RunStateMap {
  return useSyncExternalStore(subscribeBusy, readBusy, readNoStates);
}

/**
 * One value worked out from any of the statuses, such as how many agents are thinking. Draws again
 * only when the answer changes, so `pick` must return a plain value.
 */
export function useMapRunValue<T extends string | number | boolean>(
  pick: (statusOf: (agent: MapAgent) => AgentRunStatus | null) => T,
): T {
  return useSyncExternalStore(
    subscribeEvery,
    () => pick(getMapRunState),
    () => pick(() => null),
  );
}
