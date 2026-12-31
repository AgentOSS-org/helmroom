export type ProviderPlan =
  | "claude"
  | "codex"
  | "gemini"
  | "grok"
  | "opencode"
  | "opencode-go"
  | "openrouter";

export type ReasoningEffort = "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max";

export interface ModelSpec {
  readonly id: string;
  readonly label: string;
  readonly provider: ProviderPlan;
  readonly contextWindow: number;
  readonly defaultEffort: ReasoningEffort;
  readonly supportedEfforts: readonly ReasoningEffort[];
  readonly source?: string;
}

export interface LiveModelInfo {
  readonly id: string;
  readonly display_name: string;
  readonly provider: ProviderPlan;
  readonly context_window: number;
  readonly default_effort: ReasoningEffort;
  readonly supported_efforts: readonly ReasoningEffort[];
  readonly source: string;
}

export const PROVIDER_PLANS: readonly {
  readonly id: ProviderPlan;
  readonly label: string;
  readonly defaultEnvVar: string;
}[] = [
  {
    id: "claude",
    label: "Claude",
    defaultEnvVar: "CLAUDE_CODE_OAUTH_TOKEN",
  },
  {
    id: "codex",
    label: "Codex",
    defaultEnvVar: "CODEX_HOME",
  },
  {
    id: "gemini",
    label: "Gemini",
    defaultEnvVar: "",
  },
  {
    id: "grok",
    label: "Grok",
    defaultEnvVar: "GROK_HOME",
  },
  {
    id: "opencode",
    label: "OpenCode",
    defaultEnvVar: "OPENCODE_API_KEY",
  },
  {
    id: "opencode-go",
    label: "OpenCode Go",
    defaultEnvVar: "OPENCODE_API_KEY",
  },
  {
    id: "openrouter",
    label: "OpenRouter",
    defaultEnvVar: "OPENROUTER_API_KEY",
  },
];

export const REASONING_LABELS: Record<ReasoningEffort, string> = {
  off: "Off",
  minimal: "Minimal",
  low: "Low",
  medium: "Medium",
  high: "High",
  xhigh: "XHigh",
  max: "Max",
};

const ALL_EFFORTS: readonly ReasoningEffort[] = [
  "off",
  "minimal",
  "low",
  "medium",
  "high",
  "xhigh",
  "max",
];
const CLAUDE_SONNET_EFFORTS: readonly ReasoningEffort[] = ["low", "medium", "high", "xhigh"];
const CLAUDE_OPUS_EFFORTS: readonly ReasoningEffort[] = ["low", "medium", "high", "xhigh", "max"];
const CLAUDE_HAIKU_EFFORTS: readonly ReasoningEffort[] = ["low", "medium", "high"];
const CODEX_EFFORTS: readonly ReasoningEffort[] = ["low", "medium", "high", "xhigh"];
const CODEX_MINI_EFFORTS: readonly ReasoningEffort[] = ["minimal", "low", "medium", "high"];
const AGY_XHIGH_EFFORTS: readonly ReasoningEffort[] = ["low", "medium", "high", "xhigh"];
const GROK_EFFORTS: readonly ReasoningEffort[] = ["low", "medium", "high", "xhigh"];
const FAST_EFFORTS: readonly ReasoningEffort[] = ["off", "low", "medium", "high"];
const THINK_EFFORTS: readonly ReasoningEffort[] = ["low", "medium", "high", "xhigh", "max"];

export const MODEL_CATALOG: Record<ProviderPlan, readonly ModelSpec[]> = {
  claude: [
    {
      id: "claude-sonnet-4-6",
      label: "Claude Sonnet 4.6",
      provider: "claude",
      contextWindow: 200_000,
      defaultEffort: "medium",
      supportedEfforts: CLAUDE_SONNET_EFFORTS,
    },
    {
      id: "claude-opus-4-6",
      label: "Claude Opus 4.6",
      provider: "claude",
      contextWindow: 200_000,
      defaultEffort: "high",
      supportedEfforts: CLAUDE_OPUS_EFFORTS,
    },
    {
      id: "claude-haiku-4-5",
      label: "Claude Haiku 4.5",
      provider: "claude",
      contextWindow: 200_000,
      defaultEffort: "low",
      supportedEfforts: CLAUDE_HAIKU_EFFORTS,
    },
  ],
  codex: [
    {
      id: "gpt-5.4",
      label: "GPT-5.4",
      provider: "codex",
      contextWindow: 272_000,
      defaultEffort: "medium",
      supportedEfforts: CODEX_EFFORTS,
    },
    {
      id: "gpt-5.3-codex",
      label: "GPT-5.3 Codex",
      provider: "codex",
      contextWindow: 272_000,
      defaultEffort: "high",
      supportedEfforts: CODEX_EFFORTS,
    },
    {
      id: "gpt-5.3-mini",
      label: "GPT-5.3 Mini",
      provider: "codex",
      contextWindow: 200_000,
      defaultEffort: "low",
      supportedEfforts: CODEX_MINI_EFFORTS,
    },
  ],
  gemini: [
    {
      id: "gemini-4-neon",
      label: "Gemini Neon",
      provider: "gemini",
      contextWindow: 512_000,
      defaultEffort: "medium",
      supportedEfforts: AGY_XHIGH_EFFORTS,
    },
    {
      id: "gemini-4-carbon",
      label: "Gemini Carbon",
      provider: "gemini",
      contextWindow: 512_000,
      defaultEffort: "high",
      supportedEfforts: ["low", "medium", "high"],
    },
    {
      id: "gemini-helium",
      label: "Gemini Helium",
      provider: "gemini",
      contextWindow: 512_000,
      defaultEffort: "high",
      supportedEfforts: AGY_XHIGH_EFFORTS,
    },
    {
      id: "gemini-4-hydrogen",
      label: "Gemini Hydrogen",
      provider: "gemini",
      contextWindow: 512_000,
      defaultEffort: "medium",
      supportedEfforts: AGY_XHIGH_EFFORTS,
    },
    {
      id: "gemini-pro-orchestrator",
      label: "Orchestrator",
      provider: "gemini",
      contextWindow: 512_000,
      defaultEffort: "off",
      supportedEfforts: ["off"],
    },
  ],
  grok: [
    {
      id: "grok-4.7",
      label: "Grok 4.7",
      provider: "grok",
      contextWindow: 256_000,
      defaultEffort: "high",
      supportedEfforts: GROK_EFFORTS,
    },
    {
      id: "grok-4.6",
      label: "Grok 4.6",
      provider: "grok",
      contextWindow: 256_000,
      defaultEffort: "high",
      supportedEfforts: GROK_EFFORTS,
    },
    {
      id: "grok-4.5",
      label: "Grok 4.5",
      provider: "grok",
      contextWindow: 256_000,
      defaultEffort: "high",
      supportedEfforts: GROK_EFFORTS,
    },
  ],
  opencode: [
    {
      id: "anthropic/claude-sonnet-4-6",
      label: "Claude Sonnet 4.6",
      provider: "opencode",
      contextWindow: 200_000,
      defaultEffort: "medium",
      supportedEfforts: THINK_EFFORTS,
    },
    {
      id: "openai/gpt-5.4",
      label: "GPT-5.4",
      provider: "opencode",
      contextWindow: 272_000,
      defaultEffort: "medium",
      supportedEfforts: CODEX_EFFORTS,
    },
    {
      id: "deepseek/deepseek-r1",
      label: "DeepSeek R1",
      provider: "opencode",
      contextWindow: 128_000,
      defaultEffort: "high",
      supportedEfforts: THINK_EFFORTS,
    },
  ],
  "opencode-go": [
    {
      id: "opencode-go/balanced",
      label: "Go Balanced",
      provider: "opencode-go",
      contextWindow: 200_000,
      defaultEffort: "medium",
      supportedEfforts: FAST_EFFORTS,
    },
    {
      id: "opencode-go/deep",
      label: "Go Deep",
      provider: "opencode-go",
      contextWindow: 200_000,
      defaultEffort: "high",
      supportedEfforts: AGY_XHIGH_EFFORTS,
    },
    {
      id: "opencode-go/fast",
      label: "Go Fast",
      provider: "opencode-go",
      contextWindow: 200_000,
      defaultEffort: "low",
      supportedEfforts: FAST_EFFORTS,
    },
  ],
  openrouter: [
    {
      id: "anthropic/claude-sonnet-4-6",
      label: "Claude Sonnet 4.6",
      provider: "openrouter",
      contextWindow: 200_000,
      defaultEffort: "medium",
      supportedEfforts: ALL_EFFORTS,
    },
    {
      id: "openai/gpt-5.4",
      label: "GPT-5.4",
      provider: "openrouter",
      contextWindow: 272_000,
      defaultEffort: "medium",
      supportedEfforts: ALL_EFFORTS,
    },
    {
      id: "google/gemini-2.5-pro",
      label: "Gemini 2.5 Pro",
      provider: "openrouter",
      contextWindow: 1_000_000,
      defaultEffort: "medium",
      supportedEfforts: ALL_EFFORTS,
    },
    {
      id: "deepseek/deepseek-r1",
      label: "DeepSeek R1",
      provider: "openrouter",
      contextWindow: 128_000,
      defaultEffort: "high",
      supportedEfforts: ALL_EFFORTS,
    },
    {
      id: "qwen/qwen3-coder",
      label: "Qwen3 Coder",
      provider: "openrouter",
      contextWindow: 256_000,
      defaultEffort: "medium",
      supportedEfforts: ALL_EFFORTS,
    },
  ],
};

export function providerLabel(plan: ProviderPlan): string {
  return PROVIDER_PLANS.find((p) => p.id === plan)?.label ?? plan;
}

