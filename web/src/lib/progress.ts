import type {
  BenchmarkCompetitor,
  BenchmarkSuite,
  ChatCard,
  IdeaStage,
  MissionProgress,
  ProgressChart,
  ProgressIdea,
  ProgressSplit,
  ProgressTone,
} from "../api/types";

export type ProgressTabId = "benchmarks" | "lineage" | "brief" | "research";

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
 * Builds up to 4 high-signal utilitarian tabs:
 * 1. Benchmarks — grouped multi-benchmark overlays + table
 * 2. Ideas — compact 1:1 lineage + operational claimed/unclaimed assignment table
 * 3. Brief & AHAs — current implementation/playbook + proven AHAs & disproven myths
 * 4. Research & Crew — sources, scouts/council findings + live specialist role-to-plan routing
 * Sealed holdout vaults render as a compact header pill instead of a dedicated tab.
 */
export function buildProgressSheetTabs(
  progress: MissionProgress,
  hasSpecialistsOrRouting = false,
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
      label: "Ideas",
      count: ideasCount > 0 ? ideasCount : lineageCount,
    });
  }
  const learningsCount = progress.learnings?.length ?? 0;
  if (progress.brief || learningsCount > 0) {
    tabs.push({
      id: "brief",
      label: "Brief & AHAs",
      ...(learningsCount > 0 ? { count: learningsCount } : {}),
    });
  }
  const findingsCount = progress.research?.findings?.length ?? 0;
  const sourcesTotal = (progress.research?.sources ?? []).reduce((sum, s) => sum + s.count, 0);
  const roleProfilesCount = progress.role_profiles?.length ?? 0;
  if (progress.research || roleProfilesCount > 0 || hasSpecialistsOrRouting) {
    tabs.push({
      id: "research",
      label: "Research & Crew",
      ...(findingsCount > 0
        ? { count: findingsCount }
        : sourcesTotal > 0
          ? { count: sourcesTotal }
          : {}),
    });
  }
  return tabs;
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
