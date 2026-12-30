#!/usr/bin/env node
// why: measures how the message box feels on a large fleet — typing and backspacing while live events pour in — so a change can be compared before and after
//
// Usage:
//   node web/bench/typing-bench.mjs --helmroomd <path-to-helmroomd> [--assets web/dist]
//     [--label after] [--out result.json] [--cpu-throttle 4] [--captains 32] [--workers 956]
//     [--events-per-sec 300] [--busy-captains 6] [--screenshots <dir>] [--profile 1] [--count-rows 1]
//
// `--count-rows 1` also counts how many Captain rows and crew rows are drawn again in each scenario.
// Counting looks at every row after every commit, so compare latency from runs without it.
//
// `--profile 1` also records the browser's timeline in each scenario and reports where the
// main thread's time went. Recording slows the page, so compare latency from runs without it.
//
// It starts its own simulated daemon (`helmroomd demo`) on a free loopback port with a
// throwaway home and data directory, and removes both when it finishes. It never touches
// the installed daemon, its data directory, or port 7710.
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { launchChrome } from "./cdp.mjs";
import {
  mainThreadByKind,
  pinConsoleToDaemonVersion,
  round,
  screenshot,
  sleep,
  startDaemon,
  stopDaemon,
  summarize,
  traceWhile,
  waitFor,
  windowStats,
} from "./harness.mjs";
import { pageProbe } from "./page-probe.mjs";
import { seedFleet, sendChat } from "./seed.mjs";
import { expectedDraft, stormConfig, typingScript } from "./typing-script.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));

function parseArgs(argv) {
  const out = {
    helmroomd: process.env.HELMROOMD_BIN ?? "",
    assets: resolve(HERE, "../dist"),
    label: "run",
    out: "",
    cpuThrottle: 1,
    captains: 32,
    workers: 956,
    eventsPerSec: 300,
    busyCaptains: 6,
    titleWords: 16,
    screenshots: "",
    profile: 0,
    countRows: 0,
  };
  const numeric = {
    "--cpu-throttle": "cpuThrottle",
    "--captains": "captains",
    "--workers": "workers",
    "--events-per-sec": "eventsPerSec",
    "--busy-captains": "busyCaptains",
    "--title-words": "titleWords",
    "--profile": "profile",
    "--count-rows": "countRows",
  };
  for (let i = 0; i < argv.length; i += 1) {
    const flag = argv[i];
    const value = argv[i + 1];
    if (flag === "--helmroomd") {
      out.helmroomd = resolve(value);
    } else if (flag === "--assets") {
      out.assets = resolve(value);
    } else if (flag === "--label") {
      out.label = value;
    } else if (flag === "--out") {
      out.out = resolve(value);
    } else if (flag === "--screenshots") {
      out.screenshots = resolve(value);
    } else if (numeric[flag]) {
      out[numeric[flag]] = Number(value);
    } else {
      throw new Error(`Unknown option ${flag}`);
    }
    i += 1;
  }
  if (!out.helmroomd) {
    throw new Error("Pass --helmroomd <path> or set HELMROOMD_BIN to a helmroomd executable.");
  }
  return out;
}

async function pressKeys(page, steps, gapMs) {
  for (const step of steps) {
    if (step.backspace) {
      const key = { key: "Backspace", code: "Backspace", windowsVirtualKeyCode: 8, nativeVirtualKeyCode: 8 };
      await page.send("Input.dispatchKeyEvent", { type: "rawKeyDown", ...key });
      await page.send("Input.dispatchKeyEvent", { type: "keyUp", ...key });
    } else if (step.newline) {
      // Shift+Enter adds a line; a bare Enter would send the draft
      const key = { key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, nativeVirtualKeyCode: 13, modifiers: 8 };
      await page.send("Input.dispatchKeyEvent", { type: "keyDown", text: "\r", unmodifiedText: "\r", ...key });
      await page.send("Input.dispatchKeyEvent", { type: "keyUp", ...key });
    } else {
      const isSpace = step.ch === " ";
      const key = {
        key: step.ch,
        code: isSpace ? "Space" : `Key${step.ch.toUpperCase()}`,
        windowsVirtualKeyCode: isSpace ? 32 : step.ch.toUpperCase().charCodeAt(0),
      };
      await page.send("Input.dispatchKeyEvent", { type: "keyDown", text: step.ch, unmodifiedText: step.ch, ...key });
      await page.send("Input.dispatchKeyEvent", { type: "keyUp", ...key });
    }
    await sleep(gapMs);
  }
}

