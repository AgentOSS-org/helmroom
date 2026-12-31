import type {
  BenchmarkCompetitor,
  BenchmarkSuite,
  ChatCard,
  IdeaStage,
  MissionProgress,
  ProgressChart,
  ProgressIdea,
  ProgressTone,
} from "../api/types";

export type ProgressTabId = "benchmarks" | "lineage" | "learnings" | "splits";

export interface ProgressSheetTab {
  readonly id: ProgressTabId;
  readonly label: string;
  readonly count?: number;
}

export interface ChartBounds {
  readonly min: number;
  readonly max: number;
  readonly ticks: readonly number[];
}

export interface SparklinePoint {
  readonly x: number;
  readonly y: number;
}

export interface BenchmarkStandingRow {
  readonly id: string;
  readonly name: string;
  readonly isOurs: boolean;
  readonly score: number;
  readonly rank: number;
  readonly tied: boolean;
  readonly deltaVsStart?: number | null;
  readonly gapToBest: number;
  readonly note?: string | null;
}

export interface CompetitorColumn {
  readonly id: string;
  readonly name: string;
  readonly count: number;
}

export function sameChatCard(
  a: ChatCard | null | undefined,
  b: ChatCard | null | undefined,
): boolean {
  if (!a && !b) {
    return true;
  }
  if (!a || !b) {
    return false;
  }
  return (
    a.id === b.id &&
    a.status === b.status &&
    a.updated_at === b.updated_at &&
    a.title === b.title &&
    a.response?.label === b.response?.label &&
    a.response?.responded_at === b.response?.responded_at
  );
}

export function toneClassSuffix(tone: ProgressTone | undefined): ProgressTone {
  switch (tone) {
    case "ok":
    case "warn":
    case "danger":
    case "accent":
    case "neutral":
      return tone;
    default:
      return "neutral";
  }
}

/** Synthesizes a BenchmarkSuite from legacy `progress.chart` when `benchmarks` is empty. */
export function resolveBenchmarkSuites(progress: MissionProgress): readonly BenchmarkSuite[] {
  const explicit = progress.benchmarks ?? [];
  if (explicit.length > 0) {
    return explicit;
  }
  if (!progress.chart || progress.chart.points.length === 0) {
    return [];
  }
  const c = progress.chart;
  return [
    {
      id: "primary",
      name: c.title,
      category: "Primary",
      metric: c.subtitle ?? "",
      unit: c.unit ?? "",
      higher_is_better: true,
      split: "open",
      x_axis_kind: "time",
      subtitle: c.subtitle ?? null,
      y_min: c.y_min ?? null,
      y_max: c.y_max ?? null,
      our_points: c.points.map((p) => ({
        label: p.label,
        value: p.value,
        projected: Boolean(p.projected),
        note: p.note ?? null,
      })),
      competitors: (c.baselines ?? []).map((b, idx) => ({
        id: `base-${idx}`,
        name: b.label,
        score: b.value,
      })),
      pinned: true,
    },
  ];
}

export function buildProgressSheetTabs(
  progress: MissionProgress,
): readonly ProgressSheetTab[] {
  const tabs: ProgressSheetTab[] = [];
  const suites = resolveBenchmarkSuites(progress);
  if (suites.length > 0) {
    tabs.push({
      id: "benchmarks",
      label: "Benchmarks",
      count: suites.length,
    });
  }
  const ideasCount = progress.ideas?.length ?? 0;
  const lineageCount = progress.lineage?.length ?? 0;
  if (ideasCount > 0 || lineageCount > 0) {
    tabs.push({
      id: "lineage",
      label: "Ideas & Lineage",
      count: ideasCount > 0 ? ideasCount : lineageCount,
    });
  }
  const learningsCount = progress.learnings?.length ?? 0;
  if (learningsCount > 0) {
    tabs.push({
      id: "learnings",
      label: "What we learned",
      count: learningsCount,
    });
  }
  const splitsCount = progress.splits?.length ?? 0;
  if (splitsCount > 0) {
    tabs.push({
      id: "splits",
      label: "Test integrity",
      count: splitsCount,
    });
  }
  return tabs;
}

export function benchmarkCategories(
  suites: readonly BenchmarkSuite[],
): readonly { readonly name: string; readonly count: number }[] {
  const counts = new Map<string, number>();
  for (const s of suites) {
    const cat = (s.category ?? "").trim() || "General";
    counts.set(cat, (counts.get(cat) ?? 0) + 1);
  }
  return Array.from(counts.entries()).map(([name, count]) => ({ name, count }));
}

