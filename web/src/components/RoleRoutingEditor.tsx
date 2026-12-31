import { useMemo, useState } from "react";
import {
  PROVIDER_PLANS,
  REASONING_LABELS,
  SPECIALIST_ROLES,
  WORKER_ROLE_LABELS,
  defaultModelSpec,
  findModelSpec,
  modelsForProvider,
  type CostTier,
  type LiveModelInfo,
  type PlanUsageSummary,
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
  type LiveCrewRoutingRef,
} from "../lib/progress";

type SpecialistRole = Exclude<WorkerRole, "general">;

interface Props {
  readonly value: RoleRoutingConfig;
  readonly onChange: (next: RoleRoutingConfig) => void;
  /** What a role without models of its own runs on. */
  readonly crewDefaults: WorkerDefaults;
  readonly liveModels: readonly LiveModelInfo[];
  readonly planUsage: readonly PlanUsageSummary[];
  readonly crew?: readonly LiveCrewRoutingRef[];
  readonly captainProvider?: ProviderPlan | undefined;
}

const NO_CREW: readonly LiveCrewRoutingRef[] = [];
const WILDCARD_EFFORTS = ["low", "medium", "high", "xhigh", "max"] as const;

const DEFAULT_STRATEGY_FOR_ROLE: Record<SpecialistRole, RoleStrategy> = {
  scout: "cheapest",
  researcher: "council",
  implementer: "council",
  reviewer: "council",
  evaluator: "pool",
};

function isLive(worker: LiveCrewRoutingRef): boolean {
  return worker.state !== "merged" && worker.state !== "aborted" && worker.state !== "failed";
}

function ruleFor(config: RoleRoutingConfig, role: SpecialistRole): RoleRouting {
  return (
    config.roles.find((r) => r.role === role) ?? {
      role,
      strategy: DEFAULT_STRATEGY_FOR_ROLE[role],
      entries: [],
      avoid_author_provider: role === "reviewer",
    }
  );
}

/** The config with one role changed. A role without models is left out, so it follows the crew default. */
function withRule(config: RoleRoutingConfig, rule: RoleRouting): RoleRoutingConfig {
  const byRole = new Map(config.roles.map((r) => [r.role, r]));
  byRole.set(rule.role, rule);
  return {
    ...config,
    roles: SPECIALIST_ROLES.map((role) => byRole.get(role)).filter(
      (r): r is RoleRouting => r !== undefined && r.entries.length > 0,
    ),
  };
}

/**
 * Sets which models agents may start for each specialist role, and which free models count. It holds no
 * copy of the config: Settings edits the global defaults with it, and a Captain's Crew menu its own roles.
 */
