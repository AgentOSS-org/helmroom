import type {
  CreateSandboxProfileRequest,
  Mission,
  MissionSandboxPolicy,
  Project,
  ProviderPlan,
  SandboxCapabilities,
  SandboxDetectResponse,
  SandboxExposedPortResponse,
  SandboxInstance,
  SandboxKind,
  SandboxKindInfo,
  SandboxProfile,
  SandboxRunNote,
  SandboxState,
  SandboxTopology,
  UpdateSandboxProfileRequest,
  Worker,
} from "../api/types";

export const SANDBOX_NAME_MAX_CHARS = 80;
export const SANDBOX_SECRET_MAX_BYTES = 8 * 1024;
export const SANDBOX_EXTRA_CONFIG_MAX_BYTES = 16 * 1024;
export const SANDBOX_CUSTOM_CLI_PREFIX = "helmroom-sandbox-";

const SANDBOX_URL_MAX_CHARS = 512;
const SANDBOX_PREVIEW_URL_MAX_CHARS = 2048;
const SANDBOX_IMAGE_MAX_CHARS = 256;
const SANDBOX_ENV_VAR_MAX_CHARS = 64;
const SANDBOX_GUEST_PATH_MAX_BYTES = 4096;

export const SANDBOX_KINDS: readonly SandboxKind[] = [
  "local",
  "rackbay",
  "boxd",
  "boat",
  "e2b",
  "daytona",
  "fly_sprites",
  "custom_cli",
];

export function isSandboxKind(raw: string): raw is SandboxKind {
  return (SANDBOX_KINDS as readonly string[]).includes(raw);
}

/** The name people know each provider by, as on its card. It is the one name the console uses for it. */
export const SANDBOX_PROVIDER_TITLES: Record<SandboxKind, string> = {
  local: "This machine",
  rackbay: "Rackbay",
  boxd: "boxd.sh",
  boat: "boat.dev",
  e2b: "E2B",
  daytona: "Daytona",
  fly_sprites: "Fly Sprites",
  custom_cli: "Custom CLI driver",
};

/** The name people know a provider by, such as `boat.dev`. A kind this console does not know is shown as it came. */
export function sandboxProviderTitle(kind: string): string {
  return isSandboxKind(kind) ? SANDBOX_PROVIDER_TITLES[kind] : kind;
}

// why: profiles made before these names changed still carry the old automatic name, and they are no more "custom" than the new ones
const EARLIER_AUTO_NAMES: Partial<Record<SandboxKind, readonly string[]>> = {
  local: ["local host"],
  custom_cli: ["custom cli"],
};

/** Whether a profile is still called after its provider, as an automatic name is: "boat.dev", "boat.dev 2". */
export function sandboxProfileNamedAfterProvider(
  profile: Pick<SandboxProfile, "name" | "kind">,
): boolean {
  const name = profile.name.trim().toLowerCase();
  if (name.startsWith(sandboxProviderTitle(profile.kind).toLowerCase())) {
    return true;
  }
  const earlier = isSandboxKind(profile.kind) ? (EARLIER_AUTO_NAMES[profile.kind] ?? []) : [];
  return earlier.some((auto) => name.startsWith(auto));
}

/**
 * A profile in a few words, without saying its provider twice.
 *
 * A profile that kept its automatic name is that name (`boat.dev`, `boat.dev 2`); one a person named leads with the
 * provider (`boat.dev · Staging`), so the provider is what survives when the text is cut short.
 */
export function sandboxProfileLabel(profile: Pick<SandboxProfile, "name" | "kind">): string {
  return sandboxProfileNamedAfterProvider(profile)
    ? profile.name
    : `${sandboxProviderTitle(profile.kind)} · ${profile.name}`;
}

// why: providers call a resting VM paused, hibernated or stopped; the console treats all three alike (Resume wakes it), so it uses one word for them
const SANDBOX_STATE_LABELS: Record<SandboxState, string> = {
  starting: "Starting",
  running: "Running",
  paused: "Paused",
  hibernated: "Paused",
  stopped: "Paused",
  destroying: "Destroying",
  destroyed: "Destroyed",
  failed: "Failed",
};

export function sandboxStateLabel(state: string): string {
  return Object.hasOwn(SANDBOX_STATE_LABELS, state)
    ? SANDBOX_STATE_LABELS[state as SandboxState]
    : state;
}

export type SandboxTone = "ok" | "busy" | "idle" | "warn" | "danger" | "muted";

export function sandboxStateTone(state: string): SandboxTone {
  switch (state) {
    case "running":
      return "ok";
    case "starting":
      return "busy";
    case "paused":
    case "hibernated":
    case "stopped":
      return "idle";
    case "destroying":
      return "warn";
    case "failed":
      return "danger";
    default:
      return "muted";
  }
}

export function sandboxTopologyLabel(topology: SandboxTopology): string {
  return topology === "isolated_per_agent" ? "Isolated per agent" : "Shared Captain VM";
}

export const NO_SANDBOX_CAPABILITIES: SandboxCapabilities = {
  pause_resume: false,
  fork: false,
  snapshot: false,
  snapshot_restore: false,
  expose_port: false,
  host_bound_secrets: false,
  desktop_stream: false,
};

// why: mirrors the daemon's fixed matrix, so the buttons stay right when neither the profile nor the kinds list has loaded
const SANDBOX_KIND_CAPABILITIES: Record<SandboxKind, SandboxCapabilities> = {
  local: NO_SANDBOX_CAPABILITIES,
  custom_cli: NO_SANDBOX_CAPABILITIES,
  rackbay: {
    pause_resume: true,
    fork: true,
    snapshot: true,
    snapshot_restore: true,
    expose_port: true,
    host_bound_secrets: false,
    desktop_stream: false,
  },
  boxd: {
    pause_resume: true,
    fork: true,
    snapshot: true,
    snapshot_restore: true,
    expose_port: true,
    host_bound_secrets: true,
    desktop_stream: true,
  },
  boat: {
    pause_resume: true,
    fork: true,
    snapshot: false,
    snapshot_restore: false,
    expose_port: true,
    host_bound_secrets: false,
    desktop_stream: true,
  },
  e2b: {
    pause_resume: true,
    fork: true,
    snapshot: true,
    snapshot_restore: false,
    expose_port: true,
    host_bound_secrets: false,
    desktop_stream: false,
  },
  daytona: {
    pause_resume: true,
    fork: true,
    snapshot: true,
    snapshot_restore: false,
    expose_port: true,
    host_bound_secrets: false,
    desktop_stream: false,
  },
  fly_sprites: {
    pause_resume: false,
    fork: false,
    snapshot: true,
    snapshot_restore: true,
    expose_port: true,
    host_bound_secrets: false,
    desktop_stream: false,
  },
};

/** What a kind can do by default: the daemon's own answer when it is loaded, else the built-in matrix. */
export function sandboxCapabilitiesForKind(
  kind: string,
  kinds: readonly SandboxKindInfo[] = [],
): SandboxCapabilities {
  const info = kinds.find((k) => k.kind === kind);
  if (info?.capabilities) {
    return info.capabilities;
  }
  return isSandboxKind(kind) ? SANDBOX_KIND_CAPABILITIES[kind] : NO_SANDBOX_CAPABILITIES;
}

/** What a VM can do: its profile's capabilities (for custom_cli, what the last probe reported), else its kind's defaults. */
export function sandboxCapabilitiesForInstance(
  instance: Pick<SandboxInstance, "profile_id" | "provider_kind">,
  profiles: readonly SandboxProfile[],
  kinds: readonly SandboxKindInfo[] = [],
): SandboxCapabilities {
  const profile = profiles.find((p) => p.id === instance.profile_id);
  return profile?.capabilities ?? sandboxCapabilitiesForKind(instance.provider_kind, kinds);
}

export type SandboxAction =
  | "pause"
  | "resume"
  | "fork"
  | "snapshot"
  | "restore"
  | "expose_port"
  | "destroy";

export const SANDBOX_ACTIONS: readonly SandboxAction[] = [
  "pause",
  "resume",
  "fork",
  "snapshot",
  "restore",
  "expose_port",
  "destroy",
];

const SANDBOX_ACTION_LABELS: Record<SandboxAction, string> = {
  pause: "Pause",
  resume: "Resume",
  fork: "Fork",
  snapshot: "Snapshot",
  restore: "Restore",
  expose_port: "Expose port",
  destroy: "Destroy",
};

export function sandboxActionLabel(action: SandboxAction): string {
  return SANDBOX_ACTION_LABELS[action];
}

/** Whether the backend can do this at all. A backend that can only restore can also save a snapshot. */
export function sandboxActionSupported(action: SandboxAction, caps: SandboxCapabilities): boolean {
  switch (action) {
    case "pause":
    case "resume":
      return caps.pause_resume;
    case "fork":
      return caps.fork;
    case "snapshot":
      return caps.snapshot || caps.snapshot_restore;
    case "restore":
      return caps.snapshot_restore;
    case "expose_port":
      return caps.expose_port;
    case "destroy":
      return true;
  }
}

export interface SandboxActionGate {
  /** False hides the button: the backend cannot do this. */
  readonly supported: boolean;
  /** False greys the button out: the VM is in the wrong state right now. */
  readonly enabled: boolean;
  /** Why the action is not available; empty when it is. */
  readonly reason: string;
}

/** True for a VM that is paused, hibernated or stopped: it serves nothing until it is resumed. */
export function isRestingSandboxState(state: string): boolean {
  return state === "paused" || state === "hibernated" || state === "stopped";
}

function isRestingState(state: string): boolean {
  return isRestingSandboxState(state);
}

export function gateSandboxAction(
  action: SandboxAction,
  instance: Pick<SandboxInstance, "state">,
  caps: SandboxCapabilities,
): SandboxActionGate {
  if (!sandboxActionSupported(action, caps)) {
    return {
      supported: false,
      enabled: false,
      reason: `This backend cannot ${SANDBOX_ACTION_LABELS[action].toLowerCase()}.`,
    };
  }
  const state = instance.state;
  const blocked = (reason: string): SandboxActionGate => ({
    supported: true,
    enabled: false,
    reason,
  });
  if (action === "destroy") {
    // why: a destroy the provider refused, or one a restart cut short, must stay retryable
    return state === "destroyed"
      ? blocked("This VM is already destroyed.")
      : { supported: true, enabled: true, reason: "" };
  }
  if (state === "destroying" || state === "destroyed") {
    return blocked("This VM is being destroyed.");
  }
  if (state === "failed") {
    return blocked("This VM failed. Destroy it to start over.");
  }
  if (state === "starting") {
    return blocked("This VM is still starting.");
  }
  if (action === "pause" && state !== "running") {
    return blocked("Only a running VM can be paused.");
  }
  if (action === "resume" && !isRestingState(state)) {
    return blocked("This VM is already running.");
  }
  if (action === "expose_port" && state !== "running") {
    return blocked("Only a running VM can serve a port.");
  }
  return { supported: true, enabled: true, reason: "" };
}

/** The actions to show for a VM, in display order. Pause and Resume share one slot. */
export function visibleSandboxActions(
  instance: Pick<SandboxInstance, "state">,
  caps: SandboxCapabilities,
): readonly SandboxAction[] {
  return SANDBOX_ACTIONS.filter((action) => {
    if (!sandboxActionSupported(action, caps)) {
      return false;
    }
    if (action === "pause") {
      return !isRestingState(instance.state);
    }
    if (action === "resume") {
      return isRestingState(instance.state);
    }
    return true;
  });
}

/** E2B and Daytona save snapshots that can only start new VMs. */
export function sandboxSnapshotNote(caps: SandboxCapabilities): string | null {
  if ((caps.snapshot || caps.snapshot_restore) && !caps.snapshot_restore) {
    return "This backend cannot restore a snapshot into a running VM. Set the snapshot id as a profile's image to start new VMs from it.";
  }
  return null;
}

/**
 * Why a VM offers no controls beyond Destroy, when that needs explaining; null otherwise.
 *
 * A custom driver has no abilities until a probe reported them, and a change to its profile clears them again.
 */
export function sandboxControlsNote(kind: string, caps: SandboxCapabilities): string | null {
  if (kind !== "custom_cli") {
    return null;
  }
  const any =
    caps.pause_resume || caps.fork || caps.snapshot || caps.snapshot_restore || caps.expose_port;
  return any
    ? null
    : "This driver has not reported what it can do. Test its profile's connection in Settings → Sandboxes to turn its controls on.";
}

