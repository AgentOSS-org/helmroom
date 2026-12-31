import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import {
  DEFAULT_LOCAL_DAEMON_URL,
  validateDaemonUrl,
  type CaptainClient,
} from "../api/client";
import {
  PROVIDER_PLANS,
  REASONING_LABELS,
  defaultModelSpec,
  findModelSpec,
  formatUsdMicros,
  modelsForProvider,
  providerLabel,
  resolveAccountBuckets,
  resolvePlanHeadline,
  type DaemonConnectionConfig,
  type LiveModelInfo,
  type Mission,
  type PlanUsageSummary,
  type Project,
  type ProviderAccount,
  type ProviderPlan,
  type ProviderStatus,
  type ReasoningEffort,
  type RoleRoutingConfig,
  type SandboxDetectResponse,
  type SandboxInstance,
  type SandboxKindInfo,
  type SandboxProfile,
  type SystemUpdateCheckResponse,
  type Worker,
  type WorkerDefaults,
} from "../api/types";
import { InlineConnectDrawer } from "./InlineConnectDrawer";
import { Modal, isModalOpen } from "./Modal";
import { RoleRoutingEditor } from "./RoleRoutingEditor";
import { ProjectSandboxRow, SandboxPickerField } from "./SandboxPicker";
import { SettingsSandboxesSection } from "./SettingsSandboxesSection";
import {
  DEFAULT_UPDATE_WAIT_TIMEOUT_MS,
  clearManualDesktopRestartVersion,
  evaluateDesktopShellSync,
  isRunningInTauriShell,
  probeDesktopShellInfo,
  probeUiRootReady,
  relaunchDesktopApp,
  resolveLiveDaemonConsoleUrl,
  waitForVerifiedDaemonVerdict,
  writeManualDesktopRestartVersion,
  writeReloadGuardVersion,
} from "../utils/daemonSync";
import { EMPTY_ROLE_ROUTING, countConfiguredRoles } from "../lib/progress";
import type { SandboxErrorText, SandboxSettingsRequest } from "../utils/sandboxes";
import {
  INACTIVITY_PRESETS,
  setInactiveThresholdMins,
  useInactiveThresholdMins,
} from "../utils/workerActivity";

export type SettingsSection =
  | "general"
  | "usage"
  | "defaults"
  | "projects"
  | "sandboxes"
  | "daemon";

interface Props {
  readonly section: SettingsSection;
  readonly theme: "dark" | "light";
  readonly daemonConfig: DaemonConnectionConfig;
  readonly providerMode: string;
  readonly providerStatuses: readonly ProviderStatus[];
  readonly planUsage: readonly PlanUsageSummary[];
  readonly workerDefaults: WorkerDefaults;
  readonly liveModels: readonly LiveModelInfo[];
  readonly projects: readonly Project[];
  readonly missions: readonly Mission[];
  readonly refreshingUsage: boolean;
  readonly client: CaptainClient;
  readonly daemonVersion?: string | null;
  readonly systemUpdateInfo?: SystemUpdateCheckResponse | null;
  readonly systemUpdateStatus?: "idle" | "checking" | "ready" | "error";
  readonly systemUpdateError?: string | null;
  readonly onCheckSystemUpdate?: (() => Promise<SystemUpdateCheckResponse>) | undefined;
  readonly onChangeSection: (section: SettingsSection) => void;
  readonly onClose: () => void;
  readonly onSetTheme: (theme: "dark" | "light") => void;
  readonly onRefreshUsage: () => Promise<void>;
  readonly onAccountsChanged: () => Promise<void>;
  readonly onDeleteAccount: (accountId: string) => Promise<void>;
  readonly onOpenNewProject: () => void;
  readonly onDeleteProject: (projectId: string) => Promise<void>;
  readonly onUpdateDaemonConfig: (next: DaemonConnectionConfig) => void;
  readonly onSaveWorkerDefaults: (payload: {
    readonly default_provider: ProviderPlan;
    readonly default_model: string;
    readonly default_reasoning: ReasoningEffort;
    readonly allow_agent_override: boolean;
    readonly max_concurrent_workers: number;
  }) => Promise<void>;
  readonly onResetProjectWorkerDefaults?: ((projectId: string) => Promise<void>) | undefined;
  /** The global Hillclimb roles; null while they have not been read, or when the daemon knows none. */
  readonly defaultRoleRouting?: RoleRoutingConfig | null | undefined;
  readonly onSaveDefaultRoleRouting?: ((config: RoleRoutingConfig) => Promise<void>) | undefined;
  readonly sandboxProfiles: readonly SandboxProfile[];
  readonly sandboxKinds: readonly SandboxKindInfo[];
  readonly sandboxInstances: readonly SandboxInstance[];
  readonly workersByMission: ReadonlyMap<string, readonly Worker[]>;
  readonly sandboxLoadError: SandboxErrorText | null;
  readonly sandboxesLoaded: boolean;
  readonly onRefreshSandboxes: () => Promise<void>;
  readonly onUpdateProjectSandbox: (projectId: string, profileId: string | null) => Promise<void>;
  readonly onAssignCaptainSandbox: (missionId: string, profileId: string | null) => Promise<void>;
  readonly onAssignWorkerSandbox?:
    | ((workerId: string, profileId: string | null) => Promise<void>)
    | undefined;
  /** What the host has for each sandbox provider; null while it has not been read. */
  readonly sandboxDetect?: SandboxDetectResponse | null | undefined;
  readonly onRefreshSandboxDetect?: (() => Promise<void>) | undefined;
  readonly onRefreshSandboxProfiles?: (() => Promise<void>) | undefined;
  readonly onRefreshSandboxInstances?: (() => Promise<void>) | undefined;
  /** Takes a sandbox profile the daemon just answered with, so the list needs no second read. */
  readonly onSandboxProfileSaved?: ((profile: SandboxProfile) => void) | undefined;
  /** Opens a Captain's room and leaves Settings. */
  readonly onSelectMission?: ((missionId: string) => void) | undefined;
  /** A request, from a room, to open one sandbox profile's edit dialog. */
  readonly sandboxEditRequest?: SandboxSettingsRequest | null | undefined;
  readonly onSandboxEditRequestHandled?: (() => void) | undefined;
  /** A request, from a room, to open one provider's account dialog. */
  readonly accountConnectRequest?: ProviderPlan | null | undefined;
  readonly onAccountConnectRequestHandled?: (() => void) | undefined;
}

const NAV_ITEMS: readonly { readonly id: SettingsSection; readonly label: string }[] = [
  { id: "general", label: "General" },
  { id: "usage", label: "Plans & Usage" },
  { id: "defaults", label: "Crewmate Defaults" },
  { id: "projects", label: "Projects" },
  { id: "sandboxes", label: "Sandboxes" },
  { id: "daemon", label: "Daemon" },
];

function formatVersionTag(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) {
    return "unknown";
  }
  return trimmed.startsWith("v") ? trimmed : `v${trimmed}`;
}

function formatUpdateHost(baseUrl: string | undefined): string {
  if (!baseUrl) {
    return "get.helmroom.dev";
  }
  try {
    return new URL(baseUrl).host || "get.helmroom.dev";
  } catch {
    return "get.helmroom.dev";
  }
}

function formatPublishedDate(unixSecs: number | null): string | null {
  if (unixSecs === null || !Number.isFinite(unixSecs) || unixSecs <= 0) {
    return null;
  }
  try {
    return new Date(unixSecs * 1000).toLocaleDateString(undefined, {
      year: "numeric",
      month: "short",
      day: "numeric",
    });
  } catch {
    return null;
  }
}

function sleepMs(ms: number): Promise<void> {
  return new Promise((resolve) => {
    window.setTimeout(resolve, ms);
  });
}

function barToneClass(leftPct: number | null): string {
  if (leftPct === null) {
    return "usage-fill usage-fill-empty";
  }
  if (leftPct <= 15) {
    return "usage-fill usage-fill-high";
  }
  if (leftPct <= 40) {
    return "usage-fill usage-fill-mid";
  }
  return "usage-fill usage-fill-ok";
}

