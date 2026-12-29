/**
 * Recognizes a silent turn marker (`[SILENT]`, multi-block `[SILENT]\n\n[SILENT]`,
 * backtick-wrapped, or fenced variants) so chat views can render a compact read
 * receipt instead of raw protocol text.
 */
export function isSilentReplyBody(body: string): boolean {
  const trimmed = body.trim();
  if (!trimmed) {
    return false;
  }
  let sawToken = false;
  for (const rawLine of trimmed.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("```")) {
      continue;
    }
    const stripped = line.replace(/^`+|`+$/g, "").trim();
    if (!stripped) {
      continue;
    }
    if (stripped.toUpperCase() !== "[SILENT]") {
      return false;
    }
    sawToken = true;
  }
  return sawToken;
}

export const SILENT_RECEIPT_LABEL = "read and decided not to reply";
export const SILENT_RECEIPT_SHORT_LABEL = "Read and decided not to reply";
