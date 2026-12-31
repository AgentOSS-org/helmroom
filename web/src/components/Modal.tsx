import { useEffect, useMemo, useRef, type ReactNode, type RefObject } from "react";

interface Props {
  readonly open: boolean;
  readonly title: string;
  readonly subtitle?: string;
  readonly wide?: boolean;
  /** True while the dialog must stay open: the close button is disabled, and Escape and the backdrop do nothing. */
  readonly closeDisabled?: boolean;
  /** When this changes, the body scrolls back to its top, as it should when a dialog moves to another step. */
  readonly scrollKey?: string | number;
  readonly onClose: () => void;
  readonly children: ReactNode;
}

/** What `useModalDialog` needs to know about a dialog. */
export interface ModalDialogOptions {
  readonly open: boolean;
  readonly onClose: () => void;
  /** True while the dialog must stay open, so Escape does nothing. */
  readonly closeDisabled?: boolean;
}

/** One open dialog. The newest one is the only one that answers the keyboard. */
interface OpenDialog {
  readonly element: () => HTMLElement | null;
}

const openDialogs: OpenDialog[] = [];
/** The background elements this module made inert, so only those are released again. */
const madeInert = new Set<Element>();

/** True while any dialog that uses `useModalDialog` is open. A page under it reads this to leave Escape alone. */
export function isModalOpen(): boolean {
  return openDialogs.length > 0;
}

/** The elements of the open dialogs, oldest first. */
function managedDialogs(): HTMLElement[] {
  const found: HTMLElement[] = [];
  for (const entry of openDialogs) {
    const el = entry.element();
    if (el !== null) {
      found.push(el);
    }
  }
  return found;
}

const FOCUSABLE = "a, button, input, select, textarea, summary, iframe, [tabindex], [contenteditable]";

/** True while something has switched an element off: it is disabled, hidden, or behind an open dialog. */
function switchedOff(el: Element): boolean {
  return (
    el.hasAttribute("disabled") ||
    el.closest("fieldset[disabled]") !== null ||
    el.closest("[inert]") !== null ||
    el.closest("[hidden]") !== null
  );
}

/** The controls the Tab key stops at inside `root`, in document order. */
export function tabbableElements(root: HTMLElement): HTMLElement[] {
  const found = Array.from(root.querySelectorAll<HTMLElement>(FOCUSABLE)).filter((el) => {
    const tag = el.localName;
    if (tag === "a" && !el.hasAttribute("href")) {
      return false;
    }
    if (tag === "input" && el.getAttribute("type") === "hidden") {
      return false;
    }
    if (switchedOff(el)) {
      return false;
    }
    const tabIndex = el.getAttribute("tabindex");
    if (tabIndex !== null && Number.parseInt(tabIndex, 10) < 0) {
      return false;
    }
    // why: a control that takes up no room is not drawn (a closed section, a hidden panel), and the browser skips it too
    const rects = (el as { getClientRects?: () => { readonly length: number } }).getClientRects;
    return typeof rects !== "function" || rects.call(el).length > 0;
  });
  // why: Tab stops once at a group of radio buttons: on the chosen one, or on the first while none is chosen
  const radioStops = new Map<string, HTMLElement>();
  for (const el of found) {
    const group = radioGroup(el);
    if (group === null) {
      continue;
    }
    const stop = radioStops.get(group);
    if (stop === undefined || (!isChecked(stop) && isChecked(el))) {
      radioStops.set(group, el);
    }
  }
  return found.filter((el) => {
    const group = radioGroup(el);
    return group === null || radioStops.get(group) === el;
  });
}

/** The name a radio button shares with the others of its group; null for any other control. */
function radioGroup(el: HTMLElement): string | null {
  if (el.localName !== "input" || el.getAttribute("type") !== "radio") {
    return null;
  }
  const name = el.getAttribute("name");
  return name === null || name === "" ? null : name;
}

function isChecked(el: HTMLElement): boolean {
  return (el as { checked?: unknown }).checked === true;
}

function activeElement(): HTMLElement | null {
  const active = document.activeElement;
  return active !== null && active !== document.body ? (active as HTMLElement) : null;
}

/**
 * True for an element inside a dialog this module does not manage, such as a panel that drew its own dialog
 * above this one. A managed dialog other than `own` lies under it, so everything inside one is background.
 */
