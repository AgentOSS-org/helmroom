// Setting up a sandbox with little typing: which providers to offer, what the host already has for each, the
// few choices each one needs, and the requests those choices turn into. Everything here is a pure function.

import {
  PROVIDER_PLANS,
  type CreateSandboxProfileRequest,
  type Mission,
  type ProbeSandboxPreviewRequest,
  type Project,
  type ProviderAccount,
  type ProviderPlan,
  type SandboxCliLoginAccount,
  type SandboxCliLoginStatus,
  type SandboxCliLogins,
  type SandboxDetectResponse,
  type SandboxKind,
  type SandboxKindInfo,
  type SandboxProfile,
  type SandboxProviderDetection,
  type Worker,
} from "../api/types";
import {
  SANDBOX_CLI_LOGIN_PROVIDERS,
  SANDBOX_CLI_LOGIN_SYNC_OFF,
  SANDBOX_CUSTOM_CLI_PREFIX,
  SANDBOX_NAME_MAX_CHARS,
  SANDBOX_PROVIDER_TITLES,
  buildCreateSandboxProfileRequest,
  emptySandboxProfileForm,
  formatSandboxDuration,
  parseSandboxNumberField,
  readSandboxNativeSettings,
  sandboxCapabilitiesForKind,
  sandboxCapabilityChips,
  sandboxCliLoginSyncAllows,
  sandboxCredentialNoun,
  sandboxKindFields,
  sandboxKindNeedsSecret,
  sandboxProfileLabel,
  sandboxProfileNamedAfterProvider,
  sandboxProviderTitle,
  sandboxRackbayCpuClass,
  sandboxSecretIntent,
  validateSandboxProfileForm,
  type SandboxCliLoginSync,
  type SandboxProfileFormErrors,
  type SandboxProfileFormField,
  type SandboxProfileFormValues,
} from "./sandboxes";

// why: these began here and moved beside the labels they belong with; everything that imported them from here still can
export {
  sandboxCredentialNoun,
  sandboxKindNeedsSecret,
  sandboxProfileNamedAfterProvider,
  sandboxProviderTitle,
};

export interface SandboxProviderCard {
  readonly kind: SandboxKind;
  /** The name people know the provider by. It is also the name a new profile gets. */
  readonly title: string;
  /** One line on what the provider is. Text between backticks is a command or a name to show as code. */
  readonly tagline: string;
  /** `primary` providers fill the gallery; `utility` kinds sit in the slim row under it. */
  readonly group: "primary" | "utility";
}

export const SANDBOX_PROVIDER_CARDS: readonly SandboxProviderCard[] = [
  {
    kind: "boat",
    title: SANDBOX_PROVIDER_TITLES.boat,
    tagline: "Ubuntu MicroVMs with fast resume, fork & preview URLs.",
    group: "primary",
  },
  {
    kind: "boxd",
    title: SANDBOX_PROVIDER_TITLES.boxd,
    tagline: "Cloud MicroVMs via your local `boxd` CLI.",
    group: "primary",
  },
  {
    kind: "e2b",
    title: SANDBOX_PROVIDER_TITLES.e2b,
    tagline: "Fast cloud sandboxes for AI code execution.",
    group: "primary",
  },
  {
    kind: "daytona",
    title: SANDBOX_PROVIDER_TITLES.daytona,
    tagline: "Stateful cloud & self-hosted dev sandboxes.",
    group: "primary",
  },
  {
    kind: "fly_sprites",
    title: SANDBOX_PROVIDER_TITLES.fly_sprites,
    tagline: "Auto-sleeping MicroVMs on Fly.io.",
    group: "primary",
  },
  {
    kind: "rackbay",
    title: SANDBOX_PROVIDER_TITLES.rackbay,
    tagline: "Self-hosted MicroVM rack on your hardware.",
    group: "primary",
  },
  {
    kind: "custom_cli",
    title: SANDBOX_PROVIDER_TITLES.custom_cli,
    tagline: "Bring your own driver program.",
    group: "utility",
  },
  {
    kind: "local",
    title: SANDBOX_PROVIDER_TITLES.local,
    tagline: "Keep chosen agents out of a sandbox their project uses.",
    group: "utility",
  },
];

/**
 * The cards of one group, in the order they are shown.
 *
 * A provider the host is already set up for comes first, so the quickest start is the first thing on the page;
 * the others keep their usual order behind it.
 */
export function sandboxProviderCards(
  group: "primary" | "utility",
  detect: SandboxDetectResponse | null = null,
): readonly SandboxProviderCard[] {
  const cards = SANDBOX_PROVIDER_CARDS.filter((card) => card.group === group);
  if (group !== "primary" || detect === null) {
    return cards;
  }
  const ready = (card: SandboxProviderCard) =>
    sandboxReadyBadge(findSandboxDetection(detect, card.kind)) !== null;
  return [...cards.filter(ready), ...cards.filter((card) => !ready(card))];
}

const PROFILE_BASE_NAMES: Record<SandboxKind, string> = {
  local: "This machine",
  rackbay: "Rackbay",
  boxd: "boxd.sh",
  boat: "boat.dev",
  e2b: "E2B",
  daytona: "Daytona",
  fly_sprites: "Fly Sprites",
  custom_cli: "Custom CLI",
};

/** The file name of a driver program without its folder and without a Windows ending. */
export function sandboxCliDisplayName(cliCommand: string): string {
  const fileName = cliCommand.trim().split(/[/\\]/).pop() ?? "";
  return fileName.replace(/\.(exe|cmd)$/, "");
}

/** What a new profile of a kind is called before a number is added. A custom driver is called by its program. */
export function sandboxProfileBaseName(kind: SandboxKind, cliCommand = ""): string {
  if (kind === "custom_cli") {
    const program = sandboxCliDisplayName(cliCommand);
    return program.length > 0 ? program : PROFILE_BASE_NAMES.custom_cli;
  }
  return PROFILE_BASE_NAMES[kind];
}

function clipToChars(raw: string, max: number): string {
  const chars = [...raw];
  return chars.length <= max ? raw : chars.slice(0, max).join("").trimEnd();
}

/**
 * The first free name: `base`, then `base 2`, `base 3` and so on.
 *
 * Names are compared the way the daemon does, ignoring upper and lower case, and the result never passes the
 * length limit of a profile name.
 */
export function nextSandboxProfileName(base: string, existingNames: readonly string[]): string {
  const taken = new Set(existingNames.map((name) => name.trim().toLowerCase()));
  const first = clipToChars(base.trim(), SANDBOX_NAME_MAX_CHARS);
  if (!taken.has(first.toLowerCase())) {
    return first;
  }
  for (let n = 2; n <= taken.size + 2; n += 1) {
    const suffix = ` ${n}`;
    const candidate = `${clipToChars(first, SANDBOX_NAME_MAX_CHARS - suffix.length)}${suffix}`;
    if (!taken.has(candidate.toLowerCase())) {
      return candidate;
    }
  }
  return first;
}

/** The name a new profile gets when the person does not type one. */
export function autoSandboxProfileName(
  kind: SandboxKind,
  cliCommand: string,
  profiles: readonly Pick<SandboxProfile, "name">[],
): string {
  return nextSandboxProfileName(
    sandboxProfileBaseName(kind, cliCommand),
    profiles.map((profile) => profile.name),
  );
}

export type SandboxBoatMachineType = "small" | "default" | "large" | "xlarge";

export interface SandboxBoatSize {
  readonly type: SandboxBoatMachineType;
  readonly label: string;
  readonly vcpu: number;
  readonly memoryGb: number;
  /** As on the size card: `4 vCPU · 8 GB`. */
  readonly spec: string;
}

// why: these are the machine types of the boat driver, smallest first, so a card can never name a size the driver refuses
export const SANDBOX_BOAT_SIZES: readonly SandboxBoatSize[] = [
  { type: "small", label: "Small", vcpu: 2, memoryGb: 4, spec: "2 vCPU · 4 GB" },
  { type: "default", label: "Default", vcpu: 4, memoryGb: 8, spec: "4 vCPU · 8 GB" },
  { type: "large", label: "Large", vcpu: 8, memoryGb: 16, spec: "8 vCPU · 16 GB" },
  { type: "xlarge", label: "XLarge", vcpu: 16, memoryGb: 32, spec: "16 vCPU · 32 GB" },
];

export const SANDBOX_BOAT_DEFAULT_TYPE: SandboxBoatMachineType = "default";

/**
 * The boat machine size a profile ends up with, or null when boat's own default applies or the stored type is
 * not one this console knows.
 *
 * Follows the driver: an explicit `type` wins, else the smallest size that holds the profile's vCPU and memory.
 */
export function resolveSandboxBoatSize(
  profile: Pick<SandboxProfileFormValues, "extraConfigJson" | "vcpu" | "memoryMib">,
): SandboxBoatSize | null {
  const forced = readSandboxNativeSettings(profile.extraConfigJson).boatType;
  if (forced.length > 0) {
    return SANDBOX_BOAT_SIZES.find((size) => size.type === forced) ?? null;
  }
  const vcpu = parseSandboxNumberField(profile.vcpu);
  const memory = parseSandboxNumberField(profile.memoryMib);
  if (vcpu === null && memory === null) {
    return null;
  }
  const wantVcpu = vcpu === null || Number.isNaN(vcpu) ? 0 : vcpu;
  const wantMemory = memory === null || Number.isNaN(memory) ? 0 : memory;
  return (
    SANDBOX_BOAT_SIZES.find(
      (size) => wantVcpu <= size.vcpu && wantMemory <= size.memoryGb * 1024,
    ) ??
    SANDBOX_BOAT_SIZES[SANDBOX_BOAT_SIZES.length - 1] ??
    null
  );
}

