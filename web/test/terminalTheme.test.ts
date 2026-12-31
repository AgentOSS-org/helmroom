import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  ANSI_COLOR_KEYS,
  MIN_CONTRAST,
  TERMINAL_PALETTES,
  contrastRatio,
  emulatorTheme,
  relativeLuminance,
  washedInverseColor,
  type AnsiColorKey,
  type TerminalThemeMode,
} from "../src/terminal/terminalTheme";

const MODES: readonly TerminalThemeMode[] = ["dark", "light"];

/**
 * The approved palette: each ANSI color in both themes, with the contrast the design measured for it
 * on that theme's terminal background.
 */
const DESIGN: readonly (readonly [AnsiColorKey, string, string, string, string])[] = [
  ["black", "#949bab", "6.73", "#14171d", "16.76"],
  ["red", "#ff8585", "7.98", "#ac2e38", "6.13"],
  ["green", "#64d9a6", "10.73", "#146b45", "6.09"],
  ["yellow", "#e8bf6b", "10.80", "#825808", "5.86"],
  ["blue", "#87baff", "9.37", "#275ca6", "6.19"],
  ["magenta", "#d7a4f7", "9.41", "#824092", "6.33"],
  ["cyan", "#75d6e2", "11.13", "#086b76", "5.81"],
  ["white", "#d3d8e2", "13.11", "#525865", "6.67"],
  ["brightBlack", "#a5adbd", "8.31", "#626877", "5.21"],
  ["brightRed", "#ffad9e", "10.46", "#bd3c25", "5.11"],
  ["brightGreen", "#9aefc3", "13.84", "#187746", "5.21"],
  ["brightYellow", "#ffda91", "14.00", "#95600d", "4.96"],
  ["brightBlue", "#acccff", "11.46", "#375cbe", "5.71"],
  ["brightMagenta", "#e7bffd", "11.84", "#9d4186", "5.55"],
  ["brightCyan", "#9be9ef", "13.65", "#07747e", "5.15"],
  ["brightWhite", "#ffffff", "18.74", "#363b44", "10.51"],
];

const HEX = /^#[0-9a-f]{6}$/;

/** A contrast ratio as the design writes it. */
function shown(ratio: number): string {
  return ratio.toFixed(2);
}

describe("contrast between two colors", () => {
  it("runs from 1 for a color on itself to 21 for black on white", () => {
    assert.equal(relativeLuminance("#000000"), 0);
    assert.equal(relativeLuminance("#ffffff"), 1);
    assert.equal(contrastRatio("#000000", "#ffffff"), 21);
    assert.equal(contrastRatio("#3b82f6", "#3b82f6"), 1);
  });

  it("is the same whichever color is named first", () => {
    assert.equal(contrastRatio("#ffffff", "#000000"), 21);
    assert.equal(contrastRatio("#111214", "#949bab"), contrastRatio("#949bab", "#111214"));
  });

  it("matches the published values on either side of the AA line", () => {
    // the two grays every contrast checker is tested with: one just passes on white, the next just fails
    assert.equal(shown(contrastRatio("#767676", "#ffffff")), "4.54");
    assert.equal(shown(contrastRatio("#777777", "#ffffff")), "4.48");
  });

  it("weighs green most and blue least, as the eye does", () => {
    assert.equal(relativeLuminance("#ff0000").toFixed(4), "0.2126");
    assert.equal(relativeLuminance("#00ff00").toFixed(4), "0.7152");
    assert.equal(relativeLuminance("#0000ff").toFixed(4), "0.0722");
  });

  it("uses the straight part of the sRGB curve for the darkest shades", () => {
    // 0x0a / 255 is below the 0.04045 knee, so it is divided and not raised to a power
    assert.equal(relativeLuminance("#0a0a0a").toFixed(6), (10 / 255 / 12.92).toFixed(6));
  });

  it("reads capital hex digits the same", () => {
    assert.equal(contrastRatio("#FFFFFF", "#000000"), 21);
  });
});

