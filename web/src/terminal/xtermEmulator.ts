import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import type { EmulatorSink } from "./terminalController";
import { classifyTerminalKey } from "./terminalKeys";
import { clampGrid, encodeBinaryInput, encodeTextInput } from "./terminalProtocol";
import {
  emulatorTheme,
  MIN_CONTRAST,
  TERMINAL_PALETTES,
  washedInverseColor,
  type TerminalThemeMode,
} from "./terminalTheme";

export const TERMINAL_FONT_SIZE = 12;
/** The height of one row: the font size at a line height of 1.5. */
export const TERMINAL_ROW_PX = 18;
/** The emulator's line height when a glyph cannot be measured: Martian Mono at 12px is 14px tall. */
const FALLBACK_LINE_HEIGHT = 1.29;
/** How the document is asked whether the terminal's font has arrived. */
export const TERMINAL_FONT_SPEC = `400 ${TERMINAL_FONT_SIZE}px "Martian Mono"`;
const FONT_FAMILY = '"Martian Mono", ui-monospace, SFMono-Regular, Menlo, monospace';
/** The same fonts under another spelling; setting it makes the emulator measure its cells again. */
const FONT_FAMILY_REMEASURE = '"Martian Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';
/** The emulator opens with whatever font it has when the real one takes longer than this. */
const FONT_WAIT_MS = 2500;

export interface EmulatorOptions {
  /** The element the screen is built in. It carries the terminal-screen attribute. */
  readonly host: HTMLElement;
  readonly theme: TerminalThemeMode;
  readonly mac: boolean;
  /** Keys, pasted text and the emulator's own replies, as bytes for the shell. */
  readonly onInput: (bytes: Uint8Array) => void;
  /** The screen's size in cells, whenever it changes. */
  readonly onGrid: (cols: number, rows: number) => void;
  /** The copy chord was pressed with text selected. */
  readonly onCopy: (text: string) => void;
  /** The paste chord was pressed. The browser's own paste event normally follows. */
  readonly onPasteKey: () => void;
  /** Text arrived from the clipboard. Nothing has been sent to the shell yet. */
  readonly onPasteText: (text: string) => void;
}

export interface Emulator extends EmulatorSink {
  focus(): void;
  /** Recolors the same screen. The shell's output is kept. */
  setTheme(mode: TerminalThemeMode): void;
  /** Sends reviewed text to the shell the way a paste is sent, inside the shell's paste markers when it asked for them. */
  paste(text: string): void;
  readonly cols: number;
  readonly rows: number;
  dispose(): void;
}

function fontIsReady(): boolean {
  try {
    return document.fonts.check(TERMINAL_FONT_SPEC);
  } catch {
    return true;
  }
}

/** Waits for the terminal's font, so the first cell measurement is the right one. Never waits long. */
export function whenTerminalFontReady(): Promise<void> {
  if (typeof document.fonts?.load !== "function" || fontIsReady()) {
    return Promise.resolve();
  }
  return new Promise((resolve) => {
    const timer = window.setTimeout(resolve, FONT_WAIT_MS);
    const done = () => {
      window.clearTimeout(timer);
      resolve();
    };
    document.fonts.load(TERMINAL_FONT_SPEC).then(done, done);
  });
}

/**
 * Builds the emulator in `host`.
 * why: the desktop app's WebKitGTK view paints on the thread that handles keys, so the screen uses
 * the plain DOM renderer with a still cursor, no smooth scrolling and no transparency, and asks for
 * a frame only when its size really changed
 */
