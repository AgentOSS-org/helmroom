import { memo, useMemo, useState, type DragEvent, type KeyboardEvent } from "react";
import { AvatarPortrait, EditPencilIcon, HelmroomLogo, PanelLeftIcon } from "./Avatars";
import { BroadcastIcon } from "./BroadcastModal";
import { Modal } from "./Modal";
import { PinIcon } from "./PinsPanel";
import {
  canNestProject,
  effectiveParentProjectId,
  isProjectDescendant,
  resolvePlanHeadline,
  resolveRunHealth,
  type AgentRunStatus,
  type DaemonConnectionConfig,
  type Mission,
  type PlanUsageSummary,
  type Project,
  type ProviderPlan,
  type SystemUpdateCheckResponse,
  type Worker,
} from "../api/types";
import type { SettingsSection } from "./SettingsPage";
import {
  classifyWorkerActivity,
  formatIdleDuration,
  isCaptainInactive,
  isRunStateBusy,
  useActivityClockSecs,
  useInactiveThresholdMins,
} from "../utils/workerActivity";
import {
  useBusyCrewRunStates,
  useCaptainRunState,
  useRunHealthTick,
} from "../lib/runStateStore";
import { roomKeyOf } from "../lib/chatReader";
import { LEFT_RAIL_LANE } from "../lib/paintLanes";
import { useStableCallback } from "../lib/stableCallback";

interface Props {
  readonly projects: readonly Project[];
  readonly missions: readonly Mission[];
  readonly workersByMission: ReadonlyMap<string, readonly Worker[]>;
  readonly openInboxCounts: Readonly<Record<string, number>>;
  readonly planUsage: readonly PlanUsageSummary[];
  readonly selectedMissionId: string | null;
  readonly viewMode: "chat" | "map";
  readonly schedulesOpen?: boolean;
  readonly activeScheduleCount?: number;
  readonly skillsOpen?: boolean;
  readonly skillsCount?: number;
  readonly daemonConfig: DaemonConnectionConfig;
  readonly connectionLost?: boolean;
  readonly theme: "dark" | "light";
  readonly refreshingUsage: boolean;
  readonly daemonVersion?: string | null;
  readonly systemUpdateInfo?: SystemUpdateCheckResponse | null;
  readonly systemUpdateStatus?: "idle" | "checking" | "ready" | "error";
  readonly systemUpdateError?: string | null;
  readonly onRefreshSystemUpdate?: (() => void) | undefined;
  readonly onSelectCaptain: (missionId: string) => void;
  readonly onChangeViewMode: (mode: "chat" | "map") => void;
  readonly onToggleSchedules?: () => void;
  readonly onToggleSkills?: () => void;
  readonly onOpenNewCaptain: (projectId?: string | null) => void;
  readonly onOpenNewProject: (parentProjectId?: string | null) => void;
  readonly onEditProject?: (project: Project) => void;
  readonly onReorderProjects?: (
    parentProjectId: string | null,
    orderedProjectIds: readonly string[],
  ) => Promise<void>;
  readonly onDeleteProject?: (projectId: string) => Promise<void>;
  readonly onEditCaptain?: (mission: Mission) => void;
  readonly onMoveCaptain?: (missionId: string, projectId: string | null) => Promise<void>;
  readonly onReorderCaptains?: (
    targetProjectId: string | null,
    orderedMissionIds: readonly string[],
  ) => Promise<void>;
  readonly onDeleteCaptain?: (missionId: string) => Promise<void>;
  readonly onRefreshUsage: () => void;
  readonly onOpenSettings: (section?: SettingsSection) => void;
  readonly onToggleTheme: () => void;
  readonly onCollapseLeftRail?: (() => void) | undefined;
  readonly pinsCount?: number;
  readonly pinsOpen?: boolean;
  readonly onTogglePins?: (() => void) | undefined;
  readonly broadcastOpen?: boolean;
  readonly onOpenBroadcast?: (() => void) | undefined;
}

type SidebarStatusTone = "busy" | "attention" | "error" | "working" | "review" | "prompt" | "ready" | "muted";

interface SidebarStatusInfo {
  readonly tone: SidebarStatusTone;
  readonly label: string;
  readonly title: string;
}

function resolveCaptainSidebarStatus(
  mission: Mission,
  crew: readonly Worker[],
  runState: AgentRunStatus | null,
  openInboxCount: number,
  connectedPlans: ReadonlySet<ProviderPlan>,
  nowSecs: number,
  thresholdMins: number,
  workerRunStates: Readonly<Record<string, AgentRunStatus>>,
): SidebarStatusInfo {
  const phase = runState?.phase ?? "idle";
  if (phase === "queued") {
    return {
      tone: "busy",
      label: "Waiting...",
      title: runState?.detail || "Waiting for a turn slot",
    };
  }
  if (
    phase === "starting" ||
    phase === "thinking" ||
    phase === "tool" ||
    phase === "waiting_bg" ||
    phase === "streaming" ||
    phase === "retrying"
  ) {
    const health = resolveRunHealth(runState, Date.now());
    const qSuffix =
      runState?.queued_turns && runState.queued_turns > 0
        ? ` (+${runState.queued_turns})`
        : "";
    if (health?.isStalled) {
      return {
        tone: "attention",
        label: `${health.shortLabel}${qSuffix}`,
        title: `${health.label} · ${runState?.detail || ""}`.trim(),
      };
    }
    const label =
      phase === "starting"
        ? "Starting..."
        : phase === "thinking"
          ? "Thinking..."
          : phase === "streaming"
            ? "Writing reply..."
            : phase === "retrying"
              ? "Resetting session..."
              : runState?.detail || "Working...";
    return {
      tone: "busy",
      label: `${label}${qSuffix}`,
      title: health ? `${health.label} · ${runState?.detail || label}` : runState?.detail || label,
    };
  }
  if (phase === "error") {
    return {
      tone: "error",
      label: "Turn failed",
      title: runState?.detail || "Last turn returned an error",
    };
  }
  const needsHumanWorkers = crew.filter((w) => w.state === "needs_human").length;
  if (openInboxCount > 0 || needsHumanWorkers > 0) {
    const total = openInboxCount + needsHumanWorkers;
    return {
      tone: "attention",
      label: total > 1 ? `Needs attention (${total})` : "Needs attention",
      title: "Waiting on a human answer or escalation",
    };
  }
  if (!connectedPlans.has(mission.captain_provider)) {
    return {
      tone: "muted",
      label: "No plan",
      title: "Connect a provider plan in Settings to message this Captain",
    };
  }
  const runningWorkers = crew.filter((w) => w.state === "running").length;
  if (runningWorkers > 0) {
    return {
      tone: "working",
      label: runningWorkers === 1 ? "1 crewmate active" : `${runningWorkers} crewmates active`,
      title: "Crewmates are actively running under this Captain",
    };
  }
  if (
    crew.some(
      (w) =>
        w.state === "ready_for_review" &&
        classifyWorkerActivity(w, workerRunStates[w.id] ?? null, nowSecs, thresholdMins) ===
          "live",
    )
  ) {
    return {
      tone: "review",
      label: "Ready for review",
      title: "A crewmate finished and is ready for review",
    };
  }
  if (!mission.captain_session_id && !runState?.session_active) {
    return {
      tone: "prompt",
      label: "Needs prompt",
      title: "Waiting for your prompt to start a session",
    };
  }
  if (
    isCaptainInactive(
      mission,
      crew,
      runState,
      openInboxCount,
      nowSecs,
      thresholdMins,
      workerRunStates,
    )
  ) {
    const idleDur = formatIdleDuration(mission.updated_at, nowSecs);
    return {
      tone: "muted",
      label: "Inactive",
      title: `No activity for ${idleDur} · message to wake`,
    };
  }
  return {
    tone: "ready",
    label: "Ready",
    title: "Session active and ready for your next prompt",
  };
}

