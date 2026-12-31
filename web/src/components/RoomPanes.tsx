import { Activity, useLayoutEffect, useRef, type ReactNode } from "react";
import { CHAT_WINDOW_TAIL_MAX } from "../lib/chatWindow";
import type { RoomStore } from "../lib/roomStore";
import { getRoomUi } from "../lib/roomUiState";

/** How many rooms stay drawn: the one on screen, and those that were on screen just before it. */
export const ROOM_PANES = 3;

/** One room that is drawn. A slot keeps its page elements when another room takes it over. */
export interface RoomPane {
  readonly slot: number;
  readonly roomKey: string;
  readonly room: ReactNode;
}

/**
 * The rooms to keep drawn once `roomKey` is on screen, that one first and then the ones left most
 * recently. A null `roomKey` puts none of them on screen. `keeps` says whether a room may stay drawn
 * out of sight; the slot of one that may not is the first to be given to a room not drawn yet.
 */
export function nextPanes(
  prev: readonly RoomPane[],
  roomKey: string | null,
  room: ReactNode,
  keeps: (roomKey: string) => boolean,
): readonly RoomPane[] {
  const kept = prev.filter((p) => p.roomKey !== roomKey && keeps(p.roomKey));
  if (roomKey === null) {
    return kept;
  }
  const here = prev.find((p) => p.roomKey === roomKey);
  if (here) {
    return [{ ...here, room }, ...kept];
  }
  const stay = kept.slice(0, ROOM_PANES - 1);
  const taken = new Set(stay.map((p) => p.slot));
  const free =
    prev.find((p) => !taken.has(p.slot))?.slot ??
    Array.from({ length: ROOM_PANES }, (_, slot) => slot).find((slot) => !taken.has(slot))!;
  return [{ slot: free, roomKey, room }, ...stay];
}

function isMessageBox(el: Element | null): boolean {
  return (el?.closest(".composer-input") ?? null) !== null;
}

/**
 * Shows one room and keeps the ones opened just before it drawn out of sight, so that going back to one
 * only has to show it. A room out of sight is as it was when it was left: it runs no timers, listens for
 * no keys, and catches up with its messages when it is shown again.
 */
export function RoomPanes({
  rooms,
  roomKey,
  children,
}: {
  readonly rooms: RoomStore;
  /** The room on screen, or null while something else takes its place. */
  readonly roomKey: string | null;
  /** The room on screen, drawn. */
  readonly children: ReactNode;
}) {
  const panes = useRef<readonly RoomPane[]>([]);
  const lastKey = useRef(roomKey);
  const wasTyping = useRef(false);

  if (lastKey.current !== roomKey) {
    lastKey.current = roomKey;
    // why: once the room is out of sight the browser no longer says which box had the keyboard
    wasTyping.current = typeof document !== "undefined" && isMessageBox(document.activeElement);
  }
  panes.current = nextPanes(
    panes.current,
    roomKey,
    children,
    (key) =>
      rooms.get(key) !== null &&
      // why: a long stretch of history costs more to keep in the page than to draw again, and a question half asked is not kept at all
      getRoomUi(key, "drawnRows", 0) <= CHAT_WINDOW_TAIL_MAX &&
      getRoomUi<string | null>(key, "killModalMode", null) === null &&
      !getRoomUi(key, "spindownModalOpen", false),
  );
  const shown = panes.current;
  const keptKeys = shown.map((p) => p.roomKey).join("\n");

  useLayoutEffect(() => {
    rooms.keep(keptKeys === "" ? [] : keptKeys.split("\n"));
  }, [rooms, keptKeys]);
  useLayoutEffect(() => () => rooms.keep([]), [rooms]);

  // why: the message box keeps the keyboard when a shortcut opens another room, as if it were one box
  useLayoutEffect(() => {
    if (wasTyping.current && roomKey !== null) {
      wasTyping.current = false;
      // the room on screen comes first in the page
      document
        .querySelector<HTMLElement>(".room-stage .chat-pane .composer-input")
        ?.focus({ preventScroll: true });
    }
  }, [roomKey]);

  return (
    <>
      {shown.map((p) => (
        <Activity key={p.slot} mode={p.roomKey === roomKey ? "visible" : "hidden"}>
          {p.room}
        </Activity>
      ))}
    </>
  );
}
