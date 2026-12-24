use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use helmroom_core::auth::Principal;
use helmroom_core::clock::{Clock, SystemClock};
use helmroom_core::contract::{
    AuthFlowStatusResponse, CompleteProviderAuthRequest, CreateAccountRequest,
    StartProviderAuthRequest,
};
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::platform::user_home_dir;
use helmroom_core::provider::ProviderPlan;
use helmroom_core::types::{ProviderAccount, UsageBucket, WorkspaceId};
use helmroom_store::{AccountProbeUpdate, CaptainStore, extract_workspace_ref};
use parking_lot::Mutex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, BufReader as TokioBufReader};

use crate::live_probe;
use crate::supervisor::{
    RuntimeMode, is_legacy_regex_grok_binary, provider_command, resolve_cli_binary_for_plan,
    resolve_cli_command,
};

const FLOW_TTL_SECS: u64 = 900;
const MAX_ACTIVE_FLOWS: usize = 64;

pub const CODEX_OAUTH_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const CODEX_DEVICE_USERCODE_URL: &str = "https://auth.openai.com/api/accounts/deviceauth/usercode";
const CODEX_DEVICE_TOKEN_URL: &str = "https://auth.openai.com/api/accounts/deviceauth/token";
pub const CODEX_OAUTH_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
const CODEX_DEVICE_VERIFY_URL: &str = "https://auth.openai.com/codex/device";
const CODEX_DEVICE_REDIRECT_URI: &str = "https://auth.openai.com/deviceauth/callback";

const GEMINI_OAUTH_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const GEMINI_OAUTH_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const GEMINI_MANUAL_REDIRECT_URI: &str = "https://codeassist.google.com/authcode";
const GEMINI_UPSTREAM_OAUTH_URL: &str = "https://raw.githubusercontent.com/google-gemini/gemini-cli/main/packages/core/src/code_assist/oauth2.ts";
const GEMINI_OAUTH_SCOPES: &str = "https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/userinfo.email https://www.googleapis.com/auth/userinfo.profile";
const MAX_GEMINI_SOURCE_SCAN_BYTES: u64 = 24 * 1024 * 1024;

#[derive(Debug, Clone)]
struct ActiveAuthFlow {
    flow_id: String,
    workspace_id: WorkspaceId,
    principal: Principal,
    provider: ProviderPlan,
    method: String,
    label: String,
    label_is_auto: bool,
    workspace_ref: String,
    cli_command: String,
    config_dir: String,
    redirect_uri: Option<String>,
    state: String,
    device_code: Option<String>,
    verification_url: Option<String>,
    captured_token: Option<String>,
    code_verifier: Option<String>,
    status_detail: String,
    account: Option<ProviderAccount>,
    cancel_tx: Option<tokio::sync::watch::Sender<bool>>,
    created_at: Instant,
}

