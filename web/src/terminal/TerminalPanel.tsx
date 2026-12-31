import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
} from "react";
import {
  TerminalApiError,
  type TerminalList,
  type TerminalRootKind,
  type TerminalSession,
} from "./terminalApi";
import { KillDialog } from "./TerminalDialogs";
import { TerminalIcon, type TerminalIconName } from "./terminalIcons";
import {
  commitDrawerHeight,
  focusDrawer,
  setActiveTerminal,
  setDrawerMaximized,
  setRunningCount,
} from "./terminalActions";
import { dragHeight, keyboardResize, previewDrag, releaseDrag } from "./terminalDrag";
import { estimateGrid, shellName, shortenPath, tabLabel, wasStopped } from "./terminalKeys";
import {
  clampDrawerHeight,
  DRAWER_MAX_PX,
  DRAWER_MIN_PX,
  drawerBounds,
  measureStage,
  stageLayout,
  writeDrawerHeight,
  type DrawerBounds,
  type StageLayout,
} from "./terminalLayout";
import type { SessionExit } from "./terminalProtocol";
import { drawerFocusOrigin, getDrawerState, useDrawerState } from "./terminalStore";
import type { TerminalThemeMode } from "./terminalTheme";
import { TERMINAL_SHORTCUT_LABEL } from "./TerminalTrigger";
import { mayTakeFocus, TerminalView, type FocusGate, type TerminalDeps } from "./TerminalView";

export type { TerminalDeps } from "./TerminalView";

export interface TerminalPanelProps {
  /** The Captain whose shells these are. */
  readonly missionId: string;
  readonly captainName: string;
  /** True in a room that can span Captains, where the drawer says whose shells it shows. */
  readonly showCaptain: boolean;
  readonly theme: TerminalThemeMode;
  /** The center column, which the drawer measures and whose lower row it sizes. */
  readonly stageRef: RefObject<HTMLElement | null>;
  /** Hides the drawer and hands the keyboard back to the room. */
  readonly onHide: () => void;
  readonly deps: TerminalDeps;
}

type ListState =
  | { readonly kind: "loading" }
  | { readonly kind: "failed"; readonly message: string }
  | ({ readonly kind: "ready" } & TerminalList);

/** The space the screen's margins and scrollbar take from the drawer's body, used to guess a new shell's size. */
const SCREEN_MARGIN_X = 56;
const SCREEN_MARGIN_Y = 62;

/**
 * How long the drawer waits, each time, before it asks the daemon again to forget a shell that was still stopping.
 * why: the daemon ends a stopped shell's jobs over about two seconds, and only once they have ended
 * will it let go of what the shell printed
 */
export const FORGET_AFTER_MS: readonly number[] = [400, 1000, 2000, 4000];

/** What the drawer assumes about its size until it has measured the column, which it does before its first paint. */
const UNMEASURED: StageLayout = { height: 0, min: DRAWER_MIN_PX, max: DRAWER_MAX_PX, cramped: false };

/** Tab numbers, kept for as long as the page lives so a tab keeps its number while the drawer is hidden. */
const ordinalsByMission = new Map<string, ReadonlyMap<string, number>>();

/** Gives every shell a tab number. A shell keeps its number; a new one takes the lowest number that is free. */
function assignOrdinals(missionId: string, sessions: readonly TerminalSession[]): ReadonlyMap<string, number> {
  const known = ordinalsByMission.get(missionId);
  const next = new Map<string, number>();
  for (const session of sessions) {
    const ordinal = known?.get(session.id);
    if (ordinal !== undefined) {
      next.set(session.id, ordinal);
    }
  }
  const used = new Set(next.values());
  const fresh = sessions
    .filter((session) => !next.has(session.id))
    .sort((a, b) => a.created_at.localeCompare(b.created_at));
  let candidate = 1;
  for (const session of fresh) {
    while (used.has(candidate)) {
      candidate += 1;
    }
    next.set(session.id, candidate);
    used.add(candidate);
  }
  ordinalsByMission.set(missionId, next);
  return next;
}

function isRunning(session: TerminalSession): boolean {
  return session.state === "starting" || session.state === "running";
}

function describeError(err: unknown): string {
  if (err instanceof TerminalApiError) {
    return err.hint.length > 0 ? `${err.message} ${err.hint}` : err.message;
  }
  return "The terminal request failed.";
}

interface MenuItem {
  readonly key: string;
  readonly icon: TerminalIconName | null;
  readonly title: string;
  readonly detail?: string;
  /** The full text behind a shortened detail. */
  readonly detailTitle?: string;
  readonly disabled?: boolean;
  readonly danger?: boolean;
  readonly checked?: boolean;
  readonly onSelect: () => void;
}

