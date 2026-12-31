import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { describe, it } from "node:test";
import { PROVIDER_PLANS } from "../src/api/types";
import type {
  ProviderPlan,
  SandboxCliLoginState,
  SandboxCliLoginStatus,
  SandboxCliLogins,
  SandboxDetectResponse,
  SandboxKind,
  SandboxKindInfo,
  SandboxProfile,
  SandboxProviderDetection,
} from "../src/api/types";
import {
  SANDBOX_BOAT_DEFAULT_TYPE,
  SANDBOX_BOAT_SIZES,
  SANDBOX_BOXD_INSTALL_COMMAND,
  SANDBOX_BOXD_LOGIN_COMMAND,
  SANDBOX_BOXD_SITE_URL,
  SANDBOX_CLI_LOGIN_SYNC_HELP,
  SANDBOX_CLI_LOGIN_SYNC_LABEL,
  SANDBOX_EXTRA_INPUT_ID,
  SANDBOX_FORWARDED_ACCOUNT_ENV_VARS,
  SANDBOX_NO_ACCOUNTS_TEXT,
  SANDBOX_PROVIDER_CARDS,
  accountWorksInSandbox,
  autoSandboxProfileName,
  buildSandboxConnectRequest,
  buildSandboxProbePreviewRequest,
  checkSandboxConnectForm,
  findSandboxDetection,
  newSandboxProviderForm,
  nextSandboxProfileName,
  resolveSandboxBoatSize,
  sandboxAccountConnectHelps,
  sandboxAccountReadiness,
  sandboxAgentAccountNote,
  sandboxAgentAccounts,
  sandboxAssignTargetLabel,
  sandboxAssignTargets,
  sandboxBoxdCliMissing,
  sandboxCliDisplayName,
  sandboxCliLoginNotes,
  sandboxCliLoginProviderLabel,
  sandboxCliLoginSyncOffer,
  sandboxCliLoginSyncTitle,
  sandboxConnectedHeadline,
  sandboxCredentialCopy,
  sandboxCredentialEnvVar,
  sandboxCredentialNoun,
  sandboxCredentialSource,
  sandboxDurationField,
  sandboxDurationPresets,
  sandboxDurationSelected,
  sandboxEnvCredentialReady,
  sandboxExtraSettingError,
  sandboxFirstErrorInputId,
  sandboxKindNeedsSecret,
  sandboxKindSettings,
  sandboxProfileAgentProviders,
  sandboxProfileBaseName,
  sandboxProfileCaption,
  sandboxProfileFacts,
  sandboxProfileNamedAfterProvider,
  sandboxProfileWhere,
  sandboxProviderCards,
  sandboxProviderHighlights,
  sandboxProviderRequirement,
  sandboxProviderTitle,
  sandboxReadyBadge,
  sandboxStrayFormError,
  sandboxTargetProviders,
  sandboxTopologyChoiceLabel,
  splitSandboxInlineCode,
  withSandboxProfileName,
} from "../src/utils/sandboxOnboarding";
import {
  SANDBOX_CLI_LOGIN_PROVIDERS,
  SANDBOX_CLI_LOGIN_SYNC_OFF,
  SANDBOX_KINDS,
  buildUpdateSandboxProfileRequest,
  emptySandboxProfileForm,
  parseSandboxExtraConfig,
  readSandboxCliLoginSync,
  readSandboxNativeSettings,
  sandboxCapabilitiesForKind,
  sandboxCliLoginSyncAllows,
  sandboxProfileToForm,
  sandboxRackbayCpuClass,
  sandboxRackbayCpuSetting,
  toggleSandboxCliLoginProvider,
  validateSandboxExtraConfig,
  validateSandboxProfileForm,
  writeSandboxCliLoginSync,
  writeSandboxExtraSettings,
  writeSandboxNativeSettings,
  type SandboxCliLoginSync,
  type SandboxProfileFormValues,
} from "../src/utils/sandboxes";

const NOW = 1_800_000_000;

const DEFAULT_ENDPOINTS: Partial<Record<SandboxKind, string>> = {
  boat: "https://boat.dev/api/v1",
  e2b: "https://api.e2b.app",
  daytona: "https://app.daytona.io/api",
  fly_sprites: "https://api.sprites.dev/v1",
};

const DEFAULT_ENV_VARS: Record<SandboxKind, string> = {
  local: "",
  rackbay: "RACKBAY_TOKEN",
  boxd: "BOXD_TOKEN",
  boat: "BOAT_API_KEY",
  e2b: "E2B_API_KEY",
  daytona: "DAYTONA_API_KEY",
  fly_sprites: "SPRITES_TOKEN",
  custom_cli: "HELMROOM_SANDBOX_TOKEN",
};

// The kinds as the daemon lists them.
const KINDS: readonly SandboxKindInfo[] = SANDBOX_KINDS.map((kind) => ({
  kind,
  display_name: kind,
  capabilities: sandboxCapabilitiesForKind(kind),
  uses_cli: kind === "boxd" || kind === "custom_cli",
  default_endpoint_url: DEFAULT_ENDPOINTS[kind] ?? null,
  default_auth_env_var: DEFAULT_ENV_VARS[kind],
  default_workspace_dir: "/workspace",
}));

function detection(
  kind: SandboxKind,
  overrides: Partial<SandboxProviderDetection> = {},
): SandboxProviderDetection {
  return {
    kind,
    auth_env_var: DEFAULT_ENV_VARS[kind],
    auth_env_present: false,
    cli_binary: kind === "boxd" || kind === "boat" ? kind : null,
    cli_installed: false,
    discovered_clis: [],
    ready_hint: "",
    ...overrides,
  };
}

function profile(overrides: Partial<SandboxProfile> = {}): SandboxProfile {
  const kind = overrides.kind ?? "boat";
  return {
    id: "sbx-1",
    workspace_id: "default",
    name: "boat.dev",
    kind,
    has_secret: false,
    endpoint_url: "",
    auth_env_var: "",
    cli_command: "",
    default_image: "",
    default_vcpu: null,
    default_memory_mib: null,
    default_disk_gib: null,
    idle_pause_secs: null,
    ttl_secs: null,
    topology: "shared_captain",
    network_isolated: false,
    callback_url: "",
    extra_config_json: "",
    enabled: true,
    is_default: false,
    capabilities: sandboxCapabilitiesForKind(kind),
    last_probe_ok: null,
    last_probe_detail: "",
    last_probed_at: null,
    created_at: NOW,
    updated_at: NOW,
    ...overrides,
  };
}

function form(
  kind: SandboxKind,
  overrides: Partial<SandboxProfileFormValues> = {},
): SandboxProfileFormValues {
  return { ...emptySandboxProfileForm(kind), ...overrides };
}

describe("the provider gallery", () => {
  it("offers the six providers first, in a fixed order, with the words people know them by", () => {
    assert.deepEqual(
      sandboxProviderCards("primary").map((card) => [card.kind, card.title, card.tagline]),
      [
        ["boat", "boat.dev", "Ubuntu MicroVMs with fast resume, fork & preview URLs."],
        ["boxd", "boxd.sh", "Cloud MicroVMs via your local `boxd` CLI."],
        ["e2b", "E2B", "Fast cloud sandboxes for AI code execution."],
        ["daytona", "Daytona", "Stateful cloud & self-hosted dev sandboxes."],
        ["fly_sprites", "Fly Sprites", "Auto-sleeping MicroVMs on Fly.io."],
        ["rackbay", "Rackbay", "Self-hosted MicroVM rack on your hardware."],
      ],
    );
  });

  it("keeps the two kinds that are not a provider in a row of their own", () => {
    assert.deepEqual(
      sandboxProviderCards("utility").map((card) => [card.kind, card.title, card.tagline]),
      [
        ["custom_cli", "Custom CLI driver", "Bring your own driver program."],
        ["local", "This machine", "Keep chosen agents out of a sandbox their project uses."],
      ],
    );
  });

  it("never says host or opt-out on a card", () => {
    for (const card of SANDBOX_PROVIDER_CARDS) {
      assert.doesNotMatch(`${card.title} ${card.tagline}`, /\bhost\b|opt-out/i, card.kind);
    }
  });

  it("puts a provider the host is already set up for first, and keeps the rest in their order", () => {
    const found: SandboxDetectResponse = {
      providers: [
        detection("e2b", { auth_env_present: true, ready_hint: "E2B_API_KEY is set" }),
        detection("boat"),
        detection("rackbay", { auth_env_present: true, ready_hint: "RACKBAY_TOKEN is set" }),
      ],
    };
    assert.deepEqual(
      sandboxProviderCards("primary", found).map((card) => card.kind),
      ["e2b", "rackbay", "boat", "boxd", "daytona", "fly_sprites"],
    );
    assert.deepEqual(
      sandboxProviderCards("primary", { providers: [] }).map((card) => card.kind),
      sandboxProviderCards("primary").map((card) => card.kind),
    );
    assert.deepEqual(
      sandboxProviderCards("utility", found).map((card) => card.kind),
      ["custom_cli", "local"],
    );
  });

  it("has exactly one card for every kind the daemon knows", () => {
    assert.deepEqual(
      SANDBOX_PROVIDER_CARDS.map((card) => card.kind).sort(),
      [...SANDBOX_KINDS].sort(),
    );
  });

  it("names a provider for people, and shows a kind it does not know as it came", () => {
    assert.equal(sandboxProviderTitle("boat"), "boat.dev");
    assert.equal(sandboxProviderTitle("fly_sprites"), "Fly Sprites");
    assert.equal(sandboxProviderTitle("some_new_kind"), "some_new_kind");
  });

  it("says in a few words what each card will ask for", () => {
    assert.equal(sandboxProviderRequirement("boat"), "Needs an API key");
    assert.equal(sandboxProviderRequirement("e2b"), "Needs an API key");
    assert.equal(sandboxProviderRequirement("daytona"), "Needs an API key");
    assert.equal(sandboxProviderRequirement("fly_sprites"), "Needs a token");
    assert.equal(sandboxProviderRequirement("rackbay"), "Needs your rack URL and token");
    assert.equal(sandboxProviderRequirement("boxd"), "Needs the boxd CLI");
    assert.equal(sandboxProviderRequirement("custom_cli"), "Needs a helmroom-sandbox-* program");
    assert.equal(sandboxProviderRequirement("local"), "Nothing to connect");
  });

  it("names a provider's abilities as a few short pills", () => {
    assert.deepEqual(
      sandboxProviderHighlights("boat").map((chip) => chip.label),
      ["Pause", "Fork", "Ports", "Desktop"],
    );
    assert.deepEqual(
      sandboxProviderHighlights("boxd").map((chip) => chip.label),
      ["Pause", "Fork", "Snapshot", "Ports", "Secrets", "Desktop"],
    );
    assert.deepEqual(
      sandboxProviderHighlights("fly_sprites").map((chip) => chip.label),
      ["Snapshot", "Ports"],
    );
    assert.deepEqual(sandboxProviderHighlights("custom_cli"), []);
  });

  it("takes a provider's abilities from the daemon when it has listed them", () => {
    const kinds: SandboxKindInfo[] = [
      {
        kind: "boat",
        display_name: "boat",
        capabilities: { ...sandboxCapabilitiesForKind("local"), snapshot: true },
        uses_cli: false,
        default_endpoint_url: null,
        default_auth_env_var: "BOAT_API_KEY",
        default_workspace_dir: "/workspace",
      },
    ];
    assert.deepEqual(
      sandboxProviderHighlights("boat", kinds).map((chip) => chip.label),
      ["Snapshot"],
    );
  });

  it("cuts a line at its backticks so a command can be shown as code", () => {
    assert.deepEqual(splitSandboxInlineCode("Cloud MicroVMs via your local `boxd` CLI."), [
      { text: "Cloud MicroVMs via your local ", code: false },
      { text: "boxd", code: true },
      { text: " CLI.", code: false },
    ]);
    assert.deepEqual(splitSandboxInlineCode("`boxd login`"), [{ text: "boxd login", code: true }]);
    assert.deepEqual(splitSandboxInlineCode("plain"), [{ text: "plain", code: false }]);
    assert.deepEqual(splitSandboxInlineCode(""), []);
  });

  it("leaves a line alone when a backtick has no partner", () => {
    // why: a provider's own words can hold a stray backtick, and the rest of the line is not a command
    assert.deepEqual(splitSandboxInlineCode("it's 5 o`clock"), [
      { text: "it's 5 o`clock", code: false },
    ]);
    assert.deepEqual(splitSandboxInlineCode("run `boxd login` or `boxd"), [
      { text: "run `boxd login` or `boxd", code: false },
    ]);
    assert.deepEqual(splitSandboxInlineCode("`"), [{ text: "`", code: false }]);
  });

  it("names a profile once when it is still called after its provider", () => {
    assert.equal(sandboxProfileNamedAfterProvider({ name: "boat.dev", kind: "boat" }), true);
    assert.equal(sandboxProfileNamedAfterProvider({ name: "Boat.dev 2", kind: "boat" }), true);
    assert.equal(sandboxProfileNamedAfterProvider({ name: "Staging", kind: "boat" }), false);

    assert.equal(sandboxProfileCaption({ name: "boat.dev 2", kind: "boat" }), "boat.dev 2");
    assert.equal(sandboxProfileCaption({ name: "Staging", kind: "boat" }), "boat.dev · Staging");
    assert.equal(
      sandboxProfileCaption({ name: "Lab rack", kind: "rackbay" }),
      "Rackbay · Lab rack",
    );
  });
});

