#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::contract::{PROTOCOL_HEADER, PROTOCOL_VERSION};
use helmroom_core::error::{ErrorCode, ErrorEnvelope};
use helmroom_core::types::{MissionId, WorkerId, WorkspaceId};
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::CaptainStore;
use reqwest::{Client, Method, RequestBuilder, StatusCode};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Server {
    url: String,
    state: Arc<AppState>,
    _shutdown: watch::Sender<bool>,
    _tmp: tempfile::TempDir,
}

impl Server {
    async fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let store = Arc::new(CaptainStore::open(tmp.path().join("helmroom.db"))?);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let listen = listener.local_addr()?;
        let url = format!("http://{listen}");
        let mode = RuntimeMode::SimulatedDemo;
        let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), mode, url.clone()));
        let (shutdown, rx) = watch::channel(false);
        let config = AppConfig {
            listen,
            data_dir: tmp.path().to_path_buf(),
            assets_dir: None,
            secure_cookies: false,
            no_terminal: false,
            allow_unbootstrapped_loopback: true,
        };
        let state = Arc::new(AppState::new(store, supervisor, config, rx)?);
        let router =
            build_router(Arc::clone(&state)).into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, router).await });
        Ok(Self {
            url,
            state,
            _shutdown: shutdown,
            _tmp: tmp,
        })
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        Client::new().request(method, format!("{}{path}", self.url))
    }

    async fn create_captain(&self) -> Result<String, Box<dyn std::error::Error>> {
        let body = json!({
            "title": "Nova", "goal": "Coordinate", "repo_path": "", "target_branch": null,
            "captain_provider": "claude", "captain_name": "Nova"
        });
        let resp = self
            .request(Method::POST, "/v1/missions")
            .json(&body)
            .send()
            .await?;
        assert_eq!(resp.status(), StatusCode::OK);
        let mission: Value = resp.json().await?;
        Ok(mission["id"].as_str().ok_or("mission id")?.to_string())
    }

    fn mint(&self, role: ActorType) -> Result<String, Box<dyn std::error::Error>> {
        self.mint_for(role, None, None)
    }

    fn mint_for(
        &self,
        role: ActorType,
        mission: Option<&str>,
        worker: Option<&str>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let scopes = match role {
            ActorType::Captain => Scope::captain_scopes(),
            _ => Scope::worker_scopes(),
        };
        let admin = Principal::operator(WorkspaceId::default_workspace(), "test");
        let mission = mission.map(MissionId::parse).transpose()?;
        let worker = worker.map(WorkerId::parse).transpose()?;
        let (_, token) = self.state.store.mint_token(
            &admin,
            "qa",
            role,
            "qa",
            mission.as_ref(),
            worker.as_ref(),
            scopes,
            None,
        )?;
        Ok(token)
    }

    async fn spawn_worker(
        &self,
        mission: &str,
        parent: Option<&str>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let resp = self
            .request(Method::POST, "/v1/workers")
            .json(&json!({
                "mission_id": mission, "parent_worker_id": parent, "title": "t", "prompt": "p"
            }))
            .send()
            .await?;
        assert_eq!(resp.status(), StatusCode::OK);
        let worker: Value = resp.json().await?;
        Ok(worker["id"].as_str().ok_or("worker id")?.to_string())
    }
}

async fn assert_json_error(req: RequestBuilder, expected: StatusCode) -> TestResult {
    let resp = req.send().await?;
    let status = resp.status();
    let proto = resp.headers().get(PROTOCOL_HEADER).cloned();
    let text = resp.text().await?;
    assert_eq!(status, expected, "{text}");
    assert_eq!(
        proto.ok_or("protocol header")?.to_str()?,
        PROTOCOL_VERSION.to_string()
    );
    let envelope: ErrorEnvelope = serde_json::from_str(&text)?;
    assert!(!envelope.error.message.is_empty() && !envelope.error.hint.is_empty());
    Ok(())
}

#[tokio::test]
async fn oversized_json_bodies_get_a_json_413() -> TestResult {
    let server = Server::start().await?;
    let mission = server.create_captain().await?;
    for size in [2 * 1024 * 1024, 5 * 1024 * 1024] {
        let body = json!({ "mission_id": mission, "body": "x".repeat(size) });
        for path in ["/v1/chat", "/v1/chat/broadcast", "/v1/workers", "/mcp"] {
            let req = server.request(Method::POST, path).json(&body);
            assert_json_error(req, StatusCode::PAYLOAD_TOO_LARGE).await?;
        }
        let req = server
            .request(
                Method::PUT,
                &format!("/v1/missions/{mission}/workspace/file"),
            )
            .json(&json!({ "path": "big.txt", "content": "x".repeat(size) }));
        assert_json_error(req, StatusCode::PAYLOAD_TOO_LARGE).await?;
    }
    Ok(())
}

