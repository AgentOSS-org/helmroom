use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use helmroom_core::auth::Principal;
use helmroom_core::clock::Timestamp;
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::schedules::{
    CreateScheduleRequest, DEFAULT_PREVIEW_COUNT, ListScheduleRunsResponse, ListSchedulesResponse,
    MAX_INTERVAL_SECS, MIN_INTERVAL_SECS, OverlapPolicy, PreviewScheduleRequest,
    PreviewScheduleResponse, RunNowScheduleResponse, ScheduleId, ScheduleKind, ScheduleRunOutcome,
    ScheduleStatus, ScheduleWithPreviewResponse, ScheduledPrompt, UpdateScheduleRequest,
    format_tz_offset_label, parse_interval_duration, preview_next_fires,
    preview_next_fires_from_spec, summarize_schedule,
};
use helmroom_core::types::{MissionId, MissionStatus, WorkerId};
use helmroom_store::{CaptainStore, ClaimedScheduleFiring};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::{MissedTickBehavior, interval};

use crate::http::{
    AppState, check_proto, err_response, ok_json, resolve_request_principal, try_acquire_permit,
};
use crate::supervisor::Supervisor;

#[derive(Debug, Deserialize)]
pub struct ListSchedulesQuery {
    pub mission_id: Option<String>,
    pub status: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ListScheduleRunsQuery {
    pub limit: Option<usize>,
}

const PURGE_SWEEP_INTERVAL_SECS: i64 = 60;

fn run_expired_schedule_purge(store: &CaptainStore, now_unix: i64) -> usize {
    match store.purge_expired_schedules(now_unix) {
        Ok(purged) => {
            if purged > 0 {
                tracing::info!(
                    purged,
                    "purged expired completed/past one-shot schedules older than 24h"
                );
            }
            purged
        }
        Err(err) => {
            tracing::warn!(error = %err, "failed purging expired schedules");
            0
        }
    }
}

pub fn start_scheduler_loop(
    store: Arc<CaptainStore>,
    supervisor: Arc<Supervisor>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let mut last_purge_unix = store.now().unix_secs();
        let _ = run_expired_schedule_purge(&store, last_purge_unix);

        let mut ticker = interval(Duration::from_secs(1));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    let _ = changed;
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    let _ = run_scheduler_tick(&store, &supervisor).await;
                    let now_unix = store.now().unix_secs();
                    if now_unix < last_purge_unix
                        || now_unix.saturating_sub(last_purge_unix) >= PURGE_SWEEP_INTERVAL_SECS
                    {
                        last_purge_unix = now_unix;
                        let _ = run_expired_schedule_purge(&store, now_unix);
                    }
                }
            }
        }
    });
}

pub async fn run_scheduler_tick(store: &Arc<CaptainStore>, supervisor: &Arc<Supervisor>) -> usize {
    let now_unix = store.now().unix_secs();
    let claimed = match store.claim_due_schedules(now_unix) {
        Ok(items) => items,
        Err(err) => {
            tracing::warn!(error = %err, "scheduler tick failed claiming due schedules");
            return 0;
        }
    };
    let count = claimed.len();
    for firing in claimed {
        execute_claimed_firing(store, supervisor, firing).await;
    }
    count
}