impl ActiveAuthFlow {
    fn to_response(&self) -> AuthFlowStatusResponse {
        AuthFlowStatusResponse {
            flow_id: self.flow_id.clone(),
            provider: self.provider,
            method: self.method.clone(),
            state: self.state.clone(),
            device_code: self.device_code.clone(),
            verification_url: self.verification_url.clone(),
            captured_token: self.captured_token.clone(),
            status_detail: self.status_detail.clone(),
            account: self.account.clone(),
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct AuthFlowManager {
    flows: Arc<Mutex<HashMap<String, ActiveAuthFlow>>>,
}

impl AuthFlowManager {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn prune_locked(map: &mut HashMap<String, ActiveAuthFlow>) {
        let ttl = Duration::from_secs(FLOW_TTL_SECS);
        map.retain(|_, flow| {
            let keep = flow.created_at.elapsed() < ttl;
            if !keep && let Some(ref tx) = flow.cancel_tx {
                let _ = tx.send(true);
            }
            keep
        });
        if map.len() >= MAX_ACTIVE_FLOWS
            && let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, f)| f.created_at)
                .map(|(k, _)| k.clone())
            && let Some(removed) = map.remove(&oldest_key)
            && let Some(tx) = removed.cancel_tx
        {
            let _ = tx.send(true);
        }
    }

    pub fn get_flow(
        &self,
        workspace_id: &WorkspaceId,
        flow_id: &str,
    ) -> Result<AuthFlowStatusResponse, CaptainError> {
        let mut map = self.flows.lock();
        Self::prune_locked(&mut map);
        let flow = map.get(flow_id).ok_or_else(|| {
            CaptainError::new(
                ErrorCode::NotFound,
                format!("Auth flow '{flow_id}' not found or expired."),
                "Start a fresh sign-in flow from Settings -> Plans & Usage.",
            )
        })?;
        if &flow.workspace_id != workspace_id {
            return Err(CaptainError::new(
                ErrorCode::Forbidden,
                "Auth flow belongs to another workspace.",
                "Use a token scoped to the same workspace.",
            ));
        }
        Ok(flow.to_response())
    }

    pub fn cancel_flow(
        &self,
        workspace_id: &WorkspaceId,
        flow_id: &str,
    ) -> Result<(), CaptainError> {
        let mut map = self.flows.lock();
        Self::prune_locked(&mut map);
        if let Some(flow) = map.get(flow_id)
            && &flow.workspace_id != workspace_id
        {
            return Err(CaptainError::new(
                ErrorCode::Forbidden,
                "Auth flow belongs to another workspace.",
                "Use a token scoped to the same workspace.",
            ));
        }
        if let Some(removed) = map.remove(flow_id)
            && let Some(tx) = removed.cancel_tx
        {
            let _ = tx.send(true);
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    pub async fn start_flow(
        &self,
        store: Arc<CaptainStore>,
        mode: RuntimeMode,
        daemon_origin: &str,
        principal: Principal,
        req: &StartProviderAuthRequest,
    ) -> Result<AuthFlowStatusResponse, CaptainError> {
        let flow_id = random_flow_id()?;
        let label_is_auto = req.label.trim().is_empty();
        let label = next_seat_label(&store, &principal.workspace_id, req.provider, &req.label);
        let method = req.method.trim().to_ascii_lowercase();
        let workspace_ref = extract_workspace_ref(req.provider, &req.workspace_ref);

        match (req.provider, method.as_str()) {
            (ProviderPlan::Claude, _) => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "Claude connects via Setup Token only.",
                "Generate a sk-ant-oat01-... token with your Claude CLI setup-token command and submit it to POST /v1/accounts.",
            )),
            (ProviderPlan::Codex, "device_oauth") => {
                let is_demo = mode == RuntimeMode::SimulatedDemo;
                let config_dir = if is_demo {
                    format!("~/.helmroom/profiles/codex/{flow_id}")
                } else {
                    store
                        .prepare_managed_profile_dir(ProviderPlan::Codex, &flow_id)?
                        .display()
                        .to_string()
                };

                if is_demo {
                    let flow = ActiveAuthFlow {
                        flow_id: flow_id.clone(),
                        workspace_id: principal.workspace_id.clone(),
                        principal,
                        provider: ProviderPlan::Codex,
                        method: "device_oauth".to_string(),
                        label,
                        label_is_auto,
                        workspace_ref,
                        cli_command: req.cli_command.trim().to_string(),
                        config_dir,
                        redirect_uri: None,
                        state: "waiting".to_string(),
                        device_code: Some("WDJB-MJHT".to_string()),
                        verification_url: Some(CODEX_DEVICE_VERIFY_URL.to_string()),
                        captured_token: None,
                        code_verifier: None,
                        status_detail: "Waiting for Codex".to_string(),
                        account: None,
                        cancel_tx: None,
                        created_at: Instant::now(),
                    };
                    let resp = flow.to_response();
                    {
                        let mut map = self.flows.lock();
                        Self::prune_locked(&mut map);
                        map.insert(flow_id, flow);
                    }
                    return Ok(resp);
                }

                let http = build_oauth_http_client(12)?;
                let resp = http
                    .post(CODEX_DEVICE_USERCODE_URL)
                    .header("accept", "application/json")
                    .json(&json!({ "client_id": CODEX_OAUTH_CLIENT_ID }))
                    .send()
                    .await
                    .map_err(|err| {
                        CaptainError::new(
                            ErrorCode::ProviderUnavailable,
                            format!("Could not reach auth.openai.com for a device code: {err}"),
                            "Check your internet connection and try again.",
                        )
                    })?;
                if !resp.status().is_success() {
                    let status = resp.status();
                    return Err(CaptainError::new(
                        ErrorCode::ProviderUnavailable,
                        format!("OpenAI device code request failed with HTTP {status}."),
                        "Retry in a moment or verify device code login is enabled on your ChatGPT workspace.",
                    ));
                }
                let body: Value = resp.json().await.map_err(|err| {
                    CaptainError::new(
                        ErrorCode::ProviderUnavailable,
                        format!("Invalid response from auth.openai.com: {err}"),
                        "Retry device code login.",
                    )
                })?;
                let device_auth_id = body
                    .get("device_auth_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CaptainError::new(
                            ErrorCode::ProviderUnavailable,
                            "OpenAI device code response did not include device_auth_id.",
                            "Retry device code login.",
                        )
                    })?
                    .to_string();
                let user_code = body
                    .get("user_code")
                    .or_else(|| body.get("usercode"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CaptainError::new(
                            ErrorCode::ProviderUnavailable,
                            "OpenAI device code response did not include user_code.",
                            "Retry device code login.",
                        )
                    })?
                    .to_string();
                let poll_interval = parse_json_u64(body.get("interval"))
                    .unwrap_or(5)
                    .clamp(5, 30);

                let flow = ActiveAuthFlow {
                    flow_id: flow_id.clone(),
                    workspace_id: principal.workspace_id.clone(),
                    principal,
                    provider: ProviderPlan::Codex,
                    method: "device_oauth".to_string(),
                    label,
                    label_is_auto,
                    workspace_ref,
                    cli_command: req.cli_command.trim().to_string(),
                    config_dir: config_dir.clone(),
                    redirect_uri: None,
                    state: "waiting".to_string(),
                    device_code: Some(user_code.clone()),
                    verification_url: Some(CODEX_DEVICE_VERIFY_URL.to_string()),
                    captured_token: None,
                    code_verifier: None,
                    status_detail: "Waiting for Codex".to_string(),
                    account: None,
                    cancel_tx: None,
                    created_at: Instant::now(),
                };
                let out = flow.to_response();
                {
                    let mut map = self.flows.lock();
                    Self::prune_locked(&mut map);
                    map.insert(flow_id.clone(), flow);
                }
                self.spawn_codex_device_poller(
                    store,
                    flow_id,
                    config_dir,
                    device_auth_id,
                    user_code,
                    poll_interval,
                );
                Ok(out)
            }
            (ProviderPlan::Codex, _) => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "Codex connects via Device Code only.",
                "Start a device_oauth flow from Settings -> Plans & Usage.",
            )),
            (ProviderPlan::Gemini, "browser_oauth" | "headless_oauth") => {
                let is_demo = mode == RuntimeMode::SimulatedDemo;
                let config_dir = if is_demo {
                    format!("~/.helmroom/profiles/gemini/{flow_id}")
                } else {
                    store
                        .prepare_managed_profile_dir(ProviderPlan::Gemini, &flow_id)?
                        .display()
                        .to_string()
                };
                let (verifier, challenge) = generate_pkce_pair()?;
                let loopback = normalize_loopback_origin(daemon_origin);
                let redirect_uri = if method == "headless_oauth" {
                    GEMINI_MANUAL_REDIRECT_URI.to_string()
                } else {
                    format!("{loopback}/v1/accounts/oauth/gemini/callback")
                };

                let client_id = if is_demo {
                    "captain-demo-gemini-client.apps.googleusercontent.com".to_string()
                } else {
                    resolve_gemini_oauth_client_async(&store).await?.0
                };

                let auth_url = url::Url::parse_with_params(
                    GEMINI_OAUTH_AUTH_URL,
                    &[
                        ("client_id", client_id.as_str()),
                        ("redirect_uri", redirect_uri.as_str()),
                        ("response_type", "code"),
                        ("scope", GEMINI_OAUTH_SCOPES),
                        ("access_type", "offline"),
                        ("prompt", "consent"),
                        ("state", flow_id.as_str()),
                        ("code_challenge", challenge.as_str()),
                        ("code_challenge_method", "S256"),
                    ],
                )
                .map_err(|err| {
                    CaptainError::new(
                        ErrorCode::Internal,
                        format!("Failed to build Google OAuth URL: {err}"),
                        "Check daemon_url configuration.",
                    )
                })?;

                let detail = if method == "headless_oauth" {
                    "Open the Google link, sign in, and paste the authorization code below."
                        .to_string()
                } else {
                    "Waiting for Google sign-in".to_string()
                };

                let flow = ActiveAuthFlow {
                    flow_id: flow_id.clone(),
                    workspace_id: principal.workspace_id.clone(),
                    principal,
                    provider: ProviderPlan::Gemini,
                    method,
                    label,
                    label_is_auto,
                    workspace_ref,
                    cli_command: req.cli_command.trim().to_string(),
                    config_dir,
                    redirect_uri: Some(redirect_uri),
                    state: "waiting".to_string(),
                    device_code: None,
                    verification_url: Some(auth_url.to_string()),
                    captured_token: None,
                    code_verifier: Some(verifier),
                    status_detail: detail,
                    account: None,
                    cancel_tx: None,
                    created_at: Instant::now(),
                };
                let resp = flow.to_response();
                {
                    let mut map = self.flows.lock();
                    Self::prune_locked(&mut map);
                    map.insert(flow_id, flow);
                }
                Ok(resp)
            }
            (ProviderPlan::Grok, "browser_oauth" | "device_oauth") => {
                let is_demo = mode == RuntimeMode::SimulatedDemo;
                let config_dir = if is_demo {
                    format!("~/.helmroom/profiles/grok/{flow_id}")
                } else {
                    store
                        .prepare_managed_profile_dir(ProviderPlan::Grok, &flow_id)?
                        .display()
                        .to_string()
                };

                if is_demo {
                    let flow = ActiveAuthFlow {
                        flow_id: flow_id.clone(),
                        workspace_id: principal.workspace_id.clone(),
                        principal,
                        provider: ProviderPlan::Grok,
                        method: method.clone(),
                        label,
                        label_is_auto,
                        workspace_ref,
                        cli_command: req.cli_command.trim().to_string(),
                        config_dir,
                        redirect_uri: None,
                        state: "waiting".to_string(),
                        device_code: (method == "device_oauth").then(|| "GROK-4747".to_string()),
                        verification_url: Some("https://x.ai/auth/grok-demo".to_string()),
                        captured_token: None,
                        code_verifier: None,
                        status_detail: "Waiting for Grok sign-in".to_string(),
                        account: None,
                        cancel_tx: None,
                        created_at: Instant::now(),
                    };
                    let resp = flow.to_response();
                    {
                        let mut map = self.flows.lock();
                        Self::prune_locked(&mut map);
                        map.insert(flow_id, flow);
                    }
                    return Ok(resp);
                }

                let custom_cmd = req.cli_command.trim();
                let bin = if !custom_cmd.is_empty() {
                    let resolved = resolve_cli_command(custom_cmd).ok_or_else(|| {
                        CaptainError::new(
                            ErrorCode::ProviderUnavailable,
                            format!("Grok CLI command `{custom_cmd}` was not found."),
                            "Provide an executable path or command on PATH, or leave CLI command blank to use `grok`.",
                        )
                    })?;
                    if is_legacy_regex_grok_binary(&resolved) {
                        return Err(CaptainError::new(
                            ErrorCode::ProviderUnavailable,
                            format!(
                                "`{custom_cmd}` resolved to legacy regex grok, not Grok Build."
                            ),
                            format!(
                                "Install Grok Build with `{}` or point to `~/.grok/bin/grok`.",
                                ProviderPlan::Grok.install_hint()
                            ),
                        ));
                    }
                    resolved
                } else {
                    resolve_cli_binary_for_plan(ProviderPlan::Grok).ok_or_else(|| {
                        CaptainError::new(
                            ErrorCode::ProviderUnavailable,
                            "Grok Build CLI (`grok`) was not found.",
                            format!(
                                "Install it with `{}` (or set HELMROOM_GROK_BIN).",
                                ProviderPlan::Grok.install_hint()
                            ),
                        )
                    })?
                };

                let login_flag = if method == "device_oauth" {
                    "--device-auth"
                } else {
                    "--oauth"
                };
                let mut cmd = provider_command(&bin);
                cmd.args(["login", login_flag])
                    .env("GROK_HOME", &config_dir)
                    .env("BROWSER", "true")
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true);
                let mut child = cmd.spawn().map_err(|err| {
                    CaptainError::new(
                        ErrorCode::ProviderUnavailable,
                        format!("Could not start `grok login {login_flag}`: {err}"),
                        format!(
                            "Verify Grok Build CLI is installed (`{}`).",
                            ProviderPlan::Grok.install_hint()
                        ),
                    )
                })?;

                let (line_tx, mut line_rx) = tokio::sync::mpsc::channel::<String>(64);
                if let Some(stdout) = child.stdout.take() {
                    let tx = line_tx.clone();
                    tokio::spawn(async move {
                        let mut lines = TokioBufReader::new(stdout).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            if tx.send(line).await.is_err() {
                                break;
                            }
                        }
                    });
                }
                if let Some(stderr) = child.stderr.take() {
                    let tx = line_tx.clone();
                    tokio::spawn(async move {
                        let mut lines = TokioBufReader::new(stderr).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            if tx.send(line).await.is_err() {
                                break;
                            }
                        }
                    });
                }
                drop(line_tx);

                let mut verification_url: Option<String> = None;
                let mut device_code: Option<String> = None;
                let mut initial_lines: Vec<String> = Vec::new();
                let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                while verification_url.is_none() {
                    let now = tokio::time::Instant::now();
                    if now >= wait_deadline {
                        break;
                    }
                    match tokio::time::timeout(wait_deadline - now, line_rx.recv()).await {
                        Ok(Some(line)) => {
                            if verification_url.is_none() {
                                verification_url = extract_https_url(&line);
                            }
                            if device_code.is_none() {
                                device_code = extract_device_code_hint(&line);
                            }
                            let trimmed = line.trim();
                            if !trimmed.is_empty() && initial_lines.len() < 12 {
                                initial_lines.push(trimmed.to_string());
                            }
                        }
                        Ok(None) | Err(_) => break,
                    }
                }

                let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
                let detail = if verification_url.is_some() {
                    "Open the sign-in link in your browser to finish Grok authentication."
                        .to_string()
                } else {
                    "Waiting for Grok login link...".to_string()
                };
                let flow = ActiveAuthFlow {
                    flow_id: flow_id.clone(),
                    workspace_id: principal.workspace_id.clone(),
                    principal,
                    provider: ProviderPlan::Grok,
                    method: method.clone(),
                    label,
                    label_is_auto,
                    workspace_ref,
                    cli_command: custom_cmd.to_string(),
                    config_dir: config_dir.clone(),
                    redirect_uri: None,
                    state: "waiting".to_string(),
                    device_code,
                    verification_url,
                    captured_token: None,
                    code_verifier: None,
                    status_detail: detail,
                    account: None,
                    cancel_tx: Some(cancel_tx),
                    created_at: Instant::now(),
                };
                let resp = flow.to_response();
                {
                    let mut map = self.flows.lock();
                    Self::prune_locked(&mut map);
                    map.insert(flow_id.clone(), flow);
                }
                self.spawn_grok_login_waiter(
                    store,
                    flow_id,
                    bin,
                    config_dir,
                    method,
                    child,
                    line_rx,
                    cancel_rx,
                    initial_lines,
                );
                Ok(resp)
            }
            (ProviderPlan::OpenRouter, _) => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "OpenRouter connects via API Key only.",
                "Paste your OpenRouter API key (sk-or-v1-...) into POST /v1/accounts.",
            )),
            _ => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!(
                    "Unsupported auth flow '{}' for provider '{}'.",
                    req.method,
                    req.provider.display_name()
                ),
                "Use POST /v1/accounts for setup tokens, workspace keys, or API keys.",
            )),
        }
    }

    pub async fn complete_flow(
        &self,
        store: Arc<CaptainStore>,
        mode: RuntimeMode,
        principal: &Principal,
        flow_id: &str,
        req: &CompleteProviderAuthRequest,
    ) -> Result<AuthFlowStatusResponse, CaptainError> {
        let snapshot = {
            let mut map = self.flows.lock();
            Self::prune_locked(&mut map);
            let flow = map.get(flow_id).ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Auth flow '{flow_id}' not found or expired."),
                    "Start a new sign-in flow.",
                )
            })?;
            if flow.workspace_id != principal.workspace_id {
                return Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    "Auth flow belongs to another workspace.",
                    "Use a token scoped to the same workspace.",
                ));
            }
            if flow.state == "completed" {
                return Ok(flow.to_response());
            }
            flow.clone()
        };

        let final_label = if req.label.trim().is_empty() {
            snapshot.label.clone()
        } else {
            req.label.trim().to_string()
        };

        if mode == RuntimeMode::SimulatedDemo {
            let secret_val = match snapshot.provider {
                ProviderPlan::OpenRouter => "sk-or-v1-demo-pkce".to_string(),
                _ => String::new(),
            };
            let acc = store.create_provider_account(
                principal,
                &CreateAccountRequest {
                    provider: snapshot.provider,
                    label: final_label,
                    auth_method: snapshot.method.clone(),
                    workspace_ref: snapshot.workspace_ref.clone(),
                    cli_command: snapshot.cli_command.clone(),
                    config_dir: snapshot.config_dir.clone(),
                    env_var_name: String::new(),
                    secret_value: secret_val,
                    is_default: false,
                },
            )?;
            let upd = demo_fresh_snapshot(snapshot.provider, &snapshot.workspace_ref);
            let _ = store.update_account_probe_snapshot(&principal.workspace_id, &acc.id, &upd);
            let refreshed = store
                .list_provider_accounts(&principal.workspace_id, Some(snapshot.provider))
                .ok()
                .and_then(|list| list.into_iter().find(|a| a.id == acc.id))
                .unwrap_or(acc);
            return Ok(self.mark_completed(
                flow_id,
                refreshed,
                "Connected successfully.".to_string(),
            ));
        }

        let input = req.token_or_url.trim();
        match snapshot.provider {
            ProviderPlan::Codex => {
                let auth_file = PathBuf::from(&snapshot.config_dir).join("auth.json");
                if !auth_file.is_file() {
                    return Err(CaptainError::new(
                        ErrorCode::Conflict,
                        "Codex sign-in has not finished yet.",
                        "Approve the device code in your browser; Captain detects it automatically.",
                    ));
                }
                let acc = store.create_provider_account(
                    principal,
                    &CreateAccountRequest {
                        provider: ProviderPlan::Codex,
                        label: final_label,
                        auth_method: "device_oauth".to_string(),
                        workspace_ref: String::new(),
                        cli_command: snapshot.cli_command.clone(),
                        config_dir: snapshot.config_dir.clone(),
                        env_var_name: "CODEX_HOME".to_string(),
                        secret_value: String::new(),
                        is_default: false,
                    },
                )?;
                live_probe::refresh_accounts_live_api(&store, &principal.workspace_id).await;
                let refreshed = store
                    .list_provider_accounts(&principal.workspace_id, Some(ProviderPlan::Codex))
                    .ok()
                    .and_then(|list| list.into_iter().find(|a| a.id == acc.id))
                    .unwrap_or(acc);
                Ok(self.mark_completed(flow_id, refreshed, "Codex account connected.".to_string()))
            }
            ProviderPlan::Gemini => {
                let code = extract_query_param(input, "code").unwrap_or_else(|| input.to_string());
                if code.is_empty() {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Paste the Google authorization code shown after signing in.",
                        "Open the Google sign-in link, approve access, and paste the authorization code.",
                    ));
                }
                let custom_label = if req.label.trim().is_empty() {
                    None
                } else {
                    Some(req.label.trim().to_string())
                };
                let acc = self
                    .exchange_gemini_code(store, flow_id, &code, custom_label)
                    .await?;
                Ok(self.mark_completed(
                    flow_id,
                    acc,
                    "Gemini Google OAuth account connected.".to_string(),
                ))
            }
            ProviderPlan::Grok => {
                let auth_file = PathBuf::from(&snapshot.config_dir).join("auth.json");
                let whoami =
                    live_probe::probe_grok_whoami(None, Some(Path::new(&snapshot.config_dir)))
                        .await;
                if !auth_file.is_file() && whoami.is_err() {
                    return Err(CaptainError::new(
                        ErrorCode::Conflict,
                        "Grok sign-in has not finished yet.",
                        "Approve the sign-in link in your browser; Helmroom detects it automatically.",
                    ));
                }
                let chosen_label = if !req.label.trim().is_empty() {
                    req.label.trim().to_string()
                } else if snapshot.label_is_auto
                    && let Ok(ref info) = whoami
                    && !info.email.is_empty()
                {
                    info.email.chars().take(64).collect()
                } else {
                    final_label
                };
                let acc = store.create_provider_account(
                    principal,
                    &CreateAccountRequest {
                        provider: ProviderPlan::Grok,
                        label: chosen_label,
                        auth_method: snapshot.method.clone(),
                        workspace_ref: String::new(),
                        cli_command: snapshot.cli_command.clone(),
                        config_dir: snapshot.config_dir.clone(),
                        env_var_name: "GROK_HOME".to_string(),
                        secret_value: String::new(),
                        is_default: false,
                    },
                )?;
                live_probe::refresh_accounts_live_api(&store, &principal.workspace_id).await;
                let refreshed = store
                    .list_provider_accounts(&principal.workspace_id, Some(ProviderPlan::Grok))
                    .ok()
                    .and_then(|list| list.into_iter().find(|a| a.id == acc.id))
                    .unwrap_or(acc);
                Ok(self.mark_completed(flow_id, refreshed, "Grok account connected.".to_string()))
            }
            _ => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "This provider connects directly without a multi-step auth flow.",
                "Use POST /v1/accounts instead.",
            )),
        }
    }

    pub async fn handle_gemini_oauth_callback(
        &self,
        store: Arc<CaptainStore>,
        mode: RuntimeMode,
        flow_id: &str,
        code: &str,
    ) -> Result<ProviderAccount, CaptainError> {
        if mode == RuntimeMode::SimulatedDemo {
            let flow = {
                let map = self.flows.lock();
                map.get(flow_id).cloned().ok_or_else(|| {
                    CaptainError::new(
                        ErrorCode::NotFound,
                        "Gemini auth flow not found or expired.",
                        "Start Connect Gemini again from Settings.",
                    )
                })?
            };
            let resp = self
                .complete_flow(
                    store,
                    mode,
                    &flow.principal,
                    flow_id,
                    &CompleteProviderAuthRequest {
                        token_or_url: code.to_string(),
                        label: flow.label,
                    },
                )
                .await?;
            return resp.account.ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::Internal,
                    "Demo Gemini account creation returned no account.",
                    "Retry from Settings.",
                )
            });
        }
        let acc = self
            .exchange_gemini_code(store, flow_id, code, None)
            .await?;
        self.mark_completed(
            flow_id,
            acc.clone(),
            "Gemini Google OAuth account connected.".to_string(),
        );
        Ok(acc)
    }

    #[allow(clippy::too_many_lines)]
    async fn exchange_gemini_code(
        &self,
        store: Arc<CaptainStore>,
        flow_id: &str,
        code: &str,
        override_label: Option<String>,
    ) -> Result<ProviderAccount, CaptainError> {
        let flow = {
            let map = self.flows.lock();
            map.get(flow_id).cloned().ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::NotFound,
                    "Gemini OAuth flow expired or unknown.",
                    "Restart Connect Gemini from Settings.",
                )
            })?
        };
        if flow.state == "completed"
            && let Some(acc) = flow.account
        {
            return Ok(acc);
        }
        let verifier = flow.code_verifier.ok_or_else(|| {
            CaptainError::new(
                ErrorCode::InvalidInput,
                "Missing PKCE verifier for this Gemini auth flow.",
                "Restart Connect Gemini from Settings.",
            )
        })?;
        let redirect_uri = flow
            .redirect_uri
            .unwrap_or_else(|| GEMINI_MANUAL_REDIRECT_URI.to_string());
        let (client_id, client_secret) = resolve_gemini_oauth_client_async(&store).await?;

        let form_body = encode_form_urlencoded(&[
            ("grant_type", "authorization_code"),
            ("code", code.trim()),
            ("client_id", client_id.as_str()),
            ("client_secret", client_secret.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("code_verifier", verifier.as_str()),
        ]);

        let http = build_oauth_http_client(15)?;
        let resp = http
            .post(GEMINI_OAUTH_TOKEN_URL)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("accept", "application/json")
            .body(form_body)
            .send()
            .await
            .map_err(|err| {
                CaptainError::new(
                    ErrorCode::ProviderUnavailable,
                    format!("Google token exchange failed: {err}"),
                    "Check internet access and retry Gemini sign-in.",
                )
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            return Err(CaptainError::new(
                ErrorCode::ProviderUnavailable,
                format!("Google OAuth token exchange rejected with HTTP {status}."),
                "Start a fresh Google sign-in flow and try again.",
            ));
        }
        let body: Value = resp.json().await.map_err(|err| {
            CaptainError::new(
                ErrorCode::ProviderUnavailable,
                format!("Google OAuth returned invalid JSON: {err}"),
                "Start a fresh Google sign-in flow.",
            )
        })?;
        let access_token = body
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::ProviderUnavailable,
                    "Google OAuth response did not include an access_token.",
                    "Retry Google sign-in.",
                )
            })?;
        let refresh_token = body
            .get("refresh_token")
            .and_then(Value::as_str)
            .unwrap_or("");
        let id_token = body.get("id_token").and_then(Value::as_str).unwrap_or("");
        let scope = body
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or(GEMINI_OAUTH_SCOPES);
        let token_type = body
            .get("token_type")
            .and_then(Value::as_str)
            .unwrap_or("Bearer");
        let expires_in = body
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(3600);
        let now_ms = unix_now_millis();
        let expiry_date = now_ms.saturating_add(expires_in.saturating_mul(1000));

        let email = decode_jwt_payload(id_token)
            .and_then(|v| v.get("email").and_then(Value::as_str).map(str::to_string));

        let cfg_root = PathBuf::from(&flow.config_dir);
        let gemini_dir = cfg_root.join(".gemini");
        fs::create_dir_all(&gemini_dir).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed creating isolated Gemini profile folder: {err}"),
                "Check permissions on Helmroom data directory.",
            )
        })?;
        let creds_json = json!({
            "access_token": access_token,
            "refresh_token": refresh_token,
            "scope": scope,
            "token_type": token_type,
            "id_token": id_token,
            "expiry_date": expiry_date,
        });
        write_secure_json_file(&gemini_dir.join("oauth_creds.json"), &creds_json)?;
        let oauth_settings = json!({
            "security": { "auth": { "selectedType": "oauth-personal" } },
            "selectedAuthType": "oauth-personal"
        });
        write_secure_json_file(&gemini_dir.join("settings.json"), &oauth_settings)?;

        let chosen_label = if let Some(ov) = override_label {
            ov
        } else if flow.label_is_auto
            && let Some(em) = email
            && !em.trim().is_empty()
        {
            em.chars().take(64).collect()
        } else {
            flow.label
        };

        let acc = store.create_provider_account(
            &flow.principal,
            &CreateAccountRequest {
                provider: ProviderPlan::Gemini,
                label: chosen_label,
                auth_method: flow.method,
                workspace_ref: flow.workspace_ref,
                cli_command: flow.cli_command,
                config_dir: flow.config_dir,
                env_var_name: "GEMINI_CLI_HOME".to_string(),
                secret_value: String::new(),
                is_default: false,
            },
        )?;
        live_probe::refresh_accounts_live_api(&store, &flow.workspace_id).await;
        let refreshed = store
            .list_provider_accounts(&flow.workspace_id, Some(ProviderPlan::Gemini))
            .ok()
            .and_then(|list| list.into_iter().find(|a| a.id == acc.id))
            .unwrap_or(acc);
        Ok(refreshed)
    }

    #[allow(clippy::too_many_lines)]
    fn spawn_codex_device_poller(
        &self,
        store: Arc<CaptainStore>,
        flow_id: String,
        config_dir: String,
        device_auth_id: String,
        user_code: String,
        poll_interval_secs: u64,
    ) {
        let flows = Arc::clone(&self.flows);
        tokio::spawn(async move {
            let Ok(http) = build_oauth_http_client(15) else {
                return;
            };
            let deadline = Instant::now() + Duration::from_secs(FLOW_TTL_SECS);
            let mut interval = poll_interval_secs.clamp(5, 30);

            while Instant::now() < deadline {
                tokio::time::sleep(Duration::from_secs(interval)).await;
                let still_waiting = {
                    let map = flows.lock();
                    map.get(&flow_id).is_some_and(|f| f.state == "waiting")
                };
                if !still_waiting {
                    return;
                }

                let poll_resp = http
                    .post(CODEX_DEVICE_TOKEN_URL)
                    .header("accept", "application/json")
                    .json(&json!({
                        "device_auth_id": device_auth_id,
                        "user_code": user_code
                    }))
                    .send()
                    .await;

                let Ok(resp) = poll_resp else {
                    continue;
                };
                let status = resp.status();
                if status.as_u16() == 403 || status.as_u16() == 404 {
                    continue;
                }
                if status.as_u16() == 429 {
                    interval = (interval + 3).min(30);
                    continue;
                }
                if !status.is_success() {
                    let mut map = flows.lock();
                    if let Some(f) = map.get_mut(&flow_id)
                        && f.state == "waiting"
                    {
                        f.state = "failed".to_string();
                        f.status_detail = format!(
                            "Codex device authorization expired or rejected (HTTP {status})."
                        );
                    }
                    return;
                }

                let Ok(token_auth) = resp.json::<Value>().await else {
                    continue;
                };
                let Some(auth_code) = token_auth
                    .get("authorization_code")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let Some(code_verifier) = token_auth
                    .get("code_verifier")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };

                let form_body = encode_form_urlencoded(&[
                    ("grant_type", "authorization_code"),
                    ("code", auth_code),
                    ("redirect_uri", CODEX_DEVICE_REDIRECT_URI),
                    ("client_id", CODEX_OAUTH_CLIENT_ID),
                    ("code_verifier", code_verifier),
                ]);
                let exchange = http
                    .post(CODEX_OAUTH_TOKEN_URL)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .header("accept", "application/json")
                    .body(form_body)
                    .send()
                    .await;

                let Ok(ex_resp) = exchange else {
                    let mut map = flows.lock();
                    if let Some(f) = map.get_mut(&flow_id) {
                        f.state = "failed".to_string();
                        f.status_detail =
                            "Failed reaching auth.openai.com/oauth/token.".to_string();
                    }
                    return;
                };
                if !ex_resp.status().is_success() {
                    let code_num = ex_resp.status();
                    let mut map = flows.lock();
                    if let Some(f) = map.get_mut(&flow_id) {
                        f.state = "failed".to_string();
                        f.status_detail =
                            format!("Codex token exchange failed with HTTP {code_num}.");
                    }
                    return;
                }
                let Ok(tokens) = ex_resp.json::<Value>().await else {
                    let mut map = flows.lock();
                    if let Some(f) = map.get_mut(&flow_id) {
                        f.state = "failed".to_string();
                        f.status_detail = "Codex token exchange returned invalid JSON.".to_string();
                    }
                    return;
                };

                let id_token = tokens
                    .get("id_token")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let access_token = tokens
                    .get("access_token")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let refresh_token = tokens
                    .get("refresh_token")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if access_token.is_empty() {
                    let mut map = flows.lock();
                    if let Some(f) = map.get_mut(&flow_id) {
                        f.state = "failed".to_string();
                        f.status_detail = "Codex token response missing access_token.".to_string();
                    }
                    return;
                }

                let claims = decode_jwt_payload(&id_token);
                let email = claims
                    .as_ref()
                    .and_then(|c| c.get("email").and_then(Value::as_str))
                    .map(str::to_string);
                let account_id = claims
                    .as_ref()
                    .and_then(|c| {
                        c.pointer("/https:~1~1api.openai.com~1auth/chatgpt_account_id")
                            .and_then(Value::as_str)
                    })
                    .map(str::to_string);

                let auth_json = json!({
                    "auth_mode": "chatgpt",
                    "OPENAI_API_KEY": Value::Null,
                    "tokens": {
                        "id_token": id_token,
                        "access_token": access_token,
                        "refresh_token": refresh_token,
                        "account_id": account_id,
                    },
                    "last_refresh": SystemClock.now().to_rfc3339(),
                });
                let auth_path = PathBuf::from(&config_dir).join("auth.json");
                if write_secure_json_file(&auth_path, &auth_json).is_err() {
                    let mut map = flows.lock();
                    if let Some(f) = map.get_mut(&flow_id) {
                        f.state = "failed".to_string();
                        f.status_detail =
                            "Could not save isolated Codex credentials to disk.".to_string();
                    }
                    return;
                }

                let meta = {
                    let map = flows.lock();
                    map.get(&flow_id).and_then(|f| {
                        if f.state == "completed" {
                            None
                        } else {
                            let label = if f.label_is_auto
                                && let Some(ref em) = email
                                && !em.trim().is_empty()
                            {
                                em.chars().take(64).collect()
                            } else {
                                f.label.clone()
                            };
                            Some((f.principal.clone(), label, f.cli_command.clone()))
                        }
                    })
                };
                if let Some((principal, label, cli_command)) = meta
                    && let Ok(acc) = store.create_provider_account(
                        &principal,
                        &CreateAccountRequest {
                            provider: ProviderPlan::Codex,
                            label,
                            auth_method: "device_oauth".to_string(),
                            workspace_ref: String::new(),
                            cli_command,
                            config_dir,
                            env_var_name: "CODEX_HOME".to_string(),
                            secret_value: String::new(),
                            is_default: false,
                        },
                    )
                {
                    live_probe::refresh_accounts_live_api(&store, &principal.workspace_id).await;
                    let refreshed = store
                        .list_provider_accounts(&principal.workspace_id, Some(ProviderPlan::Codex))
                        .ok()
                        .and_then(|list| list.into_iter().find(|a| a.id == acc.id))
                        .unwrap_or(acc);
                    let mut map = flows.lock();
                    if let Some(f) = map.get_mut(&flow_id) {
                        f.state = "completed".to_string();
                        f.account = Some(refreshed);
                        f.status_detail = "Codex account connected.".to_string();
                    }
                }
                return;
            }

            let mut map = flows.lock();
            if let Some(f) = map.get_mut(&flow_id)
                && f.state == "waiting"
            {
                f.state = "failed".to_string();
                f.status_detail =
                    "Device code expired. Reopen Connect Codex for a fresh code.".to_string();
            }
        });
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn spawn_grok_login_waiter(
        &self,
        store: Arc<CaptainStore>,
        flow_id: String,
        bin: PathBuf,
        config_dir: String,
        method: String,
        mut child: tokio::process::Child,
        mut line_rx: tokio::sync::mpsc::Receiver<String>,
        mut cancel_rx: tokio::sync::watch::Receiver<bool>,
        mut recent_lines: Vec<String>,
    ) {
        let flows = Arc::clone(&self.flows);
        tokio::spawn(async move {
            let deadline = tokio::time::sleep(Duration::from_secs(FLOW_TTL_SECS));
            tokio::pin!(deadline);
            let mut output_open = true;

            let exit_status = loop {
                tokio::select! {
                    biased;
                    changed = cancel_rx.changed() => {
                        if changed.is_err() || *cancel_rx.borrow() {
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            return;
                        }
                    }
                    // why: a closed channel is always ready, and in a biased select it would keep the exit status from ever being read
                    maybe_line = line_rx.recv(), if output_open => {
                        output_open = maybe_line.is_some();
                        if let Some(line) = maybe_line {
                            let url_opt = extract_https_url(&line);
                            let code_opt = extract_device_code_hint(&line);
                            let trimmed = line.trim();
                            if !trimmed.is_empty() && recent_lines.len() < 24 {
                                recent_lines.push(trimmed.to_string());
                            }
                            if url_opt.is_some() || code_opt.is_some() {
                                let mut map = flows.lock();
                                if let Some(f) = map.get_mut(&flow_id) && f.state == "waiting" {
                                    if f.verification_url.is_none() && url_opt.is_some() {
                                        f.verification_url = url_opt;
                                        f.status_detail = "Open the sign-in link in your browser to finish Grok authentication.".to_string();
                                    }
                                    if f.device_code.is_none() && code_opt.is_some() {
                                        f.device_code = code_opt;
                                    }
                                }
                            }
                        }
                    }
                    status = child.wait() => {
                        break status;
                    }
                    () = &mut deadline => {
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        let mut map = flows.lock();
                        if let Some(f) = map.get_mut(&flow_id) && f.state == "waiting" {
                            f.state = "failed".to_string();
                            f.status_detail = "Grok sign-in timed out. Start a fresh login flow.".to_string();
                        }
                        return;
                    }
                }
            };

            let succeeded = exit_status
                .as_ref()
                .is_ok_and(std::process::ExitStatus::success);
            if !succeeded {
                let err_hint = recent_lines
                    .iter()
                    .rev()
                    .find(|l| !l.starts_with("http"))
                    .cloned()
                    .unwrap_or_else(|| "Grok login did not complete.".to_string());
                let mut map = flows.lock();
                if let Some(f) = map.get_mut(&flow_id)
                    && f.state == "waiting"
                {
                    f.state = "failed".to_string();
                    f.status_detail = err_hint;
                }
                return;
            }

            let whoami =
                live_probe::probe_grok_whoami(Some(&bin), Some(Path::new(&config_dir))).await;
            let email = whoami
                .as_ref()
                .ok()
                .map(|w| w.email.clone())
                .unwrap_or_default();

            let meta = {
                let map = flows.lock();
                map.get(&flow_id).and_then(|f| {
                    if f.state == "completed" {
                        None
                    } else {
                        let chosen = if f.label_is_auto && !email.trim().is_empty() {
                            email.chars().take(64).collect()
                        } else {
                            f.label.clone()
                        };
                        Some((f.principal.clone(), chosen, f.cli_command.clone()))
                    }
                })
            };

            if let Some((principal, chosen_label, cli_command)) = meta
                && let Ok(acc) = store.create_provider_account(
                    &principal,
                    &CreateAccountRequest {
                        provider: ProviderPlan::Grok,
                        label: chosen_label,
                        auth_method: method,
                        workspace_ref: String::new(),
                        cli_command,
                        config_dir,
                        env_var_name: "GROK_HOME".to_string(),
                        secret_value: String::new(),
                        is_default: false,
                    },
                )
            {
                live_probe::refresh_accounts_live_api(&store, &principal.workspace_id).await;
                let refreshed = store
                    .list_provider_accounts(&principal.workspace_id, Some(ProviderPlan::Grok))
                    .ok()
                    .and_then(|list| list.into_iter().find(|a| a.id == acc.id))
                    .unwrap_or(acc);
                let mut map = flows.lock();
                if let Some(f) = map.get_mut(&flow_id) {
                    f.state = "completed".to_string();
                    f.account = Some(refreshed);
                    f.status_detail = "Grok account connected.".to_string();
                }
            }
        });
    }

    fn mark_completed(
        &self,
        flow_id: &str,
        account: ProviderAccount,
        detail: String,
    ) -> AuthFlowStatusResponse {
        let mut map = self.flows.lock();
        if let Some(flow) = map.get_mut(flow_id) {
            flow.state = "completed".to_string();
            flow.status_detail = detail;
            flow.account = Some(account);
            flow.captured_token = None;
            flow.code_verifier = None;
            return flow.to_response();
        }
        AuthFlowStatusResponse {
            flow_id: flow_id.to_string(),
            provider: account.provider,
            method: account.auth_method.clone(),
            state: "completed".to_string(),
            device_code: None,
            verification_url: None,
            captured_token: None,
            status_detail: detail,
            account: Some(account),
        }
    }
}

