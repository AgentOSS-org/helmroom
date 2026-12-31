#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;

use helmroom_core::contract::{
    CreateMissionRequest, CreateProjectRequest, ListAuditResponse, ListEventsResponse,
    MissionDetailResponse, PROTOCOL_HEADER, PROTOCOL_VERSION, SpawnWorkerRequest,
};
use helmroom_core::provider::{ProviderPlan, ReasoningEffort};
use helmroom_core::types::{Mission, Project, Worker, WorkspaceId};
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::CaptainStore;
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

async fn spawn_test_server() -> Result<TestServerHandle, Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let store = Arc::new(CaptainStore::open(tmp.path().join("captain.db"))?);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let url = format!("http://{addr}");
    let supervisor = Arc::new(Supervisor::new(
        Arc::clone(&store),
        RuntimeMode::SimulatedDemo,
        url.clone(),
    ));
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

#[tokio::test]
async fn move_captain_between_projects_and_update_emoji_icons() -> TestResult {
    let (url, state, tx, _tmp) = spawn_test_server().await?;
    let client = reqwest::Client::new();

    let proj_a: Project = client
        .post(format!("{url}/v1/projects"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateProjectRequest {
            name: "Project Alpha".to_string(),
            description: "First project".to_string(),
            workspace_dir: String::new(),

            parent_project_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let proj_b: Project = client
        .post(format!("{url}/v1/projects"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateProjectRequest {
            name: "Project Beta".to_string(),
            description: "Second project".to_string(),
            workspace_dir: String::new(),

            parent_project_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let created: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            title: String::new(),
            goal: "Coordinate migrations".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            captain_name: Some("Navigator".to_string()),
            captain_avatar: Some("compass".to_string()),
            project_id: Some(proj_a.id.clone()),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(created.project_id.as_ref(), Some(&proj_a.id));
    assert_eq!(created.captain_name, "Navigator");
    assert_eq!(created.captain_avatar, "compass");

    state.store.set_captain_session(
        &WorkspaceId::default_workspace(),
        &created.id,
        "sess-live-preserve-42",
    )?;
    state.store.append_chat_reply(
        &WorkspaceId::default_workspace(),
        &created.id,
        None,
        "Navigator",
        "captain",
        "Important pre-move context note",
    )?;

    let worker: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: created.id.clone(),
            parent_worker_id: None,
            name: Some("Scout".to_string()),
            avatar: Some("emoji:🦊".to_string()),
            title: "Pre-move worker".to_string(),
            role: None,
            prompt: "Keep running across move".to_string(),
            provider: Some(ProviderPlan::Codex),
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
    assert_eq!(worker.avatar, "emoji:🦊");

    let moved: Mission = client
        .patch(format!("{url}/v1/missions/{}", created.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "project_id": proj_b.id.as_str() }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(moved.project_id.as_ref(), Some(&proj_b.id));
    assert_eq!(
        moved.captain_session_id.as_deref(),
        Some("sess-live-preserve-42")
    );
    assert_eq!(moved.captain_name, "Navigator");
    assert_eq!(moved.captain_avatar, "compass");

    let detail: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{}", created.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(detail.mission.project_id.as_ref(), Some(&proj_b.id));
    assert_eq!(
        detail.mission.captain_session_id.as_deref(),
        Some("sess-live-preserve-42")
    );
    assert_eq!(detail.workers.len(), 1);
    assert_eq!(detail.workers[0].id, worker.id);
    assert!(
        detail
            .chat_messages
            .iter()
            .any(|m| m.body.contains("Important pre-move context note"))
    );

    let events: ListEventsResponse = client
        .get(format!("{url}/v1/events/recent"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(
        events
            .events
            .iter()
            .any(|e| e.kind == "mission.updated" && e.mission_id.as_ref() == Some(&created.id))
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
            .any(|a| a.action == "mission.update" && a.target_id == created.id.as_str())
    );

    let omitted_proj: Mission = client
        .patch(format!("{url}/v1/missions/{}", created.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "captain_avatar": "emoji:🦀" }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(omitted_proj.project_id.as_ref(), Some(&proj_b.id));
    assert_eq!(omitted_proj.captain_avatar, "emoji:🦀");

    let unassigned: Mission = client
        .patch(format!("{url}/v1/missions/{}", created.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "project_id": null }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(unassigned.project_id, None);
    assert_eq!(
        unassigned.captain_session_id.as_deref(),
        Some("sess-live-preserve-42")
    );
    assert_eq!(unassigned.captain_avatar, "emoji:🦀");

    let missing_proj = client
        .patch(format!("{url}/v1/missions/{}", created.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "project_id": "p-missing00" }))
        .send()
        .await?;
    assert_eq!(missing_proj.status(), 404);
    let missing_body: Value = missing_proj.json().await?;
    assert_eq!(missing_body["error"]["code"], "E_NOT_FOUND");

    let zwj_updated: Mission = client
        .patch(format!("{url}/v1/missions/{}", created.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "captain_name": "Blackbeard",
            "captain_avatar": "emoji:🏴‍☠️"
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(zwj_updated.captain_name, "Blackbeard");
    assert_eq!(zwj_updated.title, "Blackbeard");
    assert_eq!(zwj_updated.captain_avatar, "emoji:🏴‍☠️");
    assert_eq!(zwj_updated.project_id, None);

    let bad_emoji = client
        .patch(format!("{url}/v1/missions/{}", created.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "captain_avatar": "emoji:" }))
        .send()
        .await?;
    assert_eq!(bad_emoji.status(), 400);

    let mcp_list: Value = client
        .post(format!("{url}/mcp"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/list",
            "params": {}
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let has_tool = mcp_list["result"]["tools"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|t| t["name"] == "helmroom_update_mission"));
    assert!(has_tool);

    let mcp_move: Value = client
        .post(format!("{url}/mcp"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "helmroom_update_mission",
                "arguments": {
                    "mission_id": created.id.as_str(),
                    "project_id": proj_a.id.as_str(),
                    "captain_avatar": "emoji:🧑‍🚀"
                }
            }
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(mcp_move["result"]["isError"], false);
    assert_eq!(
        mcp_move["result"]["structuredContent"]["project_id"],
        proj_a.id.as_str()
    );
    assert_eq!(
        mcp_move["result"]["structuredContent"]["captain_avatar"],
        "emoji:🧑‍🚀"
    );

    let mcp_unassign: Value = client
        .post(format!("{url}/mcp"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "captain_update_mission",
                "arguments": {
                    "mission_id": created.id.as_str(),
                    "project_id": null
                }
            }
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(mcp_unassign["result"]["isError"], false);
    assert!(mcp_unassign["result"]["structuredContent"]["project_id"].is_null());

    let mint_cap: Value = client
        .post(format!("{url}/v1/auth/tokens"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "label": "cap-scope-check",
            "role": "captain",
            "mission_id": created.id.as_str()
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let cap_token = mint_cap["token"]
        .as_str()
        .ok_or("missing captain token")?
        .to_string();
    let cap_patch = client
        .patch(format!("{url}/v1/missions/{}", created.id.as_str()))
        .bearer_auth(&cap_token)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "project_id": proj_a.id.as_str() }))
        .send()
        .await?;
    assert_eq!(cap_patch.status(), 403);

    let cli_bin = std::path::Path::new(env!("CARGO_BIN_EXE_helmroomd"))
        .parent()
        .map(|p| p.join("helmroom"));
    if let Some(cli_bin) = cli_bin.filter(|p| p.is_file()) {
        let cli_move = tokio::process::Command::new(&cli_bin)
            .env_remove("HELMROOM_TOKEN")
            .env_remove("HELMROOM_URL")
            .env_remove("HELMROOM_MISSION_ID")
            .env_remove("HELMROOM_CREWMATE_ID")
            .env_remove("CAPTAIN_TOKEN")
            .env_remove("CAPTAIN_URL")
            .env_remove("CAPTAIN_MISSION_ID")
            .env_remove("CAPTAIN_CREWMATE_ID")
            .args([
                "--url",
                &url,
                "--json",
                "mission",
                "move",
                created.id.as_str(),
                "--project",
                proj_a.id.as_str(),
            ])
            .output()
            .await?;
        assert!(
            cli_move.status.success(),
            "helmroom mission move failed: {}",
            String::from_utf8_lossy(&cli_move.stderr)
        );
        let moved_cli: Mission = serde_json::from_slice(&cli_move.stdout)?;
        assert_eq!(moved_cli.project_id.as_ref(), Some(&proj_a.id));

        let cli_update = tokio::process::Command::new(&cli_bin)
            .env_remove("HELMROOM_TOKEN")
            .env_remove("HELMROOM_URL")
            .env_remove("HELMROOM_MISSION_ID")
            .env_remove("HELMROOM_CREWMATE_ID")
            .env_remove("CAPTAIN_TOKEN")
            .env_remove("CAPTAIN_URL")
            .env_remove("CAPTAIN_MISSION_ID")
            .env_remove("CAPTAIN_CREWMATE_ID")
            .args([
                "--url",
                &url,
                "--json",
                "mission",
                "update",
                created.id.as_str(),
                "--name",
                "Skyward",
                "--avatar",
                "emoji:🚀",
            ])
            .output()
            .await?;
        assert!(
            cli_update.status.success(),
            "helmroom mission update failed: {}",
            String::from_utf8_lossy(&cli_update.stderr)
        );
        let updated_cli: Mission = serde_json::from_slice(&cli_update.stdout)?;
        assert_eq!(updated_cli.project_id.as_ref(), Some(&proj_a.id));
        assert_eq!(updated_cli.captain_name, "Skyward");
        assert_eq!(updated_cli.captain_avatar, "emoji:🚀");

        let cli_unassign = tokio::process::Command::new(&cli_bin)
            .env_remove("HELMROOM_TOKEN")
            .env_remove("HELMROOM_URL")
            .env_remove("HELMROOM_MISSION_ID")
            .env_remove("HELMROOM_CREWMATE_ID")
            .env_remove("CAPTAIN_TOKEN")
            .env_remove("CAPTAIN_URL")
            .env_remove("CAPTAIN_MISSION_ID")
            .env_remove("CAPTAIN_CREWMATE_ID")
            .args([
                "--url",
                &url,
                "--json",
                "mission",
                "move",
                created.id.as_str(),
                "--unassigned",
            ])
            .output()
            .await?;
        assert!(
            cli_unassign.status.success(),
            "helmroom mission move --unassigned failed: {}",
            String::from_utf8_lossy(&cli_unassign.stderr)
        );
        let unassigned_cli: Mission = serde_json::from_slice(&cli_unassign.stdout)?;
        assert_eq!(unassigned_cli.project_id, None);
        assert_eq!(unassigned_cli.captain_name, "Skyward");
        assert_eq!(unassigned_cli.captain_avatar, "emoji:🚀");

        let cli_combo = tokio::process::Command::new(&cli_bin)
            .env_remove("HELMROOM_TOKEN")
            .env_remove("HELMROOM_URL")
            .env_remove("HELMROOM_MISSION_ID")
            .env_remove("HELMROOM_CREWMATE_ID")
            .env_remove("CAPTAIN_TOKEN")
            .env_remove("CAPTAIN_URL")
            .env_remove("CAPTAIN_MISSION_ID")
            .env_remove("CAPTAIN_CREWMATE_ID")
            .args([
                "--url",
                &url,
                "--json",
                "mission",
                "update",
                created.id.as_str(),
                "--project",
                proj_b.id.as_str(),
                "--avatar",
                "emoji:🏴‍☠️",
            ])
            .output()
            .await?;
        assert!(
            cli_combo.status.success(),
            "helmroom mission update combo failed: {}",
            String::from_utf8_lossy(&cli_combo.stderr)
        );
        let combo_cli: Mission = serde_json::from_slice(&cli_combo.stdout)?;
        assert_eq!(combo_cli.project_id.as_ref(), Some(&proj_b.id));
        assert_eq!(combo_cli.captain_avatar, "emoji:🏴‍☠️");
    }

    let _ = tx.send(true);
    Ok(())
}
