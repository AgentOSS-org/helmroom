#![forbid(unsafe_code)]
// why: the tests that need shell scripts are Unix-only, which leaves their helpers unused on Windows
#![cfg_attr(windows, allow(dead_code, unused_imports))]

use std::net::SocketAddr;
use std::sync::Arc;

use helmroom_core::auth::Principal;
use helmroom_core::contract::{
    BroadcastChatRequest, BroadcastChatResponse, CreateAccountRequest, CreateMissionRequest,
    CreateProjectRequest, ListAuditResponse, ListChatResponse, MintTokenRequest, MintTokenResponse,
    PROTOCOL_HEADER, PROTOCOL_VERSION, SpawnWorkerRequest,
};
use helmroom_core::provider::{ProviderPlan, ReasoningEffort};
use helmroom_core::state::{WorkerState, WorkerTransition};
use helmroom_core::types::{
    ChatRelation, Mission, MissionId, Project, ProviderAccount, Worker, WorkerId, WorkspaceId,
};
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::CaptainStore;
use serde_json::json;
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

async fn create_project(
    client: &reqwest::Client,
    url: &str,
    name: &str,
) -> Result<Project, Box<dyn std::error::Error>> {
    let proj = client
        .post(format!("{url}/v1/projects"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateProjectRequest {
            name: name.to_string(),
            description: String::new(),
            workspace_dir: String::new(),
            parent_project_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await?
        .error_for_status()?
        .json::<Project>()
        .await?;
    Ok(proj)
}

async fn create_captain(
    client: &reqwest::Client,
    url: &str,
    name: &str,
    provider: ProviderPlan,
    project_id: Option<helmroom_core::types::ProjectId>,
) -> Result<Mission, Box<dyn std::error::Error>> {
    let mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            title: format!("{name} mission"),
            goal: "Coordinate work".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: provider,
            captain_model: None,
            captain_reasoning: Some(ReasoningEffort::Medium),
            captain_name: Some(name.to_string()),
            captain_avatar: None,
            project_id,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await?
        .error_for_status()?
        .json::<Mission>()
        .await?;
    Ok(mission)
}

async fn list_captain_chat(
    client: &reqwest::Client,
    url: &str,
    mission_id: &MissionId,
) -> Result<ListChatResponse, Box<dyn std::error::Error>> {
    let chat = client
        .get(format!("{url}/v1/chat?mission_id={}", mission_id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await?
        .error_for_status()?
        .json::<ListChatResponse>()
        .await?;
    Ok(chat)
}

async fn list_worker_chat(
    client: &reqwest::Client,
    url: &str,
    mission_id: &MissionId,
    worker_id: &WorkerId,
) -> Result<ListChatResponse, Box<dyn std::error::Error>> {
    let chat = client
        .get(format!(
            "{url}/v1/chat?mission_id={}&worker_id={}",
            mission_id.as_str(),
            worker_id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await?
        .error_for_status()?
        .json::<ListChatResponse>()
        .await?;
    Ok(chat)
}

async fn spawn_crewmate(
    client: &reqwest::Client,
    url: &str,
    mission_id: &MissionId,
    name: &str,
    provider: ProviderPlan,
) -> Result<Worker, Box<dyn std::error::Error>> {
    let worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: mission_id.clone(),
            parent_worker_id: None,
            name: Some(name.to_string()),
            avatar: None,
            title: format!("{name} task"),
            role: None,
            prompt: "Stand by".to_string(),
            provider: Some(provider),
            model: None,
            reasoning_effort: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await?
        .error_for_status()?
        .json::<Worker>()
        .await?;
    Ok(worker)
}

#[tokio::test]
async fn broadcast_all_active_captains_skips_archived_and_audits() -> TestResult {
    let (url, _state, tx, _tmp) = spawn_test_server(RuntimeMode::SimulatedDemo).await?;
    let client = reqwest::Client::new();

    let cap_a = create_captain(&client, &url, "Alpha", ProviderPlan::Claude, None).await?;
    let cap_b = create_captain(&client, &url, "Bravo", ProviderPlan::Codex, None).await?;
    let cap_archived = create_captain(&client, &url, "Retired", ProviderPlan::Gemini, None).await?;

    client
        .post(format!(
            "{url}/v1/missions/{}/archive",
            cap_archived.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await?
        .error_for_status()?;

    let resp: BroadcastChatResponse = client
        .post(format!("{url}/v1/chat/broadcast"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&BroadcastChatRequest {
            body: "All hands standup in 5 minutes".to_string(),
            mission_ids: None,
            project_id: None,
            include_crewmates: false,
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    assert_eq!(resp.total_targeted, 2);
    assert_eq!(resp.delivered_count, 2);
    assert_eq!(resp.failed_count, 0);
    assert_eq!(resp.results.len(), 2);
    assert!(
        resp.results
            .iter()
            .all(|r| r.delivered && r.message_id.is_some() && r.error.is_none())
    );
    assert!(
        resp.results
            .iter()
            .any(|r| r.mission_id == cap_a.id && r.captain_name == "Alpha")
    );
    assert!(
        resp.results
            .iter()
            .any(|r| r.mission_id == cap_b.id && r.captain_name == "Bravo")
    );
    assert!(!resp.results.iter().any(|r| r.mission_id == cap_archived.id));

    for active in [&cap_a, &cap_b] {
        let chat = list_captain_chat(&client, &url, &active.id).await?;
        assert!(
            chat.messages.iter().any(|m| {
                m.relation == ChatRelation::HumanDirect
                    && m.body == "All hands standup in 5 minutes"
            }),
            "expected broadcast message in {} chatroom",
            active.captain_name
        );
    }

    let archived_chat = list_captain_chat(&client, &url, &cap_archived.id).await?;
    assert!(
        !archived_chat
            .messages
            .iter()
            .any(|m| m.body == "All hands standup in 5 minutes"),
        "archived Captain must not receive broadcast"
    );

    let audit: ListAuditResponse = client
        .get(format!("{url}/v1/audit"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(
        audit
            .entries
            .iter()
            .any(|a| a.action == "chat.broadcast" && a.target_id == "workspace")
    );

    let _ = tx.send(true);
    Ok(())
}

#[tokio::test]
async fn broadcast_subset_mission_ids_and_project_filter() -> TestResult {
    let (url, _state, tx, _tmp) = spawn_test_server(RuntimeMode::SimulatedDemo).await?;
    let client = reqwest::Client::new();

    let proj_core = create_project(&client, &url, "Core").await?;
    let proj_docs = create_project(&client, &url, "Docs").await?;
    let proj_empty = create_project(&client, &url, "Empty").await?;

    let cap_1 = create_captain(
        &client,
        &url,
        "CoreOne",
        ProviderPlan::Claude,
        Some(proj_core.id.clone()),
    )
    .await?;
    let cap_2 = create_captain(
        &client,
        &url,
        "CoreTwo",
        ProviderPlan::Codex,
        Some(proj_core.id.clone()),
    )
    .await?;
    let cap_3 = create_captain(
        &client,
        &url,
        "DocsOne",
        ProviderPlan::Gemini,
        Some(proj_docs.id.clone()),
    )
    .await?;
    let cap_archived = create_captain(
        &client,
        &url,
        "CoreOld",
        ProviderPlan::Claude,
        Some(proj_core.id.clone()),
    )
    .await?;
    client
        .post(format!(
            "{url}/v1/missions/{}/archive",
            cap_archived.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await?
        .error_for_status()?;

    let proj_resp: BroadcastChatResponse = client
        .post(format!("{url}/v1/chat/broadcast"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&BroadcastChatRequest {
            body: "Core release freeze starts now".to_string(),
            mission_ids: None,
            project_id: Some(proj_core.id.clone()),
            include_crewmates: false,
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    assert_eq!(proj_resp.total_targeted, 2);
    assert_eq!(proj_resp.delivered_count, 2);
    assert_eq!(proj_resp.failed_count, 0);

    for target in [&cap_1, &cap_2] {
        let chat = list_captain_chat(&client, &url, &target.id).await?;
        assert!(
            chat.messages
                .iter()
                .any(|m| m.body == "Core release freeze starts now")
        );
    }
    let docs_chat = list_captain_chat(&client, &url, &cap_3.id).await?;
    assert!(
        !docs_chat
            .messages
            .iter()
            .any(|m| m.body == "Core release freeze starts now")
    );

    let empty_proj_res = client
        .post(format!("{url}/v1/chat/broadcast"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&BroadcastChatRequest {
            body: "Should fail for empty project".to_string(),
            mission_ids: None,
            project_id: Some(proj_empty.id.clone()),
            include_crewmates: false,
        })
        .send()
        .await?;
    assert_eq!(empty_proj_res.status(), 400);

    let unknown_id = MissionId::parse("m-missing999")?;
    let subset_resp: BroadcastChatResponse = client
        .post(format!("{url}/v1/chat/broadcast"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&BroadcastChatRequest {
            body: "Subset check".to_string(),
            mission_ids: Some(vec![
                cap_1.id.clone(),
                cap_1.id.clone(),
                cap_3.id.clone(),
                cap_archived.id.clone(),
                unknown_id.clone(),
            ]),
            project_id: None,
            include_crewmates: false,
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    assert_eq!(subset_resp.total_targeted, 4);
    assert_eq!(subset_resp.delivered_count, 2);
    assert_eq!(subset_resp.failed_count, 2);
    assert_eq!(subset_resp.results[0].mission_id, cap_1.id);
    assert!(subset_resp.results[0].delivered);
    assert_eq!(subset_resp.results[1].mission_id, cap_3.id);
    assert!(subset_resp.results[1].delivered);
    assert_eq!(subset_resp.results[2].mission_id, cap_archived.id);
    assert!(!subset_resp.results[2].delivered);
    assert!(subset_resp.results[2].error.is_some());
    assert_eq!(subset_resp.results[3].mission_id, unknown_id);
    assert!(!subset_resp.results[3].delivered);
    assert!(subset_resp.results[3].error.is_some());

    let cap2_chat = list_captain_chat(&client, &url, &cap_2.id).await?;
    assert!(!cap2_chat.messages.iter().any(|m| m.body == "Subset check"));

    let _ = tx.send(true);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn broadcast_partial_failure_delivers_healthy_captains() -> TestResult {
    use std::os::unix::fs::PermissionsExt;

    let (url, _state, tx, tmp) = spawn_test_server(RuntimeMode::Live).await?;
    let client = reqwest::Client::new();

    let shim_path = tmp.path().join("fake-claude-broadcast.sh");
    std::fs::write(
        &shim_path,
        "#!/bin/sh\necho '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"Copy that.\"}'\n",
    )?;
    std::fs::set_permissions(&shim_path, std::fs::Permissions::from_mode(0o755))?;

    client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "Test Claude Seat".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: shim_path.to_string_lossy().into_owned(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-oat01-broadcast-test".to_string(),
            is_default: true,
        })
        .send()
        .await?
        .error_for_status()?;

    let healthy_a = create_captain(&client, &url, "HealthyA", ProviderPlan::Claude, None).await?;
    let broken_b = create_captain(&client, &url, "UnconnectedB", ProviderPlan::Codex, None).await?;
    let healthy_c = create_captain(&client, &url, "HealthyC", ProviderPlan::Claude, None).await?;

    let resp: BroadcastChatResponse = client
        .post(format!("{url}/v1/chat/broadcast"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&BroadcastChatRequest {
            body: "Partial failure resilience check".to_string(),
            mission_ids: None,
            project_id: None,
            include_crewmates: false,
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    assert_eq!(resp.total_targeted, 3);
    assert_eq!(resp.delivered_count, 2);
    assert_eq!(resp.failed_count, 1);

    let res_a = resp
        .results
        .iter()
        .find(|r| r.mission_id == healthy_a.id)
        .ok_or("missing HealthyA result")?;
    assert!(res_a.delivered);
    assert!(res_a.message_id.is_some());
    assert!(res_a.error.is_none());

    let res_b = resp
        .results
        .iter()
        .find(|r| r.mission_id == broken_b.id)
        .ok_or("missing UnconnectedB result")?;
    assert!(!res_b.delivered);
    assert!(res_b.message_id.is_none());
    assert!(
        res_b
            .error
            .as_deref()
            .unwrap_or("")
            .contains("No Codex plan is connected yet")
    );

    let res_c = resp
        .results
        .iter()
        .find(|r| r.mission_id == healthy_c.id)
        .ok_or("missing HealthyC result")?;
    assert!(res_c.delivered);
    assert!(res_c.message_id.is_some());
    assert!(res_c.error.is_none());

    for healthy in [&healthy_a, &healthy_c] {
        let chat = list_captain_chat(&client, &url, &healthy.id).await?;
        assert!(
            chat.messages
                .iter()
                .any(|m| m.body == "Partial failure resilience check")
        );
    }
    let broken_chat = list_captain_chat(&client, &url, &broken_b.id).await?;
    assert!(
        !broken_chat
            .messages
            .iter()
            .any(|m| m.body == "Partial failure resilience check")
    );

    let _ = tx.send(true);
    Ok(())
}

#[tokio::test]
async fn broadcast_rejects_non_operator_tokens_and_invalid_inputs() -> TestResult {
    let (url, _state, tx, _tmp) = spawn_test_server(RuntimeMode::SimulatedDemo).await?;
    let client = reqwest::Client::new();

    client
        .post(format!("{url}/v1/auth/bootstrap"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "handle": "operator", "password": "correct-horse-battery-staple" }))
        .send()
        .await?
        .error_for_status()?;

    let login = client
        .post(format!("{url}/v1/auth/login"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "handle": "operator", "password": "correct-horse-battery-staple" }))
        .send()
        .await?
        .error_for_status()?;
    let cookie = login
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .ok_or("missing session cookie")?
        .to_string();

    let cap: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header(reqwest::header::COOKIE, &cookie)
        .json(&CreateMissionRequest {
            title: "Security Cap".to_string(),
            goal: "Guard".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: None,
            captain_reasoning: None,
            captain_name: Some("Sentinel".to_string()),
            captain_avatar: None,
            project_id: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let worker: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header(reqwest::header::COOKIE, &cookie)
        .json(&SpawnWorkerRequest {
            mission_id: cap.id.clone(),
            parent_worker_id: None,
            name: Some("CrewOne".to_string()),
            avatar: None,
            title: "Check".to_string(),
            role: None,
            prompt: "Stand by".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: None,
            reasoning_effort: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let captain_tok: MintTokenResponse = client
        .post(format!("{url}/v1/auth/tokens"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header(reqwest::header::COOKIE, &cookie)
        .json(&MintTokenRequest {
            label: "cap-tok".to_string(),
            role: "captain".to_string(),
            scopes: None,
            mission_id: Some(cap.id.clone()),
            worker_id: None,
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let worker_tok: MintTokenResponse = client
        .post(format!("{url}/v1/auth/tokens"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header(reqwest::header::COOKIE, &cookie)
        .json(&MintTokenRequest {
            label: "worker-tok".to_string(),
            role: "worker".to_string(),
            scopes: None,
            mission_id: Some(cap.id.clone()),
            worker_id: Some(worker.id.clone()),
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    for (label, token) in [
        ("captain", captain_tok.token.as_str()),
        ("worker", worker_tok.token.as_str()),
    ] {
        let forbidden = client
            .post(format!("{url}/v1/chat/broadcast"))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
            .json(&BroadcastChatRequest {
                body: "Unauthorized broadcast attempt".to_string(),
                mission_ids: None,
                project_id: None,
                include_crewmates: false,
            })
            .send()
            .await?;
        assert_eq!(
            forbidden.status(),
            403,
            "{label} token must be rejected with 403 Forbidden"
        );
    }

    let empty_body = client
        .post(format!("{url}/v1/chat/broadcast"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header(reqwest::header::COOKIE, &cookie)
        .json(&BroadcastChatRequest {
            body: "   \n\t  ".to_string(),
            mission_ids: None,
            project_id: None,
            include_crewmates: false,
        })
        .send()
        .await?;
    assert_eq!(empty_body.status(), 400);

    let empty_ids = client
        .post(format!("{url}/v1/chat/broadcast"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header(reqwest::header::COOKIE, &cookie)
        .json(&BroadcastChatRequest {
            body: "Valid text".to_string(),
            mission_ids: Some(Vec::new()),
            project_id: None,
            include_crewmates: false,
        })
        .send()
        .await?;
    assert_eq!(empty_ids.status(), 400);

    let chat: ListChatResponse = client
        .get(format!("{url}/v1/chat?mission_id={}", cap.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(
        !chat
            .messages
            .iter()
            .any(|m| m.body == "Unauthorized broadcast attempt"),
        "rejected broadcasts must deliver zero messages"
    );

    let _ = tx.send(true);
    Ok(())
}

#[tokio::test]
async fn broadcast_include_crewmates_delivers_active_and_skips_terminal() -> TestResult {
    let (url, state, tx, _tmp) = spawn_test_server(RuntimeMode::SimulatedDemo).await?;
    let client = reqwest::Client::new();
    let op = Principal::operator(WorkspaceId::default_workspace(), "test-op");

    let cap_a = create_captain(&client, &url, "Alpha", ProviderPlan::Claude, None).await?;
    let cap_b = create_captain(&client, &url, "Bravo", ProviderPlan::Codex, None).await?;

    let w_active_a =
        spawn_crewmate(&client, &url, &cap_a.id, "ScoutA", ProviderPlan::Claude).await?;
    let w_aborted_a =
        spawn_crewmate(&client, &url, &cap_a.id, "AbortedA", ProviderPlan::Claude).await?;
    let w_failed_a =
        spawn_crewmate(&client, &url, &cap_a.id, "FailedA", ProviderPlan::Claude).await?;
    let w_merged_a =
        spawn_crewmate(&client, &url, &cap_a.id, "MergedA", ProviderPlan::Claude).await?;
    let w_active_b =
        spawn_crewmate(&client, &url, &cap_b.id, "ScoutB", ProviderPlan::Codex).await?;

    let aborted =
        state
            .store
            .transition_worker(&op, &w_aborted_a.id, WorkerTransition::Abort, None)?;
    assert_eq!(aborted.state, WorkerState::Aborted);

    let failed =
        state
            .store
            .transition_worker(&op, &w_failed_a.id, WorkerTransition::Fail, None)?;
    assert_eq!(failed.state, WorkerState::Failed);

    let ready =
        state
            .store
            .transition_worker(&op, &w_merged_a.id, WorkerTransition::FinishWork, None)?;
    assert_eq!(ready.state, WorkerState::ReadyForReview);
    let merged =
        state
            .store
            .transition_worker(&op, &w_merged_a.id, WorkerTransition::Merge, None)?;
    assert_eq!(merged.state, WorkerState::Merged);

    let captains_only: BroadcastChatResponse = client
        .post(format!("{url}/v1/chat/broadcast"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&BroadcastChatRequest {
            body: "Captains only briefing".to_string(),
            mission_ids: None,
            project_id: None,
            include_crewmates: false,
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(captains_only.total_targeted, 2);
    assert_eq!(captains_only.delivered_count, 2);
    assert!(captains_only.results.iter().all(|r| r.worker_id.is_none()));

    for w in [&w_active_a, &w_active_b] {
        let mid = if w.id == w_active_a.id {
            &cap_a.id
        } else {
            &cap_b.id
        };
        let chat = list_worker_chat(&client, &url, mid, &w.id).await?;
        assert!(
            !chat
                .messages
                .iter()
                .any(|m| m.body == "Captains only briefing"),
            "captains-only broadcast must not hit active crewmates"
        );
    }

    let with_crew: BroadcastChatResponse = client
        .post(format!("{url}/v1/chat/broadcast"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&BroadcastChatRequest {
            body: "All hands fleet alert".to_string(),
            mission_ids: None,
            project_id: None,
            include_crewmates: true,
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    assert_eq!(with_crew.total_targeted, 4);
    assert_eq!(with_crew.delivered_count, 4);
    assert_eq!(with_crew.failed_count, 0);
    assert!(with_crew.results.iter().any(|r| {
        r.mission_id == cap_a.id
            && r.worker_id.as_ref() == Some(&w_active_a.id)
            && r.worker_name.as_deref() == Some("ScoutA")
            && r.delivered
    }));
    assert!(with_crew.results.iter().any(|r| {
        r.mission_id == cap_b.id
            && r.worker_id.as_ref() == Some(&w_active_b.id)
            && r.worker_name.as_deref() == Some("ScoutB")
            && r.delivered
    }));
    for terminal_id in [&w_aborted_a.id, &w_failed_a.id, &w_merged_a.id] {
        assert!(
            !with_crew
                .results
                .iter()
                .any(|r| r.worker_id.as_ref() == Some(terminal_id)),
            "terminal crewmate {} must be skipped",
            terminal_id.as_str()
        );
        let chat = list_worker_chat(&client, &url, &cap_a.id, terminal_id).await?;
        assert!(
            !chat
                .messages
                .iter()
                .any(|m| m.body == "All hands fleet alert")
        );
    }
    for (mid, wid) in [(&cap_a.id, &w_active_a.id), (&cap_b.id, &w_active_b.id)] {
        let chat = list_worker_chat(&client, &url, mid, wid).await?;
        assert!(chat.messages.iter().any(|m| {
            m.relation == ChatRelation::HumanDirect && m.body == "All hands fleet alert"
        }));
    }

    let _ = tx.send(true);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn broadcast_include_crewmates_partial_failure_safe() -> TestResult {
    use std::os::unix::fs::PermissionsExt;

    let (url, _state, tx, tmp) = spawn_test_server(RuntimeMode::Live).await?;
    let client = reqwest::Client::new();

    let shim_path = tmp.path().join("fake-claude-crew-broadcast.sh");
    std::fs::write(
        &shim_path,
        "#!/bin/sh\necho '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"Copy that.\"}'\n",
    )?;
    std::fs::set_permissions(&shim_path, std::fs::Permissions::from_mode(0o755))?;

    client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "Live Claude".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: shim_path.to_string_lossy().into_owned(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-oat01-crew-broadcast".to_string(),
            is_default: true,
        })
        .send()
        .await?
        .error_for_status()?;

    let codex_account: ProviderAccount = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Codex,
            label: "Temp Codex".to_string(),
            auth_method: "api_key".to_string(),
            workspace_ref: String::new(),
            cli_command: shim_path.to_string_lossy().into_owned(),
            config_dir: String::new(),
            env_var_name: "OPENAI_API_KEY".to_string(),
            secret_value: "sk-temp-codex-broadcast".to_string(),
            is_default: true,
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let cap = create_captain(&client, &url, "LeadCap", ProviderPlan::Claude, None).await?;
    let crew_ok =
        spawn_crewmate(&client, &url, &cap.id, "HealthyCrew", ProviderPlan::Claude).await?;
    let crew_bad =
        spawn_crewmate(&client, &url, &cap.id, "BrokenCrew", ProviderPlan::Codex).await?;

    client
        .delete(format!("{url}/v1/accounts/{}", codex_account.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await?
        .error_for_status()?;

    let resp: BroadcastChatResponse = client
        .post(format!("{url}/v1/chat/broadcast"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&BroadcastChatRequest {
            body: "Crew partial resilience".to_string(),
            mission_ids: None,
            project_id: None,
            include_crewmates: true,
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    assert_eq!(resp.total_targeted, 3);
    assert_eq!(resp.delivered_count, 2);
    assert_eq!(resp.failed_count, 1);

    let ok_crew_res = resp
        .results
        .iter()
        .find(|r| r.worker_id.as_ref() == Some(&crew_ok.id))
        .ok_or("missing HealthyCrew result")?;
    assert!(ok_crew_res.delivered);
    assert_eq!(ok_crew_res.worker_name.as_deref(), Some("HealthyCrew"));

    let bad_crew_res = resp
        .results
        .iter()
        .find(|r| r.worker_id.as_ref() == Some(&crew_bad.id))
        .ok_or("missing BrokenCrew result")?;
    assert!(!bad_crew_res.delivered);
    assert_eq!(bad_crew_res.worker_name.as_deref(), Some("BrokenCrew"));
    assert!(
        bad_crew_res
            .error
            .as_deref()
            .unwrap_or("")
            .contains("No Codex plan is connected yet")
    );

    let _ = tx.send(true);
    Ok(())
}
