import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { extname, join, normalize } from "node:path";
import { after, before, describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { findChrome, launchChrome, type ChromePage } from "../bench/cdp.mjs";
import type { MissionProgress } from "../src/api/types";
import { auditGeometry } from "./helpers/geometry";

/**
 * Draws the Hillclimb banner and sheet in a real browser and measures every word in them.
 *
 * why: the other tests have no layout, so words written over each other, or cut off at the edge of a chart, pass them
 */
const WEB = fileURLToPath(new URL("..", import.meta.url));
/** The chat pane in a narrow window, a small one, a laptop with both side panels, the same with one, and a big screen. */
const PANES = [452, 622, 760, 946, 1176, 1426];
const TYPES: Readonly<Record<string, string>> = {
  ".html": "text/html",
  ".js": "text/javascript",
  ".css": "text/css",
  ".woff2": "font/woff2",
};

const chrome = (() => {
  try {
    return findChrome();
  } catch {
    return null;
  }
})();
const skip =
  chrome === null && process.env.REQUIRE_GATE_DEPS !== "1"
    ? "needs Chrome or Chromium (set REQUIRE_GATE_DEPS=1 to make that a failure)"
    : false;

describe("Hillclimb geometry in a real browser", { skip }, () => {
  let out = "";
  let server: Server;
  let page: ChromePage;
  let close: (() => Promise<void>) | undefined;

  before(async () => {
    assert.ok(chrome, "Chrome or Chromium is needed for this check");
    out = mkdtempSync(join(tmpdir(), "helmroom-geometry-"));
    const { build } = await import("vite");
    const { default: react } = await import("@vitejs/plugin-react");
    await build({
      configFile: false,
      root: join(WEB, "test/geometry"),
      publicDir: join(WEB, "public"),
      logLevel: "error",
      plugins: [react()],
      build: { outDir: out, emptyOutDir: true, minify: false },
    });
    server = createServer((req, res) => {
      const path = normalize(new URL(req.url ?? "/", "http://localhost").pathname);
      const file = join(out, path === "/" ? "index.html" : path);
      if (!file.startsWith(out) || !existsSync(file)) {
        res.writeHead(404).end();
        return;
      }
      res.writeHead(200, { "Content-Type": TYPES[extname(file)] ?? "application/octet-stream" });
      res.end(readFileSync(file));
    });
    await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
    // why: a build machine may not let a browser set up its own sandbox, and this one only opens the page built above
    if (process.env.CI) process.env.BENCH_CHROME_NO_SANDBOX ??= "1";
    ({ page, close } = await launchChrome({ width: 1500, height: 900 }));
    await page.send("Page.enable");
    const loaded = new Promise<void>((done) => page.on("Page.loadEventFired", () => done()));
    await page.send("Page.navigate", {
      url: `http://127.0.0.1:${(server.address() as AddressInfo).port}/`,
    });
    await loaded;
    const faces = await page.evaluate<number>("fontsLoaded()");
    assert.ok(faces > 0, "the console's own font has to be there, or the widths measured are of another one");
  });

  after(async () => {
    await close?.();
    server?.close();
    if (out) rmSync(out, { recursive: true, force: true });
  });

  const show = (width: number, open: boolean, slots?: MissionProgress["slots"] | null) =>
    page.evaluate(`showView(${width}, ${open}, ${slots === undefined ? "undefined" : JSON.stringify(slots)})`);
  const click = (selector: string, words = "") =>
    page.evaluate(`clickOn(${JSON.stringify(selector)}, ${JSON.stringify(words)})`);
  const audit = (...roots: string[]) =>
    page.evaluate<string[]>(`(${auditGeometry})(${JSON.stringify(roots)})`);
  /** Collects what is wrong on each view, so one run names all of it. */
  const collect = () => {
    const found: string[] = [];
    return {
      found,
      async look(view: string, ...roots: string[]) {
        for (const problem of await audit(...roots)) found.push(`${view}: ${problem}`);
      },
    };
  };
  const BANNER = ".progress-banner";
  const SHEET = ".progress-sheet";

  it("sees words that are written over each other or cut off", async () => {
    await show(946, false);
    await page.evaluate(`(() => {
      const style = document.createElement("style");
      style.id = "broken";
      style.textContent = ".progress-slot, .progress-slot * { min-width: 0 !important; overflow: visible !important } .progress-slot { flex: 0 1 60px !important }";
      document.head.append(style);
    })()`);
    const problems = await audit(BANNER);
    await page.evaluate(`document.getElementById("broken").remove()`);
    assert.ok(problems.some((p) => p.startsWith("words overlap")), problems.join("\n"));
    assert.ok(problems.some((p) => p.startsWith("words leave their slot")), problems.join("\n"));
  });

  it("keeps every banner figure in its own slot, whatever the Captain writes and however wide the pane is", async () => {
    const { found, look } = collect();
    const long = "unbroken-".repeat(40);
    const banners: Readonly<Record<string, MissionProgress["slots"] | null | undefined>> = {
      real: undefined,
      short: [
        { label: "Recall", value: "78.1%", delta: "+3.2", tone: "ok" },
        { label: "Leaks", value: "0/8", tone: "ok" },
      ],
      "one long": [{ label: long, value: long, delta: long, tone: "warn" }],
      "four long": [1, 2, 3, 4].map((n) => ({ label: `${n} ${long}`, value: long, delta: long, tone: "ok" as const })),
      "other scripts": [1, 2, 3, 4].map(() => ({
        label: "検索ベンチマークの合計（第30回）",
        value: "8勝 · 29分 · 12敗 🚀🚀🚀",
        delta: "すべての競合との比較 · 4レーン稼働中",
        tone: "warn" as const,
      })),
      none: null,
    };
    for (const [name, slots] of Object.entries(banners)) {
      for (const width of PANES) {
        await show(width, false, slots);
        await look(`${name} banner at ${width}px`, BANNER);
      }
    }
    assert.deepEqual(found, []);
  });

  it("says a figure in full in the tooltip of its slot, also when the slot cuts it short", async () => {
    const long = "unbroken-".repeat(40).trim();
    await show(946, false, [{ label: "Recall", value: long, delta: `+3 ${long}`, tone: "ok" }]);
    const title = await page.evaluate<string>(`document.querySelector(".progress-slot").title`);
    assert.equal(title, `Recall\n${long}\n+3 ${long}`);
  });

  it("shows all four real figures at once on a laptop with both side panels open", async () => {
    await show(946, false);
    const hidden = await page.evaluate<number>(
      `(() => { const s = document.querySelector(".progress-banner-left"); return s.scrollWidth - s.clientWidth; })()`,
    );
    assert.ok(hidden <= 0, `${hidden}px of the figures have to be scrolled to`);
  });

  it("fades the side of the banner that goes on, and reaches its end with the wheel", async () => {
    await show(622, false);
    const edges = () =>
      page.evaluate<string>(`document.querySelector(".progress-banner-left").className.replace("progress-banner-left", "").trim()`);
    assert.equal(await edges(), "has-more-right");
    await page.evaluate(`(async () => {
      const strip = document.querySelector(".progress-banner-left");
      strip.dispatchEvent(new WheelEvent("wheel", { deltaY: 5000, bubbles: true }));
      await new Promise((done) => setTimeout(done, 100));
    })()`);
    assert.equal(await edges(), "has-more-left");
  });

  it("keeps every word of every chart inside it and off the others", async () => {
    const { found, look } = collect();
    for (const width of PANES) {
      await show(width, true);
      await click(".progress-sheet-tab", "Benchmarks");
      await click(".bench-mode-btn", "Graph");
      for (const group of ["losses", "realworld", "multihop", "public", "scale", "safety", "e2e", "sealed", "__all__"]) {
        await click(`[data-bench-group="${group}"]`);
        await look(`${group} chart at ${width}px`, SHEET);
      }
      await click(".bench-link-btn", "All");
      await look(`all benchmarks ticked at ${width}px`, SHEET);
      for (const [group, name] of [["losses", "LOSS #1"], ["realworld", "OfficeWorkBench / Open (400t"]] as const) {
        await click(`[data-bench-group="${group}"]`);
        await click(".bench-series-name-btn", name);
        await look(`${name} against its rivals at ${width}px`, SHEET);
      }
    }
    assert.deepEqual(found, []);
  });

  it("keeps the table, the ideas and the brief readable", async () => {
    const { found, look } = collect();
    for (const width of PANES) {
      await show(width, true);
      await click(".progress-sheet-tab", "Benchmarks");
      await click(".bench-mode-btn", "Table");
      await click(`[data-bench-group="__all__"]`);
      await look(`table at ${width}px`, SHEET);
      await click(".bench-cell-name-text", "LOSS #1");
      await look(`open table row at ${width}px`, SHEET);
      await click(".bench-graph-btn", "Graph");
      await look(`graph popup at ${width}px`, ".bench-graph-modal-card");
      await click('[data-action="close-bench-graph-modal"]');
      await click(".bench-cell-name-text", "LOSS #1");
      await click(".progress-sheet-tab", "Ideas");
      await look(`ideas at ${width}px`, SHEET);
      await click(".idea-cell-title", "Decisions, Docs");
      await look(`open idea at ${width}px`, SHEET);
      await click(".progress-sheet-tab", "Brief");
      await look(`brief at ${width}px`, SHEET);
      await click('[data-learning-id="learn-learn-1"]');
      await look(`a learning at ${width}px`, SHEET);
      await click('[data-action="learning-back"]');
    }
    assert.deepEqual(found, []);
  });
});
