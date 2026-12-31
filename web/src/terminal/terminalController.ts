import {
  clampGrid,
  decodeOutputFrame,
  encodeAck,
  encodePong,
  encodeResize,
  formatOffset,
  parseServerControl,
  socketProtocols,
  splitInput,
  type Grid,
  type SessionExit,
} from "./terminalProtocol";

/** The most output drawn in one frame. */
export const FRAME_BATCH_BYTES = 16 * 1024;
/** The most output drawn in one frame while the user is typing in the chat. */
export const TYPING_BATCH_BYTES = 4 * 1024;
/** Output holds still this long after each key typed in the chat. */
export const CHAT_TYPING_HOLD_MS = 100;
/** Output held this long by typing says so on screen. */
export const PAUSE_NOTICE_MS = 1000;
/**
 * Output held this long by typing lets one small batch through.
 * why: the daemon drops a view that confirms nothing for 15 seconds, and one small batch every few
 * seconds lands on far fewer than one keystroke in twenty
 */
export const STARVATION_RELEASE_MS = 5000;
/**
 * The shortest time between two confirmations.
 * why: the daemon holds back once 128 KiB is unconfirmed, and four frames of drawing come to half of
 * that, so a confirmation for every frame would only be more messages
 */
export const ACK_MIN_INTERVAL_MS = 66;
/** The shortest time between two size changes sent to the shell. */
export const RESIZE_MIN_INTERVAL_MS = 100;
/** How long to wait before each try at reaching a shell again. */
export const RECONNECT_DELAYS_MS: readonly number[] = [250, 1000, 2000, 5000];
/** The wait before every later try. */
export const RECONNECT_TAIL_MS = 15_000;
/** After this many failed tries in a row the view stops and offers Reconnect. */
export const RECONNECT_MAX_ATTEMPTS = 8;
/** Each wait is moved by up to this share, either way, so views do not retry in step. */
export const RECONNECT_JITTER = 0.2;
/** More waiting output than this means the daemon ignored its own limit, and the view starts over. */
export const MAX_PENDING_OUTPUT_BYTES = 512 * 1024;
/** Input is sent at once up to this much. The daemon allows a burst of 64 KiB. */
export const INPUT_BURST_BYTES = 48 * 1024;
/** A long paste is sent at this pace. The daemon allows 128 KiB a second. */
export const INPUT_BYTES_PER_SECOND = 96 * 1024;
/** A paste larger than this is refused. */
export const MAX_QUEUED_INPUT_BYTES = 1024 * 1024;

/** What the controller hears from a socket. */
export interface SocketHandlers {
  /** One message: text for a control message, an `ArrayBuffer` for output. */
  onMessage(data: unknown): void;
  /** The socket closed, or never opened. Called at most once. */
  onClose(): void;
}

/** What the controller does to a socket. */
export interface SocketHandle {
  send(data: string | Uint8Array): void;
  close(): void;
}

/** Where output goes: the emulator. `done` is called once the bytes are on the screen's side. */
export interface EmulatorSink {
  write(bytes: Uint8Array, done: () => void): void;
  /** Clears the screen, the scrollback and every mode a program set. */
  reset(): void;
}

export interface ControllerClock {
  now(): number;
  setTimer(run: () => void, ms: number): unknown;
  clearTimer(handle: unknown): void;
  requestFrame(run: () => void): unknown;
  cancelFrame(handle: unknown): void;
  /** A number from 0 up to 1. */
  random(): number;
}

export type LinkPhase =
  /** Asking for a ticket, or opening the socket for the first time. */
  | "connecting"
  /** Attached, and drawing what the shell printed before this view opened. Keys are not sent yet. */
  | "replaying"
  /** Attached and caught up. Keys go to the shell. */
  | "live"
  /** The socket was lost and another try is coming. */
  | "reconnecting"
  /** The page is hidden, so nothing is fetched. */
  | "suspended"
  /** Tries ran out. The user can ask again. */
  | "offline"
  /** Another window holds this shell. */
  | "busy"
  /** The daemon will not attach this view again: signed out, or the shell is gone. */
  | "ended"
  /** The shell has exited. What it printed stays readable. */
  | "exited";

export interface ControllerFailure {
  readonly status: number;
  readonly message: string;
}

