import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { ComponentProps } from "react";
import type { TerminalKillResult, TerminalSession } from "../src/terminal/terminalApi";
import { FakeEvent, FakeTextControl, installFakeDom, userInput, type FakeElement } from "./helpers/fakeDom";
import {
  REPO_ROOT,
  SHARED_ROOT,
  apiError,
  controlsSent,
  deferred,
  fakeTerminalBackend,
  inputSent,
  makeSession,
  metaFrame,
  outputFrame,
  patternBytes,
  type FakeSocket,
} from "./helpers/fakeTerminal";
import { installRenderCounter } from "./helpers/renderCounter";

// why: React looks at the document once, as it loads, so the test document has to be in place first
const win = installFakeDom();
const renders = installRenderCounter();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { FORGET_AFTER_MS, TerminalPanel } = await import("../src/terminal/TerminalPanel");
const { PASTE_EVENT_GRACE_MS, TerminalView } = await import("../src/terminal/TerminalView");
const { ACK_MIN_INTERVAL_MS, CHAT_TYPING_HOLD_MS, MAX_QUEUED_INPUT_BYTES } = await import(
  "../src/terminal/terminalController"
);
const { TERMINAL_LAYOUT_STORAGE_KEY, getDrawerState, openDrawer, resetDrawerStates, updateDrawer } = await import(
  "../src/terminal/terminalStore"
);
renders.watch("TerminalPanel", TerminalPanel);
renders.watch("TerminalView", TerminalView);

type PanelProps = ComponentProps<typeof TerminalPanel>;
type BackendOptions = NonNullable<Parameters<typeof fakeTerminalBackend>[0]>;
type ShellSpec = Partial<TerminalSession> & { readonly id: string };

// why: a drawer left mounted by a failed test keeps its timers running, and the run would never end
const mounted: (() => Promise<void>)[] = [];
let missions = 0;

afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
  win.localStorage.clear();
  resetDrawerStates();
  Object.assign(win.document, { visibilityState: "visible" });
});

/** Lets every promise that is ready run, and React draw what they changed. */
async function settle(): Promise<void> {
  await act(async () => {
    await new Promise<void>((resolve) => setImmediate(resolve));
  });
}

/** Lets real time pass, for the few things the drawer times with the clock. */
async function wait(ms: number): Promise<void> {
  await act(async () => {
    await new Promise<void>((resolve) => setTimeout(resolve, ms));
  });
}

async function click(el: FakeElement | null): Promise<void> {
  assert.ok(el, "there is nothing to click");
  await act(async () => {
    el.click();
  });
  await settle();
}

async function press(el: FakeElement | null, key: string, init: Readonly<Record<string, unknown>> = {}): Promise<FakeEvent> {
  assert.ok(el, "there is nothing to press a key on");
  const ev = new FakeEvent("keydown", {
    key,
    shiftKey: false,
    altKey: false,
    ctrlKey: false,
    metaKey: false,
    ...init,
  });
  await act(async () => {
    el.dispatchEvent(ev);
  });
  await settle();
  return ev;
}

async function pointer(el: FakeElement, type: string, clientY: number, init: Readonly<Record<string, unknown>> = {}) {
  await act(async () => {
    el.dispatchEvent(new FakeEvent(type, { button: 0, isPrimary: true, pointerId: 7, clientY, ...init }));
  });
}

function need(el: FakeElement | null, what: string): FakeElement {
  assert.ok(el, `${what} is not on the page`);
  return el;
}

/** Collects what React and the page report as errors while a check runs. */
function watchErrors() {
  const original = console.error;
  const seen: string[] = [];
  console.error = (...args: unknown[]) => {
    seen.push(args.map(String).join(" "));
  };
  return {
    seen,
    restore() {
      console.error = original;
    },
  };
}

interface StartOptions {
  readonly shells?: readonly ShellSpec[];
  readonly backend?: Omit<BackendOptions, "sessions">;
  readonly props?: Partial<PanelProps>;
  /** How tall the center column is. */
  readonly stageHeight?: number;
  /** False builds the page and the daemon and leaves showing the drawer to the test. */
  readonly mount?: boolean;
}

/**
 * Builds the center column the way the app lays it out, a room with a header and a message box above
 * the drawer's own region, and shows the drawer in it with a stand-in daemon. Each call is another
 * Captain, so nothing one test leaves in the drawer's memory reaches the next.
 */
async function start(options: StartOptions = {}) {
  missions += 1;
  const missionId = `m-${missions}`;
  const backend = fakeTerminalBackend({
    ...options.backend,
    sessions: (options.shells ?? []).map((spec, i) =>
      makeSession(spec.id, {
        mission_id: missionId,
        created_at: `2026-12-30T10:00:${String(i).padStart(2, "0")}Z`,
        ...spec,
      }),
    ),
  });
  const doc = win.document;
  const stage = doc.body.appendChild(doc.createElement("div"));
  stage.className = "room-stage";
  stage.metrics.clientHeight = options.stageHeight ?? 900;
  const pane = stage.appendChild(doc.createElement("div"));
  pane.className = "chat-pane";
  const header = pane.appendChild(doc.createElement("header"));
  header.className = "chat-header";
  header.metrics.offsetHeight = 52;
  const wrap = pane.appendChild(doc.createElement("div"));
  wrap.className = "composer-wrap";
  wrap.metrics.offsetHeight = 96;
  const shell = wrap.appendChild(doc.createElement("div"));
  shell.className = "composer-shell";
  const composer = shell.appendChild(doc.createElement("textarea"));
  assert.ok(composer instanceof FakeTextControl);
  const region = stage.appendChild(doc.createElement("section"));
  region.className = "terminal-region";

  let hides = 0;
  let props: PanelProps = {
    missionId,
    captainName: "Ada",
    showCaptain: false,
    theme: "dark",
    stageRef: { current: stage as unknown as HTMLElement },
    onHide: () => {
      hides += 1;
    },
    deps: backend.deps,
    ...options.props,
  };
  const root = createRoot(region as unknown as Element);
  let live = false;

  const t = {
    missionId,
    backend,
    stage,
    pane,
    composer,
    region,
    /** How many times the drawer asked to be hidden. */
    hides: () => hides,
    q: (selector: string) => region.querySelector(selector),
    all: (selector: string) => region.querySelectorAll(selector),
    /** Looks in the whole page, where a dialog is drawn. */
    page: (selector: string) => doc.querySelector(selector),
    action: (name: string) => doc.querySelector(`[data-action="${name}"]`),
    tabs: () => region.querySelectorAll('[role="tab"]'),
    view: () => need(region.querySelector(".terminal-view"), "the shell's view"),
    /** The words beside the target: how the link is doing. */
    status: () => need(region.querySelector(".terminal-status"), "the status").textContent,
    async mount(): Promise<void> {
      await act(async () => {
        root.render(createElement(TerminalPanel, props));
      });
      live = true;
      await settle();
    },
    async rerender(over: Partial<PanelProps>): Promise<void> {
      props = { ...props, ...over };
      await act(async () => {
        root.render(createElement(TerminalPanel, props));
      });
      await settle();
    },
    /** Takes the drawer off the page and leaves the room, as hiding it does. */
    async hide(): Promise<void> {
      if (live) {
        live = false;
        await act(async () => {
          root.unmount();
        });
        await settle();
      }
    },
    /** Takes the drawer and the room off the page. */
    async unmount(): Promise<void> {
      await t.hide();
      stage.remove();
    },
    /** Plays the daemon's first message on the socket opened last. */
    async attach(over: Readonly<Record<string, unknown>> = {}): Promise<FakeSocket> {
      const socket = backend.socket();
      const asked = backend.calls.ticket[backend.calls.ticket.length - 1];
      assert.ok(asked, "no ticket was asked for");
      await act(async () => {
        socket.handlers.onMessage(metaFrame(asked.generation, over));
      });
      return socket;
    },
    /** Delivers output and lets one frame draw it. */
    async print(socket: FakeSocket, startAt: bigint, payload: Uint8Array): Promise<void> {
      await act(async () => {
        socket.handlers.onMessage(outputFrame(startAt, payload));
        win.runFrame();
      });
    },
    /** Starts a shell from the card the drawer shows when the Captain has none. */
    async launch(): Promise<void> {
      const form = need(region.querySelector("form.terminal-launch"), "the launch card");
      await act(async () => {
        form.dispatchEvent(new FakeEvent("submit"));
      });
      await settle();
    },
  };
  mounted.push(() => t.unmount());
  if (options.mount !== false) {
    await t.mount();
  }
  return t;
}

const KEYS = Uint8Array.of(0x6c, 0x73, 0x0d);

