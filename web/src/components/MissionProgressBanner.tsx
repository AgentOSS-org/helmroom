import { Fragment, memo, useEffect, useId, useMemo, useState } from "react";
import {
  WORKER_ROLE_LABELS,
  type BenchmarkSplit,
  type BenchmarkSuite,
  type IdeaStage,
  type LineageNode,
  type MissionProgress,
  type ProgressIdea,
  type ProgressLearning,
  type ProgressSplit,
  type SparklineConfig,
  type WorkerRole,
} from "../api/types";
import {
  benchmarkCategories,
  benchmarkCompetitorLatestScore,
  benchmarkLatestOurScore,
  benchmarkOurDelta,
  buildProgressSheetTabs,
  collectCompetitorColumns,
  computeBenchmarkBounds,
  computeBenchmarkStandings,
  computeSparklinePoints,
  filterBenchmarks,
  formatChartValue,
  formatSignedDelta,
  ideaStageLabel,
  normalizeIdeaStage,
  resolveBenchmarkSuites,
  toneClassSuffix,
  type ProgressTabId,
} from "../lib/progress";

interface BannerProps {
  readonly progress: MissionProgress | null;
  readonly sheetOpen: boolean;
  readonly onToggleSheet: () => void;
}

interface SheetProps {
  readonly progress: MissionProgress | null;
  readonly open: boolean;
  readonly onClose: () => void;
}

const RIVAL_CURVE_COLORS = [
  "#60a5fa",
  "#a78bfa",
  "#38bdf8",
  "#fbbf24",
  "#94a3b8",
  "#e879f9",
  "#2dd4bf",
];

function LockIcon({
  size = 12,
  className,
}: {
  readonly size?: number;
  readonly className?: string;
}) {
  return (
    <svg
      className={className}
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
    >
      <rect
        x="3"
        y="7"
        width="10"
        height="7"
        rx="1.75"
        stroke="currentColor"
        strokeWidth="1.4"
      />
      <path
        d="M5.2 7V5.1a2.8 2.8 0 0 1 5.6 0V7"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinecap="round"
      />
    </svg>
  );
}

function splitLabel(split: BenchmarkSplit | undefined): string {
  switch (split) {
    case "blind":
      return "Blind";
    case "sealed":
      return "Sealed";
    default:
      return "Open";
  }
}

function splitToneClass(split: BenchmarkSplit | undefined): string {
  switch (split) {
    case "blind":
      return "split-blind";
    case "sealed":
      return "split-sealed";
    default:
      return "split-open";
  }
}

function RoleTag({
  role,
  suffix,
}: {
  readonly role: WorkerRole;
  readonly suffix?: string;
}) {
  if (role === "general") {
    return null;
  }
  return (
    <span className={`role-tag role-${role}`}>
      {WORKER_ROLE_LABELS[role]}
      {suffix ? ` ${suffix}` : ""}
    </span>
  );
}

