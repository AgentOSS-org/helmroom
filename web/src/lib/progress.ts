import {
  findModelSpec,
  modelsForProvider,
  providerLabel,
  type BenchmarkCompetitor,
  type BenchmarkOrigin,
  type BenchmarkSuite,
  type ChatCard,
  type CostTier,
  type IdeaStage,
  type LiveModelInfo,
  type MissionProgress,
  type PlanUsageSummary,
  type ProgressChart,
  type ProgressGap,
  type ProgressIdea,
  type ProgressSplit,
  type ProgressTone,
  type ProviderPlan,
  type ReasoningEffort,
  type RoleEntry,
  type RoleRouting,
  type RoleRoutingConfig,
  type RoleStrategy,
  type WorkerRole,
} from "../api/types";

export type ProgressTabId = "benchmarks" | "lineage" | "brief";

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

export interface ResolvedBenchmarkGroup {
  readonly id: string;
  readonly name: string;
  readonly metricNote: string | null;
  readonly overlayDefault: boolean;
  readonly suites: readonly BenchmarkSuite[];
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

/**
 * Resolves agent-defined benchmark groups (preserving declared order & notes) and appends any
 * remaining categories discovered on `suites`.
 */
export function resolveBenchmarkGroups(
  progress: MissionProgress,
  suites: readonly BenchmarkSuite[],
): readonly ResolvedBenchmarkGroup[] {
  const declared = progress.benchmark_groups ?? [];
  const buckets = new Map<string, BenchmarkSuite[]>();
  const keyToDisplayName = new Map<string, string>();
  const declaredMeta = new Map<
    string,
    { readonly id: string; readonly name: string; readonly metricNote: string | null; readonly overlayDefault: boolean | null }
  >();

  for (const g of declared) {
    const key = g.name.trim().toLowerCase();
    const idKey = g.id.trim().toLowerCase();
    const meta = {
      id: g.id,
      name: g.name.trim(),
      metricNote: g.metric_note?.trim() || null,
      overlayDefault: g.overlay_default ?? null,
    };
    declaredMeta.set(key, meta);
    declaredMeta.set(idKey, meta);
    keyToDisplayName.set(meta.name.toLowerCase(), meta.name);
    buckets.set(meta.name.toLowerCase(), []);
  }

  for (const s of suites) {
    const rawCat = (s.category ?? "").trim() || "General";
    const low = rawCat.toLowerCase();
    const matched = declaredMeta.get(low);
    const bucketKey = matched ? matched.name.toLowerCase() : low;
    if (!buckets.has(bucketKey)) {
      buckets.set(bucketKey, []);
      keyToDisplayName.set(bucketKey, matched ? matched.name : rawCat);
    }
    buckets.get(bucketKey)!.push(s);
  }

  const groups: ResolvedBenchmarkGroup[] = [];
  for (const [bucketKey, list] of buckets.entries()) {
    if (list.length === 0) {
      continue;
    }
    const meta = declaredMeta.get(bucketKey);
    const name = meta?.name ?? keyToDisplayName.get(bucketKey) ?? "General";
    const openSuites = list.filter((s) => s.split !== "sealed");
    const hasMultiCompetitorCurves = openSuites.some((s) =>
      (s.competitors ?? []).some((c) => (c.points?.length ?? 0) >= 2),
    );
    const allSameDirection =
      openSuites.length > 0 &&
      openSuites.every(
        (s) => (s.higher_is_better !== false) === (openSuites[0]!.higher_is_better !== false),
      );
    const inferredOverlay =
      openSuites.length >= 2 &&
      !hasMultiCompetitorCurves &&
      allSameDirection &&
      openSuites.every((s) => s.x_axis_kind !== "scale");

    const distinctMetrics = Array.from(
      new Set(openSuites.map((s) => (s.metric ?? "").trim()).filter(Boolean)),
    );
    const metricNote =
      meta?.metricNote ??
      (distinctMetrics.length > 0 ? distinctMetrics.slice(0, 2).join(" · ") : null);

    groups.push({
      id: meta?.id ?? bucketKey.replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, ""),
      name,
      metricNote,
      overlayDefault: meta?.overlayDefault ?? inferredOverlay,
      suites: list,
    });
  }
  return groups;
}

