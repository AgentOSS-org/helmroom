import { memo, useEffect, useId, useMemo, useState } from "react";
import {
  PROVIDER_PLANS,
  REASONING_LABELS,
  SPECIALIST_ROLES,
  WORKER_ROLE_LABELS,
  WORKER_ROLE_SHORT_LABELS,
  defaultModelSpec,
  findModelSpec,
  modelsForProvider,
  providerLabel,
  resolvePlanHeadline,
  type BenchmarkSuite,
  type IdeaStage,
  type LineageNode,
  type LiveModelInfo,
  type MissionProgress,
  type PlanUsageSummary,
  type ProgressBrief,
  type ProgressIdea,
  type ProgressLearning,
  type ProgressResearch,
  type ProgressSplit,
  type ProviderPlan,
  type ReasoningEffort,
  type RoleProfileOverride,
  type SparklineConfig,
  type WorkerDefaults,
  type WorkerRole,
} from "../api/types";
import {
  benchmarkActualPoints,
  benchmarkCompetitorLatestScore,
  benchmarkLatestOurScore,
  benchmarkOurDelta,
  buildProgressSheetTabs,
  buildUnifiedOverlayXAxis,
  collectCompetitorColumns,
  computeBenchmarkBounds,
  computeBenchmarkStandings,
  computeMultiBenchmarkBounds,
  computeSparklinePoints,
  filterBenchmarks,
  formatChartValue,
  formatSignedDelta,
  ideaStageLabel,
  isIdeaClaimed,
  normalizeIdeaStage,
  resolveBenchmarkGroups,
  resolveBenchmarkSuites,
  resolveSealedSplits,
  shortBenchmarkLabel,
  toneClassSuffix,
  type ProgressTabId,
  type ResolvedBenchmarkGroup,
} from "../lib/progress";

export interface ProgressCrewRef {
  readonly id: string;
  readonly name: string;
  readonly role?: WorkerRole | undefined;
  readonly state?: string | undefined;
}

interface BannerProps {
  readonly progress: MissionProgress | null;
  readonly sheetOpen: boolean;
  readonly onToggleSheet: () => void;
}

interface SheetProps {
  readonly progress: MissionProgress | null;
  readonly open: boolean;
  readonly onClose: () => void;
  readonly crew?: readonly ProgressCrewRef[];
  readonly liveModels?: readonly LiveModelInfo[];
  readonly planUsage?: readonly PlanUsageSummary[];
  readonly workerDefaults?: WorkerDefaults | undefined;
  readonly onSelectWorker?: ((workerId: string) => void) | undefined;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
  readonly onUpdateRoleProfiles?:
    | ((roleProfiles: readonly RoleProfileOverride[]) => Promise<void>)
    | undefined;
}

/** High-contrast, restrained palette for overlaid benchmarks & rival lines (no neon gradients). */
const SERIES_COLORS = [
  "#f05a28",
  "#60a5fa",
  "#34d399",
  "#a78bfa",
  "#f59e0b",
  "#22d3ee",
  "#f472b6",
  "#a3e635",
  "#fb7185",
  "#94a3b8",
] as const;

const RIVAL_CURVE_COLORS = [
  "#60a5fa",
  "#a78bfa",
  "#22d3ee",
  "#f59e0b",
  "#94a3b8",
  "#f472b6",
  "#34d399",
] as const;

function LockIcon({
  size = 11,
  className = "",
}: {
  readonly size?: number;
  readonly className?: string;
}) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      className={className}
      aria-hidden="true"
    >
      <rect
        x="3"
        y="7.2"
        width="10"
        height="7"
        rx="1.8"
        stroke="currentColor"
        strokeWidth="1.5"
      />
      <path
        d="M5.2 7.2V5.3a2.8 2.8 0 0 1 5.6 0v1.9"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
      />
    </svg>
  );
}

function splitLabel(split: BenchmarkSuite["split"]): string {
  switch (split) {
    case "blind":
      return "Blind";
    case "sealed":
      return "Sealed";
    default:
      return "Open";
  }
}

function splitToneClass(split: BenchmarkSuite["split"]): string {
  switch (split) {
    case "blind":
      return "split-blind";
    case "sealed":
      return "split-sealed";
    default:
      return "split-open";
  }
}

function RoleChip({ role }: { readonly role: WorkerRole }) {
  if (role === "general") {
    return null;
  }
  return (
    <span className={`role-tag role-${role}`}>
      {WORKER_ROLE_SHORT_LABELS[role]}
    </span>
  );
}

function BannerSparkline({ config }: { readonly config: SparklineConfig }) {
  if (config.kind === "pips") {
    const total = Math.max(1, Math.min(24, config.total ?? 12));
    const filled = Math.max(0, Math.min(total, config.filled ?? 0));
    return (
      <div
        className="progress-pips"
        role="img"
        aria-label={`${filled} of ${total} complete`}
      >
        {Array.from({ length: total }, (_, idx) => (
          <span
            key={idx}
            className={`progress-pip ${idx < filled ? "progress-pip-filled" : ""}`}
          />
        ))}
      </div>
    );
  }

  const pts = computeSparklinePoints(config.values ?? [], 52, 18, 2, 2);
  if (pts.length < 2) {
    return null;
  }
  const poly = pts.map((p) => `${p.x},${p.y}`).join(" ");
  const last = pts[pts.length - 1]!;
  return (
    <svg
      width="52"
      height="18"
      viewBox="0 0 52 18"
      className="progress-spark-svg"
      role="img"
      aria-label="Progress trend"
    >
      <polyline
        fill="none"
        stroke="var(--accent)"
        strokeWidth="1.6"
        strokeLinecap="round"
        strokeLinejoin="round"
        points={poly}
      />
      <circle cx={last.x} cy={last.y} r="2.2" fill="var(--accent)" />
    </svg>
  );
}

export const MissionProgressBanner = memo(function MissionProgressBanner({
  progress,
  sheetOpen,
  onToggleSheet,
}: BannerProps) {
  if (!progress || !progress.slots || progress.slots.length === 0) {
    return null;
  }

  return (
    <div
      className="progress-banner"
      role="region"
      aria-label={progress.title || "Mission progress"}
    >
      <div className="progress-banner-left">
        {progress.sparkline && (
          <div className="progress-spark-wrap">
            <BannerSparkline config={progress.sparkline} />
          </div>
        )}
        <div className="progress-slots">
          {progress.slots.slice(0, 4).map((slot, idx) => {
            const tone = toneClassSuffix(slot.tone);
            return (
              <div className="progress-slot" key={`${slot.label}-${idx}`}>
                <span className="progress-slot-label">{slot.label}</span>
                <span className="progress-slot-value-row">
                  {slot.locked ? (
                    <LockIcon size={11} className="progress-lock-icon" />
                  ) : (
                    <span className={`progress-tone-dot tone-${tone}`} aria-hidden="true" />
                  )}
                  <span className="progress-slot-value">{slot.value}</span>
                  {slot.delta && (
                    <span className={`progress-slot-delta tone-${tone}`}>{slot.delta}</span>
                  )}
                </span>
              </div>
            );
          })}
        </div>
      </div>

      <div className="progress-banner-right">
        <button
          type="button"
          className={`progress-toggle-btn ${sheetOpen ? "progress-toggle-btn-open" : ""}`}
          aria-expanded={sheetOpen}
          onClick={onToggleSheet}
        >
          <span>{sheetOpen ? "Hide" : "Details"}</span>
          <span aria-hidden="true">{sheetOpen ? "▴" : "▾"}</span>
        </button>
      </div>
    </div>
  );
});

/* -------------------------------------------------------------------------
 * Benchmarks Tab — Multi-Benchmark Overlay Graph + Solo vs Rivals + Grouped Table
 * ------------------------------------------------------------------------- */