export interface SandboxDurationPreset {
  /** null is the choice that sets no time. */
  readonly secs: number | null;
  readonly label: string;
}

export type SandboxDurationPresetId =
  | "boat_auto_stop"
  | "e2b_lifetime"
  | "e2b_idle_pause"
  | "daytona_auto_stop"
  | "sprites_idle"
  | "idle_pause"
  | "ttl"
  | "cli_timeout";

const HOUR = 3600;

const DURATION_PRESETS: Record<SandboxDurationPresetId, readonly SandboxDurationPreset[]> = {
  boat_auto_stop: [
    { secs: null, label: "Never" },
    { secs: HOUR, label: "1h" },
    { secs: 4 * HOUR, label: "4h" },
    { secs: 24 * HOUR, label: "24h" },
  ],
  // why: E2B always ends a sandbox at some point, so there is no choice here that means "never"
  e2b_lifetime: [
    { secs: HOUR, label: "1h" },
    { secs: 4 * HOUR, label: "4h" },
    { secs: 24 * HOUR, label: "24h" },
  ],
  // why: E2B has one timer, and an idle pause takes it over from the lifetime, so the choice that sets no time is "off"
  e2b_idle_pause: [
    { secs: null, label: "Off" },
    { secs: 15 * 60, label: "15m" },
    { secs: HOUR, label: "1h" },
    { secs: 4 * HOUR, label: "4h" },
  ],
  // why: a profile cannot ask Daytona to never stop a sandbox, so the choice that sets no time says whose default applies
  daytona_auto_stop: [
    { secs: 15 * 60, label: "15m" },
    { secs: HOUR, label: "1h" },
    { secs: 4 * HOUR, label: "4h" },
    { secs: null, label: "Daytona default" },
  ],
  // why: a sprite always sleeps when idle, so the choice that sets no time leaves how soon to Sprites
  sprites_idle: [
    { secs: null, label: "Sprites default" },
    { secs: 5 * 60, label: "5m" },
    { secs: 15 * 60, label: "15m" },
    { secs: HOUR, label: "1h" },
  ],
  idle_pause: [
    { secs: null, label: "Provider default" },
    { secs: 15 * 60, label: "15m" },
    { secs: HOUR, label: "1h" },
    { secs: 4 * HOUR, label: "4h" },
  ],
  ttl: [
    { secs: null, label: "Never" },
    { secs: HOUR, label: "1h" },
    { secs: 24 * HOUR, label: "24h" },
    { secs: 7 * 24 * HOUR, label: "7d" },
  ],
  // why: one minute is the driver's own limit for a call, so that choice stores nothing
  cli_timeout: [
    { secs: null, label: "60s" },
    { secs: 120, label: "2m" },
    { secs: 300, label: "5m" },
    { secs: 900, label: "15m" },
  ],
};

/**
 * The choices of a duration control, with the stored value added when it is none of them.
 *
 * A profile written by hand or by the CLI can hold any number of seconds; it is shown as one more choice, so
 * opening the form never hides or changes it.
 */
export function sandboxDurationPresets(
  id: SandboxDurationPresetId,
  currentField = "",
): readonly SandboxDurationPreset[] {
  const presets = DURATION_PRESETS[id];
  const current = parseSandboxNumberField(currentField);
  if (current === null || Number.isNaN(current) || presets.some((p) => p.secs === current)) {
    return presets;
  }
  return [...presets, { secs: current, label: formatSandboxDuration(current) || `${current} s` }];
}

/** True when a form field holds the seconds of a preset. An empty field matches the choice that sets no time. */
export function sandboxDurationSelected(preset: SandboxDurationPreset, field: string): boolean {
  const current = parseSandboxNumberField(field);
  return preset.secs === null ? current === null : current === preset.secs;
}

/** The text a form field gets when a preset is chosen. */
export function sandboxDurationField(preset: SandboxDurationPreset): string {
  return preset.secs === null ? "" : String(preset.secs);
}

/** The size and time settings of a profile, each true when the kind's driver passes it on to the provider. */
export interface SandboxKindSettings {
  readonly image: boolean;
  readonly vcpu: boolean;
  readonly memory: boolean;
  readonly disk: boolean;
  readonly idlePause: boolean;
  readonly ttl: boolean;
}

const NO_KIND_SETTINGS: SandboxKindSettings = {
  image: false,
  vcpu: false,
  memory: false,
  disk: false,
  idlePause: false,
  ttl: false,
};

const ALL_KIND_SETTINGS: SandboxKindSettings = {
  image: true,
  vcpu: true,
  memory: true,
  disk: true,
  idlePause: true,
  ttl: true,
};

/**
 * Which of a profile's size and time settings its driver uses.
 *
 * A form has a control for each of these and for nothing else, and a card lists only these, so every setting a
 * provider hears about can be changed and none is offered that it never hears about. Sprites takes an image, a
 * size and an idle time only from a profile held to Sprites 2, which is why the driver settings are read too.
 */
export function sandboxKindSettings(kind: string, extraConfigJson = ""): SandboxKindSettings {
  switch (kind) {
    case "rackbay":
    case "daytona":
    case "custom_cli":
      return ALL_KIND_SETTINGS;
    case "boxd":
    case "e2b":
      return { ...ALL_KIND_SETTINGS, disk: false };
    case "boat":
      // why: boat turns vCPU and memory into one of its machine sizes, and has neither a disk size nor an idle pause to set
      return { ...ALL_KIND_SETTINGS, disk: false, idlePause: false };
    case "fly_sprites":
      return readSandboxNativeSettings(extraConfigJson).spritesApiVersion === "2"
        ? { ...ALL_KIND_SETTINGS, ttl: false }
        : NO_KIND_SETTINGS;
    default:
      return NO_KIND_SETTINGS;
  }
}

/** What the host reported for one kind; null while nothing is known, as on a daemon that cannot look. */
export function findSandboxDetection(
  detect: SandboxDetectResponse | null | undefined,
  kind: string,
): SandboxProviderDetection | null {
  return detect?.providers.find((provider) => provider.kind === kind) ?? null;
}

export interface SandboxReadyBadge {
  readonly label: string;
  readonly title: string;
}

/**
 * The green badge on a provider card: what on this host makes the provider usable with nothing typed.
 *
 * null when the host has nothing for the kind or was never looked at.
 */
export function sandboxReadyBadge(
  detection: SandboxProviderDetection | null,
): SandboxReadyBadge | null {
  if (!detection) {
    return null;
  }
  if (detection.kind === "custom_cli") {
    const count = detection.discovered_clis.length;
    if (count === 0) {
      return null;
    }
    return {
      label: count === 1 ? "1 driver found" : `${count} drivers found`,
      title: detection.discovered_clis.join(", "),
    };
  }
  if (detection.kind === "boxd") {
    // why: boxd runs through its program, so a token alone does not make this host ready for it
    return detection.cli_installed
      ? {
          label: "boxd CLI ready",
          title: "The boxd program is on the daemon's PATH. Helmroom uses its sign-in.",
        }
      : null;
  }
  return detection.auth_env_present && detection.auth_env_var
    ? {
        label: `${detection.auth_env_var} ready`,
        title: `The daemon was started with ${detection.auth_env_var} set. Its value never leaves the daemon.`,
      }
    : null;
}

export type SandboxCredentialSource = "typed" | "stored" | "env" | "missing" | "unknown" | "none";

/**
 * Where the credential of the form comes from when the provider is reached.
 *
 * `env` means the daemon's own variable was seen; `unknown` means nothing is typed or stored and the host could
 * not tell whether the variable is set, as with a variable name of the person's own choosing.
 */
export function sandboxCredentialSource(
  form: Pick<
    SandboxProfileFormValues,
    "kind" | "secretValue" | "clearSecret" | "authEnvVar"
  >,
  detection: SandboxProviderDetection | null,
  hasStoredSecret = false,
): SandboxCredentialSource {
  if (form.kind === "local") {
    return "none";
  }
  const intent = sandboxSecretIntent(form, hasStoredSecret);
  if (intent === "set") {
    return "typed";
  }
  if (hasStoredSecret && intent === "keep") {
    return "stored";
  }
  const ownVariable = form.authEnvVar.trim();
  if (!detection || (ownVariable.length > 0 && ownVariable !== detection.auth_env_var)) {
    return "unknown";
  }
  return detection.auth_env_present ? "env" : "missing";
}

/** The form a provider starts with: its defaults, and whatever the host already has filled in. */
export function newSandboxProviderForm(
  kind: SandboxKind,
  detection: SandboxProviderDetection | null = null,
): SandboxProfileFormValues {
  const form = emptySandboxProfileForm(kind);
  if (kind === "boat") {
    return { ...form, extraConfigJson: JSON.stringify({ type: SANDBOX_BOAT_DEFAULT_TYPE }) };
  }
  if (kind === "custom_cli" && detection?.discovered_clis.length === 1) {
    // why: with one driver installed there is nothing to choose, so it is already picked
    return { ...form, cliCommand: detection.discovered_clis[0] ?? "" };
  }
  return form;
}

