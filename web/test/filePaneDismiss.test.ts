import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { afterEach, describe, it } from "node:test";
import type { CaptainClient } from "../src/api/client";
import type { SharedFile } from "../src/api/types";
import { FakeEvent, installFakeDom, userInput, type FakeElement, type FakeTextControl } from "./helpers/fakeDom";

// why: the file pane heard Escape only once its file had arrived, so a pane waiting on a slow or missing
// file could not be closed from the keyboard, and the banner it shows when a save or a download fails had
// no way to be closed at all. These tests hold the pane to both.

const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { WorkspaceFilePane } = await import("../src/components/WorkspaceFilePane");

const NOTES: SharedFile = {
  mission_id: "m-1",
  path: "notes/todo.txt",
  content: "first line",
  size_bytes: 10,
  updated_by: "Nova",
  updated_at: 1_800_000_000,
};

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

interface Mounted {
  readonly host: FakeElement;
  /** How many times the pane asked to be closed. */
  readonly closes: () => number;
  /** What the pane asked to save, as `<path>=<text>`, in order. */
  readonly saves: () => string[];
  readonly unmount: () => Promise<void>;
}

let mounted: Mounted | null = null;

async function mount(opts: {
  readonly file: SharedFile | null;
  readonly loading?: boolean;
  /** The message a download fails with; a download succeeds when this is left out. */
  readonly downloadFails?: string;
  /** The message a save fails with; a save succeeds when this is left out. */
  readonly saveFails?: string;
}): Promise<Mounted> {
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);
  let closes = 0;
  const saves: string[] = [];
  const client = {
    downloadWorkspaceFile: async () => {
      if (opts.downloadFails !== undefined) {
        throw new Error(opts.downloadFails);
      }
      return { filename: "todo.txt" };
    },
  } as unknown as CaptainClient;
  await act(async () => {
    root.render(
      createElement(WorkspaceFilePane, {
        file: opts.file,
        client,
        loading: opts.loading === true,
        fleetName: "Nova",
        fleetAgentCount: 1,
        onClose: () => {
          closes += 1;
        },
        onSave: async (path: string, content: string) => {
          saves.push(`${path}=${content}`);
          if (opts.saveFails !== undefined) {
            throw new Error(opts.saveFails);
          }
        },
      }),
    );
  });
  mounted = {
    host,
    closes: () => closes,
    saves: () => saves,
    unmount: async () => {
      await act(async () => {
        root.unmount();
      });
      host.remove();
    },
  };
  return mounted;
}

async function pressEscape(): Promise<boolean> {
  const ev = new FakeEvent("keydown", { key: "Escape", isComposing: false });
  await act(async () => {
    win.document.body.dispatchEvent(ev);
  });
  return ev.defaultPrevented;
}

async function click(el: FakeElement | null, what: string): Promise<void> {
  if (!el) {
    throw new Error(`The pane does not show ${what}.`);
  }
  await act(async () => {
    el.click();
    await sleep(20);
  });
}

const paneState = (m: Mounted) =>
  m.host.querySelector("[data-workspace-file-pane]")?.getAttribute("data-workspace-file-pane") ?? null;
const banner = (m: Mounted): FakeElement | null => m.host.querySelector(".file-pane-err");
const bannerText = (m: Mounted) => banner(m)?.querySelector(".file-pane-err-text")?.textContent ?? null;
const bannerClose = (m: Mounted): FakeElement | null => banner(m)?.querySelector(".dismiss-btn") ?? null;
const editor = (m: Mounted) => m.host.querySelector(".file-pane-source") as FakeTextControl | null;
const saveButton = (m: Mounted): FakeElement | null => m.host.querySelector('[data-action="save-workspace-pane"]');

