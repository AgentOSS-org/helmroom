import { memo } from "react";
import "./terminal.css";
import { createTerminalApi } from "./terminalApi";
import type { SocketHandlers } from "./terminalController";
import { isMacPlatform } from "./terminalKeys";
import { TerminalPanel, type TerminalDeps, type TerminalPanelProps } from "./TerminalPanel";
import { createEmulator, whenTerminalFontReady } from "./xtermEmulator";

const api = createTerminalApi();

/**
 * Opens one terminal socket on the daemon that served the page.
 * why: the ticket travels as a subprotocol, because a browser cannot set headers on a socket and a
 * ticket in the address would end up in logs
 */
function openSocket(terminalId: string, protocols: readonly string[], handlers: SocketHandlers) {
  const socket = new WebSocket(api.socketUrl(terminalId), [...protocols]);
  socket.binaryType = "arraybuffer";
  let live = true;
  const closed = () => {
    if (live) {
      live = false;
      handlers.onClose();
    }
  };
  socket.onmessage = (e: MessageEvent<unknown>) => {
    if (live) {
      handlers.onMessage(e.data);
    }
  };
  socket.onclose = closed;
  socket.onerror = closed;
  return {
    send(data: string | Uint8Array) {
      socket.send(data as string | Uint8Array<ArrayBuffer>);
    },
    close() {
      live = false;
      socket.close(1000);
    },
  };
}

const deps: TerminalDeps = {
  api,
  createEmulator,
  openSocket,
  whenFontReady: whenTerminalFontReady,
  mac: isMacPlatform(navigator),
  // why: a web view may withhold the clipboard; the drawer then falls back to the browser's own paste and copy
  clipboard: typeof navigator.clipboard?.readText === "function" ? navigator.clipboard : null,
};

/**
 * The terminal drawer with its real parts: the emulator, the daemon's terminal routes and a socket.
 * why: this file is the only way into the emulator, and it is only ever imported on demand, so a page
 * that never shows the drawer never fetches any of it
 */
export default memo(function TerminalDrawer(props: Omit<TerminalPanelProps, "deps">) {
  return <TerminalPanel {...props} deps={deps} />;
});
