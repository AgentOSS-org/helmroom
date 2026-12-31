import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  MAX_COLS,
  MAX_INPUT_FRAME_BYTES,
  MAX_ROWS,
  MIN_COLS,
  MIN_ROWS,
  OUTPUT_HEADER_BYTES,
  PTY_SUBPROTOCOL,
  clampGrid,
  decodeOutputFrame,
  encodeAck,
  encodeBinaryInput,
  encodePong,
  encodeResize,
  encodeTextInput,
  formatOffset,
  parseOffset,
  parseServerControl,
  socketProtocols,
  splitInput,
} from "../src/terminal/terminalProtocol";

const U64_MAX = 18446744073709551615n;

/** One output message as the daemon frames it, built from literal bytes so the test does not lean on the code it checks. */
function message(header: readonly number[], payload: readonly number[] = []): ArrayBuffer {
  return new Uint8Array([...header, ...payload]).buffer;
}

/** The first message of every socket, exactly as the contract with the daemon writes it. */
const META =
  '{"type":"meta","generation":"g_8e71","first":"0","next":"8192","start":"0","reset":true,"truncated":false,"cols":108,"rows":24}';

/** The contract's `meta`, with some fields replaced or, given `undefined`, left out. */
function metaWith(over: Readonly<Record<string, unknown>>): string {
  return JSON.stringify({ ...(JSON.parse(META) as Record<string, unknown>), ...over });
}

describe("the terminal protocol's fixed numbers", () => {
  it("are the ones the daemon was built against", () => {
    assert.equal(PTY_SUBPROTOCOL, "helmroom.pty.v1");
    assert.equal(OUTPUT_HEADER_BYTES, 8);
    assert.equal(MAX_INPUT_FRAME_BYTES, 4096);
    assert.deepEqual([MIN_COLS, MAX_COLS, MIN_ROWS, MAX_ROWS], [20, 400, 4, 160]);
  });
});

describe("stream offsets", () => {
  it("are read from decimal text", () => {
    assert.equal(parseOffset("0"), 0n);
    assert.equal(parseOffset("8192"), 8192n);
    assert.equal(parseOffset("007"), 7n);
  });

  it("keep every digit beyond the largest whole number a JavaScript number holds", () => {
    assert.equal(parseOffset("9007199254740993"), 9007199254740993n);
    assert.equal(parseOffset("18446744073709551615"), U64_MAX);
  });

  it("are refused when they are not an unsigned 64-bit number in decimal text", () => {
    for (const bad of ["", " 1", "1 ", "-1", "+1", "1.5", "1e3", "0x10", "12n", "18446744073709551616", "1".repeat(21)]) {
      assert.equal(parseOffset(bad), null, JSON.stringify(bad));
    }
    for (const bad of [0, 8192, 8192n, null, undefined, true, ["1"], { next: "1" }]) {
      assert.equal(parseOffset(bad), null, typeof bad);
    }
  });

  it("survive being written and read again", () => {
    for (const offset of [0n, 1n, 4294967296n, 9007199254740993n, U64_MAX]) {
      assert.equal(parseOffset(formatOffset(offset)), offset);
    }
    assert.equal(formatOffset(9007199254740993n), "9007199254740993");
  });
});

