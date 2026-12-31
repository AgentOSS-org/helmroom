import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import type { CaptainClient } from "../api/client";
import type {
  Mission,
  Project,
  ProviderAccount,
  ProviderPlan,
  SandboxDetectResponse,
  SandboxInstance,
  SandboxKind,
  SandboxKindInfo,
  SandboxProfile,
  Worker,
} from "../api/types";
import {
  SANDBOX_CALLBACK_INPUT_ID,
  SANDBOX_SOLO_MODE_TEXT,
  countSandboxProfileUsage,
  describeSandboxError,
  formatSandboxAge,
  formatSandboxProfileUsage,
  isRestingSandboxState,
  isSoloSandboxProfile,
  liveSandboxInstances,
  readSandboxCliLoginSync,
  sandboxCapabilityChips,
  sandboxMoveTargets,
  sandboxProbeStatus,
  sandboxProfileLabel,
  sandboxProfileReadiness,
  sandboxProfileReadinessNote,
  sandboxProfileReadinessText,
  sandboxProfileUsers,
  sandboxSecretStatus,
  splitSandboxProviderMessage,
  writeSandboxCliLoginSync,
  type SandboxErrorText,
  type SandboxProfileUser,
  type SandboxSettingsRequest,
} from "../utils/sandboxes";
import {
  sandboxAccountReadiness,
  sandboxCliLoginSyncTitle,
  sandboxProfileAgentProviders,
  sandboxProfileFacts,
  sandboxProfileWhere,
  sandboxProfileNamedAfterProvider,
  sandboxProviderTitle,
  sandboxTopologyChoiceLabel,
} from "../utils/sandboxOnboarding";
import { SandboxAccountNote } from "./SandboxAccountNote";
import { SandboxConnectModal } from "./SandboxConnectModal";
import { SandboxErrorBanner, SandboxInstanceCard, sandboxOwnerLabel } from "./SandboxControlsModal";
import { SandboxStateDot } from "./SandboxPicker";
import { SandboxProviderGallery } from "./SandboxProviderGallery";
import { SandboxProviderIcon } from "./SandboxProviderIcons";

interface ProfileCardProps {
  readonly profile: SandboxProfile;
  readonly kinds: readonly SandboxKindInfo[];
  readonly profiles: readonly SandboxProfile[];
  readonly client: CaptainClient;
  readonly projects: readonly Project[];
  readonly missions: readonly Mission[];
  readonly workers: readonly Worker[];
  readonly instances: readonly SandboxInstance[];
  /** The connected accounts; undefined while they are not known, and then nothing is said about them. */
  readonly accounts: readonly ProviderAccount[] | undefined;
  readonly detect: SandboxDetectResponse | null;
  readonly nowSecs: number;
  readonly onEdit: (profile: SandboxProfile, focusInputId?: string) => void;
  /** Takes the profile the daemon answered a change with. */
  readonly onSaved: (profile: SandboxProfile) => void;
  /** Reads the profiles again: after a test, after a delete, and when a call gave no clear answer. */
  readonly onReload: () => void | Promise<void>;
  /** Called once the profile is gone, so the keyboard is not left on a card that no longer exists. */
  readonly onDeleted: () => void;
  readonly onAssignProject: (projectId: string, profileId: string | null) => Promise<void>;
  readonly onAssignCaptain: (missionId: string, profileId: string | null, from?: string) => Promise<void>;
  readonly onAssignWorker?: ((workerId: string, profileId: string | null) => Promise<void>) | undefined;
  readonly onOpenAccounts?: ((provider?: ProviderPlan) => void) | undefined;
}

type CardBusy = "probe" | "toggle" | "delete" | "move" | "login-sync";