interface MenuProps {
  readonly label: string;
  readonly items: readonly MenuItem[];
  /** The button that opened the menu. A press on it is left for the button to handle. */
  readonly anchor: RefObject<HTMLElement | null>;
  /** `refocus` is true when the keyboard should go back to the button that opened the menu. */
  readonly onClose: (refocus: boolean) => void;
}

function menuStops(menu: HTMLElement): HTMLElement[] {
  return Array.from(menu.querySelectorAll<HTMLElement>("button")).filter(
    (el) => !(el as HTMLButtonElement).disabled,
  );
}

/** A small menu that opens under the drawer's bar. */
function PopupMenu({ label, items, anchor, onClose }: MenuProps) {
  const menuRef = useRef<HTMLDivElement | null>(null);
  const closeRef = useRef(onClose);
  closeRef.current = onClose;

  useLayoutEffect(() => {
    const menu = menuRef.current;
    const opener = anchor.current;
    if (menu !== null && opener !== null) {
      // why: the menu opens under its button, and stays inside the drawer when that button is near the right edge
      menu.style.left = `max(6px, min(${opener.offsetLeft}px, calc(100% - 290px)))`;
    }
  }, [anchor]);

  useEffect(() => {
    const menu = menuRef.current;
    if (menu !== null) {
      menuStops(menu)[0]?.focus();
    }
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target instanceof Node ? e.target : null;
      if (target !== null && (menuRef.current?.contains(target) || anchor.current?.contains(target))) {
        return;
      }
      closeRef.current(false);
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    return () => document.removeEventListener("pointerdown", onPointerDown, true);
  }, [anchor]);

  const onKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Escape") {
      // why: Escape closes the menu and nothing else; the room behind also listens for it
      e.preventDefault();
      e.stopPropagation();
      onClose(true);
      return;
    }
    if (e.key === "Tab") {
      onClose(false);
      return;
    }
    const stops = menuStops(e.currentTarget);
    if (stops.length === 0) {
      return;
    }
    const at = stops.indexOf(document.activeElement as HTMLElement);
    let to: number | null = null;
    if (e.key === "ArrowDown") {
      to = (at + 1) % stops.length;
    } else if (e.key === "ArrowUp") {
      to = (at - 1 + stops.length) % stops.length;
    } else if (e.key === "Home") {
      to = 0;
    } else if (e.key === "End") {
      to = stops.length - 1;
    }
    if (to !== null) {
      e.preventDefault();
      stops[to]?.focus();
    }
  };

  return (
    <div ref={menuRef} className="terminal-menu" role="menu" aria-label={label} onKeyDown={onKeyDown}>
      <div className="terminal-menu-label">{label}</div>
      {items.map((item) => (
        <button
          key={item.key}
          type="button"
          role="menuitem"
          className={`terminal-menu-item ${item.danger ? "terminal-menu-item-danger" : ""}`}
          data-action={item.key}
          disabled={item.disabled === true}
          onClick={() => {
            onClose(false);
            item.onSelect();
          }}
        >
          <span className="terminal-menu-icon">
            {item.checked ? (
              <TerminalIcon name="check" size={16} />
            ) : item.icon !== null ? (
              <TerminalIcon name={item.icon} size={18} />
            ) : null}
          </span>
          <span className="terminal-menu-text">
            {item.title}
            {item.detail !== undefined && <small title={item.detailTitle}>{item.detail}</small>}
          </span>
        </button>
      ))}
    </div>
  );
}

interface Drag {
  readonly pointerId: number;
  readonly startY: number;
  readonly startHeight: number;
  readonly bounds: DrawerBounds;
  y: number;
  frame: number | null;
  collapsing: boolean;
}

interface SplitterProps {
  readonly missionId: string;
  readonly stageRef: RefObject<HTMLElement | null>;
  readonly layout: StageLayout;
  readonly onHide: () => void;
}

/**
 * The rule between the room and the drawer. Dragging it, or the arrow keys while it has the keyboard,
 * changes how the center column is shared.
 * why: a drag moves the drawer with one style write per frame and nothing is drawn again by React;
 * the height is saved once, when the pointer lets go
 */
