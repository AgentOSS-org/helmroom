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
    keySamples: [],
    renderCounts: {},
    composerRenders: { keystroke: 0, busyFlag: 0, other: 0 },
    textareaScrollHeightReads: 0,
    textareaStyleWrites: 0,
    // why: WebKit carries every MessageChannel message through its network process, which would add that process's load to each measurement; a run sets this to use timers instead
    timersOnly: false,
    // why: looking at every row after every commit costs time of its own, so a run asks for it and its latencies are not compared
    countRows: false,
    rowDraws: { captainRows: 0, crewRows: 0 },
  });

  // why: React hands a component's outermost element a new props object each time that component draws, and leaves it alone when the component is skipped
  const WATCHED = {
    ChatComposer: "form.composer-box",
    ChatRoom: "main.chat-pane",
    ChatMessageFeed: ".chat-thread > .chat-divider",
    CaptainSidebar: "aside.left-rail",
    CrewRail: "aside.right-rail",
  };
  /** The first match in the room on screen, or else in the page. Rooms left a moment ago stay in the page out of sight. */
  B.find = (selector) =>
    document.querySelector(`.room-pane[data-place="here"] ${selector}`) ?? document.querySelector(selector);
  let propsKey = null;
  const lastProps = {};
  let inputSinceCommit = false;
  let lastPlaceholder = null;
  // why: the message box may draw for a keystroke or because its room turned busy or idle (the hint text says which); any other draw is one a live report or a parent forced on it
  const noteComposerRender = () => {
    const placeholder = B.find("textarea.composer-input")?.placeholder ?? null;
    const why = placeholder !== lastPlaceholder ? "busyFlag" : inputSinceCommit ? "keystroke" : "other";
    lastPlaceholder = placeholder;
    B.composerRenders[why] += 1;
  };
  const readProps = (selector) => {
    const el = B.find(selector);
    if (!el) {
      return null;
    }
    if (propsKey === null) {
      propsKey = Object.keys(el).find((k) => k.startsWith("__reactProps$")) ?? null;
    }
    return propsKey === null ? null : (el[propsKey] ?? null);
  };
  const noteRenders = () => {
    for (const name of Object.keys(WATCHED)) {
      const props = readProps(WATCHED[name]);
      if (props !== null && props !== lastProps[name]) {
        if (lastProps[name] !== undefined) {
          B.renderCounts[name] = (B.renderCounts[name] ?? 0) + 1;
          if (name === "ChatComposer") {
            noteComposerRender();
          }
        }
        lastProps[name] = props;
      }
    }
    inputSinceCommit = false;
  };
  // why: a list draws its rows itself in one build and each row draws itself in another; either way a row that was drawn has a new props object on its element
  const WATCHED_ROWS = {
    captainRows: "aside.left-rail [data-mission-id]",
    crewRows: "aside.right-rail .crew-tree-item",
  };
  const lastRowProps = new WeakMap();
  const noteRowDraws = (count) => {
    if (!B.countRows || propsKey === null) {
      return;
    }
    for (const name of Object.keys(WATCHED_ROWS)) {
      for (const el of document.querySelectorAll(WATCHED_ROWS[name])) {
        const props = el[propsKey] ?? null;
        if (count && lastRowProps.has(el) && lastRowProps.get(el) !== props) {
          B.rowDraws[name] += 1;
        }
        lastRowProps.set(el, props);
      }
    }
  };
  /** Starts a fresh count of how often each watched component draws. */
  B.resetRenderCounts = () => {
    B.rowDraws = { captainRows: 0, crewRows: 0 };
    noteRowDraws(false);
    for (const name of Object.keys(WATCHED)) {
      B.renderCounts[name] = 0;
      const props = readProps(WATCHED[name]);
      if (props !== null) {
        lastProps[name] = props;
      }
    }
    B.composerRenders = { keystroke: 0, busyFlag: 0, other: 0 };
    lastPlaceholder = B.find("textarea.composer-input")?.placeholder ?? null;
    inputSinceCommit = false;
  };

  // why: reading a text box's content height, or writing its inline height, is how a script-sized box forces layout mid-keystroke
  const scrollHeightDesc = Object.getOwnPropertyDescriptor(Element.prototype, "scrollHeight");
  if (scrollHeightDesc?.get) {
    Object.defineProperty(Element.prototype, "scrollHeight", {
      configurable: true,
      enumerable: scrollHeightDesc.enumerable,
      get() {
        if (this.tagName === "TEXTAREA") {
          B.textareaScrollHeightReads += 1;
        }
        return scrollHeightDesc.get.call(this);
      },
    });
  }
  new MutationObserver((records) => {
    for (const rec of records) {
      if (rec.target.tagName === "TEXTAREA") {
        B.textareaStyleWrites += 1;
      }
    }
  }).observe(document, { attributes: true, attributeFilter: ["style"], subtree: true });

  // why: in WebKit every saved value crosses to another process, so saving on a hot path costs more than it looks
  B.storageWrites = {};
  const nativeSetItem = Storage.prototype.setItem;
  Storage.prototype.setItem = function setItem(key, value) {
    const row = (B.storageWrites[key] ??= { writes: 0, chars: 0 });
    row.writes += 1;
    row.chars += String(value).length;
    return nativeSetItem.call(this, key, value);
  };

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
      noteRenders();
      noteRowDraws(true);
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
      if (B.timersOnly) {
        setTimeout(() => fn(performance.now()), 0);
        return;
      }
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

  // why: a callback on every frame makes the browser draw frames it would otherwise skip, so frames are watched only while a run asks for them
  let frameWatch = 0;
  Object.defineProperty(B, "recordFrames", {
    get: () => frameWatch !== 0,
    set(on) {
      if (!on) {
        frameWatch = 0;
        return;
      }
      if (frameWatch !== 0) {
        return;
      }
      const mine = (frameWatch = performance.now() || 1);
      const frameLoop = (ts) => {
        if (frameWatch !== mine) {
          return;
        }
        B.frameTimes.push(ts);
        requestAnimationFrame(frameLoop);
      };
      requestAnimationFrame(frameLoop);
    },
  });

  let pendingKeyTs = null;
  let inputStartedAt = null;
  let pendingSample = null;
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
    (e) => {
      inputSinceCommit = true;
      if (pendingKeyTs === null) {
        return;
      }
      const ts = pendingKeyTs;
      pendingKeyTs = null;
      inputStartedAt = performance.now();
      const sample = {
        kind: String(e.inputType ?? "").startsWith("delete") ? "delete" : "insert",
        handlerMs: null,
        paintMs: null,
      };
      pendingSample = sample;
      B.keySamples.push(sample);
      afterPaint((now) => {
        sample.paintMs = now - ts;
        B.keyLatencies.push(now - ts);
      });
    },
    true,
  );
  // why: this listener runs after React has handled the keystroke and drawn the result, so the gap is the work one keystroke costs the page
  window.addEventListener("input", () => {
    if (pendingSample !== null && inputStartedAt !== null) {
      pendingSample.handlerMs = performance.now() - inputStartedAt;
    }
    pendingSample = null;
    inputStartedAt = null;
  });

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
        const heading = B.find(".chat-title");
        const title = heading?.textContent ?? "";
        const rows = heading?.closest(".chat-pane")?.querySelectorAll(".chat-thread .msg-row").length ?? 0;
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

  /** Replays `eventsPerSec` server events for `durationMs` through the app's own EventSource, one task each (or, with `timersOnly`, a few per timer). */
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
    const deliver = (ev) => {
      es.dispatchEvent(ev);
      B.stormDispatched += 1;
      if (B.stormDispatched === total) {
        B.stormDoneAt = performance.now();
      }
    };
    const ch = new MessageChannel();
    ch.port1.onmessage = () => {
      const ev = queue.shift();
      if (ev) {
        deliver(ev);
      }
    };
    const phases = cfg.phases ?? ["thinking", "tool", "streaming"];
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
        if (cfg.workerMissions) {
          // why: in a real fleet a crewmate event names its own Captain, and only some Captains are busy at once
          kind = n % 3 === 0 ? "worker.ready_for_review" : "worker.running";
          const target = cfg.workerMissions[(h >>> 8) % cfg.workerMissions.length];
          payload = {
            ...payload,
            mission_id: target.mission_id,
            worker_id: target.worker_ids[(h >>> 12) % target.worker_ids.length] ?? null,
          };
        } else {
          payload = { ...payload, worker_id: cfg.workerIds[(h >>> 12) % cfg.workerIds.length] ?? null };
        }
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
        if (B.timersOnly) {
          // every event that is due is delivered from this timer, as when one network read carries several
          deliver(make(sent));
        } else {
          queue.push(make(sent));
          ch.port2.postMessage(0);
        }
        sent += 1;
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