export function filterBenchmarks(
  suites: readonly BenchmarkSuite[],
  category: string | null,
  query: string,
): readonly BenchmarkSuite[] {
  const q = query.trim().toLowerCase();
  return suites.filter((s) => {
    const cat = (s.category ?? "").trim() || "General";
    if (category && category !== "__all__" && cat !== category) {
      return false;
    }
    if (!q) {
      return true;
    }
    if (
      s.name.toLowerCase().includes(q) ||
      cat.toLowerCase().includes(q) ||
      (s.metric ?? "").toLowerCase().includes(q) ||
      (s.subtitle ?? "").toLowerCase().includes(q)
    ) {
      return true;
    }
    return (s.competitors ?? []).some((c) => c.name.toLowerCase().includes(q));
  });
}

export function benchmarkActualPoints(suite: BenchmarkSuite) {
  return (suite.our_points ?? []).filter((p) => !p.projected);
}

export function benchmarkLatestOurScore(suite: BenchmarkSuite): number | null {
  const actual = benchmarkActualPoints(suite);
  if (actual.length === 0) {
    return null;
  }
  return actual[actual.length - 1]!.value;
}

export function benchmarkOurDelta(suite: BenchmarkSuite): number | null {
  const actual = benchmarkActualPoints(suite);
  if (actual.length < 2) {
    return null;
  }
  return Number((actual[actual.length - 1]!.value - actual[0]!.value).toFixed(2));
}

export function benchmarkCompetitorLatestScore(comp: BenchmarkCompetitor): number | null {
  if (comp.points && comp.points.length > 0) {
    return comp.points[comp.points.length - 1]!.value;
  }
  if (comp.score != null && Number.isFinite(comp.score)) {
    return comp.score;
  }
  return null;
}

export function computeBenchmarkStandings(
  suite: BenchmarkSuite,
  ourLabel = "Ours",
): readonly BenchmarkStandingRow[] {
  const higher = suite.higher_is_better !== false;
  const entries: Array<{
    readonly id: string;
    readonly name: string;
    readonly isOurs: boolean;
    readonly score: number;
    readonly deltaVsStart?: number | null;
    readonly note?: string | null;
  }> = [];

  const ourLatest = benchmarkLatestOurScore(suite);
  if (ourLatest !== null) {
    entries.push({
      id: "__ours__",
      name: ourLabel,
      isOurs: true,
      score: ourLatest,
      deltaVsStart: benchmarkOurDelta(suite),
      note: benchmarkActualPoints(suite).at(-1)?.note ?? null,
    });
  }
  for (const c of suite.competitors ?? []) {
    const sc = benchmarkCompetitorLatestScore(c);
    if (sc !== null) {
      entries.push({
        id: c.id,
        name: c.name,
        isOurs: false,
        score: sc,
        note: c.note ?? c.points?.at(-1)?.note ?? null,
      });
    }
  }
  entries.sort((a, b) => {
    const diff = higher ? b.score - a.score : a.score - b.score;
    if (Math.abs(diff) > 1e-6) {
      return diff;
    }
    if (a.isOurs !== b.isOurs) {
      return a.isOurs ? -1 : 1;
    }
    return a.name.localeCompare(b.name);
  });

  const bestScore = entries[0]?.score ?? 0;
  return entries.map((e, idx) => {
    let rank = 1;
    for (let j = 0; j < idx; j += 1) {
      if (Math.abs(entries[j]!.score - e.score) > 1e-6) {
        rank = j + 2;
      }
    }
    const tied = entries.filter((other) => Math.abs(other.score - e.score) <= 1e-6).length > 1;
    const gapToBest = Number((e.score - bestScore).toFixed(2));
    return {
      ...e,
      rank,
      tied,
      gapToBest,
    };
  });
}

export function collectCompetitorColumns(
  suites: readonly BenchmarkSuite[],
): readonly CompetitorColumn[] {
  const byId = new Map<string, { name: string; count: number }>();
  for (const s of suites) {
    if (s.split === "sealed") {
      continue;
    }
    for (const c of s.competitors ?? []) {
      const existing = byId.get(c.id);
      if (existing) {
        existing.count += 1;
      } else {
        byId.set(c.id, { name: c.name, count: 1 });
      }
    }
  }
  return Array.from(byId.entries())
    .map(([id, info]) => ({ id, name: info.name, count: info.count }))
    .sort((a, b) => b.count - a.count || a.name.localeCompare(b.name));
}