describe("showing the drawer", () => {
  it("asks the daemon for this Captain's shells once and starts nothing", async () => {
    const t = await start();
    assert.deepEqual(t.backend.calls.list, [t.missionId]);
    assert.equal(t.backend.calls.create.length, 0);
    assert.equal(t.backend.calls.ticket.length, 0);
    assert.equal(t.backend.sockets.length, 0);
    assert.equal(t.backend.emulators.length, 0);
    assert.ok(t.q("form.terminal-launch"));
    assert.equal(t.tabs().length, 0);
  });

  it("says who the shell runs as and where, before it starts one", async () => {
    const t = await start();
    const card = need(t.q(".terminal-launch-card"), "the launch card");
    assert.match(card.textContent, /New host shell/);
    assert.match(card.textContent, /Runs on this computer, as you, for Ada\./);
    assert.match(card.textContent, /not a limit on it\. It can do anything your account can\./);
    const choices = t.all('[role="radio"]');
    assert.equal(choices.length, 2);
    assert.match(choices[0]!.textContent, /Host · Captain’s shared folder/);
    assert.match(choices[0]!.textContent, /~\/\.local\/share\/helmroom\/shared\/m-1/);
    assert.equal(need(choices[0]!.querySelector("small"), "the path").getAttribute("title"), SHARED_ROOT);
    assert.match(choices[1]!.textContent, /Host · Project repo/);
    assert.match(choices[1]!.textContent, /~\/code\/helmroom/);
  });

  it("has the shared folder picked and the keyboard on Open Host Shell", async () => {
    const t = await start();
    const choices = t.all('[role="radio"]');
    assert.equal(choices[0]!.getAttribute("aria-checked"), "true");
    assert.equal(choices[1]!.getAttribute("aria-checked"), "false");
    const open = need(t.action("open-host-shell"), "Open Host Shell");
    assert.equal(open.textContent, "Open Host Shell");
    assert.equal(open.disabled, false);
    assert.equal(win.document.activeElement, open);
  });

  it("picks the project repo when the Captain has no shared folder", async () => {
    const t = await start({
      backend: {
        list: {
          roots: { shared: { available: false, path: null }, repo: { available: true, path: REPO_ROOT } },
        },
      },
    });
    const choices = t.all('[role="radio"]');
    assert.equal(choices[0]!.disabled, true);
    assert.match(choices[0]!.textContent, /This Captain has no shared folder yet/);
    assert.equal(choices[1]!.getAttribute("aria-checked"), "true");
    await t.launch();
    assert.equal(t.backend.calls.create[0]?.root, "repo");
  });

  it("offers no shell when the daemon has no folder to start one in", async () => {
    const t = await start({
      backend: {
        list: { roots: { shared: { available: false, path: null }, repo: { available: false, path: null } } },
      },
    });
    assert.equal(need(t.action("open-host-shell"), "Open Host Shell").disabled, true);
    assert.equal(need(t.action("new-terminal"), "the new terminal button").disabled, true);
    await t.launch();
    assert.equal(t.backend.calls.create.length, 0);
  });

  it("says so when the terminal is turned off on the daemon", async () => {
    const t = await start({ backend: { list: { enabled: false } } });
    assert.match(need(t.q(".terminal-body"), "the drawer's body").textContent, /turned off on this daemon/);
    assert.equal(t.q("form.terminal-launch"), null);
    assert.equal(need(t.action("new-terminal"), "the new terminal button").disabled, true);
  });

  it("shows why the shells could not be listed, and lists again when asked", async () => {
    const t = await start({ mount: false });
    t.backend.next.list.push(() => Promise.reject(apiError(503, "The daemon is not answering.", "Check that it is running.")));
    await t.mount();
    const alert = need(t.q('.terminal-empty[role="alert"]'), "the failure");
    assert.match(alert.textContent, /The daemon is not answering\. Check that it is running\./);
    await click(t.action("retry-list"));
    assert.equal(t.backend.calls.list.length, 2);
    assert.ok(t.q("form.terminal-launch"));
  });

  it("gives the drawer's row a height once, 40% of the column", async () => {
    const t = await start();
    assert.deepEqual(t.stage.styleWrites, [{ property: "--terminal-h", value: "360px" }]);
    const grip = need(t.q('[role="separator"]'), "the splitter");
    assert.equal(grip.getAttribute("aria-valuenow"), "360");
    assert.equal(grip.getAttribute("aria-valuemin"), "180");
    assert.equal(grip.getAttribute("aria-valuemax"), "520");
  });

  it("opens at the height it was dragged to before", async () => {
    const t = await start({ mount: false });
    updateDrawer(t.missionId, { manualHeight: 444 });
    await t.mount();
    assert.deepEqual(t.stage.styleWrites, [{ property: "--terminal-h", value: "444px" }]);
  });

  it("shows only its bar in a column too short for a drawer", async () => {
    const t = await start({ stageHeight: 400, shells: [{ id: "t-1" }] });
    const drawer = need(t.q(".terminal-drawer"), "the drawer");
    assert.equal(drawer.hasAttribute("data-cramped"), true);
    assert.deepEqual(t.stage.styleWrites, [{ property: "--terminal-h", value: "42px" }]);
    assert.equal(t.q(".terminal-body"), null);
    assert.equal(t.q('[role="separator"]'), null);
    assert.equal(t.action("new-terminal"), null);
    assert.equal(t.backend.emulators.length, 0);
    assert.equal(t.backend.sockets.length, 0);
    // the bar still offers the way out of a cramped column
    assert.ok(t.action("maximize-terminal"));
    assert.ok(t.action("hide-terminal"));
    await click(t.action("maximize-terminal"));
    assert.equal(need(t.q(".terminal-drawer"), "the drawer").hasAttribute("data-cramped"), false);
    assert.ok(t.q(".terminal-body"));
    assert.equal(t.backend.emulators.length, 1);
  });
});

describe("opening a host shell", () => {
  it("asks for one in the picked folder, sized to the room the drawer has", async () => {
    const t = await start();
    const body = need(t.q(".terminal-body"), "the drawer's body");
    body.metrics.clientWidth = 900;
    body.metrics.clientHeight = 320;
    await t.launch();
    assert.deepEqual(t.backend.calls.create, [{ missionId: t.missionId, root: "shared", cols: 100, rows: 14 }]);
  });

  it("shows the new shell in a tab and attaches to it", async () => {
    const t = await start();
    await t.launch();
    const tabs = t.tabs();
    assert.equal(tabs.length, 1);
    assert.equal(tabs[0]!.textContent, "1: bash · shared");
    assert.equal(tabs[0]!.getAttribute("aria-selected"), "true");
    assert.equal(t.q("form.terminal-launch"), null);
    assert.equal(t.backend.emulators.length, 1);
    const host = t.backend.emulator().options.host as unknown as FakeElement;
    assert.equal(host.className, "terminal-screen-host");
    assert.equal(host.hasAttribute("data-terminal-screen"), true);
    assert.deepEqual(t.backend.calls.ticket, [{ id: "t-new-1", generation: "t-new-1-g1", resume: null }]);
    assert.equal(t.backend.sockets.length, 1);
    assert.equal(t.backend.socket().terminalId, "t-new-1");
    assert.deepEqual(t.backend.socket().protocols, ["helmroom.pty.v1", "ticket.tk-1"]);
  });

  it("puts the keyboard in the new shell", async () => {
    const t = await start();
    await t.launch();
    const emulator = t.backend.emulator();
    assert.equal(emulator.focuses, 1);
    assert.equal((emulator.options.host as unknown as FakeElement).contains(win.document.activeElement), true);
  });

  it("says so while the shell is being opened, and asks only once", async () => {
    const t = await start();
    const pending = deferred<TerminalSession>();
    t.backend.next.create.push(() => pending.promise);
    await t.launch();
    const open = need(t.action("open-host-shell"), "Open Host Shell");
    assert.equal(open.textContent, "Opening…");
    assert.equal(open.disabled, true);
    assert.equal(need(t.action("new-terminal"), "the new terminal button").disabled, true);
    await t.launch();
    assert.equal(t.backend.calls.create.length, 1);
    pending.resolve(makeSession("t-late", { mission_id: t.missionId }));
    await settle();
    assert.equal(t.tabs().length, 1);
    assert.equal(t.backend.socket().terminalId, "t-late");
  });

  it("shows why a shell could not be opened, and lets the notice be dismissed", async () => {
    const t = await start();
    t.backend.next.create.push(() => Promise.reject(apiError(500, "The shell could not be started.", "See the daemon log.")));
    await t.launch();
    const notice = need(t.q('.terminal-notice[role="alert"]'), "the notice");
    assert.match(notice.textContent, /The shell could not be started\. See the daemon log\./);
    assert.equal(t.backend.calls.list.length, 1);
    assert.equal(need(t.action("open-host-shell"), "Open Host Shell").disabled, false);
    await click(notice.querySelector("button"));
    assert.equal(t.q(".terminal-notice"), null);
  });

  for (const status of [409, 429]) {
    it(`lists again after a ${status}, because the daemon knows of shells this view does not`, async () => {
      const t = await start();
      t.backend.setSessions((prev) => [...prev, makeSession("t-other", { mission_id: t.missionId })]);
      t.backend.next.create.push(() => Promise.reject(apiError(status, "This Captain has too many shells.")));
      await t.launch();
      assert.equal(t.backend.calls.list.length, 2);
      assert.match(need(t.q(".terminal-notice"), "the notice").textContent, /too many shells/);
      assert.equal(t.tabs().length, 1);
    });
  }

  it("starts in the project repo when that folder is picked", async () => {
    const t = await start();
    await click(t.q('[data-root="repo"]'));
    assert.equal(need(t.q('[data-root="repo"]'), "the repo choice").getAttribute("aria-checked"), "true");
    assert.equal(need(t.q('[data-root="shared"]'), "the shared choice").getAttribute("aria-checked"), "false");
    await t.launch();
    assert.equal(t.backend.calls.create[0]?.root, "repo");
    assert.equal(t.tabs()[0]!.textContent, "1: bash · helmroom");
  });

  it("moves between the folders with the arrow keys, and opens with Enter", async () => {
    const t = await start();
    const down = await press(t.q('[data-root="shared"]'), "ArrowDown");
    assert.equal(down.defaultPrevented, true);
    const repo = need(t.q('[data-root="repo"]'), "the repo choice");
    assert.equal(repo.getAttribute("aria-checked"), "true");
    assert.equal(win.document.activeElement, repo);
    // only the picked folder is a tab stop
    assert.equal(repo.getAttribute("tabindex"), "0");
    assert.equal(need(t.q('[data-root="shared"]'), "the shared choice").getAttribute("tabindex"), "-1");
    await press(repo, "ArrowUp");
    assert.equal(need(t.q('[data-root="shared"]'), "the shared choice").getAttribute("aria-checked"), "true");
    await press(t.q('[data-root="shared"]'), "Enter");
    assert.deepEqual(
      t.backend.calls.create.map((c) => c.root),
      ["shared"],
    );
  });

  it("opens another shell from the bar's menu, in the folder picked there", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await t.attach();
    const first = t.backend.emulator();
    await click(t.action("new-terminal"));
    const menu = need(t.q('[role="menu"]'), "the menu");
    assert.equal(menu.getAttribute("aria-label"), "New terminal");
    assert.equal(need(t.action("new-terminal"), "the new terminal button").getAttribute("aria-expanded"), "true");
    const items = menu.querySelectorAll('[role="menuitem"]');
    assert.deepEqual(
      items.map((item) => item.getAttribute("data-action")),
      ["new-shared", "new-repo"],
    );
    // the keyboard is on the first choice
    assert.equal(win.document.activeElement, items[0]);
    await click(t.action("new-repo"));
    assert.equal(t.q('[role="menu"]'), null);
    assert.deepEqual(
      t.backend.calls.create.map((c) => c.root),
      ["repo"],
    );
    assert.deepEqual(
      t.tabs().map((tab) => tab.textContent),
      ["1: bash · shared", "2: bash · helmroom"],
    );
    assert.equal(t.tabs()[1]!.getAttribute("aria-selected"), "true");
    assert.equal(first.disposed, true);
    assert.equal(t.backend.emulators.length, 2);
  });

  it("closes the menu with Escape, hands the keyboard back, and keeps the key from the room", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await click(t.action("new-terminal"));
    const seenByRoom: string[] = [];
    const roomListener = (e: FakeEvent) => {
      seenByRoom.push(String(e["key"]));
    };
    win.addEventListener("keydown", roomListener);
    const escape = await press(win.document.activeElement, "Escape");
    win.removeEventListener("keydown", roomListener);
    assert.equal(t.q('[role="menu"]'), null);
    assert.equal(escape.defaultPrevented, true);
    assert.deepEqual(seenByRoom, []);
    assert.equal(win.document.activeElement, t.action("new-terminal"));
    assert.equal(t.backend.calls.create.length, 0);
  });

  it("moves through the menu with the arrow keys and closes it on a press elsewhere", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await click(t.action("new-terminal"));
    const items = need(t.q('[role="menu"]'), "the menu").querySelectorAll('[role="menuitem"]');
    await press(items[0]!, "ArrowDown");
    assert.equal(win.document.activeElement, items[1]);
    await press(items[1]!, "ArrowDown");
    assert.equal(win.document.activeElement, items[0]);
    await press(items[0]!, "End");
    assert.equal(win.document.activeElement, items[1]);
    await act(async () => {
      t.composer.dispatchEvent(new FakeEvent("pointerdown", { button: 0 }));
    });
    assert.equal(t.q('[role="menu"]'), null);
  });

  it("offers no new shell once the Captain has as many as the daemon allows", async () => {
    const t = await start({
      shells: [{ id: "t-1" }, { id: "t-2" }],
      backend: { list: { limits: { mission: 2, daemon: 32 } } },
    });
    const add = need(t.action("new-terminal"), "the new terminal button");
    assert.equal(add.disabled, true);
    assert.match(String(add.getAttribute("title")), /already has 2 shells running, the most allowed/);
  });

  it("does not count a finished shell against that limit", async () => {
    const t = await start({
      shells: [{ id: "t-1" }, { id: "t-2", state: "exited", exit: { code: 0, signal: null, reason: "process" } }],
      backend: { list: { limits: { mission: 2, daemon: 32 } } },
    });
    assert.equal(need(t.action("new-terminal"), "the new terminal button").disabled, false);
  });
});

