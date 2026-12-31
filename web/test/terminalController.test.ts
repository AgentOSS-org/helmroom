import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  ACK_MIN_INTERVAL_MS,
  CHAT_TYPING_HOLD_MS,
  FRAME_BATCH_BYTES,
  INPUT_BURST_BYTES,
  INPUT_BYTES_PER_SECOND,
  MAX_PENDING_OUTPUT_BYTES,
  MAX_QUEUED_INPUT_BYTES,
  PAUSE_NOTICE_MS,
  RECONNECT_DELAYS_MS,
  RECONNECT_JITTER,
  RECONNECT_MAX_ATTEMPTS,
  RECONNECT_TAIL_MS,
  RESIZE_MIN_INTERVAL_MS,
  STARVATION_RELEASE_MS,
  TYPING_BATCH_BYTES,
  createTerminalController,
  type ControllerClock,
  type ControllerStatus,
  type SocketHandlers,
} from "../src/terminal/terminalController";
import { MAX_INPUT_FRAME_BYTES } from "../src/terminal/terminalProtocol";

/** A clock, a timer queue and a frame queue the test moves by hand. */
function fakeClock() {
  let nowMs = 50_000;
  let nextId = 1;
  let randomValue = 0.5;
  const timers = new Map<number, { readonly at: number; readonly run: () => void }>();
  const frames = new Map<number, () => void>();
  const waits: number[] = [];
  const clock: ControllerClock = {
    now: () => nowMs,
    setTimer(run, ms) {
      const id = nextId;
      nextId += 1;
      timers.set(id, { at: nowMs + ms, run });
      waits.push(ms);
      return id;
    },
    clearTimer(handle) {
      timers.delete(handle as number);
    },
    requestFrame(run) {
      const id = nextId;
      nextId += 1;
      frames.set(id, run);
      return id;
    },
    cancelFrame(handle) {
      frames.delete(handle as number);
    },
    random: () => randomValue,
  };
  return {
    clock,
    /** Every wait a timer was started with, in order. */
    waits,
    now: () => nowMs,
    /** Moves time forward, firing each timer as it comes due. */
    advance(ms: number): void {
      const end = nowMs + ms;
      for (;;) {
        const due = [...timers.entries()].filter(([, t]) => t.at <= end).sort((a, b) => a[1].at - b[1].at)[0];
        if (!due) {
          break;
        }
        timers.delete(due[0]);
        nowMs = Math.max(nowMs, due[1].at);
        due[1].run();
      }
      nowMs = end;
    },
    /** Runs what was waiting for the next frame, where a browser would paint. Returns how many callbacks ran. */
    frame(): number {
      const due = [...frames.values()];
      frames.clear();
      for (const run of due) {
        run();
      }
      return due.length;
    },
    /** Timers started and neither fired nor cleared. */
    get timers(): number {
      return timers.size;
    },
    /** Frames asked for and neither run nor cancelled. */
    get frames(): number {
      return frames.size;
    },
    setRandom(value: number): void {
      randomValue = value;
    },
  };
}

/** Stands in for the emulator: keeps what it was given, and finishes a write only when the test says so. */
function fakeScreen() {
  const writes: Uint8Array[] = [];
  const unfinished: (() => void)[] = [];
  const log: string[] = [];
  let resets = 0;
  return {
    sink: {
      write(bytes: Uint8Array, done: () => void): void {
        writes.push(bytes.slice());
        unfinished.push(done);
        log.push(`write ${bytes.length}`);
      },
      reset(): void {
        resets += 1;
        log.push("reset");
      },
    },
    /** Every batch handed to the emulator, in order. */
    writes,
    /** Writes and resets, in the order they happened. */
    log,
    get resets(): number {
      return resets;
    },
    /** Writes the emulator has been handed and has not confirmed. */
    get inFlight(): number {
      return unfinished.length;
    },
    /** Confirms the oldest unconfirmed write, as the emulator does once the bytes are on its screen. */
    finish(): void {
      const done = unfinished.shift();
      assert.ok(done, "no write is in flight");
      done();
    },
  };
}

interface Sent {
  /** The clock's reading when the controller sent this. */
  readonly at: number;
  readonly data: string | Uint8Array;
}

/** One socket the controller opened. */
interface FakeSocket {
  readonly terminalId: string;
  readonly protocols: readonly string[];
  readonly handlers: SocketHandlers;
  readonly sent: Sent[];
  closes: number;
  /** True makes `send` throw, as a socket that is closing does. */
  broken: boolean;
}

interface Control {
  readonly type: string;
  readonly next?: string;
  readonly cols?: number;
  readonly rows?: number;
  readonly id?: number;
}

/** The text messages a socket was sent, as written. */
function textOf(socket: FakeSocket): string[] {
  return socket.sent.map((s) => s.data).filter((d): d is string => typeof d === "string");
}

function controlsOf(socket: FakeSocket): Control[] {
  return textOf(socket).map((text) => JSON.parse(text) as Control);
}

/** The offsets a socket was told have been drawn, in order. */
function acksOf(socket: FakeSocket): string[] {
  return controlsOf(socket)
    .filter((c) => c.type === "ack")
    .map((c) => c.next ?? "");
}

/** The screen sizes a socket was sent, in order. */
function resizesOf(socket: FakeSocket): [number, number][] {
  return controlsOf(socket)
    .filter((c) => c.type === "resize")
    .map((c) => [c.cols ?? 0, c.rows ?? 0]);
}

/** The input messages a socket was sent, in order. */
function inputOf(socket: FakeSocket): Uint8Array[] {
  return socket.sent.map((s) => s.data).filter((d): d is Uint8Array => typeof d !== "string");
}

function joined(parts: readonly Uint8Array[]): Buffer {
  return Buffer.concat(parts);
}

/** Bytes that differ from place to place, so a dropped, repeated or reordered run shows. */
function bytes(length: number, seed = 0): Uint8Array {
  const out = new Uint8Array(length);
  for (let i = 0; i < length; i += 1) {
    out[i] = (seed * 53 + i * 7 + (i >> 8)) % 251;
  }
  return out;
}

/** One output message as the daemon frames it: the offset of its first byte in eight bytes, big end first, then the bytes. */
function output(start: bigint, payload: Uint8Array): ArrayBuffer {
  const message = new Uint8Array(8 + payload.length);
  for (let i = 0; i < 8; i += 1) {
    message[i] = Number((start >> BigInt(8 * (7 - i))) & 0xffn);
  }
  message.set(payload, 8);
  return message.buffer;
}

