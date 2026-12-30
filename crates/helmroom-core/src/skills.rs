use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::clock::Timestamp;
use crate::error::{CaptainError, ErrorCode};
use crate::security::sanitize_user_text;
use crate::types::{MissionId, WorkerId, WorkspaceId};

pub const MAX_SKILL_SLUG_LEN: usize = 63;
pub const MAX_SKILL_REL_PATH_LEN: usize = 200;
pub const MAX_SKILL_REL_PATH_DEPTH: usize = 8;
pub const MAX_SKILL_DESCRIPTION_CHARS: usize = 400;
pub const MAX_PROMPT_DESC_CHARS: usize = 180;
pub const SKILL_FILE_MAX_BYTES: u64 = 1_048_576;
pub const SKILL_TOTAL_MAX_BYTES: u64 = 10_485_760;
pub const MAX_SKILL_PROPOSAL_FILES: usize = 32;
pub const MAX_SKILL_PROPOSAL_RATIONALE_BYTES: usize = 2_000;
pub const MAX_SKILL_PROPOSAL_REVIEW_NOTE_BYTES: usize = 1_000;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SkillId(String);

impl SkillId {
    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 64 {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "skill_id must be 1..=64 characters.",
                "Pass a valid skill ID such as `skl-1a2b3c4d`.",
            ));
        }
        if trimmed == "." || trimmed == ".." || trimmed.contains("..") {
            return Err(CaptainError::new(
                ErrorCode::WorktreeEscape,
                "skill_id contains disallowed path traversal sequence.",
                "Use a valid skill ID without '..'.",
            ));
        }
        let valid = trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if !valid {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "skill_id contains invalid characters.",
                "Use only ASCII letters, digits, '.', '_', or '-' for skill_id.",
            ));
        }
        Ok(Self(trimmed.to_string()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillAttachmentScope {
    Global,
    Project,
    Mission,
    Worker,
}

impl SkillAttachmentScope {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
            Self::Mission => "mission",
            Self::Worker => "worker",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "global" => Ok(Self::Global),
            "project" => Ok(Self::Project),
            "mission" | "captain" => Ok(Self::Mission),
            "worker" | "crewmate" => Ok(Self::Worker),
            other => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown skill attachment scope '{other}'."),
                "Use one of: global, project, mission, worker.",
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillAttachment {
    pub id: String,
    pub workspace_id: WorkspaceId,
    pub skill_id: SkillId,
    pub scope: SkillAttachmentScope,
    pub target_id: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillPullRecord {
    pub mission_id: MissionId,
    pub worker_id: Option<WorkerId>,
    pub pull_count: u64,
    pub last_pulled_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSummary {
    pub id: SkillId,
    pub workspace_id: WorkspaceId,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub default_global: bool,
    pub source_path: String,
    pub disk_path: String,
    pub file_count: u32,
    pub total_bytes: u64,
    pub created_by: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    #[serde(default)]
    pub attachments: Vec<SkillAttachment>,
    #[serde(default)]
    pub pull_count: u64,
    #[serde(default)]
    pub last_pulled_at: Option<Timestamp>,
    #[serde(default)]
    pub pulls: Vec<SkillPullRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillFileMeta {
    pub path: String,
    pub size_bytes: u64,
    pub executable: bool,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillFileContent {
    pub skill_id: SkillId,
    pub slug: String,
    pub path: String,
    pub content: String,
    pub size_bytes: u64,
    pub executable: bool,
    #[serde(default)]
    pub is_binary: bool,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredLocalSkill {
    pub source_root: String,
    pub path: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub has_skill_md: bool,
    pub already_imported: bool,
    pub file_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachedSkillRef {
    pub id: SkillId,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub disk_path: String,
    pub skill_md_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSkillMetadata {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InitialSkillFile {
    pub path: String,
    pub content: String,
    #[serde(default)]
    pub executable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSkillRequest {
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub skill_md: Option<String>,
    #[serde(default)]
    pub default_global: bool,
    #[serde(default)]
    pub files: Vec<InitialSkillFile>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateSkillRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub default_global: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportSkillRequest {
    pub path: String,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub default_global: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WriteSkillFileRequest {
    pub content: String,
    #[serde(default)]
    pub executable: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillAttachmentRequest {
    pub scope: SkillAttachmentScope,
    #[serde(default)]
    pub target_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListSkillsResponse {
    pub skills: Vec<SkillSummary>,
    pub skills_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoverSkillsResponse {
    pub skills: Vec<DiscoveredLocalSkill>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillDetailResponse {
    pub skill: SkillSummary,
    pub files: Vec<SkillFileMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListSkillFilesResponse {
    pub skill_id: SkillId,
    pub slug: String,
    pub disk_path: String,
    pub files: Vec<SkillFileMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteSkillResponse {
    pub deleted: bool,
    pub id: SkillId,
    pub slug: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteSkillFileResponse {
    pub deleted: bool,
    pub path: String,
    pub skill: SkillSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillAttachmentResponse {
    pub skill: SkillSummary,
    pub attachment: Option<SkillAttachment>,
    pub attached: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SkillProposalId(String);

impl SkillProposalId {
    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 64 {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "proposal_id must be 1..=64 characters.",
                "Pass a valid skill proposal ID such as `sp-1a2b3c4d`.",
            ));
        }
        if trimmed == "." || trimmed == ".." || trimmed.contains("..") {
            return Err(CaptainError::new(
                ErrorCode::WorktreeEscape,
                "proposal_id contains disallowed path traversal sequence.",
                "Use a valid proposal ID without '..'.",
            ));
        }
        let valid = trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if !valid {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "proposal_id contains invalid characters.",
                "Use only ASCII letters, digits, '.', '_', or '-' for proposal_id.",
            ));
        }
        Ok(Self(trimmed.to_string()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillProposalKind {
    CreateSkill,
    UpdateSkill,
}

impl SkillProposalKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CreateSkill => "create_skill",
            Self::UpdateSkill => "update_skill",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "create_skill" => Ok(Self::CreateSkill),
            "update_skill" => Ok(Self::UpdateSkill),
            other => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown skill proposal kind '{other}'."),
                "Use one of: create_skill, update_skill.",
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillProposalStatus {
    Pending,
    Approved,
    Rejected,
    Superseded,
}

impl SkillProposalStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Superseded => "superseded",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" => Ok(Self::Pending),
            "approved" => Ok(Self::Approved),
            "rejected" => Ok(Self::Rejected),
            "superseded" => Ok(Self::Superseded),
            other => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown skill proposal status '{other}'."),
                "Use one of: pending, approved, rejected, superseded.",
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillProposalFileChange {
    pub path: String,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub executable: bool,
    #[serde(default)]
    pub delete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSkillProposalRequest {
    pub kind: SkillProposalKind,
    #[serde(default)]
    pub target_skill_id: Option<String>,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub default_global: Option<bool>,
    #[serde(default)]
    pub files: Vec<SkillProposalFileChange>,
    #[serde(default)]
    pub rationale: Option<String>,
    #[serde(default)]
    pub mission_id: Option<MissionId>,
    #[serde(default)]
    pub worker_id: Option<WorkerId>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReviewSkillProposalRequest {
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ApproveSkillProposalRequest {
    #[serde(default)]
    pub note: Option<String>,
    /// Applies an update even though the skill changed after the proposal was written.
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillProposalSummary {
    pub id: SkillProposalId,
    pub workspace_id: WorkspaceId,
    pub kind: SkillProposalKind,
    pub target_skill_id: Option<SkillId>,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub default_global: bool,
    pub files: Vec<SkillProposalFileChange>,
    pub rationale: String,
    pub proposed_by: String,
    pub mission_id: Option<MissionId>,
    pub worker_id: Option<WorkerId>,
    pub status: SkillProposalStatus,
    pub reviewed_by: Option<String>,
    pub review_note: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Fingerprint of the target skill when an update proposal was written; absent on proposals from before it was recorded.
    #[serde(default)]
    pub base_fingerprint: Option<String>,
    #[serde(default)]
    pub base_updated_at: Option<Timestamp>,
    #[serde(default)]
    pub superseded_by_proposal_id: Option<SkillProposalId>,
    /// The approved proposal that changed the target skill while this one was still pending.
    #[serde(default)]
    pub outdated_by_proposal_id: Option<SkillProposalId>,
    /// True on a pending update whose target skill no longer matches what the proposal was written against.
    #[serde(default)]
    pub is_stale: bool,
    #[serde(default)]
    pub stale_reason: Option<String>,
    /// How many other pending proposals target the same skill.
    #[serde(default)]
    pub competing_pending_count: usize,
}

/// One file of a skill as it enters the skill's revision fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SkillRevisionFile {
    pub rel_path: String,
    pub executable: bool,
    pub content_sha256: String,
}

fn hash_revision_field(hasher: &mut Sha256, bytes: &[u8]) {
    // why: a length before each field keeps two different field lists from hashing the same bytes
    hasher.update(u64::try_from(bytes.len()).unwrap_or(u64::MAX).to_be_bytes());
    hasher.update(bytes);
}

/// The SHA-256 of a skill's name, description, global flag and files, as lowercase hex.
/// The order the files are passed in does not change the result.
#[must_use]
pub fn compute_skill_revision_fingerprint(
    skill: &SkillSummary,
    files_on_disk: &[SkillRevisionFile],
) -> String {
    let mut files: Vec<&SkillRevisionFile> = files_on_disk.iter().collect();
    files.sort();
    let mut hasher = Sha256::new();
    hasher.update(b"helmroom-skill-revision-v1");
    hash_revision_field(&mut hasher, skill.name.as_bytes());
    hash_revision_field(&mut hasher, skill.description.as_bytes());
    hasher.update([u8::from(skill.default_global)]);
    hasher.update(u64::try_from(files.len()).unwrap_or(u64::MAX).to_be_bytes());
    for file in files {
        hash_revision_field(&mut hasher, file.rel_path.as_bytes());
        hasher.update([u8::from(file.executable)]);
        hash_revision_field(&mut hasher, file.content_sha256.as_bytes());
    }
    hex::encode(hasher.finalize())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListSkillProposalsResponse {
    pub proposals: Vec<SkillProposalSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApproveSkillProposalResponse {
    pub proposal: SkillProposalSummary,
    pub skill: SkillSummary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedSkillProposal {
    pub kind: SkillProposalKind,
    pub target_skill_key: Option<String>,
    pub slug: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub default_global: Option<bool>,
    pub files: Vec<SkillProposalFileChange>,
    pub rationale: String,
}

pub fn validate_skill_slug(raw: &str) -> Result<String, CaptainError> {
    if raw.is_empty() || raw.len() > MAX_SKILL_SLUG_LEN {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Skill slug must be 1..={MAX_SKILL_SLUG_LEN} characters."),
            "Use lowercase kebab-case such as `release-checklist` or `rust-qa`.",
        ));
    }
    if raw.contains("..") || raw.contains('/') || raw.contains('\\') || raw.contains('\0') {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            format!("Disallowed path sequence in skill slug '{raw}'."),
            "Skill slugs must match ^[a-z0-9][a-z0-9-]{0,62}$ with no slashes or '..'.",
        ));
    }
    if raw.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
    }) {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Skill slug cannot contain whitespace or control characters.",
            "Use lowercase kebab-case such as `release-checklist`.",
        ));
    }
    let bytes = raw.as_bytes();
    let first_ok = bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
    if !first_ok {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Skill slug '{raw}' must start with a lowercase letter or digit."),
            "Use lowercase kebab-case matching ^[a-z0-9][a-z0-9-]{0,62}$.",
        ));
    }
    let all_ok = bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-');
    if !all_ok {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Skill slug '{raw}' contains disallowed characters."),
            "Use only lowercase ASCII letters, digits, and hyphens (^[a-z0-9][a-z0-9-]{0,62}$).",
        ));
    }
    Ok(raw.to_string())
}

pub fn slugify_skill_name(name: &str) -> Result<String, CaptainError> {
    let mut out = String::with_capacity(name.len().min(MAX_SKILL_SLUG_LEN));
    let mut prev_dash = true;
    for ch in name.chars() {
        if out.len() >= MAX_SKILL_SLUG_LEN {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() && out.len() < MAX_SKILL_SLUG_LEN {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Skill name cannot be converted into a valid slug.",
            "Include at least one ASCII letter or digit in the skill name, or pass an explicit lowercase kebab-case slug.",
        ));
    }
    validate_skill_slug(trimmed)
}

pub fn resolve_create_skill_slug(
    slug: Option<&str>,
    name: Option<&str>,
) -> Result<(String, bool), CaptainError> {
    if let Some(raw_slug) = slug
        && !raw_slug.trim().is_empty()
    {
        return Ok((validate_skill_slug(raw_slug)?, false));
    }
    if let Some(raw_name) = name
        && !raw_name.trim().is_empty()
    {
        return Ok((slugify_skill_name(raw_name)?, true));
    }
    Err(CaptainError::new(
        ErrorCode::InvalidInput,
        "Skill creation requires a name or slug.",
        "Provide `name` (for an auto-generated slug) or an explicit lowercase kebab-case `slug`.",
    ))
}

pub fn disambiguate_skill_slug(base_slug: &str, suffix_num: u32) -> Result<String, CaptainError> {
    let clean_base = validate_skill_slug(base_slug)?;
    if suffix_num <= 1 {
        return Ok(clean_base);
    }
    let suffix = format!("-{suffix_num}");
    let max_prefix_len = MAX_SKILL_SLUG_LEN.saturating_sub(suffix.len());
    let prefix = clean_base[..clean_base.len().min(max_prefix_len)].trim_end_matches('-');
    if prefix.is_empty() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Unable to disambiguate skill slug within length limit.",
            "Choose a shorter explicit slug.",
        ));
    }
    validate_skill_slug(&format!("{prefix}{suffix}"))
}

pub fn validate_skill_proposal_request(
    req: &CreateSkillProposalRequest,
) -> Result<ValidatedSkillProposal, CaptainError> {
    if req.files.len() > MAX_SKILL_PROPOSAL_FILES {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Skill proposal exceeds maximum of {MAX_SKILL_PROPOSAL_FILES} file changes."),
            "Split large updates into smaller proposals (at most 32 files per proposal).",
        ));
    }

    let mut seen_paths = BTreeSet::new();
    let mut clean_files = Vec::with_capacity(req.files.len());
    let mut total_bytes = 0u64;

    for change in &req.files {
        let rel = validate_skill_rel_path(&change.path)?;
        if !seen_paths.insert(rel.clone()) {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Duplicate file change for '{rel}' in skill proposal."),
                "Include each relative path at most once per proposal.",
            ));
        }
        if change.delete {
            if req.kind == SkillProposalKind::CreateSkill {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("Cannot mark '{rel}' for deletion in a create_skill proposal."),
                    "Use update_skill proposals to delete files from an existing skill.",
                ));
            }
            clean_files.push(SkillProposalFileChange {
                path: rel,
                content: None,
                executable: false,
                delete: true,
            });
        } else {
            let Some(ref content) = change.content else {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("File change '{rel}' requires `content` when `delete` is false."),
                    "Provide UTF-8 file `content` or set `delete: true`.",
                ));
            };
            let bytes = u64::try_from(content.len()).unwrap_or(u64::MAX);
            if bytes > SKILL_FILE_MAX_BYTES {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("Proposed file '{rel}' exceeds the 1 MiB per-file limit."),
                    "Keep individual proposed skill files under 1 MiB.",
                ));
            }
            total_bytes = total_bytes.saturating_add(bytes);
            if total_bytes > SKILL_TOTAL_MAX_BYTES {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Skill proposal exceeds the 10 MiB total size limit.",
                    "Reduce total payload size across proposed files.",
                ));
            }
            clean_files.push(SkillProposalFileChange {
                path: rel,
                content: Some(content.clone()),
                executable: change.executable,
                delete: false,
            });
        }
    }

    let name = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| sanitize_user_text("name", s, 120))
        .transpose()?;
    let description = match req.description.as_deref() {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Some(String::new())
            } else {
                Some(sanitize_user_text("description", trimmed, 500)?)
            }
        }
        None => None,
    };
    let rationale = match req.rationale.as_deref().map(str::trim) {
        Some(raw) if !raw.is_empty() => {
            sanitize_user_text("rationale", raw, MAX_SKILL_PROPOSAL_RATIONALE_BYTES)?
        }
        _ => String::new(),
    };

    match req.kind {
        SkillProposalKind::CreateSkill => {
            let (slug, _) = resolve_create_skill_slug(req.slug.as_deref(), name.as_deref())?;
            Ok(ValidatedSkillProposal {
                kind: req.kind,
                target_skill_key: None,
                slug: Some(slug),
                name,
                description,
                default_global: req.default_global,
                files: clean_files,
                rationale,
            })
        }
        SkillProposalKind::UpdateSkill => {
            let target_raw = req
                .target_skill_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Update skill proposal requires `target_skill_id` (skill ID or slug).",
                        "Pass `--update <slug_or_id>` or set `target_skill_id`.",
                    )
                })?;
            if target_raw.len() > 64
                || target_raw.contains("..")
                || target_raw.contains('/')
                || target_raw.contains('\\')
                || target_raw.contains('\0')
            {
                return Err(CaptainError::new(
                    ErrorCode::WorktreeEscape,
                    "target_skill_id contains disallowed characters or length.",
                    "Pass a plain skill slug or skill ID.",
                ));
            }
            let has_metadata_change =
                name.is_some() || description.is_some() || req.default_global.is_some();
            if clean_files.is_empty() && !has_metadata_change {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Skill update proposal has no file or metadata changes.",
                    "Include at least one file change (--file / --delete-file) or metadata field (--name / --description / --global).",
                ));
            }
            Ok(ValidatedSkillProposal {
                kind: req.kind,
                target_skill_key: Some(target_raw.to_string()),
                slug: None,
                name,
                description,
                default_global: req.default_global,
                files: clean_files,
                rationale,
            })
        }
    }
}

