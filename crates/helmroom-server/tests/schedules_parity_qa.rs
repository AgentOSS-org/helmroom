mod common;

use std::net::SocketAddr;
use std::sync::Arc;

use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::clock::{Clock, FixedClock, Timestamp};
use helmroom_core::contract::{
    CreateScheduleRequest, ListScheduleRunsResponse, ListSchedulesResponse, PROTOCOL_HEADER,
    PROTOCOL_VERSION, PreviewScheduleRequest, PreviewScheduleResponse, RunNowScheduleResponse,
    ScheduleWithPreviewResponse, UpdateScheduleRequest,
};
use helmroom_core::provider::ProviderPlan;
use helmroom_core::schedules::{OverlapPolicy, ScheduleKind, ScheduleRunOutcome, ScheduleStatus};
use helmroom_core::types::{AgentRunStatus, WorkspaceId};
use helmroom_server::scheduler::run_scheduler_tick;
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::CaptainStore;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;

struct TestHarness {
    url: String,
    state: Arc<AppState>,
    clock: Arc<FixedClock>,
    shutdown_tx: watch::Sender<bool>,
    _tmp: tempfile::TempDir,
}

async fn spawn_server_with_clock(
    mode: RuntimeMode,
    start_unix: i64,
) -> Result<TestHarness, String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let clock = Arc::new(FixedClock::new(start_unix));
    let clock_dyn: Arc<dyn Clock> = Arc::clone(&clock) as _;
    let store = Arc::new(
        CaptainStore::open_with_clock(tmp.path().join("captain.db"), clock_dyn)
            .map_err(|e| e.to_string())?,
    );
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let url = format!("http://{addr}");
    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), mode, url.clone()));
    let (tx, rx) = watch::channel(false);
    let state = Arc::new(
        AppState::new(
            store,
            supervisor,
            AppConfig {
                listen: addr,
                data_dir: tmp.path().to_path_buf(),
                assets_dir: None,
                secure_cookies: false,
                no_terminal: false,
                allow_unbootstrapped_loopback: true,
            },
            rx,
        )
        .map_err(|e| e.to_string())?,
    );
    let router =
        build_router(Arc::clone(&state)).into_make_service_with_connect_info::<SocketAddr>();
    let mut shut_rx = tx.subscribe();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = shut_rx.changed().await;
            })
            .await;
    });
    Ok(TestHarness {
        url,
        state,
        clock,
        shutdown_tx: tx,
        _tmp: tmp,
    })
}

