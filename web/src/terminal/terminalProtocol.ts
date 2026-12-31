/** The WebSocket subprotocol the daemon speaks for a terminal. */
export const PTY_SUBPROTOCOL = "helmroom.pty.v1";

/** Every output message begins with the stream offset of its first byte, as eight bytes, big end first. */
export const OUTPUT_HEADER_BYTES = 8;

/** The daemon refuses a larger input message. */
export const MAX_INPUT_FRAME_BYTES = 4096;

export const MIN_COLS = 20;
export const MAX_COLS = 400;
export const MIN_ROWS = 4;
export const MAX_ROWS = 160;

const OFFSET_PATTERN = /^\d{1,20}$/;
const U64_MAX = (1n << 64n) - 1n;

/**
 * Reads a stream offset. Offsets travel as decimal text, because a long-lived shell can pass the
 * largest whole number JavaScript holds exactly.
 */
export function parseOffset(value: unknown): bigint | null {
  if (typeof value !== "string" || !OFFSET_PATTERN.test(value)) {
    return null;
  }
  const offset = BigInt(value);
  return offset <= U64_MAX ? offset : null;
}

export function formatOffset(offset: bigint): string {
  return offset.toString(10);
}

export interface OutputFrame {
  /** Stream offset of the first byte. */
  readonly start: bigint;
  readonly bytes: Uint8Array;
}

/** Splits one binary message into its offset and the shell's bytes. Null for a message too short to hold an offset. */
export function decodeOutputFrame(data: ArrayBuffer): OutputFrame | null {
  if (data.byteLength < OUTPUT_HEADER_BYTES) {
    return null;
  }
  return {
    start: new DataView(data).getBigUint64(0, false),
    bytes: new Uint8Array(data, OUTPUT_HEADER_BYTES),
  };
}

export interface SessionExit {
  readonly code: number | null;
  readonly signal: string | null;
  readonly reason: string;
}

export type ServerControl =
  | {
      readonly type: "meta";
      readonly generation: string;
      /** The oldest byte the daemon still holds. */
      readonly first: bigint;
      /** Where the shell had got to when this view attached. Replay ends there. */
      readonly next: bigint;
      /** The offset of the first byte that follows this message. */
      readonly start: bigint;
      /** True when the screen must be cleared before the bytes that follow. */
      readonly reset: boolean;
      /** True when older output was dropped before `start`. */
      readonly truncated: boolean;
      readonly cols: number;
      readonly rows: number;
    }
  | { readonly type: "resized"; readonly cols: number; readonly rows: number }
  | { readonly type: "gap"; readonly first: bigint; readonly next: bigint }
  | ({ readonly type: "exit"; readonly next: bigint } & SessionExit)
  | { readonly type: "ping"; readonly id: number }
  | { readonly type: "pong"; readonly id: number };

function isGridNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value > 0;
}

/** Reads one text message from the daemon. Null for anything malformed or of a kind this build does not know. */
export function parseServerControl(text: string): ServerControl | null {
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch {
    return null;
  }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return null;
  }
  const msg = raw as Readonly<Record<string, unknown>>;
  switch (msg["type"]) {
    case "meta": {
      const first = parseOffset(msg["first"]);
      const next = parseOffset(msg["next"]);
      const start = parseOffset(msg["start"]);
      if (
        typeof msg["generation"] !== "string" ||
        first === null ||
        next === null ||
        start === null ||
        typeof msg["reset"] !== "boolean" ||
        !isGridNumber(msg["cols"]) ||
        !isGridNumber(msg["rows"])
      ) {
        return null;
      }
      return {
        type: "meta",
        generation: msg["generation"],
        first,
        next,
        start,
        reset: msg["reset"],
        truncated: msg["truncated"] === true,
        cols: msg["cols"],
        rows: msg["rows"],
      };
    }
    case "resized":
      return isGridNumber(msg["cols"]) && isGridNumber(msg["rows"])
        ? { type: "resized", cols: msg["cols"], rows: msg["rows"] }
        : null;
    case "gap": {
      const first = parseOffset(msg["first"]);
      const next = parseOffset(msg["next"]);
      return first === null || next === null ? null : { type: "gap", first, next };
    }
    case "exit": {
      const next = parseOffset(msg["next"]);
      const code = msg["code"];
      const signal = msg["signal"];
      if (
        next === null ||
        !(code === null || (typeof code === "number" && Number.isInteger(code))) ||
        !(signal === null || typeof signal === "string")
      ) {
        return null;
      }
      return {
        type: "exit",
        next,
        code,
        signal,
        reason: typeof msg["reason"] === "string" ? msg["reason"] : "process",
      };
    }
    case "ping":
    case "pong":
      return typeof msg["id"] === "number" && Number.isFinite(msg["id"])
        ? { type: msg["type"], id: msg["id"] }
        : null;
    default:
      return null;
  }
}

/** Tells the daemon how far the screen has drawn, which lets it send more. */
export function encodeAck(next: bigint): string {
  return JSON.stringify({ type: "ack", next: formatOffset(next) });
}

export function encodeResize(cols: number, rows: number): string {
  return JSON.stringify({ type: "resize", cols, rows });
}

export function encodePong(id: number): string {
  return JSON.stringify({ type: "pong", id });
}

/** The subprotocols a terminal socket offers: the protocol itself, and the single-use ticket that admits it. */
export function socketProtocols(ticket: string): string[] {
  return [PTY_SUBPROTOCOL, `ticket.${ticket}`];
}

export interface Grid {
  readonly cols: number;
  readonly rows: number;
}

/** Holds a screen size within what the daemon accepts. */
export function clampGrid(cols: number, rows: number): Grid {
  return {
    cols: Math.min(MAX_COLS, Math.max(MIN_COLS, Math.floor(cols))),
    rows: Math.min(MAX_ROWS, Math.max(MIN_ROWS, Math.floor(rows))),
  };
}

const utf8 = new TextEncoder();

/** Keys and pasted text, as the bytes the shell reads. */
export function encodeTextInput(text: string): Uint8Array {
  return utf8.encode(text);
}

/** Raw bytes the emulator reports one character per byte, such as some mouse reports. */
export function encodeBinaryInput(data: string): Uint8Array {
  const bytes = new Uint8Array(data.length);
  for (let i = 0; i < data.length; i += 1) {
    bytes[i] = data.charCodeAt(i) & 0xff;
  }
  return bytes;
}

/** Cuts input into messages the daemon accepts. Bytes are never reordered or dropped. */
export function splitInput(bytes: Uint8Array, max = MAX_INPUT_FRAME_BYTES): Uint8Array[] {
  if (bytes.length <= max) {
    return bytes.length === 0 ? [] : [bytes];
  }
  const frames: Uint8Array[] = [];
  for (let at = 0; at < bytes.length; at += max) {
    frames.push(bytes.subarray(at, Math.min(bytes.length, at + max)));
  }
  return frames;
}
