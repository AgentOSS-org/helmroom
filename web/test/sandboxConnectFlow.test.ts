import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { ComponentProps } from "react";
import type {
  CreateSandboxProfileRequest,
  ProbeSandboxPreviewRequest,
  Project,
  ProviderAccount,
  SandboxCliLogins,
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
const { CaptainApiError, REQUEST_CANCELLED_CODE } = await import("../src/api/client");
const { tabbableElements } = await import("../src/components/Modal");
const { SandboxConnectModal } = await import("../src/components/SandboxConnectModal");
const { SandboxProviderGallery } = await import("../src/components/SandboxProviderGallery");
const { SettingsSandboxesSection } = await import("../src/components/SettingsSandboxesSection");
const { SANDBOX_KINDS, sandboxCapabilitiesForKind } = await import("../src/utils/sandboxes");

type ModalProps = ComponentProps<typeof SandboxConnectModal>;
type SectionProps = ComponentProps<typeof SettingsSandboxesSection>;

const NOW = 1_800_000_000;
const PROBE_OK = "boat is reachable and accepted the API key.";
// A refusal as the daemon words it: a sentence for a person, then the technical line under it.
const REFUSED_LEAD = "boat rejected this API key.";
const REFUSED_DETAIL = "Checking the boat API key failed: HTTP 401 Unauthorized: invalid api key";
const REFUSED = `${REFUSED_LEAD}\n${REFUSED_DETAIL}`;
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
  /** Thrown by the next update instead of saving. */
  refuseUpdate: Error | null;
  /** What an update answers with. While null, it answers with a plain profile of that id. */
  answerUpdate: ((id: string, body: UpdateSandboxProfileRequest) => SandboxProfile) | null;
  preview: SandboxProbePreviewResponse;
  /** Thrown by the next test of unsaved changes instead of an answer, as when the daemon cannot be reached. */
  refusePreview: Error | null;
  /** While set, a create waits for it before it answers, as a slow provider makes it. */
  holdCreate: Promise<void> | null;
  /** While set, an update waits for it before it answers. */
  holdUpdate: Promise<void> | null;
  /** While set, a test of unsaved changes waits for it before it answers. */
  holdPreview: Promise<void> | null;
  /** The cancel signal each test of unsaved changes came with. */
  readonly previewSignals: (AbortSignal | undefined)[];
}

/** A wait a test ends by hand. */
function gate(): { readonly wait: Promise<void>; readonly open: () => void } {
  let open: () => void = () => {};
  const wait = new Promise<void>((resolve) => {
    open = resolve;
  });
  return { wait, open };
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
    refuseUpdate: null,
    answerUpdate: null,
    preview: previewAnswer(true, PROBE_OK),
    refusePreview: null,
    holdCreate: null,
    holdUpdate: null,
    holdPreview: null,
    previewSignals: [],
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
      if (daemon.holdCreate) {
        await daemon.holdCreate;
      }
      if (daemon.refuseCreate) {
        throw daemon.refuseCreate;
      }
      const tested = body.verify_on_create === true;
      return makeProfile({
        id: `sbx-new-${daemon.created.length}`,
        name: body.name,
        kind: body.kind,
        has_secret: Boolean(body.secret_value),
        callback_url: body.callback_url ?? "",
        extra_config_json: body.extra_config_json ?? "",
        last_probe_ok: tested ? true : null,
        last_probe_detail: tested ? PROBE_OK : "",
        last_probed_at: tested ? NOW : null,
      });
    },
    async updateSandboxProfile(id: string, body: UpdateSandboxProfileRequest): Promise<SandboxProfile> {
      daemon.updated.push({ id, body });
      if (daemon.holdUpdate) {
        await daemon.holdUpdate;
      }
      if (daemon.refuseUpdate) {
        throw daemon.refuseUpdate;
      }
      return daemon.answerUpdate ? daemon.answerUpdate(id, body) : makeProfile({ id });
    },
    async probeSandboxPreview(
      body: ProbeSandboxPreviewRequest,
      cancel?: AbortSignal,
    ): Promise<SandboxProbePreviewResponse> {
      daemon.previews.push(body);
      daemon.previewSignals.push(cancel);
      const answer = daemon.preview;
      if (daemon.holdPreview) {
        await daemon.holdPreview;
      }
      // why: the real client answers a request its caller cancelled with this error, never with the daemon's reply
      if (cancel?.aborted) {
        throw new CaptainApiError(REQUEST_CANCELLED_CODE, "The request was cancelled.", "", 0);
      }
      if (daemon.refusePreview) {
        throw daemon.refusePreview;
      }
      return answer;
    },
  };
  return fake as unknown as ModalProps["client"];
}

// The daemon's own words about Antigravity, which keeps its sign-in in a daemon and has no login file.
const AGY_REASON = "Antigravity (agy) uses a local daemon and cannot be synced as a standalone auth file.";
const AGY_FIX = "Run this agent on this machine, or use a VM image where `agy` is already signed in.";

/**
 * A host where the daemon found a Codex login it can copy, for the account `acc-codex`, and where the Gemini
 * account `acc-gemini` signs in through Antigravity. `over` replaces what it found for a provider.
 */
function hostWithLogins(over: SandboxCliLogins = {}): SandboxDetectResponse {
  return {
    ...READY_HOST,
    cli_logins: {
      codex: {
        available: true,
        syncable: true,
        state: "syncable",
        reason: "",
        fix: "",
        accounts: [{ account_id: "acc-codex", state: "syncable", reason: "", fix: "" }],
      },
      gemini: {
        available: false,
        syncable: false,
        state: "local_daemon_only",
        reason: AGY_REASON,
        fix: AGY_FIX,
        accounts: [
          { account_id: "acc-gemini", state: "local_daemon_only", reason: AGY_REASON, fix: AGY_FIX },
        ],
      },
      ...over,
    },
  };
}

/** A daemon that answers an update with the driver settings it was sent, as the real one does. */
function storingDaemon(detect: SandboxDetectResponse, stored: Partial<SandboxProfile> = {}): Daemon {
  const daemon = makeDaemon(detect);
  daemon.answerUpdate = (id, body) =>
    makeProfile({
      ...stored,
      id,
      extra_config_json: body.extra_config_json ?? stored.extra_config_json ?? "",
    });
  return daemon;
}

