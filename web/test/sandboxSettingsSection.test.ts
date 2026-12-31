import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { ComponentProps } from "react";
import type {
  Project,
  ProviderAccount,
  SandboxDetectResponse,
  SandboxInstance,
  SandboxKind,
  SandboxKindInfo,
  SandboxProfile,
  UpdateSandboxProfileRequest,
  Worker,
} from "../src/api/types";
import { FakeElement, FakeEvent, FakeSelectElement, installFakeDom, userSelect } from "./helpers/fakeDom";
import { makeMission, makeWorker } from "./helpers/fixtures";

// why: React looks at the document once, as it loads, so the test document has to be in place first
const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { CaptainApiError } = await import("../src/api/client");
const { SettingsSandboxesSection } = await import("../src/components/SettingsSandboxesSection");
const { SANDBOX_KINDS, SANDBOX_SOLO_MODE_TEXT, sandboxCapabilitiesForKind } = await import(
  "../src/utils/sandboxes"
);

type SectionProps = ComponentProps<typeof SettingsSandboxesSection>;

const NOW = 1_800_000_000;
const REJECTED_LEAD = "boat rejected this API key.";
const REJECTED_DETAIL = "Checking the boat API key failed: HTTP 401 Unauthorized: invalid api key";

const KINDS: readonly SandboxKindInfo[] = SANDBOX_KINDS.map((kind) => ({
  kind,
  display_name: kind,
  capabilities: sandboxCapabilitiesForKind(kind),
  uses_cli: kind === "boxd" || kind === "custom_cli",
  default_endpoint_url: kind === "boat" ? "https://boat.dev/api/v1" : null,
  default_auth_env_var: kind === "boat" ? "BOAT_API_KEY" : `${kind.toUpperCase()}_TOKEN`,
  default_workspace_dir: "/workspace",
}));

function hostWith(boatKey: boolean): SandboxDetectResponse {
  return {
    providers: SANDBOX_KINDS.filter((kind) => kind !== "local").map((kind: SandboxKind) => ({
      kind,
      auth_env_var: kind === "boat" ? "BOAT_API_KEY" : `${kind.toUpperCase()}_TOKEN`,
      auth_env_present: kind === "boat" && boatKey,
      cli_binary: kind === "boxd" ? "boxd" : null,
      cli_installed: false,
      discovered_clis: [],
      ready_hint: kind === "boat" && boatKey ? "BOAT_API_KEY is set" : "",
    })),
  };
}

