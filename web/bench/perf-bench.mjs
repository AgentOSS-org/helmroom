#!/usr/bin/env node
// why: measures the console under a heavy fleet in headless Chrome so a change can be compared before and after
//
// Usage:
//   node web/bench/perf-bench.mjs --helmroomd <path-to-helmroomd> [--assets web/dist]
//     [--label after] [--out result.json] [--cpu-throttle 4] [--screenshots <dir>]
//
// It starts its own simulated daemon (`helmroomd demo`) on a free loopback port with a
// throwaway home and data directory, and removes both when it finishes. It never touches
// the installed daemon, its data directory, or port 7710.
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { launchChrome } from "./cdp.mjs";
import { pageProbe } from "./page-probe.mjs";
import { seedFleet, sendChat } from "./seed.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));

function parseArgs(argv) {
  const out = {
    helmroomd: process.env.HELMROOMD_BIN ?? "",
    assets: resolve(HERE, "../dist"),
    label: "run",
    out: "",
    cpuThrottle: 1,
    screenshots: "",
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
    } else if (flag === "--cpu-throttle") {
      out.cpuThrottle = Number(value);
    } else if (flag === "--screenshots") {
      out.screenshots = resolve(value);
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

function freePort() {
  return new Promise((resolvePort, reject) => {
    const srv = createServer();
    srv.on("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const { port } = srv.address();
      srv.close(() => resolvePort(port));
    });
  });
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function startDaemon(helmroomd, assets, root) {
  const port = await freePort();
  if (port === 7710) {
    throw new Error("Refusing to use port 7710, which belongs to the installed daemon.");
  }
  const home = join(root, "home");
  const tmp = join(root, "tmp");
  mkdirSync(home, { recursive: true });
  mkdirSync(tmp, { recursive: true });
  // why: a scrubbed environment keeps the bench daemon away from the real home, data directory, and any live daemon address
  const proc = spawn(
    helmroomd,
    ["demo", "--listen", `127.0.0.1:${port}`, "--assets-dir", assets],
    {
      cwd: root,
      env: { PATH: "/usr/bin:/bin", HOME: home, TMPDIR: tmp, HELMROOM_DATA_DIR: join(root, "data") },
      stdio: ["ignore", "ignore", "pipe"],
    },
  );
  let log = "";
  proc.stderr.on("data", (chunk) => {
    log += String(chunk);
  });
  const baseUrl = `http://127.0.0.1:${port}`;
  for (let attempt = 0; attempt < 100; attempt += 1) {
    if (proc.exitCode !== null) {
      throw new Error(`helmroomd exited early with code ${proc.exitCode}: ${log}`);
    }
    try {
      const res = await fetch(`${baseUrl}/healthz`);
      if (res.ok) {
        return { proc, baseUrl };
      }
    } catch {
      // not listening yet
    }
    await sleep(100);
  }
  proc.kill("SIGKILL");
  throw new Error(`helmroomd did not become healthy: ${log}`);
}

async function stopDaemon(proc) {
  if (proc.exitCode !== null) {
    return;
  }
  proc.kill("SIGTERM");
  await Promise.race([new Promise((r) => proc.on("exit", r)), sleep(4000)]);
  if (proc.exitCode === null) {
    proc.kill("SIGKILL");
    await new Promise((r) => proc.on("exit", r));
  }
}

function percentile(values, p) {
  if (values.length === 0) {
    return null;
  }
  const sorted = [...values].sort((a, b) => a - b);
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[idx];
}

const round = (n, digits = 1) => (n === null ? null : Number(n.toFixed(digits)));

function summarize(values) {
  return {
    n: values.length,
    p50: round(percentile(values, 50)),
    p95: round(percentile(values, 95)),
    max: round(values.length > 0 ? Math.max(...values) : null),
  };
}

function frameStats(times) {
  const gaps = [];
  for (let i = 1; i < times.length; i += 1) {
    gaps.push(times[i] - times[i - 1]);
  }
  return {
    frames: times.length,
    gapP95: round(percentile(gaps, 95)),
    gapMax: round(gaps.length > 0 ? Math.max(...gaps) : null),
    over33ms: gaps.filter((g) => g > 33.4).length,
    over100ms: gaps.filter((g) => g > 100).length,
  };
}

async function waitFor(page, expression, timeoutMs, what) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await page.evaluate(expression)) {
      return;
    }
    await sleep(50);
  }
  throw new Error(`Timed out waiting for ${what}`);
}

