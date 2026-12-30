import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { ChatCard, MissionProgress, RespondChatCardRequest } from "../src/api/types";
import { installFakeDom } from "./helpers/fakeDom";
import {
  buildProgressSheetTabs,
  computeChartBounds,
  computeSparklinePoints,
  overviewPanelsForProgress,
  sameChatCard,
} from "../src/lib/progress";

const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { MissionProgressBanner, MissionProgressSheet } = await import(
  "../src/components/MissionProgressBanner"
);
const { ChatCardBlock } = await import("../src/components/ChatCardBlock");

const mounted: Array<() => Promise<void>> = [];
afterEach(async () => {
  for (const unmount of mounted.splice(0)) {
    await unmount();
  }
});

async function renderInto(element: ReturnType<typeof createElement>) {
  const container = win.document.createElement("div");
  win.document.body.appendChild(container);
  const root = createRoot(container as unknown as Element);
  await act(async () => {
    root.render(element);
  });
  mounted.push(async () => {
    await act(async () => {
      root.unmount();
    });
    container.remove();
  });
  return container;
}

const REMNANT_PROGRESS: MissionProgress = {
  workspace_id: "ws-default",
  mission_id: "m-remnant",
  title: "Memory Accuracy",
  sparkline: { kind: "line", values: [48, 52, 56, 61] },
  slots: [
    { label: "Leaderboard", value: "#1 of 7", delta: "61% (+13%)", tone: "ok" },
    { label: "Active experiments", value: "1 ready · 3 testing", tone: "accent" },
    { label: "Final exams", value: "5 of 5 sealed", tone: "warn", locked: true },
  ],
  chart: {
    title: "Accuracy at 100K memory scale",
    subtitle: "9.3 ms lookup",
    unit: "%",
    points: [
      { label: "Dec 23", value: 48 },
      { label: "Today", value: 61, note: "61% today" },
    ],
    baselines: [{ label: "Best rival", value: 54 }],
  },
  ideas: [
    {
      id: "multihop",
      title: "Multi-hop memory",
      summary: "Solved 24 more hard questions.",
      status_label: "Ready for you",
      tone: "ok",
    },
  ],
  learnings: [],
  splits: [
    {
      id: "vault",
      step: 1,
      title: "Final exam",
      subtitle: "Hidden from agents",
      status_label: "Sealed",
      tone: "warn",
      sealed: true,
      vault_path: "study/holdout_vault",
    },
  ],
  paused: false,
  updated_by: "Remnant",
  updated_at: 1_800_000_000,
};

const LAUNCH_PROGRESS: MissionProgress = {
  workspace_id: "ws-default",
  mission_id: "m-launch",
  title: "Launch Playbook",
  sparkline: { kind: "pips", filled: 11, total: 12 },
  slots: [
    { label: "Round 1 drafts", value: "11 of 12 sets", delta: "ready to pick", tone: "ok" },
  ],
  chart: null,
  ideas: [],
  learnings: [
    {
      id: "oss",
      title: "Open-source / GitHub gift in post",
      impact_label: "+44% lift",
      bar_pct: 90,
      verdict: "proven",
    },
  ],
  splits: [
    {
      id: "final",
      step: 3,
      title: "Final exam",
      subtitle: "79 unseen pairs",
      status_label: "Sealed",
      tone: "warn",
      sealed: true,
      vault_path: "study/holdout_vault",
    },
  ],
  paused: false,
  updated_by: "Launch Master",
  updated_at: 1_800_000_000,
};