function makeProfile(overrides: Partial<SandboxProfile> = {}): SandboxProfile {
  const kind = overrides.kind ?? "boat";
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
    callback_url: "https://helm.example",
    extra_config_json: "",
    enabled: true,
    is_default: false,
    capabilities: sandboxCapabilitiesForKind(kind),
    last_probe_ok: true,
    last_probe_detail: "boat is reachable and accepted the API key.",
    last_probed_at: NOW,
    created_at: NOW,
    updated_at: NOW,
    ...overrides,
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

function makeVm(over: Partial<SandboxInstance> = {}): SandboxInstance {
  return {
    id: "sbi-1",
    workspace_id: "default",
    profile_id: "sbx-1",
    mission_id: "m-1",
    worker_id: null,
    provider_kind: "boat",
    provider_vm_id: "vm-0001",
    provider_vm_name: "hr-nova",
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
    ...over,
  };
}

/** What a test daemon was asked, and how it answers the next request. */
interface Daemon {
  detectCalls: number;
  detect: SandboxDetectResponse;
  readonly updated: { readonly id: string; readonly body: UpdateSandboxProfileRequest }[];
  readonly probed: string[];
  readonly deleted: string[];
  readonly destroyedVms: string[];
  /** Thrown by the next update, test or delete instead of an answer. */
  refuse: Error | null;
}

function makeDaemon(detect: SandboxDetectResponse = hostWith(true)): Daemon {
  return { detectCalls: 0, detect, updated: [], probed: [], deleted: [], destroyedVms: [], refuse: null };
}

function clientFor(daemon: Daemon): SectionProps["client"] {
  const answer = () => {
    if (daemon.refuse) {
      throw daemon.refuse;
    }
  };
  const fake = {
    async detectSandboxProviders(): Promise<SandboxDetectResponse> {
      daemon.detectCalls += 1;
      return daemon.detect;
    },
    async updateSandboxProfile(id: string, body: UpdateSandboxProfileRequest): Promise<SandboxProfile> {
      daemon.updated.push({ id, body });
      answer();
      return makeProfile({
        id,
        enabled: body.enabled ?? true,
        extra_config_json: body.extra_config_json ?? "",
      });
    },
    async probeSandboxProfile(id: string): Promise<unknown> {
      daemon.probed.push(id);
      answer();
      return { profile_id: id, kind: "boat", ok: true, detail: "", version: null, probed_at: NOW };
    },
    async deleteSandboxProfile(id: string): Promise<unknown> {
      daemon.deleted.push(id);
      answer();
      return { deleted: true, id };
    },
    async destroySandboxInstance(id: string): Promise<unknown> {
      daemon.destroyedVms.push(id);
      answer();
      return { destroyed: true, id };
    },
  };
  return fake as unknown as SectionProps["client"];
}

// why: a page left mounted by a failed test keeps its listeners and its minute timer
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

async function press(el: FakeElement | null): Promise<void> {
  assert.ok(el instanceof FakeElement, "the control to press is on screen");
  assert.equal(el.disabled, false, "the control to press is not disabled");
  await act(async () => {
    el.click();
  });
  await settle();
}

/** Presses a key on whatever has the keyboard, and says whether something on the page took the key for itself. */
async function pressKey(key: string): Promise<{ readonly taken: boolean }> {
  const target = win.document.activeElement;
  assert.ok(target, "something has the keyboard");
  const event = new FakeEvent("keydown", { key });
  await act(async () => {
    target.dispatchEvent(event);
  });
  await settle();
  return { taken: event.defaultPrevented };
}

/** A few words that name an element, so a failed check prints those and never the page. */
function nameOf(el: FakeElement | null | undefined): string {
  if (!el) {
    return "nothing";
  }
  const action = el.getAttribute("data-action");
  return action
    ? `[data-action="${action}"]`
    : `<${el.localName} class="${el.className}" id="${el.getAttribute("id") ?? ""}">`;
}

function assertFocused(el: FakeElement | null | undefined, message?: string): void {
  assert.ok(el, "the element that should have the keyboard is on screen");
  assert.equal(nameOf(win.document.activeElement), nameOf(el), message);
}

interface SectionRun {
  readonly host: FakeElement;
  readonly daemon: Daemon;
  /** How often each list was read again. */
  readonly reads: { all: number; profiles: number; instances: number; detect: number };
  readonly saved: SandboxProfile[];
  readonly movedProjects: [string, string | null][];
  readonly movedCaptains: [string, string | null][];
  readonly movedWorkers: [string, string | null][];
  readonly openedAccounts: (string | undefined)[];
  readonly card: (id?: string) => FakeElement;
  readonly action: (name: string, within?: FakeElement) => FakeElement | null;
  readonly update: (over: Partial<SectionProps>) => Promise<void>;
}

async function openSection(over: Partial<SectionProps> = {}, daemon = makeDaemon()): Promise<SectionRun> {
  const reads = { all: 0, profiles: 0, instances: 0, detect: 0 };
  const saved: SandboxProfile[] = [];
  const movedProjects: [string, string | null][] = [];
  const movedCaptains: [string, string | null][] = [];
  const movedWorkers: [string, string | null][] = [];
  const openedAccounts: (string | undefined)[] = [];
  const base: SectionProps = {
    client: clientFor(daemon),
    profiles: [makeProfile()],
    kinds: KINDS,
    instances: [],
    projects: [],
    missions: [],
    workersByMission: new Map<string, readonly Worker[]>(),
    loadError: null,
    loaded: true,
    onRefresh: async () => {
      reads.all += 1;
    },
    onRefreshProfiles: async () => {
      reads.profiles += 1;
    },
    onRefreshInstances: async () => {
      reads.instances += 1;
    },
    onProfileSaved: (profile) => {
      saved.push(profile);
    },
    onAssignProject: async (id, profileId) => {
      movedProjects.push([id, profileId]);
    },
    onAssignCaptain: async (id, profileId) => {
      movedCaptains.push([id, profileId]);
    },
    onAssignWorker: async (id, profileId) => {
      movedWorkers.push([id, profileId]);
    },
    onOpenAccounts: (provider) => {
      openedAccounts.push(provider);
    },
  };
  let props: SectionProps = { ...base, ...over };
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);
  await act(async () => {
    root.render(createElement(SettingsSandboxesSection, props));
  });
  mounted.push(async () => {
    await act(async () => {
      root.unmount();
    });
    host.remove();
  });
  await settle();
  return {
    host,
    daemon,
    reads,
    saved,
    movedProjects,
    movedCaptains,
    movedWorkers,
    openedAccounts,
    card: (id = "sbx-1") => {
      const found = host.querySelector(`[data-sandbox-profile="${id}"]`);
      assert.ok(found, `the card of ${id} is on screen`);
      return found;
    },
    action: (name, within = host) => within.querySelector(`[data-action="${name}"]`),
    update: async (next) => {
      props = { ...props, ...next };
      await act(async () => {
        root.render(createElement(SettingsSandboxesSection, props));
      });
      await settle();
    },
  };
}

