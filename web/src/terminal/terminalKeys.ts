import type { TerminalSession } from "./terminalApi";
import { clampGrid, type Grid, type SessionExit } from "./terminalProtocol";
import { isTerminalToggleChord, type ShortcutKey } from "./terminalShortcut";

/** What the terminal reads from a key before the emulator sees it. */
export interface TerminalKey extends ShortcutKey {
  readonly key: string;
}

/**
 * What a key pressed in the terminal does: `shell` is typed into the shell like any other key,
 * `toggle` shows or hides the drawer, and `copy` and `paste` use the clipboard.
 */
export type TerminalKeyAction = "shell" | "toggle" | "copy" | "paste";

function isLetter(e: TerminalKey, letter: string): boolean {
  const key = e.key.length === 1 ? e.key.toLowerCase() : "";
  if (key === letter) {
    return true;
  }
  // why: on a keyboard layout without Latin letters the key still sits where C or V is printed
  return !/^[a-z]$/.test(key) && e.code === `Key${letter.toUpperCase()}`;
}

/**
 * Sorts a key pressed in the terminal.
 * why: plain Ctrl+C must always interrupt the running program, selection or not, so copy and paste
 * take Shift on Linux and Windows; a Mac has the Command key for them
 */
export function classifyTerminalKey(e: TerminalKey, mac: boolean): TerminalKeyAction {
  if (isTerminalToggleChord(e)) {
    return "toggle";
  }
  if (mac) {
    if (e.metaKey && !e.ctrlKey && !e.altKey) {
      if (isLetter(e, "c")) {
        return "copy";
      }
      if (isLetter(e, "v")) {
        return "paste";
      }
    }
    return "shell";
  }
  if (e.ctrlKey && e.shiftKey && !e.altKey && !e.metaKey) {
    if (isLetter(e, "c")) {
      return "copy";
    }
    if (isLetter(e, "v")) {
      return "paste";
    }
  }
  if (e.code === "Insert" && !e.altKey && !e.metaKey) {
    if (e.ctrlKey && !e.shiftKey) {
      return "copy";
    }
    if (e.shiftKey && !e.ctrlKey) {
      return "paste";
    }
  }
  return "shell";
}

/** True on Apple platforms, where Command is the clipboard modifier. */
export function isMacPlatform(nav: { readonly platform?: string; readonly userAgent?: string }): boolean {
  return /mac|iphone|ipad/i.test(nav.platform ?? "") || /mac os x/i.test(nav.userAgent ?? "");
}

// eslint-disable-next-line no-control-regex -- the point of this pattern is to find control characters
const PASTE_CONTROL_CHARS = /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f]/g;

export interface PasteReview {
  /** The text as it will be sent: control characters other than tab and line break are removed. */
  readonly text: string;
  /** How many lines of text there are. A line break at the very end does not start another. */
  readonly lines: number;
  /** True when the text holds a line break, which a shell takes as the end of a command. */
  readonly multiline: boolean;
  readonly bytes: number;
  /** How many control characters were removed. */
  readonly removed: number;
  /** True when the paste runs more than a line or carried control characters, so the user is asked first. */
  readonly needsConfirm: boolean;
}

/**
 * Looks at text before it is pasted into a shell.
 * why: a line break in a paste runs a command, and an escape sequence in copied text can end the
 * shell's paste mode early and run what follows it
 */
export function reviewPaste(raw: string): PasteReview {
  const removed = raw.match(PASTE_CONTROL_CHARS)?.length ?? 0;
  const text = removed > 0 ? raw.replace(PASTE_CONTROL_CHARS, "") : raw;
  const parts = text.split(/\r\n|\r|\n/);
  const multiline = parts.length > 1;
  return {
    text,
    lines: text.length === 0 ? 0 : parts.length - (parts[parts.length - 1] === "" ? 1 : 0),
    multiline,
    bytes: new TextEncoder().encode(text).length,
    removed,
    needsConfirm: multiline || removed > 0,
  };
}

function lastSegment(path: string): string {
  const parts = path.split(/[\\/]+/).filter((part) => part.length > 0);
  return parts[parts.length - 1] ?? path;
}

/** The shell's name without its folder or `.exe`, or `shell` when the daemon gave none. */
export function shellName(shell: string | null): string {
  const name = lastSegment(shell ?? "").replace(/\.exe$/i, "");
  return name.length > 0 ? name : "shell";
}

/**
 * A path short enough for the target strip: the home folder becomes `~`, and a long path keeps its
 * last folders behind an ellipsis. The full path stays in the tooltip.
 */
export function shortenPath(path: string, maxChars = 44): string {
  const home = path
    .replace(/^\/(?:home|Users)\/[^/]+(?=\/|$)/, "~")
    .replace(/^[A-Za-z]:\\Users\\[^\\]+(?=\\|$)/, "~");
  if (home.length <= maxChars) {
    return home;
  }
  const sep = home.includes("\\") && !home.includes("/") ? "\\" : "/";
  const parts = home.split(sep).filter((part) => part.length > 0);
  let tail = parts[parts.length - 1] ?? home;
  for (let i = parts.length - 2; i >= 0; i -= 1) {
    const longer = `${parts[i]}${sep}${tail}`;
    if (longer.length + 2 > maxChars) {
      break;
    }
    tail = longer;
  }
  return `…${sep}${tail}`;
}

/** What a tab says after its number: the shell and where it started. */
export function tabLabel(session: Pick<TerminalSession, "shell" | "target" | "initial_cwd">): string {
  const where = session.target.root === "shared" ? "shared" : lastSegment(session.initial_cwd);
  return `${shellName(session.shell)} · ${where}`;
}

/** True for a shell that was stopped on purpose: by the user, or by the daemon after a long time unused. */
export function wasStopped(session: Pick<TerminalSession, "state" | "exit">): boolean {
  return session.state === "closing" || (session.state === "exited" && session.exit?.reason === "killed");
}

/** How a finished shell ended, in a few words. */
export function exitLabel(exit: SessionExit): string {
  if (exit.reason === "shutdown") {
    return "daemon stopped";
  }
  if (exit.reason === "killed") {
    return "stopped";
  }
  if (exit.signal) {
    // why: the daemon names a signal the way the system describes it, such as "Terminated", which reads as it is; a bare name such as SIGTERM needs saying what it is
    return /^SIG[A-Z0-9]+$/.test(exit.signal) ? `signal ${exit.signal}` : exit.signal.toLowerCase();
  }
  return exit.code === null ? "exited" : `exited ${exit.code}`;
}

/** True for a shell that ended the way a shell should: on its own, with code 0. */
export function exitedCleanly(exit: SessionExit): boolean {
  return exit.reason === "process" && exit.signal === null && exit.code === 0;
}

/** The size of one character cell at 12px Martian Mono with a line height of 1.5, used until a cell can be measured. */
export const FALLBACK_CELL = { width: 8.4, height: 18 } as const;

/**
 * The screen size a new shell is asked for, before any emulator exists to measure it.
 * The emulator sends the exact size as soon as it attaches.
 */
export function estimateGrid(
  widthPx: number,
  heightPx: number,
  cell: { readonly width: number; readonly height: number } = FALLBACK_CELL,
): Grid {
  const cols = cell.width > 0 && widthPx > 0 ? widthPx / cell.width : 80;
  const rows = cell.height > 0 && heightPx > 0 ? heightPx / cell.height : 24;
  return clampGrid(cols, rows);
}
