#![allow(clippy::expect_used)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use helmroom_core::auth::Principal;
use helmroom_core::contract::{
    CreateAccountRequest, ModelsResponse, PROTOCOL_HEADER, PROTOCOL_VERSION, UpdateAccountRequest,
};
use helmroom_core::provider::{LiveModelInfo, ProviderPlan};
use helmroom_core::state::WorkerTransition;
use helmroom_core::types::{Event, Mission, MissionStatus, ProviderAccount, WorkerId, WorkspaceId};
use helmroom_server::live_probe::{LiveModelEndpoints, LiveProbeEndpoints, LiveUsageTiming};
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::{CaptainStore, NewAgentRun};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, watch};

const REGISTRY_ONLY_MODEL: &str = "opencode-go/registry-only-model";

/// Stands in for the provider APIs and models.dev. While the gate is closed the gated routes accept the request and never answer.
struct Upstream {
    gate: watch::Sender<bool>,
    usage_calls: AtomicUsize,
    registry_calls: AtomicUsize,
}

impl Upstream {
    async fn pass_gate(&self) {
        let mut rx = self.gate.subscribe();
        let _ = rx.wait_for(|open| *open).await;
    }

    fn hang(&self) {
        self.gate.send_replace(false);
    }

    fn release(&self) {
        self.gate.send_replace(true);
    }
}

async fn go_usage(State(up): State<Arc<Upstream>>) -> Response {
    up.usage_calls.fetch_add(1, Ordering::SeqCst);
    up.pass_gate().await;
    Json(json!({ "usage": {
        "rolling": { "percent": 0.0, "resetInSec": 7200 },
        "weekly": { "percent": 18.0, "resetInSec": 259_200 }
    } }))
    .into_response()
}

async fn go_key_check() -> Response {
    Json(json!({ "data": [{ "id": "openai/gpt-5.4" }] })).into_response()
}

async fn registry(State(up): State<Arc<Upstream>>) -> Response {
    up.registry_calls.fetch_add(1, Ordering::SeqCst);
    up.pass_gate().await;
    Json(
        json!({ "opencode-go": { "models": { "registry-only-model": {
        "name": "Registry Only",
        "tool_call": true,
        "release_date": "2026-12-01",
        "limit": { "context": 123_456 }
    } } } }),
    )
    .into_response()
}

async fn unavailable() -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

struct Rig {
    _tmp: tempfile::TempDir,
    url: String,
    store: Arc<CaptainStore>,
    supervisor: Arc<Supervisor>,
    state: Arc<AppState>,
    upstream: Arc<Upstream>,
    client: reqwest::Client,
    _shutdown: watch::Sender<bool>,
}