/**
 * Counts the browser's layout passes for each kind of keystroke from its own trace, with nothing else going on.
 *
 * why: how long a keystroke takes depends on what else the machine is doing, but how many times
 * the page is laid out for it does not, so this is the number that compares cleanly across runs.
 */
async function keystrokeLayout(page) {
  const steps = (text) => Array.from(text, (ch) => (ch === "\n" ? { newline: true } : { ch }));
  const erase = (n) => Array.from({ length: n }, () => ({ backspace: true }));
  const phase = async (keys) => {
    const events = await traceWhile(page, async () => {
      await pressKeys(page, keys, 70);
      await sleep(200);
    });
    const spans = events.filter((e) => e.ph === "X");
    const layouts = spans.filter((e) => e.name === "Layout");
    const keyWork = spans.filter(
      (e) => e.name === "EventDispatch" && (e.args?.data?.type === "keydown" || e.args?.data?.type === "keypress"),
    );
    const inKey = (ev) => keyWork.some((k) => k.tid === ev.tid && ev.ts >= k.ts && ev.ts <= k.ts + (k.dur ?? 0));
    const perKey = (list) => round(list.reduce((sum, e) => sum + (e.dur ?? 0), 0) / 1000 / keys.length);
    return {
      keys: keys.length,
      layoutsPerKey: round(layouts.length / keys.length),
      layoutsInsideKeyPerKey: round(layouts.filter(inKey).length / keys.length),
      layoutMsPerKey: perKey(layouts),
      keyWorkMsPerKey: perKey(keyWork),
    };
  };
  const out = {};
  out.appendOnOneLine = await phase(steps("the quick brown fox jumps over the lazy dog"));
  out.backspaceOnOneLine = await phase(erase(30));
  await pressKeys(page, steps("\nsecond line\nthird"), 30);
  out.appendOnThirdLine = await phase(steps("the quick brown fox jumps over the lazy dog"));
  out.backspaceOnThirdLine = await phase(erase(30));
  out.newLines = await phase(steps("\n\n\n\n\n"));
  out.eraseNewLines = await phase(erase(5));
  await setDraft(page, "");
  return out;
}

const setDraft = (page, text) =>
  page.evaluate(`(async () => {
    const el = document.querySelector("textarea.composer-input");
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value").set;
    setter.call(el, ${JSON.stringify(text)});
    el.dispatchEvent(new Event("input", { bubbles: true }));
    await __bench.afterPaint();
    await __bench.afterPaint();
    const box = el.getBoundingClientRect();
    return {
      heightPx: Math.round(box.height * 100) / 100,
      scrolls: el.scrollHeight > el.clientHeight + 1,
    };
  })()`);

/** Sizes the message box for drafts of several lengths, growing and then shrinking. */
async function composerGeometry(page) {
  const lines = (n) => Array.from({ length: n }, (_, i) => `line ${i + 1}`).join("\n");
  const out = {};
  for (const [name, text] of [
    ["empty", ""],
    ["oneLine", "one line"],
    ["threeLines", lines(3)],
    ["sixLines", lines(6)],
    ["fortyLines", lines(40)],
    ["wrappedParagraph", "word ".repeat(260).trim()],
    ["trailingNewline", "one line\n"],
    ["backToTwoLines", lines(2)],
    ["backToEmpty", ""],
  ]) {
    out[name] = await setDraft(page, text);
  }
  return out;
}

function summarizeKeys(samples, kind) {
  const mine = samples.filter((s) => s.kind === kind);
  return {
    handlerMs: summarize(mine.map((s) => s.handlerMs).filter((v) => v !== null)),
    paintMs: summarize(mine.map((s) => s.paintMs).filter((v) => v !== null)),
  };
}