function headroomBarClass(leftPct: number | null): string {
  if (leftPct === null) {
    return "usage-fill usage-fill-empty";
  }
  if (leftPct <= 15) {
    return "usage-fill usage-fill-high";
  }
  if (leftPct <= 40) {
    return "usage-fill usage-fill-mid";
  }
  return "usage-fill usage-fill-ok";
}

const EMPTY_CREW: readonly Worker[] = [];

interface CaptainRowProps {
  readonly mission: Mission;
  readonly crew: readonly Worker[];
  /** Whether this Captain's room is the open one. */
  readonly active: boolean;
  readonly indented: boolean;
  readonly groupProjectId: string | null;
  readonly openInboxCount: number;
  readonly connectedPlans: ReadonlySet<ProviderPlan>;
  readonly activityNowSecs: number;
  readonly inactiveThresholdMins: number;
  readonly dropPosition: "before" | "after" | null;
  readonly dragging: boolean;
  readonly canDragReorder: boolean;
  readonly canKeyReorder: boolean;
  readonly onSelect: (missionId: string) => void;
  readonly onEdit?: ((mission: Mission) => void) | undefined;
  readonly onAskDelete?: ((mission: Mission) => void) | undefined;
  readonly onRowDragStart: (e: DragEvent<HTMLDivElement>, mission: Mission) => void;
  readonly onRowDragOver: (
    e: DragEvent<HTMLDivElement>,
    mission: Mission,
    groupProjectId: string | null,
  ) => void;
  readonly onRowDragLeave: (e: DragEvent<HTMLDivElement>, mission: Mission) => void;
  readonly onRowDrop: (
    e: DragEvent<HTMLDivElement>,
    mission: Mission,
    groupProjectId: string | null,
  ) => void;
  readonly onRowDragEnd: () => void;
  readonly onRowKeyDown: (
    e: KeyboardEvent<HTMLButtonElement>,
    mission: Mission,
    groupProjectId: string | null,
  ) => void;
}

/**
 * One Captain in the list. It reads its own Captain's live status, so a status report for one Captain
 * draws that Captain's row and no other row, and not the list around them.
 */
export const CaptainRow = memo(function CaptainRow({
  mission: m,
  crew,
  active,
  indented,
  groupProjectId,
  openInboxCount,
  connectedPlans,
  activityNowSecs,
  inactiveThresholdMins,
  dropPosition,
  dragging,
  canDragReorder,
  canKeyReorder,
  onSelect,
  onEdit,
  onAskDelete,
  onRowDragStart,
  onRowDragOver,
  onRowDragLeave,
  onRowDrop,
  onRowDragEnd,
  onRowKeyDown,
}: CaptainRowProps) {
  const runState = useCaptainRunState(m.id);
  // why: crew statuses are held only for the Captain whose room is open, so only that Captain's row listens for them
  const crewRunStates = useBusyCrewRunStates(active, LEFT_RAIL_LANE);
  // why: a Captain that has stalled sends no reports, so its row looks at the clock itself while it is busy
  useRunHealthTick(isRunStateBusy(runState));
  const liveCount = crew.filter(
    (w) =>
      classifyWorkerActivity(
        w,
        crewRunStates[w.id] ?? null,
        activityNowSecs,
        inactiveThresholdMins,
      ) === "live",
  ).length;
  const status = resolveCaptainSidebarStatus(
    m,
    crew,
    runState,
    openInboxCount,
    connectedPlans,
    activityNowSecs,
    inactiveThresholdMins,
    crewRunStates,
  );
  return (
    <div
      data-mission-id={m.id}
      data-warm-room={roomKeyOf({ missionId: m.id, workerId: null })}
      data-project-id={groupProjectId ?? ""}
      data-drop-position={dropPosition ?? undefined}
      className={[
        "captain-row-wrap",
        indented ? "captain-row-wrap-nested" : "",
        onEdit ? "captain-row-wrap-editable" : "",
        dragging ? "captain-row-wrap-dragging" : "",
        dropPosition === "before" ? "captain-drop-before" : "",
        dropPosition === "after" ? "captain-drop-after" : "",
      ]
        .filter(Boolean)
        .join(" ")}
      draggable={canDragReorder}
      onDragStart={(e) => onRowDragStart(e, m)}
      onDragOver={(e) => onRowDragOver(e, m, groupProjectId)}
      onDragLeave={(e) => onRowDragLeave(e, m)}
      onDrop={(e) => onRowDrop(e, m, groupProjectId)}
      onDragEnd={onRowDragEnd}
    >
      <button
        type="button"
        className={`captain-row ${active ? "captain-row-active" : ""} ${indented ? "captain-row-nested" : ""}`}
        onClick={() => onSelect(m.id)}
        onKeyDown={(e) => onRowKeyDown(e, m, groupProjectId)}
        title={canKeyReorder ? `${status.title} · Drag or Alt+↑/↓ to reorder` : status.title}
      >
        <AvatarPortrait avatarId={m.captain_avatar} name={m.captain_name} size={28} isCaptain />
        <span className="captain-row-meta">
          <span className="captain-name-row">
            <span className="captain-name">{m.captain_name}</span>
            {m.hillclimb_enabled && (
              <span
                className="captain-hc-badge"
                data-hillclimb-sidebar-badge="1"
                title="Hillclimb mode enabled"
                aria-label="Hillclimb mode"
              >
                <svg
                  width="10"
                  height="10"
                  viewBox="0 0 16 16"
                  fill="none"
                  aria-hidden="true"
                >
                  <path
                    d="M2.2 12.2L6.2 8.2L9.1 10.6L13.8 4.6"
                    stroke="currentColor"
                    strokeWidth="1.75"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  />
                  <path
                    d="M10.4 4.6H13.8V8"
                    stroke="currentColor"
                    strokeWidth="1.75"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  />
                </svg>
              </span>
            )}
          </span>
          <span className={`captain-status captain-status-${status.tone}`}>
            <span className="captain-status-dot" aria-hidden="true" />
            <span className="captain-status-text">{status.label}</span>
          </span>
        </span>
        {liveCount > 0 && <span className="count-dot">{liveCount}</span>}
      </button>
      {onEdit && (
        <button
          type="button"
          className="captain-edit-btn"
          data-action="edit-captain"
          aria-label={`Edit or move Captain ${m.captain_name}`}
          title="Edit or move Captain"
          onClick={(e) => {
            e.stopPropagation();
            onEdit(m);
          }}
        >
          <EditPencilIcon size={12} />
        </button>
      )}
      {onAskDelete && (
        <button
          type="button"
          className="captain-delete-btn"
          data-action="delete-captain"
          aria-label={`Remove Captain ${m.captain_name}`}
          title={`Remove Captain ${m.captain_name}`}
          onClick={(e) => {
            e.stopPropagation();
            onAskDelete(m);
          }}
        >
          ×
        </button>
      )}
    </div>
  );
});