/** The only port a backend can expose, when it has just one. */
export function sandboxFixedExposePort(kind: string): number | null {
  return kind === "fly_sprites" ? 8080 : null;
}

export function sandboxExposePortNote(kind: string): string | null {
  if (kind === "fly_sprites") {
    return "Fly Sprites can only expose port 8080.";
  }
  if (kind === "e2b" || kind === "boxd") {
    return `${sandboxProviderTitle(kind)} serves an exposed port to anyone who has its address.`;
  }
  return null;
}

/** Whether every exposed address of this backend is public, whatever was asked for. */
export function sandboxExposeAlwaysPublic(kind: string): boolean {
  return kind === "e2b" || kind === "boxd";
}

export type SandboxProfileSource = "worker" | "mission" | "project" | "host";

export interface EffectiveSandboxProfile {
  /** null on the host, and when the assigned profile is not in the list. */
  readonly profile: SandboxProfile | null;
  /** The level the assignment comes from. */
  readonly source: SandboxProfileSource;
  /** The assigned id when no such profile is known to this console. */
  readonly missingProfileId?: string;
}

function assignedProfileId(
  holder: { readonly sandbox_profile_id?: string | null } | null | undefined,
): string | null {
  const raw = holder?.sandbox_profile_id;
  return typeof raw === "string" && raw.trim().length > 0 ? raw : null;
}

/**
 * The profile an agent runs in: the crewmate's own, then its Captain's, then its project's, then none (the host).
 *
 * A disabled profile is not skipped in favour of the next level, and a `local` profile is returned as it is.
 */
export function resolveEffectiveSandboxProfile(
  worker: Pick<Worker, "sandbox_profile_id"> | null | undefined,
  mission: Pick<Mission, "sandbox_profile_id" | "sandbox_policy"> | null | undefined,
  project: Pick<Project, "sandbox_profile_id"> | null | undefined,
  profiles: readonly SandboxProfile[],
): EffectiveSandboxProfile {
  const policy = mission?.sandbox_policy;
  if (policy && !assignedProfileId(worker)) {
    if (policy.mode === "off" || (policy.mode === "on" &&
        (worker ? policy.scope === "captain_only" : policy.scope === "crew_only"))) {
      return { profile: null, source: "host" };
    }
    if (policy.mode === "on") {
      const id = policy.profile_ids.find((id) => profiles.some((p) => p.id === id && p.enabled)) ?? policy.profile_ids[0];
      const profile = profiles.find((p) => p.id === id);
      return profile
        ? { profile, source: "mission" }
        : { profile: null, source: "mission", missingProfileId: id ?? "unknown" };
    }
  }
  const levels: readonly (readonly [SandboxProfileSource, string | null])[] = [
    ["worker", assignedProfileId(worker)],
    ["mission", assignedProfileId(mission)],
    ["project", assignedProfileId(project)],
  ];
  for (const [source, id] of levels) {
    if (id === null) {
      continue;
    }
    const profile = profiles.find((p) => p.id === id) ?? null;
    return profile ? { profile, source } : { profile: null, source, missingProfileId: id };
  }
  return { profile: null, source: "host" };
}

export type SandboxPlacement = "host" | "local_opt_out" | "microvm" | "disabled" | "missing";

export interface SandboxPlacementInfo {
  readonly placement: SandboxPlacement;
  /** The agent's commands run on the Helmroom host. */
  readonly runsOnHost: boolean;
  /** False when the agent's next turn will be refused. */
  readonly canRun: boolean;
  /** Something a person should know before the next turn; null when all is well. */
  readonly warning: string | null;
}

export function disabledSandboxProfileWarning(profileName: string): string {
  return `Sandbox profile "${profileName}" is disabled, so this agent cannot run. It is never moved to this machine on its own.`;
}

export function describeSandboxPlacement(effective: EffectiveSandboxProfile): SandboxPlacementInfo {
  if (effective.missingProfileId !== undefined) {
    return {
      placement: "missing",
      runsOnHost: false,
      canRun: false,
      warning: `Sandbox profile ${effective.missingProfileId} is assigned but is not in the list. Reload, or pick another profile.`,
    };
  }
  const profile = effective.profile;
  if (!profile) {
    return { placement: "host", runsOnHost: true, canRun: true, warning: null };
  }
  // why: the daemon checks for a local profile before it checks the switch, so a local one runs on the host either way
  if (profile.kind === "local") {
    return { placement: "local_opt_out", runsOnHost: true, canRun: true, warning: null };
  }
  if (!profile.enabled) {
    return {
      placement: "disabled",
      runsOnHost: false,
      canRun: false,
      warning: disabledSandboxProfileWarning(profile.name),
    };
  }
  return { placement: "microvm", runsOnHost: false, canRun: true, warning: null };
}

export function sandboxSourceLabel(source: SandboxProfileSource): string {
  switch (source) {
    case "worker":
      return "Set on this crewmate";
    case "mission":
      return "Set on the Captain";
    case "project":
      return "Project default";
    case "host":
      return "No profile set";
  }
}

/** VMs that still exist, oldest first, as the daemon lists them. */
export function liveSandboxInstances(
  instances: readonly SandboxInstance[],
  missionId?: string | null,
): readonly SandboxInstance[] {
  const anyMission = missionId === null || missionId === undefined;
  return instances.filter(
    (i) => i.state !== "destroyed" && (anyMission || i.mission_id === missionId),
  );
}

/**
 * The VM an agent's turns run in, if it has been started.
 *
 * Under `shared_captain` every agent of the crew uses the Captain's VM; a manual copy never serves an agent.
 */
export function findAgentSandboxInstance(
  instances: readonly SandboxInstance[],
  profile: Pick<SandboxProfile, "id" | "topology">,
  missionId: string,
  workerId: string | null,
): SandboxInstance | null {
  const owner = profile.topology === "isolated_per_agent" ? workerId : null;
  return (
    instances.find(
      (i) =>
        !i.detached &&
        i.state !== "destroyed" &&
        i.profile_id === profile.id &&
        i.mission_id === missionId &&
        (i.worker_id ?? null) === owner,
    ) ?? null
  );
}

/** The kinds whose provider answers nothing without a credential. */
const SECRET_REQUIRED_KINDS: readonly SandboxKind[] = [
  "rackbay",
  "boat",
  "e2b",
  "daytona",
  "fly_sprites",
];

/** True when a kind's provider refuses every call without a credential. */
export function sandboxKindNeedsSecret(kind: string): boolean {
  return (SECRET_REQUIRED_KINDS as readonly string[]).includes(kind);
}

/** What a provider calls its credential. */
export function sandboxCredentialNoun(kind: string): string {
  return kind === "boat" || kind === "e2b" || kind === "daytona" ? "API key" : "token";
}

/** Why a provider call failed, read from the daemon's two-line message. */
export type SandboxFailureKind = "credential" | "outage" | "unreachable" | "timed_out" | "other";

/**
 * Splits what the daemon says about a provider into the sentence for a person and the technical line under it.
 *
 * The daemon writes two lines: a plain lead, then `<what> failed: HTTP <code> ...`. A daemon from before that
 * wrote one line with the provider's raw answer at its end; the answer is then cut off the lead and kept as the
 * detail, so no JSON or markup is ever shown as the headline.
 */