describe("the Sandboxes page with no profile yet", () => {
  it("lays the providers out on the page and offers no second way in", async () => {
    const run = await openSection({ profiles: [] });
    assert.ok(run.host.querySelector("[data-sandbox-start]"), "the providers are on the page");
    assert.equal(run.action("add-sandbox-profile"), null, "no Connect Provider button repeats them");
  });

  it("offers Connect Provider once there is a profile", async () => {
    const run = await openSection();
    assert.equal(run.host.querySelector("[data-sandbox-start]"), null);
    assert.ok(run.action("add-sandbox-profile"));
  });

  it("says where agents run in plain words", async () => {
    const run = await openSection({ profiles: [] });
    assert.match(
      run.host.textContent,
      /Choose where agents run\. Set it for a project, then override it for any Captain or crewmate\./,
    );
  });
});

describe("looking at what the host has", () => {
  it("looks once when the page opens, and not again when the dialog does", async () => {
    const run = await openSection({ profiles: [] });
    assert.equal(run.daemon.detectCalls, 1);
    await press(run.host.querySelector('[data-sandbox-provider="boat"]'));
    assert.ok(run.host.querySelector('[data-sandbox-step="connect"]'), "the dialog is open");
    assert.equal(run.daemon.detectCalls, 1, "opening the dialog reused the reading");
  });

  it("uses a reading the page already holds and asks the page to look again on Refresh", async () => {
    const run = await openSection({
      detect: hostWith(true),
      onRefreshDetect: async () => {
        run.reads.detect += 1;
      },
    });
    assert.equal(run.daemon.detectCalls, 0, "the section asked the daemon nothing itself");
    assert.equal(run.reads.detect, 0, "and did not ask the page to look again");
    const refresh = run.host
      .querySelectorAll("button")
      .find((button) => button.textContent.includes("Refresh"));
    await press(refresh ?? null);
    assert.equal(run.reads.detect, 1);
    assert.equal(run.reads.all, 1);
  });

  it("asks the page to look when the page has no reading yet", async () => {
    const reads = { detect: 0 };
    await openSection({
      detect: null,
      onRefreshDetect: async () => {
        reads.detect += 1;
      },
    });
    assert.equal(reads.detect, 1);
  });
});

describe("a profile card", () => {
  it("names its actions the same way everywhere, and keeps red off a healthy card", async () => {
    const run = await openSection();
    const card = run.card();
    assert.equal(run.action("probe-sandbox-profile", card)?.textContent, "Test connection");
    assert.match(card.textContent, /Last test/);
    assert.doesNotMatch(card.textContent, /Probe|probe/);
    for (const button of card.querySelectorAll("button")) {
      assert.doesNotMatch(button.className, /danger/, nameOf(button));
    }
    assert.equal(card.querySelector(".sbx-profile-name")?.getAttribute("title"), "boat.dev");
  });

  it("says Key rejected for a refused key, with the sentence in view and the raw line folded away", async () => {
    const run = await openSection({
      profiles: [
        makeProfile({
          last_probe_ok: false,
          last_probe_detail: `${REJECTED_LEAD}\n${REJECTED_DETAIL}`,
        }),
      ],
    });
    const card = run.card();
    assert.equal(card.querySelector("[data-sandbox-probe]")?.getAttribute("data-sandbox-probe"), "key_rejected");
    assert.match(card.querySelector("[data-sandbox-probe]")?.textContent ?? "", /Key rejected/);
    assert.doesNotMatch(card.textContent, /Unreachable/);
    const failed = card.querySelector("[data-sandbox-probe-failed]");
    assert.ok(failed);
    assert.equal(failed.querySelector("span")?.textContent, REJECTED_LEAD);
    const details = failed.querySelector("details");
    assert.equal(details?.querySelector("summary")?.textContent, "Show details");
    assert.equal(details?.querySelector(".sbx-error-detail")?.textContent, REJECTED_DETAIL);
    assert.equal(details?.getAttribute("open"), null, "the raw line starts folded away");
  });

  it("says Unavailable for an outage and Unreachable only when the provider cannot be reached", async () => {
    const run = await openSection({
      profiles: [
        makeProfile({
          id: "sbx-down",
          last_probe_ok: false,
          last_probe_detail:
            "boat is temporarily unavailable (HTTP 502). Try again in a moment.\nChecking the boat API key failed: HTTP 502 Bad Gateway",
        }),
        makeProfile({
          id: "sbx-gone",
          name: "boat.dev 2",
          last_probe_ok: false,
          last_probe_detail: "Could not reach boat.\nChecking the boat API key failed: connection refused",
        }),
      ],
    });
    assert.match(run.card("sbx-down").querySelector("[data-sandbox-probe]")?.textContent ?? "", /Unavailable/);
    assert.match(run.card("sbx-gone").querySelector("[data-sandbox-probe]")?.textContent ?? "", /Unreachable/);
  });

  it("says Needs key when no key is stored and the daemon has none", async () => {
    const bare = makeProfile({ has_secret: false, last_probe_ok: null, last_probed_at: null });
    const run = await openSection({ profiles: [bare] }, makeDaemon(hostWith(false)));
    assert.match(run.card().querySelector("[data-sandbox-probe]")?.textContent ?? "", /Needs key/);

    const other = await openSection({ profiles: [bare] }, makeDaemon(hostWith(true)));
    assert.match(other.card().querySelector("[data-sandbox-probe]")?.textContent ?? "", /Not tested yet/);
  });

  it("tests the connection and reads the profiles again, not everything", async () => {
    const run = await openSection();
    await press(run.action("probe-sandbox-profile", run.card()));
    assert.deepEqual(run.daemon.probed, ["sbx-1"]);
    assert.deepEqual(run.reads, { all: 0, profiles: 1, instances: 0, detect: 0 });
  });

  it("says Solo mode in full on a profile with no Callback URL, and opens that field", async () => {
    const run = await openSection({ profiles: [makeProfile({ callback_url: "" })] });
    const solo = run.card().querySelector("[data-sandbox-solo]");
    assert.ok(solo, "the Solo line is on the card");
    assert.match(solo.textContent, /Crew access/);
    assert.ok(solo.textContent.includes(SANDBOX_SOLO_MODE_TEXT));
    assert.match(solo.textContent, /cannot spawn crewmates/);

    await press(run.action("edit-sandbox-callback", run.card()));
    assert.ok(
      run.host.querySelector('[data-sandbox-profile-form="edit"]'),
      "the profile's edit dialog is open",
    );
  });

  it("says nothing about Solo mode once a Callback URL is set, or for a profile of this machine", async () => {
    const run = await openSection({
      profiles: [
        makeProfile(),
        makeProfile({ id: "sbx-local", kind: "local", name: "This machine", callback_url: "" }),
      ],
    });
    assert.equal(run.host.querySelector("[data-sandbox-solo]"), null);
    assert.match(run.card("sbx-local").textContent, /Runs on this machine\./);
    assert.doesNotMatch(run.card("sbx-local").textContent, /opt out|opt-out/);
  });
});

