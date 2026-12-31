// why: the drawer reaches the daemon, the emulator, the socket and the clipboard through one small set of
// parts, so a test can hand it stand-ins for all of them and watch every call. Nothing here loads the real
// emulator, which only a browser can run.
import {
  TerminalApiError,
  type TerminalApi,
  type TerminalKillResult,
  type TerminalList,
  type TerminalRootKind,
  type TerminalSession,
  type TerminalTicket,
} from "../../src/terminal/terminalApi";
import type { SocketHandlers } from "../../src/terminal/terminalController";
import type { TerminalThemeMode } from "../../src/terminal/terminalTheme";
import type { TerminalDeps } from "../../src/terminal/TerminalView";
import type { Emulator, EmulatorOptions } from "../../src/terminal/xtermEmulator";

export const SHARED_ROOT = "/home/ada/.local/share/helmroom/shared/m-1";
export const REPO_ROOT = "/home/ada/code/helmroom";

/** One shell as the daemon lists it. */
export function makeSession(id: string, over: Partial<TerminalSession> = {}): TerminalSession {
  return {
    id,
    generation: `${id}-g1`,
    mission_id: "m-1",
    target: { kind: "host", root: "shared" },
    initial_cwd: SHARED_ROOT,
    shell: "bash",
    state: "running",
    cols: 80,
    rows: 24,
    attached: false,
    created_at: "2026-12-30T10:00:00Z",
    reap_at: "2026-12-30T18:00:00Z",
    first: "0",
    next: "0",
    exit: null,
    ...over,
  };
}

/** An error as the daemon's terminal routes report one. */
export function apiError(status: number, message: string, hint = ""): TerminalApiError {
  return new TerminalApiError("terminal_error", message, hint, status);
}

/** A promise the test settles by hand, for a request that is still on its way. */
export function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

/** The daemon's first message on a socket. By default a fresh shell that has printed nothing. */
export function metaFrame(generation: string, over: Readonly<Record<string, unknown>> = {}): string {
  return JSON.stringify({
    type: "meta",
    generation,
    first: "0",
    next: "0",
    start: "0",
    reset: true,
    truncated: false,
    cols: 80,
    rows: 24,
    ...over,
  });
}

/** One output message as the daemon frames it: the offset of its first byte in eight bytes, big end first, then the bytes. */
export function outputFrame(start: bigint, payload: Uint8Array): ArrayBuffer {
  const message = new Uint8Array(8 + payload.length);
  for (let i = 0; i < 8; i += 1) {
    message[i] = Number((start >> BigInt(8 * (7 - i))) & 0xffn);
  }
  message.set(payload, 8);
  return message.buffer;
}

/** Bytes that differ from place to place, so a dropped, repeated or reordered run shows. */
export function patternBytes(length: number, seed = 0): Uint8Array {
  const out = new Uint8Array(length);
  for (let i = 0; i < length; i += 1) {
    out[i] = (seed * 53 + i * 7 + (i >> 8)) % 251;
  }
  return out;
}

/** What stands in for one emulator, and everything the drawer did to it. */
export interface FakeEmulator {
  /** What the drawer built it with: the element, the theme, and where keys and pastes go. */
  readonly options: EmulatorOptions;
  /** Every batch of output it was given, in order. */
  readonly writes: Uint8Array[];
  readonly themes: TerminalThemeMode[];
  /** Every text it was told to paste, in order. */
  readonly pastes: string[];
  resets: number;
  focuses: number;
  disposed: boolean;
  cols: number;
  rows: number;
}

/** One socket the drawer opened. */
export interface FakeSocket {
  readonly terminalId: string;
  readonly protocols: readonly string[];
  readonly handlers: SocketHandlers;
  readonly sent: (string | Uint8Array)[];
  closes: number;
}

/** The text messages a socket was sent, parsed. */
export function controlsSent(socket: FakeSocket): Record<string, unknown>[] {
  return socket.sent
    .filter((data): data is string => typeof data === "string")
    .map((text) => JSON.parse(text) as Record<string, unknown>);
}

/** The input a socket was sent, joined into one run of bytes. */
export function inputSent(socket: FakeSocket): Buffer {
  return Buffer.concat(socket.sent.filter((data): data is Uint8Array => typeof data !== "string"));
}

