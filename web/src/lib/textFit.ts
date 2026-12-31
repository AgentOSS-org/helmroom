/**
 * Room for words in places where the browser cannot help: a drawing has no wrapping, no ellipsis and no overflow,
 * so what is written in it has to be measured and cut before it is drawn.
 */

/**
 * How wide each character from space to "~" is in Instrument Sans, in hundredths of the font size.
 *
 * Taken from the widest of the weights the console uses, with digits at least as wide as tabular ones, so a
 * measured width is never less than the drawn one.
 */
const GLYPHS = [
  20, 31, 49, 74, 66, 79, 78, 27, 46, 46, 45, 56, 29, 51, 29, 45, 69, 60, 60, 60, 63, 60, 63, 60, 61, 63, 29, 29,
  56, 56, 56, 59, 88, 74, 65, 75, 76, 64, 61, 77, 74, 26, 46, 73, 59, 91, 74, 80, 68, 82, 67, 66, 68, 72, 74, 109,
  72, 72, 64, 46, 45, 46, 56, 49, 36, 58, 63, 57, 63, 58, 38, 63, 62, 27, 27, 57, 27, 95, 62, 61, 63, 63, 40, 51,
  43, 62, 55, 82, 61, 55, 53, 46, 25, 46, 56,
];
const MARKS: Readonly<Record<string, number>> = {
  "·": 17, "…": 77, "–": 61, "—": 91, "‘": 29, "’": 29, "“": 51, "”": 51, "±": 55, "−": 56, "×": 56,
};
/** Letters of other scripts, and emoji, which are drawn from whatever font has them. */
const OTHER_GLYPH = 100;
const EMOJI_GLYPH = 135;

/** The width of a line of text in CSS pixels, rounded up in the reader's favour. */
export function textWidth(text: string, fontPx: number): number {
  let sum = 0;
  for (const ch of text.normalize("NFD")) {
    const code = ch.codePointAt(0)!;
    if (code >= 0x300 && code <= 0x36f) continue;
    sum += GLYPHS[code - 32] ?? MARKS[ch] ?? (code >= 0x1f000 ? EMOJI_GLYPH : OTHER_GLYPH);
  }
  return (sum * fontPx) / 100;
}

/** The text itself when it fits, or as much of its start as fits with an ellipsis. */
export function fitText(text: string, fontPx: number, maxWidth: number): string {
  const full = text.replace(/\s+/g, " ").trim();
  if (textWidth(full, fontPx) <= maxWidth) {
    return full;
  }
  const chars = [...full];
  while (chars.length > 0) {
    chars.pop();
    const cut = `${chars.join("").replace(/[\s,;:·(/—–-]+$/, "")}…`;
    if (textWidth(cut, fontPx) <= maxWidth) {
      return cut;
    }
  }
  return "";
}

/** Splits text into lines no wider than `maxWidth`; what is left after the last line ends in an ellipsis. */
export function wrapText(
  text: string,
  fontPx: number,
  maxWidth: number,
  maxLines: number,
): readonly string[] {
  const words = text.trim().split(/\s+/);
  const lines: string[] = [];
  while (words.length > 0) {
    if (lines.length === maxLines - 1) {
      return [...lines, fitText(words.join(" "), fontPx, maxWidth)];
    }
    let line = words.shift()!;
    while (words.length > 0 && textWidth(`${line} ${words[0]}`, fontPx) <= maxWidth) {
      line = `${line} ${words.shift()}`;
    }
    lines.push(fitText(line, fontPx, maxWidth));
  }
  return lines;
}

/** The height that `count` labels stacked beside a plot need between its top and its bottom label. */
export function labelStackHeight(count: number, gap: number): number {
  return Math.max(0, count - 1) * gap;
}

/**
 * Moves labels apart so each has `gap` of its own, as close to where it belongs as that allows.
 *
 * `wanted` goes from top to bottom. The range has to be at least `labelStackHeight` tall.
 */
export function spreadLabels(
  wanted: readonly number[],
  gap: number,
  top: number,
  bottom: number,
): readonly number[] {
  const ys: number[] = [];
  for (const y of wanted) {
    ys.push(Math.max(y, ys.length === 0 ? top : ys[ys.length - 1]! + gap));
  }
  let limit = bottom;
  for (let i = ys.length - 1; i >= 0; i -= 1) {
    ys[i] = Math.min(ys[i]!, limit);
    limit = ys[i]! - gap;
  }
  return ys;
}

export interface AxisLabel {
  readonly idx: number;
  readonly x: number;
  readonly text: string;
  readonly anchor: "start" | "middle" | "end";
}

/**
 * Picks the names to write under a plot: the first and the last, and between them every one that has room.
 *
 * `xs` are the places the names belong to, from left to right.
 */
export function placeAxisLabels(
  names: readonly string[],
  xs: readonly number[],
  fontPx: number,
  maxNameWidth: number,
): readonly AxisLabel[] {
  const gap = 14;
  const last = names.length - 1;
  if (last < 0) {
    return [];
  }
  if (last === 0) {
    return [{ idx: 0, x: xs[0]!, text: fitText(names[0]!, fontPx, maxNameWidth), anchor: "middle" }];
  }
  const room = Math.min(maxNameWidth, (xs[last]! - xs[0]! - gap) / 2);
  const fit = (idx: number) => fitText(names[idx]!, fontPx, room);
  const first: AxisLabel = { idx: 0, x: xs[0]!, text: fit(0), anchor: "start" };
  const end: AxisLabel = { idx: last, x: xs[last]!, text: fit(last), anchor: "end" };
  const between: AxisLabel[] = [];
  let takenTo = first.x + textWidth(first.text, fontPx) + gap;
  const endsAt = end.x - textWidth(end.text, fontPx) - gap;
  for (let idx = 1; idx < last; idx += 1) {
    const text = fit(idx);
    const half = textWidth(text, fontPx) / 2;
    const x = xs[idx]!;
    if (x - half >= takenTo && x + half <= endsAt) {
      between.push({ idx, x, text, anchor: "middle" });
      takenTo = x + half + gap;
    }
  }
  return [first, ...between, end];
}

/**
 * How the banner shows its figures: each on one line, or with the change under the value. "tight" is the second one
 * without the trend line, which gives its room to the words before any of them has to be scrolled to.
 */
export type BannerLayout = "line" | "stacked" | "tight";

/** Picks the roomiest layout in which every figure is in view at once. */
export function pickBannerLayout(
  widths: { readonly line: number; readonly stacked: number; readonly trend: number },
  room: number,
): BannerLayout {
  if (widths.line + widths.trend <= room) return "line";
  return widths.stacked + widths.trend <= room ? "stacked" : "tight";
}

export interface Callout {
  /** Where the middle of the words is wanted, and then where it is put. */
  readonly x: number;
  readonly y: number;
  readonly width: number;
}

/** Moves the numbers written over the points of a line sideways, so they stay in the plot and off each other. */
export function placeCallouts(
  wanted: readonly Callout[],
  left: number,
  right: number,
  lineHeight: number,
): readonly Callout[] {
  const placed: Callout[] = [];
  for (const item of [...wanted].reverse()) {
    const after = placed[0];
    const beside = after !== undefined && Math.abs(after.y - item.y) < lineHeight;
    const limit = beside ? after.x - after.width / 2 - 8 : right;
    const x = Math.max(left + item.width / 2, Math.min(item.x, limit - item.width / 2));
    placed.unshift({ ...item, x });
  }
  return placed;
}
