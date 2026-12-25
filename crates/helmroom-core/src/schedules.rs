use chrono::{Datelike, FixedOffset, NaiveDate, TimeZone, Timelike};
use serde::{Deserialize, Deserializer, Serialize};

use crate::clock::Timestamp;
use crate::error::{CaptainError, ErrorCode};
use crate::security::{MAX_MESSAGE_BODY_BYTES, sanitize_user_text};
use crate::types::{MissionId, WorkerId, WorkspaceId};

pub const MIN_INTERVAL_SECS: i64 = 60;
pub const MAX_INTERVAL_SECS: i64 = 366 * 86_400;
pub const MIN_TZ_OFFSET_MINS: i32 = -720;
pub const MAX_TZ_OFFSET_MINS: i32 = 840;
pub const MAX_ACTIVE_SCHEDULES_PER_MISSION: usize = 50;
pub const DEFAULT_PREVIEW_COUNT: usize = 5;
pub const MAX_PREVIEW_COUNT: usize = 20;

fn validate_schedule_slug(label: &str, raw: &str) -> Result<String, CaptainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("{label} must be 1..=64 characters"),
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
pub struct ScheduleId(String);

impl ScheduleId {
    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        validate_schedule_slug("schedule_id", raw).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ScheduleRunId(String);

impl ScheduleRunId {
    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        validate_schedule_slug("schedule_run_id", raw).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleKind {
    Interval,
    Cron,
    Once,
}

impl ScheduleKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Interval => "interval",
            Self::Cron => "cron",
            Self::Once => "once",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "interval" => Ok(Self::Interval),
            "cron" => Ok(Self::Cron),
            "once" => Ok(Self::Once),
            _ => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown schedule kind: {raw}"),
                "Use one of: interval, cron, once.",
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlapPolicy {
    #[default]
    SkipIfBusy,
    Queue,
}

impl OverlapPolicy {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SkipIfBusy => "skip_if_busy",
            Self::Queue => "queue",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "skip_if_busy" | "skip" => Ok(Self::SkipIfBusy),
            "queue" => Ok(Self::Queue),
            _ => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown overlap policy: {raw}"),
                "Use one of: skip_if_busy (or skip), queue.",
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleStatus {
    Active,
    Paused,
    Completed,
}

impl ScheduleStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Completed => "completed",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "active" => Ok(Self::Active),
            "paused" => Ok(Self::Paused),
            "completed" => Ok(Self::Completed),
            _ => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown schedule status: {raw}"),
                "Use one of: active, paused, completed.",
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleRunOutcome {
    Dispatched,
    SkippedBusy,
    Failed,
    Manual,
}

impl ScheduleRunOutcome {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dispatched => "dispatched",
            Self::SkippedBusy => "skipped_busy",
            Self::Failed => "failed",
            Self::Manual => "manual",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dispatched" => Ok(Self::Dispatched),
            "skipped_busy" => Ok(Self::SkippedBusy),
            "failed" => Ok(Self::Failed),
            "manual" => Ok(Self::Manual),
            _ => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown schedule run outcome: {raw}"),
                "Use one of: dispatched, skipped_busy, failed, manual.",
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledPrompt {
    pub id: ScheduleId,
    pub workspace_id: WorkspaceId,
    pub mission_id: MissionId,
    pub worker_id: Option<WorkerId>,
    pub name: String,
    pub prompt: String,
    pub kind: ScheduleKind,
    pub interval_secs: Option<i64>,
    pub cron_expr: Option<String>,
    pub tz_offset_mins: i32,
    pub tz_label: String,
    pub run_at: Option<Timestamp>,
    pub overlap_policy: OverlapPolicy,
    pub status: ScheduleStatus,
    pub next_run_at: Option<Timestamp>,
    pub last_run_at: Option<Timestamp>,
    pub last_run_status: Option<ScheduleRunOutcome>,
    pub last_error: String,
    pub run_count: u64,
    pub created_by: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleRun {
    pub id: ScheduleRunId,
    pub workspace_id: WorkspaceId,
    pub schedule_id: ScheduleId,
    pub scheduled_for: Timestamp,
    pub fired_at: Timestamp,
    pub outcome: ScheduleRunOutcome,
    pub detail: String,
    pub chat_message_id: Option<String>,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateScheduleRequest {
    pub mission_id: MissionId,
    #[serde(default)]
    pub worker_id: Option<WorkerId>,
    pub name: String,
    pub prompt: String,
    pub kind: ScheduleKind,
    #[serde(default)]
    pub interval_secs: Option<i64>,
    #[serde(default)]
    pub cron_expr: Option<String>,
    #[serde(default)]
    pub tz_offset_mins: Option<i32>,
    #[serde(default)]
    pub tz_label: Option<String>,
    #[serde(default)]
    pub run_at: Option<Timestamp>,
    #[serde(default)]
    pub overlap_policy: Option<OverlapPolicy>,
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateScheduleRequest {
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub worker_id: Option<Option<WorkerId>>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub kind: Option<ScheduleKind>,
    #[serde(default)]
    pub interval_secs: Option<i64>,
    #[serde(default)]
    pub cron_expr: Option<String>,
    #[serde(default)]
    pub tz_offset_mins: Option<i32>,
    #[serde(default)]
    pub tz_label: Option<String>,
    #[serde(default)]
    pub run_at: Option<Timestamp>,
    #[serde(default)]
    pub overlap_policy: Option<OverlapPolicy>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleWithPreviewResponse {
    pub schedule: ScheduledPrompt,
    pub next_runs: Vec<Timestamp>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListSchedulesResponse {
    pub schedules: Vec<ScheduledPrompt>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListScheduleRunsResponse {
    pub runs: Vec<ScheduleRun>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreviewScheduleRequest {
    pub kind: ScheduleKind,
    #[serde(default)]
    pub interval_secs: Option<i64>,
    #[serde(default)]
    pub cron_expr: Option<String>,
    #[serde(default)]
    pub tz_offset_mins: Option<i32>,
    #[serde(default)]
    pub tz_label: Option<String>,
    #[serde(default)]
    pub run_at: Option<Timestamp>,
    #[serde(default)]
    pub count: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreviewScheduleResponse {
    pub valid: bool,
    pub summary: String,
    pub next_runs: Vec<Timestamp>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunNowScheduleResponse {
    pub schedule: ScheduledPrompt,
    pub run: ScheduleRun,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CronField {
    mask: u64,
    restricted: bool,
}

impl CronField {
    const fn contains(self, val: u32) -> bool {
        val < 64 && (self.mask & (1u64 << val)) != 0
    }

    fn next_at_or_after(self, start: u32, max: u32) -> Option<u32> {
        (start..=max).find(|&v| self.contains(v))
    }

    fn first(self, min: u32, max: u32) -> Option<u32> {
        self.next_at_or_after(min, max)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CronSchedule {
    minute: CronField,
    hour: CronField,
    dom: CronField,
    month: CronField,
    dow: CronField,
}

impl CronSchedule {
    pub fn parse(expr: &str) -> Result<Self, CaptainError> {
        let parts: Vec<&str> = expr.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!(
                    "Cron expression must have exactly 5 whitespace-separated fields (got {}).",
                    parts.len()
                ),
                "Use standard 5-field cron: 'minute hour dom month dow' (for example '0 9 * * 1-5').",
            ));
        }

        let minute = parse_cron_field(parts[0], 0, 59, false, "minute")?;
        let hour = parse_cron_field(parts[1], 0, 23, false, "hour")?;
        let dom = parse_cron_field(parts[2], 1, 31, false, "day-of-month")?;
        let month = parse_cron_field(parts[3], 1, 12, false, "month")?;
        let dow = parse_cron_field(parts[4], 0, 7, true, "day-of-week")?;

        // why: reject impossible calendar combinations like Feb 31 when day-of-week is unrestricted
        if !dow.restricted && !has_possible_calendar_date(month, dom) {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Cron expression '{expr}' never matches a real calendar date."),
                "Check day-of-month against the selected months (for example February only has 28 or 29 days).",
            ));
        }

        Ok(Self {
            minute,
            hour,
            dom,
            month,
            dow,
        })
    }

    pub fn next_fire_after(
        &self,
        tz_offset_mins: i32,
        after_unix: i64,
    ) -> Result<i64, CaptainError> {
        let offset = validate_tz_offset(tz_offset_mins)?;
        let start_minute_secs = after_unix
            .div_euclid(60)
            .checked_add(1)
            .and_then(|m| m.checked_mul(60))
            .ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Timestamp overflow computing next cron fire time.",
                    "Use a valid Unix timestamp.",
                )
            })?;

        let start_dt = offset
            .timestamp_opt(start_minute_secs, 0)
            .single()
            .ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Timestamp out of supported range for cron calculation.",
                    "Use a timestamp within standard calendar bounds.",
                )
            })?;

        // why: within a day of the first or last instant chrono can hold, the offset pushes local time out of range and `date_naive` would panic
        let start_local = start_dt
            .naive_utc()
            .checked_add_offset(offset)
            .ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Timestamp out of supported range for cron calculation.",
                    "Use a timestamp within standard calendar bounds.",
                )
            })?;
        let max_year = start_local.year().saturating_add(8);
        let mut date = start_local.date();
        let mut hour = start_local.hour();
        let mut minute = start_local.minute();

