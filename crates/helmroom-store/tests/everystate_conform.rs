use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::clock::{Clock, FixedClock};
use helmroom_core::error::ErrorCode;
use helmroom_core::provider::ProviderPlan;
use helmroom_core::state::{WorkerState, WorkerTransition};
use helmroom_core::types::{InboxKind, WorkspaceId};
use helmroom_store::CaptainStore;
use serde_json::json;

fn repo_root() -> Result<PathBuf, String> {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(PathBuf::from)
        .ok_or_else(|| "repo root not found".to_string())
}

fn everystate_available_or_required() -> bool {
    let required = std::env::var("REQUIRE_GATE_DEPS").is_ok_and(|v| v == "1");
    let found = Command::new("everystate")
        .arg("--version")
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if found {
        return true;
    }
    if required {
        panic!("everystate binary is required when REQUIRE_GATE_DEPS=1");
    }
    eprintln!("SKIP: everystate not installed on PATH (set REQUIRE_GATE_DEPS=1 to enforce)");
    false
}

fn run_everystate_conform(
    spec: &str,
    cfg: &str,
    trace_lines: &[serde_json::Value],
) -> Result<i32, String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let trace_path = tmp.path().join("trace.jsonl");
    let body = trace_lines
        .iter()
        .map(serde_json::Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&trace_path, format!("{body}\n")).map_err(|e| e.to_string())?;

    let root = repo_root()?;
    let status = Command::new("everystate")
        .args([
            "conform",
            "-config",
            &root.join(cfg).to_string_lossy(),
            "-trace",
            &trace_path.to_string_lossy(),
            &root.join(spec).to_string_lossy(),
        ])
        .status()
        .map_err(|e| e.to_string())?;
    Ok(status.code().unwrap_or(255))
}