function inUnmanagedDialog(el: Element, own: HTMLElement): boolean {
  if (managedDialogs().some((dialog) => dialog !== own && dialog.contains(el))) {
    return false;
  }
  const dialog = el.closest('[role="dialog"]');
  return dialog !== null && dialog !== own && !dialog.contains(own);
}

/** True when `el` is, or holds, a dialog this module does not manage. */
function holdsUnmanagedDialog(el: Element, managed: readonly HTMLElement[]): boolean {
  const dialogs = Array.from(el.querySelectorAll('[role="dialog"]'));
  if (el.matches('[role="dialog"]')) {
    dialogs.unshift(el);
  }
  return dialogs.some((dialog) => !managed.some((own) => own.contains(dialog)));
}

/**
 * Makes everything behind the newest dialog inert, and releases what an earlier call made inert.
 * Where a browser does not know `inert`, the attribute does nothing and the keyboard handling below still holds.
 */
function syncInertBackground(): void {
  for (const el of madeInert) {
    el.removeAttribute("inert");
  }
  madeInert.clear();
  const managed = managedDialogs();
  const top = managed[managed.length - 1] ?? null;
  if (top === null) {
    return;
  }
  // why: the dialog is drawn inside the page, so the background is every sibling of the dialog's backdrop and of each element above it
  let inside: Element = top;
  let parent = inside.parentElement;
  while (parent !== null) {
    for (const sibling of Array.from(parent.children)) {
      if (sibling === inside || sibling.hasAttribute("inert")) {
        continue;
      }
      // why: a panel that draws its own dialog above this one must stay usable; a dialog opened here earlier lies under this one, and is background
      if (holdsUnmanagedDialog(sibling, managed)) {
        continue;
      }
      sibling.setAttribute("inert", "");
      madeInert.add(sibling);
    }
    if (parent === document.body) {
      break;
    }
    inside = parent;
    parent = inside.parentElement;
  }
}

/** The control that had the keyboard when a dialog opened, and where it stood on the page. */
interface Opener {
  readonly element: HTMLElement;
  /** Its ancestors, nearest first, for when the control itself is gone by the time the dialog closes. */
  readonly path: readonly HTMLElement[];
}

function rememberOpener(): Opener | null {
  const element = activeElement();
  if (element === null) {
    return null;
  }
  const path: HTMLElement[] = [];
  for (let up = element.parentElement; up !== null && up !== document.body; up = up.parentElement) {
    path.push(up);
  }
  return { element, path };
}

/** Gives the keyboard back to where it came from, or to the nearest control that is still on the page. */
function returnFocus(opener: Opener | null): void {
  if (opener === null) {
    return;
  }
  if (opener.element.isConnected && !switchedOff(opener.element)) {
    opener.element.focus();
    return;
  }
  // why: the page changed while the dialog was open and the control is gone, so the keyboard goes to what now stands in its place and not to the top of the page
  for (const near of opener.path) {
    if (!near.isConnected) {
      continue;
    }
    const stop = tabbableElements(near)[0];
    if (stop !== undefined) {
      stop.focus();
      return;
    }
  }
}

/**
 * The control the Tab key moves to from `active`, which is inside `dialog` but is not one of its `stops`
 * (the dialog itself, or a part of it that takes the keyboard only from a script).
 */
function stopBeside(
  dialog: HTMLElement,
  stops: readonly HTMLElement[],
  active: HTMLElement,
  backwards: boolean,
): HTMLElement | undefined {
  const order: Element[] = [dialog, ...Array.from(dialog.querySelectorAll("*"))];
  const from = order.indexOf(active);
  if (backwards) {
    const before = stops.filter((stop) => order.indexOf(stop) < from);
    return before[before.length - 1] ?? stops[stops.length - 1];
  }
  return stops.find((stop) => order.indexOf(stop) > from) ?? stops[0];
}

/**
 * Gives a dialog the keyboard manners every dialog needs. Put the returned ref on the dialog element.
 *
 * - Tab and Shift+Tab stay inside the dialog.
 * - Opening moves the keyboard into the dialog unless a control inside already took it.
 * - Closing gives the keyboard back to the control that opened the dialog.
 * - Escape closes the newest dialog only, and only when nothing inside it used the key first.
 * - The keyboard is never left on the page behind the dialog when the control that had it goes away.
 */
