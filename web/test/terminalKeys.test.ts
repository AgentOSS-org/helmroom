import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { MAX_QUEUED_INPUT_BYTES } from "../src/terminal/terminalController";
import {
  FALLBACK_CELL,
  classifyTerminalKey,
  estimateGrid,
  exitLabel,
  exitedCleanly,
  isMacPlatform,
  reviewPaste,
  shellName,
  shortenPath,
  tabLabel,
  wasStopped,
  type TerminalKey,
} from "../src/terminal/terminalKeys";

/** A key event with nothing held, changed by `over`. */
function key(over: Partial<TerminalKey> = {}): TerminalKey {
  return { ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, code: "", key: "", ...over };
}

const LINUX = false;
const MAC = true;

const ESC = "\u001b";

/** The parts of a paste review these tests pin down. A review may say more. */
function reviewed(raw: string) {
  const { text, lines, bytes, removed, needsConfirm } = reviewPaste(raw);
  return { text, lines, bytes, removed, needsConfirm };
}

describe("a key pressed in the terminal on Linux or Windows", () => {
  it("copies with Ctrl+Shift+C and pastes with Ctrl+Shift+V", () => {
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, shiftKey: true, key: "C", code: "KeyC" }), LINUX), "copy");
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, shiftKey: true, key: "V", code: "KeyV" }), LINUX), "paste");
  });

  it("copies and pastes whichever case the letter arrives in", () => {
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, shiftKey: true, key: "c", code: "KeyC" }), LINUX), "copy");
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, shiftKey: true, key: "v", code: "KeyV" }), LINUX), "paste");
  });

  it("never copies on plain Ctrl+C, which interrupts the running program", () => {
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, key: "c", code: "KeyC" }), LINUX), "shell");
    // Caps Lock on: the letter arrives as a capital with Shift not held
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, key: "C", code: "KeyC" }), LINUX), "shell");
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, key: "c", code: "KeyC", repeat: true }), LINUX), "shell");
  });

  it("types plain Ctrl+V into the shell", () => {
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, key: "v", code: "KeyV" }), LINUX), "shell");
  });

  it("leaves Ctrl+Shift with any other letter to the shell", () => {
    for (const [letter, code] of [["X", "KeyX"], ["A", "KeyA"], ["B", "KeyB"], ["Z", "KeyZ"]] as const) {
      assert.equal(classifyTerminalKey(key({ ctrlKey: true, shiftKey: true, key: letter, code }), LINUX), "shell", letter);
    }
  });

  it("does not take C or V with Alt or the Windows key added", () => {
    const base = { ctrlKey: true, shiftKey: true, key: "C", code: "KeyC" };
    assert.equal(classifyTerminalKey(key({ ...base, altKey: true }), LINUX), "shell");
    assert.equal(classifyTerminalKey(key({ ...base, metaKey: true }), LINUX), "shell");
    assert.equal(classifyTerminalKey(key({ metaKey: true, key: "c", code: "KeyC" }), LINUX), "shell");
    assert.equal(classifyTerminalKey(key({ metaKey: true, key: "v", code: "KeyV" }), LINUX), "shell");
    assert.equal(classifyTerminalKey(key({ shiftKey: true, key: "C", code: "KeyC" }), LINUX), "shell");
  });

  it("copies with Ctrl+Insert and pastes with Shift+Insert", () => {
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, key: "Insert", code: "Insert" }), LINUX), "copy");
    assert.equal(classifyTerminalKey(key({ shiftKey: true, key: "Insert", code: "Insert" }), LINUX), "paste");
    assert.equal(classifyTerminalKey(key({ key: "Insert", code: "Insert" }), LINUX), "shell");
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, shiftKey: true, key: "Insert", code: "Insert" }), LINUX), "shell");
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, altKey: true, key: "Insert", code: "Insert" }), LINUX), "shell");
  });

  it("goes by where C and V sit on a layout without Latin letters", () => {
    // a Russian layout prints es and em on those keys
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, shiftKey: true, key: "С", code: "KeyC" }), LINUX), "copy");
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, shiftKey: true, key: "М", code: "KeyV" }), LINUX), "paste");
  });

  it("goes by the letter on a Latin layout that moves it", () => {
    // on Dvorak the key where QWERTY has C prints J, and C sits where QWERTY has I
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, shiftKey: true, key: "J", code: "KeyC" }), LINUX), "shell");
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, shiftKey: true, key: "C", code: "KeyI" }), LINUX), "copy");
  });

  it("types every ordinary key into the shell", () => {
    for (const e of [
      key({ key: "a", code: "KeyA" }),
      key({ key: "Enter", code: "Enter" }),
      key({ key: "Escape", code: "Escape" }),
      key({ key: "Tab", code: "Tab" }),
      key({ key: "`", code: "Backquote" }),
      key({ ctrlKey: true, key: "b", code: "KeyB" }),
      key({ ctrlKey: true, key: "d", code: "KeyD" }),
      key({ ctrlKey: true, key: "z", code: "KeyZ" }),
      key({ altKey: true, key: "b", code: "KeyB" }),
      key({ shiftKey: true, key: "B", code: "KeyB" }),
      key({ key: "ArrowUp", code: "ArrowUp" }),
    ]) {
      assert.equal(classifyTerminalKey(e, LINUX), "shell", `${e.key} (${e.code})`);
    }
  });
});

