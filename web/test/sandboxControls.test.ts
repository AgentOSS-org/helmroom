import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { ComponentProps } from "react";
import type {
  Project,
  ProviderAccount,
  ProviderPlan,
  SandboxDetectResponse,
  SandboxExposedPortResponse,
  SandboxInstance,
  SandboxKind,
  SandboxKindInfo,
  SandboxProfile,
  UpdateSandboxProfileRequest,
} from "../src/api/types";
import {
  FakeElement,
  FakeEvent,
  FakeSelectElement,
  FakeTextControl,
  installFakeDom,
  userInput,
  userSelect,
} from "./helpers/fakeDom";
import { makeMission, makeWorker } from "./helpers/fixtures";

// why: React looks at the document once, as it loads, so the test document has to be in place first
const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { CaptainApiError } = await import("../src/api/client");
const { SandboxControlsModal } = await import("../src/components/SandboxControlsModal");
const { EditCaptainModal, NewCaptainModal } = await import("../src/components/Modals");
const { SANDBOX_KINDS, sandboxCapabilitiesForKind } = await import("../src/utils/sandboxes");
import type { SandboxSettingsRequest } from "../src/utils/sandboxes";

type ControlsProps = ComponentProps<typeof SandboxControlsModal>;

const NOW = 1_800_000_000;
/** The access token of a private port link. It must never be drawn anywhere on the page. */
const TOKEN = "pv_not_a_real_token";
const PREVIEW = "https://bx-1f3a9c1.boat.dev/";

const KINDS: readonly SandboxKindInfo[] = SANDBOX_KINDS.map((kind) => ({
  kind,
  display_name: kind,
  capabilities: sandboxCapabilitiesForKind(kind),
  uses_cli: kind === "boxd" || kind === "custom_cli",
  default_endpoint_url: null,
  default_auth_env_var: kind === "boat" ? "BOAT_API_KEY" : "",
  default_workspace_dir: "/workspace",
}));

/** A host that was looked at and has no boat key in its environment. */
const BARE_HOST: SandboxDetectResponse = {
  providers: [
    {
      kind: "boat",
      auth_env_var: "BOAT_API_KEY",
      auth_env_present: false,
      cli_binary: "boat",
      cli_installed: false,
      discovered_clis: [],
      ready_hint: "",
    },
  ],
};

function makeProfile(over: Partial<SandboxProfile> = {}): SandboxProfile {
  const kind: SandboxKind = over.kind ?? "boat";
  return {
    id: "sbx-1",
    workspace_id: "default",
    name: "boat.dev",
    kind,
    has_secret: true,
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
    callback_url: "https://helmroom.example.test",
    extra_config_json: "",
    enabled: true,
    is_default: false,
    capabilities: sandboxCapabilitiesForKind(kind),
    last_probe_ok: true,
    last_probe_detail: "boat is reachable and accepted the API key.",
    last_probed_at: NOW,
    created_at: NOW,
    updated_at: NOW,
    ...over,
  };
}

function makeInstance(over: Partial<SandboxInstance> = {}): SandboxInstance {
  return {
    id: "sbi-1",
    workspace_id: "default",
    profile_id: "sbx-1",
    mission_id: "m1",
    worker_id: null,
    provider_kind: "boat",
    provider_vm_id: "bx-1f3a9c1",
    provider_vm_name: "hr-cap-876c15",
    state: "running",
    preview_url: PREVIEW,
    vcpu: 4,
    memory_mib: 8192,
    disk_gib: null,
    last_error: null,
    last_active_at: NOW,
    forked_from: null,
    detached: false,
    created_at: NOW,
    updated_at: NOW,
    ...over,
  };
}

function makeProject(id: string, name: string, over: Partial<Project> = {}): Project {
  return {
    id,
    workspace_id: "default",
    name,
    slug: name.toLowerCase(),
    description: "",
    workspace_dir: `/srv/${id}`,
    sandbox_profile_id: null,
    created_at: NOW,
    updated_at: NOW,
    ...over,
  };
}

function makeAccount(over: Partial<ProviderAccount> = {}): ProviderAccount {
  return {
    id: "acc-1",
    workspace_id: "default",
    provider: "claude",
    label: "Claude Max",
    auth_method: "oauth",
    workspace_ref: "",
    config_dir: "/home/me/.claude",
    env_var_name: "",
    has_secret: false,
    enabled: true,
    is_default: true,
    five_hour_left_pct: null,
    five_hour_resets_at: "",
    weekly_left_pct: null,
    weekly_resets_at: "",
    credit_balance_micros: null,
    local_tokens_5h: 0,
    local_tokens_7d: 0,
    cache_hit_pct: 0,
    estimated_cost_micros: 0,
    status_note: "",
    last_probed_at: null,
    created_at: NOW,
    updated_at: NOW,
    ...over,
  };
}

/** A Claude account that carries a setup token, which a VM is given. */
const CLAUDE_TOKEN = makeAccount({
  id: "acc-claude",
  env_var_name: "CLAUDE_CODE_OAUTH_TOKEN",
  has_secret: true,
  auth_method: "setup_token",
});
/** A Codex account signed in through a folder on this machine. */
const CODEX_HOST = makeAccount({
  id: "acc-codex",
  provider: "codex",
  label: "Codex",
  config_dir: "/home/me/.codex",
});

/** What a test daemon was asked about VMs, and how it answers. */
interface Daemon {
  /** One line per request, such as `pause sbi-1` or `expose sbi-1 3000`. */
  readonly calls: string[];
  readonly updated: { readonly id: string; readonly body: UpdateSandboxProfileRequest }[];
  /** Thrown by the next request instead of an answer. */
  fail: Error | null;
  /** The link handed back for each port; a port not listed gets a plain public one. */
  readonly portLinks: Map<number, SandboxExposedPortResponse>;
  /** What a fork comes back as. */
  fork: SandboxInstance;
}

function makeDaemon(): Daemon {
  return {
    calls: [],
    updated: [],
    fail: null,
    portLinks: new Map(),
    fork: makeInstance({ id: "sbi-fork", detached: true, forked_from: "sbi-1" }),
  };
}