export function fallbackEffortsFor(
  plan: ProviderPlan,
  modelId: string,
): readonly ReasoningEffort[] {
  const lower = modelId.toLowerCase();
  switch (plan) {
    case "claude":
      if (lower.includes("haiku")) {
        return CLAUDE_HAIKU_EFFORTS;
      }
      if (lower.includes("sonnet")) {
        return CLAUDE_SONNET_EFFORTS;
      }
      return CLAUDE_OPUS_EFFORTS;
    case "codex":
      if (lower.includes("mini") || lower.includes("nano")) {
        return CODEX_MINI_EFFORTS;
      }
      return CODEX_EFFORTS;
    case "gemini":
      if (lower.includes("orchestrator")) {
        return ["off"];
      }
      if (lower.includes("carbon") || lower.includes("claude")) {
        return ["low", "medium", "high"];
      }
      return AGY_XHIGH_EFFORTS;
    case "grok":
      return GROK_EFFORTS;
    case "opencode":
      if (
        lower.includes("haiku") ||
        lower.includes("flash") ||
        lower.includes("mini") ||
        lower.includes("fast") ||
        lower.includes("lite")
      ) {
        return FAST_EFFORTS;
      }
      return THINK_EFFORTS;
    case "opencode-go":
      if (lower.includes("deep") || lower.includes("r1")) {
        return AGY_XHIGH_EFFORTS;
      }
      return FAST_EFFORTS;
    case "openrouter":
      if (
        lower.includes("haiku") ||
        lower.includes("flash") ||
        lower.includes("mini") ||
        lower.includes("fast") ||
        lower.includes("lite")
      ) {
        return ["off", "minimal", "low", "medium", "high"];
      }
      return ALL_EFFORTS;
  }
}

export function liveModelToSpec(m: LiveModelInfo): ModelSpec {
  return {
    id: m.id,
    label: m.display_name,
    provider: m.provider,
    contextWindow: m.context_window,
    defaultEffort: m.default_effort,
    supportedEfforts:
      m.supported_efforts.length > 0 ? m.supported_efforts : fallbackEffortsFor(m.provider, m.id),
    source: m.source,
  };
}

export function allModelSpecs(liveModels: readonly LiveModelInfo[]): ModelSpec[] {
  return liveModels.map(liveModelToSpec);
}

export function modelsForProvider(
  plan: ProviderPlan,
  liveModels: readonly LiveModelInfo[] = [],
  includeFallback = false,
): readonly ModelSpec[] {
  const fromLive = liveModels.filter((m) => m.provider === plan).map(liveModelToSpec);
  if (fromLive.length > 0) {
    return fromLive;
  }
  return includeFallback ? MODEL_CATALOG[plan] : [];
}

export function defaultModelSpec(
  plan: ProviderPlan,
  liveModels: readonly LiveModelInfo[] = [],
): ModelSpec {
  const list = modelsForProvider(plan, liveModels, true);
  return list[0] ?? MODEL_CATALOG.claude[0]!;
}

export function findModelSpec(
  plan: ProviderPlan,
  modelId: string,
  liveModels: readonly LiveModelInfo[] = [],
): ModelSpec {
  const list = modelsForProvider(plan, liveModels);
  const found = list.find((m) => m.id === modelId);
  if (found) {
    return found;
  }
  const catalogMatch = MODEL_CATALOG[plan].find((m) => m.id === modelId);
  if (catalogMatch) {
    return catalogMatch;
  }
  if (modelId.trim().length > 0) {
    const efforts = fallbackEffortsFor(plan, modelId);
    const defEff = efforts.includes("medium") ? "medium" : (efforts[0] ?? "medium");
    return {
      id: modelId,
      label: modelId,
      provider: plan,
      contextWindow: 200_000,
      defaultEffort: defEff,
      supportedEfforts: efforts,
    };
  }
  return defaultModelSpec(plan, liveModels);
}

export function formatTokens(n: number): string {
  if (n >= 1_000_000) {
    return `${(n / 1_000_000).toFixed(1)}M`;
  }
  if (n >= 1_000) {
    return `${(n / 1_000).toFixed(1)}K`;
  }
  return `${n}`;
}

export function formatContextWindow(n: number): string {
  if (n >= 1_000_000) {
    return `${(n / 1_000_000).toFixed(n % 1_000_000 === 0 ? 0 : 1)}M`;
  }
  if (n >= 1_000) {
    return `${Math.round(n / 1_000)}K`;
  }
  return `${n}`;
}

export function formatUsdMicros(micros: number): string {
  const usd = micros / 1_000_000;
  if (usd < 0.01 && usd > 0) {
    return "<$0.01";
  }
  return `$${usd.toFixed(2)}`;
}

export type WorkerState =
  | "queued"
  | "running"
  | "needs_human"
  | "ready_for_review"
  | "merged"
  | "aborted"
  | "failed";

export type ChatRelation =
  | "human_direct"
  | "agent_reply"
  | "parent_child"
  | "sibling"
  | "peer_captain"
  | "external_direct"
  | "context_checkpoint"
  | "admin_interject";

export interface TokenUsage {
  readonly input_tokens: number;
  readonly output_tokens: number;
  readonly reasoning_tokens: number;
  readonly cache_read_tokens: number;
  readonly cache_write_tokens: number;
  readonly context_tokens?: number;
  readonly context_limit: number;
  readonly estimated_cost_micros: number;
}

export const MAX_PROJECT_NESTING_DEPTH = 4;

export interface Project {
  readonly id: string;
  readonly workspace_id: string;
  readonly name: string;
  readonly slug: string;
  readonly description: string;
  readonly workspace_dir: string;
  readonly parent_project_id?: string | null;
  readonly sort_order?: number;
  readonly worker_defaults?: WorkerDefaults | null;
  /** Default sandbox profile for the project's Captains; null or absent means the Helmroom host. */
  readonly sandbox_profile_id?: string | null;
  readonly created_at: number;
  readonly updated_at: number;
}

export interface CreateProjectRequest {
  readonly name: string;
  readonly description?: string;
  readonly workspace_dir?: string;
  readonly parent_project_id?: string | null;
  readonly sandbox_profile_id?: string | null;
}

export interface UpdateProjectRequest {
  readonly name?: string;
  readonly description?: string;
  readonly parent_project_id?: string | null;
  /** Left out keeps the current profile; null clears it. */
  readonly sandbox_profile_id?: string | null;
}

export interface ReorderProjectsResponse {
  readonly projects: readonly Project[];
}

export interface ProjectHierarchyOption {
  readonly id: string;
  readonly project: Project;
  readonly depth: number;
  readonly pathLabel: string;
}

export function effectiveParentProjectId(
  project: Project,
  byId: ReadonlyMap<string, Project>,
): string | null {
  const raw = project.parent_project_id ?? null;
  return raw && byId.has(raw) && raw !== project.id ? raw : null;
}

export function getProjectDepth(
  projectId: string,
  byId: ReadonlyMap<string, Project>,
): number {
  let depth = 1;
  let cur = byId.get(projectId);
  const visited = new Set<string>([projectId]);
  while (cur) {
    const parentId = effectiveParentProjectId(cur, byId);
    if (!parentId || visited.has(parentId)) {
      break;
    }
    visited.add(parentId);
    depth += 1;
    cur = byId.get(parentId);
  }
  return depth;
}

export function getProjectSubtreeHeight(
  projectId: string,
  projects: readonly Project[],
): number {
  const byId = new Map(projects.map((p) => [p.id, p]));
  const childrenMap = new Map<string, string[]>();
  for (const p of projects) {
    const parentId = effectiveParentProjectId(p, byId);
    if (parentId) {
      const list = childrenMap.get(parentId);
      if (list) {
        list.push(p.id);
      } else {
        childrenMap.set(parentId, [p.id]);
      }
    }
  }
  const visited = new Set<string>();
  function measure(id: string): number {
    if (visited.has(id)) {
      return 0;
    }
    visited.add(id);
    const kids = childrenMap.get(id) ?? [];
    let maxChild = 0;
    for (const kid of kids) {
      const h = measure(kid);
      if (h > maxChild) {
        maxChild = h;
      }
    }
    return 1 + maxChild;
  }
  return measure(projectId);
}

export function isProjectDescendant(
  candidateId: string,
  ancestorId: string,
  byId: ReadonlyMap<string, Project>,
): boolean {
  let cur = byId.get(candidateId);
  const visited = new Set<string>([candidateId]);
  while (cur) {
    const parentId = effectiveParentProjectId(cur, byId);
    if (!parentId || visited.has(parentId)) {
      return false;
    }
    if (parentId === ancestorId) {
      return true;
    }
    visited.add(parentId);
    cur = byId.get(parentId);
  }
  return false;
}

export function canNestProject(
  projects: readonly Project[],
  sourceId: string,
  targetParentId: string | null,
): boolean {
  if (targetParentId === null) {
    return true;
  }
  if (targetParentId === sourceId) {
    return false;
  }
  const byId = new Map(projects.map((p) => [p.id, p]));
  if (!byId.has(targetParentId)) {
    return false;
  }
  if (isProjectDescendant(targetParentId, sourceId, byId)) {
    return false;
  }
  const parentDepth = getProjectDepth(targetParentId, byId);
  const subtreeHeight = getProjectSubtreeHeight(sourceId, projects);
  return parentDepth + subtreeHeight <= MAX_PROJECT_NESTING_DEPTH;
}

export function getProjectPathLabel(
  projects: readonly Project[],
  projectId: string | null | undefined,
): string {
  if (!projectId) {
    return "";
  }
  const byId = new Map(projects.map((p) => [p.id, p]));
  const parts: string[] = [];
  const visited = new Set<string>();
  let cur = byId.get(projectId);
  while (cur && !visited.has(cur.id)) {
    visited.add(cur.id);
    parts.unshift(cur.name);
    const parentId = effectiveParentProjectId(cur, byId);
    cur = parentId ? byId.get(parentId) : undefined;
  }
  return parts.join(" / ");
}

