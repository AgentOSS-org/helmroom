import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import {
  PROVIDER_PLANS,
  REASONING_LABELS,
  SPECIALIST_ROLES,
  WORKER_ROLE_LABELS,
  defaultModelSpec,
  findModelSpec,
  modelsForProvider,
  providerLabel,
  type CostTier,
  type LiveModelInfo,
  type PlanUsageSummary,
  type Project,
  type ProviderPlan,
  type ReasoningEffort,
  type RoleEntry,
  type RoleRouting,
  type RoleRoutingConfig,
  type RoleStrategy,
  type WorkerDefaults,
  type WorkerRole,
} from "../api/types";
import {
  countOffProfileCrew,
  formatRoleEntryChip,
  previewNextRoleModel,
  roleStrategyHint,
  type LiveCrewRoutingRef,
} from "../lib/progress";

interface SavePayload {
  readonly default_provider: ProviderPlan;
  readonly default_model: string;
  readonly default_reasoning: ReasoningEffort;
  readonly allow_agent_override: boolean;
  readonly max_concurrent_workers: number;
}

interface Props {
  readonly project: Project | null;
  readonly globalDefaults: WorkerDefaults;
  readonly effectiveDefaults: WorkerDefaults;
  readonly liveModels: readonly LiveModelInfo[];
  readonly planUsage: readonly PlanUsageSummary[];
  readonly onSaveDefaults: (payload: SavePayload) => Promise<void>;
  readonly onResetProjectDefaults?: (() => Promise<void>) | undefined;
  readonly missionId?: string | null | undefined;
  readonly hillclimbEnabled?: boolean | undefined;
  readonly captainProvider?: ProviderPlan | undefined;
  readonly crew?: readonly LiveCrewRoutingRef[];
  readonly roleRouting?: RoleRoutingConfig | null | undefined;
  readonly onSaveRoleRouting?: ((config: RoleRoutingConfig) => Promise<void>) | undefined;
  readonly openSignal?: number | undefined;
}

type SpecialistRole = Exclude<WorkerRole, "general">;

const EMPTY_ROUTING: RoleRoutingConfig = {
  roles: [],
  allow_any_free_models: false,
  approved_free_models: [],
};

const DEFAULT_STRATEGY_FOR_ROLE: Record<SpecialistRole, RoleStrategy> = {
  scout: "cheapest",
  researcher: "council",
  implementer: "pool",
  reviewer: "pool",
  evaluator: "pool",
};

