mod common;

use std::net::SocketAddr;
use std::sync::Arc;

use helmroom_core::contract::{
    AuthFlowStatusResponse, CompleteProviderAuthRequest, CreateAccountRequest,
    CreateMissionRequest, CreateProjectRequest, DetectLocalProfilesResponse, ListProjectsResponse,
    ModelsResponse, PROTOCOL_HEADER, PROTOCOL_VERSION, PlanUsageResponse, SendChatRequest,
    SendMissionMessageRequest, SpawnWorkerRequest, StartProviderAuthRequest,
    UpdateNodeProfileRequest, UpdateWorkerDefaultsRequest, WriteWorkspaceFileRequest,
};
use helmroom_core::provider::{ProviderPlan, ReasoningEffort};
use helmroom_core::types::{Mission, MissionId, Project, Worker, WorkerDefaults};
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::CaptainStore;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;

type TestServerHandle = (
    String,
    Arc<AppState>,
    watch::Sender<bool>,
    tempfile::TempDir,
);

async fn spawn_test_server(mode: RuntimeMode) -> Result<TestServerHandle, String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let store =
        Arc::new(CaptainStore::open(tmp.path().join("captain.db")).map_err(|e| e.to_string())?);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let url = format!("http://{addr}");
    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), mode, url.clone()));
    if mode == RuntimeMode::SimulatedDemo {
        supervisor
            .seed_demo_workspace()
            .map_err(|e| e.to_string())?;
    }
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
    Ok((url, state, tx, tmp))
}