export function buildProjectHierarchyOptions(
  projects: readonly Project[],
  opts?: {
    readonly excludeSubtreeOfId?: string;
    readonly movingSubtreeHeight?: number;
  },
): readonly ProjectHierarchyOption[] {
  const byId = new Map(projects.map((p) => [p.id, p]));
  const childrenMap = new Map<string | null, Project[]>();
  for (const p of projects) {
    const parentId = effectiveParentProjectId(p, byId);
    const list = childrenMap.get(parentId);
    if (list) {
      list.push(p);
    } else {
      childrenMap.set(parentId, [p]);
    }
  }
  const out: ProjectHierarchyOption[] = [];
  const visited = new Set<string>();
  const movingHeight = opts?.movingSubtreeHeight ?? 0;

  function visit(parentId: string | null, depth: number, prefix: readonly string[]) {
    const kids = childrenMap.get(parentId) ?? [];
    for (const proj of kids) {
      if (visited.has(proj.id)) {
        continue;
      }
      if (opts?.excludeSubtreeOfId && proj.id === opts.excludeSubtreeOfId) {
        continue;
      }
      visited.add(proj.id);
      const nextParts = [...prefix, proj.name];
      if (movingHeight === 0 || depth + movingHeight <= MAX_PROJECT_NESTING_DEPTH) {
        out.push({
          id: proj.id,
          project: proj,
          depth,
          pathLabel: nextParts.join(" / "),
        });
      }
      visit(proj.id, depth + 1, nextParts);
    }
  }

  visit(null, 1, []);
  return out;
}

export interface UsageBucket {
  readonly id: string;
  readonly label: string;
  readonly left_pct: number | null;
  readonly resets_at: string;
  readonly detail: string;
}

export interface ProviderAccount {
  readonly id: string;
  readonly workspace_id: string;
  readonly provider: ProviderPlan;
  readonly label: string;
  readonly auth_method: string;
  readonly workspace_ref: string;
  readonly cli_command?: string;
  readonly config_dir: string;
  readonly env_var_name: string;
  readonly has_secret: boolean;
  readonly enabled: boolean;
  readonly is_default: boolean;
  readonly five_hour_left_pct: number | null;
  readonly five_hour_resets_at: string;
  readonly weekly_left_pct: number | null;
  readonly weekly_resets_at: string;
  readonly credit_balance_micros: number | null;
  readonly local_tokens_5h: number;
  readonly local_tokens_7d: number;
  readonly cache_hit_pct: number;
  readonly estimated_cost_micros: number;
  readonly status_note: string;
  readonly usage_buckets?: readonly UsageBucket[];
  readonly last_probed_at: number | null;
  readonly created_at: number;
  readonly updated_at: number;
}

export interface AuthFlowStatus {
  readonly flow_id: string;
  readonly provider: ProviderPlan;
  readonly method: string;
  readonly state: "waiting" | "ready" | "completed" | "failed" | string;
  readonly device_code: string | null;
  readonly verification_url: string | null;
  readonly captured_token: string | null;
  readonly status_detail: string;
  readonly account: ProviderAccount | null;
}

export interface LocalProfileCandidate {
  readonly provider: ProviderPlan;
  readonly config_dir: string;
  readonly detected: boolean;
  readonly already_connected: boolean;
  readonly detail: string;
}

export interface WorkerDefaults {
  readonly workspace_id: string;
  readonly default_provider: ProviderPlan;
  readonly default_model: string;
  readonly default_reasoning: ReasoningEffort;
  readonly allow_agent_override: boolean;
  readonly max_concurrent_workers?: number;
}

export interface PlanUsageSummary {
  readonly plan: ProviderPlan;
  readonly display_name: string;
  readonly available: boolean;
  readonly utilization_pct: number;
  readonly window_label: string;
  readonly total_tokens: number;
  readonly cache_hit_pct: number;
  readonly estimated_cost_micros: number;
  readonly active_agents: number;
  readonly headroom_note: string;
  readonly account_count: number;
  readonly pooled_five_hour_left_pct: number | null;
  readonly pooled_weekly_left_pct: number | null;
  readonly lowest_account_note: string;
  readonly usage_buckets?: readonly UsageBucket[];
  readonly accounts: readonly ProviderAccount[];
}

export function resolveAccountBuckets(acc: ProviderAccount): readonly UsageBucket[] {
  if (acc.usage_buckets && acc.usage_buckets.length > 0) {
    return acc.usage_buckets;
  }
  switch (acc.provider) {
    case "claude":
      return [
        {
          id: "claude-5h",
          label: "5-hour session",
          left_pct: acc.five_hour_left_pct,
          resets_at: acc.five_hour_resets_at,
          detail: "",
        },
        {
          id: "claude-weekly",
          label: "7-day weekly",
          left_pct: acc.weekly_left_pct,
          resets_at: acc.weekly_resets_at,
          detail: "",
        },
      ];
    case "codex":
      return [
        {
          id: "codex-5h",
          label: "5-hour window",
          left_pct: acc.five_hour_left_pct,
          resets_at: acc.five_hour_resets_at,
          detail: "",
        },
        {
          id: "codex-weekly",
          label: "Weekly window",
          left_pct: acc.weekly_left_pct,
          resets_at: acc.weekly_resets_at,
          detail: "",
        },
      ];
    case "gemini":
      return [
        {
          id: "gemini-5h",
          label: "Gemini · 5-hour",
          left_pct: acc.five_hour_left_pct,
          resets_at: acc.five_hour_resets_at,
          detail: "",
        },
        {
          id: "gemini-weekly",
          label: "Gemini · Weekly",
          left_pct: acc.weekly_left_pct,
          resets_at: acc.weekly_resets_at,
          detail: "",
        },
      ];
    case "grok":
      return [
        {
          id: "grok-weekly",
          label: "7-day weekly",
          left_pct: acc.weekly_left_pct,
          resets_at: acc.weekly_resets_at,
          detail: "",
        },
      ];
    case "opencode-go":
      return [
        {
          id: "go-5h",
          label: "5-hour rolling",
          left_pct: acc.five_hour_left_pct,
          resets_at: acc.five_hour_resets_at,
          detail: "",
        },
        {
          id: "go-weekly",
          label: "Weekly",
          left_pct: acc.weekly_left_pct,
          resets_at: acc.weekly_resets_at,
          detail: "",
        },
        {
          id: "go-monthly",
          label: "Monthly",
          left_pct: null,
          resets_at: "",
          detail: "",
        },
      ];
    case "opencode":
      return [
        {
          id: "opencode-credits",
          label: "Console credits",
          left_pct: null,
          resets_at: "",
          detail:
            acc.credit_balance_micros !== null
              ? `${formatUsdMicros(acc.credit_balance_micros)} left · Pay-as-you-go`
              : "Pay-as-you-go",
        },
      ];
    case "openrouter":
      return [
        {
          id: "openrouter-credits",
          label: "Prepaid credits",
          left_pct: acc.weekly_left_pct,
          resets_at: "",
          detail:
            acc.credit_balance_micros !== null
              ? `${formatUsdMicros(acc.credit_balance_micros)} left · Pay-as-you-go`
              : "Pay-as-you-go",
        },
      ];
  }
}

export function resolvePlanHeadline(plan: PlanUsageSummary): {
  readonly leftPct: number | null;
  readonly barPct: number | null;
  readonly label: string;
  readonly isMetric: boolean;
} {
  if (plan.account_count === 0) {
    return { leftPct: null, barPct: null, label: "", isMetric: false };
  }
  const primaryBucketPcts = (plan.usage_buckets ?? [])
    .filter((b) => b.id !== "codex-code-review")
    .map((b) => b.left_pct)
    .filter((v): v is number => v !== null);
  const allBucketPcts = (plan.usage_buckets ?? [])
    .map((b) => b.left_pct)
    .filter((v): v is number => v !== null);
  const windowPcts = [
    plan.pooled_five_hour_left_pct,
    plan.pooled_weekly_left_pct,
    ...(primaryBucketPcts.length > 0 ? primaryBucketPcts : allBucketPcts),
  ].filter((v): v is number => v !== null);
  // why: the tightest primary coding window decides whether a plan is usable, matching utilization_pct from the daemon
  const leftPct = windowPcts.length > 0 ? Math.min(...windowPcts) : null;
  if (leftPct !== null) {
    return { leftPct, barPct: leftPct, label: `${leftPct}% left`, isMetric: true };
  }
  const credits = plan.accounts
    .map((a) => a.credit_balance_micros)
    .filter((v): v is number => v !== null);
  if (credits.length > 0) {
    const sum = credits.reduce((acc, v) => acc + v, 0);
    return {
      leftPct: null,
      barPct: sum > 0 ? 100 : 0,
      label: `${formatUsdMicros(sum)} left`,
      isMetric: true,
    };
  }
  if (plan.plan === "opencode") {
    const verified = plan.accounts.some((a) => a.status_note.toLowerCase().includes("verified"));
    return {
      leftPct: null,
      barPct: verified ? 100 : null,
      label: verified ? "Pay-as-you-go" : "Not read yet",
      isMetric: false,
    };
  }
  return { leftPct: null, barPct: null, label: "Not read yet", isMetric: false };
}

export interface PlanUsageResponse {
  readonly plans: readonly PlanUsageSummary[];
  readonly worker_defaults: WorkerDefaults;
  readonly models?: readonly LiveModelInfo[];
}

export interface ProviderStatus {
  readonly plan: ProviderPlan;
  readonly display_name: string;
  readonly binary: string;
  readonly harness: string;
  readonly available: boolean;
  readonly resolved_path: string | null;
  readonly detail: string;
}