function SparklineIndicator({ config }: { readonly config: SparklineConfig }) {
  const gradId = useId();
  if (config.kind === "pips") {
    const total = Math.max(1, Math.min(20, config.total ?? 12));
    const filled = Math.max(0, Math.min(total, config.filled ?? 0));
    return (
      <div
        className="progress-pips"
        aria-label={`${filled} of ${total} complete`}
        title={`${filled} of ${total}`}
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
  const vals = config.values ?? [];
  const pts = computeSparklinePoints(vals, 56, 22, 3, 3);
  if (pts.length === 0) {
    return null;
  }
  const linePath = pts.map((p, i) => `${i === 0 ? "M" : "L"}${p.x},${p.y}`).join(" ");
  const last = pts[pts.length - 1]!;
  const first = pts[0]!;
  const areaPath =
    pts.length >= 2 ? `${linePath} L${last.x},22 L${first.x},22 Z` : "";
  return (
    <svg
      className="progress-spark-svg"
      width="56"
      height="22"
      viewBox="0 0 56 22"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={gradId} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor="var(--accent)" stopOpacity="0.26" />
          <stop offset="100%" stopColor="var(--accent)" stopOpacity="0" />
        </linearGradient>
      </defs>
      {areaPath && <path d={areaPath} fill={`url(#${gradId})`} />}
      {pts.length >= 2 && (
        <path
          d={linePath}
          fill="none"
          stroke="var(--accent)"
          strokeWidth="1.9"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      )}
      <circle cx={last.x} cy={last.y} r="2.75" fill="var(--accent)" />
    </svg>
  );
}

export const MissionProgressBanner = memo(function MissionProgressBanner({
  progress,
  sheetOpen,
  onToggleSheet,
}: BannerProps) {
  if (!progress) {
    return null;
  }
  const slots = progress.slots ?? [];
  return (
    <div
      className="progress-banner"
      data-testid="mission-progress-banner"
    >
      <div className="progress-banner-left">
        {progress.sparkline && (
          <div className="progress-spark-wrap">
            <SparklineIndicator config={progress.sparkline} />
          </div>
        )}
        <div className="progress-slots">
          {slots.map((slot, idx) => {
            const tone = toneClassSuffix(slot.tone);
            return (
              <div className="progress-slot" key={`${slot.label}-${idx}`}>
                <span className="progress-slot-label">{slot.label}</span>
                <span className="progress-slot-value-row">
                  {slot.locked ? (
                    <LockIcon size={12} className="progress-lock-icon" />
                  ) : tone !== "neutral" ? (
                    <span className={`progress-tone-dot tone-${tone}`} aria-hidden="true" />
                  ) : null}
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
          data-action="toggle-progress-sheet"
          aria-expanded={sheetOpen}
          onClick={onToggleSheet}
        >
          <span>{sheetOpen ? "Hide" : "Progress"}</span>
          <span aria-hidden="true">{sheetOpen ? "▴" : "▾"}</span>
        </button>
      </div>
    </div>
  );
});

/* -------------------------------------------------------------------------
 * Benchmarks Tab (Graph | Table — handles 1..64 benchmarks & 1..20 rivals)
 * ------------------------------------------------------------------------- */

function BenchmarkGraphView({
  suite,
  ourLabel,
}: {
  readonly suite: BenchmarkSuite;
  readonly ourLabel: string;
}) {
  const gradId = useId();
  const bounds = useMemo(() => computeBenchmarkBounds(suite), [suite]);
  const standings = useMemo(
    () => computeBenchmarkStandings(suite, ourLabel),
    [suite, ourLabel],
  );

  const width = 520;
  const height = 224;
  const padL = 44;
  const padR = 16;
  const padT = 22;
  const padB = 28;
  const plotW = width - padL - padR;
  const plotH = height - padT - padB;
  const spanY = bounds.max - bounds.min || 1;
  const yFor = (v: number) => padT + (1 - (v - bounds.min) / spanY) * plotH;

  const ourPoints = suite.our_points ?? [];
  const multiPointRivals = (suite.competitors ?? []).filter(
    (c) => (c.points?.length ?? 0) >= 2,
  );
  const fixedRivals = (suite.competitors ?? []).filter(
    (c) => (c.points?.length ?? 0) < 2 && c.score != null && Number.isFinite(c.score),
  );

  // Build unified X-axis labels from our points (or first multi-point rival if ours has 1 point)
  const xLabels: readonly string[] = useMemo(() => {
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
    if (match >= 0) {
      return xForIdx(match, xLabels.length);
    }
    return xForIdx(fallbackIdx, count);
  };

  const actualCoords: Array<{ readonly x: number; readonly y: number; readonly idx: number }> = [];
  const projectedCoords: Array<{ readonly x: number; readonly y: number; readonly idx: number }> = [];

  ourPoints.forEach((p, idx) => {
    const coord = { x: xForIdx(idx, ourPoints.length), y: yFor(p.value), idx };
    if (p.projected) {
      projectedCoords.push(coord);
    } else {
      actualCoords.push(coord);
    }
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

  // Prevent overlapping dashed baseline labels by sorting & nudging label Y
  const baselineLines = useMemo(() => {
    const raw = fixedRivals
      .slice(0, 5)
      .map((c, idx) => ({
        comp: c,
        lineY: yFor(c.score!),
        color: RIVAL_CURVE_COLORS[idx % RIVAL_CURVE_COLORS.length]!,
      }))
      .sort((a, b) => a.lineY - b.lineY);
    const placed: Array<{
      readonly comp: (typeof raw)[number]["comp"];
      readonly lineY: number;
      readonly labelY: number;
      readonly color: string;
    }> = [];
    let lastLabelY = -999;
    for (const item of raw) {
      let labelY = item.lineY - 4;
      if (labelY - lastLabelY < 15) {
        labelY = lastLabelY + 15;
      }
      labelY = Math.max(padT + 10, Math.min(padT + plotH - 2, labelY));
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
      : ourStanding
        ? `#${ourStanding.rank} of ${standings.length}`
        : "";

  if (suite.split === "sealed") {
    return (
      <div className="panel bench-sealed-panel">
        <div className="bench-sealed-title">
          <LockIcon size={14} className="progress-lock-icon" />
          <span>{suite.name} is sealed</span>
        </div>
        <p className="bench-sealed-copy">
          {suite.subtitle ||
            "Held out and hidden from workers until final single-shot evaluation."}
        </p>
      </div>
    );
  }

  return (
    <div className="bench-graph-grid">
      <section className="progress-panel" aria-label={suite.name}>
        <div className="progress-panel-head">
          <div className="bench-panel-title-wrap">
            <h3 className="progress-panel-title">
              {suite.name}
              {suite.metric &&
              !suite.name
                .toLowerCase()
                .includes(suite.metric.toLowerCase().replace(/^top-2\s+/i, ""))
                ? ` — ${suite.metric}`
                : ""}
            </h3>
            {suite.subtitle && <span className="progress-panel-sub">{suite.subtitle}</span>}
          </div>
          <span className={`bench-split-tag ${splitToneClass(suite.split)}`}>
            {splitLabel(suite.split)}
          </span>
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
                <stop offset="0%" stopColor="var(--accent)" stopOpacity="0.2" />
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
                    x={padL - 8}
                    y={y + 3.5}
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
                  strokeWidth="1.15"
                  strokeDasharray="4 4"
                  opacity="0.6"
                />
                <text
                  x={width - padR}
                  y={b.labelY}
                  textAnchor="end"
                  fill={b.color}
                  fontSize="9.8"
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
                    strokeWidth="1.75"
                    strokeDasharray={rIdx % 2 === 1 ? "4 3" : undefined}
                    opacity="0.82"
                  />
                  {pts.map((pt, i) => (
                    <circle
                      key={`${rival.id}-${i}`}
                      cx={xForLabel(pt.label, i, pts.length)}
                      cy={yFor(pt.value)}
                      r="2.6"
                      fill={color}
                      opacity="0.9"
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
                  r={isLatest ? 4.3 : 3.1}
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
                  r="3.6"
                  className="progress-chart-point-projected"
                >
                  <title>
                    {pt.label}: {formatChartValue(pt.value, suite.unit)}
                    {pt.note ? ` (${pt.note})` : ""}
                  </title>
                </circle>
              );
            })}

            {lastActual && lastActualPoint && (
              <text
                x={Math.min(lastActual.x, width - padR - 4)}
                y={Math.max(13, lastActual.y - 10)}
                textAnchor={lastActual.x > width - 85 ? "end" : "middle"}
                className="progress-chart-callout bench-svg-halo"
              >
                {formatChartValue(lastActualPoint.value, suite.unit)}
              </text>
            )}

            {lastProjected && lastProjectedPoint && (
              <text
                x={Math.min(lastProjected.x, width - padR - 2)}
                y={Math.max(13, lastProjected.y - 10)}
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
                const minPrevGap = prevX === padL ? 102 : 84;
                if (!isEdge && (x - prevX < minPrevGap || lastX - x < 102)) {
                  return null;
                }
                prevX = x;
                const anchor = idx === 0 ? "start" : idx === lastIdx ? "end" : "middle";
                const shortLbl = lbl.length > 10 ? `${lbl.slice(0, 9)}…` : lbl;
                return (
                  <text
                    key={`x-${idx}`}
                    x={x}
                    y={height - 6}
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

      <section className="progress-panel bench-standings-panel" aria-label="Standings">
        <div className="progress-panel-head">
          <h3 className="progress-panel-title">Standings</h3>
          {leadLabel && <span className="progress-panel-sub">{leadLabel}</span>}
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
                        (suite.higher_is_better !== false ? row.deltaVsStart > 0 : row.deltaVsStart < 0)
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

function BenchmarkTableView({
  suites,
  ourLabel,
  onSelectBenchmarkForGraph,
}: {
  readonly suites: readonly BenchmarkSuite[];
  readonly ourLabel: string;
  readonly onSelectBenchmarkForGraph: (suiteId: string) => void;
}) {
  const [showAllRivals, setShowAllRivals] = useState(false);
  const allRivals = useMemo(() => collectCompetitorColumns(suites), [suites]);
  const visibleRivals = showAllRivals ? allRivals : allRivals.slice(0, 4);

  return (
    <section className="progress-panel bench-table-panel" aria-label="Benchmarks comparison table">
      <div className="progress-panel-head">
        <div>
          <h3 className="progress-panel-title">
            {suites.length} {suites.length === 1 ? "benchmark" : "benchmarks"} vs. competitors
          </h3>
          <span className="progress-panel-sub">
            Click any row to inspect its full curve over time or scale
          </span>
        </div>
        {allRivals.length > 4 && (
          <button
            type="button"
            className="bench-rivals-toggle"
            data-action="toggle-all-rivals"
            onClick={() => setShowAllRivals((v) => !v)}
          >
            {showAllRivals ? "Top 4 rivals" : `All ${allRivals.length} rivals ▸`}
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
            {suites.map((suite) => {
              const isSealed = suite.split === "sealed";
              const ourScore = benchmarkLatestOurScore(suite);
              const delta = benchmarkOurDelta(suite);
              const standings = computeBenchmarkStandings(suite, ourLabel);
              const ourStanding = standings.find((s) => s.isOurs);
              const compMap = new Map(
                (suite.competitors ?? []).map((c) => [c.id, benchmarkCompetitorLatestScore(c)]),
              );
              const deltaGood =
                delta != null &&
                (suite.higher_is_better !== false ? delta >= 0 : delta <= 0);
              return (
                <tr
                  key={suite.id}
                  className={isSealed ? "bench-row-sealed" : "bench-row-clickable"}
                  onClick={() => {
                    if (!isSealed) {
                      onSelectBenchmarkForGraph(suite.id);
                    }
                  }}
                >
                  <td className="bench-sticky-col">
                    <div className="bench-cell-name">
                      {isSealed && <LockIcon size={11} className="progress-lock-icon" />}
                      <span>{suite.name}</span>
                    </div>
                    {(suite.metric || suite.category) && (
                      <div className="bench-cell-sub">
                        {[suite.metric, suite.category].filter(Boolean).join(" · ")}
                      </div>
                    )}
                  </td>
                  <td>
                    <span className={`bench-split-tag ${splitToneClass(suite.split)}`}>
                      {splitLabel(suite.split)}
                    </span>
                  </td>
                  <td className="num bench-ours-val">
                    {isSealed || ourScore === null
                      ? "—"
                      : formatChartValue(ourScore, suite.unit)}
                  </td>
                  <td
                    className={`num ${
                      delta == null || suite.x_axis_kind === "scale"
                        ? ""
                        : deltaGood
                          ? "bench-delta-ok"
                          : "bench-delta-bad"
                    }`}
                  >
                    {isSealed || delta === null
                      ? "—"
                      : formatSignedDelta(delta, suite.unit)}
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
                      <span
                        className={`bench-rank-pill ${
                          ourStanding.rank === 1 ? "is-first" : ""
                        }`}
                      >
                        #{ourStanding.rank}
                        {ourStanding.tied ? " tied" : ` of ${standings.length}`}
                      </span>
                    ) : (
                      "—"
                    )}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </section>
  );
}

function BenchmarksTabContent({
  suites,
  ourLabel,
  mode,
  onChangeMode,
}: {
  readonly suites: readonly BenchmarkSuite[];
  readonly ourLabel: string;
  readonly mode: "graph" | "table";
  readonly onChangeMode: (next: "graph" | "table") => void;
}) {
  const categories = useMemo(() => benchmarkCategories(suites), [suites]);
  const [selectedCategory, setSelectedCategory] = useState<string>("__all__");
  const [searchQuery, setSearchQuery] = useState("");
  const [selectedSuiteId, setSelectedSuiteId] = useState<string>("");

  const filtered = useMemo(
    () => filterBenchmarks(suites, selectedCategory, searchQuery),
    [suites, selectedCategory, searchQuery],
  );

  const activeSuite = useMemo(() => {
    const byId = filtered.find((s) => s.id === selectedSuiteId);
    if (byId) {
      return byId;
    }
    const pinned = filtered.find((s) => s.pinned && s.split !== "sealed");
    if (pinned) {
      return pinned;
    }
    return filtered.find((s) => s.split !== "sealed") ?? filtered[0] ?? null;
  }, [filtered, selectedSuiteId]);

  const activeIdx = activeSuite ? filtered.findIndex((s) => s.id === activeSuite.id) : -1;

  return (
    <div className="bench-tab-stack">
      {(categories.length > 1 || suites.length > 6) && (
        <div className="bench-filter-bar">
          {categories.length > 1 && (
            <div className="bench-cat-pills" role="group" aria-label="Benchmark categories">
              <button
                type="button"
                className={`bench-cat-pill ${selectedCategory === "__all__" ? "active" : ""}`}
                onClick={() => setSelectedCategory("__all__")}
              >
                All <span className="bench-cat-cnt">{suites.length}</span>
              </button>
              {categories.map((cat) => (
                <button
                  key={cat.name}
                  type="button"
                  className={`bench-cat-pill ${selectedCategory === cat.name ? "active" : ""}`}
                  onClick={() => setSelectedCategory(cat.name)}
                >
                  {cat.name} <span className="bench-cat-cnt">{cat.count}</span>
                </button>
              ))}
            </div>
          )}
          {suites.length > 6 && (
            <input
              type="search"
              className="bench-search-input"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder="Filter benchmarks or rivals…"
              aria-label="Filter benchmarks or competitors"
            />
          )}
        </div>
      )}

      {filtered.length === 0 ? (
        <div className="progress-panel">
          <p className="bench-empty-copy">No benchmarks match &ldquo;{searchQuery}&rdquo;.</p>
        </div>
      ) : mode === "table" ? (
        <BenchmarkTableView
          suites={filtered}
          ourLabel={ourLabel}
          onSelectBenchmarkForGraph={(id) => {
            setSelectedSuiteId(id);
            onChangeMode("graph");
          }}
        />
      ) : (
        <>
          {filtered.length > 1 && (
            <div className="bench-picker-bar">
              {filtered.length <= 5 ? (
                <div className="bench-suite-pills" role="tablist" aria-label="Benchmarks">
                  {filtered.map((s) => (
                    <button
                      key={s.id}
                      type="button"
                      role="tab"
                      aria-selected={activeSuite?.id === s.id}
                      className={`bench-suite-pill ${activeSuite?.id === s.id ? "active" : ""}`}
                      onClick={() => setSelectedSuiteId(s.id)}
                    >
                      {s.name}
                    </button>
                  ))}
                </div>
              ) : (
                <div className="bench-suite-select-row">
                  <select
                    className="bench-suite-select"
                    aria-label="Select benchmark"
                    value={activeSuite?.id ?? ""}
                    onChange={(e) => setSelectedSuiteId(e.target.value)}
                  >
                    {filtered.map((s) => (
                      <option key={s.id} value={s.id}>
                        {s.name}
                        {s.metric ? ` · ${s.metric}` : ""}
                      </option>
                    ))}
                  </select>
                  <div className="bench-step-btns">
                    <button
                      type="button"
                      className="bench-step-btn"
                      aria-label="Previous benchmark"
                      disabled={activeIdx <= 0}
                      onClick={() => {
                        if (activeIdx > 0) {
                          setSelectedSuiteId(filtered[activeIdx - 1]!.id);
                        }
                      }}
                    >
                      ‹
                    </button>
                    <span className="bench-step-pos mono">
                      {activeIdx + 1}/{filtered.length}
                    </span>
                    <button
                      type="button"
                      className="bench-step-btn"
                      aria-label="Next benchmark"
                      disabled={activeIdx < 0 || activeIdx >= filtered.length - 1}
                      onClick={() => {
                        if (activeIdx >= 0 && activeIdx < filtered.length - 1) {
                          setSelectedSuiteId(filtered[activeIdx + 1]!.id);
                        }
                      }}
                    >
                      ›
                    </button>
                  </div>
                </div>
              )}
            </div>
          )}
          {activeSuite && <BenchmarkGraphView suite={activeSuite} ourLabel={ourLabel} />}
        </>
      )}
    </div>
  );
}

/* -------------------------------------------------------------------------
 * Ideas & Lineage Tab (Convergence / Merge Graph + Lifecycle Ledger)
 * ------------------------------------------------------------------------- */

function ConvergenceMergeGraph({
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
    if (nodes.length >= 2) {
      return nodes;
    }
    if (nodes.length === 1) {
      return [
        nodes[0]!,
        { id: "next", label: "Next", projected: true },
      ];
    }
    return [
      { id: "base", label: "Baseline" },
      { id: "current", label: "Current Best" },
      { id: "next", label: "Next", projected: true },
    ];
  }, [nodes]);

  const stepW = Math.max(180, Math.min(230, Math.floor(600 / Math.max(2, effectiveNodes.length - 1))));
  const padX = 76;
  const svgW = Math.max(720, padX * 2 + (effectiveNodes.length - 1) * stepW);

  const nodeX = new Map<string, number>();
  effectiveNodes.forEach((n, idx) => {
    nodeX.set(n.id, padX + idx * stepW);
  });

  const lastSolidIdx = (() => {
    let idx = effectiveNodes.length - 1;
    while (idx > 0 && effectiveNodes[idx]?.projected) {
      idx -= 1;
    }
    return idx;
  })();
  const solidEndX = padX + lastSolidIdx * stepW;
  const finalEndX = padX + (effectiveNodes.length - 1) * stepW;

  const { branchedIdeas, spineY, svgH } = useMemo(() => {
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
          targetX != null && targetX > fromX + 30
            ? targetX
            : Math.min(svgW - 56, fromX + 148 + laneIdx * 18);

        return {
          idea,
          stage,
          isLower,
          laneIdx,
          fromX,
          endX,
          mergesBack:
            (stage === "adopted" || stage === "ready") && targetX != null && targetX > fromX + 30,
          midX: (fromX + endX) / 2,
        };
      });

    const maxUpper = Math.max(1, ...Array.from(upperSlots.values()));
    const maxLower = Math.max(1, ...Array.from(lowerSlots.values()));
    const upperStep = maxUpper > 1 ? 30 : 38;
    const lowerStep = maxLower > 1 ? 30 : 38;
    const computedSpineY = 24 + (maxUpper - 1) * upperStep + 48;
    const computedSvgH = computedSpineY + 46 + (maxLower - 1) * lowerStep + 26;

    const placed = raw.map((item) => {
      const slotCount = (item.isLower ? lowerSlots : upperSlots).get(
        item.idea.from_node_id && nodeX.has(item.idea.from_node_id)
          ? item.idea.from_node_id
          : effectiveNodes[lastSolidIdx]?.id ?? effectiveNodes[0]!.id,
      ) ?? 1;
      const step = item.isLower ? lowerStep : upperStep;
      return {
        ...item,
        stacked: slotCount > 1,
        branchY: item.isLower
          ? computedSpineY + 42 + item.laneIdx * step
          : computedSpineY - 38 - item.laneIdx * step,
      };
    });

    return { branchedIdeas: placed, spineY: computedSpineY, svgH: computedSvgH };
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
        viewBox={`0 0 ${svgW} ${svgH}`}
        style={{ minWidth: `${svgW}px` }}
        role="img"
        aria-label="Build and theory convergence graph"
      >
        <line
          x1={padX}
          y1={spineY}
          x2={solidEndX}
          y2={spineY}
          stroke="var(--accent)"
          strokeWidth="2.8"
          strokeLinecap="round"
        />
        {finalEndX > solidEndX && (
          <line
            x1={solidEndX}
            y1={spineY}
            x2={finalEndX}
            y2={spineY}
            stroke="var(--ok)"
            strokeWidth="2.1"
            strokeDasharray="5 4"
          />
        )}

        {branchedIdeas.map((b) => {
          const color = stageColor(b.stage);
          const selected = selectedIdeaId === b.idea.id;
          const startX = b.fromX + 12;
          const bend1X = startX + 24;
          const bend2X = b.endX - 24;
          const pathD = b.mergesBack
            ? `M ${startX} ${spineY} C ${bend1X} ${spineY}, ${bend1X} ${b.branchY}, ${bend1X + 18} ${b.branchY} L ${Math.max(bend1X + 18, bend2X)} ${b.branchY} C ${b.endX - 8} ${b.branchY}, ${b.endX - 8} ${spineY}, ${b.endX} ${spineY}`
            : `M ${startX} ${spineY} C ${bend1X} ${spineY}, ${bend1X} ${b.branchY}, ${bend1X + 18} ${b.branchY} L ${b.endX} ${b.branchY}`;
          const nodeCx = b.mergesBack ? b.midX : b.endX;
          const shortTitle =
            b.idea.title.length > 24 ? `${b.idea.title.slice(0, 23)}…` : b.idea.title;
          const shortResult = b.idea.result_label || b.idea.status_label;
          const showResultInline = !b.stacked;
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
                strokeWidth={selected ? 2.6 : 1.9}
                strokeDasharray={b.stage === "ready" ? "4 3" : undefined}
                opacity={b.stage === "retired" ? 0.8 : 0.95}
              />
              {b.stage === "retired" ? (
                <text
                  x={nodeCx + 5}
                  y={b.branchY + 4.5}
                  fill={color}
                  fontSize="13.5"
                  fontWeight="700"
                >
                  ×
                </text>
              ) : (
                <>
                  {selected && (
                    <circle
                      cx={nodeCx}
                      cy={b.branchY}
                      r="8.5"
                      fill="none"
                      stroke={color}
                      strokeWidth="1.6"
                      opacity="0.55"
                    />
                  )}
                  <circle
                    cx={nodeCx}
                    cy={b.branchY}
                    r={selected ? 4.8 : 4.2}
                    fill={b.stage === "adopted" || b.stage === "ready" ? color : "var(--bg)"}
                    stroke={color}
                    strokeWidth="2"
                  />
                </>
              )}
              <text
                x={b.midX}
                y={b.isLower ? b.branchY + 13 : b.branchY - 8}
                textAnchor="middle"
                className="lineage-branch-title bench-svg-halo"
                fill={selected ? color : "var(--ink)"}
              >
                {shortTitle}
              </text>
              {showResultInline && (
                <text
                  x={b.midX}
                  y={b.isLower ? b.branchY + 25 : b.branchY + 14}
                  textAnchor="middle"
                  className="lineage-branch-meta bench-svg-halo"
                  fill={b.stage === "retired" ? "var(--ink-muted)" : color}
                >
                  {shortResult}
                </text>
              )}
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
                r={isCurrent ? 6.5 : 5}
                fill={isCurrent ? "var(--accent)" : "var(--surface)"}
                stroke={n.projected ? "var(--ok)" : "var(--accent)"}
                strokeWidth="2.3"
              >
                {n.summary && <title>{n.summary}</title>}
              </circle>
              <text
                x={cx}
                y={spineY + 21}
                textAnchor="middle"
                className={`lineage-node-label ${isCurrent ? "is-current" : ""}`}
                fill={n.projected ? "var(--ok)" : isCurrent ? "var(--ink)" : "var(--ink-secondary)"}
              >
                {n.label}
                {n.score_label ? ` · ${n.score_label}` : ""}
              </text>
            </g>
          );
        })}
      </svg>
    </div>
  );
}

function IdeasLineageTabContent({
  lineage,
  ideas,
}: {
  readonly lineage: readonly LineageNode[];
  readonly ideas: readonly ProgressIdea[];
}) {
  const [stageFilter, setStageFilter] = useState<"all" | IdeaStage>("all");
  const [selectedIdeaId, setSelectedIdeaId] = useState<string | null>(null);

  const stageCounts = useMemo(() => {
    const map: Record<IdeaStage, number> = {
      queued: 0,
      testing: 0,
      reviewing: 0,
      ready: 0,
      adopted: 0,
      retired: 0,
    };
    for (const idea of ideas) {
      map[normalizeIdeaStage(idea)] += 1;
    }
    return map;
  }, [ideas]);

  const selectedIdea = useMemo(() => {
    if (selectedIdeaId) {
      const hit = ideas.find((i) => i.id === selectedIdeaId);
      if (hit) {
        return hit;
      }
    }
    return (
      ideas.find((i) => normalizeIdeaStage(i) === "ready") ??
      ideas.find((i) => normalizeIdeaStage(i) === "reviewing") ??
      ideas[0] ??
      null
    );
  }, [ideas, selectedIdeaId]);

  const filteredIdeas = useMemo(
    () =>
      stageFilter === "all"
        ? ideas
        : ideas.filter((i) => normalizeIdeaStage(i) === stageFilter),
    [ideas, stageFilter],
  );

  const filterOrder: readonly IdeaStage[] = [
    "queued",
    "testing",
    "reviewing",
    "ready",
    "adopted",
    "retired",
  ];

  return (
    <div className="lineage-stack">
      {(lineage.length > 0 || ideas.some((i) => normalizeIdeaStage(i) !== "queued")) && (
        <section className="progress-panel lineage-panel" aria-label="Convergence graph">
          <div className="progress-panel-head">
            <h3 className="progress-panel-title">Convergence graph</h3>
            <div className="lineage-legend">
              <span className="lineage-leg-item">
                <span className="progress-tone-dot tone-accent" />
                Mainline
              </span>
              <span className="lineage-leg-item">
                <span className="progress-tone-dot tone-ok" />
                Adopted / Ready
              </span>
              <span className="lineage-leg-item">
                <span className="progress-tone-dot tone-warn" />
                Review / Testing
              </span>
              <span className="lineage-leg-item">
                <span className="progress-tone-dot tone-danger" />
                Retired
              </span>
            </div>
          </div>

          <ConvergenceMergeGraph
            nodes={lineage}
            ideas={ideas}
            selectedIdeaId={selectedIdea?.id ?? null}
            onSelectIdea={setSelectedIdeaId}
          />

          {selectedIdea && (
            <div
              className={`lineage-selected-strip stage-border-${normalizeIdeaStage(selectedIdea)}`}
            >
              <div className="lineage-selected-main">
                <div className="lineage-selected-head">
                  <span
                    className={`progress-tone-dot tone-${toneClassSuffix(selectedIdea.tone)}`}
                  />
                  <span className="lineage-selected-title">{selectedIdea.title}</span>
                  <span
                    className={`idea-stage-pill stage-${normalizeIdeaStage(selectedIdea)}`}
                  >
                    {selectedIdea.status_label || ideaStageLabel(selectedIdea.stage)}
                  </span>
                  {selectedIdea.result_label && (
                    <span className="lineage-selected-result mono">
                      {selectedIdea.result_label}
                    </span>
                  )}
                </div>
                <p className="lineage-selected-copy">
                  {selectedIdea.plan ? `Plan: ${selectedIdea.plan} · ` : ""}
                  {selectedIdea.summary}
                </p>
              </div>
              {(selectedIdea.trail?.length ?? 0) > 0 && (
                <div className="lineage-selected-trail" aria-label="Role handoff trail">
                  {selectedIdea.trail!.map((r, i) => (
                    <Fragment key={`${r}-${i}`}>
                      {i > 0 && <span className="lineage-trail-arrow">→</span>}
                      <RoleTag role={r} />
                    </Fragment>
                  ))}
                </div>
              )}
            </div>
          )}
        </section>
      )}

      {ideas.length > 0 && (
        <div className="lineage-ledger-wrap">
          <div className="lineage-stage-filters" role="group" aria-label="Filter ideas by stage">
            <button
              type="button"
              className={`bench-cat-pill ${stageFilter === "all" ? "active" : ""}`}
              onClick={() => setStageFilter("all")}
            >
              All <span className="bench-cat-cnt">{ideas.length}</span>
            </button>
            {filterOrder
              .filter((st) => stageCounts[st] > 0)
              .map((st) => (
                <button
                  key={st}
                  type="button"
                  className={`bench-cat-pill ${stageFilter === st ? "active" : ""}`}
                  onClick={() => setStageFilter(st)}
                >
                  {ideaStageLabel(st)}{" "}
                  <span className="bench-cat-cnt">{stageCounts[st]}</span>
                </button>
              ))}
          </div>

          <div className="lineage-idea-rows">
            {filteredIdeas.map((idea) => {
              const stage = normalizeIdeaStage(idea);
              const tone = toneClassSuffix(idea.tone);
              const isSelected = selectedIdea?.id === idea.id;
              return (
                <button
                  key={idea.id}
                  type="button"
                  className={`lineage-idea-row ${isSelected ? "is-selected" : ""}`}
                  onClick={() => setSelectedIdeaId(idea.id)}
                >
                  <span className="lineage-idea-title-col">
                    <span className={`progress-tone-dot tone-${tone}`} />
                    <span className="lineage-idea-title">{idea.title}</span>
                  </span>
                  <span className="lineage-idea-summary">
                    {idea.plan && stage === "queued" ? `Plan: ${idea.plan}` : idea.summary}
                  </span>
                  <span className="lineage-idea-meta-col">
                    {idea.owner_role && idea.owner_role !== "general" && (
                      <RoleTag role={idea.owner_role} />
                    )}
                    <span className={`idea-stage-pill stage-${stage}`}>
                      {idea.result_label || idea.status_label || ideaStageLabel(stage)}
                    </span>
                  </span>
                </button>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}

/* -------------------------------------------------------------------------
 * Learnings & Test Integrity Panels
 * ------------------------------------------------------------------------- */

function ProgressLearningsPanel({
  learnings,
}: {
  readonly learnings: readonly ProgressLearning[];
}) {
  const provenCount = learnings.filter((l) => l.verdict === "proven").length;
  const disprovenCount = learnings.filter((l) => l.verdict === "disproven").length;
  const sub =
    provenCount > 0 || disprovenCount > 0
      ? `${provenCount} proven · ${disprovenCount} disproven`
      : `${learnings.length} tracked`;

  return (
    <section className="progress-panel" aria-label="What we learned">
      <div className="progress-panel-head">
        <h3 className="progress-panel-title">What we learned</h3>
        <span className="progress-panel-sub">{sub}</span>
      </div>
      <div className="progress-learning-list">
        {learnings.map((item) => {
          const pct = Math.max(4, Math.min(100, item.bar_pct));
          return (
            <div className="progress-learning-row" key={item.id}>
              <div className="progress-learning-top">
                <span className="progress-learning-title">{item.title}</span>
                <span className={`progress-learning-impact verdict-${item.verdict}`}>
                  {item.impact_label}
                </span>
              </div>
              <div className="progress-bar-track" aria-hidden="true">
                <div
                  className={`progress-bar-fill verdict-${item.verdict}`}
                  style={{ width: `${pct}%` }}
                />
              </div>
              {item.details && <p className="progress-learning-summary">{item.details}</p>}
            </div>
          );
        })}
      </div>
    </section>
  );
}

function ProgressSplitsPanel({ splits }: { readonly splits: readonly ProgressSplit[] }) {
  const ordered = useMemo(() => [...splits].sort((a, b) => a.step - b.step), [splits]);
  const sealedCount = ordered.filter((s) => s.sealed).length;
  return (
    <section className="progress-panel" aria-label="How we keep testing honest">
      <div className="progress-panel-head">
        <h3 className="progress-panel-title">How we keep testing honest</h3>
        <span className="progress-panel-sub">
          {sealedCount > 0
            ? `${sealedCount} sealed vault${sealedCount === 1 ? "" : "s"}`
            : `${ordered.length} stages`}
        </span>
      </div>
      <div className="progress-split-list">
        {ordered.map((split) => {
          const tone = toneClassSuffix(split.tone);
          return (
            <div
              key={split.id}
              className={`progress-split-row ${split.sealed ? "progress-split-row-sealed" : ""}`}
            >
              <div className="progress-split-info">
                <span className="progress-split-title">
                  <span>
                    {split.step}. {split.title}
                  </span>
                  {split.sealed && <LockIcon size={12} className="progress-lock-icon" />}
                </span>
                <span className="progress-split-sub">{split.subtitle}</span>
                {(split.vault_path || split.checksum) && (
                  <span className="progress-split-meta mono">
                    {split.vault_path ? `Vault: ${split.vault_path}` : ""}
                    {split.vault_path && split.checksum ? " · " : ""}
                    {split.checksum ? `sha256:${split.checksum.slice(0, 12)}` : ""}
                  </span>
                )}
              </div>
              <span className={`progress-pill tone-${tone}`}>{split.status_label}</span>
            </div>
          );
        })}
      </div>
    </section>
  );
}

/* -------------------------------------------------------------------------
 * Flush Pop-Down Overlay Sheet (clean tabs + Graph|Table only — no Pause/Pop-out)
 * ------------------------------------------------------------------------- */

export const MissionProgressSheet = memo(function MissionProgressSheet({
  progress,
  open,
  onClose,
}: SheetProps) {
  const tabs = useMemo(
    () => (progress ? buildProgressSheetTabs(progress) : []),
    [progress],
  );
  const suites = useMemo(
    () => (progress ? resolveBenchmarkSuites(progress) : []),
    [progress],
  );
  const [selectedTab, setSelectedTab] = useState<ProgressTabId>("benchmarks");
  const [benchMode, setBenchMode] = useState<"graph" | "table">("graph");

  const activeTab: ProgressTabId = useMemo(() => {
    if (tabs.some((t) => t.id === selectedTab)) {
      return selectedTab;
    }
    return tabs[0]?.id ?? "benchmarks";
  }, [tabs, selectedTab]);

  useEffect(() => {
    if (!open) {
      return;
    }
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        onClose();
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!progress || !open) {
    return null;
  }

  const ourLabel = progress.our_label || progress.updated_by || "Ours";

  return (
    <>
      <div
        className="progress-sheet-backdrop"
        role="presentation"
        onClick={onClose}
      />
      <div
        className="progress-sheet"
        role="region"
        aria-label={progress.title || "Mission progress"}
        data-testid="mission-progress-sheet"
      >
        <div className="progress-sheet-head">
          <div className="progress-sheet-tabs" role="tablist">
            {tabs.map((tab) => (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={activeTab === tab.id}
                className={`progress-sheet-tab ${
                  activeTab === tab.id ? "progress-sheet-tab-active" : ""
                }`}
                onClick={() => setSelectedTab(tab.id)}
              >
                <span>{tab.label}</span>
                {tab.count !== undefined && (
                  <span className="progress-sheet-tab-count">{tab.count}</span>
                )}
              </button>
            ))}
          </div>

          {activeTab === "benchmarks" && suites.length > 0 && (
            <div className="bench-mode-seg" role="group" aria-label="Benchmark view mode">
              <button
                type="button"
                className={`bench-mode-btn ${benchMode === "graph" ? "active" : ""}`}
                data-action="bench-view-graph"
                onClick={() => setBenchMode("graph")}
              >
                Graph
              </button>
              <button
                type="button"
                className={`bench-mode-btn ${benchMode === "table" ? "active" : ""}`}
                data-action="bench-view-table"
                onClick={() => setBenchMode("table")}
              >
                Table
              </button>
            </div>
          )}
        </div>

        <div className="progress-sheet-body">
          {activeTab === "benchmarks" && suites.length > 0 && (
            <BenchmarksTabContent
              suites={suites}
              ourLabel={ourLabel}
              mode={benchMode}
              onChangeMode={setBenchMode}
            />
          )}
          {activeTab === "lineage" && (
            <IdeasLineageTabContent
              lineage={progress.lineage ?? []}
              ideas={progress.ideas ?? []}
            />
          )}
          {activeTab === "learnings" && (progress.learnings?.length ?? 0) > 0 && (
            <ProgressLearningsPanel learnings={progress.learnings!} />
          )}
          {activeTab === "splits" && (progress.splits?.length ?? 0) > 0 && (
            <ProgressSplitsPanel splits={progress.splits!} />
          )}
        </div>
      </div>
    </>
  );
});
