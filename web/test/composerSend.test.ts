import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  MESSAGE_MAX_BYTES,
  draftAfterSend,
  isImeComposing,
  messageTooLargeError,
} from "../src/lib/composerSend";

const utf8Bytes = (text: string): number => new TextEncoder().encode(text).length;

describe("messageTooLargeError", () => {
  it("accepts empty and ordinary messages", () => {
    assert.equal(messageTooLargeError(""), null);
    assert.equal(messageTooLargeError("hello"), null);
    assert.equal(messageTooLargeError("a".repeat(100_000)), null);
  });

  it("accepts exactly 1 MiB of ASCII and rejects one byte more", () => {
    const atLimit = "a".repeat(MESSAGE_MAX_BYTES);
    assert.equal(utf8Bytes(atLimit), MESSAGE_MAX_BYTES);
    assert.equal(messageTooLargeError(atLimit), null);
    const over = messageTooLargeError(`${atLimit}a`);
    assert.ok(over);
    assert.match(over, /over the 1 MiB limit/);
  });

  it("counts bytes, not characters, for two-byte text", () => {
    const half = MESSAGE_MAX_BYTES / 2;
    const atLimit = "é".repeat(half);
    assert.equal(utf8Bytes(atLimit), MESSAGE_MAX_BYTES);
    assert.equal(messageTooLargeError(atLimit), null);
    assert.ok(messageTooLargeError(`${atLimit}é`));
    // one more ASCII byte also tips it over
    assert.ok(messageTooLargeError(`${atLimit}a`));
  });

  it("counts bytes for three-byte text at the boundary", () => {
    const chars = Math.floor(MESSAGE_MAX_BYTES / 3);
    const base = "漢".repeat(chars);
    const padding = "a".repeat(MESSAGE_MAX_BYTES - chars * 3);
    const atLimit = `${base}${padding}`;
    assert.equal(utf8Bytes(atLimit), MESSAGE_MAX_BYTES);
    assert.equal(messageTooLargeError(atLimit), null);
    assert.ok(messageTooLargeError(`${atLimit}a`));
  });

  it("counts an emoji as four bytes even though it is two UTF-16 units", () => {
    const emoji = "😀";
    assert.equal(emoji.length, 2);
    assert.equal(utf8Bytes(emoji), 4);
    const atLimit = emoji.repeat(MESSAGE_MAX_BYTES / 4);
    assert.equal(utf8Bytes(atLimit), MESSAGE_MAX_BYTES);
    assert.equal(messageTooLargeError(atLimit), null);
    assert.ok(messageTooLargeError(`${atLimit}${emoji}`));
  });

  it("handles joined emoji sequences and combining marks", () => {
    const family = "👨‍👩‍👧‍👦";
    const perUnit = utf8Bytes(family);
    const count = Math.floor(MESSAGE_MAX_BYTES / perUnit);
    const under = family.repeat(count);
    assert.ok(utf8Bytes(under) <= MESSAGE_MAX_BYTES);
    assert.equal(messageTooLargeError(under), null);
    assert.ok(messageTooLargeError(family.repeat(count + 1)));
  });

  it("never rejects a message whose UTF-16 length is a third of the limit or less", () => {
    // the fast path skips encoding; it must stay correct for the widest characters
    const widest = "漢".repeat(Math.floor(MESSAGE_MAX_BYTES / 3));
    assert.ok(widest.length * 3 <= MESSAGE_MAX_BYTES);
    assert.equal(messageTooLargeError(widest), null);
  });

  it("does not throw on a lone surrogate", () => {
    const lone = "\ud83d".repeat(MESSAGE_MAX_BYTES);
    assert.doesNotThrow(() => messageTooLargeError(lone));
    assert.ok(messageTooLargeError(lone));
  });

  it("reports a size that is never shown as within the limit", () => {
    const barelyOver = messageTooLargeError("a".repeat(MESSAGE_MAX_BYTES + 1));
    assert.ok(barelyOver);
    assert.match(barelyOver, /^Message is 1\.01 MiB/);
    const double = messageTooLargeError("a".repeat(MESSAGE_MAX_BYTES * 2));
    assert.ok(double);
    assert.match(double, /^Message is 2\.00 MiB/);
  });
});

describe("draftAfterSend", () => {
  it("clears the composer when nothing was typed during the send", () => {
    assert.equal(draftAfterSend("hello", "hello"), "");
  });

  it("keeps text typed after the send started", () => {
    assert.equal(draftAfterSend("hello world", "hello"), "world");
    assert.equal(draftAfterSend("hello\n\nnext line", "hello"), "next line");
  });

  it("leaves the draft alone when it no longer starts with what was sent", () => {
    assert.equal(draftAfterSend("rewritten", "hello"), "rewritten");
    assert.equal(draftAfterSend("", "hello"), "");
    assert.equal(draftAfterSend("hell", "hello"), "hell");
  });

  it("keeps emoji typed during the send intact", () => {
    assert.equal(draftAfterSend("ok 😀 then 👨‍👩‍👧‍👦", "ok 😀"), "then 👨‍👩‍👧‍👦");
  });

  it("handles a megabyte draft without changing the remainder", () => {
    const sent = "x".repeat(MESSAGE_MAX_BYTES);
    assert.equal(draftAfterSend(`${sent} tail`, sent), "tail");
    assert.equal(draftAfterSend(sent, sent), "");
  });

  it("treats an empty sent text as nothing to remove", () => {
    assert.equal(draftAfterSend("still typing", ""), "still typing");
  });
});

describe("isImeComposing", () => {
  it("is true while the browser reports composition", () => {
    assert.equal(isImeComposing({ keyCode: 13, nativeEvent: { isComposing: true } }), true);
  });

  it("is true for the Safari key code that confirms a candidate", () => {
    assert.equal(isImeComposing({ keyCode: 229, nativeEvent: { isComposing: false } }), true);
  });

  it("is false for a plain Enter", () => {
    assert.equal(isImeComposing({ keyCode: 13, nativeEvent: { isComposing: false } }), false);
  });
});
