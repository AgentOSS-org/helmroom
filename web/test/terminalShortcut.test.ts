import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  TERMINAL_SCREEN_ATTRIBUTE,
  decideTerminalToggle,
  isTerminalKeyTarget,
  isTerminalToggleChord,
  type ShortcutKey,
} from "../src/terminal/terminalShortcut";
import { installFakeDom } from "./helpers/fakeDom";

/** A key event with nothing held, changed by `over`. */
function key(over: Partial<ShortcutKey> = {}): ShortcutKey {
  return { ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, code: "", ...over };
}

/** Control with the key left of 1: the drawer's shortcut. */
const CHORD = key({ ctrlKey: true, code: "Backquote" });

/** Answers whether something else owns the keyboard, and counts how often it was asked. */
function owner(blocked: boolean) {
  let asked = 0;
  return {
    blocked: () => {
      asked += 1;
      return blocked;
    },
    get asked() {
      return asked;
    },
  };
}

/** Keys that are not the shortcut, by what a person would call them. */
const OTHER_KEYS: readonly (readonly [string, ShortcutKey])[] = [
  ["Ctrl+B", key({ ctrlKey: true, code: "KeyB" })],
  ["Cmd+B", key({ metaKey: true, code: "KeyB" })],
  ["Shift+B", key({ shiftKey: true, code: "KeyB" })],
  ["Alt+M", key({ altKey: true, code: "KeyM" })],
  ["Alt+B", key({ altKey: true, code: "KeyB" })],
  ["Alt+P", key({ altKey: true, code: "KeyP" })],
  ["Escape", key({ code: "Escape" })],
  ["Enter", key({ code: "Enter" })],
  ["Ctrl+C", key({ ctrlKey: true, code: "KeyC" })],
  ["a backquote typed on its own", key({ code: "Backquote" })],
  ["Shift+` for a tilde", key({ shiftKey: true, code: "Backquote" })],
  ["Ctrl+Shift+`", key({ ctrlKey: true, shiftKey: true, code: "Backquote" })],
  ["Ctrl+Alt+`", key({ ctrlKey: true, altKey: true, code: "Backquote" })],
  ["Cmd+`", key({ metaKey: true, code: "Backquote" })],
  ["Ctrl+Cmd+`", key({ ctrlKey: true, metaKey: true, code: "Backquote" })],
  ["Alt+`", key({ altKey: true, code: "Backquote" })],
  ["Ctrl+1", key({ ctrlKey: true, code: "Digit1" })],
  ["Ctrl alone", key({ ctrlKey: true, code: "ControlLeft" })],
];

describe("the drawer's shortcut", () => {
  it("is Control with the key left of 1", () => {
    assert.equal(isTerminalToggleChord(CHORD), true);
  });

  it("is not that key with any other modifier, or without Control", () => {
    for (const [name, e] of OTHER_KEYS) {
      assert.equal(isTerminalToggleChord(e), false, name);
    }
  });

  it("goes by where the key sits, not by what the layout prints on it", () => {
    // on a French keyboard the key left of 1 prints a superscript two, and backquote sits elsewhere
    const french = { ...key({ ctrlKey: true, code: "Backquote" }), key: "²" };
    const frenchBackquote = { ...key({ ctrlKey: true, altKey: true, code: "Digit7" }), key: "`" };
    assert.equal(isTerminalToggleChord(french), true);
    assert.equal(isTerminalToggleChord(frenchBackquote), false);
  });

  it("is not a character typed with AltGr, which some systems report as Control", () => {
    const altGr = key({ ctrlKey: true, code: "Backquote", getModifierState: (name) => name === "AltGraph" });
    assert.equal(isTerminalToggleChord(altGr), false);
    const plain = key({ ctrlKey: true, code: "Backquote", getModifierState: () => false });
    assert.equal(isTerminalToggleChord(plain), true);
  });
});