async fn rig() -> Rig {
    let upstream = Arc::new(Upstream {
        gate: watch::channel(true).0,
        usage_calls: AtomicUsize::new(0),
        registry_calls: AtomicUsize::new(0),
    });
    let fake = Router::new()
        .route("/go/usage", get(go_usage))
        .route("/go/key-check", get(go_key_check))
        .route("/go/models", get(unavailable))
        .route("/registry/api.json", get(registry))
        .with_state(Arc::clone(&upstream));
    let fake_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind upstream");
    let base = format!("http://{}", fake_listener.local_addr().expect("addr"));
    tokio::spawn(async move {
        let _ = axum::serve(fake_listener, fake).await;
    });

    let tmp = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(CaptainStore::open(tmp.path().join("helmroom.db")).expect("store"));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind api");
    let addr: SocketAddr = listener.local_addr().expect("api addr");
    let url = format!("http://{addr}");
    let supervisor = Arc::new(Supervisor::new(
        Arc::clone(&store),
        RuntimeMode::Live,
        url.clone(),
    ));
    let missing_cli = std::path::PathBuf::from("/nonexistent/helmroom-test-cli");
    let none = format!("{base}/none");
    supervisor
        .usage_refresher()
        .set_endpoints(LiveProbeEndpoints {
            anthropic_usage_url: none.clone(),
            anthropic_messages_url: none.clone(),
            codex_usage_url: none.clone(),
            codex_token_url: none.clone(),
            agy_binary_override: Some(missing_cli.clone()),
            grok_binary_override: Some(missing_cli),
            opencode_models_url: none.clone(),
            opencode_go_models_url: format!("{base}/go/key-check"),
            opencode_go_usage_url: format!("{base}/go/usage"),
            openrouter_key_url: none.clone(),
            openrouter_auth_key_url: none.clone(),
            openrouter_credits_url: none.clone(),
        });
    let (shutdown, shutdown_rx) = watch::channel(false);
    let state = Arc::new(
        AppState::new(
            Arc::clone(&store),
            Arc::clone(&supervisor),
            AppConfig {
                listen: addr,
                data_dir: tmp.path().to_path_buf(),
                assets_dir: None,
                secure_cookies: false,
                no_terminal: false,
                allow_unbootstrapped_loopback: true,
            },
            shutdown_rx,
        )
        .expect("state"),
    );
    state.model_cache.set_endpoints(LiveModelEndpoints {
        anthropic_models_url: none.clone(),
        codex_models_url: none.clone(),
        opencode_models_url: none.clone(),
        opencode_go_models_url: format!("{base}/go/models"),
        openrouter_user_models_url: none.clone(),
        openrouter_models_url: none,
        models_dev_url: format!("{base}/registry/api.json"),
        // why: the tests decide when the registry answers, so its own timeout must not get there first
        models_dev_timeout: Duration::from_secs(10),
    });
    let router =
        build_router(Arc::clone(&state)).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let client = reqwest::Client::new();
    // why: the timed requests below should not pay for the first connection
    let health = client
        .get(format!("{url}/healthz"))
        .send()
        .await
        .expect("healthz");
    assert_eq!(health.status(), 200);
    Rig {
        _tmp: tmp,
        url,
        store,
        supervisor,
        state,
        upstream,
        client,
        _shutdown: shutdown,
    }
}

fn go_account_request(label: &str, secret: &str) -> CreateAccountRequest {
    CreateAccountRequest {
        provider: ProviderPlan::OpenCodeGo,
        label: label.to_string(),
        auth_method: "api_key".to_string(),
        workspace_ref: String::new(),
        cli_command: String::new(),
        config_dir: String::new(),
        env_var_name: String::new(),
        secret_value: secret.to_string(),
        is_default: false,
    }
}

async fn create_account(r: &Rig, label: &str, secret: &str) -> ProviderAccount {
    let resp = r
        .client
        .post(format!("{}/v1/accounts", r.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&go_account_request(label, secret))
        .send()
        .await
        .expect("create account");
    assert_eq!(resp.status(), 200);
    resp.json().await.expect("account json")
}

fn stored_account(store: &CaptainStore, label: &str) -> ProviderAccount {
    store
        .list_provider_accounts(&WorkspaceId::default_workspace(), None)
        .expect("list accounts")
        .into_iter()
        .find(|a| a.label == label)
        .expect("account by label")
}

async fn models(r: &Rig, path: &str) -> Vec<LiveModelInfo> {
    let resp = r
        .client
        .get(format!("{}{path}", r.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("models");
    assert_eq!(resp.status(), 200);
    resp.json::<ModelsResponse>()
        .await
        .expect("models json")
        .models
}

async fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn drain(rx: &mut broadcast::Receiver<Event>) -> Vec<Event> {
    let mut out = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(ev) => out.push(ev),
            Err(broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(_) => return out,
        }
    }
}

#[tokio::test]
async fn a_slow_provider_api_does_not_stall_saving_an_account() {
    let r = rig().await;
    let mut events = r.supervisor.subscribe_events();

    let created = create_account(&r, "Go", "go-key").await;
    assert_eq!(
        created.weekly_left_pct,
        Some(82),
        "a provider that answers in time still fills the response"
    );

    r.upstream.hang();
    // why: the daemon waits two seconds; a shorter wait keeps this test quick without changing what it proves
    r.supervisor.usage_refresher().set_timing(LiveUsageTiming {
        account_change_wait: Duration::from_millis(300),
        ..LiveUsageTiming::default()
    });
    let started = Instant::now();
    let renamed: ProviderAccount = r
        .client
        .patch(format!("{}/v1/accounts/{}", r.url, created.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&UpdateAccountRequest {
            label: Some("Go renamed".to_string()),
            cli_command: None,
            config_dir: None,
            enabled: None,
            is_default: None,
        })
        .send()
        .await
        .expect("update account")
        .json()
        .await
        .expect("updated account json");
    let update_took = started.elapsed();
    assert_eq!(renamed.id, created.id);
    assert_eq!(renamed.label, "Go renamed");
    assert_eq!(renamed.provider, ProviderPlan::OpenCodeGo);
    eventually("the probe to be waiting on the provider", || {
        r.upstream.usage_calls.load(Ordering::SeqCst) == 2
    })
    .await;

    let started = Instant::now();
    let second = create_account(&r, "Go two", "go-key-2").await;
    let create_took = started.elapsed();
    assert_eq!(second.label, "Go two");
    assert!(second.has_secret);
    assert_eq!(second.weekly_left_pct, None, "not probed yet");
    for (what, took) in [("update", update_took), ("create", create_took)] {
        assert!(
            took < Duration::from_secs(2),
            "{what} waited {took:?} on a provider API that never answered"
        );
    }

    let announced = drain(&mut events);
    assert!(
        announced
            .iter()
            .any(|ev| ev.kind == "usage.updated" && ev.summary == "Connected plans changed"),
        "the change itself is announced with the response"
    );

    r.upstream.release();
    let late = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let ev = events.recv().await.expect("event stream open");
            if ev.kind == "usage.updated" && ev.summary == ProviderPlan::OpenCodeGo.display_name() {
                return ev;
            }
        }
    })
    .await
    .expect("the probe that outlived the request announces its numbers");
    assert_eq!(late.workspace_id, WorkspaceId::default_workspace());
    eventually("the late numbers of the second account", || {
        stored_account(&r.store, "Go two").weekly_left_pct == Some(82)
    })
    .await;
}