export function computeBenchmarkBounds(suite: BenchmarkSuite): ChartBounds {
  const values: number[] = [];
  for (const p of suite.our_points ?? []) {
    if (Number.isFinite(p.value)) {
      values.push(p.value);
    }
  }
  for (const c of suite.competitors ?? []) {
    if (c.score != null && Number.isFinite(c.score)) {
      values.push(c.score);
    }
    for (const pt of c.points ?? []) {
      if (Number.isFinite(pt.value)) {
        values.push(pt.value);
      }
    }
  }
  let rawMin = values.length > 0 ? Math.min(...values) : 0;
  let rawMax = values.length > 0 ? Math.max(...values) : 100;
  if (rawMax <= rawMin) {
    rawMin -= 5;
    rawMax += 5;
  }
  const span = rawMax - rawMin;
  const pad = Math.max(span * 0.14, 2);
  let min =
    suite.y_min != null && Number.isFinite(suite.y_min)
      ? suite.y_min
      : Math.max(0, Math.floor((rawMin - pad) / 5) * 5);
  let max =
    suite.y_max != null && Number.isFinite(suite.y_max)
      ? suite.y_max
      : Math.ceil((rawMax + pad) / 5) * 5;
  if (suite.unit === "%" && max > 100 && rawMax <= 100) {
    max = 100;
  }
  if (max <= min) {
    max = min + 10;
  }
  const step = (max - min) / 3;
  const ticks = [min, min + step, min + step * 2, max].map((v) =>
    Math.abs(v - Math.round(v)) < 0.05 ? Math.round(v) : Number(v.toFixed(1)),
  );
  return { min, max, ticks };
}

export function computeChartBounds(chart: ProgressChart): ChartBounds {
  return computeBenchmarkBounds({
    id: "chart",
    name: chart.title,
    unit: chart.unit ?? "",
    y_min: chart.y_min ?? null,
    y_max: chart.y_max ?? null,
    our_points: chart.points.map((p) => ({
      label: p.label,
      value: p.value,
      projected: Boolean(p.projected),
      note: p.note ?? null,
    })),
    competitors: (chart.baselines ?? []).map((b, i) => ({
      id: `b-${i}`,
      name: b.label,
      score: b.value,
    })),
  });
}

export function computeSparklinePoints(
  values: readonly number[],
  width: number,
  height: number,
  padX = 3,
  padY = 3,
): readonly SparklinePoint[] {
  const finite = values.filter((v) => Number.isFinite(v));
  if (finite.length === 0) {
    return [];
  }
  if (finite.length === 1) {
    return [{ x: width / 2, y: height / 2 }];
  }
  const min = Math.min(...finite);
  const max = Math.max(...finite);
  const range = max - min || 1;
  const usableW = Math.max(1, width - padX * 2);
  const usableH = Math.max(1, height - padY * 2);
  return finite.map((v, idx) => ({
    x: Number((padX + (idx / (finite.length - 1)) * usableW).toFixed(2)),
    y: Number((padY + (1 - (v - min) / range) * usableH).toFixed(2)),
  }));
}

export function formatChartValue(value: number, unit?: string | null): string {
  const clean =
    Math.abs(value - Math.round(value)) < 0.05
      ? String(Math.round(value))
      : value.toFixed(1);
  return unit ? `${clean}${unit}` : clean;
}

export function formatSignedDelta(delta: number, unit?: string | null): string {
  const sign = delta > 0 ? "+" : delta < 0 ? "−" : "";
  const abs = Math.abs(delta);
  const clean = Math.abs(abs - Math.round(abs)) < 0.05 ? String(Math.round(abs)) : abs.toFixed(1);
  return unit ? `${sign}${clean}${unit}` : `${sign}${clean}`;
}

export function ideaStageLabel(stage: IdeaStage | undefined): string {
  switch (stage) {
    case "queued":
      return "To test";
    case "testing":
      return "Testing";
    case "reviewing":
      return "Reviewing";
    case "ready":
      return "Ready";
    case "adopted":
      return "Adopted";
    case "retired":
      return "Retired";
    default:
      return "Testing";
  }
}

export function normalizeIdeaStage(idea: ProgressIdea): IdeaStage {
  return idea.stage ?? "testing";
}