function DrawerSplitter({ missionId, stageRef, layout, onHide }: SplitterProps) {
  const gripRef = useRef<HTMLDivElement | null>(null);
  const dragRef = useRef<Drag | null>(null);

  useEffect(
    () => () => {
      const drag = dragRef.current;
      if (drag !== null && drag.frame !== null) {
        cancelAnimationFrame(drag.frame);
      }
      dragRef.current = null;
    },
    [],
  );

  const showCollapsing = (drag: Drag, collapsing: boolean) => {
    if (drag.collapsing === collapsing) {
      return;
    }
    drag.collapsing = collapsing;
    const drawer = gripRef.current?.parentElement ?? null;
    if (collapsing) {
      drawer?.setAttribute("data-collapsing", "");
    } else {
      drawer?.removeAttribute("data-collapsing");
    }
  };

  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    const stage = stageRef.current;
    if (e.button !== 0 || e.isPrimary === false || stage === null || dragRef.current !== null) {
      return;
    }
    e.preventDefault();
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch {
      // a pointer that cannot be captured still drags while it stays over the rule
    }
    dragRef.current = {
      pointerId: e.pointerId,
      startY: e.clientY,
      startHeight: layout.height,
      bounds: drawerBounds(measureStage(stage)),
      y: e.clientY,
      frame: null,
      collapsing: false,
    };
  };

  const onPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (drag === null || e.pointerId !== drag.pointerId) {
      return;
    }
    drag.y = e.clientY;
    if (drag.frame !== null) {
      return;
    }
    drag.frame = requestAnimationFrame(() => {
      drag.frame = null;
      if (dragRef.current !== drag) {
        return;
      }
      const stage = stageRef.current;
      const preview = previewDrag(dragHeight(drag.startHeight, drag.startY, drag.y), drag.bounds);
      if (stage !== null) {
        writeDrawerHeight(stage, preview.height);
      }
      showCollapsing(drag, preview.collapsing);
    });
  };

  /** Ends a drag. A pointer taken away without being lifted keeps the height it reached and never hides the drawer. */
  const finish = (e: ReactPointerEvent<HTMLDivElement>, lifted: boolean) => {
    const drag = dragRef.current;
    if (drag === null || e.pointerId !== drag.pointerId) {
      return;
    }
    dragRef.current = null;
    if (drag.frame !== null) {
      cancelAnimationFrame(drag.frame);
    }
    showCollapsing(drag, false);
    const y = lifted ? e.clientY : drag.y;
    if (Math.abs(y - drag.startY) < 1) {
      return;
    }
    const raw = dragHeight(drag.startHeight, drag.startY, y);
    const outcome = lifted
      ? releaseDrag(raw, drag.bounds)
      : ({ kind: "resize", height: clampDrawerHeight(raw, drag.bounds) } as const);
    if (outcome.kind === "collapse") {
      onHide();
    } else if (outcome.kind === "resize") {
      const stage = stageRef.current;
      if (stage !== null) {
        writeDrawerHeight(stage, outcome.height);
      }
      commitDrawerHeight(missionId, outcome.height);
    }
  };

  const onKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const stage = stageRef.current;
    if (stage === null || e.altKey || e.ctrlKey || e.metaKey) {
      return;
    }
    const outcome = keyboardResize(e.key, e.shiftKey, layout.height, drawerBounds(measureStage(stage)));
    if (outcome === null) {
      return;
    }
    e.preventDefault();
    if (outcome.kind === "collapse") {
      onHide();
    } else if (outcome.kind === "maximize") {
      setDrawerMaximized(missionId, true);
    } else {
      commitDrawerHeight(missionId, outcome.height);
    }
  };

  return (
    <div
      ref={gripRef}
      className="terminal-grip"
      role="separator"
      aria-orientation="horizontal"
      aria-label="Resize terminal"
      aria-valuenow={layout.height}
      aria-valuemin={layout.min}
      aria-valuemax={layout.max}
      tabIndex={0}
      title="Drag to resize. Double-click to reset."
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={(e) => finish(e, true)}
      onPointerCancel={(e) => finish(e, false)}
      onLostPointerCapture={(e) => finish(e, false)}
      onDoubleClick={() => commitDrawerHeight(missionId, null)}
      onKeyDown={onKeyDown}
    />
  );
}

interface RootChoice {
  readonly kind: TerminalRootKind;
  readonly icon: TerminalIconName;
  readonly title: string;
  readonly available: boolean;
  readonly path: string | null;
  readonly missing: string;
}

function rootChoices(roots: TerminalList["roots"]): readonly RootChoice[] {
  return [
    {
      kind: "shared",
      icon: "folder",
      title: "Captain’s shared folder",
      available: roots.shared.available && roots.shared.path !== null,
      path: roots.shared.path,
      missing: "This Captain has no shared folder yet",
    },
    {
      kind: "repo",
      icon: "monitor",
      title: "Project repo",
      available: roots.repo.available && roots.repo.path !== null,
      path: roots.repo.path,
      missing: "This Captain has no project repo",
    },
  ];
}

interface LaunchProps {
  readonly captainName: string;
  readonly choices: readonly RootChoice[];
  readonly busy: boolean;
  readonly focusSeq: number;
  readonly focusGate: FocusGate;
  readonly onLaunch: (root: TerminalRootKind) => void;
}

