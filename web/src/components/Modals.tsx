import { useEffect, useRef, useState, type FormEvent } from "react";
import { AVATAR_OPTIONS, AvatarPicker, AvatarPortrait } from "./Avatars";
import { Modal, useModalDialog } from "./Modal";
import {
  PROVIDER_PLANS,
  REASONING_LABELS,
  SPECIALIST_ROLES,
  WORKER_ROLE_LABELS,
  buildProjectHierarchyOptions,
  defaultModelSpec,
  findModelSpec,
  getProjectSubtreeHeight,
  modelsForProvider,
  providerLabel,
  type LiveModelInfo,
  type Mission,
  type PlanUsageSummary,
  type Project,
  type ProviderPlan,
  type ReasoningEffort,
  type SandboxProfile,
  type SharedFile,
  type WorkerDefaults,
  type WorkerRole,
} from "../api/types";
import { captainInheritLabel } from "../utils/sandboxes";
import { PROJECT_NO_SANDBOX_LABEL, SandboxPickerField } from "./SandboxPicker";

const NO_SANDBOX_PROFILES: readonly SandboxProfile[] = [];

const CREATE_NEW_PROJECT_SENTINEL = "__new_project__";

export function NewCaptainModal({
  open,
  projects,
  initialProjectId,
  sandboxProfiles = NO_SANDBOX_PROFILES,
  onOpenSandboxSettings,
  onClose,
  onCreate,
}: {
  readonly open: boolean;
  readonly projects: readonly Project[];
  readonly initialProjectId: string | null;
  readonly sandboxProfiles?: readonly SandboxProfile[];
  readonly onOpenSandboxSettings?: (() => void) | undefined;
  readonly onClose: () => void;
  readonly onCreate: (payload: {
    readonly captain_name: string;
    readonly captain_avatar: string;
    readonly project_id: string | null;
    readonly new_project_name?: string;
    /** null inherits from the project. */
    readonly sandbox_profile_id: string | null;
  }) => Promise<void>;
}) {
  const [name, setName] = useState("");
  const [avatar, setAvatar] = useState("nova");
  const [avatarRowOpen, setAvatarRowOpen] = useState(false);
  const [projectId, setProjectId] = useState<string>(initialProjectId ?? "");
  const [newProjectName, setNewProjectName] = useState("");
  const [sandboxProfileId, setSandboxProfileId] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const wasOpenRef = useRef(false);

  useEffect(() => {
    const justOpened = open && !wasOpenRef.current;
    wasOpenRef.current = open;
    if (justOpened) {
      setName("");
      setAvatar(
        AVATAR_OPTIONS[Math.floor(Math.random() * AVATAR_OPTIONS.length)]?.id ?? "nova",
      );
      setAvatarRowOpen(false);
      setProjectId(initialProjectId ?? projects[0]?.id ?? "");
      setNewProjectName("");
      setSandboxProfileId(null);
      setErr(null);
    }
  }, [open, initialProjectId, projects]);

  // why: the shared dialog manners (Tab stays inside, Escape closes, the keyboard goes back to the opener) apply to this hand-drawn dialog too
  const dialogRef = useModalDialog<HTMLFormElement>({ open, onClose });

  if (!open) {
    return null;
  }

  const creatingProject = projectId === CREATE_NEW_PROJECT_SENTINEL;
  const selectedProject = creatingProject
    ? null
    : (projects.find((p) => p.id === projectId) ?? null);

  async function handleSubmit(e: FormEvent) {
    e.preventDefault();
    const trimmed = name.trim();
    if (!trimmed) {
      return;
    }
    if (creatingProject && newProjectName.trim().length === 0) {
      setErr("Enter a name for the new project or pick an existing project.");
      return;
    }
    setErr(null);
    setBusy(true);
    try {
      await onCreate(
        creatingProject
          ? {
              captain_name: trimmed,
              captain_avatar: avatar,
              project_id: null,
              new_project_name: newProjectName.trim(),
              sandbox_profile_id: sandboxProfileId,
            }
          : {
              captain_name: trimmed,
              captain_avatar: avatar,
              project_id: projectId || null,
              sandbox_profile_id: sandboxProfileId,
            },
      );
      onClose();
    } catch (eObj) {
      setErr(eObj instanceof Error ? eObj.message : "Failed creating Captain.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <div
      className="modal-backdrop"
      role="presentation"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) {
          onClose();
        }
      }}
    >
      <form
        ref={dialogRef}
        className={`capy-captain-modal ${avatarRowOpen ? "capy-captain-modal-expanded" : ""}`}
        role="dialog"
        aria-modal="true"
        aria-label="New Captain"
        tabIndex={-1}
        onSubmit={(e) => void handleSubmit(e)}
      >
        <div className="capy-modal-top">
          <span className="capy-modal-heading">New Captain</span>
          <button
            type="button"
            className="icon-btn"
            aria-label="Close modal"
            onClick={onClose}
          >
            ✕
          </button>
        </div>

        <div className="capy-avatar-stage">
          <button
            type="button"
            className="capy-avatar-btn"
            onClick={() => setAvatarRowOpen((v) => !v)}
            title="Choose Captain icon"
            aria-label="Choose Captain avatar"
          >
            <AvatarPortrait avatarId={avatar} name={name || "Captain"} size={64} isCaptain />
          </button>
          <button
            type="button"
            className="capy-avatar-caption"
            onClick={() => setAvatarRowOpen((v) => !v)}
          >
            {avatarRowOpen ? "Hide icons" : "Change icon"}
          </button>
          {avatarRowOpen && (
            <AvatarPicker value={avatar} onChange={setAvatar} isCaptain />
          )}
        </div>

        <input
          id="cap-name"
          aria-label="Captain name"
          className="capy-name-input"
          value={name}
          onChange={(e) => setName(e.target.value)}
          placeholder="Captain"
          required
          autoFocus
        />

        <div className="capy-field-row">
          <label htmlFor="cap-project" className="capy-row-label">
            Project
          </label>
          <select
            id="cap-project"
            className="capy-row-select"
            value={projectId}
            onChange={(e) => {
              setProjectId(e.target.value);
              setErr(null);
            }}
          >
            <option value="">No project</option>
            {buildProjectHierarchyOptions(projects).map((opt) => (
              <option key={opt.id} value={opt.id}>
                {opt.pathLabel}
              </option>
            ))}
            <option value={CREATE_NEW_PROJECT_SENTINEL}>+ New project...</option>
          </select>
        </div>

        {creatingProject && (
          <div className="capy-new-project-box">
            <label htmlFor="cap-new-proj" className="m-label">
              New project name
            </label>
            <input
              id="cap-new-proj"
              className="m-input"
              value={newProjectName}
              onChange={(e) => setNewProjectName(e.target.value)}
              placeholder="mobile-launch"
              required
              autoFocus
            />
          </div>
        )}

        <SandboxPickerField
          id="cap-sandbox"
          label="Sandbox"
          variant="row"
          profiles={sandboxProfiles}
          value={sandboxProfileId}
          inheritLabel={captainInheritLabel(selectedProject, sandboxProfiles)}
          disabled={busy}
          onChange={(next) => {
            setSandboxProfileId(next);
            setErr(null);
          }}
          onOpenSandboxSettings={onOpenSandboxSettings}
        />

        {err && <div className="m-banner m-banner-err">{err}</div>}

        <button
          type="submit"
          className="capy-create-btn"
          disabled={
            busy ||
            name.trim().length === 0 ||
            (creatingProject && newProjectName.trim().length === 0)
          }
        >
          {busy ? "Creating..." : "Create Captain"}
        </button>
      </form>
    </div>
  );
}