describe("the terminal palettes", () => {
  it("asks for the AA contrast of body text", () => {
    assert.equal(MIN_CONTRAST, 4.5);
  });

  it("name the sixteen ANSI colors in the order programs number them", () => {
    assert.deepEqual(
      [...ANSI_COLOR_KEYS],
      DESIGN.map(([key]) => key),
    );
    assert.equal(new Set(ANSI_COLOR_KEYS).size, 16);
  });

  it("hold exactly those sixteen colors in each theme, as six-digit hex", () => {
    for (const mode of MODES) {
      const palette = TERMINAL_PALETTES[mode];
      assert.deepEqual(Object.keys(palette.ansi).sort(), [...ANSI_COLOR_KEYS].sort(), mode);
      for (const key of ANSI_COLOR_KEYS) {
        assert.match(palette.ansi[key], HEX, `${mode} ${key}`);
      }
      for (const color of [
        palette.background,
        palette.foreground,
        palette.host,
        palette.hostBackground,
        palette.selectionInactive,
        palette.scrollbar,
      ]) {
        assert.match(color, HEX, mode);
      }
    }
  });

  it("are the approved colors, on the console's own graphite and paper", () => {
    assert.equal(TERMINAL_PALETTES.dark.background, "#111214");
    assert.equal(TERMINAL_PALETTES.dark.foreground, "#eef0f4");
    assert.equal(TERMINAL_PALETTES.light.background, "#f8f7f5");
    assert.equal(TERMINAL_PALETTES.light.foreground, "#14171d");
    for (const [key, dark, , light] of DESIGN) {
      assert.equal(TERMINAL_PALETTES.dark.ansi[key], dark, `dark ${key}`);
      assert.equal(TERMINAL_PALETTES.light.ansi[key], light, `light ${key}`);
    }
  });

  it("pass AA for all 32 ANSI colors on the default background", () => {
    const failures: string[] = [];
    let checked = 0;
    let passed = 0;
    for (const mode of MODES) {
      const palette = TERMINAL_PALETTES[mode];
      for (const key of ANSI_COLOR_KEYS) {
        const ratio = contrastRatio(palette.ansi[key], palette.background);
        checked += 1;
        if (ratio >= MIN_CONTRAST) {
          passed += 1;
        } else {
          failures.push(`${mode} ${key} ${palette.ansi[key]} is ${shown(ratio)}:1`);
        }
      }
    }
    assert.deepEqual(failures, []);
    assert.equal(checked, 32);
    assert.equal(passed, 32);
  });

  it("reach, color by color, the contrast the design measured", () => {
    for (const [key, , darkRatio, , lightRatio] of DESIGN) {
      const dark = TERMINAL_PALETTES.dark;
      const light = TERMINAL_PALETTES.light;
      assert.equal(shown(contrastRatio(dark.ansi[key], dark.background)), darkRatio, `dark ${key}`);
      assert.equal(shown(contrastRatio(light.ansi[key], light.background)), lightRatio, `light ${key}`);
    }
  });

  it("have their weakest color at 6.73:1 in the dark theme and 4.96:1 in the light one", () => {
    const weakest = (mode: TerminalThemeMode) => {
      const palette = TERMINAL_PALETTES[mode];
      return ANSI_COLOR_KEYS.map((key) => ({ key, ratio: contrastRatio(palette.ansi[key], palette.background) })).sort(
        (a, b) => a.ratio - b.ratio,
      )[0]!;
    };
    assert.equal(weakest("dark").key, "black");
    assert.equal(shown(weakest("dark").ratio), "6.73");
    assert.equal(weakest("light").key, "brightYellow");
    assert.equal(shown(weakest("light").ratio), "4.96");
  });

  it("lift ANSI black off the dark background and darken ANSI white on the light one", () => {
    // with the stock black and white these two would be unreadable as text on the default background
    assert.ok(contrastRatio("#000000", TERMINAL_PALETTES.dark.background) < MIN_CONTRAST);
    assert.ok(contrastRatio("#ffffff", TERMINAL_PALETTES.light.background) < MIN_CONTRAST);
    assert.ok(contrastRatio(TERMINAL_PALETTES.dark.ansi.black, TERMINAL_PALETTES.dark.background) >= MIN_CONTRAST);
    assert.ok(contrastRatio(TERMINAL_PALETTES.light.ansi.white, TERMINAL_PALETTES.light.background) >= MIN_CONTRAST);
  });

  it("keep the default text far above AA", () => {
    const { dark, light } = TERMINAL_PALETTES;
    assert.equal(shown(contrastRatio(dark.foreground, dark.background)), "16.43");
    assert.equal(shown(contrastRatio(light.foreground, light.background)), "16.76");
  });

  it("keep the Host marker readable on the terminal and on its own tint", () => {
    const { dark, light } = TERMINAL_PALETTES;
    assert.equal(dark.host, "#ff9063");
    assert.equal(dark.hostBackground, "#321f19");
    assert.equal(light.host, "#ac3b13");
    assert.equal(light.hostBackground, "#ffeadf");
    assert.equal(shown(contrastRatio(dark.host, dark.background)), "8.41");
    assert.equal(shown(contrastRatio(light.host, light.background)), "5.79");
    assert.equal(shown(contrastRatio(dark.host, dark.hostBackground)), "7.00");
    assert.equal(shown(contrastRatio(light.host, light.hostBackground)), "5.34");
  });

  it("do not use the brand orange for text on paper, where it would fail", () => {
    assert.ok(contrastRatio("#e85422", TERMINAL_PALETTES.light.background) < MIN_CONTRAST);
    assert.notEqual(TERMINAL_PALETTES.light.host, "#e85422");
  });
});

