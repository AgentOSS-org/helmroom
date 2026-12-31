import {
  Fragment,
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ChangeEvent,
  type ClipboardEvent,
  type DragEvent,
  type FormEvent,
  type KeyboardEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import { AutoGrowTextarea } from "./AutoGrowTextarea";
import { AvatarPortrait, PanelLeftIcon, PanelRightIcon } from "./Avatars";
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
  type PendingAttachment,
} from "./ChatAttachments";
import {
  getRoomAttachments,
  getRoomDraft,
  isRoomSending,
  removeRoomAttachment,
  setRoomDraft,
  setRoomSending,
  updateRoomAttachments,
  useRoomComposerState,
} from "../lib/chatComposerStore";
import { CHAT_WINDOW_STEP, tailCountAtBottom } from "../lib/chatWindow";
import { draftAfterSend, isImeComposing, messageTooLargeError } from "../lib/composerSend";
import {
  collectCrewDescendants,
  countOpenCrew,
  type CaptainRef,
  type CrewRef,
} from "../lib/roomDirectory";
import {
  isSilentReplyBody,
  SILENT_RECEIPT_LABEL,
  SILENT_RECEIPT_SHORT_LABEL,
} from "../lib/silentReply";
import { useViewportResizeAnchor } from "../lib/scrollAnchor";
import { useStableCallback } from "../lib/stableCallback";
import { formatClockTime, formatFullDateTime } from "../lib/timeFormat";
import { CrewDefaultsPopover } from "./CrewDefaultsPopover";
import { ChatCardBlock } from "./ChatCardBlock";
import { MarkdownBody } from "./MarkdownBody";
import {
  HillclimbIcon,
  MissionProgressBanner,
  MissionProgressSheet,
} from "./MissionProgressBanner";
import { Modal } from "./Modal";
import { PinIcon } from "./PinsPanel";
import { isTerminalKeyTarget } from "../terminal/terminalShortcut";
import { TerminalTrigger } from "../terminal/TerminalTrigger";
import { SandboxIcon, SandboxStateDot } from "./SandboxPicker";
import { SandboxInlineText } from "./SandboxProviderIcons";
import type { SandboxRoomNote, SandboxTone } from "../utils/sandboxes";
import {
  classifyWorkerActivity,
  formatIdleDuration,
  useActivityClockSecs,
  useInactiveThresholdMins,
} from "../utils/workerActivity";
import {
  PROVIDER_PLANS,
  REASONING_LABELS,
  allModelSpecs,
  findModelSpec,
  formatCacheCountdown,
  formatContextWindow,
  formatElapsedSecs,
  formatShortDuration,
  formatTokens,
  providerLabel,
  resolveAccountBuckets,
  resolvePlanHeadline,
  resolveRunHealth,
  type AgentRunStatus,
  type CancelTurnMode,
  type ChatAttachment,
  type ChatCard,
  type ChatMessage,
  type ChatRelation,
  type LiveModelInfo,
  type Mission,
  type MissionProgress,
  type ModelSpec,
  type PeerConvoTarget,
  type PeerParticipant,
  type PlanUsageSummary,
  type Project,
  type ProviderPlan,
  type ReasoningEffort,
  type RespondChatCardRequest,
  type RoleRoutingConfig,
  type Worker,
  type WorkerDefaults,
} from "../api/types";

interface Props {
  readonly mission: Mission | null;
  readonly project: Project | null;
  readonly activeWorker: Worker | null;
  /** Every Captain, by name and portrait only, for messages that cross between Captains. */
  readonly captains: readonly CaptainRef[];
  /** The open Captain's own crew, by name, portrait, parent, and state only. */
  readonly missionCrew: readonly CrewRef[];
  readonly breadcrumbs: readonly CrewRef[];
  readonly messages: readonly ChatMessage[];
  readonly messagesRoomKey?: string;
  readonly hasMoreMessages?: boolean;
  readonly loadingOlderMessages?: boolean;
  readonly onLoadOlderMessages?: () => Promise<void>;
  readonly runStatus: AgentRunStatus | null;
  readonly liveModels: readonly LiveModelInfo[];
  readonly planUsage: readonly PlanUsageSummary[];
  readonly providerMode: string;
  readonly syncingModels: boolean;
  readonly openChatterSignal?: number;
  readonly onRefreshModels: () => Promise<void>;
  readonly onRefreshRoom?: () => Promise<void>;
  readonly onNavigateCaptain: () => void;
  readonly onNavigateWorker: (workerId: string) => void;
  readonly onOpenPeerConvo: (target: PeerConvoTarget) => void;
  readonly onBack: () => void;
  readonly onOpenPlanUsage: () => void;
  readonly onSpindownWorker: (workerId: string, reason?: string) => Promise<void>;
  readonly onStopWorker: (workerId: string) => Promise<void>;
  readonly onDestroyWorker: (workerId: string) => Promise<void>;
  readonly onUpdateProfile: (payload: {
    readonly provider: ProviderPlan;
    readonly model: string;
    readonly reasoning_effort: ReasoningEffort;
    readonly account_id?: string | null;
  }) => Promise<void>;
  readonly onCompactContext: () => Promise<void>;
  readonly onClearContext: () => Promise<void>;
  readonly onCancelTurn?: (mode?: CancelTurnMode) => Promise<void>;
  readonly onSendChat: (payload: {
    readonly mission_id: string;
    readonly target_worker_id?: string | null;
    readonly body: string;
    readonly attachments?: readonly string[];
  }) => Promise<void>;
  readonly onUploadAttachment?:
    | ((missionId: string, file: File) => Promise<ChatAttachment>)
    | undefined;
  readonly leftRailCollapsed?: boolean;
  readonly rightRailCollapsed?: boolean;
  readonly onExpandLeftRail?: (() => void) | undefined;
  readonly onExpandRightRail?: (() => void) | undefined;
  readonly globalWorkerDefaults?: WorkerDefaults | undefined;
  readonly effectiveWorkerDefaults?: WorkerDefaults | undefined;
  readonly onSaveCrewDefaults?:
    | ((payload: {
        readonly default_provider: ProviderPlan;
        readonly default_model: string;
        readonly default_reasoning: ReasoningEffort;
        readonly allow_agent_override: boolean;
        readonly max_concurrent_workers: number;
      }) => Promise<void>)
    | undefined;
  readonly onResetProjectCrewDefaults?: (() => Promise<void>) | undefined;
  readonly sharedDir?: string | undefined;
  readonly resolveWorkspaceRawUrl?: ((relPath: string) => string) | undefined;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
  readonly onRespondCard?:
    | ((card: ChatCard, payload: RespondChatCardRequest) => Promise<void>)
    | undefined;
  readonly pinnedMessageIds?: ReadonlySet<string> | undefined;
  readonly onPinMessage?: ((msg: ChatMessage) => void) | undefined;
  readonly pinsOpen?: boolean | undefined;
  readonly roomPinCount?: number | undefined;
  readonly roomActiveTimerCount?: number | undefined;
  readonly roomNextTimerRunAt?: number | null | undefined;
  readonly roomSkillCount?: number | undefined;
  readonly roomSkillNames?: readonly string[] | undefined;
  readonly onOpenRoomPins?: (() => void) | undefined;
  readonly onOpenRoomTimers?: (() => void) | undefined;
  readonly onOpenRoomSkills?: (() => void) | undefined;
  /** The room's sandbox status, such as `Rackbay · Running`. Empty hides the pill. */
  readonly sandboxPillLabel?: string | undefined;
  readonly sandboxPillTone?: SandboxTone | undefined;
  readonly sandboxPillTitle?: string | undefined;
  /** What to know about the room's sandbox before the first message: Solo mode, an account that cannot sign in inside the VM. */
  readonly sandboxNotes?: readonly SandboxRoomNote[] | undefined;
  readonly onOpenSandboxControls?: (() => void) | undefined;
  readonly missionProgress?: MissionProgress | null | undefined;
  readonly missionRoleRouting?: RoleRoutingConfig | null | undefined;
  readonly routingCrew?: readonly Worker[] | undefined;
  readonly onSaveRoleRouting?: ((config: RoleRoutingConfig) => Promise<void>) | undefined;
  readonly onEnableHillclimb?: (() => Promise<void>) | undefined;
}

const NO_SANDBOX_NOTES: readonly SandboxRoomNote[] = [];
const GAP_DIVIDER_SECS = 45 * 60;
const CHATTER_WINDOW_STEP = 20;

/** Captains and the open Captain's crew, each by id. */
interface RoomDirectory {
  readonly captains: ReadonlyMap<string, CaptainRef>;
  readonly crew: ReadonlyMap<string, CrewRef>;
}

/** The Captain a room belongs to, as far as naming its messages goes. */
interface RoomCaptain {
  readonly id: string;
  readonly captain_name: string;
  readonly captain_avatar: string;
}

function sameCalendarDay(a: Date, b: Date): boolean {
  return (
    a.getFullYear() === b.getFullYear() &&
    a.getMonth() === b.getMonth() &&
    a.getDate() === b.getDate()
  );
}

function formatDayDividerLabel(d: Date, now: Date): string {
  if (sameCalendarDay(d, now)) {
    return "Today";
  }
  const yesterday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1);
  if (sameCalendarDay(d, yesterday)) {
    return "Yesterday";
  }
  if (d.getFullYear() === now.getFullYear()) {
    return d.toLocaleDateString([], { weekday: "short", month: "short", day: "numeric" });
  }
  return d.toLocaleDateString([], {
    month: "short",
    day: "numeric",
    year: "numeric",
  });
}

function formatGapDuration(gapSecs: number): string {
  if (gapSecs >= 3600) {
    const hours = Math.floor(gapSecs / 3600);
    return `${hours}h later`;
  }
  const mins = Math.max(1, Math.round(gapSecs / 60));
  return `${mins}m later`;
}

function dividerLabelBefore(prev: ChatMessage | null, cur: ChatMessage): string | null {
  if (!cur.created_at || cur.created_at <= 0) {
    return null;
  }
  const curDate = new Date(cur.created_at * 1000);
  const now = new Date();
  if (!prev || !prev.created_at) {
    return formatDayDividerLabel(curDate, now);
  }
  const prevDate = new Date(prev.created_at * 1000);
  if (!sameCalendarDay(prevDate, curDate)) {
    return formatDayDividerLabel(curDate, now);
  }
  const gapSecs = cur.created_at - prev.created_at;
  if (gapSecs >= GAP_DIVIDER_SECS) {
    return `${formatGapDuration(gapSecs)} · ${formatClockTime(cur.created_at)}`;
  }
  return null;
}

function formatCompactNextRun(
  nextRunAt: number | null | undefined,
  nowMs: number,
): string | null {
  if (!nextRunAt || nextRunAt <= 0) {
    return null;
  }
  const diff = nextRunAt - Math.floor(nowMs / 1000);
  if (diff <= 0) {
    return "due now";
  }
  if (diff < 60) {
    return `in ${diff}s`;
  }
  if (diff < 3600) {
    return `in ${Math.floor(diff / 60)}m`;
  }
  if (diff < 86_400) {
    const h = Math.floor(diff / 3600);
    const m = Math.floor((diff % 3600) / 60);
    return m > 0 && h < 6 ? `in ${h}h ${m}m` : `in ${h}h`;
  }
  return `in ${Math.floor(diff / 86_400)}d`;
}

