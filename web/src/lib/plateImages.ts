import type { PlateInk } from "./hubPlateArt";
import type { HubPlate, PlateColor } from "./hubPlates";
import { nextFrame } from "./nextFrame";

/** How many pictures are kept. A large fleet draws about a hundred; the rest covers icons being changed. */
export const PLATE_IMAGES_MAX = 256;

/** The largest icon kept as a picture. Bigger ones appear one at a time, and a drawing is as good there. */
export const PLATE_IMAGE_MAX_SIZE = 40;

export interface PlateLook {
  readonly plate: HubPlate;
  readonly color: PlateColor;
  readonly size: number;
  readonly ticks: boolean;
}

/** The corner marks of a Captain's icon. */
export const PLATE_TICKS =
  "M6 10.8V9.8A3.8 3.8 0 0 1 9.8 6H10.8M34 29.2V30.2A3.8 3.8 0 0 1 30.2 34H29.2";

/** The tile, 36 units across with corners of 9, and the line just inside its edge. */
const TILE = "M11 2H29A9 9 0 0 1 38 11V29A9 9 0 0 1 29 38H11A9 9 0 0 1 2 29V11A9 9 0 0 1 11 2Z";
const TILE_EDGE =
  "M11 2.5H29A8.5 8.5 0 0 1 37.5 11V29A8.5 8.5 0 0 1 29 37.5H11A8.5 8.5 0 0 1 2.5 29V11A8.5 8.5 0 0 1 11 2.5Z";

export function plateInk(ink: PlateInk, color: PlateColor): string {
  switch (ink) {
    case "f":
      return color.figure;
    case "g":
      return color.tile;
    case "s":
      return color.support;
    case "h":
      return color.hub;
  }
}

function circlePath([x, y]: readonly [number, number], r: number): string {
  return `M${x - r} ${y}A${r} ${r} 0 1 1 ${x + r} ${y}A${r} ${r} 0 1 1 ${x - r} ${y}Z`;
}

/** What a picture is painted with: one path at a time, filled, stroked, or both. */
export interface PlatePainter {
  fill(path: string, paint: string): void;
  stroke(path: string, paint: string, width: number): void;
}

/** Paints an icon, back to front, exactly as its drawing on the page does. */
export function paintPlate(painter: PlatePainter, { plate, color, ticks }: PlateLook): void {
  painter.fill(TILE, color.tile);
  if (color.edge) {
    painter.stroke(TILE_EDGE, color.edge, 1);
  }
  if (ticks) {
    painter.stroke(PLATE_TICKS, color.tick, 1.8);
  }
  for (const shape of plate.art) {
    const paint = plateInk(shape.ink, color);
    if (!shape.line) {
      painter.fill(shape.d, paint);
    }
    if (shape.pen > 0) {
      painter.stroke(shape.d, paint, shape.pen);
    }
  }
  painter.fill(circlePath(plate.hub, 3.6), color.hub);
  painter.fill(circlePath(plate.hub, 1.4), color.hubDot);
}

/** Paints an icon at the screen's own resolution and returns it as a data address, or null without a canvas. */
function renderPlate(look: PlateLook, scale: number): string | null {
  const canvas = document.createElement("canvas");
  const px = Math.max(1, Math.round(look.size * scale));
  canvas.width = px;
  canvas.height = px;
  // why: the pixels are read straight back, which is slow from a canvas that lives on the graphics card
  const ctx = canvas.getContext?.("2d", { willReadFrequently: true });
  if (!ctx) {
    return null;
  }
  ctx.scale(px / 36, px / 36);
  ctx.translate(-2, -2);
  ctx.lineCap = "round";
  ctx.lineJoin = "round";
  paintPlate(
    {
      fill: (path, paint) => {
        ctx.fillStyle = paint;
        ctx.fill(new Path2D(path));
      },
      stroke: (path, paint, width) => {
        ctx.strokeStyle = paint;
        ctx.lineWidth = width;
        ctx.stroke(new Path2D(path));
      },
    },
    look,
  );
  return canvas.toDataURL("image/png");
}

export interface PlateImagesOptions {
  readonly render: (look: PlateLook, scale: number) => string | null;
  /** Resolves once the picture can be put on the page without an empty frame, and rejects if it cannot be read. */
  readonly load: (url: string) => Promise<unknown>;
  /** Runs `work` once the page has painted. */
  readonly later: (work: () => void) => void;
  /** Resolves when the page may be drawn again to show new pictures; at once when it is left out. */
  readonly turn?: () => Promise<void>;
  readonly max?: number;
}

