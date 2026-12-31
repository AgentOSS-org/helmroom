// why: stands in for the terminal drawer where the stage loads it on demand; see stubTerminalDrawer.ts.
// It draws the few parts the stage and the room can tell apart, and records what it was handed.
import { createElement, useEffect } from "react";
import { drawerLoadGate, fakeDrawer, type DrawerProps } from "./stubTerminalDrawer";

// a test can hold the load back to see what the page shows while the drawer's code is on its way
const gate = drawerLoadGate();
if (gate !== null) {
  await gate;
}

export default function FakeTerminalDrawer(props: DrawerProps) {
  if (fakeDrawer.failing) {
    throw new Error("The stand-in drawer was told to break.");
  }
  fakeDrawer.props.push(props);
  useEffect(() => {
    fakeDrawer.mounts += 1;
    return () => {
      fakeDrawer.unmounts += 1;
    };
  }, []);
  return createElement(
    "div",
    { className: "terminal-drawer", "data-mission": props.missionId },
    createElement("div", { className: "terminal-screen-host", "data-terminal-screen": "" }),
    createElement("button", { type: "button", "data-action": "hide-terminal", onClick: props.onHide }, "Hide"),
  );
}
