import { useState, type DragEvent } from "react";
import { AvatarPortrait, EditPencilIcon, HelmroomLogo, PanelLeftIcon } from "./Avatars";
import { Modal } from "./Modal";
import { PinIcon } from "./PinsPanel";
import {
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

interface Props {
  readonly projects: readonly Project[];
  readonly missions: readonly Mission[];
  readonly workersByMission: ReadonlyMap<string, readonly Worker[]>;
  readonly captainRunStates: Readonly<Record<string, AgentRunStatus>>;
  readonly openInboxCounts: Readonly<Record<string, number>>;
  readonly planUsage: readonly PlanUsageSummary[];
  readonly selectedMissionId: string | null;
  readonly viewMode: "chat" | "map";
  readonly schedulesOpen?: boolean;
  readonly activeScheduleCount?: number;
  readonly skillsOpen?: boolean;
  readonly skillsCount?: number;
  readonly daemonConfig: DaemonConnectionConfig;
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
  readonly onOpenNewProject: () => void;
  readonly onDeleteProject?: (projectId: string) => Promise<void>;
  readonly onEditCaptain?: (mission: Mission) => void;
  readonly onMoveCaptain?: (missionId: string, projectId: string | null) => Promise<void>;
  readonly onDeleteCaptain?: (missionId: string) => Promise<void>;
  readonly onRefreshUsage: () => void;
  readonly onOpenSettings: (section?: SettingsSection) => void;
  readonly onToggleTheme: () => void;
  readonly onCollapseLeftRail?: (() => void) | undefined;
  readonly pinsCount?: number;
  readonly pinsOpen?: boolean;
  readonly onTogglePins?: (() => void) | undefined;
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
  if (crew.some((w) => w.state === "ready_for_review")) {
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

export function CaptainSidebar({
  projects,
  missions,
  workersByMission,
  captainRunStates,
  openInboxCounts,
  planUsage,
  selectedMissionId,
  viewMode,
  schedulesOpen = false,
  activeScheduleCount = 0,
  skillsOpen = false,
  skillsCount = 0,
  daemonConfig,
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
  onDeleteProject,
  onEditCaptain,
  onMoveCaptain,
  onDeleteCaptain,
  onRefreshUsage,
  onOpenSettings,
  onToggleTheme,
  onCollapseLeftRail,
  pinsCount = 0,
  pinsOpen = false,
  onTogglePins,
}: Props) {
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({});
  const [draggingMissionId, setDraggingMissionId] = useState<string | null>(null);
  const [dropTarget, setDropTarget] = useState<string | null>(null);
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

  const connectedPlans = new Set(
    planUsage.filter((p) => p.account_count > 0).map((p) => p.plan),
  );
  const projectIds = new Set(projects.map((p) => p.id));
  const unassignedMissions = missions.filter(
    (m) => !m.project_id || !projectIds.has(m.project_id),
  );
  const draggingMission = draggingMissionId
    ? missions.find((m) => m.id === draggingMissionId) ?? null
    : null;

  function toggleProject(id: string) {
    setCollapsed((prev) => ({ ...prev, [id]: !prev[id] }));
  }

  function extractDraggedMissionId(e: DragEvent): string | null {
    return (
      draggingMissionId ||
      e.dataTransfer.getData("text/x-captain-mission-id") ||
      e.dataTransfer.getData("text/plain") ||
      null
    );
  }

  function handleDropToProject(e: DragEvent, targetProjectId: string | null) {
    e.preventDefault();
    const movedId = extractDraggedMissionId(e);
    setDraggingMissionId(null);
    setDropTarget(null);
    if (!movedId || !onMoveCaptain) {
      return;
    }
    const existing = missions.find((m) => m.id === movedId);
    if (!existing) {
      return;
    }
    const currentProj = existing.project_id && projectIds.has(existing.project_id)
      ? existing.project_id
      : null;
    if (currentProj === targetProjectId) {
      return;
    }
    void onMoveCaptain(movedId, targetProjectId);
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

  function renderCaptainRow(m: Mission, indented: boolean) {
    const active = m.id === selectedMissionId;
    const crew = workersByMission.get(m.id) ?? [];
    const liveCount = crew.filter(
      (w) => w.state !== "aborted" && w.state !== "failed" && w.state !== "merged",
    ).length;
    const status = resolveCaptainSidebarStatus(
      m,
      crew,
      captainRunStates[m.id] ?? null,
      openInboxCounts[m.id] ?? 0,
      connectedPlans,
    );
    return (
      <div
        key={m.id}
        className={[
          "captain-row-wrap",
          indented ? "captain-row-wrap-nested" : "",
          onEditCaptain ? "captain-row-wrap-editable" : "",
          draggingMissionId === m.id ? "captain-row-wrap-dragging" : "",
        ]
          .filter(Boolean)
          .join(" ")}
        draggable={Boolean(onMoveCaptain)}
        onDragStart={(e) => {
          if (!onMoveCaptain) {
            return;
          }
          e.dataTransfer.setData("text/x-captain-mission-id", m.id);
          e.dataTransfer.setData("text/plain", m.id);
          e.dataTransfer.effectAllowed = "move";
          setDraggingMissionId(m.id);
        }}
        onDragEnd={() => {
          setDraggingMissionId(null);
          setDropTarget(null);
        }}
      >
        <button
          type="button"
          className={`captain-row ${active ? "captain-row-active" : ""} ${indented ? "captain-row-nested" : ""}`}
          onClick={() => onSelectCaptain(m.id)}
          title={status.title}
        >
          <AvatarPortrait
            avatarId={m.captain_avatar}
            name={m.captain_name}
            size={28}
            isCaptain
          />
          <span className="captain-row-meta">
            <span className="captain-name">{m.captain_name}</span>
            <span className={`captain-status captain-status-${status.tone}`}>
              <span className="captain-status-dot" aria-hidden="true" />
              <span className="captain-status-text">{status.label}</span>
            </span>
          </span>
          {liveCount > 0 && <span className="count-dot">{liveCount}</span>}
        </button>
        {onEditCaptain && (
          <button
            type="button"
            className="captain-edit-btn"
            data-action="edit-captain"
            aria-label={`Edit or move Captain ${m.captain_name}`}
            title="Edit or move Captain"
            onClick={(e) => {
              e.stopPropagation();
              onEditCaptain(m);
            }}
          >
            <EditPencilIcon size={12} />
          </button>
        )}
        {onDeleteCaptain && (
          <button
            type="button"
            className="captain-delete-btn"
            data-action="delete-captain"
            aria-label={`Remove Captain ${m.captain_name}`}
            title={`Remove Captain ${m.captain_name}`}
            onClick={(e) => {
              e.stopPropagation();
              setDeleteErr(null);
              setPendingDeleteCaptain(m);
            }}
          >
            ×
          </button>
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
          aria-selected={viewMode === "chat" && !skillsOpen}
          data-view-tab="chat"
          className={`sidebar-mode-btn ${viewMode === "chat" && !skillsOpen ? "sidebar-mode-btn-active" : ""}`}
          onClick={() => onChangeViewMode("chat")}
        >
          Chat
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={viewMode === "map" && !skillsOpen}
          data-view-tab="map"
          className={`sidebar-mode-btn ${viewMode === "map" && !skillsOpen ? "sidebar-mode-btn-active" : ""}`}
          onClick={() => onChangeViewMode("map")}
          title="2D visual plane of all Captains, crewmates, message signals, and shared workspaces (Alt+M)"
        >
          <span className="sidebar-mode-glyph" aria-hidden="true">◈</span>
          <span>Map</span>
        </button>
      </div>

      {(onTogglePins || onToggleSchedules || onToggleSkills) && (
        <div className="sidebar-tools-bar" role="navigation" aria-label="Workspace tools">
          {onTogglePins && (
            <button
              type="button"
              data-tool-btn="pins"
              aria-pressed={pinsOpen}
              className={`sidebar-tool-btn ${pinsOpen ? "sidebar-tool-btn-active" : ""}`}
              onClick={onTogglePins}
              title="Open Helmroom Pins"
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
        </div>
      )}

      <div className="rail-section-head">
        <span className="rail-section-title">Projects</span>
        <button
          type="button"
          className="rail-icon-add"
          onClick={onOpenNewProject}
          aria-label="New project"
          title="New project"
        >
          +
        </button>
      </div>

      <div className="rail-scroll">
        {projects.map((proj) => {
          const isCollapsed = Boolean(collapsed[proj.id]);
          const projMissions = missions.filter((m) => m.project_id === proj.id);
          const isDropHere = dropTarget === proj.id;
          return (
            <div
              key={proj.id}
              className={`project-group ${isDropHere ? "project-group-drop-target" : ""}`}
              onDragOver={(e) => {
                if (!onMoveCaptain) {
                  return;
                }
                e.preventDefault();
                e.dataTransfer.dropEffect = "move";
                if (dropTarget !== proj.id) {
                  setDropTarget(proj.id);
                }
              }}
              onDragLeave={(e) => {
                if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
                  setDropTarget((prev) => (prev === proj.id ? null : prev));
                }
              }}
              onDrop={(e) => handleDropToProject(e, proj.id)}
            >
              <div className="project-row">
                <button
                  type="button"
                  className="project-toggle"
                  onClick={() => toggleProject(proj.id)}
                  aria-expanded={!isCollapsed}
                  title={proj.name}
                >
                  <span className="project-caret" aria-hidden="true">
                    {isCollapsed ? "▸" : "▾"}
                  </span>
                  <span className="project-name">{proj.name}</span>
                </button>
                <div className="project-row-actions">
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
                  {projMissions.length === 0 ? (
                    <button
                      type="button"
                      className="project-empty-cta"
                      onClick={() => onOpenNewCaptain(proj.id)}
                    >
                      + Add Captain
                    </button>
                  ) : (
                    projMissions.map((m) => renderCaptainRow(m, true))
                  )}
                </div>
              )}
            </div>
          );
        })}

        {unassignedMissions.length > 0 && (
          <div
            className={`project-group ${dropTarget === "__unassigned__" ? "project-group-drop-target" : ""}`}
            onDragOver={(e) => {
              if (!onMoveCaptain) {
                return;
              }
              e.preventDefault();
              e.dataTransfer.dropEffect = "move";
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
              {unassignedMissions.map((m) => renderCaptainRow(m, false))}
            </div>
          </div>
        )}

        {onMoveCaptain &&
          projects.length > 0 &&
          unassignedMissions.length === 0 &&
          draggingMission &&
          draggingMission.project_id && (
            <div
              className={`unassigned-drop-hint ${dropTarget === "__unassigned__" ? "unassigned-drop-hint-active" : ""}`}
              onDragOver={(e) => {
                e.preventDefault();
                e.dataTransfer.dropEffect = "move";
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
            className={`status-dot ${daemonConfig.kind === "remote" ? "status-dot-remote" : "status-dot-ok"}`}
          />
          <span className="conn-label">{hostText}</span>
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
            const activeCrew = crew.filter(
              (w) => w.state !== "aborted" && w.state !== "failed" && w.state !== "merged",
            );
            return (
              <>
                {activeCrew.length > 0 && (
                  <div className="kill-cascade-warn" role="alert">
                    <strong>Active crew:</strong> Removing{" "}
                    <strong>{pendingDeleteCaptain.captain_name}</strong> will immediately stop{" "}
                    <strong>{activeCrew.length}</strong> active{" "}
                    {activeCrew.length === 1 ? "crewmate" : "crewmates"} (
                    {activeCrew
                      .slice(0, 4)
                      .map((w) => w.name)
                      .join(", ")}
                    {activeCrew.length > 4 ? ` +${activeCrew.length - 4} more` : ""}).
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
}