async function perfMetrics(page) {
  const { metrics } = await page.send("Performance.getMetrics");
  const pick = (name) => metrics.find((m) => m.name === name)?.value ?? 0;
  return {
    script: pick("ScriptDuration"),
    layout: pick("LayoutDuration"),
    style: pick("RecalcStyleDuration"),
    task: pick("TaskDuration"),
    heapMb: pick("JSHeapUsedSize") / 1_048_576,
    nodes: pick("Nodes"),
  };
}

/** Main-thread CPU time by kind. CPU time, unlike elapsed time, does not grow when other programs keep the machine busy. */
function metricsDelta(a, b) {
  return {
    scriptCpuMs: round((b.script - a.script) * 1000),
    layoutCpuMs: round((b.layout - a.layout) * 1000),
    styleCpuMs: round((b.style - a.style) * 1000),
    mainThreadCpuMs: round((b.task - a.task) * 1000),
  };
}

async function windowStats(page, fn) {
  const before = await perfMetrics(page);
  const mark = await page.evaluate(
    "({ commits: __bench.commits, long: __bench.longTasks.length, t: performance.now() })",
  );
  const extra = await fn();
  const after = await perfMetrics(page);
  const end = await page.evaluate(
    `({ commits: __bench.commits, t: performance.now(), long: __bench.longTasks.slice(${mark.long}) })`,
  );
  return {
    ...extra,
    wallMs: round(end.t - mark.t),
    commits: end.commits - mark.commits,
    longTasks: end.long.length,
    longTaskTotalMs: round(end.long.reduce((sum, e) => sum + e.dur, 0)),
    longTaskMaxMs: round(end.long.reduce((max, e) => Math.max(max, e.dur), 0)),
    ...metricsDelta(before, after),
  };
}

async function screenshot(page, dir, name) {
  if (!dir) {
    return;
  }
  mkdirSync(dir, { recursive: true });
  const { data } = await page.send("Page.captureScreenshot", { format: "png" });
  writeFileSync(join(dir, `${name}.png`), Buffer.from(data, "base64"));
}

