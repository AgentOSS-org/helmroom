import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type FormEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import {
  CaptainClient,
  loadDaemonConfig,
  saveDaemonConfig,
} from "./api/client";
import type {
  AgentRunStatus,
  AuthStatus,
  ChatMessage,
  DaemonConnectionConfig,
  LiveModelInfo,
  Mission,
  PeerConvoTarget,
  PinItem,
  PlanUsageResponse,
  PlanUsageSummary,
  Project,
  ProviderStatus,
  ScheduledPrompt,
  SharedFile,
  SharedFileMeta,
  SkillSummary,
  SystemUpdateCheckResponse,
  TopologyResponse,
  Worker,
  WorkerDefaults,
} from "./api/types";
import { HelmroomLogo } from "./components/Avatars";
import { BroadcastModal } from "./components/BroadcastModal";
import { CaptainSidebar } from "./components/CaptainSidebar";
import { revokePendingPreview, type PendingAttachment } from "./components/ChatAttachments";
import { ChatRoom } from "./components/ChatRoom";
import { CrewRail } from "./components/CrewRail";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { FleetPlane } from "./components/FleetPlane";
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
import { SettingsPage, type SettingsSection } from "./components/SettingsPage";
import { SchedulesPanel } from "./components/SchedulesPanel";
import { SkillsPanel } from "./components/SkillsPanel";
import { WorkspaceFilePane } from "./components/WorkspaceFilePane";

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

function buildBreadcrumbs(workers: readonly Worker[], activeId: string | null): Worker[] {
  if (!activeId) {
    return [];
  }
  const byId = new Map<string, Worker>();
  for (const w of workers) {
    byId.set(w.id, w);
  }
  const chain: Worker[] = [];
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

function mergeChatPages(
  existing: readonly ChatMessage[],
  incoming: readonly ChatMessage[],
  mode: "prepend" | "latest",
): readonly ChatMessage[] {
  if (existing.length === 0) {
    return incoming;
  }
  if (incoming.length === 0) {
    return existing;
  }
  const incomingIds = new Set(incoming.map((m) => m.id));
  if (mode === "prepend") {
    return [...incoming, ...existing.filter((m) => !incomingIds.has(m.id))];
  }
  return [...existing.filter((m) => !incomingIds.has(m.id)), ...incoming];
}

const CHAT_DRAFTS_STORAGE_KEY = "helmroom.chatDrafts.v1";

function loadChatDrafts(): Readonly<Record<string, string>> {
  try {
    const parsed: unknown = JSON.parse(sessionStorage.getItem(CHAT_DRAFTS_STORAGE_KEY) ?? "{}");
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return {};
    }
    return Object.fromEntries(
      Object.entries(parsed).filter((entry): entry is [string, string] => typeof entry[1] === "string"),
    );
  } catch {
    return {};
  }
}