pub async fn resolve_gemini_oauth_client_async(
    store: &CaptainStore,
) -> Result<(String, String), CaptainError> {
    let env_cid = std::env::var("HELMROOM_GEMINI_OAUTH_CLIENT_ID")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("CAPTAIN_GEMINI_OAUTH_CLIENT_ID").ok());
    let env_csec = std::env::var("HELMROOM_GEMINI_OAUTH_CLIENT_SECRET")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("CAPTAIN_GEMINI_OAUTH_CLIENT_SECRET").ok());
    if let (Some(id), Some(secret)) = (env_cid, env_csec) {
        let cid = id.trim().to_string();
        let csec = secret.trim().to_string();
        if !cid.is_empty() && !csec.is_empty() {
            return Ok((cid, csec));
        }
    }

    let cache_path = store
        .profiles_root_dir()
        .join("gemini")
        .join(".oauth_client.json");
    if let Ok(raw) = fs::read_to_string(&cache_path)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
        && let (Some(cid), Some(csec)) = (
            val.get("client_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            val.get("client_secret")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        )
    {
        return Ok((cid.to_string(), csec.to_string()));
    }

    if let Some(pair) = resolve_gemini_oauth_client_local() {
        let _ = write_secure_json_file(
            &cache_path,
            &json!({ "client_id": pair.0, "client_secret": pair.1 }),
        );
        return Ok(pair);
    }

    let offline_mode = std::env::var("HELMROOM_OFFLINE")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| std::env::var("CAPTAIN_OFFLINE").ok())
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    if !offline_mode
        && let Ok(http) = build_oauth_http_client(10)
        && let Ok(resp) = http.get(GEMINI_UPSTREAM_OAUTH_URL).send().await
        && resp.status().is_success()
        && let Ok(body) = resp.text().await
        && let Some(pair) = extract_gemini_oauth_pair_from_text(&body)
    {
        let _ = write_secure_json_file(
            &cache_path,
            &json!({ "client_id": pair.0, "client_secret": pair.1 }),
        );
        return Ok(pair);
    }

    Err(CaptainError::new(
        ErrorCode::ProviderUnavailable,
        "Could not resolve Gemini OAuth client configuration.",
        "Check internet access or set HELMROOM_GEMINI_OAUTH_CLIENT_ID and HELMROOM_GEMINI_OAUTH_CLIENT_SECRET.",
    ))
}