#[test]
fn worker_lifecycle_live_trace_conforms_and_forged_trace_fails_20() {
    if !everystate_available_or_required() {
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let clock = Arc::new(FixedClock::new(1_760_000_000));
    let store =
        CaptainStore::open_with_clock(tmp.path().join("captain.db"), clock).expect("open store");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws, "dub");

    let mission = store
        .create_mission(
            &op,
            "Split auth",
            "Extract token checks",
            "/tmp/repo",
            "main",
            ProviderPlan::Claude,
        )
        .expect("create mission");
    let (cap_tid, cap_raw) = store
        .mint_token(
            &op,
            "cap-1",
            ActorType::Captain,
            "captain:m1",
            Some(&mission.id),
            None,
            Scope::captain_scopes(),
            None,
        )
        .expect("mint captain");
    let cap = store
        .resolve_bearer_token(&cap_raw)
        .expect("resolve")
        .expect("captain principal");

    let mut trace = vec![json!({
        "state": {
            "state": { "w1": "idle", "w2": "idle" },
            "worktree_held": { "w1": false, "w2": false },
            "merged_by": { "w1": "none", "w2": "none" },
            "spawned_by": { "w1": "none", "w2": "none" },
            "cap_revoked": false,
            "op_revoked": false,
            "stale_commit": false
        }
    })];

    let w1 = store
        .spawn_worker(
            &cap,
            &mission.id,
            "Extract crate",
            "Move JWT code",
            ProviderPlan::Codex,
        )
        .expect("spawn w1");
    assert_eq!(w1.state, WorkerState::Queued);
    trace.push(json!({
        "action": "CaptainSpawn",
        "params": ["w1"],
        "state": {
            "state": { "w1": "queued", "w2": "idle" },
            "worktree_held": { "w1": true, "w2": false },
            "spawned_by": { "w1": "captain", "w2": "none" },
            "stale_commit": false
        }
    }));

    let w1 = store
        .transition_worker(&op, &w1.id, WorkerTransition::Start, None)
        .expect("start w1");
    assert_eq!(w1.state, WorkerState::Running);
    trace.push(json!({
        "action": "StartWorker",
        "params": ["w1"],
        "state": { "state": { "w1": "running", "w2": "idle" } }
    }));

    let q = store
        .ask_inbox(
            &cap,
            &mission.id,
            Some(&w1.id),
            InboxKind::Question,
            "Drop legacy cookie?",
        )
        .expect("ask");
    assert_eq!(
        store.get_worker(&op, &w1.id).expect("get").state,
        WorkerState::NeedsHuman
    );
    trace.push(json!({
        "action": "WorkerAskHuman",
        "params": ["w1"],
        "state": { "state": { "w1": "needs_human", "w2": "idle" } }
    }));

    let (_, resumed) = store
        .reply_inbox(&op, &q.id, "Drop it")
        .expect("reply inbox");
    assert_eq!(resumed, Some(w1.id.clone()));
    trace.push(json!({
        "action": "OperatorReplyAndResume",
        "params": ["w1"],
        "state": { "state": { "w1": "running", "w2": "idle" } }
    }));

    let w1 = store
        .transition_worker(&op, &w1.id, WorkerTransition::FinishWork, None)
        .expect("finish w1");
    assert_eq!(w1.state, WorkerState::ReadyForReview);
    trace.push(json!({
        "action": "FinishWork",
        "params": ["w1"],
        "state": { "state": { "w1": "ready_for_review", "w2": "idle" } }
    }));

    let cap_merge_err = store
        .transition_worker(&cap, &w1.id, WorkerTransition::Merge, None)
        .unwrap_err();
    assert_eq!(cap_merge_err.code, ErrorCode::Forbidden);

    let w1 = store
        .transition_worker(&op, &w1.id, WorkerTransition::Merge, None)
        .expect("operator merge");
    assert_eq!(w1.state, WorkerState::Merged);
    trace.push(json!({
        "action": "OperatorMerge",
        "params": ["w1"],
        "state": {
            "state": { "w1": "merged", "w2": "idle" },
            "worktree_held": { "w1": false, "w2": false },
            "merged_by": { "w1": "operator", "w2": "none" }
        }
    }));

    store.revoke_token(&op, &cap_tid).expect("revoke captain");
    trace.push(json!({
        "action": "RevokeCaptain",
        "state": { "cap_revoked": true }
    }));

    let post_revoke = store
        .spawn_worker(&cap, &mission.id, "Late", "Must fail", ProviderPlan::Claude)
        .unwrap_err();
    assert_eq!(
        post_revoke.code,
        ErrorCode::Unauthorized,
        "revoked captain token must fail closed inside BEGIN IMMEDIATE write tx"
    );

    let rc = run_everystate_conform(
        "specs/WorkerLifecycle.tla",
        "specs/WorkerLifecycle.cfg",
        &trace,
    )
    .expect("run everystate");
    assert_eq!(rc, 0, "live WorkerLifecycle trace must conform");

    let forged = vec![
        trace[0].clone(),
        json!({
            "action": "OperatorMerge",
            "params": ["w1"],
            "state": {
                "state": { "w1": "merged", "w2": "idle" },
                "merged_by": { "w1": "captain", "w2": "none" }
            }
        }),
    ];
    let forged_rc = run_everystate_conform(
        "specs/WorkerLifecycle.tla",
        "specs/WorkerLifecycle.cfg",
        &forged,
    )
    .expect("run everystate forged");
    assert_eq!(forged_rc, 20, "forged WorkerLifecycle trace must exit 20");
}

