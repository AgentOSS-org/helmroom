import type {
  AgentRunStatus,
  ChatMessage,
  Mission,
  PlanUsageSummary,
  TokenUsage,
  Worker,
} from "../../src/api/types";

export const USAGE: TokenUsage = {
  input_tokens: 0,
  output_tokens: 0,
  reasoning_tokens: 0,
  cache_read_tokens: 0,
  cache_write_tokens: 0,
  context_tokens: 0,
  context_limit: 200_000,
  estimated_cost_micros: 0,
};

export function makeMission(id: string, over: Partial<Mission> = {}): Mission {
  return {
    id,
    workspace_id: "default",
    project_id: null,
    account_id: null,
    captain_name: `Captain ${id}`,
    captain_avatar: "",
    title: `Mission ${id}`,
    goal: "",
    repo_path: "/repo",
    target_branch: "main",
    captain_provider: "claude",
    captain_model: "claude-sonnet",
    captain_reasoning: "medium",
    usage: USAGE,
    captain_session_id: null,
    status: "active",
    created_at: 1_800_000_000,
    updated_at: 1_800_000_000,
    ...over,
  };
}

export function makeWorker(id: string, missionId: string, over: Partial<Worker> = {}): Worker {
  return {
    id,
    workspace_id: "default",
    mission_id: missionId,
    parent_worker_id: null,
    account_id: null,
    depth: 1,
    name: `Crew ${id}`,
    avatar: "",
    title: `Task of ${id}`,
    prompt: "",
    provider: "claude",
    model: "claude-sonnet",
    reasoning_effort: "medium",
    usage: USAGE,
    branch: "",
    worktree_path: "",
    session_id: null,
    state: "running",
    last_summary: "",
    created_at: 1_800_000_000,
    updated_at: 1_800_000_000,
    ...over,
  };
}

/** The same crew as it arrives in a later read: equal data, all new objects. */
export function reread(workers: readonly Worker[]): Worker[] {
  return workers.map((w) => ({ ...w, usage: { ...w.usage } }));
}

export function makeMessage(id: string, missionId: string, over: Partial<ChatMessage> = {}): ChatMessage {
  return {
    id,
    workspace_id: "default",
    mission_id: missionId,
    room_worker_id: null,
    from_worker_id: null,
    from_mission_id: null,
    sender_name: "You",
    sender_role: "human",
    relation: "human_direct",
    body: `message ${id}`,
    created_at: 1_800_000_000,
    ...over,
  };
}

export function makeRunStatus(over: Partial<AgentRunStatus> = {}): AgentRunStatus {
  return {
    phase: "thinking",
    detail: "Working",
    provider: "claude",
    model: "claude-sonnet",
    session_active: true,
    updated_at: 1_800_000_000,
    started_at: 1_800_000_000,
    ...over,
  };
}

/** A provider plan with one connected seat, so a room counts as able to send. */
export const CONNECTED_PLAN: PlanUsageSummary = {
  plan: "claude",
  display_name: "Claude",
  available: true,
  utilization_pct: 10,
  window_label: "5h",
  total_tokens: 0,
  cache_hit_pct: 0,
  estimated_cost_micros: 0,
  active_agents: 0,
  headroom_note: "",
  account_count: 1,
  pooled_five_hour_left_pct: 90,
  pooled_weekly_left_pct: 90,
  lowest_account_note: "",
  accounts: [],
};