pub fn validate_skill_rel_path(raw: &str) -> Result<String, CaptainError> {
    if raw.contains('\0')
        || raw.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
    {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            "Null bytes, control characters, and bidi overrides are rejected in skill file paths.",
            "Use clean relative forward-slash paths such as `SKILL.md` or `scripts/run.sh`.",
        ));
    }
    let trimmed = raw.trim().trim_start_matches("./");
    if trimmed.is_empty() || trimmed.len() > MAX_SKILL_REL_PATH_LEN {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Skill file path must be 1..={MAX_SKILL_REL_PATH_LEN} characters."),
            "Pass a clean relative path such as `SKILL.md` or `scripts/run.sh`.",
        ));
    }
    if trimmed.starts_with('/') || trimmed.contains('\\') {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            "Absolute paths and backslashes are rejected in skill file paths.",
            "Use clean relative forward-slash paths inside the skill folder.",
        ));
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(CaptainError::new(
                ErrorCode::WorktreeEscape,
                format!("Disallowed path segment '{seg}' in skill file path."),
                "Avoid empty segments, '.', or '..' in skill file paths.",
            ));
        }
        let valid = seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if !valid {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Invalid characters in skill file path segment '{seg}'."),
                "Use ASCII letters, digits, '.', '_', or '-' in skill file names.",
            ));
        }
        parts.push(seg);
    }
    if parts.len() > MAX_SKILL_REL_PATH_DEPTH {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Skill file path exceeds max nesting depth of {MAX_SKILL_REL_PATH_DEPTH}."),
            "Keep skill files within 8 directory levels.",
        ));
    }
    Ok(parts.join("/"))
}