#[tokio::test]
async fn reading_a_shared_folder_says_it_is_a_folder_not_a_missing_file() -> TestResult {
    let server = Server::start().await?;
    let mission = server.create_captain().await?;
    let shared = server
        .state
        .store
        .shared_workspace_dir(&MissionId::parse(&mission)?);
    std::fs::create_dir_all(shared.join("flagship/v2-console"))?;
    std::fs::write(shared.join("flagship/v2-console/PREDICTION.md"), "forecast")?;

    for route in ["file", "raw"] {
        let read = |path: &str| {
            let url = format!("/v1/missions/{mission}/workspace/{route}?path={path}");
            server.request(Method::GET, &url)
        };
        let error_of = |path: &'static str| async move {
            let resp = read(path).send().await?;
            let status = resp.status();
            let envelope: ErrorEnvelope = resp.json().await?;
            Ok::<_, Box<dyn std::error::Error>>((status, envelope.error))
        };

        let (status, error) = error_of("flagship/v2-console").await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{route}");
        assert_eq!(error.code, ErrorCode::InvalidInput, "{route}");
        assert_eq!(
            error.message,
            "'flagship/v2-console' is a folder in the shared workspace, not a file."
        );
        assert!(!error.hint.is_empty());

        let (status, error) = error_of("flagship/v3-console").await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{route}");
        assert_eq!(error.code, ErrorCode::NotFound, "{route}");
        assert_eq!(
            error.message,
            "Shared file 'flagship/v3-console' not found."
        );

        let inside = read("flagship/v2-console/PREDICTION.md").send().await?;
        assert_eq!(inside.status(), StatusCode::OK, "{route}");
    }

    // why: the console reveals a clicked folder by finding it among its parent's folders
    let listing: Value = server
        .request(
            Method::GET,
            &format!("/v1/missions/{mission}/workspace?dir=flagship"),
        )
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(listing["folders"], json!(["flagship/v2-console"]));
    assert_eq!(listing["files"], json!([]));
    Ok(())
}

