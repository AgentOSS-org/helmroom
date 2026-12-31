use std::fmt;

use serde::{Deserialize, Serialize};

use crate::clock::Timestamp;
use crate::error::{CaptainError, ErrorCode};
use crate::provider::{ProviderPlan, ReasoningEffort};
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
pub const MAX_PROGRESS_LEARNINGS: usize = 64;
pub const MAX_PROGRESS_SPLITS: usize = 16;
pub const MAX_BRIEF_COMPONENTS: usize = 24;
pub const MAX_BRIEF_SPECS: usize = 16;
pub const MAX_BRIEF_GAPS: usize = 12;
pub const MAX_RESEARCH_STATS: usize = 8;
pub const MAX_RESEARCH_SOURCES: usize = 16;
pub const MAX_RESEARCH_FINDINGS: usize = 48;
pub const MAX_ROLE_PROFILE_OVERRIDES: usize = 8;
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
                let mut clean = Vec::with_capacity(self.values.len());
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
}

impl BenchmarkObservation {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            label: sanitize_user_text("benchmark.point.label", &self.label, 48)?,
            value: validate_finite("benchmark.point.value", self.value)?,
            projected: self.projected,
            note: opt_text("benchmark.point.note", self.note.as_deref(), 160)?,
            rev: opt_text("benchmark.point.rev", self.rev.as_deref(), 48)?,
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
            details: opt_text("idea.details", self.details.as_deref(), 4096)?,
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
    pub bar_pct: u8,
    #[serde(default)]
    pub verdict: LearningVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

impl ProgressLearning {
    pub fn validate(&self) -> Result<Self, CaptainError> {
        Ok(Self {
            id: validate_slug_id("learning.id", &self.id, 64)?,
            title: sanitize_user_text("learning.title", &self.title, 160)?,
            impact_label: sanitize_user_text("learning.impact_label", &self.impact_label, 64)?,
            bar_pct: self.bar_pct.min(100),
            verdict: self.verdict,
            details: opt_text("learning.details", self.details.as_deref(), 4096)?,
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
            summary: sanitize_user_text("brief.summary", &self.summary, 640)?,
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
        let mut clean_role_profiles = Vec::with_capacity(self.role_profiles.len());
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
        let clean = valid.validate().expect("valid payload");
        assert_eq!(
            clean.splits[0].vault_path.as_deref(),
            Some("study/holdout_vault")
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
}
