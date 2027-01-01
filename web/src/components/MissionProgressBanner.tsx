import {
  Fragment,
  memo,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type RefObject,
} from "react";
import type {
  BenchmarkSuite,
  IdeaStage,
  LineageNode,
  MissionProgress,
  ProgressGap,
  ProgressIdea,
  ProgressSplit,
  ProviderPlan,
  RoleRoutingConfig,
  RoleRoutingSource,
  SparklineConfig,
  WorkerRole,
} from "../api/types";
import {
  benchmarkActualPoints,
  benchmarkCompetitorLatestScore,
  benchmarkHasResults,
  benchmarkIsUnauditedHandcrafted,
  benchmarkLastTestedAt,
  benchmarkLatestOurScore,
  benchmarkOrigin,
  benchmarkOriginLabel,
  benchmarkOriginShortLabel,
  benchmarkOurDelta,
  benchmarkVsBestRival,
  buildProgressSheetTabs,
  buildUnifiedOverlayXAxis,
  collectCompetitorColumns,
  commonBenchmarkUnit,
  computeBenchmarkBounds,
  computeBenchmarkStandings,
  computeMultiBenchmarkBounds,
  computeSparklinePoints,
  filterBenchmarks,
  findBenchmarkGroup,
  formatChartValue,
  formatDeltaPoints,
  formatRelativeAge,
  formatShortDate,
  formatSignedDelta,
  ideaStageLabel,
  isIdeaClaimed,
  isIdeaRegressed,
  isSealedOnly,
  normalizeIdeaStage,
  resolveBenchmarkGroups,
  resolveBenchmarkSuites,
  resolveOpenGaps,
  resolveOriginGroups,
  resolveSealedSplits,
  rolesButtonLabel,
  shortBenchmarkLabel,
  toneClassSuffix,
  type ProgressTabId,
  type ResolvedBenchmarkGroup,
} from "../lib/progress";
import {
  fitText,
  labelStackHeight,
  pickBannerLayout,
  placeAxisLabels,
  placeCallouts,
  spreadLabels,
  textWidth,
  type BannerLayout,
  wrapText,
} from "../lib/textFit";
import { BriefTabContent, IdeaWriting, RoleChip, type WritingContext } from "./ProgressBriefTab";

export interface ProgressCrewRef {
  readonly id: string;
  readonly name: string;
  readonly role?: WorkerRole | undefined;
  readonly provider?: ProviderPlan | undefined;
  readonly model?: string | undefined;
  readonly state?: string | undefined;
}

interface BannerProps {
  readonly progress: MissionProgress | null;
  readonly hillclimbEnabled?: boolean | undefined;
  readonly captainName?: string | undefined;
  /** The roles the Captain works with; null while they have not been read. */
  readonly roleRouting?: RoleRoutingConfig | null | undefined;
  readonly roleRoutingSource?: RoleRoutingSource | null | undefined;
  readonly sheetOpen: boolean;
  readonly onToggleSheet: () => void;
  readonly onOpenRoleRouting?: (() => void) | undefined;
}