export function CrewDefaultsPopover({
  project,
  globalDefaults,
  effectiveDefaults,
  liveModels,
  planUsage,
  onSaveDefaults,
  onResetProjectDefaults,
  missionId,
  hillclimbEnabled = false,
  captainProvider,
  crew = [],
  roleRouting,
  onSaveRoleRouting,
  openSignal,
}: Props) {
  const [open, setOpen] = useState(false);
  const [provider, setProvider] = useState<ProviderPlan>(effectiveDefaults.default_provider);
  const [model, setModel] = useState<string>(effectiveDefaults.default_model);
  const [reasoning, setReasoning] = useState<ReasoningEffort>(effectiveDefaults.default_reasoning);
  const [allowOverride, setAllowOverride] = useState<boolean>(
    effectiveDefaults.allow_agent_override,
  );
  const [maxConcurrent, setMaxConcurrent] = useState<number>(
    effectiveDefaults.max_concurrent_workers ?? 0,
  );
  const [lastFiniteConcurrent, setLastFiniteConcurrent] = useState<number>(() =>
    effectiveDefaults.max_concurrent_workers && effectiveDefaults.max_concurrent_workers > 0
      ? effectiveDefaults.max_concurrent_workers
      : 8,
  );
  const [draftRouting, setDraftRouting] = useState<RoleRoutingConfig>(
    roleRouting ?? EMPTY_ROUTING,
  );
  const [routingDirty, setRoutingDirty] = useState(false);
  const [addingRole, setAddingRole] = useState<SpecialistRole | null>(null);
  const [addMode, setAddMode] = useState<"exact" | "wildcard">("exact");
  const [addProvider, setAddProvider] = useState<ProviderPlan>(effectiveDefaults.default_provider);
  const [addModel, setAddModel] = useState<string>(effectiveDefaults.default_model);
  const [addTier, setAddTier] = useState<CostTier | "any">("cheap");
  const [addWildcardProv, setAddWildcardProv] = useState<ProviderPlan | "any">("any");
  const [addEffort, setAddEffort] = useState<ReasoningEffort>("medium");
  const [freeExpanded, setFreeExpanded] = useState(false);
  const [customFreeInput, setCustomFreeInput] = useState("");
  const [busy, setBusy] = useState(false);
  const [resetting, setResetting] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const anchorRef = useRef<HTMLDivElement | null>(null);
  const routingSectionRef = useRef<HTMLDivElement | null>(null);
  const wasOpenRef = useRef(false);
  const lastOpenSignalRef = useRef(openSignal ?? 0);

  const hasProjectOverride = Boolean(project?.worker_defaults);
  const canEditRoleRouting = Boolean(hillclimbEnabled && missionId && onSaveRoleRouting);
  const activeRoleRuleCount = hillclimbEnabled
    ? (roleRouting?.roles ?? []).filter((r) => r.entries.length > 0).length
    : 0;

  const connectedPlans = useMemo(
    () => planUsage.filter((p) => p.account_count > 0),
    [planUsage],
  );
  const selectablePlans = useMemo(
    () =>
      connectedPlans.length > 0
        ? PROVIDER_PLANS.filter((p) => connectedPlans.some((cp) => cp.plan === p.id))
        : PROVIDER_PLANS,
    [connectedPlans],
  );

  // External open trigger (e.g. clicking "Roles: 4 custom ↗" inside the progress sheet)
  useEffect(() => {
    if (openSignal && openSignal !== lastOpenSignalRef.current) {
      lastOpenSignalRef.current = openSignal;
      setOpen(true);
      window.setTimeout(() => {
        routingSectionRef.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
      }, 40);
    }
  }, [openSignal]);

  useEffect(() => {
    const justOpened = open && !wasOpenRef.current;
    wasOpenRef.current = open;
    if (!justOpened) {
      return;
    }
    setProvider(effectiveDefaults.default_provider);
    setModel(effectiveDefaults.default_model);
    setReasoning(effectiveDefaults.default_reasoning);
    setAllowOverride(effectiveDefaults.allow_agent_override);
    const nextMax = effectiveDefaults.max_concurrent_workers ?? 0;
    setMaxConcurrent(nextMax);
    if (nextMax > 0) {
      setLastFiniteConcurrent(nextMax);
    }
    setDraftRouting(roleRouting ?? EMPTY_ROUTING);
    setRoutingDirty(false);
    setAddingRole(null);
    setErr(null);
  }, [
    open,
    project?.id,
    effectiveDefaults.default_provider,
    effectiveDefaults.default_model,
    effectiveDefaults.default_reasoning,
    effectiveDefaults.allow_agent_override,
    effectiveDefaults.max_concurrent_workers,
    roleRouting,
  ]);

  useEffect(() => {
    if (!open) {
      return;
    }
    function onDocClick(e: MouseEvent) {
      if (anchorRef.current && !anchorRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    }
    function onKey(e: globalThis.KeyboardEvent) {
      if (e.key === "Escape") {
        setOpen(false);
      }
    }
    document.addEventListener("mousedown", onDocClick);
    window.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDocClick);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const isProviderConnected = connectedPlans.some((cp) => cp.plan === provider);
  const providerModels = useMemo(
    () => modelsForProvider(provider, liveModels, isProviderConnected),
    [provider, liveModels, isProviderConnected],
  );
  const activeSpec = useMemo(
    () => findModelSpec(provider, model, liveModels),
    [provider, model, liveModels],
  );
  const effSpec = useMemo(
    () =>
      findModelSpec(
        effectiveDefaults.default_provider,
        effectiveDefaults.default_model,
        liveModels,
      ),
    [effectiveDefaults.default_provider, effectiveDefaults.default_model, liveModels],
  );
  const globalSpec = useMemo(
    () =>
      findModelSpec(globalDefaults.default_provider, globalDefaults.default_model, liveModels),
    [globalDefaults.default_provider, globalDefaults.default_model, liveModels],
  );

  const addProvModels = useMemo(
    () =>
      modelsForProvider(
        addProvider,
        liveModels,
        connectedPlans.some((cp) => cp.plan === addProvider),
      ),
    [addProvider, liveModels, connectedPlans],
  );
  const addModelSpec = useMemo(
    () => findModelSpec(addProvider, addModel, liveModels),
    [addProvider, addModel, liveModels],
  );

  const authorProviderForReviewer = useMemo<ProviderPlan | null>(() => {
    const impl = crew.find(
      (w) =>
        w.role === "implementer" &&
        w.state !== "merged" &&
        w.state !== "aborted" &&
        w.state !== "failed" &&
        w.provider,
    );
    return impl?.provider ?? captainProvider ?? null;
  }, [crew, captainProvider]);

  const suggestedFreeModels = useMemo(() => {
    const out: string[] = [];
    const seen = new Set<string>();
    for (const m of liveModels) {
      const low = m.id.toLowerCase();
      if (
        (low.includes(":free") || low.includes("flash") || low.includes("hydrogen")) &&
        !seen.has(low)
      ) {
        seen.add(low);
        out.push(m.id);
      }
    }
    for (const fallback of ["gemini-4-hydrogen", "gemini-helium"]) {
      if (!seen.has(fallback)) {
        seen.add(fallback);
        out.push(fallback);
      }
    }
    return out.slice(0, 8);
  }, [liveModels]);

  function getRoleRule(role: SpecialistRole): RoleRouting {
    const existing = draftRouting.roles.find((r) => r.role === role);
    if (existing) return existing;
    return {
      role,
      strategy: DEFAULT_STRATEGY_FOR_ROLE[role],
      entries: [],
      avoid_author_provider: role === "reviewer",
    };
  }

  function patchRoleRule(role: SpecialistRole, updater: (prev: RoleRouting) => RoleRouting) {
    setDraftRouting((prev) => {
      const current =
        prev.roles.find((r) => r.role === role) ?? {
          role,
          strategy: DEFAULT_STRATEGY_FOR_ROLE[role],
          entries: [],
          avoid_author_provider: role === "reviewer",
        };
      const updated = updater(current);
      const others = prev.roles.filter((r) => r.role !== role);
      const nextRoles = updated.entries.length > 0 ? [...others, updated] : others;
      return { ...prev, roles: nextRoles };
    });
    setRoutingDirty(true);
  }

  function openAdderForRole(role: SpecialistRole) {
    if (addingRole === role) {
      setAddingRole(null);
      return;
    }
    setAddingRole(role);
    if (role === "scout") {
      setAddMode("wildcard");
      setAddTier("cheap");
      setAddWildcardProv("any");
      setAddEffort("low");
    } else {
      const defProv = selectablePlans[0]?.id ?? effectiveDefaults.default_provider;
      const defSpec = defaultModelSpec(defProv, liveModels);
      setAddMode("exact");
      setAddProvider(defProv);
      setAddModel(defSpec.id);
      setAddEffort(role === "reviewer" ? "high" : defSpec.defaultEffort);
    }
  }

  function commitAddEntry(role: SpecialistRole) {
    const id = `${role}-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 5)}`;
    const entry: RoleEntry =
      addMode === "exact"
        ? {
            id,
            selector: {
              kind: "exact",
              provider: addProvider,
              model: addProvModels.length > 0 ? addModelSpec.id : addModel,
            },
            effort: addModelSpec.supportedEfforts.includes(addEffort)
              ? addEffort
              : addModelSpec.defaultEffort,
          }
        : {
            id,
            selector: {
              kind: "match",
              providers: addWildcardProv === "any" ? [] : [addWildcardProv],
              max_cost: addTier === "any" ? null : addTier,
            },
            effort: addEffort,
          };

    patchRoleRule(role, (prev) => ({
      ...prev,
      entries: [...prev.entries, entry],
    }));
    // If user picked "Any free" and hasn't restricted to specific approved IDs, enable "Any free" automatically.
    if (
      addMode === "wildcard" &&
      addTier === "free" &&
      !draftRouting.allow_any_free_models &&
      draftRouting.approved_free_models.length === 0
    ) {
      setDraftRouting((prev) => ({ ...prev, allow_any_free_models: true }));
    }
    setAddingRole(null);
  }

  function toggleApprovedFree(modelId: string) {
    const clean = modelId.trim();
    if (!clean) return;
    setDraftRouting((prev) => {
      const exists = prev.approved_free_models.some(
        (m) => m.toLowerCase() === clean.toLowerCase(),
      );
      const next = exists
        ? prev.approved_free_models.filter((m) => m.toLowerCase() !== clean.toLowerCase())
        : [...prev.approved_free_models, clean];
      return { ...prev, approved_free_models: next };
    });
    setRoutingDirty(true);
  }

  async function handleSave(e: FormEvent) {
    e.preventDefault();
    if (busy) {
      return;
    }
    setErr(null);
    setBusy(true);
    try {
      const resolvedReasoning = activeSpec.supportedEfforts.includes(reasoning)
        ? reasoning
        : activeSpec.defaultEffort;
      await onSaveDefaults({
        default_provider: provider,
        default_model: providerModels.length > 0 ? activeSpec.id : model,
        default_reasoning: resolvedReasoning,
        allow_agent_override: allowOverride,
        max_concurrent_workers: maxConcurrent,
      });
      if (canEditRoleRouting && routingDirty && onSaveRoleRouting) {
        await onSaveRoleRouting(draftRouting);
      }
      setOpen(false);
    } catch (eObj) {
      setErr(eObj instanceof Error ? eObj.message : "Failed saving crewmate settings.");
    } finally {
      setBusy(false);
    }
  }

  async function handleReset() {
    if (!onResetProjectDefaults || resetting) {
      return;
    }
    setErr(null);
    setResetting(true);
    try {
      await onResetProjectDefaults();
      setOpen(false);
    } catch (eObj) {
      setErr(eObj instanceof Error ? eObj.message : "Failed resetting project defaults.");
    } finally {
      setResetting(false);
    }
  }

  return (
    <div className="crew-def-anchor" ref={anchorRef}>
      <button
        type="button"
        className={`crew-def-trigger ${open ? "crew-def-trigger-open" : ""} ${hasProjectOverride || activeRoleRuleCount > 0 ? "crew-def-trigger-custom" : ""}`}
        data-action="open-crew-defaults"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        title={
          project
            ? hasProjectOverride
              ? `Custom crewmate defaults for ${project.name}: ${providerLabel(effectiveDefaults.default_provider)} · ${effSpec.label} (${REASONING_LABELS[effectiveDefaults.default_reasoning]})`
              : `Crewmate defaults for ${project.name} (inheriting global default: ${providerLabel(effectiveDefaults.default_provider)} · ${effSpec.label} · ${REASONING_LABELS[effectiveDefaults.default_reasoning]})`
            : `Global crewmate defaults: ${providerLabel(effectiveDefaults.default_provider)} · ${effSpec.label} (${REASONING_LABELS[effectiveDefaults.default_reasoning]})`
        }
      >
        <span
          className={`crew-def-dot ${hasProjectOverride || activeRoleRuleCount > 0 ? "crew-def-dot-custom" : ""}`}
          aria-hidden="true"
        />
        <span className="crew-def-trigger-label">Crew:</span>
        <span className="crew-def-trigger-val">{effSpec.label}</span>
        <span className="crew-def-trigger-eff">
          {REASONING_LABELS[effectiveDefaults.default_reasoning]}
        </span>
        {activeRoleRuleCount > 0 && (
          <span className="crew-def-trigger-roles mono">· {activeRoleRuleCount}r</span>
        )}
      </button>

      {open && (
        <form
          className={`crew-def-popover ${canEditRoleRouting ? "crew-def-popover-wide" : ""}`}
          data-crew-defaults-popover
          onSubmit={(e) => void handleSave(e)}
        >
          <div className="crew-def-head">
            <div className="crew-def-head-copy">
              <div className="crew-def-title-row">
                <span className="crew-def-title">Crewmate defaults</span>
                <span
                  className={`crew-def-scope ${hasProjectOverride ? "crew-def-scope-custom" : ""}`}
                >
                  {project ? project.name : "Global"}
                </span>
              </div>
              <p className="crew-def-sub">
                {project
                  ? hasProjectOverride
                    ? `Custom profile for ${project.name}. Global default: ${providerLabel(globalDefaults.default_provider)} · ${globalSpec.label}.`
                    : `Inheriting global default. Saving applies only to ${project.name}.`
                  : "Global default profile used by every project without a custom override."}
              </p>
            </div>
            {project && hasProjectOverride && onResetProjectDefaults && (
              <button
                type="button"
                className="btn-pill btn-pill-subtle"
                data-action="reset-project-crew-defaults"
                disabled={resetting || busy}
                onClick={() => void handleReset()}
              >
                {resetting ? "Resetting..." : "Use global"}
              </button>
            )}
          </div>

          <div className="crew-def-fields">
            <div className="crew-def-row-2">
              <label className="crew-def-field">
                <span className="crew-def-label">Provider</span>
                <select
                  className="m-select crew-def-select"
                  data-crew-def-provider
                  value={provider}
                  onChange={(e) => {
                    const next = e.target.value as ProviderPlan;
                    const def = defaultModelSpec(next, liveModels);
                    setProvider(next);
                    setModel(def.id);
                    setReasoning(def.defaultEffort);
                  }}
                >
                  {selectablePlans.map((p) => (
                    <option key={p.id} value={p.id}>
                      {p.label}
                    </option>
                  ))}
                </select>
              </label>

              <label className="crew-def-field">
                <span className="crew-def-label">Model</span>
                <select
                  className="m-select crew-def-select"
                  data-crew-def-model
                  value={providerModels.length > 0 ? activeSpec.id : ""}
                  disabled={providerModels.length === 0}
                  onChange={(e) => {
                    const spec = findModelSpec(provider, e.target.value, liveModels);
                    setModel(spec.id);
                    if (!spec.supportedEfforts.includes(reasoning)) {
                      setReasoning(spec.defaultEffort);
                    }
                  }}
                >
                  {providerModels.length === 0 ? (
                    <option value="">Connect a plan first</option>
                  ) : (
                    providerModels.map((m) => (
                      <option key={m.id} value={m.id}>
                        {m.label}
                      </option>
                    ))
                  )}
                </select>
              </label>
            </div>

            <div className="crew-def-field">
              <span className="crew-def-label">Reasoning effort</span>
              <div
                className="crew-def-effort-pills"
                role="radiogroup"
                aria-label="Default reasoning effort"
              >
                {activeSpec.supportedEfforts.map((eff) => {
                  const selected =
                    (activeSpec.supportedEfforts.includes(reasoning)
                      ? reasoning
                      : activeSpec.defaultEffort) === eff;
                  return (
                    <button
                      key={eff}
                      type="button"
                      role="radio"
                      aria-checked={selected}
                      data-crew-def-effort={eff}
                      className={`crew-def-eff-pill ${selected ? "crew-def-eff-pill-active" : ""}`}
                      onClick={() => setReasoning(eff)}
                    >
                      {REASONING_LABELS[eff]}
                    </button>
                  );
                })}
              </div>
            </div>

            <div className="crew-def-field">
              <div className="crew-def-slider-top">
                <span className="crew-def-label">Max concurrent crewmates</span>
                <span className="mono crew-def-slider-val">
                  {maxConcurrent === 0 ? "∞ Unlimited" : maxConcurrent}
                </span>
              </div>
              <div className="concurrency-controls">
                <input
                  type="range"
                  min={1}
                  max={32}
                  step={1}
                  value={maxConcurrent === 0 ? 32 : Math.min(32, Math.max(1, maxConcurrent))}
                  onChange={(e) => {
                    const n = Number(e.target.value);
                    setMaxConcurrent(n);
                    setLastFiniteConcurrent(n);
                  }}
                  className="sp-concurrency-slider"
                  aria-label="Max concurrent crewmates slider"
                />
                <input
                  type="number"
                  min={1}
                  max={256}
                  step={1}
                  data-crew-def-concurrent-input
                  className="concurrency-num-input mono"
                  value={maxConcurrent === 0 ? "" : String(maxConcurrent)}
                  placeholder="∞"
                  aria-label="Max concurrent crewmates number"
                  onChange={(e) => {
                    const raw = e.target.value.trim();
                    if (raw === "") {
                      setMaxConcurrent(0);
                      return;
                    }
                    const parsed = Number.parseInt(raw, 10);
                    if (Number.isFinite(parsed) && parsed >= 1) {
                      const clamped = Math.min(256, parsed);
                      setMaxConcurrent(clamped);
                      setLastFiniteConcurrent(clamped);
                    }
                  }}
                />
                <button
                  type="button"
                  data-action="toggle-unlimited-crew"
                  aria-pressed={maxConcurrent === 0}
                  className={`concurrency-inf-btn ${maxConcurrent === 0 ? "concurrency-inf-btn-active" : ""}`}
                  onClick={() => {
                    if (maxConcurrent === 0) {
                      setMaxConcurrent(Math.max(1, lastFiniteConcurrent));
                    } else {
                      setLastFiniteConcurrent(maxConcurrent);
                      setMaxConcurrent(0);
                    }
                  }}
                  title="Run all crewmates concurrently with no queue cap"
                >
                  ∞ Unlimited
                </button>
              </div>
            </div>

            <label className="crew-def-toggle">
              <span>Allow Captain &amp; crewmates to override per spawn</span>
              <input
                type="checkbox"
                checked={allowOverride}
                onChange={(e) => setAllowOverride(e.target.checked)}
              />
            </label>
          </div>

          {canEditRoleRouting && (
            <div
              className="role-routing-section"
              ref={routingSectionRef}
              data-role-routing-editor
            >
              <div className="role-routing-head">
                <div>
                  <div className="crew-def-title-row">
                    <span className="crew-def-title">Specialist role routing</span>
                    <span className="crew-def-scope">This room</span>
                  </div>
                  <p className="crew-def-sub">
                    Add multiple models or wildcards per role. One spawn always creates one crewmate.
                  </p>
                </div>
                {draftRouting.roles.length > 0 && (
                  <button
                    type="button"
                    className="bench-link-btn"
                    onClick={() => {
                      setDraftRouting((prev) => ({ ...prev, roles: [] }));
                      setRoutingDirty(true);
                    }}
                  >
                    Clear all
                  </button>
                )}
              </div>

              <div className="role-routing-list">
                {SPECIALIST_ROLES.map((role) => {
                  const rule = getRoleRule(role);
                  const liveCount = crew.filter(
                    (w) =>
                      w.role === role &&
                      w.state !== "merged" &&
                      w.state !== "aborted" &&
                      w.state !== "failed",
                  ).length;
                  const offProfile = countOffProfileCrew(
                    rule,
                    draftRouting.approved_free_models,
                    crew,
                    Boolean(draftRouting.allow_any_free_models),
                  );
                  const preview = previewNextRoleModel(
                    rule,
                    draftRouting.approved_free_models,
                    liveModels,
                    planUsage,
                    crew,
                    role === "reviewer" ? authorProviderForReviewer : null,
                    Boolean(draftRouting.allow_any_free_models),
                  );
                  const isAdding = addingRole === role;

                  return (
                    <div
                      key={role}
                      className={`rr-card ${rule.entries.length > 0 ? "rr-card-active" : ""}`}
                      data-role-card={role}
                    >
                      <div className="rr-card-top">
                        <div className="rr-role-left">
                          <span className={`role-tag role-${role}`}>
                            {WORKER_ROLE_LABELS[role]}
                          </span>
                          {liveCount > 0 && (
                            <span className="rr-live-badge mono">{liveCount} live</span>
                          )}
                          {offProfile > 0 && (
                            <span
                              className="rr-off-profile mono"
                              title="Existing live crewmates were spawned under an older model rule"
                            >
                              {offProfile} off-profile
                            </span>
                          )}
                        </div>

                        <div className="rr-role-controls">
                          {rule.entries.length > 0 && (
                            <select
                              className="rr-strategy-select"
                              aria-label={`${WORKER_ROLE_LABELS[role]} strategy`}
                              title={roleStrategyHint(rule.strategy)}
                              value={rule.strategy}
                              onChange={(e) =>
                                patchRoleRule(role, (prev) => ({
                                  ...prev,
                                  strategy: e.target.value as RoleStrategy,
                                }))
                              }
                            >
                              <option value="pool">Pool — balance load</option>
                              <option value="council">Council — spread providers</option>
                              <option value="cheapest">Cheapest — lowest cost</option>
                            </select>
                          )}
                          <button
                            type="button"
                            className="rr-add-btn"
                            data-action={`add-role-entry-${role}`}
                            onClick={() => openAdderForRole(role)}
                          >
                            {isAdding ? "Done" : "+ Add"}
                          </button>
                        </div>
                      </div>

                      {rule.entries.length === 0 ? (
                        <div className="rr-inherit-line">
                          Uses Crew default ({effSpec.label} ·{" "}
                          {REASONING_LABELS[effectiveDefaults.default_reasoning]})
                        </div>
                      ) : (
                        <>
                          <div className="rr-chips-row">
                            {rule.entries.map((entry) => {
                              const isWildcard = entry.selector.kind === "match";
                              return (
                                <span
                                  key={entry.id}
                                  className={`rr-chip ${isWildcard ? "rr-chip-wildcard" : ""}`}
                                >
                                  <span>{formatRoleEntryChip(entry, liveModels)}</span>
                                  <button
                                    type="button"
                                    className="rr-chip-rm"
                                    aria-label={`Remove ${formatRoleEntryChip(entry, liveModels)}`}
                                    onClick={() =>
                                      patchRoleRule(role, (prev) => ({
                                        ...prev,
                                        entries: prev.entries.filter((e) => e.id !== entry.id),
                                      }))
                                    }
                                  >
                                    ×
                                  </button>
                                </span>
                              );
                            })}
                          </div>

                          <div className="rr-strategy-caption">
                            {roleStrategyHint(rule.strategy)}
                          </div>

                          {preview && (
                            <div
                              className={`rr-next-line mono ${preview.ok ? "" : "is-warn"}`}
                              data-role-next={role}
                            >
                              {preview.ok
                                ? `Next spawn: ${preview.modelLabel} · ${REASONING_LABELS[preview.effort]}`
                                : `⚠ ${preview.reason}`}
                            </div>
                          )}

                          {role === "reviewer" && (
                            <label className="rr-cross-prov">
                              <input
                                type="checkbox"
                                checked={Boolean(rule.avoid_author_provider)}
                                onChange={(e) =>
                                  patchRoleRule(role, (prev) => ({
                                    ...prev,
                                    avoid_author_provider: e.target.checked,
                                  }))
                                }
                              />
                              <span>Prefer a different provider than the author</span>
                            </label>
                          )}
                        </>
                      )}

                      {isAdding && (
                        <div className="rr-adder" data-role-adder={role}>
                          <div className="rr-adder-mode">
                            <button
                              type="button"
                              className={`bench-mode-btn ${addMode === "exact" ? "active" : ""}`}
                              onClick={() => setAddMode("exact")}
                            >
                              Exact model
                            </button>
                            <button
                              type="button"
                              className={`bench-mode-btn ${addMode === "wildcard" ? "active" : ""}`}
                              onClick={() => setAddMode("wildcard")}
                            >
                              Wildcard
                            </button>
                          </div>

                          {addMode === "exact" ? (
                            <div className="rr-adder-row">
                              <select
                                className="rt-select"
                                aria-label="Entry provider"
                                value={addProvider}
                                onChange={(e) => {
                                  const nextP = e.target.value as ProviderPlan;
                                  const defS = defaultModelSpec(nextP, liveModels);
                                  setAddProvider(nextP);
                                  setAddModel(defS.id);
                                  setAddEffort(defS.defaultEffort);
                                }}
                              >
                                {selectablePlans.map((p) => (
                                  <option key={p.id} value={p.id}>
                                    {p.label}
                                  </option>
                                ))}
                              </select>
                              <select
                                className="rt-select"
                                aria-label="Entry model"
                                value={addProvModels.length > 0 ? addModelSpec.id : ""}
                                onChange={(e) => {
                                  const sp = findModelSpec(addProvider, e.target.value, liveModels);
                                  setAddModel(sp.id);
                                  if (!sp.supportedEfforts.includes(addEffort)) {
                                    setAddEffort(sp.defaultEffort);
                                  }
                                }}
                              >
                                {addProvModels.map((m) => (
                                  <option key={m.id} value={m.id}>
                                    {m.label}
                                  </option>
                                ))}
                              </select>
                              <select
                                className="rt-select rr-eff-sel"
                                aria-label="Entry effort"
                                value={
                                  addModelSpec.supportedEfforts.includes(addEffort)
                                    ? addEffort
                                    : addModelSpec.defaultEffort
                                }
                                onChange={(e) =>
                                  setAddEffort(e.target.value as ReasoningEffort)
                                }
                              >
                                {addModelSpec.supportedEfforts.map((eff) => (
                                  <option key={eff} value={eff}>
                                    {REASONING_LABELS[eff]}
                                  </option>
                                ))}
                              </select>
                              <button
                                type="button"
                                className="rr-commit-btn"
                                data-action="commit-role-entry"
                                onClick={() => commitAddEntry(role)}
                              >
                                Add
                              </button>
                            </div>
                          ) : (
                            <div className="rr-adder-row">
                              <select
                                className="rt-select"
                                aria-label="Wildcard cost tier"
                                value={addTier}
                                onChange={(e) => setAddTier(e.target.value as CostTier | "any")}
                              >
                                <option value="free">Any free</option>
                                <option value="cheap">Any cheap</option>
                                <option value="standard">Any standard</option>
                                <option value="any">Any connected</option>
                              </select>
                              <select
                                className="rt-select"
                                aria-label="Wildcard provider scope"
                                value={addWildcardProv}
                                onChange={(e) =>
                                  setAddWildcardProv(e.target.value as ProviderPlan | "any")
                                }
                              >
                                <option value="any">Any plan</option>
                                {selectablePlans.map((p) => (
                                  <option key={p.id} value={p.id}>
                                    {p.label} only
                                  </option>
                                ))}
                              </select>
                              <select
                                className="rt-select rr-eff-sel"
                                aria-label="Wildcard effort"
                                value={addEffort}
                                onChange={(e) =>
                                  setAddEffort(e.target.value as ReasoningEffort)
                                }
                              >
                                {(["low", "medium", "high", "xhigh", "max"] as const).map(
                                  (eff) => (
                                    <option key={eff} value={eff}>
                                      {REASONING_LABELS[eff]}
                                    </option>
                                  ),
                                )}
                              </select>
                              <button
                                type="button"
                                className="rr-commit-btn"
                                data-action="commit-role-entry"
                                onClick={() => commitAddEntry(role)}
                              >
                                Add
                              </button>
                            </div>
                          )}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>

              <div className="rr-free-box" data-free-models-policy>
                <div className="rr-free-head">
                  <span className="rr-free-label">Free models</span>
                  <div className="bench-mode-seg" role="group" aria-label="Free model policy">
                    <button
                      type="button"
                      data-action="free-policy-any"
                      className={`bench-mode-btn ${draftRouting.allow_any_free_models ? "active" : ""}`}
                      onClick={() => {
                        setDraftRouting((prev) => ({ ...prev, allow_any_free_models: true }));
                        setRoutingDirty(true);
                      }}
                    >
                      Any free
                    </button>
                    <button
                      type="button"
                      data-action="free-policy-approved"
                      className={`bench-mode-btn ${!draftRouting.allow_any_free_models ? "active" : ""}`}
                      onClick={() => {
                        setDraftRouting((prev) => ({ ...prev, allow_any_free_models: false }));
                        setFreeExpanded(true);
                        setRoutingDirty(true);
                      }}
                    >
                      Only approved ({draftRouting.approved_free_models.length})
                    </button>
                  </div>
                </div>
                {draftRouting.allow_any_free_models ? (
                  <div className="rr-free-any-row">
                    <p className="rr-free-hint">
                      Any connected free (<code>:free</code> / zero-cost) model matches
                      &ldquo;Any free&rdquo; automatically.
                    </p>
                    <button
                      type="button"
                      className="bench-link-btn"
                      onClick={() => setFreeExpanded((v) => !v)}
                    >
                      {freeExpanded ? "Hide extras" : "Pin extra IDs"}
                    </button>
                  </div>
                ) : null}
                {(freeExpanded || !draftRouting.allow_any_free_models) && (
                  <div className="rr-free-body">
                    {!draftRouting.allow_any_free_models && (
                      <p className="rr-free-hint">
                        Only the models checked below can match &ldquo;Any free&rdquo;. Switch to
                        <strong> Any free</strong> above to match any free endpoint automatically.
                      </p>
                    )}
                    <div className="rr-free-pills">
                      {suggestedFreeModels.map((mid) => {
                        const on = draftRouting.approved_free_models.some(
                          (m) => m.toLowerCase() === mid.toLowerCase(),
                        );
                        return (
                          <button
                            key={mid}
                            type="button"
                            className={`rr-free-pill mono ${on ? "active" : ""}`}
                            onClick={() => toggleApprovedFree(mid)}
                          >
                            {on ? "✓ " : "+ "}
                            {mid}
                          </button>
                        );
                      })}
                    </div>
                    <div className="rr-free-custom">
                      <input
                        type="text"
                        className="bench-search-input rr-free-input"
                        value={customFreeInput}
                        onChange={(e) => setCustomFreeInput(e.target.value)}
                        placeholder="Add model ID (e.g. openrouter/...:free)"
                      />
                      <button
                        type="button"
                        className="rr-commit-btn"
                        onClick={() => {
                          if (customFreeInput.trim()) {
                            toggleApprovedFree(customFreeInput.trim());
                            setCustomFreeInput("");
                          }
                        }}
                      >
                        Approve
                      </button>
                    </div>
                  </div>
                )}
              </div>
            </div>
          )}

          {err && <div className="m-banner m-banner-err">{err}</div>}

          <div className="crew-def-foot">
            <button
              type="button"
              className="btn-pill btn-pill-subtle"
              onClick={() => setOpen(false)}
            >
              Cancel
            </button>
            <button
              type="submit"
              className="btn-pill btn-pill-accent"
              data-action="save-crew-defaults"
              disabled={busy}
            >
              {busy
                ? "Saving..."
                : routingDirty
                  ? "Save defaults & routing"
                  : project
                    ? `Save for ${project.name}`
                    : "Save global default"}
            </button>
          </div>
        </form>
      )}
    </div>
  );
}
