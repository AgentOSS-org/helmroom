use std::fmt;

use serde::{Deserialize, Serialize};

use crate::clock::Timestamp;
use crate::error::{CaptainError, ErrorCode};
use crate::provider::{
    CostTier, ProviderPlan, ReasoningEffort, default_model_for, harness_allowed_efforts,
    lookup_model, model_cost_tier, nearest_supported_effort,
};
use crate::security::{sanitize_user_text, validate_shared_rel_path};
use crate::types::{ChatMessage, MissionId, WorkerId, WorkerRole, WorkspaceId};

pub const MAX_BANNER_SLOTS: usize = 4;
pub const MAX_SPARKLINE_POINTS: usize = 32;
pub const MAX_CHART_POINTS: usize = 48;
pub const MAX_CHART_BASELINES: usize = 6;
pub const MAX_BENCHMARKS: usize = 64;
pub const MAX_BENCHMARK_GROUPS: usize = 24;
pub const MAX_BENCHMARK_POINTS: usize = 48;
pub const MAX_BENCHMARK_COMPETITORS: usize = 20;
pub const MAX_LINEAGE_NODES: usize = 32;
pub const MAX_PROGRESS_IDEAS: usize = 96;
pub const MAX_PROGRESS_GAPS: usize = 32;
pub const MAX_PROGRESS_LEARNINGS: usize = 64;
pub const MAX_PROGRESS_SPLITS: usize = 16;
pub const MAX_BRIEF_COMPONENTS: usize = 24;
pub const MAX_BRIEF_SPECS: usize = 16;
pub const MAX_BRIEF_GAPS: usize = 12;
pub const MAX_RESEARCH_STATS: usize = 8;
pub const MAX_RESEARCH_SOURCES: usize = 16;
pub const MAX_RESEARCH_FINDINGS: usize = 48;
pub const MAX_ROLE_PROFILE_OVERRIDES: usize = 8;
pub const MAX_ROLE_ROUTING_ENTRIES: usize = 8;
pub const MAX_APPROVED_FREE_MODELS: usize = 32;
pub const MAX_CARD_ACTIONS: usize = 6;
pub const MAX_CARD_COMPARISON_ITEMS: usize = 4;
pub const MAX_CARD_FRAME_SETS: usize = 8;
pub const MAX_CARD_AB_OPTIONS: usize = 4;
pub const MAX_CARD_DETAILS_BYTES: usize = 16 * 1024;
pub const MAX_PROGRESS_JSON_BYTES: usize = 512 * 1024;

const fn default_true() -> bool {
    true
}

fn validate_slug_id(label: &str, raw: &str, max_len: usize) -> Result<String, CaptainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("{label} must be 1..={max_len} characters."),
            format!("Pass a valid {label} using ASCII letters, digits, '.', '_', or '-'."),
        ));
    }
    if trimmed == "." || trimmed == ".." || trimmed.contains("..") {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            format!("{label} contains disallowed path traversal sequence."),
            "Use plain identifier characters without '..'.",
        ));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("{label} contains invalid characters."),
            format!("Use only ASCII letters, digits, '.', '_', or '-' for {label}."),
        ));
    }
    Ok(trimmed.to_string())
}

fn opt_text(
    label: &str,
    raw: Option<&str>,
    max_len: usize,
) -> Result<Option<String>, CaptainError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) => Ok(Some(sanitize_user_text(label, v, max_len)?)),
        None => Ok(None),
    }
}

fn text_with_char_limit(label: &str, raw: &str, max_chars: usize) -> Result<String, CaptainError> {
    if raw.trim().chars().count() > max_chars {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("{label} exceeds {max_chars} characters."),
            format!("Shorten {label} to {max_chars} characters or fewer."),
        ));
    }
    sanitize_user_text(label, raw, max_chars * 4)
}

fn validate_finite(label: &str, value: f64) -> Result<f64, CaptainError> {
    if !value.is_finite() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("{label} must be a finite number."),
            "Pass a finite numeric value without NaN or Infinity.",
        ));
    }
    Ok(value)
}

pub fn normalize_vault_path(raw: &str) -> Result<String, CaptainError> {
    let trimmed = raw.trim().trim_end_matches('/');
    validate_shared_rel_path(trimmed)
}