        let first_hour = self.hour.first(0, 23).ok_or_else(|| {
            CaptainError::new(
                ErrorCode::InvalidInput,
                "Cron hour field has no matching values.",
                "Provide a valid hour expression (0-23).",
            )
        })?;
        let first_minute = self.minute.first(0, 59).ok_or_else(|| {
            CaptainError::new(
                ErrorCode::InvalidInput,
                "Cron minute field has no matching values.",
                "Provide a valid minute expression (0-59).",
            )
        })?;

        for _ in 0..4096 {
            if date.year() > max_year {
                break;
            }

            if !self.month.contains(date.month()) {
                if let Some(next_month) = self.month.next_at_or_after(date.month() + 1, 12) {
                    date =
                        NaiveDate::from_ymd_opt(date.year(), next_month, 1).ok_or_else(|| {
                            CaptainError::new(
                                ErrorCode::InvalidInput,
                                "Calendar overflow advancing cron month.",
                                "Verify cron expression fields.",
                            )
                        })?;
                } else {
                    let first_month = self.month.first(1, 12).ok_or_else(|| {
                        CaptainError::new(
                            ErrorCode::InvalidInput,
                            "Cron month field has no matching values.",
                            "Provide a valid month expression (1-12).",
                        )
                    })?;
                    date = NaiveDate::from_ymd_opt(date.year() + 1, first_month, 1).ok_or_else(
                        || {
                            CaptainError::new(
                                ErrorCode::InvalidInput,
                                "Calendar overflow advancing cron year.",
                                "Verify cron expression fields.",
                            )
                        },
                    )?;
                }
                hour = first_hour;
                minute = first_minute;
                continue;
            }

            let dom_ok = self.dom.contains(date.day());
            let dow_num = date.weekday().num_days_from_sunday();
            let dow_ok = self.dow.contains(dow_num);
            // why: POSIX cron applies OR semantics when both DOM and DOW are explicitly restricted
            let day_ok = match (self.dom.restricted, self.dow.restricted) {
                (true, true) => dom_ok || dow_ok,
                (true, false) => dom_ok,
                (false, true) => dow_ok,
                (false, false) => true,
            };
            if !day_ok {
                date = date.succ_opt().ok_or_else(|| {
                    CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Calendar overflow advancing cron day.",
                        "Verify cron expression fields.",
                    )
                })?;
                hour = first_hour;
                minute = first_minute;
                continue;
            }

