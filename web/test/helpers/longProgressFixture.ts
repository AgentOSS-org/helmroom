import type { BenchmarkSuite, IdeaStage, MissionProgress } from "../../src/api/types";

/**
 * A room as a busy Captain fills it in: made-up content with the amounts and the lengths of a real one.
 *
 * why: short sample words fit everywhere, and so they hid that long ones were written over each other
 */
const DAY = 86_400;
const NOW = 1_798_700_000;

type Point = readonly [label: string, value: number];
type Rival = readonly [name: string, score: number];

function suite(
  id: string,
  category: string,
  name: string,
  points: readonly Point[],
  rivals: readonly Rival[] = [],
  over: Partial<BenchmarkSuite> = {},
): BenchmarkSuite {
  return {
    id,
    name,
    category,
    metric: "All evidence @1,536 tokens",
    unit: "%",
    higher_is_better: true,
    split: "open",
    subtitle:
      "-26.8pp is the worst loss on the 50-test board (59/272 @400, 82/272 @1,536); even the plain keyword index finds 148. Being worked on by Lane 2",
    our_points: points.map(([label, value], i) => ({
      label,
      value,
      observed_at: NOW - (points.length - 1 - i) * DAY,
      note: "82/272 @1,536 (59/272 @400), links only follow titled articles",
    })),
    competitors: rivals.map(([rival, score]) => ({
      id: rival.toLowerCase().replace(/[^a-z0-9]+/g, "-"),
      name: rival,
      score,
    })),
    provenance: {
      origin: "public",
      source_name: "Public question set CR-MH",
      sample_size: "272 questions",
      file_path: "results/public-question-sets/a-long-folder-name/REPORT.md",
    },
    ...over,
  };
}

const curve = (name: string, values: readonly number[]) => ({
  id: name.toLowerCase().replace(/[^a-z0-9]+/g, "-"),
  name,
  points: values.map((value, i) => ({ label: ["10K turns", "50K turns", "100K turns"][i]!, value })),
});