#[tokio::test]
async fn models_answer_at_once_while_the_registry_hangs_and_catch_up_later() {
    let r = rig().await;
    r.store
        .create_provider_account(
            &Principal::operator(WorkspaceId::default_workspace(), "qa"),
            &go_account_request("Go", "go-key"),
        )
        .expect("connect plan");
    r.upstream.hang();

    for read in 0..3 {
        let started = Instant::now();
        let listed = models(&r, "/v1/models").await;
        let took = started.elapsed();
        assert!(
            took < Duration::from_millis(500),
            "read {read} waited {took:?} on a registry that never answered"
        );
        assert!(!listed.is_empty(), "the built-in catalog covers meanwhile");
        assert!(
            listed
                .iter()
                .all(|m| m.provider == ProviderPlan::OpenCodeGo && m.id != REGISTRY_ONLY_MODEL)
        );
    }
    eventually("the background refresh to reach the registry", || {
        r.upstream.registry_calls.load(Ordering::SeqCst) == 1
    })
    .await;
    assert!(
        r.state.model_cache.get_fresh().is_none(),
        "nothing is stored before the registry answers"
    );

    r.upstream.release();
    eventually("the refreshed list to be stored", || {
        r.state.model_cache.get_fresh().is_some()
    })
    .await;
    let refreshed = models(&r, "/v1/models").await;
    assert!(
        refreshed
            .iter()
            .any(|m| m.id == REGISTRY_ONLY_MODEL && m.source == "models.dev"),
        "a later read sees what the background refresh found"
    );
    assert_eq!(
        r.upstream.registry_calls.load(Ordering::SeqCst),
        1,
        "three reads share one refresh"
    );

    let forced = models(&r, "/v1/models?refresh=true").await;
    assert!(forced.iter().any(|m| m.id == REGISTRY_ONLY_MODEL));
    assert_eq!(r.upstream.registry_calls.load(Ordering::SeqCst), 2);
}

fn queue_run(store: &CaptainStore, mission: &Mission, worker: Option<&WorkerId>) -> String {
    store
        .create_agent_run(&NewAgentRun {
            workspace_id: mission.workspace_id.clone(),
            mission_id: mission.id.clone(),
            worker_id: worker.cloned(),
            actor_name: "Agent".to_string(),
            provider: ProviderPlan::Claude,
            model: "m".to_string(),
            program: "claude".to_string(),
            workdir: String::new(),
            reply_dest_json: "\"Human\"".to_string(),
            had_session: false,
            steer_message: None,
        })
        .expect("run")
        .id
}