/**
 * Builds up to 3 focused evidence tabs (Role Routing lives in the header `Crew:` popover):
 * 1. Benchmarks — grouped overlays, Skill/Origin table with expandable provenance & Graph popup
 * 2. Ideas — open gaps, Goldilocks 1:1 lineage graph, and operational assignment table
 * 3. Brief — current implementation + unified Learnings (AHAs, Myths & Research Findings)
 */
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
  const gapsCount = resolveOpenGaps(progress).length;
  if (ideasCount > 0 || lineageCount > 0 || gapsCount > 0) {
    tabs.push({
      id: "lineage",
      label: "Ideas",
      count: ideasCount > 0 ? ideasCount : lineageCount > 0 ? lineageCount : gapsCount,
    });
  }
  const learningsCount = progress.learnings?.length ?? 0;
  const findingsCount = progress.research?.findings?.length ?? 0;
  const totalBriefItems = learningsCount + findingsCount;
  if (progress.brief || totalBriefItems > 0 || progress.research) {
    tabs.push({
      id: "brief",
      label: "Brief",
      ...(totalBriefItems > 0 ? { count: totalBriefItems } : {}),
    });
  }
  return tabs;
}

export function benchmarkOrigin(suite: BenchmarkSuite): BenchmarkOrigin {
  return suite.provenance?.origin ?? "unknown";
}

export function benchmarkOriginLabel(origin: BenchmarkOrigin): string {
  switch (origin) {
    case "public":
      return "Public";
    case "adapted":
      return "Public, modified";
    case "handcrafted":
      return "Hand-crafted";
    default:
      return "Origin not recorded";
  }
}

export function benchmarkOriginShortLabel(origin: BenchmarkOrigin): string {
  switch (origin) {
    case "public":
      return "Public";
    case "adapted":
      return "Modified";
    case "handcrafted":
      return "Hand-crafted";
    default:
      return "Unrecorded";
  }
}

export function benchmarkIsUnauditedHandcrafted(suite: BenchmarkSuite): boolean {
  return (
    benchmarkOrigin(suite) === "handcrafted" &&
    !(suite.provenance?.audited_by && suite.provenance.audited_by.trim().length > 0)
  );
}

/** Derives last-tested unix timestamp directly from the newest non-projected observation. */
export function benchmarkLastTestedAt(suite: BenchmarkSuite): number | null {
  let newest: number | null = null;
  for (const pt of benchmarkActualPoints(suite)) {
    if (pt.observed_at != null && Number.isFinite(pt.observed_at)) {
      if (newest === null || pt.observed_at > newest) {
        newest = pt.observed_at;
      }
    }
  }
  return newest;
}

export function formatRelativeAge(
  unixSecs: number | null | undefined,
  nowSecs = Math.floor(Date.now() / 1000),
): string {
  if (unixSecs == null || !Number.isFinite(unixSecs) || unixSecs <= 0) {
    return "—";
  }
  const diff = Math.max(0, nowSecs - unixSecs);
  if (diff < 120) return "just now";
  if (diff < 3600) return `${Math.floor(diff / 60)}m ago`;
  if (diff < 86_400) return `${Math.floor(diff / 3600)}h ago`;
  const days = Math.floor(diff / 86_400);
  if (days < 30) return `${days}d ago`;
  return `${Math.floor(days / 30)}mo ago`;
}

export function formatShortDate(unixSecs: number | null | undefined): string {
  if (unixSecs == null || !Number.isFinite(unixSecs) || unixSecs <= 0) {
    return "—";
  }
  const d = new Date(unixSecs * 1000);
  return d.toLocaleDateString("en-US", { month: "short", day: "numeric" });
}

/** Groups benchmarks by Origin in fixed provenance order: Public -> Public, modified -> Hand-crafted -> Unrecorded. */
export function resolveOriginGroups(
  suites: readonly BenchmarkSuite[],
): readonly ResolvedBenchmarkGroup[] {
  const order: readonly BenchmarkOrigin[] = ["public", "adapted", "handcrafted", "unknown"];
  const notes: Record<BenchmarkOrigin, string> = {
    public: "Unmodified published datasets with standard evaluation harnesses",
    adapted: "Published datasets with shared pools, length caps, or custom splits",
    handcrafted: "Purpose-built internal stress suites & blind holdouts",
    unknown: "Benchmarks without recorded provenance metadata yet",
  };
  const out: ResolvedBenchmarkGroup[] = [];
  for (const origin of order) {
    const list = suites.filter((s) => benchmarkOrigin(s) === origin);
    if (list.length === 0) continue;
    out.push({
      id: `origin-${origin}`,
      name: benchmarkOriginLabel(origin),
      metricNote: notes[origin],
      overlayDefault: false,
      suites: list,
    });
  }
  return out;
}

