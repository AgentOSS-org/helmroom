#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;

use helmroom_core::auth::Principal;
use helmroom_core::contract::{
    CreateMissionRequest, CreateProjectRequest, ListAuditResponse, ListEventsResponse,
    ListMissionsResponse, ListProjectsResponse, MissionDetailResponse, PROTOCOL_HEADER,
    PROTOCOL_VERSION, ReorderMissionsRequest, ReorderMissionsResponse, ReorderProjectsRequest,
    ReorderProjectsResponse, SpawnWorkerRequest,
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

async fn create_test_mission(
    client: &reqwest::Client,
    url: &str,
    name: &str,
    project_id: Option<&helmroom_core::types::ProjectId>,
) -> Result<Mission, Box<dyn std::error::Error>> {
    let mission: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            title: String::new(),
            goal: format!("Mission for {name}"),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            captain_name: Some(name.to_string()),
            captain_avatar: Some("nova".to_string()),
            project_id: project_id.cloned(),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(mission)
}

#[tokio::test]
async fn reorder_captains_intra_project_cross_project_cli_and_fail_closed() -> TestResult {
    let (url, state, tx, tmp) = spawn_test_server().await?;
    let client = reqwest::Client::new();

    let openapi: Value = client
        .get(format!("{url}/v1/openapi.json"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(openapi["paths"]["/v1/missions/reorder"]["post"].is_object());

    let proj_a: Project = client
        .post(format!("{url}/v1/projects"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateProjectRequest {
            name: "Alpha".to_string(),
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
            name: "Beta".to_string(),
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

    let a1 = create_test_mission(&client, &url, "AlphaOne", Some(&proj_a.id)).await?;
    let a2 = create_test_mission(&client, &url, "AlphaTwo", Some(&proj_a.id)).await?;
    let a3 = create_test_mission(&client, &url, "AlphaThree", Some(&proj_a.id)).await?;
    let b1 = create_test_mission(&client, &url, "BetaOne", Some(&proj_b.id)).await?;
    let b2 = create_test_mission(&client, &url, "BetaTwo", Some(&proj_b.id)).await?;
    let u1 = create_test_mission(&client, &url, "SoloOne", None).await?;

    state.store.set_captain_session(
        &WorkspaceId::default_workspace(),
        &a2.id,
        "sess-cross-project-keep-77",
    )?;
    state.store.append_chat_reply(
        &WorkspaceId::default_workspace(),
        &a2.id,
        None,
        "AlphaTwo",
        "captain",
        "Critical pre-reorder chat context",
    )?;
    let worker: Worker = client
        .post(format!("{url}/v1/workers"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: a2.id.clone(),
            parent_worker_id: None,
            name: Some("Scout".to_string()),
            avatar: Some("compass".to_string()),
            title: "Stay attached across reorder".to_string(),
            role: None,
            prompt: "Keep running".to_string(),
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

    let intra: ReorderMissionsResponse = client
        .post(format!("{url}/v1/missions/reorder"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&ReorderMissionsRequest {
            project_id: Some(proj_a.id.clone()),
            mission_ids: vec![a3.id.clone(), a1.id.clone(), a2.id.clone()],
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let alpha_after_intra: Vec<&str> = intra
        .missions
        .iter()
        .filter(|m| m.project_id.as_ref() == Some(&proj_a.id))
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(
        alpha_after_intra,
        vec![a3.id.as_str(), a1.id.as_str(), a2.id.as_str()]
    );

    let listed: ListMissionsResponse = client
        .get(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let alpha_listed: Vec<&str> = listed
        .missions
        .iter()
        .filter(|m| m.project_id.as_ref() == Some(&proj_a.id))
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(
        alpha_listed,
        vec![a3.id.as_str(), a1.id.as_str(), a2.id.as_str()]
    );

    let cross: ReorderMissionsResponse = client
        .post(format!("{url}/v1/missions/reorder"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&ReorderMissionsRequest {
            project_id: Some(proj_b.id.clone()),
            mission_ids: vec![b1.id.clone(), a2.id.clone(), b2.id.clone()],
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let beta_after_cross: Vec<&str> = cross
        .missions
        .iter()
        .filter(|m| m.project_id.as_ref() == Some(&proj_b.id))
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(
        beta_after_cross,
        vec![b1.id.as_str(), a2.id.as_str(), b2.id.as_str()]
    );
    let alpha_after_cross: Vec<&str> = cross
        .missions
        .iter()
        .filter(|m| m.project_id.as_ref() == Some(&proj_a.id))
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(alpha_after_cross, vec![a3.id.as_str(), a1.id.as_str()]);

    let detail: MissionDetailResponse = client
        .get(format!("{url}/v1/missions/{}", a2.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(detail.mission.project_id.as_ref(), Some(&proj_b.id));
    assert_eq!(
        detail.mission.captain_session_id.as_deref(),
        Some("sess-cross-project-keep-77")
    );
    assert_eq!(detail.workers.len(), 1);
    assert_eq!(detail.workers[0].id, worker.id);
    assert!(
        detail
            .chat_messages
            .iter()
            .any(|m| m.body.contains("Critical pre-reorder chat context"))
    );

    let events: ListEventsResponse = client
        .get(format!("{url}/v1/events/recent"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(events.events.iter().any(|e| e.kind == "missions.reordered"));

    let audit: ListAuditResponse = client
        .get(format!("{url}/v1/audit"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(audit.entries.iter().any(|a| a.action == "missions.reorder"));

    let empty_resp = client
        .post(format!("{url}/v1/missions/reorder"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "project_id": proj_a.id.as_str(), "mission_ids": [] }))
        .send()
        .await?;
    assert_eq!(empty_resp.status(), 400);
    let empty_body: Value = empty_resp.json().await?;
    assert_eq!(empty_body["error"]["code"], "E_INVALID_INPUT");

    let dup_resp = client
        .post(format!("{url}/v1/missions/reorder"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "project_id": proj_a.id.as_str(),
            "mission_ids": [a1.id.as_str(), a1.id.as_str()]
        }))
        .send()
        .await?;
    assert_eq!(dup_resp.status(), 400);
    let dup_body: Value = dup_resp.json().await?;
    assert_eq!(dup_body["error"]["code"], "E_INVALID_INPUT");

    let missing_mission_resp = client
        .post(format!("{url}/v1/missions/reorder"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "project_id": proj_a.id.as_str(),
            "mission_ids": [a1.id.as_str(), "m-nonexistent1"]
        }))
        .send()
        .await?;
    assert_eq!(missing_mission_resp.status(), 404);
    let missing_mission_body: Value = missing_mission_resp.json().await?;
    assert_eq!(missing_mission_body["error"]["code"], "E_NOT_FOUND");

    let missing_project_resp = client
        .post(format!("{url}/v1/missions/reorder"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "project_id": "p-nonexistent1",
            "mission_ids": [a1.id.as_str()]
        }))
        .send()
        .await?;
    assert_eq!(missing_project_resp.status(), 404);
    let missing_project_body: Value = missing_project_resp.json().await?;
    assert_eq!(missing_project_body["error"]["code"], "E_NOT_FOUND");

    let other_ws = WorkspaceId::parse("ws-other-tenant")?;
    let other_op = Principal::operator(other_ws.clone(), "other-admin");
    let foreign_mission = state.store.create_mission_full(
        &other_op,
        None,
        None,
        Some("TenantCaptain"),
        Some("nova"),
        "",
        "",
        "",
        "",
        ProviderPlan::Claude,
        None,
        None,
    )?;
    let cross_ws_resp = client
        .post(format!("{url}/v1/missions/reorder"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "project_id": proj_a.id.as_str(),
            "mission_ids": [a1.id.as_str(), foreign_mission.id.as_str()]
        }))
        .send()
        .await?;
    assert_eq!(cross_ws_resp.status(), 404);
    let foreign_after = state.store.get_mission(&other_op, &foreign_mission.id)?;
    assert_eq!(foreign_after.project_id, None);
    assert_eq!(foreign_after.sort_order, 0);

    let mint_cap: Value = client
        .post(format!("{url}/v1/auth/tokens"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "label": "cap-reorder-denied",
            "role": "captain",
            "mission_id": a1.id.as_str()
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
    let cap_resp = client
        .post(format!("{url}/v1/missions/reorder"))
        .bearer_auth(&cap_token)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({
            "project_id": proj_a.id.as_str(),
            "mission_ids": [a1.id.as_str(), a3.id.as_str()]
        }))
        .send()
        .await?;
    assert_eq!(cap_resp.status(), 403);

    let cli_bin = std::path::Path::new(env!("CARGO_BIN_EXE_helmroomd"))
        .parent()
        .map(|p| p.join("helmroom"));
    if let Some(cli_bin) = cli_bin.filter(|p| p.is_file()) {
        let cli_unassigned = tokio::process::Command::new(&cli_bin)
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
                "reorder",
                a1.id.as_str(),
                u1.id.as_str(),
            ])
            .output()
            .await?;
        assert!(
            cli_unassigned.status.success(),
            "helmroom mission reorder (unassigned) failed: {}",
            String::from_utf8_lossy(&cli_unassigned.stderr)
        );
        let parsed_unassigned: ReorderMissionsResponse =
            serde_json::from_slice(&cli_unassigned.stdout)?;
        let unassigned_ids: Vec<&str> = parsed_unassigned
            .missions
            .iter()
            .filter(|m| m.project_id.is_none())
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(unassigned_ids, vec![a1.id.as_str(), u1.id.as_str()]);

        let cli_proj = tokio::process::Command::new(&cli_bin)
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
                "reorder",
                "--project",
                proj_b.id.as_str(),
                b2.id.as_str(),
                a2.id.as_str(),
                b1.id.as_str(),
            ])
            .output()
            .await?;
        assert!(
            cli_proj.status.success(),
            "helmroom mission reorder --project failed: {}",
            String::from_utf8_lossy(&cli_proj.stderr)
        );
        let parsed_proj: ReorderMissionsResponse = serde_json::from_slice(&cli_proj.stdout)?;
        let beta_cli: Vec<&str> = parsed_proj
            .missions
            .iter()
            .filter(|m| m.project_id.as_ref() == Some(&proj_b.id))
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(
            beta_cli,
            vec![b2.id.as_str(), a2.id.as_str(), b1.id.as_str()]
        );
    }

    let db_path = tmp.path().join("captain.db");
    let reopened = CaptainStore::open(&db_path)?;
    let op = Principal::operator(WorkspaceId::default_workspace(), "operator");
    let persisted = reopened.list_missions(&op)?;
    let beta_persisted: Vec<&str> = persisted
        .iter()
        .filter(|m| m.project_id.as_ref() == Some(&proj_b.id))
        .map(|m| m.id.as_str())
        .collect();
    if std::path::Path::new(env!("CARGO_BIN_EXE_helmroomd"))
        .parent()
        .map(|p| p.join("helmroom"))
        .is_some_and(|p| p.is_file())
    {
        assert_eq!(
            beta_persisted,
            vec![b2.id.as_str(), a2.id.as_str(), b1.id.as_str()]
        );
    } else {
        assert_eq!(
            beta_persisted,
            vec![b1.id.as_str(), a2.id.as_str(), b2.id.as_str()]
        );
    }

    let _ = tx.send(true);
    Ok(())
}

#[tokio::test]
async fn projects_rename_reorder_nested_tree_cli_and_fail_closed() -> TestResult {
    let (url, state, tx, tmp) = spawn_test_server().await?;
    let client = reqwest::Client::new();

    let openapi: Value = client
        .get(format!("{url}/v1/openapi.json"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(openapi["paths"]["/v1/projects/reorder"]["post"].is_object());
    assert!(openapi["paths"]["/v1/projects/{id}"]["patch"].is_object());

    let create_proj = |name: &str, parent_id: Option<&helmroom_core::types::ProjectId>| {
        let client = client.clone();
        let url = url.clone();
        let name = name.to_string();
        let parent_project_id = parent_id.cloned();
        async move {
            let p: Project = client
                .post(format!("{url}/v1/projects"))
                .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
                .json(&CreateProjectRequest {
                    name,
                    description: String::new(),
                    workspace_dir: String::new(),
                    parent_project_id,
                    sandbox_profile_id: None,
                })
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            Ok::<Project, Box<dyn std::error::Error>>(p)
        }
    };

    let p_alpha = create_proj("Alpha", None).await?;
    let p_beta = create_proj("Beta", None).await?;
    let p_gamma = create_proj("Gamma", None).await?;
    let p_child = create_proj("Alpha Frontend", Some(&p_alpha.id)).await?;
    let p_grandchild = create_proj("Mobile", Some(&p_child.id)).await?;
    let p_level4 = create_proj("iOS", Some(&p_grandchild.id)).await?;

    let attached_mission = create_test_mission(&client, &url, "Orbit", Some(&p_alpha.id)).await?;

    let depth5 = client
        .post(format!("{url}/v1/projects"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateProjectRequest {
            name: "Level 5".to_string(),
            description: String::new(),
            workspace_dir: String::new(),
            parent_project_id: Some(p_level4.id.clone()),
            sandbox_profile_id: None,
        })
        .send()
        .await?;
    assert_eq!(depth5.status(), 400);

    let renamed: Project = client
        .patch(format!("{url}/v1/projects/{}", p_alpha.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "name": "Alpha Core", "description": "Core platform" }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(renamed.name, "Alpha Core");
    assert_eq!(renamed.slug, "alpha-core");
    assert_eq!(renamed.parent_project_id, None);

    let mission_after_rename: MissionDetailResponse = client
        .get(format!(
            "{url}/v1/missions/{}",
            attached_mission.id.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(
        mission_after_rename.mission.project_id.as_ref(),
        Some(&p_alpha.id)
    );

    let bad_empty_name = client
        .patch(format!("{url}/v1/projects/{}", p_alpha.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "name": "   " }))
        .send()
        .await?;
    assert_eq!(bad_empty_name.status(), 400);

    let bad_ctrl_name = client
        .patch(format!("{url}/v1/projects/{}", p_alpha.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "name": "Alpha\tBad" }))
        .send()
        .await?;
    assert_eq!(bad_ctrl_name.status(), 400);

    let bad_long_name = client
        .patch(format!("{url}/v1/projects/{}", p_alpha.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "name": "x".repeat(81) }))
        .send()
        .await?;
    assert_eq!(bad_long_name.status(), 400);

    let cycle_resp = client
        .patch(format!("{url}/v1/projects/{}", p_alpha.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "parent_project_id": p_grandchild.id.as_str() }))
        .send()
        .await?;
    assert_eq!(cycle_resp.status(), 400);

    let reorder_top: ReorderProjectsResponse = client
        .post(format!("{url}/v1/projects/reorder"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&ReorderProjectsRequest {
            parent_project_id: None,
            project_ids: vec![p_gamma.id.clone(), p_alpha.id.clone()],
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let top_order: Vec<&str> = reorder_top
        .projects
        .iter()
        .filter(|p| p.parent_project_id.is_none())
        .map(|p| p.id.as_str())
        .collect();
    assert_eq!(
        top_order,
        vec![p_gamma.id.as_str(), p_alpha.id.as_str(), p_beta.id.as_str()]
    );

    let depth_fail_reorder = client
        .post(format!("{url}/v1/projects/reorder"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&ReorderProjectsRequest {
            parent_project_id: Some(p_beta.id.clone()),
            project_ids: vec![p_alpha.id.clone()],
        })
        .send()
        .await?;
    assert_eq!(depth_fail_reorder.status(), 400);

    let nested_gamma: ReorderProjectsResponse = client
        .post(format!("{url}/v1/projects/reorder"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&ReorderProjectsRequest {
            parent_project_id: Some(p_beta.id.clone()),
            project_ids: vec![p_gamma.id.clone()],
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let gamma_after = nested_gamma
        .projects
        .iter()
        .find(|p| p.id == p_gamma.id)
        .ok_or("gamma missing")?;
    assert_eq!(gamma_after.parent_project_id.as_ref(), Some(&p_beta.id));

    let dup_proj_resp = client
        .post(format!("{url}/v1/projects/reorder"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "project_ids": [p_alpha.id.as_str(), p_alpha.id.as_str()] }))
        .send()
        .await?;
    assert_eq!(dup_proj_resp.status(), 400);

    let empty_proj_resp = client
        .post(format!("{url}/v1/projects/reorder"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "project_ids": [] }))
        .send()
        .await?;
    assert_eq!(empty_proj_resp.status(), 400);

    let other_ws = WorkspaceId::parse("ws-proj-isolated")?;
    let other_op = Principal::operator(other_ws, "other-admin");
    let foreign_proj = state.store.create_project(
        &other_op,
        &CreateProjectRequest {
            name: "ForeignProj".to_string(),
            description: String::new(),
            workspace_dir: String::new(),
            parent_project_id: None,
            sandbox_profile_id: None,
        },
    )?;
    let cross_ws_proj = client
        .post(format!("{url}/v1/projects/reorder"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "project_ids": [foreign_proj.id.as_str()] }))
        .send()
        .await?;
    assert_eq!(cross_ws_proj.status(), 404);

    let del_parent = client
        .delete(format!("{url}/v1/projects/{}", p_child.id.as_str()))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await?;
    assert_eq!(del_parent.status(), 200);
    let listed_projs: ListProjectsResponse = client
        .get(format!("{url}/v1/projects"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let grandchild_after_del = listed_projs
        .projects
        .iter()
        .find(|p| p.id == p_grandchild.id)
        .ok_or("grandchild should survive parent deletion")?;
    assert_eq!(
        grandchild_after_del.parent_project_id.as_ref(),
        Some(&p_alpha.id)
    );

    let cli_bin = std::path::Path::new(env!("CARGO_BIN_EXE_helmroomd"))
        .parent()
        .map(|p| p.join("helmroom"));
    if let Some(cli_bin) = cli_bin.filter(|p| p.is_file()) {
        let cli_create = tokio::process::Command::new(&cli_bin)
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
                "project",
                "create",
                "--name",
                "CLI Nested",
                "--parent",
                p_beta.id.as_str(),
            ])
            .output()
            .await?;
        assert!(
            cli_create.status.success(),
            "project create failed: {}",
            String::from_utf8_lossy(&cli_create.stderr)
        );
        let cli_proj: Project = serde_json::from_slice(&cli_create.stdout)?;
        assert_eq!(cli_proj.parent_project_id.as_ref(), Some(&p_beta.id));

        let cli_rename = tokio::process::Command::new(&cli_bin)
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
                "project",
                "rename",
                cli_proj.id.as_str(),
                "--name",
                "CLI Promoted",
                "--top-level",
            ])
            .output()
            .await?;
        assert!(
            cli_rename.status.success(),
            "project rename failed: {}",
            String::from_utf8_lossy(&cli_rename.stderr)
        );
        let cli_renamed: Project = serde_json::from_slice(&cli_rename.stdout)?;
        assert_eq!(cli_renamed.name, "CLI Promoted");
        assert_eq!(cli_renamed.parent_project_id, None);

        let cli_reorder = tokio::process::Command::new(&cli_bin)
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
                "project",
                "reorder",
                cli_proj.id.as_str(),
                p_beta.id.as_str(),
                p_alpha.id.as_str(),
            ])
            .output()
            .await?;
        assert!(
            cli_reorder.status.success(),
            "project reorder failed: {}",
            String::from_utf8_lossy(&cli_reorder.stderr)
        );
        let cli_reordered: ReorderProjectsResponse = serde_json::from_slice(&cli_reorder.stdout)?;
        let cli_top: Vec<&str> = cli_reordered
            .projects
            .iter()
            .filter(|p| p.parent_project_id.is_none())
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(
            cli_top,
            vec![
                cli_proj.id.as_str(),
                p_beta.id.as_str(),
                p_alpha.id.as_str()
            ]
        );
    }

    let db_path = tmp.path().join("captain.db");
    let reopened = CaptainStore::open(&db_path)?;
    let op = Principal::operator(WorkspaceId::default_workspace(), "operator");
    let persisted = reopened.list_projects(&op)?;
    assert!(persisted.iter().any(|p| p.name == "Alpha Core"));

    let _ = tx.send(true);
    Ok(())
}
