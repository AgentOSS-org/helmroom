import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type {
  BenchmarkSuite,
  ChatCard,
  MissionProgress,
  RespondChatCardRequest,
  RoleRoutingConfig,
} from "../src/api/types";
import { FakeEvent, installFakeDom } from "./helpers/fakeDom";
import {
  benchmarkCategories,
  benchmarkIsUnauditedHandcrafted,
  benchmarkLastTestedAt,
  benchmarkVsBestRival,
  buildProgressSheetTabs,
  buildUnifiedOverlayXAxis,
  collectCompetitorColumns,
  computeBenchmarkStandings,
  computeChartBounds,
  computeSparklinePoints,
  countOffProfileCrew,
  filterBenchmarks,
  formatDeltaPoints,
  isIdeaClaimed,
  isIdeaRegressed,
  previewNextRoleModel,
  resolveBenchmarkGroups,
  resolveOpenGaps,
  resolveOriginGroups,
  sameChatCard,
} from "../src/lib/progress";

const win = installFakeDom();
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { MissionProgressBanner, MissionProgressSheet } = await import(
  "../src/components/MissionProgressBanner"
);
const { CrewDefaultsPopover } = await import("../src/components/CrewDefaultsPopover");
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

const SAMPLE_BENCHMARKS: readonly BenchmarkSuite[] = [
  {
    id: "drift-100k",
    name: "DriftBench-100K",
    category: "Scale (10K→100K)",
    metric: "Right Value First",
    unit: "%",
    higher_is_better: true,
    split: "open",
    x_axis_kind: "scale",
    pinned: true,
    our_points: [
      { label: "10K", value: 63.0, observed_at: 1_799_900_000 },
      { label: "50K", value: 61.0, observed_at: 1_799_950_000 },
      { label: "100K", value: 61.0, note: "61.0% @ 100K", observed_at: 1_799_990_000, run_by: "Scale Evaluator" },
    ],
    provenance: {
      origin: "handcrafted",
      how_made: "100K-turn synthetic update stream with 30 forced delete-leak checks.",
      made_by: "Remnant",
      sample_size: "100,000 turns",
    },
    competitors: [
      {
        id: "claude-mem",
        name: "claude-mem",
        points: [
          { label: "10K", value: 58.0 },
          { label: "50K", value: 55.5 },
          { label: "100K", value: 54.0 },
        ],
      },
      { id: "mem0", name: "Mem0", score: 46.0 },
      { id: "agentmemory", name: "AgentMemory", score: 51.2 },
    ],
  },
  {
    id: "qmsum",
    name: "QMSum Retrieval",
    category: "Public Retrieval",
    metric: "1,536t Retrieval",
    unit: "%",
    higher_is_better: true,
    split: "blind",
    our_points: [
      { label: "Dec 28", value: 86.5, observed_at: 1_799_800_000 },
      { label: "Today", value: 94.1, observed_at: 1_799_995_000 },
    ],
    provenance: {
      origin: "public",
      source_name: "QMSum (Zhong et al., 2021)",
      source_url: "https://github.com/Yale-LILY/QMSum",
      how_made: "Standard QMSum meeting retrieval split under 1,536-token context cap.",
      audited_by: "AuditBot",
      sample_size: "237 val / 52 blind train",
      looks_used: 1,
      looks_budget: 1,
    },
    competitors: [
      { id: "claude-mem", name: "claude-mem", score: 94.1 },
      { id: "agentmemory", name: "AgentMemory", score: 81.0 },
    ],
  },
  {
    id: "final-vault",
    name: "Final Exam Vaults",
    category: "Sealed Holdout",
    metric: "Unseen Holdout",
    unit: "%",
    split: "sealed",
    our_points: [],
    competitors: [],
  },
];

