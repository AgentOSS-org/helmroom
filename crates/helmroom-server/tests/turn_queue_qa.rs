#![cfg(unix)]

use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use helmroom_core::clock::{Clock, SystemClock, Timestamp};
use helmroom_core::contract::{
    CreateAccountRequest, CreateMissionRequest, ListAuditResponse, ListChatResponse,
    MissionDetailResponse, PROTOCOL_HEADER, PROTOCOL_VERSION, SendChatRequest,
    SendMissionMessageRequest, SpawnWorkerRequest,
};
use helmroom_core::provider::{ProviderPlan, ReasoningEffort};
use helmroom_core::state::WorkerState;
use helmroom_core::types::{
    ChatRelation, Mission, ProviderAccount, QueuedTurnKind, Worker, WorkerId,
};
use helmroom_server::supervisor::{
    CrewReportKind, QueuedInboxItem, WorkerReplyDestination, compose_coalesced_batch,
    is_silent_turn_reply,
};
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::CaptainStore;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::watch;

struct LiveTestHarness {
    url: String,
    state: Arc<AppState>,
    shutdown_tx: watch::Sender<bool>,
    tmp: tempfile::TempDir,
}

impl Drop for LiveTestHarness {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }
}

fn write_executable(path: &Path, script: &str) -> Result<(), String> {
    fs::write(path, script).map_err(|e| e.to_string())?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())
}

async fn spawn_live_server() -> Result<LiveTestHarness, String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let store =
        Arc::new(CaptainStore::open(tmp.path().join("captain.db")).map_err(|e| e.to_string())?);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let url = format!("http://{addr}");
    let supervisor = Arc::new(Supervisor::new(
        Arc::clone(&store),
        RuntimeMode::Live,
        url.clone(),
    ));
    let (shutdown_tx, rx) = watch::channel(false);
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
    let mut shut_rx = shutdown_tx.subscribe();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = shut_rx.changed().await;
            })
            .await;
    });
    Ok(LiveTestHarness {
        url,
        state,
        shutdown_tx,
        tmp,
    })
}

async fn register_claude_seat(
    client: &reqwest::Client,
    url: &str,
    cli_path: &Path,
    label: &str,
) -> Result<ProviderAccount, String> {
    client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: label.to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: cli_path.display().to_string(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-oat01-turn-queue-qa".to_string(),
            is_default: true,
        })
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())
}

async fn create_captain_mission(
    client: &reqwest::Client,
    url: &str,
    name: &str,
) -> Result<Mission, String> {
    client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some(name.to_string()),
            captain_avatar: Some("compass".to_string()),
            title: name.to_string(),
            goal: "Verify turn-queue deduplication, eviction, and silent wakes".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Low),
            sandbox_profile_id: None,
        })
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())
}

async fn mint_captain_token(
    client: &reqwest::Client,
    url: &str,
    mission_id: &str,
) -> Result<String, String> {
    let resp: serde_json::Value = client
        .post(format!("{url}/v1/auth/tokens"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "label": "captain-qa",
            "role": "captain",
            "mission_id": mission_id,
        }))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    resp["token"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "missing captain bearer token".to_string())
}

