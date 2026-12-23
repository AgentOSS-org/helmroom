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

export function extractClipboardFiles(data: DataTransfer | null): File[] {
  if (!data) {
    return [];
  }
  const files: File[] = [];
  const stamp = formatPasteStamp();
  let pasteIndex = 0;

  if (data.items && data.items.length > 0) {
    for (const item of Array.from(data.items)) {
      if (item.kind !== "file") {
        continue;
      }
      const rawFile = item.getAsFile();
      if (!rawFile) {
        continue;
      }
      const trimmedName = rawFile.name.trim();
      const isGenericPastedImage =
        rawFile.type.startsWith("image/") &&
        (trimmedName.length === 0 ||
          trimmedName.toLowerCase() === "image.png" ||
          trimmedName.toLowerCase() === "image.jpg" ||
          trimmedName.toLowerCase() === "image.jpeg" ||
          trimmedName.toLowerCase() === "blob");
      if (isGenericPastedImage) {
        pasteIndex += 1;
        const ext = extensionForMime(rawFile.type);
        const suffix = pasteIndex > 1 ? `-${pasteIndex}` : "";
        files.push(
          new File([rawFile], `pasted-image-${stamp}${suffix}.${ext}`, {
            type: rawFile.type || "image/png",
            lastModified: rawFile.lastModified || Date.now(),
          }),
        );
      } else if (trimmedName.length === 0) {
        pasteIndex += 1;
        const ext = extensionForMime(rawFile.type);
        files.push(
          new File([rawFile], `pasted-file-${stamp}-${pasteIndex}.${ext}`, {
            type: rawFile.type || "application/octet-stream",
            lastModified: rawFile.lastModified || Date.now(),
          }),
        );
      } else {
        files.push(rawFile);
      }
    }
  } else if (data.files && data.files.length > 0) {
    for (const f of Array.from(data.files)) {
      files.push(f);
    }
  }
  return files;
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
