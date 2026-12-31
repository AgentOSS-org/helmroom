import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { ComponentProps } from "react";
import {
  FakeElement,
  FakeEvent,
  FakeTextControl,
  installFakeDom,
  pressBackspace,
  pressEnter,
  typeText,
} from "./helpers/fakeDom";
import { installRenderCounter } from "./helpers/renderCounter";

// why: React looks at the document once, as it loads, so the test document has to be in place first
const win = installFakeDom();
const renders = installRenderCounter();
const { act, createElement, useState } = await import("react");
const { createRoot } = await import("react-dom/client");
const { ChatComposer } = await import("../src/components/ChatRoom");
const { getRoomAttachments, getRoomDraft, updateRoomAttachments } = await import(
  "../src/lib/chatComposerStore"
);
const { TYPING_ATTRIBUTE, TYPING_HOLD_MS, watchTyping } = await import("../src/lib/typingPause");
renders.watch("ChatComposer", ChatComposer);

const mounted: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
});

type ComposerProps = ComponentProps<typeof ChatComposer>;
type SendPayload = Parameters<ComposerProps["onSendChat"]>[0];

let nextRoom = 1;

/** Mounts the real message box under a parent that can draw again on demand. */
async function mountComposer(over: Partial<ComposerProps> = {}) {
  const roomKey = `m-${nextRoom}:captain`;
  nextRoom += 1;
  const sent: SendPayload[] = [];
  const errors: (string | null)[] = [];
  const pastes: unknown[] = [];
  const keys: unknown[] = [];
  const afterSend: string[] = [];
  const failed: string[] = [];
  const props: ComposerProps = {
    roomKey,
    missionId: "m-1",
    activeWorkerId: null,
    activeName: "Ada",
    isTerminalWorker: false,
    hasAnyConnectedPlan: true,
    isCurrentProviderConnected: true,
    awaitingReply: false,
    cancellingTurn: false,
    hasUploadAttachment: false,
    hasCancelTurn: false,
    onAttachFiles: () => {},
    onSendChat: async (payload) => {
      sent.push(payload);
    },
    onCancelTurn: async () => {},
    onAfterSend: (key) => {
      afterSend.push(key);
    },
    onSendFailed: (key) => {
      failed.push(key);
    },
    onComposerError: (msg) => {
      errors.push(msg);
    },
    onClipboardPaste: (e) => {
      pastes.push(e);
    },
    onClipboardKeyDown: (e) => {
      keys.push(e);
    },
    ...over,
  };
  let redrawParent: () => void = () => {};
  function Parent() {
    const [, setTick] = useState(0);
    redrawParent = () => setTick((n) => n + 1);
    return createElement(ChatComposer, props);
  }
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);
  await act(async () => {
    root.render(createElement(Parent));
  });
  const box = host.querySelector("textarea.composer-input");
  const mirror = host.querySelector(".composer-grow-mirror");
  const wrapper = host.querySelector(".composer-grow");
  const form = host.querySelector("form.composer-box");
  const sendButton = host.querySelector("button.composer-send-circle");
  assert.ok(box instanceof FakeTextControl);
  assert.ok(mirror && wrapper && form && sendButton);
  let live = true;
  const unmount = async () => {
    if (live) {
      live = false;
      await act(async () => {
        root.unmount();
      });
      host.remove();
    }
  };
  mounted.push(unmount);
  renders.reset();
  return {
    roomKey,
    host,
    box,
    mirror,
    wrapper,
    form,
    sendButton,
    sent,
    errors,
    pastes,
    keys,
    afterSend,
    failed,
    redrawParent: () => redrawParent(),
    unmount,
  };
}

/** Everything the page measured or restyled anywhere inside the message box. */
function layoutWork(root: FakeElement): string[] {
  const out: string[] = [];
  for (const el of [root, ...root.querySelectorAll("*")]) {
    for (const read of el.layoutReads) {
      out.push(`${el.localName} read ${read}`);
    }
    for (const write of el.styleWrites) {
      out.push(`${el.localName} wrote style ${write.property}=${write.value}`);
    }
  }
  return out;
}

