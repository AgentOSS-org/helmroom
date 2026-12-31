import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, it } from "node:test";
import { SANDBOX_BOAT_SIZES } from "../src/utils/sandboxOnboarding";

// ---------- reading the stylesheets ----------

const read = (name: string): string =>
  readFileSync(new URL(`../src/styles/${name}`, import.meta.url), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");

const TOKENS = read("tokens.css");
const CONSOLE = read("console.css");
const CAPTAIN_EDIT = read("captain-edit.css");
const SANDBOX_FILES = [
  "sandboxes.css",
  "sandbox-connect.css",
  "sandbox-controls.css",
  "sandbox-settings.css",
] as const;
const SANDBOX: Readonly<Record<string, string>> = Object.fromEntries(
  SANDBOX_FILES.map((name) => [name, read(name)]),
);
const SANDBOXES = SANDBOX["sandboxes.css"]!;
const SANDBOX_CONNECT = SANDBOX["sandbox-connect.css"]!;
const SANDBOX_SETTINGS = SANDBOX["sandbox-settings.css"]!;

interface Rule {
  readonly selector: string;
  readonly declarations: ReadonlyMap<string, string>;
}

const oneLine = (text: string): string => text.replace(/\s+/g, " ").trim();

function declarations(body: string): Map<string, string> {
  const found = new Map<string, string>();
  for (const part of body.split(";")) {
    const colon = part.indexOf(":");
    if (colon > 0) {
      found.set(part.slice(0, colon).trim(), oneLine(part.slice(colon + 1)));
    }
  }
  return found;
}

const parsed = new Map<string, readonly Rule[]>();

/** Every rule of a stylesheet. A rule inside `@media` is listed under its own selector, as the innermost block. */
function rules(css: string): readonly Rule[] {
  const known = parsed.get(css);
  if (known) {
    return known;
  }
  const found: Rule[] = [];
  const re = /([^{}]+)\{([^{}]*)\}/g;
  for (let m = re.exec(css); m !== null; m = re.exec(css)) {
    found.push({ selector: oneLine(m[1]!), declarations: declarations(m[2]!) });
  }
  parsed.set(css, found);
  return found;
}

/** The declarations of the first rule whose selector list is exactly `selector`. */
function rule(css: string, selector: string): ReadonlyMap<string, string> {
  const wanted = oneLine(selector);
  const found = rules(css).find((r) => r.selector === wanted);
  assert.ok(found, `no rule for ${selector}`);
  return found.declarations;
}

function declared(css: string, selector: string, property: string): string {
  const value = rule(css, selector).get(property);
  assert.ok(value !== undefined, `${selector} does not set ${property}`);
  return value;
}

/** What stands between the braces of an at-rule such as `@media (max-width: 900px)`. */
function inside(css: string, atRule: string): string {
  const start = css.indexOf(`${atRule} {`);
  assert.ok(start >= 0, `no ${atRule} block`);
  const open = css.indexOf("{", start);
  let depth = 0;
  for (let i = open; i < css.length; i += 1) {
    if (css[i] === "{") {
      depth += 1;
    } else if (css[i] === "}") {
      depth -= 1;
      if (depth === 0) {
        return css.slice(open + 1, i);
      }
    }
  }
  throw new Error(`${atRule} is never closed`);
}

// ---------- colours ----------

/** Red, green and blue from 0 to 255, and alpha from 0 to 1. */
type Colour = readonly [number, number, number, number];
type Tokens = ReadonlyMap<string, string>;

/** The parts of a function's arguments, split at the commas that are not inside a nested function. */
function splitArguments(text: string): string[] {
  const parts: string[] = [];
  let depth = 0;
  let from = 0;
  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i];
    if (ch === "(") {
      depth += 1;
    } else if (ch === ")") {
      depth -= 1;
    } else if (ch === "," && depth === 0) {
      parts.push(text.slice(from, i).trim());
      from = i + 1;
    }
  }
  parts.push(text.slice(from).trim());
  return parts;
}

