use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

use crate::clock::Timestamp;
use crate::error::{CaptainError, ErrorCode};
use crate::provider::{LiveModelInfo, ProviderPlan, ProviderStatus, ReasoningEffort};
use crate::sandbox::{
    MissionSandboxPolicy, SandboxPolicyFallback, SandboxPolicyMode, SandboxPolicyScope,
    SandboxPoolRouting, SandboxProfileId,
};
use crate::security::sanitize_user_text;
use crate::types::{
    AccountId, AgentRunStatus, AuditEntry, ChatMessage, ChatRelation, Event, InboxId, InboxItem,
    InboxKind, Mission, MissionId, MissionMessage, PlanUsageSummary, Project, ProjectId,
    ProviderAccount, SharedFileMeta, Worker, WorkerDefaults, WorkerId, WorkerRole,
};

pub use crate::schedules::{
    CreateScheduleRequest, ListScheduleRunsResponse, ListSchedulesResponse, PreviewScheduleRequest,
    PreviewScheduleResponse, RunNowScheduleResponse, ScheduleWithPreviewResponse,
    UpdateScheduleRequest,
};

pub const PROTOCOL_HEADER: &str = "X-Helmroom-Protocol";
pub const LEGACY_PROTOCOL_HEADER: &str = "X-Captain-Protocol";
pub const PROTOCOL_VERSION: u32 = 1;
pub const DEFAULT_APP_PORT: u16 = 7710;
pub const DEFAULT_SITE_PORT: u16 = 8710;

pub fn validate_protocol_header(raw: Option<&str>) -> Result<(), CaptainError> {
    let Some(val) = raw else {
        return Ok(());
    };
    let parsed: u32 = val.trim().parse().map_err(|_| {
        CaptainError::new(
            ErrorCode::ProtocolMismatch,
            format!("Invalid {PROTOCOL_HEADER} header value '{val}'."),
            format!("Send `{PROTOCOL_HEADER}: {PROTOCOL_VERSION}` or upgrade both `helmroom` and `helmroomd`."),
        )
    })?;
    if parsed != PROTOCOL_VERSION {
        return Err(CaptainError::new(
            ErrorCode::ProtocolMismatch,
            format!("Client protocol {parsed} does not match server protocol {PROTOCOL_VERSION}."),
            "Upgrade `helmroom` and `helmroomd` to the same major protocol version.",
        ));
    }
    Ok(())
}

pub const AVATAR_MAX_CHARS: usize = 32;
pub const AVATAR_MAX_BYTES: usize = 64;
pub const PROJECT_NAME_MAX_CHARS: usize = 80;
pub const PROJECT_NAME_MAX_BYTES: usize = 240;

pub fn validate_project_name(raw: &str) -> Result<String, CaptainError> {
    let clean = sanitize_user_text("name", raw, PROJECT_NAME_MAX_BYTES)?;
    if clean.chars().count() > PROJECT_NAME_MAX_CHARS {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Project name exceeds {PROJECT_NAME_MAX_CHARS} character limit."),
            format!("Shorten the project name to {PROJECT_NAME_MAX_CHARS} characters or fewer."),
        ));
    }
    if clean.chars().any(char::is_control) {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Project name cannot contain control characters.",
            "Remove newline, tab, or other control characters from the project name.",
        ));
    }
    Ok(clean)
}

pub fn validate_avatar_value(raw: &str) -> Result<String, CaptainError> {
    let clean = sanitize_user_text("captain_avatar", raw, AVATAR_MAX_BYTES)?;
    if clean.chars().count() > AVATAR_MAX_CHARS {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("captain_avatar exceeds {AVATAR_MAX_CHARS} character limit."),
            format!("Use an icon ID or emoji up to {AVATAR_MAX_CHARS} characters."),
        ));
    }
    if clean.chars().any(char::is_control) {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "captain_avatar cannot contain control characters.",
            "Remove newline, tab, or other control characters from captain_avatar.",
        ));
    }
    if let Some(rest) = clean.strip_prefix("emoji:") {
        let emoji_part = rest.trim();
        if emoji_part.is_empty() {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "Emoji avatar cannot be empty after 'emoji:'.",
                "Provide a valid emoji such as 'emoji:🦀' or an illustrated icon ID such as 'nova'.",
            ));
        }
        return Ok(format!("emoji:{emoji_part}"));
    }
    Ok(clean)
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// A missing limit keeps the existing value. Explicit null clears it.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdateMissionSandboxPolicyRequest {
    pub mode: Option<SandboxPolicyMode>,
    pub profile_ids: Option<Vec<SandboxProfileId>>,
    pub routing: Option<SandboxPoolRouting>,
    pub scope: Option<SandboxPolicyScope>,
    #[serde(deserialize_with = "deserialize_double_option")]
    pub max_parallel: Option<Option<u32>>,
    pub fallback: Option<SandboxPolicyFallback>,
}