            if !self.hour.contains(hour) {
                if let Some(next_h) = self.hour.next_at_or_after(hour + 1, 23) {
                    hour = next_h;
                    minute = first_minute;
                } else {
                    date = date.succ_opt().ok_or_else(|| {
                        CaptainError::new(
                            ErrorCode::InvalidInput,
                            "Calendar overflow advancing cron hour.",
                            "Verify cron expression fields.",
                        )
                    })?;
                    hour = first_hour;
                    minute = first_minute;
                }
                continue;
            }

            if !self.minute.contains(minute) {
                if let Some(next_m) = self.minute.next_at_or_after(minute + 1, 59) {
                    minute = next_m;
                } else if let Some(next_h) = self.hour.next_at_or_after(hour + 1, 23) {
                    hour = next_h;
                    minute = first_minute;
                } else {
                    date = date.succ_opt().ok_or_else(|| {
                        CaptainError::new(
                            ErrorCode::InvalidInput,
                            "Calendar overflow advancing cron minute.",
                            "Verify cron expression fields.",
                        )
                    })?;
                    hour = first_hour;
                    minute = first_minute;
                }
                continue;
            }

            let Some(naive_dt) = date.and_hms_opt(hour, minute, 0) else {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Failed constructing matching cron timestamp.",
                    "Verify cron expression fields.",
                ));
            };
            let local_dt = offset
                .from_local_datetime(&naive_dt)
                .single()
                .ok_or_else(|| {
                    CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Failed resolving fixed-offset timestamp.",
                        "Verify timezone offset.",
                    )
                })?;
            return Ok(local_dt.timestamp());
        }

        Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Cron expression has no valid fire time within the next 8 years.",
            "Check day-of-month, month, and day-of-week constraints.",
        ))
    }
}

fn max_days_in_month_leap(month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 29,
        _ => 0,
    }
}

fn has_possible_calendar_date(month: CronField, dom: CronField) -> bool {
    for m in 1..=12 {
        if !month.contains(m) {
            continue;
        }
        let max_d = max_days_in_month_leap(m);
        for d in 1..=max_d {
            if dom.contains(d) {
                return true;
            }
        }
    }
    false
}

fn parse_cron_num(raw: &str, min: u32, max: u32, field_name: &str) -> Result<u32, CaptainError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid number '{raw}' in cron {field_name} field."),
            format!("Use digits in {min}..={max} for the {field_name} field."),
        ));
    }
    let val: u32 = raw.parse().map_err(|_| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid number '{raw}' in cron {field_name} field."),
            format!("Use digits in {min}..={max} for the {field_name} field."),
        )
    })?;
    if val < min || val > max {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Value {val} out of range ({min}..={max}) in cron {field_name} field."),
            format!("Use values between {min} and {max} for the {field_name} field."),
        ));
    }
    Ok(val)
}

fn parse_cron_field(
    raw: &str,
    min: u32,
    max: u32,
    is_dow: bool,
    field_name: &str,
) -> Result<CronField, CaptainError> {
    if raw.is_empty() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Empty cron {field_name} field."),
            "Provide all 5 cron fields.",
        ));
    }

    let restricted = raw != "*";
    let mut mask = 0u64;

    for segment in raw.split(',') {
        if segment.is_empty() {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Empty list item in cron {field_name} field '{raw}'."),
                "Remove leading, trailing, or consecutive commas.",
            ));
        }

        let (range_part, step) = if let Some((lhs, rhs)) = segment.split_once('/') {
            if rhs.contains('/') {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!(
                        "Multiple '/' step operators in cron {field_name} segment '{segment}'."
                    ),
                    "Use at most one '/step' per list item (for example '*/15' or '0-30/5').",
                ));
            }
            let step_max = max.saturating_sub(min).saturating_add(1);
            let step_val = parse_cron_num(rhs, 1, step_max, field_name)?;
            (lhs, step_val)
        } else {
            (segment, 1)
        };

        let (start, end) = if range_part == "*" {
            let eff_max = if is_dow { 6 } else { max };
            (min, eff_max)
        } else if let Some((a, b)) = range_part.split_once('-') {
            if b.contains('-') {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("Invalid range '{range_part}' in cron {field_name} field."),
                    "Use a single 'start-end' range.",
                ));
            }
            let s = parse_cron_num(a, min, max, field_name)?;
            let e = parse_cron_num(b, min, max, field_name)?;
            if s > e {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!(
                        "Range start {s} exceeds end {e} in cron {field_name} field '{range_part}'."
                    ),
                    "Ensure range start is less than or equal to range end.",
                ));
            }
            (s, e)
        } else {
            let single = parse_cron_num(range_part, min, max, field_name)?;
            if segment.contains('/') {
                let eff_max = if is_dow && single <= 6 { 6 } else { max };
                (single, eff_max)
            } else {
                (single, single)
            }
        };

        let mut v = start;
        while v <= end {
            let bit = if is_dow && v == 7 { 0 } else { v };
            mask |= 1u64 << bit;
            match v.checked_add(step) {
                Some(next) => v = next,
                None => break,
            }
        }
    }

    if mask == 0 {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Cron {field_name} field '{raw}' matched no values."),
            "Check cron syntax.",
        ));
    }

    Ok(CronField { mask, restricted })
}

