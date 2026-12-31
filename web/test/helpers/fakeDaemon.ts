import type {
  AgentRunStatus,
  ChatMessage,
  Mission,
  MissionProgress,
  RoleRoutingConfig,
  Worker,
} from "../../src/api/types";
import { CONNECTED_PLAN, makeMessage } from "./fixtures";

/** One request the console made. */
export interface DaemonCall {
  readonly method: string;
  readonly path: string;
  readonly query: URLSearchParams;
  readonly body?: unknown;
}

/** One read of the crew list: of a single Captain, or of the whole fleet when `missionId` is null. */
export interface CrewRead {
  readonly missionId: string | null;
  readonly lite: boolean;
}

/** One read of every crewmate in the fleet, with what it asked the daemon to leave out. */
export interface FleetCrewRead {
  readonly lite: boolean;
  /** The number of finished crewmates asked for, or null when the read asked for all of them. */
  readonly terminalLimit: number | null;
  readonly activeOnly: boolean;
}

/** One read of a room's messages. */
export interface ChatRead {
  readonly missionId: string;
  readonly workerId: string | null;
  /** How many of the newest messages were asked for. */
  readonly limit: number;
  /** The message whose older neighbours were asked for, or null for a read of the newest ones. */
  readonly beforeId: string | null;
  /** The message after which newer ones were asked for, or null for a read of the newest ones. */
  readonly afterId: string | null;
}

/** One message the console sent. */
export interface ChatSend {
  readonly mission_id: string;
  readonly target_worker_id?: string | null;
  readonly body: string;
  readonly attachments?: readonly string[];
}

/** What the console last told a stream about the Captain on screen. */
export interface StreamFocus {
  readonly stream_id: string;
  readonly mission_id: string | null;
}

/** What one Captain's shared workspace holds. */
export interface FakeWorkspace {
  /** Each file's text by its path. */
  readonly files: Readonly<Record<string, string>>;
  /** Folders with nothing in them; a folder that holds a file needs no entry here. */
  readonly emptyFolders?: readonly string[];
  /** True makes the first listing hold only the top folder, as the daemon's does for a very large workspace. */
  readonly lazy?: boolean;
  /** True answers a read of a folder with "not found", as a daemon up to 1.2.0 does. */
  readonly folderReadsSayNotFound?: boolean;
  /** Paths whose read fails inside the daemon. */
  readonly brokenReads?: readonly string[];
}

/** Every folder of a workspace: the empty ones, and each folder above a file or above another folder. */
function foldersOf(ws: FakeWorkspace): string[] {
  const folders = new Set<string>();
  const addWithParents = (dir: string) => {
    const parts = dir.split("/");
    for (let i = 1; i <= parts.length; i += 1) {
      folders.add(parts.slice(0, i).join("/"));
    }
  };
  for (const dir of ws.emptyFolders ?? []) {
    addWithParents(dir);
  }
  for (const path of Object.keys(ws.files)) {
    if (path.includes("/")) {
      addWithParents(path.slice(0, path.lastIndexOf("/")));
    }
  }
  return Array.from(folders).sort();
}

function fileMeta(path: string, text: string) {
  return { path, size_bytes: text.length, updated_by: "agent", updated_at: 1_800_000_000, read_by: [] };
}

/** True when `path` lies directly in `dir`, where "" is the top of the workspace. */
function liesIn(dir: string, path: string): boolean {
  const parent = path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "";
  return parent === dir;
}

function withoutPrompt(w: Worker): Worker {
  return w.prompt.length > 0 ? { ...w, prompt: "" } : w;
}

function isFinished(w: Worker): boolean {
  return w.state === "merged" || w.state === "aborted" || w.state === "failed";
}