/** The daemon's first message on a socket. By default a fresh shell that has printed nothing. */
function meta(over: Readonly<Record<string, unknown>> = {}): string {
  return JSON.stringify({
    type: "meta",
    generation: "g-1",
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

const EXIT_CLEAN = '{"type":"exit","code":0,"signal":null,"reason":"process","next":"3000"}';
const GAP = '{"type":"gap","first":"16384","next":"1064960"}';
const KEY = Uint8Array.of(0x6c, 0x73, 0x0d);

/** Lets promise callbacks run, as they do before the browser handles its next event. */
function flush(): Promise<void> {
  return new Promise((resolve) => setImmediate(resolve));
}

/** A ticket request the daemon refuses with an HTTP status. */
function refused(status: number, message = "Refused."): () => Promise<{ ticket: string }> {
  return () => Promise.reject(Object.assign(new Error(message), { status }));
}

function last<T>(items: readonly T[]): T {
  const item = items[items.length - 1];
  assert.ok(item !== undefined, "nothing there yet");
  return item;
}

/** A controller for one shell, with a daemon, a clock and a screen the test drives by hand. */
function setup(options: { readonly typingBurst?: () => boolean } = {}) {
  const time = fakeClock();
  const screen = fakeScreen();
  const statuses: ControllerStatus[] = [];
  const ticketCalls: { id: string; generation: string; resume: string | null }[] = [];
  /** What the next ticket requests get, first in line first. With nothing in line a request is granted. */
  const ticketPlans: (() => Promise<{ ticket: string }>)[] = [];
  const sockets: FakeSocket[] = [];
  const state = { conflicts: 0, refuseSockets: false, whenConflict: null as (() => void) | null };

  const controller = createTerminalController({
    session: { id: "t-1", generation: "g-1" },
    requestTicket(id, generation, resume) {
      ticketCalls.push({ id, generation, resume });
      const plan = ticketPlans.shift();
      return plan ? plan() : Promise.resolve({ ticket: `ticket-${ticketCalls.length}` });
    },
    openSocket(terminalId, protocols, handlers) {
      if (state.refuseSockets) {
        throw new Error("The socket could not be opened.");
      }
      const socket: FakeSocket = { terminalId, protocols, handlers, sent: [], closes: 0, broken: false };
      sockets.push(socket);
      return {
        send(data) {
          if (socket.broken) {
            throw new Error("The socket is closing.");
          }
          socket.sent.push({ at: time.now(), data: typeof data === "string" ? data : data.slice() });
        },
        close() {
          socket.closes += 1;
        },
      };
    },
    sink: screen.sink,
    onStatus: (status) => statuses.push(status),
    onConflict: () => {
      state.conflicts += 1;
      state.whenConflict?.();
    },
    ...(options.typingBurst ? { typingBurst: options.typingBurst } : {}),
    clock: time.clock,
  });

  return {
    controller,
    time,
    screen,
    statuses,
    ticketCalls,
    ticketPlans,
    sockets,
    state,
    /** The phases the drawer was told of, in order. */
    phases: () => statuses.map((s) => s.phase),
    /** Starts the view and plays the daemon's part up to its first message. */
    async open(over: Readonly<Record<string, unknown>> = {}): Promise<FakeSocket> {
      controller.start();
      await flush();
      const socket = last(sockets);
      socket.handlers.onMessage(meta(over));
      return socket;
    },
    /** Waits for the socket of a new try and plays the daemon's first message on it. */
    async reattach(over: Readonly<Record<string, unknown>> = {}): Promise<FakeSocket> {
      await flush();
      const socket = last(sockets);
      socket.handlers.onMessage(meta({ reset: false, ...over }));
      return socket;
    },
    /** Delivers output from the daemon. */
    feed(socket: FakeSocket, start: bigint, payload: Uint8Array): void {
      socket.handlers.onMessage(output(start, payload));
    },
    /** One frame: the controller hands the emulator a batch, and the emulator finishes drawing it. */
    draw(): void {
      time.frame();
      if (screen.inFlight > 0) {
        screen.finish();
      }
    },
  };
}

/** Loses socket after socket until the controller stops trying. */
async function giveUp(h: ReturnType<typeof setup>): Promise<void> {
  last(h.sockets).handlers.onClose();
  for (let attempt = 0; attempt < RECONNECT_MAX_ATTEMPTS; attempt += 1) {
    h.time.advance(RECONNECT_TAIL_MS * 2);
    await flush();
    last(h.sockets).handlers.onClose();
  }
}

describe("the controller's fixed numbers", () => {
  it("are the ones the daemon's limits were agreed with", () => {
    assert.equal(FRAME_BATCH_BYTES, 16 * 1024);
    assert.equal(RESIZE_MIN_INTERVAL_MS, 100);
    assert.equal(CHAT_TYPING_HOLD_MS, 100);
    assert.deepEqual([...RECONNECT_DELAYS_MS], [250, 1000, 2000, 5000]);
    // the daemon allows 30 control messages a second; confirmations and sizes together stay under that
    assert.ok(1000 / ACK_MIN_INTERVAL_MS + 1000 / RESIZE_MIN_INTERVAL_MS < 30);
    // the daemon allows a 64 KiB burst of input and 128 KiB a second
    assert.ok(INPUT_BURST_BYTES <= 64 * 1024);
    assert.ok(INPUT_BYTES_PER_SECOND <= 128 * 1024);
    // the daemon drops a view that confirms nothing for 15 seconds
    assert.ok(STARVATION_RELEASE_MS < 15_000);
    assert.ok(TYPING_BATCH_BYTES < FRAME_BATCH_BYTES);
  });
});

describe("attaching to a shell", () => {
  it("costs nothing until it is started", () => {
    const h = setup();
    assert.equal(h.ticketCalls.length, 0);
    assert.equal(h.sockets.length, 0);
    assert.equal(h.time.timers, 0);
    assert.equal(h.time.frames, 0);
    assert.equal(h.controller.status.phase, "connecting");
  });

  it("asks for a ticket, then opens the socket with the protocol and that ticket", async () => {
    const h = setup();
    h.controller.start();
    assert.deepEqual(h.ticketCalls, [{ id: "t-1", generation: "g-1", resume: null }]);
    assert.equal(h.sockets.length, 0, "no socket before the ticket is back");
    await flush();
    assert.equal(h.sockets.length, 1);
    assert.equal(last(h.sockets).terminalId, "t-1");
    assert.deepEqual(last(h.sockets).protocols, ["helmroom.pty.v1", "ticket.ticket-1"]);
    assert.equal(h.controller.status.phase, "connecting");
  });

  it("starts once", async () => {
    const h = setup();
    h.controller.start();
    h.controller.start();
    await flush();
    h.controller.start();
    await flush();
    assert.equal(h.ticketCalls.length, 1);
    assert.equal(h.sockets.length, 1);
  });

  it("sends nothing before the daemon has said where the stream begins", async () => {
    const h = setup();
    h.controller.start();
    await flush();
    assert.equal(h.controller.sendInput(KEY), false);
    h.controller.resize(100, 30);
    h.time.advance(1000);
    assert.deepEqual(last(h.sockets).sent, []);
  });

  it("is live at once when the shell has printed nothing yet", async () => {
    const h = setup();
    const socket = await h.open();
    assert.equal(h.controller.status.phase, "live");
    assert.deepEqual(h.phases(), ["live"]);
    assert.deepEqual(socket.sent, []);
    assert.equal(h.controller.written, 0n);
  });

  it("begins counting where the daemon says the stream begins", async () => {
    const h = setup();
    await h.open({ first: "4096", start: "4096", next: "4096", truncated: true });
    assert.equal(h.controller.written, 4096n);
    assert.equal(h.controller.status.truncated, true);
    assert.equal(h.controller.status.phase, "live");
  });

  it("ends, and tells the drawer, when the daemon answers for another generation of the shell", async () => {
    const h = setup();
    h.controller.start();
    await flush();
    const socket = last(h.sockets);
    socket.handlers.onMessage(meta({ generation: "g-2" }));
    assert.equal(h.state.conflicts, 1);
    assert.equal(h.controller.status.phase, "ended");
    assert.equal(h.controller.status.failure?.status, 409);
    assert.equal(socket.closes, 1);
    // nothing from the other generation reaches the screen, and nothing is tried again
    socket.handlers.onMessage(output(0n, bytes(10)));
    h.time.frame();
    h.time.advance(600_000);
    await flush();
    assert.equal(h.screen.writes.length, 0);
    assert.equal(h.ticketCalls.length, 1);
    assert.equal(h.time.timers, 0);
  });

  it("ignores messages it cannot read without dropping the link", async () => {
    const h = setup();
    const socket = await h.open();
    for (const text of ["", "not json", "[]", "null", '{"type":"title","text":"x"}', '{"type":"meta"}']) {
      socket.handlers.onMessage(text);
    }
    assert.equal(socket.closes, 0);
    assert.equal(h.controller.status.phase, "live");
    assert.deepEqual(socket.sent, []);
  });
});

describe("replaying what the shell printed before the view opened", () => {
  it("sends no keys until the emulator has drawn up to where the shell had got to", async () => {
    const h = setup();
    const socket = await h.open({ next: "20000" });
    assert.equal(h.controller.status.phase, "replaying");
    assert.equal(h.controller.sendInput(KEY), false);

    h.feed(socket, 0n, bytes(16384, 1));
    h.feed(socket, 16384n, bytes(3616, 2));
    h.time.frame();
    assert.equal(h.controller.sendInput(KEY), false, "the first batch is with the emulator, not drawn");
    h.screen.finish();
    assert.equal(h.controller.status.phase, "replaying");
    assert.equal(h.controller.sendInput(KEY), false);

    h.time.frame();
    // why: every byte is now with the emulator, but replay ends when its write callback says so, not before
    assert.equal(h.controller.status.phase, "replaying");
    assert.equal(h.controller.sendInput(KEY), false);
    assert.deepEqual(inputOf(socket), []);

    h.screen.finish();
    assert.equal(h.controller.status.phase, "live");
    assert.equal(h.controller.sendInput(KEY), true);
    assert.deepEqual(
      inputOf(socket).map((b) => [...b]),
      [[...KEY]],
    );
    assert.deepEqual(h.phases(), ["replaying", "live"]);
  });

  it("does not send later the keys it refused during replay", async () => {
    const h = setup();
    const socket = await h.open({ next: "100" });
    assert.equal(h.controller.sendInput(KEY), false);
    h.feed(socket, 0n, bytes(100));
    h.draw();
    h.time.advance(5000);
    assert.equal(h.controller.status.phase, "live");
    assert.deepEqual(inputOf(socket), []);
  });

  it("goes live only at the mark, however the replay is cut into messages", async () => {
    const h = setup();
    const socket = await h.open({ next: "300" });
    for (let i = 0; i < 3; i += 1) {
      assert.equal(h.controller.status.phase, "replaying");
      h.feed(socket, BigInt(i * 100), bytes(100, i));
      h.draw();
    }
    assert.equal(h.controller.status.phase, "live");
  });
});

describe("drawing output", () => {
  it("draws nothing when output arrives, only in the next frame", async () => {
    const h = setup();
    const socket = await h.open();
    for (let i = 0; i < 3; i += 1) {
      h.feed(socket, BigInt(i * 100), bytes(100, i));
    }
    assert.equal(h.screen.writes.length, 0);
    assert.equal(h.time.frames, 1, "one frame for three messages");
    h.time.frame();
    assert.equal(h.screen.writes.length, 1);
  });

  it("joins small messages into one write, in the order they came", async () => {
    const h = setup();
    const socket = await h.open();
    const parts = Array.from({ length: 10 }, (_, i) => bytes(100, i));
    parts.forEach((part, i) => h.feed(socket, BigInt(i * 100), part));
    h.draw();
    assert.equal(h.screen.writes.length, 1);
    assert.ok(joined(h.screen.writes).equals(joined(parts)));
    assert.equal(h.time.frames, 0, "nothing left to draw, so no frame is asked for");
  });

  it("writes at most 16 KiB in a frame, and waits for the emulator before the next", async () => {
    const h = setup();
    const socket = await h.open();
    const parts = Array.from({ length: 3 }, (_, i) => bytes(16384, i));
    parts.forEach((part, i) => h.feed(socket, BigInt(i * 16384), part));

    h.time.frame();
    assert.deepEqual(
      h.screen.writes.map((w) => w.length),
      [16384],
    );
    assert.equal(h.time.frames, 0, "no frame while the emulator is still drawing");
    h.screen.finish();
    assert.equal(h.time.frames, 1);

    h.draw();
    h.draw();
    assert.deepEqual(
      h.screen.writes.map((w) => w.length),
      [16384, 16384, 16384],
    );
    assert.ok(joined(h.screen.writes).equals(joined(parts)));
    assert.equal(h.time.frames, 0);
  });

  it("cuts a batch at 16 KiB even in the middle of a message, losing nothing", async () => {
    const h = setup();
    const socket = await h.open();
    const parts = [bytes(10000, 1), bytes(10000, 2), bytes(30000, 3)];
    h.feed(socket, 0n, parts[0]!);
    h.feed(socket, 10000n, parts[1]!);
    h.feed(socket, 20000n, parts[2]!);
    while (h.time.frames > 0) {
      h.draw();
    }
    assert.deepEqual(
      h.screen.writes.map((w) => w.length),
      [16384, 16384, 16384, 848],
    );
    assert.ok(h.screen.writes.every((w) => w.length <= FRAME_BATCH_BYTES));
    assert.ok(joined(h.screen.writes).equals(joined(parts)));
  });

  it("never has two writes with the emulator at once", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(100, 1));
    h.time.frame();
    h.feed(socket, 100n, bytes(100, 2));
    assert.equal(h.time.frames, 1);
    h.time.frame();
    assert.equal(h.screen.writes.length, 1, "the frame found the emulator busy and drew nothing");
    assert.equal(h.screen.inFlight, 1);
    h.screen.finish();
    h.draw();
    assert.equal(h.screen.writes.length, 2);
    assert.ok(joined(h.screen.writes).equals(joined([bytes(100, 1), bytes(100, 2)])));
  });

  it("draws 4 KiB at a time while the user is typing anywhere on the page", async () => {
    let typing = true;
    const h = setup({ typingBurst: () => typing });
    const socket = await h.open();
    h.feed(socket, 0n, bytes(10000));
    h.draw();
    assert.deepEqual(
      h.screen.writes.map((w) => w.length),
      [TYPING_BATCH_BYTES],
    );
    typing = false;
    h.draw();
    assert.deepEqual(
      h.screen.writes.map((w) => w.length),
      [4096, 5904],
    );
  });

  it("asks for no frame and holds no timer once everything is drawn and confirmed", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(5000));
    h.draw();
    h.time.advance(1000);
    assert.equal(h.time.frames, 0);
    assert.equal(h.time.timers, 0);
  });

  it("skips a message with an offset and no bytes", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, new Uint8Array(0));
    assert.equal(h.time.frames, 0);
    assert.equal(socket.closes, 0);
    h.feed(socket, 0n, bytes(10));
    h.draw();
    assert.equal(h.controller.written, 10n);
  });
});