function clientFor(daemon: Daemon): ControlsProps["client"] {
  const answer = <T>(line: string, value: T): T => {
    daemon.calls.push(line);
    if (daemon.fail) {
      const error = daemon.fail;
      daemon.fail = null;
      throw error;
    }
    return value;
  };
  const fake = {
    async pauseSandboxInstance(id: string): Promise<SandboxInstance> {
      return answer(`pause ${id}`, makeInstance({ id, state: "stopped" }));
    },
    async resumeSandboxInstance(id: string): Promise<SandboxInstance> {
      return answer(`resume ${id}`, makeInstance({ id }));
    },
    async forkSandboxInstance(id: string, name?: string | null): Promise<SandboxInstance> {
      return answer(`fork ${id} ${name ?? ""}`.trim(), {
        ...daemon.fork,
        provider_vm_name: name && name.length > 0 ? name : daemon.fork.provider_vm_name,
      });
    },
    async exposeSandboxPort(id: string, port: number): Promise<SandboxExposedPortResponse> {
      return answer(
        `expose ${id} ${port}`,
        daemon.portLinks.get(port) ?? {
          instance_id: id,
          port,
          url: `https://${port}-bx-1f3a9c1.boat.dev/`,
          public: true,
        },
      );
    },
    async destroySandboxInstance(id: string): Promise<{ readonly destroyed: boolean; readonly id: string }> {
      return answer(`destroy ${id}`, { destroyed: true, id });
    },
    async updateSandboxProfile(id: string, body: UpdateSandboxProfileRequest): Promise<SandboxProfile> {
      daemon.updated.push({ id, body });
      return answer(`update ${id}`, makeProfile({ id, enabled: body.enabled ?? true }));
    },
  };
  return fake as unknown as ControlsProps["client"];
}

// why: a dialog left mounted by a failed test keeps its listeners, and would answer the next test's keys
const mounted: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
});

/** Lets the promises a click started run to the end, with React applying each state change. */
async function settle(): Promise<void> {
  for (let i = 0; i < 4; i += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  }
}

type Drawn = ReturnType<typeof createElement>;

interface Live {
  readonly host: FakeElement;
  readonly redraw: (next: Drawn) => Promise<void>;
  readonly unmount: () => Promise<void>;
}

/** Puts an element on the page. `redraw` draws it again in the same place, as a parent does with new props. */
async function mountLive(element: Drawn): Promise<Live> {
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);
  await act(async () => {
    root.render(element);
  });
  let gone = false;
  const unmount = async () => {
    if (gone) {
      return;
    }
    gone = true;
    await act(async () => {
      root.unmount();
    });
    host.remove();
  };
  mounted.push(unmount);
  await settle();
  return {
    host,
    redraw: async (next) => {
      await act(async () => {
        root.render(next);
      });
      await settle();
    },
    unmount,
  };
}

/**
 * Presses a button the way a person does. A browser sends a form when its submit button is pressed, and the
 * test document has no such built-in behaviour, so that step is done here.
 */
async function press(el: FakeElement | null | undefined): Promise<void> {
  assert.ok(el instanceof FakeElement, "the control to press is on screen");
  assert.equal(el.disabled, false, "the control to press is not disabled");
  await act(async () => {
    el.focus();
    el.click();
    if (el.getAttribute("type") === "submit") {
      el.closest("form")?.dispatchEvent(new FakeEvent("submit"));
    }
  });
  await settle();
}

async function type(box: FakeElement | null | undefined, text: string): Promise<void> {
  assert.ok(box instanceof FakeTextControl, "the box to type in is on screen");
  await act(async () => {
    userInput(box, text, "insertText", text);
  });
}

async function choose(list: FakeElement | null | undefined, value: string): Promise<void> {
  assert.ok(list instanceof FakeSelectElement, "the list to choose from is on screen");
  await act(async () => {
    userSelect(list, value);
  });
}

/** Presses a key on whatever has the keyboard, and hands back the event so a test can see who used it. */
async function pressKey(key: string): Promise<FakeEvent> {
  const target = win.document.activeElement;
  assert.ok(target, "something has the keyboard");
  const ev = new FakeEvent("keydown", { key });
  await act(async () => {
    target.dispatchEvent(ev);
  });
  await settle();
  return ev;
}

/** A few words that name an element, for a failed check to print. */
function nameOf(el: FakeElement | null | undefined): string {
  if (!el) {
    return "nothing";
  }
  const id = el.getAttribute("id");
  if (id) {
    return `#${id}`;
  }
  const action = el.getAttribute("data-action") ?? el.getAttribute("data-sandbox-action");
  return action ? `[${action}]` : `<${el.localName} class="${el.className}">`;
}

/** Checks that the keyboard is on this element. */
function assertFocused(el: FakeElement | null | undefined, message?: string): void {
  assert.ok(el, message ?? "the element that should have the keyboard is on screen");
  assert.equal(nameOf(win.document.activeElement), nameOf(el), message);
  assert.ok(win.document.activeElement === el, message ?? "the keyboard is on that very element");
}

/** Every `title` on the page, as one text: a tooltip is on screen too, once a pointer rests on it. */
function tooltips(host: FakeElement): string {
  return host
    .querySelectorAll("[title]")
    .map((el) => el.getAttribute("title") ?? "")
    .join("\n");
}

interface ControlsRun {
  readonly host: FakeElement;
  readonly daemon: Daemon;
  readonly closed: { count: number };
  readonly settings: (SandboxSettingsRequest | undefined)[];
  readonly accountsOpened: (ProviderPlan | undefined)[];
  readonly savedProfiles: SandboxProfile[];
  readonly refreshes: { count: number };
  readonly assigned: [string, string | null][];
  readonly action: (name: string) => FakeElement | null;
  /** The button of an action on a VM's card. */
  readonly vmAction: (instanceId: string, action: string) => FakeElement | null;
  readonly card: (instanceId: string) => FakeElement | null;
  readonly status: () => { readonly key: string | null; readonly tone: string | null; readonly line: string };
  /** Hands the dialog other props, as the page does when its lists are read again. */
  readonly update: (over: Partial<ControlsProps>) => Promise<void>;
  readonly unmount: () => Promise<void>;
}