async fn execute_claimed_firing(
    store: &Arc<CaptainStore>,
    supervisor: &Arc<Supervisor>,
    firing: ClaimedScheduleFiring,
) {
    let sched = firing.schedule;
    let ws = sched.workspace_id.clone();
    let sys = Principal::operator(ws.clone(), "system:scheduler");

    let mission = match store.get_mission(&sys, &sched.mission_id) {
        Ok(m) if m.status == MissionStatus::Active => m,
        Ok(_) => {
            let _ = store.finalize_claimed_schedule_run(
                &ws,
                &sched.id,
                &firing.run_id,
                ScheduleRunOutcome::Failed,
                "Target Captain is archived; paused schedule.",
                None,
                true,
            );
            supervisor.publish_latest_events(&sys, 0);
            return;
        }
        Err(_) => {
            let _ = store.finalize_claimed_schedule_run(
                &ws,
                &sched.id,
                &firing.run_id,
                ScheduleRunOutcome::Failed,
                "Target Captain no longer exists; paused schedule.",
                None,
                true,
            );
            supervisor.publish_latest_events(&sys, 0);
            return;
        }
    };

    let worker = if let Some(wid) = &sched.worker_id {
        match store.get_worker(&sys, wid) {
            Ok(w) if w.mission_id == sched.mission_id && !w.state.is_terminal() => Some(w),
            Ok(w) if w.state.is_terminal() => {
                let _ = store.finalize_claimed_schedule_run(
                    &ws,
                    &sched.id,
                    &firing.run_id,
                    ScheduleRunOutcome::Failed,
                    &format!(
                        "Target crewmate '{}' is in terminal state '{}'; paused schedule.",
                        w.name,
                        w.state.as_str()
                    ),
                    None,
                    true,
                );
                supervisor.publish_latest_events(&sys, 0);
                return;
            }
            _ => {
                let _ = store.finalize_claimed_schedule_run(
                    &ws,
                    &sched.id,
                    &firing.run_id,
                    ScheduleRunOutcome::Failed,
                    "Target crewmate no longer exists; paused schedule.",
                    None,
                    true,
                );
                supervisor.publish_latest_events(&sys, 0);
                return;
            }
        }
    } else {
        None
    };

    let target_busy =
        supervisor.is_mission_or_worker_busy(&sched.mission_id, sched.worker_id.as_ref());
    // why: a one-shot timer has no later run to fall back on, so skipping it would lose the prompt for good
    if sched.overlap_policy == OverlapPolicy::SkipIfBusy
        && sched.kind != ScheduleKind::Once
        && target_busy
    {
        let _ = store.finalize_claimed_schedule_run(
            &ws,
            &sched.id,
            &firing.run_id,
            ScheduleRunOutcome::SkippedBusy,
            "Target is currently busy; skipped per skip_if_busy overlap policy.",
            None,
            false,
        );
        supervisor.publish_latest_events(&sys, 0);
        return;
    }

    let chat_msg = match store.post_scheduled_chat_prompt(
        &ws,
        &sched.mission_id,
        sched.worker_id.as_ref(),
        &sched.name,
        &sched.prompt,
    ) {
        Ok(msg) => msg,
        Err(err) => {
            let pause = matches!(err.code, ErrorCode::NotFound | ErrorCode::Conflict);
            let _ = store.finalize_claimed_schedule_run(
                &ws,
                &sched.id,
                &firing.run_id,
                ScheduleRunOutcome::Failed,
                &err.message,
                None,
                pause,
            );
            supervisor.publish_latest_events(&sys, 0);
            return;
        }
    };

    match supervisor
        .dispatch_scheduled_prompt(
            &sys,
            &mission,
            worker.as_ref(),
            &sched.id,
            &sched.name,
            &sched.prompt,
        )
        .await
    {
        Ok(()) => {
            let detail = if target_busy {
                "Queued scheduled prompt behind active turn."
            } else {
                "Dispatched scheduled prompt."
            };
            let _ = store.finalize_claimed_schedule_run(
                &ws,
                &sched.id,
                &firing.run_id,
                ScheduleRunOutcome::Dispatched,
                detail,
                Some(&chat_msg.id),
                false,
            );
        }
        Err(err) => {
            let _ = store.finalize_claimed_schedule_run(
                &ws,
                &sched.id,
                &firing.run_id,
                ScheduleRunOutcome::Failed,
                &err.message,
                Some(&chat_msg.id),
                false,
            );
        }
    }
    supervisor.publish_latest_events(&sys, 0);
}

