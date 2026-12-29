import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { CHAT_WINDOW_STEP, CHAT_WINDOW_TAIL_MAX, tailCountAtBottom } from "../src/lib/chatWindow";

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