export function RoleRoutingEditor({
  value,
  onChange,
  crewDefaults,
  liveModels,
  planUsage,
  crew = NO_CREW,
  captainProvider,
}: Props) {
  const [addingRole, setAddingRole] = useState<SpecialistRole | null>(null);
  const [addMode, setAddMode] = useState<"exact" | "wildcard">("exact");
  const [addProvider, setAddProvider] = useState<ProviderPlan>(crewDefaults.default_provider);
  const [addModel, setAddModel] = useState<string>(crewDefaults.default_model);
  const [addTier, setAddTier] = useState<CostTier | "any">("cheap");
  const [addWildcardProv, setAddWildcardProv] = useState<ProviderPlan | "any">("any");
  const [addEffort, setAddEffort] = useState<ReasoningEffort>("medium");
  const [freeExpanded, setFreeExpanded] = useState(false);
  const [customFreeInput, setCustomFreeInput] = useState("");

  const allowAnyFree = Boolean(value.allow_any_free_models);
  const defaultSpec = findModelSpec(
    crewDefaults.default_provider,
    crewDefaults.default_model,
    liveModels,
  );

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
    const impl = crew.find((w) => w.role === "implementer" && isLive(w) && w.provider);
    return impl?.provider ?? captainProvider ?? null;
  }, [crew, captainProvider]);

  const suggestedFreeModels = useMemo(() => {
    const byKey = new Map<string, string>();
    for (const m of liveModels) {
      const low = m.id.toLowerCase();
      if (low.includes(":free") || low.includes("flash") || low.includes("hydrogen")) {
        byKey.set(low, byKey.get(low) ?? m.id);
      }
    }
    for (const id of ["gemini-4-hydrogen", "gemini-helium", ...value.approved_free_models]) {
      const low = id.toLowerCase();
      byKey.set(low, byKey.get(low) ?? id);
    }
    const approved = new Set(value.approved_free_models.map((m) => m.toLowerCase()));
    const ids = Array.from(byKey.entries());
    return [
      ...ids.filter(([low]) => approved.has(low)),
      ...ids.filter(([low]) => !approved.has(low)).slice(0, 8),
    ].map(([, id]) => id);
  }, [liveModels, value.approved_free_models]);

  function patchRule(role: SpecialistRole, patch: Partial<RoleRouting>) {
    onChange(withRule(value, { ...ruleFor(value, role), ...patch }));
  }

  function openAdder(role: SpecialistRole) {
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
      return;
    }
    const prov = selectablePlans[0]?.id ?? crewDefaults.default_provider;
    const spec = defaultModelSpec(prov, liveModels);
    setAddMode("exact");
    setAddProvider(prov);
    setAddModel(spec.id);
    setAddEffort(role === "reviewer" ? "high" : spec.defaultEffort);
  }

  function commitEntry(role: SpecialistRole) {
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
    const rule = ruleFor(value, role);
    const next = withRule(value, { ...rule, entries: [...rule.entries, entry] });
    // why: "Any free" with nothing approved would match no model at all
    const opensFree =
      addMode === "wildcard" &&
      addTier === "free" &&
      !allowAnyFree &&
      value.approved_free_models.length === 0;
    onChange(opensFree ? { ...next, allow_any_free_models: true } : next);
    setAddingRole(null);
  }

  function toggleApprovedFree(modelId: string) {
    const clean = modelId.trim();
    if (!clean) {
      return;
    }
    const low = clean.toLowerCase();
    const rest = value.approved_free_models.filter((m) => m.toLowerCase() !== low);
    onChange({
      ...value,
      approved_free_models:
        rest.length < value.approved_free_models.length
          ? rest
          : [...value.approved_free_models, clean],
    });
  }

  function approveTyped() {
    if (customFreeInput.trim()) {
      toggleApprovedFree(customFreeInput);
      setCustomFreeInput("");
    }
  }

  return (
    <div className="rr-editor" data-role-routing-editor>
      <div className="rr-intro">
        <p className="rr-hint">
          Pick the models or wildcards agents may start for each role. Researchers and Implementers
          diversify across providers.
        </p>
        {value.roles.length > 0 && (
          <button
            type="button"
            className="bench-link-btn"
            data-action="clear-all-roles"
            onClick={() => onChange({ ...value, roles: [] })}
          >
            Clear all
          </button>
        )}
      </div>

      <div className="role-routing-list">
        {SPECIALIST_ROLES.map((role) => {
          const rule = ruleFor(value, role);
          const liveCount = crew.filter((w) => w.role === role && isLive(w)).length;
          const offProfile = countOffProfileCrew(
            rule,
            value.approved_free_models,
            crew,
            allowAnyFree,
          );
          const preview = previewNextRoleModel(
            rule,
            value.approved_free_models,
            liveModels,
            planUsage,
            crew,
            role === "reviewer" ? authorProviderForReviewer : null,
            allowAnyFree,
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
                  <span className={`role-tag role-${role}`}>{WORKER_ROLE_LABELS[role]}</span>
                  {liveCount > 0 && <span className="rr-live-badge">{liveCount} live</span>}
                  {offProfile > 0 && (
                    <span
                      className="rr-off-profile"
                      title="Started before these models were chosen, so they keep the model they have"
                    >
                      {offProfile} on another model
                    </span>
                  )}
                </div>
                <button
                  type="button"
                  className="rr-add-btn"
                  data-action={`add-role-entry-${role}`}
                  aria-expanded={isAdding}
                  onClick={() => openAdder(role)}
                >
                  {isAdding ? "Close" : "+ Add"}
                </button>
              </div>

              {rule.entries.length === 0 ? (
                <div className="rr-inherit-line">
                  Uses the crew default ({defaultSpec.label} ·{" "}
                  {REASONING_LABELS[crewDefaults.default_reasoning]})
                </div>
              ) : (
                <>
                  <div className="rr-chips-row">
                    {rule.entries.map((entry) => {
                      const label = formatRoleEntryChip(entry, liveModels);
                      return (
                        <span
                          key={entry.id}
                          className={`rr-chip ${entry.selector.kind === "match" ? "rr-chip-wildcard" : ""}`}
                        >
                          <span>{label}</span>
                          <button
                            type="button"
                            className="rr-chip-rm"
                            aria-label={`Remove ${label}`}
                            onClick={() =>
                              patchRule(role, {
                                entries: rule.entries.filter((e) => e.id !== entry.id),
                              })
                            }
                          >
                            ×
                          </button>
                        </span>
                      );
                    })}
                  </div>

                  {preview && !preview.ok && (
                    <div className="rr-next-line is-warn" data-role-next={role}>
                      ⚠ {preview.reason}
                    </div>
                  )}

                  {role === "reviewer" && (
                    <label className="rr-cross-prov">
                      <input
                        type="checkbox"
                        checked={Boolean(rule.avoid_author_provider)}
                        onChange={(e) =>
                          patchRule(role, { avoid_author_provider: e.target.checked })
                        }
                      />
                      <span>Prefer a different provider than the author</span>
                    </label>
                  )}
                </>
              )}

              {isAdding && (
                <div className="rr-adder" data-role-adder={role}>
                  <div className="bench-mode-seg" role="group" aria-label="Kind of rule">
                    <button
                      type="button"
                      className={`bench-mode-btn ${addMode === "exact" ? "active" : ""}`}
                      aria-pressed={addMode === "exact"}
                      onClick={() => setAddMode("exact")}
                    >
                      Exact model
                    </button>
                    <button
                      type="button"
                      className={`bench-mode-btn ${addMode === "wildcard" ? "active" : ""}`}
                      aria-pressed={addMode === "wildcard"}
                      onClick={() => setAddMode("wildcard")}
                    >
                      Wildcard
                    </button>
                  </div>

                  <div className="rr-adder-row">
                    {addMode === "exact" ? (
                      <>
                        <select
                          className="rt-select"
                          aria-label="Entry provider"
                          value={addProvider}
                          onChange={(e) => {
                            const prov = e.target.value as ProviderPlan;
                            const spec = defaultModelSpec(prov, liveModels);
                            setAddProvider(prov);
                            setAddModel(spec.id);
                            setAddEffort(spec.defaultEffort);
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
                            const spec = findModelSpec(addProvider, e.target.value, liveModels);
                            setAddModel(spec.id);
                            if (!spec.supportedEfforts.includes(addEffort)) {
                              setAddEffort(spec.defaultEffort);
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
                          className="rt-select"
                          aria-label="Entry effort"
                          value={
                            addModelSpec.supportedEfforts.includes(addEffort)
                              ? addEffort
                              : addModelSpec.defaultEffort
                          }
                          onChange={(e) => setAddEffort(e.target.value as ReasoningEffort)}
                        >
                          {addModelSpec.supportedEfforts.map((eff) => (
                            <option key={eff} value={eff}>
                              {REASONING_LABELS[eff]}
                            </option>
                          ))}
                        </select>
                      </>
                    ) : (
                      <>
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
                          className="rt-select"
                          aria-label="Wildcard effort"
                          value={addEffort}
                          onChange={(e) => setAddEffort(e.target.value as ReasoningEffort)}
                        >
                          {WILDCARD_EFFORTS.map((eff) => (
                            <option key={eff} value={eff}>
                              {REASONING_LABELS[eff]}
                            </option>
                          ))}
                        </select>
                      </>
                    )}
                    <button
                      type="button"
                      className="rr-commit-btn"
                      data-action="commit-role-entry"
                      onClick={() => commitEntry(role)}
                    >
                      Add
                    </button>
                  </div>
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
              className={`bench-mode-btn ${allowAnyFree ? "active" : ""}`}
              aria-pressed={allowAnyFree}
              onClick={() => onChange({ ...value, allow_any_free_models: true })}
            >
              Any free
            </button>
            <button
              type="button"
              data-action="free-policy-approved"
              className={`bench-mode-btn ${!allowAnyFree ? "active" : ""}`}
              aria-pressed={!allowAnyFree}
              onClick={() => onChange({ ...value, allow_any_free_models: false })}
            >
              Only approved ({value.approved_free_models.length})
            </button>
          </div>
        </div>
        <div className="rr-free-body">
          <div className="rr-intro">
            <p className="rr-hint">
              {allowAnyFree
                ? "Every free model you are connected to matches an “Any free” rule."
                : "Only the models you tick here match an “Any free” rule."}
            </p>
            {allowAnyFree && (
              <button
                type="button"
                className="bench-link-btn"
                aria-expanded={freeExpanded}
                onClick={() => setFreeExpanded((v) => !v)}
              >
                {freeExpanded ? "Hide extra models" : "Add extra models"}
              </button>
            )}
          </div>
          {(freeExpanded || !allowAnyFree) && (
            <>
              <div className="rr-free-pills">
                {suggestedFreeModels.map((mid) => {
                  const on = value.approved_free_models.some(
                    (m) => m.toLowerCase() === mid.toLowerCase(),
                  );
                  return (
                    <button
                      key={mid}
                      type="button"
                      className={`rr-free-pill ${on ? "active" : ""}`}
                      aria-pressed={on}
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
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      // why: Enter would save the whole form around this field
                      e.preventDefault();
                      approveTyped();
                    }
                  }}
                  aria-label="Model id to approve"
                  placeholder="Another model id, such as openrouter/…:free"
                />
                <button type="button" className="rr-add-btn" onClick={approveTyped}>
                  Approve
                </button>
              </div>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