/** Counts reads of the crew list by kind, with the bytes each kind brought over the wire. */
function trackNetwork(page) {
  const pending = new Map();
  const totals = {
    fleetWorkerReads: 0,
    fleetWorkerBytes: 0,
    missionWorkerReads: 0,
    missionWorkerBytes: 0,
    missionListReads: 0,
    missionListBytes: 0,
    missionDetailReads: 0,
    missionDetailBytes: 0,
  };
  const classify = (rawUrl) => {
    const url = new URL(rawUrl);
    if (url.pathname === "/v1/workers") {
      return url.searchParams.has("mission_id") ? "missionWorker" : "fleetWorker";
    }
    if (url.pathname === "/v1/missions") {
      return "missionList";
    }
    if (/^\/v1\/missions\/[^/]+$/.test(url.pathname)) {
      return "missionDetail";
    }
    return null;
  };
  page.on("Network.requestWillBeSent", (p) => {
    if (p.request.method !== "GET") {
      return;
    }
    const kind = classify(p.request.url);
    if (kind) {
      pending.set(p.requestId, kind);
    }
  });
  page.on("Network.loadingFinished", (p) => {
    const kind = pending.get(p.requestId);
    if (!kind) {
      return;
    }
    pending.delete(p.requestId);
    totals[`${kind}Reads`] += 1;
    totals[`${kind}Bytes`] += p.encodedDataLength;
  });
  return {
    snapshot: () => ({ ...totals }),
    delta: (before) =>
      Object.fromEntries(Object.keys(totals).map((k) => [k, totals[k] - before[k]])),
  };
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const root = mkdtempSync(join(tmpdir(), "helmroom-typing-bench-"));
  const consoleErrors = [];
  let daemon = null;
  let chrome = null;
  const began = Date.now();
  // why: a run takes minutes; progress on stderr shows where it is, and where it stopped if it fails
  const stage = (what) => console.error(`[${((Date.now() - began) / 1000).toFixed(1)}s] ${what}`);
  const result = {
    label: opts.label,
    cpuThrottle: opts.cpuThrottle,
    eventsPerSec: opts.eventsPerSec,
    startedAt: new Date().toISOString(),
  };
  try {
    daemon = await startDaemon(opts.helmroomd, opts.assets, root);
    const { baseUrl } = daemon;
    stage(`seeding ${opts.captains} Captains and ${opts.workers} crewmates`);
    const seedStart = Date.now();
    const fleet = await seedFleet(baseUrl, {
      captains: opts.captains,
      workers: opts.workers,
      heavyMessages: 160,
      largeBytes: [60_000, 120_000],
      titleWords: opts.titleWords,
    });
    const fleetPayload = await fetch(`${baseUrl}/v1/workers?lite=1`, {
      headers: { "X-Helmroom-Protocol": "1" },
    }).then((r) => r.text());
    const heavyPayload = await fetch(
      `${baseUrl}/v1/workers?mission_id=${encodeURIComponent(fleet.heavy.id)}&lite=1`,
      { headers: { "X-Helmroom-Protocol": "1" } },
    ).then((r) => r.text());
    const lightPayload = await fetch(
      `${baseUrl}/v1/workers?mission_id=${encodeURIComponent(fleet.missions[1].id)}&lite=1`,
      { headers: { "X-Helmroom-Protocol": "1" } },
    ).then((r) => r.text());
    result.fleet = {
      captains: fleet.missions.length,
      workers: fleet.workerCount,
      stoppedWorkers: fleet.stoppedCount,
      seedMs: Date.now() - seedStart,
      fleetWorkerListBytes: fleetPayload.length,
      openCaptainWorkerListBytes: heavyPayload.length,
      otherCaptainWorkerListBytes: lightPayload.length,
    };

    stage("starting the browser");
    chrome = await launchChrome();
    const { page } = chrome;
    page.on("Inspector.targetCrashed", () => {
      stage("the page crashed");
      consoleErrors.push("the page crashed");
    });
    let pageLoads = 0;
    page.on("Page.frameNavigated", (p) => {
      if (!p.frame.parentId) {
        pageLoads += 1;
        if (pageLoads > 1) {
          consoleErrors.push(`the page loaded ${pageLoads} times`);
        }
      }
    });
    page.on("Runtime.exceptionThrown", (p) =>
      consoleErrors.push(`exception: ${p.exceptionDetails?.exception?.description ?? p.exceptionDetails?.text}`),
    );
    page.on("Runtime.consoleAPICalled", (p) => {
      if (p.type === "error" || p.type === "assert") {
        consoleErrors.push(`console.${p.type}: ${p.args.map((a) => a.value ?? a.description ?? "").join(" ")}`);
      }
    });
    page.on("Log.entryAdded", (p) => {
      if (p.entry.level === "error") {
        consoleErrors.push(`log: ${p.entry.text} ${p.entry.url ?? ""}`);
      }
    });
    // why: the app asks the daemon to check a release server on connect; answer locally so the run stays offline
    page.on("Fetch.requestPaused", (p) => {
      void page.send("Fetch.fulfillRequest", {
        requestId: p.requestId,
        responseCode: 200,
        responseHeaders: [{ name: "Content-Type", value: "application/json" }],
        body: Buffer.from(
          JSON.stringify({
            current_version: "0.0.0-bench",
            latest_version: "0.0.0-bench",
            update_available: false,
            target_triple: "bench",
            install_dir: "",
            can_self_update: false,
            base_url: "",
            signed_by: "",
            published_ts: null,
          }),
        ).toString("base64"),
      });
    });
    const network = trackNetwork(page);
    await page.send("Page.enable");
    await page.send("Runtime.enable");
    await page.send("Log.enable");
    await page.send("Network.enable");
    await page.send("Performance.enable", { timeDomain: "threadTicks" });
    await page.send("Fetch.enable", { patterns: [{ urlPattern: "*/v1/system/update*" }] });
    await page.send("Page.addScriptToEvaluateOnNewDocument", {
      source: `(${pageProbe.toString()})(); __bench.expectedCaptains = ${fleet.missions.length}; __bench.countRows = ${opts.countRows > 0};`,
    });
    result.daemonVersion = await pinConsoleToDaemonVersion(page, baseUrl);
    if (opts.cpuThrottle > 1) {
      await page.send("Emulation.setCPUThrottlingRate", { rate: opts.cpuThrottle });
    }

    stage("loading the app");
    await page.send("Page.navigate", { url: `${baseUrl}/` });
    await sleep(150);
    await waitFor(page, "window.__bench && __bench.readyAt !== null && __bench.firstMessageAt !== null", 60000, "app boot");
    const settle = () => page.evaluate("__bench.waitQuiet(400, 10000)");
    await settle();
    stage("opening the busiest Captain");
    await page.evaluate(
      `__bench.switchCaptain(${JSON.stringify(fleet.heavy.id)}, ${JSON.stringify(fleet.heavy.name)}, true)`,
    );
    await settle();
    await page.evaluate(`document.querySelector("textarea.composer-input").focus()`);

    stage("sizing the message box");
    result.composerGeometry = await composerGeometry(page);
    await settle();
    stage("counting layout passes per keystroke");
    result.keystrokeLayout = await keystrokeLayout(page);
    await settle();

    // The Captains whose crews are busy: the open one and a few others, as in a real fleet.
    const busy = fleet.missions.slice(0, Math.max(1, opts.busyCaptains));
    const steps = typingScript();
    const gapMs = 65;
    const runScenario = async (name, workerMissions) => {
      const quiet = workerMissions.length === 0;
      stage(quiet ? "typing with no live events" : `typing while ${workerMissions.length} Captains' crews change state`);
      const stormCfg = stormConfig(fleet, workerMissions, {
        durationMs: steps.length * (gapMs + 12) + 1500,
        eventsPerSec: opts.eventsPerSec,
      });
      await page.evaluate(`(() => {
        document.querySelector("textarea.composer-input").focus();
        __bench.keyLatencies = [];
        __bench.keySamples = [];
        __bench.textareaScrollHeightReads = 0;
        __bench.textareaStyleWrites = 0;
        __bench.resetRenderCounts();
        __bench.storageWrites = {};
        __bench.typing = true;
      })()`);
      // why: real messages to crewmates make the simulated daemon change real crew rows, so re-reads carry new data and not only the same answer again
      const liveErrors = [];
      const stopped = new Set(fleet.stoppedWorkerIds);
      let liveSeq = 0;
      const liveTimer = setInterval(() => {
        if (quiet) {
          return;
        }
        liveSeq += 1;
        const target = busy[liveSeq % busy.length];
        const crew = (fleet.workerIdsByMission[target.id] ?? []).filter((id) => !stopped.has(id));
        const workerId = crew[liveSeq % Math.max(1, crew.length)] ?? null;
        sendChat(baseUrl, target.id, `bench-live-${name}-${liveSeq} keep working`, workerId).catch((e) =>
          liveErrors.push(String(e)),
        );
      }, 400);
      const netBefore = network.snapshot();
      const measured = () =>
        windowStats(page, async () => {
          if (quiet) {
            await pressKeys(page, steps, gapMs);
            return {};
          }
          await page.evaluate(`__bench.startStorm(${JSON.stringify(stormCfg)})`);
          await pressKeys(page, steps, gapMs);
          await waitFor(page, "__bench.stormDoneAt !== null", 300000, "storm end");
          return {};
        });
      let stats = null;
      let byKind = null;
      if (opts.profile) {
        byKind = mainThreadByKind(
          await traceWhile(page, async () => {
            stats = await measured();
          }),
        );
      } else {
        stats = await measured();
      }
      clearInterval(liveTimer);
      await page.evaluate("__bench.typing = false; __bench.waitQuiet(500, 10000)");
      await sleep(2600);
      const after = await page.evaluate(`(() => ({
        draft: document.querySelector("textarea.composer-input").value,
        samples: __bench.keySamples,
        dispatched: __bench.stormDispatched,
        renderCounts: { ...__bench.renderCounts },
        rowDraws: __bench.countRows ? { ...__bench.rowDraws } : null,
        composerRenders: { ...__bench.composerRenders },
        textareaScrollHeightReads: __bench.textareaScrollHeightReads,
        textareaStyleWrites: __bench.textareaStyleWrites,
        storageWrites: { ...__bench.storageWrites },
      }))()`);
      const scenario = {
        eventsDispatched: quiet ? 0 : after.dispatched,
        liveCrewMessagesSent: liveSeq,
        liveSendErrors: liveErrors.length,
        keystrokes: after.samples.filter((s) => s.kind === "insert").length,
        backspaces: after.samples.filter((s) => s.kind === "delete").length,
        draftIntact: after.draft === expectedDraft(steps),
        typing: summarizeKeys(after.samples, "insert"),
        backspacing: summarizeKeys(after.samples, "delete"),
        forcedLayout: {
          textareaScrollHeightReads: after.textareaScrollHeightReads,
          textareaInlineStyleWrites: after.textareaStyleWrites,
        },
        reactRenders: after.renderCounts,
        ...(after.rowDraws ? { rowDraws: after.rowDraws } : {}),
        composerRendersByCause: after.composerRenders,
        storageWrites: after.storageWrites,
        network: network.delta(netBefore),
        ...stats,
        ...(byKind ? { mainThreadMsByKind: byKind } : {}),
      };
      await screenshot(page, opts.screenshots, `${opts.label}-${name}`);
      await setDraft(page, "");
      await settle();
      return scenario;
    };

    // The cost of the keystrokes alone, then the same keystrokes while the fleet reports in.
    result.quiet = await runScenario("quiet", []);
    result.busyCaptains = await runScenario("busy-captains", busy);
    result.wholeFleet = await runScenario("whole-fleet", fleet.missions);
    result.consoleErrors = consoleErrors;
  } finally {
    if (chrome) {
      await chrome.close().catch(() => {});
    }
    if (daemon) {
      await stopDaemon(daemon.proc);
    }
    rmSync(root, { recursive: true, force: true, maxRetries: 3 });
  }
  const json = JSON.stringify(result, null, 2);
  if (opts.out) {
    mkdirSync(dirname(opts.out), { recursive: true });
    writeFileSync(opts.out, `${json}\n`);
  }
  console.log(json);
  if (!result.consoleErrors || result.consoleErrors.length > 0) {
    process.exitCode = 1;
  }
}

main().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
