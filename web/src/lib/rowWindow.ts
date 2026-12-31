/** A list this long or shorter is drawn whole. */
export const WHOLE_LIST_MAX = 30;

/** Rows drawn past each edge of the visible part, so a scroll shows rows that are already there. */
export const ROW_OVERSCAN = 8;

/** The rows from `from` up to, but not including, `to`. */
export interface RowSpan {
  readonly from: number;
  readonly to: number;
}

/** The rows that show in a view `height` tall whose top edge is `top` below the first row's top. */
export function rowsInView(count: number, top: number, height: number, rowHeight: number): RowSpan {
  const from = Math.min(count, Math.max(0, Math.floor(top / rowHeight)));
  const to = Math.min(count, Math.max(from, Math.ceil((top + height) / rowHeight)));
  return { from, to };
}

/** Whether every row of `inner` is in `outer`. */
export function coversRows(outer: RowSpan, inner: RowSpan): boolean {
  return inner.from >= outer.from && inner.to <= outer.to;
}

/**
 * The span to draw for the rows in view: `drawn` for as long as it reaches far enough past them, else
 * a new one. Keeping it means most scroll steps draw nothing.
 */
export function nextRowSpan(
  drawn: RowSpan,
  inView: RowSpan,
  count: number,
  overscan: number = ROW_OVERSCAN,
): RowSpan {
  const slack = Math.floor(overscan / 2);
  const wanted = {
    from: Math.max(0, inView.from - slack),
    to: Math.min(count, inView.to + slack),
  };
  // why: a view that got shorter must also give rows back, or the list would keep the most it ever drew
  const size = drawn.to - drawn.from;
  if (coversRows(drawn, wanted) && drawn.to <= count && size <= inView.to - inView.from + overscan * 3) {
    return drawn;
  }
  return {
    from: Math.max(0, inView.from - overscan),
    to: Math.min(count, inView.to + overscan),
  };
}

/** One stretch of a list: rows to draw, or the empty space that stands in for `skipped` rows. */
export type RowStretch =
  | { readonly kind: "rows"; readonly from: number; readonly to: number }
  | { readonly kind: "space"; readonly from: number; readonly skipped: number };

/**
 * Lays out a whole list as rows and empty space. The row at `held` is drawn wherever it is, with the
 * rows next to it, so the row that has the keyboard focus never leaves the page.
 */
export function rowStretches(count: number, span: RowSpan, held: number | null): readonly RowStretch[] {
  const spans: RowSpan[] = [{ from: Math.min(span.from, count), to: Math.min(span.to, count) }];
  if (held !== null && held >= 0 && held < count) {
    // why: Tab and Shift+Tab go to the next row on the page, so the held row's neighbors stay with it
    spans.push({ from: Math.max(0, held - 1), to: Math.min(count, held + 2) });
    spans.sort((a, b) => a.from - b.from);
  }
  const out: RowStretch[] = [];
  let at = 0;
  for (const next of spans) {
    const from = Math.max(at, next.from);
    if (next.to <= from) {
      continue;
    }
    if (from > at) {
      out.push({ kind: "space", from: at, skipped: from - at });
    }
    out.push({ kind: "rows", from, to: next.to });
    at = next.to;
  }
  if (at < count) {
    out.push({ kind: "space", from: at, skipped: count - at });
  }
  return out;
}
