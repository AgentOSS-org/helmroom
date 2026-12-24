import {
  memo,
  useEffect,
  useMemo,
  useState,
  type FormEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import { AvatarPortrait, PanelRightIcon } from "./Avatars";
import { fileExtTag } from "./WorkspaceFilePane";
import "../styles/crew-tree.css";
import {
  findModelSpec,
  providerLabel,
  resolveRunHealth,
  type AgentRunStatus,
  type LiveModelInfo,
  type Mission,
  type PlanUsageSummary,
  type SharedFileMeta,
  type Worker,
} from "../api/types";
import {
  classifyWorkerActivity,
  formatIdleDuration,
  useActivityClockSecs,
  useInactiveThresholdMins,
} from "../utils/workerActivity";

interface Props {
  readonly mission: Mission | null;
  readonly activeWorker: Worker | null;
  readonly allWorkers: readonly Worker[];
  readonly captainRunState?: AgentRunStatus | null;
  readonly workerRunStates?: Readonly<Record<string, AgentRunStatus>>;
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

const EMPTY_WORKER_RUN_STATES: Readonly<Record<string, AgentRunStatus>> = {};
const EMPTY_SHARED_FOLDERS: readonly string[] = [];

export const CrewRail = memo(function CrewRail({
  mission,
  activeWorker,
  allWorkers,
  captainRunState = null,
  workerRunStates = EMPTY_WORKER_RUN_STATES,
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
  onCollapseRightRail,
  resizingRightRail = false,
  onResizeRightRailDown,
  onResetRightRailWidth,
}: Props) {
  const [tab, setTab] = useState<"workers" | "workspace">("workers");
  const [inactiveOpen, setInactiveOpen] = useState(false);
  const [pastOpen, setPastOpen] = useState(false);
  const inactiveThresholdMins = useInactiveThresholdMins();
  const activityNowSecs = useActivityClockSecs();
  const [collapsedCrewNodes, setCollapsedCrewNodes] = useState<Readonly<Record<string, boolean>>>(
    {},
  );
  const [collapsedFolders, setCollapsedFolders] = useState<Readonly<Record<string, boolean>>>({});
  const [folderLimits, setFolderLimits] = useState<Readonly<Record<string, number>>>({});
  const [workspaceFilter, setWorkspaceFilter] = useState("");
  const [lazyEntriesByDir, setLazyEntriesByDir] = useState<
    Readonly<
      Record<string, { readonly files: readonly SharedFileMeta[]; readonly folders: readonly string[] }>
    >
  >({});
  const [loadingDirs, setLoadingDirs] = useState<Readonly<Record<string, boolean>>>({});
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

  useEffect(() => {
    setCollapsedCrewNodes({});
    setCollapsedFolders({});
    setFolderLimits({});
    setWorkspaceFilter("");
    setLazyEntriesByDir({});
    setLoadingDirs({});
    setRemoteSearch(null);
    setSearchingRemote(false);
  }, [mission?.id]);

  const normalizedFilter = workspaceFilter.trim().toLowerCase();

  useEffect(() => {
    if (!workspaceLazy || !onSearchWorkspace || normalizedFilter.length === 0) {
      setRemoteSearch(null);
      setSearchingRemote(false);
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

  const combinedLazyFiles = useMemo(() => {
    if (!workspaceLazy) {
      return sharedFiles;
    }
    const byPath = new Map<string, SharedFileMeta>();
    for (const f of sharedFiles) {
      byPath.set(f.path, f);
    }
    for (const entry of Object.values(lazyEntriesByDir)) {
      for (const f of entry.files) {
        byPath.set(f.path, f);
      }
    }
    return Array.from(byPath.values());
  }, [workspaceLazy, sharedFiles, lazyEntriesByDir]);

  const combinedLazyFolders = useMemo(() => {
    if (!workspaceLazy) {
      return sharedFolders;
    }
    const set = new Set<string>(sharedFolders);
    for (const entry of Object.values(lazyEntriesByDir)) {
      for (const d of entry.folders) {
        set.add(d);
      }
    }
    return Array.from(set);
  }, [workspaceLazy, sharedFolders, lazyEntriesByDir]);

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
    () => buildWorkspaceTree(filteredSharedFiles, filteredSharedFolders),
    [filteredSharedFiles, filteredSharedFolders],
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
  const { liveWorkers, inactiveWorkers, pastWorkers } = useMemo(() => {
    const live: Worker[] = [];
    const inactive: Worker[] = [];
    const past: Worker[] = [];
    for (const w of allWorkers) {
      const activity = classifyWorkerActivity(
        w,
        workerRunStates[w.id] ?? null,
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
  }, [allWorkers, workerRunStates, activityNowSecs, inactiveThresholdMins]);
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
    () => flattenWorkerTree(inactiveWorkers, {}, captainLabel, allWorkersById),
    [inactiveWorkers, captainLabel, allWorkersById],
  );
  const inactiveHighlights = useMemo(
    () => computeTreeHighlights(inactiveTreeEntries, activeWorker?.id ?? null),
    [inactiveTreeEntries, activeWorker?.id],
  );
  const pastTreeEntries = useMemo(
    () => flattenWorkerTree(pastWorkers, {}, captainLabel, allWorkersById),
    [pastWorkers, captainLabel, allWorkersById],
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
      workerRunStates[activeWorker.id] ?? null,
      activityNowSecs,
      inactiveThresholdMins,
    );
    if (activity === "inactive") {
      setInactiveOpen(true);
    }
  }, [activeWorker?.id]);

  function toggleCrewBranch(workerId: string) {
    setCollapsedCrewNodes((prev) => ({
      ...prev,
      [workerId]: !prev[workerId],
    }));
  }

  function renderTreeGuides(
    entry: TreeEntry,
    rowIdx: number,
    highlights: TreeHighlights,
  ) {
    const activeSpines = highlights.activeSpineLanes.get(rowIdx);
    const armActive = highlights.activeArmRows.has(rowIdx);
    const ownLaneSpineActive = activeSpines?.has(entry.visualIndent) ?? false;
    return (
      <div className="crew-tree-guides" aria-hidden="true">
        {entry.ancestorHasNext.map((hasNext, laneIdx) => {
          const spineActive = hasNext && (activeSpines?.has(laneIdx) ?? false);
          return (
            <span
              key={laneIdx}
              className={`crew-guide-lane ${hasNext ? "crew-guide-trunk" : ""} ${spineActive ? "crew-guide-spine-active" : ""}`}
            />
          );
        })}
        <span
          className={`crew-guide-lane ${entry.isLastSibling ? "crew-guide-branch-last" : "crew-guide-branch-mid"} ${armActive ? "crew-guide-arm-active" : ""} ${ownLaneSpineActive ? "crew-guide-spine-active" : ""}`}
        />
      </div>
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
    <aside className="right-rail" aria-label="Crew and Shared Workspace">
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

          <div className="rail-scroll">
            <div className="crew-tree-list">
              <div className="crew-tree-row crew-tree-row-root">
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
                        {captainRunState &&
                        (captainRunState.phase === "starting" ||
                          captainRunState.phase === "thinking" ||
                          captainRunState.phase === "tool" ||
                          captainRunState.phase === "waiting_bg" ||
                          captainRunState.phase === "streaming" ||
                          captainRunState.phase === "retrying") ? (
                          (() => {
                            const capHealth = resolveRunHealth(captainRunState, Date.now());
                            if (capHealth?.isStalled) {
                              return (
                                <span
                                  className="crew-live-pill crew-live-stalled"
                                  title={`${capHealth.label} · ${captainRunState.detail}`}
                                >
                                  <span>{capHealth.shortLabel}</span>
                                </span>
                              );
                            }
                            return (
                              <span
                                className="crew-live-pill crew-live-thinking"
                                title={
                                  capHealth
                                    ? `${capHealth.label} · ${captainRunState.detail}`
                                    : captainRunState.detail
                                }
                              >
                                <span className="live-wave-bars" aria-hidden="true">
                                  <span />
                                  <span />
                                  <span />
                                </span>
                                <span>Thinking</span>
                              </span>
                            );
                          })()
                        ) : (
                          <span className="tiny-tag tiny-tag-accent">Captain</span>
                        )}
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
                activeTreeEntries.map((entry, rowIdx) => {
                  const { worker: w, indent, hasChildren, descendantCount, lineageLabel } = entry;
                  const isSelected = activeWorker?.id === w.id;
                  const isNeighbor = neighbors.workerIds.has(w.id);
                  const isCollapsed = Boolean(collapsedCrewNodes[w.id]);
                  const showDownStub = hasChildren && !isCollapsed;
                  const stubActive = activeHighlights.activeStubRows.has(rowIdx);
                  const depthBand =
                    indent >= 3
                      ? "crew-tree-item-depth-4"
                      : indent === 2
                        ? "crew-tree-item-depth-3"
                        : indent === 1
                          ? "crew-tree-item-depth-2"
                          : "";
                  const wRun = workerRunStates[w.id] ?? null;
                  const liveBadge = resolveCrewLiveBadge(w.state, wRun);
                  return (
                    <div
                      key={w.id}
                      className="crew-tree-row"
                      data-crew-depth={w.depth}
                    >
                      {renderTreeGuides(entry, rowIdx, activeHighlights)}
                      <div
                        className={`crew-tree-item ${depthBand} ${isSelected ? "crew-tree-item-active" : ""} ${isNeighbor ? "crew-tree-item-neighbor" : ""} ${liveBadge.kind === "thinking" ? "crew-tree-item-thinking" : liveBadge.kind === "queued" ? "crew-tree-item-queued" : ""} ${showDownStub ? "crew-tree-item-has-children" : ""} ${stubActive ? "crew-tree-item-active-stub" : ""}`}
                        title={lineageLabel}
                      >
                        <button
                          type="button"
                          className="crew-node-btn"
                          onClick={() => onSelectWorker(w.id)}
                        >
                          <AvatarPortrait avatarId={w.avatar} name={w.name} size={24} />
                          <div className="crew-node-info">
                            <div className="crew-node-top">
                              <span className="crew-node-name">{w.name}</span>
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
                              {connectedPlanSet.has(w.provider) ? (
                                <>
                                  <span>{providerLabel(w.provider)}</span>
                                  <span className="dot-sep">·</span>
                                  <span>
                                    {findModelSpec(w.provider, w.model, liveModels).label}
                                  </span>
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
                            aria-expanded={!isCollapsed}
                            aria-label={`${isCollapsed ? "Expand" : "Collapse"} ${w.name}'s sub-crew (${descendantCount})`}
                            title={
                              isCollapsed
                                ? `Expand ${descendantCount} sub-crewmate${descendantCount === 1 ? "" : "s"}`
                                : `Collapse ${w.name}'s sub-crew`
                            }
                            onClick={(e) => {
                              e.stopPropagation();
                              toggleCrewBranch(w.id);
                            }}
                          >
                            <span aria-hidden="true">{isCollapsed ? "▸" : "▾"}</span>
                            {isCollapsed && (
                              <span className="crew-tree-collapse-count mono">
                                {descendantCount}
                              </span>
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
                })
              )}
            </div>

            {inactiveTreeEntries.length > 0 && (
              <div className="crew-inactive-section" data-crew-inactive-section="true">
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
                  <span>
                    Inactive{" "}
                    <span className="crew-inactive-paren mono">({inactiveWorkers.length})</span>
                  </span>
                </button>
                {inactiveOpen && (
                  <div className="crew-past-list" data-crew-inactive-list="true">
                    {inactiveTreeEntries.map((entry, rowIdx) => {
                      const { worker: w, hasChildren, lineageLabel } = entry;
                      const isSelected = activeWorker?.id === w.id;
                      const stubActive = inactiveHighlights.activeStubRows.has(rowIdx);
                      const idleDur = formatIdleDuration(w.updated_at, activityNowSecs);
                      return (
                        <div key={w.id} className="crew-tree-row" data-crew-activity="inactive">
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
                    })}
                  </div>
                )}
              </div>
            )}

            {pastTreeEntries.length > 0 && (
              <div className="crew-past-section">
                <button
                  type="button"
                  className="crew-past-toggle"
                  data-action="toggle-past-crew"
                  aria-expanded={pastOpen}
                  onClick={() => setPastOpen((v) => !v)}
                >
                  <span className="crew-past-chev" aria-hidden="true">
                    {pastOpen ? "▾" : "▸"}
                  </span>
                  <span>Past crew</span>
                  <span className="crew-past-count mono">{pastWorkers.length}</span>
                </button>
                {pastOpen && (
                  <div className="crew-past-list">
                    {pastTreeEntries.map((entry, rowIdx) => {
                      const { worker: w, hasChildren, lineageLabel } = entry;
                      const isSelected = activeWorker?.id === w.id;
                      const stubActive = pastHighlights.activeStubRows.has(rowIdx);
                      return (
                        <div key={w.id} className="crew-tree-row">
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
                    })}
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
            {sharedFiles.length === 0 && sharedFolders.length === 0 ? (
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
                    if (
                      !nextCollapsed &&
                      workspaceLazy &&
                      onLoadWorkspaceDir &&
                      !lazyEntriesByDir[node.path] &&
                      !loadingDirs[node.path]
                    ) {
                      setLoadingDirs((prev) => ({ ...prev, [node.path]: true }));
                      void onLoadWorkspaceDir(node.path)
                        .then((res) => {
                          setLazyEntriesByDir((prev) => ({
                            ...prev,
                            [node.path]: res,
                          }));
                        })
                        .catch(() => undefined)
                        .finally(() => {
                          setLoadingDirs((prev) => {
                            const next = { ...prev };
                            delete next[node.path];
                            return next;
                          });
                        });
                    }
                  };
                  return (
                    <div key={`dir:${node.path}`} className="ws-folder-group">
                      <div
                        className="ws-folder-row"
                        data-workspace-folder={node.path}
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