describe("what the host already has", () => {
  const detect: SandboxDetectResponse = {
    providers: [
      detection("boat", { auth_env_present: true, cli_installed: true }),
      detection("boxd", { cli_installed: true }),
      detection("e2b"),
      detection("custom_cli", {
        discovered_clis: ["helmroom-sandbox-acme", "helmroom-sandbox-lab"],
      }),
    ],
  };

  it("finds the report for a kind, and nothing when the host was never looked at", () => {
    assert.equal(findSandboxDetection(detect, "boat")?.auth_env_present, true);
    assert.equal(findSandboxDetection(detect, "daytona"), null);
    assert.equal(findSandboxDetection(null, "boat"), null);
    assert.equal(findSandboxDetection(undefined, "boat"), null);
  });

  it("marks a provider ready when the daemon holds its credential variable", () => {
    const badge = sandboxReadyBadge(findSandboxDetection(detect, "boat"));
    assert.equal(badge?.label, "BOAT_API_KEY ready");
    assert.match(badge?.title ?? "", /never leaves the daemon/);
  });

  it("marks boxd ready by its program, never by a token alone", () => {
    assert.equal(sandboxReadyBadge(findSandboxDetection(detect, "boxd"))?.label, "boxd CLI ready");
    assert.equal(sandboxReadyBadge(detection("boxd", { auth_env_present: true })), null);
  });

  it("counts the custom drivers it found", () => {
    assert.equal(
      sandboxReadyBadge(findSandboxDetection(detect, "custom_cli"))?.label,
      "2 drivers found",
    );
    assert.equal(
      sandboxReadyBadge(detection("custom_cli", { discovered_clis: ["helmroom-sandbox-acme"] }))
        ?.label,
      "1 driver found",
    );
    assert.equal(sandboxReadyBadge(detection("custom_cli")), null);
  });

  it("shows no badge when nothing is ready or nothing is known", () => {
    assert.equal(sandboxReadyBadge(findSandboxDetection(detect, "e2b")), null);
    assert.equal(sandboxReadyBadge(null), null);
  });
});

describe("naming a profile without asking", () => {
  it("calls a profile by its provider", () => {
    assert.equal(sandboxProfileBaseName("boat"), "boat.dev");
    assert.equal(sandboxProfileBaseName("boxd"), "boxd.sh");
    assert.equal(sandboxProfileBaseName("e2b"), "E2B");
    assert.equal(sandboxProfileBaseName("daytona"), "Daytona");
    assert.equal(sandboxProfileBaseName("fly_sprites"), "Fly Sprites");
    assert.equal(sandboxProfileBaseName("rackbay"), "Rackbay");
    assert.equal(sandboxProfileBaseName("local"), "This machine");
  });

  it("calls a custom driver by its program", () => {
    assert.equal(sandboxProfileBaseName("custom_cli", "helmroom-sandbox-acme"), "helmroom-sandbox-acme");
    assert.equal(
      sandboxProfileBaseName("custom_cli", "/opt/bin/helmroom-sandbox-acme"),
      "helmroom-sandbox-acme",
    );
    assert.equal(
      sandboxProfileBaseName("custom_cli", "C:\\tools\\helmroom-sandbox-acme.exe"),
      "helmroom-sandbox-acme",
    );
    assert.equal(sandboxProfileBaseName("custom_cli", "  "), "Custom CLI");
    assert.equal(sandboxCliDisplayName("helmroom-sandbox-lab.cmd"), "helmroom-sandbox-lab");
  });

  it("adds a number once the name is taken, whatever its letter case", () => {
    assert.equal(nextSandboxProfileName("boat.dev", []), "boat.dev");
    assert.equal(nextSandboxProfileName("boat.dev", ["Rack one"]), "boat.dev");
    assert.equal(nextSandboxProfileName("boat.dev", ["boat.dev"]), "boat.dev 2");
    assert.equal(nextSandboxProfileName("boat.dev", ["BOAT.DEV"]), "boat.dev 2");
    assert.equal(nextSandboxProfileName("boat.dev", ["boat.dev", "boat.dev 2"]), "boat.dev 3");
    assert.equal(nextSandboxProfileName("boat.dev", ["boat.dev", "boat.dev 3"]), "boat.dev 2");
    assert.equal(nextSandboxProfileName("boat.dev", [" boat.dev "]), "boat.dev 2");
  });

  it("never passes the length a profile name may have", () => {
    const long = "x".repeat(120);
    const first = nextSandboxProfileName(long, []);
    assert.equal([...first].length, 80);
    const second = nextSandboxProfileName(long, [first]);
    assert.equal([...second].length, 80);
    assert.ok(second.endsWith(" 2"));
    assert.notEqual(second.toLowerCase(), first.toLowerCase());
  });

  it("names a new profile from its kind and the profiles that exist", () => {
    const existing = [{ name: "boat.dev" }, { name: "E2B" }];
    assert.equal(autoSandboxProfileName("boat", "", existing), "boat.dev 2");
    assert.equal(autoSandboxProfileName("daytona", "", existing), "Daytona");
    assert.equal(
      autoSandboxProfileName("custom_cli", "helmroom-sandbox-acme", existing),
      "helmroom-sandbox-acme",
    );
  });

  it("keeps a name the person typed", () => {
    const typed = form("boat", { name: "  Staging boats " });
    assert.ok(
      withSandboxProfileName(typed, [{ name: "boat.dev" }]) === typed,
      "the form is handed back as it was",
    );
    assert.equal(withSandboxProfileName(form("boat"), [{ name: "boat.dev" }]).name, "boat.dev 2");
  });
});

describe("driver settings kept as JSON", () => {
  it("reads the settings as an object, and refuses text that is not one", () => {
    assert.deepEqual(parseSandboxExtraConfig(""), {});
    assert.deepEqual(parseSandboxExtraConfig("  "), {});
    assert.deepEqual(parseSandboxExtraConfig('{"type":"large"}'), { type: "large" });
    assert.equal(parseSandboxExtraConfig("[1,2]"), null);
    assert.equal(parseSandboxExtraConfig('"text"'), null);
    assert.equal(parseSandboxExtraConfig("{broken"), null);
  });

  it("sets one setting and leaves every other key as it was", () => {
    const before = '{"workspace_dir":"/srv/work","upload_cli":true,"future_key":{"a":1}}';
    const after = writeSandboxExtraSettings(before, { type: "large" });
    assert.deepEqual(JSON.parse(after), {
      workspace_dir: "/srv/work",
      upload_cli: true,
      future_key: { a: 1 },
      type: "large",
    });
  });

  it("removes a setting for null or blank text, and ends with no text at all when none is left", () => {
    assert.deepEqual(
      JSON.parse(writeSandboxExtraSettings('{"type":"large","upload_cli":false}', { type: null })),
      { upload_cli: false },
    );
    assert.equal(writeSandboxExtraSettings('{"type":"large"}', { type: "  " }), "");
    assert.equal(writeSandboxExtraSettings("", { type: "" }), "");
  });

  it("hands the text back untouched when nothing changes, so an edit that changes nothing sends nothing", () => {
    const spaced = '{ "type": "large",\n  "upload_cli": true }';
    assert.equal(writeSandboxExtraSettings(spaced, { type: "large" }), spaced);
    assert.equal(writeSandboxExtraSettings(spaced, { region: null }), spaced);
    assert.equal(writeSandboxExtraSettings(spaced, {}), spaced);
  });

  it("never overwrites text that is not one JSON object", () => {
    assert.equal(writeSandboxExtraSettings("{broken", { type: "large" }), "{broken");
    assert.equal(writeSandboxExtraSettings("[1]", { type: "large" }), "[1]");
  });

  it("trims text it stores and keeps numbers and booleans as they are", () => {
    assert.deepEqual(
      JSON.parse(writeSandboxExtraSettings("", { region: " fra ", cli_timeout_secs: 120, upload_cli: false })),
      { region: "fra", cli_timeout_secs: 120, upload_cli: false },
    );
  });

  it("reads every setting the form has a control for", () => {
    const native = readSandboxNativeSettings(
      JSON.stringify({
        type: "large",
        region: "fra",
        user: "agent",
        envd_url: "https://envd.internal",
        toolbox_url: "https://toolbox.internal",
        api_version: "2",
        cpu: "dedicated:4",
        cli_timeout_secs: 300,
        workspace_dir: "/srv/work",
        state_dir: "/srv/state",
      }),
    );
    assert.deepEqual(native, {
      boatType: "large",
      boxdRegion: "fra",
      e2bUser: "agent",
      e2bEnvdUrl: "https://envd.internal",
      daytonaToolboxUrl: "https://toolbox.internal",
      spritesApiVersion: "2",
      rackbayCpu: "dedicated:4",
      cliTimeoutSecs: "300",
      workspaceDir: "/srv/work",
      stateDir: "/srv/state",
    });
  });

  it("reads nothing set from empty or broken text, and ignores values of the wrong type", () => {
    const empty = {
      boatType: "",
      boxdRegion: "",
      e2bUser: "",
      e2bEnvdUrl: "",
      daytonaToolboxUrl: "",
      spritesApiVersion: "auto",
      rackbayCpu: "",
      cliTimeoutSecs: "",
      workspaceDir: "",
      stateDir: "",
    };
    assert.deepEqual(readSandboxNativeSettings(""), empty);
    assert.deepEqual(readSandboxNativeSettings("{broken"), empty);
    assert.deepEqual(
      readSandboxNativeSettings('{"type":4,"region":null,"cli_timeout_secs":-3,"cpu":["x"]}'),
      empty,
    );
  });

  it("understands every spelling the Sprites driver accepts for a generation", () => {
    const read = (value: unknown) =>
      readSandboxNativeSettings(JSON.stringify({ api_version: value })).spritesApiVersion;
    assert.equal(read("auto"), "auto");
    assert.equal(read("1"), "1");
    assert.equal(read("sprites_1"), "1");
    assert.equal(read("2026-01-09"), "1");
    assert.equal(read("2"), "2");
    assert.equal(read("sprites_2"), "2");
    assert.equal(read("2026-12-01"), "2");
    assert.equal(read("2030-01-01"), "other");
    assert.equal(read(2), "auto");
  });

  it("reads a CLI timeout written as a number or as digits", () => {
    const read = (value: unknown) =>
      readSandboxNativeSettings(JSON.stringify({ cli_timeout_secs: value })).cliTimeoutSecs;
    assert.equal(read(120), "120");
    assert.equal(read("900"), "900");
    assert.equal(read(1.5), "");
    assert.equal(read("soon"), "");
    assert.equal(read(0), "");
  });

  it("writes only the settings a kind reads", () => {
    assert.equal(writeSandboxNativeSettings("boat", "", { boatType: "large" }), '{"type":"large"}');
    assert.equal(writeSandboxNativeSettings("e2b", "", { boatType: "large" }), "");
    assert.equal(writeSandboxNativeSettings("boxd", "", { boxdRegion: "fra" }), '{"region":"fra"}');
    assert.equal(writeSandboxNativeSettings("boat", "", { boxdRegion: "fra" }), "");
    assert.deepEqual(
      JSON.parse(
        writeSandboxNativeSettings("e2b", "", { e2bUser: "agent", e2bEnvdUrl: "https://envd.internal" }),
      ),
      { user: "agent", envd_url: "https://envd.internal" },
    );
    assert.equal(
      writeSandboxNativeSettings("daytona", "", { daytonaToolboxUrl: "https://toolbox.internal" }),
      '{"toolbox_url":"https://toolbox.internal"}',
    );
    assert.equal(
      writeSandboxNativeSettings("rackbay", "", { rackbayCpu: "dedicated:2" }),
      '{"cpu":"dedicated:2"}',
    );
    assert.equal(writeSandboxNativeSettings("daytona", "", { rackbayCpu: "dedicated:2" }), "");
  });

  it("writes the Sprites generation as text and leaves it out for Auto", () => {
    assert.equal(
      writeSandboxNativeSettings("fly_sprites", "", { spritesApiVersion: "2" }),
      '{"api_version":"2"}',
    );
    assert.equal(
      writeSandboxNativeSettings("fly_sprites", '{"api_version":"1"}', { spritesApiVersion: "auto" }),
      "",
    );
    assert.equal(
      writeSandboxNativeSettings("fly_sprites", '{"api_version":"sprites_1","upload_cli":true}', {
        spritesApiVersion: "auto",
      }),
      '{"upload_cli":true}',
    );
  });

  it("writes a CLI timeout as a number, for the two kinds that run a program", () => {
    assert.equal(
      writeSandboxNativeSettings("custom_cli", "", { cliTimeoutSecs: "300" }),
      '{"cli_timeout_secs":300}',
    );
    assert.equal(
      writeSandboxNativeSettings("boxd", "", { cliTimeoutSecs: "120" }),
      '{"cli_timeout_secs":120}',
    );
    assert.equal(writeSandboxNativeSettings("boat", "", { cliTimeoutSecs: "120" }), "");
    assert.equal(
      writeSandboxNativeSettings("custom_cli", '{"cli_timeout_secs":300}', { cliTimeoutSecs: "" }),
      "",
    );
  });

  it("writes the guest folders for every kind with a provider, and nothing for local", () => {
    assert.equal(
      writeSandboxNativeSettings("daytona", "", { workspaceDir: "/srv/work" }),
      '{"workspace_dir":"/srv/work"}',
    );
    assert.equal(
      writeSandboxNativeSettings("custom_cli", "", { stateDir: "/srv/state" }),
      '{"state_dir":"/srv/state"}',
    );
    assert.equal(writeSandboxNativeSettings("local", "", { workspaceDir: "/srv/work" }), "");
  });

  it("round-trips a hand-written profile through the form without losing a key", () => {
    const stored = '{"upload_cli":false,"workspace_dir":"/srv/work","type":"small","note":"mine"}';
    const next = writeSandboxNativeSettings("boat", stored, { boatType: "xlarge" });
    assert.deepEqual(JSON.parse(next), {
      upload_cli: false,
      workspace_dir: "/srv/work",
      type: "xlarge",
      note: "mine",
    });
    assert.equal(readSandboxNativeSettings(next).boatType, "xlarge");
    assert.equal(readSandboxNativeSettings(next).workspaceDir, "/srv/work");
  });

  it("tells the Rackbay CPU classes apart", () => {
    assert.equal(sandboxRackbayCpuClass(""), "shared");
    assert.equal(sandboxRackbayCpuClass("shared:4"), "shared");
    assert.equal(sandboxRackbayCpuClass("dedicated:2"), "dedicated");
    assert.equal(sandboxRackbayCpuClass("dedicated"), "dedicated");
    assert.equal(sandboxRackbayCpuClass("burst:8"), "other");
  });

  it("names a dedicated core count from the vCPU field, two when it is empty", () => {
    assert.equal(sandboxRackbayCpuSetting("shared", "8"), "");
    assert.equal(sandboxRackbayCpuSetting("dedicated", "8"), "dedicated:8");
    assert.equal(sandboxRackbayCpuSetting("dedicated", ""), "dedicated:2");
    assert.equal(sandboxRackbayCpuSetting("dedicated", "abc"), "dedicated:2");
    assert.equal(sandboxRackbayCpuSetting("dedicated", "900"), "dedicated:2");
  });
});

