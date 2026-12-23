import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import { MarkdownBody } from "./MarkdownBody";
import type {
  CreatePinPayload,
  Mission,
  PinItem,
  PinScope,
  Project,
  UpdatePinPayload,
  Worker,
} from "../api/types";

export type PinScopeTab = "room" | "project" | "global" | "all";

export interface PinDraft {
  readonly title: string;
  readonly body: string;
  readonly scope: PinScope;
  readonly project_id: string | null;
  readonly mission_id: string | null;
  readonly worker_id: string | null;
  readonly source_message_id: string | null;
  readonly source_sender?: string | undefined;
  readonly tags?: readonly string[];
  readonly include_in_agent_context?: boolean;
}

interface Props {
  readonly open: boolean;
  readonly openSeq?: number | undefined;
  readonly initialScopeTab?: PinScopeTab | undefined;
  readonly pins: readonly PinItem[];
  readonly projects: readonly Project[];
  readonly missions: readonly Mission[];
  readonly workersByMission: ReadonlyMap<string, readonly Worker[]>;
  readonly activeProject: Project | null;
  readonly activeMission: Mission | null;
  readonly activeWorker: Worker | null;
  readonly initialDraft: PinDraft | null;
  readonly onClearDraft: () => void;
  readonly onClose: () => void;
  readonly onCreatePin: (payload: CreatePinPayload) => Promise<void>;
  readonly onUpdatePin: (pinId: string, payload: UpdatePinPayload) => Promise<void>;
  readonly onDeletePin: (pinId: string) => Promise<void>;
}

export function isPinInRoom(
  pin: PinItem,
  missionId: string | null,
  workerId: string | null,
): boolean {
  if (!missionId) {
    return false;
  }
  if (workerId) {
    return (
      (pin.scope === "worker" && pin.worker_id === workerId) ||
      (pin.scope === "mission" && pin.mission_id === missionId)
    );
  }
  return (
    (pin.scope === "mission" || pin.scope === "worker") &&
    pin.mission_id === missionId
  );
}

export function isInheritedRoomPin(
  pin: PinItem,
  projectId: string | null,
  missionId: string | null,
): boolean {
  if (!missionId) {
    return false;
  }
  if (pin.scope === "global") {
    return true;
  }
  return pin.scope === "project" && projectId !== null && pin.project_id === projectId;
}