async function openControls(over: Partial<ControlsProps> = {}, daemon = makeDaemon()): Promise<ControlsRun> {
  const closed = { count: 0 };
  const refreshes = { count: 0 };
  const settings: (SandboxSettingsRequest | undefined)[] = [];
  const accountsOpened: (ProviderPlan | undefined)[] = [];
  const savedProfiles: SandboxProfile[] = [];
  const assigned: [string, string | null][] = [];
  let props: ControlsProps = {
    mission: makeMission("m1", { captain_name: "Nova", sandbox_profile_id: "sbx-1" }),
    worker: null,
    project: null,
    workers: [],
    profiles: [makeProfile()],
    kinds: KINDS,
    instances: [],
    client: clientFor(daemon),
    onClose: () => {
      closed.count += 1;
    },
    onInstancesChanged: () => {
      refreshes.count += 1;
    },
    onSavePolicy: async (missionId, policy) => {
      const profileId=policy.profile_ids[0]??null;
      assigned.push([missionId, profileId]);
    },
    onAssignWorker: async (workerId, profileId) => {
      assigned.push([workerId, profileId]);
    },
    onOpenSandboxSettings: (request) => {
      settings.push(request);
    },
    onProfileSaved: (profile) => {
      savedProfiles.push(profile);
    },
    onOpenAccounts: (provider) => {
      accountsOpened.push(provider);
    },
    ...over,
  };
  const { host, redraw, unmount } = await mountLive(createElement(SandboxControlsModal, props));
  const card = (instanceId: string) => host.querySelector(`[data-sandbox-instance="${instanceId}"]`);
  return {
    host,
    daemon,
    closed,
    settings,
    accountsOpened,
    savedProfiles,
    refreshes,
    assigned,
    action: (name) => host.querySelector(`[data-action="${name}"]`),
    vmAction: (instanceId, action) =>
      card(instanceId)?.querySelector(`[data-sandbox-action="${action}"]`) ?? null,
    card,
    status: () => {
      const row = host.querySelector("[data-sandbox-status]");
      return {
        key: row?.getAttribute("data-sandbox-status") ?? null,
        tone: row?.getAttribute("data-sandbox-tone") ?? null,
        line: row?.textContent ?? "",
      };
    },
    update: async (next) => {
      props = { ...props, ...next };
      await redraw(createElement(SandboxControlsModal, props));
    },
    unmount,
  };
}

describe("a room's sandbox dialog: what it says about where the agent runs", () => {
  it("says a profile saved without a test is untested, one step from the profile's own dialog", async () => {
    const run = await openControls({
      profiles: [makeProfile({ last_probe_ok: null, last_probe_detail: "", last_probed_at: null })],
    });
    assert.deepEqual(run.status(), { key: "untested", tone: "warn", line: "boat.dev · Untested" });
    const note = run.host.querySelector("[data-sandbox-status-note]")?.textContent ?? "";
    assert.match(note, /saved without a test/);
    await press(run.action("edit-sandbox-profile"));
    assert.deepEqual(run.settings, [{ profileId: "sbx-1" }]);
  });

  it("says a profile needs a key when none is stored and the host was seen to have none", async () => {
    const run = await openControls({
      detect: BARE_HOST,
      profiles: [
        makeProfile({ has_secret: false, last_probe_ok: null, last_probe_detail: "", last_probed_at: null }),
      ],
    });
    assert.deepEqual(run.status(), { key: "needs_key", tone: "danger", line: "boat.dev · Needs key" });
  });

  it("says the key was rejected when the last test was refused, not that the provider is unreachable", async () => {
    const run = await openControls({
      profiles: [
        makeProfile({
          last_probe_ok: false,
          last_probe_detail:
            "boat rejected this API key.\nChecking the boat API key failed: HTTP 401 Unauthorized: invalid api key",
        }),
      ],
    });
    assert.deepEqual(run.status(), { key: "key_rejected", tone: "danger", line: "boat.dev · Key rejected" });
  });

  it("says a tested profile with no VM yet has its key accepted and starts on the next turn", async () => {
    const run = await openControls();
    assert.match(run.host.querySelector(".sb-ready")?.textContent ?? "",/Ready/);
  });

  it("follows a turn while it starts a VM and then runs in it", async () => {
    const run = await openControls({ runNote: { stage: "starting_vm", provider: "boat" } });
    assert.deepEqual(run.status(), { key: "starting", tone: "busy", line: "boat.dev · Starting" });
    await run.update({ runNote: { stage: "copying", provider: "boat" } });
    assert.equal(run.status().line, "boat.dev · Starting");
    await run.update({ runNote: { stage: "running", provider: "boat" } });
    assert.deepEqual(run.status(), { key: "running", tone: "ok", line: "boat.dev · Running" });
  });

  it("says a VM could not start, in the danger tone, and never Ready beside it", async () => {
    const run = await openControls({
      runNote: { stage: "failed", provider: "boat", detail: "boat: temporarily unavailable, HTTP 502" },
    });
    assert.deepEqual(run.status(), {
      key: "vm_start_failed",
      tone: "danger",
      line: "boat.dev · VM start failed",
    });
    const note = run.host.querySelector("[data-sandbox-status-note]")?.textContent ?? "";
    assert.match(note, /could not start a VM \(temporarily unavailable, HTTP 502\)/);
    assert.match(note, /Nothing ran on this machine instead/);
    const summary = run.host.querySelector(".sbx-controls-summary")?.textContent ?? "";
    assert.doesNotMatch(summary, /Ready/);
    assert.doesNotMatch(summary, /Key accepted/);
  });

  it("uses one word, Paused, for a VM the provider calls stopped", async () => {
    const run = await openControls({ instances: [makeInstance({ state: "stopped" })] });
    assert.match(run.card("sbi-1")?.querySelector(".sb-state")?.textContent ?? "", /Paused/);
    assert.equal(run.card("sbi-1")?.querySelector(".sbx-badge")?.textContent, "Paused");
    assert.doesNotMatch(run.host.textContent, /Stopped|Hibernated/);
  });

  it("names the VM's provider as its card does everywhere else", async () => {
    const run = await openControls({ instances: [makeInstance()] });
    assert.equal(run.card("sbi-1")?.querySelector(".sbx-kind-badge")?.textContent, "boat.dev");
  });
});

