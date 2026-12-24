use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{CaptainError, ErrorCode};
use crate::security::sanitize_user_text;
use crate::types::{MissionId, ProjectId, WorkerId, WorkspaceId};

pub const PIN_TITLE_MAX_CHARS: usize = 200;
pub const PIN_BODY_MAX_BYTES: usize = 65_536;
pub const PIN_MAX_TAGS: usize = 16;
pub const PIN_TAG_MAX_LEN: usize = 32;
pub const PIN_SOURCE_MESSAGE_ID_MAX_LEN: usize = 128;
pub const AGENT_CONTEXT_PINS_MAX_BYTES: usize = 8 * 1024;

fn validate_pin_slug(label: &str, raw: &str, max_len: usize) -> Result<String, CaptainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("{label} must be 1..={max_len} characters."),
            format!("Pass a valid {label} using letters, digits, '.', '_', or '-'."),
        ));
    }
    if trimmed == "." || trimmed == ".." || trimmed.contains("..") {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            format!("{label} contains disallowed path traversal sequence."),
            "Use plain identifier characters without '..'.",
        ));
    }
    let ok = trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if !ok {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("{label} contains invalid characters."),
            format!("Use only ASCII letters, digits, '.', '_', or '-' for {label}."),
        ));
    }
    Ok(trimmed.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PinId(String);

impl PinId {
    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        validate_pin_slug("pin_id", raw, 64).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PinId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PinScope {
    #[default]
    Global,
    Project,
    Mission,
    Worker,
}

impl PinScope {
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
            "mission" => Ok(Self::Mission),
            "worker" => Ok(Self::Worker),
            _ => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown pin scope: '{}'", raw.trim()),
                "Use one of: global, project, mission, worker.",
            )),
        }
    }
}

impl fmt::Display for PinScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

const fn default_visible_to_crewmates() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinItem {
    pub id: PinId,
    pub workspace_id: WorkspaceId,
    pub scope: PinScope,
    pub project_id: Option<ProjectId>,
    pub mission_id: Option<MissionId>,
    pub worker_id: Option<WorkerId>,
    pub source_message_id: Option<String>,
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub include_in_agent_context: bool,
    #[serde(default = "default_visible_to_crewmates")]
    pub visible_to_crewmates: bool,
    pub pinned_by: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl PinItem {
    #[must_use]
    pub const fn is_captain_only(&self) -> bool {
        !self.visible_to_crewmates && !matches!(self.scope, PinScope::Worker)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatePinRequest {
    #[serde(default)]
    pub scope: PinScope,
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    #[serde(default)]
    pub mission_id: Option<MissionId>,
    #[serde(default)]
    pub worker_id: Option<WorkerId>,
    #[serde(default)]
    pub source_message_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub include_in_agent_context: bool,
    #[serde(default = "default_visible_to_crewmates")]
    pub visible_to_crewmates: bool,
}

impl Default for CreatePinRequest {
    fn default() -> Self {
        Self {
            scope: PinScope::default(),
            project_id: None,
            mission_id: None,
            worker_id: None,
            source_message_id: None,
            title: String::new(),
            body: None,
            tags: Vec::new(),
            include_in_agent_context: false,
            visible_to_crewmates: default_visible_to_crewmates(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdatePinRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub scope: Option<PinScope>,
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    #[serde(default)]
    pub mission_id: Option<MissionId>,
    #[serde(default)]
    pub worker_id: Option<WorkerId>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub include_in_agent_context: Option<bool>,
    #[serde(default)]
    pub visible_to_crewmates: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PinFilter {
    #[serde(default)]
    pub scope: Option<PinScope>,
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    #[serde(default)]
    pub mission_id: Option<MissionId>,
    #[serde(default)]
    pub worker_id: Option<WorkerId>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub visible_to_crewmates: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListPinsResponse {
    pub pins: Vec<PinItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletePinResponse {
    pub deleted: bool,
    pub id: PinId,
}

pub fn validate_pin_title(raw: &str) -> Result<String, CaptainError> {
    let clean = sanitize_user_text("title", raw, PIN_TITLE_MAX_CHARS * 4)?;
    if clean.chars().count() > PIN_TITLE_MAX_CHARS {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("title exceeds {PIN_TITLE_MAX_CHARS} character limit."),
            format!("Shorten title to at most {PIN_TITLE_MAX_CHARS} characters."),
        ));
    }
    if clean.chars().any(|ch| ch.is_control()) {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "title cannot contain control characters or newlines.",
            "Keep pin titles on a single line.",
        ));
    }
    Ok(clean)
}

pub fn validate_pin_body(raw: &str) -> Result<String, CaptainError> {
    sanitize_user_text("body", raw, PIN_BODY_MAX_BYTES)
}

pub fn normalize_pin_tag(raw: &str) -> Result<Option<String>, CaptainError> {
    let trimmed = raw.trim().trim_start_matches('#').trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let lowered = trimmed.to_ascii_lowercase();
    if lowered.len() > PIN_TAG_MAX_LEN {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Pin tag '{lowered}' exceeds {PIN_TAG_MAX_LEN} character limit."),
            format!("Keep each tag to at most {PIN_TAG_MAX_LEN} characters."),
        ));
    }
    let ok = lowered
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/'));
    if !ok {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Pin tag '{lowered}' contains invalid characters."),
            "Use lowercase letters, digits, '-', '_', '.', ':', or '/' for tags.",
        ));
    }
    Ok(Some(lowered))
}

pub fn normalize_pin_tags(raw_tags: &[String]) -> Result<Vec<String>, CaptainError> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for raw in raw_tags {
        if let Some(tag) = normalize_pin_tag(raw)?
            && seen.insert(tag.clone())
        {
            if out.len() >= PIN_MAX_TAGS {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("Pins may have at most {PIN_MAX_TAGS} unique tags."),
                    format!("Reduce the number of tags to {PIN_MAX_TAGS} or fewer."),
                ));
            }
            out.push(tag);
        }
    }
    Ok(out)
}

