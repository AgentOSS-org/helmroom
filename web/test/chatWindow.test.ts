import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  CHAT_WINDOW_MAX,
  CHAT_WINDOW_NEWER_STEP,
  CHAT_WINDOW_STEP,
  CHAT_WINDOW_TAIL_MAX,
  chatWindowOf,
  newerWindowStart,
  olderWindowStart,
  tailCountAtBottom,
} from "../src/lib/chatWindow";

describe("how many messages stay drawn at the bottom of a room", () => {
  it("keeps a reader who never scrolled back at what they were shown", () => {
    assert.equal(tailCountAtBottom(CHAT_WINDOW_STEP, CHAT_WINDOW_STEP, false), CHAT_WINDOW_STEP);
    assert.equal(tailCountAtBottom(50, 50, false), 50);
  });

  it("never drops below one step", () => {
    assert.equal(tailCountAtBottom(3, 3, false), CHAT_WINDOW_STEP);
    assert.equal(tailCountAtBottom(0, 0, true), CHAT_WINDOW_STEP);
  });

  it("caps a long read-back so the room does not keep hundreds of messages drawn", () => {
    assert.equal(tailCountAtBottom(400, 400, false), CHAT_WINDOW_TAIL_MAX);
    assert.equal(tailCountAtBottom(1_000, 50, true), CHAT_WINDOW_TAIL_MAX);
  });

  it("counts what is on screen, not what was asked for, after a held window grew with new messages", () => {
    // the reader asked for 50, stayed scrolled back while 20 more arrived, then returned to the bottom
    assert.equal(tailCountAtBottom(70, 50, true), 70);
    assert.equal(tailCountAtBottom(70, 50, false), 50);
  });
});

describe("which messages of a long room are drawn", () => {
  it("draws the latest ones while the reader is at the end", () => {
    assert.deepEqual(chatWindowOf(400, -1, 25), { start: 375, end: 400 });
    assert.deepEqual(chatWindowOf(10, -1, 25), { start: 0, end: 10 });
    assert.deepEqual(chatWindowOf(0, -1, 25), { start: 0, end: 0 });
  });

  it("keeps the first drawn message where it is while the reader is further up", () => {
    assert.deepEqual(chatWindowOf(400, 350, 25), { start: 350, end: 400 });
    assert.deepEqual(chatWindowOf(420, 350, 25), { start: 350, end: 420 }, "new messages join at the end");
  });

  it("never draws more than 300, whatever was asked for or however far back the reader goes", () => {
    assert.equal(CHAT_WINDOW_MAX, 300);
    assert.deepEqual(chatWindowOf(1000, -1, 5000), { start: 700, end: 1000 });
    let view = chatWindowOf(1000, -1, CHAT_WINDOW_STEP);
    for (let i = 0; i < 60; i += 1) {
      view = chatWindowOf(1000, olderWindowStart(view), CHAT_WINDOW_STEP);
      assert.ok(view.end - view.start <= CHAT_WINDOW_MAX);
    }
    assert.deepEqual(view, { start: 0, end: 300 });
  });

  it("gives the newer messages back step by step on the way down, until the end is drawn again", () => {
    let view = chatWindowOf(1000, 0, CHAT_WINDOW_STEP);
    const ends: number[] = [];
    while (view.end < 1000) {
      const start = newerWindowStart(view, 1000);
      assert.ok(start - view.start <= CHAT_WINDOW_NEWER_STEP && start > view.start);
      view = chatWindowOf(1000, start, CHAT_WINDOW_STEP);
      ends.push(view.end);
    }
    assert.equal(ends.at(-1), 1000);
    assert.equal(view.start, 700);
    assert.equal(newerWindowStart(view, 1000), 700, "there is nothing newer to bring back");
  });
});