describe("a room's sandbox dialog: what comes first", () => {
  function sections(host: FakeElement): (string | null)[] {
    return host.querySelectorAll("[data-sandbox-section]").map((el) => el.getAttribute("data-sandbox-section"));
  }

  it("keeps VMs below the policy when a VM arrives", async () => {
    const run = await openControls({ instances: [makeInstance()] });
    assert.deepEqual(sections(run.host), ["assign","vms"]);
  });

  it("leads with the choice of profile while there is no VM to manage", async () => {
    const run = await openControls();
    assert.deepEqual(sections(run.host), ["assign", "vms"]);
    assert.equal(run.host.querySelector(".sbx-empty"),null);
    assert.equal(run.host.querySelector(".sb-count")?.textContent,"0");
  });

  it("puts the keyboard back on the picker after Apply, which has nothing left to apply", async () => {
    const other = makeProfile({ id: "sbx-2", name: "E2B", kind: "e2b" });
    const run = await openControls({ profiles: [makeProfile(), other] });
    await press(run.host.querySelector('[data-profile="sbx-1"]'));
    await press(run.host.querySelector('[data-profile="sbx-2"]'));
    await press(run.action("apply-sandbox-assignment"));
    assert.deepEqual(run.assigned, [["m1", "sbx-2"]]);
    await run.update({ mission: makeMission("m1", { captain_name: "Nova", sandbox_profile_id: "sbx-2" }) });
    assert.equal(run.action("apply-sandbox-assignment")?.disabled, true);
    assertFocused(run.host.querySelector('[data-mode="on"]'));
  });
});

describe("a room's sandbox dialog: a disabled profile", () => {
  const DISABLED = makeProfile({ enabled: false });

  it("says the VM still runs and may cost money, and offers both ways out", async () => {
    const run = await openControls({ profiles: [DISABLED], instances: [makeInstance()] });
    assert.deepEqual(run.status(), { key: "disabled", tone: "danger", line: "boat.dev · Disabled" });
    const banner = run.host.querySelector("[data-sandbox-disabled-profile]");
    assert.match(
      banner?.textContent ?? "",
      /^Profile is disabled — its VM is still running and may incur cost\./,
    );
    assert.match(banner?.textContent ?? "", /never moved to this machine on its own/);
    assert.equal(run.action("enable-sandbox-profile")?.textContent, "Enable profile");
    assert.equal(run.action("pause-sandbox-vm")?.textContent, "Pause VM");
    // why: the VM a disabled profile left behind is still this room's VM
    assert.match(run.card("sbi-1")?.textContent ?? "", /This room/);
  });

  it("enables the profile from the warning and keeps the keyboard in the dialog", async () => {
    const run = await openControls({ profiles: [DISABLED], instances: [makeInstance()] });
    await press(run.action("enable-sandbox-profile"));
    assert.deepEqual(run.daemon.updated, [{ id: "sbx-1", body: { enabled: true } }]);
    assert.equal(run.savedProfiles.length, 1);
    assert.equal(run.savedProfiles[0]?.enabled, true);
    await run.update({ profiles: run.savedProfiles });
    assert.equal(run.host.querySelector("[data-sandbox-disabled-profile]"), null);
    assert.match(run.card("sbi-1")?.querySelector(".sb-state")?.textContent ?? "", /Running/);
    assertFocused(run.action("refresh-sandbox-vms"), "the keyboard moved to a control that is still there");
  });

  it("pauses the VM from the warning, and moves the keyboard to the other way out", async () => {
    const run = await openControls({ profiles: [DISABLED], instances: [makeInstance()] });
    await press(run.action("pause-sandbox-vm"));
    assert.deepEqual(run.daemon.calls, ["pause sbi-1"]);
    assert.equal(run.refreshes.count, 1, "the list of VMs is read again");
    await run.update({ instances: [makeInstance({ state: "stopped" })] });
    assert.equal(run.action("pause-sandbox-vm"), null, "a paused VM is not offered a pause");
    assert.match(
      run.host.querySelector("[data-sandbox-disabled-profile]")?.textContent ?? "",
      /^Profile is disabled — its VM is paused/,
    );
    assertFocused(run.action("enable-sandbox-profile"));
  });

  it("says why a refused Enable failed and leaves the keyboard on the button", async () => {
    const run = await openControls({ profiles: [DISABLED], instances: [makeInstance()] });
    run.daemon.fail = new CaptainApiError("E_INVALID", "The profile could not be enabled.", "", 422);
    await press(run.action("enable-sandbox-profile"));
    assert.match(run.host.querySelector(".sbx-error")?.textContent ?? "", /could not be enabled/);
    assert.equal(run.savedProfiles.length, 0);
    assertFocused(run.action("enable-sandbox-profile"));
  });

  it("offers Enable alone when the disabled profile has no VM", async () => {
    const run = await openControls({ profiles: [DISABLED] });
    assert.match(
      run.host.querySelector("[data-sandbox-disabled-profile]")?.textContent ?? "",
      /is disabled, so this agent cannot run/,
    );
    assert.ok(run.action("enable-sandbox-profile"));
    assert.equal(run.action("pause-sandbox-vm"), null);
  });
});

