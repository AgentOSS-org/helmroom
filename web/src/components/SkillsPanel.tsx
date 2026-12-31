import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ChangeEvent,
  type DragEvent,
  type FormEvent,
} from "react";
import { PanelLeftIcon } from "./Avatars";
import { MarkdownBody } from "./MarkdownBody";
import { Modal } from "./Modal";
import type { CaptainClient } from "../api/client";
import {
  COMPETING_PROPOSALS_NOTE,
  LIVE_DIFF_NOTE,
  STALE_BADGE_LABEL,
  competingPendingCount,
  competingProposalsLabel,
  countProposalsWithStatus,
  describeApproveConflict,
  describeProposalOutcome,
  filterProposals,
  isProposalConflictError,
  isProposalStale,
  proposalReviewAction,
  proposalStaleReason,
  type ProposalFilter,
} from "../lib/skillProposals";
import type {
  DiscoveredLocalSkill,
  Mission,
  Project,
  SkillAttachmentScope,
  SkillFileContent,
  SkillFileMeta,
  SkillProposalFileChange,
  SkillProposalSummary,
  SkillPullRecord,
  SkillSummary,
  Worker,
} from "../api/types";

interface Props {
  readonly client: CaptainClient;
  /** True while live events arrive; proposals are then read when one says so, and not every few seconds. */
  readonly live?: boolean;
  readonly skills: readonly SkillSummary[];
  readonly skillsDir: string;
  readonly skillsRevision: number;
  readonly projects: readonly Project[];
  readonly missions: readonly Mission[];
  readonly selectedMission: Mission | null;
  readonly selectedMissionWorkers: readonly Worker[];
  readonly activeWorker?: Worker | null | undefined;
  readonly workersByMission?: ReadonlyMap<string, readonly Worker[]> | undefined;
  readonly leftRailCollapsed: boolean;
  readonly onExpandLeftRail: () => void;
  readonly onRefreshSkills: () => Promise<void>;
  readonly onClose: () => void;
  readonly mode?: "page" | "modal";
  readonly onExpandToFullPage?: (() => void) | undefined;
}

const SKILL_FILE_MAX_BYTES = 1_048_576;

type LeftTab = "skills" | "proposals";
type SkillScopeFilter = "visible" | "all";

interface VisibilityBadge {
  readonly kind: "global" | "project" | "captain" | "crewmate";
  readonly label: string;
}

interface RowPullSummary {
  readonly count: number;
  readonly title: string;
}

interface DiffLine {
  readonly kind: "context" | "add" | "remove";
  readonly text: string;
}

interface ProposalFileDiff {
  readonly change: SkillProposalFileChange;
  readonly isModified: boolean;
  readonly existingContent: string | null;
  readonly lines: readonly DiffLine[];
  readonly added: number;
  readonly removed: number;
}

const PROPOSAL_EXPAND_ALL_LIMIT = 4;

