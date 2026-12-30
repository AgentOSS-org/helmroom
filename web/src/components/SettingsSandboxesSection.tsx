import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { CaptainClient } from "../api/client";
import type {
  Mission,
  Project,
  ProviderAccount,
  SandboxDetectResponse,
  SandboxInstance,
  SandboxKind,
  SandboxKindInfo,
  SandboxProfile,
  Worker,
} from "../api/types";
import {
  countSandboxProfileUsage,
  describeSandboxError,
  formatSandboxAge,
  formatSandboxProfileUsage,
  listSandboxProfileUsers,
  liveSandboxInstances,
  sandboxCapabilityChips,
  sandboxProbeStatus,
  sandboxSecretStatus,
  type SandboxErrorText,
} from "../utils/sandboxes";
import {
  sandboxAccountReadiness,
  sandboxProfileFacts,
  sandboxProfileWhere,
  sandboxProfileNamedAfterProvider,
  sandboxProviderTitle,
  sandboxTopologyChoiceLabel,
} from "../utils/sandboxOnboarding";
import { SandboxConnectModal } from "./SandboxConnectModal";
import { SandboxErrorBanner, SandboxInstanceCard, sandboxOwnerLabel } from "./SandboxControlsModal";
import { SandboxStateDot } from "./SandboxPicker";
import { SandboxProviderGallery } from "./SandboxProviderGallery";
import { SandboxProviderIcon } from "./SandboxProviderIcons";

interface ProfileCardProps {
  readonly profile: SandboxProfile;
  readonly kinds: readonly SandboxKindInfo[];
  readonly client: CaptainClient;
  readonly projects: readonly Project[];
  readonly missions: readonly Mission[];
  readonly workers: readonly Worker[];
  readonly instances: readonly SandboxInstance[];
  readonly nowSecs: number;
  readonly onEdit: (profile: SandboxProfile) => void;
  readonly onChanged: () => void | Promise<void>;
}

type CardBusy = "probe" | "toggle" | "delete";