interface BackendOptions {
  readonly sessions?: readonly TerminalSession[];
  /** Changes to what the daemon says beside the shells: whether the terminal is on, the limits, the folders. */
  readonly list?: Partial<Omit<TerminalList, "terminals">>;
  /** The size a new emulator measures for itself. */
  readonly grid?: { readonly cols: number; readonly rows: number };
  /** `none` is a web view that withholds the clipboard; `refused` is a browser that will not hand it over. */
  readonly clipboard?: "granted" | "refused" | "none";
  readonly mac?: boolean;
  /** Resolves when the terminal's font can be measured. Left out, it is ready at once. */
  readonly fontReady?: Promise<void>;
}

/**
 * A daemon, an emulator, a socket and a clipboard for one test.
 * Each daemon call answers the way a healthy daemon does unless the test has put another answer in
 * line for it in `next`.
 */
export function fakeTerminalBackend(options: BackendOptions = {}) {
  let sessions = [...(options.sessions ?? [])];
  let created = 0;
  let tickets = 0;
  const generations = new Map<string, number>();

  const calls = {
    list: [] as string[],
    create: [] as { missionId: string; root: TerminalRootKind; cols: number; rows: number }[],
    ticket: [] as { id: string; generation: string; resume: string | null }[],
    kill: [] as string[],
    restart: [] as { id: string; cols: number; rows: number }[],
  };
  /** Answers in line for the next calls, first in line first. */
  const next = {
    list: [] as (() => Promise<TerminalList>)[],
    create: [] as (() => Promise<TerminalSession>)[],
    ticket: [] as (() => Promise<TerminalTicket>)[],
    kill: [] as (() => Promise<TerminalKillResult>)[],
    restart: [] as (() => Promise<TerminalSession>)[],
  };
  const emulators: FakeEmulator[] = [];
  const sockets: FakeSocket[] = [];
  const clipboard = { text: "", reads: 0, written: [] as string[] };

  function listFor(missionId: string): TerminalList {
    return {
      enabled: true,
      limits: { mission: 8, daemon: 32 },
      roots: {
        shared: { available: true, path: SHARED_ROOT },
        repo: { available: true, path: REPO_ROOT },
      },
      ...options.list,
      terminals: sessions.filter((s) => s.mission_id === missionId),
    };
  }

  const api: TerminalApi = {
    list(missionId) {
      calls.list.push(missionId);
      const planned = next.list.shift();
      return planned ? planned() : Promise.resolve(listFor(missionId));
    },
    create(missionId, root, cols, rows) {
      calls.create.push({ missionId, root, cols, rows });
      const planned = next.create.shift();
      if (planned) {
        return planned();
      }
      created += 1;
      const session = makeSession(`t-new-${created}`, {
        mission_id: missionId,
        target: { kind: "host", root },
        initial_cwd: root === "shared" ? SHARED_ROOT : REPO_ROOT,
        created_at: `2026-12-30T11:00:${String(created).padStart(2, "0")}Z`,
        cols,
        rows,
      });
      sessions.push(session);
      return Promise.resolve(session);
    },
    ticket(id, generation, resume) {
      calls.ticket.push({ id, generation, resume });
      const planned = next.ticket.shift();
      if (planned) {
        return planned();
      }
      tickets += 1;
      return Promise.resolve({ ticket: `tk-${tickets}`, expires_in_ms: 30_000, protocol: "helmroom.pty.v1" });
    },
    kill(id) {
      calls.kill.push(id);
      const planned = next.kill.shift();
      if (planned) {
        return planned();
      }
      const target = sessions.find((s) => s.id === id);
      if (!target) {
        return Promise.reject(apiError(404, "Terminal or mission not found."));
      }
      if (target.state === "exited") {
        sessions = sessions.filter((s) => s.id !== id);
        return Promise.resolve("gone");
      }
      // why: the daemon stops a shell over a moment, and keeps what it printed until it is asked once more
      sessions = sessions.map((s) => (s.id === id ? { ...s, state: "closing" } : s));
      return Promise.resolve("closing");
    },
    restart(id, cols, rows) {
      calls.restart.push({ id, cols, rows });
      const planned = next.restart.shift();
      if (planned) {
        return planned();
      }
      const old = sessions.find((s) => s.id === id);
      if (!old) {
        return Promise.reject(apiError(404, "No such terminal."));
      }
      const generation = (generations.get(id) ?? 1) + 1;
      generations.set(id, generation);
      const fresh: TerminalSession = {
        ...old,
        generation: `${id}-g${generation}`,
        state: "running",
        exit: null,
        cols,
        rows,
        first: "0",
        next: "0",
      };
      sessions = sessions.map((s) => (s.id === id ? fresh : s));
      return Promise.resolve(fresh);
    },
    socketUrl: (id) => `ws://127.0.0.1/v1/terminals/${id}/ws`,
  };

  function createEmulator(emulatorOptions: EmulatorOptions): Emulator {
    // the real emulator takes the keyboard through a text box of its own inside the screen
    const input = emulatorOptions.host.ownerDocument.createElement("textarea");
    input.setAttribute("aria-label", "Terminal input");
    emulatorOptions.host.appendChild(input);
    const record: FakeEmulator = {
      options: emulatorOptions,
      writes: [],
      themes: [],
      pastes: [],
      resets: 0,
      focuses: 0,
      disposed: false,
      cols: options.grid?.cols ?? 80,
      rows: options.grid?.rows ?? 24,
    };
    emulators.push(record);
    return {
      write(bytes, done) {
        record.writes.push(bytes.slice());
        done();
      },
      reset() {
        record.resets += 1;
      },
      focus() {
        record.focuses += 1;
        input.focus();
      },
      setTheme(mode) {
        record.themes.push(mode);
      },
      paste(text) {
        record.pastes.push(text);
        emulatorOptions.onInput(new TextEncoder().encode(text));
      },
      get cols() {
        return record.cols;
      },
      get rows() {
        return record.rows;
      },
      dispose() {
        record.disposed = true;
        input.remove();
      },
    };
  }

  const deps: TerminalDeps = {
    api,
    createEmulator,
    openSocket(terminalId, protocols, handlers) {
      const socket: FakeSocket = { terminalId, protocols: [...protocols], handlers, sent: [], closes: 0 };
      sockets.push(socket);
      return {
        send(data) {
          socket.sent.push(typeof data === "string" ? data : data.slice());
        },
        close() {
          socket.closes += 1;
        },
      };
    },
    whenFontReady: () => options.fontReady ?? Promise.resolve(),
    mac: options.mac === true,
    clipboard:
      options.clipboard === "none"
        ? null
        : {
            readText() {
              clipboard.reads += 1;
              return options.clipboard === "refused"
                ? Promise.reject(new Error("The clipboard was not handed over."))
                : Promise.resolve(clipboard.text);
            },
            writeText(text) {
              clipboard.written.push(text);
              return Promise.resolve();
            },
          },
  };

  return {
    deps,
    calls,
    next,
    emulators,
    sockets,
    clipboard,
    /** The shells the daemon holds right now. */
    sessions: () => sessions,
    /** Changes what the daemon holds, as another window or the daemon itself would. */
    setSessions(change: (prev: readonly TerminalSession[]) => readonly TerminalSession[]): void {
      sessions = [...change(sessions)];
    },
    /** The shell the daemon was stopping has ended. The daemon goes on listing it, as a shell that was stopped. */
    finishStopping(id: string): void {
      sessions = sessions.map((s) =>
        s.id === id && s.state === "closing"
          ? { ...s, state: "exited", exit: { code: null, signal: "Hangup", reason: "killed" } }
          : s,
      );
    },
    /** The emulator built last. */
    emulator(): FakeEmulator {
      const last = emulators[emulators.length - 1];
      if (!last) {
        throw new Error("no emulator has been built");
      }
      return last;
    },
    /** The socket opened last. */
    socket(): FakeSocket {
      const last = sockets[sockets.length - 1];
      if (!last) {
        throw new Error("no socket has been opened");
      }
      return last;
    },
    /** Every output byte the emulators were given, joined. */
    drawn(emulator: FakeEmulator): Buffer {
      return Buffer.concat(emulator.writes);
    },
  };
}

export type FakeTerminalBackend = ReturnType<typeof fakeTerminalBackend>;