/**
 * Shown when the Captain has no shell: it names the computer and the folder before anything is started.
 * why: showing the drawer never starts a shell by itself; a shell on the user's own account starts only
 * when they ask for one, with the folder in plain sight
 */
function LaunchCard({ captainName, choices, busy, focusSeq, focusGate, onLaunch }: LaunchProps) {
  const [picked, setPicked] = useState<TerminalRootKind>(
    () => choices.find((choice) => choice.available)?.kind ?? "shared",
  );
  const startButton = useRef<HTMLButtonElement | null>(null);
  const choice = choices.find((c) => c.kind === picked);
  const canStart = choice !== undefined && choice.available && !busy;

  useEffect(() => {
    const button = startButton.current;
    if (button !== null && mayTakeFocus(button, focusGate, focusSeq)) {
      button.focus({ preventScroll: true });
    }
  }, [focusGate, focusSeq]);

  const onChoiceKey = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const open = choices.filter((c) => c.available);
    const at = open.findIndex((c) => c.kind === picked);
    let to: RootChoice | undefined;
    if (e.key === "ArrowDown" || e.key === "ArrowRight") {
      to = open[(at + 1) % open.length];
    } else if (e.key === "ArrowUp" || e.key === "ArrowLeft") {
      to = open[(at - 1 + open.length) % open.length];
    }
    if (to === undefined) {
      return;
    }
    e.preventDefault();
    setPicked(to.kind);
    e.currentTarget.querySelector<HTMLElement>(`[data-root="${to.kind}"]`)?.focus();
  };

  return (
    <form
      className="terminal-launch"
      onSubmit={(e) => {
        e.preventDefault();
        if (canStart) {
          onLaunch(picked);
        }
      }}
    >
      <div className="terminal-launch-card">
        <h3 className="terminal-launch-title">New host shell</h3>
        <p className="terminal-launch-copy">Runs on this computer, as you, for {captainName}.</p>
        <div className="terminal-launch-choices" role="radiogroup" aria-label="Start in" onKeyDown={onChoiceKey}>
          {choices.map((c) => {
            const checked = c.kind === picked;
            return (
              <button
                key={c.kind}
                type="button"
                role="radio"
                aria-checked={checked}
                className={`terminal-launch-choice ${checked ? "terminal-launch-choice-on" : ""}`}
                data-root={c.kind}
                disabled={!c.available}
                tabIndex={checked ? 0 : -1}
                onClick={() => setPicked(c.kind)}
                onKeyDown={(e) => {
                  // why: Enter opens the shell from anywhere in the card; Space is the key that picks a folder
                  if (e.key === "Enter" && canStart) {
                    e.preventDefault();
                    onLaunch(picked);
                  }
                }}
              >
                <span className="terminal-launch-icon">
                  <TerminalIcon name={c.icon} size={18} />
                </span>
                <span className="terminal-launch-text">
                  Host · {c.title}
                  <small title={c.path ?? undefined}>{c.path !== null ? shortenPath(c.path, 56) : c.missing}</small>
                </span>
                <span className="terminal-launch-mark">{checked && <TerminalIcon name="check" size={15} />}</span>
              </button>
            );
          })}
        </div>
        <div className="terminal-launch-foot">
          <p className="terminal-launch-note">
            The folder is where the shell starts, not a limit on it. It can do anything your account can.
          </p>
          <button
            ref={startButton}
            type="submit"
            className="btn-pill btn-pill-accent"
            data-action="open-host-shell"
            disabled={!canStart}
          >
            {busy ? "Opening…" : "Open Host Shell"}
          </button>
        </div>
      </div>
    </form>
  );
}

/**
 * The terminal drawer: the tabs, the bar, and the shell that is showing.
 * why: only the shell on screen has an emulator and a socket; the others keep running in the daemon
 * and are drawn again from what it kept when their tab is picked
 */