function formatBytes(bytes: number): string {
  if (bytes >= 1_048_576) {
    return `${(bytes / 1_048_576).toFixed(1)} MB`;
  }
  if (bytes >= 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  return `${bytes} B`;
}

function formatProposalTimestamp(unixSecs: number): string {
  if (!unixSecs || unixSecs <= 0) {
    return "";
  }
  const diffSecs = Math.max(0, Math.floor(Date.now() / 1000) - unixSecs);
  if (diffSecs < 60) {
    return "just now";
  }
  if (diffSecs < 3600) {
    return `${Math.floor(diffSecs / 60)}m ago`;
  }
  if (diffSecs < 86_400) {
    return `${Math.floor(diffSecs / 3600)}h ago`;
  }
  return new Date(unixSecs * 1000).toLocaleDateString();
}

function slugifyInput(raw: string): string {
  return raw
    .toLowerCase()
    .replace(/[^a-z0-9-]+/g, "-")
    .replace(/-{2,}/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 63)
    .replace(/-+$/g, "");
}

function sanitizeDroppedFileName(name: string): string {
  const leaf = name.split(/[/\\]/).pop() ?? "";
  const cleaned = leaf
    .trim()
    .replace(/[^a-zA-Z0-9._-]+/g, "-")
    .replace(/-{2,}/g, "-")
    .replace(/^\.+/, "")
    .slice(0, 120);
  if (!cleaned || cleaned === "." || cleaned === "..") {
    return "uploaded-file.txt";
  }
  return cleaned;
}

function isMarkdownPath(path: string): boolean {
  const lower = path.toLowerCase();
  return lower.endsWith(".md") || lower.endsWith(".mdx") || lower.endsWith(".markdown");
}

function isShellScriptPath(path: string): boolean {
  return path.toLowerCase().endsWith(".sh");
}

function isAttachedTo(
  skill: SkillSummary,
  scope: SkillAttachmentScope,
  targetId = "",
): boolean {
  if (scope === "global") {
    return skill.default_global || skill.attachments.some((a) => a.scope === "global");
  }
  return skill.attachments.some((a) => a.scope === scope && a.target_id === targetId);
}

function getVisibilityBadges(
  skill: SkillSummary,
  viewingMission: Mission | null,
  viewingWorker: Worker | null,
  projectsById: ReadonlyMap<string, Project>,
): readonly VisibilityBadge[] {
  if (!viewingMission) {
    return [];
  }
  const badges: VisibilityBadge[] = [];
  if (isAttachedTo(skill, "global")) {
    badges.push({ kind: "global", label: "Global" });
  }
  if (
    viewingMission.project_id !== null &&
    isAttachedTo(skill, "project", viewingMission.project_id)
  ) {
    const proj = projectsById.get(viewingMission.project_id);
    badges.push({
      kind: "project",
      label: `Project: ${proj ? proj.name : viewingMission.project_id}`,
    });
  }
  if (isAttachedTo(skill, "mission", viewingMission.id)) {
    badges.push({ kind: "captain", label: "Captain" });
  }
  if (viewingWorker !== null && isAttachedTo(skill, "worker", viewingWorker.id)) {
    badges.push({ kind: "crewmate", label: "Crewmate" });
  }
  return badges;
}

function computeRowPullSummary(
  skill: SkillSummary,
  scopeFilter: SkillScopeFilter,
  viewingMission: Mission | null,
  viewingWorker: Worker | null,
): RowPullSummary {
  const pulls = skill.pulls ?? [];
  if (scopeFilter === "visible" && viewingMission) {
    if (viewingWorker) {
      const rec = pulls.find(
        (p) => p.mission_id === viewingMission.id && p.worker_id === viewingWorker.id,
      );
      const count = rec?.pull_count ?? 0;
      const title =
        count > 0
          ? `Pulled ${count} ${count === 1 ? "time" : "times"} by ${viewingWorker.name}`
          : `Not pulled by ${viewingWorker.name} yet`;
      return { count, title };
    }
    let captainCount = 0;
    let crewCount = 0;
    for (const p of pulls) {
      if (p.mission_id !== viewingMission.id) {
        continue;
      }
      if (p.worker_id === null) {
        captainCount += p.pull_count;
      } else {
        crewCount += p.pull_count;
      }
    }
    const total = captainCount + crewCount;
    let title: string;
    if (total === 0) {
      title = `Not pulled by Captain ${viewingMission.captain_name} or crew yet`;
    } else if (captainCount > 0 && crewCount > 0) {
      title = `Captain ${viewingMission.captain_name}: ${captainCount} · Crewmates: ${crewCount}`;
    } else if (captainCount > 0) {
      title = `Pulled ${captainCount} ${captainCount === 1 ? "time" : "times"} by Captain ${viewingMission.captain_name}`;
    } else {
      title = `Pulled ${crewCount} ${crewCount === 1 ? "time" : "times"} by crewmates under ${viewingMission.captain_name}`;
    }
    return { count: total, title };
  }
  const total = skill.pull_count ?? 0;
  const title =
    total > 0
      ? `Pulled ${total} ${total === 1 ? "time" : "times"} across all agents`
      : "Not pulled by any agent yet";
  return { count: total, title };
}

function encodePerspective(missionId: string, workerId: string | null): string {
  return workerId ? `worker:${missionId}:${workerId}` : `mission:${missionId}`;
}

function computeLineDiff(beforeText: string, afterText: string): readonly DiffLine[] {
  const a = beforeText.length === 0 ? [] : beforeText.replace(/\r\n/g, "\n").split("\n");
  const b = afterText.length === 0 ? [] : afterText.replace(/\r\n/g, "\n").split("\n");
  if (a.length * b.length > 200_000) {
    return [
      ...a.map((text): DiffLine => ({ kind: "remove", text })),
      ...b.map((text): DiffLine => ({ kind: "add", text })),
    ];
  }

  const m = a.length;
  const n = b.length;
  const dp: Uint32Array[] = Array.from({ length: m + 1 }, () => new Uint32Array(n + 1));
  for (let i = m - 1; i >= 0; i -= 1) {
    const row = dp[i];
    const nextRow = dp[i + 1];
    if (!row || !nextRow) {
      continue;
    }
    for (let j = n - 1; j >= 0; j -= 1) {
      if (a[i] === b[j]) {
        row[j] = (nextRow[j + 1] ?? 0) + 1;
      } else {
        const down = nextRow[j] ?? 0;
        const right = row[j + 1] ?? 0;
        row[j] = down >= right ? down : right;
      }
    }
  }

  const out: DiffLine[] = [];
  let i = 0;
  let j = 0;
  while (i < m && j < n) {
    if (a[i] === b[j]) {
      out.push({ kind: "context", text: a[i] ?? "" });
      i += 1;
      j += 1;
    } else if ((dp[i + 1]?.[j] ?? 0) >= (dp[i]?.[j + 1] ?? 0)) {
      out.push({ kind: "remove", text: a[i] ?? "" });
      i += 1;
    } else {
      out.push({ kind: "add", text: b[j] ?? "" });
      j += 1;
    }
  }
  while (i < m) {
    out.push({ kind: "remove", text: a[i] ?? "" });
    i += 1;
  }
  while (j < n) {
    out.push({ kind: "add", text: b[j] ?? "" });
    j += 1;
  }
  return out;
}

function describeProposalFile(
  proposal: SkillProposalSummary,
  change: SkillProposalFileChange,
  existingContent: string | null,
): ProposalFileDiff {
  const isModified =
    !change.delete && proposal.kind === "update_skill" && existingContent !== null;
  const newText = change.content ?? "";
  const lines = isModified
    ? computeLineDiff(existingContent, newText)
    : change.delete && existingContent !== null
      ? existingContent
          .replace(/\r\n/g, "\n")
          .split("\n")
          .map((text): DiffLine => ({ kind: "remove", text }))
      : newText
          .replace(/\r\n/g, "\n")
          .split("\n")
          .map((text): DiffLine => ({ kind: "add", text }));
  return {
    change,
    isModified,
    existingContent,
    lines,
    added: lines.filter((l) => l.kind === "add").length,
    removed: lines.filter((l) => l.kind === "remove").length,
  };
}

function defaultExpandedPaths(files: readonly SkillProposalFileChange[]): ReadonlySet<string> {
  if (files.length <= PROPOSAL_EXPAND_ALL_LIMIT) {
    return new Set(files.map((f) => f.path));
  }
  const primary = files.find((f) => f.path === "SKILL.md") ?? files[0];
  return new Set(primary ? [primary.path] : []);
}

export function SkillsPanel({
  client,
  live = false,
  skills,
  skillsDir,
  skillsRevision,
  projects,
  missions,
  selectedMission,
  selectedMissionWorkers,
  activeWorker = null,
  workersByMission,
  leftRailCollapsed,
  onExpandLeftRail,
  onRefreshSkills,
  onClose,
  mode = "page",
  onExpandToFullPage,
}: Props) {
  const isModal = mode === "modal";
  const modalShellRef = useRef<HTMLDivElement | null>(null);
  const [activeTab, setActiveTab] = useState<LeftTab>("skills");
  const [scopeFilter, setScopeFilter] = useState<SkillScopeFilter>(() =>
    selectedMission || missions.length > 0 ? "visible" : "all",
  );
  const [pulledOnly, setPulledOnly] = useState(false);
  const [customPerspectiveKey, setCustomPerspectiveKey] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const [selectedSkillId, setSelectedSkillId] = useState<string | null>(
    skills[0]?.id ?? null,
  );
  const [files, setFiles] = useState<readonly SkillFileMeta[]>([]);
  const [selectedFilePath, setSelectedFilePath] = useState<string | null>(null);
  const [loadedFile, setLoadedFile] = useState<SkillFileContent | null>(null);
  const [editorContent, setEditorContent] = useState("");
  const [editorExec, setEditorExec] = useState(false);
  const [mdMode, setMdMode] = useState<"edit" | "preview">("preview");
  const [loadingFile, setLoadingFile] = useState(false);
  const [savingFile, setSavingFile] = useState(false);
  const [mutatingScopeKey, setMutatingScopeKey] = useState<string | null>(null);
  const [attachmentsOpen, setAttachmentsOpen] = useState(false);
  const [copiedPath, setCopiedPath] = useState(false);
  const [bannerErr, setBannerErr] = useState<string | null>(null);
  const [bannerOk, setBannerOk] = useState<string | null>(null);
  const [uploadingFiles, setUploadingFiles] = useState(false);
  const [dragActive, setDragActive] = useState(false);
  const dragDepthRef = useRef(0);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const [proposals, setProposals] = useState<readonly SkillProposalSummary[]>([]);
  const [loadingProposals, setLoadingProposals] = useState(false);
  const [proposalFilter, setProposalFilter] = useState<ProposalFilter>("pending");
  const [selectedProposalId, setSelectedProposalId] = useState<string | null>(null);
  const [proposalBase, setProposalBase] = useState<{
    readonly proposalId: string;
    readonly files: Readonly<Record<string, string | null>>;
  } | null>(null);
  const [expandedByProposal, setExpandedByProposal] = useState<
    Readonly<Record<string, ReadonlySet<string>>>
  >({});
  const [proposalFileViewMode, setProposalFileViewMode] = useState<
    Readonly<Record<string, "diff" | "full">>
  >({});
  const [reviewNote, setReviewNote] = useState("");
  const [reviewingProposal, setReviewingProposal] = useState(false);
  const [overwriteConfirmId, setOverwriteConfirmId] = useState<string | null>(null);
  const [refusedApprovalId, setRefusedApprovalId] = useState<string | null>(null);
  const [proposalBannerErr, setProposalBannerErr] = useState<string | null>(null);
  const [proposalBannerOk, setProposalBannerOk] = useState<{
    readonly text: string;
    readonly skillId?: string;
  } | null>(null);

  const [newSkillOpen, setNewSkillOpen] = useState(false);
  const [newName, setNewName] = useState("");
  const [customizeSlug, setCustomizeSlug] = useState(false);
  const [customSlug, setCustomSlug] = useState("");
  const [newDesc, setNewDesc] = useState("");
  const [newGlobal, setNewGlobal] = useState(false);
  const [newSkillMd, setNewSkillMd] = useState("");
  const [creatingSkill, setCreatingSkill] = useState(false);
  const [createErr, setCreateErr] = useState<string | null>(null);

  const [importOpen, setImportOpen] = useState(false);
  const [discovered, setDiscovered] = useState<readonly DiscoveredLocalSkill[]>([]);
  const [loadingDiscover, setLoadingDiscover] = useState(false);
  const [importPath, setImportPath] = useState("");
  const [importSlug, setImportSlug] = useState("");
  const [importGlobal, setImportGlobal] = useState(false);
  const [importingKey, setImportingKey] = useState<string | null>(null);
  const [importErr, setImportErr] = useState<string | null>(null);

  const [newFileOpen, setNewFileOpen] = useState(false);
  const [newFilePath, setNewFilePath] = useState("");
  const [newFileExec, setNewFileExec] = useState(false);
  const [newFileContent, setNewFileContent] = useState("");
  const [creatingFile, setCreatingFile] = useState(false);
  const [newFileErr, setNewFileErr] = useState<string | null>(null);

  const [deleteSkillConfirm, setDeleteSkillConfirm] = useState(false);
  const [deletingSkill, setDeletingSkill] = useState(false);
  const [deleteFileConfirm, setDeleteFileConfirm] = useState<string | null>(null);
  const [deletingFile, setDeletingFile] = useState(false);

  const pendingProposalsCount = useMemo(
    () => countProposalsWithStatus(proposals, "pending"),
    [proposals],
  );
  const supersededProposalsCount = useMemo(
    () => countProposalsWithStatus(proposals, "superseded"),
    [proposals],
  );

  const filteredProposals = useMemo(
    () => filterProposals(proposals, proposalFilter),
    [proposals, proposalFilter],
  );

  const loadProposals = useCallback(async (): Promise<readonly SkillProposalSummary[] | null> => {
    setLoadingProposals(true);
    try {
      const res = await client.listSkillProposals();
      setProposals(res.proposals);
      return res.proposals;
    } catch (eObj) {
      setProposalBannerErr(
        eObj instanceof Error ? eObj.message : "Failed loading skill proposals.",
      );
      return null;
    } finally {
      setLoadingProposals(false);
    }
  }, [client]);

  useEffect(() => {
    void loadProposals();
  }, [loadProposals, skillsRevision]);

  useEffect(() => {
    const onFocus = () => {
      void loadProposals();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [loadProposals]);

  useEffect(() => {
    if (live) {
      return;
    }
    // why: with no live events nothing else says that a proposal has come in
    const timer = window.setInterval(() => {
      void loadProposals();
    }, 15_000);
    return () => window.clearInterval(timer);
  }, [live, loadProposals]);

  useEffect(() => {
    if (
      selectedProposalId &&
      filteredProposals.some((p) => p.id === selectedProposalId)
    ) {
      return;
    }
    setSelectedProposalId(filteredProposals[0]?.id ?? null);
  }, [filteredProposals, selectedProposalId]);

  const selectedProposal = useMemo(
    () => proposals.find((p) => p.id === selectedProposalId) ?? null,
    [proposals, selectedProposalId],
  );

  useEffect(() => {
    if (!selectedProposal || selectedProposal.kind !== "update_skill") {
      return;
    }
    const proposalId = selectedProposal.id;
    const targetKey = selectedProposal.target_skill_id ?? selectedProposal.slug;
    let cancelled = false;
    void Promise.all(
      selectedProposal.files.map(async (fc) => {
        try {
          const existing = await client.readSkillFile(targetKey, fc.path);
          return [fc.path, existing.is_binary ? null : existing.content] as const;
        } catch {
          return [fc.path, null] as const;
        }
      }),
    ).then((entries) => {
      if (cancelled) {
        return;
      }
      const next: Record<string, string | null> = {};
      for (const [path, content] of entries) {
        next[path] = content;
      }
      setProposalBase({ proposalId, files: next });
    });
    return () => {
      cancelled = true;
    };
  }, [client, selectedProposal]);

  // why: keyed by proposal id so the 15s proposal poll refreshes diffs without flashing a loading state or resetting what is expanded
  const baseFiles =
    proposalBase && proposalBase.proposalId === selectedProposal?.id ? proposalBase.files : null;
  const loadingProposalDiff = selectedProposal?.kind === "update_skill" && baseFiles === null;
  const proposalDiffs = useMemo(
    () =>
      selectedProposal
        ? selectedProposal.files.map((change) =>
            describeProposalFile(selectedProposal, change, baseFiles?.[change.path] ?? null),
          )
        : [],
    [selectedProposal, baseFiles],
  );
  // why: the overwrite confirmation names only the files that exist now, since those are what a forced approval replaces
  const overwrittenPaths = useMemo(
    () => proposalDiffs.filter((d) => d.existingContent !== null).map((d) => d.change.path),
    [proposalDiffs],
  );
  const expandedPaths = useMemo(
    () =>
      selectedProposal
        ? (expandedByProposal[selectedProposal.id] ?? defaultExpandedPaths(selectedProposal.files))
        : new Set<string>(),
    [selectedProposal, expandedByProposal],
  );

  function setExpandedPaths(proposalId: string, paths: ReadonlySet<string>) {
    setExpandedByProposal((prev) => ({ ...prev, [proposalId]: paths }));
  }

  function toggleProposalFile(proposalId: string, path: string) {
    const next = new Set(expandedPaths);
    if (!next.delete(path)) {
      next.add(path);
    }
    setExpandedPaths(proposalId, next);
  }

  const projectsById = useMemo(() => new Map(projects.map((p) => [p.id, p])), [projects]);

  const missionsById = useMemo(() => new Map(missions.map((m) => [m.id, m])), [missions]);

  const getWorkersForMission = useCallback(
    (missionId: string): readonly Worker[] => {
      const fromMap = workersByMission?.get(missionId);
      if (fromMap && fromMap.length > 0) {
        return fromMap;
      }
      if (selectedMission && selectedMission.id === missionId) {
        return selectedMissionWorkers;
      }
      return fromMap ?? [];
    },
    [workersByMission, selectedMission, selectedMissionWorkers],
  );

  const allWorkersById = useMemo(() => {
    const map = new Map<string, Worker>();
    if (workersByMission) {
      for (const list of workersByMission.values()) {
        for (const w of list) {
          map.set(w.id, w);
        }
      }
    }
    for (const w of selectedMissionWorkers) {
      map.set(w.id, w);
    }
    if (activeWorker) {
      map.set(activeWorker.id, activeWorker);
    }
    return map;
  }, [workersByMission, selectedMissionWorkers, activeWorker]);

  useEffect(() => {
    setCustomPerspectiveKey(null);
  }, [selectedMission?.id, activeWorker?.id]);

  const defaultPerspectiveKey = useMemo(() => {
    if (selectedMission) {
      if (activeWorker && activeWorker.mission_id === selectedMission.id) {
        return encodePerspective(selectedMission.id, activeWorker.id);
      }
      return encodePerspective(selectedMission.id, null);
    }
    if (missions[0]) {
      return encodePerspective(missions[0].id, null);
    }
    return "";
  }, [selectedMission, activeWorker, missions]);

  const effectivePerspectiveKey = customPerspectiveKey ?? defaultPerspectiveKey;

  const { viewingMission, viewingWorker } = useMemo<{
    readonly viewingMission: Mission | null;
    readonly viewingWorker: Worker | null;
  }>(() => {
    if (!effectivePerspectiveKey) {
      return { viewingMission: null, viewingWorker: null };
    }
    if (effectivePerspectiveKey.startsWith("worker:")) {
      const parts = effectivePerspectiveKey.split(":");
      const mid = parts[1] ?? "";
      const wid = parts[2] ?? "";
      const m = missionsById.get(mid) ?? null;
      const w = allWorkersById.get(wid) ?? null;
      if (m && w) {
        return { viewingMission: m, viewingWorker: w };
      }
      if (m) {
        return { viewingMission: m, viewingWorker: null };
      }
    } else if (effectivePerspectiveKey.startsWith("mission:")) {
      const mid = effectivePerspectiveKey.slice("mission:".length);
      const m = missionsById.get(mid) ?? null;
      if (m) {
        return { viewingMission: m, viewingWorker: null };
      }
    }
    const fallbackMission = selectedMission ?? missions[0] ?? null;
    return { viewingMission: fallbackMission, viewingWorker: null };
  }, [effectivePerspectiveKey, missionsById, allWorkersById, selectedMission, missions]);

  const viewingLabel = useMemo(() => {
    if (viewingWorker && viewingMission) {
      return `${viewingWorker.name} (${viewingMission.captain_name})`;
    }
    if (viewingMission) {
      return `Captain ${viewingMission.captain_name}`;
    }
    return "No Captain";
  }, [viewingMission, viewingWorker]);

  const effectiveScopeFilter: SkillScopeFilter =
    viewingMission === null ? "all" : scopeFilter;

  const visibleSkills = useMemo(() => {
    if (!viewingMission) {
      return skills;
    }
    return skills.filter(
      (s) => getVisibilityBadges(s, viewingMission, viewingWorker, projectsById).length > 0,
    );
  }, [skills, viewingMission, viewingWorker, projectsById]);

  const filteredSkills = useMemo(() => {
    const base = effectiveScopeFilter === "visible" ? visibleSkills : skills;
    const q = search.trim().toLowerCase();
    return base.filter((s) => {
      if (pulledOnly) {
        const pullInfo = computeRowPullSummary(
          s,
          effectiveScopeFilter,
          viewingMission,
          viewingWorker,
        );
        if (pullInfo.count === 0) {
          return false;
        }
      }
      if (!q) {
        return true;
      }
      return `${s.slug} ${s.name} ${s.description}`.toLowerCase().includes(q);
    });
  }, [
    effectiveScopeFilter,
    visibleSkills,
    skills,
    search,
    pulledOnly,
    viewingMission,
    viewingWorker,
  ]);

  useEffect(() => {
    if (selectedSkillId && filteredSkills.some((s) => s.id === selectedSkillId)) {
      return;
    }
    if (filteredSkills.length > 0) {
      setSelectedSkillId(filteredSkills[0]?.id ?? null);
      return;
    }
    if (selectedSkillId && skills.some((s) => s.id === selectedSkillId)) {
      return;
    }
    setSelectedSkillId(skills[0]?.id ?? null);
  }, [filteredSkills, skills, selectedSkillId]);

  const selectedSkill = useMemo(
    () => skills.find((s) => s.id === selectedSkillId) ?? null,
    [skills, selectedSkillId],
  );

  const derivedCreateSlug = useMemo(() => slugifyInput(newName), [newName]);

  const isDirty = useMemo(() => {
    if (!loadedFile || loadedFile.is_binary) {
      return false;
    }
    return editorContent !== loadedFile.content || editorExec !== loadedFile.executable;
  }, [loadedFile, editorContent, editorExec]);

  const loadSkillDetail = useCallback(
    async (skillId: string, preferredFile?: string | null) => {
      try {
        const detail = await client.getSkill(skillId);
        setFiles(detail.files);
        setSelectedFilePath((prev) => {
          const wanted = preferredFile ?? prev;
          if (wanted && detail.files.some((f) => f.path === wanted)) {
            return wanted;
          }
          const skillMd = detail.files.find((f) => f.path === "SKILL.md");
          return skillMd?.path ?? detail.files[0]?.path ?? null;
        });
      } catch (eObj) {
        setBannerErr(eObj instanceof Error ? eObj.message : "Failed loading skill files.");
      }
    },
    [client],
  );

  useEffect(() => {
    if (!selectedSkillId) {
      setFiles([]);
      setSelectedFilePath(null);
      setLoadedFile(null);
      setEditorContent("");
      return;
    }
    void loadSkillDetail(selectedSkillId);
  }, [selectedSkillId, skillsRevision, loadSkillDetail]);

  const loadFileContent = useCallback(
    async (skillId: string, relPath: string) => {
      setLoadingFile(true);
      setBannerErr(null);
      try {
        const file = await client.readSkillFile(skillId, relPath);
        setLoadedFile(file);
        setEditorContent(file.content);
        setEditorExec(file.executable);
        setMdMode(isMarkdownPath(relPath) ? "preview" : "edit");
      } catch (eObj) {
        setLoadedFile(null);
        setEditorContent("");
        setBannerErr(eObj instanceof Error ? eObj.message : `Failed reading ${relPath}.`);
      } finally {
        setLoadingFile(false);
      }
    },
    [client],
  );

  useEffect(() => {
    if (!selectedSkillId || !selectedFilePath) {
      setLoadedFile(null);
      setEditorContent("");
      return;
    }
    void loadFileContent(selectedSkillId, selectedFilePath);
  }, [selectedSkillId, selectedFilePath, loadFileContent]);

  const handleSaveCurrentFile = useCallback(async () => {
    if (!selectedSkill || !selectedFilePath || savingFile || loadedFile?.is_binary) {
      return;
    }
    setSavingFile(true);
    setBannerErr(null);
    setBannerOk(null);
    try {
      const saved = await client.writeSkillFile(selectedSkill.id, selectedFilePath, {
        content: editorContent,
        executable: editorExec,
      });
      setLoadedFile(saved);
      setEditorContent(saved.content);
      setEditorExec(saved.executable);
      setBannerOk(`Saved ${saved.path}`);
      window.setTimeout(() => setBannerOk(null), 2400);
      await Promise.all([onRefreshSkills(), loadSkillDetail(selectedSkill.id, saved.path)]);
    } catch (eObj) {
      setBannerErr(eObj instanceof Error ? eObj.message : "Failed saving file.");
    } finally {
      setSavingFile(false);
    }
  }, [
    selectedSkill,
    selectedFilePath,
    savingFile,
    loadedFile,
    client,
    editorContent,
    editorExec,
    onRefreshSkills,
    loadSkillDetail,
  ]);

  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") {
        if (activeTab === "skills" && isDirty) {
          e.preventDefault();
          void handleSaveCurrentFile();
        }
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [activeTab, isDirty, handleSaveCurrentFile]);

  const hasNestedModal =
    newSkillOpen || importOpen || newFileOpen || deleteSkillConfirm || deleteFileConfirm !== null;

  // why: a stray Escape or backdrop click must not throw away editor text; the close button stays an explicit way out
  const dismissModal = useCallback(() => {
    if (isDirty) {
      setActiveTab("skills");
      setBannerErr("Unsaved changes. Save the file, or use × to close without saving.");
      return;
    }
    onClose();
  }, [isDirty, onClose]);

  useEffect(() => {
    if (!isModal || hasNestedModal) {
      return;
    }
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        dismissModal();
      }
    }
    // why: capture runs before a nested Modal's own Escape handler, while this closure still sees that modal as open
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [isModal, hasNestedModal, dismissModal]);

  useEffect(() => {
    if (!isModal) {
      return;
    }
    // why: leaving focus on the chat behind the dialog would send Enter and Ctrl+V into the room
    const previous = document.activeElement;
    modalShellRef.current?.focus();
    return () => {
      if (previous instanceof HTMLElement && previous.isConnected) {
        previous.focus();
      }
    };
  }, [isModal]);

  const handleUploadFileList = useCallback(
    async (fileList: FileList | readonly File[]) => {
      if (!selectedSkill || uploadingFiles) {
        return;
      }
      const picked = Array.from(fileList);
      if (picked.length === 0) {
        return;
      }
      setUploadingFiles(true);
      setBannerErr(null);
      setBannerOk(null);
      const uploadedPaths: string[] = [];
      const execPaths: string[] = [];
      const errors: string[] = [];
      const decoder = new TextDecoder("utf-8", { fatal: true });

      try {
        for (const file of picked) {
          const relPath = sanitizeDroppedFileName(file.name);
          if (file.size > SKILL_FILE_MAX_BYTES) {
            errors.push(`${file.name} exceeds 1 MiB limit`);
            continue;
          }
          let text: string;
          try {
            const buf = await file.arrayBuffer();
            const bytes = new Uint8Array(buf);
            if (bytes.includes(0)) {
              errors.push(`${file.name} appears to be a binary file (UTF-8 text only)`);
              continue;
            }
            text = decoder.decode(bytes);
          } catch {
            errors.push(`${file.name} is not valid UTF-8 text`);
            continue;
          }

          const executable = isShellScriptPath(relPath);
          try {
            await client.writeSkillFile(selectedSkill.id, relPath, {
              content: text,
              executable,
            });
            uploadedPaths.push(relPath);
            if (executable) {
              execPaths.push(relPath);
            }
          } catch (eObj) {
            errors.push(
              `${relPath}: ${eObj instanceof Error ? eObj.message : "upload failed"}`,
            );
          }
        }

        if (uploadedPaths.length > 0) {
          const lastUploaded = uploadedPaths[uploadedPaths.length - 1] ?? null;
          await Promise.all([
            onRefreshSkills(),
            loadSkillDetail(selectedSkill.id, lastUploaded),
          ]);
          if (lastUploaded) {
            setSelectedFilePath(lastUploaded);
            await loadFileContent(selectedSkill.id, lastUploaded);
          }
          const execNote =
            execPaths.length > 0 ? ` (${execPaths.join(", ")} marked +x)` : "";
          setBannerOk(
            uploadedPaths.length === 1
              ? `Uploaded ${uploadedPaths[0]}${execNote}`
              : `Uploaded ${uploadedPaths.length} files${execNote}`,
          );
          window.setTimeout(() => setBannerOk(null), 3600);
        }
        if (errors.length > 0) {
          setBannerErr(errors.join(" · "));
        }
      } finally {
        setUploadingFiles(false);
      }
    },
    [client, selectedSkill, uploadingFiles, onRefreshSkills, loadSkillDetail, loadFileContent],
  );

  function handleFileInputChange(e: ChangeEvent<HTMLInputElement>) {
    if (e.target.files && e.target.files.length > 0) {
      void handleUploadFileList(e.target.files);
    }
    e.target.value = "";
  }

  function handleWorkspaceDragEnter(e: DragEvent<HTMLDivElement>) {
    if (!selectedSkill || !Array.from(e.dataTransfer.types).includes("Files")) {
      return;
    }
    e.preventDefault();
    dragDepthRef.current += 1;
    setDragActive(true);
  }

  function handleWorkspaceDragOver(e: DragEvent<HTMLDivElement>) {
    if (!selectedSkill || !Array.from(e.dataTransfer.types).includes("Files")) {
      return;
    }
    e.preventDefault();
    e.dataTransfer.dropEffect = "copy";
  }

  function handleWorkspaceDragLeave(e: DragEvent<HTMLDivElement>) {
    if (!selectedSkill) {
      return;
    }
    e.preventDefault();
    dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
    if (dragDepthRef.current === 0) {
      setDragActive(false);
    }
  }

  function handleWorkspaceDrop(e: DragEvent<HTMLDivElement>) {
    e.preventDefault();
    dragDepthRef.current = 0;
    setDragActive(false);
    if (!selectedSkill) {
      return;
    }
    if (e.dataTransfer.files && e.dataTransfer.files.length > 0) {
      void handleUploadFileList(e.dataTransfer.files);
    }
  }

  async function handleToggleScope(
    skill: SkillSummary,
    scope: SkillAttachmentScope,
    targetId = "",
  ) {
    const key = `${scope}:${targetId}`;
    if (mutatingScopeKey) {
      return;
    }
    setMutatingScopeKey(key);
    setBannerErr(null);
    try {
      const active = isAttachedTo(skill, scope, targetId);
      if (active) {
        await client.detachSkill(skill.id, scope, targetId || null);
      } else {
        await client.attachSkill(skill.id, scope, targetId || null);
      }
      await onRefreshSkills();
    } catch (eObj) {
      setBannerErr(
        eObj instanceof Error ? eObj.message : "Failed updating skill attachment.",
      );
    } finally {
      setMutatingScopeKey(null);
    }
  }

  function handleCopyDiskPath(path: string) {
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      void navigator.clipboard.writeText(path).then(() => {
        setCopiedPath(true);
        window.setTimeout(() => setCopiedPath(false), 1600);
      });
    }
  }

  async function handleCreateSkill(e: FormEvent) {
    e.preventDefault();
    const trimmedName = newName.trim();
    const explicitSlug = customizeSlug ? slugifyInput(customSlug) : "";
    if (!trimmedName && !explicitSlug) {
      setCreateErr("Enter a skill name (e.g. Release Checklist).");
      return;
    }
    if (!explicitSlug && !slugifyInput(trimmedName)) {
      setCreateErr(
        "Include at least one ASCII letter or digit in the name, or customize the folder slug.",
      );
      return;
    }
    setCreatingSkill(true);
    setCreateErr(null);
    try {
      const created = await client.createSkill({
        ...(explicitSlug ? { slug: explicitSlug } : {}),
        ...(trimmedName ? { name: trimmedName } : {}),
        ...(newDesc.trim() ? { description: newDesc.trim() } : {}),
        ...(newSkillMd.trim() ? { skill_md: newSkillMd.trim() } : {}),
        default_global: newGlobal,
      });
      await onRefreshSkills();
      setActiveTab("skills");
      if (
        viewingMission &&
        getVisibilityBadges(created, viewingMission, viewingWorker, projectsById).length === 0
      ) {
        setScopeFilter("all");
      }
      setPulledOnly(false);
      setSelectedSkillId(created.id);
      setNewSkillOpen(false);
      setNewName("");
      setCustomizeSlug(false);
      setCustomSlug("");
      setNewDesc("");
      setNewGlobal(false);
      setNewSkillMd("");
    } catch (eObj) {
      setCreateErr(eObj instanceof Error ? eObj.message : "Failed creating skill.");
    } finally {
      setCreatingSkill(false);
    }
  }

  async function openImportModal() {
    setImportOpen(true);
    setImportErr(null);
    setImportPath("");
    setImportSlug("");
    setImportGlobal(false);
    setLoadingDiscover(true);
    try {
      const res = await client.discoverSkills();
      setDiscovered(res.skills);
    } catch (eObj) {
      setDiscovered([]);
      setImportErr(
        eObj instanceof Error ? eObj.message : "Failed scanning local skill directories.",
      );
    } finally {
      setLoadingDiscover(false);
    }
  }

  async function handleImportDiscovered(item: DiscoveredLocalSkill) {
    if (importingKey) {
      return;
    }
    setImportingKey(item.path);
    setImportErr(null);
    try {
      const imported = await client.importSkill({
        path: item.path,
        slug: item.slug,
        default_global: importGlobal,
      });
      await onRefreshSkills();
      setActiveTab("skills");
      if (
        viewingMission &&
        getVisibilityBadges(imported, viewingMission, viewingWorker, projectsById).length === 0
      ) {
        setScopeFilter("all");
      }
      setPulledOnly(false);
      setSelectedSkillId(imported.id);
      const res = await client.discoverSkills();
      setDiscovered(res.skills);
    } catch (eObj) {
      setImportErr(eObj instanceof Error ? eObj.message : "Failed importing folder.");
    } finally {
      setImportingKey(null);
    }
  }

  async function handleImportCustomPath(e: FormEvent) {
    e.preventDefault();
    const trimmed = importPath.trim();
    if (!trimmed || importingKey) {
      return;
    }
    setImportingKey("__custom__");
    setImportErr(null);
    try {
      const imported = await client.importSkill({
        path: trimmed,
        ...(importSlug.trim() ? { slug: importSlug.trim() } : {}),
        default_global: importGlobal,
      });
      await onRefreshSkills();
      setActiveTab("skills");
      if (
        viewingMission &&
        getVisibilityBadges(imported, viewingMission, viewingWorker, projectsById).length === 0
      ) {
        setScopeFilter("all");
      }
      setPulledOnly(false);
      setSelectedSkillId(imported.id);
      setImportOpen(false);
      setImportPath("");
      setImportSlug("");
    } catch (eObj) {
      setImportErr(eObj instanceof Error ? eObj.message : "Failed importing local folder.");
    } finally {
      setImportingKey(null);
    }
  }

  async function handleCreateFile(e: FormEvent) {
    e.preventDefault();
    if (!selectedSkill || creatingFile) {
      return;
    }
    const cleanPath = newFilePath.trim();
    if (!cleanPath) {
      setNewFileErr("Enter a relative path such as scripts/check.sh or references/notes.md.");
      return;
    }
    setCreatingFile(true);
    setNewFileErr(null);
    try {
      const initialContent =
        newFileContent.length > 0
          ? newFileContent
          : cleanPath.endsWith(".sh")
            ? "#!/usr/bin/env bash\nset -euo pipefail\n\n"
            : "";
      const written = await client.writeSkillFile(selectedSkill.id, cleanPath, {
        content: initialContent,
        executable: newFileExec,
      });
      await Promise.all([onRefreshSkills(), loadSkillDetail(selectedSkill.id, written.path)]);
      setSelectedFilePath(written.path);
      setLoadedFile(written);
      setEditorContent(written.content);
      setEditorExec(written.executable);
      setMdMode("edit");
      setNewFileOpen(false);
      setNewFilePath("");
      setNewFileExec(false);
      setNewFileContent("");
    } catch (eObj) {
      setNewFileErr(eObj instanceof Error ? eObj.message : "Failed creating file.");
    } finally {
      setCreatingFile(false);
    }
  }

  async function handleConfirmDeleteSkill() {
    if (!selectedSkill || deletingSkill) {
      return;
    }
    setDeletingSkill(true);
    setBannerErr(null);
    try {
      await client.deleteSkill(selectedSkill.id);
      setDeleteSkillConfirm(false);
      setSelectedSkillId(null);
      await onRefreshSkills();
    } catch (eObj) {
      setBannerErr(eObj instanceof Error ? eObj.message : "Failed deleting skill.");
    } finally {
      setDeletingSkill(false);
    }
  }

  async function handleConfirmDeleteFile() {
    if (!selectedSkill || !deleteFileConfirm || deletingFile) {
      return;
    }
    setDeletingFile(true);
    setBannerErr(null);
    try {
      await client.deleteSkillFile(selectedSkill.id, deleteFileConfirm);
      setDeleteFileConfirm(null);
      await Promise.all([onRefreshSkills(), loadSkillDetail(selectedSkill.id, null)]);
    } catch (eObj) {
      setBannerErr(eObj instanceof Error ? eObj.message : "Failed deleting file.");
    } finally {
      setDeletingFile(false);
    }
  }

  function selectProposal(proposalId: string) {
    setSelectedProposalId(proposalId);
    setReviewNote("");
    setOverwriteConfirmId(null);
    setRefusedApprovalId(null);
    setProposalBannerErr(null);
    setProposalBannerOk(null);
  }

  /** Opens a proposal named by another one, widening the filter when the current one hides it. */
  function openReferencedProposal(proposalId: string) {
    if (!proposals.some((p) => p.id === proposalId)) {
      return;
    }
    if (!filteredProposals.some((p) => p.id === proposalId)) {
      setProposalFilter("all");
    }
    selectProposal(proposalId);
  }

  async function handleApproveProposal(proposal: SkillProposalSummary, force = false) {
    if (reviewingProposal) {
      return;
    }
    setReviewingProposal(true);
    setProposalBannerErr(null);
    setProposalBannerOk(null);
    setRefusedApprovalId(null);
    try {
      const res = await client.approveSkillProposal(proposal.id, reviewNote, { force });
      setReviewNote("");
      await Promise.all([onRefreshSkills(), loadProposals()]);
      setProposalBannerOk({
        text: force
          ? `Overwrote "${res.skill.name}" (${res.skill.slug}) with this proposal.`
          : `Approved and applied "${res.skill.name}" (${res.skill.slug}).`,
        skillId: res.skill.id,
      });
    } catch (eObj) {
      const message = eObj instanceof Error ? eObj.message : "Failed approving skill proposal.";
      if (isProposalConflictError(eObj)) {
        // why: the skill changed between the last refresh and this click, so the reviewer needs the current diff, not an error code
        const [, loaded] = await Promise.allSettled([onRefreshSkills(), loadProposals()]);
        const fresh = loaded.status === "fulfilled" ? loaded.value : null;
        const outcome = describeApproveConflict(
          fresh?.find((p) => p.id === proposal.id) ?? null,
          message,
        );
        if (outcome.becameStale) {
          setRefusedApprovalId(proposal.id);
        } else {
          setProposalBannerErr(outcome.message);
        }
      } else {
        setProposalBannerErr(message);
      }
    } finally {
      setOverwriteConfirmId(null);
      setReviewingProposal(false);
    }
  }

  async function handleRejectProposal(proposal: SkillProposalSummary) {
    if (reviewingProposal) {
      return;
    }
    setReviewingProposal(true);
    setProposalBannerErr(null);
    setProposalBannerOk(null);
    setOverwriteConfirmId(null);
    setRefusedApprovalId(null);
    try {
      const rejected = await client.rejectSkillProposal(proposal.id, reviewNote);
      setReviewNote("");
      await loadProposals();
      setProposalBannerOk({
        text: `Rejected proposal for "${rejected.name || rejected.slug}".`,
      });
    } catch (eObj) {
      setProposalBannerErr(
        eObj instanceof Error ? eObj.message : "Failed rejecting skill proposal.",
      );
    } finally {
      setReviewingProposal(false);
    }
  }

  function resolveProposerLabel(proposal: SkillProposalSummary): string {
    if (proposal.worker_id) {
      const w = allWorkersById.get(proposal.worker_id);
      if (w) {
        return `${w.name} (${proposal.proposed_by})`;
      }
    }
    if (proposal.mission_id && !proposal.worker_id) {
      const m = missions.find((item) => item.id === proposal.mission_id);
      if (m) {
        return `Captain ${m.captain_name} (${proposal.proposed_by})`;
      }
    }
    return proposal.proposed_by;
  }

  function resolvePullActorLabel(record: SkillPullRecord): string {
    const m = missionsById.get(record.mission_id);
    const captainName = m ? m.captain_name : record.mission_id;
    if (record.worker_id) {
      const w = allWorkersById.get(record.worker_id);
      const workerName = w ? w.name : record.worker_id;
      return `${workerName} (${captainName})`;
    }
    return `Captain ${captainName}`;
  }

  const otherMissions = useMemo(
    () => missions.filter((m) => m.id !== selectedMission?.id),
    [missions, selectedMission],
  );

  const selectedSkillActiveAttachments = useMemo(() => {
    if (!selectedSkill) {
      return [] as readonly string[];
    }
    const labels: string[] = [];
    if (isAttachedTo(selectedSkill, "global")) {
      labels.push("Global");
    }
    for (const att of selectedSkill.attachments) {
      if (att.scope === "global") {
        continue;
      }
      if (att.scope === "project") {
        const proj = projects.find((p) => p.id === att.target_id);
        labels.push(`Project: ${proj ? proj.name : att.target_id}`);
      } else if (att.scope === "mission") {
        const m = missions.find((item) => item.id === att.target_id);
        labels.push(`Captain: ${m ? m.captain_name : att.target_id}`);
      } else if (att.scope === "worker") {
        const w = allWorkersById.get(att.target_id);
        labels.push(`Crew: ${w ? w.name : att.target_id}`);
      }
    }
    return labels;
  }, [selectedSkill, projects, missions, allWorkersById]);

  function renderProposalFileCard(
    proposal: SkillProposalSummary,
    diff: ProposalFileDiff,
  ) {
    const { change, isModified, existingContent, lines, added, removed } = diff;
    const isDeleted = change.delete;
    const viewMode = proposalFileViewMode[change.path] ?? "diff";
    const expanded = expandedPaths.has(change.path);

    return (
      <article
        key={`${proposal.id}:${change.path}`}
        className={`proposal-file-card ${expanded ? "proposal-file-card-expanded" : ""}`}
      >
        <header className="proposal-file-head">
          <button
            type="button"
            className="proposal-file-toggle"
            aria-expanded={expanded}
            onClick={() => toggleProposalFile(proposal.id, change.path)}
          >
            <svg
              className="proposal-file-chevron"
              width="12"
              height="12"
              viewBox="0 0 16 16"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M6 3.5 10.5 8 6 12.5" />
            </svg>
            <span className="proposal-file-summary">
              <span className="proposal-file-path">{change.path}</span>
              {isDeleted ? (
                <span className="proposal-change-badge proposal-change-delete">- Delete file</span>
              ) : loadingProposalDiff ? null : isModified ? (
                <span className="proposal-change-badge proposal-change-modify">~ Modified</span>
              ) : (
                <span className="proposal-change-badge proposal-change-new">+ New file</span>
              )}
              {change.executable && !isDeleted && <span className="skill-exec-pill">+x</span>}
              {!loadingProposalDiff && (
                <span className="proposal-diff-stats">
                  {added > 0 && <span className="proposal-stat-add">+{added}</span>}
                  {removed > 0 && <span className="proposal-stat-del">-{removed}</span>}
                </span>
              )}
            </span>
          </button>
          {isModified && expanded && (
            <div className="skills-seg-toggle" role="tablist">
              {(["diff", "full"] as const).map((mode) => (
                <button
                  key={mode}
                  type="button"
                  role="tab"
                  aria-selected={viewMode === mode}
                  className={`skills-seg-btn ${viewMode === mode ? "skills-seg-btn-active" : ""}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    setProposalFileViewMode((prev) => ({ ...prev, [change.path]: mode }));
                  }}
                >
                  {mode === "diff" ? "Diff" : "Full"}
                </button>
              ))}
            </div>
          )}
        </header>

        {expanded && (
          <div className="proposal-file-body">
            {loadingProposalDiff ? (
              <div className="proposal-file-loading">Loading diff against current file...</div>
            ) : isDeleted && existingContent === null ? (
              <div className="proposal-file-delete-note">
                This file will be removed from <code>{proposal.slug}/</code> upon approval.
              </div>
            ) : isModified && viewMode === "full" ? (
              <pre className="proposal-code-block">{change.content ?? ""}</pre>
            ) : (
              <div className="proposal-diff-lines" role="region" aria-label={`Diff for ${change.path}`}>
                {lines.map((line, idx) => (
                  <div
                    key={`${change.path}-${idx}`}
                    className={`proposal-diff-line proposal-diff-${line.kind}`}
                  >
                    <span className="proposal-diff-sign" aria-hidden="true">
                      {line.kind === "add" ? "+" : line.kind === "remove" ? "-" : " "}
                    </span>
                    <span className="proposal-diff-text">
                      {line.text.length > 0 ? line.text : " "}
                    </span>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}
      </article>
    );
  }

  // why: reviewing the last open proposal empties the queue, and the result of that review must still be shown
  const proposalOutcomeBanners = (
    <>
      {proposalBannerErr && (
        <div className="m-banner m-banner-err skills-inline-banner">{proposalBannerErr}</div>
      )}
      {proposalBannerOk && (
        <div className="m-banner skills-inline-banner proposal-ok-banner">
          <span>{proposalBannerOk.text}</span>
          {proposalBannerOk.skillId && (
            <button
              type="button"
              className="skills-copy-btn"
              onClick={() => {
                if (proposalBannerOk.skillId) {
                  setSelectedSkillId(proposalBannerOk.skillId);
                  setActiveTab("skills");
                }
              }}
            >
              Open skill
            </button>
          )}
        </div>
      )}
    </>
  );

  return (
    <>
      <div
        className={isModal ? "skills-modal-backdrop" : "skills-page-host"}
        role="presentation"
        onMouseDown={(e) => {
          if (isModal && e.target === e.currentTarget) {
            e.preventDefault();
            dismissModal();
          }
        }}
      >
        <div
          ref={modalShellRef}
          className={isModal ? "skills-modal-shell" : "skills-page-host"}
          {...(isModal
            ? { role: "dialog", "aria-modal": true, "aria-label": "Skills Library", tabIndex: -1 }
            : {})}
        >
          <section className="skills-workbench" aria-label="Helmroom Skills Library">
          <header className="skills-topbar">
            <div className="skills-topbar-left">
              {!isModal && leftRailCollapsed && (
                <button
                  type="button"
                  className="rail-toggle-btn"
                  onClick={onExpandLeftRail}
                  aria-label="Expand sidebar"
                  title="Expand sidebar"
                >
                  <PanelLeftIcon size={15} />
                </button>
              )}
              <h1 className="skills-topbar-title">Skills Library</h1>
              <span className="skills-topbar-count">{skills.length}</span>
              {skillsDir && (
                <span className="skills-topbar-dir" title={skillsDir}>
                  {skillsDir}
                </span>
              )}
            </div>
            <div className="skills-topbar-actions">
              <button
                type="button"
                className="btn-pill btn-pill-ghost"
                onClick={() => void openImportModal()}
              >
                Import Folder
              </button>
              <button
                type="button"
                className="btn-pill btn-pill-accent"
                onClick={() => {
                  setCreateErr(null);
                  setCustomizeSlug(false);
                  setCustomSlug("");
                  setNewSkillOpen(true);
                }}
              >
                + New Skill
              </button>
              {isModal && onExpandToFullPage && (
                <button
                  type="button"
                  className="btn-pill btn-pill-ghost"
                  data-action="skills-full-view"
                  onClick={onExpandToFullPage}
                  title="Open Skills as a full page"
                >
                  Full view
                </button>
              )}
              {isModal ? (
                <button
                  type="button"
                  className="skills-modal-close-btn"
                  data-action="skills-modal-close"
                  onClick={onClose}
                  aria-label="Close Skills"
                  title="Close (Esc)"
                >
                  ×
                </button>
              ) : (
                <button
                  type="button"
                  className="btn-pill btn-pill-ghost"
                  onClick={onClose}
                  title="Return to workspace"
                >
                  Back
                </button>
              )}
            </div>
          </header>

          <div className="skills-body">
            <aside className="skills-list-pane" aria-label="Skills navigation">
              <div className="skills-list-controls">
                <div className="skills-left-tabs" role="tablist" aria-label="Skills sections">
                  <button
                    type="button"
                    role="tab"
                    aria-selected={activeTab === "skills"}
                    className={`skills-left-tab ${activeTab === "skills" ? "skills-left-tab-active" : ""}`}
                    onClick={() => setActiveTab("skills")}
                  >
                    <span>Skills</span>
                    <span className="skills-tab-count">{skills.length}</span>
                  </button>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={activeTab === "proposals"}
                    className={`skills-left-tab ${activeTab === "proposals" ? "skills-left-tab-active" : ""}`}
                    onClick={() => {
                      setActiveTab("proposals");
                      void loadProposals();
                    }}
                  >
                    <span>Proposals</span>
                    <span
                      className={`skills-tab-count ${pendingProposalsCount > 0 ? "skills-tab-count-pending" : ""}`}
                    >
                      {pendingProposalsCount}
                    </span>
                  </button>
                </div>

                {activeTab === "skills" ? (
                  <>
                    {missions.length > 0 && (
                      <div className="skills-perspective-row">
                        <label
                          htmlFor="skills-perspective-select"
                          className="skills-perspective-label"
                        >
                          Viewing
                        </label>
                        <select
                          id="skills-perspective-select"
                          className="skills-perspective-select"
                          value={
                            viewingMission
                              ? encodePerspective(
                                  viewingMission.id,
                                  viewingWorker ? viewingWorker.id : null,
                                )
                              : ""
                          }
                          onChange={(e) => setCustomPerspectiveKey(e.target.value)}
                          aria-label="Agent perspective"
                        >
                          {missions.map((m) => {
                            const mWorkers = getWorkersForMission(m.id).filter(
                              (w) => w.state !== "aborted" && w.state !== "failed",
                            );
                            const missionOption = (
                              <option
                                key={`m:${m.id}`}
                                value={encodePerspective(m.id, null)}
                              >
                                Captain {m.captain_name}
                              </option>
                            );
                            if (mWorkers.length === 0) {
                              return missionOption;
                            }
                            return (
                              <optgroup key={`g:${m.id}`} label={`Captain ${m.captain_name}`}>
                                {missionOption}
                                {mWorkers.map((w) => (
                                  <option
                                    key={`w:${w.id}`}
                                    value={encodePerspective(m.id, w.id)}
                                  >
                                    ↳ {w.name} ({m.captain_name})
                                  </option>
                                ))}
                              </optgroup>
                            );
                          })}
                        </select>
                      </div>
                    )}

                    <div className="skills-scope-filter-row">
                      <div
                        className="skills-scope-seg"
                        role="group"
                        aria-label="Filter skills by visibility"
                      >
                        {viewingMission !== null && (
                          <button
                            type="button"
                            className={`skills-scope-seg-btn ${effectiveScopeFilter === "visible" ? "skills-scope-seg-btn-active" : ""}`}
                            onClick={() => setScopeFilter("visible")}
                            data-filter="visible"
                          >
                            Visible ({visibleSkills.length})
                          </button>
                        )}
                        <button
                          type="button"
                          className={`skills-scope-seg-btn ${effectiveScopeFilter === "all" ? "skills-scope-seg-btn-active" : ""}`}
                          onClick={() => setScopeFilter("all")}
                          data-filter="all"
                        >
                          All ({skills.length})
                        </button>
                      </div>
                      <button
                        type="button"
                        className={`skills-pulled-toggle ${pulledOnly ? "skills-pulled-toggle-active" : ""}`}
                        aria-pressed={pulledOnly}
                        onClick={() => setPulledOnly((prev) => !prev)}
                        data-filter="pulled-only"
                        title="Show only skills pulled by agents"
                      >
                        Pulled
                      </button>
                    </div>

                    <input
                      type="search"
                      className="skills-search-input"
                      placeholder="Search skills..."
                      value={search}
                      onChange={(e) => setSearch(e.target.value)}
                      aria-label="Search skills"
                    />
                  </>
                ) : (
                  <div className="proposals-filter-bar">
                    <div className="proposals-filter-pills" role="group" aria-label="Filter proposals">
                      {(
                        [
                          ["pending", `Pending (${pendingProposalsCount})`],
                          ["all", `All (${proposals.length})`],
                          ["approved", "Approved"],
                          ["rejected", "Rejected"],
                          // why: most libraries never have a replaced proposal, and a fifth pill would only crowd the bar
                          ...(supersededProposalsCount > 0 || proposalFilter === "superseded"
                            ? ([["superseded", `Superseded (${supersededProposalsCount})`]] as const)
                            : []),
                        ] as readonly (readonly [ProposalFilter, string])[]
                      ).map(([key, label]) => (
                        <button
                          key={key}
                          type="button"
                          className={`proposals-filter-pill ${proposalFilter === key ? "proposals-filter-pill-active" : ""}`}
                          onClick={() => setProposalFilter(key)}
                        >
                          {label}
                        </button>
                      ))}
                    </div>
                    <button
                      type="button"
                      className="skills-copy-btn"
                      disabled={loadingProposals}
                      onClick={() => void loadProposals()}
                    >
                      {loadingProposals ? "..." : "Refresh"}
                    </button>
                  </div>
                )}
              </div>

              {activeTab === "skills" ? (
                <div className="skills-list-scroll">
                  {filteredSkills.length === 0 ? (
                    <div className="skills-list-empty">
                      {skills.length === 0 ? (
                        <div>
                          No skills yet. Create a reusable folder with <code>SKILL.md</code> and
                          helper scripts, or import from <code>~/.agents/skills</code>.
                        </div>
                      ) : effectiveScopeFilter === "visible" &&
                        visibleSkills.length === 0 &&
                        viewingMission ? (
                        <>
                          <div>
                            No skills are currently visible to <strong>{viewingLabel}</strong>.
                          </div>
                          <button
                            type="button"
                            className="btn-pill btn-pill-accent"
                            data-action="browse-all-skills"
                            onClick={() => {
                              setScopeFilter("all");
                              setPulledOnly(false);
                            }}
                          >
                            Browse all {skills.length}{" "}
                            {skills.length === 1 ? "skill" : "skills"}
                          </button>
                        </>
                      ) : pulledOnly ? (
                        <>
                          <div>
                            No pulled skills match
                            {search.trim() ? ` "${search.trim()}"` : " this view"}.
                          </div>
                          <button
                            type="button"
                            className="btn-pill btn-pill-ghost"
                            onClick={() => setPulledOnly(false)}
                          >
                            Show unpulled too
                          </button>
                        </>
                      ) : (
                        <div>No skills match &ldquo;{search}&rdquo;.</div>
                      )}
                    </div>
                  ) : (
                    filteredSkills.map((skill) => {
                      const active = skill.id === selectedSkillId;
                      const visibilityBadges = getVisibilityBadges(
                        skill,
                        viewingMission,
                        viewingWorker,
                        projectsById,
                      );
                      const isVisibleToViewed = visibilityBadges.length > 0;
                      const isGlobal = isAttachedTo(skill, "global");
                      const scopedAttachments = skill.attachments.filter(
                        (a) => a.scope !== "global",
                      );
                      const pullSummary = computeRowPullSummary(
                        skill,
                        effectiveScopeFilter,
                        viewingMission,
                        viewingWorker,
                      );
                      return (
                        <button
                          key={skill.id}
                          type="button"
                          className={`skill-list-item ${active ? "skill-list-item-active" : ""}`}
                          onClick={() => {
                            setSelectedSkillId(skill.id);
                            setBannerErr(null);
                            setBannerOk(null);
                          }}
                        >
                          <div className="skill-list-item-top">
                            <span className="skill-list-name">{skill.name}</span>
                            <span
                              className={`skill-pull-pill ${pullSummary.count > 0 ? "skill-pull-pill-active" : "skill-pull-pill-idle"}`}
                              title={pullSummary.title}
                            >
                              {pullSummary.count > 0
                                ? `Pulled ×${pullSummary.count}`
                                : "Not pulled"}
                            </span>
                          </div>
                          <div className="skill-list-subline">
                            <span className="skill-list-slug">{skill.slug}</span>
                            <span className="skill-list-files-pill">
                              {skill.file_count} {skill.file_count === 1 ? "file" : "files"}
                            </span>
                          </div>
                          {skill.description && (
                            <span className="skill-list-desc">{skill.description}</span>
                          )}
                          <div className="skill-list-badges">
                            {effectiveScopeFilter === "visible" ? (
                              visibilityBadges.map((badge) => (
                                <span
                                  key={`${badge.kind}:${badge.label}`}
                                  className={`skill-badge ${badge.kind === "global" ? "skill-badge-global" : "skill-badge-attached"}`}
                                >
                                  {badge.label}
                                </span>
                              ))
                            ) : (
                              <>
                                {viewingMission !== null && isVisibleToViewed && (
                                  <span className="skill-badge skill-badge-visible">
                                    Visible
                                  </span>
                                )}
                                {isGlobal && (
                                  <span className="skill-badge skill-badge-global">Global</span>
                                )}
                                {scopedAttachments.length > 0 && (
                                  <span className="skill-badge">
                                    {scopedAttachments.length} attached
                                  </span>
                                )}
                              </>
                            )}
                          </div>
                        </button>
                      );
                    })
                  )}
                </div>
              ) : (
                <div className="skills-list-scroll">
                  {filteredProposals.length === 0 ? (
                    <div className="skills-list-empty">
                      <div>
                        {proposalFilter === "pending" ? (
                          <>
                            No pending skill proposals. Captains and crewmates can submit proposals
                            with <code>helmroom skill propose</code>.
                          </>
                        ) : (
                          "No proposals match this filter."
                        )}
                      </div>
                      {proposalFilter === "pending" && proposals.length > 0 && (
                        <button
                          type="button"
                          className="btn-pill btn-pill-ghost"
                          onClick={() => setProposalFilter("all")}
                        >
                          Show all ({proposals.length})
                        </button>
                      )}
                    </div>
                  ) : (
                    filteredProposals.map((prop) => {
                      const active = prop.id === selectedProposalId;
                      const competing = competingPendingCount(prop);
                      return (
                        <button
                          key={prop.id}
                          type="button"
                          data-proposal-id={prop.id}
                          className={`skill-list-item ${active ? "skill-list-item-active" : ""}`}
                          onClick={() => selectProposal(prop.id)}
                        >
                          <div className="skill-list-item-top">
                            <span className="skill-list-name">{prop.name || prop.slug}</span>
                            <span
                              className={`proposal-status-pill proposal-status-${prop.status}`}
                            >
                              {prop.status}
                            </span>
                          </div>
                          <span className="skill-list-slug">
                            {prop.kind === "create_skill" ? "New skill" : "Update"} · {prop.slug}
                          </span>
                          {prop.status === "superseded" && (
                            <span className="proposal-stale-ref">
                              {describeProposalOutcome(prop)}
                            </span>
                          )}
                          {prop.rationale && (
                            <span className="skill-list-desc">{prop.rationale}</span>
                          )}
                          <div className="skill-list-badges">
                            {isProposalStale(prop) && (
                              <span className="proposal-stale-badge">Outdated</span>
                            )}
                            {competing > 0 && (
                              <span className="proposal-conflict-badge">{competing} competing</span>
                            )}
                            {prop.default_global && (
                              <span className="skill-badge skill-badge-global">Global</span>
                            )}
                            <span className="skill-badge">
                              {prop.files.length} {prop.files.length === 1 ? "file" : "files"}
                            </span>
                            <span className="skill-badge">{prop.proposed_by}</span>
                          </div>
                        </button>
                      );
                    })
                  )}
                </div>
              )}
            </aside>

            <main className="skills-detail-pane">
              {activeTab === "proposals" ? (
                !selectedProposal ? (
                  <>
                    {proposalOutcomeBanners}
                    <div className="skills-detail-empty">
                      <h3>Agent Skill Proposals</h3>
                      <p>
                        Captains and crewmates can propose new global or shared skills and updates
                        to existing skills via <code>helmroom skill propose</code>. Review diffs
                        here and approve or reject in one click.
                      </p>
                    </div>
                  </>
                ) : (
                  <div className="proposal-detail-shell">
                    <header className="proposal-detail-header">
                      <div className="proposal-detail-top">
                        <div className="proposal-detail-heading">
                          <div className="skills-detail-name-line">
                            <span
                              className={`proposal-kind-badge ${selectedProposal.kind === "create_skill" ? "proposal-kind-create" : "proposal-kind-update"}`}
                            >
                              {selectedProposal.kind === "create_skill"
                                ? "New Skill"
                                : `Update to ${selectedProposal.slug}`}
                            </span>
                            <h2 className="skills-detail-name">
                              {selectedProposal.name || selectedProposal.slug}
                            </h2>
                            <span className="skills-slug-pill">{selectedProposal.slug}</span>
                            {selectedProposal.default_global && (
                              <span className="skill-badge skill-badge-global">Global</span>
                            )}
                            <span
                              className={`proposal-status-pill proposal-status-${selectedProposal.status}`}
                            >
                              {selectedProposal.status}
                            </span>
                            {isProposalStale(selectedProposal) && (
                              <span className="proposal-stale-badge">{STALE_BADGE_LABEL}</span>
                            )}
                          </div>
                          {selectedProposal.description && (
                            <p className="skills-detail-desc">{selectedProposal.description}</p>
                          )}
                          <div className="proposal-meta-line">
                            <span>
                              Proposed by <strong>{resolveProposerLabel(selectedProposal)}</strong>
                            </span>
                            <span>·</span>
                            <span>{formatProposalTimestamp(selectedProposal.created_at)}</span>
                            <span>·</span>
                            <span className="mono">{selectedProposal.id}</span>
                          </div>
                        </div>
                      </div>

                      {selectedProposal.rationale && (
                        <div className="proposal-rationale-card">
                          <span className="proposal-rationale-label">Rationale</span>
                          <p className="proposal-rationale-text">{selectedProposal.rationale}</p>
                        </div>
                      )}

                      {selectedProposal.status === "pending" ? (
                        <div className="proposal-review-bar">
                          <input
                            type="text"
                            className="m-input proposal-note-input"
                            placeholder="Optional review note..."
                            value={reviewNote}
                            onChange={(e) => setReviewNote(e.target.value)}
                            aria-label="Review note"
                          />
                          {proposalReviewAction(selectedProposal) === "overwrite" ? (
                            <button
                              type="button"
                              className="btn-pill btn-pill-ghost"
                              data-action="overwrite-proposal"
                              disabled={reviewingProposal || overwriteConfirmId === selectedProposal.id}
                              onClick={() => setOverwriteConfirmId(selectedProposal.id)}
                            >
                              Overwrite anyway
                            </button>
                          ) : (
                            <button
                              type="button"
                              className="btn-pill btn-pill-accent"
                              data-action="approve-proposal"
                              disabled={reviewingProposal}
                              onClick={() => void handleApproveProposal(selectedProposal)}
                            >
                              {reviewingProposal ? "Applying..." : "Approve & Apply"}
                            </button>
                          )}
                          <button
                            type="button"
                            className="btn-pill btn-pill-danger"
                            data-action="reject-proposal"
                            disabled={reviewingProposal}
                            onClick={() => void handleRejectProposal(selectedProposal)}
                          >
                            Reject
                          </button>
                        </div>
                      ) : selectedProposal.status === "superseded" ? (
                        <div className="proposal-reviewed-bar">
                          <span>{describeProposalOutcome(selectedProposal)}</span>
                          {selectedProposal.superseded_by_proposal_id && (
                            <button
                              type="button"
                              className="btn-pill btn-pill-ghost"
                              data-action="open-superseding-proposal"
                              onClick={() =>
                                openReferencedProposal(
                                  selectedProposal.superseded_by_proposal_id ?? "",
                                )
                              }
                            >
                              View {selectedProposal.superseded_by_proposal_id}
                            </button>
                          )}
                        </div>
                      ) : (
                        <div className="proposal-reviewed-bar">
                          <span>
                            {selectedProposal.status === "approved" ? "Approved" : "Rejected"} by{" "}
                            <strong>{selectedProposal.reviewed_by ?? "operator"}</strong>
                            {selectedProposal.review_note
                              ? ` - ${selectedProposal.review_note}`
                              : ""}
                          </span>
                          {selectedProposal.status === "approved" &&
                            selectedProposal.target_skill_id && (
                              <button
                                type="button"
                                className="btn-pill btn-pill-ghost"
                                onClick={() => {
                                  setSelectedSkillId(selectedProposal.target_skill_id);
                                  setActiveTab("skills");
                                }}
                              >
                                Open skill
                              </button>
                            )}
                        </div>
                      )}

                      {isProposalStale(selectedProposal) &&
                        overwriteConfirmId === selectedProposal.id && (
                          <div className="proposal-stale-confirm" role="alertdialog" aria-label="Confirm overwrite">
                            <span className="proposal-stale-confirm-text">
                              Replace the current <strong>{selectedProposal.slug}</strong> with this
                              older proposal?
                              {overwrittenPaths.length > 0 && (
                                <>
                                  {" "}
                                  The current version of{" "}
                                  <span className="mono">{overwrittenPaths.join(", ")}</span> will be
                                  lost.
                                </>
                              )}
                            </span>
                            <span className="proposal-stale-confirm-actions">
                              <button
                                type="button"
                                className="btn-pill btn-pill-danger"
                                data-action="confirm-overwrite-proposal"
                                disabled={reviewingProposal}
                                onClick={() => void handleApproveProposal(selectedProposal, true)}
                              >
                                {reviewingProposal ? "Overwriting..." : "Overwrite current skill"}
                              </button>
                              <button
                                type="button"
                                className="btn-pill btn-pill-ghost"
                                data-action="cancel-overwrite-proposal"
                                disabled={reviewingProposal}
                                onClick={() => setOverwriteConfirmId(null)}
                              >
                                Keep current
                              </button>
                            </span>
                          </div>
                        )}
                    </header>

                    {proposalOutcomeBanners}

                    {competingProposalsLabel(selectedProposal) && (
                      <div
                        className="m-banner m-banner-warn skills-inline-banner proposal-conflict-banner"
                        role="status"
                      >
                        <strong>{competingProposalsLabel(selectedProposal)}</strong>
                        <span>{COMPETING_PROPOSALS_NOTE}</span>
                      </div>
                    )}
                    {isProposalStale(selectedProposal) && (
                      <div
                        className="m-banner m-banner-warn skills-inline-banner proposal-stale-banner"
                        role="alert"
                      >
                        <div className="proposal-stale-banner-head">
                          <strong>
                            {refusedApprovalId === selectedProposal.id
                              ? `Not applied. ${STALE_BADGE_LABEL}`
                              : STALE_BADGE_LABEL}
                          </strong>
                          {selectedProposal.outdated_by_proposal_id && (
                            <button
                              type="button"
                              className="skills-copy-btn"
                              data-action="open-outdating-proposal"
                              onClick={() =>
                                openReferencedProposal(
                                  selectedProposal.outdated_by_proposal_id ?? "",
                                )
                              }
                            >
                              View {selectedProposal.outdated_by_proposal_id}
                            </button>
                          )}
                        </div>
                        <span>{proposalStaleReason(selectedProposal)}</span>
                        <span className="proposal-stale-banner-note">{LIVE_DIFF_NOTE}</span>
                      </div>
                    )}

                    <div className="proposal-files-scroll">
                      <div className="proposal-section-heading">
                        <span>
                          Proposed Changes ({selectedProposal.files.length}{" "}
                          {selectedProposal.files.length === 1 ? "file" : "files"})
                        </span>
                        {selectedProposal.files.length > 1 && (
                          <span className="proposal-bulk-actions">
                            <button
                              type="button"
                              className="proposal-bulk-btn"
                              data-action="expand-all-proposal-files"
                              disabled={expandedPaths.size === selectedProposal.files.length}
                              onClick={() =>
                                setExpandedPaths(
                                  selectedProposal.id,
                                  new Set(selectedProposal.files.map((f) => f.path)),
                                )
                              }
                            >
                              Expand all
                            </button>
                            <button
                              type="button"
                              className="proposal-bulk-btn"
                              data-action="collapse-all-proposal-files"
                              disabled={expandedPaths.size === 0}
                              onClick={() => setExpandedPaths(selectedProposal.id, new Set())}
                            >
                              Collapse all
                            </button>
                          </span>
                        )}
                      </div>
                      {selectedProposal.files.length === 0 ? (
                        <div className="proposal-empty-files">
                          Metadata-only update (no file content modifications).
                        </div>
                      ) : (
                        proposalDiffs.map((diff) => renderProposalFileCard(selectedProposal, diff))
                      )}
                    </div>
                  </div>
                )
              ) : !selectedSkill ? (
                <div className="skills-detail-empty">
                  <h3>Reusable Skills for Captains &amp; Crewmates</h3>
                  <p>
                    Store folders containing <code>SKILL.md</code> instructions, runnable scripts in{" "}
                    <code>scripts/</code>, and docs in <code>references/</code>. Attached skills are
                    compactly indexed into agent prompts for progressive disclosure.
                  </p>
                  <div className="skills-topbar-actions">
                    <button
                      type="button"
                      className="btn-pill btn-pill-accent"
                      onClick={() => {
                        setCreateErr(null);
                        setCustomizeSlug(false);
                        setCustomSlug("");
                        setNewSkillOpen(true);
                      }}
                    >
                      + New Skill
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-pill-ghost"
                      onClick={() => void openImportModal()}
                    >
                      Import Local Folder
                    </button>
                  </div>
                </div>
              ) : (
                <>
                  <div className="skills-detail-header">
                    <div className="skills-detail-title-row">
                      <div className="skills-detail-heading">
                        <div className="skills-detail-name-line">
                          <h2 className="skills-detail-name">{selectedSkill.name}</h2>
                          <span className="skills-slug-pill">{selectedSkill.slug}</span>
                          <span className="skills-file-size">
                            {selectedSkill.file_count}{" "}
                            {selectedSkill.file_count === 1 ? "file" : "files"} ·{" "}
                            {formatBytes(selectedSkill.total_bytes)}
                          </span>
                          <button
                            type="button"
                            className="skills-copy-btn"
                            title={selectedSkill.disk_path}
                            onClick={() => handleCopyDiskPath(selectedSkill.disk_path)}
                          >
                            {copiedPath ? "Path copied" : "Copy path"}
                          </button>
                        </div>
                        {selectedSkill.description && (
                          <p className="skills-detail-desc">{selectedSkill.description}</p>
                        )}
                      </div>

                      <div className="skills-detail-header-actions">
                        <button
                          type="button"
                          className={`skills-attach-toggle ${attachmentsOpen ? "skills-attach-toggle-open" : ""}`}
                          aria-expanded={attachmentsOpen}
                          onClick={() => setAttachmentsOpen((prev) => !prev)}
                        >
                          <span>
                            Attachments
                            {selectedSkillActiveAttachments.length > 0
                              ? ` (${selectedSkillActiveAttachments.length})`
                              : ""}
                          </span>
                          <span aria-hidden="true">{attachmentsOpen ? "▴" : "▾"}</span>
                        </button>
                        <button
                          type="button"
                          className="btn-pill btn-pill-danger"
                          onClick={() => setDeleteSkillConfirm(true)}
                        >
                          Delete
                        </button>
                      </div>
                    </div>

                    {!attachmentsOpen && selectedSkillActiveAttachments.length > 0 && (
                      <div className="skills-attach-summary-row">
                        {selectedSkillActiveAttachments.map((label) => (
                          <span
                            key={label}
                            className={`skill-badge ${label === "Global" ? "skill-badge-global" : "skill-badge-attached"}`}
                          >
                            {label}
                          </span>
                        ))}
                      </div>
                    )}

                    <div className="skills-pull-activity" aria-label="Skill pull activity">
                      <div className="skills-pull-activity-top">
                        <span className="skills-pull-activity-title">Pull Activity</span>
                        <span
                          className={`skill-pull-pill ${selectedSkill.pull_count > 0 ? "skill-pull-pill-active" : "skill-pull-pill-idle"}`}
                        >
                          {selectedSkill.pull_count > 0
                            ? `${selectedSkill.pull_count} ${selectedSkill.pull_count === 1 ? "pull" : "pulls"}`
                            : "Not pulled by any agent yet"}
                        </span>
                        {selectedSkill.last_pulled_at !== null &&
                          selectedSkill.last_pulled_at > 0 && (
                            <span className="skills-pull-last-at">
                              Last pulled {formatProposalTimestamp(selectedSkill.last_pulled_at)}
                            </span>
                          )}
                      </div>
                      {selectedSkill.pulls.length > 0 && (
                        <div className="skills-pull-chips">
                          {selectedSkill.pulls.map((rec) => (
                            <span
                              key={`${rec.mission_id}:${rec.worker_id ?? "captain"}`}
                              className="skills-pull-chip"
                            >
                              <span className="skills-pull-chip-actor">
                                {resolvePullActorLabel(rec)}
                              </span>
                              <span className="skills-pull-chip-count">×{rec.pull_count}</span>
                              <span className="skills-pull-chip-time">
                                {formatProposalTimestamp(rec.last_pulled_at)}
                              </span>
                            </span>
                          ))}
                        </div>
                      )}
                      <div className="skills-pull-helper-note">
                        Deterministically incremented when an agent reads SKILL.md or skill files
                        via tool call, CLI, or MCP.
                      </div>
                    </div>

                    {attachmentsOpen && (
                      <div className="skills-attach-drawer">
                        <div className="skills-path-row">
                          <div className="skills-path-chip" title={selectedSkill.disk_path}>
                            <span className="skills-path-text">{selectedSkill.disk_path}</span>
                          </div>
                        </div>
                        <div className="skills-attach-bar" role="group" aria-label="Skill attachments">
                          <span className="skills-attach-label">Attach to:</span>
                          <button
                            type="button"
                            className={`skill-scope-chip ${isAttachedTo(selectedSkill, "global") ? "skill-scope-chip-global-active" : ""}`}
                            disabled={mutatingScopeKey !== null}
                            onClick={() => void handleToggleScope(selectedSkill, "global")}
                          >
                            {isAttachedTo(selectedSkill, "global") ? "✓ " : "+ "}Global (all Captains)
                          </button>

                          {selectedMission && (
                            <button
                              type="button"
                              className={`skill-scope-chip ${isAttachedTo(selectedSkill, "mission", selectedMission.id) ? "skill-scope-chip-active" : ""}`}
                              disabled={mutatingScopeKey !== null}
                              onClick={() =>
                                void handleToggleScope(selectedSkill, "mission", selectedMission.id)
                              }
                            >
                              {isAttachedTo(selectedSkill, "mission", selectedMission.id)
                                ? "✓ "
                                : "+ "}
                              Captain: {selectedMission.captain_name}
                            </button>
                          )}

                          {projects.map((proj) => {
                            const active = isAttachedTo(selectedSkill, "project", proj.id);
                            return (
                              <button
                                key={proj.id}
                                type="button"
                                className={`skill-scope-chip ${active ? "skill-scope-chip-active" : ""}`}
                                disabled={mutatingScopeKey !== null}
                                onClick={() =>
                                  void handleToggleScope(selectedSkill, "project", proj.id)
                                }
                              >
                                {active ? "✓ " : "+ "}Project: {proj.name}
                              </button>
                            );
                          })}

                          {otherMissions.slice(0, 6).map((m) => {
                            const active = isAttachedTo(selectedSkill, "mission", m.id);
                            return (
                              <button
                                key={m.id}
                                type="button"
                                className={`skill-scope-chip ${active ? "skill-scope-chip-active" : ""}`}
                                disabled={mutatingScopeKey !== null}
                                onClick={() =>
                                  void handleToggleScope(selectedSkill, "mission", m.id)
                                }
                              >
                                {active ? "✓ " : "+ "}Captain: {m.captain_name}
                              </button>
                            );
                          })}

                          {selectedMissionWorkers
                            .filter((w) => w.state !== "aborted" && w.state !== "failed")
                            .slice(0, 4)
                            .map((w) => {
                              const active = isAttachedTo(selectedSkill, "worker", w.id);
                              return (
                                <button
                                  key={w.id}
                                  type="button"
                                  className={`skill-scope-chip ${active ? "skill-scope-chip-active" : ""}`}
                                  disabled={mutatingScopeKey !== null}
                                  onClick={() =>
                                    void handleToggleScope(selectedSkill, "worker", w.id)
                                  }
                                >
                                  {active ? "✓ " : "+ "}Crew: {w.name}
                                </button>
                              );
                            })}
                        </div>
                      </div>
                    )}
                  </div>

                  {bannerErr && (
                    <div className="m-banner m-banner-err skills-inline-banner">{bannerErr}</div>
                  )}
                  {bannerOk && (
                    <div className="m-banner skills-inline-banner">{bannerOk}</div>
                  )}

                  <div
                    className={`skills-editor-split ${dragActive ? "skills-editor-split-drag" : ""}`}
                    onDragEnter={handleWorkspaceDragEnter}
                    onDragOver={handleWorkspaceDragOver}
                    onDragLeave={handleWorkspaceDragLeave}
                    onDrop={handleWorkspaceDrop}
                  >
                    <input
                      ref={fileInputRef}
                      type="file"
                      multiple
                      className="skills-hidden-file-input"
                      onChange={handleFileInputChange}
                      aria-label="Upload files into skill"
                    />

                    {dragActive && (
                      <div className="skills-drop-overlay" aria-live="polite">
                        <div className="skills-drop-overlay-card">
                          <strong>Drop files to add to {selectedSkill.slug}/</strong>
                          <span>
                            Supports Markdown, text, JSON, YAML, scripts (.sh auto-marked +x), up to
                            1 MiB per file.
                          </span>
                        </div>
                      </div>
                    )}

                    <div className="skills-files-rail">
                      <div className="skills-files-head">
                        <span className="skills-files-title">Files</span>
                        <div className="skills-files-head-actions">
                          <button
                            type="button"
                            className="skills-rail-btn"
                            disabled={uploadingFiles}
                            onClick={() => fileInputRef.current?.click()}
                            title="Upload text, markdown, or script files into this skill"
                          >
                            {uploadingFiles ? "Uploading..." : "Upload files"}
                          </button>
                          <button
                            type="button"
                            className="skills-rail-btn skills-rail-btn-primary"
                            onClick={() => {
                              setNewFileErr(null);
                              setNewFilePath("");
                              setNewFileExec(false);
                              setNewFileContent("");
                              setNewFileOpen(true);
                            }}
                          >
                            + New File
                          </button>
                        </div>
                      </div>
                      <div className="skills-files-list">
                        {files.length === 0 ? (
                          <div className="skills-list-empty">
                            No files yet. Drop files here or click + New File.
                          </div>
                        ) : (
                          files.map((f) => (
                            <button
                              key={f.path}
                              type="button"
                              className={`skill-file-row ${selectedFilePath === f.path ? "skill-file-row-active" : ""}`}
                              onClick={() => setSelectedFilePath(f.path)}
                              title={`${f.path} (${formatBytes(f.size_bytes)})`}
                            >
                              <span className="skill-file-path">{f.path}</span>
                              <span className="skill-file-meta-tags">
                                {f.executable && <span className="skill-exec-pill">+x</span>}
                              </span>
                            </button>
                          ))
                        )}
                      </div>
                      <div className="skills-drop-hint">
                        Drag &amp; drop files here to add (.sh auto +x)
                      </div>
                    </div>

                    <div className="skills-file-editor-pane">
                      {selectedFilePath ? (
                        <>
                          <div className="skills-file-toolbar">
                            <div className="skills-file-toolbar-left">
                              <span className="skills-file-current-path">{selectedFilePath}</span>
                              {loadedFile && (
                                <span className="skills-file-size">
                                  {formatBytes(loadedFile.size_bytes)}
                                </span>
                              )}
                              {isDirty && <span className="skills-dirty-dot">● Unsaved</span>}
                            </div>
                            <div className="skills-file-toolbar-right">
                              {isMarkdownPath(selectedFilePath) && !loadedFile?.is_binary && (
                                <div className="skills-seg-toggle" role="tablist">
                                  <button
                                    type="button"
                                    role="tab"
                                    aria-selected={mdMode === "preview"}
                                    className={`skills-seg-btn ${mdMode === "preview" ? "skills-seg-btn-active" : ""}`}
                                    onClick={() => setMdMode("preview")}
                                  >
                                    Preview
                                  </button>
                                  <button
                                    type="button"
                                    role="tab"
                                    aria-selected={mdMode === "edit"}
                                    className={`skills-seg-btn ${mdMode === "edit" ? "skills-seg-btn-active" : ""}`}
                                    onClick={() => setMdMode("edit")}
                                  >
                                    Edit
                                  </button>
                                </div>
                              )}
                              {!loadedFile?.is_binary && (
                                <label className="skills-exec-check">
                                  <input
                                    type="checkbox"
                                    checked={editorExec}
                                    onChange={(e) => setEditorExec(e.target.checked)}
                                  />
                                  <span>Executable (+x)</span>
                                </label>
                              )}
                              {!loadedFile?.is_binary && (
                                <button
                                  type="button"
                                  className="btn-pill btn-pill-accent"
                                  disabled={!isDirty || savingFile}
                                  onClick={() => void handleSaveCurrentFile()}
                                >
                                  {savingFile ? "Saving..." : "Save"}
                                </button>
                              )}
                              <button
                                type="button"
                                className="btn-pill btn-pill-danger"
                                onClick={() => setDeleteFileConfirm(selectedFilePath)}
                              >
                                Delete file
                              </button>
                            </div>
                          </div>

                          {loadingFile ? (
                            <div className="skills-binary-notice">Loading {selectedFilePath}...</div>
                          ) : loadedFile?.is_binary ? (
                            <div className="skills-binary-notice">
                              <strong>Binary asset ({formatBytes(loadedFile.size_bytes)})</strong>
                              <span>Edit binary files directly at {selectedSkill.disk_path}.</span>
                            </div>
                          ) : isMarkdownPath(selectedFilePath) && mdMode === "preview" ? (
                            <div className="skills-md-preview">
                              <MarkdownBody text={editorContent} />
                            </div>
                          ) : (
                            <textarea
                              className="skills-code-textarea"
                              value={editorContent}
                              onChange={(e) => setEditorContent(e.target.value)}
                              spellCheck={false}
                              aria-label={`Edit ${selectedFilePath}`}
                            />
                          )}
                        </>
                      ) : (
                        <div className="skills-binary-notice">
                          Select a file, drop files onto this pane, or click{" "}
                          <strong>+ New File</strong> to add scripts and references.
                        </div>
                      )}
                    </div>
                  </div>
                </>
              )}
            </main>
          </div>
          </section>
        </div>
      </div>

      <div className={`skills-nested-layer ${isModal ? "skills-nested-layer-modal" : ""}`}>
        <Modal
          open={newSkillOpen}
          title="Create New Skill"
          subtitle="Creates a reusable folder with SKILL.md under Helmroom's Skills Library."
          wide
          onClose={() => {
            if (!creatingSkill) {
              setNewSkillOpen(false);
            }
          }}
        >
          <form className="skills-form-stack" onSubmit={(e) => void handleCreateSkill(e)}>
            <div>
              <label htmlFor="skill-new-name" className="m-label">
                Skill name
              </label>
              <input
                id="skill-new-name"
                className="m-input"
                placeholder="Release Checklist"
                value={newName}
                onChange={(e) => setNewName(e.target.value)}
                required
                autoFocus
              />
              {!customizeSlug ? (
                <div className="skills-slug-preview-row">
                  <span className="skills-slug-preview-text">
                    Folder:{" "}
                    <code>{derivedCreateSlug || "auto-generated"}</code>
                  </span>
                  <button
                    type="button"
                    className="skills-inline-link"
                    onClick={() => {
                      setCustomSlug(derivedCreateSlug);
                      setCustomizeSlug(true);
                    }}
                  >
                    Customize
                  </button>
                </div>
              ) : (
                <div className="skills-custom-slug-box">
                  <label htmlFor="skill-custom-slug" className="m-label">
                    Custom folder slug
                  </label>
                  <div className="skills-custom-slug-row">
                    <input
                      id="skill-custom-slug"
                      className="m-input"
                      placeholder={derivedCreateSlug || "release-checklist"}
                      value={customSlug}
                      onChange={(e) => setCustomSlug(slugifyInput(e.target.value))}
                    />
                    <button
                      type="button"
                      className="skills-copy-btn"
                      onClick={() => {
                        setCustomizeSlug(false);
                        setCustomSlug("");
                      }}
                    >
                      Use auto
                    </button>
                  </div>
                </div>
              )}
            </div>
            <div>
              <label htmlFor="skill-new-desc" className="m-label">
                One-line description (shown in agent prompt index)
              </label>
              <input
                id="skill-new-desc"
                className="m-input"
                placeholder="Preflight verification steps and deploy scripts before tagging a release."
                value={newDesc}
                onChange={(e) => setNewDesc(e.target.value)}
              />
            </div>
            <div>
              <label htmlFor="skill-new-md" className="m-label">
                Initial SKILL.md (optional - clean template generated if blank)
              </label>
              <textarea
                id="skill-new-md"
                className="m-textarea skills-modal-editor"
                rows={10}
                spellCheck={false}
                placeholder={
                  "---\nname: Release Checklist\ndescription: Preflight verification steps before tagging a release\n---\n\n# Release Checklist\n\n## Steps\n- Run workspace formatting, lints, and tests.\n- Verify changelog entries and release tag.\n- Run helper scripts in `scripts/` as needed."
                }
                value={newSkillMd}
                onChange={(e) => setNewSkillMd(e.target.value)}
              />
            </div>
            <label className="skills-checkbox-row">
              <input
                type="checkbox"
                checked={newGlobal}
                onChange={(e) => setNewGlobal(e.target.checked)}
              />
              <span>Attach globally to all Captains &amp; crewmates</span>
            </label>
            {createErr && <div className="m-banner m-banner-err">{createErr}</div>}
            <div className="kill-modal-actions">
              <button
                type="button"
                className="btn-pill btn-pill-ghost"
                disabled={creatingSkill}
                onClick={() => setNewSkillOpen(false)}
              >
                Cancel
              </button>
              <button
                type="submit"
                className="btn-pill btn-pill-accent"
                disabled={
                  creatingSkill ||
                  (newName.trim().length === 0 &&
                    (!customizeSlug || slugifyInput(customSlug).length === 0))
                }
              >
                {creatingSkill ? "Creating..." : "Create Skill"}
              </button>
            </div>
          </form>
        </Modal>

        <Modal
          open={importOpen}
          title="Import Local Skill Folder"
          subtitle="Import discovered folders from ~/.agents/skills & ~/.claude/skills or any local directory."
          wide
          onClose={() => {
            if (!importingKey) {
              setImportOpen(false);
            }
          }}
        >
          <div className="skills-form-stack">
            <div>
              <div className="m-label">Discovered local skills</div>
              {loadingDiscover ? (
                <div className="skills-detail-desc">
                  Scanning ~/.agents/skills and ~/.claude/skills...
                </div>
              ) : discovered.length === 0 ? (
                <div className="skills-detail-desc">
                  No local skill folders found in ~/.agents/skills or ~/.claude/skills.
                </div>
              ) : (
                <div className="skills-discover-list">
                  {discovered.map((item) => (
                    <div key={item.path} className="skills-discover-card">
                      <div className="skills-discover-meta">
                        <div className="skills-discover-name">
                          <span>{item.name}</span>
                          <span className="skills-slug-pill">{item.slug}</span>
                          <span className="skills-file-size">{item.file_count} files</span>
                        </div>
                        {item.description && (
                          <div className="skills-discover-desc">{item.description}</div>
                        )}
                        <div className="skills-discover-path" title={item.path}>
                          {item.path}
                        </div>
                      </div>
                      {item.already_imported ? (
                        <span className="skill-badge skill-badge-attached">Imported</span>
                      ) : (
                        <button
                          type="button"
                          className="btn-pill btn-pill-accent"
                          disabled={importingKey !== null}
                          onClick={() => void handleImportDiscovered(item)}
                        >
                          {importingKey === item.path ? "Importing..." : "Import"}
                        </button>
                      )}
                    </div>
                  ))}
                </div>
              )}
            </div>

            <div className="skills-divider" />

            <form className="skills-form-stack" onSubmit={(e) => void handleImportCustomPath(e)}>
              <div>
                <label htmlFor="skill-import-path" className="m-label">
                  Custom local folder path
                </label>
                <input
                  id="skill-import-path"
                  className="m-input"
                  placeholder="~/.agents/skills/my-skill or /path/to/skill"
                  value={importPath}
                  onChange={(e) => setImportPath(e.target.value)}
                  required
                />
              </div>
              <div>
                <label htmlFor="skill-import-slug" className="m-label">
                  Custom slug (optional)
                </label>
                <input
                  id="skill-import-slug"
                  className="m-input"
                  placeholder="Auto-derived from folder name"
                  value={importSlug}
                  onChange={(e) => setImportSlug(slugifyInput(e.target.value))}
                />
              </div>
              <label className="skills-checkbox-row">
                <input
                  type="checkbox"
                  checked={importGlobal}
                  onChange={(e) => setImportGlobal(e.target.checked)}
                />
                <span>Attach imported skill globally to all Captains</span>
              </label>
              {importErr && <div className="m-banner m-banner-err">{importErr}</div>}
              <div className="kill-modal-actions">
                <button
                  type="button"
                  className="btn-pill btn-pill-ghost"
                  disabled={importingKey !== null}
                  onClick={() => setImportOpen(false)}
                >
                  Close
                </button>
                <button
                  type="submit"
                  className="btn-pill btn-pill-accent"
                  disabled={importingKey !== null || importPath.trim().length === 0}
                >
                  {importingKey === "__custom__" ? "Importing..." : "Import Folder"}
                </button>
              </div>
            </form>
          </div>
        </Modal>

        <Modal
          open={newFileOpen}
          title="Add File to Skill"
          subtitle={
            selectedSkill
              ? `Creates a file inside ${selectedSkill.slug}/ (nested paths like scripts/run.sh are supported).`
              : "Creates a file inside the selected skill folder."
          }
          wide
          onClose={() => {
            if (!creatingFile) {
              setNewFileOpen(false);
            }
          }}
        >
          <form className="skills-form-stack" onSubmit={(e) => void handleCreateFile(e)}>
            <div>
              <label htmlFor="skill-new-file-path" className="m-label">
                Relative file path
              </label>
              <input
                id="skill-new-file-path"
                className="m-input"
                placeholder="scripts/run.sh or references/api.md"
                value={newFilePath}
                onChange={(e) => {
                  const val = e.target.value;
                  setNewFilePath(val);
                  if (val.startsWith("scripts/") || val.endsWith(".sh")) {
                    setNewFileExec(true);
                  }
                }}
                required
                autoFocus
              />
            </div>
            <label className="skills-checkbox-row">
              <input
                type="checkbox"
                checked={newFileExec}
                onChange={(e) => setNewFileExec(e.target.checked)}
              />
              <span>Executable (+x, chmod 0755)</span>
            </label>
            <div>
              <label htmlFor="skill-new-file-body" className="m-label">
                File content
              </label>
              <textarea
                id="skill-new-file-body"
                className="m-textarea skills-modal-code-editor"
                rows={12}
                spellCheck={false}
                placeholder="#!/usr/bin/env bash&#10;set -euo pipefail&#10;"
                value={newFileContent}
                onChange={(e) => setNewFileContent(e.target.value)}
              />
            </div>
            {newFileErr && <div className="m-banner m-banner-err">{newFileErr}</div>}
            <div className="kill-modal-actions">
              <button
                type="button"
                className="btn-pill btn-pill-ghost"
                disabled={creatingFile}
                onClick={() => setNewFileOpen(false)}
              >
                Cancel
              </button>
              <button
                type="submit"
                className="btn-pill btn-pill-accent"
                disabled={creatingFile || newFilePath.trim().length === 0}
              >
                {creatingFile ? "Creating..." : "Create File"}
              </button>
            </div>
          </form>
        </Modal>

        <Modal
          open={deleteSkillConfirm && selectedSkill !== null}
          title={selectedSkill ? `Delete skill "${selectedSkill.name}"?` : "Delete skill?"}
          subtitle="Removes the skill record, attachments, and its canonical folder on disk."
          onClose={() => {
            if (!deletingSkill) {
              setDeleteSkillConfirm(false);
            }
          }}
        >
          <p className="kill-modal-copy">
            Are you sure you want to permanently delete{" "}
            <strong>{selectedSkill?.slug}</strong> and all{" "}
            <strong>{selectedSkill?.file_count ?? 0}</strong> files inside its folder?
          </p>
          <div className="kill-modal-actions">
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              disabled={deletingSkill}
              onClick={() => setDeleteSkillConfirm(false)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="btn-pill btn-pill-danger"
              disabled={deletingSkill}
              onClick={() => void handleConfirmDeleteSkill()}
            >
              {deletingSkill ? "Deleting..." : "Delete Skill"}
            </button>
          </div>
        </Modal>

        <Modal
          open={deleteFileConfirm !== null}
          title={`Delete file "${deleteFileConfirm ?? ""}"?`}
          subtitle="Removes this file from the skill folder on disk."
          onClose={() => {
            if (!deletingFile) {
              setDeleteFileConfirm(null);
            }
          }}
        >
          <p className="kill-modal-copy">
            Delete <code>{deleteFileConfirm}</code> from{" "}
            <strong>{selectedSkill?.slug}</strong>?
          </p>
          <div className="kill-modal-actions">
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              disabled={deletingFile}
              onClick={() => setDeleteFileConfirm(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="btn-pill btn-pill-danger"
              disabled={deletingFile}
              onClick={() => void handleConfirmDeleteFile()}
            >
              {deletingFile ? "Deleting..." : "Delete File"}
            </button>
          </div>
        </Modal>
      </div>
    </>
  );
}
