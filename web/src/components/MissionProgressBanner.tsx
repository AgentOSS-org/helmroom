import { memo, useEffect, useId, useMemo, useState } from "react";
import type {
  MissionProgress,
  ProgressChart,
  ProgressIdea,
  ProgressLearning,
  ProgressSplit,
  SparklineConfig,
} from "../api/types";
import {
  buildProgressSheetTabs,
  computeChartBounds,
  computeSparklinePoints,
  formatChartValue,
  overviewPanelsForProgress,
  toneClassSuffix,
  type ProgressSectionKey,
  type ProgressSheetTab,
} from "../lib/progress";
import { Modal } from "./Modal";

interface BannerProps {
  readonly progress: MissionProgress | null;
  readonly sheetOpen: boolean;
  readonly onToggleSheet: () => void;
}

interface SheetProps {
  readonly progress: MissionProgress | null;
  readonly open: boolean;
  readonly onClose: () => void;
  readonly onTogglePauseFleet?: ((paused: boolean) => Promise<void>) | undefined;
}

function LockIcon({ size = 12, className }: { readonly size?: number; readonly className?: string }) {
  return (
    <svg
      className={className}
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
    >
      <rect x="3" y="7" width="10" height="7" rx="1.75" stroke="currentColor" strokeWidth="1.4" />
      <path
        d="M5.2 7V5.1a2.8 2.8 0 0 1 5.6 0V7"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinecap="round"
      />
    </svg>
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
    pts.length >= 2
      ? `${linePath} L${last.x},22 L${first.x},22 Z`
      : "";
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
      data-paused={progress.paused ? "true" : "false"}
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
        {progress.paused && (
          <span className="progress-paused-pill" title="Agent spawning is paused by operator">
            Paused
          </span>
        )}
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

function ProgressChartPanel({ chart }: { readonly chart: ProgressChart }) {
  const gradId = useId();
  const bounds = useMemo(() => computeChartBounds(chart), [chart]);
  const width = 460;
  const height = 196;
  const padL = 42;
  const padR = 16;
  const padT = 22;
  const padB = 28;
  const plotW = width - padL - padR;
  const plotH = height - padT - padB;
  const spanY = bounds.max - bounds.min || 1;

  const yFor = (v: number) => padT + (1 - (v - bounds.min) / spanY) * plotH;
  const points = chart.points;
  const xFor = (i: number) =>
    points.length <= 1 ? padL + plotW / 2 : padL + (i / (points.length - 1)) * plotW;

  const actualCoords: Array<{ readonly x: number; readonly y: number; readonly idx: number }> = [];
  const projectedCoords: Array<{ readonly x: number; readonly y: number; readonly idx: number }> = [];

  points.forEach((p, idx) => {
    const coord = { x: xFor(idx), y: yFor(p.value), idx };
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
    actualCoords.length >= 2 && firstActual && lastActual
      ? `${actualPath} L${lastActual.x.toFixed(1)},${(padT + plotH).toFixed(1)} L${firstActual.x.toFixed(1)},${(padT + plotH).toFixed(1)} Z`
      : "";

  const projectedSegment =
    lastActual && projectedCoords.length > 0
      ? [lastActual, ...projectedCoords]
          .map((c, i) => `${i === 0 ? "M" : "L"}${c.x.toFixed(1)},${c.y.toFixed(1)}`)
          .join(" ")
      : "";

  const lastProjected = projectedCoords[projectedCoords.length - 1];
  const lastActualPoint = lastActual ? points[lastActual.idx] : undefined;
  const lastProjectedPoint = lastProjected ? points[lastProjected.idx] : undefined;

  return (
    <section className="progress-panel" aria-label={chart.title}>
      <div className="progress-panel-head">
        <h3 className="progress-panel-title">{chart.title}</h3>
        {chart.subtitle && <span className="progress-panel-sub">{chart.subtitle}</span>}
      </div>
      <div className="progress-chart-wrap">
        <svg
          className="progress-chart-svg"
          viewBox={`0 0 ${width} ${height}`}
          role="img"
          aria-label={chart.title}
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
                  {formatChartValue(t, chart.unit)}
                </text>
              </g>
            );
          })}

          {(chart.baselines ?? []).map((b, idx) => {
            const y = yFor(b.value);
            return (
              <g key={`${b.label}-${idx}`}>
                <line
                  x1={padL}
                  y1={y}
                  x2={width - padR}
                  y2={y}
                  className="progress-chart-baseline"
                />
                <text
                  x={width - padR}
                  y={y - 4}
                  textAnchor="end"
                  className="progress-chart-baseline-label"
                >
                  {b.label}
                </text>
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
            const pt = points[c.idx]!;
            return (
              <circle
                key={`a-${c.idx}`}
                cx={c.x}
                cy={c.y}
                r={isLatest ? 4 : 3}
                className={isLatest ? "progress-chart-point-latest" : "progress-chart-point"}
              >
                <title>
                  {pt.label}: {formatChartValue(pt.value, chart.unit)}
                  {pt.note ? ` (${pt.note})` : ""}
                </title>
              </circle>
            );
          })}

          {projectedCoords.map((c) => {
            const pt = points[c.idx]!;
            return (
              <circle
                key={`p-${c.idx}`}
                cx={c.x}
                cy={c.y}
                r={3.5}
                className="progress-chart-point-projected"
              >
                <title>
                  {pt.label}: {formatChartValue(pt.value, chart.unit)}
                  {pt.note ? ` (${pt.note})` : ""}
                </title>
              </circle>
            );
          })}

          {lastActual && lastActualPoint && (
            <text
              x={Math.min(lastActual.x, width - padR - 4)}
              y={Math.max(13, lastActual.y - 9)}
              textAnchor={lastActual.x > width - 110 ? "end" : "middle"}
              className="progress-chart-callout"
            >
              {lastActualPoint.note || formatChartValue(lastActualPoint.value, chart.unit)}
            </text>
          )}

          {lastProjected && lastProjectedPoint && (
            <text
              x={Math.min(lastProjected.x, width - padR - 2)}
              y={Math.max(13, lastProjected.y - 9)}
              textAnchor="end"
              className="progress-chart-callout-projected"
            >
              {lastProjectedPoint.note || formatChartValue(lastProjectedPoint.value, chart.unit)}
            </text>
          )}

          {points.map((pt, idx) => {
            const skipStep = points.length > 7 ? Math.ceil(points.length / 6) : 1;
            const show = idx === 0 || idx === points.length - 1 || idx % skipStep === 0;
            if (!show) {
              return null;
            }
            const x = xFor(idx);
            const anchor = idx === 0 ? "start" : idx === points.length - 1 ? "end" : "middle";
            return (
              <text
                key={`x-${idx}`}
                x={x}
                y={height - 6}
                textAnchor={anchor}
                className="progress-chart-axis"
              >
                {pt.label}
              </text>
            );
          })}
        </svg>
      </div>
    </section>
  );
}

function ProgressIdeasPanel({
  ideas,
  compact = false,
}: {
  readonly ideas: readonly ProgressIdea[];
  readonly compact?: boolean;
}) {
  const shown = compact ? ideas.slice(0, 4) : ideas;
  return (
    <section className="progress-panel" aria-label="What the team is testing">
      <div className="progress-panel-head">
        <h3 className="progress-panel-title">What the team is testing</h3>
        <span className="progress-panel-sub">
          {ideas.length} {ideas.length === 1 ? "active item" : "active items"}
        </span>
      </div>
      <div className="progress-idea-list">
        {shown.map((idea) => {
          const tone = toneClassSuffix(idea.tone);
          return (
            <div className="progress-idea-row" key={idea.id}>
              <div className="progress-idea-top">
                <span className="progress-idea-title">
                  <span className={`progress-tone-dot tone-${tone}`} aria-hidden="true" />
                  <span>{idea.title}</span>
                </span>
                <span className={`progress-pill tone-${tone}`}>{idea.status_label}</span>
              </div>
              <p className="progress-idea-summary">{idea.summary}</p>
            </div>
          );
        })}
      </div>
    </section>
  );
}

function ProgressLearningsPanel({
  learnings,
  compact = false,
}: {
  readonly learnings: readonly ProgressLearning[];
  readonly compact?: boolean;
}) {
  const shown = compact ? learnings.slice(0, 6) : learnings;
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
        {shown.map((item) => {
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
              {item.details && !compact && (
                <p className="progress-learning-summary">{item.details}</p>
              )}
            </div>
          );
        })}
      </div>
    </section>
  );
}

