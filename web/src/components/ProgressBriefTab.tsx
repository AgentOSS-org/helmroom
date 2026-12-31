import { useEffect, useMemo, useRef, useState } from "react";
import {
  WORKER_ROLE_LABELS,
  type BenchmarkSuite,
  type ProgressBrief,
  type ProgressGap,
  type ProgressIdea,
  type ProgressLearning,
  type ProgressResearch,
  type ResearchFinding,
  type WorkerRole,
} from "../api/types";
import {
  benchmarkLatestOurScore,
  benchmarkOurDelta,
  benchmarkVsBestRival,
  formatChartValue,
  formatDeltaPoints,
  ideaStageLabel,
  normalizeIdeaStage,
  plainTextPreview,
  resolveLearningContext,
  resolveLearningEntries,
  toneClassSuffix,
  type LearningContext,
  type LearningEntry,
  type LearningEntryKind,
} from "../lib/progress";
import { MarkdownBody } from "./MarkdownBody";

/** How a piece of writing finds the pictures and files it links to. */
export interface WritingContext {
  readonly missionId?: string | undefined;
  readonly sharedDir?: string | undefined;
  readonly resolveWorkspaceRawUrl?: ((relPath: string) => string) | undefined;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
}

export function RoleChip({ role }: { readonly role: WorkerRole }) {
  if (role === "general") {
    return null;
  }
  return <span className={`role-tag role-${role}`}>{WORKER_ROLE_LABELS[role]}</span>;
}

type LearningFilter = "all" | LearningEntryKind;

const FILTERS: readonly { readonly key: LearningFilter; readonly label: string }[] = [
  { key: "all", label: "All" },
  { key: "aha", label: "Insights (AHA)" },
  { key: "myth", label: "Myths disproven" },
  { key: "testing", label: "Testing" },
  { key: "retired", label: "Retired" },
  { key: "finding", label: "Research" },
];

function countLabel(count: number, one: string, many = `${one}s`): string {
  return `${count} ${count === 1 ? one : many}`;
}

/** What a learning opens onto, in a few words, so a reader knows whether the click is worth it. */
function linkedSummary(ctx: LearningContext): string {
  const parts: string[] = [];
  if (ctx.idea) {
    parts.push("1 idea");
  }
  if (ctx.findings.length > 0) {
    parts.push(countLabel(ctx.findings.length, "source"));
  }
  if (ctx.benchmarks.length > 0) {
    parts.push(countLabel(ctx.benchmarks.length, "benchmark"));
  }
  if (ctx.report) {
    parts.push("full report");
  }
  if (!ctx.idea && ctx.related.length > 0) {
    parts.push(`led to ${countLabel(ctx.related.length, "learning")}`);
  }
  return parts.join(" · ");
}

/** The first lines to read of a learning: its own write-up, or else what it is linked to. */
function previewOf(
  entry: LearningEntry,
  ctx: LearningContext,
): { readonly from: string | null; readonly text: string } | null {
  if (entry.body) {
    return { from: null, text: plainTextPreview(entry.body) };
  }
  const ideaText = ctx.idea?.details || ctx.idea?.summary || ctx.idea?.plan;
  if (ideaText) {
    return { from: "From the idea", text: plainTextPreview(ideaText) };
  }
  const takeaway = ctx.findings[0]?.takeaway;
  return takeaway ? { from: "From the research", text: plainTextPreview(takeaway) } : null;
}

