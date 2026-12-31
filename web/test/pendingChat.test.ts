import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { ChatAttachment, ChatMessage } from "../src/api/types";
import { createSentEchoes, makePendingMessage, messageRowKey, settlePending } from "../src/lib/pendingChat";
import { makeMessage } from "./helpers/fixtures";

const file = (name: string): ChatAttachment => ({
  rel_path: `uploads/${name}`,
  name,
  mime_type: "text/plain",
  size_bytes: 3,
});
const pending = (body: string, attachments: readonly ChatAttachment[] = [], workerId: string | null = null) =>
  makePendingMessage({ missionId: "m-1", workerId, body, attachments });
/** The daemon's copy of a message sent just now. */
const stored = (id: string, body: string, over: Partial<ChatMessage> = {}) =>
  makeMessage(id, "m-1", { body, created_at: Math.floor(Date.now() / 1000), ...over });

describe("makePendingMessage", () => {
  it("looks like the daemon's copy will, with an id of its own", () => {
    const [a, b] = [pending("  hello \n"), pending("hello")];
    assert.equal(a.body, "hello");
    assert.equal(a.sender_role, "human");
    assert.equal(a.sending, true);
    assert.notEqual(a.id, b.id);
    assert.equal(messageRowKey(a), a.id);
  });
});

describe("settlePending", () => {
  it("gives the daemon's copy the row of the message it confirms", () => {
    const sent = pending("hello");
    const res = settlePending([sent], [], [stored("c-1", "hello")]);
    assert.deepEqual(res.pending, []);
    assert.equal(res.messages[0]!.id, "c-1");
    assert.equal(messageRowKey(res.messages[0]!), sent.id);
  });

  it("matches two equal messages one to one, the earlier first", () => {
    const [a, b] = [pending("again"), pending("again")];
    const one = settlePending([a, b], [], [stored("c-1", "again")]);
    assert.deepEqual(one.pending, [b]);
    const two = settlePending(one.pending, one.messages, [...one.messages, stored("c-2", "again")]);
    assert.deepEqual(two.pending, []);
    assert.deepEqual(two.messages.map(messageRowKey), [a.id, b.id]);
  });

  it("leaves a message waiting when only an old, equal one is there", () => {
    const sent = pending("yes");
    const before = [stored("c-1", "yes")];
    assert.deepEqual(settlePending([sent], before, [...before, stored("c-2", "no")]).pending, [sent]);
    const old = stored("c-0", "yes", { created_at: sent.created_at - 3600 });
    assert.deepEqual(settlePending([sent], [], [old]).pending, [sent]);
  });

  it("does not take an agent's words, or a message with other files, for its own", () => {
    const sent = pending("see this", [file("a.txt")]);
    const others = [
      stored("c-1", "see this", { sender_role: "captain", attachments: [file("a.txt")] }),
      stored("c-2", "see this", { attachments: [file("b.txt")] }),
      stored("c-3", "see this"),
    ];
    assert.deepEqual(settlePending([sent], [], others).pending, [sent]);
    assert.deepEqual(
      settlePending([sent], [], [stored("c-4", "see this", { attachments: [file("a.txt")] })]).pending,
      [],
    );
  });
});

describe("createSentEchoes", () => {
  const line = (summary: string, over = {}) => ({
    mission_id: "m-1",
    worker_id: null,
    actor_type: "operator",
    summary,
    ...over,
  });

  it("knows the daemon's line about a message sent here, once", () => {
    const echoes = createSentEchoes();
    echoes.expect(pending("hello there"));
    assert.equal(echoes.take(line("You -> Captain m-1: hello there")), true);
    assert.equal(echoes.take(line("You -> Captain m-1: hello there")), false);
  });

  it("knows a long message by its first 120 characters, counted as the daemon counts them", () => {
    const echoes = createSentEchoes();
    const body = "🦀".repeat(200);
    echoes.expect(pending(body));
    assert.equal(echoes.take(line(`You -> Captain m-1: ${"🦀".repeat(120)}`)), true);
  });

  it("knows a message with files and no text by the file names", () => {
    const echoes = createSentEchoes();
    echoes.expect(pending("", [file("a.txt")]));
    echoes.expect(pending("", [file("a.txt"), file("b.txt")]));
    assert.equal(echoes.take(line("You -> X: [attached 2 files: a.txt, b.txt]")), true);
    assert.equal(echoes.take(line("You -> X: [attached 1 file: a.txt]")), true);
  });

  it("leaves alone what others said, what is in another room, and what nobody here sent", () => {
    const echoes = createSentEchoes();
    echoes.expect(pending("hello"));
    assert.equal(echoes.take(null), false);
    assert.equal(echoes.take(line("Captain m-1 -> You: hello", { actor_type: "captain" })), false);
    assert.equal(echoes.take(line("You -> Crew: hello", { worker_id: "w-1" })), false);
    assert.equal(echoes.take(line("You -> Captain m-1: hello world")), false);
    assert.equal(echoes.take(line("You -> Captain m-1: hello")), true);
  });

  it("stops waiting when the send failed, and after a minute", () => {
    let now = 0;
    const echoes = createSentEchoes(() => now);
    echoes.expect(pending("one"))();
    assert.equal(echoes.take(line("You -> X: one")), false);
    echoes.expect(pending("two"));
    now = 60_001;
    assert.equal(echoes.take(line("You -> X: two")), false);
  });
});
