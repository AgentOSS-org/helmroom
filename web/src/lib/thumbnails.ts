/** Width in pixels of the small pictures a room shows; the file pane opens the original. */
export const THUMB_WIDTH = 480;

// why: the daemon makes small copies of these kinds only; a GIF would stop moving and an SVG has no size of its own
const THUMB_KINDS = /\.(?:png|jpe?g|webp)$/i;
const RAW_ROUTE = "/workspace/raw?";
const THUMB_ROUTE = "/workspace/thumb?";

/** Where the small copy of a workspace picture is, or null when `rawUrl` is not a picture the daemon can shrink. */
export function thumbUrlOf(rawUrl: string): string | null {
  const at = rawUrl.indexOf(RAW_ROUTE);
  if (at === -1) {
    return null;
  }
  const query = rawUrl.slice(at + RAW_ROUTE.length);
  if (!THUMB_KINDS.test(new URLSearchParams(query).get("path") ?? "")) {
    return null;
  }
  return `${rawUrl.slice(0, at)}${THUMB_ROUTE}${query}&w=${THUMB_WIDTH}`;
}

const MAX_REMEMBERED = 500;

function rememberIn<V>(map: Map<string, V>, key: string, value: V): void {
  map.delete(key);
  map.set(key, value);
  if (map.size > MAX_REMEMBERED) {
    map.delete(map.keys().next().value!);
  }
}

const failedThumbs = new Map<string, true>();

/** Notes that a small copy could not be had, as from a daemon that makes none, so it is asked for once only. */
export function noteFailedThumb(thumbUrl: string): void {
  rememberIn(failedThumbs, thumbUrl, true);
}

export function isFailedThumb(thumbUrl: string): boolean {
  return failedThumbs.has(thumbUrl);
}

export interface PictureSize {
  readonly width: number;
  readonly height: number;
}

const sizes = new Map<string, PictureSize>();

export function notePictureSize(url: string, size: PictureSize): void {
  if (size.width > 0 && size.height > 0) {
    rememberIn(sizes, url, size);
  }
}

/** How large the picture turned out to be the last time it was shown, so its place can be kept while it loads. */
export function knownPictureSize(url: string): PictureSize | null {
  return sizes.get(url) ?? null;
}