fn resolve_gemini_oauth_client_local() -> Option<(String, String)> {
    let mut candidates = Vec::new();
    if let Some(bin) = resolve_cli_binary_for_plan(ProviderPlan::Gemini) {
        collect_gemini_oauth_candidates_from_bin(&bin, &mut candidates);
    }

    let mut node_roots: Vec<PathBuf> = vec![
        PathBuf::from("/usr/local/lib/node_modules"),
        PathBuf::from("/usr/lib/node_modules"),
        PathBuf::from("/opt/homebrew/lib/node_modules"),
    ];
    if let Some(h) = user_home_dir() {
        node_roots.push(h.join("AppData/Roaming/npm/node_modules"));
        node_roots.push(h.join(".npm-global/lib/node_modules"));
        node_roots.push(h.join(".local/lib/node_modules"));
        node_roots.push(h.join(".bun/install/global/node_modules"));
        node_roots.push(h.join(".pnpm-global/node_modules"));
        node_roots.push(h.join(".yarn/global/node_modules"));
        node_roots.push(h.join(".config/yarn/global/node_modules"));
        for parent in [
            h.join(".nvm/versions/node"),
            h.join(".local/share/fnm/node-versions"),
            h.join(".asdf/installs/nodejs"),
            h.join(".local/share/mise/installs/node"),
        ] {
            if let Ok(entries) = fs::read_dir(parent) {
                for entry in entries.flatten() {
                    node_roots.push(entry.path().join("lib/node_modules"));
                    node_roots.push(entry.path().join("installation/lib/node_modules"));
                }
            }
        }
        let pnpm_global = h.join(".local/share/pnpm/global");
        if let Ok(entries) = fs::read_dir(pnpm_global) {
            for entry in entries.flatten() {
                node_roots.push(entry.path().join("node_modules"));
            }
        }
        let volta_pkgs = h.join(".volta/tools/image/packages/@google/gemini-cli");
        if let Ok(entries) = fs::read_dir(volta_pkgs) {
            for entry in entries.flatten() {
                node_roots.push(entry.path().join("lib/node_modules"));
            }
        }
        let npx_cache = h.join(".npm/_npx");
        if let Ok(entries) = fs::read_dir(npx_cache) {
            for entry in entries.flatten() {
                node_roots.push(entry.path().join("node_modules"));
            }
        }
    }
    if let Ok(entries) = fs::read_dir("/opt/homebrew/Cellar/gemini-cli") {
        for entry in entries.flatten() {
            node_roots.push(entry.path().join("libexec/lib/node_modules"));
        }
    }

    for root in node_roots {
        push_gemini_files_under_node_modules(&root, &mut candidates);
    }

    for path in candidates {
        if let Some(pair) = extract_gemini_oauth_pair_from_file(&path) {
            return Some(pair);
        }
    }
    None
}

