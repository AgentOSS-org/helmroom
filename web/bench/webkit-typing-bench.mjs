#!/usr/bin/env node
// why: the Linux desktop app draws the console with WebKitGTK, whose costs differ from Chrome's, so typing has to be measured in that engine too
//
// Usage:
//   node web/bench/webkit-typing-bench.mjs --helmroomd <path-to-helmroomd> [--assets web/dist]
//     [--label after] [--out result.json] [--captains 32] [--workers 956]
//     [--events-per-sec 300] [--busy-captains 6] [--scenarios quiet,busyCaptains,wholeFleet]
//     [--minibrowser <path-to-MiniBrowser>] [--count-rows 1] [--still 1]
//
// Three more scenarios press no key; ask for them by name with `--scenarios`:
//   `idle`        sends nothing for 20 s: the fleet as the simulated daemon shows it, Captains busy, nobody typing.
//   `watching`    sends the busy Captains' events: what the console costs while its user only looks at a busy fleet.
//   `busyAtRest`  shows every Captain and the open crew as busy, then for 20 s sends reports that change nothing a
//                 row shows: what the busy indicators themselves cost, with next to nothing else to draw.
// The page goes on working for some seconds after it loads, so a run that starts with one of these waits 20 s first.
// `--still 1` stops every CSS animation and the shared beat the busy indicators follow, which tells the
// cost of the console's own work from the cost of the busy indicators it shows; they hold still while a
// key is pressed anyway.
//
// `--count-rows 1` also counts how many Captain rows and crew rows are drawn again in each scenario.
// Counting looks at every row after every commit, so compare latency and CPU from runs without it.
//
// Needs Linux with WebKitGTK's MiniBrowser and `xvfb-run`. It starts its own simulated daemon
// (`helmroomd demo`) on a free loopback port with a throwaway home and data directory, shows the
// console in MiniBrowser on a virtual display, and removes everything when it finishes. It never
// touches the installed daemon, its data directory, or port 7710.
//
// The page is served through a small local relay that adds the measuring script to the page,
// counts crew list reads, and receives the results, because MiniBrowser cannot be driven from outside.
// Keys are entered with the browser's own text-editing command, one every 65 ms.
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { createServer, request as httpRequest } from "node:http";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { freePort, round, sleep, startDaemon, stopDaemon, summarize } from "./harness.mjs";
import { pageProbe } from "./page-probe.mjs";
import { seedFleet, sendChat } from "./seed.mjs";
import { expectedDraft, stormConfig, typingScript } from "./typing-script.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const MINIBROWSER_PATHS = [
  "/usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/MiniBrowser",
  "/usr/lib/aarch64-linux-gnu/webkit2gtk-4.1/MiniBrowser",
  "/usr/libexec/webkit2gtk-4.1/MiniBrowser",
  "/usr/lib/webkit2gtk-4.1/MiniBrowser",
];