export function BriefTabContent({
  brief,
  learnings,
  research,
  ideas,
  suites,
  gaps,
  openEntryId,
  onOpenEntry,
  writing,
  onJumpToIdea,
  onJumpToBenchmark,
}: {
  readonly brief: ProgressBrief | null | undefined;
  readonly learnings: readonly ProgressLearning[];
  readonly research: ProgressResearch | null | undefined;
  readonly ideas: readonly ProgressIdea[];
  readonly suites: readonly BenchmarkSuite[];
  readonly gaps: readonly ProgressGap[];
  /** The learning being read, held by the sheet so a look at another tab does not lose the place. */
  readonly openEntryId: string | null;
  readonly onOpenEntry: (id: string | null) => void;
  readonly writing: WritingContext;
  readonly onJumpToIdea?: ((ideaId: string) => void) | undefined;
  readonly onJumpToBenchmark?: ((suiteId: string) => void) | undefined;
}) {
  const [filter, setFilter] = useState<LearningFilter>("all");
  const rootRef = useRef<HTMLDivElement | null>(null);
  /** Where the list was when an entry was opened, to go back to the same line. */
  const leftListRef = useRef<{ readonly id: string; readonly top: number } | null>(null);
  const prevOpenRef = useRef(openEntryId);

  const findings = useMemo(() => research?.findings ?? [], [research]);
  const entries = useMemo(
    () => resolveLearningEntries(learnings, findings),
    [learnings, findings],
  );
  const contexts = useMemo(() => {
    const byId = new Map<string, LearningContext>();
    for (const entry of entries) {
      byId.set(entry.id, resolveLearningContext(entry, entries, { ideas, findings, suites }));
    }
    return byId;
  }, [entries, ideas, findings, suites]);

  const counts = useMemo(() => {
    const byKind = new Map<LearningFilter, number>([["all", entries.length]]);
    for (const entry of entries) {
      byKind.set(entry.kind, (byKind.get(entry.kind) ?? 0) + 1);
    }
    return byKind;
  }, [entries]);
  // why: the last entry of a kind can go while that kind is chosen, and an empty list would look like lost work
  const activeFilter: LearningFilter = counts.get(filter) ? filter : "all";
  const visible = useMemo(
    () => (activeFilter === "all" ? entries : entries.filter((e) => e.kind === activeFilter)),
    [entries, activeFilter],
  );

  const openEntry = openEntryId ? (entries.find((e) => e.id === openEntryId) ?? null) : null;
  const shownId = openEntry?.id ?? null;

  useEffect(() => {
    if (prevOpenRef.current === shownId) {
      return;
    }
    prevOpenRef.current = shownId;
    const root = rootRef.current;
    const scroller = root?.closest<HTMLElement>(".progress-sheet-body") ?? null;
    if (shownId) {
      if (scroller) {
        scroller.scrollTop = 0;
      }
      root?.querySelector<HTMLElement>("[data-learning-title]")?.focus({ preventScroll: true });
      return;
    }
    const left = leftListRef.current;
    leftListRef.current = null;
    if (left) {
      if (scroller) {
        scroller.scrollTop = left.top;
      }
      Array.from(root?.querySelectorAll<HTMLElement>("[data-learning-id]") ?? [])
        .find((row) => row.dataset["learningId"] === left.id)
        ?.focus({ preventScroll: true });
    }
  }, [shownId]);

  const open = (id: string) => {
    if (!shownId) {
      const scroller = rootRef.current?.closest<HTMLElement>(".progress-sheet-body");
      leftListRef.current = { id, top: scroller?.scrollTop ?? 0 };
    }
    onOpenEntry(id);
  };

  if (openEntry) {
    // why: going on from an entry follows the list it was opened from, unless a link led out of that list
    const run = visible.some((e) => e.id === openEntry.id) ? visible : entries;
    return (
      <div className="brief-root" ref={rootRef}>
        <LearningReader
          entry={openEntry}
          context={contexts.get(openEntry.id)!}
          position={run.findIndex((e) => e.id === openEntry.id)}
          run={run}
          writing={writing}
          onOpenEntry={onOpenEntry}
          onJumpToIdea={onJumpToIdea}
          onJumpToBenchmark={onJumpToBenchmark}
        />
      </div>
    );
  }

  const coverage = (research?.stats ?? [])
    .slice(0, 4)
    .map((st) => `${st.value} ${st.label.toLowerCase()}`);
  if (coverage.length === 0) {
    coverage.push(
      ...(research?.sources ?? []).slice(0, 4).map((s) => `${s.count} ${s.kind.toLowerCase()}`),
    );
  }

  return (
    <div className="brief-root" ref={rootRef}>
      <div className={brief && entries.length > 0 ? "brief-grid" : "brief-grid brief-grid-single"}>
        {brief && (
          <section className="progress-panel brief-impl-panel" aria-label="Current implementation">
            <div className="progress-panel-head">
              <h3 className="progress-panel-title">Current Implementation</h3>
              <span className="brief-version-pill">{brief.version}</span>
            </div>
            <div className="brief-prose">
              <MarkdownBody text={brief.summary} {...writing} />
            </div>

            {brief.specs && brief.specs.length > 0 && (
              <dl className="brief-spec-grid">
                {brief.specs.map((spec, idx) => (
                  <div className="brief-spec-tile" key={`${spec.label}-${idx}`}>
                    <dt className="brief-spec-lbl">{spec.label}</dt>
                    <dd className={`brief-spec-val tone-${toneClassSuffix(spec.tone)}`}>
                      {spec.value}
                    </dd>
                  </div>
                ))}
              </dl>
            )}

            {brief.components && brief.components.length > 0 && (
              <div className="brief-section">
                <h4 className="brief-subhead">How it works</h4>
                <ul className="brief-comp-list">
                  {brief.components.map((comp, idx) => (
                    <li className="brief-comp-row" key={`${comp.name}-${idx}`}>
                      <div className="brief-comp-head">
                        <span className="brief-comp-name">{comp.name}</span>
                        {comp.status && (
                          <span className={`brief-comp-stat tone-${toneClassSuffix(comp.tone)}`}>
                            {comp.status}
                          </span>
                        )}
                      </div>
                      <p className="brief-comp-detail">{comp.detail}</p>
                    </li>
                  ))}
                </ul>
              </div>
            )}

            {gaps.length > 0 && (
              <div className="brief-section">
                <h4 className="brief-subhead">Known gaps</h4>
                <ul className="brief-gap-list">
                  {gaps.map((gap) => (
                    <li key={gap.id}>
                      <span className="brief-gap-title">{gap.title}</span>
                      {gap.detail && <span className="brief-gap-detail">{gap.detail}</span>}
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </section>
        )}

        {(entries.length > 0 || research?.summary) && (
          <section className="progress-panel brief-learn-panel" aria-label="Learnings and discoveries">
            <div className="progress-panel-head">
              <h3 className="progress-panel-title">Learnings &amp; Discoveries</h3>
              {coverage.length > 0 && (
                <span className="learn-coverage">{coverage.join(" · ")}</span>
              )}
            </div>
            {research?.summary && <p className="learn-intro">{research.summary}</p>}
            {counts.size > 2 && (
              <div className="bench-cat-pills" role="group" aria-label="Filter learnings">
                {FILTERS.filter((f) => counts.get(f.key)).map((f) => (
                  <button
                    key={f.key}
                    type="button"
                    data-learning-filter={f.key}
                    aria-pressed={activeFilter === f.key}
                    className={`bench-cat-pill ${activeFilter === f.key ? "active" : ""}`}
                    onClick={() => setFilter(f.key)}
                  >
                    {f.label} <span className="bench-cat-cnt">{counts.get(f.key)}</span>
                  </button>
                ))}
              </div>
            )}

            <ul className="learn-list">
              {visible.map((entry) => {
                const ctx = contexts.get(entry.id)!;
                const preview = previewOf(entry, ctx);
                const linked = linkedSummary(ctx);
                return (
                  <li key={entry.id}>
                    <button
                      type="button"
                      className="learn-row"
                      data-learning-id={entry.id}
                      onClick={() => open(entry.id)}
                    >
                      <span className="learn-row-tags">
                        <span className={`learn-badge kind-${entry.kind}`}>{entry.badge}</span>
                        {entry.impact && (
                          <span className={`learn-impact kind-${entry.kind}`}>{entry.impact}</span>
                        )}
                      </span>
                      <span className="learn-title">{entry.title}</span>
                      {preview && (
                        <span className="learn-preview">
                          {preview.from && (
                            <span className="learn-preview-from">{preview.from}: </span>
                          )}
                          {preview.text}
                        </span>
                      )}
                      <span className="learn-row-foot">
                        <span className="learn-linked">
                          {ctx.headlineOnly ? "Headline only so far" : linked}
                        </span>
                        <span className="learn-more">
                          Read more <span aria-hidden="true">→</span>
                        </span>
                      </span>
                    </button>
                  </li>
                );
              })}
            </ul>
          </section>
        )}
      </div>
    </div>
  );
}

/** One learning, read in full: what the Captain wrote, then the idea, research and numbers it linked. */
function LearningReader({
  entry,
  context,
  position,
  run,
  writing,
  onOpenEntry,
  onJumpToIdea,
  onJumpToBenchmark,
}: {
  readonly entry: LearningEntry;
  readonly context: LearningContext;
  readonly position: number;
  readonly run: readonly LearningEntry[];
  readonly writing: WritingContext;
  readonly onOpenEntry: (id: string | null) => void;
  readonly onJumpToIdea?: ((ideaId: string) => void) | undefined;
  readonly onJumpToBenchmark?: ((suiteId: string) => void) | undefined;
}) {
  const { idea, findings, benchmarks, related, report } = context;
  const { onOpenWorkspaceFile } = writing;
  const prev = run[position - 1];
  const next = run[position + 1];
  const hasFacts = benchmarks.length > 0 || Boolean(report && onOpenWorkspaceFile);

  return (
    <article className="learn-reader" data-learning-reader={entry.id} aria-label={entry.title}>
      <nav className="learn-bar" aria-label="Learnings">
        <button
          type="button"
          className="learn-nav-btn"
          data-action="learning-back"
          onClick={() => onOpenEntry(null)}
        >
          <span aria-hidden="true">←</span> Back to Brief
        </button>
        <span className="learn-pager">
          <span className="learn-position">
            {position + 1} of {run.length}
          </span>
          <button
            type="button"
            className="learn-nav-btn"
            data-action="learning-prev"
            disabled={!prev}
            title={prev?.title}
            onClick={() => prev && onOpenEntry(prev.id)}
          >
            Previous
          </button>
          <button
            type="button"
            className="learn-nav-btn"
            data-action="learning-next"
            disabled={!next}
            title={next?.title}
            onClick={() => next && onOpenEntry(next.id)}
          >
            Next
          </button>
        </span>
      </nav>

      <header className="learn-head">
        <div className="learn-head-meta">
          <span className={`learn-badge kind-${entry.kind}`}>{entry.badge}</span>
          {entry.foundBy && (
            <span className="learn-author">
              Found by <strong>{entry.foundBy}</strong>
              {entry.foundByRole && <RoleChip role={entry.foundByRole} />}
            </span>
          )}
        </div>
        <h2 className="learn-reader-title" tabIndex={-1} data-learning-title>
          {entry.title}
        </h2>
        {entry.impact && (
          <p className={`learn-callout kind-${entry.kind}`}>
            <span className="learn-callout-lbl">{entry.kind === "finding" ? "Source" : "Impact"}</span>
            <span className="learn-callout-val">{entry.impact}</span>
          </p>
        )}
      </header>

      <div className={hasFacts ? "learn-body learn-body-facts" : "learn-body"}>
        <div className="learn-main">
          {entry.body ? (
            <div className="brief-prose" data-learning-body>
              <MarkdownBody text={entry.body} {...writing} />
            </div>
          ) : (
            <p className="learn-note" data-learning-note>
              {context.headlineOnly
                ? "The Captain has only recorded this headline so far. There is no explanation, idea, research or report behind it yet. Ask the Captain to write up what it learned and it will appear here."
                : "The Captain has not written an explanation for this one yet. Everything below comes from what it linked to it."}
            </p>
          )}

          {entry.url && (
            <p className="learn-links">
              <a className="bench-prov-link" href={entry.url} target="_blank" rel="noreferrer">
                Open the original source ↗
              </a>
            </p>
          )}

          {idea && (
            <LinkedIdea idea={idea} writing={writing} onJumpToIdea={onJumpToIdea} />
          )}

          {findings.length > 0 && (
            <section className="learn-section" data-linked-findings>
              <h3 className="learn-section-title">The research behind it</h3>
              {findings.map((f) => (
                <LinkedFinding key={f.id} finding={f} writing={writing} />
              ))}
            </section>
          )}

          {related.length > 0 && (
            <section className="learn-section" data-linked-learnings>
              <h3 className="learn-section-title">
                {entry.kind === "finding" ? "What it led to" : "Also learned from this idea"}
              </h3>
              <ul className="learn-related">
                {related.map((other) => (
                  <li key={other.id}>
                    <button
                      type="button"
                      className="learn-related-btn"
                      data-related-learning={other.id}
                      onClick={() => onOpenEntry(other.id)}
                    >
                      <span className={`learn-badge kind-${other.kind}`}>{other.badge}</span>
                      <span className="learn-related-title">{other.title}</span>
                    </button>
                  </li>
                ))}
              </ul>
            </section>
          )}
        </div>

        {hasFacts && (
          <aside className="learn-facts" aria-label="Evidence">
            {report && onOpenWorkspaceFile && (
              <div className="learn-report">
                <button
                  type="button"
                  className="learn-report-btn"
                  data-action="open-learning-report"
                  onClick={() => onOpenWorkspaceFile(report.path)}
                >
                  Open full report in Workspace <span aria-hidden="true">→</span>
                </button>
                <span className="learn-report-path">
                  {report.from ? `From “${report.from}”: ` : ""}
                  {report.path}
                </span>
              </div>
            )}
            {benchmarks.length > 0 && (
              <div className="learn-section" data-linked-benchmarks>
                <h3 className="learn-section-title">Measured on</h3>
                {benchmarks.map((suite) => (
                  <LinkedBenchmark key={suite.id} suite={suite} onJump={onJumpToBenchmark} />
                ))}
              </div>
            )}
          </aside>
        )}
      </div>
    </article>
  );
}

function LinkedIdea({
  idea,
  writing,
  onJumpToIdea,
}: {
  readonly idea: ProgressIdea;
  readonly writing: WritingContext;
  readonly onJumpToIdea?: ((ideaId: string) => void) | undefined;
}) {
  const stage = normalizeIdeaStage(idea);
  return (
    <section className="learn-section" data-linked-idea={idea.id}>
      <h3 className="learn-section-title">The idea it came from</h3>
      <div className="learn-card">
        <div className="learn-card-head">
          <span className="learn-card-title">{idea.title}</span>
          <span className={`idea-stage-pill stage-${stage}`}>{ideaStageLabel(stage)}</span>
        </div>
        <IdeaWriting idea={idea} writing={writing} />
        {onJumpToIdea && (
          <button
            type="button"
            className="learn-jump"
            data-action="open-linked-idea"
            onClick={() => onJumpToIdea(idea.id)}
          >
            See it in Ideas <span aria-hidden="true">→</span>
          </button>
        )}
      </div>
    </section>
  );
}

/** Everything the Captain wrote about an idea, for its row on the Ideas tab and for the learning it led to. */
export function IdeaWriting({
  idea,
  writing,
}: {
  readonly idea: ProgressIdea;
  readonly writing: WritingContext;
}) {
  const parts: readonly (readonly [label: string, text: string | null | undefined])[] = [
    ["Plan", idea.plan],
    ["Notes", idea.summary],
    ["Details", idea.details],
    ["Result", idea.result_label],
    ["Kill bar, agreed before the test", idea.kill_bar],
  ];
  return (
    <dl className="idea-writing">
      {parts.map(
        ([label, text]) =>
          text?.trim() && (
            <div key={label} className="idea-writing-part">
              <dt>{label}</dt>
              <dd>
                <MarkdownBody text={text} {...writing} />
              </dd>
            </div>
          ),
      )}
      {idea.owner_name && (
        <div className="idea-writing-part">
          <dt>Worked on by</dt>
          <dd className="idea-writing-people">
            {idea.owner_name}
            {idea.owner_role && <RoleChip role={idea.owner_role} />}
          </dd>
        </div>
      )}
      {idea.trail && idea.trail.length > 0 && (
        <div className="idea-writing-part">
          <dt>Passed through</dt>
          <dd className="idea-writing-people">
            {idea.trail.map((role, i) => (
              <span className="idea-trail-step" key={`${role}-${i}`}>
                {i > 0 && <span className="lineage-trail-arrow">→</span>}
                <RoleChip role={role} />
              </span>
            ))}
          </dd>
        </div>
      )}
    </dl>
  );
}

function LinkedFinding({
  finding,
  writing,
}: {
  readonly finding: ResearchFinding;
  readonly writing: WritingContext;
}) {
  const { onOpenWorkspaceFile } = writing;
  const filePath = finding.file_path;
  return (
    <div className="learn-card" data-linked-finding={finding.id}>
      <div className="learn-card-head">
        <span className="learn-card-title">{finding.title}</span>
        <span className="learn-badge kind-finding">{finding.source_kind}</span>
      </div>
      <div className="brief-prose">
        <MarkdownBody text={finding.takeaway} {...writing} />
      </div>
      {(finding.source_origin || finding.found_by || filePath || finding.url) && (
        <div className="learn-links">
          {(finding.source_origin || finding.found_by) && (
            <span className="learn-author">
              {[finding.source_origin, finding.found_by && `found by ${finding.found_by}`]
                .filter(Boolean)
                .join(", ")}
              {finding.found_by_role && <RoleChip role={finding.found_by_role} />}
            </span>
          )}
          {filePath && onOpenWorkspaceFile && (
            <button
              type="button"
              className="bench-prov-link-btn"
              onClick={() => onOpenWorkspaceFile(filePath)}
            >
              {filePath}
            </button>
          )}
          {finding.url && (
            <a className="bench-prov-link" href={finding.url} target="_blank" rel="noreferrer">
              Original source ↗
            </a>
          )}
        </div>
      )}
    </div>
  );
}

function LinkedBenchmark({
  suite,
  onJump,
}: {
  readonly suite: BenchmarkSuite;
  readonly onJump?: ((suiteId: string) => void) | undefined;
}) {
  const sealed = suite.split === "sealed";
  const score = sealed ? null : benchmarkLatestOurScore(suite);
  const delta = sealed || suite.x_axis_kind === "scale" ? null : benchmarkOurDelta(suite);
  const best = sealed ? null : benchmarkVsBestRival(suite);
  const deltaGood = delta !== null && (suite.higher_is_better !== false ? delta >= 0 : delta <= 0);
  return (
    <button
      type="button"
      className="learn-bench"
      data-linked-benchmark={suite.id}
      disabled={!onJump}
      onClick={() => onJump?.(suite.id)}
    >
      <span className="learn-bench-name">{suite.name}</span>
      {suite.subtitle && <span className="learn-bench-sub">{suite.subtitle}</span>}
      {sealed ? (
        <span className="learn-bench-sub">Sealed until the final evaluation</span>
      ) : score === null ? (
        <span className="learn-bench-sub">Not run yet</span>
      ) : (
        <span className="learn-bench-nums">
          <span className="learn-bench-score">{formatChartValue(score, suite.unit)}</span>
          {delta !== null && Math.abs(delta) > 0.01 && (
            <span className={deltaGood ? "bench-delta-ok" : "bench-delta-bad"}>
              {formatDeltaPoints(delta, suite.unit)} since start
            </span>
          )}
          {best && (
            <span className={best.isGood ? "bench-delta-ok" : "bench-delta-bad"}>
              {formatDeltaPoints(best.gap, suite.unit)} vs {best.rivalName}
            </span>
          )}
        </span>
      )}
      {onJump && (
        <span className="learn-more">
          Open in Benchmarks <span aria-hidden="true">→</span>
        </span>
      )}
    </button>
  );
}
