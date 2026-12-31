import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type {
  SandboxDetectResponse,
  SandboxInstance,
  SandboxKind,
  SandboxProfile,
  SandboxProviderDetection,
} from "../src/api/types";
import {
  SANDBOX_CALLBACK_INPUT_ID,
  SANDBOX_KINDS,
  SANDBOX_PROVIDER_TITLES,
  SANDBOX_SOLO_MODE_TEXT,
  applySandboxRunNote,
  describeRoomSandbox,
  describeSandboxRun,
  isRestingSandboxState,
  isSoloSandboxProfile,
  maskSandboxUrl,
  sandboxCapabilitiesForKind,
  sandboxFailureKind,
  sandboxMoveTargets,
  movePoolProfile,
  sandboxProfileLabel,
  sandboxProfileNamedAfterProvider,
  sandboxProfileReadiness,
  sandboxProfileReadinessNote,
  sandboxProfileReadinessText,
  sandboxProfileUsers,
  sandboxProviderTitle,
  splitSandboxProviderMessage,
  upsertSandboxExposedPort,
} from "../src/utils/sandboxes";

const NOW = 1_800_000_000;

function profile(overrides: Partial<SandboxProfile> = {}): SandboxProfile {
  const kind = overrides.kind ?? "boat";
  return {
    id: "sbx-boat",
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

function instance(overrides: Partial<SandboxInstance> = {}): SandboxInstance {
  return {
    id: "sbi-1",
    workspace_id: "default",
    profile_id: "sbx-boat",
    mission_id: "m-1",
    worker_id: null,
    provider_kind: "boat",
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

function detection(
  kind: SandboxKind,
  overrides: Partial<SandboxProviderDetection> = {},
): SandboxProviderDetection {
  return {
    kind,
    auth_env_var: `${kind.toUpperCase()}_API_KEY`,
    auth_env_present: false,
    cli_binary: null,
    cli_installed: false,
    discovered_clis: [],
    ready_hint: "",
    ...overrides,
  };
}

const NO_KEY_ON_HOST: SandboxDetectResponse = { providers: [detection("boat")] };
const KEY_ON_HOST: SandboxDetectResponse = {
  providers: [detection("boat", { auth_env_present: true })],
};

const REJECTED =
  "boat rejected this API key.\nChecking the boat API key failed: HTTP 401 Unauthorized: invalid api key";
const OUTAGE =
  "boat is temporarily unavailable (HTTP 502). Try again in a moment.\nCreating the boat VM failed: HTTP 502 Bad Gateway";

describe("the one name of a provider", () => {
  it("is the name on its card, for every kind", () => {
    assert.deepEqual(
      SANDBOX_KINDS.map((kind) => sandboxProviderTitle(kind)),
      SANDBOX_KINDS.map((kind) => SANDBOX_PROVIDER_TITLES[kind]),
    );
    assert.equal(sandboxProviderTitle("boat"), "boat.dev");
    assert.equal(sandboxProviderTitle("boxd"), "boxd.sh");
    assert.equal(sandboxProviderTitle("local"), "This machine");
    assert.equal(sandboxProviderTitle("some_new_kind"), "some_new_kind");
  });

  it("is said once: a profile still called after its provider is not given the name a second time", () => {
    assert.equal(sandboxProfileLabel({ name: "boat.dev", kind: "boat" }), "boat.dev");
    assert.equal(sandboxProfileLabel({ name: "boat.dev 2", kind: "boat" }), "boat.dev 2");
    assert.equal(sandboxProfileLabel({ name: "Staging", kind: "boat" }), "boat.dev · Staging");
    assert.equal(sandboxProfileLabel({ name: "boat", kind: "boat" }), "boat.dev · boat");
    // why: profiles made before the names changed still carry the earlier automatic one
    assert.equal(sandboxProfileNamedAfterProvider({ name: "Local host", kind: "local" }), true);
    assert.equal(sandboxProfileNamedAfterProvider({ name: "Custom CLI 2", kind: "custom_cli" }), true);
  });
});

describe("what the daemon says about a provider", () => {
  it("splits the sentence for a person from the technical line under it", () => {
    assert.deepEqual(splitSandboxProviderMessage(REJECTED), {
      lead: "boat rejected this API key.",
      detail: "Checking the boat API key failed: HTTP 401 Unauthorized: invalid api key",
    });
    assert.deepEqual(splitSandboxProviderMessage("boat is reachable."), {
      lead: "boat is reachable.",
      detail: "",
    });
    assert.deepEqual(splitSandboxProviderMessage(null), { lead: "", detail: "" });
  });

  it("cuts a raw answer off the lead of a one-line message, and keeps all of it as the detail", () => {
    const json = 'Checking the boat API key failed: boat answered HTTP 401: {"error":"invalid api key"}';
    const html =
      "Creating the boat VM failed: boat answered HTTP 502: <html><head><title>502 Bad Gateway</title></head></html>";
    for (const raw of [json, html]) {
      const { lead, detail } = splitSandboxProviderMessage(raw);
      assert.doesNotMatch(lead, /[{}<>]/, raw);
      assert.equal(detail, raw);
    }
    assert.equal(
      splitSandboxProviderMessage(json).lead,
      "Checking the boat API key failed: boat answered HTTP 401.",
    );
  });

  it("tells a refused credential from an outage, an unreachable provider and a slow one", () => {
    assert.equal(sandboxFailureKind(REJECTED), "credential");
    assert.equal(
      sandboxFailureKind("boat denied access for this account or key.\nListing VMs failed: HTTP 403 Forbidden"),
      "credential",
    );
    for (const code of [500, 502, 503, 504]) {
      assert.equal(
        sandboxFailureKind(
          `boat is temporarily unavailable (HTTP ${code}). Try again in a moment.\nCreating the boat VM failed: HTTP ${code}`,
        ),
        "outage",
        String(code),
      );
    }
    assert.equal(
      sandboxFailureKind("Could not reach boat.\nChecking the boat API key failed: connection refused"),
      "unreachable",
    );
    assert.equal(
      sandboxFailureKind("boat did not respond in time.\nChecking the boat API key failed: timed out"),
      "timed_out",
    );
    assert.equal(sandboxFailureKind("The driver printed nothing."), "other");
    assert.equal(sandboxFailureKind(""), "other");
    // why: a lead with no technical line is still enough to know a credential was refused
    assert.equal(sandboxFailureKind("E2B rejected this API key."), "credential");
  });
});

describe("how far a profile is from starting a VM", () => {
  it("is only ready once a test has passed", () => {
    assert.equal(sandboxProfileReadiness(profile({ has_secret: true })), "untested");
    assert.equal(
      sandboxProfileReadiness(profile({ has_secret: true, last_probe_ok: true, last_probed_at: NOW })),
      "ready",
    );
  });

  it("needs a key when none is stored and the daemon was seen to have none", () => {
    assert.equal(sandboxProfileReadiness(profile(), NO_KEY_ON_HOST), "needs_key");
    assert.equal(sandboxProfileReadiness(profile(), KEY_ON_HOST), "untested");
    // why: a host that was never looked at is not known to lack the key
    assert.equal(sandboxProfileReadiness(profile(), null), "untested");
    assert.equal(sandboxProfileReadiness(profile({ has_secret: true }), NO_KEY_ON_HOST), "untested");
    // why: the host reports only the usual variable, so one of the person's own choosing is taken on trust
    assert.equal(
      sandboxProfileReadiness(profile({ auth_env_var: "MY_BOAT_KEY" }), NO_KEY_ON_HOST),
      "untested",
    );
    assert.equal(sandboxProfileReadiness(profile({ kind: "boxd" }), { providers: [detection("boxd")] }), "untested");
  });

  it("reads the last failed test for why it failed", () => {
    const failed = (detail: string) =>
      sandboxProfileReadiness(
        profile({ last_probe_ok: false, last_probed_at: NOW, last_probe_detail: detail }),
        KEY_ON_HOST,
      );
    assert.equal(failed(REJECTED), "key_rejected");
    assert.equal(failed(OUTAGE), "unavailable");
    assert.equal(failed("Could not reach boat.\nChecking failed: connection refused"), "unreachable");
    assert.equal(failed("boat did not respond in time.\nChecking failed: timed out"), "unreachable");
    assert.equal(failed("Something else."), "check_failed");
  });

  it("puts each state in the few words a pill has room for, and never just Ready", () => {
    const text = (readiness: Parameters<typeof sandboxProfileReadinessText>[0], kind = "boat") =>
      sandboxProfileReadinessText(readiness, kind);
    assert.deepEqual(text("ready"), { label: "Ready (next turn)", tone: "muted" });
    assert.deepEqual(text("untested"), { label: "Untested", tone: "warn" });
    assert.deepEqual(text("needs_key"), { label: "Needs key", tone: "danger" });
    assert.deepEqual(text("needs_key", "fly_sprites"), { label: "Needs token", tone: "danger" });
    assert.deepEqual(text("key_rejected"), { label: "Key rejected", tone: "danger" });
    assert.deepEqual(text("key_rejected", "rackbay"), { label: "Token rejected", tone: "danger" });
    assert.deepEqual(text("unavailable"), { label: "Unavailable", tone: "warn" });
    assert.deepEqual(text("unreachable"), { label: "Unreachable", tone: "warn" });
    assert.deepEqual(text("check_failed"), { label: "Check failed", tone: "warn" });
  });

  it("says each state in a sentence that names the provider as its card does", () => {
    const note = sandboxProfileReadinessNote("key_rejected", profile());
    assert.match(note, /^boat\.dev rejected the API key/);
    assert.match(sandboxProfileReadinessNote("needs_key", profile()), /No API key is stored/);
    assert.match(sandboxProfileReadinessNote("ready", profile()), /A VM starts on the next turn\.$/);
  });
});

describe("the room's sandbox pill", () => {
  const mission = { id: "m-1", sandbox_profile_id: "sbx-boat" };
  const room = (profiles: readonly SandboxProfile[], extra: Partial<Parameters<typeof describeRoomSandbox>[0]> = {}) =>
    describeRoomSandbox({ mission, worker: null, project: null, profiles, instances: [], ...extra });

  it("leads with the provider's one name", () => {
    assert.equal(room([profile()]).label, "boat.dev · Untested");
    assert.equal(room([profile({ name: "Staging" })]).label, "boat.dev · Untested");
    assert.equal(room([profile()]).provider, "boat.dev");
    assert.equal(room([profile()]).profileId, "sbx-boat");
  });

  it("says Needs key, not Ready, for a profile that cannot start a VM", () => {
    const status = room([profile()], { detect: NO_KEY_ON_HOST });
    assert.equal(status.label, "boat.dev · Needs key");
    assert.equal(status.tone, "danger");
    assert.match(status.title, /No API key is stored/);
  });

  it("says Key rejected after a test the provider refused", () => {
    const status = room([
      profile({ has_secret: true, last_probe_ok: false, last_probed_at: NOW, last_probe_detail: REJECTED }),
    ]);
    assert.equal(status.label, "boat.dev · Key rejected");
    assert.equal(status.tone, "danger");
  });

  it("uses one word for a VM that rests, whatever its provider calls that", () => {
    for (const state of ["paused", "hibernated", "stopped"] as const) {
      const status = room([profile()], { instances: [instance({ state })] });
      assert.equal(status.label, "boat.dev · Paused", state);
      assert.equal(isRestingSandboxState(state), true, state);
    }
    assert.equal(isRestingSandboxState("running"), false);
    assert.equal(isRestingSandboxState("starting"), false);
  });

  it("knows a MicroVM whose agents work alone, and never calls a host room solo", () => {
    assert.equal(room([profile()]).solo, true);
    assert.equal(room([profile({ callback_url: "https://helm.example" })]).solo, false);
    assert.equal(room([profile({ kind: "local", name: "This machine" })]).solo, undefined);
    assert.equal(isSoloSandboxProfile(profile()), true);
    assert.equal(isSoloSandboxProfile(profile({ callback_url: "  " })), true);
    assert.equal(isSoloSandboxProfile(profile({ kind: "local" })), false);
    assert.equal(isSoloSandboxProfile(null), false);
    assert.match(SANDBOX_SOLO_MODE_TEXT, /cannot spawn crewmates/);
    assert.equal(SANDBOX_CALLBACK_INPUT_ID, "sbx-callback");
  });
});

describe("a turn's own word on its VM", () => {
  it("reads each stage the daemon reports", () => {
    assert.deepEqual(describeSandboxRun({ stage: "starting_vm", provider: "boat" }, "boat.dev"), {
      label: "Starting",
      tone: "busy",
      note: "Starting a VM in boat.dev…",
      failed: false,
    });
    assert.equal(describeSandboxRun({ stage: "copying", provider: "boat" }, "boat.dev")?.label, "Starting");
    assert.deepEqual(describeSandboxRun({ stage: "running", provider: "boat" }, "boat.dev"), {
      label: "Running",
      tone: "ok",
      note: "This turn is running in a boat.dev VM.",
      failed: false,
    });
    assert.equal(describeSandboxRun(null, "boat.dev"), null);
    assert.equal(describeSandboxRun(undefined, "boat.dev"), null);
    // why: a daemon newer than this console may name a stage it does not know; the lists then keep the last word
    assert.equal(describeSandboxRun({ stage: "snapshotting", provider: "boat" }, "boat.dev"), null);
  });

  it("says a VM that could not start failed, why, and that nothing ran on this machine", () => {
    const failed = describeSandboxRun(
      { stage: "failed", provider: "boat", detail: "boat: temporarily unavailable, HTTP 502" },
      "boat.dev",
    );
    assert.equal(failed?.label, "VM start failed");
    assert.equal(failed?.tone, "danger");
    assert.equal(failed?.failed, true);
    assert.equal(
      failed?.note,
      "The last turn could not start a VM (temporarily unavailable, HTTP 502). Nothing ran on this machine instead. Send the message again to retry.",
    );
    assert.doesNotMatch(failed?.note ?? "", /<|exit code/);
    assert.match(
      describeSandboxRun({ stage: "failed", provider: "boat" }, "boat.dev")?.note ?? "",
      /^The last turn could not start a VM\. /,
    );
  });

  it("wins over what the lists last said, so the pill moves while the turn does", () => {
    const mission = { id: "m-1", sandbox_profile_id: "sbx-boat" };
    const verified = profile({ has_secret: true, last_probe_ok: true, last_probed_at: NOW });
    const resting = describeRoomSandbox({
      mission,
      worker: null,
      project: null,
      profiles: [verified],
      instances: [],
    });
    assert.equal(resting.label, "boat.dev · Ready (next turn)");

    const starting = applySandboxRunNote(resting, { stage: "starting_vm", provider: "boat" });
    assert.equal(starting.label, "boat.dev · Starting");
    assert.equal(starting.tone, "busy");

    const running = applySandboxRunNote(resting, { stage: "running", provider: "boat" });
    assert.equal(running.label, "boat.dev · Running");
    assert.equal(running.tone, "ok");

    // why: after a VM that could not start, the pill must not say Ready beside "Last turn failed"
    const failed = applySandboxRunNote(resting, {
      stage: "failed",
      provider: "boat",
      detail: "boat: temporarily unavailable, HTTP 502",
    });
    assert.equal(failed.label, "boat.dev · VM start failed");
    assert.equal(failed.tone, "danger");
    assert.doesNotMatch(failed.label, /Ready/);

    assert.equal(applySandboxRunNote(resting, null), resting);
    assert.equal(applySandboxRunNote(resting, undefined), resting);
  });

  it("leaves a room on this machine alone", () => {
    const host = describeRoomSandbox({
      mission: { id: "m-1", sandbox_profile_id: null },
      worker: null,
      project: null,
      profiles: [profile()],
      instances: [],
    });
    assert.equal(host.label, "This machine");
    assert.equal(applySandboxRunNote(host, { stage: "running", provider: "boat" }), host);
  });
});

describe("what points at a profile", () => {
  const projects = [
    { id: "p-1", name: "Atlas API", sandbox_profile_id: "sbx-boat" },
    { id: "p-2", name: "Other", sandbox_profile_id: null },
  ];
  const missions = [
    { id: "m-1", captain_name: "Nova", sandbox_profile_id: "sbx-boat" },
    { id: "m-2", captain_name: "Vega", sandbox_profile_id: "sbx-else" },
  ];
  const workers = [{ id: "w-1", name: "Scout", sandbox_profile_id: "sbx-boat" }];
  const instances = [
    instance({ id: "sbi-1", provider_vm_name: "try-new-schema" }),
    instance({ id: "sbi-2", state: "destroyed" }),
    instance({ id: "sbi-3", profile_id: "sbx-else" }),
  ];

  it("lists each user by name, and nothing that does not use it", () => {
    assert.deepEqual(sandboxProfileUsers("sbx-boat", projects, missions, workers, instances), [
      { type: "project", id: "p-1", label: "Project Atlas API" },
      { type: "captain", id: "m-1", label: "Captain Nova" },
      { type: "crewmate", id: "w-1", label: "Crewmate Scout" },
      { type: "vm", id: "sbi-1", label: "VM try-new-schema" },
    ]);
    assert.deepEqual(sandboxProfileUsers("sbx-free", projects, missions, workers, instances), []);
  });

  it("never counts what is not there", () => {
    const only = sandboxProfileUsers("sbx-boat", projects, [], [], []);
    assert.deepEqual(only.map((user) => user.label), ["Project Atlas API"]);
    assert.doesNotMatch(only.map((user) => user.label).join(" "), /\b0\b|\(s\)/);
  });

  it("offers every other enabled profile as the place to move them", () => {
    const all = [
      profile(),
      profile({ id: "sbx-e2b", kind: "e2b", name: "E2B" }),
      profile({ id: "sbx-off", name: "Old", enabled: false }),
      profile({ id: "sbx-local", kind: "local", name: "This machine" }),
    ];
    assert.deepEqual(
      sandboxMoveTargets(all, "sbx-boat").map((target) => target.id),
      ["sbx-e2b", "sbx-local"],
    );
  });
});

describe("addresses a VM hands out", () => {
  it("draws the token of a private link as dots and leaves the address itself alone", () => {
    const url = "https://3000-vm1.boat.dev/?token=bt_live_4f9c2e8a71d04b6fa3&view=app";
    assert.deepEqual(maskSandboxUrl(url), {
      display: "https://3000-vm1.boat.dev/?token=••••&view=app",
      masked: true,
    });
    assert.doesNotMatch(maskSandboxUrl(url).display, /bt_live/);
  });

  it("hides any value that is named like a secret or is long enough to be one", () => {
    for (const name of ["token", "access_token", "key", "sig", "auth", "session", "jwt", "X-Secret"]) {
      assert.equal(maskSandboxUrl(`https://vm.example/?${name}=abc`).masked, true, name);
    }
    assert.equal(
      maskSandboxUrl("https://vm.example/?t=0123456789abcdef0123").display,
      "https://vm.example/?t=••••",
    );
    assert.deepEqual(maskSandboxUrl("https://vm.example/?page=2&flag"), {
      display: "https://vm.example/?page=2&flag",
      masked: false,
    });
    assert.deepEqual(maskSandboxUrl("https://vm.example/path"), {
      display: "https://vm.example/path",
      masked: false,
    });
    assert.equal(
      maskSandboxUrl("https://vm.example/?token=abc#frag").display,
      "https://vm.example/?token=••••#frag",
    );
  });

  it("hides a token after the # and a password before the host as well", () => {
    assert.deepEqual(maskSandboxUrl("https://vm.example/app#access_token=abc&view=logs"), {
      display: "https://vm.example/app#access_token=••••&view=logs",
      masked: true,
    });
    assert.deepEqual(maskSandboxUrl("https://vm.example/docs#install"), {
      display: "https://vm.example/docs#install",
      masked: false,
    });
    const withPassword = maskSandboxUrl("https://preview:s3cretPass@vm.example:8443/app?page=2");
    assert.deepEqual(withPassword, {
      display: "https://preview:••••@vm.example:8443/app?page=2",
      masked: true,
    });
    // why: a port is not a password, and an `@` in the path is not a sign-in
    assert.equal(maskSandboxUrl("https://vm.example:8443/app").masked, false);
    assert.equal(maskSandboxUrl("https://vm.example/users/@me").masked, false);
    assert.equal(maskSandboxUrl("https://vm.example/?q=a@b#x").masked, false);
  });

  it("keeps one row per port, lowest first, with the newest answer", () => {
    const port = (number: number, url: string, isPublic = false) => ({
      instance_id: "sbi-1",
      port: number,
      url,
      public: isPublic,
    });
    let ports = upsertSandboxExposedPort([], port(8080, "https://8080.vm/?token=a"));
    ports = upsertSandboxExposedPort(ports, port(3000, "https://3000.vm/?token=b"));
    ports = upsertSandboxExposedPort(ports, port(8080, "https://8080.vm/", true));
    assert.deepEqual(
      ports.map((entry) => [entry.port, entry.url, entry.public]),
      [
        [3000, "https://3000.vm/?token=b", false],
        [8080, "https://8080.vm/", true],
      ],
    );
  });
});


it("shows role scope, counts secondary profiles and keeps a pool ordered on move", () => {
  const profiles = [profile(), profile({ id: "sbx-box", name: "boxd.sh", kind: "boxd" })];
  const policy = {
    mode: "on",
    profile_ids: ["sbx-boat", "sbx-box"],
    scope: "crew_only",
    max_parallel: 4,
    routing: "failover_order",
    fallback: "queue",
  } as const;
  const mission = {
    id: "m-a",
    captain_name: "Atlas",
    sandbox_profile_id: "sbx-boat",
    sandbox_policy: policy,
  };
  const args = { mission, worker: null, project: null, profiles, instances: [] };
  assert.equal(describeRoomSandbox(args).label, "Crew: boat.dev + boxd.sh");
  assert.equal(sandboxProfileUsers("sbx-box", [], [mission], [], []).length, 1);
  assert.deepEqual(movePoolProfile(policy, "sbx-boat", profiles[1]!), {
    ...policy,
    profile_ids: ["sbx-box"],
  });
  assert.deepEqual(movePoolProfile(policy, "sbx-box", null), { ...policy, profile_ids: ["sbx-boat"] });
  assert.equal(
    describeRoomSandbox({
      ...args,
      mission: { ...mission, sandbox_policy: { ...policy, mode: "off" } },
      project: { sandbox_profile_id: "sbx-box" },
    }).placement,
    "host",
  );
});
