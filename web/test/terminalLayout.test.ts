import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  DRAWER_SNAP_PX,
  DRAWER_STEP_LARGE_PX,
  DRAWER_STEP_PX,
  dragHeight,
  keyboardResize,
  previewDrag,
  releaseDrag,
} from "../src/terminal/terminalDrag";
import {
  DRAWER_BAR_PX,
  DRAWER_DEFAULT_FRACTION,
  DRAWER_MAX_FRACTION,
  DRAWER_MAX_PX,
  DRAWER_MIN_PX,
  ROOM_MESSAGES_MIN_PX,
  ROOM_RESERVE_MIN_PX,
  clampDrawerHeight,
  defaultDrawerHeight,
  drawerBounds,
  measureStage,
  resolveDrawerHeight,
  roomReserve,
  stageLayout,
  writeDrawerHeight,
  type DrawerBounds,
  type StageMetrics,
} from "../src/terminal/terminalLayout";
import { TERMINAL_HEIGHT_PROPERTY, TERMINAL_WANT_PROPERTY } from "../src/terminal/terminalStage";

/** A center column of the given height, with the room's usual header and message box. */
function column(stage: number, header = 56, composer = 120): StageMetrics {
  return { stage, header, composer };
}

/** The bounds of a column tall enough for the full range. */
const ROOMY: DrawerBounds = { min: 180, max: 520, fits: true };

/** An element that counts the style writes made to it, standing in for the stage. */
function styledElement() {
  const values = new Map<string, string>();
  const writes: { property: string; value: string }[] = [];
  return {
    writes,
    style: {
      getPropertyValue: (name: string) => values.get(name) ?? "",
      setProperty: (name: string, value: string) => {
        writes.push({ property: name, value });
        values.set(name, value);
      },
      removeProperty: (name: string) => {
        values.delete(name);
      },
    },
  };
}

describe("the drawer's fixed numbers", () => {
  it("are the ones in the design", () => {
    assert.equal(DRAWER_MIN_PX, 180);
    assert.equal(DRAWER_MAX_PX, 520);
    assert.equal(DRAWER_MAX_FRACTION, 0.72);
    assert.equal(DRAWER_DEFAULT_FRACTION, 0.4);
    assert.equal(ROOM_RESERVE_MIN_PX, 272);
    assert.equal(ROOM_MESSAGES_MIN_PX, 96);
    assert.equal(DRAWER_SNAP_PX, 96);
    assert.equal(DRAWER_STEP_PX, 16);
    assert.equal(DRAWER_STEP_LARGE_PX, 64);
  });

  it("name the style properties the stylesheet reads", () => {
    assert.equal(TERMINAL_HEIGHT_PROPERTY, "--terminal-h");
    assert.equal(TERMINAL_WANT_PROPERTY, "--terminal-want");
  });
});

describe("what the chat keeps of the center column", () => {
  it("is at least 272 px", () => {
    assert.equal(roomReserve(column(900, 56, 120)), 272);
    assert.equal(roomReserve(column(900, 0, 0)), 272);
    assert.equal(roomReserve(column(900, 56, 119)), 272);
  });

  it("grows to the header, the message box and 96 px of messages when those need more", () => {
    assert.equal(roomReserve(column(900, 56, 121)), 273);
    assert.equal(roomReserve(column(900, 64, 300)), 460);
  });

  it("does not depend on how tall the column is", () => {
    assert.equal(roomReserve(column(400, 64, 300)), roomReserve(column(1600, 64, 300)));
  });
});