describe("the workspace file pane", () => {
  afterEach(async () => {
    await mounted?.unmount();
    mounted = null;
  });

  describe("and Escape", () => {
    it("closes the pane while its file is still being read", async () => {
      const m = await mount({ file: null, loading: true });
      assert.equal(paneState(m), "loading");
      await pressEscape();
      assert.equal(m.closes(), 1);
    });

    it("closes the pane once its file is shown", async () => {
      const m = await mount({ file: NOTES });
      assert.equal(paneState(m), "notes/todo.txt");
      await pressEscape();
      assert.equal(m.closes(), 1);
    });

    it("is not heard by a pane that has been taken away", async () => {
      const m = await mount({ file: null, loading: true });
      await m.unmount();
      mounted = null;
      await pressEscape();
      assert.equal(m.closes(), 0);
    });
  });

  describe("when a download fails", () => {
    it("says so in a banner with a close button, and a click on it takes the banner away", async () => {
      const m = await mount({ file: NOTES, downloadFails: "Disk full" });
      assert.equal(banner(m) === null, true, "no banner before anything has failed");
      await click(m.host.querySelector('[data-action="download-workspace-file"]'), "the download button");
      assert.equal(bannerText(m), "Disk full");
      assert.equal(banner(m)?.getAttribute("role"), "alert");
      assert.equal(bannerClose(m)?.getAttribute("aria-label"), "Dismiss error");
      assert.equal(bannerClose(m)?.getAttribute("type"), "button");
      await click(bannerClose(m), "the close button of the banner");
      assert.equal(banner(m) === null, true);
      assert.equal(paneState(m), "notes/todo.txt", "the pane and its file stay");
      assert.equal(m.closes(), 0, "closing the banner does not close the pane");
    });

    it("gives Escape to the banner first and to the pane second", async () => {
      const m = await mount({ file: NOTES, downloadFails: "Disk full" });
      await click(m.host.querySelector('[data-action="download-workspace-file"]'), "the download button");
      assert.equal(bannerText(m), "Disk full");
      assert.equal(await pressEscape(), true, "the pane takes the key");
      assert.equal(banner(m) === null, true);
      assert.equal(m.closes(), 0, "the first Escape took only the banner");
      await pressEscape();
      assert.equal(m.closes(), 1, "the second closes the pane");
    });
  });

  describe("when a save fails", () => {
    it("keeps the reader's edits in the pane after the banner is closed", async () => {
      const m = await mount({ file: NOTES, saveFails: "The workspace is read-only" });
      const box = editor(m);
      if (!box) {
        throw new Error("The pane does not show its editor.");
      }
      await act(async () => {
        userInput(box, "first line, edited", "insertText", ", edited");
      });
      await click(saveButton(m), "the Save button");
      assert.deepEqual(m.saves(), ["notes/todo.txt=first line, edited"]);
      assert.equal(bannerText(m), "The workspace is read-only");
      assert.equal(await pressEscape(), true);
      assert.equal(banner(m) === null, true);
      assert.equal(m.closes(), 0);
      assert.equal(editor(m)?.value, "first line, edited", "the unsaved text is still there");
      assert.equal(saveButton(m) !== null, true, "and can be saved again");
    });
  });
});

// why: the fake document has no layout, so what keeps a close button in reach of the pointer is checked
// in the rules themselves. The pane in a chat room was fixed to the window's top right corner, where it
// lay over the right end of any bar above the columns, close button included.
describe("the style rules that keep a close button in reach", () => {
  const css = readFileSync(new URL("../src/styles/console.css", import.meta.url), "utf8").replace(
    /\/\*[\s\S]*?\*\//g,
    "",
  );
  const rules: { selectors: string[]; body: string }[] = [];
  const re = /([^{}]+)\{([^{}]*)\}/g;
  for (let m = re.exec(css); m !== null; m = re.exec(css)) {
    rules.push({
      selectors: m[1]!.split(",").map((s) => s.replace(/\s+/g, " ").trim()),
      body: m[2]!,
    });
  }
  /** Everything declared for exactly this selector, from every rule that names it. */
  const declared = (selector: string) =>
    rules
      .filter((r) => r.selectors.includes(selector))
      .map((r) => r.body)
      .join("\n");

  it("place the chat room's file pane against the columns, below the bars, and not against the window", () => {
    assert.match(declared(".file-inspector-pane-chat"), /position:\s*absolute\s*;/);
    assert.doesNotMatch(declared(".file-inspector-pane-chat"), /position:\s*fixed/);
    assert.match(declared(".app-columns"), /position:\s*relative\s*;/);
  });

  it("keep the bars above the columns in the page's flow, where nothing placed in the columns can cover them", () => {
    assert.doesNotMatch(declared(".top-toast"), /position:\s*(fixed|absolute)/);
    assert.match(declared(".top-toast-actions"), /flex-shrink:\s*0\s*;/, "a long message must not squeeze the buttons out");
  });

  it("draw the close button as a target of 24px that takes its colour from the bar it closes", () => {
    const rule = declared(".dismiss-btn");
    assert.match(rule, /width:\s*24px\s*;/);
    assert.match(rule, /height:\s*24px\s*;/);
    assert.match(rule, /color:\s*inherit\s*;/);
    assert.match(rule, /cursor:\s*pointer\s*;/);
    assert.match(rule, /flex-shrink:\s*0\s*;/);
    assert.doesNotMatch(rule, /pointer-events:\s*none/);
  });
});