describe("confirming output to the daemon", () => {
  it("confirms only what the emulator has finished drawing", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(5000));
    assert.deepEqual(acksOf(socket), [], "arrived is not drawn");
    h.time.frame();
    assert.deepEqual(acksOf(socket), [], "handed to the emulator is not drawn");
    assert.equal(h.controller.written, 0n);
    h.screen.finish();
    assert.deepEqual(textOf(socket), ['{"type":"ack","next":"5000"}']);
    assert.equal(h.controller.written, 5000n);
  });

  it("gives the offset in the stream, exact past 2^53, not a count of bytes", async () => {
    const h = setup();
    const socket = await h.open({ first: "0", start: "9007199254740993", next: "9007199254740993" });
    h.feed(socket, 9007199254740993n, bytes(7));
    h.draw();
    assert.deepEqual(textOf(socket), ['{"type":"ack","next":"9007199254741000"}']);
  });

  it("confirms at most once per interval, and always the last offset", async () => {
    const h = setup();
    const socket = await h.open();
    for (let i = 0; i < 4; i += 1) {
      h.feed(socket, BigInt(i * 16384), bytes(16384, i));
    }
    h.draw();
    assert.deepEqual(acksOf(socket), ["16384"], "the first goes at once");
    for (let i = 0; i < 3; i += 1) {
      h.time.advance(16);
      h.draw();
    }
    assert.equal(h.controller.written, 65536n);
    assert.deepEqual(acksOf(socket), ["16384"], "48 ms on, the interval is not over");
    h.time.advance(ACK_MIN_INTERVAL_MS - 48 - 1);
    assert.deepEqual(acksOf(socket), ["16384"]);
    h.time.advance(1);
    assert.deepEqual(acksOf(socket), ["16384", "65536"]);
    h.time.advance(10_000);
    assert.deepEqual(acksOf(socket), ["16384", "65536"], "nothing new, nothing sent");
    assert.equal(h.time.timers, 0);
  });

  it("keeps a steady stream under the daemon's allowance, with offsets that only grow", async () => {
    const h = setup();
    const socket = await h.open();
    let offset = 0n;
    for (let i = 0; i < 125; i += 1) {
      h.feed(socket, offset, bytes(1000, i));
      offset += 1000n;
      h.draw();
      h.time.advance(16);
    }
    h.time.advance(ACK_MIN_INTERVAL_MS);
    const acks = acksOf(socket).map((next) => BigInt(next));
    // 125 frames of 16 ms are two seconds
    assert.ok(acks.length <= Math.ceil(2000 / ACK_MIN_INTERVAL_MS) + 1, `${acks.length} confirmations`);
    assert.ok(acks.length >= Math.floor(2000 / ACK_MIN_INTERVAL_MS) - 2, `${acks.length} confirmations`);
    assert.ok(acks.every((next, i) => i === 0 || next > acks[i - 1]!));
    assert.equal(last(acks), 125000n);
    const times = socket.sent.filter((s) => typeof s.data === "string").map((s) => s.at);
    assert.ok(times.every((at, i) => i === 0 || at - times[i - 1]! >= ACK_MIN_INTERVAL_MS));
  });

  it("does not confirm while the emulator is behind, which is what holds the daemon back", async () => {
    const h = setup();
    const socket = await h.open();
    for (let i = 0; i < 8; i += 1) {
      h.feed(socket, BigInt(i * 16384), bytes(16384, i));
    }
    h.time.frame();
    for (let i = 0; i < 100; i += 1) {
      h.time.advance(100);
      h.time.frame();
    }
    assert.equal(h.screen.writes.length, 1, "one write is with the emulator and no other was started");
    assert.deepEqual(acksOf(socket), []);
    assert.equal(h.controller.written, 0n);
    assert.equal(h.controller.pendingBytes, 7 * 16384);
  });
});

describe("output that has arrived and is not drawn", () => {
  it("is counted until it is handed to the emulator", async () => {
    const h = setup();
    const socket = await h.open();
    assert.equal(h.controller.pendingBytes, 0);
    for (let i = 0; i < 3; i += 1) {
      h.feed(socket, BigInt(i * 16384), bytes(16384, i));
    }
    assert.equal(h.controller.pendingBytes, 49152);
    h.time.frame();
    assert.equal(h.controller.pendingBytes, 32768);
    h.screen.finish();
    h.draw();
    h.draw();
    assert.equal(h.controller.pendingBytes, 0);
    assert.equal(h.controller.written, 49152n);
  });

  it("starts the view over when the daemon has sent far more than it may", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(100));
    h.draw();
    let offset = 100n;
    while (h.controller.pendingBytes + 16384 <= MAX_PENDING_OUTPUT_BYTES) {
      h.feed(socket, offset, bytes(16384));
      offset += 16384n;
    }
    assert.equal(socket.closes, 0);
    assert.equal(h.controller.status.phase, "live");

    h.feed(socket, offset, bytes(16384));
    assert.equal(socket.closes, 1);
    assert.equal(h.controller.pendingBytes, 0);
    assert.equal(h.time.frames, 0);
    assert.equal(h.controller.status.phase, "reconnecting");

    h.time.advance(RECONNECT_DELAYS_MS[0]!);
    await flush();
    // why: the screen can no longer be trusted, so the next view starts from what the daemon holds, not from an offset
    assert.equal(last(h.ticketCalls).resume, null);
  });

  it("is refused when it does not continue where the last message ended", async () => {
    for (const wrongStart of [150n, 50n, 0n]) {
      const h = setup();
      const socket = await h.open();
      h.feed(socket, 0n, bytes(100));
      h.feed(socket, wrongStart, bytes(100));
      assert.equal(socket.closes, 1, `start ${wrongStart}`);
      assert.equal(h.controller.status.phase, "reconnecting");
      h.time.frame();
      assert.equal(h.screen.writes.length, 0, "bytes around a hole are not stitched together");
      h.time.advance(RECONNECT_DELAYS_MS[0]!);
      await flush();
      assert.equal(last(h.ticketCalls).resume, null);
    }
  });

  it("is refused when the message is too short to say where it belongs", async () => {
    const h = setup();
    const socket = await h.open();
    socket.handlers.onMessage(new Uint8Array(7).buffer);
    assert.equal(socket.closes, 1);
    assert.equal(h.controller.status.phase, "reconnecting");
  });

  it("is refused when it comes before the daemon has said where the stream begins", async () => {
    const h = setup();
    h.controller.start();
    await flush();
    const socket = last(h.sockets);
    h.feed(socket, 0n, bytes(100));
    assert.equal(socket.closes, 1);
    assert.equal(h.controller.status.phase, "reconnecting");
    h.time.frame();
    assert.equal(h.screen.writes.length, 0);
  });
});