/** The form with the name it will be saved under: the typed one, or the next free name for its kind. */
export function withSandboxProfileName(
  form: SandboxProfileFormValues,
  profiles: readonly Pick<SandboxProfile, "name">[],
): SandboxProfileFormValues {
  return form.name.trim().length > 0
    ? form
    : { ...form, name: autoSandboxProfileName(form.kind, form.cliCommand, profiles) };
}

export interface SandboxConnectCheck {
  readonly errors: SandboxProfileFormErrors;
  /** True when nothing stands in the way of sending the request. */
  readonly ok: boolean;
}

/**
 * Checks a quick-connect form before anything is sent.
 *
 * On top of the daemon's own rules, a connection that is about to be tested needs a credential the daemon can
 * find: one that was typed, one that is stored, or its environment variable. Saving without a test does not, so
 * a profile can be prepared before its token exists.
 */
export function checkSandboxConnectForm(
  form: SandboxProfileFormValues,
  options: {
    readonly kinds?: readonly SandboxKindInfo[];
    readonly profiles?: readonly Pick<SandboxProfile, "name">[];
    readonly detection?: SandboxProviderDetection | null;
    readonly hasStoredSecret?: boolean;
    /** The form changes a saved profile, which keeps its own name: an empty name is a mistake, not a request for a new one. */
    readonly editing?: boolean;
    /** The provider will be reached with these settings. */
    readonly testing: boolean;
  },
): SandboxConnectCheck {
  const named = options.editing ? form : withSandboxProfileName(form, options.profiles ?? []);
  const errors: SandboxProfileFormErrors = { ...validateSandboxProfileForm(named, options.kinds) };
  const source = sandboxCredentialSource(
    form,
    options.detection ?? null,
    options.hasStoredSecret ?? false,
  );
  if (
    options.testing &&
    !errors.secretValue &&
    source === "missing" &&
    sandboxKindNeedsSecret(form.kind)
  ) {
    const variable = options.detection?.auth_env_var ?? "";
    const noun = sandboxCredentialNoun(form.kind);
    // why: with the stored credential set to be removed there is no box to type in, so the way out named first is to keep it
    const act =
      options.hasStoredSecret && form.clearSecret
        ? `A test needs a credential. Keep the stored ${noun}`
        : `Enter the ${noun}`;
    errors.secretValue = variable
      ? `${act}, or start the daemon with ${variable} set.`
      : `${act}.`;
  }
  return { errors, ok: Object.keys(errors).length === 0 };
}

/**
 * The body that creates a profile from the quick-connect form.
 *
 * `verify` asks the daemon to reach the provider first and save nothing unless it answered. A local profile has
 * no provider, so it is never verified.
 */
export function buildSandboxConnectRequest(
  form: SandboxProfileFormValues,
  options: {
    readonly kinds?: readonly SandboxKindInfo[];
    readonly profiles?: readonly Pick<SandboxProfile, "name">[];
    readonly verify: boolean;
  },
): CreateSandboxProfileRequest {
  const body = buildCreateSandboxProfileRequest(
    withSandboxProfileName(form, options.profiles ?? []),
    options.kinds,
  );
  return options.verify && form.kind !== "local" ? { ...body, verify_on_create: true } : body;
}

/**
 * The body that checks the form's settings without saving them.
 *
 * For an edit it names the profile, so the daemon uses the stored credential when none was typed, and says so
 * when the edit removes that credential.
 */
export function buildSandboxProbePreviewRequest(
  form: SandboxProfileFormValues,
  editing: Pick<SandboxProfile, "id" | "kind" | "has_secret"> | null,
  kinds: readonly SandboxKindInfo[] = [],
): ProbeSandboxPreviewRequest {
  const kind = editing?.kind ?? form.kind;
  const fields = sandboxKindFields(kind, kinds);
  const endpoint = fields.endpointUrl ? form.endpointUrl.trim() : "";
  const cli = fields.cliCommand ? form.cliCommand.trim() : "";
  const secret = fields.provider ? form.secretValue.trim() : "";
  const variable = fields.provider ? form.authEnvVar.trim() : "";
  const extra = fields.provider ? form.extraConfigJson.trim() : "";
  const clearing = editing !== null && sandboxSecretIntent(form, editing.has_secret) === "clear";
  return {
    kind,
    ...(endpoint ? { endpoint_url: endpoint } : {}),
    ...(secret ? { secret_value: secret } : {}),
    ...(variable ? { auth_env_var: variable } : {}),
    ...(cli ? { cli_command: cli } : {}),
    ...(extra ? { extra_config_json: extra } : {}),
    ...(editing ? { existing_profile_id: editing.id } : {}),
    ...(clearing ? { clear_secret: true } : {}),
  };
}

// why: these are the only variables of an account that the daemon passes into a VM; a sign-in kept in a folder on the host never leaves it
export const SANDBOX_FORWARDED_ACCOUNT_ENV_VARS: readonly string[] = [
  "ANTHROPIC_API_KEY",
  "ANTHROPIC_AUTH_TOKEN",
  "CLAUDE_CODE_OAUTH_TOKEN",
  "OPENAI_API_KEY",
  "CODEX_API_KEY",
  "GEMINI_API_KEY",
  "GOOGLE_API_KEY",
  "XAI_API_KEY",
  "OPENCODE_API_KEY",
  "OPENROUTER_API_KEY",
];

type AccountAuthFacts = Pick<ProviderAccount, "enabled" | "env_var_name" | "has_secret">;
// why: the id ties an account to what the daemon found out about its CLI login; an account without one is judged by how it signs in alone
type ProviderAccountFacts = AccountAuthFacts &
  Pick<ProviderAccount, "provider"> & { readonly id?: string | undefined };

/** True when an account hands its agent a key or token that the daemon passes into a VM. */
export function accountWorksInSandbox(account: AccountAuthFacts): boolean {
  return (
    account.enabled &&
    account.has_secret &&
    SANDBOX_FORWARDED_ACCOUNT_ENV_VARS.includes(account.env_var_name.trim())
  );
}

/**
 * How one provider's accounts fare inside a VM.
 *
 * `host_only` is a sign-in kept in a folder on this machine. `local_daemon` is a sign-in kept by a daemon on this
 * machine, which leaves nothing to copy. `login_not_copied` is a profile that copies CLI logins, and a login it
 * cannot copy. `unsupported_env` is a stored token under a variable name the daemon does not pass into a VM.
 * `missing` is a provider an agent needs with no account at all.
 */
export type SandboxProviderReadinessState =
  | "ready"
  | "host_only"
  | "local_daemon"
  | "login_not_copied"
  | "unsupported_env"
  | "missing";

export interface SandboxProviderReadiness {
  readonly provider: ProviderPlan;
  /** The provider's name, such as `Claude`. */
  readonly label: string;
  readonly state: SandboxProviderReadinessState;
  /** What follows the name: `ready for MicroVMs`, `signed in on this machine only`. Backticks mark a name to show as code. */
  readonly status: string;
  /** What to do about it; empty when nothing needs doing. Backticks mark a command. */
  readonly fix: string;
  /** True when the agents this was asked about run on this provider. */
  readonly needed: boolean;
  /** Set when the provider is ready because the profile copies its CLI login into the VM. */
  readonly via?: "cli_login_sync";
  /** Set when turning CLI login sync on for the profile would let accounts of this provider sign in that cannot now. */
  readonly syncWouldHelp?: true;
}

export type SandboxAccountReadinessState = "ready" | "needs_attention" | "no_accounts";

export interface SandboxAccountReadiness {
  readonly state: SandboxAccountReadinessState;
  /** Enabled accounts that carry a key or token a VM receives. */
  readonly readyCount: number;
  /** Enabled accounts that do not. */
  readonly hostOnlyCount: number;
  /** Every provider that has an enabled account or that an agent needs, in the usual order. */
  readonly providers: readonly SandboxProviderReadiness[];
  /** The providers standing in the way: the needed ones when any were named, else every one that is not ready. */
  readonly blocked: readonly SandboxProviderReadiness[];
}

/** What to say when no account is connected at all. */
export const SANDBOX_NO_ACCOUNTS_TEXT = "No agent accounts connected yet";

function providerPlanLabel(provider: ProviderPlan): string {
  return PROVIDER_PLANS.find((plan) => plan.id === provider)?.label ?? provider;
}

/**
 * True when the console's own connect dialog can give a VM a credential for this provider.
 *
 * Claude takes a setup token, and OpenCode, OpenCode Go and OpenRouter a key; the daemon passes each into a VM.
 * Codex, Gemini and Grok are signed in through their CLI on this machine, so one more account from that dialog
 * would be one more that a VM cannot use.
 */
export function sandboxAccountConnectHelps(provider: ProviderPlan): boolean {
  switch (provider) {
    case "claude":
    case "opencode":
    case "opencode-go":
    case "openrouter":
      return true;
    case "codex":
    case "gemini":
    case "grok":
      return false;
  }
}

/** A provider's name with its article: `a Claude`, `an OpenRouter`. */
export function sandboxProviderWithArticle(label: string): string {
  return `${/^[aeiou]/i.test(label) ? "an" : "a"} ${label}`;
}

