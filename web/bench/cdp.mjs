// why: drives headless Chrome over the DevTools protocol with Node built-ins only, so the benchmark adds no npm dependency
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const CHROME_CANDIDATES = [
  process.env.CHROME_BIN,
  "/usr/bin/google-chrome",
  "/usr/bin/google-chrome-stable",
  "/usr/bin/chromium",
  "/usr/bin/chromium-browser",
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
];

export function findChrome() {
  for (const candidate of CHROME_CANDIDATES) {
    if (candidate && existsSync(candidate)) {
      return candidate;
    }
  }
  throw new Error("No Chrome or Chromium found. Set CHROME_BIN to a Chrome executable.");
}

export class Cdp {
  #ws;
  #nextId = 1;
  #pending = new Map();
  #listeners = new Map();

  constructor(ws) {
    this.#ws = ws;
    ws.addEventListener("message", (ev) => this.#onMessage(String(ev.data)));
    ws.addEventListener("close", () => {
      for (const { reject, method } of this.#pending.values()) {
        reject(new Error(`DevTools connection closed during ${method}`));
      }
      this.#pending.clear();
    });
  }

  static async connect(url) {
    const ws = new WebSocket(url);
    await new Promise((resolve, reject) => {
      ws.addEventListener("open", resolve, { once: true });
      ws.addEventListener("error", () => reject(new Error(`Could not connect to ${url}`)), {
        once: true,
      });
    });
    return new Cdp(ws);
  }

  #onMessage(raw) {
    const msg = JSON.parse(raw);
    if (msg.id !== undefined) {
      const waiter = this.#pending.get(msg.id);
      if (!waiter) {
        return;
      }
      this.#pending.delete(msg.id);
      if (msg.error) {
        waiter.reject(new Error(`${waiter.method}: ${msg.error.message}`));
      } else {
        waiter.resolve(msg.result);
      }
      return;
    }
    for (const fn of this.#listeners.get(msg.method) ?? []) {
      fn(msg.params, msg.sessionId);
    }
  }

  send(method, params = {}, sessionId = undefined) {
    const id = this.#nextId++;
    const msg = sessionId ? { id, method, params, sessionId } : { id, method, params };
    return new Promise((resolve, reject) => {
      this.#pending.set(id, { resolve, reject, method });
      this.#ws.send(JSON.stringify(msg));
    });
  }

  on(method, fn) {
    const list = this.#listeners.get(method) ?? [];
    list.push(fn);
    this.#listeners.set(method, list);
  }

  close() {
    this.#ws.close();
  }
}

/** Starts headless Chrome with a throwaway profile and returns a DevTools connection to one page. */
export async function launchChrome({ width = 1440, height = 900 } = {}) {
  const chromePath = findChrome();
  const userDataDir = mkdtempSync(join(tmpdir(), "helmroom-bench-chrome-"));
  const args = [
    "--headless=new",
    "--remote-debugging-port=0",
    `--user-data-dir=${userDataDir}`,
    `--window-size=${width},${height}`,
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-extensions",
    "--disable-background-networking",
    "--disable-component-update",
    "--disable-sync",
    "--disable-background-timer-throttling",
    "--disable-renderer-backgrounding",
    "--disable-backgrounding-occluded-windows",
    "--mute-audio",
    "about:blank",
  ];
  if (process.env.BENCH_CHROME_NO_SANDBOX === "1") {
    args.unshift("--no-sandbox");
  }
  const proc = spawn(chromePath, args, { stdio: ["ignore", "ignore", "pipe"] });
  const wsUrl = await new Promise((resolve, reject) => {
    let buf = "";
    const timer = setTimeout(() => {
      // why: nobody holds a handle to a browser that never answered, so it would run on by itself
      proc.kill("SIGKILL");
      reject(new Error(`Chrome did not report a DevTools address. Output: ${buf}`));
    }, 60_000);
    proc.stderr.on("data", (chunk) => {
      buf += String(chunk);
      const m = /DevTools listening on (ws:\/\/\S+)/.exec(buf);
      if (m) {
        clearTimeout(timer);
        resolve(m[1]);
      }
    });
    proc.on("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`Chrome exited early with code ${code}. Output: ${buf}`));
    });
  });
  const cdp = await Cdp.connect(wsUrl);
  const { targetId } = await cdp.send("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await cdp.send("Target.attachToTarget", { targetId, flatten: true });
  const page = {
    send: (method, params = {}) => cdp.send(method, params, sessionId),
    on: (method, fn) =>
      cdp.on(method, (params, sid) => {
        if (sid === sessionId) {
          fn(params);
        }
      }),
    /** Evaluates an expression in the page, awaiting a returned promise, and returns its JSON value. */
    async evaluate(expression) {
      const res = await cdp.send(
        "Runtime.evaluate",
        { expression, awaitPromise: true, returnByValue: true },
        sessionId,
      );
      if (res.exceptionDetails) {
        const detail = res.exceptionDetails.exception?.description ?? res.exceptionDetails.text;
        throw new Error(`Page evaluation failed: ${detail}`);
      }
      return res.result.value;
    },
  };
  const close = async () => {
    try {
      await cdp.send("Browser.close");
    } catch {
      proc.kill("SIGKILL");
    }
    cdp.close();
    await new Promise((resolve) => {
      if (proc.exitCode !== null) {
        resolve();
        return;
      }
      const timer = setTimeout(() => {
        proc.kill("SIGKILL");
        resolve();
      }, 5000);
      proc.on("exit", () => {
        clearTimeout(timer);
        resolve();
      });
    });
    rmSync(userDataDir, { recursive: true, force: true, maxRetries: 3 });
  };
  return { page, close };
}