describe("the boat machine size", () => {
  it("offers the four sizes of the driver, smallest first", () => {
    assert.deepEqual(
      SANDBOX_BOAT_SIZES.map((size) => [size.type, size.label, size.spec]),
      [
        ["small", "Small", "2 vCPU · 4 GB"],
        ["default", "Default", "4 vCPU · 8 GB"],
        ["large", "Large", "8 vCPU · 16 GB"],
        ["xlarge", "XLarge", "16 vCPU · 32 GB"],
      ],
    );
    assert.equal(SANDBOX_BOAT_DEFAULT_TYPE, "default");
  });

  it("starts a new boat profile on the default size and on no JSON a person has to see", () => {
    const fresh = newSandboxProviderForm("boat");
    assert.equal(fresh.extraConfigJson, '{"type":"default"}');
    assert.equal(resolveSandboxBoatSize(fresh)?.type, "default");
    assert.equal(fresh.name, "");
    assert.equal(fresh.ttlSecs, "");
  });

  it("follows an explicit type before any numbers", () => {
    const size = resolveSandboxBoatSize({
      extraConfigJson: '{"type":"large"}',
      vcpu: "2",
      memoryMib: "1024",
    });
    assert.equal(size?.type, "large");
  });

  it("picks the smallest size that holds the profile's vCPU and memory, as the driver does", () => {
    const pick = (vcpu: string, memoryMib: string) =>
      resolveSandboxBoatSize({ extraConfigJson: "", vcpu, memoryMib })?.type ?? null;
    assert.equal(pick("2", "4096"), "small");
    assert.equal(pick("2", ""), "small");
    assert.equal(pick("3", ""), "default");
    assert.equal(pick("", "8192"), "default");
    assert.equal(pick("", "8193"), "large");
    assert.equal(pick("16", "32768"), "xlarge");
    assert.equal(pick("64", "999999"), "xlarge");
  });

  it("shows no size when none is set or the type is one this console does not know", () => {
    assert.equal(resolveSandboxBoatSize({ extraConfigJson: "", vcpu: "", memoryMib: "" }), null);
    assert.equal(
      resolveSandboxBoatSize({ extraConfigJson: '{"type":"gpu"}', vcpu: "2", memoryMib: "" }),
      null,
    );
  });
});

describe("duration choices", () => {
  const labels = (id: Parameters<typeof sandboxDurationPresets>[0], field = "") =>
    sandboxDurationPresets(id, field).map((preset) => [preset.label, preset.secs]);

  it("offers the choices each provider's control has", () => {
    assert.deepEqual(labels("boat_auto_stop"), [
      ["Never", null],
      ["1h", 3600],
      ["4h", 14_400],
      ["24h", 86_400],
    ]);
    assert.deepEqual(labels("e2b_lifetime"), [
      ["1h", 3600],
      ["4h", 14_400],
      ["24h", 86_400],
    ]);
    assert.deepEqual(labels("daytona_auto_stop"), [
      ["15m", 900],
      ["1h", 3600],
      ["4h", 14_400],
      ["Daytona default", null],
    ]);
    // why: E2B has one timer, so the choice without a time is "off": the lifetime keeps the timer
    assert.deepEqual(labels("e2b_idle_pause"), [
      ["Off", null],
      ["15m", 900],
      ["1h", 3600],
      ["4h", 14_400],
    ]);
    assert.deepEqual(labels("sprites_idle"), [
      ["Sprites default", null],
      ["5m", 300],
      ["15m", 900],
      ["1h", 3600],
    ]);
    assert.deepEqual(labels("idle_pause"), [
      ["Provider default", null],
      ["15m", 900],
      ["1h", 3600],
      ["4h", 14_400],
    ]);
    assert.deepEqual(labels("ttl"), [
      ["Never", null],
      ["1h", 3600],
      ["24h", 86_400],
      ["7d", 604_800],
    ]);
    assert.deepEqual(labels("cli_timeout"), [
      ["60s", null],
      ["2m", 120],
      ["5m", 300],
      ["15m", 900],
    ]);
  });

  it("adds a stored time that is none of the choices, so opening the form never hides it", () => {
    assert.deepEqual(labels("boat_auto_stop", "7200").at(-1), ["2 h", 7200]);
    assert.equal(labels("boat_auto_stop", "7200").length, 5);
    assert.equal(labels("boat_auto_stop", "3600").length, 4);
    assert.equal(labels("boat_auto_stop", "").length, 4);
    assert.equal(labels("boat_auto_stop", "soon").length, 4);
  });

  it("marks the choice a field holds, and the one without a time for an empty field", () => {
    const [never, hour] = sandboxDurationPresets("boat_auto_stop");
    assert.ok(never && hour);
    assert.equal(sandboxDurationSelected(never, ""), true);
    assert.equal(sandboxDurationSelected(never, "3600"), false);
    assert.equal(sandboxDurationSelected(hour, "3600"), true);
    assert.equal(sandboxDurationSelected(hour, ""), false);
    assert.equal(sandboxDurationField(never), "");
    assert.equal(sandboxDurationField(hour), "3600");
  });

  it("leaves every E2B lifetime unselected for an empty field", () => {
    assert.equal(
      sandboxDurationPresets("e2b_lifetime").some((preset) => sandboxDurationSelected(preset, "")),
      false,
    );
  });

  it("only offers times the daemon accepts", () => {
    for (const id of ["boat_auto_stop", "e2b_lifetime", "ttl"] as const) {
      for (const preset of sandboxDurationPresets(id)) {
        const errors = validateSandboxProfileForm(
          form("boat", { name: "x", ttlSecs: sandboxDurationField(preset) }),
        );
        assert.equal(errors.ttlSecs, undefined, `${id} ${preset.label}`);
      }
    }
    for (const id of ["daytona_auto_stop", "e2b_idle_pause", "sprites_idle", "idle_pause"] as const) {
      for (const preset of sandboxDurationPresets(id)) {
        const errors = validateSandboxProfileForm(
          form("daytona", { name: "x", idlePauseSecs: sandboxDurationField(preset) }),
        );
        assert.equal(errors.idlePauseSecs, undefined, `${id} ${preset.label}`);
      }
    }
  });
});

describe("the size and time settings a provider is told", () => {
  const used = (kind: SandboxKind, extraConfigJson = "") =>
    Object.entries(sandboxKindSettings(kind, extraConfigJson))
      .filter(([, value]) => value)
      .map(([key]) => key);

  it("follows what each driver passes on", () => {
    const all = ["image", "vcpu", "memory", "disk", "idlePause", "ttl"];
    assert.deepEqual(used("rackbay"), all);
    assert.deepEqual(used("daytona"), all);
    assert.deepEqual(used("custom_cli"), all);
    assert.deepEqual(used("boxd"), ["image", "vcpu", "memory", "idlePause", "ttl"]);
    assert.deepEqual(used("e2b"), ["image", "vcpu", "memory", "idlePause", "ttl"]);
    assert.deepEqual(used("boat"), ["image", "vcpu", "memory", "ttl"]);
    assert.deepEqual(used("local"), []);
  });

  it("gives Sprites an image, a size and an idle time only for a profile held to Sprites 2", () => {
    assert.deepEqual(used("fly_sprites"), []);
    assert.deepEqual(used("fly_sprites", '{"api_version":"1"}'), []);
    assert.deepEqual(used("fly_sprites", "{not json"), []);
    for (const spelling of ["2", "sprites_2", "2026-12-01"]) {
      assert.deepEqual(
        used("fly_sprites", JSON.stringify({ api_version: spelling })),
        ["image", "vcpu", "memory", "disk", "idlePause"],
        spelling,
      );
    }
  });

  it("knows no setting for a kind it has never heard of", () => {
    assert.deepEqual(Object.values(sandboxKindSettings("teleport")), [false, false, false, false, false, false]);
  });
});

describe("where the credential comes from", () => {
  const ready = detection("boat", { auth_env_present: true });
  const bare = detection("boat");

  it("prefers what was typed, then what is stored, then the daemon's variable", () => {
    assert.equal(sandboxCredentialSource(form("boat", { secretValue: "boat_k" }), ready, true), "typed");
    assert.equal(sandboxCredentialSource(form("boat"), ready, true), "stored");
    assert.equal(sandboxCredentialSource(form("boat"), ready, false), "env");
    assert.equal(sandboxCredentialSource(form("boat"), bare, false), "missing");
  });

  it("falls back to the variable when the stored credential is being removed", () => {
    assert.equal(sandboxCredentialSource(form("boat", { clearSecret: true }), ready, true), "env");
    assert.equal(sandboxCredentialSource(form("boat", { clearSecret: true }), bare, true), "missing");
  });

  it("cannot tell for a variable of the person's own choosing, or when the host was never looked at", () => {
    assert.equal(
      sandboxCredentialSource(form("boat", { authEnvVar: "MY_BOAT_KEY" }), ready, false),
      "unknown",
    );
    assert.equal(sandboxCredentialSource(form("boat"), null, false), "unknown");
    assert.equal(
      sandboxCredentialSource(form("boat", { authEnvVar: "BOAT_API_KEY" }), ready, false),
      "env",
    );
  });

  it("needs none for a local profile", () => {
    assert.equal(sandboxCredentialSource(form("local"), null, false), "none");
  });

  it("knows which providers refuse every call without a credential", () => {
    assert.deepEqual(
      SANDBOX_KINDS.filter((kind) => sandboxKindNeedsSecret(kind)),
      ["rackbay", "boat", "e2b", "daytona", "fly_sprites"],
    );
  });

  it("says whether the daemon's own variable can be used with nothing typed", () => {
    assert.equal(sandboxEnvCredentialReady(form("boat"), ready), true);
    assert.equal(sandboxEnvCredentialReady(form("boat", { secretValue: "boat_k" }), ready), true);
    assert.equal(sandboxEnvCredentialReady(form("boat"), bare), false);
    assert.equal(sandboxEnvCredentialReady(form("boat"), null), false);
    assert.equal(sandboxEnvCredentialReady(form("boat", { authEnvVar: "OTHER" }), ready), false);
  });

  it("names the variable the daemon would read", () => {
    assert.equal(sandboxCredentialEnvVar(form("boat"), KINDS, ready), "BOAT_API_KEY");
    assert.equal(sandboxCredentialEnvVar(form("boat"), KINDS, null), "BOAT_API_KEY");
    assert.equal(sandboxCredentialEnvVar(form("boat"), [], ready), "BOAT_API_KEY");
    assert.equal(sandboxCredentialEnvVar(form("boat"), [], null), "");
    assert.equal(
      sandboxCredentialEnvVar(form("boat", { authEnvVar: " MY_KEY " }), KINDS, ready),
      "MY_KEY",
    );
  });

  it("uses the words each provider uses for its credential", () => {
    assert.equal(sandboxCredentialNoun("boat"), "API key");
    assert.equal(sandboxCredentialNoun("e2b"), "API key");
    assert.equal(sandboxCredentialNoun("daytona"), "API key");
    assert.equal(sandboxCredentialNoun("fly_sprites"), "token");
    assert.equal(sandboxCredentialNoun("rackbay"), "token");
    assert.deepEqual(sandboxCredentialCopy("boat"), {
      label: "API key",
      placeholder: "boat_...",
      helper: "Create one in your boat.dev dashboard, or run `boat api-key create helmroom`.",
      link: { href: "https://boat.dev", label: "boat.dev" },
      command: "boat api-key create helmroom",
    });
    // why: a token signs the boxd program in, and is never a way around installing it
    assert.match(sandboxCredentialCopy("boxd").helper, /never replaces the CLI/);
    assert.equal(sandboxCredentialCopy("e2b").placeholder, "e2b_...");
    assert.equal(sandboxCredentialCopy("boxd").label, "API token");
    assert.equal(sandboxCredentialCopy("local").label, "");
  });
});