pub async fn execute_run_now(
    store: &Arc<CaptainStore>,
    supervisor: &Arc<Supervisor>,
    principal: &Principal,
    schedule_id: &ScheduleId,
) -> Result<RunNowScheduleResponse, CaptainError> {
    let sched = store.authorize_schedule_write(principal, schedule_id)?;
    let ws = sched.workspace_id.clone();
    let sys = Principal::operator(ws.clone(), "system:scheduler");

    let mission = match store.get_mission(&sys, &sched.mission_id) {
        Ok(m) if m.status == MissionStatus::Active => m,
        Ok(_) => {
            let (updated, run) = store.record_schedule_run(
                &ws,
                &sched.id,
                Timestamp::from_unix_secs(0),
                ScheduleRunOutcome::Failed,
                "Target Captain is archived; paused schedule.",
                None,
                principal.actor_type,
                &principal.actor_id,
                true,
            )?;
            supervisor.publish_latest_events(principal, 0);
            return Ok(RunNowScheduleResponse {
                schedule: updated,
                run,
            });
        }
        Err(_) => {
            let (updated, run) = store.record_schedule_run(
                &ws,
                &sched.id,
                Timestamp::from_unix_secs(0),
                ScheduleRunOutcome::Failed,
                "Target Captain no longer exists; paused schedule.",
                None,
                principal.actor_type,
                &principal.actor_id,
                true,
            )?;
            supervisor.publish_latest_events(principal, 0);
            return Ok(RunNowScheduleResponse {
                schedule: updated,
                run,
            });
        }
    };

    let worker = if let Some(wid) = &sched.worker_id {
        match store.get_worker(&sys, wid) {
            Ok(w) if w.mission_id == sched.mission_id && !w.state.is_terminal() => Some(w),
            _ => {
                let (updated, run) = store.record_schedule_run(
                    &ws,
                    &sched.id,
                    Timestamp::from_unix_secs(0),
                    ScheduleRunOutcome::Failed,
                    "Target crewmate no longer exists or is stopped; paused schedule.",
                    None,
                    principal.actor_type,
                    &principal.actor_id,
                    true,
                )?;
                supervisor.publish_latest_events(principal, 0);
                return Ok(RunNowScheduleResponse {
                    schedule: updated,
                    run,
                });
            }
        }
    } else {
        None
    };

    let chat_msg = store.post_scheduled_chat_prompt(
        &ws,
        &sched.mission_id,
        sched.worker_id.as_ref(),
        &sched.name,
        &sched.prompt,
    )?;

    let (outcome, detail) = match supervisor
        .dispatch_scheduled_prompt(
            principal,
            &mission,
            worker.as_ref(),
            &sched.id,
            &sched.name,
            &sched.prompt,
        )
        .await
    {
        Ok(()) => (
            ScheduleRunOutcome::Manual,
            "Triggered manually via run-now.".to_string(),
        ),
        Err(err) => (ScheduleRunOutcome::Failed, err.message),
    };

    let (updated, run) = store.record_schedule_run(
        &ws,
        &sched.id,
        Timestamp::from_unix_secs(0),
        outcome,
        &detail,
        Some(&chat_msg.id),
        principal.actor_type,
        &principal.actor_id,
        false,
    )?;
    supervisor.publish_latest_events(principal, 0);
    Ok(RunNowScheduleResponse {
        schedule: updated,
        run,
    })
}

fn with_preview(store: &CaptainStore, schedule: ScheduledPrompt) -> ScheduleWithPreviewResponse {
    let now_unix = store.now().unix_secs();
    let next_runs = preview_next_fires(&schedule, now_unix, DEFAULT_PREVIEW_COUNT)
        .into_iter()
        .map(Timestamp::from_unix_secs)
        .collect();
    ScheduleWithPreviewResponse {
        schedule,
        next_runs,
    }
}

pub async fn http_list_schedules(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ListSchedulesQuery>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, false) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let mission_filter = match query.mission_id.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(raw) => match MissionId::parse(raw) {
            Ok(id) => Some(id),
            Err(err) => return err_response(err),
        },
        None => None,
    };
    let status_filter = match query.status.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(raw) => match ScheduleStatus::parse(raw) {
            Ok(st) => Some(st),
            Err(err) => return err_response(err),
        },
        None => None,
    };

    match state
        .store
        .list_schedules(&principal, mission_filter.as_ref(), status_filter)
    {
        Ok(schedules) => ok_json(ListSchedulesResponse { schedules }),
        Err(err) => err_response(err),
    }
}