fn collect_gemini_oauth_candidates_from_bin(bin: &Path, out: &mut Vec<PathBuf>) {
    let mut inspect_paths = vec![bin.to_path_buf()];
    if let Ok(canon) = fs::canonicalize(bin) {
        inspect_paths.push(canon);
    }
    if let Ok(meta) = fs::metadata(bin)
        && meta.len() < 8192
        && let Ok(script) = fs::read_to_string(bin)
        && script.starts_with("#!")
    {
        for token in script.split_whitespace() {
            let clean = token.trim_matches(|c: char| matches!(c, '"' | '\'' | ';' | '(' | ')'));
            if clean.starts_with('/') && Path::new(clean).is_file() {
                let p = PathBuf::from(clean);
                inspect_paths.push(p.clone());
                if let Ok(c) = fs::canonicalize(&p) {
                    inspect_paths.push(c);
                }
            }
        }
    }

    for p in inspect_paths {
        if p.extension().and_then(|e| e.to_str()) == Some("js") {
            out.push(p.clone());
        }
        let mut cur = p.parent();
        for _ in 0..4 {
            let Some(dir) = cur else {
                break;
            };
            out.push(dir.join("bundle/gemini.js"));
            out.push(dir.join("dist/src/code_assist/oauth2.js"));
            out.push(
                dir.join("node_modules/@google/gemini-cli-core/dist/src/code_assist/oauth2.js"),
            );
            push_gemini_files_under_node_modules(&dir.join("lib/node_modules"), out);
            // why: npm on Windows keeps global packages next to the shim, with no lib directory
            push_gemini_files_under_node_modules(&dir.join("node_modules"), out);
            cur = dir.parent();
        }
    }
}