function parseArgs(argv) {
  const out = {
    helmroomd: process.env.HELMROOMD_BIN ?? "",
    assets: resolve(HERE, "../dist"),
    label: "run",
    out: "",
    captains: 32,
    workers: 956,
    eventsPerSec: 300,
    busyCaptains: 6,
    titleWords: 16,
    countRows: 0,
    still: 0,
    scenarios: "quiet,busyCaptains,wholeFleet",
    minibrowser: process.env.MINIBROWSER_BIN ?? MINIBROWSER_PATHS.find((p) => existsSync(p)) ?? "",
  };
  const numeric = {
    "--captains": "captains",
    "--workers": "workers",
    "--events-per-sec": "eventsPerSec",
    "--busy-captains": "busyCaptains",
    "--title-words": "titleWords",
    "--count-rows": "countRows",
    "--still": "still",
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
    } else if (flag === "--scenarios") {
      out.scenarios = value;
    } else if (flag === "--minibrowser") {
      out.minibrowser = resolve(value);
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
  if (!out.minibrowser) {
    throw new Error("WebKitGTK's MiniBrowser was not found. Pass --minibrowser <path> or set MINIBROWSER_BIN.");
  }
  return out;
}

/**
 * Runs in the page after the probe: opens the busiest Captain, then types the script in each scenario and posts what it measured.
 * It is serialized into the page, so it must not use anything from this module.
 */
function pageDriver(cfg) {
  const B = window.__bench;
  const post = (path, body) =>
    fetch(path, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    }).catch(() => {});
  const pause = (ms) => new Promise((r) => setTimeout(r, ms));
  const until = async (test, timeoutMs, what) => {
    const started = performance.now();
    while (!test()) {
      if (performance.now() - started > timeoutMs) {
        throw new Error(`Timed out waiting for ${what}`);
      }
      await pause(50);
    }
  };
  const box = () => document.querySelector("textarea.composer-input");
  const setDraft = (text) => {
    const el = box();
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value").set.call(el, text);
    el.dispatchEvent(new Event("input", { bubbles: true }));
  };
  const typeSteps = async (steps, gapMs) => {
    const samples = [];
    for (const step of steps) {
      const sample = { kind: step.backspace ? "delete" : "insert", handlerMs: null, paintMs: null };
      const t0 = performance.now();
      if (step.backspace) {
        document.execCommand("delete", false);
      } else {
        document.execCommand("insertText", false, step.newline ? "\n" : step.ch);
      }
      // why: React draws a keystroke in a microtask it queued during the edit, which runs before this one resumes
      await Promise.resolve();
      sample.handlerMs = performance.now() - t0;
      void B.afterPaint().then((now) => {
        sample.paintMs = now - t0;
      });
      samples.push(sample);
      await pause(gapMs);
    }
    return samples;
  };
  const run = async () => {
    await until(() => B.readyAt !== null && B.firstMessageAt !== null, 120000, "the app to load");
    await B.waitQuiet(400, 10000);
    await B.switchCaptain(cfg.heavy.id, cfg.heavy.name, true);
    await B.waitQuiet(400, 10000);
    if (cfg.still) {
      const style = document.createElement("style");
      style.textContent = "*, *::before, *::after { animation: none !important; }";
      document.head.appendChild(style);
      // the indicators that follow the shared beat (src/lib/liveBeat.ts) run no animation, so its mark is kept off every region of the page
      const setAttribute = Element.prototype.setAttribute;
      Element.prototype.setAttribute = function setAttributeButBeat(name, value) {
        if (name !== "data-live-beat") {
          setAttribute.call(this, name, value);
        }
      };
      for (const el of document.querySelectorAll("[data-live-beat]")) {
        el.removeAttribute("data-live-beat");
      }
    }
    if (cfg.scenarios[0]?.keys === false) {
      // why: a freshly loaded page is still busy with itself, which a scenario where nothing happens would count as its own
      await pause(20000);
    }
    const out = {
      userAgent: navigator.userAgent,
      viewport: [window.innerWidth, window.innerHeight],
      visibility: document.visibilityState,
      domNodes: document.querySelectorAll("*").length,
      runningAnimations: document.getAnimations().length,
      scenarios: {},
    };
    for (const sc of cfg.scenarios) {
      box().focus();
      B.textareaScrollHeightReads = 0;
      B.textareaStyleWrites = 0;
      B.resetRenderCounts();
      B.storageWrites = {};
      if (sc.prime) {
        // every agent reports once before the measurement starts, so the indicators are all showing when it does
        B.startStorm(sc.prime);
        await until(() => B.stormDoneAt !== null, 60000, "the first reports");
        await B.afterPaint();
        await pause(1200);
        B.resetRenderCounts();
      }
      const commitsBefore = B.commits;
      // how many animations are running, once a second, while no key is pressed
      const animationCounts = [];
      const animationWatch = sc.keys === false ? setInterval(() => animationCounts.push(document.getAnimations().length), 1000) : null;
      await post("/__bench/mark", { scenario: sc.name, at: "start" });
      const startedAt = performance.now();
      if (sc.storm) {
        B.startStorm(sc.storm);
      }
      const samples = sc.keys === false ? [] : await typeSteps(cfg.steps, cfg.gapMs);
      if (sc.storm) {
        await until(() => B.stormDoneAt !== null, 300000, "the event storm to end");
      } else if (sc.restMs) {
        await pause(sc.restMs);
      }
      await B.afterPaint();
      const wallMs = performance.now() - startedAt;
      await post("/__bench/mark", { scenario: sc.name, at: "end" });
      if (animationWatch !== null) {
        clearInterval(animationWatch);
      }
      out.scenarios[sc.name] = {
        wallMs,
        samples,
        runningAnimations: document.getAnimations().length,
        animationCounts,
        draft: box().value,
        eventsDispatched: sc.storm ? B.stormDispatched : 0,
        commits: B.commits - commitsBefore,
        reactRenders: { ...B.renderCounts },
        rowDraws: B.countRows ? { ...B.rowDraws } : null,
        composerRendersByCause: { ...B.composerRenders },
        textareaScrollHeightReads: B.textareaScrollHeightReads,
        textareaInlineStyleWrites: B.textareaStyleWrites,
        storageWrites: { ...B.storageWrites },
      };
      setDraft("");
      await B.waitQuiet(500, 10000);
      await pause(2600);
    }
    return out;
  };
  run().then(
    (out) => post("/__bench/done", out),
    (err) => post("/__bench/done", { error: String(err?.stack ?? err) }),
  );
}

