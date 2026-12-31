import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { FunctionComponentElement } from "react";
import type { ChatCard } from "../src/api/types";
import { FakeEvent, installFakeDom, type FakeElement } from "./helpers/fakeDom";

const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { MessageAttachmentGrid } = await import("../src/components/ChatAttachments");
const { ChatCardBlock } = await import("../src/components/ChatCardBlock");
const { MarkdownBody } = await import("../src/components/MarkdownBody");
const { knownPictureSize, notePictureSize, thumbUrlOf } = await import("../src/lib/thumbnails");

const RAW = "/v1/missions/m-1/workspace/raw?";
const rawUrl = (path: string) => `${RAW}${new URLSearchParams({ path }).toString()}`;

const mounted: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
});

async function mount<P extends object>(element: FunctionComponentElement<P>): Promise<FakeElement> {
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);
  await act(async () => {
    root.render(element);
  });
  mounted.push(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return host;
}

async function fail(img: FakeElement): Promise<void> {
  await act(async () => {
    img.dispatchEvent(new FakeEvent("error", { bubbles: false, cancelable: false }));
  });
}

function pictureIn(host: FakeElement): FakeElement {
  const img = host.querySelector("img");
  assert.ok(img, "a picture is on the page");
  return img;
}

let nextName = 1;
/** A picture no other test has asked for, since a small copy that failed once is not asked for again. */
const freshName = (ext = "png") => `shots/${(nextName += 1)}.${ext}`;

const attachment = (path: string) => ({
  rel_path: path,
  name: path.split("/").at(-1)!,
  mime_type: "image/png",
  size_bytes: 4_000_000,
});

describe("where the small copy of a picture is", () => {
  it("is beside the original, 480 pixels wide", () => {
    assert.equal(
      thumbUrlOf("http://127.0.0.1:1234/v1/missions/m-1/workspace/raw?path=a%2Fb+c.PNG&v=3"),
      "http://127.0.0.1:1234/v1/missions/m-1/workspace/thumb?path=a%2Fb+c.PNG&v=3&w=480",
    );
    assert.ok(thumbUrlOf(rawUrl("a.jpeg")) && thumbUrlOf(rawUrl("a.webp")));
  });

  it("is nowhere for a moving picture, a drawing, or a picture from elsewhere", () => {
    assert.equal(thumbUrlOf(rawUrl("a.gif")), null);
    assert.equal(thumbUrlOf(rawUrl("a.svg")), null);
    assert.equal(thumbUrlOf("https://example.com/a.png"), null);
    assert.equal(thumbUrlOf("a.png"), null);
  });
});

describe("pictures in a room", () => {
  it("come from their small copy, are decoded off the main thread, and have their place kept", async () => {
    const path = freshName();
    const host = await mount(
      createElement(MessageAttachmentGrid, {
        attachments: [attachment(path)],
        resolveWorkspaceRawUrl: rawUrl,
      }),
    );
    const img = pictureIn(host);
    assert.equal(img.getAttribute("src"), thumbUrlOf(rawUrl(path)));
    assert.equal(img.getAttribute("decoding"), "async");
    assert.equal(img.getAttribute("loading"), "lazy");
    assert.equal(img.getAttribute("width"), "210");
    assert.equal(img.getAttribute("height"), "132");
  });

  it("fall back to the original once when there is no small copy, and never ask again", async () => {
    const path = freshName();
    const props = { attachments: [attachment(path)], resolveWorkspaceRawUrl: rawUrl };
    const img = pictureIn(await mount(createElement(MessageAttachmentGrid, props)));
    await fail(img);
    assert.equal(img.getAttribute("src"), rawUrl(path));
    await fail(img);
    await fail(img);
    assert.equal(img.getAttribute("src"), rawUrl(path), "an original that fails as well changes nothing more");

    const again = pictureIn(await mount(createElement(MessageAttachmentGrid, props)));
    assert.equal(again.getAttribute("src"), rawUrl(path), "the small copy that failed is not asked for again");
  });

  it("do the same in a comparison card", async () => {
    const [left, right] = [freshName(), freshName("jpg")];
    const card = {
      id: "k-1",
      kind: "media_compare",
      status: "open",
      title: "Before and after",
      frames: [
        { id: "f", label: "Home", left: { path: left, title: "Before" }, right: { path: right, title: "After" } },
      ],
    } as unknown as ChatCard;
    const host = await mount(createElement(ChatCardBlock, { card, resolveWorkspaceRawUrl: rawUrl }));
    const imgs = host.querySelectorAll("img");
    assert.deepEqual(
      imgs.map((img) => img.getAttribute("src")),
      [thumbUrlOf(rawUrl(left)), thumbUrlOf(rawUrl(right))],
    );
    assert.equal(imgs[0]!.getAttribute("decoding"), "async");
    assert.equal(imgs[0]!.getAttribute("width"), "480");
    await fail(imgs[0]!);
    assert.equal(imgs[0]!.getAttribute("src"), rawUrl(left));
    assert.equal(imgs[1]!.getAttribute("src"), thumbUrlOf(rawUrl(right)), "the other side is not touched");
  });

  it("do the same in a message, which shows a note when the original fails too", async () => {
    const path = freshName();
    const host = await mount(
      createElement(MarkdownBody, { text: `![A shot](${path})`, missionId: "m-1", resolveWorkspaceRawUrl: rawUrl }),
    );
    const img = pictureIn(host);
    assert.equal(img.getAttribute("src"), thumbUrlOf(rawUrl(path)));
    assert.equal(img.getAttribute("decoding"), "async");
    await fail(img);
    assert.equal(img.getAttribute("src"), rawUrl(path));
    await fail(img);
    assert.equal(host.querySelector("img"), null);
    assert.match(host.textContent, /\[image: A shot\]/);
  });

  it("show the original in an open document", async () => {
    const path = freshName();
    const host = await mount(
      createElement(MarkdownBody, {
        text: `![A shot](${path})`,
        missionId: "m-1",
        resolveWorkspaceRawUrl: rawUrl,
        originalPictures: true,
      }),
    );
    assert.equal(pictureIn(host).getAttribute("src"), rawUrl(path));
  });

  it("keep their place while they load once their size is known", async () => {
    const path = freshName();
    const thumb = thumbUrlOf(rawUrl(path))!;
    notePictureSize(thumb, { width: 480, height: 960 });
    assert.deepEqual(knownPictureSize(thumb), { width: 480, height: 960 });
    const host = await mount(
      createElement(MarkdownBody, { text: `![A shot](${path})`, missionId: "m-1", resolveWorkspaceRawUrl: rawUrl }),
    );
    const img = pictureIn(host);
    assert.equal(img.getAttribute("width"), "480");
    assert.equal(img.getAttribute("height"), "960");
    assert.equal(img.style.width, "210px", "no taller than a message shows a picture");
  });
});