describe("a shell on screen", () => {
  it("is asked for with a one-time ticket that travels as a subprotocol", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    assert.deepEqual(t.backend.calls.ticket, [{ id: "t-1", generation: "t-1-g1", resume: null }]);
    assert.deepEqual(t.backend.socket().protocols, ["helmroom.pty.v1", "ticket.tk-1"]);
    assert.equal(t.view().getAttribute("data-link"), "connecting");
    assert.match(t.status(), /Connecting…/);
    await t.attach();
    assert.equal(t.view().getAttribute("data-link"), "live");
    assert.match(t.status(), /bash · UTF-8/);
    assert.equal(t.backend.emulator().resets, 1);
  });

  it("names the computer and the folder above the screen", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    const target = need(t.q(".terminal-targetbar .terminal-target"), "the target");
    assert.equal(target.textContent, "Host · ~/.local/share/helmroom/shared/m-1");
    assert.equal(target.getAttribute("title"), SHARED_ROOT);
    assert.equal(t.q(".terminal-owner"), null);
  });

  it("says whose shells they are in a room that spans Captains", async () => {
    const t = await start({ shells: [{ id: "t-1" }], props: { showCaptain: true, captainName: "Grace" } });
    assert.equal(need(t.q(".terminal-owner"), "the owner").textContent, "for Grace");
    assert.equal(need(t.q('[role="tablist"]'), "the tabs").getAttribute("aria-label"), "Terminals for Grace");
  });

  it("is the panel of its tab", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    const tab = t.tabs()[0]!;
    const view = t.view();
    assert.equal(view.getAttribute("role"), "tabpanel");
    assert.equal(view.getAttribute("aria-labelledby"), tab.id);
    assert.equal(tab.getAttribute("aria-controls"), view.id);
    assert.notEqual(view.id, "");
  });

  it("draws output without React drawing anything", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    const socket = await t.attach();
    const emulator = t.backend.emulator();
    renders.reset();
    const styleWrites = t.stage.styleWrites.length;
    const errors = watchErrors();
    const sent: Uint8Array[] = [];
    let offset = 0n;
    try {
      for (let i = 0; i < 64; i += 1) {
        const chunk = patternBytes(4096, i);
        socket.handlers.onMessage(outputFrame(offset, chunk));
        offset += BigInt(chunk.length);
        sent.push(chunk);
        if (i % 4 === 3) {
          win.runFrame();
        }
      }
      while (win.runFrame() > 0) {
        // keep drawing until nothing is waiting for a frame
      }
      await settle();
    } finally {
      errors.restore();
    }
    assert.equal(Buffer.compare(t.backend.drawn(emulator), Buffer.concat(sent)), 0);
    assert.equal(renders.count("TerminalPanel"), 0);
    assert.equal(renders.count("TerminalView"), 0);
    assert.equal(t.stage.styleWrites.length, styleWrites);
    // an update React was not told to expect would be reported here
    assert.deepEqual(errors.seen, []);
  });

  it("tells the daemon how far the screen has drawn, as a decimal offset, a few times a second", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    const socket = await t.attach();
    let offset = 0n;
    for (let i = 0; i < 40; i += 1) {
      const chunk = patternBytes(1000, i);
      socket.handlers.onMessage(outputFrame(offset, chunk));
      offset += 1000n;
      win.runFrame();
    }
    await wait(ACK_MIN_INTERVAL_MS + 40);
    const acks = controlsSent(socket).filter((c) => c["type"] === "ack");
    assert.deepEqual(acks[0], { type: "ack", next: "1000" });
    assert.deepEqual(acks[acks.length - 1], { type: "ack", next: "40000" });
    // forty chunks drawn within one interval cost two messages, not forty
    assert.equal(acks.length, 2);
  });

  it("sends keys to the shell as bytes, and only once it is attached", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    const emulator = t.backend.emulator();
    emulator.options.onInput(KEYS);
    assert.equal(t.backend.socket().sent.length, 0);
    const socket = await t.attach();
    emulator.options.onInput(KEYS);
    assert.deepEqual([...inputSent(socket)], [...KEYS]);
    assert.deepEqual(
      socket.sent.filter((data) => typeof data === "string"),
      [],
    );
  });

  it("holds keys back while it draws what the shell printed earlier", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    const socket = await t.attach({ next: "100" });
    assert.equal(t.view().getAttribute("data-link"), "replaying");
    t.backend.emulator().options.onInput(KEYS);
    assert.equal(inputSent(socket).length, 0);
    await t.print(socket, 0n, patternBytes(100));
    assert.equal(t.view().getAttribute("data-link"), "live");
    t.backend.emulator().options.onInput(KEYS);
    assert.deepEqual([...inputSent(socket)], [...KEYS]);
  });

  it("tells the shell the size of the screen when it differs from the shell's", async () => {
    const t = await start({ shells: [{ id: "t-1" }], backend: { grid: { cols: 100, rows: 30 } } });
    const socket = await t.attach();
    assert.deepEqual(
      controlsSent(socket).filter((c) => c["type"] === "resize"),
      [{ type: "resize", cols: 100, rows: 30 }],
    );
  });

  it("sends no size when the shell already has the screen's", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    const socket = await t.attach();
    assert.deepEqual(controlsSent(socket), []);
  });

  it("says so when older output was dropped", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await t.attach({ truncated: true, first: "4096", start: "4096", next: "4096" });
    assert.match(need(t.q(".terminal-flag"), "the flag").textContent, /Earlier output was dropped/);
  });

  it("says so when the link is lost, and sends no keys meanwhile", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    const socket = await t.attach();
    await act(async () => {
      socket.handlers.onClose();
    });
    assert.equal(t.view().getAttribute("data-link"), "reconnecting");
    assert.match(t.status(), /Reconnecting… keys are not sent/);
    t.backend.emulator().options.onInput(KEYS);
    assert.equal(socket.sent.length, 0);
    assert.equal(t.backend.sockets.length, 1);
  });

  it("lets go of the socket while the page is hidden, and resumes where the screen stopped", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    const socket = await t.attach();
    await t.print(socket, 0n, patternBytes(10));
    Object.assign(win.document, { visibilityState: "hidden" });
    await act(async () => {
      win.document.dispatchEvent(new FakeEvent("visibilitychange"));
    });
    assert.equal(socket.closes, 1);
    assert.equal(t.view().getAttribute("data-link"), "suspended");
    assert.match(t.status(), /Paused while this window is hidden/);
    Object.assign(win.document, { visibilityState: "visible" });
    await act(async () => {
      win.document.dispatchEvent(new FakeEvent("visibilitychange"));
    });
    await settle();
    assert.deepEqual(t.backend.calls.ticket[1], { id: "t-1", generation: "t-1-g1", resume: "10" });
    assert.equal(t.backend.sockets.length, 2);
    // the same screen goes on; nothing is drawn twice
    assert.equal(t.backend.emulators.length, 1);
  });

  it("does not attach at all while the page is hidden", async () => {
    const t = await start({ shells: [{ id: "t-1" }], mount: false });
    Object.assign(win.document, { visibilityState: "hidden" });
    await t.mount();
    assert.equal(t.backend.calls.ticket.length, 0);
    assert.equal(t.backend.sockets.length, 0);
    assert.match(t.status(), /Paused while this window is hidden/);
    Object.assign(win.document, { visibilityState: "visible" });
    await act(async () => {
      win.document.dispatchEvent(new FakeEvent("visibilitychange"));
    });
    await settle();
    assert.deepEqual(t.backend.calls.ticket, [{ id: "t-1", generation: "t-1-g1", resume: null }]);
  });

  it("lists again when the daemon no longer has the shell", async () => {
    const t = await start({ shells: [{ id: "t-1" }], mount: false });
    t.backend.next.ticket.push(() => Promise.reject(apiError(404, "No such terminal.")));
    t.backend.next.list.push(() => t.backend.deps.api.list(t.missionId));
    await t.mount();
    assert.equal(t.view().getAttribute("data-link"), "ended");
    assert.match(t.status(), /This shell is no longer running\./);
    assert.equal(t.backend.calls.list.length >= 2, true);
    assert.equal(t.backend.sockets.length, 0);
  });

  it("shows the launch card again once the list no longer holds the shell", async () => {
    const t = await start({ shells: [{ id: "t-1" }], mount: false });
    const gone = deferred<never>();
    t.backend.next.ticket.push(() => gone.promise);
    await t.mount();
    t.backend.setSessions(() => []);
    gone.reject(apiError(404, "No such terminal."));
    await settle();
    assert.equal(t.tabs().length, 0);
    assert.ok(t.q("form.terminal-launch"));
    assert.equal(t.backend.emulator().disposed, true);
  });

  it("lists again when the daemon says another view holds the shell", async () => {
    const t = await start({ shells: [{ id: "t-1" }], mount: false });
    t.backend.next.ticket.push(() => Promise.reject(apiError(409, "Attached elsewhere.")));
    await t.mount();
    assert.equal(t.backend.calls.list.length, 2);
    assert.match(t.status(), /Reconnecting… keys are not sent/);
  });

  it("stops trying when the session is no longer signed in", async () => {
    const t = await start({ shells: [{ id: "t-1" }], mount: false });
    t.backend.next.ticket.push(() => Promise.reject(apiError(401, "Your session has ended.")));
    await t.mount();
    assert.equal(t.view().getAttribute("data-link"), "ended");
    assert.match(t.status(), /Your session has ended\./);
    await wait(30);
    assert.equal(t.backend.calls.ticket.length, 1);
  });

  it("recolors the same screen when the theme changes", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await t.attach();
    const emulator = t.backend.emulator();
    assert.equal(emulator.options.theme, "dark");
    await t.rerender({ theme: "light" });
    await t.rerender({ theme: "dark" });
    assert.deepEqual(emulator.themes, ["light", "dark"]);
    assert.equal(emulator.disposed, false);
    assert.equal(t.backend.emulators.length, 1);
    assert.equal(t.backend.sockets.length, 1);
    assert.equal(t.backend.calls.ticket.length, 1);
  });

  it("gives a click on the margin around the screen to the shell", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await t.attach();
    t.composer.focus();
    const emulator = t.backend.emulator();
    const before = emulator.focuses;
    const down = new FakeEvent("mousedown", { button: 0 });
    await act(async () => {
      need(t.q(".terminal-screen"), "the screen").dispatchEvent(down);
    });
    assert.equal(emulator.focuses, before + 1);
    assert.equal(down.defaultPrevented, true);
  });
});

