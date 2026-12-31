import {
  Component,
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  type CSSProperties,
  type ReactNode,
} from "react";
import { settleViewportResize } from "../lib/scrollAnchor";
import { decideTerminalToggle } from "./terminalShortcut";
import { TERMINAL_HEIGHT_PROPERTY, TERMINAL_WANT_PROPERTY } from "./terminalStage";
import { getDrawerState, hideDrawer, openDrawer, useDrawerState } from "./terminalStore";
import { TerminalRoomContext } from "./TerminalTrigger";

const OVERLAY_SELECTOR = '.modal-backdrop, [aria-modal="true"]';

// why: the emulator is large and most visits never open a terminal, so its code and styles are fetched the first time the drawer is shown and not a moment before
const loadDrawer = () => import("./TerminalDrawer");
let Drawer = lazy(loadDrawer);

interface Props {
  /** The Captain whose room is open. The drawer shows that Captain's shells. */
  readonly missionId: string | null;
  readonly captainName: string;
  /** True in a room that can span Captains, where the drawer says whose shells it shows. */
  readonly showCaptain?: boolean;
  /** True when the daemon offers a terminal to this browser. */
  readonly enabled: boolean;
  readonly theme: "dark" | "light";
  /** The room: a chat, or a conversation between two agents. */
  readonly children: ReactNode;
}

interface BoundaryProps {
  readonly onHide: () => void;
  readonly children: ReactNode;
}

/** Keeps a drawer that failed to load, or broke while drawing, from taking the room down with it. */
class DrawerBoundary extends Component<BoundaryProps, { readonly failed: boolean }> {
  override state = { failed: false };

  static getDerivedStateFromError(): { readonly failed: boolean } {
    return { failed: true };
  }

  override componentDidCatch(): void {
    // the next time the drawer is shown, loading it is tried again
    Drawer = lazy(loadDrawer);
  }

  override render(): ReactNode {
    if (!this.state.failed) {
      return this.props.children;
    }
    return (
      <div className="terminal-placeholder" role="alert">
        The terminal could not be loaded.
        <button type="button" className="btn-pill" onClick={this.props.onHide}>
          Hide
        </button>
      </div>
    );
  }
}

/**
 * The center column: the room, and below it the terminal drawer once it is shown.
 * why: the drawer sits under the whole room, message box included, so opening it never splits a form
 * or moves a rail, and a hidden drawer costs the page one key listener and nothing else
 */
export function RoomStage({ missionId, captainName, showCaptain = false, enabled, theme, children }: Props) {
  const activeMissionId = enabled ? missionId : null;
  const drawer = useDrawerState(activeMissionId);
  /** The Captain whose drawer is showing, or null while it is hidden. */
  const shownMissionId = drawer.open ? activeMissionId : null;
  const stageRef = useRef<HTMLDivElement | null>(null);
  const wasShown = useRef(false);
  const room = useMemo(() => ({ missionId: activeMissionId }), [activeMissionId]);
  const hide = useCallback(() => {
    if (activeMissionId !== null) {
      hideDrawer(activeMissionId);
    }
  }, [activeMissionId]);

  // why: showing or hiding the drawer changes how tall the room is, and a reader at the newest message is put back there before the next paint
  useLayoutEffect(() => {
    const stage = stageRef.current;
    const shown = shownMissionId !== null;
    if (stage === null || shown === wasShown.current) {
      return;
    }
    wasShown.current = shown;
    if (!shown) {
      // the drawer measured the column and set an exact height; a hidden drawer has none
      stage.style.removeProperty(TERMINAL_HEIGHT_PROPERTY);
    }
    settleViewportResize();
  }, [shownMissionId]);

  useEffect(() => {
    if (activeMissionId === null) {
      return;
    }
    const onKeyDown = (e: KeyboardEvent) => {
      // why: a dialog owns the keyboard while it is open, and so does the file inspector while a key is pressed in it
      const decision = decideTerminalToggle(
        e,
        () =>
          document.querySelector(OVERLAY_SELECTOR) !== null ||
          (e.target instanceof Element && e.target.closest(".file-inspector-pane") !== null),
      );
      if (decision === "pass") {
        return;
      }
      // why: the chord is the drawer's own, so neither the shell nor a page shortcut may act on it
      e.preventDefault();
      e.stopPropagation();
      if (decision === "swallow") {
        return;
      }
      if (getDrawerState(activeMissionId).open) {
        hideDrawer(activeMissionId);
      } else {
        openDrawer(activeMissionId);
      }
    };
    // why: on the way down, before the emulator can send the key to the shell
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [activeMissionId]);

  return (
    <TerminalRoomContext.Provider value={room}>
      <div
        ref={stageRef}
        className="room-stage"
        data-terminal={shownMissionId === null ? undefined : drawer.maximized ? "max" : "open"}
        style={
          shownMissionId !== null && drawer.manualHeight !== null
            ? ({ [TERMINAL_WANT_PROPERTY]: `${drawer.manualHeight}px` } as CSSProperties)
            : undefined
        }
      >
        {children}
        {shownMissionId !== null && (
          <section className="terminal-region" aria-label="Terminal">
            <DrawerBoundary onHide={hide}>
              <Suspense fallback={<div className="terminal-placeholder">Opening terminal…</div>}>
                <Drawer
                  key={shownMissionId}
                  missionId={shownMissionId}
                  captainName={captainName}
                  showCaptain={showCaptain}
                  theme={theme}
                  stageRef={stageRef}
                  onHide={hide}
                />
              </Suspense>
            </DrawerBoundary>
          </section>
        )}
      </div>
    </TerminalRoomContext.Provider>
  );
}