fn push_gemini_files_under_node_modules(root: &Path, out: &mut Vec<PathBuf>) {
    out.push(root.join(
        "@google/gemini-cli/node_modules/@google/gemini-cli-core/dist/src/code_assist/oauth2.js",
    ));
    out.push(root.join("@google/gemini-cli-core/dist/src/code_assist/oauth2.js"));
    out.push(root.join("@google/gemini-cli/bundle/gemini.js"));
    out.push(root.join("@google/gemini-cli/dist/index.js"));
}

fn extract_gemini_oauth_pair_from_file(path: &Path) -> Option<(String, String)> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_GEMINI_SOURCE_SCAN_BYTES {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    extract_gemini_oauth_pair_from_text(&text)
}

fn extract_gemini_oauth_pair_from_text(text: &str) -> Option<(String, String)> {
    let domain = ".apps.googleusercontent.com";
    let mut search_start = 0usize;
    while let Some(rel_idx) = text[search_start..].find(domain) {
        let domain_pos = search_start + rel_idx;
        let end_pos = domain_pos + domain.len();
        let before = &text[..domain_pos];
        let id_start = before
            .rfind(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
            .map_or(0, |i| i + 1);
        let client_id = &text[id_start..end_pos];
        if client_id.len() > domain.len() + 12
            && client_id.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            let win_start = id_start.saturating_sub(512);
            let win_end = (end_pos + 1024).min(text.len());
            let window = &text[win_start..win_end];
            if let Some(sec_off) = window.find("GOCSPX-") {
                let sec: String = window[sec_off..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                    .collect();
                if sec.len() >= 20 {
                    return Some((client_id.to_string(), sec));
                }
            }
        }
        search_start = end_pos;
    }
    None
}

pub fn decode_jwt_payload(jwt: &str) -> Option<Value> {
    let mut parts = jwt.split('.');
    let _header = parts.next()?;
    let payload_b64 = parts.next()?;
    let decoded = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
    serde_json::from_slice(&decoded).ok()
}

pub fn encode_form_urlencoded(pairs: &[(&str, &str)]) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}

