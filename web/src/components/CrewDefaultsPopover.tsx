import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import {
  PROVIDER_PLANS,
  REASONING_LABELS,
  defaultModelSpec,
  findModelSpec,
  modelsForProvider,
  providerLabel,
  type LiveModelInfo,
  type PlanUsageSummary,
  type Project,
  type ProviderPlan,
  type ReasoningEffort,
  type RoleRoutingConfig,
  type RoleRoutingSource,
  type WorkerDefaults,
} from "../api/types";
import {
  EMPTY_ROLE_ROUTING,
  countConfiguredRoles,
  sameRoleRouting,
  type LiveCrewRoutingRef,
} from "../lib/progress";
import { RoleRoutingEditor } from "./RoleRoutingEditor";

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
  readonly captainName?: string | undefined;
  readonly hillclimbEnabled?: boolean | undefined;
  readonly captainProvider?: ProviderPlan | undefined;
  readonly crew?: readonly LiveCrewRoutingRef[];
  /** The roles this Captain works with, its own or the global ones; null while they have not been read. */
  readonly roleRouting?: RoleRoutingConfig | null | undefined;
  readonly roleRoutingSource?: RoleRoutingSource | null | undefined;
  /** The global default roles; null while they have not been read, or when the daemon knows none. */
  readonly defaultRoleRouting?: RoleRoutingConfig | null | undefined;
  readonly onSaveRoleRouting?:
    | ((config: RoleRoutingConfig, missionId: string) => Promise<void>)
    | undefined;
  readonly onSaveDefaultRoleRouting?: ((config: RoleRoutingConfig) => Promise<void>) | undefined;
  readonly onResetRoleRouting?: ((missionId: string) => Promise<void>) | undefined;
  readonly openSignal?: number | undefined;
}