function SandboxProfileCard({
  profile,
  kinds,
  client,
  projects,
  missions,
  workers,
  instances,
  nowSecs,
  onEdit,
  onChanged,
}: ProfileCardProps) {
  const [busy, setBusy] = useState<CardBusy | null>(null);
  const [confirm, setConfirm] = useState<"disable" | "delete" | null>(null);
  const [error, setError] = useState<SandboxErrorText | null>(null);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const isLocal = profile.kind === "local";
  const usage = countSandboxProfileUsage(profile.id, projects, missions, workers, instances);
  const users = listSandboxProfileUsers(profile.id, projects, missions, workers, instances);
  const usageText = formatSandboxProfileUsage(usage);
  const secret = sandboxSecretStatus(profile, kinds);
  const probe = sandboxProbeStatus(profile);
  const probedAgo = formatSandboxAge(profile.last_probed_at, nowSecs);
  const controls = sandboxCapabilityChips(profile.capabilities);
  const where = sandboxProfileWhere(profile, kinds);
  const facts = sandboxProfileFacts(profile);
  const providerTitle = sandboxProviderTitle(profile.kind);
  // why: a profile that kept its automatic name already says which provider it is
  const namedAfterProvider = sandboxProfileNamedAfterProvider(profile);
  const probeFailed = profile.last_probe_ok === false && profile.last_probed_at !== null;

  async function run(kind: CardBusy, task: () => Promise<void>, fallback: string) {
    setBusy(kind);
    setError(null);
    try {
      await task();
      if (mountedRef.current) {
        setConfirm(null);
      }
    } catch (eObj) {
      if (mountedRef.current) {
        setError(describeSandboxError(eObj, fallback));
      }
    } finally {
      if (mountedRef.current) {
        setBusy(null);
      }
      void onChanged();
    }
  }

  function setEnabled(enabled: boolean) {
    void run(
      "toggle",
      async () => {
        await client.updateSandboxProfile(profile.id, { enabled });
      },
      enabled ? "Could not enable the profile." : "Could not disable the profile.",
    );
  }

  function handleToggle(next: boolean) {
    setError(null);
    // why: turning a MicroVM profile off stops its agents, so that direction asks first; turning it on never does
    if (!next && !isLocal) {
      setConfirm("disable");
      return;
    }
    setEnabled(next);
  }

  function handleProbe() {
    void run(
      "probe",
      async () => {
        await client.probeSandboxProfile(profile.id);
      },
      "Could not probe the profile.",
    );
  }

  function handleDelete() {
    void run(
      "delete",
      async () => {
        await client.deleteSandboxProfile(profile.id);
      },
      "Could not delete the profile.",
    );
  }

  return (
    <article
      className={`sp-card sbx-profile ${profile.enabled ? "" : "sbx-profile-disabled"}`}
      data-sandbox-profile={profile.id}
      data-sandbox-kind={profile.kind}
    >
      <header className="sbx-profile-head">
        <div className="sbx-profile-title">
          <span className="sbx-profile-icon">
            <SandboxProviderIcon kind={profile.kind} size={16} />
          </span>
          <span className="sbx-profile-name" title={profile.name}>
            {profile.name}
          </span>
          {!namedAfterProvider && <span className="sbx-kind-badge">{providerTitle}</span>}
          {profile.is_default && (
            <span
              className="sbx-tag sbx-tag-accent"
              title="--sandbox default in the helmroom CLI resolves to this profile."
            >
              CLI default
            </span>
          )}
          {!profile.enabled && <span className="sbx-badge sbx-badge-danger">Disabled</span>}
        </div>
        <div className="sbx-profile-actions">
          <label
            className="sbx-profile-toggle"
            title={
              isLocal
                ? "A disabled profile cannot be assigned."
                : "A disabled profile cannot be assigned, and agents assigned to it do not run."
            }
          >
            <input
              type="checkbox"
              className="toggle-check"
              checked={profile.enabled}
              disabled={busy !== null}
              aria-label={`Enabled: ${profile.name}`}
              data-action="toggle-sandbox-profile"
              onChange={(e) => handleToggle(e.target.checked)}
            />
            <span>{profile.enabled ? "Enabled" : "Disabled"}</span>
          </label>
          {!isLocal && (
            <button
              type="button"
              className="btn-pill btn-pill-subtle"
              data-action="probe-sandbox-profile"
              disabled={busy !== null}
              onClick={handleProbe}
            >
              {busy === "probe" ? "Probing..." : "Probe"}
            </button>
          )}
          <button
            type="button"
            className="btn-pill btn-pill-subtle"
            data-action="edit-sandbox-profile"
            disabled={busy !== null}
            onClick={() => onEdit(profile)}
          >
            Edit
          </button>
          <button
            type="button"
            className="btn-pill btn-pill-subtle btn-pill-danger-subtle"
            data-action="delete-sandbox-profile"
            disabled={busy !== null}
            aria-expanded={confirm === "delete"}
            onClick={() => {
              setError(null);
              setConfirm((cur) => (cur === "delete" ? null : "delete"));
            }}
          >
            Delete
          </button>
        </div>
      </header>

      {isLocal ? (
        <div className="sp-row-sub">
          Runs on the Helmroom host. Assign it to a Captain or crewmate to opt out of a sandbox set
          higher up.
        </div>
      ) : (
        <div className="sbx-chips sbx-profile-facts" aria-label="How this profile is set up">
          {facts.map((fact) => (
            <span key={fact.key} className="sbx-chip sbx-fact" title={fact.title}>
              {fact.label}
            </span>
          ))}
          {profile.topology === "isolated_per_agent" && (
            <span
              className="sbx-chip"
              title="One VM per agent, in place of one VM for a Captain and its whole crew."
            >
              {sandboxTopologyChoiceLabel(profile.topology, profile.kind, kinds)}
            </span>
          )}
          {profile.network_isolated && (
            <span className="sbx-chip" title="VMs are requested with no outbound network.">
              No outbound network
            </span>
          )}
          {where.label &&
            (where.isDefault ? (
              <span className="sbx-chip sbx-chip-quiet" title={where.title}>
                {where.label}
              </span>
            ) : (
              <span className="sbx-profile-endpoint mono" title={`${where.title} ${where.label}`}>
                {where.label}
              </span>
            ))}
        </div>
      )}

      <dl className="sbx-profile-meta">
        {!isLocal && (
          <div className="sbx-profile-meta-item">
            <dt>Credential</dt>
            <dd title={secret.title}>
              <span className={secret.stored ? "sbx-secret-pill sbx-secret-pill-stored" : "sbx-secret-pill"}>
                {secret.label}
              </span>
            </dd>
          </div>
        )}
        {!isLocal && (
          <div className="sbx-profile-meta-item sbx-profile-meta-probe">
            <dt>Last probe</dt>
            <dd title={probeFailed ? undefined : profile.last_probe_detail || undefined}>
              <SandboxStateDot tone={probe.tone} />
              <span>{probe.label}</span>
              {probedAgo && <span className="sbx-profile-meta-dim">{probedAgo}</span>}
            </dd>
          </div>
        )}
        {!isLocal && (
          <div className="sbx-profile-meta-item">
            <dt>VM controls</dt>
            <dd title={controls.map((chip) => chip.title).join(" ")}>
              {controls.length > 0
                ? controls.map((chip) => chip.label).join(" · ")
                : profile.kind === "custom_cli"
                  ? "Probe to ask the driver"
                  : "None"}
            </dd>
          </div>
        )}
        <div className="sbx-profile-meta-item">
          <dt>Used by</dt>
          <dd title={users.names.join(", ")}>{usageText}</dd>
        </div>
      </dl>

      {!isLocal && probeFailed && profile.last_probe_detail && (
        <div className="sbx-profile-probe-detail sbx-profile-probe-detail-bad">
          {profile.last_probe_detail}
        </div>
      )}

      {!profile.enabled && confirm !== "disable" && (
        <div className="m-banner m-banner-warn" role="status">
          {isLocal
            ? "Disabled: it can no longer be assigned. Agents already assigned to it keep running on the Helmroom host."
            : `Disabled: agents assigned to this profile cannot run. Their turns are refused until it is enabled again, and Helmroom never falls back to the host.${
                usage.total > 0 ? ` In use by ${usageText}.` : ""
              }`}
        </div>
      )}

      {confirm === "disable" && (
        <div className="sbx-vm-panel sbx-vm-panel-danger" role="alertdialog" aria-label="Disable profile">
          <p className="sbx-vm-confirm-copy">
            Disable <strong>{profile.name}</strong>? Agents assigned to it stop running: their turns
            are refused until the profile is enabled again. Helmroom never falls back to the host.
            {usage.total > 0 ? ` In use by ${usageText}.` : " Nothing is assigned to it right now."}
          </p>
          <div className="sbx-vm-panel-row sbx-vm-panel-row-end">
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              disabled={busy !== null}
              onClick={() => setConfirm(null)}
            >
              Keep enabled
            </button>
            <button
              type="button"
              className="btn-pill btn-pill-danger"
              data-action="confirm-disable-sandbox-profile"
              disabled={busy !== null}
              onClick={() => setEnabled(false)}
            >
              {busy === "toggle" ? "Disabling..." : "Disable profile"}
            </button>
          </div>
        </div>
      )}

      {confirm === "delete" && (
        <div className="sbx-vm-panel sbx-vm-panel-danger" role="alertdialog" aria-label="Delete profile">
          <p className="sbx-vm-confirm-copy">
            Delete <strong>{profile.name}</strong>?{" "}
            {usage.total > 0
              ? "It is still in use, and a profile in use cannot be deleted. Move these to another profile and destroy its VMs first:"
              : "Nothing is assigned to it. Its stored credential is deleted with it."}
          </p>
          {users.names.length > 0 && (
            <ul className="sbx-user-list">
              {users.names.map((name, idx) => (
                <li key={`${name}:${idx}`}>{name}</li>
              ))}
              {users.more > 0 && <li>and {users.more} more</li>}
            </ul>
          )}
          <div className="sbx-vm-panel-row sbx-vm-panel-row-end">
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              disabled={busy !== null}
              onClick={() => setConfirm(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="btn-pill btn-pill-danger"
              data-action="confirm-delete-sandbox-profile"
              disabled={busy !== null}
              onClick={handleDelete}
            >
              {busy === "delete" ? "Deleting..." : "Delete profile"}
            </button>
          </div>
        </div>
      )}

      {error && (
        <div data-sandbox-conflict={error.conflict ? "true" : undefined}>
          <SandboxErrorBanner error={error} />
        </div>
      )}
    </article>
  );
}

interface SectionProps {
  readonly client: CaptainClient;
  readonly profiles: readonly SandboxProfile[];
  readonly kinds: readonly SandboxKindInfo[];
  readonly instances: readonly SandboxInstance[];
  readonly projects: readonly Project[];
  readonly missions: readonly Mission[];
  readonly workersByMission: ReadonlyMap<string, readonly Worker[]>;
  /** Why the last read of profiles or VMs failed; null when it worked. */
  readonly loadError: SandboxErrorText | null;
  /** False until the first read has finished, so an empty list is not shown too early. */
  readonly loaded: boolean;
  /** Reads profiles, kinds and VMs again. */
  readonly onRefresh: () => Promise<void>;
  /** Tells the page that a dialog of this section is open, so Escape closes the dialog and not Settings. */
  readonly onModalOpenChange?: ((open: boolean) => void) | undefined;
  /** The connected provider accounts, read for how each signs in. No secret is part of them. */
  readonly accounts?: readonly ProviderAccount[] | undefined;
  /** Puts a project into a profile; the profile dialog offers it right after a profile is saved. */
  readonly onAssignProject: (projectId: string, profileId: string | null) => Promise<void>;
  /** Puts a Captain into a profile. */
  readonly onAssignCaptain: (missionId: string, profileId: string | null) => Promise<void>;
  /** Opens the part of Settings where accounts are connected. */
  readonly onOpenAccounts?: (() => void) | undefined;
}

const NO_ACCOUNTS: readonly ProviderAccount[] = [];

/** Settings → Sandboxes: the profiles, and every live VM across Captains. */
export function SettingsSandboxesSection({
  client,
  profiles,
  kinds,
  instances,
  projects,
  missions,
  workersByMission,
  loadError,
  loaded,
  onRefresh,
  onModalOpenChange,
  accounts = NO_ACCOUNTS,
  onAssignProject,
  onAssignCaptain,
  onOpenAccounts,
}: SectionProps) {
  const [modalOpen, setModalOpen] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  // The provider picked in the gallery on the page; the dialog then opens on that provider's form.
  const [startKind, setStartKind] = useState<SandboxKind | null>(null);
  const [detect, setDetect] = useState<SandboxDetectResponse | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [nowSecs, setNowSecs] = useState(() => Date.now() / 1000);
  const aliveRef = useRef(true);

  useEffect(() => {
    aliveRef.current = true;
    return () => {
      aliveRef.current = false;
    };
  }, []);

  // why: what the host already has decides how little a person must type, and it can change while the page is open
  const refreshDetect = useCallback(async () => {
    let next: SandboxDetectResponse | null = null;
    try {
      next = await client.detectSandboxProviders();
    } catch {
      // why: a daemon that cannot look leaves the setup as it was before detection existed: every field is asked for
      next = null;
    }
    if (aliveRef.current) {
      setDetect(next);
    }
  }, [client]);

  useEffect(() => {
    void refreshDetect();
  }, [refreshDetect]);

  useEffect(() => {
    onModalOpenChange?.(modalOpen);
  }, [modalOpen, onModalOpenChange]);

  useEffect(
    () => () => {
      onModalOpenChange?.(false);
    },
    [onModalOpenChange],
  );

  // why: "5m ago" labels drift, so the clock they are measured against moves once a minute
  useEffect(() => {
    const timer = window.setInterval(() => setNowSecs(Date.now() / 1000), 60_000);
    return () => window.clearInterval(timer);
  }, []);

  const allWorkers = useMemo(() => [...workersByMission.values()].flat(), [workersByMission]);
  const liveVms = useMemo(() => liveSandboxInstances(instances), [instances]);
  const vmGroups = useMemo(() => {
    const byMission = new Map<string, SandboxInstance[]>();
    for (const vm of liveVms) {
      const list = byMission.get(vm.mission_id) ?? [];
      list.push(vm);
      byMission.set(vm.mission_id, list);
    }
    const ordered: { readonly missionId: string; readonly vms: readonly SandboxInstance[] }[] = [];
    for (const m of missions) {
      const vms = byMission.get(m.id);
      if (vms) {
        ordered.push({ missionId: m.id, vms });
        byMission.delete(m.id);
      }
    }
    for (const [missionId, vms] of byMission) {
      ordered.push({ missionId, vms });
    }
    return ordered;
  }, [liveVms, missions]);

  const editing = editingId ? (profiles.find((p) => p.id === editingId) ?? null) : null;
  // why: a profile deleted elsewhere while its dialog is open must not turn the dialog into "add a new one"
  const editingGone = editingId !== null && editing === null;

  useEffect(() => {
    if (modalOpen && editingGone) {
      setModalOpen(false);
    }
  }, [modalOpen, editingGone]);

  async function handleRefresh() {
    setRefreshing(true);
    try {
      await Promise.all([onRefresh(), refreshDetect()]);
      setNowSecs(Date.now() / 1000);
    } finally {
      setRefreshing(false);
    }
  }

  function openCreate(kind: SandboxKind | null) {
    setEditingId(null);
    setStartKind(kind);
    setModalOpen(true);
    void refreshDetect();
  }

  function openEdit(profile: SandboxProfile) {
    setEditingId(profile.id);
    setStartKind(null);
    setModalOpen(true);
  }

  const readiness = sandboxAccountReadiness(accounts);
  const hasMicroVmProfile = profiles.some((p) => p.kind !== "local" && p.enabled);

  return (
    <div className="sp-stack" data-settings-section="sandboxes">
      <div className="sp-header sp-header-row">
        <div>
          <h1 className="sp-title">Sandboxes</h1>
          <p className="sp-subtitle">
            Run Captains and crewmates inside MicroVMs instead of on this machine.
          </p>
        </div>
        <div className="sp-header-actions">
          <button
            type="button"
            className="btn-pill btn-pill-ghost"
            disabled={refreshing}
            onClick={() => void handleRefresh()}
          >
            {refreshing ? "Refreshing..." : "↻ Refresh"}
          </button>
          <button
            type="button"
            className="btn-pill btn-pill-accent"
            data-action="add-sandbox-profile"
            onClick={() => openCreate(null)}
          >
            + Connect Provider
          </button>
        </div>
      </div>

      {loadError && <SandboxErrorBanner error={loadError} />}

      <section className="sp-section" aria-label="Sandbox profiles">
        <div className="sp-sec-head">
          <div>
            <div className="sp-sec-label">
              Profiles <span className="sub-count-pill mono">{profiles.length}</span>
            </div>
            <p className="sp-sec-hint">
              A profile is one connected provider. Assign it to a project, a Captain or a crewmate;
              the nearest one applies, and with none an agent runs on the Helmroom host.
            </p>
          </div>
        </div>
        {hasMicroVmProfile && readiness.state === "host_only" && (
          <div className="sbx-note" role="note" data-sandbox-accounts="host_only">
            <span className="sbx-note-title">Agents need a key inside a MicroVM</span>
            <span>
              Your connected accounts sign in through this machine, and that sign-in stays here. A
              MicroVM needs an account that brings its own API key or token. Add one under Settings
              → Plans &amp; Usage.
            </span>
            {onOpenAccounts && (
              <button
                type="button"
                className="sbx-link-btn"
                data-action="open-sandbox-accounts"
                onClick={onOpenAccounts}
              >
                Open Plans &amp; Usage
              </button>
            )}
          </div>
        )}
        <div className="sp-list-stack">
          {profiles.length === 0 && !(loaded || loadError) && (
            <div className="sp-card sp-empty">Loading sandbox profiles...</div>
          )}
          {profiles.length === 0 && (loaded || loadError) && (
            <div className="sp-card sbx-start" data-sandbox-start>
              <div className="sbx-start-head">
                <span className="sbx-start-title">Choose a provider</span>
                <span className="sbx-start-sub">
                  Every agent runs on this machine for now. Connect a provider to run them in
                  MicroVMs.
                </span>
              </div>
              <SandboxProviderGallery kinds={kinds} detect={detect} onChoose={openCreate} />
            </div>
          )}
          {profiles.length > 0 &&
            profiles.map((profile) => (
              <SandboxProfileCard
                key={profile.id}
                profile={profile}
                kinds={kinds}
                client={client}
                projects={projects}
                missions={missions}
                workers={allWorkers}
                instances={instances}
                nowSecs={nowSecs}
                onEdit={openEdit}
                onChanged={onRefresh}
              />
            ))}
        </div>
      </section>

      <section className="sp-section" aria-label="Active sandbox VMs">
        <div className="sp-sec-head">
          <div>
            <div className="sp-sec-label">
              Active Sandbox VMs <span className="sub-count-pill mono">{liveVms.length}</span>
            </div>
            <p className="sp-sec-hint">
              Every VM Helmroom started, across all Captains. A VM is created on an agent&apos;s
              first turn and reused after that.
            </p>
          </div>
        </div>
        {vmGroups.length === 0 ? (
          <div className="sp-card sp-empty">
            {profiles.length === 0
              ? "No VMs. They appear here once an agent with a sandbox profile takes a turn."
              : "No VMs are running. One starts on the next turn of an agent that has a sandbox profile."}
          </div>
        ) : (
          <div className="sbx-fleet">
            {vmGroups.map((group) => {
              const mission = missions.find((m) => m.id === group.missionId) ?? null;
              const project = mission?.project_id
                ? (projects.find((p) => p.id === mission.project_id) ?? null)
                : null;
              const crew = workersByMission.get(group.missionId) ?? [];
              return (
                <div key={group.missionId} className="sbx-fleet-group" data-sandbox-mission={group.missionId}>
                  <div className="sbx-fleet-group-head">
                    <span className="sbx-fleet-group-title">
                      {mission ? `Captain ${mission.captain_name}` : "Captain no longer listed"}
                    </span>
                    <span className="sbx-fleet-group-sub">
                      {project ? project.name : mission ? "No project" : group.missionId}
                    </span>
                    <span className="sub-count-pill mono">{group.vms.length}</span>
                  </div>
                  <div className="sbx-vm-list">
                    {group.vms.map((vm) => (
                      <SandboxInstanceCard
                        key={vm.id}
                        instance={vm}
                        profiles={profiles}
                        kinds={kinds}
                        client={client}
                        ownerLabel={sandboxOwnerLabel(vm, mission, crew, profiles)}
                        onChanged={onRefresh}
                      />
                    ))}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </section>

      {modalOpen && !editingGone && (
        <SandboxConnectModal
          key={editingId ?? `new:${startKind ?? ""}`}
          editing={editing}
          initialKind={startKind}
          kinds={kinds}
          profiles={profiles}
          detect={detect}
          client={client}
          projects={projects}
          missions={missions}
          accounts={accounts}
          onClose={() => setModalOpen(false)}
          onSaved={onRefresh}
          onAssignProject={onAssignProject}
          onAssignCaptain={onAssignCaptain}
          onOpenAccounts={
            onOpenAccounts
              ? () => {
                  setModalOpen(false);
                  onOpenAccounts();
                }
              : undefined
          }
        />
      )}
    </div>
  );
}