export function createEmulator(options: EmulatorOptions): Emulator {
  const { host } = options;
  const term = new Terminal({
    allowProposedApi: false,
    allowTransparency: false,
    cursorBlink: false,
    cursorInactiveStyle: "none",
    cursorStyle: "block",
    drawBoldTextInBrightColors: false,
    fontFamily: FONT_FAMILY,
    fontSize: TERMINAL_FONT_SIZE,
    fontWeight: "400",
    fontWeightBold: "700",
    letterSpacing: 0,
    lineHeight: 1,
    // why: a link printed by a program is text; clicking it must not open anything
    linkHandler: { activate() {} },
    minimumContrastRatio: MIN_CONTRAST,
    scrollback: 2000,
    smoothScrollDuration: 0,
    theme: emulatorTheme(options.theme),
    // why: a program must not move, resize, or read the window through escape codes
    windowOptions: {},
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  // why: a program must not read or write the clipboard through an escape code
  const denyClipboard = term.parser.registerOscHandler(52, () => true);

  let disposed = false;
  let fitFrame: number | null = null;

  term.attachCustomKeyEventHandler((e) => {
    const action = classifyTerminalKey(e, options.mac);
    if (action === "shell") {
      return true;
    }
    if (action === "toggle" || e.type !== "keydown") {
      // the drawer's own shortcut is handled on the way down to this element, before any shell could see it
      return false;
    }
    if (action === "copy") {
      if (!options.mac) {
        // why: a Mac copies through the browser's own copy event; elsewhere Ctrl+Shift+C has no such event and would open the inspector
        e.preventDefault();
        if (term.hasSelection()) {
          options.onCopy(term.getSelection());
        }
      }
      return false;
    }
    options.onPasteKey();
    return false;
  });

  const inputSub = term.onData((data) => options.onInput(encodeTextInput(data)));
  const binarySub = term.onBinary((data) => options.onInput(encodeBinaryInput(data)));
  const gridSub = term.onResize(({ cols, rows }) => options.onGrid(cols, rows));

  // why: every paste, from a key, the menu or a middle click, is reviewed before the shell sees a byte of it
  const onPaste = (e: ClipboardEvent) => {
    e.preventDefault();
    e.stopPropagation();
    options.onPasteText(e.clipboardData?.getData("text/plain") ?? "");
  };
  // why: a key typed into the shell is the shell's alone; page shortcuts listening on the window never hear it
  const keepInside = (e: Event) => e.stopPropagation();
  host.addEventListener("paste", onPaste, true);
  host.addEventListener("keydown", keepInside);
  host.addEventListener("keypress", keepInside);
  host.addEventListener("keyup", keepInside);

  function fitNow(): void {
    fitFrame = null;
    // why: a hidden or empty element measures as nothing, and fitting to nothing would shrink the shell to its smallest size
    if (disposed || host.clientWidth <= 0 || host.clientHeight <= 0 || document.visibilityState === "hidden") {
      return;
    }
    const wanted = fit.proposeDimensions();
    if (!wanted || !Number.isFinite(wanted.cols) || !Number.isFinite(wanted.rows)) {
      return;
    }
    const grid = clampGrid(wanted.cols, wanted.rows);
    if (grid.cols !== term.cols || grid.rows !== term.rows) {
      term.resize(grid.cols, grid.rows);
    }
  }

  function scheduleFit(): void {
    if (fitFrame === null && !disposed) {
      fitFrame = window.requestAnimationFrame(fitNow);
    }
  }

  /**
   * Sets the row height to the design's 18px.
   * why: the emulator's line height multiplies the height of the font's glyph box, not the font size, so the
   * same number gives rows of another height with every font; the glyph box is read from a row drawn at 1
   */
  function calibrateRows(): void {
    term.options.lineHeight = 1;
    const row = host.querySelector<HTMLElement>(".xterm-rows > div");
    const glyph = row ? Number.parseFloat(row.style.height) : Number.NaN;
    term.options.lineHeight = glyph > 0 ? Math.max(1, (TERMINAL_ROW_PX + 0.01) / glyph) : FALLBACK_LINE_HEIGHT;
  }

  // why: reverse-video text in the default colors is the background color on the foreground color; see washedInverseColor
  const inverseFix = document.createElement("style");
  function fixInverse(mode: TerminalThemeMode): void {
    inverseFix.textContent = `.terminal-screen-host .xterm-rows span.xterm-bg-257[style*="color:${washedInverseColor(mode)}"]{color:${TERMINAL_PALETTES[mode].background}!important}`;
  }

  const lateFont = !fontIsReady();
  term.open(host);
  fixInverse(options.theme);
  host.appendChild(inverseFix);
  calibrateRows();
  fitNow();
  options.onGrid(term.cols, term.rows);
  if (lateFont) {
    void document.fonts.load(TERMINAL_FONT_SPEC).then(() => {
      if (!disposed) {
        term.options.fontFamily = FONT_FAMILY_REMEASURE;
        calibrateRows();
        scheduleFit();
      }
    });
  }

  const observer = new ResizeObserver(scheduleFit);
  observer.observe(host);

  return {
    write(bytes, done) {
      term.write(bytes, done);
    },
    reset() {
      term.reset();
    },
    focus() {
      term.focus();
    },
    setTheme(mode) {
      term.options.theme = emulatorTheme(mode);
      fixInverse(mode);
    },
    paste(text) {
      term.paste(text);
    },
    get cols() {
      return term.cols;
    },
    get rows() {
      return term.rows;
    },
    dispose() {
      if (disposed) {
        return;
      }
      disposed = true;
      observer.disconnect();
      if (fitFrame !== null) {
        window.cancelAnimationFrame(fitFrame);
        fitFrame = null;
      }
      host.removeEventListener("paste", onPaste, true);
      host.removeEventListener("keydown", keepInside);
      host.removeEventListener("keypress", keepInside);
      host.removeEventListener("keyup", keepInside);
      inputSub.dispose();
      binarySub.dispose();
      gridSub.dispose();
      denyClipboard.dispose();
      term.dispose();
      inverseFix.remove();
    },
  };
}