describe("a gap in the stream", () => {
  it("says history is missing, throws away what was waiting, and starts the screen clean", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(3000, 1));
    h.draw();
    h.time.advance(1000);
    h.feed(socket, 3000n, bytes(2000, 2));
    const resets = h.screen.resets;
    const writes = h.screen.writes.length;

    socket.handlers.onMessage(GAP);
    assert.equal(h.controller.status.truncated, true);
    assert.equal(last(h.statuses).truncated, true, "the drawer was told");
    assert.equal(h.controller.pendingBytes, 0);
    assert.equal(h.time.frames, 0);
    assert.equal(h.controller.sendInput(KEY), false, "keys have nowhere to go until the stream begins again");

    // a straggler from before the gap neither reaches the screen nor breaks the link
    h.feed(socket, 5000n, bytes(500, 3));
    h.time.frame();
    assert.equal(socket.closes, 0);
    assert.equal(h.screen.writes.length, writes);

    socket.handlers.onMessage(meta({ first: "16384", next: "17384", start: "16384", reset: true, truncated: false }));
    assert.equal(h.screen.resets, resets + 1);
    assert.equal(h.controller.written, 16384n);
    assert.equal(h.controller.status.phase, "replaying");
    // why: this meta does not say truncated itself, yet the screen is missing everything before the gap
    assert.equal(h.controller.status.truncated, true);

    h.feed(socket, 16384n, bytes(1000, 4));
    h.draw();
    assert.deepEqual(h.screen.log.slice(-2), ["reset", "write 1000"]);
    assert.ok(joined([last(h.screen.writes)]).equals(bytes(1000, 4)));
    assert.equal(last(acksOf(socket)), "17384");
    assert.equal(h.controller.status.phase, "live");
    assert.equal(h.controller.sendInput(KEY), true);
  });

  it("clears the screen only after a write still with the emulator has landed, and does not count that write", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(3000));
    h.time.frame();
    const resets = h.screen.resets;

    socket.handlers.onMessage(GAP);
    socket.handlers.onMessage(meta({ first: "16384", next: "16384", start: "16384", reset: true }));
    // why: the emulator draws writes in order, so clearing now would let the old bytes land on the cleared screen
    assert.equal(h.screen.resets, resets);
    assert.equal(h.controller.written, 16384n);

    h.screen.finish();
    assert.equal(h.screen.resets, resets + 1);
    assert.deepEqual(h.screen.log.slice(-2), ["write 3000", "reset"]);
    assert.equal(h.controller.written, 16384n, "bytes from before the gap are not counted into the new stream");
    assert.deepEqual(acksOf(socket), [], "and are not confirmed");
  });

  it("keeps saying history is missing when the link drops before the stream begins again", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(100));
    h.draw();
    socket.handlers.onMessage(GAP);
    socket.handlers.onClose();
    h.time.advance(RECONNECT_DELAYS_MS[0]!);
    await h.reattach({ first: "16384", next: "16384", start: "16384", reset: true });
    assert.equal(h.controller.status.truncated, true);
    assert.equal(h.controller.status.phase, "live");
  });
});

describe("the shell exiting", () => {
  it("shows only after the last output has been drawn", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(3000));
    socket.handlers.onMessage(EXIT_CLEAN);
    assert.equal(h.controller.status.phase, "live");
    assert.equal(h.controller.status.exit, null);
    h.time.frame();
    assert.equal(h.controller.status.exit, null, "the last bytes are with the emulator, not drawn");
    h.screen.finish();
    assert.equal(h.controller.status.phase, "exited");
    assert.deepEqual(h.controller.status.exit, { code: 0, signal: null, reason: "process" });
    assert.equal(last(h.statuses), h.controller.status);
    assert.deepEqual(h.phases(), ["live", "exited"]);
  });

  it("waits through every frame the last output takes", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(16384));
    h.feed(socket, 16384n, bytes(16384));
    h.feed(socket, 32768n, bytes(100));
    socket.handlers.onMessage('{"type":"exit","code":1,"signal":null,"reason":"process","next":"32868"}');
    h.draw();
    assert.equal(h.controller.status.exit, null);
    h.draw();
    assert.equal(h.controller.status.exit, null);
    h.draw();
    assert.deepEqual(h.controller.status.exit, { code: 1, signal: null, reason: "process" });
    assert.equal(h.controller.written, 32868n);
  });

  it("shows at once when nothing is left to draw", async () => {
    const h = setup();
    const socket = await h.open();
    socket.handlers.onMessage('{"type":"exit","code":0,"signal":null,"reason":"process","next":"0"}');
    assert.equal(h.controller.status.phase, "exited");
    assert.deepEqual(h.controller.status.exit, { code: 0, signal: null, reason: "process" });
  });

  it("carries the signal and why the shell ended", async () => {
    const killed = setup();
    (await killed.open()).handlers.onMessage('{"type":"exit","code":null,"signal":"SIGKILL","reason":"killed","next":"0"}');
    assert.deepEqual(killed.controller.status.exit, { code: null, signal: "SIGKILL", reason: "killed" });

    const stopped = setup();
    (await stopped.open()).handlers.onMessage('{"type":"exit","code":null,"signal":null,"reason":"shutdown","next":"0"}');
    assert.deepEqual(stopped.controller.status.exit, { code: null, signal: null, reason: "shutdown" });
    assert.equal(stopped.controller.status.phase, "exited");
  });

  it("takes no more keys and sends no more sizes", async () => {
    const h = setup();
    const socket = await h.open();
    socket.handlers.onMessage(EXIT_CLEAN);
    assert.equal(h.controller.sendInput(KEY), false);
    h.controller.resize(120, 40);
    h.time.advance(1000);
    assert.deepEqual(socket.sent, []);
  });

  it("is not followed by a new try when the daemon closes the socket", async () => {
    const h = setup();
    const socket = await h.open();
    socket.handlers.onMessage(EXIT_CLEAN);
    socket.handlers.onClose();
    assert.equal(h.controller.status.phase, "exited");
    assert.equal(h.time.timers, 0);
    h.time.advance(600_000);
    await flush();
    assert.equal(h.ticketCalls.length, 1);
    assert.equal(h.controller.status.phase, "exited");
  });

  it("still draws the last output when the socket closes before the emulator got to it", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(3000, 5));
    socket.handlers.onMessage(EXIT_CLEAN);
    socket.handlers.onClose();
    assert.equal(h.controller.status.exit, null);
    h.draw();
    assert.ok(joined(h.screen.writes).equals(bytes(3000, 5)));
    assert.equal(h.controller.status.phase, "exited");
    h.time.advance(600_000);
    await flush();
    assert.equal(h.ticketCalls.length, 1);
    assert.equal(h.time.timers, 0);
  });
});

describe("a ping from the daemon", () => {
  it("is answered with a pong of the same id", async () => {
    const h = setup();
    const socket = await h.open();
    socket.handlers.onMessage('{"type":"ping","id":7}');
    assert.deepEqual(textOf(socket), ['{"type":"pong","id":7}']);
    socket.handlers.onMessage('{"type":"ping","id":8}');
    assert.deepEqual(textOf(socket), ['{"type":"pong","id":7}', '{"type":"pong","id":8}']);
  });

  it("is the only thing answered: a pong is not", async () => {
    const h = setup();
    const socket = await h.open();
    socket.handlers.onMessage('{"type":"pong","id":7}');
    assert.deepEqual(socket.sent, []);
  });

  it("is answered during replay and while output is held for typing", async () => {
    const h = setup();
    const socket = await h.open({ next: "5000" });
    h.controller.setTypingHold(true);
    h.feed(socket, 0n, bytes(5000));
    h.time.frame();
    socket.handlers.onMessage('{"type":"ping","id":3}');
    assert.deepEqual(textOf(socket), ['{"type":"pong","id":3}']);
  });
});

describe("the size of the screen", () => {
  it("is sent as soon as the view is attached, when the shell has another", async () => {
    const h = setup();
    h.controller.resize(100, 30);
    h.controller.start();
    await flush();
    const socket = last(h.sockets);
    assert.deepEqual(socket.sent, []);
    socket.handlers.onMessage(meta({ cols: 80, rows: 24 }));
    assert.deepEqual(textOf(socket), ['{"type":"resize","cols":100,"rows":30}']);
  });

  it("is not sent when the shell already has it", async () => {
    const h = setup();
    h.controller.resize(80, 24);
    const socket = await h.open({ cols: 80, rows: 24 });
    h.controller.resize(80, 24);
    h.time.advance(1000);
    assert.deepEqual(socket.sent, []);
  });

  it("is sent once however often it is repeated", async () => {
    const h = setup();
    const socket = await h.open();
    for (let i = 0; i < 5; i += 1) {
      h.controller.resize(100, 30);
      h.time.advance(150);
    }
    assert.deepEqual(resizesOf(socket), [[100, 30]]);
  });

  it("is sent at most ten times a second, and the last size always goes", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.resize(81, 24);
    h.time.advance(10);
    h.controller.resize(82, 24);
    h.time.advance(10);
    h.controller.resize(83, 24);
    h.time.advance(30);
    h.controller.resize(84, 25);
    assert.deepEqual(resizesOf(socket), [[81, 24]], "the first goes at once, the rest wait");
    h.time.advance(RESIZE_MIN_INTERVAL_MS - 50 - 1);
    assert.deepEqual(resizesOf(socket), [[81, 24]]);
    h.time.advance(1);
    assert.deepEqual(resizesOf(socket), [
      [81, 24],
      [84, 25],
    ]);
    h.time.advance(10_000);
    assert.equal(resizesOf(socket).length, 2);
    assert.equal(h.time.timers, 0);
  });

  it("follows a long drag at ten a second and ends on the size the drag ended on", async () => {
    const h = setup();
    const socket = await h.open();
    for (let i = 0; i < 125; i += 1) {
      h.controller.resize(81 + i, 24 + (i % 40));
      h.time.advance(16);
    }
    h.time.advance(RESIZE_MIN_INTERVAL_MS);
    const sent = resizesOf(socket);
    assert.ok(sent.length <= 2000 / RESIZE_MIN_INTERVAL_MS + 1, `${sent.length} sizes in two seconds`);
    assert.deepEqual(last(sent), [81 + 124, 24 + (124 % 40)]);
    const times = socket.sent.map((s) => s.at);
    assert.ok(times.every((at, i) => i === 0 || at - times[i - 1]! >= RESIZE_MIN_INTERVAL_MS));
  });

  it("sends nothing more when a drag ends on the size the shell already has", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.resize(120, 40);
    h.time.advance(10);
    h.controller.resize(121, 40);
    h.time.advance(10);
    h.controller.resize(120, 40);
    h.time.advance(10_000);
    assert.deepEqual(resizesOf(socket), [[120, 40]]);
    assert.equal(h.time.timers, 0);
  });

  it("is held within what the daemon accepts", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.resize(5, 2);
    h.time.advance(RESIZE_MIN_INTERVAL_MS);
    h.controller.resize(1000, 1000);
    h.time.advance(RESIZE_MIN_INTERVAL_MS);
    h.controller.resize(106.7, 21.9);
    assert.deepEqual(resizesOf(socket), [
      [20, 4],
      [400, 160],
      [106, 21],
    ]);
  });

  it("is taken from the daemon when the daemon says the shell was resized", async () => {
    const h = setup();
    const socket = await h.open({ cols: 80, rows: 24 });
    socket.handlers.onMessage('{"type":"resized","cols":90,"rows":30}');
    h.controller.resize(90, 30);
    assert.deepEqual(resizesOf(socket), [], "the shell already has it");
    h.controller.resize(80, 24);
    assert.deepEqual(resizesOf(socket), [[80, 24]]);
  });

  it("is sent after the link comes back, when it changed while the link was down", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.resize(100, 30);
    socket.handlers.onClose();
    h.controller.resize(110, 35);
    h.time.advance(RECONNECT_DELAYS_MS[0]!);
    const next = await h.reattach({ cols: 100, rows: 30 });
    assert.notEqual(next, socket);
    assert.deepEqual(resizesOf(socket), [[100, 30]]);
    assert.deepEqual(resizesOf(next), [[110, 35]]);
  });
});