describe("the tallest drawer a column allows", () => {
  it("is 520 px in a tall column", () => {
    assert.deepEqual(drawerBounds(column(900)), { min: 180, max: 520, fits: true });
    assert.deepEqual(drawerBounds(column(1400)), { min: 180, max: 520, fits: true });
  });

  it("is what is left beside the chat's share when that is less", () => {
    // 720 - 272 = 448, under both 520 and floor(0.72 * 720) = 518
    assert.deepEqual(drawerBounds(column(720)), { min: 180, max: 448, fits: true });
    assert.deepEqual(drawerBounds(column(600)), { min: 180, max: 328, fits: true });
    assert.deepEqual(drawerBounds(column(480)), { min: 180, max: 208, fits: true });
  });

  it("is the least of 520 px, 72% of the column and what the chat's share leaves, at every column height", () => {
    for (let stage = 0; stage <= 1600; stage += 1) {
      for (const composer of [0, 120, 300]) {
        const reserve = Math.max(272, 56 + composer + 96);
        const max = Math.min(520, Math.floor(0.72 * stage), stage - reserve);
        assert.deepEqual(
          drawerBounds(column(stage, 56, composer)),
          { min: 180, max, fits: max >= 180 },
          `stage ${stage}, composer ${composer}`,
        );
      }
    }
  });

  it("shrinks when a tall message box takes more of the column", () => {
    // the chat keeps 56 + 300 + 96 = 452
    assert.deepEqual(drawerBounds(column(900, 56, 300)), { min: 180, max: 448, fits: true });
    assert.deepEqual(drawerBounds(column(700, 56, 300)), { min: 180, max: 248, fits: true });
  });

  it("is a whole number of pixels for a column that is not", () => {
    // floor(0.72 * 719.5) = 518 and floor(719.5 - 272) = 447
    assert.equal(drawerBounds(column(719.5)).max, 447);
  });

  it("still fits at exactly the shortest drawer, and no longer one pixel under", () => {
    assert.deepEqual(drawerBounds(column(452)), { min: 180, max: 180, fits: true });
    assert.deepEqual(drawerBounds(column(451)), { min: 180, max: 179, fits: false });
  });
});

describe("the height a drawer opens at", () => {
  it("is 40% of the column, to the nearest pixel", () => {
    assert.equal(defaultDrawerHeight(column(900)), 360);
    assert.equal(defaultDrawerHeight(column(720)), 288);
    assert.equal(defaultDrawerHeight(column(600)), 240);
    assert.equal(defaultDrawerHeight(column(719)), 288);
    assert.equal(defaultDrawerHeight(column(721)), 288);
    assert.equal(defaultDrawerHeight(column(722)), 289);
  });

  it("is never under 180 px", () => {
    // 40% of 460 is 184, of 452 is 180.8; both columns still allow 180
    assert.equal(defaultDrawerHeight(column(460)), 184);
    assert.equal(defaultDrawerHeight(column(452)), 180);
  });

  it("is never over 520 px", () => {
    assert.equal(defaultDrawerHeight(column(1400)), 520);
    assert.equal(defaultDrawerHeight(column(2000)), 520);
  });

  it("is never over what the chat's share leaves", () => {
    // 40% of 700 is 280, but a tall message box leaves only 248
    assert.equal(defaultDrawerHeight(column(700, 56, 300)), 248);
    assert.equal(defaultDrawerHeight(column(480)), 192);
  });

  it("follows the formula across every column height from 452 to 1600", () => {
    for (let stage = 452; stage <= 1600; stage += 1) {
      for (const composer of [96, 120, 240]) {
        const reserve = Math.max(272, 56 + composer + 96);
        const max = Math.min(520, Math.floor(0.72 * stage), stage - reserve);
        if (max < 180) {
          continue;
        }
        const expected = Math.min(max, Math.max(180, Math.round(0.4 * stage)));
        assert.equal(defaultDrawerHeight(column(stage, 56, composer)), expected, `stage ${stage}, composer ${composer}`);
      }
    }
  });
});

describe("the height an open drawer takes", () => {
  it("is the default until someone has dragged it", () => {
    assert.deepEqual(resolveDrawerHeight(null, column(900)), { height: 360, cramped: false });
    assert.deepEqual(resolveDrawerHeight(null, column(1400)), { height: 520, cramped: false });
  });

  it("is the height dragged to, when the column allows it", () => {
    assert.deepEqual(resolveDrawerHeight(300, column(900)), { height: 300, cramped: false });
    assert.deepEqual(resolveDrawerHeight(180, column(900)), { height: 180, cramped: false });
    assert.deepEqual(resolveDrawerHeight(520, column(900)), { height: 520, cramped: false });
  });

  it("is held between the shortest and the tallest the column allows", () => {
    assert.deepEqual(resolveDrawerHeight(100, column(900)), { height: 180, cramped: false });
    assert.deepEqual(resolveDrawerHeight(9999, column(900)), { height: 520, cramped: false });
    // dragged to 500 in a tall window, then the window was made shorter
    assert.deepEqual(resolveDrawerHeight(500, column(720)), { height: 448, cramped: false });
    assert.deepEqual(resolveDrawerHeight(500, column(480)), { height: 208, cramped: false });
  });

  it("is a whole number of pixels", () => {
    assert.equal(resolveDrawerHeight(300.4, column(900)).height, 300);
    assert.equal(resolveDrawerHeight(300.6, column(900)).height, 301);
  });

  it("is nothing in a column too short for the shortest drawer", () => {
    assert.deepEqual(resolveDrawerHeight(null, column(451)), { height: 0, cramped: true });
    assert.deepEqual(resolveDrawerHeight(300, column(400)), { height: 0, cramped: true });
    assert.deepEqual(resolveDrawerHeight(null, column(0)), { height: 0, cramped: true });
  });
});

