import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { ComponentProps } from "react";
import type {
  CreateSandboxProfileRequest,
  ProbeSandboxPreviewRequest,
  Project,
  ProviderAccount,
  SandboxDetectResponse,
  SandboxKind,
  SandboxKindInfo,
  SandboxProbePreviewResponse,
  SandboxProfile,
  SandboxProviderDetection,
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
import { makeMission } from "./helpers/fixtures";

// why: React looks at the document once, as it loads, so the test document has to be in place first
const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { CaptainApiError } = await import("../src/api/client");
const { SandboxConnectModal } = await import("../src/components/SandboxConnectModal");
const { SandboxProviderGallery } = await import("../src/components/SandboxProviderGallery");
const { SettingsSandboxesSection } = await import("../src/components/SettingsSandboxesSection");
const { SANDBOX_KINDS, sandboxCapabilitiesForKind } = await import("../src/utils/sandboxes");

type ModalProps = ComponentProps<typeof SandboxConnectModal>;
type SectionProps = ComponentProps<typeof SettingsSandboxesSection>;

const NOW = 1_800_000_000;
const PROBE_OK = "boat is reachable and accepted the API key.";
const REFUSED = 'Checking the boat API key failed: boat answered HTTP 401: {"error":"invalid api key"}';
const REFUSED_HINT =
  "Nothing was saved. Check the API key (`boat api-key create helmroom` makes one) and the API address, then try again.";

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

/** A host that has the boat key in its environment, the boxd CLI installed and one custom driver on its PATH. */
const READY_HOST: SandboxDetectResponse = {
  providers: [
    detection("boat", { auth_env_present: true }),
    detection("boxd", { cli_installed: true }),
    detection("e2b"),
    detection("daytona"),
    detection("fly_sprites"),
    detection("rackbay"),
    detection("custom_cli", { discovered_clis: ["helmroom-sandbox-acme"] }),
  ],
};

/** A host with nothing set up for any provider. */
const BARE_HOST: SandboxDetectResponse = {
  providers: SANDBOX_KINDS.filter((kind) => kind !== "local").map((kind) => detection(kind)),
};

function makeProfile(overrides: Partial<SandboxProfile> = {}): SandboxProfile {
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

/** What a test daemon was asked, and how it answers the next request. */
interface Daemon {
  readonly created: CreateSandboxProfileRequest[];
  readonly updated: { readonly id: string; readonly body: UpdateSandboxProfileRequest }[];
  readonly previews: ProbeSandboxPreviewRequest[];
  detectCalls: number;
  detect: SandboxDetectResponse;
  /** Thrown by the next create instead of saving, as a daemon does when the provider refuses. */
  refuseCreate: Error | null;
  preview: SandboxProbePreviewResponse;
}

function previewAnswer(ok: boolean, detail: string): SandboxProbePreviewResponse {
  return { ok, detail, kind: "boat", version: "", capabilities: sandboxCapabilitiesForKind("boat") };
}

function makeDaemon(detect: SandboxDetectResponse = READY_HOST): Daemon {
  return {
    created: [],
    updated: [],
    previews: [],
    detectCalls: 0,
    detect,
    refuseCreate: null,
    preview: previewAnswer(true, PROBE_OK),
  };
}

function clientFor(daemon: Daemon): ModalProps["client"] {
  const fake = {
    async detectSandboxProviders(): Promise<SandboxDetectResponse> {
      daemon.detectCalls += 1;
      return daemon.detect;
    },
    async createSandboxProfile(body: CreateSandboxProfileRequest): Promise<SandboxProfile> {
      daemon.created.push(body);
      if (daemon.refuseCreate) {
        throw daemon.refuseCreate;
      }
      const tested = body.verify_on_create === true;
      return makeProfile({
        id: `sbx-new-${daemon.created.length}`,
        name: body.name,
        kind: body.kind,
        has_secret: Boolean(body.secret_value),
        extra_config_json: body.extra_config_json ?? "",
        last_probe_ok: tested ? true : null,
        last_probe_detail: tested ? PROBE_OK : "",
        last_probed_at: tested ? NOW : null,
      });
    },
    async updateSandboxProfile(id: string, body: UpdateSandboxProfileRequest): Promise<SandboxProfile> {
      daemon.updated.push({ id, body });
      return makeProfile({ id });
    },
    async probeSandboxPreview(body: ProbeSandboxPreviewRequest): Promise<SandboxProbePreviewResponse> {
      daemon.previews.push(body);
      return daemon.preview;
    },
  };
  return fake as unknown as ModalProps["client"];
}

// why: a dialog left mounted by a failed test keeps its listeners, and the page under it keeps a timer running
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

/** Puts an element on the page. `redraw` draws it again in the same place, as a parent does with new props. */
async function mountLive(
  element: Drawn,
): Promise<{ readonly host: FakeElement; readonly redraw: (next: Drawn) => Promise<void> }> {
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);
  await act(async () => {
    root.render(element);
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
    redraw: async (next) => {
      await act(async () => {
        root.render(next);
      });
      await settle();
    },
  };
}

async function mount(element: Drawn): Promise<FakeElement> {
  return (await mountLive(element)).host;
}

/**
 * Presses a button the way a person does. A browser sends a form when its submit button is pressed, and the
 * test document has no such built-in behaviour, so that step is done here.
 */
async function press(el: FakeElement | null): Promise<void> {
  assert.ok(el instanceof FakeElement, "the control to press is on screen");
  assert.equal(el.disabled, false, "the control to press is not disabled");
  await act(async () => {
    el.click();
    if (el.getAttribute("type") === "submit") {
      el.closest("form")?.dispatchEvent(new FakeEvent("submit"));
    }
  });
  await settle();
}

async function type(box: FakeElement | null, text: string): Promise<void> {
  assert.ok(box instanceof FakeTextControl, "the box to type in is on screen");
  await act(async () => {
    userInput(box, text, "insertText", text);
  });
}

async function choose(list: FakeElement | null, value: string): Promise<void> {
  assert.ok(list instanceof FakeSelectElement, "the list to choose from is on screen");
  await act(async () => {
    userSelect(list, value);
  });
}

/** The boxes a person would have to fill in: everything typed into, whatever its kind. */
function typedInputs(host: FakeElement): FakeElement[] {
  return host.querySelectorAll("input, textarea, select");
}

// why: a page element is never handed to assert.equal here. Left to itself, Node prints both values in full
// when such a check fails, and one element carries the whole page and React's own records with it: such a run
// once took all the memory of the machine instead of failing. `short-assert.mjs` now keeps that failure to one
// line in every test file. The two checks below compare a few words and a yes or no, and say which element.

/** A few words that name an element, for a failed check to print. */
function nameOf(el: FakeElement | null | undefined): string {
  if (!el) {
    return "nothing";
  }
  const id = el.getAttribute("id");
  const action = el.getAttribute("data-action");
  if (id) {
    return `#${id}`;
  }
  return action ? `[data-action="${action}"]` : `<${el.localName} class="${el.className}">`;
}

/** Checks that the keyboard is on this element. */
function assertFocused(el: FakeElement | null | undefined, message?: string): void {
  assert.ok(el, "the element that should have the keyboard is on screen");
  assert.equal(nameOf(win.document.activeElement), nameOf(el), message);
  assert.ok(win.document.activeElement === el, message ?? "the keyboard is on that very element");
}

/** Checks that nothing inside `root` matches the selector. */
function assertAbsent(root: FakeElement | null | undefined, selector: string, message?: string): void {
  assert.ok(root, "the place to look in is on screen");
  assert.equal(root.querySelectorAll(selector).length, 0, message ?? `${selector} is not on screen`);
}

interface ModalRun {
  readonly host: FakeElement;
  readonly daemon: Daemon;
  readonly saved: { count: number };
  readonly closed: { count: number };
  readonly assignedProjects: [string, string | null][];
  readonly assignedCaptains: [string, string | null][];
  readonly openedAccounts: { count: number };
  readonly action: (name: string) => FakeElement | null;
  readonly step: () => string | null;
  readonly title: () => string;
  /** Opens More options, and the raw driver settings inside it when asked. */
  readonly openMore: (withJson?: boolean) => Promise<void>;
  /** Hands the dialog other props, as the page does when its list is read again. */
  readonly update: (over: Partial<ModalProps>) => Promise<void>;
}

async function openModal(over: Partial<ModalProps> = {}, daemon = makeDaemon()): Promise<ModalRun> {
  const saved = { count: 0 };
  const closed = { count: 0 };
  const openedAccounts = { count: 0 };
  const assignedProjects: [string, string | null][] = [];
  const assignedCaptains: [string, string | null][] = [];
  const props: ModalProps = {
    editing: null,
    initialKind: null,
    kinds: KINDS,
    profiles: [],
    detect: daemon.detect,
    client: clientFor(daemon),
    projects: [],
    missions: [],
    accounts: [],
    onClose: () => {
      closed.count += 1;
    },
    onSaved: () => {
      saved.count += 1;
    },
    onAssignProject: async (projectId, profileId) => {
      assignedProjects.push([projectId, profileId]);
    },
    onAssignCaptain: async (missionId, profileId) => {
      assignedCaptains.push([missionId, profileId]);
    },
    onOpenAccounts: () => {
      openedAccounts.count += 1;
    },
    ...over,
  };
  const { host, redraw } = await mountLive(createElement(SandboxConnectModal, props));
  const toggle = (id: string) =>
    host.querySelector(`[data-sandbox-disclosure="${id}"] .sbx-advanced-toggle`);
  return {
    host,
    daemon,
    saved,
    closed,
    assignedProjects,
    assignedCaptains,
    openedAccounts,
    action: (name) => host.querySelector(`[data-action="${name}"]`),
    step: () => {
      if (host.querySelector("[data-sandbox-connected]")) {
        return "connected";
      }
      return host.querySelector("[data-sandbox-step]")?.getAttribute("data-sandbox-step") ?? null;
    },
    title: () => host.querySelector(".modal-title")?.textContent ?? "",
    openMore: async (withJson = false) => {
      if (toggle("sbx-more")?.getAttribute("aria-expanded") !== "true") {
        await press(toggle("sbx-more"));
      }
      if (withJson && toggle("sbx-advanced-json")?.getAttribute("aria-expanded") !== "true") {
        await press(toggle("sbx-advanced-json"));
      }
    },
    update: (next) => redraw(createElement(SandboxConnectModal, { ...props, ...next })),
  };
}

describe("the provider gallery on screen", () => {
  async function openGallery(detect: SandboxDetectResponse | null) {
    const chosen: SandboxKind[] = [];
    const host = await mount(
      createElement(SandboxProviderGallery, {
        kinds: KINDS,
        detect,
        onChoose: (kind: SandboxKind) => {
          chosen.push(kind);
        },
      }),
    );
    return { host, chosen, card: (kind: SandboxKind) => host.querySelector(`[data-sandbox-provider="${kind}"]`) };
  }

  it("offers six providers and two side options as buttons, with no drop-down list", async () => {
    const { host } = await openGallery(READY_HOST);
    assert.deepEqual(
      host.querySelectorAll(".sbx-provider-card").map((el) => el.getAttribute("data-sandbox-provider")),
      ["boat", "boxd", "e2b", "daytona", "fly_sprites", "rackbay"],
    );
    assert.deepEqual(
      host.querySelectorAll(".sbx-utility-card").map((el) => el.getAttribute("data-sandbox-provider")),
      ["custom_cli", "local"],
    );
    assert.equal(host.querySelectorAll("select").length, 0);
    for (const card of host.querySelectorAll("[data-sandbox-provider]")) {
      assert.equal(card.localName, "button");
      assert.ok(card.querySelector("svg"), "every provider has its own icon");
    }
  });

  it("says what each card is and what the provider can do", async () => {
    const { card } = await openGallery(READY_HOST);
    const boat = card("boat");
    assert.ok(boat);
    assert.equal(boat.querySelector(".sbx-provider-title")?.textContent, "boat.dev");
    assert.equal(
      boat.querySelector(".sbx-provider-tagline")?.textContent,
      "Ubuntu MicroVMs with fast resume, fork & preview URLs.",
    );
    assert.deepEqual(
      boat.querySelectorAll(".sbx-cap").map((el) => el.textContent),
      ["Pause", "Fork", "Ports", "Desktop"],
    );
    // why: a command inside a tagline is shown as code, and its backticks never reach the screen
    const boxdLine = card("boxd")?.querySelector(".sbx-provider-tagline");
    assert.equal(boxdLine?.textContent, "Cloud MicroVMs via your local boxd CLI.");
    assert.equal(boxdLine?.querySelector("code")?.textContent, "boxd");
    assert.equal(
      card("local")?.querySelector(".sbx-utility-sub")?.textContent,
      "Run specific agents on this machine instead of a project sandbox.",
    );
  });

  it("marks what the host already has, and says what the others need", async () => {
    const { card } = await openGallery(READY_HOST);
    assert.equal(card("boat")?.querySelector(".sbx-ready-badge")?.textContent, "BOAT_API_KEY ready");
    assert.equal(card("boxd")?.querySelector(".sbx-ready-badge")?.textContent, "boxd CLI ready");
    assert.equal(card("custom_cli")?.querySelector(".sbx-ready-badge")?.textContent, "1 driver found");
    assertAbsent(card("e2b"), ".sbx-ready-badge");
    assert.equal(card("e2b")?.querySelector(".sbx-provider-need")?.textContent, "Needs an API key");
    assert.equal(
      card("rackbay")?.querySelector(".sbx-provider-need")?.textContent,
      "Needs your rack URL and token",
    );
  });

  it("claims nothing is ready while the host has not been looked at", async () => {
    const { host, card } = await openGallery(null);
    assert.equal(host.querySelectorAll(".sbx-ready-badge").length, 0);
    assert.equal(card("boat")?.querySelector(".sbx-provider-need")?.textContent, "Needs an API key");
  });

  it("hands the chosen provider to the page", async () => {
    const { chosen, card } = await openGallery(READY_HOST);
    await press(card("daytona"));
    await press(card("local"));
    assert.deepEqual(chosen, ["daytona", "local"]);
  });
});

describe("the Sandboxes page before any profile exists", () => {
  async function openSection(over: Partial<SectionProps> = {}, daemon = makeDaemon()) {
    const props: SectionProps = {
      client: clientFor(daemon),
      profiles: [],
      kinds: KINDS,
      instances: [],
      projects: [],
      missions: [],
      workersByMission: new Map(),
      loadError: null,
      loaded: true,
      onRefresh: async () => {},
      accounts: [],
      onAssignProject: async () => {},
      onAssignCaptain: async () => {},
      ...over,
    };
    const host = await mount(createElement(SettingsSandboxesSection, props));
    return { host, daemon };
  }

  it("shows the provider gallery on the page itself", async () => {
    const { host, daemon } = await openSection();
    const start = host.querySelector("[data-sandbox-start]");
    assert.ok(start, "the gallery stands where the profiles will be");
    assert.equal(start.querySelectorAll(".sbx-provider-card").length, 6);
    assert.equal(start.querySelectorAll(".sbx-utility-card").length, 2);
    assert.equal(daemon.detectCalls, 1, "the host is looked at once");
    assert.equal(
      start.querySelector('[data-sandbox-provider="boat"] .sbx-ready-badge')?.textContent,
      "BOAT_API_KEY ready",
    );
    assertAbsent(host, "[data-sandbox-step]", "no dialog is open yet");
  });

  it("opens straight on the chosen provider, skipping the chooser", async () => {
    const { host } = await openSection();
    await press(host.querySelector('[data-sandbox-start] [data-sandbox-provider="boat"]'));
    assert.equal(host.querySelector(".modal-title")?.textContent, "Connect boat.dev");
    assert.equal(
      host.querySelector("[data-sandbox-step]")?.getAttribute("data-sandbox-step"),
      "connect",
    );
  });

  it("starts at the chooser from the Connect Provider button once a profile exists", async () => {
    const { host } = await openSection({ profiles: [makeProfile()] });
    assertAbsent(host, "[data-sandbox-start]");
    const add = host.querySelector('[data-action="add-sandbox-profile"]');
    assert.equal(add?.textContent, "+ Connect Provider");
    await press(add);
    assert.equal(host.querySelector(".modal-title")?.textContent, "Choose a provider");
    assert.equal(
      host.querySelector("[data-sandbox-step]")?.getAttribute("data-sandbox-step"),
      "choose",
    );
    assert.equal(host.querySelectorAll("select").length, 0);
  });

  it("still offers the gallery when the host could not be looked at", async () => {
    const daemon = makeDaemon();
    const client = clientFor(daemon) as unknown as Record<string, unknown>;
    client["detectSandboxProviders"] = async () => {
      throw new CaptainApiError("E_NOT_FOUND", "No such route.", "", 404);
    };
    const { host } = await openSection({ client: client as unknown as SectionProps["client"] });
    const start = host.querySelector("[data-sandbox-start]");
    assert.ok(start);
    assert.equal(start.querySelectorAll(".sbx-provider-card").length, 6);
    assert.equal(start.querySelectorAll(".sbx-ready-badge").length, 0);
  });
});

describe("connecting a provider", () => {
  it("walks from the chooser to a provider and back", async () => {
    const run = await openModal();
    assert.equal(run.step(), "choose");
    assert.equal(run.title(), "Choose a provider");

    await press(run.host.querySelector('[data-sandbox-provider="rackbay"]'));
    assert.equal(run.step(), "connect");
    assert.equal(run.title(), "Connect Rackbay");

    await press(run.action("sandbox-providers"));
    assert.equal(run.step(), "choose");

    await press(run.host.querySelector('[data-sandbox-provider="custom_cli"]'));
    assert.equal(run.title(), "Connect a custom CLI driver");
    await press(run.action("sandbox-providers"));
    await press(run.host.querySelector('[data-sandbox-provider="local"]'));
    assert.equal(run.title(), "Add a local host opt-out");
    assert.equal(run.action("save-sandbox-profile")?.textContent, "Add profile");
    assertAbsent(
      run.host,
      '[data-action="save-sandbox-profile-untested"]',
      "a local profile has nothing to test",
    );
  });

  it("asks for nothing when the host already has the key", async () => {
    const run = await openModal({ initialKind: "boat" });
    assert.equal(run.title(), "Connect boat.dev");
    assert.equal(typedInputs(run.host).length, 0, "no box to fill in");
    assert.equal(
      run.host.querySelector('[data-sandbox-secret="env"] .sbx-cred-text')?.textContent,
      "Using BOAT_API_KEY from daemon environment",
    );
    assert.deepEqual(
      run.host.querySelectorAll("[data-sandbox-size]").map((el) => el.getAttribute("data-sandbox-size")),
      ["small", "default", "large", "xlarge"],
    );
    assert.equal(
      run.host.querySelector('[data-sandbox-size="default"]')?.getAttribute("aria-pressed"),
      "true",
    );
    assert.equal(run.action("save-sandbox-profile")?.textContent, "Test & Connect");
    assert.equal(run.action("save-sandbox-profile-untested")?.textContent, "Save without testing");

    await press(run.action("save-sandbox-profile"));
    assert.deepEqual(run.daemon.created, [
      {
        name: "boat.dev",
        kind: "boat",
        topology: "shared_captain",
        network_isolated: false,
        extra_config_json: '{"type":"default"}',
        enabled: true,
        is_default: false,
        verify_on_create: true,
      },
    ]);
    assert.equal(run.step(), "connected");
    assert.equal(run.title(), "Connected!");
    const hero = run.host.querySelector('[data-sandbox-connected="verified"]');
    assert.equal(hero?.querySelector(".sbx-connected-title")?.textContent, "Connected to boat.dev");
    assert.equal(hero?.querySelector(".sbx-connected-detail")?.textContent, PROBE_OK);
    assert.equal(run.saved.count, 1, "the page reads its list again");
  });

  it("sends the size and auto-stop a person picked", async () => {
    const run = await openModal({ initialKind: "boat" });
    await press(run.host.querySelector('[data-sandbox-size="large"]'));
    await press(run.host.querySelector('[data-sandbox-pills="sbx-ttl"] [data-sandbox-choice="14400"]'));
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.created.length, 1);
    assert.equal(run.daemon.created[0]?.extra_config_json, '{"type":"large"}');
    assert.equal(run.daemon.created[0]?.ttl_secs, 14_400);
  });

  it("asks for one key when the host has none, and sends it with the test", async () => {
    const run = await openModal({ initialKind: "boat" }, makeDaemon(BARE_HOST));
    const boxes = typedInputs(run.host);
    assert.equal(boxes.length, 1, "the key is the only box");
    const key = run.host.querySelector("#sbx-secret");
    assert.equal(key?.getAttribute("type"), "password");
    assert.equal(key?.getAttribute("placeholder"), "boat_...");
    assertFocused(key, "the one box already has the cursor");

    await type(key, "boat_live_key");
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.created.length, 1);
    assert.equal(run.daemon.created[0]?.secret_value, "boat_live_key");
    assert.equal(run.daemon.created[0]?.verify_on_create, true);
    assert.equal(run.step(), "connected");
  });

  it("does not ask the provider anything while the key is missing", async () => {
    const run = await openModal({ initialKind: "boat" }, makeDaemon(BARE_HOST));
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.created.length, 0);
    assert.equal(run.step(), "connect");
    assert.ok(
      run.host.querySelector(".sbx-foot [role=alert]")?.textContent.includes("Fix the marked fields"),
    );
    assertFocused(run.host.querySelector("#sbx-secret"));
  });

  it("keeps the form and shows the provider's own answer when the connection is refused", async () => {
    const run = await openModal({ initialKind: "boat" });
    run.daemon.refuseCreate = new CaptainApiError("E_PROVIDER_UNAVAILABLE", REFUSED, REFUSED_HINT, 422);
    await press(run.action("save-sandbox-profile"));

    assert.equal(run.step(), "connect", "the form stays");
    // why: a request that gave up waiting may still have saved the profile, so the page reads its list before the next try
    assert.equal(run.saved.count, 1);
    const foot = run.host.querySelector(".sbx-foot");
    assert.ok(foot, "the answer and the buttons share the foot of the dialog");
    const alert = foot.querySelector(".sbx-error");
    assert.ok(alert);
    assert.equal(alert.getAttribute("role"), "alert");
    assert.equal(alert.childNodes[0]?.textContent, REFUSED);
    const hint = alert.querySelector(".sbx-error-hint");
    assert.equal(hint?.textContent, REFUSED_HINT.replaceAll("`", ""));
    assert.equal(hint?.querySelector("code")?.textContent, "boat api-key create helmroom");
    // why: the answer stands right above the buttons, so it is read before the next press
    const order = foot.children.map((el) => el.className);
    assert.ok(order.indexOf(alert.className) < order.findIndex((name) => name.includes("sbx-actions")));

    // A second try that the provider accepts goes through.
    run.daemon.refuseCreate = null;
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.created.length, 2);
    assert.equal(run.step(), "connected");
    assert.equal(run.saved.count, 2);
  });

  it("clears a refusal as soon as the form changes", async () => {
    const run = await openModal({ initialKind: "boat" });
    run.daemon.refuseCreate = new CaptainApiError("E_PROVIDER_UNAVAILABLE", REFUSED, REFUSED_HINT, 422);
    await press(run.action("save-sandbox-profile"));
    assert.ok(run.host.querySelector(".sbx-foot .sbx-error"));
    await press(run.host.querySelector('[data-sandbox-size="small"]'));
    assertAbsent(run.host, ".sbx-foot .sbx-error");
  });

  it("saves without a test when asked, and says it was not tested", async () => {
    const run = await openModal({ initialKind: "e2b" }, makeDaemon(BARE_HOST));
    await press(run.action("save-sandbox-profile-untested"));
    assert.equal(run.daemon.created.length, 1);
    assert.equal(run.daemon.created[0]?.name, "E2B");
    assert.equal("verify_on_create" in (run.daemon.created[0] ?? {}), false);
    assert.equal(run.title(), "Profile saved");
    const hero = run.host.querySelector('[data-sandbox-connected="saved"]');
    assert.equal(hero?.querySelector(".sbx-connected-title")?.textContent, "E2B profile saved");
    assert.ok(hero?.querySelector(".sbx-connected-detail")?.textContent.includes("not tested"));
  });

  it("numbers a second profile of the same provider", async () => {
    const run = await openModal({ initialKind: "boat", profiles: [makeProfile()] });
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.created[0]?.name, "boat.dev 2");
    assert.equal(run.host.querySelector(".modal-subtitle")?.textContent, "Saved as boat.dev 2");
  });

  it("keeps every setup form free of JSON, and tucks the profile name under More options", async () => {
    for (const kind of SANDBOX_KINDS) {
      const run = await openModal({ initialKind: kind });
      assert.equal(run.host.querySelectorAll("textarea").length, 0, `${kind}: no JSON box`);
      assert.equal(run.host.querySelectorAll("select").length, 0, `${kind}: no drop-down list`);
      if (kind === "local") {
        assert.ok(run.host.querySelector("#sbx-name"), "a local profile is only a name");
        continue;
      }
      assertAbsent(run.host, "#sbx-name", `${kind}: the name is not asked up front`);
      await press(run.host.querySelector('[data-sandbox-disclosure="sbx-more"] .sbx-advanced-toggle'));
      assert.ok(run.host.querySelector("#sbx-name"), `${kind}: the name can still be changed`);
      assert.equal(run.host.querySelectorAll("textarea").length, 0, `${kind}: still no JSON box`);
      assertAbsent(
        run.host,
        '[data-sandbox-disclosure="sbx-advanced-json"]',
        `${kind}: raw JSON is for editing only`,
      );
    }
  });

  it("shows what the host has for boxd instead of asking for a token", async () => {
    const found = await openModal({ initialKind: "boxd" });
    assert.equal(
      found.host.querySelector('[data-sandbox-cli="found"]')?.textContent,
      "boxd CLI detected — uses your local boxd sign-in",
    );
    assertAbsent(found.host, "#sbx-secret");

    const missing = await openModal({ initialKind: "boxd" }, makeDaemon(BARE_HOST));
    assert.ok(
      missing.host
        .querySelector('[data-sandbox-cli="missing"]')
        ?.textContent.startsWith("boxd CLI not found on PATH"),
    );
    assert.ok(missing.host.querySelector("#sbx-secret"), "a token can be pasted instead");
  });

  it("says a profile was only saved when the daemon did not test it", async () => {
    // A daemon from before the check does not know the flag and saves the profile as it came.
    const daemon = makeDaemon();
    const client = clientFor(daemon) as unknown as Record<string, unknown>;
    client["createSandboxProfile"] = async (body: CreateSandboxProfileRequest) => {
      daemon.created.push(body);
      return makeProfile({ id: "sbx-old", name: body.name, kind: body.kind });
    };
    const run = await openModal(
      { initialKind: "boat", client: client as unknown as ModalProps["client"] },
      daemon,
    );
    await press(run.action("save-sandbox-profile"));
    assert.equal(daemon.created[0]?.verify_on_create, true, "the test was asked for");
    assert.equal(run.title(), "Profile saved");
    assertAbsent(run.host, '[data-sandbox-connected="verified"]');
    assert.ok(
      run.host
        .querySelector('[data-sandbox-connected="saved"] .sbx-connected-detail')
        ?.textContent.includes("not tested"),
    );
  });

  it("drops a mistake from a test once the profile is saved without one", async () => {
    const run = await openModal({ initialKind: "boat" }, makeDaemon(BARE_HOST));
    await press(run.action("save-sandbox-profile"));
    assert.ok(run.host.querySelector("[data-sandbox-secret] .sbx-field-error"), "a test needs the key");

    // Saving without a test needs no key. The daemon refuses for another reason: the name is taken.
    const taken = "A sandbox profile named 'boat.dev' already exists.";
    run.daemon.refuseCreate = new CaptainApiError("E_CONFLICT", taken, "", 409);
    await press(run.action("save-sandbox-profile-untested"));
    assert.equal(run.daemon.created.length, 1);
    assert.deepEqual(
      run.host.querySelectorAll(".sbx-foot [role=alert]").map((el) => el.textContent),
      [taken],
      "only the daemon's answer is left",
    );
    assertAbsent(run.host, "[data-sandbox-secret] .sbx-field-error");
    // why: a new profile collides with another only by its name, and that box is under More options
    const name = run.host.querySelector("#sbx-name");
    assert.ok(name, "More options opened on the name");
    assertFocused(name);
  });

  it("moves the keyboard into the dialog when a step has nothing to type in", async () => {
    const run = await openModal();
    const dialog = run.host.querySelector(".sbx-dialog");
    assert.ok(dialog);
    assertFocused(dialog, "the chooser");

    const card = run.host.querySelector('[data-sandbox-provider="boat"]');
    card?.focus();
    await press(card);
    assert.equal(typedInputs(run.host).length, 0);
    assertFocused(dialog, "a form with no box to fill in");

    const back = run.action("sandbox-providers");
    back?.focus();
    await press(back);
    assertFocused(dialog, "back at the chooser");

    const edit = await openModal({ editing: makeProfile(), profiles: [makeProfile()] });
    assertFocused(edit.host.querySelector(".sbx-dialog"), "an edit");
  });

  it("has a control under More options for every size and time a provider is told, and for no other", async () => {
    const seen = async (kind: SandboxKind) => {
      const run = await openModal({ initialKind: kind });
      await run.openMore();
      return {
        run,
        controls: [
          ["image", "#sbx-image"],
          ["vcpu", "#sbx-vcpu"],
          ["memory", "#sbx-memory"],
          ["disk", "#sbx-disk"],
          ["idle", '[data-sandbox-pills="sbx-idle"]'],
          ["ttl", '[data-sandbox-pills="sbx-ttl"]'],
        ]
          .filter(([, selector]) => run.host.querySelector(selector ?? "") !== null)
          .map(([name]) => name),
      };
    };
    const all = ["image", "vcpu", "memory", "disk", "idle", "ttl"];
    assert.deepEqual((await seen("rackbay")).controls, all);
    assert.deepEqual((await seen("daytona")).controls, all);
    assert.deepEqual((await seen("custom_cli")).controls, all);
    assert.deepEqual((await seen("boxd")).controls, ["image", "vcpu", "memory", "idle", "ttl"]);
    assert.deepEqual((await seen("e2b")).controls, ["image", "vcpu", "memory", "idle", "ttl"]);
    // why: a boat size is one of four cards, so it has no vCPU or memory box
    assert.deepEqual((await seen("boat")).controls, ["image", "ttl"]);
    assert.equal((await seen("boat")).run.host.querySelectorAll("[data-sandbox-size]").length, 4);

    // A sprite takes an image, a size and an idle time only from a profile held to Sprites 2.
    const sprites = await seen("fly_sprites");
    assert.deepEqual(sprites.controls, []);
    await press(
      sprites.run.host.querySelector('[data-sandbox-pills="sbx-api-version"] [data-sandbox-choice="2"]'),
    );
    for (const selector of ["#sbx-image", "#sbx-vcpu", "#sbx-memory", "#sbx-disk", '[data-sandbox-pills="sbx-idle"]']) {
      assert.ok(sprites.run.host.querySelector(selector), selector);
    }
    assertAbsent(sprites.run.host, '[data-sandbox-pills="sbx-ttl"]');
  });

  it("sends the size and times typed under More options", async () => {
    const run = await openModal({ initialKind: "custom_cli" });
    await run.openMore();
    await type(run.host.querySelector("#sbx-vcpu"), "4");
    await type(run.host.querySelector("#sbx-memory"), "8192");
    await type(run.host.querySelector("#sbx-disk"), "40");
    await press(run.host.querySelector('[data-sandbox-pills="sbx-idle"] [data-sandbox-choice="900"]'));
    await press(run.host.querySelector('[data-sandbox-pills="sbx-ttl"] [data-sandbox-choice="86400"]'));
    await press(run.action("save-sandbox-profile"));
    const sent = run.daemon.created[0];
    assert.deepEqual(
      [sent?.default_vcpu, sent?.default_memory_mib, sent?.default_disk_gib, sent?.idle_pause_secs, sent?.ttl_secs],
      [4, 8192, 40, 900, 86_400],
    );
  });

  it("lets an E2B profile pause when idle, and turn that off again", async () => {
    const run = await openModal({ initialKind: "e2b" });
    await run.openMore();
    const idle = () => run.host.querySelector('[data-sandbox-pills="sbx-idle"]');
    assert.equal(idle()?.querySelector('[data-sandbox-choice="none"]')?.textContent, "Off");
    assert.equal(idle()?.querySelector('[data-sandbox-choice="none"]')?.getAttribute("aria-pressed"), "true");
    await press(idle()?.querySelector('[data-sandbox-choice="900"]') ?? null);
    assert.equal(idle()?.querySelector('[data-sandbox-choice="900"]')?.getAttribute("aria-pressed"), "true");
    await press(idle()?.querySelector('[data-sandbox-choice="none"]') ?? null);
    assert.ok(idle(), "the control stays when it is turned off");
    assert.equal(idle()?.querySelector('[data-sandbox-choice="none"]')?.getAttribute("aria-pressed"), "true");
  });

  it("can read the credential from a variable of the person's own, for every provider", async () => {
    for (const kind of SANDBOX_KINDS.filter((k) => k !== "local")) {
      const run = await openModal({ initialKind: kind }, makeDaemon(BARE_HOST));
      await run.openMore();
      assert.ok(run.host.querySelector("#sbx-env"), `${kind}: the variable can be named`);
    }
    const run = await openModal({ initialKind: "e2b" }, makeDaemon(BARE_HOST));
    await run.openMore();
    await type(run.host.querySelector("#sbx-env"), "TEAM_E2B_KEY");
    // why: the host reports only the usual variable, so one of the person's own is taken on trust and the key box turns optional
    assert.ok(run.host.querySelector('label[for="sbx-secret"] .m-opt'));
    assert.ok(run.host.querySelector("[data-sandbox-secret] .m-hint")?.textContent.includes("TEAM_E2B_KEY"));
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.created[0]?.auth_env_var, "TEAM_E2B_KEY");
    assert.equal("secret_value" in (run.daemon.created[0] ?? {}), false);
  });

  it("keeps a space typed in the middle of a guest folder", async () => {
    const run = await openModal({ initialKind: "custom_cli" });
    await run.openMore();
    const folder = () => run.host.querySelector("#sbx-workspace-dir");
    for (const soFar of ["/my", "/my ", "/my f", "/my folder "]) {
      await type(folder(), soFar);
      const box = folder();
      assert.ok(box instanceof FakeTextControl);
      assert.equal(box.value, soFar, "the box shows what was typed");
    }
    await press(run.action("save-sandbox-profile"));
    // why: the setting itself is stored without the spaces around it
    assert.equal(run.daemon.created[0]?.extra_config_json, '{"workspace_dir":"/my folder"}');
  });

  it("offers a discovered driver program as a choice", async () => {
    const run = await openModal({ initialKind: "custom_cli" });
    const chip = run.host.querySelector('[data-sandbox-pills="sbx-driver"] [data-sandbox-choice="helmroom-sandbox-acme"]');
    assert.ok(chip);
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.created[0]?.cli_command, "helmroom-sandbox-acme");
    assert.equal(run.daemon.created[0]?.name, "helmroom-sandbox-acme");
  });
});

