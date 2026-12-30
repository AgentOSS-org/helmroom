import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type RefObject,
} from "react";
import { classifyPinAuthor } from "../lib/pinAuthor";
import { PanelLeftIcon } from "./Avatars";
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

export type PinsPanelMode = "page" | "modal";

type PageScopeTab = "all" | PinScope;
type RoomTab = "room" | "project";
type VisibilityFilter = "all" | "captain_only" | "crewmates" | "in_prompt";

const PAGE_SCOPE_LABELS: Readonly<Record<PageScopeTab, string>> = {
  all: "All",
  mission: "Captain",
  project: "Project",
  global: "Global",
  worker: "Crewmate",
};

const VISIBILITY_FILTERS: readonly { readonly id: VisibilityFilter; readonly label: string }[] = [
  { id: "all", label: "All" },
  { id: "captain_only", label: "Captain only" },
  { id: "crewmates", label: "Crewmates visible" },
  { id: "in_prompt", label: "In prompt" },
];

const FOCUSABLE_SELECTOR =
  'button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), a[href], [tabindex]:not([tabindex="-1"])';

export interface PinDraft {
  readonly title: string;
  readonly body: string;
  readonly scope: PinScope;
  readonly project_id: string | null;
  readonly mission_id: string | null;
  readonly worker_id: string | null;
  readonly source_message_id: string | null;
  readonly source_sender?: string | undefined;
}