describe("the layout the stage works out", () => {
  it("gives the row its height and the splitter its range", () => {
    assert.deepEqual(stageLayout(null, column(900)), { height: 360, min: 180, max: 520, cramped: false });
    assert.deepEqual(stageLayout(400, column(720)), { height: 400, min: 180, max: 448, cramped: false });
    assert.deepEqual(stageLayout(500, column(720)), { height: 448, min: 180, max: 448, cramped: false });
  });

  it("shows only the drawer's bar in a column too short for a drawer", () => {
    assert.ok(DRAWER_BAR_PX > 0 && DRAWER_BAR_PX < DRAWER_MIN_PX);
    assert.deepEqual(stageLayout(null, column(451)), { height: DRAWER_BAR_PX, min: 180, max: 180, cramped: true });
    assert.deepEqual(stageLayout(300, column(300)), { height: DRAWER_BAR_PX, min: 180, max: 180, cramped: true });
  });

  it("never reports a range that runs backwards", () => {
    for (const stage of [0, 120, 300, 451, 452, 600, 900, 2000]) {
      const layout = stageLayout(null, column(stage));
      assert.ok(layout.max >= layout.min, `stage ${stage}`);
    }
  });

  it("comes back to the dragged height when the column has room again", () => {
    // the height dragged earlier is not changed by a short column, only not used
    const manual = 420;
    assert.equal(stageLayout(manual, column(400)).cramped, true);
    assert.equal(stageLayout(manual, column(900)).height, 420);
  });
});

describe("measuring the stage", () => {
  it("reads the column, the room's header and its message box", () => {
    const asked: string[] = [];
    const metrics = measureStage({
      clientHeight: 812,
      querySelector: (selector) => {
        asked.push(selector);
        return selector === ".chat-header" ? { offsetHeight: 57 } : { offsetHeight: 131 };
      },
    });
    assert.deepEqual(metrics, { stage: 812, header: 57, composer: 131 });
    assert.deepEqual(asked, [".chat-header", ".composer-wrap"]);
  });

  it("counts a part that is not on the page as no height", () => {
    assert.deepEqual(measureStage({ clientHeight: 640, querySelector: () => null }), {
      stage: 640,
      header: 0,
      composer: 0,
    });
  });
});

describe("writing the drawer's height to the stage", () => {
  it("sets the height property in pixels and says it did", () => {
    const stage = styledElement();
    assert.equal(writeDrawerHeight(stage, 360), true);
    assert.deepEqual(stage.writes, [{ property: "--terminal-h", value: "360px" }]);
  });

  it("touches nothing when the row already has that height", () => {
    const stage = styledElement();
    writeDrawerHeight(stage, 360);
    assert.equal(writeDrawerHeight(stage, 360), false);
    assert.equal(writeDrawerHeight(stage, 360), false);
    assert.equal(stage.writes.length, 1);
  });

  it("writes again only when the height changes", () => {
    const stage = styledElement();
    const heights = [360, 360, 361, 361, 361, 300, 360];
    const wrote = heights.map((px) => writeDrawerHeight(stage, px));
    assert.deepEqual(wrote, [true, false, true, false, false, true, true]);
    assert.deepEqual(
      stage.writes.map((w) => w.value),
      ["360px", "361px", "300px", "360px"],
    );
  });

  it("writes once more after the property was removed, as hiding the drawer does", () => {
    const stage = styledElement();
    writeDrawerHeight(stage, 360);
    stage.style.removeProperty(TERMINAL_HEIGHT_PROPERTY);
    assert.equal(writeDrawerHeight(stage, 360), true);
    assert.equal(stage.writes.length, 2);
  });
});

describe("clamping a height", () => {
  it("holds it within the bounds and rounds it", () => {
    assert.equal(clampDrawerHeight(179, ROOMY), 180);
    assert.equal(clampDrawerHeight(180, ROOMY), 180);
    assert.equal(clampDrawerHeight(333.5, ROOMY), 334);
    assert.equal(clampDrawerHeight(520, ROOMY), 520);
    assert.equal(clampDrawerHeight(521, ROOMY), 520);
    assert.equal(clampDrawerHeight(-40, ROOMY), 180);
  });
});

