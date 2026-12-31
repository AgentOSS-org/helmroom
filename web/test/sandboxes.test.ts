import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type {
  SandboxCapabilities,
  SandboxInstance,
  SandboxKind,
  SandboxKindInfo,
  SandboxProfile,
  SandboxState,
} from "../src/api/types";
import {
  NO_SANDBOX_CAPABILITIES,
  SANDBOX_ACTIONS,
  SANDBOX_KINDS,
  buildCreateSandboxProfileRequest,
  buildSandboxPickerOptions,
  buildUpdateSandboxProfileRequest,
  captainInheritLabel,
  countSandboxProfileUsage,
  crewmateInheritLabel,
  describeRoomSandbox,
  describeSandboxError,
  describeSandboxPlacement,
  effectiveSandboxSummary,
  emptySandboxProfileForm,
  findAgentSandboxInstance,
  formatSandboxAge,
  formatSandboxDuration,
  formatSandboxProfileUsage,
  formatSandboxResources,
  gateSandboxAction,
  hasSandboxFormErrors,
  listSandboxProfileUsers,
  liveSandboxInstances,
  parseSandboxNumberField,
  reconcileSandboxInstances,
  reconcileSandboxKinds,
  reconcileSandboxProfiles,
  resolveEffectiveSandboxProfile,
  safeSandboxUrl,
  sandboxActionSupported,
  sandboxCapabilitiesForInstance,
  sandboxCapabilitiesForKind,
  sandboxCapabilityChips,
  sandboxControlsNote,
  sandboxExposeAlwaysPublic,
  sandboxExposePortNote,
  sandboxExtraConfigKeys,
  sandboxFixedExposePort,
  sandboxKindFields,
  sandboxProbeStatus,
  sandboxProfileToForm,
  sandboxSecretIntent,
  sandboxSecretStatus,
  sandboxSnapshotNote,
  sandboxStateLabel,
  sandboxStateTone,
  sandboxTopologyLabel,
  spawnInheritLabel,
  validateSandboxAuthEnvVar,
  validateSandboxCallbackUrl,
  validateSandboxCliCommand,
  validateSandboxEndpointUrl,
  validateSandboxExtraConfig,
  validateSandboxPort,
  validateSandboxProfileForm,
  validateSandboxSnapshotId,
  validateSandboxVmName,
  visibleSandboxActions,
  type SandboxAction,
  type SandboxProfileFormValues,
} from "../src/utils/sandboxes";

const NOW = 1_800_000_000;

