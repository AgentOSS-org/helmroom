import assert from "node:assert/strict";
import { beforeEach, describe, it } from "node:test";
import {
  ForwardFinder,
  classifyTableColumns,
  clearParsedMarkdownCache,
  estimateBlockHeight,
  getParsedMarkdown,
  parseBlocks,
  parseTableAlignments,
  parsedMarkdownCacheStats,
  planChunks,
  splitTableRow,
  visibleCellTextLength,
  type MdBlock,
} from "../src/lib/markdownBlocks";

function seededRandom(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return state / 0x1_0000_0000;
  };
}

/** Fails when `run` takes longer than a slow, busy machine would need for linear work. */
function assertFast(label: string, run: () => void, limitMs = 4000): void {
  const started = performance.now();
  run();
  const took = performance.now() - started;
  assert.ok(took < limitMs, `${label} took ${took.toFixed(0)} ms`);
}

const kinds = (blocks: readonly MdBlock[]): string[] => blocks.map((b) => b.kind);

describe("parseBlocks", () => {
  it("returns nothing for empty or blank input", () => {
    assert.deepEqual(parseBlocks(""), []);
    assert.deepEqual(parseBlocks("\n\n   \n\t\n"), []);
  });

  it("recognises every block kind in one document", () => {
    const doc = [
      "# Title",
      "",
      "A paragraph",
      "on two lines.",
      "",
      "- one",
      "- two",
      "",
      "1. first",
      "2) second",
      "",
      "> quoted",
      "> again",
      "",
      "```ts",
      "const a = 1;",
      "```",
      "",
      "---",
      "",
      "| Name | Value |",
      "|:-----|------:|",
      "| a    | 1     |",
      "| b    | 2     |",
    ].join("\n");
    const blocks = parseBlocks(doc);
    assert.deepEqual(kinds(blocks), ["heading", "para", "ul", "ol", "quote", "code", "hr", "table"]);
    assert.deepEqual(blocks[0], { kind: "heading", level: 1, text: "Title" });
    assert.deepEqual(blocks[1], { kind: "para", lines: ["A paragraph", "on two lines."] });
    assert.deepEqual(blocks[2], { kind: "ul", items: ["one", "two"] });
    assert.deepEqual(blocks[3], { kind: "ol", items: ["first", "second"] });
    assert.deepEqual(blocks[4], { kind: "quote", lines: ["quoted", "again"] });
    assert.deepEqual(blocks[5], { kind: "code", lang: "ts", code: "const a = 1;" });
    assert.deepEqual(blocks[7], {
      kind: "table",
      headers: ["Name", "Value"],
      alignments: ["left", "right"],
      rows: [
        ["a", "1"],
        ["b", "2"],
      ],
    });
  });

  it("treats Windows and old Mac line endings like plain newlines", () => {
    const expected = parseBlocks("# A\n\ntext\nmore\n\n- x\n- y");
    assert.deepEqual(parseBlocks("# A\r\n\r\ntext\r\nmore\r\n\r\n- x\r\n- y"), expected);
    assert.deepEqual(parseBlocks("# A\r\rtext\rmore\r\r- x\r- y"), expected);
  });

  it("keeps code verbatim, including Markdown-looking lines and blank lines", () => {
    const blocks = parseBlocks("```\n# not a heading\n\n- not a list\n| a | b |\n```\nafter");
    assert.deepEqual(blocks, [
      { kind: "code", lang: "", code: "# not a heading\n\n- not a list\n| a | b |" },
      { kind: "para", lines: ["after"] },
    ]);
  });

  it("closes a fence only with the same character and at least the same length", () => {
    const blocks = parseBlocks("````md\n```\ninner\n```\n~~~~\n````\nout");
    assert.deepEqual(blocks, [
      { kind: "code", lang: "md", code: "```\ninner\n```\n~~~~" },
      { kind: "para", lines: ["out"] },
    ]);
    const tilde = parseBlocks("~~~\n```\n~~~~~  \nout");
    assert.deepEqual(tilde, [
      { kind: "code", lang: "", code: "```" },
      { kind: "para", lines: ["out"] },
    ]);
  });

  it("runs an unclosed fence to the end of the message", () => {
    assert.deepEqual(parseBlocks("```js\nlet a;\n\nlet b;"), [
      { kind: "code", lang: "js", code: "let a;\n\nlet b;" },
    ]);
    assert.deepEqual(parseBlocks("```"), [{ kind: "code", lang: "", code: "" }]);
  });

  it("accepts a fence indented up to three spaces, with spaces around the language", () => {
    assert.deepEqual(parseBlocks("   ```  rust  \nfn main() {}\n   ```"), [
      { kind: "code", lang: "rust", code: "fn main() {}" },
    ]);
    assert.deepEqual(kinds(parseBlocks("    ```\ntext")), ["para"]);
    // a fence line cannot carry anything after the language
    assert.deepEqual(kinds(parseBlocks("```js title here\ntext")), ["para"]);
    assert.deepEqual(parseBlocks("```c++\nx\n```")[0], { kind: "code", lang: "c++", code: "x" });
    assert.deepEqual(parseBlocks("```objective-c\n```")[0], { kind: "code", lang: "objective-c", code: "" });
  });

  it("reads heading levels one to four and trims trailing spaces", () => {
    assert.deepEqual(parseBlocks("# One  \n## Two\n### Three\n#### Four\t"), [
      { kind: "heading", level: 1, text: "One" },
      { kind: "heading", level: 2, text: "Two" },
      { kind: "heading", level: 3, text: "Three" },
      { kind: "heading", level: 4, text: "Four" },
    ]);
    assert.deepEqual(kinds(parseBlocks("##### Five")), ["para"]);
    assert.deepEqual(kinds(parseBlocks("#NoSpace")), ["para"]);
    assert.deepEqual(parseBlocks("   ## Indented"), [{ kind: "heading", level: 2, text: "Indented" }]);
    assert.deepEqual(kinds(parseBlocks("    ## Too deep")), ["para"]);
  });

  it("keeps a heading made only of spaces as a single space", () => {
    const blocks = parseBlocks("#  \t ");
    assert.equal(blocks.length, 1);
    assert.equal(blocks[0]?.kind, "heading");
    assert.equal(blocks[0]?.kind === "heading" ? blocks[0].text.length : -1, 1);
  });

  it("reads rules of dashes, stars and underscores", () => {
    assert.deepEqual(kinds(parseBlocks("---\n***\n___\n  -----  ")), ["hr", "hr", "hr", "hr"]);
    assert.deepEqual(kinds(parseBlocks("--")), ["para"]);
    assert.deepEqual(kinds(parseBlocks("--- text")), ["para"]);
  });

  it("reads tables with and without outer pipes and with alignment colons", () => {
    const outer = parseBlocks("| a | b | c |\n| :--- | :---: | ---: |\n| 1 | 2 | 3 |");
    assert.deepEqual(outer[0], {
      kind: "table",
      headers: ["a", "b", "c"],
      alignments: ["left", "center", "right"],
      rows: [["1", "2", "3"]],
    });
    const bare = parseBlocks("a | b\n--- | ---\n1 | 2\n\nafter");
    assert.deepEqual(kinds(bare), ["table", "para"]);
    assert.deepEqual(bare[0]?.kind === "table" ? bare[0].rows : null, [["1", "2"]]);
  });

  it("does not take a lone dashed line for a table separator", () => {
    // one column of dashes under a line with a pipe is a rule, not a table
    assert.deepEqual(kinds(parseBlocks("a | b\n---")), ["para", "hr"]);
    // a separator cell needs at least three dashes
    assert.deepEqual(kinds(parseBlocks("a | b\n-- | --")), ["para"]);
    assert.deepEqual(kinds(parseBlocks("| a | b |\n| :-- | --: |\n| 1 | 2 |")), ["para"]);
  });

  it("ends a paragraph where another block starts", () => {
    assert.deepEqual(kinds(parseBlocks("text\n# Heading\nmore\n- item\ntail\n> quote\nend\n```\ncode\n```")), [
      "para",
      "heading",
      "para",
      "ul",
      "para",
      "quote",
      "para",
      "code",
    ]);
    assert.deepEqual(kinds(parseBlocks("intro\na | b\n--- | ---\n1 | 2")), ["para", "table"]);
  });

  it("always finishes and loses no text on random input", () => {
    const pieces = [
      "# ", "## ", "- ", "* ", "1. ", "2) ", "> ", "```", "~~~", "---", "***", "|", " | ", ":--", "--:",
      "text", "word ", "  ", "\t", "\n", "\n\n", "\r\n", "`", "**", "[", "](", ")", "😀", "é",
    ];
    for (let seed = 1; seed <= 300; seed += 1) {
      const random = seededRandom(seed);
      let doc = "";
      const count = 5 + Math.floor(random() * 120);
      for (let i = 0; i < count; i += 1) {
        doc += pieces[Math.floor(random() * pieces.length)];
      }
      const blocks = parseBlocks(doc);
      const visible = doc.replace(/[\s|:\-#>*`~.)\d]/g, "");
      const kept = JSON.stringify(blocks);
      for (const word of ["text", "word", "😀", "é"]) {
        if (visible.includes(word)) {
          assert.ok(kept.includes(word), `seed ${seed}: lost "${word}"`);
        }
      }
      for (const block of blocks) {
        assert.ok(estimateBlockHeight(block) > 0, `seed ${seed}: block without height`);
      }
    }
  });

  it("parses the same document the same way every time", () => {
    const doc = "# T\n\npara\n\n- a\n- b\n\n```\ncode\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |";
    assert.deepEqual(parseBlocks(doc), parseBlocks(doc));
  });

  it("stays fast on a megabyte of ordinary Markdown", () => {
    const section = "## Section\n\nSome text with `code` and **bold** words in it.\n\n- item one\n- item two\n\n```js\nconst x = 1;\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n";
    const doc = section.repeat(Math.ceil(1_048_576 / section.length));
    assertFast("1 MiB document", () => {
      const blocks = parseBlocks(doc);
      assert.ok(blocks.length > 10_000);
    });
  });

  it("stays fast on long lines built to make pattern matching backtrack", () => {
    const n = 200_000;
    const hostile: Record<string, string> = {
      "spaces then text": `${" ".repeat(n)}x`,
      "fence with a padded tail": `\`\`\`${" ".repeat(n)}lang ${" ".repeat(n)}!`,
      "fence of backticks": `${"`".repeat(n)} x y`,
      "heading of spaces": `#${" ".repeat(n)}`,
      "heading with trailing spaces": `# title${" ".repeat(n)}`,
      "dashes then text": `${"-".repeat(n)} x`,
      "stars then text": `${"*".repeat(n)} x`,
      "digits without a dot": "1".repeat(n),
      "pipes only": "|".repeat(n),
      "separator cells without end": `a | b\n${"--- | ".repeat(n / 6)}x`,
      "separator of spaces": `a | b\n${" ".repeat(n)}|${" ".repeat(n)}`,
      "separator of dashes": `a | b\n${"-".repeat(n)}`,
      "colons and dashes": `a | b\n${":-".repeat(n / 2)}`,
      "quote markers": `${"> ".repeat(n / 2)}`,
      "many blank lines": "\n".repeat(n),
      "many short table rows": `a | b\n--- | ---\n${"1 | 2\n".repeat(n / 6)}`,
      "many unclosed fences": "```\n".repeat(n / 4),
    };
    for (const [label, doc] of Object.entries(hostile)) {
      assertFast(label, () => {
        parseBlocks(doc);
      });
    }
  });
});

describe("table helpers", () => {
  it("splits a row on pipes and trims the cells", () => {
    assert.deepEqual(splitTableRow("| a |  b  | c |"), ["a", "b", "c"]);
    assert.deepEqual(splitTableRow("a | b"), ["a", "b"]);
    assert.deepEqual(splitTableRow("| a | | c |"), ["a", "", "c"]);
    assert.deepEqual(splitTableRow("||"), [""]);
  });

  it("reads column alignment from the separator row", () => {
    assert.deepEqual(parseTableAlignments("| --- | :--- | :---: | ---: |"), [
      "left",
      "left",
      "center",
      "right",
    ]);
  });

  it("measures the text a reader sees, not the Markdown around it", () => {
    assert.equal(visibleCellTextLength("**bold**"), 4);
    assert.equal(visibleCellTextLength("`code`"), 4);
    assert.equal(visibleCellTextLength("[label](https://example.com/a/very/long/link)"), 5);
    assert.equal(visibleCellTextLength("![alt](x.png)"), 3);
    assert.equal(visibleCellTextLength("  padded  "), 6);
  });

  it("does not scan a very long cell for links", () => {
    const cell = "[".repeat(50_000);
    assertFast("long cell", () => {
      assert.equal(visibleCellTextLength(cell), 50_000);
    }, 1000);
  });

  it("sorts columns into compact, medium and prose by their longest cell", () => {
    const kindsOf = classifyTableColumns(
      ["id", "name", "notes"],
      [
        ["1", "a".repeat(22), "short"],
        ["2", "b".repeat(23), "c".repeat(48)],
        ["3"],
      ],
    );
    assert.deepEqual(kindsOf, ["compact", "medium", "prose"]);
    assert.deepEqual(classifyTableColumns(["x".repeat(47)], []), ["medium"]);
  });
});

describe("ForwardFinder", () => {
  it("answers like String.indexOf for any needle and start", () => {
    for (let seed = 1; seed <= 50; seed += 1) {
      const random = seededRandom(seed);
      const alphabet = ["a", "b", "`", "*", "[", "]", "(", ")", "~", " "];
      let text = "";
      const length = Math.floor(random() * 400);
      for (let i = 0; i < length; i += 1) {
        text += alphabet[Math.floor(random() * alphabet.length)];
      }
      const finder = new ForwardFinder(text);
      const needles = ["`", "**", "~~", "]", ")", "*", "ab", "``", "zz", ""];
      let from = 0;
      for (let step = 0; step < 300; step += 1) {
        const needle = needles[Math.floor(random() * needles.length)]!;
        const roll = random();
        if (roll < 0.6) {
          from += Math.floor(random() * 6);
        } else if (roll < 0.9) {
          from = Math.floor(random() * (text.length + 5)) - 2;
        }
        assert.equal(
          finder.indexOf(needle, from),
          text.indexOf(needle, Math.max(0, from)),
          `seed ${seed}: needle ${JSON.stringify(needle)} from ${from}`,
        );
      }
    }
  });

  it("does not rescan the text when a needle is missing", () => {
    // every backtick here is an opener without a closer, the worst case for a scanner that looks ahead
    const text = "` ".repeat(400_000);
    const finder = new ForwardFinder(text);
    assertFast("400k lookups for a missing closer", () => {
      for (let at = 0; at < text.length; at += 2) {
        assert.equal(finder.indexOf("```", at + 1), -1);
      }
    });
  });

  it("does not rescan the text between a start and a far answer", () => {
    const text = `${"x".repeat(500_000)}]`;
    const finder = new ForwardFinder(text);
    assertFast("500k lookups for one far closer", () => {
      for (let at = 0; at < 500_000; at += 1) {
        assert.equal(finder.indexOf("]", at), 500_000);
      }
    });
  });
});

describe("planChunks", () => {
  const para = (chars: number): MdBlock => ({ kind: "para", lines: ["x".repeat(chars)] });

  it("leaves a short body in one piece", () => {
    assert.deepEqual(planChunks([]), []);
    assert.deepEqual(planChunks([para(100)]), []);
    assert.deepEqual(planChunks(Array.from({ length: 20 }, () => para(200))), []);
  });

  it("never splits a body that is a single block, however long", () => {
    assert.deepEqual(planChunks([para(2_000_000)]), []);
  });

  it("covers every block exactly once, in order", () => {
    for (let seed = 1; seed <= 40; seed += 1) {
      const random = seededRandom(seed);
      const blocks: MdBlock[] = [];
      const count = 2 + Math.floor(random() * 900);
      for (let i = 0; i < count; i += 1) {
        const roll = random();
        if (roll < 0.5) {
          blocks.push(para(Math.floor(random() * 3000)));
        } else if (roll < 0.7) {
          blocks.push({ kind: "code", lang: "", code: "line\n".repeat(Math.floor(random() * 400)) });
        } else if (roll < 0.85) {
          blocks.push({ kind: "ul", items: Array.from({ length: 1 + Math.floor(random() * 30) }, () => "item") });
        } else if (roll < 0.95) {
          blocks.push({ kind: "heading", level: 2, text: "h" });
        } else {
          blocks.push({ kind: "hr" });
        }
      }
      const maxBlocksPerChunk = 1 + Math.floor(random() * 80);
      const chunks = planChunks(blocks, { maxBlocksPerChunk });
      if (chunks.length === 0) {
        continue;
      }
      assert.ok(chunks.length > 1, `seed ${seed}: a single chunk is pointless`);
      let expectedStart = 0;
      for (const chunk of chunks) {
        assert.equal(chunk.start, expectedStart, `seed ${seed}: gap or overlap`);
        assert.ok(chunk.end > chunk.start, `seed ${seed}: empty chunk`);
        assert.ok(chunk.end - chunk.start <= maxBlocksPerChunk, `seed ${seed}: chunk too long`);
        assert.ok(chunk.estimatedHeightPx > 0, `seed ${seed}: chunk without height`);
        expectedStart = chunk.end;
      }
      assert.equal(expectedStart, blocks.length, `seed ${seed}: blocks left out`);
    }
  });

  it("follows the size options it is given", () => {
    const blocks = Array.from({ length: 100 }, () => para(960));
    // each block is about ten lines, 210 px plus the gap
    const chunks = planChunks(blocks, { minTotalHeightPx: 0, targetChunkHeightPx: 1000, maxBlocksPerChunk: 1000 });
    assert.equal(chunks.length, 20);
    assert.ok(chunks.every((c) => c.end - c.start === 5));
    assert.deepEqual(planChunks(blocks, { minTotalHeightPx: 1_000_000 }), []);
    assert.equal(planChunks(blocks, { minTotalHeightPx: 0, maxBlocksPerChunk: 1 }).length, 100);
  });
});

describe("getParsedMarkdown", () => {
  const big = (tag: string, chars = 8000): string => `# ${tag}\n\n${"word ".repeat(chars / 5)}`;

  beforeEach(() => {
    clearParsedMarkdownCache();
  });

  it("parses a short body fresh each time and does not remember it", () => {
    const a = getParsedMarkdown("# hi\n\ntext");
    const b = getParsedMarkdown("# hi\n\ntext");
    assert.deepEqual(a.blocks, b.blocks);
    assert.notEqual(a.id, b.id);
    assert.deepEqual(parsedMarkdownCacheStats(), { entries: 0, chars: 0 });
  });

  it("returns the remembered result for a large body", () => {
    const text = big("a");
    const first = getParsedMarkdown(text);
    // a second string with the same content, as a refetch from the daemon would produce
    const again = getParsedMarkdown(`${text.slice(0, 100)}${text.slice(100)}`);
    assert.equal(again, first);
    assert.deepEqual(parsedMarkdownCacheStats(), { entries: 1, chars: text.length });
  });

  it("gives different bodies different ids", () => {
    const a = getParsedMarkdown(big("a"));
    const b = getParsedMarkdown(big("b"));
    assert.notEqual(a.id, b.id);
    assert.deepEqual(a.blocks[0], { kind: "heading", level: 1, text: "a" });
    assert.deepEqual(b.blocks[0], { kind: "heading", level: 1, text: "b" });
  });

  it("plans chunks for a long body and none for a short one", () => {
    const long = getParsedMarkdown("para line\n\n".repeat(5000));
    assert.ok(long.chunks.length > 1);
    assert.equal(long.chunks[long.chunks.length - 1]?.end, long.blocks.length);
    assert.deepEqual(getParsedMarkdown("short").chunks, []);
  });

  it("forgets the least recently used body once it holds too many", () => {
    const texts = Array.from({ length: 60 }, (_, i) => big(`doc-${i}`));
    const first = getParsedMarkdown(texts[0]!);
    for (let i = 1; i < 48; i += 1) {
      getParsedMarkdown(texts[i]!);
    }
    // using the oldest again keeps it; the next oldest is dropped instead
    assert.equal(getParsedMarkdown(texts[0]!), first);
    const second = getParsedMarkdown(texts[1]!);
    for (let i = 48; i < 60; i += 1) {
      getParsedMarkdown(texts[i]!);
    }
    assert.equal(parsedMarkdownCacheStats().entries, 48);
    // the two bodies that were used again are still remembered
    assert.equal(getParsedMarkdown(texts[0]!), first);
    assert.equal(getParsedMarkdown(texts[1]!), second);
    // a body that was not used again has been dropped and is parsed anew
    const third = getParsedMarkdown(texts[2]!);
    assert.ok(third.id > second.id);
    assert.equal(parsedMarkdownCacheStats().entries, 48);
  });

  it("keeps its memory bounded by total size, not only by count", () => {
    const mib = 1_048_576;
    for (let i = 0; i < 40; i += 1) {
      getParsedMarkdown(`${i}\n\n${"x".repeat(mib / 8)}`);
    }
    const stats = parsedMarkdownCacheStats();
    assert.ok(stats.chars <= 2 * mib, `holds ${stats.chars} characters`);
    assert.ok(stats.entries >= 14 && stats.entries <= 16, `holds ${stats.entries} bodies`);
  });

  it("does not remember a body larger than its whole budget", () => {
    const huge = `# huge\n\n${"x".repeat(3 * 1_048_576)}`;
    const a = getParsedMarkdown(huge);
    assert.equal(a.blocks.length, 2);
    assert.deepEqual(parsedMarkdownCacheStats(), { entries: 0, chars: 0 });
  });

  it("tracks its size exactly as bodies come and go", () => {
    const texts = Array.from({ length: 70 }, (_, i) => big(`size-${i}`, 5000 + i * 10));
    for (const text of texts) {
      getParsedMarkdown(text);
    }
    const kept = texts.slice(-48);
    assert.deepEqual(parsedMarkdownCacheStats(), {
      entries: 48,
      chars: kept.reduce((sum, t) => sum + t.length, 0),
    });
    clearParsedMarkdownCache();
    assert.deepEqual(parsedMarkdownCacheStats(), { entries: 0, chars: 0 });
  });
});
