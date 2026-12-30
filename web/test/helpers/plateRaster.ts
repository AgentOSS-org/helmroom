// why: no two icons may look alike with their colors taken away, and only pixels can show that; this draws a plate's
// paths at sidebar size in shades of one ink, so the icon tests need no browser
import type { HubPlate } from "../../src/lib/hubPlates";

type Point = readonly [x: number, y: number];

const TILE = 36;
const CURVE_STEPS = 10;
const TONE = { f: 1, g: 0, s: 0.42, h: 0 } as const;

function arcPoints(from: Point, r: Point, large: boolean, sweep: boolean, to: Point): Point[] {
  // the arc is measured on a circle by squeezing x to match; no drawing uses a tilted ellipse
  const squeeze = r[1] / r[0];
  const [x1, x2] = [from[0] * squeeze, to[0] * squeeze];
  const [dx, dy] = [x2 - x1, to[1] - from[1]];
  const dist = Math.hypot(dx, dy);
  const radius = Math.max(r[1], dist / 2);
  const rise = Math.sqrt(Math.max(0, radius * radius - (dist * dist) / 4)) * (large === sweep ? -1 : 1);
  const cx = (x1 + x2) / 2 - (dy / dist) * rise;
  const cy = (from[1] + to[1]) / 2 + (dx / dist) * rise;
  const start = Math.atan2(from[1] - cy, x1 - cx);
  let turn = Math.atan2(to[1] - cy, x2 - cx) - start;
  if (sweep && turn < 0) {
    turn += 2 * Math.PI;
  } else if (!sweep && turn > 0) {
    turn -= 2 * Math.PI;
  }
  return Array.from({ length: CURVE_STEPS * 2 }, (_, i): Point => {
    const a = start + (turn * (i + 1)) / (CURVE_STEPS * 2);
    return [(cx + radius * Math.cos(a)) / squeeze, cy + radius * Math.sin(a)];
  });
}

/** Turns path data into straight-sided outlines. Knows the absolute commands the drawings use, and rejects others. */
export function flattenPath(d: string): Point[][] {
  const tokens = d.match(/[A-Za-z]|-?\d*\.?\d+/g) ?? [];
  const lines: Point[][] = [];
  let i = 0;
  let command = "";
  let at: Point = [0, 0];
  let bend: Point = at;
  const num = () => Number(tokens[i++]);
  const point = (): Point => [num(), num()];
  while (i < tokens.length) {
    if (/[A-Za-z]/.test(tokens[i]!)) {
      command = tokens[i++]!;
    }
    if (command === "M") {
      at = point();
      lines.push([at]);
      command = "L";
      continue;
    }
    const line = lines.at(-1)!;
    if (command === "Z") {
      at = line[0]!;
      line.push(at);
      continue;
    }
    if (command === "C" || command === "S") {
      const from = at;
      const c1: Point = command === "C" ? point() : [2 * at[0] - bend[0], 2 * at[1] - bend[1]];
      const c2 = point();
      const to = point();
      for (let s = 1; s <= CURVE_STEPS; s += 1) {
        const t = s / CURVE_STEPS;
        const u = 1 - t;
        const mixAxis = (k: 0 | 1) =>
          u * u * u * from[k] + 3 * u * u * t * c1[k] + 3 * u * t * t * c2[k] + t * t * t * to[k];
        line.push([mixAxis(0), mixAxis(1)]);
      }
      bend = c2;
      at = to;
      continue;
    }
    if (command === "A") {
      const r = point();
      num();
      const large = num() === 1;
      const sweep = num() === 1;
      const to = point();
      line.push(...arcPoints(at, r, large, sweep, to));
      at = to;
    } else if (command === "L") {
      at = point();
      line.push(at);
    } else if (command === "H") {
      at = [num(), at[1]];
      line.push(at);
    } else if (command === "V") {
      at = [at[0], num()];
      line.push(at);
    } else {
      throw new Error(`Unexpected path command ${command}`);
    }
    bend = at;
  }
  return lines;
}

function distanceToSegment([px, py]: Point, [ax, ay]: Point, [bx, by]: Point): number {
  const [dx, dy] = [bx - ax, by - ay];
  const length = dx * dx + dy * dy;
  const t = length === 0 ? 0 : Math.min(1, Math.max(0, ((px - ax) * dx + (py - ay) * dy) / length));
  return Math.hypot(px - ax - t * dx, py - ay - t * dy);
}

function covers(lines: readonly Point[][], line: boolean, pen: number, p: Point): boolean {
  let winding = 0;
  for (const points of lines) {
    for (let i = 0; i < points.length; i += 1) {
      const a = points[i]!;
      const next = points[i + 1];
      if (pen > 0 && next && distanceToSegment(p, a, next) <= pen / 2) {
        return true;
      }
      const b = next ?? points[0]!;
      if (!line && a[1] <= p[1] !== b[1] <= p[1]) {
        const x = a[0] + ((p[1] - a[1]) / (b[1] - a[1])) * (b[0] - a[0]);
        if (x > p[0]) {
          winding += a[1] < b[1] ? 1 : -1;
        }
      }
    }
  }
  return winding !== 0;
}

/** The plate as `size` x `size` shades from 0 (tile) to 1 (figure), hub included, color and ticks left out. */
export function shadePlate(plate: HubPlate, size = 40): number[] {
  const shapes = plate.art.map((s) => ({ ...s, lines: flattenPath(s.d) })).reverse();
  return Array.from({ length: size * size }, (_, i) => {
    const p: Point = [2 + ((i % size) + 0.5) * (TILE / size), 2 + (Math.floor(i / size) + 0.5) * (TILE / size)];
    const fromHub = Math.hypot(p[0] - plate.hub[0], p[1] - plate.hub[1]);
    if (fromHub <= 3.6) {
      return fromHub <= 1.4 ? 1 : 0;
    }
    const top = shapes.find((s) => covers(s.lines, s.line, s.pen, p));
    return top ? TONE[top.ink] : 0;
  });
}
