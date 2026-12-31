import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { before, describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";
import { build } from "vite";

const WEB = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const SRC = join(WEB, "src");

/** The terminal code a page loads before any drawer is shown. Everything else waits for the first open. */
const EAGER_TERMINAL_FILES = [
  "src/lib/scrollAnchor.ts",
  "src/terminal/RoomStage.tsx",
  "src/terminal/TerminalTrigger.tsx",
  "src/terminal/terminalShortcut.ts",
  "src/terminal/terminalStage.ts",
  "src/terminal/terminalStore.ts",
];
/**
 * The most the always-loaded terminal code may weigh, in bytes of source after unused code is dropped
 * and before it is made small.
 * why: a visit that never opens a terminal pays for this on every load; it is a key listener, a button
 * and a small store, and anything heavier belongs in the drawer's own file
 */
const EAGER_TERMINAL_BUDGET_BYTES = 12_000;
/** The most the drawer's own script and stylesheet may weigh together, compressed. */
const LAZY_BUDGET_GZIP_BYTES = 110 * 1024;

interface BuiltChunk {
  readonly type: "chunk";
  readonly fileName: string;
  readonly code: string;
  readonly isEntry: boolean;
  readonly isDynamicEntry: boolean;
  readonly imports: readonly string[];
  readonly dynamicImports: readonly string[];
  readonly modules: Readonly<Record<string, { readonly renderedLength: number }>>;
  readonly viteMetadata?: { readonly importedCss: ReadonlySet<string> };
}

interface BuiltAsset {
  readonly type: "asset";
  readonly fileName: string;
  readonly source: string | Uint8Array;
}

function textOf(asset: BuiltAsset): string {
  return typeof asset.source === "string" ? asset.source : Buffer.from(asset.source).toString("utf8");
}

const inWeb = (id: string) => relative(WEB, id.split("?")[0]!).replaceAll("\\", "/");
const isEmulatorModule = (id: string) => id.includes("/node_modules/@xterm/");

describe("the built console and the terminal", () => {
  let chunks: BuiltChunk[] = [];
  let assets: BuiltAsset[] = [];
  let entry: BuiltChunk;
  let drawer: BuiltChunk;
  let html = "";

  before(async () => {
    // why: the real production build, held in memory, so the test reads what a browser would be sent
    const result = await build({ root: WEB, logLevel: "silent", build: { write: false } });
    const outputs = (Array.isArray(result) ? result : [result]).flatMap((r) =>
      "output" in r ? (r.output as unknown as (BuiltChunk | BuiltAsset)[]) : [],
    );
    chunks = outputs.filter((o): o is BuiltChunk => o.type === "chunk");
    assets = outputs.filter((o): o is BuiltAsset => o.type === "asset");
    const entries = chunks.filter((c) => c.isEntry);
    assert.equal(entries.length, 1, "the console has one entry script");
    entry = entries[0]!;
    const drawers = chunks.filter((c) => Object.keys(c.modules).some((id) => id.endsWith("/TerminalDrawer.tsx")));
    assert.equal(drawers.length, 1, "the drawer is built into one file");
    drawer = drawers[0]!;
    const page = assets.find((a) => a.fileName === "index.html");
    assert.ok(page, "the build has a page");
    html = textOf(page);
  });

  /** Every file the page loads without being asked: the entry script and whatever it imports outright. */
  function loadedAtStart(): BuiltChunk[] {
    const byName = new Map(chunks.map((c) => [c.fileName, c]));
    const seen = new Set<string>();
    const walk = (name: string) => {
      const chunk = byName.get(name);
      if (!chunk || seen.has(name)) {
        return;
      }
      seen.add(name);
      chunk.imports.forEach(walk);
    };
    walk(entry.fileName);
    return [...seen].map((name) => byName.get(name)!);
  }

  it("keeps the emulator out of every script the page loads at start", () => {
    const eager = loadedAtStart();
    for (const chunk of eager) {
      const emulator = Object.keys(chunk.modules).filter(isEmulatorModule);
      assert.deepEqual(emulator, [], `${chunk.fileName} is loaded at start and must not hold the emulator`);
    }
    assert.ok(!eager.includes(drawer), "the drawer's file is not loaded at start");
  });

  it("puts the emulator in the drawer's own file, fetched only by a dynamic import", () => {
    const holders = chunks.filter((c) => Object.keys(c.modules).some(isEmulatorModule));
    assert.deepEqual(
      holders.map((c) => c.fileName),
      [drawer.fileName],
    );
    assert.equal(drawer.isEntry, false);
    assert.equal(drawer.isDynamicEntry, true);
    assert.ok(entry.dynamicImports.includes(drawer.fileName), "the entry script asks for the drawer on demand");
    assert.ok(!entry.imports.includes(drawer.fileName));
  });

  it("loads only the small glue of the terminal at start", () => {
    const eagerTerminal = Object.keys(entry.modules)
      .map(inWeb)
      .filter((id) => id.startsWith("src/terminal/") || id === "src/lib/scrollAnchor.ts")
      .sort();
    assert.deepEqual(eagerTerminal, EAGER_TERMINAL_FILES);
    const bytes = Object.entries(entry.modules)
      .filter(([id]) => EAGER_TERMINAL_FILES.includes(inWeb(id)))
      .reduce((sum, [, mod]) => sum + mod.renderedLength, 0);
    assert.ok(
      bytes <= EAGER_TERMINAL_BUDGET_BYTES,
      `the always-loaded terminal code is ${bytes} bytes, over its budget of ${EAGER_TERMINAL_BUDGET_BYTES}`,
    );
  });

  it("names neither the drawer's script nor its stylesheet in the page", () => {
    assert.ok(html.includes(entry.fileName), "the page loads the entry script");
    assert.ok(!html.includes(drawer.fileName), "the page must not preload the drawer's script");
    const drawerCss = [...(drawer.viteMetadata?.importedCss ?? [])];
    assert.ok(drawerCss.length > 0, "the drawer has a stylesheet of its own");
    for (const file of drawerCss) {
      assert.ok(!html.includes(file), `the page must not link ${file}`);
    }
    assert.ok(!/rel="modulepreload"/.test(html) || !html.includes("TerminalDrawer"));
  });

  it("keeps the emulator's styles out of the stylesheet loaded at start", () => {
    const entryCss = [...(entry.viteMetadata?.importedCss ?? [])];
    const drawerCss = [...(drawer.viteMetadata?.importedCss ?? [])];
    assert.equal(
      entryCss.filter((file) => drawerCss.includes(file)).length,
      0,
      "the drawer's stylesheet is a file of its own",
    );
    const cssText = (file: string) => textOf(assets.find((a) => a.fileName === file)!);
    for (const file of entryCss) {
      const css = cssText(file);
      assert.ok(!css.includes(".xterm"), `${file} is loaded at start and must not style the emulator`);
      assert.ok(!css.includes(".terminal-drawer"), `${file} is loaded at start and must not style the drawer`);
      // the stage and the button that shows the drawer are part of the room, so their styles are
      assert.ok(css.includes(".room-stage") && css.includes(".terminal-trigger"));
    }
    const lazy = drawerCss.map(cssText).join("\n");
    assert.ok(lazy.includes(".xterm") && lazy.includes(".terminal-drawer"));
  });

  it("keeps the terminal's protocol client out of the entry script", () => {
    for (const needle of ["helmroom.pty.v1", "X-Helmroom-Terminal", "Open Host Shell", "Idempotency-Key"]) {
      assert.ok(!entry.code.includes(needle), `the entry script must not hold "${needle}"`);
      assert.ok(drawer.code.includes(needle), `the drawer's script holds "${needle}"`);
    }
  });

  it("keeps the drawer's file within its size budget", () => {
    const css = [...(drawer.viteMetadata?.importedCss ?? [])]
      .map((file) => assets.find((a) => a.fileName === file)!)
      .reduce((sum, asset) => sum + gzipSync(textOf(asset), { level: 9 }).length, 0);
    const js = gzipSync(drawer.code, { level: 9 }).length;
    assert.ok(
      js + css <= LAZY_BUDGET_GZIP_BYTES,
      `the drawer is ${js + css} bytes compressed, over its budget of ${LAZY_BUDGET_GZIP_BYTES}`,
    );
  });
});

describe("the source and the terminal", () => {
  const IMPORT = /^\s*(?:import|export)\s+(?!type\b)(?:[^"';]*?\sfrom\s+)?["']([^"']+)["']/gm;

  function resolveFile(from: string, spec: string): string | null {
    const base = resolve(dirname(from), spec);
    for (const candidate of [base, `${base}.ts`, `${base}.tsx`, join(base, "index.ts"), join(base, "index.tsx")]) {
      if (existsSync(candidate) && /\.(ts|tsx|css)$/.test(candidate)) {
        return candidate;
      }
    }
    return null;
  }

  /** Every source file reached from the app's first file by imports that are not `import()`. */
  function eagerSources(): Map<string, readonly string[]> {
    const seen = new Map<string, readonly string[]>();
    const walk = (file: string) => {
      if (seen.has(file) || file.endsWith(".css")) {
        return;
      }
      const specs = [...readFileSync(file, "utf8").matchAll(IMPORT)].map((m) => m[1]!);
      seen.set(file, specs);
      for (const spec of specs) {
        if (spec.startsWith(".")) {
          const next = resolveFile(file, spec);
          if (next !== null) {
            walk(next);
          }
        }
      }
    };
    walk(join(SRC, "main.tsx"));
    return seen;
  }

  it("reaches the emulator from no file loaded at start", () => {
    const eager = eagerSources();
    assert.ok(eager.has(join(SRC, "terminal", "RoomStage.tsx")), "the walk reaches the room stage");
    for (const [file, specs] of eager) {
      const emulator = specs.filter((spec) => spec.startsWith("@xterm/"));
      assert.deepEqual(emulator, [], `${inWeb(file)} is loaded at start and must not import the emulator`);
    }
  });

  it("reaches only the glue of the terminal from the files loaded at start", () => {
    const eagerTerminal = [...eagerSources().keys()]
      .map(inWeb)
      .filter((id) => id.startsWith("src/terminal/") || id === "src/lib/scrollAnchor.ts")
      .sort();
    assert.deepEqual(eagerTerminal, EAGER_TERMINAL_FILES);
  });

  it("imports the emulator in one file only", () => {
    const users: string[] = [];
    const files = [
      "RoomStage.tsx",
      "TerminalDialogs.tsx",
      "TerminalDrawer.tsx",
      "TerminalPanel.tsx",
      "TerminalTrigger.tsx",
      "TerminalView.tsx",
      "terminalActions.ts",
      "terminalApi.ts",
      "terminalController.ts",
      "terminalDrag.ts",
      "terminalIcons.tsx",
      "terminalKeys.ts",
      "terminalLayout.ts",
      "terminalProtocol.ts",
      "terminalShortcut.ts",
      "terminalStage.ts",
      "terminalStore.ts",
      "terminalTheme.ts",
      "xtermEmulator.ts",
    ];
    for (const name of files) {
      const text = readFileSync(join(SRC, "terminal", name), "utf8");
      if ([...text.matchAll(IMPORT)].some((m) => m[1]!.startsWith("@xterm/"))) {
        users.push(name);
      }
    }
    // why: tests drive the drawer with a stand-in screen, which only works while one file binds the real one
    assert.deepEqual(users, ["xtermEmulator.ts"]);
  });

  it("asks for the drawer with a dynamic import and nothing else", () => {
    const stage = readFileSync(join(SRC, "terminal", "RoomStage.tsx"), "utf8");
    assert.match(stage, /import\("\.\/TerminalDrawer"\)/);
    assert.ok(![...stage.matchAll(IMPORT)].some((m) => m[1] === "./TerminalDrawer"));
  });
});