/** Prompt cache activity of the last finished turn. */
export interface PromptCacheTelemetry {
  /** Lifetime the provider reported; null or absent when it publishes no fixed lifetime. */
  readonly cache_ttl_secs?: number | null;
  readonly cache_touched_at?: number | null;
  readonly last_turn_cache_read_tokens?: number;
  readonly last_turn_cache_write_tokens?: number;
  readonly last_turn_input_tokens?: number;
}

export interface MissionSandboxPolicy {
  readonly mode: "off" | "inherit" | "on";
  readonly profile_ids: readonly string[];
  readonly routing: "failover_order" | "balance_load";
  readonly scope: "crew_only" | "captain_and_crew" | "captain_only";
  readonly max_parallel: number | null;
  readonly fallback: "fail_closed" | "queue" | "local";
}

export interface Mission extends PromptCacheTelemetry {
  readonly sandbox_policy?: MissionSandboxPolicy | null;
  readonly id: string;
  readonly workspace_id: string;
  readonly project_id: string | null;
  readonly account_id: string | null;
  readonly captain_name: string;
  readonly captain_avatar: string;
  readonly title: string;
  readonly goal: string;
  readonly repo_path: string;
  readonly target_branch: string;
  readonly captain_provider: ProviderPlan;
  readonly captain_model: string;
  readonly captain_reasoning: ReasoningEffort;
  readonly usage: TokenUsage;
  readonly captain_session_id: string | null;
  readonly sort_order?: number;
  /** The Captain's own sandbox profile; null or absent inherits the project default. */
  readonly sandbox_profile_id?: string | null;
  /** One-way opt-in enabling Hillclimb progress tracker and specialist role routing. */
  readonly hillclimb_enabled?: boolean;
  readonly status: "active" | "completed" | "archived";
  readonly created_at: number;
  readonly updated_at: number;
}

export interface CreateMissionRequest {
  readonly captain_name: string;
  readonly captain_avatar: string;
  readonly project_id?: string | null;
  readonly title?: string;
  readonly goal?: string;
  readonly captain_provider?: ProviderPlan;
  readonly captain_model?: string;
  readonly captain_reasoning?: ReasoningEffort;
  readonly sandbox_profile_id?: string | null;
}

export interface UpdateMissionRequest {
  readonly project_id?: string | null;
  readonly captain_name?: string;
  readonly captain_avatar?: string;
  /** Left out keeps the current profile; null clears it. */
  readonly sandbox_profile_id?: string | null;
}

export interface ReorderMissionsResponse {
  readonly missions: readonly Mission[];
}

export type WorkerRole =
  | "general"
  | "scout"
  | "researcher"
  | "implementer"
  | "reviewer"
  | "evaluator";

export const SPECIALIST_ROLES: readonly Exclude<WorkerRole, "general">[] = [
  "scout",
  "researcher",
  "implementer",
  "reviewer",
  "evaluator",
];

export const WORKER_ROLE_LABELS: Readonly<Record<WorkerRole, string>> = {
  general: "General",
  scout: "Scout",
  researcher: "Researcher",
  implementer: "Implementer",
  reviewer: "Reviewer",
  evaluator: "Evaluator",
};

export const WORKER_ROLE_SHORT_LABELS: Readonly<Record<WorkerRole, string>> = {
  general: "General",
  scout: "Scout",
  researcher: "Res",
  implementer: "Impl",
  reviewer: "Rev",
  evaluator: "Eval",
};

export interface Worker extends PromptCacheTelemetry {
  readonly id: string;
  readonly workspace_id: string;
  readonly mission_id: string;
  readonly parent_worker_id: string | null;
  readonly account_id: string | null;
  readonly depth: number;
  readonly name: string;
  readonly avatar: string;
  readonly title: string;
  readonly role?: WorkerRole;
  readonly prompt: string;
  readonly provider: ProviderPlan;
  readonly model: string;
  readonly reasoning_effort: ReasoningEffort;
  readonly usage: TokenUsage;
  readonly branch: string;
  readonly worktree_path: string;
  readonly session_id: string | null;
  readonly state: WorkerState;
  readonly last_summary: string;
  /** The crewmate's own sandbox profile; null or absent inherits its Captain's. */
  readonly sandbox_profile_id?: string | null;
  readonly created_at: number;
  readonly updated_at: number;
}

export interface SpawnWorkerRequest {
  readonly mission_id: string;
  readonly parent_worker_id?: string | null;
  readonly name: string;
  readonly avatar: string;
  readonly title: string;
  readonly role?: WorkerRole;
  readonly prompt: string;
  readonly provider?: ProviderPlan;
  readonly model?: string;
  readonly reasoning_effort?: ReasoningEffort;
  readonly account_id?: string | null;
  /** Left out, a crewmate spawned by another crewmate starts with its parent's own profile. */
  readonly sandbox_profile_id?: string | null;
}

export interface WorkerHandoffSummary {
  readonly worker_id: string;
  readonly name: string;
  readonly depth: number;
  readonly summary: string;
}

export interface SpindownWorkerResponse {
  readonly worker: Worker;
  readonly stopped_ids: readonly string[];
  readonly handoffs: readonly WorkerHandoffSummary[];
}

export interface DestroyWorkerResponse {
  readonly deleted_ids: readonly string[];
  readonly count: number;
}

export interface ChatAttachment {
  readonly rel_path: string;
  readonly name: string;
  readonly mime_type: string;
  readonly size_bytes: number;
  readonly abs_path?: string;
}

export interface ChatMessage {
  readonly id: string;
  readonly workspace_id: string;
  readonly mission_id: string;
  readonly room_worker_id: string | null;
  readonly from_worker_id: string | null;
  readonly from_mission_id: string | null;
  readonly to_worker_id?: string | null;
  readonly to_mission_id?: string | null;
  readonly sender_name: string;
  readonly sender_role: string;
  readonly recipient_name?: string;
  readonly relation: ChatRelation;
  readonly body: string;
  readonly attachments?: readonly ChatAttachment[];
  readonly card?: ChatCard | null;
  readonly created_at: number;
  /**
   * Set by the console and never by the daemon, on a message sent from here: the id its row was first
   * drawn under. The row keeps it once the daemon has given the message its own id.
   */
  readonly client_key?: string;
  /** Set by the console while the daemon has not yet confirmed the message. */
  readonly sending?: boolean;
}

export type ProgressTone = "neutral" | "ok" | "warn" | "danger" | "accent";
export type SparklineKind = "line" | "pips";
export type LearningVerdict = "proven" | "disproven" | "testing" | "retired";
export type CardKind = "decision" | "notice" | "media_compare" | "ab_pick";
export type CardStatus = "open" | "resolved" | "dismissed";
export type CardActionStyle = "primary" | "subtle" | "ghost" | "danger";

export interface SparklineConfig {
  readonly kind: SparklineKind;
  readonly values?: readonly number[];
  readonly filled?: number;
  readonly total?: number;
}

export interface BannerSlot {
  readonly label: string;
  readonly value: string;
  readonly delta?: string | null;
  readonly tone?: ProgressTone;
  readonly locked?: boolean;
}

export interface ChartPoint {
  readonly label: string;
  readonly value: number;
  readonly note?: string | null;
  readonly projected?: boolean;
}

export interface ChartBaseline {
  readonly label: string;
  readonly value: number;
  readonly tone?: ProgressTone;
}

export interface ProgressChart {
  readonly title: string;
  readonly subtitle?: string | null;
  readonly unit?: string | null;
  readonly y_min?: number | null;
  readonly y_max?: number | null;
  readonly points: readonly ChartPoint[];
  readonly baselines?: readonly ChartBaseline[];
}

export type BenchmarkSplit = "open" | "blind" | "sealed";
export type BenchmarkOrigin = "unknown" | "public" | "adapted" | "handcrafted";
export type IdeaStage = "queued" | "testing" | "reviewing" | "ready" | "adopted" | "retired";
export type CostTier = "free" | "cheap" | "standard" | "premium";
export type RoleStrategy = "pool" | "council" | "cheapest";

export interface BenchmarkObservation {
  readonly label: string;
  readonly value: number;
  readonly projected?: boolean;
  readonly note?: string | null;
  readonly rev?: string | null;
  readonly observed_at?: number | null;
  readonly run_by?: string | null;
}

export interface BenchmarkProvenance {
  readonly origin?: BenchmarkOrigin;
  readonly how_made?: string | null;
  readonly source_name?: string | null;
  readonly source_url?: string | null;
  readonly made_by?: string | null;
  readonly made_by_worker_id?: string | null;
  readonly created_at?: number | null;
  readonly sample_size?: string | null;
  readonly audited_by?: string | null;
  readonly looks_used?: number | null;
  readonly looks_budget?: number | null;
  readonly file_path?: string | null;
  readonly checksum?: string | null;
}

export interface BenchmarkCompetitor {
  readonly id: string;
  readonly name: string;
  readonly score?: number | null;
  readonly points?: readonly BenchmarkObservation[];
  readonly note?: string | null;
}

export interface BenchmarkGroup {
  readonly id: string;
  readonly name: string;
  readonly metric_note?: string | null;
  readonly overlay_default?: boolean | null;
}

export interface BenchmarkSuite {
  readonly id: string;
  readonly name: string;
  readonly category?: string;
  readonly metric?: string;
  readonly unit?: string;
  readonly higher_is_better?: boolean;
  readonly split?: BenchmarkSplit;
  readonly x_axis_kind?: string;
  readonly subtitle?: string | null;
  readonly y_min?: number | null;
  readonly y_max?: number | null;
  readonly our_points?: readonly BenchmarkObservation[];
  readonly competitors?: readonly BenchmarkCompetitor[];
  readonly provenance?: BenchmarkProvenance | null;
  readonly pinned?: boolean;
}

export interface LineageNode {
  readonly id: string;
  readonly label: string;
  readonly score_label?: string | null;
  readonly projected?: boolean;
  readonly summary?: string | null;
}