describe("typing in the chat while a shell prints", () => {
  it("holds output still until the keys stop, then draws all of it", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    const socket = await t.attach();
    const emulator = t.backend.emulator();
    userInput(t.composer, "h", "insertText", "h");
    socket.handlers.onMessage(outputFrame(0n, patternBytes(2000)));
    win.runFrame();
    assert.equal(emulator.writes.length, 0);
    userInput(t.composer, "hi", "insertText", "i");
    win.runFrame();
    assert.equal(emulator.writes.length, 0);
    await wait(CHAT_TYPING_HOLD_MS + 60);
    win.runFrame();
    assert.equal(Buffer.compare(t.backend.drawn(emulator), Buffer.from(patternBytes(2000))), 0);
    assert.equal(t.composer.value, "hi");
  });

  it("does not hold output for keys typed in the shell itself", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    const socket = await t.attach();
    const emulator = t.backend.emulator();
    const shellInput = need((emulator.options.host as unknown as FakeElement).querySelector("textarea"), "the shell's text box");
    assert.ok(shellInput instanceof FakeTextControl);
    userInput(shellInput, "l", "insertText", "l");
    socket.handlers.onMessage(outputFrame(0n, patternBytes(2000)));
    win.runFrame();
    assert.equal(t.backend.drawn(emulator).length, 2000);
  });
});

describe("tabs", () => {
  it("gives only the shell on screen an emulator and a socket", async () => {
    const t = await start({ shells: [{ id: "t-1" }, { id: "t-2", target: { kind: "host", root: "repo" }, initial_cwd: REPO_ROOT }] });
    assert.deepEqual(
      t.tabs().map((tab) => [tab.textContent, tab.getAttribute("aria-selected"), tab.getAttribute("tabindex")]),
      [
        ["1: bash · shared", "true", "0"],
        ["2: bash · helmroom", "false", "-1"],
      ],
    );
    assert.equal(t.backend.emulators.length, 1);
    assert.equal(t.backend.sockets.length, 1);
    assert.equal(t.backend.socket().terminalId, "t-1");
    const first = t.backend.emulator();
    const firstSocket = await t.attach();

    await click(t.tabs()[1]!);
    assert.equal(first.disposed, true);
    assert.equal(firstSocket.closes, 1);
    assert.equal(t.backend.emulators.length, 2);
    assert.equal(t.backend.sockets.length, 2);
    assert.equal(t.backend.socket().terminalId, "t-2");
    assert.deepEqual(t.backend.calls.ticket[1], { id: "t-2", generation: "t-2-g1", resume: null });
    assert.equal(t.tabs()[1]!.getAttribute("aria-selected"), "true");
    assert.equal(t.tabs()[0]!.hasAttribute("aria-controls"), false);
    assert.equal(t.all(".terminal-view").length, 1);
    // the shell left behind was not stopped
    assert.deepEqual(t.backend.calls.kill, []);
  });

  it("puts the keyboard in the shell of a tab that is clicked", async () => {
    const t = await start({ shells: [{ id: "t-1" }, { id: "t-2" }] });
    await t.attach();
    t.tabs()[1]!.focus();
    await click(t.tabs()[1]!);
    const second = t.backend.emulator();
    assert.equal((second.options.host as unknown as FakeElement).contains(win.document.activeElement), true);
  });

  it("remembers the tab for the Captain, in the page and in the browser", async () => {
    const t = await start({ shells: [{ id: "t-1" }, { id: "t-2" }] });
    await click(t.tabs()[1]!);
    assert.equal(getDrawerState(t.missionId).activeId, "t-2");
    const kept = JSON.parse(win.localStorage.getItem(TERMINAL_LAYOUT_STORAGE_KEY) ?? "{}") as Record<string, { tab?: string }>;
    assert.equal(kept[t.missionId]?.tab, "t-2");
  });

  it("shows the tab it showed last when the drawer comes back", async () => {
    const t = await start({ shells: [{ id: "t-1" }, { id: "t-2" }], mount: false });
    updateDrawer(t.missionId, { activeId: "t-2" });
    await t.mount();
    assert.equal(t.tabs()[1]!.getAttribute("aria-selected"), "true");
    assert.equal(t.backend.sockets.length, 1);
    assert.equal(t.backend.socket().terminalId, "t-2");
  });

  it("falls back to the first tab when the one remembered is gone", async () => {
    const t = await start({ shells: [{ id: "t-1" }, { id: "t-2" }], mount: false });
    updateDrawer(t.missionId, { activeId: "t-gone" });
    await t.mount();
    assert.equal(t.tabs()[0]!.getAttribute("aria-selected"), "true");
    assert.equal(getDrawerState(t.missionId).activeId, "t-1");
  });

  it("moves along the tabs with the arrow keys and leaves the keyboard on them", async () => {
    const t = await start({ shells: [{ id: "t-1" }, { id: "t-2" }, { id: "t-3" }] });
    await t.attach();
    t.tabs()[0]!.focus();
    const right = await press(t.tabs()[0]!, "ArrowRight");
    assert.equal(right.defaultPrevented, true);
    assert.equal(t.tabs()[1]!.getAttribute("aria-selected"), "true");
    assert.equal(win.document.activeElement, t.tabs()[1]);
    assert.equal(t.backend.socket().terminalId, "t-2");
    // the shell picked this way does not take the keyboard off the tabs
    assert.equal(t.backend.emulator().focuses, 0);

    await press(t.tabs()[1]!, "End");
    assert.equal(win.document.activeElement, t.tabs()[2]);
    await press(t.tabs()[2]!, "ArrowRight");
    assert.equal(win.document.activeElement, t.tabs()[0]);
    await press(t.tabs()[0]!, "ArrowLeft");
    assert.equal(win.document.activeElement, t.tabs()[2]);
    await press(t.tabs()[2]!, "Home");
    assert.equal(win.document.activeElement, t.tabs()[0]);
    assert.equal(t.tabs()[0]!.getAttribute("aria-selected"), "true");
    assert.equal(t.backend.emulator().focuses, 0);
    // one emulator and one socket at a time, however many tabs were passed
    assert.equal(t.backend.emulators.filter((e) => !e.disposed).length, 1);
    assert.equal(t.backend.sockets.filter((s) => s.closes === 0).length, 1);
  });

  it("leaves other keys on a tab alone", async () => {
    const t = await start({ shells: [{ id: "t-1" }, { id: "t-2" }] });
    const key = await press(t.tabs()[0]!, "a");
    assert.equal(key.defaultPrevented, false);
    assert.equal(t.tabs()[0]!.getAttribute("aria-selected"), "true");
  });

  it("numbers tabs in the order the shells were started, and a shell keeps its number", async () => {
    const t = await start({ shells: [{ id: "t-b", created_at: "2026-12-30T10:05:00Z" }, { id: "t-a", created_at: "2026-12-30T10:01:00Z" }, { id: "t-c", created_at: "2026-12-30T10:09:00Z" }] });
    assert.deepEqual(
      t.tabs().map((tab) => tab.textContent),
      ["1: bash · shared", "2: bash · shared", "3: bash · shared"],
    );
    assert.equal(t.backend.socket().terminalId, "t-a");
    // the first shell goes away; the others keep 2 and 3, and a new one takes the free 1
    await click(t.action("kill-terminal"));
    await click(t.action("confirm-kill"));
    assert.deepEqual(
      t.tabs().map((tab) => tab.textContent),
      ["2: bash · shared", "3: bash · shared"],
    );
    await click(t.action("new-terminal"));
    await click(t.action("new-repo"));
    assert.deepEqual(
      t.tabs().map((tab) => tab.textContent),
      ["1: bash · helmroom", "2: bash · shared", "3: bash · shared"],
    );
  });

  it("does not show a shell that is being stopped", async () => {
    const t = await start({ shells: [{ id: "t-1", state: "closing" }, { id: "t-2" }] });
    assert.equal(t.tabs().length, 1);
    assert.equal(t.backend.socket().terminalId, "t-2");
  });

  it("offers a picker once there is more than one tab", async () => {
    const one = await start({ shells: [{ id: "t-1" }] });
    assert.equal(one.q(".terminal-tabs-more"), null);

    const t = await start({ shells: [{ id: "t-1" }, { id: "t-2" }] });
    const more = need(t.q(".terminal-tabs-more"), "the picker");
    assert.equal(more.getAttribute("aria-label"), "Choose a terminal, 2 open");
    await click(more);
    const menu = need(t.q('[role="menu"]'), "the menu");
    assert.deepEqual(
      menu.querySelectorAll('[role="menuitem"]').map((item) => item.getAttribute("data-action")),
      ["tab-t-1", "tab-t-2", "kill-active"],
    );
    assert.match(need(t.action("kill-active"), "the kill item").textContent, /Kill terminal 1/);
    await click(t.action("tab-t-2"));
    assert.equal(t.q('[role="menu"]'), null);
    assert.equal(t.tabs()[1]!.getAttribute("aria-selected"), "true");
    assert.equal((t.backend.emulator().options.host as unknown as FakeElement).contains(win.document.activeElement), true);
  });
});

