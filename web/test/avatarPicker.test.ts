import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { FakeElement } from "./helpers/fakeDom";
import { FakeEvent, FakeTextControl, installFakeDom, pressEnter, typeText } from "./helpers/fakeDom";

// why: React looks at the document once, as it loads, so the test document has to be in place first
const win = installFakeDom();
const { act, createElement, useState } = await import("react");
const { createRoot } = await import("react-dom/client");
const { renderToStaticMarkup } = await import("react-dom/server");
const { AvatarPicker, AvatarPortrait, extractEmojiGlyph, formatEmojiAvatarValue } = await import(
  "../src/components/Avatars"
);

const mounted: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
});

async function openPicker(initial: string) {
  const saved: string[] = [];
  let replace: (value: string) => void = () => {};
  function Host() {
    const [value, setValue] = useState(initial);
    replace = setValue;
    return createElement(AvatarPicker, {
      value,
      onChange: (next: string) => {
        saved.push(next);
        setValue(next);
      },
    });
  }
  const box = win.document.createElement("div");
  win.document.body.appendChild(box);
  const root = createRoot(box as unknown as Element);
  await act(async () => root.render(createElement(Host)));
  mounted.push(async () => {
    await act(async () => root.unmount());
    box.remove();
  });
  const one = (selector: string): FakeElement => {
    const found = box.querySelector(selector);
    assert.ok(found, `nothing matches ${selector}`);
    return found;
  };
  const all = (selector: string) => box.querySelectorAll(selector);
  return {
    saved,
    one,
    all,
    replaceValue: (value: string) => act(async () => replace(value)),
    pressed: (selector: string) =>
      all(selector).filter((b) => b.getAttribute("aria-pressed") === "true").map((b) => b.getAttribute("title")),
    icon: (title: string) => {
      const found = all(".plate-pick").find((b) => b.getAttribute("title")?.startsWith(`${title}:`));
      assert.ok(found, `no icon called ${title}`);
      return found;
    },
    swatch: (title: string) => {
      const found = all(".plate-swatch").find((b) => b.getAttribute("title") === title);
      assert.ok(found, `no color called ${title}`);
      return found;
    },
    click: (el: FakeElement) => act(async () => el.click()),
    press: (key: string) =>
      act(async () => {
        const at = win.document.activeElement;
        assert.ok(at);
        at.dispatchEvent(new FakeEvent("keydown", { key }));
      }),
  };
}

function markup(avatarId: string | undefined, size = 28, isCaptain = true): string {
  return renderToStaticMarkup(
    createElement(AvatarPortrait, avatarId === undefined ? { name: "Ada", size, isCaptain } : { avatarId, name: "Ada", size, isCaptain }),
  );
}

const TICKS = 'd="M6 10.8V9.8';

describe("AvatarPortrait", () => {
  it("paints an icon in its own color, or in the stored one", () => {
    assert.ok(markup("rocket").includes('rx="9" fill="#e85422"'));
    assert.ok(markup("rocket@navy").includes('rx="9" fill="#35467a"'));
    assert.ok(markup("rocket@bone").includes('fill="#14181f"'));
    assert.equal(markup("rocket@mauve"), markup("rocket"));
  });

  it("draws exactly one hub", () => {
    assert.equal(markup("propeller").split('r="3.6"').length, 2);
  });

  it("gives ticks to Captains from 28px, and never to crewmates", () => {
    assert.ok(markup("rocket", 28, true).includes(TICKS));
    assert.ok(!markup("rocket", 27, true).includes(TICKS));
    assert.ok(!markup("rocket", 36, false).includes(TICKS));
  });

  it("leaves emoji icons as they were", () => {
    assert.ok(markup("emoji:🦀").includes("🦀"));
    assert.ok(!markup("emoji:🦀").includes("<svg"));
    assert.equal(extractEmojiGlyph("emoji:🏴‍☠️"), "🏴‍☠️");
    assert.equal(extractEmojiGlyph("🔥"), "🔥");
    assert.equal(extractEmojiGlyph("rocket@navy"), null);
    assert.equal(formatEmojiAvatarValue(" 🔥 "), "emoji:🔥");
  });
});