export interface ProgressIdea {
  readonly id: string;
  readonly title: string;
  readonly summary: string;
  readonly status_label: string;
  readonly stage?: IdeaStage;
  readonly tone?: ProgressTone;
  readonly plan?: string | null;
  readonly result_label?: string | null;
  readonly from_node_id?: string | null;
  readonly merged_into_node_id?: string | null;
  readonly owner_role?: WorkerRole | null;
  readonly owner_name?: string | null;
  readonly owner_worker_id?: string | null;
  readonly claimed?: boolean | null;
  readonly trail?: readonly WorkerRole[];
  readonly kill_bar?: string | null;
  readonly gap_ids?: readonly string[];
  readonly target_benchmark_ids?: readonly string[];
  readonly details?: string | null;
}

export interface ProgressGap {
  readonly id: string;
  readonly title: string;
  readonly detail?: string | null;
  readonly target_benchmark_ids?: readonly string[];
  readonly finding_ids?: readonly string[];
  readonly idea_ids?: readonly string[];
}

export interface ProgressLearning {
  readonly id: string;
  readonly title: string;
  readonly impact_label: string;
  readonly bar_pct?: number;
  readonly verdict: LearningVerdict;
  readonly idea_id?: string | null;
  readonly finding_ids?: readonly string[];
  readonly details?: string | null;
  /** The full write-up, as a path in the Captain's shared workspace. */
  readonly file_path?: string | null;
  readonly benchmark_ids?: readonly string[];
  readonly found_by?: string | null;
  readonly found_by_role?: WorkerRole | null;
}

export interface ProgressSplit {
  readonly id: string;
  readonly step: number;
  readonly title: string;
  readonly subtitle: string;
  readonly status_label: string;
  readonly tone?: ProgressTone;
  readonly sealed?: boolean;
  readonly vault_path?: string | null;
  readonly checksum?: string | null;
}

export interface BriefComponent {
  readonly name: string;
  readonly detail: string;
  readonly status?: string | null;
  readonly tone?: ProgressTone;
}

export interface BriefSpec {
  readonly label: string;
  readonly value: string;
  readonly tone?: ProgressTone;
}

export interface ProgressBrief {
  readonly version: string;
  readonly summary: string;
  readonly specs?: readonly BriefSpec[];
  readonly components?: readonly BriefComponent[];
  readonly gaps?: readonly string[];
}

export interface ResearchStat {
  readonly label: string;
  readonly value: string;
  readonly note?: string | null;
}

export interface ResearchSourceGroup {
  readonly kind: string;
  readonly count: number;
  readonly note?: string | null;
}

export interface ResearchFinding {
  readonly id: string;
  readonly title: string;
  readonly source_kind: string;
  readonly source_origin?: string | null;
  readonly found_by?: string | null;
  readonly found_by_role?: WorkerRole | null;
  readonly takeaway: string;
  readonly file_path?: string | null;
  readonly url?: string | null;
  readonly tone?: ProgressTone;
}

export interface ProgressResearch {
  readonly summary?: string | null;
  readonly stats?: readonly ResearchStat[];
  readonly sources?: readonly ResearchSourceGroup[];
  readonly findings?: readonly ResearchFinding[];
}

export interface RoleProfileOverride {
  readonly role: Exclude<WorkerRole, "general">;
  readonly provider: ProviderPlan;
  readonly model: string;
  readonly reasoning_effort: ReasoningEffort;
}

export type ModelSelector =
  | {
      readonly kind: "exact";
      readonly provider: ProviderPlan;
      readonly model: string;
    }
  | {
      readonly kind: "match";
      readonly providers?: readonly ProviderPlan[];
      readonly max_cost?: CostTier | null;
    };

export interface RoleEntry {
  readonly id: string;
  readonly selector: ModelSelector;
  readonly effort: ReasoningEffort;
}

export interface RoleRouting {
  readonly role: Exclude<WorkerRole, "general">;
  readonly strategy: RoleStrategy;
  readonly entries: readonly RoleEntry[];
  readonly avoid_author_provider?: boolean;
}

export interface RoleRoutingConfig {
  readonly roles: readonly RoleRouting[];
  readonly allow_any_free_models?: boolean;
  readonly approved_free_models: readonly string[];
}

/** Where a Captain's specialist roles come from: the defaults in Settings, or its own. */
export type RoleRoutingSource = "global" | "captain";

export interface MissionRoleRoutingResponse {
  readonly mission_id: string;
  readonly config: RoleRoutingConfig;
  readonly updated_by: string | null;
  readonly updated_at: number | null;
  /** Left out by a daemon that knows no global default. */
  readonly source?: RoleRoutingSource;
  readonly has_override?: boolean;
}

/** The specialist roles every Hillclimb Captain starts with until it has its own. */
export interface DefaultRoleRoutingResponse {
  readonly config: RoleRoutingConfig;
  readonly updated_by: string | null;
  readonly updated_at: number | null;
}

/** What the console reads of `GET /v1/workspace`. */
export interface WorkspaceResponse {
  readonly default_role_routing?: RoleRoutingConfig;
}

export interface MissionProgress {
  readonly workspace_id: string;
  readonly mission_id: string;
  readonly title?: string | null;
  readonly our_label?: string | null;
  readonly sparkline?: SparklineConfig | null;
  readonly slots: readonly BannerSlot[];
  readonly chart?: ProgressChart | null;
  readonly benchmark_groups?: readonly BenchmarkGroup[];
  readonly benchmarks?: readonly BenchmarkSuite[];
  readonly lineage?: readonly LineageNode[];
  readonly ideas?: readonly ProgressIdea[];
  readonly gaps?: readonly ProgressGap[];
  readonly learnings?: readonly ProgressLearning[];
  readonly brief?: ProgressBrief | null;
  readonly research?: ProgressResearch | null;
  readonly role_profiles?: readonly RoleProfileOverride[];
  readonly splits?: readonly ProgressSplit[];
  readonly paused: boolean;
  readonly updated_by: string;
  readonly updated_at: number;
}

export interface MissionProgressResponse {
  readonly progress: MissionProgress | null;
}

export interface CardAction {
  readonly id: string;
  readonly label: string;
  readonly style?: CardActionStyle;
  readonly reply_text?: string | null;
  readonly open_file_path?: string | null;
  readonly dismiss?: boolean;
}

export interface CardBarItem {
  readonly label: string;
  readonly value_label: string;
  readonly pct: number;
  readonly tone?: ProgressTone;
}

export interface CardComparison {
  readonly items: readonly CardBarItem[];
  readonly highlight_value?: string | null;
  readonly highlight_caption?: string | null;
}

export interface MediaFrameSide {
  readonly path: string;
  readonly title: string;
  readonly subtitle?: string | null;
  readonly stat?: string | null;
  readonly stat_tone?: ProgressTone;
  readonly badge?: string | null;
}

export interface MediaFrameSet {
  readonly label: string;
  readonly left: MediaFrameSide;
  readonly right: MediaFrameSide;
}

export interface AbOption {
  readonly id: string;
  readonly label: string;
  readonly meta?: string | null;
  readonly body: string;
  readonly pick_label?: string | null;
  readonly flag_label?: string | null;
  readonly flag_reply_text?: string | null;
}

export interface CardResponseRecord {
  readonly action_id?: string | null;
  readonly option_id?: string | null;
  readonly label: string;
  readonly note?: string | null;
  readonly actor_id: string;
  readonly responded_at: number;
}

export interface ChatCard {
  readonly id: string;
  readonly workspace_id: string;
  readonly mission_id: string;
  readonly room_worker_id?: string | null;
  readonly message_id: string;
  readonly kind: CardKind;
  readonly status: CardStatus;
  readonly tone?: ProgressTone;
  readonly compact?: boolean;
  readonly title: string;
  readonly summary?: string | null;
  readonly badge_label?: string | null;
  readonly comparison?: CardComparison | null;
  readonly frames?: readonly MediaFrameSet[];
  readonly options?: readonly AbOption[];
  readonly technical_details?: string | null;
  readonly actions?: readonly CardAction[];
  readonly response?: CardResponseRecord | null;
  readonly created_by: string;
  readonly created_at: number;
  readonly updated_at: number;
}

export interface RespondChatCardRequest {
  readonly action_id?: string | null;
  readonly option_id?: string | null;
  readonly flagged?: boolean;
  readonly note?: string | null;
  readonly silent?: boolean;
}

export interface RespondChatCardResponse {
  readonly card: ChatCard;
  readonly reply_message?: ChatMessage | null;
}

export interface TopologyMissionWorkspace {
  readonly mission_id: string;
  readonly shared_dir: string;
  readonly files: readonly SharedFileMeta[];
  readonly folders?: readonly string[];
}

export interface TopologySignal {
  readonly id: string;
  readonly mission_id: string;
  readonly from_mission_id: string | null;
  readonly from_worker_id: string | null;
  readonly to_mission_id: string;
  readonly to_worker_id: string | null;
  readonly sender_name: string;
  readonly recipient_name: string;
  readonly relation: ChatRelation;
  readonly preview: string;
  readonly created_at: number;
}

export interface TopologyResponse {
  readonly projects: readonly Project[];
  readonly missions: readonly Mission[];
  readonly workers: readonly Worker[];
  readonly captain_run_states: Readonly<Record<string, AgentRunStatus>>;
  readonly worker_run_states: Readonly<Record<string, AgentRunStatus>>;
  readonly open_inbox_counts: Readonly<Record<string, number>>;
  readonly workspaces: readonly TopologyMissionWorkspace[];
  readonly recent_signals: readonly TopologySignal[];
}

export interface PeerParticipant {
  readonly missionId: string;
  readonly workerId: string | null;
  readonly name: string;
  readonly avatar: string;
  readonly isCaptain: boolean;
}