describe("a room's sandbox dialog: crew access and accounts", () => {
  it("says a profile with no Callback URL is in Solo mode, with the way to set one", async () => {
    const run = await openControls({ profiles: [makeProfile({ callback_url: "" })] });
    const note = run.host.querySelector("[data-sandbox-solo]");
    assert.match(note?.textContent ?? "", /^Crew access: Solo mode — /);
    assert.match(note?.textContent ?? "", /cannot spawn crewmates or message others until a Callback URL is set/);
    await press(run.action("edit-sandbox-callback"));
    assert.deepEqual(run.settings, [{ profileId: "sbx-1", focusInputId: "sbx-callback" }]);
  });

  it("says nothing about Solo mode once a Callback URL is set, or on the host", async () => {
    const withCallback = await openControls();
    assert.equal(withCallback.host.querySelector("[data-sandbox-solo]"), null);
    const onHost = await openControls({
      mission: makeMission("m1", { captain_name: "Nova" }),
      profiles: [makeProfile({ callback_url: "" })],
    });
    assert.equal(onHost.host.querySelector("[data-sandbox-solo]"), null);
  });

  it("flags a Captain whose Claude account is signed in on this machine only, and asks for a setup token", async () => {
    const run = await openControls({ accounts: [makeAccount()] });
    const note = run.host.querySelector("[data-sandbox-accounts]");
    assert.equal(note?.getAttribute("data-sandbox-accounts"), "needs_attention");
    assert.match(note?.textContent ?? "", /Nova cannot sign in to Claude inside a MicroVM/);
    assert.match(note?.textContent ?? "", /Claude\s*signed in on this machine only/);
    assert.match(note?.textContent ?? "", /setup token/);
    assert.equal(note?.querySelector("code")?.textContent, "claude setup-token");
    // why: Helmroom refuses an Anthropic API key, so asking for one would send people down a dead end
    assert.doesNotMatch(note?.textContent ?? "", /API key/i);
    await press(run.action("open-sandbox-accounts"));
    assert.deepEqual(run.accountsOpened, ["claude"]);
  });

  it("judges the provider of the room's own agent, so one usable account does not speak for another", async () => {
    const accounts = [CLAUDE_TOKEN, CODEX_HOST];
    const captain = await openControls({ accounts });
    assert.equal(captain.host.querySelector("[data-sandbox-accounts]"), null, "the Claude Captain is fine");

    const codexCrew = makeWorker("w1", "m1", { name: "Rook", provider: "codex" });
    const crewmate = await openControls({ accounts, worker: codexCrew, workers: [codexCrew] });
    const note = crewmate.host.querySelector("[data-sandbox-accounts]");
    assert.match(note?.textContent ?? "", /Rook cannot sign in to Codex inside a MicroVM/);
    assert.match(note?.textContent ?? "", /Codex\s*signed in on this machine only/);
    // why: the console can only sign Codex in on this machine, so a button to its sign-in would lead in a circle
    assert.match(note?.textContent ?? "", /Run its agents on this machine, or use a VM image where codex is already signed in\./);
    assert.equal(crewmate.action("open-sandbox-accounts"), null);
  });

  it("judges an agent pinned to one account by that account alone", async () => {
    const hostSeat = makeAccount({ id: "acc-host" });
    const tokenSeat = { ...CLAUDE_TOKEN, id: "acc-token" };
    const accounts = [tokenSeat, hostSeat];
    const free = await openControls({ accounts });
    assert.equal(free.host.querySelector("[data-sandbox-accounts]"), null, "the daemon may pick the token seat");

    const pinned = await openControls({
      accounts,
      mission: makeMission("m1", {
        captain_name: "Nova",
        sandbox_profile_id: "sbx-1",
        account_id: "acc-host",
      }),
    });
    const note = pinned.host.querySelector("[data-sandbox-accounts]");
    assert.match(note?.textContent ?? "", /Nova cannot sign in to Claude inside a MicroVM/);
    await press(pinned.action("open-sandbox-accounts"));
    assert.deepEqual(pinned.accountsOpened, ["claude"]);
  });

  it("says so when no account is connected at all", async () => {
    const run = await openControls({ accounts: [] });
    const note = run.host.querySelector("[data-sandbox-accounts]");
    assert.equal(note?.getAttribute("data-sandbox-accounts"), "no_accounts");
    assert.match(note?.textContent ?? "", /No agent accounts connected yet/);
  });

  it("says nothing about accounts for an agent on the host, or while the accounts are not known", async () => {
    const unknown = await openControls();
    assert.equal(unknown.host.querySelector("[data-sandbox-accounts]"), null);
    const onHost = await openControls({
      mission: makeMission("m1", { captain_name: "Nova" }),
      accounts: [makeAccount()],
    });
    assert.equal(onHost.host.querySelector("[data-sandbox-accounts]"), null);
  });
});

