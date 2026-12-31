import {
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type FocusEvent,
  type ReactElement,
} from "react";
import { flushSync } from "react-dom";
import {
  ROW_OVERSCAN,
  WHOLE_LIST_MAX,
  coversRows,
  nextRowSpan,
  rowStretches,
  rowsInView,
  type RowSpan,
} from "../lib/rowWindow";
import { useStableCallback } from "../lib/stableCallback";

/** Stands in for the height of a view that has not been laid out yet. */
const UNMEASURED_VIEW_PX = 720;

interface Props<T> {
  readonly rows: readonly T[];
  readonly idOf: (row: T) => string;
  /** Draws one row. Its outer element must carry `data-row-id` with the row's id. */
  readonly drawRow: (row: T, index: number) => ReactElement;
  /** Every row's height in pixels, the space around it included. */
  readonly rowHeight: number;
  /** The class of the element around the list that scrolls. */
  readonly scrollerClass: string;
  /** Changes when something above the list, in the same scroller, grows or shrinks. */
  readonly above?: string | number;
}

/**
 * A list with rows of one height. A long one draws only the rows in view and a few past each edge, with
 * empty space for the rest, so a Captain with hundreds of crewmates costs no more than one with thirty.
 */
export function WindowedRows<T>({
  rows,
  idOf,
  drawRow,
  rowHeight,
  scrollerClass,
  above = 0,
}: Props<T>) {
  const listRef = useRef<HTMLDivElement | null>(null);
  const [span, setSpan] = useState<RowSpan>(() => ({
    from: 0,
    to: Math.ceil(UNMEASURED_VIEW_PX / rowHeight) + ROW_OVERSCAN,
  }));
  const [focusedId, setFocusedId] = useState<string | null>(null);
  const windowed = rows.length > WHOLE_LIST_MAX;

  const look = useStableCallback((scroller: Element, scrolling: boolean) => {
    const list = listRef.current;
    if (!list) {
      return;
    }
    const top = scroller.getBoundingClientRect().top - list.getBoundingClientRect().top;
    const inView = rowsInView(
      rows.length,
      top,
      scroller.clientHeight || UNMEASURED_VIEW_PX,
      rowHeight,
    );
    const next = nextRowSpan(span, inView, rows.length);
    if (next === span) {
      return;
    }
    if (scrolling && !coversRows(span, inView)) {
      // why: a jump, such as a drag of the scroll bar, lands where nothing is drawn, and an update a frame later would show that gap
      flushSync(() => setSpan(next));
    } else {
      setSpan(next);
    }
  });

  useLayoutEffect(() => {
    const scroller = windowed ? listRef.current?.closest(`.${scrollerClass}`) : null;
    if (!scroller) {
      return;
    }
    const onScroll = () => look(scroller, true);
    scroller.addEventListener("scroll", onScroll, { passive: true });
    const resized = new ResizeObserver(() => look(scroller, false));
    resized.observe(scroller);
    return () => {
      scroller.removeEventListener("scroll", onScroll);
      resized.disconnect();
    };
  }, [windowed, scrollerClass, look]);

  // why: rows that came or went, here or above, move what is in view without a scroll
  useLayoutEffect(() => {
    const scroller = windowed ? listRef.current?.closest(`.${scrollerClass}`) : null;
    if (scroller) {
      look(scroller, false);
    }
  }, [windowed, scrollerClass, look, rows, above]);

  const onFocus = (e: FocusEvent<HTMLElement>) => {
    setFocusedId((e.target as Element).closest("[data-row-id]")?.getAttribute("data-row-id") ?? null);
  };
  const onBlur = (e: FocusEvent<HTMLElement>) => {
    if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
      setFocusedId(null);
    }
  };

  const held =
    windowed && focusedId !== null ? rows.findIndex((row) => idOf(row) === focusedId) : -1;
  const stretches = windowed
    ? rowStretches(rows.length, span, held === -1 ? null : held)
    : [{ kind: "rows", from: 0, to: rows.length } as const];
  return (
    <div
      ref={listRef}
      className="windowed-rows"
      data-row-count={rows.length}
      style={{ "--row-height": `${rowHeight}px` } as CSSProperties}
      onFocus={onFocus}
      onBlur={onBlur}
    >
      {stretches.flatMap((part) =>
        part.kind === "rows"
          ? rows.slice(part.from, part.to).map((row, i) => drawRow(row, part.from + i))
          : [
              <div
                key={`space:${part.from === 0 ? "top" : part.from + part.skipped === rows.length ? "end" : "gap"}`}
                className="windowed-rows-space"
                aria-hidden="true"
                style={{ height: `${part.skipped * rowHeight}px` }}
              />,
            ],
      )}
    </div>
  );
}