export function derivePinTitleFromMessage(body: string, senderName?: string): string {
  const firstLine = body
    .replace(/\r\n?/g, "\n")
    .split("\n")
    .map((line) =>
      line
        .trim()
        .replace(/^#+\s*/, "")
        .replace(/^[-*•]\s+/, "")
        .replace(/[`*_~]+/g, "")
        .trim(),
    )
    .find((line) => line.length > 0 && !line.startsWith("```"));
  if (firstLine && firstLine.length > 0) {
    return firstLine.length > 84 ? `${firstLine.slice(0, 81).trimEnd()}...` : firstLine;
  }
  return senderName ? `Pinned message from ${senderName}` : "Pinned chat message";
}

function buildPinSnippet(body: string): string {
  const lines = body
    .replace(/\r\n?/g, "\n")
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.length > 0 && !line.startsWith("```"));
  const joined = lines
    .join(" ")
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
    .replace(/^#+\s*/g, "")
    .replace(/(^|\s)#+\s+/g, " ")
    .replace(/[`*_~>]+/g, "")
    .replace(/\s+/g, " ")
    .trim();
  if (joined.length <= 160) {
    return joined;
  }
  return `${joined.slice(0, 157).trimEnd()}...`;
}

function parseTagsInput(raw: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const part of raw.split(/[,\s]+/)) {
    const clean = part.trim().replace(/^#+/, "").toLowerCase();
    if (clean.length > 0 && !seen.has(clean)) {
      seen.add(clean);
      out.push(clean);
    }
  }
  return out;
}

function formatPinTime(unixSecs: number): string {
  if (!unixSecs || unixSecs <= 0) {
    return "";
  }
  const d = new Date(unixSecs * 1000);
  const now = new Date();
  if (
    d.getFullYear() === now.getFullYear() &&
    d.getMonth() === now.getMonth() &&
    d.getDate() === now.getDate()
  ) {
    return d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  }
  return d.toLocaleDateString([], { month: "short", day: "numeric" });
}

async function copyTextToClipboard(text: string): Promise<boolean> {
  if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
    }
  }
  if (typeof document !== "undefined") {
    const area = document.createElement("textarea");
    area.value = text;
    area.style.position = "fixed";
    area.style.opacity = "0";
    document.body.appendChild(area);
    area.select();
    try {
      document.execCommand("copy");
      return true;
    } catch {
      return false;
    } finally {
      document.body.removeChild(area);
    }
  }
  return false;
}

export function PinIcon({ size = 14, className }: { readonly size?: number; readonly className?: string }) {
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
        d="M5.5 2.5h5l-.6 3.6 2 2v1.2H8.6v4.2l-.6.8-.6-.8V9.3H4.1V8.1l2-2-.6-3.6Z"
        stroke="currentColor"
        strokeWidth="1.25"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function ChevronIcon({ expanded }: { readonly expanded: boolean }) {
  return (
    <svg
      className={`pin-row-chevron ${expanded ? "pin-row-chevron-open" : ""}`}
      viewBox="0 0 12 12"
      width="11"
      height="11"
      fill="none"
      aria-hidden="true"
    >
      <path
        d="M4.25 2.5L7.75 6L4.25 9.5"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function CopyIcon({ copied }: { readonly copied: boolean }) {
  if (copied) {
    return (
      <svg viewBox="0 0 14 14" width="12" height="12" fill="none" aria-hidden="true">
        <path
          d="M2.8 7.4L5.6 10.2L11.2 4.2"
          stroke="currentColor"
          strokeWidth="1.5"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </svg>
    );
  }
  return (
    <svg viewBox="0 0 14 14" width="12" height="12" fill="none" aria-hidden="true">
      <rect
        x="4.5"
        y="4.5"
        width="7.2"
        height="7.5"
        rx="1.4"
        stroke="currentColor"
        strokeWidth="1.2"
      />
      <path
        d="M9.5 4.5V3.4A1.2 1.2 0 0 0 8.3 2.2H3.4A1.2 1.2 0 0 0 2.2 3.4V8.3A1.2 1.2 0 0 0 3.4 9.5H4.5"
        stroke="currentColor"
        strokeWidth="1.2"
      />
    </svg>
  );
}

function EditIcon() {
  return (
    <svg viewBox="0 0 14 14" width="12" height="12" fill="none" aria-hidden="true">
      <path
        d="M9.6 2.3L11.7 4.4L5.2 10.9L2.5 11.5L3.1 8.8L9.6 2.3Z"
        stroke="currentColor"
        strokeWidth="1.2"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function TrashIcon() {
  return (
    <svg viewBox="0 0 14 14" width="12" height="12" fill="none" aria-hidden="true">
      <path
        d="M2.5 4H11.5M5.3 4V2.9C5.3 2.5 5.6 2.2 6 2.2H8C8.4 2.2 8.7 2.5 8.7 2.9V4M4 4L4.6 11.2C4.6 11.6 5 12 5.4 12H8.6C9 12 9.4 11.6 9.4 11.2L10 4"
        stroke="currentColor"
        strokeWidth="1.2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

export function PinsPanel({
  open,
  openSeq = 0,
  initialScopeTab,
  pins,
  projects,
  missions,
  workersByMission,
  activeProject,
  activeMission,
  activeWorker,
  initialDraft,
  onClearDraft,
  onClose,
  onCreatePin,
  onUpdatePin,
  onDeletePin,
}: Props) {
  const [searchQuery, setSearchQuery] = useState("");
  const [scopeTab, setScopeTab] = useState<PinScopeTab>("all");
  const [selectedTag, setSelectedTag] = useState<string | null>(null);
  const [inheritedOverride, setInheritedOverride] = useState<boolean | null>(null);

  const [creating, setCreating] = useState(false);
  const [formTitle, setFormTitle] = useState("");
  const [formBody, setFormBody] = useState("");
  const [formScope, setFormScope] = useState<PinScope>("global");
  const [formProjectId, setFormProjectId] = useState<string>("");
  const [formMissionId, setFormMissionId] = useState<string>("");
  const [formWorkerId, setFormWorkerId] = useState<string>("");
  const [formTags, setFormTags] = useState("");
  const [formShareCtx, setFormShareCtx] = useState(false);
  const [formSourceMsgId, setFormSourceMsgId] = useState<string | null>(null);
  const [formSourceSender, setFormSourceSender] = useState<string | undefined>(undefined);
  const [savingNew, setSavingNew] = useState(false);
  const [createErr, setCreateErr] = useState<string | null>(null);

  const [editingPinId, setEditingPinId] = useState<string | null>(null);
  const [editTitle, setEditTitle] = useState("");
  const [editBody, setEditBody] = useState("");
  const [editScope, setEditScope] = useState<PinScope>("global");
  const [editProjectId, setEditProjectId] = useState("");
  const [editMissionId, setEditMissionId] = useState("");
  const [editWorkerId, setEditWorkerId] = useState("");
  const [editTags, setEditTags] = useState("");
  const [editShareCtx, setEditShareCtx] = useState(false);
  const [savingEdit, setSavingEdit] = useState(false);
  const [editErr, setEditErr] = useState<string | null>(null);

  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [expandedIds, setExpandedIds] = useState<Readonly<Record<string, boolean>>>({});

  const titleInputRef = useRef<HTMLInputElement | null>(null);
  const lastAppliedOpenKeyRef = useRef("");

  const activeProjectId = activeProject?.id ?? null;
  const activeMissionId = activeMission?.id ?? null;
  const activeWorkerId = activeWorker?.id ?? null;
  const hasInitialDraft = initialDraft !== null;

  const projectById = useMemo(() => new Map(projects.map((p) => [p.id, p])), [projects]);
  const missionById = useMemo(() => new Map(missions.map((m) => [m.id, m])), [missions]);
  const workerById = useMemo(() => {
    const map = new Map<string, Worker>();
    for (const list of workersByMission.values()) {
      for (const w of list) {
        map.set(w.id, w);
      }
    }
    return map;
  }, [workersByMission]);

  useEffect(() => {
    if (!open) {
      lastAppliedOpenKeyRef.current = "";
      return;
    }
    const openKey = `${openSeq}:${activeMissionId ?? ""}:${activeWorkerId ?? ""}`;
    // why: apply initial scope only when the modal opens or room switches so background polling never resets user edits or tab selection
    if (lastAppliedOpenKeyRef.current === openKey) {
      return;
    }
    lastAppliedOpenKeyRef.current = openKey;
    const requested = initialScopeTab ?? (activeMissionId ? "room" : "global");
    const resolved: PinScopeTab =
      requested === "room" && !activeMissionId
        ? "global"
        : requested === "project" && !activeProjectId
          ? activeMissionId
            ? "room"
            : "global"
          : requested;
    setScopeTab(resolved);
    setSelectedTag(null);
    setConfirmDeleteId(null);
    setInheritedOverride(null);
    setExpandedIds({});
    if (!hasInitialDraft) {
      setCreating(false);
      setEditingPinId(null);
      setCreateErr(null);
      setEditErr(null);
    }
  }, [open, openSeq, initialScopeTab, activeMissionId, activeProjectId, activeWorkerId, hasInitialDraft]);

  useEffect(() => {
    if (!open || !initialDraft) {
      return;
    }
    setCreating(true);
    setEditingPinId(null);
    setCreateErr(null);
    setFormTitle(initialDraft.title);
    setFormBody(initialDraft.body);
    setFormScope(initialDraft.scope);
    setFormProjectId(initialDraft.project_id ?? activeProject?.id ?? projects[0]?.id ?? "");
    setFormMissionId(initialDraft.mission_id ?? activeMission?.id ?? missions[0]?.id ?? "");
    setFormWorkerId(initialDraft.worker_id ?? activeWorker?.id ?? "");
    setFormTags((initialDraft.tags ?? []).join(", "));
    setFormShareCtx(Boolean(initialDraft.include_in_agent_context));
    setFormSourceMsgId(initialDraft.source_message_id);
    setFormSourceSender(initialDraft.source_sender);
    onClearDraft();
    window.requestAnimationFrame(() => titleInputRef.current?.focus());
  }, [open, initialDraft, activeProject, activeMission, activeWorker, projects, missions, onClearDraft]);

  useEffect(() => {
    if (!open) {
      return;
    }
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        if (creating) {
          setCreating(false);
          setCreateErr(null);
        } else if (editingPinId) {
          setEditingPinId(null);
          setEditErr(null);
        } else if (confirmDeleteId) {
          setConfirmDeleteId(null);
        } else {
          onClose();
        }
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, creating, editingPinId, confirmDeleteId, onClose]);

  const tabCounts = useMemo(() => {
    let room = 0;
    let project = 0;
    let global = 0;
    for (const pin of pins) {
      if (isPinInRoom(pin, activeMissionId, activeWorkerId)) {
        room += 1;
      }
      if (activeProjectId && pin.scope === "project" && pin.project_id === activeProjectId) {
        project += 1;
      }
      if (pin.scope === "global") {
        global += 1;
      }
    }
    return {
      room,
      project,
      global,
      all: pins.length,
    };
  }, [pins, activeMissionId, activeWorkerId, activeProjectId]);

  const allTags = useMemo(() => {
    const counts = new Map<string, number>();
    for (const pin of pins) {
      const inCurrentScope =
        scopeTab === "all" ||
        (scopeTab === "global" && pin.scope === "global") ||
        (scopeTab === "project" &&
          activeProjectId !== null &&
          pin.scope === "project" &&
          pin.project_id === activeProjectId) ||
        (scopeTab === "room" &&
          (isPinInRoom(pin, activeMissionId, activeWorkerId) ||
            isInheritedRoomPin(pin, activeProjectId, activeMissionId)));
      if (!inCurrentScope) {
        continue;
      }
      for (const t of pin.tags) {
        counts.set(t, (counts.get(t) ?? 0) + 1);
      }
    }
    if (selectedTag && !counts.has(selectedTag)) {
      counts.set(selectedTag, 0);
    }
    return Array.from(counts.entries())
      .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
      .map(([tag]) => tag);
  }, [pins, scopeTab, activeProjectId, activeMissionId, activeWorkerId, selectedTag]);

  const matchesSearchAndTag = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return (pin: PinItem): boolean => {
      if (selectedTag && !pin.tags.includes(selectedTag)) {
        return false;
      }
      if (q.length > 0) {
        const hay = `${pin.title}\n${pin.body}\n${pin.tags.join(" ")}`.toLowerCase();
        if (!hay.includes(q)) {
          return false;
        }
      }
      return true;
    };
  }, [searchQuery, selectedTag]);

  const filteredPins = useMemo(() => {
    const list = pins.filter((pin) => {
      if (scopeTab === "room") {
        if (!isPinInRoom(pin, activeMissionId, activeWorkerId)) {
          return false;
        }
      } else if (scopeTab === "global") {
        if (pin.scope !== "global") {
          return false;
        }
      } else if (scopeTab === "project") {
        if (!activeProjectId || pin.scope !== "project" || pin.project_id !== activeProjectId) {
          return false;
        }
      }
      return matchesSearchAndTag(pin);
    });
    if (scopeTab === "room") {
      return [...list].sort((a, b) => {
        const aDirect = activeWorkerId
          ? a.scope === "worker" && a.worker_id === activeWorkerId
          : a.scope === "mission";
        const bDirect = activeWorkerId
          ? b.scope === "worker" && b.worker_id === activeWorkerId
          : b.scope === "mission";
        if (aDirect !== bDirect) {
          return aDirect ? -1 : 1;
        }
        return b.updated_at - a.updated_at;
      });
    }
    return list;
  }, [pins, scopeTab, activeMissionId, activeWorkerId, activeProjectId, matchesSearchAndTag]);

  const inheritedRoomPins = useMemo(() => {
    if (scopeTab !== "room" || !activeMissionId) {
      return [] as readonly PinItem[];
    }
    return pins
      .filter(
        (pin) =>
          isInheritedRoomPin(pin, activeProjectId, activeMissionId) && matchesSearchAndTag(pin),
      )
      .sort((a, b) => {
        if (a.scope !== b.scope) {
          return a.scope === "project" ? -1 : 1;
        }
        return b.updated_at - a.updated_at;
      });
  }, [pins, scopeTab, activeMissionId, activeProjectId, matchesSearchAndTag]);

  if (!open) {
    return null;
  }

  function resolveDefaultNewScope(): PinScope {
    if (scopeTab === "global") {
      return "global";
    }
    if (scopeTab === "project" && activeProject) {
      return "project";
    }
    if (activeWorker) {
      return "worker";
    }
    if (activeMission) {
      return "mission";
    }
    if (activeProject) {
      return "project";
    }
    return "global";
  }

  function openNewPinForm(forcedScope?: PinScope) {
    const nextScope = forcedScope ?? resolveDefaultNewScope();
    const nextMissionId = activeMission?.id ?? missions[0]?.id ?? "";
    const missionWorkers = nextMissionId ? (workersByMission.get(nextMissionId) ?? []) : [];
    setEditingPinId(null);
    setConfirmDeleteId(null);
    setCreateErr(null);
    setFormTitle("");
    setFormBody("");
    setFormScope(nextScope);
    setFormProjectId(activeProject?.id ?? projects[0]?.id ?? "");
    setFormMissionId(nextMissionId);
    setFormWorkerId(activeWorker?.id ?? missionWorkers[0]?.id ?? "");
    setFormTags("");
    setFormShareCtx(false);
    setFormSourceMsgId(null);
    setFormSourceSender(undefined);
    setCreating(true);
    window.requestAnimationFrame(() => titleInputRef.current?.focus());
  }

  function startEditPin(pin: PinItem) {
    setCreating(false);
    setConfirmDeleteId(null);
    setEditErr(null);
    setEditingPinId(pin.id);
    setEditTitle(pin.title);
    setEditBody(pin.body);
    setEditScope(pin.scope);
    setEditProjectId(pin.project_id ?? activeProject?.id ?? projects[0]?.id ?? "");
    setEditMissionId(pin.mission_id ?? activeMission?.id ?? missions[0]?.id ?? "");
    setEditWorkerId(pin.worker_id ?? activeWorker?.id ?? "");
    setEditTags(pin.tags.join(", "));
    setEditShareCtx(pin.include_in_agent_context);
  }

  function resolveCompactScopeBadge(pin: PinItem): {
    readonly label: string;
    readonly title: string;
    readonly tone: "room" | "captain" | "project" | "global";
  } {
    switch (pin.scope) {
      case "global":
        return { label: "Global", title: "Global (everywhere)", tone: "global" };
      case "project": {
        const proj = pin.project_id ? projectById.get(pin.project_id) : undefined;
        return {
          label: "Project",
          title: proj ? `Project: ${proj.name}` : "Project",
          tone: "project",
        };
      }
      case "mission": {
        const m = pin.mission_id ? missionById.get(pin.mission_id) : undefined;
        const isCurrentCaptainRoom =
          activeMissionId !== null && activeWorkerId === null && pin.mission_id === activeMissionId;
        return {
          label: isCurrentCaptainRoom ? "Room" : "Captain",
          title: m ? `Captain: ${m.captain_name}` : "Captain",
          tone: isCurrentCaptainRoom ? "room" : "captain",
        };
      }
      case "worker": {
        const w = pin.worker_id ? workerById.get(pin.worker_id) : undefined;
        const isCurrentWorkerRoom = activeWorkerId !== null && pin.worker_id === activeWorkerId;
        return {
          label: isCurrentWorkerRoom ? "Room" : "Crewmate",
          title: w ? `Crewmate: ${w.name}` : "Crewmate",
          tone: isCurrentWorkerRoom ? "room" : "captain",
        };
      }
    }
  }

  function resolveFullScopeBadge(pin: PinItem): string {
    switch (pin.scope) {
      case "global":
        return "Global";
      case "project": {
        const proj = pin.project_id ? projectById.get(pin.project_id) : undefined;
        return proj ? `Project: ${proj.name}` : "Project";
      }
      case "mission": {
        const m = pin.mission_id ? missionById.get(pin.mission_id) : undefined;
        return m ? `Captain: ${m.captain_name}` : "Captain";
      }
      case "worker": {
        const w = pin.worker_id ? workerById.get(pin.worker_id) : undefined;
        return w ? `Crewmate: ${w.name}` : "Crewmate";
      }
    }
  }

  function buildScopeTargets(
    scope: PinScope,
    projectId: string,
    missionId: string,
    workerId: string,
  ): {
    readonly project_id: string | null;
    readonly mission_id: string | null;
    readonly worker_id: string | null;
  } | null {
    switch (scope) {
      case "global":
        return { project_id: null, mission_id: null, worker_id: null };
      case "project":
        if (!projectId) {
          return null;
        }
        return { project_id: projectId, mission_id: null, worker_id: null };
      case "mission":
        if (!missionId) {
          return null;
        }
        return { project_id: null, mission_id: missionId, worker_id: null };
      case "worker": {
        if (!workerId) {
          return null;
        }
        const worker = workerById.get(workerId);
        const resolvedMid = worker?.mission_id ?? missionId;
        if (!resolvedMid) {
          return null;
        }
        return { project_id: null, mission_id: resolvedMid, worker_id: workerId };
      }
    }
  }

  async function handleSubmitCreate(e: FormEvent) {
    e.preventDefault();
    if (savingNew) {
      return;
    }
    setCreateErr(null);
    const trimmedTitle = formTitle.trim();
    const trimmedBody = formBody.trim();
    if (!trimmedTitle) {
      setCreateErr("Enter a title for this pin.");
      return;
    }
    if (!trimmedBody && !formSourceMsgId) {
      setCreateErr("Enter content or code for this pin.");
      return;
    }
    const targets = buildScopeTargets(formScope, formProjectId, formMissionId, formWorkerId);
    if (!targets) {
      setCreateErr(`Select a target for ${formScope} scope.`);
      return;
    }
    setSavingNew(true);
    try {
      await onCreatePin({
        scope: formScope,
        project_id: targets.project_id,
        mission_id: targets.mission_id,
        worker_id: targets.worker_id,
        source_message_id: formSourceMsgId,
        title: trimmedTitle,
        body: trimmedBody.length > 0 ? formBody : null,
        tags: parseTagsInput(formTags),
        include_in_agent_context: formShareCtx,
      });
      setCreating(false);
      setFormSourceMsgId(null);
      setFormSourceSender(undefined);
      if (scopeTab !== "all") {
        if (formScope === "global" && scopeTab !== "global") {
          setScopeTab("global");
        } else if (
          formScope === "project" &&
          targets.project_id === activeProjectId &&
          scopeTab !== "project"
        ) {
          setScopeTab("project");
        } else if (
          (formScope === "mission" || formScope === "worker") &&
          activeMissionId !== null &&
          targets.mission_id === activeMissionId &&
          (!activeWorkerId || formScope === "mission" || targets.worker_id === activeWorkerId) &&
          scopeTab !== "room"
        ) {
          setScopeTab("room");
        }
      }
    } catch (eObj) {
      setCreateErr(eObj instanceof Error ? eObj.message : "Could not save pin.");
    } finally {
      setSavingNew(false);
    }
  }

  async function handleSubmitEdit(e: FormEvent, pinId: string) {
    e.preventDefault();
    if (savingEdit) {
      return;
    }
    setEditErr(null);
    const trimmedTitle = editTitle.trim();
    const trimmedBody = editBody.trim();
    if (!trimmedTitle || !trimmedBody) {
      setEditErr("Title and body cannot be empty.");
      return;
    }
    const targets = buildScopeTargets(editScope, editProjectId, editMissionId, editWorkerId);
    if (!targets) {
      setEditErr(`Select a target for ${editScope} scope.`);
      return;
    }
    setSavingEdit(true);
    try {
      await onUpdatePin(pinId, {
        title: trimmedTitle,
        body: editBody,
        scope: editScope,
        project_id: targets.project_id,
        mission_id: targets.mission_id,
        worker_id: targets.worker_id,
        tags: parseTagsInput(editTags),
        include_in_agent_context: editShareCtx,
      });
      setEditingPinId(null);
    } catch (eObj) {
      setEditErr(eObj instanceof Error ? eObj.message : "Could not update pin.");
    } finally {
      setSavingEdit(false);
    }
  }

  async function handleConfirmDelete(pinId: string) {
    if (deletingId) {
      return;
    }
    setDeletingId(pinId);
    try {
      await onDeletePin(pinId);
      setConfirmDeleteId(null);
    } finally {
      setDeletingId(null);
    }
  }

  async function handleCopyPin(pin: PinItem) {
    const ok = await copyTextToClipboard(pin.body);
    if (ok) {
      setCopiedId(pin.id);
      window.setTimeout(() => {
        setCopiedId((cur) => (cur === pin.id ? null : cur));
      }, 1600);
    }
  }

  function toggleRowExpand(pinId: string) {
    setExpandedIds((prev) => ({ ...prev, [pinId]: !prev[pinId] }));
  }

  function renderPinItem(pin: PinItem) {
    const isEditing = editingPinId === pin.id;
    const isExpanded = Boolean(expandedIds[pin.id]);
    const isConfirmingDelete = confirmDeleteId === pin.id;
    const isCopied = copiedId === pin.id;
    const compactScope = resolveCompactScopeBadge(pin);
    const snippet = buildPinSnippet(pin.body);
    const timeLabel = formatPinTime(pin.updated_at);

    if (isEditing) {
      return (
        <form
          key={pin.id}
          className="pin-form-card"
          onSubmit={(e) => void handleSubmitEdit(e, pin.id)}
        >
          <div className="pin-form-head">
            <span className="pin-form-heading">Edit Pin</span>
            <button
              type="button"
              className="pin-source-unlink"
              onClick={() => {
                setEditingPinId(null);
                setEditErr(null);
              }}
            >
              Cancel
            </button>
          </div>
          <div className="m-field">
            <label htmlFor={`pin-edit-title-${pin.id}`} className="m-label">
              Title
            </label>
            <input
              id={`pin-edit-title-${pin.id}`}
              className="m-input"
              value={editTitle}
              onChange={(e) => setEditTitle(e.target.value)}
              maxLength={200}
              required
            />
          </div>
          <div className="m-field">
            <label htmlFor={`pin-edit-body-${pin.id}`} className="m-label">
              Content
            </label>
            <textarea
              id={`pin-edit-body-${pin.id}`}
              className="m-input pin-form-textarea"
              value={editBody}
              onChange={(e) => setEditBody(e.target.value)}
              required
            />
          </div>
          <div className="pin-form-grid">
            <div className="m-field">
              <label htmlFor={`pin-edit-scope-${pin.id}`} className="m-label">
                Scope
              </label>
              <select
                id={`pin-edit-scope-${pin.id}`}
                className="m-input"
                value={editScope}
                onChange={(e) => setEditScope(e.target.value as PinScope)}
              >
                <option value="global">Global</option>
                <option value="project" disabled={projects.length === 0}>
                  Project
                </option>
                <option value="mission" disabled={missions.length === 0}>
                  Captain
                </option>
                <option value="worker" disabled={workerById.size === 0}>
                  Crewmate
                </option>
              </select>
            </div>
            {editScope === "project" && (
              <div className="m-field">
                <label htmlFor={`pin-edit-proj-${pin.id}`} className="m-label">
                  Project
                </label>
                <select
                  id={`pin-edit-proj-${pin.id}`}
                  className="m-input"
                  value={editProjectId}
                  onChange={(e) => setEditProjectId(e.target.value)}
                >
                  {projects.map((p) => (
                    <option key={p.id} value={p.id}>
                      {p.name}
                    </option>
                  ))}
                </select>
              </div>
            )}
            {editScope === "mission" && (
              <div className="m-field">
                <label htmlFor={`pin-edit-mission-${pin.id}`} className="m-label">
                  Captain
                </label>
                <select
                  id={`pin-edit-mission-${pin.id}`}
                  className="m-input"
                  value={editMissionId}
                  onChange={(e) => setEditMissionId(e.target.value)}
                >
                  {missions.map((m) => (
                    <option key={m.id} value={m.id}>
                      {m.captain_name}
                    </option>
                  ))}
                </select>
              </div>
            )}
            {editScope === "worker" && (
              <div className="m-field">
                <label htmlFor={`pin-edit-worker-${pin.id}`} className="m-label">
                  Crewmate
                </label>
                <select
                  id={`pin-edit-worker-${pin.id}`}
                  className="m-input"
                  value={editWorkerId}
                  onChange={(e) => {
                    const wid = e.target.value;
                    setEditWorkerId(wid);
                    const w = workerById.get(wid);
                    if (w) {
                      setEditMissionId(w.mission_id);
                    }
                  }}
                >
                  {(editMissionWorkers.length > 0
                    ? editMissionWorkers
                    : Array.from(workerById.values())
                  ).map((w) => (
                    <option key={w.id} value={w.id}>
                      {w.name}
                    </option>
                  ))}
                </select>
              </div>
            )}
            {editScope === "global" && (
              <div className="m-field">
                <label htmlFor={`pin-edit-tags-${pin.id}`} className="m-label">
                  Tags
                </label>
                <input
                  id={`pin-edit-tags-${pin.id}`}
                  className="m-input"
                  value={editTags}
                  onChange={(e) => setEditTags(e.target.value)}
                />
              </div>
            )}
          </div>
          {editScope !== "global" && (
            <div className="m-field">
              <label htmlFor={`pin-edit-tags-sub-${pin.id}`} className="m-label">
                Tags
              </label>
              <input
                id={`pin-edit-tags-sub-${pin.id}`}
                className="m-input"
                value={editTags}
                onChange={(e) => setEditTags(e.target.value)}
              />
            </div>
          )}
          <label className="pin-context-toggle">
            <input
              type="checkbox"
              checked={editShareCtx}
              onChange={(e) => setEditShareCtx(e.target.checked)}
            />
            <span>
              <span className="pin-context-toggle-title">Share with agents</span>
              <span className="pin-context-toggle-sub">
                Inject into matching Captain and crewmate prompts.
              </span>
            </span>
          </label>
          {editErr && <div className="m-banner m-banner-err">{editErr}</div>}
          <div className="pin-form-actions">
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              disabled={savingEdit}
              onClick={() => {
                setEditingPinId(null);
                setEditErr(null);
              }}
            >
              Cancel
            </button>
            <button
              type="submit"
              className="btn-pill btn-pill-accent"
              disabled={savingEdit}
            >
              {savingEdit ? "Saving..." : "Save changes"}
            </button>
          </div>
        </form>
      );
    }

    return (
      <article
        key={pin.id}
        className={`pin-row ${isExpanded ? "pin-row-expanded" : ""}`}
        data-pin-id={pin.id}
        data-pin-expanded={isExpanded ? "1" : "0"}
      >
        <div className="pin-row-summary">
          <button
            type="button"
            className="pin-row-toggle"
            aria-expanded={isExpanded}
            onClick={() => toggleRowExpand(pin.id)}
          >
            <ChevronIcon expanded={isExpanded} />
            <span className="pin-row-main">
              <span className="pin-row-line1">
                <span className="pin-row-title">{pin.title}</span>
                {pin.include_in_agent_context && (
                  <span
                    className="pin-row-ctx-dot"
                    title="Shared with agents"
                    aria-label="Shared with agents"
                  />
                )}
              </span>
              {!isExpanded && snippet.length > 0 && (
                <span className="pin-row-snippet">{snippet}</span>
              )}
            </span>
            <span className="pin-row-meta">
              <span
                className={`pin-scope-pill pin-scope-pill-${compactScope.tone}`}
                title={compactScope.title}
              >
                {compactScope.label}
              </span>
              {timeLabel && <span className="pin-row-time">{timeLabel}</span>}
            </span>
          </button>

          {!isExpanded && (
            <div className="pin-row-quick-actions">
              {isConfirmingDelete ? (
                <div className="pin-inline-confirm">
                  <button
                    type="button"
                    className="pin-action-btn pin-action-btn-danger"
                    disabled={deletingId === pin.id}
                    onClick={() => void handleConfirmDelete(pin.id)}
                  >
                    {deletingId === pin.id ? "..." : "Delete"}
                  </button>
                  <button
                    type="button"
                    className="pin-action-btn"
                    disabled={deletingId === pin.id}
                    onClick={() => setConfirmDeleteId(null)}
                  >
                    Cancel
                  </button>
                </div>
              ) : (
                <>
                  <button
                    type="button"
                    className={`pin-icon-btn ${isCopied ? "pin-icon-btn-copied" : ""}`}
                    onClick={() => void handleCopyPin(pin)}
                    aria-label={`Copy ${pin.title}`}
                    title={isCopied ? "Copied!" : "Copy pin content"}
                  >
                    <CopyIcon copied={isCopied} />
                  </button>
                  <button
                    type="button"
                    className="pin-icon-btn"
                    onClick={() => startEditPin(pin)}
                    aria-label={`Edit ${pin.title}`}
                    title="Edit pin"
                  >
                    <EditIcon />
                  </button>
                  <button
                    type="button"
                    className="pin-icon-btn pin-icon-btn-danger"
                    onClick={() => setConfirmDeleteId(pin.id)}
                    aria-label={`Delete ${pin.title}`}
                    title="Delete pin"
                  >
                    <TrashIcon />
                  </button>
                </>
              )}
            </div>
          )}
        </div>

        {isExpanded && (
          <div className="pin-row-detail">
            <div className="pin-detail-body">
              <MarkdownBody text={pin.body} />
            </div>

            <div className="pin-detail-meta">
              <span
                className={`pin-badge ${
                  pin.scope === "global" ? "pin-badge-global" : "pin-badge-accent"
                }`}
              >
                {resolveFullScopeBadge(pin)}
              </span>
              {pin.include_in_agent_context && (
                <span
                  className="pin-badge pin-badge-ctx"
                  title="Injected into matching agent prompts"
                >
                  Shared with agents
                </span>
              )}
              {pin.source_message_id && (
                <span
                  className="pin-badge pin-badge-source"
                  title={`Pinned from chat message ${pin.source_message_id}`}
                >
                  From chat
                </span>
              )}
              {pin.tags.map((tag) => (
                <button
                  key={tag}
                  type="button"
                  className={`pins-tag-chip ${selectedTag === tag ? "pins-tag-chip-active" : ""}`}
                  onClick={() => setSelectedTag(selectedTag === tag ? null : tag)}
                >
                  #{tag}
                </button>
              ))}
            </div>

            <div className="pin-detail-footer">
              <span className="pin-card-meta">
                {timeLabel}
                {pin.pinned_by ? ` · ${pin.pinned_by}` : ""}
              </span>
              <div className="pin-card-actions">
                <button
                  type="button"
                  className={`pin-action-btn ${isCopied ? "pin-action-btn-copied" : ""}`}
                  onClick={() => void handleCopyPin(pin)}
                >
                  {isCopied ? "Copied!" : "Copy"}
                </button>
                <button
                  type="button"
                  className="pin-action-btn"
                  onClick={() => startEditPin(pin)}
                >
                  Edit
                </button>
                {isConfirmingDelete ? (
                  <>
                    <button
                      type="button"
                      className="pin-action-btn pin-action-btn-danger"
                      disabled={deletingId === pin.id}
                      onClick={() => void handleConfirmDelete(pin.id)}
                    >
                      {deletingId === pin.id ? "Deleting..." : "Confirm"}
                    </button>
                    <button
                      type="button"
                      className="pin-action-btn"
                      disabled={deletingId === pin.id}
                      onClick={() => setConfirmDeleteId(null)}
                    >
                      Cancel
                    </button>
                  </>
                ) : (
                  <button
                    type="button"
                    className="pin-action-btn"
                    onClick={() => setConfirmDeleteId(pin.id)}
                  >
                    Delete
                  </button>
                )}
              </div>
            </div>
          </div>
        )}
      </article>
    );
  }

  const formMissionWorkers = formMissionId ? (workersByMission.get(formMissionId) ?? []) : [];
  const editMissionWorkers = editMissionId ? (workersByMission.get(editMissionId) ?? []) : [];
  const activeRoomName = activeWorker?.name ?? activeMission?.captain_name ?? null;
  const hasActiveFilter = searchQuery.trim().length > 0 || selectedTag !== null;
  const inheritedVisible =
    scopeTab === "room" &&
    inheritedRoomPins.length > 0 &&
    (inheritedOverride !== null
      ? inheritedOverride
      : hasActiveFilter || filteredPins.length === 0);

  return (
    <div
      className="pins-backdrop"
      role="presentation"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) {
          onClose();
        }
      }}
    >
      <section
        className="pins-modal"
        role="dialog"
        aria-modal="true"
        aria-label="Helmroom Pins"
        data-pins-panel
      >
        <header className="pins-header">
          <div className="pins-header-title">
            <PinIcon size={15} className="pins-header-icon" />
            <h2>Pins</h2>
            {activeRoomName && scopeTab === "room" ? (
              <span className="pins-header-room-tag" title={`Scoped to ${activeRoomName}`}>
                {activeRoomName}
              </span>
            ) : (
              <span className="pins-header-count">{pins.length}</span>
            )}
          </div>
          <div className="pins-header-actions">
            <button
              type="button"
              className="btn-pill btn-pill-accent"
              data-action="new-pin"
              onClick={() => openNewPinForm()}
            >
              + New Pin
            </button>
            <button
              type="button"
              className="pins-close-btn"
              onClick={onClose}
              aria-label="Close Pins"
              title="Close (Esc)"
            >
              ×
            </button>
          </div>
        </header>

        <div className="pins-filters">
          <div className="pins-toolbar-row">
            <div className="pins-scope-tabs" role="tablist" aria-label="Filter pins by scope">
              {activeMission && (
                <button
                  type="button"
                  role="tab"
                  aria-selected={scopeTab === "room"}
                  data-pins-tab="room"
                  className={`pins-scope-tab ${scopeTab === "room" ? "pins-scope-tab-active" : ""}`}
                  onClick={() => setScopeTab("room")}
                  title={`Pins scoped to ${activeRoomName ?? "this room"}`}
                >
                  <span>This Room</span>
                  <span className="pins-tab-count mono">{tabCounts.room}</span>
                </button>
              )}
              <button
                type="button"
                role="tab"
                aria-selected={scopeTab === "project"}
                data-pins-tab="project"
                disabled={!activeProject}
                className={`pins-scope-tab ${scopeTab === "project" ? "pins-scope-tab-active" : ""}`}
                onClick={() => setScopeTab("project")}
                title={
                  activeProject
                    ? `Pins scoped to project ${activeProject.name}`
                    : "Select a Captain in a project to filter by project"
                }
              >
                <span>Project</span>
                <span className="pins-tab-count mono">{tabCounts.project}</span>
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={scopeTab === "global"}
                data-pins-tab="global"
                className={`pins-scope-tab ${scopeTab === "global" ? "pins-scope-tab-active" : ""}`}
                onClick={() => setScopeTab("global")}
              >
                <span>Global</span>
                <span className="pins-tab-count mono">{tabCounts.global}</span>
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={scopeTab === "all"}
                data-pins-tab="all"
                className={`pins-scope-tab ${scopeTab === "all" ? "pins-scope-tab-active" : ""}`}
                onClick={() => setScopeTab("all")}
              >
                <span>All</span>
                <span className="pins-tab-count mono">{tabCounts.all}</span>
              </button>
            </div>

            <div className="pins-search-wrap">
              <svg
                className="pins-search-icon"
                viewBox="0 0 16 16"
                width="13"
                height="13"
                fill="none"
                aria-hidden="true"
              >
                <circle cx="7" cy="7" r="4.8" stroke="currentColor" strokeWidth="1.4" />
                <path
                  d="M10.7 10.7L14 14"
                  stroke="currentColor"
                  strokeWidth="1.4"
                  strokeLinecap="round"
                />
              </svg>
              <input
                type="search"
                className="m-input pins-search-input"
                placeholder="Search pins..."
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                aria-label="Search pins"
              />
              {searchQuery.length > 0 && (
                <button
                  type="button"
                  className="pins-search-clear"
                  onClick={() => setSearchQuery("")}
                  aria-label="Clear search"
                >
                  ×
                </button>
              )}
            </div>
          </div>

          {allTags.length > 0 && (
            <div className="pins-tag-bar" aria-label="Filter by tag">
              {allTags.map((tag) => {
                const active = selectedTag === tag;
                return (
                  <button
                    key={tag}
                    type="button"
                    className={`pins-tag-chip ${active ? "pins-tag-chip-active" : ""}`}
                    onClick={() => setSelectedTag(active ? null : tag)}
                  >
                    #{tag}
                  </button>
                );
              })}
            </div>
          )}
        </div>

        <div className="pins-body">
          {creating && (
            <form
              className="pin-form-card"
              data-pin-create-form
              onSubmit={(e) => void handleSubmitCreate(e)}
            >
              <div className="pin-form-head">
                <span className="pin-form-heading">
                  {formSourceMsgId ? "Pin chat message" : "New Pin"}
                </span>
                <button
                  type="button"
                  className="pin-source-unlink"
                  onClick={() => {
                    setCreating(false);
                    setCreateErr(null);
                  }}
                >
                  Cancel
                </button>
              </div>

              {formSourceMsgId && (
                <div className="pin-source-banner">
                  <span>
                    Linked to chat message{formSourceSender ? ` from ${formSourceSender}` : ""}
                  </span>
                  <button
                    type="button"
                    className="pin-source-unlink"
                    onClick={() => {
                      setFormSourceMsgId(null);
                      setFormSourceSender(undefined);
                    }}
                  >
                    Detach
                  </button>
                </div>
              )}

              <div className="m-field">
                <label htmlFor="pin-new-title" className="m-label">
                  Title
                </label>
                <input
                  id="pin-new-title"
                  ref={titleInputRef}
                  className="m-input"
                  value={formTitle}
                  onChange={(e) => setFormTitle(e.target.value)}
                  maxLength={200}
                  placeholder="e.g. Production deploy command"
                  required
                />
              </div>

              <div className="m-field">
                <label htmlFor="pin-new-body" className="m-label">
                  Content (Markdown or code)
                </label>
                <textarea
                  id="pin-new-body"
                  className="m-input pin-form-textarea"
                  value={formBody}
                  onChange={(e) => setFormBody(e.target.value)}
                  placeholder="Paste a command, snippet, checklist, or reference note..."
                  required={!formSourceMsgId}
                />
              </div>

              <div className="pin-form-grid">
                <div className="m-field">
                  <label htmlFor="pin-new-scope" className="m-label">
                    Scope
                  </label>
                  <select
                    id="pin-new-scope"
                    className="m-input"
                    value={formScope}
                    onChange={(e) => {
                      const next = e.target.value as PinScope;
                      setFormScope(next);
                      if (next === "project" && !formProjectId) {
                        setFormProjectId(activeProject?.id ?? projects[0]?.id ?? "");
                      }
                      if (next === "mission" && !formMissionId) {
                        setFormMissionId(activeMission?.id ?? missions[0]?.id ?? "");
                      }
                      if (next === "worker") {
                        const mid = formMissionId || activeMission?.id || missions[0]?.id || "";
                        setFormMissionId(mid);
                        if (!formWorkerId) {
                          const list = mid ? (workersByMission.get(mid) ?? []) : [];
                          setFormWorkerId(activeWorker?.id ?? list[0]?.id ?? "");
                        }
                      }
                    }}
                  >
                    <option value="global">Global (everywhere)</option>
                    <option value="project" disabled={projects.length === 0}>
                      Project
                    </option>
                    <option value="mission" disabled={missions.length === 0}>
                      Captain
                    </option>
                    <option value="worker" disabled={workerById.size === 0}>
                      Crewmate
                    </option>
                  </select>
                </div>

                {formScope === "project" && (
                  <div className="m-field">
                    <label htmlFor="pin-new-project" className="m-label">
                      Project
                    </label>
                    <select
                      id="pin-new-project"
                      className="m-input"
                      value={formProjectId}
                      onChange={(e) => setFormProjectId(e.target.value)}
                    >
                      {projects.map((p) => (
                        <option key={p.id} value={p.id}>
                          {p.name}
                        </option>
                      ))}
                    </select>
                  </div>
                )}

                {formScope === "mission" && (
                  <div className="m-field">
                    <label htmlFor="pin-new-mission" className="m-label">
                      Captain
                    </label>
                    <select
                      id="pin-new-mission"
                      className="m-input"
                      value={formMissionId}
                      onChange={(e) => setFormMissionId(e.target.value)}
                    >
                      {missions.map((m) => (
                        <option key={m.id} value={m.id}>
                          {m.captain_name}
                        </option>
                      ))}
                    </select>
                  </div>
                )}

                {formScope === "worker" && (
                  <div className="m-field">
                    <label htmlFor="pin-new-worker" className="m-label">
                      Crewmate
                    </label>
                    <select
                      id="pin-new-worker"
                      className="m-input"
                      value={formWorkerId}
                      onChange={(e) => {
                        const wid = e.target.value;
                        setFormWorkerId(wid);
                        const w = workerById.get(wid);
                        if (w) {
                          setFormMissionId(w.mission_id);
                        }
                      }}
                    >
                      {(formMissionWorkers.length > 0
                        ? formMissionWorkers
                        : Array.from(workerById.values())
                      ).map((w) => (
                        <option key={w.id} value={w.id}>
                          {w.name}
                        </option>
                      ))}
                    </select>
                  </div>
                )}

                {formScope === "global" && (
                  <div className="m-field">
                    <label htmlFor="pin-new-tags" className="m-label">
                      Tags
                    </label>
                    <input
                      id="pin-new-tags"
                      className="m-input"
                      value={formTags}
                      onChange={(e) => setFormTags(e.target.value)}
                      placeholder="ops, deploy, ci"
                    />
                  </div>
                )}
              </div>

              {formScope !== "global" && (
                <div className="m-field">
                  <label htmlFor="pin-new-tags-sub" className="m-label">
                    Tags
                  </label>
                  <input
                    id="pin-new-tags-sub"
                    className="m-input"
                    value={formTags}
                    onChange={(e) => setFormTags(e.target.value)}
                    placeholder="ops, deploy, ci"
                  />
                </div>
              )}

              <label className="pin-context-toggle">
                <input
                  type="checkbox"
                  checked={formShareCtx}
                  onChange={(e) => setFormShareCtx(e.target.checked)}
                />
                <span>
                  <span className="pin-context-toggle-title">Share with agents</span>
                  <span className="pin-context-toggle-sub">
                    Automatically include this note in matching Captain and crewmate prompts.
                  </span>
                </span>
              </label>

              {createErr && <div className="m-banner m-banner-err">{createErr}</div>}

              <div className="pin-form-actions">
                <button
                  type="button"
                  className="btn-pill btn-pill-ghost"
                  disabled={savingNew}
                  onClick={() => {
                    setCreating(false);
                    setCreateErr(null);
                  }}
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  className="btn-pill btn-pill-accent"
                  disabled={savingNew}
                >
                  {savingNew ? "Saving..." : "Save Pin"}
                </button>
              </div>
            </form>
          )}

          {filteredPins.length === 0 ? (
            <div className={`pins-empty ${inheritedRoomPins.length > 0 ? "pins-empty-compact" : ""}`}>
              <PinIcon size={20} className="pins-header-icon" />
              <p className="pins-empty-title">
                {scopeTab === "room" && !hasActiveFilter
                  ? `No pins in ${activeRoomName ?? "this room"} yet`
                  : pins.length === 0
                    ? "No pins yet"
                    : "No matching pins"}
              </p>
              <p className="pins-empty-sub">
                {scopeTab === "room" && !hasActiveFilter
                  ? "Save commands, checklists, or pin chat messages directly to this room."
                  : pins.length === 0
                    ? "Save commands, snippets, checklists, or pin any chat message so you never dig through history again."
                    : "Try clearing your search query, scope tab, or tag filter."}
              </p>
              {!creating && (!hasActiveFilter || pins.length === 0) && (
                <button
                  type="button"
                  className="btn-pill btn-pill-accent"
                  onClick={() => openNewPinForm()}
                >
                  {scopeTab === "room" ? "+ Pin to this room" : "+ Create your first pin"}
                </button>
              )}
            </div>
          ) : (
            <div className="pins-list">
              {filteredPins.map((pin) => renderPinItem(pin))}
            </div>
          )}

          {scopeTab === "room" && inheritedRoomPins.length > 0 && (
            <div className="pins-inherited-section">
              <button
                type="button"
                className="pins-inherited-toggle"
                aria-expanded={inheritedVisible}
                onClick={() => setInheritedOverride(!inheritedVisible)}
              >
                <ChevronIcon expanded={inheritedVisible} />
                <span>Inherited from Project &amp; Global</span>
                <span className="pins-tab-count mono">{inheritedRoomPins.length}</span>
              </button>
              {inheritedVisible && (
                <div className="pins-list pins-list-inherited">
                  {inheritedRoomPins.map((pin) => renderPinItem(pin))}
                </div>
              )}
            </div>
          )}
        </div>
      </section>
    </div>
  );
}