describe("the message box sizes itself with a hidden copy, not with script", () => {
  it("draws the text box and an aria-hidden copy of the draft side by side in one wrapper", async () => {
    const c = await mountComposer();
    assert.deepEqual(
      c.wrapper.children.map((el) => `${el.localName}.${el.className}`),
      ["textarea.composer-input", "div.composer-grow-mirror"],
    );
    assert.equal(c.mirror.getAttribute("aria-hidden"), "true");
    assert.equal(c.box.getAttribute("rows"), "1");
    assert.equal(c.box.getAttribute("aria-label"), "Message Ada");
    assert.equal(c.mirror.textContent, " ");
  });

  it("keeps the copy equal to the draft through typing, new lines, and backspacing", async () => {
    const c = await mountComposer();
    await act(async () => {
      typeText(c.box, "hi");
    });
    assert.equal(c.mirror.textContent, "hi ");
    await act(async () => {
      pressEnter(c.box, { shiftKey: true });
    });
    assert.equal(c.box.value, "hi\n");
    assert.equal(c.mirror.textContent, "hi\n ");
    await act(async () => {
      typeText(c.box, "there");
    });
    assert.equal(c.mirror.textContent, "hi\nthere ");
    await act(async () => {
      pressBackspace(c.box, 6);
    });
    assert.equal(c.box.value, "hi");
    assert.equal(c.mirror.textContent, "hi ");
    await act(async () => {
      pressBackspace(c.box, 2);
    });
    assert.equal(c.mirror.textContent, " ");
  });

  it("never reads a size or writes an inline style while typing, adding lines, and backspacing", async () => {
    const c = await mountComposer();
    assert.deepEqual(layoutWork(c.form), [], "mounting measured nothing");
    await act(async () => {
      for (let line = 0; line < 14; line += 1) {
        typeText(c.box, "the quick brown fox jumps over the lazy dog");
        pressEnter(c.box, { shiftKey: true });
      }
    });
    assert.equal(c.box.value.split("\n").length, 15);
    await act(async () => {
      pressBackspace(c.box, 400);
    });
    await act(async () => {
      typeText(c.box, "and grows again");
      pressBackspace(c.box, 1_000);
    });
    assert.equal(c.box.value, "");
    assert.deepEqual(layoutWork(c.form), []);
    assert.equal(c.box.hasAttribute("style"), false);
    assert.equal(c.mirror.hasAttribute("style"), false);
  });

  it("draws once for each keystroke and not at all when its parent draws", async () => {
    const c = await mountComposer();
    await act(async () => {
      typeText(c.box, "0123456789");
    });
    assert.equal(renders.count("ChatComposer"), 10);
    await act(async () => {
      pressBackspace(c.box, 4);
    });
    assert.equal(renders.count("ChatComposer"), 14);
    renders.reset();
    for (let i = 0; i < 50; i += 1) {
      await act(async () => {
        c.redrawParent();
      });
    }
    assert.equal(renders.count("ChatComposer"), 0);
    assert.equal(c.box.value, "012345");
  });

  it("keeps the same text box, its focus, and its caret while the parent draws", async () => {
    const c = await mountComposer();
    c.box.focus();
    await act(async () => {
      typeText(c.box, "draft");
    });
    c.box.setSelectionRange(2, 2);
    await act(async () => {
      c.redrawParent();
    });
    assert.equal(c.host.querySelector("textarea.composer-input"), c.box);
    assert.equal(win.document.activeElement, c.box);
    assert.equal(c.box.selectionStart, 2);
  });
});