describe("deciding what a key does to the drawer", () => {
  it("toggles on the shortcut", () => {
    const keyboard = owner(false);
    assert.equal(decideTerminalToggle(CHORD, keyboard.blocked), "toggle");
    assert.equal(keyboard.asked, 1);
  });

  it("toggles on the shortcut when the event says plainly that it is neither held nor composed", () => {
    const e = key({ ctrlKey: true, code: "Backquote", repeat: false, isComposing: false, keyCode: 192 });
    assert.equal(decideTerminalToggle(e, () => false), "toggle");
  });

  it("passes every other key on, and does not even ask who owns the keyboard", () => {
    for (const [name, e] of OTHER_KEYS) {
      const keyboard = owner(false);
      assert.equal(decideTerminalToggle(e, keyboard.blocked), "pass", name);
      assert.equal(keyboard.asked, 0, `${name} asked who owns the keyboard`);
    }
  });

  it("passes other keys on even while they repeat", () => {
    const keyboard = owner(false);
    assert.equal(decideTerminalToggle(key({ ctrlKey: true, code: "KeyB", repeat: true }), keyboard.blocked), "pass");
    assert.equal(decideTerminalToggle(key({ code: "Escape", repeat: true }), keyboard.blocked), "pass");
    assert.equal(keyboard.asked, 0);
  });

  it("swallows the shortcut held down, so the drawer does not flicker and the shell gets no stray key", () => {
    assert.equal(decideTerminalToggle({ ...CHORD, repeat: true }, () => false), "swallow");
  });

  it("toggles once for one press however long the key is held", () => {
    const presses = [CHORD, { ...CHORD, repeat: true }, { ...CHORD, repeat: true }, { ...CHORD, repeat: true }];
    const decisions = presses.map((e) => decideTerminalToggle(e, () => false));
    assert.deepEqual(decisions, ["toggle", "swallow", "swallow", "swallow"]);
  });

  it("leaves the key to an input method that is composing", () => {
    const keyboard = owner(false);
    assert.equal(decideTerminalToggle({ ...CHORD, isComposing: true }, keyboard.blocked), "pass");
    assert.equal(decideTerminalToggle({ ...CHORD, isComposing: true, repeat: true }, keyboard.blocked), "pass");
    assert.equal(keyboard.asked, 0);
  });

  it("leaves the key to an input method that reports it as key code 229", () => {
    const keyboard = owner(false);
    assert.equal(decideTerminalToggle({ ...CHORD, keyCode: 229 }, keyboard.blocked), "pass");
    assert.equal(keyboard.asked, 0);
  });

  it("does nothing while a dialog owns the keyboard", () => {
    const keyboard = owner(true);
    assert.equal(decideTerminalToggle(CHORD, keyboard.blocked), "pass");
    assert.equal(keyboard.asked, 1);
  });

  it("does nothing for the shortcut held down under a dialog", () => {
    assert.equal(decideTerminalToggle({ ...CHORD, repeat: true }, () => true), "pass");
  });

  it("asks who owns the keyboard afresh for each press", () => {
    let open = true;
    const blocked = () => open;
    assert.equal(decideTerminalToggle(CHORD, blocked), "pass");
    open = false;
    assert.equal(decideTerminalToggle(CHORD, blocked), "toggle");
  });
});

describe("telling whether a key was pressed in the terminal", () => {
  it("marks the terminal screen with its own attribute", () => {
    assert.equal(TERMINAL_SCREEN_ATTRIBUTE, "data-terminal-screen");
  });

  it("is true for the screen and for anything inside it", () => {
    const { document } = installFakeDom();
    const screen = document.body.appendChild(document.createElement("div"));
    screen.setAttribute(TERMINAL_SCREEN_ATTRIBUTE, "");
    // the emulator reads keys through a hidden text box a few levels down
    const emulator = screen.appendChild(document.createElement("div"));
    const helper = emulator.appendChild(document.createElement("div")).appendChild(document.createElement("textarea"));
    assert.equal(isTerminalKeyTarget(screen), true);
    assert.equal(isTerminalKeyTarget(emulator), true);
    assert.equal(isTerminalKeyTarget(helper), true);
  });

  it("is false for the chat's message box and the rest of the page", () => {
    const { document } = installFakeDom();
    const screen = document.body.appendChild(document.createElement("div"));
    screen.setAttribute(TERMINAL_SCREEN_ATTRIBUTE, "");
    const composer = document.body.appendChild(document.createElement("div")).appendChild(document.createElement("textarea"));
    assert.equal(isTerminalKeyTarget(composer), false);
    assert.equal(isTerminalKeyTarget(document.body), false);
    assert.equal(isTerminalKeyTarget(document.documentElement), false);
  });

  it("is false for the rest of the drawer: its tabs, its buttons and its launch card", () => {
    const { document } = installFakeDom();
    const drawer = document.body.appendChild(document.createElement("div"));
    const tab = drawer.appendChild(document.createElement("button"));
    const view = drawer.appendChild(document.createElement("div"));
    const screen = view.appendChild(document.createElement("div"));
    screen.setAttribute(TERMINAL_SCREEN_ATTRIBUTE, "");
    assert.equal(isTerminalKeyTarget(tab), false);
    assert.equal(isTerminalKeyTarget(view), false);
    assert.equal(isTerminalKeyTarget(drawer), false);
  });

  it("is false for a screen that comes after the element, not around it", () => {
    const { document } = installFakeDom();
    const before = document.body.appendChild(document.createElement("textarea"));
    const screen = document.body.appendChild(document.createElement("div"));
    screen.setAttribute(TERMINAL_SCREEN_ATTRIBUTE, "");
    assert.equal(isTerminalKeyTarget(before), false);
  });

  it("is false for a key event with no element to speak of", () => {
    const win = installFakeDom();
    for (const target of [null, undefined, "div", 7, true, {}, { closest: "no" }, win, win.document]) {
      assert.equal(isTerminalKeyTarget(target), false, String(target));
    }
  });

  it("stops being true once the element has left the screen", () => {
    const { document } = installFakeDom();
    const screen = document.body.appendChild(document.createElement("div"));
    screen.setAttribute(TERMINAL_SCREEN_ATTRIBUTE, "");
    const helper = screen.appendChild(document.createElement("textarea"));
    assert.equal(isTerminalKeyTarget(helper), true);
    screen.removeChild(helper);
    assert.equal(isTerminalKeyTarget(helper), false);
  });
});
