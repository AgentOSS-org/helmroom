/** Carried by the element that holds the terminal screen. A key pressed under it belongs to the shell. */
export const TERMINAL_SCREEN_ATTRIBUTE = "data-terminal-screen";

/** What the shortcut reads from a key event. */
export interface ShortcutKey {
  readonly ctrlKey: boolean;
  readonly shiftKey: boolean;
  readonly altKey: boolean;
  readonly metaKey: boolean;
  readonly code: string;
  readonly repeat?: boolean;
  readonly isComposing?: boolean;
  readonly keyCode?: number;
  getModifierState?(key: string): boolean;
}

/**
 * True for Control with the key left of 1, whatever the keyboard layout prints on it.
 * why: Command with that key cycles windows on a Mac, so the shortcut is Control on every platform
 */
export function isTerminalToggleChord(e: ShortcutKey): boolean {
  return (
    e.ctrlKey &&
    !e.shiftKey &&
    !e.altKey &&
    !e.metaKey &&
    e.code === "Backquote" &&
    e.getModifierState?.("AltGraph") !== true
  );
}

/**
 * What to do with a key: `toggle` shows or hides the drawer, `swallow` keeps a held chord away from
 * the shell without toggling again, and `pass` leaves the key alone.
 */
export type ToggleDecision = "toggle" | "swallow" | "pass";

/**
 * Decides what a key does to the drawer. `blocked` says whether something else owns the keyboard
 * right now, such as a dialog or the file inspector; it is asked only for the chord itself, so every
 * other key costs a few comparisons.
 */
export function decideTerminalToggle(e: ShortcutKey, blocked: () => boolean): ToggleDecision {
  // why: while an input method is composing, the key belongs to it; Safari reports those keys as code 229
  if (!isTerminalToggleChord(e) || e.isComposing === true || e.keyCode === 229 || blocked()) {
    return "pass";
  }
  return e.repeat === true ? "swallow" : "toggle";
}

/**
 * True when a key was pressed in the terminal screen. Every page-wide shortcut checks this first, so
 * Ctrl+B reaches tmux and Escape reaches Vim.
 */
export function isTerminalKeyTarget(target: unknown): boolean {
  if (typeof target !== "object" || target === null) {
    return false;
  }
  const closest = (target as { readonly closest?: unknown }).closest;
  if (typeof closest !== "function") {
    return false;
  }
  return (closest as (selector: string) => unknown).call(target, `[${TERMINAL_SCREEN_ATTRIBUTE}]`) != null;
}