impl UpdateMissionSandboxPolicyRequest {
    pub fn apply(self, current: MissionSandboxPolicy) -> MissionSandboxPolicy {
        let mode = self.mode.unwrap_or(current.mode);
        let base = if mode == current.mode {
            current
        } else {
            MissionSandboxPolicy::default()
        };
        MissionSandboxPolicy {
            mode,
            profile_ids: self.profile_ids.unwrap_or(base.profile_ids),
            routing: self.routing.unwrap_or(base.routing),
            scope: self.scope.unwrap_or(base.scope),
            max_parallel: self.max_parallel.unwrap_or(base.max_parallel),
            fallback: self.fallback.unwrap_or(base.fallback),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateMissionRequest {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub project_id: Option<Option<ProjectId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captain_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captain_avatar: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub sandbox_profile_id: Option<Option<SandboxProfileId>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReorderMissionsRequest {
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    pub mission_ids: Vec<MissionId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReorderMissionsResponse {
    pub missions: Vec<Mission>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateMissionRequest {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub repo_path: String,
    pub target_branch: Option<String>,
    pub captain_provider: ProviderPlan,
    pub captain_model: Option<String>,
    pub captain_reasoning: Option<ReasoningEffort>,
    pub captain_name: Option<String>,
    pub captain_avatar: Option<String>,
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    #[serde(default)]
    pub account_id: Option<AccountId>,
    #[serde(default)]
    pub sandbox_profile_id: Option<SandboxProfileId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateProjectRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub workspace_dir: String,
    #[serde(default)]
    pub parent_project_id: Option<ProjectId>,
    #[serde(default)]
    pub sandbox_profile_id: Option<SandboxProfileId>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateProjectRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub parent_project_id: Option<Option<ProjectId>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub sandbox_profile_id: Option<Option<SandboxProfileId>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReorderProjectsRequest {
    #[serde(default)]
    pub parent_project_id: Option<ProjectId>,
    pub project_ids: Vec<ProjectId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReorderProjectsResponse {
    pub projects: Vec<Project>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListProjectsResponse {
    pub projects: Vec<Project>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateAccountRequest {
    pub provider: ProviderPlan,
    pub label: String,
    #[serde(default)]
    pub auth_method: String,
    #[serde(default)]
    pub workspace_ref: String,
    #[serde(default)]
    pub cli_command: String,
    #[serde(default)]
    pub config_dir: String,
    #[serde(default)]
    pub env_var_name: String,
    #[serde(default)]
    pub secret_value: String,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateAccountRequest {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub cli_command: Option<String>,
    #[serde(default)]
    pub config_dir: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub is_default: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListAccountsResponse {
    pub accounts: Vec<ProviderAccount>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartProviderAuthRequest {
    pub provider: ProviderPlan,
    pub method: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub workspace_ref: String,
    #[serde(default)]
    pub cli_command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompleteProviderAuthRequest {
    #[serde(default)]
    pub token_or_url: String,
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthFlowStatusResponse {
    pub flow_id: String,
    pub provider: ProviderPlan,
    pub method: String,
    pub state: String,
    pub device_code: Option<String>,
    pub verification_url: Option<String>,
    pub captured_token: Option<String>,
    pub status_detail: String,
    pub account: Option<ProviderAccount>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalProfileCandidate {
    pub provider: ProviderPlan,
    pub config_dir: String,
    pub detected: bool,
    pub already_connected: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectLocalProfilesResponse {
    pub candidates: Vec<LocalProfileCandidate>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelsResponse {
    pub models: Vec<LiveModelInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionDetailResponse {
    pub mission: Mission,
    pub workers: Vec<Worker>,
    pub inbox: Vec<InboxItem>,
    pub messages: Vec<MissionMessage>,
    pub chat_messages: Vec<ChatMessage>,
    pub shared_files: Vec<SharedFileMeta>,
    #[serde(default)]
    pub shared_folders: Vec<String>,
    #[serde(default)]
    pub shared_dir: String,
    #[serde(default)]
    pub shared_files_truncated: bool,
    #[serde(default)]
    pub captain_run_state: Option<AgentRunStatus>,
    #[serde(default)]
    pub worker_run_states: BTreeMap<String, AgentRunStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendMissionMessageRequest {
    pub body: String,
    pub from_mission_id: Option<MissionId>,
    pub correlation_id: Option<String>,
    pub hop_depth: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendChatRequest {
    pub mission_id: MissionId,
    pub target_worker_id: Option<WorkerId>,
    pub from_worker_id: Option<WorkerId>,
    pub from_mission_id: Option<MissionId>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub attachments: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BroadcastChatRequest {
    pub body: String,
    #[serde(default)]
    pub mission_ids: Option<Vec<MissionId>>,
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    #[serde(default)]
    pub include_crewmates: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BroadcastDeliveryResult {
    pub mission_id: MissionId,
    pub captain_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<WorkerId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_name: Option<String>,
    pub delivered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BroadcastChatResponse {
    pub total_targeted: usize,
    pub delivered_count: usize,
    pub failed_count: usize,
    pub results: Vec<BroadcastDeliveryResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListChatResponse {
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListWorkspaceResponse {
    pub mission_id: MissionId,
    pub shared_dir: String,
    pub files: Vec<SharedFileMeta>,
    #[serde(default)]
    pub folders: Vec<String>,
    #[serde(default)]
    pub total_files: usize,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub lazy: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WriteWorkspaceFileRequest {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateWorkspaceFolderRequest {
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpawnWorkerRequest {
    pub mission_id: MissionId,
    pub parent_worker_id: Option<WorkerId>,
    pub name: Option<String>,
    pub avatar: Option<String>,
    pub title: String,
    #[serde(default)]
    pub role: Option<WorkerRole>,
    pub prompt: String,
    pub provider: Option<ProviderPlan>,
    pub model: Option<String>,
    pub reasoning_effort: Option<ReasoningEffort>,
    #[serde(default)]
    pub account_id: Option<AccountId>,
    #[serde(default)]
    pub sandbox_profile_id: Option<SandboxProfileId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateNodeProfileRequest {
    pub provider: ProviderPlan,
    pub model: String,
    pub reasoning_effort: ReasoningEffort,
    #[serde(default)]
    pub account_id: Option<AccountId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateWorkerDefaultsRequest {
    pub default_provider: ProviderPlan,
    pub default_model: String,
    pub default_reasoning: ReasoningEffort,
    pub allow_agent_override: bool,
    #[serde(default)]
    pub max_concurrent_workers: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceResponse {
    pub worker_defaults: WorkerDefaults,
    #[serde(default)]
    pub default_role_routing: crate::progress::RoleRoutingConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanUsageResponse {
    pub plans: Vec<PlanUsageSummary>,
    pub worker_defaults: WorkerDefaults,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SteerWorkerRequest {
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpindownWorkerRequest {
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerHandoffSummary {
    pub worker_id: WorkerId,
    pub name: String,
    pub depth: u32,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpindownWorkerResponse {
    pub worker: Worker,
    pub stopped_ids: Vec<WorkerId>,
    pub handoffs: Vec<WorkerHandoffSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DestroyWorkerResponse {
    pub deleted_ids: Vec<WorkerId>,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AskInboxRequest {
    pub mission_id: MissionId,
    pub worker_id: Option<WorkerId>,
    pub kind: Option<InboxKind>,
    pub question: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplyInboxRequest {
    pub reply: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerDiffResponse {
    pub worker_id: WorkerId,
    pub branch: String,
    pub files_changed: u32,
    pub lines_added: u32,
    pub lines_removed: u32,
    pub touched_files: Vec<String>,
    pub overlap_with: Vec<WorkerId>,
    pub diff: String,
    pub logs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProvidersResponse {
    pub mode: String,
    pub providers: Vec<ProviderStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub handle: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MintTokenRequest {
    pub label: String,
    pub role: String,
    pub scopes: Option<Vec<String>>,
    pub mission_id: Option<MissionId>,
    pub worker_id: Option<WorkerId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MintTokenResponse {
    pub token_id: String,
    pub token: String,
    pub role: String,
    pub scopes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    pub ok: bool,
    pub version: String,
    pub protocol: u32,
    pub mode: String,
    pub workspace_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub version: String,
    pub protocol: u32,
    pub mode: String,
    pub listen: String,
    pub data_dir: String,
    pub db_integrity: String,
    pub providers_ready: usize,
    pub providers_total: usize,
    pub checks: Vec<DoctorCheck>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListMissionsResponse {
    pub missions: Vec<Mission>,
    #[serde(default)]
    pub run_states: BTreeMap<String, AgentRunStatus>,
    #[serde(default)]
    pub open_inbox_counts: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListWorkersResponse {
    pub workers: Vec<Worker>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListInboxResponse {
    pub items: Vec<InboxItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListEventsResponse {
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListAuditResponse {
    pub entries: Vec<AuditEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxReplyResponse {
    pub item: InboxItem,
    pub inbox_id: InboxId,
    pub resumed_worker: Option<WorkerId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackSubmission {
    pub product: String,
    pub version: String,
    pub os_arch: String,
    pub category: String,
    pub summary: String,
    pub repro: String,
    pub error_codes: Vec<String>,
    pub doctor_excerpt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PowChallengeResponse {
    pub nonce: String,
    pub difficulty_bits: u8,
    pub expires_at_utc: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopologyMissionWorkspace {
    pub mission_id: MissionId,
    pub shared_dir: String,
    pub files: Vec<SharedFileMeta>,
    #[serde(default)]
    pub folders: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopologySignal {
    pub id: String,
    pub mission_id: MissionId,
    pub from_mission_id: Option<MissionId>,
    pub from_worker_id: Option<WorkerId>,
    pub to_mission_id: MissionId,
    pub to_worker_id: Option<WorkerId>,
    pub sender_name: String,
    pub recipient_name: String,
    pub relation: ChatRelation,
    pub preview: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopologyResponse {
    pub projects: Vec<Project>,
    pub missions: Vec<Mission>,
    pub workers: Vec<Worker>,
    pub captain_run_states: BTreeMap<String, AgentRunStatus>,
    pub worker_run_states: BTreeMap<String, AgentRunStatus>,
    pub open_inbox_counts: BTreeMap<String, u32>,
    pub workspaces: Vec<TopologyMissionWorkspace>,
    pub recent_signals: Vec<TopologySignal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminInterjectRequest {
    pub mission_a: MissionId,
    pub worker_a: Option<WorkerId>,
    pub mission_b: MissionId,
    pub worker_b: Option<WorkerId>,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminInterjectResponse {
    pub message: ChatMessage,
    pub delivered_to: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancelTurnMode {
    #[default]
    StopAll,
    DeliverQueued,
    DeliverHumanOnly,
    ClearAutoBacklog,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CancelTurnRequest {
    #[serde(default)]
    pub mode: CancelTurnMode,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReassignWorkerRequest {
    #[serde(default)]
    pub parent_worker_id: Option<WorkerId>,
}

pub use crate::pins::{
    CreatePinRequest, DeletePinResponse, ListPinsResponse, PinFilter, UpdatePinRequest,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReassignWorkerResponse {
    pub worker: Worker,
    pub previous_parent_worker_id: Option<WorkerId>,
    pub updated_subtree_count: usize,
    pub notified_parent: bool,
}

pub use crate::skills::{
    ApproveSkillProposalRequest, ApproveSkillProposalResponse, CreateSkillProposalRequest,
    CreateSkillRequest, DeleteSkillFileResponse, DeleteSkillResponse, DiscoverSkillsResponse,
    ImportSkillRequest, InitialSkillFile, ListSkillFilesResponse, ListSkillProposalsResponse,
    ListSkillsResponse, ReviewSkillProposalRequest, SkillAttachmentRequest,
    SkillAttachmentResponse, SkillDetailResponse, SkillProposalFileChange, SkillProposalId,
    SkillProposalKind, SkillProposalStatus, SkillProposalSummary, UpdateSkillRequest,
    WriteSkillFileRequest,
};

pub use crate::update::{
    ApplySystemUpdateRequest, ApplySystemUpdateResponse, ReleaseArtifact, ReleaseEntry,
    ReleasesManifest, RestartDaemonResponse, SystemUpdateCheckResponse,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_mission_request_distinguishes_omitted_null_and_project_id()
    -> Result<(), Box<dyn std::error::Error>> {
        let omitted: UpdateMissionRequest = serde_json::from_str(r#"{"captain_name":"Nova"}"#)?;
        assert!(omitted.project_id.is_none());
        assert_eq!(omitted.captain_name.as_deref(), Some("Nova"));
        assert!(omitted.captain_avatar.is_none());

        let unassigned: UpdateMissionRequest = serde_json::from_str(r#"{"project_id":null}"#)?;
        assert_eq!(unassigned.project_id, Some(None));

        let moved: UpdateMissionRequest = serde_json::from_str(r#"{"project_id":"p-12345678"}"#)?;
        assert_eq!(
            moved
                .project_id
                .as_ref()
                .and_then(|p| p.as_ref())
                .map(ProjectId::as_str),
            Some("p-12345678")
        );

        let ser_omitted = serde_json::to_string(&UpdateMissionRequest {
            project_id: None,
            captain_name: Some("Atlas".to_string()),
            captain_avatar: None,
            sandbox_profile_id: None,
        })?;
        assert!(!ser_omitted.contains("project_id"));

        let ser_null = serde_json::to_string(&UpdateMissionRequest {
            project_id: Some(None),
            captain_name: None,
            captain_avatar: None,
            sandbox_profile_id: None,
        })?;
        assert_eq!(ser_null, r#"{"project_id":null}"#);

        Ok(())
    }

    #[test]
    fn validate_avatar_value_supports_ids_and_zwj_emojis() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(validate_avatar_value("nova")?, "nova");
        assert_eq!(validate_avatar_value("emoji:🦀")?, "emoji:🦀");
        assert_eq!(validate_avatar_value("emoji:🏴‍☠️")?, "emoji:🏴‍☠️");
        assert_eq!(validate_avatar_value("emoji:🧑‍🚀")?, "emoji:🧑‍🚀");
        assert_eq!(validate_avatar_value("emoji:  🔥  ")?, "emoji:🔥");
        assert!(validate_avatar_value("").is_err());
        assert!(validate_avatar_value("emoji:").is_err());
        assert!(validate_avatar_value("emoji:   ").is_err());
        assert!(validate_avatar_value("nova\nnext").is_err());
        assert!(validate_avatar_value("nova\u{202E}").is_err());
        assert!(validate_avatar_value(&"a".repeat(33)).is_err());
        Ok(())
    }

    #[test]
    fn broadcast_chat_contract_roundtrips_cleanly() -> Result<(), Box<dyn std::error::Error>> {
        let minimal: BroadcastChatRequest = serde_json::from_str(r#"{"body":"Hello fleet"}"#)?;
        assert_eq!(minimal.body, "Hello fleet");
        assert!(minimal.mission_ids.is_none());
        assert!(minimal.project_id.is_none());
        assert!(!minimal.include_crewmates);

        let with_crew: BroadcastChatRequest =
            serde_json::from_str(r#"{"body":"Hello everyone","include_crewmates":true}"#)?;
        assert!(with_crew.include_crewmates);

        let resp = BroadcastChatResponse {
            total_targeted: 3,
            delivered_count: 2,
            failed_count: 1,
            results: vec![
                BroadcastDeliveryResult {
                    mission_id: MissionId::parse("m-1")?,
                    captain_name: "Alpha".to_string(),
                    worker_id: None,
                    worker_name: None,
                    delivered: true,
                    message_id: Some("chat-abc".to_string()),
                    error: None,
                },
                BroadcastDeliveryResult {
                    mission_id: MissionId::parse("m-1")?,
                    captain_name: "Alpha".to_string(),
                    worker_id: Some(WorkerId::parse("w-1")?),
                    worker_name: Some("Scout".to_string()),
                    delivered: true,
                    message_id: Some("chat-def".to_string()),
                    error: None,
                },
                BroadcastDeliveryResult {
                    mission_id: MissionId::parse("m-2")?,
                    captain_name: "Bravo".to_string(),
                    worker_id: None,
                    worker_name: None,
                    delivered: false,
                    message_id: None,
                    error: Some("No Codex plan is connected yet.".to_string()),
                },
            ],
        };
        let encoded = serde_json::to_string(&resp)?;
        assert!(!encoded.contains("\"error\":null"));
        assert!(!encoded.contains("\"message_id\":null"));
        assert!(!encoded.contains("\"worker_id\":null"));
        assert!(!encoded.contains("\"worker_name\":null"));
        assert!(encoded.contains("\"worker_id\":\"w-1\""));
        assert!(encoded.contains("\"worker_name\":\"Scout\""));
        let decoded: BroadcastChatResponse = serde_json::from_str(&encoded)?;
        assert_eq!(decoded, resp);
        Ok(())
    }
}