function SandboxProfileCard({
  profile,
  kinds,
  profiles,
  client,
  projects,
  missions,
  workers,
  instances,
  accounts,
  detect,
  nowSecs,
  onEdit,
  onSaved,
  onReload,
  onDeleted,
  onAssignProject,
  onAssignCaptain,
  onAssignWorker,
  onOpenAccounts,
}: ProfileCardProps) {
  const [busy, setBusy] = useState<CardBusy | null>(null);
  const [confirm, setConfirm] = useState<"disable" | "delete" | null>(null);
  const [error, setError] = useState<SandboxErrorText | null>(null);
  // The profile a profile in use hands its users to; empty means none of their own.
  const [moveTo, setMoveTo] = useState("");
  const mountedRef = useRef(true);
  const panelRef = useRef<HTMLDivElement | null>(null);
  const deleteRef = useRef<HTMLButtonElement | null>(null);
  const editRef = useRef<HTMLButtonElement | null>(null);
  const toggleRef = useRef<HTMLInputElement | null>(null);
  const shownConfirmRef = useRef<"disable" | "delete" | null>(null);
  /** True from the moment this card turned CLI login sync on until the keyboard has been looked after. */
  const loginSyncedRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  // why: a panel that opens under the card is where the next key press belongs, and closing it must not drop the keyboard onto the page
  useEffect(() => {
    const before = shownConfirmRef.current;
    shownConfirmRef.current = confirm;
    if (confirm) {
      panelRef.current?.querySelector<HTMLElement>("[data-autofocus]")?.focus();
    } else if (before) {
      (before === "delete" ? deleteRef.current : toggleRef.current)?.focus();
    }
  }, [confirm]);

  const isLocal = profile.kind === "local";
  const usage = countSandboxProfileUsage(profile.id, projects, missions, workers, instances);
  const users = sandboxProfileUsers(profile.id, projects, missions, workers, instances);
  const usageText = formatSandboxProfileUsage(usage);
  const secret = sandboxSecretStatus(profile, kinds);
  const readiness = sandboxProfileReadiness(profile, detect);
  // why: a profile with no key at all cannot work, and "Not tested yet" would hide that
  const probe =
    readiness === "needs_key"
      ? sandboxProfileReadinessText(readiness, profile.kind)
      : sandboxProbeStatus(profile);
  const probedAgo = formatSandboxAge(profile.last_probed_at, nowSecs);
  const controls = sandboxCapabilityChips(profile.capabilities);
  const where = sandboxProfileWhere(profile, kinds);
  const facts = sandboxProfileFacts(profile);
  const providerTitle = sandboxProviderTitle(profile.kind);
  // why: a profile that kept its automatic name already says which provider it is
  const namedAfterProvider = sandboxProfileNamedAfterProvider(profile);
  const probeFailed = profile.last_probe_ok === false && profile.last_probed_at !== null;
  const failure = probeFailed ? splitSandboxProviderMessage(profile.last_probe_detail) : null;
  const solo = isSoloSandboxProfile(profile);
  const awakeVms = liveSandboxInstances(instances).filter(
    (vm) => vm.profile_id === profile.id && !isRestingSandboxState(vm.state),
  ).length;

  // why: only the agents this profile runs are judged, so a card never warns about a provider nobody uses here
  const agentProviders = isLocal
    ? []
    : sandboxProfileAgentProviders(profile.id, projects, missions, workers);
  const loginSync = readSandboxCliLoginSync(profile.extra_config_json);
  const accountReadiness =
    accounts && agentProviders.length > 0
      ? sandboxAccountReadiness(accounts, {
          needed: agentProviders,
          sync: loginSync,
          logins: detect?.cli_logins,
        })
      : null;

  const movable = users.filter(
    (user) =>
      user.type === "project" ||
      user.type === "captain" ||
      (user.type === "crewmate" && onAssignWorker !== undefined),
  );
  const vmUsers = users.filter((user) => user.type === "vm");
  const moveTargets = sandboxMoveTargets(profiles, profile.id);
  const moveEmptiesIt = movable.length === users.length;
  const inUseTextId = `sbx-in-use-${profile.id}`;

  async function run(
    kind: CardBusy,
    task: () => Promise<void>,
    fallback: string,
    keepPanel = false,
  ) {
    setBusy(kind);
    setError(null);
    try {
      await task();
      if (mountedRef.current && !keepPanel) {
        setConfirm(null);
      }
    } catch (eObj) {
      const problem = describeSandboxError(eObj, fallback);
      if (mountedRef.current) {
        setError(problem);
      }
      // why: a clear refusal changed nothing, so only a call that gave no answer makes the list worth reading again
      if (problem.definite === false) {
        void onReload();
      }
    } finally {
      if (mountedRef.current) {
        setBusy(null);
      }
    }
  }

  function setEnabled(enabled: boolean) {
    void run(
      "toggle",
      async () => {
        onSaved(await client.updateSandboxProfile(profile.id, { enabled }));
      },
      enabled ? "Could not enable the profile." : "Could not disable the profile.",
    );
  }

  function enableLoginSync() {
    void run(
      "login-sync",
      async () => {
        const next = writeSandboxCliLoginSync(profile.extra_config_json, {
          enabled: true,
          providers: loginSync.providers,
        });
        if (next !== profile.extra_config_json) {
          onSaved(await client.updateSandboxProfile(profile.id, { extra_config_json: next }));
          loginSyncedRef.current = true;
        }
      },
      "Could not turn CLI login sync on.",
    );
  }

  // why: the button that turned the copy on goes away with the note it stood in, and the keyboard would be left on nothing; Edit is where the copy is turned off again
  useEffect(() => {
    if (!loginSyncedRef.current || busy !== null || !loginSync.enabled) {
      return;
    }
    loginSyncedRef.current = false;
    const active = document.activeElement;
    if (active === null || active === document.body || !active.isConnected) {
      editRef.current?.focus({ preventScroll: true });
    }
  });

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
        // why: the answer of a test is kept on the profile, so the profile is what is read again
        await onReload();
      },
      "Could not test the connection.",
    );
  }

  async function deleteProfile() {
    await client.deleteSandboxProfile(profile.id);
    await onReload();
    onDeleted();
  }

  function handleDelete() {
    void run("delete", deleteProfile, "Could not delete the profile.");
  }

  function handleMove() {
    const target = moveTo === "" ? null : moveTo;
    void run(
      "move",
      async () => {
        for (const user of movable) {
          if (user.type === "project") {
            await onAssignProject(user.id, target);
          } else if (user.type === "captain") {
            await onAssignCaptain(user.id, target, profile.id);
          } else if (onAssignWorker) {
            await onAssignWorker(user.id, target);
          }
        }
        if (moveEmptiesIt) {
          await deleteProfile();
        }
      },
      "Could not move what uses the profile.",
      !moveEmptiesIt,
    );
  }

  // why: Escape belongs to the panel that is open, so it closes that and not the whole of Settings
  function handlePanelKey(e: KeyboardEvent<HTMLDivElement>) {
    if (e.key === "Escape" && busy === null) {
      e.preventDefault();
      e.stopPropagation();
      setConfirm(null);
    }
  }

  function userRow(user: SandboxProfileUser) {
    return <li key={`${user.type}:${user.id}`}>{user.label}</li>;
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
              ref={toggleRef}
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
              {busy === "probe" ? "Testing..." : "Test connection"}
            </button>
          )}
          <button
            ref={editRef}
            type="button"
            className="btn-pill btn-pill-subtle"
            data-action="edit-sandbox-profile"
            disabled={busy !== null}
            onClick={() => onEdit(profile)}
          >
            Edit
          </button>
          <button
            ref={deleteRef}
            type="button"
            className="btn-pill btn-pill-subtle"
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
          Runs on this machine. Assign it to a Captain or crewmate to keep it out of a sandbox set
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
          {loginSync.enabled && (
            <span
              className="sbx-chip sbx-chip-accent"
              title={sandboxCliLoginSyncTitle(loginSync)}
              data-sandbox-cli-logins="synced"
            >
              CLI logins synced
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
            <dt>Last test</dt>
            <dd
              data-sandbox-probe={readiness}
              title={
                probeFailed
                  ? undefined
                  : readiness === "needs_key"
                    ? sandboxProfileReadinessNote(readiness, profile)
                    : profile.last_probe_detail || undefined
              }
            >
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
                  ? "Test to ask the driver"
                  : "None"}
            </dd>
          </div>
        )}
        <div className="sbx-profile-meta-item">
          <dt>Used by</dt>
          <dd title={users.map((user) => user.label).join(", ")}>{usageText}</dd>
        </div>
      </dl>

      {!isLocal && failure && failure.lead && (
        <div className="sbx-profile-probe-detail sbx-profile-probe-detail-bad" data-sandbox-probe-failed>
          <span>{failure.lead}</span>
          {failure.detail && (
            <details className="sbx-error-details">
              <summary>Show details</summary>
              <span className="sbx-error-detail mono">{failure.detail}</span>
            </details>
          )}
        </div>
      )}

      {solo && (
        <div className="sbx-solo" role="note" data-sandbox-solo>
          <span className="sbx-solo-tag">Crew access</span>
          <span className="sbx-solo-text">{SANDBOX_SOLO_MODE_TEXT}</span>
          <button
            type="button"
            className="sbx-link-btn"
            data-action="edit-sandbox-callback"
            disabled={busy !== null}
            onClick={() => onEdit(profile, SANDBOX_CALLBACK_INPUT_ID)}
          >
            Set a Callback URL
          </button>
        </div>
      )}

      {accountReadiness && accountReadiness.state === "needs_attention" && (
        <SandboxAccountNote
          readiness={accountReadiness}
          title="Agents that use this profile cannot all sign in inside a MicroVM"
          onOpenAccounts={onOpenAccounts}
          loginSync={{
            profileName: profile.name,
            enabled: loginSync.enabled,
            busy: busy === "login-sync",
            // why: the card shows what went wrong with any of its buttons in one place, under the note
            error: "",
            onEnable: enableLoginSync,
          }}
        />
      )}

      {!profile.enabled && confirm !== "disable" && (
        <div className="m-banner m-banner-warn" role="status">
          {isLocal
            ? "Disabled: it can no longer be assigned. Agents already assigned to it keep running on this machine."
            : `Disabled: agents assigned to this profile cannot run. Their turns are refused until it is enabled again, and Helmroom never moves them to this machine on its own.${
                usage.total > 0 ? ` In use by ${usageText}.` : ""
              }${
                awakeVms > 0
                  ? ` ${awakeVms === 1 ? "Its VM is" : `Its ${awakeVms} VMs are`} still running and may incur cost; pause or destroy ${awakeVms === 1 ? "it" : "them"} below.`
                  : ""
              }`}
        </div>
      )}

      {confirm === "disable" && (
        <div
          ref={panelRef}
          className="sbx-vm-panel sbx-vm-panel-danger"
          role="alertdialog"
          aria-label="Disable profile"
          onKeyDown={handlePanelKey}
        >
          <p className="sbx-vm-confirm-copy">
            Disable <strong>{profile.name}</strong>? Agents assigned to it stop running: their turns
            are refused until the profile is enabled again. Helmroom never moves them to this
            machine on its own.
            {usage.total > 0 ? ` In use by ${usageText}.` : " Nothing is assigned to it right now."}
          </p>
          <div className="sbx-vm-panel-row sbx-vm-panel-row-end">
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              data-autofocus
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

      {confirm === "delete" && users.length === 0 && (
        <div
          ref={panelRef}
          className="sbx-vm-panel sbx-vm-panel-danger"
          role="alertdialog"
          aria-label="Delete profile"
          onKeyDown={handlePanelKey}
        >
          <p className="sbx-vm-confirm-copy">
            Delete <strong>{profile.name}</strong>? Nothing is assigned to it. Its stored credential
            is deleted with it.
          </p>
          <div className="sbx-vm-panel-row sbx-vm-panel-row-end">
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              data-autofocus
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

      {confirm === "delete" && users.length > 0 && (
        <div
          ref={panelRef}
          className="sbx-vm-panel sbx-in-use"
          role="group"
          aria-label="Profile in use"
          data-sandbox-in-use={users.length}
          onKeyDown={handlePanelKey}
        >
          <p className="sbx-vm-confirm-copy" id={inUseTextId}>
            <strong>{profile.name}</strong> is in use, so it cannot be deleted yet. It is used by:
          </p>
          <ul className="sbx-user-list">{users.map(userRow)}</ul>
          {movable.length > 0 && (
            <div className="sbx-move">
              <label htmlFor={`sbx-move-${profile.id}`} className="m-label">
                Choose what {movable.length === 1 ? "it" : "they"} should use instead
              </label>
              <div className="sbx-move-row">
                <select
                  id={`sbx-move-${profile.id}`}
                  className="m-select"
                  data-autofocus
                  value={moveTo}
                  disabled={busy !== null}
                  onChange={(e) => setMoveTo(e.target.value)}
                >
                  <option value="">No profile of its own</option>
                  {moveTargets.map((target) => (
                    <option key={target.id} value={target.id}>
                      {sandboxProfileLabel(target)}
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  className="btn-pill"
                  data-action="move-sandbox-profile-users"
                  disabled={busy !== null}
                  onClick={handleMove}
                >
                  {busy === "move" && "Moving..."}
                  {busy !== "move" && (moveEmptiesIt ? "Move and delete" : "Move")}
                </button>
              </div>
              <span className="m-hint">
                With no profile of its own, a project runs on this machine, and a Captain or
                crewmate follows what is set above it.
              </span>
            </div>
          )}
          {vmUsers.length > 0 && (
            <span className="m-hint" data-sandbox-in-use-vms>
              {vmUsers.length === 1 ? "Its VM has" : `Its ${vmUsers.length} VMs have`} to be
              destroyed first, under Active Sandbox VMs below.
            </span>
          )}
          <div className="sbx-vm-panel-row sbx-vm-panel-row-end">
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              data-autofocus={movable.length === 0 ? "" : undefined}
              disabled={busy !== null}
              onClick={() => setConfirm(null)}
            >
              Close
            </button>
            <button
              type="button"
              className="btn-pill"
              data-action="confirm-delete-sandbox-profile"
              disabled
              aria-describedby={inUseTextId}
              title="A profile in use cannot be deleted."
            >
              Delete profile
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
  /** Reads only the profiles again. Left out, everything is read. */
  readonly onRefreshProfiles?: (() => Promise<void>) | undefined;
  /** Reads only the VMs again. Left out, everything is read. */
  readonly onRefreshInstances?: (() => Promise<void>) | undefined;
  /** Takes a profile the daemon just answered with, so the list shows it without being read again. */
  readonly onProfileSaved?: ((profile: SandboxProfile) => void) | undefined;
  /** Tells the page that a dialog of this section is open, so Escape closes the dialog and not Settings. */
  readonly onModalOpenChange?: ((open: boolean) => void) | undefined;
  /** The connected provider accounts, read for how each signs in. No secret is part of them. Undefined while not known. */
  readonly accounts?: readonly ProviderAccount[] | undefined;
  /** Puts a project into a profile; the profile dialog offers it right after a profile is saved. */
  readonly onAssignProject: (projectId: string, profileId: string | null) => Promise<void>;
  /** Puts a Captain into a profile. */
  readonly onAssignCaptain: (missionId: string, profileId: string | null) => Promise<void>;
  /** Puts a crewmate into a profile; a profile in use needs it to hand its crewmates to another. */
  readonly onAssignWorker?: ((workerId: string, profileId: string | null) => Promise<void>) | undefined;
  /** Opens where accounts are connected, for that provider when one is named. */
  readonly onOpenAccounts?: ((provider?: ProviderPlan) => void) | undefined;
  /** Opens a Captain's room. */
  readonly onSelectMission?: ((missionId: string) => void) | undefined;
  /** What the host has for each provider, when the page already read it. Left out, this section reads it itself. */
  readonly detect?: SandboxDetectResponse | null | undefined;
  /** Reads what the host has again; goes with `detect`. */
  readonly onRefreshDetect?: (() => Promise<void>) | undefined;
  /** A request to open one profile's edit dialog on one of its inputs. A new object asks again. */
  readonly editRequest?: SandboxSettingsRequest | null | undefined;
  /** Called once such a request has opened its dialog. */
  readonly onEditRequestHandled?: (() => void) | undefined;
}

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
  onRefreshProfiles,
  onRefreshInstances,
  onProfileSaved,
  onModalOpenChange,
  accounts,
  onAssignProject,
  onAssignCaptain,
  onAssignWorker,
  onOpenAccounts,
  onSelectMission,
  detect: pageDetect,
  onRefreshDetect,
  editRequest,
  onEditRequestHandled,
}: SectionProps) {
  const [modalOpen, setModalOpen] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  // The input an edit dialog opens on, for a request that names one.
  const [editFocus, setEditFocus] = useState<string | undefined>(undefined);
  // The provider picked in the gallery on the page; the dialog then opens on that provider's form.
  const [startKind, setStartKind] = useState<SandboxKind | null>(null);
  const [ownDetect, setOwnDetect] = useState<SandboxDetectResponse | null>(null);
  // The profile the dialog saved last; it stands in until the list that is passed down holds it.
  const [lastSaved, setLastSaved] = useState<SandboxProfile | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [nowSecs, setNowSecs] = useState(() => Date.now() / 1000);
  const aliveRef = useRef(true);
  const profilesRef = useRef<HTMLElement | null>(null);
  const vmsRef = useRef<HTMLElement | null>(null);
  // True from the moment a profile is deleted until its card has left the page.
  const cardLeavingRef = useRef(false);
  // True from the moment a VM card here did something until the list of VMs has been read again.
  const vmActedRef = useRef(false);

  useEffect(() => {
    aliveRef.current = true;
    return () => {
      aliveRef.current = false;
    };
  }, []);

  const pageReadsDetect = pageDetect !== undefined;
  const detect = pageReadsDetect ? pageDetect : ownDetect;

  // why: what the host already has decides how little a person must type, and it can change while the page is open
  const refreshDetect = useCallback(async () => {
    if (onRefreshDetect) {
      await onRefreshDetect();
      return;
    }
    let next: SandboxDetectResponse | null = null;
    try {
      next = await client.detectSandboxProviders();
    } catch {
      // why: a daemon that cannot look leaves the setup as it was before detection existed: every field is asked for
      next = null;
    }
    if (aliveRef.current) {
      setOwnDetect(next);
    }
  }, [client, onRefreshDetect]);

  // why: the host is looked at once when the section opens; a reading the page already holds is used as it is, and opening the dialog never asks again
  const detectKnownRef = useRef(pageReadsDetect && pageDetect !== null);
  useEffect(() => {
    if (!detectKnownRef.current) {
      detectKnownRef.current = true;
      void refreshDetect();
    }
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

  // why: a profile saved a moment ago is shown at once, even while the list that is passed down has not caught up
  const knownProfiles = useMemo(
    () =>
      lastSaved && !profiles.some((p) => p.id === lastSaved.id) ? [...profiles, lastSaved] : profiles,
    [profiles, lastSaved],
  );
  const editing = editingId ? (knownProfiles.find((p) => p.id === editingId) ?? null) : null;
  // why: a profile deleted elsewhere while its dialog is open must not turn the dialog into "add a new one"
  const editingGone = editingId !== null && editing === null;

  useEffect(() => {
    if (modalOpen && editingGone) {
      setModalOpen(false);
    }
  }, [modalOpen, editingGone]);

  const reloadProfiles = onRefreshProfiles ?? onRefresh;
  const reloadInstances = onRefreshInstances ?? onRefresh;

  // why: the card that held the keyboard goes when its profile is deleted or its VM destroyed, and the keyboard would be left on nothing; the list it was in takes it instead
  const keepKeyboardOn = useCallback((list: HTMLElement | null) => {
    const active = document.activeElement;
    if (active === null || active === document.body) {
      list?.focus({ preventScroll: true });
    }
  }, []);

  function handleProfileDeleted() {
    cardLeavingRef.current = true;
    keepKeyboardOn(profilesRef.current);
  }

  useEffect(() => {
    if (cardLeavingRef.current) {
      cardLeavingRef.current = false;
      keepKeyboardOn(profilesRef.current);
    }
  }, [profiles, keepKeyboardOn]);

  const handleVmChanged = useCallback(async () => {
    vmActedRef.current = true;
    await reloadInstances();
    keepKeyboardOn(vmsRef.current);
  }, [reloadInstances, keepKeyboardOn]);

  useEffect(() => {
    if (vmActedRef.current) {
      vmActedRef.current = false;
      keepKeyboardOn(vmsRef.current);
    }
  }, [instances, keepKeyboardOn]);

  async function handleRefresh() {
    setRefreshing(true);
    try {
      await Promise.all([onRefresh(), refreshDetect()]);
      setLastSaved(null);
      setNowSecs(Date.now() / 1000);
    } finally {
      setRefreshing(false);
    }
  }

  function handleSaved(profile: SandboxProfile) {
    setLastSaved(profile);
    if (onProfileSaved) {
      onProfileSaved(profile);
    } else {
      void reloadProfiles();
    }
  }

  function openCreate(kind: SandboxKind | null) {
    setEditingId(null);
    setEditFocus(undefined);
    setStartKind(kind);
    setModalOpen(true);
  }

  const openEdit = useCallback((profile: SandboxProfile, focusInputId?: string) => {
    setEditingId(profile.id);
    setEditFocus(focusInputId);
    setStartKind(null);
    setModalOpen(true);
  }, []);

  // why: a room can ask for one profile's dialog, and the request may arrive before the profiles have been read
  useEffect(() => {
    if (!editRequest) {
      return;
    }
    const profile = profiles.find((p) => p.id === editRequest.profileId);
    if (!profile) {
      return;
    }
    openEdit(profile, editRequest.focusInputId);
    onEditRequestHandled?.();
  }, [editRequest, profiles, openEdit, onEditRequestHandled]);

  const hasMicroVmProfile = profiles.some((p) => p.kind !== "local" && p.enabled);
  const sandboxedProviders = useMemo(
    () => [
      ...new Set(
        profiles
          .filter((p) => p.kind !== "local")
          .flatMap((p) => sandboxProfileAgentProviders(p.id, projects, missions, allWorkers)),
      ),
    ],
    [profiles, projects, missions, allWorkers],
  );
  // why: a card speaks for the agents its own profile runs, so the section only speaks while no agent is in a MicroVM yet, or when there is no account at all; it belongs to no single profile, so it counts no copied login and only says where one could be
  const readiness = accounts
    ? sandboxAccountReadiness(accounts, { logins: detect?.cli_logins })
    : null;
  const showAccountNote =
    hasMicroVmProfile &&
    readiness !== null &&
    (readiness.state === "no_accounts" ||
      (readiness.state === "needs_attention" && sandboxedProviders.length === 0));
  const showGallery = profiles.length === 0 && (loaded || loadError !== null);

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
          {/* why: with no profile yet the providers are laid out on the page itself, and a second way in would only repeat them */}
          {profiles.length > 0 && (
            <button
              type="button"
              className="btn-pill btn-pill-accent"
              data-action="add-sandbox-profile"
              onClick={() => openCreate(null)}
            >
              + Connect Provider
            </button>
          )}
        </div>
      </div>

      {loadError && <SandboxErrorBanner error={loadError} />}

      <section
        ref={profilesRef}
        className="sp-section"
        aria-label="Sandbox profiles"
        tabIndex={-1}
      >
        <div className="sp-sec-head">
          <div>
            <div className="sp-sec-label">
              Profiles <span className="sub-count-pill mono">{profiles.length}</span>
            </div>
            <p className="sp-sec-hint">
              Choose where agents run. Set it for a project, then override it for any Captain or
              crewmate. With no profile, an agent runs on this machine.
            </p>
          </div>
        </div>
        {showAccountNote && readiness && (
          <SandboxAccountNote readiness={readiness} onOpenAccounts={onOpenAccounts} />
        )}
        <div className="sp-list-stack">
          {profiles.length === 0 && !(loaded || loadError) && (
            <div className="sp-card sp-empty">Loading sandbox profiles...</div>
          )}
          {showGallery && (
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
                profiles={profiles}
                client={client}
                projects={projects}
                missions={missions}
                workers={allWorkers}
                instances={instances}
                accounts={accounts}
                detect={detect}
                nowSecs={nowSecs}
                onEdit={openEdit}
                onSaved={handleSaved}
                onReload={reloadProfiles}
                onDeleted={handleProfileDeleted}
                onAssignProject={onAssignProject}
                onAssignCaptain={onAssignCaptain}
                onAssignWorker={onAssignWorker}
                onOpenAccounts={onOpenAccounts}
              />
            ))}
        </div>
      </section>

      <section ref={vmsRef} className="sp-section" aria-label="Active sandbox VMs" tabIndex={-1}>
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
                        onChanged={handleVmChanged}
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
          key={editingId ? `edit:${editingId}:${editFocus ?? ""}` : `new:${startKind ?? ""}`}
          editing={editing}
          initialKind={startKind}
          kinds={kinds}
          profiles={knownProfiles}
          detect={detect}
          client={client}
          projects={projects}
          missions={missions}
          accounts={accounts}
          focusInputId={editing ? editFocus : undefined}
          onClose={() => setModalOpen(false)}
          onSaved={handleSaved}
          onUncertain={onRefresh}
          onAssignProject={onAssignProject}
          onAssignCaptain={onAssignCaptain}
          onRecheckDetect={refreshDetect}
          onEditProfile={openEdit}
          onOpenAccounts={
            onOpenAccounts
              ? (provider) => {
                  // why: a named provider opens its own dialog over this one; without a name the page moves to Plans & Usage, and this dialog would be left behind it
                  if (!provider) {
                    setModalOpen(false);
                  }
                  onOpenAccounts(provider);
                }
              : undefined
          }
          onSelectMission={
            onSelectMission
              ? (missionId) => {
                  setModalOpen(false);
                  onSelectMission(missionId);
                }
              : undefined
          }
        />
      )}
    </div>
  );
}
