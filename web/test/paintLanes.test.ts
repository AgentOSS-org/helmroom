import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  ALL_PAINT_LANES,
  CHAT_HEADER_LANE,
  LEFT_RAIL_LANE,
  PAINT_LANE_COUNT,
  PAINT_LANE_REGIONS,
  RIGHT_RAIL_LANE,
  THINKING_LANE,
  createLaneListeners,
  createPaintLanes,
  type PaintLane,
} from "../src/lib/paintLanes";

// why: WebKitGTK repaints one box around everything a frame changed, so a frame that touches both rails
// repaints the window; these tests hold every frame to one part of the page

/** Frames that come when the test says so. */
function manualFrames() {
  let onFrame: (() => void) | null = null;
  let onNoFrame: (() => void) | null = null;
  let asks = 0;
  const frames = {
    painting: true,
    request(run: () => void, none: () => void) {
      assert.equal(onFrame, null, "a second frame was asked for while one was still to come");
      onFrame = run;
      onNoFrame = none;
      asks += 1;
    },
    cancel() {
      onFrame = null;
      onNoFrame = null;
    },
  };
  const take = (run: (() => void) | null) => {
    onFrame = null;
    onNoFrame = null;
    run?.();
    return run !== null;
  };
  return {
    frames,
    frame: () => take(onFrame),
    noFrame: () => take(onNoFrame),
    asks: () => asks,
    waiting: () => onFrame !== null,
  };
}

describe("the paint lanes", () => {
  it("name four regions of the page, one bit each", () => {
    assert.equal(PAINT_LANE_COUNT, 4);
    assert.equal(PAINT_LANE_REGIONS.length, 4);
    assert.equal(ALL_PAINT_LANES, 0b1111);
    assert.deepEqual([LEFT_RAIL_LANE, CHAT_HEADER_LANE, THINKING_LANE, RIGHT_RAIL_LANE], [0, 1, 2, 3]);
  });

  it("draw one lane per frame, and ask for no frame once all are drawn", () => {
    const clock = manualFrames();
    const lanes = createPaintLanes(clock.frames);
    const drawn: PaintLane[] = [];
    const source = lanes.source((lane) => drawn.push(lane));
    source.mark(ALL_PAINT_LANES);
    assert.deepEqual(drawn, [], "nothing is drawn outside a frame");
    assert.equal(lanes.pending, 0b1111);
    const perFrame: number[] = [];
    while (clock.frame()) {
      perFrame.push(drawn.length);
    }
    assert.deepEqual(perFrame, [1, 2, 3, 4]);
    assert.deepEqual([...drawn].sort(), [0, 1, 2, 3]);
    assert.equal(lanes.pending, 0);
    assert.equal(clock.waiting(), false);
  });

  it("draw a lane once however often it was marked, and skip the lanes nobody marked", () => {
    const clock = manualFrames();
    const lanes = createPaintLanes(clock.frames);
    const drawn: PaintLane[] = [];
    const source = lanes.source((lane) => drawn.push(lane));
    source.mark(1 << RIGHT_RAIL_LANE);
    source.mark(1 << RIGHT_RAIL_LANE);
    source.mark(1 << RIGHT_RAIL_LANE);
    assert.equal(clock.asks(), 1);
    clock.frame();
    assert.deepEqual(drawn, [RIGHT_RAIL_LANE]);
    assert.equal(clock.waiting(), false);
  });

  it("take turns, so a lane with news in every frame does not hold up the others", () => {
    const clock = manualFrames();
    const lanes = createPaintLanes(clock.frames);
    const drawn: PaintLane[] = [];
    const busy = lanes.source((lane) => {
      drawn.push(lane);
      if (drawn.length < 12) {
        busy.mark(1 << LEFT_RAIL_LANE);
      }
    });
    busy.mark(ALL_PAINT_LANES);
    for (let i = 0; i < 4; i += 1) {
      clock.frame();
    }
    assert.deepEqual([...drawn].sort(), [0, 1, 2, 3], "every lane had its turn within four frames");
  });

  it("let two sources that marked the same lane share its frame", () => {
    const clock = manualFrames();
    const lanes = createPaintLanes(clock.frames);
    const drawn: string[] = [];
    const beat = lanes.source((lane) => drawn.push(`beat ${lane}`));
    const status = lanes.source((lane) => drawn.push(`status ${lane}`));
    beat.mark(1 << LEFT_RAIL_LANE);
    status.mark((1 << LEFT_RAIL_LANE) | (1 << RIGHT_RAIL_LANE));
    clock.frame();
    assert.deepEqual(drawn, ["beat 0", "status 0"]);
    clock.frame();
    assert.deepEqual(drawn, ["beat 0", "status 0", "status 3"]);
  });

  it("draw everything at once on a page that is not being painted, or that gets no frame", () => {
    const clock = manualFrames();
    const lanes = createPaintLanes(clock.frames);
    const drawn: PaintLane[] = [];
    const source = lanes.source((lane) => drawn.push(lane));
    clock.frames.painting = false;
    source.mark(ALL_PAINT_LANES);
    assert.deepEqual(drawn, [0, 1, 2, 3]);
    clock.frames.painting = true;
    source.mark(ALL_PAINT_LANES);
    assert.equal(drawn.length, 4);
    clock.noFrame();
    assert.equal(drawn.length, 8);
    assert.equal(lanes.pending, 0);
  });

  it("forget what a removed source was waiting to draw", () => {
    const clock = manualFrames();
    const lanes = createPaintLanes(clock.frames);
    const drawn: string[] = [];
    const gone = lanes.source(() => drawn.push("gone"));
    gone.mark(ALL_PAINT_LANES);
    gone.remove();
    const next = lanes.source(() => drawn.push("next"));
    next.mark(1 << CHAT_HEADER_LANE);
    lanes.flush();
    assert.deepEqual(drawn, ["next"]);
  });
});

