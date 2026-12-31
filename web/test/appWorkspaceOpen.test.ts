import assert from "node:assert/strict";
import { after, before, beforeEach, describe, it } from "node:test";
import type { Mission, Worker } from "../src/api/types";
import { installFakeDaemon, type FakeWorkspace } from "./helpers/fakeDaemon";
import { FakeEvent, installFakeDom, type FakeElement } from "./helpers/fakeDom";
import { makeMessage, makeMission, makeWorker } from "./helpers/fixtures";

// why: a click on `flagship/v2-console` in a chat room asked the daemon for a file of that name. It is a
// folder, so the daemon said "Shared file 'flagship/v2-console' not found.", and the console put that in
// the bar it keeps for a daemon it cannot reach: a bar with Retry and Settings, no way to close it, and
// nothing that ever cleared it. This file runs the whole console against a stand-in daemon and clicks the
// same links: a folder has to open in the Workspace list, and a path with nothing at it has to say so in
// a notice that the close button, Escape, another room, and the next file each take away.

const NOVA = "m-1";
const ORION = "m-2";
const VEGA = "m-3";

const missions: Mission[] = [
  makeMission(NOVA, { captain_name: "Nova", sort_order: 0 }),
  makeMission(ORION, { captain_name: "Orion", sort_order: 1 }),
  makeMission(VEGA, { captain_name: "Vega", sort_order: 2 }),
];
const NOW_SECS = Math.floor(Date.now() / 1000);
const crews = new Map<string, readonly Worker[]>([
  [NOVA, [makeWorker("w-1", NOVA, { updated_at: NOW_SECS, created_at: NOW_SECS - 500 })]],
  [ORION, []],
  [VEGA, []],
]);

const NOVA_FILES: Readonly<Record<string, string>> = {
  "README.md": "# Nova",
  "notes/plan.md": "# The plan\n\nShip the console.",
  "notes/stale.md": "soon gone",
  "flagship/v2-console/PREDICTION.md": "# Prediction",
  "flagship/v2-console/CYCLES.jsonl": "{}",
};
const NOVA_WORKSPACE: FakeWorkspace = {
  files: NOVA_FILES,
  emptyFolders: ["flagship/drafts"],
  brokenReads: ["notes/broken.md"],
};
// a daemon up to 1.2.0 answers a read of a folder with "not found"
const ORION_WORKSPACE: FakeWorkspace = { files: { "orion.md": "# Orion" }, folderReadsSayNotFound: true };
// a very large workspace is listed one folder at a time
const VEGA_WORKSPACE: FakeWorkspace = {
  files: { "top.md": "top", "deep/a/b/leaf.md": "leaf", "deep/a/other.md": "other" },
  lazy: true,
};

const win = installFakeDom();
const daemon = installFakeDaemon(missions, crews);
daemon.setWorkspace(NOVA, NOVA_WORKSPACE);
daemon.setWorkspace(ORION, ORION_WORKSPACE);
daemon.setWorkspace(VEGA, VEGA_WORKSPACE);
daemon.setChat(NOVA, [
  makeMessage("c-1", NOVA, {
    body:
      "The console work is under [flagship/v2-console](flagship/v2-console), with [the plan](notes/plan.md) " +
      "and [the readme](./README.md). Drafts go in [drafts](flagship/drafts/). The old draft " +
      "[gone.md](notes/gone.md) is no more. Later: [late folder](late/dir), [broken](notes/broken.md).",
  }),
]);
daemon.setChat(ORION, [
  makeMessage("c-2", ORION, {
    body: "Nova keeps it in [flagship/v2-console](flagship/v2-console). Mine: [orion](orion.md), [late folder](late/dir).",
  }),
]);
daemon.setChat(VEGA, [makeMessage("c-3", VEGA, { body: "The deep work is in [deep/a/b](deep/a/b)." })]);

const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { App } = await import("../src/App");

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function settle(done: () => boolean, what: string, lingerMs = 80): Promise<void> {
  const deadline = Date.now() + 15_000;
  while (!done()) {
    if (Date.now() > deadline) {
      throw new Error(`Timed out waiting for ${what}`);
    }
    await act(async () => {
      await sleep(20);
    });
  }
  await act(async () => {
    await sleep(lingerMs);
  });
}