function readStat(path) {
  const stat = readFileSync(path, "utf8");
  // why: the name sits in brackets and may itself hold spaces or brackets
  const close = stat.lastIndexOf(")");
  const rest = stat.slice(close + 2).split(" ");
  return {
    name: stat.slice(stat.indexOf("(") + 1, close),
    ppid: Number(rest[1]),
    // why: Linux counts CPU time in ticks of 1/100 s
    cpuMs: (Number(rest[11]) + Number(rest[12])) * 10,
  };
}

/**
 * CPU time used so far by everything started for the browser: per process, and per thread of the
 * page's own process and the network process, where the main thread is the one named like its process.
 */
function browserCpu(rootPid) {
  const procs = new Map();
  for (const entry of readdirSync("/proc")) {
    if (!/^\d+$/.test(entry)) {
      continue;
    }
    try {
      procs.set(Number(entry), readStat(`/proc/${entry}/stat`));
    } catch {
      // the process ended while it was being read
    }
  }
  const byProcess = {};
  const byThread = {};
  for (const [pid, proc] of procs) {
    let cur = pid;
    let mine = false;
    for (let depth = 0; depth < 12 && cur > 1; depth += 1) {
      if (cur === rootPid) {
        mine = true;
        break;
      }
      cur = procs.get(cur)?.ppid ?? 0;
    }
    if (!mine) {
      continue;
    }
    byProcess[proc.name] = (byProcess[proc.name] ?? 0) + proc.cpuMs;
    if (!proc.name.startsWith("WebKit")) {
      continue;
    }
    try {
      for (const tid of readdirSync(`/proc/${pid}/task`)) {
        const thread = readStat(`/proc/${pid}/task/${tid}/stat`);
        const key = `${proc.name}/${Number(tid) === pid ? "main" : thread.name}`;
        byThread[key] = (byThread[key] ?? 0) + thread.cpuMs;
      }
    } catch {
      // the process ended while it was being read
    }
  }
  return { byProcess, byThread };
}

function classifyRead(pathname, search) {
  if (pathname === "/v1/workers") {
    return new URLSearchParams(search).has("mission_id") ? "missionWorker" : "fleetWorker";
  }
  if (pathname === "/v1/missions") {
    return "missionList";
  }
  return null;
}

