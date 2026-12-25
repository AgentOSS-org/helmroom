export type TableAlign = "left" | "center" | "right";
export type TableColKind = "compact" | "medium" | "prose";

export type MdBlock =
  | { readonly kind: "code"; readonly lang: string; readonly code: string }
  | { readonly kind: "heading"; readonly level: number; readonly text: string }
  | { readonly kind: "hr" }
  | { readonly kind: "quote"; readonly lines: readonly string[] }
  | { readonly kind: "ul"; readonly items: readonly string[] }
  | { readonly kind: "ol"; readonly items: readonly string[] }
  | {
      readonly kind: "table";
      readonly headers: readonly string[];
      readonly alignments: readonly TableAlign[];
      readonly rows: readonly (readonly string[])[];
    }
  | { readonly kind: "para"; readonly lines: readonly string[] };

// why: each pattern keeps one way to match a run of spaces, so a long padded line cannot make matching quadratic
const FENCE_RE = /^ {0,3}(`{3,}|~{3,})\s*(?:([a-zA-Z0-9_+#.-]+)\s*)?$/;
const HEADING_RE = /^ {0,3}(#{1,4})\s+(.+)$/;
const HR_RE = /^ {0,3}(?:---+|\*\*\*+|___+)\s*$/;
const UL_RE = /^\s*[-*•]\s+(.*)$/;
const OL_RE = /^\s*\d+[.)]\s+(.*)$/;
const QUOTE_RE = /^ {0,3}>\s?(.*)$/;
const TABLE_SEP_RE = /^\s*(?:\|\s*)?:?-{3,}:?\s*(?:\|\s*:?-{3,}:?\s*)+(?:\|\s*)?$/;

/** Cells longer than this are always prose, so their visible length is not measured. */
const CELL_MEASURE_MAX_CHARS = 2000;

export function splitTableRow(raw: string): string[] {
  let trimmed = raw.trim();
  if (trimmed.startsWith("|")) {
    trimmed = trimmed.slice(1);
  }
  if (trimmed.endsWith("|")) {
    trimmed = trimmed.slice(0, -1);
  }
  return trimmed.split("|").map((c) => c.trim());
}

export function parseTableAlignments(raw: string): TableAlign[] {
  return splitTableRow(raw).map((cell) => {
    const starts = cell.startsWith(":");
    const ends = cell.endsWith(":");
    if (starts && ends) {
      return "center";
    }
    if (ends) {
      return "right";
    }
    return "left";
  });
}

export function visibleCellTextLength(cell: string): number {
  if (cell.length > CELL_MEASURE_MAX_CHARS) {
    return cell.length;
  }
  const withoutLinks = cell.replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1");
  const plain = withoutLinks.replace(/[`*_~]/g, "").trim();
  return plain.length;
}

export function classifyTableColumns(
  headers: readonly string[],
  rows: readonly (readonly string[])[],
): readonly TableColKind[] {
  return headers.map((header, cIdx) => {
    let maxLen = visibleCellTextLength(header);
    for (const row of rows) {
      const len = visibleCellTextLength(row[cIdx] ?? "");
      if (len > maxLen) {
        maxLen = len;
      }
    }
    if (maxLen <= 22) {
      return "compact";
    }
    if (maxLen >= 48) {
      return "prose";
    }
    return "medium";
  });
}

function isClosingFence(line: string, fenceChar: string, fenceMinLen: number): boolean {
  const trimmed = line.trim();
  if (trimmed.length < fenceMinLen) {
    return false;
  }
  for (let i = 0; i < trimmed.length; i += 1) {
    if (trimmed[i] !== fenceChar) {
      return false;
    }
  }
  return true;
}

function headingText(raw: string): string {
  const trimmed = raw.trimEnd();
  // why: a heading holding only spaces still renders as one space, never as nothing
  return trimmed.length > 0 ? trimmed : raw.slice(-1);
}