/** The program an agent of the provider runs, in a VM as on this machine. */
function providerCliName(provider: ProviderPlan): string {
  switch (provider) {
    case "claude":
      return "claude";
    case "codex":
      return "codex";
    case "gemini":
      return "agy";
    case "grok":
      return "grok";
    case "opencode":
    case "opencode-go":
      return "opencode";
    case "openrouter":
      return "pi";
  }
}

/** What turns CLI login sync on, as the profile form names it. */
export const SANDBOX_CLI_LOGIN_SYNC_LABEL = "Sync local CLI logins into VMs";

/** What the switch says it does, under its name. Backticks mark a name to show as code. */
export const SANDBOX_CLI_LOGIN_SYNC_HELP =
  "Copies your local CLI login file (`auth.json` / `.credentials.json`, mode `0600`) one-way into VMs on this profile so Codex, Claude, and Grok subscriptions work automatically for every Captain and crewmate — never synced back to your machine.";

/** The name of a provider on its CLI login chip. Gemini's says which of its two programs has a login file. */
export function sandboxCliLoginProviderLabel(provider: ProviderPlan): string {
  return provider === "gemini" ? "Gemini CLI" : providerPlanLabel(provider);
}

/** The variable a VM is given a provider's token as, for the providers whose token is stored under a name. */
const SANDBOX_TOKEN_VARIABLE: Partial<Record<ProviderPlan, string>> = {
  codex: "OPENAI_API_KEY",
  grok: "XAI_API_KEY",
  opencode: "OPENCODE_API_KEY",
  "opencode-go": "OPENCODE_API_KEY",
  openrouter: "OPENROUTER_API_KEY",
};

/** What is known about copying local CLI logins into the VMs some accounts are judged for. */
export interface SandboxCliLoginFacts {
  /** The CLI login sync of the profile those VMs belong to. Left out, nothing is copied. */
  readonly sync?: SandboxCliLoginSync | undefined;
  /** What the daemon found on this machine for each provider. Left out while that is not known. */
  readonly logins?: SandboxCliLogins | null | undefined;
}

/** One provider's share of those facts. */
interface ProviderLoginFacts {
  /** The profile copies the CLI login of this provider. */
  readonly on: boolean;
  /** The profile copies CLI logins, and leaves this provider out. */
  readonly excluded: boolean;
  readonly status: SandboxCliLoginStatus | undefined;
}

const NO_LOGIN_FACTS: ProviderLoginFacts = { on: false, excluded: false, status: undefined };

function providerLoginFacts(provider: ProviderPlan, facts: SandboxCliLoginFacts): ProviderLoginFacts {
  const sync = facts.sync ?? SANDBOX_CLI_LOGIN_SYNC_OFF;
  const on = sandboxCliLoginSyncAllows(sync, provider);
  return {
    on,
    excluded: sync.enabled && !on && SANDBOX_CLI_LOGIN_PROVIDERS.includes(provider),
    status: facts.logins?.[provider],
  };
}

/**
 * How CLI login sync could let a provider sign in that cannot now: the profile has it `off`, or has it on and
 * leaves the provider out (`excluded`). null when it would change nothing.
 */
type SyncHelp = "off" | "excluded" | null;

/**
 * What to do about a provider whose accounts cannot sign an agent in inside a VM.
 *
 * `scope` words the same advice for every agent of the provider (`its agents`) or for one (`this agent`).
 */
// why: each provider signs in its own way, and the advice has to name a thing Helmroom accepts and the console can do. A Claude or Gemini API key is refused, so neither is ever asked for, and a provider that only signs in on this machine is never answered with "add an account". A login that can be copied is named first, because it needs no new token and no image.
function providerSandboxFix(
  provider: ProviderPlan,
  label: string,
  state: "host_only" | "unsupported_env" | "missing",
  scope: "provider" | "agent",
  help: SyncHelp = null,
): string {
  const run = scope === "agent" ? "run this agent on this machine" : "run its agents on this machine";
  const Run = `${run.charAt(0).toUpperCase()}${run.slice(1)}`;
  const profile = scope === "agent" ? "its sandbox profile" : "the profile";
  let sync = "";
  if (help === "off") {
    sync =
      scope === "agent"
        ? `turn on "${SANDBOX_CLI_LOGIN_SYNC_LABEL}" on ${profile}`
        : `turn on CLI login sync for ${profile}`;
  } else if (help === "excluded") {
    sync = `add ${scope === "agent" ? label : "it"} to the providers whose CLI login ${profile} copies`;
  }
  const Sync = `${sync.charAt(0).toUpperCase()}${sync.slice(1)}`;
  if (provider === "claude") {
    if (sync) {
      return scope === "agent"
        ? `${Sync}, add a Claude setup token (\`claude setup-token\`), or ${run}.`
        : `For Claude, ${sync}, or add a setup token (\`claude setup-token\`).`;
    }
    return scope === "agent"
      ? `Add a Claude setup token (\`claude setup-token\`), or ${run}.`
      : "For Claude, add a setup token (`claude setup-token`).";
  }
  const variable = SANDBOX_TOKEN_VARIABLE[provider];
  if (state === "unsupported_env" && variable) {
    return `Store the token as \`${variable}\`, which a MicroVM is given, or ${run}.`;
  }
  if (!sandboxAccountConnectHelps(provider)) {
    if (sync) {
      return scope === "agent"
        ? `${Sync}, or ${run}.`
        : `${label} signs in through its CLI on this machine. ${Sync}, or ${run}.`;
    }
    const image = `use a VM image where \`${providerCliName(provider)}\` is already signed in`;
    return scope === "agent"
      ? `${Run}, or ${image}.`
      : `${label} signs in through its CLI on this machine, which a MicroVM cannot use. ${Run}, or ${image}.`;
  }
  return scope === "agent"
    ? `Add a transferable token account or ${run}.`
    : `Add ${sandboxProviderWithArticle(label)} account, or ${run}.`;
}

/** What to do about a sign-in a daemon on this machine keeps, which leaves no file to copy. */
function localDaemonFix(provider: ProviderPlan, scope: "provider" | "agent"): string {
  const run = scope === "agent" ? "Run this agent on this machine" : "Run its agents on this machine";
  return `${run}, or use a VM image where \`${providerCliName(provider)}\` is already signed in.`;
}

// why: the daemon lists what it found by how much it says about the provider, and the console leads with the same one
const LOGIN_STATE_RANK: Readonly<Record<string, number>> = {
  blocked: 4,
  unresolved: 3,
  local_daemon_only: 2,
  not_found: 1,
};

/** What a login that is not copied is called, after the provider's name. */
function loginNotCopiedStatus(state: string | undefined): string {
  switch (state) {
    case "not_found":
      return "no CLI login found on this machine";
    case "blocked":
      return "its CLI login was refused by a safety check";
    case "unresolved":
      return "its CLI login folder cannot be told from here";
    case "local_daemon_only":
      return "local daemon on this machine only";
    default:
      return "its CLI login cannot be copied";
  }
}

/** The daemon's own words on why a login is not copied and what to do, as one text. */
function loginAdvice(
  entry: Pick<SandboxCliLoginAccount | SandboxCliLoginStatus, "reason" | "fix"> | undefined,
): string {
  return `${entry?.reason?.trim() ?? ""} ${entry?.fix?.trim() ?? ""}`.trim();
}

/** One provider's readiness, with what the daemon said about the login that stands in the way. */
interface ProviderVerdict {
  readonly entry: SandboxProviderReadiness;
  readonly help: SyncHelp;
  /** Why the login is not copied, in the daemon's words; empty when it gave none. */
  readonly reason: string;
  /** What the daemon says to do about it; empty when it gave none. */
  readonly advice: string;
  /** Set when the profile copies this provider's login and nothing is known yet about the one on this machine. */
  readonly unchecked?: true;
}