describe("a provider's starting form", () => {
  it("starts from the kind's defaults with nothing typed", () => {
    for (const kind of SANDBOX_KINDS) {
      const fresh = newSandboxProviderForm(kind);
      assert.equal(fresh.kind, kind);
      assert.equal(fresh.name, "");
      assert.equal(fresh.secretValue, "");
      assert.equal(fresh.enabled, true);
      assert.equal(fresh.topology, "shared_captain");
    }
    assert.equal(newSandboxProviderForm("e2b").extraConfigJson, "");
  });

  it("picks the one custom driver the host has, and none when there is a choice", () => {
    const one = detection("custom_cli", { discovered_clis: ["helmroom-sandbox-acme"] });
    const two = detection("custom_cli", {
      discovered_clis: ["helmroom-sandbox-acme", "helmroom-sandbox-lab"],
    });
    assert.equal(newSandboxProviderForm("custom_cli", one).cliCommand, "helmroom-sandbox-acme");
    assert.equal(newSandboxProviderForm("custom_cli", two).cliCommand, "");
    assert.equal(newSandboxProviderForm("custom_cli", null).cliCommand, "");
  });
});

describe("checking a quick-connect form", () => {
  it("accepts boat with nothing typed when the daemon holds the key", () => {
    const result = checkSandboxConnectForm(newSandboxProviderForm("boat"), {
      kinds: KINDS,
      profiles: [],
      detection: detection("boat", { auth_env_present: true }),
      testing: true,
    });
    assert.deepEqual(result, { errors: {}, ok: true });
  });

  it("asks for the key before a test the provider would refuse", () => {
    const result = checkSandboxConnectForm(newSandboxProviderForm("boat"), {
      kinds: KINDS,
      detection: detection("boat"),
      testing: true,
    });
    assert.equal(result.ok, false);
    assert.equal(
      result.errors.secretValue,
      "Enter the API key, or start the daemon with BOAT_API_KEY set.",
    );
  });

  it("lets a profile be saved untested before its key exists", () => {
    const result = checkSandboxConnectForm(newSandboxProviderForm("boat"), {
      kinds: KINDS,
      detection: detection("boat"),
      testing: false,
    });
    assert.deepEqual(result, { errors: {}, ok: true });
  });

  it("does not guess when the host could not be looked at", () => {
    const result = checkSandboxConnectForm(newSandboxProviderForm("e2b"), {
      kinds: KINDS,
      detection: null,
      testing: true,
    });
    assert.equal(result.ok, true);
  });

  it("never asks boxd or a custom driver for a token", () => {
    assert.equal(
      checkSandboxConnectForm(newSandboxProviderForm("boxd"), {
        kinds: KINDS,
        detection: detection("boxd"),
        testing: true,
      }).ok,
      true,
    );
    assert.equal(
      checkSandboxConnectForm(form("custom_cli", { cliCommand: "helmroom-sandbox-acme" }), {
        kinds: KINDS,
        detection: detection("custom_cli"),
        testing: true,
      }).ok,
      true,
    );
  });

  it("needs the rack address for Rackbay and the program for a custom driver", () => {
    const rack = checkSandboxConnectForm(form("rackbay", { secretValue: "t" }), {
      kinds: KINDS,
      detection: detection("rackbay"),
      testing: true,
    });
    assert.match(rack.errors.endpointUrl ?? "", /rack's address/);
    const driver = checkSandboxConnectForm(form("custom_cli"), {
      kinds: KINDS,
      detection: detection("custom_cli"),
      testing: true,
    });
    assert.match(driver.errors.cliCommand ?? "", /driver program/);
  });

  it("accepts a stored credential for a test of an edit, and asks once it is being removed", () => {
    const stored = profile({ has_secret: true });
    const kept = checkSandboxConnectForm(sandboxProfileToForm(stored), {
      kinds: KINDS,
      detection: detection("boat"),
      hasStoredSecret: true,
      editing: true,
      testing: true,
    });
    assert.equal(kept.ok, true);
    const cleared = checkSandboxConnectForm(
      { ...sandboxProfileToForm(stored), clearSecret: true },
      {
        kinds: KINDS,
        detection: detection("boat"),
        hasStoredSecret: true,
        editing: true,
        testing: true,
      },
    );
    assert.equal(cleared.ok, false);
    // why: with the key set to be removed there is no box to type in, so the way out named first is to keep it
    assert.equal(
      cleared.errors.secretValue,
      "A test needs a credential. Keep the stored API key, or start the daemon with BOAT_API_KEY set.",
    );
  });

  it("names a new profile by itself, and asks for the name of a saved one", () => {
    const created = checkSandboxConnectForm(form("local"), { testing: false });
    assert.equal(created.ok, true);
    const edited = checkSandboxConnectForm(form("local"), { editing: true, testing: false });
    assert.equal(edited.errors.name, "Give the profile a name.");
  });

  it("keeps the daemon's own rules for every field", () => {
    const result = checkSandboxConnectForm(
      form("boat", { endpointUrl: "http://boat.example.com", callbackUrl: "ftp://x" }),
      { kinds: KINDS, detection: detection("boat", { auth_env_present: true }), testing: true },
    );
    assert.ok(result.errors.endpointUrl);
    assert.ok(result.errors.callbackUrl);
    assert.equal(result.ok, false);
  });
});

describe("the requests a quick connect sends", () => {
  it("creates a tested boat profile with no name typed and no credential in the body", () => {
    const body = buildSandboxConnectRequest(newSandboxProviderForm("boat"), {
      kinds: KINDS,
      profiles: [{ name: "boat.dev" }],
      verify: true,
    });
    assert.deepEqual(body, {
      name: "boat.dev 2",
      kind: "boat",
      topology: "shared_captain",
      network_isolated: false,
      extra_config_json: '{"type":"default"}',
      enabled: true,
      is_default: false,
      verify_on_create: true,
    });
  });

  it("carries the typed key, the size and the auto-stop of a boat profile", () => {
    const filled = {
      ...newSandboxProviderForm("boat"),
      secretValue: "  boat_secret  ",
      ttlSecs: "14400",
      extraConfigJson: writeSandboxNativeSettings("boat", '{"type":"default"}', { boatType: "large" }),
    };
    const body = buildSandboxConnectRequest(filled, { kinds: KINDS, profiles: [], verify: true });
    assert.equal(body.name, "boat.dev");
    assert.equal(body.secret_value, "boat_secret");
    assert.equal(body.ttl_secs, 14_400);
    assert.equal(body.extra_config_json, '{"type":"large"}');
    assert.equal(body.idle_pause_secs, undefined);
    assert.equal(body.default_vcpu, undefined);
    assert.equal(body.verify_on_create, true);
  });

  it("leaves the flag out when saving without a test", () => {
    const body = buildSandboxConnectRequest(newSandboxProviderForm("e2b"), {
      kinds: KINDS,
      profiles: [],
      verify: false,
    });
    assert.equal("verify_on_create" in body, false);
    assert.equal(body.name, "E2B");
  });

  it("never asks to verify a local profile, which has no provider", () => {
    const body = buildSandboxConnectRequest(form("local"), { kinds: KINDS, profiles: [], verify: true });
    assert.equal("verify_on_create" in body, false);
    assert.deepEqual(body, {
      name: "This machine",
      kind: "local",
      topology: "shared_captain",
      network_isolated: false,
      enabled: true,
      is_default: false,
    });
  });

  it("names a custom driver's profile by its program", () => {
    const body = buildSandboxConnectRequest(
      form("custom_cli", { cliCommand: "helmroom-sandbox-acme" }),
      { kinds: KINDS, profiles: [], verify: true },
    );
    assert.equal(body.name, "helmroom-sandbox-acme");
    assert.equal(body.cli_command, "helmroom-sandbox-acme");
  });

  it("checks unsaved settings with only what was set", () => {
    assert.deepEqual(buildSandboxProbePreviewRequest(form("e2b"), null, KINDS), { kind: "e2b" });
    assert.deepEqual(
      buildSandboxProbePreviewRequest(
        form("rackbay", {
          endpointUrl: " https://rack.internal:7610 ",
          secretValue: " tok ",
          authEnvVar: "RACK_TOKEN",
          extraConfigJson: '{"cpu":"dedicated:2"}',
        }),
        null,
        KINDS,
      ),
      {
        kind: "rackbay",
        endpoint_url: "https://rack.internal:7610",
        secret_value: "tok",
        auth_env_var: "RACK_TOKEN",
        extra_config_json: '{"cpu":"dedicated:2"}',
      },
    );
  });

  it("names the profile in a check of an edit, so its stored credential is used", () => {
    const stored = profile({ id: "sbx-9", has_secret: true, extra_config_json: '{"type":"small"}' });
    assert.deepEqual(buildSandboxProbePreviewRequest(sandboxProfileToForm(stored), stored, KINDS), {
      kind: "boat",
      extra_config_json: '{"type":"small"}',
      existing_profile_id: "sbx-9",
    });
  });

  it("says so when the edit removes the stored credential", () => {
    const stored = profile({ id: "sbx-9", has_secret: true });
    const body = buildSandboxProbePreviewRequest(
      { ...sandboxProfileToForm(stored), clearSecret: true },
      stored,
      KINDS,
    );
    assert.equal(body.clear_secret, true);
    assert.equal(body.existing_profile_id, "sbx-9");
    assert.equal("secret_value" in body, false);
    const untouched = buildSandboxProbePreviewRequest(sandboxProfileToForm(stored), stored, KINDS);
    assert.equal("clear_secret" in untouched, false);
  });

  it("sends a typed credential in place of the stored one, and a program only for kinds that run one", () => {
    const stored = profile({ id: "sbx-9", kind: "boxd", name: "boxd.sh", has_secret: true });
    const body = buildSandboxProbePreviewRequest(
      { ...sandboxProfileToForm(stored), secretValue: "new", cliCommand: "/opt/boxd" },
      stored,
      KINDS,
    );
    assert.equal(body.secret_value, "new");
    assert.equal(body.cli_command, "/opt/boxd");
    assert.equal(
      "cli_command" in buildSandboxProbePreviewRequest(form("boat", { cliCommand: "x" }), null, KINDS),
      false,
    );
  });

  it("changes one driver setting of a saved profile and sends nothing else", () => {
    const stored = profile({
      has_secret: true,
      extra_config_json: '{"upload_cli":false,"type":"small"}',
      ttl_secs: 3600,
    });
    const edited = {
      ...sandboxProfileToForm(stored),
      extraConfigJson: writeSandboxNativeSettings("boat", stored.extra_config_json, {
        boatType: "large",
      }),
    };
    assert.deepEqual(buildUpdateSandboxProfileRequest(edited, stored, KINDS), {
      extra_config_json: '{"upload_cli":false,"type":"large"}',
    });
    const same = {
      ...sandboxProfileToForm(stored),
      extraConfigJson: writeSandboxNativeSettings("boat", stored.extra_config_json, {
        boatType: "small",
      }),
    };
    assert.deepEqual(buildUpdateSandboxProfileRequest(same, stored, KINDS), {});
  });
});

describe("accounts that can sign in inside a VM", () => {
  const account = (overrides: Partial<Parameters<typeof accountWorksInSandbox>[0]> = {}) => ({
    enabled: true,
    env_var_name: "ANTHROPIC_API_KEY",
    has_secret: true,
    ...overrides,
  });

  it("lists the key and token variables an account can bring into a VM", () => {
    assert.deepEqual(SANDBOX_FORWARDED_ACCOUNT_ENV_VARS, [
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
    ]);
  });

  // why: the list lives with the code that copies a login into a VM, since both decide what of an account enters one
  const daemonSource = new URL(
    "../../crates/helmroom-server/src/sandbox/auth_sync.rs",
    import.meta.url,
  );

  it(
    "keeps that list in step with what the daemon really passes into a VM",
    // why: the console can be tested from a copy of the repository that holds only the web folder
    { skip: existsSync(daemonSource) ? false : "the daemon's source is not in this checkout" },
    () => {
      const list = /const GUEST_CREDENTIAL_ENV: &\[&str\] = &\[([^\]]*)\]/.exec(
        readFileSync(daemonSource, "utf8"),
      );
      assert.ok(list?.[1], "the daemon's list of variables was found");
      const passed = [...list[1].matchAll(/"([A-Z0-9_]+)"/g)].map((match) => match[1]);
      assert.deepEqual(
        // why: a workspace id travels with an OpenCode key and signs nobody in by itself
        passed.filter((name) => name !== "OPENCODE_WORKSPACE_ID"),
        [...SANDBOX_FORWARDED_ACCOUNT_ENV_VARS],
      );
    },
  );

  it("counts an account that brings a key or token under one of those variables", () => {
    for (const name of SANDBOX_FORWARDED_ACCOUNT_ENV_VARS) {
      assert.equal(accountWorksInSandbox(account({ env_var_name: name })), true, name);
    }
    assert.equal(accountWorksInSandbox(account({ env_var_name: " OPENAI_API_KEY " })), true);
  });

  it("does not count a sign-in kept on this machine, a disabled account or an unknown variable", () => {
    assert.equal(accountWorksInSandbox(account({ env_var_name: "", has_secret: false })), false);
    assert.equal(accountWorksInSandbox(account({ has_secret: false })), false);
    assert.equal(accountWorksInSandbox(account({ enabled: false })), false);
    assert.equal(accountWorksInSandbox(account({ env_var_name: "CLAUDE_CONFIG_DIR" })), false);
    assert.equal(accountWorksInSandbox(account({ env_var_name: "anthropic_api_key" })), false);
  });

  const seat = (
    provider: ProviderPlan,
    overrides: Partial<Parameters<typeof accountWorksInSandbox>[0]> & { readonly id?: string } = {},
  ) => ({ id: `acc-${provider}`, provider, ...account(), ...overrides });
  const hostOnly = { env_var_name: "", has_secret: false };
  const lines = (readiness: ReturnType<typeof sandboxAccountReadiness>) =>
    readiness.providers.map(
      (entry) => `${entry.label} ${entry.state === "ready" ? "✓" : "✗"} ${entry.status}`,
    );

  it("judges every provider on its own, so a usable account of one never speaks for another", () => {
    const readiness = sandboxAccountReadiness([
      seat("claude", hostOnly),
      seat("codex", { env_var_name: "OPENAI_API_KEY" }),
    ]);
    assert.equal(readiness.state, "needs_attention");
    assert.deepEqual(lines(readiness), [
      "Claude ✗ signed in on this machine only",
      "Codex ✓ ready for MicroVMs",
    ]);
    assert.deepEqual(
      readiness.blocked.map((entry) => entry.provider),
      ["claude"],
    );
    assert.equal(readiness.readyCount, 1);
    assert.equal(readiness.hostOnlyCount, 1);
  });

  it("is ready when each connected provider has an account that brings a key or token", () => {
    const readiness = sandboxAccountReadiness([
      seat("claude", { env_var_name: "CLAUDE_CODE_OAUTH_TOKEN" }),
      seat("codex", { env_var_name: "OPENAI_API_KEY" }),
      seat("codex", { ...hostOnly, enabled: false }),
    ]);
    assert.equal(readiness.state, "ready");
    assert.deepEqual(lines(readiness), ["Claude ✓ ready for MicroVMs", "Codex ✓ ready for MicroVMs"]);
    assert.deepEqual(readiness.blocked, []);
  });

  it("says how many accounts of a provider are ready when only some of them are", () => {
    // why: the daemon picks the account with the most quota left, so one usable account among several is not a promise
    const readiness = sandboxAccountReadiness([
      seat("claude", { env_var_name: "CLAUDE_CODE_OAUTH_TOKEN" }),
      seat("claude", hostOnly),
      seat("claude", hostOnly),
    ]);
    assert.equal(readiness.state, "ready");
    assert.deepEqual(lines(readiness), ["Claude ✓ ready for MicroVMs (1 of 3 accounts)"]);
  });

  it("never reads as ready when no account is connected or enabled", () => {
    for (const accounts of [[], [seat("claude", { enabled: false })]]) {
      const readiness = sandboxAccountReadiness(accounts);
      assert.equal(readiness.state, "no_accounts");
      assert.deepEqual(readiness.providers, []);
      assert.equal(readiness.readyCount, 0);
    }
    assert.equal(SANDBOX_NO_ACCOUNTS_TEXT, "No agent accounts connected yet");
  });

  it("asks a Claude user for a setup token, and never for an API key", () => {
    const [claude] = sandboxAccountReadiness([seat("claude", hostOnly)]).blocked;
    assert.equal(claude?.fix, "For Claude, add a setup token (`claude setup-token`).");
    for (const provider of PROVIDER_PLANS.map((plan) => plan.id)) {
      const [entry] = sandboxAccountReadiness([seat(provider, hostOnly)]).blocked;
      assert.ok(entry, provider);
      if (provider === "claude" || provider === "gemini") {
        // why: Helmroom refuses a Claude or Gemini API key, so asking for one would send people into a refusal
        assert.doesNotMatch(entry.fix, /API key/i, provider);
      }
      assert.notEqual(entry.fix, "", provider);
    }
  });

  it("says a stored token under another variable is stored, not that it is a sign-in on this machine", () => {
    const [codex] = sandboxAccountReadiness([
      seat("codex", { env_var_name: "MY_OPENAI_TOKEN", has_secret: true }),
    ]).blocked;
    assert.equal(codex?.state, "unsupported_env");
    assert.equal(
      codex?.status,
      "its token is stored as `MY_OPENAI_TOKEN`, which a MicroVM is not given",
    );
  });

  it("judges the providers of the agents an assignment would move, even one with no account at all", () => {
    const accounts = [seat("codex", { env_var_name: "OPENAI_API_KEY" }), seat("claude", hostOnly)];
    const forCodex = sandboxAccountReadiness(accounts, { needed: ["codex"] });
    assert.equal(forCodex.state, "ready");
    assert.deepEqual(forCodex.blocked, []);
    // why: the list still shows Claude, so nobody takes the answer for the whole workspace
    assert.deepEqual(lines(forCodex), [
      "Claude ✗ signed in on this machine only",
      "Codex ✓ ready for MicroVMs",
    ]);

    const forGrok = sandboxAccountReadiness(accounts, { needed: ["grok"] });
    assert.equal(forGrok.state, "needs_attention");
    assert.deepEqual(
      forGrok.blocked.map((entry) => [entry.provider, entry.state, entry.status]),
      [["grok", "missing", "no account connected"]],
    );
  });

  const captain = (id: string, provider: ProviderPlan, over: Record<string, unknown> = {}) => ({
    id,
    project_id: null as string | null,
    captain_provider: provider,
    status: "active" as const,
    sandbox_profile_id: null as string | null,
    ...over,
  });

  it("reads the providers an assignment would put into a VM", () => {
    const missions = [
      captain("m-1", "claude", { project_id: "p-1" }),
      captain("m-2", "codex", { project_id: "p-1" }),
      captain("m-3", "grok", { project_id: "p-1", status: "archived" }),
      captain("m-4", "gemini", { project_id: "p-2" }),
    ];
    assert.deepEqual(sandboxTargetProviders({ type: "captain", id: "m-2" }, missions), ["codex"]);
    assert.deepEqual(sandboxTargetProviders({ type: "project", id: "p-1" }, missions), [
      "claude",
      "codex",
    ]);
    assert.deepEqual(sandboxTargetProviders({ type: "project", id: "p-9" }, missions), []);
    assert.deepEqual(sandboxTargetProviders(null, missions), []);
  });

  it("reads the providers of every agent a profile runs, through projects and Captains", () => {
    const projects = [
      { id: "p-1", sandbox_profile_id: "sbx-1" },
      { id: "p-2", sandbox_profile_id: null },
    ];
    const missions = [
      captain("m-1", "claude", { project_id: "p-1" }),
      captain("m-2", "codex", { project_id: "p-1", sandbox_profile_id: "sbx-2" }),
      captain("m-3", "grok", { project_id: "p-2", sandbox_profile_id: "sbx-1" }),
      captain("m-4", "opencode", { project_id: "p-1", status: "archived" }),
    ];
    const workers = [
      { mission_id: "m-1", provider: "gemini" as const, sandbox_profile_id: null },
      { mission_id: "m-2", provider: "openrouter" as const, sandbox_profile_id: null },
      { mission_id: "m-2", provider: "opencode-go" as const, sandbox_profile_id: "sbx-1" },
      { mission_id: "m-4", provider: "opencode" as const, sandbox_profile_id: "sbx-1" },
    ];
    assert.deepEqual(sandboxProfileAgentProviders("sbx-1", projects, missions, workers), [
      "claude",
      "gemini",
      "grok",
      "opencode-go",
    ]);
    assert.deepEqual(sandboxProfileAgentProviders("sbx-2", projects, missions, workers), [
      "codex",
      "openrouter",
    ]);
    assert.deepEqual(sandboxProfileAgentProviders("sbx-9", projects, missions, workers), []);
  });

  it("counts the agents of a Captain's pool for every profile a turn of theirs may run in", () => {
    const pool = (
      scope: "captain_and_crew" | "crew_only" | "captain_only",
      ids: readonly string[],
    ) => ({
      mode: "on" as const,
      profile_ids: ids,
      routing: "failover_order" as const,
      scope,
      max_parallel: null,
      fallback: "fail_closed" as const,
    });
    const off = { ...pool("captain_and_crew", []), mode: "off" as const };
    const inherit = { ...pool("captain_and_crew", []), mode: "inherit" as const };
    const projects = [{ id: "p-1", sandbox_profile_id: "sbx-3" }];
    const missions = [
      // The daemon keeps the first profile of a pool as the Captain's own, so the second one is only named by the policy.
      captain("m-1", "claude", {
        sandbox_profile_id: "sbx-1",
        sandbox_policy: pool("captain_and_crew", ["sbx-1", "sbx-2"]),
      }),
      captain("m-2", "codex", {
        sandbox_profile_id: "sbx-1",
        sandbox_policy: pool("crew_only", ["sbx-1", "sbx-2"]),
      }),
      captain("m-3", "grok", {
        sandbox_profile_id: "sbx-2",
        sandbox_policy: pool("captain_only", ["sbx-2"]),
      }),
      captain("m-4", "opencode", { project_id: "p-1", sandbox_policy: off }),
      captain("m-5", "openrouter", { project_id: "p-1", sandbox_policy: inherit }),
    ];
    const workers = [
      { mission_id: "m-1", provider: "gemini" as const, sandbox_profile_id: null },
      { mission_id: "m-2", provider: "opencode-go" as const, sandbox_profile_id: null },
      // A crewmate outside the policy's reach runs on this machine, and one with a profile of its own runs there.
      { mission_id: "m-3", provider: "opencode" as const, sandbox_profile_id: null },
      { mission_id: "m-3", provider: "openrouter" as const, sandbox_profile_id: "sbx-1" },
      { mission_id: "m-4", provider: "gemini" as const, sandbox_profile_id: null },
    ];
    assert.deepEqual(sandboxProfileAgentProviders("sbx-1", projects, missions, workers), [
      "claude",
      "gemini",
      "opencode-go",
      "openrouter",
    ]);
    assert.deepEqual(sandboxProfileAgentProviders("sbx-2", projects, missions, workers), [
      "claude",
      "gemini",
      "grok",
      "opencode-go",
    ]);
    // Sandboxes that are off follow no project; a Captain that inherits does.
    assert.deepEqual(sandboxProfileAgentProviders("sbx-3", projects, missions, workers), ["openrouter"]);
  });

  it("tells one agent why its account cannot sign in inside its VM", () => {
    const accounts = [
      seat("claude", { id: "acc-token", env_var_name: "CLAUDE_CODE_OAUTH_TOKEN" }),
      seat("claude", { id: "acc-host", ...hostOnly }),
      seat("codex", hostOnly),
      seat("grok", { env_var_name: "MY_XAI", has_secret: true }),
    ];
    assert.equal(sandboxAgentAccountNote({ provider: "claude" }, accounts, "boat.dev"), null);
    assert.equal(
      sandboxAgentAccountNote({ provider: "claude", accountId: "acc-token" }, accounts, "boat.dev"),
      null,
    );
    // why: an agent held to one account is judged by that account, whatever the others bring
    assert.deepEqual(
      sandboxAgentAccountNote({ provider: "claude", accountId: "acc-host" }, accounts, "boat.dev"),
      {
        provider: "claude",
        label: "Claude",
        state: "host_only",
        pill: "Claude sign-in not in VM",
        text: "This Claude account is signed in on this machine only, so it cannot be used inside boat.dev.",
        fix: "Add a Claude setup token (`claude setup-token`), or run this agent on this machine.",
      },
    );
    // why: the console can only sign Codex in on this machine, so "add an account" would lead in a circle
    assert.deepEqual(sandboxAgentAccountNote({ provider: "codex" }, accounts, "boat.dev"), {
      provider: "codex",
      label: "Codex",
      state: "host_only",
      pill: "Codex sign-in not in VM",
      text: "This Codex account is signed in on this machine only, so it cannot be used inside boat.dev.",
      fix: "Run this agent on this machine, or use a VM image where `codex` is already signed in.",
    });
    const grok = sandboxAgentAccountNote({ provider: "grok" }, accounts, "E2B");
    assert.equal(
      grok?.text,
      "This Grok account stores its token as `MY_XAI`, which a MicroVM is not given, so it cannot be used inside E2B.",
    );
    assert.equal(grok?.pill, "Grok token not in VM");
    assert.equal(
      grok?.fix,
      "Store the token as `XAI_API_KEY`, which a MicroVM is given, or run this agent on this machine.",
    );
    const openrouter = sandboxAgentAccountNote({ provider: "openrouter" }, accounts, "E2B");
    assert.equal(
      openrouter?.text,
      "No OpenRouter account is connected, so this agent cannot sign in inside E2B.",
    );
    assert.equal(openrouter?.pill, "No OpenRouter account");
    assert.equal(openrouter?.fix, "Add a transferable token account or run this agent on this machine.");
    const gemini = sandboxAgentAccountNote({ provider: "gemini" }, accounts, "E2B");
    assert.equal(
      gemini?.fix,
      "Run this agent on this machine, or use a VM image where `agy` is already signed in.",
    );
    assert.doesNotMatch(gemini?.fix ?? "", /API key|token/i);
  });

  it("judges an agent by the account it is pinned to, when that account is there and enabled", () => {
    const token = seat("claude", { id: "acc-token", env_var_name: "CLAUDE_CODE_OAUTH_TOKEN" });
    const host = seat("claude", { id: "acc-host", ...hostOnly });
    const codex = seat("codex", { id: "acc-codex", ...hostOnly });
    const all = [token, host, codex];
    assert.deepEqual(sandboxAgentAccounts({ provider: "claude", accountId: "acc-host" }, all), [host, codex]);
    assert.deepEqual(sandboxAgentAccounts({ provider: "claude" }, all), all);
    assert.deepEqual(sandboxAgentAccounts({ provider: "claude", accountId: "acc-gone" }, all), all);
    // why: the daemon passes over a pinned account that is disabled and picks among the rest
    const off = { ...host, enabled: false };
    assert.deepEqual(
      sandboxAgentAccounts({ provider: "claude", accountId: "acc-host" }, [token, off, codex]),
      [token, off, codex],
    );
    // why: an id belongs to one provider, so the same id on another provider's agent pins nothing
    assert.deepEqual(sandboxAgentAccounts({ provider: "codex", accountId: "acc-host" }, all), all);
  });

  it("only offers to add an account where the console can add one a VM is given", () => {
    assert.deepEqual(
      PROVIDER_PLANS.map((plan) => plan.id).filter(sandboxAccountConnectHelps),
      ["claude", "opencode", "opencode-go", "openrouter"],
    );
    const fixOf = (provider: ProviderPlan, accounts: readonly ReturnType<typeof seat>[]) =>
      sandboxAccountReadiness(accounts, { needed: [provider] }).blocked[0]?.fix;
    assert.equal(
      fixOf("codex", [seat("codex", hostOnly)]),
      "Codex signs in through its CLI on this machine, which a MicroVM cannot use. Run its agents on this machine, or use a VM image where `codex` is already signed in.",
    );
    assert.equal(
      fixOf("grok", [seat("grok", hostOnly)]),
      "Grok signs in through its CLI on this machine, which a MicroVM cannot use. Run its agents on this machine, or use a VM image where `grok` is already signed in.",
    );
    assert.equal(
      fixOf("openrouter", [seat("claude", hostOnly)]),
      "Add an OpenRouter account, or run its agents on this machine.",
    );
    assert.equal(
      fixOf("codex", [seat("codex", { env_var_name: "MY_KEY", has_secret: true })]),
      "Store the token as `OPENAI_API_KEY`, which a MicroVM is given, or run its agents on this machine.",
    );
    assert.equal(fixOf("claude", [seat("claude", hostOnly)]), "For Claude, add a setup token (`claude setup-token`).");
  });
});