interface Props {
  readonly mode?: PinsPanelMode;
  readonly leftRailCollapsed?: boolean;
  readonly onExpandLeftRail?: () => void;
  readonly onExpandToFullPage?: () => void;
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

interface PinFormState {
  readonly title: string;
  readonly body: string;
  readonly scope: PinScope;
  readonly projectId: string;
  readonly missionId: string;
  readonly workerId: string;
  readonly tags: string;
  readonly shareCtx: boolean;
  readonly visibleToCrewmates: boolean;
  readonly visibilityTouched: boolean;
  readonly sourceMessageId: string | null;
  readonly sourceSender: string | undefined;
}

function defaultVisibilityForScope(scope: PinScope): boolean {
  return scope !== "mission";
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

function matchesVisibility(pin: PinItem, filter: VisibilityFilter): boolean {
  switch (filter) {
    case "all":
      return true;
    case "captain_only":
      return pin.scope !== "worker" && !pin.visible_to_crewmates;
    case "crewmates":
      return pin.scope === "worker" || pin.visible_to_crewmates;
    case "in_prompt":
      return pin.include_in_agent_context;
  }
}

function resolveVisibilityBadge(pin: PinItem): {
  readonly label: string;
  readonly title: string;
  readonly tone: "captain" | "crew";
} {
  if (pin.scope === "worker") {
    return {
      label: "1 crewmate",
      title: "Visible to the Captain and this crewmate",
      tone: "crew",
    };
  }
  return pin.visible_to_crewmates
    ? { label: "Crewmates", title: "Visible to the Captain and crewmates", tone: "crew" }
    : { label: "Captain only", title: "Hidden from crewmates", tone: "captain" };
}

function describePromptTarget(scope: PinScope, visibleToCrewmates: boolean): string {
  if (scope === "worker") {
    return "Inject into this crewmate's prompt";
  }
  return visibleToCrewmates
    ? "Inject into Captain and crewmate prompts"
    : "Inject into Captain's prompt";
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

interface PinFormProps {
  readonly idPrefix: string;
  readonly heading: string;
  readonly submitLabel: string;
  readonly form: PinFormState;
  readonly scopeOptions: readonly PinScope[];
  readonly lockCaptain: boolean;
  readonly lockProject: boolean;
  readonly projects: readonly Project[];
  readonly missions: readonly Mission[];
  readonly workers: readonly Worker[];
  readonly saving: boolean;
  readonly error: string | null;
  readonly titleRef?: RefObject<HTMLInputElement | null>;
  readonly onChange: (patch: Partial<PinFormState>) => void;
  readonly onSubmit: (e: FormEvent) => void;
  readonly onCancel: () => void;
}

function PinForm({
  idPrefix,
  heading,
  submitLabel,
  form,
  scopeOptions,
  lockCaptain,
  lockProject,
  projects,
  missions,
  workers,
  saving,
  error,
  titleRef,
  onChange,
  onSubmit,
  onCancel,
}: PinFormProps) {
  function changeScope(scope: PinScope) {
    onChange({
      scope,
      ...(form.visibilityTouched ? {} : { visibleToCrewmates: defaultVisibilityForScope(scope) }),
    });
  }

  const captainName = missions.find((m) => m.id === form.missionId)?.captain_name;
  const projectName = projects.find((p) => p.id === form.projectId)?.name;

  return (
    <form className="pin-form-card" data-pin-form={idPrefix} onSubmit={onSubmit}>
      <div className="pin-form-head">
        <span className="pin-form-heading">{heading}</span>
        <button type="button" className="pin-source-unlink" onClick={onCancel}>
          Cancel
        </button>
      </div>

      {form.sourceMessageId && (
        <div className="pin-source-banner">
          <span>Linked to chat message{form.sourceSender ? ` from ${form.sourceSender}` : ""}</span>
          <button
            type="button"
            className="pin-source-unlink"
            onClick={() => onChange({ sourceMessageId: null, sourceSender: undefined })}
          >
            Detach
          </button>
        </div>
      )}

      <div className="m-field">
        <label htmlFor={`${idPrefix}-title`} className="m-label">
          Title
        </label>
        <input
          id={`${idPrefix}-title`}
          ref={titleRef}
          className="m-input"
          value={form.title}
          onChange={(e) => onChange({ title: e.target.value })}
          maxLength={200}
          placeholder="e.g. Production deploy command"
          required
        />
      </div>

      <div className="m-field">
        <label htmlFor={`${idPrefix}-body`} className="m-label">
          Content (Markdown or code)
        </label>
        <textarea
          id={`${idPrefix}-body`}
          className="m-input pin-form-textarea"
          value={form.body}
          onChange={(e) => onChange({ body: e.target.value })}
          placeholder="Paste a command, snippet, checklist, or reference note..."
          required={!form.sourceMessageId}
        />
      </div>

      <div className="pin-form-grid">
        <fieldset className="pin-segment-field">
          <legend className="m-label">Scope</legend>
          <div className="pin-segment">
            {scopeOptions.map((scope) => (
              <label key={scope} className="pin-segment-option">
                <input
                  type="radio"
                  name={`${idPrefix}-scope`}
                  value={scope}
                  checked={form.scope === scope}
                  onChange={() => changeScope(scope)}
                />
                <span>
                  {scope === "worker" && lockCaptain ? "This Crewmate" : PAGE_SCOPE_LABELS[scope]}
                </span>
              </label>
            ))}
          </div>
        </fieldset>

        {form.scope === "project" &&
          (lockProject ? (
            <div className="m-field">
              <span className="m-label">Project</span>
              <span className="pin-form-target">{projectName ?? "This project"}</span>
            </div>
          ) : (
            <div className="m-field">
              <label htmlFor={`${idPrefix}-project`} className="m-label">
                Project
              </label>
              <select
                id={`${idPrefix}-project`}
                className="m-input"
                value={form.projectId}
                onChange={(e) => onChange({ projectId: e.target.value })}
              >
                {projects.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name}
                  </option>
                ))}
              </select>
            </div>
          ))}

        {form.scope === "mission" &&
          (lockCaptain ? (
            <div className="m-field">
              <span className="m-label">Captain</span>
              <span className="pin-form-target">{captainName ?? "This Captain"}</span>
            </div>
          ) : (
            <div className="m-field">
              <label htmlFor={`${idPrefix}-mission`} className="m-label">
                Captain
              </label>
              <select
                id={`${idPrefix}-mission`}
                className="m-input"
                value={form.missionId}
                onChange={(e) => onChange({ missionId: e.target.value })}
              >
                {missions.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.captain_name}
                  </option>
                ))}
              </select>
            </div>
          ))}

        {form.scope === "worker" && (
          <div className="m-field">
            <label htmlFor={`${idPrefix}-worker`} className="m-label">
              Crewmate
            </label>
            <select
              id={`${idPrefix}-worker`}
              className="m-input"
              value={form.workerId}
              onChange={(e) => {
                const worker = workers.find((w) => w.id === e.target.value);
                onChange({
                  workerId: e.target.value,
                  ...(worker ? { missionId: worker.mission_id } : {}),
                });
              }}
            >
              {!form.workerId && <option value="">Select a crewmate</option>}
              {workers.map((w) => (
                <option key={w.id} value={w.id}>
                  {w.name}
                </option>
              ))}
            </select>
          </div>
        )}
      </div>

      {form.scope !== "worker" && (
        <fieldset className="pin-segment-field" data-pin-visibility>
          <legend className="m-label">Crewmate visibility</legend>
          <div className="pin-segment">
            <label className="pin-segment-option">
              <input
                type="radio"
                name={`${idPrefix}-visibility`}
                value="captain"
                checked={!form.visibleToCrewmates}
                onChange={() => onChange({ visibleToCrewmates: false, visibilityTouched: true })}
              />
              <span>Captain only</span>
            </label>
            <label className="pin-segment-option">
              <input
                type="radio"
                name={`${idPrefix}-visibility`}
                value="crewmates"
                checked={form.visibleToCrewmates}
                onChange={() => onChange({ visibleToCrewmates: true, visibilityTouched: true })}
              />
              <span>Captain &amp; Crewmates</span>
            </label>
          </div>
          <span className="m-hint">
            {form.visibleToCrewmates
              ? "Crewmates can read this pin too."
              : "Crewmates cannot read this pin or receive it in their prompts."}
          </span>
        </fieldset>
      )}

      <div className="m-field">
        <label htmlFor={`${idPrefix}-tags`} className="m-label">
          Tags
        </label>
        <input
          id={`${idPrefix}-tags`}
          className="m-input"
          value={form.tags}
          onChange={(e) => onChange({ tags: e.target.value })}
          placeholder="ops, deploy, ci"
        />
      </div>

      <label className="pin-context-toggle">
        <input
          type="checkbox"
          checked={form.shareCtx}
          onChange={(e) => onChange({ shareCtx: e.target.checked })}
        />
        <span>
          <span className="pin-context-toggle-title">Share in prompt context</span>
          <span className="pin-context-toggle-sub">
            {describePromptTarget(form.scope, form.visibleToCrewmates)}
          </span>
        </span>
      </label>

      {error && (
        <div className="m-banner m-banner-err" role="alert">
          {error}
        </div>
      )}

      <div className="pin-form-actions">
        <button
          type="button"
          className="btn-pill btn-pill-ghost"
          disabled={saving}
          onClick={onCancel}
        >
          Cancel
        </button>
        <button type="submit" className="btn-pill btn-pill-accent" disabled={saving}>
          {saving ? "Saving..." : submitLabel}
        </button>
      </div>
    </form>
  );
}