describe("an output message", () => {
  it("begins with the offset of its first byte, as eight bytes with the big end first", () => {
    const frame = decodeOutputFrame(message([0, 0, 0, 0, 0, 0, 0x20, 0x00], [0x68, 0x69]));
    assert.ok(frame);
    assert.equal(frame.start, 8192n);
    assert.deepEqual([...frame.bytes], [0x68, 0x69]);
  });

  it("is not read with the small end first", () => {
    // read the other way round, these would be 2^56 and 2^48
    assert.equal(decodeOutputFrame(message([0, 0, 0, 0, 0, 0, 0, 1]))?.start, 1n);
    assert.equal(decodeOutputFrame(message([0, 0, 0, 0, 0, 0, 1, 0]))?.start, 256n);
    assert.equal(decodeOutputFrame(message([1, 0, 0, 0, 0, 0, 0, 0]))?.start, 72057594037927936n);
  });

  it("carries offsets past 2^32 and past 2^53 exactly", () => {
    assert.equal(decodeOutputFrame(message([0, 0, 0, 1, 0, 0, 0, 0x10], [1]))?.start, 4294967312n);
    assert.equal(decodeOutputFrame(message([0, 0x20, 0, 0, 0, 0, 0, 1], [1]))?.start, 9007199254740993n);
    assert.equal(decodeOutputFrame(message([255, 255, 255, 255, 255, 255, 255, 255], [1]))?.start, U64_MAX);
  });

  it("treats the offset as unsigned", () => {
    assert.equal(decodeOutputFrame(message([0x80, 0, 0, 0, 0, 0, 0, 0]))?.start, 9223372036854775808n);
  });

  it("may hold an offset and no bytes at all", () => {
    const frame = decodeOutputFrame(message([0, 0, 0, 0, 0, 0, 0, 9]));
    assert.ok(frame);
    assert.equal(frame.start, 9n);
    assert.equal(frame.bytes.length, 0);
  });

  it("is refused when it is too short to hold an offset", () => {
    assert.equal(decodeOutputFrame(new ArrayBuffer(0)), null);
    assert.equal(decodeOutputFrame(message([0, 0, 0, 0, 0, 0, 1])), null);
  });

  it("hands on the shell's bytes without copying or changing them", () => {
    const payload = Array.from({ length: 256 }, (_, i) => i);
    const data = message([0, 0, 0, 0, 0, 0, 0, 0], payload);
    const frame = decodeOutputFrame(data);
    assert.ok(frame);
    assert.deepEqual([...frame.bytes], payload);
    assert.equal(frame.bytes.buffer, data);
    assert.equal(frame.bytes.byteOffset, OUTPUT_HEADER_BYTES);
  });
});