/** Everything the drawer shows about the link. It changes with the link, never with output. */
export interface ControllerStatus {
  readonly phase: LinkPhase;
  /** Older output was dropped before what is on screen. */
  readonly truncated: boolean;
  /** Output is waiting because the user is typing in the chat. */
  readonly paused: boolean;
  readonly exit: SessionExit | null;
  readonly failure: ControllerFailure | null;
}

export interface ControllerDeps {
  readonly session: { readonly id: string; readonly generation: string };
  readonly requestTicket: (
    id: string,
    generation: string,
    resume: string | null,
  ) => Promise<{ readonly ticket: string }>;
  readonly openSocket: (
    terminalId: string,
    protocols: readonly string[],
    handlers: SocketHandlers,
  ) => SocketHandle;
  readonly sink: EmulatorSink;
  readonly onStatus: (status: ControllerStatus) => void;
  /** Told when the daemon says this view's idea of the shell is out of date, so the drawer can list again. */
  readonly onConflict?: () => void;
  /** True while the user is in a burst of typing anywhere on the page. */
  readonly typingBurst?: () => boolean;
  readonly clock?: ControllerClock;
}

export interface TerminalController {
  /** Attaches for the first time. */
  start(): void;
  /** Sends keys or pasted text to the shell. False when they were not taken: not attached, still replaying, or too much at once. */
  sendInput(bytes: Uint8Array): boolean;
  /** Says what size the screen is. Repeats are dropped and changes are sent at most ten times a second, the last one always. */
  resize(cols: number, rows: number): void;
  /** Holds output still while the user types in the chat, and lets it go again. */
  setTypingHold(held: boolean): void;
  /** Lets go of the socket while the page is hidden. The screen and its place in the stream are kept. */
  suspend(): void;
  resume(): void;
  /** Tries again after the view gave up. */
  reconnect(): void;
  /** Detaches and stops everything. The shell keeps running. */
  dispose(): void;
  readonly status: ControllerStatus;
  /** Offset just past the last byte the screen has drawn. */
  readonly written: bigint;
  /** Output received and not yet drawn. */
  readonly pendingBytes: number;
}

function browserClock(): ControllerClock {
  return {
    now: () => performance.now(),
    setTimer: (run, ms) => setTimeout(run, ms),
    clearTimer: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
    requestFrame: (run) => requestAnimationFrame(run),
    cancelFrame: (handle) => cancelAnimationFrame(handle as number),
    random: () => Math.random(),
  };
}

function statusOf(err: unknown): number {
  const status = (err as { readonly status?: unknown } | null)?.status;
  return typeof status === "number" ? status : 0;
}

function messageOf(err: unknown, fallback: string): string {
  return err instanceof Error && err.message.length > 0 ? err.message : fallback;
}

/**
 * Carries one shell's bytes between the daemon and the emulator, outside React.
 * why: a build can print megabytes; drawing them through component state would redraw the room for
 * every chunk, so output goes straight to the emulator and only changes of the link reach the drawer
 */
