import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  TerminalApiError,
  createTerminalApi,
  sameOriginWsUrl,
  type TerminalApiOptions,
  type TerminalSession,
} from "../src/terminal/terminalApi";
import { installFakeDom } from "./helpers/fakeDom";

/** One request the terminal client made. */
interface Call {
  readonly url: string;
  readonly init: RequestInit;
}

/** What the stand-in daemon answers with: a status and a body, or a failure to answer at all. */
type Reply = { readonly status: number; readonly body: string } | "unreachable" | "never";

const SESSION: TerminalSession = {
  id: "t_41c9",
  generation: "g_8e71",
  mission_id: "m-0b188170bb",
  target: { kind: "host", root: "shared" },
  initial_cwd: "/home/ada/.local/share/helmroom/shared/m-0b188170bb",
  shell: "zsh",
  state: "running",
  cols: 108,
  rows: 24,
  attached: false,
  created_at: "2026-12-30T10:00:00Z",
  reap_at: "2026-12-30T18:00:00Z",
  first: "0",
  next: "8192",
  exit: null,
};

const LIST = {
  enabled: true,
  terminals: [SESSION],
  limits: { mission: 4, daemon: 16 },
  roots: {
    shared: { available: true, path: "/home/ada/.local/share/helmroom/shared/m-0b188170bb" },
    repo: { available: false, path: null },
  },
};

function ok(body: unknown, status = 200): Reply {
  return { status, body: JSON.stringify(body) };
}

/**
 * Stands in for the daemon: records every request and answers each with the next reply in line, or
 * with an empty 200 once the line is empty.
 */
function fakeDaemon(replies: readonly Reply[] = [], options: Pick<TerminalApiOptions, "timeoutMs"> = {}) {
  const calls: Call[] = [];
  const line = [...replies];
  const keys: string[] = [];
  const api = createTerminalApi({
    fetch: (url, init) => {
      calls.push({ url, init });
      const reply = line.shift() ?? { status: 200, body: "{}" };
      if (reply === "unreachable") {
        return Promise.reject(new TypeError("Failed to fetch"));
      }
      if (reply === "never") {
        // why: a request the daemon never answers ends only when the client gives up on it
        return new Promise((_resolve, reject) => {
          init.signal?.addEventListener("abort", () => reject(new DOMException("Aborted", "AbortError")));
        });
      }
      return Promise.resolve({
        ok: reply.status >= 200 && reply.status < 300,
        status: reply.status,
        text: () => Promise.resolve(reply.body),
      });
    },
    uuid: () => {
      const key = `00000000-0000-4000-8000-${String(keys.length + 1).padStart(12, "0")}`;
      keys.push(key);
      return key;
    },
    location: { protocol: "http:", host: "127.0.0.1:7710" },
    ...options,
  });
  return { api, calls, keys };
}

/** A request's headers, read the way the daemon reads them: whatever the letter case. */
function headersOf(call: Call): Headers {
  return new Headers(call.init.headers);
}

function bodyOf(call: Call): unknown {
  assert.equal(typeof call.init.body, "string", "the body is JSON text");
  return JSON.parse(call.init.body as string);
}

function only(calls: readonly Call[]): Call {
  assert.equal(calls.length, 1, `${calls.length} requests`);
  return calls[0]!;
}

/** Runs something that must fail with the terminal client's own error, and hands that error back. */
async function failure(run: () => Promise<unknown>): Promise<TerminalApiError> {
  try {
    await run();
  } catch (err) {
    assert.ok(err instanceof TerminalApiError, `expected a TerminalApiError, got ${String(err)}`);
    return err;
  }
  throw new assert.AssertionError({ message: "The request did not fail." });
}

