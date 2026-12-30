// why: when `assert.equal` fails, Node builds the message by printing both values in full, however large, and it
// does so even when the check brings a message of its own. A page element in these tests carries the whole
// page and React's own records with it, so one failing check on an element took gigabytes of memory before it
// said anything. Here a failed comparison of anything but plain values says so in one line, and the values
// themselves never reach the error.
//
// Deep comparisons (`deepEqual` and its kin) are left to Node: they compare records and lists, and the printed
// difference is what makes such a failure readable. So never hand them a page element, or a list of elements.
import assert from "node:assert";
import { syncBuiltinESMExports } from "node:module";

/** Set on `assert` once the checks below are in place, so loading this file twice changes nothing. */
const INSTALLED = Symbol.for("helmroom.test.short-assert");

/** The most characters one value's name takes in a message. */
const NAME_MAX = 80;

/** What each check asks for, and how its failure reads. `relation` is the one that held instead. */
const CHECKS = {
  strictEqual: {
    operator: "strictEqual",
    sentence: "Expected values to be strictly equal",
    relation: "!==",
    passes: (actual, expected) => Object.is(actual, expected),
  },
  notStrictEqual: {
    operator: "notStrictEqual",
    sentence: "Expected values to be strictly unequal",
    relation: "===",
    passes: (actual, expected) => !Object.is(actual, expected),
  },
  // why: the two checks below are the loose ones of plain `node:assert`, and `==` is what they have always meant
  equal: {
    operator: "==",
    sentence: "Expected values to be loosely equal",
    relation: "!=",
    passes: (actual, expected) => actual == expected,
  },
  notEqual: {
    operator: "!=",
    sentence: "Expected values to be loosely unequal",
    relation: "==",
    passes: (actual, expected) => actual != expected,
  },
};

/** True for anything that is not a plain value: an object, a list, a function. */
function isObject(value) {
  return (typeof value === "object" && value !== null) || typeof value === "function";
}

function clip(text) {
  return text.length > NAME_MAX ? `${text.slice(0, NAME_MAX)}…` : text;
}

/** One named property as text, or "" when it is missing or is not text. */
function textOf(value, key) {
  const found = value[key];
  return typeof found === "string" ? found : "";
}

/** A few words that name an object: what it is, never what it holds. */
function nameOfObject(value) {
  if (typeof value === "function") {
    return `[Function ${textOf(value, "name") || "(anonymous)"}]`;
  }
  const tag = textOf(value, "localName") || textOf(value, "nodeName");
  if (tag !== "") {
    const id = textOf(value, "id");
    const classes = textOf(value, "className").split(/\s+/).filter(Boolean);
    return `<${[`${tag}${id === "" ? "" : `#${id}`}`, ...classes].join(".")}>`;
  }
  if (Array.isArray(value)) {
    return `[Array(${value.length})]`;
  }
  const kind = Object.getPrototypeOf(value)?.constructor?.name;
  return `[${typeof kind === "string" && kind !== "" ? kind : "Object"}]`;
}

/** A few words that name a value, for a failed check to print. */
function nameOf(value) {
  if (typeof value === "string") {
    return JSON.stringify(clip(value));
  }
  if (!isObject(value)) {
    return typeof value === "bigint" ? `${value}n` : String(value);
  }
  try {
    return clip(nameOfObject(value));
  } catch {
    // why: an object may refuse to be read at all, and a failed check still has to be reported
    return "[Object]";
  }
}

/** Starts an error's trace at the test again, with the error code in its first line, as Node itself writes it. */
function startTraceAt(error, check) {
  error.name = "AssertionError [ERR_ASSERTION]";
  Error.captureStackTrace(error, check);
  void error.stack;
  error.name = "AssertionError";
}

/** Wraps one check: plain values go to Node's own check unchanged, anything else is compared here. */
function guard(original, kind) {
  const rule = CHECKS[kind];
  // why: written as a method so the function keeps the name of the check, which is what a trace shows
  const check = {
    [kind](...args) {
      const [actual, expected, message] = args;
      if (args.length < 2 || !(isObject(actual) || isObject(expected))) {
        try {
          return original(...args);
        } catch (error) {
          // why: Node cuts the trace below its own check, which now sits one call deeper than the test
          if (error instanceof assert.AssertionError && error !== message) {
            startTraceAt(error, check);
          }
          throw error;
        }
      }
      if (rule.passes(actual, expected)) {
        return undefined;
      }
      if (message instanceof Error) {
        throw message;
      }
      const actualName = nameOf(actual);
      const expectedName = nameOf(expected);
      const alike = actualName === expectedName && rule.relation.startsWith("!");
      const shown = `${actualName} ${rule.relation} ${expectedName}${alike ? ", two different objects" : ""}`;
      // why: built without the values and the operator, because given either Node prints the values after all
      const error = new assert.AssertionError({
        message: message === undefined ? `${rule.sentence}: ${shown}` : `${String(message)} (${shown})`,
        stackStartFn: check,
      });
      error.generatedMessage = message === undefined;
      error.actual = actualName;
      error.expected = expectedName;
      error.operator = rule.operator;
      throw error;
    },
  }[kind];
  return check;
}

if (assert[INSTALLED] !== true) {
  const strictEqual = guard(assert.strictEqual, "strictEqual");
  const notStrictEqual = guard(assert.notStrictEqual, "notStrictEqual");
  assert.equal = guard(assert.equal, "equal");
  assert.notEqual = guard(assert.notEqual, "notEqual");
  for (const target of [assert, assert.strict]) {
    target.strictEqual = strictEqual;
    target.notStrictEqual = notStrictEqual;
    target[INSTALLED] = true;
  }
  // why: in `node:assert/strict`, `equal` and `notEqual` are the strict checks under their shorter names
  assert.strict.equal = strictEqual;
  assert.strict.notEqual = notStrictEqual;
  // why: `import { strictEqual } from "node:assert"` stays bound to the functions Node started with until told
  syncBuiltinESMExports();
}