export interface BenchmarkVsBest {
  readonly gap: number;
  readonly rivalName: string;
  readonly isGood: boolean;
}

/** Signed margin between our latest score and the single best rival on this benchmark. */
export function benchmarkVsBestRival(suite: BenchmarkSuite): BenchmarkVsBest | null {
  const ours = benchmarkLatestOurScore(suite);
  if (ours === null) return null;
  const higher = suite.higher_is_better !== false;
  let bestRival: { readonly name: string; readonly score: number } | null = null;
  for (const c of suite.competitors ?? []) {
    const sc = benchmarkCompetitorLatestScore(c);
    if (sc === null) continue;
    if (
      !bestRival ||
      (higher ? sc > bestRival.score : sc < bestRival.score)
    ) {
      bestRival = { name: c.name, score: sc };
    }
  }
  if (!bestRival) return null;
  const rawDiff = Number((ours - bestRival.score).toFixed(2));
  const isGood = higher ? rawDiff >= -1e-6 : rawDiff <= 1e-6;
  return {
    gap: rawDiff,
    rivalName: bestRival.name,
    isGood,
  };
}

/** Formats deltas honestly: percentage-point changes use `pp` instead of ambiguous `%`. */
export function formatDeltaPoints(delta: number, unit?: string | null): string {
  const u = unit === "%" ? "pp" : (unit ?? "");
  return formatSignedDelta(delta, u);
}

/** Resolves open gaps from first-class `progress.gaps` or falls back to legacy `progress.brief.gaps`. */
export function resolveOpenGaps(progress: MissionProgress): readonly ProgressGap[] {
  if (progress.gaps && progress.gaps.length > 0) {
    return progress.gaps;
  }
  const legacy = progress.brief?.gaps ?? [];
  return legacy.map((title, idx) => ({
    id: `legacy-gap-${idx + 1}`,
    title,
  }));
}