describe("the emulator's theme", () => {
  it("names every ANSI color the way the emulator does, for both themes", () => {
    for (const mode of MODES) {
      const theme = emulatorTheme(mode);
      for (const key of ANSI_COLOR_KEYS) {
        assert.equal(theme[key], TERMINAL_PALETTES[mode].ansi[key], `${mode} ${key}`);
      }
    }
  });

  it("carries the default colors of its theme", () => {
    for (const mode of MODES) {
      const theme = emulatorTheme(mode);
      assert.equal(theme["background"], TERMINAL_PALETTES[mode].background);
      assert.equal(theme["foreground"], TERMINAL_PALETTES[mode].foreground);
    }
  });

  it("draws the cursor and the selection as the default colors swapped, so both pass AA", () => {
    for (const mode of MODES) {
      const theme = emulatorTheme(mode);
      const palette = TERMINAL_PALETTES[mode];
      assert.equal(theme["cursor"], palette.foreground);
      assert.equal(theme["cursorAccent"], palette.background);
      assert.equal(theme["selectionBackground"], palette.foreground);
      assert.equal(theme["selectionForeground"], palette.background);
      assert.ok(contrastRatio(theme["cursorAccent"]!, theme["cursor"]!) >= MIN_CONTRAST, mode);
      assert.ok(contrastRatio(theme["selectionForeground"]!, theme["selectionBackground"]!) >= MIN_CONTRAST, mode);
    }
  });

  it("keeps selected text readable while the terminal does not have the keyboard", () => {
    for (const mode of MODES) {
      const theme = emulatorTheme(mode);
      assert.equal(theme["selectionInactiveBackground"], TERMINAL_PALETTES[mode].selectionInactive);
      const ratio = contrastRatio(theme["selectionForeground"]!, theme["selectionInactiveBackground"]!);
      assert.ok(ratio >= MIN_CONTRAST, `${mode} ${shown(ratio)}:1`);
    }
  });

  it("gives the scrollbar its theme's color at three strengths", () => {
    for (const mode of MODES) {
      const theme = emulatorTheme(mode);
      const base = TERMINAL_PALETTES[mode].scrollbar;
      assert.equal(theme["scrollbarSliderBackground"], `${base}4d`);
      assert.equal(theme["scrollbarSliderHoverBackground"], `${base}80`);
      assert.equal(theme["scrollbarSliderActiveBackground"], `${base}ad`);
    }
  });

  it("holds nothing but colors", () => {
    for (const mode of MODES) {
      const theme = emulatorTheme(mode);
      assert.ok(Object.keys(theme).length >= 16 + 2);
      for (const [name, value] of Object.entries(theme)) {
        assert.match(value, /^#(?:[0-9a-f]{6}|[0-9a-f]{8})$/, `${mode} ${name}`);
      }
    }
  });

  it("differs between the themes in every default and ANSI color but none of its names", () => {
    const dark = emulatorTheme("dark");
    const light = emulatorTheme("light");
    assert.deepEqual(Object.keys(dark), Object.keys(light));
    for (const name of ["background", "foreground", "cursor", "selectionBackground", ...ANSI_COLOR_KEYS]) {
      assert.notEqual(dark[name], light[name], name);
    }
  });
});

describe("the gray the emulator gives reverse-video text in the default colors", () => {
  it("is the shade the emulator writes in each theme", () => {
    assert.equal(washedInverseColor("dark"), "#636567");
    assert.equal(washedInverseColor("light"), "#84868a");
  });

  it("only just reaches the minimum on the default text color, which is what it is drawn on", () => {
    for (const mode of MODES) {
      const ratio = contrastRatio(washedInverseColor(mode), TERMINAL_PALETTES[mode].foreground);
      assert.ok(ratio >= MIN_CONTRAST && ratio < MIN_CONTRAST + 1, `${mode} ${shown(ratio)}:1`);
    }
  });

  it("is far weaker than the background color the screen draws in its place", () => {
    for (const mode of MODES) {
      const { background, foreground } = TERMINAL_PALETTES[mode];
      const washed = contrastRatio(washedInverseColor(mode), foreground);
      const drawn = contrastRatio(background, foreground);
      assert.ok(drawn > washed * 2, `${mode} ${shown(drawn)}:1 against ${shown(washed)}:1`);
    }
  });

  it("is no color of its palette, so the screen cannot take other text for it", () => {
    for (const mode of MODES) {
      const palette = TERMINAL_PALETTES[mode];
      const gray = washedInverseColor(mode);
      assert.match(gray, HEX);
      const used = [palette.background, palette.foreground, palette.host, ...Object.values(palette.ansi)];
      assert.equal(used.includes(gray), false, mode);
    }
  });
});