#[must_use]
pub fn is_path_inside_vault(rel_path: &str, vault_path: &str) -> bool {
    let path = rel_path
        .trim()
        .trim_start_matches("./")
        .trim_end_matches('/');
    let vault = vault_path
        .trim()
        .trim_start_matches("./")
        .trim_end_matches('/');
    if path.is_empty() || vault.is_empty() {
        return false;
    }
    path == vault
        || path
            .strip_prefix(vault)
            .is_some_and(|rest| rest.starts_with('/'))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CardId(String);

impl CardId {
    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        validate_slug_id("card_id", raw, 64).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CardId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgressTone {
    #[default]
    Neutral,
    Ok,
    Accent,
    Warn,
    Danger,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SparklineKind {
    #[default]
    Line,
    Pips,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SparklineConfig {
    #[serde(default)]
    pub kind: SparklineKind,
    #[serde(default)]
    pub values: Vec<f64>,
    #[serde(default)]
    pub filled: u32,
    #[serde(default)]
    pub total: u32,
}

impl SparklineConfig {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        match self.kind {
            SparklineKind::Line => {
                if self.values.len() < 2 || self.values.len() > MAX_SPARKLINE_POINTS {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!(
                            "Line sparkline needs 2..={MAX_SPARKLINE_POINTS} values (got {}).",
                            self.values.len()
                        ),
                        "Provide between 2 and 32 finite numbers for a line sparkline.",
                    ));
                }
                let mut clean = Vec::new();
                for &v in &self.values {
                    clean.push(validate_finite("sparkline value", v)?);
                }
                Ok(Self {
                    kind: SparklineKind::Line,
                    values: clean,
                    filled: 0,
                    total: 0,
                })
            }
            SparklineKind::Pips => {
                if self.total == 0 || self.total > 24 {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!("Pips sparkline total must be 1..=24 (got {}).", self.total),
                        "Set total between 1 and 24.",
                    ));
                }
                Ok(Self {
                    kind: SparklineKind::Pips,
                    values: Vec::new(),
                    filled: self.filled.min(self.total),
                    total: self.total,
                })
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BannerSlot {
    pub label: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<String>,
    #[serde(default)]
    pub tone: ProgressTone,
    #[serde(default)]
    pub locked: bool,
}

impl BannerSlot {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            label: sanitize_user_text("slot.label", &self.label, 40)?,
            value: sanitize_user_text("slot.value", &self.value, 80)?,
            delta: opt_text("slot.delta", self.delta.as_deref(), 48)?,
            tone: self.tone,
            locked: self.locked,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartPoint {
    pub label: String,
    pub value: f64,
    #[serde(default)]
    pub projected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl ChartPoint {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            label: sanitize_user_text("chart.point.label", &self.label, 32)?,
            value: validate_finite("chart.point.value", self.value)?,
            projected: self.projected,
            note: opt_text("chart.point.note", self.note.as_deref(), 120)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartBaseline {
    pub label: String,
    pub value: f64,
}

impl ChartBaseline {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            label: sanitize_user_text("chart.baseline.label", &self.label, 80)?,
            value: validate_finite("chart.baseline.value", self.value)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgressChart {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y_min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y_max: Option<f64>,
    #[serde(default)]
    pub points: Vec<ChartPoint>,
    #[serde(default)]
    pub baselines: Vec<ChartBaseline>,
}

impl ProgressChart {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        if self.points.len() < 2 || self.points.len() > MAX_CHART_POINTS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!(
                    "Progress chart needs 2..={MAX_CHART_POINTS} points (got {}).",
                    self.points.len()
                ),
                "Provide at least 2 points for the climb chart.",
            ));
        }
        if self.baselines.len() > MAX_CHART_BASELINES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_CHART_BASELINES} chart baselines are allowed."),
                "Trim the baseline reference lines to 6 or fewer.",
            ));
        }
        let y_min = self
            .y_min
            .map(|v| validate_finite("chart.y_min", v))
            .transpose()?;
        let y_max = self
            .y_max
            .map(|v| validate_finite("chart.y_max", v))
            .transpose()?;
        if let (Some(lo), Some(hi)) = (y_min, y_max)
            && lo >= hi
        {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "chart.y_min must be strictly less than chart.y_max.",
                "Set y_min < y_max or omit both to auto-scale.",
            ));
        }
        let unit = if self.unit.trim().is_empty() {
            String::new()
        } else {
            sanitize_user_text("chart.unit", &self.unit, 16)?
        };
        Ok(Self {
            title: sanitize_user_text("chart.title", &self.title, 120)?,
            subtitle: opt_text("chart.subtitle", self.subtitle.as_deref(), 160)?,
            unit,
            y_min,
            y_max,
            points: self
                .points
                .iter()
                .map(ChartPoint::validate)
                .collect::<Result<Vec<_>, _>>()?,
            baselines: self
                .baselines
                .iter()
                .map(ChartBaseline::validate)
                .collect::<Result<Vec<_>, _>>()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchmarkGroup {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_default: Option<bool>,
}

impl BenchmarkGroup {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            id: validate_slug_id("benchmark_group.id", &self.id, 64)?,
            name: sanitize_user_text("benchmark_group.name", &self.name, 64)?,
            metric_note: opt_text(
                "benchmark_group.metric_note",
                self.metric_note.as_deref(),
                120,
            )?,
            overlay_default: self.overlay_default,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchmarkSplit {
    #[default]
    Open,
    Blind,
    Sealed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchmarkOrigin {
    #[default]
    Unknown,
    Public,
    Adapted,
    Handcrafted,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchmarkProvenance {
    #[serde(default)]
    pub origin: BenchmarkOrigin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub how_made: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made_by_worker_id: Option<WorkerId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audited_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looks_used: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looks_budget: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>,
}

impl BenchmarkProvenance {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        let source_url = match self
            .source_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(u) if u.starts_with("https://") || u.starts_with("http://") => Some(
                sanitize_user_text("benchmark.provenance.source_url", u, 512)?,
            ),
            Some(_) => {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "benchmark.provenance.source_url must start with https:// or http://.",
                    "Provide an HTTP(S) URL or omit source_url.",
                ));
            }
            None => None,
        };
        let file_path = match self
            .file_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(p) => Some(validate_shared_rel_path(p)?),
            None => None,
        };
        let made_by_worker_id = self
            .made_by_worker_id
            .as_ref()
            .map(|id| WorkerId::parse(id.as_str()))
            .transpose()?;
        Ok(Self {
            origin: self.origin,
            how_made: opt_text(
                "benchmark.provenance.how_made",
                self.how_made.as_deref(),
                800,
            )?,
            source_name: opt_text(
                "benchmark.provenance.source_name",
                self.source_name.as_deref(),
                120,
            )?,
            source_url,
            made_by: opt_text("benchmark.provenance.made_by", self.made_by.as_deref(), 80)?,
            made_by_worker_id,
            created_at: self.created_at,
            sample_size: opt_text(
                "benchmark.provenance.sample_size",
                self.sample_size.as_deref(),
                64,
            )?,
            audited_by: opt_text(
                "benchmark.provenance.audited_by",
                self.audited_by.as_deref(),
                80,
            )?,
            looks_used: self.looks_used,
            looks_budget: self.looks_budget,
            file_path,
            checksum: opt_text(
                "benchmark.provenance.checksum",
                self.checksum.as_deref(),
                128,
            )?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkObservation {
    pub label: String,
    pub value: f64,
    #[serde(default)]
    pub projected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_by: Option<String>,
}

impl BenchmarkObservation {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            label: sanitize_user_text("benchmark.point.label", &self.label, 48)?,
            value: validate_finite("benchmark.point.value", self.value)?,
            projected: self.projected,
            note: opt_text("benchmark.point.note", self.note.as_deref(), 160)?,
            rev: opt_text("benchmark.point.rev", self.rev.as_deref(), 48)?,
            observed_at: self.observed_at,
            run_by: opt_text("benchmark.point.run_by", self.run_by.as_deref(), 64)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkCompetitor {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<BenchmarkObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl BenchmarkCompetitor {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        if self.points.len() > MAX_BENCHMARK_POINTS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_BENCHMARK_POINTS} competitor points are allowed."),
                "Keep competitor time/scale observations to 48 or fewer.",
            ));
        }
        let score = self
            .score
            .map(|v| validate_finite("benchmark.competitor.score", v))
            .transpose()?;
        let points = self
            .points
            .iter()
            .map(BenchmarkObservation::validate)
            .collect::<Result<Vec<_>, _>>()?;
        if score.is_none() && points.is_empty() {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!(
                    "Competitor '{}' requires either a score or at least one observation point.",
                    self.name
                ),
                "Provide score or points on each benchmark competitor.",
            ));
        }
        Ok(Self {
            id: validate_slug_id("benchmark.competitor.id", &self.id, 64)?,
            name: sanitize_user_text("benchmark.competitor.name", &self.name, 80)?,
            score,
            points,
            note: opt_text("benchmark.competitor.note", self.note.as_deref(), 160)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkSuite {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub metric: String,
    #[serde(default)]
    pub unit: String,
    #[serde(default = "default_true")]
    pub higher_is_better: bool,
    #[serde(default)]
    pub split: BenchmarkSplit,
    #[serde(default)]
    pub x_axis_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y_min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y_max: Option<f64>,
    #[serde(default)]
    pub our_points: Vec<BenchmarkObservation>,
    #[serde(default)]
    pub competitors: Vec<BenchmarkCompetitor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<BenchmarkProvenance>,
    #[serde(default)]
    pub pinned: bool,
}

impl BenchmarkSuite {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        if self.our_points.len() > MAX_BENCHMARK_POINTS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_BENCHMARK_POINTS} benchmark points are allowed."),
                "Keep benchmark checkpoints to 48 or fewer.",
            ));
        }
        if self.competitors.len() > MAX_BENCHMARK_COMPETITORS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!(
                    "At most {MAX_BENCHMARK_COMPETITORS} competitors per benchmark are allowed."
                ),
                "Trim competitors per benchmark to 20 or fewer.",
            ));
        }
        let y_min = self
            .y_min
            .map(|v| validate_finite("benchmark.y_min", v))
            .transpose()?;
        let y_max = self
            .y_max
            .map(|v| validate_finite("benchmark.y_max", v))
            .transpose()?;
        if let (Some(lo), Some(hi)) = (y_min, y_max)
            && lo >= hi
        {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "benchmark.y_min must be strictly less than benchmark.y_max.",
                "Set y_min < y_max or omit both to auto-scale.",
            ));
        }
        let category = if self.category.trim().is_empty() {
            "General".to_string()
        } else {
            sanitize_user_text("benchmark.category", &self.category, 64)?
        };
        let metric = if self.metric.trim().is_empty() {
            String::new()
        } else {
            sanitize_user_text("benchmark.metric", &self.metric, 80)?
        };
        let unit = if self.unit.trim().is_empty() {
            String::new()
        } else {
            sanitize_user_text("benchmark.unit", &self.unit, 16)?
        };
        let x_axis_kind = if self.x_axis_kind.trim().is_empty() {
            "time".to_string()
        } else {
            sanitize_user_text("benchmark.x_axis_kind", &self.x_axis_kind, 24)?
        };
        Ok(Self {
            id: validate_slug_id("benchmark.id", &self.id, 64)?,
            name: sanitize_user_text("benchmark.name", &self.name, 120)?,
            category,
            metric,
            unit,
            higher_is_better: self.higher_is_better,
            split: self.split,
            x_axis_kind,
            subtitle: opt_text("benchmark.subtitle", self.subtitle.as_deref(), 200)?,
            y_min,
            y_max,
            our_points: self
                .our_points
                .iter()
                .map(BenchmarkObservation::validate)
                .collect::<Result<Vec<_>, _>>()?,
            competitors: self
                .competitors
                .iter()
                .map(BenchmarkCompetitor::validate)
                .collect::<Result<Vec<_>, _>>()?,
            provenance: self
                .provenance
                .as_ref()
                .map(BenchmarkProvenance::validate)
                .transpose()?,
            pinned: self.pinned,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineageNode {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score_label: Option<String>,
    #[serde(default)]
    pub projected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

impl LineageNode {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            id: validate_slug_id("lineage.id", &self.id, 64)?,
            label: sanitize_user_text("lineage.label", &self.label, 48)?,
            score_label: opt_text("lineage.score_label", self.score_label.as_deref(), 32)?,
            projected: self.projected,
            summary: opt_text("lineage.summary", self.summary.as_deref(), 240)?,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdeaStage {
    Queued,
    #[default]
    Testing,
    Reviewing,
    Ready,
    Adopted,
    Retired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressIdea {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub status_label: String,
    #[serde(default)]
    pub stage: IdeaStage,
    #[serde(default)]
    pub tone: ProgressTone,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged_into_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_role: Option<WorkerRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_worker_id: Option<WorkerId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trail: Vec<WorkerRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kill_bar: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gap_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_benchmark_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

impl ProgressIdea {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        let from_node_id = self
            .from_node_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| validate_slug_id("idea.from_node_id", s, 64))
            .transpose()?;
        let merged_into_node_id = self
            .merged_into_node_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| validate_slug_id("idea.merged_into_node_id", s, 64))
            .transpose()?;
        let owner_worker_id = self
            .owner_worker_id
            .as_ref()
            .map(|id| WorkerId::parse(id.as_str()))
            .transpose()?;
        let gap_ids = self
            .gap_ids
            .iter()
            .take(8)
            .map(|g| validate_slug_id("idea.gap_id", g, 64))
            .collect::<Result<Vec<_>, _>>()?;
        let target_benchmark_ids = self
            .target_benchmark_ids
            .iter()
            .take(8)
            .map(|b| validate_slug_id("idea.target_benchmark_id", b, 64))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            id: validate_slug_id("idea.id", &self.id, 64)?,
            title: sanitize_user_text("idea.title", &self.title, 120)?,
            summary: sanitize_user_text("idea.summary", &self.summary, 320)?,
            status_label: sanitize_user_text("idea.status_label", &self.status_label, 48)?,
            stage: self.stage,
            tone: self.tone,
            plan: opt_text("idea.plan", self.plan.as_deref(), 512)?,
            result_label: opt_text("idea.result_label", self.result_label.as_deref(), 64)?,
            from_node_id,
            merged_into_node_id,
            owner_role: self.owner_role,
            owner_name: opt_text("idea.owner_name", self.owner_name.as_deref(), 64)?,
            owner_worker_id,
            claimed: self.claimed,
            trail: self.trail.iter().copied().take(8).collect(),
            kill_bar: opt_text("idea.kill_bar", self.kill_bar.as_deref(), 160)?,
            gap_ids,
            target_benchmark_ids,
            details: opt_text("idea.details", self.details.as_deref(), 4096)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressGap {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub benchmark_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_cases: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub finding_ids: Vec<String>,
}

impl ProgressGap {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            id: validate_slug_id("gap.id", &self.id, 64)?,
            title: sanitize_user_text("gap.title", &self.title, 160)?,
            detail: opt_text("gap.detail", self.detail.as_deref(), 320)?,
            benchmark_ids: self
                .benchmark_ids
                .iter()
                .take(8)
                .map(|b| validate_slug_id("gap.benchmark_id", b, 64))
                .collect::<Result<Vec<_>, _>>()?,
            failed_cases: self.failed_cases,
            finding_ids: self
                .finding_ids
                .iter()
                .take(8)
                .map(|f| validate_slug_id("gap.finding_id", f, 64))
                .collect::<Result<Vec<_>, _>>()?,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LearningVerdict {
    #[default]
    Proven,
    Disproven,
    Testing,
    Retired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressLearning {
    pub id: String,
    pub title: String,
    pub impact_label: String,
    #[serde(default)]
    pub bar_pct: u8,
    #[serde(default)]
    pub verdict: LearningVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idea_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub finding_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub benchmark_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found_by_role: Option<WorkerRole>,
}

impl ProgressLearning {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        if self.benchmark_ids.len() > 8 {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "A learning can link to at most 8 benchmarks.",
                "Keep the benchmark IDs that best explain the result.",
            ));
        }
        let file_path = opt_text("learning.file_path", self.file_path.as_deref(), 240)?
            .map(|path| {
                // Report references allow 240 characters. Shared file operations cap paths at 200.
                let path = path.trim_start_matches("./");
                if path.split('/').any(|part| {
                    matches!(part, "" | "." | "..")
                        || !part
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                }) {
                    return Err(CaptainError::new(
                        ErrorCode::WorktreeEscape,
                        "Invalid relative path in learning.file_path.",
                        "Use a path inside the shared workspace such as reports/results.md.",
                    ));
                }
                Ok(path.to_string())
            })
            .transpose()?;
        let idea_id = self
            .idea_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| validate_slug_id("learning.idea_id", s, 64))
            .transpose()?;
        let finding_ids = self
            .finding_ids
            .iter()
            .take(8)
            .map(|f| validate_slug_id("learning.finding_id", f, 64))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            id: validate_slug_id("learning.id", &self.id, 64)?,
            title: sanitize_user_text("learning.title", &self.title, 160)?,
            impact_label: sanitize_user_text("learning.impact_label", &self.impact_label, 64)?,
            bar_pct: self.bar_pct.min(100),
            verdict: self.verdict,
            idea_id,
            finding_ids,
            details: opt_text("learning.details", self.details.as_deref(), 4096)?,
            file_path,
            benchmark_ids: self
                .benchmark_ids
                .iter()
                .map(|id| validate_slug_id("learning.benchmark_id", id, 64))
                .collect::<Result<_, _>>()?,
            found_by: self
                .found_by
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(|name| text_with_char_limit("learning.found_by", name, 120))
                .transpose()?,
            found_by_role: self.found_by_role,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressSplit {
    pub id: String,
    pub step: u8,
    pub title: String,
    pub subtitle: String,
    pub status_label: String,
    #[serde(default)]
    pub tone: ProgressTone,
    #[serde(default)]
    pub sealed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>,
}

impl ProgressSplit {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        let vault_path = match self
            .vault_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(p) => Some(normalize_vault_path(p)?),
            None => None,
        };
        Ok(Self {
            id: validate_slug_id("split.id", &self.id, 64)?,
            step: self.step,
            title: sanitize_user_text("split.title", &self.title, 100)?,
            subtitle: sanitize_user_text("split.subtitle", &self.subtitle, 200)?,
            status_label: sanitize_user_text("split.status_label", &self.status_label, 48)?,
            tone: self.tone,
            sealed: self.sealed,
            vault_path,
            checksum: opt_text("split.checksum", self.checksum.as_deref(), 128)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefComponent {
    pub name: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default)]
    pub tone: ProgressTone,
}

impl BriefComponent {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            name: sanitize_user_text("brief.component.name", &self.name, 80)?,
            detail: sanitize_user_text("brief.component.detail", &self.detail, 240)?,
            status: opt_text("brief.component.status", self.status.as_deref(), 40)?,
            tone: self.tone,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefSpec {
    pub label: String,
    pub value: String,
    #[serde(default)]
    pub tone: ProgressTone,
}

impl BriefSpec {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            label: sanitize_user_text("brief.spec.label", &self.label, 48)?,
            value: sanitize_user_text("brief.spec.value", &self.value, 64)?,
            tone: self.tone,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressBrief {
    pub version: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub specs: Vec<BriefSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<BriefComponent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<String>,
}

impl ProgressBrief {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        if self.specs.len() > MAX_BRIEF_SPECS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_BRIEF_SPECS} brief specs are allowed."),
                "Keep operational specs concise (16 or fewer).",
            ));
        }
        if self.components.len() > MAX_BRIEF_COMPONENTS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_BRIEF_COMPONENTS} brief components are allowed."),
                "Keep architecture components to 24 or fewer.",
            ));
        }
        if self.gaps.len() > MAX_BRIEF_GAPS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_BRIEF_GAPS} known gaps are allowed."),
                "Keep known gaps to 12 or fewer.",
            ));
        }
        Ok(Self {
            version: sanitize_user_text("brief.version", &self.version, 80)?,
            summary: text_with_char_limit("brief.summary", &self.summary, 2400)?,
            specs: self
                .specs
                .iter()
                .map(BriefSpec::validate)
                .collect::<Result<Vec<_>, _>>()?,
            components: self
                .components
                .iter()
                .map(BriefComponent::validate)
                .collect::<Result<Vec<_>, _>>()?,
            gaps: self
                .gaps
                .iter()
                .map(|g| sanitize_user_text("brief.gap", g, 200))
                .collect::<Result<Vec<_>, _>>()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResearchStat {
    pub label: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl ResearchStat {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            label: sanitize_user_text("research.stat.label", &self.label, 48)?,
            value: sanitize_user_text("research.stat.value", &self.value, 48)?,
            note: opt_text("research.stat.note", self.note.as_deref(), 80)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResearchSourceGroup {
    pub kind: String,
    pub count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl ResearchSourceGroup {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            kind: sanitize_user_text("research.source.kind", &self.kind, 64)?,
            count: self.count,
            note: opt_text("research.source.note", self.note.as_deref(), 120)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResearchFinding {
    pub id: String,
    pub title: String,
    pub source_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found_by_role: Option<WorkerRole>,
    pub takeaway: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default)]
    pub tone: ProgressTone,
}

impl ResearchFinding {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        let file_path = match self
            .file_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(p) => Some(validate_shared_rel_path(p)?),
            None => None,
        };
        let url = match self.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) if u.starts_with("https://") || u.starts_with("http://") => {
                Some(sanitize_user_text("research.finding.url", u, 512)?)
            }
            Some(_) => {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "research.finding.url must start with https:// or http://.",
                    "Provide a standard HTTP(S) URL or omit url.",
                ));
            }
            None => None,
        };
        Ok(Self {
            id: validate_slug_id("research.finding.id", &self.id, 64)?,
            title: sanitize_user_text("research.finding.title", &self.title, 140)?,
            source_kind: sanitize_user_text("research.finding.source_kind", &self.source_kind, 48)?,
            source_origin: opt_text(
                "research.finding.source_origin",
                self.source_origin.as_deref(),
                80,
            )?,
            found_by: opt_text("research.finding.found_by", self.found_by.as_deref(), 64)?,
            found_by_role: self.found_by_role,
            takeaway: sanitize_user_text("research.finding.takeaway", &self.takeaway, 280)?,
            file_path,
            url,
            tone: self.tone,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressResearch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stats: Vec<ResearchStat>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<ResearchSourceGroup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<ResearchFinding>,
}

impl ProgressResearch {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        if self.stats.len() > MAX_RESEARCH_STATS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_RESEARCH_STATS} research stats are allowed."),
                "Keep summary stat tiles to 8 or fewer.",
            ));
        }
        if self.sources.len() > MAX_RESEARCH_SOURCES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_RESEARCH_SOURCES} source groups are allowed."),
                "Keep source breakdown groups to 16 or fewer.",
            ));
        }
        if self.findings.len() > MAX_RESEARCH_FINDINGS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_RESEARCH_FINDINGS} research findings are allowed."),
                "Keep research findings to 48 or fewer.",
            ));
        }
        Ok(Self {
            summary: opt_text("research.summary", self.summary.as_deref(), 320)?,
            stats: self
                .stats
                .iter()
                .map(ResearchStat::validate)
                .collect::<Result<Vec<_>, _>>()?,
            sources: self
                .sources
                .iter()
                .map(ResearchSourceGroup::validate)
                .collect::<Result<Vec<_>, _>>()?,
            findings: self
                .findings
                .iter()
                .map(ResearchFinding::validate)
                .collect::<Result<Vec<_>, _>>()?,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleStrategy {
    #[default]
    Pool,
    Council,
    Cheapest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelSelector {
    Exact {
        provider: ProviderPlan,
        model: String,
    },
    Match {
        #[serde(default)]
        providers: Vec<ProviderPlan>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_cost: Option<CostTier>,
    },
}

impl ModelSelector {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        match self {
            Self::Exact { provider, model } => Ok(Self::Exact {
                provider: *provider,
                model: sanitize_user_text("role_entry.model", model, 128)?,
            }),
            Self::Match {
                providers,
                max_cost,
            } => {
                let mut deduped = Vec::new();
                for &p in providers {
                    if !deduped.contains(&p) {
                        deduped.push(p);
                    }
                }
                Ok(Self::Match {
                    providers: deduped,
                    max_cost: *max_cost,
                })
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleEntry {
    pub id: String,
    pub selector: ModelSelector,
    pub effort: ReasoningEffort,
}

impl RoleEntry {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            id: validate_slug_id("role_entry.id", &self.id, 64)?,
            selector: self.selector.validate()?,
            effort: self.effort,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleRouting {
    pub role: WorkerRole,
    #[serde(default)]
    pub strategy: RoleStrategy,
    #[serde(default)]
    pub entries: Vec<RoleEntry>,
    #[serde(default)]
    pub avoid_author_provider: bool,
}

impl RoleRouting {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        if self.role == WorkerRole::General {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "Role routing rules apply only to specialist roles (scout, researcher, implementer, reviewer, evaluator).",
                "Use the global or project Crew Default for general crewmates.",
            ));
        }
        if self.entries.len() > MAX_ROLE_ROUTING_ENTRIES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_ROLE_ROUTING_ENTRIES} model entries per role are allowed."),
                "Keep each specialist role pool to 8 or fewer entries.",
            ));
        }
        Ok(Self {
            role: self.role,
            strategy: self.strategy,
            entries: self
                .entries
                .iter()
                .map(RoleEntry::validate)
                .collect::<Result<Vec<_>, _>>()?,
            avoid_author_provider: self.avoid_author_provider,
        })
    }

    /// Checks whether a caller-chosen `(provider, model)` is explicitly permitted by this role's
    /// configured exact/wildcard entries so agents can freely choose among human-approved options.
    #[must_use]
    pub fn allows_model(
        &self,
        provider: ProviderPlan,
        model: &str,
        approved_free_models: &[String],
        allow_any_free_models: bool,
    ) -> bool {
        self.entries.iter().any(|entry| match &entry.selector {
            ModelSelector::Exact {
                provider: ep,
                model: em,
            } => *ep == provider && em.eq_ignore_ascii_case(model),
            ModelSelector::Match {
                providers,
                max_cost,
            } => {
                if !providers.is_empty() && !providers.contains(&provider) {
                    return false;
                }
                if let Some(cap) = max_cost {
                    match model_cost_tier(
                        provider,
                        model,
                        approved_free_models,
                        allow_any_free_models,
                    ) {
                        Some(tier) => tier.rank() <= cap.rank(),
                        None => false,
                    }
                } else {
                    true
                }
            }
        })
    }
}