function judgeProvider(
  provider: ProviderPlan,
  accounts: readonly ProviderAccountFacts[],
  needed: boolean,
  login: ProviderLoginFacts,
): ProviderVerdict {
  const label = providerPlanLabel(provider);
  const own = accounts.filter((account) => account.provider === provider);
  const base = { provider, label, needed };
  const listed = login.status?.accounts ?? [];
  const plain = { help: null, reason: "", advice: "" } as const;

  if (own.length === 0) {
    // why: a turn with no account runs the provider's CLI as it is signed in on this machine, and that is the login the daemon looked at when it found no account
    const usual = listed.length === 0 && login.status?.syncable === true;
    if (usual && login.on) {
      return {
        ...plain,
        entry: {
          ...base,
          state: "ready",
          status: "ready via CLI login sync (the login on this machine)",
          fix: "",
          via: "cli_login_sync",
        },
      };
    }
    let help: SyncHelp = null;
    if (usual) {
      help = login.excluded ? "excluded" : "off";
    }
    return {
      ...plain,
      help,
      entry: {
        ...base,
        state: "missing",
        status: "no account connected",
        fix: providerSandboxFix(provider, label, "missing", "provider", help),
        ...(help === "off" ? { syncWouldHelp: true as const } : {}),
      },
    };
  }

  const withToken = own.filter(accountWorksInSandbox).length;
  // The accounts that bring no token a VM is given, each with what the daemon found out about its login.
  const found = own
    .filter((account) => !accountWorksInSandbox(account))
    .map((account) =>
      account.id === undefined ? undefined : listed.find((entry) => entry.account_id === account.id),
    );
  const copyable = found.filter((entry) => entry?.state === "syncable").length;
  const notCopied = found
    .filter((entry): entry is SandboxCliLoginAccount => entry !== undefined && entry.state !== "syncable")
    .sort(
      (a, b) => (LOGIN_STATE_RANK[b.state ?? ""] ?? 0) - (LOGIN_STATE_RANK[a.state ?? ""] ?? 0),
    );
  let help: SyncHelp = null;
  if (copyable > 0 && !login.on) {
    help = login.excluded ? "excluded" : "off";
  }
  const offer = help === "off" ? { syncWouldHelp: true as const } : {};

  const synced = login.on ? copyable : 0;
  const working = withToken + synced;
  if (working > 0) {
    const how = synced > 0 ? "ready via CLI login sync" : "ready for MicroVMs";
    // why: the daemon picks the account with the most quota left, so a provider is only sure to sign in inside a VM when each of its accounts can
    const status = working === own.length ? how : `${how} (${working} of ${own.length} accounts)`;
    // why: with the sync on, an account that is left out has a reason the daemon can name, and the count alone would not say what to do
    const gap = login.on ? loginAdvice(notCopied[0]) : "";
    return {
      help,
      reason: notCopied[0]?.reason?.trim() ?? "",
      advice: notCopied[0]?.fix?.trim() ?? "",
      entry: {
        ...base,
        state: "ready",
        status,
        fix: gap,
        ...(synced > 0 ? { via: "cli_login_sync" as const } : {}),
        ...offer,
      },
    };
  }

  // why: a stored token under another variable name is not a sign-in on this machine, and saying it was would send people to the wrong fix
  const stored = own.find(
    (account) => account.has_secret && account.env_var_name.trim().length > 0,
  );
  if (stored) {
    return {
      ...plain,
      help,
      entry: {
        ...base,
        state: "unsupported_env",
        status: `its token is stored as \`${stored.env_var_name.trim()}\`, which a MicroVM is not given`,
        fix: providerSandboxFix(provider, label, "unsupported_env", "provider"),
        ...offer,
      },
    };
  }

  const first = notCopied[0];
  // why: a sign-in a daemon keeps has no file, so it is never told as one the sync could copy, whether the sync is on or not
  if (first !== undefined && notCopied.length === found.length && first.state === "local_daemon_only") {
    const reason = first.reason?.trim() ?? "";
    return {
      help: null,
      reason,
      advice: localDaemonFix(provider, "agent"),
      entry: {
        ...base,
        state: "local_daemon",
        // why: the Gemini plan runs Antigravity, and naming it says which program the daemon belongs to
        status:
          provider === "gemini"
            ? "Antigravity (`agy`): local daemon on this machine only"
            : "local daemon on this machine only",
        fix: `${reason} ${localDaemonFix(provider, "provider")}`.trim(),
      },
    };
  }

  if (login.on) {
    if (first === undefined) {
      // why: the profile copies this provider's login, and nothing the console holds says whether there is one to copy; "on this machine only" would then be a guess
      return {
        ...plain,
        unchecked: true,
        entry: {
          ...base,
          state: "login_not_copied",
          status: "CLI login sync is on, and its login on this machine has not been checked yet",
          fix: "Open Settings → Sandboxes and press Refresh to look at this machine again.",
        },
      };
    }
    const advice = loginAdvice(first);
    return {
      help: null,
      reason: first.reason?.trim() ?? "",
      advice: first.fix?.trim() ?? "",
      entry: {
        ...base,
        state: "login_not_copied",
        status: loginNotCopiedStatus(first.state),
        fix: advice || `Sign in to ${label} on this machine, or run its agents on this machine.`,
      },
    };
  }

  return {
    ...plain,
    help,
    entry: {
      ...base,
      state: "host_only",
      status: "signed in on this machine only",
      fix: providerSandboxFix(provider, label, "host_only", "provider", help),
      ...offer,
    },
  };
}

function providerReadiness(
  provider: ProviderPlan,
  accounts: readonly ProviderAccountFacts[],
  needed: boolean,
  login: ProviderLoginFacts = NO_LOGIN_FACTS,
): SandboxProviderReadiness {
  return judgeProvider(provider, accounts, needed, login).entry;
}

/**
 * Which connected accounts can sign an agent in inside a VM, provider by provider.
 *
 * One usable account never speaks for another provider: a Codex key does not make a Claude Captain ready. Pass
 * `needed` to judge the providers of the agents that will run in the VM; without it every connected provider is
 * judged. Pass the profile's `sync` and the daemon's `logins` to count an account whose CLI login the profile
 * copies into the VM; without them an account is judged by its token alone. Only what an account is and how it
 * signs in is read, never a secret.
 */
export function sandboxAccountReadiness(
  accounts: readonly ProviderAccountFacts[],
  options: { readonly needed?: readonly ProviderPlan[] } & SandboxCliLoginFacts = {},
): SandboxAccountReadiness {
  const enabled = accounts.filter((account) => account.enabled);
  const readyCount = enabled.filter(accountWorksInSandbox).length;
  const needed = options.needed ?? [];
  const providers = PROVIDER_PLANS.map((plan) => plan.id)
    .filter(
      (provider) =>
        needed.includes(provider) || enabled.some((account) => account.provider === provider),
    )
    .map((provider) =>
      providerReadiness(
        provider,
        enabled,
        needed.includes(provider),
        providerLoginFacts(provider, options),
      ),
    );
  const blocked = providers.filter(
    (entry) => entry.state !== "ready" && (needed.length === 0 || entry.needed),
  );
  let state: SandboxAccountReadinessState = "ready";
  // why: with no account at all, an agent can still sign in with the login this machine's CLI holds, once the profile copies it
  if (enabled.length === 0 && !providers.some((entry) => entry.state === "ready")) {
    state = "no_accounts";
  } else if (blocked.length > 0) {
    state = "needs_attention";
  }
  return { state, readyCount, hostOnlyCount: enabled.length - readyCount, providers, blocked };
}

/** What a profile card says, under the pointer, about the CLI logins its profile copies. */
export function sandboxCliLoginSyncTitle(sync: SandboxCliLoginSync): string {
  if (!sync.enabled) {
    return "";
  }
  const covered = sync.providers.length === 0 ? SANDBOX_CLI_LOGIN_PROVIDERS : sync.providers;
  return `Copies the local CLI login of ${joinNames(covered.map(sandboxCliLoginProviderLabel))} from this machine into this profile's VMs before a turn, one way.`;
}

/** Why one provider's chip cannot be pressed, or why some of its accounts are left out. */
export interface SandboxCliLoginNote {
  readonly provider: ProviderPlan;
  /** The provider as its chip names it, such as `Gemini CLI`. */
  readonly label: string;
  /** The daemon's reason and what to do about it. Backticks mark a name to show as code. */
  readonly text: string;
}

/**
 * What to say under the provider chips of CLI login sync: one note for each provider whose login cannot be copied
 * from this machine, and one for each that can only be copied for some of its accounts.
 */
export function sandboxCliLoginNotes(
  logins: SandboxCliLogins | null | undefined,
): readonly SandboxCliLoginNote[] {
  if (!logins) {
    return [];
  }
  const notes: SandboxCliLoginNote[] = [];
  for (const provider of SANDBOX_CLI_LOGIN_PROVIDERS) {
    const status = logins[provider];
    if (status === undefined) {
      continue;
    }
    const label = sandboxCliLoginProviderLabel(provider);
    if (!status.syncable) {
      // why: the daemon words its advice for one agent's turn, and a profile's form speaks of every agent of the provider
      const text =
        status.state === "local_daemon_only"
          ? `${status.reason?.trim() ?? ""} ${localDaemonFix(provider, "provider")}`.trim()
          : loginAdvice(status);
      notes.push({ provider, label, text: text || "Its login cannot be copied from this machine." });
      continue;
    }
    // why: a provider can be copied as soon as one account can, so the accounts that are left out are told on their own
    const needFile = (status.accounts ?? []).filter((entry) => entry.state !== "token_forwarded");
    const leftOut = needFile.filter((entry) => entry.state !== "syncable");
    const first = leftOut[0];
    if (first !== undefined) {
      const count =
        leftOut.length === 1
          ? `1 of its ${needFile.length} accounts is left out.`
          : `${leftOut.length} of its ${needFile.length} accounts are left out.`;
      notes.push({ provider, label, text: `${count} ${loginAdvice(first)}`.trim() });
    }
  }
  return notes;
}