describe("typing in the chat", () => {
  it("holds output still, and asks for no frame while it does", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.setTypingHold(true);
    h.feed(socket, 0n, bytes(10000, 1));
    h.time.frame();
    assert.equal(h.screen.writes.length, 0);
    assert.equal(h.time.frames, 0, "a held frame is not asked for again and again");
    h.time.advance(CHAT_TYPING_HOLD_MS);
    h.time.frame();
    assert.equal(h.screen.writes.length, 0);
    assert.deepEqual(acksOf(socket), [], "held output is not confirmed");

    h.controller.setTypingHold(false);
    assert.equal(h.time.frames, 1);
    h.draw();
    assert.ok(joined(h.screen.writes).equals(bytes(10000, 1)));
    assert.deepEqual(acksOf(socket), ["10000"]);
  });

  it("shows no notice for a short hold", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.setTypingHold(true);
    h.feed(socket, 0n, bytes(10000));
    h.time.frame();
    h.time.advance(PAUSE_NOTICE_MS - 1);
    h.controller.setTypingHold(false);
    h.draw();
    h.time.advance(10_000);
    assert.ok(
      h.statuses.every((s) => !s.paused),
      "the drawer was never told output is paused",
    );
    assert.equal(h.time.timers, 0);
  });

  it("says output is paused once it has been held for a second, and stops saying so when it flows again", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.setTypingHold(true);
    h.feed(socket, 0n, bytes(10000));
    h.time.frame();
    h.time.advance(PAUSE_NOTICE_MS - 1);
    assert.equal(h.controller.status.paused, false);
    h.time.advance(1);
    assert.equal(h.controller.status.paused, true);
    assert.equal(last(h.statuses).paused, true);

    h.controller.setTypingHold(false);
    h.draw();
    assert.equal(h.controller.status.paused, false);
    assert.equal(last(h.statuses).paused, false);
  });

  it("says nothing and holds no timer when there is no output to hold", async () => {
    const h = setup();
    await h.open();
    h.controller.setTypingHold(true);
    h.time.advance(60_000);
    assert.equal(h.controller.status.paused, false);
    assert.equal(h.time.timers, 0);
    assert.equal(h.time.frames, 0);
    h.controller.setTypingHold(false);
    assert.equal(h.time.frames, 0);
  });

  it("lets one small batch through now and then, so the daemon keeps the view", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.setTypingHold(true);
    h.feed(socket, 0n, bytes(20000, 1));
    h.time.frame();

    h.time.advance(STARVATION_RELEASE_MS - 1);
    assert.equal(h.time.frames, 0);
    assert.equal(h.screen.writes.length, 0);
    h.time.advance(1);
    assert.equal(h.time.frames, 1);
    h.draw();
    assert.deepEqual(
      h.screen.writes.map((w) => w.length),
      [TYPING_BATCH_BYTES],
    );
    assert.deepEqual(acksOf(socket), ["4096"], "the daemon hears that the view is alive");

    h.time.frame();
    assert.equal(h.screen.writes.length, 1, "the rest is held again");
    assert.equal(h.time.frames, 0);
    h.time.advance(STARVATION_RELEASE_MS - 1);
    assert.equal(h.screen.writes.length, 1);
    h.time.advance(1);
    h.draw();
    assert.deepEqual(
      h.screen.writes.map((w) => w.length),
      [4096, 4096],
    );
    assert.equal(h.controller.status.paused, true);

    h.controller.setTypingHold(false);
    h.draw();
    assert.ok(joined(h.screen.writes).equals(bytes(20000, 1)));
    assert.equal(h.controller.status.paused, false);
  });

  it("stops saying output is paused when what was held is dropped", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.setTypingHold(true);
    h.feed(socket, 0n, bytes(100));
    h.time.frame();
    h.time.advance(PAUSE_NOTICE_MS);
    assert.equal(h.controller.status.paused, true);

    // the daemon says output was lost; what was held is thrown away with it
    socket.handlers.onMessage(GAP);
    assert.equal(h.controller.pendingBytes, 0);
    assert.equal(h.controller.status.paused, false);
    assert.equal(last(h.statuses).paused, false);
    assert.equal(h.time.timers, 0);
  });

  it("holds only output: keys, sizes and pongs still go to the shell", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.setTypingHold(true);
    h.feed(socket, 0n, bytes(100));
    h.time.frame();
    assert.equal(h.controller.sendInput(KEY), true);
    h.controller.resize(100, 30);
    socket.handlers.onMessage('{"type":"ping","id":1}');
    assert.deepEqual(
      inputOf(socket).map((b) => [...b]),
      [[...KEY]],
    );
    assert.deepEqual(textOf(socket), ['{"type":"resize","cols":100,"rows":30}', '{"type":"pong","id":1}']);
  });

  it("does not start the wait for the notice over when told again that typing goes on", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.setTypingHold(true);
    h.feed(socket, 0n, bytes(100));
    h.time.frame();
    h.time.advance(PAUSE_NOTICE_MS - 1);
    h.controller.setTypingHold(true);
    assert.equal(h.time.timers, 1, "one timer watches a held batch, however often the hold is repeated");
    h.time.advance(1);
    assert.equal(h.controller.status.paused, true);
  });

  it("asks for no frame when typing stops and nothing was held", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(100));
    h.draw();
    h.controller.setTypingHold(true);
    h.controller.setTypingHold(false);
    h.controller.setTypingHold(false);
    assert.equal(h.time.frames, 0);
    assert.equal(h.statuses.length, 1, "the drawer heard of nothing but the link going live");
  });
});

