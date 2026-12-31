import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  fitText,
  labelStackHeight,
  pickBannerLayout,
  placeAxisLabels,
  placeCallouts,
  spreadLabels,
  textWidth,
  wrapText,
} from "../src/lib/textFit";

describe("fitting words into a drawing", () => {
  it("keeps a text that fits and shortens one that does not", () => {
    assert.equal(fitText("BM25", 12, 60), "BM25");
    const cut = fitText("LOSS #5: Meeting summaries (400t & 1,536t)", 12, 120);
    assert.ok(cut.endsWith("…") && cut.startsWith("LOSS #5: "), cut);
    assert.ok(textWidth(cut, 12) <= 120);
  });

  it("does not leave a comma, a dash or an open bracket before the ellipsis", () => {
    const full = "Recall (400t, open)";
    for (let room = 20; room < textWidth(full, 12); room += 1) {
      assert.doesNotMatch(fitText(full, 12, room), /[\s,(]…$/);
    }
  });

  it("gives nothing where not even an ellipsis fits", () => {
    assert.equal(fitText("Recall", 12, 2), "");
  });

  it("counts wide scripts and emoji as wide, and marks on letters as nothing", () => {
    assert.ok(textWidth("検索", 12) >= 24);
    assert.ok(textWidth("🚀", 12) >= 15);
    assert.equal(textWidth("é", 12), textWidth("e", 12));
  });

  it("wraps on words, and shortens a word or a last line that is too long", () => {
    const lines = wrapText("Decisions, Docs, Multi-Harness Import & Signal Packing", 12, 120, 3);
    assert.ok(lines.length <= 3);
    for (const line of lines) assert.ok(textWidth(line, 12) <= 120, line);
    assert.deepEqual(wrapText("x".repeat(90), 12, 50, 3).length, 1);
    assert.ok(wrapText("one two three four five six seven eight nine ten", 12, 60, 2)[1]!.endsWith("…"));
  });
});

describe("placing labels", () => {
  it("gives every label its own row and keeps all of them in range", () => {
    for (const count of [1, 5, 13, 21]) {
      const bottom = 14 + Math.max(196, labelStackHeight(count, 15));
      const ys = spreadLabels(Array.from({ length: count }, () => 200), 15, 14, bottom);
      assert.ok(ys[0]! >= 14 && ys[ys.length - 1]! <= bottom, `${count} labels: ${ys.join(" ")}`);
      ys.slice(1).forEach((y, i) => assert.ok(y - ys[i]! >= 15, `${count} labels: ${ys.join(" ")}`));
    }
  });

  it("leaves labels that are far enough apart where they belong", () => {
    assert.deepEqual(spreadLabels([20, 60, 180], 15, 14, 210), [20, 60, 180]);
  });

  it("never lets two names under a plot touch, however many there are", () => {
    const names = Array.from({ length: 12 }, (_, i) => `+rd-decisions-docs-${i}`);
    for (const width of [180, 320, 700, 1200]) {
      const xs = names.map((_, i) => 44 + (i / (names.length - 1)) * width);
      const placed = placeAxisLabels(names, xs, 11.5, 104);
      const boxes = placed.map((l) => {
        const w = textWidth(l.text, 11.5);
        const from = l.anchor === "start" ? l.x : l.anchor === "end" ? l.x - w : l.x - w / 2;
        return [from, from + w] as const;
      });
      assert.equal(placed[0]!.idx, 0);
      assert.equal(placed[placed.length - 1]!.idx, names.length - 1);
      boxes.slice(1).forEach(([from], i) => assert.ok(from >= boxes[i]![1], `${width}px: ${names[i]}`));
    }
    assert.deepEqual(placeAxisLabels(["Cycle 30"], [200], 11.5, 104)[0]!.anchor, "middle");
  });

  it("moves two numbers over neighbouring points apart, inside the plot", () => {
    const [first, second] = placeCallouts(
      [
        { x: 300, y: 50, width: 40 },
        { x: 310, y: 52, width: 50 },
      ],
      46,
      320,
      17,
    );
    assert.ok(second!.x + 25 <= 320);
    assert.ok(first!.x + 20 <= second!.x - 25);
  });
});

describe("the layout of the banner", () => {
  const widths = { line: 1200, stacked: 800, trend: 70 };
  it("goes from one line to two, and gives up the trend line before it hides a figure", () => {
    assert.equal(pickBannerLayout(widths, 1300), "line");
    assert.equal(pickBannerLayout(widths, 1269), "stacked");
    assert.equal(pickBannerLayout(widths, 869), "tight");
    assert.equal(pickBannerLayout(widths, 300), "tight");
  });
});