describe("a key pressed in the terminal on a Mac", () => {
  it("copies with Cmd+C and pastes with Cmd+V", () => {
    assert.equal(classifyTerminalKey(key({ metaKey: true, key: "c", code: "KeyC" }), MAC), "copy");
    assert.equal(classifyTerminalKey(key({ metaKey: true, key: "v", code: "KeyV" }), MAC), "paste");
  });

  it("never copies on Ctrl+C, which interrupts the running program", () => {
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, key: "c", code: "KeyC" }), MAC), "shell");
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, shiftKey: true, key: "C", code: "KeyC" }), MAC), "shell");
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, key: "v", code: "KeyV" }), MAC), "shell");
  });

  it("does not take C or V with Control or Option added to Command", () => {
    assert.equal(classifyTerminalKey(key({ metaKey: true, ctrlKey: true, key: "c", code: "KeyC" }), MAC), "shell");
    assert.equal(classifyTerminalKey(key({ metaKey: true, altKey: true, key: "ç", code: "KeyC" }), MAC), "shell");
    assert.equal(classifyTerminalKey(key({ metaKey: true, altKey: true, key: "√", code: "KeyV" }), MAC), "shell");
  });

  it("leaves Insert chords and other Command keys to the shell", () => {
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, key: "Insert", code: "Insert" }), MAC), "shell");
    assert.equal(classifyTerminalKey(key({ shiftKey: true, key: "Insert", code: "Insert" }), MAC), "shell");
    assert.equal(classifyTerminalKey(key({ metaKey: true, key: "k", code: "KeyK" }), MAC), "shell");
  });
});

describe("the drawer's shortcut pressed in the terminal", () => {
  it("is the drawer's on every platform, and is never typed into the shell", () => {
    const chord = key({ ctrlKey: true, key: "`", code: "Backquote" });
    assert.equal(classifyTerminalKey(chord, LINUX), "toggle");
    assert.equal(classifyTerminalKey(chord, MAC), "toggle");
    assert.equal(classifyTerminalKey({ ...chord, repeat: true }, LINUX), "toggle");
  });

  it("is only that exact chord", () => {
    assert.equal(classifyTerminalKey(key({ key: "`", code: "Backquote" }), LINUX), "shell");
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, shiftKey: true, key: "~", code: "Backquote" }), LINUX), "shell");
    assert.equal(classifyTerminalKey(key({ ctrlKey: true, altKey: true, key: "`", code: "Backquote" }), LINUX), "shell");
    assert.equal(classifyTerminalKey(key({ metaKey: true, key: "`", code: "Backquote" }), MAC), "shell");
  });
});