#[tokio::test]
async fn scheduler_tick_enforces_skip_busy_queue_once_and_deleted_target() {
    let start = 1_760_000_000;
    let h = spawn_server_with_clock(RuntimeMode::SimulatedDemo, start)
        .await
        .expect("spawn server");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "dub");

    let m_skip = h
        .state
        .store
        .create_mission(
            &op,
            "SkipCap",
            "Skip test",
            "",
            "main",
            ProviderPlan::Claude,
        )
        .expect("m_skip");
    let m_queue = h
        .state
        .store
        .create_mission(
            &op,
            "QueueCap",
            "Queue test",
            "",
            "main",
            ProviderPlan::Claude,
        )
        .expect("m_queue");
    let m_del = h
        .state
        .store
        .create_mission(
            &op,
            "DelCap",
            "Delete test",
            "",
            "main",
            ProviderPlan::Claude,
        )
        .expect("m_del");

    let s_skip = h
        .state
        .store
        .create_schedule(
            &op,
            &CreateScheduleRequest {
                mission_id: m_skip.id.clone(),
                worker_id: None,
                name: "Busy Skipper".to_string(),
                prompt: "Check builds".to_string(),
                kind: ScheduleKind::Interval,
                interval_secs: Some(300),
                cron_expr: None,
                tz_offset_mins: Some(0),
                tz_label: Some("UTC".to_string()),
                run_at: None,
                overlap_policy: Some(OverlapPolicy::SkipIfBusy),
            },
        )
        .expect("s_skip");

    let s_queue = h
        .state
        .store
        .create_schedule(
            &op,
            &CreateScheduleRequest {
                mission_id: m_queue.id.clone(),
                worker_id: None,
                name: "Busy Queuer".to_string(),
                prompt: "Queue check".to_string(),
                kind: ScheduleKind::Interval,
                interval_secs: Some(300),
                cron_expr: None,
                tz_offset_mins: Some(0),
                tz_label: Some("UTC".to_string()),
                run_at: None,
                overlap_policy: Some(OverlapPolicy::Queue),
            },
        )
        .expect("s_queue");

    let s_once = h
        .state
        .store
        .create_schedule(
            &op,
            &CreateScheduleRequest {
                mission_id: m_queue.id.clone(),
                worker_id: None,
                name: "One-Shot Reminder".to_string(),
                prompt: "Release cut".to_string(),
                kind: ScheduleKind::Once,
                interval_secs: None,
                cron_expr: None,
                tz_offset_mins: Some(0),
                tz_label: Some("UTC".to_string()),
                run_at: Some(Timestamp::from_unix_secs(start + 300)),
                overlap_policy: Some(OverlapPolicy::Queue),
            },
        )
        .expect("s_once");

    let s_del = h
        .state
        .store
        .create_schedule(
            &op,
            &CreateScheduleRequest {
                mission_id: m_del.id.clone(),
                worker_id: None,
                name: "Orphan Timer".to_string(),
                prompt: "Ping deleted captain".to_string(),
                kind: ScheduleKind::Interval,
                interval_secs: Some(300),
                cron_expr: None,
                tz_offset_mins: Some(0),
                tz_label: Some("UTC".to_string()),
                run_at: None,
                overlap_policy: Some(OverlapPolicy::SkipIfBusy),
            },
        )
        .expect("s_del");

    h.state
        .store
        .delete_mission(&op, &m_del.id)
        .expect("delete target mission");

    let mut busy_status = AgentRunStatus::idle(
        ProviderPlan::Claude,
        "claude-sonnet-4-6",
        true,
        Timestamp::from_unix_secs(start),
    );
    busy_status.phase = "thinking".to_string();
    h.state
        .supervisor
        .set_run_state(&ws, &m_skip.id, None, busy_status.clone());
    h.state
        .supervisor
        .set_run_state(&ws, &m_queue.id, None, busy_status);

    h.clock.set(start + 300);
    let processed = run_scheduler_tick(&h.state.store, &h.state.supervisor).await;
    assert_eq!(processed, 4);

    let skip_after = h
        .state
        .store
        .get_schedule(&op, &s_skip.id)
        .expect("get skip");
    assert_eq!(
        skip_after.last_run_status,
        Some(ScheduleRunOutcome::SkippedBusy)
    );
    assert_eq!(skip_after.run_count, 0);
    let skip_msgs = h
        .state
        .store
        .list_chat_messages(&op, &m_skip.id, None)
        .expect("skip chat");
    assert!(
        skip_msgs.is_empty(),
        "skip_if_busy must not post or wake busy target"
    );

    let queue_after = h
        .state
        .store
        .get_schedule(&op, &s_queue.id)
        .expect("get queue");
    assert_eq!(
        queue_after.last_run_status,
        Some(ScheduleRunOutcome::Dispatched)
    );
    assert_eq!(queue_after.run_count, 1);

    let once_after = h
        .state
        .store
        .get_schedule(&op, &s_once.id)
        .expect("get once");
    assert_eq!(once_after.status, ScheduleStatus::Completed);
    assert_eq!(once_after.run_count, 1);
    assert_eq!(once_after.next_run_at, None);

    let del_after = h.state.store.get_schedule(&op, &s_del.id).expect("get del");
    assert_eq!(del_after.status, ScheduleStatus::Paused);
    assert_eq!(del_after.last_run_status, Some(ScheduleRunOutcome::Failed));
    assert!(del_after.last_error.contains("no longer exists"));

    let queue_msgs = h
        .state
        .store
        .list_chat_messages(&op, &m_queue.id, None)
        .expect("queue chat");
    assert!(
        queue_msgs
            .iter()
            .any(|m| m.body.contains("[Scheduled: Busy Queuer]")),
        "dispatched prompt must include [Scheduled: <name>] attribution"
    );

    h.state.supervisor.clear_run_state(&m_skip.id, None);
    h.clock.set(start + 600);
    let second_tick = run_scheduler_tick(&h.state.store, &h.state.supervisor).await;
    assert_eq!(
        second_tick, 2,
        "only active recurring schedules (skip + queue) fire on second tick; completed once and paused orphan do not"
    );
    let skip_now = h
        .state
        .store
        .get_schedule(&op, &s_skip.id)
        .expect("get skip 2");
    assert_eq!(
        skip_now.last_run_status,
        Some(ScheduleRunOutcome::Dispatched)
    );
    assert_eq!(skip_now.run_count, 1);

    let _ = h.shutdown_tx.send(true);
}