/** A list of names as a sentence has it: `Codex`, `Codex and Grok`, `Codex, Claude and Grok`. */
function joinNames(names: readonly string[]): string {
  if (names.length <= 1) {
    return names[0] ?? "";
  }
  return `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
}

/** What turning CLI login sync on for a profile would do, for the providers that were judged. */
export interface SandboxCliLoginSyncOffer {
  /** The providers whose accounts could then sign in inside the profile's VMs. */
  readonly providers: readonly ProviderPlan[];
  /** What the switch does, in one line under the button that flips it. Backticks mark a name to show as code. */
  readonly hint: string;
}

/**
 * The offer to turn CLI login sync on; null when no judged provider would gain from it.
 *
 * It is only made for a login the daemon found and can copy, so a provider whose sign-in is kept by a daemon on
 * this machine (Antigravity `agy`) never brings it up.
 */
export function sandboxCliLoginSyncOffer(
  readiness: Pick<SandboxAccountReadiness, "providers">,
): SandboxCliLoginSyncOffer | null {
  const helped = readiness.providers.filter((entry) => entry.syncWouldHelp === true);
  if (helped.length === 0) {
    return null;
  }
  return {
    providers: helped.map((entry) => entry.provider),
    hint: `Copies the CLI login file of ${joinNames(helped.map((entry) => entry.label))} from this machine into this profile's VMs (mode \`0600\`), for every Captain and crewmate on it. It is never copied back, and it is switched off again under Edit → More options → Agent logins.`,
  };
}

/**
 * The providers of the agents an assignment would put into a VM: the Captain's own, or those of every Captain
 * that is directly in the project and has not been archived.
 */
export function sandboxTargetProviders(
  target: Pick<SandboxAssignTarget, "type" | "id"> | null,
  missions: readonly Pick<Mission, "id" | "project_id" | "captain_provider" | "status">[],
): readonly ProviderPlan[] {
  if (!target) {
    return [];
  }
  const found = missions.filter(
    (mission) =>
      mission.status !== "archived" &&
      (target.type === "captain" ? mission.id === target.id : mission.project_id === target.id),
  );
  return [...new Set(found.map((mission) => mission.captain_provider))];
}

function assignedId(id: string | null | undefined): string | null {
  return id !== null && id !== undefined && id.length > 0 ? id : null;
}

/**
 * The providers of the agents a profile's VMs run: each Captain assigned to it or following a project that is,
 * and each crewmate assigned to it or following such a Captain. Archived Captains and their crews are left out.
 *
 * A Captain's sandbox policy may name several profiles. A turn can end up in a VM of any of them,
 * so its agents count for each one, as far as the policy covers them.
 */
export function sandboxProfileAgentProviders(
  profileId: string,
  projects: readonly Pick<Project, "id" | "sandbox_profile_id">[],
  missions: readonly Pick<
    Mission,
    "id" | "project_id" | "captain_provider" | "status" | "sandbox_profile_id" | "sandbox_policy"
  >[],
  workers: Iterable<Pick<Worker, "mission_id" | "provider" | "sandbox_profile_id">>,
): readonly ProviderPlan[] {
  const ofProject = new Map(projects.map((p) => [p.id, assignedId(p.sandbox_profile_id)]));
  /** Per Captain: the profiles its own turns may run in, and the ones its crewmates inherit. */
  const ofCaptain = new Map<string, { readonly own: readonly string[]; readonly crew: readonly string[] }>();
  const found = new Set<ProviderPlan>();
  for (const mission of missions) {
    if (mission.status === "archived") {
      continue;
    }
    const policy = mission.sandbox_policy;
    let own: readonly string[];
    let crew: readonly string[];
    if (policy?.mode === "on") {
      own = policy.scope === "crew_only" ? [] : policy.profile_ids;
      crew = policy.scope === "captain_only" ? [] : policy.profile_ids;
    } else {
      const assigned = assignedId(mission.sandbox_profile_id);
      // why: a Captain whose sandboxes are off follows no project; the profile it may still name is a local one
      const inherited =
        policy?.mode === "off" || !mission.project_id ? null : (ofProject.get(mission.project_id) ?? null);
      const effective = assigned ?? inherited;
      own = effective === null ? [] : [effective];
      crew = own;
    }
    ofCaptain.set(mission.id, { own, crew });
    if (own.includes(profileId)) {
      found.add(mission.captain_provider);
    }
  }
  for (const worker of workers) {
    const captain = ofCaptain.get(worker.mission_id);
    if (!captain) {
      continue;
    }
    const assigned = assignedId(worker.sandbox_profile_id);
    if (assigned === null ? captain.crew.includes(profileId) : assigned === profileId) {
      found.add(worker.provider);
    }
  }
  return PROVIDER_PLANS.map((plan) => plan.id).filter((id) => found.has(id));
}

/** Why one agent cannot sign in inside its VM, and what to do about it. */
export interface SandboxAgentAccountNote {
  readonly provider: ProviderPlan;
  /** The provider's name, such as `Claude`. */
  readonly label: string;
  readonly state: Exclude<SandboxProviderReadinessState, "ready">;
  /** A few words for a pill, such as `Codex sign-in not in VM`. */
  readonly pill: string;
  /** One sentence. Backticks mark a name to show as code. */
  readonly text: string;
  /** What to do. Backticks mark a command. */
  readonly fix: string;
}

/**
 * The accounts the daemon chooses among for one agent: the account the agent is pinned to when it is there and
 * enabled, else every enabled account. Accounts of other providers are passed through as they are.
 */
export function sandboxAgentAccounts<
  T extends Pick<ProviderAccount, "id" | "provider" | "enabled">,
>(
  agent: { readonly provider: ProviderPlan; readonly accountId?: string | null | undefined },
  accounts: readonly T[],
): readonly T[] {
  const pinned = agent.accountId
    ? accounts.find(
        (account) =>
          account.enabled && account.provider === agent.provider && account.id === agent.accountId,
      )
    : undefined;
  if (!pinned) {
    return accounts;
  }
  return accounts.filter((account) => account.provider !== agent.provider || account === pinned);
}

/**
 * What stands between one agent and signing in inside a VM; null when nothing does.
 *
 * An agent pinned to an account is judged by that account alone. One that is not is only stopped when none of its
 * provider's accounts can sign in there: the daemon picks among them when the turn starts. Pass what is known
 * about CLI logins to count an account whose login the agent's profile copies into the VM.
 */
export function sandboxAgentAccountNote(
  agent: { readonly provider: ProviderPlan; readonly accountId?: string | null | undefined },
  accounts: readonly (ProviderAccountFacts & Pick<ProviderAccount, "id">)[],
  sandboxName: string,
  logins: SandboxCliLoginFacts = {},
): SandboxAgentAccountNote | null {
  const judged = sandboxAgentAccounts(agent, accounts).filter(
    (account) => account.enabled && account.provider === agent.provider,
  );
  const verdict = judgeProvider(
    agent.provider,
    judged,
    true,
    providerLoginFacts(agent.provider, logins),
  );
  const { provider, label, state } = verdict.entry;
  // why: a note says what is known to stand in the way; while the login on this machine has not been looked at nothing is, and a turn that finds none to copy says so itself
  if (state === "ready" || verdict.unchecked) {
    return null;
  }
  if (state === "missing") {
    return {
      provider,
      label,
      state,
      pill: `No ${label} account`,
      text: `No ${label} account is connected, so this agent cannot sign in inside ${sandboxName}.`,
      fix: providerSandboxFix(provider, label, state, "agent", verdict.help),
    };
  }
  if (state === "unsupported_env") {
    const variable =
      judged.find((account) => account.has_secret)?.env_var_name.trim() ?? "another variable";
    return {
      provider,
      label,
      state,
      pill: `${label} token not in VM`,
      text: `This ${label} account stores its token as \`${variable}\`, which a MicroVM is not given, so it cannot be used inside ${sandboxName}.`,
      fix: providerSandboxFix(provider, label, state, "agent", verdict.help),
    };
  }
  if (state === "local_daemon") {
    return {
      provider,
      label,
      state,
      pill: `${label} sign-in not in VM`,
      text: `This ${label} account signs in through a daemon on this machine, which leaves no login file to copy, so it cannot be used inside ${sandboxName}.`,
      fix: verdict.advice,
    };
  }
  if (state === "login_not_copied") {
    return {
      provider,
      label,
      state,
      pill: `${label} login not copied`,
      text: `The CLI login of this ${label} account cannot be copied into ${sandboxName}. ${verdict.reason || `${label}: ${verdict.entry.status}.`}`,
      fix: verdict.advice || verdict.entry.fix,
    };
  }
  return {
    provider,
    label,
    state,
    pill: `${label} sign-in not in VM`,
    text: `This ${label} account is signed in on this machine only, so it cannot be used inside ${sandboxName}.`,
    fix: providerSandboxFix(provider, label, state, "agent", verdict.help),
  };
}

export interface SandboxProfileFact {
  readonly key: string;
  readonly label: string;
  readonly title: string;
}

function trimTrailingSlashes(url: string): string {
  return url.trim().replace(/\/+$/, "");
}

/**
 * Where a profile reaches its provider, in a few words.
 *
 * An address that is empty or equal to the provider's own is `Default API`, so the card does not repeat a URL
 * nobody typed.
 */
