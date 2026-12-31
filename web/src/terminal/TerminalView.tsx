import { useEffect, useRef, useState, type ReactNode } from "react";
import { createTypingPause, isTyping } from "../lib/typingPause";
import type { TerminalApi, TerminalSession } from "./terminalApi";
import {
  CHAT_TYPING_HOLD_MS,
  MAX_QUEUED_INPUT_BYTES,
  createTerminalController,
  type ControllerDeps,
  type ControllerStatus,
  type TerminalController,
} from "./terminalController";
import { PasteDialog, TargetPill } from "./TerminalDialogs";
import { exitLabel, exitedCleanly, reviewPaste, shellName, shortenPath, type PasteReview } from "./terminalKeys";
import type { SessionExit } from "./terminalProtocol";
import { TERMINAL_SCREEN_ATTRIBUTE, isTerminalKeyTarget } from "./terminalShortcut";
import { focusDrawer } from "./terminalActions";
import { drawerFocusOrigin } from "./terminalStore";
import type { TerminalThemeMode } from "./terminalTheme";
import type { Emulator, EmulatorOptions } from "./xtermEmulator";

/**
 * How long a paste key waits for the browser's own paste event before the clipboard is asked for.
 * why: the browser's event is the one that needs no permission, so it goes first whenever it comes
 */
export const PASTE_EVENT_GRACE_MS = 120;
/** A paste is refused above this size. A little under what the link will queue, to leave room for the shell's paste markers. */
const PASTE_MAX_BYTES = MAX_QUEUED_INPUT_BYTES - 64;

/**
 * Shared by everything in one drawer that may take the keyboard. `opening` is true until the first of
 * them has decided, and `served` is the last request to take the keyboard that one of them acted on.
 */
export interface FocusGate {
  opening: boolean;
  served: number | null;
}

/**
 * True when the drawer may put the keyboard on `inside`. `request` is the drawer's count of requests
 * to take the keyboard. For a request not yet acted on, the keyboard may come from anywhere in the
 * drawer or, right after the drawer was shown, from where it was when the drawer was asked for.
 * Without one, it is taken only when nothing else holds it.
 * why: a shell that finishes attaching a moment late must not pull the keyboard out of the message
 * box, and a shell picked with the arrow keys must not pull it off the tabs
 */
export function mayTakeFocus(inside: Element | null, gate: FocusGate, request: number): boolean {
  const opening = gate.opening;
  const asked = gate.served !== request;
  gate.opening = false;
  gate.served = request;
  const active = document.activeElement;
  if (active === null || active === document.body || !active.isConnected) {
    return true;
  }
  if (!asked) {
    return false;
  }
  if (opening && active === drawerFocusOrigin()) {
    return true;
  }
  const region = inside?.closest(".terminal-region") ?? null;
  return region !== null && region.contains(active);
}

/** The part of the browser's clipboard the terminal uses. */
export interface ClipboardLike {
  readText(): Promise<string>;
  writeText(text: string): Promise<void>;
}

/** Everything the drawer reaches outside itself through. Tests hand in stand-ins. */
export interface TerminalDeps {
  readonly api: TerminalApi;
  /** Builds the screen in an element. */
  readonly createEmulator: (options: EmulatorOptions) => Emulator;
  readonly openSocket: ControllerDeps["openSocket"];
  /** Resolves once the terminal's font can be measured. */
  readonly whenFontReady: () => Promise<void>;
  readonly mac: boolean;
  readonly clipboard: ClipboardLike | null;
}

interface Props {
  readonly session: TerminalSession;
  readonly missionId: string;
  readonly theme: TerminalThemeMode;
  /** Goes up each time the drawer is asked to take the keyboard. */
  readonly focusSeq: number;
  readonly focusGate: FocusGate;
  readonly tabId: string;
  readonly panelId: string;
  /** True while a new shell is being started in place of this one. */
  readonly restarting: boolean;
  /** The Captain these shells belong to, where the room does not already say so. */
  readonly owner: string | null;
  readonly deps: TerminalDeps;
  readonly onExit: (id: string, exit: SessionExit) => void;
  /** The daemon no longer has this shell. */
  readonly onGone: (id: string) => void;
  /** The daemon says this view's idea of the shell is out of date. */
  readonly onConflict: () => void;
  readonly onRestart: (session: TerminalSession, cols: number, rows: number) => void;
}

const CONNECTING: ControllerStatus = {
  phase: "connecting",
  truncated: false,
  paused: false,
  exit: null,
  failure: null,
};

/** Copies without the clipboard API, for a web view that withholds it. */
function copyThroughSelection(text: string): void {
  const box = document.createElement("textarea");
  box.value = text;
  box.setAttribute("readonly", "");
  box.setAttribute("aria-hidden", "true");
  box.style.position = "fixed";
  box.style.opacity = "0";
  document.body.appendChild(box);
  box.select();
  try {
    document.execCommand("copy");
  } catch {
    // nothing else can copy here; the selection stays on screen for the user to try again
  }
  box.remove();
}