async fn get_mission_detail(
    client: &reqwest::Client,
    url: &str,
    mission_id: &str,
) -> Result<MissionDetailResponse, String> {
    client
        .get(format!("{url}/v1/missions/{mission_id}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())
}

async fn get_captain_chat(
    client: &reqwest::Client,
    url: &str,
    mission_id: &str,
) -> Result<ListChatResponse, String> {
    client
        .get(format!("{url}/v1/chat?mission_id={mission_id}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())
}

async fn wait_for_log_lines(
    path: &Path,
    expected: usize,
    timeout: Duration,
) -> Result<Vec<String>, String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(text) = fs::read_to_string(path) {
            let lines: Vec<String> = text.lines().map(str::to_string).collect();
            if lines.len() >= expected {
                return Ok(lines);
            }
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let existing = fs::read_to_string(path).unwrap_or_default();
    Err(format!(
        "timed out waiting for {expected} log lines in {path:?}; got:\n{existing}"
    ))
}

async fn wait_for_captain_idle(
    client: &reqwest::Client,
    url: &str,
    mission_id: &str,
    timeout: Duration,
) -> Result<MissionDetailResponse, String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let detail = get_mission_detail(client, url, mission_id).await?;
        if let Some(ref st) = detail.captain_run_state
            && st.phase == "idle"
            && st.queued_turns == 0
        {
            return Ok(detail);
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let detail = get_mission_detail(client, url, mission_id).await?;
    Err(format!("timed out waiting for captain idle: {detail:#?}"))
}

#[test]
fn is_silent_turn_reply_recognizes_silent_tokens_and_rejects_prose() {
    assert!(is_silent_turn_reply("[SILENT]"));
    assert!(is_silent_turn_reply(" [silent] "));
    assert!(is_silent_turn_reply("`[SILENT]`"));
    assert!(is_silent_turn_reply("```\n[SILENT]\n```"));
    assert!(is_silent_turn_reply(""));
    assert!(is_silent_turn_reply("   \n\t "));

    assert!(!is_silent_turn_reply("SILENT"));
    assert!(!is_silent_turn_reply("[SILENT] finished"));
    assert!(!is_silent_turn_reply("Note: [SILENT]"));
    assert!(!is_silent_turn_reply("Crewmate Alpha finished the patch."));
}

#[test]
fn compose_coalesced_batch_sets_allow_silent_for_crew_only_non_failure_wakes() {
    let crew_report = QueuedInboxItem {
        id: "q-1".to_string(),
        kind: QueuedTurnKind::CrewReport,
        sender: "Scout".to_string(),
        body: "Patch uploaded".to_string(),
        reply_dest: WorkerReplyDestination::Human,
        queued_at: Timestamp::from_unix_secs(1000),
        dedupe_key: Some("w-scout".to_string()),
        report_kind: Some(CrewReportKind::ExplicitMessage),
    };
    let crew_done = QueuedInboxItem {
        id: "q-2".to_string(),
        kind: QueuedTurnKind::CrewReport,
        sender: "Tester".to_string(),
        body: "Tests green".to_string(),
        reply_dest: WorkerReplyDestination::Human,
        queued_at: Timestamp::from_unix_secs(1001),
        dedupe_key: Some("w-tester".to_string()),
        report_kind: Some(CrewReportKind::TurnCompleted),
    };
    let crew_only = compose_coalesced_batch(&[crew_report.clone(), crew_done], true, 1);
    assert!(
        crew_only.allow_silent,
        "crewmate-only non-failure wakes must allow [SILENT]"
    );
    assert!(
        crew_only.prompt.contains("[SILENT]"),
        "crewmate-only non-failure wake prompt must document [SILENT]: {}",
        crew_only.prompt
    );

    let human = QueuedInboxItem {
        id: "q-3".to_string(),
        kind: QueuedTurnKind::Human,
        sender: "You".to_string(),
        body: "What is the status?".to_string(),
        reply_dest: WorkerReplyDestination::Human,
        queued_at: Timestamp::from_unix_secs(1002),
        dedupe_key: None,
        report_kind: None,
    };
    let human_only = compose_coalesced_batch(std::slice::from_ref(&human), true, 0);
    assert!(
        !human_only.allow_silent,
        "human-only wake must never allow silent suppression"
    );

    let mixed = compose_coalesced_batch(&[human, crew_report.clone()], true, 1);
    assert!(
        !mixed.allow_silent,
        "batch containing any human item must set allow_silent = false"
    );

    let failure = QueuedInboxItem {
        id: "q-4".to_string(),
        kind: QueuedTurnKind::CrewReport,
        sender: "Builder".to_string(),
        body: "exit code 1".to_string(),
        reply_dest: WorkerReplyDestination::Human,
        queued_at: Timestamp::from_unix_secs(1003),
        dedupe_key: Some("w-builder".to_string()),
        report_kind: Some(CrewReportKind::Failed),
    };
    let failed_batch = compose_coalesced_batch(&[crew_report, failure], true, 0);
    assert!(
        !failed_batch.allow_silent,
        "batch containing a failure alert must set allow_silent = false"
    );
}

#[tokio::test]
async fn live_explicit_report_suppresses_completed_double_wake_and_resets_next_turn() {
    let harness = spawn_live_server().await.expect("spawn server");
    let client = reqwest::Client::new();

    let cap_log = harness.tmp.path().join("captain_calls.log");
    let cap_done_report = harness.tmp.path().join("captain_processed_report");
    let release_worker = harness.tmp.path().join("release_worker_turn1");
    let fake_cli = harness.tmp.path().join("fake-claude-double-wake");

    let host_crewmate_id = std::env::var("HELMROOM_CREWMATE_ID")
        .or_else(|_| std::env::var("CAPTAIN_CREWMATE_ID"))
        .unwrap_or_default();
    let script = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
CAP_LOG="{}"
CAP_DONE="{}"
REL_WORKER="{}"
HOST_CID="{}"
ARGS="$*"
FLAT="${{ARGS//$'\n'/ }}"

if [ -n "${{HELMROOM_CREWMATE_ID:-}}" ] && [ "${{HELMROOM_CREWMATE_ID}}" != "$HOST_CID" ]; then
  if [[ "$ARGS" == *"TURN_1_EXPLICIT"* ]]; then
    curl -sS -X POST "$HELMROOM_URL/v1/chat" \
      -H "Authorization: Bearer $HELMROOM_TOKEN" \
      -H "Content-Type: application/json" \
      -H "X-Helmroom-Protocol: 1" \
      -d "{{\"mission_id\":\"$HELMROOM_MISSION_ID\",\"from_worker_id\":\"$HELMROOM_CREWMATE_ID\",\"body\":\"EXPLICIT_REPORT_TURN_1\"}}" >/dev/null
    for _ in $(seq 1 120); do
      if [ -f "$REL_WORKER" ]; then
        break
      fi
      sleep 0.05
    done
    echo '{{"type":"system","subtype":"init","session_id":"sess-w-1"}}'
    echo '{{"type":"result","subtype":"success","session_id":"sess-w-1","result":"Worker turn 1 private completion summary"}}'
    exit 0
  fi
  echo '{{"type":"system","subtype":"init","session_id":"sess-w-1"}}'
  echo '{{"type":"result","subtype":"success","session_id":"sess-w-1","result":"TURN_2_IMPLICIT_COMPLETION_SUMMARY"}}'
  exit 0
fi

printf 'CAPTAIN_CALL|%s\n' "$FLAT" >> "$CAP_LOG"
if [[ "$ARGS" == *"EXPLICIT_REPORT_TURN_1"* ]]; then
  touch "$CAP_DONE"
fi
if [[ "$ARGS" == *"HOLD_CAPTAIN_WARMUP"* ]]; then
  sleep 0.25
fi
echo '{{"type":"system","subtype":"init","session_id":"sess-cap-1"}}'
echo '{{"type":"result","subtype":"success","session_id":"sess-cap-1","result":"Captain acknowledged"}}'
"#,
        cap_log.display(),
        cap_done_report.display(),
        release_worker.display(),
        host_crewmate_id,
    );
    write_executable(&fake_cli, &script).expect("write fake cli");

    let _ = register_claude_seat(&client, &harness.url, &fake_cli, "DoubleWakeSeat")
        .await
        .expect("register seat");
    let mission = create_captain_mission(&client, &harness.url, "NoDoubleWake")
        .await
        .expect("create mission");
    let cap_token = mint_captain_token(&client, &harness.url, mission.id.as_str())
        .await
        .expect("mint token");

    assert!(
        client
            .post(format!("{}/v1/chat", harness.url))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: mission.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: "HOLD_CAPTAIN_WARMUP".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("warmup")
            .status()
            .is_success()
    );
    wait_for_log_lines(&cap_log, 1, Duration::from_secs(6))
        .await
        .expect("warmup log");

    let worker: Worker = client
        .post(format!("{}/v1/workers", harness.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&cap_token)
        .json(&SpawnWorkerRequest {
            mission_id: mission.id.clone(),
            parent_worker_id: None,
            name: Some("Reporter".to_string()),
            avatar: Some("scout".to_string()),
            title: "Explicit reporter".to_string(),
            role: None,
            prompt: "TURN_1_EXPLICIT".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-sonnet-4-6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn worker")
        .json()
        .await
        .expect("worker json");

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !cap_done_report.exists() {
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(
        cap_done_report.exists(),
        "Captain must pop and process [reported] while worker turn 1 is still active"
    );
    wait_for_captain_idle(
        &client,
        &harness.url,
        mission.id.as_str(),
        Duration::from_secs(6),
    )
    .await
    .expect("captain idle");

    fs::write(&release_worker, "go").expect("release worker");

    let mut worker_finished = false;
    let finish_deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < finish_deadline {
        let detail = get_mission_detail(&client, &harness.url, mission.id.as_str())
            .await
            .expect("detail");
        let w_done = detail
            .workers
            .iter()
            .find(|w| w.id == worker.id)
            .is_some_and(|w| w.state == WorkerState::ReadyForReview);
        let w_idle = detail
            .worker_run_states
            .get(worker.id.as_str())
            .is_some_and(|st| st.phase == "idle");
        if w_done && w_idle {
            worker_finished = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(
        worker_finished,
        "Worker must still transition to ReadyForReview and idle normally"
    );

    tokio::time::sleep(Duration::from_millis(1600)).await;
    let calls_after_turn1: Vec<String> = fs::read_to_string(&cap_log)
        .expect("read cap log")
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(
        calls_after_turn1.len(),
        2,
        "Captain must NOT get a redundant [completed] wake after already processing [reported]: {calls_after_turn1:?}"
    );
    assert!(calls_after_turn1[1].contains("EXPLICIT_REPORT_TURN_1"));
    assert!(calls_after_turn1[1].contains("[reported]"));

    assert!(
        client
            .post(format!("{}/v1/chat", harness.url))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .bearer_auth(&cap_token)
            .json(&SendChatRequest {
                mission_id: mission.id.clone(),
                target_worker_id: Some(worker.id.clone()),
                from_worker_id: None,
                from_mission_id: None,
                body: "TURN_2_NO_EXPLICIT_REPORT".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("send turn 2")
            .status()
            .is_success()
    );

    let calls_after_turn2 = wait_for_log_lines(&cap_log, 3, Duration::from_secs(10))
        .await
        .expect("turn 2 wake");
    assert!(
        calls_after_turn2[2].contains("[completed]")
            && calls_after_turn2[2].contains("TURN_2_IMPLICIT_COMPLETION_SUMMARY"),
        "Worker turn 2 finishing without explicit report must wake Captain with [completed]: {:?}",
        calls_after_turn2[2]
    );
}

#[tokio::test]
async fn live_explicit_report_then_worker_failure_still_wakes_captain() {
    let harness = spawn_live_server().await.expect("spawn server");
    let client = reqwest::Client::new();

    let cap_log = harness.tmp.path().join("captain_fail_calls.log");
    let cap_saw_report = harness.tmp.path().join("captain_saw_report");
    let release_crash = harness.tmp.path().join("release_crash");
    let fake_cli = harness.tmp.path().join("fake-claude-report-then-fail");

    let host_crewmate_id = std::env::var("HELMROOM_CREWMATE_ID")
        .or_else(|_| std::env::var("CAPTAIN_CREWMATE_ID"))
        .unwrap_or_default();
    let script = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
CAP_LOG="{}"
CAP_SAW="{}"
REL_CRASH="{}"
HOST_CID="{}"
ARGS="$*"
FLAT="${{ARGS//$'\n'/ }}"

if [ -n "${{HELMROOM_CREWMATE_ID:-}}" ] && [ "${{HELMROOM_CREWMATE_ID}}" != "$HOST_CID" ]; then
  curl -sS -X POST "$HELMROOM_URL/v1/chat" \
    -H "Authorization: Bearer $HELMROOM_TOKEN" \
    -H "Content-Type: application/json" \
    -H "X-Helmroom-Protocol: 1" \
    -d "{{\"mission_id\":\"$HELMROOM_MISSION_ID\",\"from_worker_id\":\"$HELMROOM_CREWMATE_ID\",\"body\":\"PARTIAL_PROGRESS_BEFORE_CRASH\"}}" >/dev/null
  for _ in $(seq 1 120); do
    if [ -f "$REL_CRASH" ]; then
      break
    fi
    sleep 0.05
  done
  echo '{{"type":"result","is_error":true,"errors":["WORKER_FATAL_CRASH_AFTER_REPORT"]}}'
  exit 1
fi

printf 'CAPTAIN_CALL|%s\n' "$FLAT" >> "$CAP_LOG"
if [[ "$ARGS" == *"PARTIAL_PROGRESS_BEFORE_CRASH"* ]]; then
  touch "$CAP_SAW"
fi
if [[ "$ARGS" == *"WARMUP_BUSY"* ]]; then
  sleep 0.25
fi
echo '{{"type":"system","subtype":"init","session_id":"sess-cap-fail"}}'
echo '{{"type":"result","subtype":"success","session_id":"sess-cap-fail","result":"Captain processed update"}}'
"#,
        cap_log.display(),
        cap_saw_report.display(),
        release_crash.display(),
        host_crewmate_id,
    );
    write_executable(&fake_cli, &script).expect("write fake cli");

    let _ = register_claude_seat(&client, &harness.url, &fake_cli, "FailAlertSeat")
        .await
        .expect("register seat");
    let mission = create_captain_mission(&client, &harness.url, "CrashWatcher")
        .await
        .expect("create mission");
    let cap_token = mint_captain_token(&client, &harness.url, mission.id.as_str())
        .await
        .expect("mint token");

    assert!(
        client
            .post(format!("{}/v1/chat", harness.url))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: mission.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: "WARMUP_BUSY".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("warmup")
            .status()
            .is_success()
    );
    wait_for_log_lines(&cap_log, 1, Duration::from_secs(6))
        .await
        .expect("warmup log");

    let worker: Worker = client
        .post(format!("{}/v1/workers", harness.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&cap_token)
        .json(&SpawnWorkerRequest {
            mission_id: mission.id.clone(),
            parent_worker_id: None,
            name: Some("Crasher".to_string()),
            avatar: Some("bolt".to_string()),
            title: "Reports then crashes".to_string(),
            role: None,
            prompt: "Run and fail".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-sonnet-4-6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn crasher")
        .json()
        .await
        .expect("crasher json");

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !cap_saw_report.exists() {
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(
        cap_saw_report.exists(),
        "Captain must process explicit report first"
    );
    wait_for_captain_idle(
        &client,
        &harness.url,
        mission.id.as_str(),
        Duration::from_secs(6),
    )
    .await
    .expect("captain idle");

    fs::write(&release_crash, "crash").expect("release crash");

    let calls = wait_for_log_lines(&cap_log, 3, Duration::from_secs(10))
        .await
        .expect("failure wake");
    assert!(
        calls[2].contains("[Crewmate failure alert]")
            && calls[2].contains("WORKER_FATAL_CRASH_AFTER_REPORT"),
        "Failure alert must still wake Captain even after an explicit report: {:?}",
        calls[2]
    );
    let detail = get_mission_detail(&client, &harness.url, mission.id.as_str())
        .await
        .expect("detail");
    let w_state = detail
        .workers
        .iter()
        .find(|w| w.id == worker.id)
        .map(|w| w.state);
    assert_eq!(w_state, Some(WorkerState::Failed));
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn live_captain_direct_reply_evicts_stale_crew_report_preserving_failed_and_human() {
    let harness = spawn_live_server().await.expect("spawn server");
    let client = reqwest::Client::new();

    let cap_log = harness.tmp.path().join("captain_evict_calls.log");
    let hold1_release = harness.tmp.path().join("release_hold_1");
    let hold2_release = harness.tmp.path().join("release_hold_2");
    let fake_cli = harness.tmp.path().join("fake-claude-evict");

    let host_crewmate_id = std::env::var("HELMROOM_CREWMATE_ID")
        .or_else(|_| std::env::var("CAPTAIN_CREWMATE_ID"))
        .unwrap_or_default();
    let script = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
CAP_LOG="{}"
REL1="{}"
REL2="{}"
HOST_CID="{}"
ARGS="$*"
FLAT="${{ARGS//$'\n'/ }}"

if [ -n "${{HELMROOM_CREWMATE_ID:-}}" ] && [ "${{HELMROOM_CREWMATE_ID}}" != "$HOST_CID" ]; then
  echo '{{"type":"system","subtype":"init","session_id":"sess-child"}}'
  echo '{{"type":"result","subtype":"success","session_id":"sess-child","result":"child ok"}}'
  exit 0
fi

printf 'CAPTAIN_CALL|%s\n' "$FLAT" >> "$CAP_LOG"
if [[ "$ARGS" == *"HOLD_EVICT_1"* ]]; then
  echo '{{"type":"system","subtype":"init","session_id":"sess-evict-1"}}'
  for _ in $(seq 1 200); do
    if [ -f "$REL1" ]; then
      break
    fi
    sleep 0.05
  done
  echo '{{"type":"result","subtype":"success","session_id":"sess-evict-1","result":"Hold 1 done"}}'
  exit 0
fi
if [[ "$ARGS" == *"HOLD_EVICT_2"* ]]; then
  echo '{{"type":"system","subtype":"init","session_id":"sess-evict-2"}}'
  for _ in $(seq 1 200); do
    if [ -f "$REL2" ]; then
      break
    fi
    sleep 0.05
  done
  echo '{{"type":"result","subtype":"success","session_id":"sess-evict-2","result":"Hold 2 done"}}'
  exit 0
fi
echo '{{"type":"system","subtype":"init","session_id":"sess-evict-next"}}'
echo '{{"type":"result","subtype":"success","session_id":"sess-evict-next","result":"Followup done"}}'
"#,
        cap_log.display(),
        hold1_release.display(),
        hold2_release.display(),
        host_crewmate_id,
    );
    write_executable(&fake_cli, &script).expect("write fake cli");

    let _ = register_claude_seat(&client, &harness.url, &fake_cli, "EvictSeat")
        .await
        .expect("register seat");
    let mission = create_captain_mission(&client, &harness.url, "EvictCaptain")
        .await
        .expect("create mission");
    let cap_token = mint_captain_token(&client, &harness.url, mission.id.as_str())
        .await
        .expect("mint token");

    let op = helmroom_core::auth::Principal::operator(mission.workspace_id.clone(), "operator");
    let w1 = harness
        .state
        .store
        .spawn_worker(
            &op,
            &mission.id,
            "Worker One",
            "Task 1",
            ProviderPlan::Claude,
        )
        .expect("spawn w1");
    let w2 = harness
        .state
        .store
        .spawn_worker(
            &op,
            &mission.id,
            "Worker Two",
            "Task 2",
            ProviderPlan::Claude,
        )
        .expect("spawn w2");
    let _ = harness.state.store.transition_worker(
        &op,
        &w1.id,
        helmroom_core::state::WorkerTransition::Start,
        Some("started"),
    );
    let _ = harness.state.store.transition_worker(
        &op,
        &w1.id,
        helmroom_core::state::WorkerTransition::Fail,
        Some("stopped for queue test"),
    );
    let _ = harness.state.store.transition_worker(
        &op,
        &w2.id,
        helmroom_core::state::WorkerTransition::Start,
        Some("started"),
    );
    let _ = harness.state.store.transition_worker(
        &op,
        &w2.id,
        helmroom_core::state::WorkerTransition::Fail,
        Some("stopped for queue test"),
    );

    assert!(
        client
            .post(format!("{}/v1/chat", harness.url))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: mission.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: "HOLD_EVICT_1".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("hold1")
            .status()
            .is_success()
    );
    wait_for_log_lines(&cap_log, 1, Duration::from_secs(6))
        .await
        .expect("hold1 log");

    harness.state.supervisor.queue_captain_crew_report(
        mission.workspace_id.clone(),
        mission.id.clone(),
        w1.id.as_str().to_string(),
        w1.name.clone(),
        CrewReportKind::ExplicitMessage,
        "STALE_REPORT_FROM_W1".to_string(),
    );
    harness.state.supervisor.queue_captain_crew_report(
        mission.workspace_id.clone(),
        mission.id.clone(),
        w2.id.as_str().to_string(),
        w2.name.clone(),
        CrewReportKind::Failed,
        "CRITICAL_FAILURE_FROM_W2".to_string(),
    );
    assert!(
        client
            .post(format!("{}/v1/chat", harness.url))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: mission.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: "HUMAN_MUST_SURVIVE".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("human ping")
            .status()
            .is_success()
    );

    let before = get_mission_detail(&client, &harness.url, mission.id.as_str())
        .await
        .expect("before detail");
    let st_before = before.captain_run_state.expect("before run state");
    assert_eq!(st_before.queued_turns, 3);
    assert_eq!(st_before.queued_human_turns, 1);
    assert_eq!(st_before.queued_auto_turns, 2);

    assert!(
        client
            .post(format!("{}/v1/chat", harness.url))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: mission.id.clone(),
                target_worker_id: Some(w1.id.clone()),
                from_worker_id: None,
                from_mission_id: None,
                body: "Human checking in on w1".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("human msg to w1")
            .status()
            .is_success()
    );
    let after_human_dm = get_mission_detail(&client, &harness.url, mission.id.as_str())
        .await
        .expect("after human dm detail");
    assert_eq!(
        after_human_dm
            .captain_run_state
            .expect("after human dm")
            .queued_turns,
        3,
        "Human message to worker must not evict Captain's queued crew report"
    );

    assert!(
        client
            .post(format!("{}/v1/chat", harness.url))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .bearer_auth(&cap_token)
            .json(&SendChatRequest {
                mission_id: mission.id.clone(),
                target_worker_id: Some(w1.id.clone()),
                from_worker_id: None,
                from_mission_id: None,
                body: "Thanks w1, already read your update".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("captain reply to w1")
            .status()
            .is_success()
    );

    let after_evict_w1 = get_mission_detail(&client, &harness.url, mission.id.as_str())
        .await
        .expect("after evict w1 detail");
    let st_after_w1 = after_evict_w1.captain_run_state.expect("after w1 evict");
    assert_eq!(st_after_w1.queued_turns, 2);
    assert_eq!(st_after_w1.queued_human_turns, 1);
    assert_eq!(st_after_w1.queued_auto_turns, 1);

    assert!(
        client
            .post(format!("{}/v1/chat", harness.url))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .bearer_auth(&cap_token)
            .json(&SendChatRequest {
                mission_id: mission.id.clone(),
                target_worker_id: Some(w2.id.clone()),
                from_worker_id: None,
                from_mission_id: None,
                body: "Checking on w2".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("captain reply to w2")
            .status()
            .is_success()
    );

    let after_w2_reply = get_mission_detail(&client, &harness.url, mission.id.as_str())
        .await
        .expect("after w2 detail");
    let st_after_w2 = after_w2_reply.captain_run_state.expect("after w2 reply");
    assert_eq!(
        st_after_w2.queued_turns, 2,
        "Failed alert and Human message must NOT be evicted"
    );
    assert_eq!(st_after_w2.queued_human_turns, 1);
    assert_eq!(st_after_w2.queued_auto_turns, 1);

    fs::write(&hold1_release, "go").expect("release hold1");
    let calls_after_hold1 = wait_for_log_lines(&cap_log, 2, Duration::from_secs(8))
        .await
        .expect("hold1 followup");
    assert!(!calls_after_hold1[1].contains("STALE_REPORT_FROM_W1"));
    assert!(calls_after_hold1[1].contains("CRITICAL_FAILURE_FROM_W2"));
    assert!(calls_after_hold1[1].contains("HUMAN_MUST_SURVIVE"));
    wait_for_captain_idle(
        &client,
        &harness.url,
        mission.id.as_str(),
        Duration::from_secs(6),
    )
    .await
    .expect("idle after hold1");

    assert!(
        client
            .post(format!("{}/v1/chat", harness.url))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: mission.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: "HOLD_EVICT_2".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("hold2")
            .status()
            .is_success()
    );
    wait_for_log_lines(&cap_log, 3, Duration::from_secs(6))
        .await
        .expect("hold2 log");

    harness
        .state
        .supervisor
        .clear_worker_explicit_reported(&w1.id);
    harness.state.supervisor.queue_captain_crew_report(
        mission.workspace_id.clone(),
        mission.id.clone(),
        w1.id.as_str().to_string(),
        w1.name.clone(),
        CrewReportKind::TurnCompleted,
        "STALE_COMPLETION_FROM_W1".to_string(),
    );
    let queued_hold2 = get_mission_detail(&client, &harness.url, mission.id.as_str())
        .await
        .expect("hold2 detail")
        .captain_run_state
        .expect("hold2 state");
    assert_eq!(queued_hold2.queued_turns, 1);

    assert!(
        client
            .post(format!("{}/v1/chat", harness.url))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .bearer_auth(&cap_token)
            .json(&SendChatRequest {
                mission_id: mission.id.clone(),
                target_worker_id: Some(w1.id.clone()),
                from_worker_id: None,
                from_mission_id: None,
                body: "Direct follow-up while busy".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("captain reply hold2")
            .status()
            .is_success()
    );
    let evicted_hold2 = get_mission_detail(&client, &harness.url, mission.id.as_str())
        .await
        .expect("hold2 evicted detail")
        .captain_run_state
        .expect("hold2 evicted state");
    assert_eq!(evicted_hold2.queued_turns, 0);

    fs::write(&hold2_release, "go").expect("release hold2");
    wait_for_captain_idle(
        &client,
        &harness.url,
        mission.id.as_str(),
        Duration::from_secs(6),
    )
    .await
    .expect("idle after hold2");
    tokio::time::sleep(Duration::from_millis(500)).await;

    let final_calls: Vec<String> = fs::read_to_string(&cap_log)
        .expect("read final cap log")
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(
        final_calls.len(),
        3,
        "Evicting the only stale queued report must prevent any duplicate follow-up Captain turn: {final_calls:?}"
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn live_silent_captain_turns_suppress_only_internal_non_failure_wakes() {
    let harness = spawn_live_server().await.expect("spawn server");
    let client = reqwest::Client::new();

    let cap_log = harness.tmp.path().join("captain_silent_calls.log");
    let fake_cli = harness.tmp.path().join("fake-claude-silent");

    let script = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
CAP_LOG="{}"
ARGS="$*"
FLAT="${{ARGS//$'\n'/ }}"
printf 'CALL|%s\n' "$FLAT" >> "$CAP_LOG"

if [[ "$ARGS" == *"CREW_BACKTICK_SILENT"* ]]; then
  echo '{{"type":"system","subtype":"init","session_id":"sess-silent-qa"}}'
  echo '{{"type":"result","subtype":"success","session_id":"sess-silent-qa","result":"`[silent]`","usage":{{"input_tokens":50,"output_tokens":5}}}}'
  exit 0
fi

echo '{{"type":"system","subtype":"init","session_id":"sess-silent-qa"}}'
echo '{{"type":"result","subtype":"success","session_id":"sess-silent-qa","result":"[SILENT]","usage":{{"input_tokens":80,"output_tokens":8}}}}'
"#,
        cap_log.display(),
    );
    write_executable(&fake_cli, &script).expect("write silent cli");

    let _ = register_claude_seat(&client, &harness.url, &fake_cli, "SilentSeat")
        .await
        .expect("register seat");
    let mission = create_captain_mission(&client, &harness.url, "QuietCaptain")
        .await
        .expect("create mission");
    let initial_chat = get_captain_chat(&client, &harness.url, mission.id.as_str())
        .await
        .expect("initial chat");
    let initial_captain_replies = initial_chat
        .messages
        .iter()
        .filter(|m| m.sender_role == "captain" && m.relation == ChatRelation::AgentReply)
        .count();

    harness.state.supervisor.queue_captain_crew_report(
        mission.workspace_id.clone(),
        mission.id.clone(),
        "w-quiet-1".to_string(),
        "QuietWorker".to_string(),
        CrewReportKind::ExplicitMessage,
        "CREW_INTERNAL_CHECKIN".to_string(),
    );

    let calls1 = wait_for_log_lines(&cap_log, 1, Duration::from_secs(8))
        .await
        .expect("silent call 1");
    assert!(
        calls1[0].contains("[SILENT]"),
        "Crew-only non-failure wake must include [SILENT] instruction: {}",
        calls1[0]
    );
    let detail1 = wait_for_captain_idle(
        &client,
        &harness.url,
        mission.id.as_str(),
        Duration::from_secs(6),
    )
    .await
    .expect("idle 1");
    assert!(
        detail1.mission.captain_session_id.as_deref() == Some("sess-silent-qa"),
        "Silent turn must still persist Captain session_id"
    );
    assert!(
        detail1.mission.usage.input_tokens >= 80,
        "Silent turn must still record token usage"
    );

    let chat1 = get_captain_chat(&client, &harness.url, mission.id.as_str())
        .await
        .expect("chat 1");
    let replies_after_silent1 = chat1
        .messages
        .iter()
        .filter(|m| m.sender_role == "captain" && m.relation == ChatRelation::AgentReply)
        .count();
    assert_eq!(
        replies_after_silent1, initial_captain_replies,
        "Silent crew-only wake must persist ZERO new captain messages to human chatroom: {:?}",
        chat1.messages
    );

    let audit: ListAuditResponse = client
        .get(format!("{}/v1/audit?limit=50", harness.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("list audit")
        .json()
        .await
        .expect("audit json");
    assert!(
        audit
            .entries
            .iter()
            .any(|e| e.action == "captain.turn_silent"),
        "Silent turn must record captain.turn_silent audit entry"
    );

    harness.state.supervisor.queue_captain_crew_report(
        mission.workspace_id.clone(),
        mission.id.clone(),
        "w-quiet-2".to_string(),
        "QuietWorkerTwo".to_string(),
        CrewReportKind::TurnCompleted,
        "CREW_BACKTICK_SILENT".to_string(),
    );
    wait_for_log_lines(&cap_log, 2, Duration::from_secs(8))
        .await
        .expect("silent call 2");
    wait_for_captain_idle(
        &client,
        &harness.url,
        mission.id.as_str(),
        Duration::from_secs(6),
    )
    .await
    .expect("idle 2");

    let chat2 = get_captain_chat(&client, &harness.url, mission.id.as_str())
        .await
        .expect("chat 2");
    let replies_after_silent2 = chat2
        .messages
        .iter()
        .filter(|m| m.sender_role == "captain" && m.relation == ChatRelation::AgentReply)
        .count();
    assert_eq!(
        replies_after_silent2, initial_captain_replies,
        "Backticked `[silent]` crew-only wake must also persist ZERO new captain chat messages"
    );

    assert!(
        client
            .post(format!("{}/v1/chat", harness.url))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&SendChatRequest {
                mission_id: mission.id.clone(),
                target_worker_id: None,
                from_worker_id: None,
                from_mission_id: None,
                body: "HUMAN_EXPECTS_A_REPLY".to_string(),
                attachments: Vec::new(),
            })
            .send()
            .await
            .expect("send human msg")
            .status()
            .is_success()
    );
    wait_for_log_lines(&cap_log, 3, Duration::from_secs(8))
        .await
        .expect("human call 3");
    wait_for_captain_idle(
        &client,
        &harness.url,
        mission.id.as_str(),
        Duration::from_secs(6),
    )
    .await
    .expect("idle 3");

    let chat3 = get_captain_chat(&client, &harness.url, mission.id.as_str())
        .await
        .expect("chat 3");
    let captain_replies_after_human: Vec<_> = chat3
        .messages
        .iter()
        .filter(|m| m.sender_role == "captain" && m.relation == ChatRelation::AgentReply)
        .collect();
    assert_eq!(
        captain_replies_after_human.len(),
        initial_captain_replies + 1,
        "Human-prompted turn must ALWAYS persist reply even if model outputs [SILENT]"
    );
    assert_eq!(
        captain_replies_after_human.last().map(|m| m.body.as_str()),
        Some("[SILENT]")
    );

    harness.state.supervisor.queue_captain_crew_report(
        mission.workspace_id.clone(),
        mission.id.clone(),
        "w-quiet-fail".to_string(),
        "BrokenWorker".to_string(),
        CrewReportKind::Failed,
        "CRITICAL_BUILD_ERROR".to_string(),
    );
    wait_for_log_lines(&cap_log, 4, Duration::from_secs(8))
        .await
        .expect("fail call 4");
    wait_for_captain_idle(
        &client,
        &harness.url,
        mission.id.as_str(),
        Duration::from_secs(6),
    )
    .await
    .expect("idle 4");

    let chat4 = get_captain_chat(&client, &harness.url, mission.id.as_str())
        .await
        .expect("chat 4");
    let captain_replies_after_fail: Vec<_> = chat4
        .messages
        .iter()
        .filter(|m| m.sender_role == "captain" && m.relation == ChatRelation::AgentReply)
        .collect();
    assert_eq!(
        captain_replies_after_fail.len(),
        initial_captain_replies + 2,
        "Failure-alert wake must never be suppressed even if model outputs [SILENT]"
    );
}

#[tokio::test]
async fn direct_eviction_api_respects_worker_id_and_timestamp_cutoff() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(CaptainStore::open(tmp.path().join("captain.db")).expect("open store"));
    let sup = Arc::new(Supervisor::new(
        Arc::clone(&store),
        RuntimeMode::Live,
        "http://127.0.0.1:0".to_string(),
    ));
    let ws = helmroom_core::types::WorkspaceId::default_workspace();
    let op = helmroom_core::auth::Principal::operator(ws.clone(), "operator");
    let mission = store
        .create_mission(
            &op,
            "EvictDirect",
            "Check cutoff",
            "",
            "main",
            ProviderPlan::Claude,
        )
        .expect("mission");

    let w_a = WorkerId::parse("w-alpha").expect("w-alpha");
    let w_b = WorkerId::parse("w-beta").expect("w-beta");
    let now = SystemClock.now();
    let past = Timestamp::from_unix_secs(now.unix_secs().saturating_sub(60));
    let future = Timestamp::from_unix_secs(now.unix_secs().saturating_add(60));

    sup.queue_captain_crew_report(
        ws.clone(),
        mission.id.clone(),
        w_a.as_str().to_string(),
        "Alpha".to_string(),
        CrewReportKind::ExplicitMessage,
        "Alpha pending report".to_string(),
    );
    sup.queue_captain_crew_report(
        ws.clone(),
        mission.id.clone(),
        w_b.as_str().to_string(),
        "Beta".to_string(),
        CrewReportKind::Failed,
        "Beta failed".to_string(),
    );

    assert_eq!(
        sup.evict_queued_crew_report(&ws, &mission.id, &w_a, past),
        0,
        "Reports newer than up_to_ts must not be evicted"
    );
    assert_eq!(
        sup.evict_queued_crew_report(&ws, &mission.id, &w_b, future),
        0,
        "Failed reports must never be evicted"
    );
    assert_eq!(
        sup.evict_queued_crew_report(&ws, &mission.id, &w_a, future),
        1,
        "Non-failed report at or before up_to_ts must be evicted"
    );
}

#[tokio::test]
async fn captain_to_captain_mission_message_and_peer_chat_auto_wake_both_directions() {
    let harness = spawn_live_server().await.expect("spawn server");
    let client = reqwest::Client::new();
    let log_file = harness.tmp.path().join("peer-captain-wakes.log");
    let gate_file = harness.tmp.path().join("keylord-hold.gate");
    let mock_cli = harness.tmp.path().join("mock-claude-peer.sh");

    let script = format!(
        r#"#!/bin/sh
set -eu
PROMPT=""
for arg in "$@"; do
  PROMPT="$arg"
done
ONE_LINE="$(printf '%s' "$PROMPT" | tr '\n' ' ')"
CURRENT_ONLY="$ONE_LINE"
case "$ONE_LINE" in
  *"<current_message>"*)
    CURRENT_ONLY="${{ONE_LINE#*<current_message>}}"
    ;;
esac
printf '%s|%s\n' "${{HELMROOM_MISSION_ID:-unknown}}" "$ONE_LINE" >> "{log}"
case "$CURRENT_ONLY" in
  *"HOLD_BUSY"*)
    while [ -f "{gate}" ]; do
      sleep 0.05
    done
    printf '{{"type":"result","subtype":"success","session_id":"sess-busy","result":"Finished busy turn."}}\n'
    exit 0
    ;;
  *"PING_FROM_SKILLERZ"*)
    REPLY_TARGET="$(printf '%s' "$CURRENT_ONLY" | sed -n 's/.*helmroom mission message \([^ ]*\) .*/\1/p')"
    if [ -n "$REPLY_TARGET" ] && [ -n "${{HELMROOM_URL:-}}" ]; then
      curl -fsS -X POST "${{HELMROOM_URL}}/v1/missions/${{REPLY_TARGET}}/messages" \
        -H "Content-Type: application/json" \
        -H "X-Helmroom-Protocol: 1" \
        -H "Authorization: Bearer ${{HELMROOM_TOKEN:-}}" \
        -d "{{\"from_mission_id\":\"${{HELMROOM_MISSION_ID}}\",\"body\":\"PONG_FROM_KEYLORD\"}}" >/dev/null
    fi
    printf '{{"type":"result","subtype":"success","session_id":"sess-keylord","result":"[SILENT]"}}\n'
    exit 0
    ;;
esac
printf '{{"type":"result","subtype":"success","session_id":"sess-peer","result":"[SILENT]"}}\n'
"#,
        log = log_file.display(),
        gate = gate_file.display()
    );
    write_executable(&mock_cli, &script).expect("write mock cli");
    register_claude_seat(&client, &harness.url, &mock_cli, "PeerClaude")
        .await
        .expect("register seat");

    let skillerz = create_captain_mission(&client, &harness.url, "Skillerz")
        .await
        .expect("skillerz");
    let keylord = create_captain_mission(&client, &harness.url, "KeyLORD")
        .await
        .expect("keylord");
    let skillerz_token = mint_captain_token(&client, &harness.url, skillerz.id.as_str())
        .await
        .expect("skillerz token");
    let initial_keylord_replies = get_captain_chat(&client, &harness.url, keylord.id.as_str())
        .await
        .expect("initial keylord chat")
        .messages
        .iter()
        .filter(|m| m.relation == ChatRelation::AgentReply)
        .count();

    let send_resp = client
        .post(format!(
            "{}/v1/missions/{}/messages",
            harness.url,
            keylord.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&skillerz_token)
        .json(&SendMissionMessageRequest {
            body: "PING_FROM_SKILLERZ testing auto-wake".to_string(),
            from_mission_id: Some(skillerz.id.clone()),
            correlation_id: None,
            hop_depth: Some(0),
        })
        .send()
        .await
        .expect("send mission message");
    assert_eq!(send_resp.status(), 200);

    let lines = wait_for_log_lines(&log_file, 2, Duration::from_secs(8))
        .await
        .expect("both KeyLORD and Skillerz must auto-wake");
    wait_for_captain_idle(
        &client,
        &harness.url,
        keylord.id.as_str(),
        Duration::from_secs(6),
    )
    .await
    .expect("keylord idle");
    wait_for_captain_idle(
        &client,
        &harness.url,
        skillerz.id.as_str(),
        Duration::from_secs(6),
    )
    .await
    .expect("skillerz idle");

    assert!(
        lines.iter().any(|l| {
            l.starts_with(&format!("{}|", keylord.id.as_str()))
                && l.contains("[Peer Captain message from Skillerz")
                && l.contains("PING_FROM_SKILLERZ")
                && l.contains(&format!(
                    "helmroom mission message {}",
                    skillerz.id.as_str()
                ))
        }),
        "KeyLORD must auto-wake with Peer Captain prompt and reply hint; got:\n{lines:#?}"
    );
    assert!(
        lines.iter().any(|l| {
            l.starts_with(&format!("{}|", skillerz.id.as_str()))
                && l.contains("[Peer Captain message from KeyLORD")
                && l.contains("PONG_FROM_KEYLORD")
        }),
        "Skillerz must auto-wake when KeyLORD replies Pong; got:\n{lines:#?}"
    );

    let keylord_chat = get_captain_chat(&client, &harness.url, keylord.id.as_str())
        .await
        .expect("keylord chat");
    assert!(
        keylord_chat.messages.iter().any(|m| {
            m.relation == ChatRelation::PeerCaptain
                && m.sender_name == "Skillerz"
                && m.body.contains("PING_FROM_SKILLERZ")
        }),
        "Peer Captain mission message must mirror into KeyLORD's room"
    );
    let keylord_replies_after = keylord_chat
        .messages
        .iter()
        .filter(|m| m.relation == ChatRelation::AgentReply)
        .count();
    assert_eq!(
        keylord_replies_after, initial_keylord_replies,
        "KeyLORD's [SILENT] peer wake must not post new AgentReply spam to human chat: {:?}",
        keylord_chat.messages
    );

    let skillerz_chat = get_captain_chat(&client, &harness.url, skillerz.id.as_str())
        .await
        .expect("skillerz chat");
    assert!(
        skillerz_chat.messages.iter().any(|m| {
            m.relation == ChatRelation::PeerCaptain
                && m.sender_name == "KeyLORD"
                && m.body.contains("PONG_FROM_KEYLORD")
        }),
        "KeyLORD's Pong must mirror into Skillerz's room"
    );

    let init_mcp = client
        .post(format!("{}/mcp", harness.url))
        .bearer_auth(&skillerz_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        }))
        .send()
        .await
        .expect("mcp init");
    assert_eq!(init_mcp.status(), 200);
    let mcp_sid = init_mcp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .expect("mcp session id")
        .to_string();

    let mcp_call = client
        .post(format!("{}/mcp", harness.url))
        .bearer_auth(&skillerz_token)
        .header("Mcp-Session-Id", &mcp_sid)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "mission_message",
                "arguments": {
                    "mission_id": keylord.id.as_str(),
                    "from_mission_id": skillerz.id.as_str(),
                    "body": "MCP_PEER_PING"
                }
            }
        }))
        .send()
        .await
        .expect("mcp mission_message");
    assert_eq!(mcp_call.status(), 200);

    let lines_after_mcp = wait_for_log_lines(&log_file, 3, Duration::from_secs(6))
        .await
        .expect("MCP mission_message must auto-wake KeyLORD");
    assert!(
        lines_after_mcp.iter().any(|l| {
            l.starts_with(&format!("{}|", keylord.id.as_str())) && l.contains("MCP_PEER_PING")
        }),
        "Expected KeyLORD wake from MCP mission_message; got:\n{lines_after_mcp:#?}"
    );
    wait_for_captain_idle(
        &client,
        &harness.url,
        keylord.id.as_str(),
        Duration::from_secs(6),
    )
    .await
    .expect("keylord idle after mcp");

    let peer_chat_resp = client
        .post(format!("{}/v1/chat", harness.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&skillerz_token)
        .json(&SendChatRequest {
            mission_id: keylord.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: Some(skillerz.id.clone()),
            body: "DIRECT_PEER_CHAT_PING".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("peer chat send");
    assert_eq!(peer_chat_resp.status(), 200);

    let lines_after_chat = wait_for_log_lines(&log_file, 4, Duration::from_secs(6))
        .await
        .expect("PeerCaptain chat_send must auto-wake KeyLORD immediately");
    assert!(
        lines_after_chat.iter().any(|l| {
            l.starts_with(&format!("{}|", keylord.id.as_str()))
                && l.contains("[Peer Captain message from Skillerz")
                && l.contains("DIRECT_PEER_CHAT_PING")
        }),
        "PeerCaptain chat_send must use Peer Captain wake framing; got:\n{lines_after_chat:#?}"
    );
    wait_for_captain_idle(
        &client,
        &harness.url,
        keylord.id.as_str(),
        Duration::from_secs(6),
    )
    .await
    .expect("keylord idle after peer chat");

    fs::write(&gate_file, "hold").expect("write gate");
    let hold_resp = client
        .post(format!("{}/v1/chat", harness.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: keylord.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "HOLD_BUSY human turn".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("hold busy");
    assert_eq!(hold_resp.status(), 200);
    wait_for_log_lines(&log_file, 5, Duration::from_secs(6))
        .await
        .expect("keylord started busy turn");

    for tag in ["COALESCE_PEER_ONE", "COALESCE_PEER_TWO"] {
        let r = client
            .post(format!(
                "{}/v1/missions/{}/messages",
                harness.url,
                keylord.id.as_str()
            ))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .bearer_auth(&skillerz_token)
            .json(&SendMissionMessageRequest {
                body: tag.to_string(),
                from_mission_id: Some(skillerz.id.clone()),
                correlation_id: None,
                hop_depth: Some(0),
            })
            .send()
            .await
            .expect("queued peer msg");
        assert_eq!(r.status(), 200);
    }

    let detail_while_busy = get_mission_detail(&client, &harness.url, keylord.id.as_str())
        .await
        .expect("busy detail");
    assert!(
        detail_while_busy
            .captain_run_state
            .as_ref()
            .is_some_and(|st| st.queued_auto_turns >= 2),
        "Both queued peer messages must appear in queued_auto_turns: {detail_while_busy:#?}"
    );

    let _ = fs::remove_file(&gate_file);
    let final_lines = wait_for_log_lines(&log_file, 6, Duration::from_secs(6))
        .await
        .expect("coalesced peer turn must fire after busy turn");
    wait_for_captain_idle(
        &client,
        &harness.url,
        keylord.id.as_str(),
        Duration::from_secs(6),
    )
    .await
    .expect("keylord final idle");

    let last = final_lines.last().expect("last wake line");
    assert!(
        last.contains("COALESCE_PEER_ONE") && last.contains("COALESCE_PEER_TWO"),
        "Both peer messages sent while busy must coalesce into one wake turn without dropping either; got: {last}"
    );
}

#[tokio::test]
async fn captain_peer_wake_circuit_breaker_stops_runaway_ping_pong_and_resets_on_human_turn() {
    let harness = spawn_live_server().await.expect("spawn server");
    let client = reqwest::Client::new();
    let log_file = harness.tmp.path().join("peer-breaker.log");
    let mock_cli = harness.tmp.path().join("mock-claude-pingpong.sh");

    let script = format!(
        r#"#!/bin/sh
set -eu
PROMPT=""
for arg in "$@"; do
  PROMPT="$arg"
done
ONE_LINE="$(printf '%s' "$PROMPT" | tr '\n' ' ')"
CURRENT_ONLY="$ONE_LINE"
case "$ONE_LINE" in
  *"<current_message>"*)
    CURRENT_ONLY="${{ONE_LINE#*<current_message>}}"
    ;;
esac
printf '%s|%s\n' "${{HELMROOM_MISSION_ID:-unknown}}" "$CURRENT_ONLY" >> "{log}"
case "$CURRENT_ONLY" in
  *"BOUNCE_LOOP"*)
    REPLY_TARGET="$(printf '%s' "$CURRENT_ONLY" | sed -n 's/.*helmroom mission message \([^ ]*\) .*/\1/p')"
    if [ -n "$REPLY_TARGET" ] && [ -n "${{HELMROOM_URL:-}}" ]; then
      curl -fsS -X POST "${{HELMROOM_URL}}/v1/missions/${{REPLY_TARGET}}/messages" \
        -H "Content-Type: application/json" \
        -H "X-Helmroom-Protocol: 1" \
        -H "Authorization: Bearer ${{HELMROOM_TOKEN:-}}" \
        -d "{{\"from_mission_id\":\"${{HELMROOM_MISSION_ID}}\",\"body\":\"BOUNCE_LOOP reply\"}}" >/dev/null
    fi
    printf '{{"type":"result","subtype":"success","session_id":"sess-bounce","result":"[SILENT]"}}\n'
    exit 0
    ;;
esac
printf '{{"type":"result","subtype":"success","session_id":"sess-human","result":"Acknowledged."}}\n'
"#,
        log = log_file.display()
    );
    write_executable(&mock_cli, &script).expect("write mock cli");
    register_claude_seat(&client, &harness.url, &mock_cli, "BreakerClaude")
        .await
        .expect("register seat");

    let cap_a = create_captain_mission(&client, &harness.url, "CapA")
        .await
        .expect("cap a");
    let cap_b = create_captain_mission(&client, &harness.url, "CapB")
        .await
        .expect("cap b");
    let token_a = mint_captain_token(&client, &harness.url, cap_a.id.as_str())
        .await
        .expect("token a");

    let resp = client
        .post(format!(
            "{}/v1/missions/{}/messages",
            harness.url,
            cap_b.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&token_a)
        .json(&SendMissionMessageRequest {
            body: "BOUNCE_LOOP start".to_string(),
            from_mission_id: Some(cap_a.id.clone()),
            correlation_id: None,
            hop_depth: Some(0),
        })
        .send()
        .await
        .expect("send bounce");
    assert_eq!(resp.status(), 200);

    wait_for_log_lines(&log_file, 6, Duration::from_secs(10))
        .await
        .expect("should reach 6 consecutive peer wakes");
    wait_for_captain_idle(
        &client,
        &harness.url,
        cap_a.id.as_str(),
        Duration::from_secs(6),
    )
    .await
    .expect("cap a idle");
    wait_for_captain_idle(
        &client,
        &harness.url,
        cap_b.id.as_str(),
        Duration::from_secs(6),
    )
    .await
    .expect("cap b idle");
    tokio::time::sleep(Duration::from_millis(250)).await;

    let lines_capped: Vec<String> = fs::read_to_string(&log_file)
        .expect("read log")
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(
        lines_capped.len(),
        6,
        "Runaway peer ping-pong must be capped at 6 consecutive auto-wakes; got {}",
        lines_capped.len()
    );

    let audit: ListAuditResponse = client
        .get(format!("{}/v1/audit?limit=50", harness.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("audit")
        .json()
        .await
        .expect("audit json");
    assert!(
        audit
            .entries
            .iter()
            .any(|e| e.action == "captain.peer_wake_throttled"),
        "Circuit breaker must emit captain.peer_wake_throttled audit entry"
    );

    let human_reset = client
        .post(format!("{}/v1/chat", harness.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: cap_a.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "HUMAN_RESET please continue".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("human reset");
    assert_eq!(human_reset.status(), 200);
    wait_for_log_lines(&log_file, 7, Duration::from_secs(6))
        .await
        .expect("human turn executed");
    wait_for_captain_idle(
        &client,
        &harness.url,
        cap_a.id.as_str(),
        Duration::from_secs(6),
    )
    .await
    .expect("cap a idle after human");

    let resume_resp = client
        .post(format!(
            "{}/v1/missions/{}/messages",
            harness.url,
            cap_b.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .bearer_auth(&token_a)
        .json(&SendMissionMessageRequest {
            body: "POST_RESET_PING".to_string(),
            from_mission_id: Some(cap_a.id.clone()),
            correlation_id: None,
            hop_depth: Some(0),
        })
        .send()
        .await
        .expect("post reset peer");
    assert_eq!(resume_resp.status(), 200);
    let after_reset = wait_for_log_lines(&log_file, 8, Duration::from_secs(6))
        .await
        .expect("peer wake must resume after human turn resets breaker");
    assert!(
        after_reset
            .last()
            .is_some_and(|l| l.contains("POST_RESET_PING")),
        "Expected CapB wake after human reset; got: {after_reset:#?}"
    );
}

async fn send_captain_chat(
    client: &reqwest::Client,
    url: &str,
    mission: &Mission,
    body: &str,
) -> Result<(), String> {
    let status = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: mission.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: body.to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .map_err(|e| e.to_string())?
        .status();
    if status.is_success() {
        Ok(())
    } else {
        Err(format!("chat send failed: {status}"))
    }
}

async fn wait_for_file_author(
    harness: &LiveTestHarness,
    mission: &Mission,
    path: &str,
    author: &str,
) -> Result<(), String> {
    let op = helmroom_core::auth::Principal::operator(mission.workspace_id.clone(), "operator");
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut last = String::new();
    while Instant::now() < deadline {
        let (files, _) = harness
            .state
            .store
            .list_shared_workspace(&op, &mission.id)
            .map_err(|e| e.to_string())?;
        last = files
            .iter()
            .map(|f| format!("{}={}", f.path, f.updated_by))
            .collect::<Vec<_>>()
            .join(", ");
        if files
            .iter()
            .any(|f| f.path == path && f.updated_by == author)
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    Err(format!(
        "{path} never showed author {author}; listing: {last}"
    ))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_records_who_wrote_shared_files_and_forgets_the_ones_it_deleted() {
    let harness = spawn_live_server().await.expect("spawn server");
    let client = reqwest::Client::new();
    let calls = harness.tmp.path().join("calls.log");
    let fake_cli = harness.tmp.path().join("fake-claude-files");
    let script = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
ARGS="$*"
if [[ "$ARGS" == *"WRITE_FILES"* ]]; then
  mkdir -p notes
  echo "first draft" > notes/from-run.md
  echo "kept" > keep.md
fi
if [[ "$ARGS" == *"DELETE_FILE"* ]]; then
  rm -f notes/from-run.md
fi
echo call >> "{}"
echo '{{"type":"system","subtype":"init","session_id":"sess-files-1"}}'
echo '{{"type":"result","subtype":"success","session_id":"sess-files-1","result":"done"}}'
"#,
        calls.display()
    );
    write_executable(&fake_cli, &script).expect("write fake cli");
    register_claude_seat(&client, &harness.url, &fake_cli, "FilesSeat")
        .await
        .expect("register seat");
    let mission = create_captain_mission(&client, &harness.url, "Scribe")
        .await
        .expect("create mission");
    let shared_dir = harness.state.store.shared_workspace_dir(&mission.id);

    send_captain_chat(&client, &harness.url, &mission, "WRITE_FILES")
        .await
        .expect("send first chat");
    wait_for_log_lines(&calls, 1, Duration::from_secs(8))
        .await
        .expect("first run");
    wait_for_file_author(&harness, &mission, "notes/from-run.md", "Scribe")
        .await
        .expect("the run's new file is credited to the Captain");
    wait_for_file_author(&harness, &mission, "keep.md", "Scribe")
        .await
        .expect("every file of the run is credited in the same pass");
    wait_for_captain_idle(
        &client,
        &harness.url,
        mission.id.as_str(),
        Duration::from_secs(8),
    )
    .await
    .expect("idle after first run");

    send_captain_chat(&client, &harness.url, &mission, "DELETE_FILE")
        .await
        .expect("send second chat");
    wait_for_log_lines(&calls, 2, Duration::from_secs(8))
        .await
        .expect("second run");
    wait_for_captain_idle(
        &client,
        &harness.url,
        mission.id.as_str(),
        Duration::from_secs(8),
    )
    .await
    .expect("idle after second run");

    // why: a file that comes back after the run deleted it is a new file, and must not inherit the old author
    fs::create_dir_all(shared_dir.join("notes")).expect("notes dir");
    fs::write(shared_dir.join("notes/from-run.md"), "written by a person").expect("rewrite");
    wait_for_file_author(&harness, &mission, "notes/from-run.md", "agent")
        .await
        .expect("the deleted file's author row is gone");
    wait_for_file_author(&harness, &mission, "keep.md", "Scribe")
        .await
        .expect("the untouched file keeps its author");
}