describe("busy indicators hold still while the user types", () => {
  const root = win.document.documentElement;
  const settled = () => new Promise((r) => setTimeout(r, TYPING_HOLD_MS + 80));

  it("marks the page from the first keystroke until shortly after the last, and not when only its parent draws", async (t) => {
    // the app starts this watch for the whole page in main.tsx
    t.after(watchTyping(win.document as unknown as Document));
    const c = await mountComposer();
    await settled();
    assert.equal(root.hasAttribute(TYPING_ATTRIBUTE), false);
    await act(async () => {
      c.redrawParent();
    });
    assert.equal(root.hasAttribute(TYPING_ATTRIBUTE), false);
    await act(async () => {
      typeText(c.box, "h");
    });
    assert.equal(root.hasAttribute(TYPING_ATTRIBUTE), true);
    await act(async () => {
      typeText(c.box, "ello");
      pressBackspace(c.box, 2);
    });
    assert.equal(root.hasAttribute(TYPING_ATTRIBUTE), true);
    await settled();
    assert.equal(root.hasAttribute(TYPING_ATTRIBUTE), false);
    assert.equal(c.box.value, "hel");
  });
});

describe("the message box keeps its keyboard behaviour", () => {
  it("sends on Enter, adds a line on Shift+Enter, and clears what was sent", async () => {
    const c = await mountComposer();
    await act(async () => {
      typeText(c.box, "  hello");
    });
    let cancelled = true;
    await act(async () => {
      cancelled = pressEnter(c.box, { shiftKey: true });
    });
    assert.equal(cancelled, false, "Shift+Enter is left to the browser");
    assert.equal(c.sent.length, 0);
    await act(async () => {
      typeText(c.box, "there ");
    });
    await act(async () => {
      cancelled = pressEnter(c.box);
    });
    assert.equal(cancelled, true, "Enter is taken by the box");
    assert.deepEqual(c.sent, [{ mission_id: "m-1", target_worker_id: null, body: "hello\nthere" }]);
    assert.equal(c.box.value, "");
    assert.equal(getRoomDraft(c.roomKey), "");
    assert.deepEqual(c.afterSend, [c.roomKey]);
  });

  it("sends nothing for an empty or blank draft", async () => {
    const c = await mountComposer();
    await act(async () => {
      pressEnter(c.box);
    });
    await act(async () => {
      typeText(c.box, "   ");
      pressEnter(c.box);
    });
    assert.equal(c.sent.length, 0);
  });

  it("leaves Enter to the input method while it is composing", async () => {
    const c = await mountComposer();
    await act(async () => {
      typeText(c.box, "ni");
    });
    let cancelled = true;
    await act(async () => {
      cancelled = pressEnter(c.box, { isComposing: true });
    });
    assert.equal(cancelled, false);
    await act(async () => {
      // Safari reports the confirming key as code 229 after composition has ended
      cancelled = pressEnter(c.box, { isComposing: true, keyCode: 229 });
    });
    assert.equal(cancelled, false);
    assert.equal(c.sent.length, 0);
    assert.equal(c.box.value, "ni");
  });

  it("hands paste and key events to the room", async () => {
    const c = await mountComposer();
    await act(async () => {
      c.box.dispatchEvent(new FakeEvent("paste", { clipboardData: null }));
      typeText(c.box, "v");
    });
    assert.equal(c.pastes.length, 1);
    assert.equal(c.keys.length, 1);
  });

  it("disables the box for a crewmate that has been spun down", async () => {
    const c = await mountComposer({ isTerminalWorker: true });
    assert.equal(c.box.disabled, true);
    assert.match(c.box.placeholder, /spun down/);
  });
});