const SUITES: readonly BenchmarkSuite[] = [
  suite("loss-1", "losses", "LOSS #1: ORD QX-VN Untitled Multi-Step (1,536t)", [["Cycle 30", 30.1]], [
    ["Recall0 2.2.1", 57],
    ["NoteKeeper 0.9.40", 56.6],
    ["plain-notes FTS5", 54.4],
    ["BM25", 35.7],
  ]),
  suite("loss-2", "losses", "LOSS #2: OfficeQA Real Mail (1,536t)", [["Cycle 30", 79.9]], [
    ["BM25 (whole mail)", 90.8],
    ["BM25 (cut excerpt)", 81.8],
  ]),
  suite("loss-3", "losses", "LOSS #3: Project Docs / Blind-Docs (400t)", [["Cycle 30", 82]], [
    ["NoteKeeper (words)", 96],
    ["NoteKeeper (hybrid)", 74],
    ["BM25 / FTS5 / pn", 72],
  ]),
  suite("loss-4", "losses", "LOSS #4: ORD TTL-ICL & PAPERQ (400t)", [["Cycle 30", 57]], [
    ["NoteKeeper", 73],
    ["plain-notes", 69.3],
    ["Recall0", 68],
  ]),
  suite("loss-5", "losses", "LOSS #5: MWSum Meetings (400t & 1,536t)", [["Cycle 30", 74.3]], [
    ["NoteKeeper", 83.5],
    ["plain-notes", 78.9],
    ["BM25", 75.9],
    ["SQLite FTS5", 75.5],
  ]),
  suite(
    "real-400",
    "realworld",
    "OfficeWorkBench / Open (400t Unscoped)",
    [["Cycle 30", 63.3], ["+rd-mixed", 64.6], ["+rd-temporal", 66.5]],
    [
      ["NoteKeeper 0.9.40", 49.4],
      ["plain-notes 18.0.1", 48.7],
      ["Passage BM25", 48.1],
      ["Recall0 2.2.1", 47.5],
      ["BM25", 41.8],
      ["SQLite FTS5", 39.9],
      ["Newest-First", 10.1],
    ],
  ),
  suite(
    "real-1536",
    "realworld",
    "OfficeWorkBench / Open (1,536t Unscoped)",
    [["Cycle 30", 68.4], ["+rd-mixed", 69], ["+rd-temporal", 71.5]],
    [["Recall0 2.2.1", 58.2], ["plain-notes 18.0.1", 57]],
  ),
  suite("proc", "realworld", "HowToMem / Dev (400t & Stale-First)", [["Cycle 30", 50], ["+rd-mixed", 67]], [
    ["Recall0 raw", 67],
    ["NoteKeeper", 64],
  ]),
  suite("dates", "realworld", "Temporal Diffs Blind Round-2 (Unseen)", [["Cycle 30", 54.2], ["+rd-temporal C7", 95.8]], [], {
    split: "blind",
  }),
  suite("trace", "realworld", "ToolTrace / Open (400t & 1,536t)", [["Cycle 30", 50], ["+rd-dd (native)", 50]], [
    ["NoteKeeper (hybrid vec)", 66.7],
  ]),
  suite(
    "live",
    "realworld",
    "Live-RepoMem / Dev (1,536t)",
    [["Cycle 16", 78.3], ["Cycle 30", 83.9], ["+rd-decisions-docs", 85]],
    [["plain-notes (no heads)", 87.8]],
  ),
  suite("lang", "realworld", "Polyglot Cross-Language (6 Scripts)", [["Cycle 23", 18.3], ["Merged Polyglot", 76.7]], [
    ["English MiniLM (ONNX)", 56.7],
  ]),
  suite("hop-10", "multihop", "WarmpotQA (10-Article, 400t)", [["Cycle 23", 53.7], ["Cycle 30 joins.rs", 88.4]]),
  suite(
    "hop-11k",
    "multihop",
    "WarmpotQA 11K Pool (400t)",
    [["Cycle 16", 37.2], ["Cycle 23", 37.2], ["Cycle 30 joins.rs", 79.4]],
    [["NoteKeeper 0.9.40", 69.3]],
  ),
  suite("hop-two", "multihop", "2ArticleMultiHopQA (6,119 Articles, 400t)", [["Cycle 23", 26.5], ["Cycle 30 joins.rs", 55.3]]),
  suite("hop-pool", "multihop", "MuZiQue 4.1K Pool (1,536t)", [["Cycle 23", 17.3], ["Cycle 30 joins.rs", 28.7]], [
    ["notekeeper-local", 23],
    ["Recall0 raw", 22.7],
  ]),
  suite(
    "pub-chat",
    "public",
    "LongChatEval-S (Top-2 H@2)",
    [["Dec 23 AM", 44.4], ["Dec 28 C3", 61.3], ["Dec 29 C14", 74.9], ["Cycle 30", 78.1]],
    [["BM25", 68.9], ["plain-notes FTS5", 61.1]],
  ),
  suite(
    "pub-turns",
    "public",
    "LoTurnMo 5-9 (Top-2 H@2)",
    [["Dec 23 AM", 25], ["Dec 28 C3", 40.6], ["Dec 29 C15", 54.2], ["Cycle 30 F5", 61.4]],
    [["NoteKeeper (words)", 52.6]],
  ),
  suite("scale", "scale", "ShiftBench-100K (10K -> 50K -> 100K Turns)", [["10K turns", 63.5], ["50K turns", 61], ["100K turns", 61]], [], {
    x_axis_kind: "scale",
    competitors: [
      curve("BM25 newest", [68.5, 62, 67.5]),
      curve("Recall0 raw (2.1s, 37m)", [52, 52, 52]),
      curve("NoteKeeper hybrid (1.9s)", [50, 50.5, 51]),
      curve("NoteKeeper words (4.6ms p50 / 386ms p99 / 526MB)", [47, 47.5, 47.5]),
      curve("plain-notes (86ms, 37m)", [50, 49, 49]),
      curve("FTS5 (8ms)", [46, 46, 46]),
    ],
  }),
  suite("signal", "safety", "Signal Purity (OfficeWorkBench Plain Probes 1,536t)", [["Cycle 30", 54.3], ["+rd-decisions-docs", 92.2]]),
  suite(
    "reader",
    "e2e",
    "LongChatEval-S E2E Reader (1,536t Flash)",
    [["Dec 23 Pilot", 43.3], ["Dec 23 Assoc", 60], ["Dec 29 C14", 80.7]],
    [["NoteKeeper / MindPalace", 75.6], ["BM25", 73.3]],
  ),
  suite("sealed-real", "sealed", "OfficeWorkBench Sealed Reserve (102 Probes)", [], [], { split: "sealed" }),
];