describe("telling a Mac from the rest", () => {
  it("knows Apple platforms by name", () => {
    assert.equal(isMacPlatform({ platform: "MacIntel" }), true);
    assert.equal(isMacPlatform({ platform: "macOS" }), true);
    assert.equal(isMacPlatform({ platform: "iPhone" }), true);
    assert.equal(isMacPlatform({ platform: "iPad" }), true);
  });

  it("knows a Mac by its user agent when the platform says nothing", () => {
    const safari =
      "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15";
    assert.equal(isMacPlatform({ platform: "", userAgent: safari }), true);
    assert.equal(isMacPlatform({ userAgent: safari }), true);
  });

  it("takes Linux and Windows for what they are", () => {
    assert.equal(isMacPlatform({ platform: "Linux x86_64", userAgent: "Mozilla/5.0 (X11; Linux x86_64) WebKitGTK" }), false);
    assert.equal(isMacPlatform({ platform: "Win32", userAgent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64)" }), false);
    assert.equal(isMacPlatform({}), false);
  });
});

describe("looking at text before it is pasted", () => {
  it("lets one line through without asking", () => {
    assert.deepEqual(reviewed("ls -la"), { text: "ls -la", lines: 1, bytes: 6, removed: 0, needsConfirm: false });
  });

  it("lets tabs through without asking", () => {
    const review = reviewPaste("a\tb");
    assert.equal(review.text, "a\tb");
    assert.equal(review.removed, 0);
    assert.equal(review.needsConfirm, false);
  });

  it("has nothing to ask about an empty clipboard", () => {
    assert.deepEqual(reviewed(""), { text: "", lines: 0, bytes: 0, removed: 0, needsConfirm: false });
  });

  it("asks first when the text runs over more than one line", () => {
    const review = reviewPaste("echo one\necho two");
    assert.equal(review.needsConfirm, true);
    assert.equal(review.lines, 2);
    assert.equal(review.text, "echo one\necho two");
    assert.equal(review.removed, 0);
  });

  it("asks first for a single command that ends in a line break, since that runs it", () => {
    assert.equal(reviewPaste("rm -rf build\n").needsConfirm, true);
    assert.equal(reviewPaste("rm -rf build\r").needsConfirm, true);
    assert.equal(reviewPaste("rm -rf build\r\n").needsConfirm, true);
  });

  it("counts lines the same whichever line break the text uses", () => {
    assert.equal(reviewPaste("a\nb\nc").lines, 3);
    assert.equal(reviewPaste("a\r\nb\r\nc").lines, 3);
    assert.equal(reviewPaste("a\rb\rc").lines, 3);
  });

  it("does not count a line break at the very end as another line", () => {
    assert.equal(reviewPaste("make test\n").lines, 1);
    assert.equal(reviewPaste("a\nb\n").lines, 2);
    assert.equal(reviewPaste("a\r\nb\r\n").lines, 2);
    assert.equal(reviewPaste("a\rb\r").lines, 2);
    // an empty line in the middle is still a line, and so is one on its own
    assert.equal(reviewPaste("a\n\nb").lines, 3);
    assert.equal(reviewPaste("\n").lines, 1);
  });

  it("says whether the text holds a line break, which is what makes a shell run it", () => {
    assert.equal(reviewPaste("ls -la").multiline, false);
    assert.equal(reviewPaste("a\tb").multiline, false);
    assert.equal(reviewPaste("a\nb").multiline, true);
    assert.equal(reviewPaste("rm -rf build\n").multiline, true);
    assert.equal(reviewPaste("rm -rf build\r").multiline, true);
    // a control character alone is asked about, but it is not a line break
    assert.equal(reviewPaste("ls\u0007").multiline, false);
  });

  it("removes escape and other control characters, says how many, and asks first", () => {
    // the sequence that ends a shell's paste mode: without its escape it is plain text again
    const review = reviewPaste(`echo safe${ESC}[201~rm -rf ~`);
    assert.equal(review.text, "echo safe[201~rm -rf ~");
    assert.equal(review.removed, 1);
    assert.equal(review.needsConfirm, true);
    assert.equal(review.lines, 1);
  });

  it("removes every control character except tab and the line breaks", () => {
    for (let code = 0; code < 0xa0; code += 1) {
      const isControl = code < 0x20 || (code >= 0x7f && code <= 0x9f);
      const kept = !isControl || code === 0x09 || code === 0x0a || code === 0x0d;
      const review = reviewPaste(`a${String.fromCharCode(code)}b`);
      assert.equal(review.removed, kept ? 0 : 1, `U+${code.toString(16).padStart(4, "0")}`);
      assert.equal(review.text.length, kept ? 3 : 2, `U+${code.toString(16).padStart(4, "0")}`);
    }
  });

  it("asks first even when a control character was the only thing wrong", () => {
    assert.deepEqual(reviewed("ls\u0007"), { text: "ls", lines: 1, bytes: 2, removed: 1, needsConfirm: true });
    assert.deepEqual(reviewed("\u0000"), { text: "", lines: 0, bytes: 0, removed: 1, needsConfirm: true });
  });

  it("counts each removed character", () => {
    assert.equal(reviewPaste(`${ESC}[31mred${ESC}[0m\u0007\u0008`).removed, 4);
  });

  it("gives the size in bytes as the shell will read it, not in characters", () => {
    assert.equal(reviewPaste("é").bytes, 2);
    assert.equal(reviewPaste("日本語").bytes, 9);
    assert.equal(reviewPaste("😀").bytes, 4);
    assert.equal(reviewPaste("a\nb").bytes, 3);
  });

  it("measures the text that will be sent, after control characters are removed", () => {
    assert.equal(reviewPaste(`${ESC}${ESC}ab`).bytes, 2);
  });

  it("gives the size that lets a paste too large for the shell's queue be refused", () => {
    const fits = reviewPaste("a".repeat(MAX_QUEUED_INPUT_BYTES));
    const tooLarge = reviewPaste("a".repeat(MAX_QUEUED_INPUT_BYTES + 1));
    assert.equal(fits.bytes, MAX_QUEUED_INPUT_BYTES);
    assert.equal(tooLarge.bytes, MAX_QUEUED_INPUT_BYTES + 1);
    assert.ok(tooLarge.bytes > MAX_QUEUED_INPUT_BYTES);
    // half as many characters can still be too many bytes
    assert.ok(reviewPaste("é".repeat(MAX_QUEUED_INPUT_BYTES / 2 + 1)).bytes > MAX_QUEUED_INPUT_BYTES);
  });

  it("can be asked twice and answers the same", () => {
    const text = `one${ESC}two\nthree`;
    assert.deepEqual(reviewPaste(text), reviewPaste(text));
    assert.deepEqual(reviewPaste(reviewPaste(text).text).removed, 0);
  });
});

describe("a shell's name", () => {
  it("is the program without its folder", () => {
    assert.equal(shellName("/bin/zsh"), "zsh");
    assert.equal(shellName("/usr/bin/bash"), "bash");
    assert.equal(shellName("/opt/homebrew/bin/fish"), "fish");
    assert.equal(shellName("zsh"), "zsh");
  });

  it("is the program without `.exe` on Windows", () => {
    assert.equal(shellName("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"), "powershell");
    assert.equal(shellName("C:\\Program Files\\PowerShell\\7\\pwsh.EXE"), "pwsh");
    assert.equal(shellName("cmd.exe"), "cmd");
  });

  it("is still something when the daemon names no shell", () => {
    assert.equal(shellName(""), "shell");
    // the daemon sends null for a shell whose name it cannot put into text
    assert.equal(shellName(null), "shell");
  });
});

describe("a path short enough for the target strip", () => {
  it("writes the home folder as a tilde", () => {
    assert.equal(shortenPath("/home/ada/code/app"), "~/code/app");
    assert.equal(shortenPath("/Users/ada/code/app"), "~/code/app");
    assert.equal(shortenPath("C:\\Users\\ada\\code"), "~\\code");
    assert.equal(shortenPath("/home/ada"), "~");
  });

  it("leaves a path outside any home folder as it is", () => {
    assert.equal(shortenPath("/srv/helmroom/shared"), "/srv/helmroom/shared");
    assert.equal(shortenPath("/homework/ada"), "/homework/ada");
    assert.equal(shortenPath("/var/home/ada/x"), "/var/home/ada/x");
  });

  it("keeps a path that fits whole", () => {
    const path = "/home/ada/.local/share/helmroom/shared/m-1";
    assert.equal(shortenPath(path), "~/.local/share/helmroom/shared/m-1");
  });

  it("keeps the last folders of a long path behind an ellipsis", () => {
    const path = "/home/ada/.local/share/org.agentoss.helmroom/shared/m-0b188170bb/worktrees/feat-integrated-terminal-ui/web";
    assert.equal(shortenPath(path), "…/worktrees/feat-integrated-terminal-ui/web");
  });

  it("never grows past the length asked for when it has to cut", () => {
    const path = "/home/ada/.local/share/org.agentoss.helmroom/shared/m-0b188170bb/worktrees/feat-integrated-terminal-ui/web";
    for (let max = 12; max <= 80; max += 1) {
      const short = shortenPath(path, max);
      assert.ok(short.length <= max, `${max}: ${short}`);
      assert.ok(short.endsWith("/web"), `${max}: ${short}`);
      assert.ok(short.startsWith("…/"), `${max}: ${short}`);
      assert.ok(path.endsWith(short.slice(1)), `${max}: ${short} is not the end of the path`);
    }
  });

  it("always shows the last folder, even when that alone is too long", () => {
    assert.equal(shortenPath("/a/bb/ccc/dddd", 8), "…/dddd");
    assert.equal(shortenPath("/srv/a-very-long-folder-name-indeed", 10), "…/a-very-long-folder-name-indeed");
  });

  it("cuts a long Windows path at its own separator", () => {
    assert.equal(shortenPath("D:\\work\\clients\\acme\\repos\\helmroom\\web", 20), "…\\repos\\helmroom\\web");
    assert.equal(shortenPath("D:\\work\\clients\\acme\\repos\\helmroom\\web", 19), "…\\helmroom\\web");
  });
});

describe("a tab's title", () => {
  it("names the shell and the shared folder", () => {
    const label = tabLabel({
      shell: "/bin/zsh",
      target: { kind: "host", root: "shared" },
      initial_cwd: "/home/ada/.local/share/helmroom/shared/m-0b188170bb",
    });
    assert.equal(label, "zsh · shared");
    // the tab bar puts the tab's number in front
    assert.equal(`${1}: ${label}`, "1: zsh · shared");
  });

  it("names the repo's own folder for a shell started in the project repo", () => {
    assert.equal(
      tabLabel({ shell: "/usr/bin/bash", target: { kind: "host", root: "repo" }, initial_cwd: "/home/ada/code/helmroom" }),
      "bash · helmroom",
    );
    assert.equal(
      tabLabel({ shell: "pwsh.exe", target: { kind: "host", root: "repo" }, initial_cwd: "C:\\Users\\ada\\code\\helmroom\\" }),
      "pwsh · helmroom",
    );
  });
});

describe("how a finished shell ended", () => {
  it("gives the exit code", () => {
    assert.equal(exitLabel({ code: 0, signal: null, reason: "process" }), "exited 0");
    assert.equal(exitLabel({ code: 1, signal: null, reason: "process" }), "exited 1");
    assert.equal(exitLabel({ code: 130, signal: null, reason: "process" }), "exited 130");
  });

  it("gives the signal that ended it the way the daemon describes it", () => {
    // the daemon hands on the system's own words for a signal
    assert.equal(exitLabel({ code: null, signal: "Terminated", reason: "process" }), "terminated");
    assert.equal(exitLabel({ code: null, signal: "Killed", reason: "process" }), "killed");
    assert.equal(exitLabel({ code: null, signal: "Segmentation fault", reason: "process" }), "segmentation fault");
    assert.equal(exitLabel({ code: null, signal: "Killed: 9", reason: "process" }), "killed: 9");
  });

  it("says that a bare signal name is a signal", () => {
    assert.equal(exitLabel({ code: null, signal: "SIGSEGV", reason: "process" }), "signal SIGSEGV");
    assert.equal(exitLabel({ code: null, signal: "SIGUSR1", reason: "process" }), "signal SIGUSR1");
  });

  it("says stopped for a shell that was stopped on purpose, however it then ended", () => {
    assert.equal(exitLabel({ code: null, signal: null, reason: "killed" }), "stopped");
    assert.equal(exitLabel({ code: null, signal: "Hangup", reason: "killed" }), "stopped");
    assert.equal(exitLabel({ code: 0, signal: null, reason: "killed" }), "stopped");
  });

  it("says the daemon stopped when that is why", () => {
    assert.equal(exitLabel({ code: null, signal: null, reason: "shutdown" }), "daemon stopped");
    assert.equal(exitLabel({ code: 0, signal: "SIGTERM", reason: "shutdown" }), "daemon stopped");
  });

  it("still says something when the daemon gave neither a code nor a signal", () => {
    assert.equal(exitLabel({ code: null, signal: null, reason: "process" }), "exited");
  });

  it("counts as clean only for a shell that ended on its own with code 0", () => {
    assert.equal(exitedCleanly({ code: 0, signal: null, reason: "process" }), true);
    assert.equal(exitedCleanly({ code: 1, signal: null, reason: "process" }), false);
    assert.equal(exitedCleanly({ code: 0, signal: null, reason: "killed" }), false);
    assert.equal(exitedCleanly({ code: 0, signal: null, reason: "shutdown" }), false);
    assert.equal(exitedCleanly({ code: null, signal: "SIGKILL", reason: "killed" }), false);
    assert.equal(exitedCleanly({ code: null, signal: null, reason: "process" }), false);
    assert.equal(exitedCleanly({ code: 0, signal: "SIGHUP", reason: "process" }), false);
  });
});

describe("a shell that was stopped on purpose", () => {
  it("is one the daemon is still stopping", () => {
    assert.equal(wasStopped({ state: "closing", exit: null }), true);
  });

  it("is one that ended because it was stopped", () => {
    assert.equal(wasStopped({ state: "exited", exit: { code: null, signal: "Hangup", reason: "killed" } }), true);
    assert.equal(wasStopped({ state: "exited", exit: { code: 0, signal: null, reason: "killed" } }), true);
  });

  it("is not one that is running, or that ended by itself or with the daemon", () => {
    assert.equal(wasStopped({ state: "starting", exit: null }), false);
    assert.equal(wasStopped({ state: "running", exit: null }), false);
    assert.equal(wasStopped({ state: "exited", exit: { code: 0, signal: null, reason: "process" } }), false);
    assert.equal(wasStopped({ state: "exited", exit: { code: null, signal: "Killed", reason: "process" } }), false);
    assert.equal(wasStopped({ state: "exited", exit: { code: null, signal: null, reason: "shutdown" } }), false);
    // an ended shell the daemon says nothing more about is shown, so what it printed can be read
    assert.equal(wasStopped({ state: "exited", exit: null }), false);
  });
});

describe("the screen size asked for before an emulator can measure it", () => {
  const CELL = { width: 8, height: 16 };

  it("is how many whole cells fit", () => {
    assert.deepEqual(estimateGrid(864, 384, CELL), { cols: 108, rows: 24 });
    assert.deepEqual(estimateGrid(871, 399, CELL), { cols: 108, rows: 24 });
  });

  it("uses the stand-in cell when none is given", () => {
    assert.ok(FALLBACK_CELL.width > 0 && FALLBACK_CELL.height > 0);
    assert.deepEqual(estimateGrid(FALLBACK_CELL.width * 100.5, FALLBACK_CELL.height * 30.5), { cols: 100, rows: 30 });
  });

  it("is 80 by 24 when there is nothing to measure", () => {
    assert.deepEqual(estimateGrid(0, 0, CELL), { cols: 80, rows: 24 });
    assert.deepEqual(estimateGrid(-10, -10, CELL), { cols: 80, rows: 24 });
    assert.deepEqual(estimateGrid(Number.NaN, Number.NaN, CELL), { cols: 80, rows: 24 });
    assert.deepEqual(estimateGrid(864, 384, { width: 0, height: 0 }), { cols: 80, rows: 24 });
  });

  it("falls back on each side separately", () => {
    assert.deepEqual(estimateGrid(864, 0, CELL), { cols: 108, rows: 24 });
    assert.deepEqual(estimateGrid(0, 480, CELL), { cols: 80, rows: 30 });
  });

  it("stays within what the daemon accepts", () => {
    assert.deepEqual(estimateGrid(40, 20, CELL), { cols: 20, rows: 4 });
    assert.deepEqual(estimateGrid(100000, 100000, CELL), { cols: 400, rows: 160 });
  });
});