export interface PlateImages {
  /** The picture's address, or null while the icon still has to be drawn on the page. */
  get(look: PlateLook): string | null;
  /** Asks for a picture that `get` does not have. */
  want(look: PlateLook): void;
  subscribe(listener: () => void): () => void;
  /** Starts over at another screen resolution. */
  setScale(scale: number): void;
  size(): number;
}

function lookKey({ plate, color, size, ticks }: PlateLook): string {
  return `${plate.id}@${color.id}:${size}${ticks ? ":ticks" : ""}`;
}

/**
 * Keeps one small picture for each icon, color and size on screen.
 * why: WebKitGTK paints an icon's paths again for every repaint of the rows around it, and an SVG inside an
 * `<img>` costs it even more; a picture is copied, at about a sixth of the time
 */
export function createPlateImages(opts: PlateImagesOptions, startScale = 1): PlateImages {
  const max = opts.max ?? PLATE_IMAGES_MAX;
  const ready = new Map<string, { readonly url: string; readonly held: unknown }>();
  const wanted = new Map<string, PlateLook>();
  const loading = new Set<string>();
  const listeners = new Set<() => void>();
  let scale = startScale;
  let round = 0;
  let supported = true;
  let scheduled = false;

  const tell = () => {
    for (const listener of listeners) {
      listener();
    }
  };

  async function make(): Promise<void> {
    scheduled = false;
    const madeIn = round;
    const batch = [...wanted];
    wanted.clear();
    const loads = batch.map(async ([key, look]) => {
      loading.add(key);
      try {
        const url = supported ? opts.render(look, scale) : null;
        if (url === null) {
          supported = false;
          return;
        }
        const held = await opts.load(url);
        if (madeIn === round) {
          ready.set(key, { url, held });
        }
      } catch {
        // why: an icon whose picture fails stays a drawing, which looks the same
      } finally {
        if (madeIn === round) {
          loading.delete(key);
        }
      }
    });
    await Promise.all(loads);
    await opts.turn?.();
    if (madeIn !== round || !supported) {
      return;
    }
    for (const oldest of ready.keys()) {
      if (ready.size <= max) {
        break;
      }
      ready.delete(oldest);
    }
    tell();
  }

  return {
    get: (look) => {
      const key = lookKey(look);
      const found = ready.get(key);
      if (!found) {
        return null;
      }
      // the last one asked for is the last one dropped
      ready.delete(key);
      ready.set(key, found);
      return found.url;
    },
    want: (look) => {
      const key = lookKey(look);
      if (!supported || ready.has(key) || wanted.has(key) || loading.has(key)) {
        return;
      }
      wanted.set(key, look);
      if (!scheduled) {
        scheduled = true;
        opts.later(() => void make());
      }
    },
    subscribe: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    setScale: (next) => {
      if (next === scale) {
        return;
      }
      scale = next;
      round += 1;
      ready.clear();
      loading.clear();
      tell();
    },
    size: () => ready.size,
  };
}

/** Reads the picture into an element that is kept, so the browser has it at hand for every later use. */
async function decodePicture(url: string): Promise<HTMLImageElement> {
  const img = new Image();
  img.src = url;
  await img.decode();
  return img;
}

/** Tells `images` when the window moves to a screen of another resolution, or the page is zoomed. */
function followScreen(images: PlateImages): void {
  const query = window.matchMedia?.(`(resolution: ${window.devicePixelRatio}dppx)`);
  query?.addEventListener?.(
    "change",
    () => {
      images.setScale(window.devicePixelRatio || 1);
      followScreen(images);
    },
    { once: true },
  );
}

function createPagePlateImages(): PlateImages {
  const inPage = typeof window !== "undefined" && typeof document !== "undefined";
  const images = createPlateImages(
    {
      render: renderPlate,
      load: decodePicture,
      later: (work) => setTimeout(work, 0),
      turn: nextFrame,
    },
    inPage ? window.devicePixelRatio || 1 : 1,
  );
  if (inPage) {
    followScreen(images);
  }
  return images;
}

export const plateImages = createPagePlateImages();