describe("the terminal client's requests", () => {
  it("lists one Captain's shells", async () => {
    const { api, calls } = fakeDaemon([ok(LIST)]);
    const list = await api.list("m-0b188170bb");
    const call = only(calls);
    assert.equal(call.url, "/v1/terminals?mission_id=m-0b188170bb");
    assert.equal(call.init.method, "GET");
    assert.equal(call.init.body, undefined);
    assert.deepEqual(list, LIST);
  });

  it("starts a host shell in a folder the daemon names, never a path of its own", async () => {
    const { api, calls, keys } = fakeDaemon([ok({ terminal: SESSION }, 201)]);
    const session = await api.create("m-0b188170bb", "shared", 108, 24);
    const call = only(calls);
    assert.equal(call.url, "/v1/terminals");
    assert.equal(call.init.method, "POST");
    assert.deepEqual(bodyOf(call), {
      mission_id: "m-0b188170bb",
      target: { kind: "host", root: "shared" },
      cols: 108,
      rows: 24,
    });
    assert.equal(headersOf(call).get("Idempotency-Key"), "00000000-0000-4000-8000-000000000001");
    assert.deepEqual(keys, ["00000000-0000-4000-8000-000000000001"]);
    assert.deepEqual(session, SESSION);
  });

  it("starts a shell in the project repo when asked", async () => {
    const { api, calls } = fakeDaemon([ok({ terminal: SESSION })]);
    await api.create("m-1", "repo", 80, 24);
    assert.deepEqual(bodyOf(only(calls)), {
      mission_id: "m-1",
      target: { kind: "host", root: "repo" },
      cols: 80,
      rows: 24,
    });
  });

  it("trades the session for a ticket, for a first view", async () => {
    const ticket = { ticket: "k3J-_x9", expires_in_ms: 10000, protocol: "helmroom.pty.v1" };
    const { api, calls } = fakeDaemon([ok(ticket)]);
    assert.deepEqual(await api.ticket("t_41c9", "g_8e71", null), ticket);
    const call = only(calls);
    assert.equal(call.url, "/v1/terminals/t_41c9/ticket");
    assert.equal(call.init.method, "POST");
    assert.deepEqual(bodyOf(call), { generation: "g_8e71", resume: null });
    // why: the daemon tells "no resume point" from "resume at 0" by the null itself
    assert.ok((call.init.body as string).includes('"resume":null'));
  });

  it("asks for a ticket that resumes at an offset, sent as decimal text", async () => {
    const { api, calls } = fakeDaemon();
    await api.ticket("t_41c9", "g_8e71", "9007199254740993");
    assert.deepEqual(bodyOf(only(calls)), { generation: "g_8e71", resume: "9007199254740993" });
  });

  it("asks the daemon to stop a shell, with nothing in the request's body", async () => {
    const { api, calls } = fakeDaemon([{ status: 204, body: "" }]);
    await api.kill("t_41c9");
    const call = only(calls);
    assert.equal(call.url, "/v1/terminals/t_41c9");
    assert.equal(call.init.method, "DELETE");
    assert.equal(call.init.body, undefined);
    // why: the daemon refuses a DELETE that says it carries a body
    assert.equal(headersOf(call).get("Content-Type"), null);
  });

  it("says a shell is still stopping when the daemon answers 202", async () => {
    const { api } = fakeDaemon([ok({ state: "closing" }, 202)]);
    assert.equal(await api.kill("t_41c9"), "closing");
  });

  it("goes by the status and not the words when the daemon answers 202", async () => {
    const { api } = fakeDaemon([{ status: 202, body: "" }]);
    assert.equal(await api.kill("t_41c9"), "closing");
  });

  it("says a shell is gone when the daemon answers 204", async () => {
    const { api } = fakeDaemon([{ status: 204, body: "" }]);
    assert.equal(await api.kill("t_41c9"), "gone");
  });

  it("restarts an exited shell at the size of the screen", async () => {
    const next = { ...SESSION, generation: "g_9f02" };
    const { api, calls, keys } = fakeDaemon([ok({ terminal: next })]);
    assert.deepEqual(await api.restart("t_41c9", 106, 21), next);
    const call = only(calls);
    assert.equal(call.url, "/v1/terminals/t_41c9/restart");
    assert.equal(call.init.method, "POST");
    assert.deepEqual(bodyOf(call), { cols: 106, rows: 21 });
    assert.equal(headersOf(call).get("Idempotency-Key"), keys[0]);
  });

  it("escapes ids, so no id can reach another route", async () => {
    const { api, calls } = fakeDaemon();
    await api.list("m 1/ä&x=1#y");
    await api.kill("../missions/m-1");
    await api.ticket("a/b?c", "g", null);
    await api.restart("t 1", 80, 24);
    assert.deepEqual(
      calls.map((c) => c.url),
      [
        "/v1/terminals?mission_id=m%201%2F%C3%A4%26x%3D1%23y",
        "/v1/terminals/..%2Fmissions%2Fm-1",
        "/v1/terminals/a%2Fb%3Fc/ticket",
        "/v1/terminals/t%201/restart",
      ],
    );
  });
});

