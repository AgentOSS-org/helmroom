use std::io::{self, Write};

use clap::Subcommand;
use helmroom_core::clock::{Clock, SystemClock, Timestamp};
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::schedules::{
    CreateScheduleRequest, ListScheduleRunsResponse, ListSchedulesResponse, MAX_INTERVAL_SECS,
    OverlapPolicy, RunNowScheduleResponse, ScheduleId, ScheduleKind, ScheduleStatus,
    ScheduleWithPreviewResponse, parse_interval_duration, summarize_schedule,
};
use helmroom_core::types::{MissionId, WorkerId};
use reqwest::Method;
use serde_json::Value;

use crate::client::ApiClient;

#[derive(Debug, Subcommand)]
pub enum ScheduleCmd {
    #[command(about = "List scheduled prompts (timers)")]
    List {
        #[arg(long, help = "Optional Captain mission ID filter")]
        mission: Option<String>,
        #[arg(long, help = "Optional status filter (active|paused|completed)")]
        status: Option<String>,
    },
    #[command(about = "Create a recurring or one-shot scheduled prompt")]
    Create {
        #[arg(
            long,
            help = "Target Captain mission ID (defaults to $HELMROOM_MISSION_ID)"
        )]
        mission: Option<String>,
        #[arg(
            long = "crewmate",
            alias = "worker",
            help = "Optional target crewmate ID"
        )]
        crewmate: Option<String>,
        #[arg(long, help = "Short human-friendly timer name")]
        name: String,
        #[arg(long, help = "Prompt delivered to the target Captain or Crewmate")]
        prompt: String,
        #[arg(
            long = "in",
            help = "One-shot relative delay from now (e.g. 30s, 1m, 5m, 2h; minimum 5s)"
        )]
        in_delay: Option<String>,
        #[arg(
            long,
            help = "Fixed repeat interval (e.g. 15m, 2h, 1d, 300s; minimum 60s)"
        )]
        every: Option<String>,
        #[arg(
            long,
            help = "5-field cron expression ('minute hour dom month dow', e.g. '0 9 * * 1-5')"
        )]
        cron: Option<String>,
        #[arg(
            long,
            help = "Timezone UTC offset in minutes for cron schedules (-720..=+840, e.g. -360)"
        )]
        tz_offset: Option<i32>,
        #[arg(
            long,
            help = "Timezone display label for cron schedules (e.g. UTC-06:00 or America/Chicago)"
        )]
        tz_label: Option<String>,
        #[arg(
            long,
            help = "One-shot fire timestamp (RFC3339 datetime or Unix seconds)"
        )]
        at: Option<String>,
        #[arg(
            long,
            default_value = "skip",
            help = "Overlap policy when target is busy (skip|queue)"
        )]
        overlap: String,
    },
    #[command(about = "Pause an active scheduled prompt")]
    Pause {
        #[arg(help = "Schedule ID (sch-...)")]
        id: String,
    },
    #[command(about = "Resume a paused scheduled prompt")]
    Resume {
        #[arg(help = "Schedule ID (sch-...)")]
        id: String,
    },
    #[command(about = "Trigger a scheduled prompt immediately as a manual run")]
    RunNow {
        #[arg(help = "Schedule ID (sch-...)")]
        id: String,
    },
    #[command(about = "Show recent execution history for a scheduled prompt")]
    Runs {
        #[arg(help = "Schedule ID (sch-...)")]
        id: String,
        #[arg(long, default_value_t = 20, help = "Maximum recent runs to display")]
        limit: usize,
    },
    #[command(about = "Permanently delete a scheduled prompt")]
    Delete {
        #[arg(help = "Schedule ID (sch-...)")]
        id: String,
    },
}

fn print_line(text: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{text}");
}

fn emit_json<T: serde::Serialize>(val: &T) -> Result<(), CaptainError> {
    let rendered = serde_json::to_string_pretty(val).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("JSON serialization failed: {err}"),
            "Retry command.",
        )
    })?;
    print_line(&rendered);
    Ok(())
}

fn parse_at_timestamp(raw: &str) -> Result<Timestamp, CaptainError> {
    let trimmed = raw.trim();
    if let Ok(secs) = trimmed.parse::<i64>() {
        return Ok(Timestamp::from_unix_secs(secs));
    }
    if let Some(secs) = Timestamp::parse_rfc3339_unix_secs(trimmed) {
        return Ok(Timestamp::from_unix_secs(secs));
    }
    Err(CaptainError::new(
        ErrorCode::InvalidInput,
        format!("Invalid --at timestamp '{raw}'."),
        "Pass an RFC3339 datetime (e.g. 2026-12-23T15:00:00Z) or Unix timestamp in seconds.",
    ))
}