export function PinsPanel({
  mode = "page",
  leftRailCollapsed = false,
  onExpandLeftRail,
  onExpandToFullPage,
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
  const isModal = mode === "modal";

  const [searchQuery, setSearchQuery] = useState("");
  const [selectedTag, setSelectedTag] = useState<string | null>(null);
  const [requestedRoomTab, setRequestedRoomTab] = useState<RoomTab>("room");
  const [requestedPageTab, setRequestedPageTab] = useState<PageScopeTab>("all");
  const [requestedProjectFilter, setRequestedProjectFilter] = useState("");
  const [requestedCaptainFilter, setRequestedCaptainFilter] = useState("");
  const [authorFilter, setAuthorFilter] = useState("all");
  const [visibilityFilter, setVisibilityFilter] = useState<VisibilityFilter>("all");

  const [createForm, setCreateForm] = useState<PinFormState | null>(null);
  const [savingNew, setSavingNew] = useState(false);
  const [createErr, setCreateErr] = useState<string | null>(null);

  const [editingPinId, setEditingPinId] = useState<string | null>(null);
  const [editForm, setEditForm] = useState<PinFormState | null>(null);
  const [savingEdit, setSavingEdit] = useState(false);
  const [editErr, setEditErr] = useState<string | null>(null);

  const [notice, setNotice] = useState<string | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [expandedIds, setExpandedIds] = useState<Readonly<Record<string, boolean>>>({});

  const titleInputRef = useRef<HTMLInputElement | null>(null);
  const modalShellRef = useRef<HTMLElement | null>(null);

  const activeProjectId = activeProject?.id ?? null;
  const activeMissionId = activeMission?.id ?? null;
  const activeWorkerId = activeWorker?.id ?? null;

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

  const hasWorkerPins = useMemo(() => pins.some((p) => p.scope === "worker"), [pins]);
  const roomTab: RoomTab = requestedRoomTab === "project" && !activeProjectId ? "room" : requestedRoomTab;
  const pageTab: PageScopeTab =
    requestedPageTab === "worker" && !hasWorkerPins ? "all" : requestedPageTab;
  const projectFilter = projectById.has(requestedProjectFilter) ? requestedProjectFilter : "";
  const captainOptions = useMemo(
    () => (projectFilter ? missions.filter((m) => m.project_id === projectFilter) : missions),
    [missions, projectFilter],
  );
  const captainFilter = captainOptions.some((m) => m.id === requestedCaptainFilter)
    ? requestedCaptainFilter
    : "";

  const cancelCreate = useCallback(() => {
    setCreateForm(null);
    setCreateErr(null);
  }, []);

  const cancelEdit = useCallback(() => {
    setEditingPinId(null);
    setEditForm(null);
    setEditErr(null);
  }, []);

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

  useEffect(() => {
    if (!initialDraft) {
      return;
    }
    setEditingPinId(null);
    setEditForm(null);
    setCreateErr(null);
    setNotice(null);
    setCreateForm({
      title: initialDraft.title,
      body: initialDraft.body,
      scope: initialDraft.scope,
      projectId: initialDraft.project_id ?? projects[0]?.id ?? "",
      missionId: initialDraft.mission_id ?? missions[0]?.id ?? "",
      workerId: initialDraft.worker_id ?? "",
      tags: "",
      shareCtx: false,
      visibleToCrewmates: defaultVisibilityForScope(initialDraft.scope),
      visibilityTouched: false,
      sourceMessageId: initialDraft.source_message_id,
      sourceSender: initialDraft.source_sender,
    });
    onClearDraft();
    window.requestAnimationFrame(() => titleInputRef.current?.focus());
  }, [initialDraft, projects, missions, onClearDraft]);

  const cancelInnermost = useCallback((): boolean => {
    if (confirmDeleteId) {
      setConfirmDeleteId(null);
      return true;
    }
    if (editingPinId) {
      cancelEdit();
      return true;
    }
    if (createForm) {
      cancelCreate();
      return true;
    }
    return false;
  }, [confirmDeleteId, editingPinId, createForm, cancelEdit, cancelCreate]);

  useEffect(() => {
    if (!isModal) {
      return;
    }
    function onKeyDown(e: KeyboardEvent) {
      const shell = modalShellRef.current;
      const target = e.target;
      // why: a dialog stacked above this one owns its own keys
      if (
        !shell ||
        (target instanceof Node && target !== document.body && !shell.contains(target))
      ) {
        return;
      }
      if (e.key === "Escape") {
        if (!cancelInnermost()) {
          onClose();
        }
        return;
      }
      if (e.key !== "Tab") {
        return;
      }
      const items = Array.from(shell.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR));
      const first = items[0];
      const last = items[items.length - 1];
      if (!first || !last) {
        return;
      }
      const active = document.activeElement;
      if (e.shiftKey && (active === first || active === shell || active === document.body)) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && (active === last || active === document.body)) {
        e.preventDefault();
        first.focus();
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isModal, cancelInnermost, onClose]);

  const matchesPageScope = useCallback(
    (pin: PinItem, tab: PageScopeTab): boolean => {
      if (tab !== "all" && pin.scope !== tab) {
        return false;
      }
      if (authorFilter !== "all") {
        const human = classifyPinAuthor(pin.pinned_by).kind === "human";
        if (human !== (authorFilter === "human")) {
          return false;
        }
      }
      if (projectFilter) {
        const pinProjectId =
          pin.scope === "project"
            ? pin.project_id
            : pin.mission_id
              ? (missionById.get(pin.mission_id)?.project_id ?? null)
              : null;
        if (pinProjectId !== projectFilter) {
          return false;
        }
      }
      return !captainFilter || pin.mission_id === captainFilter;
    },
    [projectFilter, captainFilter, authorFilter, missionById],
  );

  const matchesRoomTab = useCallback(
    (pin: PinItem, tab: RoomTab): boolean =>
      tab === "room"
        ? isPinInRoom(pin, activeMissionId, activeWorkerId)
        : activeProjectId !== null &&
          pin.scope === "project" &&
          pin.project_id === activeProjectId,
    [activeMissionId, activeWorkerId, activeProjectId],
  );

  const matchesSearchAndTag = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return (pin: PinItem): boolean => {
      if (selectedTag && !pin.tags.includes(selectedTag)) {
        return false;
      }
      return (
        q.length === 0 ||
        `${pin.title}\n${pin.body}\n${pin.tags.join(" ")}`.toLowerCase().includes(q)
      );
    };
  }, [searchQuery, selectedTag]);

  const scopedPins = useMemo(
    () =>
      pins.filter((pin) =>
        isModal
          ? matchesRoomTab(pin, roomTab)
          : matchesPageScope(pin, pageTab) && matchesVisibility(pin, visibilityFilter),
      ),
    [pins, isModal, matchesRoomTab, roomTab, matchesPageScope, pageTab, visibilityFilter],
  );

  const allTags = useMemo(() => {
    const counts = new Map<string, number>();
    for (const pin of scopedPins) {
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
  }, [scopedPins, selectedTag]);

  const filteredPins = useMemo(() => {
    const list = scopedPins.filter(matchesSearchAndTag);
    if (!isModal || roomTab !== "room") {
      return list;
    }
    const directScope: PinScope = activeWorkerId ? "worker" : "mission";
    return list.sort(
      (a, b) =>
        Number(b.scope === directScope) - Number(a.scope === directScope) ||
        b.updated_at - a.updated_at,
    );
  }, [scopedPins, matchesSearchAndTag, isModal, roomTab, activeWorkerId]);

  function resolvePageDefaultScope(): PinScope {
    if (pageTab !== "all") {
      return pageTab;
    }
    if (captainFilter) {
      return "mission";
    }
    if (projectFilter) {
      return "project";
    }
    if (activeMission) {
      return "mission";
    }
    return projects.length > 0 ? "project" : "global";
  }

  function openNewPinForm() {
    const preferredScope: PinScope = isModal
      ? roomTab === "project"
        ? "project"
        : "mission"
      : resolvePageDefaultScope();
    const scopeOptions = resolveScopeOptions(null);
    const scope = scopeOptions.includes(preferredScope)
      ? preferredScope
      : (scopeOptions[0] ?? "global");
    const pageProjectId = isModal ? "" : projectFilter;
    const pageMissionId = isModal ? "" : captainFilter;
    const filteredCaptainId = pageProjectId
      ? (captainOptions.find((m) => m.id === activeMissionId) ?? captainOptions[0])?.id
      : undefined;
    const missionId =
      pageMissionId || filteredCaptainId || activeMissionId || (missions[0]?.id ?? "");
    cancelEdit();
    setConfirmDeleteId(null);
    setCreateErr(null);
    setNotice(null);
    setCreateForm({
      title: "",
      body: "",
      scope,
      projectId: pageProjectId || activeProjectId || (projects[0]?.id ?? ""),
      missionId,
      workerId:
        activeWorker && activeWorker.mission_id === missionId
          ? activeWorker.id
          : (workersByMission.get(missionId)?.[0]?.id ?? ""),
      tags: "",
      shareCtx: false,
      visibleToCrewmates: defaultVisibilityForScope(scope),
      visibilityTouched: false,
      sourceMessageId: null,
      sourceSender: undefined,
    });
    window.requestAnimationFrame(() => titleInputRef.current?.focus());
  }

  function startEditPin(pin: PinItem) {
    cancelCreate();
    setConfirmDeleteId(null);
    setEditErr(null);
    setNotice(null);
    setEditingPinId(pin.id);
    setEditForm({
      title: pin.title,
      body: pin.body,
      scope: pin.scope,
      projectId: pin.project_id ?? activeProjectId ?? projects[0]?.id ?? "",
      missionId: pin.mission_id ?? activeMissionId ?? missions[0]?.id ?? "",
      workerId: pin.worker_id ?? activeWorkerId ?? "",
      tags: pin.tags.join(", "),
      shareCtx: pin.include_in_agent_context,
      visibleToCrewmates: pin.visible_to_crewmates,
      visibilityTouched: pin.scope !== "worker",
      sourceMessageId: null,
      sourceSender: undefined,
    });
  }

  function resolveScopeOptions(current: PinScope | null): readonly PinScope[] {
    const options: PinScope[] = [];
    if (missions.length > 0) {
      options.push("mission");
    }
    if (projects.length > 0) {
      options.push("project");
    }
    if (!isModal || current === "global") {
      options.push("global");
    }
    if (current === "worker" || (isModal ? activeWorker !== null : workerById.size > 0)) {
      options.push("worker");
    }
    return options;
  }

  function resolveScopeBadge(pin: PinItem): {
    readonly label: string;
    readonly title: string;
    readonly tone: "captain" | "project" | "global";
  } {
    switch (pin.scope) {
      case "global":
        return { label: "Global", title: "Global (everywhere)", tone: "global" };
      case "project": {
        const name = pin.project_id ? projectById.get(pin.project_id)?.name : undefined;
        const title = name ? `Project: ${name}` : "Project";
        return { label: isModal ? "Project" : title, title, tone: "project" };
      }
      case "mission": {
        const name = pin.mission_id ? missionById.get(pin.mission_id)?.captain_name : undefined;
        const title = name ? `Captain: ${name}` : "Captain";
        return { label: isModal ? "Captain" : title, title, tone: "captain" };
      }
      case "worker": {
        const name = pin.worker_id ? workerById.get(pin.worker_id)?.name : undefined;
        const title = name ? `Crewmate: ${name}` : "Crewmate";
        return { label: isModal ? "Crewmate" : title, title, tone: "captain" };
      }
    }
  }

  function buildScopeTargets(form: PinFormState): {
    readonly project_id: string | null;
    readonly mission_id: string | null;
    readonly worker_id: string | null;
  } | null {
    switch (form.scope) {
      case "global":
        return { project_id: null, mission_id: null, worker_id: null };
      case "project":
        return form.projectId
          ? { project_id: form.projectId, mission_id: null, worker_id: null }
          : null;
      case "mission":
        return form.missionId
          ? { project_id: null, mission_id: form.missionId, worker_id: null }
          : null;
      case "worker": {
        const missionId = workerById.get(form.workerId)?.mission_id ?? form.missionId;
        return form.workerId && missionId
          ? { project_id: null, mission_id: missionId, worker_id: form.workerId }
          : null;
      }
    }
  }

  function revealSavedPin(form: PinFormState) {
    if (!isModal) {
      return;
    }
    if (form.scope === "project") {
      if (form.projectId === activeProjectId) {
        setRequestedRoomTab("project");
      } else {
        setNotice(
          `Saved to project ${projectById.get(form.projectId)?.name ?? ""}. Open Full view to see it.`,
        );
      }
    } else if (form.scope !== "global") {
      setRequestedRoomTab("room");
    }
  }

  async function handleSubmitCreate(e: FormEvent) {
    e.preventDefault();
    if (savingNew || !createForm) {
      return;
    }
    setCreateErr(null);
    const title = createForm.title.trim();
    const hasBody = createForm.body.trim().length > 0;
    if (!title) {
      setCreateErr("Enter a title for this pin.");
      return;
    }
    if (!hasBody && !createForm.sourceMessageId) {
      setCreateErr("Enter content or code for this pin.");
      return;
    }
    const targets = buildScopeTargets(createForm);
    if (!targets) {
      setCreateErr(`Select a ${PAGE_SCOPE_LABELS[createForm.scope]} for this pin.`);
      return;
    }
    setSavingNew(true);
    try {
      await onCreatePin({
        scope: createForm.scope,
        ...targets,
        source_message_id: createForm.sourceMessageId,
        title,
        body: hasBody ? createForm.body : null,
        tags: parseTagsInput(createForm.tags),
        include_in_agent_context: createForm.shareCtx,
        visible_to_crewmates: createForm.scope === "worker" || createForm.visibleToCrewmates,
      });
      setCreateForm(null);
      revealSavedPin(createForm);
    } catch (eObj) {
      setCreateErr(eObj instanceof Error ? eObj.message : "Could not save pin.");
    } finally {
      setSavingNew(false);
    }
  }

  async function handleSubmitEdit(e: FormEvent, pinId: string) {
    e.preventDefault();
    if (savingEdit || !editForm) {
      return;
    }
    setEditErr(null);
    const title = editForm.title.trim();
    if (!title || !editForm.body.trim()) {
      setEditErr("Title and body cannot be empty.");
      return;
    }
    const targets = buildScopeTargets(editForm);
    if (!targets) {
      setEditErr(`Select a ${PAGE_SCOPE_LABELS[editForm.scope]} for this pin.`);
      return;
    }
    setSavingEdit(true);
    try {
      await onUpdatePin(pinId, {
        title,
        body: editForm.body,
        scope: editForm.scope,
        ...targets,
        tags: parseTagsInput(editForm.tags),
        include_in_agent_context: editForm.shareCtx,
        visible_to_crewmates: editForm.scope === "worker" || editForm.visibleToCrewmates,
      });
      cancelEdit();
      revealSavedPin(editForm);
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
    } catch (eObj) {
      setNotice(eObj instanceof Error ? eObj.message : "Could not delete pin.");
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

  function workersForForm(form: PinFormState): readonly Worker[] {
    const crew = workersByMission.get(form.missionId) ?? [];
    return crew.length > 0 ? crew : Array.from(workerById.values());
  }

  function describeAuthor(pinnedBy: string): string {
    const author = classifyPinAuthor(pinnedBy);
    switch (author.kind) {
      case "captain":
        return `Pinned by Captain ${missionById.get(author.id)?.captain_name || author.id}`;
      case "worker":
        return `Pinned by Crewmate ${workerById.get(author.id)?.name || author.id}`;
      case "human":
        return pinnedBy === "local" ? "Pinned by you" : "Human · protected from agent edits";
    }
  }

  function renderPinItem(pin: PinItem) {
    const isExpanded = Boolean(expandedIds[pin.id]);
    const isConfirmingDelete = confirmDeleteId === pin.id;
    const isCopied = copiedId === pin.id;
    const scopeBadge = resolveScopeBadge(pin);
    const visibility = resolveVisibilityBadge(pin);
    const promptTitle = describePromptTarget(pin.scope, pin.visible_to_crewmates);
    const byline = describeAuthor(pin.pinned_by);
    const snippet = buildPinSnippet(pin.body);
    const timeLabel = formatPinTime(pin.updated_at);

    if (editForm && editingPinId === pin.id) {
      return (
        <PinForm
          key={pin.id}
          idPrefix={`pin-edit-${pin.id}`}
          heading="Edit Pin"
          submitLabel="Save changes"
          form={editForm}
          scopeOptions={resolveScopeOptions(pin.scope)}
          lockCaptain={isModal}
          lockProject={isModal && activeProjectId !== null}
          projects={projects}
          missions={missions}
          workers={workersForForm(editForm)}
          saving={savingEdit}
          error={editErr}
          onChange={(patch) => setEditForm((prev) => (prev ? { ...prev, ...patch } : prev))}
          onSubmit={(e) => void handleSubmitEdit(e, pin.id)}
          onCancel={cancelEdit}
        />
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
              <span className="pin-row-title" title={pin.title}>
                {pin.title}
              </span>
              {!isExpanded && (
                <span className="pin-row-snippet">
                  <span className="pin-author" title={byline}>{byline}</span>
                  {snippet && ` · ${snippet}`}
                </span>
              )}
            </span>
            {!isExpanded && (
              <span className="pin-row-meta">
                <span
                  className={`pin-scope-pill pin-scope-pill-${scopeBadge.tone}`}
                  title={scopeBadge.title}
                >
                  <span className="pin-scope-pill-text">{scopeBadge.label}</span>
                </span>
                <span
                  className={`pin-scope-pill pin-visibility-${visibility.tone}`}
                  title={visibility.title}
                  data-pin-visibility-badge={visibility.tone}
                >
                  {visibility.label}
                </span>
                {pin.include_in_agent_context && (
                  <span className="pin-scope-pill pin-prompt-pill" title={promptTitle}>
                    In prompt
                  </span>
                )}
                {timeLabel && <span className="pin-row-time">{timeLabel}</span>}
              </span>
            )}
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
                {scopeBadge.title}
              </span>
              <span
                className={`pin-badge pin-visibility-${visibility.tone}`}
                title={visibility.title}
                data-pin-visibility-badge={visibility.tone}
              >
                {visibility.label}
              </span>
              {pin.include_in_agent_context && (
                <span className="pin-badge pin-badge-ctx" title={promptTitle}>
                  In prompt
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
                <span className="pin-author" title={pin.pinned_by}>{byline}</span>
                {pin.pinned_by === "local" && " · protected from agent edits"}
                {timeLabel && ` · ${timeLabel}`}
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

  const roomName = activeWorker?.name ?? activeMission?.captain_name ?? "this room";
  const hasTextFilter = searchQuery.trim().length > 0 || selectedTag !== null;
  const hasPageFilter =
    pageTab !== "all" ||
    projectFilter !== "" ||
    captainFilter !== "" ||
    authorFilter !== "all" ||
    visibilityFilter !== "all";
  const isFiltered = hasTextFilter || (!isModal && hasPageFilter);
  const pageScopeTabs: readonly PageScopeTab[] = hasWorkerPins
    ? ["all", "mission", "project", "global", "worker"]
    : ["all", "mission", "project", "global"];

  function clearFilters() {
    setSearchQuery("");
    setSelectedTag(null);
    setRequestedPageTab("all");
    setRequestedProjectFilter("");
    setRequestedCaptainFilter("");
    setAuthorFilter("all");
    setVisibilityFilter("all");
  }

  const emptyTitle = isFiltered
    ? "No matching pins"
    : isModal
      ? roomTab === "project"
        ? `No pins in ${activeProject?.name ?? "this project"} yet`
        : `No pins for ${roomName} yet`
      : "No pins yet";

  const searchBox = (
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
        <path d="M10.7 10.7L14 14" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" />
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
  );

  const roomTabs = (
    <div className="pins-scope-tabs" role="tablist" aria-label="Pins for this room">
      <button
        type="button"
        role="tab"
        aria-selected={roomTab === "room"}
        data-pins-tab="room"
        className={`pins-scope-tab ${roomTab === "room" ? "pins-scope-tab-active" : ""}`}
        onClick={() => setRequestedRoomTab("room")}
        title={`Pins for ${roomName}`}
      >
        <span>{activeWorker ? "This Room" : "This Captain"}</span>
        <span className="pins-tab-count mono">
          {pins.filter((p) => matchesRoomTab(p, "room")).length}
        </span>
      </button>
      {activeProject && (
        <button
          type="button"
          role="tab"
          aria-selected={roomTab === "project"}
          data-pins-tab="project"
          className={`pins-scope-tab ${roomTab === "project" ? "pins-scope-tab-active" : ""}`}
          onClick={() => setRequestedRoomTab("project")}
          title={`Pins shared across project ${activeProject.name}`}
        >
          <span>Project</span>
          <span className="pins-tab-target">{activeProject.name}</span>
          <span className="pins-tab-count mono">
            {pins.filter((p) => matchesRoomTab(p, "project")).length}
          </span>
        </button>
      )}
    </div>
  );

  const pageFilters = (
    <>
      <div className="pins-toolbar-row">
        <div className="pins-scope-tabs" role="tablist" aria-label="Filter pins by scope">
          {pageScopeTabs.map((tab) => (
            <button
              key={tab}
              type="button"
              role="tab"
              aria-selected={pageTab === tab}
              data-pins-tab={tab}
              className={`pins-scope-tab ${pageTab === tab ? "pins-scope-tab-active" : ""}`}
              onClick={() => setRequestedPageTab(tab)}
            >
              <span>{PAGE_SCOPE_LABELS[tab]}</span>
              <span className="pins-tab-count mono">
                {
                  pins.filter(
                    (p) =>
                      matchesPageScope(p, tab) &&
                      matchesVisibility(p, visibilityFilter) &&
                      matchesSearchAndTag(p),
                  ).length
                }
              </span>
            </button>
          ))}
        </div>
        {searchBox}
      </div>
      <div className="pins-toolbar-row pins-toolbar-row-filters">
        <select
          className="m-input pins-target-select"
          aria-label="Filter by project"
          data-pins-filter="project"
          value={projectFilter}
          disabled={projects.length === 0}
          onChange={(e) => setRequestedProjectFilter(e.target.value)}
        >
          <option value="">All projects</option>
          {projects.map((p) => (
            <option key={p.id} value={p.id}>
              {p.name}
            </option>
          ))}
        </select>
        <select
          className="m-input pins-target-select"
          aria-label="Filter by Captain"
          data-pins-filter="captain"
          value={captainFilter}
          disabled={captainOptions.length === 0}
          onChange={(e) => setRequestedCaptainFilter(e.target.value)}
        >
          <option value="">All captains</option>
          {captainOptions.map((m) => (
            <option key={m.id} value={m.id}>
              {m.captain_name}
            </option>
          ))}
        </select>
        <select
          className="m-input pins-target-select"
          aria-label="Filter by pin author"
          data-pins-filter="author"
          value={authorFilter}
          onChange={(e) => setAuthorFilter(e.target.value)}
        >
          <option value="all">All authors</option>
          <option value="human">Human / protected</option>
          <option value="agent">Agents</option>
        </select>
        <div className="pins-visibility-filter" role="group" aria-label="Filter by visibility">
          {VISIBILITY_FILTERS.map((f) => (
            <button
              key={f.id}
              type="button"
              aria-pressed={visibilityFilter === f.id}
              data-pins-visibility={f.id}
              className={`pins-tag-chip pins-visibility-chip ${
                visibilityFilter === f.id ? "pins-tag-chip-active" : ""
              }`}
              onClick={() => setVisibilityFilter(f.id)}
            >
              {f.label}
            </button>
          ))}
        </div>
      </div>
    </>
  );

  const content = (
    <>
      <div className="pins-filters">
        {isModal ? (
          <div className="pins-toolbar-row">
            {roomTabs}
            {searchBox}
          </div>
        ) : (
          pageFilters
        )}
        {allTags.length > 0 && (
          <div className="pins-tag-bar" role="group" aria-label="Filter by tag">
            {allTags.map((tag) => {
              const active = selectedTag === tag;
              return (
                <button
                  key={tag}
                  type="button"
                  aria-pressed={active}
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
        {notice && (
          <div className="m-banner m-banner-info pins-notice" role="status">
            <span>{notice}</span>
            <button
              type="button"
              className="pin-source-unlink"
              onClick={() => setNotice(null)}
              aria-label="Dismiss notice"
            >
              ×
            </button>
          </div>
        )}
        {createForm && (
          <PinForm
            idPrefix="pin-new"
            heading={createForm.sourceMessageId ? "Pin chat message" : "New Pin"}
            submitLabel="Save Pin"
            form={createForm}
            scopeOptions={resolveScopeOptions(createForm.scope)}
            lockCaptain={isModal}
            lockProject={isModal && activeProjectId !== null}
            projects={projects}
            missions={missions}
            workers={isModal && activeWorker ? [activeWorker] : workersForForm(createForm)}
            saving={savingNew}
            error={createErr}
            titleRef={titleInputRef}
            onChange={(patch) => setCreateForm((prev) => (prev ? { ...prev, ...patch } : prev))}
            onSubmit={(e) => void handleSubmitCreate(e)}
            onCancel={cancelCreate}
          />
        )}

        {filteredPins.length > 0 ? (
          <div className="pins-list">{filteredPins.map((pin) => renderPinItem(pin))}</div>
        ) : (
          !createForm && (
            <div className="pins-empty">
              <PinIcon size={20} className="pins-header-icon" />
              <p className="pins-empty-title">{emptyTitle}</p>
              <p className="pins-empty-sub">
                {isFiltered
                  ? "Try a different search, scope, or filter."
                  : "Save commands, checklists, and notes here, or pin any chat message."}
              </p>
              {isFiltered ? (
                <button type="button" className="btn-pill btn-pill-ghost" onClick={clearFilters}>
                  Clear filters
                </button>
              ) : (
                <button
                  type="button"
                  className="btn-pill btn-pill-accent"
                  onClick={openNewPinForm}
                >
                  + New Pin
                </button>
              )}
            </div>
          )
        )}
      </div>
    </>
  );

  if (isModal) {
    return (
      <div
        className="pins-backdrop"
        role="presentation"
        onMouseDown={(e) => {
          // why: a stray backdrop click must not throw away text typed into an open form
          if (e.target === e.currentTarget && !createForm && !editForm) {
            onClose();
          }
        }}
      >
        <section
          ref={modalShellRef}
          className="pins-modal"
          role="dialog"
          aria-modal="true"
          aria-label="Pins"
          tabIndex={-1}
          data-pins-panel="modal"
        >
          <header className="pins-header">
            <div className="pins-header-title">
              <PinIcon size={15} className="pins-header-icon" />
              <h2>Pins</h2>
              <span className="pins-header-room-tag" title={`Scoped to ${roomName}`}>
                {roomName}
              </span>
            </div>
            <div className="pins-header-actions">
              <button
                type="button"
                className="btn-pill btn-pill-accent"
                data-action="new-pin"
                onClick={openNewPinForm}
              >
                + New Pin
              </button>
              {onExpandToFullPage && (
                <button
                  type="button"
                  className="btn-pill btn-pill-subtle"
                  data-action="pins-full-view"
                  onClick={onExpandToFullPage}
                  title="Browse pins from every Captain and project"
                >
                  Full view
                </button>
              )}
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
          {content}
        </section>
      </div>
    );
  }

  return (
    <section
      className="pins-pane"
      aria-label="Pins"
      data-pins-panel="page"
      onKeyDown={(e: ReactKeyboardEvent<HTMLElement>) => {
        if (e.key === "Escape") {
          cancelInnermost();
        }
      }}
    >
      <header className="pins-topbar">
        <div className="pins-header-title">
          {leftRailCollapsed && onExpandLeftRail && (
            <button
              type="button"
              className="rail-toggle-btn"
              onClick={onExpandLeftRail}
              aria-label="Expand sidebar"
              title="Expand sidebar (Ctrl+B)"
            >
              <PanelLeftIcon size={15} />
            </button>
          )}
          <PinIcon size={15} className="pins-header-icon" />
          <h1>Pins</h1>
          <span className="pins-header-count">
            {isFiltered ? `${filteredPins.length} of ${pins.length}` : pins.length}
          </span>
        </div>
        <div className="pins-header-actions">
          <button
            type="button"
            className="btn-pill btn-pill-accent"
            data-action="new-pin"
            onClick={openNewPinForm}
          >
            + New Pin
          </button>
          <button type="button" className="btn-pill btn-pill-ghost" onClick={onClose}>
            Back
          </button>
        </div>
      </header>
      {content}
    </section>
  );
}
