import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ComponentProps,
  type CSSProperties,
  type FormEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import {
  CaptainClient,
  isNotFound,
  isUnknownRoute,
  loadDaemonConfig,
  saveDaemonConfig,
} from "./api/client";
import type {
  AuthStatus,
  ChatAttachment,
  ChatCard,
  ChatMessage,
  DaemonConnectionConfig,
  LiveModelInfo,
  Mission,
  PeerConvoTarget,
  PinItem,
  PlanUsageResponse,
  PlanUsageSummary,
  Project,
  ProviderPlan,
  ProviderStatus,
  RespondChatCardRequest,
  RoleRoutingConfig,
  RoleRoutingSource,
  SandboxDetectResponse,
  SandboxInstance,
  SandboxKindInfo,
  SandboxProfile,
  MissionSandboxPolicy,
  ScheduledPrompt,
  SharedFile,
  SkillSummary,
  SseEventPayload,
  StreamReadyPayload,
  SystemUpdateCheckResponse,
  TopologyResponse,
  Worker,
  WorkerDefaults,
} from "./api/types";
import { PROVIDER_PLANS } from "./api/types";
import { HelmroomLogo } from "./components/Avatars";
import { BroadcastModal } from "./components/BroadcastModal";
import { CaptainSidebar } from "./components/CaptainSidebar";
import { ChatRoom } from "./components/ChatRoom";
import { revokeAllPendingAttachments } from "./lib/chatComposerStore";
import {
  addMissingFinishedWorkers,
  applyFleetWorkers,
  applyMissionWorkers,
  createFleetSyncScheduler,
  createRowPatches,
  dropPrompts,
  FLEET_FINISHED_CREW_LIMIT,
  fleetReadIsWhole,
  isFinishedWorker,
  keepIfSameJson,
  overlayRows,
  patchMissions,
  patchWorkers,
  readMissionCrews,
  reconcileRowsById,
  replaceMission,
  withPrompt,
  type WorkersByMission,
} from "./lib/fleetSync";
import { createFrameBatcher } from "./lib/frameBatcher";
import { nextFrame } from "./lib/nextFrame";
import { useKeyedMemo } from "./lib/keyedMemo";
import { useStableCallback } from "./lib/stableCallback";
import { watchLiveBeat } from "./lib/liveBeat";
import {
  createCaptainViews,
  useCaptainSharedDir,
  useCaptainView,
  type CaptainViews,
} from "./lib/captainViews";
import { prependOlder } from "./lib/chatMerge";
import {
  CHAT_OPEN_SIZE,
  CHAT_WARM_SIZE,
  chatEventTouchesRoom,
  createChatReader,
  messageInRoom,
  roomKeyOf,
  type ChatReach,
} from "./lib/chatReader";
import {
  EVENT_BATCH_MS,
  EVENTS_QUIET_MS,
  createEventFocus,
  deliverEvents,
  parseEventData,
  type LiveEventHandler,
} from "./lib/eventStream";
import { createSentEchoes, makePendingMessage } from "./lib/pendingChat";
import { roleRoutingSourceOf } from "./lib/progress";
import { applyMapRunEvents, seedMapRunStates, useMapAnyBusy } from "./lib/mapRunStates";
import {
  ROOM_STORE_LIMITS,
  createRoomStore,
  useRoomChat,
  type RoomStore,
} from "./lib/roomStore";
import { resetRoomUi, setRoomUi } from "./lib/roomUiState";
import { captainsToWarm, warmInTurn, watchRoomRows, whenIdle } from "./lib/roomWarmup";
import { createDetailRefreshScheduler, detailNeedForEvent } from "./lib/roomDetailSync";
import {
  applyRunStateEvents,
  forgetHeldCrews,
  forgetWorkerRunState,
  getCaptainRunState,
  getWorkerRunState,
  lacksStatusDetail,
  openCrewRunStates,
  reconcileCaptainRunStates,
  reconcileWorkerRunStates,
  resetRunStates,
  setCaptainRunState,
  setWorkerRunState,
  useAnyAgentBusy,
  useCaptainRunStates,
  useRoomRunState,
  useWorkerRunStates,
} from "./lib/runStateStore";
import { createCalmGate, interactionScheduler } from "./lib/typingPause";
import { useRoomPeople } from "./lib/useRoomPeople";
import {
  clearManualDesktopRestartVersion,
  clearReloadGuardVersion,
  decideUiVersionSync,
  evaluateDesktopShellSync,
  formatVersionTag,
  isRunningInTauriShell,
  isTauriEmbeddedLocation,
  normalizeVersionTag,
  probeDesktopShellInfo,
  probeUiRootReady,
  readManualDesktopRestartVersion,
  readReloadGuardVersion,
  relaunchDesktopApp,
  resolveLiveDaemonConsoleUrl,
  writeReloadGuardVersion,
  type DesktopShellSyncState,
} from "./utils/daemonSync";
import {
  cleanWorkspacePath,
  describeDownloadFailure,
  describeFolderElsewhere,
  describeMissingPath,
  describeOpenFailure,
  describeUnsentMessage,
  isListedWorkspaceFolder,
  parentWorkspaceFolder,
  saysNoFileThere,
  type WorkspaceFolderReveal,
  type WorkspaceNotice,
} from "./lib/workspaceOpen";
import {
  SANDBOX_SOLO_MODE_TEXT,
  describeRoomSandbox,
  describeSandboxError,
  readSandboxCliLoginSync,
  reconcileSandboxInstances,
  reconcileSandboxKinds,
  reconcileSandboxProfiles,
  spawnInheritLabel,
  type SandboxErrorText,
  type SandboxRoomNote,
  movePoolProfile,
  type SandboxSettingsRequest,
} from "./utils/sandboxes";
import { sandboxAgentAccountNote } from "./utils/sandboxOnboarding";
import {
  createTurnEndWatch,
  runStateEventKey,
  type RunStateEvent,
} from "./lib/runStatus";
import { CrewRail } from "./components/CrewRail";
import { DismissButton } from "./components/DismissButton";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { FleetPlane } from "./components/FleetPlane";
import { RoomPanes } from "./components/RoomPanes";
import { PeerConvoView } from "./components/PeerConvoView";
import {
  PinsPanel,
  derivePinTitleFromMessage,
  isPinInRoom,
  type PinDraft,
} from "./components/PinsPanel";
import {
  EditCaptainModal,
  EditProjectModal,
  NewCaptainModal,
  NewProjectModal,
  NewWorkerModal,
  WorkspaceFileModal,
} from "./components/Modals";
import { SandboxControlsModal } from "./components/SandboxControlsModal";
import { SettingsPage, type SettingsSection } from "./components/SettingsPage";
import { SchedulesPanel } from "./components/SchedulesPanel";
import { SkillsPanel } from "./components/SkillsPanel";
import { WorkspaceFilePane } from "./components/WorkspaceFilePane";
import { RoomStage } from "./terminal/RoomStage";
import { isTerminalKeyTarget } from "./terminal/terminalShortcut";

const INITIAL_WORKER_DEFAULTS: WorkerDefaults = {
  workspace_id: "default",
  default_provider: "codex",
  default_model: "gpt-5.4",
  default_reasoning: "medium",
  allow_agent_override: true,
  max_concurrent_workers: 0,
};

function resolveInitialTheme(): "dark" | "light" {
  try {
    const saved = localStorage.getItem("helmroom.theme") ?? localStorage.getItem("captain.theme");
    if (saved === "light" || saved === "dark") {
      return saved;
    }
  } catch {
    return "dark";
  }
  return "dark";
}

const EMPTY_SANDBOX_PROFILES: readonly SandboxProfile[] = [];
const EMPTY_SANDBOX_KINDS: readonly SandboxKindInfo[] = [];
const EMPTY_SANDBOX_INSTANCES: readonly SandboxInstance[] = [];
const EMPTY_SANDBOX_ROOM_NOTES: readonly SandboxRoomNote[] = [];
// why: without live events VM state would go stale, so it is read again at this pace while sandboxes are in use
const SANDBOX_POLL_INTERVAL_MS = 10_000;
const SANDBOX_INSTANCE_SYNC_MIN_GAP_MS = 1_200;

/** How long after the first load the Captains most likely to be opened are read ahead. */
const WARM_AFTER_BOOT_MS = 1_500;
/** How long after a room is opened the prompts of rooms no longer drawn are let go. */
const PROMPT_DROP_DELAY_MS = 1_000;
/** Shortest time between two redraws of the console for Captains and crewmates that events brought. */
const ROW_PATCH_GAP_MS = 250;
/** Shortest time between two whole reloads that gaps in the live events ask for. */
const RESYNC_MIN_GAP_MS = 5_000;
/** How long after the first of a burst of changes the open workspace is listed again. */
const WORKSPACE_SETTLE_MS = 1_200;
/** Shortest time between two listings of one workspace that live events ask for. */
const WORKSPACE_MIN_GAP_MS = 2_500;
/**
 * How long the statuses of a crew that has just come on screen may take to arrive before they are read.
 * why: the daemon sends them within a few milliseconds of being told who is on screen, while a read of the
 * whole Captain can bring half a megabyte. An older daemon sends none, and its room waits this long for them.
 */
const FOCUS_GRACE_MS = 280;

/**
 * How long after a turn ends the open room's detail is read.
 * why: the Captain's row carries its usage, context, session and cache numbers, and they change when a turn ends
 */
const TURN_END_DETAIL_DELAY_MS = 400;

type ChatRoomProps = ComponentProps<typeof ChatRoom>;

/**
 * The open room, with its messages and what is known about its Captain read here and not in the console above.
 * why: opening a room draws it once with everything already there, and a new message draws the room alone
 */
const LiveChatRoom = memo(function LiveChatRoom({
  rooms,
  views,
  roomKey,
  ...props
}: Omit<
  ChatRoomProps,
  | "messages"
  | "messagesRoomKey"
  | "hasMoreMessages"
  | "loadingOlderMessages"
  | "sharedDir"
  | "missionProgress"
  | "missionRoleRouting"
  | "missionRoleRoutingSource"
> & {
  readonly rooms: RoomStore;
  readonly views: CaptainViews;
  readonly roomKey: string;
}) {
  const chat = useRoomChat(rooms, roomKey);
  const missionId = props.mission?.id ?? null;
  const view = useCaptainView(views, missionId);
  const sharedDir = useCaptainSharedDir(views, missionId);
  return (
    <ChatRoom
      {...props}
      messages={chat?.shown ?? NO_MESSAGES}
      messagesRoomKey={chat ? roomKey : ""}
      hasMoreMessages={chat?.hasMore ?? false}
      loadingOlderMessages={chat?.loadingOlder ?? false}
      sharedDir={sharedDir}
      missionProgress={view.progress}
      missionRoleRouting={view.roleRouting}
      missionRoleRoutingSource={view.roleRoutingSource}
    />
  );
});

const NO_MESSAGES: readonly ChatMessage[] = [];

/** The crew rail, with the open Captain's workspace listing read here for the same reason. */
const LiveCrewRail = memo(function LiveCrewRail({
  views,
  ...props
}: Omit<
  ComponentProps<typeof CrewRail>,
  "sharedFiles" | "sharedFolders" | "sharedFilesTruncated" | "workspaceLazy"
> & { readonly views: CaptainViews }) {
  const view = useCaptainView(views, props.mission?.id ?? null);
  return (
    <CrewRail
      {...props}
      sharedFiles={view.files}
      sharedFolders={view.folders}
      sharedFilesTruncated={view.truncated}
      workspaceLazy={view.lazy}
    />
  );
});

type SandboxControlsModalProps = ComponentProps<typeof SandboxControlsModal>;

/** The VM controls of the open room, with the live word of its agent's turn read here for the same reason. */
function LiveSandboxControlsModal(props: Omit<SandboxControlsModalProps, "runNote">) {
  const runStatus = useRoomRunState(props.mission?.id, props.worker?.id);
  return <SandboxControlsModal {...props} runNote={runStatus?.sandbox ?? null} />;
}

type BroadcastModalProps = ComponentProps<typeof BroadcastModal>;

/** The broadcast dialog, which lists every Captain's status, so it listens for them only while it is open. */
function LiveBroadcastModal(
  props: Omit<BroadcastModalProps, "captainRunStates" | "workerRunStates">,
) {
  const captainRunStates = useCaptainRunStates(props.open);
  const workerRunStates = useWorkerRunStates(props.open);
  return (
    <BroadcastModal
      {...props}
      captainRunStates={captainRunStates}
      workerRunStates={workerRunStates}
    />
  );
}

function sameCounts(
  a: Readonly<Record<string, number>>,
  b: Readonly<Record<string, number>>,
): boolean {
  if (a === b) {
    return true;
  }
  const keys = Object.keys(a);
  if (keys.length !== Object.keys(b).length) {
    return false;
  }
  return keys.every((k) => a[k] === b[k]);
}

function releaseFocus(): void {
  // why: these dialogs do not take focus, so Enter and Ctrl+V would otherwise still reach the chat behind them
  if (document.activeElement instanceof HTMLElement) {
    document.activeElement.blur();
  }
}

function isAltShortcut(e: globalThis.KeyboardEvent, letter: string): boolean {
  if (!e.altKey || e.ctrlKey || e.metaKey) {
    return false;
  }
  if (e.key.toLowerCase() === letter) {
    return true;
  }
  // why: macOS Option+letter reports a symbol such as "µ", so match the physical key unless the user is typing it
  const target = e.target instanceof HTMLElement ? e.target : null;
  return (
    e.code === `Key${letter.toUpperCase()}` &&
    !e.getModifierState("AltGraph") &&
    !target?.closest("input, textarea, select, [contenteditable]")
  );
}