export function sandboxProfileWhere(
  profile: Pick<SandboxProfile, "kind" | "endpoint_url" | "cli_command">,
  kinds: readonly SandboxKindInfo[] = [],
): { readonly label: string; readonly title: string; readonly isDefault: boolean } {
  const endpoint = profile.endpoint_url.trim();
  const cli = profile.cli_command.trim();
  if (profile.kind === "local") {
    return { label: "", title: "", isDefault: true };
  }
  if (profile.kind === "custom_cli") {
    return { label: cli, title: "The driver program the daemon runs.", isDefault: false };
  }
  if (profile.kind === "boxd") {
    const program = cli.length > 0 ? cli : "boxd CLI";
    return endpoint.length > 0
      ? {
          label: `${program} · ${endpoint}`,
          title: "The boxd program the daemon runs, and the API it is pointed at.",
          isDefault: false,
        }
      : {
          label: program,
          title: "The boxd program the daemon runs, with the address boxd itself uses.",
          isDefault: cli.length === 0,
        };
  }
  const builtIn = kinds.find((k) => k.kind === profile.kind)?.default_endpoint_url ?? "";
  if (
    endpoint.length === 0 ||
    (builtIn.length > 0 && trimTrailingSlashes(endpoint) === trimTrailingSlashes(builtIn))
  ) {
    return {
      label: profile.kind === "rackbay" ? "" : "Default API",
      title: builtIn.length > 0 ? `The provider's own address: ${builtIn}` : "",
      isDefault: true,
    };
  }
  return { label: endpoint, title: "The address this profile calls.", isDefault: false };
}

/**
 * The provider-specific choices of a profile as short chips: a boat size, a region, a template, when it stops.
 *
 * Only what was set is listed, so a profile left at its defaults stays a clean card.
 */
export function sandboxProfileFacts(
  profile: Pick<
    SandboxProfile,
    | "kind"
    | "default_image"
    | "default_vcpu"
    | "default_memory_mib"
    | "default_disk_gib"
    | "idle_pause_secs"
    | "ttl_secs"
    | "extra_config_json"
  >,
): readonly SandboxProfileFact[] {
  if (profile.kind === "local") {
    return [];
  }
  const facts: SandboxProfileFact[] = [];
  const native = readSandboxNativeSettings(profile.extra_config_json);
  // why: a value the driver never passes on would read as a fact about the VMs, so the card leaves it out
  const used = sandboxKindSettings(profile.kind, profile.extra_config_json);
  const image = used.image ? profile.default_image.trim() : "";
  const idle = used.idlePause ? formatSandboxDuration(profile.idle_pause_secs) : "";
  const ttl = used.ttl ? formatSandboxDuration(profile.ttl_secs) : "";

  if (profile.kind === "boat") {
    const size = resolveSandboxBoatSize({
      extraConfigJson: profile.extra_config_json,
      vcpu: profile.default_vcpu === null ? "" : String(profile.default_vcpu),
      memoryMib: profile.default_memory_mib === null ? "" : String(profile.default_memory_mib),
    });
    if (size) {
      facts.push({
        key: "size",
        label: `${size.label} · ${size.vcpu} vCPU / ${size.memoryGb} GB`,
        title: "The boat machine size new sandboxes get.",
      });
    }
    if (image) {
      facts.push({
        key: "image",
        label: `From ${image}`,
        title: "The snapshot new sandboxes start from.",
      });
    }
    if (ttl) {
      facts.push({
        key: "ttl",
        label: `Stops after ${ttl}`,
        title: "boat stops a sandbox this long after it started.",
      });
    }
    return facts;
  }

  if (profile.kind === "rackbay") {
    const cpuClass = sandboxRackbayCpuClass(native.rackbayCpu);
    if (cpuClass !== "shared") {
      facts.push({
        key: "cpu",
        label: cpuClass === "dedicated" ? `Dedicated · ${native.rackbayCpu.split(":")[1] ?? "?"} cores` : native.rackbayCpu,
        title: "The CPU class the rack is asked for.",
      });
    }
  }
  if (profile.kind === "boxd" && native.boxdRegion) {
    facts.push({ key: "region", label: native.boxdRegion, title: "The boxd region." });
  }
  if (profile.kind === "fly_sprites" && native.spritesApiVersion !== "auto") {
    facts.push({
      key: "api",
      label: native.spritesApiVersion === "other" ? "API version set" : `API v${native.spritesApiVersion}`,
      title: "The Sprites API generation this profile is held to.",
    });
  }
  if (image) {
    const noun = profile.kind === "e2b" ? "Template" : "Image";
    facts.push({
      key: "image",
      label: `${noun} ${image}`,
      title: "What new VMs start from.",
    });
  }
  const size: string[] = [];
  if (used.vcpu && profile.default_vcpu !== null) {
    size.push(`${profile.default_vcpu} vCPU`);
  }
  if (used.memory && profile.default_memory_mib !== null) {
    const gib = profile.default_memory_mib / 1024;
    size.push(
      profile.default_memory_mib >= 1024
        ? `${Number.isInteger(gib) ? gib : gib.toFixed(1)} GB`
        : `${profile.default_memory_mib} MB`,
    );
  }
  if (used.disk && profile.default_disk_gib !== null) {
    size.push(`${profile.default_disk_gib} GB disk`);
  }
  if (size.length > 0) {
    facts.push({ key: "size", label: size.join(" / "), title: "The size new VMs are asked for." });
  }
  if (idle) {
    let label = `Idle pause ${idle}`;
    if (profile.kind === "daytona") {
      label = `Auto-stop ${idle}`;
    } else if (profile.kind === "fly_sprites") {
      label = `Sleeps after ${idle}`;
    }
    facts.push({
      key: "idle",
      label,
      title: "The provider is asked to stop an idle VM after this long. The next turn wakes it.",
    });
  }
  if (ttl) {
    facts.push({
      key: "ttl",
      label: profile.kind === "e2b" ? `Lifetime ${ttl}` : `Ends after ${ttl}`,
      title: "The provider is asked to end a VM this long after it started.",
    });
  }
  if (native.cliTimeoutSecs && (profile.kind === "custom_cli" || profile.kind === "boxd")) {
    facts.push({
      key: "timeout",
      label: `CLI timeout ${formatSandboxDuration(Number(native.cliTimeoutSecs)) || native.cliTimeoutSecs}`,
      title: "The time limit for one call to the program.",
    });
  }
  return facts;
}

export interface SandboxAssignTarget {
  readonly type: "project" | "captain";
  readonly id: string;
  readonly label: string;
  /** The profile the target has now; null when it has none of its own. */
  readonly currentProfileId: string | null;
}

/** Everything a fresh profile can be assigned to right away: projects first, then Captains that are not archived. */
export function sandboxAssignTargets(
  projects: readonly Pick<Project, "id" | "name" | "sandbox_profile_id">[],
  missions: readonly Pick<Mission, "id" | "captain_name" | "title" | "sandbox_profile_id" | "status">[],
): readonly SandboxAssignTarget[] {
  const targets: SandboxAssignTarget[] = projects.map((project) => ({
    type: "project",
    id: project.id,
    label: project.name,
    currentProfileId: project.sandbox_profile_id ?? null,
  }));
  for (const mission of missions) {
    if (mission.status === "archived") {
      continue;
    }
    targets.push({
      type: "captain",
      id: mission.id,
      label: mission.captain_name || mission.title || mission.id,
      currentProfileId: mission.sandbox_profile_id ?? null,
    });
  }
  return targets;
}

/** How an assignment target reads in the picker, naming the profile it would be moved away from. */
export function sandboxAssignTargetLabel(
  target: SandboxAssignTarget,
  profileId: string,
  profiles: readonly Pick<SandboxProfile, "id" | "name">[],
): string {
  if (target.currentProfileId === null) {
    return target.label;
  }
  if (target.currentProfileId === profileId) {
    return `${target.label} (already here)`;
  }
  const current = profiles.find((profile) => profile.id === target.currentProfileId);
  return `${target.label} (now: ${current?.name ?? "another profile"})`;
}

export interface SandboxTextPart {
  readonly text: string;
  /** The part stood between backticks: a command, a variable or a program name. */
  readonly code: boolean;
}

/** Cuts a line at its backticks, so a command inside it can be shown as code without any markup in the text. */
export function splitSandboxInlineCode(text: string): readonly SandboxTextPart[] {
  const parts = text.split("`");
  // why: a lone backtick has no partner, and reading the rest of the line as code would misread ordinary text
  if (parts.length % 2 === 0) {
    return text.length > 0 ? [{ text, code: false }] : [];
  }
  return parts
    .map((part, index) => ({ text: part, code: index % 2 === 1 }))
    .filter((part) => part.text.length > 0);
}

/** Which profile a dialog is about, for the line under its title, without saying the provider twice. */
export function sandboxProfileCaption(profile: Pick<SandboxProfile, "name" | "kind">): string {
  return sandboxProfileLabel(profile);
}

/** What a provider card says while the host has nothing ready for it: the one thing the person will be asked for. */
export function sandboxProviderRequirement(kind: SandboxKind): string {
  switch (kind) {
    case "boat":
    case "e2b":
    case "daytona":
      return "Needs an API key";
    case "fly_sprites":
      return "Needs a token";
    case "rackbay":
      return "Needs your rack URL and token";
    case "boxd":
      return "Needs the boxd CLI";
    case "custom_cli":
      return `Needs a ${SANDBOX_CUSTOM_CLI_PREFIX}* program`;
    case "local":
      return "Nothing to connect";
  }
}

/**
 * True when a boxd profile cannot be tested: it would run the `boxd` program from the daemon's PATH, and the host
 * was seen not to have it. A program of the person's own choosing is taken on trust, as is a host never looked at.
 */
export function sandboxBoxdCliMissing(
  form: Pick<SandboxProfileFormValues, "kind" | "cliCommand">,
  detection: SandboxProviderDetection | null,
): boolean {
  return (
    form.kind === "boxd" &&
    form.cliCommand.trim().length === 0 &&
    detection !== null &&
    !detection.cli_installed
  );
}

