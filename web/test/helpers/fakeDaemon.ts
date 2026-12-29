import type { Mission, Worker } from "../../src/api/types";
import { CONNECTED_PLAN } from "./fixtures";

/** One request the console made. */
export interface DaemonCall {
  readonly method: string;
  readonly path: string;
  readonly query: URLSearchParams;
}

/** One read of the crew list: of a single Captain, or of the whole fleet when `missionId` is null. */
export interface CrewRead {
  readonly missionId: string | null;
  readonly lite: boolean;
}

/** The console's live event stream, held open so a test can push events down it. */
export class FakeEventSource {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSED = 2;
  static instances: FakeEventSource[] = [];

  readonly url: string;
  readyState = FakeEventSource.OPEN;
  onopen: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onmessage: ((e: unknown) => void) | null = null;
  private readonly listeners = new Map<string, Set<(e: unknown) => void>>();

  constructor(url: string) {
    this.url = url;
    FakeEventSource.instances.push(this);
  }

  addEventListener(type: string, fn: (e: unknown) => void): void {
    let set = this.listeners.get(type);
    if (!set) {
      set = new Set();
      this.listeners.set(type, set);
    }
    set.add(fn);
  }

  removeEventListener(type: string, fn: (e: unknown) => void): void {
    this.listeners.get(type)?.delete(fn);
  }

  close(): void {
    this.readyState = FakeEventSource.CLOSED;
  }

  /** Whether the console listens for this kind of event. */
  listensFor(type: string): boolean {
    return (this.listeners.get(type)?.size ?? 0) > 0;
  }

  /** Delivers one event as the daemon sends it: the kind as the event name, the rest as JSON. */
  emit(type: string, payload: Readonly<Record<string, unknown>>): void {
    const ev = { type, data: JSON.stringify({ kind: type, workspace_id: "default", ...payload }) };
    for (const fn of Array.from(this.listeners.get(type) ?? [])) {
      fn(ev);
    }
  }
}

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

export interface FakeDaemon {
  readonly calls: DaemonCall[];
  /** The crew list reads among `calls`, in order. */
  readonly crewReads: () => CrewRead[];
  /** How many times `path` was read. */
  readonly readsOf: (path: string) => number;
  readonly forget: () => void;
  readonly setCrew: (missionId: string, crew: readonly Worker[]) => void;
  /** The stream the console has open now. */
  readonly stream: () => FakeEventSource;
}

/**
 * Stands in for the daemon: answers the console's reads from the given fleet, records every request,
 * and hands the console a live event stream the test controls. Call it before the app is imported.
 */
export function installFakeDaemon(
  missions: readonly Mission[],
  crews: ReadonlyMap<string, readonly Worker[]>,
): FakeDaemon {
  const calls: DaemonCall[] = [];
  const fleet = new Map(crews);

  const answer = (method: string, url: URL): Response => {
    const path = url.pathname;
    if (method !== "GET") {
      return json({});
    }
    if (path === "/healthz") {
      return json({ ok: true, version: "1.0.11", protocol: 1 });
    }
    if (path === "/v1/auth/status") {
      return json({
        bootstrapped: true,
        authenticated: true,
        actor_type: "human",
        actor_id: "u-1",
        mode: "local",
        listen: "127.0.0.1:7710",
      });
    }
    if (path === "/v1/projects") {
      return json({ projects: [] });
    }
    if (path === "/v1/missions") {
      return json({ missions, run_states: {}, open_inbox_counts: {} });
    }
    if (path === "/v1/providers") {
      return json({ mode: "live", providers: [] });
    }
    if (path === "/v1/usage") {
      return json({
        plans: [CONNECTED_PLAN],
        worker_defaults: {
          workspace_id: "default",
          default_provider: "claude",
          default_model: "claude-sonnet",
          default_reasoning: "medium",
          allow_agent_override: true,
        },
      });
    }
    if (path === "/v1/workers") {
      const missionId = url.searchParams.get("mission_id");
      return json({
        workers: missionId ? (fleet.get(missionId) ?? []) : Array.from(fleet.values()).flat(),
      });
    }
    if (path === "/v1/chat") {
      return json({ messages: [], has_more: false });
    }
    const detail = /^\/v1\/missions\/([^/]+)$/.exec(path);
    const mission = detail ? missions.find((m) => m.id === detail[1]) : undefined;
    if (mission) {
      return json({
        mission,
        workers: fleet.get(mission.id) ?? [],
        chat_messages: [],
        shared_files: [],
      });
    }
    return json({ error: { code: "E_NOT_FOUND", message: `No route for ${path}.`, hint: "" } }, 404);
  };

  const fetchStub = (input: unknown, init?: { readonly method?: string }): Promise<Response> => {
    const url = new URL(String(input), "http://127.0.0.1");
    const method = init?.method ?? "GET";
    calls.push({ method, path: url.pathname, query: url.searchParams });
    return Promise.resolve(answer(method, url));
  };
  Object.defineProperty(globalThis, "fetch", { value: fetchStub, configurable: true, writable: true });
  Object.defineProperty(globalThis, "EventSource", {
    value: FakeEventSource,
    configurable: true,
    writable: true,
  });

  return {
    calls,
    crewReads: () =>
      calls
        .filter((c) => c.method === "GET" && c.path === "/v1/workers")
        .map((c) => ({ missionId: c.query.get("mission_id"), lite: c.query.get("lite") === "1" })),
    readsOf: (path) => calls.filter((c) => c.method === "GET" && c.path === path).length,
    forget: () => {
      calls.length = 0;
    },
    setCrew: (missionId, crew) => {
      fleet.set(missionId, crew);
    },
    stream: () => {
      const open = FakeEventSource.instances.filter((es) => es.readyState !== FakeEventSource.CLOSED);
      const latest = open[open.length - 1];
      if (!latest) {
        throw new Error("The console has no event stream open.");
      }
      return latest;
    },
  };
}
