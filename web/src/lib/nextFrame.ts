import { frameScheduler } from "./frameBatcher";

let waiting: Promise<void> | null = null;

/**
 * Resolves at the start of the next frame, at the same moment for everyone who asked before it.
 * why: a room that opens asks for several things at once, and applying each answer as it comes draws the page
 * once for each; applied at the start of one frame they draw it once, and are on screen no later. It is not for
 * answers whose order matters, since a later one could overtake them while they wait.
 */
export function nextFrame(): Promise<void> {
  waiting ??= new Promise((resolve) => {
    frameScheduler(() => {
      waiting = null;
      resolve();
    });
  });
  return waiting;
}
