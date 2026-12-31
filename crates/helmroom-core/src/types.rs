use serde::{Deserialize, Serialize};

use crate::clock::Timestamp;
use crate::error::{CaptainError, ErrorCode};
use crate::provider::{ProviderPlan, ReasoningEffort};
use crate::sandbox::SandboxProfileId;
use crate::state::WorkerState;

pub const DEFAULT_WORKSPACE_ID: &str = "default";

fn validate_slug(label: &str, raw: &str, max_len: usize) -> Result<String, CaptainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("{label} must be 1..={max_len} characters"),
            format!("Pass a valid {label} using letters, digits, '.', '_', or '-'."),
        ));
    }
    if trimmed == "." || trimmed == ".." || trimmed.contains("..") {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            format!("{label} contains disallowed path traversal sequence"),
            "Use plain identifier characters without '..'.",
        ));
    }
    let ok = trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if !ok {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("{label} contains invalid characters"),
            format!("Use only ASCII letters, digits, '.', '_', or '-' for {label}."),
        ));
    }
    Ok(trimmed.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkspaceId(String);

impl WorkspaceId {
    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        validate_slug("workspace_id", raw, 64).map(Self)
    }

    #[must_use]
    pub fn default_workspace() -> Self {
        Self(DEFAULT_WORKSPACE_ID.to_string())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for WorkspaceId {
    fn default() -> Self {
        Self::default_workspace()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MissionId(String);

impl MissionId {
    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        validate_slug("mission_id", raw, 64).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkerId(String);

impl WorkerId {
    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        validate_slug("worker_id", raw, 64).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct InboxId(String);

impl InboxId {
    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        validate_slug("inbox_id", raw, 64).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectId(String);

impl ProjectId {
    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        validate_slug("project_id", raw, 64).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AccountId(String);

impl AccountId {
    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        validate_slug("account_id", raw, 64).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissionStatus {
    Active,
    Completed,
    Archived,
}

impl MissionStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Completed => "completed",
            Self::Archived => "archived",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw {
            "active" => Ok(Self::Active),
            "completed" => Ok(Self::Completed),
            "archived" => Ok(Self::Archived),
            _ => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown mission status: {raw}"),
                "Use one of: active, completed, archived.",
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub context_tokens: u64,
    pub context_limit: u64,
    pub estimated_cost_micros: u64,
}

/// The last turn's prompt cache activity, as stored on a Captain or crewmate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PromptCacheTelemetry {
    pub ttl_secs: Option<u32>,
    pub touched_at: Option<i64>,
    pub read_tokens: u64,
    pub write_tokens: u64,
    pub input_tokens: u64,
}

pub const UNLIMITED_CONCURRENT_WORKERS: u32 = 0;
pub const DEFAULT_MAX_CONCURRENT_WORKERS: u32 = UNLIMITED_CONCURRENT_WORKERS;
pub const MAX_CONCURRENT_WORKERS_LIMIT: u32 = 256;

#[must_use]
pub const fn normalize_max_concurrent_workers(raw: u32) -> u32 {
    if raw == UNLIMITED_CONCURRENT_WORKERS {
        UNLIMITED_CONCURRENT_WORKERS
    } else if raw > MAX_CONCURRENT_WORKERS_LIMIT {
        MAX_CONCURRENT_WORKERS_LIMIT
    } else {
        raw
    }
}

const fn default_max_concurrent_workers() -> u32 {
    DEFAULT_MAX_CONCURRENT_WORKERS
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerDefaults {
    pub workspace_id: WorkspaceId,
    pub default_provider: ProviderPlan,
    pub default_model: String,
    pub default_reasoning: ReasoningEffort,
    pub allow_agent_override: bool,
    #[serde(default = "default_max_concurrent_workers")]
    pub max_concurrent_workers: u32,
}

pub const MAX_PROJECT_NESTING_DEPTH: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub workspace_id: WorkspaceId,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub workspace_dir: String,
    #[serde(default)]
    pub parent_project_id: Option<ProjectId>,
    #[serde(default)]
    pub sort_order: i64,
    #[serde(default)]
    pub worker_defaults: Option<WorkerDefaults>,
    /// The sandbox this project's Captains and crewmates run in; `None` inherits, and finally runs on the Helmroom host.
    #[serde(default)]
    pub sandbox_profile_id: Option<SandboxProfileId>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageBucket {
    pub id: String,
    pub label: String,
    pub left_pct: Option<u8>,
    pub resets_at: String,
    #[serde(default)]
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccount {
    pub id: AccountId,
    pub workspace_id: WorkspaceId,
    pub provider: ProviderPlan,
    pub label: String,
    pub auth_method: String,
    pub workspace_ref: String,
    #[serde(default)]
    pub cli_command: String,
    pub config_dir: String,
    pub env_var_name: String,
    pub has_secret: bool,
    pub enabled: bool,
    pub is_default: bool,
    pub five_hour_left_pct: Option<u8>,
    pub five_hour_resets_at: String,
    pub weekly_left_pct: Option<u8>,
    pub weekly_resets_at: String,
    pub credit_balance_micros: Option<i64>,
    pub local_tokens_5h: u64,
    pub local_tokens_7d: u64,
    pub cache_hit_pct: u8,
    pub estimated_cost_micros: u64,
    pub status_note: String,
    #[serde(default)]
    pub usage_buckets: Vec<UsageBucket>,
    pub last_probed_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanUsageSummary {
    pub plan: ProviderPlan,
    pub display_name: String,
    pub available: bool,
    pub utilization_pct: u8,
    pub window_label: String,
    pub total_tokens: u64,
    pub cache_hit_pct: u8,
    pub estimated_cost_micros: u64,
    pub active_agents: u32,
    pub headroom_note: String,
    pub account_count: u32,
    pub pooled_five_hour_left_pct: Option<u8>,
    pub pooled_weekly_left_pct: Option<u8>,
    pub lowest_account_note: String,
    #[serde(default)]
    pub usage_buckets: Vec<UsageBucket>,
    pub accounts: Vec<ProviderAccount>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mission {
    pub id: MissionId,
    pub workspace_id: WorkspaceId,
    pub project_id: Option<ProjectId>,
    pub account_id: Option<AccountId>,
    pub captain_name: String,
    pub captain_avatar: String,
    pub title: String,
    pub goal: String,
    pub repo_path: String,
    pub target_branch: String,
    pub captain_provider: ProviderPlan,
    pub captain_model: String,
    pub captain_reasoning: ReasoningEffort,
    pub usage: TokenUsage,
    pub captain_session_id: Option<String>,
    #[serde(default)]
    pub briefing_version: i64,
    #[serde(default)]
    pub sort_order: i64,
    /// Prompt cache lifetime the provider reported; `None` when it publishes no fixed lifetime.
    #[serde(default)]
    pub cache_ttl_secs: Option<u32>,
    /// When the last turn that sent input to the provider finished.
    #[serde(default)]
    pub cache_touched_at: Option<i64>,
    #[serde(default)]
    pub last_turn_cache_read_tokens: u64,
    #[serde(default)]
    pub last_turn_cache_write_tokens: u64,
    #[serde(default)]
    pub last_turn_input_tokens: u64,
    /// The sandbox this Captain and its crewmates run in; `None` inherits, and finally runs on the Helmroom host.
    #[serde(default)]
    pub sandbox_profile_id: Option<SandboxProfileId>,
    #[serde(default)]
    pub sandbox_policy: crate::sandbox::MissionSandboxPolicy,
    /// One-way room opt-in for hillclimbing (progress sheet, benchmarks, lineage, specialist role routing).
    #[serde(default)]
    pub hillclimb_enabled: bool,
    pub status: MissionStatus,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Mission {
    #[must_use]
    pub const fn cache_telemetry(&self) -> PromptCacheTelemetry {
        PromptCacheTelemetry {
            ttl_secs: self.cache_ttl_secs,
            touched_at: self.cache_touched_at,
            read_tokens: self.last_turn_cache_read_tokens,
            write_tokens: self.last_turn_cache_write_tokens,
            input_tokens: self.last_turn_input_tokens,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerRole {
    #[default]
    General,
    Scout,
    Researcher,
    Implementer,
    Reviewer,
    Evaluator,
}

impl WorkerRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Scout => "scout",
            Self::Researcher => "researcher",
            Self::Implementer => "implementer",
            Self::Reviewer => "reviewer",
            Self::Evaluator => "evaluator",
        }
    }

    #[must_use]
    pub const fn display_label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Scout => "Scout",
            Self::Researcher => "Researcher",
            Self::Implementer => "Implementer",
            Self::Reviewer => "Reviewer",
            Self::Evaluator => "Evaluator",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "general" | "worker" | "crewmate" => Ok(Self::General),
            "scout" | "recon" => Ok(Self::Scout),
            "researcher" | "research" | "analyst" => Ok(Self::Researcher),
            "implementer" | "implementor" | "builder" | "impl" => Ok(Self::Implementer),
            "reviewer" | "review" | "auditor" | "skeptic" => Ok(Self::Reviewer),
            "evaluator" | "eval" | "bench" | "scorer" => Ok(Self::Evaluator),
            other => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown specialist role: '{other}'"),
                "Use one of: general, scout, researcher, implementer, reviewer, evaluator.",
            )),
        }
    }

    #[must_use]
    pub const fn briefing_guidance(self) -> Option<&'static str> {
        match self {
            Self::General => None,
            Self::Scout => Some(
                "Specialist role: Scout — focus on external reconnaissance (repos, papers, rivals, datasets, failure cases). Report verified primary sources and concrete receipts without editing mainline code unless explicitly instructed.",
            ),
            Self::Researcher => Some(
                "Specialist role: Researcher — mine patterns from open/discovery splits, formulate falsifiable hypotheses with pre-registered kill bars, and update plans without peeking at blind or sealed holdouts.",
            ),
            Self::Implementer => Some(
                "Specialist role: Implementer — build clean, generalizable candidate implementations or drafts from the approved plan. Avoid dataset-specific shortcuts or hardcoded test-set cues.",
            ),
            Self::Reviewer => Some(
                "Specialist role: Reviewer — perform blind adversarial review looking for overfitting, shortcuts, data leakage, metric confusion, or AI slop. Flag concrete file:line defects before any candidate is adopted.",
            ),
            Self::Evaluator => Some(
                "Specialist role: Evaluator — run reproducible benchmark suites, separate metrics cleanly by exact metric type and split (open vs blind vs sealed), and record paired deltas with exact denominators.",
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worker {
    pub id: WorkerId,
    pub workspace_id: WorkspaceId,
    pub mission_id: MissionId,
    pub parent_worker_id: Option<WorkerId>,
    pub account_id: Option<AccountId>,
    pub depth: u32,
    pub name: String,
    pub avatar: String,
    pub title: String,
    #[serde(default)]
    pub role: WorkerRole,
    pub prompt: String,
    pub provider: ProviderPlan,
    pub model: String,
    pub reasoning_effort: ReasoningEffort,
    pub usage: TokenUsage,
    pub branch: String,
    pub worktree_path: String,
    pub session_id: Option<String>,
    #[serde(default)]
    pub briefing_version: i64,
    /// Prompt cache lifetime the provider reported; `None` when it publishes no fixed lifetime.
    #[serde(default)]
    pub cache_ttl_secs: Option<u32>,
    /// When the last turn that sent input to the provider finished.
    #[serde(default)]
    pub cache_touched_at: Option<i64>,
    #[serde(default)]
    pub last_turn_cache_read_tokens: u64,
    #[serde(default)]
    pub last_turn_cache_write_tokens: u64,
    #[serde(default)]
    pub last_turn_input_tokens: u64,
    /// The sandbox this crewmate runs in; `None` inherits, and finally runs on the Helmroom host.
    #[serde(default)]
    pub sandbox_profile_id: Option<SandboxProfileId>,
    pub state: WorkerState,
    pub files_changed: u32,
    pub lines_added: u32,
    pub lines_removed: u32,
    pub touched_files: Vec<String>,
    pub overlap_with: Vec<WorkerId>,
    pub last_summary: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Worker {
    #[must_use]
    pub const fn cache_telemetry(&self) -> PromptCacheTelemetry {
        PromptCacheTelemetry {
            ttl_secs: self.cache_ttl_secs,
            touched_at: self.cache_touched_at,
            read_tokens: self.last_turn_cache_read_tokens,
            write_tokens: self.last_turn_cache_write_tokens,
            input_tokens: self.last_turn_input_tokens,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxKind {
    Question,
    ReviewDiff,
    OverlapAlert,
    CaptainEscalation,
}

impl InboxKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Question => "question",
            Self::ReviewDiff => "review_diff",
            Self::OverlapAlert => "overlap_alert",
            Self::CaptainEscalation => "captain_escalation",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw {
            "question" => Ok(Self::Question),
            "review_diff" => Ok(Self::ReviewDiff),
            "overlap_alert" => Ok(Self::OverlapAlert),
            "captain_escalation" => Ok(Self::CaptainEscalation),
            _ => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown inbox kind: {raw}"),
                "Use one of: question, review_diff, overlap_alert, captain_escalation.",
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxStatus {
    Open,
    Answered,
    Dismissed,
}

impl InboxStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Answered => "answered",
            Self::Dismissed => "dismissed",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw {
            "open" => Ok(Self::Open),
            "answered" => Ok(Self::Answered),
            "dismissed" => Ok(Self::Dismissed),
            _ => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown inbox status: {raw}"),
                "Use one of: open, answered, dismissed.",
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxItem {
    pub id: InboxId,
    pub workspace_id: WorkspaceId,
    pub mission_id: MissionId,
    pub worker_id: Option<WorkerId>,
    pub kind: InboxKind,
    pub question: String,
    pub reply: Option<String>,
    pub status: InboxStatus,
    pub created_at: Timestamp,
    pub answered_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissionMessage {
    pub id: String,
    pub workspace_id: WorkspaceId,
    pub from_mission_id: Option<MissionId>,
    pub to_mission_id: MissionId,
    pub sender_actor: String,
    pub correlation_id: String,
    pub hop_depth: u8,
    pub body: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub seq: i64,
    pub workspace_id: WorkspaceId,
    pub mission_id: Option<MissionId>,
    pub worker_id: Option<WorkerId>,
    pub actor_type: String,
    pub actor_id: String,
    pub kind: String,
    pub summary: String,
    pub created_at: Timestamp,
    /// Full run status on `agent.state` events, so clients can update without a follow-up request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_status: Option<AgentRunStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRelation {
    HumanDirect,
    AgentReply,
    ParentChild,
    Sibling,
    PeerCaptain,
    ExternalDirect,
    ContextCheckpoint,
    AdminInterject,
}

impl ChatRelation {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HumanDirect => "human_direct",
            Self::AgentReply => "agent_reply",
            Self::ParentChild => "parent_child",
            Self::Sibling => "sibling",
            Self::PeerCaptain => "peer_captain",
            Self::ExternalDirect => "external_direct",
            Self::ContextCheckpoint => "context_checkpoint",
            Self::AdminInterject => "admin_interject",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw {
            "human_direct" => Ok(Self::HumanDirect),
            "agent_reply" => Ok(Self::AgentReply),
            "parent_child" => Ok(Self::ParentChild),
            "sibling" => Ok(Self::Sibling),
            "peer_captain" => Ok(Self::PeerCaptain),
            "external_direct" => Ok(Self::ExternalDirect),
            "context_checkpoint" => Ok(Self::ContextCheckpoint),
            "admin_interject" => Ok(Self::AdminInterject),
            _ => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown chat relation: {raw}"),
                "Use a valid chat relation token.",
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatAttachment {
    pub rel_path: String,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    #[serde(default)]
    pub abs_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub workspace_id: WorkspaceId,
    pub mission_id: MissionId,
    pub room_worker_id: Option<WorkerId>,
    pub from_worker_id: Option<WorkerId>,
    pub from_mission_id: Option<MissionId>,
    #[serde(default)]
    pub to_worker_id: Option<WorkerId>,
    #[serde(default)]
    pub to_mission_id: Option<MissionId>,
    pub sender_name: String,
    pub sender_role: String,
    #[serde(default)]
    pub recipient_name: String,
    pub relation: ChatRelation,
    pub body: String,
    #[serde(default)]
    pub attachments: Vec<ChatAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<crate::progress::ChatCard>,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedFileMeta {
    pub path: String,
    pub size_bytes: u64,
    pub updated_by: String,
    pub updated_at: Timestamp,
    #[serde(default)]
    pub read_by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedFile {
    pub mission_id: MissionId,
    pub path: String,
    pub content: String,
    pub size_bytes: u64,
    pub updated_by: String,
    pub updated_at: Timestamp,
    #[serde(default)]
    pub read_by: Vec<String>,
    #[serde(default)]
    pub is_binary: bool,
    #[serde(default)]
    pub content_truncated: bool,
    #[serde(default)]
    pub mime_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub seq: i64,
    pub workspace_id: WorkspaceId,
    pub actor_type: String,
    pub actor_id: String,
    pub action: String,
    pub target_id: String,
    pub summary: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueuedTurnKind {
    Human,
    CrewReport,
    PeerMessage,
    AdminInterject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedTurnSummary {
    pub id: String,
    pub kind: QueuedTurnKind,
    pub sender: String,
    pub preview: String,
    pub queued_at: Timestamp,
}

/// Where a turn that runs in a sandbox VM is, or how the VM of the last turn failed to start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxRunNote {
    /// `starting_vm`, `copying` or `running` while a turn is under way, and `failed` after a turn whose VM could not be made ready.
    pub stage: String,
    /// The provider's display name, such as `boat`.
    pub provider: String,
    /// For `failed`: one plain line on what went wrong.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl SandboxRunNote {
    pub const STARTING_VM: &'static str = "starting_vm";
    pub const COPYING: &'static str = "copying";
    pub const RUNNING: &'static str = "running";
    pub const FAILED: &'static str = "failed";

    #[must_use]
    pub fn is_failed(&self) -> bool {
        self.stage == Self::FAILED
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRunStatus {
    pub phase: String,
    pub detail: String,
    pub provider: ProviderPlan,
    pub model: String,
    pub session_active: bool,
    pub updated_at: Timestamp,
    #[serde(default)]
    pub started_at: Option<Timestamp>,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub last_activity_at: Option<Timestamp>,
    #[serde(default)]
    pub queued_turns: u32,
    #[serde(default)]
    pub queued_human_turns: u32,
    #[serde(default)]
    pub queued_auto_turns: u32,
    #[serde(default)]
    pub queued_items: Vec<QueuedTurnSummary>,
    #[serde(default)]
    pub waiting_on_background: bool,
    #[serde(default)]
    pub last_output_preview: Option<String>,
    #[serde(default)]
    pub pid_alive: Option<bool>,
    /// Prompt cache lifetime the provider reported; `None` when it publishes no fixed lifetime.
    #[serde(default)]
    pub cache_ttl_secs: Option<u32>,
    /// When the last turn that sent input to the provider finished.
    #[serde(default)]
    pub cache_touched_at: Option<i64>,
    #[serde(default)]
    pub last_turn_cache_read_tokens: u64,
    #[serde(default)]
    pub last_turn_cache_write_tokens: u64,
    #[serde(default)]
    pub last_turn_input_tokens: u64,
    /// Set while a turn runs in a sandbox VM, and after one whose VM could not start. Absent for an agent on this machine.
    // why: the room shows "Starting", "Running" or "VM start failed" from the same status that says "Last turn failed", so the two can never disagree
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<SandboxRunNote>,
}

impl AgentRunStatus {
    #[must_use]
    pub fn idle(
        provider: ProviderPlan,
        model: impl Into<String>,
        session_active: bool,
        now: Timestamp,
    ) -> Self {
        Self {
            phase: "idle".to_string(),
            detail: if session_active {
                "Active session".to_string()
            } else {
                "Ready".to_string()
            },
            provider,
            model: model.into(),
            session_active,
            updated_at: now,
            started_at: None,
            pid: None,
            last_activity_at: None,
            queued_turns: 0,
            queued_human_turns: 0,
            queued_auto_turns: 0,
            queued_items: Vec::new(),
            waiting_on_background: false,
            last_output_preview: None,
            pid_alive: None,
            cache_ttl_secs: None,
            cache_touched_at: None,
            last_turn_cache_read_tokens: 0,
            last_turn_cache_write_tokens: 0,
            last_turn_input_tokens: 0,
            sandbox: None,
        }
    }

    /// Copies the stored prompt cache telemetry onto this status.
    pub fn set_cache_telemetry(&mut self, cache: PromptCacheTelemetry) {
        self.cache_ttl_secs = cache.ttl_secs;
        self.cache_touched_at = cache.touched_at;
        self.last_turn_cache_read_tokens = cache.read_tokens;
        self.last_turn_cache_write_tokens = cache.write_tokens;
        self.last_turn_input_tokens = cache.input_tokens;
    }

    #[must_use]
    pub fn is_busy(&self) -> bool {
        matches!(
            self.phase.as_str(),
            "queued" | "starting" | "thinking" | "tool" | "waiting_bg" | "streaming" | "retrying"
        )
    }
}
