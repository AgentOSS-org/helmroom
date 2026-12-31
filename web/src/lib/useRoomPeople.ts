import { useMemo, useRef } from "react";
import type { Mission, Worker } from "../api/types";
import type { WorkersByMission } from "./fleetSync";
import { useKeyedMemo } from "./keyedMemo";
import {
  buildCrewBreadcrumbs,
  deriveCaptainRefs,
  deriveCrewRefs,
  type CaptainRef,
  type CrewRef,
} from "./roomDirectory";

const EMPTY_WORKERS: readonly Worker[] = [];
const EMPTY_CAPTAIN_REFS: readonly CaptainRef[] = [];
const EMPTY_CREW_REFS: readonly CrewRef[] = [];

export interface RoomPeople {
  /** The open Captain's crew, full rows. The same array until that crew itself changes. */
  readonly missionWorkers: readonly Worker[];
  readonly activeWorker: Worker | null;
  /** Every Captain by name and portrait. */
  readonly captains: readonly CaptainRef[];
  /** The open Captain's crew by name, portrait, parent, and state. */
  readonly missionCrew: readonly CrewRef[];
  readonly breadcrumbs: readonly CrewRef[];
}

/**
 * Picks out of the whole fleet what the open room draws.
 *
 * why: the chat room only names Captains and crewmates, so it is handed lists that stay the same
 * objects while token counts, summaries, and other Captains' crews change, and are still the same
 * objects when the reader comes back from another room
 */
export function useRoomPeople(
  missions: readonly Mission[],
  workersByMission: WorkersByMission,
  missionId: string | null,
  activeWorkerId: string | null,
): RoomPeople {
  const missionWorkers = useMemo(
    () => (missionId ? (workersByMission.get(missionId) ?? EMPTY_WORKERS) : EMPTY_WORKERS),
    [workersByMission, missionId],
  );

  const activeWorker = useMemo(
    () => (activeWorkerId ? (missionWorkers.find((w) => w.id === activeWorkerId) ?? null) : null),
    [missionWorkers, activeWorkerId],
  );

  const captainsRef = useRef<readonly CaptainRef[]>(EMPTY_CAPTAIN_REFS);
  const captains = useMemo(() => {
    const next = deriveCaptainRefs(captainsRef.current, missions);
    captainsRef.current = next;
    return next;
  }, [missions]);

  const missionCrew = useKeyedMemo<readonly CrewRef[]>(
    missionId ?? "",
    (previous = EMPTY_CREW_REFS) => deriveCrewRefs(previous, missionWorkers),
    [missionWorkers],
  );

  const breadcrumbs = useKeyedMemo(
    `${missionId ?? ""}:${activeWorkerId ?? ""}`,
    () => buildCrewBreadcrumbs(missionCrew, activeWorkerId),
    [missionCrew],
  );

  return useMemo(
    () => ({ missionWorkers, activeWorker, captains, missionCrew, breadcrumbs }),
    [missionWorkers, activeWorker, captains, missionCrew, breadcrumbs],
  );
}