describe("a VM's card: its preview address and its ports", () => {
  /** Opens the Expose port panel of a VM, types a port and asks for its address. */
  async function expose(run: ControlsRun, instanceId: string, port: number): Promise<void> {
    await press(run.vmAction(instanceId, "expose_port"));
    await type(run.host.querySelector(`#sbx-port-${instanceId}`), String(port));
    await press(run.host.querySelector('[data-sandbox-panel="expose_port"] [type="submit"]'));
  }

  function privateLink(instanceId: string, port: number, token: string): SandboxExposedPortResponse {
    return {
      instance_id: instanceId,
      port,
      url: `https://${port}-bx-1f3a9c1.boat.dev/?token=${token}`,
      public: false,
    };
  }

  function portRows(run: ControlsRun, instanceId: string): FakeElement[] {
    return run.card(instanceId)?.querySelectorAll("[data-sandbox-port]") ?? [];
  }

  it("lists each exposed port once, keeps the preview address, and never draws a token", async () => {
    const run = await openControls({ instances: [makeInstance({ id: "sbi-ports" })] });
    run.daemon.portLinks.set(3000, privateLink("sbi-ports", 3000, TOKEN));
    await expose(run, "sbi-ports", 8080);
    await expose(run, "sbi-ports", 3000);
    // why: exposing a port again hands back a new link, which takes the place of the old one
    run.daemon.portLinks.set(3000, privateLink("sbi-ports", 3000, `${TOKEN}-second`));
    await expose(run, "sbi-ports", 3000);
    assert.deepEqual(run.daemon.calls, [
      "expose sbi-ports 8080",
      "expose sbi-ports 3000",
      "expose sbi-ports 3000",
    ]);

    const card = run.card("sbi-ports");
    assert.ok(card);
    assert.equal(
      card.querySelector("[data-sandbox-preview] .sbx-address-url")?.textContent,
      PREVIEW,
      "the VM's own address is still there",
    );
    assert.deepEqual(
      portRows(run, "sbi-ports").map((row) => [
        row.getAttribute("data-sandbox-port"),
        row.querySelector(".sbx-port-access")?.textContent,
      ]),
      [
        ["3000", "Private link"],
        ["8080", "Public link"],
      ],
    );
    assert.equal(card.querySelector("[data-sandbox-ports]")?.getAttribute("data-sandbox-ports"), "2");
    assert.match(portRows(run, "sbi-ports")[0]?.textContent ?? "", /^Port 3000Private link/);
    assert.equal(
      portRows(run, "sbi-ports")[0]?.querySelector(".sbx-port-url")?.textContent,
      "https://3000-bx-1f3a9c1.boat.dev/?token=••••",
    );
    assert.doesNotMatch(run.host.textContent, new RegExp(TOKEN), "no token in what is drawn");
    assert.doesNotMatch(tooltips(run.host), new RegExp(TOKEN), "no token in a tooltip either");
  });

  it("copies and opens the real link, token and all", async () => {
    const copied: string[] = [];
    const opened: string[] = [];
    const navigatorLike = win.navigator as { clipboard: unknown };
    const windowLike = win as unknown as { open?: (url: string) => null };
    navigatorLike.clipboard = {
      writeText: async (text: string) => {
        copied.push(text);
      },
    };
    windowLike.open = (url) => {
      opened.push(url);
      return null;
    };
    try {
      const run = await openControls({ instances: [makeInstance({ id: "sbi-copy" })] });
      run.daemon.portLinks.set(3000, privateLink("sbi-copy", 3000, TOKEN));
      await expose(run, "sbi-copy", 3000);
      const row = portRows(run, "sbi-copy")[0];
      assert.ok(row);
      assert.equal(
        row.querySelector('[data-action="copy-text"]')?.getAttribute("aria-label"),
        "Copy the link of port 3000",
      );
      await press(row.querySelector('[data-action="copy-text"]'));
      await press(row.querySelector('[data-action="open-sandbox-port"]'));
      const real = `https://3000-bx-1f3a9c1.boat.dev/?token=${TOKEN}`;
      assert.deepEqual(copied, [real]);
      assert.deepEqual(opened, [real]);
    } finally {
      navigatorLike.clipboard = undefined;
      delete windowLike.open;
    }
  });

  it("says a private link carries its own token only when it does", async () => {
    const run = await openControls({ instances: [makeInstance({ id: "sbi-how" })] });
    run.daemon.portLinks.set(3000, privateLink("sbi-how", 3000, TOKEN));
    run.daemon.portLinks.set(4000, {
      instance_id: "sbi-how",
      port: 4000,
      url: "https://4000-bx-1f3a9c1.boat.dev/",
      public: false,
    });
    await expose(run, "sbi-how", 3000);
    await expose(run, "sbi-how", 4000);
    await expose(run, "sbi-how", 8080);
    assert.deepEqual(
      portRows(run, "sbi-how").map((row) => row.querySelector(".sbx-port-access")?.getAttribute("title")),
      [
        "The link carries its own access token. Share it only with people who may open the port.",
        "Not open to everyone: the provider decides who may open this link.",
        "Anyone who has this link can open it.",
      ],
    );
  });

  it("keeps the ports when the dialog is closed and opened again, and drops them with the VM", async () => {
    const vm = makeInstance({ id: "sbi-keep" });
    const first = await openControls({ instances: [vm] });
    await expose(first, "sbi-keep", 5173);
    assert.equal(portRows(first, "sbi-keep").length, 1);
    await first.unmount();

    const second = await openControls({ instances: [vm] });
    assert.deepEqual(
      portRows(second, "sbi-keep").map((row) => row.getAttribute("data-sandbox-port")),
      ["5173"],
    );
    await press(second.vmAction("sbi-keep", "destroy"));
    await press(second.action("confirm-destroy-sandbox"));
    assert.deepEqual(second.daemon.calls, ["destroy sbi-keep"]);
    assert.equal(portRows(second, "sbi-keep").length, 0, "a destroyed VM has no links left");
    await second.unmount();

    const third = await openControls({ instances: [vm] });
    assert.equal(portRows(third, "sbi-keep").length, 0);
  });

  it("puts the keyboard back on Expose port once the port is listed", async () => {
    const run = await openControls({ instances: [makeInstance({ id: "sbi-focus" })] });
    await expose(run, "sbi-focus", 3000);
    assert.equal(run.host.querySelector('[data-sandbox-panel="expose_port"]'), null);
    assert.match(run.card("sbi-focus")?.textContent ?? "", /Port 3000 has a public link now/);
    assertFocused(run.vmAction("sbi-focus", "expose_port"));
  });

  it("dims the addresses of a paused VM and says when they work again", async () => {
    const vm = makeInstance({ id: "sbi-rest" });
    const run = await openControls({ instances: [vm] });
    await expose(run, "sbi-rest", 3000);
    assert.equal(run.card("sbi-rest")?.querySelector("[data-sandbox-preview]")?.getAttribute("data-sandbox-preview"), "live");
    assert.ok(run.card("sbi-rest")?.querySelector('[data-action="open-sandbox-url"]'));

    await run.update({ instances: [{ ...vm, state: "paused" }] });
    const card = run.card("sbi-rest");
    assert.ok(card);
    const preview = card.querySelector("[data-sandbox-preview]");
    assert.equal(preview?.getAttribute("data-sandbox-preview"), "resting");
    assert.match(preview?.textContent ?? "", /Available when resumed/);
    assert.ok(preview?.querySelector(".sbx-address-resting"));
    assert.equal(card.querySelector('[data-action="open-sandbox-url"]'), null, "no button that would open nothing");
    assert.equal(card.querySelector('[data-action="open-sandbox-port"]'), null);
    assert.match(portRows(run, "sbi-rest")[0]?.textContent ?? "", /Available when resumed/);
    // why: the address is still worth copying; it works again after Resume
    assert.ok(preview?.querySelector('[data-action="copy-text"]'));
  });

  it("shows the name typed for a fork as the title of the new VM's card", async () => {
    const vm = makeInstance({ id: "sbi-src" });
    const run = await openControls({ instances: [vm] });
    await press(run.vmAction("sbi-src", "fork"));
    await type(run.host.querySelector("#sbx-fork-sbi-src"), "try-new-schema");
    await press(run.host.querySelector('[data-sandbox-panel="fork"] [type="submit"]'));
    assert.deepEqual(run.daemon.calls, ["fork sbi-src try-new-schema"]);
    assert.match(run.card("sbi-src")?.textContent ?? "", /Fork try-new-schema started/);
    assertFocused(run.vmAction("sbi-src", "fork"));

    // The list as the daemon gives it afterwards, and again after a reload: the name is the daemon's to keep.
    const fork = makeInstance({
      id: "sbi-fork",
      provider_vm_id: "bx-2f3a9c2",
      provider_vm_name: "try-new-schema",
      detached: true,
      forked_from: "sbi-src",
    });
    await run.update({ instances: [vm, fork] });
    assert.equal(run.card("sbi-fork")?.querySelector(".sbx-vm-name")?.textContent, "try-new-schema");
  });

  it("keeps Destroy quiet on a VM that is well, and marks it on one that failed", async () => {
    const run = await openControls({
      instances: [
        makeInstance({ id: "sbi-well" }),
        makeInstance({
          id: "sbi-bad",
          state: "failed",
          detached: true,
          last_error: "boat is temporarily unavailable (HTTP 502). Try again in a moment.\nStarting the VM failed: HTTP 502 Bad Gateway",
        }),
      ],
    });
    assert.doesNotMatch(run.vmAction("sbi-well", "destroy")?.className ?? "", /danger/);
    assert.match(run.vmAction("sbi-bad", "destroy")?.className ?? "", /btn-pill-danger-subtle/);
    const lastError = run.card("sbi-bad")?.querySelector(".sbx-vm-last-error");
    assert.match(lastError?.textContent ?? "", /temporarily unavailable \(HTTP 502\)/);
    assert.equal(
      lastError?.querySelector("details .sbx-error-detail")?.textContent,
      "Starting the VM failed: HTTP 502 Bad Gateway",
      "the provider's own line waits behind Show details",
    );
  });
});