#[tokio::test]
async fn every_api_error_is_json() -> TestResult {
    let server = Server::start().await?;
    let post = |path: &str| server.request(Method::POST, path);
    let json_type = ("content-type", "application/json");
    let cases = [
        (
            post("/v1/chat").header(json_type.0, json_type.1).body("{"),
            StatusCode::BAD_REQUEST,
        ),
        (
            post("/v1/chat").json(&json!({})),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            post("/v1/chat").body("{}"),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        (
            server.request(Method::GET, "/v1/chat"),
            StatusCode::BAD_REQUEST,
        ),
        (
            server.request(Method::GET, "/v1/nope"),
            StatusCode::NOT_FOUND,
        ),
        (post("/v1/nope"), StatusCode::NOT_FOUND),
        (
            server.request(Method::DELETE, "/v1/chat"),
            StatusCode::METHOD_NOT_ALLOWED,
        ),
    ];
    for (req, status) in cases {
        assert_json_error(req, status).await?;
    }
    let console = server.request(Method::GET, "/captain/m-1").send().await?;
    assert_eq!(console.status(), StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn cancel_turn_rejects_an_unknown_mode() -> TestResult {
    let server = Server::start().await?;
    let mission = server.create_captain().await?;
    let url = format!("/v1/missions/{mission}/cancel-turn");

    // Unknown mode and malformed / non-JSON non-empty bodies must fail with JSON 400.
    let unknown = server
        .request(Method::POST, &url)
        .json(&json!({ "mode": "typo" }));
    assert_json_error(unknown, StatusCode::BAD_REQUEST).await?;

    let garbage = server
        .request(Method::POST, &url)
        .header("content-type", "text/plain")
        .body("not json");
    assert_json_error(garbage, StatusCode::BAD_REQUEST).await?;

    let broken_json = server
        .request(Method::POST, &url)
        .header("content-type", "application/json")
        .body("{not-json");
    assert_json_error(broken_json, StatusCode::BAD_REQUEST).await?;

    // Empty body (with or without JSON content-type) and valid JSON mode default cleanly.
    let empty_plain = server.request(Method::POST, &url).send().await?;
    assert_eq!(empty_plain.status(), StatusCode::OK);

    let empty_json_ct = server
        .request(Method::POST, &url)
        .header("content-type", "application/json")
        .send()
        .await?;
    assert_eq!(empty_json_ct.status(), StatusCode::OK);

    let valid_mode = server
        .request(Method::POST, &url)
        .json(&json!({ "mode": "deliver_queued" }))
        .send()
        .await?;
    assert_eq!(valid_mode.status(), StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn other_websites_cannot_drive_an_unbootstrapped_daemon() -> TestResult {
    let server = Server::start().await?;
    let mission = server.create_captain().await?;
    let archive = format!("/v1/missions/{mission}/archive");
    let hostile = [
        ("origin", "https://evil.example"),
        ("origin", "null"),
        ("sec-fetch-site", "cross-site"),
    ];
    for (name, value) in hostile {
        let req = server.request(Method::POST, &archive).header(name, value);
        assert_json_error(req, StatusCode::FORBIDDEN).await?;
    }
    for origin in [
        server.url.as_str(),
        "tauri://localhost",
        "http://localhost:5173",
    ] {
        let resp = server
            .request(Method::POST, &archive)
            .header("origin", origin)
            .header("sec-fetch-site", "cross-site")
            .send()
            .await?;
        assert_eq!(resp.status(), StatusCode::OK, "{origin}");
    }
    Ok(())
}

#[tokio::test]
async fn bearer_tokens_fail_closed() -> TestResult {
    let server = Server::start().await?;
    for value in ["Bearer ", "Bearer", "bearer nope", "BEARER nope"] {
        let req = server
            .request(Method::GET, "/v1/missions")
            .header("authorization", value);
        assert_json_error(req, StatusCode::UNAUTHORIZED).await?;
    }
    Ok(())
}

#[tokio::test]
async fn agents_cannot_read_or_cancel_account_sign_in() -> TestResult {
    let server = Server::start().await?;
    let started: Value = server
        .request(Method::POST, "/v1/accounts/auth/start")
        .json(&json!({ "provider": "codex", "method": "device_oauth", "label": "Seat" }))
        .send()
        .await?
        .json()
        .await?;
    let flow = started["flow_id"].as_str().ok_or("flow id")?;
    let path = format!("/v1/accounts/auth/{flow}");
    for role in [ActorType::Captain, ActorType::Worker] {
        let token = server.mint(role)?;
        for (method, path) in [
            (Method::GET, path.as_str()),
            (Method::DELETE, path.as_str()),
            (Method::GET, "/v1/accounts/detect"),
        ] {
            let req = server.request(method, path).bearer_auth(&token);
            assert_json_error(req, StatusCode::FORBIDDEN).await?;
        }
    }
    let operator = server.request(Method::GET, &path).send().await?;
    assert_eq!(operator.status(), StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn only_one_concurrent_bootstrap_creates_an_owner() -> TestResult {
    let server = Server::start().await?;
    let attempt = |handle: &'static str| {
        server
            .request(Method::POST, "/v1/auth/bootstrap")
            .json(&json!({ "handle": handle, "password": "correct-horse-battery" }))
            .send()
    };
    let (a, b, c) = tokio::try_join!(attempt("ada"), attempt("bob"), attempt("cyd"))?;
    let mut statuses = [a.status(), b.status(), c.status()];
    statuses.sort();
    assert_eq!(
        statuses,
        [StatusCode::OK, StatusCode::CONFLICT, StatusCode::CONFLICT]
    );
    Ok(())
}

#[tokio::test]
async fn archiving_reaches_a_bearer_stream_that_carries_an_old_cookie() -> TestResult {
    let server = Server::start().await?;
    let mission = server.create_captain().await?;
    let token = server.mint(ActorType::Captain)?;
    let mut stream = server
        .request(Method::GET, "/v1/events")
        .bearer_auth(&token)
        .header("cookie", "helmroom_session=expired")
        .send()
        .await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let archived = server
        .request(Method::POST, &format!("/v1/missions/{mission}/archive"))
        .send()
        .await?;
    assert_eq!(archived.status(), StatusCode::OK);

    wait_for_event(&mut stream, "Archived Captain Nova").await
}

async fn wait_for_event(stream: &mut reqwest::Response, needle: &str) -> TestResult {
    let mut seen = String::new();
    while !seen.contains(needle) {
        let chunk = tokio::time::timeout(Duration::from_secs(5), stream.chunk()).await??;
        let chunk = chunk.ok_or("the stream ended early")?;
        seen.push_str(&String::from_utf8_lossy(&chunk));
    }
    Ok(())
}

#[tokio::test]
async fn account_changes_reach_other_open_consoles() -> TestResult {
    let server = Server::start().await?;
    let account = json!({ "provider": "codex", "label": "Seat", "auth_method": "api_key", "secret_value": "sk-test" });
    let created: Value = server
        .request(Method::POST, "/v1/accounts")
        .json(&account)
        .send()
        .await?
        .json()
        .await?;
    let path = format!(
        "/v1/accounts/{}",
        created["id"].as_str().ok_or("account id")?
    );
    for (method, path, body) in [
        (Method::PATCH, path.as_str(), json!({ "label": "Renamed" })),
        (Method::DELETE, path.as_str(), Value::Null),
        (Method::POST, "/v1/accounts", account),
    ] {
        let mut stream = server.request(Method::GET, "/v1/events").send().await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let resp = server.request(method, path).json(&body).send().await?;
        assert_eq!(resp.status(), StatusCode::OK);
        wait_for_event(&mut stream, "event: usage.updated").await?;
    }
    Ok(())
}

const TURN_ACTIONS: [&str; 3] = ["cancel-turn", "compact", "clear-context"];

#[tokio::test]
async fn agents_only_control_turns_context_and_profiles_they_own() -> TestResult {
    let server = Server::start().await?;
    let (mine, other) = (
        server.create_captain().await?,
        server.create_captain().await?,
    );
    let parent = server.spawn_worker(&mine, None).await?;
    let own = server.spawn_worker(&mine, Some(&parent)).await?;
    let child = server.spawn_worker(&mine, Some(&own)).await?;
    let foreign = server.spawn_worker(&other, None).await?;
    let captain = server.mint_for(ActorType::Captain, Some(&mine), None)?;
    let crewmate = server.mint_for(ActorType::Worker, Some(&mine), Some(&own))?;

    let denied = [
        (&captain, format!("/v1/missions/{other}")),
        (&captain, format!("/v1/workers/{foreign}")),
        (&crewmate, format!("/v1/missions/{other}")),
        (&crewmate, format!("/v1/workers/{foreign}")),
        (&crewmate, format!("/v1/missions/{mine}")),
        (&crewmate, format!("/v1/workers/{parent}")),
    ];
    let profile = json!({ "provider": "codex", "model": "", "reasoning_effort": "low" });
    for (token, node) in &denied {
        for action in TURN_ACTIONS {
            let req = server
                .request(Method::POST, &format!("{node}/{action}"))
                .bearer_auth(token);
            assert_json_error(req, StatusCode::FORBIDDEN).await?;
        }
        let req = server
            .request(Method::PATCH, &format!("{node}/profile"))
            .bearer_auth(token)
            .json(&profile);
        assert_json_error(req, StatusCode::FORBIDDEN).await?;
    }

    let allowed = [
        (&captain, format!("/v1/missions/{mine}")),
        (&captain, format!("/v1/workers/{child}")),
        (&crewmate, format!("/v1/workers/{own}")),
        (&crewmate, format!("/v1/workers/{child}")),
    ];
    for (token, node) in &allowed {
        for action in TURN_ACTIONS {
            let status = server
                .request(Method::POST, &format!("{node}/{action}"))
                .bearer_auth(token)
                .send()
                .await?
                .status();
            assert_ne!(status, StatusCode::FORBIDDEN, "{node}/{action}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_captain_cannot_be_created_in_a_missing_project() -> TestResult {
    let server = Server::start().await?;
    let req = server.request(Method::POST, "/v1/missions").json(&json!({
        "title": "Nova", "goal": "", "repo_path": "", "target_branch": null,
        "captain_provider": "claude", "captain_name": "Nova", "project_id": "p-00000000"
    }));
    assert_json_error(req, StatusCode::NOT_FOUND).await?;
    assert_eq!(
        server.state.store.list_missions(&Principal::operator(
            WorkspaceId::default_workspace(),
            "test"
        ))?,
        []
    );
    Ok(())
}