describe("turning a profile on and off", () => {
  it("takes the profile the daemon answered with and reads nothing again", async () => {
    const run = await openSection({ profiles: [makeProfile({ enabled: false })] });
    const toggle = run.action("toggle-sandbox-profile", run.card());
    assert.ok(toggle);
    (toggle as unknown as { checked: boolean }).checked = true;
    await press(toggle);
    assert.deepEqual(run.daemon.updated, [{ id: "sbx-1", body: { enabled: true } }]);
    assert.deepEqual(
      run.saved.map((profile) => [profile.id, profile.enabled]),
      [["sbx-1", true]],
    );
    assert.deepEqual(run.reads, { all: 0, profiles: 0, instances: 0, detect: 0 });
  });

  it("reads nothing again after a clear refusal, and reads the profiles after a call that gave no answer", async () => {
    const run = await openSection({ profiles: [makeProfile({ enabled: false })] });
    const flip = async () => {
      const toggle = run.action("toggle-sandbox-profile", run.card());
      assert.ok(toggle);
      (toggle as unknown as { checked: boolean }).checked = true;
      await press(toggle);
    };
    run.daemon.refuse = new CaptainApiError("E_INVALID", "That cannot be changed.", "", 422);
    await flip();
    assert.match(run.card().textContent, /That cannot be changed\./);
    assert.deepEqual(run.reads, { all: 0, profiles: 0, instances: 0, detect: 0 });

    run.daemon.refuse = new CaptainApiError("E_TIMEOUT", "The request timed out.", "", 504);
    await flip();
    assert.deepEqual(run.reads, { all: 0, profiles: 1, instances: 0, detect: 0 });
  });
});

describe("deleting a profile nothing uses", () => {
  it("asks first with the keyboard on Cancel, and Escape closes only the question", async () => {
    const run = await openSection();
    let windowSawEscape = 0;
    const onKey = (event: Event) => {
      const key = event as unknown as { key?: string; defaultPrevented: boolean };
      if (key.key === "Escape" && !key.defaultPrevented) {
        windowSawEscape += 1;
      }
    };
    win.addEventListener("keydown", onKey as never);
    try {
      await press(run.action("delete-sandbox-profile", run.card()));
      const cancel = run
        .card()
        .querySelectorAll("button")
        .find((button) => button.textContent === "Cancel");
      assertFocused(cancel, "the keyboard starts on Cancel");
      assert.equal(run.action("confirm-delete-sandbox-profile", run.card())?.disabled, false);

      const { taken } = await pressKey("Escape");
      assert.equal(taken, true, "the panel took Escape for itself");
      assert.equal(windowSawEscape, 0, "so Settings behind it never acted on it");
      assert.equal(run.action("confirm-delete-sandbox-profile", run.card()), null, "the question is gone");
      assertFocused(run.action("delete-sandbox-profile", run.card()), "the keyboard is back on Delete");
    } finally {
      win.removeEventListener("keydown", onKey as never);
    }
  });

  it("deletes it, reads the profiles again and keeps the keyboard on the page", async () => {
    const run = await openSection();
    await press(run.action("delete-sandbox-profile", run.card()));
    await press(run.action("confirm-delete-sandbox-profile", run.card()));
    assert.deepEqual(run.daemon.deleted, ["sbx-1"]);
    assert.deepEqual(run.reads, { all: 0, profiles: 1, instances: 0, detect: 0 });
    await run.update({ profiles: [] });
    assert.notEqual(win.document.activeElement, null, "the keyboard was not dropped");
  });
});