pub async fn http_create_schedule(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateScheduleRequest>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    match state.store.create_schedule(&principal, &req) {
        Ok(created) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(with_preview(&state.store, created))
        }
        Err(err) => err_response(err),
    }
}

pub async fn http_get_schedule(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, false) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let sid = match ScheduleId::parse(&id) {
        Ok(s) => s,
        Err(err) => return err_response(err),
    };
    match state.store.get_schedule(&principal, &sid) {
        Ok(sched) => ok_json(with_preview(&state.store, sched)),
        Err(err) => err_response(err),
    }
}

pub async fn http_update_schedule(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<UpdateScheduleRequest>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let sid = match ScheduleId::parse(&id) {
        Ok(s) => s,
        Err(err) => return err_response(err),
    };
    match state.store.update_schedule(&principal, &sid, &req) {
        Ok(updated) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(with_preview(&state.store, updated))
        }
        Err(err) => err_response(err),
    }
}

pub async fn http_delete_schedule(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let sid = match ScheduleId::parse(&id) {
        Ok(s) => s,
        Err(err) => return err_response(err),
    };
    match state.store.delete_schedule(&principal, &sid) {
        Ok(deleted) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(json!({ "deleted": true, "schedule": deleted }))
        }
        Err(err) => err_response(err),
    }
}

pub async fn http_pause_schedule(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let sid = match ScheduleId::parse(&id) {
        Ok(s) => s,
        Err(err) => return err_response(err),
    };
    match state
        .store
        .set_schedule_status(&principal, &sid, ScheduleStatus::Paused)
    {
        Ok(updated) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(with_preview(&state.store, updated))
        }
        Err(err) => err_response(err),
    }
}

pub async fn http_resume_schedule(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let sid = match ScheduleId::parse(&id) {
        Ok(s) => s,
        Err(err) => return err_response(err),
    };
    match state
        .store
        .set_schedule_status(&principal, &sid, ScheduleStatus::Active)
    {
        Ok(updated) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(with_preview(&state.store, updated))
        }
        Err(err) => err_response(err),
    }
}

pub async fn http_run_now_schedule(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let sid = match ScheduleId::parse(&id) {
        Ok(s) => s,
        Err(err) => return err_response(err),
    };
    match execute_run_now(&state.store, &state.supervisor, &principal, &sid).await {
        Ok(res) => ok_json(res),
        Err(err) => err_response(err),
    }
}

pub async fn http_list_schedule_runs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<ListScheduleRunsQuery>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, false) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let sid = match ScheduleId::parse(&id) {
        Ok(s) => s,
        Err(err) => return err_response(err),
    };
    let limit = query.limit.unwrap_or(30);
    match state.store.list_schedule_runs(&principal, &sid, limit) {
        Ok(runs) => ok_json(ListScheduleRunsResponse { runs }),
        Err(err) => err_response(err),
    }
}

pub async fn http_preview_schedule(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<PreviewScheduleRequest>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    if let Err(err) = resolve_request_principal(&state, &headers, false) {
        return err_response(err);
    }
    let now_unix = state.store.now().unix_secs();
    let tz_offset = req.tz_offset_mins.unwrap_or(0);
    let tz_label = req
        .tz_label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| format_tz_offset_label(tz_offset), ToString::to_string);
    let count = req.count.unwrap_or(DEFAULT_PREVIEW_COUNT);

    match preview_next_fires_from_spec(
        req.kind,
        req.interval_secs,
        req.cron_expr.as_deref(),
        tz_offset,
        req.run_at,
        now_unix,
        count,
        MIN_INTERVAL_SECS,
    ) {
        Ok(runs) => {
            if req.kind == ScheduleKind::Once && runs.is_empty() {
                return err_response(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "One-shot run_at timestamp must be in the future.",
                    "Choose a timestamp strictly later than the current time.",
                ));
            }
            let summary = summarize_schedule(
                req.kind,
                req.interval_secs,
                req.cron_expr.as_deref(),
                &tz_label,
                req.run_at,
            );
            ok_json(PreviewScheduleResponse {
                valid: true,
                summary,
                next_runs: runs.into_iter().map(Timestamp::from_unix_secs).collect(),
            })
        }
        Err(err) => err_response(err),
    }
}