describe("the icon picker", () => {
  it("opens on the icons with the current icon and color marked", async () => {
    const p = await openPicker("fox@starboard");
    assert.equal(p.all(".plate-pick").length, 80);
    assert.equal(p.all(".plate-swatch").length, 10);
    assert.deepEqual(p.pressed(".plate-pick"), ["Fox: Frontier, prototypes"]);
    assert.deepEqual(p.pressed(".plate-swatch"), ["Starboard"]);
  });

  it("repaints the chosen icon and the whole grid, then goes back to default", async () => {
    const p = await openPicker("rocket");
    assert.equal(p.one(".plate-swatch-default").getAttribute("aria-pressed"), "true");
    await p.click(p.swatch("Night navy"));
    assert.deepEqual(p.saved, ["rocket@navy"]);
    const tiles = () => new Set(p.all(".plate-pick rect[rx=\"9\"]").map((r) => r.getAttribute("fill")));
    assert.deepEqual([...tiles()], ["#35467a"]);
    await p.click(p.one(".plate-swatch-default"));
    assert.equal(p.saved.at(-1), "rocket");
    assert.equal(tiles().size, 10);
  });

  it("holds the color while trying icons, even through one that wears it by default", async () => {
    const p = await openPicker("rocket@navy");
    await p.click(p.icon("Ballast tank"));
    await p.click(p.icon("Fox"));
    assert.deepEqual(p.saved, ["tank", "fox@navy"]);
    assert.deepEqual(p.pressed(".plate-swatch"), ["Night navy"]);
  });

  it("follows a value changed from outside", async () => {
    const p = await openPicker("rocket@navy");
    await p.replaceValue("whale@plum");
    assert.deepEqual(p.pressed(".plate-swatch"), ["Dusk plum"]);
    await p.click(p.icon("Fox"));
    assert.deepEqual(p.saved, ["fox@plum"]);
  });

  it("names every swatch and says which color is the icon's own", async () => {
    const p = await openPicker("rocket");
    const names = p.all(".plate-swatch").map((b) => b.getAttribute("aria-label"));
    assert.equal(names[0], "Signal, default for Rocket");
    assert.ok(names.every((n) => n));
    assert.equal(new Set(names).size, 10);
    assert.ok(p.all(".plate-pick").every((b) => b.getAttribute("aria-label")));
  });

  it("gives colors and icons one Tab stop each and moves inside them with the arrows", async () => {
    const p = await openPicker("rocket@navy");
    const stops = (selector: string) => p.all(selector).filter((b) => b.getAttribute("tabindex") === "0");
    assert.deepEqual(stops(".plate-pick").map((b) => b.getAttribute("title")), ["Rocket: Release, CD"]);
    assert.deepEqual(stops(".plate-swatches button").map((b) => b.getAttribute("title")), ["Night navy"]);

    await act(async () => p.swatch("Night navy").focus());
    await p.press("ArrowRight");
    assert.equal(win.document.activeElement?.getAttribute("title"), "Dusk plum");
    assert.deepEqual(p.saved, [], "moving focus must not change the icon");
    assert.equal(stops(".plate-swatches button").length, 1);

    await act(async () => p.icon("Rocket").focus());
    await p.press("ArrowDown");
    assert.equal(win.document.activeElement, p.icon("Lighthouse"));
    await p.press("ArrowRight");
    assert.equal(win.document.activeElement, p.icon("Shield"));
    assert.deepEqual(stops(".plate-pick"), [p.icon("Shield")]);
  });

  it("filters as you type, and Enter takes the first match without sending the form", async () => {
    const p = await openPicker("rocket@brass");
    const search = p.one('input[type="search"]');
    assert.ok(search instanceof FakeTextControl);
    await act(async () => typeText(search, "database"));
    assert.equal(p.all(".plate-pick").length, 1);
    let cancelled = false;
    await act(async () => {
      cancelled = pressEnter(search);
    });
    assert.equal(cancelled, true);
    assert.deepEqual(p.saved, ["tank@brass"]);
    await act(async () => typeText(search, "zzz"));
    assert.equal(p.all(".plate-pick").length, 0);
    assert.ok(p.one(".avatar-picker-empty"));
  });

  it("opens on emojis for an emoji Captain, and picks a color before an icon", async () => {
    const p = await openPicker("emoji:🦀");
    const tabs = p.all('[role="tab"]');
    assert.equal(tabs[1]?.getAttribute("aria-selected"), "true");
    await act(async () => tabs[1]?.focus());
    await p.press("ArrowLeft");
    assert.equal(win.document.activeElement, tabs[0]);
    assert.deepEqual(p.pressed(".plate-pick"), []);
    await p.click(p.swatch("Brass"));
    assert.deepEqual(p.saved, [], "a color alone must not replace the emoji");
    await p.click(p.icon("Whale"));
    assert.deepEqual(p.saved, ["whale@brass"]);
  });
});
