import type { FakeWindow } from "./fakeDom";

type Act = (run: () => Promise<void> | void) => Promise<void>;

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/** Opens the whole console on the test page, and gives a test the ways to wait for it. */
export async function openConsole(win: FakeWindow) {
  const react = await import("react");
  const act = react.act as unknown as Act;
  const { createRoot } = await import("react-dom/client");
  const { App } = await import("../../src/App");
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);

  /**
   * Lets the console run until `done` holds, then a little longer so a late extra request would show.
   * why: React draws what a timer or an answer from the daemon changed only when an `act` ends, so the wait is made of short ones
   */
  async function settle(done: () => boolean, what: string, lingerMs = 260): Promise<void> {
    const deadline = Date.now() + 15_000;
    while (!done()) {
      if (Date.now() > deadline) {
        throw new Error(`Timed out waiting for ${what}`);
      }
      await act(async () => {
        await sleep(15);
        win.runFrames();
      });
    }
    await wait(lingerMs);
  }
  async function wait(ms: number): Promise<void> {
    await act(async () => {
      await sleep(ms);
      win.runFrames();
    });
  }

  /** The room on screen; the ones left just before it are in the page too, out of sight. */
  const room = () => host.querySelector('.room-pane[data-place="here"]');

  await act(async () => root.render(react.createElement(App)));
  return {
    act,
    host,
    settle,
    wait,
    room,
    close: () => act(async () => root.unmount()),
    /** The text of the messages in the room on screen. */
    thread: () => room()?.querySelector(".chat-thread")?.textContent ?? "",
    title: () => room()?.querySelector(".chat-title")?.textContent ?? null,
    openCaptain: (missionId: string) =>
      act(async () => void host.querySelector(`[data-mission-id="${missionId}"] .captain-row`)?.click()),
    openCrewmate: (workerId: string) =>
      act(async () => void host.querySelector(`[data-row-id="${workerId}"] .crew-node-btn`)?.click()),
  };
}
