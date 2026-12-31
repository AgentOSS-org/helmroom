import { useState } from "react";
import {
  isFailedThumb,
  knownPictureSize,
  noteFailedThumb,
  notePictureSize,
  thumbUrlOf,
} from "../lib/thumbnails";

interface Props {
  /** Where the original is. */
  readonly rawUrl: string;
  readonly alt: string;
  readonly className?: string;
  /** The box the picture is shown in, so nothing moves when it arrives. */
  readonly width?: number;
  readonly height?: number;
  /** For a picture shown at its own size: how tall it may get. Its place is kept once its size is known. */
  readonly maxHeight?: number;
  /** Shows the original from the start. */
  readonly original?: boolean;
  /** Told when the original cannot be shown either. */
  readonly onFail?: (() => void) | undefined;
}

/**
 * A picture from the shared workspace, shown from its small copy. When there is no small copy, the
 * original is asked for instead, once.
 */
export function WorkspacePicture({
  rawUrl,
  alt,
  className,
  width,
  height,
  maxHeight,
  original = false,
  onFail,
}: Props) {
  const thumbUrl = original ? null : thumbUrlOf(rawUrl);
  const [failedHere, setFailedHere] = useState<string | null>(null);
  const showsThumb = thumbUrl !== null && failedHere !== thumbUrl && !isFailedThumb(thumbUrl);
  const src = showsThumb ? thumbUrl : rawUrl;
  const own = maxHeight === undefined ? null : knownPictureSize(src);
  return (
    <img
      className={className}
      src={src}
      alt={alt}
      width={width ?? own?.width}
      height={height ?? own?.height}
      style={
        own && maxHeight !== undefined
          ? {
              width: `${Math.round(Math.min(own.width, (maxHeight * own.width) / own.height))}px`,
              aspectRatio: `${own.width} / ${own.height}`,
            }
          : undefined
      }
      loading="lazy"
      decoding="async"
      referrerPolicy="no-referrer"
      onLoad={
        maxHeight === undefined
          ? undefined
          : (e) =>
              notePictureSize(src, {
                width: e.currentTarget.naturalWidth,
                height: e.currentTarget.naturalHeight,
              })
      }
      onError={() => {
        if (showsThumb) {
          noteFailedThumb(thumbUrl);
          setFailedHere(thumbUrl);
        } else {
          onFail?.();
        }
      }}
    />
  );
}
