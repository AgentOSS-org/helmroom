import assert from "node:assert/strict";
import loose, { strictEqual as namedStrictEqual } from "node:assert";
import { readFileSync } from "node:fs";
import { describe, it } from "node:test";
import { installFakeDom } from "./helpers/fakeDom";
import type { FakeElement } from "./helpers/fakeDom";

// why: React looks at the document once, as it loads, so the test document has to be in place first
const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");

/** The mark `short-assert.mjs` leaves on `assert` once its checks are in place. */
const GUARD = Symbol.for("helmroom.test.short-assert");
const guarded = Reflect.get(assert, GUARD) === true && Reflect.get(loose, GUARD) === true;

/** Set once a failed comparison has been seen, in this run, to leave the values it was handed unread. */
let shownToLeaveValuesUnread = false;

/** Runs a comparison that is meant to fail, and returns what it threw. */
function failureOf(check: () => void): assert.AssertionError {
  // why: without the guard, a failing comparison of page elements is the very thing that takes all the memory
  // of the machine, so nothing here is compared until the guard is known to be in place
  assert.ok(guarded, "web/test/short-assert.mjs is loaded (run the tests with `npm test`)");
  try {
    check();
  } catch (error) {
    assert.ok(error instanceof assert.AssertionError, "the comparison failed as a failed check");
    return error;
  }
  return assert.fail("the comparison did not fail");
}

/** A small record that counts how often its content is read. Printing a value reads it; naming it does not. */
function countingRecord(): { readonly value: object; readonly reads: () => number } {
  let reads = 0;
  const value = Object.defineProperty({ plain: 1 }, "inside", {
    enumerable: true,
    get: () => {
      reads += 1;
      return 1;
    },
  });
  return { value, reads: () => reads };
}

/** Draws two buttons with React, and hands them back with a way to take them off the page again. */
async function drawTwoButtons(): Promise<{
  readonly first: FakeElement;
  readonly second: FakeElement;
  readonly remove: () => Promise<void>;
}> {
  const host = win.document.body.appendChild(win.document.createElement("div"));
  const root = createRoot(host as unknown as Element);
  await act(async () => {
    root.render(
      createElement(
        "section",
        { id: "pair" },
        createElement("button", { id: "first", className: "pill is-on" }, "One"),
        createElement("button", { className: "pill" }, "Two"),
      ),
    );
  });
  const [first, second] = host.querySelectorAll("button");
  assert.ok(first && second, "both buttons are on the page");
  return {
    first,
    second,
    remove: async () => {
      await act(async () => {
        root.unmount();
      });
      host.remove();
    },
  };
}