#[tokio::test]
async fn three_surface_parity_and_blue_team_controls() {
    let (url, state, tx, _tmp) = spawn_test_server(RuntimeMode::SimulatedDemo)
        .await
        .expect("spawn server");
    let client = reqwest::Client::new();

    let boot = client
        .post(format!("{url}/v1/auth/bootstrap"))
        .json(&json!({ "handle": "dub", "password": "correct-horse-battery-staple" }))
        .send()
        .await
        .expect("bootstrap");
    assert_eq!(boot.status(), 200);

    let unauth = client
        .get(format!("{url}/v1/missions"))
        .send()
        .await
        .expect("unauth");
    assert_eq!(
        unauth.status(),
        401,
        "bootstrapped daemon must reject unauthenticated callers"
    );

    for _ in 0..5 {
        let bad = client
            .post(format!("{url}/v1/auth/login"))
            .json(&json!({ "handle": "dub", "password": "wrong-password-1234" }))
            .send()
            .await
            .expect("bad login");
        assert_eq!(bad.status(), 401);
    }
    let locked = client
        .post(format!("{url}/v1/auth/login"))
        .json(&json!({ "handle": "dub", "password": "correct-horse-battery-staple" }))
        .send()
        .await
        .expect("locked login");
    assert_eq!(
        locked.status(),
        429,
        "5 failed logins must trigger lockout 429"
    );
    assert!(locked.headers().get("retry-after").is_some());

    let boot_admin = client
        .post(format!("{url}/v1/auth/login"))
        .json(&json!({ "handle": "other", "password": "wrong-password-1234" }))
        .send()
        .await
        .expect("other login");
    assert_eq!(boot_admin.status(), 429, "per-IP lockout must also apply");

    let op_cookie = state
        .store
        .complete_operator_login(
            &helmroom_core::types::WorkspaceId::default_workspace(),
            "127.0.0.1",
            "dub",
            Some(
                &state
                    .store
                    .lookup_operator_hash(
                        &helmroom_core::types::WorkspaceId::default_workspace(),
                        "dub",
                    )
                    .expect("lookup")
                    .expect("exists")
                    .0,
            ),
            true,
        )
        .expect("login cookie");
    let cookie_hdr = format!("helmroom_session={op_cookie}");

    let csrf_bad = client
        .post(format!("{url}/v1/missions"))
        .header("Cookie", &cookie_hdr)
        .header("Origin", "https://evil.example")
        .json(&CreateMissionRequest {
            title: "Evil".to_string(),
            goal: "CSRF".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: None,
            captain_reasoning: None,
            captain_name: Some("Evil".to_string()),
            captain_avatar: None,
            project_id: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("csrf");
    assert_eq!(
        csrf_bad.status(),
        403,
        "cross-origin cookie mutation must be blocked"
    );

    let skew = client
        .get(format!("{url}/v1/missions"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, "99")
        .send()
        .await
        .expect("skew");
    assert_eq!(skew.status(), 400);
    let skew_body: Value = skew.json().await.expect("json");
    assert_eq!(skew_body["error"]["code"], "E_PROTOCOL_MISMATCH");

    let legacy_ok = client
        .get(format!("{url}/v1/missions"))
        .header("Cookie", &cookie_hdr)
        .header(
            helmroom_core::contract::LEGACY_PROTOCOL_HEADER,
            PROTOCOL_VERSION.to_string(),
        )
        .send()
        .await
        .expect("legacy proto header");
    assert_eq!(
        legacy_ok.status(),
        200,
        "legacy X-Captain-Protocol: 1 header must remain accepted"
    );
    assert_eq!(
        legacy_ok
            .headers()
            .get(PROTOCOL_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );

    let m_http: Mission = client
        .post(format!("{url}/v1/missions"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            title: "HTTP Mission".to_string(),
            goal: "Verify parity".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-opus-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::High),
            captain_name: Some("Nova".to_string()),
            captain_avatar: Some("nova".to_string()),
            project_id: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create http mission")
        .json()
        .await
        .expect("mission json");

    let mint_cap: Value = client
        .post(format!("{url}/v1/auth/tokens"))
        .header("Cookie", &cookie_hdr)
        .json(&json!({
            "label": "cap-parity",
            "role": "captain",
            "mission_id": m_http.id.as_str()
        }))
        .send()
        .await
        .expect("mint cap")
        .json()
        .await
        .expect("cap json");
    let cap_token = mint_cap["token"].as_str().expect("cap token").to_string();
    let cap_tid = mint_cap["token_id"].as_str().expect("cap tid").to_string();

    let w_http: Worker = client
        .post(format!("{url}/v1/workers"))
        .bearer_auth(&cap_token)
        .json(&SpawnWorkerRequest {
            mission_id: m_http.id.clone(),
            parent_worker_id: None,
            name: Some("Scout".to_string()),
            avatar: Some("scout".to_string()),
            title: "OpenRouter Pi Worker".to_string(),
            role: None,
            prompt: "Add unit test".to_string(),
            provider: Some(ProviderPlan::OpenRouter),
            model: Some("deepseek/deepseek-r1".to_string()),
            reasoning_effort: Some(ReasoningEffort::High),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn worker")
        .json()
        .await
        .expect("worker json");
    assert_eq!(w_http.depth, 1);
    assert_eq!(w_http.model, "deepseek/deepseek-r1");
    assert_eq!(w_http.reasoning_effort, ReasoningEffort::High);

    let mint_wrk: Value = client
        .post(format!("{url}/v1/auth/tokens"))
        .header("Cookie", &cookie_hdr)
        .json(&json!({
            "label": "wrk-parity",
            "role": "worker",
            "mission_id": m_http.id.as_str(),
            "worker_id": w_http.id.as_str()
        }))
        .send()
        .await
        .expect("mint wrk")
        .json()
        .await
        .expect("wrk json");
    let wrk_token = mint_wrk["token"].as_str().expect("wrk token").to_string();

    let wrk_usage: PlanUsageResponse = client
        .get(format!("{url}/v1/usage"))
        .bearer_auth(&wrk_token)
        .send()
        .await
        .expect("worker usage")
        .json()
        .await
        .expect("usage json");
    assert_eq!(
        wrk_usage.plans.len(),
        7,
        "workers must see usage across all 7 provider plans"
    );

    let spoof_parent = client
        .post(format!("{url}/v1/workers"))
        .bearer_auth(&wrk_token)
        .json(&SpawnWorkerRequest {
            mission_id: m_http.id.clone(),
            parent_worker_id: None,
            name: Some("Spoof".to_string()),
            avatar: None,
            title: "Spoof".to_string(),
            role: None,
            prompt: "Try spoofing Captain parent".to_string(),
            provider: Some(ProviderPlan::Codex),
            model: None,
            reasoning_effort: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spoof parent");
    assert_eq!(
        spoof_parent.status(),
        403,
        "worker token must not spoof Captain as parent"
    );

    let w_child: Worker = client
        .post(format!("{url}/v1/workers"))
        .bearer_auth(&wrk_token)
        .json(&SpawnWorkerRequest {
            mission_id: m_http.id.clone(),
            parent_worker_id: Some(w_http.id.clone()),
            name: Some("Cipher".to_string()),
            avatar: Some("cipher".to_string()),
            title: "Nested sub-worker".to_string(),
            role: None,
            prompt: "Work on nested subtask".to_string(),
            provider: Some(ProviderPlan::Codex),
            model: Some("gpt-5.4".to_string()),
            reasoning_effort: Some(ReasoningEffort::Xhigh),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn nested child")
        .json()
        .await
        .expect("child json");
    assert_eq!(w_child.depth, 2);
    assert_eq!(w_child.parent_worker_id, Some(w_http.id.clone()));
    assert_eq!(w_child.reasoning_effort, ReasoningEffort::Xhigh);

    let locked_defaults: WorkerDefaults = client
        .put(format!("{url}/v1/settings/worker-defaults"))
        .header("Cookie", &cookie_hdr)
        .json(&UpdateWorkerDefaultsRequest {
            default_provider: ProviderPlan::Gemini,
            default_model: "gemini-2.5-flash".to_string(),
            default_reasoning: ReasoningEffort::Low,
            allow_agent_override: false,
            max_concurrent_workers: None,
        })
        .send()
        .await
        .expect("set defaults")
        .json()
        .await
        .expect("defaults json");
    assert!(!locked_defaults.allow_agent_override);

    let w_enforced: Worker = client
        .post(format!("{url}/v1/workers"))
        .bearer_auth(&wrk_token)
        .json(&SpawnWorkerRequest {
            mission_id: m_http.id.clone(),
            parent_worker_id: Some(w_http.id.clone()),
            name: Some("Enforced".to_string()),
            avatar: None,
            title: "Default enforced child".to_string(),
            role: None,
            prompt: "Check policy enforcement".to_string(),
            provider: Some(ProviderPlan::Claude),
            model: Some("claude-opus-4-6".to_string()),
            reasoning_effort: Some(ReasoningEffort::Max),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("spawn enforced child")
        .json()
        .await
        .expect("enforced json");
    assert_eq!(
        w_enforced.provider,
        ProviderPlan::Gemini,
        "when allow_agent_override is false, daemon must enforce default provider"
    );
    assert_eq!(w_enforced.model, "gemini-2.5-flash");
    assert_eq!(w_enforced.reasoning_effort, ReasoningEffort::Low);

    let updated_mission: Mission = client
        .patch(format!("{url}/v1/missions/{}/profile", m_http.id.as_str()))
        .header("Cookie", &cookie_hdr)
        .json(&UpdateNodeProfileRequest {
            provider: ProviderPlan::Codex,
            model: "gpt-5.4".to_string(),
            reasoning_effort: ReasoningEffort::Medium,
            account_id: None,
        })
        .send()
        .await
        .expect("patch mission profile")
        .json()
        .await
        .expect("mission profile json");
    assert_eq!(updated_mission.captain_provider, ProviderPlan::Codex);
    assert_eq!(updated_mission.captain_model, "gpt-5.4");

    let updated_worker: Worker = client
        .patch(format!("{url}/v1/workers/{}/profile", w_child.id.as_str()))
        .header("Cookie", &cookie_hdr)
        .json(&UpdateNodeProfileRequest {
            provider: ProviderPlan::Claude,
            model: "claude-sonnet-4-6".to_string(),
            reasoning_effort: ReasoningEffort::High,
            account_id: None,
        })
        .send()
        .await
        .expect("patch worker profile")
        .json()
        .await
        .expect("worker profile json");
    assert_eq!(updated_worker.provider, ProviderPlan::Claude);
    assert_eq!(updated_worker.model, "claude-sonnet-4-6");
    assert_eq!(updated_worker.reasoning_effort, ReasoningEffort::High);

    let deep_chat_blocked = client
        .post(format!("{url}/v1/chat"))
        .header("Cookie", &cookie_hdr)
        .json(&SendChatRequest {
            mission_id: m_http.id.clone(),
            target_worker_id: None,
            from_worker_id: Some(w_child.id.clone()),
            from_mission_id: Some(m_http.id.clone()),
            body: "Depth 2 trying to message Captain directly".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("deep chat");
    assert_eq!(
        deep_chat_blocked.status(),
        403,
        "grandchild worker must not bypass parent to message Captain"
    );

    let parent_child_chat = client
        .post(format!("{url}/v1/chat"))
        .header("Cookie", &cookie_hdr)
        .json(&SendChatRequest {
            mission_id: m_http.id.clone(),
            target_worker_id: Some(w_http.id.clone()),
            from_worker_id: Some(w_child.id.clone()),
            from_mission_id: Some(m_http.id.clone()),
            body: "Depth 2 updating direct parent".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("parent child chat");
    assert_eq!(parent_child_chat.status(), 200);

    let ws_write = client
        .put(format!(
            "{url}/v1/missions/{}/workspace/file",
            m_http.id.as_str()
        ))
        .bearer_auth(&wrk_token)
        .json(&WriteWorkspaceFileRequest {
            path: "notes/handoff.md".to_string(),
            content: "# Shared Handoff\nReady for review.".to_string(),
        })
        .send()
        .await
        .expect("ws write");
    assert_eq!(ws_write.status(), 200);

    let ws_escape = client
        .put(format!(
            "{url}/v1/missions/{}/workspace/file",
            m_http.id.as_str()
        ))
        .bearer_auth(&wrk_token)
        .json(&WriteWorkspaceFileRequest {
            path: "../escape.txt".to_string(),
            content: "nope".to_string(),
        })
        .send()
        .await
        .expect("ws escape");
    assert_eq!(ws_escape.status(), 400);

    let rogue_merge = client
        .post(format!("{url}/v1/workers/{}/merge", w_http.id.as_str()))
        .bearer_auth(&cap_token)
        .send()
        .await
        .expect("rogue merge");
    assert_eq!(
        rogue_merge.status(),
        403,
        "captain token must never merge branches"
    );

    let init_mcp = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&cap_token)
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }))
        .send()
        .await
        .expect("mcp init");
    assert_eq!(init_mcp.status(), 200);
    let sid = init_mcp
        .headers()
        .get("Mcp-Session-Id")
        .expect("session header")
        .to_str()
        .expect("str")
        .to_string();
    let init_mcp_body: Value = init_mcp.json().await.expect("mcp init json");
    assert_eq!(
        init_mcp_body["result"]["serverInfo"]["name"], "helmroom",
        "MCP serverInfo.name must be helmroom"
    );

    let hijack = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&wrk_token)
        .header("Mcp-Session-Id", &sid)
        .json(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }))
        .send()
        .await
        .expect("hijack");
    assert_eq!(
        hijack.status(),
        403,
        "token B must not hijack token A's Mcp-Session-Id"
    );

    let fb_mcp: Value = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&cap_token)
        .header("Mcp-Session-Id", &sid)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "send_feedback", "arguments": { "summary": "test" } }
        }))
        .send()
        .await
        .expect("mcp feedback")
        .json()
        .await
        .expect("fb json");
    assert_eq!(fb_mcp["result"]["isError"], true);
    assert_eq!(
        fb_mcp["result"]["structuredContent"]["error"]["code"],
        "E_FEEDBACK_DISABLED"
    );

    let mcp_list: Value = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&cap_token)
        .header("Mcp-Session-Id", &sid)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "worker_list", "arguments": { "mission_id": m_http.id.as_str() } }
        }))
        .send()
        .await
        .expect("mcp worker_list")
        .json()
        .await
        .expect("json");
    assert_eq!(mcp_list["result"]["isError"], false);
    assert_eq!(
        mcp_list["result"]["structuredContent"]["workers"]
            .as_array()
            .expect("arr")
            .len(),
        3
    );

    let mcp_usage: Value = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&cap_token)
        .header("Mcp-Session-Id", &sid)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "plan_usage", "arguments": {} }
        }))
        .send()
        .await
        .expect("mcp plan_usage")
        .json()
        .await
        .expect("mcp usage json");
    assert_eq!(mcp_usage["result"]["isError"], false);
    assert_eq!(
        mcp_usage["result"]["structuredContent"]["plans"]
            .as_array()
            .expect("plans arr")
            .len(),
        7
    );

    let m2: Mission = client
        .post(format!("{url}/v1/missions"))
        .header("Cookie", &cookie_hdr)
        .json(&CreateMissionRequest {
            title: "Target Captain".to_string(),
            goal: "Receive cross-captain ping".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::OpenCodeGo,
            captain_model: None,
            captain_reasoning: None,
            captain_name: Some("Atlas".to_string()),
            captain_avatar: Some("atlas".to_string()),
            project_id: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("m2")
        .json()
        .await
        .expect("m2 json");

    let msg_ok = client
        .post(format!("{url}/v1/missions/{}/messages", m2.id.as_str()))
        .bearer_auth(&cap_token)
        .json(&SendMissionMessageRequest {
            body: "Sync schema before merge".to_string(),
            from_mission_id: Some(m_http.id.clone()),
            correlation_id: Some("corr-parity".to_string()),
            hop_depth: Some(0),
        })
        .send()
        .await
        .expect("msg ok");
    assert_eq!(msg_ok.status(), 200);

    let msg_loop = client
        .post(format!("{url}/v1/missions/{}/messages", m_http.id.as_str()))
        .header("Cookie", &cookie_hdr)
        .json(&SendMissionMessageRequest {
            body: "Cycle back".to_string(),
            from_mission_id: Some(MissionId::parse(m2.id.as_str()).expect("mid")),
            correlation_id: Some("corr-parity".to_string()),
            hop_depth: Some(1),
        })
        .send()
        .await
        .expect("msg loop");
    assert_eq!(msg_loop.status(), 409);

    let op = helmroom_core::auth::Principal::operator(
        helmroom_core::types::WorkspaceId::default_workspace(),
        "dub",
    );
    state
        .store
        .transition_worker(
            &op,
            &w_http.id,
            helmroom_core::state::WorkerTransition::FinishWork,
            Some("ready"),
        )
        .expect("finish work");

    let human_merge = client
        .post(format!("{url}/v1/workers/{}/merge", w_http.id.as_str()))
        .header("Cookie", &cookie_hdr)
        .send()
        .await
        .expect("human merge");
    assert_eq!(human_merge.status(), 200);

    let cli_bin = std::env::current_exe()
        .expect("exe")
        .parent()
        .expect("deps")
        .parent()
        .expect("debug")
        .join("helmroom");
    if cli_bin.is_file() {
        let cli_out = common::cli_command(&cli_bin)
            .args([
                "--url",
                &url,
                "--json",
                "worker",
                "list",
                "--mission",
                m_http.id.as_str(),
            ])
            .env("HELMROOM_TOKEN", &cap_token)
            .output()
            .expect("run helmroom cli");
        assert!(
            cli_out.status.success(),
            "helmroom CLI must succeed with same token"
        );
        let parsed: Value = serde_json::from_slice(&cli_out.stdout).expect("cli json");
        assert_eq!(parsed["workers"][0]["state"], "merged");

        let fb_cli = common::cli_command(&cli_bin)
            .args(["--json", "feedback", "send", "sample issue"])
            .env("XDG_CONFIG_HOME", _tmp.path())
            .output()
            .expect("feedback cli");
        assert_eq!(
            fb_cli.status.code(),
            Some(3),
            "feedback must default OFF and exit 3"
        );
        let err_json: Value = serde_json::from_slice(&fb_cli.stderr).expect("stderr json");
        assert_eq!(err_json["error"]["code"], "E_FEEDBACK_DISABLED");
    }

    let revoke = client
        .post(format!("{url}/v1/auth/tokens/{cap_tid}/revoke"))
        .header("Cookie", &cookie_hdr)
        .send()
        .await
        .expect("revoke");
    assert_eq!(revoke.status(), 200);

    let after_revoke = client
        .get(format!("{url}/v1/missions"))
        .bearer_auth(&cap_token)
        .send()
        .await
        .expect("after revoke");
    assert_eq!(after_revoke.status(), 401);

    let mut handles = Vec::new();
    for _ in 0..24 {
        let c = client.clone();
        let u = format!("{url}/v1/providers");
        let h = cookie_hdr.clone();
        handles.push(tokio::spawn(async move {
            c.get(&u)
                .header("Cookie", h)
                .send()
                .await
                .expect("soak")
                .status()
        }));
    }
    for h in handles {
        assert_eq!(h.await.expect("join"), 200);
    }

    let proj: Project = client
        .post(format!("{url}/v1/projects"))
        .header("Cookie", &cookie_hdr)
        .json(&CreateProjectRequest {
            name: "alpha-project".to_string(),
            description: "Multi-captain workspace".to_string(),
            workspace_dir: String::new(),

            parent_project_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create project")
        .json()
        .await
        .expect("project json");
    assert_eq!(proj.slug, "alpha-project");

    let proj_list: ListProjectsResponse = client
        .get(format!("{url}/v1/projects"))
        .header("Cookie", &cookie_hdr)
        .send()
        .await
        .expect("list projects")
        .json()
        .await
        .expect("projects json");
    assert!(proj_list.projects.iter().any(|p| p.id == proj.id));

    let simple_captain: Mission = client
        .post(format!("{url}/v1/missions"))
        .header("Cookie", &cookie_hdr)
        .json(&json!({
            "captain_name": "Kestrel",
            "captain_provider": "claude",
            "project_id": proj.id.as_str()
        }))
        .send()
        .await
        .expect("simple captain")
        .json()
        .await
        .expect("simple captain json");
    assert_eq!(simple_captain.captain_name, "Kestrel");
    assert_eq!(simple_captain.title, "Kestrel");
    assert_eq!(simple_captain.project_id, Some(proj.id.clone()));

    let added_or_raw = client
        .post(format!("{url}/v1/accounts"))
        .header("Cookie", &cookie_hdr)
        .json(&CreateAccountRequest {
            provider: ProviderPlan::OpenRouter,
            label: "team-key".to_string(),
            auth_method: "api_key".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
            config_dir: String::new(),
            env_var_name: "OPENROUTER_API_KEY".to_string(),
            secret_value: "sk-or-v1-supersecret-never-leak".to_string(),
            is_default: false,
        })
        .send()
        .await
        .expect("add account")
        .text()
        .await
        .expect("account text");
    assert!(
        !added_or_raw.contains("sk-or-v1-supersecret-never-leak"),
        "secret_value must never be echoed back over HTTP"
    );
    let added_or_val: Value = serde_json::from_str(&added_or_raw).expect("account json");
    assert_eq!(added_or_val["has_secret"], true);
    assert_eq!(added_or_val["auth_method"], "api_key");

    let added_claude_raw = client
        .post(format!("{url}/v1/accounts"))
        .header("Cookie", &cookie_hdr)
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "Claude Max #4".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
            config_dir: String::new(),
            env_var_name: String::new(),
            secret_value: "sk-ant-oat01-secret-token-never-echo".to_string(),
            is_default: false,
        })
        .send()
        .await
        .expect("add claude setup token")
        .text()
        .await
        .expect("claude text");
    assert!(
        !added_claude_raw.contains("sk-ant-oat01-secret-token-never-echo"),
        "claude setup token must remain write-only"
    );
    let added_claude_val: Value = serde_json::from_str(&added_claude_raw).expect("claude json");
    assert_eq!(added_claude_val["has_secret"], true);
    assert_eq!(added_claude_val["auth_method"], "setup_token");
    assert_eq!(added_claude_val["env_var_name"], "CLAUDE_CODE_OAUTH_TOKEN");

    let added_go_raw = client
        .post(format!("{url}/v1/accounts"))
        .header("Cookie", &cookie_hdr)
        .json(&CreateAccountRequest {
            provider: ProviderPlan::OpenCodeGo,
            label: "Studio Go".to_string(),
            auth_method: "workspace_key".to_string(),
            workspace_ref: "https://opencode.ai/workspace/wrk_01J9XK4M/go".to_string(),
            cli_command: String::new(),
            config_dir: String::new(),
            env_var_name: String::new(),
            secret_value: "oc_sk_secret_workspace_key".to_string(),
            is_default: false,
        })
        .send()
        .await
        .expect("add opencode go")
        .text()
        .await
        .expect("opencode go text");
    assert!(!added_go_raw.contains("oc_sk_secret_workspace_key"));
    let added_go_val: Value = serde_json::from_str(&added_go_raw).expect("opencode go json");
    assert_eq!(added_go_val["workspace_ref"], "wrk_01J9XK4M");
    assert_eq!(added_go_val["auth_method"], "workspace_key");
    assert_eq!(added_go_val["env_var_name"], "OPENCODE_API_KEY");

    let rejected_claude_flow = client
        .post(format!("{url}/v1/accounts/auth/start"))
        .header("Cookie", &cookie_hdr)
        .json(&StartProviderAuthRequest {
            provider: ProviderPlan::Claude,
            method: "browser_oauth".to_string(),
            label: "Bad Claude Flow".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
        })
        .send()
        .await
        .expect("reject claude browser_oauth");
    assert_eq!(rejected_claude_flow.status(), 400);

    let rejected_codex_browser = client
        .post(format!("{url}/v1/accounts/auth/start"))
        .header("Cookie", &cookie_hdr)
        .json(&StartProviderAuthRequest {
            provider: ProviderPlan::Codex,
            method: "browser_oauth".to_string(),
            label: "Bad Codex Flow".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
        })
        .send()
        .await
        .expect("reject codex browser_oauth");
    assert_eq!(rejected_codex_browser.status(), 400);

    let codex_flow: AuthFlowStatusResponse = client
        .post(format!("{url}/v1/accounts/auth/start"))
        .header("Cookie", &cookie_hdr)
        .json(&StartProviderAuthRequest {
            provider: ProviderPlan::Codex,
            method: "device_oauth".to_string(),
            label: "Codex Lab".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
        })
        .send()
        .await
        .expect("start codex device auth")
        .json()
        .await
        .expect("codex flow json");
    assert_eq!(codex_flow.state, "waiting");
    assert_eq!(codex_flow.device_code.as_deref(), Some("WDJB-MJHT"));
    assert_eq!(
        codex_flow.verification_url.as_deref(),
        Some("https://auth.openai.com/codex/device")
    );

    let polled_flow: AuthFlowStatusResponse = client
        .get(format!("{url}/v1/accounts/auth/{}", codex_flow.flow_id))
        .header("Cookie", &cookie_hdr)
        .send()
        .await
        .expect("poll codex flow")
        .json()
        .await
        .expect("polled json");
    assert_eq!(polled_flow.flow_id, codex_flow.flow_id);

    let done_flow: AuthFlowStatusResponse = client
        .post(format!(
            "{url}/v1/accounts/auth/{}/complete",
            codex_flow.flow_id
        ))
        .header("Cookie", &cookie_hdr)
        .json(&CompleteProviderAuthRequest {
            token_or_url: String::new(),
            label: "Codex Lab".to_string(),
        })
        .send()
        .await
        .expect("complete codex flow")
        .json()
        .await
        .expect("done flow json");
    assert_eq!(done_flow.state, "completed");
    let created_codex = done_flow.account.expect("created codex account");
    assert_eq!(created_codex.label, "Codex Lab");
    assert_eq!(created_codex.auth_method, "device_oauth");

    let gemini_flow: AuthFlowStatusResponse = client
        .post(format!("{url}/v1/accounts/auth/start"))
        .header("Cookie", &cookie_hdr)
        .json(&StartProviderAuthRequest {
            provider: ProviderPlan::Gemini,
            method: "browser_oauth".to_string(),
            label: "Gemini Demo".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
        })
        .send()
        .await
        .expect("start gemini oauth")
        .json()
        .await
        .expect("gemini flow json");
    let gemini_url = gemini_flow.verification_url.expect("gemini oauth url");
    assert!(gemini_url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
    assert!(gemini_url.contains("code_challenge_method=S256"));
    assert!(gemini_url.contains("oauth%2Fgemini%2Fcallback"));

    let gemini_cb = client
        .get(format!(
            "{url}/v1/accounts/oauth/gemini/callback?state={}&code=demo-code",
            gemini_flow.flow_id
        ))
        .send()
        .await
        .expect("gemini oauth callback");
    assert_eq!(gemini_cb.status(), 200);
    let gemini_cb_html = gemini_cb.text().await.expect("gemini cb html");
    assert!(gemini_cb_html.contains("Connected Gemini"));

    let gemini_manual: AuthFlowStatusResponse = client
        .post(format!("{url}/v1/accounts/auth/start"))
        .header("Cookie", &cookie_hdr)
        .json(&StartProviderAuthRequest {
            provider: ProviderPlan::Gemini,
            method: "headless_oauth".to_string(),
            label: "Gemini Manual".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
        })
        .send()
        .await
        .expect("start gemini manual")
        .json()
        .await
        .expect("gemini manual json");
    let manual_url = gemini_manual.verification_url.expect("manual url");
    assert!(manual_url.contains("codeassist.google.com%2Fauthcode"));

    let cancel_resp = client
        .delete(format!("{url}/v1/accounts/auth/{}", gemini_manual.flow_id))
        .header("Cookie", &cookie_hdr)
        .send()
        .await
        .expect("cancel flow");
    assert_eq!(cancel_resp.status(), 200);
    let cancelled_poll = client
        .get(format!("{url}/v1/accounts/auth/{}", gemini_manual.flow_id))
        .header("Cookie", &cookie_hdr)
        .send()
        .await
        .expect("poll cancelled flow");
    assert_eq!(cancelled_poll.status(), 404);

    let grok_oauth: AuthFlowStatusResponse = client
        .post(format!("{url}/v1/accounts/auth/start"))
        .header("Cookie", &cookie_hdr)
        .json(&StartProviderAuthRequest {
            provider: ProviderPlan::Grok,
            method: "browser_oauth".to_string(),
            label: "Grok OAuth Demo".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
        })
        .send()
        .await
        .expect("start grok oauth")
        .json()
        .await
        .expect("grok oauth json");
    assert_eq!(grok_oauth.provider, ProviderPlan::Grok);
    assert_eq!(grok_oauth.state, "waiting");
    assert!(grok_oauth.verification_url.is_some());

    let grok_done: AuthFlowStatusResponse = client
        .post(format!(
            "{url}/v1/accounts/auth/{}/complete",
            grok_oauth.flow_id
        ))
        .header("Cookie", &cookie_hdr)
        .json(&CompleteProviderAuthRequest {
            token_or_url: String::new(),
            label: "Grok OAuth Demo".to_string(),
        })
        .send()
        .await
        .expect("complete grok oauth")
        .json()
        .await
        .expect("grok done json");
    assert_eq!(grok_done.state, "completed");
    assert_eq!(
        grok_done.account.expect("grok account").provider,
        ProviderPlan::Grok
    );

    let grok_device: AuthFlowStatusResponse = client
        .post(format!("{url}/v1/accounts/auth/start"))
        .header("Cookie", &cookie_hdr)
        .json(&StartProviderAuthRequest {
            provider: ProviderPlan::Grok,
            method: "device_oauth".to_string(),
            label: "Grok Device Demo".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
        })
        .send()
        .await
        .expect("start grok device")
        .json()
        .await
        .expect("grok device json");
    assert_eq!(grok_device.provider, ProviderPlan::Grok);
    assert!(grok_device.device_code.is_some());

    let rejected_or_pkce = client
        .post(format!("{url}/v1/accounts/auth/start"))
        .header("Cookie", &cookie_hdr)
        .json(&StartProviderAuthRequest {
            provider: ProviderPlan::OpenRouter,
            method: "oauth_pkce".to_string(),
            label: "OR PKCE".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
        })
        .send()
        .await
        .expect("reject openrouter pkce");
    assert_eq!(rejected_or_pkce.status(), 400);

    let rejected_local_import = client
        .post(format!("{url}/v1/accounts"))
        .header("Cookie", &cookie_hdr)
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "Local Rejected".to_string(),
            auth_method: "local".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
            config_dir: "~/.claude".to_string(),
            env_var_name: String::new(),
            secret_value: String::new(),
            is_default: false,
        })
        .send()
        .await
        .expect("reject local profile");
    assert_eq!(rejected_local_import.status(), 400);

    let detected: DetectLocalProfilesResponse = client
        .get(format!("{url}/v1/accounts/detect"))
        .header("Cookie", &cookie_hdr)
        .send()
        .await
        .expect("detect local profiles")
        .json()
        .await
        .expect("detect json");
    assert!(detected.candidates.is_empty());

    let pooled_usage: PlanUsageResponse = client
        .get(format!("{url}/v1/usage"))
        .header("Cookie", &cookie_hdr)
        .send()
        .await
        .expect("pooled usage")
        .json()
        .await
        .expect("pooled usage json");
    let claude_plan = pooled_usage
        .plans
        .iter()
        .find(|p| p.plan == ProviderPlan::Claude)
        .expect("claude plan");
    assert!(
        claude_plan.account_count >= 3,
        "demo seeds 3 pooled claude seats"
    );

    let models_resp: ModelsResponse = client
        .get(format!("{url}/v1/models"))
        .header("Cookie", &cookie_hdr)
        .send()
        .await
        .expect("models")
        .json()
        .await
        .expect("models json");
    assert!(!models_resp.models.is_empty());

    let _ = tx.send(true);
}