export function useModalDialog<T extends HTMLElement>({
  open,
  onClose,
  closeDisabled = false,
}: ModalDialogOptions): RefObject<T | null> {
  const dialogRef = useRef<T | null>(null);
  // why: read while rendering, before a control inside the dialog takes the keyboard for itself
  const opener = useMemo(() => (open ? rememberOpener() : null), [open]);
  /** The last control inside the dialog that had the keyboard. */
  const lastInsideRef = useRef<HTMLElement | null>(null);
  /** A control that was switched off while it had the keyboard. The keyboard waits on the dialog until it is back. */
  const parkedRef = useRef<HTMLElement | null>(null);
  /** Puts a lost keyboard back into the dialog; set while the dialog is open. */
  const settleFocusRef = useRef<(() => void) | null>(null);
  const onCloseRef = useRef(onClose);
  const closeDisabledRef = useRef(closeDisabled);
  useEffect(() => {
    onCloseRef.current = onClose;
    closeDisabledRef.current = closeDisabled;
  }, [onClose, closeDisabled]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const entry: OpenDialog = { element: () => dialogRef.current };
    openDialogs.push(entry);
    syncInertBackground();
    const isTop = () => openDialogs[openDialogs.length - 1] === entry;

    const dialog = dialogRef.current;
    if (dialog !== null) {
      const active = activeElement();
      const remembered = lastInsideRef.current;
      if (active !== null && dialog.contains(active)) {
        lastInsideRef.current = active;
      } else if (remembered !== null && remembered.isConnected && dialog.contains(remembered)) {
        // why: React runs an effect twice while developing, and the second run must not lose the control that took the keyboard on the first
        remembered.focus();
      } else {
        // why: the first control in the body, so the keyboard does not land on the close button in the header
        const body = dialog.querySelector<HTMLElement>("[data-modal-body]") ?? dialog;
        (tabbableElements(body)[0] ?? dialog).focus();
        lastInsideRef.current = activeElement();
      }
    }

    /**
     * A control that is removed or disabled while it has the keyboard leaves the keyboard on the page body,
     * behind the dialog. This brings it back: to the control that last had it, or to the dialog itself.
     */
    function settleFocus() {
      const dialog = dialogRef.current;
      if (!isTop() || dialog === null) {
        return;
      }
      const active = activeElement();
      const parked = parkedRef.current;
      if (parked !== null) {
        if (active !== dialog || !parked.isConnected || !dialog.contains(parked)) {
          // why: the keyboard has moved on by itself, or the control is gone for good
          parkedRef.current = null;
        } else if (!switchedOff(parked)) {
          parkedRef.current = null;
          parked.focus();
          return;
        }
      }
      // why: a browser may keep naming a disabled control as the focused one for a while, though it no longer takes keys
      const lost =
        active === null ||
        !active.isConnected ||
        (active !== dialog && dialog.contains(active) && switchedOff(active));
      if (!lost) {
        return;
      }
      const last = lastInsideRef.current;
      if (last !== null && last !== dialog && last.isConnected && dialog.contains(last)) {
        if (!switchedOff(last)) {
          last.focus();
          return;
        }
        parkedRef.current = last;
      }
      dialog.focus();
    }
    settleFocusRef.current = settleFocus;

    function onKey(e: KeyboardEvent) {
      const dialog = dialogRef.current;
      if (!isTop() || dialog === null) {
        return;
      }
      if (e.key === "Escape") {
        // why: something inside, such as an inline confirmation, already used the key
        if (e.defaultPrevented) {
          return;
        }
        // why: marks the key as used, so a page behind the dialog does not close as well
        e.preventDefault();
        if (!closeDisabledRef.current) {
          onCloseRef.current();
        }
        return;
      }
      if (e.key !== "Tab" || e.defaultPrevented) {
        return;
      }
      const active = activeElement();
      const inside = active !== null && dialog.contains(active);
      if (!inside && active !== null && inUnmanagedDialog(active, dialog)) {
        return;
      }
      const stops = tabbableElements(dialog);
      const first = stops[0];
      const last = stops[stops.length - 1];
      if (first === undefined || last === undefined) {
        e.preventDefault();
        dialog.focus();
        return;
      }
      if (!inside) {
        e.preventDefault();
        (e.shiftKey ? last : first).focus();
        return;
      }
      if (!stops.includes(active)) {
        // why: from a place Tab does not stop at, the browser would walk on through the page; the next stop is worked out here so it cannot leave
        e.preventDefault();
        (stopBeside(dialog, stops, active, e.shiftKey) ?? first).focus();
        return;
      }
      // why: only the two ends are handled here; between them the browser moves the keyboard as it always does
      if (e.shiftKey ? active === first : active === last) {
        e.preventDefault();
        (e.shiftKey ? last : first).focus();
      }
    }

    function onFocusIn(e: FocusEvent) {
      const dialog = dialogRef.current;
      const target = e.target as HTMLElement | null;
      if (!isTop() || dialog === null || target === null) {
        return;
      }
      if (dialog.contains(target)) {
        // why: the dialog itself only holds the keyboard for a control that cannot, so it is never the one to go back to
        if (target !== dialog) {
          lastInsideRef.current = target;
          parkedRef.current = null;
        }
        return;
      }
      if (inUnmanagedDialog(target, dialog)) {
        return;
      }
      // why: whatever moved the keyboard out, it comes straight back, so nothing behind the dialog can be typed into
      const last = lastInsideRef.current;
      const back =
        last !== null && last.isConnected && dialog.contains(last) && !switchedOff(last)
          ? last
          : (tabbableElements(dialog)[0] ?? dialog);
      back.focus();
    }

    // why: a control can be removed or switched off without this component rendering again, which the check after each render would miss
    let observer: MutationObserver | null = null;
    if (dialog !== null && typeof MutationObserver !== "undefined") {
      observer = new MutationObserver(settleFocus);
      observer.observe(dialog, {
        subtree: true,
        childList: true,
        attributes: true,
        attributeFilter: ["disabled", "hidden", "inert"],
      });
    }

    window.addEventListener("keydown", onKey);
    document.addEventListener("focusin", onFocusIn);
    return () => {
      window.removeEventListener("keydown", onKey);
      document.removeEventListener("focusin", onFocusIn);
      observer?.disconnect();
      settleFocusRef.current = null;
      parkedRef.current = null;
      const at = openDialogs.indexOf(entry);
      if (at !== -1) {
        openDialogs.splice(at, 1);
      }
      syncInertBackground();
      // why: the keyboard goes back to where it came from, unless the page has already put it somewhere on purpose
      const active = activeElement();
      const stranded = active === null || !active.isConnected || dialog?.contains(active) === true;
      if (stranded) {
        returnFocus(opener);
      }
    };
  }, [open, opener]);

  // why: runs after every render, because any render can take away the control that had the keyboard
  useEffect(() => {
    settleFocusRef.current?.();
  });

  return dialogRef;
}