describe("a control message from the daemon", () => {
  it("reads meta, with its offsets as exact numbers", () => {
    assert.deepEqual(parseServerControl(META), {
      type: "meta",
      generation: "g_8e71",
      first: 0n,
      next: 8192n,
      start: 0n,
      reset: true,
      truncated: false,
      cols: 108,
      rows: 24,
    });
  });

  it("reads a meta that resumes mid-stream after older output was dropped", () => {
    const msg = parseServerControl(
      metaWith({ first: "16384", next: "1064960", start: "16384", reset: false, truncated: true }),
    );
    assert.deepEqual(msg, {
      type: "meta",
      generation: "g_8e71",
      first: 16384n,
      next: 1064960n,
      start: 16384n,
      reset: false,
      truncated: true,
      cols: 108,
      rows: 24,
    });
  });

  it("takes a meta without `truncated` as not truncated", () => {
    const msg = parseServerControl(metaWith({ truncated: undefined }));
    assert.equal(msg?.type === "meta" && msg.truncated, false);
  });

  it("refuses a meta with a field missing or of the wrong kind", () => {
    const broken: Readonly<Record<string, unknown>>[] = [
      { generation: undefined },
      { generation: 7 },
      { first: undefined },
      { next: undefined },
      { start: undefined },
      // why: an offset sent as a JSON number would already have lost digits on the way
      { next: 8192 },
      { start: "-1" },
      { first: "0x0" },
      { reset: undefined },
      { reset: "true" },
      { cols: undefined },
      { rows: undefined },
      { cols: 0 },
      { rows: -24 },
      { cols: 108.5 },
      { rows: "24" },
    ];
    for (const over of broken) {
      assert.equal(parseServerControl(metaWith(over)), null, JSON.stringify(over));
    }
  });

  it("reads resized", () => {
    assert.deepEqual(parseServerControl('{"type":"resized","cols":106,"rows":21}'), {
      type: "resized",
      cols: 106,
      rows: 21,
    });
    assert.equal(parseServerControl('{"type":"resized","cols":106}'), null);
    assert.equal(parseServerControl('{"type":"resized","cols":"106","rows":21}'), null);
    assert.equal(parseServerControl('{"type":"resized","cols":106,"rows":0}'), null);
  });

  it("reads gap", () => {
    assert.deepEqual(parseServerControl('{"type":"gap","first":"16384","next":"1064960"}'), {
      type: "gap",
      first: 16384n,
      next: 1064960n,
    });
    assert.equal(parseServerControl('{"type":"gap","first":"16384"}'), null);
    assert.equal(parseServerControl('{"type":"gap","first":16384,"next":1064960}'), null);
  });

  it("reads exit with its code, its signal and its reason", () => {
    assert.deepEqual(parseServerControl('{"type":"exit","code":0,"signal":null,"reason":"process","next":"9216"}'), {
      type: "exit",
      next: 9216n,
      code: 0,
      signal: null,
      reason: "process",
    });
    assert.deepEqual(
      parseServerControl('{"type":"exit","code":null,"signal":"SIGKILL","reason":"killed","next":"9216"}'),
      { type: "exit", next: 9216n, code: null, signal: "SIGKILL", reason: "killed" },
    );
    assert.deepEqual(
      parseServerControl('{"type":"exit","code":null,"signal":null,"reason":"shutdown","next":"0"}'),
      { type: "exit", next: 0n, code: null, signal: null, reason: "shutdown" },
    );
    assert.deepEqual(parseServerControl('{"type":"exit","code":130,"signal":null,"reason":"process","next":"1"}'), {
      type: "exit",
      next: 1n,
      code: 130,
      signal: null,
      reason: "process",
    });
  });

  it("takes an exit without a reason as the shell ending on its own", () => {
    const msg = parseServerControl('{"type":"exit","code":1,"signal":null,"next":"5"}');
    assert.equal(msg?.type === "exit" && msg.reason, "process");
  });

  it("refuses an exit with a field missing or of the wrong kind", () => {
    for (const text of [
      '{"type":"exit","code":0,"signal":null,"reason":"process"}',
      '{"type":"exit","code":0,"signal":null,"reason":"process","next":9216}',
      '{"type":"exit","code":"0","signal":null,"reason":"process","next":"9216"}',
      '{"type":"exit","code":1.5,"signal":null,"reason":"process","next":"9216"}',
      '{"type":"exit","code":0,"signal":9,"reason":"process","next":"9216"}',
      '{"type":"exit","signal":null,"reason":"process","next":"9216"}',
      '{"type":"exit","code":0,"reason":"process","next":"9216"}',
    ]) {
      assert.equal(parseServerControl(text), null, text);
    }
  });

  it("reads ping and pong", () => {
    assert.deepEqual(parseServerControl('{"type":"ping","id":7}'), { type: "ping", id: 7 });
    assert.deepEqual(parseServerControl('{"type":"pong","id":7}'), { type: "pong", id: 7 });
    assert.equal(parseServerControl('{"type":"ping"}'), null);
    assert.equal(parseServerControl('{"type":"ping","id":"7"}'), null);
  });

  it("refuses text that is not JSON, JSON that is not an object, and kinds it does not know", () => {
    for (const text of [
      "",
      "meta",
      '{"type":"meta"',
      "null",
      "7",
      '"meta"',
      "[]",
      '[{"type":"ping","id":7}]',
      "{}",
      '{"type":7}',
      '{"type":"ack","next":"1"}',
      '{"type":"resize","cols":80,"rows":24}',
      '{"type":"title","text":"x"}',
      '{"TYPE":"ping","id":7}',
    ]) {
      assert.equal(parseServerControl(text), null, text);
    }
  });
});

describe("a control message to the daemon", () => {
  it("confirms drawn output with the offset as decimal text", () => {
    assert.equal(encodeAck(8192n), '{"type":"ack","next":"8192"}');
    assert.equal(encodeAck(0n), '{"type":"ack","next":"0"}');
  });

  it("confirms an offset past 2^53 without losing a digit", () => {
    assert.equal(encodeAck(9007199254740993n), '{"type":"ack","next":"9007199254740993"}');
    assert.equal(encodeAck(U64_MAX), '{"type":"ack","next":"18446744073709551615"}');
  });

  it("gives the screen size as whole numbers", () => {
    assert.equal(encodeResize(106, 21), '{"type":"resize","cols":106,"rows":21}');
  });

  it("answers a ping with its id", () => {
    assert.equal(encodePong(7), '{"type":"pong","id":7}');
  });

  it("stays under the 2 KiB the daemon allows a control message", () => {
    for (const text of [encodeAck(U64_MAX), encodeResize(MAX_COLS, MAX_ROWS), encodePong(Number.MAX_SAFE_INTEGER)]) {
      assert.ok(text.length < 2048, text);
    }
  });
});