describe("dragging the splitter", () => {
  it("makes the drawer taller as the pointer moves up and shorter as it moves down", () => {
    assert.equal(dragHeight(300, 500, 450), 350);
    assert.equal(dragHeight(300, 500, 560), 240);
    assert.equal(dragHeight(300, 500, 500), 300);
  });

  it("shows the height held within the bounds while the pointer is down", () => {
    assert.deepEqual(previewDrag(400, ROOMY), { height: 400, collapsing: false });
    assert.deepEqual(previewDrag(9999, ROOMY), { height: 520, collapsing: false });
    assert.deepEqual(previewDrag(150, ROOMY), { height: 180, collapsing: false });
  });

  it("warns that letting go would hide the drawer once the pointer is under 96 px", () => {
    assert.deepEqual(previewDrag(96, ROOMY), { height: 180, collapsing: false });
    assert.deepEqual(previewDrag(95.9, ROOMY), { height: 180, collapsing: true });
    assert.deepEqual(previewDrag(0, ROOMY), { height: 180, collapsing: true });
    assert.deepEqual(previewDrag(-200, ROOMY), { height: 180, collapsing: true });
  });

  it("hides the drawer when released under 96 px", () => {
    assert.deepEqual(releaseDrag(95, ROOMY), { kind: "collapse" });
    assert.deepEqual(releaseDrag(95.9, ROOMY), { kind: "collapse" });
    assert.deepEqual(releaseDrag(-10, ROOMY), { kind: "collapse" });
  });

  it("keeps the shortest drawer when released between 96 px and 180 px", () => {
    assert.deepEqual(releaseDrag(96, ROOMY), { kind: "resize", height: 180 });
    assert.deepEqual(releaseDrag(179, ROOMY), { kind: "resize", height: 180 });
  });

  it("keeps the height released at, rounded and held within the bounds", () => {
    assert.deepEqual(releaseDrag(300.6, ROOMY), { kind: "resize", height: 301 });
    assert.deepEqual(releaseDrag(9999, ROOMY), { kind: "resize", height: 520 });
    assert.deepEqual(releaseDrag(500, { min: 180, max: 448, fits: true }), { kind: "resize", height: 448 });
  });

  it("never maximizes by dragging", () => {
    assert.deepEqual(releaseDrag(1e6, ROOMY), { kind: "resize", height: 520 });
  });

  it("agrees with the preview about where hiding begins", () => {
    for (let raw = 80; raw <= 110; raw += 0.5) {
      assert.equal(previewDrag(raw, ROOMY).collapsing, releaseDrag(raw, ROOMY).kind === "collapse", `at ${raw}`);
    }
  });
});

describe("resizing with the keyboard", () => {
  it("moves by 16 px with an arrow key", () => {
    assert.deepEqual(keyboardResize("ArrowUp", false, 300, ROOMY), { kind: "resize", height: 316 });
    assert.deepEqual(keyboardResize("ArrowDown", false, 300, ROOMY), { kind: "resize", height: 284 });
  });

  it("moves by 64 px with Shift held", () => {
    assert.deepEqual(keyboardResize("ArrowUp", true, 300, ROOMY), { kind: "resize", height: 364 });
    assert.deepEqual(keyboardResize("ArrowDown", true, 300, ROOMY), { kind: "resize", height: 236 });
  });

  it("stops at the tallest and the shortest drawer, and never hides it with an arrow key", () => {
    assert.deepEqual(keyboardResize("ArrowUp", false, 512, ROOMY), { kind: "resize", height: 520 });
    assert.deepEqual(keyboardResize("ArrowUp", true, 520, ROOMY), { kind: "resize", height: 520 });
    assert.deepEqual(keyboardResize("ArrowDown", false, 190, ROOMY), { kind: "resize", height: 180 });
    assert.deepEqual(keyboardResize("ArrowDown", true, 180, ROOMY), { kind: "resize", height: 180 });
  });

  it("hides the drawer with Home and maximizes it with End", () => {
    assert.deepEqual(keyboardResize("Home", false, 300, ROOMY), { kind: "collapse" });
    assert.deepEqual(keyboardResize("End", false, 300, ROOMY), { kind: "maximize" });
    assert.deepEqual(keyboardResize("Home", true, 300, ROOMY), { kind: "collapse" });
    assert.deepEqual(keyboardResize("End", true, 300, ROOMY), { kind: "maximize" });
  });

  it("leaves every other key alone", () => {
    for (const key of ["ArrowLeft", "ArrowRight", "PageUp", "PageDown", "Enter", " ", "Escape", "Tab", "a", "`"]) {
      assert.equal(keyboardResize(key, false, 300, ROOMY), null, key);
      assert.equal(keyboardResize(key, true, 300, ROOMY), null, `Shift+${key}`);
    }
  });
});