#[test]
fn mission_messaging_live_trace_conforms_and_forged_trace_fails_20() {
    if !everystate_available_or_required() {
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = CaptainStore::open(tmp.path().join("captain.db")).expect("open");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws, "dub");

    let m1 = store
        .create_mission(&op, "M1", "Auth", "/tmp/r", "main", ProviderPlan::Claude)
        .expect("m1");
    let m2 = store
        .create_mission(
            &op,
            "M2",
            "Rate limit",
            "/tmp/r",
            "main",
            ProviderPlan::Codex,
        )
        .expect("m2");
    let m3 = store
        .create_mission(
            &op,
            "M3",
            "Tests",
            "/tmp/r",
            "main",
            ProviderPlan::OpenRouter,
        )
        .expect("m3");

    let mut trace = vec![json!({
        "state": {
            "mission_status": { "m1": "active", "m2": "active", "m3": "active" },
            "visited": [],
            "current_mission": "none",
            "hop_depth": 0,
            "loop_or_overflow": false
        }
    })];

    let msg0 = store
        .send_mission_message(&op, &m1.id, None, Some("corr-live-1"), 0, "Start split")
        .expect("msg0");
    assert_eq!(msg0.hop_depth, 0);
    trace.push(json!({
        "action": "ExternalAgentSend",
        "params": ["m1"],
        "state": {
            "visited": ["m1"],
            "current_mission": "m1",
            "hop_depth": 0,
            "loop_or_overflow": false
        }
    }));

    let msg1 = store
        .send_mission_message(
            &op,
            &m2.id,
            Some(&m1.id),
            Some("corr-live-1"),
            msg0.hop_depth,
            "Check rate limiter",
        )
        .expect("msg1");
    assert_eq!(msg1.hop_depth, 1);
    trace.push(json!({
        "action": "CaptainForward",
        "params": ["m2"],
        "state": {
            "visited": ["m1", "m2"],
            "current_mission": "m2",
            "hop_depth": 1,
            "loop_or_overflow": false
        }
    }));

    let msg2 = store
        .send_mission_message(
            &op,
            &m3.id,
            Some(&m2.id),
            Some("corr-live-1"),
            msg1.hop_depth,
            "Add integration test",
        )
        .expect("msg2");
    assert_eq!(msg2.hop_depth, 2);
    trace.push(json!({
        "action": "CaptainForward",
        "params": ["m3"],
        "state": {
            "visited": ["m1", "m2", "m3"],
            "current_mission": "m3",
            "hop_depth": 2,
            "loop_or_overflow": false
        }
    }));

    let cycle_err = store
        .send_mission_message(
            &op,
            &m1.id,
            Some(&m3.id),
            Some("corr-live-1"),
            msg2.hop_depth,
            "Ping back to m1",
        )
        .unwrap_err();
    assert_eq!(cycle_err.code, ErrorCode::MessageLoopBlocked);

    let rc = run_everystate_conform(
        "specs/MissionMessaging.tla",
        "specs/MissionMessaging.cfg",
        &trace,
    )
    .expect("run everystate");
    assert_eq!(rc, 0, "live MissionMessaging trace must conform");

    let forged = vec![
        trace[0].clone(),
        json!({
            "action": "CaptainForward",
            "params": ["m1"],
            "state": {
                "current_mission": "m1",
                "hop_depth": 5,
                "loop_or_overflow": true
            }
        }),
    ];
    let forged_rc = run_everystate_conform(
        "specs/MissionMessaging.tla",
        "specs/MissionMessaging.cfg",
        &forged,
    )
    .expect("run everystate forged");
    assert_eq!(forged_rc, 20, "forged MissionMessaging trace must exit 20");
}

#[test]
fn backup_pre_migration_snapshot_and_restore_roundtrip() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("captain.db");
    let store = CaptainStore::open(&db_path).expect("open");
    let op = Principal::operator(WorkspaceId::default_workspace(), "dub");
    let m = store
        .create_mission(
            &op,
            "Backup test",
            "Goal",
            "/tmp/r",
            "main",
            ProviderPlan::Gemini,
        )
        .expect("create");

    let pre_bak = store
        .create_pre_migration_backup(2)
        .expect("pre-migration backup");
    assert!(pre_bak.is_file());
    let export_bak = tmp.path().join("manual.bak");
    store.backup_to(&export_bak).expect("manual backup");

    let restored_db = tmp.path().join("restored.db");
    CaptainStore::restore_from(&export_bak, &restored_db).expect("restore");
    let reopened = CaptainStore::open(&restored_db).expect("reopen");
    let got = reopened.get_mission(&op, &m.id).expect("mission persisted");
    assert_eq!(got.title, "Backup test");
}

