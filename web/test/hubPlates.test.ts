import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { HUB_PLATE_ART } from "../src/lib/hubPlateArt";
import {
  HUB_PLATES,
  ORIGINAL_PLATE_IDS,
  PLATE_CATEGORIES,
  PLATE_COLORS,
  formatPlateAvatar,
  isPlateAvatar,
  moveGridFocus,
  parsePlateAvatar,
  searchPlates,
} from "../src/lib/hubPlates";
import { flattenPath, shadePlate } from "./helpers/plateRaster";

/** The daemon's own limits on a stored icon, from crates/helmroom-core/src/contract.rs. */
const AVATAR_MAX_CHARS = 32;

const FIRST_SIXTEEN = [
  "nova", "atlas", "astro", "bot", "fox", "owl", "cat", "octo",
  "wizard", "rocket", "compass", "bolt", "crown", "ghost", "parrot", "whale",
];

function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((i) => {
    const c = Number.parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  }) as [number, number, number];
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrast(a: string, b: string): number {
  const [x, y] = [luminance(a), luminance(b)];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

describe("the icon set", () => {
  it("holds 80 icons, each with its own id, name and drawing", () => {
    assert.equal(HUB_PLATES.length, 80);
    assert.equal(new Set(HUB_PLATES.map((p) => p.id)).size, 80);
    assert.equal(new Set(HUB_PLATES.map((p) => p.label)).size, 80);
    assert.equal(new Set(HUB_PLATES.map((p) => p.art.map((s) => s.d).join())).size, 80);
    assert.deepEqual(HUB_PLATES.map((p) => p.id).sort(), Object.keys(HUB_PLATE_ART).sort());
  });

  it("shows every color once in each of its eight categories", () => {
    assert.equal(PLATE_CATEGORIES.length, 8);
    const colors = PLATE_COLORS.map((c) => c.id).sort();
    for (const category of PLATE_CATEGORIES) {
      assert.deepEqual(category.icons.map((p) => p.color).sort(), colors, category.label);
    }
  });

  it("keeps every drawing and its hub inside the tile", () => {
    for (const p of HUB_PLATES) {
      for (const shape of p.art) {
        for (const [x, y] of flattenPath(shape.d).flat()) {
          const reach = shape.pen / 2;
          const inside = Math.min(x, y) - reach >= 3.5 && Math.max(x, y) + reach <= 36.5;
          assert.ok(inside, `${p.id} reaches ${x.toFixed(1)}, ${y.toFixed(1)}`);
        }
      }
      assert.ok(Math.min(...p.hub) - 3.6 >= 4 && Math.max(...p.hub) + 3.6 <= 36, `${p.id} hub`);
    }
  });

  it("stays tellable apart at 20px with the colors taken away", () => {
    const shades = HUB_PLATES.map((p) => ({ id: p.id, px: shadePlate(p) }));
    let closest = { gap: 1, pair: "" };
    for (const [i, a] of shades.entries()) {
      for (const b of shades.slice(i + 1)) {
        const gap = a.px.reduce((sum, v, k) => sum + Math.abs(v - b.px[k]!), 0) / a.px.length;
        if (gap < closest.gap) {
          closest = { gap, pair: `${a.id} and ${b.id}` };
        }
      }
    }
    // an earlier radar and compass, near twins to the eye, measured 0.058
    assert.ok(closest.gap > 0.075, `${closest.pair} look alike (${closest.gap.toFixed(3)})`);
  });
});

describe("the ten colors", () => {
  it("puts a dark figure on the two light enamels and a white one on the rest", () => {
    assert.equal(PLATE_COLORS.length, 10);
    for (const c of PLATE_COLORS) {
      const light = c.id === "brass" || c.id === "bone";
      assert.equal(c.figure, light ? "#14181f" : "#ffffff", c.id);
    }
  });

  it("keeps the figure and the hub readable on every enamel", () => {
    for (const c of PLATE_COLORS) {
      assert.ok(contrast(c.figure, c.tile) >= 3, `${c.id} figure ${contrast(c.figure, c.tile).toFixed(2)}`);
      assert.ok(contrast(c.hub, c.figure) >= 3, `${c.id} hub ${contrast(c.hub, c.figure).toFixed(2)}`);
      assert.ok(contrast(c.hubDot, c.hub) >= 3, `${c.id} hub dot ${contrast(c.hubDot, c.hub).toFixed(2)}`);
    }
  });
});

describe("stored icon values", () => {
  it("round-trips every icon in every color within the daemon's limit", () => {
    for (const p of HUB_PLATES) {
      for (const c of PLATE_COLORS) {
        const value = formatPlateAvatar(p.id, c.id);
        assert.ok(value.length <= AVATAR_MAX_CHARS, value);
        assert.match(value, /^[a-z]+(@[a-z]+)?$/);
        const back = parsePlateAvatar(value);
        assert.equal(back.plate.id, p.id);
        assert.equal(back.color.id, c.id);
        assert.equal(back.override, c.id === p.color ? null : c.id);
      }
    }
  });

  it("stores the bare id when the color is the icon's own", () => {
    assert.equal(formatPlateAvatar("rocket", null), "rocket");
    assert.equal(formatPlateAvatar("rocket", "signal"), "rocket");
    assert.equal(formatPlateAvatar("rocket", "navy"), "rocket@navy");
    assert.equal(parsePlateAvatar("rocket@signal").override, null);
  });

  it("keeps the sixteen original icons and the older crewmate names", () => {
    assert.deepEqual(ORIGINAL_PLATE_IDS, FIRST_SIXTEEN);
    for (const id of FIRST_SIXTEEN) {
      assert.equal(parsePlateAvatar(id).plate.id, id);
    }
    const aliases = {
      mira: "astro", reid: "octo", sol: "rocket", wren: "cat",
      scout: "compass", quill: "fox", cipher: "bot", echo: "owl", orb: "bot",
    };
    for (const [alias, id] of Object.entries(aliases)) {
      assert.equal(parsePlateAvatar(alias).plate.id, id);
    }
    assert.equal(parsePlateAvatar("scout@plum").color.id, "plum");
  });

  it("reads values whatever their case or outer spaces", () => {
    const parsed = parsePlateAvatar("  Fox@Starboard ");
    assert.equal(parsed.plate.id, "fox");
    assert.equal(parsed.color.id, "starboard");
  });

  it("keeps the icon when the color is unknown", () => {
    for (const value of ["rocket@mauve", "rocket@", "rocket@navy@plum"]) {
      const parsed = parsePlateAvatar(value);
      assert.equal(parsed.plate.id, "rocket", value);
      assert.equal(parsed.color.id, "signal", value);
      assert.equal(parsed.override, null, value);
    }
  });

  it("gives an unknown icon the same stand-in it had before", () => {
    // the sum of the character codes picks one of the original sixteen, as the console has always done
    for (const value of ["builder", "zz@navy", "constructor", "toString", "@navy", "🚢"]) {
      const sum = value.toLowerCase().split("").reduce((acc, ch) => acc + ch.charCodeAt(0), 0);
      const parsed = parsePlateAvatar(value);
      assert.equal(parsed.plate.id, FIRST_SIXTEEN[sum % 16], value);
      assert.equal(parsed.color.id, parsed.plate.color, value);
    }
    assert.equal(parsePlateAvatar(undefined).plate.id, "nova");
    assert.equal(parsePlateAvatar("").plate.id, "nova");
  });

  it("does not mistake an emoji or a stray word for an icon", () => {
    assert.equal(isPlateAvatar("rocket"), true);
    assert.equal(isPlateAvatar("Rocket@navy"), true);
    assert.equal(isPlateAvatar("rocket@mauve"), true);
    assert.equal(isPlateAvatar("emoji:🚀"), false);
    assert.equal(isPlateAvatar("🚀"), false);
    assert.equal(isPlateAvatar("constructor"), false);
  });
});

describe("searching icons", () => {
  const ids = (query: string) => searchPlates(query).flatMap((c) => c.icons.map((p) => p.id));

  it("finds icons by name, job, id and category", () => {
    assert.deepEqual(ids("security"), PLATE_CATEGORIES[4]!.icons.map((p) => p.id));
    assert.deepEqual(ids("database"), ["tank"]);
    assert.deepEqual(ids("octo"), ["octo"]);
    assert.deepEqual(ids("  WHALE "), ["whale"]);
  });

  it("needs every word to match and leaves out empty categories", () => {
    assert.deepEqual(ids("release rocket"), ["rocket"]);
    assert.deepEqual(searchPlates("release submarine"), []);
    assert.equal(searchPlates("database").length, 1);
    assert.equal(ids("").length, 80);
  });
});

describe("arrow keys in the icon grid", () => {
  it("moves along and between rows, holding its column", () => {
    assert.equal(moveGridFocus([10, 10], 10, 3, "ArrowRight"), 4);
    assert.equal(moveGridFocus([10, 10], 10, 3, "ArrowDown"), 13);
    assert.equal(moveGridFocus([10, 10], 10, 13, "ArrowUp"), 3);
    assert.equal(moveGridFocus([10, 10], 10, 9, "ArrowRight"), 10);
    assert.equal(moveGridFocus([10, 10], 10, 13, "Home"), 0);
    assert.equal(moveGridFocus([10, 10], 10, 3, "End"), 19);
  });

  it("lands on the last icon of a shorter row", () => {
    assert.equal(moveGridFocus([10, 2, 10], 10, 7, "ArrowDown"), 11);
    assert.equal(moveGridFocus([12, 3], 10, 11, "ArrowDown"), 13);
  });

  it("stays put at the edges and ignores other keys", () => {
    assert.equal(moveGridFocus([10], 10, 0, "ArrowLeft"), 0);
    assert.equal(moveGridFocus([10], 10, 9, "ArrowRight"), 9);
    assert.equal(moveGridFocus([10], 10, 4, "ArrowUp"), 4);
    assert.equal(moveGridFocus([10], 10, 4, "ArrowDown"), 4);
    assert.equal(moveGridFocus([10], 10, 4, "Enter"), null);
    assert.equal(moveGridFocus([], 10, 0, "ArrowDown"), null);
  });
});