/** Plots 2+ benchmarks laid directly over each other on one crisp compact SVG. */
function MultiBenchmarkOverlayView({
  groupName,
  groupNote,
  candidateSuites,
  checkedIds,
  onToggleChecked,
  onSelectAll,
  onClearAll,
  onSoloSuite,
  ourLabel,
}: {
  readonly groupName: string;
  readonly groupNote: string | null;
  readonly candidateSuites: readonly BenchmarkSuite[];
  readonly checkedIds: ReadonlySet<string>;
  readonly onToggleChecked: (id: string) => void;
  readonly onSelectAll: () => void;
  readonly onClearAll: () => void;
  readonly onSoloSuite: (id: string) => void;
  readonly ourLabel: string;
}) {
  const [hoveredId, setHoveredId] = useState<string | null>(null);
  const openSuites = useMemo(
    () => candidateSuites.filter((s) => s.split !== "sealed" && (s.our_points?.length ?? 0) > 0),
    [candidateSuites],
  );
  const colorById = useMemo(() => {
    const m = new Map<string, string>();
    openSuites.forEach((s, idx) => {
      m.set(s.id, SERIES_COLORS[idx % SERIES_COLORS.length]!);
    });
    return m;
  }, [openSuites]);

  const activeSuites = useMemo(
    () => openSuites.filter((s) => checkedIds.has(s.id)),
    [openSuites, checkedIds],
  );

  const width = 540;
  const height = 190;
  const padL = 36;
  const padR = 102;
  const padT = 14;
  const padB = 22;
  const plotW = width - padL - padR;
  const plotH = height - padT - padB;

  const xLabels = useMemo(() => buildUnifiedOverlayXAxis(activeSuites), [activeSuites]);
  const bounds = useMemo(
    () => computeMultiBenchmarkBounds(activeSuites, false),
    [activeSuites],
  );
  const commonUnit = activeSuites[0]?.unit ?? "%";

  const yFor = (val: number) =>
    padT + (1 - (val - bounds.min) / Math.max(0.0001, bounds.max - bounds.min)) * plotH;
  const xForLabel = (label: string, fallbackIdx: number, fallbackTotal: number) => {
    const idx = xLabels.indexOf(label);
    if (idx >= 0) {
      return xLabels.length <= 1
        ? padL + plotW / 2
        : padL + (idx / (xLabels.length - 1)) * plotW;
    }
    return fallbackTotal <= 1
      ? padL + plotW / 2
      : padL + (fallbackIdx / (fallbackTotal - 1)) * plotW;
  };

  // End-of-line short labels on the right gutter with anti-overlap spacing
  const endLabels = useMemo(() => {
    const raw = activeSuites
      .map((s) => {
        const actual = benchmarkActualPoints(s);
        const last = actual[actual.length - 1];
        if (!last) return null;
        return {
          id: s.id,
          label: `${shortBenchmarkLabel(s.name, 9)} ${formatChartValue(last.value, s.unit)}`,
          rawY: yFor(last.value),
          color: colorById.get(s.id) ?? SERIES_COLORS[0],
        };
      })
      .filter((x): x is NonNullable<typeof x> => x !== null)
      .sort((a, b) => a.rawY - b.rawY);

    const placed: Array<(typeof raw)[number] & { readonly y: number }> = [];
    let lastY = -999;
    for (const item of raw) {
      let y = item.rawY;
      if (y - lastY < 11.5) {
        y = lastY + 11.5;
      }
      y = Math.max(padT + 5, Math.min(padT + plotH - 2, y));
      placed.push({ ...item, y });
      lastY = y;
    }
    return placed;
  }, [activeSuites, bounds, colorById, padT, plotH]);

  const hoveredSuite = hoveredId ? openSuites.find((s) => s.id === hoveredId) ?? null : null;
  const hoveredHud = useMemo(() => {
    if (!hoveredSuite) return null;
    const score = benchmarkLatestOurScore(hoveredSuite);
    const delta = benchmarkOurDelta(hoveredSuite);
    const standings = computeBenchmarkStandings(hoveredSuite, ourLabel);
    const ours = standings.find((r) => r.isOurs);
    const rival = standings.find((r) => !r.isOurs);
    const parts: string[] = [shortBenchmarkLabel(hoveredSuite.name, 26)];
    if (score !== null) {
      parts.push(formatChartValue(score, hoveredSuite.unit));
    }
    if (delta !== null && Math.abs(delta) > 0.01) {
      parts.push(`(${formatSignedDelta(delta, hoveredSuite.unit)})`);
    }
    if (ours) {
      parts.push(`#${ours.rank}/${standings.length}`);
    }
    if (rival && score !== null) {
      const gap = Number((score - rival.score).toFixed(1));
      parts.push(`vs ${rival.name} ${formatChartValue(rival.score, hoveredSuite.unit)} (${formatSignedDelta(gap, hoveredSuite.unit)})`);
    }
    return parts.join(" · ");
  }, [hoveredSuite, ourLabel]);

  return (
    <div className="bench-compact-grid">
      <section className="progress-panel bench-chart-panel" aria-label={`${groupName} overlay`}>
        <div className="progress-panel-head">
          <div className="bench-head-inline">
            <h3 className="progress-panel-title">{groupName}</h3>
            {groupNote && <span className="progress-panel-sub">{groupNote}</span>}
          </div>
          <span className="bench-hud-readout mono">
            {hoveredHud ?? `${activeSuites.length} overlaid · click name to solo vs rivals`}
          </span>
        </div>

        {activeSuites.length === 0 ? (
          <div className="bench-empty-box">
            Check one or more benchmarks on the right to plot them here.
          </div>
        ) : (
          <div className="progress-chart-wrap">
            <svg
              className="progress-chart-svg"
              viewBox={`0 0 ${width} ${height}`}
              role="img"
              aria-label={`${groupName} overlaid benchmarks`}
            >
              {bounds.ticks.map((t, idx) => {
                const y = yFor(t);
                return (
                  <g key={idx}>
                    <line
                      x1={padL}
                      y1={y}
                      x2={width - padR}
                      y2={y}
                      className="progress-chart-grid"
                    />
                    <text
                      x={padL - 5}
                      y={y + 3}
                      textAnchor="end"
                      className="progress-chart-axis"
                    >
                      {formatChartValue(t, commonUnit)}
                    </text>
                  </g>
                );
              })}

              {activeSuites.map((suite) => {
                const color = colorById.get(suite.id) ?? SERIES_COLORS[0];
                const pts = suite.our_points ?? [];
                const actual = pts.filter((p) => !p.projected);
                const coords = actual.map((p, i) => ({
                  x: xForLabel(p.label, i, actual.length),
                  y: yFor(p.value),
                  pt: p,
                }));
                const pathD = coords
                  .map((c, i) => `${i === 0 ? "M" : "L"}${c.x.toFixed(1)},${c.y.toFixed(1)}`)
                  .join(" ");
                const dimmed = hoveredId !== null && hoveredId !== suite.id;
                const focused = hoveredId === suite.id;
                return (
                  <g
                    key={suite.id}
                    className="bench-overlay-series"
                    opacity={dimmed ? 0.2 : 1}
                    onMouseEnter={() => setHoveredId(suite.id)}
                    onMouseLeave={() => setHoveredId(null)}
                    onClick={() => onSoloSuite(suite.id)}
                  >
                    {coords.length >= 2 && (
                      <path
                        d={pathD}
                        fill="none"
                        stroke={color}
                        strokeWidth={focused ? 2.6 : 1.75}
                        strokeLinecap="round"
                        strokeLinejoin="round"
                      />
                    )}
                    {coords.map((c, idx) => (
                      <circle
                        key={`${suite.id}-${idx}`}
                        cx={c.x}
                        cy={c.y}
                        r={focused ? 3.2 : idx === coords.length - 1 ? 2.8 : 2.1}
                        fill={color}
                      >
                        <title>
                          {suite.name} @ {c.pt.label}: {formatChartValue(c.pt.value, suite.unit)}
                          {c.pt.note ? ` (${c.pt.note})` : ""}
                        </title>
                      </circle>
                    ))}
                  </g>
                );
              })}

              {endLabels.map((lbl) => {
                const dimmed = hoveredId !== null && hoveredId !== lbl.id;
                return (
                  <text
                    key={`end-${lbl.id}`}
                    x={width - padR + 5}
                    y={lbl.y + 3}
                    textAnchor="start"
                    fill={lbl.color}
                    fontSize="8.8"
                    fontFamily="var(--font-mono)"
                    fontWeight={hoveredId === lbl.id ? "700" : "600"}
                    opacity={dimmed ? 0.25 : 0.95}
                    className="bench-end-lbl"
                    onMouseEnter={() => setHoveredId(lbl.id)}
                    onMouseLeave={() => setHoveredId(null)}
                    onClick={() => onSoloSuite(lbl.id)}
                  >
                    {lbl.label}
                  </text>
                );
              })}

              {(() => {
                const lastIdx = xLabels.length - 1;
                const lastX =
                  xLabels.length <= 1 ? padL + plotW / 2 : padL + plotW;
                let prevX = -999;
                return xLabels.map((lbl, idx) => {
                  const x =
                    xLabels.length <= 1
                      ? padL + plotW / 2
                      : padL + (idx / (xLabels.length - 1)) * plotW;
                  const isEdge = idx === 0 || idx === lastIdx;
                  const minGap = prevX === padL ? 94 : 76;
                  if (!isEdge && (x - prevX < minGap || lastX - x < 94)) {
                    return null;
                  }
                  prevX = x;
                  const anchor = idx === 0 ? "start" : idx === lastIdx ? "end" : "middle";
                  const shortLbl = lbl.length > 10 ? `${lbl.slice(0, 9)}…` : lbl;
                  return (
                    <text
                      key={`ox-${idx}`}
                      x={x}
                      y={height - 5}
                      textAnchor={anchor}
                      className="progress-chart-axis"
                    >
                      {shortLbl}
                    </text>
                  );
                });
              })()}
            </svg>
          </div>
        )}
      </section>

      <section className="progress-panel bench-side-panel" aria-label="Overlaid benchmarks">
        <div className="progress-panel-head">
          <h3 className="progress-panel-title">
            Series ({activeSuites.length}/{openSuites.length})
          </h3>
          <div className="bench-side-links">
            <button type="button" className="bench-link-btn" onClick={onSelectAll}>
              All
            </button>
            <span className="bench-link-sep">·</span>
            <button type="button" className="bench-link-btn" onClick={onClearAll}>
              None
            </button>
          </div>
        </div>
        <div className="bench-series-list">
          {openSuites.map((s) => {
            const checked = checkedIds.has(s.id);
            const color = colorById.get(s.id) ?? SERIES_COLORS[0];
            const score = benchmarkLatestOurScore(s);
            const delta = benchmarkOurDelta(s);
            const standings = computeBenchmarkStandings(s, ourLabel);
            const ours = standings.find((r) => r.isOurs);
            const deltaGood =
              delta !== null &&
              (s.higher_is_better !== false ? delta >= 0 : delta <= 0);
            return (
              <div
                key={s.id}
                className={`bench-series-row ${hoveredId === s.id ? "is-hovered" : ""} ${!checked ? "is-muted" : ""}`}
                onMouseEnter={() => setHoveredId(s.id)}
                onMouseLeave={() => setHoveredId(null)}
              >
                <label className="bench-series-check" title="Toggle on overlay chart">
                  <input
                    type="checkbox"
                    checked={checked}
                    onChange={() => onToggleChecked(s.id)}
                  />
                  <span
                    className="bench-series-dot"
                    style={{ background: checked ? color : "var(--line-strong)" }}
                  />
                </label>
                <button
                  type="button"
                  className="bench-series-name-btn"
                  title={`${s.name} — click to solo vs rivals`}
                  onClick={() => onSoloSuite(s.id)}
                >
                  {shortBenchmarkLabel(s.name, 20)}
                </button>
                <span className="bench-series-nums mono">
                  <span className="bench-series-val">
                    {score !== null ? formatChartValue(score, s.unit) : "—"}
                  </span>
                  {delta !== null && Math.abs(delta) > 0.01 && s.x_axis_kind !== "scale" && (
                    <span className={`bench-series-delta ${deltaGood ? "tone-ok" : "tone-danger"}`}>
                      {formatSignedDelta(delta, "")}
                    </span>
                  )}
                  {ours && (
                    <span
                      className={`bench-mini-rank ${ours.rank === 1 ? "is-first" : ""}`}
                    >
                      #{ours.rank}/{standings.length}
                    </span>
                  )}
                </span>
              </div>
            );
          })}
        </div>
      </section>
    </div>
  );
}