describe("stopping a shell", () => {
  it("asks first, names the shell and its folder, and has the keyboard on Cancel", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await t.attach();
    const kill = need(t.action("kill-terminal"), "the kill button");
    assert.equal(kill.getAttribute("aria-label"), "Kill terminal 1");
    await click(kill);
    const dialog = need(t.page('[role="alertdialog"]'), "the dialog");
    assert.equal(dialog.getAttribute("aria-modal"), "true");
    assert.equal(need(dialog.querySelector(".modal-title"), "the title").textContent, "Kill terminal 1?");
    assert.equal(dialog.getAttribute("aria-labelledby"), need(dialog.querySelector(".modal-title"), "the title").id);
    assert.match(dialog.textContent, /Host · ~\/\.local\/share\/helmroom\/shared\/m-1/);
    assert.match(dialog.textContent, /This stops bash and every job it started\. To leave them running, hide the drawer instead\./);
    assert.equal(win.document.activeElement, t.action("cancel"));
    assert.deepEqual(t.backend.calls.kill, []);
    // the dialog is drawn over the page, not inside the drawer
    assert.equal(t.region.contains(dialog), false);
    assert.ok(need(dialog.parentElement, "the backdrop").matches(".modal-backdrop.terminal-dialog"));
  });

  it("stops nothing when cancelled, and gives the keyboard back to the shell", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await t.attach();
    await click(t.action("kill-terminal"));
    await click(t.action("cancel"));
    assert.equal(t.page('[role="alertdialog"]'), null);
    assert.deepEqual(t.backend.calls.kill, []);
    assert.equal(t.backend.emulator().disposed, false);
    assert.equal((t.backend.emulator().options.host as unknown as FakeElement).contains(win.document.activeElement), true);
  });

  it("takes Escape as Cancel and keeps the key from the room behind", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await click(t.action("kill-terminal"));
    const seenByRoom: string[] = [];
    const roomListener = (e: FakeEvent) => {
      seenByRoom.push(String(e["key"]));
    };
    win.addEventListener("keydown", roomListener);
    const escape = await press(t.action("cancel"), "Escape");
    win.removeEventListener("keydown", roomListener);
    assert.equal(t.page('[role="alertdialog"]'), null);
    assert.equal(escape.defaultPrevented, true);
    assert.deepEqual(seenByRoom, []);
    assert.deepEqual(t.backend.calls.kill, []);
  });

  it("keeps Tab inside the dialog", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await click(t.action("kill-terminal"));
    const cancel = need(t.action("cancel"), "Cancel");
    const confirm = need(t.action("confirm-kill"), "Kill terminal");
    confirm.focus();
    const forward = await press(confirm, "Tab");
    assert.equal(forward.defaultPrevented, true);
    assert.equal(win.document.activeElement, cancel);
    const back = await press(cancel, "Tab", { shiftKey: true });
    assert.equal(back.defaultPrevented, true);
    assert.equal(win.document.activeElement, confirm);
    // a key from outside is brought in
    t.composer.focus();
    await press(t.composer, "Tab");
    assert.equal(win.document.activeElement, cancel);
  });

  it("cancels on a press on the backdrop, and not on a press inside the card", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await click(t.action("kill-terminal"));
    await act(async () => {
      need(t.page('[role="alertdialog"]'), "the dialog").dispatchEvent(new FakeEvent("mousedown", { button: 0 }));
    });
    assert.ok(t.page('[role="alertdialog"]'));
    await act(async () => {
      need(t.page(".modal-backdrop.terminal-dialog"), "the backdrop").dispatchEvent(new FakeEvent("mousedown", { button: 0 }));
    });
    assert.equal(t.page('[role="alertdialog"]'), null);
    assert.deepEqual(t.backend.calls.kill, []);
  });

  it("stops that shell and no other once confirmed", async () => {
    const t = await start({ shells: [{ id: "t-1" }, { id: "t-2" }] });
    const socket = await t.attach();
    const first = t.backend.emulator();
    await click(t.action("kill-terminal"));
    await click(t.action("confirm-kill"));
    assert.deepEqual(t.backend.calls.kill, ["t-1"]);
    assert.equal(t.page('[role="alertdialog"]'), null);
    assert.deepEqual(
      t.tabs().map((tab) => tab.textContent),
      ["2: bash · shared"],
    );
    assert.equal(first.disposed, true);
    assert.equal(socket.closes, 1);
    // the tab beside it is shown, and has the keyboard
    assert.equal(t.backend.socket().terminalId, "t-2");
    assert.equal(getDrawerState(t.missionId).activeId, "t-2");
    assert.equal((t.backend.emulator().options.host as unknown as FakeElement).contains(win.document.activeElement), true);
  });

  it("shows the launch card when the last shell is stopped", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await click(t.action("kill-terminal"));
    await click(t.action("confirm-kill"));
    assert.equal(t.tabs().length, 0);
    assert.ok(t.q("form.terminal-launch"));
    assert.equal(t.action("kill-terminal"), null);
    assert.equal(win.document.activeElement, t.action("open-host-shell"));
    assert.equal(getDrawerState(t.missionId).running, 0);
  });

  it("says so while the daemon stops the shell, and cannot be asked twice", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    const pending = deferred<TerminalKillResult>();
    t.backend.next.kill.push(() => pending.promise);
    await click(t.action("kill-terminal"));
    await click(t.action("confirm-kill"));
    const confirm = need(t.action("confirm-kill"), "Kill terminal");
    assert.equal(confirm.textContent, "Stopping…");
    assert.equal(confirm.disabled, true);
    await click(confirm);
    assert.deepEqual(t.backend.calls.kill, ["t-1"]);
    pending.resolve("closing");
    await settle();
    assert.equal(t.page('[role="alertdialog"]'), null);
    assert.equal(t.tabs().length, 0);
  });

  it("keeps the tab and says why when the daemon could not stop the shell", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    t.backend.next.kill.push(() => Promise.reject(apiError(500, "The shell could not be stopped.")));
    await click(t.action("kill-terminal"));
    await click(t.action("confirm-kill"));
    assert.equal(t.page('[role="alertdialog"]'), null);
    assert.equal(t.tabs().length, 1);
    assert.match(need(t.q(".terminal-notice"), "the notice").textContent, /The shell could not be stopped\./);
  });

  it("takes a shell the daemon no longer has as stopped", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    t.backend.next.kill.push(() => Promise.reject(apiError(404, "No such terminal.")));
    await click(t.action("kill-terminal"));
    await click(t.action("confirm-kill"));
    assert.equal(t.tabs().length, 0);
    assert.equal(t.q(".terminal-notice"), null);
  });

  it("has the daemon throw away what the shell printed, once the shell has ended", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await click(t.action("kill-terminal"));
    await click(t.action("confirm-kill"));
    // why: the daemon stops a shell over a moment, and then keeps what it printed until it is asked once more
    assert.deepEqual(t.backend.calls.kill, ["t-1"]);
    assert.equal(t.backend.sessions()[0]?.state, "closing");
    t.backend.finishStopping("t-1");
    await wait(FORGET_AFTER_MS[0]! + 60);
    assert.deepEqual(t.backend.calls.kill, ["t-1", "t-1"]);
    assert.deepEqual(t.backend.sessions(), []);
    // the daemon holds nothing of it now, so it is not asked again
    await wait(FORGET_AFTER_MS[1]! + 60);
    assert.deepEqual(t.backend.calls.kill, ["t-1", "t-1"]);
    assert.equal(t.q(".terminal-notice"), null);
  });

  it("asks again, after a longer wait, while the shell is still being stopped", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await click(t.action("kill-terminal"));
    await click(t.action("confirm-kill"));
    await wait(FORGET_AFTER_MS[0]! + 60);
    assert.deepEqual(t.backend.calls.kill, ["t-1", "t-1"]);
    assert.equal(t.backend.sessions()[0]?.state, "closing");
    t.backend.finishStopping("t-1");
    await wait(FORGET_AFTER_MS[1]! - 200);
    assert.equal(t.backend.calls.kill.length, 2);
    await wait(260);
    assert.deepEqual(t.backend.calls.kill, ["t-1", "t-1", "t-1"]);
    assert.deepEqual(t.backend.sessions(), []);
  });

  it("stops asking once the drawer is hidden", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await click(t.action("kill-terminal"));
    await click(t.action("confirm-kill"));
    t.backend.finishStopping("t-1");
    await t.hide();
    await wait(FORGET_AFTER_MS[0]! + 60);
    // why: a hidden drawer runs no timers; the next time it is shown it finds what was left and has it thrown away
    assert.deepEqual(t.backend.calls.kill, ["t-1"]);
  });

  it("does not bring a stopped shell back when the daemon's list is read again", async () => {
    const t = await start({ shells: [{ id: "t-1" }, { id: "t-2" }] });
    const ended = { code: null, signal: "Hangup", reason: "killed" };
    // the daemon says the shell is stopping, and by the time it is next asked the shell has ended
    t.backend.next.kill.push(() => {
      t.backend.setSessions((prev) => prev.map((s) => (s.id === "t-1" ? { ...s, state: "exited", exit: ended } : s)));
      return Promise.resolve("closing");
    });
    // the next tab finds its shell held by another view, which makes the drawer read the list again
    t.backend.next.ticket.push(() => Promise.reject(apiError(409, "Terminal busy, changed or conflicting request.")));
    const lists = t.backend.calls.list.length;
    await click(t.action("kill-terminal"));
    await click(t.action("confirm-kill"));
    assert.equal(t.backend.calls.list.length, lists + 1);
    assert.equal(t.backend.sessions().length, 2);
    assert.deepEqual(
      t.tabs().map((tab) => tab.textContent),
      ["2: bash · shared"],
    );
    assert.equal(t.action("restart-terminal"), null);
    assert.equal(getDrawerState(t.missionId).running, 1);
    // and what it printed is thrown away, asked for once
    await wait(FORGET_AFTER_MS[0]! + 60);
    assert.deepEqual(t.backend.calls.kill, ["t-1", "t-1"]);
    assert.deepEqual(
      t.backend.sessions().map((s) => s.id),
      ["t-2"],
    );
  });

  it("does not show a shell that was stopped elsewhere, and has the daemon forget it", async () => {
    const t = await start({
      shells: [
        { id: "t-1", state: "exited", exit: { code: null, signal: "Hangup", reason: "killed" } },
        { id: "t-2" },
      ],
    });
    assert.deepEqual(
      t.tabs().map((tab) => tab.textContent),
      ["1: bash · shared"],
    );
    assert.equal(t.backend.socket().terminalId, "t-2");
    assert.deepEqual(t.backend.calls.kill, ["t-1"]);
    assert.deepEqual(
      t.backend.sessions().map((s) => s.id),
      ["t-2"],
    );
    assert.equal(t.q(".terminal-notice"), null);
  });

  it("asks the daemon once to forget such a shell, however often the drawer is drawn again", async () => {
    const t = await start({
      shells: [
        { id: "t-1", state: "exited", exit: { code: null, signal: "Hangup", reason: "killed" } },
        { id: "t-2" },
      ],
      mount: false,
    });
    t.backend.next.kill.push(() => Promise.reject(apiError(503, "Terminal service unavailable.")));
    await t.mount();
    const socket = await t.attach();
    await act(async () => {
      socket.handlers.onMessage('{"type":"exit","code":0,"signal":null,"reason":"process","next":"0"}');
    });
    await settle();
    await t.rerender({ theme: "light" });
    assert.deepEqual(t.backend.calls.kill, ["t-1"]);
    // a refusal is not shown: the shell was never on screen, and the daemon drops it by itself in time
    assert.equal(t.q(".terminal-notice"), null);
    assert.equal(t.tabs().length, 1);
  });

  it("takes a shell off the screen when it is stopped from another window", async () => {
    const t = await start({ shells: [{ id: "t-1" }, { id: "t-2" }] });
    const socket = await t.attach();
    await t.print(socket, 0n, patternBytes(64));
    await act(async () => {
      socket.handlers.onMessage('{"type":"exit","code":null,"signal":"Hangup","reason":"killed","next":"64"}');
    });
    await settle();
    assert.deepEqual(
      t.tabs().map((tab) => tab.textContent),
      ["2: bash · shared"],
    );
    assert.equal(t.backend.socket().terminalId, "t-2");
    assert.deepEqual(t.backend.calls.kill, ["t-1"]);
  });

  it("stops the shell on screen from the picker too, after the same question", async () => {
    const t = await start({ shells: [{ id: "t-1" }, { id: "t-2" }] });
    await click(t.q(".terminal-tabs-more"));
    await click(t.action("kill-active"));
    assert.equal(need(t.page(".modal-title"), "the title").textContent, "Kill terminal 1?");
    assert.deepEqual(t.backend.calls.kill, []);
  });
});