pub fn validate_source_message_id(raw: Option<&str>) -> Result<Option<String>, CaptainError> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    validate_pin_slug("source_message_id", val, PIN_SOURCE_MESSAGE_ID_MAX_LEN).map(Some)
}

pub fn validate_pin_scope_targets(
    scope: PinScope,
    project_id: Option<&ProjectId>,
    mission_id: Option<&MissionId>,
    worker_id: Option<&WorkerId>,
) -> Result<(), CaptainError> {
    match scope {
        PinScope::Global => {
            if project_id.is_some() || mission_id.is_some() || worker_id.is_some() {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Global pins cannot specify project_id, mission_id, or worker_id.",
                    "Omit target IDs for global pins, or choose scope 'project', 'mission', or 'worker'.",
                ));
            }
        }
        PinScope::Project => {
            if project_id.is_none() || mission_id.is_some() || worker_id.is_some() {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Project pins must specify project_id and omit mission_id and worker_id.",
                    "Pass project_id with scope 'project'.",
                ));
            }
        }
        PinScope::Mission => {
            if mission_id.is_none() || project_id.is_some() || worker_id.is_some() {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Mission pins must specify mission_id and omit project_id and worker_id.",
                    "Pass mission_id with scope 'mission'.",
                ));
            }
        }
        PinScope::Worker => {
            if worker_id.is_none() || mission_id.is_none() || project_id.is_some() {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Worker pins must specify worker_id and mission_id, and omit project_id.",
                    "Pass worker_id (and its mission_id) with scope 'worker'.",
                ));
            }
        }
    }
    Ok(())
}