pub fn validate_tz_offset(tz_offset_mins: i32) -> Result<FixedOffset, CaptainError> {
    if !(MIN_TZ_OFFSET_MINS..=MAX_TZ_OFFSET_MINS).contains(&tz_offset_mins) {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!(
                "Timezone offset {tz_offset_mins} minutes is out of range ({MIN_TZ_OFFSET_MINS}..={MAX_TZ_OFFSET_MINS})."
            ),
            "Pass a UTC offset in minutes between -720 (UTC-12:00) and +840 (UTC+14:00).",
        ));
    }
    FixedOffset::east_opt(tz_offset_mins.saturating_mul(60)).ok_or_else(|| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid timezone offset {tz_offset_mins} minutes."),
            "Pass a valid UTC offset in minutes.",
        )
    })
}

#[must_use]
pub fn format_tz_offset_label(tz_offset_mins: i32) -> String {
    if tz_offset_mins == 0 {
        return "UTC".to_string();
    }
    let sign = if tz_offset_mins < 0 { '-' } else { '+' };
    let abs = tz_offset_mins.unsigned_abs();
    let hours = abs / 60;
    let mins = abs % 60;
    format!("UTC{sign}{hours:02}:{mins:02}")
}

pub fn next_cron_fire_after(
    expr: &str,
    tz_offset_mins: i32,
    after_unix: i64,
) -> Result<i64, CaptainError> {
    let parsed = CronSchedule::parse(expr)?;
    parsed.next_fire_after(tz_offset_mins, after_unix)
}

#[allow(clippy::too_many_arguments)]
pub fn next_fire_for_spec(
    kind: ScheduleKind,
    interval_secs: Option<i64>,
    cron_expr: Option<&str>,
    tz_offset_mins: i32,
    run_at: Option<Timestamp>,
    after_unix: i64,
    min_interval_secs: i64,
) -> Result<Option<i64>, CaptainError> {
    validate_tz_offset(tz_offset_mins)?;
    match kind {
        ScheduleKind::Interval => {
            let secs = interval_secs.ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Interval schedule requires interval_secs.",
                    format!("Specify an interval of at least {min_interval_secs} seconds."),
                )
            })?;
            if secs < min_interval_secs || secs > MAX_INTERVAL_SECS {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!(
                        "interval_secs ({secs}) must be between {min_interval_secs} and {MAX_INTERVAL_SECS}."
                    ),
                    format!(
                        "Use an interval of at least {min_interval_secs} seconds (for example 15m or 900s)."
                    ),
                ));
            }
            let next = after_unix.checked_add(secs).ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Interval timestamp overflow.",
                    "Use a smaller interval.",
                )
            })?;
            Ok(Some(next))
        }
        ScheduleKind::Cron => {
            let raw_expr = cron_expr
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Cron schedule requires a 5-field cron_expr.",
                        "Provide a 5-field cron expression such as '0 9 * * 1-5'.",
                    )
                })?;
            let next = next_cron_fire_after(raw_expr, tz_offset_mins, after_unix)?;
            Ok(Some(next))
        }
        ScheduleKind::Once => {
            let ts = run_at.ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::InvalidInput,
                    "One-shot schedule requires run_at.",
                    "Provide a future Unix timestamp or RFC3339 datetime.",
                )
            })?;
            if ts.unix_secs() > after_unix {
                Ok(Some(ts.unix_secs()))
            } else {
                Ok(None)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedScheduleSpec {
    pub name: String,
    pub prompt: String,
    pub kind: ScheduleKind,
    pub interval_secs: Option<i64>,
    pub cron_expr: Option<String>,
    pub tz_offset_mins: i32,
    pub tz_label: String,
    pub run_at: Option<Timestamp>,
    pub overlap_policy: OverlapPolicy,
    pub next_run_at: Option<Timestamp>,
}

#[allow(clippy::too_many_arguments)]
pub fn validate_schedule_spec(
    name: &str,
    prompt: &str,
    kind: ScheduleKind,
    interval_secs: Option<i64>,
    cron_expr: Option<&str>,
    tz_offset_mins: Option<i32>,
    tz_label: Option<&str>,
    run_at: Option<Timestamp>,
    overlap_policy: Option<OverlapPolicy>,
    now_unix: i64,
    require_future_once: bool,
    min_interval_secs: i64,
) -> Result<ValidatedScheduleSpec, CaptainError> {
    let clean_name = sanitize_user_text("name", name, 120)?;
    let clean_prompt = sanitize_user_text("prompt", prompt, MAX_MESSAGE_BODY_BYTES)?;
    let tz_mins = tz_offset_mins.unwrap_or(0);
    validate_tz_offset(tz_mins)?;
    let clean_tz_label = match tz_label.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => sanitize_user_text("tz_label", raw, 64)?,
        None => format_tz_offset_label(tz_mins),
    };
    let policy = overlap_policy.unwrap_or_default();

    let (norm_interval, norm_cron, norm_run_at) = match kind {
        ScheduleKind::Interval => (interval_secs, None, None),
        ScheduleKind::Cron => {
            let trimmed = cron_expr
                .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|s| !s.is_empty());
            (None, trimmed, None)
        }
        ScheduleKind::Once => (None, None, run_at),
    };

    let next_unix = next_fire_for_spec(
        kind,
        norm_interval,
        norm_cron.as_deref(),
        tz_mins,
        norm_run_at,
        now_unix,
        min_interval_secs,
    )?;

    if kind == ScheduleKind::Once && require_future_once && next_unix.is_none() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "One-shot run_at timestamp must be in the future.",
            "Choose a timestamp strictly later than the current time.",
        ));
    }

    Ok(ValidatedScheduleSpec {
        name: clean_name,
        prompt: clean_prompt,
        kind,
        interval_secs: norm_interval,
        cron_expr: norm_cron,
        tz_offset_mins: tz_mins,
        tz_label: clean_tz_label,
        run_at: norm_run_at,
        overlap_policy: policy,
        next_run_at: next_unix.map(Timestamp::from_unix_secs),
    })
}