/**
 * One shell on screen: where it runs, how its link is doing, and the emulator.
 * why: the shell's bytes go from the socket to the emulator without passing through this component;
 * it is drawn again only when the link changes, never for output
 */
export function TerminalView({
  session,
  missionId,
  theme,
  focusSeq,
  focusGate,
  tabId,
  panelId,
  restarting,
  owner,
  deps,
  onExit,
  onGone,
  onConflict,
  onRestart,
}: Props) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const emulatorRef = useRef<Emulator | null>(null);
  const controllerRef = useRef<TerminalController | null>(null);
  const [status, setStatus] = useState<ControllerStatus>(CONNECTING);
  /** A paste waiting for the user's answer. Its review is null when the text has to be pasted into the dialog by hand. */
  const [paste, setPaste] = useState<{ readonly review: PasteReview | null } | null>(null);

  const latest = useRef({ theme, focusSeq, onExit, onGone, onConflict });
  latest.current = { theme, focusSeq, onExit, onGone, onConflict };

  /** Gives the shell the keyboard, unless the user has meanwhile put it somewhere else. Does nothing until there is a screen. */
  function takeFocus(): void {
    const emulator = emulatorRef.current;
    if (emulator !== null && mayTakeFocus(hostRef.current, focusGate, latest.current.focusSeq)) {
      emulator.focus();
    }
  }

  const { id, generation } = session;
  useEffect(() => {
    let stopped = false;
    let release: (() => void) | null = null;

    void deps.whenFontReady().then(() => {
      const host = hostRef.current;
      if (stopped || host === null) {
        return;
      }
      let link: TerminalController | null = null;
      let pasteTimer: ReturnType<typeof setTimeout> | null = null;
      let readingClipboard = false;

      const deliverPaste = (raw: string) => {
        const review = reviewPaste(raw);
        if (review.text.length === 0) {
          return;
        }
        if (review.needsConfirm || review.bytes > PASTE_MAX_BYTES) {
          setPaste({ review });
          return;
        }
        emulator.paste(review.text);
      };

      const emulator = deps.createEmulator({
        host,
        theme: latest.current.theme,
        mac: deps.mac,
        onInput: (bytes) => {
          link?.sendInput(bytes);
        },
        onGrid: (cols, rows) => link?.resize(cols, rows),
        onCopy: (text) => {
          if (deps.clipboard === null) {
            copyThroughSelection(text);
            emulator.focus();
            return;
          }
          deps.clipboard.writeText(text).catch(() => {
            copyThroughSelection(text);
            emulator.focus();
          });
        },
        onPasteKey: () => {
          if (pasteTimer !== null || readingClipboard) {
            return;
          }
          pasteTimer = setTimeout(() => {
            pasteTimer = null;
            if (stopped) {
              return;
            }
            // the browser sent no paste event for the key, so the clipboard is asked for directly
            readingClipboard = true;
            const read = deps.clipboard === null ? Promise.reject(new Error("no clipboard")) : deps.clipboard.readText();
            read
              .then(
                (text) => {
                  if (!stopped) {
                    deliverPaste(text);
                  }
                },
                () => {
                  if (!stopped) {
                    setPaste({ review: null });
                  }
                },
              )
              .finally(() => {
                readingClipboard = false;
              });
          }, PASTE_EVENT_GRACE_MS);
        },
        onPasteText: (text) => {
          if (pasteTimer !== null) {
            clearTimeout(pasteTimer);
            pasteTimer = null;
          }
          // why: once the clipboard has been asked for, that answer is the paste; a late event for the same key must not paste it twice
          if (!readingClipboard) {
            deliverPaste(text);
          }
        },
      });

      link = createTerminalController({
        session: { id, generation },
        requestTicket: (terminalId, gen, resume) => deps.api.ticket(terminalId, gen, resume),
        openSocket: deps.openSocket,
        sink: emulator,
        onStatus: (next) => {
          setStatus(next);
          if (next.phase === "exited" && next.exit !== null) {
            latest.current.onExit(id, next.exit);
          } else if (next.phase === "ended" && next.failure?.status === 404) {
            latest.current.onGone(id);
          }
        },
        onConflict: () => latest.current.onConflict(),
        typingBurst: isTyping,
      });
      const controller = link;
      controller.resize(emulator.cols, emulator.rows);

      // why: the message box comes first; output holds still for a moment after every key typed outside the shell
      const chatTyping = createTypingPause({
        holdMs: CHAT_TYPING_HOLD_MS,
        mark: (typing) => controller.setTypingHold(typing),
      });
      const onTextInput = (e: Event) => {
        if (typeof (e as InputEvent).inputType === "string" && !isTerminalKeyTarget(e.target)) {
          chatTyping.note();
        }
      };
      // why: a hidden page draws nothing, so it fetches nothing; the shell keeps its output until the page is back
      const onVisibility = () => {
        if (document.visibilityState === "hidden") {
          controller.suspend();
        } else {
          controller.resume();
        }
      };
      document.addEventListener("input", onTextInput, true);
      document.addEventListener("visibilitychange", onVisibility);

      emulatorRef.current = emulator;
      controllerRef.current = controller;
      release = () => {
        document.removeEventListener("input", onTextInput, true);
        document.removeEventListener("visibilitychange", onVisibility);
        if (pasteTimer !== null) {
          clearTimeout(pasteTimer);
        }
        chatTyping.dispose();
        controller.dispose();
        emulator.dispose();
        emulatorRef.current = null;
        controllerRef.current = null;
      };

      if (document.visibilityState === "hidden") {
        controller.suspend();
      } else {
        controller.start();
      }
      takeFocus();
    });

    return () => {
      stopped = true;
      release?.();
    };
    // the shell on screen is named by its id and generation; everything else is read as it is needed
  }, [id, generation, deps]);

  useEffect(() => {
    emulatorRef.current?.setTheme(theme);
  }, [theme]);

  useEffect(() => {
    takeFocus();
  }, [focusSeq]);

  const closePaste = () => {
    setPaste(null);
    focusDrawer(missionId);
  };

  const exit = status.exit ?? session.exit;
  const shell = shellName(session.shell);
  const shortPath = shortenPath(session.initial_cwd);

  let note: ReactNode;
  if (exit !== null) {
    note = (
      <button
        type="button"
        className={`terminal-exit ${exitedCleanly(exit) ? "" : "terminal-exit-failed"}`}
        data-action="restart-terminal"
        disabled={restarting}
        title="Start a new shell in the same folder. It does not run the last command again."
        onClick={() =>
          onRestart(session, emulatorRef.current?.cols ?? session.cols, emulatorRef.current?.rows ?? session.rows)
        }
      >
        [{exitLabel(exit)} · <b>{restarting ? "Restarting…" : "Restart"}</b>]
      </button>
    );
  } else if (status.phase === "offline" || status.phase === "busy") {
    note = (
      <>
        <span className="terminal-note terminal-note-warn">
          {status.phase === "busy" ? "In use in another window" : "Disconnected"}
        </span>
        <button
          type="button"
          className="terminal-exit"
          data-action="reconnect-terminal"
          onClick={() => controllerRef.current?.reconnect()}
        >
          <b>{status.phase === "busy" ? "Try again" : "Reconnect"}</b>
        </button>
      </>
    );
  } else if (status.phase === "reconnecting") {
    note = <span className="terminal-note terminal-note-warn">Reconnecting… keys are not sent</span>;
  } else if (status.phase === "ended") {
    note = (
      <span className="terminal-note terminal-note-warn">
        {status.failure?.message ?? "This shell is no longer available."}
      </span>
    );
  } else if (status.phase === "connecting") {
    note = <span className="terminal-note">Connecting…</span>;
  } else if (status.phase === "suspended") {
    note = <span className="terminal-note">Paused while this window is hidden</span>;
  } else {
    note = (
      <span className="terminal-note">
        {shell} · UTF-8
      </span>
    );
  }

  return (
    <div className="terminal-view" role="tabpanel" id={panelId} aria-labelledby={tabId} data-link={status.phase}>
      <div className="terminal-targetbar">
        <TargetPill path={session.initial_cwd} shortPath={shortPath} />
        {owner !== null && <span className="terminal-owner">for {owner}</span>}
        <div className="terminal-status" role="status">
          {status.truncated && (
            <span className="terminal-flag" title="The daemon keeps the most recent megabyte of each shell's output.">
              Earlier output was dropped
            </span>
          )}
          {status.paused && <span className="terminal-flag">Output paused while typing</span>}
          {note}
        </div>
      </div>
      <div
        className="terminal-screen"
        onMouseDown={(e) => {
          // a click on the margin around the screen still means the shell
          if (e.target === e.currentTarget) {
            e.preventDefault();
            emulatorRef.current?.focus();
          }
        }}
      >
        <div ref={hostRef} className="terminal-screen-host" {...{ [TERMINAL_SCREEN_ATTRIBUTE]: "" }} />
      </div>
      {paste !== null && (
        <PasteDialog
          review={paste.review}
          maxBytes={PASTE_MAX_BYTES}
          path={session.initial_cwd}
          shortPath={shortPath}
          onCancel={closePaste}
          onPaste={(text) => {
            emulatorRef.current?.paste(text);
            closePaste();
          }}
        />
      )}
    </div>
  );
}