export const CaptainSidebar = memo(function CaptainSidebar({
  projects,
  missions,
  workersByMission,
  openInboxCounts,
  planUsage,
  selectedMissionId,
  viewMode,
  schedulesOpen = false,
  activeScheduleCount = 0,
  skillsOpen = false,
  skillsCount = 0,
  daemonConfig,
  connectionLost = false,
  theme,
  refreshingUsage,
  daemonVersion = null,
  systemUpdateInfo = null,
  systemUpdateStatus = "idle",
  systemUpdateError = null,
  onRefreshSystemUpdate,
  onSelectCaptain,
  onChangeViewMode,
  onToggleSchedules,
  onToggleSkills,
  onOpenNewCaptain,
  onOpenNewProject,
  onEditProject,
  onReorderProjects,
  onDeleteProject,
  onEditCaptain,
  onMoveCaptain,
  onReorderCaptains,
  onDeleteCaptain,
  onRefreshUsage,
  onOpenSettings,
  onToggleTheme,
  onCollapseLeftRail,
  pinsCount = 0,
  pinsOpen = false,
  onTogglePins,
  broadcastOpen = false,
  onOpenBroadcast,
}: Props) {
  const toolPageOpen = pinsOpen || schedulesOpen || skillsOpen;
  const inactiveThresholdMins = useInactiveThresholdMins();
  const activityNowSecs = useActivityClockSecs();
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({});
  const [draggingMissionId, setDraggingMissionId] = useState<string | null>(null);
  const [draggingProjectId, setDraggingProjectId] = useState<string | null>(null);
  const [dropTarget, setDropTarget] = useState<string | null>(null);
  const [dropIndicator, setDropIndicator] = useState<{
    readonly missionId: string;
    readonly position: "before" | "after";
    readonly projectId: string | null;
  } | null>(null);
  const [projectDropIndicator, setProjectDropIndicator] = useState<{
    readonly projectId: string;
    readonly mode: "before" | "inside" | "after";
    readonly parentProjectId: string | null;
  } | null>(null);
  const [topLevelHeaderDrop, setTopLevelHeaderDrop] = useState(false);
  const [pendingDeleteCaptain, setPendingDeleteCaptain] = useState<Mission | null>(null);
  const [deletingCaptain, setDeletingCaptain] = useState(false);
  const [deleteErr, setDeleteErr] = useState<string | null>(null);
  const [pendingDeleteProject, setPendingDeleteProject] = useState<Project | null>(null);
  const [deletingProject, setDeletingProject] = useState(false);
  const [deleteProjectErr, setDeleteProjectErr] = useState<string | null>(null);
  const hostText =
    daemonConfig.kind === "remote"
      ? daemonConfig.url.replace("https://", "").replace("http://", "")
      : "Local";

  // why: each Captain row is skipped while its inputs are unchanged, so this set must stay the same object between draws
  const connectedPlans = useMemo(
    () => new Set(planUsage.filter((p) => p.account_count > 0).map((p) => p.plan)),
    [planUsage],
  );
  // why: crew statuses are only needed for the crew counts in the dialog, so nothing is listened for until it opens
  const dialogCrewRunStates = useBusyCrewRunStates(pendingDeleteCaptain !== null, LEFT_RAIL_LANE);
  const projectMap = new Map(projects.map((p) => [p.id, p]));
  const projectIds = new Set(projectMap.keys());
  const childrenByParent = new Map<string | null, Project[]>();
  for (const proj of projects) {
    const parentId = effectiveParentProjectId(proj, projectMap);
    const list = childrenByParent.get(parentId);
    if (list) {
      list.push(proj);
    } else {
      childrenByParent.set(parentId, [proj]);
    }
  }
  const topLevelProjects = childrenByParent.get(null) ?? [];
  const unassignedMissions = missions.filter(
    (m) => !m.project_id || !projectIds.has(m.project_id),
  );
  const draggingMission = draggingMissionId
    ? missions.find((m) => m.id === draggingMissionId) ?? null
    : null;
  const draggingProject = draggingProjectId
    ? projectMap.get(draggingProjectId) ?? null
    : null;
  const canDragReorder = Boolean(onReorderCaptains || onMoveCaptain);
  const canDragProjects = Boolean(onReorderProjects);

  function toggleProject(id: string) {
    setCollapsed((prev) => ({ ...prev, [id]: !prev[id] }));
  }

  function groupMissionsFor(targetProjectId: string | null): readonly Mission[] {
    if (targetProjectId === null) {
      return unassignedMissions;
    }
    return missions.filter((m) => m.project_id === targetProjectId);
  }

  function effectiveProjectId(m: Mission): string | null {
    return m.project_id && projectIds.has(m.project_id) ? m.project_id : null;
  }

  function isProjectDragEvent(e: DragEvent): boolean {
    if (draggingProjectId !== null) {
      return true;
    }
    if (draggingMissionId !== null) {
      return false;
    }
    return Array.from(e.dataTransfer.types).includes("text/x-captain-project-id");
  }

  function extractDraggedProjectId(e: DragEvent): string | null {
    return draggingProjectId || e.dataTransfer.getData("text/x-captain-project-id") || null;
  }

  function extractDraggedMissionId(e: DragEvent): string | null {
    if (isProjectDragEvent(e)) {
      return null;
    }
    return (
      draggingMissionId ||
      e.dataTransfer.getData("text/x-captain-mission-id") ||
      e.dataTransfer.getData("text/plain") ||
      null
    );
  }

  function clearDragState() {
    setDraggingMissionId(null);
    setDraggingProjectId(null);
    setDropTarget(null);
    setDropIndicator(null);
    setProjectDropIndicator(null);
    setTopLevelHeaderDrop(false);
  }

  function resolveProjectDropMode(
    rect: DOMRect,
    clientY: number,
    draggedId: string | null,
    targetProj: Project,
    targetParentId: string | null,
  ): "before" | "inside" | "after" | null {
    if (draggedId) {
      if (draggedId === targetProj.id || isProjectDescendant(targetProj.id, draggedId, projectMap)) {
        return null;
      }
    }
    const relY = rect.height > 0 ? (clientY - rect.top) / rect.height : 0.5;
    const canNestInside = !draggedId || canNestProject(projects, draggedId, targetProj.id);
    const canPlaceSibling = !draggedId || canNestProject(projects, draggedId, targetParentId);

    if (relY < 0.28) {
      return canPlaceSibling ? "before" : canNestInside ? "inside" : null;
    }
    if (relY > 0.72) {
      return canPlaceSibling ? "after" : canNestInside ? "inside" : null;
    }
    if (canNestInside) {
      return "inside";
    }
    if (canPlaceSibling) {
      return relY < 0.5 ? "before" : "after";
    }
    return null;
  }

  function handleDropToProject(e: DragEvent, targetProjectId: string | null) {
    if (isProjectDragEvent(e)) {
      return;
    }
    e.preventDefault();
    e.stopPropagation();
    const movedId = extractDraggedMissionId(e);
    clearDragState();
    if (!movedId || !canDragReorder) {
      return;
    }
    const existing = missions.find((m) => m.id === movedId);
    if (!existing) {
      return;
    }
    const currentProj = effectiveProjectId(existing);
    if (currentProj === targetProjectId) {
      return;
    }
    if (onReorderCaptains) {
      const currentGroupIds = groupMissionsFor(targetProjectId)
        .map((m) => m.id)
        .filter((id) => id !== movedId);
      void onReorderCaptains(targetProjectId, [...currentGroupIds, movedId]);
    } else if (onMoveCaptain) {
      void onMoveCaptain(movedId, targetProjectId);
    }
  }

  function handleDropOnProjectRow(
    e: DragEvent<HTMLDivElement>,
    targetProj: Project,
    targetParentId: string | null,
  ) {
    if (!isProjectDragEvent(e)) {
      handleDropToProject(e, targetProj.id);
      return;
    }
    e.preventDefault();
    e.stopPropagation();
    const movedId = extractDraggedProjectId(e);
    const rect = e.currentTarget.getBoundingClientRect();
    const mode =
      e.clientY === 0 && projectDropIndicator?.projectId === targetProj.id
        ? projectDropIndicator.mode
        : resolveProjectDropMode(rect, e.clientY, movedId, targetProj, targetParentId);
    clearDragState();
    if (!movedId || !mode || !onReorderProjects) {
      return;
    }
    const movedProj = projectMap.get(movedId);
    if (!movedProj) {
      return;
    }
    const currentParent = effectiveParentProjectId(movedProj, projectMap);

    if (mode === "inside") {
      if (!canNestProject(projects, movedId, targetProj.id)) {
        return;
      }
      const existingKids = (childrenByParent.get(targetProj.id) ?? []).map((p) => p.id);
      const nextIds = [...existingKids.filter((id) => id !== movedId), movedId];
      const unchanged =
        currentParent === targetProj.id &&
        existingKids.length === nextIds.length &&
        existingKids.every((id, idx) => id === nextIds[idx]);
      if (unchanged) {
        return;
      }
      setCollapsed((prev) => (prev[targetProj.id] ? { ...prev, [targetProj.id]: false } : prev));
      void onReorderProjects(targetProj.id, nextIds);
      return;
    }

    if (!canNestProject(projects, movedId, targetParentId)) {
      return;
    }
    const siblingIds = (childrenByParent.get(targetParentId) ?? []).map((p) => p.id);
    const withoutMoved = siblingIds.filter((id) => id !== movedId);
    const targetIdx = withoutMoved.indexOf(targetProj.id);
    if (targetIdx === -1) {
      return;
    }
    const insertIdx = mode === "before" ? targetIdx : targetIdx + 1;
    const nextIds = [
      ...withoutMoved.slice(0, insertIdx),
      movedId,
      ...withoutMoved.slice(insertIdx),
    ];
    const unchanged =
      currentParent === targetParentId &&
      siblingIds.length === nextIds.length &&
      siblingIds.every((id, idx) => id === nextIds[idx]);
    if (unchanged) {
      return;
    }
    void onReorderProjects(targetParentId, nextIds);
  }

  function handleDropProjectToTopLevel(e: DragEvent) {
    if (!isProjectDragEvent(e)) {
      return;
    }
    e.preventDefault();
    e.stopPropagation();
    const movedId = extractDraggedProjectId(e);
    clearDragState();
    if (!movedId || !onReorderProjects) {
      return;
    }
    const movedProj = projectMap.get(movedId);
    if (!movedProj) {
      return;
    }
    const currentParent = effectiveParentProjectId(movedProj, projectMap);
    if (currentParent === null) {
      return;
    }
    const nextIds = [
      ...topLevelProjects.map((p) => p.id).filter((id) => id !== movedId),
      movedId,
    ];
    void onReorderProjects(null, nextIds);
  }

  function handleProjectRowKeyDown(
    e: KeyboardEvent<HTMLButtonElement>,
    proj: Project,
    parentId: string | null,
  ) {
    if (!onReorderProjects || !e.altKey) {
      return;
    }
    if (e.key !== "ArrowUp" && e.key !== "ArrowDown") {
      return;
    }
    const siblingIds = (childrenByParent.get(parentId) ?? []).map((p) => p.id);
    const idx = siblingIds.indexOf(proj.id);
    if (idx === -1) {
      return;
    }
    const swapIdx = e.key === "ArrowUp" ? idx - 1 : idx + 1;
    if (swapIdx < 0 || swapIdx >= siblingIds.length) {
      return;
    }
    e.preventDefault();
    const nextIds = [...siblingIds];
    const moving = nextIds[idx];
    const neighbor = nextIds[swapIdx];
    if (!moving || !neighbor) {
      return;
    }
    nextIds[idx] = neighbor;
    nextIds[swapIdx] = moving;
    const btnEl = e.currentTarget;
    void onReorderProjects(parentId, nextIds);
    window.requestAnimationFrame(() => {
      btnEl.focus();
    });
  }

  function handleDropOnCaptainRow(
    e: DragEvent<HTMLDivElement>,
    targetMission: Mission,
    targetProjectId: string | null,
  ) {
    if (isProjectDragEvent(e)) {
      return;
    }
    e.preventDefault();
    e.stopPropagation();
    const movedId = extractDraggedMissionId(e);
    const rect = e.currentTarget.getBoundingClientRect();
    const position: "before" | "after" =
      e.clientY === 0 && dropIndicator?.missionId === targetMission.id
        ? dropIndicator.position
        : e.clientY < rect.top + rect.height / 2
          ? "before"
          : "after";
    clearDragState();
    if (!movedId || movedId === targetMission.id || !canDragReorder) {
      return;
    }
    const existing = missions.find((m) => m.id === movedId);
    if (!existing) {
      return;
    }
    const currentProj = effectiveProjectId(existing);
    const currentGroupIds = groupMissionsFor(targetProjectId).map((m) => m.id);
    const withoutMoved = currentGroupIds.filter((id) => id !== movedId);
    const targetIdx = withoutMoved.indexOf(targetMission.id);
    if (targetIdx === -1) {
      return;
    }
    const insertIdx = position === "before" ? targetIdx : targetIdx + 1;
    const nextIds = [
      ...withoutMoved.slice(0, insertIdx),
      movedId,
      ...withoutMoved.slice(insertIdx),
    ];

    const unchanged =
      currentProj === targetProjectId &&
      currentGroupIds.length === nextIds.length &&
      currentGroupIds.every((id, idx) => id === nextIds[idx]);
    if (unchanged) {
      return;
    }

    if (onReorderCaptains) {
      void onReorderCaptains(targetProjectId, nextIds);
    } else if (onMoveCaptain && currentProj !== targetProjectId) {
      void onMoveCaptain(movedId, targetProjectId);
    }
  }

  function handleCaptainRowKeyDown(
    e: KeyboardEvent<HTMLButtonElement>,
    mission: Mission,
    groupProjectId: string | null,
  ) {
    if (!onReorderCaptains || !e.altKey) {
      return;
    }
    if (e.key !== "ArrowUp" && e.key !== "ArrowDown") {
      return;
    }
    const currentGroupIds = groupMissionsFor(groupProjectId).map((m) => m.id);
    const idx = currentGroupIds.indexOf(mission.id);
    if (idx === -1) {
      return;
    }
    const swapIdx = e.key === "ArrowUp" ? idx - 1 : idx + 1;
    if (swapIdx < 0 || swapIdx >= currentGroupIds.length) {
      return;
    }
    e.preventDefault();
    const nextIds = [...currentGroupIds];
    const moving = nextIds[idx];
    const neighbor = nextIds[swapIdx];
    if (!moving || !neighbor) {
      return;
    }
    nextIds[idx] = neighbor;
    nextIds[swapIdx] = moving;
    const rowEl = e.currentTarget;
    void onReorderCaptains(groupProjectId, nextIds);
    window.requestAnimationFrame(() => {
      rowEl.focus();
    });
  }

  async function handleConfirmDeleteCaptain() {
    if (!pendingDeleteCaptain || !onDeleteCaptain || deletingCaptain) {
      return;
    }
    setDeleteErr(null);
    setDeletingCaptain(true);
    try {
      await onDeleteCaptain(pendingDeleteCaptain.id);
      setPendingDeleteCaptain(null);
    } catch (eObj) {
      setDeleteErr(eObj instanceof Error ? eObj.message : "Failed removing Captain.");
    } finally {
      setDeletingCaptain(false);
    }
  }

  async function handleConfirmDeleteProject() {
    if (!pendingDeleteProject || !onDeleteProject || deletingProject) {
      return;
    }
    setDeleteProjectErr(null);
    setDeletingProject(true);
    try {
      await onDeleteProject(pendingDeleteProject.id);
      setPendingDeleteProject(null);
    } catch (eObj) {
      setDeleteProjectErr(eObj instanceof Error ? eObj.message : "Failed removing project.");
    } finally {
      setDeletingProject(false);
    }
  }

  const selectCaptain = useStableCallback((missionId: string) => onSelectCaptain(missionId));
  const editCaptain = useStableCallback((m: Mission) => onEditCaptain?.(m));
  const askDeleteCaptain = useStableCallback((m: Mission) => {
    setDeleteErr(null);
    setPendingDeleteCaptain(m);
  });
  const handleRowDragStart = useStableCallback((e: DragEvent<HTMLDivElement>, m: Mission) => {
    if (!canDragReorder) {
      return;
    }
    e.dataTransfer.setData("text/x-captain-mission-id", m.id);
    e.dataTransfer.setData("text/plain", m.id);
    e.dataTransfer.effectAllowed = "move";
    setDraggingMissionId(m.id);
  });
  const handleRowDragOver = useStableCallback(
    (e: DragEvent<HTMLDivElement>, m: Mission, groupProjectId: string | null) => {
      if (!canDragReorder || isProjectDragEvent(e)) {
        return;
      }
      e.preventDefault();
      e.stopPropagation();
      e.dataTransfer.dropEffect = "move";
      if (dropTarget !== null) {
        setDropTarget(null);
      }
      if (draggingMissionId === m.id) {
        if (dropIndicator !== null) {
          setDropIndicator(null);
        }
        return;
      }
      const rect = e.currentTarget.getBoundingClientRect();
      const position: "before" | "after" =
        e.clientY < rect.top + rect.height / 2 ? "before" : "after";
      setDropIndicator((prev) =>
        prev &&
        prev.missionId === m.id &&
        prev.position === position &&
        prev.projectId === groupProjectId
          ? prev
          : { missionId: m.id, position, projectId: groupProjectId },
      );
    },
  );
  const handleRowDragLeave = useStableCallback((e: DragEvent<HTMLDivElement>, m: Mission) => {
    if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
      setDropIndicator((prev) => (prev && prev.missionId === m.id ? null : prev));
    }
  });
  const handleRowDrop = useStableCallback(
    (e: DragEvent<HTMLDivElement>, m: Mission, groupProjectId: string | null) =>
      handleDropOnCaptainRow(e, m, groupProjectId),
  );
  const handleRowDragEnd = useStableCallback(() => clearDragState());
  const handleRowKeyDown = useStableCallback(
    (e: KeyboardEvent<HTMLButtonElement>, m: Mission, groupProjectId: string | null) =>
      handleCaptainRowKeyDown(e, m, groupProjectId),
  );

  function renderCaptainRow(m: Mission, indented: boolean, groupProjectId: string | null) {
    return (
      <CaptainRow
        key={m.id}
        mission={m}
        crew={workersByMission.get(m.id) ?? EMPTY_CREW}
        active={m.id === selectedMissionId}
        indented={indented}
        groupProjectId={groupProjectId}
        openInboxCount={openInboxCounts[m.id] ?? 0}
        connectedPlans={connectedPlans}
        activityNowSecs={activityNowSecs}
        inactiveThresholdMins={inactiveThresholdMins}
        dropPosition={
          dropIndicator && dropIndicator.missionId === m.id ? dropIndicator.position : null
        }
        dragging={draggingMissionId === m.id}
        canDragReorder={canDragReorder}
        canKeyReorder={Boolean(onReorderCaptains)}
        onSelect={selectCaptain}
        onEdit={onEditCaptain ? editCaptain : undefined}
        onAskDelete={onDeleteCaptain ? askDeleteCaptain : undefined}
        onRowDragStart={handleRowDragStart}
        onRowDragOver={handleRowDragOver}
        onRowDragLeave={handleRowDragLeave}
        onRowDrop={handleRowDrop}
        onRowDragEnd={handleRowDragEnd}
        onRowKeyDown={handleRowKeyDown}
      />
    );
  }

  function renderProjectNode(proj: Project, depth: number) {
    const isCollapsed = Boolean(collapsed[proj.id]);
    const parentId = effectiveParentProjectId(proj, projectMap);
    const projMissions = missions.filter((m) => m.project_id === proj.id);
    const childProjects = childrenByParent.get(proj.id) ?? [];
    const isDropHere = dropTarget === proj.id;
    const isDraggingThis = draggingProjectId === proj.id;
    const projIndicatorMode =
      projectDropIndicator && projectDropIndicator.projectId === proj.id
        ? projectDropIndicator.mode
        : null;

    return (
      <div
        key={proj.id}
        data-project-group={proj.id}
        data-project-depth={depth}
        className={`project-group ${depth > 1 ? "project-group-nested" : ""} ${isDropHere ? "project-group-drop-target" : ""}`}
        onDragOver={(e) => {
          if (isProjectDragEvent(e)) {
            return;
          }
          if (!canDragReorder) {
            return;
          }
          e.preventDefault();
          e.stopPropagation();
          e.dataTransfer.dropEffect = "move";
          if (dropIndicator !== null) {
            setDropIndicator(null);
          }
          if (dropTarget !== proj.id) {
            setDropTarget(proj.id);
          }
        }}
        onDragLeave={(e) => {
          if (isProjectDragEvent(e)) {
            return;
          }
          if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
            setDropTarget((prev) => (prev === proj.id ? null : prev));
          }
        }}
        onDrop={(e) => {
          if (isProjectDragEvent(e)) {
            return;
          }
          handleDropToProject(e, proj.id);
        }}
      >
        <div
          data-project-row={proj.id}
          data-project-parent={parentId ?? ""}
          data-project-depth={depth}
          data-project-drop-mode={projIndicatorMode ?? undefined}
          className={[
            "project-row",
            isDraggingThis ? "project-row-dragging" : "",
            projIndicatorMode === "before" ? "project-row-drop-before" : "",
            projIndicatorMode === "after" ? "project-row-drop-after" : "",
            projIndicatorMode === "inside" ? "project-row-drop-inside" : "",
          ]
            .filter(Boolean)
            .join(" ")}
          draggable={canDragProjects}
          onDragStart={(e) => {
            if (!canDragProjects) {
              return;
            }
            e.stopPropagation();
            e.dataTransfer.setData("text/x-captain-project-id", proj.id);
            e.dataTransfer.setData("text/plain", proj.id);
            e.dataTransfer.effectAllowed = "move";
            setDraggingProjectId(proj.id);
          }}
          onDragOver={(e) => {
            if (!isProjectDragEvent(e)) {
              return;
            }
            if (!canDragProjects) {
              return;
            }
            e.preventDefault();
            e.stopPropagation();
            if (dropTarget !== null) {
              setDropTarget(null);
            }
            if (dropIndicator !== null) {
              setDropIndicator(null);
            }
            if (topLevelHeaderDrop) {
              setTopLevelHeaderDrop(false);
            }
            const rect = e.currentTarget.getBoundingClientRect();
            const mode = resolveProjectDropMode(
              rect,
              e.clientY,
              draggingProjectId,
              proj,
              parentId,
            );
            if (!mode) {
              e.dataTransfer.dropEffect = "none";
              if (projectDropIndicator !== null) {
                setProjectDropIndicator(null);
              }
              return;
            }
            e.dataTransfer.dropEffect = "move";
            const targetParent = mode === "inside" ? proj.id : parentId;
            setProjectDropIndicator((prev) =>
              prev &&
              prev.projectId === proj.id &&
              prev.mode === mode &&
              prev.parentProjectId === targetParent
                ? prev
                : { projectId: proj.id, mode, parentProjectId: targetParent },
            );
          }}
          onDragLeave={(e) => {
            if (!isProjectDragEvent(e)) {
              return;
            }
            if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
              setProjectDropIndicator((prev) =>
                prev && prev.projectId === proj.id ? null : prev,
              );
            }
          }}
          onDrop={(e) => handleDropOnProjectRow(e, proj, parentId)}
          onDragEnd={clearDragState}
        >
          <button
            type="button"
            className="project-toggle"
            onClick={() => toggleProject(proj.id)}
            onKeyDown={(e) => handleProjectRowKeyDown(e, proj, parentId)}
            aria-expanded={!isCollapsed}
            title={
              canDragProjects
                ? `${proj.name} · Drag or Alt+↑/↓ to reorder, drop onto another project to nest`
                : proj.name
            }
          >
            <span className="project-caret" aria-hidden="true">
              {isCollapsed ? "▸" : "▾"}
            </span>
            <span className="project-name">{proj.name}</span>
          </button>
          <div className="project-row-actions">
            {onEditProject && (
              <button
                type="button"
                className="project-edit-btn"
                data-action="edit-project"
                aria-label={`Edit or rename project ${proj.name}`}
                title={`Edit or rename project ${proj.name}`}
                onClick={(e) => {
                  e.stopPropagation();
                  onEditProject(proj);
                }}
              >
                <EditPencilIcon size={11} />
              </button>
            )}
            <button
              type="button"
              className="project-add-btn"
              onClick={() => onOpenNewCaptain(proj.id)}
              aria-label={`New Captain in ${proj.name}`}
              title={`New Captain in ${proj.name}`}
            >
              +
            </button>
            {onDeleteProject && (
              <button
                type="button"
                className="project-delete-btn"
                data-action="delete-project"
                aria-label={`Remove project ${proj.name}`}
                title={`Remove project ${proj.name}`}
                onClick={(e) => {
                  e.stopPropagation();
                  setDeleteProjectErr(null);
                  setPendingDeleteProject(proj);
                }}
              >
                ×
              </button>
            )}
          </div>
        </div>
        {!isCollapsed && (
          <div className="project-captains">
            {projMissions.map((m) => renderCaptainRow(m, true, proj.id))}
            {childProjects.length > 0 && (
              <div className="project-children">
                {childProjects.map((child) => renderProjectNode(child, depth + 1))}
              </div>
            )}
            {projMissions.length === 0 && childProjects.length === 0 && (
              <button
                type="button"
                className="project-empty-cta"
                onClick={() => onOpenNewCaptain(proj.id)}
              >
                + Add Captain
              </button>
            )}
          </div>
        )}
      </div>
    );
  }

  return (
    <aside className="left-rail" aria-label="Projects, Captains, and Plan Usage">
      <div className="brand-header">
        <div className="brand-lockup">
          <HelmroomLogo size={26} />
          <span className="brand-wordmark">Helmroom</span>
        </div>
        <div className="brand-header-actions">
          <button
            type="button"
            className="btn-pill btn-pill-accent"
            onClick={() => onOpenNewCaptain(projects[0]?.id ?? null)}
          >
            + New
          </button>
          {onCollapseLeftRail && (
            <button
              type="button"
              className="rail-toggle-btn"
              data-action="collapse-left-rail"
              onClick={onCollapseLeftRail}
              aria-label="Collapse sidebar"
              title="Collapse sidebar (Ctrl+B)"
            >
              <PanelLeftIcon size={15} />
            </button>
          )}
        </div>
      </div>

      <div className="sidebar-mode-bar" role="tablist" aria-label="Workspace view">
        <button
          type="button"
          role="tab"
          aria-selected={viewMode === "chat" && !toolPageOpen}
          data-view-tab="chat"
          className={`sidebar-mode-btn ${viewMode === "chat" && !toolPageOpen ? "sidebar-mode-btn-active" : ""}`}
          onClick={() => onChangeViewMode("chat")}
        >
          Chat
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={viewMode === "map" && !toolPageOpen}
          data-view-tab="map"
          className={`sidebar-mode-btn ${viewMode === "map" && !toolPageOpen ? "sidebar-mode-btn-active" : ""}`}
          onClick={() => onChangeViewMode("map")}
          title="2D visual plane of all Captains, crewmates, message signals, and shared workspaces (Alt+M)"
        >
          <span className="sidebar-mode-glyph" aria-hidden="true">◈</span>
          <span>Map</span>
        </button>
      </div>

      {(onTogglePins || onToggleSchedules || onToggleSkills || onOpenBroadcast) && (
        <div className="sidebar-tools-bar" role="navigation" aria-label="Workspace tools">
          {onTogglePins && (
            <button
              type="button"
              data-tool-btn="pins"
              aria-pressed={pinsOpen}
              className={`sidebar-tool-btn ${pinsOpen ? "sidebar-tool-btn-active" : ""}`}
              onClick={onTogglePins}
              title="Pins from every Captain and project (Alt+P)"
            >
              <PinIcon size={12} className="sidebar-tool-icon" />
              <span>Pins</span>
              {pinsCount > 0 && <span className="sidebar-tool-badge">{pinsCount}</span>}
            </button>
          )}
          {onToggleSchedules && (
            <button
              type="button"
              data-tool-tab="schedules"
              aria-pressed={schedulesOpen}
              className={`sidebar-tool-btn ${schedulesOpen ? "sidebar-tool-btn-active" : ""}`}
              onClick={onToggleSchedules}
              title="Scheduled prompts on daemon-managed timers"
            >
              <span className="sidebar-tool-glyph" aria-hidden="true">◷</span>
              <span>Timers</span>
              {activeScheduleCount > 0 && (
                <span className="sidebar-tool-badge">{activeScheduleCount}</span>
              )}
            </button>
          )}
          {onToggleSkills && (
            <button
              type="button"
              className={`sidebar-tool-btn ${skillsOpen ? "sidebar-tool-btn-active" : ""}`}
              aria-pressed={skillsOpen}
              data-tool-tab="skills"
              onClick={onToggleSkills}
              title="Manage reusable folder-based skills across Captains and crewmates"
            >
              <span className="sidebar-tool-glyph" aria-hidden="true">✦</span>
              <span>Skills</span>
              {skillsCount > 0 && <span className="sidebar-tool-badge">{skillsCount}</span>}
            </button>
          )}
          {onOpenBroadcast && (
            <button
              type="button"
              data-tool-btn="broadcast"
              aria-pressed={broadcastOpen}
              className={`sidebar-tool-btn ${broadcastOpen ? "sidebar-tool-btn-active" : ""}`}
              onClick={onOpenBroadcast}
              title="Broadcast a message to all Captains (Alt+B)"
            >
              <BroadcastIcon size={12} className="sidebar-tool-icon" />
              <span>Broadcast</span>
            </button>
          )}
        </div>
      )}

      <div
        className={`rail-section-head ${topLevelHeaderDrop ? "rail-section-head-drop-target" : ""}`}
        data-projects-top-header="true"
        onDragOver={(e) => {
          if (!canDragProjects || !isProjectDragEvent(e)) {
            return;
          }
          if (draggingProject && effectiveParentProjectId(draggingProject, projectMap) === null) {
            return;
          }
          e.preventDefault();
          e.stopPropagation();
          e.dataTransfer.dropEffect = "move";
          if (projectDropIndicator !== null) {
            setProjectDropIndicator(null);
          }
          if (!topLevelHeaderDrop) {
            setTopLevelHeaderDrop(true);
          }
        }}
        onDragLeave={(e) => {
          if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
            setTopLevelHeaderDrop(false);
          }
        }}
        onDrop={handleDropProjectToTopLevel}
      >
        <span className="rail-section-title">Projects</span>
        <button
          type="button"
          className="rail-icon-add"
          onClick={() => onOpenNewProject(null)}
          aria-label="New project"
          title="New project"
        >
          +
        </button>
      </div>

      <div className="rail-scroll">
        {topLevelProjects.map((proj) => renderProjectNode(proj, 1))}

        {unassignedMissions.length > 0 && (
          <div
            data-project-group="__unassigned__"
            className={`project-group ${dropTarget === "__unassigned__" ? "project-group-drop-target" : ""}`}
            onDragOver={(e) => {
              if (!canDragReorder || isProjectDragEvent(e)) {
                return;
              }
              e.preventDefault();
              e.dataTransfer.dropEffect = "move";
              if (dropIndicator !== null) {
                setDropIndicator(null);
              }
              if (dropTarget !== "__unassigned__") {
                setDropTarget("__unassigned__");
              }
            }}
            onDragLeave={(e) => {
              if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
                setDropTarget((prev) => (prev === "__unassigned__" ? null : prev));
              }
            }}
            onDrop={(e) => handleDropToProject(e, null)}
          >
            {projects.length > 0 && <div className="rail-sub-label">Captains</div>}
            <div className="project-captains">
              {unassignedMissions.map((m) => renderCaptainRow(m, false, null))}
            </div>
          </div>
        )}

        {canDragReorder &&
          projects.length > 0 &&
          unassignedMissions.length === 0 &&
          draggingMission &&
          draggingMission.project_id && (
            <div
              data-unassigned-drop-zone="true"
              className={`unassigned-drop-hint ${dropTarget === "__unassigned__" ? "unassigned-drop-hint-active" : ""}`}
              onDragOver={(e) => {
                e.preventDefault();
                e.dataTransfer.dropEffect = "move";
                if (dropIndicator !== null) {
                  setDropIndicator(null);
                }
                if (dropTarget !== "__unassigned__") {
                  setDropTarget("__unassigned__");
                }
              }}
              onDragLeave={() => {
                setDropTarget((prev) => (prev === "__unassigned__" ? null : prev));
              }}
              onDrop={(e) => handleDropToProject(e, null)}
            >
              Drop here to move to Unassigned
            </div>
          )}

        {projects.length === 0 && missions.length === 0 && (
          <div className="rail-empty">
            No Captains yet. Click <strong>+ New</strong> to start your first Captain.
          </div>
        )}
      </div>

      <section className="usage-panel" aria-label="Plan Usage">
        <div className="usage-panel-head">
          <button
            type="button"
            className="usage-panel-title-btn"
            onClick={() => onOpenSettings("usage")}
          >
            Plan Usage
          </button>
          <div className="usage-panel-actions">
            <button
              type="button"
              className={`usage-refresh-btn ${refreshingUsage ? "is-spinning" : ""}`}
              onClick={onRefreshUsage}
              disabled={refreshingUsage}
              aria-label="Refresh live plan usage"
              title="Refresh live plan usage"
            >
              ↻
            </button>
            <button
              type="button"
              className="usage-detail-link"
              onClick={() => onOpenSettings("usage")}
              title="Manage plans and multiple accounts"
            >
              Manage
            </button>
          </div>
        </div>
        <div className="usage-panel-list">
          {planUsage.filter((p) => p.account_count > 0).length === 0 ? (
            <button
              type="button"
              className="usage-empty-cta"
              onClick={() => onOpenSettings("usage")}
            >
              <span className="usage-empty-title">No plans connected</span>
              <span className="usage-empty-sub">Connect a provider plan →</span>
            </button>
          ) : (
            planUsage
              .filter((p) => p.account_count > 0)
              .map((p) => {
                const headline = resolvePlanHeadline(p);
                const seatLabel = p.account_count > 1 ? `×${p.account_count}` : null;
                return (
                  <button
                    key={p.plan}
                    type="button"
                    className="usage-mini-row"
                    onClick={() => onOpenSettings("usage")}
                    title={
                      headline.isMetric
                        ? `${p.display_name} (${p.account_count} ${p.account_count === 1 ? "account" : "accounts"}): ${headline.label} · ${p.lowest_account_note || p.headroom_note}`
                        : `${p.display_name}: ${p.lowest_account_note || p.headroom_note}`
                    }
                  >
                    <div className="usage-mini-top">
                      <span className="usage-mini-name">
                        {p.display_name}
                        {seatLabel && <span className="usage-seat-pill">{seatLabel}</span>}
                      </span>
                      <span
                        className={`usage-mini-meta ${headline.isMetric ? "mono" : "usage-unread"}`}
                      >
                        {headline.label}
                      </span>
                    </div>
                    <div className="usage-track">
                      <div
                        className={headroomBarClass(headline.barPct)}
                        style={{
                          width:
                            headline.barPct !== null ? `${Math.max(headline.barPct, 4)}%` : "0%",
                        }}
                      />
                    </div>
                  </button>
                );
              })
          )}
        </div>
      </section>

      <div className="rail-footer">
        <button
          type="button"
          className="conn-btn"
          onClick={() => onOpenSettings("daemon")}
          title="Daemon connection settings"
        >
          <span
            className={`status-dot ${connectionLost ? "status-dot-lost" : daemonConfig.kind === "remote" ? "status-dot-remote" : "status-dot-ok"}`}
          />
          <span className="conn-label">{connectionLost ? "Reconnecting..." : hostText}</span>
        </button>
        <div className="footer-actions">
          <button
            type="button"
            className="icon-btn"
            onClick={() => onOpenSettings("usage")}
            aria-label="Settings"
            title="Settings"
          >
            ⚙
          </button>
          <button
            type="button"
            className="icon-btn"
            onClick={onToggleTheme}
            aria-label={theme === "dark" ? "Switch to light mode" : "Switch to dark mode"}
            title={theme === "dark" ? "Light mode" : "Dark mode"}
          >
            {theme === "dark" ? "☀" : "☾"}
          </button>
        </div>
      </div>

      {(() => {
        const rawVer = systemUpdateInfo?.current_version ?? daemonVersion ?? "";
        const versionTag = rawVer
          ? rawVer.startsWith("v")
            ? rawVer
            : `v${rawVer}`
          : "v...";
        const updateAvailable = Boolean(systemUpdateInfo?.update_available);
        const latestTag = systemUpdateInfo?.latest_version
          ? systemUpdateInfo.latest_version.startsWith("v")
            ? systemUpdateInfo.latest_version
            : `v${systemUpdateInfo.latest_version}`
          : "";
        let stateKey: "checking" | "available" | "ok" | "error" | "idle" = "idle";
        let stateLabel = "Check updates";
        let barTitle = "Check for signed Helmroom releases";

        if (systemUpdateStatus === "checking") {
          stateKey = "checking";
          stateLabel = "Checking...";
          barTitle = "Verifying signed release manifest from get.helmroom.dev...";
        } else if (updateAvailable && latestTag) {
          stateKey = "available";
          stateLabel = `Update ${latestTag}`;
          barTitle = `Signed release ${latestTag} available (verified by ${systemUpdateInfo?.signed_by ?? "release@agentoss.org"}). Click to open Daemon settings and update.`;
        } else if (systemUpdateInfo) {
          stateKey = "ok";
          stateLabel = "Up to date";
          barTitle = `Helmroom ${versionTag} is up to date (verified by ${systemUpdateInfo.signed_by}). Click to re-check for updates.`;
        } else if (systemUpdateStatus === "error") {
          stateKey = "error";
          stateLabel = "Check failed";
          barTitle = systemUpdateError
            ? `Update check failed: ${systemUpdateError}. Click to retry.`
            : "Update check failed. Click to retry.";
        }

        function handleStatusBarClick() {
          if (updateAvailable) {
            onOpenSettings("daemon");
          } else if (onRefreshSystemUpdate) {
            onRefreshSystemUpdate();
          } else {
            onOpenSettings("daemon");
          }
        }

        return (
          <button
            type="button"
            className={`rail-status-bar rail-status-bar-${stateKey}`}
            data-testid="sidebar-update-bar"
            data-update-state={stateKey}
            onClick={handleStatusBarClick}
            disabled={systemUpdateStatus === "checking"}
            title={barTitle}
            aria-label={`Helmroom ${versionTag}, ${stateLabel}`}
          >
            <span className="rail-status-ver mono">{versionTag}</span>
            <span className={`rail-status-state rail-status-state-${stateKey}`}>
              <span className={`rail-status-dot rail-status-dot-${stateKey}`} aria-hidden="true" />
              <span className="rail-status-label">{stateLabel}</span>
            </span>
          </button>
        );
      })()}

      {pendingDeleteCaptain && (
        <Modal
          open
          title={`Remove Captain ${pendingDeleteCaptain.captain_name}?`}
          subtitle="Permanently deletes this Captain and its chat history."
          onClose={() => {
            if (!deletingCaptain) {
              setPendingDeleteCaptain(null);
              setDeleteErr(null);
            }
          }}
        >
          {(() => {
            const crew = workersByMission.get(pendingDeleteCaptain.id) ?? [];
            const liveCrew = crew.filter(
              (w) =>
                classifyWorkerActivity(
                  w,
                  dialogCrewRunStates[w.id] ?? null,
                  activityNowSecs,
                  inactiveThresholdMins,
                ) === "live",
            );
            const inactiveCrew = crew.filter(
              (w) =>
                classifyWorkerActivity(
                  w,
                  dialogCrewRunStates[w.id] ?? null,
                  activityNowSecs,
                  inactiveThresholdMins,
                ) === "inactive",
            );
            return (
              <>
                {liveCrew.length > 0 && (
                  <div className="kill-cascade-warn" role="alert">
                    <strong>Active crew:</strong> Removing{" "}
                    <strong>{pendingDeleteCaptain.captain_name}</strong> will immediately stop{" "}
                    <strong>{liveCrew.length}</strong> live{" "}
                    {liveCrew.length === 1 ? "crewmate" : "crewmates"} (
                    {liveCrew
                      .slice(0, 4)
                      .map((w) => w.name)
                      .join(", ")}
                    {liveCrew.length > 4 ? ` +${liveCrew.length - 4} more` : ""})
                    {inactiveCrew.length > 0
                      ? ` and ${inactiveCrew.length} inactive ${inactiveCrew.length === 1 ? "crewmate" : "crewmates"}`
                      : ""}
                    .
                  </div>
                )}
                {liveCrew.length === 0 && inactiveCrew.length > 0 && (
                  <div className="kill-cascade-note" role="status">
                    <strong>Inactive crew:</strong> Removing{" "}
                    <strong>{pendingDeleteCaptain.captain_name}</strong> will also remove{" "}
                    <strong>{inactiveCrew.length}</strong> inactive{" "}
                    {inactiveCrew.length === 1 ? "crewmate" : "crewmates"} (
                    {inactiveCrew
                      .slice(0, 4)
                      .map((w) => w.name)
                      .join(", ")}
                    {inactiveCrew.length > 4 ? ` +${inactiveCrew.length - 4} more` : ""}).
                  </div>
                )}

                <p className="kill-modal-copy">
                  This stops <strong>{pendingDeleteCaptain.captain_name}</strong> and permanently
                  erases its chatrooms and message history from Helmroom. Files already saved on disk
                  in the shared workspace folder are kept.
                </p>

                {deleteErr && <div className="m-banner m-banner-err">{deleteErr}</div>}

                <div className="kill-modal-actions">
                  <button
                    type="button"
                    className="btn-pill btn-pill-ghost"
                    disabled={deletingCaptain}
                    onClick={() => {
                      setPendingDeleteCaptain(null);
                      setDeleteErr(null);
                    }}
                  >
                    Cancel
                  </button>
                  <button
                    type="button"
                    className="btn-pill btn-pill-danger"
                    data-action="confirm-delete-captain"
                    disabled={deletingCaptain}
                    onClick={() => void handleConfirmDeleteCaptain()}
                  >
                    {deletingCaptain ? "Removing..." : "Remove Captain"}
                  </button>
                </div>
              </>
            );
          })()}
        </Modal>
      )}
      {pendingDeleteProject && (
        <Modal
          open
          title={`Remove project "${pendingDeleteProject.name}"?`}
          subtitle="Deletes this project grouping. Its Captains remain intact."
          onClose={() => {
            if (!deletingProject) {
              setPendingDeleteProject(null);
              setDeleteProjectErr(null);
            }
          }}
        >
          {(() => {
            const projCaptains = missions.filter((m) => m.project_id === pendingDeleteProject.id);
            const childSubProjects = childrenByParent.get(pendingDeleteProject.id) ?? [];
            return (
              <>
                <p className="kill-modal-copy">
                  Are you sure you want to delete project{" "}
                  <strong>{pendingDeleteProject.name}</strong>?{" "}
                  {projCaptains.length > 0 ? (
                    <>
                      Its <strong>{projCaptains.length}</strong>{" "}
                      {projCaptains.length === 1 ? "Captain" : "Captains"} will stay intact and
                      move to ungrouped Captains.
                    </>
                  ) : (
                    <>This project currently has no Captains assigned.</>
                  )}
                  {childSubProjects.length > 0 && (
                    <>
                      {" "}
                      Its <strong>{childSubProjects.length}</strong>{" "}
                      {childSubProjects.length === 1 ? "sub-project" : "sub-projects"} will stay
                      intact and move up one level.
                    </>
                  )}
                </p>

                {deleteProjectErr && (
                  <div className="m-banner m-banner-err">{deleteProjectErr}</div>
                )}

                <div className="kill-modal-actions">
                  <button
                    type="button"
                    className="btn-pill btn-pill-ghost"
                    disabled={deletingProject}
                    onClick={() => {
                      setPendingDeleteProject(null);
                      setDeleteProjectErr(null);
                    }}
                  >
                    Cancel
                  </button>
                  <button
                    type="button"
                    className="btn-pill btn-pill-danger"
                    data-action="confirm-delete-project"
                    disabled={deletingProject}
                    onClick={() => void handleConfirmDeleteProject()}
                  >
                    {deletingProject ? "Removing..." : "Remove project"}
                  </button>
                </div>
              </>
            );
          })()}
        </Modal>
      )}
    </aside>
  );
});