#[test]
fn burst_mission_and_worker_id_generation_has_zero_same_ms_collisions() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = CaptainStore::open(tmp.path().join("burst.db")).expect("open");
    let op = Principal::operator(WorkspaceId::default_workspace(), "dub");
    for i in 0..30 {
        let m = store
            .create_mission(
                &op,
                &format!("Burst {i}"),
                "Stress ID uniqueness",
                "/tmp/repo",
                "main",
                ProviderPlan::Claude,
            )
            .expect("mission create must never collide");
        let w = store
            .spawn_worker(&op, &m.id, "Task", "Run", ProviderPlan::Codex)
            .expect("worker spawn must never collide");
        assert!(!w.id.as_str().is_empty());
    }
}

#[test]
fn scoped_chat_tree_live_trace_conforms_and_forged_deep_leak_fails_20() {
    if !everystate_available_or_required() {
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = CaptainStore::open(tmp.path().join("tree.db")).expect("open");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws, "dub");

    let m = store
        .create_mission_named(
            &op,
            Some("Nova"),
            Some("nova"),
            "Tree Chat",
            "Nested crew",
            "",
            "",
            ProviderPlan::Claude,
        )
        .expect("mission");
    let w1 = store
        .spawn_worker_nested(
            &op,
            &m.id,
            None,
            Some("W1"),
            Some("scout"),
            "W1",
            "Task 1",
            ProviderPlan::Codex,
        )
        .expect("w1");
    let w2 = store
        .spawn_worker_nested(
            &op,
            &m.id,
            None,
            Some("W2"),
            Some("quill"),
            "W2",
            "Task 2",
            ProviderPlan::OpenCode,
        )
        .expect("w2");
    let w1a = store
        .spawn_worker_nested(
            &op,
            &m.id,
            Some(&w1.id),
            Some("W1a"),
            Some("cipher"),
            "W1a",
            "Sub 1a",
            ProviderPlan::OpenRouter,
        )
        .expect("w1a");
    let w1a_deep = store
        .spawn_worker_nested(
            &op,
            &m.id,
            Some(&w1a.id),
            Some("W1aDeep"),
            Some("echo"),
            "W1aDeep",
            "Sub deep",
            ProviderPlan::Gemini,
        )
        .expect("w1a_deep");
    assert_eq!(w1.depth, 1);
    assert_eq!(w1a.depth, 2);
    assert_eq!(w1a_deep.depth, 3);

    let mut trace = vec![json!({
        "state": {
            "last_src": "none",
            "last_dst": "none",
            "captain_inbox_senders": [],
            "leak_detected": false
        }
    })];

    store
        .send_chat_message(
            &op,
            &m.id,
            None,
            Some(&w1.id),
            Some(&m.id),
            "Depth 1 -> Captain",
        )
        .expect("w1 -> cap ok");
    trace.push(json!({
        "action": "SendNodeChat",
        "params": ["w1", "cap"],
        "state": {
            "last_src": "w1",
            "last_dst": "cap",
            "captain_inbox_senders": ["w1"],
            "leak_detected": false
        }
    }));

    store
        .send_chat_message(
            &op,
            &m.id,
            Some(&w2.id),
            Some(&w1.id),
            Some(&m.id),
            "Sibling sync",
        )
        .expect("w1 -> w2 sibling ok");
    trace.push(json!({
        "action": "SendNodeChat",
        "params": ["w1", "w2"],
        "state": {
            "last_src": "w1",
            "last_dst": "w2",
            "captain_inbox_senders": ["w1"],
            "leak_detected": false
        }
    }));

    store
        .send_chat_message(
            &op,
            &m.id,
            Some(&w1a.id),
            Some(&w1a_deep.id),
            Some(&m.id),
            "Depth 3 -> Depth 2 direct parent",
        )
        .expect("w1a_deep -> w1a ok");
    trace.push(json!({
        "action": "SendNodeChat",
        "params": ["w1a_deep", "w1a"],
        "state": {
            "last_src": "w1a_deep",
            "last_dst": "w1a",
            "captain_inbox_senders": ["w1"],
            "leak_detected": false
        }
    }));

    let deep_leak_err = store
        .send_chat_message(
            &op,
            &m.id,
            None,
            Some(&w1a_deep.id),
            Some(&m.id),
            "Skip-level attempt to Captain",
        )
        .unwrap_err();
    assert_eq!(deep_leak_err.code, ErrorCode::Forbidden);

    let cap_msgs = store
        .list_chat_messages(&op, &m.id, None)
        .expect("cap chat");
    assert_eq!(cap_msgs.len(), 1);
    assert_eq!(cap_msgs[0].from_worker_id.as_ref(), Some(&w1.id));

    let rc = run_everystate_conform(
        "specs/ScopedChatTree.tla",
        "specs/ScopedChatTree.cfg",
        &trace,
    )
    .expect("run everystate");
    assert_eq!(rc, 0, "live ScopedChatTree trace must conform");

    let forged = vec![
        trace[0].clone(),
        json!({
            "action": "SendNodeChat",
            "params": ["w1a_deep", "cap"],
            "state": {
                "last_src": "w1a_deep",
                "last_dst": "cap",
                "captain_inbox_senders": ["w1a_deep"],
                "leak_detected": true
            }
        }),
    ];
    let forged_rc = run_everystate_conform(
        "specs/ScopedChatTree.tla",
        "specs/ScopedChatTree.cfg",
        &forged,
    )
    .expect("run everystate forged");
    assert_eq!(forged_rc, 20, "forged deep-child leak must exit 20");
}

