/** Longest draft the hidden sizing copy lays out in full. */
export const COMPOSER_MIRROR_MAX_CHARS = 16_384;

/** More line breaks than the tallest message box has lines. */
const TALLEST_BOX_FILLER = "\n".repeat(24);

/**
 * The text of the hidden copy that gives the message box its height. The browser sizes the box to this
 * copy in its normal layout pass, so no script has to measure the box after each keystroke.
 */
export function composerMirrorText(draft: string): string {
  if (draft.length > COMPOSER_MIRROR_MAX_CHARS) {
    // why: a draft this long fills the tallest box whatever its width, so laying all of it out a second time buys nothing
    return draft.slice(0, COMPOSER_MIRROR_MAX_CHARS) + TALLEST_BOX_FILLER;
  }
  // why: a block that ends in a line break draws no last empty line, but the text box does, and the caret sits on it
  return `${draft} `;
}
