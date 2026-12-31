import { clampDrawerHeight, type DrawerBounds } from "./terminalLayout";

/** A drag released below this height hides the drawer. */
export const DRAWER_SNAP_PX = 96;
/** One arrow key on the splitter. */
export const DRAWER_STEP_PX = 16;
/** One arrow key with Shift. */
export const DRAWER_STEP_LARGE_PX = 64;

/** The height a drag asks for: the pointer moving up makes the drawer taller. */
export function dragHeight(startHeight: number, startY: number, pointerY: number): number {
  return startHeight + (startY - pointerY);
}

export interface DragPreview {
  readonly height: number;
  /** True while letting go would hide the drawer. */
  readonly collapsing: boolean;
}

/** What the drawer shows while the pointer is still down. */
export function previewDrag(rawHeight: number, bounds: DrawerBounds): DragPreview {
  return { height: clampDrawerHeight(rawHeight, bounds), collapsing: rawHeight < DRAWER_SNAP_PX };
}

export type ResizeOutcome =
  | { readonly kind: "resize"; readonly height: number }
  | { readonly kind: "collapse" }
  | { readonly kind: "maximize" };

/** What happens when the pointer lets go. */
export function releaseDrag(rawHeight: number, bounds: DrawerBounds): ResizeOutcome {
  if (rawHeight < DRAWER_SNAP_PX) {
    return { kind: "collapse" };
  }
  return { kind: "resize", height: clampDrawerHeight(rawHeight, bounds) };
}

/** What a key on the splitter does, or null for a key it leaves alone. */
export function keyboardResize(
  key: string,
  shiftKey: boolean,
  currentHeight: number,
  bounds: DrawerBounds,
): ResizeOutcome | null {
  const step = shiftKey ? DRAWER_STEP_LARGE_PX : DRAWER_STEP_PX;
  if (key === "ArrowUp") {
    return { kind: "resize", height: clampDrawerHeight(currentHeight + step, bounds) };
  }
  if (key === "ArrowDown") {
    return { kind: "resize", height: clampDrawerHeight(currentHeight - step, bounds) };
  }
  if (key === "Home") {
    return { kind: "collapse" };
  }
  if (key === "End") {
    return { kind: "maximize" };
  }
  return null;
}