/** What the saved-profile step leads with, said once. */
export function sandboxConnectedHeadline(
  profile: Pick<SandboxProfile, "kind">,
  verified: boolean,
): { readonly headline: string; readonly detail: string } {
  const provider = sandboxProviderTitle(profile.kind);
  if (profile.kind === "local") {
    return {
      headline: "Profile added",
      detail: "An agent with this profile runs on this machine, whatever its project says.",
    };
  }
  if (!verified) {
    return {
      headline: `${provider} profile saved, not tested`,
      detail: "Use Test connection on its card once the provider is ready.",
    };
  }
  // why: boxd signs in through its own program, so there is no key of Helmroom's to speak of
  const accepted =
    profile.kind === "boxd" || profile.kind === "custom_cli"
      ? `${provider} answered`
      : `${provider} ${sandboxCredentialNoun(profile.kind) === "API key" ? "key" : "token"} accepted`;
  return {
    headline: accepted,
    detail: "Your VM image also needs the agent CLI (e.g. `claude` / `codex`) installed.",
  };
}

/**
 * The few abilities a provider card names, as short pills.
 *
 * A card has little room, so restoring a snapshot is left to the `Snapshot` pill.
 */
export function sandboxProviderHighlights(
  kind: SandboxKind,
  kinds: readonly SandboxKindInfo[] = [],
): readonly { readonly key: string; readonly label: string; readonly title: string }[] {
  return sandboxCapabilityChips(sandboxCapabilitiesForKind(kind, kinds)).filter(
    (chip) => chip.key !== "snapshot_restore",
  );
}

/**
 * How the two topologies are named for a kind.
 *
 * Only a provider that can copy a running VM starts a crewmate as a fork of its parent, so only there is the
 * second choice called a fork.
 */
export function sandboxTopologyChoiceLabel(
  topology: "shared_captain" | "isolated_per_agent",
  kind: SandboxKind,
  kinds: readonly SandboxKindInfo[] = [],
): string {
  if (topology === "shared_captain") {
    return "Shared Captain VM";
  }
  return sandboxCapabilitiesForKind(kind, kinds).fork ? "Fork per agent" : "VM per agent";
}

export interface SandboxCredentialCopy {
  /** The label of the field, such as `API key`. */
  readonly label: string;
  readonly placeholder: string;
  /** Where the credential comes from. Text between backticks is shown as code. */
  readonly helper: string;
  /** The provider's own site, where the credential is made. Opened in the browser, never inside the console. */
  readonly link?: { readonly href: string; readonly label: string };
  /** A command that makes the credential, offered with a Copy button. */
  readonly command?: string;
}

/** The documented way to install the boxd CLI on macOS and Linux. Other systems are covered on boxd's own site. */
export const SANDBOX_BOXD_INSTALL_COMMAND = "curl -fsSL https://boxd.sh/downloads/install.sh | sh";
/** The documented way to sign the boxd CLI in. */
export const SANDBOX_BOXD_LOGIN_COMMAND = "boxd auth login";
export const SANDBOX_BOXD_SITE_URL = "https://boxd.sh";

/** The words around a kind's credential field. */
export function sandboxCredentialCopy(kind: SandboxKind): SandboxCredentialCopy {
  switch (kind) {
    case "boat":
      return {
        label: "API key",
        placeholder: "boat_...",
        helper: "Create one in your boat.dev dashboard, or run `boat api-key create helmroom`.",
        link: { href: "https://boat.dev", label: "boat.dev" },
        command: "boat api-key create helmroom",
      };
    case "e2b":
      return {
        label: "API key",
        placeholder: "e2b_...",
        helper: "Copy it from the API keys page of your E2B dashboard.",
      };
    case "daytona":
      return {
        label: "API key",
        placeholder: "dtn_...",
        helper: "Create one under API keys in your Daytona dashboard.",
      };
    case "fly_sprites":
      return {
        label: "Token",
        placeholder: "Sprites API token",
        helper: "An API token of your Sprites organization.",
      };
    case "rackbay":
      return {
        label: "Token",
        placeholder: "Rack API token",
        helper: "The API token your rack was set up with.",
      };
    case "boxd":
      return {
        label: "API token",
        placeholder: "boxd token",
        helper: "Only needed when the boxd CLI on this machine is not signed in. It never replaces the CLI itself.",
      };
    case "custom_cli":
      return {
        label: "Token",
        placeholder: "Token for your driver",
        helper: "Handed to your driver in its environment, never on its command line.",
      };
    case "local":
      return { label: "", placeholder: "", helper: "" };
  }
}

/**
 * True when the daemon was seen to hold the credential in the variable this form would read.
 *
 * A variable name of the person's own choosing is never reported by the host, so it does not count.
 */
export function sandboxEnvCredentialReady(
  form: Pick<SandboxProfileFormValues, "kind" | "authEnvVar">,
  detection: SandboxProviderDetection | null,
): boolean {
  return (
    sandboxCredentialSource({ ...form, secretValue: "", clearSecret: false }, detection, false) ===
    "env"
  );
}

/** The variable the daemon reads the credential from when none is stored: the form's own, else the kind's. */
export function sandboxCredentialEnvVar(
  form: Pick<SandboxProfileFormValues, "kind" | "authEnvVar">,
  kinds: readonly SandboxKindInfo[] = [],
  detection: SandboxProviderDetection | null = null,
): string {
  return (
    form.authEnvVar.trim() ||
    detection?.auth_env_var ||
    kinds.find((k) => k.kind === form.kind)?.default_auth_env_var ||
    ""
  );
}

/**
 * The part of a driver-settings mistake that belongs to one setting's own input.
 *
 * The settings are checked as one text, and the message names the key it is about. A form without the raw text
 * shows that message next to the input that wrote the key.
 */
export function sandboxExtraSettingError(
  extraConfigError: string | undefined,
  key: string,
): string | undefined {
  if (!extraConfigError) {
    return undefined;
  }
  return extraConfigError.startsWith(`${key}:`) || extraConfigError.startsWith(`${key} `)
    ? extraConfigError
    : undefined;
}

/** The id of the box that holds the driver settings as JSON. Only the form of a saved profile has it. */
export const SANDBOX_EXTRA_INPUT_ID = "sbx-extra";

// The fields with an input of their own, in the order a form shows them, each with the id of that input.
const FIELD_INPUT_IDS: readonly (readonly [SandboxProfileFormField, string])[] = [
  ["name", "sbx-name"],
  ["endpointUrl", "sbx-endpoint"],
  ["cliCommand", "sbx-cli"],
  ["secretValue", "sbx-secret"],
  ["authEnvVar", "sbx-env"],
  ["defaultImage", "sbx-image"],
  ["vcpu", "sbx-vcpu"],
  ["memoryMib", "sbx-memory"],
  ["diskGib", "sbx-disk"],
  ["callbackUrl", "sbx-callback"],
  ["extraConfigJson", SANDBOX_EXTRA_INPUT_ID],
];

// The driver settings with an input of their own, and the kind whose form has that input.
const EXTRA_SETTING_INPUTS: readonly {
  readonly key: string;
  readonly inputId: string;
  readonly kind: SandboxKind;
}[] = [
  { key: "envd_url", inputId: "sbx-envd-url", kind: "e2b" },
  { key: "toolbox_url", inputId: "sbx-toolbox-url", kind: "daytona" },
  { key: "workspace_dir", inputId: "sbx-workspace-dir", kind: "custom_cli" },
  { key: "state_dir", inputId: "sbx-state-dir", kind: "custom_cli" },
];

function extraSettingInputId(extraConfigError: string | undefined, kind: SandboxKind): string | null {
  const own = EXTRA_SETTING_INPUTS.find(
    (input) => input.kind === kind && sandboxExtraSettingError(extraConfigError, input.key),
  );
  return own ? own.inputId : null;
}

/**
 * The id of the input that holds the first mistake, so a refused save can bring it into view.
 *
 * A mistake in a driver setting points at that setting's own input when the form of this kind has one, else at
 * the raw settings: `workspace_dir` has a box of its own only for a custom driver, and is JSON for every other
 * kind. null when no mistake belongs to an input.
 */
export function sandboxFirstErrorInputId(
  errors: SandboxProfileFormErrors,
  kind: SandboxKind,
): string | null {
  for (const [field, inputId] of FIELD_INPUT_IDS) {
    if (!errors[field]) {
      continue;
    }
    if (field === "extraConfigJson") {
      return extraSettingInputId(errors.extraConfigJson, kind) ?? inputId;
    }
    return inputId;
  }
  return null;
}

/**
 * A mistake in the driver settings that no input of a new profile's form can show, to be said in words instead.
 *
 * Such a form has no JSON box, so a mistake that belongs to no control of its own, like settings that grew past
 * the size limit, would otherwise refuse the save without a word. null when every mistake has its input.
 */
export function sandboxStrayFormError(
  errors: SandboxProfileFormErrors,
  kind: SandboxKind,
  editing: boolean,
): string | null {
  if (editing || !errors.extraConfigJson) {
    return null;
  }
  return extraSettingInputId(errors.extraConfigJson, kind) === null ? errors.extraConfigJson : null;
}