describe("losing the link", () => {
  it("tries again after 250 ms, 1 s, 2 s and 5 s, then every 15 s, and gives up after eight tries", async () => {
    const h = setup();
    const socket = await h.open();
    socket.handlers.onClose();
    assert.equal(h.controller.status.phase, "reconnecting");
    for (let attempt = 0; attempt < RECONNECT_MAX_ATTEMPTS; attempt += 1) {
      assert.equal(h.controller.status.phase, "reconnecting", `try ${attempt + 1}`);
      assert.equal(h.time.timers, 1);
      h.time.advance(last(h.time.waits));
      await flush();
      // the socket of this try is lost before the daemon says anything on it
      last(h.sockets).handlers.onClose();
    }
    assert.deepEqual(
      h.time.waits.map((ms) => Math.round(ms)),
      [250, 1000, 2000, 5000, 15000, 15000, 15000, 15000],
    );
    assert.equal(RECONNECT_MAX_ATTEMPTS, 8);
    assert.equal(RECONNECT_TAIL_MS, 15000);
    assert.equal(h.controller.status.phase, "offline");
    assert.equal(h.ticketCalls.length, 1 + RECONNECT_MAX_ATTEMPTS);
    assert.equal(h.time.timers, 0, "no timer is left once it has given up");
    h.time.advance(3_600_000);
    await flush();
    assert.equal(h.ticketCalls.length, 1 + RECONNECT_MAX_ATTEMPTS);
  });

  it("makes its first new try 250 ms after the loss, and not sooner", async () => {
    const h = setup();
    const socket = await h.open();
    socket.handlers.onClose();
    h.time.advance(249);
    await flush();
    assert.equal(h.ticketCalls.length, 1);
    h.time.advance(1);
    await flush();
    assert.equal(h.ticketCalls.length, 2);
  });

  it("moves each wait by up to a fifth either way", async () => {
    assert.equal(RECONNECT_JITTER, 0.2);
    for (const [random, low, high] of [
      [0, 200, 200],
      [0.25, 225, 225],
      [0.5, 250, 250],
      [0.999999, 299.99, 300],
    ] as const) {
      const h = setup();
      h.time.setRandom(random);
      const socket = await h.open();
      socket.handlers.onClose();
      const wait = last(h.time.waits);
      assert.ok(wait >= low - 1e-6 && wait <= high + 1e-6, `random ${random} gave ${wait} ms`);
    }
  });

  it("keeps every wait within a fifth of its rung, all the way up", async () => {
    for (const random of [0, 0.999999]) {
      const h = setup();
      h.time.setRandom(random);
      const socket = await h.open();
      socket.handlers.onClose();
      for (let attempt = 0; attempt < RECONNECT_MAX_ATTEMPTS; attempt += 1) {
        h.time.advance(last(h.time.waits));
        await flush();
        last(h.sockets).handlers.onClose();
      }
      const rungs = [250, 1000, 2000, 5000, 15000, 15000, 15000, 15000];
      assert.equal(h.time.waits.length, rungs.length);
      h.time.waits.forEach((wait, i) => {
        assert.ok(wait >= rungs[i]! * 0.8 - 1e-6 && wait <= rungs[i]! * 1.2 + 1e-6, `rung ${i}: ${wait} ms`);
      });
    }
  });

  it("asks for a new ticket each time, and for the stream from the last byte the screen drew", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(5000, 1));
    h.draw();
    h.feed(socket, 5000n, bytes(3000, 2));
    socket.handlers.onClose();
    h.time.advance(RECONNECT_DELAYS_MS[0]!);
    await flush();
    // why: the 3000 bytes that arrived were never drawn, so they are asked for again rather than trusted to a dead socket's queue
    assert.deepEqual(last(h.ticketCalls), { id: "t-1", generation: "g-1", resume: "5000" });
    assert.equal(h.controller.pendingBytes, 0);
    const next = last(h.sockets);
    assert.notEqual(next, socket);
    assert.deepEqual(next.protocols, ["helmroom.pty.v1", "ticket.ticket-2"]);

    const resets = h.screen.resets;
    next.handlers.onMessage(meta({ start: "5000", next: "8000", reset: false }));
    assert.equal(h.screen.resets, resets, "the screen is kept");
    assert.equal(h.controller.status.phase, "replaying");
    h.feed(next, 5000n, bytes(3000, 2));
    h.draw();
    assert.equal(h.controller.status.phase, "live");
    assert.ok(joined(h.screen.writes).equals(joined([bytes(5000, 1), bytes(3000, 2)])), "each byte drawn once, in order");
    assert.equal(h.controller.status.truncated, false);
  });

  it("does not ask again for output it drew while waiting to try again", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(5000, 1));
    socket.handlers.onClose();
    h.draw();
    h.time.advance(RECONNECT_DELAYS_MS[0]!);
    await flush();
    assert.equal(last(h.ticketCalls).resume, "5000");
    assert.ok(joined(h.screen.writes).equals(bytes(5000, 1)));
  });

  it("reads where to resume only after a write still with the emulator has landed", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(5000, 1));
    h.time.frame();
    socket.handlers.onClose();
    h.time.advance(RECONNECT_DELAYS_MS[0]!);
    await flush();
    assert.equal(h.ticketCalls.length, 1, "the resume point is not known yet");
    h.screen.finish();
    await flush();
    assert.deepEqual(last(h.ticketCalls), { id: "t-1", generation: "g-1", resume: "5000" });
  });

  it("clears the screen and says history is missing when the daemon resumes somewhere else", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(5000));
    h.draw();
    socket.handlers.onClose();
    h.time.advance(RECONNECT_DELAYS_MS[0]!);
    const resets = h.screen.resets;
    await h.reattach({ first: "6000", start: "6000", next: "8000", reset: false });
    assert.equal(h.screen.resets, resets + 1);
    assert.equal(h.controller.written, 6000n);
    assert.equal(h.controller.status.truncated, true);
    assert.equal(h.controller.status.phase, "replaying");
  });

  it("clears the screen when the daemon starts the stream over", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(5000));
    h.draw();
    socket.handlers.onClose();
    h.time.advance(RECONNECT_DELAYS_MS[0]!);
    const resets = h.screen.resets;
    await h.reattach({ first: "0", start: "0", next: "9000", reset: true });
    assert.equal(h.screen.resets, resets + 1);
    assert.equal(h.controller.written, 0n);
    assert.equal(h.controller.status.truncated, false);
  });

  it("never sends on a later socket the keys that were waiting when the link dropped", async () => {
    const h = setup();
    const socket = await h.open();
    assert.equal(h.controller.sendInput(bytes(INPUT_BURST_BYTES + 5 * MAX_INPUT_FRAME_BYTES)), true);
    const sentBefore = inputOf(socket).length;
    assert.ok(sentBefore > 0);
    socket.handlers.onClose();
    assert.equal(h.controller.sendInput(KEY), false, "no keys are taken while the link is down");
    h.time.advance(RECONNECT_DELAYS_MS[0]!);
    const next = await h.reattach();
    assert.equal(h.controller.status.phase, "live");
    h.time.advance(60_000);
    assert.deepEqual(inputOf(next), []);
    assert.equal(inputOf(socket).length, sentBefore);
    assert.equal(h.time.timers, 0);
  });

  it("starts the waits over once the link has been up again", async () => {
    const h = setup();
    const socket = await h.open();
    socket.handlers.onClose();
    h.time.advance(250);
    await flush();
    last(h.sockets).handlers.onClose();
    h.time.advance(1000);
    const back = await h.reattach();
    assert.equal(h.controller.status.phase, "live");
    back.handlers.onClose();
    assert.deepEqual(
      h.time.waits.map((ms) => Math.round(ms)),
      [250, 1000, 250],
    );
  });

  it("tries again when asked after it gave up, from the first rung", async () => {
    const h = setup();
    await h.open();
    await giveUp(h);
    assert.equal(h.controller.status.phase, "offline");
    const calls = h.ticketCalls.length;

    h.controller.reconnect();
    assert.equal(h.controller.status.phase, "reconnecting");
    assert.equal(h.ticketCalls.length, calls + 1, "it asks at once, with no wait");
    const back = await h.reattach();
    assert.equal(h.controller.status.phase, "live");
    back.handlers.onClose();
    assert.equal(Math.round(last(h.time.waits)), 250);
  });

  it("does nothing when asked to try again while the link is up or a try is already coming", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.reconnect();
    await flush();
    assert.equal(h.ticketCalls.length, 1);
    socket.handlers.onClose();
    h.controller.reconnect();
    await flush();
    assert.equal(h.ticketCalls.length, 1, "the wait it is in is kept");
  });

  it("counts a socket that could not be opened as a lost link", async () => {
    const h = setup();
    h.state.refuseSockets = true;
    h.controller.start();
    await flush();
    assert.equal(h.controller.status.phase, "reconnecting");
    assert.equal(Math.round(last(h.time.waits)), 250);
    h.state.refuseSockets = false;
    h.time.advance(250);
    await h.reattach({ reset: true });
    assert.equal(h.controller.status.phase, "live");
  });

  it("does not let a socket that throws on send break the page", async () => {
    const h = setup();
    const socket = await h.open();
    socket.broken = true;
    assert.doesNotThrow(() => {
      h.controller.sendInput(KEY);
      h.controller.resize(100, 30);
      socket.handlers.onMessage('{"type":"ping","id":1}');
      h.feed(socket, 0n, bytes(100));
      h.draw();
      h.time.advance(1000);
    });
    assert.deepEqual(socket.sent, []);
  });
});

describe("a ticket the daemon refuses", () => {
  it("ends the view for good when the person is signed out or not allowed", async () => {
    for (const status of [401, 403]) {
      const h = setup();
      h.ticketPlans.push(refused(status, "Operator session required."));
      h.controller.start();
      await flush();
      assert.equal(h.controller.status.phase, "ended", `HTTP ${status}`);
      assert.deepEqual(h.controller.status.failure, { status, message: "Operator session required." });
      assert.equal(h.sockets.length, 0);
      assert.equal(h.time.timers, 0);
      h.time.advance(3_600_000);
      await flush();
      assert.equal(h.ticketCalls.length, 1, `HTTP ${status} was tried again`);
    }
  });

  it("ends the view when the shell is gone", async () => {
    const h = setup();
    h.ticketPlans.push(refused(404, "No such terminal."));
    h.controller.start();
    await flush();
    assert.equal(h.controller.status.phase, "ended");
    assert.equal(h.controller.status.failure?.status, 404);
    assert.ok((h.controller.status.failure?.message ?? "").length > 0);
    assert.equal(h.sockets.length, 0);
    assert.equal(h.time.timers, 0);
    h.time.advance(3_600_000);
    await flush();
    assert.equal(h.ticketCalls.length, 1);
  });

  it("ends the view when the daemon will not take the request at all", async () => {
    for (const status of [400, 422]) {
      const h = setup();
      h.ticketPlans.push(refused(status, "The host provider is unavailable."));
      h.controller.start();
      await flush();
      assert.equal(h.controller.status.phase, "ended", `HTTP ${status}`);
      assert.deepEqual(h.controller.status.failure, { status, message: "The host provider is unavailable." });
      assert.equal(h.time.timers, 0);
    }
  });

  it("ends a view that was live when its sign-in is revoked", async () => {
    const h = setup();
    const socket = await h.open();
    h.ticketPlans.push(refused(401, "Sign in again."));
    socket.handlers.onClose();
    h.time.advance(RECONNECT_DELAYS_MS[0]!);
    await flush();
    assert.equal(h.controller.status.phase, "ended");
    assert.equal(h.controller.sendInput(KEY), false);
    h.controller.reconnect();
    await flush();
    assert.equal(h.ticketCalls.length, 2, "an ended view cannot be asked to try again");
  });

  it("tells the drawer and keeps trying when another view holds the shell, then says busy", async () => {
    const h = setup();
    for (let i = 0; i <= RECONNECT_MAX_ATTEMPTS; i += 1) {
      h.ticketPlans.push(refused(409, "Another view is attached."));
    }
    h.controller.start();
    await flush();
    assert.equal(h.state.conflicts, 1);
    assert.equal(h.controller.status.phase, "reconnecting");
    for (let attempt = 0; attempt < RECONNECT_MAX_ATTEMPTS; attempt += 1) {
      h.time.advance(last(h.time.waits));
      await flush();
    }
    assert.equal(h.controller.status.phase, "busy");
    assert.equal(h.state.conflicts, 1 + RECONNECT_MAX_ATTEMPTS);
    assert.equal(h.time.timers, 0);

    h.controller.reconnect();
    assert.equal(h.controller.status.phase, "reconnecting");
    await h.reattach({ reset: true });
    assert.equal(h.controller.status.phase, "live");
  });

  it("leaves nothing behind when the drawer lets go of the view on hearing of the conflict", async () => {
    const busy = setup();
    busy.state.whenConflict = () => busy.controller.dispose();
    busy.ticketPlans.push(refused(409, "Another view is attached."));
    busy.controller.start();
    await flush();
    assert.equal(busy.state.conflicts, 1);
    assert.equal(busy.time.timers, 0, "no new try was planned for a view that is gone");
    assert.equal(busy.statuses.length, 0);

    const restarted = setup();
    restarted.state.whenConflict = () => restarted.controller.dispose();
    restarted.controller.start();
    await flush();
    const socket = last(restarted.sockets);
    socket.handlers.onMessage(meta({ generation: "g-2" }));
    assert.equal(socket.closes, 1);
    assert.equal(restarted.time.timers, 0);
    assert.equal(restarted.statuses.length, 0, "the drawer is told nothing after it let go");
  });

  it("waits the long wait when the daemon says the quota is used up", async () => {
    const h = setup();
    h.ticketPlans.push(refused(429, "Too many terminals."));
    h.controller.start();
    await flush();
    assert.equal(h.controller.status.phase, "reconnecting");
    assert.deepEqual(
      h.time.waits.map((ms) => Math.round(ms)),
      [RECONNECT_TAIL_MS],
    );
  });

  it("tries again on the usual rungs when the daemon is busy or cannot be reached", async () => {
    for (const status of [0, 500, 503]) {
      const h = setup();
      h.ticketPlans.push(refused(status), refused(status));
      h.controller.start();
      await flush();
      assert.equal(h.controller.status.phase, "reconnecting", `status ${status}`);
      h.time.advance(last(h.time.waits));
      await flush();
      assert.deepEqual(
        h.time.waits.map((ms) => Math.round(ms)),
        [250, 1000],
        `status ${status}`,
      );
      assert.equal(h.state.conflicts, 0);
    }
  });

  it("tries again when the ticket request fails with no status at all", async () => {
    const h = setup();
    h.ticketPlans.push(() => Promise.reject(new TypeError("Failed to fetch")));
    h.controller.start();
    await flush();
    assert.equal(h.controller.status.phase, "reconnecting");
    h.time.advance(last(h.time.waits));
    await h.reattach({ reset: true });
    assert.equal(h.controller.status.phase, "live");
  });
});