export interface PeerConvoTarget {
  readonly sender: PeerParticipant;
  readonly receiver: PeerParticipant;
}

export interface AdminInterjectResponse {
  readonly message: ChatMessage;
  readonly delivered_to: readonly string[];
}

export interface SharedFileMeta {
  readonly path: string;
  readonly size_bytes: number;
  readonly updated_by: string;
  readonly updated_at: number;
  readonly read_by?: readonly string[];
}

export interface SharedFile {
  readonly mission_id: string;
  readonly path: string;
  readonly content: string;
  readonly size_bytes: number;
  readonly updated_by: string;
  readonly updated_at: number;
  readonly read_by?: readonly string[];
  readonly is_binary?: boolean;
  readonly content_truncated?: boolean;
  readonly mime_type?: string;
}

export interface WorkspacePdfInfo {
  readonly page_count: number;
  readonly renderer_available: boolean;
  readonly renderer: string | null;
  readonly max_render_pages: number;
  readonly title: string | null;
}

export interface DownloadWorkspaceFileResult {
  readonly filename: string;
  readonly savedPath: string | null;
  readonly bytes: number;
}

export type QueuedTurnKind = "human" | "crew_report" | "peer_message" | "admin_interject";

export interface QueuedTurnSummary {
  readonly id: string;
  readonly kind: QueuedTurnKind;
  readonly sender: string;
  readonly preview: string;
  readonly queued_at: number;
}

export type CancelTurnMode =
  | "stop_all"
  | "deliver_queued"
  | "deliver_human_only"
  | "clear_auto_backlog";

/** Where a sandboxed turn is: the VM is starting, files are being copied in, the agent runs, or the VM never started. */
export type SandboxRunStage = "starting_vm" | "copying" | "running" | "failed";

/** What the daemon says about the MicroVM side of a turn. Absent on a turn that runs on the host, and between turns. */
export interface SandboxRunNote {
  readonly stage: SandboxRunStage | string;
  /** The provider's name as the daemon writes it, such as `boat`. */
  readonly provider: string;
  /** A few plain words on a failed start, such as `boat: temporarily unavailable, HTTP 502`. */
  readonly detail?: string;
}

export interface AgentRunStatus extends PromptCacheTelemetry {
  readonly phase:
    | "idle"
    | "queued"
    | "starting"
    | "thinking"
    | "tool"
    | "waiting_bg"
    | "streaming"
    | "retrying"
    | "error"
    | string;
  readonly detail: string;
  readonly provider: ProviderPlan;
  readonly model: string;
  readonly session_active: boolean;
  readonly updated_at: number;
  readonly started_at?: number | null;
  readonly pid?: number | null;
  readonly last_activity_at?: number | null;
  readonly queued_turns?: number;
  readonly queued_human_turns?: number;
  readonly queued_auto_turns?: number;
  readonly queued_items?: readonly QueuedTurnSummary[];
  readonly waiting_on_background?: boolean;
  readonly last_output_preview?: string | null;
  readonly pid_alive?: boolean | null;
  /** Set while a turn runs in a MicroVM, and left as `failed` after a VM that could not start. */
  readonly sandbox?: SandboxRunNote | null;
}

export interface SseEventPayload {
  readonly seq?: number;
  readonly workspace_id?: string;
  readonly mission_id?: string | null;
  readonly worker_id?: string | null;
  readonly actor_type?: string;
  readonly actor_id?: string;
  readonly kind?: string;
  readonly summary?: string;
  readonly created_at?: number;
  readonly run_status?: AgentRunStatus | null;
  /**
   * The rooms a chat event put a message in, as `<Captain id>:captain` or `<Captain id>:<crewmate id>`.
   * The first is the message's own room; a second holds the sender's copy. Daemons up to 1.3.0 send
   * none of the fields from here on.
   */
  readonly rooms?: readonly string[];
  /** The message itself, unless its text is too long to come along; then `body_len` says how long. */
  readonly message?: ChatMessage;
  /** The id of the sender's copy of `message`, which is the same message in the second of `rooms`. */
  readonly mirror_id?: string;
  readonly body_len?: number;
  /** The crewmate a `worker.*` event is about, without its prompt. */
  readonly worker?: Worker;
  /** The Captain a `mission.*` event is about, as the Captain list has it. */
  readonly mission?: Mission;
}

/** The first event of a stream that can be told which Captain is open. */
export interface StreamReadyPayload {
  readonly stream_id?: string;
}

/** Several events that happened close together, in order. */
export interface EventBatchPayload {
  readonly seq?: number;
  readonly events?: readonly SseEventPayload[];
}

export interface RunHealthInfo {
  readonly kind: "active" | "quiet" | "stalled" | "waiting_bg" | "dead" | "queued";
  readonly label: string;
  readonly shortLabel: string;
  readonly quietSecs: number;
  readonly isStalled: boolean;
}

export function formatShortDuration(totalSecs: number): string {
  const secs = Math.max(0, Math.floor(totalSecs));
  if (secs < 60) {
    return `${secs}s`;
  }
  const mins = Math.floor(secs / 60);
  const rem = secs % 60;
  if (mins < 60) {
    return rem > 0 ? `${mins}m ${String(rem).padStart(2, "0")}s` : `${mins}m`;
  }
  const hrs = Math.floor(mins / 60);
  const remM = mins % 60;
  return `${hrs}h ${remM}m`;
}

export function resolveRunHealth(
  run: AgentRunStatus | null | undefined,
  nowMs: number,
): RunHealthInfo | null {
  if (!run) {
    return null;
  }
  const phase = run.phase;
  if (phase === "queued") {
    return {
      kind: "queued",
      label: "Waiting for slot",
      shortLabel: "Queued",
      quietSecs: 0,
      isStalled: false,
    };
  }
  if (
    phase !== "starting" &&
    phase !== "thinking" &&
    phase !== "tool" &&
    phase !== "waiting_bg" &&
    phase !== "streaming" &&
    phase !== "retrying"
  ) {
    return null;
  }
  const nowSecs = Math.floor(nowMs / 1000);
  const startedAt = run.started_at ?? run.updated_at;
  const lastAct = run.last_activity_at ?? run.updated_at ?? startedAt;
  const elapsedSecs = Math.max(0, nowSecs - startedAt);
  const quietSecs = Math.max(0, nowSecs - lastAct);

  if (run.pid && run.pid_alive === false) {
    return {
      kind: "dead",
      label: `Process PID ${run.pid} not running`,
      shortLabel: "Exited",
      quietSecs,
      isStalled: true,
    };
  }
  if (phase === "waiting_bg" || run.waiting_on_background) {
    const pidHint = run.pid ? ` · PID ${run.pid}` : "";
    return {
      kind: "waiting_bg",
      label: `Idle; waiting on lingering background task${pidHint}`,
      shortLabel: "Bg task wait",
      quietSecs,
      isStalled: true,
    };
  }
  if (phase === "starting" && !run.pid && elapsedSecs >= 30) {
    return {
      kind: "stalled",
      label: `Still starting after ${formatShortDuration(elapsedSecs)}`,
      shortLabel: `Starting ${formatShortDuration(elapsedSecs)}`,
      quietSecs: elapsedSecs,
      isStalled: true,
    };
  }
  if (quietSecs >= 180) {
    const pidHint = run.pid ? ` · PID ${run.pid} alive` : "";
    return {
      kind: "stalled",
      label: `No output for ${formatShortDuration(quietSecs)}${pidHint}`,
      shortLabel: `Quiet ${Math.floor(quietSecs / 60)}m`,
      quietSecs,
      isStalled: true,
    };
  }
  if (quietSecs >= 45) {
    const pidHint = run.pid ? ` · PID ${run.pid} alive` : "";
    return {
      kind: "quiet",
      label: `Quiet ${formatShortDuration(quietSecs)}${pidHint}`,
      shortLabel: `Quiet ${formatShortDuration(quietSecs)}`,
      quietSecs,
      isStalled: false,
    };
  }
  const actText = quietSecs <= 3 ? "Active just now" : `Active ${quietSecs}s ago`;
  return {
    kind: "active",
    label: run.pid ? `${actText} · PID ${run.pid}` : actText,
    shortLabel: actText,
    quietSecs,
    isStalled: false,
  };
}

export function formatElapsedSecs(
  startedAtUnix: number | null | undefined,
  nowMs: number,
): string {
  if (!startedAtUnix || startedAtUnix <= 0) {
    return "";
  }
  const secs = Math.max(0, Math.floor(nowMs / 1000 - startedAtUnix));
  if (secs < 60) {
    return `${secs}s`;
  }
  const mins = Math.floor(secs / 60);
  const rem = secs % 60;
  return `${mins}m ${String(rem).padStart(2, "0")}s`;
}

/** Whole minutes from 10 minutes up, `m:ss` below that. */
export function formatCacheCountdown(totalSecs: number): string {
  const clamped = Math.max(0, Math.floor(totalSecs));
  const mins = Math.floor(clamped / 60);
  return mins >= 10 ? `${mins}m` : `${mins}:${String(clamped % 60).padStart(2, "0")}`;
}

export interface MissionDetail {
  readonly mission: Mission;
  readonly workers: readonly Worker[];
  readonly chat_messages: readonly ChatMessage[];
  readonly shared_files: readonly SharedFileMeta[];
  readonly shared_folders?: readonly string[];
  readonly shared_dir?: string;
  readonly shared_files_truncated?: boolean;
  readonly captain_run_state?: AgentRunStatus | null;
  readonly worker_run_states?: Readonly<Record<string, AgentRunStatus>>;
}

export interface AuthStatus {
  readonly bootstrapped: boolean;
  readonly authenticated: boolean;
  readonly actor_type: string | null;
  readonly actor_id: string | null;
  readonly mode: string;
  readonly listen: string;
  /** True when the daemon offers the signed-in person a terminal. Absent on a daemon that has none. */
  readonly terminal_enabled?: boolean;
}

