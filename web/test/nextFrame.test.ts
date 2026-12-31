import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { installFakeDom } from "./helpers/fakeDom";

const win = installFakeDom();
const { nextFrame } = await import("../src/lib/nextFrame");

const turn = () => new Promise<void>((resolve) => setImmediate(resolve));

describe("waiting for the next frame", () => {
  it("lets everyone who asked before it go on together, and later ones with the one after", async () => {
    const log: string[] = [];
    void nextFrame().then(() => log.push("a"));
    await turn();
    void nextFrame().then(() => log.push("b"));
    await turn();
    assert.equal(log.length, 0);
    assert.equal(win.runFrame(), 1, "one frame is asked for, however many wait");
    void nextFrame().then(() => log.push("c"));
    await turn();
    assert.deepEqual(log, ["a", "b"]);
    win.runFrame();
    await turn();
    assert.deepEqual(log, ["a", "b", "c"]);
  });

  it("does not wait for a frame that a hidden page never draws", async () => {
    await nextFrame();
  });
});