describe("the page being hidden", () => {
  it("lets go of the socket, the waiting paste and the waiting frame, and fetches nothing while hidden", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(5000, 1));
    h.draw();
    h.time.advance(1000);
    h.feed(socket, 5000n, bytes(100, 2));
    h.controller.sendInput(bytes(INPUT_BURST_BYTES + 2 * MAX_INPUT_FRAME_BYTES));
    assert.equal(h.time.timers, 1, "the rest of the paste is waiting for its pace");
    assert.equal(h.time.frames, 1, "output is waiting for its frame");
    const sent = socket.sent.length;

    h.controller.suspend();
    assert.equal(socket.closes, 1);
    assert.equal(h.controller.status.phase, "suspended");
    assert.equal(h.time.timers, 0);
    assert.equal(h.time.frames, 0);
    assert.equal(h.controller.pendingBytes, 0);
    assert.equal(h.controller.written, 5000n, "its place in the stream is kept");

    // what the socket it let go of still delivers changes nothing
    socket.handlers.onMessage(output(5100n, bytes(10)));
    socket.handlers.onClose();
    h.time.advance(3_600_000);
    await flush();
    assert.equal(h.controller.status.phase, "suspended");
    assert.equal(h.ticketCalls.length, 1);
    assert.equal(h.time.timers, 0);
    assert.equal(h.controller.sendInput(KEY), false);
    assert.equal(socket.sent.length, sent, "the rest of the paste is not sent after all");
    assert.equal(h.screen.writes.length, 1, "what was waiting for its frame is asked for again later, not drawn now");
  });

  it("stops watching output held for typing, and stops saying it is paused", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.setTypingHold(true);
    h.feed(socket, 0n, bytes(100));
    h.time.frame();
    h.time.advance(PAUSE_NOTICE_MS);
    assert.equal(h.controller.status.paused, true);
    assert.equal(h.time.timers, 1);

    h.controller.suspend();
    assert.equal(h.controller.status.paused, false);
    assert.equal(h.controller.status.phase, "suspended");
    assert.equal(h.time.timers, 0);
    assert.equal(h.time.frames, 0);
  });

  it("drops a confirmation and a size that were waiting for their interval", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(100));
    h.draw();
    h.feed(socket, 100n, bytes(100));
    h.draw();
    h.controller.resize(100, 30);
    h.controller.resize(101, 30);
    assert.equal(h.time.timers, 2);
    const sent = socket.sent.length;

    h.controller.suspend();
    assert.equal(h.time.timers, 0);
    h.time.advance(3_600_000);
    assert.equal(socket.sent.length, sent);
  });

  it("picks the stream up where the screen stopped when the page is shown again", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(5000, 1));
    h.draw();
    h.controller.suspend();
    const resets = h.screen.resets;

    h.controller.resume();
    assert.equal(h.controller.status.phase, "reconnecting");
    assert.deepEqual(last(h.ticketCalls), { id: "t-1", generation: "g-1", resume: "5000" });
    const next = await h.reattach({ start: "5000", next: "5000" });
    assert.notEqual(next, socket);
    assert.equal(h.controller.status.phase, "live");
    assert.equal(h.screen.resets, resets, "the screen is kept");
  });

  it("connects for the first time when the page is shown, if it was hidden before any stream", async () => {
    const h = setup();
    h.controller.suspend();
    h.controller.start();
    await flush();
    assert.equal(h.ticketCalls.length, 0, "a hidden page fetches nothing");
    assert.equal(h.controller.status.phase, "suspended");

    h.controller.resume();
    assert.equal(h.controller.status.phase, "connecting");
    assert.deepEqual(h.ticketCalls, [{ id: "t-1", generation: "g-1", resume: null }]);
    await h.reattach({ reset: true });
    assert.equal(h.controller.status.phase, "live");
  });

  it("opens nothing with a ticket that comes back after the page was hidden", async () => {
    const h = setup();
    let grant: (value: { ticket: string }) => void = () => {};
    h.ticketPlans.push(
      () =>
        new Promise((resolve) => {
          grant = resolve;
        }),
    );
    h.controller.start();
    h.controller.suspend();
    grant({ ticket: "late" });
    await flush();
    assert.equal(h.sockets.length, 0);
    assert.equal(h.controller.status.phase, "suspended");
  });

  it("drops the wait for a new try when the page is hidden during it", async () => {
    const h = setup();
    const socket = await h.open();
    socket.handlers.onClose();
    assert.equal(h.time.timers, 1);
    h.controller.suspend();
    assert.equal(h.time.timers, 0);
    h.time.advance(3_600_000);
    await flush();
    assert.equal(h.ticketCalls.length, 1);
  });

  it("starts the waits over when the page is shown again", async () => {
    const h = setup();
    const socket = await h.open();
    socket.handlers.onClose();
    h.time.advance(250);
    await flush();
    last(h.sockets).handlers.onClose();
    h.controller.suspend();
    h.controller.resume();
    await flush();
    last(h.sockets).handlers.onClose();
    assert.equal(Math.round(last(h.time.waits)), 250);
  });

  it("does nothing when hidden twice or shown without having been hidden", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.resume();
    await flush();
    assert.equal(h.ticketCalls.length, 1);
    h.controller.suspend();
    h.controller.suspend();
    assert.equal(socket.closes, 1);
    h.controller.resume();
    h.controller.resume();
    await flush();
    assert.equal(h.ticketCalls.length, 2);
  });

  it("leaves an exited shell as it is", async () => {
    const h = setup();
    const socket = await h.open();
    socket.handlers.onMessage(EXIT_CLEAN);
    h.controller.suspend();
    assert.equal(h.controller.status.phase, "exited");
    h.controller.resume();
    await flush();
    assert.equal(h.controller.status.phase, "exited");
    assert.equal(h.ticketCalls.length, 1);
  });

  it("stays offline after it gave up, until someone asks it to try again", async () => {
    const h = setup();
    await h.open();
    await giveUp(h);
    const calls = h.ticketCalls.length;
    h.controller.suspend();
    assert.equal(h.controller.status.phase, "offline");
    h.controller.resume();
    await flush();
    assert.equal(h.controller.status.phase, "offline");
    assert.equal(h.ticketCalls.length, calls);
    h.controller.reconnect();
    assert.equal(h.ticketCalls.length, calls + 1);
  });
});