describe("a failed comparison of objects in the tests", () => {
  it("is guarded by a file the test command loads before any test", () => {
    const manifest = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8")) as {
      readonly scripts: Record<string, string>;
    };
    assert.match(
      manifest.scripts.test ?? "",
      /--import \.\/test\/resolve-ts\.mjs --import \.\/test\/short-assert\.mjs --test /,
    );
    assert.ok(guarded, "the guard is in place in this run");
  });

  it("says so in one line and never reads the values it was handed", () => {
    const first = countingRecord();
    const second = countingRecord();
    const failures = [
      failureOf(() => assert.equal(first.value, second.value)),
      failureOf(() => assert.strictEqual(first.value, second.value)),
      failureOf(() => assert.equal(first.value, null)),
      failureOf(() => assert.notEqual(first.value, first.value)),
      failureOf(() => assert.notStrictEqual(first.value, first.value)),
      failureOf(() => loose.equal(first.value, second.value)),
      failureOf(() => loose.notEqual(first.value, first.value)),
      failureOf(() => loose.strictEqual(first.value, second.value)),
    ];
    assert.deepEqual(
      failures.map((failure) => failure.message),
      [
        "Expected values to be strictly equal: [Object] !== [Object], two different objects",
        "Expected values to be strictly equal: [Object] !== [Object], two different objects",
        "Expected values to be strictly equal: [Object] !== null",
        "Expected values to be strictly unequal: [Object] === [Object]",
        "Expected values to be strictly unequal: [Object] === [Object]",
        "Expected values to be loosely equal: [Object] != [Object], two different objects",
        "Expected values to be loosely unequal: [Object] == [Object]",
        "Expected values to be strictly equal: [Object] !== [Object], two different objects",
      ],
    );
    assert.deepEqual(
      failures.map((failure) => failure.operator),
      ["strictEqual", "strictEqual", "strictEqual", "notStrictEqual", "notStrictEqual", "==", "!=", "strictEqual"],
    );
    for (const failure of failures) {
      assert.equal(failure.generatedMessage, true);
      // why: the error carries a name for each value and not the value, so nothing that reports the error can
      // print the value either
      assert.equal(typeof failure.actual, "string");
      assert.equal(typeof failure.expected, "string");
    }
    assert.equal(first.reads() + second.reads(), 0, "no value was read");
    shownToLeaveValuesUnread = true;
  });

  it("leaves deep comparisons to Node, which still prints what it is handed", () => {
    const record = countingRecord();
    assert.throws(() => assert.deepEqual(record.value, {}), assert.AssertionError);
    // why: this is also what shows that the count above notices printing at all
    assert.ok(record.reads() > 0, "the deep comparison read the record to print it");
  });

  it("names a page element by its tag, id and classes", async () => {
    // why: real elements are compared only after the guard was seen to leave values unread, in this very run
    assert.ok(shownToLeaveValuesUnread, "the check before this one has passed");
    const page = await drawTwoButtons();
    try {
      // why: this is what makes an element costly to print: React's record of the whole page hangs on it
      assert.ok(
        Object.keys(page.first).some((key) => key.startsWith("__reactFiber")),
        "React's record is on the element",
      );
      const differ = failureOf(() => assert.equal(page.first, page.second));
      assert.equal(
        differ.message,
        "Expected values to be strictly equal: <button#first.pill.is-on> !== <button.pill>",
      );
      assert.equal(differ.actual, "<button#first.pill.is-on>");
      assert.equal(differ.expected, "<button.pill>");
      assert.equal(
        failureOf(() => assert.equal(page.first.parentNode, null)).message,
        "Expected values to be strictly equal: <section#pair> !== null",
      );
      assert.equal(
        failureOf(() => assert.notEqual(page.second, page.second)).message,
        "Expected values to be strictly unequal: <button.pill> === <button.pill>",
      );
      page.second.focus();
      assert.equal(
        failureOf(() => assert.equal(win.document.activeElement, page.first, "the keyboard is on One")).message,
        "the keyboard is on One (<button.pill> !== <button#first.pill.is-on>)",
      );
    } finally {
      await page.remove();
    }
  });

  it("keeps the words a check brings, and throws an error handed in as it is", () => {
    const first = countingRecord();
    const second = countingRecord();
    const worded = failureOf(() => assert.equal(first.value, second.value, "the same record comes back"));
    assert.equal(worded.message, "the same record comes back ([Object] !== [Object], two different objects)");
    assert.equal(worded.generatedMessage, false);
    const own = new RangeError("an error of the test's own");
    assert.throws(
      () => assert.equal(first.value, second.value, own),
      (thrown) => thrown === own,
    );
    assert.equal(first.reads() + second.reads(), 0, "no value was read");
  });

  it("passes and refuses what Node's own checks pass and refuse", () => {
    const record = countingRecord();
    const other = countingRecord();
    assert.equal(record.value, record.value);
    assert.strictEqual(record.value, record.value);
    assert.notEqual(record.value, other.value);
    assert.notStrictEqual(record.value, null);
    loose.equal(record.value, record.value);
    loose.notEqual(record.value, other.value);
    // why: plain `node:assert` compares with `==`, which first turns an object into a plain value
    const boxed: unknown = Object("a");
    loose.equal(boxed, "a");
    loose.equal([1], 1);
    assert.notEqual(boxed, "a");
    assert.equal(
      failureOf(() => loose.notEqual(boxed, "a")).message,
      'Expected values to be loosely unequal: [String] == "a"',
    );
    assert.equal(
      failureOf(() => assert.equal(boxed, "a")).message,
      'Expected values to be strictly equal: [String] !== "a"',
    );
    assert.equal(
      failureOf(() => assert.equal([1, 2, 3], "x".repeat(200))).message,
      `Expected values to be strictly equal: [Array(3)] !== "${"x".repeat(80)}…"`,
    );
    assert.equal(record.reads() + other.reads(), 0, "no value was read");
  });

  it("leaves a comparison of plain values to Node, message and trace", () => {
    const plain = failureOf(() => assert.equal(1, 2));
    assert.ok(plain.message.includes("\n") && plain.message.includes("1 !== 2"), "Node wrote the message");
    assert.equal(plain.actual, 1);
    assert.equal(plain.expected, 2);
    assert.equal(plain.generatedMessage, true);
    const trace = String(plain.stack).split("\n");
    assert.match(trace[0] ?? "", /^AssertionError \[ERR_ASSERTION\]: /);
    const firstCall = trace.find((line) => line.trim().startsWith("at ")) ?? "";
    assert.match(firstCall, /shortAssert\.test\.ts/, "the trace starts at the test, not inside the guard");
    // why: a call with one value is a mistake Node reports itself, whatever the value is
    assert.throws(
      () => Reflect.apply(assert.equal, undefined, [countingRecord().value]),
      (thrown) => thrown instanceof TypeError && Reflect.get(thrown, "code") === "ERR_MISSING_ARGS",
    );
  });

  it("covers the checks however a test reaches them", (t) => {
    assert.ok(namedStrictEqual === loose.strictEqual, "a check imported by name is the guarded one");
    assert.ok(
      assert.equal === assert.strictEqual && assert.notEqual === assert.notStrictEqual,
      "strict mode keeps its two short names for the strict checks",
    );
    const first = countingRecord();
    const second = countingRecord();
    const throughContext = failureOf(() => t.assert.strictEqual(first.value, second.value));
    assert.equal(
      throughContext.message,
      "Expected values to be strictly equal: [Object] !== [Object], two different objects",
    );
    assert.equal(first.reads() + second.reads(), 0, "no value was read");
  });
});