/** Drops finished crewmates beyond the `limit` most recently updated ones, as the daemon does from 1.1.0. */
function keepRecentFinished(workers: readonly Worker[], limit: number): readonly Worker[] {
  const finished = workers.filter(isFinished);
  if (finished.length <= limit) {
    return workers;
  }
  const kept = new Set(
    [...finished]
      .sort((a, b) => b.updated_at - a.updated_at || a.id.localeCompare(b.id))
      .slice(0, limit)
      .map((w) => w.id),
  );
  return workers.filter((w) => !isFinished(w) || kept.has(w.id));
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
  /** The reads of every crewmate in the fleet among `calls`, in order. */
  readonly fleetCrewReads: () => FleetCrewRead[];
  readonly forget: () => void;
  readonly setCrew: (missionId: string, crew: readonly Worker[]) => void;
  /** Replaces one Captain's row, as a later read of it would bring. */
  readonly setMission: (mission: Mission) => void;
  /** Sets the run states the daemon reports: Captains by Captain id, crewmates by crewmate id. */
  readonly setRunStates: (states: {
    readonly captains?: Readonly<Record<string, AgentRunStatus>>;
    readonly workers?: Readonly<Record<string, AgentRunStatus>>;
  }) => void;
  /** False makes the daemon ignore `terminal_limit` and `active_only`, as one older than 1.1.0 does. */
  readonly setHonorsCrewLimit: (honors: boolean) => void;
  /** False makes the daemon answer as 1.3.0 does: no `after_id`, no single crewmate, no stream focus. */
  readonly setKnowsLiveReads: (knows: boolean) => void;
  /** Holds back the answer to every later request for `path` until the returned function is called; to those of one method when it is given. */
  readonly hold: (path: string, method?: string) => () => void;
  /** Makes sending fail with this error until it is called with null. */
  readonly failSends: (error: string | null) => void;
  /** The messages the console sent, in order. */
  readonly sends: () => ChatSend[];
  /** What the console told the daemon about the Captain on screen, in order. */
  readonly focuses: () => StreamFocus[];
  /** Sets the messages of one Captain's own room, or of one crewmate's when `workerId` is given; oldest first. */
  readonly setChat: (
    missionId: string,
    messages: readonly ChatMessage[],
    workerId?: string | null,
  ) => void;
  /** The chat reads the console made, in order. */
  readonly chatReads: () => ChatRead[];
  /** Sets how many questions of each Captain wait for an answer. */
  readonly setInboxCounts: (counts: Readonly<Record<string, number>>) => void;
  /** Sets what the progress and role-routing reads of one Captain answer. Until then they answer 404, as an older daemon does. */
  readonly setHillclimb: (
    missionId: string,
    progress: MissionProgress | null,
    roleRouting: RoleRoutingConfig | null,
  ) => void;
  /** Sets the global specialist roles. Until then their routes answer 404, as an older daemon does. */
  readonly setDefaultRoles: (config: RoleRoutingConfig) => void;
  /** Sets what one Captain's shared workspace holds. Until this is called for a Captain, its workspace routes answer 404. */
  readonly setWorkspace: (missionId: string, workspace: FakeWorkspace) => void;
  /** The shared files the console asked to read, as `<Captain id>:<path>`, in order. */
  readonly fileReads: () => string[];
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
  const rows = new Map(missions.map((m) => [m.id, m]));
  let captainRunStates: Readonly<Record<string, AgentRunStatus>> = {};
  let workerRunStates: Readonly<Record<string, AgentRunStatus>> = {};
  let honorsCrewLimit = true;
  let knowsLiveReads = true;
  let sendError: string | null = null;
  let sentCount = 0;
  const gates = new Map<string, Promise<void>>();
  const chats = new Map<string, readonly ChatMessage[]>();
  const roomOf = (missionId: string, workerId: string | null | undefined) =>
    `${missionId}/${workerId ?? ""}`;
  let inboxCounts: Readonly<Record<string, number>> = {};
  const hillclimbs = new Map<
    string,
    { readonly progress: MissionProgress | null; readonly roleRouting: RoleRoutingConfig | null }
  >();
  let defaultRoles: RoleRoutingConfig | null = null;
  const ownRoles = new Map<string, RoleRoutingConfig>();
  const workspaces = new Map<string, FakeWorkspace>();

  /** Answers the role routes the way a daemon that knows global roles does. */
  const answerRoles = (path: string, method: string, body: unknown): Response | null => {
    if (!defaultRoles) {
      return null;
    }
    const stamp = { updated_by: "human", updated_at: 1_800_000_000 };
    if (path === "/v1/settings/role-routing") {
      if (method === "PUT") {
        defaultRoles = body as RoleRoutingConfig;
      }
      return json({ config: defaultRoles, ...stamp });
    }
    const missionId = /^\/v1\/missions\/([^/]+)\/role-routing$/.exec(path)?.[1];
    if (!missionId) {
      return null;
    }
    if (method === "PUT") {
      ownRoles.set(missionId, body as RoleRoutingConfig);
    } else if (method === "DELETE") {
      ownRoles.delete(missionId);
    }
    const own = ownRoles.get(missionId);
    return json({
      mission_id: missionId,
      config: own ?? defaultRoles,
      source: own ? "captain" : "global",
      has_override: own !== undefined,
      ...stamp,
    });
  };

  const notFound = (message: string, hint = "") =>
    json({ error: { code: "E_NOT_FOUND", message, hint } }, 404);

  /** Answers the routes of one Captain's shared workspace the way the daemon does. */
  const answerWorkspace = (missionId: string, route: string, query: URLSearchParams): Response => {
    const ws = workspaces.get(missionId);
    if (!ws) {
      return notFound(`No route for /v1/missions/${missionId}/workspace${route}.`);
    }
    const folders = foldersOf(ws);
    const paths = Object.keys(ws.files).sort();
    if (route === "/file") {
      const path = query.get("path") ?? "";
      if (ws.brokenReads?.includes(path)) {
        return json(
          { error: { code: "E_INTERNAL", message: `Failed reading shared file '${path}': disk error`, hint: "" } },
          500,
        );
      }
      const text = ws.files[path];
      if (text !== undefined) {
        return json({ mission_id: missionId, content: text, is_binary: false, ...fileMeta(path, text) });
      }
      if (folders.includes(path) && ws.folderReadsSayNotFound !== true) {
        return json(
          {
            error: {
              code: "E_INVALID_INPUT",
              message: `'${path}' is a folder in the shared workspace, not a file.`,
              hint: "List the mission shared workspace and read a file inside this folder.",
            },
          },
          400,
        );
      }
      return notFound(`Shared file '${path}' not found.`, "List files in the mission shared workspace first.");
    }
    if (route !== "") {
      return notFound(`No route for /v1/missions/${missionId}/workspace${route}.`);
    }
    const listing = (files: readonly string[], dirs: readonly string[], lazy: boolean) =>
      json({
        mission_id: missionId,
        shared_dir: `/data/shared/${missionId}`,
        files: files.map((path) => fileMeta(path, ws.files[path] ?? "")),
        folders: dirs,
        total_files: files.length,
        truncated: false,
        lazy,
      });
    const dir = query.get("dir");
    if (dir !== null) {
      const clean = dir.replace(/^\/+|\/+$/g, "");
      return listing(
        paths.filter((path) => liesIn(clean, path)),
        folders.filter((path) => liesIn(clean, path)),
        true,
      );
    }
    if (ws.lazy === true) {
      return listing(
        paths.filter((path) => liesIn("", path)),
        folders.filter((path) => liesIn("", path)),
        true,
      );
    }
    return listing(paths, folders, false);
  };

  const answerSend = (send: ChatSend): Response => {
    if (sendError !== null) {
      return json({ error: { code: "E_INTERNAL", message: sendError, hint: "" } }, 500);
    }
    sentCount += 1;
    const room = roomOf(send.mission_id, send.target_worker_id);
    const held = chats.get(room) ?? [];
    const message = makeMessage(`sent-${sentCount}`, send.mission_id, {
      room_worker_id: send.target_worker_id ?? null,
      body: send.body,
      created_at: Math.max(Math.floor(Date.now() / 1000), held.at(-1)?.created_at ?? 0),
      attachments: (send.attachments ?? []).map((path) => ({
        rel_path: path,
        name: path.slice(path.lastIndexOf("/") + 1),
        mime_type: "text/plain",
        size_bytes: 1,
      })),
    });
    chats.set(room, [...held, message]);
    return json(message);
  };

  const answer = (method: string, url: URL, body: unknown): Response => {
    const path = url.pathname;
    if (method === "POST" && path === "/v1/chat") {
      return answerSend(body as ChatSend);
    }
    if (method === "POST" && path === "/v1/events/focus") {
      return knowsLiveReads ? new Response(null, { status: 204 }) : notFound("No such route.");
    }
    const roles = answerRoles(path, method, body);
    if (roles) {
      return roles;
    }
    if (method !== "GET") {
      return json({});
    }
    const single = /^\/v1\/workers\/([^/]+)$/.exec(path);
    if (single) {
      if (!knowsLiveReads) {
        return new Response(null, { status: 405 });
      }
      const worker = Array.from(fleet.values())
        .flat()
        .find((w) => w.id === single[1]);
      return worker ? json({ worker }) : notFound("No such crewmate.");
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
      return json({
        missions: missions.map((m) => rows.get(m.id) ?? m),
        run_states: captainRunStates,
        open_inbox_counts: inboxCounts,
      });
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
      let workers = missionId ? (fleet.get(missionId) ?? []) : Array.from(fleet.values()).flat();
      if (honorsCrewLimit) {
        const limit = url.searchParams.get("terminal_limit");
        if (url.searchParams.get("active_only") === "1") {
          workers = keepRecentFinished(workers, 0);
        } else if (limit !== null) {
          workers = keepRecentFinished(workers, Number(limit));
        }
      }
      if (url.searchParams.get("lite") === "1") {
        workers = workers.map(withoutPrompt);
      }
      return json({ workers });
    }
    if (path === "/v1/chat") {
      const q = url.searchParams;
      const all = chats.get(roomOf(q.get("mission_id") ?? "", q.get("worker_id"))) ?? [];
      const beforeId = q.get("before_id");
      const afterId = knowsLiveReads ? q.get("after_id") : null;
      if (afterId !== null) {
        const limit = Math.min(300, Math.max(1, Number(q.get("limit") ?? 300)));
        const at = all.findIndex((m) => m.id === afterId);
        const newer = at === -1 ? [] : all.slice(at + 1);
        return json({ messages: newer.slice(0, limit), has_more: newer.length > limit });
      }
      const end = beforeId === null ? all.length : all.findIndex((m) => m.id === beforeId);
      const start = Math.max(0, end - Math.min(300, Math.max(1, Number(q.get("limit") ?? 300))));
      return json({ messages: all.slice(start, end), has_more: start > 0 });
    }
    if (path === "/v1/skills/proposals") {
      return json({ proposals: [] });
    }
    const hillclimb = /^\/v1\/missions\/([^/]+)\/(progress|role-routing)$/.exec(path);
    const held = hillclimb ? hillclimbs.get(hillclimb[1]!) : undefined;
    if (hillclimb && held) {
      return hillclimb[2] === "progress"
        ? json({ progress: held.progress })
        : json({ mission_id: hillclimb[1], config: held.roleRouting, updated_by: null, updated_at: null });
    }
    const workspace = /^\/v1\/missions\/([^/]+)\/workspace(\/[^/]+)?$/.exec(path);
    if (workspace) {
      return answerWorkspace(workspace[1]!, workspace[2] ?? "", url.searchParams);
    }
    const detail = /^\/v1\/missions\/([^/]+)$/.exec(path);
    const mission = detail ? rows.get(detail[1]!) : undefined;
    if (mission) {
      const crew = fleet.get(mission.id) ?? [];
      const crewStates: Record<string, AgentRunStatus> = {};
      for (const w of crew) {
        const st = workerRunStates[w.id];
        if (st) {
          crewStates[w.id] = st;
        }
      }
      return json({
        mission,
        // why: a light read leaves every prompt out, as the daemon's does
        workers: url.searchParams.has("lite") ? crew.map(withoutPrompt) : crew,
        chat_messages: [],
        shared_files: [],
        ...(captainRunStates[mission.id] ? { captain_run_state: captainRunStates[mission.id] } : {}),
        worker_run_states: crewStates,
      });
    }
    return json({ error: { code: "E_NOT_FOUND", message: `No route for ${path}.`, hint: "" } }, 404);
  };

  const fetchStub = (
    input: unknown,
    init?: { readonly method?: string; readonly body?: unknown },
  ): Promise<Response> => {
    const url = new URL(String(input), "http://127.0.0.1");
    const method = init?.method ?? "GET";
    const body: unknown = typeof init?.body === "string" ? JSON.parse(init.body) : undefined;
    calls.push({ method, path: url.pathname, query: url.searchParams, body });
    const gate = gates.get(url.pathname) ?? gates.get(`${method} ${url.pathname}`);
    // why: the answer is made when the gate opens, as a slow daemon answers with what it holds then
    return gate
      ? gate.then(() => answer(method, url, body))
      : Promise.resolve(answer(method, url, body));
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
    fleetCrewReads: () =>
      calls
        .filter(
          (c) => c.method === "GET" && c.path === "/v1/workers" && c.query.get("mission_id") === null,
        )
        .map((c) => {
          const limit = c.query.get("terminal_limit");
          return {
            lite: c.query.get("lite") === "1",
            terminalLimit: limit === null ? null : Number(limit),
            activeOnly: c.query.get("active_only") === "1",
          };
        }),
    forget: () => {
      calls.length = 0;
    },
    setCrew: (missionId, crew) => {
      fleet.set(missionId, crew);
    },
    setMission: (mission) => {
      rows.set(mission.id, mission);
    },
    setRunStates: (states) => {
      captainRunStates = states.captains ?? captainRunStates;
      workerRunStates = states.workers ?? workerRunStates;
    },
    setHonorsCrewLimit: (honors) => {
      honorsCrewLimit = honors;
    },
    setKnowsLiveReads: (knows) => {
      knowsLiveReads = knows;
    },
    failSends: (error) => {
      sendError = error;
    },
    sends: () =>
      calls
        .filter((c) => c.method === "POST" && c.path === "/v1/chat")
        .map((c) => c.body as ChatSend),
    focuses: () =>
      calls
        .filter((c) => c.method === "POST" && c.path === "/v1/events/focus")
        .map((c) => c.body as StreamFocus),
    hold: (path, method) => {
      const gate = method === undefined ? path : `${method} ${path}`;
      let open = () => {};
      gates.set(
        gate,
        new Promise<void>((resolve) => {
          open = resolve;
        }),
      );
      return () => {
        gates.delete(gate);
        open();
      };
    },
    setChat: (missionId, messages, workerId) => {
      chats.set(roomOf(missionId, workerId), messages);
    },
    chatReads: () =>
      calls
        .filter((c) => c.method === "GET" && c.path === "/v1/chat")
        .map((c) => ({
          missionId: c.query.get("mission_id") ?? "",
          workerId: c.query.get("worker_id"),
          limit: Number(c.query.get("limit")),
          beforeId: c.query.get("before_id"),
          afterId: c.query.get("after_id"),
        })),
    setInboxCounts: (counts) => {
      inboxCounts = counts;
    },
    setHillclimb: (missionId, progress, roleRouting) => {
      hillclimbs.set(missionId, { progress, roleRouting });
    },
    setDefaultRoles: (config) => {
      defaultRoles = config;
    },
    setWorkspace: (missionId, workspace) => {
      workspaces.set(missionId, workspace);
    },
    fileReads: () =>
      calls
        .filter((c) => c.method === "GET" && c.path.endsWith("/workspace/file"))
        .map((c) => `${c.path.split("/")[3]}:${c.query.get("path")}`),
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
