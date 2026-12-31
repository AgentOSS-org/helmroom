#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use helmroom_core::contract::{
    BroadcastChatResponse, ListChatResponse, ListWorkersResponse, MissionDetailResponse,
    PROTOCOL_HEADER, PROTOCOL_VERSION, TopologyResponse,
};
use helmroom_core::provider::ProviderPlan;
use helmroom_core::security::MAX_MESSAGE_BODY_BYTES;
use helmroom_core::types::{AgentRunStatus, Event, Mission, Worker, WorkspaceId};
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::CaptainStore;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type TestServerHandle = (
    String,
    Arc<AppState>,
    watch::Sender<bool>,
    tempfile::TempDir,
);

async fn spawn_test_server(
    mode: RuntimeMode,
) -> Result<TestServerHandle, Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let store = Arc::new(CaptainStore::open(tmp.path().join("captain.db"))?);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let url = format!("http://{addr}");
    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), mode, url.clone()));
    let (tx, rx) = watch::channel(false);
    let state = Arc::new(AppState::new(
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
    )?);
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
    Ok((url, state, tx, tmp))
}

async fn call(
    url: &str,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<(StatusCode, String), reqwest::Error> {
    let mut req = reqwest::Client::new()
        .request(method, format!("{url}{path}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string());
    if let Some(body) = body {
        req = req.json(&body);
    }
    let resp = req.send().await?;
    Ok((resp.status(), resp.text().await?))
}

async fn get<T: serde::de::DeserializeOwned>(
    url: &str,
    path: &str,
) -> Result<T, Box<dyn std::error::Error>> {
    let (status, text) = call(url, Method::GET, path, None).await?;
    assert_eq!(status, StatusCode::OK, "{path}: {text}");
    Ok(serde_json::from_str(&text)?)
}

async fn create_captain(url: &str, name: &str) -> Result<Mission, Box<dyn std::error::Error>> {
    let body = json!({
        "title": name, "goal": "Coordinate", "repo_path": "", "target_branch": null,
        "captain_provider": "claude", "captain_name": name
    });
    let (status, text) = call(url, Method::POST, "/v1/missions", Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{text}");
    Ok(serde_json::from_str(&text)?)
}

/// A realistic multi-line paste, which grows when JSON-escaped.
fn paste(bytes: usize) -> String {
    let mut text = "error: \"path\" at line 42\n".repeat(bytes / 24 + 1);
    text.truncate(bytes - 1);
    text.push('.');
    text
}

#[tokio::test]
async fn large_chat_broadcast_and_mission_messages_round_trip() -> TestResult {
    let (url, _state, _tx, _tmp) = spawn_test_server(RuntimeMode::SimulatedDemo).await?;
    let alpha = create_captain(&url, "Alpha").await?;
    let bravo = create_captain(&url, "Bravo").await?;
    let chat_path = format!("/v1/chat?mission_id={}", alpha.id.as_str());

    for size in [100 * 1024, MAX_MESSAGE_BODY_BYTES] {
        let body = paste(size);
        let req = json!({ "mission_id": alpha.id, "body": body });
        let (status, text) = call(&url, Method::POST, "/v1/chat", Some(req)).await?;
        assert_eq!(
            status,
            StatusCode::OK,
            "{size}: {}",
            &text[..text.len().min(300)]
        );
        let chat: ListChatResponse = get(&url, &chat_path).await?;
        assert!(chat.messages.iter().any(|m| m.body == body), "{size}");
    }

    let body = format!("broadcast {}", paste(100 * 1024));
    let req = json!({ "body": body });
    let (status, text) = call(&url, Method::POST, "/v1/chat/broadcast", Some(req)).await?;
    assert_eq!(status, StatusCode::OK, "{text}");
    let sent: BroadcastChatResponse = serde_json::from_str(&text)?;
    assert_eq!(sent.results.len(), 2);
    for mission in [&alpha, &bravo] {
        let chat: ListChatResponse = get(
            &url,
            &format!("/v1/chat?mission_id={}", mission.id.as_str()),
        )
        .await?;
        assert!(chat.messages.iter().any(|m| m.body == body));
    }

    let body = format!("mission {}", paste(100 * 1024));
    let path = format!("/v1/missions/{}/messages", bravo.id.as_str());
    let req = json!({ "body": body, "from_mission_id": alpha.id });
    let (status, text) = call(&url, Method::POST, &path, Some(req)).await?;
    assert_eq!(status, StatusCode::OK, "{text}");
    let detail_path = format!("/v1/missions/{}", bravo.id.as_str());
    let lite: MissionDetailResponse = get(&url, &format!("{detail_path}?lite=1")).await?;
    assert!(lite.messages.is_empty());
    let detail: MissionDetailResponse = get(&url, &detail_path).await?;
    assert!(detail.messages.iter().any(|m| m.body == body));

    let topology: TopologyResponse = get(&url, "/v1/topology").await?;
    assert!(
        topology
            .recent_signals
            .iter()
            .all(|s| s.preview.chars().count() <= 120)
    );
    Ok(())
}

#[tokio::test]
async fn messages_over_the_limit_are_rejected_and_not_stored() -> TestResult {
    let (url, _state, _tx, _tmp) = spawn_test_server(RuntimeMode::SimulatedDemo).await?;
    let alpha = create_captain(&url, "Alpha").await?;
    let bravo = create_captain(&url, "Bravo").await?;
    let body = "x".repeat(MAX_MESSAGE_BODY_BYTES + 1);
    let mission_path = format!("/v1/missions/{}/messages", bravo.id.as_str());
    for (path, req) in [
        ("/v1/chat", json!({ "mission_id": alpha.id, "body": body })),
        ("/v1/chat/broadcast", json!({ "body": body })),
        (
            mission_path.as_str(),
            json!({ "body": body, "from_mission_id": alpha.id }),
        ),
    ] {
        let (status, text) = call(&url, Method::POST, path, Some(req)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {text}");
        assert!(
            text.contains("body exceeds 1048576 byte limit"),
            "{path}: {text}"
        );
    }
    let detail: MissionDetailResponse =
        get(&url, &format!("/v1/missions/{}", bravo.id.as_str())).await?;
    assert!(detail.messages.is_empty());
    assert!(detail.chat_messages.iter().all(|m| m.body.len() < 10_000));
    Ok(())
}

#[tokio::test]
async fn lite_workers_and_topology_leave_out_prompts() -> TestResult {
    let (url, _state, _tx, _tmp) = spawn_test_server(RuntimeMode::SimulatedDemo).await?;
    let alpha = create_captain(&url, "Alpha").await?;
    let prompt = "p".repeat(12_000);
    let req = json!({
        "mission_id": alpha.id, "title": "Scout", "prompt": prompt, "provider": "claude"
    });
    let (status, text) = call(&url, Method::POST, "/v1/workers", Some(req)).await?;
    assert_eq!(status, StatusCode::OK, "{text}");
    let worker: Worker = serde_json::from_str(&text)?;

    for (path, expected) in [
        ("/v1/workers", prompt.as_str()),
        ("/v1/workers?lite=0", prompt.as_str()),
        ("/v1/workers?lite=false", prompt.as_str()),
        ("/v1/workers?lite=1", ""),
        ("/v1/workers?lite=true", ""),
    ] {
        let list: ListWorkersResponse = get(&url, path).await?;
        assert_eq!(list.workers[0].id, worker.id);
        assert_eq!(list.workers[0].prompt, expected, "{path}");
    }
    let topology: TopologyResponse = get(&url, "/v1/topology").await?;
    assert_eq!(topology.workers[0].id, worker.id);
    assert_eq!(topology.workers[0].prompt, "");
    assert!(topology.worker_run_states.contains_key(worker.id.as_str()));
    Ok(())
}

async fn next_state_event(
    resp: &mut reqwest::Response,
) -> Result<Event, Box<dyn std::error::Error>> {
    let mut buf = String::new();
    loop {
        let chunk = resp.chunk().await?.ok_or("stream ended")?;
        buf.push_str(std::str::from_utf8(&chunk)?);
        while let Some(end) = buf.find("\n\n") {
            let frame: String = buf.drain(..end + 2).collect();
            if frame.contains("event: agent.state")
                && let Some(data) = frame.lines().find_map(|l| l.strip_prefix("data: "))
            {
                return Ok(serde_json::from_str(data)?);
            }
        }
    }
}

#[tokio::test]
async fn event_stream_carries_run_status_and_closes_after_token_revocation() -> TestResult {
    let (url, state, _tx, _tmp) = spawn_test_server(RuntimeMode::Live).await?;
    let ws = WorkspaceId::default_workspace();
    let op = helmroom_core::auth::Principal::operator(ws.clone(), "operator");
    let mission = state.store.create_mission_named(
        &op,
        Some("Alpha"),
        None,
        "Alpha",
        "",
        "",
        "",
        ProviderPlan::Claude,
    )?;
    let (token_id, token) = state.store.mint_token(
        &op,
        "sse",
        helmroom_core::auth::ActorType::Captain,
        "captain:sse",
        Some(&mission.id),
        None,
        helmroom_core::auth::Scope::captain_scopes(),
        None,
    )?;
    let mut resp = reqwest::Client::new()
        .get(format!("{url}/v1/events"))
        .bearer_auth(&token)
        .send()
        .await?
        .error_for_status()?;

    let mut status = AgentRunStatus::idle(ProviderPlan::Claude, "model-x", true, state.store.now());
    status.phase = "thinking".to_string();
    state
        .supervisor
        .set_run_state(&ws, &mission.id, None, status);
    let event = tokio::time::timeout(Duration::from_secs(5), next_state_event(&mut resp)).await??;
    assert_eq!(event.mission_id.as_ref(), Some(&mission.id));
    assert_eq!(
        event.run_status.ok_or("run_status missing")?.phase,
        "thinking"
    );

    state.store.revoke_token(&op, &token_id)?;
    let closed = tokio::time::timeout(Duration::from_secs(12), async {
        while let Ok(Some(_)) = resp.chunk().await {}
    })
    .await;
    assert!(closed.is_ok(), "a revoked token must lose its event stream");
    Ok(())
}