describe("every terminal request", () => {
  /** Makes one of each request and returns them all. */
  async function everyRequest(): Promise<readonly Call[]> {
    const { api, calls } = fakeDaemon([
      ok(LIST),
      ok({ terminal: SESSION }),
      ok({ ticket: "k", expires_in_ms: 10000, protocol: "helmroom.pty.v1" }),
      { status: 204, body: "" },
      ok({ terminal: SESSION }),
    ]);
    await api.list("m-1");
    await api.create("m-1", "shared", 80, 24);
    await api.ticket("t-1", "g-1", null);
    await api.kill("t-1");
    await api.restart("t-1", 80, 24);
    assert.equal(calls.length, 5);
    return calls;
  }

  it("says which protocol it speaks and that it is for a terminal", async () => {
    for (const call of await everyRequest()) {
      const headers = headersOf(call);
      assert.equal(headers.get("X-Helmroom-Protocol"), "1", call.url);
      assert.equal(headers.get("X-Helmroom-Terminal"), "1", call.url);
      assert.equal(headers.get("Accept"), "application/json", call.url);
    }
  });

  it("carries the signed-in session and never a bearer token", async () => {
    for (const call of await everyRequest()) {
      assert.equal(call.init.credentials, "same-origin", call.url);
      assert.equal(headersOf(call).has("Authorization"), false, call.url);
      const names = Object.keys(call.init.headers as Record<string, string>).map((name) => name.toLowerCase());
      assert.ok(!names.some((name) => name.includes("auth") || name.includes("token")), names.join(", "));
    }
  });

  it("sends no bearer token even when the console has one saved for a daemon elsewhere", async () => {
    const win = installFakeDom();
    win.localStorage.setItem(
      "helmroom.daemon.config.v1",
      JSON.stringify({ kind: "remote", url: "https://helm.example", bearerToken: "hr_secret_token" }),
    );
    for (const call of await everyRequest()) {
      assert.equal(headersOf(call).has("Authorization"), false, call.url);
      assert.ok(!JSON.stringify(call.init).includes("hr_secret_token"), call.url);
      assert.ok(!call.url.includes("helm.example"), call.url);
    }
  });

  it("goes to the daemon that served the page, by a path with no host in it", async () => {
    for (const call of await everyRequest()) {
      assert.match(call.url, /^\/v1\/terminals(?:[/?]|$)/);
    }
  });

  it("names JSON as its content type exactly when it has a body", async () => {
    for (const call of await everyRequest()) {
      const hasBody = call.init.body !== undefined;
      assert.equal(headersOf(call).get("Content-Type"), hasBody ? "application/json" : null, call.url);
      assert.equal(hasBody, call.init.method === "POST", call.url);
    }
  });

  it("carries an idempotency key only when it starts a shell", async () => {
    const calls = await everyRequest();
    assert.deepEqual(
      calls.map((c) => [c.init.method, c.url, headersOf(c).has("Idempotency-Key")]),
      [
        ["GET", "/v1/terminals?mission_id=m-1", false],
        ["POST", "/v1/terminals", true],
        ["POST", "/v1/terminals/t-1/ticket", false],
        ["DELETE", "/v1/terminals/t-1", false],
        ["POST", "/v1/terminals/t-1/restart", true],
      ],
    );
  });

  it("can be given up on", async () => {
    for (const call of await everyRequest()) {
      assert.ok(call.init.signal instanceof AbortSignal, call.url);
      assert.equal(call.init.signal.aborted, false, call.url);
    }
  });
});