#[must_use]
pub fn parse_skill_md_frontmatter(slug: &str, raw_content: &str) -> ParsedSkillMetadata {
    let cleaned = raw_content.strip_prefix('\u{feff}').unwrap_or(raw_content);
    let normalized = cleaned.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();

    let mut parsed_name: Option<String> = None;
    let mut parsed_desc: Option<String> = None;
    let mut body_start_idx = 0usize;

    if lines.first().is_some_and(|first| first.trim_end() == "---") {
        let mut close_idx = None;
        for (idx, line) in lines.iter().enumerate().skip(1) {
            let trimmed = line.trim_end();
            if trimmed == "---" || trimmed == "..." {
                close_idx = Some(idx);
                break;
            }
        }
        if let Some(end_idx) = close_idx {
            let fm_lines = &lines[1..end_idx];
            let (fm_name, fm_desc) = parse_yaml_subset(fm_lines);
            parsed_name = fm_name;
            parsed_desc = fm_desc;
            body_start_idx = end_idx + 1;
        }
    }

    let name = parsed_name
        .map(|s| collapse_inline_ws(&s))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| slug.to_string());

    let description = parsed_desc
        .map(|s| collapse_inline_ws(&s))
        .filter(|s| !s.is_empty())
        .or_else(|| extract_first_body_line(&lines[body_start_idx..]))
        .unwrap_or_default();

    ParsedSkillMetadata {
        name: truncate_chars(&name, 120),
        description: truncate_chars(&description, MAX_SKILL_DESCRIPTION_CHARS),
    }
}

fn parse_yaml_subset(lines: &[&str]) -> (Option<String>, Option<String>) {
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty()
            || line.trim_start().starts_with('#')
            || line.starts_with(' ')
            || line.starts_with('\t')
        {
            i += 1;
            continue;
        }
        let Some((raw_key, raw_rest)) = line.split_once(':') else {
            i += 1;
            continue;
        };
        let key = raw_key.trim().to_ascii_lowercase();
        let val_head = raw_rest.trim();
        let (value, next_i) = parse_yaml_scalar_value(val_head, lines, i + 1);
        match key.as_str() {
            "name" if !value.is_empty() => {
                name = Some(value);
            }
            "description" if !value.is_empty() => {
                description = Some(value);
            }
            _ => {}
        }
        i = next_i;
    }

    (name, description)
}

fn parse_yaml_scalar_value(head: &str, lines: &[&str], start_next: usize) -> (String, usize) {
    let block_token = head.split_whitespace().next().unwrap_or("");
    let is_folded = matches!(block_token, ">" | ">-" | ">+");
    let is_literal = matches!(block_token, "|" | "|-" | "|+");
    if is_folded || is_literal {
        let mut collected: Vec<String> = Vec::new();
        let mut base_indent: Option<usize> = None;
        let mut idx = start_next;
        while idx < lines.len() {
            let ln = lines[idx];
            if ln.trim().is_empty() {
                collected.push(String::new());
                idx += 1;
                continue;
            }
            let indent = ln.bytes().take_while(|b| *b == b' ' || *b == b'\t').count();
            if indent == 0 {
                break;
            }
            let min_indent = *base_indent.get_or_insert(indent);
            if indent < min_indent {
                break;
            }
            let stripped = ln.get(min_indent..).unwrap_or(ln.trim_start());
            collected.push(stripped.trim_end().to_string());
            idx += 1;
        }
        while collected.last().is_some_and(String::is_empty) {
            collected.pop();
        }
        let joined = if is_folded {
            fold_yaml_block(&collected)
        } else {
            collected.join("\n")
        };
        return (joined.trim().to_string(), idx);
    }

    if head.is_empty() {
        let mut parts: Vec<String> = Vec::new();
        let mut idx = start_next;
        while idx < lines.len() {
            let ln = lines[idx];
            if ln.trim().is_empty() {
                idx += 1;
                continue;
            }
            if !ln.starts_with(' ') && !ln.starts_with('\t') {
                break;
            }
            parts.push(ln.trim().to_string());
            idx += 1;
        }
        return (parts.join(" "), idx);
    }

    if head.starts_with('"') {
        let mut buf = head.to_string();
        let mut idx = start_next;
        while !has_closing_double_quote(&buf) && idx < lines.len() {
            buf.push(' ');
            buf.push_str(lines[idx].trim());
            idx += 1;
        }
        return (unquote_double(&buf), idx);
    }

    if head.starts_with('\'') {
        let mut buf = head.to_string();
        let mut idx = start_next;
        while !has_closing_single_quote(&buf) && idx < lines.len() {
            buf.push(' ');
            buf.push_str(lines[idx].trim());
            idx += 1;
        }
        return (unquote_single(&buf), idx);
    }

    let mut parts = vec![strip_inline_yaml_comment(head)];
    let mut idx = start_next;
    while idx < lines.len() {
        let ln = lines[idx];
        if ln.trim().is_empty() {
            break;
        }
        if !ln.starts_with(' ') && !ln.starts_with('\t') {
            break;
        }
        parts.push(strip_inline_yaml_comment(ln.trim()));
        idx += 1;
    }
    (parts.join(" ").trim().to_string(), idx)
}

