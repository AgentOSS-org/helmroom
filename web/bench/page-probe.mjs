// why: this function is serialized and run inside the page before any app code, so it must not use anything from this module

/** Runs in the page before any app code: counts React commits and long tasks, and can replay an event storm. */
export function pageProbe() {
  if (window.__bench) {
    return;
  }
  const B = (window.__bench = {
    commits: 0,
    longTasks: [],
    sources: [],
    keyLatencies: [],
    frameTimes: [],
    recordFrames: false,
    typing: false,
    readyAt: null,
    firstMessageAt: null,
    expectedCaptains: 1,
    stormTotal: 0,
    stormDispatched: 0,
    stormDoneAt: null,
  });

  // why: React reports every commit to a DevTools hook when one exists, in production builds too
  const hook = {
    supportsFiber: true,
    isDisabled: false,
    renderers: new Map(),
    inject(renderer) {
      const id = hook.renderers.size + 1;
      hook.renderers.set(id, renderer);
      return id;
    },
    onCommitFiberRoot() {
      B.commits += 1;
    },
    onCommitFiberUnmount() {},
    onPostCommitFiberRoot() {},
    onScheduleFiberRoot() {},
    setStrictMode() {},
    checkDCE() {},
  };
  window.__REACT_DEVTOOLS_GLOBAL_HOOK__ = hook;

  try {
    new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) {
        B.longTasks.push({ start: entry.startTime, dur: entry.duration });
      }
    }).observe({ entryTypes: ["longtask"] });
  } catch {
    // long task timing is unavailable in this browser
  }

  const NativeEventSource = window.EventSource;
  window.EventSource = class extends NativeEventSource {
    constructor(...args) {
      super(...args);
      B.sources.push(this);
    }
  };

  const afterPaint = (fn) => {
    requestAnimationFrame(() => {
      const ch = new MessageChannel();
      ch.port1.onmessage = () => fn(performance.now());
      ch.port2.postMessage(0);
    });
  };
  B.afterPaint = () => new Promise((r) => afterPaint(r));

  new MutationObserver(() => {
    if (B.readyAt === null) {
      if (
        document.querySelectorAll(".captain-row-wrap").length >= B.expectedCaptains &&
        document.querySelector(".chat-title")
      ) {
        B.readyAt = performance.now();
      }
    }
    if (B.firstMessageAt === null && document.querySelector(".chat-thread .msg-row")) {
      B.firstMessageAt = performance.now();
    }
  }).observe(document, { childList: true, subtree: true });

  const frameLoop = (ts) => {
    if (B.recordFrames) {
      B.frameTimes.push(ts);
    }
    requestAnimationFrame(frameLoop);
  };
  requestAnimationFrame(frameLoop);

  let pendingKeyTs = null;
  window.addEventListener(
    "keydown",
    (e) => {
      if (B.typing) {
        pendingKeyTs = e.timeStamp;
      }
    },
    true,
  );
  window.addEventListener(
    "input",
    () => {
      if (pendingKeyTs === null) {
        return;
      }
      const ts = pendingKeyTs;
      pendingKeyTs = null;
      afterPaint((now) => B.keyLatencies.push(now - ts));
    },
    true,
  );

  /** Clicks a Captain in the sidebar and resolves once its room has painted. */
  B.switchCaptain = (missionId, expectTitle, expectRows) =>
    new Promise((resolveSwitch, reject) => {
      const btn = document.querySelector(
        `.captain-row-wrap[data-mission-id="${missionId}"] .captain-row`,
      );
      if (!btn) {
        reject(new Error(`No sidebar row for ${missionId}`));
        return;
      }
      const commitsBefore = B.commits;
      const t0 = performance.now();
      let done = false;
      const check = () => {
        if (done) {
          return;
        }
        const title = document.querySelector(".chat-title")?.textContent ?? "";
        const rows = document.querySelectorAll(".chat-thread .msg-row").length;
        if (title === expectTitle && (!expectRows || rows > 0)) {
          done = true;
          observer.disconnect();
          const domMs = performance.now() - t0;
          afterPaint((now) =>
            resolveSwitch({ domMs, paintMs: now - t0, rows, commits: B.commits - commitsBefore }),
          );
        }
      };
      const observer = new MutationObserver(check);
      observer.observe(document.body, { childList: true, subtree: true, characterData: true });
      btn.click();
      check();
      setTimeout(() => {
        if (!done) {
          done = true;
          observer.disconnect();
          reject(new Error(`Timed out switching to ${expectTitle}`));
        }
      }, 15000);
    });

  /** Replays `eventsPerSec` server events for `durationMs` through the app's own EventSource, one task each. */
  B.startStorm = (cfg) => {
    const es = B.sources[B.sources.length - 1];
    if (!es) {
      throw new Error("The app has not opened its event stream yet.");
    }
    const total = cfg.total ?? Math.round((cfg.durationMs / 1000) * cfg.eventsPerSec);
    B.stormTotal = total;
    B.stormDispatched = 0;
    B.stormDoneAt = null;
    const queue = [];
    const ch = new MessageChannel();
    ch.port1.onmessage = () => {
      const ev = queue.shift();
      if (!ev) {
        return;
      }
      es.dispatchEvent(ev);
      B.stormDispatched += 1;
      if (B.stormDispatched === total) {
        B.stormDoneAt = performance.now();
      }
    };
    const phases = ["thinking", "tool", "streaming"];
    const nowSecs = () => Math.floor(Date.now() / 1000);
    const make = (n) => {
      const h = Math.imul(n + 1, 2654435761) >>> 0;
      const pick = h % 100;
      const base = {
        seq: 1_000_000 + n,
        workspace_id: "default",
        actor_type: "system",
        actor_id: "bench",
        summary: "bench storm",
        created_at: nowSecs(),
      };
      let kind = "workspace.updated";
      let payload = { ...base, mission_id: cfg.missions[(h >>> 8) % cfg.missions.length], worker_id: null };
      if (pick < cfg.mix.agentState) {
        const agent = cfg.agents[(h >>> 8) % cfg.agents.length];
        kind = "agent.state";
        payload = {
          ...base,
          mission_id: agent.mission_id,
          worker_id: agent.worker_id,
          run_status: {
            phase: phases[(h >>> 16) % phases.length],
            detail: `Running step ${n % 7}`,
            provider: "claude",
            model: "claude-sonnet-4-6",
            session_active: true,
            updated_at: nowSecs(),
            started_at: cfg.startedAt,
            pid: 4000 + ((h >>> 8) % cfg.agents.length),
            last_activity_at: nowSecs(),
            queued_turns: 0,
            queued_human_turns: 0,
            queued_auto_turns: 0,
            waiting_on_background: false,
            last_output_preview: `Streaming output chunk ${n} of the bench storm`,
            pid_alive: true,
          },
        };
      } else if (pick < cfg.mix.agentState + cfg.mix.chat) {
        kind = n % 2 === 0 ? "chat.message" : "chat.reply";
      } else if (pick < cfg.mix.agentState + cfg.mix.chat + cfg.mix.worker) {
        kind = "worker.running";
        payload = { ...payload, worker_id: cfg.workerIds[(h >>> 12) % cfg.workerIds.length] ?? null };
      }
      return new MessageEvent(kind, { data: JSON.stringify({ ...payload, kind }) });
    };
    const t0 = performance.now();
    let sent = 0;
    const pump = () => {
      const due =
        cfg.durationMs <= 0
          ? total
          : Math.min(total, Math.ceil(((performance.now() - t0) / 1000) * cfg.eventsPerSec));
      while (sent < due) {
        queue.push(make(sent));
        sent += 1;
        ch.port2.postMessage(0);
      }
      if (sent < total) {
        setTimeout(pump, 4);
      }
    };
    pump();
  };

  /** Resolves once no long task and no React commit has happened for `quietMs`. */
  B.waitQuiet = (quietMs, timeoutMs) =>
    new Promise((resolveQuiet) => {
      const started = performance.now();
      let lastCommits = B.commits;
      let lastLong = B.longTasks.length;
      let quietSince = performance.now();
      const tick = () => {
        const now = performance.now();
        if (B.commits !== lastCommits || B.longTasks.length !== lastLong) {
          lastCommits = B.commits;
          lastLong = B.longTasks.length;
          quietSince = now;
        }
        if (now - quietSince >= quietMs || now - started >= timeoutMs) {
          resolveQuiet(now - started);
          return;
        }
        setTimeout(tick, 25);
      };
      tick();
    });
}
