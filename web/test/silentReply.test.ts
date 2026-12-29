import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MessageBubbleRow } from "../src/components/ChatRoom";
import { isSilentReplyBody, SILENT_RECEIPT_LABEL } from "../src/lib/silentReply";
import type { ChatMessage } from "../src/api/types";

function makeMessage(overrides: Partial<ChatMessage> = {}): ChatMessage {
  return {
    id: "chat-1",
    workspace_id: "default",
    mission_id: "m-1",
    room_worker_id: null,
    from_worker_id: null,
    to_worker_id: null,
    from_mission_id: null,
    to_mission_id: null,
    sender_name: "Nova",
    sender_role: "captain",
    recipient_name: "You",
    relation: "agent_reply",
    body: "[SILENT]",
    attachments: [],
    created_at: 1_798_570_000,
    ...overrides,
  };
}

describe("isSilentReplyBody", () => {
  it("recognizes single, case-variant, backtick, fenced, and multi-block [SILENT]", () => {
    assert.equal(isSilentReplyBody("[SILENT]"), true);
    assert.equal(isSilentReplyBody(" [silent] "), true);
    assert.equal(isSilentReplyBody("`[SILENT]`"), true);
    assert.equal(isSilentReplyBody("``[Silent]``\n"), true);
    assert.equal(isSilentReplyBody("[SILENT]\n\n[SILENT]"), true);
    assert.equal(isSilentReplyBody("[SILENT]\r\n`[silent]`\r\n"), true);
    assert.equal(isSilentReplyBody("```\n[SILENT]\n```"), true);
  });

  it("rejects empty text and normal prose containing SILENT", () => {
    assert.equal(isSilentReplyBody(""), false);
    assert.equal(isSilentReplyBody("   \n\t "), false);
    assert.equal(isSilentReplyBody("SILENT"), false);
    assert.equal(isSilentReplyBody("[SILENT] done"), false);
    assert.equal(isSilentReplyBody("Note: [SILENT]"), false);
    assert.equal(isSilentReplyBody("[SILENT]\nActual reply"), false);
    assert.equal(isSilentReplyBody("```\n```"), false);
  });
});

describe("MessageBubbleRow silent receipt rendering", () => {
  it("renders a compact read receipt instead of raw [SILENT] for agent turns", () => {
    const html = renderToStaticMarkup(
      createElement(MessageBubbleRow, {
        message: makeMessage({ body: "[SILENT]\n\n[SILENT]" }),
        missionId: "m-1",
        captainAvatar: "captain",
        activeWorkerName: null,
        activeWorkerAvatar: null,
      }),
    );
    assert.match(html, /data-silent-receipt="true"/);
    assert.match(html, new RegExp(SILENT_RECEIPT_LABEL));
    assert.match(html, /Nova/);
    assert.doesNotMatch(html, /\[SILENT\]/);
  });

  it("keeps human messages and messages with attachments as normal bubbles", () => {
    const humanHtml = renderToStaticMarkup(
      createElement(MessageBubbleRow, {
        message: makeMessage({
          sender_name: "You",
          sender_role: "human",
          relation: "human_direct",
          body: "[SILENT]",
        }),
        missionId: "m-1",
        captainAvatar: "captain",
        activeWorkerName: null,
        activeWorkerAvatar: null,
      }),
    );
    assert.doesNotMatch(humanHtml, /data-silent-receipt="true"/);
    assert.match(humanHtml, /\[SILENT\]/);

    const normalAgentHtml = renderToStaticMarkup(
      createElement(MessageBubbleRow, {
        message: makeMessage({ body: "All tests pass." }),
        missionId: "m-1",
        captainAvatar: "captain",
        activeWorkerName: null,
        activeWorkerAvatar: null,
      }),
    );
    assert.doesNotMatch(normalAgentHtml, /data-silent-receipt="true"/);
    assert.match(normalAgentHtml, /All tests pass\./);
  });
});