fn write_private_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut options = fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    // why: the mode above only applies to new files, and the secret must not be written while others can read it
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)
}

pub fn write_secure_json_file(path: &Path, value: &Value) -> Result<(), CaptainError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed creating profile directory: {err}"),
                "Check filesystem permissions on Helmroom data directory.",
            )
        })?;
    }
    let bytes = serde_json::to_vec_pretty(value).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed serializing credentials JSON: {err}"),
            "Retry sign-in.",
        )
    })?;
    write_private_file(path, &bytes).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed writing credentials file: {err}"),
            "Check filesystem permissions on Captain data directory.",
        )
    })?;
    Ok(())
}

fn build_oauth_http_client(timeout_secs: u64) -> Result<reqwest::Client, CaptainError> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent("helmroom-daemon/0.1")
        .build()
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("HTTP client init failed: {err}"),
                "Retry provider sign-in.",
            )
        })
}

fn normalize_loopback_origin(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if let Ok(mut parsed) = url::Url::parse(trimmed) {
        if parsed.host_str() == Some("0.0.0.0") {
            let _ = parsed.set_host(Some("127.0.0.1"));
        }
        return parsed.to_string().trim_end_matches('/').to_string();
    }
    trimmed.to_string()
}

fn parse_json_u64(val: Option<&Value>) -> Option<u64> {
    let v = val?;
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
}