export function splitSandboxProviderMessage(raw: string | null | undefined): {
  readonly lead: string;
  readonly detail: string;
} {
  const text = (raw ?? "").trim();
  const at = text.indexOf("\n");
  if (at !== -1) {
    return { lead: text.slice(0, at).trim(), detail: text.slice(at + 1).trim() };
  }
  const wire = /^(.*?\bHTTP \d{3}\b[^:{<[]*):\s*[{<[]/s.exec(text);
  if (wire?.[1]) {
    return { lead: `${wire[1].trim()}.`, detail: text };
  }
  return { lead: text, detail: "" };
}

/** Tells a refused credential from a provider that is down, one that cannot be reached, and one that is slow. */
export function sandboxFailureKind(raw: string | null | undefined): SandboxFailureKind {
  const { lead, detail } = splitSandboxProviderMessage(raw);
  const status = /\bHTTP (\d{3})\b/.exec(detail.length > 0 ? detail : lead)?.[1];
  if (status === "401" || status === "403") {
    return "credential";
  }
  if (status !== undefined && status.startsWith("5")) {
    return "outage";
  }
  if (/ rejected this (API key|token|credential)\.$/.test(lead) || / denied access for /.test(lead)) {
    return "credential";
  }
  if (lead.startsWith("Could not reach ")) {
    return "unreachable";
  }
  if (lead.endsWith(" did not respond in time.")) {
    return "timed_out";
  }
  return "other";
}

/** How far a profile is from starting a VM, judged by what is stored and what the last test said. */
export type SandboxProfileReadiness =
  | "ready"
  | "untested"
  | "needs_key"
  | "key_rejected"
  | "unavailable"
  | "unreachable"
  | "check_failed";

/**
 * Whether a profile is known to work.
 *
 * `needs_key` is the case that cannot work: no credential is stored, and the daemon was seen to have none in the
 * variable the profile reads. While the host was not looked at, the same profile is only `untested`.
 */
export function sandboxProfileReadiness(
  profile: Pick<
    SandboxProfile,
    "kind" | "has_secret" | "auth_env_var" | "last_probe_ok" | "last_probe_detail" | "last_probed_at"
  >,
  detect: SandboxDetectResponse | null | undefined = null,
): SandboxProfileReadiness {
  if (profile.last_probe_ok === true && profile.last_probed_at !== null) {
    return "ready";
  }
  if (profile.last_probe_ok === false && profile.last_probed_at !== null) {
    switch (sandboxFailureKind(profile.last_probe_detail)) {
      case "credential":
        return "key_rejected";
      case "outage":
        return "unavailable";
      case "unreachable":
      case "timed_out":
        return "unreachable";
      case "other":
        return "check_failed";
    }
  }
  if (!profile.has_secret && sandboxKindNeedsSecret(profile.kind)) {
    const detection = detect?.providers.find((p) => p.kind === profile.kind) ?? null;
    const ownVariable = profile.auth_env_var.trim();
    // why: the host reports only each kind's usual variable, so one of the person's own choosing is taken on trust
    const readsUsualVariable = ownVariable.length === 0 || ownVariable === detection?.auth_env_var;
    if (detection !== null && readsUsualVariable && !detection.auth_env_present) {
      return "needs_key";
    }
  }
  return "untested";
}

function capitalized(text: string): string {
  return text.length > 0 ? `${text[0]?.toUpperCase() ?? ""}${text.slice(1)}` : text;
}

/** A profile's readiness in the few words a pill or a badge has room for. */
export function sandboxProfileReadinessText(
  readiness: SandboxProfileReadiness,
  kind: string,
): { readonly label: string; readonly tone: SandboxTone } {
  const noun = sandboxCredentialNoun(kind) === "API key" ? "key" : "token";
  switch (readiness) {
    case "ready":
      return { label: "Ready (next turn)", tone: "muted" };
    case "untested":
      return { label: "Untested", tone: "warn" };
    case "needs_key":
      return { label: `Needs ${noun}`, tone: "danger" };
    case "key_rejected":
      return { label: `${capitalized(noun)} rejected`, tone: "danger" };
    case "unavailable":
      return { label: "Unavailable", tone: "warn" };
    case "unreachable":
      return { label: "Unreachable", tone: "warn" };
    case "check_failed":
      return { label: "Check failed", tone: "warn" };
  }
}

/** The same readiness as one sentence, for a tooltip or the line under a status. */
export function sandboxProfileReadinessNote(
  readiness: SandboxProfileReadiness,
  profile: Pick<SandboxProfile, "kind" | "name" | "auth_env_var">,
): string {
  const provider = sandboxProviderTitle(profile.kind);
  const noun = sandboxCredentialNoun(profile.kind);
  switch (readiness) {
    case "ready":
      return `${provider} accepted the ${noun}. A VM starts on the next turn.`;
    case "untested":
      return `This profile was saved without a test, so nobody knows yet whether ${provider} accepts it. A VM is tried on the next turn; test the connection in Settings → Sandboxes to find out first.`;
    case "needs_key":
      return `No ${noun} is stored for this profile, and the daemon has none in its environment. Add one in Settings → Sandboxes before the next turn.`;
    case "key_rejected":
      return `${provider} rejected the ${noun} the last time it was tested. Replace it in Settings → Sandboxes before the next turn.`;
    case "unavailable":
      return `${provider} was having trouble the last time it was tested. A VM is tried again on the next turn.`;
    case "unreachable":
      return `${provider} could not be reached the last time it was tested. Check the profile's address in Settings → Sandboxes.`;
    case "check_failed":
      return `The last test of this profile failed. Open Settings → Sandboxes to see why.`;
  }
}

export interface RoomSandboxStatus {
  /** False when there is nothing worth a pill: no profiles, no VMs, and the agent runs on the host. */
  readonly visible: boolean;
  readonly label: string;
  readonly tone: SandboxTone;
  readonly title: string;
  /** Where the agent runs; a live turn can only change what is said about a MicroVM. */
  readonly placement?: SandboxPlacement;
  /** The provider's name as the label begins with, such as `boat.dev`. */
  readonly provider?: string;
  /** The profile the agent runs in; only for a MicroVM. */
  readonly profileId?: string;
  /** True when the VM cannot reach Helmroom: its agents work alone. */
  readonly solo?: boolean;
}

/** Something about a room's sandbox to read before the first message is sent. */
export interface SandboxRoomNote {
  readonly key: "solo" | "account";
  readonly tone: SandboxTone;
  /** A few words for the room's header. */
  readonly label: string;
  /** The whole of it. Backticks mark a command. */
  readonly text: string;
}

const HIDDEN_ROOM_SANDBOX_STATUS: RoomSandboxStatus = {
  visible: false,
  label: "",
  tone: "muted",
  title: "",
};

/** What every surface says about a profile whose VMs cannot call Helmroom back. */
export const SANDBOX_SOLO_MODE_TEXT =
  "Solo mode — agents in this VM can work and reply, but cannot spawn crewmates or message others until a Callback URL is set.";

/** True for a MicroVM profile with no address to call Helmroom back on: its agents cannot use the `helmroom` CLI. */
export function isSoloSandboxProfile(
  profile: Pick<SandboxProfile, "kind" | "callback_url"> | null | undefined,
): boolean {
  return Boolean(profile) && profile?.kind !== "local" && (profile?.callback_url ?? "").trim() === "";
}

/** The input of the profile dialog that holds the address a VM calls Helmroom back on. */
export const SANDBOX_CALLBACK_INPUT_ID = "sbx-callback";

/** A request to open Settings → Sandboxes on one profile's edit dialog, with one of its inputs focused. */
export interface SandboxSettingsRequest {
  readonly profileId: string;
  /** The `id` of the input to land on, e.g. `SANDBOX_CALLBACK_INPUT_ID`; the dialog opens whatever hides it. */
  readonly focusInputId?: string | undefined;
}

/** The one-line sandbox status of a Captain's or crewmate's room, before a live turn has its say. */
export function describeRoomSandbox(args: {
  readonly mission: Pick<Mission, "id" | "sandbox_profile_id" | "sandbox_policy"> | null;
  readonly worker: Pick<Worker, "id" | "sandbox_profile_id"> | null;
  readonly project: Pick<Project, "sandbox_profile_id"> | null;
  readonly profiles: readonly SandboxProfile[];
  readonly instances: readonly SandboxInstance[];
  /** What the host has for each provider; without it a profile with no key is only `Untested`. */
  readonly detect?: SandboxDetectResponse | null;
}): RoomSandboxStatus {
  const { mission, worker, project, profiles, instances } = args;
  if (!mission) {
    return HIDDEN_ROOM_SANDBOX_STATUS;
  }
  const effective = resolveEffectiveSandboxProfile(worker, mission, project, profiles);
  const info = describeSandboxPlacement(effective);
  const policy = mission.sandbox_policy;
  if (!worker && policy?.mode === "on" && (policy.scope !== "captain_and_crew" || policy.profile_ids.length > 1)) {
    const labels = policy.profile_ids.map((id) => profiles.find((p) => p.id === id)?.name ?? id);
    const prefix = policy.scope === "crew_only" ? "Crew: " : policy.scope === "captain_only" ? "Captain: " : "";
    const usable = profiles.some((p) => policy.profile_ids.includes(p.id) && p.enabled);
    return {
      visible: true,
      label: prefix + (labels.length > 2 ? `${labels[0]} +${labels.length - 1}` : labels.join(" + ")),
      title: prefix + labels.join(", ") + (usable ? "" : " · No enabled profiles"),
      tone: usable ? "muted" : "danger",
      placement: info.placement,
      ...(effective.profile
        ? {
            provider: sandboxProviderTitle(effective.profile.kind),
            profileId: effective.profile.id,
            solo: isSoloSandboxProfile(effective.profile),
          }
        : {}),
    };
  }
  const crewVms = liveSandboxInstances(instances, mission.id);
  const vmCount = `${crewVms.length} ${crewVms.length === 1 ? "VM" : "VMs"}`;

  if (info.placement === "missing") {
    return {
      visible: true,
      label: "Sandbox · Unknown profile",
      tone: "warn",
      title: info.warning ?? "",
      placement: "missing",
    };
  }
  const profile = effective.profile;
  if (!profile || info.placement === "host") {
    if (crewVms.length > 0) {
      return {
        visible: true,
        label: `This machine · ${vmCount}`,
        tone: "muted",
        title: `This agent runs on this machine. This Captain still has ${vmCount}.`,
        placement: "host",
      };
    }
    return profiles.length > 0
      ? {
          visible: true,
          label: "This machine",
          tone: "muted",
          title: "This agent runs on this machine. Click to put it in a MicroVM sandbox.",
          placement: "host",
        }
      : HIDDEN_ROOM_SANDBOX_STATUS;
  }
  if (info.placement === "local_opt_out") {
    return {
      visible: true,
      // why: a profile for this machine is a choice to stay here whatever is set above, and "always" says that apart from an agent that merely has no profile
      label: crewVms.length > 0 ? `This machine (always) · ${vmCount}` : "This machine (always)",
      tone: "muted",
      title: `Profile "${profile.name}" keeps this agent on this machine, whatever is set above it.`,
      placement: "local_opt_out",
    };
  }
  const provider = sandboxProviderTitle(profile.kind);
  const base = {
    visible: true,
    provider,
    profileId: profile.id,
    solo: isSoloSandboxProfile(profile),
  } as const;
  if (info.placement === "disabled") {
    return {
      ...base,
      label: `${provider} · Disabled`,
      tone: "danger",
      title: info.warning ?? "",
      placement: "disabled",
    };
  }
  const vm = findAgentSandboxInstance(instances, profile, mission.id, worker?.id ?? null);
  if (!vm) {
    const readiness = sandboxProfileReadiness(profile, args.detect);
    const text = sandboxProfileReadinessText(readiness, profile.kind);
    return {
      ...base,
      label: `${provider} · ${text.label}`,
      tone: text.tone,
      title: sandboxProfileReadinessNote(readiness, profile),
      placement: "microvm",
    };
  }
  const state = sandboxStateLabel(vm.state);
  return {
    ...base,
    label: `${provider} · ${state}`,
    tone: sandboxStateTone(vm.state),
    title:
      vm.state === "failed" && vm.last_error
        ? `${provider} VM ${vm.provider_vm_name || vm.provider_vm_id} failed: ${vm.last_error}`
        : `${provider} VM ${vm.provider_vm_name || vm.provider_vm_id} is ${state.toLowerCase()} (profile "${profile.name}").`,
    placement: "microvm",
  };
}

/** What a turn in progress, or the last one that could not start its VM, says about the sandbox. */
export interface SandboxRunView {
  readonly label: string;
  readonly tone: SandboxTone;
  /** One sentence for a tooltip or a status line. */
  readonly note: string;
  readonly failed: boolean;
}

/** Reads the daemon's note on the MicroVM side of a turn; null when it has none, or names a stage this console does not know. */
export function describeSandboxRun(
  note: SandboxRunNote | null | undefined,
  provider: string,
): SandboxRunView | null {
  if (!note) {
    return null;
  }
  switch (note.stage) {
    case "starting_vm":
      if (note.detail) return { label: "Waiting for a VM slot", tone: "busy", note: note.detail, failed: false };
      return {
        label: "Starting",
        tone: "busy",
        note: `Starting a VM in ${provider}…`,
        failed: false,
      };
    case "copying":
      return {
        label: "Starting",
        tone: "busy",
        note: `The VM is up. Copying the workspace into it…`,
        failed: false,
      };
    case "running":
      return {
        label: "Running",
        tone: "ok",
        note: `This turn is running in a ${provider} VM.`,
        failed: false,
      };
    case "failed": {
      const said = (note.detail ?? "").trim();
      // why: the daemon leads its words with its own name for the provider, which the label already carries
      const reason = said.replace(/^[^:]{1,40}:\s*/, "");
      return {
        label: "VM start failed",
        tone: "danger",
        note:
          reason.length > 0
            ? `The last turn could not start a VM (${reason}). Nothing ran on this machine instead. Send the message again to retry.`
            : "The last turn could not start a VM. Nothing ran on this machine instead. Send the message again to retry.",
        failed: true,
      };
    }
    default:
      return null;
  }
}

/**
 * The room's sandbox status with a live turn taken into account.
 *
 * The list of VMs is read on a slower beat than a turn moves, so while a turn starts a VM, runs in it, or has
 * just failed to start one, the turn's own word wins over what the list last said.
 */
export function applySandboxRunNote(
  status: RoomSandboxStatus,
  note: SandboxRunNote | null | undefined,
): RoomSandboxStatus {
  if (status.placement !== "microvm" || !status.provider) {
    return status;
  }
  const provider = note?.provider ? sandboxProviderTitle(note.provider) : status.provider;
  const run = describeSandboxRun(note, provider);
  if (!run) {
    return status;
  }
  const label = `${provider} · ${run.label}`;
  return label === status.label && !run.failed
    ? status
    : { ...status, label, tone: run.tone, title: run.note };
}

// why: every field is compared, so a change made within the same second as the last one is never mistaken for none
function sameJson(a: unknown, b: unknown): boolean {
  return a === b || JSON.stringify(a) === JSON.stringify(b);
}

function sameSandboxInstance(a: SandboxInstance, b: SandboxInstance): boolean {
  return a.id === b.id && sameJson(a, b);
}

/** Keeps the previous list, and each unchanged VM, by identity so a refetch that found nothing new redraws nothing. */
export function reconcileSandboxInstances(
  prev: readonly SandboxInstance[],
  next: readonly SandboxInstance[],
): readonly SandboxInstance[] {
  const prevById = new Map<string, SandboxInstance>();
  for (const inst of prev) {
    prevById.set(inst.id, inst);
  }
  let changed = prev.length !== next.length;
  const merged = next.map((incoming, idx) => {
    const existing = prevById.get(incoming.id);
    if (existing && sameSandboxInstance(existing, incoming)) {
      if (prev[idx] !== existing) {
        changed = true;
      }
      return existing;
    }
    changed = true;
    return incoming;
  });
  return changed ? merged : prev;
}

/** Keeps the previous profile list, and each unchanged profile, by identity when a refetch returned the same profiles. */
export function reconcileSandboxProfiles(
  prev: readonly SandboxProfile[],
  next: readonly SandboxProfile[],
): readonly SandboxProfile[] {
  const prevById = new Map<string, SandboxProfile>();
  for (const profile of prev) {
    prevById.set(profile.id, profile);
  }
  let changed = prev.length !== next.length;
  const merged = next.map((incoming, idx) => {
    const existing = prevById.get(incoming.id);
    if (existing && sameJson(existing, incoming)) {
      if (prev[idx] !== existing) {
        changed = true;
      }
      return existing;
    }
    changed = true;
    return incoming;
  });
  return changed ? merged : prev;
}

/** Keeps the previous list of kinds by identity when the daemon answered the same again. */
export function reconcileSandboxKinds(
  prev: readonly SandboxKindInfo[],
  next: readonly SandboxKindInfo[],
): readonly SandboxKindInfo[] {
  return sameJson(prev, next) ? prev : next;
}

export interface SandboxPickerOption {
  /** "" stands for no profile at this level. */
  readonly value: string;
  readonly label: string;
  readonly disabled: boolean;
}

/**
 * The choices of a sandbox picker: the "no profile at this level" entry first, then every profile.
 *
 * A disabled profile cannot be picked, but stays listed while it is the current choice so the value is not lost.
 */
export function buildSandboxPickerOptions(
  profiles: readonly SandboxProfile[],
  currentId: string | null | undefined,
  inheritLabel: string,
): readonly SandboxPickerOption[] {
  const options: SandboxPickerOption[] = [{ value: "", label: inheritLabel, disabled: false }];
  for (const p of profiles) {
    const isCurrent = p.id === currentId;
    // why: the provider leads, so it is what stays readable when a narrow picker cuts the text short
    // why: the entry for "no profile" also ends on this machine, so the profile that keeps an agent here says it does so always
    const base = p.kind === "local" ? `${sandboxProfileLabel(p)} (always)` : sandboxProfileLabel(p);
    options.push({
      value: p.id,
      label: p.enabled ? base : `${base} (disabled)`,
      disabled: !p.enabled && !isCurrent,
    });
  }
  if (currentId && !profiles.some((p) => p.id === currentId)) {
    options.push({ value: currentId, label: `Unknown profile (${currentId})`, disabled: false });
  }
  return options;
}

/** The choice that stands for no profile where nothing is set above it either. */
export const NO_SANDBOX_LABEL = "No sandbox (this machine)";

/**
 * What "no profile here" means for a Captain, spelled out with what it then inherits.
 *
 * The answer leads and where it comes from follows, as in `boat.dev (from Atlas API)`: a narrow picker cuts a long
 * choice at its end, and the sandbox is the part a person must be able to read.
 */
export function captainInheritLabel(
  project: Pick<Project, "name" | "sandbox_profile_id"> | null | undefined,
  profiles: readonly SandboxProfile[],
): string {
  if (!project) {
    return NO_SANDBOX_LABEL;
  }
  const inherited = resolveEffectiveSandboxProfile(null, null, project, profiles);
  return `${effectiveSandboxSummary(inherited)} (from ${project.name})`;
}

/** What "no profile here" means for a crewmate, spelled out with what it then inherits. */
export function crewmateInheritLabel(
  mission: Pick<Mission, "sandbox_profile_id" | "sandbox_policy"> | null | undefined,
  project: Pick<Project, "sandbox_profile_id"> | null | undefined,
  profiles: readonly SandboxProfile[],
): string {
  const inherited = resolveEffectiveSandboxProfile({}, mission, project, profiles);
  return `${effectiveSandboxSummary(inherited)} (from its Captain)`;
}

/**
 * What a new crewmate gets when no profile is picked for it.
 *
 * The daemon copies the profile its parent crewmate was given; under a Captain, or a parent with none, the
 * crewmate inherits from its Captain.
 */
export function spawnInheritLabel(
  parentWorker: Pick<Worker, "name" | "sandbox_profile_id"> | null | undefined,
  mission: Pick<Mission, "sandbox_profile_id" | "sandbox_policy"> | null | undefined,
  project: Pick<Project, "sandbox_profile_id"> | null | undefined,
  profiles: readonly SandboxProfile[],
): string {
  if (parentWorker && assignedProfileId(parentWorker) !== null) {
    const copied = resolveEffectiveSandboxProfile(parentWorker, null, null, profiles);
    return `${effectiveSandboxSummary(copied)} (same as ${parentWorker.name})`;
  }
  return crewmateInheritLabel(mission, project, profiles);
}

/** A few words for where an agent ends up, such as `boat.dev`, `Rackbay · Rack one` or `This machine`. */
export function effectiveSandboxSummary(effective: EffectiveSandboxProfile): string {
  if (effective.missingProfileId !== undefined) {
    return `unknown profile ${effective.missingProfileId}`;
  }
  const profile = effective.profile;
  if (!profile) {
    return "This machine";
  }
  const base = sandboxProfileLabel(profile);
  // why: a profile for this machine is no sandbox whether it is switched on or off, so it has nothing to add
  if (profile.kind === "local") {
    return base;
  }
  return profile.enabled ? base : `${base} (disabled)`;
}

function isLoopbackHostname(hostname: string): boolean {
  const host = hostname.toLowerCase().replace(/^\[/, "").replace(/\]$/, "");
  if (host === "localhost" || host === "::1") {
    return true;
  }
  const quad = /^127\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(host);
  return quad !== null && quad.slice(1).every((part) => Number(part) <= 255);
}

// why: these reach cloud metadata services or no machine at all, and the daemon refuses them for the same reason
function isBlockedEndpointHostname(hostname: string): boolean {
  const host = hostname.toLowerCase().replace(/^\[/, "").replace(/\]$/, "");
  const quad = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(host);
  if (quad) {
    const a = Number(quad[1]);
    const b = Number(quad[2]);
    return a === 0 || (a === 169 && b === 254) || a >= 224;
  }
  if (!host.includes(":")) {
    return false;
  }
  return host === "::" || /^fe[89ab]/.test(host) || host.startsWith("ff");
}

function hasControlOrSpace(raw: string): boolean {
  for (const ch of raw) {
    const code = ch.codePointAt(0) ?? 0;
    if (code <= 0x20 || code === 0x7f) {
      return true;
    }
  }
  return false;
}

function hasControlChar(raw: string): boolean {
  for (const ch of raw) {
    const code = ch.codePointAt(0) ?? 0;
    if (code < 0x20 || code === 0x7f) {
      return true;
    }
  }
  return false;
}

function parseHttpUrl(raw: string): URL | null {
  // why: the scheme is checked on the text first, because a URL parser quietly repairs forms like "https:\\host"
  if (!/^https?:\/\//i.test(raw) || hasControlOrSpace(raw)) {
    return null;
  }
  try {
    const parsed = new URL(raw);
    return parsed.hostname.length > 0 ? parsed : null;
  } catch {
    return null;
  }
}

/**
 * Returns a normalized address that is safe to open, or null.
 *
 * A provider hands these back, so only `https:` passes, plus plain `http:` to this machine. Anything else
 * (`javascript:`, `data:`, `file:`, embedded credentials, control characters) is refused.
 */
export function safeSandboxUrl(raw: string | null | undefined): string | null {
  if (typeof raw !== "string") {
    return null;
  }
  const trimmed = raw.trim();
  if (trimmed.length === 0 || trimmed.length > SANDBOX_PREVIEW_URL_MAX_CHARS) {
    return null;
  }
  const parsed = parseHttpUrl(trimmed);
  if (!parsed || parsed.username !== "" || parsed.password !== "") {
    return null;
  }
  if (parsed.protocol === "https:") {
    return parsed.href;
  }
  if (parsed.protocol === "http:" && isLoopbackHostname(parsed.hostname)) {
    return parsed.href;
  }
  return null;
}

/** Why an address Helmroom itself calls with a credential is refused; null when it is acceptable. */
export function validateSandboxEndpointUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (trimmed.length > SANDBOX_URL_MAX_CHARS) {
    return `Use at most ${SANDBOX_URL_MAX_CHARS} characters.`;
  }
  const parsed = parseHttpUrl(trimmed);
  if (!parsed) {
    return "Enter a full address such as https://rack.internal:7610.";
  }
  if (parsed.username !== "" || parsed.password !== "") {
    return "Leave credentials out of the address; store them as the profile's secret.";
  }
  if (parsed.search !== "" || parsed.hash !== "" || trimmed.includes("?") || trimmed.includes("#")) {
    return "Leave out the query string and fragment.";
  }
  if (isBlockedEndpointHostname(parsed.hostname)) {
    return "This is a link-local, unspecified or multicast address, not a sandbox provider.";
  }
  if (parsed.protocol === "http:" && !isLoopbackHostname(parsed.hostname)) {
    return "Use https://. Plain http:// is allowed only to 127.0.0.1, [::1] or localhost.";
  }
  return null;
}

/** Why the address a VM calls Helmroom back on is refused; null when it is acceptable. */
export function validateSandboxCallbackUrl(raw: string): string | null {
  const trimmed = raw.trim();
  const parsed = parseHttpUrl(trimmed);
  if (!parsed) {
    return "Enter a full address such as https://helmroom.example:7710.";
  }
  if (parsed.username !== "" || parsed.password !== "") {
    return "Leave credentials out of the address.";
  }
  if (parsed.protocol === "http:" && !isLoopbackHostname(parsed.hostname)) {
    return "Use https://. Plain http:// is allowed only to 127.0.0.1, [::1] or localhost.";
  }
  return null;
}

function sandboxKindUsesCli(kind: string, kinds: readonly SandboxKindInfo[]): boolean {
  const info = kinds.find((k) => k.kind === kind);
  return info ? info.uses_cli : kind === "boxd" || kind === "custom_cli";
}

/** Which inputs a kind takes, so the form shows only those. */
export function sandboxKindFields(
  kind: string,
  kinds: readonly SandboxKindInfo[] = [],
): {
  /** False for `local`: there is no provider to reach, no credential and no VM to size. */
  readonly provider: boolean;
  readonly endpointUrl: boolean;
  readonly endpointRequired: boolean;
  readonly cliCommand: boolean;
  readonly cliRequired: boolean;
} {
  if (kind === "local") {
    return {
      provider: false,
      endpointUrl: false,
      endpointRequired: false,
      cliCommand: false,
      cliRequired: false,
    };
  }
  return {
    provider: true,
    endpointUrl: true,
    endpointRequired: kind === "rackbay",
    cliCommand: sandboxKindUsesCli(kind, kinds),
    cliRequired: kind === "custom_cli",
  };
}

/** Why a program name is refused; null when it is acceptable. */
export function validateSandboxCliCommand(kind: string, raw: string): string | null {
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return kind === "custom_cli"
      ? `Enter the driver program, such as ${SANDBOX_CUSTOM_CLI_PREFIX}mycloud.`
      : null;
  }
  if (trimmed.length > 512 || !/^[A-Za-z0-9/._\-:\\]+$/.test(trimmed)) {
    return "Enter one program name or absolute path, with no arguments, spaces or shell syntax.";
  }
  const segments = trimmed.split(/[/\\]/);
  if (segments.includes("..") || trimmed.startsWith("-")) {
    return "The program cannot contain '..' or start with '-'.";
  }
  const hasSeparator = /[/\\]/.test(trimmed);
  const isAbsolute = trimmed.startsWith("/") || /^[A-Za-z]:./.test(trimmed);
  if (hasSeparator && !isAbsolute) {
    return "Use a bare program name or an absolute path.";
  }
  if (!hasSeparator && trimmed.includes(":")) {
    return "Use a bare program name or an absolute path.";
  }
  if (kind === "custom_cli") {
    const fileName = segments[segments.length - 1] ?? trimmed;
    const stem = fileName.replace(/\.(exe|cmd)$/, "");
    if (
      !stem.startsWith(SANDBOX_CUSTOM_CLI_PREFIX) ||
      stem.length <= SANDBOX_CUSTOM_CLI_PREFIX.length
    ) {
      return `A custom driver program must be named ${SANDBOX_CUSTOM_CLI_PREFIX}<name>.`;
    }
  }
  return null;
}

const BLOCKED_AUTH_ENV_VARS: readonly string[] = [
  "PATH",
  "HOME",
  "SHELL",
  "IFS",
  "USER",
  "PWD",
  "TMPDIR",
  "HELMROOM_TOKEN",
  "HELMROOM_URL",
  "CAPTAIN_TOKEN",
  "CAPTAIN_URL",
];

export function validateSandboxAuthEnvVar(raw: string): string | null {
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return null;
  }
  if (trimmed.length > SANDBOX_ENV_VAR_MAX_CHARS || !/^[A-Z_][A-Z0-9_]*$/.test(trimmed)) {
    return "Use an upper-case variable name such as RACKBAY_TOKEN.";
  }
  if (
    BLOCKED_AUTH_ENV_VARS.includes(trimmed) ||
    trimmed.startsWith("LD_") ||
    trimmed.startsWith("DYLD_")
  ) {
    return `${trimmed} is reserved. Use the variable the provider documents for its token.`;
  }
  return null;
}

function utf8ByteLength(raw: string): number {
  return new TextEncoder().encode(raw).length;
}

function isPlainJsonObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function validateGuestPath(raw: string): string | null {
  if (
    raw.length === 0 ||
    utf8ByteLength(raw) > SANDBOX_GUEST_PATH_MAX_BYTES ||
    !raw.startsWith("/") ||
    raw.includes("\\") ||
    hasControlChar(raw)
  ) {
    return "must be an absolute forward-slash path such as /workspace";
  }
  if (raw.split("/").some((seg) => seg === "." || seg === "..")) {
    return "cannot contain '.' or '..' segments";
  }
  return null;
}

/** `extra_config_json` key: copy the local CLI login of an agent's account into the VMs of the profile. */
export const SANDBOX_SYNC_CLI_LOGINS_KEY = "sync_cli_logins";
/** `extra_config_json` key: the providers to copy for; left out, every provider whose login can be copied. */
export const SANDBOX_SYNC_CLI_PROVIDERS_KEY = "sync_cli_providers";
/** `extra_config_json` key: the home folder of the VM's user, for a VM that gives commands no `HOME`. */
export const SANDBOX_GUEST_HOME_DIR_KEY = "guest_home_dir";

/** The providers whose local CLI login is a file the daemon can copy, in the order the console lists them. */
export const SANDBOX_CLI_LOGIN_PROVIDERS: readonly ProviderPlan[] = ["codex", "claude", "grok", "gemini"];

function isCliLoginProvider(value: unknown): value is ProviderPlan {
  return SANDBOX_CLI_LOGIN_PROVIDERS.some((id) => id === value);
}

/** Why the driver settings are refused; null when they are empty or one acceptable JSON object. */
export function validateSandboxExtraConfig(raw: string): string | null {
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return null;
  }
  if (utf8ByteLength(trimmed) > SANDBOX_EXTRA_CONFIG_MAX_BYTES) {
    return "Keep the settings under 16 KiB.";
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch {
    return 'This is not valid JSON. Enter an object such as {"workspace_dir": "/workspace"}.';
  }
  if (!isPlainJsonObject(parsed)) {
    return 'Enter one JSON object such as {"workspace_dir": "/workspace"}.';
  }
  for (const key of ["workspace_dir", "state_dir"]) {
    if (!Object.hasOwn(parsed, key)) {
      continue;
    }
    const value = parsed[key];
    const problem = typeof value === "string" ? validateGuestPath(value) : "must be a string";
    if (problem) {
      return `${key} ${problem}.`;
    }
  }
  if (Object.hasOwn(parsed, SANDBOX_GUEST_HOME_DIR_KEY)) {
    const value = parsed[SANDBOX_GUEST_HOME_DIR_KEY];
    if (typeof value !== "string") {
      return `${SANDBOX_GUEST_HOME_DIR_KEY} must be a string.`;
    }
    // why: the folder ends up in a command inside the VM, so only the characters a plain path is made of are let through
    if (validateGuestPath(value) !== null || !/^[A-Za-z0-9/._-]+$/.test(value)) {
      return `${SANDBOX_GUEST_HOME_DIR_KEY} must be an absolute path of letters, digits, '/', '.', '_' and '-', such as /home/user.`;
    }
  }
  // why: the daemon refuses these too, and a switch that reads as off because of a typo is better said here than found out on a turn
  if (
    Object.hasOwn(parsed, SANDBOX_SYNC_CLI_LOGINS_KEY) &&
    typeof parsed[SANDBOX_SYNC_CLI_LOGINS_KEY] !== "boolean"
  ) {
    return `${SANDBOX_SYNC_CLI_LOGINS_KEY} must be true or false.`;
  }
  if (Object.hasOwn(parsed, SANDBOX_SYNC_CLI_PROVIDERS_KEY)) {
    const listed = parsed[SANDBOX_SYNC_CLI_PROVIDERS_KEY];
    if (!Array.isArray(listed) || !listed.every(isCliLoginProvider)) {
      return `${SANDBOX_SYNC_CLI_PROVIDERS_KEY} must be a list of ${SANDBOX_CLI_LOGIN_PROVIDERS.map((id) => `"${id}"`).join(", ")}.`;
    }
  }
  for (const [key, value] of Object.entries(parsed)) {
    if (key.endsWith("_url") && typeof value === "string" && value.trim().length > 0) {
      const problem = validateSandboxEndpointUrl(value);
      if (problem) {
        return `${key}: ${problem}`;
      }
    }
  }
  return null;
}

/** `extra_config_json` as an object: empty for no text, null when the text is not one JSON object. */
export function parseSandboxExtraConfig(raw: string): Record<string, unknown> | null {
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return {};
  }
  try {
    const parsed: unknown = JSON.parse(trimmed);
    return isPlainJsonObject(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

/** A driver setting to store, or null to remove it. A blank string and an empty list remove it too. */
export type SandboxExtraSettingValue = string | number | boolean | readonly string[] | null;

function sameExtraSetting(held: unknown, wanted: string | number | boolean | readonly string[]): boolean {
  if (typeof wanted !== "object") {
    return held === wanted;
  }
  return (
    Array.isArray(held) &&
    held.length === wanted.length &&
    wanted.every((entry, index) => held[index] === entry)
  );
}

/**
 * Sets or removes driver settings in `extra_config_json` and leaves every other key as it was.
 *
 * The text comes back untouched when nothing would change, so an edit that changes nothing sends nothing,
 * and also when the text is not one JSON object, so a typing mistake in the raw settings is never overwritten.
 */
export function writeSandboxExtraSettings(
  raw: string,
  changes: Readonly<Record<string, SandboxExtraSettingValue>>,
): string {
  const current = parseSandboxExtraConfig(raw);
  if (current === null) {
    return raw;
  }
  const next: Record<string, unknown> = { ...current };
  let changed = false;
  for (const [key, value] of Object.entries(changes)) {
    const cleaned = typeof value === "string" ? value.trim() : value;
    if (cleaned === null || cleaned === "" || (typeof cleaned === "object" && cleaned.length === 0)) {
      if (Object.hasOwn(next, key)) {
        delete next[key];
        changed = true;
      }
    } else if (!Object.hasOwn(next, key) || !sameExtraSetting(next[key], cleaned)) {
      next[key] = typeof cleaned === "object" ? [...cleaned] : cleaned;
      changed = true;
    }
  }
  if (!changed) {
    return raw;
  }
  return Object.keys(next).length === 0 ? "" : JSON.stringify(next);
}

/** A profile's CLI login sync, as its `extra_config_json` holds it. */
export interface SandboxCliLoginSync {
  /** `sync_cli_logins`. Off unless the setting is the JSON value `true`. */
  readonly enabled: boolean;
  /** `sync_cli_providers`. Empty means every provider in `SANDBOX_CLI_LOGIN_PROVIDERS`. */
  readonly providers: readonly ProviderPlan[];
}

export const SANDBOX_CLI_LOGIN_SYNC_OFF: SandboxCliLoginSync = { enabled: false, providers: [] };

/**
 * Reads a profile's CLI login sync out of its `extra_config_json`, the way the daemon does.
 *
 * Only the JSON value `true` turns it on, and a provider list that cannot be read in full turns it off: a setting
 * with a mistake in it is never taken for a wider one.
 */
export function readSandboxCliLoginSync(extraConfigJson: string): SandboxCliLoginSync {
  const config = parseSandboxExtraConfig(extraConfigJson);
  if (config === null || config[SANDBOX_SYNC_CLI_LOGINS_KEY] !== true) {
    return SANDBOX_CLI_LOGIN_SYNC_OFF;
  }
  if (!Object.hasOwn(config, SANDBOX_SYNC_CLI_PROVIDERS_KEY)) {
    return { enabled: true, providers: [] };
  }
  const listed = config[SANDBOX_SYNC_CLI_PROVIDERS_KEY];
  if (!Array.isArray(listed) || !listed.every(isCliLoginProvider)) {
    return SANDBOX_CLI_LOGIN_SYNC_OFF;
  }
  return {
    enabled: true,
    providers: SANDBOX_CLI_LOGIN_PROVIDERS.filter((id) => listed.includes(id)),
  };
}

/** True when a profile with these settings copies the local CLI login of `provider` into its VMs. */
export function sandboxCliLoginSyncAllows(sync: SandboxCliLoginSync, provider: ProviderPlan): boolean {
  return (
    sync.enabled &&
    SANDBOX_CLI_LOGIN_PROVIDERS.includes(provider) &&
    (sync.providers.length === 0 || sync.providers.includes(provider))
  );
}

/**
 * Writes a profile's CLI login sync into `extra_config_json` and leaves every other key as it was.
 *
 * Off removes both keys, so a profile that never used the sync keeps the text it had. The text comes back
 * untouched when it is not one JSON object.
 */
export function writeSandboxCliLoginSync(extraConfigJson: string, sync: SandboxCliLoginSync): string {
  const providers = sync.enabled
    ? SANDBOX_CLI_LOGIN_PROVIDERS.filter((id) => sync.providers.includes(id))
    : [];
  return writeSandboxExtraSettings(extraConfigJson, {
    [SANDBOX_SYNC_CLI_LOGINS_KEY]: sync.enabled ? true : null,
    [SANDBOX_SYNC_CLI_PROVIDERS_KEY]: providers.length > 0 ? providers : null,
  });
}

/**
 * The settings after one provider's chip was pressed.
 *
 * From "every provider" it narrows to that one. In a list it adds or removes the provider. Removing the last one
 * turns the sync off: a press that takes a provider out never widens the list to every provider.
 */
export function toggleSandboxCliLoginProvider(
  sync: SandboxCliLoginSync,
  provider: ProviderPlan,
): SandboxCliLoginSync {
  if (!sync.enabled || !SANDBOX_CLI_LOGIN_PROVIDERS.includes(provider)) {
    return sync;
  }
  if (sync.providers.length === 0) {
    return { enabled: true, providers: [provider] };
  }
  const next = sync.providers.includes(provider)
    ? sync.providers.filter((id) => id !== provider)
    : SANDBOX_CLI_LOGIN_PROVIDERS.filter((id) => id === provider || sync.providers.includes(id));
  return next.length === 0 ? SANDBOX_CLI_LOGIN_SYNC_OFF : { enabled: true, providers: next };
}

export type SandboxSpritesApiVersion = "auto" | "1" | "2" | "other";

export type SandboxRackbayCpuClass = "shared" | "dedicated" | "other";

/** The driver settings that have a control of their own in the profile form, as text for those controls. */
export interface SandboxNativeSettings {
  /** boat `type`: a machine size such as `default`; empty when unset. */
  readonly boatType: string;
  /** boxd `region`. */
  readonly boxdRegion: string;
  /** e2b `user`: the guest user commands run as. */
  readonly e2bUser: string;
  /** e2b `envd_url`. */
  readonly e2bEnvdUrl: string;
  /** daytona `toolbox_url`. */
  readonly daytonaToolboxUrl: string;
  /** fly_sprites `api_version`; `auto` when unset, `other` for a value this console does not know. */
  readonly spritesApiVersion: SandboxSpritesApiVersion;
  /** rackbay `cpu` as written, such as `dedicated:2`; empty when unset. */
  readonly rackbayCpu: string;
  /** boxd and custom_cli `cli_timeout_secs` as digits; empty when unset. */
  readonly cliTimeoutSecs: string;
  /** `workspace_dir`, read by every kind. */
  readonly workspaceDir: string;
  /** `state_dir`, read by every kind. */
  readonly stateDir: string;
}

// why: the drivers accept these spellings for each Sprites generation, so a profile written by hand shows the right choice
const SPRITES_API_VERSION_ALIASES: Record<string, SandboxSpritesApiVersion> = {
  auto: "auto",
  "1": "1",
  sprites_1: "1",
  "2026-01-09": "1",
  "2": "2",
  sprites_2: "2",
  "2026-12-01": "2",
};

function extraText(config: Record<string, unknown>, key: string): string {
  const value = config[key];
  return typeof value === "string" ? value.trim() : "";
}

/** Reads the driver settings the form has controls for. Text that is not one JSON object reads as nothing set. */
export function readSandboxNativeSettings(extraConfigJson: string): SandboxNativeSettings {
  const config = parseSandboxExtraConfig(extraConfigJson) ?? {};
  const apiVersion = extraText(config, "api_version");
  const timeout = config["cli_timeout_secs"];
  let cliTimeoutSecs = "";
  if (typeof timeout === "number" && Number.isInteger(timeout) && timeout > 0) {
    cliTimeoutSecs = String(timeout);
  } else if (typeof timeout === "string" && /^\d{1,6}$/.test(timeout.trim())) {
    cliTimeoutSecs = timeout.trim();
  }
  return {
    boatType: extraText(config, "type"),
    boxdRegion: extraText(config, "region"),
    e2bUser: extraText(config, "user"),
    e2bEnvdUrl: extraText(config, "envd_url"),
    daytonaToolboxUrl: extraText(config, "toolbox_url"),
    spritesApiVersion:
      apiVersion.length === 0 ? "auto" : (SPRITES_API_VERSION_ALIASES[apiVersion] ?? "other"),
    rackbayCpu: extraText(config, "cpu"),
    cliTimeoutSecs,
    workspaceDir: extraText(config, "workspace_dir"),
    stateDir: extraText(config, "state_dir"),
  };
}

const NATIVE_SETTING_KEYS: Record<
  keyof SandboxNativeSettings,
  { readonly key: string; readonly kinds: readonly SandboxKind[] | "provider" }
> = {
  boatType: { key: "type", kinds: ["boat"] },
  boxdRegion: { key: "region", kinds: ["boxd"] },
  e2bUser: { key: "user", kinds: ["e2b"] },
  e2bEnvdUrl: { key: "envd_url", kinds: ["e2b"] },
  daytonaToolboxUrl: { key: "toolbox_url", kinds: ["daytona"] },
  spritesApiVersion: { key: "api_version", kinds: ["fly_sprites"] },
  rackbayCpu: { key: "cpu", kinds: ["rackbay"] },
  cliTimeoutSecs: { key: "cli_timeout_secs", kinds: ["boxd", "custom_cli"] },
  workspaceDir: { key: "workspace_dir", kinds: "provider" },
  stateDir: { key: "state_dir", kinds: "provider" },
};

/**
 * Writes the form's own controls back into `extra_config_json`.
 *
 * Only settings the kind reads are written, an empty value removes its key, and every key the form has no
 * control for (`upload_cli`, a key of a newer daemon) stays exactly as it was.
 */
export function writeSandboxNativeSettings(
  kind: SandboxKind,
  extraConfigJson: string,
  patch: Partial<SandboxNativeSettings>,
): string {
  if (kind === "local") {
    return extraConfigJson;
  }
  const changes: Record<string, SandboxExtraSettingValue> = {};
  for (const field of Object.keys(patch) as (keyof SandboxNativeSettings)[]) {
    const value = patch[field];
    const target = NATIVE_SETTING_KEYS[field];
    if (value === undefined || (target.kinds !== "provider" && !target.kinds.includes(kind))) {
      continue;
    }
    if (field === "spritesApiVersion") {
      // why: the driver reads this setting as text, and leaving it out is how it is told to ask each sprite
      changes[target.key] = value === "1" || value === "2" ? value : null;
    } else if (field === "cliTimeoutSecs") {
      const secs = parseSandboxNumberField(value);
      changes[target.key] = secs === null || Number.isNaN(secs) ? null : secs;
    } else {
      changes[target.key] = value;
    }
  }
  return writeSandboxExtraSettings(extraConfigJson, changes);
}

/** Which CPU class a Rackbay `cpu` setting asks for. Unset means shared, as in the driver. */
export function sandboxRackbayCpuClass(cpu: string): SandboxRackbayCpuClass {
  const name = cpu.trim().split(":")[0] ?? "";
  if (name.length === 0 || name === "shared") {
    return "shared";
  }
  return name === "dedicated" ? "dedicated" : "other";
}

/**
 * The Rackbay `cpu` setting for a class and the form's vCPU field.
 *
 * Shared needs no setting: the driver derives `shared:<vcpu>` itself. Dedicated names its core count, two
 * when the vCPU field is empty, which is the driver's own default size.
 */
export function sandboxRackbayCpuSetting(cpuClass: "shared" | "dedicated", vcpuField: string): string {
  if (cpuClass === "shared") {
    return "";
  }
  const vcpu = parseSandboxNumberField(vcpuField);
  const cores = vcpu !== null && !Number.isNaN(vcpu) && vcpu >= 1 && vcpu <= 64 ? vcpu : 2;
  return `dedicated:${cores}`;
}

export interface SandboxProfileFormValues {
  readonly name: string;
  readonly kind: SandboxKind;
  readonly endpointUrl: string;
  readonly authEnvVar: string;
  readonly cliCommand: string;
  /** What the person typed into the write-only field. Empty means they did not touch the stored credential. */
  readonly secretValue: string;
  /** The person explicitly asked to remove the stored credential. */
  readonly clearSecret: boolean;
  readonly defaultImage: string;
  readonly vcpu: string;
  readonly memoryMib: string;
  readonly diskGib: string;
  readonly idlePauseSecs: string;
  readonly ttlSecs: string;
  readonly topology: SandboxTopology;
  readonly networkIsolated: boolean;
  readonly callbackUrl: string;
  readonly extraConfigJson: string;
  readonly enabled: boolean;
  readonly isDefault: boolean;
}

export function emptySandboxProfileForm(kind: SandboxKind = "rackbay"): SandboxProfileFormValues {
  return {
    name: "",
    kind,
    endpointUrl: "",
    authEnvVar: "",
    cliCommand: "",
    secretValue: "",
    clearSecret: false,
    defaultImage: "",
    vcpu: "",
    memoryMib: "",
    diskGib: "",
    idlePauseSecs: "",
    ttlSecs: "",
    topology: "shared_captain",
    networkIsolated: false,
    callbackUrl: "",
    extraConfigJson: "",
    enabled: true,
    isDefault: false,
  };
}

function numberToField(value: number | null): string {
  return value === null ? "" : String(value);
}

/** The form for an existing profile. The secret field always starts empty: the stored credential is never sent back. */
export function sandboxProfileToForm(profile: SandboxProfile): SandboxProfileFormValues {
  return {
    name: profile.name,
    kind: profile.kind,
    endpointUrl: profile.endpoint_url,
    authEnvVar: profile.auth_env_var,
    cliCommand: profile.cli_command,
    secretValue: "",
    clearSecret: false,
    defaultImage: profile.default_image,
    vcpu: numberToField(profile.default_vcpu),
    memoryMib: numberToField(profile.default_memory_mib),
    diskGib: numberToField(profile.default_disk_gib),
    idlePauseSecs: numberToField(profile.idle_pause_secs),
    ttlSecs: numberToField(profile.ttl_secs),
    topology: profile.topology,
    networkIsolated: profile.network_isolated,
    callbackUrl: profile.callback_url,
    extraConfigJson: profile.extra_config_json,
    enabled: profile.enabled,
    isDefault: profile.is_default,
  };
}

export type SandboxProfileFormField =
  | "name"
  | "endpointUrl"
  | "authEnvVar"
  | "cliCommand"
  | "secretValue"
  | "defaultImage"
  | "vcpu"
  | "memoryMib"
  | "diskGib"
  | "idlePauseSecs"
  | "ttlSecs"
  | "callbackUrl"
  | "extraConfigJson";

export type SandboxProfileFormErrors = Partial<Record<SandboxProfileFormField, string>>;

interface NumericLimit {
  readonly field: "vcpu" | "memoryMib" | "diskGib" | "idlePauseSecs" | "ttlSecs";
  readonly label: string;
  readonly min: number;
  readonly max: number;
}

const NUMERIC_LIMITS: readonly NumericLimit[] = [
  { field: "vcpu", label: "vCPU", min: 1, max: 64 },
  { field: "memoryMib", label: "Memory", min: 128, max: 1_048_576 },
  { field: "diskGib", label: "Disk", min: 1, max: 4_096 },
  { field: "idlePauseSecs", label: "Idle pause", min: 30, max: 7 * 86_400 },
  { field: "ttlSecs", label: "Time to live", min: 60, max: 30 * 86_400 },
];

/** A whole number from a form field; null when the field is empty, NaN when it is not a whole number. */
export function parseSandboxNumberField(raw: string): number | null {
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return null;
  }
  return /^\d{1,12}$/.test(trimmed) ? Number(trimmed) : Number.NaN;
}

function codePointLength(raw: string): number {
  return [...raw].length;
}

/** Checks the form the way the daemon will, so a mistake is shown next to its field before anything is sent. */
export function validateSandboxProfileForm(
  form: SandboxProfileFormValues,
  kinds: readonly SandboxKindInfo[] = [],
): SandboxProfileFormErrors {
  const errors: SandboxProfileFormErrors = {};
  const fields = sandboxKindFields(form.kind, kinds);

  const name = form.name.trim();
  if (name.length === 0) {
    errors.name = "Give the profile a name.";
  } else if (codePointLength(name) > SANDBOX_NAME_MAX_CHARS) {
    errors.name = `Use at most ${SANDBOX_NAME_MAX_CHARS} characters.`;
  } else if (hasControlChar(name)) {
    errors.name = "Use plain printable text.";
  }

  if (!fields.provider) {
    return errors;
  }

  const endpoint = form.endpointUrl.trim();
  if (endpoint.length === 0) {
    if (fields.endpointRequired) {
      errors.endpointUrl = "Rackbay needs your rack's address, such as https://rack.internal:7610.";
    }
  } else {
    const problem = validateSandboxEndpointUrl(endpoint);
    if (problem) {
      errors.endpointUrl = problem;
    }
  }

  if (fields.cliCommand) {
    const problem = validateSandboxCliCommand(form.kind, form.cliCommand);
    if (problem) {
      errors.cliCommand = problem;
    }
  }

  const envProblem = validateSandboxAuthEnvVar(form.authEnvVar);
  if (envProblem) {
    errors.authEnvVar = envProblem;
  }

  if (!form.clearSecret && utf8ByteLength(form.secretValue.trim()) > SANDBOX_SECRET_MAX_BYTES) {
    errors.secretValue = "A credential can be at most 8 KiB.";
  }

  if (form.defaultImage.length > SANDBOX_IMAGE_MAX_CHARS || hasControlChar(form.defaultImage)) {
    errors.defaultImage = `Use at most ${SANDBOX_IMAGE_MAX_CHARS} printable characters.`;
  }

  for (const limit of NUMERIC_LIMITS) {
    const value = parseSandboxNumberField(form[limit.field]);
    if (value === null) {
      continue;
    }
    if (Number.isNaN(value)) {
      errors[limit.field] = `${limit.label} must be a whole number.`;
    } else if (value < limit.min || value > limit.max) {
      errors[limit.field] = `${limit.label} must be between ${limit.min} and ${limit.max}.`;
    }
  }

  const callback = form.callbackUrl.trim();
  if (callback.length > 0) {
    const problem = validateSandboxCallbackUrl(callback);
    if (problem) {
      errors.callbackUrl = problem;
    }
  }

  const extraProblem = validateSandboxExtraConfig(form.extraConfigJson);
  if (extraProblem) {
    errors.extraConfigJson = extraProblem;
  }

  return errors;
}

export function hasSandboxFormErrors(errors: SandboxProfileFormErrors): boolean {
  return Object.values(errors).some((msg) => typeof msg === "string" && msg.length > 0);
}

export type SandboxSecretIntent = "keep" | "set" | "clear";

/**
 * What the form asks to do with the stored credential.
 *
 * A typed value always wins. Clearing needs the explicit choice and something stored to clear; an untouched,
 * empty field never clears anything.
 */
export function sandboxSecretIntent(
  form: Pick<SandboxProfileFormValues, "secretValue" | "clearSecret">,
  hasStoredSecret: boolean,
): SandboxSecretIntent {
  if (form.secretValue.trim().length > 0) {
    return "set";
  }
  return form.clearSecret && hasStoredSecret ? "clear" : "keep";
}

function cleanedFormNumber(raw: string): number | null {
  const value = parseSandboxNumberField(raw);
  return value === null || Number.isNaN(value) ? null : value;
}

interface CleanSandboxFields {
  readonly name: string;
  readonly endpoint_url: string;
  readonly auth_env_var: string;
  readonly cli_command: string;
  readonly default_image: string;
  readonly default_vcpu: number | null;
  readonly default_memory_mib: number | null;
  readonly default_disk_gib: number | null;
  readonly idle_pause_secs: number | null;
  readonly ttl_secs: number | null;
  readonly topology: SandboxTopology;
  readonly network_isolated: boolean;
  readonly callback_url: string;
  readonly extra_config_json: string;
  readonly enabled: boolean;
  readonly is_default: boolean;
}

// why: a field the chosen kind does not take is sent empty, never with a value left over from another kind
function cleanSandboxFields(
  form: SandboxProfileFormValues,
  kinds: readonly SandboxKindInfo[],
): CleanSandboxFields {
  const fields = sandboxKindFields(form.kind, kinds);
  const provider = fields.provider;
  return {
    name: form.name.trim(),
    endpoint_url: fields.endpointUrl ? form.endpointUrl.trim() : "",
    auth_env_var: provider ? form.authEnvVar.trim() : "",
    cli_command: fields.cliCommand ? form.cliCommand.trim() : "",
    default_image: provider ? form.defaultImage.trim() : "",
    default_vcpu: provider ? cleanedFormNumber(form.vcpu) : null,
    default_memory_mib: provider ? cleanedFormNumber(form.memoryMib) : null,
    default_disk_gib: provider ? cleanedFormNumber(form.diskGib) : null,
    idle_pause_secs: provider ? cleanedFormNumber(form.idlePauseSecs) : null,
    ttl_secs: provider ? cleanedFormNumber(form.ttlSecs) : null,
    topology: provider ? form.topology : "shared_captain",
    network_isolated: provider ? form.networkIsolated : false,
    callback_url: provider ? form.callbackUrl.trim() : "",
    extra_config_json: provider ? form.extraConfigJson.trim() : "",
    enabled: form.enabled,
    is_default: form.isDefault,
  };
}

/** The body for a new profile. The credential is included only when one was typed. */
export function buildCreateSandboxProfileRequest(
  form: SandboxProfileFormValues,
  kinds: readonly SandboxKindInfo[] = [],
): CreateSandboxProfileRequest {
  const clean = cleanSandboxFields(form, kinds);
  const secret = form.secretValue.trim();
  const typedSecret = sandboxKindFields(form.kind, kinds).provider && secret.length > 0;
  return {
    name: clean.name,
    kind: form.kind,
    ...(typedSecret ? { secret_value: secret } : {}),
    ...(clean.endpoint_url ? { endpoint_url: clean.endpoint_url } : {}),
    ...(clean.auth_env_var ? { auth_env_var: clean.auth_env_var } : {}),
    ...(clean.cli_command ? { cli_command: clean.cli_command } : {}),
    ...(clean.default_image ? { default_image: clean.default_image } : {}),
    ...(clean.default_vcpu !== null ? { default_vcpu: clean.default_vcpu } : {}),
    ...(clean.default_memory_mib !== null ? { default_memory_mib: clean.default_memory_mib } : {}),
    ...(clean.default_disk_gib !== null ? { default_disk_gib: clean.default_disk_gib } : {}),
    ...(clean.idle_pause_secs !== null ? { idle_pause_secs: clean.idle_pause_secs } : {}),
    ...(clean.ttl_secs !== null ? { ttl_secs: clean.ttl_secs } : {}),
    topology: clean.topology,
    network_isolated: clean.network_isolated,
    ...(clean.callback_url ? { callback_url: clean.callback_url } : {}),
    ...(clean.extra_config_json ? { extra_config_json: clean.extra_config_json } : {}),
    enabled: clean.enabled,
    is_default: clean.is_default,
  };
}

/**
 * The body for a change to a profile: only what differs from the stored profile.
 *
 * `secret_value` is left out unless a credential was typed, or the person chose to clear the stored one, in
 * which case it is the empty string.
 */
export function buildUpdateSandboxProfileRequest(
  form: SandboxProfileFormValues,
  original: SandboxProfile,
  kinds: readonly SandboxKindInfo[] = [],
): UpdateSandboxProfileRequest {
  // why: the kind cannot change, so the stored kind decides which fields apply
  const clean = cleanSandboxFields({ ...form, kind: original.kind }, kinds);
  const intent = sandboxKindFields(original.kind, kinds).provider
    ? sandboxSecretIntent(form, original.has_secret)
    : "keep";
  return {
    ...(clean.name !== original.name ? { name: clean.name } : {}),
    ...(intent === "set" ? { secret_value: form.secretValue.trim() } : {}),
    ...(intent === "clear" ? { secret_value: "" } : {}),
    ...(clean.endpoint_url !== original.endpoint_url ? { endpoint_url: clean.endpoint_url } : {}),
    ...(clean.auth_env_var !== original.auth_env_var ? { auth_env_var: clean.auth_env_var } : {}),
    ...(clean.cli_command !== original.cli_command ? { cli_command: clean.cli_command } : {}),
    ...(clean.default_image !== original.default_image
      ? { default_image: clean.default_image }
      : {}),
    ...(clean.default_vcpu !== original.default_vcpu ? { default_vcpu: clean.default_vcpu } : {}),
    ...(clean.default_memory_mib !== original.default_memory_mib
      ? { default_memory_mib: clean.default_memory_mib }
      : {}),
    ...(clean.default_disk_gib !== original.default_disk_gib
      ? { default_disk_gib: clean.default_disk_gib }
      : {}),
    ...(clean.idle_pause_secs !== original.idle_pause_secs
      ? { idle_pause_secs: clean.idle_pause_secs }
      : {}),
    ...(clean.ttl_secs !== original.ttl_secs ? { ttl_secs: clean.ttl_secs } : {}),
    ...(clean.topology !== original.topology ? { topology: clean.topology } : {}),
    ...(clean.network_isolated !== original.network_isolated
      ? { network_isolated: clean.network_isolated }
      : {}),
    ...(clean.callback_url !== original.callback_url ? { callback_url: clean.callback_url } : {}),
    ...(clean.extra_config_json !== original.extra_config_json.trim()
      ? { extra_config_json: clean.extra_config_json }
      : {}),
    ...(clean.enabled !== original.enabled ? { enabled: clean.enabled } : {}),
    ...(clean.is_default !== original.is_default ? { is_default: clean.is_default } : {}),
  };
}

/** Where a profile's credential comes from, in a few words. */
export function sandboxSecretStatus(
  profile: Pick<SandboxProfile, "kind" | "has_secret" | "auth_env_var">,
  kinds: readonly SandboxKindInfo[] = [],
): { readonly stored: boolean; readonly label: string; readonly title: string } {
  if (profile.kind === "local") {
    return { stored: false, label: "No credential", title: "A local profile needs no credential." };
  }
  if (profile.has_secret) {
    return {
      stored: true,
      label: "Stored",
      title: "A credential is stored encrypted with this profile. It is never shown again.",
    };
  }
  const envVar =
    profile.auth_env_var.trim() ||
    kinds.find((k) => k.kind === profile.kind)?.default_auth_env_var ||
    "";
  return envVar
    ? {
        stored: false,
        label: `env ${envVar}`,
        title: `No credential is stored. The daemon reads it from its ${envVar} environment variable.`,
      }
    : {
        stored: false,
        label: "No credential",
        title: "No credential is stored and no environment variable is set for it.",
      };
}

/**
 * What the last test of a profile said, in a word or two.
 *
 * A provider that answered and refused the credential is `Key rejected`, never `Unreachable`: the network is
 * fine, and the key is what needs replacing.
 */
export function sandboxProbeStatus(
  profile: Pick<SandboxProfile, "last_probe_ok" | "last_probe_detail" | "last_probed_at"> & {
    readonly kind?: string;
  },
): { readonly tone: SandboxTone; readonly label: string } {
  if (profile.last_probe_ok === null || profile.last_probed_at === null) {
    return { tone: "muted", label: "Not tested yet" };
  }
  if (profile.last_probe_ok) {
    return { tone: "ok", label: "Reachable" };
  }
  switch (sandboxFailureKind(profile.last_probe_detail)) {
    case "credential":
      return {
        tone: "danger",
        label: sandboxCredentialNoun(profile.kind ?? "boat") === "API key" ? "Key rejected" : "Token rejected",
      };
    case "outage":
      return { tone: "warn", label: "Unavailable" };
    case "unreachable":
    case "timed_out":
      return { tone: "danger", label: "Unreachable" };
    case "other":
      return { tone: "danger", label: "Check failed" };
  }
}

const CAPABILITY_CHIPS: readonly {
  readonly key: keyof SandboxCapabilities;
  readonly label: string;
  readonly title: string;
}[] = [
  { key: "pause_resume", label: "Pause", title: "A VM can be paused and resumed." },
  { key: "fork", label: "Fork", title: "A VM can be copied while it runs." },
  { key: "snapshot", label: "Snapshot", title: "A snapshot of a VM can be saved." },
  {
    key: "snapshot_restore",
    label: "Restore",
    title: "A snapshot can be put back into the VM it was taken from.",
  },
  { key: "expose_port", label: "Ports", title: "A port inside a VM can be given an address." },
  {
    key: "host_bound_secrets",
    label: "Secrets",
    title: "The backend can keep secrets outside the VM.",
  },
  {
    key: "desktop_stream",
    label: "Desktop",
    title: "The backend can stream a VM's desktop.",
  },
];

/** The capabilities a profile has, as short chips in a fixed order. */
export function sandboxCapabilityChips(
  caps: SandboxCapabilities,
): readonly { readonly key: string; readonly label: string; readonly title: string }[] {
  const snapshot = caps.snapshot || caps.snapshot_restore;
  return CAPABILITY_CHIPS.filter((chip) => (chip.key === "snapshot" ? snapshot : caps[chip.key]));
}

/** The size of a VM in a few words; empty when the provider reported none. */
export function formatSandboxResources(
  instance: Pick<SandboxInstance, "vcpu" | "memory_mib" | "disk_gib">,
): string {
  const parts: string[] = [];
  if (instance.vcpu !== null) {
    parts.push(`${instance.vcpu} vCPU`);
  }
  if (instance.memory_mib !== null) {
    const gib = instance.memory_mib / 1024;
    parts.push(
      instance.memory_mib >= 1024
        ? `${Number.isInteger(gib) ? gib : gib.toFixed(1)} GiB RAM`
        : `${instance.memory_mib} MiB RAM`,
    );
  }
  if (instance.disk_gib !== null) {
    parts.push(`${instance.disk_gib} GiB disk`);
  }
  return parts.join(" · ");
}

/** How long ago something happened, such as `5m ago`; empty when the time is unknown. */
export function formatSandboxAge(thenSecs: number | null | undefined, nowSecs: number): string {
  if (thenSecs === null || thenSecs === undefined || !Number.isFinite(thenSecs) || thenSecs <= 0) {
    return "";
  }
  const delta = Math.max(0, Math.floor(nowSecs - thenSecs));
  if (delta < 45) {
    return "just now";
  }
  if (delta < 3600) {
    return `${Math.max(1, Math.round(delta / 60))}m ago`;
  }
  if (delta < 86_400) {
    return `${Math.round(delta / 3600)}h ago`;
  }
  return `${Math.round(delta / 86_400)}d ago`;
}

/** Why a port number is refused; null when it can be exposed. */
export function validateSandboxPort(raw: string, kind: string): string | null {
  const trimmed = raw.trim();
  if (!/^\d{1,5}$/.test(trimmed)) {
    return "Enter a port between 1 and 65535.";
  }
  const port = Number(trimmed);
  if (port < 1 || port > 65_535) {
    return "Enter a port between 1 and 65535.";
  }
  const fixed = sandboxFixedExposePort(kind);
  if (fixed !== null && port !== fixed) {
    return `${sandboxProviderTitle(kind)} can only expose port ${fixed}.`;
  }
  return null;
}

/** Why a VM, fork or snapshot name is refused; null when it is empty (the daemon then picks one) or acceptable. */
export function validateSandboxVmName(raw: string): string | null {
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return null;
  }
  if (
    trimmed.length > 128 ||
    trimmed.includes("..") ||
    !/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(trimmed)
  ) {
    return "Use letters, digits, '.', '_' and '-', starting with a letter or digit.";
  }
  return null;
}

/** Why a snapshot id is refused; null when it can be restored from. */
export function validateSandboxSnapshotId(raw: string): string | null {
  if (raw.trim().length === 0) {
    return "Enter the id of the snapshot to restore.";
  }
  return validateSandboxVmName(raw) === null
    ? null
    : "A snapshot id holds only letters, digits, '.', '_' and '-'.";
}

export interface SandboxErrorText {
  /** One plain sentence. Never the provider's raw answer. */
  readonly message: string;
  /** What to do about it; empty when the daemon gave no advice. */
  readonly hint: string;
  /** The profile or VM is in use, or the request collides with another one. */
  readonly conflict: boolean;
  /** The technical line behind the sentence, such as the HTTP status the provider answered with; shown on request. */
  readonly detail?: string;
  /** Why the provider call failed, when the daemon's words tell. */
  readonly failure?: SandboxFailureKind;
  /** False when the daemon may have done the work without saying so, as after a request that gave up waiting. */
  readonly definite?: boolean;
}

function stringField(source: object, key: string): string {
  const value: unknown = (source as Record<string, unknown>)[key];
  return typeof value === "string" ? value.trim() : "";
}

function numberField(source: object, key: string): number {
  const value: unknown = (source as Record<string, unknown>)[key];
  return typeof value === "number" ? value : 0;
}

/**
 * Turns a failed sandbox request into what to show: the daemon's message and its hint.
 *
 * A 404 or 405 with no error body comes from a daemon that predates sandboxes, which gets its own explanation.
 */
export function describeSandboxError(err: unknown, fallback: string): SandboxErrorText {
  if (typeof err !== "object" || err === null) {
    return { message: fallback, hint: "", conflict: false, definite: false };
  }
  const status = numberField(err, "status");
  const code = stringField(err, "code");
  const message = stringField(err, "message");
  const hint = stringField(err, "hint");
  if ((status === 404 || status === 405) && code === "E_INTERNAL") {
    return {
      message: "This helmroomd daemon is from a build without MicroVM sandboxes.",
      hint: "Update and restart helmroomd, then try again.",
      conflict: false,
    };
  }
  const { lead, detail } = splitSandboxProviderMessage(message);
  return {
    message: lead.length > 0 ? lead : fallback,
    // why: the client fills in this stock advice when the daemon sent none, and it would mislead here
    hint: hint === "Check daemon connectivity in Settings." ? "" : hint,
    conflict: status === 409,
    ...(detail.length > 0 ? { detail } : {}),
    failure: sandboxFailureKind(message),
    // why: no answer (0) and a request that gave up waiting (504) say nothing about what the daemon did; any other status is its answer
    definite: status !== 0 && status !== 504,
  };
}

const COMMON_EXTRA_CONFIG_KEYS: readonly string[] = [
  "workspace_dir",
  "state_dir",
  "upload_cli",
  SANDBOX_GUEST_HOME_DIR_KEY,
  SANDBOX_SYNC_CLI_LOGINS_KEY,
  SANDBOX_SYNC_CLI_PROVIDERS_KEY,
];

const KIND_EXTRA_CONFIG_KEYS: Record<SandboxKind, readonly string[]> = {
  local: [],
  rackbay: ["cpu"],
  boxd: ["region", "cli_timeout_secs"],
  boat: ["type"],
  e2b: ["user", "envd_url"],
  daytona: ["toolbox_url"],
  fly_sprites: ["api_version"],
  custom_cli: ["cli_timeout_secs"],
};

/** The driver settings a kind reads from `extra_config_json`. */
export function sandboxExtraConfigKeys(kind: string): readonly string[] {
  if (kind === "local") {
    return [];
  }
  return [...COMMON_EXTRA_CONFIG_KEYS, ...(isSandboxKind(kind) ? KIND_EXTRA_CONFIG_KEYS[kind] : [])];
}

export interface SandboxProfileUsage {
  readonly projects: number;
  readonly captains: number;
  readonly crewmates: number;
  readonly vms: number;
  readonly total: number;
}

/** How many projects, Captains, crewmates and VMs point at a profile. A profile in use cannot be deleted. */
export function countSandboxProfileUsage(
  profileId: string,
  projects: readonly Pick<Project, "sandbox_profile_id">[],
  missions: readonly Pick<Mission, "sandbox_profile_id" | "sandbox_policy">[],
  workers: Iterable<Pick<Worker, "sandbox_profile_id">>,
  instances: readonly Pick<SandboxInstance, "profile_id" | "state">[],
): SandboxProfileUsage {
  const projectCount = projects.filter((p) => p.sandbox_profile_id === profileId).length;
  const captainCount = missions.filter((m) => m.sandbox_profile_id === profileId || m.sandbox_policy?.profile_ids.includes(profileId)).length;
  let crewmateCount = 0;
  for (const w of workers) {
    if (w.sandbox_profile_id === profileId) {
      crewmateCount += 1;
    }
  }
  const vmCount = instances.filter(
    (i) => i.profile_id === profileId && i.state !== "destroyed",
  ).length;
  return {
    projects: projectCount,
    captains: captainCount,
    crewmates: crewmateCount,
    vms: vmCount,
    total: projectCount + captainCount + crewmateCount + vmCount,
  };
}

function plural(count: number, one: string, many: string): string {
  return `${count} ${count === 1 ? one : many}`;
}

/** A profile's usage in a few words, such as `2 Captains · 1 VM`; `Not in use` when nothing points at it. */
export function formatSandboxProfileUsage(usage: SandboxProfileUsage): string {
  const parts: string[] = [];
  if (usage.projects > 0) {
    parts.push(plural(usage.projects, "project", "projects"));
  }
  if (usage.captains > 0) {
    parts.push(plural(usage.captains, "Captain", "Captains"));
  }
  if (usage.crewmates > 0) {
    parts.push(plural(usage.crewmates, "crewmate", "crewmates"));
  }
  if (usage.vms > 0) {
    parts.push(plural(usage.vms, "VM", "VMs"));
  }
  return parts.length > 0 ? parts.join(" · ") : "Not in use";
}

/** One thing that points at a profile: something assigned to it, or a VM it started. */
export interface SandboxProfileUser {
  readonly type: "project" | "captain" | "crewmate" | "vm";
  readonly id: string;
  /** As a person would say it: `Project Atlas API`, `Captain Nova`, `VM vm-41`. */
  readonly label: string;
}

/**
 * Everything that points at a profile, and nothing that does not: projects, Captains and crewmates assigned to
 * it, then the VMs it started. A profile with any of these cannot be deleted.
 */
export function sandboxProfileUsers(
  profileId: string,
  projects: readonly Pick<Project, "id" | "name" | "sandbox_profile_id">[],
  missions: readonly Pick<Mission, "id" | "captain_name" | "sandbox_profile_id" | "sandbox_policy">[],
  workers: Iterable<Pick<Worker, "id" | "name" | "sandbox_profile_id">>,
  instances: readonly Pick<
    SandboxInstance,
    "id" | "profile_id" | "state" | "provider_vm_name" | "provider_vm_id"
  >[],
): readonly SandboxProfileUser[] {
  const all: SandboxProfileUser[] = [];
  for (const p of projects) {
    if (p.sandbox_profile_id === profileId) {
      all.push({ type: "project", id: p.id, label: `Project ${p.name}` });
    }
  }
  for (const m of missions) {
    if (m.sandbox_profile_id === profileId || m.sandbox_policy?.profile_ids.includes(profileId)) {
      all.push({ type: "captain", id: m.id, label: `Captain ${m.captain_name}` });
    }
  }
  for (const w of workers) {
    if (w.sandbox_profile_id === profileId) {
      all.push({ type: "crewmate", id: w.id, label: `Crewmate ${w.name}` });
    }
  }
  for (const i of instances) {
    if (i.profile_id === profileId && i.state !== "destroyed") {
      all.push({ type: "vm", id: i.id, label: `VM ${i.provider_vm_name || i.provider_vm_id}` });
    }
  }
  return all;
}

/**
 * The names of what points at a profile, such as `Captain Nova`, for the notice that says why it cannot be deleted.
 *
 * `more` counts the names left out once `limit` is reached.
 */
export function listSandboxProfileUsers(
  profileId: string,
  projects: readonly Pick<Project, "name" | "sandbox_profile_id">[],
  missions: readonly Pick<Mission, "captain_name" | "sandbox_profile_id" | "sandbox_policy">[],
  workers: Iterable<Pick<Worker, "name" | "sandbox_profile_id">>,
  instances: readonly Pick<
    SandboxInstance,
    "profile_id" | "state" | "provider_vm_name" | "provider_vm_id"
  >[],
  limit = 6,
): { readonly names: readonly string[]; readonly more: number } {
  const all = sandboxProfileUsers(
    profileId,
    projects.map((p, idx) => ({ ...p, id: String(idx) })),
    missions.map((m, idx) => ({ ...m, id: String(idx) })),
    [...workers].map((w, idx) => ({ ...w, id: String(idx) })),
    instances.map((i, idx) => ({ ...i, id: String(idx) })),
  ).map((user) => user.label);
  const shown = Math.max(0, limit);
  return { names: all.slice(0, shown), more: Math.max(0, all.length - shown) };
}

/** An address with the secret parts of its query hidden, for showing on a screen someone else may see. */
export interface MaskedSandboxUrl {
  /** What to draw. The full address is still what Copy and Open use. */
  readonly display: string;
  /** True when something was hidden. */
  readonly masked: boolean;
}

const SECRET_QUERY_NAME = /token|key|secret|sig|auth|pass|code|session|jwt/i;

/** Draws the values of `name=value` pairs that are named like a secret, or long enough to be one, as dots. */
function maskSecretPairs(pairs: string): { readonly shown: string; readonly masked: boolean } {
  let masked = false;
  const shown = pairs
    .split("&")
    .map((pair) => {
      const eq = pair.indexOf("=");
      if (eq === -1) {
        return pair;
      }
      const name = pair.slice(0, eq);
      const value = pair.slice(eq + 1);
      if (value.length > 0 && (SECRET_QUERY_NAME.test(name) || value.length >= 16)) {
        masked = true;
        return `${name}=••••`;
      }
      return pair;
    })
    .join("&");
  return { shown, masked };
}

/**
 * Hides the access token a provider puts in a link.
 *
 * A private port address carries its token as a query value, and some carry it after the `#` or as a password
 * before the host. Each value that is named like a secret, or is long enough to be one, is drawn as dots; the
 * address itself is never changed, so Copy and Open still use the real one.
 */
export function maskSandboxUrl(url: string): MaskedSandboxUrl {
  let masked = false;
  let head = url;
  let query = "";
  let fragment = "";
  const hashAt = head.indexOf("#");
  if (hashAt !== -1) {
    fragment = head.slice(hashAt + 1);
    head = head.slice(0, hashAt);
  }
  const queryAt = head.indexOf("?");
  if (queryAt !== -1) {
    query = head.slice(queryAt + 1);
    head = head.slice(0, queryAt);
  }
  // why: `https://user:password@host` shows the password to anyone looking at the screen
  const userinfo = /^([a-z][a-z0-9+.-]*:\/\/[^/@:]*):[^/@]+@/i.exec(head);
  if (userinfo) {
    head = `${userinfo[1]}:••••@${head.slice(userinfo[0].length)}`;
    masked = true;
  }
  let display = head;
  if (queryAt !== -1) {
    const shown = maskSecretPairs(query);
    masked = masked || shown.masked;
    display += `?${shown.shown}`;
  }
  if (hashAt !== -1) {
    // why: only a fragment written as pairs can be read for names; any other is a place on the page
    const shown = fragment.includes("=") ? maskSecretPairs(fragment) : { shown: fragment, masked: false };
    masked = masked || shown.masked;
    display += `#${shown.shown}`;
  }
  return masked ? { display, masked: true } : { display: url, masked: false };
}

/**
 * The exposed ports of one VM with a new answer added: one row per port, newest answer kept, lowest port first.
 *
 * Exposing a port again replaces its row, so a fresh link is never listed beside the stale one.
 */
export function upsertSandboxExposedPort(
  ports: readonly SandboxExposedPortResponse[],
  next: SandboxExposedPortResponse,
): readonly SandboxExposedPortResponse[] {
  return [...ports.filter((port) => port.port !== next.port), next].sort((a, b) => a.port - b.port);
}

/** The profiles a profile's users can be moved to before it is deleted: every other enabled one. */
export function sandboxMoveTargets(
  profiles: readonly SandboxProfile[],
  fromId: string,
): readonly SandboxProfile[] {
  return profiles.filter((profile) => profile.id !== fromId && profile.enabled);
}

/** A number of seconds in a few words, such as `15 min` or `1 d 6 h`; empty when it is not a positive whole number. */
export function formatSandboxDuration(secs: number | null | undefined): string {
  if (secs === null || secs === undefined || !Number.isInteger(secs) || secs <= 0) {
    return "";
  }
  const days = Math.floor(secs / 86_400);
  const hours = Math.floor((secs % 86_400) / 3600);
  const mins = Math.floor((secs % 3600) / 60);
  const rest = secs % 60;
  const parts: string[] = [];
  if (days > 0) {
    parts.push(`${days} d`);
  }
  if (hours > 0) {
    parts.push(`${hours} h`);
  }
  if (mins > 0) {
    parts.push(`${mins} min`);
  }
  if (rest > 0) {
    parts.push(`${rest} s`);
  }
  return parts.slice(0, 2).join(" ");
}


export function captainPolicy(
  mission: Mission | null,
  profiles: readonly SandboxProfile[],
): MissionSandboxPolicy {
  if (mission?.sandbox_policy) return mission.sandbox_policy;
  const id = mission?.sandbox_profile_id;
  const remote = id && !profiles.some((p) => p.id === id && p.kind === "local");
  return {
    mode: !id ? "inherit" : remote ? "on" : "off",
    profile_ids: remote ? [id] : [],
    scope: "captain_and_crew",
    routing: "failover_order",
    max_parallel: null,
    fallback: "fail_closed",
  };
}

export function movePoolProfile(
  policy: MissionSandboxPolicy,
  from: string,
  to: SandboxProfile | null,
): MissionSandboxPolicy {
  const ids = new Set(
    policy.profile_ids.flatMap((id) => (id !== from ? [id] : to && to.kind !== "local" ? [to.id] : [])),
  );
  return ids.size
    ? { ...policy, profile_ids: [...ids] }
    : { ...captainPolicy(null, []), mode: to ? "off" : "inherit" };
}