function profile(overrides: Partial<SandboxProfile> = {}): SandboxProfile {
  const kind = overrides.kind ?? "rackbay";
  return {
    id: "sbx-rack",
    workspace_id: "default",
    name: "Rack one",
    kind,
    has_secret: false,
    endpoint_url: kind === "rackbay" ? "https://rack.internal:7610" : "",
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

function instance(overrides: Partial<SandboxInstance> = {}): SandboxInstance {
  return {
    id: "sbi-1",
    workspace_id: "default",
    profile_id: "sbx-rack",
    mission_id: "m-1",
    worker_id: null,
    provider_kind: "rackbay",
    provider_vm_id: "vm-0001",
    provider_vm_name: "hr-m-1",
    state: "running",
    preview_url: null,
    vcpu: 2,
    memory_mib: 2048,
    disk_gib: 10,
    last_error: null,
    last_active_at: NOW,
    forked_from: null,
    detached: false,
    created_at: NOW,
    updated_at: NOW,
    ...overrides,
  };
}

function form(overrides: Partial<SandboxProfileFormValues> = {}): SandboxProfileFormValues {
  return {
    ...emptySandboxProfileForm("rackbay"),
    name: "Rack one",
    endpointUrl: "https://rack.internal:7610",
    ...overrides,
  };
}

const RACK = profile();
const LOCAL = profile({ id: "sbx-local", name: "Stay on host", kind: "local" });
const E2B = profile({ id: "sbx-e2b", name: "E2B cloud", kind: "e2b" });
const DISABLED = profile({ id: "sbx-off", name: "Old rack", enabled: false });
const PROFILES: readonly SandboxProfile[] = [RACK, LOCAL, E2B, DISABLED];

const ALL_STATES: readonly SandboxState[] = [
  "starting",
  "running",
  "paused",
  "hibernated",
  "stopped",
  "destroying",
  "destroyed",
  "failed",
];

describe("resolveEffectiveSandboxProfile", () => {
  it("falls back to the host when no level has a profile", () => {
    const eff = resolveEffectiveSandboxProfile(null, null, null, PROFILES);
    assert.deepEqual(eff, { profile: null, source: "host" });
    assert.deepEqual(
      resolveEffectiveSandboxProfile(
        { sandbox_profile_id: null },
        { sandbox_profile_id: null },
        { sandbox_profile_id: null },
        PROFILES,
      ),
      { profile: null, source: "host" },
    );
  });

  it("treats a missing field like null, as an older daemon sends it", () => {
    assert.deepEqual(resolveEffectiveSandboxProfile({}, {}, {}, PROFILES), {
      profile: null,
      source: "host",
    });
    assert.equal(
      resolveEffectiveSandboxProfile({ sandbox_profile_id: "  " }, {}, {}, PROFILES).source,
      "host",
    );
  });

  it("takes the first level that is set: crewmate, then Captain, then project", () => {
    const project = { sandbox_profile_id: "sbx-rack" };
    const mission = { sandbox_profile_id: "sbx-e2b" };
    const worker = { sandbox_profile_id: "sbx-local" };

    const fromProject = resolveEffectiveSandboxProfile(null, {}, project, PROFILES);
    assert.equal(fromProject.source, "project");
    assert.equal(fromProject.profile, RACK);

    const fromMission = resolveEffectiveSandboxProfile({}, mission, project, PROFILES);
    assert.equal(fromMission.source, "mission");
    assert.equal(fromMission.profile, E2B);

    const fromWorker = resolveEffectiveSandboxProfile(worker, mission, project, PROFILES);
    assert.equal(fromWorker.source, "worker");
    assert.equal(fromWorker.profile, LOCAL);
  });

  it("a cleared level inherits the next one", () => {
    const eff = resolveEffectiveSandboxProfile(
      { sandbox_profile_id: null },
      { sandbox_profile_id: null },
      { sandbox_profile_id: "sbx-rack" },
      PROFILES,
    );
    assert.equal(eff.source, "project");
    assert.equal(eff.profile?.id, "sbx-rack");
  });

  it("does not skip a disabled profile in favour of the next level", () => {
    const eff = resolveEffectiveSandboxProfile(
      { sandbox_profile_id: "sbx-off" },
      { sandbox_profile_id: "sbx-rack" },
      null,
      PROFILES,
    );
    assert.equal(eff.source, "worker");
    assert.equal(eff.profile, DISABLED);
  });

  it("reports an assigned profile it cannot find instead of falling through", () => {
    const eff = resolveEffectiveSandboxProfile(
      null,
      { sandbox_profile_id: "sbx-gone" },
      { sandbox_profile_id: "sbx-rack" },
      PROFILES,
    );
    assert.deepEqual(eff, { profile: null, source: "mission", missingProfileId: "sbx-gone" });
  });

  it("leaves missingProfileId out when the profile is known", () => {
    const eff = resolveEffectiveSandboxProfile(null, { sandbox_profile_id: "sbx-rack" }, null, PROFILES);
    assert.equal(Object.hasOwn(eff, "missingProfileId"), false);
  });
});

describe("describeSandboxPlacement", () => {
  it("runs on the host with no profile", () => {
    const info = describeSandboxPlacement({ profile: null, source: "host" });
    assert.deepEqual(info, { placement: "host", runsOnHost: true, canRun: true, warning: null });
  });

  it("treats a local profile as an explicit host opt-out", () => {
    const info = describeSandboxPlacement({ profile: LOCAL, source: "worker" });
    assert.equal(info.placement, "local_opt_out");
    assert.equal(info.runsOnHost, true);
    assert.equal(info.canRun, true);
    assert.equal(info.warning, null);
  });

  it("keeps a disabled local profile on the host, as the daemon does", () => {
    const info = describeSandboxPlacement({
      profile: { ...LOCAL, enabled: false },
      source: "mission",
    });
    assert.equal(info.placement, "local_opt_out");
    assert.equal(info.canRun, true);
  });

  it("puts an enabled provider profile in a MicroVM", () => {
    const info = describeSandboxPlacement({ profile: RACK, source: "project" });
    assert.deepEqual(info, {
      placement: "microvm",
      runsOnHost: false,
      canRun: true,
      warning: null,
    });
  });

  it("warns clearly that a disabled profile stops the agent and never falls back to this machine", () => {
    const info = describeSandboxPlacement({ profile: DISABLED, source: "mission" });
    assert.equal(info.placement, "disabled");
    assert.equal(info.runsOnHost, false);
    assert.equal(info.canRun, false);
    assert.match(info.warning ?? "", /"Old rack" is disabled, so this agent cannot run/);
    assert.match(info.warning ?? "", /never moved to this machine on its own/);
  });

  it("refuses to guess for a profile it cannot find", () => {
    const info = describeSandboxPlacement({
      profile: null,
      source: "worker",
      missingProfileId: "sbx-gone",
    });
    assert.equal(info.placement, "missing");
    assert.equal(info.runsOnHost, false);
    assert.equal(info.canRun, false);
    assert.match(info.warning ?? "", /sbx-gone/);
  });
});

describe("effective summaries and inherit labels", () => {
  it("summarizes where an agent ends up", () => {
    assert.equal(effectiveSandboxSummary({ profile: null, source: "host" }), "This machine");
    // why: the provider leads, so it is what stays in view when a narrow select cuts the text short
    assert.equal(effectiveSandboxSummary({ profile: RACK, source: "project" }), "Rackbay · Rack one");
    assert.equal(
      effectiveSandboxSummary({ profile: LOCAL, source: "mission" }),
      "This machine · Stay on host",
    );
    assert.equal(
      effectiveSandboxSummary({ profile: DISABLED, source: "mission" }),
      "Rackbay · Old rack (disabled)",
    );
    assert.equal(
      effectiveSandboxSummary({ profile: null, source: "worker", missingProfileId: "sbx-x" }),
      "unknown profile sbx-x",
    );
  });

  it("names the project a Captain inherits from", () => {
    assert.equal(captainInheritLabel(null, PROFILES), "No sandbox (this machine)");
    assert.equal(
      captainInheritLabel({ name: "Acme", sandbox_profile_id: "sbx-rack" }, PROFILES),
      "Rackbay · Rack one (from Acme)",
    );
    assert.equal(
      captainInheritLabel({ name: "Acme", sandbox_profile_id: null }, PROFILES),
      "This machine (from Acme)",
    );
    // why: a long project name sits at the end, where cutting it off loses nothing a person needs
    assert.match(
      captainInheritLabel(
        { name: "Atlas API platform rewrite", sandbox_profile_id: "sbx-rack" },
        PROFILES,
      ),
      /^Rackbay · Rack one \(from /,
    );
  });

  it("names what a crewmate inherits from its Captain", () => {
    assert.equal(
      crewmateInheritLabel({ sandbox_profile_id: "sbx-e2b" }, null, PROFILES),
      "E2B cloud (from its Captain)",
    );
    assert.equal(
      crewmateInheritLabel({}, { sandbox_profile_id: "sbx-rack" }, PROFILES),
      "Rackbay · Rack one (from its Captain)",
    );
    assert.equal(crewmateInheritLabel(null, null, PROFILES), "This machine (from its Captain)");
  });
});

describe("buildSandboxPickerOptions", () => {
  it("lists the inherit entry first and every profile after it", () => {
    const options = buildSandboxPickerOptions(PROFILES, null, "Inherit");
    assert.deepEqual(
      options.map((o) => o.value),
      ["", "sbx-rack", "sbx-local", "sbx-e2b", "sbx-off"],
    );
    assert.equal(options[0]?.label, "Inherit");
    assert.equal(options[1]?.label, "Rackbay · Rack one");
    // why: a profile that already leads with its provider's name is not given it a second time
    assert.equal(options[3]?.label, "E2B cloud");
  });

  it("marks the profile that keeps an agent on this machine, apart from having no profile", () => {
    const local = buildSandboxPickerOptions(PROFILES, null, "Inherit").find(
      (o) => o.value === "sbx-local",
    );
    assert.equal(local?.label, "This machine · Stay on host (always)");
    assert.equal(local?.disabled, false);
  });

  it("does not let a disabled profile be picked, unless it is the current choice", () => {
    const fresh = buildSandboxPickerOptions(PROFILES, null, "Inherit").find(
      (o) => o.value === "sbx-off",
    );
    assert.equal(fresh?.disabled, true);
    assert.match(fresh?.label ?? "", /\(disabled\)$/);

    const current = buildSandboxPickerOptions(PROFILES, "sbx-off", "Inherit").find(
      (o) => o.value === "sbx-off",
    );
    assert.equal(current?.disabled, false);
  });

  it("keeps an assigned profile it does not know as a choice so the value is not lost", () => {
    const options = buildSandboxPickerOptions(PROFILES, "sbx-gone", "Inherit");
    assert.deepEqual(options[options.length - 1], {
      value: "sbx-gone",
      label: "Unknown profile (sbx-gone)",
      disabled: false,
    });
  });

  it("offers only the inherit entry when there are no profiles", () => {
    assert.deepEqual(buildSandboxPickerOptions([], null, "None"), [
      { value: "", label: "None", disabled: false },
    ]);
  });
});

describe("capability matrix for all 8 kinds", () => {
  const expected: Record<SandboxKind, Record<SandboxAction, boolean>> = {
    local: {
      pause: false,
      resume: false,
      fork: false,
      snapshot: false,
      restore: false,
      expose_port: false,
      destroy: true,
    },
    rackbay: {
      pause: true,
      resume: true,
      fork: true,
      snapshot: true,
      restore: true,
      expose_port: true,
      destroy: true,
    },
    boxd: {
      pause: true,
      resume: true,
      fork: true,
      snapshot: true,
      restore: true,
      expose_port: true,
      destroy: true,
    },
    boat: {
      pause: true,
      resume: true,
      fork: true,
      snapshot: false,
      restore: false,
      expose_port: true,
      destroy: true,
    },
    e2b: {
      pause: true,
      resume: true,
      fork: true,
      snapshot: true,
      restore: false,
      expose_port: true,
      destroy: true,
    },
    daytona: {
      pause: true,
      resume: true,
      fork: true,
      snapshot: true,
      restore: false,
      expose_port: true,
      destroy: true,
    },
    fly_sprites: {
      pause: false,
      resume: false,
      fork: false,
      snapshot: true,
      restore: true,
      expose_port: true,
      destroy: true,
    },
    custom_cli: {
      pause: false,
      resume: false,
      fork: false,
      snapshot: false,
      restore: false,
      expose_port: false,
      destroy: true,
    },
  };

  it("knows exactly the eight kinds", () => {
    assert.deepEqual(
      [...SANDBOX_KINDS].sort(),
      ["boat", "boxd", "custom_cli", "daytona", "e2b", "fly_sprites", "local", "rackbay"],
    );
  });

  for (const kind of SANDBOX_KINDS) {
    it(`gates every action for ${kind} by its default capabilities`, () => {
      const caps = sandboxCapabilitiesForKind(kind);
      for (const action of SANDBOX_ACTIONS) {
        assert.equal(
          sandboxActionSupported(action, caps),
          expected[kind][action],
          `${kind} ${action}`,
        );
      }
    });
  }

  it("lets E2B and Daytona snapshot without restore, and says so", () => {
    for (const kind of ["e2b", "daytona"] as const) {
      const caps = sandboxCapabilitiesForKind(kind);
      assert.equal(sandboxActionSupported("snapshot", caps), true);
      assert.equal(sandboxActionSupported("restore", caps), false);
      assert.match(sandboxSnapshotNote(caps) ?? "", /cannot restore a snapshot/);
      const shown = visibleSandboxActions({ state: "running" }, caps);
      assert.equal(shown.includes("snapshot"), true);
      assert.equal(shown.includes("restore"), false);
    }
    assert.equal(sandboxSnapshotNote(sandboxCapabilitiesForKind("rackbay")), null);
    assert.equal(sandboxSnapshotNote(sandboxCapabilitiesForKind("boat")), null);
  });

  it("offers Fly Sprites no pause, resume or fork", () => {
    const caps = sandboxCapabilitiesForKind("fly_sprites");
    for (const state of ALL_STATES) {
      const shown = visibleSandboxActions({ state }, caps);
      assert.equal(shown.includes("pause"), false, state);
      assert.equal(shown.includes("resume"), false, state);
      assert.equal(shown.includes("fork"), false, state);
    }
    assert.deepEqual(visibleSandboxActions({ state: "running" }, caps), [
      "snapshot",
      "restore",
      "expose_port",
      "destroy",
    ]);
  });

  it("shows only Destroy for a backend with no capabilities", () => {
    for (const kind of ["local", "custom_cli"] as const) {
      assert.deepEqual(
        visibleSandboxActions({ state: "running" }, sandboxCapabilitiesForKind(kind)),
        ["destroy"],
      );
    }
  });

  it("treats a backend that only reports snapshot_restore as able to snapshot", () => {
    const caps: SandboxCapabilities = { ...NO_SANDBOX_CAPABILITIES, snapshot_restore: true };
    assert.equal(sandboxActionSupported("snapshot", caps), true);
    assert.equal(sandboxActionSupported("restore", caps), true);
  });

  it("reports no capabilities for a kind it does not know", () => {
    assert.deepEqual(sandboxCapabilitiesForKind("warp_drive"), NO_SANDBOX_CAPABILITIES);
  });

  it("prefers what the daemon's kinds list says over the built-in matrix", () => {
    const kinds: readonly SandboxKindInfo[] = [
      {
        kind: "boat",
        display_name: "boat",
        capabilities: { ...sandboxCapabilitiesForKind("boat"), snapshot: true },
        uses_cli: false,
        default_endpoint_url: "https://boat.dev/api/v1",
        default_auth_env_var: "BOAT_API_KEY",
        default_workspace_dir: "/home/user/workspace",
      },
    ];
    assert.equal(sandboxCapabilitiesForKind("boat", kinds).snapshot, true);
    assert.equal(sandboxCapabilitiesForKind("boat").snapshot, false);
  });
});

describe("sandboxCapabilitiesForInstance", () => {
  it("uses the profile's capabilities, which for custom_cli are what the probe reported", () => {
    const probed = profile({
      id: "sbx-custom",
      kind: "custom_cli",
      capabilities: { ...NO_SANDBOX_CAPABILITIES, pause_resume: true, expose_port: true },
    });
    const caps = sandboxCapabilitiesForInstance(
      { profile_id: "sbx-custom", provider_kind: "custom_cli" },
      [probed],
    );
    assert.equal(caps.pause_resume, true);
    assert.equal(caps.expose_port, true);
    assert.equal(caps.fork, false);
  });

  it("falls back to the kind's defaults when the profile is not loaded", () => {
    const caps = sandboxCapabilitiesForInstance(
      { profile_id: "sbx-unknown", provider_kind: "daytona" },
      [],
    );
    assert.deepEqual(caps, sandboxCapabilitiesForKind("daytona"));
  });
});

describe("gateSandboxAction by VM state", () => {
  const caps = sandboxCapabilitiesForKind("rackbay");

  it("hides what the backend cannot do, with the reason", () => {
    const gate = gateSandboxAction("fork", { state: "running" }, sandboxCapabilitiesForKind("fly_sprites"));
    assert.deepEqual(gate, {
      supported: false,
      enabled: false,
      reason: "This backend cannot fork.",
    });
  });

  it("enables everything but Resume on a running VM", () => {
    for (const action of SANDBOX_ACTIONS) {
      const gate = gateSandboxAction(action, { state: "running" }, caps);
      assert.equal(gate.supported, true, action);
      assert.equal(gate.enabled, action !== "resume", action);
    }
  });

  it("offers Resume, not Pause, on a paused, hibernated or stopped VM", () => {
    for (const state of ["paused", "hibernated", "stopped"] as const) {
      assert.equal(gateSandboxAction("resume", { state }, caps).enabled, true, state);
      assert.equal(gateSandboxAction("pause", { state }, caps).enabled, false, state);
      assert.equal(gateSandboxAction("expose_port", { state }, caps).enabled, false, state);
      assert.equal(gateSandboxAction("snapshot", { state }, caps).enabled, true, state);
      const shown = visibleSandboxActions({ state }, caps);
      assert.equal(shown.includes("resume"), true, state);
      assert.equal(shown.includes("pause"), false, state);
    }
  });

  it("shows Pause and Resume in one slot", () => {
    for (const state of ALL_STATES) {
      const shown = visibleSandboxActions({ state }, caps);
      assert.equal(shown.includes("pause") && shown.includes("resume"), false, state);
      assert.equal(shown.includes("pause") || shown.includes("resume"), true, state);
    }
  });

  it("leaves only Destroy on a failed VM so a refused destroy can be retried", () => {
    for (const action of SANDBOX_ACTIONS) {
      const gate = gateSandboxAction(action, { state: "failed" }, caps);
      assert.equal(gate.enabled, action === "destroy", action);
    }
  });

  it("keeps Destroy available while a VM is starting or stuck destroying", () => {
    for (const state of ["starting", "destroying"] as const) {
      for (const action of SANDBOX_ACTIONS) {
        const gate = gateSandboxAction(action, { state }, caps);
        assert.equal(gate.enabled, action === "destroy", `${state} ${action}`);
        if (action !== "destroy") {
          assert.notEqual(gate.reason, "", `${state} ${action}`);
        }
      }
    }
  });

  it("disables everything on a destroyed VM", () => {
    for (const action of SANDBOX_ACTIONS) {
      assert.equal(gateSandboxAction(action, { state: "destroyed" }, caps).enabled, false, action);
    }
  });
});

describe("expose port specifics", () => {
  it("pins Fly Sprites to port 8080", () => {
    assert.equal(sandboxFixedExposePort("fly_sprites"), 8080);
    assert.equal(sandboxFixedExposePort("rackbay"), null);
    assert.equal(validateSandboxPort("8080", "fly_sprites"), null);
    assert.match(validateSandboxPort("3000", "fly_sprites") ?? "", /only expose port 8080/);
    assert.match(sandboxExposePortNote("fly_sprites") ?? "", /8080/);
  });

  it("says that E2B and boxd addresses are always public", () => {
    for (const kind of ["e2b", "boxd"]) {
      assert.equal(sandboxExposeAlwaysPublic(kind), true);
      assert.match(sandboxExposePortNote(kind) ?? "", /anyone who has its address/);
    }
    for (const kind of ["rackbay", "boat", "daytona", "fly_sprites"]) {
      assert.equal(sandboxExposeAlwaysPublic(kind), false);
    }
    assert.equal(sandboxExposePortNote("rackbay"), null);
  });

  it("accepts only ports 1 to 65535", () => {
    for (const ok of ["1", "80", "3000", "65535", " 8080 "]) {
      assert.equal(validateSandboxPort(ok, "rackbay"), null, ok);
    }
    for (const bad of ["", "0", "65536", "-1", "80.5", "8e3", "http", "999999"]) {
      assert.notEqual(validateSandboxPort(bad, "rackbay"), null, bad);
    }
  });
});

describe("secret payloads are write-only", () => {
  const stored = profile({ has_secret: true });

  it("omits secret_value on update when the field was not touched", () => {
    const body = buildUpdateSandboxProfileRequest(sandboxProfileToForm(stored), stored);
    assert.equal(Object.hasOwn(body, "secret_value"), false);
    assert.deepEqual(body, {});
  });

  it("never prefills the stored credential into the form", () => {
    const values = sandboxProfileToForm(stored);
    assert.equal(values.secretValue, "");
    assert.equal(values.clearSecret, false);
  });

  it("sends the typed credential, trimmed", () => {
    const body = buildUpdateSandboxProfileRequest(
      { ...sandboxProfileToForm(stored), secretValue: "  rb_live_123\n" },
      stored,
    );
    assert.deepEqual(body, { secret_value: "rb_live_123" });
  });

  it('sends secret_value "" only when the person chose to clear the stored secret', () => {
    const body = buildUpdateSandboxProfileRequest(
      { ...sandboxProfileToForm(stored), clearSecret: true },
      stored,
    );
    assert.deepEqual(body, { secret_value: "" });
  });

  it("does not clear when nothing is stored", () => {
    const bare = profile({ has_secret: false });
    const body = buildUpdateSandboxProfileRequest(
      { ...sandboxProfileToForm(bare), clearSecret: true },
      bare,
    );
    assert.equal(Object.hasOwn(body, "secret_value"), false);
  });

  it("lets a typed value win over the clear choice", () => {
    const body = buildUpdateSandboxProfileRequest(
      { ...sandboxProfileToForm(stored), clearSecret: true, secretValue: "new-token" },
      stored,
    );
    assert.deepEqual(body, { secret_value: "new-token" });
  });

  it("treats whitespace in the field as untouched", () => {
    const body = buildUpdateSandboxProfileRequest(
      { ...sandboxProfileToForm(stored), secretValue: "   " },
      stored,
    );
    assert.equal(Object.hasOwn(body, "secret_value"), false);
  });

  it("names the three intents", () => {
    assert.equal(sandboxSecretIntent({ secretValue: "", clearSecret: false }, true), "keep");
    assert.equal(sandboxSecretIntent({ secretValue: "x", clearSecret: false }, true), "set");
    assert.equal(sandboxSecretIntent({ secretValue: "", clearSecret: true }, true), "clear");
    assert.equal(sandboxSecretIntent({ secretValue: "", clearSecret: true }, false), "keep");
    assert.equal(sandboxSecretIntent({ secretValue: "x", clearSecret: true }, false), "set");
  });

  it("includes secret_value on create only when one was typed, and never as an empty string", () => {
    const without = buildCreateSandboxProfileRequest(form());
    assert.equal(Object.hasOwn(without, "secret_value"), false);

    const cleared = buildCreateSandboxProfileRequest(form({ clearSecret: true }));
    assert.equal(Object.hasOwn(cleared, "secret_value"), false);

    const withSecret = buildCreateSandboxProfileRequest(form({ secretValue: " tok " }));
    assert.equal(withSecret.secret_value, "tok");
  });

  it("never sends a credential for a local profile", () => {
    const body = buildCreateSandboxProfileRequest(
      form({ kind: "local", secretValue: "leftover", endpointUrl: "https://x.example" }),
    );
    assert.equal(Object.hasOwn(body, "secret_value"), false);
    assert.equal(Object.hasOwn(body, "endpoint_url"), false);

    const localStored = profile({ id: "sbx-l", kind: "local", has_secret: true });
    const update = buildUpdateSandboxProfileRequest(
      { ...sandboxProfileToForm(localStored), clearSecret: true, secretValue: "x" },
      localStored,
    );
    assert.equal(Object.hasOwn(update, "secret_value"), false);
  });
});

describe("create and update payloads", () => {
  it("builds a minimal create body", () => {
    assert.deepEqual(buildCreateSandboxProfileRequest(form()), {
      name: "Rack one",
      kind: "rackbay",
      endpoint_url: "https://rack.internal:7610",
      topology: "shared_captain",
      network_isolated: false,
      enabled: true,
      is_default: false,
    });
  });

  it("carries sizing, lifecycle and advanced settings on create", () => {
    const body = buildCreateSandboxProfileRequest(
      form({
        name: "  Big rack  ",
        defaultImage: "ubuntu-24.04",
        vcpu: "4",
        memoryMib: "8192",
        diskGib: "40",
        idlePauseSecs: "600",
        ttlSecs: "86400",
        topology: "isolated_per_agent",
        networkIsolated: true,
        callbackUrl: "https://helm.example:7710",
        extraConfigJson: ' {"cpu":"dedicated:2"} ',
        authEnvVar: "MY_RACK_TOKEN",
        isDefault: true,
      }),
    );
    assert.deepEqual(body, {
      name: "Big rack",
      kind: "rackbay",
      endpoint_url: "https://rack.internal:7610",
      auth_env_var: "MY_RACK_TOKEN",
      default_image: "ubuntu-24.04",
      default_vcpu: 4,
      default_memory_mib: 8192,
      default_disk_gib: 40,
      idle_pause_secs: 600,
      ttl_secs: 86400,
      topology: "isolated_per_agent",
      network_isolated: true,
      callback_url: "https://helm.example:7710",
      extra_config_json: '{"cpu":"dedicated:2"}',
      enabled: true,
      is_default: true,
    });
  });

  it("sends cli_command only for kinds driven through a program", () => {
    const boxd = buildCreateSandboxProfileRequest(
      form({ kind: "boxd", endpointUrl: "", cliCommand: "boxd" }),
    );
    assert.equal(boxd.cli_command, "boxd");
    const e2b = buildCreateSandboxProfileRequest(
      form({ kind: "e2b", endpointUrl: "", cliCommand: "leftover" }),
    );
    assert.equal(Object.hasOwn(e2b, "cli_command"), false);
  });

  it("sends only the fields that changed on update", () => {
    const original = profile({ default_vcpu: 2, default_image: "base", topology: "shared_captain" });
    const body = buildUpdateSandboxProfileRequest(
      {
        ...sandboxProfileToForm(original),
        name: "Rack two",
        vcpu: "8",
        enabled: false,
      },
      original,
    );
    assert.deepEqual(body, { name: "Rack two", default_vcpu: 8, enabled: false });
  });

  it("clears a number with null and a text field with an empty string", () => {
    const original = profile({
      default_vcpu: 2,
      ttl_secs: 3600,
      default_image: "base",
      extra_config_json: '{"cpu":"shared:2"}',
      callback_url: "https://helm.example:7710",
    });
    const body = buildUpdateSandboxProfileRequest(
      {
        ...sandboxProfileToForm(original),
        vcpu: "",
        ttlSecs: " ",
        defaultImage: "",
        extraConfigJson: "",
        callbackUrl: "",
      },
      original,
    );
    assert.deepEqual(body, {
      default_image: "",
      default_vcpu: null,
      ttl_secs: null,
      callback_url: "",
      extra_config_json: "",
    });
  });

  it("never sends a kind on update, even if the form's kind was tampered with", () => {
    const original = profile();
    const body = buildUpdateSandboxProfileRequest(
      { ...sandboxProfileToForm(original), kind: "e2b" },
      original,
    );
    assert.equal(Object.hasOwn(body, "kind"), false);
    assert.deepEqual(body, {});
  });

  it("round-trips a profile through the form without inventing changes", () => {
    const original = profile({
      id: "sbx-full",
      kind: "boxd",
      endpoint_url: "",
      cli_command: "/usr/local/bin/boxd",
      auth_env_var: "BOXD_TOKEN",
      default_image: "img",
      default_vcpu: 2,
      default_memory_mib: 4096,
      default_disk_gib: 20,
      idle_pause_secs: 300,
      ttl_secs: 7200,
      topology: "isolated_per_agent",
      network_isolated: true,
      callback_url: "https://helm.example:7710",
      extra_config_json: '{"region":"eu"}',
      is_default: true,
      has_secret: true,
    });
    assert.deepEqual(buildUpdateSandboxProfileRequest(sandboxProfileToForm(original), original), {});
  });
});

describe("validateSandboxProfileForm", () => {
  it("accepts a plain Rackbay profile", () => {
    const errors = validateSandboxProfileForm(form());
    assert.deepEqual(errors, {});
    assert.equal(hasSandboxFormErrors(errors), false);
  });

  it("requires a name of at most 80 characters", () => {
    assert.equal(validateSandboxProfileForm(form({ name: "   " })).name, "Give the profile a name.");
    assert.equal(validateSandboxProfileForm(form({ name: "x".repeat(80) })).name, undefined);
    assert.equal(
      validateSandboxProfileForm(form({ name: "x".repeat(81) })).name,
      "Use at most 80 characters.",
    );
    assert.equal(validateSandboxProfileForm(form({ name: ` ${"x".repeat(80)} ` })).name, undefined);
  });

  it("counts characters, not UTF-16 units, in the name", () => {
    assert.equal(validateSandboxProfileForm(form({ name: "🚀".repeat(80) })).name, undefined);
    assert.notEqual(validateSandboxProfileForm(form({ name: "🚀".repeat(81) })).name, undefined);
  });

  it("refuses control characters in the name", () => {
    assert.equal(
      validateSandboxProfileForm(form({ name: "Rack\u0007one" })).name,
      "Use plain printable text.",
    );
  });

  it("requires endpoint_url for rackbay only", () => {
    assert.match(
      validateSandboxProfileForm(form({ endpointUrl: " " })).endpointUrl ?? "",
      /Rackbay needs your rack's address/,
    );
    for (const kind of ["boxd", "boat", "e2b", "daytona", "fly_sprites"] as const) {
      assert.equal(
        validateSandboxProfileForm(form({ kind, endpointUrl: "" })).endpointUrl,
        undefined,
        kind,
      );
    }
  });

  it("requires cli_command for custom_cli, named helmroom-sandbox-<name>", () => {
    const base = { kind: "custom_cli", endpointUrl: "" } as const;
    assert.match(
      validateSandboxProfileForm(form({ ...base, cliCommand: "" })).cliCommand ?? "",
      /Enter the driver program/,
    );
    assert.match(
      validateSandboxProfileForm(form({ ...base, cliCommand: "mycloud" })).cliCommand ?? "",
      /must be named helmroom-sandbox-<name>/,
    );
    assert.equal(
      validateSandboxProfileForm(form({ ...base, cliCommand: "helmroom-sandbox-mycloud" }))
        .cliCommand,
      undefined,
    );
    assert.equal(
      validateSandboxProfileForm(
        form({ ...base, cliCommand: "/usr/local/bin/helmroom-sandbox-mycloud" }),
      ).cliCommand,
      undefined,
    );
  });

  it("leaves cli_command optional for boxd and ignores it for HTTP kinds", () => {
    assert.equal(
      validateSandboxProfileForm(form({ kind: "boxd", endpointUrl: "", cliCommand: "" })).cliCommand,
      undefined,
    );
    assert.equal(
      validateSandboxProfileForm(form({ kind: "e2b", endpointUrl: "", cliCommand: "rm -rf /" }))
        .cliCommand,
      undefined,
    );
  });

  it("checks only the name for a local profile", () => {
    const errors = validateSandboxProfileForm(
      form({
        kind: "local",
        endpointUrl: "not a url",
        extraConfigJson: "[",
        vcpu: "999",
        cliCommand: "a b",
      }),
    );
    assert.deepEqual(errors, {});
    assert.equal(validateSandboxProfileForm(form({ kind: "local", name: "" })).name !== undefined, true);
  });

  it("requires extra_config_json to be one JSON object", () => {
    const check = (raw: string) => validateSandboxProfileForm(form({ extraConfigJson: raw })).extraConfigJson;
    assert.equal(check(""), undefined);
    assert.equal(check("   "), undefined);
    assert.equal(check('{"workspace_dir":"/workspace","upload_cli":true}'), undefined);
    assert.match(check("{not json") ?? "", /not valid JSON/);
    assert.match(check("[1,2]") ?? "", /one JSON object/);
    assert.match(check('"text"') ?? "", /one JSON object/);
    assert.match(check("null") ?? "", /one JSON object/);
    assert.match(check("42") ?? "", /one JSON object/);
  });

  it("holds numeric fields to the daemon's limits", () => {
    const cases: readonly (readonly [keyof SandboxProfileFormValues, string, boolean])[] = [
      ["vcpu", "1", true],
      ["vcpu", "64", true],
      ["vcpu", "0", false],
      ["vcpu", "65", false],
      ["vcpu", "2.5", false],
      ["vcpu", "two", false],
      ["memoryMib", "128", true],
      ["memoryMib", "127", false],
      ["memoryMib", "1048576", true],
      ["memoryMib", "1048577", false],
      ["diskGib", "1", true],
      ["diskGib", "4096", true],
      ["diskGib", "4097", false],
      ["idlePauseSecs", "30", true],
      ["idlePauseSecs", "29", false],
      ["idlePauseSecs", "604800", true],
      ["idlePauseSecs", "604801", false],
      ["ttlSecs", "60", true],
      ["ttlSecs", "59", false],
      ["ttlSecs", "2592000", true],
      ["ttlSecs", "2592001", false],
    ];
    for (const [field, value, ok] of cases) {
      const errors = validateSandboxProfileForm(form({ [field]: value }));
      assert.equal(hasSandboxFormErrors(errors), !ok, `${field}=${value}`);
    }
  });

  it("refuses an oversized credential unless it is being cleared", () => {
    const huge = "k".repeat(8 * 1024 + 1);
    assert.match(
      validateSandboxProfileForm(form({ secretValue: huge })).secretValue ?? "",
      /at most 8 KiB/,
    );
    assert.equal(
      validateSandboxProfileForm(form({ secretValue: "k".repeat(8 * 1024) })).secretValue,
      undefined,
    );
  });

  it("checks the callback address and the credential variable", () => {
    assert.notEqual(
      validateSandboxProfileForm(form({ callbackUrl: "http://helm.example:7710" })).callbackUrl,
      undefined,
    );
    assert.equal(
      validateSandboxProfileForm(form({ callbackUrl: "http://127.0.0.1:7710" })).callbackUrl,
      undefined,
    );
    assert.notEqual(validateSandboxProfileForm(form({ authEnvVar: "path" })).authEnvVar, undefined);
    assert.equal(validateSandboxProfileForm(form({ authEnvVar: "RACK_TOKEN" })).authEnvVar, undefined);
  });
});

describe("field validators", () => {
  it("accepts https endpoints and loopback http only", () => {
    for (const ok of [
      "https://rack.internal:7610",
      "https://api.e2b.app",
      "https://app.daytona.io/api",
      "http://127.0.0.1:7610",
      "http://localhost:7610/v1",
      "http://[::1]:7610",
    ]) {
      assert.equal(validateSandboxEndpointUrl(ok), null, ok);
    }
    for (const bad of [
      "",
      "rack.internal:7610",
      "http://rack.internal:7610",
      "ftp://rack.internal",
      "javascript:alert(1)",
      "https://user:pw@rack.internal",
      "https://rack.internal/?x=1",
      "https://rack.internal/#frag",
      "https://rack.internal/?",
      "https://169.254.169.254/latest",
      "https://0.0.0.0",
      "https://224.0.0.1",
      "https://[fe80::1]",
      "https://rack internal",
      `https://${"a".repeat(520)}.example`,
    ]) {
      assert.notEqual(validateSandboxEndpointUrl(bad), null, bad);
    }
  });

  it("holds every _url key of the driver settings to the endpoint rules", () => {
    assert.equal(validateSandboxExtraConfig('{"toolbox_url":"https://tb.example"}'), null);
    assert.match(
      validateSandboxExtraConfig('{"toolbox_url":"http://tb.example"}') ?? "",
      /^toolbox_url: Use https/,
    );
    assert.equal(validateSandboxExtraConfig('{"envd_url":""}'), null);
  });

  it("requires absolute, normalized guest folders in the driver settings", () => {
    assert.equal(validateSandboxExtraConfig('{"workspace_dir":"/srv/work"}'), null);
    assert.match(validateSandboxExtraConfig('{"workspace_dir":"work"}') ?? "", /absolute/);
    assert.match(validateSandboxExtraConfig('{"state_dir":"/var/../etc"}') ?? "", /'\.\.'/);
    assert.match(validateSandboxExtraConfig('{"state_dir":7}') ?? "", /must be a string/);
  });

  it("refuses driver settings over 16 KiB", () => {
    const big = JSON.stringify({ note: "x".repeat(16 * 1024) });
    assert.match(validateSandboxExtraConfig(big) ?? "", /under 16 KiB/);
  });

  it("accepts one program name or absolute path, with no shell syntax", () => {
    for (const ok of ["boxd", "/usr/local/bin/boxd", "C:\\tools\\boxd.exe", "boxd-2.1"]) {
      assert.equal(validateSandboxCliCommand("boxd", ok), null, ok);
    }
    for (const bad of [
      "boxd --flag",
      "boxd;rm",
      "$(boxd)",
      "./boxd",
      "bin/boxd",
      "../boxd",
      "/usr/../bin/boxd",
      "-boxd",
      "a:b",
    ]) {
      assert.notEqual(validateSandboxCliCommand("boxd", bad), null, bad);
    }
    assert.notEqual(validateSandboxCliCommand("custom_cli", "helmroom-sandbox-"), null);
    assert.equal(validateSandboxCliCommand("custom_cli", "helmroom-sandbox-x.exe"), null);
  });

  it("accepts upper-case credential variable names and refuses reserved ones", () => {
    for (const ok of ["", "RACKBAY_TOKEN", "_PRIVATE", "E2B_API_KEY", "A1"]) {
      assert.equal(validateSandboxAuthEnvVar(ok), null, ok);
    }
    for (const bad of [
      "rackbay_token",
      "1TOKEN",
      "MY-TOKEN",
      "PATH",
      "HOME",
      "HELMROOM_TOKEN",
      "LD_PRELOAD",
      "DYLD_INSERT_LIBRARIES",
      "X".repeat(65),
    ]) {
      assert.notEqual(validateSandboxAuthEnvVar(bad), null, bad);
    }
  });

  it("accepts a callback address with a path or query, but not plain http off this machine", () => {
    assert.equal(validateSandboxCallbackUrl("https://helm.example:7710"), null);
    assert.equal(validateSandboxCallbackUrl("http://localhost:7710"), null);
    assert.notEqual(validateSandboxCallbackUrl("http://10.0.0.5:7710"), null);
    assert.notEqual(validateSandboxCallbackUrl("https://u:p@helm.example"), null);
    assert.notEqual(validateSandboxCallbackUrl("helm.example"), null);
  });

  it("accepts VM, fork and snapshot names the daemon accepts", () => {
    for (const ok of ["", "  ", "fork-1", "Snap_2.0", "a"]) {
      assert.equal(validateSandboxVmName(ok), null, ok);
    }
    for (const bad of ["-fork", ".hidden", "a b", "a/b", "a..b", "x".repeat(129), "naïve"]) {
      assert.notEqual(validateSandboxVmName(bad), null, bad);
    }
    assert.equal(validateSandboxSnapshotId("snap-1798495533"), null);
    assert.match(validateSandboxSnapshotId("  ") ?? "", /Enter the id/);
    assert.notEqual(validateSandboxSnapshotId("../etc"), null);
  });

  it("parses whole numbers from form fields", () => {
    assert.equal(parseSandboxNumberField(""), null);
    assert.equal(parseSandboxNumberField("  "), null);
    assert.equal(parseSandboxNumberField(" 42 "), 42);
    assert.equal(Number.isNaN(parseSandboxNumberField("4.2")), true);
    assert.equal(Number.isNaN(parseSandboxNumberField("-4")), true);
    assert.equal(Number.isNaN(parseSandboxNumberField("1e3")), true);
  });

  it("shows only the inputs a kind takes", () => {
    assert.deepEqual(sandboxKindFields("local"), {
      provider: false,
      endpointUrl: false,
      endpointRequired: false,
      cliCommand: false,
      cliRequired: false,
    });
    assert.deepEqual(sandboxKindFields("rackbay"), {
      provider: true,
      endpointUrl: true,
      endpointRequired: true,
      cliCommand: false,
      cliRequired: false,
    });
    assert.equal(sandboxKindFields("boxd").cliCommand, true);
    assert.equal(sandboxKindFields("boxd").cliRequired, false);
    assert.equal(sandboxKindFields("custom_cli").cliRequired, true);
    for (const kind of ["boat", "e2b", "daytona", "fly_sprites"]) {
      assert.equal(sandboxKindFields(kind).cliCommand, false, kind);
      assert.equal(sandboxKindFields(kind).endpointRequired, false, kind);
    }
  });
});

describe("safeSandboxUrl", () => {
  it("passes https addresses, normalized", () => {
    assert.equal(safeSandboxUrl("https://vm-1.preview.example"), "https://vm-1.preview.example/");
    assert.equal(
      safeSandboxUrl("  https://8080-abc.e2b.app/path?x=1#top "),
      "https://8080-abc.e2b.app/path?x=1#top",
    );
    assert.equal(safeSandboxUrl("HTTPS://Preview.Example/"), "https://preview.example/");
  });

  it("passes plain http only to this machine", () => {
    assert.equal(safeSandboxUrl("http://127.0.0.1:8080"), "http://127.0.0.1:8080/");
    assert.equal(safeSandboxUrl("http://localhost:3000/app"), "http://localhost:3000/app");
    assert.equal(safeSandboxUrl("http://[::1]:3000"), "http://[::1]:3000/");
    assert.equal(safeSandboxUrl("http://127.8.9.1"), "http://127.8.9.1/");
    for (const remote of [
      "http://preview.example",
      "http://10.0.0.4:8080",
      "http://192.168.1.2",
      "http://localhost.evil.example",
      "http://127.0.0.1.evil.example",
      "http://1270.0.0.1",
    ]) {
      assert.equal(safeSandboxUrl(remote), null, remote);
    }
  });

  it("never passes a script, data or file address", () => {
    for (const bad of [
      "javascript:alert(1)",
      "JaVaScRiPt:alert(1)",
      " javascript:alert(1)",
      "java\nscript:alert(1)",
      "java\tscript:alert(1)",
      "data:text/html,<script>alert(1)</script>",
      "data:text/html;base64,PHNjcmlwdD4=",
      "vbscript:msgbox(1)",
      "file:///etc/passwd",
      "blob:https://preview.example/uuid",
      "ftp://preview.example",
      "ws://preview.example",
      "about:blank",
    ]) {
      assert.equal(safeSandboxUrl(bad), null, bad);
    }
  });

  it("refuses relative, scheme-less and malformed addresses", () => {
    for (const bad of [
      "",
      "   ",
      "preview.example",
      "//preview.example",
      "/local/path",
      "https:",
      "https://",
      "https:/preview.example",
      "https:\\\\preview.example",
      "https://preview example",
      "https://preview.example/\u0000",
      "https://preview.example/a\nb",
    ]) {
      assert.equal(safeSandboxUrl(bad), null, JSON.stringify(bad));
    }
  });

  it("refuses embedded credentials", () => {
    assert.equal(safeSandboxUrl("https://user:pw@preview.example"), null);
    assert.equal(safeSandboxUrl("https://user@preview.example"), null);
    assert.equal(safeSandboxUrl("https://preview.example@evil.example"), null);
  });

  it("refuses anything that is not a string, and absurdly long input", () => {
    assert.equal(safeSandboxUrl(null), null);
    assert.equal(safeSandboxUrl(undefined), null);
    assert.equal(safeSandboxUrl(`https://preview.example/${"a".repeat(2100)}`), null);
  });
});

describe("VM lookup", () => {
  const shared = profile({ id: "sbx-shared", topology: "shared_captain" });
  const isolated = profile({ id: "sbx-iso", topology: "isolated_per_agent" });

  it("gives every agent the Captain's VM under shared_captain", () => {
    const captainVm = instance({ id: "sbi-cap", profile_id: "sbx-shared" });
    const list = [captainVm];
    assert.equal(findAgentSandboxInstance(list, shared, "m-1", null), captainVm);
    assert.equal(findAgentSandboxInstance(list, shared, "m-1", "w-1"), captainVm);
  });

  it("gives each agent its own VM under isolated_per_agent", () => {
    const captainVm = instance({ id: "sbi-cap", profile_id: "sbx-iso" });
    const crewVm = instance({ id: "sbi-w1", profile_id: "sbx-iso", worker_id: "w-1" });
    const list = [captainVm, crewVm];
    assert.equal(findAgentSandboxInstance(list, isolated, "m-1", null), captainVm);
    assert.equal(findAgentSandboxInstance(list, isolated, "m-1", "w-1"), crewVm);
    assert.equal(findAgentSandboxInstance(list, isolated, "m-1", "w-2"), null);
  });

  it("never returns a detached fork, a destroyed VM, another Captain's VM or one of another profile", () => {
    const list = [
      instance({ id: "sbi-fork", profile_id: "sbx-shared", detached: true, forked_from: "sbi-x" }),
      instance({ id: "sbi-dead", profile_id: "sbx-shared", state: "destroyed" }),
      instance({ id: "sbi-other-crew", profile_id: "sbx-shared", mission_id: "m-2" }),
      instance({ id: "sbi-old-profile", profile_id: "sbx-rack" }),
    ];
    assert.equal(findAgentSandboxInstance(list, shared, "m-1", null), null);
  });

  it("filters live VMs by Captain", () => {
    const list = [
      instance({ id: "a", mission_id: "m-1" }),
      instance({ id: "b", mission_id: "m-2" }),
      instance({ id: "c", mission_id: "m-1", state: "destroyed" }),
      instance({ id: "d", mission_id: "m-1", state: "failed" }),
    ];
    assert.deepEqual(
      liveSandboxInstances(list, "m-1").map((i) => i.id),
      ["a", "d"],
    );
    assert.deepEqual(
      liveSandboxInstances(list).map((i) => i.id),
      ["a", "b", "d"],
    );
  });
});

describe("describeRoomSandbox", () => {
  const mission = { id: "m-1", sandbox_profile_id: "sbx-rack" };
  const hostMission = { id: "m-1", sandbox_profile_id: null };

  it("shows nothing when no sandbox is configured", () => {
    const status = describeRoomSandbox({
      mission: hostMission,
      worker: null,
      project: null,
      profiles: [],
      instances: [],
    });
    assert.equal(status.visible, false);
    assert.equal(
      describeRoomSandbox({ mission: null, worker: null, project: null, profiles: PROFILES, instances: [] })
        .visible,
      false,
    );
  });

  it("shows the kind and the VM's state", () => {
    const running = describeRoomSandbox({
      mission,
      worker: null,
      project: null,
      profiles: PROFILES,
      instances: [instance()],
    });
    assert.equal(running.visible, true);
    assert.equal(running.label, "Rackbay · Running");
    assert.equal(running.tone, "ok");

    const paused = describeRoomSandbox({
      mission,
      worker: null,
      project: null,
      profiles: PROFILES,
      instances: [instance({ state: "paused" })],
    });
    assert.equal(paused.label, "Rackbay · Paused");
    assert.equal(paused.tone, "idle");

    const failed = describeRoomSandbox({
      mission,
      worker: null,
      project: null,
      profiles: PROFILES,
      instances: [instance({ state: "failed", last_error: "destroy failed: timeout" })],
    });
    assert.equal(failed.label, "Rackbay · Failed");
    assert.equal(failed.tone, "danger");
    assert.match(failed.title, /destroy failed: timeout/);
  });

  it("never says Ready for a profile nobody has tested", () => {
    const status = describeRoomSandbox({
      mission,
      worker: null,
      project: null,
      profiles: PROFILES,
      instances: [],
    });
    assert.equal(status.label, "Rackbay · Untested");
    assert.equal(status.tone, "warn");
    assert.match(status.title, /saved without a test/);
  });

  it("says a verified profile is ready for the next turn while it has no VM yet", () => {
    const status = describeRoomSandbox({
      mission,
      worker: null,
      project: null,
      profiles: [profile({ last_probe_ok: true, last_probed_at: NOW })],
      instances: [],
    });
    assert.equal(status.label, "Rackbay · Ready (next turn)");
    assert.equal(status.tone, "muted");
    assert.match(status.title, /A VM starts on the next turn/);
  });

  it("follows a crewmate's inherited profile into the Captain's shared VM", () => {
    const status = describeRoomSandbox({
      mission,
      worker: { id: "w-1", sandbox_profile_id: null },
      project: null,
      profiles: PROFILES,
      instances: [instance()],
    });
    assert.equal(status.label, "Rackbay · Running");
  });

  it("does not show a detached fork as the agent's VM", () => {
    const status = describeRoomSandbox({
      mission,
      worker: null,
      project: null,
      profiles: PROFILES,
      instances: [instance({ id: "sbi-fork", detached: true, forked_from: "sbi-1" })],
    });
    assert.equal(status.label, "Rackbay · Untested");
  });

  it("flags a disabled profile as a problem", () => {
    const status = describeRoomSandbox({
      mission: { id: "m-1", sandbox_profile_id: "sbx-off" },
      worker: null,
      project: null,
      profiles: PROFILES,
      instances: [],
    });
    assert.equal(status.label, "Rackbay · Disabled");
    assert.equal(status.tone, "danger");
    assert.match(status.title, /cannot run/);
  });

  it("shows the host opt-out of a crewmate inside a sandboxed crew", () => {
    const status = describeRoomSandbox({
      mission,
      worker: { id: "w-1", sandbox_profile_id: "sbx-local" },
      project: null,
      profiles: PROFILES,
      instances: [instance()],
    });
    assert.equal(status.label, "This machine (always) · 1 VM");
    assert.equal(status.tone, "muted");
  });

  it("stays visible on the host while the Captain still has VMs", () => {
    const status = describeRoomSandbox({
      mission: hostMission,
      worker: null,
      project: null,
      profiles: [],
      instances: [instance(), instance({ id: "sbi-2", detached: true })],
    });
    assert.equal(status.visible, true);
    assert.equal(status.label, "This machine · 2 VMs");
  });

  it("offers a quiet Host pill once profiles exist", () => {
    const status = describeRoomSandbox({
      mission: hostMission,
      worker: null,
      project: null,
      profiles: PROFILES,
      instances: [],
    });
    assert.equal(status.visible, true);
    assert.equal(status.label, "This machine");
    assert.equal(status.tone, "muted");
  });

  it("warns about an assigned profile it cannot find", () => {
    const status = describeRoomSandbox({
      mission: { id: "m-1", sandbox_profile_id: "sbx-gone" },
      worker: null,
      project: null,
      profiles: PROFILES,
      instances: [],
    });
    assert.equal(status.label, "Sandbox · Unknown profile");
    assert.equal(status.tone, "warn");
  });
});

describe("list reconciliation", () => {
  it("keeps the same instance list when a refetch found nothing new", () => {
    const prev = [instance({ id: "a" }), instance({ id: "b" })];
    const next = [instance({ id: "a" }), instance({ id: "b" })];
    assert.equal(reconcileSandboxInstances(prev, next), prev);
  });

  it("keeps unchanged VMs by identity and swaps in the changed one", () => {
    const a = instance({ id: "a" });
    const b = instance({ id: "b" });
    const prev = [a, b];
    const merged = reconcileSandboxInstances(prev, [
      instance({ id: "a" }),
      instance({ id: "b", state: "paused", updated_at: NOW + 5 }),
    ]);
    assert.notEqual(merged, prev);
    assert.equal(merged[0], a);
    assert.equal(merged[1]?.state, "paused");
  });

  it("notices added, removed and reordered VMs", () => {
    const a = instance({ id: "a" });
    const b = instance({ id: "b" });
    assert.equal(reconcileSandboxInstances([a, b], [instance({ id: "a" })]).length, 1);
    assert.equal(reconcileSandboxInstances([a], [a, b]).length, 2);
    const swapped = reconcileSandboxInstances([a, b], [b, a]);
    assert.deepEqual(
      swapped.map((i) => i.id),
      ["b", "a"],
    );
    assert.equal(reconcileSandboxInstances([], []).length, 0);
  });

  it("keeps the same profile list until a profile changes", () => {
    const a = profile({ id: "a" });
    const b = profile({ id: "b" });
    const prev = [a, b];
    assert.equal(reconcileSandboxProfiles(prev, [profile({ id: "a" }), profile({ id: "b" })]), prev);

    const probed = reconcileSandboxProfiles(prev, [
      profile({ id: "a" }),
      profile({ id: "b", last_probe_ok: true, last_probed_at: NOW }),
    ]);
    assert.notEqual(probed, prev);
    assert.equal(probed[0], a);
    assert.equal(probed[1]?.last_probe_ok, true);

    const toggled = reconcileSandboxProfiles(prev, [
      profile({ id: "a", enabled: false }),
      profile({ id: "b" }),
    ]);
    assert.equal(toggled[0]?.enabled, false);
    assert.equal(toggled[1], b);

    const shorter = reconcileSandboxProfiles(prev, [profile({ id: "a" })]);
    assert.equal(shorter.length, 1);
    assert.equal(shorter[0], a);
  });

  it("notices a profile change made within the same second as the last one", () => {
    const prev = [profile({ id: "a", name: "Rack one" })];
    const renamed = reconcileSandboxProfiles(prev, [profile({ id: "a", name: "Rack two" })]);
    assert.notEqual(renamed, prev);
    assert.equal(renamed[0]?.name, "Rack two");
    const recapped = reconcileSandboxProfiles(prev, [
      profile({
        id: "a",
        name: "Rack one",
        capabilities: { ...sandboxCapabilitiesForKind("rackbay"), fork: false },
      }),
    ]);
    assert.equal(recapped[0]?.capabilities.fork, false);
  });

  it("notices a VM change that left its timestamp alone", () => {
    const prev = [instance({ id: "a" })];
    const merged = reconcileSandboxInstances(prev, [instance({ id: "a", detached: true })]);
    assert.notEqual(merged, prev);
    assert.equal(merged[0]?.detached, true);
  });

  it("keeps the list of kinds until the daemon answers differently", () => {
    const kind = {
      kind: "rackbay" as const,
      display_name: "Rackbay",
      capabilities: sandboxCapabilitiesForKind("rackbay"),
      uses_cli: false,
      default_endpoint_url: null,
      default_auth_env_var: "RACKBAY_TOKEN",
      default_workspace_dir: "/workspace",
    };
    const prev = [kind];
    assert.equal(reconcileSandboxKinds(prev, [{ ...kind }]), prev);
    const changed = [{ ...kind, display_name: "Rackbay 2" }];
    assert.equal(reconcileSandboxKinds(prev, changed), changed);
  });
});

describe("why a VM has no controls", () => {
  it("explains a custom driver that has not been tested", () => {
    const note = sandboxControlsNote("custom_cli", NO_SANDBOX_CAPABILITIES);
    assert.match(note ?? "", /Test its profile's connection in Settings → Sandboxes/);
  });

  it("says nothing once the driver reported an ability, or for a built-in kind", () => {
    assert.equal(
      sandboxControlsNote("custom_cli", { ...NO_SANDBOX_CAPABILITIES, expose_port: true }),
      null,
    );
    assert.equal(sandboxControlsNote("rackbay", sandboxCapabilitiesForKind("rackbay")), null);
    assert.equal(sandboxControlsNote("local", NO_SANDBOX_CAPABILITIES), null);
  });
});

describe("what a new crewmate inherits", () => {
  const rack = profile({ id: "sbx-rack", name: "Rack one", kind: "rackbay" });
  const e2b = profile({ id: "sbx-e2b", name: "Cloud", kind: "e2b" });

  it("copies the profile its parent crewmate was given", () => {
    assert.equal(
      spawnInheritLabel(
        { name: "Scout", sandbox_profile_id: "sbx-e2b" },
        { sandbox_profile_id: "sbx-rack" },
        null,
        [rack, e2b],
      ),
      "E2B · Cloud (same as Scout)",
    );
  });

  it("inherits from the Captain under a parent with no profile of its own", () => {
    assert.equal(
      spawnInheritLabel({ name: "Scout", sandbox_profile_id: null }, { sandbox_profile_id: "sbx-rack" }, null, [
        rack,
      ]),
      "Rackbay · Rack one (from its Captain)",
    );
    assert.equal(
      spawnInheritLabel(null, {}, { sandbox_profile_id: "sbx-rack" }, [rack]),
      "Rackbay · Rack one (from its Captain)",
    );
    assert.equal(spawnInheritLabel(null, {}, null, []), "This machine (from its Captain)");
  });

  it("says so when the parent's profile is not in the list", () => {
    assert.equal(
      spawnInheritLabel({ name: "Scout", sandbox_profile_id: "sbx-gone" }, {}, null, [rack]),
      "unknown profile sbx-gone (same as Scout)",
    );
  });
});

describe("labels and formatting", () => {
  it("labels every VM state and gives it a tone", () => {
    assert.deepEqual(
      ALL_STATES.map((s) => [sandboxStateLabel(s), sandboxStateTone(s)]),
      [
        ["Starting", "busy"],
        ["Running", "ok"],
        // why: Resume wakes all three, so a person is shown one word for them
        ["Paused", "idle"],
        ["Paused", "idle"],
        ["Paused", "idle"],
        ["Destroying", "warn"],
        ["Destroyed", "muted"],
        ["Failed", "danger"],
      ],
    );
    assert.equal(sandboxStateLabel("toString"), "toString");
    assert.equal(sandboxStateLabel("warming"), "warming");
  });

  it("labels the two topologies", () => {
    assert.equal(sandboxTopologyLabel("shared_captain"), "Shared Captain VM");
    assert.equal(sandboxTopologyLabel("isolated_per_agent"), "Isolated per agent");
  });

  it("lists capability chips in a fixed order", () => {
    assert.deepEqual(
      sandboxCapabilityChips(sandboxCapabilitiesForKind("boxd")).map((c) => c.label),
      ["Pause", "Fork", "Snapshot", "Restore", "Ports", "Secrets", "Desktop"],
    );
    assert.deepEqual(
      sandboxCapabilityChips(sandboxCapabilitiesForKind("e2b")).map((c) => c.label),
      ["Pause", "Fork", "Snapshot", "Ports"],
    );
    assert.deepEqual(
      sandboxCapabilityChips(sandboxCapabilitiesForKind("fly_sprites")).map((c) => c.label),
      ["Snapshot", "Restore", "Ports"],
    );
    assert.deepEqual(sandboxCapabilityChips(NO_SANDBOX_CAPABILITIES), []);
  });

  it("says where a credential comes from without ever showing it", () => {
    assert.equal(sandboxSecretStatus(profile({ has_secret: true })).label, "Stored");
    assert.equal(sandboxSecretStatus(profile({ has_secret: true })).stored, true);
    assert.equal(
      sandboxSecretStatus(profile({ auth_env_var: "MY_RACK_TOKEN" })).label,
      "env MY_RACK_TOKEN",
    );
    const kinds: readonly SandboxKindInfo[] = [
      {
        kind: "rackbay",
        display_name: "Rackbay",
        capabilities: sandboxCapabilitiesForKind("rackbay"),
        uses_cli: false,
        default_endpoint_url: null,
        default_auth_env_var: "RACKBAY_TOKEN",
        default_workspace_dir: "/workspace",
      },
    ];
    assert.equal(sandboxSecretStatus(profile(), kinds).label, "env RACKBAY_TOKEN");
    assert.equal(sandboxSecretStatus(profile()).label, "No credential");
    assert.equal(sandboxSecretStatus(LOCAL).label, "No credential");
  });

  it("summarizes the last test, and tells a refused key from a provider that cannot be reached", () => {
    const failed = (kind: SandboxKind, detail: string) =>
      sandboxProbeStatus(
        profile({ kind, last_probe_ok: false, last_probed_at: NOW, last_probe_detail: detail }),
      );
    assert.deepEqual(sandboxProbeStatus(profile()), { tone: "muted", label: "Not tested yet" });
    assert.deepEqual(
      sandboxProbeStatus(profile({ last_probe_ok: true, last_probed_at: NOW })),
      { tone: "ok", label: "Reachable" },
    );
    assert.deepEqual(
      failed(
        "boat",
        "boat rejected this API key.\nChecking the boat API key failed: HTTP 401 Unauthorized: invalid api key",
      ),
      { tone: "danger", label: "Key rejected" },
    );
    assert.deepEqual(
      failed(
        "fly_sprites",
        "Fly Sprites denied access for this account or token.\nListing sprites failed: HTTP 403 Forbidden",
      ),
      { tone: "danger", label: "Token rejected" },
    );
    assert.deepEqual(
      failed(
        "boat",
        "boat is temporarily unavailable (HTTP 502). Try again in a moment.\nChecking the boat API key failed: HTTP 502 Bad Gateway",
      ),
      { tone: "warn", label: "Unavailable" },
    );
    assert.deepEqual(
      failed("rackbay", "Could not reach Rackbay.\nChecking Rackbay failed: connection refused"),
      { tone: "danger", label: "Unreachable" },
    );
    assert.deepEqual(
      failed("rackbay", "Rackbay did not respond in time.\nChecking Rackbay failed: timed out"),
      { tone: "danger", label: "Unreachable" },
    );
    assert.deepEqual(failed("rackbay", "The driver printed nothing."), {
      tone: "danger",
      label: "Check failed",
    });
    // why: a daemon from before the two-line message is still read right
    assert.deepEqual(
      failed("boat", 'Checking the boat API key failed: boat answered HTTP 401: {"error":"invalid api key"}'),
      { tone: "danger", label: "Key rejected" },
    );
  });

  it("formats a VM's size", () => {
    assert.equal(formatSandboxResources(instance()), "2 vCPU · 2 GiB RAM · 10 GiB disk");
    assert.equal(
      formatSandboxResources(instance({ vcpu: 1, memory_mib: 512, disk_gib: null })),
      "1 vCPU · 512 MiB RAM",
    );
    assert.equal(
      formatSandboxResources(instance({ vcpu: null, memory_mib: 1536, disk_gib: null })),
      "1.5 GiB RAM",
    );
    assert.equal(
      formatSandboxResources(instance({ vcpu: null, memory_mib: null, disk_gib: null })),
      "",
    );
  });

  it("formats how long ago something happened", () => {
    assert.equal(formatSandboxAge(null, NOW), "");
    assert.equal(formatSandboxAge(0, NOW), "");
    assert.equal(formatSandboxAge(NOW - 5, NOW), "just now");
    assert.equal(formatSandboxAge(NOW + 30, NOW), "just now");
    assert.equal(formatSandboxAge(NOW - 300, NOW), "5m ago");
    assert.equal(formatSandboxAge(NOW - 7200, NOW), "2h ago");
    assert.equal(formatSandboxAge(NOW - 3 * 86_400, NOW), "3d ago");
  });
});

describe("describeSandboxError", () => {
  class ApiError extends Error {
    readonly code: string;
    readonly hint: string;
    readonly status: number;

    constructor(code: string, message: string, hint: string, status: number) {
      super(message);
      this.code = code;
      this.hint = hint;
      this.status = status;
    }
  }

  it("surfaces a 409 with the daemon's message and hint", () => {
    const err = new ApiError(
      "E_CONFLICT",
      "Sandbox profile 'Rack one' is still in use by 2 Captains and 1 VM.",
      "Move them to another profile and destroy its VMs first, then delete it.",
      409,
    );
    assert.deepEqual(describeSandboxError(err, "Failed."), {
      message: "Sandbox profile 'Rack one' is still in use by 2 Captains and 1 VM.",
      hint: "Move them to another profile and destroy its VMs first, then delete it.",
      conflict: true,
      failure: "other",
      definite: true,
    });
  });

  it("leads with the plain sentence of a provider failure and keeps its raw line as the detail", () => {
    const err = new ApiError(
      "E_PROVIDER_UNAVAILABLE",
      "boat rejected this API key.\nChecking the boat API key failed: HTTP 401 Unauthorized: invalid api key",
      "Nothing was saved. Check the key, or create a new one with `boat api-key create helmroom`.",
      422,
    );
    const text = describeSandboxError(err, "Failed.");
    assert.equal(text.message, "boat rejected this API key.");
    assert.equal(
      text.detail,
      "Checking the boat API key failed: HTTP 401 Unauthorized: invalid api key",
    );
    assert.equal(text.failure, "credential");
    assert.equal(text.definite, true);
    assert.match(text.hint, /^Nothing was saved\./);
    assert.doesNotMatch(text.message, /[{}<>]|\b401\b/);
  });

  it("never leads with the raw answer of a daemon that still writes one line", () => {
    const html = new ApiError(
      "E_PROVIDER_UNAVAILABLE",
      "Creating the boat VM failed: boat answered HTTP 502: <html><head><title>502 Bad Gateway</title></head></html>",
      "",
      422,
    );
    const text = describeSandboxError(html, "Failed.");
    assert.doesNotMatch(text.message, /[<>{}]/);
    assert.match(text.detail ?? "", /<title>502 Bad Gateway<\/title>/);
    assert.equal(text.failure, "outage");
  });

  it("knows a call that gave no answer from a refusal", () => {
    // why: only a call that gave no answer may have changed something, so only it makes the lists worth reading again
    const timeout = new ApiError("E_TIMEOUT", "The request timed out.", "", 504);
    const unreachable = new ApiError("E_UNREACHABLE", "Could not reach the daemon.", "", 0);
    const refused = new ApiError("E_INVALID", "Bad port.", "", 400);
    assert.equal(describeSandboxError(timeout, "Failed.").definite, false);
    assert.equal(describeSandboxError(unreachable, "Failed.").definite, false);
    assert.equal(describeSandboxError(refused, "Failed.").definite, true);
    assert.equal(describeSandboxError("boom", "Failed.").definite, false);
  });

  it("shows message and hint when the provider could not be reached", () => {
    const err = new ApiError(
      "E_PROVIDER_UNAVAILABLE",
      "Rackbay did not answer.",
      "Check that the rack is up.",
      422,
    );
    const text = describeSandboxError(err, "Failed.");
    assert.equal(text.message, "Rackbay did not answer.");
    assert.equal(text.hint, "Check that the rack is up.");
    assert.equal(text.conflict, false);
  });

  it("explains a daemon that predates sandboxes", () => {
    for (const status of [404, 405]) {
      const err = new ApiError(
        "E_INTERNAL",
        `Request failed with HTTP ${status}`,
        "Check daemon connectivity in Settings.",
        status,
      );
      assert.match(describeSandboxError(err, "Failed.").message, /without MicroVM sandboxes/);
    }
  });

  it("keeps a real not-found answer as it came", () => {
    const err = new ApiError("E_NOT_FOUND", "No such sandbox.", "List them first.", 404);
    assert.equal(describeSandboxError(err, "Failed.").message, "No such sandbox.");
  });

  it("drops the client's stock hint and falls back for anything that is not an error", () => {
    const err = new ApiError("E_INVALID", "Bad port.", "Check daemon connectivity in Settings.", 400);
    assert.deepEqual(describeSandboxError(err, "Failed."), {
      message: "Bad port.",
      hint: "",
      conflict: false,
      failure: "other",
      definite: true,
    });
    for (const thrown of ["boom", null]) {
      const text = describeSandboxError(thrown, "Failed.");
      assert.equal(text.message, "Failed.");
      assert.equal(text.hint, "");
      assert.equal(text.conflict, false);
    }
    assert.equal(describeSandboxError(new Error("plain"), "Failed.").message, "plain");
  });
});

describe("profile usage and driver settings", () => {
  it("counts what points at a profile", () => {
    const usage = countSandboxProfileUsage(
      "sbx-rack",
      [{ sandbox_profile_id: "sbx-rack" }, { sandbox_profile_id: null }, {}],
      [{ sandbox_profile_id: "sbx-rack" }, { sandbox_profile_id: "sbx-rack" }, {}],
      [{ sandbox_profile_id: "sbx-e2b" }, { sandbox_profile_id: "sbx-rack" }],
      [
        { profile_id: "sbx-rack", state: "running" },
        { profile_id: "sbx-rack", state: "destroyed" },
        { profile_id: "sbx-e2b", state: "running" },
      ],
    );
    assert.deepEqual(usage, { projects: 1, captains: 2, crewmates: 1, vms: 1, total: 5 });
    assert.equal(formatSandboxProfileUsage(usage), "1 project · 2 Captains · 1 crewmate · 1 VM");
  });

  it("says when a profile is not in use", () => {
    const usage = countSandboxProfileUsage("sbx-rack", [], [], [], []);
    assert.equal(usage.total, 0);
    assert.equal(formatSandboxProfileUsage(usage), "Not in use");
  });

  it("lists the driver settings each kind reads", () => {
    assert.deepEqual(sandboxExtraConfigKeys("local"), []);
    assert.deepEqual(sandboxExtraConfigKeys("rackbay"), [
      "workspace_dir",
      "state_dir",
      "upload_cli",
      "guest_home_dir",
      "sync_cli_logins",
      "sync_cli_providers",
      "cpu",
    ]);
    assert.equal(sandboxExtraConfigKeys("e2b").includes("envd_url"), true);
    assert.equal(sandboxExtraConfigKeys("daytona").includes("toolbox_url"), true);
    assert.equal(sandboxExtraConfigKeys("fly_sprites").includes("api_version"), true);
    assert.deepEqual(sandboxExtraConfigKeys("warp_drive"), [
      "workspace_dir",
      "state_dir",
      "upload_cli",
      "guest_home_dir",
      "sync_cli_logins",
      "sync_cli_providers",
    ]);
  });
});

describe("who uses a profile, and durations", () => {
  it("names what points at a profile and counts what is left out", () => {
    const users = listSandboxProfileUsers(
      "sbx-rack",
      [{ name: "Acme", sandbox_profile_id: "sbx-rack" }],
      [
        { captain_name: "Nova", sandbox_profile_id: "sbx-rack" },
        { captain_name: "Orion", sandbox_profile_id: null },
      ],
      [{ name: "Scout", sandbox_profile_id: "sbx-rack" }],
      [
        { profile_id: "sbx-rack", state: "running", provider_vm_name: "hr-nova", provider_vm_id: "vm-1" },
        { profile_id: "sbx-rack", state: "paused", provider_vm_name: "", provider_vm_id: "vm-2" },
        { profile_id: "sbx-rack", state: "destroyed", provider_vm_name: "gone", provider_vm_id: "vm-3" },
      ],
      4,
    );
    assert.deepEqual(users.names, ["Project Acme", "Captain Nova", "Crewmate Scout", "VM hr-nova"]);
    assert.equal(users.more, 1);
  });

  it("returns nothing for a profile nobody uses", () => {
    assert.deepEqual(listSandboxProfileUsers("sbx-rack", [], [], [], []), { names: [], more: 0 });
  });

  it("writes a duration in at most two units", () => {
    assert.equal(formatSandboxDuration(45), "45 s");
    assert.equal(formatSandboxDuration(900), "15 min");
    assert.equal(formatSandboxDuration(3600), "1 h");
    assert.equal(formatSandboxDuration(5430), "1 h 30 min");
    assert.equal(formatSandboxDuration(108_000), "1 d 6 h");
    assert.equal(formatSandboxDuration(0), "");
    assert.equal(formatSandboxDuration(null), "");
    assert.equal(formatSandboxDuration(1.5), "");
  });
});
