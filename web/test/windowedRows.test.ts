import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import { FakeEvent, installFakeDom, type FakeElement } from "./helpers/fakeDom";

const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { WindowedRows } = await import("../src/components/WindowedRows");

const ROW = 50;
const VIEW = 500;
const ids = (count: number) => Array.from({ length: count }, (_, i) => `w-${i}`);

const mounted: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
});

/** A list in a view 500 pixels tall, `above` pixels below the top of what scrolls. */
async function mount(start: readonly string[], above = 0) {
  const scroller = win.document.createElement("div");
  scroller.className = "scroller";
  scroller.metrics.clientHeight = VIEW;
  win.document.body.appendChild(scroller);
  const root = createRoot(scroller as unknown as Element);
  const draw = async (rows: readonly string[]) => {
    await act(async () =>
      root.render(
        createElement(WindowedRows<string>, {
          rows,
          idOf: (id: string) => id,
          rowHeight: ROW,
          scrollerClass: "scroller",
          drawRow: (id: string, i: number) =>
            createElement("div", { key: id, "data-row-id": id }, createElement("button", null, `${i} ${id}`)),
        }),
      ),
    );
    const list = scroller.querySelector(".windowed-rows")!;
    list.getBoundingClientRect = () => ({ top: above - scroller.scrollTop }) as never;
  };
  mounted.push(async () => {
    await act(async () => root.unmount());
    scroller.remove();
  });
  await draw(start);
  const list = () => scroller.querySelector(".windowed-rows")!;
  const drawn = () => list().querySelectorAll("[data-row-id]").map((r) => r.getAttribute("data-row-id")!);
  return {
    scroller,
    draw,
    drawn,
    row: (id: string): FakeElement | null => list().querySelector(`[data-row-id="${id}"]`),
    /** The length of the list, worked out from its rows and its empty spaces. */
    height: () =>
      list()
        .childNodes.map((n) => n as FakeElement)
        .reduce((sum, el) => sum + (el.hasAttribute("data-row-id") ? ROW : parseFloat(String(el.style.height))), 0),
    scrollTo: async (top: number) => {
      scroller.scrollTop = top;
      await act(async () => void scroller.dispatchEvent(new FakeEvent("scroll", {})));
    },
  };
}

describe("a list of rows of one height", () => {
  it("draws a list of up to thirty whole", async () => {
    const list = await mount(ids(30));
    assert.equal(list.drawn().length, 30);
    await list.scrollTo(700);
    assert.equal(list.drawn().length, 30);
  });

  it("draws only the rows in view, and a few more, of a long one", async () => {
    const list = await mount(ids(400));
    await list.scrollTo(0);
    for (const top of [0, 130, 400, 9_000, 9_120, 19_500, 3, 12_345]) {
      await list.scrollTo(top);
      const drawn = new Set(list.drawn());
      const first = Math.floor(top / ROW);
      for (let i = first; i < Math.min(400, Math.ceil((top + VIEW) / ROW)); i += 1) {
        assert.ok(drawn.has(`w-${i}`), `row ${i} at ${top}`);
      }
      assert.ok(drawn.size <= 40, `${drawn.size} rows at ${top}`);
      assert.equal(list.height(), 400 * ROW);
    }
  });

  it("counts from where the list starts, not from the top of what scrolls", async () => {
    const list = await mount(ids(200), 4_000);
    await list.scrollTo(5_000);
    const drawn = list.drawn();
    assert.ok(drawn.includes("w-20") && drawn.includes("w-29"));
    assert.ok(!drawn.includes("w-100"));
  });

  it("keeps the row that has the keyboard, and the ones Tab goes to next, however far the list scrolls", async () => {
    const list = await mount(ids(400));
    const button = list.row("w-3")!.querySelector("button")!;
    await act(async () => button.focus());
    await list.scrollTo(10_000);
    assert.equal(win.document.activeElement, button, "the focus is where it was");
    assert.deepEqual(list.drawn().slice(0, 4), ["w-2", "w-3", "w-4", list.drawn()[3]]);
    assert.ok(list.drawn().includes("w-200"));
    assert.equal(list.height(), 400 * ROW);
    await act(async () => button.blur());
    assert.equal(list.row("w-3"), null, "and is let go with the focus");
  });

  it("follows the list when it changes", async () => {
    const list = await mount(ids(400));
    await list.scrollTo(15_000);
    list.scroller.scrollTop = 2_000;
    await list.draw(ids(50));
    assert.ok(list.drawn().includes("w-49"));
    assert.equal(list.height(), 50 * ROW);
    await list.draw(ids(12));
    assert.equal(list.drawn().length, 12);
    await list.draw([]);
    assert.equal(list.drawn().length, 0);
  });
});