/** The colour a CSS value stands for: a hex colour, `rgb()`/`rgba()`, `transparent`, a token, or a `color-mix()` of those. */
function colourOf(value: string, tokens: Tokens): Colour {
  const text = value.trim();
  if (text === "transparent") {
    return [0, 0, 0, 0];
  }
  const hex = /^#([0-9a-f]{6})$/i.exec(text);
  if (hex) {
    const n = Number.parseInt(hex[1]!, 16);
    return [(n >> 16) & 255, (n >> 8) & 255, n & 255, 1];
  }
  const rgb = /^rgba?\((.+)\)$/i.exec(text);
  if (rgb) {
    const [r, g, b, a] = splitArguments(rgb[1]!).map(Number);
    return [r!, g!, b!, a ?? 1];
  }
  const token = /^var\((--[\w-]+)\)$/.exec(text);
  if (token) {
    const held = tokens.get(token[1]!);
    assert.ok(held !== undefined, `the theme has no ${token[1]}`);
    return colourOf(held, tokens);
  }
  const mix = /^color-mix\(in srgb,(.+)\)$/i.exec(text);
  if (mix) {
    const parts = splitArguments(mix[1]!).map((part) => {
      const share = /^(.*?)\s+([\d.]+)%$/.exec(part);
      return share
        ? { colour: colourOf(share[1]!, tokens), share: Number(share[2]) / 100 }
        : { colour: colourOf(part, tokens), share: null };
    });
    assert.equal(parts.length, 2, `color-mix takes two colours: ${text}`);
    const [first, second] = parts as [(typeof parts)[number], (typeof parts)[number]];
    const firstShare = first.share ?? (second.share === null ? 0.5 : 1 - second.share);
    const secondShare = second.share ?? 1 - firstShare;
    assert.ok(Math.abs(firstShare + secondShare - 1) < 1e-9, `the shares of ${text} do not add up to the whole`);
    // why: colours are mixed with their alpha multiplied in, which is how a mix with `transparent` only thins a colour
    const firstWeight = first.colour[3] * firstShare;
    const secondWeight = second.colour[3] * secondShare;
    const alpha = firstWeight + secondWeight;
    const channel = (i: 0 | 1 | 2): number =>
      alpha === 0 ? 0 : (first.colour[i] * firstWeight + second.colour[i] * secondWeight) / alpha;
    return [channel(0), channel(1), channel(2), alpha];
  }
  throw new Error(`cannot read the colour ${value}`);
}

/** What is seen when `top` is painted over a solid `under`. */
function over(top: Colour, under: Colour): Colour {
  assert.equal(under[3], 1, "the colour underneath must be solid");
  const channel = (i: 0 | 1 | 2): number => top[i] * top[3] + under[i] * (1 - top[3]);
  return [channel(0), channel(1), channel(2), 1];
}