const IDEAS: readonly (readonly [IdeaStage, string, string, string | null])[] = [
  ["ready", "Mixed-Field & Named Supersede", "v2-c30", null],
  ["ready", "Decisions, Docs, Multi-Harness Import & Signal Packing", "v2-c30", null],
  ["ready", "Pure-Rust Temporal Diffs & Anchors (Cycle 7)", "v2-c30", null],
  ["adopted", "Dark Dense Developer Console (recall ui)", "v2-c30", "next"],
  ["ready", "TUI Install, Signed Update & 17-Line Help", "v2-c30", null],
  ["testing", "Flagship Website recall.example (recall-site)", "next", null],
  ["testing", "Lane 1: Pure-Lexical Long-Doc & 1,536t Packing", "next", null],
  ["testing", "Lane 2: Untitled Multi-Step & Cross-Fact Bridge", "next", null],
  ["testing", "Lane 3: Local Zero-Model Dense Candidate Channel", "next", null],
  ["reviewing", "Paraphrased Revision & Value-Less Undo Engine", "next", null],
  ["retired", "Multi-Question Splitter & Residual Search", "v2-c30", null],
];

const LEARNINGS = [
  "Bounded title-partner linking (joins.rs) wins multi-step questions at +1ms cost",
  "Pure-Rust temporal grammar + procedural-clause guard generalizes to unseen blind suites",
  "Holding back tool clutter doubles the share of the budget that carries an answer",
  "A second index of whole sentences pays for itself only above 50K turns",
  "Splitting one question into several finds nothing that linking had not found",
  "Newest-first is the wrong order for anything but a direct correction",
  "Secrets have to be masked before the first write, not at export",
];

