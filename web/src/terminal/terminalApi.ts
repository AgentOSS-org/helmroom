import type { SessionExit } from "./terminalProtocol";

export type TerminalRootKind = "shared" | "repo";

/** One shell the daemon holds for the signed-in operator. */
export interface TerminalSession {
  readonly id: string;
  /** Changes when the shell is restarted; a view of an older generation is stale. */
  readonly generation: string;
  readonly mission_id: string;
  readonly target: { readonly kind: "host"; readonly root: TerminalRootKind };
  readonly initial_cwd: string;
  /** The shell's name, such as `zsh`. Null when the daemon could not put it into text. */
  readonly shell: string | null;
  readonly state: "starting" | "running" | "closing" | "exited";
  readonly cols: number;
  readonly rows: number;
  readonly attached: boolean;
  readonly created_at: string;
  /** When the daemon stops the shell if it is left alone. Null while a view is attached to a running shell. */
  readonly reap_at: string | null;
  readonly first: string;
  readonly next: string;
  readonly exit: SessionExit | null;
}

/** A folder the daemon is willing to start a shell in. The browser never names a path itself. */
export interface TerminalRoot {
  readonly available: boolean;
  readonly path: string | null;
}

export interface TerminalList {
  readonly enabled: boolean;
  readonly terminals: readonly TerminalSession[];
  readonly limits: { readonly mission: number; readonly daemon: number };
  readonly roots: { readonly shared: TerminalRoot; readonly repo: TerminalRoot };
}

export type TerminalKillResult = "closing" | "gone";

export interface TerminalTicket {
  readonly ticket: string;
  readonly expires_in_ms: number;
  readonly protocol: string;
}

export class TerminalApiError extends Error {
  readonly code: string;
  readonly hint: string;
  /** The HTTP status, or 0 when the daemon could not be reached. */
  readonly status: number;

  constructor(code: string, message: string, hint: string, status: number) {
    super(message);
    this.name = "TerminalApiError";
    this.code = code;
    this.hint = hint;
    this.status = status;
  }
}

interface FetchResponse {
  readonly ok: boolean;
  readonly status: number;
  text(): Promise<string>;
}

type FetchLike = (url: string, init: RequestInit) => Promise<FetchResponse>;

export interface TerminalApiOptions {
  readonly fetch?: FetchLike;
  /** Makes an idempotency key: a random UUID. */
  readonly uuid?: () => string;
  /** Where the page was loaded from. Terminal sockets only ever go back there. */
  readonly location?: { readonly protocol: string; readonly host: string };
  readonly timeoutMs?: number;
}

export interface TerminalApi {
  list(missionId: string): Promise<TerminalList>;
  /** Starts a host shell in one of the daemon's approved folders. */
  create(missionId: string, root: TerminalRootKind, cols: number, rows: number): Promise<TerminalSession>;
  /** Trades the signed-in session for a ticket that opens one socket, once, within seconds. */
  ticket(id: string, generation: string, resume: string | null): Promise<TerminalTicket>;
  /**
   * Stops a shell and its jobs, or discards what one that has ended printed.
   * `closing` means the shell is still being stopped: the daemon then keeps what it printed, as an
   * ended shell, until it is asked once more. `gone` means the daemon holds nothing of it any more.
   */
  kill(id: string): Promise<TerminalKillResult>;
  /** Starts a new shell where an exited one began. It never reruns a command. */
  restart(id: string, cols: number, rows: number): Promise<TerminalSession>;
  socketUrl(id: string): string;
}

const PROTOCOL_VERSION = "1";
const REQUEST_TIMEOUT_MS = 20_000;

