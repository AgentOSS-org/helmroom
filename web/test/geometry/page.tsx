// why: the real banner and sheet with the real styles and font, in a pane whose width the check can choose
import { useState } from "react";
import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import type { MissionProgress } from "../../src/api/types";
import "../../src/styles/tokens.css";
import "../../src/styles/console.css";
import "../../src/styles/progress.css";
import { MissionProgressBanner, MissionProgressSheet } from "../../src/components/MissionProgressBanner";
import { longProgress } from "../helpers/longProgressFixture";

interface View {
  readonly width: number;
  readonly open: boolean;
  readonly progress: MissionProgress | null;
}

let show: (view: View) => void = () => {};

function Page() {
  const [view, setView] = useState<View>({ width: 946, open: false, progress: longProgress() });
  show = setView;
  return (
    <div style={{ display: "flex", width: view.width, height: 860 }}>
      <section className="chat-pane" style={{ flex: 1 }}>
        <MissionProgressBanner
          progress={view.progress}
          hillclimbEnabled
          captainName="Longhaul"
          sheetOpen={view.open}
          onToggleSheet={() => {}}
          onOpenRoleRouting={() => {}}
        />
        <div className="chat-body-stage">
          <MissionProgressSheet
            progress={view.progress}
            open={view.open}
            onClose={() => {}}
            onOpenRoleRouting={() => {}}
          />
        </div>
      </section>
    </div>
  );
}

createRoot(document.getElementById("root")!).render(<Page />);

/** Two frames: one for the sizes to be noticed, one for what follows from them to be drawn. */
const settled = () =>
  new Promise<void>((done) => {
    requestAnimationFrame(() => requestAnimationFrame(() => done()));
  });

Object.assign(window, {
  fontsLoaded: () =>
    Promise.all([
      document.fonts.load('400 12px "Instrument Sans"'),
      document.fonts.load('700 12px "Instrument Sans"'),
    ]).then((faces) => faces.flat().length),
  async showView(width: number, open: boolean, slots?: MissionProgress["slots"] | null) {
    const progress = slots === null ? null : { ...longProgress(), ...(slots ? { slots } : {}) };
    flushSync(() => show({ width, open, progress }));
    await settled();
  },
  /** Clicks the last element that matches and has these words. */
  async clickOn(selector: string, words = "") {
    const el = [...document.querySelectorAll<HTMLElement>(selector)]
      .filter((e) => e.textContent?.includes(words))
      .at(-1);
    if (!el) throw new Error(`Nothing to click: ${selector} ${words}`);
    flushSync(() => el.click());
    await settled();
  },
});