describe("the idempotency key", () => {
  it("is a new one for each shell started", async () => {
    const { api, calls } = fakeDaemon([ok({ terminal: SESSION }), ok({ terminal: SESSION }), ok({ terminal: SESSION })]);
    await api.create("m-1", "shared", 80, 24);
    await api.create("m-1", "shared", 80, 24);
    await api.restart("t-1", 80, 24);
    const sent = calls.map((c) => headersOf(c).get("Idempotency-Key"));
    assert.equal(new Set(sent).size, 3, sent.join(", "));
  });

  it("is a random UUID when none is supplied", async () => {
    const seen: string[] = [];
    const api = createTerminalApi({
      fetch: (_url, init) => {
        seen.push(new Headers(init.headers).get("Idempotency-Key") ?? "");
        return Promise.resolve({ ok: true, status: 200, text: () => Promise.resolve('{"terminal":{}}') });
      },
    });
    await api.create("m-1", "shared", 80, 24);
    await api.create("m-1", "shared", 80, 24);
    assert.equal(seen.length, 2);
    for (const key of seen) {
      assert.match(key, /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
    }
    assert.notEqual(seen[0], seen[1]);
  });

  it("is sent again, unchanged, when the daemon may not have heard the first request", async () => {
    const { api, calls, keys } = fakeDaemon(["unreachable", ok({ terminal: SESSION })]);
    assert.deepEqual(await api.create("m-1", "shared", 80, 24), SESSION);
    assert.equal(calls.length, 2);
    assert.equal(keys.length, 1, "one key for both tries");
    assert.equal(headersOf(calls[0]!).get("Idempotency-Key"), keys[0]);
    assert.equal(headersOf(calls[1]!).get("Idempotency-Key"), keys[0]);
    // the second try is the same request, so the daemon can answer it with the first result
    assert.equal(calls[1]!.url, calls[0]!.url);
    assert.equal(calls[1]!.init.body, calls[0]!.init.body);
  });

  it("is sent again for a restart the daemon may not have heard", async () => {
    const { api, calls, keys } = fakeDaemon(["unreachable", ok({ terminal: SESSION })]);
    await api.restart("t-1", 80, 24);
    assert.equal(calls.length, 2);
    assert.equal(keys.length, 1);
    assert.equal(headersOf(calls[1]!).get("Idempotency-Key"), headersOf(calls[0]!).get("Idempotency-Key"));
  });

  it("is tried twice at most", async () => {
    const { api, calls, keys } = fakeDaemon(["unreachable", "unreachable", ok({ terminal: SESSION })]);
    const err = await failure(() => api.create("m-1", "shared", 80, 24));
    assert.equal(err.status, 0);
    assert.equal(err.code, "E_UNREACHABLE");
    assert.equal(calls.length, 2);
    assert.equal(keys.length, 1);
  });

  it("is not sent again once the daemon has answered, whatever the answer", async () => {
    for (const status of [400, 403, 409, 422, 429, 500, 503]) {
      const { api, calls } = fakeDaemon([
        { status, body: '{"error":{"code":"E_X","message":"No.","hint":""}}' },
        ok({ terminal: SESSION }),
      ]);
      const err = await failure(() => api.create("m-1", "shared", 80, 24));
      assert.equal(err.status, status);
      assert.equal(calls.length, 1, `HTTP ${status} was retried`);
    }
  });
});

describe("a request that does not start a shell", () => {
  it("is not repeated when the daemon cannot be reached", async () => {
    const { api, calls } = fakeDaemon(["unreachable", "unreachable", "unreachable"]);
    await failure(() => api.list("m-1"));
    await failure(() => api.ticket("t-1", "g-1", null));
    await failure(() => api.kill("t-1"));
    assert.equal(calls.length, 3);
  });
});

describe("a failed terminal request", () => {
  it("carries the daemon's code, message, hint and status", async () => {
    const { api } = fakeDaemon([
      {
        status: 403,
        body: '{"error":{"code":"E_FORBIDDEN","message":"Operator session required.","hint":"Sign in locally."}}',
      },
    ]);
    const err = await failure(() => api.list("m-1"));
    assert.equal(err.code, "E_FORBIDDEN");
    assert.equal(err.message, "Operator session required.");
    assert.equal(err.hint, "Sign in locally.");
    assert.equal(err.status, 403);
    assert.equal(err.name, "TerminalApiError");
    assert.ok(err instanceof Error);
  });

  it("keeps the status for each kind of refusal the daemon gives", async () => {
    for (const status of [400, 401, 403, 404, 409, 422, 429, 503]) {
      const { api } = fakeDaemon([{ status, body: '{"error":{"code":"E_X","message":"No.","hint":"Why."}}' }]);
      const err = await failure(() => api.ticket("t-1", "g-1", null));
      assert.equal(err.status, status);
      assert.equal(err.code, "E_X");
    }
  });

  it("still says what happened when the answer is not JSON", async () => {
    const { api } = fakeDaemon([{ status: 502, body: "<html><body>Bad gateway</body></html>" }]);
    const err = await failure(() => api.list("m-1"));
    assert.equal(err.code, "E_INTERNAL");
    assert.ok(err.message.includes("502"), err.message);
    assert.ok(!err.message.includes("<html>"), "the page a proxy sent is not shown as the reason");
    assert.equal(err.hint, "");
    assert.equal(err.status, 502);
  });

  it("still says what happened when the answer is empty or is JSON of another shape", async () => {
    for (const body of ["", "null", "[]", '"no"', "{}", '{"error":null}', '{"error":"no"}', '{"error":{}}']) {
      const { api } = fakeDaemon([{ status: 500, body }]);
      const err = await failure(() => api.kill("t-1"));
      assert.equal(err.code, "E_INTERNAL", body);
      assert.ok(err.message.includes("500"), body);
      assert.equal(err.hint, "", body);
      assert.equal(err.status, 500, body);
    }
  });

  it("fills in only what the daemon left out", async () => {
    const { api } = fakeDaemon([{ status: 429, body: '{"error":{"code":"E_QUOTA"}}' }]);
    const err = await failure(() => api.create("m-1", "shared", 80, 24));
    assert.equal(err.code, "E_QUOTA");
    assert.ok(err.message.includes("429"), err.message);
    assert.equal(err.hint, "");
  });

  it("has status 0 when the daemon could not be reached at all", async () => {
    const { api } = fakeDaemon(["unreachable"]);
    const err = await failure(() => api.list("m-1"));
    assert.equal(err.status, 0);
    assert.equal(err.code, "E_UNREACHABLE");
    assert.ok(err.message.length > 0);
    assert.ok(err.hint.length > 0);
  });
});

describe("a terminal request the daemon never answers", () => {
  it("is given up on after the time allowed, as a daemon that could not be reached", async () => {
    const { api, calls } = fakeDaemon(["never"], { timeoutMs: 15 });
    const began = performance.now();
    const err = await failure(() => api.list("m-1"));
    assert.equal(err.status, 0);
    assert.equal(only(calls).init.signal?.aborted, true);
    // why: timers may fire a hair early; the point is that it waited about the time allowed, not none
    assert.ok(performance.now() - began >= 10, "gave up before the time allowed");
  });

  it("is tried once more under the same key when it was starting a shell", async () => {
    const { api, calls, keys } = fakeDaemon(["never", ok({ terminal: SESSION })], { timeoutMs: 15 });
    assert.deepEqual(await api.create("m-1", "shared", 80, 24), SESSION);
    assert.equal(calls.length, 2);
    assert.equal(keys.length, 1);
    assert.equal(calls[0]!.init.signal?.aborted, true);
  });

  it("is not cut off once it has been answered", async () => {
    const { api, calls } = fakeDaemon([ok(LIST)], { timeoutMs: 15 });
    await api.list("m-1");
    await new Promise((resolve) => setTimeout(resolve, 40));
    assert.equal(only(calls).init.signal?.aborted, false);
  });
});

describe("the address of a terminal socket", () => {
  it("is ws on a page loaded over http", () => {
    assert.equal(
      sameOriginWsUrl("/v1/terminals/t_41c9/ws", { protocol: "http:", host: "127.0.0.1:7710" }),
      "ws://127.0.0.1:7710/v1/terminals/t_41c9/ws",
    );
  });

  it("is wss on a page loaded over https", () => {
    assert.equal(
      sameOriginWsUrl("/v1/terminals/t_41c9/ws", { protocol: "https:", host: "helm.example" }),
      "wss://helm.example/v1/terminals/t_41c9/ws",
    );
  });

  it("keeps the page's port", () => {
    assert.equal(
      sameOriginWsUrl("/v1/terminals/t/ws", { protocol: "https:", host: "helm.example:8443" }),
      "wss://helm.example:8443/v1/terminals/t/ws",
    );
  });

  it("is on the page's own daemon when no other place is given", () => {
    installFakeDom();
    assert.equal(sameOriginWsUrl("/v1/terminals/t/ws"), "ws://127.0.0.1/v1/terminals/t/ws");
    assert.equal(createTerminalApi().socketUrl("t"), "ws://127.0.0.1/v1/terminals/t/ws");
  });

  it("is built for one shell by the client, with the id escaped", () => {
    const { api, calls } = fakeDaemon();
    assert.equal(api.socketUrl("t_41c9"), "ws://127.0.0.1:7710/v1/terminals/t_41c9/ws");
    assert.equal(api.socketUrl("a/b c"), "ws://127.0.0.1:7710/v1/terminals/a%2Fb%20c/ws");
    assert.equal(calls.length, 0, "an address costs no request");
  });

  it("never carries the ticket, which travels as a subprotocol", () => {
    const { api } = fakeDaemon();
    const url = api.socketUrl("t_41c9");
    assert.ok(!url.includes("?") && !url.includes("ticket"), url);
  });
});
