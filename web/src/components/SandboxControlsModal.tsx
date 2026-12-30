import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import type { CaptainClient } from "../api/client";
import { openExternalUrl } from "../api/externalLink";
import type {
  Mission,
  Project,
  SandboxExposedPortResponse,
  SandboxInstance,
  SandboxKindInfo,
  SandboxProfile,
  SandboxSnapshotResponse,
  Worker,
} from "../api/types";
import {
  captainInheritLabel,
  crewmateInheritLabel,
  describeSandboxError,
  describeSandboxPlacement,
  effectiveSandboxSummary,
  findAgentSandboxInstance,
  formatSandboxAge,
  formatSandboxResources,
  gateSandboxAction,
  liveSandboxInstances,
  resolveEffectiveSandboxProfile,
  safeSandboxUrl,
  sandboxActionLabel,
  sandboxCapabilitiesForInstance,
  sandboxControlsNote,
  sandboxExposeAlwaysPublic,
  sandboxExposePortNote,
  sandboxFixedExposePort,
  sandboxKindLabel,
  sandboxSnapshotNote,
  sandboxSourceLabel,
  sandboxStateLabel,
  sandboxStateTone,
  sandboxTopologyLabel,
  validateSandboxPort,
  validateSandboxSnapshotId,
  validateSandboxVmName,
  visibleSandboxActions,
  type SandboxAction,
  type SandboxErrorText,
} from "../utils/sandboxes";
import { Modal } from "./Modal";
import { SandboxPickerField, SandboxStateDot } from "./SandboxPicker";
import { SandboxInlineText } from "./SandboxProviderIcons";

type ActionPanel = "fork" | "snapshot" | "restore" | "expose_port" | "destroy";

function isPanelAction(action: SandboxAction): action is ActionPanel {
  return action !== "pause" && action !== "resume";
}

const BUSY_LABELS: Record<SandboxAction, string> = {
  pause: "Pausing...",
  resume: "Resuming...",
  fork: "Forking...",
  snapshot: "Saving...",
  restore: "Restoring...",
  expose_port: "Exposing...",
  destroy: "Destroying...",
};

function CopyButton({ text, label = "Copy" }: { readonly text: string; readonly label?: string }) {
  const [copied, setCopied] = useState(false);
  const timerRef = useRef<number | null>(null);

  useEffect(
    () => () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
    },
    [],
  );

  function handleCopy() {
    if (typeof navigator === "undefined" || !navigator.clipboard?.writeText) {
      return;
    }
    void navigator.clipboard
      .writeText(text)
      .then(() => {
        setCopied(true);
        if (timerRef.current !== null) {
          window.clearTimeout(timerRef.current);
        }
        timerRef.current = window.setTimeout(() => setCopied(false), 1600);
      })
      .catch(() => undefined);
  }

  return (
    <button type="button" className="btn-pill btn-pill-subtle" onClick={handleCopy}>
      {copied ? "Copied" : label}
    </button>
  );
}

export function SandboxErrorBanner({ error }: { readonly error: SandboxErrorText }) {
  return (
    <div className="m-banner m-banner-err sbx-error" role="alert">
      <span>{error.message}</span>
      {error.hint && (
        <span className="sbx-error-hint">
          <SandboxInlineText text={error.hint} />
        </span>
      )}
    </div>
  );
}

/** An address a provider handed back: shown as text, and opened only once it has passed the safety check. */
function SandboxAddress({
  rawUrl,
  openLabel,
}: {
  readonly rawUrl: string;
  readonly openLabel: string;
}) {
  const safeUrl = safeSandboxUrl(rawUrl);
  if (!safeUrl) {
    return (
      <div className="sbx-address sbx-address-blocked">
        <span className="sbx-address-note">
          The provider returned an address that is not https, so it is not offered as a link.
        </span>
      </div>
    );
  }
  return (
    <div className="sbx-address">
      <span className="sbx-address-url mono" title={safeUrl}>
        {safeUrl}
      </span>
      <span className="sbx-address-actions">
        <CopyButton text={safeUrl} />
        <button
          type="button"
          className="btn-pill btn-pill-subtle"
          data-action="open-sandbox-url"
          onClick={() => openExternalUrl(safeUrl)}
        >
          {openLabel} ↗
        </button>
      </span>
    </div>
  );
}

