/**
 * Runs in a real browser page and lists every place where words collide, are sliced, or leave their box.
 *
 * It is handed to the page as source text, so it must not use anything from outside its own body.
 */
export function auditGeometry(rootSelectors: readonly string[]): string[] {
  interface Box {
    readonly left: number;
    readonly top: number;
    readonly right: number;
    readonly bottom: number;
  }
  /** Sub-pixel rounding, not an allowed overlap. */
  const EPS = 0.5;
  const problems: string[] = [];
  const said = new Set<string>();
  /** `about` names what is wrong once, however many of its lines are. */
  const say = (kind: string, detail: string, about = detail) => {
    if (said.has(`${kind}: ${about}`)) return;
    said.add(`${kind}: ${about}`);
    problems.push(`${kind}: ${detail}`);
  };
  const cls = (el: Element) =>
    `${el.tagName.toLowerCase()}.${(el.getAttribute("class") ?? "").trim().split(/\s+/).join(".")}`;
  const words = (s: string | null) => `"${(s ?? "").replace(/\s+/g, " ").trim().slice(0, 48)}"`;
  const overlap = (a: Box, b: Box) => {
    const w = Math.min(a.right, b.right) - Math.max(a.left, b.left);
    const h = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
    return w > EPS && h > EPS ? `${w.toFixed(1)}x${h.toFixed(1)}px` : null;
  };
  const shown = (el: Element) =>
    el.checkVisibility({ visibilityProperty: true, opacityProperty: true });
  const all = (root: Element, sel: string) => [...root.querySelectorAll(sel)].filter(shown);
  const pairs = (kind: string, els: readonly Element[]) => {
    els.forEach((a, i) => {
      for (const b of els.slice(i + 1)) {
        const hit = overlap(a.getBoundingClientRect(), b.getBoundingClientRect());
        if (hit) say(kind, `${words(a.textContent)} and ${words(b.textContent)} by ${hit}`);
      }
    });
  };

  const roots = rootSelectors.flatMap((sel) => {
    const found = [...document.querySelectorAll(sel)].filter(shown);
    if (found.length === 0) say("missing", sel);
    return found;
  });

  for (const root of roots) {
    pairs("banner slots overlap", all(root, ".progress-slot"));
    for (const slot of all(root, ".progress-slot")) {
      pairs(
        "texts of one slot overlap",
        all(slot, ".progress-slot-label, .progress-slot-value, .progress-slot-delta"),
      );
    }
    for (const row of [root, ...all(root, ".progress-banner, .progress-sheet-head")]) {
      if (row.matches(".progress-banner, .progress-sheet-head")) {
        pairs(`${cls(row)} sides overlap`, [...row.children].filter(shown));
      }
    }

    // Drawings: every word stays inside its drawing and off every other word.
    for (const svg of all(root, "svg")) {
      const frame = svg.getBoundingClientRect();
      const runs = all(svg, "text").flatMap((text) => {
        const lines = [...text.querySelectorAll("tspan[y]")];
        return (lines.length > 0 ? lines : [text]).map((el) => ({
          text,
          el,
          box: el.getBoundingClientRect(),
        }));
      });
      runs.forEach((a, i) => {
        if (a.el.textContent?.replace(/\s+$/, "").endsWith("…") && !a.text.querySelector("title")) {
          say("shortened without a tooltip", words(a.el.textContent));
        }
        if (
          a.box.left < frame.left - EPS ||
          a.box.right > frame.right + EPS ||
          a.box.top < frame.top - EPS ||
          a.box.bottom > frame.bottom + EPS
        ) {
          const out = Math.max(
            frame.left - a.box.left,
            a.box.right - frame.right,
            frame.top - a.box.top,
            a.box.bottom - frame.bottom,
          );
          say("chart text leaves its drawing", `${words(a.el.textContent)} by ${out.toFixed(1)}px`);
        }
        for (const b of runs.slice(i + 1)) {
          const hit = a.text === b.text ? null : overlap(a.box, b.box);
          if (hit) {
            say("chart texts overlap", `${words(a.el.textContent)} and ${words(b.el.textContent)} by ${hit}`);
          }
        }
      });
    }

    // Everything else: what is left of each run of words once the boxes around it have cut it.
    const seen: { readonly node: Text; readonly box: Box }[] = [];
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode() as Text | null; node; node = walker.nextNode() as Text | null) {
      const owner = node.parentElement;
      if (!owner || !node.data.trim() || owner.closest("svg, title, option, script, style") || !shown(owner)) {
        continue;
      }
      const range = document.createRange();
      range.selectNodeContents(node);
      for (const rect of range.getClientRects()) {
        // why: a line box is taller than its letters, so lines set close together share empty pixels
        const trim = rect.height * 0.15;
        let box: Box = {
          left: rect.left,
          right: rect.right,
          top: rect.top + trim,
          bottom: rect.bottom - trim,
        };
        let inline = getComputedStyle(owner).display === "inline";
        for (let el: Element | null = owner; el && el !== document.body; el = el.parentElement) {
          const cs = getComputedStyle(el);
          if (!inline && (cs.overflowX !== "visible" || cs.overflowY !== "visible")) {
            const r = el.getBoundingClientRect();
            const cutX = Math.max(r.left - box.left, box.right - r.right);
            const cutY = Math.max(r.top - box.top, box.bottom - r.bottom);
            const scrolls = /auto|scroll/;
            if (cutX > EPS && !scrolls.test(cs.overflowX)) {
              if (cs.textOverflow !== "ellipsis") {
                say("words sliced", `${words(node.data)} by ${cutX.toFixed(1)}px in ${cls(el)}`, `${node.data}${cls(el)}`);
              } else if (!el.closest("[title]")) {
                say("shortened without a tooltip", `${words(node.data)} in ${cls(el)}`);
              }
            }
            if (cutY > EPS && !scrolls.test(cs.overflowY) && cs.webkitLineClamp === "none") {
              say("words sliced", `${words(node.data)} by ${cutY.toFixed(1)}px (height) in ${cls(el)}`, `${node.data}${cls(el)}`);
            }
            box = {
              left: Math.max(box.left, r.left),
              right: Math.min(box.right, r.right),
              top: Math.max(box.top, r.top),
              bottom: Math.min(box.bottom, r.bottom),
            };
          }
          inline = false;
        }
        if (box.right - box.left > EPS && box.bottom - box.top > EPS) seen.push({ node, box });
      }
    }
    seen.sort((a, b) => a.box.top - b.box.top);
    seen.forEach((a, i) => {
      for (const b of seen.slice(i + 1)) {
        if (b.box.top >= a.box.bottom) break;
        const hit = a.node === b.node ? null : overlap(a.box, b.box);
        if (hit) say("words overlap", `${words(a.node.data)} and ${words(b.node.data)} by ${hit}`);
      }
      const slot = a.node.parentElement?.closest(".progress-slot");
      if (slot) {
        const r = slot.getBoundingClientRect();
        if (a.box.left < r.left - EPS || a.box.right > r.right + EPS) {
          say("words leave their slot", `${words(a.node.data)} by ${Math.max(r.left - a.box.left, a.box.right - r.right).toFixed(1)}px`);
        }
      }
    });

    for (const el of [root, ...all(root, ".progress-sheet-body, .progress-panel, .bench-graph-modal-body")]) {
      const extra = el.scrollWidth - el.clientWidth;
      if (extra > 1 && !el.matches(".progress-banner")) say("wider than its box", `${cls(el)} by ${extra}px`);
    }
  }

  const page = document.documentElement;
  if (page.scrollWidth > page.clientWidth + 1) {
    say("page scrolls sideways", `${page.scrollWidth - page.clientWidth}px`);
  }
  return problems;
}
