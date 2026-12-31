import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { TerminalIcon } from "./terminalIcons";
import { reviewPaste, type PasteReview } from "./terminalKeys";

/** A paste shows this many of its lines before the rest is counted instead of shown. */
const PASTE_PREVIEW_LINES = 12;
const PASTE_PREVIEW_CHARS = 2000;

interface DialogProps {
  readonly title: string;
  readonly onCancel: () => void;
  readonly children: ReactNode;
}

function focusStops(card: HTMLElement): HTMLElement[] {
  return Array.from(card.querySelectorAll<HTMLElement>("button, textarea")).filter(
    (el) => !(el as HTMLButtonElement).disabled,
  );
}

/**
 * A dialog that takes the page: the keyboard stays inside it, and Escape closes it and nothing else.
 * why: the room behind listens for Escape and for its own shortcuts on the window, and a question
 * about stopping a shell must not be answered by a key meant for something underneath
 */
function TerminalDialog({ title, onCancel, children }: DialogProps) {
  const titleId = useId();
  const cardRef = useRef<HTMLDivElement | null>(null);
  const cancelRef = useRef(onCancel);
  cancelRef.current = onCancel;

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const card = cardRef.current;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        cancelRef.current();
        return;
      }
      if (e.key !== "Tab" || card === null) {
        return;
      }
      const stops = focusStops(card);
      const first = stops[0];
      const last = stops[stops.length - 1];
      if (first === undefined || last === undefined) {
        e.preventDefault();
        return;
      }
      const active = document.activeElement;
      if (!card.contains(active)) {
        e.preventDefault();
        first.focus();
      } else if (e.shiftKey && active === first) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && active === last) {
        e.preventDefault();
        first.focus();
      }
    };
    // why: on the way down, so the key is settled here before any listener of the room can see it
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, []);

  return createPortal(
    <div
      className="modal-backdrop terminal-dialog"
      role="presentation"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) {
          onCancel();
        }
      }}
    >
      <div ref={cardRef} className="modal-card" role="alertdialog" aria-modal="true" aria-labelledby={titleId}>
        <div className="modal-head">
          <h2 className="modal-title" id={titleId}>
            {title}
          </h2>
        </div>
        <div className="modal-body">{children}</div>
      </div>
    </div>,
    document.body,
  );
}

/** Where a shell runs, as shown wherever something is about to be sent to it or stopped in it. */
export function TargetPill({ path, shortPath }: { readonly path: string; readonly shortPath: string }) {
  return (
    <span className="terminal-target" title={path}>
      <TerminalIcon name="monitor" size={14} />
      <span className="terminal-target-text">Host · {shortPath}</span>
    </span>
  );
}

interface KillProps {
  readonly ordinal: number;
  readonly shell: string;
  readonly path: string;
  readonly shortPath: string;
  readonly busy: boolean;
  readonly onConfirm: () => void;
  readonly onCancel: () => void;
}

/** Asks before a running shell is stopped. Cancel has the keyboard, so Enter never stops anything by habit. */
export function KillDialog({ ordinal, shell, path, shortPath, busy, onConfirm, onCancel }: KillProps) {
  const cancelButton = useRef<HTMLButtonElement | null>(null);
  useEffect(() => {
    cancelButton.current?.focus();
  }, []);
  return (
    <TerminalDialog title={`Kill terminal ${ordinal}?`} onCancel={onCancel}>
      <p className="terminal-dialog-target">
        <TargetPill path={path} shortPath={shortPath} />
      </p>
      <p className="kill-modal-copy">
        This stops {shell} and every job it started. To leave them running, hide the drawer instead.
      </p>
      <div className="kill-modal-actions">
        <button ref={cancelButton} type="button" className="btn-pill" data-action="cancel" onClick={onCancel}>
          Cancel
        </button>
        <button
          type="button"
          className="btn-pill btn-pill-danger"
          data-action="confirm-kill"
          disabled={busy}
          onClick={onConfirm}
        >
          {busy ? "Stopping…" : "Kill terminal"}
        </button>
      </div>
    </TerminalDialog>
  );
}

function previewOf(text: string): { readonly shown: string; readonly hiddenLines: number } {
  const lines = text.split(/\r\n|\r|\n/);
  const kept = lines.slice(0, PASTE_PREVIEW_LINES).join("\n");
  const shown = kept.length > PASTE_PREVIEW_CHARS ? `${kept.slice(0, PASTE_PREVIEW_CHARS)}…` : kept;
  return { shown, hiddenLines: Math.max(0, lines.length - PASTE_PREVIEW_LINES) };
}

interface PasteProps {
  /** The text read from the clipboard, already reviewed. Null when the browser would not hand it over, so the user pastes it into the dialog instead. */
  readonly review: PasteReview | null;
  /** A paste larger than this many bytes is refused. */
  readonly maxBytes: number;
  readonly path: string;
  readonly shortPath: string;
  readonly onPaste: (text: string) => void;
  readonly onCancel: () => void;
}

/**
 * Shows what is about to be pasted into a shell, and where, before any of it is sent.
 * why: every line break in a paste runs a command on the user's own computer
 */
export function PasteDialog({ review, maxBytes, path, shortPath, onPaste, onCancel }: PasteProps) {
  const [typed, setTyped] = useState("");
  const cancelButton = useRef<HTMLButtonElement | null>(null);
  const box = useRef<HTMLTextAreaElement | null>(null);
  const manual = review === null;
  const current = manual ? reviewPaste(typed) : review;
  const tooLarge = current.bytes > maxBytes;
  const preview = manual ? null : previewOf(current.text);

  useEffect(() => {
    if (manual) {
      box.current?.focus();
    } else {
      cancelButton.current?.focus();
    }
  }, [manual]);

  const title = manual
    ? "Paste into this shell"
    : current.lines > 1
      ? `Paste ${current.lines} lines into this shell?`
      : "Paste into this shell?";

  return (
    <TerminalDialog title={title} onCancel={onCancel}>
      <p className="terminal-dialog-target">
        <TargetPill path={path} shortPath={shortPath} />
      </p>
      {preview === null ? (
        <>
          <p className="kill-modal-copy">
            The browser did not hand over the clipboard. Paste the text here, then send it to the shell.
          </p>
          <textarea
            ref={box}
            className="terminal-paste-box"
            aria-label="Text to paste into the shell"
            rows={6}
            spellCheck={false}
            value={typed}
            onChange={(e) => setTyped(e.target.value)}
          />
        </>
      ) : (
        <>
          <pre className="terminal-paste-preview" tabIndex={-1}>
            {preview.shown}
          </pre>
          {preview.hiddenLines > 0 && (
            <p className="terminal-paste-more">
              and {preview.hiddenLines} more {preview.hiddenLines === 1 ? "line" : "lines"}
            </p>
          )}
        </>
      )}
      <p className="kill-modal-copy">
        {tooLarge
          ? "This is too much to paste at once. Copy a smaller part and try again."
          : current.multiline
            ? "Each line can run as soon as it is pasted."
            : "Nothing is sent until you choose Paste."}
        {current.removed > 0 &&
          ` ${current.removed} control ${current.removed === 1 ? "character was" : "characters were"} removed.`}
      </p>
      <div className="kill-modal-actions">
        <button ref={cancelButton} type="button" className="btn-pill" data-action="cancel" onClick={onCancel}>
          Cancel
        </button>
        <button
          type="button"
          className="btn-pill btn-pill-accent"
          data-action="confirm-paste"
          disabled={tooLarge || current.text.length === 0}
          onClick={() => onPaste(current.text)}
        >
          Paste
        </button>
      </div>
    </TerminalDialog>
  );
}