#[tokio::test]
async fn live_mode_blocks_unconnected_models_and_chat_until_plan_connected() {
    let (url, _state, tx, _tmp) = spawn_test_server(RuntimeMode::Live)
        .await
        .expect("spawn live server");
    let client = reqwest::Client::new();

    let usage: PlanUsageResponse = client
        .get(format!("{url}/v1/usage"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("live usage")
        .json()
        .await
        .expect("live usage json");
    assert!(
        usage.plans.iter().all(|p| p.account_count == 0),
        "fresh live workspace must not fake connected provider accounts"
    );

    let empty_models: ModelsResponse = client
        .get(format!("{url}/v1/models"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("live models empty")
        .json()
        .await
        .expect("empty models json");
    assert!(
        empty_models.models.is_empty(),
        "live workspace with zero connected plans must return zero models"
    );

    let captain: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            account_id: None,
            captain_name: Some("Nova".to_string()),
            captain_avatar: Some("nova".to_string()),
            title: String::new(),
            goal: String::new(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: None,
            captain_reasoning: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create live captain")
        .json()
        .await
        .expect("live captain json");

    let rejected_chat = client
        .post(format!("{url}/v1/chat"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: captain.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "Hey".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("send chat without connected plan");
    assert_eq!(rejected_chat.status(), 422);
    let err_json: Value = rejected_chat.json().await.expect("err json");
    assert_eq!(err_json["error"]["code"], "E_PROVIDER_UNAVAILABLE");
    assert!(
        err_json["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("No Claude plan is connected")
    );

    let rejected_gemini_key = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Gemini,
            label: "Bad Key".to_string(),
            auth_method: "api_key".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
            config_dir: String::new(),
            env_var_name: "GEMINI_API_KEY".to_string(),
            secret_value: "AIzaFakeKey123".to_string(),
            is_default: false,
        })
        .send()
        .await
        .expect("reject gemini api key");
    assert_eq!(rejected_gemini_key.status(), 400);

    let rejected_claude_api_key = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::Claude,
            label: "Bad Claude Key".to_string(),
            auth_method: "setup_token".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
            config_dir: String::new(),
            env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            secret_value: "sk-ant-api03-rejected".to_string(),
            is_default: false,
        })
        .send()
        .await
        .expect("reject claude api key");
    assert_eq!(rejected_claude_api_key.status(), 400);

    let added_or: Value = client
        .post(format!("{url}/v1/accounts"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateAccountRequest {
            provider: ProviderPlan::OpenRouter,
            label: "Personal".to_string(),
            auth_method: "api_key".to_string(),
            workspace_ref: String::new(),
            cli_command: String::new(),
            config_dir: String::new(),
            env_var_name: "OPENROUTER_API_KEY".to_string(),
            secret_value: "sk-or-v1-test-live-key".to_string(),
            is_default: true,
        })
        .send()
        .await
        .expect("connect openrouter")
        .json()
        .await
        .expect("openrouter json");
    let acc_id = added_or["id"].as_str().expect("account id").to_string();

    let connected_models: ModelsResponse = client
        .get(format!("{url}/v1/models?refresh=true"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("connected models")
        .json()
        .await
        .expect("connected models json");
    assert!(!connected_models.models.is_empty());
    assert!(
        connected_models
            .models
            .iter()
            .all(|m| m.provider == ProviderPlan::OpenRouter),
        "only connected OpenRouter models may be returned"
    );

    let del_resp = client
        .delete(format!("{url}/v1/accounts/{acc_id}"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("delete openrouter");
    assert_eq!(del_resp.status(), 200);

    let cleared_models: ModelsResponse = client
        .get(format!("{url}/v1/models"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("cleared models")
        .json()
        .await
        .expect("cleared models json");
    assert!(
        cleared_models.models.is_empty(),
        "removing the last connected plan must clear available models"
    );

    let _ = tx.send(true);
}

#[tokio::test]
async fn large_workspace_html_and_media_preview_limits() {
    let (url, state, tx, _tmp) = spawn_test_server(RuntimeMode::SimulatedDemo)
        .await
        .expect("spawn server");
    let client = reqwest::Client::new();

    let mission_resp: Mission = client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            project_id: None,
            captain_name: Some("Exhibits".to_string()),
            captain_avatar: None,
            title: "Large HTML QA".to_string(),
            goal: "Verify large HTML and media workspace previews".to_string(),
            repo_path: String::new(),
            target_branch: Some("main".to_string()),
            captain_provider: ProviderPlan::Claude,
            captain_model: None,
            captain_reasoning: Some(ReasoningEffort::Medium),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("create mission")
        .json()
        .await
        .expect("mission json");
    let mid = mission_resp.id;
    let shared_dir = state.store.shared_workspace_dir(&mid);
    std::fs::create_dir_all(&shared_dir).expect("create shared dir");

    let mut medium_html = String::from("<!doctype html><html><body>");
    medium_html.push_str(&"A".repeat(2_200_000));
    medium_html.push_str("</body></html>");
    std::fs::write(shared_dir.join("AgentOSS.html"), &medium_html).expect("write AgentOSS.html");

    let file_resp = client
        .get(format!(
            "{url}/v1/missions/{}/workspace/file?path=AgentOSS.html",
            mid.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("read AgentOSS.html");
    assert_eq!(file_resp.status(), 200);
    let file_json: Value = file_resp.json().await.expect("AgentOSS.html json");
    assert_eq!(file_json["is_binary"], false);
    assert_eq!(file_json["content_truncated"], false);
    assert_eq!(
        file_json["content"].as_str().expect("content").len(),
        medium_html.len()
    );

    let preview_resp = client
        .get(format!(
            "{url}/v1/missions/{}/workspace/preview?path=AgentOSS.html",
            mid.as_str()
        ))
        .send()
        .await
        .expect("preview AgentOSS.html");
    assert_eq!(preview_resp.status(), 200);
    assert_eq!(
        preview_resp.text().await.expect("preview body").len(),
        medium_html.len()
    );

    let mut huge_html = String::with_capacity(5_200_000);
    huge_html.push_str("<!doctype html><html><body>");
    let pad_to_cut = (256 * 1024) - huge_html.len() - 2;
    huge_html.push_str(&"x".repeat(pad_to_cut));
    // why: place a 4-byte UTF-8 sequence across the 256 KB truncation boundary to prove prefix slicing stays valid UTF-8
    huge_html.push('🚀');
    huge_html.push_str(&"y".repeat(5_000_000));
    huge_html.push_str("</body></html>");
    std::fs::write(shared_dir.join("HugeExhibit.html"), &huge_html)
        .expect("write HugeExhibit.html");

    let huge_meta_resp = client
        .get(format!(
            "{url}/v1/missions/{}/workspace/file?path=HugeExhibit.html",
            mid.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("read HugeExhibit.html");
    assert_eq!(huge_meta_resp.status(), 200);
    let huge_json: Value = huge_meta_resp.json().await.expect("HugeExhibit.html json");
    assert_eq!(huge_json["is_binary"], false);
    assert_eq!(huge_json["content_truncated"], true);
    assert_eq!(
        huge_json["size_bytes"].as_u64(),
        Some(u64::try_from(huge_html.len()).expect("len"))
    );
    assert!(
        huge_json["content"].as_str().expect("prefix").len() <= 256 * 1024,
        "truncated prefix must stay bounded"
    );

    let huge_preview = client
        .get(format!(
            "{url}/v1/missions/{}/workspace/preview?path=HugeExhibit.html",
            mid.as_str()
        ))
        .send()
        .await
        .expect("preview HugeExhibit.html");
    assert_eq!(huge_preview.status(), 200);
    assert_eq!(
        huge_preview.text().await.expect("huge preview body").len(),
        huge_html.len()
    );

    let mp4_path = shared_dir.join("AgentOSS-films.mp4");
    let mp4_file = std::fs::File::create(&mp4_path).expect("create mp4");
    mp4_file
        .set_len(20 * 1024 * 1024)
        .expect("set 20 MB sparse length");

    let mp4_resp = client
        .get(format!(
            "{url}/v1/missions/{}/workspace/file?path=AgentOSS-films.mp4",
            mid.as_str()
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("read mp4 meta");
    assert_eq!(mp4_resp.status(), 200);
    let mp4_json: Value = mp4_resp.json().await.expect("mp4 json");
    assert_eq!(mp4_json["is_binary"], true);
    assert_eq!(mp4_json["content_truncated"], false);
    assert_eq!(mp4_json["size_bytes"].as_u64(), Some(20 * 1024 * 1024));

    let _ = tx.send(true);
}

#[tokio::test]
async fn pins_http_mcp_auth_source_message_sse_audit_and_context_injection() {
    use helmroom_core::pins::{
        AGENT_CONTEXT_PINS_MAX_BYTES, CreatePinRequest, DeletePinResponse, ListPinsResponse,
        PinItem, PinScope, UpdatePinRequest,
    };

    let (url, state, tx, _tmp) = spawn_test_server(RuntimeMode::SimulatedDemo)
        .await
        .expect("spawn server");
    let client = reqwest::Client::new();

    let boot = client
        .post(format!("{url}/v1/auth/bootstrap"))
        .json(&json!({ "handle": "dub", "password": "correct-horse-battery-staple" }))
        .send()
        .await
        .expect("bootstrap");
    assert_eq!(boot.status(), 200);

    let ws = helmroom_core::types::WorkspaceId::default_workspace();
    let op_cookie = state
        .store
        .complete_operator_login(
            &ws,
            "127.0.0.1",
            "dub",
            Some(
                &state
                    .store
                    .lookup_operator_hash(&ws, "dub")
                    .expect("lookup")
                    .expect("exists")
                    .0,
            ),
            true,
        )
        .expect("login cookie");
    let cookie_hdr = format!("helmroom_session={op_cookie}");

    let proj_a: Project = client
        .post(format!("{url}/v1/projects"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateProjectRequest {
            name: "Project A".to_string(),
            description: "Alpha".to_string(),
            workspace_dir: String::new(),

            parent_project_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("proj a")
        .json()
        .await
        .expect("proj a json");

    let proj_b: Project = client
        .post(format!("{url}/v1/projects"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateProjectRequest {
            name: "Project B".to_string(),
            description: "Beta".to_string(),
            workspace_dir: String::new(),

            parent_project_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("proj b")
        .json()
        .await
        .expect("proj b json");

    let mission_a: Mission = client
        .post(format!("{url}/v1/missions"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            title: "Mission A".to_string(),
            goal: "Pins A".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            captain_name: Some("AlphaCap".to_string()),
            captain_avatar: Some("nova".to_string()),
            project_id: Some(proj_a.id.clone()),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("mission a")
        .json()
        .await
        .expect("mission a json");

    let mission_b: Mission = client
        .post(format!("{url}/v1/missions"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            title: "Mission B".to_string(),
            goal: "Pins B".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            captain_name: Some("BetaCap".to_string()),
            captain_avatar: Some("atlas".to_string()),
            project_id: Some(proj_b.id.clone()),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("mission b")
        .json()
        .await
        .expect("mission b json");

    let worker_a1: Worker = client
        .post(format!("{url}/v1/workers"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: mission_a.id.clone(),
            parent_worker_id: None,
            name: Some("WorkerA1".to_string()),
            avatar: Some("scout".to_string()),
            title: "Task A1".to_string(),
            role: None,
            prompt: "Do A1".to_string(),
            provider: Some(ProviderPlan::Codex),
            model: Some("gpt-5.4".to_string()),
            reasoning_effort: Some(ReasoningEffort::Medium),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("worker a1")
        .json()
        .await
        .expect("worker a1 json");

    let worker_a2: Worker = client
        .post(format!("{url}/v1/workers"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SpawnWorkerRequest {
            mission_id: mission_a.id.clone(),
            parent_worker_id: None,
            name: Some("WorkerA2".to_string()),
            avatar: Some("orb".to_string()),
            title: "Task A2".to_string(),
            role: None,
            prompt: "Do A2".to_string(),
            provider: Some(ProviderPlan::Codex),
            model: Some("gpt-5.4".to_string()),
            reasoning_effort: Some(ReasoningEffort::Medium),
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .expect("worker a2")
        .json()
        .await
        .expect("worker a2 json");

    let mut sse_rx = state.supervisor.subscribe_events();

    let pin_global: PinItem = client
        .post(format!("{url}/v1/pins"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreatePinRequest {
            scope: PinScope::Global,
            title: "Global Standard".to_string(),
            body: Some(
                "Always run cargo clippy --workspace --all-targets -- -D warnings".to_string(),
            ),
            tags: vec!["Rust".to_string(), "ci".to_string()],
            include_in_agent_context: true,
            ..Default::default()
        })
        .send()
        .await
        .expect("create global pin")
        .json()
        .await
        .expect("global pin json");
    assert_eq!(pin_global.scope, PinScope::Global);
    assert_eq!(pin_global.tags, vec!["rust", "ci"]);

    let pin_proj_a: PinItem = client
        .post(format!("{url}/v1/pins"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreatePinRequest {
            scope: PinScope::Project,
            project_id: Some(proj_a.id.clone()),
            title: "Project A Note".to_string(),
            body: Some("Use migration 019 for pins".to_string()),
            tags: vec!["sqlite".to_string()],
            include_in_agent_context: true,
            ..Default::default()
        })
        .send()
        .await
        .expect("create proj a pin")
        .json()
        .await
        .expect("proj a pin json");

    let pin_proj_b: PinItem = client
        .post(format!("{url}/v1/pins"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreatePinRequest {
            scope: PinScope::Project,
            project_id: Some(proj_b.id.clone()),
            title: "Project B Secret".to_string(),
            body: Some("Secret B context".to_string()),
            include_in_agent_context: true,
            ..Default::default()
        })
        .send()
        .await
        .expect("create proj b pin")
        .json()
        .await
        .expect("proj b pin json");

    let pin_mission_b: PinItem = client
        .post(format!("{url}/v1/pins"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreatePinRequest {
            scope: PinScope::Mission,
            mission_id: Some(mission_b.id.clone()),
            title: "Mission B Only".to_string(),
            body: Some("Only BetaCap sees this".to_string()),
            include_in_agent_context: true,
            ..Default::default()
        })
        .send()
        .await
        .expect("create mission b pin")
        .json()
        .await
        .expect("mission b pin json");

    let pin_worker_a2: PinItem = client
        .post(format!("{url}/v1/pins"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreatePinRequest {
            scope: PinScope::Worker,
            mission_id: Some(mission_a.id.clone()),
            worker_id: Some(worker_a2.id.clone()),
            title: "Worker A2 Private".to_string(),
            body: Some("Private to A2".to_string()),
            include_in_agent_context: true,
            ..Default::default()
        })
        .send()
        .await
        .expect("create worker a2 pin")
        .json()
        .await
        .expect("worker a2 pin json");

    let bad_proto = client
        .get(format!("{url}/v1/pins"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, "99")
        .send()
        .await
        .expect("bad proto");
    assert_eq!(bad_proto.status(), 400);

    let msg_a_cap: helmroom_core::types::ChatMessage = client
        .post(format!("{url}/v1/chat"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: mission_a.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "Important Captain A architectural decision".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("chat a cap")
        .json()
        .await
        .expect("chat a cap json");

    let msg_a1_room: helmroom_core::types::ChatMessage = client
        .post(format!("{url}/v1/chat"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: mission_a.id.clone(),
            target_worker_id: Some(worker_a1.id.clone()),
            from_worker_id: None,
            from_mission_id: None,
            body: "Worker A1 pinned snippet body".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("chat a1")
        .json()
        .await
        .expect("chat a1 json");

    let msg_b_cap: helmroom_core::types::ChatMessage = client
        .post(format!("{url}/v1/chat"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&SendChatRequest {
            mission_id: mission_b.id.clone(),
            target_worker_id: None,
            from_worker_id: None,
            from_mission_id: None,
            body: "Confidential Mission B message".to_string(),
            attachments: Vec::new(),
        })
        .send()
        .await
        .expect("chat b cap")
        .json()
        .await
        .expect("chat b cap json");

    let mint_cap_a: Value = client
        .post(format!("{url}/v1/auth/tokens"))
        .header("Cookie", &cookie_hdr)
        .json(&json!({
            "label": "cap-a-pins",
            "role": "captain",
            "mission_id": mission_a.id.as_str()
        }))
        .send()
        .await
        .expect("mint cap a")
        .json()
        .await
        .expect("mint cap a json");
    let cap_a_tok = mint_cap_a["token"].as_str().expect("cap a tok").to_string();

    let mint_wrk_a1: Value = client
        .post(format!("{url}/v1/auth/tokens"))
        .header("Cookie", &cookie_hdr)
        .json(&json!({
            "label": "wrk-a1-pins",
            "role": "worker",
            "mission_id": mission_a.id.as_str(),
            "worker_id": worker_a1.id.as_str()
        }))
        .send()
        .await
        .expect("mint wrk a1")
        .json()
        .await
        .expect("mint wrk a1 json");
    let wrk_a1_tok = mint_wrk_a1["token"]
        .as_str()
        .expect("wrk a1 tok")
        .to_string();

    for (label, payload) in [
        (
            "captain global write",
            CreatePinRequest {
                scope: PinScope::Global,
                title: "Bad Global".to_string(),
                body: Some("Nope".to_string()),
                ..Default::default()
            },
        ),
        (
            "captain project write",
            CreatePinRequest {
                scope: PinScope::Project,
                project_id: Some(proj_a.id.clone()),
                title: "Bad Project".to_string(),
                body: Some("Nope".to_string()),
                ..Default::default()
            },
        ),
        (
            "captain cross-mission write",
            CreatePinRequest {
                scope: PinScope::Mission,
                mission_id: Some(mission_b.id.clone()),
                title: "Bad Cross Mission".to_string(),
                body: Some("Nope".to_string()),
                ..Default::default()
            },
        ),
    ] {
        let resp = client
            .post(format!("{url}/v1/pins"))
            .bearer_auth(&cap_a_tok)
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&payload)
            .send()
            .await
            .expect(label);
        assert_eq!(resp.status(), 403, "{label} must return 403");
        let err_json: Value = resp.json().await.expect("err json");
        assert_eq!(err_json["error"]["code"], "E_FORBIDDEN");
    }

    let cross_msg_pin = client
        .post(format!("{url}/v1/pins"))
        .bearer_auth(&cap_a_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreatePinRequest {
            scope: PinScope::Mission,
            mission_id: Some(mission_a.id.clone()),
            source_message_id: Some(msg_b_cap.id.clone()),
            title: "Stolen msg".to_string(),
            body: None,
            ..Default::default()
        })
        .send()
        .await
        .expect("cross msg pin");
    assert_eq!(cross_msg_pin.status(), 403);

    let wrk_cross_room_pin = client
        .post(format!("{url}/v1/pins"))
        .bearer_auth(&wrk_a1_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreatePinRequest {
            scope: PinScope::Worker,
            mission_id: Some(mission_a.id.clone()),
            worker_id: Some(worker_a1.id.clone()),
            source_message_id: Some(msg_a_cap.id.clone()),
            title: "Captain msg".to_string(),
            body: None,
            ..Default::default()
        })
        .send()
        .await
        .expect("wrk cross room pin");
    assert_eq!(wrk_cross_room_pin.status(), 403);

    let pin_from_msg: PinItem = client
        .post(format!("{url}/v1/pins"))
        .bearer_auth(&wrk_a1_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreatePinRequest {
            scope: PinScope::Worker,
            mission_id: Some(mission_a.id.clone()),
            worker_id: Some(worker_a1.id.clone()),
            source_message_id: Some(msg_a1_room.id.clone()),
            title: "Pinned from A1 room".to_string(),
            body: None,
            tags: vec!["chat".to_string()],
            include_in_agent_context: true,
            ..Default::default()
        })
        .send()
        .await
        .expect("wrk own room pin")
        .json()
        .await
        .expect("wrk pin json");
    assert_eq!(pin_from_msg.body, "Worker A1 pinned snippet body");
    assert_eq!(
        pin_from_msg.pinned_by,
        format!("worker:{}", worker_a1.id.as_str())
    );
    assert_eq!(
        pin_from_msg.source_message_id.as_deref(),
        Some(msg_a1_room.id.as_str())
    );

    let wrk_visible: ListPinsResponse = client
        .get(format!("{url}/v1/pins"))
        .bearer_auth(&wrk_a1_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("wrk list pins")
        .json()
        .await
        .expect("wrk list json");
    let wrk_ids: Vec<&str> = wrk_visible.pins.iter().map(|p| p.id.as_str()).collect();
    assert!(wrk_ids.contains(&pin_global.id.as_str()));
    assert!(wrk_ids.contains(&pin_proj_a.id.as_str()));
    assert!(wrk_ids.contains(&pin_from_msg.id.as_str()));
    assert!(!wrk_ids.contains(&pin_proj_b.id.as_str()));
    assert!(!wrk_ids.contains(&pin_mission_b.id.as_str()));
    assert!(!wrk_ids.contains(&pin_worker_a2.id.as_str()));

    let hidden_get = client
        .get(format!("{url}/v1/pins/{}", pin_worker_a2.id.as_str()))
        .bearer_auth(&wrk_a1_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("hidden get");
    assert_eq!(hidden_get.status(), 403);

    let bad_edit = client
        .patch(format!("{url}/v1/pins/{}", pin_from_msg.id.as_str()))
        .bearer_auth(&wrk_a1_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&UpdatePinRequest {
            scope: Some(PinScope::Global),
            ..Default::default()
        })
        .send()
        .await
        .expect("escalate scope");
    assert_eq!(bad_edit.status(), 403);

    let bad_del_global = client
        .delete(format!("{url}/v1/pins/{}", pin_global.id.as_str()))
        .bearer_auth(&wrk_a1_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("delete global as worker");
    assert_eq!(bad_del_global.status(), 403);

    let mcp_init = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&cap_a_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }))
        .send()
        .await
        .expect("mcp init");
    let mcp_sid = mcp_init
        .headers()
        .get("Mcp-Session-Id")
        .and_then(|v| v.to_str().ok())
        .expect("mcp sid")
        .to_string();

    let mcp_tools: Value = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&cap_a_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Mcp-Session-Id", &mcp_sid)
        .json(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }))
        .send()
        .await
        .expect("mcp tools/list")
        .json()
        .await
        .expect("mcp tools json");
    let tool_names: Vec<&str> = mcp_tools["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in ["pin_list", "pin_create", "pin_update", "pin_delete"] {
        assert!(tool_names.contains(&expected), "MCP missing {expected}");
    }

    let mcp_created: Value = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&cap_a_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Mcp-Session-Id", &mcp_sid)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "pin_create",
                "arguments": {
                    "scope": "mission",
                    "mission_id": mission_a.id.as_str(),
                    "title": "MCP Mission Pin",
                    "body": "Created via MCP parity check",
                    "tags": ["mcp", "parity"],
                    "include_in_agent_context": true
                }
            }
        }))
        .send()
        .await
        .expect("mcp pin_create")
        .json()
        .await
        .expect("mcp pin_create json");
    assert_eq!(mcp_created["result"]["isError"], false);
    let mcp_pin_id = mcp_created["result"]["structuredContent"]["id"]
        .as_str()
        .expect("mcp pin id")
        .to_string();

    let mcp_updated: Value = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&cap_a_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Mcp-Session-Id", &mcp_sid)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "pin_update",
                "arguments": {
                    "pin_id": &mcp_pin_id,
                    "title": "MCP Mission Pin Updated"
                }
            }
        }))
        .send()
        .await
        .expect("mcp pin_update")
        .json()
        .await
        .expect("mcp pin_update json");
    assert_eq!(mcp_updated["result"]["isError"], false);
    assert_eq!(
        mcp_updated["result"]["structuredContent"]["title"],
        "MCP Mission Pin Updated"
    );

    let prompt = state.supervisor.build_node_system_prompt(
        &mission_a,
        Some(&worker_a1),
        Some("AlphaCap"),
        Some("Project A"),
    );
    assert!(prompt.contains("Pinned notes:"));
    assert!(prompt.contains("Global Standard"));
    assert!(prompt.contains("Project A Note"));
    assert!(prompt.contains("MCP Mission Pin Updated"));
    assert!(prompt.contains("Pinned from A1 room"));
    assert!(!prompt.contains("Project B Secret"));
    assert!(!prompt.contains("Mission B Only"));
    assert!(!prompt.contains("Worker A2 Private"));
    let pins_tail = prompt
        .split("Pinned notes:")
        .nth(1)
        .expect("pinned section");
    assert!(pins_tail.len() <= AGENT_CONTEXT_PINS_MAX_BYTES);

    let mcp_listed: Value = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&cap_a_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Mcp-Session-Id", &mcp_sid)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "pin_list",
                "arguments": { "q": "MCP Mission Pin Updated" }
            }
        }))
        .send()
        .await
        .expect("mcp pin_list")
        .json()
        .await
        .expect("mcp pin_list json");
    assert_eq!(
        mcp_listed["result"]["structuredContent"]["pins"]
            .as_array()
            .expect("pins arr")
            .len(),
        1
    );

    let mcp_deleted: Value = client
        .post(format!("{url}/mcp"))
        .bearer_auth(&cap_a_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Mcp-Session-Id", &mcp_sid)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "pin_delete",
                "arguments": { "pin_id": &mcp_pin_id }
            }
        }))
        .send()
        .await
        .expect("mcp pin_delete")
        .json()
        .await
        .expect("mcp pin_delete json");
    assert_eq!(mcp_deleted["result"]["isError"], false);
    assert_eq!(mcp_deleted["result"]["structuredContent"]["deleted"], true);

    let del_resp: DeletePinResponse = client
        .delete(format!("{url}/v1/pins/{}", pin_global.id.as_str()))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("delete global pin")
        .json()
        .await
        .expect("delete global json");
    assert!(del_resp.deleted);

    let mut emitted_kinds = Vec::new();
    while let Ok(ev) = sse_rx.try_recv() {
        emitted_kinds.push(ev.kind);
    }
    assert!(emitted_kinds.iter().any(|k| k == "pin.created"));
    assert!(emitted_kinds.iter().any(|k| k == "pin.updated"));
    assert!(emitted_kinds.iter().any(|k| k == "pin.deleted"));

    let audit_resp: Value = client
        .get(format!("{url}/v1/audit"))
        .header("Cookie", &cookie_hdr)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("audit list")
        .json()
        .await
        .expect("audit json");
    let actions: Vec<&str> = audit_resp["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .filter_map(|e| e["action"].as_str())
        .collect();
    assert!(actions.contains(&"pin.create"));
    assert!(actions.contains(&"pin.update"));
    assert!(actions.contains(&"pin.delete"));

    let cli_bin = std::path::Path::new(env!("CARGO_BIN_EXE_helmroomd"))
        .parent()
        .map(|p| p.join("helmroom"));
    if let Some(cli_bin) = cli_bin.filter(|p| p.is_file()) {
        let human_pin = pin_worker_a2.id.as_str();
        for args in [
            vec!["edit", human_pin, "--title", "Replacement"],
            vec!["delete", human_pin],
        ] {
            let denied = tokio::process::Command::from(common::cli_command(&cli_bin))
                .args(["--url", &url, "--json", "pin"])
                .args(args)
                .env("HELMROOM_TOKEN", &cap_a_tok)
                .output()
                .await
                .expect("CLI ownership check");
            assert_eq!(denied.status.code(), Some(3));
            let err: Value = serde_json::from_slice(&denied.stderr).expect("CLI ownership error");
            assert_eq!(err["error"]["code"], "E_FORBIDDEN");
        }

        let snippet_path = _tmp.path().join("snippet.txt");
        std::fs::write(&snippet_path, "echo hello-from-cli-file").expect("write snippet");

        let cli_add = tokio::process::Command::from(common::cli_command(&cli_bin))
            .args([
                "--url",
                &url,
                "--json",
                "pin",
                "add",
                "--title",
                "CLI Mission Pin",
                "--body-file",
                snippet_path.to_str().expect("utf8 path"),
                "--scope",
                "mission",
                "--mission",
                mission_a.id.as_str(),
                "--tag",
                "cli",
                "--agent-context",
            ])
            .env("CAPTAIN_TOKEN", &cap_a_tok)
            .output()
            .await
            .expect("cli pin add");
        assert!(
            cli_add.status.success(),
            "cli pin add failed: {}",
            String::from_utf8_lossy(&cli_add.stderr)
        );
        let added_json: Value = serde_json::from_slice(&cli_add.stdout).expect("cli add json");
        let cli_pin_id = added_json["id"].as_str().expect("cli pin id").to_string();
        assert_eq!(added_json["body"], "echo hello-from-cli-file");
        assert_eq!(added_json["include_in_agent_context"], true);

        assert_eq!(added_json["visible_to_crewmates"], true);

        for (flags, expected, label) in [
            (vec!["--captain-only"], false, "Captain only"),
            (
                vec!["--crewmates-visible", "true"],
                true,
                "Captain & crewmates",
            ),
            (vec!["--crewmates-visible", "false"], false, "Captain only"),
        ] {
            let mut args = vec!["--url", &url, "--json", "pin", "edit", &cli_pin_id];
            args.extend(flags);
            let out = tokio::process::Command::from(common::cli_command(&cli_bin))
                .args(&args)
                .env("CAPTAIN_TOKEN", &cap_a_tok)
                .output()
                .await
                .expect("cli pin visibility edit");
            assert!(out.status.success());
            let edited: Value = serde_json::from_slice(&out.stdout).expect("cli visibility json");
            assert_eq!(edited["visible_to_crewmates"], expected);

            let shown = tokio::process::Command::from(common::cli_command(&cli_bin))
                .args(["--url", &url, "pin", "show", &cli_pin_id])
                .env("CAPTAIN_TOKEN", &cap_a_tok)
                .output()
                .await
                .expect("cli pin show text");
            assert!(String::from_utf8_lossy(&shown.stdout).contains(label));
        }
        let cli_captain_only = tokio::process::Command::from(common::cli_command(&cli_bin))
            .args(["--url", &url, "pin", "list", "--crewmates-visible", "false"])
            .env("CAPTAIN_TOKEN", &cap_a_tok)
            .output()
            .await
            .expect("cli captain-only list");
        let cli_captain_only = String::from_utf8_lossy(&cli_captain_only.stdout).to_string();
        assert!(cli_captain_only.contains(&cli_pin_id));
        assert!(cli_captain_only.contains("[captain-only]"));

        let cli_show = tokio::process::Command::from(common::cli_command(&cli_bin))
            .args(["--url", &url, "--json", "pin", "show", &cli_pin_id])
            .env("CAPTAIN_TOKEN", &cap_a_tok)
            .output()
            .await
            .expect("cli pin show");
        assert!(cli_show.status.success());
        let shown_json: Value = serde_json::from_slice(&cli_show.stdout).expect("cli show json");
        assert_eq!(shown_json["title"], "CLI Mission Pin");

        let cli_edit = tokio::process::Command::from(common::cli_command(&cli_bin))
            .args([
                "--url",
                &url,
                "--json",
                "pin",
                "edit",
                &cli_pin_id,
                "--title",
                "CLI Mission Pin v2",
                "--agent-context",
                "false",
            ])
            .env("CAPTAIN_TOKEN", &cap_a_tok)
            .output()
            .await
            .expect("cli pin edit");
        assert!(cli_edit.status.success());
        let edited_json: Value = serde_json::from_slice(&cli_edit.stdout).expect("cli edit json");
        assert_eq!(edited_json["title"], "CLI Mission Pin v2");
        assert_eq!(edited_json["include_in_agent_context"], false);

        let cli_list = tokio::process::Command::from(common::cli_command(&cli_bin))
            .args([
                "--url", &url, "--json", "pin", "list", "--tag", "cli", "--query", "v2",
            ])
            .env("CAPTAIN_TOKEN", &cap_a_tok)
            .output()
            .await
            .expect("cli pin list");
        assert!(cli_list.status.success());
        let listed_json: Value = serde_json::from_slice(&cli_list.stdout).expect("cli list json");
        assert_eq!(listed_json["pins"].as_array().expect("pins").len(), 1);

        let cli_del = tokio::process::Command::from(common::cli_command(&cli_bin))
            .args(["--url", &url, "--json", "pin", "delete", &cli_pin_id])
            .env("CAPTAIN_TOKEN", &cap_a_tok)
            .output()
            .await
            .expect("cli pin delete");
        assert!(cli_del.status.success());
        let del_json: Value = serde_json::from_slice(&cli_del.stdout).expect("cli del json");
        assert_eq!(del_json["deleted"], true);
    }

    let _ = tx.send(true);
}

async fn mcp_pin_call(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    name: &str,
    arguments: Value,
) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
    let init = client
        .post(format!("{url}/mcp"))
        .bearer_auth(token)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }))
        .send()
        .await?;
    let sid = init
        .headers()
        .get("Mcp-Session-Id")
        .and_then(|v| v.to_str().ok())
        .ok_or("missing Mcp-Session-Id")?
        .to_string();
    let resp = client
        .post(format!("{url}/mcp"))
        .bearer_auth(token)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .header("Mcp-Session-Id", sid)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
        .send()
        .await?;
    Ok(resp.json().await?)
}

#[tokio::test]
async fn captain_only_pins_are_hidden_from_crewmates_in_api_mcp_events_and_prompts() {
    use helmroom_core::auth::{ActorType, Principal, Scope};
    use helmroom_core::pins::{ListPinsResponse, PinItem, PinScope};
    use helmroom_core::types::{WorkerId, WorkspaceId};

    let (url, state, tx, _tmp) = spawn_test_server(RuntimeMode::SimulatedDemo)
        .await
        .expect("spawn server");
    let client = reqwest::Client::new();
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "dub");

    let project = state
        .store
        .create_project(
            &op,
            &CreateProjectRequest {
                name: "Visibility".to_string(),
                description: String::new(),
                workspace_dir: String::new(),
                parent_project_id: None,
                sandbox_profile_id: None,
            },
        )
        .expect("project");
    let mission = state
        .store
        .create_mission_full(
            &op,
            Some(&project.id),
            None,
            Some("Nova"),
            None,
            "Visibility",
            "",
            "",
            "",
            ProviderPlan::Claude,
            None,
            None,
        )
        .expect("mission");
    let worker = state
        .store
        .spawn_worker(&op, &mission.id, "Scout work", "Scout", ProviderPlan::Codex)
        .expect("worker");
    let (_, op_tok) = state
        .store
        .mint_token(
            &op,
            "op-pins",
            ActorType::Operator,
            "dub",
            None,
            None,
            Scope::operator_scopes(),
            None,
        )
        .expect("operator token");
    let (_, cap_tok) = state
        .store
        .mint_token(
            &op,
            "cap-pins",
            ActorType::Captain,
            "captain:nova",
            Some(&mission.id),
            None,
            Scope::captain_scopes(),
            None,
        )
        .expect("captain token");
    let (_, wrk_tok) = state
        .store
        .mint_token(
            &op,
            "wrk-pins",
            ActorType::Worker,
            "worker:scout",
            Some(&mission.id),
            Some(&worker.id),
            Scope::worker_scopes(),
            None,
        )
        .expect("worker token");
    let (_, loose_wrk_tok) = state
        .store
        .mint_token(
            &op,
            "wrk-loose",
            ActorType::Worker,
            "worker:loose",
            None,
            None,
            Scope::worker_scopes(),
            None,
        )
        .expect("unscoped worker token");

    let create = async |payload: Value| -> PinItem {
        let resp = client
            .post(format!("{url}/v1/pins"))
            .bearer_auth(&op_tok)
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&payload)
            .send()
            .await
            .expect("create pin");
        assert_eq!(resp.status(), 200);
        resp.json().await.expect("pin json")
    };
    let get_status = async |token: &str, pin: &PinItem| -> u16 {
        client
            .get(format!("{url}/v1/pins/{}", pin.id.as_str()))
            .bearer_auth(token)
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("get pin")
            .status()
            .as_u16()
    };
    let list_ids = async |token: &str, query: &str| -> Vec<String> {
        let resp: ListPinsResponse = client
            .get(format!("{url}/v1/pins{query}"))
            .bearer_auth(token)
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await
            .expect("list pins")
            .json()
            .await
            .expect("list pins json");
        resp.pins
            .iter()
            .map(|p| p.id.as_str().to_string())
            .collect()
    };
    let context_ids = |worker_id: Option<&WorkerId>| -> Vec<String> {
        state
            .store
            .list_context_pins_for_node(&ws, Some(&project.id), &mission.id, worker_id)
            .expect("context pins")
            .iter()
            .map(|p| p.id.as_str().to_string())
            .collect()
    };

    let hidden_mission = create(json!({
        "scope": "mission",
        "mission_id": mission.id.as_str(),
        "title": "Hidden mission title",
        "body": "Hidden mission body",
        "include_in_agent_context": true,
        "visible_to_crewmates": false
    }))
    .await;
    let hidden_project = create(json!({
        "scope": "project",
        "project_id": project.id.as_str(),
        "title": "Hidden project title",
        "body": "Hidden project body",
        "include_in_agent_context": true,
        "visible_to_crewmates": false
    }))
    .await;
    let hidden_global = create(json!({
        "scope": "global",
        "title": "Hidden global title",
        "body": "Hidden global body",
        "include_in_agent_context": true,
        "visible_to_crewmates": false
    }))
    .await;
    let legacy = create(json!({
        "scope": "mission",
        "mission_id": mission.id.as_str(),
        "title": "Legacy payload",
        "body": "No visibility field",
        "include_in_agent_context": true
    }))
    .await;
    assert!(legacy.visible_to_crewmates);

    // These agents can read and write in the room, but this visible pin is human-owned.
    let pin_url = format!("{url}/v1/pins/{}", legacy.id.as_str());
    for token in [&cap_tok, &wrk_tok] {
        for request in [
            client
                .patch(&pin_url)
                .json(&json!({ "title": "Replacement" })),
            client.delete(&pin_url),
        ] {
            let response = request
                .bearer_auth(token)
                .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
                .send()
                .await
                .expect("attempt human pin mutation");
            assert_eq!(response.status(), 403);
            let err: Value = response.json().await.expect("ownership error");
            assert_eq!(err["error"]["code"], "E_FORBIDDEN");
            assert_eq!(
                err["error"]["message"],
                "Agents cannot edit or delete pins created by a human operator."
            );
        }
        for (tool, args) in [
            (
                "pin_update",
                json!({ "pin_id": legacy.id, "title": "Replacement" }),
            ),
            ("pin_delete", json!({ "pin_id": legacy.id })),
        ] {
            let resp = mcp_pin_call(&client, &url, token, tool, args)
                .await
                .expect("MCP ownership check");
            assert_eq!(resp["result"]["isError"], true);
            assert_eq!(
                resp["result"]["structuredContent"]["error"]["code"],
                "E_FORBIDDEN"
            );
        }
    }

    let own_worker_pin = create(json!({
        "scope": "worker",
        "worker_id": worker.id.as_str(),
        "title": "Crewmate room pin",
        "body": "Own room body",
        "include_in_agent_context": true,
        "visible_to_crewmates": false
    }))
    .await;
    assert_eq!(own_worker_pin.scope, PinScope::Worker);

    let captain_list = list_ids(&cap_tok, "").await;
    let worker_list = list_ids(&wrk_tok, "").await;
    let loose_list = list_ids(&loose_wrk_tok, "").await;
    let captain_ctx = context_ids(None);
    let worker_ctx = context_ids(Some(&worker.id));
    for hidden in [&hidden_mission, &hidden_project, &hidden_global] {
        let id = hidden.id.as_str().to_string();
        assert!(!hidden.visible_to_crewmates);
        assert_eq!(get_status(&op_tok, hidden).await, 200);
        assert_eq!(get_status(&cap_tok, hidden).await, 200);
        assert_eq!(get_status(&wrk_tok, hidden).await, 403);
        assert_eq!(get_status(&loose_wrk_tok, hidden).await, 403);
        assert!(captain_list.contains(&id));
        assert!(!worker_list.contains(&id));
        assert!(!loose_list.contains(&id));
        assert!(captain_ctx.contains(&id));
        assert!(!worker_ctx.contains(&id));
    }
    for visible in [&legacy, &own_worker_pin] {
        let id = visible.id.as_str().to_string();
        assert_eq!(get_status(&wrk_tok, visible).await, 200);
        assert!(worker_list.contains(&id));
        assert!(worker_ctx.contains(&id));
    }

    let captain_only = list_ids(&cap_tok, "?scope=mission&visible_to_crewmates=false").await;
    assert_eq!(captain_only, vec![hidden_mission.id.as_str().to_string()]);
    let crew_visible = list_ids(&cap_tok, "?scope=mission&visible_to_crewmates=true").await;
    assert_eq!(crew_visible, vec![legacy.id.as_str().to_string()]);
    let bad_filter = client
        .get(format!("{url}/v1/pins?visible_to_crewmates=maybe"))
        .bearer_auth(&cap_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("bad filter");
    assert_eq!(bad_filter.status(), 400);

    let captain_prompt =
        state
            .supervisor
            .build_node_system_prompt(&mission, None, None, Some("Visibility"));
    assert!(captain_prompt.contains("Hidden mission body"));
    assert!(captain_prompt.contains("Hidden project body"));
    let worker_prompt = state.supervisor.build_node_system_prompt(
        &mission,
        Some(&worker),
        Some("Nova"),
        Some("Visibility"),
    );
    assert!(!worker_prompt.contains("Hidden mission body"));
    assert!(!worker_prompt.contains("Hidden project body"));
    assert!(worker_prompt.contains("No visibility field"));

    let mcp_ids = |resp: &Value| -> Vec<String> {
        resp["result"]["structuredContent"]["pins"]
            .as_array()
            .expect("mcp pins")
            .iter()
            .filter_map(|p| p["id"].as_str().map(ToString::to_string))
            .collect()
    };
    let hidden_id = hidden_mission.id.as_str().to_string();
    let cap_mcp = mcp_pin_call(
        &client,
        &url,
        &cap_tok,
        "pin_list",
        json!({ "visible_to_crewmates": false }),
    )
    .await
    .expect("mcp pin call");
    assert!(mcp_ids(&cap_mcp).contains(&hidden_id));
    let wrk_mcp = mcp_pin_call(&client, &url, &wrk_tok, "pin_list", json!({}))
        .await
        .expect("mcp pin call");
    assert!(!mcp_ids(&wrk_mcp).contains(&hidden_id));
    let mistyped = mcp_pin_call(
        &client,
        &url,
        &cap_tok,
        "pin_create",
        json!({
            "scope": "mission",
            "mission_id": mission.id.as_str(),
            "title": "Mistyped",
            "body": "x",
            "visible_to_crewmates": "false"
        }),
    )
    .await
    .expect("mcp pin call");
    assert_ne!(mistyped["result"]["isError"], false);
    let mcp_created = mcp_pin_call(
        &client,
        &url,
        &cap_tok,
        "pin_create",
        json!({
            "scope": "mission",
            "mission_id": mission.id.as_str(),
            "title": "MCP private",
            "body": "x",
            "visible_to_crewmates": false
        }),
    )
    .await
    .expect("mcp pin call");
    let mcp_pin = &mcp_created["result"]["structuredContent"];
    assert_eq!(mcp_pin["visible_to_crewmates"], false);
    assert_eq!(
        mcp_pin["pinned_by"],
        format!("captain:{}", mission.id.as_str())
    );
    let mcp_updated = mcp_pin_call(
        &client,
        &url,
        &cap_tok,
        "pin_update",
        json!({ "pin_id": mcp_pin["id"], "visible_to_crewmates": true }),
    )
    .await
    .expect("mcp pin call");
    assert_eq!(
        mcp_updated["result"]["structuredContent"]["visible_to_crewmates"],
        true
    );

    let hidden_url = format!("{url}/v1/pins/{}", hidden_mission.id.as_str());
    let worker_patch = client
        .patch(&hidden_url)
        .bearer_auth(&wrk_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&json!({ "visible_to_crewmates": true }))
        .send()
        .await
        .expect("worker patch");
    assert_eq!(worker_patch.status(), 403);
    let worker_delete = client
        .delete(&hidden_url)
        .bearer_auth(&wrk_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("worker delete");
    assert_eq!(worker_delete.status(), 403);

    let events = client
        .get(format!("{url}/v1/events/recent"))
        .bearer_auth(&wrk_tok)
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("worker events");
    assert_eq!(events.status(), 200);
    let events_text = events.text().await.expect("events text");
    assert!(events_text.contains("Legacy payload"));
    assert!(!events_text.contains("Hidden mission title"));
    assert!(!events_text.contains("Hidden project title"));

    for pin in [&hidden_mission, &hidden_project] {
        let renamed: PinItem = client
            .patch(format!("{url}/v1/pins/{}", pin.id.as_str()))
            .bearer_auth(&op_tok)
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&json!({ "tags": ["kept"] }))
            .send()
            .await
            .expect("unrelated patch")
            .json()
            .await
            .expect("unrelated patch json");
        assert!(!renamed.visible_to_crewmates);

        let shown: PinItem = client
            .patch(format!("{url}/v1/pins/{}", pin.id.as_str()))
            .bearer_auth(&op_tok)
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .json(&json!({ "visible_to_crewmates": true }))
            .send()
            .await
            .expect("show pin")
            .json()
            .await
            .expect("show pin json");
        assert!(shown.visible_to_crewmates);
        let id = pin.id.as_str().to_string();
        assert_eq!(get_status(&wrk_tok, pin).await, 200);
        assert!(list_ids(&wrk_tok, "").await.contains(&id));
        assert!(context_ids(Some(&worker.id)).contains(&id));
    }

    let _ = tx.send(true);
}

#[tokio::test]
async fn tauri_cors_preflight_allows_helmroom_and_legacy_protocol_headers()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (url, _state, tx, _tmp) = spawn_test_server(RuntimeMode::SimulatedDemo).await?;
    let client = reqwest::Client::builder().no_proxy().build()?;

    for origin in [
        "tauri://localhost",
        "http://tauri.localhost",
        "https://tauri.localhost",
    ] {
        let preflight = client
            .request(reqwest::Method::OPTIONS, format!("{url}/v1/missions"))
            .header("Origin", origin)
            .header("Access-Control-Request-Method", "GET")
            .header(
                "Access-Control-Request-Headers",
                "x-helmroom-protocol, authorization, content-type",
            )
            .send()
            .await?;

        assert_eq!(
            preflight.status(),
            reqwest::StatusCode::NO_CONTENT,
            "preflight for {origin} must return 204 No Content"
        );
        assert_eq!(
            preflight
                .headers()
                .get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some(origin)
        );
        let allow_headers = preflight
            .headers()
            .get("access-control-allow-headers")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(
            allow_headers.contains("X-Helmroom-Protocol"),
            "missing X-Helmroom-Protocol in allow-headers for {origin}: {allow_headers}"
        );
        assert!(
            allow_headers.contains("X-Captain-Protocol"),
            "missing X-Captain-Protocol in allow-headers for {origin}: {allow_headers}"
        );

        let expose_headers = preflight
            .headers()
            .get("access-control-expose-headers")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(
            expose_headers.contains("X-Helmroom-Protocol"),
            "missing X-Helmroom-Protocol in expose-headers for {origin}: {expose_headers}"
        );
        assert!(
            expose_headers.contains("X-Captain-Protocol"),
            "missing X-Captain-Protocol in expose-headers for {origin}: {expose_headers}"
        );
        for expected in ["Accept-Ranges", "Content-Range", "Content-Length"] {
            assert!(
                expose_headers.contains(expected),
                "missing {expected} in expose-headers for {origin}: {expose_headers}"
            );
        }

        let get_resp = client
            .get(format!("{url}/v1/missions"))
            .header("Origin", origin)
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .send()
            .await?;
        assert_eq!(get_resp.status(), reqwest::StatusCode::OK);
        assert_eq!(
            get_resp
                .headers()
                .get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some(origin)
        );
        let get_expose = get_resp
            .headers()
            .get("access-control-expose-headers")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(get_expose.contains("X-Helmroom-Protocol"));
        assert!(get_expose.contains("X-Captain-Protocol"));
    }

    let evil_preflight = client
        .request(reqwest::Method::OPTIONS, format!("{url}/v1/missions"))
        .header("Origin", "https://evil.example")
        .header("Access-Control-Request-Method", "GET")
        .header("Access-Control-Request-Headers", "x-helmroom-protocol")
        .send()
        .await?;
    assert!(
        evil_preflight
            .headers()
            .get("access-control-allow-origin")
            .is_none(),
        "non-Tauri origin must not receive CORS allow-origin"
    );

    let _ = tx.send(true);
    Ok(())
}
