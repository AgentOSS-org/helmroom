import { TERMINAL_LAYOUT_STORAGE_KEY, getDrawerState, updateDrawer, type DrawerState } from "./terminalStore";

/** Layouts are kept for this many Captains; the one used longest ago is dropped first. */
export const REMEMBERED_MISSIONS = 48;

/** What is kept in the browser for one Captain between visits: the height, the tab, and when it was last used. */
interface KeptLayout {
  readonly h?: number;
  readonly tab?: string;
  readonly at: number;
}

function readKept(): Map<string, KeptLayout> {
  const kept = new Map<string, KeptLayout>();
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(TERMINAL_LAYOUT_STORAGE_KEY) ?? "0");
    for (const [missionId, value] of Object.entries(parsed && typeof parsed === "object" ? parsed : {})) {
      const { h, tab, at } = (value ?? {}) as { h?: unknown; tab?: unknown; at?: unknown };
      kept.set(missionId, {
        ...(typeof h === "number" && h > 0 ? { h } : {}),
        ...(typeof tab === "string" && tab.length > 0 ? { tab } : {}),
        at: typeof at === "number" ? at : 0,
      });
    }
  } catch {
    return kept;
  }
  return kept;
}

/** Writes one Captain's height and tab to the browser, so they are there after a reload. */
function keep(missionId: string, state: DrawerState): void {
  const all = readKept();
  all.delete(missionId);
  const newestFirst = [...all.entries()].sort((a, b) => b[1].at - a[1].at);
  if (state.manualHeight !== null || state.activeId !== null) {
    // why: the layout being written is the one used last whatever the clock says, so it goes first and is stamped after every other; a clock that stood still or was set back must not make it the one dropped
    newestFirst.unshift([
      missionId,
      {
        ...(state.manualHeight !== null ? { h: state.manualHeight } : {}),
        ...(state.activeId !== null ? { tab: state.activeId } : {}),
        at: Math.max(Date.now(), (newestFirst[0]?.[1].at ?? 0) + 1),
      },
    ]);
  }
  newestFirst.length = Math.min(newestFirst.length, REMEMBERED_MISSIONS);
  try {
    if (newestFirst.length === 0) {
      localStorage.removeItem(TERMINAL_LAYOUT_STORAGE_KEY);
    } else {
      localStorage.setItem(TERMINAL_LAYOUT_STORAGE_KEY, JSON.stringify(Object.fromEntries(newestFirst)));
    }
  } catch {
    // a browser that refuses storage still has the layout for as long as the page lives
    return;
  }
}

/** A maximized drawer lies over the room, which keeps its size underneath. */
export function setDrawerMaximized(missionId: string, maximized: boolean): void {
  updateDrawer(missionId, { maximized });
}

/** Asks the open drawer to take the keyboard again, for example after a dialog closes. */
export function focusDrawer(missionId: string): void {
  updateDrawer(missionId, { focusSeq: getDrawerState(missionId).focusSeq + 1 });
}

/** Keeps the height a drag ended at, or forgets it with null. Called once per drag, when the pointer lets go. */
export function commitDrawerHeight(missionId: string, height: number | null): void {
  keep(missionId, updateDrawer(missionId, { manualHeight: height === null ? null : Math.round(height) }));
}

export function setActiveTerminal(missionId: string, terminalId: string | null): void {
  if (getDrawerState(missionId).activeId !== terminalId) {
    keep(missionId, updateDrawer(missionId, { activeId: terminalId }));
  }
}

/** Records how many shells are running, as last heard from the daemon. */
export function setRunningCount(missionId: string, running: number | null): void {
  updateDrawer(missionId, { running });
}