describe("hiding the drawer", () => {
  it("asks the room to hide it and stops nothing", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await t.attach();
    const hide = need(t.action("hide-terminal"), "the hide button");
    assert.equal(hide.getAttribute("aria-label"), "Hide terminal (Ctrl+`)");
    assert.match(String(hide.getAttribute("title")), /Shells keep running/);
    await click(hide);
    assert.equal(t.hides(), 1);
    assert.deepEqual(t.backend.calls.kill, []);
  });

  it("lets go of the emulator and the socket, and leaves the shell and its count behind", async () => {
    const t = await start({ shells: [{ id: "t-1" }, { id: "t-2" }, { id: "t-3", state: "exited", exit: { code: 0, signal: null, reason: "process" } }] });
    const socket = await t.attach();
    const emulator = t.backend.emulator();
    const listeners = () => ({
      document: win.document.listeners.filter((l) => ["input", "visibilitychange", "pointerdown"].includes(l.type)).length,
      window: win.listeners.filter((l) => l.type === "keydown").length,
    });
    assert.deepEqual(listeners(), { document: 2, window: 0 });
    await t.unmount();
    assert.equal(emulator.disposed, true);
    assert.equal(socket.closes, 1);
    assert.deepEqual(t.backend.calls.kill, []);
    assert.equal(t.backend.sessions().length, 3);
    assert.equal(getDrawerState(t.missionId).running, 2);
    assert.deepEqual(listeners(), { document: 0, window: 0 });
  });

  it("gives the keyboard back to where it was when the drawer was shown", async () => {
    const t = await start({ shells: [{ id: "t-1" }], mount: false });
    const origin = t.pane.appendChild(win.document.createElement("button"));
    origin.focus();
    openDrawer(t.missionId);
    await t.mount();
    await t.attach();
    assert.equal((t.backend.emulator().options.host as unknown as FakeElement).contains(win.document.activeElement), true);
    await t.hide();
    assert.equal(win.document.activeElement, origin);
  });

  it("gives the keyboard to the message box when that place is gone", async () => {
    const t = await start({ shells: [{ id: "t-1" }], mount: false });
    const origin = t.pane.appendChild(win.document.createElement("button"));
    origin.focus();
    openDrawer(t.missionId);
    await t.mount();
    await t.attach();
    origin.remove();
    await t.hide();
    assert.equal(win.document.activeElement, t.composer);
  });

  it("leaves the keyboard alone when it was not in the drawer", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await t.attach();
    const elsewhere = t.pane.appendChild(win.document.createElement("button"));
    elsewhere.focus();
    await t.hide();
    assert.equal(win.document.activeElement, elsewhere);
  });
});

describe("the keyboard and a shell that is slow to appear", () => {
  it("goes to the shell when it is still where the drawer was asked for", async () => {
    const font = deferred<void>();
    const t = await start({ shells: [{ id: "t-1" }], backend: { fontReady: font.promise }, mount: false });
    t.composer.focus();
    openDrawer(t.missionId);
    await t.mount();
    assert.equal(t.backend.emulators.length, 0);
    assert.equal(win.document.activeElement, t.composer);
    font.resolve();
    await settle();
    assert.equal(t.backend.emulator().focuses, 1);
    assert.equal((t.backend.emulator().options.host as unknown as FakeElement).contains(win.document.activeElement), true);
  });

  it("stays where the user put it meanwhile", async () => {
    const font = deferred<void>();
    const t = await start({ shells: [{ id: "t-1" }], backend: { fontReady: font.promise }, mount: false });
    t.composer.focus();
    openDrawer(t.missionId);
    await t.mount();
    const search = t.pane.appendChild(win.document.createElement("input"));
    search.focus();
    font.resolve();
    await settle();
    assert.equal(t.backend.emulators.length, 1);
    assert.equal(t.backend.emulator().focuses, 0);
    assert.equal(win.document.activeElement, search);
  });

  it("never builds a screen for a drawer hidden before the font arrived", async () => {
    const font = deferred<void>();
    const t = await start({ shells: [{ id: "t-1" }], backend: { fontReady: font.promise } });
    await t.unmount();
    font.resolve();
    await settle();
    assert.equal(t.backend.emulators.length, 0);
    assert.equal(t.backend.calls.ticket.length, 0);
  });
});