/** Plots a single benchmark in full detail vs ALL its rivals + compact Standings. */
function SoloBenchmarkGraphView({
  suite,
  ourLabel,
  siblingSuites,
  canReturnToOverlay,
  onReturnToOverlay,
  onSelectSibling,
}: {
  readonly suite: BenchmarkSuite;
  readonly ourLabel: string;
  readonly siblingSuites: readonly BenchmarkSuite[];
  readonly canReturnToOverlay: boolean;
  readonly onReturnToOverlay: () => void;
  readonly onSelectSibling: (id: string) => void;
}) {
  const gradId = useId().replace(/:/g, "");
  const bounds = useMemo(() => computeBenchmarkBounds(suite), [suite]);
  const standings = useMemo(
    () => computeBenchmarkStandings(suite, ourLabel),
    [suite, ourLabel],
  );

  const width = 540;
  const height = 190;
  const padL = 36;
  const padR = 14;
  const padT = 16;
  const padB = 22;
  const plotW = width - padL - padR;
  const plotH = height - padT - padB;

  const yFor = (val: number) =>
    padT + (1 - (val - bounds.min) / Math.max(0.0001, bounds.max - bounds.min)) * plotH;

  const ourPoints = suite.our_points ?? [];
  const multiPointRivals = useMemo(
    () => (suite.competitors ?? []).filter((c) => (c.points?.length ?? 0) >= 2),
    [suite.competitors],
  );
  const fixedRivals = useMemo(
    () =>
      (suite.competitors ?? []).filter(
        (c) => (c.points?.length ?? 0) < 2 && c.score != null && Number.isFinite(c.score),
      ),
    [suite.competitors],
  );

  const xLabels = useMemo(() => {
    if (ourPoints.length > 0) {
      return ourPoints.map((p) => p.label);
    }
    const firstMulti = multiPointRivals[0];
    return firstMulti?.points ? firstMulti.points.map((p) => p.label) : [];
  }, [ourPoints, multiPointRivals]);

  const xForIdx = (idx: number, count: number) =>
    count <= 1 ? padL + plotW / 2 : padL + (idx / (count - 1)) * plotW;
  const xForLabel = (label: string, fallbackIdx: number, count: number) => {
    const match = xLabels.indexOf(label);
    return match >= 0 ? xForIdx(match, xLabels.length) : xForIdx(fallbackIdx, count);
  };

  const actualCoords: Array<{ readonly x: number; readonly y: number; readonly idx: number }> = [];
  const projectedCoords: Array<{ readonly x: number; readonly y: number; readonly idx: number }> = [];
  ourPoints.forEach((p, idx) => {
    const coord = { x: xForIdx(idx, ourPoints.length), y: yFor(p.value), idx };
    if (p.projected) projectedCoords.push(coord);
    else actualCoords.push(coord);
  });

  const actualPath = actualCoords
    .map((c, i) => `${i === 0 ? "M" : "L"}${c.x.toFixed(1)},${c.y.toFixed(1)}`)
    .join(" ");
  const firstActual = actualCoords[0];
  const lastActual = actualCoords[actualCoords.length - 1];
  const areaPath =
    actualCoords.length >= 2 && firstActual && lastActual && multiPointRivals.length === 0
      ? `${actualPath} L${lastActual.x.toFixed(1)},${(padT + plotH).toFixed(1)} L${firstActual.x.toFixed(1)},${(padT + plotH).toFixed(1)} Z`
      : "";
  const projectedSegment =
    lastActual && projectedCoords.length > 0
      ? [lastActual, ...projectedCoords]
          .map((c, i) => `${i === 0 ? "M" : "L"}${c.x.toFixed(1)},${c.y.toFixed(1)}`)
          .join(" ")
      : "";

  const baselineLines = useMemo(() => {
    const raw = fixedRivals
      .slice(0, 6)
      .map((c, idx) => ({
        comp: c,
        lineY: yFor(c.score!),
        color: RIVAL_CURVE_COLORS[idx % RIVAL_CURVE_COLORS.length]!,
      }))
      .sort((a, b) => a.lineY - b.lineY);
    const placed: Array<(typeof raw)[number] & { readonly labelY: number }> = [];
    let lastLabelY = -999;
    for (const item of raw) {
      let labelY = item.lineY - 3;
      if (labelY - lastLabelY < 13.5) {
        labelY = lastLabelY + 13.5;
      }
      labelY = Math.max(padT + 9, Math.min(padT + plotH - 2, labelY));
      placed.push({ ...item, labelY });
      lastLabelY = labelY;
    }
    return placed;
  }, [fixedRivals, bounds, padT, plotH]);

  const lastActualPoint = lastActual ? ourPoints[lastActual.idx] : undefined;
  const lastProjected = projectedCoords[projectedCoords.length - 1];
  const lastProjectedPoint = lastProjected ? ourPoints[lastProjected.idx] : undefined;
  const ourStanding = standings.find((s) => s.isOurs);
  const runnerUp = standings.find((s) => !s.isOurs);
  const leadLabel =
    ourStanding && runnerUp
      ? `${formatSignedDelta(
          Number((ourStanding.score - runnerUp.score).toFixed(1)),
          suite.unit,
        )} vs ${runnerUp.name}`
      : "";

  if (suite.split === "sealed") {
    return (
      <div className="progress-panel bench-sealed-panel">
        <div className="bench-sealed-title">
          <LockIcon size={12} className="progress-lock-icon" />
          <span>{suite.name} is sealed</span>
        </div>
        <p className="bench-sealed-copy">
          {suite.subtitle || "Held out and hidden from workers until final single-shot evaluation."}
        </p>
      </div>
    );
  }

  return (
    <div className="bench-compact-grid">
      <section className="progress-panel bench-chart-panel" aria-label={suite.name}>
        <div className="progress-panel-head">
          <div className="bench-head-inline">
            {canReturnToOverlay && (
              <button
                type="button"
                className="bench-back-pill"
                onClick={onReturnToOverlay}
              >
                ← Overlay
              </button>
            )}
            <h3 className="progress-panel-title" title={suite.subtitle ?? suite.name}>
              {suite.name}
            </h3>
            <span className={`bench-split-tag ${splitToneClass(suite.split)}`}>
              {splitLabel(suite.split)}
            </span>
          </div>
          {!canReturnToOverlay && siblingSuites.length > 1 && (
            <div className="bench-submode-pills" role="tablist">
              {siblingSuites.map((s) => (
                <button
                  key={s.id}
                  type="button"
                  role="tab"
                  aria-selected={s.id === suite.id}
                  className={`bench-submode-pill ${s.id === suite.id ? "active" : ""}`}
                  onClick={() => onSelectSibling(s.id)}
                >
                  {shortBenchmarkLabel(s.name, 16)}
                </button>
              ))}
            </div>
          )}
        </div>

        <div className="progress-chart-wrap">
          <svg
            className="progress-chart-svg"
            viewBox={`0 0 ${width} ${height}`}
            role="img"
            aria-label={suite.name}
          >
            <defs>
              <linearGradient id={gradId} x1="0" y1="0" x2="0" y2="1">
                <stop offset="0%" stopColor="var(--accent)" stopOpacity="0.18" />
                <stop offset="100%" stopColor="var(--accent)" stopOpacity="0" />
              </linearGradient>
            </defs>

            {bounds.ticks.map((t, idx) => {
              const y = yFor(t);
              return (
                <g key={idx}>
                  <line
                    x1={padL}
                    y1={y}
                    x2={width - padR}
                    y2={y}
                    className="progress-chart-grid"
                  />
                  <text
                    x={padL - 5}
                    y={y + 3}
                    textAnchor="end"
                    className="progress-chart-axis"
                  >
                    {formatChartValue(t, suite.unit)}
                  </text>
                </g>
              );
            })}

            {baselineLines.map((b) => (
              <g key={b.comp.id}>
                <line
                  x1={padL}
                  y1={b.lineY}
                  x2={width - padR}
                  y2={b.lineY}
                  stroke={b.color}
                  strokeWidth="1.1"
                  strokeDasharray="3 3"
                  opacity="0.6"
                />
                <text
                  x={width - padR}
                  y={b.labelY}
                  textAnchor="end"
                  fill={b.color}
                  fontSize="9"
                  opacity="0.92"
                  className="bench-svg-halo"
                >
                  {b.comp.name} · {formatChartValue(b.comp.score!, suite.unit)}
                </text>
              </g>
            ))}

            {multiPointRivals.map((rival, rIdx) => {
              const pts = rival.points ?? [];
              const color = RIVAL_CURVE_COLORS[rIdx % RIVAL_CURVE_COLORS.length]!;
              const path = pts
                .map(
                  (pt, i) =>
                    `${i === 0 ? "M" : "L"}${xForLabel(pt.label, i, pts.length).toFixed(1)},${yFor(pt.value).toFixed(1)}`,
                )
                .join(" ");
              return (
                <g key={rival.id}>
                  <path
                    d={path}
                    fill="none"
                    stroke={color}
                    strokeWidth="1.5"
                    strokeDasharray={rIdx % 2 === 1 ? "4 3" : undefined}
                    opacity="0.82"
                  />
                  {pts.map((pt, i) => (
                    <circle
                      key={`${rival.id}-${i}`}
                      cx={xForLabel(pt.label, i, pts.length)}
                      cy={yFor(pt.value)}
                      r="2.2"
                      fill={color}
                    >
                      <title>
                        {rival.name} @ {pt.label}: {formatChartValue(pt.value, suite.unit)}
                      </title>
                    </circle>
                  ))}
                </g>
              );
            })}

            {areaPath && <path d={areaPath} fill={`url(#${gradId})`} />}
            {actualPath && <path d={actualPath} className="progress-chart-line" />}
            {projectedSegment && (
              <path d={projectedSegment} className="progress-chart-projected" />
            )}

            {actualCoords.map((c, idx) => {
              const isLatest = idx === actualCoords.length - 1;
              const pt = ourPoints[c.idx]!;
              return (
                <circle
                  key={`a-${c.idx}`}
                  cx={c.x}
                  cy={c.y}
                  r={isLatest ? 3.8 : 2.6}
                  className={isLatest ? "progress-chart-point-latest" : "progress-chart-point"}
                >
                  <title>
                    {ourLabel} @ {pt.label}: {formatChartValue(pt.value, suite.unit)}
                    {pt.note ? ` (${pt.note})` : ""}
                  </title>
                </circle>
              );
            })}

            {projectedCoords.map((c) => {
              const pt = ourPoints[c.idx]!;
              return (
                <circle
                  key={`p-${c.idx}`}
                  cx={c.x}
                  cy={c.y}
                  r="3.1"
                  className="progress-chart-point-projected"
                >
                  <title>
                    {pt.label}: {formatChartValue(pt.value, suite.unit)}
                  </title>
                </circle>
              );
            })}

            {lastActual && lastActualPoint && (
              <text
                x={Math.min(lastActual.x, width - padR - 2)}
                y={Math.max(12, lastActual.y - 8)}
                textAnchor={lastActual.x > width - 80 ? "end" : "middle"}
                className="progress-chart-callout bench-svg-halo"
              >
                {formatChartValue(lastActualPoint.value, suite.unit)}
              </text>
            )}

            {lastProjected && lastProjectedPoint && (
              <text
                x={Math.min(lastProjected.x, width - padR - 2)}
                y={Math.max(12, lastProjected.y - 8)}
                textAnchor="end"
                className="progress-chart-callout-projected bench-svg-halo"
              >
                {formatChartValue(lastProjectedPoint.value, suite.unit)} ↑
              </text>
            )}

            {(() => {
              const lastIdx = xLabels.length - 1;
              const lastX = xForIdx(lastIdx, xLabels.length);
              let prevX = -999;
              return xLabels.map((lbl, idx) => {
                const x = xForIdx(idx, xLabels.length);
                const isEdge = idx === 0 || idx === lastIdx;
                const minGap = prevX === padL ? 96 : 78;
                if (!isEdge && (x - prevX < minGap || lastX - x < 96)) {
                  return null;
                }
                prevX = x;
                const anchor = idx === 0 ? "start" : idx === lastIdx ? "end" : "middle";
                const shortLbl = lbl.length > 10 ? `${lbl.slice(0, 9)}…` : lbl;
                return (
                  <text
                    key={`x-${idx}`}
                    x={x}
                    y={height - 5}
                    textAnchor={anchor}
                    className="progress-chart-axis"
                  >
                    {shortLbl}
                  </text>
                );
              });
            })()}
          </svg>
        </div>

        {multiPointRivals.length > 0 && (
          <div className="bench-curve-legend">
            <span className="bench-legend-item">
              <span className="bench-legend-swatch" style={{ background: "var(--accent)" }} />
              <span>{ourLabel}</span>
            </span>
            {multiPointRivals.map((r, i) => (
              <span className="bench-legend-item" key={r.id}>
                <span
                  className="bench-legend-swatch"
                  style={{ background: RIVAL_CURVE_COLORS[i % RIVAL_CURVE_COLORS.length] }}
                />
                <span>{r.name}</span>
              </span>
            ))}
          </div>
        )}
      </section>

      <section className="progress-panel bench-side-panel" aria-label="Standings">
        <div className="progress-panel-head">
          <h3 className="progress-panel-title">Standings</h3>
          {leadLabel && <span className="progress-panel-sub mono">{leadLabel}</span>}
        </div>
        {standings.length === 0 ? (
          <p className="bench-empty-copy">No scored systems recorded yet.</p>
        ) : (
          <div className="bench-standings-list">
            {standings.map((row) => (
              <div
                key={row.id}
                className={`bench-stand-row ${row.isOurs ? "bench-stand-row-ours" : ""}`}
                title={row.note || undefined}
              >
                <span className="bench-stand-left">
                  <span className="bench-stand-rank mono">#{row.rank}</span>
                  <span className="bench-stand-name">{row.name}</span>
                </span>
                <span className="bench-stand-right mono">
                  <span className={`bench-stand-score ${row.isOurs ? "is-ours" : ""}`}>
                    {formatChartValue(row.score, suite.unit)}
                  </span>
                  {row.isOurs &&
                  suite.x_axis_kind !== "scale" &&
                  row.deltaVsStart != null &&
                  Math.abs(row.deltaVsStart) > 0.01 ? (
                    <span
                      className={`bench-stand-delta ${
                        (suite.higher_is_better !== false
                          ? row.deltaVsStart > 0
                          : row.deltaVsStart < 0)
                          ? "tone-ok"
                          : "tone-danger"
                      }`}
                    >
                      {formatSignedDelta(row.deltaVsStart, suite.unit)}
                    </span>
                  ) : !row.isOurs && Math.abs(row.gapToBest) > 0.01 ? (
                    <span className="bench-stand-gap">
                      {formatSignedDelta(row.gapToBest, suite.unit)}
                    </span>
                  ) : null}
                </span>
              </div>
            ))}
          </div>
        )}
      </section>
    </div>
  );
}