function HeaderClockIcon({ size = 11, className }: { readonly size?: number; readonly className?: string }) {
  return (
    <svg
      className={className}
      viewBox="0 0 16 16"
      width={size}
      height={size}
      fill="none"
      aria-hidden="true"
    >
      <circle cx="8" cy="8" r="5.75" stroke="currentColor" strokeWidth="1.35" />
      <path
        d="M8 4.8V8.2L10.3 9.5"
        stroke="currentColor"
        strokeWidth="1.35"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function HeaderSkillIcon({ size = 11, className }: { readonly size?: number; readonly className?: string }) {
  return (
    <svg
      className={className}
      viewBox="0 0 16 16"
      width={size}
      height={size}
      fill="none"
      aria-hidden="true"
    >
      <path
        d="M8 2.1L9.5 6.5L13.9 8L9.5 9.5L8 13.9L6.5 9.5L2.1 8L6.5 6.5L8 2.1Z"
        stroke="currentColor"
        strokeWidth="1.3"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function ContextRing({ pct }: { readonly pct: number }) {
  const clamped = Math.max(0, Math.min(100, pct));
  const r = 5.2;
  const circ = 2 * Math.PI * r;
  const offset = circ * (1 - clamped / 100);
  const toneClass =
    clamped >= 85 ? "ctx-ring-high" : clamped >= 60 ? "ctx-ring-mid" : "ctx-ring-ok";
  return (
    <svg className="ctx-ring" width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">
      <circle className="ctx-ring-track" cx="7" cy="7" r={r} />
      <circle
        className={`ctx-ring-fill ${toneClass}`}
        cx="7"
        cy="7"
        r={r}
        strokeDasharray={circ}
        strokeDashoffset={offset}
        transform="rotate(-90 7 7)"
      />
    </svg>
  );
}

function relationLabel(rel: ChatRelation): string | null {
  switch (rel) {
    case "parent_child":
      return "parent / child";
    case "sibling":
      return "sibling";
    case "peer_captain":
      return "peer captain";
    case "external_direct":
      return "external agent";
    case "admin_interject":
      return "admin";
    case "human_direct":
    case "agent_reply":
    case "context_checkpoint":
      return null;
  }
}

interface MessageBubbleRowProps {
  readonly message: ChatMessage;
  readonly missionId: string;
  readonly sharedDir?: string | undefined;
  readonly resolveWorkspaceRawUrl?: ((relPath: string) => string) | undefined;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
  readonly onRespondCard?:
    | ((card: ChatCard, payload: RespondChatCardRequest) => Promise<void>)
    | undefined;
  readonly captainAvatar: string;
  readonly activeWorkerName: string | null;
  readonly activeWorkerAvatar: string | null;
  readonly isPinned?: boolean;
  readonly onPinMessage?: ((msg: ChatMessage) => void) | undefined;
}

export const MessageBubbleRow = memo(function MessageBubbleRow({
  message: m,
  missionId,
  sharedDir,
  resolveWorkspaceRawUrl,
  onOpenWorkspaceFile,
  onRespondCard,
  captainAvatar,
  activeWorkerName,
  activeWorkerAvatar,
  isPinned = false,
  onPinMessage,
}: MessageBubbleRowProps) {
  const isHuman = m.sender_role === "human";
  const timeLabel = formatClockTime(m.created_at);
  if (m.card) {
    const isCompactNotice = m.card.kind === "notice" && Boolean(m.card.compact);
    return (
      <div className="msg-row msg-row-agent msg-row-card">
        {!isCompactNotice && (
          <AvatarPortrait
            avatarId={
              m.sender_role === "captain"
                ? captainAvatar
                : activeWorkerName && m.sender_name === activeWorkerName && activeWorkerAvatar
                  ? activeWorkerAvatar
                  : m.sender_name.toLowerCase()
            }
            name={m.sender_name}
            size={26}
            isCaptain={m.sender_role === "captain"}
          />
        )}
        <div className="msg-card-col">
          {!isCompactNotice && (
            <div className="msg-meta">
              <span className="msg-sender">{m.sender_name}</span>
              {timeLabel && (
                <time
                  className="msg-time"
                  dateTime={new Date(m.created_at * 1000).toISOString()}
                  title={formatFullDateTime(m.created_at)}
                >
                  {timeLabel}
                </time>
              )}
            </div>
          )}
          <ChatCardBlock
            card={m.card}
            resolveWorkspaceRawUrl={resolveWorkspaceRawUrl}
            onOpenWorkspaceFile={onOpenWorkspaceFile}
            onRespondCard={onRespondCard}
          />
        </div>
      </div>
    );
  }
  if (!isHuman && (!m.attachments || m.attachments.length === 0) && isSilentReplyBody(m.body)) {
    return (
      <div className="msg-row msg-row-silent" data-silent-receipt="true">
        <span
          className="msg-silent-receipt"
          title={`${m.sender_name} ${SILENT_RECEIPT_LABEL}`}
        >
          <span className="msg-silent-check" aria-hidden="true">
            ✓
          </span>
          <span className="msg-silent-sender">{m.sender_name}</span>
          <span>{SILENT_RECEIPT_LABEL}</span>
          {timeLabel && (
            <time
              className="msg-time"
              dateTime={new Date(m.created_at * 1000).toISOString()}
              title={formatFullDateTime(m.created_at)}
            >
              {timeLabel}
            </time>
          )}
        </span>
      </div>
    );
  }
  return (
    <div className={`msg-row ${isHuman ? "msg-row-human" : "msg-row-agent"}`}>
      {!isHuman && (
        <AvatarPortrait
          avatarId={
            m.sender_role === "captain"
              ? captainAvatar
              : activeWorkerName && m.sender_name === activeWorkerName && activeWorkerAvatar
                ? activeWorkerAvatar
                : m.sender_name.toLowerCase()
          }
          name={m.sender_name}
          size={26}
          isCaptain={m.sender_role === "captain"}
        />
      )}
      <div className={`msg-bubble ${isHuman ? "msg-bubble-human" : "msg-bubble-agent"}`}>
        <div className="msg-meta">
          <span className="msg-sender">{m.sender_name}</span>
          {timeLabel && (
            <time
              className="msg-time"
              dateTime={new Date(m.created_at * 1000).toISOString()}
              title={formatFullDateTime(m.created_at)}
            >
              {timeLabel}
            </time>
          )}
          {(isPinned || onPinMessage) && (
            <span className="msg-pin-actions">
              {isPinned && (
                <span className="msg-pinned-badge" title="Saved in Helmroom Pins">
                  Pinned
                </span>
              )}
              {onPinMessage && (
                <button
                  type="button"
                  className={`msg-pin-btn ${isPinned ? "msg-pin-btn-pinned" : ""}`}
                  data-action="pin-message"
                  onClick={() => onPinMessage(m)}
                  aria-label={`Pin message from ${m.sender_name}`}
                  title={isPinned ? "Pin another copy of this message" : "Pin this message"}
                >
                  <PinIcon size={11} />
                  <span>Pin</span>
                </button>
              )}
            </span>
          )}
        </div>
        <div className="msg-text">
          {m.body.trim().length > 0 && (
            <MarkdownBody
              text={m.body}
              missionId={missionId}
              sharedDir={sharedDir}
              resolveWorkspaceRawUrl={resolveWorkspaceRawUrl}
              onOpenWorkspaceFile={onOpenWorkspaceFile}
            />
          )}
          <MessageAttachmentGrid
            attachments={m.attachments}
            resolveWorkspaceRawUrl={resolveWorkspaceRawUrl}
            onOpenWorkspaceFile={onOpenWorkspaceFile}
          />
        </div>
      </div>
    </div>
  );
});

function QuotaPips({ leftPct }: { readonly leftPct: number | null }) {
  const filled = leftPct === null ? 0 : Math.round((Math.max(0, Math.min(100, leftPct)) / 100) * 5);
  const tone =
    leftPct === null
      ? "pip-empty"
      : leftPct <= 15
        ? "pip-low"
        : leftPct <= 40
          ? "pip-mid"
          : "pip-ok";
  return (
    <span className="quota-pips" aria-hidden="true">
      {[0, 1, 2, 3, 4].map((idx) => (
        <span key={idx} className={`quota-pip ${idx < filled ? tone : "pip-empty"}`} />
      ))}
    </span>
  );
}

function ProviderMark({ plan }: { readonly plan: ProviderPlan }) {
  switch (plan) {
    case "claude":
      return <span className="prov-mark prov-mark-claude" aria-hidden="true">✦</span>;
    case "codex":
      return <span className="prov-mark prov-mark-codex" aria-hidden="true">◎</span>;
    case "gemini":
      return <span className="prov-mark prov-mark-gemini" aria-hidden="true">◆</span>;
    case "grok":
      return <span className="prov-mark prov-mark-grok" aria-hidden="true">◈</span>;
    case "opencode":
    case "opencode-go":
      return <span className="prov-mark prov-mark-opencode" aria-hidden="true">▣</span>;
    case "openrouter":
      return <span className="prov-mark prov-mark-openrouter" aria-hidden="true">⟁</span>;
  }
}

function isOutboundMessageFromAgent(
  m: ChatMessage,
  missionId: string | null,
  activeWorkerId: string | null,
): boolean {
  if (!missionId) {
    return false;
  }
  if (
    m.relation !== "parent_child" &&
    m.relation !== "sibling" &&
    m.relation !== "peer_captain"
  ) {
    return false;
  }
  if (activeWorkerId) {
    if (m.from_worker_id !== activeWorkerId) {
      return false;
    }
    const targetWid = m.to_worker_id ?? null;
    const targetMid = m.to_mission_id ?? m.mission_id;
    return targetWid !== activeWorkerId || targetMid !== missionId;
  }
  if (m.from_worker_id !== null || m.sender_role !== "captain") {
    return false;
  }
  if (m.from_mission_id && m.from_mission_id !== missionId) {
    return false;
  }
  const targetWid = m.to_worker_id ?? null;
  const targetMid = m.to_mission_id ?? m.mission_id;
  return targetWid !== null || targetMid !== missionId;
}

function resolveMessageRecipientLabel(
  m: ChatMessage,
  captain: RoomCaptain | null,
  directory: RoomDirectory,
): string {
  if (m.recipient_name && m.recipient_name.trim().length > 0) {
    return m.recipient_name;
  }
  if (m.to_worker_id) {
    return directory.crew.get(m.to_worker_id)?.name ?? "Crewmate";
  }
  if (m.to_mission_id) {
    return (
      directory.captains.get(m.to_mission_id)?.captain_name ?? captain?.captain_name ?? "Captain"
    );
  }
  return captain?.captain_name ?? "Agent";
}

function resolveMessageParticipant(
  missionId: string,
  workerId: string | null,
  fallbackName: string,
  captain: RoomCaptain,
  directory: RoomDirectory,
): PeerParticipant {
  if (workerId) {
    const w = directory.crew.get(workerId);
    return {
      missionId: w?.mission_id ?? missionId,
      workerId,
      name: w?.name ?? fallbackName,
      avatar: w?.avatar ?? fallbackName.toLowerCase(),
      isCaptain: false,
    };
  }
  const mObj = directory.captains.get(missionId) ?? captain;
  return {
    missionId: mObj.id,
    workerId: null,
    name: mObj.captain_name || fallbackName,
    avatar: mObj.captain_avatar,
    isCaptain: true,
  };
}

function buildPeerTargetForMessage(
  m: ChatMessage,
  captain: RoomCaptain,
  directory: RoomDirectory,
): PeerConvoTarget | null {
  const srcMid = m.from_mission_id ?? m.mission_id;
  const srcWid = m.from_worker_id ?? null;
  const dstMid = m.to_mission_id ?? m.mission_id;
  const dstWid = m.to_worker_id !== undefined ? m.to_worker_id : m.room_worker_id;

  if (m.relation === "admin_interject") {
    const a = resolveMessageParticipant(srcMid, srcWid, "Agent", captain, directory);
    const b = resolveMessageParticipant(dstMid, dstWid, "Agent", captain, directory);
    if (a.missionId === b.missionId && a.workerId === b.workerId) {
      return null;
    }
    return { sender: a, receiver: b };
  }

  const sender = resolveMessageParticipant(srcMid, srcWid, m.sender_name, captain, directory);
  const receiver = resolveMessageParticipant(
    dstMid,
    dstWid,
    resolveMessageRecipientLabel(m, captain, directory),
    captain,
    directory,
  );
  if (sender.missionId === receiver.missionId && sender.workerId === receiver.workerId) {
    return null;
  }
  return { sender, receiver };
}

interface LiveModelStatePillProps {
  readonly lifecycleBusy: "spindown" | "kill" | "destroy" | null;
  readonly isTerminalWorker: boolean;
  readonly activeWorker: Worker | null;
  readonly activeWorkerState: Worker["state"] | null;
  readonly contextAction: "compact" | "clear" | null;
  readonly isLiveQueued: boolean;
  readonly isLiveRunning: boolean;
  readonly isThinking: boolean;
  readonly runStatus: AgentRunStatus | null;
  readonly runPhase: string;
  readonly activeBusyStartedAt: number | null;
  readonly activeName: string;
  readonly activeProvider: ProviderPlan;
  readonly activeModelLabel: string;
  readonly isCurrentProviderConnected: boolean;
  readonly activeSessionId: string | null;
  readonly isCompactedState: boolean;
  readonly hasMessagesAfterCheckpoint: boolean;
  readonly hasPriorHistory: boolean;
}

const LiveModelStatePill = memo(function LiveModelStatePill({
  lifecycleBusy,
  isTerminalWorker,
  activeWorker,
  activeWorkerState,
  contextAction,
  isLiveQueued,
  isLiveRunning,
  isThinking,
  runStatus,
  runPhase,
  activeBusyStartedAt,
  activeName,
  activeProvider,
  activeModelLabel,
  isCurrentProviderConnected,
  activeSessionId,
  isCompactedState,
  hasMessagesAfterCheckpoint,
  hasPriorHistory,
}: LiveModelStatePillProps) {
  const isLiveBusy = isLiveQueued || isLiveRunning;
  const effectiveBusy = isLiveBusy || isThinking;
  const [nowMs, setNowMs] = useState(() => Date.now());
  const inactiveThresholdMins = useInactiveThresholdMins();
  const activityNowSecs = useActivityClockSecs();
  const activeWorkerActivity = activeWorker
    ? classifyWorkerActivity(activeWorker, runStatus, activityNowSecs, inactiveThresholdMins)
    : null;

  useEffect(() => {
    if (!effectiveBusy) {
      return;
    }
    setNowMs(Date.now());
    const id = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [effectiveBusy]);

  const busyElapsed = effectiveBusy ? formatElapsedSecs(activeBusyStartedAt, nowMs) : "";
  const runHealth = isLiveBusy ? resolveRunHealth(runStatus, nowMs) : null;
  const queuedTurns = isLiveBusy ? runStatus?.queued_turns ?? 0 : 0;

  const modelStateInfo = (() => {
    if (lifecycleBusy === "spindown") {
      return {
        tone: "busy" as const,
        label: "Spinning down...",
        tooltip: `Collecting handoff notes before stopping ${activeName}`,
      };
    }
    if (lifecycleBusy === "kill" || lifecycleBusy === "destroy") {
      return {
        tone: "error" as const,
        label: lifecycleBusy === "destroy" ? "Removing..." : "Stopping...",
        tooltip: `Stopping ${activeName} and nested sub-crewmates`,
      };
    }
    if (isTerminalWorker && activeWorkerState) {
      const label =
        activeWorkerState === "aborted"
          ? "Spun down"
          : activeWorkerState === "failed"
            ? "Failed"
            : "Merged";
      return {
        tone: "muted" as const,
        label,
        tooltip: `${activeName} is no longer active. Review handoff history or remove permanently.`,
      };
    }
    if (contextAction === "compact") {
      return {
        tone: "busy" as const,
        label: "Compacting...",
        tooltip: `Summarizing ${activeName}'s context into a fresh session handoff`,
      };
    }
    if (isLiveQueued && runStatus) {
      const cleanDetail = runStatus.detail.replace(/\.+$/, "");
      return {
        tone: "queued" as const,
        label: busyElapsed ? `${cleanDetail} · ${busyElapsed}` : runStatus.detail,
        tooltip: `${providerLabel(activeProvider)} · ${activeModelLabel} · ${runStatus.detail}`,
      };
    }
    if (isLiveRunning && runStatus) {
      const cleanDetail = runStatus.detail.replace(/\.+$/, "");
      const qSuffix = queuedTurns > 0 ? ` (+${queuedTurns})` : "";
      if (runHealth?.isStalled) {
        return {
          tone: "stalled" as const,
          label: `${runHealth.shortLabel}${qSuffix}`,
          tooltip: `${providerLabel(activeProvider)} · ${activeModelLabel} · ${runHealth.label} · ${runStatus.detail}`,
        };
      }
      return {
        tone: "busy" as const,
        label: busyElapsed ? `${cleanDetail} · ${busyElapsed}${qSuffix}` : `${runStatus.detail}${qSuffix}`,
        tooltip: `${providerLabel(activeProvider)} · ${activeModelLabel} · ${runHealth?.label ?? runStatus.detail}`,
      };
    }
    if (isThinking) {
      return {
        tone: "busy" as const,
        label: busyElapsed ? `Thinking · ${busyElapsed}` : "Thinking...",
        tooltip: `Waiting for ${providerLabel(activeProvider)} (${activeModelLabel})`,
      };
    }
    if (runPhase === "error") {
      return {
        tone: "error" as const,
        label: "Last turn failed",
        tooltip: runStatus?.detail || "Last execution returned an error",
      };
    }
    if (!isCurrentProviderConnected) {
      return {
        tone: "muted" as const,
        label: "No plan",
        tooltip: `Connect a ${providerLabel(activeProvider)} plan in Settings to message this agent`,
      };
    }
    if (activeWorker && activeWorkerActivity === "inactive") {
      const idleDur = formatIdleDuration(activeWorker.updated_at, activityNowSecs);
      return {
        tone: "muted" as const,
        label: `Inactive · ${idleDur}`,
        tooltip: `${activeName} has had no activity for ${idleDur}. Send a message to wake it immediately.`,
      };
    }
    if (activeSessionId || runStatus?.session_active) {
      return {
        tone: "active" as const,
        label: "Session active",
        tooltip: `Native ${providerLabel(activeProvider)} session active (${activeModelLabel}). Switching models on the same provider keeps this session; switching providers automatically hands off recent chat history.`,
      };
    }
    if (isCompactedState && !hasMessagesAfterCheckpoint) {
      return {
        tone: "handoff" as const,
        label: "Compacted",
        tooltip: `Context compacted on ${providerLabel(activeProvider)} (${activeModelLabel}). Next message starts a fresh session seeded with the compacted summary.`,
      };
    }
    if (hasPriorHistory) {
      return {
        tone: "handoff" as const,
        label: "Handoff ready",
        tooltip: `Fresh ${providerLabel(activeProvider)} session (${activeModelLabel}). Next message automatically includes recent conversation history and the Captain briefing.`,
      };
    }
    return {
      tone: "ready" as const,
      label: "Ready",
      tooltip: `Ready on ${providerLabel(activeProvider)} (${activeModelLabel}). First message initializes a Captain session.`,
    };
  })();

  return (
    <span
      className={`model-state-pill model-state-${modelStateInfo.tone}`}
      data-worker-activity={activeWorkerActivity ?? undefined}
      title={modelStateInfo.tooltip}
      role="status"
    >
      {modelStateInfo.tone === "busy" ? (
        <span className="live-wave-bars" aria-hidden="true">
          <span />
          <span />
          <span />
        </span>
      ) : (
        <span className="model-state-dot" aria-hidden="true" />
      )}
      <span className="model-state-label">{modelStateInfo.label}</span>
    </span>
  );
});

type CacheTone = "warming" | "warm" | "warning" | "urgent" | "cold" | "managed" | "primed" | "miss";

interface LiveCacheBadgeProps {
  readonly effectiveBusy: boolean;
  readonly provider: ProviderPlan;
  readonly touchedAtSecs: number;
  /** Lifetime reported by the provider, or null when it publishes none. */
  readonly ttlSecs: number | null;
  readonly readTokens: number;
  readonly writeTokens: number;
  readonly inputTokens: number;
  /** False when the token counts are session totals from before per-turn counts were stored. */
  readonly isLastTurn: boolean;
}

function cacheCountdownTone(remainingSecs: number, ttlSecs: number): CacheTone {
  if (remainingSecs <= 0) {
    return "cold";
  }
  const [warnAt, urgentAt] = ttlSecs >= 1800 ? [300, 60] : [90, 30];
  if (remainingSecs > warnAt) {
    return "warm";
  }
  return remainingSecs > urgentAt ? "warning" : "urgent";
}

const LiveCacheBadge = memo(function LiveCacheBadge({
  effectiveBusy,
  provider,
  touchedAtSecs,
  ttlSecs,
  readTokens,
  writeTokens,
  inputTokens,
  isLastTurn,
}: LiveCacheBadgeProps) {
  const [nowMs, setNowMs] = useState(() => Date.now());
  const nowSecs = Math.floor(nowMs / 1000);
  const remainingSecs =
    ttlSecs === null ? null : Math.max(0, ttlSecs - Math.max(0, nowSecs - touchedAtSecs));
  const tickMs =
    effectiveBusy || remainingSecs === 0
      ? 0
      : remainingSecs === null
        ? 30_000
        : remainingSecs > 600
          ? 15_000
          : 1000;

  useEffect(() => {
    setNowMs(Date.now());
    if (tickMs === 0) {
      return;
    }
    const id = window.setInterval(() => setNowMs(Date.now()), tickMs);
    return () => window.clearInterval(id);
  }, [tickMs, touchedAtSecs, ttlSecs]);

  const totalTokens = readTokens + writeTokens + inputTokens;
  // why: round down so a turn that missed part of the cache never reads as 100%
  const hitPct = totalTokens > 0 ? Math.floor((readTokens / totalTokens) * 100) : 0;
  const age = formatIdleDuration(touchedAtSecs, nowSecs);
  const breakdown = [
    `${formatTokens(readTokens)} cached`,
    ...(writeTokens > 0 ? [`${formatTokens(writeTokens)} written`] : []),
    `${formatTokens(inputTokens)} uncached`,
  ].join(", ");
  const usageNote = `${isLastTurn ? "Last turn" : "Session so far"}: ${hitPct}% cache hit (${breakdown})`;

  let tone: CacheTone;
  let text: string;
  let title: string;
  if (effectiveBusy) {
    tone = "warming";
    text = "live";
    title = "A turn is running. Cache results update when it finishes.";
  } else if (ttlSecs !== null && remainingSecs !== null) {
    const ttlLabel = ttlSecs % 3600 === 0 ? `${ttlSecs / 3600}h` : `${Math.round(ttlSecs / 60)}m`;
    tone = cacheCountdownTone(remainingSecs, ttlSecs);
    if (remainingSecs > 0) {
      text = formatCacheCountdown(remainingSecs);
      title = `Verified ${ttlLabel} ${providerLabel(provider)} prompt cache · ${formatShortDuration(remainingSecs)} remaining · ${usageNote}. Send before 0:00 to avoid a cache miss.`;
    } else {
      text = "cold";
      title = `Verified ${ttlLabel} ${providerLabel(provider)} prompt cache has expired. ${usageNote} · ${age} ago. The next turn writes the cache again.`;
    }
  } else {
    if (readTokens > 0) {
      tone = isLastTurn ? "managed" : "primed";
      text = `${hitPct}% · ${age}`;
    } else if (writeTokens > 0) {
      tone = "primed";
      text = `primed · ${age}`;
    } else {
      tone = "miss";
      text = `miss · ${age}`;
    }
    const ttlNote =
      provider === "claude"
        ? "Claude has not reported a cache lifetime for this session yet, so no countdown is shown."
        : `${providerLabel(provider)} manages prompt cache TTL dynamically (no fixed countdown published by provider).`;
    title = `${usageNote} · ${age} ago. ${ttlNote}`;
  }

  const showRing = !effectiveBusy && ttlSecs !== null && remainingSecs !== null;
  const gaugeR = 5;
  const gaugeC = 2 * Math.PI * gaugeR;
  const gaugeOffset = showRing ? gaugeC * (1 - Math.min(1, remainingSecs / ttlSecs)) : 0;

  return (
    <span
      className={`cache-ttl-pill cache-ttl-${tone}`}
      data-cache-ttl-gauge={tone}
      title={title}
    >
      {showRing ? (
        <svg className="cache-ttl-ring" width="13" height="13" viewBox="0 0 14 14" aria-hidden="true">
          <circle cx="7" cy="7" r={gaugeR} className="cache-ttl-track" />
          <circle
            cx="7"
            cy="7"
            r={gaugeR}
            className="cache-ttl-fill"
            strokeDasharray={gaugeC}
            strokeDashoffset={gaugeOffset}
            transform="rotate(-90 7 7)"
          />
        </svg>
      ) : (
        <span className="cache-ttl-dot" aria-hidden="true" />
      )}
      <span className="mono cache-ttl-text">
        <span className="cache-ttl-prefix">Cache </span>
        <span>{text}</span>
      </span>
    </span>
  );
});

interface LiveNextTimerChipProps {
  readonly activeName: string;
  readonly roomActiveTimerCount: number;
  readonly roomNextTimerRunAt: number | null;
  readonly onOpenRoomTimers: () => void;
}

const LiveNextTimerChip = memo(function LiveNextTimerChip({
  activeName,
  roomActiveTimerCount,
  roomNextTimerRunAt,
  onOpenRoomTimers,
}: LiveNextTimerChipProps) {
  const [nowMs, setNowMs] = useState(() => Date.now());

  useEffect(() => {
    if (roomActiveTimerCount <= 0 || !roomNextTimerRunAt || roomNextTimerRunAt <= 0) {
      return;
    }
    setNowMs(Date.now());
    const diffSecs = roomNextTimerRunAt - Math.floor(Date.now() / 1000);
    const intervalMs = diffSecs <= 90 ? 1000 : 15_000;
    const id = window.setInterval(() => setNowMs(Date.now()), intervalMs);
    return () => window.clearInterval(id);
  }, [roomActiveTimerCount, roomNextTimerRunAt]);

  const nextTimerHint =
    roomActiveTimerCount > 0 ? formatCompactNextRun(roomNextTimerRunAt, nowMs) : null;

  return (
    <button
      type="button"
      className={`chat-meta-pill ${
        roomActiveTimerCount > 0 ? "chat-meta-pill-has-items" : ""
      }`}
      data-meta-pill="timers"
      onClick={onOpenRoomTimers}
      title={
        roomActiveTimerCount > 0
          ? `${roomActiveTimerCount} active timer${roomActiveTimerCount === 1 ? "" : "s"} for ${activeName}${nextTimerHint ? ` (next ${nextTimerHint})` : ""}`
          : `View or create scheduled timers for ${activeName}`
      }
    >
      <HeaderClockIcon size={11} className="chat-meta-pill-icon" />
      <span>
        {roomActiveTimerCount === 1 ? "1 timer" : `${roomActiveTimerCount} timers`}
      </span>
      {nextTimerHint && <span className="chat-meta-pill-hint">· {nextTimerHint}</span>}
    </button>
  );
});

interface LiveThinkingCardProps {
  readonly roomKey: string;
  readonly activeName: string;
  readonly activeAvatar: string;
  readonly activeProvider: ProviderPlan;
  readonly isCaptain: boolean;
  readonly isLiveQueued: boolean;
  readonly isLiveBusy: boolean;
  readonly runPhase: string;
  readonly runStatus: AgentRunStatus | null;
  readonly activeBusyStartedAt: number | null;
  readonly cancellingTurn: boolean;
  readonly onCancelTurn?: ((mode?: CancelTurnMode) => Promise<void>) | undefined;
}

const LiveThinkingCard = memo(function LiveThinkingCard({
  roomKey,
  activeName,
  activeAvatar,
  activeProvider,
  isCaptain,
  isLiveQueued,
  isLiveBusy,
  runPhase,
  runStatus,
  activeBusyStartedAt,
  cancellingTurn,
  onCancelTurn,
}: LiveThinkingCardProps) {
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [queuePopoverOpen, setQueuePopoverOpen] = useState(false);
  const queueAnchorRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    setQueuePopoverOpen(false);
  }, [roomKey]);

  useEffect(() => {
    setNowMs(Date.now());
    const id = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, []);

  useEffect(() => {
    if (!queuePopoverOpen) {
      return;
    }
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") {
        setQueuePopoverOpen(false);
      }
    };
    const onDocClick = (e: MouseEvent) => {
      const target = e.target as Node;
      if (queueAnchorRef.current && !queueAnchorRef.current.contains(target)) {
        setQueuePopoverOpen(false);
      }
    };
    window.addEventListener("keydown", onKey);
    document.addEventListener("mousedown", onDocClick);
    return () => {
      window.removeEventListener("keydown", onKey);
      document.removeEventListener("mousedown", onDocClick);
    };
  }, [queuePopoverOpen]);

  const busyElapsed = formatElapsedSecs(activeBusyStartedAt, nowMs);
  const runHealth = isLiveBusy ? resolveRunHealth(runStatus, nowMs) : null;
  const queuedTurns = isLiveBusy ? runStatus?.queued_turns ?? 0 : 0;
  const queuedHumanTurns = isLiveBusy ? runStatus?.queued_human_turns ?? 0 : 0;
  const queuedAutoTurns = isLiveBusy ? runStatus?.queued_auto_turns ?? 0 : 0;
  const queuedItems = isLiveBusy ? runStatus?.queued_items ?? [] : [];
  const liveOutputPreview = isLiveBusy ? runStatus?.last_output_preview ?? null : null;

  const triggerCancel = (mode: CancelTurnMode) => {
    if (!onCancelTurn) {
      return;
    }
    setQueuePopoverOpen(false);
    void onCancelTurn(mode);
  };

  return (
    <div
      className={`msg-row msg-row-agent msg-thinking ${isLiveQueued ? "msg-thinking-queued" : ""}`}
      role="status"
      aria-live="polite"
      data-chat-thinking-indicator
    >
      <span className={`thinking-avatar-halo ${isLiveQueued ? "thinking-avatar-queued" : ""}`}>
        <AvatarPortrait
          avatarId={activeAvatar}
          name={activeName}
          size={26}
          isCaptain={isCaptain}
        />
      </span>
      <div
        className={`msg-bubble msg-bubble-agent msg-bubble-thinking ${
          isLiveQueued
            ? "msg-bubble-queued"
            : runHealth?.isStalled
              ? "msg-bubble-stalled"
              : ""
        }`}
      >
        <div className="thinking-card-head">
          <div className="thinking-card-tags">
            <span
              className={`thinking-phase-tag ${
                isLiveQueued
                  ? "thinking-phase-queued"
                  : runHealth?.isStalled
                    ? "thinking-phase-stalled"
                    : ""
              }`}
            >
              {isLiveQueued ? (
                <>
                  <span className="thinking-queued-dot" aria-hidden="true" />
                  <span>WAITING</span>
                </>
              ) : runHealth?.isStalled ? (
                <>
                  <span className="thinking-health-dot thinking-health-dot-stalled" aria-hidden="true" />
                  <span>
                    {runHealth.kind === "dead"
                      ? "PROCESS EXITED"
                      : runHealth.kind === "waiting_bg"
                        ? "WAITING BG TASK"
                        : "MAY BE STUCK"}
                  </span>
                </>
              ) : (
                <>
                  <span className="live-wave-bars" aria-hidden="true">
                    <span />
                    <span />
                    <span />
                  </span>
                  <span>
                    {runPhase === "starting"
                      ? "STARTING"
                      : runPhase === "tool"
                        ? "RUNNING TOOL"
                        : runPhase === "streaming"
                          ? "WRITING"
                          : "THINKING"}
                  </span>
                </>
              )}
            </span>
            {queuedTurns > 0 && (
              <div className="queue-popover-anchor" ref={queueAnchorRef}>
                <button
                  type="button"
                  className={`thinking-queued-badge thinking-queued-btn mono ${
                    queuedHumanTurns > 0 ? "thinking-queued-has-human" : ""
                  }`}
                  data-action="toggle-queue-popover"
                  aria-expanded={queuePopoverOpen}
                  onClick={() => setQueuePopoverOpen((v) => !v)}
                  title="Inspect queued messages (merged into 1 next turn with your messages first)"
                >
                  {queuedHumanTurns > 0 && queuedAutoTurns > 0
                    ? `+${queuedHumanTurns} you · +${queuedAutoTurns} crew`
                    : queuedHumanTurns > 0
                      ? `+${queuedHumanTurns} queued`
                      : `+${queuedTurns} queued`}
                </button>
                {queuePopoverOpen && (
                  <div
                    className="queue-popover"
                    role="dialog"
                    aria-label="Queued messages"
                    data-queue-popover
                  >
                    <div className="queue-popover-head">
                      <span className="queue-popover-title">Coalesced into 1 next turn</span>
                      <span className="queue-popover-counts mono">
                        {queuedHumanTurns > 0 ? `${queuedHumanTurns} you` : "0 you"}
                        {" · "}
                        {queuedAutoTurns > 0 ? `${queuedAutoTurns} crew/peer` : "0 crew"}
                      </span>
                    </div>
                    <p className="queue-popover-sub">
                      Your messages run at the top of the next turn above crewmate updates.
                    </p>
                    <div className="queue-popover-list">
                      {queuedItems.length > 0 ? (
                        queuedItems.map((item) => {
                          const isHuman =
                            item.kind === "human" || item.kind === "admin_interject";
                          return (
                            <div key={item.id} className="queue-item-row">
                              <span
                                className={`queue-item-tag ${
                                  isHuman ? "queue-item-tag-human" : "queue-item-tag-auto"
                                }`}
                              >
                                {isHuman
                                  ? "YOU"
                                  : item.kind === "crew_report"
                                    ? "CREW"
                                    : "PEER"}
                              </span>
                              <span className="queue-item-sender">{item.sender}</span>
                              <span className="queue-item-preview">{item.preview}</span>
                            </div>
                          );
                        })
                      ) : (
                        <div className="queue-item-empty">
                          {queuedTurns} queued {queuedTurns === 1 ? "update" : "updates"} waiting
                        </div>
                      )}
                    </div>
                    {onCancelTurn && (
                      <div className="queue-popover-actions">
                        <button
                          type="button"
                          className="queue-act-btn queue-act-deliver"
                          data-action="deliver-queued-now"
                          disabled={cancellingTurn}
                          onClick={() => triggerCancel("deliver_queued")}
                        >
                          Stop current &amp; deliver now
                        </button>
                        {queuedAutoTurns > 0 && (
                          <button
                            type="button"
                            className="queue-act-btn queue-act-clear"
                            data-action="clear-auto-backlog"
                            disabled={cancellingTurn}
                            onClick={() => triggerCancel("clear_auto_backlog")}
                          >
                            Clear crew backlog
                          </button>
                        )}
                      </div>
                    )}
                  </div>
                )}
              </div>
            )}
          </div>
          <div className="thinking-card-meta">
            {busyElapsed && <span className="thinking-elapsed mono">{busyElapsed}</span>}
            {onCancelTurn && queuedTurns > 0 && (
              <button
                type="button"
                className="thinking-deliver-btn"
                data-action="deliver-queued-card"
                disabled={cancellingTurn}
                onClick={() => triggerCancel("deliver_queued")}
                title="Stop the active turn and immediately deliver queued messages in 1 coalesced turn"
              >
                {cancellingTurn ? "Delivering..." : "Deliver now"}
              </button>
            )}
            {onCancelTurn && (
              <button
                type="button"
                className="thinking-stop-btn"
                data-action="cancel-turn"
                disabled={cancellingTurn}
                onClick={() => triggerCancel("stop_all")}
                title="Stop the active turn and clear queued turns without removing this agent or its session"
              >
                {cancellingTurn ? "Stopping..." : "Stop turn"}
              </button>
            )}
          </div>
        </div>
        <div className="thinking-label">
          {isLiveBusy && runStatus?.detail
            ? `${activeName}: ${runStatus.detail}`
            : `${activeName} is thinking on ${providerLabel(activeProvider)}...`}
        </div>
        {runHealth && (
          <div className={`thinking-diag-row thinking-diag-${runHealth.kind}`}>
            <span
              className={`thinking-health-dot thinking-health-dot-${runHealth.kind}`}
              aria-hidden="true"
            />
            <span className="thinking-diag-text mono">{runHealth.label}</span>
          </div>
        )}
        {liveOutputPreview && (
          <div className="thinking-preview-line mono" title={liveOutputPreview}>
            {liveOutputPreview}
          </div>
        )}
      </div>
    </div>
  );
});

interface ChatMessageFeedProps {
  readonly items: readonly ChatMessage[];
  readonly missionId: string;
  readonly captainName: string;
  readonly captainAvatar: string;
  readonly activeWorkerId: string | null;
  readonly activeWorkerName: string | null;
  readonly activeWorkerAvatar: string | null;
  readonly activeAvatar: string;
  readonly directory: RoomDirectory;
  readonly sharedDir?: string | undefined;
  readonly resolveWorkspaceRawUrl?: ((relPath: string) => string) | undefined;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
  readonly onRespondCard?:
    | ((card: ChatCard, payload: RespondChatCardRequest) => Promise<void>)
    | undefined;
  readonly pinnedMessageIds?: ReadonlySet<string> | undefined;
  readonly onPinMessage?: ((msg: ChatMessage) => void) | undefined;
  readonly onOpenPeerConvo: (target: PeerConvoTarget) => void;
}

// why: the feed takes names and ids, not whole rows, so token counts ticking on the open Captain or crewmate do not walk every message again
const ChatMessageFeed = memo(function ChatMessageFeed({
  items,
  missionId,
  captainName,
  captainAvatar,
  activeWorkerId,
  activeWorkerName,
  activeWorkerAvatar,
  activeAvatar,
  directory,
  sharedDir,
  resolveWorkspaceRawUrl,
  onOpenWorkspaceFile,
  onRespondCard,
  pinnedMessageIds,
  onPinMessage,
  onOpenPeerConvo,
}: ChatMessageFeedProps) {
  const roomCaptain = useMemo<RoomCaptain>(
    () => ({ id: missionId, captain_name: captainName, captain_avatar: captainAvatar }),
    [missionId, captainName, captainAvatar],
  );
  const [expandedCheckpoints, setExpandedCheckpoints] = useState<Readonly<Record<string, boolean>>>(
    {},
  );

  return (
    <>
      {items.map((m, idx) => {
        const prev = idx > 0 ? items[idx - 1] ?? null : null;
        const divider = dividerLabelBefore(prev, m);
        const timeLabel = formatClockTime(m.created_at);
        if (isOutboundMessageFromAgent(m, missionId, activeWorkerId)) {
          const targetName = resolveMessageRecipientLabel(m, roomCaptain, directory);
          const peerTarget = buildPeerTargetForMessage(m, roomCaptain, directory);
          return (
            <Fragment key={m.id}>
              {divider && (
                <div className="chat-divider" role="separator" aria-label={divider}>
                  <span className="chat-divider-label">{divider}</span>
                </div>
              )}
              <div className="msg-route-card" data-route-card={`${m.sender_name}->${targetName}`}>
                <div className="msg-route-top">
                  <div className="msg-route-who">
                    <AvatarPortrait
                      avatarId={activeAvatar}
                      name={m.sender_name}
                      size={18}
                      isCaptain={m.sender_role === "captain"}
                    />
                    <span className="msg-route-names">
                      <strong>{m.sender_name}</strong>
                      <span className="msg-route-arrow" aria-hidden="true">→</span>
                      <strong>{targetName}</strong>
                    </span>
                    {timeLabel && (
                      <time
                        className="route-time"
                        dateTime={new Date(m.created_at * 1000).toISOString()}
                        title={formatFullDateTime(m.created_at)}
                      >
                        {timeLabel}
                      </time>
                    )}
                  </div>
                  {peerTarget && (
                    <button
                      type="button"
                      className="msg-route-goto"
                      data-action="go-to-convo"
                      onClick={() => onOpenPeerConvo(peerTarget)}
                      title={`Peek into ${m.sender_name} <-> ${targetName} conversation`}
                    >
                      Go to convo →
                    </button>
                  )}
                </div>
                <div className="msg-route-preview">
                  {m.body}
                  <MessageAttachmentGrid
                    attachments={m.attachments}
                    resolveWorkspaceRawUrl={resolveWorkspaceRawUrl}
                    onOpenWorkspaceFile={onOpenWorkspaceFile}
                    compact
                  />
                </div>
              </div>
            </Fragment>
          );
        }
        if (m.relation === "context_checkpoint") {
          const isCompacted = m.sender_name === "Context compacted";
          const isExpanded = Boolean(expandedCheckpoints[m.id]);
          const hasSummary = isCompacted && m.body.trim().length > 0;
          return (
            <Fragment key={m.id}>
              {divider && (
                <div className="chat-divider" role="separator" aria-label={divider}>
                  <span className="chat-divider-label">{divider}</span>
                </div>
              )}
              <div className="chat-checkpoint-wrap" role="status">
                <div
                  className={`chat-divider chat-checkpoint-divider ${
                    isCompacted ? "chat-checkpoint-compacted" : "chat-checkpoint-cleared"
                  }`}
                >
                  {hasSummary ? (
                    <button
                      type="button"
                      className="chat-checkpoint-btn"
                      aria-expanded={isExpanded}
                      onClick={() =>
                        setExpandedCheckpoints((prevMap) => ({
                          ...prevMap,
                          [m.id]: !prevMap[m.id],
                        }))
                      }
                    >
                      <span>{m.sender_name}</span>
                      {timeLabel && <span className="chat-checkpoint-time">· {timeLabel}</span>}
                      <span className="chat-checkpoint-toggle">
                        {isExpanded ? "Hide summary ▴" : "Summary ▾"}
                      </span>
                    </button>
                  ) : (
                    <span className="chat-divider-label chat-checkpoint-pill">
                      <span>{m.sender_name}</span>
                      {timeLabel && <span className="chat-checkpoint-time">· {timeLabel}</span>}
                    </span>
                  )}
                </div>
                {hasSummary && isExpanded && (
                  <div className="chat-checkpoint-summary">{m.body}</div>
                )}
              </div>
            </Fragment>
          );
        }
        return (
          <Fragment key={m.id}>
            {divider && (
              <div className="chat-divider" role="separator" aria-label={divider}>
                <span className="chat-divider-label">{divider}</span>
              </div>
            )}
            <MessageBubbleRow
              message={m}
              missionId={missionId}
              sharedDir={sharedDir}
              resolveWorkspaceRawUrl={resolveWorkspaceRawUrl}
              onOpenWorkspaceFile={onOpenWorkspaceFile}
              onRespondCard={onRespondCard}
              captainAvatar={captainAvatar}
              activeWorkerName={activeWorkerName}
              activeWorkerAvatar={activeWorkerAvatar}
              isPinned={Boolean(pinnedMessageIds?.has(m.id))}
              onPinMessage={onPinMessage}
            />
          </Fragment>
        );
      })}
    </>
  );
});

interface ChatComposerProps {
  readonly roomKey: string;
  readonly missionId: string;
  readonly activeWorkerId: string | null;
  readonly activeName: string;
  readonly isTerminalWorker: boolean;
  readonly hasAnyConnectedPlan: boolean;
  readonly isCurrentProviderConnected: boolean;
  readonly effectiveBusy: boolean;
  readonly cancellingTurn: boolean;
  readonly hasUploadAttachment: boolean;
  readonly hasCancelTurn: boolean;
  readonly onAttachFiles: (files: readonly File[]) => void;
  readonly onSendChat: (payload: {
    readonly mission_id: string;
    readonly target_worker_id?: string | null;
    readonly body: string;
    readonly attachments?: readonly string[];
  }) => Promise<void>;
  /** Only called when `hasCancelTurn` is set. */
  readonly onCancelTurn: (mode?: CancelTurnMode) => Promise<void>;
  readonly onAfterSend: (roomKey: string) => void;
  readonly onComposerError: (msg: string | null, needsPlan: boolean) => void;
  readonly onClipboardPaste: (e: ClipboardEvent<HTMLTextAreaElement>) => void;
  readonly onClipboardKeyDown: (e: KeyboardEvent<HTMLTextAreaElement>) => void;
}

// why: every function passed in keeps one identity for the life of the room, so live status reports and incoming messages redraw the composer only when one of its own flags changes
export const ChatComposer = memo(function ChatComposer({
  roomKey,
  missionId,
  activeWorkerId,
  activeName,
  isTerminalWorker,
  hasAnyConnectedPlan,
  isCurrentProviderConnected,
  effectiveBusy,
  cancellingTurn,
  hasUploadAttachment,
  hasCancelTurn,
  onAttachFiles,
  onSendChat,
  onCancelTurn,
  onAfterSend,
  onComposerError,
  onClipboardPaste,
  onClipboardKeyDown,
}: ChatComposerProps) {
  const { draft: text, sending, attachments: pendingAttachments } = useRoomComposerState(roomKey);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const readyAttachments = useMemo(
    () => pendingAttachments.filter((item) => item.status === "ready" && item.uploaded !== null),
    [pendingAttachments],
  );
  const hasUploadingAttachments = useMemo(
    () => pendingAttachments.some((item) => item.status === "uploading"),
    [pendingAttachments],
  );

  const handleFileInputChange = (e: ChangeEvent<HTMLInputElement>) => {
    const files = e.target.files ? Array.from(e.target.files) : [];
    e.target.value = "";
    if (files.length > 0) {
      onAttachFiles(files);
    }
  };

  const submitMessage = async (interruptActive = false) => {
    const targetRoomKey = roomKey;
    const sentDraft = getRoomDraft(targetRoomKey);
    const trimmed = sentDraft.trim();
    const roomPending = getRoomAttachments(targetRoomKey);
    const uploadingNow = roomPending.some((item) => item.status === "uploading");
    const sentAttachments = roomPending.filter(
      (item) => item.status === "ready" && item.uploaded !== null,
    );
    const readyPaths = sentAttachments.map((item) => item.uploaded!.rel_path);
    if ((!trimmed && readyPaths.length === 0) || isRoomSending(targetRoomKey) || uploadingNow) {
      return;
    }
    const tooLarge = messageTooLargeError(trimmed);
    if (tooLarge) {
      onComposerError(tooLarge, false);
      return;
    }
    onComposerError(null, false);
    setRoomSending(targetRoomKey, true);
    try {
      await onSendChat({
        mission_id: missionId,
        target_worker_id: activeWorkerId,
        body: trimmed,
        ...(readyPaths.length > 0 ? { attachments: readyPaths } : {}),
      });
      setRoomDraft(targetRoomKey, draftAfterSend(getRoomDraft(targetRoomKey), sentDraft));
      for (const item of sentAttachments) {
        removeRoomAttachment(targetRoomKey, item.localId);
      }
      if (interruptActive && hasCancelTurn) {
        await onCancelTurn("deliver_queued");
      }
      onAfterSend(targetRoomKey);
    } catch (eObj) {
      const msg = eObj instanceof Error ? eObj.message : "Failed to send message.";
      onComposerError(
        msg,
        !isCurrentProviderConnected ||
          msg.toLowerCase().includes("plan is connected") ||
          msg.toLowerCase().includes("plans & usage"),
      );
    } finally {
      setRoomSending(targetRoomKey, false);
    }
  };

  const handleFormSubmit = (e: FormEvent) => {
    e.preventDefault();
    void submitMessage();
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    onClipboardKeyDown(e);
    if (e.key === "Enter" && !e.shiftKey && !isImeComposing(e)) {
      e.preventDefault();
      void submitMessage();
    }
  };

  return (
    <form
      className={`composer-box composer-box-attach ${isTerminalWorker ? "composer-box-disabled" : ""}`}
      onSubmit={handleFormSubmit}
    >
      <input
        ref={fileInputRef}
        type="file"
        multiple
        className="attach-hidden-input"
        aria-label="Attach pictures or files"
        onChange={handleFileInputChange}
      />
      <PendingAttachmentBar
        items={pendingAttachments}
        disabled={sending}
        onRemove={(localId) => removeRoomAttachment(roomKey, localId)}
      />
      <div className="composer-input-row">
        {hasUploadAttachment && (
          <button
            type="button"
            className="composer-attach-btn"
            data-action="attach-files"
            aria-label="Attach pictures or files"
            title="Attach pictures or files (or paste / drag and drop)"
            disabled={isTerminalWorker || sending}
            onClick={() => fileInputRef.current?.click()}
          >
            <PaperclipIcon size={15} />
          </button>
        )}
        <AutoGrowTextarea
          aria-label={`Message ${activeName}`}
          className="composer-input"
          value={text}
          disabled={isTerminalWorker}
          onChange={(e) => setRoomDraft(roomKey, e.target.value)}
          onKeyDown={handleKeyDown}
          onPaste={onClipboardPaste}
          placeholder={
            isTerminalWorker
              ? `${activeName} has been spun down. Review handoff notes above or spawn a new crewmate.`
              : !hasAnyConnectedPlan
                ? `Connect a provider plan in Settings to message ${activeName}...`
                : effectiveBusy
                  ? `Message ${activeName} (queued next with priority)...`
                  : `Message ${activeName}...`
          }
        />
        {effectiveBusy &&
          !isTerminalWorker &&
          hasCancelTurn &&
          !hasUploadingAttachments &&
          (text.trim().length > 0 || readyAttachments.length > 0) && (
            <button
              type="button"
              className="composer-interrupt-btn"
              data-action="interrupt-and-send"
              disabled={sending || cancellingTurn}
              onClick={() => void submitMessage(true)}
              title="Stop the active turn and send this message immediately"
            >
              Interrupt &amp; send
            </button>
          )}
        <button
          type="submit"
          className={`composer-send-circle ${sending ? "composer-send-sending" : ""}`}
          aria-label={sending ? "Sending message" : "Send message"}
          title={
            sending
              ? "Sending..."
              : hasUploadingAttachments
                ? "Waiting for attachment uploads..."
                : effectiveBusy
                  ? "Queue with priority for next turn (Enter)"
                  : "Send (Enter)"
          }
          disabled={
            isTerminalWorker ||
            sending ||
            hasUploadingAttachments ||
            (text.trim().length === 0 && readyAttachments.length === 0)
          }
        >
          {sending ? <span className="send-spinner" aria-hidden="true" /> : "↑"}
        </button>
      </div>
    </form>
  );
});

export const ChatRoom = memo(function ChatRoom({
  mission,
  project,
  activeWorker,
  captains,
  missionCrew,
  breadcrumbs,
  messages,
  messagesRoomKey,
  hasMoreMessages = false,
  loadingOlderMessages = false,
  onLoadOlderMessages,
  runStatus,
  liveModels,
  planUsage,
  providerMode,
  syncingModels,
  openChatterSignal = 0,
  onRefreshModels,
  onRefreshRoom,
  onNavigateCaptain,
  onNavigateWorker,
  onOpenPeerConvo,
  onBack,
  onOpenPlanUsage,
  onSpindownWorker,
  onStopWorker,
  onDestroyWorker,
  onUpdateProfile,
  onCompactContext,
  onClearContext,
  onCancelTurn,
  onSendChat,
  onUploadAttachment,
  leftRailCollapsed = false,
  rightRailCollapsed = false,
  onExpandLeftRail,
  onExpandRightRail,
  globalWorkerDefaults,
  effectiveWorkerDefaults,
  onSaveCrewDefaults,
  onResetProjectCrewDefaults,
  sharedDir,
  resolveWorkspaceRawUrl,
  onOpenWorkspaceFile,
  pinnedMessageIds,
  onPinMessage,
  pinsOpen = false,
  roomPinCount = 0,
  roomActiveTimerCount = 0,
  roomNextTimerRunAt = null,
  roomSkillCount = 0,
  roomSkillNames,
  onOpenRoomPins,
  onOpenRoomTimers,
  onOpenRoomSkills,
  sandboxPillLabel = "",
  sandboxPillTone = "muted",
  sandboxPillTitle,
  sandboxNotes = NO_SANDBOX_NOTES,
  onOpenSandboxControls,
  missionProgress = null,
  missionRoleRouting = null,
  routingCrew,
  onRespondCard,
  onSaveRoleRouting,
  onEnableHillclimb,
}: Props) {
  const [progressSheetOpen, setProgressSheetOpen] = useState(false);
  const [roleRoutingOpenSignal, setRoleRoutingOpenSignal] = useState(0);
  const [hillclimbConfirmOpen, setHillclimbConfirmOpen] = useState(false);
  const [enablingHillclimb, setEnablingHillclimb] = useState(false);
  const [hillclimbErr, setHillclimbErr] = useState<string | null>(null);
  const hillclimbAnchorRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    setHillclimbConfirmOpen(false);
    setHillclimbErr(null);
  }, [mission?.id, activeWorker?.id]);
  useEffect(() => {
    if (!hillclimbConfirmOpen) {
      return;
    }
    function onDocClick(e: MouseEvent) {
      if (hillclimbAnchorRef.current && !hillclimbAnchorRef.current.contains(e.target as Node)) {
        setHillclimbConfirmOpen(false);
      }
    }
    function onKey(e: globalThis.KeyboardEvent) {
      if (e.key === "Escape") {
        setHillclimbConfirmOpen(false);
      }
    }
    document.addEventListener("mousedown", onDocClick);
    window.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDocClick);
      window.removeEventListener("keydown", onKey);
    };
  }, [hillclimbConfirmOpen]);
  const [isDraggingFiles, setIsDraggingFiles] = useState(false);
  const dragDepthRef = useRef(0);
  const attachSeqRef = useRef(0);
  const [cancellingTurn, setCancellingTurn] = useState(false);
  const [updatingProfile, setUpdatingProfile] = useState(false);
  const [contextAction, setContextAction] = useState<"compact" | "clear" | null>(null);
  const [contextErr, setContextErr] = useState<string | null>(null);
  const [lifecycleBusy, setLifecycleBusy] = useState<"spindown" | "kill" | "destroy" | null>(null);
  const [killModalMode, setKillModalMode] = useState<"active" | "past" | null>(null);
  const [spindownModalOpen, setSpindownModalOpen] = useState(false);
  const [spindownReason, setSpindownReason] = useState("");
  const [lifecycleErr, setLifecycleErr] = useState<string | null>(null);
  const [modelPopoverOpen, setModelPopoverOpen] = useState(false);
  const [telemetryOpen, setTelemetryOpen] = useState(false);
  const [peekChatterOpen, setPeekChatterOpen] = useState(false);
  const [chatterWidth, setChatterWidth] = useState<number>(() => {
    try {
      const saved = Number(localStorage.getItem("captain.chatterWidth"));
      if (Number.isFinite(saved) && saved >= 280 && saved <= 920) {
        return saved;
      }
    } catch {
      return 340;
    }
    return 340;
  });
  const [resizingChatter, setResizingChatter] = useState(false);
  const chatterResizeOriginRef = useRef<{ startX: number; startW: number } | null>(null);
  const chatStageRef = useRef<HTMLDivElement | null>(null);
  const [modelQuery, setModelQuery] = useState("");
  const [hoveredSpec, setHoveredSpec] = useState<ModelSpec | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [errNeedsPlan, setErrNeedsPlan] = useState(false);
  const [awaitingReply, setAwaitingReply] = useState<{
    readonly roomKey: string;
    readonly replyCount: number;
    readonly startedAtUnix: number;
  } | null>(null);
  const [visibleCount, setVisibleCount] = useState(CHAT_WINDOW_STEP);
  const [windowStartId, setWindowStartId] = useState<string | null>(null);
  const [chatterVisibleCount, setChatterVisibleCount] = useState(CHATTER_WINDOW_STEP);
  const [scrolledUp, setScrolledUp] = useState(false);
  const [hasUnreadBelow, setHasUnreadBelow] = useState(false);
  const lastSeenThreadIdRef = useRef("");

  const endRef = useRef<HTMLDivElement | null>(null);
  const threadRef = useRef<HTMLDivElement | null>(null);
  const scrollContainerRef = useRef<HTMLDivElement | null>(null);
  const chatterListRef = useRef<HTMLDivElement | null>(null);
  const chatterForceScrollRef = useRef(true);
  const draggingSelectRef = useRef(false);
  const forceScrollBottomRef = useRef(true);
  const isAtBottomRef = useRef(true);
  const programmaticScrollRef = useRef(false);
  const pendingScrollAnchorRef = useRef<{ prevHeight: number; prevTop: number } | null>(null);
  const chatterPendingAnchorRef = useRef<{ prevHeight: number; prevTop: number } | null>(null);
  const modelAnchorRef = useRef<HTMLDivElement | null>(null);
  const telemetryAnchorRef = useRef<HTMLDivElement | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const lastChatterSignalRef = useRef(0);
  const prevRoomRef = useRef("");

  const missionId = mission?.id ?? null;
  const activeWorkerId = activeWorker?.id ?? null;
  const currentRoomKey = `${missionId ?? ""}:${activeWorkerId ?? "captain"}`;
  useEffect(() => {
    setProgressSheetOpen(false);
  }, [currentRoomKey]);
  // why: never render previous room messages while the newly selected room is loading
  const roomMessagesReady =
    messagesRoomKey === undefined || messagesRoomKey === currentRoomKey;
  const roomMessages = useMemo(
    () => (roomMessagesReady ? messages : []),
    [roomMessagesReady, messages],
  );

  const connectedPlanSet = useMemo(
    () => new Set(planUsage.filter((p) => p.account_count > 0).map((p) => p.plan)),
    [planUsage],
  );
  const hasAnyConnectedPlan = connectedPlanSet.size > 0;
  const catalog = useMemo(
    () => allModelSpecs(liveModels).filter((m) => connectedPlanSet.has(m.provider)),
    [liveModels, connectedPlanSet],
  );
  const directMessages = useMemo(
    () =>
      roomMessages.filter(
        (m) =>
          m.relation === "human_direct" ||
          m.relation === "context_checkpoint" ||
          (m.relation === "agent_reply" &&
            (!m.recipient_name || m.recipient_name === "You")),
      ),
    [roomMessages],
  );
  const agentChatter = useMemo(
    () =>
      roomMessages.filter(
        (m) =>
          m.relation !== "human_direct" &&
          m.relation !== "context_checkpoint" &&
          !(
            m.relation === "agent_reply" &&
            (!m.recipient_name || m.recipient_name === "You")
          ),
      ),
    [roomMessages],
  );
  const threadItems = useMemo(
    () =>
      roomMessages.filter((m) => {
        if (
          m.relation === "human_direct" ||
          m.relation === "context_checkpoint" ||
          (m.relation === "agent_reply" &&
            (!m.recipient_name || m.recipient_name === "You"))
        ) {
          return true;
        }
        return isOutboundMessageFromAgent(m, missionId, activeWorkerId);
      }),
    [roomMessages, missionId, activeWorkerId],
  );
  const isTerminalWorker =
    activeWorker !== null &&
    (activeWorker.state === "aborted" ||
      activeWorker.state === "failed" ||
      activeWorker.state === "merged");

  useEffect(() => {
    dragDepthRef.current = 0;
    setIsDraggingFiles(false);
  }, [currentRoomKey]);

  const handleAttachFiles = useCallback(
    (incoming: readonly File[]) => {
      if (!missionId || !onUploadAttachment || isTerminalWorker || incoming.length === 0) {
        return;
      }
      const targetRoomKey = currentRoomKey;
      const targetMissionId = missionId;
      const existingCount = getRoomAttachments(targetRoomKey).length;
      const remainingSlots = Math.max(0, MAX_CHAT_ATTACHMENTS - existingCount);
      if (remainingSlots === 0) {
        setErr(`A message can include at most ${MAX_CHAT_ATTACHMENTS} attachments.`);
        return;
      }
      const toProcess = incoming.slice(0, remainingSlots);
      if (incoming.length > remainingSlots) {
        setErr(
          `Only the first ${remainingSlots} file(s) were added (max ${MAX_CHAT_ATTACHMENTS} per message).`,
        );
      } else {
        setErr(null);
      }

      const queued: { readonly entry: PendingAttachment; readonly file: File }[] = [];
      for (const file of toProcess) {
        attachSeqRef.current += 1;
        const localId = `att-${Date.now()}-${attachSeqRef.current}`;
        const displayName = file.name.trim() || "attachment.bin";
        const mimeType = file.type || "application/octet-stream";
        if (file.size > MAX_ATTACHMENT_BYTES) {
          setErr(`"${displayName}" exceeds the 25 MB upload limit.`);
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

      updateRoomAttachments(targetRoomKey, (prev) => [...prev, ...queued.map((q) => q.entry)]);

      for (const { entry, file } of queued) {
        void onUploadAttachment(targetMissionId, file)
          .then((uploaded) => {
            updateRoomAttachments(targetRoomKey, (list) =>
              list.map((item) =>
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
            );
          })
          .catch((eObj: unknown) => {
            const msg = eObj instanceof Error ? eObj.message : "Upload failed.";
            updateRoomAttachments(targetRoomKey, (list) =>
              list.map((item) =>
                item.localId === entry.localId
                  ? { ...item, status: "error" as const, error: msg }
                  : item,
              ),
            );
          });
      }
    },
    [missionId, onUploadAttachment, isTerminalWorker, currentRoomKey],
  );

  function handlePaneDragEnter(e: DragEvent<HTMLElement>) {
    if (isTerminalWorker || !onUploadAttachment || !hasDraggedFiles(e.dataTransfer)) {
      return;
    }
    e.preventDefault();
    dragDepthRef.current += 1;
    setIsDraggingFiles(true);
  }

  function handlePaneDragOver(e: DragEvent<HTMLElement>) {
    if (isTerminalWorker || !onUploadAttachment || !hasDraggedFiles(e.dataTransfer)) {
      return;
    }
    e.preventDefault();
    e.dataTransfer.dropEffect = "copy";
  }

  function handlePaneDragLeave(e: DragEvent<HTMLElement>) {
    if (dragDepthRef.current <= 0) {
      return;
    }
    e.preventDefault();
    dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
    if (dragDepthRef.current === 0) {
      setIsDraggingFiles(false);
    }
  }

  function handlePaneDrop(e: DragEvent<HTMLElement>) {
    dragDepthRef.current = 0;
    setIsDraggingFiles(false);
    if (isTerminalWorker || !onUploadAttachment) {
      return;
    }
    const files = Array.from(e.dataTransfer.files);
    if (files.length > 0) {
      e.preventDefault();
      handleAttachFiles(files);
    }
  }

  const clipboardPaste = useClipboardImagePaste(
    missionId && onUploadAttachment && !isTerminalWorker ? handleAttachFiles : null,
  );

  const agentReplyCount = useMemo(
    () => directMessages.filter((m) => m.relation === "agent_reply").length,
    [directMessages],
  );
  const agentReplyCountRef = useRef(agentReplyCount);
  agentReplyCountRef.current = agentReplyCount;
  const isThinking =
    awaitingReply !== null &&
    awaitingReply.roomKey === currentRoomKey &&
    agentReplyCount <= awaitingReply.replyCount;

  const activeWorkerDescendants = useMemo(
    () => (activeWorkerId ? collectCrewDescendants(missionCrew, activeWorkerId) : []),
    [activeWorkerId, missionCrew],
  );
  const openCrewCount = useMemo(() => countOpenCrew(missionCrew), [missionCrew]);
  const directory = useMemo<RoomDirectory>(
    () => ({
      captains: new Map(captains.map((c) => [c.id, c])),
      crew: new Map(missionCrew.map((w) => [w.id, w])),
    }),
    [captains, missionCrew],
  );

  useEffect(() => {
    const roomKey = `${mission?.id ?? ""}:${activeWorker?.id ?? "captain"}`;
    const roomChanged = roomKey !== prevRoomRef.current;
    const chatterTriggered =
      openChatterSignal > 0 && openChatterSignal !== lastChatterSignalRef.current;
    if (chatterTriggered) {
      lastChatterSignalRef.current = openChatterSignal;
    }
    if (roomChanged) {
      prevRoomRef.current = roomKey;
      setErr(null);
      setErrNeedsPlan(false);
      setContextErr(null);
      setContextAction(null);
      setLifecycleBusy(null);
      setCancellingTurn(false);
      setKillModalMode(null);
      setSpindownModalOpen(false);
      setSpindownReason("");
      setLifecycleErr(null);
      setModelPopoverOpen(false);
      setTelemetryOpen(false);
      setPeekChatterOpen(chatterTriggered);
      setAwaitingReply(null);
      setScrolledUp(false);
      setHasUnreadBelow(false);
      lastSeenThreadIdRef.current = "";
    } else if (chatterTriggered) {
      setPeekChatterOpen(true);
    }
  }, [mission?.id, activeWorker?.id, openChatterSignal]);

  useEffect(() => {
    if (
      awaitingReply &&
      awaitingReply.roomKey === currentRoomKey &&
      agentReplyCount > awaitingReply.replyCount
    ) {
      setAwaitingReply(null);
    }
  }, [awaitingReply, currentRoomKey, agentReplyCount]);

  const visibleThreadItems = useMemo(() => {
    if (windowStartId) {
      const idx = threadItems.findIndex((item) => item.id === windowStartId);
      if (idx !== -1) {
        return threadItems.slice(idx);
      }
    }
    return threadItems.length > visibleCount
      ? threadItems.slice(threadItems.length - visibleCount)
      : threadItems;
  }, [threadItems, visibleCount, windowStartId]);
  const hiddenLocalThreadCount = Math.max(0, threadItems.length - visibleThreadItems.length);
  const canLoadOlderThread = roomMessagesReady && (hiddenLocalThreadCount > 0 || hasMoreMessages);

  const visibleChatter = useMemo(
    () =>
      agentChatter.length > chatterVisibleCount
        ? agentChatter.slice(agentChatter.length - chatterVisibleCount)
        : agentChatter,
    [agentChatter, chatterVisibleCount],
  );
  const hiddenChatterCount = Math.max(0, agentChatter.length - visibleChatter.length);

  function snapThreadToBottom(el: HTMLDivElement) {
    programmaticScrollRef.current = true;
    el.scrollTop = el.scrollHeight;
    window.requestAnimationFrame(() => {
      programmaticScrollRef.current = false;
    });
  }

  function handleLoadOlderThread() {
    if (loadingOlderMessages || !canLoadOlderThread) {
      return;
    }
    const el = scrollContainerRef.current;
    if (el) {
      pendingScrollAnchorRef.current = { prevHeight: el.scrollHeight, prevTop: el.scrollTop };
    }
    if (hiddenLocalThreadCount > 0) {
      const currentStartIdx = Math.max(0, threadItems.length - visibleThreadItems.length);
      const nextStartIdx = Math.max(0, currentStartIdx - CHAT_WINDOW_STEP);
      setWindowStartId(threadItems[nextStartIdx]?.id ?? null);
      setVisibleCount(threadItems.length - nextStartIdx);
    } else if (hasMoreMessages && onLoadOlderMessages) {
      setWindowStartId(null);
      setVisibleCount((c) => Math.max(c, threadItems.length) + 50);
      void onLoadOlderMessages();
    }
  }

  function handleLoadOlderChatter() {
    if (hiddenChatterCount <= 0) {
      return;
    }
    const el = chatterListRef.current;
    if (el) {
      chatterPendingAnchorRef.current = { prevHeight: el.scrollHeight, prevTop: el.scrollTop };
    }
    setChatterVisibleCount((c) => c + CHATTER_WINDOW_STEP);
  }

  const lastChatterId = agentChatter[agentChatter.length - 1]?.id ?? "";

  useEffect(() => {
    setVisibleCount(CHAT_WINDOW_STEP);
    setWindowStartId(null);
    setChatterVisibleCount(CHATTER_WINDOW_STEP);
    pendingScrollAnchorRef.current = null;
    chatterPendingAnchorRef.current = null;
    forceScrollBottomRef.current = true;
    isAtBottomRef.current = true;
    setScrolledUp(false);
    setHasUnreadBelow(false);
    lastSeenThreadIdRef.current = "";
    const raf = window.requestAnimationFrame(() => {
      const el = scrollContainerRef.current;
      if (el) {
        snapThreadToBottom(el);
      }
    });
    return () => window.cancelAnimationFrame(raf);
  }, [activeWorker?.id, mission?.id]);

  useLayoutEffect(() => {
    const anchor = pendingScrollAnchorRef.current;
    const el = scrollContainerRef.current;
    if (!anchor || !el) {
      return;
    }
    programmaticScrollRef.current = true;
    el.scrollTop = anchor.prevTop + (el.scrollHeight - anchor.prevHeight);
    window.requestAnimationFrame(() => {
      programmaticScrollRef.current = false;
    });
    pendingScrollAnchorRef.current = null;
    if (!isAtBottomRef.current && windowStartId === null && visibleThreadItems.length > 0) {
      setWindowStartId(visibleThreadItems[0]!.id);
    }
  }, [visibleThreadItems.length]);

  useLayoutEffect(() => {
    const anchor = chatterPendingAnchorRef.current;
    const el = chatterListRef.current;
    if (!anchor || !el) {
      return;
    }
    el.scrollTop = anchor.prevTop + (el.scrollHeight - anchor.prevHeight);
    chatterPendingAnchorRef.current = null;
  }, [visibleChatter.length]);

  useEffect(() => {
    if (!peekChatterOpen) {
      setChatterVisibleCount(CHATTER_WINDOW_STEP);
      return;
    }
    chatterForceScrollRef.current = true;
    const raf = window.requestAnimationFrame(() => {
      const el = chatterListRef.current;
      if (el) {
        el.scrollTop = el.scrollHeight;
        chatterForceScrollRef.current = false;
      }
    });
    return () => window.cancelAnimationFrame(raf);
  }, [peekChatterOpen, activeWorker?.id, mission?.id]);

  useEffect(() => {
    if (!peekChatterOpen || chatterPendingAnchorRef.current) {
      return;
    }
    const raf = window.requestAnimationFrame(() => {
      const el = chatterListRef.current;
      if (!el) {
        return;
      }
      const distFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
      if (chatterForceScrollRef.current || distFromBottom <= 160) {
        el.scrollTop = el.scrollHeight;
        chatterForceScrollRef.current = false;
      }
    });
    return () => window.cancelAnimationFrame(raf);
  }, [peekChatterOpen, visibleChatter.length, lastChatterId]);

  const lastVisibleThreadId = visibleThreadItems[visibleThreadItems.length - 1]?.id ?? "";

  useLayoutEffect(() => {
    const el = scrollContainerRef.current;
    if (!el || !roomMessagesReady || pendingScrollAnchorRef.current) {
      return;
    }
    const sel = window.getSelection();
    const hasSelection = sel !== null && !sel.isCollapsed;
    if (draggingSelectRef.current || hasSelection) {
      return;
    }
    if (forceScrollBottomRef.current || isAtBottomRef.current) {
      snapThreadToBottom(el);
      forceScrollBottomRef.current = false;
      isAtBottomRef.current = true;
      setScrolledUp(false);
      setHasUnreadBelow(false);
      lastSeenThreadIdRef.current = lastVisibleThreadId;
    } else if (
      lastVisibleThreadId &&
      lastSeenThreadIdRef.current &&
      lastVisibleThreadId !== lastSeenThreadIdRef.current
    ) {
      setScrolledUp(true);
      setHasUnreadBelow(true);
      lastSeenThreadIdRef.current = lastVisibleThreadId;
    } else if (lastVisibleThreadId && !lastSeenThreadIdRef.current) {
      lastSeenThreadIdRef.current = lastVisibleThreadId;
    }
  }, [
    roomMessagesReady,
    visibleThreadItems.length,
    lastVisibleThreadId,
    isThinking,
    runStatus?.last_output_preview,
    currentRoomKey,
  ]);

  useEffect(() => {
    const threadEl = threadRef.current;
    if (!threadEl || typeof ResizeObserver === "undefined") {
      return;
    }
    const observer = new ResizeObserver(() => {
      const el = scrollContainerRef.current;
      if (!el || pendingScrollAnchorRef.current || draggingSelectRef.current) {
        return;
      }
      const sel = window.getSelection();
      if (sel !== null && !sel.isCollapsed) {
        return;
      }
      if (isAtBottomRef.current || forceScrollBottomRef.current) {
        snapThreadToBottom(el);
      }
    });
    observer.observe(threadEl);
    return () => observer.disconnect();
  }, [currentRoomKey]);

  // why: the terminal drawer changes how tall the list is without changing what is in it, and the reader must stay where they were
  useViewportResizeAnchor(scrollContainerRef, currentRoomKey, {
    pinned: () => isAtBottomRef.current,
    held: () => pendingScrollAnchorRef.current !== null || draggingSelectRef.current,
    guard: programmaticScrollRef,
  });

  useEffect(() => {
    const el = scrollContainerRef.current;
    if (!el) {
      return;
    }
    let pointerY = 0;
    let rafId: number | null = null;
    const edgePx = 48;

    const tick = () => {
      if (!draggingSelectRef.current) {
        rafId = null;
        return;
      }
      const rect = el.getBoundingClientRect();
      let delta = 0;
      if (pointerY < rect.top + edgePx) {
        const depth = rect.top + edgePx - pointerY;
        delta = -Math.min(34, Math.max(7, Math.round(depth * 0.48)));
      } else if (pointerY > rect.bottom - edgePx) {
        const depth = pointerY - (rect.bottom - edgePx);
        delta = Math.min(34, Math.max(7, Math.round(depth * 0.48)));
      }
      if (delta !== 0) {
        el.scrollTop += delta;
      }
      rafId = window.requestAnimationFrame(tick);
    };

    const onMouseDown = (e: MouseEvent) => {
      if (e.button !== 0) {
        return;
      }
      const target = e.target as HTMLElement | null;
      if (target?.closest("button, a, input, textarea")) {
        return;
      }
      draggingSelectRef.current = true;
      pointerY = e.clientY;
    };

    const onMouseMove = (e: MouseEvent) => {
      if (!draggingSelectRef.current) {
        return;
      }
      if ((e.buttons & 1) === 0) {
        draggingSelectRef.current = false;
        if (rafId !== null) {
          window.cancelAnimationFrame(rafId);
          rafId = null;
        }
        return;
      }
      pointerY = e.clientY;
      const rect = el.getBoundingClientRect();
      const nearEdge = pointerY < rect.top + edgePx || pointerY > rect.bottom - edgePx;
      if (nearEdge && rafId === null) {
        rafId = window.requestAnimationFrame(tick);
      }
    };

    const stopDrag = () => {
      draggingSelectRef.current = false;
      if (rafId !== null) {
        window.cancelAnimationFrame(rafId);
        rafId = null;
      }
    };

    el.addEventListener("mousedown", onMouseDown);
    window.addEventListener("mousemove", onMouseMove, { passive: true });
    window.addEventListener("mouseup", stopDrag);
    window.addEventListener("blur", stopDrag);
    return () => {
      stopDrag();
      el.removeEventListener("mousedown", onMouseDown);
      window.removeEventListener("mousemove", onMouseMove);
      window.removeEventListener("mouseup", stopDrag);
      window.removeEventListener("blur", stopDrag);
    };
  }, [mission?.id]);

  useEffect(() => {
    if (modelPopoverOpen) {
      setModelQuery("");
      setHoveredSpec(null);
      window.setTimeout(() => searchInputRef.current?.focus(), 10);
    }
  }, [modelPopoverOpen]);

  useEffect(() => {
    function onGlobalKey(e: globalThis.KeyboardEvent) {
      if (isTerminalKeyTarget(e.target)) {
        return;
      }
      if (e.key === "Escape") {
        setModelPopoverOpen(false);
        setTelemetryOpen(false);
        return;
      }
      if (e.altKey && e.key === "ArrowLeft" && activeWorker) {
        e.preventDefault();
        onBack();
      }
    }
    window.addEventListener("keydown", onGlobalKey);
    return () => window.removeEventListener("keydown", onGlobalKey);
  }, [activeWorker, onBack]);

  useEffect(() => {
    if (!modelPopoverOpen && !telemetryOpen) {
      return;
    }
    function onDocClick(e: MouseEvent) {
      const target = e.target as Node;
      if (modelPopoverOpen && modelAnchorRef.current && !modelAnchorRef.current.contains(target)) {
        setModelPopoverOpen(false);
      }
      if (
        telemetryOpen &&
        telemetryAnchorRef.current &&
        !telemetryAnchorRef.current.contains(target)
      ) {
        setTelemetryOpen(false);
      }
    }
    document.addEventListener("mousedown", onDocClick);
    return () => document.removeEventListener("mousedown", onDocClick);
  }, [modelPopoverOpen, telemetryOpen]);

  const handleCancelTurn = useCallback(
    async (mode: CancelTurnMode = "stop_all") => {
      if (!onCancelTurn || cancellingTurn) {
        return;
      }
      setErr(null);
      setCancellingTurn(true);
      try {
        await onCancelTurn(mode);
        if (mode === "stop_all") {
          setAwaitingReply(null);
        }
      } catch (eObj) {
        setErr(eObj instanceof Error ? eObj.message : "Failed updating active turn.");
      } finally {
        setCancellingTurn(false);
      }
    },
    [onCancelTurn, cancellingTurn],
  );

  const handleAfterSend = useCallback(
    (targetRoomKey: string) => {
      forceScrollBottomRef.current = true;
      isAtBottomRef.current = true;
      setWindowStartId(null);
      if (providerMode === "live") {
        setAwaitingReply({
          roomKey: targetRoomKey,
          replyCount: agentReplyCountRef.current,
          startedAtUnix: Math.floor(Date.now() / 1000),
        });
      }
    },
    [providerMode],
  );

  const handleComposerError = useCallback((msg: string | null, needsPlan: boolean) => {
    setErr(msg);
    setErrNeedsPlan(needsPlan);
  }, []);

  // why: the composer must not redraw mid-keystroke because a parent handed down a new function for the same job
  const stableAttachFiles = useStableCallback(handleAttachFiles);
  const stableSendChat = useStableCallback(onSendChat);
  const stableCancelTurn = useStableCallback(
    (mode?: CancelTurnMode): Promise<void> => (onCancelTurn ? onCancelTurn(mode) : Promise.resolve()),
  );
  const stableAfterSend = useStableCallback(handleAfterSend);

  const runPhase = runStatus?.phase ?? "idle";
  const isLiveQueued = runPhase === "queued";
  const isLiveRunning =
    runPhase === "starting" ||
    runPhase === "thinking" ||
    runPhase === "tool" ||
    runPhase === "waiting_bg" ||
    runPhase === "streaming" ||
    runPhase === "retrying";
  const isLiveBusy = isLiveQueued || isLiveRunning;
  const effectiveBusy = isLiveBusy || isThinking;
  const activeBusyStartedAt: number | null =
    typeof runStatus?.started_at === "number"
      ? runStatus.started_at
      : isThinking && awaitingReply !== null
        ? awaitingReply.startedAtUnix
        : isLiveBusy && runStatus !== null
          ? runStatus.updated_at
          : null;

  const activeCacheProvider: ProviderPlan = activeWorker
    ? activeWorker.provider
    : mission?.captain_provider ?? "claude";
  const activeCacheUsage = activeWorker ? activeWorker.usage : mission?.usage ?? null;
  const activeCacheSession = Boolean(
    (activeWorker ? activeWorker.session_id : mission?.captain_session_id) ||
      runStatus?.session_active,
  );
  const lastReplyCreatedAt = useMemo(() => {
    for (let i = directMessages.length - 1; i >= 0; i -= 1) {
      const m = directMessages[i];
      if (m && m.relation === "agent_reply" && m.created_at > 0) {
        return m.created_at;
      }
    }
    return 0;
  }, [directMessages]);
  // why: run status arrives over SSE as soon as a turn ends, while the row waits for the next refetch; older daemons send neither
  const activeCacheRow = activeWorker ?? mission;
  const activeCacheModel = activeWorker ? activeWorker.model : mission?.captain_model;
  const cacheTelemetry =
    runStatus?.cache_touched_at !== undefined &&
    runStatus.provider === activeCacheProvider &&
    runStatus.model === activeCacheModel
      ? runStatus
      : activeCacheRow;
  const lastTurnRead = cacheTelemetry?.last_turn_cache_read_tokens ?? 0;
  const lastTurnWrite = cacheTelemetry?.last_turn_cache_write_tokens ?? 0;
  const lastTurnInput = cacheTelemetry?.last_turn_input_tokens ?? 0;
  const hasLastTurnCache = lastTurnRead + lastTurnWrite + lastTurnInput > 0;
  const badgeReadTokens = hasLastTurnCache ? lastTurnRead : activeCacheUsage?.cache_read_tokens ?? 0;
  const badgeWriteTokens = hasLastTurnCache
    ? lastTurnWrite
    : activeCacheUsage?.cache_write_tokens ?? 0;
  const badgeInputTokens = hasLastTurnCache ? lastTurnInput : activeCacheUsage?.input_tokens ?? 0;
  const cacheTouchedAtSecs =
    cacheTelemetry?.cache_touched_at ??
    (lastReplyCreatedAt > 0
      ? lastReplyCreatedAt
      : runStatus?.phase === "idle" && runStatus.updated_at > 0
        ? runStatus.updated_at
        : 0);
  const reportedTtlSecs = cacheTelemetry?.cache_touched_at ? cacheTelemetry.cache_ttl_secs : null;
  const cacheTtlSecs = reportedTtlSecs && reportedTtlSecs > 0 ? reportedTtlSecs : null;
  const hasCacheHistory =
    activeCacheSession &&
    cacheTouchedAtSecs > 0 &&
    badgeReadTokens + badgeWriteTokens + badgeInputTokens > 0;

  if (!mission) {
    return (
      <main className="chat-pane">
        {(leftRailCollapsed || rightRailCollapsed) && (
          <header className="chat-header">
            <div className="chat-header-left">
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
            </div>
            <div className="chat-header-right">
              {rightRailCollapsed && onExpandRightRail && (
                <button
                  type="button"
                  className="rail-toggle-btn"
                  data-action="expand-right-rail"
                  onClick={onExpandRightRail}
                  aria-label="Expand crew and workspace panel"
                  title="Expand Crew & Workspace panel (Ctrl+Shift+B)"
                >
                  <PanelRightIcon size={15} />
                </button>
              )}
            </div>
          </header>
        )}
        <div className="chat-empty-center">
          <p className="chat-empty-title">Select a Captain to start chatting</p>
          <p className="chat-empty-sub">
            Or click <strong>+</strong> on the left to spin up a new Captain.
          </p>
        </div>
      </main>
    );
  }

  const activeMission = mission;
  const activeName = activeWorker ? activeWorker.name : activeMission.captain_name;
  const activeAvatar = activeWorker ? activeWorker.avatar : activeMission.captain_avatar;
  const activeProvider: ProviderPlan = activeWorker
    ? activeWorker.provider
    : activeMission.captain_provider;
  const activeModelId = activeWorker ? activeWorker.model : activeMission.captain_model;
  const activeReasoning: ReasoningEffort = activeWorker
    ? activeWorker.reasoning_effort
    : activeMission.captain_reasoning;
  const activeAccountId = activeWorker ? activeWorker.account_id : activeMission.account_id;
  const activeSessionId = activeWorker ? activeWorker.session_id : activeMission.captain_session_id;
  const activeUsage = activeWorker ? activeWorker.usage : activeMission.usage;
  const isCurrentProviderConnected = connectedPlanSet.has(activeProvider);

  const activeSpec = isCurrentProviderConnected
    ? findModelSpec(activeProvider, activeModelId, liveModels)
    : catalog[0] ?? null;
  const inspectedSpec = hoveredSpec ?? activeSpec;

  const lastCheckpointIdx = (() => {
    for (let i = directMessages.length - 1; i >= 0; i -= 1) {
      if (directMessages[i]?.relation === "context_checkpoint") {
        return i;
      }
    }
    return -1;
  })();
  const lastCheckpoint = lastCheckpointIdx >= 0 ? directMessages[lastCheckpointIdx] ?? null : null;
  const hasMessagesAfterCheckpoint = directMessages
    .slice(lastCheckpointIdx + 1)
    .some((m) => m.relation === "human_direct" || m.relation === "agent_reply");
  const isCompactedState = lastCheckpoint?.sender_name === "Context compacted";
  const isClearedState = lastCheckpoint?.sender_name === "Context cleared" && !hasMessagesAfterCheckpoint;
  const hasPriorHistory = isCompactedState || hasMessagesAfterCheckpoint;
  const activeModelLabel = activeSpec?.label ?? activeModelId;

  const inputTokens = activeUsage.input_tokens;
  const outputTokens = activeUsage.output_tokens;
  const reasoningTokens = activeUsage.reasoning_tokens;
  const cacheReadTokens = activeUsage.cache_read_tokens;
  const cacheWriteTokens = activeUsage.cache_write_tokens;
  const activeContextTokens = activeUsage.context_tokens ?? 0;
  const totalTokens =
    inputTokens + outputTokens + cacheReadTokens + cacheWriteTokens;
  const totalPromptSide = inputTokens + cacheReadTokens + cacheWriteTokens;
  const cacheHitPct =
    totalPromptSide > 0 ? Math.round((cacheReadTokens / totalPromptSide) * 100) : 0;
  const contextWindowLimit =
    activeSpec?.contextWindow ??
    (activeUsage.context_limit > 0 ? activeUsage.context_limit : 200_000);
  const contextPct =
    contextWindowLimit > 0
      ? Math.min(100, Math.round((activeContextTokens / contextWindowLimit) * 100))
      : 0;
  const showTelemetry = isCurrentProviderConnected || totalTokens > 0 || activeContextTokens > 0;
  const canCompact =
    contextAction === null &&
    !effectiveBusy &&
    (hasMessagesAfterCheckpoint || Boolean(activeSessionId)) &&
    (providerMode !== "live" || isCurrentProviderConnected);
  const canClear =
    contextAction === null &&
    !effectiveBusy &&
    (hasPriorHistory || Boolean(activeSessionId) || totalTokens > 0 || activeContextTokens > 0);

  const activePlanSummary = planUsage.find((p) => p.plan === activeProvider) ?? null;
  const inspectedPlanSummary = inspectedSpec
    ? planUsage.find((p) => p.plan === inspectedSpec.provider) ?? null
    : null;

  const activeHeadline = activePlanSummary ? resolvePlanHeadline(activePlanSummary) : null;
  const activeLeftPct = activeHeadline?.barPct ?? null;
  const inspectedBuckets = (() => {
    if (!inspectedPlanSummary) {
      return [];
    }
    if (inspectedPlanSummary.usage_buckets && inspectedPlanSummary.usage_buckets.length > 0) {
      return inspectedPlanSummary.usage_buckets.slice(0, 4);
    }
    const firstAcc = inspectedPlanSummary.accounts[0];
    return firstAcc ? resolveAccountBuckets(firstAcc).slice(0, 4) : [];
  })();

  const pinnedAccount = activeAccountId
    ? activePlanSummary?.accounts.find((a) => a.id === activeAccountId) ?? null
    : null;

  const normalizedQuery = modelQuery.trim().toLowerCase();
  const groupedModels = PROVIDER_PLANS.filter((p) => connectedPlanSet.has(p.id))
    .map((p) => {
      const items = catalog.filter((m) => {
        if (m.provider !== p.id) {
          return false;
        }
        if (!normalizedQuery) {
          return true;
        }
        return (
          m.label.toLowerCase().includes(normalizedQuery) ||
          m.id.toLowerCase().includes(normalizedQuery) ||
          p.label.toLowerCase().includes(normalizedQuery)
        );
      });
      return { plan: p, items };
    })
    .filter((g) => g.items.length > 0);

  async function applyProfileChange(
    nextProvider: ProviderPlan,
    nextModel: string,
    nextReasoning: ReasoningEffort,
    nextAccountId?: string | null,
  ) {
    setErr(null);
    setUpdatingProfile(true);
    try {
      await onUpdateProfile({
        provider: nextProvider,
        model: nextModel,
        reasoning_effort: nextReasoning,
        account_id: nextAccountId === undefined ? activeAccountId : nextAccountId,
      });
    } catch (eObj) {
      setErr(eObj instanceof Error ? eObj.message : "Failed updating model profile.");
    } finally {
      setUpdatingProfile(false);
    }
  }

  function handleSelectModel(spec: ModelSpec) {
    const nextReasoning = spec.supportedEfforts.includes(activeReasoning)
      ? activeReasoning
      : spec.defaultEffort;
    const keepAccount = spec.provider === activeProvider ? activeAccountId : null;
    void applyProfileChange(spec.provider, spec.id, nextReasoning, keepAccount);
    setHoveredSpec(spec);
  }

  function handleSelectEffort(effort: ReasoningEffort) {
    if (!inspectedSpec) {
      return;
    }
    const target = inspectedSpec;
    const keepAccount = target.provider === activeProvider ? activeAccountId : null;
    void applyProfileChange(target.provider, target.id, effort, keepAccount);
  }

  function handleSelectAccount(accountId: string | null) {
    if (!inspectedSpec) {
      return;
    }
    const target = inspectedSpec;
    const nextReasoning = target.supportedEfforts.includes(activeReasoning)
      ? activeReasoning
      : target.defaultEffort;
    void applyProfileChange(target.provider, target.id, nextReasoning, accountId);
  }

  async function handleCompactContext() {
    if (!canCompact) {
      return;
    }
    setContextErr(null);
    setContextAction("compact");
    try {
      await onCompactContext();
      setTelemetryOpen(false);
    } catch (eObj) {
      setContextErr(eObj instanceof Error ? eObj.message : "Failed compacting context.");
    } finally {
      setContextAction(null);
    }
  }

  async function handleClearContext() {
    if (!canClear) {
      return;
    }
    setContextErr(null);
    setContextAction("clear");
    try {
      await onClearContext();
      setTelemetryOpen(false);
    } catch (eObj) {
      setContextErr(eObj instanceof Error ? eObj.message : "Failed clearing context.");
    } finally {
      setContextAction(null);
    }
  }

  async function handleConfirmSpindown() {
    if (!activeWorker || lifecycleBusy !== null) {
      return;
    }
    const targetId = activeWorker.id;
    const cleanReason = spindownReason.trim();
    setErr(null);
    setLifecycleErr(null);
    setLifecycleBusy("spindown");
    setSpindownModalOpen(false);
    setSpindownReason("");
    try {
      await onSpindownWorker(targetId, cleanReason.length > 0 ? cleanReason : undefined);
    } catch (eObj) {
      const msg = eObj instanceof Error ? eObj.message : "Failed spinning down crewmate.";
      setErr(msg);
      setLifecycleErr(msg);
    } finally {
      setLifecycleBusy(null);
    }
  }

  async function handleConfirmHardKill() {
    if (!activeWorker || lifecycleBusy !== null) {
      return;
    }
    setLifecycleErr(null);
    setLifecycleBusy("kill");
    try {
      await onStopWorker(activeWorker.id);
      setKillModalMode(null);
    } catch (eObj) {
      setLifecycleErr(eObj instanceof Error ? eObj.message : "Failed stopping crewmate.");
    } finally {
      setLifecycleBusy(null);
    }
  }

  async function handleConfirmDestroy() {
    if (!activeWorker || lifecycleBusy !== null) {
      return;
    }
    setLifecycleErr(null);
    setLifecycleBusy("destroy");
    try {
      await onDestroyWorker(activeWorker.id);
      setKillModalMode(null);
    } catch (eObj) {
      setLifecycleErr(eObj instanceof Error ? eObj.message : "Failed removing crewmate.");
    } finally {
      setLifecycleBusy(null);
    }
  }

  const sliderEfforts = inspectedSpec?.supportedEfforts ?? [];
  const inspectedEffortIndex = inspectedSpec
    ? Math.max(
        0,
        sliderEfforts.indexOf(
          activeSpec &&
            inspectedSpec.id === activeSpec.id &&
            inspectedSpec.provider === activeSpec.provider
            ? activeReasoning
            : inspectedSpec.defaultEffort,
        ),
      )
    : 0;
  const sliderProgressPct =
    sliderEfforts.length > 1 ? (inspectedEffortIndex / (sliderEfforts.length - 1)) * 100 : 100;

  function handleChatterResizeDown(e: ReactPointerEvent<HTMLDivElement>) {
    if (e.button !== 0) {
      return;
    }
    e.preventDefault();
    const origin = { startX: e.clientX, startW: chatterWidth };
    chatterResizeOriginRef.current = origin;
    setResizingChatter(true);
    let latestW = chatterWidth;

    const onMove = (ev: globalThis.PointerEvent) => {
      const stageW = chatStageRef.current?.getBoundingClientRect().width ?? 1000;
      const maxW = Math.min(920, Math.max(360, Math.round(stageW * 0.78)));
      const delta = origin.startX - ev.clientX;
      latestW = Math.round(Math.min(maxW, Math.max(280, origin.startW + delta)));
      setChatterWidth(latestW);
    };

    const onUp = () => {
      chatterResizeOriginRef.current = null;
      setResizingChatter(false);
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
      try {
        localStorage.setItem("captain.chatterWidth", String(latestW));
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

  const activeMissionProgress = !activeWorker ? (missionProgress ?? null) : null;
  const isHillclimbRoom = Boolean(activeMission.hillclimb_enabled || activeMissionProgress);

  const showSandboxPill = Boolean(onOpenSandboxControls) && sandboxPillLabel.length > 0;
  const hasRoomMetaStrip = Boolean(
    onOpenRoomPins || onOpenRoomTimers || onOpenRoomSkills || showSandboxPill,
  );

  async function handleConfirmEnableHillclimb() {
    if (!onEnableHillclimb || enablingHillclimb) {
      return;
    }
    setHillclimbErr(null);
    setEnablingHillclimb(true);
    try {
      await onEnableHillclimb();
      setHillclimbConfirmOpen(false);
    } catch (eObj) {
      setHillclimbErr(
        eObj instanceof Error ? eObj.message : "Failed enabling Hillclimb mode.",
      );
    } finally {
      setEnablingHillclimb(false);
    }
  }

  return (
    <main
      className={`chat-pane chat-pane-drop-host ${isHillclimbRoom ? "chat-pane-hillclimb" : ""}`}
      data-hillclimb-room={isHillclimbRoom ? "1" : "0"}
      aria-label="Chatroom"
      onDragEnter={handlePaneDragEnter}
      onDragOver={handlePaneDragOver}
      onDragLeave={handlePaneDragLeave}
      onDrop={handlePaneDrop}
      onPaste={(e) => {
        if (isRoomPasteTarget(e)) {
          clipboardPaste.onPaste(e);
        }
      }}
      onKeyDown={(e) => {
        if (isRoomPasteTarget(e)) {
          clipboardPaste.onKeyDown(e);
        }
      }}
    >
      <DropzoneOverlay visible={isDraggingFiles && !isTerminalWorker} targetName={activeName} />
      <header className="chat-header">
        <div className="chat-header-left">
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
          {activeWorker && (
            <button
              type="button"
              className="back-icon-btn"
              onClick={onBack}
              aria-label="Back to parent"
              title="Back (Alt+Left)"
            >
              ←
            </button>
          )}
          <AvatarPortrait
            avatarId={activeAvatar}
            name={activeName}
            size={28}
            isCaptain={!activeWorker}
          />
          <div className="chat-title-stack">
            <div className="chat-title-row">
              <h1 className="chat-title" title={activeName}>{activeName}</h1>
              {activeWorker ? (
                <span className="tiny-tag tiny-tag-muted" title={`Depth ${activeWorker.depth}`}>
                  <span className="tiny-tag-text">Depth {activeWorker.depth}</span>
                </span>
              ) : project ? (
                <span className="tiny-tag tiny-tag-muted tiny-tag-project" title={project.name}>
                  <span className="tiny-tag-text">{project.name}</span>
                </span>
              ) : (
                <span className="tiny-tag tiny-tag-accent">
                  <span className="tiny-tag-text">Captain</span>
                </span>
              )}
              <LiveModelStatePill
                lifecycleBusy={lifecycleBusy}
                isTerminalWorker={isTerminalWorker}
                activeWorker={activeWorker}
                activeWorkerState={activeWorker?.state ?? null}
                contextAction={contextAction}
                isLiveQueued={isLiveQueued}
                isLiveRunning={isLiveRunning}
                isThinking={isThinking}
                runStatus={runStatus}
                runPhase={runPhase}
                activeBusyStartedAt={activeBusyStartedAt}
                activeName={activeName}
                activeProvider={activeProvider}
                activeModelLabel={activeModelLabel}
                isCurrentProviderConnected={isCurrentProviderConnected}
                activeSessionId={activeSessionId}
                isCompactedState={isCompactedState}
                hasMessagesAfterCheckpoint={hasMessagesAfterCheckpoint}
                hasPriorHistory={hasPriorHistory}
              />
              {hasCacheHistory && (
                <LiveCacheBadge
                  effectiveBusy={effectiveBusy}
                  provider={activeCacheProvider}
                  touchedAtSecs={cacheTouchedAtSecs}
                  ttlSecs={cacheTtlSecs}
                  readTokens={badgeReadTokens}
                  writeTokens={badgeWriteTokens}
                  inputTokens={badgeInputTokens}
                  isLastTurn={hasLastTurnCache}
                />
              )}
            </div>
            {(activeWorker || hasRoomMetaStrip || Boolean(activeMission.goal)) && (
              <div className="chat-header-meta-row">
                {activeWorker && (
                  <nav className="breadcrumbs" aria-label="Hierarchy">
                    <button type="button" className="crumb-link" onClick={onNavigateCaptain}>
                      {activeMission.captain_name}
                    </button>
                    {breadcrumbs.map((node, idx) => (
                      <span key={node.id} className="crumb-seg">
                        <span className="crumb-sep">/</span>
                        {idx === breadcrumbs.length - 1 ? (
                          <span className="crumb-cur">{node.name}</span>
                        ) : (
                          <button
                            type="button"
                            className="crumb-link"
                            onClick={() => onNavigateWorker(node.id)}
                          >
                            {node.name}
                          </button>
                        )}
                      </span>
                    ))}
                  </nav>
                )}
                {activeWorker && hasRoomMetaStrip && (
                  <span className="chat-meta-sep" aria-hidden="true" />
                )}
                {hasRoomMetaStrip && (
                  <div className="chat-meta-strip" role="group" aria-label="Room metadata">
                    {onOpenRoomPins && (
                      <button
                        type="button"
                        className={`chat-meta-pill ${
                          roomPinCount > 0 ? "chat-meta-pill-has-items" : ""
                        } ${pinsOpen ? "chat-meta-pill-active" : ""}`}
                        data-meta-pill="pins"
                        onClick={onOpenRoomPins}
                        title={
                          roomPinCount > 0
                            ? `${roomPinCount} pin${roomPinCount === 1 ? "" : "s"} in ${activeName}'s room`
                            : `Pin a note to ${activeName}'s room`
                        }
                      >
                        <PinIcon size={11} className="chat-meta-pill-icon" />
                        <span>
                          {roomPinCount > 0
                            ? `${roomPinCount} ${roomPinCount === 1 ? "pin" : "pins"}`
                            : "Pin note"}
                        </span>
                      </button>
                    )}
                    {onOpenRoomTimers && (
                      <LiveNextTimerChip
                        activeName={activeName}
                        roomActiveTimerCount={roomActiveTimerCount}
                        roomNextTimerRunAt={roomNextTimerRunAt}
                        onOpenRoomTimers={onOpenRoomTimers}
                      />
                    )}
                    {onOpenRoomSkills && (
                      <button
                        type="button"
                        className={`chat-meta-pill ${
                          roomSkillCount > 0 ? "chat-meta-pill-has-items" : ""
                        }`}
                        data-meta-pill="skills"
                        onClick={onOpenRoomSkills}
                        title={
                          roomSkillNames && roomSkillNames.length > 0
                            ? `Active skills for ${activeName}: ${roomSkillNames.join(", ")}`
                            : `Manage skills attached to ${activeName}`
                        }
                      >
                        <HeaderSkillIcon size={11} className="chat-meta-pill-icon" />
                        <span>
                          {roomSkillCount === 1 ? "1 skill" : `${roomSkillCount} skills`}
                        </span>
                      </button>
                    )}
                    {showSandboxPill && (
                      <button
                        type="button"
                        className={`chat-meta-pill sbx-meta-pill sbx-meta-pill-${sandboxPillTone}`}
                        data-meta-pill="sandbox"
                        aria-label={`Sandbox controls for ${activeName} · ${sandboxPillLabel}`}
                        data-sandbox-tone={sandboxPillTone}
                        onClick={onOpenSandboxControls}
                        title={sandboxPillTitle || `Sandbox of ${activeName}`}
                      >
                        <SandboxIcon size={11} className="chat-meta-pill-icon" />
                        <SandboxStateDot tone={sandboxPillTone} />
                        <span>{sandboxPillLabel}</span>
                      </button>
                    )}
                    {showSandboxPill &&
                      sandboxNotes.map((note) => (
                        <button
                          key={note.key}
                          type="button"
                          className={`chat-meta-pill sbx-meta-pill sbx-meta-pill-${note.tone}`}
                          data-meta-pill={`sandbox-${note.key}`}
                          data-sandbox-tone={note.tone}
                          onClick={onOpenSandboxControls}
                          title={note.text.replaceAll("`", "")}
                        >
                          <span>{note.label}</span>
                        </button>
                      ))}
                  </div>
                )}
                {!activeWorker && activeMission.goal && (
                  <>
                    {hasRoomMetaStrip && (
                      <span className="chat-meta-sep chat-meta-sep-goal" aria-hidden="true" />
                    )}
                    <div className="chat-subtitle chat-subtitle-inline" title={activeMission.goal}>
                      {activeMission.goal}
                    </div>
                  </>
                )}
              </div>
            )}
          </div>
        </div>

        <div className="chat-header-right">
          {!activeWorker && (isHillclimbRoom || onEnableHillclimb) && (
            <div className="hc-confirm-anchor" ref={hillclimbAnchorRef}>
              {isHillclimbRoom ? (
                <span
                  className="hc-active-pill"
                  data-hillclimb-active="1"
                  title="Hillclimb mode is permanently enabled for this room (one-way)"
                >
                  <HillclimbIcon size={12} />
                  <span>Hillclimb</span>
                </span>
              ) : (
                <>
                  <button
                    type="button"
                    className={`hc-toggle-btn ${hillclimbConfirmOpen ? "hc-toggle-btn-open" : ""}`}
                    data-action="open-hillclimb-toggle"
                    aria-expanded={hillclimbConfirmOpen}
                    onClick={() => {
                      setHillclimbErr(null);
                      setHillclimbConfirmOpen((v) => !v);
                    }}
                    title="Enable Hillclimb mode for this room (one-way — cannot be disabled)"
                  >
                    <HillclimbIcon size={12} />
                    <span>Hillclimb</span>
                  </button>
                  {hillclimbConfirmOpen && (
                    <div
                      className="hc-confirm-popover"
                      role="dialog"
                      aria-label="Enable Hillclimb mode"
                      data-hillclimb-confirm-popover
                    >
                      <div className="hc-confirm-title">
                        <HillclimbIcon size={13} />
                        <span>Enable Hillclimb mode?</span>
                      </div>
                      <p className="hc-confirm-copy">
                        Turns on the progress bar, benchmark &amp; idea sheets, and per-role
                        specialist model routing for <strong>{activeMission.captain_name}</strong>.
                      </p>
                      <p className="hc-confirm-warn">
                        One-way toggle: once enabled, this room stays in Hillclimb mode and
                        cannot be switched back.
                      </p>
                      {hillclimbErr && <div className="m-banner m-banner-err">{hillclimbErr}</div>}
                      <div className="hc-confirm-actions">
                        <button
                          type="button"
                          className="btn-pill btn-pill-subtle"
                          disabled={enablingHillclimb}
                          onClick={() => setHillclimbConfirmOpen(false)}
                        >
                          Cancel
                        </button>
                        <button
                          type="button"
                          className="btn-pill btn-pill-accent"
                          data-action="confirm-enable-hillclimb"
                          disabled={enablingHillclimb}
                          onClick={() => void handleConfirmEnableHillclimb()}
                        >
                          {enablingHillclimb ? "Enabling..." : "Enable Hillclimb"}
                        </button>
                      </div>
                    </div>
                  )}
                </>
              )}
            </div>
          )}
          {!activeWorker &&
            globalWorkerDefaults &&
            effectiveWorkerDefaults &&
            onSaveCrewDefaults && (
              <CrewDefaultsPopover
                project={project}
                globalDefaults={globalWorkerDefaults}
                effectiveDefaults={effectiveWorkerDefaults}
                liveModels={liveModels}
                planUsage={planUsage}
                onSaveDefaults={onSaveCrewDefaults}
                onResetProjectDefaults={onResetProjectCrewDefaults}
                missionId={activeMission.id}
                hillclimbEnabled={isHillclimbRoom}
                captainProvider={activeMission.captain_provider}
                crew={routingCrew ?? missionCrew}
                roleRouting={missionRoleRouting}
                onSaveRoleRouting={onSaveRoleRouting}
                openSignal={roleRoutingOpenSignal}
              />
            )}
          {activeWorker && !isTerminalWorker && (
            <div className="crew-lifecycle-actions">
              <button
                type="button"
                className="btn-pill btn-pill-subtle"
                data-action="spindown-crewmate"
                disabled={lifecycleBusy !== null}
                onClick={() => {
                  setLifecycleErr(null);
                  setSpindownReason("");
                  setSpindownModalOpen(true);
                }}
                title="Friendly spin-down: ping this crewmate (and nested sub-crewmates) for a handoff before stopping"
              >
                {lifecycleBusy === "spindown" ? "Spinning down..." : "Spin down"}
              </button>
              <button
                type="button"
                className="btn-pill btn-pill-danger-subtle"
                data-action="kill-crewmate"
                disabled={lifecycleBusy !== null}
                onClick={() => {
                  setLifecycleErr(null);
                  setKillModalMode("active");
                }}
                title="Hard kill immediately or permanently destroy this crewmate and nested sub-crewmates"
              >
                Kill
              </button>
            </div>
          )}
          {activeWorker && isTerminalWorker && (
            <div className="crew-lifecycle-actions">
              <button
                type="button"
                className="btn-pill btn-pill-danger-subtle"
                data-action="destroy-crewmate"
                disabled={lifecycleBusy !== null}
                onClick={() => {
                  setLifecycleErr(null);
                  setKillModalMode("past");
                }}
                title="Permanently delete this crewmate and its chat history"
              >
                Remove
              </button>
            </div>
          )}
          {activeWorker && agentChatter.length > 0 && (
            <span className="header-action-sep" aria-hidden="true" />
          )}
          {agentChatter.length > 0 && (
            <button
              type="button"
              className={`chatter-peek-btn ${peekChatterOpen ? "chatter-peek-btn-open" : ""}`}
              aria-expanded={peekChatterOpen}
              onClick={() => {
                setPeekChatterOpen((prev) => {
                  const next = !prev;
                  if (next) {
                    chatterForceScrollRef.current = true;
                    if (onRefreshRoom) {
                      void onRefreshRoom();
                    }
                  }
                  return next;
                });
              }}
              title={`Peek into agent-to-agent messages for this room (${agentChatter.length})`}
            >
              <span className="chatter-peek-dot" aria-hidden="true" />
              <span className="chatter-peek-label">
                <span className="chatter-peek-full">Agent chatter</span>
                <span className="chatter-peek-short">Chatter</span>
              </span>
              <span className="chatter-peek-count mono">{agentChatter.length}</span>
            </button>
          )}
          {onOpenRoomPins && (
            <button
              type="button"
              className={`chat-header-pin-btn ${
                pinsOpen ? "chat-header-pin-btn-active" : ""
              } ${roomPinCount > 0 ? "chat-header-pin-btn-has-pins" : ""}`}
              data-action="open-room-pins"
              aria-pressed={pinsOpen}
              onClick={onOpenRoomPins}
              title={
                roomPinCount > 0
                  ? `Open Pins for ${activeName} (${roomPinCount} in this room)`
                  : `Open Pins for ${activeName}`
              }
            >
              <PinIcon size={13} className="chat-header-pin-icon" />
              <span className="chat-header-pin-label">Pins</span>
              {roomPinCount > 0 && (
                <span className="chat-header-pin-count mono">{roomPinCount}</span>
              )}
            </button>
          )}
          {rightRailCollapsed && onExpandRightRail && (
            <button
              type="button"
              className="rail-toggle-btn rail-toggle-btn-with-count"
              data-action="expand-right-rail"
              onClick={onExpandRightRail}
              aria-label="Expand crew and workspace panel"
              title="Expand Crew & Workspace panel (Ctrl+Shift+B)"
            >
              <PanelRightIcon size={15} />
              {openCrewCount > 0 && (
                <span className="rail-toggle-count mono">{openCrewCount}</span>
              )}
            </button>
          )}
        </div>
        {effectiveBusy && (
          <div
            className={`header-progress-bar ${isLiveQueued ? "header-progress-queued" : "header-progress-busy"}`}
            aria-hidden="true"
          />
        )}
      </header>

      <MissionProgressBanner
        progress={activeMissionProgress}
        hillclimbEnabled={!activeWorker && isHillclimbRoom}
        captainName={activeMission.captain_name}
        sheetOpen={progressSheetOpen}
        onToggleSheet={() => setProgressSheetOpen((v) => !v)}
        onOpenRoleRouting={
          isHillclimbRoom && onSaveRoleRouting
            ? () => setRoleRoutingOpenSignal((n) => n + 1)
            : undefined
        }
      />

      <div className="chat-body-stage" ref={chatStageRef}>
        <MissionProgressSheet
          progress={activeMissionProgress}
          open={progressSheetOpen}
          onClose={() => setProgressSheetOpen(false)}
          crew={missionCrew}
          roleRouting={missionRoleRouting}
          onSelectWorker={onNavigateWorker}
          onOpenWorkspaceFile={onOpenWorkspaceFile}
          onOpenRoleRouting={
            onSaveRoleRouting
              ? () => setRoleRoutingOpenSignal((n) => n + 1)
              : undefined
          }
        />
        <div className="chat-scroll-pane">
          <div
            className="chat-scroll"
            ref={scrollContainerRef}
            onScroll={(e) => {
              if (programmaticScrollRef.current) {
                return;
              }
              const el = e.currentTarget;
              const distFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
              const atBottom = distFromBottom <= 48;
              isAtBottomRef.current = atBottom;
              if (atBottom) {
                setScrolledUp(false);
                setHasUnreadBelow(false);
                const sel = window.getSelection();
                const selecting =
                  draggingSelectRef.current || (sel !== null && !sel.isCollapsed);
                // why: a room left open while its first drawn message was held in place kept every later message drawn, so typing slowed as the day went on; back at the latest message only the recent ones are needed
                if (!selecting && !pendingScrollAnchorRef.current) {
                  const tailCount = tailCountAtBottom(
                    visibleThreadItems.length,
                    visibleCount,
                    windowStartId !== null,
                  );
                  if (windowStartId !== null) {
                    setWindowStartId(null);
                  }
                  if (tailCount !== visibleCount) {
                    setVisibleCount(tailCount);
                  }
                }
              } else {
                if (windowStartId === null && visibleThreadItems.length > 0) {
                  setWindowStartId(visibleThreadItems[0]!.id);
                }
                setScrolledUp(distFromBottom > 180 || hasUnreadBelow);
              }
              if (
                roomMessagesReady &&
                !forceScrollBottomRef.current &&
                el.scrollTop <= 72 &&
                canLoadOlderThread &&
                !loadingOlderMessages
              ) {
                handleLoadOlderThread();
              }
            }}
          >
          <div className="chat-thread" ref={threadRef}>
            {activeWorker && (
              <div className="task-banner">
                <span className="task-banner-label">Task</span>
                <span>{activeWorker.prompt}</span>
              </div>
            )}

            {canLoadOlderThread && (
              <div className="chat-load-older-wrap">
                <button
                  type="button"
                  className="chat-load-older-btn"
                  data-action="load-older-chat"
                  disabled={loadingOlderMessages}
                  onClick={handleLoadOlderThread}
                >
                  {loadingOlderMessages
                    ? "Loading older messages..."
                    : hiddenLocalThreadCount > 0
                      ? `Load older messages (${hiddenLocalThreadCount}${hasMoreMessages ? "+" : ""} earlier)`
                      : "Load older messages"}
                </button>
              </div>
            )}

            {!roomMessagesReady ? (
              <div className="chat-empty-inline" data-chat-loading-room="1">
                <div>
                  Loading conversation with <strong>{activeName}</strong>...
                </div>
              </div>
            ) : visibleThreadItems.length === 0 ? (
              <div className="chat-empty-inline">
                <div>
                  Start a direct conversation with <strong>{activeName}</strong>.
                </div>
                {sandboxNotes.map((note) => (
                  <div
                    key={note.key}
                    className={`chat-empty-note chat-empty-note-${note.tone}`}
                    role="note"
                    data-sandbox-room-note={note.key}
                  >
                    <span>
                      <SandboxInlineText text={note.text} />
                    </span>
                    {onOpenSandboxControls && (
                      <button
                        type="button"
                        className="chatter-inline-hint"
                        data-action="open-sandbox-controls"
                        onClick={onOpenSandboxControls}
                      >
                        Open sandbox controls →
                      </button>
                    )}
                  </div>
                ))}
                {agentChatter.length > 0 && (
                  <button
                    type="button"
                    className="chatter-inline-hint"
                    onClick={() => setPeekChatterOpen(true)}
                  >
                    Peek at {agentChatter.length} agent-to-agent{" "}
                    {agentChatter.length === 1 ? "message" : "messages"} →
                  </button>
                )}
              </div>
            ) : (
              <ChatMessageFeed
                items={visibleThreadItems}
                missionId={activeMission.id}
                captainName={activeMission.captain_name}
                captainAvatar={activeMission.captain_avatar}
                activeWorkerId={activeWorkerId}
                activeWorkerName={activeWorker ? activeWorker.name : null}
                activeWorkerAvatar={activeWorker ? activeWorker.avatar : null}
                activeAvatar={activeAvatar}
                directory={directory}
                sharedDir={sharedDir}
                resolveWorkspaceRawUrl={resolveWorkspaceRawUrl}
                onOpenWorkspaceFile={onOpenWorkspaceFile}
                onRespondCard={onRespondCard}
                pinnedMessageIds={pinnedMessageIds}
                onPinMessage={onPinMessage}
                onOpenPeerConvo={onOpenPeerConvo}
              />
            )}
            {effectiveBusy && (
              <LiveThinkingCard
                roomKey={currentRoomKey}
                activeName={activeName}
                activeAvatar={activeAvatar}
                activeProvider={activeProvider}
                isCaptain={!activeWorker}
                isLiveQueued={isLiveQueued}
                isLiveBusy={isLiveBusy}
                runPhase={runPhase}
                runStatus={runStatus}
                activeBusyStartedAt={activeBusyStartedAt}
                cancellingTurn={cancellingTurn}
                onCancelTurn={onCancelTurn ? handleCancelTurn : undefined}
              />
            )}
            <div ref={endRef} />
          </div>
          </div>

          {scrolledUp && (
            <div className="scroll-latest-dock">
              <div className="scroll-latest-track">
                <button
                  type="button"
                  className={`scroll-latest-btn ${hasUnreadBelow ? "scroll-latest-btn-unread" : ""}`}
                  data-action="scroll-to-latest"
                  onClick={() => {
                    const el = scrollContainerRef.current;
                    if (el) {
                      el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
                    }
                    forceScrollBottomRef.current = true;
                    isAtBottomRef.current = true;
                    setWindowStartId(null);
                    setScrolledUp(false);
                    setHasUnreadBelow(false);
                  }}
                  title="Jump to latest message"
                >
                  <span className="scroll-latest-arrow" aria-hidden="true">↓</span>
                  <span>{hasUnreadBelow ? "New messages" : "Latest message"}</span>
                </button>
              </div>
            </div>
          )}
        </div>

        {peekChatterOpen && agentChatter.length > 0 && (
          <aside
            className={`chatter-peek-drawer ${resizingChatter ? "panel-resizing" : ""}`}
            aria-label="Agent-to-agent chatter"
            style={{ width: `${chatterWidth}px` }}
          >
            <div
              className={`resize-handle resize-handle-left ${resizingChatter ? "resize-handle-active" : ""}`}
              role="separator"
              aria-orientation="vertical"
              aria-label="Resize agent chatter panel"
              data-resize-handle="chatter"
              title="Drag to resize horizontally (double-click to reset)"
              onPointerDown={handleChatterResizeDown}
              onDoubleClick={() => {
                setChatterWidth(340);
                try {
                  localStorage.setItem("captain.chatterWidth", "340");
                } catch {
                  return;
                }
              }}
            />
            <div className="chatter-drawer-head">
              <div>
                <div className="chatter-drawer-title">Agent chatter</div>
                <div className="chatter-drawer-sub">
                  Direct neighbor messages involving {activeName}
                </div>
              </div>
              <button
                type="button"
                className="icon-btn"
                aria-label="Close agent chatter"
                onClick={() => setPeekChatterOpen(false)}
              >
                ✕
              </button>
            </div>
            <div
              className="chatter-drawer-list"
              ref={chatterListRef}
              onScroll={(e) => {
                if (e.currentTarget.scrollTop <= 72 && hiddenChatterCount > 0) {
                  handleLoadOlderChatter();
                }
              }}
            >
              {hiddenChatterCount > 0 && (
                <div className="chat-load-older-wrap">
                  <button
                    type="button"
                    className="chat-load-older-btn"
                    data-action="load-older-chatter"
                    onClick={handleLoadOlderChatter}
                  >
                    Load older chatter ({hiddenChatterCount} earlier)
                  </button>
                </div>
              )}
              {visibleChatter.map((m) => {
                const relTag = relationLabel(m.relation);
                const peerTarget = buildPeerTargetForMessage(m, activeMission, directory);
                return (
                  <div key={m.id} className="chatter-item">
                    <div className="chatter-item-head">
                      <AvatarPortrait
                        avatarId={m.sender_name.toLowerCase()}
                        name={m.sender_name}
                        size={20}
                        isCaptain={m.sender_role === "captain"}
                      />
                      <span className="chatter-sender">
                        {m.sender_name}
                        {m.recipient_name && m.recipient_name !== "You" && (
                          <span className="chatter-recipient"> → {m.recipient_name}</span>
                        )}
                      </span>
                      {relTag && <span className="msg-rel-pill">{relTag}</span>}
                      {m.created_at > 0 && (
                        <time
                          className="msg-time chatter-time"
                          dateTime={new Date(m.created_at * 1000).toISOString()}
                          title={formatFullDateTime(m.created_at)}
                        >
                          {formatClockTime(m.created_at)}
                        </time>
                      )}
                    </div>
                    <div className="chatter-item-body">
                      {(!m.attachments || m.attachments.length === 0) &&
                      isSilentReplyBody(m.body) ? (
                        <span className="msg-silent-inline" data-silent-receipt="true">
                          ✓ {SILENT_RECEIPT_SHORT_LABEL}
                        </span>
                      ) : (
                        m.body.trim().length > 0 && (
                          <MarkdownBody
                            text={m.body}
                            missionId={activeMission.id}
                            sharedDir={sharedDir}
                            resolveWorkspaceRawUrl={resolveWorkspaceRawUrl}
                            onOpenWorkspaceFile={onOpenWorkspaceFile}
                          />
                        )
                      )}
                      <MessageAttachmentGrid
                        attachments={m.attachments}
                        resolveWorkspaceRawUrl={resolveWorkspaceRawUrl}
                        onOpenWorkspaceFile={onOpenWorkspaceFile}
                        compact
                      />
                    </div>
                    {peerTarget && (
                      <div className="chatter-item-foot">
                        <button
                          type="button"
                          className="msg-route-goto"
                          data-action="chatter-go-to-convo"
                          data-chatter-pair={`${peerTarget.sender.name}->${peerTarget.receiver.name}`}
                          onClick={() => {
                            setPeekChatterOpen(false);
                            onOpenPeerConvo(peerTarget);
                          }}
                        >
                          Go to convo →
                        </button>
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          </aside>
        )}
      </div>

      <div className="composer-wrap">
        <div className="composer-shell">
          {err && (
            <div className="composer-err" role="alert">
              <div className="composer-err-row">
                <span>{err}</span>
                {errNeedsPlan && (
                  <button
                    type="button"
                    className="composer-err-cta"
                    onClick={onOpenPlanUsage}
                  >
                    Connect a plan →
                  </button>
                )}
              </div>
            </div>
          )}
          <ChatComposer
            roomKey={currentRoomKey}
            missionId={activeMission.id}
            activeWorkerId={activeWorker ? activeWorker.id : null}
            activeName={activeName}
            isTerminalWorker={isTerminalWorker}
            hasAnyConnectedPlan={hasAnyConnectedPlan}
            isCurrentProviderConnected={isCurrentProviderConnected}
            effectiveBusy={effectiveBusy}
            cancellingTurn={cancellingTurn}
            hasUploadAttachment={Boolean(onUploadAttachment)}
            hasCancelTurn={Boolean(onCancelTurn)}
            onAttachFiles={stableAttachFiles}
            onSendChat={stableSendChat}
            onCancelTurn={stableCancelTurn}
            onAfterSend={stableAfterSend}
            onComposerError={handleComposerError}
            onClipboardPaste={clipboardPaste.onPaste}
            onClipboardKeyDown={clipboardPaste.onKeyDown}
          />

          <div className="composer-bar">
            <div className="composer-bar-left">
              {isHillclimbRoom && !activeWorker && (
                <span
                  className="composer-hc-badge"
                  data-hillclimb-composer-badge="1"
                  title="Hillclimb mode active — permanent for this room"
                >
                  <HillclimbIcon size={11} />
                  <span>Hillclimb</span>
                </span>
              )}
              <div className="popover-anchor" ref={modelAnchorRef}>
                <button
                  type="button"
                  className={`model-trigger ${modelPopoverOpen ? "model-trigger-open" : ""}`}
                  aria-expanded={modelPopoverOpen}
                  aria-haspopup="dialog"
                  disabled={updatingProfile}
                  onClick={() => {
                    setTelemetryOpen(false);
                    setModelPopoverOpen((v) => !v);
                  }}
                >
                  {isCurrentProviderConnected && activeSpec ? (
                    <>
                      <ProviderMark plan={activeProvider} />
                      <span className="model-trigger-name">{activeSpec.label}</span>
                      <span className="model-trigger-effort">
                        {REASONING_LABELS[activeReasoning]}
                      </span>
                    </>
                  ) : hasAnyConnectedPlan ? (
                    <span className="model-trigger-empty">Select a connected model</span>
                  ) : (
                    <span className="model-trigger-empty">No plan connected</span>
                  )}
                  <span className="model-trigger-caret" aria-hidden="true">⌄</span>
                </button>

                {modelPopoverOpen && (
                  <div
                    className={`model-popover ${!hasAnyConnectedPlan ? "model-popover-single" : ""}`}
                    role="dialog"
                    aria-label="Choose model and reasoning"
                  >
                    {!hasAnyConnectedPlan ? (
                      <div className="model-popover-empty">
                        <div className="mp-empty-title">No provider plans connected</div>
                        <p className="mp-empty-copy">
                          Connect Claude, Codex, Gemini, OpenCode, OpenCode Go, or OpenRouter in
                          Settings to query live models from your provider backend.
                        </p>
                        <button
                          type="button"
                          className="btn-pill btn-pill-accent"
                          onClick={() => {
                            setModelPopoverOpen(false);
                            onOpenPlanUsage();
                          }}
                        >
                          Connect a plan →
                        </button>
                      </div>
                    ) : (
                      <>
                        <div className="mp-left">
                          <div className="mp-search-wrap">
                            <span className="mp-search-icon" aria-hidden="true">⌕</span>
                            <input
                              ref={searchInputRef}
                              type="text"
                              className="mp-search-input"
                              value={modelQuery}
                              onChange={(e) => setModelQuery(e.target.value)}
                              placeholder="Search models..."
                              aria-label="Search models"
                            />
                            <button
                              type="button"
                              className="mp-sync-btn"
                              disabled={syncingModels}
                              onClick={() => void onRefreshModels()}
                              title="Query live models from connected providers"
                              aria-label="Sync live models"
                            >
                              {syncingModels ? "…" : "↻"}
                            </button>
                          </div>
                          <div className="mp-list">
                            {groupedModels.length === 0 ? (
                              <div className="mp-empty">
                                {syncingModels
                                  ? "Loading live models..."
                                  : "No matching models"}
                              </div>
                            ) : (
                              groupedModels.map((group) => (
                                <div key={group.plan.id} className="mp-group">
                                  <div className="mp-group-head">
                                    <span>{group.plan.label}</span>
                                  </div>
                                  {group.items.map((item) => {
                                    const isActive =
                                      isCurrentProviderConnected &&
                                      activeSpec !== null &&
                                      item.provider === activeProvider &&
                                      item.id === activeSpec.id;
                                    const isInspected =
                                      inspectedSpec !== null &&
                                      item.provider === inspectedSpec.provider &&
                                      item.id === inspectedSpec.id;
                                    return (
                                      <button
                                        key={`${item.provider}:${item.id}`}
                                        type="button"
                                        className={`mp-item ${isActive ? "mp-item-active" : ""} ${isInspected ? "mp-item-hovered" : ""}`}
                                        onMouseEnter={() => setHoveredSpec(item)}
                                        onFocus={() => setHoveredSpec(item)}
                                        onClick={() => handleSelectModel(item)}
                                      >
                                        <span className="mp-item-left">
                                          <ProviderMark plan={item.provider} />
                                          <span className="mp-item-label">{item.label}</span>
                                        </span>
                                        <span className="mp-item-right">
                                          {item.source && item.source !== "catalog" && (
                                            <span className="mp-src-tag">
                                              {item.source === "api" || item.source === "models.dev"
                                                ? "live"
                                                : item.source}
                                            </span>
                                          )}
                                          {isActive && <span className="mp-check">✓</span>}
                                        </span>
                                      </button>
                                    );
                                  })}
                                </div>
                              ))
                            )}
                          </div>
                        </div>

                        {inspectedSpec && (
                          <div className="mp-right">
                            <div className="mp-detail-head">
                              <div className="mp-detail-title">{inspectedSpec.label}</div>
                              <div className="mp-detail-sub">
                                <span>{providerLabel(inspectedSpec.provider)}</span>
                                {inspectedSpec.source && (
                                  <span className="mp-src-tag">
                                    {inspectedSpec.source === "api"
                                      ? "Live API"
                                      : inspectedSpec.source === "models.dev"
                                        ? "Live"
                                        : inspectedSpec.source === "cli"
                                          ? "CLI"
                                          : inspectedSpec.source === "config"
                                            ? "Local"
                                            : "Catalog"}
                                  </span>
                                )}
                              </div>
                            </div>

                            <div className="mp-stats">
                              <div className="mp-stat-row">
                                <span className="mp-stat-k">Context</span>
                                <span className="mp-stat-v mono">
                                  {formatContextWindow(inspectedSpec.contextWindow)}
                                </span>
                              </div>
                              {inspectedBuckets.map((bucket) => (
                                <div key={bucket.id} className="mp-stat-row">
                                  <span className="mp-stat-k">{bucket.label}</span>
                                  <span className="mp-stat-v">
                                    {bucket.left_pct !== null ? (
                                      <span className="mp-quota-inline">
                                        <QuotaPips leftPct={bucket.left_pct} />
                                        <span className="mono">{bucket.left_pct}% left</span>
                                      </span>
                                    ) : bucket.detail ? (
                                      <span className="mp-muted">{bucket.detail}</span>
                                    ) : (
                                      <span className="mp-muted">Not read yet</span>
                                    )}
                                  </span>
                                </div>
                              ))}
                              {inspectedPlanSummary?.lowest_account_note && (
                                <div className="mp-stat-note">
                                  {inspectedPlanSummary.lowest_account_note}
                                </div>
                              )}
                            </div>

                            {inspectedPlanSummary && inspectedPlanSummary.accounts.length > 0 && (
                              <div className="mp-accounts">
                                <div className="mp-section-row">
                                  <span className="mp-stat-k">Account pool</span>
                                  <span className="mp-muted">
                                    {inspectedPlanSummary.account_count}{" "}
                                    {inspectedPlanSummary.account_count === 1
                                      ? "account"
                                      : "accounts"}
                                  </span>
                                </div>
                                <div className="mp-seat-chips">
                                  <button
                                    type="button"
                                    className={`mp-seat-chip ${
                                      inspectedSpec.provider === activeProvider &&
                                      activeAccountId === null
                                        ? "mp-seat-chip-active"
                                        : ""
                                    }`}
                                    onClick={() => handleSelectAccount(null)}
                                  >
                                    All ({inspectedPlanSummary.account_count})
                                  </button>
                                  {inspectedPlanSummary.accounts.map((acc) => {
                                    const pinned =
                                      inspectedSpec.provider === activeProvider &&
                                      activeAccountId === acc.id;
                                    return (
                                      <button
                                        key={acc.id}
                                        type="button"
                                        className={`mp-seat-chip ${pinned ? "mp-seat-chip-active" : ""}`}
                                        onClick={() => handleSelectAccount(acc.id)}
                                        title={acc.status_note}
                                      >
                                        {acc.label}
                                        {acc.weekly_left_pct !== null && (
                                          <span className="mp-seat-pct mono">
                                            {acc.weekly_left_pct}%
                                          </span>
                                        )}
                                      </button>
                                    );
                                  })}
                                </div>
                              </div>
                            )}

                            <div className="mp-slider-block">
                              <div className="mp-section-row">
                                <span className="mp-stat-k">Reasoning</span>
                                <span className="mp-slider-val">
                                  {REASONING_LABELS[sliderEfforts[inspectedEffortIndex] ?? "medium"]}
                                </span>
                              </div>
                              <div className="mp-slider-wrap">
                                <div className="mp-slider-track">
                                  <div
                                    className="mp-slider-fill"
                                    style={{ width: `${sliderProgressPct}%` }}
                                  />
                                </div>
                                <input
                                  type="range"
                                  className="mp-range"
                                  aria-label="Reasoning effort"
                                  min={0}
                                  max={Math.max(0, sliderEfforts.length - 1)}
                                  step={1}
                                  value={inspectedEffortIndex}
                                  onChange={(e) => {
                                    const idx = Number(e.target.value);
                                    const eff = sliderEfforts[idx];
                                    if (eff) {
                                      handleSelectEffort(eff);
                                    }
                                  }}
                                />
                              </div>
                              <div className="mp-slider-labels">
                                {sliderEfforts.map((eff) => {
                                  const selected = eff === sliderEfforts[inspectedEffortIndex];
                                  return (
                                    <button
                                      key={eff}
                                      type="button"
                                      className={`mp-effort-lbl ${selected ? "mp-effort-lbl-active" : ""}`}
                                      onClick={() => handleSelectEffort(eff)}
                                    >
                                      {REASONING_LABELS[eff]}
                                    </button>
                                  );
                                })}
                              </div>
                            </div>
                          </div>
                        )}
                      </>
                    )}
                  </div>
                )}
              </div>

              {isCurrentProviderConnected ? (
                <button
                  type="button"
                  className="quota-trigger"
                  onClick={onOpenPlanUsage}
                  title="View pooled account usage and refresh live quota"
                >
                  <QuotaPips leftPct={activeLeftPct} />
                  <span className={activeHeadline?.isMetric ? "mono" : "quota-unread"}>
                    {activeHeadline?.label || "Not read yet"}
                  </span>
                  {pinnedAccount ? (
                    <span className="quota-seat-tag">{pinnedAccount.label}</span>
                  ) : (activePlanSummary?.account_count ?? 1) > 1 ? (
                    <span className="quota-seat-tag">
                      {activePlanSummary?.account_count} seats
                    </span>
                  ) : null}
                </button>
              ) : (
                <button
                  type="button"
                  className="quota-trigger quota-connect-cta"
                  onClick={onOpenPlanUsage}
                >
                  Connect a plan →
                </button>
              )}
            </div>

            {showTelemetry && (
              <div className="composer-bar-right">
                <div className="popover-anchor" ref={telemetryAnchorRef}>
                  <button
                    type="button"
                    className={`composer-telemetry ${telemetryOpen ? "composer-telemetry-open" : ""}`}
                    aria-expanded={telemetryOpen}
                    aria-haspopup="dialog"
                    onClick={() => {
                      setModelPopoverOpen(false);
                      setContextErr(null);
                      setTelemetryOpen((v) => !v);
                    }}
                    title={`Active context: ${formatTokens(activeContextTokens)} / ${formatContextWindow(contextWindowLimit)} (${contextPct}%). Click for breakdown, compact, or clear context.`}
                  >
                    <ContextRing pct={contextPct} />
                    <span className="telemetry-ctx mono">{contextPct}%</span>
                    <span className="telemetry-sep" aria-hidden="true">·</span>
                    <span className="telemetry-metric mono">↑ {formatTokens(inputTokens)}</span>
                    <span className="telemetry-metric mono">↓ {formatTokens(outputTokens)}</span>
                    <span
                      className={`telemetry-cache mono ${
                        cacheHitPct >= 50 && cacheReadTokens > 0 ? "telemetry-cache-warm" : ""
                      }`}
                    >
                      {cacheHitPct}% cache
                    </span>
                  </button>

                  {telemetryOpen && (
                    <div
                      className="telemetry-popover"
                      role="dialog"
                      aria-label="Context window and session usage"
                    >
                      <div className="tp-head">
                        <span className="tp-title">Context window</span>
                        <span className="tp-ctx mono">
                          {formatTokens(activeContextTokens)} / {formatContextWindow(contextWindowLimit)} ({contextPct}%)
                        </span>
                      </div>
                      <div className="tp-bar-track" aria-hidden="true">
                        <div
                          className={`tp-bar-fill ${
                            contextPct >= 85
                              ? "tp-bar-high"
                              : contextPct >= 60
                                ? "tp-bar-mid"
                                : ""
                          }`}
                          style={{ width: `${contextPct}%` }}
                        />
                      </div>
                      <div className="tp-section-label">Session totals</div>
                      <div className="tp-rows">
                        <div className="tp-row">
                          <span className="tp-k">Input (uncached)</span>
                          <span className="tp-v mono">{inputTokens.toLocaleString()}</span>
                        </div>
                        <div className="tp-row">
                          <span className="tp-k">Output</span>
                          <span className="tp-v mono">{outputTokens.toLocaleString()}</span>
                        </div>
                        <div className="tp-row">
                          <span className="tp-k">
                            {reasoningTokens > 0 && reasoningTokens <= outputTokens
                              ? "Reasoning (incl.)"
                              : "Reasoning"}
                          </span>
                          <span className="tp-v mono">{reasoningTokens.toLocaleString()}</span>
                        </div>
                        <div className="tp-row">
                          <span className="tp-k">Cache read</span>
                          <span className="tp-v mono">{cacheReadTokens.toLocaleString()}</span>
                        </div>
                        <div className="tp-row">
                          <span className="tp-k">Cache write</span>
                          <span className="tp-v mono">{cacheWriteTokens.toLocaleString()}</span>
                        </div>
                        <div className="tp-row tp-row-emph">
                          <span className="tp-k">Cache hit rate</span>
                          <span className="tp-v mono">{cacheHitPct}%</span>
                        </div>
                      </div>
                      <div className="tp-foot">
                        {activeSessionId || runStatus?.session_active
                          ? "Native CLI session active. Context reflects your latest turn; totals reset on provider switch, compact, or clear."
                          : isCompactedState && !hasMessagesAfterCheckpoint
                            ? "Compacted summary queued. Next message opens a fresh session seeded with the checkpoint notes."
                            : isClearedState
                              ? "Context cleared. Next message starts a clean session with the Captain briefing."
                              : hasPriorHistory
                                ? "New session queued with automatic conversation history handoff."
                                : "Fresh session starts on your first message with the Captain briefing."}
                      </div>
                      {contextErr && (
                        <div className="tp-err" role="alert">
                          {contextErr}
                        </div>
                      )}
                      <div className="tp-actions">
                        <button
                          type="button"
                          className="tp-action-btn"
                          data-action="compact-context"
                          disabled={!canCompact}
                          onClick={() => void handleCompactContext()}
                          title="Summarize the current conversation into a fresh session checkpoint"
                        >
                          {contextAction === "compact" ? "Compacting..." : "Compact"}
                        </button>
                        <button
                          type="button"
                          className="tp-action-btn tp-action-btn-danger"
                          data-action="clear-context"
                          disabled={!canClear}
                          onClick={() => void handleClearContext()}
                          title="Start a completely fresh session without carrying prior messages forward"
                        >
                          {contextAction === "clear" ? "Clearing..." : "Clear context"}
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              </div>
            )}
            <TerminalTrigger />
          </div>
        </div>
      </div>

      {activeWorker && (
        <Modal
          open={spindownModalOpen}
          title={`Spin down ${activeWorker.name}?`}
          subtitle="Friendly spin-down asks for a concise handoff summary before stopping."
          onClose={() => setSpindownModalOpen(false)}
        >
          {activeWorkerDescendants.length > 0 && (
            <div className="spindown-cascade-info" role="status">
              <strong>Waterfall spin-down:</strong> Will also collect handoffs from{" "}
              {activeWorkerDescendants.length} nested{" "}
              {activeWorkerDescendants.length === 1 ? "sub-crewmate" : "sub-crewmates"} (
              {activeWorkerDescendants
                .slice(0, 4)
                .map((d) => d.name)
                .join(", ")}
              {activeWorkerDescendants.length > 4
                ? ` +${activeWorkerDescendants.length - 4} more`
                : ""}
              ) deepest-first before stopping.
            </div>
          )}

          <p className="kill-modal-copy">
            <strong>{activeWorker.name}</strong> will wrap up with a brief handoff note, post it to
            its parent, revoke its active token, and move into <strong>Past crew</strong>.
          </p>

          <div className="m-field">
            <label htmlFor="spindown-reason" className="m-label">
              Reason (optional)
            </label>
            <input
              id="spindown-reason"
              className="m-input"
              value={spindownReason}
              onChange={(e) => setSpindownReason(e.target.value)}
              placeholder="e.g. Task complete, wrapping up..."
              disabled={lifecycleBusy !== null}
            />
          </div>

          {lifecycleErr && <div className="m-banner m-banner-err">{lifecycleErr}</div>}

          <div className="kill-modal-actions">
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              disabled={lifecycleBusy !== null}
              onClick={() => setSpindownModalOpen(false)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="btn-pill btn-pill-accent"
              data-action="confirm-spindown-crewmate"
              disabled={lifecycleBusy !== null}
              onClick={() => void handleConfirmSpindown()}
            >
              {lifecycleBusy === "spindown" ? "Spinning down..." : "Confirm spin down"}
            </button>
          </div>
        </Modal>
      )}

      {activeWorker && (
        <Modal
          open={killModalMode !== null}
          title={
            killModalMode === "past"
              ? `Remove ${activeWorker.name}?`
              : `Kill ${activeWorker.name}?`
          }
          subtitle={
            killModalMode === "past"
              ? "Are you sure? This permanently deletes the chatroom history."
              : "Stops immediately without waiting for a handoff summary."
          }
          onClose={() => setKillModalMode(null)}
        >
          {activeWorkerDescendants.length > 0 && (
            <div className="kill-cascade-warn" role="alert">
              <strong>Waterfall cascade:</strong> This will also{" "}
              {killModalMode === "past" ? "delete" : "stop"}{" "}
              {activeWorkerDescendants.length} nested{" "}
              {activeWorkerDescendants.length === 1 ? "sub-crewmate" : "sub-crewmates"} (
              {activeWorkerDescendants
                .slice(0, 4)
                .map((d) => d.name)
                .join(", ")}
              {activeWorkerDescendants.length > 4
                ? ` +${activeWorkerDescendants.length - 4} more`
                : ""}
              ).
            </div>
          )}

          {killModalMode === "active" ? (
            <p className="kill-modal-copy">
              <strong>Hard kill</strong> terminates immediately and archives chat history under Past
              crew. <strong>Kill &amp; destroy</strong> terminates and permanently removes the
              crewmate and its chatrooms.
            </p>
          ) : (
            <p className="kill-modal-copy">
              Are you sure you want to permanently remove <strong>{activeWorker.name}</strong> and
              erase its chatroom history? This cannot be undone.
            </p>
          )}

          {lifecycleErr && <div className="m-banner m-banner-err">{lifecycleErr}</div>}

          <div className="kill-modal-actions">
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              disabled={lifecycleBusy !== null}
              onClick={() => setKillModalMode(null)}
            >
              Cancel
            </button>
            {killModalMode === "active" && (
              <button
                type="button"
                className="btn-pill btn-pill-subtle"
                data-action="confirm-hard-kill"
                disabled={lifecycleBusy !== null}
                onClick={() => void handleConfirmHardKill()}
              >
                {lifecycleBusy === "kill" ? "Stopping..." : "Hard kill"}
              </button>
            )}
            <button
              type="button"
              className="btn-pill btn-pill-danger"
              data-action="confirm-destroy-crewmate"
              disabled={lifecycleBusy !== null}
              onClick={() => void handleConfirmDestroy()}
            >
              {lifecycleBusy === "destroy"
                ? "Removing..."
                : killModalMode === "past"
                  ? "Remove permanently"
                  : "Kill & destroy"}
            </button>
          </div>
        </Modal>
      )}
    </main>
  );
});
