use std::collections::{BTreeMap, BTreeSet};

use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::clock::Timestamp;
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::schedules::{
    CreateScheduleRequest, MAX_ACTIVE_SCHEDULES_PER_MISSION, MIN_INTERVAL_SECS, OverlapPolicy,
    ScheduleId, ScheduleKind, ScheduleRun, ScheduleRunId, ScheduleRunOutcome, ScheduleStatus,
    ScheduledPrompt, UpdateScheduleRequest, next_fire_for_spec, validate_schedule_spec,
};
use helmroom_core::security::{MAX_MESSAGE_BODY_BYTES, sanitize_user_text};
use helmroom_core::types::{
    ChatMessage, ChatRelation, MissionId, MissionStatus, WorkerId, WorkspaceId,
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use uuid::Uuid;

use crate::db::{
    CaptainStore, insert_audit_tx, insert_event_tx, is_unique_violation, map_sql_err,
    truncate_chars, verify_principal_alive_tx,
};

pub const COMPLETED_SCHEDULE_RETENTION_SECS: i64 = 24 * 60 * 60;

const SCHEDULE_SELECT_COLS: &str = "id, workspace_id, mission_id, worker_id, name, prompt, kind, interval_secs, cron_expr, tz_offset_mins, tz_label, run_at, overlap_policy, status, next_run_at, last_run_at, last_run_status, last_error, run_count, created_by, created_at, updated_at";

const SCHEDULE_RUN_SELECT_COLS: &str = "id, workspace_id, schedule_id, scheduled_for, fired_at, outcome, detail, chat_message_id, created_at";

#[derive(Debug, Clone)]
pub struct ClaimedScheduleFiring {
    pub run_id: ScheduleRunId,
    pub schedule: ScheduledPrompt,
    pub scheduled_for: Timestamp,
}

fn new_schedule_id() -> ScheduleId {
    let raw = format!("sch-{}", &Uuid::new_v4().simple().to_string()[..8]);
    ScheduleId::parse(&raw)
        .unwrap_or_else(|_| ScheduleId::parse("sch-00000000").unwrap_or_else(|_| unreachable!()))
}

fn new_schedule_run_id() -> ScheduleRunId {
    let raw = format!("srun-{}", &Uuid::new_v4().simple().to_string()[..8]);
    ScheduleRunId::parse(&raw).unwrap_or_else(|_| {
        ScheduleRunId::parse("srun-00000000").unwrap_or_else(|_| unreachable!())
    })
}

fn map_schedule_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<ScheduledPrompt, CaptainError>> {
    let id: String = r.get(0)?;
    let ws: String = r.get(1)?;
    let mid: String = r.get(2)?;
    let wid: Option<String> = r.get(3)?;
    let name: String = r.get(4)?;
    let prompt: String = r.get(5)?;
    let kind_s: String = r.get(6)?;
    let interval_secs: Option<i64> = r.get(7)?;
    let cron_expr: Option<String> = r.get(8)?;
    let tz_offset_mins: i32 = r.get(9)?;
    let tz_label: String = r.get(10)?;
    let run_at: Option<i64> = r.get(11)?;
    let overlap_s: String = r.get(12)?;
    let status_s: String = r.get(13)?;
    let next_run_at: Option<i64> = r.get(14)?;
    let last_run_at: Option<i64> = r.get(15)?;
    let last_run_status_s: Option<String> = r.get(16)?;
    let last_error: String = r.get(17)?;
    let run_count_i: i64 = r.get(18)?;
    let created_by: String = r.get(19)?;
    let created_at: i64 = r.get(20)?;
    let updated_at: i64 = r.get(21)?;

    Ok((|| {
        Ok(ScheduledPrompt {
            id: ScheduleId::parse(&id)?,
            workspace_id: WorkspaceId::parse(&ws)?,
            mission_id: MissionId::parse(&mid)?,
            worker_id: match wid {
                Some(w) if !w.is_empty() => Some(WorkerId::parse(&w)?),
                _ => None,
            },
            name,
            prompt,
            kind: ScheduleKind::parse(&kind_s)?,
            interval_secs,
            cron_expr,
            tz_offset_mins,
            tz_label,
            run_at: run_at.map(Timestamp::from_unix_secs),
            overlap_policy: OverlapPolicy::parse(&overlap_s)?,
            status: ScheduleStatus::parse(&status_s)?,
            next_run_at: next_run_at.map(Timestamp::from_unix_secs),
            last_run_at: last_run_at.map(Timestamp::from_unix_secs),
            last_run_status: match last_run_status_s {
                Some(s) if !s.is_empty() => Some(ScheduleRunOutcome::parse(&s)?),
                _ => None,
            },
            last_error,
            run_count: u64::try_from(run_count_i.max(0)).unwrap_or(0),
            created_by,
            created_at: Timestamp::from_unix_secs(created_at),
            updated_at: Timestamp::from_unix_secs(updated_at),
        })
    })())
}

fn map_schedule_run_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<ScheduleRun, CaptainError>> {
    let id: String = r.get(0)?;
    let ws: String = r.get(1)?;
    let sid: String = r.get(2)?;
    let scheduled_for: i64 = r.get(3)?;
    let fired_at: i64 = r.get(4)?;
    let outcome_s: String = r.get(5)?;
    let detail: String = r.get(6)?;
    let chat_message_id: Option<String> = r.get(7)?;
    let created_at: i64 = r.get(8)?;

    Ok((|| {
        Ok(ScheduleRun {
            id: ScheduleRunId::parse(&id)?,
            workspace_id: WorkspaceId::parse(&ws)?,
            schedule_id: ScheduleId::parse(&sid)?,
            scheduled_for: Timestamp::from_unix_secs(scheduled_for),
            fired_at: Timestamp::from_unix_secs(fired_at),
            outcome: ScheduleRunOutcome::parse(&outcome_s)?,
            detail,
            chat_message_id,
            created_at: Timestamp::from_unix_secs(created_at),
        })
    })())
}

fn load_worker_parent_map_tx(
    tx: &Transaction<'_>,
    workspace_id: &WorkspaceId,
    mission_id: &MissionId,
) -> Result<BTreeMap<WorkerId, Option<WorkerId>>, CaptainError> {
    let mut stmt = tx
        .prepare(
            "SELECT id, parent_worker_id FROM workers WHERE workspace_id = ?1 AND mission_id = ?2",
        )
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map(params![workspace_id.as_str(), mission_id.as_str()], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })
        .map_err(map_sql_err)?;
    let mut parents = BTreeMap::new();
    for row in rows {
        let (id_s, parent_s) = row.map_err(map_sql_err)?;
        let wid = WorkerId::parse(&id_s)?;
        let parent = match parent_s {
            Some(p) if !p.is_empty() => Some(WorkerId::parse(&p)?),
            _ => None,
        };
        parents.insert(wid, parent);
    }
    Ok(parents)
}

fn is_within_worker_subtree(
    parents: &BTreeMap<WorkerId, Option<WorkerId>>,
    own_worker: &WorkerId,
    target_worker: &WorkerId,
) -> bool {
    if own_worker == target_worker {
        return true;
    }
    let mut cur = parents.get(target_worker).and_then(Clone::clone);
    let mut seen = BTreeSet::new();
    while let Some(pid) = cur {
        if &pid == own_worker {
            return true;
        }
        if !seen.insert(pid.clone()) {
            break;
        }
        cur = parents.get(&pid).and_then(Clone::clone);
    }
    false
}