export function Modal({
  open,
  title,
  subtitle,
  wide = false,
  closeDisabled = false,
  scrollKey,
  onClose,
  children,
}: Props) {
  const dialogRef = useModalDialog<HTMLDivElement>({ open, onClose, closeDisabled });
  const bodyRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (open && bodyRef.current !== null) {
      bodyRef.current.scrollTop = 0;
    }
  }, [open, scrollKey]);

  if (!open) {
    return null;
  }

  return (
    <div
      className="modal-backdrop"
      role="presentation"
      onMouseDown={(e) => {
        if (e.target !== e.currentTarget) {
          return;
        }
        if (closeDisabled) {
          // why: a press on the backdrop would take the keyboard off the dialog, which has to stay open
          e.preventDefault();
          return;
        }
        onClose();
      }}
    >
      <div
        ref={dialogRef}
        className={`modal-card ${wide ? "modal-card-wide" : ""}`}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        tabIndex={-1}
      >
        <div className="modal-head">
          <div>
            <h2 className="modal-title">{title}</h2>
            {subtitle && <p className="modal-subtitle">{subtitle}</p>}
          </div>
          <button
            type="button"
            className="icon-btn"
            aria-label="Close modal"
            title={closeDisabled ? "Wait for this to finish" : undefined}
            disabled={closeDisabled}
            onClick={onClose}
          >
            ✕
          </button>
        </div>
        <div className="modal-body" data-modal-body="" ref={bodyRef}>
          {children}
        </div>
      </div>
    </div>
  );
}
