import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, it } from "node:test";
import { COMPOSER_MIRROR_MAX_CHARS, composerMirrorText } from "../src/lib/composerGrow";

const read = (rel: string): string => readFileSync(new URL(rel, import.meta.url), "utf8");

/** The declarations of the first rule whose selector list is exactly `selector`. */
function ruleBody(css: string, selector: string): string {
  const wanted = selector.replace(/\s+/g, " ").trim();
  const re = /([^{}]+)\{([^{}]*)\}/g;
  for (let m = re.exec(css); m !== null; m = re.exec(css)) {
    const found = m[1]!.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\s+/g, " ").trim();
    if (found === wanted) {
      return m[2]!;
    }
  }
  throw new Error(`console.css has no rule for ${selector}`);
}

function declaration(body: string, property: string): string | null {
  const m = new RegExp(`(?:^|[;{\\s])${property}\\s*:\\s*([^;]+);`).exec(body);
  return m ? m[1]!.trim() : null;
}

describe("the text of the hidden sizing copy", () => {
  it("follows the draft, with one more character so a last empty line has height", () => {
    assert.equal(composerMirrorText(""), " ");
    assert.equal(composerMirrorText("hello"), "hello ");
    assert.equal(composerMirrorText("one\ntwo\n"), "one\ntwo\n ");
  });

  it("grows by one line for each line break typed and shrinks as they are erased", () => {
    const lines = (text: string) => composerMirrorText(text).split("\n").length;
    let draft = "first";
    assert.equal(lines(draft), 1);
    draft += "\n";
    assert.equal(lines(draft), 2);
    draft += "second\n\n";
    assert.equal(lines(draft), 4);
    draft = draft.slice(0, -1);
    assert.equal(lines(draft), 3);
    draft = draft.slice(0, -8);
    assert.equal(lines(draft), 1);
  });

  it("keeps whitespace and markup characters exactly as typed", () => {
    assert.equal(composerMirrorText("  a\tb  <b>&amp;"), "  a\tb  <b>&amp; ");
  });

  it("stops copying a huge draft once it is certain to fill the tallest box", () => {
    const huge = "x".repeat(COMPOSER_MIRROR_MAX_CHARS + 50_000);
    const mirror = composerMirrorText(huge);
    assert.ok(mirror.length < COMPOSER_MIRROR_MAX_CHARS + 100);
    // 220px at 13.5px text and 1.48 line height is under 12 lines
    assert.ok(mirror.split("\n").length > 12);
    const atLimit = "x".repeat(COMPOSER_MIRROR_MAX_CHARS);
    assert.equal(composerMirrorText(atLimit), `${atLimit} `);
  });
});

describe("the styles that size the message box", () => {
  const css = read("../src/styles/console.css");
  const grid = ruleBody(css, ".composer-grow");
  const shared = ruleBody(css, ".composer-grow > .composer-input, .composer-grow > .composer-grow-mirror");
  const mirror = ruleBody(css, ".composer-grow > .composer-grow-mirror");
  const input = ruleBody(css, ".composer-input");

  it("lays the text box and its copy out in one grid cell", () => {
    assert.equal(declaration(grid, "display"), "grid");
    assert.equal(declaration(shared, "grid-area"), "1 / 1 / 2 / 2");
  });

  it("caps the box at 220px and lets a longer draft scroll inside it", () => {
    assert.equal(declaration(grid, "--composer-max-h"), "220px");
    assert.equal(declaration(shared, "max-height"), "var(--composer-max-h)");
    assert.equal(declaration(shared, "min-height"), "var(--composer-min-h)");
    assert.equal(declaration(input, "overflow-y"), "auto");
    assert.equal(declaration(mirror, "overflow"), "hidden");
  });

  it("gives the copy every property that decides where text wraps, in the same rule as the text box", () => {
    for (const property of [
      "padding",
      "border",
      "box-sizing",
      "font",
      "font-size",
      "line-height",
      "letter-spacing",
      "word-spacing",
      "text-indent",
      "text-transform",
      "tab-size",
      "white-space",
      "overflow-wrap",
      "word-break",
    ]) {
      assert.notEqual(declaration(shared, property), null, `${property} is set for both`);
    }
    assert.equal(declaration(shared, "white-space"), "pre-wrap");
    assert.equal(declaration(shared, "overflow-wrap"), "break-word");
    // none of them is set again for the text box alone, where the two could drift apart
    for (const property of ["padding", "border", "font", "font-size", "line-height", "white-space", "overflow-wrap", "max-height"]) {
      assert.equal(declaration(input, property), null, `${property} is not set for the text box alone`);
    }
  });

  it("hides the copy from sight, pointers, and selection", () => {
    assert.equal(declaration(mirror, "visibility"), "hidden");
    assert.equal(declaration(mirror, "pointer-events"), "none");
    assert.equal(declaration(mirror, "user-select"), "none");
  });

  it("keeps blur filters off the button that floats over the scrolling messages", () => {
    const latest = ruleBody(css, ".scroll-latest-btn");
    assert.equal(declaration(latest, "backdrop-filter"), null);
    assert.equal(declaration(latest, "-webkit-backdrop-filter"), null);
  });
});

describe("no message box measures itself from script", () => {
  for (const file of [
    "../src/components/AutoGrowTextarea.tsx",
    "../src/components/ChatRoom.tsx",
    "../src/components/PeerConvoView.tsx",
    "../src/components/FleetPlane.tsx",
  ]) {
    it(`${file.split("/").pop()} never sets a height of "auto" to read the content height back`, () => {
      const source = read(file);
      assert.doesNotMatch(source, /\.style\.height\s*=/);
      assert.doesNotMatch(source, /height\s*=\s*["'`]auto["'`]/);
    });
  }

  it("every message box in the console is the self-sizing one", () => {
    for (const file of ["../src/components/ChatRoom.tsx", "../src/components/PeerConvoView.tsx", "../src/components/FleetPlane.tsx"]) {
      const source = read(file);
      assert.match(source, /<AutoGrowTextarea/);
      assert.doesNotMatch(source, /<textarea[^>]*className="composer-input"/);
    }
  });
});