function authMethodBadge(acc: ProviderAccount): { readonly text: string; readonly mono: boolean } {
  if (acc.workspace_ref) {
    return { text: acc.workspace_ref, mono: true };
  }
  switch (acc.auth_method) {
    case "setup_token":
      return { text: "Setup token", mono: false };
    case "device_oauth":
      return { text: "Device code", mono: false };
    case "agy_cli":
      return { text: "Antigravity CLI", mono: false };
    case "grok_cli":
      return { text: "Grok Build CLI", mono: false };
    case "cli_wrapper":
      return { text: "CLI wrapper", mono: false };
    case "browser_oauth":
      return {
        text:
          acc.provider === "gemini"
            ? "Google OAuth"
            : acc.provider === "grok"
              ? "Grok OAuth"
              : "OAuth",
        mono: false,
      };
    case "headless_oauth":
      return { text: "Manual OAuth", mono: false };
    case "oauth_pkce":
      return { text: "OAuth PKCE", mono: false };
    case "workspace_key":
      return { text: "Workspace key", mono: false };
    case "api_key":
      return {
        text: acc.provider === "openrouter" ? "API key" : "Plan key",
        mono: false,
      };
    default:
      return {
        text: acc.config_dir || "Connected",
        mono: Boolean(acc.config_dir),
      };
  }
}

