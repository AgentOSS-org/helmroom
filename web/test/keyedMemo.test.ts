import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import { installFakeDom } from "./helpers/fakeDom";

const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { useKeyedMemo } = await import("../src/lib/keyedMemo");

let unmount: (() => Promise<void>) | null = null;
afterEach(async () => {
  await unmount?.();
  unmount = null;
});

/** Draws a component that remembers a list for each room, and returns what it got each time. */
async function mount() {
  const root = createRoot(win.document.createElement("div") as unknown as Element);
  unmount = async () => void (await act(async () => root.unmount()));
  let got: readonly string[] = [];
  const previous: (readonly string[] | undefined)[] = [];
  function Room({ room, from }: { readonly room: string; readonly from: unknown }) {
    got = useKeyedMemo(
      room,
      (before: readonly string[] | undefined) => {
        previous.push(before);
        return [room];
      },
      [from],
    );
    return null;
  }
  return {
    previous,
    draw: async (room: string, from: unknown = 0) => {
      await act(async () => root.render(createElement(Room, { room, from })));
      return got;
    },
  };
}

describe("useKeyedMemo", () => {
  it("finds the same object again after other keys were drawn", async () => {
    const page = await mount();
    const a = await page.draw("a");
    const b = await page.draw("b");
    assert.equal(await page.draw("a"), a);
    assert.equal(await page.draw("b"), b);
    assert.equal(page.previous.length, 2);
  });

  it("makes a new one when what it was made from has changed, and hands over the old one", async () => {
    const page = await mount();
    const a = await page.draw("a", 1);
    await page.draw("b", 1);
    const next = await page.draw("a", 2);
    assert.notEqual(next, a);
    assert.equal(page.previous.at(-1), a);
    assert.equal(await page.draw("a", 2), next);
  });

  it("remembers the last eight keys", async () => {
    const page = await mount();
    const first = await page.draw("r-0");
    for (let i = 1; i < 8; i += 1) {
      await page.draw(`r-${i}`);
    }
    assert.equal(await page.draw("r-0"), first);
    for (let i = 8; i < 16; i += 1) {
      await page.draw(`r-${i}`);
    }
    assert.notEqual(await page.draw("r-0"), first);
  });
});