async function typeText(page, text, gapMs) {
  for (const ch of text) {
    const isSpace = ch === " ";
    const key = {
      key: ch,
      code: isSpace ? "Space" : `Key${ch.toUpperCase()}`,
      windowsVirtualKeyCode: isSpace ? 32 : ch.toUpperCase().charCodeAt(0),
    };
    await page.send("Input.dispatchKeyEvent", { type: "keyDown", text: ch, unmodifiedText: ch, ...key });
    await page.send("Input.dispatchKeyEvent", { type: "keyUp", ...key });
    await sleep(gapMs);
  }
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const root = mkdtempSync(join(tmpdir(), "helmroom-perf-bench-"));
  const consoleErrors = [];
  let daemon = null;
  let chrome = null;
  const result = { label: opts.label, cpuThrottle: opts.cpuThrottle, startedAt: new Date().toISOString() };
  try {
    daemon = await startDaemon(opts.helmroomd, opts.assets, root);
    const { baseUrl } = daemon;
    const seedStart = Date.now();
    const fleet = await seedFleet(baseUrl);
    result.fleet = {
      captains: fleet.missions.length,
      workers: fleet.workerCount,
      stoppedWorkers: fleet.stoppedCount,
      seedMs: Date.now() - seedStart,
    };
    const light = fleet.missions.slice(1, 4);

    chrome = await launchChrome();
    const { page } = chrome;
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
    await page.send("Page.enable");
    await page.send("Runtime.enable");
    await page.send("Log.enable");
    await page.send("Performance.enable", { timeDomain: "threadTicks" });
    await page.send("Fetch.enable", { patterns: [{ urlPattern: "*/v1/system/update*" }] });
    await page.send("Page.addScriptToEvaluateOnNewDocument", {
      source: `(${pageProbe.toString()})(); __bench.expectedCaptains = ${fleet.missions.length};`,
    });
    if (opts.cpuThrottle > 1) {
      await page.send("Emulation.setCPUThrottlingRate", { rate: opts.cpuThrottle });
    }

    // Boot: one cold load, then warm reloads that reuse the HTTP and code caches.
    const boots = [];
    for (let i = 0; i < 6; i += 1) {
      if (i === 0) {
        await page.send("Page.navigate", { url: `${baseUrl}/` });
      } else {
        await page.send("Page.reload");
      }
      await sleep(150);
      await waitFor(page, "window.__bench && __bench.readyAt !== null && __bench.firstMessageAt !== null", 30000, "app boot");
      await page.evaluate("__bench.waitQuiet(400, 8000)");
      boots.push(
        await page.evaluate(`(() => {
          const paints = Object.fromEntries(performance.getEntriesByType("paint").map((e) => [e.name, e.startTime]));
          const nav = performance.getEntriesByType("navigation")[0];
          const js = performance.getEntriesByType("resource").filter((r) => r.name.endsWith(".js"));
          return {
            fcp: paints["first-contentful-paint"] ?? null,
            readyAt: __bench.readyAt,
            firstMessageAt: __bench.firstMessageAt,
            domContentLoaded: nav ? nav.domContentLoadedEventEnd : null,
            longTaskTotal: __bench.longTasks.reduce((s, e) => s + e.dur, 0),
            longTasks: __bench.longTasks.length,
            commits: __bench.commits,
            jsFiles: js.length,
            jsBytes: js.reduce((s, r) => s + (r.decodedBodySize || 0), 0),
          };
        })()`),
      );
    }
    const warm = boots.slice(1);
    result.boot = {
      cold: {
        fcpMs: round(boots[0].fcp),
        readyMs: round(boots[0].readyAt),
        firstMessageMs: round(boots[0].firstMessageAt),
        longTaskTotalMs: round(boots[0].longTaskTotal),
      },
      warmMedian: {
        fcpMs: round(percentile(warm.map((b) => b.fcp), 50)),
        readyMs: round(percentile(warm.map((b) => b.readyAt), 50)),
        firstMessageMs: round(percentile(warm.map((b) => b.firstMessageAt), 50)),
        longTaskTotalMs: round(percentile(warm.map((b) => b.longTaskTotal), 50)),
        commits: percentile(warm.map((b) => b.commits), 50),
      },
      jsFilesAtBoot: boots[0].jsFiles,
      jsBytesAtBoot: boots[0].jsBytes,
    };
    await screenshot(page, opts.screenshots, `${opts.label}-1-boot`);

    // Captain switching: first visit to each room, then repeat visits served from the room cache.
    const switchTo = (m, expectRows = true) =>
      page.evaluate(
        `__bench.switchCaptain(${JSON.stringify(m.id)}, ${JSON.stringify(m.name)}, ${expectRows})`,
      );
    const settle = () => page.evaluate("__bench.waitQuiet(350, 8000)");
    const firstVisits = { heavy: await switchTo(fleet.heavy) };
    await settle();
    firstVisits.light = [];
    for (const m of light) {
      firstVisits.light.push(await switchTo(m));
      await settle();
    }
    const toHeavy = [];
    const toLight = [];
    const switchWindow = await windowStats(page, async () => {
      for (let i = 0; i < 8; i += 1) {
        toHeavy.push(await switchTo(fleet.heavy));
        await settle();
        toLight.push(await switchTo(light[i % light.length]));
        await settle();
      }
      return {};
    });
    result.captainSwitch = {
      firstVisitHeavyPaintMs: round(firstVisits.heavy.paintMs),
      firstVisitLightPaintMs: summarize(firstVisits.light.map((s) => s.paintMs)),
      repeatToHeavyPaintMs: summarize(toHeavy.map((s) => s.paintMs)),
      repeatToHeavyDomMs: summarize(toHeavy.map((s) => s.domMs)),
      repeatToLightPaintMs: summarize(toLight.map((s) => s.paintMs)),
      repeatToLightDomMs: summarize(toLight.map((s) => s.domMs)),
      heavyRowsRendered: toHeavy[0]?.rows ?? 0,
      window: switchWindow,
    };

    // Typing during an event storm, in the heavy room, while real messages also arrive from the daemon.
    await switchTo(fleet.heavy);
    await settle();
    await screenshot(page, opts.screenshots, `${opts.label}-2-heavy-room`);
    const agents = [
      { mission_id: fleet.heavy.id, worker_id: null },
      ...fleet.heavyWorkerIds.slice(0, 14).map((id) => ({ mission_id: fleet.heavy.id, worker_id: id })),
      ...fleet.missions.slice(1, 16).map((m) => ({ mission_id: m.id, worker_id: null })),
    ];
    const stormCfg = {
      agents,
      missions: fleet.missions.map((m) => m.id),
      workerIds: fleet.heavyWorkerIds,
      startedAt: Math.floor(Date.now() / 1000) - 30,
      mix: { agentState: 84, chat: 8, worker: 5 },
    };
    const typed = "the quick brown fox jumps over the lazy dog while thirty agents stream output";
    await page.evaluate(`(() => {
      const el = document.querySelector(".composer-input");
      el.focus();
      __bench.keyLatencies = [];
      __bench.frameTimes = [];
      __bench.recordFrames = true;
      __bench.typing = true;
    })()`);
    const liveTokens = [];
    let liveSeq = 0;
    const liveErrors = [];
    const liveTimer = setInterval(() => {
      liveSeq += 1;
      const toHeavyRoom = liveSeq % 4 === 0;
      const target = toHeavyRoom ? fleet.heavy : fleet.missions[1 + (liveSeq % (fleet.missions.length - 1))];
      const token = `bench-live-${liveSeq}`;
      if (toHeavyRoom) {
        liveTokens.push(token);
      }
      sendChat(baseUrl, target.id, `${token} message sent while the storm runs`).catch((e) =>
        liveErrors.push(String(e)),
      );
    }, 250);
    const storm = await windowStats(page, async () => {
      await page.evaluate(
        `__bench.startStorm(${JSON.stringify({ ...stormCfg, durationMs: 8000, eventsPerSec: 300 })})`,
      );
      await typeText(page, typed, 70);
      await waitFor(page, "__bench.stormDoneAt !== null", 300000, "storm end");
      return {};
    });
    clearInterval(liveTimer);
    await page.evaluate("__bench.typing = false; __bench.recordFrames = false; __bench.waitQuiet(600, 10000)");
    await sleep(600);
    const afterStorm = await page.evaluate(`(() => ({
      composer: document.querySelector(".composer-input").value,
      keyLatencies: __bench.keyLatencies,
      frameTimes: __bench.frameTimes,
      dispatched: __bench.stormDispatched,
      feedText: document.querySelector(".chat-thread").textContent,
      preview: document.querySelector(".chat-thread")?.parentElement?.textContent ?? "",
    }))()`);
    result.typingUnderStorm = {
      eventsDispatched: afterStorm.dispatched,
      keystrokes: typed.length,
      keystrokeLatencyMs: summarize(afterStorm.keyLatencies),
      composerIntact: afterStorm.composer === typed,
      liveMessagesSentToRoom: liveTokens.length,
      liveMessagesMissingFromFeed: liveTokens.filter((t) => !afterStorm.feedText.includes(t)),
      liveSendErrors: liveErrors.length,
      frames: frameStats(afterStorm.frameTimes),
      ...storm,
    };
    await screenshot(page, opts.screenshots, `${opts.label}-3-after-storm`);
    await page.evaluate(`(() => {
      const el = document.querySelector(".composer-input");
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value").set;
      setter.call(el, "");
      el.dispatchEvent(new Event("input", { bubbles: true }));
    })()`);

    // Burst: 1500 events within one second, five times the storm's rate, with nobody typing.
    await settle();
    const burst = await windowStats(page, async () => {
      await page.evaluate(
        `__bench.startStorm(${JSON.stringify({ ...stormCfg, durationMs: 1000, eventsPerSec: 1500 })})`,
      );
      await waitFor(page, "__bench.stormDoneAt !== null", 300000, "burst end");
      const drainMs = await page.evaluate("__bench.waitQuiet(300, 60000)");
      return { drainMs: round(drainMs - 300) };
    });
    result.burst = { events: 1500, ...burst };

    const final = await perfMetrics(page);
    result.final = { heapMb: round(final.heapMb), domNodes: final.nodes };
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
  if (result.consoleErrors.length > 0) {
    process.exitCode = 1;
  }
}

main().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