/** The specialist roles every Hillclimb Captain starts with, until it is given its own from its Crew menu. */
function DefaultRolesCard({
  saved,
  crewDefaults,
  liveModels,
  planUsage,
  onSave,
}: {
  readonly saved: RoleRoutingConfig | null;
  readonly crewDefaults: WorkerDefaults;
  readonly liveModels: readonly LiveModelInfo[];
  readonly planUsage: readonly PlanUsageSummary[];
  readonly onSave: (config: RoleRoutingConfig) => Promise<void>;
}) {
  const [draft, setDraft] = useState<RoleRoutingConfig>(saved ?? EMPTY_ROLE_ROUTING);
  const [dirty, setDirty] = useState(false);
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);

  // why: the roles are read after the page opens, and a Captain's Crew menu can change them; an edit under way is kept
  useEffect(() => {
    if (!dirty) {
      setDraft(saved ?? EMPTY_ROLE_ROUTING);
    }
  }, [saved, dirty]);

  async function handleSave(e: FormEvent) {
    e.preventDefault();
    if (busy || !dirty) {
      return;
    }
    setErr(null);
    setStatus(null);
    setBusy(true);
    try {
      await onSave(draft);
      setDirty(false);
      const count = countConfiguredRoles(draft);
      setStatus(
        count === 0
          ? "Saved. Hillclimb Captains without their own roles now use the crew default for every role."
          : `Saved. Hillclimb Captains without their own roles now start with ${count === 1 ? "this role" : `these ${count} roles`}.`,
      );
    } catch (eObj) {
      setErr(eObj instanceof Error ? eObj.message : "Failed saving the Hillclimb roles.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="sp-section" data-default-hillclimb-roles>
      <div className="sp-sec-head">
        <div>
          <div className="sp-sec-label">Default Hillclimb specialist roles</div>
          <p className="sp-sec-hint">
            Set these once. Every Hillclimb Captain starts with them, until you give a Captain its own
            roles from the Crew menu in its header.
          </p>
        </div>
      </div>
      <form className="sp-card sp-form" onSubmit={(e) => void handleSave(e)}>
        {saved === null ? (
          <p className="rr-hint" role="status">
            The global roles have not loaded yet. If this stays, restart Helmroom to finish an update.
          </p>
        ) : (
          <>
            <RoleRoutingEditor
              value={draft}
              onChange={(next) => {
                setDraft(next);
                setDirty(true);
                setStatus(null);
              }}
              crewDefaults={crewDefaults}
              liveModels={liveModels}
              planUsage={planUsage}
            />
            {err && <div className="m-banner m-banner-err">{err}</div>}
            {status && (
              <div className="m-banner m-banner-ok" role="status">
                {status}
              </div>
            )}
            <div className="modal-actions">
              {dirty && (
                <button
                  type="button"
                  className="btn-pill btn-pill-ghost"
                  disabled={busy}
                  onClick={() => {
                    setDirty(false);
                    setErr(null);
                  }}
                >
                  Discard changes
                </button>
              )}
              <button
                type="submit"
                className="btn-pill btn-pill-accent"
                data-action="save-default-roles"
                disabled={busy || !dirty}
              >
                {busy ? "Saving..." : "Save Hillclimb roles"}
              </button>
            </div>
          </>
        )}
      </form>
    </section>
  );
}

export function SettingsPage({
  section,
  theme,
  daemonConfig,
  providerMode,
  providerStatuses,
  planUsage,
  workerDefaults,
  liveModels,
  projects,
  missions,
  refreshingUsage,
  client,
  daemonVersion: sharedDaemonVersion = null,
  systemUpdateInfo: sharedUpdateInfo = null,
  systemUpdateStatus = "idle",
  systemUpdateError = null,
  onCheckSystemUpdate,
  onChangeSection,
  onClose,
  onSetTheme,
  onRefreshUsage,
  onAccountsChanged,
  onDeleteAccount,
  onOpenNewProject,
  onDeleteProject,
  onUpdateDaemonConfig,
  onSaveWorkerDefaults,
  onResetProjectWorkerDefaults,
  defaultRoleRouting = null,
  onSaveDefaultRoleRouting,
  sandboxProfiles,
  sandboxKinds,
  sandboxInstances,
  workersByMission,
  sandboxLoadError,
  sandboxesLoaded,
  onRefreshSandboxes,
  onUpdateProjectSandbox,
  onAssignCaptainSandbox,
  onAssignWorkerSandbox,
  sandboxDetect,
  onRefreshSandboxDetect,
  onRefreshSandboxProfiles,
  onRefreshSandboxInstances,
  onSandboxProfileSaved,
  onSelectMission,
  sandboxEditRequest,
  onSandboxEditRequestHandled,
  accountConnectRequest,
  onAccountConnectRequestHandled,
}: Props) {
  const [expandedProviders, setExpandedProviders] = useState<Record<string, boolean>>({});
  const inactiveThresholdMins = useInactiveThresholdMins();
  const [connectModalProvider, setConnectModalProvider] = useState<ProviderPlan | null>(null);
  const [confirmDeleteProject, setConfirmDeleteProject] = useState<Project | null>(null);
  const [sandboxModalOpen, setSandboxModalOpen] = useState(false);
  // True after Sandboxes sent the person to Plans & Usage, so that page offers the way back.
  const [cameFromSandboxes, setCameFromSandboxes] = useState(false);
  const navListRef = useRef<HTMLElement | null>(null);
  const [deletingProject, setDeletingProject] = useState(false);
  const [deleteProjectErr, setDeleteProjectErr] = useState<string | null>(null);
  const [confirmDeleteAccount, setConfirmDeleteAccount] = useState<ProviderAccount | null>(null);
  const [deletingAccount, setDeletingAccount] = useState(false);
  const [deleteAccountErr, setDeleteAccountErr] = useState<string | null>(null);
  const [editingAccountId, setEditingAccountId] = useState<string | null>(null);
  const [editAccLabel, setEditAccLabel] = useState("");
  const [editAccCmd, setEditAccCmd] = useState("");
  const [editAccDir, setEditAccDir] = useState("");
  const [editAccBusy, setEditAccBusy] = useState(false);
  const [editAccErr, setEditAccErr] = useState<string | null>(null);

  const [defProvider, setDefProvider] = useState<ProviderPlan>(workerDefaults.default_provider);
  const [defModel, setDefModel] = useState(workerDefaults.default_model);
  const [defReasoning, setDefReasoning] = useState<ReasoningEffort>(workerDefaults.default_reasoning);
  const [allowOverride, setAllowOverride] = useState(workerDefaults.allow_agent_override);
  const [maxConcurrent, setMaxConcurrent] = useState<number>(
    workerDefaults.max_concurrent_workers ?? 0,
  );
  const [lastFiniteConcurrent, setLastFiniteConcurrent] = useState<number>(() =>
    workerDefaults.max_concurrent_workers && workerDefaults.max_concurrent_workers > 0
      ? workerDefaults.max_concurrent_workers
      : 8,
  );
  const [defBusy, setDefBusy] = useState(false);
  const [defStatus, setDefStatus] = useState<string | null>(null);
  const [defErr, setDefErr] = useState<string | null>(null);

  const [kind, setKind] = useState<"local" | "remote">(daemonConfig.kind);
  const [url, setUrl] = useState(
    daemonConfig.url || (daemonConfig.kind === "local" ? DEFAULT_LOCAL_DAEMON_URL : ""),
  );
  const [bearerToken, setBearerToken] = useState(daemonConfig.bearerToken);
  const [connStatus, setConnStatus] = useState<string | null>(null);
  const [connErr, setConnErr] = useState<string | null>(null);

  const [localDaemonVersion, setLocalDaemonVersion] = useState<string | null>(sharedDaemonVersion);
  const [localUpdateInfo, setLocalUpdateInfo] = useState<SystemUpdateCheckResponse | null>(
    sharedUpdateInfo,
  );
  const [updateBusy, setUpdateBusy] = useState<"checking" | "applying" | "restarting" | null>(null);
  const [updateBanner, setUpdateBanner] = useState<{
    readonly tone: "ok" | "info" | "warn" | "err";
    readonly text: string;
  } | null>(null);
  const mountedRef = useRef(true);

  const daemonVersion = sharedDaemonVersion ?? localDaemonVersion;
  const updateInfo = sharedUpdateInfo ?? localUpdateInfo;

  useEffect(() => {
    if (sharedDaemonVersion) {
      setLocalDaemonVersion(sharedDaemonVersion);
    }
  }, [sharedDaemonVersion]);

  useEffect(() => {
    if (sharedUpdateInfo) {
      setLocalUpdateInfo(sharedUpdateInfo);
    }
  }, [sharedUpdateInfo]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (section !== "daemon" || daemonVersion) {
      return;
    }
    let cancelled = false;
    // why: probe only the configured local/remote daemon /healthz when version is not yet cached in App state
    void client
      .healthz()
      .then((h) => {
        if (!cancelled && mountedRef.current) {
          setLocalDaemonVersion(formatVersionTag(h.version));
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [section, client, daemonVersion]);

  useEffect(() => {
    setDefProvider(workerDefaults.default_provider);
    setDefModel(workerDefaults.default_model);
    setDefReasoning(workerDefaults.default_reasoning);
    setAllowOverride(workerDefaults.allow_agent_override);
    const nextMax = workerDefaults.max_concurrent_workers ?? 0;
    setMaxConcurrent(nextMax);
    if (nextMax > 0) {
      setLastFiniteConcurrent(nextMax);
    }
  }, [
    workerDefaults.default_provider,
    workerDefaults.default_model,
    workerDefaults.default_reasoning,
    workerDefaults.allow_agent_override,
    workerDefaults.max_concurrent_workers,
  ]);

  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if (e.key === "Escape") {
        // why: an open dialog closes itself on Escape (or keeps the key for something inside it), and Settings must stay open behind it
        if (e.defaultPrevented || isModalOpen()) {
          return;
        }
        if (confirmDeleteProject !== null) {
          setConfirmDeleteProject(null);
          return;
        }
        if (connectModalProvider !== null) {
          setConnectModalProvider(null);
          return;
        }
        // why: the sandbox profile dialog closes itself on Escape, and Settings must stay open behind it
        if (sandboxModalOpen) {
          return;
        }
        onClose();
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, connectModalProvider, confirmDeleteProject, sandboxModalOpen]);

  async function handleConfirmDeleteProject() {
    if (!confirmDeleteProject) {
      return;
    }
    setDeleteProjectErr(null);
    setDeletingProject(true);
    try {
      await onDeleteProject(confirmDeleteProject.id);
      setConfirmDeleteProject(null);
    } catch (eObj) {
      setDeleteProjectErr(eObj instanceof Error ? eObj.message : "Failed removing project.");
    } finally {
      setDeletingProject(false);
    }
  }

  const connectedPlans = planUsage.filter((p) => p.account_count > 0);
  // why: every provider has a plan entry once usage has been read, so an empty list means the accounts are not known yet, not that there are none
  const sandboxAccounts = useMemo(
    () => (planUsage.length > 0 ? planUsage.flatMap((p) => p.accounts) : undefined),
    [planUsage],
  );

  useEffect(() => {
    if (section !== "usage") {
      setCameFromSandboxes(false);
    }
  }, [section]);

  // why: in a narrow window the sections are one row that scrolls sideways, and the open one must not sit out of view
  useEffect(() => {
    const active = navListRef.current?.querySelector<HTMLElement>('[aria-current="page"]');
    active?.scrollIntoView?.({ inline: "nearest", block: "nearest" });
  }, [section]);

  useEffect(() => {
    if (accountConnectRequest) {
      setConnectModalProvider(accountConnectRequest);
      onAccountConnectRequestHandled?.();
    }
  }, [accountConnectRequest, onAccountConnectRequestHandled]);

  // why: a named provider opens its connect dialog right here, over the sandbox dialog, so the person never loses the step they were on
  function openAccountsFromSandboxes(provider?: ProviderPlan) {
    if (provider) {
      setConnectModalProvider(provider);
      return;
    }
    setCameFromSandboxes(true);
    onChangeSection("usage");
  }
  const defProviderConnected = connectedPlans.some((p) => p.plan === defProvider);
  const defModels = modelsForProvider(defProvider, liveModels, defProviderConnected);
  const defSpec = findModelSpec(defProvider, defModel, liveModels);

  async function handleSaveDefaults(e: FormEvent) {
    e.preventDefault();
    setDefErr(null);
    setDefStatus(null);
    setDefBusy(true);
    try {
      const normalizedMax =
        maxConcurrent <= 0 ? 0 : Math.max(1, Math.min(256, Math.round(maxConcurrent)));
      await onSaveWorkerDefaults({
        default_provider: defProvider,
        default_model: defSpec.id,
        default_reasoning: defReasoning,
        allow_agent_override: allowOverride,
        max_concurrent_workers: normalizedMax,
      });
      setDefStatus(
        normalizedMax === 0
          ? "Saved. Unlimited concurrent crewmates enabled; all agents start immediately with no queue cap."
          : `Saved. Up to ${normalizedMax} crewmates will run simultaneously; additional crewmates queue automatically.`,
      );
    } catch (eObj) {
      setDefErr(eObj instanceof Error ? eObj.message : "Failed saving defaults.");
    } finally {
      setDefBusy(false);
    }
  }

  async function handleSaveDaemon(e: FormEvent) {
    e.preventDefault();
    setConnErr(null);
    setConnStatus(null);
    const effectiveUrl =
      kind === "local" && url.trim() === "" ? DEFAULT_LOCAL_DAEMON_URL : url.trim();
    const invalid = validateDaemonUrl(kind, effectiveUrl);
    if (invalid) {
      setConnErr(invalid);
      return;
    }
    const next: DaemonConnectionConfig = {
      kind,
      url:
        kind === "local" &&
        effectiveUrl === DEFAULT_LOCAL_DAEMON_URL &&
        window.location.origin === DEFAULT_LOCAL_DAEMON_URL
          ? ""
          : effectiveUrl,
      bearerToken: bearerToken.trim(),
    };
    onUpdateDaemonConfig(next);
    setConnStatus(
      kind === "local"
        ? `Connected to local daemon (${effectiveUrl}).`
        : `Connected to remote daemon (${effectiveUrl}).`,
    );
  }

  async function handleDoctor() {
    setConnErr(null);
    setConnStatus(null);
    try {
      const rep = await client.doctor();
      setLocalDaemonVersion(formatVersionTag(rep.version));
      setConnStatus(
        `Healthy: helmroomd v${rep.version} (${rep.mode}) · ${rep.providers_ready}/${rep.providers_total} local harnesses ready.`,
      );
    } catch (eObj) {
      setConnErr(eObj instanceof Error ? eObj.message : "Health check failed.");
    }
  }

  async function waitForDaemonAndReload(expectedVersion?: string): Promise<void> {
    if (!mountedRef.current) {
      return;
    }
    const expectedTag = expectedVersion ? formatVersionTag(expectedVersion) : null;
    const liveConsoleUrl = resolveLiveDaemonConsoleUrl(daemonConfig, window.location);
    const uiProbeUrl = liveConsoleUrl ?? "/";
    setUpdateBanner({
      tone: "info",
      text: expectedTag
        ? `Daemon restarting. Waiting for ${expectedTag} to finish startup and serve the new console...`
        : "Daemon restarting. Waiting for health check and console readiness...",
    });

    const verdict = await waitForVerifiedDaemonVerdict({
      probeHealthz: () => client.healthz(),
      probeUiRoot: () => probeUiRootReady(uiProbeUrl),
      ...(expectedVersion ? { expectedVersion } : {}),
      timeoutMs: DEFAULT_UPDATE_WAIT_TIMEOUT_MS,
      isCancelled: () => !mountedRef.current,
      onProgress: ({ elapsedMs, observedVersion }) => {
        if (!mountedRef.current) {
          return;
        }
        const secs = Math.floor(elapsedMs / 1000);
        if (secs < 2) {
          return;
        }
        if (expectedTag) {
          const detail =
            observedVersion && observedVersion !== expectedTag
              ? ` (still seeing ${observedVersion}, waiting for ${expectedTag}… ${secs}s)`
              : ` (${secs}s)`;
          setUpdateBanner({
            tone: "info",
            text: `Waiting for ${expectedTag} to come online and serve the new console${detail}`,
          });
        } else {
          setUpdateBanner({
            tone: "info",
            text: `Daemon restarting. Verifying live console readiness (${secs}s)...`,
          });
        }
      },
    });

    if (!mountedRef.current) {
      return;
    }
    if (verdict.ok) {
      const targetVersion = verdict.version || expectedVersion || "";
      if (verdict.version) {
        setLocalDaemonVersion(verdict.version);
        writeReloadGuardVersion(verdict.version);
      }
      if (isRunningInTauriShell()) {
        const shellInfo = await probeDesktopShellInfo();
        if (!mountedRef.current) {
          return;
        }
        const shellSync = evaluateDesktopShellSync({
          shellInfo,
          inTauriShell: true,
          daemonVersion: targetVersion,
          isLocalDaemon: daemonConfig.kind === "local",
          manualRestartFallbackVersion: expectedVersion ?? null,
        });
        if (shellSync.kind === "relaunch-available") {
          setUpdateBanner({
            tone: "ok",
            text: `Verified ${verdict.version || "daemon"} online. Relaunching Helmroom desktop app...`,
          });
          await sleepMs(250);
          if (!mountedRef.current) {
            return;
          }
          const relaunched = await relaunchDesktopApp();
          if (relaunched.ok) {
            clearManualDesktopRestartVersion();
            return;
          }
          // why: if relaunch fails (e.g. executable moved), keep the user informed and still refresh into the new console
          if (targetVersion) {
            writeManualDesktopRestartVersion(targetVersion);
          }
          setUpdateBanner({
            tone: "ok",
            text: `Verified ${verdict.version || "daemon"} online (${relaunched.reason}). Reloading console — quit and reopen Helmroom to finish desktop update.`,
          });
        } else if (shellSync.kind === "manual-restart-needed") {
          if (targetVersion) {
            writeManualDesktopRestartVersion(targetVersion);
          }
          setUpdateBanner({
            tone: "ok",
            text: `Verified ${verdict.version || "daemon"} online. Reloading console — quit and reopen Helmroom once to activate the updated desktop shell.`,
          });
        } else {
          clearManualDesktopRestartVersion();
          setUpdateBanner({
            tone: "ok",
            text: `Verified ${verdict.version || "daemon"} online. Loading updated console...`,
          });
        }
      } else {
        setUpdateBanner({
          tone: "ok",
          text: `Verified ${verdict.version || "daemon"} online. Loading updated console...`,
        });
      }
      await sleepMs(350);
      if (!mountedRef.current) {
        return;
      }
      if (liveConsoleUrl) {
        // why: if the desktop shell opened on its embedded tauri:// bundle, switch straight to live helmroomd instead of reloading stale bundled assets
        window.location.replace(liveConsoleUrl);
      } else {
        window.location.reload();
      }
      return;
    }

    if (verdict.reason === "timeout") {
      setUpdateBusy(null);
      setUpdateBanner({
        tone: "err",
        text: expectedTag
          ? `Did not confirm ${expectedTag} serving the updated console within ${Math.round(DEFAULT_UPDATE_WAIT_TIMEOUT_MS / 1000)}s${verdict.lastVersion ? ` (last saw ${verdict.lastVersion})` : ""}. Check helmroomd.log or test connection below.`
          : `Daemon did not respond within ${Math.round(DEFAULT_UPDATE_WAIT_TIMEOUT_MS / 1000)}s after restart. Check helmroomd.log or test connection below.`,
      });
    }
  }

  async function handleCheckUpdates() {
    setUpdateBusy("checking");
    setUpdateBanner(null);
    try {
      const res = onCheckSystemUpdate
        ? await onCheckSystemUpdate()
        : await client.checkSystemUpdate({ refresh: true });
      if (!mountedRef.current) {
        return;
      }
      setLocalUpdateInfo(res);
      setLocalDaemonVersion(formatVersionTag(res.current_version));
      if (res.update_available) {
        setUpdateBanner({
          tone: "info",
          text: `Update available: ${formatVersionTag(res.latest_version)} (running ${formatVersionTag(res.current_version)}).`,
        });
      } else {
        setUpdateBanner({
          tone: "ok",
          text: `Up to date (${formatVersionTag(res.current_version)}).`,
        });
      }
    } catch (eObj) {
      if (mountedRef.current) {
        setUpdateBanner({
          tone: "err",
          text: eObj instanceof Error ? eObj.message : "Failed checking for signed updates.",
        });
      }
    } finally {
      if (mountedRef.current) {
        setUpdateBusy(null);
      }
    }
  }

  async function handleApplyUpdate() {
    if (!updateInfo || !updateInfo.update_available) {
      return;
    }
    setUpdateBusy("applying");
    setUpdateBanner({
      tone: "info",
      text: `Downloading ${formatVersionTag(updateInfo.latest_version)}, verifying YubiKey OpenSSH signatures and SHA-256, and swapping binaries...`,
    });
    try {
      const res = await client.applySystemUpdate({
        version: updateInfo.latest_version,
        restart: true,
      });
      await waitForDaemonAndReload(res.installed_version);
    } catch (eObj) {
      if (mountedRef.current) {
        setUpdateBusy(null);
        setUpdateBanner({
          tone: "err",
          text: eObj instanceof Error ? eObj.message : "Failed applying signed update.",
        });
      }
    }
  }

  async function handleRestartDaemon() {
    setUpdateBusy("restarting");
    setUpdateBanner({
      tone: "info",
      text: "Requesting graceful daemon restart...",
    });
    try {
      await client.restartDaemon();
      await waitForDaemonAndReload();
    } catch (eObj) {
      if (mountedRef.current) {
        setUpdateBusy(null);
        setUpdateBanner({
          tone: "err",
          text: eObj instanceof Error ? eObj.message : "Failed restarting daemon.",
        });
      }
    }
  }

  function toggleProviderCard(plan: string) {
    setExpandedProviders((prev) => ({ ...prev, [plan]: !prev[plan] }));
  }

  function startEditAccount(acc: ProviderAccount) {
    setEditingAccountId(acc.id);
    setEditAccLabel(acc.label);
    setEditAccCmd(acc.cli_command ?? "");
    setEditAccDir(acc.config_dir ?? "");
    setEditAccErr(null);
  }

  async function handleSaveAccountConfig(e: FormEvent, accountId: string) {
    e.preventDefault();
    setEditAccErr(null);
    setEditAccBusy(true);
    try {
      await client.updateAccount(accountId, {
        label: editAccLabel.trim(),
        cli_command: editAccCmd.trim(),
        config_dir: editAccDir.trim(),
      });
      setEditingAccountId(null);
      await onAccountsChanged();
    } catch (eObj) {
      setEditAccErr(eObj instanceof Error ? eObj.message : "Failed updating account.");
    } finally {
      setEditAccBusy(false);
    }
  }

  async function handleConfirmDeleteAccount() {
    if (!confirmDeleteAccount || deletingAccount) {
      return;
    }
    setDeletingAccount(true);
    setDeleteAccountErr(null);
    try {
      await onDeleteAccount(confirmDeleteAccount.id);
      setConfirmDeleteAccount(null);
    } catch (eObj) {
      setDeleteAccountErr(eObj instanceof Error ? eObj.message : "Failed removing account.");
    } finally {
      setDeletingAccount(false);
    }
  }

  return (
    <div className="settings-shell" aria-label="Settings">
      <aside className="settings-nav">
        <button type="button" className="settings-back-btn" onClick={onClose}>
          <span aria-hidden="true">←</span>
          <span>Settings</span>
        </button>

        <nav ref={navListRef} className="settings-nav-list" aria-label="Settings sections">
          {NAV_ITEMS.map((item) => (
            <button
              key={item.id}
              type="button"
              className={`settings-nav-item ${section === item.id ? "settings-nav-item-active" : ""}`}
              aria-current={section === item.id ? "page" : undefined}
              onClick={() => onChangeSection(item.id)}
            >
              {item.label}
            </button>
          ))}
        </nav>

        <div className="settings-nav-foot">
          <span className="settings-mode-pill">
            {providerMode === "simulated-demo" ? "Demo mode" : "Live daemon"}
          </span>
        </div>
      </aside>

      <main className="settings-main">
        <div className="settings-container">
          {section === "general" && (
            <div className="sp-stack">
              <div className="sp-header">
                <h1 className="sp-title">General</h1>
                <p className="sp-subtitle">Appearance and local workspace preferences.</p>
              </div>

              <section className="sp-card">
                <div className="sp-card-row">
                  <div>
                    <div className="sp-row-title">Appearance</div>
                    <div className="sp-row-sub">Choose dark or light surfaces for Helmroom.</div>
                  </div>
                  <div className="seg-control">
                    <button
                      type="button"
                      className={`seg-btn ${theme === "dark" ? "seg-btn-active" : ""}`}
                      onClick={() => onSetTheme("dark")}
                    >
                      Dark
                    </button>
                    <button
                      type="button"
                      className={`seg-btn ${theme === "light" ? "seg-btn-active" : ""}`}
                      onClick={() => onSetTheme("light")}
                    >
                      Light
                    </button>
                  </div>
                </div>
              </section>

              <section className="sp-card">
                <div className="sp-card-row sp-card-row-wrap">
                  <div className="sp-row-copy">
                    <div className="sp-row-title">Agent inactivity timeout</div>
                    <div className="sp-row-sub">
                      Agents with no active turn for this duration are shown as Inactive and
                      excluded from live crew counts. Messaging an inactive agent wakes it
                      immediately.
                    </div>
                  </div>
                  <div
                    className="seg-control seg-control-multi"
                    role="radiogroup"
                    aria-label="Agent inactivity timeout"
                    data-inactivity-timeout-control="true"
                  >
                    {INACTIVITY_PRESETS.map((preset) => {
                      const selected = inactiveThresholdMins === preset.mins;
                      return (
                        <button
                          key={preset.mins}
                          type="button"
                          role="radio"
                          aria-checked={selected}
                          data-inactivity-preset={preset.mins}
                          className={`seg-btn ${selected ? "seg-btn-active" : ""}`}
                          onClick={() => setInactiveThresholdMins(preset.mins)}
                        >
                          {preset.label}
                        </button>
                      );
                    })}
                  </div>
                </div>
              </section>
            </div>
          )}

          {section === "usage" && (
            <div className="sp-stack">
              {cameFromSandboxes && (
                <button
                  type="button"
                  className="sp-breadcrumb"
                  data-action="back-to-sandboxes"
                  onClick={() => onChangeSection("sandboxes")}
                >
                  ← Back to Sandboxes
                </button>
              )}
              <div className="sp-header sp-header-row">
                <div>
                  <h1 className="sp-title">Plans &amp; Usage</h1>
                  <p className="sp-subtitle">
                    Connect multiple subscriptions for any provider. Captains and crewmates see live
                    pooled headroom before spawning.
                  </p>
                </div>
                <div className="sp-header-actions">
                  <button
                    type="button"
                    className="btn-pill btn-pill-ghost"
                    disabled={refreshingUsage}
                    onClick={() => void onRefreshUsage()}
                  >
                    {refreshingUsage ? "Refreshing..." : "↻ Refresh Live"}
                  </button>
                </div>
              </div>

              <section className="sp-section">
                <div className="sp-sec-head">
                  <div>
                    <div className="sp-sec-label">Your subscriptions</div>
                    <p className="sp-sec-hint">
                      Connected accounts pooled per provider. Click any provider to inspect accounts
                      or connect another.
                    </p>
                  </div>
                </div>

                <div className="sub-list">
                  {planUsage.map((plan) => {
                    const expanded = expandedProviders[plan.plan] ?? false;
                    const cliStatus = providerStatuses.find((s) => s.plan === plan.plan);
                    const headline = resolvePlanHeadline(plan);
                    return (
                      <div key={plan.plan} className="sub-card" data-provider-card={plan.plan}>
                        <button
                          type="button"
                          className="sub-card-trigger"
                          onClick={() => toggleProviderCard(plan.plan)}
                          aria-expanded={expanded}
                        >
                          <div className="sub-card-head">
                            <span className="sub-card-title-row">
                              <span className="sub-caret" aria-hidden="true">
                                {expanded ? "▾" : "▸"}
                              </span>
                              <span className="sub-name">{plan.display_name}</span>
                              <span className="sub-count-pill">
                                {plan.account_count === 0
                                  ? "Not connected"
                                  : `${plan.account_count} ${plan.account_count === 1 ? "account" : "accounts"}`}
                              </span>
                            </span>

                            <span
                              className={headline.isMetric ? "sub-left-val mono" : "sub-unread"}
                            >
                              {headline.label}
                            </span>
                          </div>

                          {plan.account_count > 0 && (
                            <div className="sub-pooled-bar">
                              <div className="usage-track sub-track">
                                <div
                                  className={barToneClass(headline.barPct)}
                                  style={{
                                    width:
                                      headline.barPct !== null
                                        ? `${Math.max(headline.barPct, 3)}%`
                                        : "0%",
                                  }}
                                />
                              </div>
                              <div className="sub-pooled-note">
                                {plan.lowest_account_note || plan.headroom_note}
                              </div>
                            </div>
                          )}
                        </button>

                        {expanded && (
                          <div className="sub-accounts">
                            {providerMode !== "simulated-demo" &&
                              cliStatus &&
                              !cliStatus.available && (
                                <div className="sub-cli-warn" role="status">
                                  Local CLI not found on PATH. {cliStatus.detail}.
                                </div>
                              )}
                            {plan.accounts.length === 0 && (
                              <div className="sub-empty-note">
                                No {plan.display_name} account connected yet. Connect one to query
                                live {plan.display_name} models and run agents on your plan.
                              </div>
                            )}
                            {plan.accounts.map((acc) => {
                              const creditText =
                                acc.credit_balance_micros !== null
                                  ? `${formatUsdMicros(acc.credit_balance_micros)} credits left`
                                  : null;
                              const badge = authMethodBadge(acc);
                              const buckets = resolveAccountBuckets(acc);
                              const gridClass =
                                buckets.length === 1
                                  ? "acc-bars acc-bars-1"
                                  : buckets.length === 3
                                    ? "acc-bars acc-bars-3"
                                    : "acc-bars";
                              const isEditing = editingAccountId === acc.id;
                              const defaultBin =
                                acc.provider === "gemini"
                                  ? "agy"
                                  : acc.provider === "openrouter"
                                    ? "pi"
                                    : acc.provider === "opencode-go"
                                      ? "opencode"
                                      : acc.provider;
                              return (
                                <div key={acc.id} className="acc-row" data-account-id={acc.id}>
                                  <div className="acc-head">
                                    <div className="acc-title-wrap">
                                      <span className="acc-label">{acc.label}</span>
                                      <span
                                        className={`auth-method-pill ${badge.mono ? "mono" : ""}`}
                                      >
                                        {badge.text}
                                      </span>
                                      {acc.cli_command && (
                                        <span
                                          className="auth-method-pill mono"
                                          title={
                                            acc.config_dir
                                              ? `Command: ${acc.cli_command} · Config dir: ${acc.config_dir}`
                                              : `Command: ${acc.cli_command} (uses wrapper's own config dir)`
                                          }
                                        >
                                          {acc.cli_command}
                                        </span>
                                      )}
                                    </div>
                                    <div className="acc-head-right">
                                      {creditText && (
                                        <span className="mono acc-credit">{creditText}</span>
                                      )}
                                      <button
                                        type="button"
                                        className="acc-edit-btn"
                                        onClick={() =>
                                          isEditing
                                            ? setEditingAccountId(null)
                                            : startEditAccount(acc)
                                        }
                                        title={`Configure CLI command for ${plan.display_name} ${acc.label}`}
                                      >
                                        {isEditing ? "Close" : "Configure"}
                                      </button>
                                      <button
                                        type="button"
                                        className="acc-remove-btn"
                                        onClick={() => {
                                          setDeleteAccountErr(null);
                                          setConfirmDeleteAccount(acc);
                                        }}
                                        title={`Remove ${plan.display_name} ${acc.label}`}
                                      >
                                        Remove
                                      </button>
                                    </div>
                                  </div>

                                  {isEditing && (
                                    <form
                                      className="acc-edit-form"
                                      onSubmit={(e) => void handleSaveAccountConfig(e, acc.id)}
                                    >
                                      <div className="acc-edit-grid">
                                        <div className="m-field">
                                          <label
                                            htmlFor={`acc-lbl-${acc.id}`}
                                            className="m-label"
                                          >
                                            Label
                                          </label>
                                          <input
                                            id={`acc-lbl-${acc.id}`}
                                            className="m-input"
                                            value={editAccLabel}
                                            onChange={(e) => setEditAccLabel(e.target.value)}
                                            required
                                          />
                                        </div>
                                        <div className="m-field">
                                          <label
                                            htmlFor={`acc-cmd-${acc.id}`}
                                            className="m-label"
                                          >
                                            CLI command
                                          </label>
                                          <input
                                            id={`acc-cmd-${acc.id}`}
                                            className="m-input mono"
                                            value={editAccCmd}
                                            onChange={(e) => setEditAccCmd(e.target.value)}
                                            placeholder={`${defaultBin} (blank = default)`}
                                          />
                                        </div>
                                        <div className="m-field">
                                          <label
                                            htmlFor={`acc-dir-${acc.id}`}
                                            className="m-label"
                                          >
                                            Config dir <span className="m-opt">(optional)</span>
                                          </label>
                                          <input
                                            id={`acc-dir-${acc.id}`}
                                            className="m-input mono"
                                            value={editAccDir}
                                            onChange={(e) => setEditAccDir(e.target.value)}
                                            placeholder="Auto (blank = wrapper default)"
                                          />
                                        </div>
                                      </div>
                                      <div className="acc-edit-foot">
                                        <span className="icd-cmd-hint">
                                          Seat ID: <code className="chat-code">{acc.id}</code> ·
                                          When CLI command is set and Config dir is blank, Captain
                                          leaves config env unset so your wrapper selects its own
                                          profile &amp; MCPs.
                                        </span>
                                        <div className="acc-edit-actions">
                                          <button
                                            type="button"
                                            className="btn-pill btn-pill-ghost"
                                            onClick={() => setEditingAccountId(null)}
                                          >
                                            Cancel
                                          </button>
                                          <button
                                            type="submit"
                                            className="btn-pill btn-pill-accent"
                                            disabled={editAccBusy}
                                          >
                                            {editAccBusy ? "Saving..." : "Save"}
                                          </button>
                                        </div>
                                      </div>
                                      {editAccErr && (
                                        <div className="m-banner m-banner-err">{editAccErr}</div>
                                      )}
                                    </form>
                                  )}

                                  <div className={gridClass}>
                                    {buckets.map((bucket) => {
                                      const hasPct = bucket.left_pct !== null;
                                      const hasCreditOnly =
                                        !hasPct &&
                                        acc.credit_balance_micros !== null &&
                                        (acc.provider === "openrouter" ||
                                          acc.provider === "opencode");
                                      const barPct = hasPct
                                        ? bucket.left_pct
                                        : hasCreditOnly
                                          ? acc.credit_balance_micros && acc.credit_balance_micros > 0
                                            ? 100
                                            : 0
                                          : null;
                                      const valueText = hasPct
                                        ? `${bucket.left_pct}% left${
                                            bucket.resets_at ? ` · resets ${bucket.resets_at}` : ""
                                          }${
                                            bucket.detail && !bucket.detail.startsWith("Models within")
                                              ? ` · ${bucket.detail}`
                                              : ""
                                          }`
                                        : bucket.detail || "Not read yet";
                                      return (
                                        <div
                                          key={bucket.id}
                                          className="acc-metric"
                                          title={bucket.detail || undefined}
                                        >
                                          <div className="acc-metric-top">
                                            <span>{bucket.label}</span>
                                            <span
                                              className={
                                                hasPct || hasCreditOnly ? "mono" : "sub-unread"
                                              }
                                            >
                                              {valueText}
                                            </span>
                                          </div>
                                          <div className="usage-track">
                                            <div
                                              className={barToneClass(barPct)}
                                              style={{
                                                width:
                                                  barPct !== null
                                                    ? `${Math.max(barPct, 3)}%`
                                                    : "0%",
                                              }}
                                            />
                                          </div>
                                        </div>
                                      );
                                    })}
                                  </div>
                                  {acc.status_note && (
                                    <div className="acc-status-note">{acc.status_note}</div>
                                  )}
                                </div>
                              );
                            })}

                            {plan.plan === "gemini" && plan.account_count >= 1 ? (
                              <div className="sub-single-seat-note">
                                Antigravity CLI (agy) uses one active Google sign-in per machine.
                              </div>
                            ) : (
                              <button
                                type="button"
                                className="connect-another-row"
                                data-connect-btn={plan.plan}
                                onClick={() => setConnectModalProvider(plan.plan)}
                              >
                                {plan.plan === "gemini"
                                  ? "+ Connect Gemini (Antigravity)"
                                  : plan.account_count === 0
                                    ? `+ Connect a ${plan.display_name} account`
                                    : `+ Connect another ${plan.display_name} account`}
                              </button>
                            )}
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              </section>
            </div>
          )}

          {section === "defaults" && (
            <div className="sp-stack">
              <div className="sp-header">
                <h1 className="sp-title">Global Crewmate Defaults</h1>
                <p className="sp-subtitle">
                  Baseline profile every new project inherits. You can override defaults per
                  project right from any Captain&apos;s page.
                </p>
              </div>

              <form className="sp-card sp-form" onSubmit={(e) => void handleSaveDefaults(e)}>
                {connectedPlans.length === 0 && (
                  <div className="m-banner m-banner-info">
                    No provider plans connected yet. Connect a plan in Plans &amp; Usage to fetch
                    live models.
                  </div>
                )}
                <div className="m-grid-3">
                  <div className="m-field">
                    <label htmlFor="sp-def-provider" className="m-label">
                      Default provider
                    </label>
                    <select
                      id="sp-def-provider"
                      className="m-select"
                      value={defProvider}
                      disabled={connectedPlans.length === 0}
                      onChange={(e) => {
                        const next = e.target.value as ProviderPlan;
                        const def = defaultModelSpec(next, liveModels);
                        setDefProvider(next);
                        setDefModel(def.id);
                        setDefReasoning(def.defaultEffort);
                      }}
                    >
                      {(connectedPlans.length > 0
                        ? PROVIDER_PLANS.filter((p) =>
                            connectedPlans.some((cp) => cp.plan === p.id),
                          )
                        : PROVIDER_PLANS
                      ).map((p) => (
                        <option key={p.id} value={p.id}>
                          {p.label}
                        </option>
                      ))}
                    </select>
                  </div>

                  <div className="m-field">
                    <label htmlFor="sp-def-model" className="m-label">
                      Default model
                    </label>
                    <select
                      id="sp-def-model"
                      className="m-select"
                      value={defModels.length > 0 ? defSpec.id : ""}
                      disabled={defModels.length === 0}
                      onChange={(e) => {
                        const spec = findModelSpec(defProvider, e.target.value, liveModels);
                        setDefModel(spec.id);
                        if (!spec.supportedEfforts.includes(defReasoning)) {
                          setDefReasoning(spec.defaultEffort);
                        }
                      }}
                    >
                      {defModels.length === 0 ? (
                        <option value="">Connect a plan first</option>
                      ) : (
                        defModels.map((m) => (
                          <option key={m.id} value={m.id}>
                            {m.label}
                          </option>
                        ))
                      )}
                    </select>
                  </div>

                  <div className="m-field">
                    <label htmlFor="sp-def-reasoning" className="m-label">
                      Default reasoning
                    </label>
                    <select
                      id="sp-def-reasoning"
                      className="m-select"
                      value={defReasoning}
                      onChange={(e) => setDefReasoning(e.target.value as ReasoningEffort)}
                    >
                      {defSpec.supportedEfforts.map((eff) => (
                        <option key={eff} value={eff}>
                          {REASONING_LABELS[eff]}
                        </option>
                      ))}
                    </select>
                  </div>
                </div>

                <div className="m-field">
                  <label htmlFor="sp-max-concurrent" className="m-label">
                    Max concurrent crewmates:{" "}
                    <strong>{maxConcurrent === 0 ? "∞ Unlimited" : maxConcurrent}</strong>
                  </label>
                  <div className="concurrency-controls">
                    <input
                      id="sp-max-concurrent"
                      type="range"
                      min={1}
                      max={32}
                      step={1}
                      value={maxConcurrent === 0 ? 32 : Math.min(32, Math.max(1, maxConcurrent))}
                      onChange={(e) => {
                        const n = Number(e.target.value);
                        setMaxConcurrent(n);
                        setLastFiniteConcurrent(n);
                      }}
                      className="sp-concurrency-slider"
                    />
                    <input
                      type="number"
                      min={1}
                      max={256}
                      step={1}
                      data-sp-concurrent-input
                      className="concurrency-num-input mono"
                      value={maxConcurrent === 0 ? "" : String(maxConcurrent)}
                      placeholder="∞"
                      aria-label="Max concurrent crewmates manual value"
                      onChange={(e) => {
                        const raw = e.target.value.trim();
                        if (raw === "") {
                          setMaxConcurrent(0);
                          return;
                        }
                        const parsed = Number.parseInt(raw, 10);
                        if (Number.isFinite(parsed) && parsed >= 1) {
                          const clamped = Math.min(256, parsed);
                          setMaxConcurrent(clamped);
                          setLastFiniteConcurrent(clamped);
                        }
                      }}
                    />
                    <button
                      type="button"
                      data-action="sp-toggle-unlimited-crew"
                      aria-pressed={maxConcurrent === 0}
                      className={`concurrency-inf-btn ${maxConcurrent === 0 ? "concurrency-inf-btn-active" : ""}`}
                      onClick={() => {
                        if (maxConcurrent === 0) {
                          setMaxConcurrent(Math.max(1, lastFiniteConcurrent));
                        } else {
                          setLastFiniteConcurrent(maxConcurrent);
                          setMaxConcurrent(0);
                        }
                      }}
                    >
                      ∞ Unlimited
                    </button>
                  </div>
                  <span className="sp-concurrency-hint">
                    {maxConcurrent === 0
                      ? "All spawned crewmates run in parallel with no queue cap. Set a numeric limit to cap RAM usage."
                      : "Extra crewmates queue safely until a slot and host RAM headroom open up."}
                  </span>
                </div>

                <label className="toggle-card">
                  <div className="toggle-copy">
                    <span className="toggle-title">
                      Allow Captains and Crewmates to choose provider, model, and reasoning
                    </span>
                    <span className="toggle-sub">
                      When enabled, any Captain or Crewmate can inspect live plan usage across all
                      connected accounts and pick the best model and reasoning level for its sub-crewmates.
                    </span>
                  </div>
                  <input
                    type="checkbox"
                    className="toggle-check"
                    checked={allowOverride}
                    onChange={(e) => setAllowOverride(e.target.checked)}
                  />
                </label>

                {defErr && <div className="m-banner m-banner-err">{defErr}</div>}
                {defStatus && <div className="m-banner m-banner-ok">{defStatus}</div>}

                <div className="modal-actions">
                  <button type="submit" className="btn-pill btn-pill-accent" disabled={defBusy}>
                    {defBusy ? "Saving..." : "Save Global Defaults"}
                  </button>
                </div>
              </form>

              {onSaveDefaultRoleRouting && (
                <DefaultRolesCard
                  saved={defaultRoleRouting}
                  crewDefaults={workerDefaults}
                  liveModels={liveModels}
                  planUsage={planUsage}
                  onSave={onSaveDefaultRoleRouting}
                />
              )}

              {projects.length > 0 && (
                <section className="sp-section">
                  <div className="sp-sec-head">
                    <div>
                      <div className="sp-sec-label">Per-project profiles</div>
                      <p className="sp-sec-hint">
                        Projects inherit your global defaults until customized from a Captain&apos;s
                        header.
                      </p>
                    </div>
                  </div>
                  <div className="sp-list-stack">
                    {projects.map((proj) => {
                      const custom = proj.worker_defaults ?? null;
                      const customSpec = custom
                        ? findModelSpec(custom.default_provider, custom.default_model, liveModels)
                        : null;
                      return (
                        <div key={proj.id} className="sp-card sp-card-row">
                          <div>
                            <div className="sp-row-title">
                              {proj.name}{" "}
                              <span className="sub-count-pill">
                                {custom ? "Custom profile" : "Global default"}
                              </span>
                            </div>
                            <div className="sp-row-sub">
                              {custom && customSpec
                                ? `${PROVIDER_PLANS.find((p) => p.id === custom.default_provider)?.label ?? custom.default_provider} · ${customSpec.label} · ${REASONING_LABELS[custom.default_reasoning]} · ${custom.max_concurrent_workers === 0 ? "∞ unlimited" : `max ${custom.max_concurrent_workers ?? 4} concurrent`}`
                                : "Inherits global crewmate defaults above"}
                            </div>
                          </div>
                          {custom && onResetProjectWorkerDefaults && (
                            <button
                              type="button"
                              className="btn-pill btn-pill-ghost"
                              onClick={() => void onResetProjectWorkerDefaults(proj.id)}
                            >
                              Reset to global
                            </button>
                          )}
                        </div>
                      );
                    })}
                  </div>
                </section>
              )}
            </div>
          )}

          {section === "projects" && (
            <div className="sp-stack">
              <div className="sp-header sp-header-row">
                <div>
                  <h1 className="sp-title">Projects</h1>
                  <p className="sp-subtitle">Organize Captains into focused workspaces.</p>
                </div>
                <button
                  type="button"
                  className="btn-pill btn-pill-accent"
                  onClick={onOpenNewProject}
                >
                  + New Project
                </button>
              </div>

              {projects.length > 0 && sandboxProfiles.length === 0 && (
                <SandboxPickerField
                  id="sbx-projects-hint"
                  label="Default sandbox"
                  profiles={sandboxProfiles}
                  value={null}
                  inheritLabel=""
                  emptyText="Captains in every project run on this machine."
                  onChange={() => undefined}
                  onOpenSandboxSettings={() => onChangeSection("sandboxes")}
                />
              )}

              <div className="sp-list-stack">
                {projects.length === 0 ? (
                  <div className="sp-card sp-empty">
                    No projects yet. Create one to group your Captains cleanly.
                  </div>
                ) : (
                  projects.map((proj) => {
                    const count = missions.filter((m) => m.project_id === proj.id).length;
                    // why: with no profiles configured the row stays as it was, unless this project still points at one
                    const showSandbox =
                      sandboxProfiles.length > 0 || Boolean(proj.sandbox_profile_id);
                    return (
                      <div key={proj.id} className="sp-card sbx-project-card">
                        <div className="sp-card-row">
                          <div>
                            <div className="sp-row-title">
                              {proj.name}{" "}
                              <span className="sub-count-pill">
                                {count} {count === 1 ? "Captain" : "Captains"}
                              </span>
                            </div>
                            {proj.description && (
                              <div className="sp-row-sub">{proj.description}</div>
                            )}
                            {proj.workspace_dir && (
                              <div className="acc-dir mono">{proj.workspace_dir}</div>
                            )}
                          </div>
                          <button
                            type="button"
                            className="btn-pill btn-pill-ghost"
                            onClick={() => setConfirmDeleteProject(proj)}
                          >
                            Remove
                          </button>
                        </div>
                        {showSandbox && (
                          <ProjectSandboxRow
                            project={proj}
                            profiles={sandboxProfiles}
                            onApply={onUpdateProjectSandbox}
                          />
                        )}
                      </div>
                    );
                  })
                )}
              </div>
            </div>
          )}

          {section === "sandboxes" && (
            <SettingsSandboxesSection
              client={client}
              profiles={sandboxProfiles}
              kinds={sandboxKinds}
              instances={sandboxInstances}
              projects={projects}
              missions={missions}
              workersByMission={workersByMission}
              loadError={sandboxLoadError}
              loaded={sandboxesLoaded}
              onRefresh={onRefreshSandboxes}
              onRefreshProfiles={onRefreshSandboxProfiles}
              onRefreshInstances={onRefreshSandboxInstances}
              onProfileSaved={onSandboxProfileSaved}
              onModalOpenChange={setSandboxModalOpen}
              accounts={sandboxAccounts}
              onAssignProject={onUpdateProjectSandbox}
              onAssignCaptain={onAssignCaptainSandbox}
              onAssignWorker={onAssignWorkerSandbox}
              onOpenAccounts={openAccountsFromSandboxes}
              onSelectMission={onSelectMission}
              detect={sandboxDetect}
              onRefreshDetect={onRefreshSandboxDetect}
              editRequest={sandboxEditRequest}
              onEditRequestHandled={onSandboxEditRequestHandled}
            />
          )}

          {section === "daemon" && (
            <div className="sp-stack">
              <div className="sp-header">
                <h1 className="sp-title">Updates &amp; Daemon Control</h1>
                <p className="sp-subtitle">
                  Verify signed releases on demand, install atomic binary updates, or restart
                  helmroomd cleanly.
                </p>
              </div>

              <section className="sp-card sp-form" aria-label="Updates and daemon control">
                <div className="sp-update-top">
                  <div className="sp-update-version-wrap">
                    <span className="sp-row-title">
                      Running daemon
                      <span className="sub-count-pill mono">
                        {updateInfo
                          ? formatVersionTag(updateInfo.current_version)
                          : (daemonVersion ?? "Checking...")}
                      </span>
                    </span>
                    <span className="sp-update-badge">
                      YubiKey OpenSSH signed via {formatUpdateHost(updateInfo?.base_url)}
                    </span>
                  </div>
                </div>

                {updateInfo && (
                  <div className="sp-update-meta">
                    <div className="sp-update-meta-item">
                      <span className="sp-update-meta-label">Latest signed release</span>
                      <span className="sp-update-meta-val mono">
                        {formatVersionTag(updateInfo.latest_version)}
                        {formatPublishedDate(updateInfo.published_ts)
                          ? ` (${formatPublishedDate(updateInfo.published_ts)})`
                          : ""}
                      </span>
                    </div>
                    <div className="sp-update-meta-item">
                      <span className="sp-update-meta-label">Platform target</span>
                      <span className="sp-update-meta-val mono">{updateInfo.target_triple}</span>
                    </div>
                    <div className="sp-update-meta-item sp-update-meta-wide">
                      <span className="sp-update-meta-label">Install directory</span>
                      <span className="sp-update-meta-val mono">{updateInfo.install_dir}</span>
                    </div>
                  </div>
                )}

                {updateInfo && !updateInfo.can_self_update && (
                  <div className="m-banner m-banner-warn" role="status">
                    {updateInfo.cannot_self_update_reason ||
                      "Install directory is not writable by the current user. Self-update is disabled for this path."}
                  </div>
                )}

                {updateBanner ? (
                  <div
                    className={`m-banner m-banner-${updateBanner.tone}`}
                    role={updateBanner.tone === "err" ? "alert" : "status"}
                  >
                    {updateBanner.text}
                  </div>
                ) : updateInfo ? (
                  <div
                    className={`m-banner ${updateInfo.update_available ? "m-banner-info" : "m-banner-ok"}`}
                    role="status"
                  >
                    {updateInfo.update_available
                      ? `Update available: ${formatVersionTag(updateInfo.latest_version)} (running ${formatVersionTag(updateInfo.current_version)}).`
                      : `Up to date (${formatVersionTag(updateInfo.current_version)}).`}
                  </div>
                ) : systemUpdateStatus === "error" && systemUpdateError ? (
                  <div className="m-banner m-banner-err" role="alert">
                    {systemUpdateError}
                  </div>
                ) : null}

                <div className="sp-update-actions">
                  <button
                    type="button"
                    className="btn-pill btn-pill-ghost"
                    disabled={updateBusy !== null || systemUpdateStatus === "checking"}
                    onClick={() => void handleCheckUpdates()}
                  >
                    {updateBusy === "checking" || systemUpdateStatus === "checking"
                      ? "Checking..."
                      : "Check for Updates"}
                  </button>

                  {updateInfo?.update_available && (
                    <button
                      type="button"
                      className="btn-pill btn-pill-accent"
                      disabled={updateBusy !== null || !updateInfo.can_self_update}
                      onClick={() => void handleApplyUpdate()}
                    >
                      {updateBusy === "applying"
                        ? "Updating & Restarting..."
                        : `Update to ${formatVersionTag(updateInfo.latest_version)} & Restart`}
                    </button>
                  )}

                  <button
                    type="button"
                    className="btn-pill btn-pill-ghost"
                    disabled={updateBusy !== null}
                    onClick={() => void handleRestartDaemon()}
                  >
                    {updateBusy === "restarting" ? "Restarting..." : "Restart Daemon"}
                  </button>
                </div>
              </section>

              <div className="sp-header">
                <h2 className="sp-title">Daemon Connection</h2>
                <p className="sp-subtitle">
                  Point Helmroom to your local daemon or a remote devbox over HTTPS.
                </p>
              </div>

              <form className="sp-card sp-form" onSubmit={(e) => void handleSaveDaemon(e)}>
                <div className="seg-control">
                  <button
                    type="button"
                    className={`seg-btn ${kind === "local" ? "seg-btn-active" : ""}`}
                    onClick={() => {
                      setKind("local");
                      if (!url || !url.includes("127.0.0.1")) {
                        setUrl(DEFAULT_LOCAL_DAEMON_URL);
                      }
                    }}
                  >
                    Local daemon
                  </button>
                  <button
                    type="button"
                    className={`seg-btn ${kind === "remote" ? "seg-btn-active" : ""}`}
                    onClick={() => {
                      setKind("remote");
                      if (url === DEFAULT_LOCAL_DAEMON_URL) {
                        setUrl("https://");
                      }
                    }}
                  >
                    Remote daemon (HTTPS)
                  </button>
                </div>

                <div className="m-field">
                  <label htmlFor="sp-daemon-url" className="m-label">
                    Daemon URL
                  </label>
                  <input
                    id="sp-daemon-url"
                    className="m-input mono"
                    value={url}
                    onChange={(e) => setUrl(e.target.value)}
                    placeholder={
                      kind === "local"
                        ? DEFAULT_LOCAL_DAEMON_URL
                        : "https://devbox.internal:7710"
                    }
                  />
                </div>

                {kind === "remote" && (
                  <div className="m-field">
                    <label htmlFor="sp-daemon-token" className="m-label">
                      Bearer token (session memory only)
                    </label>
                    <input
                      id="sp-daemon-token"
                      type="password"
                      className="m-input mono"
                      value={bearerToken}
                      onChange={(e) => setBearerToken(e.target.value)}
                      placeholder="hlm_tok_..."
                    />
                  </div>
                )}

                {connErr && <div className="m-banner m-banner-err">{connErr}</div>}
                {connStatus && <div className="m-banner m-banner-ok">{connStatus}</div>}

                <div className="modal-actions">
                  <button
                    type="button"
                    className="btn-pill btn-pill-ghost"
                    onClick={() => void handleDoctor()}
                  >
                    Test Connection
                  </button>
                  <button type="submit" className="btn-pill btn-pill-accent">
                    Save Target
                  </button>
                </div>
              </form>
            </div>
          )}
        </div>
      </main>

      <Modal
        open={connectModalProvider !== null}
        title={
          connectModalProvider
            ? `Connect ${providerLabel(connectModalProvider)}`
            : "Connect account"
        }
        subtitle={
          connectModalProvider === "openrouter"
            ? "Use your own OpenRouter account to route across models."
            : "Use your own subscription for this provider's models."
        }
        onClose={() => setConnectModalProvider(null)}
      >
        {connectModalProvider && (
          <InlineConnectDrawer
            provider={connectModalProvider}
            existingCount={
              planUsage.find((p) => p.plan === connectModalProvider)?.account_count ?? 0
            }
            providerMode={providerMode}
            client={client}
            inModal
            onCancel={() => setConnectModalProvider(null)}
            onConnected={async () => {
              setConnectModalProvider(null);
              await onAccountsChanged();
            }}
          />
        )}
      </Modal>

      <Modal
        open={confirmDeleteProject !== null}
        title={
          confirmDeleteProject
            ? `Remove project "${confirmDeleteProject.name}"?`
            : "Remove project?"
        }
        onClose={() => {
          if (!deletingProject) {
            setConfirmDeleteProject(null);
          }
        }}
      >
        <div className="confirm-modal-body">
          <p className="confirm-copy">
            Are you sure you want to remove{" "}
            <strong>{confirmDeleteProject?.name}</strong>? Any Captains inside it will stay intact
            and become ungrouped.
          </p>
          {deleteProjectErr && <div className="m-banner m-banner-err">{deleteProjectErr}</div>}
          <div className="modal-actions">
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              disabled={deletingProject}
              onClick={() => setConfirmDeleteProject(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="btn-pill btn-pill-danger"
              disabled={deletingProject}
              onClick={() => void handleConfirmDeleteProject()}
            >
              {deletingProject ? "Removing..." : "Yes, remove project"}
            </button>
          </div>
        </div>
      </Modal>

      <Modal
        open={confirmDeleteAccount !== null}
        title="Remove account?"
        subtitle="Disconnects this seat from Helmroom. You can connect it again later."
        onClose={() => {
          if (!deletingAccount) {
            setConfirmDeleteAccount(null);
          }
        }}
      >
        <p className="kill-modal-copy">
          Remove{" "}
          <strong>
            {confirmDeleteAccount
              ? `${providerLabel(confirmDeleteAccount.provider)} ${confirmDeleteAccount.label}`
              : ""}
          </strong>
          ? Captains and crewmates stop using it, and any sign-in saved for it in Helmroom is deleted.
        </p>
        {deleteAccountErr && <div className="m-banner m-banner-err">{deleteAccountErr}</div>}
        <div className="kill-modal-actions">
          <button
            type="button"
            className="btn-pill btn-pill-ghost"
            disabled={deletingAccount}
            onClick={() => setConfirmDeleteAccount(null)}
          >
            Cancel
          </button>
          <button
            type="button"
            className="btn-pill btn-pill-danger"
            data-action="confirm-remove-account"
            disabled={deletingAccount}
            onClick={() => void handleConfirmDeleteAccount()}
          >
            {deletingAccount ? "Removing..." : "Remove account"}
          </button>
        </div>
      </Modal>
    </div>
  );
}
