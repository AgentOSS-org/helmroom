import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ChangeEvent,
  type DragEvent,
  type FormEvent,
  type KeyboardEvent,
  type PointerEvent,
  type WheelEvent,
} from "react";
import type { CaptainClient } from "../api/client";
import {
  findModelSpec,
  formatElapsedSecs,
  providerLabel,
  type AgentRunStatus,
  type ChatMessage,
  type LiveModelInfo,
  type Mission,
  type PeerConvoTarget,
  type PeerParticipant,
  type PlanUsageSummary,
  type ProviderPlan,
  type SharedFile,
  type SharedFileMeta,
  type TopologyResponse,
  type TopologySignal,
  type Worker,
} from "../api/types";
import { AvatarPortrait, PanelLeftIcon } from "./Avatars";
import {
  DropzoneOverlay,
  MAX_ATTACHMENT_BYTES,
  MAX_CHAT_ATTACHMENTS,
  MessageAttachmentGrid,
  PaperclipIcon,
  PendingAttachmentBar,
  isRoomPasteTarget,
  useClipboardImagePaste,
  hasDraggedFiles,
  isImageAttachment,
  revokePendingPreview,
  type PendingAttachment,
} from "./ChatAttachments";
import { draftAfterSend, messageTooLargeError } from "../lib/composerSend";
import { MarkdownBody } from "./MarkdownBody";
import { WorkspaceFilePane, fileExtTag } from "./WorkspaceFilePane";
import {
  classifyWorkerActivity,
  formatIdleDuration,
  isCaptainInactive,
  useActivityClockSecs,
  useInactiveThresholdMins,
} from "../utils/workerActivity";

interface Props {
  readonly topology: TopologyResponse | null;
  readonly client: CaptainClient;
  readonly liveModels: readonly LiveModelInfo[];
  readonly planUsage: readonly PlanUsageSummary[];
  readonly providerMode: string;
  readonly chatRevision: number;
  readonly focusMissionId: string | null;
  readonly onRefreshTopology: () => Promise<void>;
  readonly onOpenFile: (missionId: string, path: string) => void;
  readonly onOpenNewFile: (missionId: string) => void;
  readonly onExpandToRoom: (
    missionId: string,
    workerId: string | null,
    openChatter?: boolean,
  ) => void;
  readonly onOpenPeerConvo: (target: PeerConvoTarget) => void;
  readonly onOpenPlanUsage: () => void;
  readonly leftRailCollapsed?: boolean;
  readonly onExpandLeftRail?: (() => void) | undefined;
}

interface NodeTarget {
  readonly key: string;
  readonly missionId: string;
  readonly workerId: string | null;
}

type MapLayoutMode = "orbit" | "tree";

interface OrbitRing {
  readonly cx: number;
  readonly cy: number;
  readonly r: number;
}

interface PositionedNode {
  readonly key: string;
  readonly kind: "captain" | "worker";
  readonly mission: Mission;
  readonly worker: Worker | null;
  readonly x: number;
  readonly y: number;
  readonly w: number;
  readonly h: number;
  readonly depth: number;
  readonly compact: boolean;
  readonly descendantCount: number;
  readonly collapsed: boolean;
}

interface PositionedFileChip {
  readonly id: string;
  readonly missionId: string;
  readonly file: SharedFileMeta;
  readonly x: number;
  readonly y: number;
  readonly w: number;
  readonly h: number;
}

interface FleetZone {
  readonly mission: Mission;
  readonly projectName: string | null;
  readonly sharedDir: string;
  readonly x: number;
  readonly y: number;
  readonly w: number;
  readonly h: number;
  readonly dockY: number;
  readonly dockH: number;
  readonly nodeKeys: readonly string[];
  readonly totalAgentCount: number;
  readonly compactMode: boolean;
  readonly orbitRings: readonly OrbitRing[];
  readonly files: readonly PositionedFileChip[];
}

interface PlaneEdge {
  readonly id: string;
  readonly kind: "hierarchy" | "subhierarchy" | "peer" | "sibling";
  readonly fromKey: string;
  readonly toKey: string;
  readonly path: string;
  readonly midX: number;
  readonly midY: number;
  readonly latestSignal: TopologySignal | null;
}

interface ActivePulse {
  readonly uid: string;
  readonly signal: TopologySignal;
  readonly fromKey: string;
  readonly toKey: string;
  readonly path: string;
  readonly midX: number;
  readonly midY: number;
}

type StatusTone = "busy" | "queued" | "attention" | "live" | "review" | "error" | "ready" | "muted";

interface NodeStatusView {
  readonly tone: StatusTone;
  readonly label: string;
  readonly startedAt?: number | null | undefined;
  readonly phase?: string | undefined;
}

const NODE_W = 220;
const NODE_H = 84;
const ORBIT_CARD_W = 200;
const ORBIT_CARD_H = 78;
const ORB_W = 86;
const ORB_H = 88;
const CAP_ORB_W = 116;
const CAP_ORB_H = 112;
const COMPACT_CREW_THRESHOLD = 8;
const SEMANTIC_ZOOM_THRESHOLD = 0.72;
const H_GAP = 44;
const V_GAP = 80;
const ZONE_PAD_X = 32;
const ZONE_HEAD_H = 56;
const ZONE_BODY_PAD_BOTTOM = 28;
const DOCK_H = 80;
const FLEET_GAP = 64;
const CANVAS_PAD = 48;
const FILE_CHIP_W = 166;
const FILE_CHIP_H = 38;
const FILE_CHIP_GAP = 10;
const MAP_CHAT_WINDOW_STEP = 20;

