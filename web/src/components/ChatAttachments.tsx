import { useCallback, useEffect, useRef } from "react";
import type { ChatAttachment } from "../api/types";

export const MAX_CHAT_ATTACHMENTS = 16;
export const MAX_ATTACHMENT_BYTES = 25 * 1024 * 1024;

export interface PendingAttachment {
  readonly localId: string;
  readonly name: string;
  readonly mimeType: string;
  readonly sizeBytes: number;
  readonly previewUrl: string | null;
  readonly status: "uploading" | "ready" | "error";
  readonly uploaded: ChatAttachment | null;
  readonly error: string | null;
}

const IMAGE_EXTS = [
  ".png",
  ".jpg",
  ".jpeg",
  ".webp",
  ".gif",
  ".avif",
  ".svg",
  ".ico",
  ".bmp",
];

export function isImageAttachment(mimeType: string, nameOrPath: string): boolean {
  const mime = mimeType.toLowerCase();
  if (mime.startsWith("image/")) {
    return true;
  }
  const lower = nameOrPath.toLowerCase();
  return IMAGE_EXTS.some((ext) => lower.endsWith(ext));
}

export function formatAttachmentBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) {
    return "0 B";
  }
  if (bytes < 1024) {
    return `${Math.round(bytes)} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(bytes >= 10 * 1024 ? 0 : 1)} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function attachmentKindBadge(
  mimeType: string,
  nameOrPath: string,
): { readonly label: string; readonly tone: string } {
  const lower = nameOrPath.toLowerCase();
  const mime = mimeType.toLowerCase();
  if (mime.includes("pdf") || lower.endsWith(".pdf")) {
    return { label: "PDF", tone: "pdf" };
  }
  if (lower.endsWith(".xlsx") || mime.includes("spreadsheetml")) {
    return { label: "XLSX", tone: "sheet" };
  }
  if (lower.endsWith(".ods") || mime.includes("opendocument.spreadsheet")) {
    return { label: "ODS", tone: "sheet" };
  }
  if (lower.endsWith(".xls") || mime === "application/vnd.ms-excel") {
    return { label: "XLS", tone: "sheet" };
  }
  if (mime.includes("tab-separated") || lower.endsWith(".tsv")) {
    return { label: "TSV", tone: "sheet" };
  }
  if (mime.includes("csv") || lower.endsWith(".csv")) {
    return { label: "CSV", tone: "sheet" };
  }
  if (mime.includes("json") || lower.endsWith(".json")) {
    return { label: "JSON", tone: "data" };
  }
  if (lower.endsWith(".log")) {
    return { label: "LOG", tone: "text" };
  }
  if (lower.endsWith(".html") || lower.endsWith(".htm") || mime.startsWith("text/html")) {
    return { label: "HTML", tone: "web" };
  }
  if (lower.endsWith(".md") || lower.endsWith(".markdown")) {
    return { label: "MD", tone: "doc" };
  }
  if (isImageAttachment(mimeType, nameOrPath)) {
    const ext = lower.includes(".") ? lower.slice(lower.lastIndexOf(".") + 1).toUpperCase() : "IMG";
    return { label: ext === "JPEG" ? "JPG" : ext.slice(0, 4), tone: "image" };
  }
  if (
    mime.startsWith("video/") ||
    lower.endsWith(".mp4") ||
    lower.endsWith(".webm") ||
    lower.endsWith(".mov")
  ) {
    return { label: "VID", tone: "media" };
  }
  if (
    mime.startsWith("audio/") ||
    lower.endsWith(".mp3") ||
    lower.endsWith(".wav") ||
    lower.endsWith(".ogg") ||
    lower.endsWith(".m4a") ||
    lower.endsWith(".flac")
  ) {
    return { label: "AUD", tone: "media" };
  }
  if (
    lower.endsWith(".zip") ||
    lower.endsWith(".tar") ||
    lower.endsWith(".gz") ||
    lower.endsWith(".tgz")
  ) {
    return { label: "ZIP", tone: "archive" };
  }
  if (
    lower.endsWith(".rs") ||
    lower.endsWith(".ts") ||
    lower.endsWith(".tsx") ||
    lower.endsWith(".js") ||
    lower.endsWith(".jsx") ||
    lower.endsWith(".py") ||
    lower.endsWith(".go") ||
    lower.endsWith(".css") ||
    lower.endsWith(".sql") ||
    lower.endsWith(".sh") ||
    lower.endsWith(".yaml") ||
    lower.endsWith(".yml") ||
    lower.endsWith(".toml") ||
    lower.endsWith(".xml")
  ) {
    const ext = lower.slice(lower.lastIndexOf(".") + 1).toUpperCase();
    return { label: ext.slice(0, 4), tone: "code" };
  }
  if (lower.endsWith(".txt") || mime.startsWith("text/")) {
    return { label: "TXT", tone: "text" };
  }
  return { label: "FILE", tone: "file" };
}

function extensionForMime(mime: string): string {
  const base = mime.split(";")[0]?.trim().toLowerCase() ?? "";
  switch (base) {
    case "image/png":
      return "png";
    case "image/jpeg":
    case "image/jpg":
      return "jpg";
    case "image/webp":
      return "webp";
    case "image/gif":
      return "gif";
    case "image/svg+xml":
      return "svg";
    case "application/pdf":
      return "pdf";
    case "text/plain":
      return "txt";
    case "text/csv":
      return "csv";
    case "application/json":
      return "json";
    default:
      return "bin";
  }
}

function formatPasteStamp(): string {
  const now = new Date();
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}-${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}`;
}