/** Lets the console do whatever it still has to do, where a test checks that nothing more happens. */
async function rest(ms = 200): Promise<void> {
  await act(async () => {
    await sleep(ms);
  });
}

const fileRoute = (missionId: string) => `/v1/missions/${missionId}/workspace/file`;
const listRoute = (missionId: string) => `/v1/missions/${missionId}/workspace`;

describe("a path clicked in a chat room", () => {
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);

  const title = () => host.querySelector('.room-pane[data-place="here"] .chat-title')?.textContent ?? null;
  const notice = (): FakeElement | null => host.querySelector("[data-workspace-notice]");
  const noticeTone = () => notice()?.getAttribute("data-workspace-notice") ?? null;
  const noticeRole = () => notice()?.getAttribute("role") ?? null;
  const noticeTitle = () => notice()?.querySelector(".top-toast-title")?.textContent ?? null;
  const noticeDetail = () => notice()?.querySelector(".top-toast-detail")?.textContent ?? null;
  const noticeClose = (): FakeElement | null => notice()?.querySelector(".dismiss-btn") ?? null;
  const browseOffered = () => notice()?.querySelector('[data-action="browse-workspace"]') != null;
  const loadError = (): FakeElement | null => host.querySelector("[data-load-error]");
  /** The path of the file in the pane, "loading" while it is being read, or null when no pane is open. */
  const pane = () =>
    host.querySelector("[data-workspace-file-pane]")?.getAttribute("data-workspace-file-pane") ?? null;
  const railShown = () => host.querySelector(".rail-tabs") !== null;
  const tabs = () => host.querySelectorAll(".rail-tab");
  const activeTab = () =>
    (host.querySelector(".rail-tab-active")?.textContent ?? "").replace(/[\d,+]+$/, "") || null;
  const workspaceCount = () => tabs()[1]?.querySelector(".rail-tab-count")?.textContent ?? null;
  const folderRow = (path: string): FakeElement | null =>
    host.querySelector(`[data-workspace-folder="${path}"]`);
  const folderShown = (path: string) => folderRow(path) !== null;
  const folderMarked = (path: string) => folderRow(path)?.getAttribute("data-revealed") === "true";
  const folderOpen = (path: string) =>
    folderRow(path)?.querySelector(".ws-folder-toggle")?.getAttribute("aria-expanded") === "true";
  const markedFolders = () => host.querySelectorAll('[data-revealed="true"]').length;
  const fileShown = (path: string) => host.querySelector(`[data-workspace-file="${path}"]`) !== null;
  const linkTo = (path: string): FakeElement | null =>
    host
      .querySelectorAll('.room-pane[data-place="here"] .md-file-link')
      .find((el) => el.getAttribute("title") === `Open ${path} in Workspace`) ?? null;
  const paneCloseButton = (): FakeElement | null =>
    host
      .querySelectorAll(".file-inspector-pane .icon-btn")
      .find((el) => el.getAttribute("aria-label") === "Close file pane") ?? null;

  async function click(el: FakeElement | null, what: string): Promise<void> {
    if (!el) {
      throw new Error(`The console does not show ${what}.`);
    }
    await act(async () => {
      el.click();
    });
  }

  const clickLink = (path: string) => click(linkTo(path), `a link to ${path}`);

  /** Presses Escape where the reader's focus is, and says whether the console took the key. */
  async function pressEscape(on: FakeElement | null = null): Promise<boolean> {
    const ev = new FakeEvent("keydown", { key: "Escape", isComposing: false });
    await act(async () => {
      (on ?? win.document.body).dispatchEvent(ev);
    });
    return ev.defaultPrevented;
  }

  async function openRoom(missionId: string, captain: string, link: string): Promise<void> {
    await click(host.querySelector(`[data-mission-id="${missionId}"] .captain-row`), `the row of ${captain}`);
    await settle(() => title() === captain && linkTo(link) !== null, `the room of ${captain}`);
  }

  /** Opens the Workspace tab, which reads the list again, and waits for `count` files to be listed. */
  async function openWorkspaceTab(count: string): Promise<void> {
    await click(tabs()[1] ?? null, "the Workspace tab");
    await settle(() => workspaceCount() === count, `the list of ${count} shared files`);
  }

  /** Clicks a link to a path with nothing at it and waits for the console to say so. */
  async function clickMissing(path: string): Promise<void> {
    await clickLink(path);
    await settle(() => notice() !== null, `the notice about ${path}`);
  }

  before(async () => {
    await act(async () => {
      root.render(createElement(App));
    });
    await settle(() => title() === "Nova" && linkTo("notes/plan.md") !== null, "the console to load", 250);
    await act(async () => {
      daemon.stream().onopen?.();
    });
  });

  after(async () => {
    await act(async () => {
      root.unmount();
    });
  });

  // every test starts in Nova's room on the Crew tab, with nothing open and the list as the daemon has it
  beforeEach(async () => {
    daemon.setWorkspace(NOVA, NOVA_WORKSPACE);
    daemon.setWorkspace(ORION, ORION_WORKSPACE);
    if (notice()) {
      await click(noticeClose(), "the close button of the notice");
    }
    if (pane() !== null) {
      await click(paneCloseButton(), "the close button of the file pane");
    }
    if (title() !== "Nova") {
      await openRoom(NOVA, "Nova", "notes/plan.md");
    }
    if (!railShown()) {
      await click(host.querySelector('[data-action="expand-right-rail"]'), "the button that opens the right panel");
    }
    await openWorkspaceTab(String(Object.keys(NOVA_FILES).length));
    await click(tabs()[0] ?? null, "the Crew tab");
    daemon.forget();
  });

  describe("with nothing at it", () => {
    it("says so in a calm notice, not in the daemon's error and not in the bar for a daemon out of reach", async () => {
      await clickMissing("notes/gone.md");
      assert.equal(noticeTone(), "info");
      assert.equal(noticeRole(), "status");
      assert.equal(noticeTitle(), "“notes/gone.md” is not in Nova’s shared workspace.");
      assert.match(noticeDetail() ?? "", /moved or deleted/);
      assert.doesNotMatch(notice()?.textContent ?? "", /Shared file|not found/);
      assert.equal(loadError() === null, true, "the bar for a daemon out of reach stays away");
      assert.equal(pane(), null, "no file pane is left half open");
      assert.deepEqual(daemon.fileReads(), ["m-1:notes/gone.md"]);
    });

    it("has a close button that names what it does, and a click on it takes the notice away", async () => {
      await clickMissing("notes/gone.md");
      assert.equal(noticeClose()?.getAttribute("aria-label"), "Dismiss notice");
      assert.equal(noticeClose()?.getAttribute("type"), "button");
      assert.equal(noticeClose()?.querySelectorAll("svg").length, 1, "the × is drawn, not a letter");
      await click(noticeClose(), "the close button of the notice");
      assert.equal(notice() === null, true);
      await rest();
      assert.equal(notice() === null, true, "and it does not come back");
      assert.equal(pane(), null);
      assert.equal(title(), "Nova", "the room is as it was");
    });

    it("goes away on Escape", async () => {
      await clickMissing("notes/gone.md");
      assert.equal(await pressEscape(), true, "the console takes the key");
      assert.equal(notice() === null, true);
      await rest();
      assert.equal(notice() === null, true);
    });

    it("goes away on Escape pressed with the focus still on the link that was clicked", async () => {
      await clickMissing("notes/gone.md");
      assert.equal(await pressEscape(linkTo("notes/gone.md")), true);
      assert.equal(notice() === null, true);
    });

    it("shows one notice however often the link is clicked, and it closes each time", async () => {
      for (let round = 0; round < 3; round += 1) {
        await clickMissing("notes/gone.md");
        assert.equal(host.querySelectorAll("[data-workspace-notice]").length, 1);
        if (round % 2 === 0) {
          await click(noticeClose(), "the close button of the notice");
        } else {
          await pressEscape();
        }
        assert.equal(notice() === null, true, `after round ${round + 1}`);
      }
    });

    it("leaves Escape alone once there is no notice to close", async () => {
      assert.equal(await pressEscape(), false);
      assert.equal(title(), "Nova");
    });

    it("offers the Workspace list, where the right file can be found", async () => {
      await clickMissing("notes/gone.md");
      assert.equal(browseOffered(), true);
      await click(notice()?.querySelector('[data-action="browse-workspace"]') ?? null, "Browse workspace");
      await settle(() => activeTab() === "Workspace", "the Workspace tab");
      assert.equal(notice() === null, true, "the notice has done its work");
      assert.equal(fileShown("notes/plan.md"), true);
      assert.equal(markedFolders(), 0, "no folder is marked: none was asked for");
    });

    it("takes a notice away with Escape before it closes the file pane behind it", async () => {
      await clickLink("notes/plan.md");
      await settle(() => pane() === "notes/plan.md", "the plan to open");
      await clickMissing("notes/gone.md");
      assert.equal(pane(), "notes/plan.md", "the file that was open stays open, whole");
      assert.equal(await pressEscape(), true);
      assert.equal(notice() === null, true);
      assert.equal(pane(), "notes/plan.md", "the first Escape took only the notice");
      await pressEscape();
      assert.equal(pane(), null, "the second closes the pane");
    });

    it("reads a link through the daemon's failure as an error, and that closes the same two ways", async () => {
      await clickLink("notes/broken.md");
      await settle(() => notice() !== null, "the error");
      assert.equal(noticeTone(), "error");
      assert.equal(noticeRole(), "alert");
      assert.equal(noticeTitle(), "Could not open “notes/broken.md”.");
      assert.equal(noticeDetail(), "Failed reading shared file 'notes/broken.md': disk error");
      assert.equal(noticeClose()?.getAttribute("aria-label"), "Dismiss error");
      assert.equal(browseOffered(), false);
      assert.equal(pane(), null);
      await click(noticeClose(), "the close button of the error");
      assert.equal(notice() === null, true);

      await clickLink("notes/broken.md");
      await settle(() => notice() !== null, "the error again");
      assert.equal(await pressEscape(), true);
      assert.equal(notice() === null, true);
    });
  });

  describe("that is a folder", () => {
    it("opens the folder in the Workspace list and says nothing about a missing file", async () => {
      assert.equal(activeTab(), "Crew");
      await clickLink("flagship/v2-console");
      await settle(() => folderMarked("flagship/v2-console"), "the folder to be shown");
      assert.equal(activeTab(), "Workspace");
      assert.equal(notice() === null, true, "no notice");
      assert.equal(loadError() === null, true, "no error bar");
      assert.equal(pane(), null, "no file pane");
      assert.equal(folderOpen("flagship"), true, "the folder above it is open");
      assert.equal(folderOpen("flagship/v2-console"), true);
      assert.equal(fileShown("flagship/v2-console/PREDICTION.md"), true);
      assert.equal(fileShown("flagship/v2-console/CYCLES.jsonl"), true);
      assert.equal(markedFolders(), 1, "only the folder that was asked for is marked");
      assert.deepEqual(daemon.fileReads(), [], "the daemon was not asked to read a folder as a file");
    });

    it("opens the folders above it when the reader had closed them", async () => {
      await clickLink("flagship/v2-console");
      await settle(() => folderMarked("flagship/v2-console"), "the folder to be shown");
      await click(folderRow("flagship")?.querySelector(".ws-folder-toggle") ?? null, "the flagship folder");
      assert.equal(folderShown("flagship/v2-console"), false, "closed by hand");
      await click(tabs()[0] ?? null, "the Crew tab");
      await clickLink("flagship/v2-console");
      await settle(() => folderMarked("flagship/v2-console"), "the folder to be shown again");
      assert.equal(activeTab(), "Workspace");
      assert.equal(folderOpen("flagship"), true);
      assert.equal(fileShown("flagship/v2-console/PREDICTION.md"), true);
    });

    it("marks the folder for a moment only", async () => {
      await clickLink("flagship/v2-console");
      await settle(() => folderMarked("flagship/v2-console"), "the folder to be shown");
      await settle(() => !folderMarked("flagship/v2-console"), "the mark to fade");
      assert.equal(folderOpen("flagship/v2-console"), true, "the folder stays open");
      assert.equal(activeTab(), "Workspace");
    });

    it("opens a folder with nothing in it, written with a slash at its end", async () => {
      await clickLink("flagship/drafts");
      await settle(() => folderMarked("flagship/drafts"), "the empty folder to be shown");
      assert.equal(notice() === null, true);
      assert.equal(folderOpen("flagship/drafts"), true);
      assert.deepEqual(daemon.fileReads(), []);
    });

    it("opens the right panel again when it was closed", async () => {
      await click(host.querySelector('[data-action="collapse-right-rail"]'), "the button that closes the right panel");
      assert.equal(railShown(), false);
      await clickLink("flagship/v2-console");
      await settle(() => folderMarked("flagship/v2-console"), "the folder to be shown");
      assert.equal(railShown(), true);
      assert.equal(activeTab(), "Workspace");
      assert.equal(fileShown("flagship/v2-console/PREDICTION.md"), true);
    });

    it("takes away a notice left by an earlier click", async () => {
      await clickMissing("notes/gone.md");
      await clickLink("flagship/v2-console");
      assert.equal(notice() === null, true, "gone with the click, before anything is read");
      await settle(() => folderMarked("flagship/v2-console"), "the folder to be shown");
      assert.equal(notice() === null, true);
    });

    it("finds a folder made after the list was read, by asking the daemon what is beside it", async () => {
      daemon.setWorkspace(NOVA, { ...NOVA_WORKSPACE, files: { ...NOVA_FILES, "late/dir/new.md": "new" } });
      await clickLink("late/dir");
      await settle(() => folderMarked("late/dir"), "the new folder to be shown");
      assert.equal(notice() === null, true, "a folder is not a missing file");
      assert.equal(pane(), null);
      assert.equal(activeTab(), "Workspace");
      assert.equal(folderOpen("late"), true);
      assert.equal(fileShown("late/dir/new.md"), true);
      assert.deepEqual(daemon.fileReads(), ["m-1:late/dir"], "one read, which the daemon refused");
      const asked = daemon.calls
        .filter((c) => c.path === listRoute(NOVA) && c.query.get("dir") !== null)
        .map((c) => c.query.get("dir"));
      assert.equal(asked.includes("late"), true, "the folder it lies in was listed");
    });

    it("says a path is not there when the folder beside it holds no such folder", async () => {
      await clickMissing("late/dir");
      assert.equal(noticeTitle(), "“late/dir” is not in Nova’s shared workspace.");
      assert.equal(activeTab(), "Crew", "the reader is not moved to a list that has nothing to show");
    });
  });

  describe("and what takes its notice away", () => {
    it("is another room: the notice does not follow the reader there, or back", async () => {
      await clickMissing("notes/gone.md");
      await openRoom(ORION, "Orion", "orion.md");
      assert.equal(notice() === null, true, "gone in the next room");
      await openRoom(NOVA, "Nova", "notes/plan.md");
      assert.equal(notice() === null, true, "and not back on return");
    });

    it("is a crewmate's room of the same Captain", async () => {
      await clickMissing("notes/gone.md");
      const crewmate = host.querySelectorAll(".crew-node-btn").find((el) => el.textContent.includes("Crew w-1"));
      await click(crewmate ?? null, "the crewmate's row");
      await settle(() => title() === "Crew w-1", "the crewmate's room");
      assert.equal(notice() === null, true);
    });

    it("is a file that opens: the notice goes with the click, before the file has arrived", async () => {
      await clickMissing("notes/gone.md");
      const release = daemon.hold(fileRoute(NOVA));
      await clickLink("notes/plan.md");
      assert.equal(notice() === null, true, "gone at once");
      assert.equal(pane(), "loading");
      release();
      await settle(() => pane() === "notes/plan.md", "the plan to open");
      assert.equal(notice() === null, true);
      assert.equal(loadError() === null, true);
    });

    it("is Settings: the notice is not waiting there, or on the way back", async () => {
      await clickMissing("notes/gone.md");
      const settings = host.querySelectorAll("button").find((el) => el.getAttribute("aria-label") === "Settings");
      await click(settings ?? null, "the Settings button");
      await settle(() => host.querySelector(".settings-shell") !== null, "Settings");
      assert.equal(notice() === null, true);
      await pressEscape();
      await settle(() => host.querySelector(".settings-shell") === null, "Settings to close");
      assert.equal(notice() === null, true);
    });

    it("is a page that takes the room's place: the notice is not waiting there, or on the way back", async () => {
      await clickMissing("notes/gone.md");
      const pinsButton = () => host.querySelector('[data-tool-btn="pins"]');
      const pinsPageShown = () => host.querySelector('[data-pins-panel="page"]') !== null;
      await click(pinsButton(), "the Pins button of the left panel");
      await settle(pinsPageShown, "the Pins page");
      assert.equal(notice() === null, true);
      await click(pinsButton(), "the Pins button of the left panel");
      await settle(() => !pinsPageShown() && linkTo("notes/plan.md") !== null, "the room to come back");
      assert.equal(notice() === null, true);
    });

    it("is never shown for a click whose answer comes after the reader has left the room", async () => {
      const release = daemon.hold(fileRoute(NOVA));
      await clickLink("notes/gone.md");
      assert.equal(pane(), "loading");
      await openRoom(ORION, "Orion", "orion.md");
      release();
      await settle(() => daemon.fileReads().includes("m-1:notes/gone.md"), "the late answer");
      await rest();
      assert.equal(notice() === null, true, "the answer to a click in Nova's room says nothing in Orion's");
      assert.equal(pane(), null, "and leaves no pane waiting");
    });
  });

  describe("while its file is still being read", () => {
    it("closes the waiting pane on Escape, and the file does not open it again when it arrives", async () => {
      const release = daemon.hold(fileRoute(NOVA));
      await clickLink("notes/plan.md");
      assert.equal(pane(), "loading");
      await pressEscape();
      assert.equal(pane(), null, "Escape closes a pane that is still loading");
      release();
      await rest(300);
      assert.equal(pane(), null, "the reader closed it; the late file stays out");
      assert.equal(notice() === null, true);
    });

    it("closes the waiting pane with its close button, and stays closed", async () => {
      const release = daemon.hold(fileRoute(NOVA));
      await clickLink("notes/plan.md");
      assert.equal(pane(), "loading");
      await click(paneCloseButton(), "the close button of the file pane");
      assert.equal(pane(), null);
      release();
      await rest(300);
      assert.equal(pane(), null);
    });

    it("shows the file of the later click when the earlier one answers last", async () => {
      const releaseFirst = daemon.hold(fileRoute(NOVA));
      await clickLink("notes/plan.md");
      const releaseSecond = daemon.hold(fileRoute(NOVA));
      await clickLink("README.md");
      releaseSecond();
      await settle(() => pane() === "README.md", "the readme to open");
      releaseFirst();
      await rest(300);
      assert.equal(pane(), "README.md", "the earlier answer does not take the pane back");
    });

    it("says nothing about an earlier click that failed once a later one has opened", async () => {
      const releaseFirst = daemon.hold(fileRoute(NOVA));
      await clickLink("notes/gone.md");
      const releaseSecond = daemon.hold(fileRoute(NOVA));
      await clickLink("README.md");
      releaseSecond();
      await settle(() => pane() === "README.md", "the readme to open");
      releaseFirst();
      await rest(300);
      assert.equal(notice() === null, true, "the reader has moved on from that click");
      assert.equal(pane(), "README.md");
    });
  });

  describe("in another Captain's room", () => {
    it("is looked for in that Captain's workspace, and named as that Captain's when it is not there", async () => {
      await openRoom(ORION, "Orion", "flagship/v2-console");
      daemon.forget();
      await clickMissing("flagship/v2-console");
      assert.equal(noticeTone(), "info");
      assert.equal(noticeTitle(), "“flagship/v2-console” is not in Orion’s shared workspace.");
      assert.match(noticeDetail() ?? "", /outside this workspace/);
      assert.deepEqual(daemon.fileReads(), ["m-2:flagship/v2-console"]);
      assert.equal(loadError() === null, true);
      await click(noticeClose(), "the close button of the notice");
      assert.equal(notice() === null, true);
    });

    it("opens a folder for a daemon that still answers a folder with \"not found\"", async () => {
      await openRoom(ORION, "Orion", "late/dir");
      daemon.setWorkspace(ORION, {
        ...ORION_WORKSPACE,
        files: { ...ORION_WORKSPACE.files, "late/dir/new.md": "new" },
      });
      daemon.forget();
      await clickLink("late/dir");
      await settle(() => folderMarked("late/dir"), "the folder to be shown");
      assert.equal(notice() === null, true, "the old daemon's \"not found\" is not passed on");
      assert.equal(loadError() === null, true);
      assert.equal(pane(), null);
      assert.equal(activeTab(), "Workspace");
      assert.equal(fileShown("late/dir/new.md"), true);
      assert.deepEqual(daemon.fileReads(), ["m-2:late/dir"]);
    });

    it("opens a folder deep in a workspace that is listed one folder at a time", async () => {
      await openRoom(VEGA, "Vega", "deep/a/b");
      daemon.forget();
      await clickLink("deep/a/b");
      await settle(() => folderMarked("deep/a/b") && fileShown("deep/a/b/leaf.md"), "the deep folder to be shown");
      assert.equal(notice() === null, true);
      assert.equal(pane(), null);
      assert.equal(activeTab(), "Workspace");
      assert.equal(folderOpen("deep"), true);
      assert.equal(folderOpen("deep/a"), true);
      assert.equal(folderOpen("deep/a/b"), true);
      assert.equal(fileShown("deep/a/other.md"), true, "the folders on the way were read too");
      assert.equal(markedFolders(), 1);
    });
  });

  describe("and a row of the Workspace list", () => {
    it("says a file is gone when it was deleted after the list was read, and drops its row", async () => {
      await openWorkspaceTab(String(Object.keys(NOVA_FILES).length));
      assert.equal(fileShown("notes/stale.md"), true);
      const kept = Object.fromEntries(Object.entries(NOVA_FILES).filter(([path]) => path !== "notes/stale.md"));
      daemon.setWorkspace(NOVA, { ...NOVA_WORKSPACE, files: kept });
      await click(host.querySelector('[data-workspace-file="notes/stale.md"]'), "the row of the stale file");
      await settle(() => notice() !== null && !fileShown("notes/stale.md"), "the notice and the fresh list");
      assert.equal(noticeTitle(), "“notes/stale.md” is not in Nova’s shared workspace.");
      assert.equal(pane(), null, "no pane is left waiting for a file that will not come");
      assert.equal(fileShown("notes/plan.md"), true, "the rest of the list is still there");
      await pressEscape();
      assert.equal(notice() === null, true);
    });

    it("still opens a file that is there", async () => {
      await openWorkspaceTab(String(Object.keys(NOVA_FILES).length));
      await click(host.querySelector('[data-workspace-file="notes/plan.md"]'), "the row of the plan");
      await settle(() => pane() === "notes/plan.md", "the plan to open");
      assert.equal(notice() === null, true);
    });
  });

  describe("and the bar for a failure of the console itself", () => {
    /** Asks for the live models, which this stand-in daemon has no route for, so the console reports a failure. */
    async function failModelSync(): Promise<void> {
      if (host.querySelector(".mp-sync-btn") === null) {
        await click(host.querySelector('.room-pane[data-place="here"] .model-trigger'), "the model chooser");
      }
      await click(host.querySelector(".mp-sync-btn"), "the button that syncs the models");
      await settle(() => loadError() !== null, "the failure to be reported");
    }

    it("can be closed with its close button", async () => {
      await failModelSync();
      const close = loadError()?.querySelector(".dismiss-btn") ?? null;
      assert.equal(close?.getAttribute("aria-label"), "Dismiss error");
      assert.equal(loadError()?.querySelectorAll(".btn-pill").length, 2, "Retry and Settings are still offered");
      await click(close, "the close button of the error bar");
      assert.equal(loadError() === null, true);
      await rest();
      assert.equal(loadError() === null, true, "and it stays closed");
    });

    it("can be closed with Escape, which then goes on to close what is under it", async () => {
      await failModelSync();
      assert.equal(await pressEscape(), true);
      assert.equal(loadError() === null, true);
      assert.equal(host.querySelector(".mp-sync-btn") !== null, true, "the first Escape took only the bar");
      await pressEscape();
      assert.equal(host.querySelector(".mp-sync-btn") === null, true, "the second closes the model chooser");
    });
  });
});