/** Serves the daemon's console with the measuring script added, and collects what the page reports. */
async function startRelay(daemonUrl, probeSource, onMark) {
  const target = new URL(daemonUrl);
  const port = await freePort();
  const reads = {
    fleetWorkerReads: 0,
    fleetWorkerBytes: 0,
    missionWorkerReads: 0,
    missionWorkerBytes: 0,
    missionListReads: 0,
    missionListBytes: 0,
  };
  // every request the page makes, by method and path with ids replaced, and the bytes each kind brought back
  const requests = {};
  const responseBytes = {};
  let finish = () => {};
  const done = new Promise((r) => {
    finish = r;
  });
  const readBody = (req) =>
    new Promise((r) => {
      const chunks = [];
      req.on("data", (c) => chunks.push(c));
      req.on("end", () => r(Buffer.concat(chunks).toString("utf8")));
    });
  const server = createServer(async (req, res) => {
    const url = new URL(req.url ?? "/", `http://127.0.0.1:${port}`);
    if (url.pathname === "/__bench/probe.js") {
      res.writeHead(200, { "Content-Type": "text/javascript; charset=utf-8", "Cache-Control": "no-store" });
      res.end(probeSource);
      return;
    }
    if (url.pathname === "/__bench/mark" || url.pathname === "/__bench/done") {
      const body = JSON.parse((await readBody(req)) || "{}");
      if (url.pathname === "/__bench/mark") {
        onMark(body, { ...reads }, { ...requests }, { ...responseBytes });
      } else {
        finish(body);
      }
      res.writeHead(204);
      res.end();
      return;
    }
    if (url.pathname === "/v1/system/update") {
      // why: the app asks the daemon to check a release server on connect; answer here so the run stays offline
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(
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
      );
      return;
    }
    const shape = `${req.method} ${url.pathname.replace(/\/(m|w|msg|p)-[0-9a-f]+/g, "/$1-*")}`;
    requests[shape] = (requests[shape] ?? 0) + 1;
    const headers = { ...req.headers, host: target.host };
    if (headers.origin) {
      headers.origin = target.origin;
    }
    if (headers.referer) {
      headers.referer = `${target.origin}/`;
    }
    const isPage = req.method === "GET" && (url.pathname === "/" || url.pathname === "/index.html");
    if (isPage) {
      // why: the page must arrive as plain text so the script tag can be added to it
      delete headers["accept-encoding"];
    }
    const kind = req.method === "GET" ? classifyRead(url.pathname, url.search) : null;
    const upstream = httpRequest(
      { host: target.hostname, port: target.port, method: req.method, path: req.url, headers },
      (up) => {
        if (isPage) {
          const chunks = [];
          up.on("data", (c) => chunks.push(c));
          up.on("end", () => {
            const html = Buffer.concat(chunks)
              .toString("utf8")
              .replace("<head>", '<head><script src="/__bench/probe.js"></script>');
            const pageHeaders = { ...up.headers, "cache-control": "no-store" };
            delete pageHeaders["content-length"];
            delete pageHeaders["content-security-policy"];
            res.writeHead(up.statusCode ?? 200, pageHeaders);
            res.end(html);
          });
          return;
        }
        res.writeHead(up.statusCode ?? 502, up.headers);
        up.on("data", (c) => {
          if (kind) {
            reads[`${kind}Bytes`] += c.length;
          }
          responseBytes[shape] = (responseBytes[shape] ?? 0) + c.length;
          res.write(c);
        });
        up.on("end", () => {
          if (kind) {
            reads[`${kind}Reads`] += 1;
          }
          res.end();
        });
      },
    );
    upstream.on("error", () => {
      if (!res.headersSent) {
        res.writeHead(502);
      }
      res.end();
    });
    res.on("close", () => upstream.destroy());
    req.pipe(upstream);
  });
  await new Promise((r) => server.listen(port, "127.0.0.1", r));
  return {
    url: `http://127.0.0.1:${port}/`,
    done,
    close: () =>
      new Promise((r) => {
        server.closeAllConnections();
        server.close(() => r());
      }),
  };
}

function summarizeKeys(samples, kind) {
  const mine = samples.filter((s) => s.kind === kind);
  return {
    handlerMs: summarize(mine.map((s) => s.handlerMs).filter((v) => v !== null)),
    paintMs: summarize(mine.map((s) => s.paintMs).filter((v) => v !== null)),
  };
}

function diff(after, before) {
  const out = {};
  for (const key of Object.keys(after)) {
    out[key] = round(after[key] - (before[key] ?? 0));
  }
  return out;
}

const nonZero = (row) => Object.fromEntries(Object.entries(row).filter(([, v]) => v !== 0));