describe("deleting a profile that is in use", () => {
  const project = makeProject("p-1", "Atlas API", { sandbox_profile_id: "sbx-1" });
  const other = makeProfile({ id: "sbx-2", name: "E2B", kind: "e2b" });

  it("says who uses it, counts nothing that is not there, and offers no button that would be refused", async () => {
    const run = await openSection({ profiles: [makeProfile(), other], projects: [project] });
    await press(run.action("delete-sandbox-profile", run.card()));
    const panel = run.card().querySelector("[data-sandbox-in-use]");
    assert.ok(panel, "the card says the profile is in use");
    assert.deepEqual(
      panel.querySelectorAll(".sbx-user-list li").map((row) => row.textContent),
      ["Project Atlas API"],
    );
    assert.doesNotMatch(panel.textContent, /\b0 |\(s\)|sandbox\(es\)/);
    const remove = run.action("confirm-delete-sandbox-profile", run.card());
    assert.equal(remove?.disabled, true, "Delete profile cannot be pressed");
    assert.doesNotMatch(remove?.className ?? "", /danger/);
    assert.ok(remove?.getAttribute("aria-describedby"), "and says why to a screen reader");
    assert.deepEqual(run.daemon.deleted, []);
  });

  it("moves what uses it to the profile that was chosen, then deletes it", async () => {
    const run = await openSection({ profiles: [makeProfile(), other], projects: [project] });
    await press(run.action("delete-sandbox-profile", run.card()));
    const select = run.card().querySelector("select");
    assert.ok(select instanceof FakeSelectElement);
    assertFocused(select, "the keyboard starts on the choice of where to move");
    assert.deepEqual(
      select.querySelectorAll("option").map((option) => option.textContent),
      ["No profile of its own", "E2B"],
    );
    await act(async () => {
      userSelect(select, "sbx-2");
    });
    const move = run.action("move-sandbox-profile-users", run.card());
    assert.equal(move?.textContent, "Move and delete");
    await press(move);
    assert.deepEqual(run.movedProjects, [["p-1", "sbx-2"]]);
    assert.deepEqual(run.daemon.deleted, ["sbx-1"]);
  });

  it("moves a Captain and a crewmate too, and clears the assignment when no profile is chosen", async () => {
    const mission = makeMission("m-1", { captain_name: "Nova", sandbox_profile_id: "sbx-1" });
    const worker = makeWorker("w-1", "m-1", { name: "Scout", sandbox_profile_id: "sbx-1" });
    const run = await openSection({
      profiles: [makeProfile(), other],
      missions: [mission],
      workersByMission: new Map([["m-1", [worker]]]),
    });
    await press(run.action("delete-sandbox-profile", run.card()));
    assert.deepEqual(
      run
        .card()
        .querySelectorAll(".sbx-user-list li")
        .map((row) => row.textContent),
      ["Captain Nova", "Crewmate Scout"],
    );
    await press(run.action("move-sandbox-profile-users", run.card()));
    assert.deepEqual(run.movedCaptains, [["m-1", null]]);
    assert.deepEqual(run.movedWorkers, [["w-1", null]]);
    assert.deepEqual(run.daemon.deleted, ["sbx-1"]);
  });

  it("does not delete while a VM is left, and says the VM has to go first", async () => {
    const run = await openSection({
      profiles: [makeProfile(), other],
      projects: [project],
      missions: [makeMission("m-1", { captain_name: "Nova" })],
      instances: [makeVm()],
    });
    await press(run.action("delete-sandbox-profile", run.card()));
    const panel = run.card().querySelector("[data-sandbox-in-use]");
    assert.ok(panel);
    assert.match(panel.querySelector("[data-sandbox-in-use-vms]")?.textContent ?? "", /Its VM has to be destroyed first/);
    const move = run.action("move-sandbox-profile-users", run.card());
    assert.equal(move?.textContent, "Move", "moving alone would not free the profile");
    await press(move);
    assert.deepEqual(run.movedProjects, [["p-1", null]]);
    assert.deepEqual(run.daemon.deleted, [], "nothing was deleted");
    assert.ok(run.card().querySelector("[data-sandbox-in-use]"), "the panel stays to show what is left");
  });
});