fn unix_now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn demo_fresh_snapshot(provider: ProviderPlan, workspace_ref: &str) -> AccountProbeUpdate {
    match provider {
        ProviderPlan::OpenRouter => AccountProbeUpdate {
            five_hour_left_pct: None,
            five_hour_resets_at: String::new(),
            weekly_left_pct: Some(100),
            weekly_resets_at: String::new(),
            credit_balance_micros: Some(25_000_000),
            local_tokens_5h: 0,
            local_tokens_7d: 0,
            cache_hit_pct: 0,
            estimated_cost_micros: 0,
            status_note: "Connected via API key - $25.00 credit available".to_string(),
            usage_buckets: Vec::new(),
        },
        ProviderPlan::OpenCodeGo => AccountProbeUpdate {
            five_hour_left_pct: Some(100),
            five_hour_resets_at: "in 5h 0m".to_string(),
            weekly_left_pct: Some(100),
            weekly_resets_at: "in 7d 0h".to_string(),
            credit_balance_micros: None,
            local_tokens_5h: 0,
            local_tokens_7d: 0,
            cache_hit_pct: 0,
            estimated_cost_micros: 0,
            status_note: if workspace_ref.is_empty() {
                "OpenCode Go workspace connected".to_string()
            } else {
                format!("Workspace {workspace_ref} connected")
            },
            usage_buckets: Vec::new(),
        },
        ProviderPlan::Grok => AccountProbeUpdate {
            five_hour_left_pct: None,
            five_hour_resets_at: String::new(),
            weekly_left_pct: Some(100),
            weekly_resets_at: "in 7d 0h".to_string(),
            credit_balance_micros: None,
            local_tokens_5h: 0,
            local_tokens_7d: 0,
            cache_hit_pct: 0,
            estimated_cost_micros: 0,
            status_note: "Live Grok Build quota (Premium)".to_string(),
            usage_buckets: vec![UsageBucket {
                id: "grok-weekly".to_string(),
                label: "7-day weekly".to_string(),
                left_pct: Some(100),
                resets_at: "in 7d 0h".to_string(),
                detail: "Premium".to_string(),
            }],
        },
        _ => AccountProbeUpdate {
            five_hour_left_pct: Some(100),
            five_hour_resets_at: "in 5h 0m".to_string(),
            weekly_left_pct: Some(100),
            weekly_resets_at: "in 7d 0h".to_string(),
            credit_balance_micros: None,
            local_tokens_5h: 0,
            local_tokens_7d: 0,
            cache_hit_pct: 0,
            estimated_cost_micros: 0,
            status_note: "Connected and ready for routing".to_string(),
            usage_buckets: Vec::new(),
        },
    }
}

fn next_seat_label(
    store: &CaptainStore,
    workspace_id: &WorkspaceId,
    provider: ProviderPlan,
    requested: &str,
) -> String {
    let trimmed = requested.trim();
    if !trimmed.is_empty() {
        return trimmed.chars().take(64).collect();
    }
    let count = store
        .list_provider_accounts(workspace_id, Some(provider))
        .map_or(0, |list| list.len());
    format!("#{}", count + 1)
}

fn random_flow_id() -> Result<String, CaptainError> {
    let mut bytes = [0u8; 12];
    getrandom::fill(&mut bytes).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("CSPRNG failed: {err}"),
            "Retry auth flow start.",
        )
    })?;
    Ok(format!("auth-{}", hex::encode(bytes)))
}

fn generate_pkce_pair() -> Result<(String, String), CaptainError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("CSPRNG failed: {err}"),
            "Retry OAuth PKCE flow.",
        )
    })?;
    let verifier = URL_SAFE_NO_PAD.encode(bytes);
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(digest);
    Ok((verifier, challenge))
}

#[must_use]
pub fn extract_claude_setup_token(line: &str) -> Option<String> {
    let start = line.find("sk-ant-oat01-")?;
    let tok: String = line[start..]
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != '"' && *c != '\'' && *c != ')')
        .collect();
    if tok.len() >= 20 { Some(tok) } else { None }
}

fn extract_https_url(line: &str) -> Option<String> {
    let start = line.find("https://").or_else(|| line.find("http://"))?;
    let url: String = line[start..]
        .chars()
        .take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | ')' | '>' | ']'))
        .collect();
    if url.len() > 10 { Some(url) } else { None }
}

fn extract_device_code_hint(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    if !lower.contains("code") || lower.contains("http://") || lower.contains("https://") {
        return None;
    }
    for raw in line.split_whitespace() {
        let tok =
            raw.trim_matches(|c: char| matches!(c, ':' | '.' | ',' | '"' | '\'' | '`' | '(' | ')'));
        if let Some((a, b)) = tok.split_once('-')
            && a.len() == 4
            && b.len() == 4
            && a.chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            && b.chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            return Some(tok.to_string());
        }
    }
    None
}

fn extract_query_param(raw: &str, key: &str) -> Option<String> {
    let parsed = url::Url::parse(raw).ok()?;
    for (k, v) in parsed.query_pairs() {
        if k == key && !v.trim().is_empty() {
            return Some(v.into_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_grok_login_is_reported_as_soon_as_the_cli_exits() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(CaptainStore::open(tmp.path().join("t.db")).expect("store"));
        let manager = AuthFlowManager::new();
        let ws = WorkspaceId::default_workspace();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        manager.flows.lock().insert(
            "flow".to_string(),
            ActiveAuthFlow {
                flow_id: "flow".to_string(),
                workspace_id: ws.clone(),
                principal: Principal::operator(ws.clone(), "qa"),
                provider: ProviderPlan::Grok,
                method: "device_oauth".to_string(),
                label: "Grok".to_string(),
                label_is_auto: false,
                workspace_ref: String::new(),
                cli_command: String::new(),
                config_dir: String::new(),
                redirect_uri: None,
                state: "waiting".to_string(),
                device_code: None,
                verification_url: None,
                captured_token: None,
                code_verifier: None,
                status_detail: String::new(),
                account: None,
                cancel_tx: Some(cancel_tx),
                created_at: Instant::now(),
            },
        );
        let child = tokio::process::Command::new("/bin/sh")
            .args(["-c", "exit 3"])
            .kill_on_drop(true)
            .spawn()
            .expect("spawn");
        let (line_tx, line_rx) = tokio::sync::mpsc::channel(1);
        drop(line_tx);
        manager.spawn_grok_login_waiter(
            store,
            "flow".to_string(),
            PathBuf::from("/bin/false"),
            String::new(),
            "device_oauth".to_string(),
            child,
            line_rx,
            cancel_rx,
            vec!["access denied".to_string()],
        );
        for _ in 0..200 {
            let flow = manager.get_flow(&ws, "flow").expect("flow");
            if flow.state == "failed" {
                assert_eq!(flow.status_detail, "access denied");
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the flow still waits for a login that already failed");
    }

    #[cfg(unix)]
    #[test]
    fn credential_files_are_private_even_when_replacing_an_open_one() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("profile/auth.json");
        for value in ["one", "two"] {
            write_secure_json_file(&path, &json!({ "token": value })).expect("write");
            let mode = fs::metadata(&path).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            assert!(fs::read_to_string(&path).expect("read").contains(value));
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod");
        }
    }
}