describe("progress and interactive chat cards helpers", () => {
  it("builds dynamic tabs matching only populated sections", () => {
    const remnantTabs = buildProgressSheetTabs(REMNANT_PROGRESS);
    assert.deepEqual(
      remnantTabs.map((t) => t.id),
      ["overview", "ideas", "splits"],
    );
    assert.deepEqual(overviewPanelsForProgress(REMNANT_PROGRESS), ["chart", "ideas"]);

    const launchTabs = buildProgressSheetTabs(LAUNCH_PROGRESS);
    assert.deepEqual(
      launchTabs.map((t) => t.id),
      ["overview", "learnings", "splits"],
    );
    assert.deepEqual(overviewPanelsForProgress(LAUNCH_PROGRESS), ["learnings", "splits"]);
  });

  it("computes chart bounds including baselines and sparkline coordinates cleanly", () => {
    const bounds = computeChartBounds(REMNANT_PROGRESS.chart!);
    assert.ok(bounds.min <= 48);
    assert.ok(bounds.max >= 61);
    assert.equal(bounds.ticks.length, 4);

    const pts = computeSparklinePoints([48, 52, 61], 56, 22);
    assert.equal(pts.length, 3);
    assert.ok(pts[0]!.y > pts[2]!.y, "higher values map closer to top of SVG");

    const single = computeSparklinePoints([50], 56, 22);
    assert.equal(single.length, 1);
  });

  it("detects card status and response transitions via sameChatCard", () => {
    const base: ChatCard = {
      id: "card-1",
      workspace_id: "ws-default",
      mission_id: "m-1",
      message_id: "msg-1",
      kind: "decision",
      status: "open",
      title: "Promote?",
      created_by: "Remnant",
      created_at: 100,
      updated_at: 100,
    };
    assert.equal(sameChatCard(base, { ...base }), true);
    assert.equal(sameChatCard(base, { ...base, status: "resolved", updated_at: 105 }), false);
    assert.equal(sameChatCard(null, undefined), true);
    assert.equal(sameChatCard(base, null), false);
  });
});

describe("MissionProgressBanner and ChatCardBlock rendering", () => {
  it("renders zero DOM elements when progress is null (zero-tax for normal Captains)", async () => {
    const container = await renderInto(
      createElement(MissionProgressBanner, {
        progress: null,
        sheetOpen: false,
        onToggleSheet: () => {},
      }),
    );
    assert.equal(container.childNodes.length, 0);
  });

  it("renders structured banner slots and opens the pop-down sheet with pause toggle", async () => {
    let toggledPause: boolean | null = null;
    const container = await renderInto(
      createElement(
        "div",
        null,
        createElement(MissionProgressBanner, {
          progress: REMNANT_PROGRESS,
          sheetOpen: true,
          onToggleSheet: () => {},
        }),
        createElement(MissionProgressSheet, {
          progress: REMNANT_PROGRESS,
          open: true,
          onClose: () => {},
          onTogglePauseFleet: async (paused) => {
            toggledPause = paused;
          },
        }),
      ),
    );
    assert.ok(container.textContent?.includes("Leaderboard"));
    assert.ok(container.textContent?.includes("#1 of 7"));
    assert.ok(container.textContent?.includes("Accuracy at 100K memory scale"));

    const pauseBtn = container.querySelector(
      'button[data-action="toggle-pause-fleet"]',
    ) as HTMLButtonElement | null;
    assert.ok(pauseBtn, "Pause fleet button rendered");
    await act(async () => {
      pauseBtn.click();
    });
    assert.equal(toggledPause, true);
  });

  it("renders interactive decision and ab_pick cards and dispatches click responses", async () => {
    const responses: Array<{ cardId: string; payload: RespondChatCardRequest }> = [];
    const abCard: ChatCard = {
      id: "card-ab-1",
      workspace_id: "ws-default",
      mission_id: "m-launch",
      message_id: "msg-ab-1",
      kind: "ab_pick",
      status: "open",
      tone: "accent",
      title: "Which launch opening would you click?",
      badge_label: "Blind pick · 2 of 60",
      options: [
        {
          id: "a",
          label: "Option A",
          meta: "20s clip",
          body: "Draft A",
          pick_label: "Pick Option A",
          flag_label: "Feels like AI",
        },
        {
          id: "b",
          label: "Option B",
          meta: "Live proof",
          body: "Draft B",
          pick_label: "Pick Option B",
          flag_label: "Feels like AI",
        },
      ],
      technical_details: "Draft #14 vs #37 · anonymized",
      created_by: "Launch Master",
      created_at: 200,
      updated_at: 200,
    };

    const container = await renderInto(
      createElement(ChatCardBlock, {
        card: abCard,
        onRespondCard: async (card, payload) => {
          responses.push({ cardId: card.id, payload });
        },
      }),
    );

    const proofBtn = container.querySelector(
      'button[data-action="toggle-card-proof"]',
    ) as HTMLButtonElement | null;
    assert.ok(proofBtn);
    assert.ok(!container.textContent?.includes("Draft #14 vs #37"));
    await act(async () => {
      proofBtn.click();
    });
    assert.ok(container.textContent?.includes("Draft #14 vs #37"));

    const pickA = container.querySelector(
      'button[data-action="pick-a"]',
    ) as HTMLButtonElement | null;
    assert.ok(pickA);
    await act(async () => {
      pickA.click();
    });
    assert.deepEqual(responses, [
      { cardId: "card-ab-1", payload: { option_id: "a", flagged: false } },
    ]);
  });
});