#[must_use]
pub fn truncate_utf8_bytes(raw: &str, max_bytes: usize) -> String {
    if raw.len() <= max_bytes {
        return raw.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    raw[..end].to_string()
}

#[must_use]
pub fn format_context_pins_section(pins: &[PinItem], max_bytes: usize) -> Option<String> {
    if pins.is_empty() || max_bytes < 32 {
        return None;
    }
    let header = "Pinned notes:\n";
    let mut out = String::from(header);
    let mut included = 0usize;

    for pin in pins {
        let mut entry = format!("- [{}] {}", pin.scope.as_str(), pin.title);
        if !pin.tags.is_empty() {
            entry.push_str(" (");
            entry.push_str(&pin.tags.join(", "));
            entry.push(')');
        }
        entry.push('\n');
        for line in pin.body.lines() {
            entry.push_str("  ");
            entry.push_str(line);
            entry.push('\n');
        }

        if out.len() + entry.len() <= max_bytes {
            out.push_str(&entry);
            included += 1;
        } else {
            let suffix = "...\n";
            let remaining = max_bytes.saturating_sub(out.len());
            if remaining > suffix.len() + 8 {
                let mut budget = remaining - suffix.len();
                while budget > 0 && !entry.is_char_boundary(budget) {
                    budget -= 1;
                }
                if budget > 0 {
                    out.push_str(entry[..budget].trim_end());
                    out.push_str(suffix);
                    included += 1;
                }
            }
            break;
        }
    }

    if included == 0 {
        None
    } else {
        Some(out.trim_end().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_id_and_scope_validation() {
        assert!(PinId::parse("pin-a1b2c3d4").is_ok());
        assert!(PinId::parse("").is_err());
        assert!(PinId::parse("../escape").is_err());
        assert!(PinId::parse("bad/id").is_err());

        assert_eq!(PinScope::parse("global").expect("global"), PinScope::Global);
        assert_eq!(
            PinScope::parse("PROJECT").expect("project"),
            PinScope::Project
        );
        assert_eq!(
            PinScope::parse("mission").expect("mission"),
            PinScope::Mission
        );
        assert_eq!(PinScope::parse("worker").expect("worker"), PinScope::Worker);
        assert!(PinScope::parse("invalid").is_err());
    }

    #[test]
    fn title_body_and_tag_validation() {
        assert!(validate_pin_title("").is_err());
        assert!(validate_pin_title("   ").is_err());
        assert!(validate_pin_title(&"a".repeat(201)).is_err());
        assert!(validate_pin_title("line1\nline2").is_err());
        assert_eq!(
            validate_pin_title("  Deploy checklist  ").expect("valid title"),
            "Deploy checklist"
        );

        assert!(validate_pin_body("").is_err());
        assert!(validate_pin_body("   \n  ").is_err());
        assert!(validate_pin_body(&"x".repeat(PIN_BODY_MAX_BYTES + 1)).is_err());
        assert!(validate_pin_body("ok\u{202E}bidi").is_err());
        assert_eq!(
            validate_pin_body("cargo test --workspace").expect("valid body"),
            "cargo test --workspace"
        );

        let tags = normalize_pin_tags(&[
            "#Ops".to_string(),
            "deploy".to_string(),
            "OPS".to_string(),
            "  ".to_string(),
            "ci/cd".to_string(),
        ])
        .expect("normalize tags");
        assert_eq!(tags, vec!["ops", "deploy", "ci/cd"]);
        assert!(normalize_pin_tags(&["bad tag!".to_string()]).is_err());
        let too_many: Vec<String> = (0..17).map(|i| format!("tag-{i}")).collect();
        assert!(normalize_pin_tags(&too_many).is_err());
    }

    #[test]
    fn scope_target_combinations_fail_closed() {
        let p = ProjectId::parse("proj-1").expect("proj");
        let m = MissionId::parse("m-1").expect("mission");
        let w = WorkerId::parse("w-1").expect("worker");

        assert!(validate_pin_scope_targets(PinScope::Global, None, None, None).is_ok());
        assert!(validate_pin_scope_targets(PinScope::Global, Some(&p), None, None).is_err());
        assert!(validate_pin_scope_targets(PinScope::Global, None, Some(&m), None).is_err());

        assert!(validate_pin_scope_targets(PinScope::Project, Some(&p), None, None).is_ok());
        assert!(validate_pin_scope_targets(PinScope::Project, None, None, None).is_err());
        assert!(validate_pin_scope_targets(PinScope::Project, Some(&p), Some(&m), None).is_err());

        assert!(validate_pin_scope_targets(PinScope::Mission, None, Some(&m), None).is_ok());
        assert!(validate_pin_scope_targets(PinScope::Mission, None, None, None).is_err());
        assert!(validate_pin_scope_targets(PinScope::Mission, Some(&p), Some(&m), None).is_err());
        assert!(validate_pin_scope_targets(PinScope::Mission, None, Some(&m), Some(&w)).is_err());

        assert!(validate_pin_scope_targets(PinScope::Worker, None, Some(&m), Some(&w)).is_ok());
        assert!(validate_pin_scope_targets(PinScope::Worker, None, None, Some(&w)).is_err());
        assert!(validate_pin_scope_targets(PinScope::Worker, None, Some(&m), None).is_err());
        assert!(
            validate_pin_scope_targets(PinScope::Worker, Some(&p), Some(&m), Some(&w)).is_err()
        );
    }

    #[test]
    fn crewmate_visibility_defaults_to_true_when_omitted() {
        assert!(CreatePinRequest::default().visible_to_crewmates);
        let legacy: CreatePinRequest =
            serde_json::from_str(r#"{"title":"Legacy","body":"x"}"#).expect("legacy create");
        assert!(legacy.visible_to_crewmates);
        let explicit: CreatePinRequest =
            serde_json::from_str(r#"{"title":"Private","body":"x","visible_to_crewmates":false}"#)
                .expect("explicit create");
        assert!(!explicit.visible_to_crewmates);
        let patch: UpdatePinRequest =
            serde_json::from_str(r#"{"title":"Renamed"}"#).expect("legacy patch");
        assert_eq!(patch.visible_to_crewmates, None);
    }

    #[test]
    fn context_pins_section_is_bounded_and_deterministic() {
        let ws = WorkspaceId::default_workspace();
        let make_pin = |id: &str, title: &str, body: &str| PinItem {
            id: PinId::parse(id).expect("id"),
            workspace_id: ws.clone(),
            scope: PinScope::Global,
            project_id: None,
            mission_id: None,
            worker_id: None,
            source_message_id: None,
            title: title.to_string(),
            body: body.to_string(),
            tags: vec!["ops".to_string()],
            include_in_agent_context: true,
            visible_to_crewmates: true,
            pinned_by: "dub".to_string(),
            created_at: 1_700_000_000,
            updated_at: 1_700_000_000,
        };
        assert!(format_context_pins_section(&[], AGENT_CONTEXT_PINS_MAX_BYTES).is_none());

        let big = make_pin("pin-11111111", "Huge", &"a".repeat(12_000));
        let rendered =
            format_context_pins_section(&[big], AGENT_CONTEXT_PINS_MAX_BYTES).expect("rendered");
        assert!(rendered.starts_with("Pinned notes:\n"));
        assert!(rendered.len() <= AGENT_CONTEXT_PINS_MAX_BYTES);
        assert!(rendered.ends_with("..."));
    }
}
