import { useEffect, useRef, type RefObject } from "react";

/** The part of a scrolling list the anchor reads and moves. */
export interface AnchorList {
  scrollTop: number;
  readonly scrollHeight: number;
  readonly clientHeight: number;
}

const lists = new Set<() => void>();

/**
 * Says that the room has just changed height. Call it right after the change is written to the page,
 * so every open message list can put its reader back before the next paint.
 */
export function settleViewportResize(): void {
  // a list that goes away while the others are told is no reason to skip one
  for (const settle of Array.from(lists)) {
    settle();
  }
}

/**
 * Puts a reader who was at the newest message back there after the list changed height. Returns true
 * when the list had to move.
 * why: the terminal drawer takes its height from the bottom of the room, so the top of the list never
 * moves. A reader further up therefore keeps the same message at the same place with nothing done,
 * and when the list grows the browser itself holds a reader at the end there. The one case left is a
 * list that got shorter under a reader at the newest message, who would otherwise lose the last lines.
 */
export function keepAtNewest(list: AnchorList): boolean {
  if (list.scrollHeight - list.clientHeight - list.scrollTop < 1) {
    return false;
  }
  list.scrollTop = list.scrollHeight;
  return true;
}

export interface ViewportAnchorOptions {
  /** True while the reader is at the newest message. */
  readonly pinned: () => boolean;
  /** True while something else owns the scroll position: older messages being added above, or a drag selection. */
  readonly held: () => boolean;
  /** Set while this hook moves the list, so the list's own scroll handler leaves that scroll alone. */
  readonly guard: { current: boolean };
}

/**
 * Keeps a message list where its reader left it while the terminal drawer opens, resizes or hides.
 * The draft, the loaded messages and the unread marker are not touched.
 * why: the list is told about each change by the drawer, so it needs no observer of its own and does
 * nothing at all while the drawer stays as it is
 */
export function useViewportResizeAnchor(
  listRef: RefObject<HTMLElement | null>,
  roomKey: string,
  options: ViewportAnchorOptions,
): void {
  const latest = useRef(options);
  latest.current = options;

  useEffect(() => {
    const list = listRef.current;
    if (!list) {
      return;
    }
    const settle = () => {
      const { pinned, held, guard } = latest.current;
      const selection = window.getSelection();
      // why: a selection inside this list is being read or dragged, and moving the list would move it from under the pointer; a selection in the terminal does not count
      const selecting = selection !== null && !selection.isCollapsed && list.contains(selection.anchorNode);
      if (!pinned() || held() || selecting || !keepAtNewest(list)) {
        return;
      }
      // why: the scroll event for this move arrives with the next frame, and the list's own handler must not read it as the reader scrolling
      guard.current = true;
      window.requestAnimationFrame(() => {
        guard.current = false;
      });
    };
    lists.add(settle);
    return () => {
      lists.delete(settle);
    };
  }, [listRef, roomKey]);
}