fn authorize_schedule_access_tx(
    tx: &Transaction<'_>,
    principal: &Principal,
    mission_id: &MissionId,
    target_worker_id: Option<&WorkerId>,
    is_write: bool,
) -> Result<(), CaptainError> {
    if principal.actor_type != ActorType::System {
        if is_write {
            principal.require_scope(Scope::ChatSend)?;
        } else {
            principal.require_scope(Scope::MissionRead)?;
        }
    }
    principal.require_mission_access(mission_id)?;
    if principal.actor_type == ActorType::Worker {
        let Some(own_worker) = &principal.worker_scope else {
            return Err(CaptainError::new(
                ErrorCode::Forbidden,
                "Crewmate token lacks worker_scope binding.",
                "Use a properly scoped crewmate token or manage schedules from the Captain.",
            ));
        };
        let Some(target_w) = target_worker_id else {
            return Err(CaptainError::new(
                ErrorCode::Forbidden,
                format!(
                    "Crewmate '{}' cannot manage schedules targeting the Captain outside its own subtree.",
                    own_worker.as_str()
                ),
                "Target yourself or one of your descendant crewmates, or ask the Captain to create this timer.",
            ));
        };
        let parents = load_worker_parent_map_tx(tx, &principal.workspace_id, mission_id)?;
        if !is_within_worker_subtree(&parents, own_worker, target_w) {
            return Err(CaptainError::new(
                ErrorCode::Forbidden,
                format!(
                    "Crewmate '{}' cannot manage schedules targeting '{}' outside its own subtree.",
                    own_worker.as_str(),
                    target_w.as_str()
                ),
                "Only schedules targeting yourself or your descendant crewmates are permitted.",
            ));
        }
    }
    Ok(())
}

fn verify_target_exists_tx(
    tx: &Transaction<'_>,
    workspace_id: &WorkspaceId,
    mission_id: &MissionId,
    worker_id: Option<&WorkerId>,
) -> Result<(), CaptainError> {
    let status_s: Option<String> = tx
        .query_row(
            "SELECT status FROM missions WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id.as_str(), mission_id.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sql_err)?;
    let Some(status_raw) = status_s else {
        return Err(CaptainError::new(
            ErrorCode::NotFound,
            format!("Captain '{}' not found.", mission_id.as_str()),
            "Run `helmroom mission list` to see active Captains.",
        ));
    };
    if MissionStatus::parse(&status_raw)? != MissionStatus::Active {
        return Err(CaptainError::new(
            ErrorCode::Conflict,
            format!(
                "Captain '{}' is archived and cannot receive scheduled prompts.",
                mission_id.as_str()
            ),
            "Target an active Captain.",
        ));
    }
    if let Some(wid) = worker_id {
        let w_mission: Option<String> = tx
            .query_row(
                "SELECT mission_id FROM workers WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id.as_str(), wid.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        match w_mission {
            None => {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Crewmate '{}' not found.", wid.as_str()),
                    "Run `helmroom crewmate list` to see valid crewmate IDs.",
                ));
            }
            Some(wm) if wm != mission_id.as_str() => {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!(
                        "Crewmate '{}' does not belong to Captain '{}'.",
                        wid.as_str(),
                        mission_id.as_str()
                    ),
                    "Pass the matching mission_id for the target crewmate.",
                ));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

fn count_active_schedules_tx(
    tx: &Transaction<'_>,
    workspace_id: &WorkspaceId,
    mission_id: &MissionId,
) -> Result<usize, CaptainError> {
    let count: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM scheduled_prompts WHERE workspace_id = ?1 AND mission_id = ?2 AND status = 'active'",
            params![workspace_id.as_str(), mission_id.as_str()],
            |r| r.get(0),
        )
        .map_err(map_sql_err)?;
    Ok(usize::try_from(count.max(0)).unwrap_or(0))
}

fn fetch_schedule_tx(
    tx: &Transaction<'_>,
    workspace_id: &WorkspaceId,
    schedule_id: &ScheduleId,
) -> Result<ScheduledPrompt, CaptainError> {
    let sql = format!(
        "SELECT {SCHEDULE_SELECT_COLS} FROM scheduled_prompts WHERE workspace_id = ?1 AND id = ?2"
    );
    let row = tx
        .query_row(
            &sql,
            params![workspace_id.as_str(), schedule_id.as_str()],
            map_schedule_row,
        )
        .optional()
        .map_err(map_sql_err)?;
    match row {
        Some(res) => res,
        None => Err(CaptainError::new(
            ErrorCode::NotFound,
            format!("Schedule '{}' not found.", schedule_id.as_str()),
            "Run `helmroom schedule list` to inspect active timers.",
        )),
    }
}

impl CaptainStore {
    pub fn create_schedule(
        &self,
        principal: &Principal,
        req: &CreateScheduleRequest,
    ) -> Result<ScheduledPrompt, CaptainError> {
        self.create_schedule_with_min_interval(principal, req, MIN_INTERVAL_SECS)
    }

    pub fn create_schedule_with_min_interval(
        &self,
        principal: &Principal,
        req: &CreateScheduleRequest,
        min_interval_secs: i64,
    ) -> Result<ScheduledPrompt, CaptainError> {
        let now = self.clock_now();
        let spec = validate_schedule_spec(
            &req.name,
            &req.prompt,
            req.kind,
            req.interval_secs,
            req.cron_expr.as_deref(),
            req.tz_offset_mins,
            req.tz_label.as_deref(),
            req.run_at,
            req.overlap_policy,
            now.unix_secs(),
            true,
            min_interval_secs,
        )?;

        let mut conn = self.lock_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        verify_target_exists_tx(
            &tx,
            &principal.workspace_id,
            &req.mission_id,
            req.worker_id.as_ref(),
        )?;
        authorize_schedule_access_tx(
            &tx,
            principal,
            &req.mission_id,
            req.worker_id.as_ref(),
            true,
        )?;

        let active_count =
            count_active_schedules_tx(&tx, &principal.workspace_id, &req.mission_id)?;
        if active_count >= MAX_ACTIVE_SCHEDULES_PER_MISSION {
            return Err(CaptainError::new(
                ErrorCode::Conflict,
                format!(
                    "Captain '{}' already has the maximum of {MAX_ACTIVE_SCHEDULES_PER_MISSION} active scheduled prompts.",
                    req.mission_id.as_str()
                ),
                "Pause or delete an existing schedule before creating a new one.",
            ));
        }

        let id = new_schedule_id();
        let next_run_at = spec.next_run_at;
        tx.execute(
            "INSERT INTO scheduled_prompts (
                id, workspace_id, mission_id, worker_id, name, prompt, kind, interval_secs,
                cron_expr, tz_offset_mins, tz_label, run_at, overlap_policy, status,
                next_run_at, last_run_at, last_run_status, last_error, run_count,
                created_by, created_at, updated_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                ?9, ?10, ?11, ?12, ?13, 'active',
                ?14, NULL, NULL, '', 0,
                ?15, ?16, ?16
            )",
            params![
                id.as_str(),
                principal.workspace_id.as_str(),
                req.mission_id.as_str(),
                req.worker_id.as_ref().map(WorkerId::as_str),
                spec.name,
                spec.prompt,
                spec.kind.as_str(),
                spec.interval_secs,
                spec.cron_expr,
                spec.tz_offset_mins,
                spec.tz_label,
                spec.run_at.map(Timestamp::unix_secs),
                spec.overlap_policy.as_str(),
                next_run_at.map(Timestamp::unix_secs),
                principal.actor_id,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;

        let created = fetch_schedule_tx(&tx, &principal.workspace_id, &id)?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(&created.mission_id),
            created.worker_id.as_ref(),
            principal.actor_type,
            &principal.actor_id,
            "schedule.created",
            &format!("Created timer '{}' ({})", created.name, created.id.as_str()),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "schedule.created",
            created.id.as_str(),
            &format!(
                "Created {} schedule '{}' for mission {}",
                created.kind.as_str(),
                created.name,
                created.mission_id.as_str()
            ),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(created)
    }

    pub fn get_schedule(
        &self,
        principal: &Principal,
        schedule_id: &ScheduleId,
    ) -> Result<ScheduledPrompt, CaptainError> {
        let now = self.clock_now();
        let mut conn = self.read_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let sched = fetch_schedule_tx(&tx, &principal.workspace_id, schedule_id)?;
        authorize_schedule_access_tx(
            &tx,
            principal,
            &sched.mission_id,
            sched.worker_id.as_ref(),
            false,
        )?;
        Ok(sched)
    }

    pub fn authorize_schedule_write(
        &self,
        principal: &Principal,
        schedule_id: &ScheduleId,
    ) -> Result<ScheduledPrompt, CaptainError> {
        let now = self.clock_now();
        let mut conn = self.read_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let sched = fetch_schedule_tx(&tx, &principal.workspace_id, schedule_id)?;
        authorize_schedule_access_tx(
            &tx,
            principal,
            &sched.mission_id,
            sched.worker_id.as_ref(),
            true,
        )?;
        Ok(sched)
    }

    pub fn list_schedules(
        &self,
        principal: &Principal,
        mission_filter: Option<&MissionId>,
        status_filter: Option<ScheduleStatus>,
    ) -> Result<Vec<ScheduledPrompt>, CaptainError> {
        if principal.actor_type != ActorType::System {
            principal.require_scope(Scope::MissionRead)?;
        }
        if let Some(mf) = mission_filter {
            principal.require_mission_access(mf)?;
        }
        let effective_mission = mission_filter.or(principal.mission_scope.as_ref());

        let now = self.clock_now();
        let mut conn = self.read_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let sql = format!(
            "SELECT {SCHEDULE_SELECT_COLS} FROM scheduled_prompts
             WHERE workspace_id = ?1
               AND (?2 IS NULL OR mission_id = ?2)
               AND (?3 IS NULL OR status = ?3)
             ORDER BY
               CASE status WHEN 'active' THEN 0 WHEN 'paused' THEN 1 ELSE 2 END ASC,
               COALESCE(next_run_at, 9223372036854775807) ASC,
               updated_at DESC"
        );
        let mut stmt = tx.prepare(&sql).map_err(map_sql_err)?;
        let rows = stmt
            .query_map(
                params![
                    principal.workspace_id.as_str(),
                    effective_mission.map(MissionId::as_str),
                    status_filter.map(ScheduleStatus::as_str),
                ],
                map_schedule_row,
            )
            .map_err(map_sql_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(map_sql_err)??);
        }
        drop(stmt);

        if principal.actor_type == ActorType::Worker {
            let Some(own_worker) = &principal.worker_scope else {
                return Ok(Vec::new());
            };
            let Some(scoped_mission) = &principal.mission_scope else {
                return Ok(Vec::new());
            };
            let parents = load_worker_parent_map_tx(&tx, &principal.workspace_id, scoped_mission)?;
            out.retain(|s| {
                s.worker_id
                    .as_ref()
                    .is_some_and(|w| is_within_worker_subtree(&parents, own_worker, w))
            });
        }
        Ok(out)
    }