function releaseFocus(): void {
  // why: these dialogs do not take focus, so Enter and Ctrl+V would otherwise still reach the chat behind them
  if (document.activeElement instanceof HTMLElement) {
    document.activeElement.blur();
  }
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
  const [workersByMission, setWorkersByMission] = useState<Map<string, readonly Worker[]>>(
    () => new Map(),
  );
  const [selectedMissionId, setSelectedMissionId] = useState<string | null>(null);
  const [activeWorkerId, setActiveWorkerId] = useState<string | null>(null);
  const [viewMode, setViewMode] = useState<"chat" | "map">("chat");
  const [openChatterSignal, setOpenChatterSignal] = useState(0);
  const [chatRevision, setChatRevision] = useState(0);
  const [activePeerConvo, setActivePeerConvo] = useState<PeerConvoTarget | null>(null);
  const [peerConvoReturnView, setPeerConvoReturnView] = useState<"chat" | "map">("chat");
  const [peerMessages, setPeerMessages] = useState<readonly ChatMessage[]>([]);
  const [peerLoading, setPeerLoading] = useState(false);
  const [topology, setTopology] = useState<TopologyResponse | null>(null);
  const [planeFocusMissionId, setPlaneFocusMissionId] = useState<string | null>(null);
  const [fileModalMissionId, setFileModalMissionId] = useState<string | null>(null);

  // why: composer state lives here because ChatRoom unmounts whenever Timers, Skills, Map, or Settings is shown
  const [draftsByRoom, setDraftsByRoom] =
    useState<Readonly<Record<string, string>>>(loadChatDrafts);
  const [sendingByRoom, setSendingByRoom] = useState<Readonly<Record<string, boolean>>>({});
  const [pendingAttachmentsByRoom, setPendingAttachmentsByRoom] = useState<
    Readonly<Record<string, readonly PendingAttachment[]>>
  >({});
  const pendingAttachmentsRef = useRef(pendingAttachmentsByRoom);
  pendingAttachmentsRef.current = pendingAttachmentsByRoom;

  useEffect(() => {
    try {
      sessionStorage.setItem(CHAT_DRAFTS_STORAGE_KEY, JSON.stringify(draftsByRoom));
    } catch {
      return;
    }
  }, [draftsByRoom]);

  useEffect(() => {
    return () => {
      for (const list of Object.values(pendingAttachmentsRef.current)) {
        for (const item of list) {
          revokePendingPreview(item);
        }
      }
    };
  }, []);

  const [chatMessages, setChatMessages] = useState<readonly ChatMessage[]>([]);
  const [loadedRoomKey, setLoadedRoomKey] = useState("");
  const [chatHasMore, setChatHasMore] = useState(false);
  const [loadingOlderChat, setLoadingOlderChat] = useState(false);
  const activeRoomKeyRef = useRef("");
  const prevMissionIdRef = useRef<string | null>(null);
  const chatMessagesRef = useRef<readonly ChatMessage[]>([]);
  const roomCacheRef = useRef<Map<string, { messages: readonly ChatMessage[]; hasMore: boolean }>>(
    new Map(),
  );
  const roomChatSeqMapRef = useRef<Map<string, number>>(new Map());
  const roomChatSeqCounterRef = useRef(0);
  const missionDetailSeqMapRef = useRef<Map<string, number>>(new Map());
  const missionDetailSeqCounterRef = useRef(0);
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
  const [sharedFiles, setSharedFiles] = useState<readonly SharedFileMeta[]>([]);
  const [sharedFolders, setSharedFolders] = useState<readonly string[]>([]);
  const [sharedDir, setSharedDir] = useState<string>("");
  const [sharedFilesTruncated, setSharedFilesTruncated] = useState(false);
  const [workspaceLazy, setWorkspaceLazy] = useState(false);
  const wsInFlightRef = useRef<Set<string>>(new Set());
  const wsLastFetchAtRef = useRef<Map<string, number>>(new Map());
  const wsLoadedMissionRef = useRef<string | null>(null);
  const [openedFilePane, setOpenedFilePane] = useState<SharedFile | null>(null);
  const [filePaneLoading, setFilePaneLoading] = useState(false);
  const [newFileFolder, setNewFileFolder] = useState("");
  const [captainRunStatesByMission, setCaptainRunStatesByMission] = useState<
    Readonly<Record<string, AgentRunStatus>>
  >({});
  const [openInboxCounts, setOpenInboxCounts] = useState<Readonly<Record<string, number>>>({});
  const [workerRunStates, setWorkerRunStates] = useState<Readonly<Record<string, AgentRunStatus>>>(
    {},
  );
  const [providerMode, setProviderMode] = useState("live");
  const [providerStatuses, setProviderStatuses] = useState<readonly ProviderStatus[]>([]);
  const [planUsage, setPlanUsage] = useState<readonly PlanUsageSummary[]>([]);
  const [workerDefaults, setWorkerDefaults] = useState<WorkerDefaults>(INITIAL_WORKER_DEFAULTS);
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
  const [skills, setSkills] = useState<readonly SkillSummary[]>([]);
  const [skillsDir, setSkillsDir] = useState("");
  const [skillsRevision, setSkillsRevision] = useState(0);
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
  const topologyInFlightRef = useRef(false);
  const topologyPendingRef = useRef<{ promise: Promise<void>; resolve: () => void } | null>(null);

  const cacheRoomPage = useCallback(
    (roomKey: string, messages: readonly ChatMessage[], hasMore: boolean) => {
      const cache = roomCacheRef.current;
      cache.delete(roomKey);
      cache.set(roomKey, { messages, hasMore });
      if (cache.size > 60) {
        const oldestKey = cache.keys().next().value;
        if (oldestKey !== undefined) {
          cache.delete(oldestKey);
        }
      }
    },
    [],
  );

  const refreshPins = useCallback(async () => {
    try {
      const res = await client.listPins();
      setPins(res.pins);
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

  useEffect(() => {
    if (!auth?.authenticated) {
      return;
    }
    if (systemUpdateAutoClientRef.current === client) {
      return;
    }
    systemUpdateAutoClientRef.current = client;
    void client
      .healthz()
      .then((h) => {
        if (systemUpdateAutoClientRef.current === client && h.version.trim().length > 0) {
          const v = h.version.trim();
          setDaemonVersion(v.startsWith("v") ? v : `v${v}`);
        }
      })
      .catch(() => {});
    // why: perform a single privacy-preserving signed release check on connect so the bottom-left version bar shows live update status immediately
    void checkSystemUpdate(false).catch(() => {});
  }, [auth?.authenticated, client, checkSystemUpdate]);

  // why: overlapping usage reads can resolve out of order, so an older response must never replace newer numbers
  const applyPlanUsage = useCallback((seq: number, res: PlanUsageResponse) => {
    if (seq <= planUsageAppliedSeqRef.current) {
      return;
    }
    planUsageAppliedSeqRef.current = seq;
    lastPlanUsageFetchAtRef.current = Date.now();
    setPlanUsage(res.plans);
    setWorkerDefaults(res.worker_defaults);
  }, []);

  const refreshPlanUsage = useCallback(async () => {
    const seq = ++planUsageSeqRef.current;
    try {
      applyPlanUsage(seq, await client.planUsage());
    } catch {
      return;
    }
  }, [client, applyPlanUsage]);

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
          const missionDetailSeqAtStart = missionDetailSeqCounterRef.current;
          const [projRes, mRes, pRes, allWorkersRes, usageRes, pinsRes, schedRes, skillsRes] =
            await Promise.all([
              client.listProjects(),
              client.listMissions(),
              client.providers(),
              client.listWorkers(),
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
            setProjects(projRes.projects);
          }
          if (missionReorderSeqAtStart === reorderSeqRef.current) {
            setMissions(mRes.missions);
          }
          setPins(pinsRes.pins);
          setSchedules(schedRes.schedules);
          setSkills(skillsRes.skills);
          setSkillsDir(skillsRes.skills_dir);
          if (mRes.run_states) {
            setCaptainRunStatesByMission(mRes.run_states);
          }
          if (mRes.open_inbox_counts) {
            setOpenInboxCounts(mRes.open_inbox_counts);
          }
          setProviderMode(pRes.mode);
          setProviderStatuses(pRes.providers);
          applyPlanUsage(usageSeq, usageRes);

          const grouped = new Map<string, Worker[]>();
          for (const w of allWorkersRes.workers) {
            const list = grouped.get(w.mission_id) ?? [];
            list.push(w);
            grouped.set(w.mission_id, list);
          }
          const activeMissionIds = new Set(mRes.missions.map((m) => m.id));
          setWorkersByMission((prev) => {
            const next = new Map<string, readonly Worker[]>(grouped);
            for (const [mid, prevList] of prev.entries()) {
              if (!activeMissionIds.has(mid)) {
                continue;
              }
              const detailSeq = missionDetailSeqMapRef.current.get(mid) ?? 0;
              if (detailSeq > missionDetailSeqAtStart) {
                next.set(mid, prevList);
              }
            }
            return next;
          });

          setSelectedMissionId((prev) => {
            if (prev && mRes.missions.some((m) => m.id === prev)) {
              return prev;
            }
            return mRes.missions[0]?.id ?? null;
          });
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
  }, [client, applyPlanUsage]);

  const refreshSchedules = useCallback(async () => {
    try {
      const res = await client.listSchedules();
      setSchedules(res.schedules);
    } catch {
      return;
    }
  }, [client]);

  const refreshSkills = useCallback(async () => {
    try {
      const res = await client.listSkills();
      setSkills(res.skills);
      setSkillsDir(res.skills_dir);
      setSkillsRevision((n) => n + 1);
    } catch {
      return;
    }
  }, [client]);

  const refreshMissionDetail = useCallback(
    async (missionId: string) => {
      if (missionInFlightRef.current.has(missionId)) {
        missionPendingRef.current.add(missionId);
        return;
      }
      missionInFlightRef.current.add(missionId);
      const seq = ++missionDetailSeqCounterRef.current;
      missionDetailSeqMapRef.current.set(missionId, seq);
      try {
        const detail = await client.getMission(missionId, { lite: true });
        if (seq < (missionDetailSeqMapRef.current.get(missionId) ?? 0)) {
          return;
        }
        setMissions((prev) =>
          prev.map((m) => (m.id === detail.mission.id ? detail.mission : m)),
        );
        setWorkersByMission((prev) => {
          const next = new Map(prev);
          next.set(missionId, detail.workers);
          return next;
        });
        if (detail.captain_run_state) {
          const capSt = detail.captain_run_state;
          setCaptainRunStatesByMission((prev) => ({ ...prev, [missionId]: capSt }));
        }
        if (desiredMissionIdRef.current !== missionId) {
          return;
        }
        if (detail.shared_dir) {
          setSharedDir(detail.shared_dir);
        }
        setWorkerRunStates(detail.worker_run_states ?? {});
      } catch {
        return;
      } finally {
        missionInFlightRef.current.delete(missionId);
        if (missionPendingRef.current.has(missionId)) {
          missionPendingRef.current.delete(missionId);
          if (desiredMissionIdRef.current === missionId) {
            void refreshMissionDetail(missionId);
          }
        }
      }
    },
    [client],
  );

  const refreshMissionWorkspace = useCallback(
    async (missionId: string, force = false) => {
      if (wsInFlightRef.current.has(missionId)) {
        return;
      }
      const now = Date.now();
      const lastAt = wsLastFetchAtRef.current.get(missionId) ?? 0;
      if (!force && now - lastAt < 2500) {
        return;
      }
      wsInFlightRef.current.add(missionId);
      try {
        const res = await client.listWorkspace(missionId, { mode: "browse" });
        wsLastFetchAtRef.current.set(missionId, Date.now());
        if (desiredMissionIdRef.current !== missionId) {
          return;
        }
        setSharedFiles(res.files);
        setSharedFolders(res.folders ?? []);
        setSharedDir(res.shared_dir ?? "");
        setSharedFilesTruncated(Boolean(res.truncated));
        setWorkspaceLazy(Boolean(res.lazy));
      } catch {
        return;
      } finally {
        wsInFlightRef.current.delete(missionId);
      }
    },
    [client],
  );

  const refreshActiveRoom = useCallback(
    async (missionId: string, workerId: string | null) => {
      const roomKey = `${missionId}:${workerId ?? "captain"}`;
      const chatSeq = ++roomChatSeqCounterRef.current;
      roomChatSeqMapRef.current.set(roomKey, chatSeq);

      // why: decouple fast listChat from slower workspace-scanning getMission and drop stale cross-room responses
      const chatTask = client
        .listChat(missionId, workerId, { limit: 60 })
        .then((chatRes) => {
          if (chatSeq < (roomChatSeqMapRef.current.get(roomKey) ?? 0)) {
            return;
          }
          const prevEntry = roomCacheRef.current.get(roomKey);
          const mergedMessages =
            prevEntry && prevEntry.messages.length > chatRes.messages.length
              ? mergeChatPages(prevEntry.messages, chatRes.messages, "latest")
              : chatRes.messages;
          const nextHasMore =
            prevEntry && mergedMessages.length > chatRes.messages.length
              ? prevEntry.hasMore
              : Boolean(chatRes.has_more);
          cacheRoomPage(roomKey, mergedMessages, nextHasMore);

          if (desiredRoomKeyRef.current !== roomKey) {
            return;
          }
          activeRoomKeyRef.current = roomKey;
          chatMessagesRef.current = mergedMessages;
          setChatMessages(mergedMessages);
          setChatHasMore(nextHasMore);
          setLoadedRoomKey(roomKey);
        })
        .catch(() => undefined);

      const detailTask = refreshMissionDetail(missionId);

      const usageTask =
        Date.now() - lastPlanUsageFetchAtRef.current >= 2000
          ? refreshPlanUsage()
          : Promise.resolve();

      await Promise.allSettled([chatTask, detailTask, usageTask]);
    },
    [client, cacheRoomPage, refreshMissionDetail, refreshPlanUsage],
  );

  const handleLoadOlderChat = useCallback(async () => {
    if (!selectedMissionId || loadingOlderChat || !chatHasMore) {
      return;
    }
    const oldest = chatMessagesRef.current[0];
    if (!oldest) {
      setChatHasMore(false);
      return;
    }
    const targetRoomKey = `${selectedMissionId}:${activeWorkerId ?? "captain"}`;
    setLoadingOlderChat(true);
    try {
      const res = await client.listChat(selectedMissionId, activeWorkerId, {
        limit: 50,
        beforeId: oldest.id,
      });
      if (desiredRoomKeyRef.current !== targetRoomKey) {
        return;
      }
      const nextSeq = ++roomChatSeqCounterRef.current;
      roomChatSeqMapRef.current.set(targetRoomKey, nextSeq);
      const merged = mergeChatPages(chatMessagesRef.current, res.messages, "prepend");
      const nextHasMore = Boolean(res.has_more);
      chatMessagesRef.current = merged;
      cacheRoomPage(targetRoomKey, merged, nextHasMore);
      setChatMessages(merged);
      setChatHasMore(nextHasMore);
      setLoadedRoomKey(targetRoomKey);
    } catch {
      return;
    } finally {
      setLoadingOlderChat(false);
    }
  }, [client, selectedMissionId, activeWorkerId, loadingOlderChat, chatHasMore, cacheRoomPage]);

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
      setTopology(snap);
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
      if (e.altKey && (e.key === "m" || e.key === "M")) {
        e.preventDefault();
        setSettingsOpen(false);
        setPinsOpen(false);
        setViewMode((prev) => (prev === "map" ? "chat" : "map"));
        return;
      }
      if (e.altKey && !e.ctrlKey && !e.metaKey && (e.key === "b" || e.key === "B")) {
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

  useEffect(() => {
    const missionChanged = prevMissionIdRef.current !== selectedMissionId;
    if (missionChanged) {
      prevMissionIdRef.current = selectedMissionId;
      setSharedFiles([]);
      setSharedFolders([]);
      setSharedDir("");
      setSharedFilesTruncated(false);
      setWorkspaceLazy(false);
      setWorkerRunStates({});
    }
    const nextRoomKey = selectedMissionId
      ? `${selectedMissionId}:${activeWorkerId ?? "captain"}`
      : "";
    if (activeRoomKeyRef.current !== nextRoomKey) {
      activeRoomKeyRef.current = nextRoomKey;
      const cached = nextRoomKey ? roomCacheRef.current.get(nextRoomKey) : undefined;
      if (cached) {
        chatMessagesRef.current = cached.messages;
        setChatMessages(cached.messages);
        setChatHasMore(cached.hasMore);
        setLoadedRoomKey(nextRoomKey);
      } else {
        chatMessagesRef.current = [];
        setChatMessages([]);
        setChatHasMore(false);
        setLoadedRoomKey("");
      }
    }
    if (!auth?.authenticated || !selectedMissionId) {
      return;
    }
    void refreshActiveRoom(selectedMissionId, activeWorkerId);
    if (missionChanged || wsLoadedMissionRef.current !== selectedMissionId) {
      wsLoadedMissionRef.current = selectedMissionId;
      void refreshMissionWorkspace(selectedMissionId, true);
    }
  }, [
    auth?.authenticated,
    selectedMissionId,
    activeWorkerId,
    refreshActiveRoom,
    refreshMissionWorkspace,
  ]);

  useEffect(() => {
    if (!auth?.authenticated || daemonConfig.kind === "remote") {
      return;
    }
    const es = new EventSource(client.eventsUrl(), { withCredentials: true });
    let anyTimer: number | null = null;
    let stateTimer: number | null = null;
    let wsTimer: number | null = null;
    let workspaceSyncTimer: number | null = null;
    let lastWorkspaceSyncAt = 0;
    let lastTopologySyncAt = 0;

    // why: throttle heavy fleet-wide fetches under 200-agent SSE bursts while keeping active room chat updates responsive
    const scheduleWorkspaceSync = () => {
      const now = Date.now();
      const elapsed = now - lastWorkspaceSyncAt;
      if (elapsed >= 2000) {
        lastWorkspaceSyncAt = now;
        void refreshWorkspace();
      } else if (workspaceSyncTimer === null) {
        workspaceSyncTimer = window.setTimeout(() => {
          workspaceSyncTimer = null;
          lastWorkspaceSyncAt = Date.now();
          void refreshWorkspace();
        }, 2000 - elapsed);
      }
    };

    const maybeRefreshTopology = () => {
      const now = Date.now();
      if (now - lastTopologySyncAt >= 2000) {
        lastTopologySyncAt = now;
        void refreshTopology();
      }
    };

    const flushAny = () => {
      anyTimer = null;
      setChatRevision((n) => n + 1);
      scheduleWorkspaceSync();
      const curMissionId = desiredMissionIdRef.current;
      const curWorkerId = activeWorkerIdRef.current;
      if (curMissionId) {
        void refreshActiveRoom(curMissionId, curWorkerId);
      }
      if (viewModeRef.current === "map") {
        maybeRefreshTopology();
      }
      const curPeer = activePeerConvoRef.current;
      if (curPeer) {
        void refreshPeerConvo(curPeer);
      }
    };

    const flushRoomState = () => {
      stateTimer = null;
      setChatRevision((n) => n + 1);
      if (viewModeRef.current === "map") {
        maybeRefreshTopology();
      } else {
        const curMissionId = desiredMissionIdRef.current;
        if (curMissionId) {
          void refreshActiveRoom(curMissionId, activeWorkerIdRef.current);
        }
      }
      const curPeer = activePeerConvoRef.current;
      if (curPeer) {
        void refreshPeerConvo(curPeer);
      }
    };

    const flushWorkspaceFiles = () => {
      wsTimer = null;
      const curMissionId = desiredMissionIdRef.current;
      if (curMissionId) {
        void refreshMissionWorkspace(curMissionId, false);
      }
      if (viewModeRef.current === "map") {
        maybeRefreshTopology();
      }
    };

    const onAny = () => {
      if (anyTimer === null) {
        anyTimer = window.setTimeout(flushAny, 350);
      }
    };
    const onRoomState = () => {
      if (stateTimer === null && anyTimer === null) {
        stateTimer = window.setTimeout(flushRoomState, 800);
      }
    };
    const onWorkspaceUpdated = () => {
      if (wsTimer === null) {
        wsTimer = window.setTimeout(flushWorkspaceFiles, 1200);
      }
    };
    es.addEventListener("mission.created", onAny);
    es.addEventListener("mission.updated", onAny);
    es.addEventListener("missions.reordered", onAny);
    es.addEventListener("mission.deleted", onAny);
    es.addEventListener("project.created", onAny);
    es.addEventListener("project.updated", onAny);
    es.addEventListener("projects.reordered", onAny);
    es.addEventListener("project.deleted", onAny);
    es.addEventListener("mission.profile_updated", onAny);
    es.addEventListener("worker.spawned", onAny);
    es.addEventListener("worker.reassigned", onAny);
    es.addEventListener("worker.profile_updated", onAny);
    es.addEventListener("worker.running", onAny);
    es.addEventListener("worker.ready_for_review", onAny);
    es.addEventListener("worker.aborted", onAny);
    es.addEventListener("worker.failed", onAny);
    es.addEventListener("worker.destroyed", onAny);
    es.addEventListener("chat.message", onAny);
    es.addEventListener("chat.reply", onAny);
    es.addEventListener("context.compacted", onAny);
    es.addEventListener("context.cleared", onAny);
    es.addEventListener("inbox.asked", onAny);
    es.addEventListener("inbox.replied", onAny);
    let pinsTimer: number | null = null;
    const onPinsChanged = () => {
      if (pinsTimer === null) {
        pinsTimer = window.setTimeout(() => {
          pinsTimer = null;
          void refreshPins();
        }, 200);
      }
    };
    es.addEventListener("schedule.created", onAny);
    es.addEventListener("schedule.updated", onAny);
    es.addEventListener("schedule.fired", onAny);
    es.addEventListener("schedule.deleted", onAny);
    let skillsTimer: number | null = null;
    const onSkillsUpdated = () => {
      if (skillsTimer === null) {
        skillsTimer = window.setTimeout(() => {
          skillsTimer = null;
          void refreshSkills();
        }, 300);
      }
    };
    es.addEventListener("skill.created", onSkillsUpdated);
    es.addEventListener("skill.updated", onSkillsUpdated);
    es.addEventListener("skill.deleted", onSkillsUpdated);
    es.addEventListener("skill.attached", onSkillsUpdated);
    es.addEventListener("skill.detached", onSkillsUpdated);
    es.addEventListener("skill.pulled", onSkillsUpdated);
    es.addEventListener("workspace.updated", onWorkspaceUpdated);
    es.addEventListener("agent.state", onRoomState);
    es.addEventListener("pin.created", onPinsChanged);
    es.addEventListener("pin.updated", onPinsChanged);
    es.addEventListener("pin.deleted", onPinsChanged);
    let usageTimer: number | null = null;
    const onUsageUpdated = () => {
      if (usageTimer === null) {
        usageTimer = window.setTimeout(() => {
          usageTimer = null;
          void refreshPlanUsage();
        }, 250);
      }
    };
    es.addEventListener("usage.updated", onUsageUpdated);
    return () => {
      if (anyTimer !== null) {
        window.clearTimeout(anyTimer);
      }
      if (stateTimer !== null) {
        window.clearTimeout(stateTimer);
      }
      if (wsTimer !== null) {
        window.clearTimeout(wsTimer);
      }
      if (pinsTimer !== null) {
        window.clearTimeout(pinsTimer);
      }
      if (skillsTimer !== null) {
        window.clearTimeout(skillsTimer);
      }
      if (usageTimer !== null) {
        window.clearTimeout(usageTimer);
      }
      if (workspaceSyncTimer !== null) {
        window.clearTimeout(workspaceSyncTimer);
      }
      es.close();
    };
  }, [
    auth?.authenticated,
    client,
    daemonConfig.kind,
    refreshWorkspace,
    refreshSkills,
    refreshActiveRoom,
    refreshMissionWorkspace,
    refreshPins,
    refreshPlanUsage,
    refreshTopology,
    refreshPeerConvo,
  ]);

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

  const missionWorkers = useMemo(
    () => (selectedMissionId ? workersByMission.get(selectedMissionId) ?? [] : []),
    [workersByMission, selectedMissionId],
  );

  const activeWorker = useMemo(
    () => (activeWorkerId ? missionWorkers.find((w) => w.id === activeWorkerId) ?? null : null),
    [missionWorkers, activeWorkerId],
  );

  const breadcrumbs = useMemo(
    () => buildBreadcrumbs(missionWorkers, activeWorkerId),
    [missionWorkers, activeWorkerId],
  );

  const selectedCaptainRunState = selectedMissionId
    ? (captainRunStatesByMission[selectedMissionId] ?? null)
    : null;
  const activeRunState = activeWorker
    ? (workerRunStates[activeWorker.id] ?? null)
    : selectedCaptainRunState;
  const isBusyPhase = (st: AgentRunStatus | null | undefined) =>
    st !== null &&
    st !== undefined &&
    (st.phase === "queued" ||
      st.phase === "starting" ||
      st.phase === "thinking" ||
      st.phase === "tool" ||
      st.phase === "waiting_bg" ||
      st.phase === "streaming" ||
      st.phase === "retrying");
  const anyAgentBusy =
    isBusyPhase(activeRunState) ||
    Object.values(captainRunStatesByMission).some((st) => isBusyPhase(st)) ||
    Object.values(workerRunStates).some((st) => isBusyPhase(st)) ||
    Object.values(topology?.captain_run_states ?? {}).some((st) => isBusyPhase(st)) ||
    Object.values(topology?.worker_run_states ?? {}).some((st) => isBusyPhase(st));

  useEffect(() => {
    if (!auth?.authenticated || (!anyAgentBusy && !activePeerConvo && viewMode !== "map")) {
      return;
    }
    const timer = window.setInterval(() => {
      if (viewMode === "map") {
        setChatRevision((n) => n + 1);
        void refreshTopology();
      } else if (anyAgentBusy) {
        setChatRevision((n) => n + 1);
        void refreshWorkspace();
        if (selectedMissionId) {
          void refreshActiveRoom(selectedMissionId, activeWorkerId);
        }
      }
      if (activePeerConvo) {
        void refreshPeerConvo(activePeerConvo);
      }
    }, 2500);
    return () => window.clearInterval(timer);
  }, [
    auth?.authenticated,
    selectedMissionId,
    activeWorkerId,
    viewMode,
    anyAgentBusy,
    activePeerConvo,
    refreshWorkspace,
    refreshActiveRoom,
    refreshTopology,
    refreshPeerConvo,
  ]);

  const spawnParentWorker = useMemo(
    () => (spawnParentId ? missionWorkers.find((w) => w.id === spawnParentId) ?? null : null),
    [missionWorkers, spawnParentId],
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

  const roomAttachedSkills = useMemo(() => {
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
  }, [skills, selectedProject, selectedMissionId, activeWorkerId]);

  const roomSkillNames = useMemo(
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
      if (!e.altKey || e.ctrlKey || e.metaKey || e.key.toLowerCase() !== "p") {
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

  function openSettings(sec: SettingsSection = "usage") {
    setPinsOpen(false);
    setSchedulesOpen(false);
    setSkillsOpen(false);
    setSettingsSection(sec);
    setSettingsOpen(true);
  }

  const handlePinChatMessage = useCallback(
    (msg: ChatMessage) => {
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
    },
    [openRoomPins, selectedMissionId, selectedProject, activeWorkerId],
  );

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

  const handleBack = useCallback(() => {
    if (!activeWorker) {
      return;
    }
    setActiveWorkerId(activeWorker.parent_worker_id);
  }, [activeWorker]);

  async function handleOpenFileForMission(missionId: string, path: string) {
    setFilePaneLoading(true);
    try {
      const file = await client.readWorkspaceFile(missionId, path);
      setOpenedFilePane(file);
    } catch (eObj) {
      setLoadErr(eObj instanceof Error ? eObj.message : "Could not open file.");
    } finally {
      setFilePaneLoading(false);
    }
  }

  async function handleOpenFile(path: string) {
    if (!selectedMissionId) {
      return;
    }
    await handleOpenFileForMission(selectedMissionId, path);
  }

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

  const handleJumpToConvo = useCallback(
    (targetMissionId: string, targetWorkerId: string | null, openChatter = false) => {
      setActivePeerConvo(null);
      setViewMode("chat");
      setSelectedMissionId(targetMissionId);
      setActiveWorkerId(targetWorkerId);
      if (openChatter) {
        setOpenChatterSignal((n) => n + 1);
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
              minLength={12}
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

  async function handleReorderCaptains(
    targetProjectId: string | null,
    orderedMissionIds: readonly string[],
  ) {
    if (orderedMissionIds.length === 0) {
      return;
    }
    const seq = ++reorderSeqRef.current;
    const prevMissions = missions;
    const projectIds = new Set(projects.map((p) => p.id));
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
      if (viewMode === "map") {
        await refreshTopology();
      }
    } catch (err) {
      if (seq === reorderSeqRef.current) {
        setMissions(prevMissions);
        setLoadErr(
          err instanceof Error ? err.message : "Failed to reorder Captains.",
        );
      }
    }
  }

  async function handleReorderProjects(
    parentProjectId: string | null,
    orderedProjectIds: readonly string[],
  ) {
    if (orderedProjectIds.length === 0) {
      return;
    }
    const seq = ++projectReorderSeqRef.current;
    const prevProjects = projects;
    const projectIds = new Set(projects.map((p) => p.id));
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
      if (viewMode === "map") {
        await refreshTopology();
      }
    } catch (err) {
      if (seq === projectReorderSeqRef.current) {
        setProjects(prevProjects);
        setLoadErr(
          err instanceof Error ? err.message : "Failed to reorder projects.",
        );
      }
    }
  }

  return (
    <ErrorBoundary>
      <div className="app-frame">
        {connectingDaemon && !auth && !loadErr && (
          <div className="top-toast top-toast-connecting" role="status">
            <span>Connecting to Helmroom daemon...</span>
          </div>
        )}
        {loadErr && (
          <div className="top-toast" role="alert">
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
            onResetProjectWorkerDefaults={async (projectId) => {
              const updated = await client.resetProjectWorkerDefaults(projectId);
              setProjects((prev) => prev.map((p) => (p.id === updated.id ? updated : p)));
              await refreshWorkspace();
            }}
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
                captainRunStates={captainRunStatesByMission}
                openInboxCounts={openInboxCounts}
                planUsage={planUsage}
                selectedMissionId={selectedMissionId}
                viewMode={viewMode}
                schedulesOpen={schedulesPageOpen}
                activeScheduleCount={activeScheduleCount}
                skillsOpen={skillsPageOpen}
                skillsCount={skills.length}
                daemonConfig={daemonConfig}
                theme={theme}
                refreshingUsage={refreshingUsage}
                daemonVersion={daemonVersion}
                systemUpdateInfo={systemUpdateInfo}
                systemUpdateStatus={systemUpdateStatus}
                systemUpdateError={systemUpdateError}
                onRefreshSystemUpdate={() => {
                  void checkSystemUpdate(true).catch(() => {});
                }}
                onSelectCaptain={(id) => {
                  setPinsOpen(false);
                  setSchedulesOpen(false);
                  setSkillsOpen(false);
                  setActivePeerConvo(null);
                  setSelectedMissionId(id);
                  setActiveWorkerId(null);
                  if (viewMode === "map") {
                    setPlaneFocusMissionId(id);
                  }
                }}
                onChangeViewMode={(mode) => {
                  setPinsOpen(false);
                  setSchedulesOpen(false);
                  setSkillsOpen(false);
                  setActivePeerConvo(null);
                  setViewMode(mode);
                  if (mode === "map") {
                    void refreshTopology();
                  }
                }}
                onToggleSchedules={() => {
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
                }}
                onToggleSkills={() => {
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
                }}
                onOpenNewCaptain={(projId) => {
                  setNewCaptainProjectId(projId ?? projects[0]?.id ?? null);
                  setNewCaptainOpen(true);
                }}
                onOpenNewProject={(parentId) => {
                  setNewProjectParentId(parentId ?? null);
                  setNewProjectOpen(true);
                }}
                onEditProject={(proj) => setEditingProject(proj)}
                onReorderProjects={handleReorderProjects}
                onDeleteProject={async (projectId) => {
                  await client.deleteProject(projectId);
                  await refreshWorkspace();
                  if (viewMode === "map") {
                    await refreshTopology();
                  }
                }}
                onEditCaptain={(mission) => setEditingCaptain(mission)}
                onReorderCaptains={handleReorderCaptains}
                onMoveCaptain={async (missionId, projectId) => {
                  const updated = await client.updateMission(missionId, { project_id: projectId });
                  setMissions((prev) => prev.map((m) => (m.id === updated.id ? updated : m)));
                  await refreshWorkspace();
                  if (viewMode === "map") {
                    await refreshTopology();
                  }
                }}
                onDeleteCaptain={async (missionId) => {
                  await client.deleteMission(missionId);
                  for (const key of Array.from(roomCacheRef.current.keys())) {
                    if (key.startsWith(`${missionId}:`)) {
                      roomCacheRef.current.delete(key);
                    }
                  }
                  setActivePeerConvo((prev) =>
                    prev &&
                    (prev.sender.missionId === missionId || prev.receiver.missionId === missionId)
                      ? null
                      : prev,
                  );
                  if (selectedMissionId === missionId) {
                    const remaining = missions.filter((m) => m.id !== missionId);
                    setSelectedMissionId(remaining[0]?.id ?? null);
                    setActiveWorkerId(null);
                  }
                  await refreshWorkspace();
                  if (viewMode === "map") {
                    await refreshTopology();
                  }
                }}
                onRefreshUsage={() => void handleRefreshLiveUsage()}
                onOpenSettings={(sec) => openSettings(sec ?? "usage")}
                onToggleTheme={() => setTheme((t) => (t === "dark" ? "light" : "dark"))}
                onCollapseLeftRail={() => setLeftRailCollapsed(true)}
                pinsCount={pins.length}
                pinsOpen={pinsPageOpen}
                onTogglePins={togglePinsPage}
                broadcastOpen={broadcastOpen}
                onOpenBroadcast={() => {
                  setSettingsOpen(false);
                  setBroadcastOpen(true);
                }}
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
                onOpenFile={(mid, path) => void handleOpenFileForMission(mid, path)}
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
                {activePeerConvo ? (
                  <PeerConvoView
                    target={activePeerConvo}
                    messages={peerMessages}
                    loading={peerLoading}
                    leftRailCollapsed={leftRailCollapsed}
                    rightRailCollapsed={rightRailCollapsed}
                    onExpandLeftRail={() => setLeftRailCollapsed(false)}
                    onExpandRightRail={() => setRightRailCollapsed(false)}
                    sharedDir={sharedDir}
                    resolveWorkspaceRawUrl={
                      selectedMissionId
                        ? (relPath) => client.workspaceFileRawUrl(selectedMissionId, relPath)
                        : undefined
                    }
                    onOpenWorkspaceFile={(relPath) => void handleOpenFile(relPath)}
                    onBack={() => {
                      setActivePeerConvo(null);
                      if (peerConvoReturnView === "map") {
                        setViewMode("map");
                      }
                    }}
                    onOpenParticipantRoom={(p) => {
                      setActivePeerConvo(null);
                      setPeerConvoReturnView("chat");
                      setSelectedMissionId(p.missionId);
                      setActiveWorkerId(p.workerId);
                    }}
                    onSendAdminInterject={async (body) => {
                      await client.interjectPairChat({
                        mission_a: activePeerConvo.sender.missionId,
                        worker_a: activePeerConvo.sender.workerId,
                        mission_b: activePeerConvo.receiver.missionId,
                        worker_b: activePeerConvo.receiver.workerId,
                        body,
                      });
                      await Promise.all([
                        refreshPeerConvo(activePeerConvo),
                        selectedMissionId
                          ? refreshActiveRoom(selectedMissionId, activeWorkerId)
                          : Promise.resolve(),
                      ]);
                    }}
                  />
                ) : (
                  <ChatRoom
                    mission={selectedMission}
                    project={selectedProject}
                    activeWorker={activeWorker}
                    allMissions={missions}
                    allWorkers={missionWorkers}
                    breadcrumbs={breadcrumbs}
                    messages={chatMessages}
                    messagesRoomKey={loadedRoomKey}
                    hasMoreMessages={chatHasMore}
                    loadingOlderMessages={loadingOlderChat}
                    onLoadOlderMessages={handleLoadOlderChat}
                    runStatus={
                      activeWorker
                        ? (workerRunStates[activeWorker.id] ?? null)
                        : selectedCaptainRunState
                    }
                    liveModels={liveModels}
                    planUsage={planUsage}
                    providerMode={providerMode}
                    syncingModels={syncingModels}
                    openChatterSignal={openChatterSignal}
                    leftRailCollapsed={leftRailCollapsed}
                    rightRailCollapsed={rightRailCollapsed}
                    onExpandLeftRail={() => setLeftRailCollapsed(false)}
                    onExpandRightRail={() => setRightRailCollapsed(false)}
                    sharedDir={sharedDir}
                    resolveWorkspaceRawUrl={
                      selectedMissionId
                        ? (relPath) => client.workspaceFileRawUrl(selectedMissionId, relPath)
                        : undefined
                    }
                    onOpenWorkspaceFile={(relPath) => void handleOpenFile(relPath)}
                    onUploadAttachment={(missionId, file) =>
                      client.uploadWorkspaceAttachment(missionId, file)
                    }
                    draftsByRoom={draftsByRoom}
                    setDraftsByRoom={setDraftsByRoom}
                    sendingByRoom={sendingByRoom}
                    setSendingByRoom={setSendingByRoom}
                    pendingAttachmentsByRoom={pendingAttachmentsByRoom}
                    setPendingAttachmentsByRoom={setPendingAttachmentsByRoom}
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
                    globalWorkerDefaults={workerDefaults}
                    effectiveWorkerDefaults={selectedProject?.worker_defaults ?? workerDefaults}
                    onSaveCrewDefaults={async (payload) => {
                      if (selectedProject) {
                        const updated = await client.updateProjectWorkerDefaults(
                          selectedProject.id,
                          payload,
                        );
                        setProjects((prev) =>
                          prev.map((p) => (p.id === updated.id ? updated : p)),
                        );
                      } else {
                        const saved = await client.updateWorkerDefaults(payload);
                        setWorkerDefaults(saved);
                      }
                      await refreshWorkspace();
                    }}
                    onResetProjectCrewDefaults={
                      selectedProject
                        ? async () => {
                            const updated = await client.resetProjectWorkerDefaults(
                              selectedProject.id,
                            );
                            setProjects((prev) =>
                              prev.map((p) => (p.id === updated.id ? updated : p)),
                            );
                            await refreshWorkspace();
                          }
                        : undefined
                    }
                    onRefreshModels={handleRefreshModels}
                    onRefreshRoom={() =>
                      selectedMissionId
                        ? refreshActiveRoom(selectedMissionId, activeWorkerId)
                        : Promise.resolve()
                    }
                    onNavigateCaptain={() => setActiveWorkerId(null)}
                    onNavigateWorker={(wid) => setActiveWorkerId(wid)}
                    onOpenPeerConvo={(target) => openPeerConvo(target, "chat")}
                    onBack={handleBack}
                    onOpenPlanUsage={() => openSettings("usage")}
                    onSpindownWorker={async (wid, reason) => {
                      await client.spindownWorker(wid, reason);
                      if (selectedMissionId) {
                        await Promise.all([
                          refreshWorkspace(),
                          refreshActiveRoom(selectedMissionId, activeWorkerId),
                        ]);
                      }
                    }}
                    onStopWorker={async (wid) => {
                      await client.stopWorker(wid);
                      if (selectedMissionId) {
                        await Promise.all([
                          refreshWorkspace(),
                          refreshActiveRoom(selectedMissionId, activeWorkerId),
                        ]);
                      }
                    }}
                    onDestroyWorker={async (wid) => {
                      const res = await client.destroyWorker(wid);
                      const destroyedSet = new Set(res.deleted_ids);
                      let nextWorkerId = activeWorkerId;
                      if (activeWorkerId && destroyedSet.has(activeWorkerId)) {
                        const target = missionWorkers.find((w) => w.id === wid);
                        const fallbackParent = target?.parent_worker_id ?? null;
                        nextWorkerId =
                          fallbackParent && !destroyedSet.has(fallbackParent) ? fallbackParent : null;
                        setActiveWorkerId(nextWorkerId);
                      }
                      if (selectedMissionId) {
                        await Promise.all([
                          refreshWorkspace(),
                          refreshActiveRoom(selectedMissionId, nextWorkerId),
                        ]);
                      }
                    }}
                    onUpdateProfile={async (payload) => {
                      if (!selectedMissionId) {
                        return;
                      }
                      if (activeWorker) {
                        await client.updateWorkerProfile(activeWorker.id, payload);
                      } else {
                        await client.updateMissionProfile(selectedMissionId, payload);
                      }
                      await refreshActiveRoom(selectedMissionId, activeWorkerId);
                    }}
                    onCompactContext={async () => {
                      if (!selectedMissionId) {
                        return;
                      }
                      if (activeWorker) {
                        await client.compactWorkerContext(activeWorker.id);
                      } else {
                        await client.compactMissionContext(selectedMissionId);
                      }
                      await Promise.all([
                        refreshActiveRoom(selectedMissionId, activeWorkerId),
                        refreshWorkspace(),
                      ]);
                    }}
                    onClearContext={async () => {
                      if (!selectedMissionId) {
                        return;
                      }
                      if (activeWorker) {
                        await client.clearWorkerContext(activeWorker.id);
                      } else {
                        await client.clearMissionContext(selectedMissionId);
                      }
                      await Promise.all([
                        refreshActiveRoom(selectedMissionId, activeWorkerId),
                        refreshWorkspace(),
                      ]);
                    }}
                    onCancelTurn={async (mode) => {
                      if (!selectedMissionId) {
                        return;
                      }
                      if (activeWorker) {
                        const res = await client.cancelWorkerTurn(activeWorker.id, mode);
                        setWorkerRunStates((prev) => ({
                          ...prev,
                          [activeWorker.id]: res.run_state,
                        }));
                      } else {
                        const res = await client.cancelMissionTurn(selectedMissionId, mode);
                        setCaptainRunStatesByMission((prev) => ({
                          ...prev,
                          [selectedMissionId]: res.run_state,
                        }));
                      }
                      void refreshActiveRoom(selectedMissionId, activeWorkerId);
                    }}
                    onSendChat={async (payload) => {
                      const created = await client.sendChat(payload);
                      const sentRoomKey = `${payload.mission_id}:${payload.target_worker_id ?? "captain"}`;
                      const sentSeq = ++roomChatSeqCounterRef.current;
                      roomChatSeqMapRef.current.set(sentRoomKey, sentSeq);
                      const prevCached = roomCacheRef.current.get(sentRoomKey);
                      const merged = mergeChatPages(
                        prevCached?.messages ??
                          (desiredRoomKeyRef.current === sentRoomKey
                            ? chatMessagesRef.current
                            : []),
                        [created],
                        "latest",
                      );
                      cacheRoomPage(sentRoomKey, merged, prevCached?.hasMore ?? false);
                      if (desiredRoomKeyRef.current === sentRoomKey) {
                        activeRoomKeyRef.current = sentRoomKey;
                        chatMessagesRef.current = merged;
                        setChatMessages(merged);
                        setLoadedRoomKey(sentRoomKey);
                      }
                      const curMissionId = desiredMissionIdRef.current;
                      if (curMissionId) {
                        void refreshActiveRoom(curMissionId, activeWorkerIdRef.current);
                      }
                      if (payload.attachments && payload.attachments.length > 0) {
                        void refreshWorkspace();
                      }
                    }}
                  />
                )}

                {!rightRailCollapsed && (
                  <CrewRail
                    mission={selectedMission}
                    activeWorker={activeWorker}
                    allWorkers={missionWorkers}
                    captainRunState={selectedCaptainRunState}
                    workerRunStates={workerRunStates}
                    sharedFiles={sharedFiles}
                    sharedFolders={sharedFolders}
                    sharedFilesTruncated={sharedFilesTruncated}
                    workspaceLazy={workspaceLazy}
                    liveModels={liveModels}
                    planUsage={planUsage}
                    onSelectCaptainRoom={() => {
                      setActivePeerConvo(null);
                      setActiveWorkerId(null);
                    }}
                    onSelectWorker={(wid) => {
                      setActivePeerConvo(null);
                      setActiveWorkerId(wid);
                    }}
                    onOpenSpawnWorker={(parentWid) => {
                      setSpawnParentId(parentWid);
                      setNewWorkerOpen(true);
                    }}
                    onOpenNewFile={(folder) => {
                      setFileModalMissionId(selectedMissionId);
                      setEditingFile(null);
                      setNewFileFolder(folder ?? "");
                      setFileModalOpen(true);
                    }}
                    onCreateFolder={async (folderPath) => {
                      if (!selectedMissionId) {
                        return;
                      }
                      const res = await client.createWorkspaceFolder(selectedMissionId, folderPath);
                      setSharedFiles(res.files);
                      setSharedFolders(res.folders ?? []);
                      setSharedFilesTruncated(Boolean(res.truncated));
                      setWorkspaceLazy(Boolean(res.lazy));
                    }}
                    onLoadWorkspaceDir={async (dirPath) => {
                      if (!selectedMissionId) {
                        return { files: [], folders: [] };
                      }
                      const res = await client.listWorkspace(selectedMissionId, { dir: dirPath });
                      return { files: res.files, folders: res.folders ?? [] };
                    }}
                    onSearchWorkspace={async (query) => {
                      if (!selectedMissionId) {
                        return { files: [], folders: [], truncated: false };
                      }
                      const res = await client.listWorkspace(selectedMissionId, { q: query });
                      return {
                        files: res.files,
                        folders: res.folders ?? [],
                        truncated: Boolean(res.truncated),
                      };
                    }}
                    onOpenFile={(path) => void handleOpenFile(path)}
                    onDownloadFile={(path) => {
                      if (selectedMissionId) {
                        void client.downloadWorkspaceFile(selectedMissionId, path);
                      }
                    }}
                    onRefreshWorkspace={() => {
                      if (selectedMissionId) {
                        void refreshMissionWorkspace(selectedMissionId, true);
                      }
                    }}
                    onCollapseRightRail={() => setRightRailCollapsed(true)}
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
                      setOpenedFilePane(null);
                      setFilePaneLoading(false);
                    }}
                    onSave={async (path, content) => {
                      const targetMission = openedFilePane?.mission_id ?? selectedMissionId;
                      if (!targetMission) {
                        return;
                      }
                      const saved = await client.writeWorkspaceFile(targetMission, path, content);
                      setOpenedFilePane(saved);
                      if (selectedMissionId === targetMission) {
                        await Promise.all([
                          refreshActiveRoom(targetMission, activeWorkerId),
                          refreshMissionWorkspace(targetMission, true),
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
          onClose={() => setEditingCaptain(null)}
          onSave={async (missionId, payload) => {
            let resolvedProjectId = payload.project_id;
            if (payload.new_project_name && payload.new_project_name.trim().length > 0) {
              const proj = await client.createProject({ name: payload.new_project_name.trim() });
              resolvedProjectId = proj.id;
              setProjects((prev) => [...prev.filter((p) => p.id !== proj.id), proj]);
            }
            const updated = await client.updateMission(missionId, {
              project_id: resolvedProjectId,
              captain_name: payload.captain_name,
              captain_avatar: payload.captain_avatar,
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
          onClose={() => setEditingProject(null)}
          onSave={async (projectId, payload) => {
            const updated = await client.updateProject(projectId, payload);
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
          workerDefaults={selectedProject?.worker_defaults ?? workerDefaults}
          liveModels={liveModels}
          planUsage={planUsage}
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
            if (selectedMissionId === targetMission) {
              await Promise.all([
                refreshActiveRoom(targetMission, activeWorkerId),
                refreshMissionWorkspace(targetMission, true),
              ]);
            }
            if (viewMode === "map") {
              await refreshTopology();
            }
          }}
        />

        <BroadcastModal
          open={broadcastOpen}
          missions={missions}
          projects={projects}
          workersByMission={workersByMission}
          captainRunStates={captainRunStatesByMission}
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