export interface DoctorReport {
  readonly ok: boolean;
  readonly version: string;
  readonly protocol: number;
  readonly mode: string;
  readonly listen: string;
  readonly data_dir: string;
  readonly db_integrity: string;
  readonly providers_ready: number;
  readonly providers_total: number;
  readonly checks: readonly {
    readonly name: string;
    readonly ok: boolean;
    readonly detail: string;
  }[];
}

export interface DaemonConnectionConfig {
  readonly kind: "local" | "remote";
  readonly url: string;
  readonly bearerToken: string;
}

export type PinScope = "global" | "project" | "mission" | "worker";

export interface PinItem {
  readonly id: string;
  readonly workspace_id: string;
  readonly scope: PinScope;
  readonly project_id: string | null;
  readonly mission_id: string | null;
  readonly worker_id: string | null;
  readonly source_message_id: string | null;
  readonly title: string;
  readonly body: string;
  readonly tags: readonly string[];
  readonly include_in_agent_context: boolean;
  readonly visible_to_crewmates: boolean;
  readonly pinned_by: string;
  readonly created_at: number;
  readonly updated_at: number;
}

export interface CreatePinPayload {
  readonly scope: PinScope;
  readonly project_id?: string | null;
  readonly mission_id?: string | null;
  readonly worker_id?: string | null;
  readonly source_message_id?: string | null;
  readonly title: string;
  readonly body?: string | null;
  readonly tags?: readonly string[];
  readonly include_in_agent_context?: boolean;
  readonly visible_to_crewmates?: boolean;
}

export interface UpdatePinPayload {
  readonly title?: string;
  readonly body?: string;
  readonly scope?: PinScope;
  readonly project_id?: string | null;
  readonly mission_id?: string | null;
  readonly worker_id?: string | null;
  readonly tags?: readonly string[];
  readonly include_in_agent_context?: boolean;
  readonly visible_to_crewmates?: boolean;
}

export interface ListPinsResponse {
  readonly pins: readonly PinItem[];
}

export interface DeletePinResponse {
  readonly deleted: boolean;
  readonly id: string;
}

export type ScheduleKind = "interval" | "cron" | "once";
export type OverlapPolicy = "skip_if_busy" | "queue";
export type ScheduleStatus = "active" | "paused" | "completed";
export type ScheduleRunOutcome = "dispatched" | "skipped_busy" | "failed" | "manual";

export interface ScheduledPrompt {
  readonly id: string;
  readonly workspace_id: string;
  readonly mission_id: string;
  readonly worker_id: string | null;
  readonly name: string;
  readonly prompt: string;
  readonly kind: ScheduleKind;
  readonly interval_secs: number | null;
  readonly cron_expr: string | null;
  readonly tz_offset_mins: number;
  readonly tz_label: string;
  readonly run_at: number | null;
  readonly overlap_policy: OverlapPolicy;
  readonly status: ScheduleStatus;
  readonly next_run_at: number | null;
  readonly last_run_at: number | null;
  readonly last_run_status: ScheduleRunOutcome | null;
  readonly last_error: string;
  readonly run_count: number;
  readonly created_by: string;
  readonly created_at: number;
  readonly updated_at: number;
}

export interface ScheduleRun {
  readonly id: string;
  readonly workspace_id: string;
  readonly schedule_id: string;
  readonly scheduled_for: number;
  readonly fired_at: number;
  readonly outcome: ScheduleRunOutcome;
  readonly detail: string;
  readonly chat_message_id: string | null;
  readonly created_at: number;
}

export interface ScheduleWithPreviewResponse {
  readonly schedule: ScheduledPrompt;
  readonly next_runs: readonly number[];
}

export interface PreviewScheduleResponse {
  readonly valid: boolean;
  readonly summary: string;
  readonly next_runs: readonly number[];
}

export interface RunNowScheduleResponse {
  readonly schedule: ScheduledPrompt;
  readonly run: ScheduleRun;
}

export type SkillAttachmentScope = "global" | "project" | "mission" | "worker";

export interface SkillAttachment {
  readonly id: string;
  readonly workspace_id: string;
  readonly skill_id: string;
  readonly scope: SkillAttachmentScope;
  readonly target_id: string;
  readonly created_at: number;
}

export interface SkillPullRecord {
  readonly mission_id: string;
  readonly worker_id: string | null;
  readonly pull_count: number;
  readonly last_pulled_at: number;
}

export interface SkillSummary {
  readonly id: string;
  readonly workspace_id: string;
  readonly slug: string;
  readonly name: string;
  readonly description: string;
  readonly default_global: boolean;
  readonly source_path: string;
  readonly disk_path: string;
  readonly file_count: number;
  readonly total_bytes: number;
  readonly created_by: string;
  readonly created_at: number;
  readonly updated_at: number;
  readonly attachments: readonly SkillAttachment[];
  readonly pull_count: number;
  readonly last_pulled_at: number | null;
  readonly pulls: readonly SkillPullRecord[];
}

export interface SkillFileMeta {
  readonly path: string;
  readonly size_bytes: number;
  readonly executable: boolean;
  readonly updated_at: number;
}

export interface SkillFileContent {
  readonly skill_id: string;
  readonly slug: string;
  readonly path: string;
  readonly content: string;
  readonly size_bytes: number;
  readonly executable: boolean;
  readonly is_binary: boolean;
  readonly updated_at: number;
}

export interface DiscoveredLocalSkill {
  readonly source_root: string;
  readonly path: string;
  readonly slug: string;
  readonly name: string;
  readonly description: string;
  readonly has_skill_md: boolean;
  readonly already_imported: boolean;
  readonly file_count: number;
}

export interface ListSkillsResponse {
  readonly skills: readonly SkillSummary[];
  readonly skills_dir: string;
}

export interface DiscoverSkillsResponse {
  readonly skills: readonly DiscoveredLocalSkill[];
}

export interface SkillDetailResponse {
  readonly skill: SkillSummary;
  readonly files: readonly SkillFileMeta[];
}

export interface ListSkillFilesResponse {
  readonly skill_id: string;
  readonly slug: string;
  readonly disk_path: string;
  readonly files: readonly SkillFileMeta[];
}

export interface SkillAttachmentResponse {
  readonly skill: SkillSummary;
  readonly attachment: SkillAttachment | null;
  readonly attached: boolean;
}

export interface DeleteSkillResponse {
  readonly deleted: boolean;
  readonly id: string;
  readonly slug: string;
}

export interface DeleteSkillFileResponse {
  readonly deleted: boolean;
  readonly path: string;
  readonly skill: SkillSummary;
}

export type SkillProposalKind = "create_skill" | "update_skill";
export type SkillProposalStatus = "pending" | "approved" | "rejected" | "superseded";

export interface SkillProposalFileChange {
  readonly path: string;
  readonly content?: string | null;
  readonly executable: boolean;
  readonly delete: boolean;
}

export interface CreateSkillProposalPayload {
  readonly kind: SkillProposalKind;
  readonly target_skill_id?: string | null;
  readonly slug?: string | null;
  readonly name?: string | null;
  readonly description?: string | null;
  readonly default_global?: boolean | null;
  readonly files: readonly SkillProposalFileChange[];
  readonly rationale?: string | null;
  readonly mission_id?: string | null;
  readonly worker_id?: string | null;
}

export interface SkillProposalSummary {
  readonly id: string;
  readonly workspace_id: string;
  readonly kind: SkillProposalKind;
  readonly target_skill_id: string | null;
  readonly slug: string;
  readonly name: string;
  readonly description: string;
  readonly default_global: boolean;
  readonly files: readonly SkillProposalFileChange[];
  readonly rationale: string;
  readonly proposed_by: string;
  readonly mission_id: string | null;
  readonly worker_id: string | null;
  readonly status: SkillProposalStatus;
  readonly reviewed_by: string | null;
  readonly review_note: string;
  readonly created_at: number;
  readonly updated_at: number;
  // why: the fields below are absent on daemons older than the proposal conflict guard, so each one is optional
  readonly base_fingerprint?: string | null;
  readonly base_updated_at?: number | null;
  readonly superseded_by_proposal_id?: string | null;
  readonly outdated_by_proposal_id?: string | null;
  readonly is_stale?: boolean;
  readonly stale_reason?: string | null;
  readonly competing_pending_count?: number;
}

export interface ApproveSkillProposalPayload {
  readonly note?: string;
  readonly force?: boolean;
}

export interface ListSkillProposalsResponse {
  readonly proposals: readonly SkillProposalSummary[];
}

export interface ApproveSkillProposalResponse {
  readonly proposal: SkillProposalSummary;
  readonly skill: SkillSummary;
}

export interface HealthResponse {
  readonly ok: boolean;
  readonly version: string;
  readonly protocol: number;
  readonly mode: string;
  readonly workspace_id: string;
}

export interface SystemUpdateCheckResponse {
  readonly current_version: string;
  readonly latest_version: string;
  readonly update_available: boolean;
  readonly target_triple: string;
  readonly install_dir: string;
  readonly can_self_update: boolean;
  readonly cannot_self_update_reason?: string | null;
  readonly base_url: string;
  readonly signed_by: string;
  readonly published_ts: number | null;
}

export interface ApplySystemUpdateRequest {
  readonly version?: string;
  readonly restart?: boolean;
}

export interface ApplySystemUpdateResponse {
  readonly previous_version: string;
  readonly installed_version: string;
  readonly restarting: boolean;
  readonly install_dir: string;
}

export interface RestartDaemonResponse {
  readonly version: string;
  readonly restarting: boolean;
}

export interface BroadcastChatRequest {
  readonly body: string;
  readonly mission_ids?: readonly string[] | null;
  readonly project_id?: string | null;
  readonly include_crewmates?: boolean;
}