function ProgressSplitsPanel({ splits }: { readonly splits: readonly ProgressSplit[] }) {
  const ordered = useMemo(
    () => [...splits].sort((a, b) => a.step - b.step),
    [splits],
  );
  const sealedCount = ordered.filter((s) => s.sealed).length;
  return (
    <section className="progress-panel" aria-label="How we keep testing honest">
      <div className="progress-panel-head">
        <h3 className="progress-panel-title">How we keep testing honest</h3>
        <span className="progress-panel-sub">
          {sealedCount > 0 ? `${sealedCount} sealed vault${sealedCount === 1 ? "" : "s"}` : `${ordered.length} stages`}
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

function ProgressSheetPanels({
  progress,
  activeTab,
}: {
  readonly progress: MissionProgress;
  readonly activeTab: ProgressSheetTab["id"];
}) {
  const renderSection = (key: ProgressSectionKey, compact: boolean) => {
    switch (key) {
      case "chart":
        return progress.chart ? <ProgressChartPanel key="chart" chart={progress.chart} /> : null;
      case "ideas":
        return (progress.ideas?.length ?? 0) > 0 ? (
          <ProgressIdeasPanel key="ideas" ideas={progress.ideas!} compact={compact} />
        ) : null;
      case "learnings":
        return (progress.learnings?.length ?? 0) > 0 ? (
          <ProgressLearningsPanel key="learnings" learnings={progress.learnings!} compact={compact} />
        ) : null;
      case "splits":
        return (progress.splits?.length ?? 0) > 0 ? (
          <ProgressSplitsPanel key="splits" splits={progress.splits!} />
        ) : null;
    }
  };

  if (activeTab === "overview") {
    const panels = overviewPanelsForProgress(progress);
    return (
      <div
        className={`progress-sheet-grid ${panels.length <= 1 ? "progress-sheet-grid-single" : ""}`}
      >
        {panels.map((k) => renderSection(k, true))}
      </div>
    );
  }

  return <div className="progress-sheet-grid progress-sheet-grid-single">{renderSection(activeTab, false)}</div>;
}

export const MissionProgressSheet = memo(function MissionProgressSheet({
  progress,
  open,
  onClose,
  onTogglePauseFleet,
}: SheetProps) {
  const tabs = useMemo(
    () => (progress ? buildProgressSheetTabs(progress) : []),
    [progress],
  );
  const [selectedTab, setSelectedTab] = useState<ProgressSheetTab["id"]>("overview");
  const [popOutOpen, setPopOutOpen] = useState(false);
  const [pauseBusy, setPauseBusy] = useState(false);

  const activeTab: ProgressSheetTab["id"] = useMemo(() => {
    if (tabs.some((t) => t.id === selectedTab)) {
      return selectedTab;
    }
    return tabs[0]?.id ?? "overview";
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

  if (!progress) {
    return null;
  }

  const handlePauseClick = async () => {
    if (!onTogglePauseFleet || pauseBusy) {
      return;
    }
    setPauseBusy(true);
    try {
      await onTogglePauseFleet(!progress.paused);
    } finally {
      setPauseBusy(false);
    }
  };

  return (
    <>
      {open && (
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
                      <span className="progress-sheet-tab-count">({tab.count})</span>
                    )}
                  </button>
                ))}
              </div>
              <div className="progress-sheet-actions">
                {onTogglePauseFleet && (
                  <button
                    type="button"
                    className={`progress-sheet-btn ${
                      progress.paused ? "progress-sheet-btn-paused" : ""
                    }`}
                    data-action="toggle-pause-fleet"
                    disabled={pauseBusy}
                    onClick={() => void handlePauseClick()}
                  >
                    {pauseBusy
                      ? "Updating..."
                      : progress.paused
                        ? "Resume fleet"
                        : "Pause fleet"}
                  </button>
                )}
                <button
                  type="button"
                  className="progress-sheet-btn progress-sheet-btn-ghost"
                  data-action="pop-out-progress"
                  onClick={() => {
                    onClose();
                    setPopOutOpen(true);
                  }}
                >
                  Pop out ⤢
                </button>
              </div>
            </div>
            <div className="progress-sheet-body">
              <ProgressSheetPanels progress={progress} activeTab={activeTab} />
            </div>
          </div>
        </>
      )}

      <Modal
        open={popOutOpen}
        title={progress.title || "Mission progress"}
        subtitle={`Updated by ${progress.updated_by}`}
        wide
        onClose={() => setPopOutOpen(false)}
      >
        <div className="progress-modal-body">
          {progress.chart && <ProgressChartPanel chart={progress.chart} />}
          {(progress.ideas?.length ?? 0) > 0 && (
            <ProgressIdeasPanel ideas={progress.ideas!} />
          )}
          {(progress.learnings?.length ?? 0) > 0 && (
            <ProgressLearningsPanel learnings={progress.learnings!} />
          )}
          {(progress.splits?.length ?? 0) > 0 && (
            <ProgressSplitsPanel splits={progress.splits!} />
          )}
        </div>
      </Modal>
    </>
  );
});