describe("sending never locks the message box", () => {
  it("stays enabled while a send is pending and keeps what is typed meanwhile", async () => {
    let finish: () => void = () => {};
    const started: SendPayload[] = [];
    const c = await mountComposer({
      onSendChat: (payload) => {
        started.push(payload);
        return new Promise<void>((resolve) => {
          finish = resolve;
        });
      },
    });
    await act(async () => {
      typeText(c.box, "first");
    });
    await act(async () => {
      pressEnter(c.box);
    });
    assert.equal(started.length, 1);
    assert.equal(c.box.disabled, false, "the text box is never disabled by a pending send");
    assert.equal(c.sendButton.disabled, true);
    assert.equal(c.sendButton.getAttribute("aria-label"), "Sending message");
    assert.equal(c.box.value, "", "the message is in the room by now, so the box is free for the next one");
    assert.deepEqual(c.afterSend, [c.roomKey]);

    await act(async () => {
      typeText(c.box, "and more");
      pressBackspace(c.box, 1);
    });
    assert.equal(c.box.value, "and mor");
    await act(async () => {
      pressEnter(c.box);
    });
    assert.equal(started.length, 1, "a second Enter does not send twice");

    await act(async () => {
      finish();
    });
    assert.equal(c.box.value, "and mor", "what was typed meanwhile stays");
    assert.equal(c.sendButton.getAttribute("aria-label"), "Send message");
    assert.deepEqual(layoutWork(c.form), []);
  });

  it("puts the text back above what was typed meanwhile when a send fails", async () => {
    let fail: (why: Error) => void = () => {};
    const c = await mountComposer({
      onSendChat: () =>
        new Promise<void>((_resolve, reject) => {
          fail = reject;
        }),
    });
    await act(async () => {
      typeText(c.box, "first");
    });
    await act(async () => {
      pressEnter(c.box);
    });
    await act(async () => {
      typeText(c.box, "second");
    });
    await act(async () => {
      fail(new Error("The daemon went away."));
    });
    assert.equal(c.box.value, "first\nsecond");
    assert.deepEqual(c.failed, [c.roomKey]);
    assert.deepEqual(c.errors, [null, "The daemon went away."]);
  });

  it("takes the attached files along with the message, and gives them back when it fails", async () => {
    const file = {
      localId: "att-1",
      name: "plan.md",
      mimeType: "text/markdown",
      sizeBytes: 3,
      previewUrl: null,
      status: "ready" as const,
      uploaded: { rel_path: "chat/plan.md", name: "plan.md", mime_type: "text/markdown", size_bytes: 3 },
      error: null,
    };
    let fail: (why: Error) => void = () => {};
    const sent: SendPayload[] = [];
    const c = await mountComposer({
      onSendChat: (payload) => {
        sent.push(payload);
        return new Promise<void>((_resolve, reject) => {
          fail = reject;
        });
      },
    });
    await act(async () => {
      updateRoomAttachments(c.roomKey, () => [file]);
    });
    await act(async () => {
      pressEnter(c.box);
    });
    assert.deepEqual(sent[0]?.attachments, [file.uploaded]);
    assert.equal(getRoomAttachments(c.roomKey).length, 0);
    await act(async () => {
      fail(new Error("no"));
    });
    assert.deepEqual(getRoomAttachments(c.roomKey), [file]);
  });

  it("keeps the draft when a send fails or times out, reports why, and can send again", async () => {
    let attempts = 0;
    const delivered: SendPayload[] = [];
    const c = await mountComposer({
      onSendChat: async (payload) => {
        attempts += 1;
        if (attempts === 1) {
          throw new Error("The daemon did not answer within 25 seconds.");
        }
        delivered.push(payload);
      },
    });
    await act(async () => {
      typeText(c.box, "keep me");
    });
    await act(async () => {
      pressEnter(c.box);
    });
    assert.equal(c.box.value, "keep me");
    assert.equal(getRoomDraft(c.roomKey), "keep me");
    assert.equal(c.box.disabled, false);
    assert.equal(c.sendButton.disabled, false);
    assert.deepEqual(c.errors, [null, "The daemon did not answer within 25 seconds."]);

    await act(async () => {
      typeText(c.box, "!");
    });
    await act(async () => {
      pressEnter(c.box);
    });
    assert.deepEqual(delivered.map((p) => p.body), ["keep me!"]);
    assert.equal(c.box.value, "");
  });

  it("keeps the draft when the room is closed and opened again", async () => {
    const first = await mountComposer();
    await act(async () => {
      typeText(first.box, "unsent thought");
    });
    await first.unmount();
    nextRoom -= 1;
    const again = await mountComposer();
    assert.equal(again.roomKey, first.roomKey);
    assert.equal(again.box.value, "unsent thought");
    assert.equal(again.mirror.textContent, "unsent thought ");
  });
});