function randomUuid(): string {
  if (typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  const b = crypto.getRandomValues(new Uint8Array(16));
  b[6] = (b[6]! & 0x0f) | 0x40;
  b[8] = (b[8]! & 0x3f) | 0x80;
  const hex = Array.from(b, (v) => v.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

/** The address of a terminal socket on the daemon that served this page. */
export function sameOriginWsUrl(
  path: string,
  loc: { readonly protocol: string; readonly host: string } = window.location,
): string {
  return `${loc.protocol === "https:" ? "wss:" : "ws:"}//${loc.host}${path}`;
}

/**
 * The terminal's own client for the daemon.
 * why: a terminal is for the signed-in person only, so these calls carry the session cookie and never
 * a bearer token; the daemon refuses any terminal request that brings one
 */
export function createTerminalApi(options: TerminalApiOptions = {}): TerminalApi {
  const doFetch: FetchLike = options.fetch ?? ((url, init) => fetch(url, init));
  const uuid = options.uuid ?? randomUuid;
  const timeoutMs = options.timeoutMs ?? REQUEST_TIMEOUT_MS;

  /** Sends one request and gives back the daemon's status with what it said. Throws for a refusal. */
  async function call(
    method: string,
    path: string,
    body?: unknown,
    idempotencyKey?: string,
  ): Promise<{ readonly status: number; readonly body: unknown }> {
    const headers: Record<string, string> = {
      "X-Helmroom-Protocol": PROTOCOL_VERSION,
      "X-Helmroom-Terminal": "1",
      Accept: "application/json",
    };
    if (body !== undefined) {
      headers["Content-Type"] = "application/json";
    }
    if (idempotencyKey !== undefined) {
      headers["Idempotency-Key"] = idempotencyKey;
    }
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), timeoutMs);
    let res: FetchResponse;
    try {
      res = await doFetch(path, {
        method,
        headers,
        credentials: "same-origin",
        signal: controller.signal,
        ...(body !== undefined ? { body: JSON.stringify(body) } : {}),
      });
    } catch {
      throw new TerminalApiError(
        "E_UNREACHABLE",
        "Could not reach the Helmroom daemon.",
        "Check that helmroomd is running, then try again.",
        0,
      );
    } finally {
      clearTimeout(timer);
    }
    const text = await res.text();
    let parsed: unknown = null;
    if (text.length > 0) {
      try {
        parsed = JSON.parse(text);
      } catch {
        parsed = null;
      }
    }
    if (!res.ok) {
      const env = parsed as { error?: { code?: string; message?: string; hint?: string } } | null;
      throw new TerminalApiError(
        env?.error?.code ?? "E_INTERNAL",
        env?.error?.message ?? `Terminal request failed with HTTP ${res.status}.`,
        env?.error?.hint ?? "",
        res.status,
      );
    }
    return { status: res.status, body: parsed };
  }

  async function request<T>(method: string, path: string, body?: unknown, idempotencyKey?: string): Promise<T> {
    return (await call(method, path, body, idempotencyKey)).body as T;
  }

  /**
   * Sends a request that starts a shell. A request the daemon may or may not have received is sent
   * once more under the same key, and the daemon answers a repeated key with the first result, so a
   * lost reply never leaves two shells running.
   */
  async function startOnce<T>(path: string, body: unknown): Promise<T> {
    const key = uuid();
    try {
      return await request<T>("POST", path, body, key);
    } catch (err) {
      if (err instanceof TerminalApiError && err.status === 0) {
        return request<T>("POST", path, body, key);
      }
      throw err;
    }
  }

  const terminalPath = (id: string) => `/v1/terminals/${encodeURIComponent(id)}`;

  return {
    list(missionId) {
      return request<TerminalList>("GET", `/v1/terminals?mission_id=${encodeURIComponent(missionId)}`);
    },
    async create(missionId, root, cols, rows) {
      const res = await startOnce<{ readonly terminal: TerminalSession }>("/v1/terminals", {
        mission_id: missionId,
        target: { kind: "host", root },
        cols,
        rows,
      });
      return res.terminal;
    },
    ticket(id, generation, resume) {
      return request<TerminalTicket>("POST", `${terminalPath(id)}/ticket`, { generation, resume });
    },
    async kill(id) {
      // the daemon answers 202 for a shell it has begun to stop, and 204 once nothing of the shell is left
      return (await call("DELETE", terminalPath(id))).status === 202 ? "closing" : "gone";
    },
    async restart(id, cols, rows) {
      const res = await startOnce<{ readonly terminal: TerminalSession }>(`${terminalPath(id)}/restart`, {
        cols,
        rows,
      });
      return res.terminal;
    },
    socketUrl(id) {
      return sameOriginWsUrl(`${terminalPath(id)}/ws`, options.location ?? window.location);
    },
  };
}