export function isIdeaRegressed(idea: ProgressIdea): boolean {
  const st = normalizeIdeaStage(idea);
  const res = (idea.result_label ?? "").toLowerCase();
  const sum = idea.summary.toLowerCase();
  if (
    res.includes("regress") ||
    res.includes("tripped") ||
    res.includes("kill bar") ||
    res.includes("−") ||
    /(^|[\s(])-\d/.test(res)
  ) {
    return true;
  }
  if (st === "retired" && (sum.includes("regress") || sum.includes("kill bar") || sum.includes("lost"))) {
    return true;
  }
  return false;
}

export function resolveSealedSplits(progress: MissionProgress): readonly ProgressSplit[] {
  return (progress.splits ?? []).filter((s) => s.sealed);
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
    if (category && category !== "__all__" && cat.toLowerCase() !== category.toLowerCase()) {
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

/**
 * Builds a unified ordered X-axis label list across multiple overlaid benchmarks via topological
 * merge so intermediate timestamps (e.g. `Dec 28 PM` present in one benchmark between `Dec 28 AM`
 * and `Dec 29 AM`) stay in exact chronological order instead of being appended at the end.
 */
export function buildUnifiedOverlayXAxis(suites: readonly BenchmarkSuite[]): readonly string[] {
  const ordered = [...suites].sort(
    (a, b) => (b.our_points?.length ?? 0) - (a.our_points?.length ?? 0),
  );
  const firstSeen = new Map<string, number>();
  const edges = new Map<string, Set<string>>();
  const inDegree = new Map<string, number>();
  let orderCounter = 0;

  const ensure = (lbl: string) => {
    if (!firstSeen.has(lbl)) {
      firstSeen.set(lbl, orderCounter++);
      edges.set(lbl, new Set());
      inDegree.set(lbl, 0);
    }
  };

  for (const s of ordered) {
    const pts = (s.our_points ?? []).filter((p) => !p.projected);
    let prev: string | null = null;
    for (const pt of pts) {
      ensure(pt.label);
      if (prev !== null && prev !== pt.label) {
        const nextSet: Set<string> | undefined = edges.get(prev);
        if (nextSet && !nextSet.has(pt.label)) {
          nextSet.add(pt.label);
          inDegree.set(pt.label, (inDegree.get(pt.label) ?? 0) + 1);
        }
      }
      prev = pt.label;
    }
  }

  const ready: string[] = [];
  for (const [lbl, deg] of inDegree.entries()) {
    if (deg === 0) ready.push(lbl);
  }
  ready.sort((a, b) => firstSeen.get(a)! - firstSeen.get(b)!);

  const result: string[] = [];
  const emitted = new Set<string>();
  while (ready.length > 0) {
    const cur = ready.shift()!;
    if (emitted.has(cur)) continue;
    emitted.add(cur);
    result.push(cur);
    for (const nxt of edges.get(cur) ?? []) {
      const nextDeg = (inDegree.get(nxt) ?? 1) - 1;
      inDegree.set(nxt, nextDeg);
      if (nextDeg === 0) {
        ready.push(nxt);
        ready.sort((a, b) => firstSeen.get(a)! - firstSeen.get(b)!);
      }
    }
  }

  // Fallback for any cycle in malformed labels: emit remaining in first-seen order
  if (result.length < firstSeen.size) {
    const rest = Array.from(firstSeen.keys())
      .filter((k) => !emitted.has(k))
      .sort((a, b) => firstSeen.get(a)! - firstSeen.get(b)!);
    result.push(...rest);
  }
  return result;
}

export function computeMultiBenchmarkBounds(
  suites: readonly BenchmarkSuite[],
  includeRivals = false,
): ChartBounds {
  const values: number[] = [];
  let allPercent = suites.length > 0;
  for (const suite of suites) {
    if (suite.unit !== "%") {
      allPercent = false;
    }
    for (const p of suite.our_points ?? []) {
      if (Number.isFinite(p.value)) {
        values.push(p.value);
      }
    }
    if (includeRivals) {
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
    }
  }
  let rawMin = values.length > 0 ? Math.min(...values) : 0;
  let rawMax = values.length > 0 ? Math.max(...values) : 100;
  if (rawMax <= rawMin) {
    rawMin -= 5;
    rawMax += 5;
  }
  const span = rawMax - rawMin;
  const pad = Math.max(span * 0.12, 2);
  let min = Math.max(0, Math.floor((rawMin - pad) / 5) * 5);
  let max = Math.ceil((rawMax + pad) / 5) * 5;
  if (allPercent && max > 100 && rawMax <= 100) {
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
  return `${sign}${clean}${unit ?? ""}`;
}

export function ideaStageLabel(stage: IdeaStage | undefined): string {
  switch (stage) {
    case "queued":
      return "Queued";
    case "testing":
      return "Testing";
    case "reviewing":
      return "Review";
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
  if (idea.stage) {
    return idea.stage;
  }
  const s = idea.status_label.toLowerCase();
  if (s.includes("adopt") || s.includes("shipped") || s.includes("merged")) {
    return "adopted";
  }
  if (s.includes("ready")) {
    return "ready";
  }
  if (s.includes("retir") || s.includes("disprov") || s.includes("reject") || s.includes("drop")) {
    return "retired";
  }
  if (s.includes("review") || s.includes("fix") || s.includes("audit") || s.includes("hold")) {
    return "reviewing";
  }
  if (s.includes("queue") || s.includes("to test") || s.includes("planned")) {
    return "queued";
  }
  return "testing";
}

export function isIdeaClaimed(idea: ProgressIdea): boolean {
  if (idea.claimed === true) {
    return true;
  }
  if (idea.claimed === false) {
    return false;
  }
  return Boolean(
    (idea.owner_worker_id && idea.owner_worker_id.trim().length > 0) ||
      (idea.owner_name && idea.owner_name.trim().length > 0),
  );
}

/** Short human-readable label for a benchmark inside tight overlay charts & mini-tables. */
export function shortBenchmarkLabel(name: string, maxLen = 20): string {
  const cleaned = name
    .replace(/\s*—\s*Top-2 Retrieval\s*/i, " ")
    .replace(/\s*—\s*1,536t Retrieval Cover\s*/i, " ")
    .replace(/\s*—\s*400t Retrieval kNN\s*/i, " ")
    .replace(/\s*DriftBench Scale\s*·\s*/i, "Drift ")
    .replace(/\s*E2E Answer\s*/i, " E2E ")
    .replace(/\s*\(n=\d+[^)]*\)/gi, "")
    .replace(/\s+/g, " ")
    .trim();
  if (cleaned.length <= maxLen) {
    return cleaned;
  }
  return `${cleaned.slice(0, maxLen - 1)}…`;
}

/* -------------------------------------------------------------------------
 * Specialist Role Routing — Cost Tier, Chip Labels & Live `Next:` Preview
 * (Mirrors backend `resolve_role_routing` 1:1)
 * ------------------------------------------------------------------------- */

const COST_RANK: Record<CostTier, number> = {
  free: 0,
  cheap: 1,
  standard: 2,
  premium: 3,
};

const EFFORT_ORDER: readonly ReasoningEffort[] = [
  "off",
  "minimal",
  "low",
  "medium",
  "high",
  "xhigh",
  "max",
];

export function costTierLabel(tier: CostTier): string {
  switch (tier) {
    case "free":
      return "free";
    case "cheap":
      return "cheap";
    case "standard":
      return "standard";
    case "premium":
      return "premium";
  }
}

/** How many specialist roles have models of their own. */
export function countCustomRoles(roleRouting: RoleRoutingConfig | null | undefined): number {
  return (roleRouting?.roles ?? []).filter((r) => r.entries.length > 0).length;
}

/**
 * Lays a draft that was begun before the saved roles were known over those roles, so that saving it
 * changes only what was edited.
 */
export function draftOverSavedRoles(
  draft: RoleRoutingConfig,
  saved: RoleRoutingConfig,
): RoleRoutingConfig {
  const edited = new Set(draft.roles.map((r) => r.role));
  const approved = new Set(draft.approved_free_models.map((m) => m.toLowerCase()));
  return {
    ...saved,
    roles: [...saved.roles.filter((r) => !edited.has(r.role)), ...draft.roles],
    allow_any_free_models: Boolean(draft.allow_any_free_models || saved.allow_any_free_models),
    approved_free_models: [
      ...saved.approved_free_models.filter((m) => !approved.has(m.toLowerCase())),
      ...draft.approved_free_models,
    ],
  };
}

export function roleStrategyLabel(strategy: RoleStrategy): string {
  switch (strategy) {
    case "council":
      return "Council";
    case "cheapest":
      return "Cheapest";
    default:
      return "Pool";
  }
}

export function roleStrategyHint(strategy: RoleStrategy): string {
  switch (strategy) {
    case "council":
      return "Fills each unused model slot first so spawns span different providers";
    case "cheapest":
      return "Always picks the lowest-cost matching model with headroom";
    default:
      return "Spreads spawns across your entries (least busy, then most headroom)";
  }
}

export function modelCostTier(
  provider: ProviderPlan,
  modelId: string,
  approvedFreeModels: readonly string[],
  allowAnyFreeModels = false,
): CostTier | null {
  const low = modelId.trim().toLowerCase();
  if (!low) return null;
  if (approvedFreeModels.some((m) => m.trim().toLowerCase() === low)) {
    return "free";
  }
  if (low.endsWith(":free") || low.endsWith("-free") || low.includes("free")) {
    return allowAnyFreeModels ? "free" : null;
  }
  if (
    low.includes("haiku") ||
    low.includes("flash") ||
    low.includes("mini") ||
    low.includes("nano") ||
    low.includes("carbon") ||
    low.includes("hydrogen") ||
    low.includes("luna") ||
    provider === "opencode-go"
  ) {
    return "cheap";
  }
  if (low.includes("opus") || low.includes("fable")) {
    return "premium";
  }
  if (
    low.includes("sonnet") ||
    low.includes("astra") ||
    low.includes("neon") ||
    low.includes("pro") ||
    low.includes("gpt-5") ||
    low.includes("gpt-6")
  ) {
    return "standard";
  }
  return null;
}

function nearestSupportedEffort(
  requested: ReasoningEffort,
  supported: readonly ReasoningEffort[],
): ReasoningEffort {
  if (supported.length === 0 || supported.includes(requested)) {
    return requested;
  }
  const targetIdx = EFFORT_ORDER.indexOf(requested);
  let best = supported[0]!;
  let bestDist = 99;
  for (const eff of supported) {
    const dist = Math.abs(EFFORT_ORDER.indexOf(eff) - targetIdx);
    if (dist < bestDist) {
      bestDist = dist;
      best = eff;
    }
  }
  return best;
}

export function formatRoleEntryChip(
  entry: RoleEntry,
  liveModels: readonly LiveModelInfo[],
): string {
  const effShort: Record<ReasoningEffort, string> = {
    off: "Off",
    minimal: "Min",
    low: "Low",
    medium: "Med",
    high: "High",
    xhigh: "XHigh",
    max: "Max",
  };
  if (entry.selector.kind === "exact") {
    const spec = findModelSpec(entry.selector.provider, entry.selector.model, liveModels);
    return `${spec.label} · ${effShort[entry.effort]}`;
  }
  const provs = entry.selector.providers ?? [];
  const provPart =
    provs.length === 1 ? `${providerLabel(provs[0]!)} ` : provs.length > 1 ? `${provs.length} plans ` : "Any ";
  const costPart = entry.selector.max_cost ? costTierLabel(entry.selector.max_cost) : "connected";
  return `${provPart}${costPart} · ${effShort[entry.effort]}`;
}

export interface LiveCrewRoutingRef {
  readonly role?: WorkerRole | undefined;
  readonly provider?: ProviderPlan | undefined;
  readonly model?: string | undefined;
  readonly state?: string | undefined;
}

export type NextRolePreview =
  | {
      readonly ok: true;
      readonly provider: ProviderPlan;
      readonly model: string;
      readonly modelLabel: string;
      readonly effort: ReasoningEffort;
    }
  | {
      readonly ok: false;
      readonly reason: string;
    };

export function previewNextRoleModel(
  routing: RoleRouting | null | undefined,
  approvedFreeModels: readonly string[],
  liveModels: readonly LiveModelInfo[],
  planUsage: readonly PlanUsageSummary[],
  crew: readonly LiveCrewRoutingRef[],
  authorProvider?: ProviderPlan | null,
  allowAnyFreeModels = false,
): NextRolePreview | null {
  if (!routing || routing.entries.length === 0) {
    return null;
  }
  const connected = planUsage.filter((p) => p.account_count > 0);
  const headroomMap = new Map<ProviderPlan, number>();
  for (const p of planUsage) {
    const left =
      p.pooled_five_hour_left_pct != null && p.pooled_weekly_left_pct != null
        ? Math.min(p.pooled_five_hour_left_pct, p.pooled_weekly_left_pct)
        : (p.pooled_five_hour_left_pct ??
          p.pooled_weekly_left_pct ??
          Math.max(50, 100 - p.utilization_pct));
    headroomMap.set(p.plan, left);
  }
  const activeProviders: readonly ProviderPlan[] =
    connected.length > 0
      ? connected.map((p) => p.plan)
      : ["claude", "codex", "gemini", "grok", "opencode-go", "opencode", "openrouter"];

  const available = activeProviders.flatMap((prov) => {
    const specs = modelsForProvider(
      prov,
      liveModels,
      connected.length === 0 || connected.some((c) => c.plan === prov),
    );
    return specs.map((s) => ({
      provider: prov,
      model: s.id,
      label: s.label,
      supportedEfforts: s.supportedEfforts,
      headroom: headroomMap.get(prov) ?? 75,
    }));
  });

  const liveOfRole = crew.filter(
    (w) =>
      w.role === routing.role &&
      w.state !== "merged" &&
      w.state !== "aborted" &&
      w.state !== "failed",
  );

  interface Option {
    readonly entryIdx: number;
    readonly provider: ProviderPlan;
    readonly model: string;
    readonly label: string;
    readonly effort: ReasoningEffort;
    readonly costRank: number;
    readonly headroom: number;
    readonly liveCount: number;
    readonly sameAsAuthor: boolean;
  }

  const options: Option[] = [];
  routing.entries.forEach((entry, entryIdx) => {
    if (entry.selector.kind === "exact") {
      const { provider, model } = entry.selector;
      const spec = findModelSpec(provider, model, liveModels);
      const eff = nearestSupportedEffort(entry.effort, spec.supportedEfforts);
      const tier = modelCostTier(provider, model, approvedFreeModels, allowAnyFreeModels);
      const liveCount = liveOfRole.filter(
        (w) => w.provider === provider && (w.model ?? "").toLowerCase() === model.toLowerCase(),
      ).length;
      options.push({
        entryIdx,
        provider,
        model,
        label: spec.label,
        effort: eff,
        costRank: tier ? COST_RANK[tier] : 2,
        headroom: headroomMap.get(provider) ?? 50,
        liveCount,
        sameAsAuthor: Boolean(routing.avoid_author_provider && authorProvider === provider),
      });
    } else {
      const { providers = [], max_cost = null } = entry.selector;
      for (const c of available) {
        if (providers.length > 0 && !providers.includes(c.provider)) continue;
        const tier = modelCostTier(c.provider, c.model, approvedFreeModels, allowAnyFreeModels);
        if (max_cost) {
          if (!tier || COST_RANK[tier] > COST_RANK[max_cost]) continue;
        }
        const liveCount = liveOfRole.filter(
          (w) =>
            w.provider === c.provider && (w.model ?? "").toLowerCase() === c.model.toLowerCase(),
        ).length;
        options.push({
          entryIdx,
          provider: c.provider,
          model: c.model,
          label: c.label,
          effort: nearestSupportedEffort(entry.effort, c.supportedEfforts),
          costRank: tier ? COST_RANK[tier] : 2,
          headroom: c.headroom,
          liveCount,
          sameAsAuthor: Boolean(routing.avoid_author_provider && authorProvider === c.provider),
        });
      }
    }
  });

  if (options.length === 0) {
    const needsFree = routing.entries.some(
      (e) => e.selector.kind === "match" && e.selector.max_cost === "free",
    );
    return {
      ok: false,
      reason: needsFree
        ? allowAnyFreeModels
          ? "No connected :free model detected yet (add a fallback or approve a model below)"
          : "Switch Free models to \"Any free\" or approve a model below"
        : "No connected model matches this rule",
    };
  }

  const hasNonAuthor = options.some((o) => !o.sameAsAuthor);
  const eligible = options.filter((o) => !hasNonAuthor || !o.sameAsAuthor);
  eligible.sort((a, b) => {
    if (routing.strategy === "cheapest") {
      return (
        a.costRank - b.costRank ||
        b.headroom - a.headroom ||
        a.liveCount - b.liveCount ||
        a.entryIdx - b.entryIdx
      );
    }
    if (routing.strategy === "council") {
      const aOcc = a.liveCount > 0 ? 1 : 0;
      const bOcc = b.liveCount > 0 ? 1 : 0;
      return (
        aOcc - bOcc ||
        a.liveCount - b.liveCount ||
        a.entryIdx - b.entryIdx ||
        b.headroom - a.headroom
      );
    }
    return a.liveCount - b.liveCount || b.headroom - a.headroom || a.entryIdx - b.entryIdx;
  });

  const picked = eligible[0]!;
  return {
    ok: true,
    provider: picked.provider,
    model: picked.model,
    modelLabel: picked.label,
    effort: picked.effort,
  };
}

export function countOffProfileCrew(
  routing: RoleRouting | null | undefined,
  approvedFreeModels: readonly string[],
  crew: readonly LiveCrewRoutingRef[],
  allowAnyFreeModels = false,
): number {
  if (!routing || routing.entries.length === 0) return 0;
  const liveOfRole = crew.filter(
    (w) =>
      w.role === routing.role &&
      w.state !== "merged" &&
      w.state !== "aborted" &&
      w.state !== "failed",
  );
  let off = 0;
  for (const w of liveOfRole) {
    if (!w.provider || !w.model) continue;
    const matchesAny = routing.entries.some((e) => {
      if (e.selector.kind === "exact") {
        return (
          e.selector.provider === w.provider &&
          e.selector.model.toLowerCase() === w.model!.toLowerCase()
        );
      }
      const provs = e.selector.providers ?? [];
      if (provs.length > 0 && !provs.includes(w.provider!)) return false;
      if (e.selector.max_cost) {
        const tier = modelCostTier(
          w.provider!,
          w.model!,
          approvedFreeModels,
          allowAnyFreeModels,
        );
        return tier !== null && COST_RANK[tier] <= COST_RANK[e.selector.max_cost];
      }
      return true;
    });
    if (!matchesAny) off += 1;
  }
  return off;
}
