import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import { installFakeDom } from "./helpers/fakeDom";

const win = installFakeDom();
const { act, createElement, useState } = await import("react");
const { createRoot } = await import("react-dom/client");
const { dropRoomUi, getRoomUi, resetRoomUi, setRoomUi, useRoomUi } = await import(
  "../src/lib/roomUiState"
);
const { useNowMs } = await import("../src/lib/sharedClock");

const mounted: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
  resetRoomUi();
});

async function mount(component: () => null): Promise<void> {
  const root = createRoot(win.document.createElement("div") as unknown as Element);
  await act(async () => {
    root.render(createElement(component));
  });
  mounted.push(async () => {
    await act(async () => root.unmount());
  });
}

describe("what a room keeps of its own look", () => {
  it("shows the other room's values in the very draw that opens it", async () => {
    setRoomUi("b", "panel", true);
    const seen: string[] = [];
    let open: (key: string) => void = () => {};
    let setPanel: (next: boolean) => void = () => {};
    await mount(() => {
      const [roomKey, setRoomKey] = useState("a");
      const [panel, set] = useRoomUi(roomKey, "panel", false);
      open = setRoomKey;
      setPanel = set;
      seen.push(`${roomKey}:${panel}`);
      return null;
    });
    await act(async () => open("b"));
    assert.deepEqual(seen, ["a:false", "b:true"], "one draw, with nothing to reset");
    await act(async () => setPanel(false));
    await act(async () => open("a"));
    assert.deepEqual(seen.slice(2), ["b:false", "a:false"]);
  });

  it("puts a late answer in the room it was asked in", async () => {
    let open: (key: string) => void = () => {};
    let setErr: (next: string | null) => void = () => {};
    let shown: string | null = null;
    await mount(() => {
      const [roomKey, setRoomKey] = useState("a");
      const [err, set] = useRoomUi<string | null>(roomKey, "err", null);
      open = setRoomKey;
      setErr = set;
      shown = err;
      return null;
    });
    const setErrOfA = setErr;
    await act(async () => open("b"));
    await act(async () => setErrOfA("Failed to send."));
    assert.equal(shown, null, "the room on screen has nothing to do with it");
    assert.equal(getRoomUi("a", "err", null), "Failed to send.");
  });

  it("draws nothing for another room, or for the value it has", async () => {
    let draws = 0;
    await mount(() => {
      useRoomUi("a", "count", 1);
      draws += 1;
      return null;
    });
    await act(async () => {
      setRoomUi("b", "count", 5);
      setRoomUi("a", "count", 1);
    });
    assert.equal(draws, 1);
    await act(async () => setRoomUi("a", "count", 2));
    assert.equal(draws, 2);
  });

  it("forgets what is only of use while the room is open", () => {
    setRoomUi("a", "err", "no");
    setRoomUi("a", "panel", true);
    dropRoomUi("a", ["err", "never set"]);
    assert.equal(getRoomUi("a", "err", null), null);
    assert.equal(getRoomUi("a", "panel", false), true);
  });

  it("is kept for a limited number of rooms", () => {
    for (let i = 0; i < 200; i += 1) {
      setRoomUi(`r-${i}`, "n", i);
    }
    assert.equal(getRoomUi("r-0", "n", -1), -1);
    assert.equal(getRoomUi("r-199", "n", -1), 199);
  });
});

describe("the clock the room's running times share", () => {
  it("runs one timer for all of them, and none when nothing runs", async (t) => {
    t.mock.timers.enable({ apis: ["setInterval"] });
    const started = t.mock.method(globalThis, "setInterval");
    const draws = { every: 0, slow: 0, off: 0 };
    const tick = async (seconds: number) => {
      for (let i = 0; i < seconds; i += 1) {
        await act(async () => {
          t.mock.timers.tick(1000);
          win.runFrames();
        });
      }
    };
    await mount(() => {
      useNowMs(1);
      draws.every += 1;
      return null;
    });
    await mount(() => {
      useNowMs(15);
      draws.slow += 1;
      return null;
    });
    await mount(() => {
      useNowMs(0);
      draws.off += 1;
      return null;
    });
    assert.equal(started.mock.callCount(), 1);
    await tick(15);
    assert.deepEqual(draws, { every: 16, slow: 2, off: 1 });
    for (const unmount of mounted.splice(0)) {
      await unmount();
    }
    await tick(3);
    assert.deepEqual(draws, { every: 16, slow: 2, off: 1 });
  });
});