const REMNANT_PROGRESS: MissionProgress = {
  workspace_id: "ws-default",
  mission_id: "m-remnant",
  title: "Memory Accuracy",
  our_label: "Remnant",
  sparkline: { kind: "line", values: [48, 52, 56, 61] },
  slots: [
    { label: "Leaderboard", value: "#1 of 7", delta: "61% (+13%)", tone: "ok" },
    { label: "Idea pipeline", value: "1 ready · 2 testing", tone: "accent" },
    { label: "Final exams", value: "5 of 5 sealed", tone: "warn", locked: true },
  ],
  benchmarks: SAMPLE_BENCHMARKS,
  lineage: [
    { id: "base", label: "Base", score_label: "48%" },
    { id: "current", label: "Current", score_label: "61%" },
    { id: "next", label: "Next", score_label: "64.5%", projected: true },
  ],
  ideas: [
    {
      id: "multihop",
      title: "Multi-hop memory",
      summary: "Solved 24 more hard questions (+29%).",
      status_label: "Ready to adopt",
      stage: "ready",
      tone: "ok",
      plan: "Link entities across sessions with AnchorGraph.",
      result_label: "+29% QA",
      from_node_id: "current",
      merged_into_node_id: "next",
      owner_role: "implementer",
      owner_name: "Multi-Hop Memory",
      owner_worker_id: "w-multihop",
      claimed: true,
      trail: ["researcher", "implementer", "reviewer", "evaluator"],
    },
    {
      id: "unclaimed-idea",
      title: "Cross-session alias bridge",
      summary: "Untested alias linker for 3-hop misses.",
      status_label: "Queued",
      stage: "queued",
      tone: "neutral",
      claimed: false,
    },
    {
      id: "two-for-one",
      title: "Two-for-one shortcut",
      summary: "Lost -5 on fresh questions.",
      status_label: "Retired",
      stage: "retired",
      tone: "danger",
      result_label: "-5 fresh",
      from_node_id: "base",
      owner_role: "evaluator",
      owner_name: "Scale Evaluator",
      kill_bar: "Drop if fresh set loses >4",
      target_benchmark_ids: ["qmsum"],
    },
  ],
  gaps: [
    {
      id: "gap-alias",
      title: "3-hop cross-session alias drift",
      detail: "Entities renamed across 3+ sessions miss recall.",
      target_benchmark_ids: ["drift-100k"],
    },
  ],
  learnings: [
    {
      id: "order-escort",
      title: "Keep superseded facts ordered instead of hiding",
      impact_label: "Zero amnesia",
      bar_pct: 92,
      verdict: "proven",
      details: "Order + escort keeps temporal history intact on blind evals.",
    },
    {
      id: "ml-router",
      title: "Learned ML router switch on talks",
      impact_label: "0.53 AUC myth",
      bar_pct: 26,
      verdict: "disproven",
    },
  ],
  brief: {
    version: "Cycle 23 (e3252d42)",
    summary: "Deterministic hybrid Rust memory index with zero write-time LLM calls.",
    specs: [
      { label: "Query P50", value: "9.3 ms", tone: "ok" },
      { label: "Delete leaks", value: "0 / 30", tone: "ok" },
    ],
    components: [
      { name: "Secrets Filter", detail: "Redacts keys before ingest", status: "99.3%", tone: "ok" },
    ],
    gaps: ["3-hop cross-session alias drift"],
  },
  research: {
    summary: "29 benchmarks & 12 rivals tracked",
    stats: [
      { label: "Sources", value: "41" },
      { label: "Rivals", value: "12" },
    ],
    sources: [
      { kind: "Benchmarks", count: 29 },
      { kind: "Papers", count: 12 },
    ],
    findings: [
      {
        id: "compendium",
        title: "Scout Trove Compendium",
        source_kind: "Benchmarks",
        found_by: "Memory Scout",
        found_by_role: "scout",
        takeaway: "Deterministic guards beat ML routers on talk streams.",
        file_path: "meeting.rs",
      },
    ],
  },
  role_profiles: [
    {
      role: "reviewer",
      provider: "claude",
      model: "claude-opus-4-6",
      reasoning_effort: "high",
    },
  ],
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

describe("progress benchmarks, lineage, and chat card helpers", () => {
  it("builds exactly 3 focused evidence tabs (Benchmarks, Ideas, Brief) and never Research or Test integrity", () => {
    const remnantTabs = buildProgressSheetTabs(REMNANT_PROGRESS);
    assert.deepEqual(
      remnantTabs.map((t) => t.id),
      ["benchmarks", "lineage", "brief"],
    );
    assert.equal(remnantTabs.some((t) => t.label.includes("integrity")), false);
    assert.equal(remnantTabs.some((t) => t.label.includes("Research")), false);

    const launchTabs = buildProgressSheetTabs(LAUNCH_PROGRESS);
    assert.deepEqual(
      launchTabs.map((t) => t.id),
      ["brief"],
    );
  });

  it("computes provenance origin groups, unaudited flag, last-tested age, vs-best gap, pp deltas, open gaps, and regressed ideas", () => {
    const originGroups = resolveOriginGroups(SAMPLE_BENCHMARKS);
    assert.deepEqual(
      originGroups.map((g) => g.name),
      ["Public", "Hand-crafted", "Origin not recorded"],
    );
    assert.equal(benchmarkIsUnauditedHandcrafted(SAMPLE_BENCHMARKS[0]!), true);
    assert.equal(benchmarkIsUnauditedHandcrafted(SAMPLE_BENCHMARKS[1]!), false);
    assert.equal(benchmarkLastTestedAt(SAMPLE_BENCHMARKS[0]!), 1_799_990_000);
    assert.equal(formatDeltaPoints(7.6, "%"), "+7.6pp");

    const vsBest = benchmarkVsBestRival(SAMPLE_BENCHMARKS[0]!);
    assert.ok(vsBest);
    assert.equal(vsBest.rivalName, "claude-mem");
    assert.equal(vsBest.gap, 7);
    assert.equal(vsBest.isGood, true);

    const gaps = resolveOpenGaps(REMNANT_PROGRESS);
    assert.equal(gaps.length, 1);
    assert.equal(gaps[0]!.id, "gap-alias");

    assert.equal(isIdeaRegressed(REMNANT_PROGRESS.ideas![2]!), true);
    assert.equal(isIdeaRegressed(REMNANT_PROGRESS.ideas![0]!), false);
  });

  it("resolves multi-model Council, Cheapest fail-closed, and off-profile crew preview deterministically", () => {
    const councilRule = {
      role: "researcher" as const,
      strategy: "council" as const,
      entries: [
        { id: "c1", selector: { kind: "exact" as const, provider: "claude" as const, model: "claude-opus-4-6" }, effort: "high" as const },
        { id: "c2", selector: { kind: "exact" as const, provider: "codex" as const, model: "gpt-5.4" }, effort: "high" as const },
      ],
    };
    const first = previewNextRoleModel(councilRule, [], [], [], []);
    assert.ok(first && first.ok);
    assert.equal(first.provider, "claude");

    // Once Claude seat is occupied by a live Researcher, Council picks the next empty seat (Codex)
    const second = previewNextRoleModel(councilRule, [], [], [], [
      { role: "researcher", provider: "claude", model: "claude-opus-4-6", state: "running" },
    ]);
    assert.ok(second && second.ok);
    assert.equal(second.provider, "codex");

    // Wildcard "any free" with empty allowlist must fail closed
    const freeRule = {
      role: "scout" as const,
      strategy: "cheapest" as const,
      entries: [
        { id: "f1", selector: { kind: "match" as const, providers: [], max_cost: "free" as const }, effort: "low" as const },
      ],
    };
    const failClosed = previewNextRoleModel(freeRule, [], [], [], []);
    assert.ok(failClosed && !failClosed.ok);

    // Once explicitly approved, "any free" resolves cleanly
    const approved = previewNextRoleModel(freeRule, ["gemini-4-hydrogen"], [], [], []);
    assert.ok(approved && approved.ok);
    assert.equal(approved.model, "gemini-4-hydrogen");

    // Off-profile detection counts live workers that don't match the current role entries
    assert.equal(
      countOffProfileCrew(councilRule, [], [
        { role: "researcher", provider: "gemini", model: "gemini-4-neon", state: "running" },
        { role: "researcher", provider: "claude", model: "claude-opus-4-6", state: "running" },
      ]),
      1,
    );
  });

  it("resolves agent-defined benchmark groups, overlay X-axis, and idea claim status", () => {
    const groups = resolveBenchmarkGroups(REMNANT_PROGRESS, SAMPLE_BENCHMARKS);
    assert.equal(groups.length, 3);
    assert.equal(groups[0]!.name, "Scale (10K→100K)");
    assert.equal(groups[0]!.overlayDefault, false);

    const axis = buildUnifiedOverlayXAxis([
      {
        id: "s1",
        name: "Series 1",
        our_points: [
          { label: "Dec 23 AM", value: 40 },
          { label: "Dec 28 AM", value: 55 },
          { label: "Dec 29 AM", value: 70 },
          { label: "Dec 30 AM", value: 78 },
        ],
      },
      {
        id: "s2",
        name: "Series 2",
        our_points: [
          { label: "Dec 28 AM", value: 30 },
          { label: "Dec 28 PM", value: 36 },
          { label: "Dec 29 AM", value: 44 },
        ],
      },
    ]);
    assert.deepEqual(axis, ["Dec 23 AM", "Dec 28 AM", "Dec 28 PM", "Dec 29 AM", "Dec 30 AM"]);

    assert.equal(isIdeaClaimed(REMNANT_PROGRESS.ideas![0]!), true);
    assert.equal(isIdeaClaimed(REMNANT_PROGRESS.ideas![1]!), false);
  });

  it("ranks standings with ties and filters benchmarks by category and search query", () => {
    const qmsumStandings = computeBenchmarkStandings(SAMPLE_BENCHMARKS[1]!, "Remnant");
    assert.equal(qmsumStandings[0]!.id, "__ours__");
    assert.equal(qmsumStandings[0]!.rank, 1);
    assert.equal(qmsumStandings[0]!.tied, true);
    assert.equal(qmsumStandings[1]!.rank, 1);
    assert.equal(qmsumStandings[2]!.rank, 3);

    const cats = benchmarkCategories(SAMPLE_BENCHMARKS);
    assert.equal(cats.length, 3);

    const byCat = filterBenchmarks(SAMPLE_BENCHMARKS, "Public Retrieval", "");
    assert.equal(byCat.length, 1);
    assert.equal(byCat[0]!.id, "qmsum");

    const byRivalSearch = filterBenchmarks(SAMPLE_BENCHMARKS, "__all__", "mem0");
    assert.equal(byRivalSearch.length, 1);
    assert.equal(byRivalSearch[0]!.id, "drift-100k");

    const cols = collectCompetitorColumns(SAMPLE_BENCHMARKS);
    assert.equal(cols[0]!.id, "agentmemory");
    assert.equal(cols[0]!.count, 2);
  });

  it("computes chart bounds and sparkline coordinates cleanly", () => {
    const bounds = computeChartBounds({
      title: "Climb",
      unit: "%",
      points: [
        { label: "Dec 23", value: 48 },
        { label: "Today", value: 61 },
      ],
      baselines: [{ label: "Best rival", value: 54 }],
    });
    assert.ok(bounds.min <= 48);
    assert.ok(bounds.max >= 61);
    assert.equal(bounds.ticks.length, 4);

    const pts = computeSparklinePoints([48, 52, 61], 56, 22);
    assert.equal(pts.length, 3);
    assert.ok(pts[0]!.y > pts[2]!.y);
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
  });
});

describe("MissionProgressBanner, Sheet (Benchmarks + Lineage), and ChatCardBlock rendering", () => {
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

  it("renders Benchmarks Table (Group by Origin, expandable provenance, Graph popup + Escape precedence), Ideas (Open Gaps + Regressed), Brief (unified Learnings), and Crew popover role routing", async () => {
    const navigated: string[] = [];
    let sheetClosed = 0;
    const sampleRouting: RoleRoutingConfig = {
      roles: [
        {
          role: "scout",
          strategy: "cheapest",
          entries: [
            {
              id: "s-cheap",
              selector: { kind: "match", providers: [], max_cost: "cheap" },
              effort: "low",
            },
          ],
        },
        {
          role: "researcher",
          strategy: "council",
          entries: [
            {
              id: "r-1",
              selector: { kind: "exact", provider: "claude", model: "claude-opus-4-6" },
              effort: "high",
            },
            {
              id: "r-2",
              selector: { kind: "exact", provider: "codex", model: "gpt-5.4" },
              effort: "high",
            },
          ],
        },
      ],
      approved_free_models: [],
    };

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
          onClose: () => {
            sheetClosed += 1;
          },
          crew: [{ id: "w-multihop", name: "Multi-Hop Memory", role: "implementer" }],
          roleRouting: sampleRouting,
          onSelectWorker: (wid: string) => navigated.push(wid),
          onOpenRoleRouting: () => {},
        }),
      ),
    );
    assert.ok(container.textContent?.includes("Leaderboard"));
    assert.ok(container.textContent?.includes("DriftBench-100K"));
    assert.equal(container.textContent?.includes("Test integrity"), false);
    assert.equal(container.textContent?.includes("Research & Crew"), false);

    // Switch to Table view
    const tableBtn = container.querySelector(
      'button[data-action="bench-view-table"]',
    ) as unknown as HTMLButtonElement | null;
    assert.ok(tableBtn, "Table view button rendered");
    await act(async () => {
      tableBtn.click();
    });
    assert.ok(container.textContent?.includes("Since start"));
    assert.ok(container.textContent?.includes("vs Best"));
    assert.ok(container.textContent?.includes("#1t"));

    // Switch to Group by: Origin
    const originBtn = container.querySelector(
      'button[data-action="group-by-origin"]',
    ) as unknown as HTMLButtonElement | null;
    assert.ok(originBtn, "Group by Origin button rendered");
    await act(async () => {
      originBtn.click();
    });
    assert.ok(container.textContent?.includes("Hand-crafted"));
    assert.ok(container.textContent?.includes("Public"));
    assert.ok(container.textContent?.includes("Unaudited"));

    // Click DriftBench row to expand inline provenance (How/Who/When)
    const driftRow = container.querySelector(
      'tr[data-bench-row="drift-100k"]',
    ) as unknown as HTMLTableRowElement | null;
    assert.ok(driftRow, "DriftBench row rendered");
    await act(async () => {
      driftRow.click();
    });
    assert.ok(container.textContent?.includes("How it was made"));
    assert.ok(container.textContent?.includes("100K-turn synthetic update stream"));
    assert.ok(container.textContent?.includes("Not independently audited"));

    // Click [Graph] button opens popup modal; pressing Escape closes ONLY the popup, not the sheet
    const graphBtn = container.querySelector(
      'button[data-action="open-bench-graph-popup"][data-bench-id="qmsum"]',
    ) as unknown as HTMLButtonElement | null;
    assert.ok(graphBtn, "Graph popup button rendered");
    await act(async () => {
      graphBtn.click();
    });
    assert.ok(container.querySelector("[data-bench-graph-modal]"), "Graph modal opened");
    await act(async () => {
      win.dispatchEvent(new FakeEvent("keydown", { key: "Escape", bubbles: true }));
    });
    assert.equal(container.querySelector("[data-bench-graph-modal]"), null, "Graph modal closed on Escape");
    assert.equal(sheetClosed, 0, "Sheet remained open when Escape closed the Graph popup");

    // Switch to Ideas tab (Open Gaps + Regressed filter + live crewmate link)
    const tabs = Array.from(
      container.querySelectorAll('button[role="tab"]'),
    ) as unknown as HTMLButtonElement[];
    const ideasTab = tabs.find((b) => b.textContent?.includes("Ideas"));
    assert.ok(ideasTab, "Ideas tab rendered");
    await act(async () => {
      ideasTab.click();
    });
    assert.ok(container.textContent?.includes("Open gaps (1)"));
    assert.ok(container.textContent?.includes("1 with no owner"));
    assert.ok(container.textContent?.includes("Regressed"));
    assert.ok(container.textContent?.includes("Multi-hop memory"));

    const agentBtn = container.querySelector(
      "button.idea-agent-link",
    ) as unknown as HTMLButtonElement | null;
    assert.ok(agentBtn, "Clickable agent link rendered for live crewmate");
    await act(async () => {
      agentBtn.click();
    });
    assert.deepEqual(navigated, ["w-multihop"]);

    // Switch to Brief tab (Current Implementation + unified Learnings with AHAs, Myths & Findings, zero fake bar tracks)
    const briefTab = tabs.find((b) => b.textContent?.includes("Brief"));
    assert.ok(briefTab, "Brief tab rendered");
    await act(async () => {
      briefTab.click();
    });
    assert.ok(container.textContent?.includes("Current Implementation"));
    assert.ok(container.textContent?.includes("Keep superseded facts ordered"));
    assert.ok(container.textContent?.includes("Scout Trove Compendium"));
    assert.equal(container.querySelector(".aha-bar-track"), null, "Fake bar_pct progress bars removed");

    // Verify CrewDefaultsPopover hides Specialist Role Routing on non-Hillclimb rooms
    const basicPopContainer = await renderInto(
      createElement(CrewDefaultsPopover, {
        project: null,
        globalDefaults: {
          workspace_id: "ws-default",
          default_provider: "claude",
          default_model: "claude-opus-4-6",
          default_reasoning: "high",
          allow_agent_override: true,
        },
        effectiveDefaults: {
          workspace_id: "ws-default",
          default_provider: "claude",
          default_model: "claude-opus-4-6",
          default_reasoning: "high",
          allow_agent_override: true,
        },
        liveModels: [],
        planUsage: [],
        onSaveDefaults: async () => {},
        missionId: "m-ops",
        hillclimbEnabled: false,
        captainProvider: "claude",
        crew: [],
        roleRouting: sampleRouting,
        onSaveRoleRouting: async () => {},
      }),
    );
    const basicTrigger = basicPopContainer.querySelector(
      'button[data-action="open-crew-defaults"]',
    ) as unknown as HTMLButtonElement | null;
    assert.ok(basicTrigger);
    assert.equal(
      basicTrigger.querySelector(".crew-def-trigger-roles"),
      null,
      "Basic room hides role count badge",
    );
    await act(async () => {
      basicTrigger.click();
    });
    assert.equal(
      basicPopContainer.querySelector("[data-role-routing-editor]"),
      null,
      "Specialist role routing must not appear when Hillclimb mode is off",
    );

    // Verify CrewDefaultsPopover renders Specialist Role Routing + strategy explanations + Any free toggle in Hillclimb mode
    const savedConfigs: RoleRoutingConfig[] = [];
    const popContainer = await renderInto(
      createElement(CrewDefaultsPopover, {
        project: null,
        globalDefaults: {
          workspace_id: "ws-default",
          default_provider: "claude",
          default_model: "claude-opus-4-6",
          default_reasoning: "high",
          allow_agent_override: true,
        },
        effectiveDefaults: {
          workspace_id: "ws-default",
          default_provider: "claude",
          default_model: "claude-opus-4-6",
          default_reasoning: "high",
          allow_agent_override: true,
        },
        liveModels: [],
        planUsage: [],
        onSaveDefaults: async () => {},
        missionId: "m-remnant",
        hillclimbEnabled: true,
        captainProvider: "claude",
        crew: [],
        roleRouting: sampleRouting,
        onSaveRoleRouting: async (cfg) => {
          savedConfigs.push(cfg);
        },
      }),
    );
    const trigger = popContainer.querySelector(
      'button[data-action="open-crew-defaults"]',
    ) as unknown as HTMLButtonElement | null;
    assert.ok(trigger);
    await act(async () => {
      trigger.click();
    });
    assert.ok(popContainer.querySelector("[data-role-routing-editor]"));
    assert.ok(popContainer.textContent?.includes("Any cheap · Low"));
    assert.equal(
      popContainer.querySelector("select.rr-strategy-select"),
      null,
      "Pool / Council / Cheapest strategy dropdown should be removed so agents decide themselves",
    );
    assert.ok(
      popContainer.textContent?.includes("Researchers and Implementers diversify"),
      "Explicit diversification guidance shown",
    );
    assert.ok(popContainer.textContent?.includes("Free models"));

    // Toggle Free models policy to "Any free" and verify allow_any_free_models is saved
    const anyFreeBtn = popContainer.querySelector(
      'button[data-action="free-policy-any"]',
    ) as unknown as HTMLButtonElement | null;
    assert.ok(anyFreeBtn, "Any free policy button rendered");
    await act(async () => {
      anyFreeBtn.click();
    });
    const formEl = popContainer.querySelector("form[data-crew-defaults-popover]");
    assert.ok(formEl);
    await act(async () => {
      formEl.dispatchEvent(new FakeEvent("submit", { bubbles: true, cancelable: true }));
    });
    assert.equal(savedConfigs.length, 1);
    assert.equal(savedConfigs[0]?.allow_any_free_models, true);

    // Verify previewNextRoleModel supports allowAnyFreeModels without explicit allowlist
    const freePreviewOff = previewNextRoleModel(
      {
        role: "scout",
        strategy: "cheapest",
        entries: [
          {
            id: "s-free",
            selector: { kind: "match", providers: [], max_cost: "free" },
            effort: "low",
          },
        ],
      },
      [],
      [
        {
          id: "qwen/qwen3-coder:free",
          display_name: "Qwen3 Coder (Free)",
          provider: "openrouter",
          context_window: 128_000,
          default_effort: "low",
          supported_efforts: ["low", "medium"],
          source: "live",
        },
      ],
      [],
      [],
      null,
      false,
    );
    assert.equal(freePreviewOff?.ok, false);
    const freePreviewOn = previewNextRoleModel(
      {
        role: "scout",
        strategy: "cheapest",
        entries: [
          {
            id: "s-free",
            selector: { kind: "match", providers: [], max_cost: "free" },
            effort: "low",
          },
        ],
      },
      [],
      [
        {
          id: "qwen/qwen3-coder:free",
          display_name: "Qwen3 Coder (Free)",
          provider: "openrouter",
          context_window: 128_000,
          default_effort: "low",
          supported_efforts: ["low", "medium"],
          source: "live",
        },
      ],
      [],
      [],
      null,
      true,
    );
    assert.equal(freePreviewOn?.ok, true);
    if (freePreviewOn?.ok) {
      assert.equal(freePreviewOn.model, "qwen/qwen3-coder:free");
    }

    // Empty-state Hillclimb banner renders when Hillclimb mode is active without progress slots yet
    const emptyHcBanner = await renderInto(
      createElement(MissionProgressBanner, {
        progress: null,
        hillclimbEnabled: true,
        captainName: "Release Ops",
        sheetOpen: false,
        onToggleSheet: () => {},
        onOpenRoleRouting: () => {},
      }),
    );
    assert.ok(emptyHcBanner.querySelector("[data-hillclimb-empty-banner]"));
    assert.ok(emptyHcBanner.textContent?.includes("Hillclimb active"));
    assert.ok(emptyHcBanner.textContent?.includes("Configure roles"));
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
    ) as unknown as HTMLButtonElement | null;
    assert.ok(proofBtn);
    await act(async () => {
      proofBtn.click();
    });
    assert.ok(container.textContent?.includes("Draft #14 vs #37"));

    const pickA = container.querySelector(
      'button[data-action="pick-a"]',
    ) as unknown as HTMLButtonElement | null;
    assert.ok(pickA);
    await act(async () => {
      pickA.click();
    });
    assert.deepEqual(responses, [
      { cardId: "card-ab-1", payload: { option_id: "a", flagged: false } },
    ]);
  });
});