describe("the VMs listed on the Sandboxes page", () => {
  it("keeps the keyboard on the list when a VM is destroyed and its card goes", async () => {
    const run = await openSection({
      missions: [makeMission("m-1", { captain_name: "Nova", sandbox_profile_id: "sbx-1" })],
      instances: [makeVm()],
    });
    const vm = run.host.querySelector('[data-sandbox-mission="m-1"]');
    assert.ok(vm, "the VM is listed under its Captain");
    await press(vm.querySelector('[data-sandbox-action="destroy"]'));
    await press(run.action("confirm-destroy-sandbox", vm));
    assert.deepEqual(run.daemon.destroyedVms, ["sbi-1"]);
    assert.equal(run.reads.instances, 1, "only the VMs were read again");
    assert.equal(run.reads.all, 0);

    await run.update({ instances: [] });
    assert.equal(run.host.querySelector('[data-sandbox-mission="m-1"]'), null, "the card is gone");
    const list = run.host
      .querySelectorAll("section")
      .find((section) => section.getAttribute("aria-label") === "Active sandbox VMs");
    assert.ok(list);
    assert.equal(win.document.activeElement, list, "the list of VMs took the keyboard");
  });

  it("leaves the keyboard alone when a VM goes that nobody here touched", async () => {
    const run = await openSection({
      missions: [makeMission("m-1", { captain_name: "Nova", sandbox_profile_id: "sbx-1" })],
      instances: [makeVm()],
    });
    const before = win.document.activeElement;
    await run.update({ instances: [] });
    assert.equal(win.document.activeElement, before, "nothing moved the keyboard");
  });
});

describe("accounts that cannot sign in inside a MicroVM", () => {
  const hostOnly = (provider: ProviderAccount["provider"], id: string) =>
    makeAccount({ id, provider, env_var_name: "", has_secret: false });
  const withToken = (provider: ProviderAccount["provider"], id: string, variable: string) =>
    makeAccount({ id, provider, env_var_name: variable, has_secret: true });

  it("flags the provider of an agent that uses the profile, before any message is sent", async () => {
    const run = await openSection({
      missions: [
        makeMission("m-1", { captain_name: "Nova", captain_provider: "codex", sandbox_profile_id: "sbx-1" }),
      ],
      accounts: [withToken("claude", "acc-c", "CLAUDE_CODE_OAUTH_TOKEN"), hostOnly("codex", "acc-x")],
    });
    const note = run.card().querySelector("[data-sandbox-accounts]");
    assert.ok(note, "the card says so");
    assert.equal(note.getAttribute("data-sandbox-accounts"), "needs_attention");
    const codex = note.querySelector('[data-sandbox-account="codex"]');
    assert.equal(codex?.getAttribute("data-state"), "host_only");
    assert.match(codex?.textContent ?? "", /Codex.*signed in on this machine only/);
    assert.equal(
      note.querySelector('[data-sandbox-account="claude"]')?.getAttribute("data-state"),
      "ready",
    );
    // why: the console can only sign Codex in on this machine, so a button to its sign-in would lead in a circle
    assert.match(note.textContent, /Run its agents on this machine, or use a VM image where codex is already signed in\./);
    assert.equal(run.action("open-sandbox-accounts", note), null);
  });

  it("opens the provider's own dialog where an account can be added that a VM is given", async () => {
    const run = await openSection({
      missions: [
        makeMission("m-1", { captain_name: "Nova", captain_provider: "openrouter", sandbox_profile_id: "sbx-1" }),
      ],
      accounts: [withToken("claude", "acc-c", "CLAUDE_CODE_OAUTH_TOKEN")],
    });
    const note = run.card().querySelector("[data-sandbox-accounts]");
    assert.ok(note, "the card says so");
    assert.equal(
      note.querySelector('[data-sandbox-account="openrouter"]')?.getAttribute("data-state"),
      "missing",
    );
    const add = run.action("open-sandbox-accounts", note);
    assert.equal(add?.textContent, "Add an OpenRouter account");
    await press(add);
    assert.deepEqual(run.openedAccounts, ["openrouter"]);
  });

  it("asks a Claude user for a setup token and never for an API key", async () => {
    const run = await openSection({
      missions: [makeMission("m-1", { captain_provider: "claude", sandbox_profile_id: "sbx-1" })],
      accounts: [hostOnly("claude", "acc-c")],
    });
    const note = run.card().querySelector("[data-sandbox-accounts]");
    assert.ok(note);
    assert.match(note.textContent, /For Claude, add a setup token \(claude setup-token\)\./);
    assert.doesNotMatch(note.textContent, /API key/i);
    assert.equal(run.action("open-sandbox-accounts", note)?.textContent, "Add a Claude setup token");
  });

  it("stays quiet on a card whose agents can all sign in", async () => {
    const run = await openSection({
      missions: [makeMission("m-1", { captain_provider: "claude", sandbox_profile_id: "sbx-1" })],
      accounts: [withToken("claude", "acc-c", "CLAUDE_CODE_OAUTH_TOKEN"), hostOnly("codex", "acc-x")],
    });
    assert.equal(run.host.querySelector("[data-sandbox-accounts]"), null);
  });

  it("says that no account is connected instead of reading as ready", async () => {
    const run = await openSection({ accounts: [] });
    const note = run.host.querySelector("[data-sandbox-accounts]");
    assert.equal(note?.getAttribute("data-sandbox-accounts"), "no_accounts");
    assert.match(note?.textContent ?? "", /No agent accounts connected yet/);
    await press(run.action("open-sandbox-accounts", note ?? undefined));
    assert.deepEqual(run.openedAccounts, [undefined]);
  });

  it("says nothing while the accounts are not known yet", async () => {
    const run = await openSection({ accounts: undefined });
    assert.equal(run.host.querySelector("[data-sandbox-accounts]"), null);
  });
});