describe("the subprotocols a terminal socket offers", () => {
  it("are the protocol itself and the ticket that admits it, in that order", () => {
    assert.deepEqual(socketProtocols("k3J-_x9"), ["helmroom.pty.v1", "ticket.k3J-_x9"]);
  });
});

describe("clampGrid", () => {
  it("leaves a size the daemon accepts alone", () => {
    assert.deepEqual(clampGrid(106, 21), { cols: 106, rows: 21 });
    assert.deepEqual(clampGrid(20, 4), { cols: 20, rows: 4 });
    assert.deepEqual(clampGrid(400, 160), { cols: 400, rows: 160 });
  });

  it("raises a size that is too small and lowers one that is too large", () => {
    assert.deepEqual(clampGrid(19, 3), { cols: 20, rows: 4 });
    assert.deepEqual(clampGrid(0, 0), { cols: 20, rows: 4 });
    assert.deepEqual(clampGrid(-5, -5), { cols: 20, rows: 4 });
    assert.deepEqual(clampGrid(401, 161), { cols: 400, rows: 160 });
    assert.deepEqual(clampGrid(100000, 100000), { cols: 400, rows: 160 });
  });

  it("holds each side on its own", () => {
    assert.deepEqual(clampGrid(10, 50), { cols: 20, rows: 50 });
    assert.deepEqual(clampGrid(120, 500), { cols: 120, rows: 160 });
  });

  it("drops a part of a cell, since the shell counts whole ones", () => {
    assert.deepEqual(clampGrid(106.9, 21.9), { cols: 106, rows: 21 });
  });
});

describe("input for the shell", () => {
  it("is typed text as UTF-8", () => {
    assert.deepEqual([...encodeTextInput("ls\r")], [0x6c, 0x73, 0x0d]);
    assert.deepEqual([...encodeTextInput("é")], [0xc3, 0xa9]);
    assert.deepEqual([...encodeTextInput("😀")], [0xf0, 0x9f, 0x98, 0x80]);
    // Ctrl+C is the single byte the shell reads as an interrupt
    assert.deepEqual([...encodeTextInput("\u0003")], [3]);
  });

  it("is one byte per character for the emulator's raw reports", () => {
    // as UTF-8 the first of these would become two bytes
    assert.deepEqual([...encodeBinaryInput("\u00ff\u0000a\u001b[M")], [255, 0, 97, 27, 91, 77]);
  });

  it("is sent as it is when it fits one message", () => {
    const small = new Uint8Array(MAX_INPUT_FRAME_BYTES).fill(7);
    const frames = splitInput(small);
    assert.equal(frames.length, 1);
    assert.equal(frames[0], small);
  });

  it("is nothing at all when there is nothing to send", () => {
    assert.deepEqual(splitInput(new Uint8Array(0)), []);
  });

  it("is cut at the largest message the daemon takes", () => {
    assert.deepEqual(
      splitInput(new Uint8Array(MAX_INPUT_FRAME_BYTES + 1)).map((f) => f.length),
      [4096, 1],
    );
    assert.deepEqual(
      splitInput(new Uint8Array(2 * MAX_INPUT_FRAME_BYTES)).map((f) => f.length),
      [4096, 4096],
    );
    assert.deepEqual(
      splitInput(new Uint8Array(10000)).map((f) => f.length),
      [4096, 4096, 1808],
    );
  });

  it("keeps every byte, in order, across the cuts", () => {
    const paste = Uint8Array.from({ length: 3 * MAX_INPUT_FRAME_BYTES + 123 }, (_, i) => (i * 31 + 7) % 251);
    const frames = splitInput(paste);
    assert.ok(frames.every((f) => f.length > 0 && f.length <= MAX_INPUT_FRAME_BYTES));
    assert.deepEqual(
      frames.flatMap((f) => [...f]),
      [...paste],
    );
  });

  it("can be cut at another size", () => {
    assert.deepEqual(
      splitInput(Uint8Array.of(1, 2, 3, 4, 5, 6, 7), 3).map((f) => [...f]),
      [[1, 2, 3], [4, 5, 6], [7]],
    );
  });
});