describe("what the saved-profile step says", () => {
  it("names what the provider accepted, once, and what the VM image still needs", () => {
    assert.deepEqual(sandboxConnectedHeadline({ kind: "boat" }, true), {
      headline: "boat.dev key accepted",
      detail: "Your VM image also needs the agent CLI (e.g. `claude` / `codex`) installed.",
    });
    assert.equal(sandboxConnectedHeadline({ kind: "fly_sprites" }, true).headline, "Fly Sprites token accepted");
    // why: boxd signs in through its own program, so Helmroom holds no key that was accepted
    assert.equal(sandboxConnectedHeadline({ kind: "boxd" }, true).headline, "boxd.sh answered");
  });

  it("says so when the profile was saved without a test, and never calls a local profile connected", () => {
    assert.deepEqual(sandboxConnectedHeadline({ kind: "e2b" }, false), {
      headline: "E2B profile saved, not tested",
      detail: "Use Test connection on its card once the provider is ready.",
    });
    assert.deepEqual(sandboxConnectedHeadline({ kind: "local" }, true), {
      headline: "Profile added",
      detail: "An agent with this profile runs on this machine, whatever its project says.",
    });
    for (const kind of SANDBOX_KINDS) {
      for (const verified of [true, false]) {
        const said = sandboxConnectedHeadline({ kind }, verified);
        assert.doesNotMatch(`${said.headline} ${said.detail}`, /Connected!/, kind);
      }
    }
  });
});