describe("a shell that has exited", () => {
  const FAILED = '{"type":"exit","code":3,"signal":null,"reason":"process","next":"0"}';
  const CLEAN = '{"type":"exit","code":0,"signal":null,"reason":"process","next":"0"}';

  async function exited(frame: string) {
    const t = await start({ shells: [{ id: "t-1" }, { id: "t-2" }] });
    const socket = await t.attach();
    await act(async () => {
      socket.handlers.onMessage(frame);
    });
    await settle();
    return { t, socket };
  }

  it("says how it ended and offers a new shell in the same folder", async () => {
    const { t } = await exited(FAILED);
    assert.equal(t.view().getAttribute("data-link"), "exited");
    const badge = need(t.action("restart-terminal"), "the exit badge");
    assert.equal(badge.textContent, "[exited 3 · Restart]");
    assert.equal(badge.className.includes("terminal-exit-failed"), true);
    assert.match(String(badge.getAttribute("title")), /does not run the last command again/);
    assert.equal(t.tabs()[0]!.className.includes("terminal-tab-ended"), true);
    assert.match(String(t.tabs()[0]!.getAttribute("title")), /\(exited\)$/);
    // what it printed stays on screen
    assert.equal(t.backend.emulator().disposed, false);
  });

  it("does not mark a shell that ended on its own with code 0 as failed", async () => {
    const { t } = await exited(CLEAN);
    const badge = need(t.action("restart-terminal"), "the exit badge");
    assert.equal(badge.textContent, "[exited 0 · Restart]");
    assert.equal(badge.className.includes("terminal-exit-failed"), false);
  });

  it("no longer counts as running", async () => {
    const { t } = await exited(FAILED);
    assert.equal(getDrawerState(t.missionId).running, 1);
  });

  it("is closed without a question, because nothing is running in it", async () => {
    const { t } = await exited(FAILED);
    const close = need(t.action("kill-terminal"), "the close button");
    assert.equal(close.getAttribute("aria-label"), "Close terminal 1");
    assert.match(String(close.getAttribute("title")), /discards what it printed/);
    await click(close);
    assert.equal(t.page('[role="alertdialog"]'), null);
    assert.deepEqual(t.backend.calls.kill, ["t-1"]);
    assert.equal(t.tabs().length, 1);
  });

  it("restarts as a new shell with the screen's size, and attaches to that one from the start", async () => {
    const { t } = await exited(FAILED);
    const old = t.backend.emulator();
    old.cols = 132;
    old.rows = 40;
    await click(t.action("restart-terminal"));
    assert.deepEqual(t.backend.calls.restart, [{ id: "t-1", cols: 132, rows: 40 }]);
    assert.equal(old.disposed, true);
    assert.equal(t.backend.emulators.length, 2);
    assert.deepEqual(t.backend.calls.ticket[1], { id: "t-1", generation: "t-1-g2", resume: null });
    assert.equal(t.action("restart-terminal"), null);
    assert.equal(t.tabs()[0]!.className.includes("terminal-tab-ended"), false);
    assert.equal(t.tabs()[0]!.textContent, "1: bash · shared");
    await t.attach();
    assert.equal(t.view().getAttribute("data-link"), "live");
    assert.equal(getDrawerState(t.missionId).running, 2);
    assert.equal((t.backend.emulator().options.host as unknown as FakeElement).contains(win.document.activeElement), true);
  });

  it("says so while the new shell starts, and asks only once", async () => {
    const { t } = await exited(FAILED);
    const pending = deferred<TerminalSession>();
    t.backend.next.restart.push(() => pending.promise);
    await click(t.action("restart-terminal"));
    const badge = need(t.action("restart-terminal"), "the exit badge");
    assert.equal(badge.textContent, "[exited 3 · Restarting…]");
    assert.equal(badge.disabled, true);
    await click(badge);
    assert.equal(t.backend.calls.restart.length, 1);
    pending.resolve(makeSession("t-1", { mission_id: t.missionId, generation: "t-1-g2" }));
    await settle();
    assert.equal(t.action("restart-terminal"), null);
  });

  it("says why when it could not be restarted, and lists again", async () => {
    const { t } = await exited(FAILED);
    const lists = t.backend.calls.list.length;
    t.backend.next.restart.push(() => Promise.reject(apiError(409, "This shell is still running.")));
    await click(t.action("restart-terminal"));
    assert.match(need(t.q(".terminal-notice"), "the notice").textContent, /This shell is still running\./);
    assert.equal(t.backend.calls.list.length, lists + 1);
  });

  it("shows a shell that had already exited when the drawer was shown", async () => {
    const t = await start({ shells: [{ id: "t-1", state: "exited", exit: { code: null, signal: "Killed", reason: "process" } }] });
    assert.equal(need(t.action("restart-terminal"), "the exit badge").textContent, "[killed · Restart]");
    assert.equal(getDrawerState(t.missionId).running, 0);
    // it ended by itself, so what it printed is kept for reading
    assert.deepEqual(t.backend.calls.kill, []);
  });
});

describe("maximizing the drawer", () => {
  it("lays it over the room, which stays on the page and takes no keys or clicks", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await t.attach();
    const writes = t.stage.styleWrites.length;
    await click(t.action("maximize-terminal"));
    assert.equal(getDrawerState(t.missionId).maximized, true);
    assert.equal(need(t.q(".terminal-drawer"), "the drawer").hasAttribute("data-maximized"), true);
    assert.equal(t.pane.hasAttribute("inert"), true);
    assert.equal(t.q('[role="separator"]'), null);
    // the row under the room keeps its height, so the room does not move underneath
    assert.equal(t.stage.styleWrites.length, writes);
    assert.equal(t.backend.emulators.length, 1);
    assert.equal(t.backend.sockets.length, 1);
    const restore = need(t.action("restore-terminal"), "the restore button");
    assert.equal(restore.getAttribute("aria-label"), "Restore terminal size");
    await click(restore);
    assert.equal(getDrawerState(t.missionId).maximized, false);
    assert.equal(t.pane.hasAttribute("inert"), false);
    assert.ok(t.q('[role="separator"]'));
  });

  it("gives the room back when the drawer goes away while maximized", async () => {
    const t = await start({ shells: [{ id: "t-1" }] });
    await click(t.action("maximize-terminal"));
    assert.equal(t.pane.hasAttribute("inert"), true);
    await t.unmount();
    assert.equal(t.pane.hasAttribute("inert"), false);
  });
});

describe("the splitter", () => {
  async function shown() {
    const t = await start({ shells: [{ id: "t-1" }] });
    await t.attach();
    const grip = need(t.q('[role="separator"]'), "the splitter");
    assert.equal(grip.getAttribute("aria-orientation"), "horizontal");
    assert.equal(grip.getAttribute("tabindex"), "0");
    return { t, grip, heights: () => t.stage.styleWrites.map((w) => w.value) };
  }

  it("moves the drawer with one style write per frame and draws nothing through React", async () => {
    const { t, grip, heights } = await shown();
    renders.reset();
    await pointer(grip, "pointerdown", 500);
    await pointer(grip, "pointermove", 470);
    await pointer(grip, "pointermove", 440);
    await pointer(grip, "pointermove", 380);
    assert.deepEqual(heights(), ["360px"]);
    win.runFrame();
    assert.deepEqual(heights(), ["360px", "480px"]);
    await pointer(grip, "pointermove", 100);
    win.runFrame();
    assert.deepEqual(heights(), ["360px", "480px", "520px"]);
    assert.equal(renders.count("TerminalPanel"), 0);
    assert.equal(renders.count("TerminalView"), 0);
    // nothing is kept until the pointer lets go
    assert.equal(getDrawerState(t.missionId).manualHeight, null);
    const kept = JSON.parse(win.localStorage.getItem(TERMINAL_LAYOUT_STORAGE_KEY) ?? "{}") as Record<string, { h?: number }>;
    assert.equal(kept[t.missionId]?.h, undefined);
  });

  it("keeps the height the pointer let go at, once", async () => {
    const { t, grip, heights } = await shown();
    await pointer(grip, "pointerdown", 500);
    await pointer(grip, "pointermove", 400);
    win.runFrame();
    await pointer(grip, "pointerup", 400);
    await settle();
    assert.equal(getDrawerState(t.missionId).manualHeight, 460);
    assert.deepEqual(heights(), ["360px", "460px"]);
    const kept = JSON.parse(win.localStorage.getItem(TERMINAL_LAYOUT_STORAGE_KEY) ?? "{}") as Record<string, { h?: number }>;
    assert.equal(kept[t.missionId]?.h, 460);
    assert.equal(need(t.q('[role="separator"]'), "the splitter").getAttribute("aria-valuenow"), "460");
    assert.equal(t.hides(), 0);
  });

  it("shows that letting go would hide the drawer, hides it, and keeps the height it had", async () => {
    const { t, grip } = await shown();
    await act(async () => {
      updateDrawer(t.missionId, { manualHeight: 400 });
    });
    await pointer(grip, "pointerdown", 500);
    await pointer(grip, "pointermove", 820);
    win.runFrame();
    const drawer = need(t.q(".terminal-drawer"), "the drawer");
    assert.equal(drawer.hasAttribute("data-collapsing"), true);
    await pointer(grip, "pointermove", 600);
    win.runFrame();
    assert.equal(drawer.hasAttribute("data-collapsing"), false);
    await pointer(grip, "pointermove", 840);
    win.runFrame();
    await pointer(grip, "pointerup", 840);
    assert.equal(drawer.hasAttribute("data-collapsing"), false);
    assert.equal(t.hides(), 1);
    assert.equal(getDrawerState(t.missionId).manualHeight, 400);
  });

  it("keeps the height and never hides when the pointer is taken away", async () => {
    const { t, grip } = await shown();
    await pointer(grip, "pointerdown", 500);
    await pointer(grip, "pointermove", 840);
    win.runFrame();
    await pointer(grip, "pointercancel", 0);
    await settle();
    assert.equal(t.hides(), 0);
    assert.equal(getDrawerState(t.missionId).manualHeight, 180);
  });

  it("takes a press without a move as no drag at all", async () => {
    const { t, grip, heights } = await shown();
    await pointer(grip, "pointerdown", 500);
    await pointer(grip, "pointerup", 500);
    assert.equal(getDrawerState(t.missionId).manualHeight, null);
    assert.deepEqual(heights(), ["360px"]);
  });

  it("ignores another button and a second finger", async () => {
    const { t, grip, heights } = await shown();
    await pointer(grip, "pointerdown", 500, { button: 2 });
    await pointer(grip, "pointermove", 300);
    assert.equal(win.runFrame(), 0);
    await pointer(grip, "pointerdown", 500, { isPrimary: false });
    await pointer(grip, "pointermove", 300);
    assert.equal(win.runFrame(), 0);
    assert.deepEqual(heights(), ["360px"]);
    assert.equal(getDrawerState(t.missionId).manualHeight, null);
  });

  it("resizes with the arrow keys, 16 pixels at a time and 64 with Shift", async () => {
    const { t, grip } = await shown();
    const up = await press(grip, "ArrowUp");
    assert.equal(up.defaultPrevented, true);
    assert.equal(getDrawerState(t.missionId).manualHeight, 376);
    await press(need(t.q('[role="separator"]'), "the splitter"), "ArrowUp", { shiftKey: true });
    assert.equal(getDrawerState(t.missionId).manualHeight, 440);
    await press(need(t.q('[role="separator"]'), "the splitter"), "ArrowDown");
    assert.equal(getDrawerState(t.missionId).manualHeight, 424);
    assert.equal(t.stage.style["--terminal-h"], "424px");
  });

  it("maximizes with End, hides with Home, and leaves a chord for whoever owns it", async () => {
    const { t, grip } = await shown();
    const chord = await press(grip, "ArrowUp", { ctrlKey: true });
    assert.equal(chord.defaultPrevented, false);
    assert.equal(getDrawerState(t.missionId).manualHeight, null);
    const other = await press(grip, "a");
    assert.equal(other.defaultPrevented, false);
    await press(grip, "Home");
    assert.equal(t.hides(), 1);
    await press(grip, "End");
    assert.equal(getDrawerState(t.missionId).maximized, true);
  });

  it("goes back to the default height on a double click", async () => {
    const { t, grip, heights } = await shown();
    await act(async () => {
      updateDrawer(t.missionId, { manualHeight: 500 });
    });
    assert.equal(heights()[heights().length - 1], "500px");
    await act(async () => {
      grip.dispatchEvent(new FakeEvent("dblclick", { button: 0, detail: 2 }));
    });
    await settle();
    assert.equal(getDrawerState(t.missionId).manualHeight, null);
    assert.equal(heights()[heights().length - 1], "360px");
  });
});