fn fold_yaml_block(lines: &[String]) -> String {
    let mut out = String::new();
    let mut pending_blank = false;
    for line in lines {
        if line.is_empty() {
            if !out.is_empty() {
                pending_blank = true;
            }
            continue;
        }
        if !out.is_empty() {
            if pending_blank {
                out.push('\n');
                pending_blank = false;
            } else {
                out.push(' ');
            }
        }
        out.push_str(line.trim());
    }
    out
}

fn has_closing_double_quote(raw: &str) -> bool {
    let Some(rest) = raw.strip_prefix('"') else {
        return true;
    };
    let mut escaped = false;
    for ch in rest.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return true;
        }
    }
    false
}

fn unquote_double(raw: &str) -> String {
    let Some(rest) = raw.strip_prefix('"') else {
        return raw.trim().to_string();
    };
    let mut out = String::with_capacity(rest.len());
    let mut escaped = false;
    for ch in rest.chars() {
        if escaped {
            match ch {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            break;
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

fn has_closing_single_quote(raw: &str) -> bool {
    let Some(rest) = raw.strip_prefix('\'') else {
        return true;
    };
    let mut chars = rest.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\'' {
            if chars.peek() == Some(&'\'') {
                let _ = chars.next();
            } else {
                return true;
            }
        }
    }
    false
}

fn unquote_single(raw: &str) -> String {
    let Some(rest) = raw.strip_prefix('\'') else {
        return raw.trim().to_string();
    };
    let mut out = String::with_capacity(rest.len());
    let mut chars = rest.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\'' {
            if chars.peek() == Some(&'\'') {
                let _ = chars.next();
                out.push('\'');
            } else {
                break;
            }
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

fn strip_inline_yaml_comment(raw: &str) -> String {
    if let Some(pos) = raw.find(" #") {
        raw[..pos].trim_end().to_string()
    } else {
        raw.to_string()
    }
}

fn extract_first_body_line(lines: &[&str]) -> Option<String> {
    let mut in_fence = false;
    for raw in lines {
        let trimmed = raw.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('#')
            || trimmed == "---"
            || trimmed == "***"
            || trimmed == "___"
            || trimmed.starts_with("<!--")
        {
            continue;
        }
        let cleaned = trimmed.trim_start_matches(['>', '-', '*', ' ']).trim();
        if !cleaned.is_empty() {
            return Some(collapse_inline_ws(cleaned));
        }
    }
    None
}

fn collapse_inline_ws(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    let mut end_byte = raw.len();
    for (count, (byte_idx, _)) in raw.char_indices().enumerate() {
        if count == max_chars {
            end_byte = byte_idx;
            break;
        }
    }
    raw[..end_byte].to_string()
}

#[must_use]
pub fn default_skill_md_template(slug: &str, name: &str, description: &str) -> String {
    let clean_name = if name.trim().is_empty() {
        slug
    } else {
        name.trim()
    };
    let clean_desc = if description.trim().is_empty() {
        "Describe when an agent should load and use this skill."
    } else {
        description.trim()
    };
    let escaped_name = clean_name.replace('\\', "\\\\").replace('"', "\\\"");
    let escaped_desc = clean_desc.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "---\nname: \"{escaped_name}\"\ndescription: \"{escaped_desc}\"\n---\n\n# {clean_name}\n\n{clean_desc}\n\n## Instructions\n\n- Outline the step-by-step workflow here.\n- Place helper scripts in `scripts/` and reference docs in `references/`.\n"
    )
}

#[must_use]
pub fn render_skills_prompt_section(skills: &[AttachedSkillRef]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut lines = Vec::with_capacity(skills.len() + 3);
    lines.push("<helmroom_skills>".to_string());
    lines.push(
        "Reusable skills attached to your context (progressive disclosure: read a skill's SKILL.md and run helper scripts directly from its folder only when relevant):"
            .to_string(),
    );
    for skill in skills {
        let one_line_desc = truncate_chars(
            &collapse_inline_ws(&skill.description),
            MAX_PROMPT_DESC_CHARS,
        );
        let desc_part = if one_line_desc.is_empty() {
            "No summary provided.".to_string()
        } else {
            one_line_desc
        };
        let label = if skill.name.eq_ignore_ascii_case(&skill.slug) {
            skill.slug.clone()
        } else {
            format!("{} ({})", skill.slug, collapse_inline_ws(&skill.name))
        };
        lines.push(format!(
            "- {label}: {desc_part} | dir: {} | SKILL.md: {}",
            skill.disk_path, skill.skill_md_path
        ));
    }
    lines.push("</helmroom_skills>".to_string());
    lines.join("\n")
}

#[must_use]
pub fn skills_fingerprint(skills: &[AttachedSkillRef]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut parts = Vec::with_capacity(skills.len());
    for s in skills {
        parts.push(format!(
            "{}|{}|{}|{}",
            s.slug,
            collapse_inline_ws(&s.name),
            collapse_inline_ws(&s.description),
            s.disk_path
        ));
    }
    parts.join("\n")
}

#[must_use]
pub fn detect_pulled_skill_slugs_from_tool_frame(
    line: &str,
    skills_dir: &str,
    attached_skills: &[AttachedSkillRef],
) -> Vec<String> {
    if attached_skills.is_empty() {
        return Vec::new();
    }
    let trimmed = line.trim();
    if trimmed.is_empty() || !trimmed.starts_with('{') {
        return Vec::new();
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return Vec::new();
    };

    let mut tool_strings = Vec::new();
    extract_tool_invocation_strings(&val, &mut tool_strings);
    if tool_strings.is_empty() {
        return Vec::new();
    }

    let norm_skills_dir = normalize_skill_path(skills_dir);
    let mut matched = BTreeSet::new();

    for raw in &tool_strings {
        let norm_hay = normalize_path_separators(raw);
        for skill in attached_skills {
            if matched.contains(&skill.slug) {
                continue;
            }
            if matches_skill_in_tool_string(&norm_hay, &norm_skills_dir, skill) {
                matched.insert(skill.slug.clone());
            }
        }
    }

    matched.into_iter().collect()
}

fn extract_tool_invocation_strings(v: &serde_json::Value, out: &mut Vec<String>) {
    let event_type = v
        .get("type")
        .or_else(|| v.get("event"))
        .and_then(serde_json::Value::as_str);

    if event_type == Some("assistant")
        && let Some(items) = v
            .pointer("/message/content")
            .and_then(serde_json::Value::as_array)
    {
        for item in items {
            if item.get("type").and_then(serde_json::Value::as_str) == Some("tool_use")
                && let Some(input) = item.get("input")
            {
                collect_json_strings(input, out, 0);
            }
        }
    }

    if matches!(event_type, Some("tool_use" | "tool_execution_start")) {
        for key in ["parameters", "input", "arguments", "args"] {
            if let Some(sub) = v.get(key) {
                collect_json_strings(sub, out, 0);
            }
        }
        if let Some(sub) = v.pointer("/part/state/input") {
            collect_json_strings(sub, out, 0);
        }
        if let Some(sub) = v.pointer("/part/input") {
            collect_json_strings(sub, out, 0);
        }
    }

    if let Some(step) = v.get("step")
        && step
            .get("type")
            .or_else(|| step.get("step_type"))
            .and_then(serde_json::Value::as_str)
            == Some("tool")
    {
        for key in ["input", "parameters", "arguments", "args"] {
            if let Some(sub) = step.get(key) {
                collect_json_strings(sub, out, 0);
            }
        }
    }

    if event_type == Some("step_update")
        && let Some(step) = v.get("step_update")
        && step
            .get("step_type")
            .or_else(|| step.get("type"))
            .and_then(serde_json::Value::as_str)
            == Some("tool")
    {
        for key in ["input", "parameters", "arguments", "args"] {
            if let Some(sub) = step.get(key) {
                collect_json_strings(sub, out, 0);
            }
        }
    }

    if matches!(event_type, Some("item.started" | "item.completed"))
        && let Some(item) = v.get("item")
        && matches!(
            item.get("type").and_then(serde_json::Value::as_str),
            Some("command_execution" | "mcp_tool_call" | "tool_call" | "file_change")
        )
    {
        for key in ["command", "input", "arguments", "path"] {
            if let Some(sub) = item.get(key) {
                collect_json_strings(sub, out, 0);
            }
        }
        if let Some(changes) = item.get("changes").and_then(serde_json::Value::as_array) {
            for change in changes {
                if let Some(path) = change.get("path") {
                    collect_json_strings(path, out, 0);
                }
            }
        }
    }
}

fn collect_json_strings(val: &serde_json::Value, out: &mut Vec<String>, depth: usize) {
    if depth > 16 {
        return;
    }
    match val {
        serde_json::Value::String(s) => {
            if !s.is_empty() {
                out.push(s.clone());
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_json_strings(item, out, depth + 1);
            }
        }
        serde_json::Value::Object(map) => {
            for item in map.values() {
                collect_json_strings(item, out, depth + 1);
            }
        }
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {}
    }
}

/// Turns backslashes into `/` and collapses repeats, so escaped Windows paths compare equal to plain ones.
fn normalize_path_separators(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let ch = if ch == '\\' { '/' } else { ch };
        if ch != '/' || !out.ends_with('/') {
            out.push(ch);
        }
    }
    out
}

fn normalize_skill_path(raw: &str) -> String {
    normalize_path_separators(raw.trim())
        .trim_end_matches('/')
        .to_string()
}

const SKILLS_DIR_REFS: [&str; 10] = [
    "$HELMROOM_SKILLS_DIR",
    "${HELMROOM_SKILLS_DIR}",
    "$env:HELMROOM_SKILLS_DIR",
    "${env:HELMROOM_SKILLS_DIR}",
    "%HELMROOM_SKILLS_DIR%",
    "$CAPTAIN_SKILLS_DIR",
    "${CAPTAIN_SKILLS_DIR}",
    "$env:CAPTAIN_SKILLS_DIR",
    "${env:CAPTAIN_SKILLS_DIR}",
    "%CAPTAIN_SKILLS_DIR%",
];

fn contains_skill_dir_path(norm_hay: &str, dir: &str) -> bool {
    if contains_exact_path_prefix(norm_hay, dir) {
        return true;
    }
    let mut head = dir.chars();
    let (Some(drive), Some(':')) = (head.next(), head.next()) else {
        return false;
    };
    if !drive.is_ascii_alphabetic() {
        return false;
    }
    // why: Windows paths ignore case, and Git Bash writes `C:/x` as `/c/x`
    let hay = norm_hay.to_ascii_lowercase();
    let dir = dir.to_ascii_lowercase();
    contains_exact_path_prefix(&hay, &dir)
        || contains_exact_path_prefix(&hay, &format!("/{}{}", &dir[..1], &dir[2..]))
}

fn matches_skill_in_tool_string(
    norm_hay: &str,
    norm_skills_dir: &str,
    skill: &AttachedSkillRef,
) -> bool {
    let disk_path = normalize_skill_path(&skill.disk_path);
    if !disk_path.is_empty() && contains_skill_dir_path(norm_hay, &disk_path) {
        return true;
    }
    if !norm_skills_dir.is_empty() {
        let joined = format!("{norm_skills_dir}/{}", skill.slug);
        if joined != disk_path && contains_skill_dir_path(norm_hay, &joined) {
            return true;
        }
    }
    if norm_hay.contains("_SKILLS_DIR")
        && SKILLS_DIR_REFS
            .iter()
            .any(|var| contains_exact_path_prefix(norm_hay, &format!("{var}/{}", skill.slug)))
    {
        return true;
    }
    matches_helmroom_skill_cli(norm_hay, skill)
}

fn contains_exact_path_prefix(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut start = 0usize;
    while let Some(rel_idx) = haystack[start..].find(needle) {
        let match_start = start + rel_idx;
        let match_end = match_start + needle.len();
        let left_ok = match haystack[..match_start].chars().next_back() {
            None => true,
            Some(ch) => is_left_path_boundary(ch),
        };
        let right_ok = match haystack[match_end..].chars().next() {
            None => true,
            Some(ch) => is_right_path_boundary(ch),
        };
        if left_ok && right_ok {
            return true;
        }
        start = match_start + 1;
        while start < haystack.len() && !haystack.is_char_boundary(start) {
            start += 1;
        }
    }
    false
}

fn is_left_path_boundary(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '\'' | '"' | '`' | '(' | '[' | '{' | '=' | ':' | ';' | '&' | '|' | ',' | '<' | '>'
        )
}

fn is_right_path_boundary(ch: char) -> bool {
    ch == '/'
        || ch.is_whitespace()
        || matches!(
            ch,
            '\'' | '"' | '`' | ')' | ']' | '}' | ';' | '&' | '|' | ','
        )
}

fn matches_helmroom_skill_cli(command: &str, skill: &AttachedSkillRef) -> bool {
    if !command.contains("skill") {
        return false;
    }
    for segment in split_shell_segments(command) {
        let tokens = tokenize_shell_segment(segment);
        let mut idx = 0usize;
        while idx < tokens.len() {
            if !is_helmroom_cli_token(&tokens[idx]) {
                idx += 1;
                continue;
            }
            let mut cursor = idx + 1;
            while cursor < tokens.len() && tokens[cursor].starts_with('-') {
                let flag = tokens[cursor].as_str();
                cursor += 1;
                if matches!(flag, "--url" | "--token" | "--format") && cursor < tokens.len() {
                    cursor += 1;
                }
            }
            if cursor + 2 <= tokens.len()
                && tokens[cursor] == "skill"
                && matches!(tokens[cursor + 1].as_str(), "show" | "read" | "files")
            {
                let mut arg_idx = cursor + 2;
                while arg_idx < tokens.len() && tokens[arg_idx].starts_with('-') {
                    let flag = tokens[arg_idx].as_str();
                    arg_idx += 1;
                    if matches!(flag, "--url" | "--token" | "--format") && arg_idx < tokens.len() {
                        arg_idx += 1;
                    }
                }
                if let Some(target) = tokens.get(arg_idx)
                    && (target == &skill.slug || target == skill.id.as_str())
                {
                    return true;
                }
            }
            idx += 1;
        }
    }
    false
}

fn is_helmroom_cli_token(token: &str) -> bool {
    let leaf = token.rsplit('/').next().unwrap_or(token);
    matches!(
        leaf,
        "helmroom"
            | "helmroom.exe"
            | "captain"
            | "captain.exe"
            | "$HELMROOM_BIN"
            | "${HELMROOM_BIN}"
            | "$CAPTAIN_BIN"
            | "${CAPTAIN_BIN}"
            | "$env:HELMROOM_BIN"
            | "%HELMROOM_BIN%"
            | "$env:CAPTAIN_BIN"
            | "%CAPTAIN_BIN%"
    )
}

fn split_shell_segments(raw: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut seg_start = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single && !in_double && matches!(b, b';' | b'|' | b'&' | b'\n') {
            if i > seg_start {
                segments.push(&raw[seg_start..i]);
            }
            seg_start = i + 1;
        }
        i += 1;
    }
    if seg_start < raw.len() {
        segments.push(&raw[seg_start..]);
    }
    segments
}

fn tokenize_shell_segment(segment: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;

    for ch in segment.chars() {
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double && (ch.is_whitespace() || matches!(ch, '(' | ')')) {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_slug_validator_is_strictly_fail_closed() {
        assert_eq!(
            validate_skill_slug("release-qa-1").expect("valid slug"),
            "release-qa-1"
        );
        assert_eq!(validate_skill_slug("a").expect("single char"), "a");
        assert_eq!(
            validate_skill_slug(&"a".repeat(63)).expect("63 chars"),
            "a".repeat(63)
        );

        assert!(validate_skill_slug("").is_err());
        assert!(validate_skill_slug(&"a".repeat(64)).is_err());
        assert!(validate_skill_slug("-leading-dash").is_err());
        assert!(validate_skill_slug("UpperCase").is_err());
        assert!(validate_skill_slug("has_underscore").is_err());
        assert!(validate_skill_slug("has space").is_err());
        assert!(validate_skill_slug(" leading-space").is_err());
        assert!(validate_skill_slug("trailing-space ").is_err());
        assert!(validate_skill_slug("line\nbreak").is_err());

        for traversal in ["..", "../escape", "a/b", "a\\b", "a..b", "foo\0bar"] {
            let err = validate_skill_slug(traversal).expect_err("must reject traversal");
            assert_eq!(err.code, ErrorCode::WorktreeEscape, "slug={traversal}");
        }
    }

    #[test]
    fn skill_rel_path_validator_blocks_escapes_and_deep_paths() {
        assert_eq!(
            validate_skill_rel_path("SKILL.md").expect("valid"),
            "SKILL.md"
        );
        assert_eq!(
            validate_skill_rel_path("./scripts/run_check.sh").expect("valid"),
            "scripts/run_check.sh"
        );
        assert_eq!(
            validate_skill_rel_path("a/b/c/d/e/f/g/h.txt").expect("depth 8"),
            "a/b/c/d/e/f/g/h.txt"
        );

        assert!(validate_skill_rel_path("a/b/c/d/e/f/g/h/i.txt").is_err());
        assert!(validate_skill_rel_path("").is_err());
        assert!(validate_skill_rel_path("scripts/bad name.sh").is_err());

        for bad in [
            "/etc/passwd",
            "../secret.txt",
            "scripts/../../etc/passwd",
            "scripts\\run.sh",
            "scripts//run.sh",
            "scripts/./run.sh",
            "SKILL\0.md",
            "scripts/run\n.sh",
        ] {
            let err = validate_skill_rel_path(bad).expect_err("must reject bad path");
            assert_eq!(err.code, ErrorCode::WorktreeEscape, "path={bad}");
        }
    }

    #[test]
    fn frontmatter_parser_handles_single_quoted_folded_literal_and_fallbacks() {
        let single = "---\nname: Rust QA\ndescription: Run fmt, clippy, and unit tests\n---\n# Heading\nBody";
        let meta = parse_skill_md_frontmatter("rust-qa", single);
        assert_eq!(meta.name, "Rust QA");
        assert_eq!(meta.description, "Run fmt, clippy, and unit tests");

        let quoted = "---\nname: \"Quoted \\\"Skill\\\"\"\ndescription: 'Handles ''single'' quotes cleanly'\n---\n";
        let meta = parse_skill_md_frontmatter("quoted", quoted);
        assert_eq!(meta.name, "Quoted \"Skill\"");
        assert_eq!(meta.description, "Handles 'single' quotes cleanly");

        let folded = "---\nname: deploy-helper\ndescription: >-\n  Deploy services safely\n  with preflight checks\n  and rollback hooks.\n---\n# Deploy\n";
        let meta = parse_skill_md_frontmatter("deploy-helper", folded);
        assert_eq!(meta.name, "deploy-helper");
        assert_eq!(
            meta.description,
            "Deploy services safely with preflight checks and rollback hooks."
        );

        let literal = "---\nname: multi\ndescription: |\n  First line.\n  Second line.\n---\n";
        let meta = parse_skill_md_frontmatter("multi", literal);
        assert_eq!(meta.name, "multi");
        assert_eq!(meta.description, "First line. Second line.");

        let fallback =
            "# My Heading\n\nUse this skill to verify database migrations safely.\nSecond line.\n";
        let meta = parse_skill_md_frontmatter("db-migrate", fallback);
        assert_eq!(meta.name, "db-migrate");
        assert_eq!(
            meta.description,
            "Use this skill to verify database migrations safely."
        );
    }

    #[test]
    fn prompt_renderer_is_empty_when_no_skills_and_compact_when_attached() {
        assert!(render_skills_prompt_section(&[]).is_empty());
        assert!(skills_fingerprint(&[]).is_empty());

        let skills = vec![AttachedSkillRef {
            id: SkillId::parse("skl-12345678").expect("id"),
            slug: "rust-qa".to_string(),
            name: "Rust QA".to_string(),
            description: "Run fmt\n  and clippy checks".to_string(),
            disk_path: "/data/skills/rust-qa".to_string(),
            skill_md_path: "/data/skills/rust-qa/SKILL.md".to_string(),
        }];
        let rendered = render_skills_prompt_section(&skills);
        assert!(rendered.starts_with("<helmroom_skills>\n"));
        assert!(rendered.ends_with("\n</helmroom_skills>"));
        assert!(rendered.contains("rust-qa (Rust QA): Run fmt and clippy checks"));
        assert!(rendered.contains("/data/skills/rust-qa/SKILL.md"));
        assert!(!skills_fingerprint(&skills).is_empty());
    }

    #[test]
    fn slugify_skill_name_handles_spaces_punctuation_unicode_truncation_and_empty() {
        assert_eq!(
            slugify_skill_name("Release Checklist").expect("spaces"),
            "release-checklist"
        );
        assert_eq!(
            slugify_skill_name("  Rust_QA: v2.1 (Strict!)  ").expect("punctuation"),
            "rust-qa-v2-1-strict"
        );
        assert_eq!(
            slugify_skill_name("🚀 Deploy Café Ops!").expect("unicode mixed"),
            "deploy-caf-ops"
        );
        let long_name = format!("{} extra words here", "a".repeat(62));
        let truncated = slugify_skill_name(&long_name).expect("truncates cleanly");
        assert!(truncated.len() <= MAX_SKILL_SLUG_LEN);
        assert!(!truncated.ends_with('-'));
        assert!(validate_skill_slug(&truncated).is_ok());

        for empty in ["", "   ", "---", "!!!", "日本語のみ", "🚀✨"] {
            let err = slugify_skill_name(empty).expect_err("empty slug must fail closed");
            assert_eq!(err.code, ErrorCode::InvalidInput, "input={empty}");
        }

        let base63 = "a".repeat(63);
        let disamb = disambiguate_skill_slug(&base63, 2).expect("disambiguate 63");
        assert_eq!(disamb.len(), 63);
        assert!(disamb.ends_with("-2"));
        let disamb99 = disambiguate_skill_slug(&base63, 99).expect("disambiguate 99");
        assert_eq!(disamb99.len(), 63);
        assert!(disamb99.ends_with("-99"));
    }

    #[test]
    fn create_skill_request_supports_optional_slug_and_requires_name_or_slug() {
        let req: CreateSkillRequest =
            serde_json::from_str(r#"{"name":"Release Checklist","description":"Checks"}"#)
                .expect("deserialize without slug");
        assert_eq!(req.slug, None);
        let (slug, derived) =
            resolve_create_skill_slug(req.slug.as_deref(), req.name.as_deref()).expect("resolve");
        assert_eq!(slug, "release-checklist");
        assert!(derived);

        let (explicit, derived_explicit) =
            resolve_create_skill_slug(Some("custom-slug"), Some("Release Checklist"))
                .expect("explicit");
        assert_eq!(explicit, "custom-slug");
        assert!(!derived_explicit);

        let (blank_slug, derived_blank) =
            resolve_create_skill_slug(Some("   "), Some("Release Checklist")).expect("blank slug");
        assert_eq!(blank_slug, "release-checklist");
        assert!(derived_blank);

        assert!(resolve_create_skill_slug(None, None).is_err());
        assert!(resolve_create_skill_slug(Some("  "), Some("   ")).is_err());
    }

    #[test]
    fn skill_proposal_validation_blocks_traversal_empty_changes_and_limits() {
        let valid_create = CreateSkillProposalRequest {
            kind: SkillProposalKind::CreateSkill,
            target_skill_id: None,
            slug: None,
            name: Some("Deploy Verification".to_string()),
            description: Some("Post-deploy smoke checks".to_string()),
            default_global: Some(true),
            files: vec![SkillProposalFileChange {
                path: "scripts/smoke.sh".to_string(),
                content: Some("#!/usr/bin/env bash\necho ok\n".to_string()),
                executable: true,
                delete: false,
            }],
            rationale: Some("Standardizes smoke checks across crews".to_string()),
            mission_id: None,
            worker_id: None,
        };
        let validated = validate_skill_proposal_request(&valid_create).expect("valid create");
        assert_eq!(validated.slug.as_deref(), Some("deploy-verification"));
        assert_eq!(validated.files.len(), 1);

        let traversal = CreateSkillProposalRequest {
            files: vec![SkillProposalFileChange {
                path: "../escape.sh".to_string(),
                content: Some("bad".to_string()),
                executable: false,
                delete: false,
            }],
            ..valid_create.clone()
        };
        let err = validate_skill_proposal_request(&traversal).expect_err("reject traversal");
        assert_eq!(err.code, ErrorCode::WorktreeEscape);

        let empty_update = CreateSkillProposalRequest {
            kind: SkillProposalKind::UpdateSkill,
            target_skill_id: Some("rust-qa".to_string()),
            slug: None,
            name: None,
            description: None,
            default_global: None,
            files: vec![],
            rationale: Some("no changes".to_string()),
            mission_id: None,
            worker_id: None,
        };
        let err = validate_skill_proposal_request(&empty_update).expect_err("reject empty update");
        assert_eq!(err.code, ErrorCode::InvalidInput);

        let too_many_files = CreateSkillProposalRequest {
            files: (0..=MAX_SKILL_PROPOSAL_FILES)
                .map(|i| SkillProposalFileChange {
                    path: format!("references/doc-{i}.md"),
                    content: Some("hi".to_string()),
                    executable: false,
                    delete: false,
                })
                .collect(),
            ..valid_create.clone()
        };
        let err = validate_skill_proposal_request(&too_many_files).expect_err("reject >32 files");
        assert_eq!(err.code, ErrorCode::InvalidInput);

        let delete_on_create = CreateSkillProposalRequest {
            files: vec![SkillProposalFileChange {
                path: "SKILL.md".to_string(),
                content: None,
                executable: false,
                delete: true,
            }],
            ..valid_create
        };
        assert_eq!(
            validate_skill_proposal_request(&delete_on_create)
                .expect_err("reject delete on create")
                .code,
            ErrorCode::InvalidInput
        );
    }

    #[test]
    fn detect_pulled_skills_matches_all_provider_tool_frames_with_zero_false_positives() {
        let skills_dir = "/data/skills";
        let attached = vec![
            AttachedSkillRef {
                id: SkillId::parse("skl-11111111").expect("id"),
                slug: "ops".to_string(),
                name: "Ops".to_string(),
                description: "Core ops".to_string(),
                disk_path: "/data/skills/ops".to_string(),
                skill_md_path: "/data/skills/ops/SKILL.md".to_string(),
            },
            AttachedSkillRef {
                id: SkillId::parse("skl-22222222").expect("id"),
                slug: "ops-deploy".to_string(),
                name: "Ops Deploy".to_string(),
                description: "Deploy workflow".to_string(),
                disk_path: "/data/skills/ops-deploy".to_string(),
                skill_md_path: "/data/skills/ops-deploy/SKILL.md".to_string(),
            },
            AttachedSkillRef {
                id: SkillId::parse("skl-33333333").expect("id"),
                slug: "rust-qa".to_string(),
                name: "Rust QA".to_string(),
                description: "QA scripts".to_string(),
                disk_path: "/data/skills/rust-qa".to_string(),
                skill_md_path: "/data/skills/rust-qa/SKILL.md".to_string(),
            },
        ];

        let claude_read = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"/data/skills/rust-qa/SKILL.md"}}]}}"#;
        assert_eq!(
            detect_pulled_skill_slugs_from_tool_frame(claude_read, skills_dir, &attached),
            vec!["rust-qa"]
        );

        let claude_bash_env = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t2","name":"Bash","input":{"command":"cat \"$HELMROOM_SKILLS_DIR/ops/SKILL.md\" && helmroom skill read rust-qa SKILL.md"}}]}}"#;
        assert_eq!(
            detect_pulled_skill_slugs_from_tool_frame(claude_bash_env, skills_dir, &attached),
            vec!["ops", "rust-qa"]
        );

        let claude_bash_braced = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t3","name":"Bash","input":{"command":"bash ${HELMROOM_SKILLS_DIR}/rust-qa/scripts/run.sh"}}]}}"#;
        assert_eq!(
            detect_pulled_skill_slugs_from_tool_frame(claude_bash_braced, skills_dir, &attached),
            vec!["rust-qa"]
        );

        let gemini_read = r#"{"type":"tool_use","name":"read_file","parameters":{"path":"/data/skills/ops/SKILL.md"}}"#;
        assert_eq!(
            detect_pulled_skill_slugs_from_tool_frame(gemini_read, skills_dir, &attached),
            vec!["ops"]
        );

        let codex_cmd = r#"{"type":"item.started","item":{"id":"i1","type":"command_execution","command":"helmroom --json skill files rust-qa"}}"#;
        assert_eq!(
            detect_pulled_skill_slugs_from_tool_frame(codex_cmd, skills_dir, &attached),
            vec!["rust-qa"]
        );

        let opencode_read = r#"{"type":"tool_use","part":{"tool":"read","state":{"input":{"filePath":"/data/skills/rust-qa/references/checklist.md"}}}}"#;
        assert_eq!(
            detect_pulled_skill_slugs_from_tool_frame(opencode_read, skills_dir, &attached),
            vec!["rust-qa"]
        );

        let grok_read = r#"{"type":"tool_use","name":"read_file","arguments":{"file_path":"/data/skills/ops-deploy/SKILL.md"}}"#;
        assert_eq!(
            detect_pulled_skill_slugs_from_tool_frame(grok_read, skills_dir, &attached),
            vec!["ops-deploy"]
        );

        let step_tool = r#"{"type":"step_update","step_update":{"step_type":"tool","tool_name":"read_file","input":{"path":"/data/skills/ops/SKILL.md"}}}"#;
        assert_eq!(
            detect_pulled_skill_slugs_from_tool_frame(step_tool, skills_dir, &attached),
            vec!["ops"]
        );

        let top_step_tool =
            r#"{"step":{"type":"tool","args":{"command":"helmroom skill show ops"}}}"#;
        assert_eq!(
            detect_pulled_skill_slugs_from_tool_frame(top_step_tool, skills_dir, &attached),
            vec!["ops"]
        );

        let windows_path = r#"{"type":"tool_use","name":"read_file","input":{"path":"\\data\\skills\\ops\\SKILL.md"}}"#;
        assert_eq!(
            detect_pulled_skill_slugs_from_tool_frame(windows_path, skills_dir, &attached),
            vec!["ops"]
        );

        let prefix_collision = r#"{"type":"tool_use","name":"read_file","input":{"path":"/data/skills/ops-deploy/SKILL.md"}}"#;
        let matched =
            detect_pulled_skill_slugs_from_tool_frame(prefix_collision, skills_dir, &attached);
        assert_eq!(matched, vec!["ops-deploy"]);
        assert!(!matched.contains(&"ops".to_string()));

        let cli_prefix_collision = r#"{"type":"item.started","item":{"type":"command_execution","command":"helmroom skill read ops-deploy SKILL.md"}}"#;
        assert_eq!(
            detect_pulled_skill_slugs_from_tool_frame(cli_prefix_collision, skills_dir, &attached),
            vec!["ops-deploy"]
        );

        for non_tool_frame in [
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"I can read /data/skills/ops/SKILL.md or run helmroom skill read rust-qa later."}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"Maybe check $HELMROOM_SKILLS_DIR/ops/SKILL.md"}]}}"#,
            r#"{"type":"tool_result","content":"/data/skills/ops/SKILL.md"}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"/data/skills/rust-qa/SKILL.md"}]}}"#,
            r#"{"type":"system","message":"Attached /data/skills/ops/SKILL.md"}"#,
            r#"{"type":"reasoning","text":"/data/skills/rust-qa/SKILL.md"}"#,
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"/data/skills/ops/SKILL.md"}}"#,
            r#"{"type":"step_update","step_update":{"step_type":"agent_response","text_delta":"/data/skills/ops/SKILL.md"}}"#,
            "plain non-json output mentioning /data/skills/ops/SKILL.md",
        ] {
            assert!(
                detect_pulled_skill_slugs_from_tool_frame(non_tool_frame, skills_dir, &attached)
                    .is_empty(),
                "false positive on frame: {non_tool_frame}"
            );
        }
    }

    #[test]
    fn detect_pulled_skills_matches_windows_and_pi_forms() {
        let skill = |slug: &str| AttachedSkillRef {
            id: SkillId::parse("skl-11111111").expect("id"),
            slug: slug.to_string(),
            name: slug.to_string(),
            description: String::new(),
            disk_path: format!(r"C:\Users\Dub\skills\{slug}"),
            skill_md_path: format!(r"C:\Users\Dub\skills\{slug}\SKILL.md"),
        };
        let attached = [skill("ops"), skill("ops-deploy")];
        let pulled = |frame: serde_json::Value| {
            detect_pulled_skill_slugs_from_tool_frame(
                &frame.to_string(),
                r"C:\Users\Dub\skills",
                &attached,
            )
        };
        for command in [
            r"type C:\Users\Dub\skills\ops\SKILL.md",
            r"type C:\\Users\\Dub\\skills\\ops\\SKILL.md",
            r"type c:\users\dub\skills\ops\SKILL.md",
            r"cat /c/Users/Dub/skills/ops/SKILL.md",
            r#"Get-Content "$env:HELMROOM_SKILLS_DIR\ops\SKILL.md""#,
            r"Get-Content ${env:HELMROOM_SKILLS_DIR}\ops\SKILL.md",
            r"type %HELMROOM_SKILLS_DIR%\ops\SKILL.md",
            r"cat $CAPTAIN_SKILLS_DIR/ops/SKILL.md",
            r#"& "$env:HELMROOM_BIN" skill show ops"#,
        ] {
            assert_eq!(
                pulled(serde_json::json!({
                    "type": "tool_use", "name": "shell", "input": { "command": command }
                })),
                vec!["ops"],
                "{command}"
            );
            assert_eq!(
                pulled(serde_json::json!({
                    "type": "tool_execution_start", "toolCallId": "c1", "toolName": "bash",
                    "args": { "command": command }
                })),
                vec!["ops"],
                "pi: {command}"
            );
        }
        for command in [
            r"type C:\Users\Dub\skills\opsx\SKILL.md",
            r"type D:\Users\Dub\skills\ops\SKILL.md",
            r"type %OTHER_SKILLS_DIR%\ops\SKILL.md",
        ] {
            assert!(
                pulled(serde_json::json!({
                    "type": "tool_use", "name": "shell", "input": { "command": command }
                }))
                .is_empty(),
                "{command}"
            );
        }
    }

    fn revision_skill(name: &str, description: &str, default_global: bool) -> SkillSummary {
        SkillSummary {
            id: SkillId::parse("skl-12345678").expect("id"),
            workspace_id: WorkspaceId::default_workspace(),
            slug: "website-hook".to_string(),
            name: name.to_string(),
            description: description.to_string(),
            default_global,
            source_path: String::new(),
            disk_path: String::new(),
            file_count: 0,
            total_bytes: 0,
            created_by: "dub".to_string(),
            created_at: Timestamp::from_unix_secs(1_700_000_000),
            updated_at: Timestamp::from_unix_secs(1_700_000_000),
            attachments: Vec::new(),
            pull_count: 0,
            last_pulled_at: None,
            pulls: Vec::new(),
        }
    }

    fn revision_file(rel_path: &str, executable: bool, content: &str) -> SkillRevisionFile {
        SkillRevisionFile {
            rel_path: rel_path.to_string(),
            executable,
            content_sha256: crate::security::sha256_hex(content.as_bytes()),
        }
    }

    #[test]
    fn skill_revision_fingerprint_is_deterministic_and_tracks_every_input() {
        let skill = revision_skill("Website Hook", "Site architecture", true);
        let files = vec![
            revision_file("SKILL.md", false, "# Website Hook\n"),
            revision_file("principles-log.md", false, "- rule one\n"),
            revision_file("scripts/check.sh", true, "#!/bin/sh\n"),
        ];
        let base = compute_skill_revision_fingerprint(&skill, &files);
        assert_eq!(base.len(), 64);
        assert!(base.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(base, compute_skill_revision_fingerprint(&skill, &files));

        let mut reversed = files.clone();
        reversed.reverse();
        assert_eq!(
            base,
            compute_skill_revision_fingerprint(&skill, &reversed),
            "the order files are listed in must not matter"
        );

        // why: fields that never reach the fingerprint must not make an unchanged skill look edited
        let mut touched = skill.clone();
        touched.updated_at = Timestamp::from_unix_secs(1_800_000_000);
        touched.file_count = 9;
        touched.pull_count = 4;
        assert_eq!(base, compute_skill_revision_fingerprint(&touched, &files));

        let variants = [
            compute_skill_revision_fingerprint(
                &revision_skill("Website Hooks", "Site architecture", true),
                &files,
            ),
            compute_skill_revision_fingerprint(
                &revision_skill("Website Hook", "Site architecture v2", true),
                &files,
            ),
            compute_skill_revision_fingerprint(
                &revision_skill("Website Hook", "Site architecture", false),
                &files,
            ),
            compute_skill_revision_fingerprint(&skill, &files[..2]),
            compute_skill_revision_fingerprint(
                &skill,
                &[
                    files[0].clone(),
                    revision_file("principles-log.md", false, "- rule one\n- rule two\n"),
                    files[2].clone(),
                ],
            ),
            compute_skill_revision_fingerprint(
                &skill,
                &[
                    files[0].clone(),
                    files[1].clone(),
                    revision_file("scripts/check.sh", false, "#!/bin/sh\n"),
                ],
            ),
            compute_skill_revision_fingerprint(
                &skill,
                &[
                    files[0].clone(),
                    revision_file("principles.md", false, "- rule one\n"),
                    files[2].clone(),
                ],
            ),
        ];
        let distinct: BTreeSet<&String> = variants.iter().chain([&base]).collect();
        assert_eq!(
            distinct.len(),
            variants.len() + 1,
            "each change to name, description, global flag, file set, content, mode, or path gives a new fingerprint"
        );

        // why: without a length before each field these two skills would hash the same bytes
        assert_ne!(
            compute_skill_revision_fingerprint(&revision_skill("ab", "c", false), &[]),
            compute_skill_revision_fingerprint(&revision_skill("a", "bc", false), &[]),
        );
    }

    #[test]
    fn skill_proposal_status_and_review_payloads_stay_backward_compatible() {
        assert_eq!(SkillProposalStatus::Superseded.as_str(), "superseded");
        assert_eq!(
            SkillProposalStatus::parse(" Superseded ").expect("parse superseded"),
            SkillProposalStatus::Superseded
        );
        assert_eq!(
            serde_json::to_value(SkillProposalStatus::Superseded).expect("status json"),
            serde_json::json!("superseded")
        );

        let plain: ApproveSkillProposalRequest =
            serde_json::from_str(r#"{ "note": "ok" }"#).expect("approve without force");
        assert!(!plain.force, "force must default to off");
        let empty: ApproveSkillProposalRequest =
            serde_json::from_str("{}").expect("empty approve body");
        assert!(!empty.force && empty.note.is_none());
        let forced: ApproveSkillProposalRequest =
            serde_json::from_str(r#"{ "force": true }"#).expect("approve with force");
        assert!(forced.force);

        // why: a proposal written by a daemon from before these fields existed must still load
        let legacy: SkillProposalSummary = serde_json::from_value(serde_json::json!({
            "id": "sp-12345678",
            "workspace_id": "default",
            "kind": "update_skill",
            "target_skill_id": "skl-12345678",
            "slug": "website-hook",
            "name": "Website Hook",
            "description": "",
            "default_global": true,
            "files": [],
            "rationale": "",
            "proposed_by": "worker:w-1",
            "mission_id": null,
            "worker_id": null,
            "status": "pending",
            "reviewed_by": null,
            "review_note": "",
            "created_at": 1_700_000_000,
            "updated_at": 1_700_000_000
        }))
        .expect("legacy proposal json");
        assert!(legacy.base_fingerprint.is_none());
        assert!(legacy.base_updated_at.is_none());
        assert!(legacy.superseded_by_proposal_id.is_none());
        assert!(legacy.outdated_by_proposal_id.is_none());
        assert!(!legacy.is_stale);
        assert!(legacy.stale_reason.is_none());
        assert_eq!(legacy.competing_pending_count, 0);

        let roundtrip = serde_json::to_value(&legacy).expect("serialize proposal");
        for field in [
            "base_fingerprint",
            "base_updated_at",
            "superseded_by_proposal_id",
            "outdated_by_proposal_id",
            "is_stale",
            "stale_reason",
            "competing_pending_count",
        ] {
            assert!(roundtrip.get(field).is_some(), "{field} is always sent");
        }
    }
}