describe("a boxd profile on a host without the boxd program", () => {
  it("cannot be tested until the program is there", () => {
    const missing = detection("boxd", { cli_installed: false });
    assert.equal(sandboxBoxdCliMissing(form("boxd"), missing), true);
    assert.equal(sandboxBoxdCliMissing(form("boxd"), detection("boxd", { cli_installed: true })), false);
    // why: a program of the person's own choosing is not the one the host was asked about, and a host never looked at is not known to lack it
    assert.equal(sandboxBoxdCliMissing(form("boxd", { cliCommand: "/opt/boxd" }), missing), false);
    assert.equal(sandboxBoxdCliMissing(form("boxd"), null), false);
    assert.equal(sandboxBoxdCliMissing(form("boat"), detection("boat")), false);
  });

  it("gives the documented install and sign-in commands", () => {
    assert.equal(SANDBOX_BOXD_INSTALL_COMMAND, "curl -fsSL https://boxd.sh/downloads/install.sh | sh");
    assert.equal(SANDBOX_BOXD_LOGIN_COMMAND, "boxd auth login");
    assert.equal(SANDBOX_BOXD_SITE_URL, "https://boxd.sh");
  });
});

describe("a profile card at a glance", () => {
  it("says Default API in place of an address nobody typed", () => {
    assert.deepEqual(sandboxProfileWhere(profile(), KINDS), {
      label: "Default API",
      title: "The provider's own address: https://boat.dev/api/v1",
      isDefault: true,
    });
    assert.equal(
      sandboxProfileWhere(profile({ endpoint_url: "https://boat.dev/api/v1/" }), KINDS).label,
      "Default API",
    );
    assert.equal(sandboxProfileWhere(profile(), []).label, "Default API");
  });

  it("shows an address that differs from the provider's own", () => {
    const where = sandboxProfileWhere(
      profile({ kind: "daytona", endpoint_url: "https://daytona.internal/api" }),
      KINDS,
    );
    assert.equal(where.label, "https://daytona.internal/api");
    assert.equal(where.isDefault, false);
  });

  it("shows a rack's address, a custom driver's program and boxd's program", () => {
    assert.equal(
      sandboxProfileWhere(profile({ kind: "rackbay", endpoint_url: "https://rack.internal:7610" }), KINDS)
        .label,
      "https://rack.internal:7610",
    );
    assert.equal(
      sandboxProfileWhere(profile({ kind: "custom_cli", cli_command: "helmroom-sandbox-acme" }), KINDS)
        .label,
      "helmroom-sandbox-acme",
    );
    assert.deepEqual(
      [
        sandboxProfileWhere(profile({ kind: "boxd" }), KINDS).label,
        sandboxProfileWhere(profile({ kind: "boxd" }), KINDS).isDefault,
      ],
      ["boxd CLI", true],
    );
    assert.equal(
      sandboxProfileWhere(
        profile({ kind: "boxd", cli_command: "/opt/boxd", endpoint_url: "https://boxd.internal" }),
        KINDS,
      ).label,
      "/opt/boxd · https://boxd.internal",
    );
    assert.equal(sandboxProfileWhere(profile({ kind: "local" }), KINDS).label, "");
  });

  it("shows a boat profile's size, snapshot and auto-stop", () => {
    assert.deepEqual(
      sandboxProfileFacts(
        profile({ extra_config_json: '{"type":"default"}', default_image: "snap-1", ttl_secs: 14_400 }),
      ).map((fact) => fact.label),
      ["Default · 4 vCPU / 8 GB", "From snap-1", "Stops after 4 h"],
    );
    assert.deepEqual(
      sandboxProfileFacts(profile({ default_vcpu: 8, default_memory_mib: 16_384 })).map(
        (fact) => fact.label,
      ),
      ["Large · 8 vCPU / 16 GB"],
    );
    assert.deepEqual(sandboxProfileFacts(profile()), []);
  });

  it("shows what was chosen for the other providers, and nothing for defaults", () => {
    const labels = (overrides: Partial<SandboxProfile>) =>
      sandboxProfileFacts(profile(overrides)).map((fact) => fact.label);
    assert.deepEqual(labels({ kind: "e2b", default_image: "base", ttl_secs: 3600 }), [
      "Template base",
      "Lifetime 1 h",
    ]);
    assert.deepEqual(labels({ kind: "daytona", default_image: "img", idle_pause_secs: 900 }), [
      "Image img",
      "Auto-stop 15 min",
    ]);
    assert.deepEqual(
      labels({
        kind: "rackbay",
        extra_config_json: '{"cpu":"dedicated:4"}',
        default_vcpu: 4,
        default_memory_mib: 8192,
        default_disk_gib: 40,
      }),
      ["Dedicated · 4 cores", "4 vCPU / 8 GB / 40 GB disk"],
    );
    assert.deepEqual(labels({ kind: "boxd", extra_config_json: '{"region":"fra"}', ttl_secs: 86_400 }), [
      "fra",
      "Ends after 1 d",
    ]);
    assert.deepEqual(labels({ kind: "fly_sprites", extra_config_json: '{"api_version":"1"}' }), [
      "API v1",
    ]);
    assert.deepEqual(
      labels({ kind: "custom_cli", extra_config_json: '{"cli_timeout_secs":300}' }),
      ["CLI timeout 5 min"],
    );
    assert.deepEqual(labels({ kind: "fly_sprites" }), []);
    assert.deepEqual(labels({ kind: "local" }), []);
  });

  it("leaves out a value the provider never hears about", () => {
    const labels = (overrides: Partial<SandboxProfile>) =>
      sandboxProfileFacts(profile(overrides)).map((fact) => fact.label);
    const everything = {
      default_image: "img",
      default_vcpu: 4,
      default_memory_mib: 8192,
      default_disk_gib: 40,
      idle_pause_secs: 900,
      ttl_secs: 3600,
    };
    assert.deepEqual(labels({ kind: "custom_cli", ...everything }), [
      "Image img",
      "4 vCPU / 8 GB / 40 GB disk",
      "Idle pause 15 min",
      "Ends after 1 h",
    ]);
    // why: boxd and E2B have no disk size to set
    assert.deepEqual(labels({ kind: "boxd", ...everything }), [
      "Image img",
      "4 vCPU / 8 GB",
      "Idle pause 15 min",
      "Ends after 1 h",
    ]);
    assert.deepEqual(labels({ kind: "e2b", ...everything }), [
      "Template img",
      "4 vCPU / 8 GB",
      "Idle pause 15 min",
      "Lifetime 1 h",
    ]);
    // why: a sprite takes an image, a size and an idle time only from a profile held to Sprites 2, and never a lifetime
    assert.deepEqual(labels({ kind: "fly_sprites", ...everything }), []);
    assert.deepEqual(labels({ kind: "fly_sprites", ...everything, extra_config_json: '{"api_version":"2"}' }), [
      "API v2",
      "Image img",
      "4 vCPU / 8 GB / 40 GB disk",
      "Sleeps after 15 min",
    ]);
    // why: boat has neither a disk size nor an idle pause
    assert.deepEqual(labels({ ...everything }), ["Default · 4 vCPU / 8 GB", "From img", "Stops after 1 h"]);
  });

  it("names the second topology a fork only where the provider can fork", () => {
    assert.equal(sandboxTopologyChoiceLabel("shared_captain", "boat"), "Shared Captain VM");
    assert.equal(sandboxTopologyChoiceLabel("isolated_per_agent", "boat"), "Fork per agent");
    assert.equal(sandboxTopologyChoiceLabel("isolated_per_agent", "fly_sprites"), "VM per agent");
    assert.equal(sandboxTopologyChoiceLabel("isolated_per_agent", "custom_cli"), "VM per agent");
  });
});

describe("assigning a fresh profile", () => {
  const projects = [
    { id: "p-1", name: "Helmroom", sandbox_profile_id: null },
    { id: "p-2", name: "Docs", sandbox_profile_id: "sbx-old" },
  ];
  const missions = [
    { id: "m-1", captain_name: "Nova", title: "Ship it", sandbox_profile_id: "sbx-1", status: "active" as const },
    { id: "m-2", captain_name: "", title: "Untitled run", status: "completed" as const },
    { id: "m-3", captain_name: "Old", title: "Done", status: "archived" as const },
  ];

  it("lists projects first, then every Captain that is not archived", () => {
    assert.deepEqual(sandboxAssignTargets(projects, missions), [
      { type: "project", id: "p-1", label: "Helmroom", currentProfileId: null },
      { type: "project", id: "p-2", label: "Docs", currentProfileId: "sbx-old" },
      { type: "captain", id: "m-1", label: "Nova", currentProfileId: "sbx-1" },
      { type: "captain", id: "m-2", label: "Untitled run", currentProfileId: null },
    ]);
    assert.deepEqual(sandboxAssignTargets([], []), []);
  });

  it("says what a target would be moved away from", () => {
    const [free, taken, here] = sandboxAssignTargets(projects, missions);
    assert.ok(free && taken && here);
    const profiles = [{ id: "sbx-old", name: "Rack one" }];
    assert.equal(sandboxAssignTargetLabel(free, "sbx-1", profiles), "Helmroom");
    assert.equal(sandboxAssignTargetLabel(taken, "sbx-1", profiles), "Docs (now: Rack one)");
    assert.equal(sandboxAssignTargetLabel(taken, "sbx-1", []), "Docs (now: another profile)");
    assert.equal(sandboxAssignTargetLabel(here, "sbx-1", profiles), "Nova (already here)");
  });
});

