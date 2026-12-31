// why: the stage fetches the drawer, and with it the emulator, the first time the drawer is shown. The
// emulator needs a real browser, so a test that shows the drawer answers that one import with a stand-in.
// Nothing in the app changes for this: the stage's own `import("./TerminalDrawer")` is what gets answered.
import { registerHooks } from "node:module";
import type { TerminalPanelProps } from "../../src/terminal/TerminalPanel";

export type DrawerProps = Omit<TerminalPanelProps, "deps">;

const STAND_IN = new URL("./fakeTerminalDrawer.ts", import.meta.url).href;
let asked = 0;
let gate: Promise<void> | null = null;

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === "./TerminalDrawer" && context.parentURL?.endsWith("/src/terminal/RoomStage.tsx") === true) {
      asked += 1;
      return nextResolve(STAND_IN, context);
    }
    return nextResolve(specifier, context);
  },
});

/** What the stand-in drawer was handed and how often it came and went. */
export const fakeDrawer = {
  /** What the stage handed the drawer each time it drew, oldest first. */
  props: [] as DrawerProps[],
  mounts: 0,
  unmounts: 0,
  /** True makes the drawer break while it draws. */
  failing: false,
  /** The props it drew with last. */
  last(): DrawerProps {
    const props = fakeDrawer.props[fakeDrawer.props.length - 1];
    if (!props) {
      throw new Error("the drawer has not been drawn");
    }
    return props;
  },
  reset(): void {
    fakeDrawer.props.length = 0;
    fakeDrawer.mounts = 0;
    fakeDrawer.unmounts = 0;
    fakeDrawer.failing = false;
  },
};

/** How many times the stage has asked for the drawer's code. Zero until a drawer is first shown. */
export function drawerLoads(): number {
  return asked;
}

/**
 * Holds the drawer's code back, so a test can look at the page while it is on its way. Returns the
 * function that lets it through. The code loads once, so this only matters before the first drawer is shown.
 */
export function holdDrawerLoad(): () => void {
  let open: () => void = () => {};
  gate = new Promise<void>((resolve) => {
    open = resolve;
  });
  return () => {
    gate = null;
    open();
  };
}

/** What the stand-in waits for before it finishes loading. */
export function drawerLoadGate(): Promise<void> | null {
  return gate;
}