export function EditCaptainModal({
  open,
  mission,
  projects,
  sandboxProfiles = NO_SANDBOX_PROFILES,
  onOpenSandboxSettings,
  onClose,
  onSave,
}: {
  readonly open: boolean;
  readonly mission: Mission | null;
  readonly projects: readonly Project[];
  readonly sandboxProfiles?: readonly SandboxProfile[];
  readonly onOpenSandboxSettings?: (() => void) | undefined;
  readonly onClose: () => void;
  readonly onSave: (
    missionId: string,
    payload: {
      readonly captain_name: string;
      readonly captain_avatar: string;
      readonly project_id: string | null;
      readonly new_project_name?: string;
      /** null inherits from the project. */
      readonly sandbox_profile_id: string | null;
    },
  ) => Promise<void>;
}) {
  const [name, setName] = useState("");
  const [avatar, setAvatar] = useState("nova");
  const [avatarRowOpen, setAvatarRowOpen] = useState(false);
  const [projectId, setProjectId] = useState<string>("");
  const [newProjectName, setNewProjectName] = useState("");
  const [sandboxProfileId, setSandboxProfileId] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const loadedMissionKeyRef = useRef<string | null>(null);

  useEffect(() => {
    const key = open && mission ? mission.id : null;
    if (key && loadedMissionKeyRef.current !== key && mission) {
      setName(mission.captain_name);
      setAvatar(mission.captain_avatar || "nova");
      setProjectId(mission.project_id ?? "");
      setNewProjectName("");
      setSandboxProfileId(mission.sandbox_profile_id ?? null);
      setAvatarRowOpen(false);
      setErr(null);
    }
    loadedMissionKeyRef.current = key;
  }, [open, mission]);

  const dialogRef = useModalDialog<HTMLFormElement>({
    open: open && mission !== null,
    onClose,
    closeDisabled: busy,
  });

  if (!open || !mission) {
    return null;
  }

  const creatingProject = projectId === CREATE_NEW_PROJECT_SENTINEL;
  const selectedProject = creatingProject
    ? null
    : (projects.find((p) => p.id === projectId) ?? null);

  async function handleSubmit(e: FormEvent) {
    e.preventDefault();
    if (!mission) {
      return;
    }
    const trimmed = name.trim();
    if (!trimmed) {
      setErr("Captain name cannot be empty.");
      return;
    }
    if (creatingProject && newProjectName.trim().length === 0) {
      setErr("Enter a name for the new project or pick an existing project.");
      return;
    }
    setErr(null);
    setBusy(true);
    try {
      await onSave(
        mission.id,
        creatingProject
          ? {
              captain_name: trimmed,
              captain_avatar: avatar,
              project_id: null,
              new_project_name: newProjectName.trim(),
              sandbox_profile_id: sandboxProfileId,
            }
          : {
              captain_name: trimmed,
              captain_avatar: avatar,
              project_id: projectId || null,
              sandbox_profile_id: sandboxProfileId,
            },
      );
      onClose();
    } catch (eObj) {
      setErr(eObj instanceof Error ? eObj.message : "Failed updating Captain.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <div
      className="modal-backdrop"
      role="presentation"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget && !busy) {
          onClose();
        }
      }}
    >
      <form
        ref={dialogRef}
        className={`capy-captain-modal ${avatarRowOpen ? "capy-captain-modal-expanded" : ""}`}
        role="dialog"
        aria-modal="true"
        aria-label="Edit Captain"
        tabIndex={-1}
        onSubmit={(e) => void handleSubmit(e)}
      >
        <div className="capy-modal-top">
          <span className="capy-modal-heading">Edit Captain</span>
          <button
            type="button"
            className="icon-btn"
            aria-label="Close modal"
            disabled={busy}
            onClick={onClose}
          >
            ✕
          </button>
        </div>

        <div className="capy-avatar-stage">
          <button
            type="button"
            className="capy-avatar-btn"
            onClick={() => setAvatarRowOpen((v) => !v)}
            title="Choose Captain icon"
            aria-label="Choose Captain avatar"
          >
            <AvatarPortrait
              avatarId={avatar}
              name={name || mission.captain_name}
              size={64}
              isCaptain
            />
          </button>
          <button
            type="button"
            className="capy-avatar-caption"
            onClick={() => setAvatarRowOpen((v) => !v)}
          >
            {avatarRowOpen ? "Hide icons" : "Change icon"}
          </button>
          {avatarRowOpen && (
            <AvatarPicker value={avatar} onChange={setAvatar} isCaptain />
          )}
        </div>

        <input
          id="edit-cap-name"
          aria-label="Captain name"
          className="capy-name-input"
          value={name}
          onChange={(e) => setName(e.target.value)}
          placeholder="Captain"
          required
          autoFocus
        />

        <div className="capy-field-row">
          <label htmlFor="edit-cap-project" className="capy-row-label">
            Project
          </label>
          <select
            id="edit-cap-project"
            className="capy-row-select"
            value={projectId}
            onChange={(e) => {
              setProjectId(e.target.value);
              setErr(null);
            }}
          >
            <option value="">No project (Unassigned)</option>
            {buildProjectHierarchyOptions(projects).map((opt) => (
              <option key={opt.id} value={opt.id}>
                {opt.pathLabel}
              </option>
            ))}
            <option value={CREATE_NEW_PROJECT_SENTINEL}>+ Create new project...</option>
          </select>
        </div>

        {creatingProject && (
          <div className="capy-new-project-box">
            <label htmlFor="edit-cap-new-proj" className="m-label">
              New project name
            </label>
            <input
              id="edit-cap-new-proj"
              className="m-input"
              value={newProjectName}
              onChange={(e) => setNewProjectName(e.target.value)}
              placeholder="mobile-launch"
              required
              autoFocus
            />
          </div>
        )}

        <SandboxPickerField
          id="edit-cap-sandbox"
          label="Sandbox"
          variant="row"
          profiles={sandboxProfiles}
          value={sandboxProfileId}
          inheritLabel={captainInheritLabel(selectedProject, sandboxProfiles)}
          disabled={busy}
          onChange={(next) => {
            setSandboxProfileId(next);
            setErr(null);
          }}
          onOpenSandboxSettings={onOpenSandboxSettings}
        />

        {err && <div className="m-banner m-banner-err">{err}</div>}

        <div className="capy-modal-actions">
          <button
            type="button"
            className="capy-cancel-btn"
            disabled={busy}
            onClick={onClose}
          >
            Cancel
          </button>
          <button
            type="submit"
            className="capy-create-btn"
            disabled={
              busy ||
              name.trim().length === 0 ||
              (creatingProject && newProjectName.trim().length === 0)
            }
          >
            {busy ? "Saving..." : "Save Changes"}
          </button>
        </div>
      </form>
    </div>
  );
}

