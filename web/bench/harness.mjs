// why: the pieces every console benchmark shares: a throwaway simulated daemon, timing summaries, and main-thread CPU readings
import { spawn } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { join } from "node:path";

export function freePort() {
  return new Promise((resolvePort, reject) => {
    const srv = createServer();
    srv.on("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const { port } = srv.address();
      srv.close(() => resolvePort(port));
    });
  });
}

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export async function startDaemon(helmroomd, assets, root) {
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

export async function stopDaemon(proc) {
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

export function percentile(values, p) {
  if (values.length === 0) {
    return null;
  }
  const sorted = [...values].sort((a, b) => a - b);
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[idx];
}

export const round = (n, digits = 1) => (n === null ? null : Number(n.toFixed(digits)));

export function summarize(values) {
  return {
    n: values.length,
    p50: round(percentile(values, 50)),
    p95: round(percentile(values, 95)),
    max: round(values.length > 0 ? Math.max(...values) : null),
  };
}

export function frameStats(times) {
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

export async function waitFor(page, expression, timeoutMs, what) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await page.evaluate(expression)) {
      return;
    }
    await sleep(50);
  }
  throw new Error(`Timed out waiting for ${what}`);
}

/**
 * Tells the console it has already reloaded for this daemon's version, so every run loads the page exactly once.
 *
 * why: a console that finds a daemon of another version reloads itself once, at a moment that
 * depends on timing; a benchmark needs the same single load whichever daemon build it is given.
 */
export async function pinConsoleToDaemonVersion(page, baseUrl) {
  const health = await fetch(`${baseUrl}/healthz`).then((r) => r.json());
  const version = String(health.version ?? "").trim().replace(/^[vV]+/, "").toLowerCase();
  if (version) {
    await page.send("Page.addScriptToEvaluateOnNewDocument", {
      source: `try { sessionStorage.setItem("helmroom.reloadedForVersion.v1", ${JSON.stringify(version)}); } catch {}`,
    });
  }
  return version;
}

export async function perfMetrics(page) {
  const { metrics } = await page.send("Performance.getMetrics");
  const pick = (name) => metrics.find((m) => m.name === name)?.value ?? 0;
  return {
    script: pick("ScriptDuration"),
    layout: pick("LayoutDuration"),
    style: pick("RecalcStyleDuration"),
    task: pick("TaskDuration"),
    layoutCount: pick("LayoutCount"),
    styleCount: pick("RecalcStyleCount"),
    heapMb: pick("JSHeapUsedSize") / 1_048_576,
    nodes: pick("Nodes"),
  };
}

/** Main-thread CPU time by kind. CPU time, unlike elapsed time, does not grow when other programs keep the machine busy. */
export function metricsDelta(a, b) {
  return {
    scriptCpuMs: round((b.script - a.script) * 1000),
    layoutCpuMs: round((b.layout - a.layout) * 1000),
    styleCpuMs: round((b.style - a.style) * 1000),
    mainThreadCpuMs: round((b.task - a.task) * 1000),
    layouts: b.layoutCount - a.layoutCount,
    styleRecalcs: b.styleCount - a.styleCount,
  };
}

export async function windowStats(page, fn) {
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

export async function screenshot(page, dir, name) {
  if (!dir) {
    return;
  }
  mkdirSync(dir, { recursive: true });
  const { data } = await page.send("Page.captureScreenshot", { format: "png" });
  writeFileSync(join(dir, `${name}.png`), Buffer.from(data, "base64"));
}

/**
 * Records the browser's own timeline while `fn` runs and returns the recorded events.
 * Recording costs time itself, so numbers taken while it runs are for explaining, not for comparing.
 */
export async function traceWhile(page, fn, categories = ["devtools.timeline"]) {
  const events = [];
  const recording = { on: true };
  let finished = () => {};
  const complete = new Promise((r) => {
    finished = r;
  });
  page.on("Tracing.dataCollected", (p) => {
    if (recording.on) {
      events.push(...p.value);
    }
  });
  page.on("Tracing.tracingComplete", () => {
    if (recording.on) {
      finished();
    }
  });
  await page.send("Tracing.start", {
    transferMode: "ReportEvents",
    traceConfig: { includedCategories: categories },
  });
  try {
    await fn();
  } finally {
    await page.send("Tracing.end");
    await complete;
    recording.on = false;
  }
  return events;
}

/**
 * Splits the page's main-thread CPU time by kind of work, from a recorded timeline.
 * Each span counts only the time not spent in a span nested inside it, so the kinds add up to the total.
 */
export function mainThreadByKind(events, top = 14) {
  const mainThreads = events.filter(
    (e) => e.ph === "M" && e.name === "thread_name" && e.args?.name === "CrRendererMain",
  );
  const spans = events.filter((e) => e.ph === "X" && typeof e.dur === "number");
  const cost = (e) => (typeof e.tdur === "number" ? e.tdur : e.dur);
  let best = null;
  for (const t of mainThreads) {
    const mine = spans.filter((e) => e.pid === t.pid && e.tid === t.tid);
    if (!best || mine.length > best.length) {
      best = mine;
    }
  }
  const mine = (best ?? spans).slice().sort((a, b) => a.ts - b.ts || b.dur - a.dur);
  const byKind = new Map();
  const stack = [];
  const close = (entry) => {
    const kind =
      entry.ev.name === "EventDispatch" ? `EventDispatch:${entry.ev.args?.data?.type ?? "?"}` : entry.ev.name;
    byKind.set(kind, (byKind.get(kind) ?? 0) + Math.max(0, cost(entry.ev) - entry.nested));
  };
  for (const ev of mine) {
    while (stack.length > 0 && ev.ts >= stack[stack.length - 1].ev.ts + stack[stack.length - 1].ev.dur) {
      close(stack.pop());
    }
    if (stack.length > 0) {
      stack[stack.length - 1].nested += cost(ev);
    }
    stack.push({ ev, nested: 0 });
  }
  while (stack.length > 0) {
    close(stack.pop());
  }
  const rows = [...byKind.entries()].sort((a, b) => b[1] - a[1]);
  const out = {};
  for (const [kind, us] of rows.slice(0, top)) {
    out[kind] = round(us / 1000);
  }
  out.total = round(rows.reduce((sum, [, us]) => sum + us, 0) / 1000);
  return out;
}