export function HillclimbIcon({
  size = 12,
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
      <path
        d="M2.2 12.2L6.2 8.2L9.1 10.6L13.8 4.6"
        stroke="currentColor"
        strokeWidth="1.65"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="M10.4 4.6H13.8V8"
        stroke="currentColor"
        strokeWidth="1.65"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

interface SheetProps {
  readonly progress: MissionProgress | null;
  readonly open: boolean;
  readonly onClose: () => void;
  readonly crew?: readonly ProgressCrewRef[];
  readonly roleRouting?: RoleRoutingConfig | null | undefined;
  readonly roleRoutingSource?: RoleRoutingSource | null | undefined;
  readonly sharedDir?: string | undefined;
  readonly resolveWorkspaceRawUrl?: ((relPath: string) => string) | undefined;
  readonly onSelectWorker?: ((workerId: string) => void) | undefined;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
  readonly onOpenRoleRouting?: (() => void) | undefined;
}

/** How many overlaid lines get a colour of their own; the ones after that repeat the colours, dashed. */
const SERIES_COLOR_COUNT = 8;
const seriesColor = (idx: number): string => `var(--bench-s${(idx % SERIES_COLOR_COUNT) + 1})`;
/** Rivals start at the second colour, as the first one is always ours. */
const rivalColor = (idx: number): string =>
  `var(--bench-s${(idx % (SERIES_COLOR_COUNT - 1)) + 2})`;

/** Width of an element in CSS pixels, kept up to date while it is on screen. */
function useElementWidth(initial: number): [(el: HTMLElement | null) => void, number] {
  const [el, setEl] = useState<HTMLElement | null>(null);
  const [width, setWidth] = useState(initial);
  useLayoutEffect(() => {
    if (!el) {
      return;
    }
    const measure = () => {
      const next = Math.round(el.clientWidth);
      if (next > 0) {
        setWidth(next);
      }
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [el]);
  return [setEl, width];
}

/** Width of a chart in CSS pixels, so its text is drawn at the size it is set in, however wide the sheet is. */
function useChartWidth(): [(el: HTMLElement | null) => void, number] {
  const [ref, width] = useElementWidth(560);
  return [ref, Math.max(300, width)];
}

/**
 * Marks the sides on which a sideways scroller has more, so its style can fade them out instead of cutting a word.
 *
 * `startAtEnd` opens it at its right end, for content that has its newest part there.
 */
function useScrollEdges(
  ref: RefObject<HTMLDivElement | null>,
  contentWidth: number | string,
  startAtEnd = false,
) {
  const [edges, setEdges] = useState("");
  const update = () => {
    const el = ref.current;
    if (!el) return;
    const hidden = el.scrollWidth - el.clientWidth;
    const more = hidden > 1;
    setEdges(
      `${more && el.scrollLeft > 1 ? " has-more-left" : ""}${more && el.scrollLeft < hidden - 1 ? " has-more-right" : ""}`,
    );
  };
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    if (startAtEnd) el.scrollLeft = el.scrollWidth;
    update();
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => observer.disconnect();
  }, [ref, contentWidth, startAtEnd]);
  return { edges, onScroll: update };
}

/** The most a slot takes, and what stands around its words and beside its value, as progress.css sets them. */
const SLOT_MAX = 340;
const SLOT_AROUND = { line: 23, stacked: 19 } as const;
const SLOT_GAP = 5;
const TREND_GAP = 12;

/** Measures the words of the banner, which are the same width in every layout, and picks the layout they fit in. */
function useBannerLayout(ref: RefObject<HTMLDivElement | null>, slotsKey: string): BannerLayout {
  const [layout, setLayout] = useState<BannerLayout>("line");
  useLayoutEffect(() => {
    const strip = ref.current;
    if (!strip) return;
    const slots = Array.from(strip.querySelectorAll<HTMLElement>(".progress-slot"));
    const measure = () => {
      // why: a room that is kept but not on screen has no width, and says nothing about the layout it needs
      if (strip.clientWidth === 0) return;
      const trendWidth = strip.querySelector<HTMLElement>(".progress-spark-wrap")?.offsetWidth;
      const trend = trendWidth ? trendWidth + TREND_GAP : 0;
      let line = 0;
      let stacked = 0;
      for (const slot of slots) {
        const widthOf = (part: string) =>
          slot.querySelector<HTMLElement>(`.progress-slot-${part}`)?.scrollWidth ?? 0;
        const mark =
          (slot.querySelector("svg, .progress-tone-dot")?.getBoundingClientRect().width ?? 0) +
          SLOT_GAP;
        const label = widthOf("label");
        const value = widthOf("value");
        const delta = widthOf("delta");
        const wide = Math.max(label, mark + value + (delta ? SLOT_GAP + delta : 0));
        const narrow = Math.max(label, mark + value, mark + delta);
        // why: a figure cut short on one line may still be whole on two
        line += wide > SLOT_MAX ? Number.POSITIVE_INFINITY : wide + SLOT_AROUND.line;
        stacked += Math.min(SLOT_MAX, narrow + SLOT_AROUND.stacked);
      }
      setLayout(pickBannerLayout({ line, stacked, trend }, strip.clientWidth));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(strip);
    // why: the words change width by themselves once, when the console's own font has loaded
    for (const slot of slots) observer.observe(slot);
    return () => observer.disconnect();
  }, [ref, slotsKey]);
  return layout;
}

/** Font sizes of the words in the drawings, as progress.css sets them. */
const AXIS_PX = 11.5;
const LABEL_PX = 12;
const CALLOUT_PX = 13;
/** Room for one label of a stack beside a plot. */
const LABEL_GAP = 15;
/** The widest name under a plot. */
const AXIS_NAME_WIDTH = 104;
/** From the edge of a plot to the words beside it: a gap, the dot and another gap. */
const LABEL_LEAD = 17;
const LABEL_TRAIL = 4;
/** Between the value of a label and the name after it. */
const LABEL_NAME_GAP = 6;

/** Room to the left of a plot for its widest tick, so a value like "2,000 tokens" is never cut. */
function axisGutter(ticks: readonly number[], unit: string | null | undefined): number {
  const widest = Math.max(0, ...ticks.map((t) => textWidth(formatChartValue(t, unit), AXIS_PX)));
  return Math.max(44, Math.ceil(widest) + 12);
}

/** Room to the right of a plot for its labels: all they need, as long as the plot keeps most of the width. */
function labelGutter(
  labels: readonly { readonly value: string; readonly name: string | null }[],
  chartWidth: number,
): number {
  const widest = Math.max(
    0,
    ...labels.map(
      (l) =>
        textWidth(l.value, LABEL_PX) +
        (l.name === null ? 0 : LABEL_NAME_GAP + textWidth(l.name, LABEL_PX)),
    ),
  );
  return Math.min(Math.round(chartWidth * 0.4), Math.ceil(widest) + LABEL_LEAD + LABEL_TRAIL);
}

/** As much of a name as fits after its value in a gutter `gutter` wide. */
function fitLabelName(name: string, value: string, gutter: number): string {
  return fitText(
    name,
    LABEL_PX,
    gutter - LABEL_LEAD - LABEL_TRAIL - LABEL_NAME_GAP - textWidth(value, LABEL_PX),
  );
}

/** The names under a plot, thinned out so that they never touch. */
function PlotAxisLabels({
  names,
  xs,
  y,
}: {
  readonly names: readonly string[];
  readonly xs: readonly number[];
  readonly y: number;
}) {
  return placeAxisLabels(names, xs, AXIS_PX, AXIS_NAME_WIDTH).map((lbl) => (
    <text
      key={lbl.idx}
      x={lbl.x}
      y={y}
      textAnchor={lbl.anchor}
      className="progress-chart-axis"
    >
      {lbl.text}
      {lbl.text !== names[lbl.idx] && <title>{names[lbl.idx]}</title>}
    </text>
  ));
}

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
  hillclimbEnabled = false,
  captainName,
  roleRouting,
  roleRoutingSource,
  sheetOpen,
  onToggleSheet,
  onOpenRoleRouting,
}: BannerProps) {
  const slots = progress?.slots?.slice(0, 4) ?? [];
  const trendKey = progress?.sparkline ? `${progress.sparkline.kind}${progress.sparkline.total ?? ""}` : "";
  const slotsKey = [trendKey, ...slots.map((s) => `${s.label}|${s.value}|${s.delta ?? ""}`)].join("\n");
  const stripRef = useRef<HTMLDivElement | null>(null);
  const layout = useBannerLayout(stripRef, slotsKey);
  const strip = useScrollEdges(stripRef, `${slotsKey}|${layout}`);
  if (!progress || !progress.slots || progress.slots.length === 0) {
    if (!hillclimbEnabled) {
      return null;
    }
    return (
      <div
        className="progress-banner progress-banner-empty"
        role="region"
        aria-label="Hillclimb mode active"
        data-hillclimb-empty-banner="1"
      >
        <div className="progress-banner-left">
          <span className="hc-banner-pill">
            <HillclimbIcon size={11} />
            <span>Hillclimb active</span>
          </span>
          <span className="hc-banner-hint">
            Benchmarks, ideas and learnings appear here once {captainName || "this Captain"} reports
            them.
          </span>
        </div>
        <div className="progress-banner-right">
          {onOpenRoleRouting && (
            <button
              type="button"
              className="sheet-routing-link"
              data-action="open-role-routing-from-empty-banner"
              onClick={onOpenRoleRouting}
            >
              <span>{rolesButtonLabel(roleRouting, roleRoutingSource)}</span>
              <span aria-hidden="true">↗</span>
            </button>
          )}
        </div>
      </div>
    );
  }

  return (
    <div
      className="progress-banner"
      role="region"
      aria-label={progress.title || "Mission progress"}
    >
      <div
        className={`progress-banner-left${strip.edges}`}
        ref={stripRef}
        // why: the strip has no scrollbar, so the keyboard and a plain mouse wheel have to be able to move it
        tabIndex={strip.edges ? 0 : undefined}
        onScroll={strip.onScroll}
        onWheel={(e) => {
          if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) {
            e.currentTarget.scrollLeft += e.deltaY;
          }
        }}
      >
        {progress.sparkline && (
          <div className={`progress-spark-wrap ${layout === "tight" ? "is-out" : ""}`}>
            <BannerSparkline config={progress.sparkline} />
          </div>
        )}
        <div
          className={`progress-slots ${layout === "line" ? "" : "progress-slots-stacked"}`}
        >
          {slots.map((slot, idx) => {
            const tone = toneClassSuffix(slot.tone);
            return (
              <div
                className="progress-slot"
                key={`${slot.label}-${idx}`}
                title={[slot.label, slot.value, slot.delta].filter(Boolean).join("\n")}
              >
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
      m.set(s.id, seriesColor(idx));
    });
    return m;
  }, [openSuites]);

  const dashedIds = useMemo(
    () => new Set(openSuites.slice(SERIES_COLOR_COUNT).map((s) => s.id)),
    [openSuites],
  );

  const activeSuites = useMemo(
    () => openSuites.filter((s) => checkedIds.has(s.id)),
    [openSuites, checkedIds],
  );

  const [chartRef, width] = useChartWidth();
  // why: on a narrow chart the list beside it names the lines, and the plot keeps the room
  const namesFit = width >= 600;
  const padT = 14;
  const padB = 26;
  // why: a chart with more labels than its height has rows for grows, instead of pushing them out of the picture
  const plotH = Math.max(196, labelStackHeight(activeSuites.length, LABEL_GAP));
  const height = padT + plotH + padB;

  const xLabels = useMemo(() => buildUnifiedOverlayXAxis(activeSuites), [activeSuites]);
  const bounds = useMemo(
    () => computeMultiBenchmarkBounds(activeSuites, false),
    [activeSuites],
  );
  const sharesUnit = (list: readonly BenchmarkSuite[]) =>
    list.every((s) => (s.unit ?? "") === (list[0]?.unit ?? ""));
  const commonUnit = sharesUnit(activeSuites) ? (activeSuites[0]?.unit ?? "") : "";
  const padL = axisGutter(bounds.ticks, commonUnit);
  const padR = labelGutter(
    activeSuites.map((s) => ({
      value: formatChartValue(benchmarkLatestOurScore(s) ?? 0, s.unit),
      name: namesFit ? shortBenchmarkLabel(s.name, 200) : null,
    })),
    width,
  );
  const plotW = width - padL - padR;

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

  // Newest observation timestamp across overlaid suites so stale series fade slightly
  const freshestTs = useMemo(() => {
    let maxTs = 0;
    for (const s of activeSuites) {
      const ts = benchmarkLastTestedAt(s);
      if (ts != null && ts > maxTs) maxTs = ts;
    }
    return maxTs;
  }, [activeSuites]);
  const lastAxisLabel = xLabels.length > 0 ? xLabels[xLabels.length - 1] : null;

  // End-of-line short labels on the right gutter with anti-overlap spacing
  const endLabels = useMemo(() => {
    const raw = activeSuites
      .map((s) => {
        const actual = benchmarkActualPoints(s);
        const last = actual[actual.length - 1];
        if (!last) return null;
        const ts = benchmarkLastTestedAt(s);
        const isStale =
          (freshestTs > 0 && ts != null && freshestTs - ts > 86_400) ||
          (lastAxisLabel !== null && xLabels.length >= 3 && last.label !== lastAxisLabel);
        return {
          id: s.id,
          name: s.name,
          value: formatChartValue(last.value, s.unit),
          rawY: yFor(last.value),
          color: colorById.get(s.id) ?? seriesColor(0),
          isStale,
        };
      })
      .filter((x): x is NonNullable<typeof x> => x !== null)
      .sort((a, b) => a.rawY - b.rawY);

    const ys = spreadLabels(raw.map((l) => l.rawY), LABEL_GAP, padT, padT + plotH);
    return raw.map((item, idx) => ({ ...item, y: ys[idx]! }));
  }, [activeSuites, bounds, colorById, freshestTs, lastAxisLabel, xLabels.length, padT, plotH]);

  const hoveredSuite = hoveredId ? openSuites.find((s) => s.id === hoveredId) ?? null : null;
  const hoveredHud = useMemo(() => {
    if (!hoveredSuite) return null;
    const score = benchmarkLatestOurScore(hoveredSuite);
    const delta = benchmarkOurDelta(hoveredSuite);
    const standings = computeBenchmarkStandings(hoveredSuite, ourLabel);
    const ours = standings.find((r) => r.isOurs);
    const rival = standings.find((r) => !r.isOurs);
    const testedTs = benchmarkLastTestedAt(hoveredSuite);
    const parts: string[] = [hoveredSuite.name];
    if (score !== null) {
      parts.push(formatChartValue(score, hoveredSuite.unit));
    }
    if (delta !== null && Math.abs(delta) > 0.01) {
      parts.push(`(${formatDeltaPoints(delta, hoveredSuite.unit)})`);
    }
    if (ours) {
      parts.push(`#${ours.rank}/${standings.length}`);
    }
    if (rival && score !== null) {
      const gap = Number((score - rival.score).toFixed(1));
      parts.push(
        `vs ${rival.name} ${formatChartValue(rival.score, hoveredSuite.unit)} (${formatDeltaPoints(gap, hoveredSuite.unit)})`,
      );
    }
    if (testedTs != null) {
      parts.push(`tested ${formatRelativeAge(testedTs)}`);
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
        </div>
        <p className="bench-hud-readout">
          {hoveredHud ??
            (sharesUnit(openSuites)
              ? "Select a benchmark to compare it with its rivals."
              : "Only benchmarks with the same unit are drawn together. Select one to compare it with its rivals.")}
        </p>

        {activeSuites.length === 0 ? (
          <div className="bench-empty-box">
            Tick one or more benchmarks in the list to draw them here.
          </div>
        ) : (
          <div className="progress-chart-wrap" ref={chartRef}>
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
                      x={padL - 8}
                      y={y + 4}
                      textAnchor="end"
                      className="progress-chart-axis"
                    >
                      {formatChartValue(t, commonUnit)}
                    </text>
                  </g>
                );
              })}

              {activeSuites.map((suite) => {
                const color = colorById.get(suite.id) ?? seriesColor(0);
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
                        strokeWidth={focused ? 2.8 : 2}
                        strokeDasharray={dashedIds.has(suite.id) ? "5 4" : undefined}
                        strokeLinecap="round"
                        strokeLinejoin="round"
                      />
                    )}
                    {coords.map((c, idx) => (
                      <circle
                        key={`${suite.id}-${idx}`}
                        cx={c.x}
                        cy={c.y}
                        r={focused ? 4.5 : idx === coords.length - 1 ? 4 : 2.5}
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
                  <g
                    key={`end-${lbl.id}`}
                    opacity={dimmed ? 0.25 : lbl.isStale ? 0.7 : 1}
                    className="bench-end-lbl"
                    onMouseEnter={() => setHoveredId(lbl.id)}
                    onMouseLeave={() => setHoveredId(null)}
                    onClick={() => onSoloSuite(lbl.id)}
                  >
                    <circle cx={width - padR + LABEL_LEAD - 7} cy={lbl.y - 1} r="3" fill={lbl.color} />
                    <text
                      x={width - padR + LABEL_LEAD}
                      y={lbl.y + 3}
                      textAnchor="start"
                      className={`bench-end-text ${hoveredId === lbl.id ? "is-focused" : ""}`}
                    >
                      <tspan className="bench-end-value">{lbl.value}</tspan>
                      {namesFit && (
                        <tspan dx={LABEL_NAME_GAP}>
                          {fitLabelName(shortBenchmarkLabel(lbl.name, 200), lbl.value, padR)}
                        </tspan>
                      )}
                      <title>{lbl.name}</title>
                    </text>
                  </g>
                );
              })}

              <PlotAxisLabels
                names={xLabels}
                xs={xLabels.map((lbl) => xForLabel(lbl, 0, 1))}
                y={height - 5}
              />
            </svg>
          </div>
        )}
      </section>

      <section className="progress-panel bench-side-panel" aria-label="Overlaid benchmarks">
        <div className="progress-panel-head">
          <h3 className="progress-panel-title">
            Benchmarks shown ({activeSuites.length} of {openSuites.length})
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
            const color = colorById.get(s.id) ?? seriesColor(0);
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
                <label className="bench-series-check" title="Show on the chart">
                  <input
                    type="checkbox"
                    aria-label={`Show ${s.name} on the chart`}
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
                  title="Compare with rivals"
                  onClick={() => onSoloSuite(s.id)}
                >
                  {s.name}
                </button>
                <span className="bench-series-nums">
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

  const [chartRef, width] = useChartWidth();
  const height = 236;
  const padL = axisGutter(bounds.ticks, suite.unit);
  const padT = 18;
  const padB = 26;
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

  // why: rivals with one fixed score are named beside the plot, where no line of ours can cross the words
  const shownRivals = useMemo(() => fixedRivals.slice(0, 6), [fixedRivals]);
  const lastPoint = ourPoints[ourPoints.length - 1];
  // why: among the lines of rivals there may be no free spot above our last point, but there is always one beside it
  const lastBeside = shownRivals.length === 0 && multiPointRivals.length > 0 && ourPoints.length > 1;
  const besideWidth =
    lastBeside && lastPoint
      ? Math.ceil(textWidth(`${formatChartValue(lastPoint.value, suite.unit)} ↑`, CALLOUT_PX))
      : 0;
  const padR =
    shownRivals.length > 0
      ? labelGutter(
          shownRivals.map((c) => ({ value: formatChartValue(c.score!, suite.unit), name: c.name })),
          width,
        )
      : 20 + besideWidth;
  const plotW = width - padL - padR;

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
    const raw = shownRivals
      .map((c, idx) => ({
        comp: c,
        lineY: yFor(c.score!),
        color: rivalColor(idx),
      }))
      .sort((a, b) => a.lineY - b.lineY);
    const ys = spreadLabels(raw.map((l) => l.lineY), LABEL_GAP, padT, padT + plotH);
    return raw.map((item, idx) => ({ ...item, labelY: ys[idx]! }));
  }, [shownRivals, bounds, padT, plotH]);

  const lastActualPoint = lastActual ? ourPoints[lastActual.idx] : undefined;
  const lastProjected = projectedCoords[projectedCoords.length - 1];
  const lastProjectedPoint = lastProjected ? ourPoints[lastProjected.idx] : undefined;
  const calloutTexts = [
    ...(lastActual && lastActualPoint
      ? [
          {
            at: lastActual,
            text: formatChartValue(lastActualPoint.value, suite.unit),
            className: "progress-chart-callout",
          },
        ]
      : []),
    ...(lastProjected && lastProjectedPoint
      ? [
          {
            at: lastProjected,
            text: `${formatChartValue(lastProjectedPoint.value, suite.unit)} ↑`,
            className: "progress-chart-callout-projected",
          },
        ]
      : []),
  ];
  const inPlot = lastBeside ? calloutTexts.slice(0, -1) : calloutTexts;
  const callouts = [
    ...placeCallouts(
      inPlot.map((c) => ({
        x: c.at.x,
        y: Math.max(CALLOUT_PX, c.at.y - 8),
        width: textWidth(c.text, CALLOUT_PX),
      })),
      padL + 2,
      width - padR - 2,
      CALLOUT_PX + 4,
    ).map((placed, idx) => ({ ...inPlot[idx]!, x: placed.x, y: placed.y, anchor: "middle" as const })),
    ...calloutTexts
      .slice(inPlot.length)
      .map((c) => ({ ...c, x: c.at.x + 9, y: c.at.y + 4, anchor: "start" as const })),
  ];
  const ourStanding = standings.find((s) => s.isOurs);
  const runnerUp = standings.find((s) => !s.isOurs);
  const leadLabel =
    ourStanding && runnerUp
      ? `${formatDeltaPoints(
          Number((ourStanding.score - runnerUp.score).toFixed(1)),
          suite.unit,
        )} vs ${runnerUp.name}`
      : "";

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
                ← All in this group
              </button>
            )}
            <h3 className="progress-panel-title">
              {suite.name}
            </h3>
            <span className={`bench-split-tag ${splitToneClass(suite.split)}`}>
              {splitLabel(suite.split)}
            </span>
          </div>
        </div>

        {suite.subtitle && <p className="bench-hud-readout">{suite.subtitle}</p>}
        {!canReturnToOverlay && siblingSuites.length > 1 && (
          <div className="bench-cat-pills" role="group" aria-label="Benchmarks in this group">
            {siblingSuites.map((s) => (
              <button
                key={s.id}
                type="button"
                aria-pressed={s.id === suite.id}
                className={`bench-cat-pill ${s.id === suite.id ? "active" : ""}`}
                onClick={() => onSelectSibling(s.id)}
              >
                {shortBenchmarkLabel(s.name)}
              </button>
            ))}
          </div>
        )}

        {!benchmarkHasResults(suite) ? (
          <div className="bench-empty-box">
            This benchmark has not been run yet. Its scores will be drawn here once it has.
          </div>
        ) : (
          <div className="progress-chart-wrap" ref={chartRef}>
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
                      x={padL - 8}
                      y={y + 4}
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
                    opacity="0.75"
                  />
                  <circle cx={width - padR + LABEL_LEAD - 7} cy={b.labelY - 1} r="3" fill={b.color} />
                  <text
                    x={width - padR + LABEL_LEAD}
                    y={b.labelY + 3}
                    textAnchor="start"
                    className="bench-end-text"
                  >
                    <tspan className="bench-end-value">
                      {formatChartValue(b.comp.score!, suite.unit)}
                    </tspan>
                    <tspan dx={LABEL_NAME_GAP}>
                      {fitLabelName(b.comp.name, formatChartValue(b.comp.score!, suite.unit), padR)}
                    </tspan>
                    <title>{b.comp.name}</title>
                  </text>
                </g>
              ))}

              {multiPointRivals.map((rival, rIdx) => {
                const pts = rival.points ?? [];
                const color = rivalColor(rIdx);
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
                      strokeWidth="2"
                      strokeDasharray={rIdx % 2 === 1 ? "5 4" : undefined}
                    />
                    {pts.map((pt, i) => (
                      <circle
                        key={`${rival.id}-${i}`}
                        cx={xForLabel(pt.label, i, pts.length)}
                        cy={yFor(pt.value)}
                        r="3"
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
                    r={isLatest ? 4.5 : 3}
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

              {callouts.map((c) => (
                <text
                  key={c.className}
                  x={c.x}
                  y={c.y}
                  textAnchor={c.anchor}
                  className={`${c.className} bench-svg-halo`}
                >
                  {c.text}
                </text>
              ))}

              <PlotAxisLabels
                names={xLabels}
                xs={xLabels.map((_, idx) => xForIdx(idx, xLabels.length))}
                y={height - 5}
              />
            </svg>
          </div>
        )}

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
                  style={{ background: rivalColor(i) }}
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
          {leadLabel && <span className="progress-panel-sub">{leadLabel}</span>}
        </div>
        {standings.length === 0 ? (
          <p className="bench-empty-copy">No scores recorded yet.</p>
        ) : (
          <div className="bench-standings-list">
            {standings.map((row) => (
              <div
                key={row.id}
                className={`bench-stand-row ${row.isOurs ? "bench-stand-row-ours" : ""}`}
                title={row.note || undefined}
              >
                <span className="bench-stand-left">
                  <span className="bench-stand-rank">#{row.rank}</span>
                  <span className="bench-stand-name">{row.name}</span>
                </span>
                <span className="bench-stand-right">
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
                      {formatDeltaPoints(row.deltaVsStart, suite.unit)} since start
                    </span>
                  ) : !row.isOurs && Math.abs(row.gapToBest) > 0.01 ? (
                    <span className="bench-stand-gap">
                      {formatDeltaPoints(row.gapToBest, suite.unit)} vs best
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

/** Brings the row a link from another tab points at into view. */
function scrollRowIntoView(root: HTMLElement | null, key: string, id: string): void {
  Array.from(root?.querySelectorAll<HTMLElement>("tr") ?? [])
    .find((row) => row.dataset[key] === id)
    ?.scrollIntoView({ block: "center" });
}

/** Popup modal that opens a single benchmark's timeline vs rivals from Table [Graph] button. */
function BenchmarkGraphModal({
  suite,
  ourLabel,
  onClose,
}: {
  readonly suite: BenchmarkSuite;
  readonly ourLabel: string;
  readonly onClose: () => void;
}) {
  // Capture-phase Escape handler so Escape closes ONLY this graph popup, not the whole sheet.
  useEffect(() => {
    function onKeyCapture(e: KeyboardEvent) {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        onClose();
      }
    }
    window.addEventListener("keydown", onKeyCapture, true);
    return () => window.removeEventListener("keydown", onKeyCapture, true);
  }, [onClose]);

  const origin = benchmarkOrigin(suite);
  const lastTested = benchmarkLastTestedAt(suite);

  return (
    <div
      className="bench-graph-modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={`${suite.name} timeline graph`}
      data-bench-graph-modal
      onClick={onClose}
    >
      <div className="bench-graph-modal-card" onClick={(e) => e.stopPropagation()}>
        <div className="bench-graph-modal-head">
          <div className="bench-head-inline">
            <span className="bench-graph-modal-title">{suite.name}</span>
            <span className={`bench-origin-tag origin-${origin}`}>
              {benchmarkOriginLabel(origin)}
            </span>
            {suite.provenance?.sample_size && (
              <span className="bench-prov-chip">{suite.provenance.sample_size}</span>
            )}
            {lastTested != null && (
              <span className="progress-panel-sub">
                Tested {formatRelativeAge(lastTested)}
              </span>
            )}
          </div>
          <button
            type="button"
            className="bench-graph-modal-close"
            data-action="close-bench-graph-modal"
            aria-label="Close graph popup"
            onClick={onClose}
          >
            ×
          </button>
        </div>

        <div className="bench-graph-modal-body">
          <SoloBenchmarkGraphView
            suite={suite}
            ourLabel={ourLabel}
            siblingSuites={[]}
            canReturnToOverlay={false}
            onReturnToOverlay={onClose}
            onSelectSibling={() => {}}
          />
          {suite.provenance?.how_made && (
            <div className="bench-graph-modal-note">
              <strong>How it was made:</strong> {suite.provenance.how_made}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

/** High-density grouped comparison table with Skill/Origin grouping, expandable provenance & [Graph] popup. */
function BenchmarkTableView({
  groups,
  skillGroups,
  groupBy,
  ourLabel,
  crew,
  ideas,
  gaps,
  expandedSuiteId,
  onToggleExpandSuite,
  onOpenGraphPopup,
  onSelectWorker,
  onOpenWorkspaceFile,
  onJumpToIdea,
}: {
  readonly groups: readonly ResolvedBenchmarkGroup[];
  readonly skillGroups: readonly ResolvedBenchmarkGroup[];
  readonly groupBy: "skill" | "origin";
  readonly ourLabel: string;
  readonly crew: readonly ProgressCrewRef[];
  readonly ideas: readonly ProgressIdea[];
  readonly gaps: readonly ProgressGap[];
  readonly expandedSuiteId: string | null;
  readonly onToggleExpandSuite: (suiteId: string) => void;
  readonly onOpenGraphPopup: (suiteId: string) => void;
  readonly onSelectWorker?: ((workerId: string) => void) | undefined;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
  readonly onJumpToIdea?: ((ideaId: string) => void) | undefined;
}) {
  const [showAllRivals, setShowAllRivals] = useState(false);
  const allSuites = useMemo(() => groups.flatMap((g) => g.suites), [groups]);
  const allRivals = useMemo(() => collectCompetitorColumns(allSuites), [allSuites]);
  const visibleRivals = showAllRivals ? allRivals : allRivals.slice(0, 2);
  const hasMoreRivals = allRivals.length > 2;
  const colSpan = 8 + visibleRivals.length;
  const stripRef = useRef<HTMLDivElement | null>(null);
  const strip = useScrollEdges(stripRef, `${groupBy}|${visibleRivals.length}|${allSuites.length}`);

  const crewById = useMemo(() => {
    const m = new Map<string, ProgressCrewRef>();
    for (const c of crew) m.set(c.id, c);
    return m;
  }, [crew]);

  return (
    <section className="progress-panel bench-table-panel" aria-label="Benchmarks comparison table">
      <div className="progress-panel-head">
        <div className="bench-head-inline">
          <h3 className="progress-panel-title">
            {allSuites.length} benchmark{allSuites.length === 1 ? "" : "s"} · {groups.length}{" "}
            {groupBy === "origin" ? "origin" : "group"}
            {groups.length === 1 ? "" : "s"}
          </h3>
          <span className="progress-panel-sub">
            Select a row to see how it was made, who ran it and when.
          </span>
        </div>
        {hasMoreRivals && (
          <button
            type="button"
            className="bench-rivals-toggle"
            onClick={() => setShowAllRivals((v) => !v)}
          >
            {showAllRivals ? "Show the top 2 rivals" : `Show all ${allRivals.length} rivals`}
          </button>
        )}
      </div>

      <div
        className={`bench-table-scroll bench-table-wide${strip.edges}`}
        ref={stripRef}
        onScroll={strip.onScroll}
      >
        <table className="bench-table">
          <thead>
            <tr>
              <th className="bench-sticky-col">Benchmark</th>
              <th>Split</th>
              <th className="num">{ourLabel}</th>
              <th className="num" title="Change from first measured point to latest">
                Since start
              </th>
              <th className="num" title="Margin against the strongest rival on this benchmark">
                vs best
              </th>
              {visibleRivals.map((r) => (
                <th
                  className="num"
                  key={r.id}
                  style={{ minWidth: `${Math.min(14, Math.ceil(r.name.length / 2) + 3)}ch` }}
                >
                  {r.name}
                </th>
              ))}
              <th className="num">Rank</th>
              <th className="num">Tested</th>
              <th className="num col-bench-act">Trend</th>
            </tr>
          </thead>
          <tbody>
            {groups.map((grp) => (
              <GroupTableSection
                key={grp.id}
                group={grp}
                skillGroups={skillGroups}
                groupBy={groupBy}
                ourLabel={ourLabel}
                visibleRivals={visibleRivals}
                colSpan={colSpan}
                showGroupHeader={groups.length > 1 || groupBy === "origin"}
                expandedSuiteId={expandedSuiteId}
                crewById={crewById}
                ideas={ideas}
                gaps={gaps}
                onToggleExpandSuite={onToggleExpandSuite}
                onOpenGraphPopup={onOpenGraphPopup}
                onSelectWorker={onSelectWorker}
                onOpenWorkspaceFile={onOpenWorkspaceFile}
                onJumpToIdea={onJumpToIdea}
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
  skillGroups,
  groupBy,
  ourLabel,
  visibleRivals,
  colSpan,
  showGroupHeader,
  expandedSuiteId,
  crewById,
  ideas,
  gaps,
  onToggleExpandSuite,
  onOpenGraphPopup,
  onSelectWorker,
  onOpenWorkspaceFile,
  onJumpToIdea,
}: {
  readonly group: ResolvedBenchmarkGroup;
  readonly skillGroups: readonly ResolvedBenchmarkGroup[];
  readonly groupBy: "skill" | "origin";
  readonly ourLabel: string;
  readonly visibleRivals: readonly { readonly id: string; readonly name: string }[];
  readonly colSpan: number;
  readonly showGroupHeader: boolean;
  readonly expandedSuiteId: string | null;
  readonly crewById: ReadonlyMap<string, ProgressCrewRef>;
  readonly ideas: readonly ProgressIdea[];
  readonly gaps: readonly ProgressGap[];
  readonly onToggleExpandSuite: (suiteId: string) => void;
  readonly onOpenGraphPopup: (suiteId: string) => void;
  readonly onSelectWorker?: ((workerId: string) => void) | undefined;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
  readonly onJumpToIdea?: ((ideaId: string) => void) | undefined;
}) {
  return (
    <>
      {showGroupHeader && (
        <tr className="bench-group-divider-row">
          <td colSpan={colSpan}>
            <div className="bench-group-divider-text">
              <span className="bench-group-divider-name">{group.name}</span>
              <span className="bench-group-divider-count">{group.suites.length}</span>
              {group.metricNote && (
                <span className="bench-group-divider-note">{group.metricNote}</span>
              )}
            </div>
          </td>
        </tr>
      )}
      {group.suites.map((suite) => {
        const isSealed = suite.split === "sealed";
        const origin = benchmarkOrigin(suite);
        const unaudited = benchmarkIsUnauditedHandcrafted(suite);
        const expanded = expandedSuiteId === suite.id;
        const ourScore = benchmarkLatestOurScore(suite);
        const delta = benchmarkOurDelta(suite);
        const vsBest = benchmarkVsBestRival(suite);
        const lastTestedTs = benchmarkLastTestedAt(suite);
        const lastPt = benchmarkActualPoints(suite).at(-1);
        const standings = computeBenchmarkStandings(suite, ourLabel);
        const ourStanding = standings.find((s) => s.isOurs);
        const compMap = new Map<string, number>();
        for (const c of suite.competitors ?? []) {
          const v = benchmarkCompetitorLatestScore(c);
          if (v !== null) compMap.set(c.id, v);
        }
        const higher = suite.higher_is_better !== false;
        const deltaGood = delta != null && (higher ? delta >= 0 : delta <= 0);
        const prov = suite.provenance;
        const makerCrew = prov?.made_by_worker_id
          ? crewById.get(prov.made_by_worker_id)
          : undefined;
        const linkedIdeas = ideas.filter((i) =>
          (i.target_benchmark_ids ?? []).includes(suite.id),
        );
        const linkedGaps = gaps.filter((g) =>
          (g.target_benchmark_ids ?? []).includes(suite.id),
        );

        return (
          <Fragment key={suite.id}>
            <tr
              className={`${isSealed ? "bench-row-sealed" : "bench-row-clickable"} ${expanded ? "is-expanded" : ""}`}
              data-bench-row={suite.id}
              onClick={() => onToggleExpandSuite(suite.id)}
            >
              <td className="bench-sticky-col">
                <div className="bench-cell-inline">
                  <span className="bench-expand-caret" aria-hidden="true">
                    {expanded ? "▾" : "▸"}
                  </span>
                  {isSealed && <LockIcon size={12} className="progress-lock-icon" />}
                  <button
                    type="button"
                    className="bench-cell-name-text"
                    aria-expanded={expanded}
                    onClick={(e) => {
                      e.stopPropagation();
                      onToggleExpandSuite(suite.id);
                    }}
                  >
                    {suite.name}
                  </button>
                </div>
                <div className="bench-cell-tags">
                  {groupBy === "skill" && origin !== "unknown" && (
                    <span className={`bench-origin-tag origin-${origin}`}>
                      {benchmarkOriginShortLabel(origin)}
                    </span>
                  )}
                  {groupBy === "origin" && suite.category && (
                    <span className="bench-cell-metric">
                      {findBenchmarkGroup(skillGroups, suite.category)?.name ?? suite.category}
                    </span>
                  )}
                  {unaudited && (
                    <span
                      className="bench-unaudited-pill"
                      title="The crew wrote this benchmark, and nobody independent has checked it yet"
                    >
                      Unaudited
                    </span>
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
                {isSealed || delta === null || suite.x_axis_kind === "scale"
                  ? "—"
                  : formatDeltaPoints(delta, suite.unit)}
              </td>
              <td
                className={`num ${
                  vsBest == null
                    ? "bench-delta-muted"
                    : vsBest.isGood
                      ? "bench-delta-ok"
                      : "bench-delta-bad"
                }`}
                title={vsBest ? `vs ${vsBest.rivalName}` : undefined}
              >
                {isSealed || vsBest === null
                  ? "—"
                  : formatDeltaPoints(vsBest.gap, suite.unit)}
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
              <td
                className="num bench-tested-cell"
                title={
                  lastPt
                    ? `Latest run: ${lastPt.label}${lastPt.run_by ? ` by ${lastPt.run_by}` : ""}`
                    : undefined
                }
              >
                {isSealed
                  ? "—"
                  : lastTestedTs != null
                    ? formatRelativeAge(lastTestedTs)
                    : (lastPt?.label ?? "—")}
              </td>
              <td className="num col-bench-act" onClick={(e) => e.stopPropagation()}>
                {!isSealed && (suite.our_points?.length ?? 0) > 0 ? (
                  <button
                    type="button"
                    className="bench-graph-btn"
                    data-action="open-bench-graph-popup"
                    data-bench-id={suite.id}
                    title={`Open ${suite.name} timeline vs rivals`}
                    onClick={() => onOpenGraphPopup(suite.id)}
                  >
                    Graph
                  </button>
                ) : (
                  <span className="bench-delta-muted">—</span>
                )}
              </td>
            </tr>
            {expanded && (
              <tr className="bench-prov-tr" data-bench-provenance={suite.id}>
                <td colSpan={colSpan}>
                  <div className="bench-prov-card">
                    <div className="bench-prov-top">
                      <div className="bench-head-inline">
                        <span className={`bench-origin-tag origin-${origin}`}>
                          {benchmarkOriginLabel(origin)}
                        </span>
                        {suite.metric && (
                          <span className="bench-prov-chip">
                            {suite.metric} ({higher ? "higher ↑" : "lower ↓"})
                          </span>
                        )}
                        {prov?.sample_size && (
                          <span className="bench-prov-chip">{prov.sample_size}</span>
                        )}
                        {prov?.looks_budget != null && (
                          <span className="bench-prov-chip">
                            {prov.looks_used ?? 0} of {prov.looks_budget} looks used
                          </span>
                        )}
                        {unaudited && (
                          <span className="bench-unaudited-banner">
                            Not independently audited: the crew wrote this benchmark itself
                          </span>
                        )}
                      </div>
                      {!isSealed && (suite.our_points?.length ?? 0) > 0 && (
                        <button
                          type="button"
                          className="bench-graph-btn"
                          onClick={() => onOpenGraphPopup(suite.id)}
                        >
                          Open the graph
                        </button>
                      )}
                    </div>

                    <div className="bench-prov-grid">
                      <div className="bench-prov-item">
                        <span className="bench-prov-lbl">How it was made</span>
                        <span className="bench-prov-val">
                          {prov?.how_made ||
                            suite.subtitle ||
                            (isSealed
                              ? "Sealed. How it was made stays hidden until the single final run."
                              : "No methodology note recorded yet.")}
                        </span>
                      </div>

                      <div className="bench-prov-item">
                        <span className="bench-prov-lbl">Who and source</span>
                        <span className="bench-prov-val">
                          {prov?.source_name &&
                            (prov.source_url ? (
                              <a
                                href={prov.source_url}
                                target="_blank"
                                rel="noreferrer"
                                className="bench-prov-link"
                              >
                                {prov.source_name} ↗
                              </a>
                            ) : (
                              <span>{prov.source_name}</span>
                            ))}
                          {prov?.source_name && prov?.made_by && " · "}
                          {prov?.made_by && (
                            <span>
                              Built by{" "}
                              {makerCrew && onSelectWorker ? (
                                <button
                                  type="button"
                                  className="bench-prov-link-btn"
                                  onClick={() => onSelectWorker(makerCrew.id)}
                                >
                                  {makerCrew.name}
                                </button>
                              ) : (
                                <strong>{prov.made_by}</strong>
                              )}
                            </span>
                          )}
                          {prov?.audited_by && (
                            <span>
                              {prov.source_name || prov.made_by ? " · " : ""}
                              Audited by <strong>{prov.audited_by}</strong>
                            </span>
                          )}
                          {!prov?.source_name && !prov?.made_by && !prov?.audited_by && (
                            <span className="bench-delta-muted">Author &amp; source not recorded</span>
                          )}
                        </span>
                      </div>

                      <div className="bench-prov-item">
                        <span className="bench-prov-lbl">When tested</span>
                        <span className="bench-prov-val">
                          {lastTestedTs != null
                            ? `Last run ${formatRelativeAge(lastTestedTs)} (${formatShortDate(lastTestedTs)})`
                            : lastPt
                              ? `Latest checkpoint: ${lastPt.label}`
                              : "Not run yet"}
                          {lastPt?.run_by ? ` by ${lastPt.run_by}` : ""}
                          {prov?.created_at ? ` · Created ${formatShortDate(prov.created_at)}` : ""}
                        </span>
                      </div>

                      <div className="bench-prov-item">
                        <span className="bench-prov-lbl">Trust and links</span>
                        <span className="bench-prov-val bench-prov-links-row">
                          <span className={`bench-split-tag ${splitToneClass(suite.split)}`}>
                            {splitLabel(suite.split)}
                          </span>
                          {prov?.checksum && (
                            <span className="bench-prov-chip" title={prov.checksum}>
                              sha {prov.checksum.slice(0, 10)}
                            </span>
                          )}
                          {prov?.file_path && onOpenWorkspaceFile && (
                            <button
                              type="button"
                              className="bench-prov-link-btn"
                              onClick={() => onOpenWorkspaceFile(prov.file_path!)}
                            >
                              {prov.file_path}
                            </button>
                          )}
                          {linkedIdeas.map((idea) => (
                            <button
                              key={idea.id}
                              type="button"
                              className="bench-prov-xref"
                              onClick={() => onJumpToIdea?.(idea.id)}
                            >
                              Idea: {idea.title}
                            </button>
                          ))}
                          {linkedGaps.map((gap) => (
                            <span key={gap.id} className="bench-prov-xref is-gap">
                              Gap: {gap.title}
                            </span>
                          ))}
                        </span>
                      </div>
                    </div>
                  </div>
                </td>
              </tr>
            )}
          </Fragment>
        );
      })}
    </>
  );
}

/** Benchmarks that are kept away from the crew: what is known about each, instead of an empty chart. */
function SealedBenchmarks({ suites }: { readonly suites: readonly BenchmarkSuite[] }) {
  return (
    <section
      className="progress-panel bench-sealed-panel"
      aria-label="Sealed benchmarks"
      data-bench-sealed-group
    >
      <h3 className="progress-panel-title bench-sealed-title">
        <LockIcon size={14} className="progress-lock-icon" />
        {suites.length === 1 ? "Sealed" : `All ${suites.length} are sealed`} until the final evaluation
      </h3>
      <p className="bench-sealed-copy">
        Nobody in the crew can see {suites.length === 1 ? "this benchmark" : "these benchmarks"} or
        tune for {suites.length === 1 ? "it" : "them"}. {suites.length === 1 ? "It is" : "They are"}{" "}
        run once, at the end, so the score shows whether the gains are real.
      </p>
      <ul className="bench-sealed-list">
        {suites.map((s) => {
          const about = s.subtitle || s.provenance?.how_made;
          return (
            <li key={s.id} className="bench-sealed-card">
              <span className="bench-sealed-name">{s.name}</span>
              {about && <span className="bench-sealed-copy">{about}</span>}
              <span className="bench-sealed-facts">
                {[
                  s.metric && `Measures ${s.metric}`,
                  s.provenance?.sample_size,
                  s.provenance?.audited_by && `Audited by ${s.provenance.audited_by}`,
                  "Not run yet",
                ]
                  .filter(Boolean)
                  .join(" · ")}
              </span>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

const NO_BENCHMARKS_TEXT =
  "No benchmark data reported yet. Once this Captain runs evaluations and publishes results, charts and comparisons will appear here.";

export function BenchmarksTabContent({
  progress,
  suites,
  ourLabel,
  mode,
  crew,
  ideas,
  gaps,
  focusedSuiteId,
  onClearFocusedSuite,
  onGraphPopupOpenChange,
  onSelectWorker,
  onOpenWorkspaceFile,
  onJumpToIdea,
}: {
  readonly progress: MissionProgress;
  readonly suites: readonly BenchmarkSuite[];
  readonly ourLabel: string;
  readonly mode: "graph" | "table";
  readonly crew: readonly ProgressCrewRef[];
  readonly ideas: readonly ProgressIdea[];
  readonly gaps: readonly ProgressGap[];
  readonly focusedSuiteId: string | null;
  readonly onClearFocusedSuite: () => void;
  readonly onGraphPopupOpenChange?: ((open: boolean) => void) | undefined;
  readonly onSelectWorker?: ((workerId: string) => void) | undefined;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
  readonly onJumpToIdea?: ((ideaId: string) => void) | undefined;
}) {
  const skillGroups = useMemo(
    () => resolveBenchmarkGroups(progress, suites),
    [progress, suites],
  );
  const originGroups = useMemo(() => resolveOriginGroups(suites), [suites]);

  const defaultGraphGroup = useMemo(() => {
    const first =
      skillGroups.find((g) => g.overlayDefault && !isSealedOnly(g.suites)) ??
      skillGroups.find((g) => !isSealedOnly(g.suites)) ??
      skillGroups[0];
    return first?.name ?? "__all__";
  }, [skillGroups]);

  const [tableGroupBy, setTableGroupBy] = useState<"skill" | "origin">("skill");
  const [chosenGroup, setSelectedGroup] = useState<string>(() =>
    mode === "table" ? "__all__" : defaultGraphGroup,
  );
  // why: a Captain can rename or drop a group while it is being looked at
  const selectedGroup =
    chosenGroup === "__all__" || findBenchmarkGroup(skillGroups, chosenGroup)
      ? chosenGroup
      : mode === "table"
        ? "__all__"
        : defaultGraphGroup;
  const [selectedOrigin, setSelectedOrigin] = useState<string>("__all__");
  const [searchQuery, setSearchQuery] = useState("");
  const [soloSuiteId, setSoloSuiteId] = useState<string | null>(null);
  const [expandedSuiteId, setExpandedSuiteId] = useState<string | null>(null);
  const [graphPopupSuiteId, setGraphPopupSuiteId] = useState<string | null>(null);
  const [scrollToSuiteId, setScrollToSuiteId] = useState<string | null>(null);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const [checkedByGroup, setCheckedByGroup] = useState<Readonly<Record<string, readonly string[]>>>(
    {},
  );

  useEffect(() => {
    onGraphPopupOpenChange?.(Boolean(graphPopupSuiteId));
  }, [graphPopupSuiteId, onGraphPopupOpenChange]);

  useEffect(() => {
    setSelectedGroup(mode === "table" ? "__all__" : defaultGraphGroup);
    setSelectedOrigin("__all__");
    setSoloSuiteId(null);
    setExpandedSuiteId(null);
    setGraphPopupSuiteId(null);
    setCheckedByGroup({});
  }, [progress.mission_id]);

  useEffect(() => {
    if (!focusedSuiteId) return;
    setSelectedGroup("__all__");
    setSelectedOrigin("__all__");
    setSearchQuery("");
    setExpandedSuiteId(focusedSuiteId);
    setScrollToSuiteId(focusedSuiteId);
    onClearFocusedSuite();
  }, [focusedSuiteId, onClearFocusedSuite]);

  useEffect(() => {
    if (scrollToSuiteId) {
      scrollRowIntoView(rootRef.current, "benchRow", scrollToSuiteId);
      setScrollToSuiteId(null);
    }
  }, [scrollToSuiteId]);

  const prevModeRef = useState(() => ({ mode }))[0];
  useEffect(() => {
    if (prevModeRef.mode !== mode) {
      if (mode === "table" && selectedGroup === defaultGraphGroup && skillGroups.length > 1) {
        setSelectedGroup("__all__");
      } else if (mode === "graph" && selectedGroup === "__all__" && !soloSuiteId) {
        setSelectedGroup(defaultGraphGroup);
      }
      prevModeRef.mode = mode;
    }
  }, [mode, selectedGroup, defaultGraphGroup, skillGroups.length, soloSuiteId, prevModeRef]);

  const filteredSuites = useMemo(() => {
    return mode === "table" && tableGroupBy === "origin"
      ? filterBenchmarks(suites, "__all__", searchQuery, skillGroups).filter(
          (s) =>
            selectedOrigin === "__all__" ||
            benchmarkOriginLabel(benchmarkOrigin(s)) === selectedOrigin,
        )
      : filterBenchmarks(suites, selectedGroup, searchQuery, skillGroups);
  }, [suites, mode, tableGroupBy, selectedGroup, selectedOrigin, searchQuery, skillGroups]);

  const filteredGroups = useMemo(() => {
    const allowed = new Set(filteredSuites.map((s) => s.id));
    const source = mode === "table" && tableGroupBy === "origin" ? originGroups : skillGroups;
    return source
      .map((g) => ({
        ...g,
        suites: g.suites.filter((s) => allowed.has(s.id)),
      }))
      .filter((g) => g.suites.length > 0);
  }, [mode, tableGroupBy, originGroups, skillGroups, filteredSuites]);

  const activeGroupObj = useMemo(
    () => findBenchmarkGroup(skillGroups, selectedGroup),
    [skillGroups, selectedGroup],
  );
  const openFiltered = useMemo(
    () => filteredSuites.filter((s) => s.split !== "sealed"),
    [filteredSuites],
  );
  /** The ones with a run of ours, which is what the overlay draws. */
  const measured = useMemo(
    () => openFiltered.filter((s) => (s.our_points?.length ?? 0) > 0),
    [openFiltered],
  );

  const groupKey = selectedGroup || "__all__";
  const checkedSet = useMemo(() => {
    const saved = checkedByGroup[groupKey];
    if (saved) {
      return new Set(saved);
    }
    const unit = commonBenchmarkUnit(measured);
    const cap = selectedGroup === "__all__" ? 6 : SERIES_COLOR_COUNT;
    return new Set(
      measured
        .filter((s) => (s.unit ?? "") === unit)
        .slice(0, cap)
        .map((s) => s.id),
    );
  }, [checkedByGroup, groupKey, measured, selectedGroup]);

  const unitById = useMemo(() => new Map(measured.map((s) => [s.id, s.unit ?? ""])), [measured]);
  const toggleChecked = (id: string) => {
    setCheckedByGroup((prev) => {
      if (checkedSet.has(id)) {
        return { ...prev, [groupKey]: [...checkedSet].filter((c) => c !== id) };
      }
      // why: one chart has one scale, so a benchmark in another unit replaces the lines it cannot be compared with
      const unit = unitById.get(id) ?? "";
      const kept = [...checkedSet].filter((c) => (unitById.get(c) ?? "") === unit);
      return { ...prev, [groupKey]: [...kept, id] };
    });
  };
  const selectAllChecked = () => {
    const shown = measured.find((s) => checkedSet.has(s.id));
    const unit = shown ? (shown.unit ?? "") : commonBenchmarkUnit(measured);
    setCheckedByGroup((prev) => ({
      ...prev,
      [groupKey]: measured.filter((s) => (s.unit ?? "") === unit).map((s) => s.id),
    }));
  };
  const clearAllChecked = () => {
    setCheckedByGroup((prev) => ({ ...prev, [groupKey]: [] }));
  };

  const supportsOverlay =
    measured.length >= 2 &&
    (selectedGroup === "__all__" || (activeGroupObj?.overlayDefault ?? true));
  const soloSuite = useMemo(() => {
    if (soloSuiteId) {
      return (
        filteredSuites.find((s) => s.id === soloSuiteId) ??
        measured[0] ??
        openFiltered[0] ??
        null
      );
    }
    if (!supportsOverlay) {
      return measured[0] ?? openFiltered[0] ?? null;
    }
    return null;
  }, [soloSuiteId, filteredSuites, measured, openFiltered, supportsOverlay]);

  const popupSuite = useMemo(
    () => (graphPopupSuiteId ? suites.find((s) => s.id === graphPopupSuiteId) ?? null : null),
    [graphPopupSuiteId, suites],
  );

  const query = searchQuery.trim();
  const sealedOnly = isSealedOnly(filteredSuites);
  const sealedBeside = filteredSuites.length - openFiltered.length;
  // why: what was typed may match in another group than the one on screen
  const matchesElsewhere =
    query && filteredSuites.length === 0
      ? filterBenchmarks(suites, "__all__", query, skillGroups).length
      : 0;

  if (suites.length === 0) {
    return (
      <div className="progress-panel bench-empty-state" data-bench-empty="no-data">
        <p>{NO_BENCHMARKS_TEXT}</p>
      </div>
    );
  }

  const activePillList =
    mode === "table" && tableGroupBy === "origin" ? originGroups : skillGroups;
  const activePillSelection =
    mode === "table" && tableGroupBy === "origin" ? selectedOrigin : selectedGroup;

  return (
    <div className="bench-tab-stack" ref={rootRef}>
      <div className="bench-toolbar-row">
        <div
          className="bench-cat-pills"
          role="group"
          aria-label={
            mode === "table" && tableGroupBy === "origin"
              ? "Benchmark origins"
              : "Benchmark groups"
          }
        >
          {activePillList.map((grp) => (
            <button
              key={grp.id}
              type="button"
              className={`bench-cat-pill ${activePillSelection.toLowerCase() === grp.name.toLowerCase() ? "active" : ""}`}
              aria-pressed={activePillSelection.toLowerCase() === grp.name.toLowerCase()}
              data-bench-group={grp.id}
              title={grp.metricNote ?? grp.name}
              onClick={() => {
                if (mode === "table" && tableGroupBy === "origin") {
                  setSelectedOrigin(grp.name);
                } else {
                  setSelectedGroup(grp.name);
                  setSoloSuiteId(null);
                }
              }}
            >
              {grp.name} <span className="bench-cat-cnt">{grp.suites.length}</span>
            </button>
          ))}
          {activePillList.length > 1 && (
            <button
              type="button"
              className={`bench-cat-pill ${activePillSelection === "__all__" ? "active" : ""}`}
              aria-pressed={activePillSelection === "__all__"}
              data-bench-group="__all__"
              onClick={() => {
                if (mode === "table" && tableGroupBy === "origin") {
                  setSelectedOrigin("__all__");
                } else {
                  setSelectedGroup("__all__");
                  setSoloSuiteId(null);
                }
              }}
            >
              All <span className="bench-cat-cnt">{suites.length}</span>
            </button>
          )}
        </div>

        <div className="bench-toolbar-right">
          {mode === "table" && (
            <div className="bench-groupby-seg" role="group" aria-label="Group table rows by">
              <span className="bench-groupby-lbl">Group by</span>
              <button
                type="button"
                data-action="group-by-skill"
                className={`bench-mode-btn ${tableGroupBy === "skill" ? "active" : ""}`}
                onClick={() => {
                  setTableGroupBy("skill");
                  setSelectedGroup("__all__");
                }}
              >
                Skill
              </button>
              <button
                type="button"
                data-action="group-by-origin"
                className={`bench-mode-btn ${tableGroupBy === "origin" ? "active" : ""}`}
                onClick={() => {
                  setTableGroupBy("origin");
                  setSelectedOrigin("__all__");
                }}
              >
                Origin
              </button>
            </div>
          )}
          {suites.length > 4 && (
            <input
              type="search"
              className="bench-search-input"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder="Find a benchmark or rival"
              aria-label="Filter benchmarks or competitors"
            />
          )}
        </div>
      </div>

      {filteredSuites.length === 0 ? (
        <div className="progress-panel bench-empty-state" data-bench-empty="no-match">
          {query ? (
            <>
              <p>
                No benchmarks match &ldquo;{query}&rdquo;
                {matchesElsewhere > 0 && ` in this group. ${matchesElsewhere} in other groups do`}.
              </p>
              <div className="bench-empty-actions">
                {matchesElsewhere > 0 && (
                  <button
                    type="button"
                    className="bench-graph-btn"
                    data-action="search-all-benchmarks"
                    onClick={() => {
                      setSelectedGroup("__all__");
                      setSelectedOrigin("__all__");
                    }}
                  >
                    Search all groups
                  </button>
                )}
                <button
                  type="button"
                  className="bench-graph-btn"
                  data-action="clear-bench-filter"
                  onClick={() => setSearchQuery("")}
                >
                  Clear filter
                </button>
              </div>
            </>
          ) : (
            <p>There are no benchmarks in this group right now.</p>
          )}
        </div>
      ) : sealedOnly && mode === "graph" ? (
        <SealedBenchmarks suites={filteredSuites} />
      ) : mode === "table" ? (
        <BenchmarkTableView
          groups={filteredGroups}
          skillGroups={skillGroups}
          groupBy={tableGroupBy}
          ourLabel={ourLabel}
          crew={crew}
          ideas={ideas}
          gaps={gaps}
          expandedSuiteId={expandedSuiteId}
          onToggleExpandSuite={(id) =>
            setExpandedSuiteId((prev) => (prev === id ? null : id))
          }
          onOpenGraphPopup={(id) => setGraphPopupSuiteId(id)}
          onSelectWorker={onSelectWorker}
          onOpenWorkspaceFile={onOpenWorkspaceFile}
          onJumpToIdea={onJumpToIdea}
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
          groupNote={activeGroupObj?.metricNote ?? null}
          candidateSuites={measured}
          checkedIds={checkedSet}
          onToggleChecked={toggleChecked}
          onSelectAll={selectAllChecked}
          onClearAll={clearAllChecked}
          onSoloSuite={(id) => setSoloSuiteId(id)}
          ourLabel={ourLabel}
        />
      )}

      {filteredSuites.length > 0 && !sealedOnly && mode === "graph" && sealedBeside > 0 && (
        <p className="bench-sealed-beside">
          <LockIcon size={12} className="progress-lock-icon" />
          {sealedBeside === 1 ? "1 more benchmark is" : `${sealedBeside} more benchmarks are`} sealed
          until the final evaluation.
        </p>
      )}
      {sealedOnly && mode === "table" && (
        <p className="bench-sealed-beside" data-bench-sealed-note>
          <LockIcon size={12} className="progress-lock-icon" />
          Sealed until the final evaluation, so there are no scores to show yet.
        </p>
      )}

      {popupSuite && (
        <BenchmarkGraphModal
          suite={popupSuite}
          ourLabel={ourLabel}
          onClose={() => setGraphPopupSuiteId(null)}
        />
      )}
    </div>
  );
}

/* -------------------------------------------------------------------------
 * Ideas Tab — Compact Collapsible Convergence Strip + High-Density Assignment Table
 * ------------------------------------------------------------------------- */

/** The widest name or score written under a step. */
const STEP_LABEL_WIDTH = 180;
/** The way a branch takes up from its step, room for its title, and the way back down for one that comes back. */
const BRANCH_RISE = 32;
const BRANCH_TITLE_WIDTH = 148;
const BRANCH_FALL = 24;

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
  const [showAllRetired, setShowAllRetired] = useState(false);

  const effectiveNodes: readonly LineageNode[] = useMemo(() => {
    if (nodes.length >= 2) return nodes;
    if (nodes.length === 1) return [nodes[0]!, { id: "next", label: "Next", projected: true }];
    return [
      { id: "base", label: "Base" },
      { id: "current", label: "Current" },
      { id: "next", label: "Next", projected: true },
    ];
  }, [nodes]);

  const lastSolidIdx = (() => {
    let idx = effectiveNodes.length - 1;
    while (idx > 0 && effectiveNodes[idx]?.projected) idx -= 1;
    return idx;
  })();

  /** The ideas that are drawn, and the steps each one leaves from and comes back to. */
  const { links, hiddenRetiredCount } = useMemo(() => {
    const isBelow = (idea: ProgressIdea) => {
      const stage = normalizeIdeaStage(idea);
      return stage === "retired" || stage === "reviewing";
    };
    const started = ideas.filter((idea) => normalizeIdeaStage(idea) !== "queued").slice(0, 14);
    const below = started.filter(isBelow);
    const shownBelow = new Set(showAllRetired ? below : below.slice(0, 2));
    const indexOfNode = (id: string | null | undefined) =>
      id ? effectiveNodes.findIndex((n) => n.id === id) : -1;

    return {
      hiddenRetiredCount: below.length - shownBelow.size,
      links: started
        .filter((idea) => !isBelow(idea) || shownBelow.has(idea))
        .map((idea, idx) => {
          const stage = normalizeIdeaStage(idea);
          const named = indexOfNode(idea.from_node_id);
          const fromIdx =
            named >= 0
              ? named
              : stage === "adopted"
                ? Math.min(idx, Math.max(0, lastSolidIdx - 1))
                : lastSolidIdx;
          const merged = indexOfNode(idea.merged_into_node_id);
          const intoIdx =
            merged >= 0
              ? merged
              : stage === "adopted"
                ? Math.min(fromIdx + 1, lastSolidIdx)
                : stage === "ready"
                  ? effectiveNodes.length - 1
                  : -1;
          const mergesBack = (stage === "adopted" || stage === "ready") && intoIdx > fromIdx;
          return { idea, stage, isLower: isBelow(idea), fromIdx, intoIdx: mergesBack ? intoIdx : null };
        }),
    };
  }, [ideas, effectiveNodes, lastSolidIdx, showAllRetired]);

  const [widthRef, stripWidth] = useChartWidth();
  const nodeTexts = effectiveNodes.map((n) => ({
    label: fitText(n.label, LABEL_PX, STEP_LABEL_WIDTH),
    score: n.score_label ? fitText(n.score_label, LABEL_PX, STEP_LABEL_WIDTH) : null,
  }));
  const labelW = Math.max(
    ...nodeTexts.map((t) => Math.max(textWidth(t.label, LABEL_PX), textWidth(t.score ?? "", LABEL_PX))),
  );
  /** From its step to where a branch runs level; one below the line leaves beside the name of its step. */
  const riseOf = (isLower: boolean) => (isLower ? labelW / 2 : 9) + BRANCH_RISE;
  const openRunOf = (isLower: boolean) => riseOf(isLower) + BRANCH_TITLE_WIDTH + 4;

  const lastNodeIdx = effectiveNodes.length - 1;
  const padX = Math.max(44, Math.ceil(labelW / 2) + 6);
  const minStepW = Math.max(
    118,
    Math.ceil(labelW) + 18,
    links.some((l) => l.intoIdx !== null) ? riseOf(false) + BRANCH_TITLE_WIDTH + BRANCH_FALL : 0,
  );
  // why: a branch that has not come back yet needs room of its own after the step it left, or its title is cut off
  const padEnd = Math.max(
    padX,
    ...links
      .filter((l) => l.intoIdx === null)
      .map((l) => Math.ceil(openRunOf(l.isLower)) + 16 - (lastNodeIdx - l.fromIdx) * minStepW),
  );
  // why: the steps share the width there is, and only a build with many of them scrolls sideways
  const stepW = Math.max(
    minStepW,
    Math.min(235, Math.floor((stripWidth - padX - padEnd) / Math.max(1, lastNodeIdx))),
  );
  const svgW = Math.max(stripWidth, padX + lastNodeIdx * stepW + padEnd);
  const nodeXAt = (idx: number) => padX + idx * stepW;
  const stripRef = useRef<HTMLDivElement | null>(null);
  const strip = useScrollEdges(stripRef, svgW, true);

  // why: a branch takes the first lane that is free where it starts, so no two titles are drawn over each other
  const upperLanes: number[] = [];
  const lowerLanes: number[] = [];
  const placed = links
    .map((link) => {
      const fromX = nodeXAt(link.fromIdx);
      const endX =
        link.intoIdx !== null ? nodeXAt(link.intoIdx) : fromX + openRunOf(link.isLower);
      const titleFrom = fromX + riseOf(link.isLower);
      const titleTo = endX - (link.intoIdx !== null ? BRANCH_FALL : 4);
      return {
        ...link,
        fromX,
        startX: fromX + riseOf(link.isLower) - BRANCH_RISE,
        endX,
        titleX: (titleFrom + titleTo) / 2,
        titleLines: wrapText(link.idea.title, LABEL_PX, titleTo - titleFrom, 3),
      };
    })
    .sort((a, b) => a.fromX - b.fromX)
    .map((item) => {
      const lanes = item.isLower ? lowerLanes : upperLanes;
      const free = lanes.findIndex((takenTo) => takenTo <= item.startX);
      const laneIdx = free >= 0 ? free : lanes.length;
      // why: the mark at the end of a branch reaches a little past it
      lanes[laneIdx] = item.endX + (item.intoIdx === null ? 14 : 0);
      return { ...item, laneIdx };
    });
  const laneStep = 60;
  const spineY = 73 + Math.max(0, upperLanes.length - 1) * laneStep;
  const firstLowerY = spineY + 58;
  const svgH =
    lowerLanes.length > 0
      ? firstLowerY + (lowerLanes.length - 1) * laneStep + 54
      : spineY + 42;
  const branches = placed.map((item) => ({
    ...item,
    branchY: item.isLower
      ? firstLowerY + item.laneIdx * laneStep
      : spineY - 24 - item.laneIdx * laneStep,
  }));
  const solidEndX = nodeXAt(lastSolidIdx);
  const finalEndX = nodeXAt(lastNodeIdx);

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
    <div className="lineage-svg-wrap">
      <div
        className={`lineage-svg-scroll${strip.edges}`}
        ref={(el) => {
          stripRef.current = el;
          widthRef(el);
        }}
        onScroll={strip.onScroll}
      >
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
            strokeWidth="2.1"
            strokeLinecap="round"
          />
          {finalEndX > solidEndX && (
            <line
              x1={solidEndX}
              y1={spineY}
              x2={finalEndX}
              y2={spineY}
              stroke="var(--ok)"
              strokeWidth="1.7"
              strokeDasharray="4 3"
            />
          )}

          {branches.map((b) => {
            const color = stageColor(b.stage);
            const selected = selectedIdeaId === b.idea.id;
            const mergesBack = b.intoIdx !== null;
            // why: a branch below leaves beside its step's name, not through it
            const { startX } = b;
            const bend1X = startX + 18;
            const bend2X = b.endX - 18;
            // why: after the last step there is no line to leave from, so the branch brings its own
            const lead = startX > finalEndX ? `M ${b.fromX} ${spineY} L` : "M";
            const pathD = mergesBack
              ? `${lead} ${startX} ${spineY} C ${bend1X} ${spineY}, ${bend1X} ${b.branchY}, ${bend1X + 14} ${b.branchY} L ${Math.max(bend1X + 14, bend2X)} ${b.branchY} C ${b.endX - 6} ${b.branchY}, ${b.endX - 6} ${spineY}, ${b.endX} ${spineY}`
              : `${lead} ${startX} ${spineY} C ${bend1X} ${spineY}, ${bend1X} ${b.branchY}, ${bend1X + 14} ${b.branchY} L ${b.endX} ${b.branchY}`;
            const nodeCx = mergesBack ? b.titleX : b.endX;
            const titleY = b.isLower
              ? b.branchY + 20
              : b.branchY - 8 - (b.titleLines.length - 1) * 14;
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
                  strokeWidth={selected ? 2.2 : 1.45}
                  strokeDasharray={b.stage === "ready" ? "3.5 2.5" : undefined}
                  opacity={b.stage === "retired" ? 0.8 : 0.96}
                />
                {b.stage === "retired" ? (
                  <text
                    x={nodeCx + 4}
                    y={b.branchY + 3.5}
                    fill={color}
                    fontSize="12"
                    fontWeight="700"
                  >
                    ×
                  </text>
                ) : (
                  <circle
                    cx={nodeCx}
                    cy={b.branchY}
                    r={selected ? 3.8 : 2.9}
                    fill={b.stage === "adopted" || b.stage === "ready" ? color : "var(--bg)"}
                    stroke={color}
                    strokeWidth="1.5"
                  />
                )}
                <text
                  textAnchor="middle"
                  className={`lineage-branch-title bench-svg-halo ${selected ? "is-selected" : ""}`}
                >
                  <title>{b.idea.title}</title>
                  {b.titleLines.map((line, i) => (
                    <tspan key={i} x={b.titleX} y={titleY + i * 14}>
                      {line}
                    </tspan>
                  ))}
                </text>
              </g>
            );
          })}

          {effectiveNodes.map((n, idx) => {
            const cx = nodeXAt(idx);
            const words = nodeTexts[idx]!;
            const isCurrent = idx === lastSolidIdx;
            return (
              <g key={n.id}>
                <circle
                  cx={cx}
                  cy={spineY}
                  r={isCurrent ? 4.4 : 3.5}
                  fill={isCurrent ? "var(--accent)" : "var(--bg)"}
                  stroke={n.projected ? "var(--ok)" : "var(--accent)"}
                  strokeWidth="1.8"
                />
                <text
                  textAnchor="middle"
                  className={`lineage-node-label ${isCurrent ? "is-current" : ""} ${n.projected ? "is-projected" : ""}`}
                >
                  <title>{[n.label, n.score_label, n.summary].filter(Boolean).join("\n")}</title>
                  <tspan x={cx} y={spineY + 19}>
                    {words.label}
                  </tspan>
                  {words.score && (
                    <tspan x={cx} y={spineY + 34} className="lineage-node-score">
                      {words.score}
                    </tspan>
                  )}
                </text>
              </g>
            );
          })}
        </svg>
      </div>
      {(hiddenRetiredCount > 0 || showAllRetired) && (
        <div className="lineage-collapse-bar">
          <button
            type="button"
            className="bench-link-btn"
            onClick={() => setShowAllRetired((v) => !v)}
          >
            {showAllRetired
              ? "Show fewer ▴"
              : `Show ${hiddenRetiredCount} more in review or retired ▾`}
          </button>
        </div>
      )}
    </div>
  );
}

type IdeaFilterKey =
  | "all"
  | "unclaimed"
  | "active"
  | "ready"
  | "adopted"
  | "retired"
  | "regressed";

function IdeasTabContent({
  progress,
  suites,
  crew,
  focusedIdeaId,
  onClearFocusedIdea,
  writing,
  onSelectWorker,
  onJumpToBenchmark,
}: {
  readonly progress: MissionProgress;
  readonly suites: readonly BenchmarkSuite[];
  readonly crew: readonly ProgressCrewRef[];
  readonly writing: WritingContext;
  readonly focusedIdeaId: string | null;
  readonly onClearFocusedIdea: () => void;
  readonly onSelectWorker?: ((workerId: string) => void) | undefined;
  readonly onJumpToBenchmark?: ((suiteId: string) => void) | undefined;
}) {
  const ideas = progress.ideas ?? [];
  const lineage = progress.lineage ?? [];
  const gaps = useMemo(() => resolveOpenGaps(progress), [progress]);
  const [filter, setFilter] = useState<IdeaFilterKey>("all");
  const [query, setQuery] = useState("");
  const [graphVisible, setGraphVisible] = useState(lineage.length > 0);
  const [gapsOpen, setGapsOpen] = useState(true);
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [scrollToIdeaId, setScrollToIdeaId] = useState<string | null>(null);
  const rootRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!focusedIdeaId) return;
    setFilter("all");
    setQuery("");
    setExpandedId(focusedIdeaId);
    setScrollToIdeaId(focusedIdeaId);
    onClearFocusedIdea();
  }, [focusedIdeaId, onClearFocusedIdea]);

  useEffect(() => {
    if (scrollToIdeaId) {
      scrollRowIntoView(rootRef.current, "ideaRow", scrollToIdeaId);
      setScrollToIdeaId(null);
    }
  }, [scrollToIdeaId]);

  const suiteById = useMemo(() => {
    const m = new Map<string, BenchmarkSuite>();
    for (const s of suites) m.set(s.id, s);
    return m;
  }, [suites]);

  const ideaById = useMemo(() => {
    const m = new Map<string, ProgressIdea>();
    for (const i of ideas) m.set(i.id, i);
    return m;
  }, [ideas]);

  const gapById = useMemo(() => {
    const m = new Map<string, ProgressGap>();
    for (const g of gaps) m.set(g.id, g);
    return m;
  }, [gaps]);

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

  const gapOwnership = useMemo(() => {
    return gaps.map((gap) => {
      const linkedIds = new Set<string>(gap.idea_ids ?? []);
      for (const idea of ideas) {
        if ((idea.gap_ids ?? []).includes(gap.id)) {
          linkedIds.add(idea.id);
        }
      }
      const linkedIdeas = Array.from(linkedIds)
        .map((id) => ideaById.get(id))
        .filter((x): x is ProgressIdea => Boolean(x));
      const hasOwner = linkedIdeas.some((i) => isIdeaClaimed(i));
      return { gap, linkedIdeas, hasOwner };
    });
  }, [gaps, ideas, ideaById]);

  const unownedGapCount = gapOwnership.filter((g) => !g.hasOwner).length;

  const counts = useMemo(() => {
    let unclaimed = 0;
    let active = 0;
    let ready = 0;
    let adopted = 0;
    let retired = 0;
    let regressed = 0;
    for (const idea of ideas) {
      const st = normalizeIdeaStage(idea);
      if (!isIdeaClaimed(idea) && st !== "adopted" && st !== "retired") unclaimed += 1;
      if (st === "testing" || st === "reviewing") active += 1;
      else if (st === "ready") ready += 1;
      else if (st === "adopted") adopted += 1;
      else if (st === "retired") retired += 1;
      if (isIdeaRegressed(idea)) regressed += 1;
    }
    return { unclaimed, active, ready, adopted, retired, regressed };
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
      } else if (filter === "regressed") {
        if (!isIdeaRegressed(idea)) return false;
      }
      if (!q) return true;
      return (
        idea.title.toLowerCase().includes(q) ||
        idea.summary.toLowerCase().includes(q) ||
        (idea.plan ?? "").toLowerCase().includes(q) ||
        (idea.owner_name ?? "").toLowerCase().includes(q) ||
        (idea.result_label ?? "").toLowerCase().includes(q) ||
        (idea.kill_bar ?? "").toLowerCase().includes(q)
      );
    });
  }, [ideas, filter, query]);

  const filterChips: ReadonlyArray<{
    readonly key: IdeaFilterKey;
    readonly label: string;
    readonly count: number;
    readonly warn?: boolean;
  }> = [
    { key: "all", label: "All", count: ideas.length },
    { key: "unclaimed", label: "Unclaimed", count: counts.unclaimed, warn: counts.unclaimed > 0 },
    { key: "active", label: "In flight", count: counts.active },
    { key: "ready", label: "Ready", count: counts.ready },
    { key: "adopted", label: "Adopted", count: counts.adopted },
    { key: "retired", label: "Retired", count: counts.retired },
    ...(counts.regressed > 0
      ? [{ key: "regressed" as const, label: "Regressed", count: counts.regressed, warn: true }]
      : []),
  ];

  return (
    <div className="lineage-stack" ref={rootRef}>
      {lineage.length > 0 && (
        <section className="progress-panel lineage-strip-panel" aria-label="Build lineage">
          <div className="progress-panel-head">
            <div className="bench-head-inline bench-head-grow">
              <h3 className="progress-panel-title">Lineage</h3>
              {!graphVisible && (
                <span className="progress-panel-sub">
                  {lineage
                    .map((n) => `${n.label}${n.score_label ? ` (${n.score_label})` : ""}`)
                    .join(" → ")}
                </span>
              )}
            </div>
            <div className="bench-head-inline bench-head-fixed">
              <div className="lineage-legend">
                <span className="lineage-leg-item">
                  <span className="progress-tone-dot tone-ok" /> Adopted or ready
                </span>
                <span className="lineage-leg-item">
                  <span className="progress-tone-dot tone-accent" /> Testing
                </span>
                <span className="lineage-leg-item">
                  <span className="progress-tone-dot tone-warn" /> In review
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

      {gapOwnership.length > 0 && (
        <section className="progress-panel gaps-strip-panel" aria-label="Open gaps">
          <div className="progress-panel-head">
            <div className="bench-head-inline">
              <h3 className="progress-panel-title">Open gaps ({gapOwnership.length})</h3>
              {unownedGapCount > 0 && (
                <span className="gap-unowned-badge">{unownedGapCount} with no owner</span>
              )}
            </div>
            <button
              type="button"
              className="bench-link-btn"
              onClick={() => setGapsOpen((v) => !v)}
            >
              {gapsOpen ? "Hide" : "Show"}
            </button>
          </div>
          {gapsOpen && (
            <div className="gaps-list">
              {gapOwnership.map(({ gap, linkedIdeas, hasOwner }) => (
                <div key={gap.id} className="gap-row">
                  <div className="gap-row-main">
                    <span className={`progress-tone-dot ${hasOwner ? "tone-accent" : "tone-warn"}`} />
                    <span className="gap-row-title">{gap.title}</span>
                    {gap.detail && <span className="gap-row-detail">{gap.detail}</span>}
                  </div>
                  <div className="gap-row-links">
                    {(gap.target_benchmark_ids ?? []).map((bid) => {
                      const suite = suiteById.get(bid);
                      return (
                        <button
                          key={bid}
                          type="button"
                          className="bench-prov-xref"
                          onClick={() => onJumpToBenchmark?.(bid)}
                        >
                          {suite?.name ?? bid}
                        </button>
                      );
                    })}
                    {linkedIdeas.length > 0 ? (
                      linkedIdeas.map((idea) => {
                        const claimedIdea = isIdeaClaimed(idea);
                        return (
                          <button
                            key={idea.id}
                            type="button"
                            className={`bench-prov-xref ${claimedIdea ? "is-idea" : "is-gap-unclaimed"}`}
                            onClick={() => {
                              setFilter("all");
                              setExpandedId(idea.id);
                            }}
                          >
                            {claimedIdea
                              ? `${idea.owner_name ? `${idea.owner_name}: ` : ""}${idea.title}`
                              : `Unclaimed: ${idea.title}`}
                          </button>
                        );
                      })
                    ) : (
                      <span className="idea-unclaimed-pill">No owner</span>
                    )}
                  </div>
                </div>
              ))}
            </div>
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
              {chip.label} <span className="bench-cat-cnt">{chip.count}</span>
            </button>
          ))}
        </div>
        <input
          type="search"
          className="bench-search-input"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder="Find an idea or agent"
          aria-label="Filter ideas or assigned agents"
        />
      </div>

      <section className="progress-panel bench-table-panel" aria-label="Ideas and assignments">
        <div className="bench-table-scroll ideas-table-scroll">
          <table className="ideas-table">
            <thead>
              <tr>
                <th className="col-stage">Stage</th>
                <th className="col-idea">Idea and plan</th>
                <th className="col-owner">Assigned</th>
                <th className="num col-result">Result</th>
              </tr>
            </thead>
            <tbody>
              {filteredIdeas.length === 0 ? (
                <tr>
                  <td colSpan={4} className="ideas-empty-cell">
                    {query.trim()
                      ? `No ideas match “${query.trim()}”.`
                      : "No ideas here right now."}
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
                      suiteById={suiteById}
                      gapById={gapById}
                      writing={writing}
                      onToggleExpand={() =>
                        setExpandedId((prev) => (prev === idea.id ? null : idea.id))
                      }
                      onOpenWorker={
                        liveCrew && onSelectWorker
                          ? () => onSelectWorker(liveCrew.id)
                          : undefined
                      }
                      onJumpToBenchmark={onJumpToBenchmark}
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
  suiteById,
  gapById,
  writing,
  onToggleExpand,
  onOpenWorker,
  onJumpToBenchmark,
}: {
  readonly idea: ProgressIdea;
  readonly stage: IdeaStage;
  readonly claimed: boolean;
  readonly expanded: boolean;
  readonly assigneeName: string | null;
  readonly assigneeRole: WorkerRole | null;
  readonly clickableAgent: boolean;
  readonly suiteById: ReadonlyMap<string, BenchmarkSuite>;
  readonly gapById: ReadonlyMap<string, ProgressGap>;
  readonly writing: WritingContext;
  readonly onToggleExpand: () => void;
  readonly onOpenWorker?: (() => void) | undefined;
  readonly onJumpToBenchmark?: ((suiteId: string) => void) | undefined;
}) {
  return (
    <>
      <tr
        className={`idea-op-row ${expanded ? "is-expanded" : ""}`}
        data-idea-row={idea.id}
        onClick={onToggleExpand}
      >
        <td className="col-stage">
          <span className={`idea-stage-pill stage-${stage}`}>
            {ideaStageLabel(stage)}
          </span>
        </td>
        <td className="col-idea">
          <div className="idea-cell-line">
            <button
              type="button"
              className="idea-cell-title"
              aria-expanded={expanded}
              onClick={(e) => {
                e.stopPropagation();
                onToggleExpand();
              }}
            >
              {idea.title}
            </button>
            {!expanded && <span className="idea-cell-sub">{idea.plan || idea.summary}</span>}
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
              Unclaimed
            </span>
          )}
        </td>
        <td
          className={`num col-result idea-res-${stage}`}
        >
          {idea.result_label || "—"}
        </td>
      </tr>
      {expanded && (
        <tr className="idea-detail-tr">
          <td colSpan={4}>
            <div className="idea-detail-box">
              <div className="idea-detail-copy">
                <IdeaWriting idea={idea} writing={writing} />
                {((idea.target_benchmark_ids?.length ?? 0) > 0 ||
                  (idea.gap_ids?.length ?? 0) > 0) && (
                  <div className="idea-xref-row">
                    {(idea.target_benchmark_ids ?? []).map((bid) => {
                      const suite = suiteById.get(bid);
                      return (
                        <button
                          key={bid}
                          type="button"
                          className="bench-prov-xref"
                          onClick={() => onJumpToBenchmark?.(bid)}
                        >
                          Benchmark: {suite?.name ?? bid}
                        </button>
                      );
                    })}
                    {(idea.gap_ids ?? []).map((gid) => {
                      const g = gapById.get(gid);
                      return (
                        <span key={gid} className="bench-prov-xref is-gap">
                          Closes gap: {g ? g.title : gid}
                        </span>
                      );
                    })}
                  </div>
                )}
              </div>
            </div>
          </td>
        </tr>
      )}
    </>
  );
}

/* -------------------------------------------------------------------------
 * Sealed Vault Compact Strip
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
          <LockIcon size={12} className="progress-lock-icon" />
          <span className="vault-inline-name">{s.title}</span>
          {s.vault_path && <span className="vault-inline-path">{s.vault_path}</span>}
          <span className="vault-inline-sub">{s.subtitle}</span>
          <span className="vault-inline-status">{s.status_label}</span>
        </div>
      ))}
    </div>
  );
}

/* -------------------------------------------------------------------------
 * Flush Pop-Down Sheet (3 focused tabs: Benchmarks · Ideas · Brief)
 * ------------------------------------------------------------------------- */

export const MissionProgressSheet = memo(function MissionProgressSheet({
  progress,
  open,
  onClose,
  crew = [],
  roleRouting,
  roleRoutingSource,
  sharedDir,
  resolveWorkspaceRawUrl,
  onSelectWorker,
  onOpenWorkspaceFile,
  onOpenRoleRouting,
}: SheetProps) {
  const suites = useMemo(
    () => (progress ? resolveBenchmarkSuites(progress) : []),
    [progress],
  );
  const tabs = useMemo(
    () => (progress ? buildProgressSheetTabs(progress) : []),
    [progress],
  );
  const sealedSplits = useMemo(
    () => (progress ? resolveSealedSplits(progress) : []),
    [progress],
  );
  const openGaps = useMemo(
    () => (progress ? resolveOpenGaps(progress) : []),
    [progress],
  );
  const [activeTab, setActiveTab] = useState<ProgressTabId>("benchmarks");
  const [benchMode, setBenchMode] = useState<"graph" | "table">("graph");
  const [vaultsExpanded, setVaultsExpanded] = useState(false);
  const [focusedSuiteId, setFocusedSuiteId] = useState<string | null>(null);
  const [focusedIdeaId, setFocusedIdeaId] = useState<string | null>(null);
  const [openLearningId, setOpenLearningId] = useState<string | null>(null);
  const [graphModalOpen, setGraphModalOpen] = useState(false);

  useEffect(() => {
    setVaultsExpanded(false);
    setOpenLearningId(null);
    setActiveTab("benchmarks");
    setFocusedSuiteId(null);
    setFocusedIdeaId(null);
  }, [progress?.mission_id]);

  useEffect(() => {
    if (tabs.length > 0 && !tabs.some((t) => t.id === activeTab)) {
      setActiveTab(tabs[0]!.id);
    }
  }, [tabs, activeTab]);

  const effectiveTab = tabs.some((t) => t.id === activeTab)
    ? activeTab
    : (tabs[0]?.id ?? "benchmarks");
  const readingLearning = effectiveTab === "brief" && openLearningId !== null;
  useEffect(() => {
    if (!open) return;
    function onKey(e: KeyboardEvent) {
      if (e.defaultPrevented || graphModalOpen || e.key !== "Escape") return;
      // why: Escape steps back from a learning to the Brief before it closes the sheet
      if (readingLearning) setOpenLearningId(null);
      else onClose();
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose, graphModalOpen, readingLearning]);

  const missionId = progress?.mission_id;
  const writing = useMemo<WritingContext>(
    () => ({
      missionId,
      sharedDir,
      resolveWorkspaceRawUrl,
      onOpenWorkspaceFile: onOpenWorkspaceFile
        ? (relPath) => {
            onOpenWorkspaceFile(relPath);
            onClose();
          }
        : undefined,
    }),
    [missionId, sharedDir, resolveWorkspaceRawUrl, onOpenWorkspaceFile, onClose],
  );

  if (!open || !progress) {
    return null;
  }

  const ourLabel = progress.our_label?.trim() || "Ours";

  const handleJumpToBenchmark = (suiteId: string) => {
    setActiveTab("benchmarks");
    setBenchMode("table");
    setFocusedSuiteId(suiteId);
  };

  const handleJumpToIdea = (ideaId: string) => {
    setActiveTab("lineage");
    setFocusedIdeaId(ideaId);
  };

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
                  onClick={() => {
                    setActiveTab(tab.id);
                    // why: a click on the tab one is reading in leads back to its list
                    if (selected) {
                      setOpenLearningId(null);
                    }
                  }}
                >
                  <span>{tab.label}</span>
                  {tab.count != null && (
                    <span className="progress-sheet-tab-count">{tab.count}</span>
                  )}
                </button>
              );
            })}
          </div>

          <div className="progress-sheet-actions">
            {effectiveTab === "benchmarks" && suites.length > 0 && (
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
            {onOpenRoleRouting && (
              <button
                type="button"
                className="sheet-routing-link"
                data-action="open-role-routing-from-sheet"
                title="Choose which models agents may start for each role"
                onClick={() => {
                  onClose();
                  onOpenRoleRouting();
                }}
              >
                <span>{rolesButtonLabel(roleRouting, roleRoutingSource)}</span>
                <span aria-hidden="true">↗</span>
              </button>
            )}
            {sealedSplits.length > 0 && (
              <button
                type="button"
                className={`vault-lock-pill ${vaultsExpanded ? "active" : ""}`}
                title="Sealed holdout vaults are hidden from crewmates until final evaluation"
                onClick={() => setVaultsExpanded((v) => !v)}
              >
                <LockIcon size={12} className="progress-lock-icon" />
                <span>{sealedSplits[0]?.status_label || `${sealedSplits.length} sealed`}</span>
              </button>
            )}
          </div>
        </div>

        {vaultsExpanded && sealedSplits.length > 0 && (
          <SealedVaultInlineDrawer splits={sealedSplits} />
        )}

        {/* why: a new body for each tab, so one tab never opens at the place another was scrolled to */}
        <div className="progress-sheet-body" key={effectiveTab}>
          {effectiveTab === "benchmarks" && (
            <BenchmarksTabContent
              progress={progress}
              suites={suites}
              ourLabel={ourLabel}
              mode={benchMode}
              crew={crew}
              ideas={progress.ideas ?? []}
              gaps={openGaps}
              focusedSuiteId={focusedSuiteId}
              onClearFocusedSuite={() => setFocusedSuiteId(null)}
              onGraphPopupOpenChange={setGraphModalOpen}
              onSelectWorker={
                onSelectWorker
                  ? (workerId) => {
                      onSelectWorker(workerId);
                      onClose();
                    }
                  : undefined
              }
              onOpenWorkspaceFile={writing.onOpenWorkspaceFile}
              onJumpToIdea={handleJumpToIdea}
            />
          )}
          {effectiveTab === "lineage" && (
            <IdeasTabContent
              progress={progress}
              suites={suites}
              crew={crew}
              writing={writing}
              focusedIdeaId={focusedIdeaId}
              onClearFocusedIdea={() => setFocusedIdeaId(null)}
              onSelectWorker={
                onSelectWorker
                  ? (workerId) => {
                      onSelectWorker(workerId);
                      onClose();
                    }
                  : undefined
              }
              onJumpToBenchmark={handleJumpToBenchmark}
            />
          )}
          {effectiveTab === "brief" && (
            <BriefTabContent
              brief={progress.brief}
              learnings={progress.learnings ?? []}
              research={progress.research}
              ideas={progress.ideas ?? []}
              suites={suites}
              gaps={openGaps}
              openEntryId={openLearningId}
              onOpenEntry={setOpenLearningId}
              writing={writing}
              onJumpToIdea={handleJumpToIdea}
              onJumpToBenchmark={handleJumpToBenchmark}
            />
          )}
        </div>
      </section>
    </>
  );
});