fn encode_query_component(raw: &str) -> String {
    url::form_urlencoded::byte_serialize(raw.as_bytes()).collect()
}

pub async fn handle_schedule(
    api: &ApiClient,
    action: ScheduleCmd,
    json_mode: bool,
) -> Result<(), CaptainError> {
    match action {
        ScheduleCmd::List { mission, status } => {
            let mut params = Vec::new();
            if let Some(m) = mission.as_deref().filter(|s| !s.trim().is_empty()) {
                let parsed = MissionId::parse(m)?;
                params.push(format!(
                    "mission_id={}",
                    encode_query_component(parsed.as_str())
                ));
            }
            if let Some(st) = status.as_deref().filter(|s| !s.trim().is_empty()) {
                let parsed = ScheduleStatus::parse(st)?;
                params.push(format!("status={}", parsed.as_str()));
            }
            let path = if params.is_empty() {
                "/v1/schedules".to_string()
            } else {
                format!("/v1/schedules?{}", params.join("&"))
            };
            let resp: ListSchedulesResponse =
                api.request_json::<(), _>(Method::GET, &path, None).await?;
            if json_mode {
                emit_json(&resp)?;
            } else if resp.schedules.is_empty() {
                print_line("No scheduled prompts found.");
            } else {
                for s in resp.schedules {
                    let target = match &s.worker_id {
                        Some(w) => format!("{}/{}", s.mission_id.as_str(), w.as_str()),
                        None => s.mission_id.as_str().to_string(),
                    };
                    let summary = summarize_schedule(
                        s.kind,
                        s.interval_secs,
                        s.cron_expr.as_deref(),
                        &s.tz_label,
                        s.run_at,
                    );
                    let next = s
                        .next_run_at
                        .map_or_else(|| "-".to_string(), Timestamp::to_rfc3339);
                    print_line(&format!(
                        "{}  [{:<9}]  {}  target={}  next={}  runs={}  \"{}\"",
                        s.id.as_str(),
                        s.status.as_str(),
                        summary,
                        target,
                        next,
                        s.run_count,
                        s.name
                    ));
                }
            }
            Ok(())
        }
        ScheduleCmd::Create {
            mission,
            crewmate,
            name,
            prompt,
            in_delay,
            every,
            cron,
            tz_offset,
            tz_label,
            at,
            overlap,
        } => {
            let mode_count = usize::from(in_delay.is_some())
                + usize::from(every.is_some())
                + usize::from(cron.is_some())
                + usize::from(at.is_some());
            if mode_count != 1 {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Specify exactly one cadence option: --in, --every, --cron, or --at.",
                    "Examples: --in 1m, --every 15m, --cron \"0 9 * * 1-5\", or --at 2026-12-23T15:00:00Z.",
                ));
            }
            let raw_mission = mission
                .filter(|s| !s.trim().is_empty())
                .or_else(|| std::env::var("HELMROOM_MISSION_ID").ok())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| std::env::var("CAPTAIN_MISSION_ID").ok())
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Missing target mission ID.",
                        "Pass --mission <mission_id> or set HELMROOM_MISSION_ID.",
                    )
                })?;
            let mission_id = MissionId::parse(&raw_mission)?;
            let raw_crewmate = crewmate
                .filter(|s| !s.trim().is_empty())
                .or_else(|| std::env::var("HELMROOM_CREWMATE_ID").ok())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| std::env::var("CAPTAIN_CREWMATE_ID").ok())
                .filter(|s| !s.trim().is_empty());
            let worker_id = match raw_crewmate {
                Some(raw) => Some(WorkerId::parse(&raw)?),
                None => None,
            };
            let overlap_policy = OverlapPolicy::parse(&overlap)?;

            let (kind, interval_secs, cron_expr, run_at) = if let Some(raw_in) = in_delay {
                let secs = parse_interval_duration(&raw_in)?;
                if !(5..=MAX_INTERVAL_SECS).contains(&secs) {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!(
                            "Relative delay --in '{raw_in}' ({secs}s) must be between 5s and {MAX_INTERVAL_SECS}s."
                        ),
                        "Examples: --in 30s, --in 1m, --in 15m, --in 2h.",
                    ));
                }
                let fire_at =
                    Timestamp::from_unix_secs(SystemClock.now().unix_secs().saturating_add(secs));
                (ScheduleKind::Once, None, None, Some(fire_at))
            } else if let Some(raw_every) = every {
                let secs = parse_interval_duration(&raw_every)?;
                (ScheduleKind::Interval, Some(secs), None, None)
            } else if let Some(raw_cron) = cron {
                (ScheduleKind::Cron, None, Some(raw_cron), None)
            } else if let Some(raw_at) = at {
                let ts = parse_at_timestamp(&raw_at)?;
                (ScheduleKind::Once, None, None, Some(ts))
            } else {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Missing schedule cadence.",
                    "Pass --in, --every, --cron, or --at.",
                ));
            };

            let payload = CreateScheduleRequest {
                mission_id,
                worker_id,
                name,
                prompt,
                kind,
                interval_secs,
                cron_expr,
                tz_offset_mins: tz_offset,
                tz_label,
                run_at,
                overlap_policy: Some(overlap_policy),
            };
            let resp: ScheduleWithPreviewResponse = api
                .request_json(Method::POST, "/v1/schedules", Some(&payload))
                .await?;
            if json_mode {
                emit_json(&resp)?;
            } else {
                let next = resp
                    .schedule
                    .next_run_at
                    .map_or_else(|| "-".to_string(), Timestamp::to_rfc3339);
                print_line(&format!(
                    "Created schedule {} (\"{}\") next_run={next}",
                    resp.schedule.id.as_str(),
                    resp.schedule.name
                ));
            }
            Ok(())
        }
        ScheduleCmd::Pause { id } => {
            let sid = ScheduleId::parse(&id)?;
            let resp: ScheduleWithPreviewResponse = api
                .request_json::<(), _>(
                    Method::POST,
                    &format!("/v1/schedules/{}/pause", sid.as_str()),
                    None,
                )
                .await?;
            if json_mode {
                emit_json(&resp)?;
            } else {
                print_line(&format!(
                    "Paused schedule {} (\"{}\").",
                    resp.schedule.id.as_str(),
                    resp.schedule.name
                ));
            }
            Ok(())
        }
        ScheduleCmd::Resume { id } => {
            let sid = ScheduleId::parse(&id)?;
            let resp: ScheduleWithPreviewResponse = api
                .request_json::<(), _>(
                    Method::POST,
                    &format!("/v1/schedules/{}/resume", sid.as_str()),
                    None,
                )
                .await?;
            if json_mode {
                emit_json(&resp)?;
            } else {
                let next = resp
                    .schedule
                    .next_run_at
                    .map_or_else(|| "-".to_string(), Timestamp::to_rfc3339);
                print_line(&format!(
                    "Resumed schedule {} (\"{}\") next_run={next}",
                    resp.schedule.id.as_str(),
                    resp.schedule.name
                ));
            }
            Ok(())
        }
        ScheduleCmd::RunNow { id } => {
            let sid = ScheduleId::parse(&id)?;
            let resp: RunNowScheduleResponse = api
                .request_json::<(), _>(
                    Method::POST,
                    &format!("/v1/schedules/{}/run-now", sid.as_str()),
                    None,
                )
                .await?;
            if json_mode {
                emit_json(&resp)?;
            } else {
                print_line(&format!(
                    "Triggered schedule {} -> run {} ({}): {}",
                    resp.schedule.id.as_str(),
                    resp.run.id.as_str(),
                    resp.run.outcome.as_str(),
                    resp.run.detail
                ));
            }
            Ok(())
        }
        ScheduleCmd::Runs { id, limit } => {
            let sid = ScheduleId::parse(&id)?;
            let resp: ListScheduleRunsResponse = api
                .request_json::<(), _>(
                    Method::GET,
                    &format!("/v1/schedules/{}/runs?limit={limit}", sid.as_str()),
                    None,
                )
                .await?;
            if json_mode {
                emit_json(&resp)?;
            } else if resp.runs.is_empty() {
                print_line("No runs recorded yet.");
            } else {
                for r in resp.runs {
                    print_line(&format!(
                        "{}  {}  [{:<12}]  {}",
                        r.id.as_str(),
                        r.fired_at.to_rfc3339(),
                        r.outcome.as_str(),
                        r.detail
                    ));
                }
            }
            Ok(())
        }
        ScheduleCmd::Delete { id } => {
            let sid = ScheduleId::parse(&id)?;
            let resp: Value = api
                .request_json::<(), _>(
                    Method::DELETE,
                    &format!("/v1/schedules/{}", sid.as_str()),
                    None,
                )
                .await?;
            if json_mode {
                emit_json(&resp)?;
            } else {
                print_line(&format!("Deleted schedule {}.", sid.as_str()));
            }
            Ok(())
        }
    }
}
