export const IMAGE_ZOOM_PRESETS = [25, 50, 75, 100, 125, 150, 200, 300, 400] as const;
export const IMAGE_ZOOM_MIN = 25;
export const IMAGE_ZOOM_MAX = 400;
export const MEDIA_STAGE_PADDING_PX = 20;

export type ImageZoom = "fit" | number;

export function extractErrorMessage(err: unknown, fallback: string): string {
  if (err instanceof Error) {
    const trimmed = err.message.trim();
    if (trimmed.length > 0) {
      return trimmed;
    }
  }
  if (typeof err === "string") {
    const trimmed = err.trim();
    if (trimmed.length > 0) {
      return trimmed;
    }
  }
  if (err !== null && typeof err === "object" && "message" in err) {
    const msg = (err as { readonly message?: unknown }).message;
    if (typeof msg === "string" && msg.trim().length > 0) {
      return msg.trim();
    }
  }
  return fallback;
}

const TAURI_SHELL_MISMATCH_PATTERNS = [
  /command\s+\S+\s+not\s+found/i,
  /unknown\s+command/i,
  /not\s+allowed\s+by\s+acl/i,
  /command\s+\S+\s+not\s+allowed/i,
  /permission\s+\S+\s+not\s+found/i,
  /ipc\s+.*not\s+allowed/i,
];

export function classifyTauriDownloadError(err: unknown): {
  readonly message: string;
  readonly isShellMismatch: boolean;
} {
  const raw = extractErrorMessage(err, "Failed downloading file.");
  const isShellMismatch = TAURI_SHELL_MISMATCH_PATTERNS.some((re) => re.test(raw));
  if (isShellMismatch) {
    return {
      isShellMismatch: true,
      message:
        "Your installed helmroom-desktop app is older than the daemon (or on a non-default port) and cannot save directly to Downloads. Update helmroom-desktop, or open Helmroom in your browser to download.",
    };
  }
  return {
    isShellMismatch: false,
    message: raw,
  };
}

export function clampZoomPercent(pct: number): number {
  if (!Number.isFinite(pct)) {
    return 100;
  }
  return Math.max(IMAGE_ZOOM_MIN, Math.min(IMAGE_ZOOM_MAX, Math.round(pct)));
}

export function computeFitZoomPercent(
  naturalW: number,
  naturalH: number,
  viewportW: number,
  viewportH: number,
  padding = MEDIA_STAGE_PADDING_PX * 2,
): number {
  if (naturalW <= 0 || naturalH <= 0 || viewportW <= 0 || viewportH <= 0) {
    return 100;
  }
  const availW = Math.max(1, viewportW - padding);
  const availH = Math.max(1, viewportH - padding);
  const scale = Math.min(1, availW / naturalW, availH / naturalH) * 100;
  return Math.max(1, Math.round(scale));
}

export function stepZoomPercent(currentPct: number, direction: "in" | "out"): number {
  const safe = Number.isFinite(currentPct) ? currentPct : 100;
  if (direction === "in") {
    for (const preset of IMAGE_ZOOM_PRESETS) {
      if (preset > safe + 0.5) {
        return preset;
      }
    }
    return IMAGE_ZOOM_MAX;
  }
  for (let i = IMAGE_ZOOM_PRESETS.length - 1; i >= 0; i -= 1) {
    const preset = IMAGE_ZOOM_PRESETS[i];
    if (preset !== undefined && preset < safe - 0.5) {
      return preset;
    }
  }
  return IMAGE_ZOOM_MIN;
}

export function computeWheelZoomPercent(currentPct: number, deltaY: number): number {
  const safe = clampZoomPercent(currentPct);
  if (!Number.isFinite(deltaY) || deltaY === 0) {
    return safe;
  }
  const factor = Math.exp(-deltaY * 0.0025);
  let next = clampZoomPercent(safe * factor);
  if (next === safe) {
    next = clampZoomPercent(safe + (deltaY < 0 ? 1 : -1));
  }
  return next;
}

export function computeDoubleClickZoom(currentZoom: ImageZoom, fitPct: number): ImageZoom {
  if (currentZoom !== "fit") {
    return "fit";
  }
  return fitPct >= 95 ? 200 : 100;
}

export interface ZoomScrollParams {
  readonly prevImgW: number;
  readonly prevImgH: number;
  readonly nextImgW: number;
  readonly nextImgH: number;
  readonly viewportW: number;
  readonly viewportH: number;
  readonly scrollLeft: number;
  readonly scrollTop: number;
  readonly pointerX: number;
  readonly pointerY: number;
  readonly padding?: number;
}

export function computeZoomScrollPosition(params: ZoomScrollParams): {
  readonly scrollLeft: number;
  readonly scrollTop: number;
} {
  const pad = params.padding ?? MEDIA_STAGE_PADDING_PX;
  const {
    prevImgW,
    prevImgH,
    nextImgW,
    nextImgH,
    viewportW,
    viewportH,
    scrollLeft,
    scrollTop,
    pointerX,
    pointerY,
  } = params;

  const nextLeft = computeAxisScroll(
    prevImgW,
    nextImgW,
    viewportW,
    scrollLeft,
    pointerX,
    pad,
  );
  const nextTop = computeAxisScroll(
    prevImgH,
    nextImgH,
    viewportH,
    scrollTop,
    pointerY,
    pad,
  );
  return { scrollLeft: nextLeft, scrollTop: nextTop };
}

function computeAxisScroll(
  prevSize: number,
  nextSize: number,
  viewport: number,
  scrollPos: number,
  pointerPos: number,
  padding: number,
): number {
  if (viewport <= 0 || nextSize <= 0) {
    return 0;
  }
  const maxNextScroll = Math.max(0, nextSize + padding * 2 - viewport);
  if (maxNextScroll <= 0) {
    return 0;
  }
  const prevOrigin =
    prevSize + padding * 2 < viewport ? (viewport - prevSize) / 2 : padding;
  const contentPos = scrollPos + pointerPos;
  const frac = prevSize > 0 ? (contentPos - prevOrigin) / prevSize : 0.5;
  const nextOrigin =
    nextSize + padding * 2 < viewport ? (viewport - nextSize) / 2 : padding;
  const desired = nextOrigin + frac * nextSize - pointerPos;
  return Math.round(Math.max(0, Math.min(maxNextScroll, desired)));
}