/** Turns a switch the way a person does: the box changes, and then it says so. */
async function flip(box: FakeElement | null, on: boolean): Promise<void> {
  assert.ok(box instanceof FakeElement, "the switch is on screen");
  (box as unknown as { checked: boolean }).checked = on;
  await press(box);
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

/**
 * Presses a button that has the keyboard, as it has under a finger or a pointer in a browser. The test document
 * leaves the keyboard where it was on a click, so it is put on the button first.
 */
async function pressFocused(el: FakeElement | null | undefined): Promise<void> {
  assert.ok(el instanceof FakeElement, "the control to press is on screen");
  el.focus();
  await press(el);
}

/** Presses a key where the keyboard is. The page hears it the way it hears a real key. */
async function pressKey(key: string): Promise<FakeEvent> {
  const ev = new FakeEvent("keydown", { key });
  await act(async () => {
    (win.document.activeElement ?? win.document.body).dispatchEvent(ev);
  });
  return ev;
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

/** Checks that the keyboard is on a control inside the dialog, and not on the page behind it. */
function assertKeyboardInDialog(host: FakeElement, message?: string): void {
  const dialog = host.querySelector('[role="dialog"]');
  const active = win.document.activeElement;
  assert.ok(dialog, "the dialog is on screen");
  assert.ok(
    active !== null && active !== win.document.body && dialog.contains(active),
    message ?? `the keyboard is inside the dialog, and not on ${nameOf(active)}`,
  );
}

/** Checks that nothing inside `root` matches the selector. */
function assertAbsent(root: FakeElement | null | undefined, selector: string, message?: string): void {
  assert.ok(root, "the place to look in is on screen");
  assert.equal(root.querySelectorAll(selector).length, 0, message ?? `${selector} is not on screen`);
}

interface ModalRun {
  readonly host: FakeElement;
  readonly daemon: Daemon;
  /** The profiles the dialog handed to the page as saved. */
  readonly saved: { count: number; readonly profiles: SandboxProfile[] };
  /** How often the dialog asked the page to read its list again. */
  readonly uncertain: { count: number };
  readonly closed: { count: number };
  readonly assignedProjects: [string, string | null][];
  readonly assignedCaptains: [string, string | null][];
  /** The provider each request to open the accounts named; undefined for none. */
  readonly openedAccounts: { count: number; readonly providers: (string | undefined)[] };
  readonly openedRooms: string[];
  readonly rechecks: { count: number };
  /** Each request to edit a profile: its id and the input to open on. */
  readonly edits: [string, string | undefined][];
  readonly action: (name: string) => FakeElement | null;
  readonly step: () => string | null;
  readonly title: () => string;
  /** Opens More options, and the raw driver settings inside it when asked. */
  readonly openMore: (withJson?: boolean) => Promise<void>;
  /** Hands the dialog other props, as the page does when its list is read again. */
  readonly update: (over: Partial<ModalProps>) => Promise<void>;
}

async function openModal(over: Partial<ModalProps> = {}, daemon = makeDaemon()): Promise<ModalRun> {
  const saved: ModalRun["saved"] = { count: 0, profiles: [] };
  const uncertain = { count: 0 };
  const closed = { count: 0 };
  const openedAccounts: ModalRun["openedAccounts"] = { count: 0, providers: [] };
  const openedRooms: string[] = [];
  const rechecks = { count: 0 };
  const edits: [string, string | undefined][] = [];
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
    onSaved: (profile) => {
      saved.count += 1;
      saved.profiles.push(profile);
    },
    onUncertain: () => {
      uncertain.count += 1;
    },
    onAssignProject: async (projectId, profileId) => {
      assignedProjects.push([projectId, profileId]);
    },
    onAssignCaptain: async (missionId, profileId) => {
      assignedCaptains.push([missionId, profileId]);
    },
    onOpenAccounts: (provider) => {
      openedAccounts.count += 1;
      openedAccounts.providers.push(provider);
    },
    onSelectMission: (missionId) => {
      openedRooms.push(missionId);
    },
    onRecheckDetect: async () => {
      rechecks.count += 1;
    },
    onEditProfile: (profile, focusInputId) => {
      edits.push([profile.id, focusInputId]);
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
    uncertain,
    closed,
    assignedProjects,
    assignedCaptains,
    openedAccounts,
    openedRooms,
    rechecks,
    edits,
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
    const local = card("local");
    assert.equal(local?.querySelector(".sbx-utility-title")?.textContent, "This machine");
    assert.equal(
      local?.querySelector(".sbx-utility-sub")?.textContent,
      "Keep chosen agents out of a sandbox their project uses.",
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

  it("puts the providers this machine is ready for first", async () => {
    const order = (page: FakeElement) =>
      page.querySelectorAll(".sbx-provider-card").map((el) => el.getAttribute("data-sandbox-provider"));
    // A machine with the E2B key and the rack token in its environment, and nothing else.
    const machine: SandboxDetectResponse = {
      providers: BARE_HOST.providers.map((found) =>
        found.kind === "e2b" || found.kind === "rackbay" ? { ...found, auth_env_present: true } : found,
      ),
    };
    const ready = await openGallery(machine);
    assert.deepEqual(order(ready.host), ["e2b", "rackbay", "boat", "boxd", "daytona", "fly_sprites"]);
    const first = ready.host.querySelector(".sbx-provider-card");
    assert.equal(first?.getAttribute("data-sandbox-ready"), "true");
    assert.equal(first?.querySelector(".sbx-ready-badge")?.textContent, "E2B_API_KEY ready");
    assert.ok(first?.className.includes("sbx-provider-card-ready"), "a ready card stands out");
    assert.equal(ready.card("boat")?.hasAttribute("data-sandbox-ready"), false);
    assert.equal(ready.card("boat")?.className.includes("sbx-provider-card-ready"), false);

    // With nothing set up, and while the machine has not been looked at, the usual order stands.
    const usual = ["boat", "boxd", "e2b", "daytona", "fly_sprites", "rackbay"];
    assert.deepEqual(order((await openGallery(BARE_HOST)).host), usual);
    assert.deepEqual(order((await openGallery(null)).host), usual);
  });

  it("calls this computer a machine, and has no word for opting out", async () => {
    for (const detect of [READY_HOST, BARE_HOST, null]) {
      const { host } = await openGallery(detect);
      assert.equal(/\bhost\b|opt-out/i.test(host.textContent), false);
    }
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
    assert.equal(run.title(), "Run agents on this machine");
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
    // why: with nothing left to fill in, the button that connects has the keyboard, so Enter is all it takes
    assertFocused(run.action("save-sandbox-profile"));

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
    assert.equal(run.title(), "Use boat.dev");
    const hero = run.host.querySelector('[data-sandbox-connected="verified"]');
    assert.equal(hero?.querySelector(".sbx-connected-title")?.textContent, "boat.dev key accepted");
    assert.equal(
      hero?.querySelector(".sbx-connected-detail")?.textContent,
      "Your VM image also needs the agent CLI (e.g. claude / codex) installed.",
    );
    // why: the answer is said once, and it claims no more than the key
    const words = run.host.textContent;
    assert.equal(words.split("key accepted").length - 1, 1);
    assert.equal(words.includes("Connected!"), false);
    assert.deepEqual(
      run.saved.profiles.map((profile) => profile.id),
      ["sbx-new-1"],
      "the page is handed the saved profile, once",
    );
    assert.equal(run.uncertain.count, 0);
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
    await pressFocused(run.action("save-sandbox-profile"));

    assert.equal(run.step(), "connect", "the form stays");
    // why: a refusal is the daemon's answer, so nothing was saved and the page has nothing to read again
    assert.equal(run.saved.count, 0);
    assert.equal(run.uncertain.count, 0);
    const foot = run.host.querySelector(".sbx-foot");
    assert.ok(foot, "the answer and the buttons share the foot of the dialog");
    const alert = foot.querySelector(".sbx-error");
    assert.ok(alert);
    assert.equal(alert.getAttribute("role"), "alert");
    // The sentence for a person leads. The provider's own line waits behind a toggle.
    const lead = alert.childNodes[0]?.textContent ?? "";
    assert.equal(lead, REFUSED_LEAD);
    assert.equal(/HTTP|\d{3}|[{}]/.test(lead), false, "no status code and no braces up front");
    const hint = alert.querySelector(".sbx-error-hint");
    assert.equal(hint?.textContent, REFUSED_HINT.replaceAll("`", ""));
    assert.ok(hint?.textContent.startsWith("Nothing was saved."));
    assert.equal(hint?.querySelector("code")?.textContent, "boat api-key create helmroom");
    const details = alert.querySelector("details.sbx-error-details");
    assert.equal(details?.querySelector("summary")?.textContent, "Show details");
    assert.equal(details?.querySelector(".sbx-error-detail")?.textContent, REFUSED_DETAIL);
    // why: the answer stands right above the buttons, so it is read before the next press
    const order = foot.children.map((el) => el.className);
    assert.ok(order.indexOf(alert.className) < order.findIndex((name) => name.includes("sbx-actions")));

    // The key that was refused is the one the daemon holds, so the line that names it says so.
    const key = run.host.querySelector('[data-sandbox-secret="env"]');
    assert.ok(key?.querySelector(".sbx-cred-bad"), "the line no longer looks fine");
    assert.equal(
      key?.querySelector("#sbx-secret-error")?.textContent,
      "The key in BOAT_API_KEY was not accepted. Enter a different one, or restart the daemon with one that works.",
    );
    assert.equal(run.action("type-sandbox-secret")?.getAttribute("aria-describedby"), "sbx-secret-error");
    assert.equal(foot.textContent.includes("Fix the marked fields"), false, "the form itself has no mistake");
    assertFocused(run.action("save-sandbox-profile"), "the keyboard is back on the button that was pressed");

    // A second try that the provider accepts goes through.
    run.daemon.refuseCreate = null;
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.created.length, 2);
    assert.equal(run.step(), "connected");
    assert.deepEqual(
      run.saved.profiles.map((profile) => profile.id),
      ["sbx-new-2"],
    );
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
    assert.equal(run.title(), "Use E2B");
    const hero = run.host.querySelector('[data-sandbox-connected="saved"]');
    assert.equal(hero?.querySelector(".sbx-connected-title")?.textContent, "E2B profile saved, not tested");
    assert.equal(
      hero?.querySelector(".sbx-connected-detail")?.textContent,
      "Use Test connection on its card once the provider is ready.",
    );
    assert.equal(run.host.textContent.includes("accepted"), false, "nothing claims the key was checked");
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
    assert.equal(found.action("save-sandbox-profile")?.disabled, false);
    assertAbsent(found.host, "#sbx-test-blocked");
  });

  it("asks for the boxd program itself when the host has none, and never for a token in its place", async () => {
    const run = await openModal({ initialKind: "boxd" }, makeDaemon(BARE_HOST));
    const notice = run.host.querySelector('[data-sandbox-cli="missing"]');
    assert.ok(notice);
    assert.equal(
      notice.querySelector(".sbx-cred-text")?.textContent,
      "boxd CLI required on this machine. Install boxd first, then run boxd auth login or paste a token.",
    );
    // The way to install it can be copied, and the other systems are one link away.
    const install = notice.querySelector(".sbx-cli-install");
    assert.equal(
      install?.querySelector(".sbx-cli-command")?.textContent,
      "curl -fsSL https://boxd.sh/downloads/install.sh | sh",
    );
    const copy = install?.querySelector('[data-action="copy-text"]');
    assert.equal(copy?.getAttribute("aria-label"), "Copy the install command");
    const site = notice.querySelector("a.sbx-ext-link");
    assert.equal(site?.getAttribute("href"), "https://boxd.sh");
    assert.equal(site?.getAttribute("target"), "_blank");
    assert.equal(site?.getAttribute("rel"), "noopener noreferrer");
    assertFocused(copy, "the first thing to do is to copy the command");

    // why: a token signs the program in and never stands in for it, so no box for one is offered up front
    assertAbsent(run.host, "#sbx-secret");
    const connect = run.action("save-sandbox-profile");
    assert.equal(connect?.disabled, true, "a test cannot run without the program");
    assert.equal(connect?.textContent, "Test & Connect");
    assert.equal(connect?.getAttribute("aria-describedby"), "sbx-test-blocked");
    assert.equal(
      run.host.querySelector("#sbx-test-blocked")?.textContent,
      "A test needs the boxd CLI on this machine. Install it, then press Check again.",
    );
    await act(async () => {
      run.host.querySelector("form")?.dispatchEvent(new FakeEvent("submit"));
    });
    await settle();
    assert.equal(run.daemon.created.length, 0, "Enter in a box does not get around it");

    // Saving without a test asks the program nothing, so it still works.
    await press(run.action("save-sandbox-profile-untested"));
    assert.equal(run.daemon.created.length, 1);
    assert.equal("verify_on_create" in (run.daemon.created[0] ?? {}), false);
    assert.equal("secret_value" in (run.daemon.created[0] ?? {}), false);
    assert.equal(
      run.host.querySelector('[data-sandbox-connected="saved"] .sbx-connected-title')?.textContent,
      "boxd.sh profile saved, not tested",
    );
  });

  it("says so when the boxd program is still not there after another look", async () => {
    const run = await openModal({ initialKind: "boxd" }, makeDaemon(BARE_HOST));
    const again = () => run.action("recheck-sandbox-cli");
    const progress = () => run.host.querySelector(".sbx-cli-progress");
    assert.equal(again()?.textContent, "Check again");
    assert.equal(progress()?.getAttribute("role"), "status");
    assert.equal(progress()?.textContent, "");

    await pressFocused(again());
    assert.equal(run.rechecks.count, 1);
    assert.ok(progress()?.textContent.startsWith("Not found yet."));
    assert.equal(again()?.disabled, false, "it can look as often as asked");
    assertFocused(again(), "the keyboard stays on the button that looked");
    assert.equal(run.action("save-sandbox-profile")?.disabled, true);
  });

  it("looks for the boxd program again when asked, and moves on once it is there", async () => {
    const looking = gate();
    const run = await openModal(
      { initialKind: "boxd", onRecheckDetect: () => looking.wait },
      makeDaemon(BARE_HOST),
    );
    const again = () => run.action("recheck-sandbox-cli");
    await pressFocused(again());
    assert.equal(
      run.host.querySelector(".sbx-cli-progress")?.textContent,
      "Looking for boxd on this machine…",
    );
    assert.equal(again()?.disabled, true, "one look at a time");
    assert.equal(again()?.textContent, "Check again", "the button keeps its name while it waits");

    // boxd was installed in the meantime: the page reads the machine again and hands over what it found.
    await run.update({ detect: READY_HOST });
    looking.open();
    await settle();
    assertAbsent(run.host, '[data-sandbox-cli="missing"]');
    assert.ok(run.host.querySelector('[data-sandbox-cli="found"]'));
    assertAbsent(run.host, "#sbx-test-blocked");
    assert.equal(run.action("save-sandbox-profile")?.disabled, false);
    assertFocused(run.action("save-sandbox-profile"), "the test that was held back comes next");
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
    assert.equal(run.title(), "Use boat.dev");
    assertAbsent(run.host, '[data-sandbox-connected="verified"]');
    assert.equal(
      run.host.querySelector('[data-sandbox-connected="saved"] .sbx-connected-title')?.textContent,
      "boat.dev profile saved, not tested",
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
    const alerts = run.host.querySelectorAll(".sbx-foot [role=alert]");
    assert.equal(alerts.length, 1, "only the daemon's answer is left");
    assert.equal(alerts[0]?.childNodes[0]?.textContent, taken);
    // why: the daemon gave no advice of its own, and what became of the save is still said
    assert.equal(alerts[0]?.querySelector(".sbx-error-hint")?.textContent, "Nothing was saved.");
    assertAbsent(run.host, "[data-sandbox-secret] .sbx-field-error");
    // why: a new profile collides with another only by its name, and that box is under More options
    const name = run.host.querySelector("#sbx-name");
    assert.ok(name, "More options opened on the name");
    assertFocused(name);
  });

  it("puts the keyboard on the most useful control of each step", async () => {
    const run = await openModal();
    const firstCard = () => run.host.querySelector("[data-sandbox-provider]");
    assertFocused(firstCard(), "the chooser starts on its first provider");

    // why: this machine already holds the boat key, so nothing is left to fill in and Enter connects
    await pressFocused(run.host.querySelector('[data-sandbox-provider="boat"]'));
    assert.equal(typedInputs(run.host).length, 0);
    assertFocused(run.action("save-sandbox-profile"), "a form with nothing to fill in");

    await pressFocused(run.action("sandbox-providers"));
    assertFocused(firstCard(), "back at the chooser");

    await pressFocused(run.host.querySelector('[data-sandbox-provider="e2b"]'));
    assertFocused(run.host.querySelector("#sbx-secret"), "the key that is still missing");

    await pressFocused(run.action("sandbox-providers"));
    await pressFocused(run.host.querySelector('[data-sandbox-provider="rackbay"]'));
    assertFocused(run.host.querySelector("#sbx-endpoint"), "the first of two things to fill in");

    await pressFocused(run.action("sandbox-providers"));
    await pressFocused(run.host.querySelector('[data-sandbox-provider="local"]'));
    assertFocused(run.action("save-sandbox-profile"), "a profile that needs nothing");
  });

  it("starts an edit on the name of the profile", async () => {
    const run = await openModal({ editing: makeProfile(), profiles: [makeProfile()] });
    assertFocused(run.host.querySelector("#sbx-name"));
  });

  it("starts each step at the top of the dialog", async () => {
    const run = await openModal();
    const body = run.host.querySelector("[data-modal-body]");
    assert.ok(body);
    body.scrollTop = 340;
    await press(run.host.querySelector('[data-sandbox-provider="boat"]'));
    assert.equal(body.scrollTop, 0, "the form");

    body.scrollTop = 120;
    await press(run.action("sandbox-providers"));
    assert.equal(body.scrollTop, 0, "back at the chooser");

    await press(run.host.querySelector('[data-sandbox-provider="boat"]'));
    body.scrollTop = 200;
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.step(), "connected");
    assert.equal(body.scrollTop, 0, "what follows the save");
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

  it("freezes the form and stays open while a profile is tested and saved", async () => {
    const run = await openModal({ initialKind: "boat" }, makeDaemon(BARE_HOST));
    const status = () => run.host.querySelector("[data-sandbox-status]");
    assert.equal(status()?.getAttribute("role"), "status");
    assert.equal(status()?.getAttribute("aria-live"), "polite");
    assert.equal(status()?.textContent, "", "the place for the wait is there before the wait");

    const slow = gate();
    run.daemon.holdCreate = slow.wait;
    await type(run.host.querySelector("#sbx-secret"), "boat_live_key");
    await pressFocused(run.action("save-sandbox-profile"));

    // The provider has not answered yet.
    assert.equal(run.daemon.created.length, 1);
    assert.equal(run.step(), "connect");
    // why: nothing typed now would be part of the request, so nothing can be typed
    assert.equal(run.host.querySelector("fieldset.sbx-fieldset")?.hasAttribute("disabled"), true);
    const fields = run.host.querySelector("fieldset.sbx-fieldset");
    assert.equal(fields?.getAttribute("aria-busy"), "true");
    // why: a status line inside a busy region is held back by a screen reader until the wait is over
    assert.equal(run.host.querySelector("form")?.getAttribute("aria-busy"), null);
    assert.equal(fields?.querySelector("[data-sandbox-status]"), null, "the status line is outside the busy fields");
    assert.equal(status()?.textContent, "Testing connection to boat.dev…");
    // why: the wait is said in the status line, so the buttons keep their names
    assert.equal(run.action("save-sandbox-profile")?.textContent, "Test & Connect");
    assert.equal(run.action("save-sandbox-profile-untested")?.textContent, "Save without testing");
    for (const name of ["save-sandbox-profile", "save-sandbox-profile-untested", "sandbox-providers"]) {
      assert.equal(run.action(name)?.disabled, true, name);
    }

    // The dialog cannot be closed from under the request.
    assert.equal(run.host.querySelector(".modal-head .icon-btn")?.disabled, true);
    await pressKey("Escape");
    await act(async () => {
      run.host.querySelector(".modal-backdrop")?.dispatchEvent(new FakeEvent("mousedown", { button: 0 }));
    });
    assert.equal(run.closed.count, 0, "neither Escape nor a press beside the dialog closes it");
    await act(async () => {
      run.host.querySelector("form")?.dispatchEvent(new FakeEvent("submit"));
    });
    assert.equal(run.daemon.created.length, 1, "one press, one request");
    assertKeyboardInDialog(run.host);

    slow.open();
    await settle();
    assert.equal(run.step(), "connected");
    assert.equal(run.daemon.created[0]?.secret_value, "boat_live_key");
    assert.equal(run.saved.count, 1);
    assert.equal(run.host.querySelector(".modal-head .icon-btn")?.disabled, false);
  });

  it("names the driver, and no provider, while a custom driver is tested", async () => {
    const run = await openModal({ initialKind: "custom_cli" });
    const slow = gate();
    run.daemon.holdCreate = slow.wait;
    await press(run.action("save-sandbox-profile"));
    assert.equal(
      run.host.querySelector("[data-sandbox-status]")?.textContent,
      "Testing the connection through your driver…",
    );
    slow.open();
    await settle();
    assert.equal(run.title(), "Use your CLI driver");
  });

  it("marks the key the provider refused, and keeps what was typed", async () => {
    const run = await openModal({ initialKind: "boat" }, makeDaemon(BARE_HOST));
    await type(run.host.querySelector("#sbx-secret"), "boat_wrong_key");
    run.daemon.refuseCreate = new CaptainApiError("E_PROVIDER_UNAVAILABLE", REFUSED, REFUSED_HINT, 422);
    await pressFocused(run.action("save-sandbox-profile"));

    const key = run.host.querySelector("#sbx-secret");
    assert.ok(key instanceof FakeTextControl);
    assert.equal(key.value, "boat_wrong_key", "what was typed is still there to be put right");
    assert.equal(key.getAttribute("aria-invalid"), "true");
    assert.equal(key.getAttribute("aria-describedby"), "sbx-secret-error");
    const said = run.host.querySelector("#sbx-secret-error");
    assert.equal(
      said?.textContent,
      "This key was not accepted. Check that all of it was copied, or create a new one.",
    );
    assert.equal(said?.getAttribute("role"), "alert");
    assertFocused(key, "the keyboard is on the key that has to change");
    // why: the provider's answer is no mistake in the form, so nothing asks to fix marked fields
    const foot = run.host.querySelector(".sbx-foot");
    assert.equal(foot?.textContent.includes("Fix the marked fields"), false);
    assert.ok(foot?.querySelector(".sbx-error-hint")?.textContent.startsWith("Nothing was saved."));
    assert.equal(run.saved.count, 0);

    // Typing another key takes the mark and the answer away.
    await type(key, "boat_right_key");
    const again = run.host.querySelector("#sbx-secret");
    assert.equal(again?.hasAttribute("aria-invalid"), false);
    assert.equal(again?.getAttribute("aria-describedby"), "sbx-secret-hint");
    assertAbsent(run.host, "#sbx-secret-error");
    assertAbsent(run.host, ".sbx-foot .sbx-error");
  });

  it("asks the page to read its list again only when the daemon gave no clear answer", async () => {
    const run = await openModal({ initialKind: "boat" });
    const hint = () => run.host.querySelector(".sbx-foot .sbx-error .sbx-error-hint")?.textContent ?? "";
    run.daemon.refuseCreate = new CaptainApiError(
      "E_TIMEOUT",
      "Request timed out while waiting on the Helmroom daemon.",
      "Retry in a moment.",
      504,
    );
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.step(), "connect");
    assert.equal(run.saved.count, 0);
    assert.equal(run.uncertain.count, 1, "the profile may have been saved all the same");
    assert.equal(
      hint(),
      "Retry in a moment. The profile may have been saved all the same, so look at the list before trying again.",
    );

    // A refusal is an answer: nothing was saved, and there is nothing to read again.
    run.daemon.refuseCreate = new CaptainApiError("E_BAD_REQUEST", "The profile name is too long.", "", 400);
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.uncertain.count, 1);
    assert.equal(hint(), "Nothing was saved.");
  });

  it("links to where a boat key is made, and copies the command that makes one", async () => {
    const run = await openModal({ initialKind: "boat" }, makeDaemon(BARE_HOST));
    const hint = run.host.querySelector("#sbx-secret-hint");
    assert.ok(hint);
    assert.equal(run.host.querySelector("#sbx-secret")?.getAttribute("aria-describedby"), "sbx-secret-hint");
    assert.ok(hint.textContent.startsWith("Create one in your boat.dev dashboard, or run boat api-key create helmroom."));
    const link = hint.querySelector("a.sbx-ext-link");
    assert.equal(link?.textContent, "boat.dev");
    assert.equal(link?.getAttribute("href"), "https://boat.dev");
    // why: the provider's site opens in the browser, and never in place of the console
    assert.equal(link?.getAttribute("target"), "_blank");
    assert.equal(link?.getAttribute("rel"), "noopener noreferrer");
    assert.equal(hint.querySelector("code")?.textContent, "boat api-key create helmroom");
    const copy = hint.querySelector('[data-action="copy-text"]');
    assert.ok(copy);
    assert.equal(copy.localName, "button");
    assert.equal(copy.getAttribute("aria-label"), "Copy the command boat api-key create helmroom");

    // Both are stops of the Tab key, right after the box they belong to.
    const dialog = run.host.querySelector('[role="dialog"]');
    assert.ok(dialog);
    const stops = tabbableElements(dialog as unknown as HTMLElement) as unknown as FakeElement[];
    const at = stops.indexOf(run.host.querySelector("#sbx-secret") as FakeElement);
    assert.ok(at !== -1);
    assert.ok(stops[at + 1] === link, "the link follows the box");
    assert.ok(stops[at + 2] === copy, "and Copy follows the link");

    const copied: string[] = [];
    const navigatorLike = win.navigator as { clipboard: unknown };
    navigatorLike.clipboard = {
      writeText: async (text: string) => {
        copied.push(text);
      },
    };
    try {
      await pressFocused(copy);
      assert.deepEqual(copied, ["boat api-key create helmroom"]);
      assert.equal(copy.textContent, "Copied");
      assertFocused(copy);
    } finally {
      navigatorLike.clipboard = undefined;
    }
  });

  it("keeps the keyboard on the key while its controls give way to each other", async () => {
    const run = await openModal({ initialKind: "boat" });
    await pressFocused(run.action("type-sandbox-secret"));
    assertFocused(run.host.querySelector("#sbx-secret"), "the box that took the place of the button");

    const back = run.host.querySelector("#sbx-secret-hint .sbx-link-btn");
    assert.equal(back?.textContent, "Use BOAT_API_KEY instead");
    await pressFocused(back);
    assertFocused(run.action("type-sandbox-secret"), "and the button that took the place of the box");
  });

  it("keeps the keyboard when the list of found drivers gives way to a box, and back", async () => {
    const run = await openModal({ initialKind: "custom_cli" });
    const list = () => run.host.querySelector('[data-sandbox-pills="sbx-driver"]');
    await pressFocused(list()?.querySelector('[data-sandbox-choice="other"]'));
    const box = run.host.querySelector("#sbx-cli");
    assert.ok(box instanceof FakeTextControl, "a box to type the program in");
    assertFocused(box);

    const back = box.closest(".m-field")?.querySelector(".sbx-link-btn");
    assert.equal(back?.textContent, "Pick a detected driver");
    await pressFocused(back);
    assertFocused(list()?.querySelector("button"), "the first driver that was found");
  });

  it("says for every time control what starts its clock, and always shows which choice applies", async () => {
    const pressedIn = (run: ModalRun, id: string) =>
      (run.host.querySelector(`[data-sandbox-pills="${id}"]`)?.querySelectorAll("button") ?? [])
        .filter((el) => el.getAttribute("aria-pressed") === "true")
        .map((el) => el.textContent);
    const words = (run: ModalRun, id: string) => run.host.querySelector(`#${id}`)?.textContent;

    const boat = await openModal({ initialKind: "boat" });
    assert.equal(words(boat, "sbx-ttl-label"), "Stop after");
    assert.equal(
      words(boat, "sbx-ttl-hint"),
      "Counts from when the VM starts (even while busy). With Never, it runs until paused or destroyed.",
    );
    assert.deepEqual(pressedIn(boat, "sbx-ttl"), ["Never"]);

    const daytona = await openModal({ initialKind: "daytona" });
    assert.equal(words(daytona, "sbx-idle-label"), "Stop when idle");
    assert.equal(
      words(daytona, "sbx-idle-hint"),
      "Counts from the sandbox's last activity. Daytona stops it then, and the next turn starts it again.",
    );
    assert.deepEqual(pressedIn(daytona, "sbx-idle"), ["Daytona default"]);

    // Every other one, under More options too.
    for (const kind of SANDBOX_KINDS.filter((k) => k !== "local")) {
      const run = await openModal({ initialKind: kind });
      await run.openMore();
      if (kind === "fly_sprites") {
        await press(run.host.querySelector('[data-sandbox-pills="sbx-api-version"] [data-sandbox-choice="2"]'));
      }
      const timers = ["sbx-idle", "sbx-ttl", "sbx-cli-timeout"].filter(
        (id) => run.host.querySelector(`[data-sandbox-pills="${id}"]`) !== null,
      );
      assert.ok(timers.length > 0, `${kind}: has a time control`);
      for (const id of timers) {
        const group = run.host.querySelector(`[data-sandbox-pills="${id}"]`);
        assert.equal(group?.getAttribute("aria-describedby"), `${id}-hint`, `${kind} ${id}`);
        assert.ok(words(run, `${id}-hint`)?.startsWith("Counts from "), `${kind} ${id}: what starts the clock`);
        assert.equal(pressedIn(run, id).length, 1, `${kind} ${id}: one choice shows as chosen`);
      }
    }
  });

  it("shows what E2B does with no lifetime set, as a choice that stores nothing", async () => {
    const run = await openModal({ initialKind: "e2b" }, makeDaemon(BARE_HOST));
    const lifetime = () => run.host.querySelector('[data-sandbox-pills="sbx-ttl"]');
    const chosen = () =>
      (lifetime()?.querySelectorAll("button") ?? [])
        .filter((el) => el.getAttribute("aria-pressed") === "true")
        .map((el) => el.textContent);
    assert.deepEqual(
      (lifetime()?.querySelectorAll("button") ?? []).map((el) => el.textContent),
      ["1h idle", "1h", "4h", "24h"],
    );
    assert.deepEqual(chosen(), ["1h idle"]);
    assert.equal(lifetime()?.querySelector('[data-sandbox-choice="none"]')?.textContent, "1h idle");
    assert.equal(
      run.host.querySelector("#sbx-ttl-hint")?.textContent,
      "Counts from the sandbox's last command: E2B ends it an hour later. A fixed time counts from when it starts instead.",
    );

    // A fixed time is another clock, and the hint says which.
    await press(lifetime()?.querySelector('[data-sandbox-choice="14400"]') ?? null);
    assert.deepEqual(chosen(), ["4h"]);
    assert.equal(
      run.host.querySelector("#sbx-ttl-hint")?.textContent,
      "Counts from when the sandbox starts (even while busy). E2B ends it then.",
    );
    await press(lifetime()?.querySelector('[data-sandbox-choice="none"]') ?? null);
    assert.deepEqual(chosen(), ["1h idle"]);

    // why: the first choice is E2B's own behaviour, so choosing it writes no time into the profile
    await press(run.action("save-sandbox-profile-untested"));
    assert.equal(run.daemon.created.length, 1);
    assert.equal("ttl_secs" in (run.daemon.created[0] ?? {}), false);
  });

  it("ties each box to the words under it", async () => {
    const run = await openModal({ initialKind: "rackbay" }, makeDaemon(BARE_HOST));
    const url = () => run.host.querySelector("#sbx-endpoint");
    assert.equal(url()?.getAttribute("aria-describedby"), "sbx-endpoint-hint");
    assert.ok(
      run.host.querySelector("#sbx-endpoint-hint")?.textContent.startsWith("The address of your rack's API."),
    );
    assert.equal(url()?.hasAttribute("aria-invalid"), false);

    await press(run.action("save-sandbox-profile"));
    assert.equal(url()?.getAttribute("aria-invalid"), "true");
    assert.equal(url()?.getAttribute("aria-describedby"), "sbx-endpoint-error");
    const said = run.host.querySelector("#sbx-endpoint-error");
    assert.equal(said?.getAttribute("role"), "alert");
    assert.ok((said?.textContent.length ?? 0) > 0);
    assertAbsent(run.host, "#sbx-endpoint-hint", "the mistake stands in for the hint");
    assertFocused(url());

    // A list of choices that stands in for a box is tied to its words in the same way.
    const twoDrivers: SandboxDetectResponse = {
      providers: BARE_HOST.providers.map((entry) =>
        entry.kind === "custom_cli"
          ? { ...entry, discovered_clis: ["helmroom-sandbox-acme", "helmroom-sandbox-zeta"] }
          : entry,
      ),
    };
    const custom = await openModal({ initialKind: "custom_cli" }, makeDaemon(twoDrivers));
    const list = () => custom.host.querySelector('[data-sandbox-pills="sbx-driver"]');
    assert.equal(list()?.getAttribute("aria-describedby"), "sbx-cli-hint");
    assert.equal(custom.host.querySelector("#sbx-cli-hint")?.textContent, "Found on the daemon's PATH.");
    await press(custom.action("save-sandbox-profile"));
    assert.equal(custom.daemon.created.length, 0, "no driver was picked");
    assert.equal(list()?.getAttribute("aria-describedby"), "sbx-cli-error");
    assert.equal(custom.host.querySelector("#sbx-cli-error")?.getAttribute("role"), "alert");
    assertAbsent(custom.host, "#sbx-cli-hint");
  });

  it("splits More options into the VM, the agent logins and the connection", async () => {
    for (const kind of SANDBOX_KINDS.filter((k) => k !== "local")) {
      const run = await openModal({ initialKind: kind });
      await run.openMore();
      const groups = run.host.querySelectorAll("[data-sandbox-more-group]");
      assert.deepEqual(
        groups.map((el) => el.getAttribute("data-sandbox-more-group")),
        ["vm", "logins", "connection"],
        kind,
      );
      assert.deepEqual(
        groups.map((el) => el.querySelector(".sbx-more-title")?.textContent),
        ["VM", "Agent logins", "Connection"],
        kind,
      );
      const [vm, logins, connection] = groups;
      assert.equal(vm?.getAttribute("role"), "group");
      assert.equal(vm?.getAttribute("aria-labelledby"), "sbx-more-vm");
      assert.equal(logins?.getAttribute("aria-labelledby"), "sbx-more-logins");
      // Whether this machine's logins are copied into the VM is a choice of its own, between the VM and the plumbing.
      assert.ok(logins?.querySelector("#sbx-login-sync"), `${kind}: the CLI login switch`);
      assert.equal(vm?.querySelector("#sbx-login-sync") ?? null, null, kind);
      assert.equal(connection?.getAttribute("aria-labelledby"), "sbx-more-connection");
      // Who shares a VM is a choice about the VM. How Helmroom and the provider reach each other is plumbing.
      assert.equal(vm?.querySelector("#sbx-topology-label")?.textContent, "Who shares a VM", kind);
      assert.equal(vm?.querySelectorAll("[data-sandbox-topology]").length, 2, kind);
      assert.ok(connection?.querySelector("#sbx-callback"), `${kind}: the callback address`);
      assert.ok(connection?.querySelector("#sbx-env"), `${kind}: the credential variable`);
      assert.equal(vm?.querySelector("#sbx-callback") ?? null, null, kind);
      assert.equal(/topology/i.test(run.host.textContent), false, `${kind}: no word that needs explaining`);
    }
  });

  it("moves on from a saved profile even when the page stumbles over it", async () => {
    const run = await openModal({
      initialKind: "boat",
      onSaved: () => {
        throw new Error("the page could not draw its list");
      },
    });
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.created.length, 1);
    assert.equal(run.step(), "connected", "the profile was saved, so the next step is to use it");
    assertAbsent(run.host, ".sbx-error");
  });
});

describe("after a profile is connected", () => {
  const projects = [makeProject("p-1", "Helmroom"), makeProject("p-2", "Docs")];
  const missions = [makeMission("m-1", { captain_name: "Nova" })];

  /** A Claude account that carries a token a VM is given. */
  const claudeToken = () =>
    makeAccount({ id: "acc-token", env_var_name: "CLAUDE_CODE_OAUTH_TOKEN", has_secret: true });
  /** A Codex account that is signed in through its program on this machine. */
  const codexSignIn = () =>
    makeAccount({ id: "acc-codex", provider: "codex", label: "Codex", config_dir: "/home/me/.codex" });

  async function connected(over: Partial<ModalProps> = {}, daemon?: Daemon) {
    const run = await openModal({ initialKind: "boat", projects, missions, ...over }, daemon);
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.step(), "connected");
    return run;
  }

  const targetList = (run: ModalRun) => run.host.querySelector("#sbx-assign-target");
  const closeNote = (run: ModalRun) => run.host.querySelector("#sbx-connected-note")?.textContent;
  const accountsNote = (run: ModalRun) => run.host.querySelector("[data-sandbox-accounts]");
  const accountLine = (run: ModalRun, provider: string) =>
    run.host.querySelector(`[data-sandbox-account="${provider}"]`);
  /** What the line of one provider says: its mark, its name, and how its accounts fare. */
  const accountSays = (run: ModalRun, provider: string) => {
    const line = accountLine(run, provider);
    return line
      ? [".sbx-account-mark", ".sbx-account-name", ".sbx-account-status"].map(
          (part) => line.querySelector(part)?.textContent ?? "",
        )
      : null;
  };

  it("says once what the provider answered, and asks where to use the profile", async () => {
    const run = await connected();
    assert.equal(run.title(), "Use boat.dev");
    assert.equal(run.host.querySelector(".modal-subtitle")?.textContent, "Saved as boat.dev");
    const words = run.host.textContent;
    assert.equal(words.split("key accepted").length - 1, 1, "the answer is said once");
    assert.equal(words.includes("Connected!"), false);
    assert.equal(run.host.querySelector('label[for="sbx-assign-target"]')?.textContent, "Use it for");
    assert.equal(targetList(run)?.getAttribute("aria-describedby"), "sbx-assign-hint");
    assert.ok(run.host.querySelector("#sbx-assign-hint")?.textContent.includes("next turn"));
  });

  it("assigns the new profile to a project, then to a Captain", async () => {
    const run = await connected();
    const list = targetList(run);
    assert.ok(list instanceof FakeSelectElement);
    assert.deepEqual(
      list.options.map((o) => o.value),
      ["", "project:p-1", "project:p-2", "captain:m-1"],
    );
    assert.equal(list.options[0]?.textContent, "Choose a project or Captain…");
    assertFocused(list, "with several places to use it, the list comes first");
    // Nothing is chosen, so there is nothing to use it for yet, and the button that closes says what that means.
    assertAbsent(run.host, '[data-action="assign-sandbox-profile"]');
    assert.equal(run.action("sandbox-connect-done")?.textContent, "Not now");
    assert.equal(closeNote(run), "Agents keep running on this machine until assigned.");

    // The choice is the action: the main button names it.
    await choose(list, "project:p-1");
    assert.equal(run.action("assign-sandbox-profile")?.textContent, "Use for Helmroom");
    await pressFocused(run.action("assign-sandbox-profile"));
    assert.deepEqual(run.assignedProjects, [["p-1", "sbx-new-1"]]);
    assert.equal(
      run.host.querySelector("[data-sandbox-assigned]")?.textContent,
      "Assigned to project Helmroom",
    );
    assertAbsent(run.host, '[data-action="assign-sandbox-profile"]');
    assert.equal(run.action("sandbox-connect-done")?.textContent, "Done");
    assert.equal(closeNote(run), "");
    assertFocused(run.action("sandbox-connect-done"), "the keyboard moves on from the button that is gone");

    await choose(targetList(run), "captain:m-1");
    assert.equal(run.action("assign-sandbox-profile")?.textContent, "Use for Nova");
    assert.equal(run.action("sandbox-connect-done")?.textContent, "Not now");
    assert.equal(closeNote(run), "Nova is not assigned yet.");
    await pressFocused(run.action("assign-sandbox-profile"));
    assert.deepEqual(run.assignedCaptains, [["m-1", "sbx-new-1"]]);
    assert.equal(
      run.host.querySelector("[data-sandbox-assigned]")?.textContent,
      "Assigned to project Helmroom, Captain Nova",
    );

    // The Captain's room is the next place to go.
    const room = run.action("open-sandbox-room");
    assert.equal(room?.textContent, "Open Nova's room");
    assertFocused(room);
    await press(room);
    assert.deepEqual(run.openedRooms, ["m-1"]);

    assert.equal(run.action("sandbox-connect-done")?.textContent, "Done");
    await press(run.action("sandbox-connect-done"));
    assert.equal(run.closed.count, 1);
  });

  it("picks the only place a profile can be used", async () => {
    const run = await connected({ projects: [] });
    const list = targetList(run);
    assert.ok(list instanceof FakeSelectElement);
    assert.equal(list.value, "captain:m-1");
    const use = run.action("assign-sandbox-profile");
    assert.equal(use?.textContent, "Use for Nova");
    assertFocused(use, "one press of Enter puts the profile to use");
    assert.equal(run.action("sandbox-connect-done")?.textContent, "Not now");

    await press(use);
    assert.deepEqual(run.assignedCaptains, [["m-1", "sbx-new-1"]]);
    assertFocused(run.action("open-sandbox-room"));
    assert.equal(run.action("sandbox-connect-done")?.textContent, "Done");
  });

  it("never drops a choice in silence when the step is closed", async () => {
    const run = await connected();
    await choose(targetList(run), "project:p-2");
    const later = run.action("sandbox-connect-done");
    const use = run.action("assign-sandbox-profile");
    assert.equal(use?.textContent, "Use for Docs");
    assert.equal(later?.textContent, "Not now");
    assert.equal(later?.getAttribute("aria-describedby"), "sbx-connected-note");
    assert.equal(closeNote(run), "Agents keep running on this machine until assigned.");
    assert.equal(run.host.querySelector("#sbx-connected-note")?.getAttribute("role"), "status");
    // why: the button that uses the choice is the only main one, so Enter never closes the step by accident
    assert.ok(use?.className.includes("btn-pill-accent"));
    assert.equal(later?.className.includes("btn-pill-accent"), false);

    await press(later);
    assert.equal(run.closed.count, 1);
    assert.deepEqual(run.assignedProjects, [], "Not now assigns nothing");
  });

  it("offers the room of a project's only Captain", async () => {
    const crew = [
      makeMission("m-1", { captain_name: "Nova", project_id: "p-1" }),
      makeMission("m-2", { captain_name: "Rex", project_id: "p-2" }),
      makeMission("m-3", { captain_name: "Ada", project_id: "p-2" }),
    ];
    const run = await connected({ missions: crew });
    await choose(targetList(run), "project:p-1");
    await pressFocused(run.action("assign-sandbox-profile"));
    assert.equal(run.action("open-sandbox-room")?.textContent, "Open Nova's room");
    await press(run.action("open-sandbox-room"));
    assert.deepEqual(run.openedRooms, ["m-1"]);

    // A project with two Captains has no one room to go to.
    await choose(targetList(run), "project:p-2");
    await pressFocused(run.action("assign-sandbox-profile"));
    assertAbsent(run.host, '[data-action="open-sandbox-room"]');
    assertFocused(run.action("sandbox-connect-done"));
  });

  it("says so when an assignment fails, and marks nothing as assigned", async () => {
    const run = await connected({
      onAssignProject: async () => {
        throw new CaptainApiError("E_FORBIDDEN", "Only an administrator can do that.", "", 403);
      },
    });
    await choose(targetList(run), "project:p-2");
    await pressFocused(run.action("assign-sandbox-profile"));
    assertAbsent(run.host, "[data-sandbox-assigned]");
    assert.ok(
      run.host.querySelector(".sbx-assign .sbx-error")?.textContent.includes("Only an administrator"),
    );
    // The choice is kept, so it can be tried again or let go with a clear word.
    assert.equal(run.action("assign-sandbox-profile")?.textContent, "Use for Docs");
    assert.equal(run.action("sandbox-connect-done")?.textContent, "Not now");
    assertFocused(run.action("assign-sandbox-profile"));
  });

  it("offers a local profile to Captains only", async () => {
    const run = await openModal({ initialKind: "local", projects, missions });
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.created[0]?.kind, "local");
    assert.equal("verify_on_create" in (run.daemon.created[0] ?? {}), false);
    assert.equal(run.title(), "Keep a Captain on this machine");
    assert.equal(run.host.querySelector(".sbx-connected-title")?.textContent, "Profile added");
    const list = targetList(run);
    assert.ok(list instanceof FakeSelectElement);
    assert.deepEqual(
      list.options.map((o) => o.value),
      ["", "captain:m-1"],
    );
    assert.equal(run.action("assign-sandbox-profile")?.textContent, "Use for Nova");
    assert.equal(closeNote(run), "Nothing changes until it is assigned to a Captain.");
    // why: on this machine an agent signs in as it always does, and it reaches Helmroom directly
    assertAbsent(run.host, "[data-sandbox-accounts]");
    assertAbsent(run.host, "[data-sandbox-solo]");
  });

  it("says for each provider whether its accounts work inside a MicroVM", async () => {
    const crew = [
      makeMission("m-1", { captain_name: "Nova" }),
      makeMission("m-2", { captain_name: "Rex", captain_provider: "codex" }),
    ];
    const run = await connected({ missions: crew, accounts: [claudeToken(), codexSignIn()] });
    const note = accountsNote(run);
    assert.ok(note);
    assert.equal(note.getAttribute("role"), "note");
    assert.equal(note.querySelector(".sbx-note-title")?.textContent, "Agent accounts inside a MicroVM");
    assert.equal(accountLine(run, "claude")?.getAttribute("data-state"), "ready");
    assert.deepEqual(accountSays(run, "claude"), ["✓", "Claude", "ready for MicroVMs"]);
    assert.equal(accountLine(run, "codex")?.getAttribute("data-state"), "host_only");
    assert.deepEqual(accountSays(run, "codex"), ["✗", "Codex", "signed in on this machine only"]);
    // why: one account that works never speaks for a provider that does not
    assert.equal(note.getAttribute("data-sandbox-accounts"), "needs_attention");

    // A Claude Captain is not held back by the Codex sign-in, and both lines stay in view.
    await choose(targetList(run), "captain:m-1");
    assert.equal(accountsNote(run)?.getAttribute("data-sandbox-accounts"), "ready");
    assertAbsent(run.host, ".sbx-account-fix");
    assertAbsent(run.host, '[data-action="open-sandbox-accounts"]');
    assert.deepEqual(accountSays(run, "claude"), ["✓", "Claude", "ready for MicroVMs"]);
    assert.deepEqual(accountSays(run, "codex"), ["✗", "Codex", "signed in on this machine only"]);
    assert.equal(accountLine(run, "claude")?.textContent, "✓ Claude ready for MicroVMs");

    // A Codex Captain is held back, and the advice is about Codex.
    await choose(targetList(run), "captain:m-2");
    assert.equal(accountsNote(run)?.getAttribute("data-sandbox-accounts"), "needs_attention");
    const fixes = run.host.querySelectorAll(".sbx-account-fix").map((el) => el.textContent);
    assert.equal(fixes.length, 1);
    assert.ok(fixes[0]?.startsWith("Codex "), fixes[0]);
    assert.equal(/API key/i.test(fixes[0] ?? ""), false);
  });

  it("says nothing about accounts while they have not been read", async () => {
    // why: "No agent accounts connected yet" would be a guess, and a wrong one for anyone who has accounts
    const run = await connected({ accounts: undefined });
    assertAbsent(run.host, "[data-sandbox-accounts]");
    assert.ok(run.host.querySelector("[data-sandbox-connected]"), "the step itself is shown");
  });

  it("judges a project by the Captains in it", async () => {
    const crew = [
      makeMission("m-1", { captain_name: "Nova" }),
      makeMission("m-2", { captain_name: "Rex", captain_provider: "codex", project_id: "p-2" }),
    ];
    const run = await connected({ missions: crew, accounts: [claudeToken()] });
    assert.equal(accountsNote(run)?.getAttribute("data-sandbox-accounts"), "ready");
    assertAbsent(run.host, '[data-sandbox-account="codex"]');

    await choose(targetList(run), "project:p-2");
    assert.equal(accountsNote(run)?.getAttribute("data-sandbox-accounts"), "needs_attention");
    assert.equal(accountLine(run, "codex")?.getAttribute("data-state"), "missing");
    assert.deepEqual(accountSays(run, "codex"), ["✗", "Codex", "no account connected"]);

    await choose(targetList(run), "project:p-1");
    assert.equal(accountsNote(run)?.getAttribute("data-sandbox-accounts"), "ready");
  });

  it("asks for a Claude setup token, never for an API key", async () => {
    const run = await connected({ accounts: [makeAccount()] });
    const note = accountsNote(run);
    assert.ok(note);
    assert.equal(note.getAttribute("data-sandbox-accounts"), "needs_attention");
    assert.deepEqual(accountSays(run, "claude"), ["✗", "Claude", "signed in on this machine only"]);
    const fix = note.querySelector(".sbx-account-fix");
    assert.ok(fix?.textContent.includes("setup token"));
    assert.equal(fix?.querySelector("code")?.textContent, "claude setup-token");
    assert.equal(/API key/i.test(note.textContent), false);

    const add = run.action("open-sandbox-accounts");
    assert.equal(add?.textContent, "Add a Claude setup token");
    assert.equal(add?.getAttribute("data-provider"), "claude");
    await pressFocused(add);
    assert.deepEqual(run.openedAccounts.providers, ["claude"]);
    assert.equal(run.step(), "connected", "the step stays open underneath");
    assert.equal(run.closed.count, 0);

    // The token is added, and the page hands the dialog its new list of accounts.
    await run.update({ accounts: [makeAccount(), claudeToken()] });
    assert.equal(accountLine(run, "claude")?.getAttribute("data-state"), "ready");
    assert.deepEqual(accountSays(run, "claude"), ["✓", "Claude", "ready for MicroVMs (1 of 2 accounts)"]);
    assert.equal(accountsNote(run)?.getAttribute("data-sandbox-accounts"), "ready");
    assertAbsent(run.host, '[data-action="open-sandbox-accounts"]');
    // why: the button that was pressed is gone, and the keyboard is never left on the page behind the dialog
    assertKeyboardInDialog(run.host);
    assertFocused(targetList(run));

    await run.update({ accounts: [claudeToken()] });
    assert.deepEqual(accountSays(run, "claude"), ["✓", "Claude", "ready for MicroVMs"]);
  });

  it("does not take a token stored under an unknown name for a sign-in on this machine", async () => {
    const run = await connected({
      accounts: [makeAccount({ env_var_name: "UNLISTED_VARIABLE", has_secret: true })],
    });
    assert.equal(accountLine(run, "claude")?.getAttribute("data-state"), "unsupported_env");
    assert.deepEqual(accountSays(run, "claude"), [
      "✗",
      "Claude",
      "its token is stored as UNLISTED_VARIABLE, which a MicroVM is not given",
    ]);
    assert.equal(accountLine(run, "claude")?.querySelector("code")?.textContent, "UNLISTED_VARIABLE");
  });

  it("says so when no agent account is connected at all", async () => {
    const run = await connected({ accounts: [] });
    const note = accountsNote(run);
    assert.ok(note);
    assert.equal(note.getAttribute("data-sandbox-accounts"), "no_accounts");
    assert.equal(note.querySelector(".sbx-note-title")?.textContent, "No agent accounts connected yet");
    assert.equal(/API key/i.test(note.textContent), false);
    const buttons = () =>
      run.host.querySelectorAll('[data-action="open-sandbox-accounts"]').map((el) => el.textContent);
    assert.deepEqual(buttons(), ["Open Plans & Usage"]);
    await press(run.action("open-sandbox-accounts"));
    assert.deepEqual(run.openedAccounts.providers, [undefined]);

    // With a Captain chosen, the account it needs is named, and one press leads to it.
    await choose(targetList(run), "captain:m-1");
    assert.equal(accountsNote(run)?.getAttribute("data-sandbox-accounts"), "no_accounts");
    const fix = run.host.querySelector(".sbx-account-fix");
    assert.ok(fix?.textContent.includes("setup token"));
    assert.equal(/API key/i.test(accountsNote(run)?.textContent ?? ""), false);
    assert.deepEqual(buttons(), ["Open Plans & Usage", "Add a Claude setup token"]);
    await press(run.host.querySelector('[data-action="open-sandbox-accounts"][data-provider="claude"]'));
    assert.deepEqual(run.openedAccounts.providers, [undefined, "claude"]);
  });

  /** A Gemini account, which signs in through Antigravity on this machine. */
  const geminiSignIn = () =>
    makeAccount({ id: "acc-gemini", provider: "gemini", label: "Gemini", config_dir: "" });
  const NOT_YET = ["✗", "Codex", "signed in on this machine only"];
  const VIA_SYNC = ["✓", "Codex", "ready via CLI login sync"];
  const enableButton = (run: ModalRun) => run.action("enable-sandbox-login-sync");

  it("turns CLI login sync on with one press, and the provider is ready", async () => {
    const run = await connected(
      { accounts: [codexSignIn()] },
      storingDaemon(hostWithLogins(), { name: "boat.dev" }),
    );
    assert.deepEqual(accountSays(run, "codex"), NOT_YET);
    assert.equal(accountsNote(run)?.getAttribute("data-sandbox-accounts"), "needs_attention");
    const enable = enableButton(run);
    assert.equal(enable?.textContent, "Enable CLI login sync on boat.dev");
    assert.ok(enable?.closest("[data-sandbox-accounts]"), "the button is inside the accounts card");
    // The button says what it does before it is pressed, and whose login it copies.
    const hint = run.host.querySelector(".sbx-login-offer-hint");
    const hintId = hint?.getAttribute("id") ?? "";
    assert.ok(hintId.length > 0, "the hint has a name the button can point at");
    assert.equal(enable?.getAttribute("aria-describedby"), hintId);
    assert.equal(
      hint?.textContent,
      "Copies the CLI login file of Codex from this machine into this profile's VMs (mode 0600), for every Captain and crewmate on it. It is never copied back, and it is switched off again under Edit → More options → Agent logins.",
    );
    assert.equal(run.daemon.updated.length, 0, "nothing is switched on before the press");
    // why: the button is the advice, so the same thing is not said in a sentence above it
    assertAbsent(run.host, '[data-sandbox-account-fix="codex"]');
    // why: copying a login is a choice to make with open eyes, so the filled button stays the step's own next action
    assert.equal(enable?.className.includes("btn-pill-accent"), false);

    await pressFocused(enable);
    assert.deepEqual(run.daemon.updated, [
      { id: "sbx-new-1", body: { extra_config_json: '{"type":"default","sync_cli_logins":true}' } },
    ]);
    assert.deepEqual(accountSays(run, "codex"), VIA_SYNC);
    assert.equal(accountLine(run, "codex")?.getAttribute("data-state"), "ready");
    assert.equal(accountsNote(run)?.getAttribute("data-sandbox-accounts"), "ready");
    assertAbsent(run.host, "[data-sandbox-login-offer]");
    assertAbsent(run.host, ".sbx-account-fix");
    const on = run.host.querySelector("[data-sandbox-login-on]");
    assert.equal(
      on?.querySelector('[role="status"]')?.textContent,
      "CLI login sync is on for boat.dev: the login file is copied one way into its VMs before a turn.",
    );
    assert.deepEqual(
      run.saved.profiles.map((profile) => [profile.id, profile.extra_config_json]),
      [
        ["sbx-new-1", '{"type":"default"}'],
        ["sbx-new-1", '{"type":"default","sync_cli_logins":true}'],
      ],
      "the page is handed the profile as it is stored now",
    );
    // why: the button that was pressed gave way to its opposite, and the keyboard goes with it instead of being left behind the dialog
    assertKeyboardInDialog(run.host);
    assertFocused(run.action("disable-sandbox-login-sync"));
    assert.equal(run.step(), "connected");
    assert.equal(run.closed.count, 0);
  });

  it("turns it off again from the same note", async () => {
    const run = await connected(
      { accounts: [codexSignIn()] },
      storingDaemon(hostWithLogins(), { name: "boat.dev" }),
    );
    await pressFocused(enableButton(run));
    const off = run.action("disable-sandbox-login-sync");
    assert.equal(off?.textContent, "Turn off");

    await pressFocused(off);
    assert.deepEqual(run.daemon.updated[1], {
      id: "sbx-new-1",
      body: { extra_config_json: '{"type":"default"}' },
    });
    assert.deepEqual(accountSays(run, "codex"), NOT_YET);
    assertAbsent(run.host, "[data-sandbox-login-on]");
    assert.equal(enableButton(run)?.textContent, "Enable CLI login sync on boat.dev");
    assertKeyboardInDialog(run.host);
    assertFocused(enableButton(run), "the keyboard is on the button that turns it back on");
  });

  it("leaves the keyboard where a person moved it while the switch was on its way", async () => {
    const daemon = storingDaemon(hostWithLogins(), { name: "boat.dev" });
    const run = await connected({ accounts: [codexSignIn()] }, daemon);
    const hold = gate();
    daemon.holdUpdate = hold.wait;
    await pressFocused(enableButton(run));
    const list = targetList(run);
    assert.ok(list);
    list.focus();
    hold.open();
    await settle();
    assert.deepEqual(accountSays(run, "codex"), VIA_SYNC);
    assertFocused(targetList(run), "the keyboard is not pulled away from the list");
  });

  it("says so when the daemon refuses the switch, and claims nothing", async () => {
    const daemon = storingDaemon(hostWithLogins(), { name: "boat.dev" });
    const run = await connected({ accounts: [codexSignIn()] }, daemon);
    daemon.refuseUpdate = new CaptainApiError("E_FORBIDDEN", "Only an administrator can do that.", "", 403);
    await pressFocused(enableButton(run));
    const problem = run.host.querySelector("[data-sandbox-login-error]");
    assert.equal(problem?.getAttribute("role"), "alert");
    assert.ok(problem?.textContent.includes("Only an administrator can do that."), problem?.textContent);
    assert.deepEqual(accountSays(run, "codex"), NOT_YET);
    assertAbsent(run.host, "[data-sandbox-login-on]");
    assert.equal(run.saved.count, 1, "the page is told of no change");
    // The button is still there, with the keyboard on it, to try again.
    assertFocused(enableButton(run));
    assert.equal(enableButton(run)?.textContent, "Enable CLI login sync on boat.dev");

    daemon.refuseUpdate = null;
    await press(enableButton(run));
    assertAbsent(run.host, "[data-sandbox-login-error]");
    assert.deepEqual(accountSays(run, "codex"), VIA_SYNC);
  });

  it("takes one press while the switch is on its way to the daemon", async () => {
    const daemon = storingDaemon(hostWithLogins(), { name: "boat.dev" });
    const run = await connected({ accounts: [codexSignIn()] }, daemon);
    const hold = gate();
    daemon.holdUpdate = hold.wait;
    await pressFocused(enableButton(run));
    const waiting = enableButton(run);
    assert.equal(waiting?.textContent, "Enabling…");
    assert.equal(waiting?.getAttribute("aria-disabled"), "true");
    // why: a button that is switched off drops the keyboard onto the page behind the dialog
    assert.equal(waiting?.disabled, false);
    assertFocused(waiting);
    await press(waiting);
    assert.equal(daemon.updated.length, 1, "a second press sends nothing");
    assert.deepEqual(accountSays(run, "codex"), NOT_YET, "nothing is claimed before the daemon answers");

    hold.open();
    await settle();
    assert.deepEqual(accountSays(run, "codex"), VIA_SYNC);
    assertAbsent(run.host, '[data-action="enable-sandbox-login-sync"]');
  });

  it("shows a profile that was saved with the switch on as copying its logins", async () => {
    const daemon = storingDaemon(hostWithLogins(), { name: "boat.dev" });
    const run = await openModal(
      { initialKind: "boat", projects, missions, accounts: [codexSignIn()] },
      daemon,
    );
    await run.openMore();
    await flip(run.action("toggle-sandbox-login-sync"), true);
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.created[0]?.extra_config_json, '{"type":"default","sync_cli_logins":true}');
    assert.equal(run.step(), "connected");
    assert.deepEqual(accountSays(run, "codex"), VIA_SYNC);
    assertAbsent(run.host, "[data-sandbox-login-offer]");
    assert.ok(run.host.querySelector("[data-sandbox-login-on]"), "it says that the sync is on");
    assert.equal(run.daemon.updated.length, 0);
  });

  it("keeps Antigravity marked as a daemon on this machine, with the sync off and on", async () => {
    const run = await connected(
      { accounts: [codexSignIn(), geminiSignIn()] },
      storingDaemon(hostWithLogins(), { name: "boat.dev" }),
    );
    const daemonOnly = ["✗", "Gemini", "Antigravity (agy): local daemon on this machine only"];
    assert.deepEqual(accountSays(run, "gemini"), daemonOnly);
    assert.equal(accountLine(run, "gemini")?.getAttribute("data-state"), "local_daemon");
    assert.equal(accountLine(run, "gemini")?.querySelector("code")?.textContent, "agy");
    // The offer names the login that can be copied, and never the one a daemon keeps.
    const hint = run.host.querySelector(".sbx-login-offer-hint")?.textContent ?? "";
    assert.ok(hint.startsWith("Copies the CLI login file of Codex from this machine"), hint);
    assert.equal(/Gemini|Antigravity/.test(hint), false, hint);
    // What the button cannot fix is still said in words, next to it.
    assert.deepEqual(
      run.host.querySelectorAll("[data-sandbox-account-fix]").map((el) => el.getAttribute("data-sandbox-account-fix")),
      ["gemini"],
    );

    await pressFocused(enableButton(run));
    assert.deepEqual(accountSays(run, "codex"), VIA_SYNC);
    assert.deepEqual(accountSays(run, "gemini"), daemonOnly, "the sync does nothing for a sign-in that is no file");
    assert.equal(accountsNote(run)?.getAttribute("data-sandbox-accounts"), "needs_attention");
    assert.equal(
      run.host.querySelector('[data-sandbox-account-fix="gemini"]')?.textContent,
      `${AGY_REASON} Run its agents on this machine, or use a VM image where agy is already signed in.`,
    );
    // why: the console has no Gemini account to add that a VM could use
    assertAbsent(run.host, '[data-action="open-sandbox-accounts"]');
  });

  it("offers no switch for a sign-in that is not a file", async () => {
    const run = await connected({ accounts: [geminiSignIn()] }, storingDaemon(hostWithLogins()));
    assert.equal(accountLine(run, "gemini")?.getAttribute("data-state"), "local_daemon");
    assertAbsent(run.host, "[data-sandbox-login-offer]");
    assertAbsent(run.host, '[data-action="enable-sandbox-login-sync"]');
  });

  it("offers no switch while this machine has not been looked at", async () => {
    // why: turning the sync on for a login nobody has found would read as a fix and sign no agent in
    const run = await connected({ accounts: [codexSignIn()] });
    assert.deepEqual(accountSays(run, "codex"), NOT_YET);
    assertAbsent(run.host, "[data-sandbox-login-offer]");
  });

  it("offers no switch when this machine holds no login to copy", async () => {
    const reason = "No `auth.json` was found where this Codex account keeps its login on this machine.";
    const fix = "Sign in to Codex on this machine, or add an account with a token that can be passed into a VM.";
    const none = hostWithLogins({
      codex: {
        available: false,
        syncable: false,
        state: "not_found",
        reason,
        fix,
        accounts: [{ account_id: "acc-codex", state: "not_found", reason, fix }],
      },
    });
    const run = await connected({ accounts: [codexSignIn()] }, storingDaemon(none));
    assert.deepEqual(accountSays(run, "codex"), NOT_YET);
    assertAbsent(run.host, "[data-sandbox-login-offer]");
  });

  it("says in plain words when agents in the VM cannot reach Helmroom", async () => {
    const run = await connected();
    const solo = run.host.querySelector("[data-sandbox-solo]");
    assert.ok(solo, "no Callback URL was set");
    assert.equal(solo.getAttribute("role"), "note");
    assert.equal(solo.querySelector(".sbx-solo-tag")?.textContent, "Crew access");
    const words = solo.querySelector(".sbx-solo-text")?.textContent ?? "";
    assert.ok(words.startsWith("Solo mode"), words);
    assert.ok(words.includes("cannot spawn crewmates"), words);
    const set = run.action("edit-sandbox-callback");
    assert.equal(set?.textContent, "Set a Callback URL");
    await press(set);
    assert.deepEqual(run.edits, [["sbx-new-1", "sbx-callback"]], "the edit opens on that very box");
  });

  it("says nothing about crew access once the VM can call Helmroom back", async () => {
    const run = await openModal({ initialKind: "boat", projects, missions });
    await run.openMore();
    await type(run.host.querySelector("#sbx-callback"), "https://helmroom.internal:7447");
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.created[0]?.callback_url, "https://helmroom.internal:7447");
    assert.equal(run.step(), "connected");
    assertAbsent(run.host, "[data-sandbox-solo]");
  });

  it("closes with one plain button when there is nowhere to use the profile yet", async () => {
    const run = await connected({ projects: [], missions: [] });
    assertAbsent(run.host, "#sbx-assign-target");
    assert.ok(run.host.querySelector(".sbx-assign .m-hint")?.textContent.startsWith("There is no project or Captain yet."));
    const done = run.action("sandbox-connect-done");
    assert.equal(done?.textContent, "Done");
    assert.equal(closeNote(run), "");
    assertFocused(done);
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
    // why: the provider leads, so it is what stays when the line is cut short
    assert.equal(run.host.querySelector(".modal-subtitle")?.textContent, "boat.dev · Staging");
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
    assert.equal(run.action("test-sandbox-connection")?.textContent, "Test connection");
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
    assert.equal(run.closed.count, 0);
  });

  it("shows a refused test of unsaved changes in plain words, and marks the stored key", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    run.daemon.preview = previewAnswer(false, REFUSED);
    await pressFocused(run.action("test-sandbox-connection"));

    const failed = run.host.querySelector('.sbx-foot [data-sandbox-preview="failed"]');
    assert.ok(failed);
    const alert = failed.querySelector(".sbx-error");
    assert.equal(alert?.getAttribute("role"), "alert");
    assert.equal(alert?.childNodes[0]?.textContent, REFUSED_LEAD);
    assert.equal(
      alert?.querySelector(".sbx-error-hint")?.textContent,
      "Nothing was changed. Check the settings above, then test again.",
    );
    const details = alert?.querySelector("details.sbx-error-details");
    assert.equal(details?.querySelector("summary")?.textContent, "Show details");
    assert.equal(details?.querySelector(".sbx-error-detail")?.textContent, REFUSED_DETAIL);

    // The key that was refused is the stored one, so its line says so and offers the way out.
    const key = run.host.querySelector('[data-sandbox-secret="stored"]');
    assert.ok(key?.querySelector(".sbx-cred-bad"));
    assertAbsent(key, ".sbx-cred-mark", "no tick beside a key that was just refused");
    assert.equal(
      key?.querySelector("#sbx-secret-error")?.textContent,
      "The stored key was not accepted. Replace it with a new one.",
    );
    assert.equal(run.action("replace-sandbox-secret")?.getAttribute("aria-describedby"), "sbx-secret-error");
    assert.equal(run.closed.count, 0);
    assert.equal(run.daemon.updated.length, 0);
    assertFocused(run.action("test-sandbox-connection"), "the keyboard is back on the button that was pressed");

    // A provider that is down is no fault of the key, and the key is left alone.
    run.daemon.preview = previewAnswer(
      false,
      "boat is having trouble on its side.\nChecking the boat API key failed: HTTP 502 Bad Gateway",
    );
    await press(run.action("test-sandbox-connection"));
    assert.equal(
      run.host.querySelector('[data-sandbox-preview="failed"] .sbx-error')?.childNodes[0]?.textContent,
      "boat is having trouble on its side.",
    );
    assertAbsent(run.host, "#sbx-secret-error");
    assert.ok(run.host.querySelector('[data-sandbox-secret="stored"] .sbx-cred-ok'));
  });

  it("drops a test of unsaved changes as soon as the settings change", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    const status = () => run.host.querySelector("[data-sandbox-status]")?.textContent;
    const slow = gate();
    run.daemon.holdPreview = slow.wait;
    await pressFocused(run.action("test-sandbox-connection"));
    assert.equal(run.daemon.previews.length, 1);
    assert.equal(status(), "Testing connection to boat.dev…");
    assert.equal(run.action("test-sandbox-connection")?.disabled, true, "one test at a time");
    assert.equal(run.action("test-sandbox-connection")?.textContent, "Test connection");
    // why: a test changes nothing, so the form stays usable and the dialog can be closed while it runs
    assert.equal(run.host.querySelector("fieldset.sbx-fieldset")?.hasAttribute("disabled"), false);
    assert.equal(run.host.querySelector(".modal-head .icon-btn")?.disabled, false);
    assert.equal(run.action("save-sandbox-profile")?.disabled, false);

    // An edit makes the answer on its way an answer about other settings.
    await press(run.host.querySelector('[data-sandbox-size="large"]'));
    assert.equal(run.daemon.previewSignals[0]?.aborted, true, "the request is cancelled");
    assert.equal(status(), "");
    assert.equal(run.action("test-sandbox-connection")?.disabled, false);
    slow.open();
    await settle();
    assertAbsent(run.host, "[data-sandbox-preview]", "the late answer is never shown");
    assertAbsent(run.host, ".sbx-foot .sbx-error");

    // The next test is about what is on screen, and its answer goes with the next edit.
    run.daemon.holdPreview = null;
    await press(run.action("test-sandbox-connection"));
    assert.equal(run.daemon.previews.length, 2);
    assert.equal(run.daemon.previews[1]?.extra_config_json, '{"type":"large","workspace_dir":"/work"}');
    assert.ok(run.host.querySelector('[data-sandbox-preview="ok"]'));
    await press(run.host.querySelector('[data-sandbox-size="small"]'));
    assertAbsent(run.host, "[data-sandbox-preview]", "an answer belongs to the settings it was asked about");
  });

  it("never shows that the connection works beside a mistake in the form", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    await run.openMore();
    const slow = gate();
    run.daemon.holdPreview = slow.wait;
    await press(run.action("test-sandbox-connection"));
    // The address is replaced while the test of the old one is still on its way.
    await type(run.host.querySelector("#sbx-endpoint"), "not-a-url");
    slow.open();
    await settle();
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.updated.length, 0);
    assert.ok(
      run.host.querySelector(".sbx-foot [role=alert]")?.textContent.includes("Fix the marked fields"),
    );
    assertAbsent(run.host, "[data-sandbox-preview]");
    assert.equal(run.host.querySelector("#sbx-endpoint")?.getAttribute("aria-invalid"), "true");
  });

  it("saves over a test that is still running", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    await press(run.host.querySelector('[data-sandbox-size="xlarge"]'));
    run.daemon.holdPreview = gate().wait;
    await press(run.action("test-sandbox-connection"));
    assert.equal(run.daemon.previews.length, 1);

    // why: saving is the newer wish, so the test is dropped instead of holding the save back
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.previewSignals[0]?.aborted, true);
    assert.equal(run.daemon.updated.length, 1);
    assert.equal(run.closed.count, 1);
  });

  it("sends only what changed, and keeps the settings it has no control for", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    await press(run.host.querySelector('[data-sandbox-size="xlarge"]'));
    await press(run.action("save-sandbox-profile"));
    assert.deepEqual(run.daemon.updated, [
      { id: "sbx-7", body: { extra_config_json: '{"type":"xlarge","workspace_dir":"/work"}' } },
    ]);
    assert.deepEqual(
      run.saved.profiles.map((profile) => profile.id),
      ["sbx-7"],
      "the page is handed the profile the daemon answered with",
    );
    assert.equal(run.closed.count, 1);
  });

  it("sends nothing at all when nothing changed", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.updated.length, 0);
    assert.equal(run.saved.count, 0, "nothing was saved, so the page is told nothing");
    assert.equal(run.closed.count, 1);
  });

  it("stays open and says that it is saving until the change is stored", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    const slow = gate();
    run.daemon.holdUpdate = slow.wait;
    await press(run.host.querySelector('[data-sandbox-size="small"]'));
    await pressFocused(run.action("save-sandbox-profile"));

    assert.equal(run.host.querySelector("[data-sandbox-status]")?.textContent, "Saving…");
    assert.equal(run.action("save-sandbox-profile")?.textContent, "Save changes");
    assert.equal(run.host.querySelector("fieldset.sbx-fieldset")?.hasAttribute("disabled"), true);
    assert.equal(run.host.querySelector(".modal-head .icon-btn")?.disabled, true);
    assert.equal(run.action("test-sandbox-connection")?.disabled, true);
    await pressKey("Escape");
    assert.equal(run.closed.count, 0);
    assertKeyboardInDialog(run.host);

    slow.open();
    await settle();
    assert.equal(run.saved.count, 1);
    assert.equal(run.closed.count, 1);
  });

  it("keeps the dialog open when a change is refused, and says what became of it", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    const hint = () => run.host.querySelector(".sbx-foot .sbx-error .sbx-error-hint")?.textContent ?? "";
    await type(run.host.querySelector("#sbx-name"), "Production");
    run.daemon.refuseUpdate = new CaptainApiError(
      "E_CONFLICT",
      "A sandbox profile named 'Production' already exists.",
      "",
      409,
    );
    await pressFocused(run.action("save-sandbox-profile"));
    assert.equal(run.closed.count, 0);
    assert.equal(run.saved.count, 0);
    assert.equal(run.uncertain.count, 0);
    assert.equal(hint(), "Nothing was changed.");
    assertFocused(run.action("save-sandbox-profile"), "the keyboard is back on the button that was pressed");

    // An answer that never came leaves it open whether the change was stored.
    run.daemon.refuseUpdate = new CaptainApiError(
      "E_TIMEOUT",
      "Request timed out while waiting on the Helmroom daemon.",
      "",
      504,
    );
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.closed.count, 0);
    assert.equal(run.uncertain.count, 1, "the page reads the profile again");
    assert.equal(
      hint(),
      "The changes may have been saved all the same, so look at the profile before trying again.",
    );
  });

  it("opens on the Callback URL when asked to", async () => {
    const run = await openModal({
      editing: stored(),
      profiles: [stored()],
      focusInputId: "sbx-callback",
    });
    const box = run.host.querySelector("#sbx-callback");
    assert.ok(box, "More options opened by itself");
    assertFocused(box);
    assert.ok(box.closest('[data-sandbox-more-group="connection"]'));
    assert.equal(box.getAttribute("aria-describedby"), "sbx-callback-hint");
    assert.ok(run.host.querySelector("#sbx-callback-hint")?.textContent.includes("Solo mode"));
  });

  it("keeps the keyboard on the stored key while it is set to be removed and kept again", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    await pressFocused(run.action("clear-sandbox-secret"));
    const keep = run.host.querySelector("#sbx-secret");
    assert.equal(keep?.textContent, "Keep stored key");
    assertFocused(keep, "the way back from the removal");
    await pressFocused(keep);
    assertFocused(run.action("replace-sandbox-secret"), "the stored key, as it was");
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

  it("keeps the boxd token with the connection settings, and remembers that it is being replaced", async () => {
    const boxd = makeProfile({ id: "sbx-11", kind: "boxd", name: "boxd.sh", has_secret: true });
    const run = await openModal({ editing: boxd, profiles: [boxd] });
    // why: a token signs the boxd program in and never stands in for it, so it is not asked for up front
    assertAbsent(run.host, "[data-sandbox-secret]");
    await run.openMore();
    assert.ok(
      run.host.querySelector('[data-sandbox-more-group="connection"] [data-sandbox-secret="stored"]'),
    );
    await pressFocused(run.action("replace-sandbox-secret"));
    assert.ok(run.host.querySelector('[data-sandbox-secret="input"]'));
    assertFocused(run.host.querySelector("#sbx-secret"), "the box that took the place of the button");

    // Closing More options and opening it again keeps the box a box.
    const toggle = run.host.querySelector('[data-sandbox-disclosure="sbx-more"] .sbx-advanced-toggle');
    await press(toggle);
    assertAbsent(run.host, "[data-sandbox-secret]");
    await press(toggle);
    assert.ok(
      run.host.querySelector('[data-sandbox-disclosure="sbx-more"] [data-sandbox-secret="input"]'),
      "the token box is still a box",
    );
  });

  it("holds back a test of a boxd profile while the host has no boxd program", async () => {
    const boxd = makeProfile({ id: "sbx-14", kind: "boxd", name: "boxd.sh" });
    const run = await openModal({ editing: boxd, profiles: [boxd] }, makeDaemon(BARE_HOST));
    assert.ok(run.host.querySelector('[data-sandbox-cli="missing"]'));
    const test = () => run.action("test-sandbox-connection");
    assert.equal(test()?.disabled, true);
    assert.equal(test()?.getAttribute("aria-describedby"), "sbx-test-blocked");
    assert.equal(run.action("save-sandbox-profile")?.disabled, false, "a change can still be saved");

    // A program of the person's own choosing is taken on trust.
    await run.openMore();
    await type(run.host.querySelector("#sbx-cli"), "/opt/boxd");
    assert.ok(run.host.querySelector('[data-sandbox-cli="custom"]'));
    assert.equal(test()?.disabled, false);
    assertAbsent(run.host, "#sbx-test-blocked");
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

  it("says that nothing was changed when a test could not be run at all", async () => {
    const run = await openModal({ editing: stored(), profiles: [stored()] });
    run.daemon.refusePreview = new CaptainApiError(
      "E_TIMEOUT",
      "Request timed out while waiting on the Helmroom daemon.",
      "",
      504,
    );
    await pressFocused(run.action("test-sandbox-connection"));
    const alert = run.host.querySelector(".sbx-foot .sbx-error");
    assert.equal(alert?.getAttribute("role"), "alert");
    assert.equal(alert?.childNodes[0]?.textContent, "Request timed out while waiting on the Helmroom daemon.");
    // why: a test stores nothing, so a lost answer leaves nothing to look up
    assert.equal(alert?.querySelector(".sbx-error-hint")?.textContent, "Nothing was changed.");
    assert.equal(run.uncertain.count, 0);
    assertAbsent(run.host, "[data-sandbox-preview]");
    assert.equal(run.closed.count, 0);
    assertFocused(run.action("test-sandbox-connection"), "the keyboard is back on the button that was pressed");
  });

  it("closes on a stored change even when the page stumbles over it", async () => {
    const told: string[] = [];
    const run = await openModal({
      editing: stored(),
      profiles: [stored()],
      onSaved: async (profile) => {
        told.push(profile.id);
        throw new Error("the page could not draw its list");
      },
    });
    await press(run.host.querySelector('[data-sandbox-size="large"]'));
    await press(run.action("save-sandbox-profile"));
    assert.deepEqual(told, ["sbx-7"]);
    assert.equal(run.daemon.updated.length, 1);
    assert.equal(run.closed.count, 1, "the change was stored, so the dialog is done");
    assertAbsent(run.host, ".sbx-foot .sbx-error", "nothing says the save failed");
  });
});

describe("the switch that copies CLI logins, in the form of a profile", () => {
  const HELP =
    "Copies your local CLI login file (auth.json / .credentials.json, mode 0600) one-way into VMs on this profile so Codex, Claude, and Grok subscriptions work automatically for every Captain and crewmate — never synced back to your machine.";

  const card = (run: ModalRun) => run.host.querySelector("[data-sandbox-login-sync]");
  const box = (run: ModalRun) => run.action("toggle-sandbox-login-sync");
  const chips = (run: ModalRun) => run.host.querySelector('[data-sandbox-pills="sbx-login-providers"]');
  const chip = (run: ModalRun, id: string) =>
    chips(run)?.querySelector(`[data-sandbox-choice="${id}"]`) ?? null;
  /** The chips that are pressed in, by what they say. */
  const pressed = (run: ModalRun) =>
    (chips(run)?.querySelectorAll("button") ?? [])
      .filter((button) => button.getAttribute("aria-pressed") === "true")
      .map((button) => button.textContent);

  /** A profile that already copies the logins of the providers named; none named means all of them. */
  const copying = (providers: readonly string[] = []) =>
    makeProfile({
      id: "sbx-9",
      name: "Lab",
      has_secret: true,
      extra_config_json: JSON.stringify({
        type: "default",
        note: "mine",
        sync_cli_logins: true,
        ...(providers.length > 0 ? { sync_cli_providers: providers } : {}),
      }),
    });

  it("is off until someone turns it on, and says what it copies and where", async () => {
    const run = await openModal({ initialKind: "boat" });
    await run.openMore();
    assert.equal(card(run)?.getAttribute("data-sandbox-login-sync"), "off");
    assert.ok(card(run)?.closest('[data-sandbox-more-group="logins"]'), "it sits under Agent logins");
    assert.equal(card(run)?.querySelector(".toggle-title")?.textContent, "Sync local CLI logins into VMs");
    assert.equal(run.host.querySelector("#sbx-login-sync-help")?.textContent, HELP);
    assert.equal(box(run)?.getAttribute("aria-describedby"), "sbx-login-sync-help");
    assert.equal(box(run)?.getAttribute("type"), "checkbox");
    assertAbsent(run.host, '[data-sandbox-pills="sbx-login-providers"]', "no provider is asked about while it is off");

    await flip(box(run), true);
    assert.equal(card(run)?.getAttribute("data-sandbox-login-sync"), "on");
    assert.deepEqual(
      (chips(run)?.querySelectorAll("button") ?? []).map((button) => button.textContent),
      ["All supported", "Codex", "Claude", "Grok", "Gemini CLI"],
    );
    assert.deepEqual(pressed(run), ["All supported"]);
    assert.equal(chips(run)?.getAttribute("role"), "group");
    assert.equal(chips(run)?.getAttribute("aria-labelledby"), "sbx-login-providers-label");
    assert.equal(run.host.querySelector("#sbx-login-providers-label")?.textContent, "Copy the login of");
    assert.equal(chips(run)?.getAttribute("aria-describedby"), "sbx-login-providers-hint");
    assert.ok(
      run.host.querySelector("#sbx-login-providers-hint")?.textContent.startsWith("Every provider whose login is a file"),
    );

    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.created[0]?.extra_config_json, '{"type":"default","sync_cli_logins":true}');
  });

  it("copies only the providers that are picked, and never widens that list by itself", async () => {
    const run = await openModal({ initialKind: "boat" });
    await run.openMore();
    await flip(box(run), true);

    await press(chip(run, "claude"));
    assert.deepEqual(pressed(run), ["Claude"]);
    await press(chip(run, "codex"));
    assert.deepEqual(pressed(run), ["Codex", "Claude"]);
    assert.ok(
      run.host.querySelector("#sbx-login-providers-hint")?.textContent.startsWith("Only the providers picked here."),
    );
    await press(chip(run, "codex"));
    assert.deepEqual(pressed(run), ["Claude"]);

    // why: an empty list means every provider, so taking the last one out turns the copy off instead of widening it
    await pressFocused(chip(run, "claude"));
    assert.equal(card(run)?.getAttribute("data-sandbox-login-sync"), "off");
    assertAbsent(run.host, '[data-sandbox-pills="sbx-login-providers"]');
    assertFocused(box(run), "the chip that was pressed is gone, and the switch it turned off has the keyboard");
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.created[0]?.extra_config_json, '{"type":"default"}');
  });

  it("sends the providers that were picked, in one order, and all of them again on request", async () => {
    const run = await openModal({ initialKind: "boat" });
    await run.openMore();
    await flip(box(run), true);
    await press(chip(run, "grok"));
    await press(chip(run, "codex"));
    await press(run.action("save-sandbox-profile"));
    assert.equal(
      run.daemon.created[0]?.extra_config_json,
      '{"type":"default","sync_cli_logins":true,"sync_cli_providers":["codex","grok"]}',
    );

    const other = await openModal({ initialKind: "boat" });
    await other.openMore();
    await flip(box(other), true);
    await press(chip(other, "grok"));
    await press(chip(other, "all"));
    assert.deepEqual(pressed(other), ["All supported"]);
    await press(other.action("save-sandbox-profile"));
    assert.equal(other.daemon.created[0]?.extra_config_json, '{"type":"default","sync_cli_logins":true}');
  });

  it("keeps the chip of a login that cannot be copied in reach, and says why it does nothing", async () => {
    const run = await openModal({ initialKind: "boat" }, makeDaemon(hostWithLogins()));
    await run.openMore();
    await flip(box(run), true);
    const gemini = chip(run, "gemini");
    assert.equal(gemini?.textContent, "Gemini CLI");
    assert.equal(gemini?.getAttribute("aria-disabled"), "true");
    // why: a chip that is switched off is passed over by Tab, and then its reason is never heard
    assert.equal(gemini?.disabled, false);
    assert.equal(gemini?.getAttribute("title"), AGY_REASON);
    assert.equal(gemini?.getAttribute("aria-describedby"), "sbx-login-note-gemini");
    const note = run.host.querySelector("#sbx-login-note-gemini");
    assert.equal(note?.getAttribute("data-sandbox-login-note"), "gemini");
    assert.equal(
      note?.textContent,
      `Gemini CLI ${AGY_REASON} Run its agents on this machine, or use a VM image where agy is already signed in.`,
    );
    assert.equal(run.host.querySelectorAll("[data-sandbox-login-note]").length, 1, "only that one has a note");
    // A login that can be copied, and one nothing is known about, are both free to pick.
    assert.equal(chip(run, "codex")?.getAttribute("aria-disabled"), null);
    assert.equal(chip(run, "claude")?.getAttribute("aria-disabled"), null);

    await pressFocused(gemini);
    assert.deepEqual(pressed(run), ["All supported"], "pressing it changes nothing");
    assertFocused(chip(run, "gemini"));
  });

  it("keeps every other driver setting when the switch is turned, in both directions", async () => {
    const plain = makeProfile({
      id: "sbx-7",
      name: "Staging",
      has_secret: true,
      extra_config_json: '{"type":"default","workspace_dir":"/work","note":"mine"}',
    });
    const run = await openModal({ editing: plain, profiles: [plain] });
    await run.openMore();
    assert.equal(card(run)?.getAttribute("data-sandbox-login-sync"), "off");
    await flip(box(run), true);
    await press(run.action("save-sandbox-profile"));
    assert.deepEqual(run.daemon.updated, [
      {
        id: "sbx-7",
        body: {
          extra_config_json: '{"type":"default","workspace_dir":"/work","note":"mine","sync_cli_logins":true}',
        },
      },
    ]);

    const stored = copying(["codex", "claude"]);
    const back = await openModal({ editing: stored, profiles: [stored] });
    await back.openMore();
    assert.equal(card(back)?.getAttribute("data-sandbox-login-sync"), "on");
    assert.deepEqual(pressed(back), ["Codex", "Claude"]);
    await flip(box(back), false);
    assert.equal(card(back)?.getAttribute("data-sandbox-login-sync"), "off");
    await press(back.action("save-sandbox-profile"));
    assert.deepEqual(back.daemon.updated, [
      { id: "sbx-9", body: { extra_config_json: '{"type":"default","note":"mine"}' } },
    ]);
  });

  it("sends nothing about the switch when it was not touched", async () => {
    const stored = copying(["grok"]);
    const run = await openModal({ editing: stored, profiles: [stored] });
    await press(run.host.querySelector('[data-sandbox-size="large"]'));
    await press(run.action("save-sandbox-profile"));
    assert.deepEqual(run.daemon.updated, [
      {
        id: "sbx-9",
        body: {
          extra_config_json:
            '{"type":"large","note":"mine","sync_cli_logins":true,"sync_cli_providers":["grok"]}',
        },
      },
    ]);
  });

  it("lets a provider be taken out of the list even when its login cannot be copied now", async () => {
    const stored = copying(["codex", "gemini"]);
    const run = await openModal({ editing: stored, profiles: [stored] }, makeDaemon(hostWithLogins()));
    await run.openMore();
    assert.deepEqual(pressed(run), ["Codex", "Gemini CLI"]);
    assert.equal(chip(run, "gemini")?.getAttribute("aria-disabled"), null, "what is in the list can be taken out");

    await pressFocused(chip(run, "gemini"));
    assert.deepEqual(pressed(run), ["Codex"]);
    assert.equal(chip(run, "gemini")?.getAttribute("aria-disabled"), "true");
    assertFocused(chip(run, "gemini"), "the chip keeps the keyboard, though it now does nothing");
    await press(chip(run, "gemini"));
    assert.deepEqual(pressed(run), ["Codex"], "it is not put back by a second press");

    await press(run.action("save-sandbox-profile"));
    assert.deepEqual(run.daemon.updated, [
      {
        id: "sbx-9",
        body: {
          extra_config_json:
            '{"type":"default","note":"mine","sync_cli_logins":true,"sync_cli_providers":["codex"]}',
        },
      },
    ]);
  });

  it("changes nothing while the driver settings are not valid JSON, and shows them instead", async () => {
    const plain = makeProfile({ id: "sbx-8", name: "Staging", has_secret: true });
    const run = await openModal({ editing: plain, profiles: [plain] });
    await run.openMore(true);
    await type(run.host.querySelector("#sbx-extra"), '{"workspace_dir":');
    await flip(box(run), true);

    const json = run.host.querySelector("#sbx-extra");
    assert.ok(json instanceof FakeTextControl);
    assert.equal(json.value, '{"workspace_dir":', "the text is left as typed");
    assert.equal(card(run)?.getAttribute("data-sandbox-login-sync"), "off");
    assertFocused(json);
    assert.ok(
      json.closest(".m-field")?.querySelector(".sbx-field-error")?.textContent.includes("not valid JSON"),
    );
    assert.equal(run.daemon.updated.length, 0);
  });

  it("refuses a switch value the daemon would refuse, written by hand", async () => {
    const plain = makeProfile({ id: "sbx-8", name: "Staging", has_secret: true });
    const run = await openModal({ editing: plain, profiles: [plain] });
    await run.openMore(true);
    await type(run.host.querySelector("#sbx-extra"), '{"sync_cli_logins":"yes"}');
    // why: only the JSON value true turns the copy on, so a word that looks like yes leaves it off
    assert.equal(card(run)?.getAttribute("data-sandbox-login-sync"), "off");
    await press(run.action("save-sandbox-profile"));
    assert.equal(run.daemon.updated.length, 0);
    const json = run.host.querySelector("#sbx-extra");
    assert.equal(
      json?.closest(".m-field")?.querySelector(".sbx-field-error")?.textContent,
      "sync_cli_logins must be true or false.",
    );
  });
});
