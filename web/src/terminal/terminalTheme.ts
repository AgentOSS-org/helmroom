export type TerminalThemeMode = "dark" | "light";

/** The sixteen ANSI colors, in the order programs number them. */
export const ANSI_COLOR_KEYS = [
  "black",
  "red",
  "green",
  "yellow",
  "blue",
  "magenta",
  "cyan",
  "white",
  "brightBlack",
  "brightRed",
  "brightGreen",
  "brightYellow",
  "brightBlue",
  "brightMagenta",
  "brightCyan",
  "brightWhite",
] as const;

export type AnsiColorKey = (typeof ANSI_COLOR_KEYS)[number];

export interface TerminalPalette {
  readonly background: string;
  readonly foreground: string;
  readonly ansi: Readonly<Record<AnsiColorKey, string>>;
  /** The Host marker: its text, and the tint behind it. */
  readonly host: string;
  readonly hostBackground: string;
  readonly selectionInactive: string;
  readonly scrollbar: string;
}

/** Every text color a program can ask for must reach this contrast on the terminal background. */
export const MIN_CONTRAST = 4.5;

/**
 * The terminal's colors for both themes.
 * why: ANSI black is lifted on the dark background and white darkened on the light one, so every one of
 * the sixteen colors stays readable as text on the default background; the brand orange alone reaches
 * only 3.4:1 on paper, so the Host marker uses a darker relative of it there
 */
export const TERMINAL_PALETTES: Readonly<Record<TerminalThemeMode, TerminalPalette>> = {
  dark: {
    background: "#111214",
    foreground: "#eef0f4",
    ansi: {
      black: "#949bab",
      red: "#ff8585",
      green: "#64d9a6",
      yellow: "#e8bf6b",
      blue: "#87baff",
      magenta: "#d7a4f7",
      cyan: "#75d6e2",
      white: "#d3d8e2",
      brightBlack: "#a5adbd",
      brightRed: "#ffad9e",
      brightGreen: "#9aefc3",
      brightYellow: "#ffda91",
      brightBlue: "#acccff",
      brightMagenta: "#e7bffd",
      brightCyan: "#9be9ef",
      brightWhite: "#ffffff",
    },
    host: "#ff9063",
    hostBackground: "#321f19",
    selectionInactive: "#8b92a2",
    scrollbar: "#787f8f",
  },
  light: {
    background: "#f8f7f5",
    foreground: "#14171d",
    ansi: {
      black: "#14171d",
      red: "#ac2e38",
      green: "#146b45",
      yellow: "#825808",
      blue: "#275ca6",
      magenta: "#824092",
      cyan: "#086b76",
      white: "#525865",
      brightBlack: "#626877",
      brightRed: "#bd3c25",
      brightGreen: "#187746",
      brightYellow: "#95600d",
      brightBlue: "#375cbe",
      brightMagenta: "#9d4186",
      brightCyan: "#07747e",
      brightWhite: "#363b44",
    },
    host: "#ac3b13",
    hostBackground: "#ffeadf",
    selectionInactive: "#626877",
    scrollbar: "#6c7280",
  },
};

function channel(hex: string, at: number): number {
  const c = Number.parseInt(hex.slice(at, at + 2), 16) / 255;
  return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
}

/** WCAG relative luminance of a `#rrggbb` color. */
export function relativeLuminance(hex: string): number {
  return 0.2126 * channel(hex, 1) + 0.7152 * channel(hex, 3) + 0.0722 * channel(hex, 5);
}

/** WCAG contrast ratio of two `#rrggbb` colors, from 1 to 21. */
export function contrastRatio(a: string, b: string): number {
  const la = relativeLuminance(a);
  const lb = relativeLuminance(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

type Rgb = readonly [number, number, number];

/** Relative luminance from 0 to 255 channels, with the constants the emulator uses. */
function luminance255([r, g, b]: Rgb): number {
  const linear = (v: number) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
}

/**
 * The gray the emulator gives reverse-video text in the default colors.
 * why: with a minimum contrast set, the emulator's DOM renderer checks such a cell's text against the
 * wrong color, the default foreground against itself, and settles for the first shade that reaches the
 * minimum; the screen finds that shade by this value and draws the background color in its place. The
 * steps below are the emulator's own, so the value is the one it writes.
 */
export function washedInverseColor(mode: TerminalThemeMode): string {
  const hex = TERMINAL_PALETTES[mode].foreground;
  const base: Rgb = [
    Number.parseInt(hex.slice(1, 3), 16),
    Number.parseInt(hex.slice(3, 5), 16),
    Number.parseInt(hex.slice(5, 7), 16),
  ];
  const baseL = luminance255(base);
  const ratio = (c: Rgb) => {
    const l = luminance255(c);
    return (Math.max(l, baseL) + 0.05) / (Math.min(l, baseL) + 0.05);
  };
  const walk = (step: (v: number) => number, end: number): Rgb => {
    let c = base;
    while (ratio(c) < MIN_CONTRAST && c.some((v) => v !== end)) {
      c = [step(c[0]), step(c[1]), step(c[2])];
    }
    return c;
  };
  const lighter = walk((v) => Math.min(255, v + Math.ceil((255 - v) * 0.1)), 255);
  let picked = lighter;
  if (ratio(lighter) < MIN_CONTRAST) {
    const darker = walk((v) => v - Math.ceil(v * 0.1), 0);
    picked = ratio(lighter) > ratio(darker) ? lighter : darker;
  }
  return `#${picked.map((v) => v.toString(16).padStart(2, "0")).join("")}`;
}

function withAlpha(hex: string, alpha: number): string {
  const byte = Math.round(alpha * 255)
    .toString(16)
    .padStart(2, "0");
  return `${hex}${byte}`;
}

/** The emulator's theme. The cursor and the selection are the default colors swapped. */
export function emulatorTheme(mode: TerminalThemeMode): Readonly<Record<string, string>> {
  const p = TERMINAL_PALETTES[mode];
  return {
    background: p.background,
    foreground: p.foreground,
    cursor: p.foreground,
    cursorAccent: p.background,
    selectionBackground: p.foreground,
    selectionForeground: p.background,
    selectionInactiveBackground: p.selectionInactive,
    scrollbarSliderBackground: withAlpha(p.scrollbar, 0.3),
    scrollbarSliderHoverBackground: withAlpha(p.scrollbar, 0.5),
    scrollbarSliderActiveBackground: withAlpha(p.scrollbar, 0.68),
    ...p.ansi,
  };
}