export function App() {
  const [daemonConfig, setDaemonConfig] = useState<DaemonConnectionConfig>(() =>
    loadDaemonConfig(),
  );
  const client = useMemo(() => new CaptainClient(daemonConfig), [daemonConfig]);
  const [theme, setTheme] = useState<"dark" | "light">(resolveInitialTheme);

  const [auth, setAuth] = useState<AuthStatus | null>(null);
  const [authHandle, setAuthHandle] = useState("");
  const [authPassword, setAuthPassword] = useState("");
  const [authErr, setAuthErr] = useState<string | null>(null);

  const [projects, setProjects] = useState<readonly Project[]>([]);
  const [missions, setMissions] = useState<readonly Mission[]>([]);
  const [workersByMission, setWorkersByMission] = useState<WorkersByMission>(() => new Map());
  const missionsRef = useRef(missions);
  missionsRef.current = missions;
  const workersByMissionRef = useRef(workersByMission);
  workersByMissionRef.current = workersByMission;
  const [selectedMissionId, setSelectedMissionIdState] = useState<string | null>(null);
  const setSelectedMissionId = useCallback((missionId: string | null) => {
    // why: the crew's statuses are brought back before the room is drawn, so its rows are drawn once and right
    openCrewRunStates(missionId);
    setSelectedMissionIdState(missionId);
  }, []);
  const [activeWorkerId, setActiveWorkerId] = useState<string | null>(null);
  const [viewMode, setViewMode] = useState<"chat" | "map">("chat");
  const [chatRevision, setChatRevision] = useState(0);
  const [activePeerConvo, setActivePeerConvo] = useState<PeerConvoTarget | null>(null);
  const [peerConvoReturnView, setPeerConvoReturnView] = useState<"chat" | "map">("chat");
  const [peerMessages, setPeerMessages] = useState<readonly ChatMessage[]>([]);
  const [peerLoading, setPeerLoading] = useState(false);
  const [topology, setTopology] = useState<TopologyResponse | null>(null);
  const [planeFocusMissionId, setPlaneFocusMissionId] = useState<string | null>(null);
  const [fileModalMissionId, setFileModalMissionId] = useState<string | null>(null);

  useEffect(() => {
    return () => {
      revokeAllPendingAttachments();
      resetRunStates();
      resetRoomUi();
    };
  }, []);

  // why: every busy indicator on the page changes look on one shared clock; see lib/liveBeat.ts
  useEffect(() => watchLiveBeat(document), []);

  const [sseConnected, setSseConnected] = useState(false);
  const [connectionLost, setConnectionLost] = useState(false);
  const [sseEpoch, setSseEpoch] = useState(0);
  const sseMissedEventsRef = useRef(false);
  // why: true only while events are arriving; what was read then stays right until an event says otherwise
  const sseLiveRef = useRef(false);
  /** When the last live event came, whatever it said. */
  const lastEventAtRef = useRef(0);
  const [rooms] = useState(() => createRoomStore());
  const [sentEchoes] = useState(() => createSentEchoes());
  // why: a read that began before an event brought a row would otherwise put the older row back
  const [workerPatches] = useState(() => createRowPatches<Worker>());
  const [missionPatches] = useState(() => createRowPatches<Mission>());
  const [captainViews] = useState(() => createCaptainViews());
  const prevMissionIdRef = useRef<string | null>(null);
  const hydratedWorkerPromptIdsRef = useRef<Set<string>>(new Set());
  /** True once the daemon has said it cannot read a single crewmate. */
  const lacksWorkerReadRef = useRef(false);
  /** When each crewmate last ended a turn, and when each crew was last asked for; a row can only be old when the turn is the later one. */
  const workerTurnEndAtRef = useRef<Map<string, number>>(new Map());
  const crewReadAtRef = useRef<Map<string, number>>(new Map());
  const missionDetailSeqMapRef = useRef<Map<string, number>>(new Map());
  const missionDetailSeqCounterRef = useRef(0);
  // why: a Captain's crew is read by its room, by crewmate events, and with the whole fleet; the read that began last must win
  const missionCrewSeqMapRef = useRef<Map<string, number>>(new Map());
  const fleetWorkersAppliedSeqRef = useRef(0);
  const reorderSeqRef = useRef(0);
  const projectReorderSeqRef = useRef(0);
  const missionInFlightRef = useRef<Set<string>>(new Set());
  const missionPendingRef = useRef<Set<string>>(new Set());
  const lastPlanUsageFetchAtRef = useRef(0);
  const planUsageSeqRef = useRef(0);
  const planUsageAppliedSeqRef = useRef(0);
  const desiredMissionIdRef = useRef<string | null>(selectedMissionId);
  const activeWorkerIdRef = useRef<string | null>(activeWorkerId);
  const viewModeRef = useRef<"chat" | "map">(viewMode);
  const activePeerConvoRef = useRef<PeerConvoTarget | null>(activePeerConvo);
  const desiredRoomKey = selectedMissionId
    ? `${selectedMissionId}:${activeWorkerId ?? "captain"}`
    : "";
  const desiredRoomKeyRef = useRef(desiredRoomKey);
  const activePeerKey = activePeerConvo
    ? `${activePeerConvo.sender.missionId}:${activePeerConvo.sender.workerId ?? "captain"}->${activePeerConvo.receiver.missionId}:${activePeerConvo.receiver.workerId ?? "captain"}`
    : "";
  const activePeerKeyRef = useRef(activePeerKey);
  // why: update desired target refs synchronously during render so stale async fetches never overwrite a newly selected room
  desiredMissionIdRef.current = selectedMissionId;
  activeWorkerIdRef.current = activeWorkerId;
  viewModeRef.current = viewMode;
  activePeerConvoRef.current = activePeerConvo;
  desiredRoomKeyRef.current = desiredRoomKey;
  activePeerKeyRef.current = activePeerKey;
  const sharedDir = useCaptainSharedDir(captainViews, selectedMissionId);
  const wsInFlightRef = useRef<Set<string>>(new Set());
  /** Captains whose workspace was asked for while a listing of it was under way. */
  const wsPendingRef = useRef<Set<string>>(new Set());
  const wsLastFetchAtRef = useRef<Map<string, number>>(new Map());
  const wsLoadedMissionRef = useRef<string | null>(null);
  /** Reads the open Captain when the statuses of its busy agents do not come by themselves. */
  const focusGraceTimerRef = useRef<number | undefined>(undefined);
  /** Whether the crew panel shows the shared files now, and not the crew. */
  const workspaceShownRef = useRef(false);
  const [openedFilePane, setOpenedFilePane] = useState<SharedFile | null>(null);
  const [filePaneLoading, setFilePaneLoading] = useState(false);
  const [workspaceNotice, setWorkspaceNotice] = useState<WorkspaceNotice | null>(null);
  const [folderReveal, setFolderReveal] = useState<WorkspaceFolderReveal | null>(null);
  // why: the answer to an earlier click must not replace what a later click opened
  const fileOpenSeqRef = useRef(0);
  const [newFileFolder, setNewFileFolder] = useState("");
  const [openInboxCounts, setOpenInboxCounts] = useState<Readonly<Record<string, number>>>({});
  // why: fleet reads leave most finished crewmates out, so "Past crew" is counted only for Captains named here, whose crew has been read whole
  const wholeCrewMissionIdsRef = useRef<ReadonlySet<string>>(new Set());
  const [wholeCrewMissionIds, setWholeCrewMissionIds] = useState<ReadonlySet<string>>(
    wholeCrewMissionIdsRef.current,
  );
  /** null reads every crewmate; a number keeps that many finished crewmates in a fleet read. */
  const fleetFinishedCrewLimitRef = useRef<number | null>(FLEET_FINISHED_CREW_LIMIT);
  const [providerMode, setProviderMode] = useState("live");
  const [providerStatuses, setProviderStatuses] = useState<readonly ProviderStatus[]>([]);
  const [planUsage, setPlanUsage] = useState<readonly PlanUsageSummary[]>([]);
  const [workerDefaults, setWorkerDefaults] = useState<WorkerDefaults>(INITIAL_WORKER_DEFAULTS);
  const [defaultRoleRouting, setDefaultRoleRouting] = useState<RoleRoutingConfig | null>(null);
  const [liveModels, setLiveModels] = useState<readonly LiveModelInfo[]>([]);
  const [refreshingUsage, setRefreshingUsage] = useState(false);
  const [syncingModels, setSyncingModels] = useState(false);
  const [loadErr, setLoadErr] = useState<string | null>(null);
  const [connectingDaemon, setConnectingDaemon] = useState(true);
  const daemonBootedRef = useRef(false);

  const [daemonVersion, setDaemonVersion] = useState<string | null>(null);
  const [systemUpdateInfo, setSystemUpdateInfo] = useState<SystemUpdateCheckResponse | null>(null);
  const [systemUpdateStatus, setSystemUpdateStatus] = useState<
    "idle" | "checking" | "ready" | "error"
  >("idle");
  const [systemUpdateError, setSystemUpdateError] = useState<string | null>(null);
  const systemUpdateSeqRef = useRef(0);
  const systemUpdateAutoClientRef = useRef<CaptainClient | null>(null);

  const [newCaptainOpen, setNewCaptainOpen] = useState(false);
  const [newCaptainProjectId, setNewCaptainProjectId] = useState<string | null>(null);
  const [editingCaptain, setEditingCaptain] = useState<Mission | null>(null);
  const [newProjectOpen, setNewProjectOpen] = useState(false);
  const [newProjectParentId, setNewProjectParentId] = useState<string | null>(null);
  const [editingProject, setEditingProject] = useState<Project | null>(null);
  const [newWorkerOpen, setNewWorkerOpen] = useState(false);
  const [spawnParentId, setSpawnParentId] = useState<string | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsSection, setSettingsSection] = useState<SettingsSection>("usage");
  const [pins, setPins] = useState<readonly PinItem[]>([]);
  const [pinsOpen, setPinsOpen] = useState(false);
  const [pinsDisplayMode, setPinsDisplayMode] = useState<"page" | "modal">("page");
  const pinsPageOpen = pinsOpen && pinsDisplayMode === "page";
  const [pinDraft, setPinDraft] = useState<PinDraft | null>(null);
  const [broadcastOpen, setBroadcastOpen] = useState(false);
  const [schedulesOpen, setSchedulesOpen] = useState(false);
  const [schedulesDisplayMode, setSchedulesDisplayMode] = useState<"page" | "modal">("page");
  const [schedulesOpenSeq, setSchedulesOpenSeq] = useState(0);
  const schedulesPageOpen = schedulesOpen && schedulesDisplayMode === "page";
  const [schedules, setSchedules] = useState<readonly ScheduledPrompt[]>([]);
  const [skillsOpen, setSkillsOpen] = useState(false);
  const [skillsDisplayMode, setSkillsDisplayMode] = useState<"page" | "modal">("page");
  const skillsPageOpen = skillsOpen && skillsDisplayMode === "page";
  const toolPageOpen = pinsPageOpen || schedulesPageOpen || skillsPageOpen;
  // why: a notice answers a click made in one room, so neither it nor a late answer follows the reader to another room, to Settings, or to a page that takes the room's place
  const noticeScreen = settingsOpen ? "settings" : toolPageOpen ? "tool-page" : viewMode;
  const noticeContextKey = `${noticeScreen}|${desiredRoomKey}|${activePeerKey}`;
  const noticeContextKeyRef = useRef(noticeContextKey);
  noticeContextKeyRef.current = noticeContextKey;
  const [skills, setSkills] = useState<readonly SkillSummary[]>([]);
  const [skillsDir, setSkillsDir] = useState("");
  const [skillsRevision, setSkillsRevision] = useState(0);
  // why: these views look crewmates up across the whole fleet, finished ones included; and a console without live events cannot keep a held crew whole, so it reads every crewmate each time
  const needsWholeFleetCrew =
    settingsOpen || pinsOpen || schedulesOpen || skillsOpen || broadcastOpen;
  fleetFinishedCrewLimitRef.current =
    needsWholeFleetCrew || daemonConfig.kind === "remote" ? null : FLEET_FINISHED_CREW_LIMIT;
  const [sandboxProfiles, setSandboxProfiles] =
    useState<readonly SandboxProfile[]>(EMPTY_SANDBOX_PROFILES);
  const [sandboxKinds, setSandboxKinds] = useState<readonly SandboxKindInfo[]>(EMPTY_SANDBOX_KINDS);
  const [sandboxInstances, setSandboxInstances] =
    useState<readonly SandboxInstance[]>(EMPTY_SANDBOX_INSTANCES);
  const [sandboxProfilesError, setSandboxProfilesError] = useState<SandboxErrorText | null>(null);
  const [sandboxInstancesError, setSandboxInstancesError] = useState<SandboxErrorText | null>(
    null,
  );
  const [sandboxesLoaded, setSandboxesLoaded] = useState(false);
  // What the host has for each sandbox provider; null until it has been read, and after a read that failed.
  const [sandboxDetect, setSandboxDetect] = useState<SandboxDetectResponse | null>(null);
  const sandboxDetectSeqRef = useRef(0);
  // A room's request to open one profile's edit dialog in Settings; cleared once the dialog is open.
  const [sandboxEditRequest, setSandboxEditRequest] = useState<SandboxSettingsRequest | null>(null);
  // A room's request to connect an account of one provider; Settings opens that provider's dialog and clears it.
  const [accountConnectRequest, setAccountConnectRequest] = useState<ProviderPlan | null>(null);
  const [sandboxControlsOpen, setSandboxControlsOpen] = useState(false);
  const sandboxProfilesSeqRef = useRef(0);
  const sandboxInstancesSeqRef = useRef(0);
  const missionProgressSeqRef = useRef<Map<string, number>>(new Map());
  const missionRoleRoutingSeqRef = useRef<Map<string, number>>(new Map());
  const defaultRoleRoutingSeqRef = useRef(0);
  const [fileModalOpen, setFileModalOpen] = useState(false);
  const [editingFile, setEditingFile] = useState<SharedFile | null>(null);
  const [leftRailCollapsed, setLeftRailCollapsed] = useState<boolean>(() => {
    try {
      return (
        (localStorage.getItem("helmroom.leftRailCollapsed") ??
          localStorage.getItem("captain.leftRailCollapsed")) === "1"
      );
    } catch {
      return false;
    }
  });
  const [rightRailCollapsed, setRightRailCollapsed] = useState<boolean>(() => {
    try {
      return (
        (localStorage.getItem("helmroom.rightRailCollapsed") ??
          localStorage.getItem("captain.rightRailCollapsed")) === "1"
      );
    } catch {
      return false;
    }
  });
  const [rightRailWidth, setRightRailWidth] = useState<number>(() => {
    try {
      const saved = Number(
        localStorage.getItem("helmroom.rightRailWidth") ??
          localStorage.getItem("captain.rightRailWidth"),
      );
      if (Number.isFinite(saved) && saved >= 220 && saved <= 560) {
        return saved;
      }
    } catch {
      return 264;
    }
    return 264;
  });
  const [resizingRightRail, setResizingRightRail] = useState(false);

  const handleRightRailResizeDown = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.button !== 0) {
        return;
      }
      e.preventDefault();
      e.stopPropagation();
      const startX = e.clientX;
      const startW = rightRailWidth;
      setResizingRightRail(true);
      let latestW = rightRailWidth;

      const onMove = (ev: globalThis.PointerEvent) => {
        const reservedLeft = leftRailCollapsed ? 0 : 230;
        const maxW = Math.min(560, Math.max(260, window.innerWidth - reservedLeft - 360));
        const delta = startX - ev.clientX;
        latestW = Math.round(Math.min(maxW, Math.max(220, startW + delta)));
        setRightRailWidth(latestW);
      };

      const onUp = () => {
        setResizingRightRail(false);
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", onUp);
        window.removeEventListener("pointercancel", onUp);
        try {
          localStorage.setItem("helmroom.rightRailWidth", String(latestW));
        } catch {
          return;
        }
      };

      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", onUp);
      window.addEventListener("pointercancel", onUp);
      try {
        e.currentTarget.setPointerCapture(e.pointerId);
      } catch {
        return;
      }
    },
    [leftRailCollapsed, rightRailWidth],
  );

  const handleResetRightRailWidth = useCallback(() => {
    setRightRailWidth(264);
    try {
      localStorage.setItem("helmroom.rightRailWidth", "264");
    } catch {
      return;
    }
  }, []);

  useEffect(() => {
    try {
      localStorage.setItem("helmroom.leftRailCollapsed", leftRailCollapsed ? "1" : "0");
    } catch {
      return;
    }
  }, [leftRailCollapsed]);

  useEffect(() => {
    try {
      localStorage.setItem("helmroom.rightRailCollapsed", rightRailCollapsed ? "1" : "0");
    } catch {
      return;
    }
  }, [rightRailCollapsed]);

  useEffect(() => {
    function onKey(e: globalThis.KeyboardEvent) {
      if (isTerminalKeyTarget(e.target)) {
        return;
      }
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "b") {
        e.preventDefault();
        if (e.shiftKey) {
          setRightRailCollapsed((v) => !v);
        } else {
          setLeftRailCollapsed((v) => !v);
        }
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    try {
      localStorage.setItem("helmroom.theme", theme);
    } catch {
      return;
    }
  }, [theme]);

  const workspaceInFlightRef = useRef(false);
  const workspacePendingRef = useRef<{ promise: Promise<void>; resolve: () => void } | null>(null);
  const fleetCoreInFlightRef = useRef(false);
  const fleetCorePendingRef = useRef<{ promise: Promise<void>; resolve: () => void } | null>(null);
  const fleetCorePendingProjectsRef = useRef(false);
  const fleetCorePendingWorkersRef = useRef(false);
  const topologyInFlightRef = useRef(false);
  const topologyPendingRef = useRef<{ promise: Promise<void>; resolve: () => void } | null>(null);

  /** Opens the first Captain when none is open, or when the open one is gone. */
  const keepOrPickCaptain = useCallback(
    (list: readonly Mission[]) => {
      const open = desiredMissionIdRef.current;
      if (!open || !list.some((m) => m.id === open)) {
        setSelectedMissionId(list[0]?.id ?? null);
      }
    },
    [setSelectedMissionId],
  );

  const refreshPins = useCallback(async () => {
    try {
      const res = await client.listPins();
      setPins((prev) => keepIfSameJson(prev, res.pins));
    } catch {
      return;
    }
  }, [client]);

  const checkSystemUpdate = useCallback(
    async (forceRefresh = false): Promise<SystemUpdateCheckResponse> => {
      const seq = systemUpdateSeqRef.current + 1;
      systemUpdateSeqRef.current = seq;
      setSystemUpdateStatus("checking");
      setSystemUpdateError(null);
      try {
        const res = await client.checkSystemUpdate({ refresh: forceRefresh });
        if (systemUpdateSeqRef.current === seq) {
          setSystemUpdateInfo(res);
          const v = res.current_version.trim();
          if (v.length > 0) {
            setDaemonVersion(v.startsWith("v") ? v : `v${v}`);
          }
          setSystemUpdateStatus("ready");
        }
        return res;
      } catch (eObj) {
        const msg = eObj instanceof Error ? eObj.message : "Failed checking for signed updates.";
        if (systemUpdateSeqRef.current === seq) {
          setSystemUpdateError(msg);
          setSystemUpdateStatus("error");
        }
        throw eObj;
      }
    },
    [client],
  );

  useEffect(() => {
    systemUpdateSeqRef.current += 1;
    systemUpdateAutoClientRef.current = null;
    setSystemUpdateInfo(null);
    setSystemUpdateStatus("idle");
    setSystemUpdateError(null);
    setDaemonVersion(null);
    let cancelled = false;
    void client
      .healthz()
      .then((h) => {
        if (!cancelled && h.version.trim().length > 0) {
          const v = h.version.trim();
          setDaemonVersion(v.startsWith("v") ? v : `v${v}`);
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [client]);

  const [versionSyncNotice, setVersionSyncNotice] = useState<string | null>(null);
  const [desktopShellBanner, setDesktopShellBanner] = useState<DesktopShellSyncState | null>(null);
  const [desktopRelaunching, setDesktopRelaunching] = useState(false);
  const [desktopRelaunchErr, setDesktopRelaunchErr] = useState<string | null>(null);
  const [embeddedHandoffBypassed, setEmbeddedHandoffBypassed] = useState(false);
  const [embeddedHandoffSecs, setEmbeddedHandoffSecs] = useState(0);
  const versionSyncInFlightRef = useRef(false);

  const isEmbeddedTauriLocal =
    typeof window !== "undefined" &&
    daemonConfig.kind === "local" &&
    isTauriEmbeddedLocation(window.location);

  // why: a terminal is for the person signed in on this computer, so it is offered only on a page the local daemon itself served, and never to a connection that carries a token
  const terminalAvailable =
    auth?.terminal_enabled === true &&
    daemonConfig.kind === "local" &&
    daemonConfig.url.trim() === "" &&
    daemonConfig.bearerToken.trim() === "" &&
    !isEmbeddedTauriLocal;

  const liveLocalConsoleUrl =
    typeof window !== "undefined"
      ? resolveLiveDaemonConsoleUrl(daemonConfig, window.location)
      : null;

  const verifyLiveUiVersion = useCallback(async () => {
    if (versionSyncInFlightRef.current || typeof window === "undefined") {
      return;
    }
    versionSyncInFlightRef.current = true;
    try {
      const h = await client.healthz();
      if (!h.ok || h.version.trim().length === 0) {
        return;
      }
      const liveTag = formatVersionTag(h.version);
      if (liveTag) {
        setDaemonVersion(liveTag);
      }
      const uiVersion = typeof __HELMROOM_UI_VERSION__ === "string" ? __HELMROOM_UI_VERSION__ : "";
      const decision = decideUiVersionSync({
        uiVersion,
        daemonVersion: h.version,
        isProd: Boolean(import.meta.env?.PROD),
        isEmbeddedTauriLocal,
        liveConsoleUrl: liveLocalConsoleUrl,
        lastReloadedForVersion: readReloadGuardVersion(),
      });
      if (decision.action === "none") {
        if (normalizeVersionTag(uiVersion) === normalizeVersionTag(h.version)) {
          clearReloadGuardVersion();
        }
        if (isRunningInTauriShell()) {
          const shellInfo = await probeDesktopShellInfo();
          if (shellInfo !== null) {
            clearManualDesktopRestartVersion();
          }
          const shellSync = evaluateDesktopShellSync({
            shellInfo,
            inTauriShell: true,
            daemonVersion: h.version,
            isLocalDaemon: daemonConfig.kind === "local",
            manualRestartFallbackVersion: readManualDesktopRestartVersion(),
          });
          setDesktopShellBanner(shellSync.kind === "current" ? null : shellSync);
        } else {
          setDesktopShellBanner(null);
        }
        return;
      }
      const probeUrl = decision.action === "navigate" ? decision.targetUrl : "/";
      const ready = await probeUiRootReady(probeUrl);
      if (!ready) {
        return;
      }
      setVersionSyncNotice(
        `Verified Helmroom ${liveTag || "daemon"} online — loading updated console...`,
      );
      if (decision.targetVersion) {
        writeReloadGuardVersion(decision.targetVersion);
      }
      window.setTimeout(() => {
        if (decision.action === "navigate") {
          window.location.replace(decision.targetUrl);
        } else {
          window.location.reload();
        }
      }, 250);
    } catch {
      return;
    } finally {
      versionSyncInFlightRef.current = false;
    }
  }, [client, daemonConfig.kind, isEmbeddedTauriLocal, liveLocalConsoleUrl]);

  useEffect(() => {
    if (!isEmbeddedTauriLocal || !liveLocalConsoleUrl || embeddedHandoffBypassed) {
      return;
    }
    let cancelled = false;
    const startedAt = Date.now();
    const tick = window.setInterval(() => {
      if (!cancelled) {
        setEmbeddedHandoffSecs(Math.floor((Date.now() - startedAt) / 1000));
      }
    }, 1000);

    const poll = async () => {
      while (!cancelled) {
        try {
          const health = await client.healthz();
          if (health.ok && (await probeUiRootReady(liveLocalConsoleUrl))) {
            if (cancelled) {
              return;
            }
            const tag = formatVersionTag(health.version);
            if (tag) {
              writeReloadGuardVersion(tag);
            }
            window.location.replace(liveLocalConsoleUrl);
            return;
          }
        } catch {
          // Daemon still starting or migrating; keep polling cleanly.
        }
        await new Promise((resolve) => window.setTimeout(resolve, 400));
      }
    };
    void poll();
    return () => {
      cancelled = true;
      window.clearInterval(tick);
    };
  }, [client, isEmbeddedTauriLocal, liveLocalConsoleUrl, embeddedHandoffBypassed]);

  useEffect(() => {
    if (!auth?.authenticated) {
      return;
    }
    if (systemUpdateAutoClientRef.current === client) {
      return;
    }
    systemUpdateAutoClientRef.current = client;
    void verifyLiveUiVersion();
    // why: perform a single privacy-preserving signed release check on connect so the bottom-left version bar shows live update status immediately
    void checkSystemUpdate(false).catch(() => {});
  }, [auth?.authenticated, client, checkSystemUpdate, verifyLiveUiVersion]);

  // why: overlapping usage reads can resolve out of order, so an older response must never replace newer numbers
  const applyPlanUsage = useCallback((seq: number, res: PlanUsageResponse) => {
    if (seq <= planUsageAppliedSeqRef.current) {
      return;
    }
    planUsageAppliedSeqRef.current = seq;
    lastPlanUsageFetchAtRef.current = Date.now();
    // why: usage is re-read after every turn in the fleet, and most reads carry the numbers already shown
    setPlanUsage((prev) => keepIfSameJson(prev, res.plans));
    setWorkerDefaults((prev) => keepIfSameJson(prev, res.worker_defaults));
  }, []);

  const refreshPlanUsage = useCallback(async () => {
    const seq = ++planUsageSeqRef.current;
    try {
      applyPlanUsage(seq, await client.planUsage());
    } catch {
      return;
    }
  }, [client, applyPlanUsage]);

  /** Notes Captains whose whole crew, finished crewmates included, is now held. */
  const markCrewWhole = useCallback((missionIds: readonly string[]) => {
    const prev = wholeCrewMissionIdsRef.current;
    let next: Set<string> | null = null;
    for (const id of missionIds) {
      if (!prev.has(id)) {
        next ??= new Set(prev);
        next.add(id);
      }
    }
    if (next) {
      wholeCrewMissionIdsRef.current = next;
      setWholeCrewMissionIds(next);
    }
  }, []);

  /**
   * Forgets which crews are held whole, except the open Captain's, which is read again at once.
   * why: live events keep a held crew whole, and after a gap in them a finished crewmate may be missing
   */
  const forgetWholeCrews = useCallback(() => {
    const prev = wholeCrewMissionIdsRef.current;
    const openId = desiredMissionIdRef.current;
    const keepOpen = openId !== null && prev.has(openId);
    if (prev.size === (keepOpen ? 1 : 0)) {
      return;
    }
    const next = new Set<string>(keepOpen ? [openId] : []);
    wholeCrewMissionIdsRef.current = next;
    setWholeCrewMissionIds(next);
  }, []);

  /**
   * Applies a read of every crewmate in the fleet that began when the crew counter stood at
   * `crewSeqAtStart`. `finishedLimit` is the number of finished crewmates the read asked for, or null
   * when it asked for all of them.
   */
  const applyFleetWorkerRead = useCallback(
    (
      workers: readonly Worker[],
      liveMissions: readonly Mission[],
      crewSeqAtStart: number,
      finishedLimit: number | null,
    ) => {
      const liveMissionIds = new Set(liveMissions.map((m) => m.id));
      fleetWorkersAppliedSeqRef.current = Math.max(
        fleetWorkersAppliedSeqRef.current,
        crewSeqAtStart,
      );
      // why: a crew read on its own after this read began is newer than this answer
      const readSince = (mid: string) =>
        liveMissionIds.has(mid) && (missionCrewSeqMapRef.current.get(mid) ?? 0) > crewSeqAtStart;
      const whole = finishedLimit === null || fleetReadIsWhole(workers, finishedLimit);
      const current = overlayRows(workers, workerPatches.since(crewSeqAtStart));
      setWorkersByMission((prev) =>
        applyFleetWorkers(
          prev,
          current,
          readSince,
          whole ? undefined : { isLiveMission: (mid) => liveMissionIds.has(mid) },
        ),
      );
      if (whole) {
        markCrewWhole(liveMissions.map((m) => m.id).filter((mid) => !readSince(mid)));
      }
    },
    [markCrewWhole, workerPatches],
  );

  /**
   * Applies whole reads of single Captains' crews, each begun when the crew counter stood at its `seq`.
   * A read that a newer fleet read has overtaken still fills in the finished crewmates that read left out.
   */
  const applyMissionCrewReads = useCallback(
    (
      reads: readonly {
        readonly missionId: string;
        readonly seq: number;
        readonly workers: readonly Worker[];
      }[],
    ) => {
      const updates: (readonly [string, readonly Worker[]])[] = [];
      const fills: (readonly [string, readonly Worker[]])[] = [];
      for (const read of reads) {
        if (read.seq < (missionCrewSeqMapRef.current.get(read.missionId) ?? 0)) {
          continue;
        }
        if (read.seq > fleetWorkersAppliedSeqRef.current) {
          const newer = workerPatches
            .since(read.seq)
            .filter((w) => w.mission_id === read.missionId);
          updates.push([read.missionId, overlayRows(read.workers, newer)]);
        } else if (!wholeCrewMissionIdsRef.current.has(read.missionId)) {
          fills.push([read.missionId, read.workers]);
        }
      }
      if (updates.length === 0 && fills.length === 0) {
        return;
      }
      // why: one update for the whole batch, so several Captains' crews changing costs one redraw
      setWorkersByMission((prev) =>
        addMissingFinishedWorkers(applyMissionWorkers(prev, updates), fills),
      );
      markCrewWhole([...updates, ...fills].map(([missionId]) => missionId));
    },
    [markCrewWhole, workerPatches],
  );

  const refreshWorkspace = useCallback(async () => {
    if (workspaceInFlightRef.current) {
      if (!workspacePendingRef.current) {
        let resolve = () => {};
        const promise = new Promise<void>((r) => {
          resolve = r;
        });
        workspacePendingRef.current = { promise, resolve };
      }
      return workspacePendingRef.current.promise;
    }
    workspaceInFlightRef.current = true;
    const bootDelaysMs = daemonBootedRef.current ? [] : [500, 900, 1400, 2000, 2500, 3000];
    try {
      let lastErr: unknown = null;
      for (let attempt = 0; attempt <= bootDelaysMs.length; attempt += 1) {
        try {
          setLoadErr(null);
          const status = await client.authStatus();
          daemonBootedRef.current = true;
          setConnectingDaemon(false);
          setAuth(status);
          if (!status.authenticated) {
            return;
          }
          const usageSeq = ++planUsageSeqRef.current;
          const missionReorderSeqAtStart = reorderSeqRef.current;
          const projectReorderSeqAtStart = projectReorderSeqRef.current;
          const crewSeqAtStart = missionDetailSeqCounterRef.current;
          const finishedLimit = fleetFinishedCrewLimitRef.current;
          const [projRes, mRes, pRes, allWorkersRes, usageRes, pinsRes, schedRes, skillsRes] =
            await Promise.all([
              client.listProjects(),
              client.listMissions(),
              client.providers(),
              client.listWorkers(
                undefined,
                finishedLimit === null ? { lite: true } : { lite: true, terminalLimit: finishedLimit },
              ),
              client.planUsage(),
              client.listPins().catch(() => ({ pins: [] as readonly PinItem[] })),
              client
                .listSchedules()
                .catch(() => ({ schedules: [] as readonly ScheduledPrompt[] })),
              client
                .listSkills()
                .catch(() => ({ skills: [] as readonly SkillSummary[], skills_dir: "" })),
            ]);
          if (projectReorderSeqAtStart === projectReorderSeqRef.current) {
            setProjects((prev) => reconcileRowsById(prev, projRes.projects));
          }
          if (missionReorderSeqAtStart === reorderSeqRef.current) {
            const rows = patchMissions(mRes.missions, missionPatches.since(crewSeqAtStart));
            setMissions((prev) => reconcileRowsById(prev, rows));
          }
          setPins((prev) => keepIfSameJson(prev, pinsRes.pins));
          setSchedules((prev) => keepIfSameJson(prev, schedRes.schedules));
          setSkills((prev) => keepIfSameJson(prev, skillsRes.skills));
          setSkillsDir(skillsRes.skills_dir);
          if (mRes.run_states) {
            reconcileCaptainRunStates(mRes.run_states);
          }
          if (mRes.open_inbox_counts) {
            const counts = mRes.open_inbox_counts;
            setOpenInboxCounts((prev) => (sameCounts(prev, counts) ? prev : counts));
          }
          setProviderMode(pRes.mode);
          setProviderStatuses(pRes.providers);
          applyPlanUsage(usageSeq, usageRes);

          applyFleetWorkerRead(allWorkersRes.workers, mRes.missions, crewSeqAtStart, finishedLimit);

          keepOrPickCaptain(mRes.missions);
          return;
        } catch (eObj) {
          lastErr = eObj;
          if (attempt < bootDelaysMs.length) {
            setConnectingDaemon(true);
            await new Promise((resolve) => window.setTimeout(resolve, bootDelaysMs[attempt]));
            continue;
          }
        }
      }
      setConnectingDaemon(false);
      setLoadErr(lastErr instanceof Error ? lastErr.message : "Could not reach Helmroom daemon.");
    } finally {
      workspaceInFlightRef.current = false;
      const pending = workspacePendingRef.current;
      if (pending) {
        workspacePendingRef.current = null;
        void refreshWorkspace().finally(() => pending.resolve());
      }
    }
  }, [client, applyPlanUsage, applyFleetWorkerRead, missionPatches]);

  // why: lightweight fleet sync for SSE mission/worker events avoids refetching auth, providers, pins, schedules, skills, and plan usage
  const refreshFleetCore = useCallback(
    async (opts?: { readonly includeProjects?: boolean; readonly includeWorkers?: boolean }) => {
      const wantProjects = Boolean(opts?.includeProjects);
      const wantWorkers = opts?.includeWorkers !== false;
      if (fleetCoreInFlightRef.current) {
        if (wantProjects) {
          fleetCorePendingProjectsRef.current = true;
        }
        if (wantWorkers) {
          fleetCorePendingWorkersRef.current = true;
        }
        if (!fleetCorePendingRef.current) {
          let resolve = () => {};
          const promise = new Promise<void>((r) => {
            resolve = r;
          });
          fleetCorePendingRef.current = { promise, resolve };
        }
        return fleetCorePendingRef.current.promise;
      }
      fleetCoreInFlightRef.current = true;
      try {
        const missionReorderSeqAtStart = reorderSeqRef.current;
        const projectReorderSeqAtStart = projectReorderSeqRef.current;
        const crewSeqAtStart = missionDetailSeqCounterRef.current;
        const finishedLimit = fleetFinishedCrewLimitRef.current;
        const [mRes, allWorkersRes, projRes] = await Promise.all([
          client.listMissions(),
          wantWorkers
            ? client.listWorkers(
                undefined,
                finishedLimit === null ? { lite: true } : { lite: true, terminalLimit: finishedLimit },
              )
            : Promise.resolve(null),
          wantProjects ? client.listProjects() : Promise.resolve(null),
        ]);
        if (projRes && projectReorderSeqAtStart === projectReorderSeqRef.current) {
          setProjects((prev) => reconcileRowsById(prev, projRes.projects));
        }
        if (missionReorderSeqAtStart === reorderSeqRef.current) {
          const rows = patchMissions(mRes.missions, missionPatches.since(crewSeqAtStart));
          setMissions((prev) => reconcileRowsById(prev, rows));
        }
        if (mRes.run_states) {
          reconcileCaptainRunStates(mRes.run_states);
        }
        if (mRes.open_inbox_counts) {
          const counts = mRes.open_inbox_counts;
          setOpenInboxCounts((prev) => (sameCounts(prev, counts) ? prev : counts));
        }
        if (allWorkersRes) {
          applyFleetWorkerRead(allWorkersRes.workers, mRes.missions, crewSeqAtStart, finishedLimit);
        }
        keepOrPickCaptain(mRes.missions);
      } catch {
        return;
      } finally {
        fleetCoreInFlightRef.current = false;
        const pending = fleetCorePendingRef.current;
        if (pending) {
          const nextProjects = fleetCorePendingProjectsRef.current;
          const nextWorkers = fleetCorePendingWorkersRef.current;
          fleetCorePendingProjectsRef.current = false;
          fleetCorePendingWorkersRef.current = false;
          fleetCorePendingRef.current = null;
          void refreshFleetCore({
            includeProjects: nextProjects,
            includeWorkers: nextWorkers,
          }).finally(() => pending.resolve());
        }
      }
    },
    [client, applyFleetWorkerRead, missionPatches],
  );

  // why: a crewmate event names its Captain, so only that Captain's crew is read; reading every crewmate in the fleet for each one costs a megabyte a time on a large fleet
  const refreshMissionWorkers = useCallback(
    async (missionIds: readonly string[]) => {
      const reads = missionIds.map((missionId) => {
        const seq = ++missionDetailSeqCounterRef.current;
        missionCrewSeqMapRef.current.set(missionId, seq);
        return { missionId, seq };
      });
      const readAt = performance.now();
      const results = await readMissionCrews(client, missionIds);
      const landed: { missionId: string; seq: number; workers: readonly Worker[] }[] = [];
      for (let i = 0; i < reads.length; i += 1) {
        const read = reads[i]!;
        const result = results[i];
        if (result?.status === "fulfilled") {
          landed.push({ ...read, workers: result.value.workers });
          crewReadAtRef.current.set(read.missionId, readAt);
        }
      }
      applyMissionCrewReads(landed);
    },
    [client, applyMissionCrewReads],
  );

  const refreshSchedules = useCallback(async () => {
    try {
      const res = await client.listSchedules();
      setSchedules((prev) => keepIfSameJson(prev, res.schedules));
    } catch {
      return;
    }
  }, [client]);

  const refreshSkills = useCallback(async () => {
    try {
      const res = await client.listSkills();
      setSkills((prev) => keepIfSameJson(prev, res.skills));
      setSkillsDir(res.skills_dir);
      setSkillsRevision((n) => n + 1);
    } catch {
      return;
    }
  }, [client]);

  // why: only the newest answer is kept, so a slow earlier read can never put back a list a later one replaced
  const refreshSandboxProfiles = useCallback(async () => {
    const seq = ++sandboxProfilesSeqRef.current;
    try {
      const res = await client.listSandboxProfiles();
      if (seq !== sandboxProfilesSeqRef.current) {
        return;
      }
      setSandboxProfiles((prev) => reconcileSandboxProfiles(prev, res.profiles));
      setSandboxProfilesError(null);
      setSandboxesLoaded(true);
    } catch (eObj) {
      if (seq !== sandboxProfilesSeqRef.current) {
        return;
      }
      setSandboxProfilesError(describeSandboxError(eObj, "Could not load sandbox profiles."));
      setSandboxesLoaded(true);
    }
  }, [client]);

  const refreshSandboxInstances = useCallback(async () => {
    const seq = ++sandboxInstancesSeqRef.current;
    try {
      const res = await client.listSandboxInstances();
      if (seq !== sandboxInstancesSeqRef.current) {
        return;
      }
      setSandboxInstances((prev) => reconcileSandboxInstances(prev, res.instances));
      setSandboxInstancesError(null);
    } catch (eObj) {
      if (seq !== sandboxInstancesSeqRef.current) {
        return;
      }
      setSandboxInstancesError(describeSandboxError(eObj, "Could not load sandbox VMs."));
    }
  }, [client]);

  const refreshSandboxKinds = useCallback(async () => {
    try {
      const res = await client.listSandboxKinds();
      setSandboxKinds((prev) => reconcileSandboxKinds(prev, res.kinds));
    } catch {
      // why: the console carries the same capability matrix, so a failed read here costs nothing
      return;
    }
  }, [client]);

  const refreshSandboxes = useCallback(async () => {
    await Promise.all([
      refreshSandboxProfiles(),
      refreshSandboxInstances(),
      refreshSandboxKinds(),
    ]);
  }, [refreshSandboxProfiles, refreshSandboxInstances, refreshSandboxKinds]);

  // why: whether the daemon has a key or a provider's program decides what a profile with no stored key can be said to be, in Settings and in a room alike
  const refreshSandboxDetect = useCallback(async () => {
    const seq = ++sandboxDetectSeqRef.current;
    let next: SandboxDetectResponse | null = null;
    try {
      next = await client.detectSandboxProviders();
    } catch {
      // why: a daemon that cannot look leaves every profile as it reads without detection: untested, never "needs a key"
      next = null;
    }
    if (seq === sandboxDetectSeqRef.current) {
      setSandboxDetect(next);
    }
  }, [client]);

  // why: the daemon answers a save with the profile itself, so the list takes it as it is and nothing is read a second time; a read already under way is older than this answer and is dropped
  const handleSandboxProfileSaved = useCallback((profile: SandboxProfile) => {
    sandboxProfilesSeqRef.current += 1;
    setSandboxProfiles((prev) =>
      reconcileSandboxProfiles(
        prev,
        prev.some((p) => p.id === profile.id)
          ? prev.map((p) => (p.id === profile.id ? profile : p))
          : [...prev, profile],
      ),
    );
    setSandboxProfilesError(null);
  }, []);

  // why: sandboxes load beside the workspace, not inside it, so a daemon without them still opens normally
  useEffect(() => {
    sandboxProfilesSeqRef.current += 1;
    sandboxInstancesSeqRef.current += 1;
    setSandboxProfiles(EMPTY_SANDBOX_PROFILES);
    setSandboxKinds(EMPTY_SANDBOX_KINDS);
    setSandboxInstances(EMPTY_SANDBOX_INSTANCES);
    setSandboxProfilesError(null);
    setSandboxInstancesError(null);
    setSandboxesLoaded(false);
    sandboxDetectSeqRef.current += 1;
    setSandboxDetect(null);
    if (auth?.authenticated) {
      void refreshSandboxes();
      void refreshSandboxDetect();
    }
  }, [auth?.authenticated, refreshSandboxes, refreshSandboxDetect]);

  const refreshMissionDetail = useCallback(
    async (missionId: string) => {
      if (missionInFlightRef.current.has(missionId)) {
        missionPendingRef.current.add(missionId);
        return;
      }
      missionInFlightRef.current.add(missionId);
      const readAt = performance.now();
      const wasLive = sseLiveRef.current;
      const reading = captainViews.startRead(missionId, "detail", wasLive);
      const seq = ++missionDetailSeqCounterRef.current;
      missionDetailSeqMapRef.current.set(missionId, seq);
      missionCrewSeqMapRef.current.set(missionId, seq);
      try {
        const detail = await client.getMission(missionId, { lite: true });
        if (seq < (missionDetailSeqMapRef.current.get(missionId) ?? 0)) {
          return;
        }
        // why: the room is read again after events in it, and most reads carry the row already shown
        if (!missionPatches.since(seq).some((m) => m.id === missionId)) {
          setMissions((prev) => replaceMission(prev, detail.mission));
        }
        applyMissionCrewReads([{ missionId, seq, workers: detail.workers }]);
        crewReadAtRef.current.set(missionId, readAt);
        if (sseLiveRef.current) {
          reading.answered();
        }
        if (detail.captain_run_state) {
          setCaptainRunState(missionId, detail.captain_run_state);
        }
        if (detail.shared_dir) {
          captainViews.update(missionId, { sharedDir: detail.shared_dir });
        }
        reconcileWorkerRunStates(missionId, detail.worker_run_states ?? {});
      } catch {
        return;
      } finally {
        reading.ended();
        missionInFlightRef.current.delete(missionId);
        if (missionPendingRef.current.has(missionId)) {
          missionPendingRef.current.delete(missionId);
          if (desiredMissionIdRef.current === missionId) {
            void refreshMissionDetail(missionId);
          }
        }
      }
    },
    [client, applyMissionCrewReads, captainViews, missionPatches],
  );

  /** Lists a Captain's shared files. One listing per Captain is under way at a time; asking during one brings a second. */
  const refreshMissionWorkspace = useCallback(
    async (missionId: string) => {
      if (wsInFlightRef.current.has(missionId)) {
        wsPendingRef.current.add(missionId);
        return;
      }
      wsInFlightRef.current.add(missionId);
      const reading = captainViews.startRead(missionId, "workspace", sseLiveRef.current);
      try {
        const res = await client.listWorkspace(missionId, { mode: "browse" });
        wsLastFetchAtRef.current.set(missionId, Date.now());
        if (sseLiveRef.current) {
          reading.answered();
        }
        captainViews.update(missionId, {
          files: res.files,
          folders: res.folders ?? [],
          sharedDir: res.shared_dir ?? "",
          truncated: Boolean(res.truncated),
          lazy: Boolean(res.lazy),
        });
      } catch {
        return;
      } finally {
        reading.ended();
        wsInFlightRef.current.delete(missionId);
        if (wsPendingRef.current.delete(missionId) && desiredMissionIdRef.current === missionId) {
          void refreshMissionWorkspace(missionId);
        }
      }
    },
    [client, captainViews],
  );

  /**
   * Lists the shared files of a Captain that has just been opened, unless what is held still stands.
   * why: listing a large workspace walks the disk for hundreds of milliseconds, so with the crew on screen it waits until the room has been drawn
   */
  const openWorkspace = useCallback(
    (missionId: string) => {
      const isMissing = () =>
        !sseLiveRef.current || captainViews.isMissing(missionId, "workspace");
      if (!isMissing()) {
        return;
      }
      if (workspaceShownRef.current) {
        void refreshMissionWorkspace(missionId);
        return;
      }
      void whenIdle().then(() => {
        if (
          desiredMissionIdRef.current === missionId &&
          isMissing() &&
          !wsInFlightRef.current.has(missionId)
        ) {
          void refreshMissionWorkspace(missionId);
        }
      });
    },
    [captainViews, refreshMissionWorkspace],
  );

  const chatReader = useMemo(
    () =>
      createChatReader({
        store: rooms,
        read: (room, ask) => client.listChat(room.missionId, room.workerId, ask),
        isOpen: (roomKey) => desiredRoomKeyRef.current === roomKey,
      }),
    [client, rooms],
  );

  const eventFocus = useMemo(
    () => createEventFocus((streamId, missionId) => client.focusEvents(streamId, missionId)),
    [client],
  );

  const refreshActiveChatOnly = useCallback(
    async (
      missionId: string,
      workerId: string | null,
      reach: ChatReach = "tail",
      openSize = CHAT_OPEN_SIZE,
    ) => {
      try {
        await chatReader.refresh({ missionId, workerId }, reach, openSize);
      } catch {
        return;
      }
    },
    [chatReader],
  );

  const refreshMissionProgress = useCallback(
    async (missionId: string) => {
      const seq = (missionProgressSeqRef.current.get(missionId) ?? 0) + 1;
      missionProgressSeqRef.current.set(missionId, seq);
      const reading = captainViews.startRead(missionId, "progress", sseLiveRef.current);
      try {
        const res = await client.getMissionProgress(missionId);
        await nextFrame();
        if (seq < (missionProgressSeqRef.current.get(missionId) ?? 0)) {
          return;
        }
        captainViews.update(missionId, { progress: res.progress ?? null });
        if (sseLiveRef.current) {
          reading.answered();
        }
      } catch (eObj) {
        if (sseLiveRef.current && isNotFound(eObj)) {
          reading.answered();
        }
      } finally {
        reading.ended();
      }
    },
    [client, captainViews],
  );

  const refreshMissionRoleRouting = useCallback(
    async (missionId: string) => {
      const seq = (missionRoleRoutingSeqRef.current.get(missionId) ?? 0) + 1;
      missionRoleRoutingSeqRef.current.set(missionId, seq);
      const reading = captainViews.startRead(missionId, "roleRouting", sseLiveRef.current);
      try {
        const res = await client.getMissionRoleRouting(missionId);
        await nextFrame();
        if (seq < (missionRoleRoutingSeqRef.current.get(missionId) ?? 0)) {
          return;
        }
        captainViews.update(missionId, {
          roleRouting: res.config ?? null,
          roleRoutingSource: roleRoutingSourceOf(res),
        });
        if (sseLiveRef.current) {
          reading.answered();
        }
      } catch (eObj) {
        if (sseLiveRef.current && isNotFound(eObj)) {
          reading.answered();
        }
      } finally {
        reading.ended();
      }
    },
    [client, captainViews],
  );

  /** Reads the global Hillclimb roles, which Settings edits and a Captain's Crew menu compares with. */
  const refreshDefaultRoleRouting = useCallback(async () => {
    const seq = ++defaultRoleRoutingSeqRef.current;
    try {
      const res = await client.getDefaultRoleRouting();
      if (seq === defaultRoleRoutingSeqRef.current) {
        setDefaultRoleRouting((prev) => keepIfSameJson(prev, res.config));
      }
    } catch (eObj) {
      if (seq === defaultRoleRoutingSeqRef.current && isNotFound(eObj)) {
        setDefaultRoleRouting(null);
      }
    }
  }, [client]);

  /** Reads everything about a room again, for after something was changed in it or events may have been missed. */
  const refreshActiveRoom = useCallback(
    async (missionId: string, workerId: string | null) => {
      const usageTask =
        Date.now() - lastPlanUsageFetchAtRef.current >= 2000
          ? refreshPlanUsage()
          : Promise.resolve();
      await Promise.allSettled([
        refreshActiveChatOnly(missionId, workerId, "page"),
        refreshMissionDetail(missionId),
        refreshMissionProgress(missionId),
        refreshMissionRoleRouting(missionId),
        usageTask,
      ]);
    },
    [
      refreshActiveChatOnly,
      refreshMissionDetail,
      refreshMissionProgress,
      refreshMissionRoleRouting,
      refreshPlanUsage,
    ],
  );

  /** Reads the benchmarks and roles of a Captain, those of the two that are not held as they stand or on their way. */
  const readHillclimb = useCallback(
    (missionId: string) => {
      const live = sseLiveRef.current;
      return Promise.all([
        !live || captainViews.isMissing(missionId, "progress")
          ? refreshMissionProgress(missionId)
          : undefined,
        !live || captainViews.isMissing(missionId, "roleRouting")
          ? refreshMissionRoleRouting(missionId)
          : undefined,
      ]);
    },
    [captainViews, refreshMissionProgress, refreshMissionRoleRouting],
  );

  /**
   * Reads what a room that has just been opened still needs: the messages it lacks, and those of the
   * Captain's reads that an event has made old, or that were never made. Often that is nothing.
   */
  const openRoom = useCallback(
    (missionId: string, workerId: string | null) => {
      const live = sseLiveRef.current;
      const roomKey = roomKeyOf({ missionId, workerId });
      // why: while events arrive, whatever they could not bring themselves is noted, so a room with nothing noted has nothing newer to ask for
      if (!live || !chatReader.isCurrent(roomKey)) {
        void refreshActiveChatOnly(
          missionId,
          workerId,
          live ? chatReader.reachOnOpen(roomKey) : "cards",
        );
      }
      const turnEndAt = workerId ? workerTurnEndAtRef.current.get(workerId) : undefined;
      const rowIsOld =
        turnEndAt !== undefined && turnEndAt > (crewReadAtRef.current.get(missionId) ?? 0);
      window.clearTimeout(focusGraceTimerRef.current);
      if (
        !live ||
        rowIsOld ||
        captainViews.isMissing(missionId, "detail") ||
        (lacksStatusDetail(missionId) && !eventFocus.active)
      ) {
        void refreshMissionDetail(missionId);
      } else if (lacksStatusDetail(missionId)) {
        // why: the daemon is being told that this Captain is on screen, and answers with what its busy agents are at
        focusGraceTimerRef.current = window.setTimeout(() => {
          if (desiredMissionIdRef.current === missionId && lacksStatusDetail(missionId)) {
            void refreshMissionDetail(missionId);
          }
        }, FOCUS_GRACE_MS);
      }
      void readHillclimb(missionId);
    },
    [
      captainViews,
      chatReader,
      eventFocus,
      readHillclimb,
      refreshActiveChatOnly,
      refreshMissionDetail,
    ],
  );
  useEffect(() => () => window.clearTimeout(focusGraceTimerRef.current), []);

  const handleLoadOlderChat = useCallback(async () => {
    const missionId = desiredMissionIdRef.current;
    if (!missionId) {
      return;
    }
    const workerId = activeWorkerIdRef.current;
    const roomKey = roomKeyOf({ missionId, workerId });
    const oldest = rooms.get(roomKey)?.messages[0];
    if (!oldest || rooms.get(roomKey)?.loadingOlder || !rooms.get(roomKey)?.hasMore) {
      return;
    }
    rooms.setLoadingOlder(roomKey, true);
    try {
      const res = await client.listChat(missionId, workerId, { limit: 50, beforeId: oldest.id });
      const held = rooms.get(roomKey);
      // why: a room that was left meanwhile may have been cut down, and these messages would no longer join on to what it holds
      if (desiredRoomKeyRef.current === roomKey && held?.messages[0]?.id === oldest.id) {
        rooms.put(roomKey, {
          messages: prependOlder(held.messages, res.messages),
          hasMore: Boolean(res.has_more),
        });
      }
    } catch {
      return;
    } finally {
      rooms.setLoadingOlder(roomKey, false);
    }
  }, [client, rooms]);

  const handleRefreshLiveUsage = useCallback(async () => {
    setRefreshingUsage(true);
    try {
      const res = await client.refreshUsage();
      applyPlanUsage(++planUsageSeqRef.current, res);
      if (res.models && res.models.length > 0) {
        setLiveModels(res.models);
      }
    } catch (eObj) {
      setLoadErr(eObj instanceof Error ? eObj.message : "Failed refreshing live plan usage.");
    } finally {
      setRefreshingUsage(false);
    }
  }, [client, applyPlanUsage]);

  const handleRefreshModels = useCallback(async () => {
    setSyncingModels(true);
    try {
      const res = await client.listModels(true);
      setLiveModels(res.models);
    } catch (eObj) {
      setLoadErr(eObj instanceof Error ? eObj.message : "Failed syncing live models.");
    } finally {
      setSyncingModels(false);
    }
  }, [client]);

  const refreshTopology = useCallback(async () => {
    if (topologyInFlightRef.current) {
      if (!topologyPendingRef.current) {
        let resolve = () => {};
        const promise = new Promise<void>((r) => {
          resolve = r;
        });
        topologyPendingRef.current = { promise, resolve };
      }
      return topologyPendingRef.current.promise;
    }
    topologyInFlightRef.current = true;
    try {
      const snap = await client.topology();
      seedMapRunStates(snap.captain_run_states, snap.worker_run_states);
      // why: the map takes statuses from their own store, so a read that brings only new statuses lays nothing out again
      setTopology((prev) =>
        keepIfSameJson(prev, { ...snap, captain_run_states: {}, worker_run_states: {} }),
      );
    } catch {
      return;
    } finally {
      topologyInFlightRef.current = false;
      const pending = topologyPendingRef.current;
      if (pending) {
        topologyPendingRef.current = null;
        void refreshTopology().finally(() => pending.resolve());
      }
    }
  }, [client]);

  const refreshPeerConvo = useCallback(
    async (target: PeerConvoTarget) => {
      const targetKey = `${target.sender.missionId}:${target.sender.workerId ?? "captain"}->${target.receiver.missionId}:${target.receiver.workerId ?? "captain"}`;
      try {
        const res = await client.listPairChat(
          target.sender.missionId,
          target.sender.workerId,
          target.receiver.missionId,
          target.receiver.workerId,
        );
        if (activePeerKeyRef.current === targetKey) {
          setPeerMessages(res.messages);
        }
      } catch {
        return;
      }
    },
    [client],
  );

  useEffect(() => {
    if (!auth?.authenticated || !activePeerConvo) {
      setPeerMessages([]);
      return;
    }
    let cancelled = false;
    setPeerLoading(true);
    void client
      .listPairChat(
        activePeerConvo.sender.missionId,
        activePeerConvo.sender.workerId,
        activePeerConvo.receiver.missionId,
        activePeerConvo.receiver.workerId,
      )
      .then((res) => {
        if (!cancelled) {
          setPeerMessages(res.messages);
        }
      })
      .finally(() => {
        if (!cancelled) {
          setPeerLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [auth?.authenticated, activePeerConvo, client]);

  useEffect(() => {
    if (!auth?.authenticated || viewMode !== "map") {
      return;
    }
    void refreshTopology();
  }, [auth?.authenticated, viewMode, refreshTopology]);

  useEffect(() => {
    function onViewShortcut(e: globalThis.KeyboardEvent) {
      if (isTerminalKeyTarget(e.target)) {
        return;
      }
      if (isAltShortcut(e, "m")) {
        e.preventDefault();
        setSettingsOpen(false);
        setPinsOpen(false);
        setSchedulesOpen(false);
        setSkillsOpen(false);
        setActivePeerConvo(null);
        setViewMode((prev) => (prev === "map" ? "chat" : "map"));
        return;
      }
      if (isAltShortcut(e, "b")) {
        const target = e.target as HTMLElement | null;
        const tag = target?.tagName;
        if (
          tag === "INPUT" ||
          tag === "TEXTAREA" ||
          tag === "SELECT" ||
          target?.isContentEditable
        ) {
          return;
        }
        e.preventDefault();
        setSettingsOpen(false);
        setBroadcastOpen(true);
      }
    }
    window.addEventListener("keydown", onViewShortcut);
    return () => window.removeEventListener("keydown", onViewShortcut);
  }, []);

  useEffect(() => {
    void refreshWorkspace();
  }, [refreshWorkspace]);

  // why: the live event stream only starts after a first successful load, so nothing else would notice the daemon coming up
  useEffect(() => {
    if (auth || !loadErr) {
      return;
    }
    const timer = window.setTimeout(() => void refreshWorkspace(), 3000);
    return () => window.clearTimeout(timer);
  }, [auth, loadErr, refreshWorkspace]);

  useEffect(() => {
    // why: a file dropped outside a drop zone would otherwise navigate the whole app away to that file
    const onStrayFileDrag = (e: globalThis.DragEvent) => {
      if (e.defaultPrevented || !e.dataTransfer?.types.includes("Files")) {
        return;
      }
      e.preventDefault();
      e.dataTransfer.dropEffect = "none";
    };
    window.addEventListener("dragover", onStrayFileDrag);
    window.addEventListener("drop", onStrayFileDrag);
    return () => {
      window.removeEventListener("dragover", onStrayFileDrag);
      window.removeEventListener("drop", onStrayFileDrag);
    };
  }, []);

  useEffect(() => {
    if (!auth?.authenticated) {
      return;
    }
    let cancelled = false;
    setSyncingModels(true);
    void client
      .listModels()
      .then((res) => {
        if (!cancelled) {
          setLiveModels(res.models);
        }
      })
      .catch(() => {
        return;
      })
      .finally(() => {
        if (!cancelled) {
          setSyncingModels(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [auth?.authenticated, client]);

  // why: the room itself is already on the page here, drawn from what was held; this only asks for what is new in it
  useLayoutEffect(() => {
    const missionChanged = prevMissionIdRef.current !== selectedMissionId;
    prevMissionIdRef.current = selectedMissionId;
    rooms.open(selectedMissionId ? roomKeyOf({ missionId: selectedMissionId, workerId: activeWorkerId }) : "");
    if (!auth?.authenticated || !selectedMissionId) {
      return;
    }
    openRoom(selectedMissionId, activeWorkerId);
    if (missionChanged || wsLoadedMissionRef.current !== selectedMissionId) {
      wsLoadedMissionRef.current = selectedMissionId;
      openWorkspace(selectedMissionId);
    }
  }, [
    auth?.authenticated,
    selectedMissionId,
    activeWorkerId,
    rooms,
    openRoom,
    openWorkspace,
  ]);

  useEffect(() => {
    if (!auth?.authenticated || daemonConfig.kind === "remote") {
      setSseConnected(false);
      setConnectionLost(false);
      return;
    }
    const openedFor = desiredMissionIdRef.current;
    const es = new EventSource(
      client.eventsUrl({ batchMs: EVENT_BATCH_MS, focusMission: openedFor }),
      { withCredentials: true },
    );
    let chatTimer: number | null = null;
    let chatReach: ChatReach = "tail";
    let peerTimer: number | null = null;
    let lastSandboxInstancesSyncAt = 0;
    let lastTopologySyncAt = 0;
    let lastRowPatchAt = Number.NEGATIVE_INFINITY;
    let lastResyncAt = Number.NEGATIVE_INFINITY;
    let lostBannerTimer: number | null = null;
    let reopenTimer: number | null = null;

    // why: a list, a count or a number of tokens can wait until the reader has stopped scrolling; a message in the open room cannot
    const calm = createCalmGate();
    /** Runs `run` once, `delayMs` after the first of a burst of calls. */
    const once = (run: () => void, delayMs: number | (() => number)) => {
      let waiting = false;
      return () => {
        if (waiting) {
          return;
        }
        waiting = true;
        calm.run(
          () => {
            waiting = false;
            run();
          },
          typeof delayMs === "function" ? delayMs() : delayMs,
        );
      };
    };

    // why: thirty busy agents can report state hundreds of times a second; redrawing for each report leaves no time for typing or scrolling
    const runStateBatcher = createFrameBatcher<RunStateEvent>({
      keyOf: runStateEventKey,
      schedule: interactionScheduler,
      apply: (batch) => {
        // why: statuses go to a store that each row reads for itself, so a report draws one row and not the console
        applyRunStateEvents(batch);
        if (viewModeRef.current === "map") {
          applyMapRunEvents(batch);
        }
      },
    });
    const turnEnds = createTurnEndWatch();
    // why: the open room's detail carries every crewmate's full prompt, about 290 KB on a large crew, so it is read only when an event changes something the lighter reads do not carry
    const detailSync = createDetailRefreshScheduler({
      refresh: () => {
        const curMissionId = desiredMissionIdRef.current;
        if (curMissionId) {
          void refreshMissionDetail(curMissionId);
        }
      },
    });

    /**
     * Reads everything again that may have changed while events were missed.
     * why: the daemon sends saved events again after a gap, but not live statuses, and not when the gap was too long
     */
    const reloadAfterGap = () => {
      lastResyncAt = performance.now();
      // why: anything still queued predates the reload below and must not land after it
      runStateBatcher.flush();
      turnEnds.clear();
      forgetWholeCrews();
      forgetHeldCrews();
      captainViews.markStale(null);
      chatReader.missed("messages");
      chatReader.missed("cards");
      void refreshWorkspace();
      void refreshSkills();
      void refreshSandboxes();
      if (missionsRef.current.some((m) => m.hillclimb_enabled)) {
        void refreshDefaultRoleRouting();
      }
      const curMissionId = desiredMissionIdRef.current;
      if (curMissionId) {
        void refreshActiveRoom(curMissionId, activeWorkerIdRef.current);
        void refreshMissionWorkspace(curMissionId);
      }
      const curPeer = activePeerConvoRef.current;
      if (curPeer) {
        void refreshPeerConvo(curPeer);
      }
      if (viewModeRef.current === "map") {
        setChatRevision((n) => n + 1);
        void refreshTopology();
      }
    };
    // why: a daemon that is behind says so again and again, and each reload would only put it further behind
    const reloadAfterGapSoon = once(reloadAfterGap, () =>
      Math.max(0, RESYNC_MIN_GAP_MS - (performance.now() - lastResyncAt)),
    );

    es.onopen = () => {
      if (lostBannerTimer !== null) {
        window.clearTimeout(lostBannerTimer);
        lostBannerTimer = null;
      }
      setSseConnected(true);
      setConnectionLost(false);
      sseLiveRef.current = true;
      lastEventAtRef.current = Date.now();
      if (!sseMissedEventsRef.current) {
        return;
      }
      sseMissedEventsRef.current = false;
      void verifyLiveUiVersion();
      // why: a daemon that came back may have been restarted with other keys in its environment
      void refreshSandboxDetect();
      reloadAfterGap();
    };
    es.onerror = () => {
      runStateBatcher.flush();
      eventFocus.lost();
      sseLiveRef.current = false;
      setSseConnected(false);
      sseMissedEventsRef.current = true;
      if (lostBannerTimer === null) {
        // why: wait briefly so a momentary blip does not flash the banner
        lostBannerTimer = window.setTimeout(() => setConnectionLost(true), 1000);
      }
      if (es.readyState === EventSource.CLOSED && reopenTimer === null) {
        // why: browsers stop retrying after an HTTP error response, for example an expired session
        reopenTimer = window.setTimeout(() => {
          void client
            .authStatus()
            .then(setAuth)
            .catch(() => {})
            .finally(() => setSseEpoch((n) => n + 1));
        }, 3000);
      }
    };

    // why: throttle fleet reads under 200-agent SSE bursts without touching auth/providers/pins/schedules/skills/usage, and read only the crews that changed
    const fleetSync = createFleetSyncScheduler({
      syncFleet: (req) => void calm.run(() => void refreshFleetCore(req)),
      syncMissionWorkers: (missionIds) =>
        void calm.run(() => void refreshMissionWorkers(missionIds)),
    });

    const refreshTopologySoon = once(
      () => {
        lastTopologySyncAt = Date.now();
        if (viewModeRef.current === "map") {
          setChatRevision((n) => n + 1);
          void refreshTopology();
        }
      },
      () => {
        const elapsed = Date.now() - lastTopologySyncAt;
        return elapsed >= 4000 ? 400 : 4000 - elapsed;
      },
    );
    const scheduleTopologyRefresh = () => {
      if (viewModeRef.current === "map") {
        refreshTopologySoon();
      }
    };

    const scheduleActiveChatRefresh = (reach: ChatReach) => {
      if (reach !== "tail") {
        chatReach = reach;
      }
      if (chatTimer !== null) {
        return;
      }
      chatTimer = window.setTimeout(() => {
        chatTimer = null;
        const nextReach = chatReach;
        chatReach = "tail";
        const curMissionId = desiredMissionIdRef.current;
        if (curMissionId) {
          void refreshActiveChatOnly(curMissionId, activeWorkerIdRef.current, nextReach);
        }
      }, 180);
    };

    /** The open room with the name of whoever it belongs to, or null while none is open. */
    const openRoomNow = () => {
      const missionId = desiredMissionIdRef.current;
      if (!missionId) {
        return null;
      }
      const workerId = activeWorkerIdRef.current;
      const agentName = workerId
        ? workersByMissionRef.current.get(missionId)?.find((w) => w.id === workerId)?.name
        : missionsRef.current.find((m) => m.id === missionId)?.captain_name;
      return { missionId, workerId, agentName: agentName ?? null };
    };

    const scheduleActiveDetailRefresh = (delayMs = 400) => {
      detailSync.soon(delayMs);
    };

    const schedulePeerRefresh = () => {
      if (peerTimer !== null) {
        return;
      }
      peerTimer = window.setTimeout(() => {
        peerTimer = null;
        const curPeer = activePeerConvoRef.current;
        if (curPeer) {
          void refreshPeerConvo(curPeer);
        }
      }, 220);
    };

    const onProjectEvent = () => {
      fleetSync.requestFleet(true);
      scheduleTopologyRefresh();
    };

    /** The Captains and crewmates that events brought and the console does not show yet. */
    const arrivedMissions = new Map<string, Mission>();
    const arrivedWorkers = new Map<string, Worker>();
    const showArrivedRows = () => {
      if (arrivedMissions.size === 0 && arrivedWorkers.size === 0) {
        return;
      }
      lastRowPatchAt = performance.now();
      const newMissions = Array.from(arrivedMissions.values());
      const newWorkers = Array.from(arrivedWorkers.values());
      arrivedMissions.clear();
      arrivedWorkers.clear();
      if (newMissions.length > 0) {
        setMissions((prev) => patchMissions(prev, newMissions));
        if (desiredMissionIdRef.current === null) {
          setSelectedMissionId(newMissions[0]!.id);
        }
      }
      if (newWorkers.length > 0) {
        setWorkersByMission((prev) => patchWorkers(prev, newWorkers));
      }
    };
    // why: a row that changed redraws the console and not only itself, so a fleet that starts and stops all the time is drawn a few times a second
    const showArrivedRowsSoon = once(showArrivedRows, () =>
      Math.max(0, ROW_PATCH_GAP_MS - (performance.now() - lastRowPatchAt)),
    );

    /** Takes the row an event brought. Returns false when it brought none, or not all that changed. */
    const takeRow = (ev: SseEventPayload | null, kind: string): boolean => {
      if (ev?.worker && kind.startsWith("worker.")) {
        const { worker } = ev;
        workerPatches.note(worker, ++missionDetailSeqCounterRef.current);
        arrivedWorkers.set(worker.id, worker);
        if (isFinishedWorker(worker)) {
          forgetWorkerRunState(worker.id);
        }
        // why: a crewmate that moves takes its own crew along, and the event brings only the crewmate
        return (
          kind !== "worker.reassigned" ||
          !workersByMissionRef.current
            .get(worker.mission_id)
            ?.some((w) => w.parent_worker_id === worker.id)
        );
      }
      if (ev?.mission && kind.startsWith("mission.")) {
        missionPatches.note(ev.mission, ++missionDetailSeqCounterRef.current);
        arrivedMissions.set(ev.mission.id, ev.mission);
        return true;
      }
      if (kind === "worker.destroyed" && ev?.worker_id) {
        workerPatches.drop(ev.worker_id);
        arrivedWorkers.delete(ev.worker_id);
      } else if (kind === "mission.deleted" && ev?.mission_id) {
        missionPatches.drop(ev.mission_id);
        arrivedMissions.delete(ev.mission_id);
      }
      return false;
    };

    const onMissionOrWorkerEvent: LiveEventHandler = (ev, kind) => {
      const carriesRow = takeRow(ev, kind);
      if (!carriesRow) {
        // why: the read asked for here is newer than the rows still waiting, so they must not land after it
        showArrivedRows();
        fleetSync.noteMissionOrWorkerEvent(kind, ev?.mission_id);
      }
      // why: the row, or the crew read above, already brings the crew; most crewmate events change nothing else
      const need = detailNeedForEvent(kind, carriesRow);
      if (need !== "none") {
        captainViews.markStale(ev?.mission_id ?? null, "detail");
      }
      if (!ev?.mission_id || ev.mission_id === desiredMissionIdRef.current) {
        if (need === "now") {
          scheduleActiveDetailRefresh(350);
        } else if (need === "paced") {
          detailSync.paced();
        }
      }
      scheduleTopologyRefresh();
    };

    // why: an open question changes only the counts the Captain list carries, never a crew
    const onInboxEvent = () => {
      fleetSync.requestMissions();
    };

    const onChatEvent: LiveEventHandler = (ev, kind) => {
      const evMissionId = ev?.mission_id ?? null;
      const curPeer = activePeerConvoRef.current;
      if (
        curPeer &&
        (!evMissionId ||
          evMissionId === curPeer.sender.missionId ||
          evMissionId === curPeer.receiver.missionId)
      ) {
        schedulePeerRefresh();
      }
      if (viewModeRef.current === "map") {
        scheduleTopologyRefresh();
      }
      const what = kind === "card.updated" ? "cards" : "messages";
      const reach = kind === "card.updated" ? "cards" : "tail";
      // why: the answer to a send brings the message itself, so the event about it asks for nothing
      const isOwnEcho = sentEchoes.take(ev);
      if (!ev?.rooms) {
        if (isOwnEcho) {
          return;
        }
        // why: most messages of a busy fleet go to rooms nobody is looking at, and those are read when they are opened
        chatReader.missed(what, () => true);
        const room = openRoomNow();
        if (room && chatEventTouchesRoom(ev, room)) {
          scheduleActiveChatRefresh(reach);
        }
        return;
      }
      for (const roomKey of ev.rooms) {
        const isOpen = roomKey === desiredRoomKeyRef.current;
        const message = messageInRoom(ev, roomKey);
        if (message && chatReader.add(roomKey, message)) {
          continue;
        }
        if (!isOwnEcho) {
          chatReader.missed(what, (key) => key === roomKey);
          if (isOpen) {
            scheduleActiveChatRefresh(reach);
          }
        }
      }
    };

    const onContextEvent: LiveEventHandler = (ev) => {
      const evMissionId = ev?.mission_id ?? null;
      captainViews.markStale(evMissionId, "detail");
      chatReader.missed(
        "messages",
        (key) => evMissionId === null || key.startsWith(`${evMissionId}:`),
      );
      if (evMissionId && evMissionId !== desiredMissionIdRef.current) {
        return;
      }
      scheduleActiveChatRefresh("tail");
      scheduleActiveDetailRefresh(300);
    };

    const onAgentState: LiveEventHandler = (ev) => {
      if (ev?.run_status && ev.mission_id) {
        const report: RunStateEvent = {
          missionId: ev.mission_id,
          workerId: ev.worker_id ?? null,
          status: ev.run_status,
        };
        const turnEnded = turnEnds.note(
          report,
          report.workerId === null
            ? getCaptainRunState(report.missionId)
            : getWorkerRunState(report.workerId),
        );
        // why: the row of whoever the open room belongs to changes when its turn ends, and no other event says so
        if (turnEnded) {
          if (report.workerId === null) {
            captainViews.markStale(report.missionId, "detail");
          } else {
            workerTurnEndAtRef.current.set(report.workerId, performance.now());
          }
          if (
            report.missionId === desiredMissionIdRef.current &&
            (report.workerId === null || report.workerId === activeWorkerIdRef.current)
          ) {
            scheduleActiveDetailRefresh(TURN_END_DETAIL_DELAY_MS);
          }
        }
        runStateBatcher.push(report);
        return;
      }
      // fallback for older daemons that omit run_status in agent.state SSE payloads
      if (viewModeRef.current === "map") {
        scheduleTopologyRefresh();
        return;
      }
      if (!ev?.mission_id || ev.mission_id === desiredMissionIdRef.current) {
        scheduleActiveDetailRefresh(800);
      }
    };

    const onWorkspaceUpdated: LiveEventHandler = (ev) => {
      captainViews.markStale(ev?.mission_id ?? null, "workspace");
      if (ev?.mission_id && ev.mission_id !== desiredMissionIdRef.current) {
        return;
      }
      refreshOpenWorkspaceSoon();
    };
    const refreshOpenWorkspaceSoon = once(
      () => {
        const curMissionId = desiredMissionIdRef.current;
        if (curMissionId && !captainViews.isFresh(curMissionId, "workspace")) {
          void refreshMissionWorkspace(curMissionId);
        }
        scheduleTopologyRefresh();
      },
      () => {
        const listedAt = wsLastFetchAtRef.current.get(desiredMissionIdRef.current ?? "") ?? 0;
        return Math.max(WORKSPACE_SETTLE_MS, listedAt + WORKSPACE_MIN_GAP_MS - Date.now());
      },
    );

    const onPinsChanged = once(() => void refreshPins(), 200);

    const onProgressChanged: LiveEventHandler = (ev) => {
      captainViews.markStale(ev?.mission_id ?? null, "progress", "roleRouting");
      if (ev?.mission_id && ev.mission_id !== desiredMissionIdRef.current) {
        return;
      }
      refreshOpenProgressSoon();
    };
    const refreshOpenProgressSoon = once(() => {
      const curMissionId = desiredMissionIdRef.current;
      if (curMissionId) {
        void refreshMissionProgress(curMissionId);
        void refreshMissionRoleRouting(curMissionId);
      }
    }, 120);

    const onRoleRoutingUpdated: LiveEventHandler = (ev) => {
      // why: an event about no Captain is about the global roles, which reach every Captain without its own
      const about = ev?.mission_id ?? null;
      captainViews.markStale(about, "roleRouting");
      if (!about) {
        void refreshDefaultRoleRouting();
      }
      const curMissionId = desiredMissionIdRef.current;
      if (curMissionId && (!about || about === curMissionId)) {
        void refreshMissionRoleRouting(curMissionId);
      }
    };

    const onSchedulesChanged = once(() => void refreshSchedules(), 250);
    const onSkillsUpdated = once(() => void refreshSkills(), 300);
    // why: a proposal changes no skill until it is approved, and then an event of its own says so; only the Skills page reads proposals
    const onSkillProposalChanged = once(() => setSkillsRevision((n) => n + 1), 300);
    const onUsageUpdated = once(() => void refreshPlanUsage(), 250);
    const onSandboxProfilesChanged = once(() => void refreshSandboxProfiles(), 250);
    // why: every turn in a VM reports its state, so a busy crew is read at most once per gap, not once per event
    const onSandboxInstancesChanged = once(
      () => {
        lastSandboxInstancesSyncAt = Date.now();
        void refreshSandboxInstances();
      },
      () => {
        const elapsed = Date.now() - lastSandboxInstancesSyncAt;
        return elapsed >= SANDBOX_INSTANCE_SYNC_MIN_GAP_MS
          ? 250
          : SANDBOX_INSTANCE_SYNC_MIN_GAP_MS - elapsed;
      },
    );

    const handlers = new Map<string, LiveEventHandler>();
    const on = (handler: LiveEventHandler, ...kinds: readonly string[]) => {
      for (const kind of kinds) {
        handlers.set(kind, handler);
      }
    };
    on(
      onMissionOrWorkerEvent,
      "mission.created",
      "mission.updated",
      "missions.reordered",
      "mission.deleted",
      "mission.profile_updated",
      "worker.spawned",
      "worker.reassigned",
      "worker.profile_updated",
      "worker.queued",
      "worker.running",
      "worker.needs_human",
      "worker.ready_for_review",
      "worker.merged",
      "worker.aborted",
      "worker.failed",
      "worker.destroyed",
    );
    on(
      onProjectEvent,
      "project.created",
      "project.updated",
      "projects.reordered",
      "project.deleted",
    );
    on(
      onChatEvent,
      "chat.message",
      "chat.reply",
      "card.posted",
      "card.updated",
    );
    on(
      onProgressChanged,
      "progress.updated",
      "progress.cleared",
    );
    on(
      onRoleRoutingUpdated,
      "role_routing.updated",
    );
    on(
      onContextEvent,
      "context.compacted",
      "context.cleared",
    );
    on(
      onInboxEvent,
      "inbox.asked",
      "inbox.answered",
      // the name an answered question went by before `inbox.answered`
      "inbox.replied",
    );
    on(
      onSchedulesChanged,
      "schedule.created",
      "schedule.updated",
      "schedule.fired",
      "schedule.deleted",
    );
    on(
      onSkillsUpdated,
      "skill.created",
      "skill.updated",
      "skill.deleted",
      "skill.attached",
      "skill.detached",
      "skill.pulled",
    );
    on(
      onSkillProposalChanged,
      "skill.proposal.created",
      "skill.proposal.approved",
      "skill.proposal.rejected",
      "skill.proposal.superseded",
    );
    on(
      onWorkspaceUpdated,
      "workspace.updated",
    );
    on(
      onAgentState,
      "agent.state",
    );
    on(
      onPinsChanged,
      "pin.created",
      "pin.updated",
      "pin.deleted",
    );
    on(
      onUsageUpdated,
      "usage.updated",
    );
    on(
      onSandboxProfilesChanged,
      "sandbox.profile.created",
      "sandbox.profile.updated",
      "sandbox.profile.deleted",
    );
    on(
      onSandboxInstancesChanged,
      "sandbox.instance.created",
      "sandbox.instance.updated",
      "sandbox.instance.destroyed",
    );
    deliverEvents(es, handlers, (run) => {
      lastEventAtRef.current = Date.now();
      rooms.batch(run);
      if (arrivedMissions.size > 0 || arrivedWorkers.size > 0) {
        showArrivedRowsSoon();
      }
    });
    es.addEventListener("ready", (e) => {
      lastEventAtRef.current = Date.now();
      eventFocus.ready(parseEventData<StreamReadyPayload>(e)?.stream_id ?? null, openedFor);
    });
    es.addEventListener("resync", reloadAfterGapSoon);

    return () => {
      if (lostBannerTimer !== null) {
        window.clearTimeout(lostBannerTimer);
      }
      if (reopenTimer !== null) {
        window.clearTimeout(reopenTimer);
      }
      fleetSync.dispose();
      if (chatTimer !== null) {
        window.clearTimeout(chatTimer);
      }
      detailSync.dispose();
      if (peerTimer !== null) {
        window.clearTimeout(peerTimer);
      }
      calm.dispose();
      sseLiveRef.current = false;
      eventFocus.lost();
      es.close();
      runStateBatcher.dispose();
      setSseConnected(false);
    };
  }, [
    auth?.authenticated,
    client,
    daemonConfig.kind,
    sseEpoch,
    refreshWorkspace,
    refreshActiveRoom,
    refreshFleetCore,
    refreshMissionWorkers,
    refreshSchedules,
    refreshSkills,
    refreshActiveChatOnly,
    refreshMissionDetail,
    refreshMissionProgress,
    refreshMissionRoleRouting,
    refreshDefaultRoleRouting,
    refreshMissionWorkspace,
    refreshPins,
    refreshPlanUsage,
    refreshTopology,
    refreshPeerConvo,
    refreshSandboxes,
    refreshSandboxProfiles,
    refreshSandboxInstances,
    forgetWholeCrews,
    captainViews,
    chatReader,
    eventFocus,
    missionPatches,
    rooms,
    sentEchoes,
    setSelectedMissionId,
    workerPatches,
  ]);

  // why: the daemon sends every word of the crew on screen, and of the others only who starts and who stops
  useEffect(() => eventFocus.show(selectedMissionId), [eventFocus, selectedMissionId]);

  const selectedMission = useMemo(
    () => missions.find((m) => m.id === selectedMissionId) ?? null,
    [missions, selectedMissionId],
  );

  const selectedProject = useMemo(
    () =>
      selectedMission?.project_id
        ? projects.find((p) => p.id === selectedMission.project_id) ?? null
        : null,
    [projects, selectedMission],
  );

  const {
    missionWorkers,
    activeWorker,
    captains: captainRefs,
    missionCrew,
    breadcrumbs,
  } = useRoomPeople(missions, workersByMission, selectedMissionId, activeWorkerId);

  // why: another tab, the CLI, or an agent can remove the open crewmate, and its room id must not leak into the Captain room
  const lastActiveWorkerRef = useRef<Worker | null>(null);
  useEffect(() => {
    if (!activeWorkerId || activeWorker) {
      lastActiveWorkerRef.current = activeWorker;
      return;
    }
    const removed = lastActiveWorkerRef.current;
    if (removed?.id !== activeWorkerId) {
      return;
    }
    const parentId = removed.parent_worker_id;
    setActiveWorkerId(parentId && missionWorkers.some((w) => w.id === parentId) ? parentId : null);
  }, [activeWorkerId, activeWorker, missionWorkers]);

  // why: lists and events leave prompts out, since they can be many pages each; a crewmate's own is read when its room is opened
  const openWorkerNeedsPrompt = activeWorker !== null && activeWorker.prompt.length === 0;
  const openWorkerId = activeWorker?.id ?? null;
  useEffect(() => {
    if (
      !auth?.authenticated ||
      !selectedMissionId ||
      openWorkerId === null ||
      !openWorkerNeedsPrompt ||
      hydratedWorkerPromptIdsRef.current.has(openWorkerId)
    ) {
      return;
    }
    const missionId = selectedMissionId;
    hydratedWorkerPromptIdsRef.current.add(openWorkerId);
    const readPrompt = async (): Promise<string> => {
      if (!lacksWorkerReadRef.current) {
        try {
          return (await client.getWorker(openWorkerId)).worker.prompt;
        } catch (eObj) {
          if (!isUnknownRoute(eObj)) {
            throw eObj;
          }
          // why: 405 is an older daemon that has no such read at all, while 404 may be this one crewmate
          lacksWorkerReadRef.current = !isNotFound(eObj);
        }
      }
      const res = await client.listWorkers(missionId);
      return res.workers.find((w) => w.id === openWorkerId)?.prompt ?? "";
    };
    void readPrompt().then(
      (prompt) => setWorkersByMission((prev) => withPrompt(prev, missionId, openWorkerId, prompt)),
      // the next time the room is opened it is asked for again
      () => void hydratedWorkerPromptIdsRef.current.delete(openWorkerId),
    );
  }, [auth?.authenticated, selectedMissionId, openWorkerId, openWorkerNeedsPrompt, client]);

  useEffect(() => {
    const timer = window.setTimeout(() => {
      const keeps = (w: Worker) =>
        rooms.isKept(roomKeyOf({ missionId: w.mission_id, workerId: w.id }));
      for (const crew of workersByMissionRef.current.values()) {
        for (const w of crew) {
          if (!keeps(w)) {
            hydratedWorkerPromptIdsRef.current.delete(w.id);
          }
        }
      }
      setWorkersByMission((prev) => dropPrompts(prev, keeps));
    }, PROMPT_DROP_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [desiredRoomKey, rooms]);

  /**
   * Reads a room that is likely to be opened next: what is missing from its messages, and the benchmarks
   * and roles of a Captain in Hillclimb. `isNext` says that its row is under the pointer, and then it is
   * read whole, so the click that follows finds nothing left to ask for.
   */
  const warmRoom = useCallback(
    async (roomKey: string, isNext = false) => {
      if (roomKey === desiredRoomKeyRef.current) {
        return;
      }
      const split = roomKey.indexOf(":");
      const missionId = roomKey.slice(0, split);
      const workerId = roomKey.slice(split + 1);
      const isCaptain = workerId === "captain";
      await Promise.all([
        chatReader.isCurrent(roomKey)
          ? undefined
          : refreshActiveChatOnly(
              missionId,
              isCaptain ? null : workerId,
              chatReader.reachOnOpen(roomKey),
              CHAT_WARM_SIZE,
            ),
        isCaptain &&
        (isNext || missionsRef.current.find((m) => m.id === missionId)?.hillclimb_enabled)
          ? readHillclimb(missionId)
          : undefined,
        isNext && isCaptain && sseLiveRef.current && captainViews.isMissing(missionId, "detail")
          ? refreshMissionDetail(missionId)
          : undefined,
      ]);
    },
    [captainViews, chatReader, readHillclimb, refreshActiveChatOnly, refreshMissionDetail],
  );

  const isAuthenticated = auth?.authenticated ?? false;
  useEffect(
    () => (isAuthenticated ? watchRoomRows(document, (key) => void warmRoom(key, true)) : undefined),
    [isAuthenticated, warmRoom],
  );

  const hasCaptains = missions.length > 0;
  useEffect(() => {
    if (!isAuthenticated || !hasCaptains) {
      return;
    }
    let stopped = false;
    const timer = window.setTimeout(() => {
      const captains = captainsToWarm(missionsRef.current, desiredMissionIdRef.current);
      void warmInTurn(
        captains.map((missionId) => roomKeyOf({ missionId, workerId: null })),
        warmRoom,
        // why: rooms the reader has been in are worth more than ones they may open, so those are never pushed out for these
        () => stopped || rooms.bytes > ROOM_STORE_LIMITS.totalBytes / 2,
      );
    }, WARM_AFTER_BOOT_MS);
    return () => {
      stopped = true;
      window.clearTimeout(timer);
    };
  }, [isAuthenticated, hasCaptains, rooms, warmRoom]);

  // why: this is all the console itself needs to know of the live statuses, and it changes only when the fleet goes from idle to busy or back
  const fleetBusy = useAnyAgentBusy();
  const mapBusy = useMapAnyBusy();
  const anyAgentBusy = fleetBusy || mapBusy;

  useEffect(() => {
    if (!auth?.authenticated) {
      return;
    }
    const isLiveSse = sseConnected && daemonConfig.kind !== "remote";
    if (viewMode === "map") {
      if (isLiveSse && !anyAgentBusy) {
        return;
      }
      const intervalMs = isLiveSse ? 10_000 : 4_000;
      const timer = window.setInterval(() => {
        setChatRevision((n) => n + 1);
        void refreshTopology();
      }, intervalMs);
      return () => window.clearInterval(timer);
    }
    if (!anyAgentBusy && !activePeerConvo) {
      return;
    }
    if (isLiveSse) {
      // why: events bring every change on their own; only when a busy fleet has been silent for long is anything read again
      const timer = window.setInterval(() => {
        if (Date.now() - lastEventAtRef.current < EVENTS_QUIET_MS) {
          return;
        }
        if (anyAgentBusy) {
          void refreshFleetCore();
          const curMissionId = desiredMissionIdRef.current;
          if (curMissionId) {
            void refreshMissionDetail(curMissionId);
          }
        }
        const curPeer = activePeerConvoRef.current;
        if (curPeer) {
          void refreshPeerConvo(curPeer);
        }
      }, 20_000);
      return () => window.clearInterval(timer);
    }
    const timer = window.setInterval(() => {
      if (anyAgentBusy) {
        setChatRevision((n) => n + 1);
        void refreshFleetCore();
        const curMissionId = desiredMissionIdRef.current;
        if (curMissionId) {
          void refreshActiveRoom(curMissionId, activeWorkerIdRef.current);
        }
      }
      const curPeer = activePeerConvoRef.current;
      if (curPeer) {
        void refreshPeerConvo(curPeer);
      }
    }, 3_000);
    return () => window.clearInterval(timer);
  }, [
    auth?.authenticated,
    sseConnected,
    daemonConfig.kind,
    viewMode,
    anyAgentBusy,
    activePeerConvo,
    refreshFleetCore,
    refreshMissionDetail,
    refreshActiveRoom,
    refreshTopology,
    refreshPeerConvo,
  ]);

  // why: a Captain can be deleted elsewhere while its conversation is open, leaving nothing to show or reply to
  useEffect(() => {
    if (
      activePeerConvo &&
      missions.length > 0 &&
      [activePeerConvo.sender, activePeerConvo.receiver].some(
        (side) => !missions.some((m) => m.id === side.missionId),
      )
    ) {
      setActivePeerConvo(null);
    }
  }, [activePeerConvo, missions]);

  const spawnParentWorker = useMemo(
    () => (spawnParentId ? missionWorkers.find((w) => w.id === spawnParentId) ?? null : null),
    [missionWorkers, spawnParentId],
  );

  // why: the room header gets plain strings, so a VM list that was read again without a change redraws nothing
  const roomSandbox = useKeyedMemo(
    desiredRoomKey,
    () =>
      describeRoomSandbox({
        mission: selectedMission,
        worker: activeWorker,
        project: selectedProject,
        profiles: sandboxProfiles,
        instances: sandboxInstances,
        detect: sandboxDetect,
      }),
    [
      selectedMission,
      activeWorker,
      selectedProject,
      sandboxProfiles,
      sandboxInstances,
      sandboxDetect,
    ],
  );
  // why: every provider has a plan entry once usage has been read, so an empty list means the accounts are not known yet
  const sandboxAccounts = useMemo(
    () => (planUsage.length > 0 ? planUsage.flatMap((p) => p.accounts) : undefined),
    [planUsage],
  );
  // why: where an account keeps its CLI login follows how it is connected, so what the daemon found is read again when that changes, and not each time a usage number moves
  const sandboxLoginSeats = useMemo(
    () =>
      sandboxAccounts
        ? sandboxAccounts
            .map((account) =>
              [
                account.id,
                account.provider,
                account.enabled,
                account.has_secret,
                account.env_var_name,
                account.config_dir,
                account.cli_command ?? "",
              ].join("\u0001"),
            )
            .join("\u0002")
        : null,
    [sandboxAccounts],
  );
  const sandboxLoginSeatsRef = useRef<string | null>(null);
  useEffect(() => {
    const before = sandboxLoginSeatsRef.current;
    sandboxLoginSeatsRef.current = sandboxLoginSeats;
    if (auth?.authenticated && before !== null && sandboxLoginSeats !== null && before !== sandboxLoginSeats) {
      void refreshSandboxDetect();
    }
  }, [auth?.authenticated, sandboxLoginSeats, refreshSandboxDetect]);
  const roomAgentProvider = activeWorker ? activeWorker.provider : selectedMission?.captain_provider;
  const roomAgentAccountId = activeWorker ? activeWorker.account_id : selectedMission?.account_id;
  // why: what stands between this room's agent and its VM is said before the first message, not after a turn has failed on it
  const roomSandboxNotes = useKeyedMemo(desiredRoomKey, (): readonly SandboxRoomNote[] => {
    if (roomSandbox.placement !== "microvm" || !roomSandbox.provider) {
      return EMPTY_SANDBOX_ROOM_NOTES;
    }
    const notes: SandboxRoomNote[] = [];
    if (roomAgentProvider && sandboxAccounts) {
      // why: a profile that copies this machine's CLI login into its VMs signs such an account in there, so the room must not warn that it cannot
      const roomProfile = sandboxProfiles.find((profile) => profile.id === roomSandbox.profileId);
      const account = sandboxAgentAccountNote(
        { provider: roomAgentProvider, accountId: roomAgentAccountId },
        sandboxAccounts,
        roomSandbox.provider,
        {
          sync: roomProfile ? readSandboxCliLoginSync(roomProfile.extra_config_json) : undefined,
          logins: sandboxDetect?.cli_logins,
        },
      );
      if (account) {
        // why: this is what is known about the account before a turn, not a turn that failed, so it warns and does not alarm
        notes.push({
          key: "account",
          tone: "warn",
          label: account.pill,
          text: `${account.text} ${account.fix}`,
        });
      }
    }
    if (roomSandbox.solo) {
      notes.push({ key: "solo", tone: "muted", label: "Solo mode", text: SANDBOX_SOLO_MODE_TEXT });
    }
    return notes.length > 0 ? notes : EMPTY_SANDBOX_ROOM_NOTES;
  }, [
    roomSandbox,
    roomAgentProvider,
    roomAgentAccountId,
    sandboxAccounts,
    sandboxProfiles,
    sandboxDetect,
  ]);
  const sandboxLoadError = sandboxProfilesError ?? sandboxInstancesError;
  const sandboxesInUse = sandboxProfiles.length > 0 || sandboxInstances.length > 0;
  // why: only Settings and Hillclimb rooms show the global roles. They are read once for all rooms, and events keep them current, so going from room to room reads nothing
  const settingsShowRoles = settingsOpen && settingsSection === "defaults";
  const hasHillclimbRoom = missions.some((m) => m.hillclimb_enabled);
  useEffect(() => {
    if (auth?.authenticated && (settingsShowRoles || hasHillclimbRoom)) {
      void refreshDefaultRoleRouting();
    }
  }, [auth?.authenticated, settingsShowRoles, hasHillclimbRoom, refreshDefaultRoleRouting]);

  const sandboxSettingsVisible = settingsOpen && settingsSection === "sandboxes";

  const openSandboxControls = useCallback(() => setSandboxControlsOpen(true), []);
  const closeSandboxControls = useCallback(() => setSandboxControlsOpen(false), []);

  // why: the controls belong to one room, so they close when the room changes or its Captain is removed
  useEffect(() => {
    if (sandboxControlsOpen) {
      setSandboxControlsOpen(false);
    }
  }, [desiredRoomKey]);

  // why: opening either sandbox view reads the lists again; a probe sends no live event, and some consoles get none at all
  useEffect(() => {
    if (!auth?.authenticated) {
      return;
    }
    if (sandboxSettingsVisible) {
      void refreshSandboxes();
      // why: a program installed or signed in since the last look is found when the page opens; the dialogs opened from it then reuse this one reading
      void refreshSandboxDetect();
    } else if (sandboxControlsOpen) {
      void refreshSandboxProfiles();
      void refreshSandboxInstances();
    }
  }, [
    auth?.authenticated,
    sandboxSettingsVisible,
    sandboxControlsOpen,
    refreshSandboxes,
    refreshSandboxDetect,
    refreshSandboxProfiles,
    refreshSandboxInstances,
  ]);

  useEffect(() => {
    if (!auth?.authenticated) {
      return;
    }
    const isLiveSse = sseConnected && daemonConfig.kind !== "remote";
    if (isLiveSse || !(sandboxesInUse || sandboxSettingsVisible || sandboxControlsOpen)) {
      return;
    }
    const timer = window.setInterval(() => {
      if (document.visibilityState === "hidden") {
        return;
      }
      void refreshSandboxProfiles();
      void refreshSandboxInstances();
    }, SANDBOX_POLL_INTERVAL_MS);
    return () => window.clearInterval(timer);
  }, [
    auth?.authenticated,
    sseConnected,
    daemonConfig.kind,
    sandboxesInUse,
    sandboxSettingsVisible,
    sandboxControlsOpen,
    refreshSandboxProfiles,
    refreshSandboxInstances,
  ]);

  const saveSandboxPolicy = useCallback(
    async (missionId: string, policy: MissionSandboxPolicy) => {
      const updated = await client.updateSandboxPolicy(missionId, policy);
      setMissions((prev) => prev.map((m) => (m.id === updated.id ? updated : m)));
    },
    [client],
  );

  const handleAssignCaptainSandbox = useCallback(
    async (missionId: string, profileId: string | null, from?: string) => {
      const policy = missions.find((m) => m.id === missionId)?.sandbox_policy;
      if (from && policy?.mode === "on") {
        const target = sandboxProfiles.find((p) => p.id === profileId) ?? null;
        return saveSandboxPolicy(missionId, movePoolProfile(policy, from, target));
      }
      const updated = await client.updateMission(missionId, { sandbox_profile_id: profileId });
      setMissions((prev) => prev.map((m) => (m.id === updated.id ? updated : m)));
    },
    [client, missions, sandboxProfiles, saveSandboxPolicy],
  );

  const handleAssignWorkerSandbox = useCallback(
    async (workerId: string, profileId: string | null) => {
      const updated = await client.updateWorkerSandbox(workerId, profileId);
      const nextProfileId = updated.sandbox_profile_id ?? null;
      // why: only the assignment is taken from the answer, so the crewmate's prompt and live counters stay as loaded
      setWorkersByMission((prev) => {
        const list = prev.get(updated.mission_id);
        if (!list) {
          return prev;
        }
        const next = new Map(prev);
        next.set(
          updated.mission_id,
          list.map((w) => (w.id === updated.id ? { ...w, sandbox_profile_id: nextProfileId } : w)),
        );
        return next;
      });
    },
    [client],
  );

  const handleUpdateProjectSandbox = useCallback(
    async (projectId: string, profileId: string | null) => {
      const updated = await client.updateProject(projectId, { sandbox_profile_id: profileId });
      setProjects((prev) => prev.map((p) => (p.id === updated.id ? updated : p)));
    },
    [client],
  );

  const pinnedMessageIds = useMemo(() => {
    const ids = new Set<string>();
    for (const pin of pins) {
      if (pin.source_message_id) {
        ids.add(pin.source_message_id);
      }
    }
    return ids;
  }, [pins]);

  const activeScheduleCount = useMemo(
    () => schedules.filter((s) => s.status === "active").length,
    [schedules],
  );

  const roomPinCount = useMemo(() => {
    if (!selectedMissionId) {
      return 0;
    }
    let count = 0;
    for (const pin of pins) {
      if (isPinInRoom(pin, selectedMissionId, activeWorkerId)) {
        count += 1;
      }
    }
    return count;
  }, [pins, selectedMissionId, activeWorkerId]);

  const roomTimerMeta = useMemo(() => {
    if (!selectedMissionId) {
      return { activeCount: 0, nextRunAt: null as number | null };
    }
    let activeCount = 0;
    let nextRunAt: number | null = null;
    for (const s of schedules) {
      if (s.status !== "active" || s.mission_id !== selectedMissionId) {
        continue;
      }
      if (activeWorkerId && s.worker_id !== activeWorkerId) {
        continue;
      }
      activeCount += 1;
      if (
        s.next_run_at !== null &&
        s.next_run_at > 0 &&
        (nextRunAt === null || s.next_run_at < nextRunAt)
      ) {
        nextRunAt = s.next_run_at;
      }
    }
    return { activeCount, nextRunAt };
  }, [schedules, selectedMissionId, activeWorkerId]);

  const roomAttachedSkills = useKeyedMemo(desiredRoomKey, () => {
    if (!selectedMissionId) {
      return [] as readonly SkillSummary[];
    }
    const projId = selectedProject?.id ?? null;
    return skills.filter((skill) => {
      if (skill.default_global) {
        return true;
      }
      return skill.attachments.some(
        (a) =>
          a.scope === "global" ||
          (projId !== null && a.scope === "project" && a.target_id === projId) ||
          (a.scope === "mission" && a.target_id === selectedMissionId) ||
          (activeWorkerId !== null && a.scope === "worker" && a.target_id === activeWorkerId),
      );
    });
  }, [skills, selectedProject]);

  const roomSkillNames = useKeyedMemo(
    desiredRoomKey,
    () => roomAttachedSkills.map((s) => s.name || s.slug),
    [roomAttachedSkills],
  );

  const openRoomPins = useCallback(() => {
    setSettingsOpen(false);
    setSchedulesOpen(false);
    setSkillsOpen(false);
    setPinsDisplayMode("modal");
    setPinsOpen(true);
  }, []);

  const togglePinsPage = useCallback(() => {
    setSettingsOpen(false);
    setSchedulesOpen(false);
    setSkillsOpen(false);
    setActivePeerConvo(null);
    setPinsDisplayMode("page");
    setPinsOpen(!pinsPageOpen);
  }, [pinsPageOpen]);

  useEffect(() => {
    function onPinsShortcut(e: globalThis.KeyboardEvent) {
      if (isTerminalKeyTarget(e.target)) {
        return;
      }
      if (!isAltShortcut(e, "p")) {
        return;
      }
      const target = e.target as HTMLElement | null;
      if (
        target?.closest("input, textarea, select") ||
        target?.isContentEditable ||
        document.querySelector('[aria-modal="true"]')
      ) {
        return;
      }
      e.preventDefault();
      togglePinsPage();
    }
    window.addEventListener("keydown", onPinsShortcut);
    return () => window.removeEventListener("keydown", onPinsShortcut);
  }, [togglePinsPage]);

  const clearPinDraft = useCallback(() => setPinDraft(null), []);
  const closePins = useCallback(() => setPinsOpen(false), []);

  const openRoomTimers = useCallback(() => {
    releaseFocus();
    setSettingsOpen(false);
    setPinsOpen(false);
    setSkillsOpen(false);
    setSchedulesDisplayMode("modal");
    setSchedulesOpenSeq((n) => n + 1);
    setSchedulesOpen(true);
    void refreshSchedules();
  }, [refreshSchedules]);

  const openRoomSkills = useCallback(() => {
    setSettingsOpen(false);
    setPinsOpen(false);
    setSchedulesOpen(false);
    setSkillsDisplayMode("modal");
    setSkillsOpen(true);
    void refreshSkills();
  }, [refreshSkills]);

  const openSettings = useCallback((sec: SettingsSection = "usage") => {
    setPinsOpen(false);
    setSchedulesOpen(false);
    setSkillsOpen(false);
    setSettingsSection(sec);
    setSettingsOpen(true);
  }, []);

  // why: the link sits inside dialogs, and Settings would open behind one that stayed up
  const openSandboxSettings = useCallback((request?: unknown) => {
    // why: some callers pass this straight to a click handler, so only a real request is taken as one
    const asked = request as Partial<SandboxSettingsRequest> | null | undefined;
    setSandboxEditRequest(
      asked && typeof asked === "object" && typeof asked.profileId === "string"
        ? { profileId: asked.profileId, focusInputId: asked.focusInputId }
        : null,
    );
    setNewCaptainOpen(false);
    setEditingCaptain(null);
    setNewProjectOpen(false);
    setNewProjectParentId(null);
    setEditingProject(null);
    setNewWorkerOpen(false);
    openSettings("sandboxes");
  }, [openSettings]);

  const handlePinChatMessage = useStableCallback((msg: ChatMessage) => {
    openRoomPins();
    setPinDraft({
      title: derivePinTitleFromMessage(msg.body, msg.sender_name),
      body: msg.body,
      scope: "mission",
      project_id: selectedProject?.id ?? null,
      mission_id: selectedMissionId,
      worker_id: activeWorkerId,
      source_message_id: msg.id,
      source_sender: msg.sender_name,
    });
  });

  async function handleAuthSubmit(e: FormEvent) {
    e.preventDefault();
    setAuthErr(null);
    try {
      if (auth && !auth.bootstrapped) {
        await client.bootstrap(authHandle.trim(), authPassword);
      }
      await client.login(authHandle.trim(), authPassword);
      setAuthPassword("");
      await refreshWorkspace();
    } catch (eObj) {
      setAuthErr(eObj instanceof Error ? eObj.message : "Authentication failed.");
    }
  }


  // why: the fleet was read without most finished crewmates; a view that looks them up fleet-wide reads them once as it opens
  useEffect(() => {
    if (!auth?.authenticated || !needsWholeFleetCrew) {
      return;
    }
    if (missionsRef.current.every((m) => wholeCrewMissionIdsRef.current.has(m.id))) {
      return;
    }
    void refreshFleetCore();
  }, [auth?.authenticated, needsWholeFleetCrew, refreshFleetCore]);
  const projectsRef = useRef(projects);
  projectsRef.current = projects;
  const missionWorkersRef = useRef(missionWorkers);
  missionWorkersRef.current = missionWorkers;
  const activeWorkerRef = useRef(activeWorker);
  activeWorkerRef.current = activeWorker;
  const selectedProjectRef = useRef(selectedProject);
  selectedProjectRef.current = selectedProject;
  const peerConvoReturnViewRef = useRef(peerConvoReturnView);
  peerConvoReturnViewRef.current = peerConvoReturnView;

  const handleBack = useCallback(() => {
    const cur = activeWorkerRef.current;
    if (!cur) {
      return;
    }
    setActiveWorkerId(cur.parent_worker_id);
  }, []);

  const dismissWorkspaceNotice = useCallback(() => setWorkspaceNotice(null), []);
  const dismissLoadErr = useCallback(() => setLoadErr(null), []);
  const handleFolderRevealed = useCallback(() => setFolderReveal(null), []);

  // why: a notice about one room's link means nothing in the next room; with none open, asking would still draw the whole console again
  useEffect(() => {
    if (workspaceNotice !== null) {
      setWorkspaceNotice(null);
    }
    if (folderReveal !== null) {
      setFolderReveal(null);
    }
  }, [noticeContextKey]);

  // why: before the console has loaded, the error is the daemon's state, and it is retried until it clears by itself
  const loadErrDismissible = loadErr !== null && !connectionLost && auth?.authenticated === true;
  const topNotice = workspaceNotice !== null ? "workspace" : loadErrDismissible ? "load" : null;
  useEffect(() => {
    if (topNotice === null) {
      return;
    }
    function onKey(e: globalThis.KeyboardEvent) {
      // why: a dialog on top owns Escape
      if (e.key !== "Escape" || e.isComposing || document.querySelector('[aria-modal="true"]')) {
        return;
      }
      // why: the notice is the newest thing on screen, so Escape takes it alone and leaves the file pane and the conversation behind it open
      e.preventDefault();
      e.stopImmediatePropagation();
      if (topNotice === "workspace") {
        setWorkspaceNotice(null);
      } else {
        setLoadErr(null);
      }
    }
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [topNotice]);

  /** Shows a folder of the open Captain's workspace in the Workspace list; an empty path shows the list itself. */
  const revealWorkspaceFolder = useCallback((missionId: string, path: string) => {
    setWorkspaceNotice(null);
    setRightRailCollapsed(false);
    setFolderReveal({ missionId, path });
  }, []);

  const handleOpenFileForMission = useCallback(
    async (missionId: string, rawPath: string) => {
      const path = cleanWorkspacePath(rawPath);
      if (path.length === 0) {
        return;
      }
      const seq = ++fileOpenSeqRef.current;
      const context = noticeContextKeyRef.current;
      /** False once a later click or another room has taken over, so this click has nothing left to say. */
      const stillAsked = () =>
        seq === fileOpenSeqRef.current && context === noticeContextKeyRef.current;
      const onScreen = () => missionId === desiredMissionIdRef.current;
      const listed = captainViews.get(missionId);
      setWorkspaceNotice(null);
      // why: a folder has no contents to open, and the list already shows this one, so go straight to it
      if (onScreen() && isListedWorkspaceFolder(path, listed.files, listed.folders)) {
        setFilePaneLoading(false);
        revealWorkspaceFolder(missionId, path);
        return;
      }
      setFilePaneLoading(true);
      try {
        const file = await client.readWorkspaceFile(missionId, path);
        if (seq === fileOpenSeqRef.current) {
          setOpenedFilePane(file);
        }
        return;
      } catch (eObj) {
        if (seq === fileOpenSeqRef.current) {
          setFilePaneLoading(false);
        }
        if (!stillAsked()) {
          return;
        }
        if (!saysNoFileThere(eObj)) {
          setWorkspaceNotice(describeOpenFailure(path, eObj));
          return;
        }
        // why: the daemon lists a folder among its parent's folders whether or not it holds anything, so this tells a folder from a path with nothing at it
        const isFolder = await client
          .listWorkspace(missionId, { dir: parentWorkspaceFolder(path) })
          .then(
            (res) => (res.folders ?? []).includes(path),
            () => false,
          );
        if (!stillAsked()) {
          return;
        }
        const captainName =
          missionsRef.current.find((m) => m.id === missionId)?.captain_name ?? "this Captain";
        if (isFolder && onScreen()) {
          revealWorkspaceFolder(missionId, path);
        } else if (isFolder) {
          setWorkspaceNotice(describeFolderElsewhere(path, captainName));
        } else {
          setWorkspaceNotice(describeMissingPath(path, captainName, onScreen()));
        }
        if (onScreen()) {
          // why: the list on screen was behind the disk: it lacked a folder that is there, or still showed a file that is gone
          void refreshMissionWorkspace(missionId);
        }
      } finally {
        if (seq === fileOpenSeqRef.current) {
          setFilePaneLoading(false);
        }
      }
    },
    [client, revealWorkspaceFolder, refreshMissionWorkspace],
  );

  const handleOpenFile = useCallback(
    async (path: string) => {
      const mid = desiredMissionIdRef.current;
      if (!mid) {
        return;
      }
      await handleOpenFileForMission(mid, path);
    },
    [handleOpenFileForMission],
  );

  const handleOpenWorkspaceFile = useCallback(
    (relPath: string) => {
      void handleOpenFile(relPath);
    },
    [handleOpenFile],
  );

  const resolveSelectedWorkspaceRawUrl = useKeyedMemo(
    selectedMissionId ?? "",
    () =>
      selectedMissionId
        ? (relPath: string) => client.workspaceFileRawUrl(selectedMissionId, relPath)
        : undefined,
    [client],
  );

  const handleUploadAttachment = useCallback(
    (missionId: string, file: File) => client.uploadWorkspaceAttachment(missionId, file),
    [client],
  );

  const handleExpandLeftRail = useCallback(() => setLeftRailCollapsed(false), []);
  const handleCollapseLeftRail = useCallback(() => setLeftRailCollapsed(true), []);
  const handleExpandRightRail = useCallback(() => setRightRailCollapsed(false), []);
  const handleCollapseRightRail = useCallback(() => setRightRailCollapsed(true), []);

  const openPeerConvo = useCallback(
    (target: PeerConvoTarget, fromView: "chat" | "map") => {
      setPeerConvoReturnView(fromView);
      if (fromView === "map") {
        setSelectedMissionId(target.receiver.missionId);
        setActiveWorkerId(target.receiver.workerId);
      }
      setActivePeerConvo(target);
      setViewMode("chat");
    },
    [],
  );

  const handleOpenChatPeerConvo = useCallback(
    (target: PeerConvoTarget) => openPeerConvo(target, "chat"),
    [openPeerConvo],
  );

  const handleOpenPlanUsage = useCallback(() => openSettings("usage"), [openSettings]);

  const handleOpenSettingsFromSidebar = useCallback(
    (sec?: SettingsSection) => openSettings(sec ?? "usage"),
    [openSettings],
  );

  const handleToggleTheme = useCallback(
    () => setTheme((t) => (t === "dark" ? "light" : "dark")),
    [],
  );

  const handleRefreshSystemUpdate = useCallback(() => {
    void checkSystemUpdate(true).catch(() => {});
  }, [checkSystemUpdate]);

  const handleSelectCaptain = useCallback((id: string) => {
    setPinsOpen(false);
    setSchedulesOpen(false);
    setSkillsOpen(false);
    setActivePeerConvo(null);
    setSelectedMissionId(id);
    setActiveWorkerId(null);
    if (viewModeRef.current === "map") {
      setPlaneFocusMissionId(id);
    }
  }, []);

  // why: "Open the Captain's room" is pressed inside Settings, and the room would stay hidden behind it
  const handleOpenCaptainFromSettings = useCallback(
    (id: string) => {
      setSettingsOpen(false);
      handleSelectCaptain(id);
    },
    [handleSelectCaptain],
  );

  const clearSandboxEditRequest = useCallback(() => setSandboxEditRequest(null), []);
  const clearAccountConnectRequest = useCallback(() => setAccountConnectRequest(null), []);

  // why: a room's sandbox dialog names the provider whose account cannot sign in inside a VM, so the way to its fix opens on that provider
  const openAccountsFromRoom = useCallback(
    (provider?: unknown) => {
      setAccountConnectRequest(
        PROVIDER_PLANS.find((plan) => plan.id === provider)?.id ?? null,
      );
      openSettings("usage");
    },
    [openSettings],
  );

  const handleChangeViewMode = useCallback(
    (mode: "chat" | "map") => {
      setPinsOpen(false);
      setSchedulesOpen(false);
      setSkillsOpen(false);
      setActivePeerConvo(null);
      setViewMode(mode);
      if (mode === "map") {
        void refreshTopology();
      }
    },
    [refreshTopology],
  );

  const handleToggleSchedules = useCallback(() => {
    setSettingsOpen(false);
    setPinsOpen(false);
    setSkillsOpen(false);
    setActivePeerConvo(null);
    setSchedulesDisplayMode("page");
    setSchedulesOpen((prev) => {
      const next = !prev;
      if (next) {
        void refreshSchedules();
      }
      return next;
    });
  }, [refreshSchedules]);

  const handleToggleSkills = useCallback(() => {
    setSettingsOpen(false);
    setPinsOpen(false);
    setSchedulesOpen(false);
    setActivePeerConvo(null);
    setSkillsDisplayMode("page");
    setSkillsOpen((prev) => {
      const next = !prev;
      if (next) {
        void refreshSkills();
      }
      return next;
    });
  }, [refreshSkills]);

  const handleOpenNewCaptain = useCallback((projId?: string | null) => {
    setNewCaptainProjectId(projId ?? projectsRef.current[0]?.id ?? null);
    setNewCaptainOpen(true);
  }, []);

  const handleOpenNewProject = useCallback((parentId?: string | null) => {
    setNewProjectParentId(parentId ?? null);
    setNewProjectOpen(true);
  }, []);

  const handleEditProject = useCallback((proj: Project) => setEditingProject(proj), []);

  const handleDeleteProjectFromSidebar = useCallback(
    async (projectId: string) => {
      await client.deleteProject(projectId);
      await refreshWorkspace();
      if (viewModeRef.current === "map") {
        await refreshTopology();
      }
    },
    [client, refreshWorkspace, refreshTopology],
  );

  const handleEditCaptain = useCallback((mission: Mission) => setEditingCaptain(mission), []);

  const handleMoveCaptain = useCallback(
    async (missionId: string, projectId: string | null) => {
      const updated = await client.updateMission(missionId, { project_id: projectId });
      setMissions((prev) => prev.map((m) => (m.id === updated.id ? updated : m)));
      await refreshFleetCore();
      if (viewModeRef.current === "map") {
        await refreshTopology();
      }
    },
    [client, refreshFleetCore, refreshTopology],
  );

  const handleDeleteCaptain = useCallback(
    async (missionId: string) => {
      await client.deleteMission(missionId);
      rooms.forget((roomKey) => roomKey.startsWith(`${missionId}:`));
      captainViews.forget(missionId);
      setActivePeerConvo((prev) =>
        prev && (prev.sender.missionId === missionId || prev.receiver.missionId === missionId)
          ? null
          : prev,
      );
      if (desiredMissionIdRef.current === missionId) {
        const remaining = missionsRef.current.filter((m) => m.id !== missionId);
        setSelectedMissionId(remaining[0]?.id ?? null);
        setActiveWorkerId(null);
      }
      await refreshWorkspace();
      if (viewModeRef.current === "map") {
        await refreshTopology();
      }
    },
    [client, refreshWorkspace, refreshTopology],
  );

  const handleRefreshUsageVoid = useCallback(() => {
    void handleRefreshLiveUsage();
  }, [handleRefreshLiveUsage]);

  const handleOpenBroadcast = useCallback(() => {
    setSettingsOpen(false);
    setBroadcastOpen(true);
  }, []);

  const handleSaveCrewDefaults = useCallback(
    async (payload: {
      readonly default_provider: WorkerDefaults["default_provider"];
      readonly default_model: string;
      readonly default_reasoning: WorkerDefaults["default_reasoning"];
      readonly allow_agent_override: boolean;
      readonly max_concurrent_workers: number;
    }) => {
      const proj = selectedProjectRef.current;
      if (proj) {
        const updated = await client.updateProjectWorkerDefaults(proj.id, payload);
        setProjects((prev) => prev.map((p) => (p.id === updated.id ? updated : p)));
      } else {
        const saved = await client.updateWorkerDefaults(payload);
        setWorkerDefaults(saved);
      }
      await refreshWorkspace();
    },
    [client, refreshWorkspace],
  );

  const handleResetProjectCrewDefaults = useMemo(
    () =>
      selectedProject
        ? async () => {
            const updated = await client.resetProjectWorkerDefaults(selectedProject.id);
            setProjects((prev) => prev.map((p) => (p.id === updated.id ? updated : p)));
            await refreshWorkspace();
          }
        : undefined,
    [client, selectedProject, refreshWorkspace],
  );

  const handleRefreshCurrentRoom = useCallback(
    () =>
      desiredMissionIdRef.current
        ? refreshActiveRoom(desiredMissionIdRef.current, activeWorkerIdRef.current)
        : Promise.resolve(),
    [refreshActiveRoom],
  );

  const handleNavigateCaptain = useCallback(() => setActiveWorkerId(null), []);
  const handleNavigateWorker = useCallback((wid: string) => setActiveWorkerId(wid), []);

  const handleSpindownWorker = useCallback(
    async (wid: string, reason?: string) => {
      await client.spindownWorker(wid, reason);
      const mid = desiredMissionIdRef.current;
      if (mid) {
        await Promise.all([
          refreshFleetCore(),
          refreshActiveRoom(mid, activeWorkerIdRef.current),
        ]);
      }
    },
    [client, refreshFleetCore, refreshActiveRoom],
  );

  const handleStopWorker = useCallback(
    async (wid: string) => {
      await client.stopWorker(wid);
      const mid = desiredMissionIdRef.current;
      if (mid) {
        await Promise.all([
          refreshFleetCore(),
          refreshActiveRoom(mid, activeWorkerIdRef.current),
        ]);
      }
    },
    [client, refreshFleetCore, refreshActiveRoom],
  );

  const handleDestroyWorker = useCallback(
    async (wid: string) => {
      const res = await client.destroyWorker(wid);
      const destroyedSet = new Set(res.deleted_ids);
      let nextWorkerId = activeWorkerIdRef.current;
      if (nextWorkerId && destroyedSet.has(nextWorkerId)) {
        const target = missionWorkersRef.current.find((w) => w.id === wid);
        const fallbackParent = target?.parent_worker_id ?? null;
        nextWorkerId =
          fallbackParent && !destroyedSet.has(fallbackParent) ? fallbackParent : null;
        setActiveWorkerId(nextWorkerId);
      }
      const mid = desiredMissionIdRef.current;
      if (mid) {
        await Promise.all([
          refreshFleetCore(),
          refreshActiveRoom(mid, nextWorkerId),
        ]);
      }
    },
    [client, refreshFleetCore, refreshActiveRoom],
  );

  const handleUpdateProfile = useCallback(
    async (payload: {
      readonly provider: Worker["provider"];
      readonly model: string;
      readonly reasoning_effort: Worker["reasoning_effort"];
      readonly account_id?: string | null;
    }) => {
      const mid = desiredMissionIdRef.current;
      if (!mid) {
        return;
      }
      const curWorker = activeWorkerRef.current;
      if (curWorker) {
        await client.updateWorkerProfile(curWorker.id, payload);
      } else {
        await client.updateMissionProfile(mid, payload);
      }
      await refreshActiveRoom(mid, activeWorkerIdRef.current);
    },
    [client, refreshActiveRoom],
  );

  const handleCompactContext = useCallback(async () => {
    const mid = desiredMissionIdRef.current;
    if (!mid) {
      return;
    }
    const curWorker = activeWorkerRef.current;
    if (curWorker) {
      await client.compactWorkerContext(curWorker.id);
    } else {
      await client.compactMissionContext(mid);
    }
    await Promise.all([
      refreshActiveRoom(mid, activeWorkerIdRef.current),
      refreshFleetCore(),
    ]);
  }, [client, refreshActiveRoom, refreshFleetCore]);

  const handleClearContext = useCallback(async () => {
    const mid = desiredMissionIdRef.current;
    if (!mid) {
      return;
    }
    const curWorker = activeWorkerRef.current;
    if (curWorker) {
      await client.clearWorkerContext(curWorker.id);
    } else {
      await client.clearMissionContext(mid);
    }
    await Promise.all([
      refreshActiveRoom(mid, activeWorkerIdRef.current),
      refreshFleetCore(),
    ]);
  }, [client, refreshActiveRoom, refreshFleetCore]);

  const handleCancelTurn = useCallback(
    async (mode?: import("./api/types").CancelTurnMode) => {
      const mid = desiredMissionIdRef.current;
      if (!mid) {
        return;
      }
      const curWorker = activeWorkerRef.current;
      if (curWorker) {
        const res = await client.cancelWorkerTurn(curWorker.id, mode);
        // why: crew statuses are held for the open Captain only, and the room may have changed while the request was out
        if (desiredMissionIdRef.current === mid) {
          setWorkerRunState(curWorker.id, res.run_state);
        }
      } else {
        const res = await client.cancelMissionTurn(mid, mode);
        setCaptainRunState(mid, res.run_state);
      }
      void refreshActiveRoom(mid, activeWorkerIdRef.current);
    },
    [client, refreshActiveRoom],
  );

  /** Shows the roles a save has just answered. A read that was already under way is too old to replace them. */
  const showSavedRoles = useCallback(
    (missionId: string, roleRouting: RoleRoutingConfig, roleRoutingSource: RoleRoutingSource) => {
      const seqs = missionRoleRoutingSeqRef.current;
      seqs.set(missionId, (seqs.get(missionId) ?? 0) + 1);
      captainViews.update(missionId, { roleRouting, roleRoutingSource });
    },
    [captainViews],
  );

  const handleSaveRoleRouting = useCallback(
    async (config: RoleRoutingConfig, missionId: string) => {
      const res = await client.putMissionRoleRouting(missionId, config);
      showSavedRoles(missionId, res.config, "captain");
    },
    [client, showSavedRoles],
  );

  const handleSaveDefaultRoleRouting = useCallback(
    async (config: RoleRoutingConfig) => {
      const res = await client.putDefaultRoleRouting(config);
      defaultRoleRoutingSeqRef.current += 1;
      setDefaultRoleRouting(res.config);
      for (const m of missionsRef.current) {
        if (captainViews.get(m.id).roleRoutingSource === "global") {
          showSavedRoles(m.id, res.config, "global");
        }
      }
    },
    [client, captainViews, showSavedRoles],
  );

  const handleResetRoleRouting = useCallback(
    async (missionId: string) => {
      const res = await client.deleteMissionRoleRouting(missionId);
      showSavedRoles(missionId, res.config, "global");
    },
    [client, showSavedRoles],
  );

  const handleEnableHillclimb = useCallback(async () => {
    const mid = desiredMissionIdRef.current;
    if (!mid) {
      return;
    }
    const updated = await client.enableMissionHillclimb(mid);
    setMissions((prev) => replaceMission(prev, updated));
    void refreshMissionRoleRouting(mid);
  }, [client, refreshMissionRoleRouting]);

  const handleRespondCard = useCallback(
    async (card: ChatCard, payload: RespondChatCardRequest) => {
      const res = await client.respondChatCard(card.mission_id, card.id, payload);
      const room = { missionId: card.mission_id, workerId: card.room_worker_id ?? null };
      const roomKey = roomKeyOf(room);
      const asked = rooms.get(roomKey)?.messages.find((m) => m.card?.id === res.card.id);
      rooms.batch(() => {
        if (asked) {
          chatReader.add(roomKey, { ...asked, card: res.card });
        }
        if (res.reply_message) {
          chatReader.add(roomKey, res.reply_message);
        }
      });
      if (!sseLiveRef.current) {
        void refreshActiveChatOnly(room.missionId, room.workerId);
      }
    },
    [client, rooms, chatReader, refreshActiveChatOnly],
  );

  const handleSendChat = useCallback(
    async (payload: {
      readonly mission_id: string;
      readonly target_worker_id?: string | null;
      readonly body: string;
      readonly attachments?: readonly ChatAttachment[];
    }) => {
      const { attachments, ...words } = payload;
      const room = { missionId: payload.mission_id, workerId: payload.target_worker_id ?? null };
      const roomKey = roomKeyOf(room);
      const pending = makePendingMessage({ ...room, body: payload.body, attachments });
      const forgetEcho = sentEchoes.expect(pending);
      rooms.say(roomKey, pending);
      try {
        const created = await client.sendChat({
          ...words,
          ...(attachments && attachments.length > 0
            ? { attachments: attachments.map((a) => a.rel_path) }
            : {}),
        });
        chatReader.confirm(roomKey, pending.id, created);
      } catch (eObj) {
        forgetEcho();
        rooms.unsay(roomKey, pending.id);
        // why: an answer that never came says nothing about the message, which may be in the room all the same
        chatReader.missed("messages", (key) => key === roomKey);
        void refreshActiveChatOnly(room.missionId, room.workerId);
        // why: the message box says so in the room itself, which is no use to someone who has moved on
        if (desiredRoomKeyRef.current !== roomKey || activePeerConvoRef.current) {
          const captain =
            missionsRef.current.find((m) => m.id === room.missionId)?.captain_name ?? "that Captain";
          setWorkspaceNotice(describeUnsentMessage(captain, room.workerId !== null, eObj));
        }
        throw eObj;
      }
      if (!sseLiveRef.current) {
        // why: with events arriving, whatever else the message changes, a turn that starts or a crewmate that wakes, comes on its own
        void refreshActiveRoom(room.missionId, room.workerId);
      }
      if (payload.attachments && payload.attachments.length > 0) {
        void refreshMissionWorkspace(payload.mission_id);
      }
    },
    [
      client,
      rooms,
      chatReader,
      sentEchoes,
      refreshActiveChatOnly,
      refreshActiveRoom,
      refreshMissionWorkspace,
    ],
  );

  const handlePeerBack = useCallback(() => {
    setActivePeerConvo(null);
    if (peerConvoReturnViewRef.current === "map") {
      setViewMode("map");
    }
  }, []);

  const handleOpenParticipantRoom = useCallback(
    (p: PeerConvoTarget["sender"]) => {
      setActivePeerConvo(null);
      setPeerConvoReturnView("chat");
      setSelectedMissionId(p.missionId);
      setActiveWorkerId(p.workerId);
    },
    [],
  );

  const handleSendAdminInterject = useCallback(
    async (body: string) => {
      const target = activePeerConvoRef.current;
      if (!target) {
        return;
      }
      await client.interjectPairChat({
        mission_a: target.sender.missionId,
        worker_a: target.sender.workerId,
        mission_b: target.receiver.missionId,
        worker_b: target.receiver.workerId,
        body,
      });
      const curMissionId = desiredMissionIdRef.current;
      await Promise.all([
        refreshPeerConvo(target),
        curMissionId
          ? refreshActiveRoom(curMissionId, activeWorkerIdRef.current)
          : Promise.resolve(),
      ]);
    },
    [client, refreshPeerConvo, refreshActiveRoom],
  );

  const handleSelectCaptainRoom = useCallback(() => {
    setActivePeerConvo(null);
    setActiveWorkerId(null);
  }, []);

  const handleSelectWorkerRoom = useCallback((wid: string) => {
    setActivePeerConvo(null);
    setActiveWorkerId(wid);
  }, []);

  const handleOpenSpawnWorker = useCallback((parentWid: string | null) => {
    setSpawnParentId(parentWid);
    setNewWorkerOpen(true);
  }, []);

  const handleOpenNewFile = useCallback((folder?: string) => {
    setFileModalMissionId(desiredMissionIdRef.current);
    setEditingFile(null);
    setNewFileFolder(folder ?? "");
    setFileModalOpen(true);
  }, []);

  const handleCreateFolder = useCallback(
    async (folderPath: string) => {
      const mid = desiredMissionIdRef.current;
      if (!mid) {
        return;
      }
      const res = await client.createWorkspaceFolder(mid, folderPath);
      captainViews.update(mid, {
        files: res.files,
        folders: res.folders ?? [],
        truncated: Boolean(res.truncated),
        lazy: Boolean(res.lazy),
      });
    },
    [client, captainViews],
  );

  const handleLoadWorkspaceDir = useCallback(
    async (dirPath: string) => {
      const mid = desiredMissionIdRef.current;
      if (!mid) {
        return { files: [], folders: [] };
      }
      const res = await client.listWorkspace(mid, { dir: dirPath });
      return { files: res.files, folders: res.folders ?? [] };
    },
    [client],
  );

  const handleSearchWorkspace = useCallback(
    async (query: string) => {
      const mid = desiredMissionIdRef.current;
      if (!mid) {
        return { files: [], folders: [], truncated: false };
      }
      const res = await client.listWorkspace(mid, { q: query });
      return {
        files: res.files,
        folders: res.folders ?? [],
        truncated: Boolean(res.truncated),
      };
    },
    [client],
  );

  const handleDownloadFileForMission = useCallback(
    (missionId: string, path: string) => {
      void client.downloadWorkspaceFile(missionId, path).catch((eObj: unknown) => {
        setWorkspaceNotice(describeDownloadFailure(path, eObj));
      });
    },
    [client],
  );

  const handleDownloadFile = useCallback(
    (path: string) => {
      const mid = desiredMissionIdRef.current;
      if (mid) {
        handleDownloadFileForMission(mid, path);
      }
    },
    [handleDownloadFileForMission],
  );

  const handleRefreshCurrentWorkspace = useCallback(() => {
    const mid = desiredMissionIdRef.current;
    if (mid) {
      void refreshMissionWorkspace(mid);
    }
  }, [refreshMissionWorkspace]);

  const handleWorkspaceShown = useCallback((shown: boolean) => {
    workspaceShownRef.current = shown;
  }, []);

  const handleReorderCaptains = useCallback(
    async (targetProjectId: string | null, orderedMissionIds: readonly string[]) => {
      if (orderedMissionIds.length === 0) {
        return;
      }
      const seq = ++reorderSeqRef.current;
      const prevMissions = missionsRef.current;
      const projectIds = new Set(projectsRef.current.map((p) => p.id));
      const orderRank = new Map<string, number>();
      orderedMissionIds.forEach((id, idx) => orderRank.set(id, idx));

      const belongsToTarget = (m: Mission): boolean => {
        const effectiveProj = m.project_id && projectIds.has(m.project_id) ? m.project_id : null;
        return effectiveProj === targetProjectId;
      };

      setMissions((prev) => {
        const updated = prev.map((m) => {
          const rank = orderRank.get(m.id);
          if (rank === undefined) {
            return m;
          }
          return { ...m, project_id: targetProjectId, sort_order: rank };
        });
        const targetGroup = updated.filter(belongsToTarget).sort((a, b) => {
          const ra = orderRank.get(a.id);
          const rb = orderRank.get(b.id);
          if (ra !== undefined && rb !== undefined) {
            return ra - rb;
          }
          if (ra !== undefined) {
            return -1;
          }
          if (rb !== undefined) {
            return 1;
          }
          return (a.sort_order ?? 0) - (b.sort_order ?? 0);
        });
        let cursor = 0;
        const merged: Mission[] = [];
        for (const m of updated) {
          if (belongsToTarget(m)) {
            const next = targetGroup[cursor];
            if (next) {
              merged.push(next);
              cursor += 1;
            }
          } else {
            merged.push(m);
          }
        }
        while (cursor < targetGroup.length) {
          const next = targetGroup[cursor];
          if (next) {
            merged.push(next);
          }
          cursor += 1;
        }
        return merged;
      });

      try {
        const res = await client.reorderMissions(targetProjectId, orderedMissionIds);
        if (seq === reorderSeqRef.current) {
          setMissions(res.missions);
          setLoadErr(null);
        }
        if (viewModeRef.current === "map") {
          await refreshTopology();
        }
      } catch (err) {
        if (seq === reorderSeqRef.current) {
          setMissions(prevMissions);
          setLoadErr(err instanceof Error ? err.message : "Failed to reorder Captains.");
        }
      }
    },
    [client, refreshTopology],
  );

  const handleReorderProjects = useCallback(
    async (parentProjectId: string | null, orderedProjectIds: readonly string[]) => {
      if (orderedProjectIds.length === 0) {
        return;
      }
      const seq = ++projectReorderSeqRef.current;
      const prevProjects = projectsRef.current;
      const projectIds = new Set(prevProjects.map((p) => p.id));
      const orderRank = new Map<string, number>();
      orderedProjectIds.forEach((id, idx) => orderRank.set(id, idx));

      const belongsToParent = (p: Project): boolean => {
        const effectiveParent =
          p.parent_project_id && projectIds.has(p.parent_project_id) ? p.parent_project_id : null;
        return effectiveParent === parentProjectId;
      };

      setProjects((prev) => {
        const updated = prev.map((p) => {
          const rank = orderRank.get(p.id);
          if (rank === undefined) {
            return p;
          }
          return { ...p, parent_project_id: parentProjectId, sort_order: rank };
        });
        const targetSiblings = updated.filter(belongsToParent).sort((a, b) => {
          const ra = orderRank.get(a.id);
          const rb = orderRank.get(b.id);
          if (ra !== undefined && rb !== undefined) {
            return ra - rb;
          }
          if (ra !== undefined) {
            return -1;
          }
          if (rb !== undefined) {
            return 1;
          }
          return (a.sort_order ?? 0) - (b.sort_order ?? 0);
        });
        let cursor = 0;
        const merged: Project[] = [];
        for (const p of updated) {
          if (belongsToParent(p)) {
            const next = targetSiblings[cursor];
            if (next) {
              merged.push(next);
              cursor += 1;
            }
          } else {
            merged.push(p);
          }
        }
        while (cursor < targetSiblings.length) {
          const next = targetSiblings[cursor];
          if (next) {
            merged.push(next);
          }
          cursor += 1;
        }
        return merged;
      });

      try {
        const res = await client.reorderProjects(parentProjectId, orderedProjectIds);
        if (seq === projectReorderSeqRef.current) {
          setProjects(res.projects);
          setLoadErr(null);
        }
        if (viewModeRef.current === "map") {
          await refreshTopology();
        }
      } catch (err) {
        if (seq === projectReorderSeqRef.current) {
          setProjects(prevProjects);
          setLoadErr(err instanceof Error ? err.message : "Failed to reorder projects.");
        }
      }
    },
    [client, refreshTopology],
  );

  const handleJumpToConvo = useCallback(
    (targetMissionId: string, targetWorkerId: string | null, openChatter = false) => {
      setActivePeerConvo(null);
      setViewMode("chat");
      setSelectedMissionId(targetMissionId);
      setActiveWorkerId(targetWorkerId);
      if (openChatter) {
        const target = roomKeyOf({ missionId: targetMissionId, workerId: targetWorkerId });
        setRoomUi(target, "peekChatterOpen", true);
      }
    },
    [],
  );

  if (auth && !auth.authenticated) {
    return (
      <div className="auth-shell">
        <form className="auth-card" onSubmit={(e) => void handleAuthSubmit(e)}>
          <div className="brand-lockup">
            <HelmroomLogo size={32} />
            <span className="brand-wordmark">Helmroom</span>
          </div>
          <p className="auth-sub">
            {auth.bootstrapped
              ? "Sign in to connect to your Helmroom daemon."
              : "Create your local operator account to get started."}
          </p>
          <div className="m-field">
            <label htmlFor="auth-handle" className="m-label">
              Handle
            </label>
            <input
              id="auth-handle"
              className="m-input"
              value={authHandle}
              onChange={(e) => setAuthHandle(e.target.value)}
              placeholder="dub"
              required
            />
          </div>
          <div className="m-field">
            <label htmlFor="auth-pw" className="m-label">
              Password
            </label>
            <input
              id="auth-pw"
              type="password"
              className="m-input"
              value={authPassword}
              onChange={(e) => setAuthPassword(e.target.value)}
              minLength={auth.bootstrapped ? undefined : 10}
              required
            />
          </div>
          {authErr && <div className="m-banner m-banner-err">{authErr}</div>}
          <button type="submit" className="btn-pill btn-pill-accent auth-submit">
            {auth.bootstrapped ? "Sign In" : "Create Account"}
          </button>
        </form>
      </div>
    );
  }

  return (
    <ErrorBoundary>
      <div className="app-frame">
        {versionSyncNotice && (
          <div className="top-toast top-toast-connecting" role="status" data-version-sync="true">
            <span>{versionSyncNotice}</span>
          </div>
        )}
        {!versionSyncNotice && desktopShellBanner && desktopShellBanner.kind !== "current" && (
          <div
            className="top-toast top-toast-connecting"
            role="status"
            data-desktop-shell-sync={desktopShellBanner.kind}
          >
            <span>{desktopRelaunchErr ?? desktopShellBanner.message}</span>
            <div className="top-toast-actions">
              {desktopShellBanner.kind === "relaunch-available" && (
                <button
                  type="button"
                  className="btn-primary btn-xs"
                  disabled={desktopRelaunching}
                  onClick={() => {
                    setDesktopRelaunchErr(null);
                    setDesktopRelaunching(true);
                    void relaunchDesktopApp().then((res) => {
                      if (!res.ok) {
                        setDesktopRelaunching(false);
                        setDesktopRelaunchErr(
                          `${res.reason} Quit and reopen Helmroom to finish updating.`,
                        );
                      }
                    });
                  }}
                >
                  {desktopRelaunching ? "Relaunching..." : "Relaunch Desktop"}
                </button>
              )}
              <button
                type="button"
                className="btn-ghost btn-xs"
                disabled={desktopRelaunching}
                onClick={() => {
                  clearManualDesktopRestartVersion();
                  setDesktopRelaunchErr(null);
                  setDesktopShellBanner(null);
                }}
              >
                Dismiss
              </button>
            </div>
          </div>
        )}
        {connectingDaemon && !auth && !loadErr && !versionSyncNotice && (
          <div className="top-toast top-toast-connecting" role="status">
            <span>Connecting to Helmroom daemon...</span>
          </div>
        )}
        {isEmbeddedTauriLocal && !embeddedHandoffBypassed ? (
          <div className="daemon-boot-gate" role="status" data-embedded-handoff-gate="true">
            <div className="daemon-boot-gate-card">
              <HelmroomLogo size={36} />
              <h1 className="daemon-boot-gate-title">Starting Helmroom daemon…</h1>
              <p className="daemon-boot-gate-sub">
                Waiting for the live local daemon to finish startup and verify its console before
                opening
                {embeddedHandoffSecs >= 2 ? ` (${embeddedHandoffSecs}s)` : ""}.
              </p>
              {embeddedHandoffSecs >= 8 && (
                <div className="daemon-boot-gate-actions">
                  <button
                    type="button"
                    className="btn-pill btn-pill-subtle"
                    onClick={() => {
                      setEmbeddedHandoffBypassed(true);
                      openSettings("daemon");
                    }}
                  >
                    Configure remote daemon
                  </button>
                </div>
              )}
            </div>
          </div>
        ) : null}
        {connectionLost && (
          <div className="top-toast" role="status" data-connection-lost="true">
            <span>Lost connection to the Helmroom daemon. Reconnecting...</span>
          </div>
        )}
        {loadErr && !connectionLost && (
          <div className="top-toast" role="alert" data-load-error="true">
            <span>{loadErr}</span>
            <div className="top-toast-actions">
              <button
                type="button"
                className="btn-pill btn-pill-ghost"
                onClick={() => void refreshWorkspace()}
              >
                Retry
              </button>
              <button
                type="button"
                className="btn-pill btn-pill-ghost"
                onClick={() => openSettings("daemon")}
              >
                Settings
              </button>
              {loadErrDismissible && <DismissButton label="Dismiss error" onDismiss={dismissLoadErr} />}
            </div>
          </div>
        )}
        {workspaceNotice && (
          <div
            className={`top-toast ${workspaceNotice.tone === "info" ? "top-toast-notice" : ""}`}
            role={workspaceNotice.tone === "error" ? "alert" : "status"}
            data-workspace-notice={workspaceNotice.tone}
          >
            <span className="top-toast-text">
              <strong className="top-toast-title">{workspaceNotice.title}</strong>
              <span className="top-toast-detail">{workspaceNotice.detail}</span>
            </span>
            <div className="top-toast-actions">
              {workspaceNotice.canBrowse && selectedMissionId && (
                <button
                  type="button"
                  className="btn-pill btn-pill-ghost"
                  data-action="browse-workspace"
                  onClick={() => revealWorkspaceFolder(selectedMissionId, "")}
                >
                  Browse workspace
                </button>
              )}
              <DismissButton
                label={workspaceNotice.tone === "error" ? "Dismiss error" : "Dismiss notice"}
                onDismiss={dismissWorkspaceNotice}
              />
            </div>
          </div>
        )}

        {settingsOpen ? (
          <SettingsPage
            section={settingsSection}
            theme={theme}
            daemonConfig={daemonConfig}
            providerMode={providerMode}
            providerStatuses={providerStatuses}
            planUsage={planUsage}
            workerDefaults={workerDefaults}
            liveModels={liveModels}
            projects={projects}
            missions={missions}
            refreshingUsage={refreshingUsage}
            client={client}
            daemonVersion={daemonVersion}
            systemUpdateInfo={systemUpdateInfo}
            systemUpdateStatus={systemUpdateStatus}
            systemUpdateError={systemUpdateError}
            onCheckSystemUpdate={() => checkSystemUpdate(true)}
            onChangeSection={setSettingsSection}
            onClose={() => setSettingsOpen(false)}
            onSetTheme={setTheme}
            onRefreshUsage={handleRefreshLiveUsage}
            onAccountsChanged={async () => {
              await refreshWorkspace();
              await handleRefreshModels();
            }}
            onDeleteAccount={async (accountId) => {
              await client.deleteAccount(accountId);
              await refreshWorkspace();
              await handleRefreshModels();
            }}
            onOpenNewProject={() => setNewProjectOpen(true)}
            onDeleteProject={async (projectId) => {
              await client.deleteProject(projectId);
              await refreshWorkspace();
            }}
            onUpdateDaemonConfig={(next) => {
              saveDaemonConfig(next);
              setDaemonConfig(next);
            }}
            onSaveWorkerDefaults={async (payload) => {
              const saved = await client.updateWorkerDefaults(payload);
              setWorkerDefaults(saved);
              await refreshWorkspace();
            }}
            defaultRoleRouting={defaultRoleRouting}
            onSaveDefaultRoleRouting={handleSaveDefaultRoleRouting}
            onResetProjectWorkerDefaults={async (projectId) => {
              const updated = await client.resetProjectWorkerDefaults(projectId);
              setProjects((prev) => prev.map((p) => (p.id === updated.id ? updated : p)));
              await refreshWorkspace();
            }}
            sandboxProfiles={sandboxProfiles}
            sandboxKinds={sandboxKinds}
            sandboxInstances={sandboxInstances}
            workersByMission={workersByMission}
            sandboxLoadError={sandboxLoadError}
            sandboxesLoaded={sandboxesLoaded}
            onRefreshSandboxes={refreshSandboxes}
            onUpdateProjectSandbox={handleUpdateProjectSandbox}
            onAssignCaptainSandbox={handleAssignCaptainSandbox}
            onAssignWorkerSandbox={handleAssignWorkerSandbox}
            sandboxDetect={sandboxDetect}
            onRefreshSandboxDetect={refreshSandboxDetect}
            onRefreshSandboxProfiles={refreshSandboxProfiles}
            onRefreshSandboxInstances={refreshSandboxInstances}
            onSandboxProfileSaved={handleSandboxProfileSaved}
            onSelectMission={handleOpenCaptainFromSettings}
            sandboxEditRequest={sandboxEditRequest}
            onSandboxEditRequestHandled={clearSandboxEditRequest}
            accountConnectRequest={accountConnectRequest}
            onAccountConnectRequestHandled={clearAccountConnectRequest}
          />
        ) : (
          <div
            className={[
              "app-columns",
              viewMode === "map" || toolPageOpen ? "app-columns-map" : "",
              leftRailCollapsed ? "app-columns-left-collapsed" : "",
              rightRailCollapsed ? "app-columns-right-collapsed" : "",
              leftRailCollapsed && rightRailCollapsed ? "app-columns-both-collapsed" : "",
              resizingRightRail ? "panel-resizing" : "",
            ]
              .filter(Boolean)
              .join(" ")}
            style={{ "--right-rail-w": `${rightRailWidth}px` } as CSSProperties}
          >
            {!leftRailCollapsed && (
              <CaptainSidebar
                projects={projects}
                missions={missions}
                workersByMission={workersByMission}
                openInboxCounts={openInboxCounts}
                planUsage={planUsage}
                selectedMissionId={selectedMissionId}
                viewMode={viewMode}
                schedulesOpen={schedulesPageOpen}
                activeScheduleCount={activeScheduleCount}
                skillsOpen={skillsPageOpen}
                skillsCount={skills.length}
                daemonConfig={daemonConfig}
                connectionLost={connectionLost}
                theme={theme}
                refreshingUsage={refreshingUsage}
                daemonVersion={daemonVersion}
                systemUpdateInfo={systemUpdateInfo}
                systemUpdateStatus={systemUpdateStatus}
                systemUpdateError={systemUpdateError}
                onRefreshSystemUpdate={handleRefreshSystemUpdate}
                onSelectCaptain={handleSelectCaptain}
                onChangeViewMode={handleChangeViewMode}
                onToggleSchedules={handleToggleSchedules}
                onToggleSkills={handleToggleSkills}
                onOpenNewCaptain={handleOpenNewCaptain}
                onOpenNewProject={handleOpenNewProject}
                onEditProject={handleEditProject}
                onReorderProjects={handleReorderProjects}
                onDeleteProject={handleDeleteProjectFromSidebar}
                onEditCaptain={handleEditCaptain}
                onReorderCaptains={handleReorderCaptains}
                onMoveCaptain={handleMoveCaptain}
                onDeleteCaptain={handleDeleteCaptain}
                onRefreshUsage={handleRefreshUsageVoid}
                onOpenSettings={handleOpenSettingsFromSidebar}
                onToggleTheme={handleToggleTheme}
                onCollapseLeftRail={handleCollapseLeftRail}
                pinsCount={pins.length}
                pinsOpen={pinsPageOpen}
                onTogglePins={togglePinsPage}
                broadcastOpen={broadcastOpen}
                onOpenBroadcast={handleOpenBroadcast}
              />
            )}

            {toolPageOpen ? null : viewMode === "map" ? (
              <FleetPlane
                topology={topology}
                client={client}
                liveModels={liveModels}
                planUsage={planUsage}
                providerMode={providerMode}
                chatRevision={chatRevision}
                focusMissionId={planeFocusMissionId}
                leftRailCollapsed={leftRailCollapsed}
                onExpandLeftRail={() => setLeftRailCollapsed(false)}
                onRefreshTopology={async () => {
                  await Promise.all([refreshTopology(), refreshWorkspace()]);
                }}
                onDownloadFile={handleDownloadFileForMission}
                onOpenNewFile={(mid) => {
                  setFileModalMissionId(mid);
                  setEditingFile(null);
                  setFileModalOpen(true);
                }}
                onExpandToRoom={handleJumpToConvo}
                onOpenPeerConvo={(target) => openPeerConvo(target, "map")}
                onOpenPlanUsage={() => openSettings("usage")}
              />
            ) : (
              <>
                <RoomStage
                  missionId={selectedMissionId}
                  captainName={selectedMission?.captain_name ?? "Captain"}
                  showCaptain={activePeerConvo !== null}
                  enabled={terminalAvailable}
                  theme={theme}
                >
                {activePeerConvo && (
                  <PeerConvoView
                    target={activePeerConvo}
                    messages={peerMessages}
                    loading={peerLoading}
                    leftRailCollapsed={leftRailCollapsed}
                    rightRailCollapsed={rightRailCollapsed}
                    onExpandLeftRail={handleExpandLeftRail}
                    onExpandRightRail={handleExpandRightRail}
                    sharedDir={sharedDir}
                    resolveWorkspaceRawUrl={resolveSelectedWorkspaceRawUrl}
                    onOpenWorkspaceFile={handleOpenWorkspaceFile}
                    onBack={handlePeerBack}
                    onOpenParticipantRoom={handleOpenParticipantRoom}
                    onSendAdminInterject={handleSendAdminInterject}
                  />
                )}
                <RoomPanes rooms={rooms} roomKey={activePeerConvo ? null : desiredRoomKey}>
                  <LiveChatRoom
                    rooms={rooms}
                    views={captainViews}
                    roomKey={desiredRoomKey}
                    mission={selectedMission}
                    project={selectedProject}
                    activeWorker={activeWorker}
                    captains={captainRefs}
                    missionCrew={missionCrew}
                    breadcrumbs={breadcrumbs}
                    onLoadOlderMessages={handleLoadOlderChat}
                    liveModels={liveModels}
                    planUsage={planUsage}
                    providerMode={providerMode}
                    syncingModels={syncingModels}
                    leftRailCollapsed={leftRailCollapsed}
                    rightRailCollapsed={rightRailCollapsed}
                    onExpandLeftRail={handleExpandLeftRail}
                    onExpandRightRail={handleExpandRightRail}
                    resolveWorkspaceRawUrl={resolveSelectedWorkspaceRawUrl}
                    onOpenWorkspaceFile={handleOpenWorkspaceFile}
                    onUploadAttachment={handleUploadAttachment}
                    pinnedMessageIds={pinnedMessageIds}
                    onPinMessage={handlePinChatMessage}
                    pinsOpen={pinsOpen && pinsDisplayMode === "modal"}
                    roomPinCount={roomPinCount}
                    roomActiveTimerCount={roomTimerMeta.activeCount}
                    roomNextTimerRunAt={roomTimerMeta.nextRunAt}
                    roomSkillCount={roomAttachedSkills.length}
                    roomSkillNames={roomSkillNames}
                    onOpenRoomPins={openRoomPins}
                    onOpenRoomTimers={openRoomTimers}
                    onOpenRoomSkills={openRoomSkills}
                    roomSandbox={roomSandbox}
                    sandboxNotes={roomSandboxNotes}
                    onOpenSandboxControls={openSandboxControls}
                    globalWorkerDefaults={workerDefaults}
                    effectiveWorkerDefaults={selectedProject?.worker_defaults ?? workerDefaults}
                    onSaveCrewDefaults={handleSaveCrewDefaults}
                    onResetProjectCrewDefaults={handleResetProjectCrewDefaults}
                    onRefreshModels={handleRefreshModels}
                    onRefreshRoom={handleRefreshCurrentRoom}
                    onNavigateCaptain={handleNavigateCaptain}
                    onNavigateWorker={handleNavigateWorker}
                    onOpenPeerConvo={handleOpenChatPeerConvo}
                    onBack={handleBack}
                    onOpenPlanUsage={handleOpenPlanUsage}
                    onSpindownWorker={handleSpindownWorker}
                    onStopWorker={handleStopWorker}
                    onDestroyWorker={handleDestroyWorker}
                    onUpdateProfile={handleUpdateProfile}
                    onCompactContext={handleCompactContext}
                    onClearContext={handleClearContext}
                    onCancelTurn={handleCancelTurn}
                    onSendChat={handleSendChat}
                    routingCrew={missionWorkers}
                    onRespondCard={handleRespondCard}
                    defaultRoleRouting={defaultRoleRouting}
                    onSaveRoleRouting={handleSaveRoleRouting}
                    onSaveDefaultRoleRouting={handleSaveDefaultRoleRouting}
                    onResetRoleRouting={handleResetRoleRouting}
                    onEnableHillclimb={handleEnableHillclimb}
                  />
                </RoomPanes>
                </RoomStage>

                {!rightRailCollapsed && (
                  <LiveCrewRail
                    views={captainViews}
                    mission={selectedMission}
                    activeWorker={activeWorker}
                    allWorkers={missionWorkers}
                    pastCrewLoaded={
                      selectedMissionId !== null && wholeCrewMissionIds.has(selectedMissionId)
                    }
                    liveModels={liveModels}
                    planUsage={planUsage}
                    onSelectCaptainRoom={handleSelectCaptainRoom}
                    onSelectWorker={handleSelectWorkerRoom}
                    onOpenSpawnWorker={handleOpenSpawnWorker}
                    onOpenNewFile={handleOpenNewFile}
                    onCreateFolder={handleCreateFolder}
                    onLoadWorkspaceDir={handleLoadWorkspaceDir}
                    onSearchWorkspace={handleSearchWorkspace}
                    onOpenFile={handleOpenWorkspaceFile}
                    onDownloadFile={handleDownloadFile}
                    onRefreshWorkspace={handleRefreshCurrentWorkspace}
                    onWorkspaceShown={handleWorkspaceShown}
                    revealFolder={folderReveal}
                    onFolderRevealed={handleFolderRevealed}
                    onCollapseRightRail={handleCollapseRightRail}
                    resizingRightRail={resizingRightRail}
                    onResizeRightRailDown={handleRightRailResizeDown}
                    onResetRightRailWidth={handleResetRightRailWidth}
                  />
                )}
                {(openedFilePane || filePaneLoading) && (
                  <WorkspaceFilePane
                    file={openedFilePane}
                    client={client}
                    loading={filePaneLoading}
                    previewUrl={
                      openedFilePane
                        ? client.workspaceFilePreviewUrl(
                            openedFilePane.mission_id,
                            openedFilePane.path,
                            openedFilePane.updated_at,
                          )
                        : undefined
                    }
                    rawUrl={
                      openedFilePane
                        ? client.workspaceFileRawUrl(
                            openedFilePane.mission_id,
                            openedFilePane.path,
                            openedFilePane.updated_at,
                          )
                        : undefined
                    }
                    assetUrl={
                      openedFilePane
                        ? client.workspaceFileAssetUrl(
                            openedFilePane.mission_id,
                            openedFilePane.path,
                            openedFilePane.updated_at,
                          )
                        : undefined
                    }
                    resolveWorkspaceRawUrl={
                      openedFilePane
                        ? (relPath) =>
                            client.workspaceFileRawUrl(openedFilePane.mission_id, relPath)
                        : undefined
                    }
                    onOpenWorkspaceFile={(relPath) => {
                      const targetMission = openedFilePane?.mission_id ?? selectedMissionId;
                      if (targetMission) {
                        void handleOpenFileForMission(targetMission, relPath);
                      }
                    }}
                    sharedDir={sharedDir}
                    fleetName={
                      missions.find((m) => m.id === (openedFilePane?.mission_id ?? selectedMissionId))
                        ?.captain_name ?? "Captain"
                    }
                    fleetAgentCount={
                      1 +
                      (
                        workersByMission.get(openedFilePane?.mission_id ?? selectedMissionId ?? "") ??
                        []
                      ).filter(
                        (w) => w.state !== "aborted" && w.state !== "failed" && w.state !== "merged",
                      ).length
                    }
                    variant="chat"
                    onClose={() => {
                      // why: a read still on its way must not reopen the pane the reader has just closed
                      fileOpenSeqRef.current += 1;
                      setOpenedFilePane(null);
                      setFilePaneLoading(false);
                    }}
                    onSave={async (path, content) => {
                      const targetMission = openedFilePane?.mission_id ?? selectedMissionId;
                      if (!targetMission) {
                        return;
                      }
                      const saved = await client.writeWorkspaceFile(targetMission, path, content);
                      captainViews.markStale(targetMission, "workspace");
                      setOpenedFilePane(saved);
                      if (selectedMissionId === targetMission) {
                        await Promise.all([
                          refreshActiveRoom(targetMission, activeWorkerId),
                          refreshMissionWorkspace(targetMission),
                        ]);
                      }
                    }}
                  />
                )}
              </>
            )}

            {pinsOpen && (
              <PinsPanel
                mode={pinsDisplayMode}
                leftRailCollapsed={leftRailCollapsed}
                onExpandLeftRail={() => setLeftRailCollapsed(false)}
                onExpandToFullPage={() => {
                  setActivePeerConvo(null);
                  setPinsDisplayMode("page");
                }}
                pins={pins}
                projects={projects}
                missions={missions}
                workersByMission={workersByMission}
                activeProject={selectedProject}
                activeMission={selectedMission}
                activeWorker={activeWorker}
                initialDraft={pinDraft}
                onClearDraft={clearPinDraft}
                onClose={closePins}
                onCreatePin={async (payload) => {
                  const created = await client.createPin(payload);
                  setPins((prev) => [created, ...prev.filter((p) => p.id !== created.id)]);
                }}
                onUpdatePin={async (pinId, payload) => {
                  const updated = await client.updatePin(pinId, payload);
                  setPins((prev) => [updated, ...prev.filter((p) => p.id !== updated.id)]);
                }}
                onDeletePin={async (pinId) => {
                  await client.deletePin(pinId);
                  setPins((prev) => prev.filter((p) => p.id !== pinId));
                }}
              />
            )}

            {schedulesOpen && (
              <SchedulesPanel
                mode={schedulesDisplayMode}
                {...(schedulesDisplayMode === "modal"
                  ? { initialFilter: "captain" as const }
                  : {})}
                openSeq={schedulesOpenSeq}
                onExpandToFullPage={() => {
                  setActivePeerConvo(null);
                  setSchedulesDisplayMode("page");
                }}
                client={client}
                missions={missions}
                workersByMission={workersByMission}
                selectedMissionId={selectedMissionId}
                schedules={schedules}
                leftRailCollapsed={leftRailCollapsed}
                onExpandLeftRail={() => setLeftRailCollapsed(false)}
                onRefreshSchedules={refreshSchedules}
                onJumpToTarget={(mid, wid) => {
                  setSchedulesOpen(false);
                  setActivePeerConvo(null);
                  setViewMode("chat");
                  setSelectedMissionId(mid);
                  setActiveWorkerId(wid);
                }}
                onClose={() => setSchedulesOpen(false)}
              />
            )}

            {skillsOpen && (
              <SkillsPanel
                mode={skillsDisplayMode}
                onExpandToFullPage={() => {
                  setActivePeerConvo(null);
                  setSkillsDisplayMode("page");
                }}
                client={client}
                live={sseConnected}
                skills={skills}
                skillsDir={skillsDir}
                skillsRevision={skillsRevision}
                projects={projects}
                missions={missions}
                selectedMission={selectedMission}
                selectedMissionWorkers={missionWorkers}
                activeWorker={activeWorker}
                workersByMission={workersByMission}
                leftRailCollapsed={leftRailCollapsed}
                onExpandLeftRail={() => setLeftRailCollapsed(false)}
                onRefreshSkills={refreshSkills}
                onClose={() => setSkillsOpen(false)}
              />
            )}
          </div>
        )}

        <NewCaptainModal
          open={newCaptainOpen}
          projects={projects}
          initialProjectId={newCaptainProjectId}
          sandboxProfiles={sandboxProfiles}
          onOpenSandboxSettings={openSandboxSettings}
          onClose={() => setNewCaptainOpen(false)}
          onCreate={async (payload) => {
            let resolvedProjectId = payload.project_id;
            if (payload.new_project_name && payload.new_project_name.trim().length > 0) {
              const proj = await client.createProject({ name: payload.new_project_name.trim() });
              resolvedProjectId = proj.id;
            }
            const firstConnected = planUsage.find((p) => p.account_count > 0);
            const firstLiveModel = firstConnected
              ? liveModels.find((m) => m.provider === firstConnected.plan)
              : undefined;
            const created = await client.createMission({
              captain_name: payload.captain_name,
              captain_avatar: payload.captain_avatar,
              project_id: resolvedProjectId,
              ...(firstConnected ? { captain_provider: firstConnected.plan } : {}),
              ...(firstLiveModel ? { captain_model: firstLiveModel.id } : {}),
              ...(payload.sandbox_profile_id
                ? { sandbox_profile_id: payload.sandbox_profile_id }
                : {}),
            });
            await refreshWorkspace();
            setSelectedMissionId(created.id);
            setActiveWorkerId(null);
          }}
        />

        <EditCaptainModal
          open={editingCaptain !== null}
          mission={editingCaptain}
          projects={projects}
          sandboxProfiles={sandboxProfiles}
          onOpenSandboxSettings={openSandboxSettings}
          onClose={() => setEditingCaptain(null)}
          onSave={async (missionId, payload) => {
            let resolvedProjectId = payload.project_id;
            if (payload.new_project_name && payload.new_project_name.trim().length > 0) {
              const proj = await client.createProject({ name: payload.new_project_name.trim() });
              resolvedProjectId = proj.id;
              setProjects((prev) => [...prev.filter((p) => p.id !== proj.id), proj]);
            }
            // why: the sandbox is sent only when it was changed here, so a plain rename never touches where the Captain runs
            const sandboxChanged =
              editingCaptain !== null &&
              editingCaptain.id === missionId &&
              (editingCaptain.sandbox_profile_id ?? null) !== payload.sandbox_profile_id;
            const updated = await client.updateMission(missionId, {
              project_id: resolvedProjectId,
              captain_name: payload.captain_name,
              captain_avatar: payload.captain_avatar,
              ...(sandboxChanged ? { sandbox_profile_id: payload.sandbox_profile_id } : {}),
            });
            setMissions((prev) => prev.map((m) => (m.id === updated.id ? updated : m)));
            await refreshWorkspace();
            if (viewMode === "map") {
              await refreshTopology();
            }
          }}
        />

        <NewProjectModal
          open={newProjectOpen}
          projects={projects}
          initialParentProjectId={newProjectParentId}
          sandboxProfiles={sandboxProfiles}
          onOpenSandboxSettings={openSandboxSettings}
          onClose={() => {
            setNewProjectOpen(false);
            setNewProjectParentId(null);
          }}
          onCreate={async (payload) => {
            await client.createProject(payload);
            await refreshWorkspace();
          }}
        />

        <EditProjectModal
          open={editingProject !== null}
          project={editingProject}
          projects={projects}
          sandboxProfiles={sandboxProfiles}
          onOpenSandboxSettings={openSandboxSettings}
          onClose={() => setEditingProject(null)}
          onSave={async (projectId, payload) => {
            // why: the sandbox is sent only when it was changed here, so a plain rename never moves the project's Captains
            const sandboxChanged =
              editingProject !== null &&
              editingProject.id === projectId &&
              (editingProject.sandbox_profile_id ?? null) !== payload.sandbox_profile_id;
            const updated = await client.updateProject(projectId, {
              name: payload.name,
              description: payload.description,
              parent_project_id: payload.parent_project_id,
              ...(sandboxChanged ? { sandbox_profile_id: payload.sandbox_profile_id } : {}),
            });
            setProjects((prev) => prev.map((p) => (p.id === updated.id ? updated : p)));
            await refreshWorkspace();
            if (viewMode === "map") {
              await refreshTopology();
            }
          }}
        />

        <NewWorkerModal
          open={newWorkerOpen}
          parentLabel={
            spawnParentWorker
              ? spawnParentWorker.name
              : selectedMission?.captain_name ?? "Captain"
          }
          depth={spawnParentWorker ? spawnParentWorker.depth + 1 : 1}
          hillclimbEnabled={Boolean(selectedMission?.hillclimb_enabled)}
          workerDefaults={selectedProject?.worker_defaults ?? workerDefaults}
          liveModels={liveModels}
          planUsage={planUsage}
          sandboxProfiles={sandboxProfiles}
          sandboxInheritLabel={spawnInheritLabel(
            spawnParentWorker,
            selectedMission,
            selectedProject,
            sandboxProfiles,
          )}
          onOpenSandboxSettings={openSandboxSettings}
          onClose={() => setNewWorkerOpen(false)}
          onSpawn={async (payload) => {
            if (!selectedMissionId) {
              return;
            }
            await client.spawnWorker({
              mission_id: selectedMissionId,
              parent_worker_id: spawnParentId,
              ...payload,
            });
            await refreshActiveRoom(selectedMissionId, activeWorkerId);
          }}
        />

        {sandboxControlsOpen && (
          <LiveSandboxControlsModal
            mission={selectedMission}
            worker={activeWorker}
            project={selectedProject}
            workers={missionWorkers}
            profiles={sandboxProfiles}
            kinds={sandboxKinds}
            instances={sandboxInstances}
            client={client}
            detect={sandboxDetect}
            accounts={sandboxAccounts}
            onClose={closeSandboxControls}
            onInstancesChanged={refreshSandboxInstances}
            suspended={settingsOpen}
            onSavePolicy={saveSandboxPolicy}
            onAssignWorker={handleAssignWorkerSandbox}
            onOpenSandboxSettings={openSandboxSettings}
            onProfileSaved={handleSandboxProfileSaved}
            onOpenAccounts={openAccountsFromRoom}
          />
        )}

        <WorkspaceFileModal
          open={fileModalOpen}
          existingFile={editingFile}
          initialFolder={newFileFolder}
          onClose={() => {
            setFileModalOpen(false);
            setNewFileFolder("");
          }}
          onSave={async (path, content) => {
            const targetMission = fileModalMissionId ?? selectedMissionId;
            if (!targetMission) {
              return;
            }
            await client.writeWorkspaceFile(targetMission, path, content);
            captainViews.markStale(targetMission, "workspace");
            if (selectedMissionId === targetMission) {
              await Promise.all([
                refreshActiveRoom(targetMission, activeWorkerId),
                refreshMissionWorkspace(targetMission),
              ]);
            }
            if (viewMode === "map") {
              await refreshTopology();
            }
          }}
        />

        <LiveBroadcastModal
          open={broadcastOpen}
          missions={missions}
          projects={projects}
          workersByMission={workersByMission}
          selectedProjectId={selectedMission?.project_id ?? null}
          onClose={() => setBroadcastOpen(false)}
          onBroadcast={async (payload) => {
            const res = await client.broadcastChat(payload);
            setChatRevision((r) => r + 1);
            if (selectedMissionId) {
              void refreshActiveRoom(selectedMissionId, activeWorkerId);
            }
            void refreshWorkspace();
            if (viewMode === "map") {
              void refreshTopology();
            }
            return res;
          }}
          onSelectRecipient={(missionId, workerId) => {
            setPinsOpen(false);
            setSchedulesOpen(false);
            setSkillsOpen(false);
            setSettingsOpen(false);
            setActivePeerConvo(null);
            setSelectedMissionId(missionId);
            setActiveWorkerId(workerId);
            if (viewMode === "map") {
              setPlaneFocusMissionId(missionId);
            }
          }}
        />
      </div>
    </ErrorBoundary>
  );
}