#[tokio::test]
async fn http_mcp_auth_and_cli_four_surface_parity() {
    let start = 1_760_000_000;
    let h = spawn_server_with_clock(RuntimeMode::SimulatedDemo, start)
        .await
        .expect("spawn server");
    let client = reqwest::Client::new();
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws, "dub");

    let m1 = h
        .state
        .store
        .create_mission(
            &op,
            "Alpha",
            "Main mission",
            "",
            "main",
            ProviderPlan::Claude,
        )
        .expect("m1");
    let m2 = h
        .state
        .store
        .create_mission(
            &op,
            "Beta",
            "Other mission",
            "",
            "main",
            ProviderPlan::Claude,
        )
        .expect("m2");

    let (_, cap1_tok) = h
        .state
        .store
        .mint_token(
            &op,
            "cap1",
            ActorType::Captain,
            "captain:alpha",
            Some(&m1.id),
            None,
            Scope::captain_scopes(),
            None,
        )
        .expect("mint cap1");
    let w1 = h
        .state
        .store
        .spawn_worker(&op, &m1.id, "W1", "Task", ProviderPlan::Codex)
        .expect("w1");
    let (_, w1_tok) = h
        .state
        .store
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

    let preview_resp = client
        .post(format!("{}/v1/schedules/preview", h.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&PreviewScheduleRequest {
            kind: ScheduleKind::Cron,
            interval_secs: None,
            cron_expr: Some("0 9 * * 1-5".to_string()),
            tz_offset_mins: Some(-360),
            tz_label: Some("UTC-06:00".to_string()),
            run_at: None,
            count: Some(5),
        })
        .send()
        .await
        .expect("preview");
    assert_eq!(preview_resp.status(), 200);
    let preview: PreviewScheduleResponse = preview_resp.json().await.expect("preview json");
    assert!(preview.valid);
    assert_eq!(preview.next_runs.len(), 5);

    let bad_cron = client
        .post(format!("{}/v1/schedules/preview", h.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&PreviewScheduleRequest {
            kind: ScheduleKind::Cron,
            interval_secs: None,
            cron_expr: Some("0 9 31 2 *".to_string()),
            tz_offset_mins: Some(0),
            tz_label: None,
            run_at: None,
            count: Some(3),
        })
        .send()
        .await
        .expect("bad cron");
    assert_eq!(bad_cron.status(), 400);

    let cap_forbidden = client
        .post(format!("{}/v1/schedules", h.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&cap1_tok)
        .json(&CreateScheduleRequest {
            mission_id: m2.id.clone(),
            worker_id: None,
            name: "Unauthorized".to_string(),
            prompt: "Should fail".to_string(),
            kind: ScheduleKind::Interval,
            interval_secs: Some(300),
            cron_expr: None,
            tz_offset_mins: None,
            tz_label: None,
            run_at: None,
            overlap_policy: None,
        })
        .send()
        .await
        .expect("cap forbidden");
    assert_eq!(cap_forbidden.status(), 403);

    let worker_forbidden = client
        .post(format!("{}/v1/schedules", h.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&w1_tok)
        .json(&CreateScheduleRequest {
            mission_id: m1.id.clone(),
            worker_id: None,
            name: "WorkerToCap".to_string(),
            prompt: "Should fail".to_string(),
            kind: ScheduleKind::Interval,
            interval_secs: Some(300),
            cron_expr: None,
            tz_offset_mins: None,
            tz_label: None,
            run_at: None,
            overlap_policy: None,
        })
        .send()
        .await
        .expect("worker forbidden");
    assert_eq!(worker_forbidden.status(), 403);

    let created_resp = client
        .post(format!("{}/v1/schedules", h.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&cap1_tok)
        .json(&CreateScheduleRequest {
            mission_id: m1.id.clone(),
            worker_id: None,
            name: "Captain Standup".to_string(),
            prompt: "Summarize crew progress".to_string(),
            kind: ScheduleKind::Interval,
            interval_secs: Some(900),
            cron_expr: None,
            tz_offset_mins: Some(0),
            tz_label: Some("UTC".to_string()),
            run_at: None,
            overlap_policy: Some(OverlapPolicy::SkipIfBusy),
        })
        .send()
        .await
        .expect("create");
    assert_eq!(created_resp.status(), 200);
    let created: ScheduleWithPreviewResponse = created_resp.json().await.expect("created json");
    assert_eq!(created.next_runs.len(), 5);
    let sid = created.schedule.id.as_str().to_string();

    let patched_resp = client
        .patch(format!("{}/v1/schedules/{sid}", h.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&cap1_tok)
        .json(&UpdateScheduleRequest {
            name: Some("Captain Digest".to_string()),
            overlap_policy: Some(OverlapPolicy::Queue),
            ..UpdateScheduleRequest::default()
        })
        .send()
        .await
        .expect("patch");
    assert_eq!(patched_resp.status(), 200);
    let patched: ScheduleWithPreviewResponse = patched_resp.json().await.expect("patched json");
    assert_eq!(patched.schedule.name, "Captain Digest");
    assert_eq!(patched.schedule.overlap_policy, OverlapPolicy::Queue);

    let paused_resp = client
        .post(format!("{}/v1/schedules/{sid}/pause", h.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&cap1_tok)
        .send()
        .await
        .expect("pause");
    assert_eq!(paused_resp.status(), 200);
    let paused: ScheduleWithPreviewResponse = paused_resp.json().await.expect("paused json");
    assert_eq!(paused.schedule.status, ScheduleStatus::Paused);

    let resumed_resp = client
        .post(format!("{}/v1/schedules/{sid}/resume", h.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&cap1_tok)
        .send()
        .await
        .expect("resume");
    assert_eq!(resumed_resp.status(), 200);
    let resumed: ScheduleWithPreviewResponse = resumed_resp.json().await.expect("resumed json");
    assert_eq!(resumed.schedule.status, ScheduleStatus::Active);

    let run_now_resp = client
        .post(format!("{}/v1/schedules/{sid}/run-now", h.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&cap1_tok)
        .send()
        .await
        .expect("run-now");
    assert_eq!(run_now_resp.status(), 200);
    let run_now: RunNowScheduleResponse = run_now_resp.json().await.expect("run-now json");
    assert_eq!(run_now.run.outcome, ScheduleRunOutcome::Manual);
    assert!(run_now.run.chat_message_id.is_some());

    let runs_resp = client
        .get(format!("{}/v1/schedules/{sid}/runs", h.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&cap1_tok)
        .send()
        .await
        .expect("runs");
    assert_eq!(runs_resp.status(), 200);
    let runs: ListScheduleRunsResponse = runs_resp.json().await.expect("runs json");
    assert_eq!(runs.runs.len(), 1);

    let mcp_tools_resp = client
        .post(format!("{}/mcp", h.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }))
        .send()
        .await
        .expect("mcp tools/list");
    assert_eq!(mcp_tools_resp.status(), 200);
    let mcp_tools_val: Value = mcp_tools_resp.json().await.expect("mcp tools json");
    let tool_names: Vec<&str> = mcp_tools_val["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in [
        "schedule_list",
        "schedule_create",
        "schedule_update",
        "schedule_pause",
        "schedule_resume",
        "schedule_run_now",
        "schedule_delete",
        "schedule_runs",
    ] {
        assert!(
            tool_names.contains(&expected),
            "MCP tools/list missing {expected}"
        );
    }

    let mcp_create = client
        .post(format!("{}/mcp", h.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "schedule_create",
                "arguments": {
                    "mission_id": m2.id.as_str(),
                    "name": "MCP Cron",
                    "prompt": "Run nightly QA",
                    "kind": "cron",
                    "cron_expr": "0 2 * * *",
                    "tz_offset_mins": 0,
                    "overlap_policy": "skip_if_busy"
                }
            }
        }))
        .send()
        .await
        .expect("mcp create");
    let mcp_created_val: Value = mcp_create.json().await.expect("mcp create json");
    assert_eq!(mcp_created_val["result"]["isError"], json!(false));
    let mcp_sid = mcp_created_val["result"]["structuredContent"]["schedule"]["id"]
        .as_str()
        .expect("mcp schedule id")
        .to_string();

    let mcp_del = client
        .post(format!("{}/mcp", h.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "schedule_delete",
                "arguments": { "schedule_id": mcp_sid }
            }
        }))
        .send()
        .await
        .expect("mcp delete");
    let mcp_del_val: Value = mcp_del.json().await.expect("mcp delete json");
    assert_eq!(mcp_del_val["result"]["isError"], json!(false));

    let mcp_in_create = client
        .post(format!("{}/mcp", h.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&cap1_tok)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "schedule_create",
                "arguments": {
                    "mission_id": m1.id.as_str(),
                    "name": "MCP Relative Self Timer",
                    "prompt": "Check CI status in 1m",
                    "in_duration": "1m"
                }
            }
        }))
        .send()
        .await
        .expect("mcp relative create");
    let mcp_in_val: Value = mcp_in_create.json().await.expect("mcp relative json");
    assert_eq!(mcp_in_val["result"]["isError"], json!(false));
    assert_eq!(
        mcp_in_val["result"]["structuredContent"]["schedule"]["kind"],
        "once"
    );
    let mcp_in_sid = mcp_in_val["result"]["structuredContent"]["schedule"]["id"]
        .as_str()
        .expect("mcp in schedule id")
        .to_string();
    let mcp_in_del = client
        .post(format!("{}/mcp", h.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&cap1_tok)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "schedule_delete",
                "arguments": { "schedule_id": mcp_in_sid }
            }
        }))
        .send()
        .await
        .expect("mcp in delete");
    let mcp_in_del_val: Value = mcp_in_del.json().await.expect("mcp in delete json");
    assert_eq!(mcp_in_del_val["result"]["isError"], json!(false));

    let list_resp = client
        .get(format!("{}/v1/schedules", h.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("list all");
    let listed: ListSchedulesResponse = list_resp.json().await.expect("list json");
    assert_eq!(listed.schedules.len(), 1);

    let events = h
        .state
        .store
        .list_events_since(&op, 0, 200)
        .expect("events");
    let event_kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
    assert!(event_kinds.contains(&"schedule.created"));
    assert!(event_kinds.contains(&"schedule.updated"));
    assert!(event_kinds.contains(&"schedule.fired"));
    assert!(event_kinds.contains(&"schedule.deleted"));

    let audit = h.state.store.list_audit(&op, 200).expect("audit");
    let audit_actions: Vec<&str> = audit.iter().map(|a| a.action.as_str()).collect();
    assert!(audit_actions.contains(&"schedule.created"));
    assert!(audit_actions.contains(&"schedule.updated"));
    assert!(audit_actions.contains(&"schedule.fired"));
    assert!(audit_actions.contains(&"schedule.deleted"));

    let cli_bin = std::env::current_exe()
        .expect("exe")
        .parent()
        .expect("deps")
        .parent()
        .expect("debug")
        .join("helmroom");
    if cli_bin.is_file() {
        let out = common::cli_command(&cli_bin)
            .args([
                "--url",
                &h.url,
                "--json",
                "schedule",
                "create",
                "--mission",
                m1.id.as_str(),
                "--name",
                "CLI Timer",
                "--prompt",
                "Check from CLI",
                "--every",
                "15m",
                "--overlap",
                "skip",
            ])
            .output()
            .expect("run captain cli create");
        assert!(
            out.status.success(),
            "CLI schedule create failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let cli_created: Value = serde_json::from_slice(&out.stdout).expect("cli json");
        assert_eq!(cli_created["schedule"]["name"], "CLI Timer");
        let cli_sid = cli_created["schedule"]["id"]
            .as_str()
            .expect("cli schedule id")
            .to_string();

        let list_out = common::cli_command(&cli_bin)
            .args([
                "--url",
                &h.url,
                "--json",
                "schedule",
                "list",
                "--mission",
                m1.id.as_str(),
            ])
            .output()
            .expect("cli list");
        assert!(list_out.status.success());

        let pause_out = common::cli_command(&cli_bin)
            .args(["--url", &h.url, "--json", "schedule", "pause", &cli_sid])
            .output()
            .expect("cli pause");
        assert!(pause_out.status.success());
        let pause_val: Value = serde_json::from_slice(&pause_out.stdout).expect("pause json");
        assert_eq!(pause_val["schedule"]["status"], "paused");

        let resume_out = common::cli_command(&cli_bin)
            .args(["--url", &h.url, "--json", "schedule", "resume", &cli_sid])
            .output()
            .expect("cli resume");
        assert!(resume_out.status.success());
        let resume_val: Value = serde_json::from_slice(&resume_out.stdout).expect("resume json");
        assert_eq!(resume_val["schedule"]["status"], "active");

        let run_out = common::cli_command(&cli_bin)
            .args(["--url", &h.url, "--json", "schedule", "run-now", &cli_sid])
            .output()
            .expect("cli run-now");
        assert!(run_out.status.success());

        let runs_out = common::cli_command(&cli_bin)
            .args([
                "--url", &h.url, "--json", "schedule", "runs", &cli_sid, "--limit", "5",
            ])
            .output()
            .expect("cli runs");
        assert!(runs_out.status.success());
        let runs_val: Value = serde_json::from_slice(&runs_out.stdout).expect("runs json");
        assert_eq!(runs_val["runs"].as_array().expect("runs arr").len(), 1);

        let del_out = common::cli_command(&cli_bin)
            .args(["--url", &h.url, "--json", "schedule", "delete", &cli_sid])
            .output()
            .expect("cli delete");
        assert!(del_out.status.success());

        let in_out = common::cli_command(&cli_bin)
            .env("HELMROOM_MISSION_ID", m1.id.as_str())
            .env("HELMROOM_TOKEN", &cap1_tok)
            .args([
                "--url",
                &h.url,
                "--json",
                "schedule",
                "create",
                "--name",
                "Self Wake Poll",
                "--in",
                "1m",
                "--prompt",
                "Poll CI and reply",
            ])
            .output()
            .expect("cli --in create");
        assert!(
            in_out.status.success(),
            "Captain CLI schedule create --in failed: {}",
            String::from_utf8_lossy(&in_out.stderr)
        );
        let in_created: Value = serde_json::from_slice(&in_out.stdout).expect("in json");
        assert_eq!(in_created["schedule"]["kind"], "once");
        let in_sid = in_created["schedule"]["id"]
            .as_str()
            .expect("in schedule id")
            .to_string();
        let in_del = common::cli_command(&cli_bin)
            .env("HELMROOM_TOKEN", &cap1_tok)
            .args(["--url", &h.url, "--json", "schedule", "delete", &in_sid])
            .output()
            .expect("cli in delete");
        assert!(in_del.status.success());
    }

    let _ = h.shutdown_tx.send(true);
}