    pub fn update_schedule(
        &self,
        principal: &Principal,
        schedule_id: &ScheduleId,
        req: &UpdateScheduleRequest,
    ) -> Result<ScheduledPrompt, CaptainError> {
        self.update_schedule_with_min_interval(principal, schedule_id, req, MIN_INTERVAL_SECS)
    }

    pub fn update_schedule_with_min_interval(
        &self,
        principal: &Principal,
        schedule_id: &ScheduleId,
        req: &UpdateScheduleRequest,
        min_interval_secs: i64,
    ) -> Result<ScheduledPrompt, CaptainError> {
        let now = self.clock_now();
        let mut conn = self.lock_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let existing = fetch_schedule_tx(&tx, &principal.workspace_id, schedule_id)?;
        authorize_schedule_access_tx(
            &tx,
            principal,
            &existing.mission_id,
            existing.worker_id.as_ref(),
            true,
        )?;

        let new_worker_id = match &req.worker_id {
            Some(explicit) => explicit.clone(),
            None => existing.worker_id.clone(),
        };
        if new_worker_id != existing.worker_id {
            verify_target_exists_tx(
                &tx,
                &principal.workspace_id,
                &existing.mission_id,
                new_worker_id.as_ref(),
            )?;
            authorize_schedule_access_tx(
                &tx,
                principal,
                &existing.mission_id,
                new_worker_id.as_ref(),
                true,
            )?;
        }

        let new_kind = req.kind.unwrap_or(existing.kind);
        let new_name = req.name.as_deref().unwrap_or(&existing.name);
        let new_prompt = req.prompt.as_deref().unwrap_or(&existing.prompt);
        let new_interval = req.interval_secs.or(existing.interval_secs);
        let new_cron = req.cron_expr.as_deref().or(existing.cron_expr.as_deref());
        let new_tz_offset = req.tz_offset_mins.unwrap_or(existing.tz_offset_mins);
        let new_tz_label = match &req.tz_label {
            Some(l) => Some(l.as_str()),
            None if req.tz_offset_mins.is_some() => None,
            None => Some(existing.tz_label.as_str()),
        };
        let new_run_at = req.run_at.or(existing.run_at);
        let new_overlap = req.overlap_policy.unwrap_or(existing.overlap_policy);

        let schedule_timing_changed = req.kind.is_some()
            || req.interval_secs.is_some()
            || req.cron_expr.is_some()
            || req.tz_offset_mins.is_some()
            || req.run_at.is_some();

        let require_future_once = existing.status == ScheduleStatus::Active
            || (existing.status == ScheduleStatus::Completed && schedule_timing_changed);

        let spec = validate_schedule_spec(
            new_name,
            new_prompt,
            new_kind,
            new_interval,
            new_cron,
            Some(new_tz_offset),
            new_tz_label,
            new_run_at,
            Some(new_overlap),
            now.unix_secs(),
            require_future_once,
            min_interval_secs,
        )?;

        let timing_unchanged = existing.next_run_at.is_some()
            && spec.kind == existing.kind
            && spec.interval_secs == existing.interval_secs
            && spec.cron_expr == existing.cron_expr
            && spec.tz_offset_mins == existing.tz_offset_mins
            && spec.run_at == existing.run_at;

        let (new_status, new_next_run_at) = match existing.status {
            // why: saving a new name or prompt must not push the next run back
            ScheduleStatus::Active if timing_unchanged => {
                (ScheduleStatus::Active, existing.next_run_at)
            }
            ScheduleStatus::Active => (ScheduleStatus::Active, spec.next_run_at),
            ScheduleStatus::Paused => (ScheduleStatus::Paused, None),
            ScheduleStatus::Completed => {
                if schedule_timing_changed && spec.next_run_at.is_some() {
                    let active_count = count_active_schedules_tx(
                        &tx,
                        &principal.workspace_id,
                        &existing.mission_id,
                    )?;
                    if active_count >= MAX_ACTIVE_SCHEDULES_PER_MISSION {
                        return Err(CaptainError::new(
                            ErrorCode::Conflict,
                            format!(
                                "Captain '{}' already has the maximum of {MAX_ACTIVE_SCHEDULES_PER_MISSION} active scheduled prompts.",
                                existing.mission_id.as_str()
                            ),
                            "Pause or delete an existing schedule before reactivating this one.",
                        ));
                    }
                    (ScheduleStatus::Active, spec.next_run_at)
                } else {
                    (ScheduleStatus::Completed, None)
                }
            }
        };

        tx.execute(
            "UPDATE scheduled_prompts
             SET worker_id = ?1, name = ?2, prompt = ?3, kind = ?4, interval_secs = ?5,
                 cron_expr = ?6, tz_offset_mins = ?7, tz_label = ?8, run_at = ?9,
                 overlap_policy = ?10, status = ?11, next_run_at = ?12, last_error = '',
                 updated_at = ?13
             WHERE workspace_id = ?14 AND id = ?15",
            params![
                new_worker_id.as_ref().map(WorkerId::as_str),
                spec.name,
                spec.prompt,
                spec.kind.as_str(),
                spec.interval_secs,
                spec.cron_expr,
                spec.tz_offset_mins,
                spec.tz_label,
                spec.run_at.map(Timestamp::unix_secs),
                spec.overlap_policy.as_str(),
                new_status.as_str(),
                new_next_run_at.map(Timestamp::unix_secs),
                now.unix_secs(),
                principal.workspace_id.as_str(),
                schedule_id.as_str(),
            ],
        )
        .map_err(map_sql_err)?;

        let updated = fetch_schedule_tx(&tx, &principal.workspace_id, schedule_id)?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(&updated.mission_id),
            updated.worker_id.as_ref(),
            principal.actor_type,
            &principal.actor_id,
            "schedule.updated",
            &format!("Updated timer '{}'", updated.name),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "schedule.updated",
            updated.id.as_str(),
            &format!("Updated schedule '{}'", updated.name),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(updated)
    }