describe("a VM's card: the keyboard", () => {
  it("puts the keyboard on Cancel when Destroy asks, and Escape cancels only that question", async () => {
    const run = await openControls({ instances: [makeInstance()] });
    await press(run.vmAction("sbi-1", "destroy"));
    const confirm = run.host.querySelector('[data-sandbox-panel="destroy"]');
    assert.equal(confirm?.getAttribute("role"), "alertdialog");
    assertFocused(run.action("cancel-sandbox-panel"), "the safe answer has the keyboard");

    const first = await pressKey("Escape");
    assert.equal(first.defaultPrevented, true, "the key was used up by the question");
    assert.equal(run.host.querySelector('[data-sandbox-panel="destroy"]'), null);
    assert.equal(run.closed.count, 0, "the dialog around the card stays open");
    assert.deepEqual(run.daemon.calls, []);
    assertFocused(run.vmAction("sbi-1", "destroy"), "the keyboard is back on the button that asked");

    await pressKey("Escape");
    assert.equal(run.closed.count, 1, "with no question open, Escape closes the dialog");
  });

  it("gives the keyboard back to Destroy when the question is cancelled with its button", async () => {
    const run = await openControls({ instances: [makeInstance()] });
    await press(run.vmAction("sbi-1", "destroy"));
    await press(run.action("cancel-sandbox-panel"));
    assert.equal(run.host.querySelector('[data-sandbox-panel="destroy"]'), null);
    assertFocused(run.vmAction("sbi-1", "destroy"));
  });

  it("lets Escape close a form panel alone, and returns the keyboard to its button", async () => {
    const run = await openControls({ instances: [makeInstance()] });
    await press(run.vmAction("sbi-1", "fork"));
    assertFocused(run.host.querySelector("#sbx-fork-sbi-1"));
    const ev = await pressKey("Escape");
    assert.equal(ev.defaultPrevented, true);
    assert.equal(run.host.querySelector('[data-sandbox-panel="fork"]'), null);
    assert.equal(run.closed.count, 0);
    assertFocused(run.vmAction("sbi-1", "fork"));
  });

  it("keeps the keyboard on the one button that pauses and resumes", async () => {
    const vm = makeInstance();
    const run = await openControls({ instances: [vm] });
    await press(run.vmAction("sbi-1", "pause"));
    assert.deepEqual(run.daemon.calls, ["pause sbi-1"]);
    await run.update({ instances: [{ ...vm, state: "stopped" }] });
    assert.equal(run.vmAction("sbi-1", "pause"), null);
    assert.equal(run.vmAction("sbi-1", "resume")?.textContent, "Resume");
    assertFocused(run.vmAction("sbi-1", "resume"), "the keyboard followed the button from Pause to Resume");

    await press(run.vmAction("sbi-1", "resume"));
    await run.update({ instances: [vm] });
    assertFocused(run.vmAction("sbi-1", "pause"), "and back again");
  });

  it("moves the keyboard to the VM list when a destroyed VM leaves it", async () => {
    const run = await openControls({ instances: [makeInstance(), makeInstance({ id: "sbi-2", detached: true })] });
    await press(run.vmAction("sbi-2", "destroy"));
    await press(run.action("confirm-destroy-sandbox"));
    assertFocused(run.vmAction("sbi-2", "destroy"), "until the list is read again, the card is still there");
    await run.update({ instances: [makeInstance()] });
    assert.equal(run.card("sbi-2"), null);
    assertFocused(run.action("refresh-sandbox-vms"));
  });

  it("leaves a panel open, with the keyboard on its button, when the provider refuses", async () => {
    const run = await openControls({ instances: [makeInstance()] });
    await press(run.vmAction("sbi-1", "destroy"));
    run.daemon.fail = new CaptainApiError(
      "E_SANDBOX",
      "boat is temporarily unavailable (HTTP 502). Try again in a moment.\nDestroying the VM failed: HTTP 502 Bad Gateway",
      "",
      502,
    );
    await press(run.action("confirm-destroy-sandbox"));
    assert.ok(run.host.querySelector('[data-sandbox-panel="destroy"]'), "the question is still open for another try");
    const error = run.card("sbi-1")?.querySelector(".sbx-error");
    assert.match(error?.textContent ?? "", /^boat is temporarily unavailable \(HTTP 502\)/);
    assertFocused(run.action("confirm-destroy-sandbox"));
  });
});