export function parseBlocks(raw: string): MdBlock[] {
  const lines = raw.replace(/\r\n?/g, "\n").split("\n");
  const blocks: MdBlock[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i]!;
    if (line.trim().length === 0) {
      i += 1;
      continue;
    }

    const fenceMatch = FENCE_RE.exec(line);
    if (fenceMatch) {
      const fenceChars = fenceMatch[1]!;
      const fenceChar = fenceChars[0]!;
      const fenceMinLen = fenceChars.length;
      const lang = fenceMatch[2] ?? "";
      const codeLines: string[] = [];
      i += 1;
      while (i < lines.length) {
        const cur = lines[i]!;
        if (isClosingFence(cur, fenceChar, fenceMinLen)) {
          i += 1;
          break;
        }
        codeLines.push(cur);
        i += 1;
      }
      blocks.push({ kind: "code", lang, code: codeLines.join("\n") });
      continue;
    }

    if (HR_RE.test(line)) {
      blocks.push({ kind: "hr" });
      i += 1;
      continue;
    }

    const headMatch = HEADING_RE.exec(line);
    if (headMatch) {
      blocks.push({
        kind: "heading",
        level: headMatch[1]!.length,
        text: headingText(headMatch[2]!),
      });
      i += 1;
      continue;
    }

    if (QUOTE_RE.test(line)) {
      const qLines: string[] = [];
      while (i < lines.length) {
        const m = QUOTE_RE.exec(lines[i]!);
        if (!m) {
          break;
        }
        qLines.push(m[1]!);
        i += 1;
      }
      blocks.push({ kind: "quote", lines: qLines });
      continue;
    }

    if (UL_RE.test(line)) {
      const items: string[] = [];
      while (i < lines.length) {
        const m = UL_RE.exec(lines[i]!);
        if (!m) {
          break;
        }
        items.push(m[1]!);
        i += 1;
      }
      blocks.push({ kind: "ul", items });
      continue;
    }

    if (OL_RE.test(line)) {
      const items: string[] = [];
      while (i < lines.length) {
        const m = OL_RE.exec(lines[i]!);
        if (!m) {
          break;
        }
        items.push(m[1]!);
        i += 1;
      }
      blocks.push({ kind: "ol", items });
      continue;
    }

    if (line.includes("|") && i + 1 < lines.length && TABLE_SEP_RE.test(lines[i + 1]!)) {
      const headers = splitTableRow(line);
      const alignments = parseTableAlignments(lines[i + 1]!);
      i += 2;
      const rows: string[][] = [];
      while (i < lines.length) {
        const cur = lines[i]!;
        if (cur.trim().length === 0 || !cur.includes("|")) {
          break;
        }
        rows.push(splitTableRow(cur));
        i += 1;
      }
      blocks.push({ kind: "table", headers, alignments, rows });
      continue;
    }

    const paraLines: string[] = [];
    while (i < lines.length) {
      const cur = lines[i]!;
      const nextIsTableSep =
        cur.includes("|") && i + 1 < lines.length && TABLE_SEP_RE.test(lines[i + 1]!);
      if (
        cur.trim().length === 0 ||
        FENCE_RE.test(cur) ||
        HR_RE.test(cur) ||
        HEADING_RE.test(cur) ||
        QUOTE_RE.test(cur) ||
        UL_RE.test(cur) ||
        OL_RE.test(cur) ||
        nextIsTableSep
      ) {
        break;
      }
      paraLines.push(cur);
      i += 1;
    }
    if (paraLines.length > 0) {
      blocks.push({ kind: "para", lines: paraLines });
    }
  }

  return blocks;
}

/**
 * Finds the next `needle` at or after `from`, remembering the last answer for each needle.
 * A scanner that moves forward through one string can ask repeatedly without rescanning it.
 */
export class ForwardFinder {
  private readonly text: string;
  private readonly found = new Map<string, { readonly from: number; readonly at: number }>();

  constructor(text: string) {
    this.text = text;
  }

  indexOf(needle: string, from: number): number {
    const start = Math.max(0, from);
    const last = this.found.get(needle);
    // why: nothing lies between an earlier start and its answer, so that answer also holds from any point in between
    if (last && last.from <= start && (last.at === -1 || last.at >= start)) {
      return last.at;
    }
    const at = this.text.indexOf(needle, start);
    this.found.set(needle, { from: start, at });
    return at;
  }
}

const WRAP_CHARS_PER_LINE = 96;
const LINE_PX = 21;
const BLOCK_GAP_PX = 8;

function wrappedLines(text: string): number {
  return Math.max(1, Math.ceil(text.length / WRAP_CHARS_PER_LINE));
}

/** Rough rendered height of one block in pixels, used only to reserve space before it is laid out. */
export function estimateBlockHeight(block: MdBlock): number {
  switch (block.kind) {
    case "code": {
      let lineCount = 1;
      for (let i = 0; i < block.code.length; i += 1) {
        if (block.code.charCodeAt(i) === 10) {
          lineCount += 1;
        }
      }
      return 52 + lineCount * 18;
    }
    case "heading":
      return block.level <= 2 ? 30 : 26;
    case "hr":
      return 17;
    case "quote":
      return 8 + block.lines.reduce((sum, ln) => sum + wrappedLines(ln) * LINE_PX, 0);
    case "ul":
    case "ol":
      return block.items.reduce((sum, item) => sum + wrappedLines(item) * LINE_PX + 3, 0);
    case "table":
      return 20 + (block.rows.length + 1) * 34;
    case "para":
      return block.lines.reduce((sum, ln) => sum + wrappedLines(ln) * LINE_PX, 0);
  }
}