export function longProgress(missionId = "m-long"): MissionProgress {
  return {
    workspace_id: "default",
    mission_id: missionId,
    title: "Recall: Honest Hillclimb (Closing 12–13 Losses to Become #1 Across the Board)",
    our_label: "Recall",
    sparkline: { kind: "line", values: [44.4, 56.2, 61.3, 63, 70.1, 74.9, 76, 77.2, 78.1] },
    slots: [
      {
        label: "50-Test Union Tally (C30)",
        value: "8–9 ahead · 29 lvl · 12–13 behind",
        delta: "vs max(all rivals) · 4 Swarm lanes live",
        tone: "warn",
      },
      {
        label: "1-v-1 vs Single Rivals (C30)",
        value: "15-9 NK · 16-5 pn · 14-5 Rec0",
        delta: "20-1 BM25 · 7-0 FTS5 (±8pp band)",
        tone: "ok",
      },
      {
        label: "OfficeWorkBench & Footprint",
        value: "100|108 -> 108|118 · 0/8 leaks",
        delta: "11.8MB RSS vs NK 526MB · UI 0/0/0",
        tone: "ok",
      },
      {
        label: "Sealed Holdout Vaults",
        value: "6 vaults locked",
        delta: "0/1 final gate looks",
        tone: "warn",
        locked: true,
      },
    ],
    benchmark_groups: [
      { id: "losses", name: "Active Swarm Loss Targets", metric_note: "Honest deficits from the 50-test audit now being worked on by Lanes 1–3", overlay_default: true },
      { id: "realworld", name: "Real-World Agent Suites", metric_note: "Two tokenizers, strict, no model as judge", overlay_default: true },
      { id: "multihop", name: "Multi-Hop Retrieval", metric_note: "All supporting evidence in budget", overlay_default: true },
      { id: "public", name: "Public Memory Benchmarks", metric_note: "Top-2 quote retrieval (H@2) & coverage", overlay_default: false },
      { id: "scale", name: "100K Scale & Footprint", metric_note: "ShiftBench 10K -> 50K -> 100K turns", overlay_default: false },
      { id: "safety", name: "Privacy, Security & Signal", metric_note: "Disk leaks, red-team defense & clutter", overlay_default: false },
      { id: "e2e", name: "E2E Reader Answers", metric_note: "1,536t authorized reader runs", overlay_default: false },
      { id: "sealed", name: "Sealed Holdout Vaults", metric_note: "Untouched until the final freeze", overlay_default: false },
    ],
    benchmarks: SUITES,
    lineage: [
      { id: "v1", label: "Dec 23 v1", score_label: "LCE 44% -> 56%" },
      { id: "v2-c16", label: "Dec 29 C16", score_label: "LCE 78.1% · 100K 61%" },
      { id: "v2-c23", label: "Dec 30 C23", score_label: "99.3% secrets · 36/36 hook" },
      { id: "v2-c30", label: "Dec 30 C30", score_label: "Warmpot 88.4% · OWB #1" },
      { id: "next", label: "Dec 31 Convergence", score_label: "UI + Polyglot + 3 R&D" },
    ],
    ideas: IDEAS.map(([stage, title, from, into], i) => ({
      id: `idea-${i}`,
      title,
      summary:
        "Explicit named-ID and title supersession and cross-field ownership without schema bumps or benchmark hardcoding.",
      status_label: "Audited · Queued",
      stage,
      tone: "ok",
      result_label: "HowToMem 50->67 @400t, stale 15->0/40",
      from_node_id: from,
      merged_into_node_id: into,
      owner_role: "researcher",
      owner_name: `Harbor (w-0000001${i})`,
      trail: ["researcher", "reviewer"],
      gap_ids: ["gap-0"],
      target_benchmark_ids: ["proc"],
      details:
        "400t +17/-0 (p=2.5e-5), 1536t 79->88/100 (p=0.004), blind newer-first 2->6/10, unscoped 100->102 & 108->109 (0 losses).",
    })),
    gaps: Array.from({ length: 8 }, (_, i) => ({
      id: `gap-${i}`,
      title: `WORST LOSS (-26.8pp): ORD QX-VN untitled multi-step (82 vs Recall0 155 & FTS5 148 @1,536t), part ${i + 1}`,
      detail:
        "Links only follow titled articles; untitled chains get 59/272 @400 and 82/272 @1,536. Being worked on by Lane 2 (Harbor, w-00000002).",
      target_benchmark_ids: ["loss-1"],
    })),
    learnings: LEARNINGS.map((title, i) => ({
      id: `learn-${i}`,
      title,
      impact_label: "Warmpot +34.7pp · 11K Pool +42.2pp · 2Article +28.8pp",
      bar_pct: 95,
      verdict: i === 4 || i === 5 ? "disproven" : "proven",
      idea_id: `idea-${i}`,
      detail: "Cycle 7 recovers all of ToolTrace with no leaks, and costs 0.986x of the time it took before.",
    })),
    brief: {
      version: "Recall v0.1.0-rc (recall-next @ 0a1b2c3d)",
      summary:
        "Local memory for AI coding agents without a model in the loop. One SQLite ledger, exact token budgets for two tokenizers, hard walls between projects, secrets masked before they touch the disk.",
      specs: [
        { label: "Domain", value: "recall.example · get.recall.example (LIVE, Access-locked)", tone: "ok" },
        { label: "100K Query / RSS", value: "9.3-13.6 ms median · 11.8-14.2 MB peak RSS", tone: "ok" },
        { label: "Red-Team Core", value: "0 Crit / 0 High / 5 Med / 1 Low (4e5f6a7b)", tone: "warn" },
      ],
      components: [
        {
          name: "Unified Core (next-release)",
          detail: "Format 5, exact prices for two tokenizers, joins.rs, every project at once, forgetting on request.",
          status: "In Progress",
          tone: "accent",
        },
      ],
      gaps: ["ToolTrace/open @1,536t: NoteKeeper 32 vs Recall 24/48 (we lead @400t 22 vs 21)."],
    },
    splits: [
      {
        id: "vault-real",
        step: 1,
        title: "OfficeWorkBench Sealed Vault",
        subtitle: "102 probes / 476 events, blind-authored & blind-reviewed",
        status_label: "SEALED · 0/1 looks",
        tone: "warn",
        sealed: true,
        vault_path: "results/office-work/vault",
      },
    ],
    paused: false,
    updated_by: "Harbor",
    updated_at: NOW,
  };
}
