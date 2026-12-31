//! A whole Helmroom daemon on a loopback port, for tests that go through its HTTP API.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use helmroom_core::contract::{PROTOCOL_HEADER, PROTOCOL_VERSION};
use helmroom_core::provider::ProviderPlan;
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::CaptainStore;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;

pub struct Daemon {
    pub url: String,
    pub state: Arc<AppState>,
    pub client: reqwest::Client,
    pub tmp: tempfile::TempDir,
    shutdown_tx: watch::Sender<bool>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }
}

/// Starts a daemon whose requests without a token count as the human operator, as on a fresh install.
pub async fn start(mode: RuntimeMode) -> Daemon {
    let tmp = tempfile::tempdir().expect("temp dir");
    let store = Arc::new(CaptainStore::open(tmp.path().join("captain.db")).expect("open store"));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let url = format!("http://{addr}");
    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), mode, url.clone()));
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
        .expect("app state"),
    );
    // why: a login file is looked for under the home folder, and no test may come near the real one; a test that needs a home hands in a temp folder
    state.sandboxes.set_host_env_lookup(Arc::new(|name| {
        if matches!(name, "HOME" | "USERPROFILE") {
            None
        } else {
            std::env::var_os(name)
        }
    }));
    // why: which launcher a CLI login is judged by depends on what is installed, and no test may hang on that; here every provider's own program is one that is not installed
    state
        .sandboxes
        .set_cli_program_lookup(Arc::new(|_: ProviderPlan| None::<PathBuf>));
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
    Daemon {
        url,
        state,
        client: reqwest::Client::new(),
        tmp,
        shutdown_tx,
    }
}

impl Daemon {
    pub fn data_dir(&self) -> &Path {
        self.tmp.path()
    }

    /// Sends one request and returns the status with the body, both as text and parsed.
    pub async fn call_raw(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> (StatusCode, String) {
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.url))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string());
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send().await.expect("request");
        let status = response.status();
        (status, response.text().await.expect("body"))
    }

    pub async fn call(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> (StatusCode, Value) {
        let (status, text) = self.call_raw(method, path, token, body).await;
        let parsed = serde_json::from_str(&text).unwrap_or(Value::String(text));
        (status, parsed)
    }

    pub async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.call(Method::GET, path, None, None).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> (StatusCode, Value) {
        self.call(Method::POST, path, None, Some(body)).await
    }

    pub async fn patch(&self, path: &str, body: &Value) -> (StatusCode, Value) {
        self.call(Method::PATCH, path, None, Some(body)).await
    }

    /// A token for a Captain, or for one of its crewmates when `worker_id` is given.
    pub async fn mint(&self, mission_id: &str, worker_id: Option<&str>) -> String {
        let role = if worker_id.is_some() {
            "worker"
        } else {
            "captain"
        };
        let (status, body) = self
            .post(
                "/v1/auth/tokens",
                &json!({
                    "label": format!("{role}-qa"),
                    "role": role,
                    "mission_id": mission_id,
                    "worker_id": worker_id,
                }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "mint {role} token: {body}");
        body["token"].as_str().expect("token").to_string()
    }

    /// Creates a profile as the operator and returns it.
    pub async fn create_profile(&self, body: &Value) -> Value {
        let (status, profile) = self.post("/v1/sandboxes/profiles", body).await;
        assert_eq!(status, StatusCode::CREATED, "create profile: {profile}");
        profile
    }

    pub async fn create_mission(&self, name: &str, sandbox_profile_id: Option<&str>) -> Value {
        let (status, mission) = self
            .post(
                "/v1/missions",
                &json!({
                    "captain_name": name,
                    "captain_avatar": "compass",
                    "title": name,
                    "goal": "Exercise sandboxes",
                    "repo_path": "",
                    "captain_provider": "claude",
                    "captain_model": "claude-sonnet-4-6",
                    "captain_reasoning": "low",
                    "sandbox_profile_id": sandbox_profile_id,
                }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "create mission: {mission}");
        mission
    }

    /// Connects a Claude seat that runs `cli_path` and carries an explicit token.
    pub async fn register_claude_seat(&self, cli_path: &Path, secret: &str) {
        let (status, body) = self
            .post(
                "/v1/accounts",
                &json!({
                    "provider": "claude",
                    "label": "Sandbox QA seat",
                    "auth_method": "setup_token",
                    "workspace_ref": "",
                    "cli_command": cli_path.display().to_string(),
                    "config_dir": "",
                    "env_var_name": "CLAUDE_CODE_OAUTH_TOKEN",
                    "secret_value": secret,
                    "is_default": true,
                }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "register seat: {body}");
    }

    pub async fn send_chat(&self, mission_id: &str, worker_id: Option<&str>, text: &str) {
        let (status, body) = self
            .post(
                "/v1/chat",
                &json!({
                    "mission_id": mission_id,
                    "target_worker_id": worker_id,
                    "body": text,
                }),
            )
            .await;
        assert!(status.is_success(), "send chat: {status} {body}");
    }

    /// The text of every chat message in a room, oldest first.
    pub async fn chat_bodies(&self, mission_id: &str, worker_id: Option<&str>) -> Vec<String> {
        let path = match worker_id {
            Some(worker) => format!("/v1/chat?mission_id={mission_id}&worker_id={worker}"),
            None => format!("/v1/chat?mission_id={mission_id}"),
        };
        let (status, body) = self.get(&path).await;
        assert_eq!(status, StatusCode::OK, "list chat: {body}");
        body["messages"]
            .as_array()
            .map(|messages| {
                messages
                    .iter()
                    .filter_map(|message| message["body"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub async fn instances(&self, mission_id: &str) -> Vec<Value> {
        let (status, body) = self
            .get(&format!("/v1/sandboxes/instances?mission_id={mission_id}"))
            .await;
        assert_eq!(status, StatusCode::OK, "list instances: {body}");
        body["instances"].as_array().cloned().unwrap_or_default()
    }

    pub fn shared_dir(&self, mission_id: &str) -> PathBuf {
        let id = helmroom_core::types::MissionId::parse(mission_id).expect("mission id");
        self.state.store.shared_workspace_dir(&id)
    }
}

/// Polls `check` until it returns a value or `timeout` passes.
pub async fn wait_for<T, F, Fut>(what: &str, timeout: Duration, mut check: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(found) = check().await {
            return found;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Every file under `dir`, read whole. For checks that some bytes are nowhere on disk.
pub fn read_all_files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => pending.push(path),
                Ok(kind) if kind.is_file() => {
                    if let Ok(bytes) = std::fs::read(&path) {
                        out.push((path, bytes));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

pub fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}