#[test]
fn scheduled_prompts_live_trace_conforms_and_forged_trace_fails_20() {
    if !everystate_available_or_required() {
        return;
    }
    use helmroom_core::clock::Timestamp;
    use helmroom_core::schedules::{
        CreateScheduleRequest, OverlapPolicy, ScheduleKind, ScheduleRunOutcome, ScheduleStatus,
    };

    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("schedules.db");
    let clock = Arc::new(FixedClock::new(1_760_000_000));
    let clock_dyn: Arc<dyn helmroom_core::clock::Clock> = Arc::clone(&clock) as _;
    let store = CaptainStore::open_with_clock(&db_path, clock_dyn).expect("open schedules db");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "dub");

    let mission = store
        .create_mission(&op, "Nova", "Timers", "", "main", ProviderPlan::Claude)
        .expect("create mission");

    let s_rec = store
        .create_schedule(
            &op,
            &CreateScheduleRequest {
                mission_id: mission.id.clone(),
                worker_id: None,
                name: "Recurring Sync".to_string(),
                prompt: "Check CI".to_string(),
                kind: ScheduleKind::Interval,
                interval_secs: Some(300),
                cron_expr: None,
                tz_offset_mins: Some(0),
                tz_label: Some("UTC".to_string()),
                run_at: None,
                overlap_policy: Some(OverlapPolicy::SkipIfBusy),
            },
        )
        .expect("create recurring");
    let slot_t1 = s_rec.next_run_at.expect("t1 slot");

    let s_once = store
        .create_schedule(
            &op,
            &CreateScheduleRequest {
                mission_id: mission.id,
                worker_id: None,
                name: "One-Shot Check".to_string(),
                prompt: "Ship check".to_string(),
                kind: ScheduleKind::Once,
                interval_secs: None,
                cron_expr: None,
                tz_offset_mins: Some(0),
                tz_label: Some("UTC".to_string()),
                run_at: Some(Timestamp::from_unix_secs(1_760_000_900)),
                overlap_policy: Some(OverlapPolicy::Queue),
            },
        )
        .expect("create once");

    let mut trace = vec![json!({
        "state": {
            "status": { "s_rec": "active", "s_once": "active" },
            "claimed_t1": { "s_rec": false, "s_once": false },
            "claimed_t2": { "s_rec": false, "s_once": false },
            "target_busy": { "s_rec": false, "s_once": false },
            "once_dispatches": 0,
            "rec_dispatches": 0,
            "last_outcome": { "s_rec": "none", "s_once": "none" },
            "double_fire_detected": false,
            "paused_auto_fire_detected": false,
            "busy_dispatch_violation": false
        }
    })];

    trace.push(json!({
        "action": "TargetStartWork",
        "params": ["s_rec"],
        "state": {
            "target_busy": { "s_rec": true, "s_once": false }
        }
    }));

    clock.set(slot_t1.unix_secs());
    let claimed_t1 = store
        .claim_due_schedules(slot_t1.unix_secs())
        .expect("claim t1");
    assert_eq!(claimed_t1.len(), 1);
    assert_eq!(claimed_t1[0].schedule.id, s_rec.id);
    let (_, run_skip) = store
        .finalize_claimed_schedule_run(
            &ws,
            &s_rec.id,
            &claimed_t1[0].run_id,
            ScheduleRunOutcome::SkippedBusy,
            "Target busy at t1",
            None,
            false,
        )
        .expect("finalize skip");
    assert_eq!(run_skip.outcome, ScheduleRunOutcome::SkippedBusy);
    trace.push(json!({
        "action": "TimerTickSkipBusy",
        "params": ["s_rec", "t1"],
        "state": {
            "claimed_t1": { "s_rec": true, "s_once": false },
            "last_outcome": { "s_rec": "skipped_busy", "s_once": "none" },
            "double_fire_detected": false
        }
    }));

    drop(store);
    let clock_dyn2: Arc<dyn helmroom_core::clock::Clock> = Arc::clone(&clock) as _;
    let store = CaptainStore::open_with_clock(&db_path, clock_dyn2).expect("reopen after restart");
    trace.push(json!({
        "action": "DaemonRestart",
        "state": {
            "target_busy": { "s_rec": false, "s_once": false }
        }
    }));

    let dup_t1 = store.record_schedule_run(
        &ws,
        &s_rec.id,
        slot_t1,
        ScheduleRunOutcome::Dispatched,
        "replayed slot after restart",
        None,
        ActorType::System,
        "system:scheduler",
        false,
    );
    assert_eq!(
        dup_t1.unwrap_err().code,
        ErrorCode::Conflict,
        "reopened store must block duplicate slot firing"
    );

    let slot_t2 = store
        .get_schedule(&op, &s_rec.id)
        .expect("get s_rec")
        .next_run_at
        .expect("t2 slot");
    clock.set(slot_t2.unix_secs());
    let claimed_t2 = store
        .claim_due_schedules(slot_t2.unix_secs())
        .expect("claim t2");
    assert_eq!(claimed_t2.len(), 1);
    assert_eq!(claimed_t2[0].schedule.id, s_rec.id);
    let (s_rec_after, _) = store
        .finalize_claimed_schedule_run(
            &ws,
            &s_rec.id,
            &claimed_t2[0].run_id,
            ScheduleRunOutcome::Dispatched,
            "Dispatched at t2",
            None,
            false,
        )
        .expect("finalize dispatch");
    assert_eq!(s_rec_after.run_count, 1);
    trace.push(json!({
        "action": "TimerTickDispatch",
        "params": ["s_rec", "t2"],
        "state": {
            "claimed_t2": { "s_rec": true, "s_once": false },
            "rec_dispatches": 1,
            "target_busy": { "s_rec": true, "s_once": false },
            "last_outcome": { "s_rec": "dispatched", "s_once": "none" }
        }
    }));

    let paused = store
        .set_schedule_status(&op, &s_rec.id, ScheduleStatus::Paused)
        .expect("pause s_rec");
    assert_eq!(paused.status, ScheduleStatus::Paused);
    trace.push(json!({
        "action": "PauseSchedule",
        "params": ["s_rec"],
        "state": {
            "status": { "s_rec": "paused", "s_once": "active" }
        }
    }));

    clock.set(1_760_000_900);
    let claimed_once = store
        .claim_due_schedules(1_760_000_900)
        .expect("claim once");
    assert_eq!(
        claimed_once.len(),
        1,
        "paused s_rec must not auto-fire; only s_once fires"
    );
    assert_eq!(claimed_once[0].schedule.id, s_once.id);
    assert_eq!(claimed_once[0].schedule.status, ScheduleStatus::Completed);
    let (s_once_after, _) = store
        .finalize_claimed_schedule_run(
            &ws,
            &s_once.id,
            &claimed_once[0].run_id,
            ScheduleRunOutcome::Dispatched,
            "Dispatched one-shot",
            None,
            false,
        )
        .expect("finalize once");
    assert_eq!(s_once_after.status, ScheduleStatus::Completed);
    assert_eq!(s_once_after.run_count, 1);
    trace.push(json!({
        "action": "TimerTickDispatch",
        "params": ["s_once", "t1"],
        "state": {
            "claimed_t1": { "s_rec": true, "s_once": true },
            "once_dispatches": 1,
            "status": { "s_rec": "paused", "s_once": "completed" },
            "target_busy": { "s_rec": true, "s_once": true },
            "last_outcome": { "s_rec": "dispatched", "s_once": "dispatched" }
        }
    }));

    clock.advance(3600);
    assert!(
        store
            .claim_due_schedules(clock.now().unix_secs())
            .expect("post-complete claim")
            .is_empty(),
        "completed one-shot and paused recurring schedule must never auto-fire"
    );

    let rc = run_everystate_conform(
        "specs/ScheduledPrompts.tla",
        "specs/ScheduledPrompts.cfg",
        &trace,
    )
    .expect("run everystate");
    assert_eq!(rc, 0, "live ScheduledPrompts trace must conform");

    let forged = vec![
        trace[0].clone(),
        json!({
            "action": "TimerTickDispatch",
            "params": ["s_once", "t1"],
            "state": {
                "claimed_t1": { "s_rec": false, "s_once": true },
                "once_dispatches": 2,
                "status": { "s_rec": "active", "s_once": "active" },
                "double_fire_detected": true
            }
        }),
    ];
    let forged_rc = run_everystate_conform(
        "specs/ScheduledPrompts.tla",
        "specs/ScheduledPrompts.cfg",
        &forged,
    )
    .expect("run everystate forged");
    assert_eq!(forged_rc, 20, "forged ScheduledPrompts trace must exit 20");
}