export function createTerminalController(deps: ControllerDeps): TerminalController {
  const clock = deps.clock ?? browserClock();
  const typingBurst = deps.typingBurst ?? (() => false);
  const { id, generation } = deps.session;

  let disposed = false;
  let suspended = false;
  /** Goes up with every attach; a callback from an older attach finds a different number and stops. */
  let attachSeq = 0;
  let socket: SocketHandle | null = null;
  /** True once the daemon has said where the stream on this socket begins. */
  let attached = false;

  let phase: LinkPhase = "connecting";
  let truncated = false;
  let paused = false;
  let exit: SessionExit | null = null;
  let failure: ControllerFailure | null = null;
  let lastStatus: ControllerStatus = { phase, truncated, paused, exit, failure };

  let queue: Uint8Array[] = [];
  let queueBytes = 0;
  /** How much of `queue[0]` has been drawn already. */
  let headAt = 0;
  /** Offset of the next byte the daemon should send. */
  let expected = 0n;
  /** Offset just past the last byte the screen has drawn. */
  let written = 0n;
  /** Replay ends when the screen has drawn up to here. */
  let replayUntil = 0n;
  /** True once the screen holds part of this shell's output, so a new attach resumes instead of starting over. */
  let hasStream = false;
  /** Goes up when the stream starts over; a write that finishes under an older number is not counted. */
  let streamEpoch = 0;
  let writing = false;
  let resetAfterWrite = false;
  let runAfterWrite: (() => void) | null = null;
  let frame: unknown = null;
  let gapPending = false;
  let pendingExit: { readonly info: SessionExit; readonly at: bigint } | null = null;

  let typingHold = false;
  let blockedSince: number | null = null;
  let blockedTimer: unknown = null;
  let starved = false;

  let lastAcked: bigint | null = null;
  let lastAckAt = Number.NEGATIVE_INFINITY;
  let ackTimer: unknown = null;

  let wantGrid: Grid | null = null;
  let sentGrid: Grid | null = null;
  let lastResizeAt = Number.NEGATIVE_INFINITY;
  let resizeTimer: unknown = null;

  let attempts = 0;
  let retryTimer: unknown = null;
  let lastFailureBusy = false;

  let inputQueue: Uint8Array[] = [];
  let inputBytes = 0;
  let inputTokens = INPUT_BURST_BYTES;
  let inputTokensAt = clock.now();
  let inputTimer: unknown = null;

  function emit(): void {
    if (
      lastStatus.phase === phase &&
      lastStatus.truncated === truncated &&
      lastStatus.paused === paused &&
      lastStatus.exit === exit &&
      lastStatus.failure === failure
    ) {
      return;
    }
    lastStatus = { phase, truncated, paused, exit, failure };
    if (!disposed) {
      deps.onStatus(lastStatus);
    }
  }

  function clearTimer(handle: unknown): null {
    if (handle !== null) {
      clock.clearTimer(handle);
    }
    return null;
  }

  function send(data: string | Uint8Array): boolean {
    if (socket === null || !attached) {
      return false;
    }
    try {
      socket.send(data);
      return true;
    } catch {
      return false;
    }
  }

  function closeSocket(): void {
    const old = socket;
    socket = null;
    attached = false;
    if (old === null) {
      return;
    }
    try {
      old.close();
    } catch {
      return;
    }
  }

  /** Throws away input that was waiting for the socket. Keys are never sent again on a later socket. */
  function clearInput(): void {
    inputQueue = [];
    inputBytes = 0;
    inputTimer = clearTimer(inputTimer);
  }

  function dropQueuedOutput(): void {
    queue = [];
    queueBytes = 0;
    headAt = 0;
    if (frame !== null) {
      clock.cancelFrame(frame);
      frame = null;
    }
    clearBlocked();
    // nothing is waiting any more, whatever held it
    setPaused(false);
  }

  function clearBlocked(): void {
    blockedSince = null;
    blockedTimer = clearTimer(blockedTimer);
    starved = false;
  }

  function setPaused(next: boolean): void {
    if (paused !== next) {
      paused = next;
      emit();
    }
  }

  // ---- output ----

  function scheduleFrame(): void {
    if (frame === null && !disposed) {
      frame = clock.requestFrame(pump);
    }
  }

  function takeBatch(limit: number): Uint8Array {
    const head = queue[0]!;
    const left = head.length - headAt;
    if (left >= limit || queue.length === 1) {
      const size = Math.min(left, limit);
      const batch = head.subarray(headAt, headAt + size);
      headAt += size;
      if (headAt === head.length) {
        queue.shift();
        headAt = 0;
      }
      queueBytes -= size;
      return batch;
    }
    const size = Math.min(limit, queueBytes);
    const batch = new Uint8Array(size);
    let filled = 0;
    while (filled < size) {
      const chunk = queue[0]!;
      const take = Math.min(chunk.length - headAt, size - filled);
      batch.set(chunk.subarray(headAt, headAt + take), filled);
      filled += take;
      headAt += take;
      if (headAt === chunk.length) {
        queue.shift();
        headAt = 0;
      }
    }
    queueBytes -= size;
    return batch;
  }

  /** Runs while typing in the chat is holding output back: says so after a moment, and lets a little through now and then. */
  function onBlockedTick(): void {
    blockedTimer = null;
    if (disposed || !typingHold || queueBytes === 0 || blockedSince === null) {
      return;
    }
    setPaused(true);
    if (clock.now() - blockedSince >= STARVATION_RELEASE_MS) {
      starved = true;
      scheduleFrame();
      return;
    }
    blockedTimer = clock.setTimer(onBlockedTick, PAUSE_NOTICE_MS);
  }

  function pump(): void {
    frame = null;
    if (disposed || writing || queueBytes === 0) {
      return;
    }
    if (typingHold && !starved) {
      // why: the chat's message box comes first; nothing is drawn, and no frame is asked for, until the keys stop
      if (blockedSince === null) {
        blockedSince = clock.now();
      }
      if (blockedTimer === null) {
        blockedTimer = clock.setTimer(onBlockedTick, PAUSE_NOTICE_MS);
      }
      return;
    }
    const held = typingHold;
    const batch = takeBatch(held || typingBurst() ? TYPING_BATCH_BYTES : FRAME_BATCH_BYTES);
    const epoch = streamEpoch;
    starved = false;
    blockedSince = held ? clock.now() : null;
    writing = true;
    deps.sink.write(batch, () => {
      writing = false;
      if (disposed) {
        return;
      }
      if (epoch === streamEpoch) {
        written += BigInt(batch.length);
        scheduleAck();
        if (phase === "replaying" && written >= replayUntil) {
          phase = "live";
          emit();
        }
      } else if (resetAfterWrite) {
        resetAfterWrite = false;
        deps.sink.reset();
      }
      const after = runAfterWrite;
      runAfterWrite = null;
      after?.();
      if (queueBytes > 0) {
        scheduleFrame();
      } else if (!typingHold) {
        setPaused(false);
      }
      settleExit();
    });
  }

  /** Starts the stream over at `start`: what the screen held belongs to bytes the daemon is about to send again. */
  function beginStream(start: bigint): void {
    streamEpoch += 1;
    dropQueuedOutput();
    written = start;
    expected = start;
    lastAcked = null;
    if (writing) {
      // why: the emulator draws writes in order, so clearing it now would let the write still in flight land on the cleared screen
      resetAfterWrite = true;
    } else {
      deps.sink.reset();
    }
  }

  function settleExit(): void {
    if (pendingExit === null || writing || queueBytes > 0 || exit !== null) {
      return;
    }
    exit = pendingExit.info;
    phase = "exited";
    paused = false;
    clearBlocked();
    emit();
  }

  // ---- confirmations and size ----

  function sendAck(): void {
    ackTimer = null;
    if (lastAcked === written) {
      return;
    }
    if (send(encodeAck(written))) {
      lastAcked = written;
      lastAckAt = clock.now();
    }
  }

  function scheduleAck(): void {
    if (ackTimer !== null) {
      return;
    }
    const wait = lastAckAt + ACK_MIN_INTERVAL_MS - clock.now();
    if (wait <= 0) {
      sendAck();
    } else {
      ackTimer = clock.setTimer(sendAck, wait);
    }
  }

  function flushResize(): void {
    if (!attached || wantGrid === null || pendingExit !== null) {
      return;
    }
    if (sentGrid !== null && sentGrid.cols === wantGrid.cols && sentGrid.rows === wantGrid.rows) {
      return;
    }
    if (resizeTimer !== null) {
      return;
    }
    const wait = lastResizeAt + RESIZE_MIN_INTERVAL_MS - clock.now();
    if (wait > 0) {
      resizeTimer = clock.setTimer(() => {
        resizeTimer = null;
        flushResize();
      }, wait);
      return;
    }
    if (send(encodeResize(wantGrid.cols, wantGrid.rows))) {
      sentGrid = wantGrid;
      lastResizeAt = clock.now();
    }
  }

  // ---- input ----

  function drainInput(): void {
    inputTimer = null;
    const now = clock.now();
    inputTokens = Math.min(
      INPUT_BURST_BYTES,
      inputTokens + ((now - inputTokensAt) * INPUT_BYTES_PER_SECOND) / 1000,
    );
    inputTokensAt = now;
    while (inputQueue.length > 0) {
      const next = inputQueue[0]!;
      if (inputTokens < next.length) {
        const waitMs = Math.ceil(((next.length - inputTokens) * 1000) / INPUT_BYTES_PER_SECOND);
        inputTimer = clock.setTimer(drainInput, Math.max(1, waitMs));
        return;
      }
      if (!send(next)) {
        clearInput();
        return;
      }
      inputQueue.shift();
      inputBytes -= next.length;
      inputTokens -= next.length;
    }
  }

  // ---- the link ----

  function clearRetry(): void {
    retryTimer = clearTimer(retryTimer);
  }

  function end(next: ControllerFailure): void {
    attachSeq += 1;
    clearRetry();
    closeSocket();
    clearInput();
    failure = next;
    phase = "ended";
    paused = false;
    emit();
  }

  function scheduleRetry(baseOverrideMs?: number): void {
    if (disposed || suspended) {
      return;
    }
    if (attempts >= RECONNECT_MAX_ATTEMPTS) {
      phase = lastFailureBusy ? "busy" : "offline";
      paused = false;
      emit();
      return;
    }
    const base = baseOverrideMs ?? RECONNECT_DELAYS_MS[attempts] ?? RECONNECT_TAIL_MS;
    attempts += 1;
    const delay = base * (1 - RECONNECT_JITTER + 2 * RECONNECT_JITTER * clock.random());
    phase = "reconnecting";
    emit();
    clearRetry();
    retryTimer = clock.setTimer(() => {
      retryTimer = null;
      attach();
    }, delay);
  }

  /** The socket went away, or never opened. */
  function onLost(): void {
    attached = false;
    clearInput();
    resizeTimer = clearTimer(resizeTimer);
    ackTimer = clearTimer(ackTimer);
    if (disposed || suspended || pendingExit !== null) {
      return;
    }
    lastFailureBusy = false;
    scheduleRetry();
  }

  /** The daemon sent something that does not fit the stream. The screen can no longer be trusted, so the next attach starts it over. */
  function onProtocolError(): void {
    attachSeq += 1;
    closeSocket();
    dropQueuedOutput();
    hasStream = false;
    onLost();
  }

  function onTicketFailed(err: unknown): void {
    const status = statusOf(err);
    if (status === 401 || status === 403) {
      end({ status, message: messageOf(err, "Sign in again to use the terminal.") });
      return;
    }
    if (status === 404) {
      end({ status, message: "This shell is no longer running." });
      return;
    }
    if (status === 400 || status === 422) {
      end({ status, message: messageOf(err, "The daemon refused this terminal.") });
      return;
    }
    if (status === 409) {
      // why: 409 means another view holds the shell, or the shell was restarted; the drawer lists again to tell which
      lastFailureBusy = true;
      deps.onConflict?.();
      scheduleRetry();
      return;
    }
    lastFailureBusy = false;
    scheduleRetry(status === 429 ? RECONNECT_TAIL_MS : undefined);
  }

  function onControl(text: string): void {
    const msg = parseServerControl(text);
    if (msg === null) {
      return;
    }
    switch (msg.type) {
      case "meta": {
        if (msg.generation !== generation) {
          deps.onConflict?.();
          end({ status: 409, message: "This shell was restarted in another view." });
          return;
        }
        attached = true;
        attempts = 0;
        lastFailureBusy = false;
        if (msg.reset || !hasStream) {
          beginStream(msg.start);
          truncated = msg.truncated || gapPending;
        } else if (msg.start !== written) {
          // why: the daemon resumed somewhere else than the screen stopped, so the bytes between are missing; start clean and say so
          beginStream(msg.start);
          truncated = true;
        } else {
          expected = msg.start;
          truncated = truncated || msg.truncated;
        }
        gapPending = false;
        hasStream = true;
        lastAcked = null;
        replayUntil = msg.next;
        sentGrid = { cols: msg.cols, rows: msg.rows };
        phase = written >= replayUntil ? "live" : "replaying";
        emit();
        flushResize();
        return;
      }
      case "gap":
        // why: output was lost between the daemon and this view; a fresh stream follows, and the screen says history is missing
        gapPending = true;
        truncated = true;
        attached = false;
        dropQueuedOutput();
        emit();
        return;
      case "exit":
        pendingExit = { info: { code: msg.code, signal: msg.signal, reason: msg.reason }, at: msg.next };
        clearInput();
        settleExit();
        return;
      case "resized":
        sentGrid = { cols: msg.cols, rows: msg.rows };
        return;
      case "ping":
        send(encodePong(msg.id));
        return;
      case "pong":
        return;
    }
  }

  function onOutput(data: ArrayBuffer): void {
    if (!attached) {
      // why: before the daemon has said where the stream begins, a byte has no place on the screen
      if (!gapPending) {
        onProtocolError();
      }
      return;
    }
    const frameIn = decodeOutputFrame(data);
    if (frameIn === null || frameIn.start !== expected) {
      onProtocolError();
      return;
    }
    if (frameIn.bytes.length === 0) {
      return;
    }
    queue.push(frameIn.bytes);
    queueBytes += frameIn.bytes.length;
    expected += BigInt(frameIn.bytes.length);
    if (queueBytes > MAX_PENDING_OUTPUT_BYTES) {
      onProtocolError();
      return;
    }
    scheduleFrame();
  }

  function open(seq: number, ticket: string): void {
    try {
      socket = deps.openSocket(id, socketProtocols(ticket), {
        onMessage(data) {
          if (seq !== attachSeq || disposed) {
            return;
          }
          if (typeof data === "string") {
            onControl(data);
          } else if (data instanceof ArrayBuffer) {
            onOutput(data);
          }
        },
        onClose() {
          if (seq !== attachSeq || disposed) {
            return;
          }
          socket = null;
          onLost();
        },
      });
    } catch {
      socket = null;
      onLost();
    }
  }

  function attach(): void {
    if (disposed || suspended) {
      return;
    }
    clearRetry();
    attachSeq += 1;
    const seq = attachSeq;
    closeSocket();
    // why: output that arrived but was not drawn is asked for again, from the last byte the screen confirmed
    dropQueuedOutput();
    const begin = () => {
      if (seq !== attachSeq || disposed) {
        return;
      }
      deps.requestTicket(id, generation, hasStream ? formatOffset(written) : null).then(
        (res) => {
          if (seq === attachSeq && !disposed) {
            open(seq, res.ticket);
          }
        },
        (err: unknown) => {
          if (seq === attachSeq && !disposed) {
            onTicketFailed(err);
          }
        },
      );
    };
    if (writing) {
      // why: the write in flight still moves the confirmed offset, and the resume point must be read after it lands
      runAfterWrite = begin;
    } else {
      begin();
    }
  }

  return {
    start() {
      if (disposed || attachSeq !== 0) {
        return;
      }
      attach();
    },
    sendInput(bytes) {
      if (disposed || phase !== "live" || !attached || pendingExit !== null || bytes.length === 0) {
        return false;
      }
      if (inputBytes + bytes.length > MAX_QUEUED_INPUT_BYTES) {
        return false;
      }
      for (const part of splitInput(bytes)) {
        inputQueue.push(part);
        inputBytes += part.length;
      }
      if (inputTimer === null) {
        drainInput();
      }
      return true;
    },
    resize(cols, rows) {
      if (disposed) {
        return;
      }
      wantGrid = clampGrid(cols, rows);
      flushResize();
    },
    setTypingHold(held) {
      if (disposed || typingHold === held) {
        return;
      }
      typingHold = held;
      if (!held) {
        clearBlocked();
        if (queueBytes > 0) {
          scheduleFrame();
        } else {
          setPaused(false);
        }
      }
    },
    suspend() {
      if (disposed || suspended) {
        return;
      }
      suspended = true;
      if (pendingExit !== null || phase === "ended" || phase === "exited") {
        return;
      }
      attachSeq += 1;
      clearRetry();
      closeSocket();
      clearInput();
      dropQueuedOutput();
      ackTimer = clearTimer(ackTimer);
      resizeTimer = clearTimer(resizeTimer);
      runAfterWrite = null;
      if (phase !== "offline" && phase !== "busy") {
        phase = "suspended";
      }
      paused = false;
      emit();
    },
    resume() {
      if (disposed || !suspended) {
        return;
      }
      suspended = false;
      if (phase !== "suspended") {
        return;
      }
      attempts = 0;
      phase = hasStream ? "reconnecting" : "connecting";
      emit();
      attach();
    },
    reconnect() {
      if (disposed || suspended || (phase !== "offline" && phase !== "busy")) {
        return;
      }
      attempts = 0;
      lastFailureBusy = false;
      phase = "reconnecting";
      emit();
      attach();
    },
    dispose() {
      if (disposed) {
        return;
      }
      disposed = true;
      attachSeq += 1;
      clearRetry();
      closeSocket();
      clearInput();
      dropQueuedOutput();
      ackTimer = clearTimer(ackTimer);
      resizeTimer = clearTimer(resizeTimer);
      runAfterWrite = null;
    },
    get status() {
      return lastStatus;
    },
    get written() {
      return written;
    },
    get pendingBytes() {
      return queueBytes;
    },
  };
}
