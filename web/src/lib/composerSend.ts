export const MESSAGE_MAX_BYTES = 1_048_576;

/** Returns a readable error when a message is over the daemon's 1 MiB limit, otherwise null. */
export function messageTooLargeError(body: string): string | null {
  // why: UTF-8 uses at most 3 bytes per UTF-16 unit, so ordinary messages skip encoding
  if (body.length * 3 <= MESSAGE_MAX_BYTES) {
    return null;
  }
  const bytes = new TextEncoder().encode(body).length;
  if (bytes <= MESSAGE_MAX_BYTES) {
    return null;
  }
  const mib = Math.max(1.01, Math.ceil((bytes / MESSAGE_MAX_BYTES) * 100) / 100);
  return `Message is ${mib.toFixed(2)} MiB, over the 1 MiB limit. Shorten it or split it into smaller messages.`;
}

/** True while an IME is composing, when Enter confirms the candidate instead of sending. */
export function isImeComposing(e: {
  readonly keyCode: number;
  readonly nativeEvent: { readonly isComposing: boolean };
}): boolean {
  // why: Safari ends composition before the confirming keydown, which it still reports as key code 229
  return e.nativeEvent.isComposing || e.keyCode === 229;
}

/** Returns what stays in the composer after `sent` is delivered, keeping text typed during the send. */
export function draftAfterSend(current: string, sent: string): string {
  return current.startsWith(sent) ? current.slice(sent.length).trimStart() : current;
}

/** Returns what the composer holds after `sent` could not be sent: that text again, with whatever was typed meanwhile below it. */
export function draftAfterFailedSend(current: string, sent: string): string {
  return current.trim() === "" ? sent : `${sent}\n${current}`;
}