#[test]
fn grok_provider_store_roundtrip_accounts_missions_workers_and_defaults() {
    use helmroom_core::contract::{
        CreateAccountRequest, CreateProjectRequest, UpdateWorkerDefaultsRequest,
    };
    use helmroom_core::provider::ReasoningEffort;
    use helmroom_core::types::UsageBucket;
    use helmroom_store::AccountProbeUpdate;

    let tmp = tempfile::tempdir().expect("tempdir");
    let store = CaptainStore::open(tmp.path().join("grok.db")).expect("open store");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "dub");

    let acc = store
        .create_provider_account(
            &op,
            &CreateAccountRequest {
                provider: ProviderPlan::Grok,
                label: "Grok Primary".to_string(),
                auth_method: "grok_cli".to_string(),
                workspace_ref: String::new(),
                cli_command: String::new(),
                config_dir: "/tmp/grok-seat-1".to_string(),
                env_var_name: "GROK_HOME".to_string(),
                secret_value: String::new(),
                is_default: true,
            },
        )
        .expect("create grok account");
    assert_eq!(acc.provider, ProviderPlan::Grok);
    assert_eq!(acc.env_var_name, "GROK_HOME");
    assert_eq!(acc.config_dir, "/tmp/grok-seat-1");

    store
        .update_account_probe_snapshot(
            &ws,
            &acc.id,
            &AccountProbeUpdate {
                five_hour_left_pct: None,
                five_hour_resets_at: String::new(),
                weekly_left_pct: Some(98),
                weekly_resets_at: "in 4d 6h".to_string(),
                credit_balance_micros: None,
                local_tokens_5h: 0,
                local_tokens_7d: 0,
                cache_hit_pct: 0,
                estimated_cost_micros: 0,
                status_note: "Live Grok Build quota refreshed".to_string(),
                usage_buckets: vec![UsageBucket {
                    id: "grok-weekly".to_string(),
                    label: "7-day weekly".to_string(),
                    left_pct: Some(98),
                    resets_at: "in 4d 6h".to_string(),
                    detail: "Premium".to_string(),
                }],
            },
        )
        .expect("update grok probe");

    let accounts = store
        .list_provider_accounts(&ws, Some(ProviderPlan::Grok))
        .expect("list grok accounts");
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].weekly_left_pct, Some(98));
    assert_eq!(accounts[0].usage_buckets.len(), 1);
    assert_eq!(accounts[0].usage_buckets[0].id, "grok-weekly");

    let defaults = store
        .set_worker_defaults(
            &op,
            &UpdateWorkerDefaultsRequest {
                default_provider: ProviderPlan::Grok,
                default_model: "grok-4.7".to_string(),
                default_reasoning: ReasoningEffort::High,
                allow_agent_override: true,
                max_concurrent_workers: Some(4),
            },
        )
        .expect("update workspace defaults to grok");
    assert_eq!(defaults.default_provider, ProviderPlan::Grok);
    assert_eq!(defaults.default_model, "grok-4.7");
    assert_eq!(defaults.default_reasoning, ReasoningEffort::High);

    let proj = store
        .create_project(
            &op,
            &CreateProjectRequest {
                name: "grok-lab".to_string(),
                description: "Grok roundtrip".to_string(),
                workspace_dir: String::new(),

                parent_project_id: None,
                sandbox_profile_id: None,
            },
        )
        .expect("create project");
    let mission = store
        .create_mission_full(
            &op,
            Some(&proj.id),
            Some(&acc.id),
            Some("GrokCap"),
            Some("nova"),
            "Grok Mission",
            "Verify Grok storage",
            "",
            "main",
            ProviderPlan::Grok,
            Some("grok-4.7"),
            Some(ReasoningEffort::High),
        )
        .expect("create grok mission");
    assert_eq!(mission.captain_provider, ProviderPlan::Grok);
    assert_eq!(mission.captain_model, "grok-4.7");
    assert_eq!(mission.captain_reasoning, ReasoningEffort::High);

    let worker = store
        .spawn_worker_with_profile(
            &op,
            &mission.id,
            None,
            Some("GrokCrew"),
            Some("scout"),
            "Grok task",
            "Run checks",
            Some(ProviderPlan::Grok),
            Some("grok-4.6"),
            Some(ReasoningEffort::Xhigh),
            Some(&acc.id),
        )
        .expect("spawn grok worker");
    assert_eq!(worker.provider, ProviderPlan::Grok);
    assert_eq!(worker.model, "grok-4.6");
    assert_eq!(worker.reasoning_effort, ReasoningEffort::Xhigh);
    assert_eq!(worker.account_id, Some(acc.id));
}