describe("after a profile is connected", () => {
  const projects = [makeProject("p-1", "Helmroom"), makeProject("p-2", "Docs")];
  const missions = [makeMission("m-1", { captain_name: "Nova" })];

  async function connected(over: Partial<ModalProps> = {}) {
    const run = await openModal({ initialKind: "boat", projects, missions, ...over });
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.step(), "connected");
    return run;
  }

  it("assigns the new profile to a project, then to a Captain", async () => {
    const run = await connected();
    const list = run.host.querySelector("#sbx-assign-target");
    assert.ok(list instanceof FakeSelectElement);
    assert.deepEqual(
      list.options.map((o) => o.value),
      ["", "project:p-1", "project:p-2", "captain:m-1"],
    );
    assert.equal(run.action("assign-sandbox-profile")?.disabled, true, "nothing is chosen yet");

    await choose(list, "project:p-1");
    await press(run.action("assign-sandbox-profile"));
    assert.deepEqual(run.assignedProjects, [["p-1", "sbx-new-1"]]);
    assert.equal(
      run.host.querySelector("[data-sandbox-assigned]")?.textContent,
      "Assigned to project Helmroom",
    );

    await choose(run.host.querySelector("#sbx-assign-target"), "captain:m-1");
    await press(run.action("assign-sandbox-profile"));
    assert.deepEqual(run.assignedCaptains, [["m-1", "sbx-new-1"]]);
    assert.equal(
      run.host.querySelector("[data-sandbox-assigned]")?.textContent,
      "Assigned to project Helmroom, Captain Nova",
    );

    await press(run.action("sandbox-connect-done"));
    assert.equal(run.closed.count, 1);
  });

  it("says so when an assignment fails, and marks nothing as assigned", async () => {
    const run = await connected({
      onAssignProject: async () => {
        throw new CaptainApiError("E_FORBIDDEN", "Only an administrator can do that.", "", 403);
      },
    });
    await choose(run.host.querySelector("#sbx-assign-target"), "project:p-2");
    await press(run.action("assign-sandbox-profile"));
    assertAbsent(run.host, "[data-sandbox-assigned]");
    assert.ok(
      run.host.querySelector(".sbx-assign .sbx-error")?.textContent.includes("Only an administrator"),
    );
  });

  it("offers a local profile to Captains only", async () => {
    const run = await openModal({ initialKind: "local", projects, missions });
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.created[0]?.kind, "local");
    assert.equal("verify_on_create" in (run.daemon.created[0] ?? {}), false);
    const list = run.host.querySelector("#sbx-assign-target");
    assert.ok(list instanceof FakeSelectElement);
    assert.deepEqual(
      list.options.map((o) => o.value),
      ["", "captain:m-1"],
    );
  });

  it("notes when no connected account can sign in inside a MicroVM", async () => {
    const hostOnly = await connected({ accounts: [makeAccount()] });
    const note = hostOnly.host.querySelector('[data-sandbox-accounts="host_only"]');
    assert.ok(note, "a sign-in kept on this machine does not reach a VM");
    assert.equal(note.getAttribute("role"), "note");
    assert.ok(note.textContent.includes("Plans & Usage"));
    await press(hostOnly.action("open-sandbox-accounts"));
    assert.equal(hostOnly.openedAccounts.count, 1);

    const withKey = await connected({
      accounts: [
        makeAccount(),
        makeAccount({ id: "acc-2", env_var_name: "ANTHROPIC_API_KEY", has_secret: true }),
      ],
    });
    assertAbsent(withKey.host, "[data-sandbox-accounts]");

    const none = await connected({ accounts: [] });
    assertAbsent(none.host, "[data-sandbox-accounts]", "no account, no note");
  });
});