describe("showing a mistake where it was made", () => {
  it("gives a driver-settings mistake to the input that wrote the key", () => {
    const message = "envd_url: Use https://. Plain http:// is allowed only to 127.0.0.1, [::1] or localhost.";
    assert.equal(sandboxExtraSettingError(message, "envd_url"), message);
    assert.equal(sandboxExtraSettingError(message, "toolbox_url"), undefined);
    const folder = "workspace_dir must be an absolute forward-slash path such as /workspace.";
    assert.equal(sandboxExtraSettingError(folder, "workspace_dir"), folder);
    assert.equal(sandboxExtraSettingError(folder, "state_dir"), undefined);
    assert.equal(sandboxExtraSettingError(undefined, "envd_url"), undefined);
    assert.equal(sandboxExtraSettingError("This is not valid JSON.", "envd_url"), undefined);
  });

  it("matches the messages the form check really gives", () => {
    const bad = validateSandboxProfileForm(
      form("e2b", { name: "x", extraConfigJson: '{"envd_url":"http://envd.example.com"}' }),
    );
    assert.equal(sandboxExtraSettingError(bad.extraConfigJson, "envd_url"), bad.extraConfigJson);
    const folder = validateSandboxProfileForm(
      form("custom_cli", {
        name: "x",
        cliCommand: "helmroom-sandbox-acme",
        extraConfigJson: '{"state_dir":"relative/path"}',
      }),
    );
    assert.equal(sandboxExtraSettingError(folder.extraConfigJson, "state_dir"), folder.extraConfigJson);
  });

  it("finds the input of the first mistake, in the order a form shows its fields", () => {
    assert.equal(sandboxFirstErrorInputId({}, "boat"), null);
    assert.equal(sandboxFirstErrorInputId({ secretValue: "x", name: "y" }, "boat"), "sbx-name");
    assert.equal(
      sandboxFirstErrorInputId({ secretValue: "x", callbackUrl: "y" }, "boat"),
      "sbx-secret",
    );
    assert.equal(sandboxFirstErrorInputId({ endpointUrl: "x" }, "rackbay"), "sbx-endpoint");
    assert.equal(sandboxFirstErrorInputId({ cliCommand: "x" }, "custom_cli"), "sbx-cli");
    assert.equal(
      sandboxFirstErrorInputId({ extraConfigJson: "This is not valid JSON." }, "boat"),
      SANDBOX_EXTRA_INPUT_ID,
    );
    assert.equal(
      sandboxFirstErrorInputId({ extraConfigJson: "toolbox_url: Use https://." }, "daytona"),
      "sbx-toolbox-url",
    );
    assert.equal(
      sandboxFirstErrorInputId({ extraConfigJson: "workspace_dir must be a string." }, "custom_cli"),
      "sbx-workspace-dir",
    );
  });

  it("sends a setting's mistake to the JSON box when the kind's form has no input for it", () => {
    // why: only a custom driver's form has a box for the workspace folder; every other kind keeps it in the JSON
    for (const kind of SANDBOX_KINDS.filter((k) => k !== "custom_cli" && k !== "local")) {
      assert.equal(
        sandboxFirstErrorInputId({ extraConfigJson: "workspace_dir must be a string." }, kind),
        SANDBOX_EXTRA_INPUT_ID,
        kind,
      );
    }
    assert.equal(
      sandboxFirstErrorInputId({ extraConfigJson: "envd_url: Use https://." }, "daytona"),
      SANDBOX_EXTRA_INPUT_ID,
    );
    assert.equal(
      sandboxFirstErrorInputId({ extraConfigJson: "envd_url: Use https://." }, "e2b"),
      "sbx-envd-url",
    );
  });

  it("says in words a mistake that no input of a new profile's form can show", () => {
    const tooBig = { extraConfigJson: "Keep the settings under 16 KiB." };
    assert.equal(sandboxStrayFormError(tooBig, "boxd", false), tooBig.extraConfigJson);
    // why: the form of a saved profile has the JSON box, which shows the mistake itself
    assert.equal(sandboxStrayFormError(tooBig, "boxd", true), null);
    assert.equal(
      sandboxStrayFormError({ extraConfigJson: "envd_url: Use https://." }, "e2b", false),
      null,
    );
    assert.equal(sandboxStrayFormError({ name: "Give the profile a name." }, "boat", false), null);
    assert.equal(sandboxStrayFormError({}, "boat", false), null);
  });
});

