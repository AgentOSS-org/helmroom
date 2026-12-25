import type { ChatAttachment } from "../api/types";

/** A file the user attached to a message that has not been sent yet. */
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

/** Frees the in-memory image preview of an attachment, if it has one. */
export function revokePendingPreview(item: PendingAttachment): void {
  if (item.previewUrl) {
    URL.revokeObjectURL(item.previewUrl);
  }
}