describe("editing a profile", () => {
  const stored = () =>
    makeProfile({
      id: "sbx-7",
      name: "Staging",
      has_secret: true,
      extra_config_json: '{"type":"default","workspace_dir":"/work"}',
      last_probe_ok: true,
      last_probed_at: NOW,
    });

  it("shows the same bespoke form, with raw JSON only on request", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    assert.equal(run.title(), "Edit sandbox profile");
    assert.equal(run.host.querySelector(".modal-subtitle")?.textContent, "Staging · boat.dev");
    const form = run.host.querySelector("[data-sandbox-profile-form]");
    assert.equal(form?.getAttribute("data-sandbox-profile-form"), "edit");
    const name = run.host.querySelector("#sbx-name");
    assert.ok(name instanceof FakeTextControl);
    assert.equal(name.value, "Staging");
    assert.ok(run.host.querySelector('[data-sandbox-secret="stored"]'), "the stored key is never shown");
    assert.equal(run.host.querySelectorAll("[data-sandbox-size]").length, 4);
    assert.equal(run.host.querySelectorAll("textarea").length, 0);

    await press(run.host.querySelector('[data-sandbox-disclosure="sbx-more"] .sbx-advanced-toggle'));
    assert.equal(run.host.querySelectorAll("textarea").length, 0, "More options alone shows no JSON");
    await press(
      run.host.querySelector('[data-sandbox-disclosure="sbx-advanced-json"] .sbx-advanced-toggle'),
    );
    const json = run.host.querySelector("#sbx-extra");
    assert.ok(json instanceof FakeTextControl);
    assert.equal(json.value, '{"type":"default","workspace_dir":"/work"}');
  });

  it("tests unsaved changes against the stored key without saving them", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    await press(run.host.querySelector('[data-sandbox-size="large"]'));
    await press(run.action("test-sandbox-connection"));
    assert.deepEqual(run.daemon.previews, [
      {
        kind: "boat",
        existing_profile_id: "sbx-7",
        extra_config_json: '{"type":"large","workspace_dir":"/work"}',
      },
    ]);
    assert.equal(run.daemon.updated.length, 0, "a test saves nothing");
    const ok = run.host.querySelector('.sbx-foot [data-sandbox-preview="ok"]');
    assert.ok(ok?.textContent.includes("The connection works."));
    assert.ok(ok?.textContent.includes(PROBE_OK));

    run.daemon.preview = previewAnswer(false, "boat answered HTTP 401");
    await press(run.action("test-sandbox-connection"));
    const failed = run.host.querySelector('.sbx-foot [data-sandbox-preview="failed"]');
    assert.ok(failed?.textContent.includes("boat answered HTTP 401"));
    assert.ok(failed?.textContent.includes("Nothing was changed."));
    assert.equal(run.closed.count, 0);
  });

  it("sends only what changed, and keeps the settings it has no control for", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    await press(run.host.querySelector('[data-sandbox-size="xlarge"]'));
    await press(run.action("save-sandbox-profile"));
    assert.deepEqual(run.daemon.updated, [
      { id: "sbx-7", body: { extra_config_json: '{"type":"xlarge","workspace_dir":"/work"}' } },
    ]);
    assert.equal(run.saved.count, 1);
    assert.equal(run.closed.count, 1);
  });

  it("sends nothing at all when nothing changed", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.updated.length, 0);
    assert.equal(run.closed.count, 1);
  });

  it("leaves alone what was changed elsewhere while the dialog was open", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    // Someone else turns the profile off and gives it another auto-stop; the page hands the dialog the new profile.
    const elsewhere = { ...stored(), enabled: false, ttl_secs: 3600 };
    await run.update({ editing: elsewhere, profiles: [elsewhere] });
    await press(run.host.querySelector('[data-sandbox-size="small"]'));
    await press(run.action("save-sandbox-profile"));
    assert.deepEqual(run.daemon.updated, [
      { id: "sbx-7", body: { extra_config_json: '{"type":"small","workspace_dir":"/work"}' } },
    ]);
  });

  it("removes a credential that was stored after the dialog opened", async () => {
    const before = { ...stored(), has_secret: false };
    const run = await openModal({ editing: before, profiles: [before] }, makeDaemon(BARE_HOST));
    await run.update({ editing: stored(), profiles: [stored()] });
    await press(run.action("clear-sandbox-secret"));
    await press(run.action("save-sandbox-profile"));
    assert.deepEqual(run.daemon.updated, [{ id: "sbx-7", body: { secret_value: "" } }]);
  });

  it("shows a mistake in a setting that only the JSON holds", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    await run.openMore(true);
    await type(run.host.querySelector("#sbx-extra"), '{"workspace_dir":"relative"}');
    // The person closes More options again before saving.
    await press(run.host.querySelector('[data-sandbox-disclosure="sbx-more"] .sbx-advanced-toggle'));
    assertAbsent(run.host, "#sbx-extra");

    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.updated.length, 0);
    // why: a boat form has no box for the workspace folder, so the mistake belongs to the JSON
    const json = run.host.querySelector("#sbx-extra");
    assert.ok(json, "More options and the JSON opened again");
    assertFocused(json);
    assert.ok(
      json.closest(".m-field")?.querySelector(".sbx-field-error")?.textContent.startsWith("workspace_dir "),
    );
  });

  it("changes nothing through a control while the JSON is broken, and shows the JSON instead", async () => {
    // The size of this profile comes from its numbers: 8 vCPU and 16 GiB is boat's Large.
    const sized = makeProfile({ id: "sbx-8", default_vcpu: 8, default_memory_mib: 16_384 });
    const run = await openModal({ editing: sized, profiles: [sized] });
    assert.equal(
      run.host.querySelector('[data-sandbox-size="large"]')?.getAttribute("aria-pressed"),
      "true",
    );
    await run.openMore(true);
    await type(run.host.querySelector("#sbx-extra"), '{"workspace_dir":');
    await press(run.host.querySelector('[data-sandbox-size="small"]'));

    const json = run.host.querySelector("#sbx-extra");
    assert.ok(json instanceof FakeTextControl);
    assert.equal(json.value, '{"workspace_dir":', "the text is left as typed");
    assertFocused(json);
    assert.ok(
      json.closest(".m-field")?.querySelector(".sbx-field-error")?.textContent.includes("not valid JSON"),
    );

    // Once the text is put right the numbers are still there, so the size is still Large.
    await type(json, "");
    assert.equal(
      run.host.querySelector('[data-sandbox-size="large"]')?.getAttribute("aria-pressed"),
      "true",
    );
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.updated.length, 0, "nothing was changed");
  });

  it("points at the way back when a test is asked for with the key set to be removed", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] }, makeDaemon(BARE_HOST));
    await press(run.action("clear-sandbox-secret"));
    await press(run.action("test-sandbox-connection"));
    assert.equal(run.daemon.previews.length, 0);
    assert.ok(
      run.host
        .querySelector('[data-sandbox-secret="clear"] .sbx-field-error')
        ?.textContent.startsWith("A test needs a credential. Keep the stored API key"),
    );
    const keep = run.host.querySelector("#sbx-secret");
    assert.equal(keep?.textContent, "Keep stored key");
    assertFocused(keep);
    assert.equal(
      run.host
        .querySelector('[data-sandbox-disclosure="sbx-more"] .sbx-advanced-toggle')
        ?.getAttribute("aria-expanded"),
      "false",
      "More options has nothing to do with it",
    );
  });

  it("keeps a Rackbay core count that was set by hand when its class is chosen again", async () => {
    const rack = makeProfile({
      id: "sbx-9",
      kind: "rackbay",
      name: "Rackbay",
      endpoint_url: "https://rack.internal:7610",
      has_secret: true,
      extra_config_json: '{"cpu":"shared:8"}',
    });
    const run = await openModal({ editing: rack, profiles: [rack] });
    const shared = run.host.querySelector('[data-sandbox-pills="sbx-cpu-class"] [data-sandbox-choice="shared"]');
    assert.equal(shared?.getAttribute("aria-pressed"), "true");
    await press(shared);
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.updated.length, 0);
  });

  it("keeps a typed driver program a box while it is emptied and typed again", async () => {
    const own = makeProfile({
      id: "sbx-10",
      kind: "custom_cli",
      name: "mycloud",
      cli_command: "/opt/bin/helmroom-sandbox-mycloud",
    });
    const run = await openModal({ editing: own, profiles: [own] });
    assert.ok(run.host.querySelector("#sbx-cli") instanceof FakeTextControl);
    await type(run.host.querySelector("#sbx-cli"), "");
    assert.ok(
      run.host.querySelector("#sbx-cli") instanceof FakeTextControl,
      "the box did not turn into the list of found drivers",
    );
    assertAbsent(run.host, '[data-sandbox-pills="sbx-driver"]');
  });

  it("remembers that a boxd token is being replaced when its box moves under More options", async () => {
    const boxd = makeProfile({ id: "sbx-11", kind: "boxd", name: "boxd.sh", has_secret: true });
    const run = await openModal({ editing: boxd, profiles: [boxd] }, makeDaemon(BARE_HOST));
    // With no boxd program on the host the token stands up front.
    await press(run.action("replace-sandbox-secret"));
    assert.ok(run.host.querySelector('[data-sandbox-secret="input"]'));
    await run.openMore();
    // Naming a program of the person's own moves the token under More options.
    await type(run.host.querySelector("#sbx-cli"), "/opt/boxd");
    assert.ok(
      run.host.querySelector('[data-sandbox-disclosure="sbx-more"] [data-sandbox-secret="input"]'),
      "the token box is still a box",
    );
  });

  it("keeps a stored size in view even where the provider is not told it", async () => {
    const boxd = makeProfile({ id: "sbx-12", kind: "boxd", name: "boxd.sh", default_disk_gib: 40 });
    const run = await openModal({ editing: boxd, profiles: [boxd] });
    await run.openMore();
    const disk = run.host.querySelector("#sbx-disk");
    assert.ok(disk instanceof FakeTextControl);
    assert.equal(disk.value, "40");
    assert.equal(
      disk.closest(".m-field")?.querySelector(".m-hint")?.textContent,
      "Not passed on to this provider.",
    );
    // Taking the value out is a change like any other, and the box goes with it.
    await type(disk, "");
    assertAbsent(run.host, "#sbx-disk");
    await press(run.action("save-sandbox-profile"));
    assert.deepEqual(run.daemon.updated, [{ id: "sbx-12", body: { default_disk_gib: null } }]);

    // A sprite takes an image only from a profile held to v2; one that is stored is shown all the same.
    const sprite = makeProfile({
      id: "sbx-13",
      kind: "fly_sprites",
      name: "Fly Sprites",
      has_secret: true,
      default_image: "ubuntu",
    });
    const sprites = await openModal({ editing: sprite, profiles: [sprite] });
    await sprites.openMore();
    const image = sprites.host.querySelector("#sbx-image");
    assert.ok(image instanceof FakeTextControl);
    assert.equal(image.value, "ubuntu");
    assert.ok(
      sprites.host
        .querySelector('[data-sandbox-disclosure="sbx-more"] .sbx-form-lead')
        ?.textContent.includes("only while the profile is held to v2"),
    );
  });

  it("refuses an empty name instead of renaming the profile after its provider", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    await type(run.host.querySelector("#sbx-name"), "");
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.updated.length, 0);
    assert.equal(run.closed.count, 0);
    assertFocused(run.host.querySelector("#sbx-name"));
  });
});