fn map_ser_err(err: impl std::fmt::Display) -> CaptainError {
    CaptainError::new(
        ErrorCode::Internal,
        format!("Failed serializing schedule response: {err}"),
        "Retry the request or inspect `helmroomd doctor`.",
    )
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, CaptainError> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Missing required string argument '{key}'."),
            format!("Provide '{key}' in MCP tool arguments."),
        )
    })
}

fn parse_optional_timestamp(val: Option<&Value>) -> Result<Option<Timestamp>, CaptainError> {
    let Some(v) = val else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(secs) = v.as_i64() {
        return Ok(Some(Timestamp::from_unix_secs(secs)));
    }
    if let Some(s) = v.as_str() {
        if let Ok(secs) = s.trim().parse::<i64>() {
            return Ok(Some(Timestamp::from_unix_secs(secs)));
        }
        if let Some(secs) = Timestamp::parse_rfc3339_unix_secs(s) {
            return Ok(Some(Timestamp::from_unix_secs(secs)));
        }
    }
    Err(CaptainError::new(
        ErrorCode::InvalidInput,
        "Invalid run_at timestamp.",
        "Pass a Unix timestamp integer or RFC3339 datetime string.",
    ))
}

pub async fn dispatch_schedule_mcp_tool(
    state: &Arc<AppState>,
    principal: &Principal,
    name: &str,
    args: &Value,
) -> Option<Result<Value, CaptainError>> {
    match name {
        "schedule_list" => Some(
            async {
                let mission_filter = match args.get("mission_id").and_then(Value::as_str) {
                    Some(raw) if !raw.trim().is_empty() => Some(MissionId::parse(raw)?),
                    _ => None,
                };
                let status_filter = match args.get("status").and_then(Value::as_str) {
                    Some(raw) if !raw.trim().is_empty() => Some(ScheduleStatus::parse(raw)?),
                    _ => None,
                };
                let schedules = state.store.list_schedules(
                    principal,
                    mission_filter.as_ref(),
                    status_filter,
                )?;
                serde_json::to_value(ListSchedulesResponse { schedules }).map_err(map_ser_err)
            }
            .await,
        ),
        "schedule_create" => Some(
            async {
                let mission_id = MissionId::parse(req_str(args, "mission_id")?)?;
                let worker_id = match args.get("worker_id").and_then(Value::as_str) {
                    Some(raw) if !raw.trim().is_empty() => Some(WorkerId::parse(raw)?),
                    _ => None,
                };
                let sched_name = req_str(args, "name")?.to_string();
                let prompt = req_str(args, "prompt")?.to_string();
                let in_delay_secs = match (
                    args.get("in_secs").and_then(Value::as_i64),
                    args.get("in_duration").and_then(Value::as_str),
                ) {
                    (Some(_), Some(_)) => {
                        return Err(CaptainError::new(
                            ErrorCode::InvalidInput,
                            "Pass either 'in_secs' or 'in_duration', not both.",
                            "Examples: in_secs=60 or in_duration=\"1m\".",
                        ));
                    }
                    (Some(secs), None) => Some(secs),
                    (None, Some(raw)) => Some(parse_interval_duration(raw)?),
                    (None, None) => None,
                };
                let kind = match args.get("kind").and_then(Value::as_str) {
                    Some(raw) => ScheduleKind::parse(raw)?,
                    None if in_delay_secs.is_some() => ScheduleKind::Once,
                    None => ScheduleKind::parse(req_str(args, "kind")?)?,
                };
                let interval_secs = args.get("interval_secs").and_then(Value::as_i64);
                let cron_expr = args
                    .get("cron_expr")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let tz_offset_mins = args
                    .get("tz_offset_mins")
                    .and_then(Value::as_i64)
                    .map(|v| i32::try_from(v).unwrap_or(i32::MAX));
                let tz_label = args
                    .get("tz_label")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let explicit_run_at = parse_optional_timestamp(args.get("run_at"))?;
                let run_at = if let Some(delay) = in_delay_secs {
                    if explicit_run_at.is_some() {
                        return Err(CaptainError::new(
                            ErrorCode::InvalidInput,
                            "Pass either 'run_at' or 'in_secs'/'in_duration', not both.",
                            "Use in_secs or in_duration for a relative one-shot delay, or run_at for an absolute timestamp.",
                        ));
                    }
                    if !(5..=MAX_INTERVAL_SECS).contains(&delay) {
                        return Err(CaptainError::new(
                            ErrorCode::InvalidInput,
                            format!("Relative delay ({delay}s) must be between 5s and {MAX_INTERVAL_SECS}s."),
                            "Pass a delay between 5s and 30d (for example 60 or \"1m\").",
                        ));
                    }
                    Some(Timestamp::from_unix_secs(
                        state.store.now().unix_secs().saturating_add(delay),
                    ))
                } else {
                    explicit_run_at
                };
                let overlap_policy = match args.get("overlap_policy").and_then(Value::as_str) {
                    Some(raw) => Some(OverlapPolicy::parse(raw)?),
                    None => None,
                };

                let req = CreateScheduleRequest {
                    mission_id,
                    worker_id,
                    name: sched_name,
                    prompt,
                    kind,
                    interval_secs,
                    cron_expr,
                    tz_offset_mins,
                    tz_label,
                    run_at,
                    overlap_policy,
                };
                let created = state.store.create_schedule(principal, &req)?;
                state.supervisor.publish_latest_events(principal, 0);
                serde_json::to_value(with_preview(&state.store, created)).map_err(map_ser_err)
            }
            .await,
        ),
        "schedule_update" => Some(
            async {
                let sid = ScheduleId::parse(req_str(args, "schedule_id")?)?;
                let worker_id = match args.get("worker_id") {
                    None => None,
                    Some(Value::Null) => Some(None),
                    Some(Value::String(raw)) if raw.trim().is_empty() => Some(None),
                    Some(Value::String(raw)) => Some(Some(WorkerId::parse(raw)?)),
                    Some(_) => {
                        return Err(CaptainError::new(
                            ErrorCode::InvalidInput,
                            "worker_id must be a string or null.",
                            "Pass a valid crewmate ID or null to target the Captain.",
                        ));
                    }
                };
                let kind = match args.get("kind").and_then(Value::as_str) {
                    Some(raw) => Some(ScheduleKind::parse(raw)?),
                    None => None,
                };
                let overlap_policy = match args.get("overlap_policy").and_then(Value::as_str) {
                    Some(raw) => Some(OverlapPolicy::parse(raw)?),
                    None => None,
                };
                let req = UpdateScheduleRequest {
                    worker_id,
                    name: args
                        .get("name")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    prompt: args
                        .get("prompt")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    kind,
                    interval_secs: args.get("interval_secs").and_then(Value::as_i64),
                    cron_expr: args
                        .get("cron_expr")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    tz_offset_mins: args
                        .get("tz_offset_mins")
                        .and_then(Value::as_i64)
                        .map(|v| i32::try_from(v).unwrap_or(i32::MAX)),
                    tz_label: args
                        .get("tz_label")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    run_at: parse_optional_timestamp(args.get("run_at"))?,
                    overlap_policy,
                };
                let updated = state.store.update_schedule(principal, &sid, &req)?;
                state.supervisor.publish_latest_events(principal, 0);
                serde_json::to_value(with_preview(&state.store, updated)).map_err(map_ser_err)
            }
            .await,
        ),
        "schedule_pause" => Some(
            async {
                let sid = ScheduleId::parse(req_str(args, "schedule_id")?)?;
                let updated =
                    state
                        .store
                        .set_schedule_status(principal, &sid, ScheduleStatus::Paused)?;
                state.supervisor.publish_latest_events(principal, 0);
                serde_json::to_value(with_preview(&state.store, updated)).map_err(map_ser_err)
            }
            .await,
        ),
        "schedule_resume" => Some(
            async {
                let sid = ScheduleId::parse(req_str(args, "schedule_id")?)?;
                let updated =
                    state
                        .store
                        .set_schedule_status(principal, &sid, ScheduleStatus::Active)?;
                state.supervisor.publish_latest_events(principal, 0);
                serde_json::to_value(with_preview(&state.store, updated)).map_err(map_ser_err)
            }
            .await,
        ),
        "schedule_run_now" => Some(
            async {
                let sid = ScheduleId::parse(req_str(args, "schedule_id")?)?;
                let res = execute_run_now(&state.store, &state.supervisor, principal, &sid).await?;
                serde_json::to_value(res).map_err(map_ser_err)
            }
            .await,
        ),
        "schedule_delete" => Some(
            async {
                let sid = ScheduleId::parse(req_str(args, "schedule_id")?)?;
                let deleted = state.store.delete_schedule(principal, &sid)?;
                state.supervisor.publish_latest_events(principal, 0);
                Ok(json!({ "deleted": true, "schedule": deleted }))
            }
            .await,
        ),
        "schedule_runs" => Some(
            async {
                let sid = ScheduleId::parse(req_str(args, "schedule_id")?)?;
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .and_then(|v| usize::try_from(v).ok())
                    .unwrap_or(30);
                let runs = state.store.list_schedule_runs(principal, &sid, limit)?;
                serde_json::to_value(ListScheduleRunsResponse { runs }).map_err(map_ser_err)
            }
            .await,
        ),
        _ => None,
    }
}