    pub fn set_schedule_status(
        &self,
        principal: &Principal,
        schedule_id: &ScheduleId,
        target_status: ScheduleStatus,
    ) -> Result<ScheduledPrompt, CaptainError> {
        let now = self.clock_now();
        let mut conn = self.lock_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let existing = fetch_schedule_tx(&tx, &principal.workspace_id, schedule_id)?;
        authorize_schedule_access_tx(
            &tx,
            principal,
            &existing.mission_id,
            existing.worker_id.as_ref(),
            true,
        )?;

        let (next_run_at, audit_action) = match target_status {
            ScheduleStatus::Paused => {
                if existing.status == ScheduleStatus::Completed {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidTransition,
                        "Completed schedule cannot be paused.",
                        "Edit the schedule to reschedule it or create a new timer.",
                    ));
                }
                (None, "schedule.paused")
            }
            ScheduleStatus::Active => {
                if existing.status == ScheduleStatus::Completed {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidTransition,
                        "Completed one-shot schedule cannot be resumed without a new future run_at.",
                        "Update the schedule with a future run_at timestamp or switch it to recurring.",
                    ));
                }
                if existing.status != ScheduleStatus::Active {
                    let active_count = count_active_schedules_tx(
                        &tx,
                        &principal.workspace_id,
                        &existing.mission_id,
                    )?;
                    if active_count >= MAX_ACTIVE_SCHEDULES_PER_MISSION {
                        return Err(CaptainError::new(
                            ErrorCode::Conflict,
                            format!(
                                "Captain '{}' already has the maximum of {MAX_ACTIVE_SCHEDULES_PER_MISSION} active scheduled prompts.",
                                existing.mission_id.as_str()
                            ),
                            "Pause or delete another active timer before resuming this one.",
                        ));
                    }
                }
                verify_target_exists_tx(
                    &tx,
                    &principal.workspace_id,
                    &existing.mission_id,
                    existing.worker_id.as_ref(),
                )?;
                // why: recompute next_run_at strictly after now on resume so paused schedules never burst missed slots
                let recomputed = next_fire_for_spec(
                    existing.kind,
                    existing.interval_secs,
                    existing.cron_expr.as_deref(),
                    existing.tz_offset_mins,
                    existing.run_at,
                    now.unix_secs(),
                    1,
                )?;
                if existing.kind == ScheduleKind::Once && recomputed.is_none() {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        "One-shot run_at timestamp is already in the past.",
                        "Edit the schedule with a future run_at timestamp before resuming.",
                    ));
                }
                (recomputed, "schedule.resumed")
            }
            ScheduleStatus::Completed => (None, "schedule.completed"),
        };

        tx.execute(
            "UPDATE scheduled_prompts
             SET status = ?1, next_run_at = ?2, last_error = CASE WHEN ?1 = 'active' THEN '' ELSE last_error END, updated_at = ?3
             WHERE workspace_id = ?4 AND id = ?5",
            params![
                target_status.as_str(),
                next_run_at,
                now.unix_secs(),
                principal.workspace_id.as_str(),
                schedule_id.as_str(),
            ],
        )
        .map_err(map_sql_err)?;

        let updated = fetch_schedule_tx(&tx, &principal.workspace_id, schedule_id)?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(&updated.mission_id),
            updated.worker_id.as_ref(),
            principal.actor_type,
            &principal.actor_id,
            "schedule.updated",
            &format!(
                "Timer '{}' is now {}",
                updated.name,
                updated.status.as_str()
            ),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            audit_action,
            updated.id.as_str(),
            &format!(
                "Set schedule '{}' to {}",
                updated.name,
                updated.status.as_str()
            ),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(updated)
    }

    pub fn delete_schedule(
        &self,
        principal: &Principal,
        schedule_id: &ScheduleId,
    ) -> Result<ScheduledPrompt, CaptainError> {
        let now = self.clock_now();
        let mut conn = self.lock_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let existing = fetch_schedule_tx(&tx, &principal.workspace_id, schedule_id)?;
        authorize_schedule_access_tx(
            &tx,
            principal,
            &existing.mission_id,
            existing.worker_id.as_ref(),
            true,
        )?;

        tx.execute(
            "DELETE FROM scheduled_prompts WHERE workspace_id = ?1 AND id = ?2",
            params![principal.workspace_id.as_str(), schedule_id.as_str()],
        )
        .map_err(map_sql_err)?;

        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(&existing.mission_id),
            existing.worker_id.as_ref(),
            principal.actor_type,
            &principal.actor_id,
            "schedule.deleted",
            &format!("Deleted timer '{}'", existing.name),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "schedule.deleted",
            existing.id.as_str(),
            &format!("Deleted schedule '{}'", existing.name),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(existing)
    }

    pub fn purge_expired_schedules(&self, now_unix: i64) -> Result<usize, CaptainError> {
        let cutoff = now_unix.saturating_sub(COMPLETED_SCHEDULE_RETENTION_SECS);
        let mut conn = self.lock_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        // why: permanently prune completed and past-due one-shot schedules after 24h and timers whose target was deleted, while preserving active/paused recurring and future one-shot timers
        let deleted = tx
            .execute(
                "DELETE FROM scheduled_prompts
                 WHERE (status = 'completed' AND COALESCE(last_run_at, updated_at, created_at) <= ?1)
                    OR (
                        kind = 'once'
                        AND run_at IS NOT NULL
                        AND run_at <= ?1
                        AND (status = 'completed' OR status = 'paused' OR next_run_at IS NULL)
                    )
                    OR (
                        updated_at <= ?1
                        AND (
                            NOT EXISTS (SELECT 1 FROM missions m WHERE m.workspace_id = scheduled_prompts.workspace_id AND m.id = scheduled_prompts.mission_id)
                            OR (worker_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM workers w WHERE w.workspace_id = scheduled_prompts.workspace_id AND w.id = scheduled_prompts.worker_id))
                        )
                    )",
                params![cutoff],
            )
            .map_err(map_sql_err)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(deleted)
    }

    pub fn claim_due_schedules(
        &self,
        now_unix: i64,
    ) -> Result<Vec<ClaimedScheduleFiring>, CaptainError> {
        let mut conn = self.lock_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;

        let sql = format!(
            "SELECT {SCHEDULE_SELECT_COLS} FROM scheduled_prompts
             WHERE status = 'active' AND next_run_at IS NOT NULL AND next_run_at <= ?1
             ORDER BY next_run_at ASC, id ASC"
        );
        let mut stmt = tx.prepare(&sql).map_err(map_sql_err)?;
        let rows = stmt
            .query_map(params![now_unix], map_schedule_row)
            .map_err(map_sql_err)?;
        let mut due = Vec::new();
        for row in rows {
            due.push(row.map_err(map_sql_err)??);
        }
        drop(stmt);

        let mut claimed = Vec::new();
        for sched in due {
            let Some(scheduled_for) = sched.next_run_at else {
                continue;
            };
            let (next_status, next_run_at) = match sched.kind {
                ScheduleKind::Once => (ScheduleStatus::Completed, None),
                ScheduleKind::Interval | ScheduleKind::Cron => {
                    // why: advance strictly beyond now_unix to prevent catch-up storms after daemon downtime
                    match next_fire_for_spec(
                        sched.kind,
                        sched.interval_secs,
                        sched.cron_expr.as_deref(),
                        sched.tz_offset_mins,
                        sched.run_at,
                        now_unix,
                        1,
                    ) {
                        Ok(next) => (ScheduleStatus::Active, next),
                        Err(_) => (ScheduleStatus::Paused, None),
                    }
                }
            };

            let run_id = new_schedule_run_id();
            let inserted = tx
                .execute(
                    "INSERT OR IGNORE INTO scheduled_prompt_runs (
                        id, workspace_id, schedule_id, scheduled_for, fired_at,
                        outcome, detail, chat_message_id, created_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, 'dispatched', 'Claimed by scheduler', NULL, ?5)",
                    params![
                        run_id.as_str(),
                        sched.workspace_id.as_str(),
                        sched.id.as_str(),
                        scheduled_for.unix_secs(),
                        now_unix,
                    ],
                )
                .map_err(map_sql_err)?;

            tx.execute(
                "UPDATE scheduled_prompts SET status = ?1, next_run_at = ?2, updated_at = ?3
                 WHERE workspace_id = ?4 AND id = ?5",
                params![
                    next_status.as_str(),
                    next_run_at,
                    now_unix,
                    sched.workspace_id.as_str(),
                    sched.id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;

            if inserted == 1 {
                let updated = fetch_schedule_tx(&tx, &sched.workspace_id, &sched.id)?;
                claimed.push(ClaimedScheduleFiring {
                    run_id,
                    schedule: updated,
                    scheduled_for,
                });
            }
        }

        tx.commit().map_err(map_sql_err)?;
        Ok(claimed)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finalize_claimed_schedule_run(
        &self,
        workspace_id: &WorkspaceId,
        schedule_id: &ScheduleId,
        run_id: &ScheduleRunId,
        outcome: ScheduleRunOutcome,
        detail: &str,
        chat_message_id: Option<&str>,
        pause_on_failure: bool,
    ) -> Result<(ScheduledPrompt, ScheduleRun), CaptainError> {
        let now = self.clock_now();
        let clean_detail = truncate_chars(detail.trim(), 512);
        let mut conn = self.lock_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;

        let existing = fetch_schedule_tx(&tx, workspace_id, schedule_id)?;
        tx.execute(
            "UPDATE scheduled_prompt_runs
             SET outcome = ?1, detail = ?2, chat_message_id = ?3, fired_at = ?4
             WHERE workspace_id = ?5 AND id = ?6",
            params![
                outcome.as_str(),
                clean_detail,
                chat_message_id,
                now.unix_secs(),
                workspace_id.as_str(),
                run_id.as_str(),
            ],
        )
        .map_err(map_sql_err)?;

        let inc_count: i64 = i64::from(matches!(
            outcome,
            ScheduleRunOutcome::Dispatched | ScheduleRunOutcome::Manual
        ));
        let last_error = if outcome == ScheduleRunOutcome::Failed {
            clean_detail.as_str()
        } else {
            ""
        };

        if pause_on_failure {
            tx.execute(
                "UPDATE scheduled_prompts
                 SET status = 'paused', next_run_at = NULL, last_run_at = ?1, last_run_status = ?2,
                     last_error = ?3, run_count = run_count + ?4, updated_at = ?1
                 WHERE workspace_id = ?5 AND id = ?6",
                params![
                    now.unix_secs(),
                    outcome.as_str(),
                    last_error,
                    inc_count,
                    workspace_id.as_str(),
                    schedule_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        } else {
            tx.execute(
                "UPDATE scheduled_prompts
                 SET last_run_at = ?1, last_run_status = ?2, last_error = ?3,
                     run_count = run_count + ?4, updated_at = ?1
                 WHERE workspace_id = ?5 AND id = ?6",
                params![
                    now.unix_secs(),
                    outcome.as_str(),
                    last_error,
                    inc_count,
                    workspace_id.as_str(),
                    schedule_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        }

        let updated = fetch_schedule_tx(&tx, workspace_id, schedule_id)?;
        let run_sql = format!(
            "SELECT {SCHEDULE_RUN_SELECT_COLS} FROM scheduled_prompt_runs WHERE workspace_id = ?1 AND id = ?2"
        );
        let run = tx
            .query_row(
                &run_sql,
                params![workspace_id.as_str(), run_id.as_str()],
                map_schedule_run_row,
            )
            .map_err(map_sql_err)??;

        insert_event_tx(
            &tx,
            workspace_id,
            Some(&existing.mission_id),
            existing.worker_id.as_ref(),
            ActorType::System,
            "system:scheduler",
            "schedule.fired",
            &format!(
                "Timer '{}' {}: {}",
                existing.name,
                outcome.as_str(),
                clean_detail
            ),
            now,
        )?;
        if pause_on_failure {
            insert_event_tx(
                &tx,
                workspace_id,
                Some(&existing.mission_id),
                existing.worker_id.as_ref(),
                ActorType::System,
                "system:scheduler",
                "schedule.updated",
                &format!("Timer '{}' paused after failure", existing.name),
                now,
            )?;
        }
        insert_audit_tx(
            &tx,
            workspace_id,
            ActorType::System,
            "system:scheduler",
            "schedule.fired",
            schedule_id.as_str(),
            &format!(
                "Timer '{}' outcome={} {}",
                existing.name,
                outcome.as_str(),
                clean_detail
            ),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok((updated, run))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_schedule_run(
        &self,
        workspace_id: &WorkspaceId,
        schedule_id: &ScheduleId,
        scheduled_for: Timestamp,
        outcome: ScheduleRunOutcome,
        detail: &str,
        chat_message_id: Option<&str>,
        actor_type: ActorType,
        actor_id: &str,
        pause_on_failure: bool,
    ) -> Result<(ScheduledPrompt, ScheduleRun), CaptainError> {
        let now = self.clock_now();
        let clean_detail = truncate_chars(detail.trim(), 512);
        let run_id = new_schedule_run_id();
        let mut conn = self.lock_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;

        let existing = fetch_schedule_tx(&tx, workspace_id, schedule_id)?;
        let insert_res = tx.execute(
            "INSERT INTO scheduled_prompt_runs (
                id, workspace_id, schedule_id, scheduled_for, fired_at,
                outcome, detail, chat_message_id, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?5)",
            params![
                run_id.as_str(),
                workspace_id.as_str(),
                schedule_id.as_str(),
                scheduled_for.unix_secs(),
                now.unix_secs(),
                outcome.as_str(),
                clean_detail,
                chat_message_id,
            ],
        );
        if let Err(err) = insert_res {
            if is_unique_violation(&err) {
                return Err(CaptainError::new(
                    ErrorCode::Conflict,
                    format!(
                        "Schedule '{}' already recorded a firing for slot {}.",
                        schedule_id.as_str(),
                        scheduled_for.unix_secs()
                    ),
                    "Duplicate scheduled slot firings are blocked.",
                ));
            }
            return Err(map_sql_err(err));
        }

        let inc_count: i64 = i64::from(matches!(
            outcome,
            ScheduleRunOutcome::Dispatched | ScheduleRunOutcome::Manual
        ));
        let last_error = if outcome == ScheduleRunOutcome::Failed {
            clean_detail.as_str()
        } else {
            ""
        };
        if pause_on_failure {
            tx.execute(
                "UPDATE scheduled_prompts
                 SET status = 'paused', next_run_at = NULL, last_run_at = ?1, last_run_status = ?2,
                     last_error = ?3, run_count = run_count + ?4, updated_at = ?1
                 WHERE workspace_id = ?5 AND id = ?6",
                params![
                    now.unix_secs(),
                    outcome.as_str(),
                    last_error,
                    inc_count,
                    workspace_id.as_str(),
                    schedule_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        } else {
            tx.execute(
                "UPDATE scheduled_prompts
                 SET last_run_at = ?1, last_run_status = ?2, last_error = ?3,
                     run_count = run_count + ?4, updated_at = ?1
                 WHERE workspace_id = ?5 AND id = ?6",
                params![
                    now.unix_secs(),
                    outcome.as_str(),
                    last_error,
                    inc_count,
                    workspace_id.as_str(),
                    schedule_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        }

        let updated = fetch_schedule_tx(&tx, workspace_id, schedule_id)?;
        let run = ScheduleRun {
            id: run_id,
            workspace_id: workspace_id.clone(),
            schedule_id: schedule_id.clone(),
            scheduled_for,
            fired_at: now,
            outcome,
            detail: clean_detail.clone(),
            chat_message_id: chat_message_id.map(ToString::to_string),
            created_at: now,
        };

        insert_event_tx(
            &tx,
            workspace_id,
            Some(&existing.mission_id),
            existing.worker_id.as_ref(),
            actor_type,
            actor_id,
            "schedule.fired",
            &format!(
                "Timer '{}' {}: {}",
                existing.name,
                outcome.as_str(),
                clean_detail
            ),
            now,
        )?;
        insert_audit_tx(
            &tx,
            workspace_id,
            actor_type,
            actor_id,
            "schedule.fired",
            schedule_id.as_str(),
            &format!(
                "Timer '{}' outcome={} {}",
                existing.name,
                outcome.as_str(),
                clean_detail
            ),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok((updated, run))
    }

    pub fn list_schedule_runs(
        &self,
        principal: &Principal,
        schedule_id: &ScheduleId,
        limit: usize,
    ) -> Result<Vec<ScheduleRun>, CaptainError> {
        let now = self.clock_now();
        let capped = i64::try_from(limit.clamp(1, 200)).unwrap_or(30);
        let mut conn = self.read_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let sched = fetch_schedule_tx(&tx, &principal.workspace_id, schedule_id)?;
        authorize_schedule_access_tx(
            &tx,
            principal,
            &sched.mission_id,
            sched.worker_id.as_ref(),
            false,
        )?;

        let sql = format!(
            "SELECT {SCHEDULE_RUN_SELECT_COLS} FROM scheduled_prompt_runs
             WHERE workspace_id = ?1 AND schedule_id = ?2
             ORDER BY fired_at DESC, created_at DESC, id DESC
             LIMIT ?3"
        );
        let mut stmt = tx.prepare(&sql).map_err(map_sql_err)?;
        let rows = stmt
            .query_map(
                params![
                    principal.workspace_id.as_str(),
                    schedule_id.as_str(),
                    capped
                ],
                map_schedule_run_row,
            )
            .map_err(map_sql_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(map_sql_err)??);
        }
        Ok(out)
    }

    pub fn post_scheduled_chat_prompt(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        target_worker_id: Option<&WorkerId>,
        schedule_name: &str,
        prompt: &str,
    ) -> Result<ChatMessage, CaptainError> {
        let attributed = format!("[Scheduled: {schedule_name}]\n{prompt}");
        let clean_body = sanitize_user_text("body", &attributed, MAX_MESSAGE_BODY_BYTES)?;
        let now = self.clock_now();
        let msg_id = format!("chat-{}", &Uuid::new_v4().simple().to_string()[..10]);
        let sender_name = format!("Scheduled: {}", truncate_chars(schedule_name, 80));

        let mut conn = self.lock_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;

        let mission_row: Option<(String, String)> = tx
            .query_row(
                "SELECT captain_name, status FROM missions WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id.as_str(), mission_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some((cap_name, status_raw)) = mission_row else {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Captain '{}' not found.", mission_id.as_str()),
                "Target Captain was deleted.",
            ));
        };
        if MissionStatus::parse(&status_raw)? != MissionStatus::Active {
            return Err(CaptainError::new(
                ErrorCode::Conflict,
                format!("Captain '{}' is archived.", mission_id.as_str()),
                "Target Captain is no longer active.",
            ));
        }

        let target_name = if let Some(wid) = target_worker_id {
            let w_name: Option<String> = tx
                .query_row(
                    "SELECT CASE WHEN name <> '' THEN name ELSE title END FROM workers WHERE workspace_id = ?1 AND id = ?2 AND mission_id = ?3",
                    params![workspace_id.as_str(), wid.as_str(), mission_id.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sql_err)?;
            let Some(name) = w_name else {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Crewmate '{}' not found.", wid.as_str()),
                    "Target crewmate was deleted.",
                ));
            };
            name
        } else {
            cap_name
        };

        tx.execute(
            "INSERT INTO chat_messages (
                id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id,
                to_worker_id, to_mission_id, sender_name, sender_role, recipient_name,
                relation, body, created_at
            ) VALUES (?1, ?2, ?3, ?4, NULL, NULL, ?4, ?3, ?5, 'human', ?6, 'human_direct', ?7, ?8)",
            params![
                msg_id,
                workspace_id.as_str(),
                mission_id.as_str(),
                target_worker_id.map(WorkerId::as_str),
                sender_name,
                target_name,
                clean_body,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;

        insert_event_tx(
            &tx,
            workspace_id,
            Some(mission_id),
            target_worker_id,
            ActorType::System,
            "system:scheduler",
            "chat.message",
            &format!("{sender_name}: {}", truncate_chars(prompt, 120)),
            now,
        )?;
        let seq = tx.last_insert_rowid();
        self.commit_chat_event(tx, seq, &msg_id, None)?;

        Ok(ChatMessage {
            id: msg_id,
            workspace_id: workspace_id.clone(),
            mission_id: mission_id.clone(),
            room_worker_id: target_worker_id.cloned(),
            from_worker_id: None,
            from_mission_id: None,
            to_worker_id: target_worker_id.cloned(),
            to_mission_id: Some(mission_id.clone()),
            sender_name,
            sender_role: "human".to_string(),
            recipient_name: target_name,
            relation: ChatRelation::HumanDirect,
            body: clean_body,
            attachments: Vec::new(),
            card: None,
            created_at: now,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use helmroom_core::clock::FixedClock;
    use helmroom_core::provider::ProviderPlan;

    use super::*;

    #[test]
    fn claim_due_schedules_is_atomic_idempotent_and_avoids_catchup_storms() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let clock = Arc::new(FixedClock::new(1_760_000_000));
        let clock_dyn: Arc<dyn helmroom_core::clock::Clock> = Arc::clone(&clock) as _;
        let store = CaptainStore::open_with_clock(tmp.path().join("captain.db"), clock_dyn)
            .expect("open store");
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "dub");
        let mission = store
            .create_mission(
                &op,
                "Nova",
                "Check status",
                "",
                "main",
                ProviderPlan::Claude,
            )
            .expect("mission");

        let rec = store
            .create_schedule(
                &op,
                &CreateScheduleRequest {
                    mission_id: mission.id.clone(),
                    worker_id: None,
                    name: "Hourly Pulse".to_string(),
                    prompt: "Summarize fleet status".to_string(),
                    kind: ScheduleKind::Interval,
                    interval_secs: Some(3600),
                    cron_expr: None,
                    tz_offset_mins: Some(0),
                    tz_label: Some("UTC".to_string()),
                    run_at: None,
                    overlap_policy: Some(OverlapPolicy::SkipIfBusy),
                },
            )
            .expect("create interval");
        assert_eq!(
            rec.next_run_at,
            Some(Timestamp::from_unix_secs(1_760_003_600))
        );

        let once = store
            .create_schedule(
                &op,
                &CreateScheduleRequest {
                    mission_id: mission.id,
                    worker_id: None,
                    name: "Launch Check".to_string(),
                    prompt: "Verify rollout".to_string(),
                    kind: ScheduleKind::Once,
                    interval_secs: None,
                    cron_expr: None,
                    tz_offset_mins: Some(0),
                    tz_label: Some("UTC".to_string()),
                    run_at: Some(Timestamp::from_unix_secs(1_760_001_800)),
                    overlap_policy: Some(OverlapPolicy::Queue),
                },
            )
            .expect("create once");

        assert!(
            store
                .claim_due_schedules(1_760_001_000)
                .expect("early")
                .is_empty()
        );

        let long_downtime_now = 1_760_020_000;
        clock.set(long_downtime_now);
        let claimed = store
            .claim_due_schedules(long_downtime_now)
            .expect("claim after downtime");
        assert_eq!(
            claimed.len(),
            2,
            "must claim each schedule once, not a catch-up storm"
        );

        let rec_after = store.get_schedule(&op, &rec.id).expect("get rec");
        assert_eq!(rec_after.status, ScheduleStatus::Active);
        assert_eq!(
            rec_after.next_run_at,
            Some(Timestamp::from_unix_secs(long_downtime_now + 3600)),
            "next_run_at must jump strictly past now_unix"
        );

        let once_after = store.get_schedule(&op, &once.id).expect("get once");
        assert_eq!(once_after.status, ScheduleStatus::Completed);
        assert_eq!(once_after.next_run_at, None);

        let again = store
            .claim_due_schedules(long_downtime_now)
            .expect("second claim");
        assert!(again.is_empty(), "same tick must never double-claim");

        let dup = store.record_schedule_run(
            &ws,
            &rec.id,
            Timestamp::from_unix_secs(1_760_003_600),
            ScheduleRunOutcome::Dispatched,
            "duplicate attempt",
            None,
            ActorType::System,
            "system:test",
            false,
        );
        assert_eq!(
            dup.unwrap_err().code,
            ErrorCode::Conflict,
            "partial unique index must reject duplicate slot"
        );

        let manual = store
            .record_schedule_run(
                &ws,
                &rec.id,
                Timestamp::from_unix_secs(0),
                ScheduleRunOutcome::Manual,
                "manual run 1",
                None,
                ActorType::Operator,
                "dub",
                false,
            )
            .expect("manual run 1");
        let manual2 = store
            .record_schedule_run(
                &ws,
                &rec.id,
                Timestamp::from_unix_secs(0),
                ScheduleRunOutcome::Manual,
                "manual run 2",
                None,
                ActorType::Operator,
                "dub",
                false,
            )
            .expect("manual run 2");
        assert_ne!(
            manual.1.id, manual2.1.id,
            "scheduled_for=0 manual runs never collide"
        );
    }

    #[test]
    fn captain_and_worker_auth_scoping_and_50_timer_cap_enforced() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let clock = Arc::new(FixedClock::new(1_760_000_000));
        let clock_dyn: Arc<dyn helmroom_core::clock::Clock> = Arc::clone(&clock) as _;
        let store = CaptainStore::open_with_clock(tmp.path().join("captain.db"), clock_dyn)
            .expect("open store");
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws, "dub");

        let m1 = store
            .create_mission(&op, "M1", "G1", "", "main", ProviderPlan::Claude)
            .expect("m1");
        let m2 = store
            .create_mission(&op, "M2", "G2", "", "main", ProviderPlan::Claude)
            .expect("m2");

        let (_, cap1_tok) = store
            .mint_token(
                &op,
                "cap1",
                ActorType::Captain,
                "captain:m1",
                Some(&m1.id),
                None,
                Scope::captain_scopes(),
                None,
            )
            .expect("mint cap1");
        let cap1 = store
            .resolve_bearer_token(&cap1_tok)
            .expect("resolve")
            .expect("cap1");

        let w1 = store
            .spawn_worker(&cap1, &m1.id, "W1", "Work", ProviderPlan::Codex)
            .expect("w1");
        let w2 = store
            .spawn_worker(&cap1, &m1.id, "W2", "Sibling", ProviderPlan::Codex)
            .expect("w2");
        let w1_child = store
            .spawn_worker_nested(
                &op,
                &m1.id,
                Some(&w1.id),
                Some("Child"),
                None,
                "Child",
                "Sub",
                ProviderPlan::Codex,
            )
            .expect("w1_child");

        let (_, w1_tok) = store
            .mint_token(
                &op,
                "w1",
                ActorType::Worker,
                "worker:w1",
                Some(&m1.id),
                Some(&w1.id),
                Scope::worker_scopes(),
                None,
            )
            .expect("mint w1");
        let w1_p = store
            .resolve_bearer_token(&w1_tok)
            .expect("resolve")
            .expect("w1");

        let cross_mission = store.create_schedule(
            &cap1,
            &CreateScheduleRequest {
                mission_id: m2.id,
                worker_id: None,
                name: "Bad".to_string(),
                prompt: "Cross mission".to_string(),
                kind: ScheduleKind::Interval,
                interval_secs: Some(300),
                cron_expr: None,
                tz_offset_mins: None,
                tz_label: None,
                run_at: None,
                overlap_policy: None,
            },
        );
        assert_eq!(cross_mission.unwrap_err().code, ErrorCode::Forbidden);

        let worker_to_captain = store.create_schedule(
            &w1_p,
            &CreateScheduleRequest {
                mission_id: m1.id.clone(),
                worker_id: None,
                name: "Bad".to_string(),
                prompt: "Cannot target captain".to_string(),
                kind: ScheduleKind::Interval,
                interval_secs: Some(300),
                cron_expr: None,
                tz_offset_mins: None,
                tz_label: None,
                run_at: None,
                overlap_policy: None,
            },
        );
        assert_eq!(worker_to_captain.unwrap_err().code, ErrorCode::Forbidden);

        let worker_to_sibling = store.create_schedule(
            &w1_p,
            &CreateScheduleRequest {
                mission_id: m1.id.clone(),
                worker_id: Some(w2.id),
                name: "Bad".to_string(),
                prompt: "Cannot target sibling".to_string(),
                kind: ScheduleKind::Interval,
                interval_secs: Some(300),
                cron_expr: None,
                tz_offset_mins: None,
                tz_label: None,
                run_at: None,
                overlap_policy: None,
            },
        );
        assert_eq!(worker_to_sibling.unwrap_err().code, ErrorCode::Forbidden);

        let worker_to_child = store
            .create_schedule(
                &w1_p,
                &CreateScheduleRequest {
                    mission_id: m1.id.clone(),
                    worker_id: Some(w1_child.id),
                    name: "Child Sync".to_string(),
                    prompt: "Report progress".to_string(),
                    kind: ScheduleKind::Interval,
                    interval_secs: Some(300),
                    cron_expr: None,
                    tz_offset_mins: None,
                    tz_label: None,
                    run_at: None,
                    overlap_policy: None,
                },
            )
            .expect("worker may schedule own descendant");
        assert_eq!(worker_to_child.status, ScheduleStatus::Active);

        for idx in 1..MAX_ACTIVE_SCHEDULES_PER_MISSION {
            store
                .create_schedule(
                    &cap1,
                    &CreateScheduleRequest {
                        mission_id: m1.id.clone(),
                        worker_id: None,
                        name: format!("Timer {idx}"),
                        prompt: "Ping".to_string(),
                        kind: ScheduleKind::Interval,
                        interval_secs: Some(300),
                        cron_expr: None,
                        tz_offset_mins: None,
                        tz_label: None,
                        run_at: None,
                        overlap_policy: None,
                    },
                )
                .expect("under cap");
        }
        let over_cap = store.create_schedule(
            &cap1,
            &CreateScheduleRequest {
                mission_id: m1.id,
                worker_id: None,
                name: "Over cap".to_string(),
                prompt: "Ping".to_string(),
                kind: ScheduleKind::Interval,
                interval_secs: Some(300),
                cron_expr: None,
                tz_offset_mins: None,
                tz_label: None,
                run_at: None,
                overlap_policy: None,
            },
        );
        assert_eq!(over_cap.unwrap_err().code, ErrorCode::Conflict);
    }

    #[test]
    fn pause_and_resume_recomputes_next_run_at() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let clock = Arc::new(FixedClock::new(1_760_000_000));
        let clock_dyn: Arc<dyn helmroom_core::clock::Clock> = Arc::clone(&clock) as _;
        let store = CaptainStore::open_with_clock(tmp.path().join("captain.db"), clock_dyn)
            .expect("open store");
        let op = Principal::operator(WorkspaceId::default_workspace(), "dub");
        let m = store
            .create_mission(&op, "Nova", "Goal", "", "main", ProviderPlan::Claude)
            .expect("mission");

        let s = store
            .create_schedule(
                &op,
                &CreateScheduleRequest {
                    mission_id: m.id,
                    worker_id: None,
                    name: "Pulse".to_string(),
                    prompt: "Ping".to_string(),
                    kind: ScheduleKind::Interval,
                    interval_secs: Some(600),
                    cron_expr: None,
                    tz_offset_mins: None,
                    tz_label: None,
                    run_at: None,
                    overlap_policy: None,
                },
            )
            .expect("create");
        assert_eq!(
            s.next_run_at,
            Some(Timestamp::from_unix_secs(1_760_000_600))
        );

        let paused = store
            .set_schedule_status(&op, &s.id, ScheduleStatus::Paused)
            .expect("pause");
        assert_eq!(paused.status, ScheduleStatus::Paused);
        assert_eq!(paused.next_run_at, None);

        clock.advance(5_000);
        let resumed = store
            .set_schedule_status(&op, &s.id, ScheduleStatus::Active)
            .expect("resume");
        assert_eq!(resumed.status, ScheduleStatus::Active);
        assert_eq!(
            resumed.next_run_at,
            Some(Timestamp::from_unix_secs(1_760_005_600))
        );
    }

    #[test]
    fn purge_expired_schedules_retains_under_24h_and_purges_completed_or_past_once_after_24h() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base_ts = 1_760_000_000_i64;
        let clock = Arc::new(FixedClock::new(base_ts));
        let clock_dyn: Arc<dyn helmroom_core::clock::Clock> = Arc::clone(&clock) as _;
        let store = CaptainStore::open_with_clock(tmp.path().join("captain.db"), clock_dyn)
            .expect("open store");
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "dub");
        let m = store
            .create_mission(
                &op,
                "Nova",
                "Retention test",
                "",
                "main",
                ProviderPlan::Claude,
            )
            .expect("mission");

        let once_completed = store
            .create_schedule(
                &op,
                &CreateScheduleRequest {
                    mission_id: m.id.clone(),
                    worker_id: None,
                    name: "Completed Once".to_string(),
                    prompt: "Run once".to_string(),
                    kind: ScheduleKind::Once,
                    interval_secs: None,
                    cron_expr: None,
                    tz_offset_mins: Some(0),
                    tz_label: Some("UTC".to_string()),
                    run_at: Some(Timestamp::from_unix_secs(base_ts + 300)),
                    overlap_policy: Some(OverlapPolicy::SkipIfBusy),
                },
            )
            .expect("once completed");

        let once_paused_past = store
            .create_schedule(
                &op,
                &CreateScheduleRequest {
                    mission_id: m.id.clone(),
                    worker_id: None,
                    name: "Paused Past Once".to_string(),
                    prompt: "Never ran".to_string(),
                    kind: ScheduleKind::Once,
                    interval_secs: None,
                    cron_expr: None,
                    tz_offset_mins: Some(0),
                    tz_label: Some("UTC".to_string()),
                    run_at: Some(Timestamp::from_unix_secs(base_ts + 300)),
                    overlap_policy: Some(OverlapPolicy::SkipIfBusy),
                },
            )
            .expect("once paused past");
        store
            .set_schedule_status(&op, &once_paused_past.id, ScheduleStatus::Paused)
            .expect("pause once");

        let once_future = store
            .create_schedule(
                &op,
                &CreateScheduleRequest {
                    mission_id: m.id.clone(),
                    worker_id: None,
                    name: "Future Once".to_string(),
                    prompt: "Runs in 72h".to_string(),
                    kind: ScheduleKind::Once,
                    interval_secs: None,
                    cron_expr: None,
                    tz_offset_mins: Some(0),
                    tz_label: Some("UTC".to_string()),
                    run_at: Some(Timestamp::from_unix_secs(
                        base_ts + 3 * COMPLETED_SCHEDULE_RETENTION_SECS,
                    )),
                    overlap_policy: Some(OverlapPolicy::Queue),
                },
            )
            .expect("once future");

        let active_interval = store
            .create_schedule(
                &op,
                &CreateScheduleRequest {
                    mission_id: m.id.clone(),
                    worker_id: None,
                    name: "Active Interval".to_string(),
                    prompt: "Recurring active".to_string(),
                    kind: ScheduleKind::Interval,
                    interval_secs: Some(3600),
                    cron_expr: None,
                    tz_offset_mins: Some(0),
                    tz_label: Some("UTC".to_string()),
                    run_at: None,
                    overlap_policy: Some(OverlapPolicy::SkipIfBusy),
                },
            )
            .expect("active interval");

        let paused_interval = store
            .create_schedule(
                &op,
                &CreateScheduleRequest {
                    mission_id: m.id.clone(),
                    worker_id: None,
                    name: "Paused Interval".to_string(),
                    prompt: "Recurring paused".to_string(),
                    kind: ScheduleKind::Interval,
                    interval_secs: Some(3600),
                    cron_expr: None,
                    tz_offset_mins: Some(0),
                    tz_label: Some("UTC".to_string()),
                    run_at: None,
                    overlap_policy: Some(OverlapPolicy::SkipIfBusy),
                },
            )
            .expect("paused interval");
        store
            .set_schedule_status(&op, &paused_interval.id, ScheduleStatus::Paused)
            .expect("pause interval");

        let active_cron = store
            .create_schedule(
                &op,
                &CreateScheduleRequest {
                    mission_id: m.id.clone(),
                    worker_id: None,
                    name: "Active Cron".to_string(),
                    prompt: "Cron active".to_string(),
                    kind: ScheduleKind::Cron,
                    interval_secs: None,
                    cron_expr: Some("0 9 * * *".to_string()),
                    tz_offset_mins: Some(0),
                    tz_label: Some("UTC".to_string()),
                    run_at: None,
                    overlap_policy: Some(OverlapPolicy::SkipIfBusy),
                },
            )
            .expect("active cron");

        let paused_cron = store
            .create_schedule(
                &op,
                &CreateScheduleRequest {
                    mission_id: m.id,
                    worker_id: None,
                    name: "Paused Cron".to_string(),
                    prompt: "Cron paused".to_string(),
                    kind: ScheduleKind::Cron,
                    interval_secs: None,
                    cron_expr: Some("0 9 * * 1-5".to_string()),
                    tz_offset_mins: Some(0),
                    tz_label: Some("UTC".to_string()),
                    run_at: None,
                    overlap_policy: Some(OverlapPolicy::SkipIfBusy),
                },
            )
            .expect("paused cron");
        store
            .set_schedule_status(&op, &paused_cron.id, ScheduleStatus::Paused)
            .expect("pause cron");

        let fired_ts = base_ts + 300;
        clock.set(fired_ts);
        let claimed = store.claim_due_schedules(fired_ts).expect("claim due once");
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].schedule.id, once_completed.id);
        store
            .finalize_claimed_schedule_run(
                &ws,
                &once_completed.id,
                &claimed[0].run_id,
                ScheduleRunOutcome::Dispatched,
                "Dispatched scheduled prompt.",
                None,
                false,
            )
            .expect("finalize completed once");

        let under_24h = fired_ts + COMPLETED_SCHEDULE_RETENTION_SECS - 1;
        assert_eq!(
            store
                .purge_expired_schedules(under_24h)
                .expect("purge under 24h"),
            0,
            "completed and past-due one-shot timers under 24h must remain for audit view"
        );
        assert!(store.get_schedule(&op, &once_completed.id).is_ok());
        assert!(store.get_schedule(&op, &once_paused_past.id).is_ok());
        assert_eq!(
            store
                .list_schedule_runs(&op, &once_completed.id, 10)
                .expect("runs under 24h")
                .len(),
            1
        );

        let at_24h = fired_ts + COMPLETED_SCHEDULE_RETENTION_SECS;
        assert_eq!(
            store.purge_expired_schedules(at_24h).expect("purge at 24h"),
            2,
            "completed one-shot and past-due paused one-shot timers >= 24h must be purged"
        );
        assert_eq!(
            store
                .get_schedule(&op, &once_completed.id)
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        );
        assert_eq!(
            store
                .get_schedule(&op, &once_paused_past.id)
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        );

        let remaining_runs_for_purged: i64 = {
            let conn = store.lock_conn();
            conn.query_row(
                "SELECT COUNT(*) FROM scheduled_prompt_runs WHERE schedule_id = ?1",
                params![once_completed.id.as_str()],
                |r| r.get(0),
            )
            .expect("count cascaded runs")
        };
        assert_eq!(
            remaining_runs_for_purged, 0,
            "deleting expired schedule must cascade to scheduled_prompt_runs"
        );

        let far_later = base_ts + 2 * COMPLETED_SCHEDULE_RETENTION_SECS;
        assert_eq!(
            store
                .purge_expired_schedules(far_later)
                .expect("purge far later"),
            0,
            "active/paused recurring timers and future one-shot timers must survive"
        );
        for surviving_id in [
            &once_future.id,
            &active_interval.id,
            &paused_interval.id,
            &active_cron.id,
            &paused_cron.id,
        ] {
            assert!(
                store.get_schedule(&op, surviving_id).is_ok(),
                "schedule {} must survive purge",
                surviving_id.as_str()
            );
        }
    }
}