function mergePopPages(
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

function nodeKey(missionId: string, workerId: string | null): string {
  return workerId ? `w:${workerId}` : `m:${missionId}`;
}

function isTerminalState(state: Worker["state"]): boolean {
  return state === "aborted" || state === "failed" || state === "merged";
}

function isRunningRun(st: AgentRunStatus | null | undefined): boolean {
  if (!st) {
    return false;
  }
  return (
    st.phase === "starting" ||
    st.phase === "thinking" ||
    st.phase === "tool" ||
    st.phase === "waiting_bg" ||
    st.phase === "streaming" ||
    st.phase === "retrying"
  );
}

function isQueuedRun(st: AgentRunStatus | null | undefined): boolean {
  return st?.phase === "queued";
}

function resolveNodeStatus(
  node: PositionedNode,
  topology: TopologyResponse,
  connectedPlans: ReadonlySet<ProviderPlan>,
  nowSecs: number,
  thresholdMins: number,
): NodeStatusView {
  if (node.worker) {
    const w = node.worker;
    const run = topology.worker_run_states[w.id] ?? null;
    if (isRunningRun(run)) {
      return {
        tone: "busy",
        label: run?.detail || "Thinking...",
        startedAt: run?.started_at ?? run?.updated_at ?? null,
        phase: run?.phase,
      };
    }
    if (isQueuedRun(run)) {
      return {
        tone: "queued",
        label: run?.detail || "Queued",
        startedAt: run?.started_at ?? run?.updated_at ?? null,
        phase: "queued",
      };
    }
    if (run?.phase === "error") {
      return { tone: "error", label: run.detail || "Error", phase: "error" };
    }
    if (classifyWorkerActivity(w, run, nowSecs, thresholdMins) === "inactive") {
      const idleDur = formatIdleDuration(w.updated_at, nowSecs);
      return { tone: "muted", label: `Inactive · ${idleDur}` };
    }
    switch (w.state) {
      case "needs_human":
        return { tone: "attention", label: "Needs human" };
      case "running":
        return { tone: "live", label: "Active" };
      case "queued":
        return { tone: "queued", label: "Queued", phase: "queued" };
      case "ready_for_review":
        return { tone: "review", label: "Ready" };
      case "aborted":
        return { tone: "muted", label: "Spun down" };
      case "failed":
        return { tone: "error", label: "Failed" };
      case "merged":
        return { tone: "muted", label: "Completed" };
    }
  }

  const m = node.mission;
  const run = topology.captain_run_states[m.id] ?? null;
  if (isRunningRun(run)) {
    return {
      tone: "busy",
      label: run?.detail || "Thinking...",
      startedAt: run?.started_at ?? run?.updated_at ?? null,
      phase: run?.phase,
    };
  }
  if (isQueuedRun(run)) {
    return {
      tone: "queued",
      label: run?.detail || "Queued",
      startedAt: run?.started_at ?? run?.updated_at ?? null,
      phase: "queued",
    };
  }
  if (run?.phase === "error") {
    return { tone: "error", label: run.detail || "Error", phase: "error" };
  }
  const openInbox = topology.open_inbox_counts[m.id] ?? 0;
  if (openInbox > 0) {
    return {
      tone: "attention",
      label: openInbox > 1 ? `Attention (${openInbox})` : "Needs attention",
    };
  }
  if (!connectedPlans.has(m.captain_provider)) {
    return { tone: "muted", label: "No plan" };
  }
  const mCrew = topology.workers.filter((w) => w.mission_id === m.id);
  if (
    isCaptainInactive(
      m,
      mCrew,
      run,
      openInbox,
      nowSecs,
      thresholdMins,
      topology.worker_run_states,
    )
  ) {
    const idleDur = formatIdleDuration(m.updated_at, nowSecs);
    return { tone: "muted", label: `Inactive · ${idleDur}` };
  }
  if (m.captain_session_id || run?.session_active) {
    return { tone: "live", label: "Session active" };
  }
  return { tone: "ready", label: "Ready" };
}

function buildCurvePath(
  from: PositionedNode,
  to: PositionedNode,
  kind: "hierarchy" | "peer" | "sibling",
  layoutMode: MapLayoutMode = "tree",
): { readonly path: string; readonly midX: number; readonly midY: number } {
  if (layoutMode === "orbit" && kind === "hierarchy") {
    const x1 = from.x + from.w / 2;
    const y1 = from.y + from.h / 2;
    const x2 = to.x + to.w / 2;
    const y2 = to.y + to.h / 2;
    const path = `M ${x1} ${y1} L ${x2} ${y2}`;
    return { path, midX: (x1 + x2) / 2, midY: (y1 + y2) / 2 };
  }
  if (layoutMode === "orbit" && kind === "sibling") {
    const x1 = from.x + from.w / 2;
    const y1 = from.y + from.h / 2;
    const x2 = to.x + to.w / 2;
    const y2 = to.y + to.h / 2;
    const dx = x2 - x1;
    const dy = y2 - y1;
    const dist = Math.hypot(dx, dy) || 1;
    const bend = Math.min(48, Math.max(18, dist * 0.18));
    const nx = -dy / dist;
    const ny = dx / dist;
    const cx = (x1 + x2) / 2 + nx * bend;
    const cy = (y1 + y2) / 2 + ny * bend;
    const path = `M ${x1} ${y1} Q ${cx} ${cy}, ${x2} ${y2}`;
    return { path, midX: (x1 + x2) / 2 + nx * bend * 0.5, midY: (y1 + y2) / 2 + ny * bend * 0.5 };
  }
  if (kind === "hierarchy") {
    const x1 = from.x + from.w / 2;
    const y1 = from.y + from.h;
    const x2 = to.x + to.w / 2;
    const y2 = to.y;
    const dy = Math.max(28, Math.abs(y2 - y1) * 0.52);
    const path = `M ${x1} ${y1} C ${x1} ${y1 + dy}, ${x2} ${y2 - dy}, ${x2} ${y2}`;
    return { path, midX: (x1 + x2) / 2, midY: (y1 + y2) / 2 };
  }
  if (kind === "peer") {
    const leftToRight = from.x <= to.x;
    const x1 = leftToRight ? from.x + from.w : from.x;
    const y1 = from.y + from.h * 0.42;
    const x2 = leftToRight ? to.x : to.x + to.w;
    const y2 = to.y + to.h * 0.42;
    const lift = Math.min(82, Math.max(36, Math.abs(x2 - x1) * 0.16));
    const cx = (x1 + x2) / 2;
    const cy = Math.min(y1, y2) - lift;
    const path = `M ${x1} ${y1} Q ${cx} ${cy}, ${x2} ${y2}`;
    return { path, midX: cx, midY: (y1 + y2) / 2 - lift * 0.55 };
  }
  const leftToRight = from.x <= to.x;
  const x1 = leftToRight ? from.x + from.w * 0.72 : from.x + from.w * 0.28;
  const y1 = from.y;
  const x2 = leftToRight ? to.x + to.w * 0.28 : to.x + to.w * 0.72;
  const y2 = to.y;
  const lift = Math.min(54, Math.max(34, Math.abs(x2 - x1) * 0.2));
  const cx = (x1 + x2) / 2;
  const cy = Math.min(y1, y2) - lift;
  const path = `M ${x1} ${y1} Q ${cx} ${cy}, ${x2} ${y2}`;
  return { path, midX: cx, midY: Math.min(y1, y2) - lift * 0.65 };
}

function buildDirectedCurvePath(
  from: PositionedNode,
  to: PositionedNode,
  layoutMode: MapLayoutMode = "tree",
): { readonly path: string; readonly midX: number; readonly midY: number } {
  if (layoutMode === "orbit") {
    const sameMission = from.mission.id === to.mission.id;
    const isParentChild =
      sameMission &&
      ((from.kind === "captain" && to.worker?.parent_worker_id === null) ||
        (to.kind === "captain" && from.worker?.parent_worker_id === null) ||
        from.worker?.id === to.worker?.parent_worker_id ||
        to.worker?.id === from.worker?.parent_worker_id);
    if (!sameMission) {
      return buildCurvePath(from, to, "peer", "orbit");
    }
    if (isParentChild) {
      const x1 = from.x + from.w / 2;
      const y1 = from.y + from.h / 2;
      const x2 = to.x + to.w / 2;
      const y2 = to.y + to.h / 2;
      return { path: `M ${x1} ${y1} L ${x2} ${y2}`, midX: (x1 + x2) / 2, midY: (y1 + y2) / 2 };
    }
    return buildCurvePath(from, to, "sibling", "orbit");
  }
  if (Math.abs(from.y - to.y) < 16) {
    const kind = from.mission.id !== to.mission.id ? "peer" : "sibling";
    return buildCurvePath(from, to, kind, "tree");
  }
  const goingDown = from.y < to.y;
  const x1 = from.x + from.w / 2;
  const y1 = goingDown ? from.y + from.h : from.y;
  const x2 = to.x + to.w / 2;
  const y2 = goingDown ? to.y : to.y + to.h;
  const dy = Math.max(28, Math.abs(y2 - y1) * 0.52);
  const c1y = goingDown ? y1 + dy : y1 - dy;
  const c2y = goingDown ? y2 - dy : y2 + dy;
  const path = `M ${x1} ${y1} C ${x1} ${c1y}, ${x2} ${c2y}, ${x2} ${y2}`;
  return { path, midX: (x1 + x2) / 2, midY: (y1 + y2) / 2 };
}

function formatBytes(n: number): string {
  if (n < 1024) {
    return `${n} B`;
  }
  return `${(n / 1024).toFixed(1)} KB`;
}

function formatTime(unixSecs: number): string {
  if (!unixSecs || unixSecs <= 0) {
    return "";
  }
  return new Date(unixSecs * 1000).toLocaleTimeString([], {
    hour: "numeric",
    minute: "2-digit",
  });
}

function shortPreview(raw: string, maxLen = 68): string {
  const oneLine = raw.replace(/\s+/g, " ").trim();
  if (oneLine.length <= maxLen) {
    return oneLine;
  }
  return `${oneLine.slice(0, maxLen - 1)}…`;
}

export function FleetPlane({
  topology,
  client,
  liveModels,
  planUsage,
  providerMode,
  chatRevision,
  focusMissionId,
  onRefreshTopology,
  onOpenFile,
  onOpenNewFile,
  onExpandToRoom,
  onOpenPeerConvo,
  onOpenPlanUsage,
  leftRailCollapsed = false,
  onExpandLeftRail,
}: Props) {
  const [layoutMode, setLayoutMode] = useState<MapLayoutMode>(() => {
    try {
      const saved = localStorage.getItem("captain.mapLayout");
      if (saved === "tree" || saved === "orbit") {
        return saved;
      }
    } catch {
      return "orbit";
    }
    return "orbit";
  });
  const [collapsedBranches, setCollapsedBranches] = useState<ReadonlySet<string>>(() => new Set());
  const [showPastCrew, setShowPastCrew] = useState(false);
  const inactiveThresholdMins = useInactiveThresholdMins();
  const activityNowSecs = useActivityClockSecs();
  const [zoom, setZoom] = useState(0.92);
  const [pan, setPan] = useState({ x: 24, y: 20 });
  const [dragging, setDragging] = useState(false);
  const [hoveredFileId, setHoveredFileId] = useState<string | null>(null);
  const [pinnedFileId, setPinnedFileId] = useState<string | null>(null);
  const [openedMapFile, setOpenedMapFile] = useState<SharedFile | null>(null);
  const [openedMapFileLoading, setOpenedMapFileLoading] = useState(false);
  const [hoveredNodeKey, setHoveredNodeKey] = useState<string | null>(null);
  const [poppedNode, setPoppedNode] = useState<NodeTarget | null>(null);
  const [popWidth, setPopWidth] = useState<number>(() => {
    try {
      const saved = Number(localStorage.getItem("captain.mapChatWidth"));
      if (Number.isFinite(saved) && saved >= 320 && saved <= 920) {
        return saved;
      }
    } catch {
      return 408;
    }
    return 408;
  });
  const [resizingPop, setResizingPop] = useState(false);
  const popResizeOriginRef = useRef<{ startX: number; startW: number } | null>(null);
  const autoFittedRef = useRef(false);
  const [popMessages, setPopMessages] = useState<readonly ChatMessage[]>([]);
  const [popMessagesKey, setPopMessagesKey] = useState<string | null>(null);
  const [popHasMore, setPopHasMore] = useState(false);
  const [popLoadingOlder, setPopLoadingOlder] = useState(false);
  const [popVisibleCount, setPopVisibleCount] = useState(MAP_CHAT_WINDOW_STEP);
  const [popWindowStartId, setPopWindowStartId] = useState<string | null>(null);
  const [popScrolledUp, setPopScrolledUp] = useState(false);
  const [popLoading, setPopLoading] = useState(false);
  const [popDraftsByKey, setPopDraftsByKey] = useState<Readonly<Record<string, string>>>({});
  const [popSendingByKey, setPopSendingByKey] = useState<Readonly<Record<string, boolean>>>({});
  const [popAttachmentsByKey, setPopAttachmentsByKey] = useState<
    Readonly<Record<string, readonly PendingAttachment[]>>
  >({});
  const popAttachmentsRef = useRef(popAttachmentsByKey);
  popAttachmentsRef.current = popAttachmentsByKey;
  const [popDraggingFiles, setPopDraggingFiles] = useState(false);
  const popDragDepthRef = useRef(0);
  const popFileInputRef = useRef<HTMLInputElement | null>(null);
  const popAttachSeqRef = useRef(0);
  const activePopKey = poppedNode?.key ?? "";
  const popDesiredKeyRef = useRef<string | null>(poppedNode?.key ?? null);
  // why: update synchronously during render so stale map-popover responses never overwrite a newly selected node
  popDesiredKeyRef.current = poppedNode?.key ?? null;
  const popCacheRef = useRef<Map<string, { messages: readonly ChatMessage[]; hasMore: boolean }>>(
    new Map(),
  );
  const popSeqMapRef = useRef<Map<string, number>>(new Map());
  const popSeqCounterRef = useRef(0);
  const popText = activePopKey ? popDraftsByKey[activePopKey] ?? "" : "";
  const popSending = activePopKey ? Boolean(popSendingByKey[activePopKey]) : false;
  const popPendingAttachments = activePopKey ? popAttachmentsByKey[activePopKey] ?? [] : [];
  const popReadyAttachments = popPendingAttachments.filter(
    (item) => item.status === "ready" && item.uploaded !== null,
  );
  const popHasUploadingAttachments = popPendingAttachments.some(
    (item) => item.status === "uploading",
  );

  useEffect(() => {
    popDragDepthRef.current = 0;
    setPopDraggingFiles(false);
  }, [activePopKey]);

  useEffect(() => {
    return () => {
      for (const list of Object.values(popAttachmentsRef.current)) {
        for (const item of list) {
          revokePendingPreview(item);
        }
      }
    };
  }, []);

  function removePopAttachment(targetKey: string, localId: string) {
    setPopAttachmentsByKey((prev) => {
      const existing = prev[targetKey];
      if (!existing) {
        return prev;
      }
      const removed = existing.find((item) => item.localId === localId);
      if (removed) {
        revokePendingPreview(removed);
      }
      const nextList = existing.filter((item) => item.localId !== localId);
      if (nextList.length === 0) {
        const next = { ...prev };
        delete next[targetKey];
        return next;
      }
      return { ...prev, [targetKey]: nextList };
    });
  }

  function handlePopAttachFiles(incoming: readonly File[]) {
    if (!poppedNode || !poppedMission || poppedIsTerminal || incoming.length === 0) {
      return;
    }
    const targetKey = poppedNode.key;
    const targetMissionId = poppedNode.missionId;
    const existingCount = (popAttachmentsRef.current[targetKey] ?? []).length;
    const remainingSlots = Math.max(0, MAX_CHAT_ATTACHMENTS - existingCount);
    if (remainingSlots === 0) {
      setPopErr(`A message can include at most ${MAX_CHAT_ATTACHMENTS} attachments.`);
      return;
    }
    const toProcess = incoming.slice(0, remainingSlots);
    if (incoming.length > remainingSlots) {
      setPopErr(
        `Only the first ${remainingSlots} file(s) were added (max ${MAX_CHAT_ATTACHMENTS} per message).`,
      );
    } else {
      setPopErr(null);
    }

    const queued: { readonly entry: PendingAttachment; readonly file: File }[] = [];
    for (const file of toProcess) {
      popAttachSeqRef.current += 1;
      const localId = `pop-att-${Date.now()}-${popAttachSeqRef.current}`;
      const displayName = file.name.trim() || "attachment.bin";
      const mimeType = file.type || "application/octet-stream";
      if (file.size > MAX_ATTACHMENT_BYTES) {
        setPopErr(`"${displayName}" exceeds the 25 MB upload limit.`);
        continue;
      }
      const previewUrl = isImageAttachment(mimeType, displayName)
        ? URL.createObjectURL(file)
        : null;
      queued.push({
        file,
        entry: {
          localId,
          name: displayName,
          mimeType,
          sizeBytes: file.size,
          previewUrl,
          status: "uploading",
          uploaded: null,
          error: null,
        },
      });
    }
    if (queued.length === 0) {
      return;
    }

    setPopAttachmentsByKey((prev) => ({
      ...prev,
      [targetKey]: [...(prev[targetKey] ?? []), ...queued.map((q) => q.entry)],
    }));

    for (const { entry, file } of queued) {
      void client
        .uploadWorkspaceAttachment(targetMissionId, file)
        .then((uploaded) => {
          setPopAttachmentsByKey((prev) => {
            const list = prev[targetKey];
            if (!list) {
              return prev;
            }
            return {
              ...prev,
              [targetKey]: list.map((item) =>
                item.localId === entry.localId
                  ? {
                      ...item,
                      name: uploaded.name || item.name,
                      mimeType: uploaded.mime_type || item.mimeType,
                      sizeBytes: uploaded.size_bytes,
                      status: "ready" as const,
                      uploaded,
                      error: null,
                    }
                  : item,
              ),
            };
          });
        })
        .catch((eObj: unknown) => {
          const msg = eObj instanceof Error ? eObj.message : "Upload failed.";
          setPopAttachmentsByKey((prev) => {
            const list = prev[targetKey];
            if (!list) {
              return prev;
            }
            return {
              ...prev,
              [targetKey]: list.map((item) =>
                item.localId === entry.localId
                  ? { ...item, status: "error" as const, error: msg }
                  : item,
              ),
            };
          });
        });
    }
  }

  function handlePopFileInputChange(e: ChangeEvent<HTMLInputElement>) {
    const files = e.target.files ? Array.from(e.target.files) : [];
    e.target.value = "";
    if (files.length > 0) {
      handlePopAttachFiles(files);
    }
  }

  function handlePopDragEnter(e: DragEvent<HTMLElement>) {
    if (poppedIsTerminal || !hasDraggedFiles(e.dataTransfer)) {
      return;
    }
    e.preventDefault();
    popDragDepthRef.current += 1;
    setPopDraggingFiles(true);
  }

  function handlePopDragOver(e: DragEvent<HTMLElement>) {
    if (poppedIsTerminal || !hasDraggedFiles(e.dataTransfer)) {
      return;
    }
    e.preventDefault();
    e.dataTransfer.dropEffect = "copy";
  }

  function handlePopDragLeave(e: DragEvent<HTMLElement>) {
    if (popDragDepthRef.current <= 0) {
      return;
    }
    e.preventDefault();
    popDragDepthRef.current = Math.max(0, popDragDepthRef.current - 1);
    if (popDragDepthRef.current === 0) {
      setPopDraggingFiles(false);
    }
  }

  function handlePopDrop(e: DragEvent<HTMLElement>) {
    popDragDepthRef.current = 0;
    setPopDraggingFiles(false);
    if (poppedIsTerminal) {
      return;
    }
    const files = Array.from(e.dataTransfer.files);
    if (files.length > 0) {
      e.preventDefault();
      handlePopAttachFiles(files);
    }
  }

  function setPopDraft(key: string, val: string) {
    if (!key) {
      return;
    }
    setPopDraftsByKey((prev) => {
      if (val.length === 0) {
        if (!(key in prev)) {
          return prev;
        }
        const next = { ...prev };
        delete next[key];
        return next;
      }
      return { ...prev, [key]: val };
    });
  }

  function setPopNodeSending(key: string, active: boolean) {
    if (!key) {
      return;
    }
    setPopSendingByKey((prev) => {
      if (!active) {
        if (!(key in prev)) {
          return prev;
        }
        const next = { ...prev };
        delete next[key];
        return next;
      }
      return { ...prev, [key]: true };
    });
  }
  const [popErr, setPopErr] = useState<string | null>(null);
  const [popAwaitingReply, setPopAwaitingReply] = useState<{
    readonly key: string;
    readonly replyCount: number;
    readonly startedAtUnix: number;
  } | null>(null);
  const [liveClockMs, setLiveClockMs] = useState(() => Date.now());
  const [activePulses, setActivePulses] = useState<readonly ActivePulse[]>([]);
  const [replayEpoch, setReplayEpoch] = useState(0);

  const stageRef = useRef<HTMLDivElement | null>(null);
  const dragOriginRef = useRef<{ x: number; y: number; panX: number; panY: number } | null>(null);
  const seenSignalsRef = useRef<Set<string>>(new Set());
  const initialReplayDoneRef = useRef(false);
  const popScrollRef = useRef<HTMLDivElement | null>(null);
  const popInputRef = useRef<HTMLTextAreaElement | null>(null);
  const popLoadedKeyRef = useRef<string | null>(null);
  const popForceScrollBottomRef = useRef(true);
  const popIsAtBottomRef = useRef(true);
  const popProgrammaticScrollRef = useRef(false);
  const popPendingAnchorRef = useRef<{ prevHeight: number; prevTop: number } | null>(null);
  const popMessagesRef = useRef<readonly ChatMessage[]>([]);
  const pulseCounterRef = useRef(0);

  useLayoutEffect(() => {
    const el = popInputRef.current;
    if (!el) {
      return;
    }
    el.style.height = "auto";
    const maxPx = 168;
    const nextPx = Math.min(maxPx, Math.max(36, el.scrollHeight));
    el.style.height = `${nextPx}px`;
    el.style.overflowY = el.scrollHeight > maxPx ? "auto" : "hidden";
  }, [popText, poppedNode?.key]);

  const connectedPlans = useMemo(
    () => new Set(planUsage.filter((p) => p.account_count > 0).map((p) => p.plan)),
    [planUsage],
  );

  const layout = useMemo(() => {
    if (!topology) {
      return {
        nodes: [] as PositionedNode[],
        nodeMap: new Map<string, PositionedNode>(),
        zones: [] as FleetZone[],
        edges: [] as PlaneEdge[],
        canvasW: 960,
        canvasH: 600,
      };
    }

    const projectNameById = new Map<string, string>();
    for (const p of topology.projects) {
      projectNameById.set(p.id, p.name);
    }
    const workspaceByMission = new Map<string, { sharedDir: string; files: readonly SharedFileMeta[] }>();
    for (const ws of topology.workspaces) {
      workspaceByMission.set(ws.mission_id, { sharedDir: ws.shared_dir, files: ws.files });
    }

    const nodes: PositionedNode[] = [];
    const nodeMap = new Map<string, PositionedNode>();
    const zones: FleetZone[] = [];
    const hierarchyEdges: PlaneEdge[] = [];

    let cursorX = CANVAS_PAD;
    let maxZoneBottom = CANVAS_PAD + 360;

    const compactZones = new Set<string>();

    for (const mission of topology.missions) {
      const mWorkers = topology.workers.filter((w) => {
        if (w.mission_id !== mission.id) {
          return false;
        }
        const activity = classifyWorkerActivity(
          w,
          topology.worker_run_states[w.id] ?? null,
          activityNowSecs,
          inactiveThresholdMins,
        );
        return showPastCrew || activity === "live";
      });
      const visibleIds = new Set(mWorkers.map((w) => w.id));
      const allChildrenByParent = new Map<string, Worker[]>();
      const rootChildren: Worker[] = [];

      for (const w of mWorkers) {
        if (w.parent_worker_id && visibleIds.has(w.parent_worker_id)) {
          const list = allChildrenByParent.get(w.parent_worker_id) ?? [];
          list.push(w);
          allChildrenByParent.set(w.parent_worker_id, list);
        } else {
          rootChildren.push(w);
        }
      }

      const descendantCountCache = new Map<string, number>();
      const countDescendants = (wId: string): number => {
        const cached = descendantCountCache.get(wId);
        if (cached !== undefined) {
          return cached;
        }
        const kids = allChildrenByParent.get(wId) ?? [];
        let total = kids.length;
        for (const k of kids) {
          total += countDescendants(k.id);
        }
        descendantCountCache.set(wId, total);
        return total;
      };

      const childrenByParent = new Map<string, Worker[]>();
      for (const [pid, kids] of allChildrenByParent.entries()) {
        if (!collapsedBranches.has(pid)) {
          childrenByParent.set(pid, kids);
        }
      }

      const wsInfo = workspaceByMission.get(mission.id) ?? { sharedDir: "", files: [] };
      const zoneX = cursorX;
      const zoneY = CANVAS_PAD;
      const zoneNodeKeys: string[] = [];
      const orbitRings: OrbitRing[] = [];
      const capKey = nodeKey(mission.id, null);

      let zoneW = 420;
      let dockY = zoneY + ZONE_HEAD_H + NODE_H + ZONE_BODY_PAD_BOTTOM;
      let compactMode = false;

      if (layoutMode === "orbit") {
        const useCompactOrbs =
          mWorkers.length >= COMPACT_CREW_THRESHOLD || zoom < SEMANTIC_ZOOM_THRESHOLD;
        compactMode = useCompactOrbs;
        if (useCompactOrbs) {
          compactZones.add(mission.id);
        }
        const capW = useCompactOrbs ? CAP_ORB_W : ORBIT_CARD_W;
        const capH = useCompactOrbs ? CAP_ORB_H : ORBIT_CARD_H;
        const itemW = useCompactOrbs ? ORB_W : ORBIT_CARD_W;
        const itemH = useCompactOrbs ? ORB_H : ORBIT_CARD_H;
        const hasVisibleDeepChildren = rootChildren.some(
          (r) => (childrenByParent.get(r.id)?.length ?? 0) > 0,
        );

        const filesStripW =
          wsInfo.files.length > 0
            ? Math.min(
                wsInfo.files.length * FILE_CHIP_W +
                  Math.max(0, wsInfo.files.length - 1) * FILE_CHIP_GAP,
                680,
              )
            : 260;

        if (rootChildren.length === 0) {
          const innerW = Math.max(capW + 120, filesStripW, 348);
          zoneW = innerW + ZONE_PAD_X * 2;
          const cx = zoneX + zoneW / 2;
          const cy = zoneY + ZONE_HEAD_H + Math.max(100, capH / 2 + 24);
          const capNode: PositionedNode = {
            key: capKey,
            kind: "captain",
            mission,
            worker: null,
            x: Math.round(cx - capW / 2),
            y: Math.round(cy - capH / 2),
            w: capW,
            h: capH,
            depth: 0,
            compact: useCompactOrbs,
            descendantCount: 0,
            collapsed: false,
          };
          nodes.push(capNode);
          nodeMap.set(capKey, capNode);
          zoneNodeKeys.push(capKey);
          dockY = Math.round(cy + capH / 2 + 38);
        } else if (rootChildren.length > 9 && !hasVisibleDeepChildren) {
          const shells: { r: number; workers: Worker[] }[] = [];
          const orbArcStep = 104;
          let idx = 0;
          let shellIdx = 0;
          while (idx < rootChildren.length) {
            const r = 166 + shellIdx * 114;
            const cap = Math.max(9, Math.floor((2 * Math.PI * r) / orbArcStep));
            const remaining = rootChildren.length - idx;
            const take = Math.min(cap, remaining);
            shells.push({ r, workers: rootChildren.slice(idx, idx + take) });
            idx += take;
            shellIdx += 1;
          }

          const outerR = shells[shells.length - 1]!.r;
          const orbitBoundR = outerR + Math.max(itemW, itemH) / 2 + 26;
          const innerW = Math.max(orbitBoundR * 2, filesStripW, 420);
          zoneW = Math.round(innerW + ZONE_PAD_X * 2);
          const cx = zoneX + zoneW / 2;
          const cy = Math.round(zoneY + ZONE_HEAD_H + orbitBoundR);

          const capNode: PositionedNode = {
            key: capKey,
            kind: "captain",
            mission,
            worker: null,
            x: Math.round(cx - capW / 2),
            y: Math.round(cy - capH / 2),
            w: capW,
            h: capH,
            depth: 0,
            compact: useCompactOrbs,
            descendantCount: mWorkers.length,
            collapsed: false,
          };
          nodes.push(capNode);
          nodeMap.set(capKey, capNode);
          zoneNodeKeys.push(capKey);

          for (let sIdx = 0; sIdx < shells.length; sIdx += 1) {
            const shell = shells[sIdx]!;
            orbitRings.push({ cx, cy, r: shell.r });
            const n = shell.workers.length;
            const angleStep = (2 * Math.PI) / n;
            const baseAngle = -Math.PI / 2 + (sIdx % 2 === 1 ? angleStep / 2 : 0);
            for (let i = 0; i < n; i += 1) {
              const w = shell.workers[i]!;
              const theta = baseAngle + i * angleStep;
              const wx = Math.round(cx + Math.cos(theta) * shell.r - itemW / 2);
              const wy = Math.round(cy + Math.sin(theta) * shell.r - itemH / 2);
              const wk = nodeKey(mission.id, w.id);
              const desc = countDescendants(w.id);
              const wNode: PositionedNode = {
                key: wk,
                kind: "worker",
                mission,
                worker: w,
                x: wx,
                y: wy,
                w: itemW,
                h: itemH,
                depth: 1,
                compact: useCompactOrbs,
                descendantCount: desc,
                collapsed: collapsedBranches.has(w.id),
              };
              nodes.push(wNode);
              nodeMap.set(wk, wNode);
              zoneNodeKeys.push(wk);

              const curve = buildCurvePath(capNode, wNode, "hierarchy", "orbit");
              hierarchyEdges.push({
                id: `hier:${capNode.key}->${wNode.key}`,
                kind: "hierarchy",
                fromKey: capNode.key,
                toKey: wNode.key,
                path: curve.path,
                midX: curve.midX,
                midY: curve.midY,
                latestSignal: null,
              });
            }
          }
          dockY = Math.round(cy + orbitBoundR + 18);
        } else {
          const weightCache = new Map<string, number>();
          const depthCounts = new Map<number, number>();
          let maxVisDepth = 1;

          const measureWeight = (w: Worker, depth: number): number => {
            maxVisDepth = Math.max(maxVisDepth, depth);
            depthCounts.set(depth, (depthCounts.get(depth) ?? 0) + 1);
            const kids = childrenByParent.get(w.id) ?? [];
            if (kids.length === 0) {
              weightCache.set(w.id, 1);
              return 1;
            }
            let sum = 0;
            for (const k of kids) {
              sum += measureWeight(k, depth + 1);
            }
            const wt = Math.max(1, sum);
            weightCache.set(w.id, wt);
            return wt;
          };

          const totalWeight = rootChildren.reduce((acc, r) => acc + measureWeight(r, 1), 0);
          const ringStep = useCompactOrbs ? 114 : 168;
          const arcPitch = useCompactOrbs ? 104 : 228;
          let r1 = useCompactOrbs ? 160 : 206;
          if (totalWeight > 1) {
            r1 = Math.max(r1, Math.ceil((totalWeight * arcPitch) / (2 * Math.PI)));
          }
          for (const [d, cnt] of depthCounts.entries()) {
            if (cnt > 1) {
              const neededR = Math.ceil((cnt * arcPitch) / (2 * Math.PI));
              r1 = Math.max(r1, neededR - (d - 1) * ringStep);
            }
          }
          const rawNodes: {
            readonly key: string;
            readonly kind: "captain" | "worker";
            readonly worker: Worker | null;
            readonly cx: number;
            readonly cy: number;
            readonly w: number;
            readonly h: number;
            readonly depth: number;
            readonly desc: number;
            readonly collapsed: boolean;
            readonly parentKey: string | null;
          }[] = [
            {
              key: capKey,
              kind: "captain",
              worker: null,
              cx: 0,
              cy: 0,
              w: capW,
              h: capH,
              depth: 0,
              desc: mWorkers.length,
              collapsed: false,
              parentKey: null,
            },
          ];

          const collectRadialSubtree = (
            w: Worker,
            startAngle: number,
            endAngle: number,
            depth: number,
            parentKey: string,
          ) => {
            const theta = (startAngle + endAngle) / 2;
            const r = r1 + (depth - 1) * ringStep;
            const wk = nodeKey(mission.id, w.id);
            rawNodes.push({
              key: wk,
              kind: "worker",
              worker: w,
              cx: Math.cos(theta) * r,
              cy: Math.sin(theta) * r,
              w: itemW,
              h: itemH,
              depth,
              desc: countDescendants(w.id),
              collapsed: collapsedBranches.has(w.id),
              parentKey,
            });
            const kids = childrenByParent.get(w.id) ?? [];
            if (kids.length > 0) {
              const kidsWt = kids.reduce((acc, k) => acc + (weightCache.get(k.id) ?? 1), 0);
              let cursorAngle = startAngle;
              for (const kid of kids) {
                const span = ((weightCache.get(kid.id) ?? 1) / kidsWt) * (endAngle - startAngle);
                collectRadialSubtree(kid, cursorAngle, cursorAngle + span, depth + 1, wk);
                cursorAngle += span;
              }
            }
          };

          const startOffset = rootChildren.length === 2 ? -Math.PI * 0.72 : -Math.PI / 2;
          let cursorAngle = startOffset;
          for (const rootChild of rootChildren) {
            const wt = weightCache.get(rootChild.id) ?? 1;
            const span = (wt / Math.max(1, totalWeight)) * (2 * Math.PI);
            collectRadialSubtree(rootChild, cursorAngle, cursorAngle + span, 1, capKey);
            cursorAngle += span;
          }

          let minX = Infinity;
          let maxX = -Infinity;
          let minY = Infinity;
          let maxY = -Infinity;
          for (const rn of rawNodes) {
            minX = Math.min(minX, rn.cx - rn.w / 2);
            maxX = Math.max(maxX, rn.cx + rn.w / 2);
            minY = Math.min(minY, rn.cy - rn.h / 2);
            maxY = Math.max(maxY, rn.cy + rn.h / 2);
          }
          const pad = 28;
          const contentW = maxX - minX + pad * 2;
          const contentH = maxY - minY + pad * 2;
          const innerW = Math.max(contentW, filesStripW, 440);
          zoneW = Math.round(innerW + ZONE_PAD_X * 2);
          const shiftX = zoneX + (zoneW - (maxX - minX)) / 2 - minX;
          const shiftY = zoneY + ZONE_HEAD_H + pad - minY;
          const cx = Math.round(shiftX);
          const cy = Math.round(shiftY);

          for (let d = 1; d <= maxVisDepth; d += 1) {
            orbitRings.push({ cx, cy, r: r1 + (d - 1) * ringStep });
          }

          const localNodeMap = new Map<string, PositionedNode>();
          for (const rn of rawNodes) {
            const pNode: PositionedNode = {
              key: rn.key,
              kind: rn.kind,
              mission,
              worker: rn.worker,
              x: Math.round(rn.cx + shiftX - rn.w / 2),
              y: Math.round(rn.cy + shiftY - rn.h / 2),
              w: rn.w,
              h: rn.h,
              depth: rn.depth,
              compact: useCompactOrbs,
              descendantCount: rn.desc,
              collapsed: rn.collapsed,
            };
            nodes.push(pNode);
            nodeMap.set(pNode.key, pNode);
            localNodeMap.set(pNode.key, pNode);
            zoneNodeKeys.push(pNode.key);
          }

          for (const rn of rawNodes) {
            if (!rn.parentKey) {
              continue;
            }
            const pNode = localNodeMap.get(rn.parentKey);
            const cNode = localNodeMap.get(rn.key);
            if (!pNode || !cNode) {
              continue;
            }
            const curve = buildCurvePath(pNode, cNode, "hierarchy", "orbit");
            hierarchyEdges.push({
              id: `hier:${pNode.key}->${cNode.key}`,
              kind: cNode.depth >= 2 ? "subhierarchy" : "hierarchy",
              fromKey: pNode.key,
              toKey: cNode.key,
              path: curve.path,
              midX: curve.midX,
              midY: curve.midY,
              latestSignal: null,
            });
          }

          dockY = Math.round(zoneY + ZONE_HEAD_H + contentH + 18);
        }
      } else {
        const subtreeWidthCache = new Map<string, number>();
        const measureWorker = (w: Worker): number => {
          const cached = subtreeWidthCache.get(w.id);
          if (cached !== undefined) {
            return cached;
          }
          const kids = childrenByParent.get(w.id) ?? [];
          if (kids.length === 0) {
            subtreeWidthCache.set(w.id, NODE_W);
            return NODE_W;
          }
          const sum =
            kids.reduce((acc, k) => acc + measureWorker(k), 0) + (kids.length - 1) * H_GAP;
          const width = Math.max(NODE_W, sum);
          subtreeWidthCache.set(w.id, width);
          return width;
        };

        const treeInnerW =
          rootChildren.length === 0
            ? NODE_W
            : Math.max(
                NODE_W,
                rootChildren.reduce((acc, k) => acc + measureWorker(k), 0) +
                  (rootChildren.length - 1) * H_GAP,
              );

        const filesStripW =
          wsInfo.files.length > 0
            ? wsInfo.files.length * FILE_CHIP_W +
              Math.max(0, wsInfo.files.length - 1) * FILE_CHIP_GAP
            : 260;
        const zoneInnerW = Math.max(treeInnerW, Math.min(filesStripW, 680), 348);
        zoneW = zoneInnerW + ZONE_PAD_X * 2;
        let maxDepth = 0;

        const capNode: PositionedNode = {
          key: capKey,
          kind: "captain",
          mission,
          worker: null,
          x: zoneX + (zoneW - NODE_W) / 2,
          y: zoneY + ZONE_HEAD_H,
          w: NODE_W,
          h: NODE_H,
          depth: 0,
          compact: false,
          descendantCount: mWorkers.length,
          collapsed: false,
        };
        nodes.push(capNode);
        nodeMap.set(capKey, capNode);
        zoneNodeKeys.push(capKey);

        const placeWorkerSubtree = (
          w: Worker,
          leftX: number,
          level: number,
          parentNode: PositionedNode,
        ) => {
          maxDepth = Math.max(maxDepth, level);
          const subW = measureWorker(w);
          const wx = leftX + (subW - NODE_W) / 2;
          const wy = zoneY + ZONE_HEAD_H + level * (NODE_H + V_GAP);
          const wk = nodeKey(mission.id, w.id);
          const wNode: PositionedNode = {
            key: wk,
            kind: "worker",
            mission,
            worker: w,
            x: wx,
            y: wy,
            w: NODE_W,
            h: NODE_H,
            depth: level,
            compact: false,
            descendantCount: countDescendants(w.id),
            collapsed: collapsedBranches.has(w.id),
          };
          nodes.push(wNode);
          nodeMap.set(wk, wNode);
          zoneNodeKeys.push(wk);

          const curve = buildCurvePath(parentNode, wNode, "hierarchy", "tree");
          hierarchyEdges.push({
            id: `hier:${parentNode.key}->${wNode.key}`,
            kind: level >= 2 ? "subhierarchy" : "hierarchy",
            fromKey: parentNode.key,
            toKey: wNode.key,
            path: curve.path,
            midX: curve.midX,
            midY: curve.midY,
            latestSignal: null,
          });

          const kids = childrenByParent.get(w.id) ?? [];
          if (kids.length > 0) {
            const kidsTotalW =
              kids.reduce((acc, k) => acc + measureWorker(k), 0) + (kids.length - 1) * H_GAP;
            let childLeft = leftX + (subW - kidsTotalW) / 2;
            for (const kid of kids) {
              placeWorkerSubtree(kid, childLeft, level + 1, wNode);
              childLeft += measureWorker(kid) + H_GAP;
            }
          }
        };

        if (rootChildren.length > 0) {
          const totalRootsW =
            rootChildren.reduce((acc, k) => acc + measureWorker(k), 0) +
            (rootChildren.length - 1) * H_GAP;
          let rootLeft = zoneX + (zoneW - totalRootsW) / 2;
          for (const rootChild of rootChildren) {
            placeWorkerSubtree(rootChild, rootLeft, 1, capNode);
            rootLeft += measureWorker(rootChild) + H_GAP;
          }
        }

        const treeBottomY = zoneY + ZONE_HEAD_H + (maxDepth + 1) * NODE_H + maxDepth * V_GAP;
        dockY = treeBottomY + ZONE_BODY_PAD_BOTTOM;
      }

      const zoneH = dockY - zoneY + DOCK_H;

      const positionedFiles: PositionedFileChip[] = [];
      const chipsToPlace = wsInfo.files.slice(0, 6);
      let fileX = zoneX + ZONE_PAD_X;
      const fileY = dockY + 32;
      for (const f of chipsToPlace) {
        if (fileX + FILE_CHIP_W > zoneX + zoneW - ZONE_PAD_X && positionedFiles.length > 0) {
          break;
        }
        positionedFiles.push({
          id: `${mission.id}:${f.path}`,
          missionId: mission.id,
          file: f,
          x: fileX,
          y: fileY,
          w: FILE_CHIP_W,
          h: FILE_CHIP_H,
        });
        fileX += FILE_CHIP_W + FILE_CHIP_GAP;
      }

      zones.push({
        mission,
        projectName: mission.project_id ? projectNameById.get(mission.project_id) ?? null : null,
        sharedDir: wsInfo.sharedDir,
        x: zoneX,
        y: zoneY,
        w: zoneW,
        h: zoneH,
        dockY,
        dockH: DOCK_H,
        nodeKeys: zoneNodeKeys,
        totalAgentCount: 1 + mWorkers.length,
        compactMode,
        orbitRings,
        files: positionedFiles,
      });

      cursorX += zoneW + FLEET_GAP;
      maxZoneBottom = Math.max(maxZoneBottom, zoneY + zoneH);
    }

    const pairSignalMap = new Map<string, TopologySignal>();
    const edgeByUndirected = new Map<string, PlaneEdge>();
    for (const e of hierarchyEdges) {
      const k = [e.fromKey, e.toKey].sort().join("|");
      edgeByUndirected.set(k, e);
    }

    const extraEdges: PlaneEdge[] = [];
    for (const sig of topology.recent_signals) {
      const srcMid = sig.from_mission_id ?? sig.mission_id;
      const srcKey = nodeKey(srcMid, sig.from_worker_id);
      const dstKey = nodeKey(sig.to_mission_id, sig.to_worker_id);
      if (srcKey === dstKey) {
        continue;
      }
      const srcNode = nodeMap.get(srcKey);
      const dstNode = nodeMap.get(dstKey);
      if (!srcNode || !dstNode) {
        continue;
      }
      const undirected = [srcKey, dstKey].sort().join("|");
      pairSignalMap.set(undirected, sig);
      if (!edgeByUndirected.has(undirected)) {
        const kind = sig.relation === "peer_captain" ? "peer" : "sibling";
        if (kind === "sibling" && compactZones.has(srcNode.mission.id)) {
          continue;
        }
        const curve = buildCurvePath(srcNode, dstNode, kind, layoutMode);
        const edge: PlaneEdge = {
          id: `${kind}:${undirected}`,
          kind,
          fromKey: srcKey,
          toKey: dstKey,
          path: curve.path,
          midX: curve.midX,
          midY: curve.midY,
          latestSignal: sig,
        };
        edgeByUndirected.set(undirected, edge);
        extraEdges.push(edge);
      }
    }

    const edges = [...hierarchyEdges, ...extraEdges].map((e) => {
      const undirected = [e.fromKey, e.toKey].sort().join("|");
      return {
        ...e,
        latestSignal: pairSignalMap.get(undirected) ?? e.latestSignal,
      };
    });

    const canvasW = Math.max(960, cursorX - FLEET_GAP + CANVAS_PAD);
    const canvasH = Math.max(600, maxZoneBottom + CANVAS_PAD);
    return { nodes, nodeMap, zones, edges, canvasW, canvasH };
  }, [
    topology,
    showPastCrew,
    layoutMode,
    collapsedBranches,
    zoom < SEMANTIC_ZOOM_THRESHOLD,
    activityNowSecs,
    inactiveThresholdMins,
  ]);

  const fireSignalPulse = (sig: TopologySignal) => {
    const srcMid = sig.from_mission_id ?? sig.mission_id;
    const srcKey = nodeKey(srcMid, sig.from_worker_id);
    const dstKey = nodeKey(sig.to_mission_id, sig.to_worker_id);
    const srcNode = layout.nodeMap.get(srcKey);
    const dstNode = layout.nodeMap.get(dstKey);
    if (!srcNode || !dstNode || srcKey === dstKey) {
      return;
    }
    const curve = buildDirectedCurvePath(srcNode, dstNode, layoutMode);
    pulseCounterRef.current += 1;
    const uid = `pulse-${pulseCounterRef.current}-${sig.id}`;
    const pulse: ActivePulse = {
      uid,
      signal: sig,
      fromKey: srcKey,
      toKey: dstKey,
      path: curve.path,
      midX: curve.midX,
      midY: curve.midY,
    };
    setActivePulses((prev) => [...prev.slice(-5), pulse]);
    window.setTimeout(() => {
      setActivePulses((prev) => prev.filter((p) => p.uid !== uid));
    }, 4600);
  };

  useEffect(() => {
    if (!topology || topology.recent_signals.length === 0) {
      return;
    }
    if (!initialReplayDoneRef.current) {
      initialReplayDoneRef.current = true;
      for (const s of topology.recent_signals) {
        seenSignalsRef.current.add(s.id);
      }
      const recent = topology.recent_signals.slice(-3);
      const timers = recent.map((sig, idx) =>
        window.setTimeout(() => fireSignalPulse(sig), 220 + idx * 750),
      );
      return () => {
        for (const t of timers) {
          window.clearTimeout(t);
        }
      };
    }

    const fresh = topology.recent_signals.filter((s) => !seenSignalsRef.current.has(s.id));
    if (fresh.length === 0) {
      return;
    }
    for (const s of fresh) {
      seenSignalsRef.current.add(s.id);
    }
    const timers = fresh.slice(-4).map((sig, idx) =>
      window.setTimeout(() => fireSignalPulse(sig), idx * 450),
    );
    return () => {
      for (const t of timers) {
        window.clearTimeout(t);
      }
    };
  }, [topology, layout.nodeMap]);

  useEffect(() => {
    if (replayEpoch === 0 || !topology) {
      return;
    }
    const recent = topology.recent_signals.slice(-5);
    const timers = recent.map((sig, idx) =>
      window.setTimeout(() => fireSignalPulse(sig), idx * 550),
    );
    return () => {
      for (const t of timers) {
        window.clearTimeout(t);
      }
    };
  }, [replayEpoch]);

  useEffect(() => {
    if (!focusMissionId) {
      return;
    }
    const zone = layout.zones.find((z) => z.mission.id === focusMissionId);
    const stage = stageRef.current;
    if (!zone || !stage) {
      return;
    }
    const rect = stage.getBoundingClientRect();
    const availW = Math.max(320, rect.width - 48);
    const availH = Math.max(320, rect.height - 64);
    const fitZ = Math.min(0.95, Math.max(0.38, Math.min(availW / zone.w, availH / zone.h)));
    const nextZoom = Number(Math.min(zoom, fitZ).toFixed(2));
    const targetX = rect.width / 2 - (zone.x + zone.w / 2) * nextZoom;
    const targetY = Math.max(16, (rect.height - zone.h * nextZoom) / 2 - zone.y * nextZoom);
    if (nextZoom !== zoom) {
      setZoom(nextZoom);
    }
    setPan({ x: Math.round(targetX), y: Math.round(targetY) });
  }, [focusMissionId]);

  const lastTopologySignalId =
    topology && topology.recent_signals.length > 0
      ? topology.recent_signals[topology.recent_signals.length - 1]?.id ?? ""
      : "";

  const liveCounts = useMemo(() => {
    if (!topology) {
      return { thinking: 0, queued: 0 };
    }
    let thinking = 0;
    let queued = 0;
    for (const node of layout.nodes) {
      const st = resolveNodeStatus(
        node,
        topology,
        connectedPlans,
        activityNowSecs,
        inactiveThresholdMins,
      );
      if (st.tone === "busy") {
        thinking += 1;
      } else if (st.tone === "queued") {
        queued += 1;
      }
    }
    return { thinking, queued };
  }, [layout.nodes, topology, connectedPlans, activityNowSecs, inactiveThresholdMins]);

  const poppedPositioned = poppedNode ? layout.nodeMap.get(poppedNode.key) ?? null : null;
  const poppedMission = poppedPositioned?.mission ?? null;
  const poppedWorker = poppedPositioned?.worker ?? null;
  const poppedIsTerminal = poppedWorker !== null && isTerminalState(poppedWorker.state);
  const poppedStatus = useMemo(
    () =>
      poppedPositioned && topology
        ? resolveNodeStatus(
            poppedPositioned,
            topology,
            connectedPlans,
            activityNowSecs,
            inactiveThresholdMins,
          )
        : null,
    [poppedPositioned, topology, connectedPlans, activityNowSecs, inactiveThresholdMins],
  );
  const popMessagesReady = poppedNode !== null && popMessagesKey === poppedNode.key;
  const popAgentReplyCount = useMemo(
    () =>
      popMessagesReady
        ? popMessages.filter(
            (m) =>
              m.relation === "agent_reply" && (!m.recipient_name || m.recipient_name === "You"),
          ).length
        : 0,
    [popMessages, popMessagesReady],
  );
  const popIsAwaiting =
    popAwaitingReply !== null &&
    poppedNode !== null &&
    popAwaitingReply.key === poppedNode.key &&
    popAgentReplyCount <= popAwaitingReply.replyCount;
  const popIsLiveBusy = poppedStatus?.tone === "busy";
  const popIsLiveQueued = poppedStatus?.tone === "queued";
  const popShowThinking = popIsLiveBusy || popIsLiveQueued || popIsAwaiting;
  const popBusyElapsed = popShowThinking
    ? formatElapsedSecs(
        poppedStatus?.startedAt ?? popAwaitingReply?.startedAtUnix ?? null,
        liveClockMs,
      )
    : "";

  useEffect(() => {
    if (liveCounts.thinking === 0 && liveCounts.queued === 0 && !popShowThinking) {
      return;
    }
    setLiveClockMs(Date.now());
    const timer = window.setInterval(() => setLiveClockMs(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [liveCounts.thinking, liveCounts.queued, popShowThinking]);

  useEffect(() => {
    if (
      popAwaitingReply &&
      poppedNode &&
      popAwaitingReply.key === poppedNode.key &&
      popAgentReplyCount > popAwaitingReply.replyCount
    ) {
      setPopAwaitingReply(null);
    }
  }, [popAwaitingReply, poppedNode, popAgentReplyCount]);

  function cachePopPage(key: string, messages: readonly ChatMessage[], hasMore: boolean) {
    const cache = popCacheRef.current;
    cache.delete(key);
    cache.set(key, { messages, hasMore });
    if (cache.size > 60) {
      const oldest = cache.keys().next().value;
      if (oldest !== undefined) {
        cache.delete(oldest);
      }
    }
  }

  function fetchPopMessages(node: NodeTarget, isInitial: boolean) {
    const targetKey = node.key;
    const seq = ++popSeqCounterRef.current;
    popSeqMapRef.current.set(targetKey, seq);
    void client
      .listChat(node.missionId, node.workerId, { limit: 40 })
      .then((res) => {
        if (seq < (popSeqMapRef.current.get(targetKey) ?? 0)) {
          return;
        }
        const prevCached = popCacheRef.current.get(targetKey);
        const merged =
          prevCached && prevCached.messages.length > res.messages.length
            ? mergePopPages(prevCached.messages, res.messages, "latest")
            : res.messages;
        const nextHasMore =
          prevCached && merged.length > res.messages.length
            ? prevCached.hasMore
            : Boolean(res.has_more);
        cachePopPage(targetKey, merged, nextHasMore);

        if (popDesiredKeyRef.current !== targetKey) {
          return;
        }
        popLoadedKeyRef.current = targetKey;
        popMessagesRef.current = merged;
        setPopMessages(merged);
        setPopMessagesKey(targetKey);
        setPopHasMore(nextHasMore);
        setPopLoading(false);
      })
      .catch((eObj) => {
        if (popDesiredKeyRef.current !== targetKey) {
          return;
        }
        if (isInitial) {
          setPopErr(eObj instanceof Error ? eObj.message : "Failed loading conversation.");
          setPopLoading(false);
        }
      });
  }

  useEffect(() => {
    if (!poppedNode) {
      popLoadedKeyRef.current = null;
      popMessagesRef.current = [];
      popForceScrollBottomRef.current = true;
      popIsAtBottomRef.current = true;
      popPendingAnchorRef.current = null;
      setPopMessages([]);
      setPopMessagesKey(null);
      setPopHasMore(false);
      setPopLoadingOlder(false);
      setPopVisibleCount(MAP_CHAT_WINDOW_STEP);
      setPopWindowStartId(null);
      setPopScrolledUp(false);
      setPopLoading(false);
      setPopErr(null);
      setPopAwaitingReply(null);
      return;
    }
    popForceScrollBottomRef.current = true;
    popIsAtBottomRef.current = true;
    popPendingAnchorRef.current = null;
    setPopLoadingOlder(false);
    setPopVisibleCount(MAP_CHAT_WINDOW_STEP);
    setPopWindowStartId(null);
    setPopScrolledUp(false);
    setPopErr(null);
    setPopAwaitingReply(null);

    const cached = popCacheRef.current.get(poppedNode.key);
    if (cached) {
      popLoadedKeyRef.current = poppedNode.key;
      popMessagesRef.current = cached.messages;
      setPopMessages(cached.messages);
      setPopMessagesKey(poppedNode.key);
      setPopHasMore(cached.hasMore);
      setPopLoading(false);
      fetchPopMessages(poppedNode, false);
    } else {
      popLoadedKeyRef.current = null;
      popMessagesRef.current = [];
      setPopMessages([]);
      setPopMessagesKey(null);
      setPopHasMore(false);
      setPopLoading(true);
      fetchPopMessages(poppedNode, true);
    }
  }, [poppedNode?.key, poppedNode?.missionId, poppedNode?.workerId, client]);

  useEffect(() => {
    if (!poppedNode) {
      return;
    }
    // why: refresh without cancelling an in-flight initial load on SSE churn
    fetchPopMessages(poppedNode, false);
  }, [chatRevision, topology?.recent_signals.length, lastTopologySignalId]);

  useEffect(() => {
    if (!poppedNode) {
      return;
    }
    const pollMs = popShowThinking ? 1100 : 2400;
    const timer = window.setInterval(() => {
      fetchPopMessages(poppedNode, false);
      if (popShowThinking) {
        void onRefreshTopology();
      }
    }, pollMs);
    return () => {
      window.clearInterval(timer);
    };
  }, [
    poppedNode?.key,
    poppedNode?.missionId,
    poppedNode?.workerId,
    popShowThinking,
    client,
    onRefreshTopology,
  ]);

  useEffect(() => {
    function onKey(e: globalThis.KeyboardEvent) {
      if (e.key === "Escape") {
        if (openedMapFile || openedMapFileLoading) {
          setOpenedMapFile(null);
          setOpenedMapFileLoading(false);
          setPinnedFileId(null);
        } else if (poppedNode) {
          setPoppedNode(null);
        } else if (pinnedFileId) {
          setPinnedFileId(null);
        }
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [poppedNode, pinnedFileId, openedMapFile, openedMapFileLoading]);

  async function openMapFilePane(missionId: string, path: string, chipId: string) {
    setPoppedNode(null);
    setPinnedFileId(chipId);
    setOpenedMapFileLoading(true);
    try {
      const loaded = await client.readWorkspaceFile(missionId, path);
      setOpenedMapFile(loaded);
    } catch {
      setOpenedMapFile(null);
    } finally {
      setOpenedMapFileLoading(false);
    }
  }

  const activeFileId = pinnedFileId ?? hoveredFileId;
  const inspectedFile = useMemo(() => {
    if (!activeFileId) {
      return null;
    }
    for (const z of layout.zones) {
      for (const f of z.files) {
        if (f.id === activeFileId) {
          return { zone: z, chip: f };
        }
      }
    }
    return null;
  }, [activeFileId, layout.zones]);

  const inspectedNode = useMemo(() => {
    const k = hoveredNodeKey ?? poppedNode?.key ?? null;
    return k ? layout.nodeMap.get(k) ?? null : null;
  }, [hoveredNodeKey, poppedNode?.key, layout.nodeMap]);

  const activePulseEdgeSet = useMemo(() => {
    const s = new Set<string>();
    for (const p of activePulses) {
      s.add([p.fromKey, p.toKey].sort().join("|"));
    }
    return s;
  }, [activePulses]);

  const popThreadItems = useMemo(() => {
    if (!poppedMission || !popMessagesReady) {
      return [];
    }
    return popMessages.filter((m) => {
      if (
        m.relation === "human_direct" ||
        m.relation === "context_checkpoint" ||
        (m.relation === "agent_reply" && (!m.recipient_name || m.recipient_name === "You"))
      ) {
        return true;
      }
      if (
        m.relation === "parent_child" ||
        m.relation === "sibling" ||
        m.relation === "peer_captain"
      ) {
        if (poppedWorker) {
          return (
            m.from_worker_id === poppedWorker.id &&
            (m.to_worker_id !== poppedWorker.id || m.to_mission_id !== poppedWorker.mission_id)
          );
        }
        return (
          m.from_worker_id === null &&
          m.sender_role === "captain" &&
          (!m.from_mission_id || m.from_mission_id === poppedMission.id) &&
          (m.to_worker_id !== null || (m.to_mission_id !== null && m.to_mission_id !== poppedMission.id))
        );
      }
      return false;
    });
  }, [popMessages, popMessagesReady, poppedMission, poppedWorker]);

  const visiblePopItems = useMemo(() => {
    if (popWindowStartId) {
      const idx = popThreadItems.findIndex((item) => item.id === popWindowStartId);
      if (idx !== -1) {
        return popThreadItems.slice(idx);
      }
    }
    return popThreadItems.length > popVisibleCount
      ? popThreadItems.slice(popThreadItems.length - popVisibleCount)
      : popThreadItems;
  }, [popThreadItems, popVisibleCount, popWindowStartId]);
  const popHiddenLocalCount = Math.max(0, popThreadItems.length - visiblePopItems.length);
  const popCanLoadOlder = popHiddenLocalCount > 0 || popHasMore;
  const lastPopMessageId =
    visiblePopItems.length > 0 ? visiblePopItems[visiblePopItems.length - 1]?.id ?? "" : "";

  async function handleLoadOlderPop() {
    if (!poppedNode || popLoadingOlder || !popCanLoadOlder) {
      return;
    }
    const el = popScrollRef.current;
    if (el) {
      popPendingAnchorRef.current = { prevHeight: el.scrollHeight, prevTop: el.scrollTop };
    }
    if (popHiddenLocalCount > 0) {
      const curStart = Math.max(0, popThreadItems.length - visiblePopItems.length);
      const nextStart = Math.max(0, curStart - MAP_CHAT_WINDOW_STEP);
      setPopWindowStartId(popThreadItems[nextStart]?.id ?? null);
      setPopVisibleCount(popThreadItems.length - nextStart);
      return;
    }
    const oldest = popMessagesRef.current[0];
    if (!oldest) {
      setPopHasMore(false);
      return;
    }
    const targetKey = poppedNode.key;
    setPopLoadingOlder(true);
    setPopWindowStartId(null);
    setPopVisibleCount((c) => Math.max(c, popThreadItems.length) + 40);
    try {
      const res = await client.listChat(poppedNode.missionId, poppedNode.workerId, {
        limit: 40,
        beforeId: oldest.id,
      });
      if (popDesiredKeyRef.current !== targetKey) {
        return;
      }
      const nextSeq = ++popSeqCounterRef.current;
      popSeqMapRef.current.set(targetKey, nextSeq);
      const merged = mergePopPages(popMessagesRef.current, res.messages, "prepend");
      const nextHasMore = Boolean(res.has_more);
      popMessagesRef.current = merged;
      cachePopPage(targetKey, merged, nextHasMore);
      setPopMessages(merged);
      setPopMessagesKey(targetKey);
      setPopHasMore(nextHasMore);
    } catch {
      return;
    } finally {
      setPopLoadingOlder(false);
    }
  }

  useLayoutEffect(() => {
    const el = popScrollRef.current;
    if (!el || !poppedNode || popLoading || popLoadedKeyRef.current !== poppedNode.key) {
      return;
    }
    const anchor = popPendingAnchorRef.current;
    if (anchor) {
      popProgrammaticScrollRef.current = true;
      el.scrollTop = anchor.prevTop + (el.scrollHeight - anchor.prevHeight);
      window.requestAnimationFrame(() => {
        popProgrammaticScrollRef.current = false;
      });
      popPendingAnchorRef.current = null;
      if (!popIsAtBottomRef.current && popWindowStartId === null && visiblePopItems.length > 0) {
        setPopWindowStartId(visiblePopItems[0]!.id);
      }
      return;
    }
    if (popForceScrollBottomRef.current || popIsAtBottomRef.current) {
      popProgrammaticScrollRef.current = true;
      el.scrollTop = el.scrollHeight;
      window.requestAnimationFrame(() => {
        popProgrammaticScrollRef.current = false;
      });
      popForceScrollBottomRef.current = false;
      popIsAtBottomRef.current = true;
      setPopScrolledUp(false);
    }
  }, [visiblePopItems.length, lastPopMessageId, poppedNode?.key, popLoading, popShowThinking]);

  function resolveParticipant(
    missionId: string,
    workerId: string | null,
    fallbackName: string,
  ): PeerParticipant {
    if (workerId) {
      const w = topology?.workers.find((x) => x.id === workerId);
      return {
        missionId: w?.mission_id ?? missionId,
        workerId,
        name: w?.name ?? fallbackName,
        avatar: w?.avatar ?? fallbackName.toLowerCase(),
        isCaptain: false,
      };
    }
    const mObj = topology?.missions.find((x) => x.id === missionId);
    return {
      missionId: mObj?.id ?? missionId,
      workerId: null,
      name: mObj?.captain_name ?? fallbackName,
      avatar: mObj?.captain_avatar ?? fallbackName.toLowerCase(),
      isCaptain: true,
    };
  }

  function buildPeerConvoForMessage(m: ChatMessage): PeerConvoTarget | null {
    const srcMid = m.from_mission_id ?? m.mission_id;
    const srcWid = m.from_worker_id ?? null;
    const dstMid = m.to_mission_id ?? poppedNode?.missionId ?? m.mission_id;
    const dstWid = m.to_worker_id !== undefined ? m.to_worker_id : null;
    const sender = resolveParticipant(srcMid, srcWid, m.sender_name);
    const receiver = resolveParticipant(dstMid, dstWid, m.recipient_name || "Agent");
    if (sender.missionId === receiver.missionId && sender.workerId === receiver.workerId) {
      return null;
    }
    return { sender, receiver };
  }

  function buildPeerConvoForSignal(sig: TopologySignal): PeerConvoTarget | null {
    const srcMid = sig.from_mission_id ?? sig.mission_id;
    const srcWid = sig.from_worker_id ?? null;
    const sender = resolveParticipant(srcMid, srcWid, sig.sender_name);
    const receiver = resolveParticipant(sig.to_mission_id, sig.to_worker_id, sig.recipient_name);
    if (sender.missionId === receiver.missionId && sender.workerId === receiver.workerId) {
      return null;
    }
    return { sender, receiver };
  }

  function setMapLayout(mode: MapLayoutMode) {
    setLayoutMode(mode);
    setActivePulses([]);
    try {
      localStorage.setItem("captain.mapLayout", mode);
    } catch {
      return;
    }
  }

  function toggleBranch(workerId: string) {
    setCollapsedBranches((prev) => {
      const next = new Set(prev);
      if (next.has(workerId)) {
        next.delete(workerId);
      } else {
        next.add(workerId);
      }
      return next;
    });
  }

  function handleFitView() {
    const stage = stageRef.current;
    if (!stage) {
      setZoom(0.92);
      setPan({ x: 24, y: 20 });
      return;
    }
    const rect = stage.getBoundingClientRect();
    const availW = Math.max(320, rect.width - (poppedNode ? popWidth + 28 : 40));
    const availH = Math.max(320, rect.height - 64);
    const nextZoom = Math.min(1.05, Math.max(0.35, Math.min(availW / layout.canvasW, availH / layout.canvasH)));
    const nextX = Math.max(20, (availW - layout.canvasW * nextZoom) / 2);
    const nextY = Math.max(20, (availH - layout.canvasH * nextZoom) / 2);
    setZoom(Number(nextZoom.toFixed(2)));
    setPan({ x: Math.round(nextX), y: Math.round(nextY) });
  }

  useEffect(() => {
    if (!topology || layout.nodes.length === 0) {
      return;
    }
    if (!autoFittedRef.current) {
      autoFittedRef.current = true;
      const raf = window.requestAnimationFrame(() => handleFitView());
      return () => window.cancelAnimationFrame(raf);
    }
    return undefined;
  }, [topology !== null, layout.nodes.length]);

  useEffect(() => {
    if (!topology || layout.nodes.length === 0) {
      return;
    }
    const raf = window.requestAnimationFrame(() => handleFitView());
    return () => window.cancelAnimationFrame(raf);
  }, [layoutMode]);

  function handlePopResizeDown(e: PointerEvent<HTMLDivElement>) {
    if (e.button !== 0) {
      return;
    }
    e.preventDefault();
    e.stopPropagation();
    const origin = { startX: e.clientX, startW: popWidth };
    popResizeOriginRef.current = origin;
    setResizingPop(true);
    let latestW = popWidth;

    const onMove = (ev: globalThis.PointerEvent) => {
      const stageW = stageRef.current?.getBoundingClientRect().width ?? 1100;
      const maxW = Math.min(920, Math.max(380, Math.round(stageW - 44)));
      const delta = origin.startX - ev.clientX;
      latestW = Math.round(Math.min(maxW, Math.max(320, origin.startW + delta)));
      setPopWidth(latestW);
    };

    const onUp = () => {
      popResizeOriginRef.current = null;
      setResizingPop(false);
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
      try {
        localStorage.setItem("captain.mapChatWidth", String(latestW));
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
  }

  function handleCanvasPointerDown(e: PointerEvent<HTMLDivElement>) {
    if (e.button !== 0) {
      return;
    }
    const target = e.target as HTMLElement | null;
    if (
      target?.closest(
        "button, input, textarea, iframe, .plane-node, .plane-file-chip, .plane-chat-popover, .file-inspector-pane, .plane-toolbar, .plane-signal-chip",
      )
    ) {
      return;
    }
    setDragging(true);
    dragOriginRef.current = { x: e.clientX, y: e.clientY, panX: pan.x, panY: pan.y };
    e.currentTarget.setPointerCapture(e.pointerId);
  }

  function handleCanvasPointerMove(e: PointerEvent<HTMLDivElement>) {
    if (!dragging || !dragOriginRef.current) {
      return;
    }
    const dx = e.clientX - dragOriginRef.current.x;
    const dy = e.clientY - dragOriginRef.current.y;
    setPan({ x: dragOriginRef.current.panX + dx, y: dragOriginRef.current.panY + dy });
  }

  function handleCanvasPointerUp(e: PointerEvent<HTMLDivElement>) {
    if (dragging) {
      setDragging(false);
      dragOriginRef.current = null;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
    }
  }

  function handleCanvasWheel(e: WheelEvent<HTMLDivElement>) {
    const target = e.target as HTMLElement | null;
    if (target?.closest(".plane-chat-popover, .file-inspector-pane")) {
      return;
    }
    if (e.ctrlKey || e.metaKey) {
      e.preventDefault();
      const factor = e.deltaY < 0 ? 1.08 : 0.92;
      setZoom((z) => Number(Math.min(1.5, Math.max(0.35, z * factor)).toFixed(2)));
    } else {
      setPan((p) => ({ x: p.x - e.deltaX, y: p.y - e.deltaY }));
    }
  }

  async function submitPopChat() {
    if (!poppedNode || !poppedMission || poppedIsTerminal) {
      return;
    }
    const targetKey = poppedNode.key;
    const sentDraft = popDraftsByKey[targetKey] ?? "";
    const trimmed = sentDraft.trim();
    const pendingList = popAttachmentsRef.current[targetKey] ?? [];
    const uploadingNow = pendingList.some((item) => item.status === "uploading");
    const sentAttachments = pendingList.filter(
      (item) => item.status === "ready" && item.uploaded !== null,
    );
    const readyPaths = sentAttachments.map((item) => item.uploaded!.rel_path);
    if ((!trimmed && readyPaths.length === 0) || popSendingByKey[targetKey] || uploadingNow) {
      return;
    }
    const tooLarge = messageTooLargeError(trimmed);
    if (tooLarge) {
      setPopErr(tooLarge);
      return;
    }
    setPopErr(null);
    setPopNodeSending(targetKey, true);
    const prevReplies = popAgentReplyCount;
    try {
      const created = await client.sendChat({
        mission_id: poppedNode.missionId,
        target_worker_id: poppedNode.workerId,
        body: trimmed,
        ...(readyPaths.length > 0 ? { attachments: readyPaths } : {}),
      });
      setPopDraftsByKey((prev) => {
        const { [targetKey]: current = "", ...others } = prev;
        const rest = draftAfterSend(current, sentDraft);
        return rest ? { ...others, [targetKey]: rest } : others;
      });
      for (const item of sentAttachments) {
        removePopAttachment(targetKey, item.localId);
      }
      popForceScrollBottomRef.current = true;
      const sentSeq = ++popSeqCounterRef.current;
      popSeqMapRef.current.set(targetKey, sentSeq);
      const prevCached = popCacheRef.current.get(targetKey);
      const merged = mergePopPages(
        prevCached?.messages ??
          (popDesiredKeyRef.current === targetKey ? popMessagesRef.current : []),
        [created],
        "latest",
      );
      cachePopPage(targetKey, merged, prevCached?.hasMore ?? false);
      if (popDesiredKeyRef.current === targetKey) {
        popLoadedKeyRef.current = targetKey;
        popMessagesRef.current = merged;
        setPopMessages(merged);
        setPopMessagesKey(targetKey);
      }
      if (providerMode === "live") {
        setPopAwaitingReply({
          key: targetKey,
          replyCount: prevReplies,
          startedAtUnix: Math.floor(Date.now() / 1000),
        });
      }
      void onRefreshTopology();
    } catch (eObj) {
      setPopErr(eObj instanceof Error ? eObj.message : "Failed sending message.");
    } finally {
      setPopNodeSending(targetKey, false);
    }
  }

  function handlePopSubmit(e: FormEvent) {
    e.preventDefault();
    void submitPopChat();
  }

  const popClipboardPaste = useClipboardImagePaste(
    !poppedNode || poppedIsTerminal ? null : handlePopAttachFiles,
  );

  function handlePopKeyDown(e: KeyboardEvent<HTMLTextAreaElement>) {
    popClipboardPaste.onKeyDown(e);
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void submitPopChat();
    }
  }

  const latestSignal = topology?.recent_signals[topology.recent_signals.length - 1] ?? null;

  return (
    <main className="plane-stage" ref={stageRef} aria-label="2D Fleet Visual Plane">
      <div className="plane-toolbar">
        <div className="plane-toolbar-left">
          {leftRailCollapsed && onExpandLeftRail && (
            <button
              type="button"
              className="rail-toggle-btn"
              data-action="expand-left-rail"
              onClick={onExpandLeftRail}
              aria-label="Expand sidebar"
              title="Expand sidebar (Ctrl+B)"
            >
              <PanelLeftIcon size={15} />
            </button>
          )}
          <span className="plane-toolbar-title">Fleet map</span>
          {topology && (
            <span className="plane-toolbar-meta mono">
              {topology.missions.length}{" "}
              {topology.missions.length === 1 ? "captain" : "captains"} ·{" "}
              {
                topology.workers.filter(
                  (w) =>
                    classifyWorkerActivity(
                      w,
                      topology.worker_run_states[w.id] ?? null,
                      activityNowSecs,
                      inactiveThresholdMins,
                    ) === "live",
                ).length
              }{" "}
              active crew
            </span>
          )}
          {liveCounts.thinking > 0 && (
            <span className="plane-live-pill plane-live-thinking" data-plane-live-thinking>
              <span className="live-wave-bars" aria-hidden="true">
                <span />
                <span />
                <span />
              </span>
              <span>{liveCounts.thinking} thinking</span>
            </span>
          )}
          {liveCounts.queued > 0 && (
            <span className="plane-live-pill plane-live-queued" data-plane-live-queued>
              <span className="thinking-queued-dot" aria-hidden="true" />
              <span>{liveCounts.queued} queued</span>
            </span>
          )}
          {inspectedFile && (
            <span className="plane-vis-banner" data-file-visibility-banner>
              <span className="plane-vis-dot" aria-hidden="true" />
              <strong>{inspectedFile.chip.file.path}</strong> visible to{" "}
              {inspectedFile.zone.nodeKeys.length}{" "}
              {inspectedFile.zone.nodeKeys.length === 1 ? "agent" : "agents"} in{" "}
              {inspectedFile.zone.mission.captain_name}&apos;s shared workspace
              {pinnedFileId && (
                <>
                  <button
                    type="button"
                    className="plane-vis-btn"
                    onClick={() =>
                      void openMapFilePane(
                        inspectedFile.chip.missionId,
                        inspectedFile.chip.file.path,
                        inspectedFile.chip.id,
                      )
                    }
                  >
                    Open file
                  </button>
                  <button
                    type="button"
                    className="plane-vis-close"
                    aria-label="Clear file highlight"
                    onClick={() => {
                      setPinnedFileId(null);
                      setOpenedMapFile(null);
                      setOpenedMapFileLoading(false);
                    }}
                  >
                    ✕
                  </button>
                </>
              )}
            </span>
          )}
        </div>

        <div className="plane-toolbar-right">
          <div className="plane-layout-toggle" role="group" aria-label="Map layout mode">
            <button
              type="button"
              data-layout-mode="orbit"
              className={`plane-layout-btn ${layoutMode === "orbit" ? "plane-layout-btn-active" : ""}`}
              onClick={() => setMapLayout("orbit")}
              title="Concentric radial orbit around each Captain"
            >
              ◎ Orbit
            </button>
            <button
              type="button"
              data-layout-mode="tree"
              className={`plane-layout-btn ${layoutMode === "tree" ? "plane-layout-btn-active" : ""}`}
              onClick={() => setMapLayout("tree")}
              title="Top-down hierarchy tree"
            >
              ⌥ Tree
            </button>
          </div>
          {topology && topology.recent_signals.length > 0 && (
            <button
              type="button"
              className="btn-pill btn-pill-subtle"
              data-action="replay-signals"
              onClick={() => setReplayEpoch((v) => v + 1)}
              title="Replay recent message signals across the hierarchy"
            >
              ✦ Replay signals
            </button>
          )}
          <button
            type="button"
            className={`btn-pill ${showPastCrew ? "btn-pill-accent" : "btn-pill-ghost"}`}
            data-action="toggle-plane-past"
            onClick={() => setShowPastCrew((v) => !v)}
          >
            Show inactive &amp; past
          </button>
          <div className="plane-zoom-group" role="group" aria-label="Zoom controls">
            <button
              type="button"
              className="plane-zoom-btn"
              aria-label="Zoom out"
              onClick={() => setZoom((z) => Number(Math.max(0.35, z - 0.1).toFixed(2)))}
            >
              −
            </button>
            <span className="plane-zoom-pct mono">{Math.round(zoom * 100)}%</span>
            <button
              type="button"
              className="plane-zoom-btn"
              aria-label="Zoom in"
              onClick={() => setZoom((z) => Number(Math.min(1.5, z + 0.1).toFixed(2)))}
            >
              +
            </button>
            <button
              type="button"
              className="plane-zoom-btn plane-zoom-fit"
              onClick={handleFitView}
            >
              Fit
            </button>
          </div>
        </div>
      </div>

      <div
        className={`plane-viewport ${dragging ? "plane-viewport-dragging" : ""}`}
        onPointerDown={handleCanvasPointerDown}
        onPointerMove={handleCanvasPointerMove}
        onPointerUp={handleCanvasPointerUp}
        onPointerCancel={handleCanvasPointerUp}
        onWheel={handleCanvasWheel}
      >
        {!topology || layout.nodes.length === 0 ? (
          <div className="plane-empty">
            <p className="chat-empty-title">No Captains on the plane yet</p>
            <p className="chat-empty-sub">
              Click <strong>+ New</strong> on the left to launch a Captain and watch its crew
              hierarchy appear here.
            </p>
          </div>
        ) : (
          <div
            className="plane-world"
            style={{
              width: `${layout.canvasW}px`,
              height: `${layout.canvasH}px`,
              transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoom})`,
            }}
          >
            {layout.zones.map((zone) => {
              const isHighlightedWorkspace =
                inspectedFile?.zone.mission.id === zone.mission.id ||
                inspectedNode?.mission.id === zone.mission.id;
              const isDimmedWorkspace =
                inspectedFile !== null && inspectedFile.zone.mission.id !== zone.mission.id;
              return (
                <section
                  key={zone.mission.id}
                  data-fleet-zone={zone.mission.captain_name}
                  className={`plane-zone ${isHighlightedWorkspace ? "plane-zone-lit" : ""} ${isDimmedWorkspace ? "plane-zone-dim" : ""}`}
                  style={{
                    left: `${zone.x}px`,
                    top: `${zone.y}px`,
                    width: `${zone.w}px`,
                    height: `${zone.h}px`,
                  }}
                >
                  <div className="plane-zone-head">
                    <div className="plane-zone-title-wrap">
                      {zone.projectName && (
                        <span className="tiny-tag tiny-tag-muted plane-nowrap">{zone.projectName}</span>
                      )}
                      <span className="plane-zone-name">{zone.mission.captain_name}&apos;s fleet</span>
                      <span className="plane-zone-count mono">
                        {zone.nodeKeys.length} {zone.nodeKeys.length === 1 ? "agent" : "agents"}
                      </span>
                    </div>
                    <span className="plane-zone-scope-pill" title={zone.sharedDir || "Shared mission workspace"}>
                      ◇ Shared workspace · {zone.files.length}{" "}
                      {zone.files.length === 1 ? "file" : "files"}
                    </span>
                  </div>

                  <div
                    className="plane-dock"
                    style={{
                      top: `${zone.dockY - zone.y}px`,
                      height: `${zone.dockH}px`,
                    }}
                  >
                    <div className="plane-dock-head">
                      <span className="plane-dock-label">
                        Shared files · visible to{" "}
                        {zone.nodeKeys.length === 1
                          ? "1 agent"
                          : `all ${zone.nodeKeys.length} agents`}{" "}
                        in this fleet
                      </span>
                      <button
                        type="button"
                        className="plane-dock-add"
                        onClick={() => onOpenNewFile(zone.mission.id)}
                      >
                        + File
                      </button>
                    </div>
                    {zone.files.length === 0 && (
                      <div className="plane-dock-empty">
                        No shared files yet. Files dropped here are accessible to {zone.mission.captain_name} and every nested crewmate.
                      </div>
                    )}
                  </div>
                </section>
              );
            })}

            <svg
              className="plane-svg"
              width={layout.canvasW}
              height={layout.canvasH}
              viewBox={`0 0 ${layout.canvasW} ${layout.canvasH}`}
              aria-hidden="true"
            >
              <defs>
                <filter id="plane-glow" x="-40%" y="-40%" width="180%" height="180%">
                  <feGaussianBlur stdDeviation="3.5" result="blur" />
                  <feMerge>
                    <feMergeNode in="blur" />
                    <feMergeNode in="SourceGraphic" />
                  </feMerge>
                </filter>
                {layout.zones.map((zone) => (
                  <clipPath key={`clip:${zone.mission.id}`} id={`zone-clip-${zone.mission.id}`}>
                    <rect
                      x={zone.x + 2}
                      y={zone.y + ZONE_HEAD_H}
                      width={Math.max(0, zone.w - 4)}
                      height={Math.max(0, zone.dockY - zone.y - ZONE_HEAD_H)}
                    />
                  </clipPath>
                ))}
              </defs>

              {layout.zones.map((zone) => (
                <g key={`rings:${zone.mission.id}`} clipPath={`url(#zone-clip-${zone.mission.id})`}>
                  {zone.orbitRings.map((ring, rIdx) => (
                    <circle
                      key={`ring:${zone.mission.id}:${rIdx}`}
                      cx={ring.cx}
                      cy={ring.cy}
                      r={ring.r}
                      className="plane-orbit-ring"
                    />
                  ))}
                </g>
              ))}

              {layout.edges.map((edge) => {
                const undirected = [edge.fromKey, edge.toKey].sort().join("|");
                const isSignaling = activePulseEdgeSet.has(undirected);
                return (
                  <path
                    key={edge.id}
                    d={edge.path}
                    className={`plane-edge plane-edge-${edge.kind} ${isSignaling ? "plane-edge-signaling" : ""}`}
                  />
                );
              })}

              {inspectedFile &&
                inspectedFile.zone.nodeKeys.map((nk) => {
                  const targetNode = layout.nodeMap.get(nk);
                  if (!targetNode) {
                    return null;
                  }
                  const x1 = inspectedFile.chip.x + inspectedFile.chip.w / 2;
                  const y1 = inspectedFile.chip.y;
                  const x2 = targetNode.x + targetNode.w / 2;
                  const y2 = targetNode.y + targetNode.h;
                  const cy = (y1 + y2) / 2;
                  const isAuthor =
                    inspectedFile.chip.file.updated_by.toLowerCase() ===
                    (targetNode.worker ? targetNode.worker.name : targetNode.mission.captain_name).toLowerCase();
                  return (
                    <path
                      key={`vis:${inspectedFile.chip.id}:${nk}`}
                      d={`M ${x1} ${y1} C ${x1} ${cy}, ${x2} ${cy}, ${x2} ${y2}`}
                      className={`plane-vis-tether ${isAuthor ? "plane-vis-tether-author" : ""}`}
                    />
                  );
                })}

              {activePulses.map((pulse) => (
                <g key={pulse.uid} className="plane-pulse-group">
                  <path d={pulse.path} className="plane-pulse-trail" />
                  <circle r="5.5" className="plane-signal-orb" filter="url(#plane-glow)">
                    <animateMotion
                      dur="1.5s"
                      repeatCount="indefinite"
                      fill="freeze"
                      path={pulse.path}
                    />
                  </circle>
                </g>
              ))}
            </svg>

            {layout.zones.flatMap((zone) =>
              zone.files.map((chip) => {
                const isPinned = pinnedFileId === chip.id;
                const isLit =
                  activeFileId === chip.id ||
                  (inspectedNode !== null && inspectedNode.mission.id === chip.missionId);
                const ext = fileExtTag(chip.file.path);
                const readCount = chip.file.read_by?.length ?? 0;
                return (
                  <div
                    key={chip.id}
                    data-plane-file={chip.file.path}
                    className={`plane-file-chip ${isLit ? "plane-file-chip-lit" : ""} ${isPinned ? "plane-file-chip-pinned" : ""}`}
                    style={{
                      left: `${chip.x}px`,
                      top: `${chip.y}px`,
                      width: `${chip.w}px`,
                      height: `${chip.h}px`,
                    }}
                    onMouseEnter={() => setHoveredFileId(chip.id)}
                    onMouseLeave={() => setHoveredFileId((prev) => (prev === chip.id ? null : prev))}
                  >
                    <button
                      type="button"
                      className="plane-file-chip-main"
                      onClick={() => {
                        if (
                          isPinned &&
                          openedMapFile?.path === chip.file.path &&
                          openedMapFile?.mission_id === chip.missionId
                        ) {
                          setPinnedFileId(null);
                          setOpenedMapFile(null);
                          setOpenedMapFileLoading(false);
                        } else {
                          void openMapFilePane(chip.missionId, chip.file.path, chip.id);
                        }
                      }}
                      onDoubleClick={() => onOpenFile(chip.missionId, chip.file.path)}
                      title={`Click to open ${chip.file.path} and inspect which agents can see or have read it`}
                    >
                      <span className={`file-ext-badge file-ext-${ext.kind} file-ext-mini`}>
                        {ext.label}
                      </span>
                      <span className="plane-file-meta">
                        <span className="plane-file-name">{chip.file.path}</span>
                        <span className="plane-file-sub">
                          {chip.file.updated_by} · {formatBytes(chip.file.size_bytes)}
                          {readCount > 0 ? ` · 👁 ${readCount}` : ""}
                        </span>
                      </span>
                    </button>
                    <button
                      type="button"
                      className="plane-file-dl-btn"
                      data-action="download-plane-file"
                      aria-label={`Download ${chip.file.path}`}
                      title={`Download ${chip.file.path}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        void client.downloadWorkspaceFile(chip.missionId, chip.file.path);
                      }}
                    >
                      <svg
                        width="12"
                        height="12"
                        viewBox="0 0 16 16"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="1.6"
                        strokeLinecap="round"
                        strokeLinejoin="round"
                        aria-hidden="true"
                      >
                        <path d="M8 2.5v7.5" />
                        <path d="m4.75 7.25 3.25 3.25 3.25-3.25" />
                        <path d="M2.75 13h10.5" />
                      </svg>
                    </button>
                  </div>
                );
              }),
            )}

            {layout.nodes.map((node) => {
              const status = resolveNodeStatus(
                node,
                topology,
                connectedPlans,
                activityNowSecs,
                inactiveThresholdMins,
              );
              const name = node.worker ? node.worker.name : node.mission.captain_name;
              const avatar = node.worker ? node.worker.avatar : node.mission.captain_avatar;
              const provider = node.worker ? node.worker.provider : node.mission.captain_provider;
              const modelId = node.worker ? node.worker.model : node.mission.captain_model;
              const modelLabel = findModelSpec(provider, modelId, liveModels).label;
              const isSelected = poppedNode?.key === node.key;
              const workerActivity = node.worker
                ? classifyWorkerActivity(
                    node.worker,
                    topology.worker_run_states[node.worker.id] ?? null,
                    activityNowSecs,
                    inactiveThresholdMins,
                  )
                : null;
              const isPast = workerActivity === "past";
              const isInactive = workerActivity === "inactive";
              const fileCanSee =
                inspectedFile !== null && inspectedFile.zone.mission.id === node.mission.id;
              const fileNoAccess =
                inspectedFile !== null && inspectedFile.zone.mission.id !== node.mission.id;
              const isFileAuthor =
                fileCanSee &&
                inspectedFile.chip.file.updated_by.toLowerCase() === name.toLowerCase();

              const isHovered = hoveredNodeKey === node.key;
              const isOrb = node.compact;
              const isNodeThinking = status.tone === "busy";
              const isNodeQueued = status.tone === "queued";
              const nodeElapsed =
                isNodeThinking || isNodeQueued
                  ? formatElapsedSecs(status.startedAt, liveClockMs)
                  : "";
              const orbBadgeText = isNodeThinking
                ? status.phase === "tool"
                  ? "Tool"
                  : status.phase === "streaming"
                    ? "Writing"
                    : "Thinking"
                : status.label.toLowerCase().includes("low ram")
                  ? "RAM wait"
                  : "Queued";

              return (
                <div
                  key={node.key}
                  className={`plane-node-wrap ${isOrb ? "plane-node-wrap-orb" : ""}`}
                  style={{
                    left: `${node.x}px`,
                    top: `${node.y}px`,
                    width: `${node.w}px`,
                    height: `${node.h}px`,
                  }}
                >
                  <button
                    type="button"
                    data-plane-node={name}
                    data-plane-kind={node.kind}
                    data-plane-depth={String(node.depth)}
                    data-plane-orb={isOrb ? "true" : "false"}
                    data-plane-status={status.tone}
                    data-plane-inactive={isInactive ? "true" : undefined}
                    className={`plane-node plane-node-${node.kind} ${node.depth >= 2 ? "plane-node-subcrew" : ""} ${isOrb ? "plane-node-orb" : ""} ${isNodeThinking ? "plane-node-thinking" : ""} ${isNodeQueued ? "plane-node-queued" : ""} ${isSelected ? "plane-node-selected" : ""} ${isPast ? "plane-node-past" : ""} ${isInactive ? "plane-node-inactive" : ""} ${fileCanSee ? "plane-node-can-see" : ""} ${fileNoAccess ? "plane-node-no-access" : ""}`}
                    onMouseEnter={() => setHoveredNodeKey(node.key)}
                    onMouseLeave={() => setHoveredNodeKey((prev) => (prev === node.key ? null : prev))}
                    onClick={() => {
                      setOpenedMapFile(null);
                      setOpenedMapFileLoading(false);
                      setPinnedFileId(null);
                      setPoppedNode({
                        key: node.key,
                        missionId: node.mission.id,
                        workerId: node.worker ? node.worker.id : null,
                      });
                    }}
                  >
                    {isOrb ? (
                      <div className="plane-orb-inner">
                        <span className={`plane-orb-ring plane-orb-ring-${status.tone}`}>
                          <AvatarPortrait
                            avatarId={avatar}
                            name={name}
                            size={node.kind === "captain" ? 44 : 36}
                            isCaptain={node.kind === "captain"}
                          />
                          {node.depth >= 2 && (
                            <span className="plane-orb-depth mono" title={`Nested sub-crewmate at depth ${node.depth}`}>
                              D{node.depth}
                            </span>
                          )}
                        </span>
                        <span className="plane-orb-name">{name}</span>
                        {node.kind === "captain" && !isNodeThinking && !isNodeQueued && (
                          <span className="plane-orb-role">Captain</span>
                        )}
                        {(isNodeThinking || isNodeQueued) && (
                          <span
                            className={`plane-orb-live-badge ${isNodeThinking ? "plane-orb-live-busy" : "plane-orb-live-queued"}`}
                            data-orb-live-badge={status.tone}
                          >
                            {isNodeThinking ? (
                              <span className="live-wave-bars" aria-hidden="true">
                                <span />
                                <span />
                                <span />
                              </span>
                            ) : (
                              <span className="thinking-queued-dot" aria-hidden="true" />
                            )}
                            <span>{orbBadgeText}</span>
                          </span>
                        )}
                      </div>
                    ) : (
                      <>
                        {(isNodeThinking || isNodeQueued) && (
                          <span
                            className={`plane-node-shimmer ${isNodeThinking ? "plane-node-shimmer-busy" : "plane-node-shimmer-queued"}`}
                            aria-hidden="true"
                          />
                        )}
                        <div className="plane-node-top">
                          <AvatarPortrait
                            avatarId={avatar}
                            name={name}
                            size={28}
                            isCaptain={node.kind === "captain"}
                          />
                          <div className="plane-node-ident">
                            <div className="plane-node-title-row">
                              <span className="plane-node-name">{name}</span>
                              {node.kind === "captain" ? (
                                <span className="tiny-tag tiny-tag-accent">Captain</span>
                              ) : (
                                <span className="tiny-tag tiny-tag-muted">D{node.depth}</span>
                              )}
                            </div>
                            <div className="plane-node-sub">
                              {node.worker ? node.worker.title : node.mission.goal || "Captain lead"}
                            </div>
                          </div>
                        </div>
                        <div className="plane-node-foot">
                          <span className={`plane-status plane-status-${status.tone}`}>
                            {isNodeThinking ? (
                              <span className="live-wave-bars" aria-hidden="true">
                                <span />
                                <span />
                                <span />
                              </span>
                            ) : (
                              <span className="plane-status-dot" aria-hidden="true" />
                            )}
                            <span className="plane-status-lbl">
                              {nodeElapsed
                                ? `${status.label.replace(/\.+$/, "")} · ${nodeElapsed}`
                                : status.label}
                            </span>
                          </span>
                          <span className="plane-node-model">
                            {connectedPlans.has(provider) ? modelLabel : providerLabel(provider)}
                          </span>
                        </div>
                      </>
                    )}
                    {fileCanSee && (
                      <span className={`plane-access-pill ${isFileAuthor ? "plane-access-author" : ""}`}>
                        {isFileAuthor ? "Edited" : "Can see"}
                      </span>
                    )}
                    {fileNoAccess && (
                      <span className="plane-access-pill plane-access-isolated">Isolated</span>
                    )}
                  </button>

                  {node.worker && node.descendantCount > 0 && (
                    <button
                      type="button"
                      className={`plane-branch-pill ${node.collapsed ? "plane-branch-pill-collapsed" : ""}`}
                      data-action="toggle-branch"
                      data-branch-node={name}
                      title={
                        node.collapsed
                          ? `Expand ${node.descendantCount} nested sub-crewmate${node.descendantCount === 1 ? "" : "s"}`
                          : `Collapse ${node.descendantCount} nested sub-crewmate${node.descendantCount === 1 ? "" : "s"}`
                      }
                      onClick={(e) => {
                        e.stopPropagation();
                        toggleBranch(node.worker!.id);
                      }}
                    >
                      {node.collapsed ? `▸ +${node.descendantCount}` : `▾ ${node.descendantCount}`}
                    </button>
                  )}

                  {isOrb && isHovered && (
                    <div className="plane-orb-tooltip" role="tooltip">
                      <div className="plane-orb-tip-head">
                        <strong>{name}</strong>
                        <span className={`plane-status plane-status-${status.tone}`}>
                          <span className="plane-status-dot" aria-hidden="true" />
                          <span>{status.label}</span>
                        </span>
                      </div>
                      <div className="plane-orb-tip-sub">
                        {node.worker ? node.worker.title : node.mission.goal || "Captain lead"}
                      </div>
                      <div className="plane-orb-tip-meta">
                        {providerLabel(provider)} · {connectedPlans.has(provider) ? modelLabel : providerLabel(provider)}
                        {node.worker ? ` · D${node.depth}` : ""}
                      </div>
                    </div>
                  )}
                </div>
              );
            })}

            {activePulses.map((pulse) => (
              <button
                key={`chip:${pulse.uid}`}
                type="button"
                className="plane-signal-chip"
                data-signal-chip
                style={{
                  left: `${pulse.midX}px`,
                  top: `${pulse.midY}px`,
                }}
                onClick={() => {
                  const target = buildPeerConvoForSignal(pulse.signal);
                  if (target) {
                    onOpenPeerConvo(target);
                  } else {
                    setPoppedNode({
                      key: pulse.toKey,
                      missionId: pulse.signal.to_mission_id,
                      workerId: pulse.signal.to_worker_id,
                    });
                  }
                }}
                title={pulse.signal.preview}
              >
                <span className="plane-signal-route">
                  {pulse.signal.sender_name} → {pulse.signal.recipient_name}
                </span>
                <span className="plane-signal-msg">{shortPreview(pulse.signal.preview, 44)}</span>
              </button>
            ))}
          </div>
        )}

        {latestSignal && activePulses.length === 0 && (
          <button
            type="button"
            className="plane-ticker-pill"
            onClick={() => fireSignalPulse(latestSignal)}
            title="Click to replay latest message signal"
          >
            <span className="plane-ticker-dot" aria-hidden="true" />
            <span className="plane-ticker-route">
              {latestSignal.sender_name} → {latestSignal.recipient_name}
            </span>
            <span className="plane-ticker-msg">{shortPreview(latestSignal.preview, 54)}</span>
          </button>
        )}

        {poppedNode && poppedMission && (
          <aside
            className={`plane-chat-popover ${resizingPop ? "panel-resizing" : ""}`}
            style={{ width: `min(${popWidth}px, calc(100% - 28px))` }}
            role="dialog"
            aria-label={`Direct chat with ${poppedWorker ? poppedWorker.name : poppedMission.captain_name}`}
            onDragEnter={handlePopDragEnter}
            onDragOver={handlePopDragOver}
            onDragLeave={handlePopDragLeave}
            onDrop={handlePopDrop}
            onPaste={(e) => {
              if (isRoomPasteTarget(e)) {
                popClipboardPaste.onPaste(e);
              }
            }}
            onKeyDown={(e) => {
              if (isRoomPasteTarget(e)) {
                popClipboardPaste.onKeyDown(e);
              }
            }}
          >
            <DropzoneOverlay
              visible={popDraggingFiles && !poppedIsTerminal}
              targetName={poppedWorker ? poppedWorker.name : poppedMission.captain_name}
            />
            <div
              className={`resize-handle resize-handle-left ${resizingPop ? "resize-handle-active" : ""}`}
              role="separator"
              aria-orientation="vertical"
              aria-label="Resize map chat panel"
              data-resize-handle="map-chat"
              title="Drag to resize horizontally (double-click to reset)"
              onPointerDown={handlePopResizeDown}
              onDoubleClick={() => {
                setPopWidth(408);
                try {
                  localStorage.setItem("captain.mapChatWidth", "408");
                } catch {
                  return;
                }
              }}
            />
            <header className="plane-chat-head">
              <div className="plane-chat-who">
                <AvatarPortrait
                  avatarId={poppedWorker ? poppedWorker.avatar : poppedMission.captain_avatar}
                  name={poppedWorker ? poppedWorker.name : poppedMission.captain_name}
                  size={28}
                  isCaptain={!poppedWorker}
                />
                <div className="plane-chat-ident">
                  <div className="plane-chat-title-row">
                    <span className="plane-chat-name">
                      {poppedWorker ? poppedWorker.name : poppedMission.captain_name}
                    </span>
                    {popShowThinking ? (
                      <span
                        className={`plane-live-pill ${popIsLiveQueued ? "plane-live-queued" : "plane-live-thinking"}`}
                        data-plane-pop-status
                      >
                        {popIsLiveQueued ? (
                          <span className="thinking-queued-dot" aria-hidden="true" />
                        ) : (
                          <span className="live-wave-bars" aria-hidden="true">
                            <span />
                            <span />
                            <span />
                          </span>
                        )}
                        <span>
                          {popIsLiveQueued
                            ? "Waiting"
                            : poppedStatus?.phase === "tool"
                              ? "Tool"
                              : poppedStatus?.phase === "streaming"
                                ? "Writing"
                                : "Thinking"}
                          {popBusyElapsed ? ` · ${popBusyElapsed}` : ""}
                        </span>
                      </span>
                    ) : (
                      <span className="tiny-tag tiny-tag-muted">
                        {poppedWorker ? `Depth ${poppedWorker.depth}` : "Captain"}
                      </span>
                    )}
                  </div>
                  <span className="plane-chat-sub">
                    {providerLabel(
                      poppedWorker ? poppedWorker.provider : poppedMission.captain_provider,
                    )}{" "}
                    ·{" "}
                    {
                      findModelSpec(
                        poppedWorker ? poppedWorker.provider : poppedMission.captain_provider,
                        poppedWorker ? poppedWorker.model : poppedMission.captain_model,
                        liveModels,
                      ).label
                    }
                  </span>
                </div>
              </div>
              <div className="plane-chat-head-actions">
                <button
                  type="button"
                  className="btn-pill btn-pill-ghost"
                  data-action="expand-plane-chat"
                  onClick={() =>
                    onExpandToRoom(poppedNode.missionId, poppedNode.workerId, false)
                  }
                  title="Open full chatroom"
                >
                  Full view ↗
                </button>
                <button
                  type="button"
                  className="icon-btn"
                  aria-label="Close chat popup"
                  onClick={() => setPoppedNode(null)}
                >
                  ✕
                </button>
              </div>
              {popShowThinking && (
                <div
                  className={`header-progress-bar ${popIsLiveQueued ? "header-progress-queued" : "header-progress-busy"}`}
                  aria-hidden="true"
                />
              )}
            </header>

            <div className="plane-chat-body-wrap">
              <div
                className="plane-chat-scroll"
                ref={popScrollRef}
                onScroll={(e) => {
                  if (popProgrammaticScrollRef.current) {
                    return;
                  }
                  const el = e.currentTarget;
                  const distFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
                  const atBottom = distFromBottom <= 48;
                  popIsAtBottomRef.current = atBottom;
                  if (atBottom) {
                    setPopScrolledUp(false);
                    if (popWindowStartId !== null && popThreadItems.length <= popVisibleCount) {
                      setPopWindowStartId(null);
                    }
                  } else {
                    if (popWindowStartId === null && visiblePopItems.length > 0) {
                      setPopWindowStartId(visiblePopItems[0]!.id);
                    }
                    setPopScrolledUp(distFromBottom > 180);
                  }
                  if (
                    !popForceScrollBottomRef.current &&
                    el.scrollTop <= 72 &&
                    popCanLoadOlder &&
                    !popLoadingOlder &&
                    !popLoading
                  ) {
                    void handleLoadOlderPop();
                  }
                }}
              >
              {popMessagesReady && popCanLoadOlder && !popLoading && (
                <div className="chat-load-older-wrap">
                  <button
                    type="button"
                    className="chat-load-older-btn"
                    data-action="load-older-map-chat"
                    disabled={popLoadingOlder}
                    onClick={() => void handleLoadOlderPop()}
                  >
                    {popLoadingOlder
                      ? "Loading older messages..."
                      : popHiddenLocalCount > 0
                        ? `Load older messages (${popHiddenLocalCount}${popHasMore ? "+" : ""} earlier)`
                        : "Load older messages"}
                  </button>
                </div>
              )}
              {(popLoading || !popMessagesReady) && visiblePopItems.length === 0 ? (
                <div className="plane-chat-empty">Loading chat history...</div>
              ) : visiblePopItems.length === 0 ? (
                <div className="plane-chat-empty">
                  No direct messages with{" "}
                  <strong>{poppedWorker ? poppedWorker.name : poppedMission.captain_name}</strong>{" "}
                  yet. Send a message below to start a 1-on-1 thread.
                </div>
              ) : (
                visiblePopItems.map((m) => {
                  const isHuman = m.sender_role === "human";
                  const isCheckpoint = m.relation === "context_checkpoint";
                  const isOutbound =
                    m.relation === "parent_child" ||
                    m.relation === "sibling" ||
                    m.relation === "peer_captain";
                  if (isCheckpoint) {
                    return (
                      <div key={m.id} className="chat-divider">
                        <span className="chat-divider-label">{m.sender_name}</span>
                      </div>
                    );
                  }
                  if (isOutbound) {
                    const targetName = m.recipient_name || "Agent";
                    const targetMid = m.to_mission_id ?? poppedNode.missionId;
                    const targetWid = m.to_worker_id ?? null;
                    const peerTarget = buildPeerConvoForMessage(m);
                    return (
                      <div key={m.id} className="msg-route-card msg-route-card-compact">
                        <div className="msg-route-top">
                          <span className="msg-route-names">
                            <strong>{m.sender_name}</strong>
                            <span className="msg-route-arrow" aria-hidden="true">→</span>
                            <strong>{targetName}</strong>
                          </span>
                          <button
                            type="button"
                            className="msg-route-goto"
                            data-action="plane-go-to-convo"
                            data-route-pair={
                              peerTarget
                                ? `${peerTarget.sender.name}->${peerTarget.receiver.name}`
                                : `${m.sender_name}->${targetName}`
                            }
                            onClick={() => {
                              if (peerTarget) {
                                onOpenPeerConvo(peerTarget);
                              } else {
                                const destKey = nodeKey(targetMid, targetWid);
                                setPoppedNode({
                                  key: destKey,
                                  missionId: targetMid,
                                  workerId: targetWid,
                                });
                              }
                            }}
                          >
                            Go to convo →
                          </button>
                        </div>
                        <div className="msg-route-preview">
                          {m.body}
                          <MessageAttachmentGrid
                            attachments={m.attachments}
                            resolveWorkspaceRawUrl={(relPath) =>
                              client.workspaceFileRawUrl(poppedMission.id, relPath)
                            }
                            onOpenWorkspaceFile={(relPath) =>
                              void openMapFilePane(
                                poppedMission.id,
                                relPath,
                                `${poppedMission.id}:${relPath}`,
                              )
                            }
                            compact
                          />
                        </div>
                      </div>
                    );
                  }
                  return (
                    <div
                      key={m.id}
                      className={`plane-msg ${isHuman ? "plane-msg-human" : "plane-msg-agent"}`}
                    >
                      <div className="plane-msg-meta">
                        <span className="plane-msg-sender">{m.sender_name}</span>
                        {m.created_at > 0 && (
                          <span className="plane-msg-time">{formatTime(m.created_at)}</span>
                        )}
                      </div>
                      <div className="plane-msg-body">
                        {m.body.trim().length > 0 && (
                          <MarkdownBody
                            text={m.body}
                            missionId={poppedMission.id}
                            sharedDir={
                              layout.zones.find((z) => z.mission.id === poppedMission.id)?.sharedDir
                            }
                            resolveWorkspaceRawUrl={(relPath) =>
                              client.workspaceFileRawUrl(poppedMission.id, relPath)
                            }
                            onOpenWorkspaceFile={(relPath) =>
                              void openMapFilePane(
                                poppedMission.id,
                                relPath,
                                `${poppedMission.id}:${relPath}`,
                              )
                            }
                          />
                        )}
                        <MessageAttachmentGrid
                          attachments={m.attachments}
                          resolveWorkspaceRawUrl={(relPath) =>
                            client.workspaceFileRawUrl(poppedMission.id, relPath)
                          }
                          onOpenWorkspaceFile={(relPath) =>
                            void openMapFilePane(
                              poppedMission.id,
                              relPath,
                              `${poppedMission.id}:${relPath}`,
                            )
                          }
                          compact
                        />
                      </div>
                    </div>
                  );
                })
              )}
              {popShowThinking && (
                <div
                  className={`plane-thinking-row ${popIsLiveQueued ? "plane-thinking-queued" : ""}`}
                  role="status"
                  aria-live="polite"
                  data-plane-thinking-indicator
                >
                  <div className="thinking-card-head">
                    <span
                      className={`thinking-phase-tag ${popIsLiveQueued ? "thinking-phase-queued" : ""}`}
                    >
                      {popIsLiveQueued ? (
                        <>
                          <span className="thinking-queued-dot" aria-hidden="true" />
                          <span>WAITING</span>
                        </>
                      ) : (
                        <>
                          <span className="live-wave-bars" aria-hidden="true">
                            <span />
                            <span />
                            <span />
                          </span>
                          <span>
                            {poppedStatus?.phase === "tool"
                              ? "RUNNING TOOL"
                              : poppedStatus?.phase === "streaming"
                                ? "WRITING"
                                : "THINKING"}
                          </span>
                        </>
                      )}
                    </span>
                    {popBusyElapsed && (
                      <span className="thinking-elapsed mono">{popBusyElapsed}</span>
                    )}
                  </div>
                  <div className="thinking-label">
                    {poppedStatus?.label && (popIsLiveBusy || popIsLiveQueued)
                      ? poppedStatus.label
                      : `${poppedWorker ? poppedWorker.name : poppedMission.captain_name} is thinking...`}
                  </div>
                </div>
              )}
              </div>
              {popScrolledUp && (
                <button
                  type="button"
                  className="scroll-latest-btn scroll-latest-btn-map"
                  data-action="scroll-to-latest"
                  onClick={() => {
                    const el = popScrollRef.current;
                    if (el) {
                      el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
                    }
                    popForceScrollBottomRef.current = true;
                    popIsAtBottomRef.current = true;
                    setPopWindowStartId(null);
                    setPopScrolledUp(false);
                  }}
                  title="Jump to latest message"
                >
                  <span className="scroll-latest-arrow" aria-hidden="true">↓</span>
                  <span>Latest message</span>
                </button>
              )}
            </div>

            <form className="plane-chat-composer" onSubmit={handlePopSubmit}>
              {popErr && (
                <div className="composer-err" role="alert">
                  <div className="composer-err-row">
                    <span>{popErr}</span>
                    {providerMode === "live" && (
                      <button
                        type="button"
                        className="composer-err-cta"
                        onClick={onOpenPlanUsage}
                      >
                        Plans →
                      </button>
                    )}
                  </div>
                </div>
              )}
              <div
                className={`composer-box composer-box-attach ${poppedIsTerminal ? "composer-box-disabled" : ""}`}
              >
                <input
                  ref={popFileInputRef}
                  type="file"
                  multiple
                  className="attach-hidden-input"
                  aria-label="Attach pictures or files"
                  onChange={handlePopFileInputChange}
                />
                <PendingAttachmentBar
                  items={popPendingAttachments}
                  disabled={popSending}
                  onRemove={(localId) => removePopAttachment(activePopKey, localId)}
                />
                <div className="composer-input-row">
                  <button
                    type="button"
                    className="composer-attach-btn"
                    data-action="plane-attach-files"
                    aria-label="Attach pictures or files"
                    title="Attach pictures or files (or paste / drag and drop)"
                    disabled={poppedIsTerminal || popSending}
                    onClick={() => popFileInputRef.current?.click()}
                  >
                    <PaperclipIcon size={15} />
                  </button>
                  <textarea
                    ref={popInputRef}
                    className="composer-input"
                    rows={1}
                    aria-label={`Direct message ${poppedWorker ? poppedWorker.name : poppedMission.captain_name}`}
                    value={popText}
                    disabled={poppedIsTerminal}
                    onChange={(e) => setPopDraft(activePopKey, e.target.value)}
                    onKeyDown={handlePopKeyDown}
                    onPaste={popClipboardPaste.onPaste}
                    placeholder={
                      poppedIsTerminal
                        ? "This crewmate has been spun down."
                        : `Message ${poppedWorker ? poppedWorker.name : poppedMission.captain_name} directly...`
                    }
                  />
                  <button
                    type="submit"
                    className={`composer-send-circle ${popSending ? "composer-send-sending" : ""}`}
                    aria-label={popSending ? "Sending direct message" : "Send direct message"}
                    title={
                      popSending
                        ? "Sending..."
                        : popHasUploadingAttachments
                          ? "Waiting for attachment uploads..."
                          : "Send (Enter)"
                    }
                    disabled={
                      poppedIsTerminal ||
                      popSending ||
                      popHasUploadingAttachments ||
                      (popText.trim().length === 0 && popReadyAttachments.length === 0)
                    }
                  >
                    {popSending ? <span className="send-spinner" aria-hidden="true" /> : "↑"}
                  </button>
                </div>
              </div>
            </form>
          </aside>
        )}

        {(openedMapFile || openedMapFileLoading) &&
          (() => {
            const fileZone = layout.zones.find(
              (z) =>
                z.mission.id === (openedMapFile?.mission_id ?? inspectedFile?.zone.mission.id ?? ""),
            );
            return (
              <WorkspaceFilePane
                file={openedMapFile}
                client={client}
                loading={openedMapFileLoading}
                previewUrl={
                  openedMapFile
                    ? client.workspaceFilePreviewUrl(
                        openedMapFile.mission_id,
                        openedMapFile.path,
                        openedMapFile.updated_at,
                      )
                    : undefined
                }
                rawUrl={
                  openedMapFile
                    ? client.workspaceFileRawUrl(
                        openedMapFile.mission_id,
                        openedMapFile.path,
                        openedMapFile.updated_at,
                      )
                    : undefined
                }
                assetUrl={
                  openedMapFile
                    ? client.workspaceFileAssetUrl(
                        openedMapFile.mission_id,
                        openedMapFile.path,
                        openedMapFile.updated_at,
                      )
                    : undefined
                }
                resolveWorkspaceRawUrl={
                  openedMapFile
                    ? (relPath) => client.workspaceFileRawUrl(openedMapFile.mission_id, relPath)
                    : undefined
                }
                onOpenWorkspaceFile={(relPath) => {
                  const targetMission = openedMapFile?.mission_id ?? inspectedFile?.zone.mission.id;
                  if (targetMission) {
                    void openMapFilePane(targetMission, relPath, `${targetMission}:${relPath}`);
                  }
                }}
                fleetName={fileZone?.mission.captain_name ?? "Captain"}
                fleetAgentCount={fileZone?.nodeKeys.length ?? 1}
                sharedDir={fileZone?.sharedDir ?? ""}
                variant="map"
                onClose={() => {
                  setOpenedMapFile(null);
                  setOpenedMapFileLoading(false);
                  setPinnedFileId(null);
                }}
                onSave={async (path, content) => {
                  const targetMission =
                    openedMapFile?.mission_id ?? inspectedFile?.zone.mission.id;
                  if (!targetMission) {
                    return;
                  }
                  const saved = await client.writeWorkspaceFile(targetMission, path, content);
                  setOpenedMapFile(saved);
                  await onRefreshTopology();
                }}
              />
            );
          })()}
      </div>
    </main>
  );
}