export interface MdChunk {
  /** Index of the first block in the chunk. */
  readonly start: number;
  /** Index one past the last block in the chunk. */
  readonly end: number;
  readonly estimatedHeightPx: number;
}

export interface ChunkPlanOptions {
  /** Bodies estimated shorter than this render as one piece. */
  readonly minTotalHeightPx?: number;
  readonly targetChunkHeightPx?: number;
  readonly maxBlocksPerChunk?: number;
}

/**
 * Splits a long body into runs of blocks that each cover a few screens.
 * Returns an empty list when the body is short enough to render in one piece.
 */
export function planChunks(
  blocks: readonly MdBlock[],
  opts: ChunkPlanOptions = {},
): readonly MdChunk[] {
  const minTotal = opts.minTotalHeightPx ?? 6000;
  const target = opts.targetChunkHeightPx ?? 2400;
  const maxBlocks = Math.max(1, opts.maxBlocksPerChunk ?? 64);
  const heights = blocks.map(estimateBlockHeight);
  const total = heights.reduce((sum, h) => sum + h + BLOCK_GAP_PX, 0);
  if (blocks.length < 2 || total < minTotal) {
    return [];
  }
  const chunks: MdChunk[] = [];
  let start = 0;
  let acc = 0;
  for (let i = 0; i < blocks.length; i += 1) {
    acc += heights[i]! + BLOCK_GAP_PX;
    const count = i + 1 - start;
    if (acc >= target || count >= maxBlocks) {
      chunks.push({ start, end: i + 1, estimatedHeightPx: Math.round(acc - BLOCK_GAP_PX) });
      start = i + 1;
      acc = 0;
    }
  }
  if (start < blocks.length) {
    chunks.push({
      start,
      end: blocks.length,
      estimatedHeightPx: Math.round(Math.max(LINE_PX, acc - BLOCK_GAP_PX)),
    });
  }
  return chunks.length > 1 ? chunks : [];
}

export interface ParsedMarkdown {
  /** Distinct for every parse, so a view can tell when it holds a different body. */
  readonly id: number;
  readonly blocks: readonly MdBlock[];
  /** Empty when the body is rendered in one piece. */
  readonly chunks: readonly MdChunk[];
}

/** Bodies shorter than this parse in well under a millisecond, so remembering them is not worth the memory. */
const CACHE_MIN_CHARS = 4096;
const CACHE_MAX_ENTRIES = 48;
const CACHE_MAX_CHARS = 12 * 1024 * 1024;

const parsedCache = new Map<string, ParsedMarkdown>();
let parsedCacheChars = 0;
let nextParsedId = 1;

function parseFresh(text: string): ParsedMarkdown {
  const blocks = parseBlocks(text);
  return { id: nextParsedId++, blocks, chunks: planChunks(blocks) };
}

/**
 * Parses a Markdown body, remembering large ones so that returning to a room or
 * re-rendering a message never parses the same hundreds of kilobytes twice.
 */
export function getParsedMarkdown(text: string): ParsedMarkdown {
  if (text.length < CACHE_MIN_CHARS) {
    return parseFresh(text);
  }
  const hit = parsedCache.get(text);
  if (hit) {
    // why: re-inserting marks the entry as most recently used
    parsedCache.delete(text);
    parsedCache.set(text, hit);
    return hit;
  }
  const parsed = parseFresh(text);
  if (text.length > CACHE_MAX_CHARS) {
    return parsed;
  }
  parsedCache.set(text, parsed);
  parsedCacheChars += text.length;
  while (parsedCache.size > CACHE_MAX_ENTRIES || parsedCacheChars > CACHE_MAX_CHARS) {
    const oldest = parsedCache.keys().next();
    if (oldest.done) {
      break;
    }
    parsedCache.delete(oldest.value);
    parsedCacheChars -= oldest.value.length;
  }
  return parsed;
}

export function parsedMarkdownCacheStats(): { readonly entries: number; readonly chars: number } {
  return { entries: parsedCache.size, chars: parsedCacheChars };
}

export function clearParsedMarkdownCache(): void {
  parsedCache.clear();
  parsedCacheChars = 0;
}
