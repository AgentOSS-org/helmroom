//! Pure domain model, state machines, provider specs, and security checks for Helmroom.
#![forbid(unsafe_code)]

pub mod auth;
pub mod clock;
pub mod contract;
pub mod error;
pub mod pins;
pub mod platform;
pub mod progress;
pub mod provider;
pub mod sandbox;
pub mod schedules;
pub mod security;
pub mod skills;
pub mod state;
pub mod types;
pub mod update;

pub use auth::{ActorType, Principal, Scope};
pub use clock::{Clock, FixedClock, SystemClock, Timestamp};
pub use contract::{
    BroadcastChatRequest, BroadcastChatResponse, BroadcastDeliveryResult, LEGACY_PROTOCOL_HEADER,
    PROTOCOL_HEADER, PROTOCOL_VERSION, ReorderMissionsRequest, ReorderMissionsResponse,
    ReorderProjectsRequest, ReorderProjectsResponse, UpdateProjectRequest,
};
pub use error::{CaptainError, ErrorCode, ErrorDetail, ErrorEnvelope};
pub use pins::{
    AGENT_CONTEXT_PINS_MAX_BYTES, CreatePinRequest, DeletePinResponse, ListPinsResponse,
    PIN_BODY_MAX_BYTES, PIN_MAX_TAGS, PIN_TAG_MAX_LEN, PIN_TITLE_MAX_CHARS, PinFilter, PinId,
    PinItem, PinScope, UpdatePinRequest, format_context_pins_section, normalize_pin_tag,
    normalize_pin_tags, validate_pin_body, validate_pin_scope_targets, validate_pin_title,
    validate_source_message_id,
};
pub use progress::{
    AbOption, BannerSlot, BenchmarkCompetitor, BenchmarkGroup, BenchmarkObservation,
    BenchmarkOrigin, BenchmarkProvenance, BenchmarkSplit, BenchmarkSuite, BriefComponent,
    BriefSpec, CardAction, CardActionStyle, CardBarItem, CardComparison, CardId, CardKind,
    CardResponseRecord, CardStatus, ChartBaseline, ChartPoint, ChatCard, ChatCardPayload,
    EnableHillclimbRequest, IdeaStage, LearningVerdict, LineageNode, ListChatCardsResponse,
    MediaFrameSet, MediaFrameSide, MissionProgress, MissionProgressPayload,
    MissionProgressResponse, MissionRoleRoutingResponse, ModelSelector,
    PauseMissionProgressRequest, PostChatCardRequest, ProgressBrief, ProgressChart, ProgressGap,
    ProgressIdea, ProgressLearning, ProgressResearch, ProgressSplit, ProgressTone, ResearchFinding,
    ResearchSourceGroup, ResearchStat, RespondChatCardRequest, RespondChatCardResponse,
    RoleCandidateModel, RoleEntry, RoleProfileOverride, RoleRouting, RoleRoutingConfig,
    RoleRoutingDecision, RoleStrategy, SparklineConfig, SparklineKind, UpdateChatCardRequest,
    UpdateRoleProfilesRequest, UpsertMissionProgressRequest, is_path_inside_vault,
    normalize_vault_path, resolve_role_routing,
};
pub use provider::{
    CostTier, HarnessCommand, LiveModelInfo, ModelSpec, ProviderPlan, ProviderStatus,
    ReasoningEffort, StreamEvent, catalog_live_models, catalog_models, default_model_for,
    estimate_cost_micros, harness_allowed_efforts, lookup_model, model_cost_tier,
    nearest_supported_effort, supported_efforts_for,
};
pub use sandbox::{
    CreateSandboxProfileRequest, DeleteSandboxProfileResponse, DestroySandboxResponse,
    ExposeSandboxPortRequest, ForkSandboxRequest, ListSandboxInstancesResponse,
    ListSandboxKindsResponse, ListSandboxProfilesResponse, MissionSandboxPolicy,
    ProbeSandboxPreviewRequest, RestoreSandboxRequest, SandboxCapabilities, SandboxDetectResponse,
    SandboxExposedPortResponse, SandboxInstance, SandboxInstanceId, SandboxKind, SandboxKindInfo,
    SandboxPolicyFallback, SandboxPolicyMode, SandboxPolicyScope, SandboxPoolRouting,
    SandboxProbePreviewResponse, SandboxProbeResponse, SandboxProfile, SandboxProfileId,
    SandboxProviderDetection, SandboxSnapshotResponse, SandboxState, SandboxTopology,
    SnapshotSandboxRequest, UpdateSandboxProfileRequest, UpdateWorkerSandboxRequest,
    resolve_sandbox_profile_id,
};
pub use schedules::{
    CronSchedule, MAX_ACTIVE_SCHEDULES_PER_MISSION, MIN_INTERVAL_SECS, OverlapPolicy, ScheduleId,
    ScheduleKind, ScheduleRun, ScheduleRunId, ScheduleRunOutcome, ScheduleState, ScheduleStatus,
    ScheduleTransition, ScheduleTransitionEffect, ScheduleTransitionOutcome, ScheduledPrompt,
    apply_schedule_transition, next_cron_fire_after, preview_next_fires,
};
pub use skills::{
    ApproveSkillProposalRequest, ApproveSkillProposalResponse, AttachedSkillRef,
    CreateSkillProposalRequest, CreateSkillRequest, DeleteSkillFileResponse, DeleteSkillResponse,
    DiscoverSkillsResponse, DiscoveredLocalSkill, ImportSkillRequest, InitialSkillFile,
    ListSkillFilesResponse, ListSkillProposalsResponse, ListSkillsResponse,
    MAX_SKILL_PROPOSAL_FILES, ParsedSkillMetadata, ReviewSkillProposalRequest,
    SKILL_FILE_MAX_BYTES, SKILL_TOTAL_MAX_BYTES, SkillAttachment, SkillAttachmentRequest,
    SkillAttachmentResponse, SkillAttachmentScope, SkillDetailResponse, SkillFileContent,
    SkillFileMeta, SkillId, SkillProposalFileChange, SkillProposalId, SkillProposalKind,
    SkillProposalStatus, SkillProposalSummary, SkillRevisionFile, SkillSummary, UpdateSkillRequest,
    ValidatedSkillProposal, WriteSkillFileRequest, compute_skill_revision_fingerprint,
    default_skill_md_template, disambiguate_skill_slug, parse_skill_md_frontmatter,
    render_skills_prompt_section, resolve_create_skill_slug, skills_fingerprint,
    slugify_skill_name, validate_skill_proposal_request, validate_skill_rel_path,
    validate_skill_slug,
};
pub use state::{
    ChatNodeRef, MAX_MESSAGE_HOPS, WorkerState, WorkerTransition, apply_worker_transition,
    detect_file_overlaps, validate_mission_message, validate_node_chat_route,
};
pub use types::{
    AccountId, AuditEntry, ChatMessage, ChatRelation, Event, InboxId, InboxItem, InboxKind,
    InboxStatus, MAX_PROJECT_NESTING_DEPTH, Mission, MissionId, MissionMessage, MissionStatus,
    PlanUsageSummary, Project, ProjectId, ProviderAccount, SharedFile, SharedFileMeta, TokenUsage,
    Worker, WorkerDefaults, WorkerId, WorkerRole, WorkspaceId,
};
pub use update::{
    ApplySystemUpdateRequest, ApplySystemUpdateResponse, DEFAULT_UPDATE_BASE_URL,
    MAX_UPDATE_ARCHIVE_BYTES, MAX_UPDATE_METADATA_BYTES, PrereleaseIdent, ReleaseArtifact,
    ReleaseEntry, ReleasesManifest, RestartDaemonResponse, SUPPORTED_UPDATE_TARGETS, Semver,
    StreamingSha256, SystemUpdateCheckResponse, UPDATE_SIGNER_IDENTITY, UPDATE_SIGNER_NAMESPACE,
    UpgradeDecision, archive_name_for_target, check_upgrade_policy, compare_versions,
    constant_time_eq_bytes, current_target_triple, decode_sha256_hex, expected_binaries_for_target,
    format_version_tag, parse_allowed_signers_from_install_script, parse_semver, parse_sha256sums,
    pinned_allowed_signers, target_triple_for, validate_allowed_signers,
    validate_archive_entry_path, validate_update_base_url,
};