describe("pasting into a shell", () => {
  async function shown(clipboard: "granted" | "refused" | "none" = "granted") {
    const t = await start({ shells: [{ id: "t-1" }], backend: { clipboard } });
    const socket = await t.attach();
    return { t, socket, emulator: t.backend.emulator() };
  }

  it("sends one line straight to the shell", async () => {
    const { t, socket, emulator } = await shown();
    await act(async () => {
      emulator.options.onPasteText("ls -la");
    });
    assert.deepEqual(emulator.pastes, ["ls -la"]);
    assert.equal(inputSent(socket).toString(), "ls -la");
    assert.equal(t.page('[role="alertdialog"]'), null);
  });

  it("shows more than one line, and where it would go, before any of it is sent", async () => {
    const { t, socket, emulator } = await shown();
    await act(async () => {
      emulator.options.onPasteText("cd /tmp\nrm -rf build\n");
    });
    const dialog = need(t.page('[role="alertdialog"]'), "the dialog");
    assert.equal(need(dialog.querySelector(".modal-title"), "the title").textContent, "Paste 2 lines into this shell?");
    assert.match(dialog.textContent, /Host · ~\/\.local\/share\/helmroom\/shared\/m-1/);
    assert.equal(need(dialog.querySelector(".terminal-paste-preview"), "the preview").textContent, "cd /tmp\nrm -rf build\n");
    assert.match(dialog.textContent, /Each line can run as soon as it is pasted\./);
    assert.equal(win.document.activeElement, t.action("cancel"));
    assert.deepEqual(emulator.pastes, []);
    assert.equal(socket.sent.length, 0);
  });

  it("sends nothing when the paste is cancelled, and gives the keyboard back to the shell", async () => {
    const { t, socket, emulator } = await shown();
    await act(async () => {
      emulator.options.onPasteText("one\ntwo");
    });
    await click(t.action("cancel"));
    assert.equal(t.page('[role="alertdialog"]'), null);
    assert.deepEqual(emulator.pastes, []);
    assert.equal(socket.sent.length, 0);
    assert.equal((emulator.options.host as unknown as FakeElement).contains(win.document.activeElement), true);
  });

  it("sends exactly what was shown once Paste is chosen", async () => {
    const { t, socket, emulator } = await shown();
    await act(async () => {
      emulator.options.onPasteText("one\ntwo");
    });
    await click(t.action("confirm-paste"));
    assert.deepEqual(emulator.pastes, ["one\ntwo"]);
    assert.equal(inputSent(socket).toString(), "one\ntwo");
    assert.equal(t.page('[role="alertdialog"]'), null);
  });

  it("removes control characters, says how many, and asks even for one line", async () => {
    const { t, emulator } = await shown();
    await act(async () => {
      emulator.options.onPasteText("echo hi\u001b[201~; rm -rf ~");
    });
    const dialog = need(t.page('[role="alertdialog"]'), "the dialog");
    assert.equal(need(dialog.querySelector(".modal-title"), "the title").textContent, "Paste into this shell?");
    assert.match(dialog.textContent, /Nothing is sent until you choose Paste\. 1 control character was removed\./);
    await click(t.action("confirm-paste"));
    assert.deepEqual(emulator.pastes, ["echo hi[201~; rm -rf ~"]);
  });

  it("counts the lines it does not show", async () => {
    const { t, emulator } = await shown();
    await act(async () => {
      emulator.options.onPasteText(Array.from({ length: 15 }, (_, i) => `line ${i + 1}`).join("\n"));
    });
    const dialog = need(t.page('[role="alertdialog"]'), "the dialog");
    assert.equal(need(dialog.querySelector(".modal-title"), "the title").textContent, "Paste 15 lines into this shell?");
    assert.equal(need(dialog.querySelector(".terminal-paste-more"), "the count").textContent, "and 3 more lines");
    assert.equal(need(dialog.querySelector(".terminal-paste-preview"), "the preview").textContent.split("\n").length, 12);
  });

  it("refuses a paste too large to send at once", async () => {
    const { t, emulator } = await shown();
    await act(async () => {
      emulator.options.onPasteText("x".repeat(MAX_QUEUED_INPUT_BYTES));
    });
    const dialog = need(t.page('[role="alertdialog"]'), "the dialog");
    assert.match(dialog.textContent, /This is too much to paste at once\./);
    assert.equal(need(t.action("confirm-paste"), "Paste").disabled, true);
    assert.deepEqual(emulator.pastes, []);
  });

  it("ignores an empty paste", async () => {
    const { t, emulator } = await shown();
    await act(async () => {
      emulator.options.onPasteText("");
    });
    assert.deepEqual(emulator.pastes, []);
    assert.equal(t.page('[role="alertdialog"]'), null);
  });

  it("uses the browser's own paste when it comes, and never asks for the clipboard", async () => {
    const { t, emulator } = await shown();
    t.backend.clipboard.text = "from the clipboard";
    await act(async () => {
      emulator.options.onPasteKey();
      emulator.options.onPasteText("from the paste event");
    });
    await wait(PASTE_EVENT_GRACE_MS + 40);
    assert.deepEqual(emulator.pastes, ["from the paste event"]);
    assert.equal(t.backend.clipboard.reads, 0);
  });

  it("asks for the clipboard when the paste key brings no paste, once per key", async () => {
    const { t, emulator } = await shown();
    t.backend.clipboard.text = "from the clipboard";
    await act(async () => {
      emulator.options.onPasteKey();
      emulator.options.onPasteKey();
    });
    assert.equal(t.backend.clipboard.reads, 0);
    await wait(PASTE_EVENT_GRACE_MS + 40);
    assert.equal(t.backend.clipboard.reads, 1);
    assert.deepEqual(emulator.pastes, ["from the clipboard"]);
  });

  it("lets the text be pasted into a dialog when the browser withholds the clipboard", async () => {
    for (const clipboard of ["refused", "none"] as const) {
      const { t, socket, emulator } = await shown(clipboard);
      await act(async () => {
        emulator.options.onPasteKey();
      });
      await wait(PASTE_EVENT_GRACE_MS + 40);
      const dialog = need(t.page('[role="alertdialog"]'), "the dialog");
      assert.equal(need(dialog.querySelector(".modal-title"), "the title").textContent, "Paste into this shell");
      assert.match(dialog.textContent, /The browser did not hand over the clipboard\./);
      const box = need(dialog.querySelector("textarea"), "the paste box");
      assert.ok(box instanceof FakeTextControl);
      assert.equal(win.document.activeElement, box);
      assert.equal(need(t.action("confirm-paste"), "Paste").disabled, true);
      await act(async () => {
        userInput(box, "make test\n", "insertFromPaste", null);
      });
      assert.equal(need(t.action("confirm-paste"), "Paste").disabled, false);
      await click(t.action("confirm-paste"));
      assert.deepEqual(emulator.pastes, ["make test\n"]);
      assert.equal(inputSent(socket).toString(), "make test\n");
      await t.unmount();
    }
  });

  it("copies through the clipboard, and through a selection where there is none", async () => {
    const granted = await shown("granted");
    granted.emulator.options.onCopy("copied text");
    assert.deepEqual(granted.t.backend.clipboard.written, ["copied text"]);

    const none = await shown("none");
    const before = none.emulator.focuses;
    none.emulator.options.onCopy("copied text");
    assert.deepEqual(none.t.backend.clipboard.written, []);
    // the helper text box is gone again, and the keyboard is back in the shell
    assert.equal(win.document.body.querySelectorAll("textarea[aria-hidden]").length, 0);
    assert.equal(none.emulator.focuses, before + 1);
  });
});