describe("listeners told in their own lane's frame", () => {
  it("are told once per frame of their lane, whoever marked them how often", () => {
    const clock = manualFrames();
    const lanes = createPaintLanes(clock.frames);
    const list = createLaneListeners(lanes, 4);
    const told: string[] = [];
    const left = list.add(LEFT_RAIL_LANE, () => told.push("left"));
    const right = list.add(RIGHT_RAIL_LANE, () => told.push("right"));
    for (let i = 0; i < 50; i += 1) {
      list.mark(left);
      list.mark(right);
      list.send();
    }
    assert.deepEqual(told, []);
    clock.frame();
    assert.equal(told.length, 1);
    clock.frame();
    assert.deepEqual([...told].sort(), ["left", "right"]);
    assert.equal(clock.waiting(), false);
  });

  it("are not told after they were removed, and the number is used again", () => {
    const lanes = createPaintLanes(manualFrames().frames);
    const list = createLaneListeners(lanes, 2);
    const told: string[] = [];
    const first = list.add(LEFT_RAIL_LANE, () => told.push("first"));
    list.mark(first);
    list.send();
    list.remove(first);
    lanes.flush();
    assert.equal(told.length, 0);
    assert.equal(list.add(RIGHT_RAIL_LANE, () => told.push("second")), first);
  });

  it("make room for more listeners than were planned for, without losing a mark", () => {
    const lanes = createPaintLanes(manualFrames().frames);
    const list = createLaneListeners(lanes, 2);
    const told = new Set<number>();
    const slots = Array.from({ length: 40 }, (_, i) =>
      list.add((i % PAINT_LANE_COUNT) as PaintLane, () => told.add(i)),
    );
    slots.forEach(list.mark);
    list.send();
    lanes.flush();
    assert.equal(told.size, 40);
  });

  it("may mark one another while they are being told", () => {
    const lanes = createPaintLanes(manualFrames().frames);
    const list = createLaneListeners(lanes, 2);
    const told: string[] = [];
    let second = -1;
    const first = list.add(LEFT_RAIL_LANE, () => {
      told.push("first");
      list.mark(second);
      list.send();
    });
    second = list.add(LEFT_RAIL_LANE, () => told.push("second"));
    list.mark(first);
    list.send();
    lanes.flush();
    lanes.flush();
    assert.deepEqual(told, ["first", "second"]);
  });
});