#[must_use]
pub fn schedule_mcp_tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "name": "schedule_list",
            "description": "List daemon-owned scheduled prompts (timers) in the workspace, optionally filtered by mission_id and status.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mission_id": { "type": "string" },
                    "status": { "type": "string", "enum": ["active", "paused", "completed"] }
                }
            }
        }),
        json!({
            "name": "schedule_create",
            "description": "Create a recurring (interval or 5-field cron) or one-shot scheduled prompt that wakes a Captain or Crewmate.",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id", "name", "prompt", "kind"],
                "properties": {
                    "mission_id": { "type": "string" },
                    "worker_id": { "type": "string" },
                    "name": { "type": "string" },
                    "prompt": { "type": "string" },
                    "kind": { "type": "string", "enum": ["interval", "cron", "once"] },
                    "interval_secs": { "type": "integer", "minimum": 60 },
                    "cron_expr": { "type": "string" },
                    "tz_offset_mins": { "type": "integer", "minimum": -720, "maximum": 840 },
                    "tz_label": { "type": "string" },
                    "run_at": { "oneOf": [{ "type": "integer" }, { "type": "string" }] },
                    "in_secs": { "type": "integer", "minimum": 5, "description": "Relative one-shot delay in seconds from now (sets kind=once)." },
                    "in_duration": { "type": "string", "description": "Relative one-shot delay string such as 30s, 1m, 5m, or 2h (sets kind=once)." },
                    "overlap_policy": { "type": "string", "enum": ["skip_if_busy", "queue"] }
                }
            }
        }),
        json!({
            "name": "schedule_update",
            "description": "Update an existing scheduled prompt's target, prompt, cadence, timezone, or overlap policy.",
            "inputSchema": {
                "type": "object",
                "required": ["schedule_id"],
                "properties": {
                    "schedule_id": { "type": "string" },
                    "worker_id": { "type": ["string", "null"] },
                    "name": { "type": "string" },
                    "prompt": { "type": "string" },
                    "kind": { "type": "string", "enum": ["interval", "cron", "once"] },
                    "interval_secs": { "type": "integer", "minimum": 60 },
                    "cron_expr": { "type": "string" },
                    "tz_offset_mins": { "type": "integer", "minimum": -720, "maximum": 840 },
                    "tz_label": { "type": "string" },
                    "run_at": { "oneOf": [{ "type": "integer" }, { "type": "string" }] },
                    "in_secs": { "type": "integer", "minimum": 5, "description": "Relative one-shot delay in seconds from now (sets kind=once)." },
                    "in_duration": { "type": "string", "description": "Relative one-shot delay string such as 30s, 1m, 5m, or 2h (sets kind=once)." },
                    "overlap_policy": { "type": "string", "enum": ["skip_if_busy", "queue"] }
                }
            }
        }),
        json!({
            "name": "schedule_pause",
            "description": "Pause an active scheduled prompt so it stops firing automatically.",
            "inputSchema": {
                "type": "object",
                "required": ["schedule_id"],
                "properties": { "schedule_id": { "type": "string" } }
            }
        }),
        json!({
            "name": "schedule_resume",
            "description": "Resume a paused scheduled prompt and recompute its next fire time strictly in the future.",
            "inputSchema": {
                "type": "object",
                "required": ["schedule_id"],
                "properties": { "schedule_id": { "type": "string" } }
            }
        }),
        json!({
            "name": "schedule_run_now",
            "description": "Trigger a scheduled prompt immediately as a manual run without disturbing its next scheduled slot.",
            "inputSchema": {
                "type": "object",
                "required": ["schedule_id"],
                "properties": { "schedule_id": { "type": "string" } }
            }
        }),
        json!({
            "name": "schedule_delete",
            "description": "Permanently delete a scheduled prompt and its run history.",
            "inputSchema": {
                "type": "object",
                "required": ["schedule_id"],
                "properties": { "schedule_id": { "type": "string" } }
            }
        }),
        json!({
            "name": "schedule_runs",
            "description": "Inspect bounded recent execution history for a scheduled prompt.",
            "inputSchema": {
                "type": "object",
                "required": ["schedule_id"],
                "properties": {
                    "schedule_id": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
                }
            }
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RuntimeMode;
    use helmroom_core::clock::FixedClock;
    use helmroom_core::provider::ProviderPlan;
    use helmroom_core::types::{AgentRunStatus, WorkspaceId};

    #[tokio::test]
    async fn a_one_shot_timer_is_delivered_even_when_its_target_is_busy() {
        let start = 1_760_000_000;
        let tmp = tempfile::tempdir().expect("tempdir");
        let clock = Arc::new(FixedClock::new(start));
        let store = Arc::new(
            CaptainStore::open_with_clock(
                tmp.path().join("captain.db"),
                Arc::clone(&clock) as Arc<dyn helmroom_core::clock::Clock>,
            )
            .expect("store"),
        );
        let sup = Arc::new(Supervisor::new(
            Arc::clone(&store),
            RuntimeMode::SimulatedDemo,
            "http://127.0.0.1:0".to_string(),
        ));
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "operator");
        let mission = store
            .create_mission(&op, "Cap", "Goal", "", "main", ProviderPlan::Claude)
            .expect("mission");
        let once = store
            .create_schedule(
                &op,
                &CreateScheduleRequest {
                    mission_id: mission.id.clone(),
                    worker_id: None,
                    name: "Wake".to_string(),
                    prompt: "Check the build".to_string(),
                    kind: ScheduleKind::Once,
                    interval_secs: None,
                    cron_expr: None,
                    tz_offset_mins: Some(0),
                    tz_label: None,
                    run_at: Some(Timestamp::from_unix_secs(start + 60)),
                    overlap_policy: None,
                },
            )
            .expect("schedule");
        assert_eq!(once.overlap_policy, OverlapPolicy::SkipIfBusy);
        let mut busy = AgentRunStatus::idle(
            ProviderPlan::Claude,
            "m",
            true,
            Timestamp::from_unix_secs(start),
        );
        busy.phase = "thinking".to_string();
        sup.set_run_state(&ws, &mission.id, None, busy);
        clock.set(start + 60);
        assert_eq!(run_scheduler_tick(&store, &sup).await, 1);
        let after = store.get_schedule(&op, &once.id).expect("schedule");
        assert_eq!(after.last_run_status, Some(ScheduleRunOutcome::Dispatched));
        assert_eq!(after.run_count, 1);
        clock.set(start + 120);
        assert_eq!(run_scheduler_tick(&store, &sup).await, 0, "fires once");
    }
}