describe("detaching from a shell", () => {
  it("closes the socket and cancels every timer and frame", async () => {
    const h = setup();
    const socket = await h.open();
    // a confirmation is waiting for its interval
    h.feed(socket, 0n, bytes(100));
    h.draw();
    h.feed(socket, 100n, bytes(100));
    h.draw();
    // a size is waiting for its interval
    h.controller.resize(100, 30);
    h.controller.resize(101, 30);
    // the rest of a paste is waiting for its pace
    h.controller.sendInput(bytes(INPUT_BURST_BYTES + 2 * MAX_INPUT_FRAME_BYTES));
    // output is waiting for its frame
    h.feed(socket, 200n, bytes(100));
    assert.equal(h.time.timers, 3);
    assert.equal(h.time.frames, 1);
    const sent = socket.sent.length;

    h.controller.dispose();
    assert.equal(socket.closes, 1);
    assert.equal(h.time.timers, 0);
    assert.equal(h.time.frames, 0);
    h.time.advance(3_600_000);
    h.time.frame();
    await flush();
    // why: detaching is not killing; the shell is told nothing and keeps running in the daemon
    assert.equal(socket.sent.length, sent);
    assert.equal(h.ticketCalls.length, 1);
  });

  it("cancels the watch on output held for typing", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.setTypingHold(true);
    h.feed(socket, 0n, bytes(100));
    h.time.frame();
    assert.equal(h.time.timers, 1);
    h.controller.dispose();
    assert.equal(h.time.timers, 0);
    assert.equal(h.time.frames, 0);
  });

  it("cancels the wait for a new try", async () => {
    const h = setup();
    const socket = await h.open();
    socket.handlers.onClose();
    assert.equal(h.time.timers, 1);
    h.controller.dispose();
    assert.equal(h.time.timers, 0);
    h.time.advance(3_600_000);
    await flush();
    assert.equal(h.ticketCalls.length, 1);
  });

  it("ignores everything the socket still delivers", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(100));
    h.draw();
    h.controller.dispose();
    const statuses = h.statuses.length;
    const writes = h.screen.writes.length;
    const sent = socket.sent.length;

    socket.handlers.onMessage(output(100n, bytes(100)));
    socket.handlers.onMessage('{"type":"ping","id":9}');
    socket.handlers.onMessage(GAP);
    socket.handlers.onMessage(EXIT_CLEAN);
    socket.handlers.onMessage(meta({ generation: "g-2" }));
    socket.handlers.onClose();
    h.time.frame();
    h.time.advance(3_600_000);
    await flush();

    assert.equal(h.screen.writes.length, writes);
    assert.equal(socket.sent.length, sent);
    assert.equal(h.statuses.length, statuses, "the drawer is told nothing after it let go");
    assert.equal(h.state.conflicts, 0);
    assert.equal(h.time.timers, 0);
    assert.equal(h.time.frames, 0);
    assert.equal(h.ticketCalls.length, 1);
  });

  it("opens nothing with a ticket that comes back afterwards", async () => {
    const h = setup();
    let grant: (value: { ticket: string }) => void = () => {};
    h.ticketPlans.push(
      () =>
        new Promise((resolve) => {
          grant = resolve;
        }),
    );
    h.controller.start();
    h.controller.dispose();
    grant({ ticket: "late" });
    await flush();
    assert.equal(h.sockets.length, 0);
    assert.equal(h.time.timers, 0);
  });

  it("starts no new try when a ticket is refused afterwards", async () => {
    const h = setup();
    let refuse: (reason: unknown) => void = () => {};
    h.ticketPlans.push(
      () =>
        new Promise((_resolve, reject) => {
          refuse = reject;
        }),
    );
    h.controller.start();
    h.controller.dispose();
    refuse(Object.assign(new Error("Busy."), { status: 409 }));
    await flush();
    assert.equal(h.time.timers, 0);
    assert.equal(h.state.conflicts, 0);
    assert.equal(h.statuses.length, 0);
  });

  it("confirms nothing and asks for no frame when a write lands afterwards", async () => {
    const h = setup();
    const socket = await h.open();
    h.feed(socket, 0n, bytes(100));
    h.feed(socket, 100n, bytes(20000));
    h.time.frame();
    h.controller.dispose();
    h.screen.finish();
    assert.deepEqual(socket.sent, []);
    assert.equal(h.time.frames, 0);
    assert.equal(h.time.timers, 0);
  });

  it("leaves a detached controller doing nothing, whatever it is asked", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.dispose();
    h.controller.dispose();
    assert.equal(socket.closes, 1);
    assert.equal(h.controller.sendInput(KEY), false);
    h.controller.resize(100, 30);
    h.controller.setTypingHold(true);
    h.controller.suspend();
    h.controller.resume();
    h.controller.reconnect();
    h.controller.start();
    h.time.advance(3_600_000);
    await flush();
    assert.deepEqual(socket.sent, []);
    assert.equal(h.ticketCalls.length, 1);
    assert.equal(h.sockets.length, 1);
    assert.equal(h.time.timers, 0);
    assert.equal(h.time.frames, 0);
  });
});

describe("keys and pastes", () => {
  it("go to the shell as bytes, not text", async () => {
    const h = setup();
    const socket = await h.open();
    assert.equal(h.controller.sendInput(KEY), true);
    assert.equal(socket.sent.length, 1);
    assert.ok(socket.sent[0]!.data instanceof Uint8Array);
    assert.deepEqual([...(socket.sent[0]!.data as Uint8Array)], [...KEY]);
  });

  it("are cut into messages of at most 4 KiB", async () => {
    const h = setup();
    const socket = await h.open();
    const paste = bytes(10000, 4);
    assert.equal(h.controller.sendInput(paste), true);
    assert.deepEqual(
      inputOf(socket).map((b) => b.length),
      [4096, 4096, 1808],
    );
    assert.ok(joined(inputOf(socket)).equals(paste));
  });

  it("are not a message at all when empty", async () => {
    const h = setup();
    const socket = await h.open();
    assert.equal(h.controller.sendInput(new Uint8Array(0)), false);
    assert.deepEqual(socket.sent, []);
  });

  it("send a long paste at a pace the daemon accepts, with every byte in order", async () => {
    const h = setup();
    const socket = await h.open();
    const paste = bytes(200 * 1024, 5);
    assert.equal(h.controller.sendInput(paste), true);
    const burst = joined(inputOf(socket)).length;
    assert.ok(burst > 0 && burst <= INPUT_BURST_BYTES, `${burst} bytes at once`);
    assert.ok(burst < paste.length);

    h.time.advance(10_000);
    assert.ok(joined(inputOf(socket)).equals(paste));
    assert.ok(inputOf(socket).every((b) => b.length <= MAX_INPUT_FRAME_BYTES));
    assert.equal(h.time.timers, 0);

    // why: the daemon closes a view that sends more than a 64 KiB burst or 128 KiB a second, so play its count against what was sent
    let allowance = 64 * 1024;
    let at = socket.sent[0]!.at;
    for (const message of socket.sent) {
      allowance = Math.min(64 * 1024, allowance + ((message.at - at) * 128 * 1024) / 1000);
      at = message.at;
      allowance -= (message.data as Uint8Array).length;
      assert.ok(allowance >= 0, `the daemon's allowance ran out at ${message.at} ms`);
    }
    const took = last(socket.sent).at - socket.sent[0]!.at;
    assert.ok(took >= ((paste.length - INPUT_BURST_BYTES) * 1000) / INPUT_BYTES_PER_SECOND - 50, `${took} ms`);
    assert.ok(took <= ((paste.length - INPUT_BURST_BYTES) * 1250) / INPUT_BYTES_PER_SECOND + 100, `${took} ms`);
  });

  it("keep their order when keys are typed while a paste is still going out", async () => {
    const h = setup();
    const socket = await h.open();
    const paste = bytes(100 * 1024, 6);
    h.controller.sendInput(paste);
    assert.equal(h.controller.sendInput(KEY), true);
    h.time.advance(10_000);
    assert.ok(joined(inputOf(socket)).equals(joined([paste, KEY])));
  });

  it("refuse a paste of more than 1 MiB whole", async () => {
    const h = setup();
    const socket = await h.open();
    assert.equal(h.controller.sendInput(new Uint8Array(MAX_QUEUED_INPUT_BYTES + 1)), false);
    assert.deepEqual(socket.sent, []);
    assert.equal(h.time.timers, 0);
    assert.equal(h.controller.sendInput(new Uint8Array(MAX_QUEUED_INPUT_BYTES)), true);
    assert.ok(socket.sent.length > 0);
  });

  it("refuse more while as much as that is still waiting to go out", async () => {
    const h = setup();
    const socket = await h.open();
    assert.equal(h.controller.sendInput(new Uint8Array(MAX_QUEUED_INPUT_BYTES)), true);
    const sent = socket.sent.length;
    assert.equal(h.controller.sendInput(new Uint8Array(INPUT_BURST_BYTES + 1)), false);
    assert.equal(socket.sent.length, sent);
  });

  it("throw away what is waiting when the shell exits", async () => {
    const h = setup();
    const socket = await h.open();
    h.controller.sendInput(bytes(INPUT_BURST_BYTES + 5 * MAX_INPUT_FRAME_BYTES));
    const sent = inputOf(socket).length;
    socket.handlers.onMessage('{"type":"exit","code":0,"signal":null,"reason":"process","next":"0"}');
    h.time.advance(60_000);
    assert.equal(inputOf(socket).length, sent);
    assert.equal(h.time.timers, 0);
  });
});

describe("what the drawer is told", () => {
  it("changes with the link and never with output", async () => {
    const h = setup();
    const socket = await h.open();
    const told = h.statuses.length;
    const status = h.controller.status;
    let offset = 0n;
    for (let i = 0; i < 200; i += 1) {
      h.feed(socket, offset, bytes(4000, i));
      offset += 4000n;
      h.draw();
      h.time.advance(16);
    }
    assert.equal(h.controller.written, 800000n);
    assert.equal(h.statuses.length, told, "800 kB of output told the drawer nothing");
    assert.equal(h.controller.status, status, "and the status is the very same object");
  });

  it("is told each change once", async () => {
    const h = setup();
    const socket = await h.open({ next: "100" });
    h.feed(socket, 0n, bytes(100));
    h.draw();
    socket.handlers.onMessage('{"type":"resized","cols":90,"rows":30}');
    socket.handlers.onMessage('{"type":"ping","id":1}');
    h.controller.resize(100, 30);
    h.controller.sendInput(KEY);
    socket.handlers.onClose();
    assert.deepEqual(h.phases(), ["replaying", "live", "reconnecting"]);
  });

  it("carries no failure and no exit while all is well", async () => {
    const h = setup();
    await h.open();
    assert.deepEqual(h.controller.status, { phase: "live", truncated: false, paused: false, exit: null, failure: null });
  });
});
