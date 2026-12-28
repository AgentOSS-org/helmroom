export const IMAGE_ZOOM_PRESETS = [25, 50, 75, 100, 125, 150, 200, 300, 400] as const;
export const IMAGE_ZOOM_MIN = 25;
export const IMAGE_ZOOM_MAX = 400;
export const MEDIA_STAGE_PADDING_PX = 20;
export const TAURI_DOWNLOAD_CHUNK_BYTES = 2 * 1024 * 1024;

export type TauriInvokeFn = (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;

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

export function encodeBytesToBase64(bytes: Uint8Array): string {
  // why: chunk uint8-to-binary-string conversion so large chunks never overflow call stack limits before base64 encoding
  const sliceSize = 0x8000;
  const parts: string[] = [];
  for (let i = 0; i < bytes.byteLength; i += sliceSize) {
    const slice = bytes.subarray(i, Math.min(i + sliceSize, bytes.byteLength));
    parts.push(String.fromCharCode(...slice));
  }
  return btoa(parts.join(""));
}

export async function streamResponseToTauriDownloads(
  res: Response,
  filename: string,
  tauriInvoke: TauriInvokeFn,
  chunkBytes = TAURI_DOWNLOAD_CHUNK_BYTES,
): Promise<{ readonly savedPath: string | null; readonly bytes: number }> {
  const safeChunkBytes = Math.max(1, Math.floor(chunkBytes));
  let downloadId: string | null = null;
  let useLegacySingleShot = false;

  try {
    const started = await tauriInvoke("begin_download_to_downloads", { filename });
    if (typeof started !== "string" || started.length === 0) {
      throw new Error("Desktop shell returned an invalid download session id.");
    }
    downloadId = started;
  } catch (err) {
    const classified = classifyTauriDownloadError(err);
    if (classified.isShellMismatch) {
      // why: older helmroom-desktop binaries (<= v1.0.9) only expose save_download_to_downloads
      useLegacySingleShot = true;
    } else {
      await res.body?.cancel().catch(() => undefined);
      throw new Error(classified.message);
    }
  }

  if (useLegacySingleShot) {
    const bytes = new Uint8Array(await res.arrayBuffer());
    try {
      const saved = await tauriInvoke("save_download_to_downloads", {
        filename,
        bytesBase64: encodeBytesToBase64(bytes),
      });
      return {
        savedPath: typeof saved === "string" ? saved : null,
        bytes: bytes.byteLength,
      };
    } catch (err) {
      const classified = classifyTauriDownloadError(err);
      if (!classified.isShellMismatch && /50\s*MiB/i.test(classified.message)) {
        throw new Error(
          `${classified.message} Update helmroom-desktop for unlimited streaming downloads, or download in your browser.`,
        );
      }
      throw new Error(classified.message);
    }
  }

  const activeId = downloadId;
  if (activeId === null) {
    throw new Error("Desktop download session failed to initialize.");
  }

  const sendSlice = async (slice: Uint8Array): Promise<void> => {
    for (let offset = 0; offset < slice.byteLength; offset += safeChunkBytes) {
      const part = slice.subarray(offset, Math.min(offset + safeChunkBytes, slice.byteLength));
      await tauriInvoke("append_download_chunk", {
        downloadId: activeId,
        bytesBase64: encodeBytesToBase64(part),
      });
    }
  };

  let reader: ReadableStreamDefaultReader<Uint8Array> | null = null;
  let totalBytes = 0;
  try {
    if (res.body && typeof res.body.getReader === "function") {
      reader = res.body.getReader();
      let pending: Uint8Array[] = [];
      let pendingLen = 0;

      const flushPending = async (): Promise<void> => {
        if (pendingLen === 0) {
          return;
        }
        let merged: Uint8Array;
        if (pending.length === 1 && pending[0] !== undefined) {
          merged = pending[0];
        } else {
          merged = new Uint8Array(pendingLen);
          let cursor = 0;
          for (const piece of pending) {
            merged.set(piece, cursor);
            cursor += piece.byteLength;
          }
        }
        pending = [];
        pendingLen = 0;
        await sendSlice(merged);
      };

      let reading = true;
      while (reading) {
        const { done, value } = await reader.read();
        if (done) {
          reading = false;
        } else if (value && value.byteLength > 0) {
          totalBytes += value.byteLength;
          if (pendingLen === 0 && value.byteLength >= safeChunkBytes) {
            await sendSlice(value);
          } else {
            pending.push(value);
            pendingLen += value.byteLength;
            if (pendingLen >= safeChunkBytes) {
              await flushPending();
            }
          }
        }
      }
      await flushPending();
    } else {
      const bytes = new Uint8Array(await res.arrayBuffer());
      totalBytes = bytes.byteLength;
      await sendSlice(bytes);
    }

    const saved = await tauriInvoke("finish_download_to_downloads", {
      downloadId: activeId,
    });
    return {
      savedPath: typeof saved === "string" ? saved : null,
      bytes: totalBytes,
    };
  } catch (err) {
    if (reader) {
      await reader.cancel().catch(() => undefined);
    }
    await tauriInvoke("abort_download_to_downloads", {
      downloadId: activeId,
    }).catch(() => undefined);
    throw new Error(classifyTauriDownloadError(err).message);
  }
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