export interface BroadcastDeliveryResult {
  readonly mission_id: string;
  readonly captain_name: string;
  readonly worker_id?: string;
  readonly worker_name?: string;
  readonly delivered: boolean;
  readonly message_id?: string;
  readonly error?: string;
}

export interface BroadcastChatResponse {
  readonly total_targeted: number;
  readonly delivered_count: number;
  readonly failed_count: number;
  readonly results: readonly BroadcastDeliveryResult[];
}

export type SandboxKind =
  | "local"
  | "rackbay"
  | "boxd"
  | "boat"
  | "e2b"
  | "daytona"
  | "fly_sprites"
  | "custom_cli";

export type SandboxTopology = "shared_captain" | "isolated_per_agent";

export type SandboxState =
  | "starting"
  | "running"
  | "paused"
  | "hibernated"
  | "stopped"
  | "destroying"
  | "destroyed"
  | "failed";

export interface SandboxCapabilities {
  readonly pause_resume: boolean;
  readonly fork: boolean;
  /** A snapshot can be saved. */
  readonly snapshot: boolean;
  /** A snapshot can also be put back into the VM it was taken from. */
  readonly snapshot_restore: boolean;
  readonly expose_port: boolean;
  readonly host_bound_secrets: boolean;
  readonly desktop_stream: boolean;
}

export interface SandboxProfile {
  readonly id: string;
  readonly workspace_id: string;
  readonly name: string;
  /** Cannot be changed after the profile is created. */
  readonly kind: SandboxKind;
  /** The credential itself is never returned. */
  readonly has_secret: boolean;
  readonly endpoint_url: string;
  /** Empty means the kind's default variable. */
  readonly auth_env_var: string;
  readonly cli_command: string;
  readonly default_image: string;
  readonly default_vcpu: number | null;
  readonly default_memory_mib: number | null;
  readonly default_disk_gib: number | null;
  readonly idle_pause_secs: number | null;
  readonly ttl_secs: number | null;
  readonly topology: SandboxTopology;
  readonly network_isolated: boolean;
  readonly callback_url: string;
  /** Empty, or one JSON object as text. */
  readonly extra_config_json: string;
  readonly enabled: boolean;
  readonly is_default: boolean;
  readonly capabilities: SandboxCapabilities;
  /** null means the profile was never probed. */
  readonly last_probe_ok: boolean | null;
  readonly last_probe_detail: string;
  readonly last_probed_at: number | null;
  readonly created_at: number;
  readonly updated_at: number;
}

export interface CreateSandboxProfileRequest {
  readonly name: string;
  readonly kind: SandboxKind;
  /** Write-only. */
  readonly secret_value?: string;
  readonly endpoint_url?: string;
  readonly auth_env_var?: string;
  readonly cli_command?: string;
  readonly default_image?: string;
  readonly default_vcpu?: number | null;
  readonly default_memory_mib?: number | null;
  readonly default_disk_gib?: number | null;
  readonly idle_pause_secs?: number | null;
  readonly ttl_secs?: number | null;
  readonly topology?: SandboxTopology;
  readonly network_isolated?: boolean;
  readonly callback_url?: string;
  readonly extra_config_json?: string;
  readonly enabled?: boolean;
  readonly is_default?: boolean;
  /** True reaches the provider first; the profile is saved only when that worked, with the result stored on it. */
  readonly verify_on_create?: boolean;
}

/** Every field is optional; a field left out is not changed. */
export interface UpdateSandboxProfileRequest {
  readonly name?: string;
  /** An empty string removes the stored credential. */
  readonly secret_value?: string;
  readonly endpoint_url?: string;
  readonly auth_env_var?: string;
  readonly cli_command?: string;
  readonly default_image?: string;
  readonly default_vcpu?: number | null;
  readonly default_memory_mib?: number | null;
  readonly default_disk_gib?: number | null;
  readonly idle_pause_secs?: number | null;
  readonly ttl_secs?: number | null;
  readonly topology?: SandboxTopology;
  readonly network_isolated?: boolean;
  readonly callback_url?: string;
  readonly extra_config_json?: string;
  readonly enabled?: boolean;
  readonly is_default?: boolean;
}

export interface SandboxProbeResponse {
  readonly profile_id: string;
  readonly kind: SandboxKind;
  readonly ok: boolean;
  readonly detail: string;
  readonly version: string | null;
  readonly capabilities: SandboxCapabilities;
  readonly probed_at: number;
}

/** Settings to check against a provider without saving them. Only `kind` is required. */
export interface ProbeSandboxPreviewRequest {
  readonly kind: SandboxKind;
  readonly endpoint_url?: string;
  /** Write-only. Used for this one check and never stored. */
  readonly secret_value?: string;
  readonly auth_env_var?: string;
  readonly cli_command?: string;
  readonly extra_config_json?: string;
  /** The profile being edited: its stored credential is used when none is typed. */
  readonly existing_profile_id?: string;
  /** The edit removes the stored credential, so the check must not use it. */
  readonly clear_secret?: boolean;
}

export interface SandboxProbePreviewResponse {
  readonly kind: SandboxKind;
  readonly ok: boolean;
  readonly detail: string;
  readonly version: string | null;
  readonly capabilities: SandboxCapabilities;
}

/** What the Helmroom host already has for one kind of sandbox. A variable's value is never part of it. */
export interface SandboxProviderDetection {
  readonly kind: SandboxKind;
  /** The kind's default credential variable. */
  readonly auth_env_var: string;
  /** The daemon was started with that variable set to something. */
  readonly auth_env_present: boolean;
  /** The provider's own program, for the kinds that have one. */
  readonly cli_binary: string | null;
  readonly cli_installed: boolean;
  /** custom_cli only: the driver programs on the daemon's PATH. */
  readonly discovered_clis: readonly string[];
  /** One line on what was found; empty when nothing was. */
  readonly ready_hint: string;
}

/** Where a provider's local CLI login stands for being copied into a VM. A newer daemon may send a word this console does not know. */
export type SandboxCliLoginState =
  | "syncable"
  | "token_forwarded"
  | "local_daemon_only"
  | "blocked"
  | "unresolved"
  | "not_found";

/** Where the local CLI login of one connected account stands. */
export interface SandboxCliLoginAccount {
  readonly account_id: string;
  readonly state?: SandboxCliLoginState | undefined;
  /** Why this account's login is not copied; empty when it can be, and when its token already works in a VM. */
  readonly reason?: string | undefined;
  /** What to do about it; empty when `reason` is. */
  readonly fix?: string | undefined;
}

/** Whether one provider's local CLI login can be copied into a VM. Status only: never a credential, a file's content or a path. */
export interface SandboxCliLoginStatus {
  /** A login file was found on the Helmroom host. */
  readonly available: boolean;
  /** It can be copied as it is. With several accounts: the login of at least one can. */
  readonly syncable: boolean;
  readonly state?: SandboxCliLoginState | undefined;
  /** Why nothing can be copied; empty when `syncable`. */
  readonly reason?: string | undefined;
  /** What to do about it; empty when nothing needs doing. */
  readonly fix?: string | undefined;
  /** The same for each connected account. Empty when none is connected: the provider was then judged by its CLI's usual folder. */
  readonly accounts?: readonly SandboxCliLoginAccount[] | undefined;
}

/** The local CLI logins the daemon looked for, by provider: codex, claude, grok and gemini. */
export type SandboxCliLogins = Readonly<Partial<Record<ProviderPlan, SandboxCliLoginStatus>>>;

export interface SandboxDetectResponse {
  readonly providers: readonly SandboxProviderDetection[];
  /** Left out by a daemon from before CLI login sync. */
  readonly cli_logins?: SandboxCliLogins | undefined;
}

export interface SandboxKindInfo {
  readonly kind: SandboxKind;
  readonly display_name: string;
  readonly capabilities: SandboxCapabilities;
  /** The kind is driven through a program on the Helmroom host, so it takes a cli_command. */
  readonly uses_cli: boolean;
  readonly default_endpoint_url: string | null;
  readonly default_auth_env_var: string;
  readonly default_workspace_dir: string;
}

export interface SandboxInstance {
  readonly id: string;
  readonly workspace_id: string;
  readonly profile_id: string;
  readonly mission_id: string;
  /** null: the VM serves the Captain, and its whole crew when the topology is shared_captain. */
  readonly worker_id: string | null;
  readonly provider_kind: SandboxKind;
  readonly provider_vm_id: string;
  readonly provider_vm_name: string;
  readonly state: SandboxState;
  readonly preview_url: string | null;
  readonly vcpu: number | null;
  readonly memory_mib: number | null;
  readonly disk_gib: number | null;
  readonly last_error: string | null;
  readonly last_active_at: number | null;
  /** The instance this one was copied from. */
  readonly forked_from: string | null;
  /** A manual copy no agent runs in. */
  readonly detached: boolean;
  readonly created_at: number;
  readonly updated_at: number;
}

export interface SandboxSnapshotResponse {
  readonly instance_id: string;
  readonly snapshot_id: string;
  readonly name: string;
}

export interface SandboxExposedPortResponse {
  readonly instance_id: string;
  readonly port: number;
  readonly url: string;
  readonly public: boolean;
}

export interface UpdateWorkerSandboxRequest {
  readonly sandbox_profile_id: string | null;
}

export interface ListSandboxKindsResponse {
  readonly kinds: readonly SandboxKindInfo[];
}

export interface ListSandboxProfilesResponse {
  readonly profiles: readonly SandboxProfile[];
}

export interface ListSandboxInstancesResponse {
  readonly instances: readonly SandboxInstance[];
}

export interface DeleteSandboxProfileResponse {
  readonly deleted: boolean;
  readonly id: string;
}

export interface DestroySandboxResponse {
  readonly destroyed: boolean;
  readonly id: string;
}