describe("the sandbox picker of a Captain", () => {
  const PROJECT = makeProject("p1", "Atlas API Gateway v2", { sandbox_profile_id: "sbx-1" });

  function pickerOf(host: FakeElement, id: string) {
    const select = host.querySelector(`#${id}`);
    const row = select?.closest("[data-sandbox-picker-layout]");
    return {
      select,
      row,
      choice: () => select?.querySelector("option")?.textContent ?? "",
    };
  }

  it("leads with the sandbox a new Captain inherits, on a row of its own", async () => {
    assert.equal(PROJECT.name.length, 20, "a project name as long as people really use");
    const { host } = await mountLive(
      createElement(NewCaptainModal, {
        open: true,
        projects: [PROJECT],
        initialProjectId: "p1",
        sandboxProfiles: [makeProfile()],
        onClose: () => {},
        onCreate: async () => {},
      }),
    );
    const picker = pickerOf(host, "cap-sandbox");
    assert.equal(picker.choice(), "boat.dev (from Atlas API Gateway v2)");
    assert.match(picker.choice(), /^boat\.dev/, "the provider is what a narrow picker cuts last");
    assert.equal(picker.row?.getAttribute("data-sandbox-picker-layout"), "full-row");
    assert.match(picker.row?.className ?? "", /sbx-picker-full-row/);
    // why: whatever a narrow window cuts off is still readable on hover
    assert.equal(picker.select?.getAttribute("title"), "boat.dev (from Atlas API Gateway v2)");
    assert.equal(picker.row?.querySelector("label")?.textContent, "Sandbox");
  });

  it("does the same when a Captain is edited, and names a profile a person named after its provider", async () => {
    const staging = makeProfile({ id: "sbx-2", name: "Staging" });
    const { host } = await mountLive(
      createElement(EditCaptainModal, {
        open: true,
        mission: makeMission("m1", { captain_name: "Nova", project_id: "p1" }),
        projects: [{ ...PROJECT, sandbox_profile_id: "sbx-2" }],
        sandboxProfiles: [makeProfile(), staging],
        onClose: () => {},
        onSave: async () => {},
      }),
    );
    const picker = pickerOf(host, "edit-cap-sandbox");
    assert.equal(picker.choice(), "boat.dev · Staging (from Atlas API Gateway v2)");
    assert.equal(picker.row?.getAttribute("data-sandbox-picker-layout"), "full-row");
    assert.deepEqual(
      picker.select?.querySelectorAll("option").map((option) => option.textContent),
      ["boat.dev · Staging (from Atlas API Gateway v2)", "boat.dev", "boat.dev · Staging"],
    );
  });

  it("says in the room dialog what a Captain inherits, sandbox first", async () => {
    const run = await openControls({
      mission: makeMission("m1", { captain_name: "Nova", project_id: "p1" }),
      project: PROJECT,
    });
    assert.match(run.host.textContent,/Follows Atlas API Gateway v2 — boat.dev/);
  });
});

describe("Captain Switchboard", () => {
  it("orders a pool, chooses balance, scope and a custom cap, then confirms local fallback", async () => {
    const saved: unknown[] = [];
    const run = await openControls({
      mission: makeMission("m1"),
      profiles: [makeProfile(), makeProfile({ id: "sbx-2", name: "boxd.sh", kind: "boxd" })],
      onSavePolicy: async (_, p) => {
        saved.push(p);
      },
    });
    const find = (s: string) => run.host.querySelector(s);
    const byLabel = (label: string) =>
      run.host.querySelectorAll("[aria-label]").find((el) => el.getAttribute("aria-label") === label);
    const byText = (text: string) =>
      run.host.querySelectorAll("button").find((el) => el.textContent === text);
    assert.ok(!find(".sb-pool"));
    assertFocused(byText("Inherit"));
    await pressKey("ArrowLeft");
    assert.match(run.host.textContent, /run on this machine/);
    await press(byText("On"));
    await press(find('[data-profile="sbx-1"]'));
    assert.ok(!find(".sb-order") && !find(".sb-routing"));
    await press(find('[data-profile="sbx-2"]'));
    assert.match(run.host.textContent, /Tries boat.dev first/);
    await press(byLabel("Move boxd.sh up"));
    assert.match(run.host.textContent, /Tries boxd.sh first/);
    await press(byText("Balance load"));
    assert.match(run.host.textContent, /Spreads new VMs/);
    await choose(byLabel("Applies to"), "crew_only");
    await press(byText("4"));
    await press(byText("Custom"));
    const box = byLabel("Custom VM limit");
    for (const value of ["0", "100", "1.5", ""]) {
      await type(box, value);
      assert.equal(run.action("apply-sandbox-assignment")?.disabled, true);
    }
    await type(box, "6");
    await choose(byLabel("If unavailable"), "local");
    assert.match(run.host.textContent, /Host access allowed/);
    await press(run.action("apply-sandbox-assignment"));
    assert.equal(saved.length, 0);
    await press(run.action("confirm-sandbox"));
    assert.deepEqual(saved, [
      {
        mode: "on",
        profile_ids: ["sbx-2", "sbx-1"],
        routing: "balance_load",
        scope: "crew_only",
        max_parallel: 6,
        fallback: "local",
      },
    ]);
  });
  it("offers connection with no profiles and guards a dirty draft on Escape", async () => {
    const run = await openControls({ mission: makeMission("m1"), profiles: [] });
    await press(run.host.querySelector('[data-mode="on"]'));
    assert.match(run.host.textContent, /Connect a sandbox/);
    assert.equal(run.action("apply-sandbox-assignment"), null);
    await pressKey("Escape");
    assert.equal(run.closed.count, 0);
    assert.ok(run.action("confirm-sandbox"));
    await pressKey("Escape");
    assert.equal(run.action("confirm-sandbox"), null);
    await pressKey("Escape");
    await press(run.action("confirm-sandbox"));
    assert.equal(run.closed.count, 1);
  });
  it("keeps running VMs below a disabled draft and preserves disclosure state", async () => {
    const run = await openControls({ instances: [makeInstance()] });
    await press(run.host.querySelector('[data-mode="off"]'));
    assert.match(run.host.textContent, /Existing VMs keep running/);
    assert.ok(run.card("sbi-1"));
    await press(run.host.querySelector(".sb-vm-toggle"));
    assert.equal(run.card("sbi-1"), null);
    await run.update({ instances: [makeInstance()] });
    assert.equal(run.card("sbi-1"), null);
  });
});
