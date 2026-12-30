import type {
  ChatCard,
  MissionProgress,
  ProgressChart,
  ProgressTone,
} from "../api/types";

export type ProgressSectionKey = "chart" | "ideas" | "learnings" | "splits";

export interface ProgressSheetTab {
  readonly id: "overview" | ProgressSectionKey;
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

export function populatedProgressSections(
  progress: MissionProgress,
): readonly ProgressSectionKey[] {
  const out: ProgressSectionKey[] = [];
  if (progress.chart && progress.chart.points.length > 0) {
    out.push("chart");
  }
  if ((progress.ideas?.length ?? 0) > 0) {
    out.push("ideas");
  }
  if ((progress.learnings?.length ?? 0) > 0) {
    out.push("learnings");
  }
  if ((progress.splits?.length ?? 0) > 0) {
    out.push("splits");
  }
  return out;
}

export function buildProgressSheetTabs(
  progress: MissionProgress,
): readonly ProgressSheetTab[] {
  const populated = populatedProgressSections(progress);
  if (populated.length === 0) {
    return [];
  }
  const tabs: ProgressSheetTab[] = [];
  const hasChart = populated.includes("chart");
  if (populated.length >= 2) {
    tabs.push({
      id: "overview",
      label: hasChart ? "Progress" : "Overview",
    });
  } else if (hasChart) {
    tabs.push({ id: "chart", label: "Progress" });
  }

  const ideasCount = progress.ideas?.length ?? 0;
  if (ideasCount > 0) {
    tabs.push({ id: "ideas", label: "Active ideas", count: ideasCount });
  }
  const learningsCount = progress.learnings?.length ?? 0;
  if (learningsCount > 0) {
    tabs.push({ id: "learnings", label: "What we learned", count: learningsCount });
  }
  const splitsCount = progress.splits?.length ?? 0;
  if (splitsCount > 0) {
    tabs.push({ id: "splits", label: "Test integrity", count: splitsCount });
  }
  return tabs;
}

export function overviewPanelsForProgress(
  progress: MissionProgress,
): readonly ProgressSectionKey[] {
  const populated = populatedProgressSections(progress);
  return populated.slice(0, 2);
}

export function computeChartBounds(chart: ProgressChart): ChartBounds {
  const values: number[] = [];
  for (const p of chart.points) {
    if (Number.isFinite(p.value)) {
      values.push(p.value);
    }
  }
  for (const b of chart.baselines ?? []) {
    if (Number.isFinite(b.value)) {
      values.push(b.value);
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
  let min = chart.y_min != null && Number.isFinite(chart.y_min) ? chart.y_min : Math.floor((rawMin - pad) / 5) * 5;
  let max = chart.y_max != null && Number.isFinite(chart.y_max) ? chart.y_max : Math.ceil((rawMax + pad) / 5) * 5;
  if (max <= min) {
    max = min + 10;
  }
  const step = (max - min) / 3;
  const ticks = [min, min + step, min + step * 2, max].map((v) =>
    Math.abs(v - Math.round(v)) < 0.05 ? Math.round(v) : Number(v.toFixed(1)),
  );
  return { min, max, ticks };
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
  const clean = Math.abs(value - Math.round(value)) < 0.05
    ? String(Math.round(value))
    : value.toFixed(1);
  return unit ? `${clean}${unit}` : clean;
}