export function CrewDefaultsPopover({
  project,
  globalDefaults,
  effectiveDefaults,
  liveModels,
  planUsage,
  onSaveDefaults,
  onResetProjectDefaults,
  missionId,
  captainName,
  hillclimbEnabled = false,
  captainProvider,
  crew = [],
  roleRouting,
  roleRoutingSource,
  defaultRoleRouting,
  onSaveRoleRouting,
  onSaveDefaultRoleRouting,
  onResetRoleRouting,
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
    roleRouting ?? EMPTY_ROLE_ROUTING,
  );
  const [routingDirty, setRoutingDirty] = useState(false);
  const [routingBusy, setRoutingBusy] = useState<"global" | "reset" | null>(null);
  const [routingNote, setRoutingNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [resetting, setResetting] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const anchorRef = useRef<HTMLDivElement | null>(null);
  const routingSectionRef = useRef<HTMLDivElement | null>(null);
  const wasOpenRef = useRef(false);
  const lastOpenSignalRef = useRef(openSignal ?? 0);

  const hasProjectOverride = Boolean(project?.worker_defaults);
  const canEditRoleRouting = Boolean(hillclimbEnabled && missionId && onSaveRoleRouting);
  const activeRoleRuleCount = hillclimbEnabled ? countConfiguredRoles(roleRouting) : 0;
  const captain = captainName?.trim() || "this Captain";
  const hasRoleOverride = roleRoutingSource !== "global";
  const routingLoading = roleRouting === null;
  // why: a room with roles of its own is marked in the header; one that follows the global roles is not special
  const customised = hasProjectOverride || (activeRoleRuleCount > 0 && hasRoleOverride);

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
    setRoutingDirty(false);
    setRoutingNote(null);
    setErr(null);
  }, [
    open,
    project?.id,
    effectiveDefaults.default_provider,
    effectiveDefaults.default_model,
    effectiveDefaults.default_reasoning,
    effectiveDefaults.allow_agent_override,
    effectiveDefaults.max_concurrent_workers,
  ]);

  // why: the roles can arrive, or change elsewhere, while the popover is open. An edit under way is kept.
  useEffect(() => {
    if (!routingDirty) {
      setDraftRouting(roleRouting ?? EMPTY_ROLE_ROUTING);
    }
  }, [open, routingDirty, roleRouting]);

  // why: a draft made for one Captain must never be saved to the next one shown in this header
  const draftMissionRef = useRef(missionId);
  useEffect(() => {
    if (draftMissionRef.current !== missionId) {
      draftMissionRef.current = missionId;
      setOpen(false);
      setRoutingDirty(false);
    }
  }, [missionId]);

  useEffect(() => {
    if (!open) {
      return;
    }
    function onDocClick(e: MouseEvent) {
      // why: a stray click beside the popover would throw away roles that took a while to set
      if (!routingDirty && anchorRef.current && !anchorRef.current.contains(e.target as Node)) {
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
  }, [open, routingDirty]);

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

  const resolvedReasoning = activeSpec.supportedEfforts.includes(reasoning)
    ? reasoning
    : activeSpec.defaultEffort;
  const defaultsDirty =
    provider !== effectiveDefaults.default_provider ||
    model !== effectiveDefaults.default_model ||
    reasoning !== effectiveDefaults.default_reasoning ||
    allowOverride !== effectiveDefaults.allow_agent_override ||
    maxConcurrent !== (effectiveDefaults.max_concurrent_workers ?? 0);
  const matchesGlobalRoles =
    !routingLoading &&
    (defaultRoleRouting
      ? sameRoleRouting(draftRouting, defaultRoleRouting)
      : !hasRoleOverride && !routingDirty);

  async function handleSave(e: FormEvent) {
    e.preventDefault();
    if (busy) {
      return;
    }
    setErr(null);
    setBusy(true);
    try {
      const savesRoles = canEditRoleRouting && routingDirty;
      // why: saving roles alone must not pin this project to today's crew defaults
      if (defaultsDirty || !savesRoles) {
        await onSaveDefaults({
          default_provider: provider,
          default_model: providerModels.length > 0 ? activeSpec.id : model,
          default_reasoning: resolvedReasoning,
          allow_agent_override: allowOverride,
          max_concurrent_workers: maxConcurrent,
        });
      }
      if (savesRoles && onSaveRoleRouting && missionId) {
        await onSaveRoleRouting(draftRouting, missionId);
        setRoutingDirty(false);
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

  async function handleSaveGlobalRoles() {
    if (!onSaveDefaultRoleRouting || routingBusy) {
      return;
    }
    setErr(null);
    setRoutingNote(null);
    setRoutingBusy("global");
    try {
      await onSaveDefaultRoleRouting(draftRouting);
      if (!hasRoleOverride) {
        setRoutingDirty(false);
      }
      setRoutingNote(
        hasRoleOverride
          ? `Saved as the global default. ${captain} keeps its own copy until you reset it to global.`
          : "Saved as the global default for every Hillclimb Captain without its own roles.",
      );
    } catch (eObj) {
      setErr(eObj instanceof Error ? eObj.message : "Failed saving the global default roles.");
    } finally {
      setRoutingBusy(null);
    }
  }

  async function handleResetRoles() {
    if (!onResetRoleRouting || !missionId || routingBusy) {
      return;
    }
    setErr(null);
    setRoutingNote(null);
    setRoutingBusy("reset");
    try {
      await onResetRoleRouting(missionId);
      setRoutingDirty(false);
      setRoutingNote(`${captain} now follows your global Hillclimb roles.`);
    } catch (eObj) {
      setErr(eObj instanceof Error ? eObj.message : "Failed resetting the roles to global.");
    } finally {
      setRoutingBusy(null);
    }
  }

  return (
    <div className="crew-def-anchor" ref={anchorRef}>
      <button
        type="button"
        className={`crew-def-trigger ${open ? "crew-def-trigger-open" : ""} ${customised ? "crew-def-trigger-custom" : ""}`}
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
          className={`crew-def-dot ${customised ? "crew-def-dot-custom" : ""}`}
          aria-hidden="true"
        />
        <span className="crew-def-trigger-label">Crew:</span>
        <span className="crew-def-trigger-val">{effSpec.label}</span>
        <span className="crew-def-trigger-eff">
          {REASONING_LABELS[effectiveDefaults.default_reasoning]}
        </span>
        {activeRoleRuleCount > 0 && (
          <span className="crew-def-trigger-roles">
            · {activeRoleRuleCount} role{activeRoleRuleCount === 1 ? "" : "s"}
          </span>
        )}
      </button>

      {open && (
        <form
          className={`crew-def-popover ${canEditRoleRouting ? "crew-def-popover-wide" : ""}`}
          data-crew-defaults-popover
          onSubmit={(e) => void handleSave(e)}
        >
          <div className="crew-def-scroll">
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
              <div className="role-routing-section" ref={routingSectionRef}>
                <div className="role-routing-head">
                  <div>
                    <div className="crew-def-title-row">
                      <span className="crew-def-title">Specialist role routing</span>
                      {!routingLoading && (
                        <span
                          className={`crew-def-scope ${hasRoleOverride ? "crew-def-scope-custom" : ""}`}
                          data-role-routing-scope={hasRoleOverride ? "captain" : "global"}
                        >
                          {hasRoleOverride ? `Custom for ${captain}` : "Inheriting global"}
                        </span>
                      )}
                    </div>
                    <p className="crew-def-sub">
                      {hasRoleOverride
                        ? `${captain} uses its own roles. Changes to the global Hillclimb defaults do not reach it.`
                        : "Inheriting your global Hillclimb defaults. Edit any role to customize just this Captain, or update global defaults in Settings."}
                    </p>
                  </div>
                  {hasRoleOverride && !routingLoading && onResetRoleRouting && (
                    <button
                      type="button"
                      className="btn-pill btn-pill-subtle"
                      data-action="reset-role-routing"
                      disabled={routingBusy !== null || busy}
                      onClick={() => void handleResetRoles()}
                    >
                      {routingBusy === "reset" ? "Resetting..." : "Reset to global"}
                    </button>
                  )}
                </div>
                {routingLoading ? (
                  <p className="rr-hint" role="status" data-role-routing-loading>
                    Loading the roles {captain} uses…
                  </p>
                ) : (
                  <RoleRoutingEditor
                    value={draftRouting}
                    onChange={(next) => {
                      setDraftRouting(next);
                      setRoutingDirty(true);
                      setRoutingNote(null);
                    }}
                    crewDefaults={effectiveDefaults}
                    liveModels={liveModels}
                    planUsage={planUsage}
                    crew={crew}
                    captainProvider={captainProvider}
                  />
                )}
              </div>
            )}
          </div>

          <div className="crew-def-foot" data-crew-def-foot>
            {err && <div className="m-banner m-banner-err">{err}</div>}
            {routingNote && !err && (
              <div className="m-banner m-banner-ok" role="status">
                {routingNote}
              </div>
            )}
            {canEditRoleRouting && onSaveDefaultRoleRouting && (
              <button
                type="button"
                className="btn-pill btn-pill-subtle crew-def-foot-global"
                data-action="save-roles-as-global"
                disabled={routingBusy !== null || busy || routingLoading || matchesGlobalRoles}
                title={
                  matchesGlobalRoles
                    ? "These roles are already the global default"
                    : "Every Hillclimb Captain without its own roles will use these"
                }
                onClick={() => void handleSaveGlobalRoles()}
              >
                {routingBusy === "global"
                  ? "Saving..."
                  : matchesGlobalRoles
                    ? "Roles match global default"
                    : "Save roles as global default"}
              </button>
            )}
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
              disabled={busy || routingBusy !== null}
            >
              {busy
                ? "Saving..."
                : routingDirty
                  ? defaultsDirty
                    ? "Save all changes"
                    : `Save roles for ${captain}`
                  : project
                    ? `Save for ${project.name}`
                    : canEditRoleRouting
                      ? "Save crewmate defaults"
                      : "Save global default"}
            </button>
          </div>
        </form>
      )}
    </div>
  );
}