describe("copying this machine's CLI logins into the VMs of a profile", () => {
  const ON: SandboxCliLoginSync = { enabled: true, providers: [] };
  /** An account that is signed in through its CLI on this machine and brings no token. */
  const seat = (provider: ProviderPlan, id: string, over: Record<string, unknown> = {}) => ({
    id,
    provider,
    enabled: true,
    env_var_name: "",
    has_secret: false,
    ...over,
  });
  const entry = (id: string, state: SandboxCliLoginState, reason = "", fix = "") => ({
    account_id: id,
    state,
    reason,
    fix,
  });
  /** What the daemon reports for a provider whose listed accounts each have a login it can copy. */
  const copyable = (...ids: string[]): SandboxCliLoginStatus => ({
    available: true,
    syncable: true,
    state: "syncable",
    reason: "",
    fix: "",
    accounts: ids.map((id) => entry(id, "syncable")),
  });
  const lines = (readiness: ReturnType<typeof sandboxAccountReadiness>) =>
    readiness.providers.map(
      (found) => `${found.label} ${found.state === "ready" ? "✓" : "✗"} ${found.status}`,
    );

  const AGY_REASON =
    "Antigravity (agy) uses a local daemon and cannot be synced as a standalone auth file.";
  const AGY_FIX = "Run this agent on this machine, or use a VM image where `agy` is already signed in.";
  const AGY: SandboxCliLogins = {
    gemini: {
      available: false,
      syncable: false,
      state: "local_daemon_only",
      reason: AGY_REASON,
      fix: AGY_FIX,
      accounts: [entry("acc-agy", "local_daemon_only", AGY_REASON, AGY_FIX)],
    },
  };
  const WRAPPER_REASON =
    "`claude-acc2` picks the Claude login folder when it runs, so which login to copy cannot be told from here.";
  const WRAPPER_FIX =
    "Set the Config dir of this Claude account in Settings -> Plans & Usage to the folder `claude-acc2` uses, or turn CLI login sync off for Claude on the sandbox profile.";

  it("is off until the setting is the JSON value true, and never reads a broken list as a wider one", () => {
    for (const text of [
      "",
      "{}",
      "not json",
      "[true]",
      '{"sync_cli_logins":false}',
      '{"sync_cli_logins":"true"}',
      '{"sync_cli_logins":1}',
      '{"sync_cli_logins":null}',
      '{"sync_cli_logins":false,"sync_cli_providers":["codex"]}',
      '{"sync_cli_logins":true,"sync_cli_providers":"codex"}',
      '{"sync_cli_logins":true,"sync_cli_providers":null}',
      '{"sync_cli_logins":true,"sync_cli_providers":["codex",7]}',
      '{"sync_cli_logins":true,"sync_cli_providers":["opencode"]}',
      '{"sync_cli_logins":true,"sync_cli_providers":["codex","everything"]}',
      '{"sync_cli_logins":true,"sync_cli_providers":["Codex"]}',
    ]) {
      const sync = readSandboxCliLoginSync(text);
      assert.deepEqual(sync, SANDBOX_CLI_LOGIN_SYNC_OFF, text);
      for (const provider of PROVIDER_PLANS.map((plan) => plan.id)) {
        assert.equal(sandboxCliLoginSyncAllows(sync, provider), false, `${text} ${provider}`);
      }
    }
    const every = readSandboxCliLoginSync('{"sync_cli_logins":true}');
    assert.deepEqual(every, ON);
    assert.deepEqual(readSandboxCliLoginSync('{"sync_cli_logins":true,"sync_cli_providers":[]}'), ON);
    assert.deepEqual(SANDBOX_CLI_LOGIN_PROVIDERS, ["codex", "claude", "grok", "gemini"]);
    assert.deepEqual(
      PROVIDER_PLANS.map((plan) => plan.id).filter((provider) => sandboxCliLoginSyncAllows(every, provider)),
      ["claude", "codex", "gemini", "grok"],
    );
    const some = readSandboxCliLoginSync(
      '{"sync_cli_logins":true,"sync_cli_providers":["grok","codex","grok"]}',
    );
    assert.deepEqual(some, { enabled: true, providers: ["codex", "grok"] });
    assert.equal(sandboxCliLoginSyncAllows(some, "codex"), true);
    assert.equal(sandboxCliLoginSyncAllows(some, "claude"), false);
  });

  it("writes the switch into the driver settings and leaves every other key as it was", () => {
    const before = '{"workspace_dir":"/srv/work","upload_cli":true,"future_key":{"a":1}}';
    const kept = { workspace_dir: "/srv/work", upload_cli: true, future_key: { a: 1 } };
    const on = writeSandboxCliLoginSync(before, ON);
    assert.deepEqual(JSON.parse(on), { ...kept, sync_cli_logins: true });
    const some = writeSandboxCliLoginSync(on, { enabled: true, providers: ["grok", "codex"] });
    assert.deepEqual(JSON.parse(some), {
      ...kept,
      sync_cli_logins: true,
      sync_cli_providers: ["codex", "grok"],
    });
    // Back to every provider drops the list, and off drops both keys: the text is what it was before.
    assert.equal(writeSandboxCliLoginSync(some, ON), on);
    assert.equal(writeSandboxCliLoginSync(some, SANDBOX_CLI_LOGIN_SYNC_OFF), before);
    assert.equal(writeSandboxCliLoginSync("", ON), '{"sync_cli_logins":true}');
    assert.equal(writeSandboxCliLoginSync('{"sync_cli_logins":true}', SANDBOX_CLI_LOGIN_SYNC_OFF), "");
    // Off never leaves a list behind that a later "true" typed by hand would bring back to life.
    assert.equal(
      writeSandboxCliLoginSync('{"sync_cli_providers":["codex"]}', SANDBOX_CLI_LOGIN_SYNC_OFF),
      "",
    );
    // A change that changes nothing hands the text back as it was typed.
    const spaced = '{ "sync_cli_logins": true,\n  "sync_cli_providers": ["codex"] }';
    assert.equal(writeSandboxCliLoginSync(spaced, { enabled: true, providers: ["codex"] }), spaced);
    assert.equal(writeSandboxCliLoginSync("{broken", ON), "{broken");
    // What is written reads back as the same setting.
    for (const sync of [ON, SANDBOX_CLI_LOGIN_SYNC_OFF, { enabled: true, providers: ["claude" as const] }]) {
      assert.deepEqual(readSandboxCliLoginSync(writeSandboxCliLoginSync(before, sync)), sync);
    }
  });

  it("sends the switch with a saved profile, and nothing when it did not change", () => {
    const stored = profile({
      kind: "boat",
      has_secret: true,
      extra_config_json: '{"type":"small","note":"mine"}',
    });
    const form = sandboxProfileToForm(stored);
    const on = { ...form, extraConfigJson: writeSandboxCliLoginSync(form.extraConfigJson, ON) };
    assert.deepEqual(buildUpdateSandboxProfileRequest(on, stored, KINDS), {
      extra_config_json: '{"type":"small","note":"mine","sync_cli_logins":true}',
    });
    const offAgain = {
      ...on,
      extraConfigJson: writeSandboxCliLoginSync(on.extraConfigJson, SANDBOX_CLI_LOGIN_SYNC_OFF),
    };
    assert.deepEqual(buildUpdateSandboxProfileRequest(offAgain, stored, KINDS), {});
    assert.deepEqual(validateSandboxProfileForm(on, KINDS), {});
  });

  it("never widens the list when a provider is taken out of it", () => {
    assert.deepEqual(toggleSandboxCliLoginProvider(ON, "codex"), { enabled: true, providers: ["codex"] });
    const two = toggleSandboxCliLoginProvider({ enabled: true, providers: ["grok"] }, "codex");
    assert.deepEqual(two, { enabled: true, providers: ["codex", "grok"] });
    const one = toggleSandboxCliLoginProvider(two, "codex");
    assert.deepEqual(one, { enabled: true, providers: ["grok"] });
    // why: an empty list means every provider, so taking out the last one turns the sync off instead
    assert.deepEqual(toggleSandboxCliLoginProvider(one, "grok"), SANDBOX_CLI_LOGIN_SYNC_OFF);
    assert.deepEqual(
      toggleSandboxCliLoginProvider(SANDBOX_CLI_LOGIN_SYNC_OFF, "codex"),
      SANDBOX_CLI_LOGIN_SYNC_OFF,
    );
    assert.deepEqual(toggleSandboxCliLoginProvider(ON, "opencode"), ON);
  });

  it("refuses a switch or a provider list the daemon would refuse", () => {
    assert.equal(
      validateSandboxExtraConfig(
        '{"sync_cli_logins":true,"sync_cli_providers":["codex","claude","grok","gemini"],"guest_home_dir":"/home/user"}',
      ),
      null,
    );
    assert.equal(validateSandboxExtraConfig('{"sync_cli_logins":false,"sync_cli_providers":[]}'), null);
    for (const value of ['"true"', "1", "null", "[true]"]) {
      assert.equal(
        validateSandboxExtraConfig(`{"sync_cli_logins":${value}}`),
        "sync_cli_logins must be true or false.",
        value,
      );
    }
    for (const value of ['"codex"', "null", '["opencode"]', '["codex",7]', '["Codex"]']) {
      assert.equal(
        validateSandboxExtraConfig(`{"sync_cli_providers":${value}}`),
        'sync_cli_providers must be a list of "codex", "claude", "grok", "gemini".',
        value,
      );
    }
    assert.equal(validateSandboxExtraConfig('{"guest_home_dir":7}'), "guest_home_dir must be a string.");
    for (const value of ["home/user", "/home/us er", "/home/$USER", "/home/../root", "/home/`id`"]) {
      assert.equal(
        validateSandboxExtraConfig(JSON.stringify({ guest_home_dir: value })),
        "guest_home_dir must be an absolute path of letters, digits, '/', '.', '_' and '-', such as /home/user.",
        value,
      );
    }
  });

  it("names the switch and says what it copies, where to, and that nothing comes back", () => {
    assert.equal(SANDBOX_CLI_LOGIN_SYNC_LABEL, "Sync local CLI logins into VMs");
    assert.equal(
      SANDBOX_CLI_LOGIN_SYNC_HELP,
      "Copies your local CLI login file (`auth.json` / `.credentials.json`, mode `0600`) one-way into VMs on this profile so Codex, Claude, and Grok subscriptions work automatically for every Captain and crewmate — never synced back to your machine.",
    );
    assert.deepEqual(SANDBOX_CLI_LOGIN_PROVIDERS.map(sandboxCliLoginProviderLabel), [
      "Codex",
      "Claude",
      "Grok",
      "Gemini CLI",
    ]);
    assert.equal(sandboxCliLoginSyncTitle(SANDBOX_CLI_LOGIN_SYNC_OFF), "");
    assert.equal(
      sandboxCliLoginSyncTitle(ON),
      "Copies the local CLI login of Codex, Claude, Grok and Gemini CLI from this machine into this profile's VMs before a turn, one way.",
    );
    assert.equal(
      sandboxCliLoginSyncTitle({ enabled: true, providers: ["codex"] }),
      "Copies the local CLI login of Codex from this machine into this profile's VMs before a turn, one way.",
    );
  });

  it("turns a sign-in kept on this machine into one that is ready, once the profile copies it", () => {
    const accounts = [seat("codex", "acc-codex"), seat("grok", "acc-grok")];
    const logins: SandboxCliLogins = { codex: copyable("acc-codex"), grok: copyable("acc-grok") };

    const off = sandboxAccountReadiness(accounts, { logins });
    assert.deepEqual(lines(off), [
      "Codex ✗ signed in on this machine only",
      "Grok ✗ signed in on this machine only",
    ]);
    assert.equal(off.state, "needs_attention");
    assert.equal(
      off.blocked[0]?.fix,
      "Codex signs in through its CLI on this machine. Turn on CLI login sync for the profile, or run its agents on this machine.",
    );
    const offer = sandboxCliLoginSyncOffer(off);
    assert.deepEqual(offer?.providers, ["codex", "grok"]);
    assert.match(offer?.hint ?? "", /^Copies the CLI login file of Codex and Grok from this machine /);
    assert.match(offer?.hint ?? "", /never copied back/);

    const on = sandboxAccountReadiness(accounts, { sync: ON, logins });
    assert.deepEqual(lines(on), ["Codex ✓ ready via CLI login sync", "Grok ✓ ready via CLI login sync"]);
    assert.equal(on.state, "ready");
    assert.deepEqual(on.blocked, []);
    assert.deepEqual(
      on.providers.map((found) => [found.via, found.fix]),
      [
        ["cli_login_sync", ""],
        ["cli_login_sync", ""],
      ],
    );
    assert.equal(sandboxCliLoginSyncOffer(on), null);
  });

  it("copies only for the providers the profile lists", () => {
    const accounts = [seat("codex", "acc-codex"), seat("grok", "acc-grok")];
    const logins: SandboxCliLogins = { codex: copyable("acc-codex"), grok: copyable("acc-grok") };
    const codexOnly = sandboxAccountReadiness(accounts, {
      sync: { enabled: true, providers: ["codex"] },
      logins,
    });
    assert.deepEqual(lines(codexOnly), [
      "Codex ✓ ready via CLI login sync",
      "Grok ✗ signed in on this machine only",
    ]);
    assert.equal(
      codexOnly.blocked[0]?.fix,
      "Grok signs in through its CLI on this machine. Add it to the providers whose CLI login the profile copies, or run its agents on this machine.",
    );
    // why: the person left Grok out on purpose, so one press must not put it back
    assert.equal(sandboxCliLoginSyncOffer(codexOnly), null);
  });

  it("promises nothing about a login the daemon has not looked at", () => {
    const accounts = [seat("codex", "acc-codex")];
    const blind = sandboxAccountReadiness(accounts, { sync: ON });
    assert.deepEqual(lines(blind), [
      "Codex ✗ CLI login sync is on, and its login on this machine has not been checked yet",
    ]);
    assert.equal(blind.providers[0]?.state, "login_not_copied");
    assert.equal(blind.state, "needs_attention");
    // why: a room speaks of what is known to stand in the way, and here nothing is; a turn that finds no login to copy says so itself
    assert.equal(sandboxAgentAccountNote({ provider: "codex" }, accounts, "boat.dev", { sync: ON }), null);
    // An account connected after the daemon looked is not taken for one it found a login for.
    const stale = sandboxAccountReadiness(accounts, { sync: ON, logins: { codex: copyable("acc-older") } });
    assert.deepEqual(lines(stale), lines(blind));
    assert.equal(sandboxCliLoginSyncOffer(sandboxAccountReadiness(accounts, { logins: {} })), null);
    // With the switch off and nothing known, every answer is what it was before the switch existed.
    assert.deepEqual(
      sandboxAccountReadiness(accounts, { sync: SANDBOX_CLI_LOGIN_SYNC_OFF, logins: null }),
      sandboxAccountReadiness(accounts),
    );
  });

  it("keeps Antigravity marked as a daemon on this machine, with the switch on or off", () => {
    const gemini = [seat("gemini", "acc-agy")];
    for (const sync of [undefined, ON]) {
      const readiness = sandboxAccountReadiness(gemini, { sync, logins: AGY });
      assert.deepEqual(lines(readiness), ["Gemini ✗ Antigravity (`agy`): local daemon on this machine only"]);
      assert.equal(readiness.providers[0]?.state, "local_daemon");
      assert.equal(
        readiness.providers[0]?.fix,
        `${AGY_REASON} Run its agents on this machine, or use a VM image where \`agy\` is already signed in.`,
      );
      assert.equal(readiness.state, "needs_attention");
      // why: the switch copies a file, and this sign-in has none, so offering it would promise what it cannot do
      assert.equal(sandboxCliLoginSyncOffer(readiness), null);
      assert.equal(readiness.providers[0]?.syncWouldHelp, undefined);
    }
    // A Gemini CLI login file is a file like any other, and is copied like any other.
    const cli = sandboxAccountReadiness(gemini, { sync: ON, logins: { gemini: copyable("acc-agy") } });
    assert.deepEqual(lines(cli), ["Gemini ✓ ready via CLI login sync"]);
  });

  it("says how many accounts are covered, and what holds the others back", () => {
    const logins: SandboxCliLogins = {
      claude: {
        ...copyable("acc-1"),
        accounts: [
          entry("acc-1", "syncable"),
          entry("acc-2", "unresolved", WRAPPER_REASON, WRAPPER_FIX),
          entry("acc-token", "token_forwarded"),
        ],
      },
    };
    const token = { env_var_name: "CLAUDE_CODE_OAUTH_TOKEN", has_secret: true };
    const three = [seat("claude", "acc-1"), seat("claude", "acc-2"), seat("claude", "acc-token", token)];
    const some = sandboxAccountReadiness(three, { sync: ON, logins });
    assert.deepEqual(lines(some), ["Claude ✓ ready via CLI login sync (2 of 3 accounts)"]);
    assert.equal(some.state, "ready");
    assert.equal(some.providers[0]?.fix, `${WRAPPER_REASON} ${WRAPPER_FIX}`);

    // With the switch off the token account still counts, and the switch is offered for the login it could copy.
    const off = sandboxAccountReadiness(three, { logins });
    assert.deepEqual(lines(off), ["Claude ✓ ready for MicroVMs (1 of 3 accounts)"]);
    assert.equal(off.providers[0]?.fix, "");
    assert.deepEqual(sandboxCliLoginSyncOffer(off)?.providers, ["claude"]);

    // An account whose login cannot be found for sure is told with the daemon's own reason and advice.
    const none = sandboxAccountReadiness([seat("claude", "acc-2")], { sync: ON, logins });
    assert.deepEqual(lines(none), ["Claude ✗ its CLI login folder cannot be told from here"]);
    assert.equal(none.providers[0]?.state, "login_not_copied");
    assert.equal(none.blocked[0]?.fix, `${WRAPPER_REASON} ${WRAPPER_FIX}`);
    assert.equal(sandboxCliLoginSyncOffer(none), null);

    // A token account is ready by its token, and is never said to be copied.
    const byToken = sandboxAccountReadiness([seat("claude", "acc-token", token)], { sync: ON, logins });
    assert.deepEqual(lines(byToken), ["Claude ✓ ready for MicroVMs"]);
    assert.equal(byToken.providers[0]?.via, undefined);
  });

  it("names each reason a login is not copied", () => {
    const told = (state: SandboxCliLoginState) =>
      lines(
        sandboxAccountReadiness([seat("codex", "acc-codex")], {
          sync: ON,
          logins: {
            codex: {
              available: state === "blocked",
              syncable: false,
              state,
              reason: "Why.",
              fix: "Do this.",
              accounts: [entry("acc-codex", state, "Why.", "Do this.")],
            },
          },
        }),
      );
    assert.deepEqual(told("not_found"), ["Codex ✗ no CLI login found on this machine"]);
    assert.deepEqual(told("blocked"), ["Codex ✗ its CLI login was refused by a safety check"]);
    assert.deepEqual(told("unresolved"), ["Codex ✗ its CLI login folder cannot be told from here"]);
  });

  it("counts the login this machine's CLI holds for a provider with no account at all", () => {
    const usual: SandboxCliLogins = { codex: copyable() };
    const off = sandboxAccountReadiness([], { needed: ["codex"], logins: usual });
    assert.equal(off.state, "no_accounts");
    assert.deepEqual(lines(off), ["Codex ✗ no account connected"]);
    assert.deepEqual(sandboxCliLoginSyncOffer(off)?.providers, ["codex"]);

    const on = sandboxAccountReadiness([], { needed: ["codex"], sync: ON, logins: usual });
    assert.equal(on.state, "ready");
    assert.deepEqual(lines(on), ["Codex ✓ ready via CLI login sync (the login on this machine)"]);
    // A provider nobody needs and nobody connected is still not listed.
    assert.deepEqual(sandboxAccountReadiness([], { sync: ON, logins: usual }).providers, []);
  });

  it("tells one agent what the switch would change for it", () => {
    const accounts = [
      seat("codex", "acc-codex"),
      seat("gemini", "acc-agy"),
      seat("claude", "acc-2"),
    ];
    const logins: SandboxCliLogins = {
      ...AGY,
      codex: copyable("acc-codex"),
      claude: {
        available: false,
        syncable: false,
        state: "unresolved",
        reason: WRAPPER_REASON,
        fix: WRAPPER_FIX,
        accounts: [entry("acc-2", "unresolved", WRAPPER_REASON, WRAPPER_FIX)],
      },
    };
    const codex = { provider: "codex" as const };
    assert.equal(
      sandboxAgentAccountNote(codex, accounts, "boat.dev", { logins })?.fix,
      'Turn on "Sync local CLI logins into VMs" on its sandbox profile, or run this agent on this machine.',
    );
    assert.equal(sandboxAgentAccountNote(codex, accounts, "boat.dev", { sync: ON, logins }), null);
    assert.equal(
      sandboxAgentAccountNote(codex, accounts, "boat.dev", {
        sync: { enabled: true, providers: ["grok"] },
        logins,
      })?.fix,
      "Add Codex to the providers whose CLI login its sandbox profile copies, or run this agent on this machine.",
    );
    assert.deepEqual(
      sandboxAgentAccountNote({ provider: "gemini" }, accounts, "boat.dev", { sync: ON, logins }),
      {
        provider: "gemini",
        label: "Gemini",
        state: "local_daemon",
        pill: "Gemini sign-in not in VM",
        text: "This Gemini account signs in through a daemon on this machine, which leaves no login file to copy, so it cannot be used inside boat.dev.",
        fix: AGY_FIX,
      },
    );
    assert.deepEqual(
      sandboxAgentAccountNote({ provider: "claude", accountId: "acc-2" }, accounts, "boat.dev", {
        sync: ON,
        logins,
      }),
      {
        provider: "claude",
        label: "Claude",
        state: "login_not_copied",
        pill: "Claude login not copied",
        text: `The CLI login of this Claude account cannot be copied into boat.dev. ${WRAPPER_REASON}`,
        fix: WRAPPER_FIX,
      },
    );
  });

  it("says under the provider chips why one cannot be chosen, and which accounts are left out", () => {
    assert.deepEqual(sandboxCliLoginNotes(null), []);
    assert.deepEqual(sandboxCliLoginNotes({ codex: copyable("acc-codex") }), []);
    assert.deepEqual(
      sandboxCliLoginNotes({
        ...AGY,
        codex: copyable("acc-codex"),
        claude: {
          ...copyable("acc-1"),
          accounts: [
            entry("acc-1", "syncable"),
            entry("acc-2", "unresolved", WRAPPER_REASON, WRAPPER_FIX),
            entry("acc-token", "token_forwarded"),
          ],
        },
      }),
      [
        {
          provider: "claude",
          label: "Claude",
          text: `1 of its 2 accounts is left out. ${WRAPPER_REASON} ${WRAPPER_FIX}`,
        },
        {
          provider: "gemini",
          label: "Gemini CLI",
          // The daemon speaks of one agent's turn. Under the chips of a profile it is every agent of the provider.
          text: `${AGY_REASON} Run its agents on this machine, or use a VM image where \`agy\` is already signed in.`,
        },
      ],
    );
  });
});

describe("the style rules of the setup screens", () => {
  const css = readFileSync(new URL("../src/styles/sandboxes.css", import.meta.url), "utf8").replace(
    /\/\*[\s\S]*?\*\//g,
    "",
  );
  const rules = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].map((match) => ({
    selectors: (match[1] ?? "").split(",").map((selector) => selector.trim()),
    body: match[2] ?? "",
  }));

  it("adds no animation that runs for ever", () => {
    // why: an endless animation makes the desktop's web view draw sixty times a second; the one there is belongs to the dot of a VM that is starting
    assert.deepEqual(
      [...css.matchAll(/@keyframes\s+([\w-]+)/g)].map((match) => match[1]),
      ["sbx-pulse"],
    );
    assert.equal([...css.matchAll(/\binfinite\b/g)].length, 1);
  });

  it("keeps the focus ring on a pill and on a size card", () => {
    // why: a chosen pill looks the same with the keyboard on it as without, so the ring is the only sign of where the keyboard is
    const hidden = rules
      .filter((rule) => /outline\s*:\s*(none|0)\b/.test(rule.body))
      .flatMap((rule) => rule.selectors)
      .filter((selector) => /\.sbx-(pill|size-card)(-on)?:focus/.test(selector));
    assert.deepEqual(hidden, []);
    assert.ok(rules.some((rule) => rule.selectors.includes(".sbx-pill:focus-visible")));
    assert.ok(rules.some((rule) => rule.selectors.includes(".sbx-size-card:focus-visible")));
  });
});