function luminance(colour: Colour): number {
  assert.equal(colour[3], 1, "only a solid colour has a luminance");
  const linear = (v: number): number => {
    const s = v / 255;
    return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * linear(colour[0]) + 0.7152 * linear(colour[1]) + 0.0722 * linear(colour[2]);
}

/** The WCAG contrast ratio of two solid colours. */
function contrast(a: Colour, b: Colour): number {
  const [light, dark] = [luminance(a), luminance(b)].sort((x, y) => y - x) as [number, number];
  return (light + 0.05) / (dark + 0.05);
}

// ---------- the two themes ----------

const DARK: Tokens = rule(TOKENS, ":root");
// why: the light theme only names what it changes, so everything else is read from the dark one
const LIGHT: Tokens = new Map([...DARK, ...rule(TOKENS, ':root[data-theme="light"]')]);
const THEMES: readonly (readonly [string, Tokens])[] = [
  ["dark", DARK],
  ["light", LIGHT],
];

/** Small text and the letters of a control. */
const TEXT = 4.5;
/** An edge or a ring that is needed to make a control out. */
const EDGE = 3;

/** The surfaces a dialog, a Settings card and a card set inside either one put behind their words. */
const SURFACES = ["--surface-elevated", "--surface", "--bg"] as const;

/** A pill that names a choice which cannot be made here. It keeps the keyboard, so it only says that it is off. */
const HELD_PILL =
  '.sbx-pill[aria-disabled="true"], .sbx-pill[aria-disabled="true"]:hover, .sbx-pill[aria-disabled="true"]:focus-visible';

/** A primary button that cannot be pressed: switched off, or only saying so to keep the keyboard while it is busy. */
const PRIMARY_OFF = '.btn-pill-accent:disabled, .btn-pill.btn-pill-accent[aria-disabled="true"]';

/**
 * Asserts that `ink` reads on `layers`, which are painted one over the other from the last to the first; the
 * last one is solid.
 */
function assertReads(
  theme: string,
  tokens: Tokens,
  ink: string,
  layers: readonly string[],
  least: number,
): void {
  const solid = layers.map((layer) => colourOf(layer, tokens)).reduceRight((under, top) => over(top, under));
  const inkColour = colourOf(ink, tokens);
  const ratio = contrast(inkColour[3] === 1 ? inkColour : over(inkColour, solid), solid);
  assert.ok(
    ratio >= least,
    `${theme}: ${ink} on ${layers.join(" over ")} is ${ratio.toFixed(2)}:1, under ${least}:1`,
  );
}

describe("what can be read in the dark and the light theme", () => {
  for (const [theme, tokens] of THEMES) {
    it(`${theme}: the label of the filled primary button, at rest and under the pointer`, () => {
      assertReads(theme, tokens, "var(--cta-ink)", ["var(--cta-bg)"], TEXT);
      assertReads(theme, tokens, "var(--cta-ink)", ["var(--cta-bg-hover)"], TEXT);
    });

    it(`${theme}: the label of a primary button that is switched off, which is told apart by its fill`, () => {
      const off = rule(CONSOLE, PRIMARY_OFF);
      const fill = off.get("background");
      const label = off.get("color");
      assert.ok(fill && label, "a primary button that is switched off has a fill and a label colour of its own");
      // why: fading the whole button would fade its label too, and that label is often the only word on what is going on
      assert.equal(off.get("opacity"), "1");
      assertReads(theme, tokens, label, [fill], TEXT);
      const resting = colourOf("var(--cta-bg)", tokens);
      const faded = colourOf(fill, tokens);
      assert.ok(
        contrast(faded, resting) >= 1.5,
        `${theme}: a switched-off primary button must not look like one that can be pressed`,
      );
    });

    it(`${theme}: the label of the other filled buttons while they are switched off`, () => {
      // why: Create Captain says "Creating..." while it is switched off, and that is the only word on what is going on
      for (const [css, selector] of [
        [CONSOLE, ".capy-create-btn:disabled"],
        [CAPTAIN_EDIT, ".avatar-custom-apply:disabled"],
      ] as const) {
        const off = rule(css, selector);
        const fill = off.get("background");
        const label = off.get("color");
        assert.ok(fill && label, `${selector} has a fill and a label colour of its own`);
        assert.equal(off.get("opacity"), undefined, `${selector} is not faded as a whole`);
        assertReads(theme, tokens, label, [fill], TEXT);
        assert.ok(
          contrast(colourOf(fill, tokens), colourOf("var(--cta-bg)", tokens)) >= 1.5,
          `${theme}: ${selector} must not look like a button that can be pressed`,
        );
      }
    });

    it(`${theme}: helper text on every surface it is set on`, () => {
      for (const surface of [...SURFACES, "--surface-hover", "--surface-active"]) {
        assertReads(theme, tokens, "var(--ink-quiet)", [`var(${surface})`], TEXT);
      }
    });

    it(`${theme}: words in the accent colour, plain and on the accent tint`, () => {
      for (const surface of SURFACES) {
        assertReads(theme, tokens, "var(--accent-text)", [`var(${surface})`], TEXT);
        assertReads(theme, tokens, "var(--accent-text)", ["var(--accent-subtle)", `var(${surface})`], TEXT);
      }
    });

    it(`${theme}: words in a status colour, plain and on the tint of that status`, () => {
      const warnBadge = declared(SANDBOXES, ".sbx-badge-warn", "background");
      const warnBanner = declared(CONSOLE, ".m-banner-warn", "background");
      for (const surface of SURFACES) {
        const under = `var(${surface})`;
        assertReads(theme, tokens, "var(--ok-text)", [under], TEXT);
        assertReads(theme, tokens, "var(--ok-text)", ["var(--ok-subtle)", under], TEXT);
        assertReads(theme, tokens, "var(--warn-text)", [under], TEXT);
        assertReads(theme, tokens, "var(--warn-text)", [warnBadge, under], TEXT);
        assertReads(theme, tokens, "var(--warn-text)", [warnBanner, under], TEXT);
        assertReads(theme, tokens, "var(--danger)", [under], TEXT);
        assertReads(theme, tokens, "var(--danger)", ["var(--danger-subtle)", under], TEXT);
      }
    });

    it(`${theme}: the words on a provider card this machine is ready for`, (t) => {
      const ready = Object.values(SANDBOX)
        .flatMap((css) => rules(css))
        .find((found) => found.selector === ".sbx-provider-card-ready")
        ?.declarations.get("background");
      if (ready === undefined) {
        t.skip("a ready card has no fill of its own");
        return;
      }
      assertReads(theme, tokens, "var(--ink-quiet)", [ready], TEXT);
      assertReads(theme, tokens, "var(--ok-text)", ["var(--ok-subtle)", ready], TEXT);
    });

    it(`${theme}: the words of CLI login sync: its pill, its notes and a chip that cannot be pressed`, () => {
      const pill = rule(SANDBOXES, ".sbx-chip-accent");
      const chip = rule(SANDBOXES, HELD_PILL);
      for (const surface of SURFACES) {
        const under = `var(${surface})`;
        assertReads(theme, tokens, pill.get("color") ?? "", [pill.get("background") ?? "", under], TEXT);
        // The name that leads a note under the chips, and the line that says the sync is on.
        assertReads(theme, tokens, declared(SANDBOX_CONNECT, ".sbx-login-note-name", "color"), [under], TEXT);
        assertReads(theme, tokens, declared(SANDBOX_SETTINGS, ".sbx-login-on", "color"), [under], TEXT);
      }
      // why: a chip that cannot be pressed still names a provider, so it is dimmed and never faded past reading
      assertReads(theme, tokens, chip.get("color") ?? "", [declared(SANDBOXES, ".sbx-pill", "background")], TEXT);
    });

    it(`${theme}: the resting edge of a field, against the field and against what is around it`, () => {
      for (const surface of SURFACES) {
        assertReads(theme, tokens, "var(--field-line)", [`var(${surface})`], EDGE);
      }
    });

    it(`${theme}: the focus ring against every surface`, () => {
      const ring = declared(CONSOLE, "button:focus-visible, input:focus-visible, select:focus-visible, textarea:focus-visible, a:focus-visible, summary:focus-visible", "outline");
      const colour = /var\(--[\w-]+\)/.exec(ring);
      assert.ok(colour, "the shared focus ring takes its colour from a token");
      for (const surface of SURFACES) {
        assertReads(theme, tokens, colour[0], [`var(${surface})`], EDGE);
      }
    });
  }
});

describe("where those colours are used", () => {
  it("fills the primary button and writes its label from the pair made for it", () => {
    const resting = rule(CONSOLE, ".btn-pill-accent");
    assert.equal(resting.get("background"), "var(--cta-bg)");
    assert.equal(resting.get("border-color"), "var(--cta-bg)");
    assert.equal(resting.get("color"), "var(--cta-ink)");
    const pressed = rule(CONSOLE, ".btn-pill-accent:hover:not(:disabled), .btn-pill-accent:active:not(:disabled)");
    assert.equal(pressed.get("background"), "var(--cta-bg-hover)");
    assert.equal(pressed.get("border-color"), "var(--cta-bg-hover)");
  });

  it("writes no white label on the brand orange in the console or the sandbox styles", () => {
    for (const [name, css] of [["console.css", CONSOLE], ...Object.entries(SANDBOX)] as const) {
      assert.ok(!css.includes("var(--accent-ink)"), `${name} still pairs a label with the plain accent fill`);
    }
  });

  it("sets the helper text of a dialog in the quiet ink", () => {
    for (const selector of [".m-hint", ".modal-subtitle", ".toggle-sub", ".sp-row-sub", ".sp-sec-hint"]) {
      assert.equal(declared(CONSOLE, selector, "color"), "var(--ink-quiet)", selector);
    }
    assert.equal(
      declared(CONSOLE, ".m-input::placeholder, .m-textarea::placeholder", "color"),
      "var(--ink-quiet)",
    );
    for (const selector of [
      ".sbx-quiet-btn",
      ".sbx-form-lead",
      ".sbx-start-sub",
      ".sbx-size-spec",
      ".sbx-provider-need",
      ".sbx-cap",
      ".sbx-utility-sub",
      ".sbx-kind-note",
      ".sbx-secret-status",
      ".sbx-form .m-opt, .sbx-vm-panel .m-opt",
    ]) {
      assert.equal(declared(SANDBOXES, selector, "color"), "var(--ink-quiet)", selector);
    }
  });

  it("writes the close button and the words of a dialog in the quiet ink", () => {
    assert.equal(
      declared(CONSOLE, ".modal-head .icon-btn, .capy-modal-top .icon-btn, .broadcast-head .icon-btn", "color"),
      "var(--ink-quiet)",
    );
    for (const selector of [
      ".capy-modal-heading",
      ".capy-avatar-caption",
      ".capy-row-label",
      ".capy-name-input::placeholder",
    ]) {
      assert.equal(declared(CONSOLE, selector, "color"), "var(--ink-quiet)", selector);
    }
  });

  it("shows that a close button is switched off while its dialog has to stay open", () => {
    const off = rule(CONSOLE, ".icon-btn:disabled");
    assert.equal(off.get("cursor"), "not-allowed");
    assert.ok(Number(off.get("opacity")) <= 0.5, "a switched-off icon button is faded");
    // why: a button that lights up under the pointer looks as if it could be pressed
    assert.equal(declared(CONSOLE, ".icon-btn:hover:not(:disabled)", "color"), "var(--ink)");
    assert.equal(
      rules(CONSOLE).find((found) => found.selector === ".icon-btn:hover"),
      undefined,
      "the plain hover rule would light a switched-off button too",
    );
  });

  it("leaves the fainter ink to dots and edges, and writes no sandbox text in it", () => {
    for (const [name, css] of Object.entries(SANDBOX)) {
      for (const found of rules(css)) {
        assert.notEqual(
          found.declarations.get("color"),
          "var(--ink-muted)",
          `${name}: ${found.selector} is written in an ink that is under 4.5:1 on a dialog`,
        );
      }
    }
  });

  it("writes what CLI login sync says in the inks that are measured above", () => {
    const pill = rule(SANDBOXES, ".sbx-chip-accent");
    assert.equal(pill.get("color"), "var(--accent-text)");
    assert.equal(pill.get("background"), "var(--accent-subtle)");
    // What the one-press button does, and why a chip cannot be pressed, are helper text.
    assert.equal(declared(SANDBOX_SETTINGS, ".sbx-login-offer-hint", "color"), "var(--ink-quiet)");
    // The button that turns the sync on says "Enabling…" while it waits, on a fill the quiet ink is measured on.
    const waiting = rule(
      SANDBOX_SETTINGS,
      '.sbx-login-offer .btn-pill[aria-disabled="true"], .sbx-login-offer .btn-pill[aria-disabled="true"]:hover',
    );
    assert.equal(waiting.get("color"), "var(--ink-quiet)");
    assert.equal(waiting.get("background"), "var(--surface)");
    assert.equal(waiting.get("opacity"), undefined);
    assert.equal(declared(SANDBOX_CONNECT, ".sbx-login-notes", "color"), "var(--ink-quiet)");
    const held = rule(SANDBOXES, HELD_PILL);
    assert.equal(held.get("color"), "var(--ink-quiet)");
    assert.equal(held.get("cursor"), "not-allowed");
    // why: fading the whole chip would fade the name of the provider with it
    assert.equal(held.get("opacity"), undefined);
    assert.equal(
      rules(SANDBOXES).find((found) => found.selector.includes(".sbx-pill:disabled")),
      undefined,
      "a chip that is switched off would drop the keyboard",
    );
  });

  it("draws the edge of a field in the colour made for it", () => {
    assert.match(declared(CONSOLE, ".m-input, .m-select, .m-textarea", "border"), /var\(--field-line\)/);
  });

  it("writes accent and status words in their text colours", () => {
    for (const selector of [".sbx-link-btn", ".sbx-tag-accent", ".sbx-badge-busy", ".sbx-req"]) {
      assert.equal(declared(SANDBOXES, selector, "color"), "var(--accent-text)", selector);
    }
    for (const selector of [".sbx-badge-ok", ".sbx-secret-pill-stored", ".sbx-ready-badge", ".sbx-assigned"]) {
      assert.equal(declared(SANDBOXES, selector, "color"), "var(--ok-text)", selector);
    }
    for (const selector of [".sbx-badge-warn", ".sbx-secret-status-warn", ".sbx-meta-pill-warn"]) {
      assert.equal(declared(SANDBOXES, selector, "color"), "var(--warn-text)", selector);
    }
    assert.equal(declared(CONSOLE, ".m-banner-ok", "color"), "var(--ok-text)");
    assert.equal(declared(CONSOLE, ".m-banner-warn", "color"), "var(--warn-text)");
  });
});

describe("where the keyboard is", () => {
  const SHARED_RING =
    "button:focus-visible, input:focus-visible, select:focus-visible, textarea:focus-visible, a:focus-visible, summary:focus-visible";

  it("rings every button, field, link and summary alike", () => {
    const ring = rule(CONSOLE, SHARED_RING);
    assert.equal(ring.get("outline"), "1.5px solid var(--accent)");
    assert.equal(ring.get("outline-offset"), "1px");
  });

  it("takes the ring off nothing in the sandbox styles but a container that holds the keyboard for a moment", () => {
    // why: a container reached only from code is not a control, and a ring around all of it would point at nothing
    const container = /^(\.sbx-dialog|[.\w-]+\[tabindex="-1"\]):focus$/;
    for (const [name, css] of Object.entries(SANDBOX)) {
      for (const found of rules(css)) {
        const outline = found.declarations.get("outline") ?? found.declarations.get("outline-width");
        if (outline === "none" || outline === "0") {
          assert.match(found.selector, container, `${name}: ${found.selector} hides its focus ring`);
        }
      }
    }
  });

  it("draws no ring around a dialog that holds the keyboard itself", () => {
    assert.equal(declared(CONSOLE, ".modal-card:focus, .capy-captain-modal:focus", "outline"), "none");
  });

  it("rings a group of pills that a refused save sent the keyboard to", () => {
    assert.equal(declared(SANDBOXES, ".sbx-pills:focus-visible", "outline"), "1.5px solid var(--accent)");
    assert.equal(rule(SANDBOXES, ".sbx-pills").get("outline"), undefined);
  });
});

describe("what moves on its own", () => {
  it("runs one endless animation in the sandbox styles, the dot of a busy sandbox, and stops it on request", () => {
    const endless: string[] = [];
    for (const [name, css] of Object.entries(SANDBOX)) {
      for (const found of rules(css)) {
        for (const property of ["animation", "animation-iteration-count"]) {
          if (found.declarations.get(property)?.includes("infinite")) {
            endless.push(`${name}: ${found.selector} { ${property}: ${found.declarations.get(property)} }`);
          }
        }
      }
    }
    assert.deepEqual(endless, ["sandboxes.css: .sbx-dot-busy { animation: sbx-pulse 1.4s ease-in-out infinite }"]);
    assert.equal(
      rule(inside(SANDBOXES, "@media (prefers-reduced-motion: reduce)"), ".sbx-dot-busy").get("animation"),
      "none",
    );
  });
});

describe("text that is enlarged", () => {
  /** The size of the root, which every `rem` is a share of. */
  const ROOT_PX = Number.parseFloat(declared(CONSOLE, "html, body, #root", "font-size"));

  /** A font size in px with the text as designed; `parentPx` is what an `em` is a share of. */
  function px(size: string, parentPx: number): number {
    const m = /^([\d.]+)(rem|em|px)$/.exec(size);
    assert.ok(m, `cannot read the size ${size}`);
    const n = Number(m[1]);
    return m[2] === "rem" ? n * ROOT_PX : m[2] === "em" ? n * parentPx : n;
  }

  it("sets the small type of the provider cards, the size cards and the quiet button from the root size", () => {
    assert.equal(ROOT_PX, 13);
    assert.equal(declared(SANDBOXES, ".sbx-size-grid", "font-size"), "1rem");
    assert.equal(declared(SANDBOXES, ".sbx-gallery-grid", "font-size"), "1rem");
    for (const selector of [".sbx-size-name", ".sbx-size-spec"]) {
      assert.match(declared(SANDBOXES, selector, "font-size"), /^[\d.]+em$/, selector);
    }
    for (const selector of [".sbx-ready-badge, .sbx-provider-need", ".sbx-cap", ".sbx-quiet-btn"]) {
      assert.match(declared(SANDBOXES, selector, "font-size"), /^[\d.]+rem$/, selector);
    }
  });

  it("never sets that type under 11px", () => {
    const sizes: readonly (readonly [string, number])[] = [
      [".sbx-size-name", ROOT_PX],
      [".sbx-size-spec", ROOT_PX],
      [".sbx-ready-badge, .sbx-provider-need", ROOT_PX],
      [".sbx-cap", ROOT_PX],
      [".sbx-utility-sub", ROOT_PX],
      [".sbx-quiet-btn", ROOT_PX],
      [".sbx-pill-mono", ROOT_PX],
      [".sbx-form-section-title", ROOT_PX],
    ];
    for (const [selector, parentPx] of sizes) {
      const size = px(declared(SANDBOXES, selector, "font-size"), parentPx);
      assert.ok(size >= 11, `${selector} is set at ${size.toFixed(2)}px`);
    }
  });

  it("lets a pill, the quiet button and what a provider needs grow with their words", () => {
    for (const selector of [".sbx-pill", ".sbx-quiet-btn", ".sbx-ready-badge, .sbx-provider-need"]) {
      const found = rule(SANDBOXES, selector);
      assert.equal(found.get("height"), undefined, `${selector} has a fixed height`);
      assert.ok(found.get("min-height"), `${selector} has no least height`);
    }
    assert.equal(rule(SANDBOXES, ".sbx-ready-badge, .sbx-provider-need").get("white-space"), undefined);
    assert.equal(rule(SANDBOXES, ".sbx-size-spec").get("white-space"), undefined);
  });

  /**
   * The numbers the columns of the size cards are written with: the least width of a card and the width from
   * which the row counts as wide, both in the grid's own type; how far under half of the row a column may be
   * in a row that is not wide; and the gap between two cards.
   */
  function sizeGrid(): { leastEm: number; wideEm: number; widePx: number; underHalfPx: number; gap: number } {
    const template = declared(SANDBOXES, ".sbx-size-grid", "grid-template-columns");
    const shape =
      /^repeat\( ?auto-fit, minmax\(clamp\(([\d.]+)em, calc\(\(([\d.]+)em \+ ([\d.]+)px - 100%\) \* \d+\), calc\(50% - ([\d.]+)px\)\), 1fr\) ?\)$/.exec(
        template,
      );
    assert.ok(shape, `the columns of the size cards are written another way: ${template}`);
    const [leastEm, wideEm, widePx, underHalfPx] = shape.slice(1).map(Number) as [number, number, number, number];
    const gap = Number.parseFloat(declared(SANDBOXES, ".sbx-size-grid", "gap"));
    assert.ok(underHalfPx >= gap / 2, "two columns and the gap between them fit the row");
    assert.ok(underHalfPx <= gap, "and a third column never does");
    assert.equal(wideEm, leastEm * SANDBOX_BOAT_SIZES.length, "the row is wide once every card has its least width");
    assert.equal(widePx, gap * (SANDBOX_BOAT_SIZES.length - 1), "and the gaps between them");
    return { leastEm, wideEm, widePx, underHalfPx, gap };
  }

  /** How the size cards are laid out in a row `widthPx` wide, with the grid's type at `fontPx`. */
  function sizeColumns(widthPx: number, fontPx: number): { readonly count: number; readonly cardPx: number } {
    const { leastEm, wideEm, widePx, underHalfPx, gap } = sizeGrid();
    const wide = widthPx >= wideEm * fontPx + widePx;
    const least = wide ? leastEm * fontPx : Math.max(leastEm * fontPx, widthPx / 2 - underHalfPx);
    // why: the grid makes as many columns as fit at their least width, and the cards then share the row
    const count = Math.max(1, Math.min(SANDBOX_BOAT_SIZES.length, Math.floor((widthPx + gap) / (least + gap))));
    return { count, cardPx: (widthPx - gap * (count - 1)) / count };
  }

  /** The room for the form inside the wide dialog, with and without the bar of a body that scrolls. */
  function dialogWidths(): readonly number[] {
    const card = Number.parseFloat(declared(CONSOLE, ".modal-card-wide", "max-width"));
    const edge = Number.parseFloat(declared(CONSOLE, ".modal-card", "border"));
    const padding = Number.parseFloat(declared(CONSOLE, ".modal-body", "padding"));
    const room = card - 2 * edge - 2 * padding;
    return [room, room - 10];
  }

  it("stands the machine sizes four across in the dialog, and two across once the text is enlarged", () => {
    for (const width of dialogWidths()) {
      assert.equal(sizeColumns(width, ROOT_PX).count, 4, `text as designed, ${width}px`);
      assert.equal(sizeColumns(width, ROOT_PX * 1.25).count, 2, `text at 125%, ${width}px`);
      assert.equal(sizeColumns(width, ROOT_PX * 1.5).count, 2, `text at 150%, ${width}px`);
    }
    // why: three cards and one left over is the layout this rule is written to avoid
    for (let width = 150; width <= 900; width += 1) {
      assert.notEqual(sizeColumns(width, ROOT_PX).count, 3, `${width}px`);
    }
  });

  it("keeps the longest machine size on one line in each of those layouts", () => {
    // why: Martian Mono sets every character 0.7em wide at its normal width
    const ADVANCE_EM = 0.7;
    const longest = Math.max(...SANDBOX_BOAT_SIZES.map((size) => size.spec.length));
    const [, inlineEm] = declared(SANDBOXES, ".sbx-size-card", "padding").split(" ").map(Number.parseFloat) as [
      number,
      number,
    ];
    const specEm = Number.parseFloat(declared(SANDBOXES, ".sbx-size-spec", "font-size"));
    for (const scale of [1, 1.25, 1.5]) {
      const fontPx = ROOT_PX * scale;
      for (const width of dialogWidths()) {
        const { cardPx } = sizeColumns(width, fontPx);
        const room = cardPx - 2 - 2 * inlineEm * fontPx;
        const line = longest * ADVANCE_EM * specEm * fontPx;
        assert.ok(line <= room, `${scale * 100}% in ${width}px: a ${line.toFixed(1)}px line in ${room.toFixed(1)}px`);
      }
    }
  });

  it("measures the columns of the provider gallery in its own type", () => {
    for (const selector of [".sbx-gallery-grid", ".sbx-gallery-utility"]) {
      assert.match(
        declared(SANDBOXES, selector, "grid-template-columns"),
        /^repeat\(auto-(fill|fit), minmax\(min\(100%, [\d.]+em\), 1fr\)\)$/,
        selector,
      );
    }
  });

  it("cuts a long profile name short and keeps the buttons of its card on the line", () => {
    const name = rule(SANDBOXES, ".sbx-profile-name");
    assert.equal(name.get("overflow"), "hidden");
    assert.equal(name.get("text-overflow"), "ellipsis");
    assert.equal(name.get("white-space"), "nowrap");
    const inTitle = rule(SANDBOXES, ".sbx-profile-title > .sbx-profile-name");
    assert.equal(inTitle.get("min-width"), "0");
    // why: a name that counted at its full length would take the line and push the buttons under it
    assert.match(inTitle.get("flex") ?? "", /^1 1 [\d.]+em$/);
    assert.match(declared(SANDBOXES, ".sbx-profile-title", "flex"), /^1 1 [\d.]+em$/);
  });
});

describe("Settings in a narrow window", () => {
  const narrow = inside(CONSOLE, "@media (max-width: 900px)");

  it("turns the list of sections into one row above the page", () => {
    assert.equal(declared(narrow, ".settings-shell", "grid-template-columns"), "minmax(0, 1fr)");
    assert.equal(declared(narrow, ".settings-nav", "flex-direction"), "row");
    const list = rule(narrow, ".settings-nav-list");
    assert.equal(list.get("flex-direction"), "row");
    assert.equal(list.get("overflow-x"), "auto");
    const item = rule(narrow, ".settings-nav-item");
    assert.equal(item.get("flex"), "0 0 auto");
    assert.equal(item.get("white-space"), "nowrap");
    assert.equal(declared(narrow, ".settings-nav-foot", "display"), "none");
  });

  it("keeps the focus ring of a section inside the row, where the row's edge cannot cut it off", () => {
    const ring = rule(narrow, ".settings-back-btn:focus-visible, .settings-nav-item:focus-visible");
    assert.match(ring.get("outline-offset") ?? "", /^-\d/);
    assert.equal(ring.get("outline"), undefined);
  });

  it("is about 48px tall", () => {
    const px = (value: string, index = 0): number => Number.parseFloat(value.split(" ")[index]!);
    const bar = rule(narrow, ".settings-nav");
    const item = rule(narrow, ".settings-nav-item");
    const lineHeight = Number.parseFloat(declared(CONSOLE, "html, body, #root", "line-height"));
    const itemFont = Number.parseFloat(declared(CONSOLE, ".settings-nav-item", "font-size"));
    const itemEdge = Number.parseFloat(declared(CONSOLE, ".settings-nav-item", "border"));
    const tall =
      2 * px(bar.get("padding")!) +
      Number.parseFloat(bar.get("border-bottom")!) +
      2 * px(item.get("padding")!) +
      2 * itemEdge +
      itemFont * lineHeight;
    assert.ok(tall >= 44 && tall <= 52, `the row is ${tall.toFixed(1)}px tall`);
  });
});

describe("Switchboard text contrast", () => {
  for (const [theme, tokens] of THEMES) {
    it(`${theme} keeps provider states, selection and saved text legible`, () => {
      for (const ink of ["--ink", "--ink-secondary", "--ok-text", "--warn-text", "--accent-text"]) {
        assertReads(theme, tokens, `var(${ink})`, ["var(--surface)"], TEXT);
      }
      assertReads(theme, tokens, "var(--accent-text)", ["var(--accent-subtle)", "var(--surface)"], TEXT);
      assertReads(theme, tokens, "var(--ink-secondary)", ["var(--surface-active)"], TEXT);
    });
  }
});
