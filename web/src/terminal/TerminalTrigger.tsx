import { createContext, memo, useContext } from "react";
import { openDrawer, useDrawerState } from "./terminalStore";

/** What a room is told about the terminal by the stage it is drawn in. */
export interface TerminalRoom {
  /** The Captain whose shells the drawer shows. Null where the terminal is not offered. */
  readonly missionId: string | null;
}

export const TerminalRoomContext = createContext<TerminalRoom>({ missionId: null });

/** The shortcut that shows and hides the drawer, as it is written on a key. */
export const TERMINAL_SHORTCUT_LABEL = "Ctrl+`";

/**
 * The quiet button that shows the terminal drawer. It is drawn only while the drawer is hidden.
 * why: it shows the number of shells the drawer last heard of and never asks the daemon itself, so a
 * room with its drawer hidden makes no terminal request at all
 */
export const TerminalTrigger = memo(function TerminalTrigger() {
  const { missionId } = useContext(TerminalRoomContext);
  const drawer = useDrawerState(missionId);
  if (missionId === null || drawer.open) {
    return null;
  }
  const running = drawer.running ?? 0;
  const label = `Show terminal (${TERMINAL_SHORTCUT_LABEL})`;
  return (
    <button
      type="button"
      className="btn-pill btn-pill-subtle terminal-trigger"
      aria-label={label}
      aria-keyshortcuts="Control+`"
      title={running > 0 ? `${label} · ${running} running when last shown` : label}
      onClick={() => openDrawer(missionId)}
    >
      <svg viewBox="0 0 24 24" aria-hidden="true">
        <path d="M4 5L11 12L4 19M12 19H20" />
      </svg>
      <span className="terminal-trigger-label">Terminal</span>
      {running > 0 && (
        <span className="terminal-trigger-count">
          <i />
          {running}
          <span className="terminal-trigger-label">running</span>
        </span>
      )}
      <kbd>{TERMINAL_SHORTCUT_LABEL}</kbd>
    </button>
  );
});