describe("a profile that copies this machine's CLI logins into its VMs", () => {
  const hostOnly = (provider: ProviderAccount["provider"], id: string) =>
    makeAccount({ id, provider, env_var_name: "", has_secret: false, config_dir: "" });
  /** What the daemon found: a login it can copy for the Codex account `acc-x`. */
  const found: SandboxDetectResponse = {
    ...hostWith(true),
    cli_logins: {
      codex: {
        available: true,
        syncable: true,
        state: "syncable",
        reason: "",
        fix: "",
        accounts: [{ account_id: "acc-x", state: "syncable", reason: "", fix: "" }],
      },
    },
  };
  const codexCaptain = () =>
    makeMission("m-1", { captain_name: "Nova", captain_provider: "codex", sandbox_profile_id: "sbx-1" });

  it("says so on its card, and on no other", async () => {
    const run = await openSection({
      profiles: [
        makeProfile(),
        makeProfile({ id: "sbx-2", name: "Lab", extra_config_json: '{"sync_cli_logins":true}' }),
        makeProfile({
          id: "sbx-3",
          name: "Bench",
          extra_config_json: '{"sync_cli_logins":true,"sync_cli_providers":["codex","claude"]}',
        }),
        // why: only the JSON value true turns the copy on, as in the daemon
        makeProfile({ id: "sbx-4", name: "Word", extra_config_json: '{"sync_cli_logins":"true"}' }),
      ],
    });
    assert.equal(run.card("sbx-1").querySelector("[data-sandbox-cli-logins]"), null);
    assert.equal(run.card("sbx-4").querySelector("[data-sandbox-cli-logins]"), null);
    const every = run.card("sbx-2").querySelector("[data-sandbox-cli-logins]");
    assert.equal(every?.textContent, "CLI logins synced");
    assert.equal(every?.getAttribute("data-sandbox-cli-logins"), "synced");
    assert.equal(
      every?.getAttribute("title"),
      "Copies the local CLI login of Codex, Claude, Grok and Gemini CLI from this machine into this profile's VMs before a turn, one way.",
    );
    assert.equal(
      run.card("sbx-3").querySelector("[data-sandbox-cli-logins]")?.getAttribute("title"),
      "Copies the local CLI login of Codex and Claude from this machine into this profile's VMs before a turn, one way.",
    );
  });

  it("turns the copy on from the card, for an agent that signs in on this machine", async () => {
    const run = await openSection({
      detect: found,
      missions: [codexCaptain()],
      accounts: [hostOnly("codex", "acc-x")],
    });
    const note = run.card().querySelector("[data-sandbox-accounts]");
    assert.ok(note, "the card says that its agent cannot sign in");
    const enable = run.action("enable-sandbox-login-sync", note);
    assert.equal(enable?.textContent, "Enable CLI login sync on boat.dev");
    assert.match(
      note.querySelector(".sbx-login-offer-hint")?.textContent ?? "",
      /^Copies the CLI login file of Codex from this machine into this profile's VMs \(mode 0600\)/,
    );
    // why: the button is the advice, so the same thing is not said in a sentence above it
    assert.equal(note.querySelector("[data-sandbox-account-fix]"), null);
    // why: turning it off again belongs to the profile's own form, where the providers can be picked too
    assert.equal(run.action("disable-sandbox-login-sync", run.card()), null);

    await press(enable);
    assert.deepEqual(run.daemon.updated, [
      { id: "sbx-1", body: { extra_config_json: '{"sync_cli_logins":true}' } },
    ]);
    assert.deepEqual(
      run.saved.map((profile) => [profile.id, profile.extra_config_json]),
      [["sbx-1", '{"sync_cli_logins":true}']],
    );
    assert.deepEqual(run.reads, { all: 0, profiles: 0, instances: 0, detect: 0 });

    // The page hands the card the stored profile. Its agent can sign in now, so the card has nothing left to say.
    await run.update({ profiles: run.saved });
    assert.equal(run.card().querySelector("[data-sandbox-accounts]"), null);
    assert.equal(run.card().querySelector("[data-sandbox-cli-logins]")?.textContent, "CLI logins synced");
  });

  it("moves the keyboard to Edit when the button that was pressed goes away", async () => {
    const run = await openSection({
      detect: found,
      missions: [codexCaptain()],
      accounts: [hostOnly("codex", "acc-x")],
    });
    const enable = run.action("enable-sandbox-login-sync", run.card());
    assert.ok(enable);
    enable.focus();
    await press(enable);
    await run.update({ profiles: run.saved });
    assert.equal(run.action("enable-sandbox-login-sync", run.card()), null);
    // why: Edit is where the copy is turned off again, and a keyboard left on nothing starts over at the top of the page
    assertFocused(run.action("edit-sandbox-profile", run.card()));
  });

  it("keeps every other driver setting of the profile when it does", async () => {
    const run = await openSection({
      detect: found,
      profiles: [makeProfile({ extra_config_json: '{"type":"large","note":"mine"}' })],
      missions: [codexCaptain()],
      accounts: [hostOnly("codex", "acc-x")],
    });
    await press(run.action("enable-sandbox-login-sync", run.card()));
    assert.deepEqual(run.daemon.updated, [
      { id: "sbx-1", body: { extra_config_json: '{"type":"large","note":"mine","sync_cli_logins":true}' } },
    ]);
  });

  it("shows a refusal on the card and claims nothing", async () => {
    const run = await openSection({
      detect: found,
      missions: [codexCaptain()],
      accounts: [hostOnly("codex", "acc-x")],
    });
    run.daemon.refuse = new CaptainApiError("E_FORBIDDEN", "Only an administrator can do that.", "", 403);
    await press(run.action("enable-sandbox-login-sync", run.card()));
    assert.match(run.card().textContent, /Only an administrator can do that\./);
    assert.deepEqual(run.saved, []);
    assert.equal(run.card().querySelector("[data-sandbox-cli-logins]"), null);
    assert.equal(
      run.action("enable-sandbox-login-sync", run.card())?.textContent,
      "Enable CLI login sync on boat.dev",
    );
  });

  it("offers no switch where the daemon found no login to copy", async () => {
    // why: turning the copy on for a login that is not there would read as a fix and sign no agent in
    const run = await openSection({
      detect: hostWith(true),
      missions: [codexCaptain()],
      accounts: [hostOnly("codex", "acc-x")],
    });
    const note = run.card().querySelector("[data-sandbox-accounts]");
    assert.ok(note);
    assert.equal(run.action("enable-sandbox-login-sync", note), null);
    assert.match(note.textContent, /Run its agents on this machine, or use a VM image where codex is already signed in\./);
  });

  it("keeps a sign-in through a daemon marked as one, on a profile that copies logins", async () => {
    const reason = "Antigravity (agy) uses a local daemon and cannot be synced as a standalone auth file.";
    const fix = "Run this agent on this machine, or use a VM image where `agy` is already signed in.";
    const run = await openSection({
      detect: {
        ...found,
        cli_logins: {
          ...found.cli_logins,
          gemini: {
            available: false,
            syncable: false,
            state: "local_daemon_only",
            reason,
            fix,
            accounts: [{ account_id: "acc-g", state: "local_daemon_only", reason, fix }],
          },
        },
      },
      profiles: [makeProfile({ extra_config_json: '{"sync_cli_logins":true}' })],
      missions: [
        makeMission("m-1", { captain_name: "Nova", captain_provider: "gemini", sandbox_profile_id: "sbx-1" }),
      ],
      accounts: [hostOnly("gemini", "acc-g")],
    });
    const line = run.card().querySelector('[data-sandbox-account="gemini"]');
    assert.equal(line?.getAttribute("data-state"), "local_daemon");
    assert.equal(line?.textContent, "✗ Gemini Antigravity (agy): local daemon on this machine only");
    assert.equal(run.action("enable-sandbox-login-sync", run.card()), null);
    assert.equal(run.card().querySelector("[data-sandbox-login-on]"), null, "nothing of Gemini's is copied");
  });
});

describe("a request from a room to edit one profile", () => {
  it("opens that profile's dialog and reports the request as handled", async () => {
    let handled = 0;
    const run = await openSection({
      profiles: [makeProfile({ callback_url: "" })],
      editRequest: { profileId: "sbx-1", focusInputId: "sbx-callback" },
      onEditRequestHandled: () => {
        handled += 1;
      },
    });
    assert.ok(run.host.querySelector('[data-sandbox-profile-form="edit"]'), "the edit dialog is open");
    assert.equal(handled, 1);
  });

  it("waits for the profiles when the request arrives before them", async () => {
    let handled = 0;
    const run = await openSection({
      profiles: [],
      loaded: false,
      editRequest: { profileId: "sbx-1" },
      onEditRequestHandled: () => {
        handled += 1;
      },
    });
    assert.equal(run.host.querySelector('[data-sandbox-profile-form="edit"]'), null);
    assert.equal(handled, 0);
    await run.update({ profiles: [makeProfile()], loaded: true });
    assert.ok(run.host.querySelector('[data-sandbox-profile-form="edit"]'));
    assert.equal(handled, 1);
  });
});