#[must_use]
pub fn preview_next_fires(schedule: &ScheduledPrompt, now_unix: i64, count: usize) -> Vec<i64> {
    if schedule.status == ScheduleStatus::Completed || count == 0 {
        return Vec::new();
    }
    preview_next_fires_from_spec(
        schedule.kind,
        schedule.interval_secs,
        schedule.cron_expr.as_deref(),
        schedule.tz_offset_mins,
        schedule.run_at,
        now_unix,
        count,
        1,
    )
    .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
pub fn preview_next_fires_from_spec(
    kind: ScheduleKind,
    interval_secs: Option<i64>,
    cron_expr: Option<&str>,
    tz_offset_mins: i32,
    run_at: Option<Timestamp>,
    now_unix: i64,
    count: usize,
    min_interval_secs: i64,
) -> Result<Vec<i64>, CaptainError> {
    let capped = count.min(MAX_PREVIEW_COUNT);
    if capped == 0 {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(capped);
    let mut cursor = now_unix;
    for _ in 0..capped {
        let Some(next) = next_fire_for_spec(
            kind,
            interval_secs,
            cron_expr,
            tz_offset_mins,
            run_at,
            cursor,
            min_interval_secs,
        )?
        else {
            break;
        };
        out.push(next);
        if kind == ScheduleKind::Once {
            break;
        }
        cursor = next;
    }
    Ok(out)
}

pub fn parse_interval_duration(raw: &str) -> Result<i64, CaptainError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Duration cannot be empty.",
            "Pass a duration such as 60s, 15m, 2h, or 1d.",
        ));
    }
    let (digits, mult) = if let Some(v) = trimmed.strip_suffix('s') {
        (v, 1i64)
    } else if let Some(v) = trimmed.strip_suffix('m') {
        (v, 60i64)
    } else if let Some(v) = trimmed.strip_suffix('h') {
        (v, 3600i64)
    } else if let Some(v) = trimmed.strip_suffix('d') {
        (v, 86_400i64)
    } else {
        (trimmed.as_str(), 1i64)
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid duration '{raw}'."),
            "Use a positive integer with optional unit s, m, h, or d (for example 15m, 2h, 1d, 300s).",
        ));
    }
    let base: i64 = digits.parse().map_err(|_| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Duration '{raw}' is too large."),
            "Use a reasonable duration up to 366d.",
        )
    })?;
    base.checked_mul(mult).ok_or_else(|| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Duration '{raw}' overflowed."),
            "Use a smaller duration.",
        )
    })
}

#[must_use]
pub fn format_interval_human(secs: i64) -> String {
    if secs <= 0 {
        return format!("{secs}s");
    }
    if secs % 86_400 == 0 {
        let days = secs / 86_400;
        if days == 1 {
            return "Every day".to_string();
        }
        return format!("Every {days}d");
    }
    if secs % 3600 == 0 {
        let hrs = secs / 3600;
        if hrs == 1 {
            return "Every hour".to_string();
        }
        return format!("Every {hrs}h");
    }
    if secs % 60 == 0 {
        let mins = secs / 60;
        if mins == 1 {
            return "Every minute".to_string();
        }
        return format!("Every {mins}m");
    }
    format!("Every {secs}s")
}