export function TerminalPanel({
  missionId,
  captainName,
  showCaptain,
  theme,
  stageRef,
  onHide,
  deps,
}: TerminalPanelProps) {
  const drawer = useDrawerState(missionId);
  const [layout, setLayout] = useState<StageLayout>(UNMEASURED);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const focusGate = useRef<FocusGate>({ opening: true, served: null }).current;
  const [list, setList] = useState<ListState>({ kind: "loading" });
  const [starting, setStarting] = useState<"create" | "restart" | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [menu, setMenu] = useState<"new" | "tabs" | null>(null);
  const [killId, setKillId] = useState<string | null>(null);
  const [killBusy, setKillBusy] = useState(false);
  const listSeq = useRef(0);
  const alive = useRef(true);
  /** Stopped shells this drawer has already asked the daemon to forget, so each is asked for once. */
  const [forgotten] = useState(() => new Set<string>());
  const [forgetTimers] = useState(() => new Set<ReturnType<typeof setTimeout>>());
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const newButton = useRef<HTMLButtonElement | null>(null);
  const tabsButton = useRef<HTMLButtonElement | null>(null);
  const idBase = useId();
  const panelId = `${idBase}-panel`;
  const tabId = (terminalId: string) => `${idBase}-tab-${terminalId}`;
  const { api } = deps;

  const refresh = useCallback(() => {
    listSeq.current += 1;
    const seq = listSeq.current;
    api.list(missionId).then(
      (res) => {
        if (alive.current && seq === listSeq.current) {
          setList({ kind: "ready", ...res });
        }
      },
      (err: unknown) => {
        if (alive.current && seq === listSeq.current) {
          setList({ kind: "failed", message: describeError(err) });
        }
      },
    );
  }, [api, missionId]);

  useEffect(() => {
    alive.current = true;
    refresh();
    return () => {
      alive.current = false;
    };
  }, [refresh]);

  // why: the daemon goes on listing a stopped shell for some minutes, as an ended one; to whoever stopped it, it is gone
  const sessions = useMemo(
    () => (list.kind === "ready" ? list.terminals.filter((s) => !wasStopped(s)) : []),
    [list],
  );
  const ordinals = useMemo(
    () => (list.kind === "ready" ? assignOrdinals(missionId, sessions) : new Map<string, number>()),
    [list.kind, missionId, sessions],
  );
  const tabs = useMemo(
    () => [...sessions].sort((a, b) => (ordinals.get(a.id) ?? 0) - (ordinals.get(b.id) ?? 0)),
    [ordinals, sessions],
  );
  const active = tabs.find((s) => s.id === drawer.activeId) ?? tabs[0] ?? null;
  const activeId = active?.id ?? null;
  const running = sessions.filter(isRunning).length;
  const ready = list.kind === "ready";

  useEffect(() => {
    if (ready) {
      setRunningCount(missionId, running);
      setActiveTerminal(missionId, activeId);
    }
  }, [activeId, missionId, ready, running]);

  /** Asks the daemon, after a wait, to throw away what a stopped shell printed, and again while the shell is still stopping. */
  const forgetLater = useCallback(
    (terminalId: string, attempt: number) => {
      const wait = FORGET_AFTER_MS[attempt];
      if (wait === undefined) {
        return;
      }
      const timer = setTimeout(() => {
        forgetTimers.delete(timer);
        api.kill(terminalId).then(
          (state) => {
            if (state === "closing" && alive.current) {
              forgetLater(terminalId, attempt + 1);
            }
          },
          // a shell that cannot be forgotten now is still dropped by the daemon itself, some minutes after it ended
          () => undefined,
        );
      }, wait);
      forgetTimers.add(timer);
    },
    [api, forgetTimers],
  );

  useEffect(
    () => () => {
      for (const timer of forgetTimers) {
        clearTimeout(timer);
      }
      forgetTimers.clear();
    },
    [forgetTimers],
  );

  // why: a shell stopped from another window, or by the daemon after hours unused, leaves what it printed behind too; nobody will be shown it, so it is thrown away
  useEffect(() => {
    if (list.kind !== "ready") {
      return;
    }
    for (const session of list.terminals) {
      if (!wasStopped(session) || forgotten.has(session.id)) {
        continue;
      }
      forgotten.add(session.id);
      if (session.state === "closing") {
        forgetLater(session.id, 0);
      } else {
        api.kill(session.id).catch(() => undefined);
      }
    }
  }, [api, forgetLater, forgotten, list]);

  const patchSessions = (change: (prev: readonly TerminalSession[]) => readonly TerminalSession[]) => {
    setList((prev) => (prev.kind === "ready" ? { ...prev, terminals: change(prev.terminals) } : prev));
  };

  const removeSession = (terminalId: string) => {
    const at = tabs.findIndex((s) => s.id === terminalId);
    if (terminalId === activeId) {
      setActiveTerminal(missionId, (tabs[at + 1] ?? tabs[at - 1])?.id ?? null);
    }
    patchSessions((prev) => prev.filter((s) => s.id !== terminalId));
  };

  const launch = (root: TerminalRootKind) => {
    if (starting !== null) {
      return;
    }
    const body = bodyRef.current;
    const grid = estimateGrid(
      (body?.clientWidth ?? 0) - SCREEN_MARGIN_X,
      (body?.clientHeight ?? 0) - SCREEN_MARGIN_Y,
    );
    setStarting("create");
    setNotice(null);
    api.create(missionId, root, grid.cols, grid.rows).then(
      (created) => {
        if (!alive.current) {
          return;
        }
        setStarting(null);
        patchSessions((prev) => [...prev.filter((s) => s.id !== created.id), created]);
        setActiveTerminal(missionId, created.id);
        focusDrawer(missionId);
      },
      (err: unknown) => {
        if (!alive.current) {
          return;
        }
        setStarting(null);
        setNotice(describeError(err));
        if (err instanceof TerminalApiError && (err.status === 409 || err.status === 429)) {
          // the daemon knows of shells this view does not
          refresh();
        }
      },
    );
  };

  const restart = (session: TerminalSession, cols: number, rows: number) => {
    if (starting !== null) {
      return;
    }
    setStarting("restart");
    setNotice(null);
    api.restart(session.id, cols, rows).then(
      (fresh) => {
        if (!alive.current) {
          return;
        }
        setStarting(null);
        patchSessions((prev) => prev.map((s) => (s.id === session.id ? fresh : s)));
        setActiveTerminal(missionId, fresh.id);
        focusDrawer(missionId);
      },
      (err: unknown) => {
        if (!alive.current) {
          return;
        }
        setStarting(null);
        setNotice(describeError(err));
        refresh();
      },
    );
  };

  const kill = (session: TerminalSession) => {
    setKillBusy(true);
    const done = (error: string | null) => {
      if (!alive.current) {
        return;
      }
      setKillBusy(false);
      setKillId(null);
      if (error === null) {
        removeSession(session.id);
      } else {
        setNotice(error);
      }
      focusDrawer(missionId);
    };
    api.kill(session.id).then(
      (state) => {
        done(null);
        if (state === "closing" && alive.current && !forgotten.has(session.id)) {
          forgotten.add(session.id);
          forgetLater(session.id, 0);
        }
      },
      // a shell the daemon no longer has is already gone, which is what was asked for
      (err: unknown) => done(err instanceof TerminalApiError && err.status === 404 ? null : describeError(err)),
    );
  };

  const requestKill = (session: TerminalSession) => {
    if (isRunning(session)) {
      setKillId(session.id);
    } else {
      // nothing is running in a finished shell, so closing it only discards what it printed
      kill(session);
    }
  };

  const onExit = useCallback((terminalId: string, exit: SessionExit) => {
    setList((prev) =>
      prev.kind === "ready"
        ? {
            ...prev,
            terminals: prev.terminals.map((s) =>
              s.id === terminalId && s.state !== "exited" ? { ...s, state: "exited", exit } : s,
            ),
          }
        : prev,
    );
  }, []);

  const select = (terminalId: string, refocus: boolean) => {
    setActiveTerminal(missionId, terminalId);
    if (refocus) {
      focusDrawer(missionId);
    }
  };

  const onTabKey = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const at = tabs.findIndex((s) => s.id === activeId);
    let to: TerminalSession | undefined;
    if (e.key === "ArrowRight") {
      to = tabs[(at + 1) % tabs.length];
    } else if (e.key === "ArrowLeft") {
      to = tabs[(at - 1 + tabs.length) % tabs.length];
    } else if (e.key === "Home") {
      to = tabs[0];
    } else if (e.key === "End") {
      to = tabs[tabs.length - 1];
    }
    if (to === undefined) {
      return;
    }
    e.preventDefault();
    select(to.id, false);
    document.getElementById(tabId(to.id))?.focus();
  };

  const closeMenu = (opener: RefObject<HTMLElement | null>) => (refocus: boolean) => {
    setMenu(null);
    if (refocus) {
      opener.current?.focus();
    }
  };

  const maximized = drawer.maximized;

  /** Works out how tall the drawer may be right now, and gives its row that height. */
  const relayout = useCallback(() => {
    const stage = stageRef.current;
    if (stage === null) {
      return;
    }
    const next = stageLayout(getDrawerState(missionId).manualHeight, measureStage(stage));
    writeDrawerHeight(stage, next.height);
    setLayout((prev) =>
      prev.height === next.height && prev.min === next.min && prev.max === next.max && prev.cramped === next.cramped
        ? prev
        : next,
    );
  }, [missionId, stageRef]);

  useLayoutEffect(relayout, [relayout, drawer.manualHeight]);

  // why: the window, the message box and the fonts can all change how much room there is, and only a drawer that is showing needs to know
  useEffect(() => {
    const stage = stageRef.current;
    if (stage === null || typeof ResizeObserver === "undefined") {
      return;
    }
    const sizes = new ResizeObserver(relayout);
    let composer: Element | null = null;
    const watchComposer = () => {
      const now = stage.querySelector(".composer-wrap");
      if (now === composer) {
        return;
      }
      if (composer !== null) {
        sizes.unobserve(composer);
      }
      if (now !== null) {
        sizes.observe(now);
      }
      composer = now;
    };
    sizes.observe(stage);
    watchComposer();
    // why: the message box belongs to whichever room is drawn, and rooms come and go above an open drawer
    const rooms = typeof MutationObserver === "undefined" ? null : new MutationObserver(watchComposer);
    rooms?.observe(stage, { childList: true });
    return () => {
      sizes.disconnect();
      rooms?.disconnect();
    };
  }, [relayout, stageRef]);

  // why: a maximized drawer lies over the room, which stays mounted at its old size underneath; nothing in it may take a click or the keyboard meanwhile
  useLayoutEffect(() => {
    const pane = stageRef.current?.children[0] ?? null;
    if (!maximized || pane === null || pane.contains(rootRef.current)) {
      return;
    }
    pane.setAttribute("inert", "");
    return () => pane.removeAttribute("inert");
  }, [maximized, stageRef]);

  // why: when the drawer goes away with the keyboard inside it, the keyboard goes back to where it came from
  useLayoutEffect(() => {
    const root = rootRef.current;
    return () => {
      const stage = stageRef.current;
      const region = root?.closest(".terminal-region") ?? root;
      if (region === null || !region.contains(document.activeElement)) {
        return;
      }
      const origin = drawerFocusOrigin();
      // once the room is back on the page: a maximized drawer keeps it unreachable until this redraw is done
      queueMicrotask(() => {
        const target =
          origin instanceof HTMLElement && origin.isConnected && !region.contains(origin)
            ? origin
            : (stage?.querySelector<HTMLElement>(".composer-shell textarea") ?? null);
        target?.focus({ preventScroll: true });
      });
    };
  }, [stageRef]);

  const showBody = maximized || !layout.cramped;
  const choices = ready ? rootChoices(list.roots) : [];
  const atLimit = ready && running >= list.limits.mission;
  const canAdd = ready && list.enabled && starting === null && !atLimit && choices.some((c) => c.available);
  const killTarget = killId === null ? null : (sessions.find((s) => s.id === killId) ?? null);
  const activeOrdinal = active === null ? 0 : (ordinals.get(active.id) ?? 0);

  const newItems: MenuItem[] = choices.map((c) => ({
    key: `new-${c.kind}`,
    icon: c.icon,
    title: `Host · ${c.title}`,
    detail: c.path !== null ? shortenPath(c.path, 36) : c.missing,
    ...(c.path !== null ? { detailTitle: c.path } : {}),
    disabled: !c.available,
    onSelect: () => launch(c.kind),
  }));
  const tabItems: MenuItem[] = [
    ...tabs.map((s) => ({
      key: `tab-${s.id}`,
      icon: "monitor" as const,
      title: `${ordinals.get(s.id) ?? 0}: ${tabLabel(s)}`,
      checked: s.id === activeId,
      onSelect: () => select(s.id, true),
    })),
    ...(active !== null
      ? [
          {
            key: "kill-active",
            icon: "kill" as const,
            title: `${isRunning(active) ? "Kill" : "Close"} terminal ${activeOrdinal}`,
            danger: true,
            onSelect: () => requestKill(active),
          },
        ]
      : []),
  ];

  return (
    <div
      ref={rootRef}
      className="terminal-drawer"
      data-cramped={layout.cramped && !maximized ? "" : undefined}
      data-maximized={maximized ? "" : undefined}
    >
      {!maximized && !layout.cramped && (
        <DrawerSplitter missionId={missionId} stageRef={stageRef} layout={layout} onHide={onHide} />
      )}
      <div className="terminal-toolbar">
        <div
          className="terminal-tabs"
          role="tablist"
          aria-label={`Terminals for ${captainName}`}
          onKeyDown={onTabKey}
        >
          {tabs.map((s) => {
            const selected = s.id === activeId;
            const label = `${ordinals.get(s.id) ?? 0}: ${tabLabel(s)}`;
            return (
              <button
                key={s.id}
                type="button"
                role="tab"
                id={tabId(s.id)}
                className={`terminal-tab ${selected ? "terminal-tab-on" : ""} ${isRunning(s) ? "" : "terminal-tab-ended"}`}
                aria-selected={selected}
                aria-controls={selected && showBody ? panelId : undefined}
                tabIndex={selected ? 0 : -1}
                title={`${label} — Host · ${s.initial_cwd}${isRunning(s) ? "" : " (exited)"}`}
                onClick={() => select(s.id, true)}
              >
                <TerminalIcon name="monitor" size={15} />
                <span className="terminal-tab-label">{label}</span>
              </button>
            );
          })}
        </div>
        {tabs.length > 1 && (
          <button
            ref={tabsButton}
            type="button"
            className="terminal-action terminal-tabs-more"
            aria-label={`Choose a terminal, ${tabs.length} open`}
            aria-haspopup="menu"
            aria-expanded={menu === "tabs"}
            title="Choose a terminal"
            onClick={() => setMenu(menu === "tabs" ? null : "tabs")}
          >
            <span className="terminal-tabs-count">{tabs.length}</span>
            <TerminalIcon name="down" size={11} />
          </button>
        )}
        {!layout.cramped || maximized ? (
          <button
            ref={newButton}
            type="button"
            className="terminal-action terminal-new"
            data-action="new-terminal"
            aria-label="New terminal"
            aria-haspopup="menu"
            aria-expanded={menu === "new"}
            disabled={!canAdd}
            title={
              atLimit
                ? `This Captain already has ${list.limits.mission} shells running, the most allowed`
                : "New terminal"
            }
            onClick={() => setMenu(menu === "new" ? null : "new")}
          >
            <TerminalIcon name="plus" size={17} />
            <TerminalIcon name="down" size={11} />
          </button>
        ) : null}
        <div className="terminal-actions">
          {active !== null && (
            <>
              <button
                type="button"
                className="terminal-action terminal-action-kill"
                data-action="kill-terminal"
                aria-label={`${isRunning(active) ? "Kill" : "Close"} terminal ${activeOrdinal}`}
                title={
                  isRunning(active)
                    ? `Kill terminal ${activeOrdinal}: stops the shell and its jobs`
                    : `Close terminal ${activeOrdinal}: discards what it printed`
                }
                onClick={() => requestKill(active)}
              >
                <TerminalIcon name="kill" size={16} />
              </button>
              <span className="terminal-actions-rule" aria-hidden="true" />
            </>
          )}
          <button
            type="button"
            className="terminal-action"
            data-action={maximized ? "restore-terminal" : "maximize-terminal"}
            aria-label={maximized ? "Restore terminal size" : "Maximize terminal"}
            title={maximized ? "Restore" : "Maximize"}
            onClick={() => setDrawerMaximized(missionId, !maximized)}
          >
            <TerminalIcon name={maximized ? "restore" : "maximize"} size={16} />
          </button>
          <button
            type="button"
            className="terminal-action"
            data-action="hide-terminal"
            aria-label={`Hide terminal (${TERMINAL_SHORTCUT_LABEL})`}
            title={`Hide · ${TERMINAL_SHORTCUT_LABEL}. Shells keep running; one left hidden and idle for 8 hours is stopped.`}
            onClick={onHide}
          >
            <TerminalIcon name="hide" size={17} />
          </button>
        </div>
        {menu === "new" && (
          <PopupMenu label="New terminal" items={newItems} anchor={newButton} onClose={closeMenu(newButton)} />
        )}
        {menu === "tabs" && (
          <PopupMenu label="Terminals" items={tabItems} anchor={tabsButton} onClose={closeMenu(tabsButton)} />
        )}
      </div>
      {notice !== null && showBody && (
        <div className="terminal-notice" role="alert">
          <span>{notice}</span>
          <button type="button" className="terminal-exit" onClick={() => setNotice(null)}>
            <b>Dismiss</b>
          </button>
        </div>
      )}
      {showBody && (
        <div ref={bodyRef} className="terminal-body">
          {list.kind === "loading" ? (
            <p className="terminal-empty">Looking for this Captain’s shells…</p>
          ) : list.kind === "failed" ? (
            <div className="terminal-empty" role="alert">
              <p>{list.message}</p>
              <button type="button" className="btn-pill" data-action="retry-list" onClick={refresh}>
                Try again
              </button>
            </div>
          ) : !list.enabled ? (
            <p className="terminal-empty">The terminal is turned off on this daemon.</p>
          ) : active === null ? (
            <LaunchCard
              captainName={captainName}
              choices={choices}
              busy={starting === "create"}
              focusSeq={drawer.focusSeq}
              focusGate={focusGate}
              onLaunch={launch}
            />
          ) : (
            <TerminalView
              key={`${active.id}:${active.generation}`}
              session={active}
              missionId={missionId}
              theme={theme}
              focusSeq={drawer.focusSeq}
              focusGate={focusGate}
              tabId={tabId(active.id)}
              panelId={panelId}
              restarting={starting === "restart"}
              owner={showCaptain ? captainName : null}
              deps={deps}
              onExit={onExit}
              onGone={refresh}
              onConflict={refresh}
              onRestart={restart}
            />
          )}
        </div>
      )}
      {killTarget !== null && (
        <KillDialog
          ordinal={ordinals.get(killTarget.id) ?? 0}
          shell={shellName(killTarget.shell)}
          path={killTarget.initial_cwd}
          shortPath={shortenPath(killTarget.initial_cwd)}
          busy={killBusy}
          onConfirm={() => kill(killTarget)}
          onCancel={() => {
            setKillId(null);
            focusDrawer(missionId);
          }}
        />
      )}
    </div>
  );
}
