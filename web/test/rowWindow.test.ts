import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { ROW_OVERSCAN, nextRowSpan, rowStretches, rowsInView, type RowStretch } from "../src/lib/rowWindow";

const show = (parts: readonly RowStretch[]) =>
  parts.map((p) => (p.kind === "rows" ? `${p.from}-${p.to}` : `(${p.skipped})`)).join(" ");

describe("rowsInView", () => {
  it("counts a row that shows only in part", () => {
    assert.deepEqual(rowsInView(100, 0, 100, 50), { from: 0, to: 2 });
    assert.deepEqual(rowsInView(100, 75, 100, 50), { from: 1, to: 4 });
  });

  it("stays inside the list when the view starts above it or below it", () => {
    assert.deepEqual(rowsInView(100, -500, 100, 50), { from: 0, to: 0 });
    assert.deepEqual(rowsInView(100, -80, 100, 50), { from: 0, to: 1 });
    assert.deepEqual(rowsInView(100, 9_000, 100, 50), { from: 100, to: 100 });
  });
});

describe("nextRowSpan", () => {
  it("keeps what is drawn through small steps, and moves before a bare row can show", () => {
    let span = nextRowSpan({ from: 0, to: 0 }, { from: 40, to: 50 }, 200);
    assert.deepEqual(span, { from: 40 - ROW_OVERSCAN, to: 50 + ROW_OVERSCAN });
    let moves = 0;
    for (let at = 40; at < 120; at += 1) {
      const next = nextRowSpan(span, { from: at, to: at + 10 }, 200);
      moves += next === span ? 0 : 1;
      span = next;
      assert.ok(span.from <= at && span.to >= at + 10, `row ${at}`);
    }
    assert.ok(moves <= 80 / (ROW_OVERSCAN / 2), `${moves} moves in 80 steps`);
  });

  it("gives rows back when the view or the list gets shorter", () => {
    assert.deepEqual(nextRowSpan({ from: 0, to: 80 }, { from: 0, to: 5 }, 200), { from: 0, to: 5 + ROW_OVERSCAN });
    assert.deepEqual(nextRowSpan({ from: 60, to: 90 }, { from: 35, to: 40 }, 40), { from: 27, to: 40 });
  });
});

describe("rowStretches", () => {
  it("stands in for the rows it leaves out, so the list is as long as ever", () => {
    assert.equal(show(rowStretches(100, { from: 20, to: 40 }, null)), "(20) 20-40 (60)");
    assert.equal(show(rowStretches(100, { from: 0, to: 40 }, null)), "0-40 (60)");
    assert.equal(show(rowStretches(100, { from: 60, to: 100 }, null)), "(60) 60-100");
    for (const held of [null, 0, 1, 18, 19, 20, 30, 39, 40, 41, 70, 99]) {
      const parts = rowStretches(100, { from: 20, to: 40 }, held);
      const total = parts.reduce((n, p) => n + (p.kind === "rows" ? p.to - p.from : p.skipped), 0);
      assert.equal(total, 100, `with row ${held} held`);
    }
  });

  it("keeps the held row and its neighbors, apart from the rest or joined to them", () => {
    assert.equal(show(rowStretches(100, { from: 20, to: 40 }, 5)), "(4) 4-7 (13) 20-40 (60)");
    assert.equal(show(rowStretches(100, { from: 20, to: 40 }, 90)), "(20) 20-40 (49) 89-92 (8)");
    assert.equal(show(rowStretches(100, { from: 20, to: 40 }, 0)), "0-2 (18) 20-40 (60)");
    assert.equal(show(rowStretches(100, { from: 20, to: 40 }, 40)), "(20) 20-40 40-42 (58)");
    assert.equal(show(rowStretches(100, { from: 20, to: 40 }, 30)), "(20) 20-40 (60)");
  });

  it("copes with a span left over from a longer list", () => {
    assert.equal(show(rowStretches(10, { from: 20, to: 40 }, 15)), "(10)");
  });
});