#[must_use]
pub fn summarize_schedule(
    kind: ScheduleKind,
    interval_secs: Option<i64>,
    cron_expr: Option<&str>,
    tz_label: &str,
    run_at: Option<Timestamp>,
) -> String {
    match kind {
        ScheduleKind::Interval => {
            interval_secs.map_or_else(|| "Interval".to_string(), format_interval_human)
        }
        ScheduleKind::Cron => {
            let expr = cron_expr.unwrap_or("* * * * *");
            if tz_label.is_empty() {
                format!("Cron {expr}")
            } else {
                format!("Cron {expr} ({tz_label})")
            }
        }
        ScheduleKind::Once => match run_at {
            Some(ts) => format!("Once at {}", ts.to_rfc3339()),
            None => "One-shot".to_string(),
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ScheduleState {
    pub status: ScheduleStatus,
    pub kind: ScheduleKind,
    pub overlap_policy: OverlapPolicy,
    pub fired_once: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleTransition {
    TickDue {
        target_busy: bool,
        target_missing: bool,
    },
    RunNow {
        target_missing: bool,
    },
    Pause,
    Resume,
    Delete,
    RestartRecovery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleTransitionEffect {
    Dispatch { outcome: ScheduleRunOutcome },
    SkipBusy,
    FailAndPause,
    StatusChanged,
    Deleted,
    NoOp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleTransitionOutcome {
    pub next_state: ScheduleState,
    pub effect: ScheduleTransitionEffect,
}

pub fn apply_schedule_transition(
    current: ScheduleState,
    transition: ScheduleTransition,
) -> Result<ScheduleTransitionOutcome, CaptainError> {
    match transition {
        ScheduleTransition::TickDue {
            target_busy,
            target_missing,
        } => {
            if current.status != ScheduleStatus::Active {
                return Err(CaptainError::new(
                    ErrorCode::InvalidTransition,
                    format!(
                        "Schedule in status '{}' cannot auto-fire on timer tick.",
                        current.status.as_str()
                    ),
                    "Resume the schedule before expecting automatic timer firings.",
                ));
            }
            if current.kind == ScheduleKind::Once && current.fired_once {
                return Err(CaptainError::new(
                    ErrorCode::InvalidTransition,
                    "One-shot schedule has already fired and cannot auto-fire again.",
                    "Update run_at to a future timestamp or create a new schedule.",
                ));
            }
            if target_missing {
                return Ok(ScheduleTransitionOutcome {
                    next_state: ScheduleState {
                        status: ScheduleStatus::Paused,
                        ..current
                    },
                    effect: ScheduleTransitionEffect::FailAndPause,
                });
            }
            if target_busy && current.overlap_policy == OverlapPolicy::SkipIfBusy {
                let next_status = if current.kind == ScheduleKind::Once {
                    ScheduleStatus::Completed
                } else {
                    ScheduleStatus::Active
                };
                return Ok(ScheduleTransitionOutcome {
                    next_state: ScheduleState {
                        status: next_status,
                        ..current
                    },
                    effect: ScheduleTransitionEffect::SkipBusy,
                });
            }
            let next_status = if current.kind == ScheduleKind::Once {
                ScheduleStatus::Completed
            } else {
                ScheduleStatus::Active
            };
            Ok(ScheduleTransitionOutcome {
                next_state: ScheduleState {
                    status: next_status,
                    fired_once: true,
                    ..current
                },
                effect: ScheduleTransitionEffect::Dispatch {
                    outcome: ScheduleRunOutcome::Dispatched,
                },
            })
        }
        ScheduleTransition::RunNow { target_missing } => {
            if target_missing {
                return Ok(ScheduleTransitionOutcome {
                    next_state: ScheduleState {
                        status: ScheduleStatus::Paused,
                        ..current
                    },
                    effect: ScheduleTransitionEffect::FailAndPause,
                });
            }
            Ok(ScheduleTransitionOutcome {
                next_state: current,
                effect: ScheduleTransitionEffect::Dispatch {
                    outcome: ScheduleRunOutcome::Manual,
                },
            })
        }
        ScheduleTransition::Pause => match current.status {
            ScheduleStatus::Active => Ok(ScheduleTransitionOutcome {
                next_state: ScheduleState {
                    status: ScheduleStatus::Paused,
                    ..current
                },
                effect: ScheduleTransitionEffect::StatusChanged,
            }),
            ScheduleStatus::Paused => Ok(ScheduleTransitionOutcome {
                next_state: current,
                effect: ScheduleTransitionEffect::NoOp,
            }),
            ScheduleStatus::Completed => Err(CaptainError::new(
                ErrorCode::InvalidTransition,
                "Completed schedule cannot be paused.",
                "Edit the schedule to reschedule it or create a new timer.",
            )),
        },
        ScheduleTransition::Resume => match current.status {
            ScheduleStatus::Paused => Ok(ScheduleTransitionOutcome {
                next_state: ScheduleState {
                    status: ScheduleStatus::Active,
                    ..current
                },
                effect: ScheduleTransitionEffect::StatusChanged,
            }),
            ScheduleStatus::Active => Ok(ScheduleTransitionOutcome {
                next_state: current,
                effect: ScheduleTransitionEffect::NoOp,
            }),
            ScheduleStatus::Completed => Err(CaptainError::new(
                ErrorCode::InvalidTransition,
                "Completed one-shot schedule cannot be resumed without a new future run_at.",
                "Update the schedule with a future run_at timestamp or switch it to recurring.",
            )),
        },
        ScheduleTransition::Delete => Ok(ScheduleTransitionOutcome {
            next_state: ScheduleState {
                status: ScheduleStatus::Completed,
                ..current
            },
            effect: ScheduleTransitionEffect::Deleted,
        }),
        ScheduleTransition::RestartRecovery => Ok(ScheduleTransitionOutcome {
            next_state: current,
            effect: ScheduleTransitionEffect::NoOp,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ymd_hms_utc(y: i32, m: u32, d: u32, h: u32, min: u32, s: u32) -> i64 {
        NaiveDate::from_ymd_opt(y, m, d)
            .expect("valid date")
            .and_hms_opt(h, min, s)
            .expect("valid hms")
            .and_utc()
            .timestamp()
    }

    #[test]
    fn cron_parser_supports_steps_ranges_lists_and_dow_sunday_0_and_7() {
        let after = ymd_hms_utc(2026, 12, 22, 10, 14, 30);
        let next = next_cron_fire_after("*/15 * * * *", 0, after).expect("every 15m");
        assert_eq!(next, ymd_hms_utc(2026, 12, 22, 10, 15, 0));

        let next_strict = next_cron_fire_after("*/15 * * * *", 0, next).expect("strictly after");
        assert_eq!(next_strict, ymd_hms_utc(2026, 12, 22, 10, 30, 0));

        let fri = ymd_hms_utc(2026, 12, 25, 10, 0, 0);
        let sun0 = next_cron_fire_after("0 9 * * 0", 0, fri).expect("dow 0");
        let sun7 = next_cron_fire_after("0 9 * * 7", 0, fri).expect("dow 7");
        assert_eq!(sun0, ymd_hms_utc(2026, 12, 27, 9, 0, 0));
        assert_eq!(sun0, sun7);

        let range_dow = next_cron_fire_after("30 8 * * 5-7", 0, ymd_hms_utc(2026, 12, 26, 9, 0, 0))
            .expect("dow 5-7 wraps sunday");
        assert_eq!(range_dow, ymd_hms_utc(2026, 12, 27, 8, 30, 0));

        let step_range =
            next_cron_fire_after("5-25/10 9,17 * * *", 0, ymd_hms_utc(2026, 12, 22, 9, 5, 0))
                .expect("range step list");
        assert_eq!(step_range, ymd_hms_utc(2026, 12, 22, 9, 15, 0));
    }

    #[test]
    fn cron_posix_or_semantics_when_both_dom_and_dow_restricted() {
        let start = ymd_hms_utc(2026, 12, 1, 0, 0, 0);
        let next = next_cron_fire_after("0 9 15 * 1", 0, start).expect("dom 15 OR Monday");
        assert_eq!(next, ymd_hms_utc(2026, 12, 7, 9, 0, 0));

        let after_mon = next_cron_fire_after("0 9 15 * 1", 0, ymd_hms_utc(2026, 12, 14, 9, 0, 0))
            .expect("hits dom 15 Tuesday");
        assert_eq!(after_mon, ymd_hms_utc(2026, 12, 15, 9, 0, 0));
    }

    #[test]
    fn cron_timezone_offset_and_leap_year_feb_29() {
        let utc_base = ymd_hms_utc(2026, 12, 22, 14, 0, 0);
        let next_cst = next_cron_fire_after("0 9 * * *", -360, utc_base).expect("9am UTC-06:00");
        assert_eq!(next_cst, ymd_hms_utc(2026, 12, 22, 15, 0, 0));

        let next_leap = next_cron_fire_after("0 0 29 2 *", 0, ymd_hms_utc(2025, 3, 1, 0, 0, 0))
            .expect("feb 29 2028");
        assert_eq!(next_leap, ymd_hms_utc(2028, 2, 29, 0, 0, 0));
    }

    #[test]
    fn cron_fails_closed_on_invalid_syntax_and_impossible_dates() {
        for bad in [
            "",
            "* * *",
            "* * * * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * 32 * *",
            "* * * 13 *",
            "* * * * 8",
            "*/0 * * * *",
            "10-5 * * * *",
            "0 9 31 2 *",
            "0 9 30 2 *",
            "0 9 31 4 *",
            "0 9 31 4,6,9,11 *",
            "abc * * * *",
            "1,,2 * * * *",
        ] {
            let err = next_cron_fire_after(bad, 0, 1_760_000_000).unwrap_err();
            assert_eq!(
                err.code,
                ErrorCode::InvalidInput,
                "expected invalid input for cron '{bad}'"
            );
        }

        assert_eq!(
            validate_tz_offset(-721).unwrap_err().code,
            ErrorCode::InvalidInput
        );
        assert_eq!(
            validate_tz_offset(841).unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }

    #[test]
    fn validation_rejects_short_interval_empty_fields_and_past_once() {
        let now = 1_760_000_000;
        assert_eq!(
            validate_schedule_spec(
                "",
                "check",
                ScheduleKind::Interval,
                Some(60),
                None,
                None,
                None,
                None,
                None,
                now,
                true,
                MIN_INTERVAL_SECS
            )
            .unwrap_err()
            .code,
            ErrorCode::InvalidInput
        );
        assert_eq!(
            validate_schedule_spec(
                "Ping",
                "   ",
                ScheduleKind::Interval,
                Some(60),
                None,
                None,
                None,
                None,
                None,
                now,
                true,
                MIN_INTERVAL_SECS
            )
            .unwrap_err()
            .code,
            ErrorCode::InvalidInput
        );
        assert_eq!(
            validate_schedule_spec(
                "Fast",
                "check",
                ScheduleKind::Interval,
                Some(59),
                None,
                None,
                None,
                None,
                None,
                now,
                true,
                MIN_INTERVAL_SECS
            )
            .unwrap_err()
            .code,
            ErrorCode::InvalidInput
        );
        assert_eq!(
            validate_schedule_spec(
                "Past",
                "check",
                ScheduleKind::Once,
                None,
                None,
                None,
                None,
                Some(Timestamp::from_unix_secs(now - 10)),
                None,
                now,
                true,
                MIN_INTERVAL_SECS
            )
            .unwrap_err()
            .code,
            ErrorCode::InvalidInput
        );
    }

    #[test]
    fn state_machine_enforces_pause_once_skip_busy_and_queue_invariants() {
        let active_skip = ScheduleState {
            status: ScheduleStatus::Active,
            kind: ScheduleKind::Interval,
            overlap_policy: OverlapPolicy::SkipIfBusy,
            fired_once: false,
        };

        let skipped = apply_schedule_transition(
            active_skip,
            ScheduleTransition::TickDue {
                target_busy: true,
                target_missing: false,
            },
        )
        .expect("skip when busy");
        assert_eq!(skipped.effect, ScheduleTransitionEffect::SkipBusy);
        assert_eq!(skipped.next_state.status, ScheduleStatus::Active);

        let active_queue = ScheduleState {
            overlap_policy: OverlapPolicy::Queue,
            ..active_skip
        };
        let queued = apply_schedule_transition(
            active_queue,
            ScheduleTransition::TickDue {
                target_busy: true,
                target_missing: false,
            },
        )
        .expect("queue when busy");
        assert_eq!(
            queued.effect,
            ScheduleTransitionEffect::Dispatch {
                outcome: ScheduleRunOutcome::Dispatched
            }
        );

        let paused = apply_schedule_transition(active_skip, ScheduleTransition::Pause)
            .expect("pause active");
        assert_eq!(paused.next_state.status, ScheduleStatus::Paused);
        let auto_while_paused = apply_schedule_transition(
            paused.next_state,
            ScheduleTransition::TickDue {
                target_busy: false,
                target_missing: false,
            },
        )
        .unwrap_err();
        assert_eq!(auto_while_paused.code, ErrorCode::InvalidTransition);

        let manual_while_paused = apply_schedule_transition(
            paused.next_state,
            ScheduleTransition::RunNow {
                target_missing: false,
            },
        )
        .expect("manual run allowed on paused");
        assert_eq!(
            manual_while_paused.effect,
            ScheduleTransitionEffect::Dispatch {
                outcome: ScheduleRunOutcome::Manual
            }
        );
        assert_eq!(
            manual_while_paused.next_state.status,
            ScheduleStatus::Paused
        );

        let once_active = ScheduleState {
            status: ScheduleStatus::Active,
            kind: ScheduleKind::Once,
            overlap_policy: OverlapPolicy::Queue,
            fired_once: false,
        };
        let once_fired = apply_schedule_transition(
            once_active,
            ScheduleTransition::TickDue {
                target_busy: false,
                target_missing: false,
            },
        )
        .expect("once fires");
        assert_eq!(once_fired.next_state.status, ScheduleStatus::Completed);
        assert!(once_fired.next_state.fired_once);
        let second_tick = apply_schedule_transition(
            once_fired.next_state,
            ScheduleTransition::TickDue {
                target_busy: false,
                target_missing: false,
            },
        )
        .unwrap_err();
        assert_eq!(second_tick.code, ErrorCode::InvalidTransition);

        let missing = apply_schedule_transition(
            active_skip,
            ScheduleTransition::TickDue {
                target_busy: false,
                target_missing: true,
            },
        )
        .expect("missing pauses");
        assert_eq!(missing.next_state.status, ScheduleStatus::Paused);
        assert_eq!(missing.effect, ScheduleTransitionEffect::FailAndPause);

        let recovered =
            apply_schedule_transition(paused.next_state, ScheduleTransition::RestartRecovery)
                .expect("restart recovery preserves paused");
        assert_eq!(recovered.next_state, paused.next_state);
    }

    #[test]
    fn duration_parser_and_preview_work() {
        assert_eq!(parse_interval_duration("15m").expect("15m"), 900);
        assert_eq!(parse_interval_duration("2h").expect("2h"), 7200);
        assert_eq!(parse_interval_duration("1d").expect("1d"), 86400);
        assert_eq!(parse_interval_duration("300s").expect("300s"), 300);
        assert_eq!(parse_interval_duration("120").expect("120"), 120);
        assert!(parse_interval_duration("0m").is_ok());
        assert!(parse_interval_duration("abc").is_err());

        let runs = preview_next_fires_from_spec(
            ScheduleKind::Interval,
            Some(900),
            None,
            0,
            None,
            1_760_000_000,
            3,
            MIN_INTERVAL_SECS,
        )
        .expect("preview 3");
        assert_eq!(runs, vec![1_760_000_900, 1_760_001_800, 1_760_002_700]);
    }
}
