import {
  memo,
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import { AvatarPortrait, PanelRightIcon } from "./Avatars";
import { WindowedRows } from "./WindowedRows";
import { fileExtTag } from "./WorkspaceFilePane";
import "../styles/crew-tree.css";
import {
  SPECIALIST_ROLES,
  WORKER_ROLE_LABELS,
  WORKER_ROLE_SHORT_LABELS,
  findModelSpec,
  providerLabel,
  resolveRunHealth,
  type AgentRunStatus,
  type LiveModelInfo,
  type Mission,
  type PlanUsageSummary,
  type SharedFileMeta,
  type Worker,
  type WorkerRole,
} from "../api/types";
import {
  classifyWorkerActivity,
  formatIdleDuration,
  isRunStateBusy,
  useActivityClockSecs,
  useInactiveThresholdMins,
} from "../utils/workerActivity";
import {
  useBusyCrewRunStates,
  useCaptainRunState,
  useRunHealthTick,
  useWorkerRunState,
} from "../lib/runStateStore";
import { RIGHT_RAIL_LANE } from "../lib/paintLanes";
import { roomKeyOf } from "../lib/chatReader";
import { useStableCallback } from "../lib/stableCallback";
import {
  isListedWorkspaceFolder,
  workspaceFolderChain,
  type WorkspaceFolderReveal,
} from "../lib/workspaceOpen";

interface Props {
  readonly mission: Mission | null;
  readonly activeWorker: Worker | null;
  readonly allWorkers: readonly Worker[];
  /**
   * False while `allWorkers` may still lack finished crewmates, because only a read of the whole
   * fleet that leaves most of them out has arrived for this Captain. The count is not shown until then.
   */
  readonly pastCrewLoaded?: boolean;
  readonly sharedFiles: readonly SharedFileMeta[];
  readonly sharedFolders?: readonly string[];
  readonly sharedFilesTruncated?: boolean;
  readonly workspaceLazy?: boolean;
  readonly liveModels: readonly LiveModelInfo[];
  readonly planUsage: readonly PlanUsageSummary[];
  readonly onSelectCaptainRoom: () => void;
  readonly onSelectWorker: (workerId: string) => void;
  readonly onOpenSpawnWorker: (parentWorkerId: string | null) => void;
  readonly onOpenNewFile: (folder?: string) => void;
  readonly onCreateFolder?: (path: string) => Promise<void>;
  readonly onLoadWorkspaceDir?: (
    dirPath: string,
  ) => Promise<{ readonly files: readonly SharedFileMeta[]; readonly folders: readonly string[] }>;
  readonly onSearchWorkspace?: (
    query: string,
  ) => Promise<{
    readonly files: readonly SharedFileMeta[];
    readonly folders: readonly string[];
    readonly truncated: boolean;
  }>;
  readonly onOpenFile: (path: string) => void;
  readonly onDownloadFile?: ((path: string) => Promise<void> | void) | undefined;
  readonly onRefreshWorkspace?: () => void;
  /** Told whether the shared files are on screen now, each time that changes. */
  readonly onWorkspaceShown?: ((shown: boolean) => void) | undefined;
  /** A folder to show in the Workspace list: its tab opens, the folders above it open, and its row is scrolled to and marked. */
  readonly revealFolder?: WorkspaceFolderReveal | null;
  /** Called once the request above has been taken, so it is not carried out again when the panel is next opened. */
  readonly onFolderRevealed?: (() => void) | undefined;
  readonly onCollapseRightRail?: (() => void) | undefined;
  readonly resizingRightRail?: boolean;
  readonly onResizeRightRailDown?: ((e: ReactPointerEvent<HTMLDivElement>) => void) | undefined;
  readonly onResetRightRailWidth?: (() => void) | undefined;
}

interface WorkspaceTreeNode {
  readonly path: string;
  readonly name: string;
  readonly folders: WorkspaceTreeNode[];
  readonly files: SharedFileMeta[];
}

// why: a part of the panel that is out of sight gets one of these, so that opening a Captain costs nothing for what nobody sees
const NO_TREE: WorkspaceTreeNode = Object.freeze({ path: "", name: "", folders: [], files: [] });
const NO_ENTRIES: readonly TreeEntry[] = Object.freeze([]);

function buildWorkspaceTree(
  files: readonly SharedFileMeta[],
  explicitFolders: readonly string[],
): WorkspaceTreeNode {
  const root: WorkspaceTreeNode = { path: "", name: "", folders: [], files: [] };
  const folderMap = new Map<string, WorkspaceTreeNode>();
  folderMap.set("", root);

  const ensureFolder = (folderPath: string): WorkspaceTreeNode => {
    const clean = folderPath.replace(/^\/+|\/+$/g, "");
    if (!clean) {
      return root;
    }
    const existing = folderMap.get(clean);
    if (existing) {
      return existing;
    }
    const parts = clean.split("/");
    let curPath = "";
    let parent = root;
    for (const part of parts) {
      curPath = curPath ? `${curPath}/${part}` : part;
      let node = folderMap.get(curPath);
      if (!node) {
        node = { path: curPath, name: part, folders: [], files: [] };
        folderMap.set(curPath, node);
        parent.folders.push(node);
      }
      parent = node;
    }
    return parent;
  };

  for (const dir of explicitFolders) {
    ensureFolder(dir);
  }
  for (const file of files) {
    const slashIdx = file.path.lastIndexOf("/");
    const parentPath = slashIdx >= 0 ? file.path.slice(0, slashIdx) : "";
    ensureFolder(parentPath).files.push(file);
  }

  const sortNode = (n: WorkspaceTreeNode) => {
    n.folders.sort((a, b) => a.name.localeCompare(b.name));
    n.files.sort((a, b) => a.path.localeCompare(b.path));
    for (const child of n.folders) {
      sortNode(child);
    }
  };
  sortNode(root);
  return root;
}

function countTreeFiles(node: WorkspaceTreeNode): number {
  let total = node.files.length;
  for (const child of node.folders) {
    total += countTreeFiles(child);
  }
  return total;
}

const MAX_TREE_GUIDE_DEPTH = 5;
/** How long a folder shown on request keeps its mark. */
const REVEAL_MARK_MS = 2600;

interface TreeEntry {
  readonly worker: Worker;
  readonly indent: number;
  readonly visualIndent: number;
  readonly ancestorHasNext: readonly boolean[];
  readonly isLastSibling: boolean;
  readonly hasChildren: boolean;
  readonly descendantCount: number;
  readonly lineageLabel: string;
}

interface TreeHighlights {
  readonly rootStubActive: boolean;
  readonly activeStubRows: ReadonlySet<number>;
  readonly activeArmRows: ReadonlySet<number>;
  readonly activeSpineLanes: ReadonlyMap<number, ReadonlySet<number>>;
}

function resolveCrewLiveBadge(
  state: Worker["state"],
  run: AgentRunStatus | null | undefined,
): { readonly kind: "thinking" | "stalled" | "queued" | "error" | null; readonly label: string } {
  const phase = run?.phase ?? "idle";
  if (
    phase === "starting" ||
    phase === "thinking" ||
    phase === "tool" ||
    phase === "waiting_bg" ||
    phase === "streaming" ||
    phase === "retrying"
  ) {
    const health = resolveRunHealth(run, Date.now());
    if (health?.isStalled) {
      return { kind: "stalled", label: health.shortLabel };
    }
    const label =
      phase === "tool"
        ? "Tool"
        : phase === "streaming"
          ? "Writing"
          : "Thinking";
    return { kind: "thinking", label };
  }
  if (phase === "queued" || state === "queued") {
    return {
      kind: "queued",
      label: run?.detail?.toLowerCase().includes("low ram") ? "RAM wait" : "Queued",
    };
  }
  if (phase === "error") {
    return { kind: "error", label: "Error" };
  }
  return { kind: null, label: "" };
}

function statusDotClass(state: Worker["state"]): string {
  switch (state) {
    case "running":
    case "queued":
      return "w-dot w-dot-live";
    case "ready_for_review":
    case "merged":
      return "w-dot w-dot-done";
    case "needs_human":
      return "w-dot w-dot-warn";
    case "aborted":
    case "failed":
      return "w-dot w-dot-off";
  }
}

function formatBytes(n: number): string {
  if (n < 1024) {
    return `${n} B`;
  }
  return `${(n / 1024).toFixed(1)} KB`;
}

function compareWorkersStable(a: Worker, b: Worker): number {
  if (a.created_at !== b.created_at) {
    return a.created_at - b.created_at;
  }
  const byName = a.name.localeCompare(b.name);
  if (byName !== 0) {
    return byName;
  }
  return a.id.localeCompare(b.id);
}

function flattenWorkerTree(
  workers: readonly Worker[],
  collapsedIds: Readonly<Record<string, boolean>>,
  captainName: string,
  allWorkersById: ReadonlyMap<string, Worker>,
): TreeEntry[] {
  const sorted = [...workers].sort(compareWorkersStable);
  const workerIdsInSet = new Set(sorted.map((w) => w.id));
  const byParent = new Map<string | null, Worker[]>();
  for (const w of sorted) {
    const key =
      w.parent_worker_id && workerIdsInSet.has(w.parent_worker_id)
        ? w.parent_worker_id
        : null;
    const list = byParent.get(key) ?? [];
    list.push(w);
    byParent.set(key, list);
  }

  const descendantCounts = new Map<string, number>();
  function countDesc(id: string, seen: Set<string>): number {
    if (seen.has(id)) {
      return 0;
    }
    seen.add(id);
    const kids = byParent.get(id) ?? [];
    let total = 0;
    for (const k of kids) {
      total += 1 + countDesc(k.id, seen);
    }
    descendantCounts.set(id, total);
    return total;
  }
  for (const w of sorted) {
    if (!descendantCounts.has(w.id)) {
      countDesc(w.id, new Set<string>());
    }
  }

  function buildLineageLabel(w: Worker): string {
    const chain: string[] = [w.name];
    let curParent = w.parent_worker_id;
    const guard = new Set<string>([w.id]);
    while (curParent && !guard.has(curParent)) {
      guard.add(curParent);
      const p = allWorkersById.get(curParent);
      if (!p) {
        break;
      }
      chain.push(p.name);
      curParent = p.parent_worker_id;
    }
    chain.push(captainName);
    return chain.reverse().join(" > ");
  }

  const out: TreeEntry[] = [];
  const visited = new Set<string>();
  function visit(
    parentId: string | null,
    indent: number,
    ancestorHasNext: readonly boolean[],
  ) {
    const kids = byParent.get(parentId) ?? [];
    for (let i = 0; i < kids.length; i += 1) {
      const child = kids[i]!;
      if (visited.has(child.id)) {
        continue;
      }
      visited.add(child.id);
      const isLastSibling = i === kids.length - 1;
      const childKids = byParent.get(child.id) ?? [];
      const hasChildren = childKids.length > 0;
      const visualIndent = Math.min(indent, MAX_TREE_GUIDE_DEPTH - 1);
      const clampedAncestors = ancestorHasNext.slice(0, visualIndent);
      out.push({
        worker: child,
        indent,
        visualIndent,
        ancestorHasNext: clampedAncestors,
        isLastSibling,
        hasChildren,
        descendantCount: descendantCounts.get(child.id) ?? 0,
        lineageLabel: buildLineageLabel(child),
      });
      if (hasChildren && !collapsedIds[child.id]) {
        const nextAncestors =
          indent < MAX_TREE_GUIDE_DEPTH - 1
            ? [...ancestorHasNext, !isLastSibling]
            : ancestorHasNext;
        visit(child.id, indent + 1, nextAncestors);
      }
    }
  }
  visit(null, 0, []);
  return out;
}

function computeTreeHighlights(
  entries: readonly TreeEntry[],
  activeWorkerId: string | null,
): TreeHighlights {
  const activeStubRows = new Set<number>();
  const activeArmRows = new Set<number>();
  const activeSpineLanes = new Map<number, Set<number>>();
  if (!activeWorkerId) {
    return {
      rootStubActive: false,
      activeStubRows,
      activeArmRows,
      activeSpineLanes,
    };
  }
  const indexById = new Map<string, number>();
  for (let i = 0; i < entries.length; i += 1) {
    indexById.set(entries[i]!.worker.id, i);
  }
  let curIdx: number | undefined = indexById.get(activeWorkerId);
  if (curIdx === undefined) {
    return {
      rootStubActive: false,
      activeStubRows,
      activeArmRows,
      activeSpineLanes,
    };
  }
  let rootStubActive = false;
  const guard = new Set<number>();
  while (curIdx !== undefined && !guard.has(curIdx)) {
    guard.add(curIdx);
    const cur: TreeEntry | undefined = entries[curIdx];
    if (!cur) {
      break;
    }
    activeArmRows.add(curIdx);
    const parentId: string | null = cur.worker.parent_worker_id;
    const parentIdx: number | undefined = parentId ? indexById.get(parentId) : undefined;
    const startRow = parentIdx === undefined ? 0 : parentIdx + 1;
    if (parentIdx === undefined) {
      rootStubActive = true;
    } else {
      activeStubRows.add(parentIdx);
    }
    const lane = cur.visualIndent;
    for (let r = startRow; r < curIdx; r += 1) {
      let set = activeSpineLanes.get(r);
      if (!set) {
        set = new Set<number>();
        activeSpineLanes.set(r, set);
      }
      set.add(lane);
    }
    curIdx = parentIdx;
  }
  return {
    rootStubActive,
    activeStubRows,
    activeArmRows,
    activeSpineLanes,
  };
}

function computeDirectNeighbors(
  activeWorker: Worker | null,
  allWorkers: readonly Worker[],
): { readonly captainReachable: boolean; readonly workerIds: Set<string> } {
  const workerIds = new Set<string>();
  if (!activeWorker) {
    for (const w of allWorkers) {
      if (w.parent_worker_id === null) {
        workerIds.add(w.id);
      }
    }
    return { captainReachable: false, workerIds };
  }
  const captainReachable = activeWorker.parent_worker_id === null;
  for (const w of allWorkers) {
    if (w.id === activeWorker.id) {
      continue;
    }
    const isParent = activeWorker.parent_worker_id === w.id;
    const isChild = w.parent_worker_id === activeWorker.id;
    const isSibling = w.parent_worker_id === activeWorker.parent_worker_id;
    if (isParent || isChild || isSibling) {
      workerIds.add(w.id);
    }
  }
  return { captainReachable, workerIds };
}

function isTerminalWorkerState(state: Worker["state"]): boolean {
  return state === "aborted" || state === "failed" || state === "merged";
}

function terminalStateLabel(state: Worker["state"]): string {
  switch (state) {
    case "aborted":
      return "Spun down";
    case "failed":
      return "Failed";
    case "merged":
      return "Merged";
    default:
      return state;
  }
}

const EMPTY_SHARED_FOLDERS: readonly string[] = [];
const EMPTY_RECORD: Readonly<Record<string, never>> = Object.freeze({});

/** The Captain's badge at the root of the crew tree. It alone draws when the Captain's status changes. */
export const CrewCaptainBadge = memo(function CrewCaptainBadge({
  missionId,
}: {
  readonly missionId: string;
}) {
  const captainRunState = useCaptainRunState(missionId, RIGHT_RAIL_LANE);
  const working =
    captainRunState !== null &&
    (captainRunState.phase === "starting" ||
      captainRunState.phase === "thinking" ||
      captainRunState.phase === "tool" ||
      captainRunState.phase === "waiting_bg" ||
      captainRunState.phase === "streaming" ||
      captainRunState.phase === "retrying");
  // why: a stalled Captain sends no reports, so the badge looks at the clock itself while the Captain works
  useRunHealthTick(working, RIGHT_RAIL_LANE);
  if (!working) {
    return <span className="tiny-tag tiny-tag-accent">Captain</span>;
  }
  const capHealth = resolveRunHealth(captainRunState, Date.now());
  const detail = captainRunState.detail || "Working";
  if (capHealth?.isStalled) {
    return (
      <span
        className="crew-live-pill crew-live-stalled"
        title={`${capHealth.label} · ${detail}`}
      >
        <span>{capHealth.shortLabel}</span>
      </span>
    );
  }
  return (
    <span
      className="crew-live-pill crew-live-thinking"
      title={capHealth ? `${capHealth.label} · ${detail}` : detail}
    >
      <span className="live-wave-bars" aria-hidden="true">
        <span />
        <span />
        <span />
      </span>
      <span>Thinking</span>
    </span>
  );
});

function sameFlags(a: readonly boolean[], b: readonly boolean[]): boolean {
  if (a.length !== b.length) {
    return false;
  }
  for (let i = 0; i < a.length; i += 1) {
    if (a[i] !== b[i]) {
      return false;
    }
  }
  return true;
}

function sameTreeEntry(a: TreeEntry, b: TreeEntry): boolean {
  return (
    a === b ||
    (a.worker === b.worker &&
      a.indent === b.indent &&
      a.visualIndent === b.visualIndent &&
      a.isLastSibling === b.isLastSibling &&
      a.hasChildren === b.hasChildren &&
      a.descendantCount === b.descendantCount &&
      a.lineageLabel === b.lineageLabel &&
      sameFlags(a.ancestorHasNext, b.ancestorHasNext))
  );
}

function TreeGuides({
  entry,
  armActive,
  spineMask,
}: {
  readonly entry: TreeEntry;
  readonly armActive: boolean;
  /** Bit `n` is set when guide lane `n` of this row is part of the path to the open crewmate. */
  readonly spineMask: number;
}) {
  const laneActive = (lane: number) => (spineMask & (1 << lane)) !== 0;
  return (
    <div className="crew-tree-guides" aria-hidden="true">
      {entry.ancestorHasNext.map((hasNext, laneIdx) => {
        const spineActive = hasNext && laneActive(laneIdx);
        return (
          <span
            key={laneIdx}
            className={`crew-guide-lane ${hasNext ? "crew-guide-trunk" : ""} ${spineActive ? "crew-guide-spine-active" : ""}`}
          />
        );
      })}
      <span
        className={`crew-guide-lane ${entry.isLastSibling ? "crew-guide-branch-last" : "crew-guide-branch-mid"} ${armActive ? "crew-guide-arm-active" : ""} ${laneActive(entry.visualIndent) ? "crew-guide-spine-active" : ""}`}
      />
    </div>
  );
}

/** The height of a working crewmate's row, which has three lines. */
const LIVE_ROW_PX = 72;
/** The height of an inactive or finished crewmate's row, which has two. */
const QUIET_ROW_PX = 56;

const crewRowId = (entry: TreeEntry) => entry.worker.id;

function spineMaskFor(highlights: TreeHighlights, rowIdx: number): number {
  const lanes = highlights.activeSpineLanes.get(rowIdx);
  if (!lanes) {
    return 0;
  }
  let mask = 0;
  for (const lane of lanes) {
    mask |= 1 << lane;
  }
  return mask;
}

interface CrewLiveRowProps {
  readonly entry: TreeEntry;
  readonly armActive: boolean;
  readonly stubActive: boolean;
  readonly spineMask: number;
  readonly selected: boolean;
  readonly neighbor: boolean;
  readonly collapsed: boolean;
  readonly planConnected: boolean;
  readonly liveModels: readonly LiveModelInfo[];
  readonly onSelectWorker: (workerId: string) => void;
  readonly onOpenSpawnWorker: (parentWorkerId: string | null) => void;
  readonly onToggleBranch: (workerId: string) => void;
}

function sameCrewLiveRowProps(a: CrewLiveRowProps, b: CrewLiveRowProps): boolean {
  return (
    sameTreeEntry(a.entry, b.entry) &&
    a.armActive === b.armActive &&
    a.stubActive === b.stubActive &&
    a.spineMask === b.spineMask &&
    a.selected === b.selected &&
    a.neighbor === b.neighbor &&
    a.collapsed === b.collapsed &&
    a.planConnected === b.planConnected &&
    a.liveModels === b.liveModels &&
    a.onSelectWorker === b.onSelectWorker &&
    a.onOpenSpawnWorker === b.onOpenSpawnWorker &&
    a.onToggleBranch === b.onToggleBranch
  );
}

/**
 * One active crewmate in the crew tree. It reads its own crewmate's live status, so a status report
 * for one crewmate draws that crewmate's row and no other row, and not the rail around them.
 */
export const CrewLiveRow = memo(function CrewLiveRow({
  entry,
  armActive,
  stubActive,
  spineMask,
  selected,
  neighbor,
  collapsed,
  planConnected,
  liveModels,
  onSelectWorker,
  onOpenSpawnWorker,
  onToggleBranch,
}: CrewLiveRowProps) {
  const { worker: w, indent, hasChildren, descendantCount, lineageLabel } = entry;
  const wRun = useWorkerRunState(w.id);
  // why: a stalled crewmate sends no reports, so its row looks at the clock itself while the crewmate is busy
  useRunHealthTick(isRunStateBusy(wRun), RIGHT_RAIL_LANE);
  const showDownStub = hasChildren && !collapsed;
  const depthBand =
    indent >= 3
      ? "crew-tree-item-depth-4"
      : indent === 2
        ? "crew-tree-item-depth-3"
        : indent === 1
          ? "crew-tree-item-depth-2"
          : "";
  const liveBadge = resolveCrewLiveBadge(w.state, wRun);
  return (
    <div
      className="crew-tree-row"
      data-crew-depth={w.depth}
      data-row-id={w.id}
      data-warm-room={roomKeyOf({ missionId: w.mission_id, workerId: w.id })}
    >
      <TreeGuides entry={entry} armActive={armActive} spineMask={spineMask} />
      <div
        className={`crew-tree-item ${depthBand} ${selected ? "crew-tree-item-active" : ""} ${neighbor ? "crew-tree-item-neighbor" : ""} ${liveBadge.kind === "thinking" ? "crew-tree-item-thinking" : liveBadge.kind === "queued" ? "crew-tree-item-queued" : ""} ${showDownStub ? "crew-tree-item-has-children" : ""} ${stubActive ? "crew-tree-item-active-stub" : ""}`}
        title={lineageLabel}
      >
        <button type="button" className="crew-node-btn" onClick={() => onSelectWorker(w.id)}>
          <AvatarPortrait avatarId={w.avatar} name={w.name} size={24} />
          <div className="crew-node-info">
            <div className="crew-node-top">
              <span className="crew-node-name">{w.name}</span>
              {w.role && w.role !== "general" && (
                <span className={`role-tag role-${w.role}`}>
                  {WORKER_ROLE_LABELS[w.role]}
                </span>
              )}
              {w.depth >= 2 && (
                <span
                  className="crew-depth-chip mono"
                  title={`Hierarchy depth ${w.depth}: ${lineageLabel}`}
                >
                  L{w.depth}
                </span>
              )}
              {liveBadge.kind ? (
                <span
                  className={`crew-live-pill crew-live-${liveBadge.kind}`}
                  title={wRun?.detail || liveBadge.label}
                >
                  {liveBadge.kind === "thinking" && (
                    <span className="live-wave-bars" aria-hidden="true">
                      <span />
                      <span />
                      <span />
                    </span>
                  )}
                  <span>{liveBadge.label}</span>
                </span>
              ) : (
                <span className={statusDotClass(w.state)} title={w.state} />
              )}
            </div>
            <div className="crew-node-sub">{w.title}</div>
            <div className="crew-node-meta">
              {planConnected ? (
                <>
                  <span>{providerLabel(w.provider)}</span>
                  <span className="dot-sep">·</span>
                  <span>{findModelSpec(w.provider, w.model, liveModels).label}</span>
                </>
              ) : (
                <span>No plan connected</span>
              )}
            </div>
          </div>
        </button>
        {hasChildren && (
          <button
            type="button"
            className="crew-tree-collapse-btn"
            aria-expanded={!collapsed}
            aria-label={`${collapsed ? "Expand" : "Collapse"} ${w.name}'s sub-crew (${descendantCount})`}
            title={
              collapsed
                ? `Expand ${descendantCount} sub-crewmate${descendantCount === 1 ? "" : "s"}`
                : `Collapse ${w.name}'s sub-crew`
            }
            onClick={(e) => {
              e.stopPropagation();
              onToggleBranch(w.id);
            }}
          >
            <span aria-hidden="true">{collapsed ? "▸" : "▾"}</span>
            {collapsed && (
              <span className="crew-tree-collapse-count mono">{descendantCount}</span>
            )}
          </button>
        )}
        <button
          type="button"
          className="crew-spawn-btn"
          onClick={() => onOpenSpawnWorker(w.id)}
          aria-label={`Spawn sub-crewmate under ${w.name}`}
          title={`Spawn sub-crewmate under ${w.name}`}
        >
          +
        </button>
      </div>
    </div>
  );
}, sameCrewLiveRowProps);

export const CrewRail = memo(function CrewRail({
  mission,
  activeWorker,
  allWorkers,
  pastCrewLoaded = true,
  sharedFiles,
  sharedFolders = EMPTY_SHARED_FOLDERS,
  sharedFilesTruncated = false,
  workspaceLazy = false,
  liveModels,
  planUsage,
  onSelectCaptainRoom,
  onSelectWorker,
  onOpenSpawnWorker,
  onOpenNewFile,
  onCreateFolder,
  onLoadWorkspaceDir,
  onSearchWorkspace,
  onOpenFile,
  onDownloadFile,
  onRefreshWorkspace,
  onWorkspaceShown,
  revealFolder = null,
  onFolderRevealed,
  onCollapseRightRail,
  resizingRightRail = false,
  onResizeRightRailDown,
  onResetRightRailWidth,
}: Props) {
  const [tab, setTab] = useState<"workers" | "workspace">("workers");
  const [roleFilter, setRoleFilter] = useState<"all" | Exclude<WorkerRole, "general">>("all");
  const [inactiveOpen, setInactiveOpen] = useState(false);
  const [pastOpen, setPastOpen] = useState(false);
  const inactiveThresholdMins = useInactiveThresholdMins();
  const activityNowSecs = useActivityClockSecs();
  // why: which section a crewmate belongs in asks only whether it is busy, so the rail listens for that and not for every status report
  const busyCrewRunStates = useBusyCrewRunStates();
  const [collapsedCrewNodes, setCollapsedCrewNodes] =
    useState<Readonly<Record<string, boolean>>>(EMPTY_RECORD);
  const [collapsedFolders, setCollapsedFolders] =
    useState<Readonly<Record<string, boolean>>>(EMPTY_RECORD);
  const [folderLimits, setFolderLimits] = useState<Readonly<Record<string, number>>>(EMPTY_RECORD);
  const [workspaceFilter, setWorkspaceFilter] = useState("");
  const [lazyEntriesByDir, setLazyEntriesByDir] = useState<
    Readonly<
      Record<string, { readonly files: readonly SharedFileMeta[]; readonly folders: readonly string[] }>
    >
  >(EMPTY_RECORD);
  const [loadingDirs, setLoadingDirs] = useState<Readonly<Record<string, boolean>>>(EMPTY_RECORD);
  const [remoteSearch, setRemoteSearch] = useState<{
    readonly query: string;
    readonly files: readonly SharedFileMeta[];
    readonly folders: readonly string[];
    readonly truncated: boolean;
  } | null>(null);
  const [searchingRemote, setSearchingRemote] = useState(false);
  const [newFolderOpen, setNewFolderOpen] = useState(false);
  const [newFolderPath, setNewFolderPath] = useState("");
  const [creatingFolder, setCreatingFolder] = useState(false);
  const [folderErr, setFolderErr] = useState<string | null>(null);
  /** The folder a click elsewhere asked to see; `seq` tells one request for it from the next. */
  const [shownFolder, setShownFolder] = useState<{
    readonly path: string;
    readonly seq: number;
  } | null>(null);
  const railRef = useRef<HTMLElement | null>(null);
  const revealSeqRef = useRef(0);
  const scrolledToSeqRef = useRef(0);
  const missionIdRef = useRef(mission?.id);
  missionIdRef.current = mission?.id;

  const [drawnFor, setDrawnFor] = useState(mission?.id);
  // why: set while drawing and not in an effect, so another Captain's rail is on the page once, and never with this one's folders and filters
  if (drawnFor !== mission?.id) {
    setDrawnFor(mission?.id);
    setRoleFilter("all");
    setCollapsedCrewNodes(EMPTY_RECORD);
    setCollapsedFolders(EMPTY_RECORD);
    setFolderLimits(EMPTY_RECORD);
    setWorkspaceFilter("");
    setLazyEntriesByDir(EMPTY_RECORD);
    setLoadingDirs(EMPTY_RECORD);
    setRemoteSearch(null);
    setSearchingRemote(false);
    setShownFolder(null);
  }

  const workspaceShown = tab === "workspace" && mission !== null;
  useEffect(() => {
    if (!workspaceShown) {
      return;
    }
    onWorkspaceShown?.(true);
    return () => onWorkspaceShown?.(false);
  }, [workspaceShown, onWorkspaceShown]);

  /** Reads one folder's own entries, once. */
  const loadWorkspaceDir = useStableCallback((dir: string) => {
    if (!onLoadWorkspaceDir || lazyEntriesByDir[dir] || loadingDirs[dir]) {
      return;
    }
    const askedFor = mission?.id;
    setLoadingDirs((prev) => ({ ...prev, [dir]: true }));
    void onLoadWorkspaceDir(dir)
      .then((res) => {
        // why: an answer that arrives after a switch of Captain lists another workspace's folder
        if (missionIdRef.current === askedFor) {
          setLazyEntriesByDir((prev) => ({ ...prev, [dir]: res }));
        }
      })
      .catch(() => undefined)
      .finally(() => {
        setLoadingDirs((prev) => {
          const next = { ...prev };
          delete next[dir];
          return next;
        });
      });
  });

  useEffect(() => {
    if (!revealFolder || revealFolder.missionId !== mission?.id) {
      return;
    }
    onFolderRevealed?.();
    setTab("workspace");
    const chain = workspaceFolderChain(revealFolder.path);
    const target = chain[chain.length - 1];
    if (target === undefined) {
      return;
    }
    setWorkspaceFilter("");
    setCollapsedFolders((prev) => {
      const next = { ...prev };
      for (const dir of chain) {
        next[dir] = false;
      }
      return next;
    });
    revealSeqRef.current += 1;
    setShownFolder({ path: target, seq: revealSeqRef.current });
    // why: a large workspace is read a folder at a time, so each folder on the way has to be read to show the next; a small one is listed whole, and only a folder that listing leaves out needs reading
    const unread = workspaceLazy
      ? chain
      : isListedWorkspaceFolder(target, sharedFiles, sharedFolders)
        ? []
        : [target];
    for (const dir of unread) {
      loadWorkspaceDir(dir);
    }
  }, [revealFolder, mission?.id]);

  const normalizedFilter = workspaceFilter.trim().toLowerCase();

  useEffect(() => {
    if (!workspaceLazy || !onSearchWorkspace || normalizedFilter.length === 0) {
      if (remoteSearch !== null) {
        setRemoteSearch(null);
      }
      if (searchingRemote) {
        setSearchingRemote(false);
      }
      return;
    }
    let cancelled = false;
    setSearchingRemote(true);
    const timer = window.setTimeout(() => {
      void onSearchWorkspace(normalizedFilter)
        .then((res) => {
          if (!cancelled) {
            setRemoteSearch({
              query: normalizedFilter,
              files: res.files,
              folders: res.folders,
              truncated: res.truncated,
            });
          }
        })
        .catch(() => undefined)
        .finally(() => {
          if (!cancelled) {
            setSearchingRemote(false);
          }
        });
    }, 240);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [workspaceLazy, onSearchWorkspace, normalizedFilter]);

  // why: once the whole listing names a folder, that listing is the one kept current; the folder's own read, kept, would bring the folder back after it is deleted
  useEffect(() => {
    if (workspaceLazy) {
      return;
    }
    const superseded = Object.keys(lazyEntriesByDir).filter((dir) => sharedFolders.includes(dir));
    if (superseded.length === 0) {
      return;
    }
    setLazyEntriesByDir((prev) => {
      const next = { ...prev };
      for (const dir of superseded) {
        delete next[dir];
      }
      return next;
    });
  }, [workspaceLazy, sharedFolders, lazyEntriesByDir]);

  /** The folders read one at a time whose entries the list has to add to what it was given. */
  const folderReads = useMemo(() => {
    const entries = Object.entries(lazyEntriesByDir);
    if (workspaceLazy || entries.length === 0) {
      return entries;
    }
    // why: a small workspace is listed whole and that listing stays current, so only a folder it leaves out, such as `dist`, is added from its own read
    const listed = new Set(sharedFolders);
    return entries.filter(([dir]) => !listed.has(dir));
  }, [workspaceLazy, sharedFolders, lazyEntriesByDir]);

  const combinedLazyFiles = useMemo(() => {
    if (folderReads.length === 0) {
      return sharedFiles;
    }
    const byPath = new Map<string, SharedFileMeta>();
    for (const f of sharedFiles) {
      byPath.set(f.path, f);
    }
    for (const [, entry] of folderReads) {
      for (const f of entry.files) {
        byPath.set(f.path, f);
      }
    }
    return Array.from(byPath.values());
  }, [sharedFiles, folderReads]);

  const combinedLazyFolders = useMemo(() => {
    if (folderReads.length === 0) {
      return sharedFolders;
    }
    const set = new Set<string>(sharedFolders);
    for (const [dir, entry] of folderReads) {
      // why: a folder that was read exists, even when it holds nothing and no listing names it
      set.add(dir);
      for (const d of entry.folders) {
        set.add(d);
      }
    }
    return Array.from(set);
  }, [sharedFolders, folderReads]);

  const filteredSharedFiles = useMemo(() => {
    if (!normalizedFilter) {
      return combinedLazyFiles;
    }
    if (workspaceLazy && remoteSearch && remoteSearch.query === normalizedFilter) {
      return remoteSearch.files;
    }
    return combinedLazyFiles.filter((f) => f.path.toLowerCase().includes(normalizedFilter));
  }, [combinedLazyFiles, normalizedFilter, workspaceLazy, remoteSearch]);
  const filteredSharedFolders = useMemo(() => {
    if (!normalizedFilter) {
      return combinedLazyFolders;
    }
    if (workspaceLazy && remoteSearch && remoteSearch.query === normalizedFilter) {
      return remoteSearch.folders;
    }
    return combinedLazyFolders.filter((dir) => dir.toLowerCase().includes(normalizedFilter));
  }, [combinedLazyFolders, normalizedFilter, workspaceLazy, remoteSearch]);
  const defaultFoldersCollapsed =
    (workspaceLazy || combinedLazyFiles.length > 60) && normalizedFilter.length === 0;
  const workspaceTree = useMemo(
    () => (tab === "workspace" ? buildWorkspaceTree(filteredSharedFiles, filteredSharedFolders) : NO_TREE),
    [tab, filteredSharedFiles, filteredSharedFolders],
  );
  const connectedPlanSet = useMemo(
    () => new Set(planUsage.filter((p) => p.account_count > 0).map((p) => p.plan)),
    [planUsage],
  );
  const allWorkersById = useMemo(() => {
    const m = new Map<string, Worker>();
    for (const w of allWorkers) {
      m.set(w.id, w);
    }
    return m;
  }, [allWorkers]);
  const hasSpecialistRoles = useMemo(
    () => allWorkers.some((w) => w.role && w.role !== "general"),
    [allWorkers],
  );
  const effectiveRoleFilter = hasSpecialistRoles ? roleFilter : "all";
  const visibleWorkers = useMemo(
    () =>
      effectiveRoleFilter === "all"
        ? allWorkers
        : allWorkers.filter((w) => w.role === effectiveRoleFilter),
    [allWorkers, effectiveRoleFilter],
  );
  const { liveWorkers, inactiveWorkers, pastWorkers } = useMemo(() => {
    const live: Worker[] = [];
    const inactive: Worker[] = [];
    const past: Worker[] = [];
    for (const w of visibleWorkers) {
      const activity = classifyWorkerActivity(
        w,
        busyCrewRunStates[w.id] ?? null,
        activityNowSecs,
        inactiveThresholdMins,
      );
      if (activity === "live") {
        live.push(w);
      } else if (activity === "inactive") {
        inactive.push(w);
      } else {
        past.push(w);
      }
    }
    return { liveWorkers: live, inactiveWorkers: inactive, pastWorkers: past };
  }, [visibleWorkers, busyCrewRunStates, activityNowSecs, inactiveThresholdMins]);
  const captainLabel = mission?.captain_name ?? "Captain";
  const activeTreeEntries = useMemo(
    () => flattenWorkerTree(liveWorkers, collapsedCrewNodes, captainLabel, allWorkersById),
    [liveWorkers, collapsedCrewNodes, captainLabel, allWorkersById],
  );
  const activeHighlights = useMemo(
    () => computeTreeHighlights(activeTreeEntries, activeWorker?.id ?? null),
    [activeTreeEntries, activeWorker?.id],
  );
  const inactiveTreeEntries = useMemo(
    () =>
      inactiveOpen
        ? flattenWorkerTree(inactiveWorkers, EMPTY_RECORD, captainLabel, allWorkersById)
        : NO_ENTRIES,
    [inactiveOpen, inactiveWorkers, captainLabel, allWorkersById],
  );
  const inactiveHighlights = useMemo(
    () => computeTreeHighlights(inactiveTreeEntries, activeWorker?.id ?? null),
    [inactiveTreeEntries, activeWorker?.id],
  );
  const pastTreeEntries = useMemo(
    () =>
      pastOpen
        ? flattenWorkerTree(pastWorkers, EMPTY_RECORD, captainLabel, allWorkersById)
        : NO_ENTRIES,
    [pastOpen, pastWorkers, captainLabel, allWorkersById],
  );
  const pastHighlights = useMemo(
    () => computeTreeHighlights(pastTreeEntries, activeWorker?.id ?? null),
    [pastTreeEntries, activeWorker?.id],
  );
  const neighbors = useMemo(
    () => computeDirectNeighbors(activeWorker, liveWorkers),
    [activeWorker, liveWorkers],
  );

  useEffect(() => {
    if (!activeWorker) {
      return;
    }
    const activity = classifyWorkerActivity(
      activeWorker,
      busyCrewRunStates[activeWorker.id] ?? null,
      activityNowSecs,
      inactiveThresholdMins,
    );
    if (activity === "inactive") {
      setInactiveOpen(true);
    }
  }, [activeWorker?.id]);

  // why: the row is drawn only after the folders above it have been read, so this runs again until it is there
  useEffect(() => {
    if (shownFolder === null || tab !== "workspace") {
      return;
    }
    const rows = railRef.current?.querySelectorAll("[data-workspace-folder]") ?? [];
    const row = Array.from(rows).find(
      (el) => el.getAttribute("data-workspace-folder") === shownFolder.path,
    );
    if (!row) {
      return;
    }
    if (scrolledToSeqRef.current !== shownFolder.seq) {
      scrolledToSeqRef.current = shownFolder.seq;
      row.scrollIntoView({ block: "center" });
    }
    const timer = window.setTimeout(() => setShownFolder(null), REVEAL_MARK_MS);
    return () => window.clearTimeout(timer);
  }, [shownFolder, tab, workspaceTree, collapsedFolders]);

  const toggleCrewBranch = useStableCallback((workerId: string) => {
    setCollapsedCrewNodes((prev) => ({
      ...prev,
      [workerId]: !prev[workerId],
    }));
  });
  const selectWorker = useStableCallback((workerId: string) => onSelectWorker(workerId));
  const openSpawnWorker = useStableCallback((parentWorkerId: string | null) =>
    onOpenSpawnWorker(parentWorkerId),
  );

  function renderTreeGuides(entry: TreeEntry, rowIdx: number, highlights: TreeHighlights) {
    return (
      <TreeGuides
        entry={entry}
        armActive={highlights.activeArmRows.has(rowIdx)}
        spineMask={spineMaskFor(highlights, rowIdx)}
      />
    );
  }

  const resizeHandle = onResizeRightRailDown ? (
    <div
      className={`resize-handle resize-handle-inset-left ${resizingRightRail ? "resize-handle-active" : ""}`}
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize crew and workspace panel"
      data-resize-handle="right-rail"
      title="Drag to resize horizontally (double-click to reset)"
      onPointerDown={onResizeRightRailDown}
      onDoubleClick={onResetRightRailWidth}
    />
  ) : null;

  if (!mission) {
    return (
      <aside className="right-rail" aria-label="Crew and Shared Workspace">
        {resizeHandle}
      </aside>
    );
  }

  const spawnTargetWorker =
    activeWorker && !isTerminalWorkerState(activeWorker.state) ? activeWorker : null;

  return (
    <aside ref={railRef} className="right-rail" aria-label="Crew and Shared Workspace">
      {resizeHandle}
      <div className="rail-tabs" role="tablist">
        <button
          type="button"
          role="tab"
          aria-selected={tab === "workers"}
          className={`rail-tab ${tab === "workers" ? "rail-tab-active" : ""}`}
          onClick={() => setTab("workers")}
        >
          Crew
          <span className="rail-tab-count">{liveWorkers.length}</span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === "workspace"}
          className={`rail-tab ${tab === "workspace" ? "rail-tab-active" : ""}`}
          onClick={() => {
            setTab("workspace");
            onRefreshWorkspace?.();
          }}
        >
          Workspace
          <span className="rail-tab-count">
            {workspaceLazy
              ? `${(sharedFiles.length + sharedFolders.length).toLocaleString()}+`
              : sharedFiles.length.toLocaleString()}
          </span>
        </button>
        {onCollapseRightRail && (
          <button
            type="button"
            className="rail-toggle-btn rail-tabs-collapse-btn"
            data-action="collapse-right-rail"
            onClick={onCollapseRightRail}
            aria-label="Collapse crew and workspace panel"
            title="Collapse Crew & Workspace panel (Ctrl+Shift+B)"
          >
            <PanelRightIcon size={15} />
          </button>
        )}
      </div>

      {tab === "workers" ? (
        <div className="rail-pane">
          <div className="rail-pane-head">
            <span className="rail-pane-label">{mission.captain_name}&apos;s crew</span>
            <button
              type="button"
              className="btn-pill btn-pill-subtle"
              onClick={() => onOpenSpawnWorker(spawnTargetWorker ? spawnTargetWorker.id : null)}
              title={`Spin up a crewmate under ${spawnTargetWorker ? spawnTargetWorker.name : mission.captain_name}`}
            >
              + New
            </button>
          </div>

          {hasSpecialistRoles && (
            <div className="crew-role-filter" role="group" aria-label="Filter crew by specialist role">
              <button
                type="button"
                className={`crew-role-chip ${effectiveRoleFilter === "all" ? "active" : ""}`}
                onClick={() => setRoleFilter("all")}
              >
                All
              </button>
              {SPECIALIST_ROLES.map((r) => (
                <button
                  key={r}
                  type="button"
                  className={`crew-role-chip ${effectiveRoleFilter === r ? "active" : ""}`}
                  onClick={() => setRoleFilter(r)}
                >
                  {WORKER_ROLE_SHORT_LABELS[r]}
                </button>
              ))}
            </div>
          )}

          <div className="rail-scroll">
            <div className="crew-tree-list">
              <div
                className="crew-tree-row crew-tree-row-root"
                data-warm-room={roomKeyOf({ missionId: mission.id, workerId: null })}
              >
                <div
                  className={`crew-tree-item ${!activeWorker ? "crew-tree-item-active" : ""} ${neighbors.captainReachable ? "crew-tree-item-neighbor" : ""} ${activeTreeEntries.length > 0 ? "crew-tree-item-has-children" : ""} ${activeHighlights.rootStubActive ? "crew-tree-item-active-stub" : ""}`}
                >
                  <button
                    type="button"
                    className="crew-node-btn"
                    onClick={onSelectCaptainRoom}
                  >
                    <AvatarPortrait
                      avatarId={mission.captain_avatar}
                      name={mission.captain_name}
                      size={24}
                      isCaptain
                    />
                    <div className="crew-node-info">
                      <div className="crew-node-top">
                        <span className="crew-node-name">{mission.captain_name}</span>
                        <CrewCaptainBadge missionId={mission.id} />
                      </div>
                      <div className="crew-node-sub">
                        {connectedPlanSet.has(mission.captain_provider)
                          ? `${providerLabel(mission.captain_provider)} · ${findModelSpec(mission.captain_provider, mission.captain_model, liveModels).label}`
                          : "No plan connected"}
                      </div>
                    </div>
                  </button>
                  <button
                    type="button"
                    className="crew-spawn-btn"
                    onClick={() => onOpenSpawnWorker(null)}
                    aria-label={`Spawn crewmate under ${mission.captain_name}`}
                    title={`Spawn crewmate under ${mission.captain_name}`}
                  >
                    +
                  </button>
                </div>
              </div>

              {activeTreeEntries.length === 0 ? (
                <div className="rail-empty">
                  No active crewmates. Click <strong>+ New</strong> to add a crewmate.
                </div>
              ) : (
                <WindowedRows
                  rows={activeTreeEntries}
                  idOf={crewRowId}
                  rowHeight={LIVE_ROW_PX}
                  scrollerClass="rail-scroll"
                  drawRow={(entry, rowIdx) => {
                    const w = entry.worker;
                    return (
                      <CrewLiveRow
                        key={w.id}
                        entry={entry}
                        armActive={activeHighlights.activeArmRows.has(rowIdx)}
                        stubActive={activeHighlights.activeStubRows.has(rowIdx)}
                        spineMask={spineMaskFor(activeHighlights, rowIdx)}
                        selected={activeWorker?.id === w.id}
                        neighbor={neighbors.workerIds.has(w.id)}
                        collapsed={Boolean(collapsedCrewNodes[w.id])}
                        planConnected={connectedPlanSet.has(w.provider)}
                        liveModels={liveModels}
                        onSelectWorker={selectWorker}
                        onOpenSpawnWorker={openSpawnWorker}
                        onToggleBranch={toggleCrewBranch}
                      />
                    );
                  }}
                />
              )}
            </div>

            {inactiveWorkers.length > 0 && (
              <div
                key={`inactive:${mission?.id ?? ""}`}
                className="crew-inactive-section"
                data-crew-inactive-section="true"
              >
                <button
                  type="button"
                  className="crew-past-toggle crew-inactive-toggle"
                  data-action="toggle-inactive-crew"
                  aria-expanded={inactiveOpen}
                  onClick={() => setInactiveOpen((v) => !v)}
                >
                  <span className="crew-past-chev" aria-hidden="true">
                    {inactiveOpen ? "▾" : "▸"}
                  </span>
                  <span>Inactive</span>
                  <span className="crew-past-count mono">{inactiveWorkers.length}</span>
                </button>
                {inactiveOpen && (
                  <div className="crew-past-list" data-crew-inactive-list="true">
                    <WindowedRows
                      rows={inactiveTreeEntries}
                      idOf={crewRowId}
                      rowHeight={QUIET_ROW_PX}
                      scrollerClass="rail-scroll"
                      above={activeTreeEntries.length}
                      drawRow={(entry, rowIdx) => {
                        const { worker: w, hasChildren, lineageLabel } = entry;
                        const isSelected = activeWorker?.id === w.id;
                        const stubActive = inactiveHighlights.activeStubRows.has(rowIdx);
                        const idleDur = formatIdleDuration(w.updated_at, activityNowSecs);
                        return (
                          <div
                            key={w.id}
                            className="crew-tree-row"
                            data-crew-activity="inactive"
                            data-row-id={w.id}
                            data-warm-room={roomKeyOf({ missionId: w.mission_id, workerId: w.id })}
                          >
                            {renderTreeGuides(entry, rowIdx, inactiveHighlights)}
                            <div
                              className={`crew-tree-item crew-tree-item-inactive ${isSelected ? "crew-tree-item-active" : ""} ${hasChildren ? "crew-tree-item-has-children" : ""} ${stubActive ? "crew-tree-item-active-stub" : ""}`}
                              title={`${lineageLabel} · Inactive for ${idleDur} · message to wake`}
                            >
                              <button
                                type="button"
                                className="crew-node-btn"
                                onClick={() => onSelectWorker(w.id)}
                              >
                                <AvatarPortrait avatarId={w.avatar} name={w.name} size={22} />
                                <div className="crew-node-info">
                                  <div className="crew-node-top">
                                    <span className="crew-node-name">{w.name}</span>
                                    {w.role && w.role !== "general" && (
                                      <span className={`role-tag role-${w.role}`}>
                                        {WORKER_ROLE_LABELS[w.role]}
                                      </span>
                                    )}
                                    {w.depth >= 2 && (
                                      <span className="crew-depth-chip mono">L{w.depth}</span>
                                    )}
                                    <span
                                      className="crew-inactive-badge"
                                      title={`No activity for ${idleDur} · message to wake`}
                                    >
                                      <span className="w-dot w-dot-off" aria-hidden="true" />
                                      <span>Inactive · {idleDur}</span>
                                    </span>
                                  </div>
                                  <div className="crew-node-sub">{w.title}</div>
                                </div>
                              </button>
                            </div>
                          </div>
                        );
                      }}
                    />
                  </div>
                )}
              </div>
            )}

            {pastWorkers.length > 0 && (
              <div
                key={`past:${mission?.id ?? ""}`}
                className="crew-past-section"
                data-past-crew-loaded={pastCrewLoaded}
              >
                <button
                  type="button"
                  className="crew-past-toggle"
                  data-action="toggle-past-crew"
                  aria-expanded={pastOpen}
                  aria-busy={!pastCrewLoaded}
                  onClick={() => setPastOpen((v) => !v)}
                >
                  <span className="crew-past-chev" aria-hidden="true">
                    {pastOpen ? "▾" : "▸"}
                  </span>
                  <span>Past crew</span>
                  {/* why: until this Captain's whole crew has been read the list may lack finished crewmates, and a count of part of them would be wrong */}
                  <span
                    className="crew-past-count mono"
                    title={pastCrewLoaded ? undefined : "Loading past crew"}
                  >
                    {pastCrewLoaded ? pastWorkers.length : "…"}
                  </span>
                </button>
                {pastOpen && !pastCrewLoaded && (
                  <div className="rail-empty" data-past-crew-loading="true">
                    Loading past crew…
                  </div>
                )}
                {pastOpen && pastCrewLoaded && (
                  <div className="crew-past-list">
                    <WindowedRows
                      rows={pastTreeEntries}
                      idOf={crewRowId}
                      rowHeight={QUIET_ROW_PX}
                      scrollerClass="rail-scroll"
                      above={`${activeTreeEntries.length}:${inactiveOpen ? inactiveTreeEntries.length : 0}`}
                      drawRow={(entry, rowIdx) => {
                        const { worker: w, hasChildren, lineageLabel } = entry;
                        const isSelected = activeWorker?.id === w.id;
                        const stubActive = pastHighlights.activeStubRows.has(rowIdx);
                        return (
                          <div
                            key={w.id}
                            className="crew-tree-row"
                            data-row-id={w.id}
                            data-warm-room={roomKeyOf({ missionId: w.mission_id, workerId: w.id })}
                          >
                            {renderTreeGuides(entry, rowIdx, pastHighlights)}
                            <div
                              className={`crew-tree-item crew-tree-item-past ${isSelected ? "crew-tree-item-active" : ""} ${hasChildren ? "crew-tree-item-has-children" : ""} ${stubActive ? "crew-tree-item-active-stub" : ""}`}
                              title={lineageLabel}
                            >
                              <button
                                type="button"
                                className="crew-node-btn"
                                onClick={() => onSelectWorker(w.id)}
                              >
                                <AvatarPortrait avatarId={w.avatar} name={w.name} size={22} />
                                <div className="crew-node-info">
                                  <div className="crew-node-top">
                                    <span className="crew-node-name">{w.name}</span>
                                    {w.role && w.role !== "general" && (
                                      <span className={`role-tag role-${w.role}`}>
                                        {WORKER_ROLE_LABELS[w.role]}
                                      </span>
                                    )}
                                    {w.depth >= 2 && (
                                      <span className="crew-depth-chip mono">L{w.depth}</span>
                                    )}
                                    <span className="crew-past-badge">
                                      {terminalStateLabel(w.state)}
                                    </span>
                                  </div>
                                  <div className="crew-node-sub">{w.title}</div>
                                </div>
                              </button>
                            </div>
                          </div>
                        );
                      }}
                    />
                  </div>
                )}
              </div>
            )}
          </div>
        </div>
      ) : (
        <div className="rail-pane">
          <div className="rail-pane-head">
            <span className="rail-pane-label">Shared files</span>
            <div className="rail-pane-actions">
              {onRefreshWorkspace && (
                <button
                  type="button"
                  className="btn-pill btn-pill-subtle"
                  onClick={() => {
                    setLazyEntriesByDir({});
                    onRefreshWorkspace();
                  }}
                  aria-label="Refresh shared workspace files"
                  title="Scan shared workspace directory for new files"
                >
                  ↻
                </button>
              )}
              {onCreateFolder && (
                <button
                  type="button"
                  className="btn-pill btn-pill-subtle"
                  data-action="open-new-folder"
                  onClick={() => {
                    setFolderErr(null);
                    setNewFolderOpen((v) => !v);
                  }}
                  title="Create a folder in the shared workspace"
                >
                  + Dir
                </button>
              )}
              <button
                type="button"
                className="btn-pill btn-pill-subtle"
                onClick={() => onOpenNewFile()}
              >
                + File
              </button>
            </div>
          </div>

          {newFolderOpen && onCreateFolder && (
            <form
              className="ws-new-folder-form"
              onSubmit={(e: FormEvent) => {
                e.preventDefault();
                const clean = newFolderPath.trim().replace(/^\/+|\/+$/g, "");
                if (!clean || creatingFolder) {
                  return;
                }
                setFolderErr(null);
                setCreatingFolder(true);
                void onCreateFolder(clean)
                  .then(() => {
                    setNewFolderPath("");
                    setNewFolderOpen(false);
                  })
                  .catch((eObj) => {
                    setFolderErr(eObj instanceof Error ? eObj.message : "Failed creating folder.");
                  })
                  .finally(() => {
                    setCreatingFolder(false);
                  });
              }}
            >
              <input
                className="m-input mono ws-folder-input"
                aria-label="New folder path"
                placeholder="reports or ui/cards"
                value={newFolderPath}
                onChange={(e) => setNewFolderPath(e.target.value)}
                autoFocus
              />
              <button
                type="submit"
                className="btn-pill btn-pill-accent"
                data-action="submit-new-folder"
                disabled={creatingFolder || newFolderPath.trim().length === 0}
              >
                Add
              </button>
            </form>
          )}
          {folderErr && <div className="ws-folder-err">{folderErr}</div>}

          {(workspaceLazy || sharedFiles.length > 15) && (
            <div className="ws-filter-wrap">
              <input
                type="search"
                className="ws-filter-input"
                aria-label="Filter workspace files"
                placeholder={
                  workspaceLazy
                    ? "Search workspace files..."
                    : `Filter ${sharedFiles.length} files...`
                }
                value={workspaceFilter}
                onChange={(e) => setWorkspaceFilter(e.target.value)}
              />
            </div>
          )}

          {searchingRemote && (
            <div className="ws-truncated-note">Searching workspace...</div>
          )}

          {!searchingRemote && workspaceLazy && remoteSearch?.truncated && (
            <div className="ws-truncated-note">
              Showing first {remoteSearch.files.length.toLocaleString()} matches. Refine search to narrow.
            </div>
          )}

          {sharedFilesTruncated && !workspaceLazy && (
            <div className="ws-truncated-note">
              Showing first {sharedFiles.length.toLocaleString()} files (scan cap reached).
            </div>
          )}

          <div className="rail-scroll">
            {combinedLazyFiles.length === 0 && combinedLazyFolders.length === 0 ? (
              <div className="rail-empty">
                Drop shared notes, HTML previews, SVGs, images, or folders here so{" "}
                {mission.captain_name} and nested crewmates can collaborate.
              </div>
            ) : filteredSharedFiles.length === 0 && filteredSharedFolders.length === 0 ? (
              <div className="rail-empty">No files match &ldquo;{workspaceFilter.trim()}&rdquo;.</div>
            ) : (
              (() => {
                const renderFileRow = (f: SharedFileMeta, depth: number) => {
                  const ext = fileExtTag(f.path);
                  const baseName = f.path.includes("/")
                    ? f.path.slice(f.path.lastIndexOf("/") + 1)
                    : f.path;
                  const readCount = f.read_by?.length ?? 0;
                  return (
                    <div
                      key={f.path}
                      className="file-row-wrap"
                      data-workspace-file-row={f.path}
                    >
                      <button
                        type="button"
                        className="file-row"
                        data-workspace-file={f.path}
                        style={depth > 0 ? { paddingLeft: `${depth * 14 + 9}px` } : undefined}
                        onClick={() => onOpenFile(f.path)}
                      >
                        <span className={`file-ext-badge file-ext-${ext.kind} file-ext-mini`}>
                          {ext.label}
                        </span>
                        <div className="file-info">
                          <span className="file-name">{baseName}</span>
                          <span className="file-meta">
                            <span>{f.updated_by}</span>
                            <span>·</span>
                            <span>{formatBytes(f.size_bytes)}</span>
                            {readCount > 0 && (
                              <span
                                className="file-readers-pill"
                                title={`Read by: ${f.read_by?.join(", ")}`}
                              >
                                👁 {readCount}
                              </span>
                            )}
                          </span>
                        </div>
                      </button>
                      {onDownloadFile && (
                        <button
                          type="button"
                          className="file-row-dl-btn"
                          data-action="download-workspace-row"
                          data-download-path={f.path}
                          aria-label={`Download ${baseName}`}
                          title={`Download ${baseName}`}
                          onClick={(e) => {
                            e.stopPropagation();
                            void onDownloadFile(f.path);
                          }}
                        >
                          <svg
                            width="13"
                            height="13"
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
                      )}
                    </div>
                  );
                };

                const renderFolderNode = (node: WorkspaceTreeNode, depth: number) => {
                  const explicit = collapsedFolders[node.path];
                  const isCollapsed =
                    normalizedFilter.length > 0
                      ? false
                      : explicit !== undefined
                        ? explicit
                        : defaultFoldersCollapsed;
                  const dirLoaded = !workspaceLazy || Boolean(lazyEntriesByDir[node.path]);
                  const dirLoading = Boolean(loadingDirs[node.path]);
                  const count = countTreeFiles(node);
                  const handleToggleFolder = () => {
                    const nextCollapsed = !isCollapsed;
                    setCollapsedFolders((prev) => ({
                      ...prev,
                      [node.path]: nextCollapsed,
                    }));
                    if (!nextCollapsed && workspaceLazy) {
                      loadWorkspaceDir(node.path);
                    }
                  };
                  return (
                    <div key={`dir:${node.path}`} className="ws-folder-group">
                      <div
                        className="ws-folder-row"
                        data-workspace-folder={node.path}
                        data-revealed={shownFolder?.path === node.path ? "true" : undefined}
                        style={depth > 0 ? { paddingLeft: `${depth * 14 + 6}px` } : undefined}
                      >
                        <button
                          type="button"
                          className="ws-folder-toggle"
                          aria-expanded={!isCollapsed}
                          onClick={handleToggleFolder}
                        >
                          <span className="ws-folder-caret" aria-hidden="true">
                            {isCollapsed ? "▸" : "▾"}
                          </span>
                          <span className="ws-folder-glyph" aria-hidden="true">
                            ▣
                          </span>
                          <span className="ws-folder-name mono">{node.name}</span>
                          <span className="ws-folder-count mono">
                            {dirLoading ? "..." : dirLoaded || count > 0 ? count : "+"}
                          </span>
                        </button>
                        <button
                          type="button"
                          className="ws-folder-add"
                          aria-label={`New file in ${node.path}`}
                          title={`New file in ${node.path}/`}
                          onClick={() => onOpenNewFile(node.path)}
                        >
                          +
                        </button>
                      </div>
                      {!isCollapsed && (
                        <div className="ws-folder-children">
                          {dirLoading && node.folders.length === 0 && node.files.length === 0 ? (
                            <div
                              className="ws-folder-empty"
                              style={{ paddingLeft: `${(depth + 1) * 14 + 10}px` }}
                            >
                              Loading folder...
                            </div>
                          ) : (
                            <>
                              {node.folders.map((sub) => renderFolderNode(sub, depth + 1))}
                              {(() => {
                                const pageLimit = folderLimits[node.path] ?? 200;
                                const visibleFiles = node.files.slice(0, pageLimit);
                                const remaining = node.files.length - visibleFiles.length;
                                return (
                                  <>
                                    {visibleFiles.map((f) => renderFileRow(f, depth + 1))}
                                    {remaining > 0 && (
                                      <button
                                        type="button"
                                        className="ws-folder-more-btn"
                                        style={{ paddingLeft: `${(depth + 1) * 14 + 10}px` }}
                                        onClick={() =>
                                          setFolderLimits((prev) => ({
                                            ...prev,
                                            [node.path]: pageLimit + 200,
                                          }))
                                        }
                                      >
                                        Show {Math.min(200, remaining).toLocaleString()} more (
                                        {remaining.toLocaleString()} remaining)
                                      </button>
                                    )}
                                  </>
                                );
                              })()}
                              {dirLoaded && node.folders.length === 0 && node.files.length === 0 && (
                                <div
                                  className="ws-folder-empty"
                                  style={{ paddingLeft: `${(depth + 1) * 14 + 10}px` }}
                                >
                                  Empty folder
                                </div>
                              )}
                            </>
                          )}
                        </div>
                      )}
                    </div>
                  );
                };

                const rootLimit = folderLimits["__root__"] ?? 200;
                const visibleRootFiles = workspaceTree.files.slice(0, rootLimit);
                const rootRemaining = workspaceTree.files.length - visibleRootFiles.length;
                return (
                  <>
                    {workspaceTree.folders.map((dir) => renderFolderNode(dir, 0))}
                    {visibleRootFiles.map((f) => renderFileRow(f, 0))}
                    {rootRemaining > 0 && (
                      <button
                        type="button"
                        className="ws-folder-more-btn"
                        onClick={() =>
                          setFolderLimits((prev) => ({
                            ...prev,
                            __root__: rootLimit + 200,
                          }))
                        }
                      >
                        Show {Math.min(200, rootRemaining).toLocaleString()} more (
                        {rootRemaining.toLocaleString()} remaining)
                      </button>
                    )}
                  </>
                );
              })()
            )}
          </div>
        </div>
      )}
    </aside>
  );
});
