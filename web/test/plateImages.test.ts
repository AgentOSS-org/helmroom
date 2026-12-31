import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { installFakeDom } from "./helpers/fakeDom";

installFakeDom();
const { createElement } = await import("react");
const { renderToStaticMarkup } = await import("react-dom/server");
const { AvatarPortrait } = await import("../src/components/Avatars");
const { HUB_PLATES, PLATE_COLORS, parsePlateAvatar } = await import("../src/lib/hubPlates");
const { createPlateImages, paintPlate } = await import("../src/lib/plateImages");
type Look = Parameters<typeof paintPlate>[1];

const look = (id: string, size = 24, ticks = false): Look => {
  const { plate, color } = parsePlateAvatar(id);
  return { plate, color, size, ticks };
};
const tick = () => new Promise<void>((resolve) => setImmediate(resolve));

function setup(opts: { max?: number; render?: (l: Look, scale: number) => string | null; load?: (url: string) => Promise<unknown> } = {}) {
  const made: string[] = [];
  let work: (() => void)[] = [];
  let told = 0;
  const images = createPlateImages({
    render: (l, scale) => {
      const url = opts.render ? opts.render(l, scale) : `png:${l.plate.id}@${l.color.id}:${l.size}:${l.ticks}:${scale}`;
      if (url !== null) {
        made.push(url);
      }
      return url;
    },
    load: opts.load ?? (async () => null),
    later: (run) => void work.push(run),
    ...(opts.max === undefined ? {} : { max: opts.max }),
  });
  images.subscribe(() => {
    told += 1;
  });
  return {
    images,
    made,
    told: () => told,
    run: async () => {
      const now = work;
      work = [];
      now.forEach((f) => f());
      await tick();
      await tick();
    },
  };
}

describe("pictures of the built-in icons", () => {
  it("are made once for each icon, color, size and kind of agent, and told of together", async () => {
    const { images, made, told, run } = setup();
    for (let i = 0; i < 5; i += 1) {
      images.want(look("rocket"));
      images.want(look("rocket@navy"));
      images.want(look("rocket", 28));
      images.want(look("rocket", 28, true));
    }
    assert.equal(images.get(look("rocket")), null, "until then the icon is drawn on the page");
    await run();
    assert.equal(made.length, 4);
    assert.equal(new Set(made).size, 4);
    assert.equal(told(), 1);
    assert.equal(images.get(look("rocket")), images.get(look("rocket")));
    images.want(look("rocket"));
    await run();
    assert.equal(made.length, 4);
  });

  it("are not shown before the browser has read them, nor when it cannot", async () => {
    let ready = () => {};
    const { images, run } = setup({
      load: (url) =>
        url.includes("fox") ? Promise.reject(new Error("no")) : new Promise((resolve) => (ready = () => resolve(null))),
    });
    images.want(look("rocket"));
    images.want(look("fox"));
    await run();
    assert.equal(images.get(look("rocket")), null);
    ready();
    await tick();
    await tick();
    assert.ok(images.get(look("rocket")));
    assert.equal(images.get(look("fox")), null, "a picture that cannot be read leaves the drawing in place");
  });

  it("are never more than the limit, the ones used longest ago going first", async () => {
    const { images, run } = setup({ max: 3 });
    for (const id of ["rocket", "fox", "whale"]) {
      images.want(look(id));
    }
    await run();
    images.get(look("rocket"));
    images.want(look("nova"));
    await run();
    assert.equal(images.size(), 3);
    assert.equal(images.get(look("fox")), null);
    assert.ok(images.get(look("rocket")));
  });

  it("are made again for a screen of another resolution", async () => {
    const { images, made, run } = setup();
    images.want(look("rocket"));
    await run();
    images.setScale(2);
    assert.equal(images.get(look("rocket")), null);
    images.want(look("rocket"));
    await run();
    assert.ok(made.at(-1)!.endsWith(":2"));
    assert.equal(images.get(look("rocket")), made.at(-1));
  });

  it("are given up on for good where there is no canvas", async () => {
    let tries = 0;
    const { images, run, told } = setup({ render: () => ((tries += 1), null) });
    images.want(look("rocket"));
    await run();
    images.want(look("fox"));
    await run();
    assert.equal(tries, 1);
    assert.equal(told(), 0);
  });

  it("paint every icon in every color just as its drawing does", () => {
    const attr = (tag: string, name: string) => new RegExp(` ${name}="([^"]*)"`).exec(tag)?.[1];
    for (const plate of HUB_PLATES) {
      for (const color of PLATE_COLORS) {
        const markup = renderToStaticMarkup(
          createElement(AvatarPortrait, { avatarId: `${plate.id}@${color.id}`, name: "Ada", size: 28, isCaptain: true }),
        );
        const drawing: string[] = [];
        for (const tag of markup.match(/<(rect|path|circle)[^>]*>/g)!) {
          const what = attr(tag, "d") ?? (tag.startsWith("<rect") ? "tile" : `circle ${attr(tag, "r")}`);
          const [fill, stroke] = [attr(tag, "fill"), attr(tag, "stroke")];
          if (fill && fill !== "none") {
            drawing.push(`fill ${what} ${fill}`);
          }
          if (stroke && stroke !== "none") {
            drawing.push(`stroke ${what} ${stroke} ${attr(tag, "stroke-width") ?? 1}`);
          }
        }
        const picture: string[] = [];
        const name = (path: string) => {
          const circle = /A(3\.6|1\.4) \1 0 1 1/.exec(path);
          const drawn = markup.includes(`d="${path}"`);
          return drawn ? path : path.startsWith("M11 2") ? "tile" : circle ? `circle ${circle[1]}` : path;
        };
        paintPlate(
          {
            fill: (path, paint) => picture.push(`fill ${name(path)} ${paint}`),
            stroke: (path, paint, width) => picture.push(`stroke ${name(path)} ${paint} ${width}`),
          },
          { plate, color, size: 28, ticks: true },
        );
        assert.deepEqual(picture, drawing, `${plate.id}@${color.id}`);
      }
    }
  });
});