const busiest = (row, top) =>
  Object.fromEntries(
    Object.entries(row)
      .filter(([, v]) => v > 0)
      .sort((a, b) => b[1] - a[1])
      .slice(0, top),
  );

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const root = mkdtempSync(join(tmpdir(), "helmroom-webkit-bench-"));
  const began = Date.now();
  const stage = (what) => console.error(`[${((Date.now() - began) / 1000).toFixed(1)}s] ${what}`);
  const result = {
    label: opts.label,
    engine: "WebKitGTK",
    eventsPerSec: opts.eventsPerSec,
    animationsStopped: opts.still > 0,
    startedAt: new Date().toISOString(),
  };
  let daemon = null;
  let relay = null;
  let browser = null;
  let liveTimer = null;
  try {
    daemon = await startDaemon(opts.helmroomd, opts.assets, root);
    const { baseUrl } = daemon;
    stage(`seeding ${opts.captains} Captains and ${opts.workers} crewmates`);
    const fleet = await seedFleet(baseUrl, {
      captains: opts.captains,
      workers: opts.workers,
      heavyMessages: 160,
      largeBytes: [60_000, 120_000],
      titleWords: opts.titleWords,
    });
    const health = await fetch(`${baseUrl}/healthz`).then((r) => r.json());
    const version = String(health.version ?? "").trim().replace(/^[vV]+/, "").toLowerCase();
    result.daemonVersion = version;
    result.fleet = { captains: fleet.missions.length, workers: fleet.workerCount };

    const steps = typingScript();
    const gapMs = 65;
    const busy = fleet.missions.slice(0, Math.max(1, opts.busyCaptains));
    const storm = (workerMissions) =>
      stormConfig(fleet, workerMissions, {
        durationMs: steps.length * (gapMs + 12) + 1500,
        eventsPerSec: opts.eventsPerSec,
      });
    // status reports only, all in one phase, so a report changes nothing a row shows
    const atRest = { mix: { agentState: 100, chat: 0, worker: 0 }, phases: ["thinking"] };
    const cfg = {
      heavy: { id: fleet.heavy.id, name: fleet.heavy.name },
      steps,
      gapMs,
      still: opts.still > 0,
      scenarios: [
        { name: "quiet", storm: null },
        { name: "busyCaptains", storm: storm(busy) },
        { name: "wholeFleet", storm: storm(fleet.missions) },
        { name: "idle", storm: null, keys: false, restMs: 20_000 },
        { name: "watching", storm: storm(busy), keys: false },
        {
          name: "busyAtRest",
          keys: false,
          // ten reports for each agent at once, so that none is left out
          prime: { ...stormConfig(fleet, [], { durationMs: 0, eventsPerSec: 0, ...atRest }), total: 10 * (fleet.missions.length + 14) },
          // why: the simulated daemon reports its own agents as idle now and then; forty reports a second put them back at once
          storm: stormConfig(fleet, [], { durationMs: 20_000, eventsPerSec: 40, ...atRest }),
        },
      ].filter((sc) => opts.scenarios.split(",").includes(sc.name)),
    };
    // why: a console that finds a daemon of another version reloads itself once; the benchmark needs a single load
    const probeSource = [
      `try { sessionStorage.setItem("helmroom.reloadedForVersion.v1", ${JSON.stringify(version)}); } catch {}`,
      `(${pageProbe.toString()})();`,
      `__bench.expectedCaptains = ${fleet.missions.length};`,
      "__bench.timersOnly = true;",
      `__bench.countRows = ${opts.countRows > 0};`,
      `(${pageDriver.toString()})(${JSON.stringify(cfg)});`,
    ].join("\n");

    const marks = {};
    const stopped = new Set(fleet.stoppedWorkerIds);
    let liveSeq = 0;
    const onMark = (mark, reads, requests, responseBytes) => {
      const cpu = browser ? browserCpu(browser.pid) : { byProcess: {}, byThread: {} };
      marks[`${mark.scenario}:${mark.at}`] = { cpu, reads, requests, responseBytes };
      stage(`${mark.scenario} ${mark.at}`);
      if (liveTimer) {
        clearInterval(liveTimer);
        liveTimer = null;
      }
      if (mark.at === "start" && !["quiet", "idle", "busyAtRest"].includes(mark.scenario)) {
        // why: real messages to crewmates make the simulated daemon change real crew rows, so re-reads carry new data
        liveTimer = setInterval(() => {
          liveSeq += 1;
          const target = busy[liveSeq % busy.length];
          const crew = (fleet.workerIdsByMission[target.id] ?? []).filter((id) => !stopped.has(id));
          const workerId = crew[liveSeq % Math.max(1, crew.length)] ?? null;
          sendChat(baseUrl, target.id, `bench-live-${mark.scenario}-${liveSeq} keep working`, workerId).catch(() => {});
        }, 400);
      }
    };
    relay = await startRelay(baseUrl, probeSource, onMark);

    stage("starting MiniBrowser on a virtual display");
    const home = join(root, "browser-home");
    mkdirSync(home, { recursive: true });
    browser = spawn(
      "xvfb-run",
      ["-a", "-s", "-screen 0 1440x900x24 -nolisten tcp", opts.minibrowser, "--full-screen", "--private", relay.url],
      {
        env: {
          PATH: "/usr/bin:/bin",
          HOME: home,
          XDG_CACHE_HOME: join(home, "cache"),
          XDG_DATA_HOME: join(home, "data"),
          XDG_CONFIG_HOME: join(home, "config"),
          XDG_RUNTIME_DIR: home,
          NO_AT_BRIDGE: "1",
          // why: the desktop app sets this on Linux, so the benchmark draws the same way
          WEBKIT_DISABLE_DMABUF_RENDERER: "1",
        },
        stdio: ["ignore", "ignore", "pipe"],
        detached: true,
      },
    );
    let browserLog = "";
    browser.stderr.on("data", (chunk) => {
      browserLog = (browserLog + String(chunk)).slice(-4000);
    });
    const exited = new Promise((r) => browser.on("exit", (code) => r({ error: `the browser exited early with code ${code}: ${browserLog}` })));
    let giveUp = null;
    const timedOut = new Promise((r) => {
      giveUp = setTimeout(() => r({ error: `no result after 10 minutes: ${browserLog}` }), 600_000);
    });
    const page = await Promise.race([relay.done, exited, timedOut]);
    clearTimeout(giveUp);
    if (page.error) {
      throw new Error(page.error);
    }
    result.userAgent = page.userAgent;
    result.viewport = page.viewport;
    result.visibility = page.visibility;
    result.domNodes = page.domNodes;
    result.runningAnimations = page.runningAnimations;
    for (const [name, sc] of Object.entries(page.scenarios)) {
      const start = marks[`${name}:start`];
      const end = marks[`${name}:end`];
      result[name] = {
        wallMs: round(sc.wallMs),
        eventsDispatched: sc.eventsDispatched,
        keystrokes: sc.samples.filter((s) => s.kind === "insert").length,
        backspaces: sc.samples.filter((s) => s.kind === "delete").length,
        // no key is pressed while watching, so there is no draft to check
        draftIntact: sc.samples.length === 0 ? null : sc.draft === expectedDraft(steps),
        runningAnimations: sc.runningAnimations,
        ...(sc.animationCounts.length > 0 ? { animationsEachSecond: sc.animationCounts } : {}),
        typing: summarizeKeys(sc.samples, "insert"),
        backspacing: summarizeKeys(sc.samples, "delete"),
        commits: sc.commits,
        reactRenders: sc.reactRenders,
        ...(sc.rowDraws ? { rowDraws: sc.rowDraws } : {}),
        composerRendersByCause: sc.composerRendersByCause,
        forcedLayout: {
          textareaScrollHeightReads: sc.textareaScrollHeightReads,
          textareaInlineStyleWrites: sc.textareaInlineStyleWrites,
        },
        // CPU time, unlike elapsed time, does not grow when other programs keep the machine busy
        cpuMsByProcess: start && end ? diff(end.cpu.byProcess, start.cpu.byProcess) : null,
        cpuMsByThread: start && end ? busiest(diff(end.cpu.byThread, start.cpu.byThread), 12) : null,
        network: start && end ? diff(end.reads, start.reads) : null,
        requests: start && end ? nonZero(diff(end.requests, start.requests)) : null,
        responseBytes: start && end ? nonZero(diff(end.responseBytes, start.responseBytes)) : null,
        storageWrites: sc.storageWrites,
      };
    }
  } finally {
    if (liveTimer) {
      clearInterval(liveTimer);
    }
    if (browser && browser.exitCode === null) {
      try {
        // why: the browser runs under xvfb-run with helper processes; the whole group must go
        process.kill(-browser.pid, "SIGTERM");
      } catch {
        // already gone
      }
      await sleep(500);
      try {
        process.kill(-browser.pid, "SIGKILL");
      } catch {
        // already gone
      }
    }
    if (relay) {
      await relay.close();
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
}

main().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