interface SandboxInstanceCardProps {
  readonly instance: SandboxInstance;
  readonly profiles: readonly SandboxProfile[];
  readonly kinds: readonly SandboxKindInfo[];
  readonly client: CaptainClient;
  /** Who runs in this VM, such as `Captain Nova and crew`. */
  readonly ownerLabel: string;
  /** Marks the VM the open room's agent runs in. */
  readonly primary?: boolean;
  /** Called after any action, successful or not, so the list can be read again. */
  readonly onChanged: () => void | Promise<void>;
}

/** One VM with its details and the controls its backend supports. */
export function SandboxInstanceCard({
  instance,
  profiles,
  kinds,
  client,
  ownerLabel,
  primary = false,
  onChanged,
}: SandboxInstanceCardProps) {
  const [busy, setBusy] = useState<SandboxAction | null>(null);
  const [panel, setPanel] = useState<ActionPanel | null>(null);
  const [error, setError] = useState<SandboxErrorText | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [forkName, setForkName] = useState("");
  const [snapshotName, setSnapshotName] = useState("");
  const [restoreId, setRestoreId] = useState("");
  const fixedPort = sandboxFixedExposePort(instance.provider_kind);
  const [port, setPort] = useState(fixedPort !== null ? String(fixedPort) : "");
  const [exposePublic, setExposePublic] = useState(false);
  const [panelErr, setPanelErr] = useState<string | null>(null);
  const [snapshot, setSnapshot] = useState<SandboxSnapshotResponse | null>(null);
  const [exposed, setExposed] = useState<SandboxExposedPortResponse | null>(null);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const profile = profiles.find((p) => p.id === instance.profile_id);
  const caps = sandboxCapabilitiesForInstance(instance, profiles, kinds);
  const actions = visibleSandboxActions(instance, caps);
  const kindLabel = sandboxKindLabel(instance.provider_kind);
  const tone = sandboxStateTone(instance.state);
  const vmName = instance.provider_vm_name || instance.provider_vm_id;
  const resources = formatSandboxResources(instance);
  const lastActive = formatSandboxAge(instance.last_active_at, Date.now() / 1000);
  const alwaysPublic = sandboxExposeAlwaysPublic(instance.provider_kind);
  const exposeNote = sandboxExposePortNote(instance.provider_kind);
  const snapshotNote = sandboxSnapshotNote(caps);
  const controlsNote = sandboxControlsNote(instance.provider_kind, caps);

  function openPanel(next: ActionPanel) {
    setError(null);
    setNotice(null);
    setPanelErr(null);
    setPanel((cur) => (cur === next ? null : next));
  }

  async function run(action: SandboxAction, task: () => Promise<string | null>) {
    setBusy(action);
    setError(null);
    setNotice(null);
    try {
      const message = await task();
      if (mountedRef.current) {
        setPanel(null);
        setNotice(message);
      }
    } catch (eObj) {
      if (mountedRef.current) {
        setError(
          describeSandboxError(eObj, `${sandboxActionLabel(action)} failed for this VM.`),
        );
      }
    } finally {
      if (mountedRef.current) {
        setBusy(null);
      }
      // why: a failed action still changes the VM (a refused destroy marks it failed), so the list is read again either way
      void onChanged();
    }
  }

  function handleDirect(action: "pause" | "resume") {
    void run(action, async () => {
      if (action === "pause") {
        await client.pauseSandboxInstance(instance.id);
        return "Paused. It wakes on the next turn.";
      }
      await client.resumeSandboxInstance(instance.id);
      return "Resumed.";
    });
  }

  function handleFork(e: FormEvent) {
    e.preventDefault();
    const problem = validateSandboxVmName(forkName);
    if (problem) {
      setPanelErr(problem);
      return;
    }
    void run("fork", async () => {
      const fork = await client.forkSandboxInstance(instance.id, forkName);
      setForkName("");
      return `Fork ${fork.provider_vm_name || fork.id} started. It is a detached copy: no agent runs in it.`;
    });
  }

  function handleSnapshot(e: FormEvent) {
    e.preventDefault();
    const problem = validateSandboxVmName(snapshotName);
    if (problem) {
      setPanelErr(problem);
      return;
    }
    void run("snapshot", async () => {
      const taken = await client.snapshotSandboxInstance(instance.id, snapshotName);
      if (mountedRef.current) {
        setSnapshot(taken);
        setSnapshotName("");
      }
      return null;
    });
  }

  function handleRestore(e: FormEvent) {
    e.preventDefault();
    const problem = validateSandboxSnapshotId(restoreId);
    if (problem) {
      setPanelErr(problem);
      return;
    }
    void run("restore", async () => {
      await client.restoreSandboxInstance(instance.id, restoreId);
      setRestoreId("");
      return "Restored. The next turn copies the shared workspace into the VM again.";
    });
  }

  function handleExpose(e: FormEvent) {
    e.preventDefault();
    const problem = validateSandboxPort(port, instance.provider_kind);
    if (problem) {
      setPanelErr(problem);
      return;
    }
    if (alwaysPublic && !exposePublic) {
      setPanelErr("Confirm that a public address is fine, or leave the port unexposed.");
      return;
    }
    void run("expose_port", async () => {
      const res = await client.exposeSandboxPort(instance.id, Number(port.trim()), exposePublic);
      if (mountedRef.current) {
        setExposed(res);
      }
      return null;
    });
  }

  function handleDestroy() {
    void run("destroy", async () => {
      await client.destroySandboxInstance(instance.id);
      return "Destroyed.";
    });
  }

  return (
    <article
      className={`sbx-vm ${primary ? "sbx-vm-primary" : ""} ${instance.detached ? "sbx-vm-detached" : ""}`}
      data-sandbox-instance={instance.id}
      data-sandbox-state={instance.state}
    >
      <header className="sbx-vm-head">
        <div className="sbx-vm-title">
          <SandboxStateDot tone={tone} />
          <span className="sbx-vm-name mono" title={`${instance.id} · ${instance.provider_vm_id}`}>
            {vmName}
          </span>
          <span className={`sbx-badge sbx-badge-${tone}`}>{sandboxStateLabel(instance.state)}</span>
          <span className="sbx-kind-badge">{kindLabel}</span>
          {primary && <span className="sbx-tag sbx-tag-accent">This room</span>}
          {instance.detached && (
            <span
              className="sbx-tag sbx-tag-detached"
              title="A manual copy. No agent runs in it; inspect it, expose a port, or destroy it."
            >
              Detached fork
            </span>
          )}
        </div>
        <span className="sbx-vm-owner" title={ownerLabel}>
          {ownerLabel}
        </span>
      </header>

      <dl className="sbx-vm-meta">
        {resources && (
          <div className="sbx-vm-meta-item">
            <dt>Resources</dt>
            <dd className="mono">{resources}</dd>
          </div>
        )}
        <div className="sbx-vm-meta-item">
          <dt>Profile</dt>
          <dd>{profile ? profile.name : instance.profile_id}</dd>
        </div>
        {instance.forked_from && (
          <div className="sbx-vm-meta-item">
            <dt>Forked from</dt>
            <dd className="mono">{instance.forked_from}</dd>
          </div>
        )}
        {lastActive && (
          <div className="sbx-vm-meta-item">
            <dt>Last active</dt>
            <dd>{lastActive}</dd>
          </div>
        )}
        <div className="sbx-vm-meta-item">
          <dt>Sandbox id</dt>
          <dd className="mono">{instance.id}</dd>
        </div>
      </dl>

      {instance.last_error && (
        <div className="m-banner m-banner-err sbx-vm-last-error" role="status">
          <span className="sbx-vm-last-error-label">Last error</span>
          <span>{instance.last_error}</span>
        </div>
      )}

      {instance.preview_url && (
        <div className="sbx-vm-preview">
          <span className="sbx-vm-section-label">Preview</span>
          <SandboxAddress rawUrl={instance.preview_url} openLabel="Open preview" />
        </div>
      )}

      <div className="sbx-vm-actions" role="group" aria-label={`Controls for ${vmName}`}>
        {actions.map((action) => {
          const gate = gateSandboxAction(action, instance, caps);
          const isBusy = busy === action;
          const label = isBusy ? BUSY_LABELS[action] : sandboxActionLabel(action);
          const className =
            action === "destroy"
              ? "btn-pill btn-pill-subtle btn-pill-danger-subtle"
              : `btn-pill btn-pill-subtle ${panel === action ? "sbx-action-open" : ""}`;
          return (
            <button
              key={action}
              type="button"
              className={className}
              data-sandbox-action={action}
              disabled={busy !== null || !gate.enabled}
              title={gate.enabled ? undefined : gate.reason}
              aria-expanded={isPanelAction(action) ? panel === action : undefined}
              onClick={() => {
                if (isPanelAction(action)) {
                  openPanel(action);
                } else {
                  handleDirect(action);
                }
              }}
            >
              {label}
            </button>
          );
        })}
      </div>

      {controlsNote && <span className="m-hint">{controlsNote}</span>}

      {panel === "fork" && (
        <form className="sbx-vm-panel" onSubmit={handleFork}>
          <label htmlFor={`sbx-fork-${instance.id}`} className="m-label">
            Name for the copy <span className="m-opt">(optional)</span>
          </label>
          <div className="sbx-vm-panel-row">
            <input
              id={`sbx-fork-${instance.id}`}
              className="m-input mono"
              value={forkName}
              onChange={(e) => {
                setForkName(e.target.value);
                setPanelErr(null);
              }}
              placeholder="experiment-1"
              autoFocus
            />
            <button type="submit" className="btn-pill btn-pill-accent" disabled={busy !== null}>
              {busy === "fork" ? BUSY_LABELS.fork : "Fork VM"}
            </button>
          </div>
          <span className="m-hint">
            A fork is a detached copy of this VM. No agent runs in it; inspect it, expose a port, or
            destroy it.
          </span>
          {panelErr && <div className="m-banner m-banner-err">{panelErr}</div>}
        </form>
      )}

      {panel === "snapshot" && (
        <form className="sbx-vm-panel" onSubmit={handleSnapshot}>
          <label htmlFor={`sbx-snap-${instance.id}`} className="m-label">
            Snapshot name <span className="m-opt">(optional)</span>
          </label>
          <div className="sbx-vm-panel-row">
            <input
              id={`sbx-snap-${instance.id}`}
              className="m-input mono"
              value={snapshotName}
              onChange={(e) => {
                setSnapshotName(e.target.value);
                setPanelErr(null);
              }}
              placeholder="before-upgrade"
              autoFocus
            />
            <button type="submit" className="btn-pill btn-pill-accent" disabled={busy !== null}>
              {busy === "snapshot" ? BUSY_LABELS.snapshot : "Save snapshot"}
            </button>
          </div>
          {snapshotNote && <span className="m-hint">{snapshotNote}</span>}
          {panelErr && <div className="m-banner m-banner-err">{panelErr}</div>}
        </form>
      )}

      {panel === "restore" && (
        <form className="sbx-vm-panel" onSubmit={handleRestore}>
          <label htmlFor={`sbx-restore-${instance.id}`} className="m-label">
            Snapshot id
          </label>
          <div className="sbx-vm-panel-row">
            <input
              id={`sbx-restore-${instance.id}`}
              className="m-input mono"
              value={restoreId}
              onChange={(e) => {
                setRestoreId(e.target.value);
                setPanelErr(null);
              }}
              placeholder={snapshot?.snapshot_id ?? "snap-1798495533"}
              autoFocus
            />
            <button type="submit" className="btn-pill btn-pill-accent" disabled={busy !== null}>
              {busy === "restore" ? BUSY_LABELS.restore : "Restore"}
            </button>
          </div>
          <span className="m-hint">
            Puts the VM's own state back: installed packages, home folder and provider sessions. The
            shared workspace on the host stays the truth and is copied in again on the next turn.
          </span>
          {panelErr && <div className="m-banner m-banner-err">{panelErr}</div>}
        </form>
      )}

      {panel === "expose_port" && (
        <form className="sbx-vm-panel" onSubmit={handleExpose}>
          <label htmlFor={`sbx-port-${instance.id}`} className="m-label">
            Port inside the VM
          </label>
          <div className="sbx-vm-panel-row">
            <input
              id={`sbx-port-${instance.id}`}
              className="m-input mono sbx-port-input"
              inputMode="numeric"
              value={port}
              readOnly={fixedPort !== null}
              onChange={(e) => {
                setPort(e.target.value);
                setPanelErr(null);
              }}
              placeholder="3000"
              autoFocus
            />
            <button type="submit" className="btn-pill btn-pill-accent" disabled={busy !== null}>
              {busy === "expose_port" ? BUSY_LABELS.expose_port : "Get address"}
            </button>
          </div>
          <label className="sbx-check">
            <input
              type="checkbox"
              checked={exposePublic}
              onChange={(e) => {
                setExposePublic(e.target.checked);
                setPanelErr(null);
              }}
            />
            <span>
              {alwaysPublic
                ? "I understand the address is public"
                : "Public address: anyone who has the link can open it"}
            </span>
          </label>
          {exposeNote && <span className="m-hint">{exposeNote}</span>}
          {panelErr && <div className="m-banner m-banner-err">{panelErr}</div>}
        </form>
      )}

      {panel === "destroy" && (
        <div className="sbx-vm-panel sbx-vm-panel-danger" role="alertdialog" aria-label="Destroy VM">
          <p className="sbx-vm-confirm-copy">
            Destroy <strong className="mono">{vmName}</strong>?{" "}
            {instance.detached
              ? "This detached copy is removed at the provider."
              : "The VM and the agent session inside it are removed at the provider. The shared workspace on the host is kept, and the next turn starts a fresh VM."}
          </p>
          <div className="sbx-vm-panel-row sbx-vm-panel-row-end">
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              disabled={busy !== null}
              onClick={() => setPanel(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="btn-pill btn-pill-danger"
              data-action="confirm-destroy-sandbox"
              disabled={busy !== null}
              onClick={handleDestroy}
            >
              {busy === "destroy" ? BUSY_LABELS.destroy : "Destroy VM"}
            </button>
          </div>
        </div>
      )}

      {snapshot && (
        <div className="sbx-vm-result" data-sandbox-result="snapshot">
          <span className="sbx-vm-section-label">Snapshot saved</span>
          <div className="sbx-address">
            <span className="sbx-address-url mono" title={snapshot.name}>
              {snapshot.snapshot_id}
            </span>
            <span className="sbx-address-actions">
              <CopyButton text={snapshot.snapshot_id} label="Copy id" />
            </span>
          </div>
          {snapshotNote && <span className="m-hint">{snapshotNote}</span>}
        </div>
      )}

      {exposed && (
        <div className="sbx-vm-result" data-sandbox-result="exposed-port">
          <span className="sbx-vm-section-label">
            Port {exposed.port} {exposed.public ? "· public address" : "· private address"}
          </span>
          <SandboxAddress rawUrl={exposed.url} openLabel="Open" />
        </div>
      )}

      {notice && (
        <div className="m-banner m-banner-ok" role="status">
          {notice}
        </div>
      )}
      {error && <SandboxErrorBanner error={error} />}
    </article>
  );
}

/** Who runs in a VM, for the line under its name. */
export function sandboxOwnerLabel(
  instance: SandboxInstance,
  mission: Pick<Mission, "captain_name"> | null | undefined,
  workers: readonly Pick<Worker, "id" | "name">[],
  profiles: readonly SandboxProfile[],
): string {
  const captain = mission ? `Captain ${mission.captain_name}` : "Captain";
  if (instance.worker_id) {
    const worker = workers.find((w) => w.id === instance.worker_id);
    const name = worker ? worker.name : instance.worker_id;
    return instance.detached ? `Copy of ${name}'s VM` : `Crewmate ${name}`;
  }
  if (instance.detached) {
    return `Copy of ${captain}'s VM`;
  }
  const shared = profiles.find((p) => p.id === instance.profile_id)?.topology !== "isolated_per_agent";
  return shared ? `${captain} and crew` : captain;
}

interface SandboxControlsModalProps {
  readonly mission: Mission | null;
  /** The crewmate whose room is open; null in the Captain's room. */
  readonly worker: Worker | null;
  readonly project: Project | null;
  readonly workers: readonly Worker[];
  readonly profiles: readonly SandboxProfile[];
  readonly kinds: readonly SandboxKindInfo[];
  readonly instances: readonly SandboxInstance[];
  readonly client: CaptainClient;
  readonly onClose: () => void;
  readonly onInstancesChanged: () => void | Promise<void>;
  readonly onAssignCaptain: (missionId: string, profileId: string | null) => Promise<void>;
  readonly onAssignWorker: (workerId: string, profileId: string | null) => Promise<void>;
  readonly onOpenSandboxSettings: () => void;
}

/**
 * Where the open room's agent runs, the picker that changes it, and the VMs of its Captain.
 *
 * Mount it only while it is open: the unsaved choice and the results of VM actions then start clean each time.
 */
export function SandboxControlsModal({
  mission,
  worker,
  project,
  workers,
  profiles,
  kinds,
  instances,
  client,
  onClose,
  onInstancesChanged,
  onAssignCaptain,
  onAssignWorker,
  onOpenSandboxSettings,
}: SandboxControlsModalProps) {
  const ownId = (worker ? worker.sandbox_profile_id : mission?.sandbox_profile_id) ?? null;
  const [draftId, setDraftId] = useState<string | null>(ownId);
  const [assigning, setAssigning] = useState(false);
  const [assignErr, setAssignErr] = useState<SandboxErrorText | null>(null);
  const [refreshing, setRefreshing] = useState(false);

  // why: the assignment can change under the dialog, by Apply here or by another console, and the picker follows it
  useEffect(() => {
    setDraftId(ownId);
    setAssignErr(null);
  }, [ownId]);

  const crewVms = useMemo(
    () => (mission ? liveSandboxInstances(instances, mission.id) : []),
    [instances, mission],
  );

  if (!mission) {
    return null;
  }

  const agentName = worker ? worker.name : mission.captain_name;
  const effective = resolveEffectiveSandboxProfile(worker, mission, project, profiles);
  const placement = describeSandboxPlacement(effective);
  const ownVm =
    effective.profile && placement.placement === "microvm"
      ? findAgentSandboxInstance(instances, effective.profile, mission.id, worker?.id ?? null)
      : null;
  const otherVms = crewVms.filter((vm) => vm.id !== ownVm?.id);
  const inheritLabel = worker
    ? crewmateInheritLabel(mission, project, profiles)
    : captainInheritLabel(project, profiles);
  const dirty = draftId !== ownId;

  let statusLine: string;
  if (placement.placement === "microvm" && effective.profile) {
    const kind = sandboxKindLabel(effective.profile.kind);
    statusLine = ownVm
      ? `${kind} · ${sandboxStateLabel(ownVm.state)}`
      : `${kind} · Ready (starts on next turn)`;
  } else if (placement.placement === "disabled") {
    statusLine = "Cannot run";
  } else if (placement.placement === "missing") {
    statusLine = "Unknown profile";
  } else {
    statusLine = "Helmroom host";
  }

  async function handleAssign() {
    if (!mission) {
      return;
    }
    setAssigning(true);
    setAssignErr(null);
    try {
      if (worker) {
        await onAssignWorker(worker.id, draftId);
      } else {
        await onAssignCaptain(mission.id, draftId);
      }
    } catch (eObj) {
      setAssignErr(describeSandboxError(eObj, "Could not change the sandbox profile."));
    } finally {
      setAssigning(false);
    }
  }

  async function handleRefresh() {
    setRefreshing(true);
    try {
      await onInstancesChanged();
    } finally {
      setRefreshing(false);
    }
  }

  return (
    <Modal
      open
      title={`Sandbox · ${agentName}`}
      subtitle={
        worker
          ? `Crewmate of Captain ${mission.captain_name}`
          : "Where this Captain's turns run, and the VMs of its crew."
      }
      wide
      onClose={onClose}
    >
      <div className="sbx-controls" data-sandbox-controls="true">
        <section className="sbx-controls-summary">
          <div className="sbx-controls-status">
            <SandboxStateDot
              tone={
                ownVm
                  ? sandboxStateTone(ownVm.state)
                  : placement.canRun
                    ? "muted"
                    : placement.placement === "missing"
                      ? "warn"
                      : "danger"
              }
            />
            <span className="sbx-controls-status-text">{statusLine}</span>
          </div>
          <div className="sbx-controls-where">
            <span>{effectiveSandboxSummary(effective)}</span>
            <span className="sbx-controls-source">{sandboxSourceLabel(effective.source)}</span>
            {effective.profile && placement.placement === "microvm" && (
              <span className="sbx-controls-source">
                {sandboxTopologyLabel(effective.profile.topology)}
              </span>
            )}
          </div>
          {placement.warning && (
            <div className="m-banner m-banner-warn" role="status">
              {placement.warning}
            </div>
          )}
        </section>

        <section className="sbx-controls-assign">
          <SandboxPickerField
            id="sbx-controls-picker"
            label={worker ? "Sandbox for this crewmate" : "Sandbox for this Captain"}
            profiles={profiles}
            value={draftId}
            inheritLabel={inheritLabel}
            disabled={assigning}
            onChange={(next) => {
              setDraftId(next);
              setAssignErr(null);
            }}
            onOpenSandboxSettings={onOpenSandboxSettings}
          />
          {profiles.length > 0 && (
            <div className="sbx-controls-assign-foot">
              <span className="m-hint">
                A change applies from the next turn. A VM started under the previous profile stays
                listed until it is destroyed.
              </span>
              <span className="sbx-controls-assign-actions">
                <button
                  type="button"
                  className="sbx-link-btn"
                  onClick={onOpenSandboxSettings}
                >
                  Manage profiles
                </button>
                <button
                  type="button"
                  className="btn-pill btn-pill-accent"
                  data-action="apply-sandbox-assignment"
                  disabled={!dirty || assigning}
                  onClick={() => void handleAssign()}
                >
                  {assigning ? "Applying..." : "Apply"}
                </button>
              </span>
            </div>
          )}
          {assignErr && <SandboxErrorBanner error={assignErr} />}
        </section>

        <section className="sbx-controls-vms">
          <div className="sbx-controls-vms-head">
            <span className="sp-sec-label">
              VMs of Captain {mission.captain_name}
              <span className="sub-count-pill mono">{crewVms.length}</span>
            </span>
            <button
              type="button"
              className="btn-pill btn-pill-subtle"
              disabled={refreshing}
              onClick={() => void handleRefresh()}
            >
              {refreshing ? "Refreshing..." : "↻ Refresh"}
            </button>
          </div>
          {crewVms.length === 0 ? (
            <div className="sbx-empty">
              {placement.placement === "microvm"
                ? "No VM yet. One starts on the next turn."
                : "No VMs. This agent runs on the Helmroom host."}
            </div>
          ) : (
            <div className="sbx-vm-list">
              {ownVm && (
                <SandboxInstanceCard
                  key={ownVm.id}
                  instance={ownVm}
                  profiles={profiles}
                  kinds={kinds}
                  client={client}
                  ownerLabel={sandboxOwnerLabel(ownVm, mission, workers, profiles)}
                  primary
                  onChanged={onInstancesChanged}
                />
              )}
              {otherVms.map((vm) => (
                <SandboxInstanceCard
                  key={vm.id}
                  instance={vm}
                  profiles={profiles}
                  kinds={kinds}
                  client={client}
                  ownerLabel={sandboxOwnerLabel(vm, mission, workers, profiles)}
                  onChanged={onInstancesChanged}
                />
              ))}
            </div>
          )}
        </section>
      </div>
    </Modal>
  );
}