/// Default automatic tie-breaker strategy per role when an agent omits explicit model flags.
#[must_use]
pub const fn default_strategy_for_role(role: WorkerRole) -> RoleStrategy {
    match role {
        WorkerRole::Scout => RoleStrategy::Cheapest,
        WorkerRole::Researcher | WorkerRole::Implementer | WorkerRole::Reviewer => {
            RoleStrategy::Council
        }
        WorkerRole::Evaluator | WorkerRole::General => RoleStrategy::Pool,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleRoutingConfig {
    #[serde(default)]
    pub roles: Vec<RoleRouting>,
    #[serde(default)]
    pub allow_any_free_models: bool,
    #[serde(default)]
    pub approved_free_models: Vec<String>,
}

impl RoleRoutingConfig {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        if self.roles.len() > MAX_ROLE_PROFILE_OVERRIDES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_ROLE_PROFILE_OVERRIDES} role routing rules are allowed."),
                "Provide at most one routing rule per specialist role.",
            ));
        }
        if self.approved_free_models.len() > MAX_APPROVED_FREE_MODELS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_APPROVED_FREE_MODELS} approved free models are allowed."),
                "Trim the free-model allowlist to 32 or fewer entries.",
            ));
        }
        let mut seen_roles = std::collections::HashSet::new();
        let mut clean_roles = Vec::new();
        for rr in &self.roles {
            let valid = rr.validate()?;
            if seen_roles.insert(valid.role) {
                clean_roles.push(valid);
            }
        }
        let mut seen_free = std::collections::HashSet::new();
        let mut clean_free = Vec::new();
        for m in &self.approved_free_models {
            let cleaned = sanitize_user_text("approved_free_model", m, 128)?;
            if seen_free.insert(cleaned.to_ascii_lowercase()) {
                clean_free.push(cleaned);
            }
        }
        Ok(Self {
            roles: clean_roles,
            allow_any_free_models: self.allow_any_free_models,
            approved_free_models: clean_free,
        })
    }

    #[must_use]
    pub fn from_legacy_profiles(profiles: &[RoleProfileOverride]) -> Self {
        Self {
            roles: profiles
                .iter()
                .filter(|p| p.role != WorkerRole::General)
                .map(|p| RoleRouting {
                    role: p.role,
                    strategy: RoleStrategy::Pool,
                    entries: vec![RoleEntry {
                        id: format!("legacy-{}", p.role.as_str()),
                        selector: ModelSelector::Exact {
                            provider: p.provider,
                            model: p.model.clone(),
                        },
                        effort: p.reasoning_effort,
                    }],
                    avoid_author_provider: false,
                })
                .collect(),
            allow_any_free_models: false,
            approved_free_models: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnableHillclimbRequest {
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleRoutingSource {
    #[default]
    Global,
    Captain,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefaultRoleRoutingResponse {
    pub config: RoleRoutingConfig,
    pub updated_by: Option<String>,
    pub updated_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissionRoleRoutingResponse {
    pub mission_id: MissionId,
    pub config: RoleRoutingConfig,
    #[serde(default)]
    pub source: RoleRoutingSource,
    #[serde(default)]
    pub has_override: bool,
    pub updated_by: Option<String>,
    pub updated_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleCandidateModel {
    pub provider: ProviderPlan,
    pub model: String,
    pub headroom_pct: u8,
    pub supported_efforts: Vec<ReasoningEffort>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleRoutingDecision {
    pub provider: ProviderPlan,
    pub model: String,
    pub reasoning_effort: ReasoningEffort,
    pub matched_entry_id: String,
    pub matched_label: String,
}

/// Single deterministic resolver for multi-entry & wildcard role routing (Pool, Council, Cheapest).
/// Fails closed with `ErrorCode::InvalidInput` if a cost/wildcard rule matches zero eligible models.
pub fn resolve_role_routing(
    routing: &RoleRouting,
    approved_free_models: &[String],
    allow_any_free_models: bool,
    available_models: &[RoleCandidateModel],
    live_role_workers: &[(ProviderPlan, String)],
    author_provider: Option<ProviderPlan>,
) -> Result<Option<RoleRoutingDecision>, CaptainError> {
    if routing.entries.is_empty() {
        return Ok(None);
    }

    // Expand every configured entry into concrete candidate choices
    struct ConcreteOption {
        entry_id: String,
        entry_idx: usize,
        label: String,
        provider: ProviderPlan,
        model: String,
        effort: ReasoningEffort,
        cost_rank: u8,
        headroom: u8,
        live_count: usize,
        same_as_author: bool,
    }

    let mut options: Vec<ConcreteOption> = Vec::new();
    for (entry_idx, entry) in routing.entries.iter().enumerate() {
        match &entry.selector {
            ModelSelector::Exact { provider, model } => {
                let live_count = live_role_workers
                    .iter()
                    .filter(|(p, m)| p == provider && m.eq_ignore_ascii_case(model))
                    .count();
                let cand = available_models
                    .iter()
                    .find(|c| c.provider == *provider && c.model.eq_ignore_ascii_case(model));
                let headroom = cand.map_or(50, |c| c.headroom_pct);
                let supported = cand.map_or_else(
                    || harness_allowed_efforts(*provider).to_vec(),
                    |c| c.supported_efforts.clone(),
                );
                let eff = nearest_supported_effort(entry.effort, &supported);
                let cost_rank = model_cost_tier(
                    *provider,
                    model,
                    approved_free_models,
                    allow_any_free_models,
                )
                .map_or(2, CostTier::rank);
                options.push(ConcreteOption {
                    entry_id: entry.id.clone(),
                    entry_idx,
                    label: format!("{} · {}", provider.display_name(), model),
                    provider: *provider,
                    model: model.clone(),
                    effort: eff,
                    cost_rank,
                    headroom,
                    live_count,
                    same_as_author: routing.avoid_author_provider
                        && author_provider == Some(*provider),
                });
            }
            ModelSelector::Match {
                providers,
                max_cost,
            } => {
                let matching: Vec<&RoleCandidateModel> = available_models
                    .iter()
                    .filter(|c| {
                        if !providers.is_empty() && !providers.contains(&c.provider) {
                            return false;
                        }
                        if let Some(cap) = max_cost {
                            match model_cost_tier(
                                c.provider,
                                &c.model,
                                approved_free_models,
                                allow_any_free_models,
                            ) {
                                Some(tier) => tier.rank() <= cap.rank(),
                                None => false,
                            }
                        } else {
                            true
                        }
                    })
                    .collect();

                for c in matching {
                    let live_count = live_role_workers
                        .iter()
                        .filter(|(p, m)| *p == c.provider && m.eq_ignore_ascii_case(&c.model))
                        .count();
                    let cost_rank = model_cost_tier(
                        c.provider,
                        &c.model,
                        approved_free_models,
                        allow_any_free_models,
                    )
                    .map_or(2, CostTier::rank);
                    let eff = nearest_supported_effort(entry.effort, &c.supported_efforts);
                    let label = match max_cost {
                        Some(cap) => format!("any {} → {}", cap.label(), c.model),
                        None => format!("any connected → {}", c.model),
                    };
                    options.push(ConcreteOption {
                        entry_id: entry.id.clone(),
                        entry_idx,
                        label,
                        provider: c.provider,
                        model: c.model.clone(),
                        effort: eff,
                        cost_rank,
                        headroom: c.headroom_pct,
                        live_count,
                        same_as_author: routing.avoid_author_provider
                            && author_provider == Some(c.provider),
                    });
                }
            }
        }
    }

    if options.is_empty() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!(
                "No connected or approved model matched the '{}' role routing rule.",
                routing.role.display_label()
            ),
            "Connect a matching plan, allow free models in Crew role routing, or add a fallback model entry.",
        ));
    }

    // Prefer candidates from a different provider when `avoid_author_provider` is enabled
    let has_non_author = options.iter().any(|o| !o.same_as_author);
    let eligible: Vec<&ConcreteOption> = options
        .iter()
        .filter(|o| !has_non_author || !o.same_as_author)
        .collect();

    let chosen = match routing.strategy {
        RoleStrategy::Cheapest => eligible.into_iter().min_by(|a, b| {
            a.cost_rank
                .cmp(&b.cost_rank)
                .then_with(|| b.headroom.cmp(&a.headroom))
                .then_with(|| a.live_count.cmp(&b.live_count))
                .then_with(|| a.entry_idx.cmp(&b.entry_idx))
        }),
        RoleStrategy::Council => {
            // Fill the next empty seat first (preserving declared entry order); once all seats are
            // occupied, pick the least-populated seat then highest headroom.
            eligible.into_iter().min_by(|a, b| {
                let a_occupied = usize::from(a.live_count > 0);
                let b_occupied = usize::from(b.live_count > 0);
                a_occupied
                    .cmp(&b_occupied)
                    .then_with(|| a.live_count.cmp(&b.live_count))
                    .then_with(|| a.entry_idx.cmp(&b.entry_idx))
                    .then_with(|| b.headroom.cmp(&a.headroom))
            })
        }
        RoleStrategy::Pool => eligible.into_iter().min_by(|a, b| {
            a.live_count
                .cmp(&b.live_count)
                .then_with(|| b.headroom.cmp(&a.headroom))
                .then_with(|| a.entry_idx.cmp(&b.entry_idx))
        }),
    };

    let Some(picked) = chosen else {
        let def = default_model_for(ProviderPlan::Claude);
        return Ok(Some(RoleRoutingDecision {
            provider: def.provider,
            model: def.id.to_string(),
            reasoning_effort: lookup_model(def.provider, def.id).default_effort,
            matched_entry_id: String::new(),
            matched_label: def.display_name.to_string(),
        }));
    };

    Ok(Some(RoleRoutingDecision {
        provider: picked.provider,
        model: picked.model.clone(),
        reasoning_effort: picked.effort,
        matched_entry_id: picked.entry_id.clone(),
        matched_label: picked.label.clone(),
    }))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleProfileOverride {
    pub role: WorkerRole,
    pub provider: ProviderPlan,
    pub model: String,
    pub reasoning_effort: ReasoningEffort,
}

impl RoleProfileOverride {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        if self.role == WorkerRole::General {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "Role routing overrides apply to specialist roles (scout, researcher, implementer, reviewer, evaluator).",
                "Use the global or project Crew Default for general crewmates.",
            ));
        }
        Ok(Self {
            role: self.role,
            provider: self.provider,
            model: sanitize_user_text("role_profile.model", &self.model, 128)?,
            reasoning_effort: self.reasoning_effort,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateRoleProfilesRequest {
    #[serde(default)]
    pub role_profiles: Vec<RoleProfileOverride>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MissionProgressPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub our_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sparkline: Option<SparklineConfig>,
    #[serde(default)]
    pub slots: Vec<BannerSlot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chart: Option<ProgressChart>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub benchmark_groups: Vec<BenchmarkGroup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub benchmarks: Vec<BenchmarkSuite>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lineage: Vec<LineageNode>,
    #[serde(default)]
    pub ideas: Vec<ProgressIdea>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<ProgressGap>,
    #[serde(default)]
    pub learnings: Vec<ProgressLearning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<ProgressBrief>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub research: Option<ProgressResearch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_profiles: Vec<RoleProfileOverride>,
    #[serde(default)]
    pub splits: Vec<ProgressSplit>,
}

impl MissionProgressPayload {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        if self.slots.is_empty() || self.slots.len() > MAX_BANNER_SLOTS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!(
                    "Mission progress requires 1..={MAX_BANNER_SLOTS} banner slots (got {}).",
                    self.slots.len()
                ),
                "Provide 1 to 4 concise banner slots (3 is recommended).",
            ));
        }
        if self.benchmark_groups.len() > MAX_BENCHMARK_GROUPS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_BENCHMARK_GROUPS} benchmark groups are allowed."),
                "Keep benchmark groups to 24 or fewer.",
            ));
        }
        if self.benchmarks.len() > MAX_BENCHMARKS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_BENCHMARKS} benchmark suites are allowed."),
                "Keep benchmarks to 64 or fewer.",
            ));
        }
        if self.lineage.len() > MAX_LINEAGE_NODES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_LINEAGE_NODES} lineage checkpoints are allowed."),
                "Keep mainline checkpoints to 32 or fewer.",
            ));
        }
        if self.ideas.len() > MAX_PROGRESS_IDEAS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_PROGRESS_IDEAS} ideas are allowed."),
                "Keep ideas to 96 or fewer.",
            ));
        }
        if self.gaps.len() > MAX_PROGRESS_GAPS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_PROGRESS_GAPS} open gaps are allowed."),
                "Keep open gaps to 32 or fewer.",
            ));
        }
        if self.learnings.len() > MAX_PROGRESS_LEARNINGS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_PROGRESS_LEARNINGS} learnings are allowed."),
                "Keep learnings to 64 or fewer.",
            ));
        }
        if self.splits.len() > MAX_PROGRESS_SPLITS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_PROGRESS_SPLITS} splits are allowed."),
                "Keep splits to 16 or fewer.",
            ));
        }
        if self.role_profiles.len() > MAX_ROLE_PROFILE_OVERRIDES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_ROLE_PROFILE_OVERRIDES} role profile overrides are allowed."),
                "Provide at most one override per specialist role.",
            ));
        }
        let mut seen_roles = std::collections::HashSet::new();
        let mut clean_role_profiles = Vec::new();
        for rp in &self.role_profiles {
            let valid_rp = rp.validate()?;
            if seen_roles.insert(valid_rp.role) {
                clean_role_profiles.push(valid_rp);
            }
        }
        let clean = Self {
            title: opt_text("progress.title", self.title.as_deref(), 120)?,
            our_label: opt_text("progress.our_label", self.our_label.as_deref(), 48)?,
            sparkline: self
                .sparkline
                .as_ref()
                .map(SparklineConfig::validate)
                .transpose()?,
            slots: self
                .slots
                .iter()
                .map(BannerSlot::validate)
                .collect::<Result<Vec<_>, _>>()?,
            chart: self
                .chart
                .as_ref()
                .map(ProgressChart::validate)
                .transpose()?,
            benchmark_groups: self
                .benchmark_groups
                .iter()
                .map(BenchmarkGroup::validate)
                .collect::<Result<Vec<_>, _>>()?,
            benchmarks: self
                .benchmarks
                .iter()
                .map(BenchmarkSuite::validate)
                .collect::<Result<Vec<_>, _>>()?,
            lineage: self
                .lineage
                .iter()
                .map(LineageNode::validate)
                .collect::<Result<Vec<_>, _>>()?,
            ideas: self
                .ideas
                .iter()
                .map(ProgressIdea::validate)
                .collect::<Result<Vec<_>, _>>()?,
            gaps: self
                .gaps
                .iter()
                .map(ProgressGap::validate)
                .collect::<Result<Vec<_>, _>>()?,
            learnings: self
                .learnings
                .iter()
                .map(ProgressLearning::validate)
                .collect::<Result<Vec<_>, _>>()?,
            brief: self
                .brief
                .as_ref()
                .map(ProgressBrief::validate)
                .transpose()?,
            research: self
                .research
                .as_ref()
                .map(ProgressResearch::validate)
                .transpose()?,
            role_profiles: clean_role_profiles,
            splits: self
                .splits
                .iter()
                .map(ProgressSplit::validate)
                .collect::<Result<Vec<_>, _>>()?,
        };
        let encoded_len = serde_json::to_vec(&clean).map(|b| b.len()).unwrap_or(0);
        if encoded_len > MAX_PROGRESS_JSON_BYTES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Mission progress payload exceeds {MAX_PROGRESS_JSON_BYTES} bytes."),
                "Trim long details fields before saving progress.",
            ));
        }
        Ok(clean)
    }

    /// Server-side redaction applied before returning mission progress to a `Worker` principal.
    /// Sealed holdout suites must never leak methodology, URLs, file paths, or scores to crewmates.
    pub fn redact_for_worker(&mut self) {
        for learning in &mut self.learnings {
            if let Some(path) = &learning.file_path
                && self.splits.iter().any(|split| {
                    split.sealed
                        && split
                            .vault_path
                            .as_deref()
                            .is_some_and(|vault| is_path_inside_vault(path, vault))
                })
            {
                learning.file_path = None;
            }
        }
        for bench in &mut self.benchmarks {
            if bench.split == BenchmarkSplit::Sealed {
                bench.our_points.clear();
                bench.competitors.clear();
                bench.subtitle = Some("Sealed holdout — details hidden from crewmates".to_string());
                if let Some(prov) = bench.provenance.as_mut() {
                    prov.how_made = None;
                    prov.source_url = None;
                    prov.file_path = None;
                    prov.checksum = None;
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MissionProgress {
    pub workspace_id: WorkspaceId,
    pub mission_id: MissionId,
    #[serde(flatten)]
    pub payload: MissionProgressPayload,
    pub paused: bool,
    pub updated_by: String,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertMissionProgressRequest {
    #[serde(flatten)]
    pub payload: MissionProgressPayload,
    #[serde(default)]
    pub paused: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PauseMissionProgressRequest {
    pub paused: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionProgressResponse {
    pub progress: Option<MissionProgress>,
}

// ---------------------------------------------------------------------------
// Interactive Chat Cards
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardKind {
    Decision,
    Notice,
    MediaCompare,
    AbPick,
}

impl CardKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Decision => "decision",
            Self::Notice => "notice",
            Self::MediaCompare => "media_compare",
            Self::AbPick => "ab_pick",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "decision" => Ok(Self::Decision),
            "notice" => Ok(Self::Notice),
            "media_compare" => Ok(Self::MediaCompare),
            "ab_pick" => Ok(Self::AbPick),
            other => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown card kind: '{other}'"),
                "Use one of: decision, notice, media_compare, ab_pick.",
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardStatus {
    #[default]
    Open,
    Resolved,
    Dismissed,
}

impl CardStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Resolved => "resolved",
            Self::Dismissed => "dismissed",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "open" => Ok(Self::Open),
            "resolved" => Ok(Self::Resolved),
            "dismissed" => Ok(Self::Dismissed),
            other => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown card status: '{other}'"),
                "Use one of: open, resolved, dismissed.",
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardActionStyle {
    Primary,
    #[default]
    Subtle,
    Ghost,
    Danger,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardAction {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub style: CardActionStyle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_file_path: Option<String>,
    #[serde(default)]
    pub dismiss: bool,
}

impl CardAction {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        let open_file_path = match self
            .open_file_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(p) => Some(validate_shared_rel_path(p)?),
            None => None,
        };
        Ok(Self {
            id: validate_slug_id("action.id", &self.id, 64)?,
            label: sanitize_user_text("action.label", &self.label, 48)?,
            style: self.style,
            reply_text: opt_text("action.reply_text", self.reply_text.as_deref(), 1024)?,
            open_file_path,
            dismiss: self.dismiss,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardBarItem {
    pub label: String,
    pub value_label: String,
    pub pct: u8,
    #[serde(default)]
    pub tone: ProgressTone,
}

impl CardBarItem {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            label: sanitize_user_text("comparison.item.label", &self.label, 80)?,
            value_label: sanitize_user_text("comparison.item.value_label", &self.value_label, 48)?,
            pct: self.pct.min(100),
            tone: self.tone,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardComparison {
    pub items: Vec<CardBarItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight_caption: Option<String>,
}

impl CardComparison {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        if self.items.is_empty() || self.items.len() > MAX_CARD_COMPARISON_ITEMS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!(
                    "Card comparison needs 1..={MAX_CARD_COMPARISON_ITEMS} items (got {}).",
                    self.items.len()
                ),
                "Include 1 to 4 comparison bars.",
            ));
        }
        Ok(Self {
            items: self
                .items
                .iter()
                .map(CardBarItem::validate)
                .collect::<Result<Vec<_>, _>>()?,
            highlight_value: opt_text(
                "comparison.highlight_value",
                self.highlight_value.as_deref(),
                32,
            )?,
            highlight_caption: opt_text(
                "comparison.highlight_caption",
                self.highlight_caption.as_deref(),
                160,
            )?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaFrameSide {
    pub path: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat: Option<String>,
    #[serde(default)]
    pub stat_tone: ProgressTone,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
}

impl MediaFrameSide {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            path: validate_shared_rel_path(&self.path)?,
            title: sanitize_user_text("frame.title", &self.title, 80)?,
            subtitle: opt_text("frame.subtitle", self.subtitle.as_deref(), 80)?,
            stat: opt_text("frame.stat", self.stat.as_deref(), 48)?,
            stat_tone: self.stat_tone,
            badge: opt_text("frame.badge", self.badge.as_deref(), 48)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaFrameSet {
    pub label: String,
    pub left: MediaFrameSide,
    pub right: MediaFrameSide,
}

impl MediaFrameSet {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            label: sanitize_user_text("frame_set.label", &self.label, 24)?,
            left: self.left.validate()?,
            right: self.right.validate()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AbOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<String>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flag_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flag_reply_text: Option<String>,
}

impl AbOption {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            id: validate_slug_id("option.id", &self.id, 64)?,
            label: sanitize_user_text("option.label", &self.label, 48)?,
            meta: opt_text("option.meta", self.meta.as_deref(), 64)?,
            body: sanitize_user_text("option.body", &self.body, 2000)?,
            pick_label: opt_text("option.pick_label", self.pick_label.as_deref(), 48)?,
            flag_label: opt_text("option.flag_label", self.flag_label.as_deref(), 48)?,
            flag_reply_text: opt_text(
                "option.flag_reply_text",
                self.flag_reply_text.as_deref(),
                512,
            )?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardResponseRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option_id: Option<String>,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub actor_id: String,
    pub responded_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatCardPayload {
    #[serde(default)]
    pub tone: ProgressTone,
    #[serde(default)]
    pub compact: bool,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison: Option<CardComparison>,
    #[serde(default)]
    pub frames: Vec<MediaFrameSet>,
    #[serde(default)]
    pub options: Vec<AbOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub technical_details: Option<String>,
    #[serde(default)]
    pub actions: Vec<CardAction>,
}

impl ChatCardPayload {
    pub fn validate(&self, kind: CardKind) -> Result<Self, CaptainError> {
        if self.actions.len() > MAX_CARD_ACTIONS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_CARD_ACTIONS} actions are allowed per card."),
                "Keep card actions to 6 or fewer.",
            ));
        }
        if self.frames.len() > MAX_CARD_FRAME_SETS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_CARD_FRAME_SETS} media frame timestamps are allowed."),
                "Keep frame timestamps to 8 or fewer.",
            ));
        }
        if self.options.len() > MAX_CARD_AB_OPTIONS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_CARD_AB_OPTIONS} A/B options are allowed per card."),
                "Provide 2 to 4 options for an A/B pick card.",
            ));
        }
        if kind == CardKind::MediaCompare && self.frames.is_empty() {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "media_compare card requires at least 1 frame set.",
                "Include at least one {label, left, right} frame pair.",
            ));
        }
        if kind == CardKind::AbPick && self.options.len() < 2 {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "ab_pick card requires at least 2 options.",
                "Provide 2 to 4 side-by-side options to compare.",
            ));
        }
        Ok(Self {
            tone: self.tone,
            compact: self.compact,
            title: sanitize_user_text("card.title", &self.title, 180)?,
            summary: opt_text("card.summary", self.summary.as_deref(), 600)?,
            badge_label: opt_text("card.badge_label", self.badge_label.as_deref(), 48)?,
            comparison: self
                .comparison
                .as_ref()
                .map(CardComparison::validate)
                .transpose()?,
            frames: self
                .frames
                .iter()
                .map(MediaFrameSet::validate)
                .collect::<Result<Vec<_>, _>>()?,
            options: self
                .options
                .iter()
                .map(AbOption::validate)
                .collect::<Result<Vec<_>, _>>()?,
            technical_details: opt_text(
                "card.technical_details",
                self.technical_details.as_deref(),
                MAX_CARD_DETAILS_BYTES,
            )?,
            actions: self
                .actions
                .iter()
                .map(CardAction::validate)
                .collect::<Result<Vec<_>, _>>()?,
        })
    }

    #[must_use]
    pub fn fallback_message_body(&self) -> String {
        match &self.summary {
            Some(s) if !s.is_empty() => format!("{} — {}", self.title, s),
            _ => self.title.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatCard {
    pub id: CardId,
    pub workspace_id: WorkspaceId,
    pub mission_id: MissionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_worker_id: Option<WorkerId>,
    pub message_id: String,
    pub kind: CardKind,
    pub status: CardStatus,
    #[serde(flatten)]
    pub payload: ChatCardPayload,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<CardResponseRecord>,
    pub created_by: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostChatCardRequest {
    #[serde(default)]
    pub room_worker_id: Option<WorkerId>,
    pub kind: CardKind,
    #[serde(flatten)]
    pub payload: ChatCardPayload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateChatCardRequest {
    #[serde(default)]
    pub status: Option<CardStatus>,
    #[serde(default)]
    pub payload: Option<ChatCardPayload>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RespondChatCardRequest {
    #[serde(default)]
    pub action_id: Option<String>,
    #[serde(default)]
    pub option_id: Option<String>,
    #[serde(default)]
    pub flagged: bool,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub silent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListChatCardsResponse {
    pub cards: Vec<ChatCard>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RespondChatCardResponse {
    pub card: ChatCard,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_message: Option<ChatMessage>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_learnings_and_routing_responses_still_deserialize() -> Result<(), serde_json::Error> {
        let old = serde_json::json!({
            "id": "cache", "title": "Cache results", "impact_label": "-50 ms",
            "bar_pct": 50, "verdict": "proven", "details": "Repeated requests were faster."
        });
        let learning: ProgressLearning = serde_json::from_value(old.clone())?;
        assert_eq!(serde_json::to_value(learning)?, old);
        let routing: MissionRoleRoutingResponse = serde_json::from_value(serde_json::json!({
            "mission_id": "m-old", "config": {}, "updated_at": null, "updated_by": null
        }))?;
        assert_eq!(routing.source, RoleRoutingSource::Global);
        assert!(!routing.has_override);
        Ok(())
    }

    #[test]
    fn learnings_validate_attribution_reports_and_benchmark_links()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut learning: ProgressLearning = serde_json::from_value(serde_json::json!({
            "id": "cache", "title": "Cache results", "impact_label": "-50 ms",
            "idea_id": "memoize", "finding_ids": ["repeat"], "found_by": " Erin ",
            "found_by_role": "researcher", "file_path": "./reports/run-1.md",
            "benchmark_ids": ["latency.p95", "latency_p99"]
        }))?;
        let clean = learning.validate()?;
        assert_eq!(clean.file_path.as_deref(), Some("reports/run-1.md"));
        assert_eq!(clean.found_by.as_deref(), Some("Erin"));
        assert_eq!(clean.found_by_role, Some(WorkerRole::Researcher));
        assert_eq!(clean.benchmark_ids, ["latency.p95", "latency_p99"]);
        assert_eq!(clean.idea_id.as_deref(), Some("memoize"));
        assert_eq!(clean.finding_ids, ["repeat"]);
        for path in [
            "/absolute",
            "file/../other",
            "C:/drive",
            "file\\other",
            "dir//file",
        ] {
            learning.file_path = Some(path.to_string());
            assert!(learning.validate().is_err(), "{path}");
        }
        learning.file_path = Some("a".repeat(241));
        assert!(learning.validate().is_err());
        learning.file_path = Some("a".repeat(240));
        learning.found_by = Some("É".repeat(121));
        assert!(learning.validate().is_err());
        learning.found_by = Some("É".repeat(120));
        learning.benchmark_ids = (0..8).map(|i| format!("test-{i}")).collect();
        assert!(learning.validate().is_ok());
        learning.benchmark_ids.push("ninth".into());
        assert!(learning.validate().is_err());
        learning.benchmark_ids = vec!["invalid id".into()];
        assert!(learning.validate().is_err());
        Ok(())
    }

    #[test]
    fn brief_accepts_2400_characters() -> Result<(), serde_json::Error> {
        let mut brief: ProgressBrief = serde_json::from_value(serde_json::json!({
            "version": "v1", "summary": "é".repeat(2400)
        }))?;
        assert_eq!(brief.validate().as_ref(), Ok(&brief));
        brief.summary.push('x');
        assert!(brief.validate().is_err());
        Ok(())
    }

    #[test]
    fn vault_path_containment_blocks_sibling_prefix() {
        assert!(is_path_inside_vault("holdout_vault", "holdout_vault"));
        assert!(is_path_inside_vault(
            "holdout_vault/labels.jsonl",
            "holdout_vault"
        ));
        assert!(is_path_inside_vault(
            "study/holdout_vault/a/b.json",
            "study/holdout_vault/"
        ));
        assert!(!is_path_inside_vault(
            "holdout_vault_public/readme.md",
            "holdout_vault"
        ));
        assert!(!is_path_inside_vault(
            "study/discovery.jsonl",
            "study/holdout_vault"
        ));
    }

    #[test]
    fn progress_payload_validates_slots_and_vault_paths() {
        let valid = MissionProgressPayload {
            title: Some("Memory Layer".into()),
            our_label: Some("Remnant".into()),
            sparkline: Some(SparklineConfig {
                kind: SparklineKind::Line,
                values: vec![48.0, 54.0, 61.0],
                filled: 0,
                total: 0,
            }),
            slots: vec![BannerSlot {
                label: "Leaderboard".into(),
                value: "#1 of 7".into(),
                delta: Some("61% (+13%)".into()),
                tone: ProgressTone::Ok,
                locked: false,
            }],
            chart: None,
            benchmark_groups: Vec::new(),
            benchmarks: Vec::new(),
            lineage: Vec::new(),
            ideas: Vec::new(),
            gaps: Vec::new(),
            learnings: Vec::new(),
            brief: None,
            research: None,
            role_profiles: Vec::new(),
            splits: vec![ProgressSplit {
                id: "holdout".into(),
                step: 3,
                title: "Final exam".into(),
                subtitle: "79 unseen pairs".into(),
                status_label: "Sealed".into(),
                tone: ProgressTone::Warn,
                sealed: true,
                vault_path: Some("study/holdout_vault/".into()),
                checksum: None,
            }],
        };
        let mut clean = valid.validate().expect("valid payload");
        assert_eq!(
            clean.splits[0].vault_path.as_deref(),
            Some("study/holdout_vault")
        );
        for path in ["study/holdout_vault/report.md", "study/public.md"] {
            clean.learnings.push(
                serde_json::from_value(serde_json::json!({
                    "id": "study", "title": "Review", "impact_label": "tbd", "file_path": path
                }))
                .expect("learning"),
            );
        }
        clean.redact_for_worker();
        assert!(clean.learnings[0].file_path.is_none());
        assert_eq!(
            clean.learnings[1].file_path.as_deref(),
            Some("study/public.md")
        );

        let mut bad = valid;
        bad.splits[0].vault_path = Some("../outside".into());
        assert_eq!(bad.validate().unwrap_err().code, ErrorCode::WorktreeEscape);
    }

    #[test]
    fn ab_pick_requires_two_options() {
        let payload = ChatCardPayload {
            tone: ProgressTone::Accent,
            compact: false,
            title: "Pick one".into(),
            summary: None,
            badge_label: None,
            comparison: None,
            frames: Vec::new(),
            options: vec![AbOption {
                id: "a".into(),
                label: "Option A".into(),
                meta: None,
                body: "hello".into(),
                pick_label: None,
                flag_label: None,
                flag_reply_text: None,
            }],
            technical_details: None,
            actions: Vec::new(),
        };
        assert_eq!(
            payload.validate(CardKind::AbPick).unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }

    #[test]
    fn allow_any_free_models_matches_free_endpoints_without_explicit_allowlist() {
        let routing = RoleRouting {
            role: WorkerRole::Scout,
            strategy: RoleStrategy::Cheapest,
            entries: vec![RoleEntry {
                id: "s-free".into(),
                selector: ModelSelector::Match {
                    providers: Vec::new(),
                    max_cost: Some(CostTier::Free),
                },
                effort: ReasoningEffort::Low,
            }],
            avoid_author_provider: false,
        };
        let available = vec![
            RoleCandidateModel {
                provider: ProviderPlan::Claude,
                model: "claude-opus-4-6".into(),
                headroom_pct: 90,
                supported_efforts: vec![ReasoningEffort::Low, ReasoningEffort::High],
            },
            RoleCandidateModel {
                provider: ProviderPlan::OpenRouter,
                model: "qwen/qwen3-coder:free".into(),
                headroom_pct: 95,
                supported_efforts: vec![ReasoningEffort::Low, ReasoningEffort::Medium],
            },
        ];

        // With allow_any_free_models=false and empty allowlist, fails closed
        assert!(resolve_role_routing(&routing, &[], false, &available, &[], None).is_err());

        // With allow_any_free_models=true, automatically picks the :free endpoint
        let picked = resolve_role_routing(&routing, &[], true, &available, &[], None)
            .expect("resolve with allow_any_free_models")
            .expect("decision");
        assert_eq!(picked.provider, ProviderPlan::OpenRouter);
        assert_eq!(picked.model, "qwen/qwen3-coder:free");
        assert_eq!(picked.reasoning_effort, ReasoningEffort::Low);
    }

    #[test]
    fn role_routing_rejects_oversized_role_list() {
        let too_many = (0..=MAX_ROLE_PROFILE_OVERRIDES)
            .map(|_| RoleRouting {
                role: WorkerRole::Scout,
                strategy: RoleStrategy::Cheapest,
                entries: Vec::new(),
                avoid_author_provider: false,
            })
            .collect();
        let cfg = RoleRoutingConfig {
            roles: too_many,
            allow_any_free_models: false,
            approved_free_models: Vec::new(),
        };
        assert_eq!(cfg.validate().unwrap_err().code, ErrorCode::InvalidInput);
    }
}