const CLIPBOARD_IMAGE_MIMES = ["image/png", "image/jpeg", "image/webp", "image/gif"];
const PASTE_EVENT_GRACE_MS = 60;
const GENERIC_PASTE_NAMES = ["", "image.png", "image.jpg", "image.jpeg", "blob"];

function pastedImageFile(blob: Blob, mimeType: string, suffix = ""): File {
  return new File([blob], `pasted-image-${formatPasteStamp()}${suffix}.${extensionForMime(mimeType)}`, {
    type: mimeType,
    lastModified: Date.now(),
  });
}

function base64ToBytes(base64: string): Uint8Array<ArrayBuffer> {
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

function isSameClipboardFile(a: File, b: File): boolean {
  // why: engines mint a new File per accessor and stamp unknown modification times with "now", so the two views can differ by a few ms
  return (
    a.name === b.name &&
    a.size === b.size &&
    a.type === b.type &&
    Math.abs(a.lastModified - b.lastModified) < 1000
  );
}

function collectRawClipboardFiles(data: DataTransfer): File[] {
  const files: File[] = [];
  for (const item of Array.from(data.items ?? [])) {
    if (item.kind !== "file" && !item.type.startsWith("image/")) {
      continue;
    }
    const file = item.getAsFile();
    if (file) {
      files.push(file);
    }
  }
  const unmatched = [...files];
  for (const file of Array.from(data.files ?? [])) {
    const match = unmatched.findIndex((other) => isSameClipboardFile(other, file));
    if (match >= 0) {
      unmatched.splice(match, 1);
    } else {
      files.push(file);
    }
  }
  return files;
}

function embeddedHtmlImage(data: DataTransfer): File | null {
  // why: rich-text copies that also carry plain text must keep pasting as text
  if (data.getData("text/plain").trim().length > 0) {
    return null;
  }
  const html = data.getData("text/html");
  if (!html) {
    return null;
  }
  const doc = new DOMParser().parseFromString(html, "text/html");
  for (const img of Array.from(doc.querySelectorAll("img"))) {
    const match = /^data:(image\/(?:png|jpeg|webp|gif));base64,([A-Za-z0-9+/=\s]+)$/i.exec(
      img.getAttribute("src") ?? "",
    );
    if (!match?.[1] || !match[2]) {
      continue;
    }
    try {
      const mimeType = match[1].toLowerCase();
      return pastedImageFile(new Blob([base64ToBytes(match[2].replace(/\s+/g, ""))]), mimeType);
    } catch {
      continue;
    }
  }
  return null;
}

export function extractClipboardFiles(data: DataTransfer | null): File[] {
  if (!data) {
    return [];
  }
  let imageIndex = 0;
  let otherIndex = 0;
  const files = collectRawClipboardFiles(data).map((file) => {
    const name = file.name.trim();
    if (file.type.startsWith("image/") && GENERIC_PASTE_NAMES.includes(name.toLowerCase())) {
      imageIndex += 1;
      return pastedImageFile(file, file.type, imageIndex > 1 ? `-${imageIndex}` : "");
    }
    if (name.length === 0) {
      otherIndex += 1;
      return new File(
        [file],
        `pasted-file-${formatPasteStamp()}-${otherIndex}.${extensionForMime(file.type)}`,
        { type: file.type || "application/octet-stream", lastModified: file.lastModified || Date.now() },
      );
    }
    return file;
  });
  if (files.length > 0) {
    return files;
  }
  const embedded = embeddedHtmlImage(data);
  return embedded ? [embedded] : [];
}

interface TauriClipboardWindow {
  readonly __TAURI_INTERNALS__?: {
    readonly invoke?: (cmd: string) => Promise<unknown>;
  };
}

interface NativeClipboardImage {
  readonly mime_type: string;
  readonly base64: string;
}

export async function readSystemClipboardImageFallback(): Promise<File | null> {
  const invoke = (window as TauriClipboardWindow).__TAURI_INTERNALS__?.invoke;
  if (invoke) {
    try {
      const image = (await invoke("read_clipboard_image")) as NativeClipboardImage | null;
      return image
        ? pastedImageFile(new Blob([base64ToBytes(image.base64)]), image.mime_type)
        : null;
    } catch {
      // why: helmroomd can serve this UI into an older desktop shell without the native command, so fall through to the web API
    }
  }
  try {
    const items = (await navigator.clipboard?.read?.()) ?? [];
    for (const item of items) {
      const mimeType = CLIPBOARD_IMAGE_MIMES.find((mime) => item.types.includes(mime));
      if (mimeType) {
        return pastedImageFile(await item.getType(mimeType), mimeType);
      }
    }
  } catch {
    return null;
  }
  return null;
}

interface PasteLike {
  readonly clipboardData: DataTransfer | null;
  preventDefault(): void;
}

interface ShortcutLike {
  readonly ctrlKey: boolean;
  readonly metaKey: boolean;
  readonly shiftKey: boolean;
  readonly altKey: boolean;
  readonly repeat: boolean;
  readonly key: string;
}

function isUnfocusedPage(target: EventTarget | null): boolean {
  return target === document.body && !document.querySelector('[aria-modal="true"]');
}

export function useClipboardImagePaste(attach: ((files: readonly File[]) => void) | null) {
  const timerRef = useRef<number | null>(null);

  const cancelFallback = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  useEffect(() => cancelFallback, [cancelFallback]);

  function attachSystemImage(target: (files: readonly File[]) => void) {
    void readSystemClipboardImageFallback().then((file) => {
      if (file) {
        target([file]);
      }
    });
  }

  function onPaste(e: PasteLike) {
    cancelFallback();
    if (!attach) {
      return;
    }
    const files = extractClipboardFiles(e.clipboardData);
    if (files.length > 0) {
      e.preventDefault();
      attach(files);
    } else if (!e.clipboardData?.getData("text/plain")) {
      attachSystemImage(attach);
    }
  }

  function onKeyDown(e: ShortcutLike) {
    if (
      !attach ||
      e.repeat ||
      !(e.ctrlKey || e.metaKey) ||
      e.shiftKey ||
      e.altKey ||
      e.key.toLowerCase() !== "v"
    ) {
      return;
    }
    cancelFallback();
    // why: Linux WebKitGTK often fires no paste event at all when the clipboard holds only an image
    timerRef.current = window.setTimeout(() => {
      timerRef.current = null;
      attachSystemImage(attach);
    }, PASTE_EVENT_GRACE_MS);
  }

  const handlersRef = useRef({ onPaste, onKeyDown });
  handlersRef.current = { onPaste, onKeyDown };

  useEffect(() => {
    // why: clicking non-focusable room content leaves focus on body, which no element-level handler ever sees
    const paste = (e: ClipboardEvent) => {
      if (isUnfocusedPage(e.target)) {
        handlersRef.current.onPaste(e);
      }
    };
    const keydown = (e: KeyboardEvent) => {
      if (isUnfocusedPage(e.target)) {
        handlersRef.current.onKeyDown(e);
      }
    };
    document.addEventListener("paste", paste);
    document.addEventListener("keydown", keydown);
    return () => {
      document.removeEventListener("paste", paste);
      document.removeEventListener("keydown", keydown);
    };
  }, []);

  const stableOnPaste = useCallback((e: PasteLike) => {
    handlersRef.current.onPaste(e);
  }, []);

  const stableOnKeyDown = useCallback((e: ShortcutLike) => {
    handlersRef.current.onKeyDown(e);
  }, []);

  return { onPaste: stableOnPaste, onKeyDown: stableOnKeyDown };
}

export function isRoomPasteTarget(e: {
  readonly target: EventTarget;
  readonly currentTarget: HTMLElement;
}): boolean {
  return (
    !document.querySelector('[aria-modal="true"]') &&
    e.target instanceof Element &&
    e.currentTarget.contains(e.target) &&
    !e.target.closest("input, textarea, select, [contenteditable]")
  );
}

export function hasDraggedFiles(data: DataTransfer | null): boolean {
  if (!data) {
    return false;
  }
  const types = Array.from(data.types);
  return types.includes("Files");
}

export function revokePendingPreview(item: PendingAttachment): void {
  if (item.previewUrl) {
    URL.revokeObjectURL(item.previewUrl);
  }
}

export function PaperclipIcon({ size = 15 }: { readonly size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M13.5 7.4 7.7 13.2a3.2 3.2 0 0 1-4.5-4.5L9.4 2.5a2.1 2.1 0 0 1 3 3L6.2 11.7a1.05 1.05 0 0 1-1.5-1.5l5.5-5.5" />
    </svg>
  );
}

interface MessageAttachmentGridProps {
  readonly attachments?: readonly ChatAttachment[] | undefined;
  readonly resolveWorkspaceRawUrl?: ((relPath: string) => string) | undefined;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
  readonly compact?: boolean;
}

export function MessageAttachmentGrid({
  attachments,
  resolveWorkspaceRawUrl,
  onOpenWorkspaceFile,
  compact = false,
}: MessageAttachmentGridProps) {
  if (!attachments || attachments.length === 0) {
    return null;
  }

  const images = attachments.filter((att) => isImageAttachment(att.mime_type, att.name || att.rel_path));
  const files = attachments.filter((att) => !isImageAttachment(att.mime_type, att.name || att.rel_path));

  return (
    <div
      className={`attach-msg-grid ${compact ? "attach-msg-grid-compact" : ""}`}
      data-chat-attachments-count={attachments.length}
    >
      {images.length > 0 && (
        <div className="attach-img-list">
          {images.map((att) => {
            const rawUrl = resolveWorkspaceRawUrl ? resolveWorkspaceRawUrl(att.rel_path) : undefined;
            const clickable = Boolean(onOpenWorkspaceFile);
            return (
              <button
                key={att.rel_path}
                type="button"
                className="attach-img-card"
                data-attachment-path={att.rel_path}
                disabled={!clickable}
                onClick={() => onOpenWorkspaceFile?.(att.rel_path)}
                title={`Open ${att.name} (${formatAttachmentBytes(att.size_bytes)})`}
              >
                {rawUrl ? (
                  <img
                    className="attach-img-thumb"
                    src={rawUrl}
                    alt={att.name}
                    loading="lazy"
                  />
                ) : (
                  <div className="attach-img-fallback">
                    <span className="attach-badge attach-badge-image">IMG</span>
                  </div>
                )}
                <div className="attach-img-caption">
                  <span className="attach-img-name">{att.name}</span>
                  <span className="attach-img-size mono">
                    {formatAttachmentBytes(att.size_bytes)}
                  </span>
                </div>
              </button>
            );
          })}
        </div>
      )}

      {files.length > 0 && (
        <div className="attach-file-list">
          {files.map((att) => {
            const badge = attachmentKindBadge(att.mime_type, att.name || att.rel_path);
            const clickable = Boolean(onOpenWorkspaceFile);
            return (
              <button
                key={att.rel_path}
                type="button"
                className="attach-file-card"
                data-attachment-path={att.rel_path}
                disabled={!clickable}
                onClick={() => onOpenWorkspaceFile?.(att.rel_path)}
                title={`Open ${att.name} (${att.mime_type}, ${formatAttachmentBytes(att.size_bytes)})`}
              >
                <span className={`attach-badge attach-badge-${badge.tone}`}>{badge.label}</span>
                <span className="attach-file-meta">
                  <span className="attach-file-name">{att.name}</span>
                  <span className="attach-file-sub mono">
                    {formatAttachmentBytes(att.size_bytes)}
                  </span>
                </span>
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}

interface PendingAttachmentBarProps {
  readonly items: readonly PendingAttachment[];
  readonly onRemove: (localId: string) => void;
  readonly disabled?: boolean;
}

export function PendingAttachmentBar({
  items,
  onRemove,
  disabled = false,
}: PendingAttachmentBarProps) {
  if (items.length === 0) {
    return null;
  }

  return (
    <div
      className="attach-pending-bar"
      role="list"
      aria-label="Pending attachments"
      data-pending-attachments-count={items.length}
    >
      {items.map((item) => {
        const badge = attachmentKindBadge(item.mimeType, item.name);
        return (
          <div
            key={item.localId}
            role="listitem"
            className={`attach-pending-chip ${
              item.status === "error"
                ? "attach-pending-chip-error"
                : item.status === "uploading"
                  ? "attach-pending-chip-uploading"
                  : ""
            }`}
            title={item.error ?? `${item.name} (${formatAttachmentBytes(item.sizeBytes)})`}
          >
            {item.previewUrl ? (
              <img className="attach-pending-thumb" src={item.previewUrl} alt={item.name} />
            ) : (
              <span className={`attach-badge attach-badge-${badge.tone}`}>{badge.label}</span>
            )}
            <div className="attach-pending-meta">
              <span className="attach-pending-name">{item.name}</span>
              <span className="attach-pending-sub mono">
                {item.status === "uploading"
                  ? "Uploading..."
                  : item.status === "error"
                    ? (item.error ?? "Upload failed")
                    : formatAttachmentBytes(item.sizeBytes)}
              </span>
            </div>
            {item.status === "uploading" && (
              <span className="attach-chip-spinner" aria-hidden="true" />
            )}
            <button
              type="button"
              className="attach-pending-remove"
              data-action="remove-pending-attachment"
              aria-label={`Remove ${item.name}`}
              title={`Remove ${item.name}`}
              disabled={disabled}
              onClick={() => onRemove(item.localId)}
            >
              ×
            </button>
          </div>
        );
      })}
    </div>
  );
}

interface DropzoneOverlayProps {
  readonly visible: boolean;
  readonly targetName: string;
}

export function DropzoneOverlay({ visible, targetName }: DropzoneOverlayProps) {
  if (!visible) {
    return null;
  }

  return (
    <div className="attach-drop-overlay" role="status" aria-live="polite" data-attach-dropzone>
      <div className="attach-drop-card">
        <span className="attach-drop-icon">
          <PaperclipIcon size={24} />
        </span>
        <div className="attach-drop-title">Drop pictures or files to attach</div>
        <div className="attach-drop-sub">
          Saves to {targetName}&apos;s shared workspace (up to 25 MB each)
        </div>
      </div>
    </div>
  );
}