/// Starts a process that would outlive the test and records it as the process of `run_id`.
#[cfg(unix)]
fn start_agent_process(store: &CaptainStore, run_id: &str) -> std::process::Child {
    use std::os::unix::process::CommandExt;
    let child = std::process::Command::new("sleep")
        .arg("60")
        // why: agents run in their own process group, and stopping one signals that whole group
        .process_group(0)
        .spawn()
        .expect("spawn sleep");
    store
        .mark_agent_run_running(run_id, child.id(), "", "", "")
        .expect("mark running");
    child
}

/// A Captain with one running crewmate, each with an unfinished agent run.
struct Crew {
    mission: Mission,
    processes: Vec<std::process::Child>,
}

fn crew(store: &CaptainStore, title: &str) -> Crew {
    let op = Principal::operator(WorkspaceId::default_workspace(), "operator");
    let mission = store
        .create_mission(&op, title, "Goal", "", "main", ProviderPlan::Claude)
        .expect("mission");
    let worker = store
        .spawn_worker(&op, &mission.id, "Scout", "Look", ProviderPlan::Claude)
        .expect("worker");
    store
        .transition_worker(&op, &worker.id, WorkerTransition::Start, None)
        .expect("start");
    let runs = [
        queue_run(store, &mission, None),
        queue_run(store, &mission, Some(&worker.id)),
    ];
    #[cfg(unix)]
    let processes = runs
        .iter()
        .map(|run_id| start_agent_process(store, run_id))
        .collect();
    // why: only Unix has a process here to kill, elsewhere the runs stay queued and must still be cancelled
    #[cfg(not(unix))]
    let processes = {
        let _ = runs;
        Vec::new()
    };
    Crew { mission, processes }
}

/// Checks that nothing of the crew is left queued or running and that listeners heard about the archive exactly once.
async fn assert_stopped_and_announced(
    r: &Rig,
    crew: Crew,
    events: &mut broadcast::Receiver<Event>,
) {
    let unfinished = r.store.list_unfinished_agent_runs().expect("runs");
    assert!(
        unfinished
            .iter()
            .all(|run| run.mission_id != crew.mission.id),
        "archiving must not leave a queued or running agent run behind"
    );
    for mut child in crew.processes {
        let mut exited = None;
        eventually("the agent process to be killed", || {
            exited = child.try_wait().expect("try_wait");
            exited.is_some()
        })
        .await;
        assert!(!exited.expect("status").success(), "killed, not finished");
    }
    let archive_events: Vec<Event> = drain(events)
        .into_iter()
        .filter(|ev| {
            ev.kind == "mission.updated" && ev.mission_id.as_ref() == Some(&crew.mission.id)
        })
        .collect();
    assert_eq!(
        archive_events.len(),
        1,
        "announced once: {archive_events:?}"
    );
    assert_eq!(
        archive_events[0].summary,
        format!("Archived Captain {}", crew.mission.captain_name)
    );
}

#[tokio::test]
async fn archiving_a_captain_stops_its_crew_before_answering() {
    let r = rig().await;
    let mut events = r.supervisor.subscribe_events();

    let over_http = crew(&r.store, "Over HTTP");
    let over_mcp = crew(&r.store, "Over MCP");
    assert_eq!(r.store.list_unfinished_agent_runs().expect("runs").len(), 4);
    drain(&mut events);

    let archived: Mission = r
        .client
        .post(format!(
            "{}/v1/missions/{}/archive",
            r.url,
            over_http.mission.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("archive over http")
        .json()
        .await
        .expect("mission json");
    assert_eq!(archived.status, MissionStatus::Archived);
    assert_eq!(
        r.store.list_unfinished_agent_runs().expect("runs").len(),
        2,
        "exactly the archived Captain's two runs are stopped"
    );
    assert_stopped_and_announced(&r, over_http, &mut events).await;

    let reply: Value = r
        .client
        .post(format!("{}/mcp", r.url))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "helmroom_mission_archive",
                "arguments": { "mission_id": over_mcp.mission.id.as_str() }
            }
        }))
        .send()
        .await
        .expect("archive over mcp")
        .json()
        .await
        .expect("mcp json");
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    assert_eq!(reply["result"]["structuredContent"]["status"], "archived");
    assert_stopped_and_announced(&r, over_mcp, &mut events).await;
}