export function NewProjectModal({
  open,
  projects = [],
  initialParentProjectId = null,
  sandboxProfiles = NO_SANDBOX_PROFILES,
  onOpenSandboxSettings,
  onClose,
  onCreate,
}: {
  readonly open: boolean;
  readonly projects?: readonly Project[];
  readonly initialParentProjectId?: string | null;
  readonly sandboxProfiles?: readonly SandboxProfile[];
  readonly onOpenSandboxSettings?: (() => void) | undefined;
  readonly onClose: () => void;
  readonly onCreate: (payload: {
    readonly name: string;
    readonly description: string;
    readonly workspace_dir: string;
    readonly parent_project_id: string | null;
    /** null leaves the project without a default sandbox. */
    readonly sandbox_profile_id: string | null;
  }) => Promise<void>;
}) {
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [workspaceDir, setWorkspaceDir] = useState("");
  const [parentProjectId, setParentProjectId] = useState<string>(initialParentProjectId ?? "");
  const [sandboxProfileId, setSandboxProfileId] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    if (open) {
      setName("");
      setDescription("");
      setWorkspaceDir("");
      setParentProjectId(initialParentProjectId ?? "");
      setSandboxProfileId(null);
      setErr(null);
    }
  }, [open, initialParentProjectId]);

  const parentOptions = buildProjectHierarchyOptions(projects, { movingSubtreeHeight: 1 });

  async function handleSubmit(e: FormEvent) {
    e.preventDefault();
    setErr(null);
    setBusy(true);
    try {
      await onCreate({
        name: name.trim(),
        description: description.trim(),
        workspace_dir: workspaceDir.trim(),
        parent_project_id: parentProjectId || null,
        sandbox_profile_id: sandboxProfileId,
      });
      onClose();
    } catch (eObj) {
      setErr(eObj instanceof Error ? eObj.message : "Failed creating project.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      open={open}
      title="New Project"
      subtitle="Group related Captains together in your sidebar."
      onClose={onClose}
    >
      <form className="modal-form" onSubmit={(e) => void handleSubmit(e)}>
        <div className="m-field">
          <label htmlFor="proj-name" className="m-label">
            Project name
          </label>
          <input
            id="proj-name"
            className="m-input"
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="mobile-launch"
            required
            autoFocus
          />
        </div>
        {parentOptions.length > 0 && (
          <div className="m-field">
            <label htmlFor="proj-parent" className="m-label">
              Parent project
            </label>
            <select
              id="proj-parent"
              className="m-select"
              value={parentProjectId}
              onChange={(e) => setParentProjectId(e.target.value)}
            >
              <option value="">None (Top-level)</option>
              {parentOptions.map((opt) => (
                <option key={opt.id} value={opt.id}>
                  {opt.pathLabel}
                </option>
              ))}
            </select>
          </div>
        )}
        <div className="m-field">
          <label htmlFor="proj-desc" className="m-label">
            Description (optional)
          </label>
          <input
            id="proj-desc"
            className="m-input"
            value={description}
            onChange={(e) => setDescription(e.target.value)}
            placeholder="Release planning, API specs, and launch docs"
          />
        </div>
        <div className="m-field">
          <label htmlFor="proj-dir" className="m-label">
            Workspace folder (optional)
          </label>
          <input
            id="proj-dir"
            className="m-input mono"
            value={workspaceDir}
            onChange={(e) => setWorkspaceDir(e.target.value)}
            placeholder="~/code/mobile-launch"
          />
        </div>
        <SandboxPickerField
          id="proj-sandbox"
          label="Default sandbox"
          profiles={sandboxProfiles}
          value={sandboxProfileId}
          inheritLabel={PROJECT_NO_SANDBOX_LABEL}
          disabled={busy}
          hint="Captains in this project run here unless they have a sandbox of their own."
          onChange={setSandboxProfileId}
          onOpenSandboxSettings={onOpenSandboxSettings}
        />

        {err && <div className="m-banner m-banner-err">{err}</div>}

        <div className="modal-actions">
          <button type="button" className="btn-pill btn-pill-ghost" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            className="btn-pill btn-pill-accent"
            disabled={busy || name.trim().length === 0}
          >
            {busy ? "Creating..." : "Create Project"}
          </button>
        </div>
      </form>
    </Modal>
  );
}

export function EditProjectModal({
  open,
  project,
  projects,
  sandboxProfiles = NO_SANDBOX_PROFILES,
  onOpenSandboxSettings,
  onClose,
  onSave,
}: {
  readonly open: boolean;
  readonly project: Project | null;
  readonly projects: readonly Project[];
  readonly sandboxProfiles?: readonly SandboxProfile[];
  readonly onOpenSandboxSettings?: (() => void) | undefined;
  readonly onClose: () => void;
  readonly onSave: (
    projectId: string,
    payload: {
      readonly name: string;
      readonly description: string;
      readonly parent_project_id: string | null;
      /** null leaves the project without a default sandbox. */
      readonly sandbox_profile_id: string | null;
    },
  ) => Promise<void>;
}) {
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [parentProjectId, setParentProjectId] = useState<string>("");
  const [sandboxProfileId, setSandboxProfileId] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const loadedKeyRef = useRef<string | null>(null);

  useEffect(() => {
    const key = open && project ? project.id : null;
    if (key && loadedKeyRef.current !== key && project) {
      setName(project.name);
      setDescription(project.description);
      setParentProjectId(project.parent_project_id ?? "");
      setSandboxProfileId(project.sandbox_profile_id ?? null);
      setErr(null);
    }
    loadedKeyRef.current = key;
  }, [open, project]);

  if (!open || !project) {
    return null;
  }

  const subtreeHeight = getProjectSubtreeHeight(project.id, projects);
  const parentOptions = buildProjectHierarchyOptions(projects, {
    excludeSubtreeOfId: project.id,
    movingSubtreeHeight: subtreeHeight,
  });

  async function handleSubmit(e: FormEvent) {
    e.preventDefault();
    if (!project) {
      return;
    }
    const trimmed = name.trim();
    if (!trimmed) {
      setErr("Project name cannot be empty.");
      return;
    }
    setErr(null);
    setBusy(true);
    try {
      await onSave(project.id, {
        name: trimmed,
        description: description.trim(),
        parent_project_id: parentProjectId || null,
        sandbox_profile_id: sandboxProfileId,
      });
      onClose();
    } catch (eObj) {
      setErr(eObj instanceof Error ? eObj.message : "Failed updating project.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      open={open}
      title="Edit Project"
      subtitle="Rename this project or change where it sits in your sidebar hierarchy."
      onClose={() => {
        if (!busy) {
          onClose();
        }
      }}
    >
      <form className="modal-form" onSubmit={(e) => void handleSubmit(e)}>
        <div className="m-field">
          <label htmlFor="edit-proj-name" className="m-label">
            Project name
          </label>
          <input
            id="edit-proj-name"
            className="m-input"
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="mobile-launch"
            maxLength={80}
            required
            autoFocus
          />
        </div>
        <div className="m-field">
          <label htmlFor="edit-proj-parent" className="m-label">
            Parent project
          </label>
          <select
            id="edit-proj-parent"
            className="m-select"
            value={parentProjectId}
            onChange={(e) => setParentProjectId(e.target.value)}
          >
            <option value="">None (Top-level)</option>
            {parentOptions.map((opt) => (
              <option key={opt.id} value={opt.id}>
                {opt.pathLabel}
              </option>
            ))}
          </select>
        </div>
        <div className="m-field">
          <label htmlFor="edit-proj-desc" className="m-label">
            Description (optional)
          </label>
          <input
            id="edit-proj-desc"
            className="m-input"
            value={description}
            onChange={(e) => setDescription(e.target.value)}
            placeholder="Release planning, API specs, and launch docs"
          />
        </div>
        <SandboxPickerField
          id="edit-proj-sandbox"
          label="Default sandbox"
          profiles={sandboxProfiles}
          value={sandboxProfileId}
          inheritLabel={PROJECT_NO_SANDBOX_LABEL}
          disabled={busy}
          hint="Captains in this project run here unless they have a sandbox of their own. A change applies from their next turn."
          onChange={setSandboxProfileId}
          onOpenSandboxSettings={onOpenSandboxSettings}
        />

        {err && <div className="m-banner m-banner-err">{err}</div>}

        <div className="modal-actions">
          <button
            type="button"
            className="btn-pill btn-pill-ghost"
            disabled={busy}
            onClick={onClose}
          >
            Cancel
          </button>
          <button
            type="submit"
            className="btn-pill btn-pill-accent"
            data-action="save-project-edit"
            disabled={busy || name.trim().length === 0}
          >
            {busy ? "Saving..." : "Save Changes"}
          </button>
        </div>
      </form>
    </Modal>
  );
}

export function NewWorkerModal({
  open,
  parentLabel,
  depth,
  hillclimbEnabled = false,
  workerDefaults,
  liveModels,
  planUsage,
  sandboxProfiles = NO_SANDBOX_PROFILES,
  sandboxInheritLabel = "Inherit from Captain",
  onOpenSandboxSettings,
  onClose,
  onSpawn,
}: {
  readonly open: boolean;
  readonly parentLabel: string;
  readonly depth: number;
  readonly hillclimbEnabled?: boolean | undefined;
  readonly workerDefaults: WorkerDefaults;
  readonly liveModels: readonly LiveModelInfo[];
  readonly planUsage: readonly PlanUsageSummary[];
  readonly sandboxProfiles?: readonly SandboxProfile[];
  /** What the crewmate gets when no profile is picked, spelled out. */
  readonly sandboxInheritLabel?: string;
  readonly onOpenSandboxSettings?: (() => void) | undefined;
  readonly onClose: () => void;
  readonly onSpawn: (payload: {
    readonly name: string;
    readonly avatar: string;
    readonly title: string;
    readonly role?: WorkerRole;
    readonly prompt: string;
    readonly provider?: ProviderPlan;
    readonly model?: string;
    readonly reasoning_effort?: ReasoningEffort;
    /** Set only when a profile was picked; without it the daemon decides. */
    readonly sandbox_profile_id?: string;
  }) => Promise<void>;
}) {
  const connectedPlans = planUsage.filter((p) => p.account_count > 0);
  const firstConnectedProvider = connectedPlans[0]?.plan ?? workerDefaults.default_provider;
  const [name, setName] = useState("");
  const [avatar, setAvatar] = useState("scout");
  const [iconsOpen, setIconsOpen] = useState(false);
  const [title, setTitle] = useState("");
  const [role, setRole] = useState<WorkerRole>("general");
  const [prompt, setPrompt] = useState("");
  const [useDefault, setUseDefault] = useState(true);
  const [provider, setProvider] = useState<ProviderPlan>(firstConnectedProvider);
  const [model, setModel] = useState(workerDefaults.default_model);
  const [reasoning, setReasoning] = useState<ReasoningEffort>(workerDefaults.default_reasoning);
  const [sandboxProfileId, setSandboxProfileId] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const wasOpenRef = useRef(false);

  useEffect(() => {
    const justOpened = open && !wasOpenRef.current;
    wasOpenRef.current = open;
    if (justOpened) {
      setSandboxProfileId(null);
      setIconsOpen(false);
      setRole("general");
      const targetProv = connectedPlans.some((p) => p.plan === workerDefaults.default_provider)
        ? workerDefaults.default_provider
        : firstConnectedProvider;
      const def = defaultModelSpec(targetProv, liveModels);
      setUseDefault(true);
      setProvider(targetProv);
      setModel(
        targetProv === workerDefaults.default_provider ? workerDefaults.default_model : def.id,
      );
      setReasoning(workerDefaults.default_reasoning);
      setErr(null);
    }
  }, [open, workerDefaults, firstConnectedProvider, liveModels, connectedPlans]);

  const isProviderConnected = connectedPlans.some((p) => p.plan === provider);
  const models = modelsForProvider(provider, liveModels, isProviderConnected);
  const activeSpec = findModelSpec(provider, model, liveModels);
  const defSpec = findModelSpec(
    workerDefaults.default_provider,
    workerDefaults.default_model,
    liveModels,
  );

  async function handleSubmit(e: FormEvent) {
    e.preventDefault();
    setErr(null);
    setBusy(true);
    try {
      const sandbox = sandboxProfileId ? { sandbox_profile_id: sandboxProfileId } : {};
      const roleField = role !== "general" ? { role } : {};
      const payload = useDefault
        ? {
            name: name.trim(),
            avatar,
            title: title.trim() || name.trim(),
            ...roleField,
            prompt: prompt.trim(),
            ...sandbox,
          }
        : {
            name: name.trim(),
            avatar,
            title: title.trim() || name.trim(),
            ...roleField,
            prompt: prompt.trim(),
            provider,
            model: activeSpec.id,
            reasoning_effort: reasoning,
            ...sandbox,
          };
      await onSpawn(payload);
      setName("");
      setTitle("");
      setRole("general");
      setPrompt("");
      onClose();
    } catch (eObj) {
      setErr(eObj instanceof Error ? eObj.message : "Failed spawning crewmate.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      open={open}
      title="New Crewmate"
      subtitle={`Spun up under ${parentLabel} · Depth ${depth}`}
      onClose={onClose}
    >
      <form className="modal-form" onSubmit={(e) => void handleSubmit(e)}>
        <div className="m-field">
          <span className="m-label">Icon</span>
          <div className="crewmate-icon-field">
            <AvatarPortrait avatarId={avatar} name={name || "Crewmate"} size={36} />
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              aria-expanded={iconsOpen}
              onClick={() => setIconsOpen((v) => !v)}
            >
              {iconsOpen ? "Hide icons" : "Change icon"}
            </button>
          </div>
          {iconsOpen && <AvatarPicker value={avatar} onChange={setAvatar} isCaptain={false} />}
        </div>

        <div className="m-grid-2">
          <div className="m-field">
            <label htmlFor="wrk-name" className="m-label">
              Crewmate name
            </label>
            <input
              id="wrk-name"
              className="m-input"
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder="Cipher"
              required
              autoFocus
            />
          </div>
          <div className="m-field">
            <label htmlFor="wrk-title" className="m-label">
              Focus
            </label>
            <input
              id="wrk-title"
              className="m-input"
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              placeholder="Session rotation spec"
              required
            />
          </div>
        </div>

        {hillclimbEnabled && (
          <div className="m-field">
            <label htmlFor="wrk-role" className="m-label">
              Specialist role
            </label>
            <select
              id="wrk-role"
              className="m-select"
              value={role}
              onChange={(e) => setRole(e.target.value as WorkerRole)}
            >
              <option value="general">General (default)</option>
              {SPECIALIST_ROLES.map((r) => (
                <option key={r} value={r}>
                  {WORKER_ROLE_LABELS[r]}
                </option>
              ))}
            </select>
          </div>
        )}

        <label className="toggle-card">
          <div className="toggle-copy">
            <span className="toggle-title">Use default crewmate profile</span>
            <span className="toggle-sub">
              {providerLabel(workerDefaults.default_provider)} · {defSpec.label} ·{" "}
              {REASONING_LABELS[workerDefaults.default_reasoning]}
            </span>
          </div>
          <input
            type="checkbox"
            className="toggle-check"
            checked={useDefault}
            onChange={(e) => setUseDefault(e.target.checked)}
          />
        </label>

        {!useDefault && (
          <div className="m-grid-3">
            <div className="m-field">
              <label htmlFor="wrk-provider" className="m-label">
                Provider
              </label>
              <select
                id="wrk-provider"
                className="m-select"
                value={provider}
                disabled={connectedPlans.length === 0}
                onChange={(e) => {
                  const next = e.target.value as ProviderPlan;
                  const def = defaultModelSpec(next, liveModels);
                  setProvider(next);
                  setModel(def.id);
                  setReasoning(def.defaultEffort);
                }}
              >
                {(connectedPlans.length > 0
                  ? PROVIDER_PLANS.filter((p) => connectedPlans.some((cp) => cp.plan === p.id))
                  : PROVIDER_PLANS
                ).map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.label}
                  </option>
                ))}
              </select>
            </div>
            <div className="m-field">
              <label htmlFor="wrk-model" className="m-label">
                Model
              </label>
              <select
                id="wrk-model"
                className="m-select"
                value={models.length > 0 ? activeSpec.id : ""}
                disabled={models.length === 0}
                onChange={(e) => {
                  const spec = findModelSpec(provider, e.target.value, liveModels);
                  setModel(spec.id);
                  if (!spec.supportedEfforts.includes(reasoning)) {
                    setReasoning(spec.defaultEffort);
                  }
                }}
              >
                {models.length === 0 ? (
                  <option value="">Connect a plan first</option>
                ) : (
                  models.map((m) => (
                    <option key={m.id} value={m.id}>
                      {m.label}
                    </option>
                  ))
                )}
              </select>
            </div>
            <div className="m-field">
              <label htmlFor="wrk-reasoning" className="m-label">
                Reasoning
              </label>
              <select
                id="wrk-reasoning"
                className="m-select"
                value={reasoning}
                onChange={(e) => setReasoning(e.target.value as ReasoningEffort)}
              >
                {activeSpec.supportedEfforts.map((eff) => (
                  <option key={eff} value={eff}>
                    {REASONING_LABELS[eff]}
                  </option>
                ))}
              </select>
            </div>
          </div>
        )}

        <div className="m-field">
          <label htmlFor="wrk-prompt" className="m-label">
            Task instructions
          </label>
          <textarea
            id="wrk-prompt"
            className="m-textarea"
            rows={3}
            value={prompt}
            onChange={(e) => setPrompt(e.target.value)}
            placeholder="What should this crewmate focus on?"
            required
          />
        </div>

        <SandboxPickerField
          id="wrk-sandbox"
          label="Sandbox"
          profiles={sandboxProfiles}
          value={sandboxProfileId}
          inheritLabel={sandboxInheritLabel}
          disabled={busy}
          onChange={setSandboxProfileId}
          onOpenSandboxSettings={onOpenSandboxSettings}
        />

        {err && <div className="m-banner m-banner-err">{err}</div>}

        <div className="modal-actions">
          <button type="button" className="btn-pill btn-pill-ghost" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="btn-pill btn-pill-accent" disabled={busy}>
            {busy ? "Spawning..." : "Spawn Crewmate"}
          </button>
        </div>
      </form>
    </Modal>
  );
}

export function WorkspaceFileModal({
  open,
  existingFile,
  initialFolder = "",
  onClose,
  onSave,
}: {
  readonly open: boolean;
  readonly existingFile: SharedFile | null;
  readonly initialFolder?: string;
  readonly onClose: () => void;
  readonly onSave: (path: string, content: string) => Promise<void>;
}) {
  const [path, setPath] = useState("");
  const [content, setContent] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const wasOpenRef = useRef(false);

  useEffect(() => {
    const justOpened = open && !wasOpenRef.current;
    wasOpenRef.current = open;
    if (!justOpened) {
      return;
    }
    if (existingFile) {
      setPath(existingFile.path);
      setContent(existingFile.content);
    } else {
      const cleanFolder = initialFolder.replace(/^\/+|\/+$/g, "");
      setPath(cleanFolder ? `${cleanFolder}/` : "");
      setContent("");
    }
    setErr(null);
  }, [existingFile, initialFolder, open]);

  async function handleSubmit(e: FormEvent) {
    e.preventDefault();
    setErr(null);
    setBusy(true);
    try {
      await onSave(path.trim(), content);
      onClose();
    } catch (eObj) {
      setErr(eObj instanceof Error ? eObj.message : "Failed saving file.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      open={open}
      title={existingFile ? existingFile.path : "New Shared File"}
      subtitle="Visible to this Captain and all nested crewmates in the fleet."
      wide
      onClose={onClose}
    >
      <form className="modal-form" onSubmit={(e) => void handleSubmit(e)}>
        {!existingFile && (
          <div className="m-field">
            <label htmlFor="ws-file-path" className="m-label">
              File path
            </label>
            <input
              id="ws-file-path"
              className="m-input mono"
              value={path}
              onChange={(e) => setPath(e.target.value)}
              placeholder="notes/spec.md"
              required
              autoFocus
            />
          </div>
        )}
        <div className="m-field">
          <label htmlFor="ws-file-content" className="m-label">
            Content
          </label>
          <textarea
            id="ws-file-content"
            className="m-textarea mono"
            rows={12}
            value={content}
            onChange={(e) => setContent(e.target.value)}
            placeholder="# Shared Notes"
          />
        </div>

        {err && <div className="m-banner m-banner-err">{err}</div>}

        <div className="modal-actions">
          <button type="button" className="btn-pill btn-pill-ghost" onClick={onClose}>
            Close
          </button>
          <button type="submit" className="btn-pill btn-pill-accent" disabled={busy}>
            {busy ? "Saving..." : "Save File"}
          </button>
        </div>
      </form>
    </Modal>
  );
}