/** High-density grouped comparison table: ~15 rows visible at once, grouped by agent categories. */
function BenchmarkTableView({
  groups,
  ourLabel,
  onSelectBenchmarkForGraph,
}: {
  readonly groups: readonly ResolvedBenchmarkGroup[];
  readonly ourLabel: string;
  readonly onSelectBenchmarkForGraph: (suiteId: string, groupName: string) => void;
}) {
  const [showAllRivals, setShowAllRivals] = useState(false);
  const allSuites = useMemo(() => groups.flatMap((g) => g.suites), [groups]);
  const allRivals = useMemo(() => collectCompetitorColumns(allSuites), [allSuites]);
  const visibleRivals = showAllRivals ? allRivals : allRivals.slice(0, 5);
  const hasMoreRivals = allRivals.length > 5;
  const colSpan = 5 + visibleRivals.length;

  return (
    <section className="progress-panel bench-table-panel" aria-label="Benchmarks comparison table">
      <div className="progress-panel-head">
        <div className="bench-head-inline">
          <h3 className="progress-panel-title">
            {allSuites.length} benchmark{allSuites.length === 1 ? "" : "s"} across {groups.length}{" "}
            group{groups.length === 1 ? "" : "s"}
          </h3>
          <span className="progress-panel-sub">Click any row to inspect curve vs rivals</span>
        </div>
        {hasMoreRivals && (
          <button
            type="button"
            className="bench-rivals-toggle"
            onClick={() => setShowAllRivals((v) => !v)}
          >
            {showAllRivals ? "Top 5 rivals ◂" : `All ${allRivals.length} rivals ▸`}
          </button>
        )}
      </div>

      <div className="bench-table-scroll">
        <table className="bench-table">
          <thead>
            <tr>
              <th className="bench-sticky-col">Benchmark</th>
              <th>Split</th>
              <th className="num">{ourLabel}</th>
              <th className="num">Δ</th>
              {visibleRivals.map((r) => (
                <th className="num" key={r.id}>
                  {r.name}
                </th>
              ))}
              <th className="num">Rank</th>
            </tr>
          </thead>
          <tbody>
            {groups.map((grp) => (
              <GroupTableSection
                key={grp.id}
                group={grp}
                ourLabel={ourLabel}
                visibleRivals={visibleRivals}
                colSpan={colSpan}
                showGroupHeader={groups.length > 1}
                onSelectBenchmarkForGraph={onSelectBenchmarkForGraph}
              />
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

function GroupTableSection({
  group,
  ourLabel,
  visibleRivals,
  colSpan,
  showGroupHeader,
  onSelectBenchmarkForGraph,
}: {
  readonly group: ResolvedBenchmarkGroup;
  readonly ourLabel: string;
  readonly visibleRivals: readonly { readonly id: string; readonly name: string }[];
  readonly colSpan: number;
  readonly showGroupHeader: boolean;
  readonly onSelectBenchmarkForGraph: (suiteId: string, groupName: string) => void;
}) {
  return (
    <>
      {showGroupHeader && (
        <tr className="bench-group-divider-row">
          <td colSpan={colSpan}>
            <span className="bench-group-divider-name">{group.name}</span>
            <span className="bench-group-divider-count mono">{group.suites.length}</span>
            {group.metricNote && (
              <span className="bench-group-divider-note">{group.metricNote}</span>
            )}
          </td>
        </tr>
      )}
      {group.suites.map((suite) => {
        const isSealed = suite.split === "sealed";
        const ourScore = benchmarkLatestOurScore(suite);
        const delta = benchmarkOurDelta(suite);
        const standings = computeBenchmarkStandings(suite, ourLabel);
        const ourStanding = standings.find((s) => s.isOurs);
        const compMap = new Map<string, number>();
        for (const c of suite.competitors ?? []) {
          const v = benchmarkCompetitorLatestScore(c);
          if (v !== null) compMap.set(c.id, v);
        }
        const higher = suite.higher_is_better !== false;
        const deltaGood = delta != null && (higher ? delta >= 0 : delta <= 0);
        return (
          <tr
            key={suite.id}
            className={isSealed ? "bench-row-sealed" : "bench-row-clickable"}
            title={suite.subtitle ?? suite.name}
            onClick={() => {
              if (!isSealed) onSelectBenchmarkForGraph(suite.id, group.name);
            }}
          >
            <td className="bench-sticky-col">
              <div className="bench-cell-inline">
                {isSealed && <LockIcon size={10} className="progress-lock-icon" />}
                <span className="bench-cell-name-text">{suite.name}</span>
                {suite.metric && (
                  <span className="bench-cell-metric mono">{suite.metric}</span>
                )}
              </div>
            </td>
            <td>
              <span className={`bench-split-tag ${splitToneClass(suite.split)}`}>
                {splitLabel(suite.split)}
              </span>
            </td>
            <td className="num bench-ours-val">
              {isSealed || ourScore === null ? "—" : formatChartValue(ourScore, suite.unit)}
            </td>
            <td
              className={`num ${
                delta == null || suite.x_axis_kind === "scale"
                  ? "bench-delta-muted"
                  : deltaGood
                    ? "bench-delta-ok"
                    : "bench-delta-bad"
              }`}
            >
              {isSealed || delta === null ? "—" : formatSignedDelta(delta, suite.unit)}
            </td>
            {visibleRivals.map((col) => {
              const v = compMap.get(col.id);
              return (
                <td className="num" key={col.id}>
                  {isSealed || v == null ? "—" : formatChartValue(v, suite.unit)}
                </td>
              );
            })}
            <td className="num">
              {isSealed ? (
                <span className="bench-rank-pill is-sealed">Sealed</span>
              ) : ourStanding ? (
                <span className={`bench-rank-pill ${ourStanding.rank === 1 ? "is-first" : ""}`}>
                  #{ourStanding.rank}
                  {ourStanding.tied ? "t" : `/${standings.length}`}
                </span>
              ) : (
                "—"
              )}
            </td>
          </tr>
        );
      })}
    </>
  );
}

function BenchmarksTabContent({
  progress,
  suites,
  ourLabel,
  mode,
  onChangeMode,
}: {
  readonly progress: MissionProgress;
  readonly suites: readonly BenchmarkSuite[];
  readonly ourLabel: string;
  readonly mode: "graph" | "table";
  readonly onChangeMode: (m: "graph" | "table") => void;
}) {
  const groups = useMemo(
    () => resolveBenchmarkGroups(progress, suites),
    [progress, suites],
  );
  const defaultGraphGroup = useMemo(() => {
    const firstOverlay = groups.find((g) => g.overlayDefault);
    return firstOverlay?.name ?? groups[0]?.name ?? "__all__";
  }, [groups]);

  const [selectedGroup, setSelectedGroup] = useState<string>(() =>
    mode === "table" ? "__all__" : defaultGraphGroup,
  );
  const [searchQuery, setSearchQuery] = useState("");
  const [soloSuiteId, setSoloSuiteId] = useState<string | null>(null);
  const [checkedByGroup, setCheckedByGroup] = useState<Readonly<Record<string, readonly string[]>>>(
    {},
  );

  useEffect(() => {
    setSelectedGroup(mode === "table" ? "__all__" : defaultGraphGroup);
    setSoloSuiteId(null);
    setCheckedByGroup({});
  }, [progress.mission_id]);

  const prevModeRef = useState(() => ({ mode }))[0];
  useEffect(() => {
    if (prevModeRef.mode !== mode) {
      if (mode === "table" && selectedGroup === defaultGraphGroup && groups.length > 1) {
        setSelectedGroup("__all__");
      } else if (mode === "graph" && selectedGroup === "__all__" && !soloSuiteId) {
        setSelectedGroup(defaultGraphGroup);
      }
      prevModeRef.mode = mode;
    }
  }, [mode, selectedGroup, defaultGraphGroup, groups.length, soloSuiteId, prevModeRef]);

  const filteredSuites = useMemo(
    () => filterBenchmarks(suites, selectedGroup, searchQuery),
    [suites, selectedGroup, searchQuery],
  );
  const filteredGroups = useMemo(() => {
    const allowed = new Set(filteredSuites.map((s) => s.id));
    return groups
      .map((g) => ({
        ...g,
        suites: g.suites.filter((s) => allowed.has(s.id)),
      }))
      .filter((g) => g.suites.length > 0);
  }, [groups, filteredSuites]);

  const activeGroupObj = useMemo(
    () => groups.find((g) => g.name.toLowerCase() === selectedGroup.toLowerCase()) ?? null,
    [groups, selectedGroup],
  );
  const openFiltered = useMemo(
    () => filteredSuites.filter((s) => s.split !== "sealed"),
    [filteredSuites],
  );

  const groupKey = selectedGroup || "__all__";
  const checkedSet = useMemo(() => {
    const saved = checkedByGroup[groupKey];
    if (saved) {
      return new Set(saved);
    }
    // Default checked set: all open suites inside a group (up to 8), or top 6 when viewing All
    const cap = selectedGroup === "__all__" ? 6 : 10;
    return new Set(openFiltered.slice(0, cap).map((s) => s.id));
  }, [checkedByGroup, groupKey, openFiltered, selectedGroup]);

  const toggleChecked = (id: string) => {
    setCheckedByGroup((prev) => {
      const next = new Set(checkedSet);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return { ...prev, [groupKey]: Array.from(next) };
    });
  };
  const selectAllChecked = () => {
    setCheckedByGroup((prev) => ({
      ...prev,
      [groupKey]: openFiltered.map((s) => s.id),
    }));
  };
  const clearAllChecked = () => {
    setCheckedByGroup((prev) => ({ ...prev, [groupKey]: [] }));
  };

  // Decide whether Graph renders Multi-Benchmark Overlay vs Solo-vs-Rivals
  const supportsOverlay =
    openFiltered.length >= 2 &&
    (selectedGroup === "__all__" || (activeGroupObj?.overlayDefault ?? true));
  const soloSuite = useMemo(() => {
    if (soloSuiteId) {
      return filteredSuites.find((s) => s.id === soloSuiteId) ?? openFiltered[0] ?? filteredSuites[0] ?? null;
    }
    if (!supportsOverlay) {
      return openFiltered[0] ?? filteredSuites[0] ?? null;
    }
    return null;
  }, [soloSuiteId, filteredSuites, openFiltered, supportsOverlay]);

  return (
    <div className="bench-tab-stack">
      <div className="bench-toolbar-row">
        <div className="bench-cat-pills" role="group" aria-label="Benchmark groups">
          {groups.map((grp) => (
            <button
              key={grp.id}
              type="button"
              className={`bench-cat-pill ${selectedGroup.toLowerCase() === grp.name.toLowerCase() ? "active" : ""}`}
              title={grp.metricNote ?? grp.name}
              onClick={() => {
                setSelectedGroup(grp.name);
                setSoloSuiteId(null);
              }}
            >
              {grp.name} <span className="bench-cat-cnt mono">{grp.suites.length}</span>
            </button>
          ))}
          {groups.length > 1 && (
            <button
              type="button"
              className={`bench-cat-pill ${selectedGroup === "__all__" ? "active" : ""}`}
              onClick={() => {
                setSelectedGroup("__all__");
                setSoloSuiteId(null);
              }}
            >
              All <span className="bench-cat-cnt mono">{suites.length}</span>
            </button>
          )}
        </div>

        {suites.length > 5 && (
          <input
            type="search"
            className="bench-search-input"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder="Filter…"
            aria-label="Filter benchmarks or competitors"
          />
        )}
      </div>

      {filteredSuites.length === 0 ? (
        <div className="progress-panel">
          <p className="bench-empty-copy">No benchmarks match &ldquo;{searchQuery}&rdquo;.</p>
        </div>
      ) : mode === "table" ? (
        <BenchmarkTableView
          groups={filteredGroups}
          ourLabel={ourLabel}
          onSelectBenchmarkForGraph={(id, grpName) => {
            setSelectedGroup(grpName);
            setSoloSuiteId(id);
            onChangeMode("graph");
          }}
        />
      ) : soloSuite ? (
        <SoloBenchmarkGraphView
          suite={soloSuite}
          ourLabel={ourLabel}
          siblingSuites={openFiltered}
          canReturnToOverlay={supportsOverlay}
          onReturnToOverlay={() => setSoloSuiteId(null)}
          onSelectSibling={(id) => setSoloSuiteId(id)}
        />
      ) : (
        <MultiBenchmarkOverlayView
          groupName={activeGroupObj?.name ?? "All Benchmarks"}
          groupNote={activeGroupObj?.metricNote ?? "Overlay any benchmarks to compare trajectories"}
          candidateSuites={filteredSuites}
          checkedIds={checkedSet}
          onToggleChecked={toggleChecked}
          onSelectAll={selectAllChecked}
          onClearAll={clearAllChecked}
          onSoloSuite={(id) => setSoloSuiteId(id)}
          ourLabel={ourLabel}
        />
      )}
    </div>
  );
}

/* -------------------------------------------------------------------------
 * Ideas Tab — Compact Collapsible Convergence Strip + High-Density Assignment Table
 * ------------------------------------------------------------------------- */

function CompactConvergenceStrip({
  nodes,
  ideas,
  selectedIdeaId,
  onSelectIdea,
}: {
  readonly nodes: readonly LineageNode[];
  readonly ideas: readonly ProgressIdea[];
  readonly selectedIdeaId: string | null;
  readonly onSelectIdea: (id: string) => void;
}) {
  const effectiveNodes: readonly LineageNode[] = useMemo(() => {
    if (nodes.length >= 2) return nodes;
    if (nodes.length === 1) return [nodes[0]!, { id: "next", label: "Next", projected: true }];
    return [
      { id: "base", label: "Base" },
      { id: "current", label: "Current" },
      { id: "next", label: "Next", projected: true },
    ];
  }, [nodes]);

  const stepW = Math.max(185, Math.min(235, Math.floor(680 / Math.max(2, effectiveNodes.length - 1))));
  const padX = 72;
  const svgW = Math.max(820, padX * 2 + (effectiveNodes.length - 1) * stepW);

  const nodeX = new Map<string, number>();
  effectiveNodes.forEach((n, idx) => nodeX.set(n.id, padX + idx * stepW));

  const lastSolidIdx = (() => {
    let idx = effectiveNodes.length - 1;
    while (idx > 0 && effectiveNodes[idx]?.projected) idx -= 1;
    return idx;
  })();
  const solidEndX = padX + lastSolidIdx * stepW;
  const finalEndX = padX + (effectiveNodes.length - 1) * stepW;

  const { branches, spineY, svgH } = useMemo(() => {
    const upperSlots = new Map<string, number>();
    const lowerSlots = new Map<string, number>();
    const raw = ideas
      .filter((idea) => normalizeIdeaStage(idea) !== "queued")
      .slice(0, 12)
      .map((idea, idx) => {
        const stage = normalizeIdeaStage(idea);
        const isLower = stage === "retired" || stage === "reviewing";
        const defaultFrom =
          stage === "adopted"
            ? effectiveNodes[Math.min(idx, Math.max(0, lastSolidIdx - 1))]?.id
            : effectiveNodes[lastSolidIdx]?.id;
        const fromId =
          idea.from_node_id && nodeX.has(idea.from_node_id)
            ? idea.from_node_id
            : defaultFrom ?? effectiveNodes[0]!.id;
        const fromX = nodeX.get(fromId) ?? padX;

        const targetId =
          idea.merged_into_node_id && nodeX.has(idea.merged_into_node_id)
            ? idea.merged_into_node_id
            : stage === "adopted"
              ? effectiveNodes[
                  Math.min(effectiveNodes.findIndex((n) => n.id === fromId) + 1, lastSolidIdx)
                ]?.id
              : stage === "ready"
                ? effectiveNodes[effectiveNodes.length - 1]?.id
                : null;
        const targetX = targetId ? nodeX.get(targetId) ?? null : null;

        const slotMap = isLower ? lowerSlots : upperSlots;
        const laneIdx = slotMap.get(fromId) ?? 0;
        slotMap.set(fromId, laneIdx + 1);

        const endX =
          targetX != null && targetX > fromX + 26
            ? targetX
            : Math.min(svgW - 44, fromX + 148 + laneIdx * 12);

        return {
          idea,
          stage,
          isLower,
          laneIdx,
          fromX,
          endX,
          mergesBack:
            (stage === "adopted" || stage === "ready") && targetX != null && targetX > fromX + 26,
          midX: (fromX + endX) / 2,
        };
      });

    const maxUpper = Math.max(1, ...Array.from(upperSlots.values()));
    const maxLower = Math.max(1, ...Array.from(lowerSlots.values()));
    const laneStep = 14;
    const computedSpineY = 14 + maxUpper * laneStep + 8;
    const computedSvgH = computedSpineY + 14 + maxLower * laneStep + 10;

    return {
      branches: raw.map((item) => ({
        ...item,
        branchY: item.isLower
          ? computedSpineY + 18 + item.laneIdx * laneStep
          : computedSpineY - 16 - item.laneIdx * laneStep,
      })),
      spineY: computedSpineY,
      svgH: computedSvgH,
    };
  }, [ideas, effectiveNodes, lastSolidIdx, nodeX, padX, svgW]);

  const stageColor = (stage: IdeaStage): string => {
    switch (stage) {
      case "adopted":
      case "ready":
        return "var(--ok)";
      case "reviewing":
        return "var(--warn)";
      case "retired":
        return "var(--danger)";
      default:
        return "var(--accent)";
    }
  };

  return (
    <div className="lineage-svg-scroll">
      <svg
        className="lineage-svg"
        width={svgW}
        height={svgH}
        viewBox={`0 0 ${svgW} ${svgH}`}
        role="img"
        aria-label="Idea convergence timeline"
      >
        <line
          x1={padX}
          y1={spineY}
          x2={solidEndX}
          y2={spineY}
          stroke="var(--accent)"
          strokeWidth="1.9"
          strokeLinecap="round"
        />
        {finalEndX > solidEndX && (
          <line
            x1={solidEndX}
            y1={spineY}
            x2={finalEndX}
            y2={spineY}
            stroke="var(--ok)"
            strokeWidth="1.5"
            strokeDasharray="3.5 3"
          />
        )}

        {branches.map((b) => {
          const color = stageColor(b.stage);
          const selected = selectedIdeaId === b.idea.id;
          const startX = b.fromX + 8;
          const bend1X = startX + 16;
          const bend2X = b.endX - 16;
          const pathD = b.mergesBack
            ? `M ${startX} ${spineY} C ${bend1X} ${spineY}, ${bend1X} ${b.branchY}, ${bend1X + 12} ${b.branchY} L ${Math.max(bend1X + 12, bend2X)} ${b.branchY} C ${b.endX - 5} ${b.branchY}, ${b.endX - 5} ${spineY}, ${b.endX} ${spineY}`
            : `M ${startX} ${spineY} C ${bend1X} ${spineY}, ${bend1X} ${b.branchY}, ${bend1X + 12} ${b.branchY} L ${b.endX} ${b.branchY}`;
          const nodeCx = b.mergesBack ? b.midX : b.endX;
          const shortTitle =
            b.idea.title.length > 26 ? `${b.idea.title.slice(0, 25)}…` : b.idea.title;
          return (
            <g
              key={b.idea.id}
              className={`lineage-branch ${selected ? "is-selected" : ""}`}
              role="button"
              tabIndex={0}
              onClick={() => onSelectIdea(b.idea.id)}
              onKeyDown={(e) => {
                if (e.key === "Enter" || e.key === " ") {
                  e.preventDefault();
                  onSelectIdea(b.idea.id);
                }
              }}
            >
              <path
                d={pathD}
                fill="none"
                stroke={color}
                strokeWidth={selected ? 1.9 : 1.25}
                strokeDasharray={b.stage === "ready" ? "3 2.5" : undefined}
                opacity={b.stage === "retired" ? 0.78 : 0.95}
              />
              {b.stage === "retired" ? (
                <text x={nodeCx + 3} y={b.branchY + 3} fill={color} fontSize="9.5" fontWeight="700">
                  ×
                </text>
              ) : (
                <circle
                  cx={nodeCx}
                  cy={b.branchY}
                  r={selected ? 3.2 : 2.4}
                  fill={b.stage === "adopted" || b.stage === "ready" ? color : "var(--bg)"}
                  stroke={color}
                  strokeWidth="1.4"
                />
              )}
              <text
                x={b.midX}
                y={b.isLower ? b.branchY + 8.5 : b.branchY - 4}
                textAnchor="middle"
                className="lineage-branch-title bench-svg-halo"
                fill={selected ? color : "var(--ink-secondary)"}
              >
                {shortTitle}
              </text>
            </g>
          );
        })}

        {effectiveNodes.map((n, idx) => {
          const cx = nodeX.get(n.id) ?? padX;
          const isCurrent = idx === lastSolidIdx;
          return (
            <g key={n.id}>
              <circle
                cx={cx}
                cy={spineY}
                r={isCurrent ? 3.8 : 3.0}
                fill={isCurrent ? "var(--accent)" : "var(--bg)"}
                stroke={n.projected ? "var(--ok)" : "var(--accent)"}
                strokeWidth="1.6"
              />
              <text
                x={cx}
                y={spineY + 11}
                textAnchor="middle"
                className={`lineage-node-label ${isCurrent ? "is-current" : ""}`}
                fill={n.projected ? "var(--ok)" : isCurrent ? "var(--ink)" : "var(--ink-secondary)"}
              >
                {n.label}
                {n.score_label ? ` ${n.score_label}` : ""}
              </text>
            </g>
          );
        })}
      </svg>
    </div>
  );
}

type IdeaFilterKey = "all" | "unclaimed" | "active" | "ready" | "adopted" | "retired";

function IdeasTabContent({
  progress,
  crew,
  onSelectWorker,
}: {
  readonly progress: MissionProgress;
  readonly crew: readonly ProgressCrewRef[];
  readonly onSelectWorker?: ((workerId: string) => void) | undefined;
}) {
  const ideas = progress.ideas ?? [];
  const lineage = progress.lineage ?? [];
  const [filter, setFilter] = useState<IdeaFilterKey>("all");
  const [query, setQuery] = useState("");
  const [graphVisible, setGraphVisible] = useState(lineage.length > 0);
  const [expandedId, setExpandedId] = useState<string | null>(null);

  const crewById = useMemo(() => {
    const m = new Map<string, ProgressCrewRef>();
    for (const c of crew) m.set(c.id, c);
    return m;
  }, [crew]);
  const crewByName = useMemo(() => {
    const m = new Map<string, ProgressCrewRef>();
    for (const c of crew) m.set(c.name.trim().toLowerCase(), c);
    return m;
  }, [crew]);

  const counts = useMemo(() => {
    let unclaimed = 0;
    let active = 0;
    let ready = 0;
    let adopted = 0;
    let retired = 0;
    for (const idea of ideas) {
      const st = normalizeIdeaStage(idea);
      if (!isIdeaClaimed(idea) && st !== "adopted" && st !== "retired") unclaimed += 1;
      if (st === "testing" || st === "reviewing") active += 1;
      else if (st === "ready") ready += 1;
      else if (st === "adopted") adopted += 1;
      else if (st === "retired") retired += 1;
    }
    return { unclaimed, active, ready, adopted, retired };
  }, [ideas]);

  const filteredIdeas = useMemo(() => {
    const q = query.trim().toLowerCase();
    return ideas.filter((idea) => {
      const st = normalizeIdeaStage(idea);
      if (filter === "unclaimed") {
        if (isIdeaClaimed(idea) || st === "adopted" || st === "retired") return false;
      } else if (filter === "active") {
        if (st !== "testing" && st !== "reviewing") return false;
      } else if (filter === "ready") {
        if (st !== "ready") return false;
      } else if (filter === "adopted") {
        if (st !== "adopted") return false;
      } else if (filter === "retired") {
        if (st !== "retired") return false;
      }
      if (!q) return true;
      return (
        idea.title.toLowerCase().includes(q) ||
        idea.summary.toLowerCase().includes(q) ||
        (idea.plan ?? "").toLowerCase().includes(q) ||
        (idea.owner_name ?? "").toLowerCase().includes(q) ||
        (idea.result_label ?? "").toLowerCase().includes(q)
      );
    });
  }, [ideas, filter, query]);

  const filterChips: ReadonlyArray<{ readonly key: IdeaFilterKey; readonly label: string; readonly count: number; readonly warn?: boolean }> = [
    { key: "all", label: "All", count: ideas.length },
    { key: "unclaimed", label: "Unclaimed", count: counts.unclaimed, warn: counts.unclaimed > 0 },
    { key: "active", label: "In flight", count: counts.active },
    { key: "ready", label: "Ready", count: counts.ready },
    { key: "adopted", label: "Adopted", count: counts.adopted },
    { key: "retired", label: "Retired", count: counts.retired },
  ];

  return (
    <div className="lineage-stack">
      {lineage.length > 0 && (
        <section className="progress-panel lineage-strip-panel" aria-label="Build lineage">
          <div className="progress-panel-head">
            <div className="bench-head-inline bench-head-grow">
              <h3 className="progress-panel-title">Lineage</h3>
              <span className="progress-panel-sub mono">
                {lineage
                  .map((n) => `${n.label}${n.score_label ? ` (${n.score_label})` : ""}`)
                  .join(" → ")}
              </span>
            </div>
            <div className="bench-head-inline bench-head-fixed">
              <div className="lineage-legend">
                <span className="lineage-leg-item">
                  <span className="progress-tone-dot tone-ok" /> Adopted/Ready
                </span>
                <span className="lineage-leg-item">
                  <span className="progress-tone-dot tone-warn" /> Review/Test
                </span>
                <span className="lineage-leg-item">
                  <span className="progress-tone-dot tone-danger" /> Retired
                </span>
              </div>
              <button
                type="button"
                className="bench-link-btn"
                onClick={() => setGraphVisible((v) => !v)}
              >
                {graphVisible ? "Hide" : "Show"}
              </button>
            </div>
          </div>
          {graphVisible && (
            <CompactConvergenceStrip
              nodes={lineage}
              ideas={ideas}
              selectedIdeaId={expandedId}
              onSelectIdea={(id) => {
                setFilter("all");
                setExpandedId((prev) => (prev === id ? null : id));
              }}
            />
          )}
        </section>
      )}

      <div className="bench-toolbar-row">
        <div className="bench-cat-pills" role="group" aria-label="Filter ideas">
          {filterChips.map((chip) => (
            <button
              key={chip.key}
              type="button"
              className={`bench-cat-pill ${filter === chip.key ? "active" : ""} ${chip.warn && filter !== chip.key ? "pill-unclaimed-hint" : ""}`}
              onClick={() => setFilter(chip.key)}
            >
              {chip.label} <span className="bench-cat-cnt mono">{chip.count}</span>
            </button>
          ))}
        </div>
        <input
          type="search"
          className="bench-search-input"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder="Filter ideas or agents…"
          aria-label="Filter ideas or assigned agents"
        />
      </div>

      <section className="progress-panel bench-table-panel" aria-label="Ideas and assignments">
        <div className="bench-table-scroll ideas-table-scroll">
          <table className="ideas-table">
            <thead>
              <tr>
                <th className="col-stage">Stage</th>
                <th className="col-idea">Idea &amp; Plan</th>
                <th className="col-owner">Assigned</th>
                <th className="num col-result">Result</th>
              </tr>
            </thead>
            <tbody>
              {filteredIdeas.length === 0 ? (
                <tr>
                  <td colSpan={4} className="ideas-empty-cell">
                    No ideas match this filter.
                  </td>
                </tr>
              ) : (
                filteredIdeas.map((idea) => {
                  const stage = normalizeIdeaStage(idea);
                  const claimed = isIdeaClaimed(idea);
                  const expanded = expandedId === idea.id;
                  const liveCrew =
                    (idea.owner_worker_id ? crewById.get(idea.owner_worker_id) : undefined) ??
                    (idea.owner_name
                      ? crewByName.get(idea.owner_name.trim().toLowerCase())
                      : undefined);
                  const assigneeName = liveCrew?.name ?? idea.owner_name ?? null;
                  const assigneeRole = idea.owner_role ?? liveCrew?.role ?? null;
                  const clickableAgent = Boolean(liveCrew && onSelectWorker);

                  return (
                    <IdeaTableRow
                      key={idea.id}
                      idea={idea}
                      stage={stage}
                      claimed={claimed}
                      expanded={expanded}
                      assigneeName={assigneeName}
                      assigneeRole={assigneeRole}
                      clickableAgent={clickableAgent}
                      onToggleExpand={() =>
                        setExpandedId((prev) => (prev === idea.id ? null : idea.id))
                      }
                      onOpenWorker={
                        liveCrew && onSelectWorker
                          ? () => onSelectWorker(liveCrew.id)
                          : undefined
                      }
                    />
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      </section>
    </div>
  );
}

function IdeaTableRow({
  idea,
  stage,
  claimed,
  expanded,
  assigneeName,
  assigneeRole,
  clickableAgent,
  onToggleExpand,
  onOpenWorker,
}: {
  readonly idea: ProgressIdea;
  readonly stage: IdeaStage;
  readonly claimed: boolean;
  readonly expanded: boolean;
  readonly assigneeName: string | null;
  readonly assigneeRole: WorkerRole | null;
  readonly clickableAgent: boolean;
  readonly onToggleExpand: () => void;
  readonly onOpenWorker?: (() => void) | undefined;
}) {
  return (
    <>
      <tr
        className={`idea-op-row ${expanded ? "is-expanded" : ""}`}
        onClick={onToggleExpand}
      >
        <td className="col-stage">
          <span className={`idea-stage-pill stage-${stage}`}>
            {ideaStageLabel(stage)}
          </span>
        </td>
        <td className="col-idea">
          <div className="idea-cell-line">
            <span className="idea-cell-title">{idea.title}</span>
            <span className="idea-cell-sub">{idea.plan || idea.summary}</span>
          </div>
        </td>
        <td className="col-owner" onClick={(e) => e.stopPropagation()}>
          {claimed && assigneeName ? (
            <div className="idea-owner-cell">
              {clickableAgent && onOpenWorker ? (
                <button
                  type="button"
                  className="idea-agent-link"
                  title={`Open ${assigneeName}'s room`}
                  onClick={onOpenWorker}
                >
                  <span className="idea-claimed-dot" aria-hidden="true" />
                  <span>{assigneeName}</span>
                </button>
              ) : (
                <span className="idea-agent-static">
                  <span className="idea-claimed-dot" aria-hidden="true" />
                  <span>{assigneeName}</span>
                </span>
              )}
              {assigneeRole && assigneeRole !== "general" && <RoleChip role={assigneeRole} />}
            </div>
          ) : (
            <span className="idea-unclaimed-pill" title="No agent has claimed this idea yet">
              ○ Unclaimed
            </span>
          )}
        </td>
        <td className={`num col-result mono idea-res-${stage}`}>
          {idea.result_label || "—"}
        </td>
      </tr>
      {expanded && (
        <tr className="idea-detail-tr">
          <td colSpan={4}>
            <div className="idea-detail-box">
              <div className="idea-detail-copy">
                {idea.plan && (
                  <p>
                    <strong>Plan:</strong> {idea.plan}
                  </p>
                )}
                {idea.summary && (
                  <p>
                    <strong>Notes:</strong> {idea.summary}
                  </p>
                )}
              </div>
              {idea.trail && idea.trail.length > 0 && (
                <div className="idea-detail-trail" aria-label="Role handoff trail">
                  <span className="idea-trail-lbl">Handoff:</span>
                  {idea.trail.map((r, i) => (
                    <span className="idea-trail-step" key={`${r}-${i}`}>
                      {i > 0 && <span className="lineage-trail-arrow">→</span>}
                      <RoleChip role={r} />
                    </span>
                  ))}
                </div>
              )}
            </div>
          </td>
        </tr>
      )}
    </>
  );
}

/* -------------------------------------------------------------------------
 * Brief & AHAs Tab — Current Implementation/Playbook + Fundamentals / AHAs
 * ------------------------------------------------------------------------- */

function BriefAndAhasTabContent({
  brief,
  learnings,
}: {
  readonly brief: ProgressBrief | null | undefined;
  readonly learnings: readonly ProgressLearning[];
}) {
  const [ahaFilter, setAhaFilter] = useState<"all" | "proven" | "disproven">("all");
  const [expandedAhaId, setExpandedAhaId] = useState<string | null>(null);

  const provenCount = learnings.filter((l) => l.verdict === "proven").length;
  const mythCount = learnings.filter(
    (l) => l.verdict === "disproven" || l.verdict === "retired",
  ).length;
  const filteredLearnings = useMemo(() => {
    if (ahaFilter === "proven") return learnings.filter((l) => l.verdict === "proven");
    if (ahaFilter === "disproven") {
      return learnings.filter((l) => l.verdict === "disproven" || l.verdict === "retired");
    }
    return learnings;
  }, [learnings, ahaFilter]);

  const twoCol = Boolean(brief && learnings.length > 0);

  return (
    <div className={twoCol ? "brief-grid" : "brief-grid-single"}>
      {brief && (
        <section className="progress-panel brief-impl-panel" aria-label="Current implementation">
          <div className="progress-panel-head">
            <h3 className="progress-panel-title">Current Implementation</h3>
            <span className="brief-version-pill mono">{brief.version}</span>
          </div>
          <p className="brief-summary-text">{brief.summary}</p>

          {brief.specs && brief.specs.length > 0 && (
            <div className="brief-spec-grid">
              {brief.specs.map((spec, idx) => (
                <div className="brief-spec-tile" key={`${spec.label}-${idx}`}>
                  <span className="brief-spec-lbl">{spec.label}</span>
                  <span className={`brief-spec-val mono tone-${toneClassSuffix(spec.tone)}`}>
                    {spec.value}
                  </span>
                </div>
              ))}
            </div>
          )}

          {brief.components && brief.components.length > 0 && (
            <div className="brief-section">
              <div className="brief-subhead">Active building blocks</div>
              <div className="brief-comp-list">
                {brief.components.map((comp, idx) => (
                  <div className="brief-comp-row" key={`${comp.name}-${idx}`}>
                    <span className="brief-comp-name">{comp.name}</span>
                    <span className="brief-comp-detail">{comp.detail}</span>
                    {comp.status && (
                      <span className={`brief-comp-stat mono tone-${toneClassSuffix(comp.tone)}`}>
                        {comp.status}
                      </span>
                    )}
                  </div>
                ))}
              </div>
            </div>
          )}

          {brief.gaps && brief.gaps.length > 0 && (
            <div className="brief-section">
              <div className="brief-subhead">Open gaps &amp; bottlenecks</div>
              <ul className="brief-gap-list">
                {brief.gaps.map((gap, idx) => (
                  <li key={idx}>{gap}</li>
                ))}
              </ul>
            </div>
          )}
        </section>
      )}

      {learnings.length > 0 && (
        <section className="progress-panel brief-aha-panel" aria-label="Fundamentals and AHAs">
          <div className="progress-panel-head">
            <h3 className="progress-panel-title">Fundamentals &amp; AHAs</h3>
            <div className="bench-submode-pills" role="group" aria-label="Filter learnings">
              <button
                type="button"
                className={`bench-submode-pill ${ahaFilter === "all" ? "active" : ""}`}
                onClick={() => setAhaFilter("all")}
              >
                All {learnings.length}
              </button>
              <button
                type="button"
                className={`bench-submode-pill ${ahaFilter === "proven" ? "active" : ""}`}
                onClick={() => setAhaFilter("proven")}
              >
                AHAs {provenCount}
              </button>
              <button
                type="button"
                className={`bench-submode-pill ${ahaFilter === "disproven" ? "active" : ""}`}
                onClick={() => setAhaFilter("disproven")}
              >
                Myths {mythCount}
              </button>
            </div>
          </div>

          <div className="aha-list">
            {filteredLearnings.map((item) => {
              const isExpanded = expandedAhaId === item.id;
              const badgeLabel =
                item.verdict === "proven"
                  ? "AHA"
                  : item.verdict === "testing"
                    ? "Test"
                    : "Myth";
              return (
                <div
                  key={item.id}
                  className={`aha-row verdict-${item.verdict} ${item.details ? "is-clickable" : ""}`}
                  onClick={() => {
                    if (item.details) {
                      setExpandedAhaId((prev) => (prev === item.id ? null : item.id));
                    }
                  }}
                >
                  <div className="aha-row-top">
                    <span className={`aha-verdict-tag verdict-${item.verdict}`}>{badgeLabel}</span>
                    <span className="aha-title">{item.title}</span>
                    <span className={`aha-impact mono verdict-${item.verdict}`}>
                      {item.impact_label}
                    </span>
                  </div>
                  <div className="aha-bar-track" aria-hidden="true">
                    <div
                      className={`aha-bar-fill verdict-${item.verdict}`}
                      style={{ width: `${Math.max(4, Math.min(100, item.bar_pct))}%` }}
                    />
                  </div>
                  {item.details && (isExpanded || filteredLearnings.length <= 6) && (
                    <p className={`aha-details ${isExpanded ? "" : "aha-details-clamp"}`}>
                      {item.details}
                    </p>
                  )}
                </div>
              );
            })}
          </div>
        </section>
      )}
    </div>
  );
}

/* -------------------------------------------------------------------------
 * Research & Crew Tab — Sources / Scouts / Council + Live Role Plan Routing
 * ------------------------------------------------------------------------- */

const FALLBACK_DEFAULTS: WorkerDefaults = {
  workspace_id: "default",
  default_provider: "claude",
  default_model: "claude-opus-4-6",
  default_reasoning: "medium",
  allow_agent_override: true,
  max_concurrent_workers: 0,
};

function ResearchAndCrewTabContent({
  research,
  roleProfiles,
  crew,
  liveModels,
  planUsage,
  workerDefaults,
  onOpenWorkspaceFile,
  onUpdateRoleProfiles,
}: {
  readonly research: ProgressResearch | null | undefined;
  readonly roleProfiles: readonly RoleProfileOverride[];
  readonly crew: readonly ProgressCrewRef[];
  readonly liveModels: readonly LiveModelInfo[];
  readonly planUsage: readonly PlanUsageSummary[];
  readonly workerDefaults: WorkerDefaults | undefined;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
  readonly onUpdateRoleProfiles?:
    | ((next: readonly RoleProfileOverride[]) => Promise<void>)
    | undefined;
}) {
  const [sourceFilter, setSourceFilter] = useState<string>("__all__");
  const [savingRole, setSavingRole] = useState<string | null>(null);
  const [saveNote, setSaveNote] = useState<string | null>(null);
  const [saveErr, setSaveErr] = useState<string | null>(null);

  const effDefaults = workerDefaults ?? FALLBACK_DEFAULTS;
  const connectedPlanMap = useMemo(() => {
    const m = new Map<ProviderPlan, PlanUsageSummary>();
    for (const p of planUsage) {
      if (p.account_count > 0) m.set(p.plan, p);
    }
    return m;
  }, [planUsage]);

  const roleCounts = useMemo(() => {
    const m = new Map<WorkerRole, number>();
    for (const c of crew) {
      if (c.role && c.role !== "general") {
        const isDone = c.state === "merged" || c.state === "aborted" || c.state === "failed";
        if (!isDone) {
          m.set(c.role, (m.get(c.role) ?? 0) + 1);
        }
      }
    }
    return m;
  }, [crew]);

  const overrideByRole = useMemo(() => {
    const m = new Map<Exclude<WorkerRole, "general">, RoleProfileOverride>();
    for (const rp of roleProfiles) {
      m.set(rp.role, rp);
    }
    return m;
  }, [roleProfiles]);

  const sources = research?.sources ?? [];
  const findings = research?.findings ?? [];
  const maxSourceCount = Math.max(1, ...sources.map((s) => s.count));
  const filteredFindings = useMemo(() => {
    if (sourceFilter === "__all__") return findings;
    return findings.filter(
      (f) => f.source_kind.toLowerCase() === sourceFilter.toLowerCase(),
    );
  }, [findings, sourceFilter]);

  async function commitRoleOverrides(
    roleTag: string,
    nextList: readonly RoleProfileOverride[],
  ) {
    if (!onUpdateRoleProfiles) return;
    setSavingRole(roleTag);
    setSaveErr(null);
    setSaveNote(null);
    try {
      await onUpdateRoleProfiles(nextList);
      setSaveNote("Saved");
    } catch (eObj) {
      setSaveErr(eObj instanceof Error ? eObj.message : "Failed saving role routing.");
    } finally {
      setSavingRole(null);
    }
  }

  function handleProviderChange(
    role: Exclude<WorkerRole, "general">,
    rawValue: string,
  ) {
    if (rawValue === "__default__") {
      const next = roleProfiles.filter((r) => r.role !== role);
      void commitRoleOverrides(role, next);
      return;
    }
    const prov = rawValue as ProviderPlan;
    const defSpec = defaultModelSpec(prov, liveModels);
    const updated: RoleProfileOverride = {
      role,
      provider: prov,
      model: defSpec.id,
      reasoning_effort: defSpec.defaultEffort,
    };
    const next = [...roleProfiles.filter((r) => r.role !== role), updated];
    void commitRoleOverrides(role, next);
  }

  function handleModelChange(
    role: Exclude<WorkerRole, "general">,
    current: RoleProfileOverride,
    nextModelId: string,
  ) {
    const spec = findModelSpec(current.provider, nextModelId, liveModels);
    const eff = spec.supportedEfforts.includes(current.reasoning_effort)
      ? current.reasoning_effort
      : spec.defaultEffort;
    const next = [
      ...roleProfiles.filter((r) => r.role !== role),
      { ...current, model: spec.id, reasoning_effort: eff },
    ];
    void commitRoleOverrides(role, next);
  }

  function handleReasoningChange(
    role: Exclude<WorkerRole, "general">,
    current: RoleProfileOverride,
    nextEffort: ReasoningEffort,
  ) {
    const next = [
      ...roleProfiles.filter((r) => r.role !== role),
      { ...current, reasoning_effort: nextEffort },
    ];
    void commitRoleOverrides(role, next);
  }

  const defModelSpec = findModelSpec(
    effDefaults.default_provider,
    effDefaults.default_model,
    liveModels,
  );

  return (
    <div className={research ? "research-grid" : "brief-grid-single"}>
      {research && (
        <section className="progress-panel research-panel" aria-label="Research and sources">
          <div className="progress-panel-head">
            <h3 className="progress-panel-title">Scouts, Council &amp; Sources</h3>
            {research.summary && (
              <span className="progress-panel-sub">{research.summary}</span>
            )}
          </div>

          {research.stats && research.stats.length > 0 && (
            <div className="research-kpi-row">
              {research.stats.map((st, idx) => (
                <div className="research-kpi-tile" key={`${st.label}-${idx}`}>
                  <span className="research-kpi-val mono">{st.value}</span>
                  <span className="research-kpi-lbl">{st.label}</span>
                </div>
              ))}
            </div>
          )}

          {sources.length > 0 && (
            <div className="research-sources-wrap">
              <div className="research-sources-head">
                <span className="brief-subhead">Where sources come from</span>
                {sourceFilter !== "__all__" && (
                  <button
                    type="button"
                    className="bench-link-btn"
                    onClick={() => setSourceFilter("__all__")}
                  >
                    Show all
                  </button>
                )}
              </div>
              <div className="research-source-bars">
                {sources.map((src) => {
                  const pct = Math.max(8, Math.round((src.count / maxSourceCount) * 100));
                  const active = sourceFilter.toLowerCase() === src.kind.toLowerCase();
                  return (
                    <button
                      type="button"
                      key={src.kind}
                      className={`research-src-row ${active ? "active" : ""}`}
                      title={src.note || `Filter findings by ${src.kind}`}
                      onClick={() =>
                        setSourceFilter((prev) =>
                          prev.toLowerCase() === src.kind.toLowerCase() ? "__all__" : src.kind,
                        )
                      }
                    >
                      <span className="research-src-kind">{src.kind}</span>
                      <span className="research-src-track" aria-hidden="true">
                        <span className="research-src-fill" style={{ width: `${pct}%` }} />
                      </span>
                      <span className="research-src-cnt mono">{src.count}</span>
                    </button>
                  );
                })}
              </div>
            </div>
          )}

          {findings.length > 0 && (
            <div className="research-findings-scroll">
              <table className="research-findings-table">
                <thead>
                  <tr>
                    <th className="col-rf-src">Source</th>
                    <th>Finding &amp; Takeaway</th>
                    <th className="col-rf-by">By</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredFindings.map((f) => (
                    <tr key={f.id}>
                      <td className="col-rf-src">
                        <span className="research-src-pill">{f.source_kind}</span>
                      </td>
                      <td>
                        <div className="rf-cell-line">
                          {f.file_path && onOpenWorkspaceFile ? (
                            <button
                              type="button"
                              className="rf-file-link"
                              title={`Open ${f.file_path}`}
                              onClick={() => onOpenWorkspaceFile(f.file_path!)}
                            >
                              {f.title}
                            </button>
                          ) : f.url ? (
                            <a
                              className="rf-file-link"
                              href={f.url}
                              target="_blank"
                              rel="noreferrer"
                            >
                              {f.title}
                            </a>
                          ) : (
                            <span className="rf-title">{f.title}</span>
                          )}
                          <span className="rf-takeaway">{f.takeaway}</span>
                        </div>
                      </td>
                      <td className="col-rf-by">
                        <span className="rf-by-wrap">
                          {f.found_by && <span className="rf-by-name">{f.found_by}</span>}
                          {f.found_by_role && f.found_by_role !== "general" && (
                            <RoleChip role={f.found_by_role} />
                          )}
                        </span>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </section>
      )}

      <section className="progress-panel routing-panel" aria-label="Specialist role plan routing">
        <div className="progress-panel-head">
          <div className="bench-head-inline">
            <h3 className="progress-panel-title">Role Plan Routing</h3>
            <span className="progress-panel-sub">
              Default: {providerLabel(effDefaults.default_provider)} · {defModelSpec.label}
            </span>
          </div>
          <div className="bench-head-inline bench-head-fixed">
            {savingRole ? (
              <span className="routing-status mono">Saving…</span>
            ) : saveErr ? (
              <span className="routing-status tone-danger">{saveErr}</span>
            ) : saveNote ? (
              <span className="routing-status tone-ok">{saveNote}</span>
            ) : null}
            {roleProfiles.length > 0 && onUpdateRoleProfiles && (
              <button
                type="button"
                className="bench-link-btn"
                onClick={() => void commitRoleOverrides("all", [])}
              >
                Reset
              </button>
            )}
          </div>
        </div>

        <div className="routing-table-wrap">
          <table className="routing-table">
            <thead>
              <tr>
                <th>Role</th>
                <th>Plan</th>
                <th>Model</th>
                <th>Effort</th>
              </tr>
            </thead>
            <tbody>
              {SPECIALIST_ROLES.map((role) => {
                const override = overrideByRole.get(role) ?? null;
                const activeCount = roleCounts.get(role) ?? 0;
                const effProv = override?.provider ?? effDefaults.default_provider;
                const isConnected = connectedPlanMap.has(effProv);
                const planInfo = connectedPlanMap.get(effProv);
                const headroom = planInfo ? resolvePlanHeadline(planInfo) : null;
                const models = modelsForProvider(effProv, liveModels, isConnected);
                const activeSpec = findModelSpec(
                  effProv,
                  override?.model ?? effDefaults.default_model,
                  liveModels,
                );
                const disabled = !onUpdateRoleProfiles || savingRole !== null;

                return (
                  <tr key={role} className={override ? "routing-row-custom" : ""}>
                    <td className="col-rt-role">
                      <div className="rt-role-cell">
                        <span className={`role-tag role-${role}`}>
                          {WORKER_ROLE_LABELS[role]}
                        </span>
                        <span className="rt-live-cnt mono" title={`${activeCount} active`}>
                          {activeCount > 0 ? `${activeCount}` : "·"}
                        </span>
                      </div>
                    </td>
                    <td>
                      <select
                        className="rt-select"
                        aria-label={`${WORKER_ROLE_LABELS[role]} plan`}
                        value={override ? override.provider : "__default__"}
                        disabled={disabled}
                        onChange={(e) => handleProviderChange(role, e.target.value)}
                      >
                        <option value="__default__">
                          Default ({providerLabel(effDefaults.default_provider)})
                        </option>
                        {PROVIDER_PLANS.map((p) => {
                          const pu = connectedPlanMap.get(p.id);
                          const h = pu ? resolvePlanHeadline(pu) : null;
                          const shortPct = h ? h.label.replace(/\s*left$/i, "") : null;
                          return (
                            <option key={p.id} value={p.id}>
                              {p.label}
                              {shortPct ? ` · ${shortPct}` : ""}
                            </option>
                          );
                        })}
                      </select>
                    </td>
                    <td>
                      {override ? (
                        <select
                          className="rt-select"
                          aria-label={`${WORKER_ROLE_LABELS[role]} model`}
                          value={activeSpec.id}
                          disabled={disabled || models.length === 0}
                          onChange={(e) =>
                            handleModelChange(role, override, e.target.value)
                          }
                        >
                          {models.map((m) => (
                            <option key={m.id} value={m.id}>
                              {m.label}
                            </option>
                          ))}
                        </select>
                      ) : (
                        <span className="rt-inherit-txt mono" title={headroom?.label}>
                          {defModelSpec.label}
                        </span>
                      )}
                    </td>
                    <td>
                      {override ? (
                        <select
                          className="rt-select rt-select-effort"
                          aria-label={`${WORKER_ROLE_LABELS[role]} effort`}
                          value={override.reasoning_effort}
                          disabled={disabled}
                          onChange={(e) =>
                            handleReasoningChange(
                              role,
                              override,
                              e.target.value as ReasoningEffort,
                            )
                          }
                        >
                          {activeSpec.supportedEfforts.map((eff) => (
                            <option key={eff} value={eff}>
                              {REASONING_LABELS[eff]}
                            </option>
                          ))}
                        </select>
                      ) : (
                        <span className="rt-inherit-txt mono">
                          {REASONING_LABELS[effDefaults.default_reasoning]}
                        </span>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
        <div className="routing-foot">
          New crewmates spawned with <code>--role</code> automatically route to the plan &amp; model
          chosen above.
        </div>
      </section>
    </div>
  );
}

/* -------------------------------------------------------------------------
 * Sealed Vault Compact Strip (replaces the old Test integrity tab)
 * ------------------------------------------------------------------------- */

function SealedVaultInlineDrawer({
  splits,
}: {
  readonly splits: readonly ProgressSplit[];
}) {
  return (
    <div className="vault-inline-drawer" role="region" aria-label="Sealed holdout vaults">
      {splits.map((s) => (
        <div key={s.id} className="vault-inline-item">
          <LockIcon size={10} className="progress-lock-icon" />
          <span className="vault-inline-name">{s.title}</span>
          {s.vault_path && <span className="vault-inline-path mono">{s.vault_path}</span>}
          <span className="vault-inline-sub">{s.subtitle}</span>
          <span className="vault-inline-status mono">{s.status_label}</span>
        </div>
      ))}
    </div>
  );
}

/* -------------------------------------------------------------------------
 * Flush Pop-Down Sheet
 * ------------------------------------------------------------------------- */

export const MissionProgressSheet = memo(function MissionProgressSheet({
  progress,
  open,
  onClose,
  crew = [],
  liveModels = [],
  planUsage = [],
  workerDefaults,
  onSelectWorker,
  onOpenWorkspaceFile,
  onUpdateRoleProfiles,
}: SheetProps) {
  const suites = useMemo(
    () => (progress ? resolveBenchmarkSuites(progress) : []),
    [progress],
  );
  const hasSpecialistsOrRouting = useMemo(
    () =>
      Boolean(onUpdateRoleProfiles) ||
      crew.some((c) => c.role && c.role !== "general"),
    [crew, onUpdateRoleProfiles],
  );
  const tabs = useMemo(
    () => (progress ? buildProgressSheetTabs(progress, hasSpecialistsOrRouting) : []),
    [progress, hasSpecialistsOrRouting],
  );
  const sealedSplits = useMemo(
    () => (progress ? resolveSealedSplits(progress) : []),
    [progress],
  );
  const [activeTab, setActiveTab] = useState<ProgressTabId>("benchmarks");
  const [benchMode, setBenchMode] = useState<"graph" | "table">("graph");
  const [vaultsExpanded, setVaultsExpanded] = useState(false);

  useEffect(() => {
    setVaultsExpanded(false);
    if (tabs.length > 0 && !tabs.some((t) => t.id === activeTab)) {
      setActiveTab(tabs[0]!.id);
    }
  }, [tabs, activeTab, progress?.mission_id]);

  useEffect(() => {
    if (!open) return;
    function onKey(e: KeyboardEvent) {
      if (e.key === "Escape") onClose();
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose]);

  if (!open || !progress || tabs.length === 0) {
    return null;
  }

  const effectiveTab = tabs.some((t) => t.id === activeTab) ? activeTab : tabs[0]!.id;
  const ourLabel = progress.our_label?.trim() || "Ours";

  return (
    <>
      <div
        className="progress-sheet-backdrop"
        aria-hidden="true"
        onClick={onClose}
      />
      <section
        className="progress-sheet"
        role="dialog"
        aria-modal="false"
        aria-label={progress.title || "Mission progress details"}
      >
        <div className="progress-sheet-head">
          <div className="progress-sheet-tabs" role="tablist">
            {tabs.map((tab) => {
              const selected = tab.id === effectiveTab;
              return (
                <button
                  key={tab.id}
                  type="button"
                  role="tab"
                  aria-selected={selected}
                  className={`progress-sheet-tab ${
                    selected ? "progress-sheet-tab-active" : ""
                  }`}
                  onClick={() => setActiveTab(tab.id)}
                >
                  <span>{tab.label}</span>
                  {tab.count != null && (
                    <span className="progress-sheet-tab-count mono">{tab.count}</span>
                  )}
                </button>
              );
            })}
          </div>

          <div className="progress-sheet-actions">
            {effectiveTab === "benchmarks" && (
              <div className="bench-mode-seg" role="group" aria-label="Benchmark view mode">
                <button
                  type="button"
                  data-action="bench-view-graph"
                  className={`bench-mode-btn ${benchMode === "graph" ? "active" : ""}`}
                  onClick={() => setBenchMode("graph")}
                >
                  Graph
                </button>
                <button
                  type="button"
                  data-action="bench-view-table"
                  className={`bench-mode-btn ${benchMode === "table" ? "active" : ""}`}
                  onClick={() => setBenchMode("table")}
                >
                  Table
                </button>
              </div>
            )}
            {sealedSplits.length > 0 && (
              <button
                type="button"
                className={`vault-lock-pill ${vaultsExpanded ? "active" : ""}`}
                title="Sealed holdout vaults are hidden from crewmates until final evaluation"
                onClick={() => setVaultsExpanded((v) => !v)}
              >
                <LockIcon size={10} className="progress-lock-icon" />
                <span>{sealedSplits[0]?.status_label || `${sealedSplits.length} sealed`}</span>
              </button>
            )}
          </div>
        </div>

        {vaultsExpanded && sealedSplits.length > 0 && (
          <SealedVaultInlineDrawer splits={sealedSplits} />
        )}

        <div className="progress-sheet-body">
          {effectiveTab === "benchmarks" && (
            <BenchmarksTabContent
              progress={progress}
              suites={suites}
              ourLabel={ourLabel}
              mode={benchMode}
              onChangeMode={setBenchMode}
            />
          )}
          {effectiveTab === "lineage" && (
            <IdeasTabContent
              progress={progress}
              crew={crew}
              onSelectWorker={
                onSelectWorker
                  ? (workerId) => {
                      onSelectWorker(workerId);
                      onClose();
                    }
                  : undefined
              }
            />
          )}
          {effectiveTab === "brief" && (
            <BriefAndAhasTabContent
              brief={progress.brief}
              learnings={progress.learnings ?? []}
            />
          )}
          {effectiveTab === "research" && (
            <ResearchAndCrewTabContent
              research={progress.research}
              roleProfiles={progress.role_profiles ?? []}
              crew={crew}
              liveModels={liveModels}
              planUsage={planUsage}
              workerDefaults={workerDefaults}
              onOpenWorkspaceFile={
                onOpenWorkspaceFile
                  ? (relPath) => {
                      onOpenWorkspaceFile(relPath);
                      onClose();
                    }
                  : undefined
              }
              onUpdateRoleProfiles={onUpdateRoleProfiles}
            />
          )}
        </div>
      </section>
    </>
  );
});
