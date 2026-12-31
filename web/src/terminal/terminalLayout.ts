import { settleViewportResize } from "../lib/scrollAnchor";
import { TERMINAL_HEIGHT_PROPERTY } from "./terminalStage";

/** Shortest the open drawer may be. */
export const DRAWER_MIN_PX = 180;
/** Tallest the open drawer may be, short of maximized. */
export const DRAWER_MAX_PX = 520;
/** The most of the center column the open drawer may take, short of maximized. */
export const DRAWER_MAX_FRACTION = 0.72;
/** The share of the center column a drawer takes until its height is dragged. */
export const DRAWER_DEFAULT_FRACTION = 0.4;
/** The chat keeps at least this much of the center column. */
export const ROOM_RESERVE_MIN_PX = 272;
/** The message list keeps at least this much between the room's header and its message box. */
export const ROOM_MESSAGES_MIN_PX = 96;
/** The drawer's bar alone, which is all a column too short for a drawer shows: a 1px rule and a 41px row of tabs. */
export const DRAWER_BAR_PX = 42;

/** Heights measured in the center column, in CSS pixels. */
export interface StageMetrics {
  readonly stage: number;
  readonly header: number;
  readonly composer: number;
}

export interface DrawerBounds {
  readonly min: number;
  readonly max: number;
  /** False when the column is too short for the shortest drawer. */
  readonly fits: boolean;
}

/** How much of the center column stays with the chat: its header, its message box, and a strip of messages. */
export function roomReserve(metrics: StageMetrics): number {
  return Math.max(ROOM_RESERVE_MIN_PX, metrics.header + metrics.composer + ROOM_MESSAGES_MIN_PX);
}

/** The shortest and tallest drawer the center column allows right now. */
export function drawerBounds(metrics: StageMetrics): DrawerBounds {
  const max = Math.min(
    DRAWER_MAX_PX,
    Math.floor(DRAWER_MAX_FRACTION * metrics.stage),
    Math.floor(metrics.stage - roomReserve(metrics)),
  );
  return { min: DRAWER_MIN_PX, max, fits: max >= DRAWER_MIN_PX };
}

export function clampDrawerHeight(px: number, bounds: DrawerBounds): number {
  return Math.round(Math.min(bounds.max, Math.max(bounds.min, px)));
}

/** The height a drawer opens at before anyone has dragged it. */
export function defaultDrawerHeight(metrics: StageMetrics): number {
  return clampDrawerHeight(DRAWER_DEFAULT_FRACTION * metrics.stage, drawerBounds(metrics));
}

export interface DrawerHeight {
  readonly height: number;
  /**
   * True when the column is too short for the shortest drawer. The drawer then shows only its bar,
   * which still offers maximize, and the height dragged earlier is kept for when there is room again.
   */
  readonly cramped: boolean;
}

/** The height an open drawer takes: the one dragged earlier, or the default, held within the bounds. */
export function resolveDrawerHeight(manual: number | null, metrics: StageMetrics): DrawerHeight {
  const bounds = drawerBounds(metrics);
  if (!bounds.fits) {
    return { height: 0, cramped: true };
  }
  const wanted = manual ?? DRAWER_DEFAULT_FRACTION * metrics.stage;
  return { height: clampDrawerHeight(wanted, bounds), cramped: false };
}

/** Everything about an open drawer's size that the stage works out for it. */
export interface StageLayout {
  /** The height of the drawer's row while it is not maximized. */
  readonly height: number;
  readonly min: number;
  readonly max: number;
  /** True when only the drawer's bar fits. */
  readonly cramped: boolean;
}

export function stageLayout(manual: number | null, metrics: StageMetrics): StageLayout {
  const bounds = drawerBounds(metrics);
  const resolved = resolveDrawerHeight(manual, metrics);
  return {
    height: resolved.cramped ? DRAWER_BAR_PX : resolved.height,
    min: bounds.min,
    max: Math.max(bounds.min, bounds.max),
    cramped: resolved.cramped,
  };
}

interface MeasuredElement {
  readonly clientHeight: number;
  querySelector(selector: string): { readonly offsetHeight: number } | null;
}

/** Reads the three heights the bounds are worked out from. Three layout reads, and no writes. */
export function measureStage(stage: MeasuredElement): StageMetrics {
  return {
    stage: stage.clientHeight,
    header: stage.querySelector(".chat-header")?.offsetHeight ?? 0,
    composer: stage.querySelector(".composer-wrap")?.offsetHeight ?? 0,
  };
}

interface StyledElement {
  readonly style: {
    getPropertyValue(name: string): string;
    setProperty(name: string, value: string): void;
    removeProperty(name: string): unknown;
  };
}

/**
 * Gives the drawer's row a height. Returns false when the row already had that height, in which case
 * nothing on the page is touched.
 * why: every message list is told right after the room changes height, so the change and the list's
 * own correction reach the screen in the same frame
 */
export function writeDrawerHeight(stage: StyledElement, px: number): boolean {
  const height = `${px}px`;
  if (stage.style.getPropertyValue(TERMINAL_HEIGHT_PROPERTY) === height) {
    return false;
  }
  stage.style.setProperty(TERMINAL_HEIGHT_PROPERTY, height);
  settleViewportResize();
  return true;
}
