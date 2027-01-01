use std::collections::BTreeSet;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, JsonRejection};
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, FromRequestParts, Path as AxumPath, Query, Request, State,
};
use axum::http::request::Parts;
use axum::http::uri::Authority;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::clock::{Clock, SystemClock};
use helmroom_core::contract::{
    AdminInterjectRequest, ApplySystemUpdateRequest, ApplySystemUpdateResponse, AskInboxRequest,
    BroadcastChatRequest, BroadcastChatResponse, BroadcastDeliveryResult, CancelTurnRequest,
    CompleteProviderAuthRequest, CreateAccountRequest, CreateMissionRequest, CreateProjectRequest,
    CreateWorkspaceFolderRequest, DetectLocalProfilesResponse, DoctorCheck, DoctorReport,
    HealthResponse, InboxReplyResponse, LEGACY_PROTOCOL_HEADER, ListAccountsResponse,
    ListAuditResponse, ListChatResponse, ListEventsResponse, ListInboxResponse,
    ListMissionsResponse, ListProjectsResponse, ListWorkersResponse, ListWorkspaceResponse,
    LoginRequest, MintTokenRequest, MintTokenResponse, MissionDetailResponse, ModelsResponse,
    PROTOCOL_HEADER, PROTOCOL_VERSION, PlanUsageResponse, ProvidersResponse, ReassignWorkerRequest,
    ReorderMissionsRequest, ReorderMissionsResponse, ReorderProjectsRequest,
    ReorderProjectsResponse, ReplyInboxRequest, RestartDaemonResponse, SendChatRequest,
    SendMissionMessageRequest, SpawnWorkerRequest, SpindownWorkerRequest, StartProviderAuthRequest,
    SteerWorkerRequest, TopologyMissionWorkspace, TopologyResponse, TopologySignal,
    UpdateAccountRequest, UpdateMissionRequest, UpdateNodeProfileRequest, UpdateProjectRequest,
    UpdateWorkerDefaultsRequest, WorkerDiffResponse, WorkspaceResponse, WriteWorkspaceFileRequest,
    validate_protocol_header,
};
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::provider::{LiveModelInfo, ProviderPlan, ReasoningEffort, catalog_live_models};
use helmroom_core::security::{
    MAX_ATTACHMENT_UPLOAD_BYTES, MAX_MESSAGE_BODY_BYTES, is_explicit_loopback_host,
    sanitize_user_text,
};
use helmroom_core::types::{
    AccountId, InboxId, InboxKind, MissionId, MissionStatus, ProjectId, Worker, WorkerId,
    WorkspaceId,
};
use helmroom_store::{
    AccountProbeUpdate, CaptainStore, OpenSharedFileDownload, open_disk_file_for_stream,
    parse_http_byte_range, verify_decoy_password, verify_password,
};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{Semaphore, watch};

use crate::auth_flows::{AuthFlowManager, extract_claude_setup_token};
use crate::live_probe::{LiveModelCache, LiveUsageRefresher};
use crate::mcp::handle_mcp;
use crate::sandbox::SandboxManager;
use crate::supervisor::{CrewReportKind, RuntimeMode, Supervisor, WorkerReplyDestination};
use crate::updater::UpdaterConfig;

mod stream;
mod thumbnail;
mod validators;

use stream::events_stream;
use validators::Validator;

include!(concat!(env!("OUT_DIR"), "/embedded_web.rs"));

const SESSION_COOKIE_NAME: &str = "helmroom_session";
const LEGACY_SESSION_COOKIE_NAME: &str = "captain_session";
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
const SSE_SESSION_CHECK_INTERVAL: Duration = Duration::from_secs(5);
const MAX_UPLOAD_BODY_BYTES: usize = MAX_ATTACHMENT_UPLOAD_BYTES + 64 * 1024;
const MAX_INFLIGHT_REQUESTS: usize = 128;
const MAX_AUTH_INFLIGHT: usize = 8;
const UPDATE_CHECK_CACHE_TTL_SECS: u64 = 60;
const MAX_PLAIN_ERROR_BYTES: usize = 16 * 1024;
const STRICT_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https: http:; media-src 'self' data: blob: https: http:; font-src 'self'; connect-src 'self'; frame-src 'self' blob:; base-uri 'none'; frame-ancestors 'none'; form-action 'self'; object-src 'none'";
const HTML_PREVIEW_CSP: &str = "sandbox allow-scripts; default-src 'none'; style-src 'unsafe-inline' data: http: https:; script-src 'unsafe-inline'; img-src data: https: http:; font-src data: https: http:; media-src data: https: http:; frame-ancestors 'self' http://tauri.localhost https://tauri.localhost tauri://localhost";
const INERT_FILE_CSP: &str = "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:; frame-ancestors 'self' http://tauri.localhost https://tauri.localhost tauri://localhost";

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub listen: SocketAddr,
    pub data_dir: PathBuf,
    pub assets_dir: Option<PathBuf>,
    pub secure_cookies: bool,
    pub no_terminal: bool,
    pub allow_unbootstrapped_loopback: bool,
}

type CachedUpdateCheck = Option<(Instant, helmroom_core::update::SystemUpdateCheckResponse)>;

pub struct AppState {
    pub store: Arc<CaptainStore>,
    streams: stream::Streams,
    validator_epoch: uuid::Uuid,
    pub supervisor: Arc<Supervisor>,
    pub auth_flows: Arc<AuthFlowManager>,
    pub model_cache: Arc<LiveModelCache>,
    pub usage_refresher: Arc<LiveUsageRefresher>,
    /// Sandbox profiles and the VMs agents run in. Shared with the supervisor.
    pub sandboxes: Arc<SandboxManager>,
    pub terminals: Arc<crate::terminal::TerminalManager>,
    pub config: AppConfig,
    pub mcp_hmac_key: [u8; 32],
    pub inflight: Arc<Semaphore>,
    pub auth_semaphore: Arc<Semaphore>,
    uploads: Arc<Semaphore>,
    pub shutdown_rx: watch::Receiver<bool>,
    pub shutdown_tx: Option<watch::Sender<bool>>,
    pub restart_requested: Arc<AtomicBool>,
    pub lifecycle_lock: Arc<tokio::sync::Mutex<()>>,
    pub bootstrap_lock: tokio::sync::Mutex<()>,
    /// The last sign-in announced to open consoles, so repeated polls announce it once.
    pub announced_auth_flow: parking_lot::Mutex<String>,
    pub updater_config: UpdaterConfig,
    pub update_check_cache: Arc<parking_lot::Mutex<CachedUpdateCheck>>,
    pub requests_total: AtomicU64,
    pub media_transcode_locks:
        Arc<parking_lot::Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    pub pdf_render_locks:
        Arc<parking_lot::Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("listen", &self.config.listen)
            .field("mode", &self.supervisor.mode())
            .finish()
    }
}

impl AppState {
    pub fn new(
        store: Arc<CaptainStore>,
        supervisor: Arc<Supervisor>,
        config: AppConfig,
        shutdown_rx: watch::Receiver<bool>,
    ) -> Result<Self, CaptainError> {
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed generating MCP HMAC key: {err}"),
                "Check OS entropy availability.",
            )
        })?;
        let usage_refresher = Arc::clone(supervisor.usage_refresher());
        let sandboxes = Arc::new(SandboxManager::new(Arc::clone(&store), &config.data_dir));
        supervisor.attach_sandboxes(Arc::clone(&sandboxes));
        let terminals = Arc::clone(&supervisor.terminals);
        Ok(Self {
            terminals,
            streams: stream::Streams::default(),
            validator_epoch: uuid::Uuid::new_v4(),
            store,
            supervisor,
            usage_refresher,
            sandboxes,
            auth_flows: Arc::new(AuthFlowManager::new()),
            model_cache: Arc::new(LiveModelCache::new()),
            config,
            mcp_hmac_key: key,
            inflight: Arc::new(Semaphore::new(MAX_INFLIGHT_REQUESTS)),
            auth_semaphore: Arc::new(Semaphore::new(MAX_AUTH_INFLIGHT)),
            uploads: Arc::new(Semaphore::new(3)),
            shutdown_rx,
            shutdown_tx: None,
            restart_requested: Arc::new(AtomicBool::new(false)),
            lifecycle_lock: Arc::new(tokio::sync::Mutex::new(())),
            bootstrap_lock: tokio::sync::Mutex::new(()),
            announced_auth_flow: parking_lot::Mutex::new(String::new()),
            updater_config: UpdaterConfig::production(),
            update_check_cache: Arc::new(parking_lot::Mutex::new(None)),
            requests_total: AtomicU64::new(0),
            media_transcode_locks: Arc::new(parking_lot::Mutex::new(
                std::collections::HashMap::new(),
            )),
            pdf_render_locks: Arc::new(parking_lot::Mutex::new(std::collections::HashMap::new())),
        })
    }

    #[must_use]
    pub fn with_shutdown_tx(mut self, shutdown_tx: watch::Sender<bool>) -> Self {
        self.shutdown_tx = Some(shutdown_tx);
        self
    }

    #[must_use]
    pub fn with_updater_config(mut self, updater_config: UpdaterConfig) -> Self {
        self.updater_config = updater_config;
        self
    }

    #[must_use]
    pub fn restart_requested(&self) -> bool {
        self.restart_requested.load(Ordering::SeqCst)
    }
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/metrics", get(metrics))
        .route("/v1/openapi.json", get(openapi_json))
        .route("/v1/providers", get(list_providers))
        .route("/v1/models", get(list_models))
        .route("/v1/usage", get(plan_usage))
        .route("/v1/usage/refresh", post(refresh_plan_usage))
        .route("/v1/projects", get(list_projects).post(create_project))
        .route("/v1/projects/reorder", post(reorder_projects))
        .route(
            "/v1/projects/{id}",
            patch(update_project).delete(delete_project),
        )
        .route(
            "/v1/projects/{id}/worker-defaults",
            put(set_project_worker_defaults).delete(reset_project_worker_defaults),
        )
        .route("/v1/accounts", get(list_accounts).post(create_account))
        .route("/v1/accounts/detect", get(detect_local_accounts))
        .route("/v1/accounts/auth/start", post(start_account_auth))
        .route(
            "/v1/accounts/auth/{id}",
            get(poll_account_auth).delete(cancel_account_auth),
        )
        .route(
            "/v1/accounts/auth/{id}/complete",
            post(complete_account_auth),
        )
        .route(
            "/v1/accounts/oauth/gemini/callback",
            get(gemini_oauth_callback),
        )
        .route(
            "/v1/accounts/{id}",
            patch(update_account).delete(delete_account),
        )
        .route(
            "/v1/settings/worker-defaults",
            get(get_worker_defaults).put(set_worker_defaults),
        )
        .route("/v1/doctor", get(doctor))
        .route("/v1/system/update", get(system_update_check))
        .route("/v1/system/update/apply", post(system_update_apply))
        .route("/v1/system/restart", post(system_restart))
        .route("/v1/auth/status", get(auth_status))
        .route("/v1/auth/bootstrap", post(auth_bootstrap))
        .route("/v1/auth/login", post(auth_login))
        .route("/v1/auth/logout", post(auth_logout))
        .route("/v1/auth/tokens", get(list_tokens).post(mint_token))
        .route("/v1/auth/tokens/{id}/revoke", post(revoke_token))
        .route("/v1/missions", get(list_missions).post(create_mission))
        .route("/v1/missions/reorder", post(reorder_missions))
        .route("/v1/topology", get(get_topology))
        .route(
            "/v1/missions/{id}",
            get(get_mission)
                .patch(update_mission)
                .delete(delete_mission),
        )
        .route("/v1/missions/{id}/profile", patch(update_mission_profile))
        .route("/v1/missions/{id}/compact", post(compact_mission_context))
        .route(
            "/v1/missions/{id}/clear-context",
            post(clear_mission_context),
        )
        .route("/v1/missions/{id}/cancel-turn", post(cancel_mission_turn))
        .route("/v1/missions/{id}/messages", post(send_mission_message))
        .route("/v1/missions/{id}/archive", post(archive_mission))
        .route("/v1/missions/{id}/workspace", get(list_workspace_files))
        .route(
            "/v1/missions/{id}/workspace/folder",
            post(create_workspace_folder),
        )
        .route(
            "/v1/missions/{id}/workspace/file",
            get(read_workspace_file).put(write_workspace_file),
        )
        .route(
            "/v1/missions/{id}/workspace/upload",
            post(upload_workspace_file).layer(DefaultBodyLimit::max(MAX_UPLOAD_BODY_BYTES)),
        )
        .route(
            "/v1/missions/{id}/workspace/preview",
            get(preview_workspace_file),
        )
        .route("/v1/missions/{id}/workspace/raw", get(raw_workspace_file))
        .route(
            "/v1/missions/{id}/workspace/thumb",
            get(thumbnail::thumbnail),
        )
        .route(
            "/v1/missions/{id}/workspace/pdf-info",
            get(pdf_workspace_info),
        )
        .route(
            "/v1/missions/{id}/workspace/pdf-page",
            get(pdf_workspace_page),
        )
        .route(
            "/v1/missions/{id}/workspace/asset/{*path}",
            get(asset_workspace_file),
        )
        .route("/v1/chat", get(list_chat).post(send_chat))
        .route("/v1/chat/broadcast", post(broadcast_chat))
        .route("/v1/chat/pair", get(list_pair_chat))
        .route("/v1/chat/pair/interject", post(interject_pair_chat))
        .route("/v1/workers", get(list_workers).post(spawn_worker))
        .route("/v1/workers/{id}", get(get_worker).delete(destroy_worker))
        .route("/v1/workers/{id}/profile", patch(update_worker_profile))
        .route("/v1/workers/{id}/assign", post(assign_worker))
        .route("/v1/workers/{id}/compact", post(compact_worker_context))
        .route("/v1/workers/{id}/clear-context", post(clear_worker_context))
        .route("/v1/workers/{id}/diff", get(worker_diff))
        .route("/v1/workers/{id}/steer", post(steer_worker))
        .route("/v1/workers/{id}/spindown", post(spindown_worker))
        .route("/v1/workers/{id}/stop", post(stop_worker))
        .route("/v1/workers/{id}/cancel-turn", post(cancel_worker_turn))
        .route("/v1/workers/{id}/merge", post(merge_worker))
        .route("/v1/inbox", get(list_inbox).post(ask_inbox))
        .route("/v1/inbox/{id}/reply", post(reply_inbox))
        .route(
            "/v1/pins",
            get(crate::pins_api::list_pins).post(crate::pins_api::create_pin),
        )
        .route(
            "/v1/pins/{id}",
            get(crate::pins_api::get_pin)
                .patch(crate::pins_api::update_pin)
                .delete(crate::pins_api::delete_pin),
        )
        .route(
            "/v1/schedules",
            get(crate::scheduler::http_list_schedules).post(crate::scheduler::http_create_schedule),
        )
        .route(
            "/v1/schedules/preview",
            post(crate::scheduler::http_preview_schedule),
        )
        .route(
            "/v1/schedules/{id}",
            get(crate::scheduler::http_get_schedule)
                .patch(crate::scheduler::http_update_schedule)
                .delete(crate::scheduler::http_delete_schedule),
        )
        .route(
            "/v1/schedules/{id}/pause",
            post(crate::scheduler::http_pause_schedule),
        )
        .route(
            "/v1/schedules/{id}/resume",
            post(crate::scheduler::http_resume_schedule),
        )
        .route(
            "/v1/schedules/{id}/run-now",
            post(crate::scheduler::http_run_now_schedule),
        )
        .route(
            "/v1/schedules/{id}/runs",
            get(crate::scheduler::http_list_schedule_runs),
        )
        .route("/v1/events", get(events_stream))
        .route("/v1/events/focus", post(stream::set_focus))
        .route("/v1/events/recent", get(events_recent))
        .route("/v1/audit", get(list_audit))
        .merge(crate::skills_api::skills_routes())
        .merge(crate::sandbox_api::sandbox_routes())
        .merge(crate::progress_api::progress_routes())
        .route("/mcp", post(handle_mcp))
        .route("/", get(serve_console_index))
        .route("/assets/{*path}", get(serve_console_asset))
        .route("/fonts/{*path}", get(serve_console_font))
        .fallback(serve_console_fallback)
        .layer(middleware::from_fn(json_error_layer))
        .layer(middleware::from_fn(tauri_cors_layer))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .merge(crate::terminal_api::routes(Arc::clone(&state)))
        .with_state(state)
}

fn is_api_path(path: &str) -> bool {
    path == "/v1" || path.starts_with("/v1/") || path == "/mcp" || path.starts_with("/mcp/")
}

const MAX_OVERSIZED_DRAIN_BYTES: usize = 8 * 1024 * 1024;
const MAX_OVERSIZED_DRAIN_WAIT: Duration = Duration::from_millis(500);

// why: RFC 9112 §9.6 — closing HTTP/1.1 with unread request bytes triggers TCP RST (WSAECONNABORTED 10053 on Windows) before the client can read the 413 JSON response
async fn drain_oversized_body(body: axum::body::Body) {
    use futures_util::Stream;
    let mut stream = body.into_data_stream();
    let mut drained = 0usize;
    let _ = tokio::time::timeout(MAX_OVERSIZED_DRAIN_WAIT, async {
        while let Some(chunk) =
            std::future::poll_fn(|cx| std::pin::Pin::new(&mut stream).poll_next(cx)).await
        {
            match chunk {
                Ok(bytes) => {
                    drained = drained.saturating_add(bytes.len());
                    if drained >= MAX_OVERSIZED_DRAIN_BYTES {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    })
    .await;
}

/// Turns the plain-text errors axum writes for API routes into Helmroom's JSON error envelope.
// why: extractors reject an oversized or malformed body before any handler runs, so handlers cannot format those errors
async fn json_error_layer(req: Request, next: Next) -> Response {
    if !is_api_path(req.uri().path()) {
        return next.run(req).await;
    }
    let is_upload = req.uri().path().ends_with("/workspace/upload");
    let body_limit = if is_upload {
        MAX_UPLOAD_BODY_BYTES
    } else {
        MAX_BODY_BYTES
    };
    let declared_len = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<usize>().ok());
    if declared_len.is_some_and(|len| len > body_limit) {
        drain_oversized_body(req.into_body()).await;
        let err = plain_error_to_captain_error(StatusCode::PAYLOAD_TOO_LARGE, "", is_upload);
        let mut out = err_response_with_status(StatusCode::PAYLOAD_TOO_LARGE, err);
        out.headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
        return out;
    }
    let resp = next.run(req).await;
    let status = resp.status();
    let is_plain = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .is_none_or(|ct| ct.as_bytes().starts_with(b"text/plain"));
    if !(status.is_client_error() || status.is_server_error())
        || status == StatusCode::RANGE_NOT_SATISFIABLE
        || !is_plain
    {
        return resp;
    }
    let (parts, body) = resp.into_parts();
    let detail = axum::body::to_bytes(body, MAX_PLAIN_ERROR_BYTES)
        .await
        .map(|b| String::from_utf8_lossy(&b).trim().to_string())
        .unwrap_or_default();
    let err = plain_error_to_captain_error(status, &detail, is_upload);
    let mut out = err_response_with_status(status, err);
    if let Some(allow) = parts.headers.get(header::ALLOW) {
        out.headers_mut().insert(header::ALLOW, allow.clone());
    }
    out
}

fn plain_error_to_captain_error(status: StatusCode, detail: &str, is_upload: bool) -> CaptainError {
    let message = |fallback: &str| {
        if detail.is_empty() {
            fallback.to_string()
        } else {
            detail.to_string()
        }
    };
    match status {
        StatusCode::PAYLOAD_TOO_LARGE if is_upload => CaptainError::new(
            ErrorCode::InvalidInput,
            "Attachment exceeds 25 MiB upload limit.",
            "Attach a file of 25 MiB or smaller.",
        ),
        StatusCode::PAYLOAD_TOO_LARGE => CaptainError::new(
            ErrorCode::InvalidInput,
            format!(
                "Request body exceeds the {} MiB limit.",
                MAX_BODY_BYTES / (1024 * 1024)
            ),
            "Send a smaller request, or upload large content as a file with `helmroom chat send --attach <path>`.",
        ),
        StatusCode::NOT_FOUND => CaptainError::new(
            ErrorCode::NotFound,
            message("API route not found."),
            "Check the path against /v1/openapi.json.",
        ),
        StatusCode::METHOD_NOT_ALLOWED => CaptainError::new(
            ErrorCode::InvalidInput,
            message("HTTP method not allowed for this route."),
            "Check the method against /v1/openapi.json.",
        ),
        s if s.is_server_error() => CaptainError::new(
            ErrorCode::Internal,
            message("The daemon failed to handle the request."),
            "Retry the request or run `helmroom doctor`.",
        ),
        _ => CaptainError::new(
            ErrorCode::InvalidInput,
            message("Invalid request."),
            "Send Content-Type: application/json with a body and query that match /v1/openapi.json.",
        ),
    }
}

fn is_tauri_origin(origin: &str) -> bool {
    matches!(
        origin,
        "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost"
    )
}

async fn tauri_cors_layer(req: Request, next: Next) -> Response {
    if req.uri().path().starts_with("/v1/terminals") {
        return crate::terminal_api::forbidden();
    }
    let allowed_origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .filter(|o| is_tauri_origin(o))
        .map(str::to_string);

    if req.method() == Method::OPTIONS
        && let Some(origin) = allowed_origin
    {
        let mut resp = StatusCode::NO_CONTENT.into_response();
        let headers = resp.headers_mut();
        if let Ok(hv) = HeaderValue::from_str(&origin) {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, hv);
        }
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS"),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static(
                "Authorization, Content-Type, Range, Last-Event-ID, If-None-Match, X-Helmroom-Protocol, X-Captain-Protocol, Mcp-Session-Id",
            ),
        );
        headers.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static(
                "X-Helmroom-Protocol, X-Captain-Protocol, Accept-Ranges, Content-Range, Content-Length, ETag",
            ),
        );
        headers.insert(header::VARY, HeaderValue::from_static("Origin"));
        return resp;
    }

    let mut resp = next.run(req).await;
    if let Some(origin) = allowed_origin {
        let headers = resp.headers_mut();
        if let Ok(hv) = HeaderValue::from_str(&origin) {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, hv);
        }
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
        headers.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static(
                "X-Helmroom-Protocol, X-Captain-Protocol, Accept-Ranges, Content-Range, Content-Length, ETag",
            ),
        );
        headers.insert(header::VARY, HeaderValue::from_static("Origin"));
    }
    resp
}

pub(crate) fn try_acquire_permit(
    state: &Arc<AppState>,
) -> Result<tokio::sync::OwnedSemaphorePermit, Response> {
    state.requests_total.fetch_add(1, Ordering::Relaxed);
    try_slot(&state.inflight)
}

fn try_slot(pool: &Arc<Semaphore>) -> Result<tokio::sync::OwnedSemaphorePermit, Response> {
    Arc::clone(pool).try_acquire_owned().map_err(|_| {
        let err = CaptainError::new(
            ErrorCode::Overloaded,
            "Daemon concurrency limit reached.",
            "Retry after a short delay.",
        );
        let mut headers = HeaderMap::new();
        headers.insert(PROTOCOL_HEADER, HeaderValue::from(PROTOCOL_VERSION));
        headers.insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
        (
            StatusCode::SERVICE_UNAVAILABLE,
            headers,
            Json(err.envelope()),
        )
            .into_response()
    })
}

// Axum extracts parts ahead of Json/Bytes. Admission thus bounds body buffers
// as well as blocking jobs, including work still running after a disconnect.
struct RequestPermit(tokio::sync::OwnedSemaphorePermit);

impl FromRequestParts<Arc<AppState>> for RequestPermit {
    type Rejection = Response;

    async fn from_request_parts(_: &mut Parts, state: &Arc<AppState>) -> Result<Self, Response> {
        try_acquire_permit(state).map(Self)
    }
}

impl RequestPermit {
    async fn run(self, work: impl Future<Output = Response> + Send + 'static) -> Response {
        on_blocking_pool(async move {
            let _slot = self.0;
            work.await
        })
        .await
    }
}

struct UploadPermit(tokio::sync::OwnedSemaphorePermit);

impl FromRequestParts<Arc<AppState>> for UploadPermit {
    type Rejection = Response;

    async fn from_request_parts(_: &mut Parts, state: &Arc<AppState>) -> Result<Self, Response> {
        try_slot(&state.uploads).map(Self)
    }
}

pub(crate) fn ok_json<T: serde::Serialize>(payload: T) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(PROTOCOL_HEADER, HeaderValue::from(PROTOCOL_VERSION));
    (StatusCode::OK, headers, Json(payload)).into_response()
}

pub(crate) fn err_response(err: CaptainError) -> Response {
    let status =
        StatusCode::from_u16(err.code.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut headers = HeaderMap::new();
    headers.insert(PROTOCOL_HEADER, HeaderValue::from(PROTOCOL_VERSION));
    (status, headers, Json(err.into_envelope())).into_response()
}

pub(crate) fn check_proto(headers: &HeaderMap) -> Result<(), CaptainError> {
    if let Some(primary) = headers.get(PROTOCOL_HEADER).and_then(|v| v.to_str().ok()) {
        validate_protocol_header(Some(primary))?;
    }
    if let Some(legacy) = headers
        .get(LEGACY_PROTOCOL_HEADER)
        .and_then(|v| v.to_str().ok())
    {
        validate_protocol_header(Some(legacy))?;
    }
    Ok(())
}

fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            // why: an empty token still counts as a token, so a caller with a blank variable gets 401 instead of operator access
            let (scheme, token) = s.trim().split_once(' ').unwrap_or((s.trim(), ""));
            scheme
                .eq_ignore_ascii_case("bearer")
                .then_some(token.trim())
        })
}

pub(crate) fn extract_session_cookie(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    let mut legacy_val: Option<String> = None;
    for part in raw.split(';') {
        if let Some((k, v)) = part.trim().split_once('=') {
            let key = k.trim();
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            if key == SESSION_COOKIE_NAME {
                return Some(val.to_string());
            }
            if key == LEGACY_SESSION_COOKIE_NAME && legacy_val.is_none() {
                legacy_val = Some(val.to_string());
            }
        }
    }
    legacy_val
}

fn check_csrf_for_cookie_mutation(headers: &HeaderMap) -> Result<(), CaptainError> {
    if let Some(fetch_site) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok())
        && !matches!(fetch_site, "same-origin" | "same-site" | "none")
    {
        return Err(CaptainError::new(
            ErrorCode::Forbidden,
            "Cross-site cookie mutation rejected.",
            "Issue browser requests from the Captain console origin or use a Bearer token.",
        ));
    }
    if let (Some(origin), Some(host)) = (
        headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()),
        headers.get(header::HOST).and_then(|v| v.to_str().ok()),
    ) {
        let same = origin == format!("http://{host}")
            || origin == format!("https://{host}")
            || origin == "tauri://localhost"
            || origin == "http://tauri.localhost"
            || origin == "https://tauri.localhost";
        if !same {
            return Err(CaptainError::new(
                ErrorCode::Forbidden,
                "Origin header does not match daemon host.",
                "Connect from the Captain desktop app, console origin, or a scoped Bearer token.",
            ));
        }
    }
    Ok(())
}

/// Stops a web page on another site from driving a daemon that has no operator account yet.
// why: that daemon trusts every loopback caller, and browsers send body-less POSTs cross-origin without a preflight
fn check_local_operator_origin(headers: &HeaderMap) -> Result<(), CaptainError> {
    let text = |name: header::HeaderName| headers.get(name).and_then(|v| v.to_str().ok());
    let allowed = match text(header::ORIGIN) {
        Some(origin) if is_tauri_origin(origin) => true,
        Some(origin) => {
            let authority = origin
                .strip_prefix("http://")
                .or_else(|| origin.strip_prefix("https://"));
            authority.is_some_and(|a| {
                Some(a) == text(header::HOST)
                    || a.parse::<Authority>()
                        .is_ok_and(|a| is_explicit_loopback_host(a.host()))
            })
        }
        None => text(header::HeaderName::from_static("sec-fetch-site")) != Some("cross-site"),
    };
    if allowed {
        return Ok(());
    }
    Err(CaptainError::new(
        ErrorCode::Forbidden,
        "Cross-site request rejected.",
        "Use the Helmroom console, desktop app, or CLI on this machine.",
    ))
}

pub fn resolve_request_principal(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    is_mutation: bool,
) -> Result<Principal, CaptainError> {
    if let Some(bearer) = extract_bearer(headers) {
        return state.store.resolve_bearer_token(bearer)?.ok_or_else(|| {
            CaptainError::new(
                ErrorCode::Unauthorized,
                "Invalid, expired, or revoked Bearer token.",
                "Pass a valid scoped token or sign in as a human operator.",
            )
        });
    }

    if let Some(cookie) = extract_session_cookie(headers) {
        if is_mutation {
            check_csrf_for_cookie_mutation(headers)?;
        }
        return state.store.resolve_session_cookie(&cookie)?.ok_or_else(|| {
            CaptainError::new(
                ErrorCode::Unauthorized,
                "Session expired or signed out.",
                "Sign in again with your operator handle and password.",
            )
        });
    }

    let ws = WorkspaceId::default_workspace();
    if state.config.allow_unbootstrapped_loopback
        && state.config.listen.ip().is_loopback()
        && !state.store.has_any_operator(&ws)?
    {
        if is_mutation {
            check_local_operator_origin(headers)?;
        }
        return Ok(Principal::operator(ws, "local"));
    }

    Err(CaptainError::new(
        ErrorCode::Unauthorized,
        "Authentication required.",
        "Sign in with handle and password or pass Authorization: Bearer <token>.",
    ))
}

/// Runs an authenticated read on the blocking pool, so database, disk, and JSON work never stall SSE delivery.
async fn blocking_read<F>(state: Arc<AppState>, headers: HeaderMap, read: F) -> Response
where
    F: FnOnce(&Arc<AppState>, &Principal) -> Result<Response, CaptainError> + Send + 'static,
{
    let permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let task = tokio::task::spawn_blocking(move || {
        // why: blocking work keeps running after a client disconnects, so it must keep its concurrency slot until it ends
        let _permit = permit;
        check_proto(&headers)?;
        let principal = resolve_request_principal(&state, &headers, false)?;
        read(&state, &principal)
    });
    match task.await {
        Ok(Ok(resp)) => resp,
        Ok(Err(err)) => err_response(err),
        Err(err) => err_response(CaptainError::new(
            ErrorCode::Internal,
            format!("Read task failed: {err}"),
            "Retry the request.",
        )),
    }
}

/// Runs a whole request that writes on the blocking pool, so a busy database writer, a provider check that
/// walks PATH, or a slow disk never holds an async worker and with it every other request and SSE stream.
// why: the request keeps running after a client disconnects, so a message is never stored without its turn being queued
pub(crate) fn on_blocking_pool<Fut>(work: Fut) -> impl Future<Output = Response>
where
    Fut: Future<Output = Response> + Send + 'static,
{
    let runtime = tokio::runtime::Handle::current();
    let task = tokio::task::spawn_blocking(move || runtime.block_on(work));
    async move {
        task.await.unwrap_or_else(|err| {
            err_response(CaptainError::new(
                ErrorCode::Internal,
                format!("Request task failed: {err}"),
                "Retry the request.",
            ))
        })
    }
}

async fn healthz(State(state): State<Arc<AppState>>) -> Response {
    ok_json(HealthResponse {
        ok: true,
        version: env!("CARGO_PKG_VERSION").to_string(),
        protocol: PROTOCOL_VERSION,
        mode: state.supervisor.mode().as_str().to_string(),
        workspace_id: WorkspaceId::default_workspace().as_str().to_string(),
    })
}

async fn readyz(permit: RequestPermit, State(state): State<Arc<AppState>>) -> Response {
    permit
        .run(async move {
            match state.store.integrity_check() {
                Ok(res) if res == "ok" => ok_json(json!({ "ready": true, "db_integrity": res })),
                Ok(res) => err_response(CaptainError::new(
                    ErrorCode::Internal,
                    format!("Database integrity check returned: {res}"),
                    "Restore a healthy backup with `helmroomd restore <path>`.",
                )),
                Err(err) => err_response(err),
            }
        })
        .await
}

async fn metrics(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    permit
        .run(async move {
            if !state.config.listen.ip().is_loopback()
                && let Err(err) = resolve_request_principal(&state, &headers, false)
            {
                return err_response(err);
            }
            let ws = WorkspaceId::default_workspace();
            let snap = state.store.metrics_snapshot(&ws);
            let reqs = state.requests_total.load(Ordering::Relaxed);
            let body = match snap {
                Ok(s) => format!(
                    "# TYPE captain_requests_total counter\n\
             captain_requests_total{{workspace=\"default\"}} {reqs}\n\
             # TYPE captain_missions_active gauge\n\
             captain_missions_active{{workspace=\"default\"}} {}\n\
             # TYPE captain_workers_active gauge\n\
             captain_workers_active{{workspace=\"default\"}} {}\n\
             # TYPE captain_inbox_open gauge\n\
             captain_inbox_open{{workspace=\"default\"}} {}\n\
             # TYPE captain_audit_entries_total counter\n\
             captain_audit_entries_total{{workspace=\"default\"}} {}\n\
             # TYPE captain_db_bytes gauge\n\
             captain_db_bytes{{workspace=\"default\"}} {}\n",
                    s.missions_active, s.workers_active, s.inbox_open, s.audit_entries, s.db_bytes
                ),
                Err(_) => format!("captain_requests_total {reqs}\n"),
            };
            let mut out_headers = HeaderMap::new();
            out_headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
            );
            (StatusCode::OK, out_headers, body).into_response()
        })
        .await
}

async fn openapi_json() -> Response {
    let mut paths = serde_json::Map::new();
    let entries: &[(&str, serde_json::Value)] = &[
        (
            "/v1/terminals",
            json!({"get":{"summary":"List private local operator terminals for a mission"},"post":{"summary":"Start a host shell in an approved mission directory"}}),
        ),
        (
            "/v1/terminals/{id}",
            json!({"delete":{"summary":"Stop a terminal or discard its history"}}),
        ),
        (
            "/v1/terminals/{id}/restart",
            json!({"post":{"summary":"Restart an exited host shell"}}),
        ),
        (
            "/v1/terminals/{id}/ticket",
            json!({"post":{"summary":"Issue a single-use terminal attachment ticket"}}),
        ),
        (
            "/v1/terminals/{id}/ws",
            json!({"get":{"summary":"Attach via the helmroom.pty.v1 WebSocket protocol"}}),
        ),
        (
            "/healthz",
            json!({ "get": { "summary": "Daemon liveness check" } }),
        ),
        (
            "/readyz",
            json!({ "get": { "summary": "SQLite WAL readiness check" } }),
        ),
        (
            "/v1/providers",
            json!({ "get": { "summary": "Probe the 7 native provider plans" } }),
        ),
        (
            "/v1/models",
            json!({ "get": { "summary": "List discovered local and catalog models with reasoning tiers" } }),
        ),
        (
            "/v1/usage",
            json!({ "get": { "summary": "Read rolling usage, cache hit rates, and pooled multi-account headroom across all 7 provider plans" } }),
        ),
        (
            "/v1/usage/refresh",
            json!({ "post": { "summary": "Actively refresh live OAuth/API plan usage and remote models for connected accounts" } }),
        ),
        (
            "/v1/projects",
            json!({ "get": { "summary": "List projects grouping Captains" }, "post": { "summary": "Create a project" } }),
        ),
        (
            "/v1/projects/reorder",
            json!({ "post": { "summary": "Atomically reorder projects and optionally change their parent project" } }),
        ),
        (
            "/v1/projects/{id}",
            json!({
                "patch": { "summary": "Rename a project, update its description, or reparent it" },
                "delete": { "summary": "Delete a project (promotes child sub-projects safely)" }
            }),
        ),
        (
            "/v1/accounts",
            json!({ "get": { "summary": "List configured provider accounts (secrets redacted)" }, "post": { "summary": "Add an additional provider account/seat" } }),
        ),
        (
            "/v1/accounts/detect",
            json!({ "get": { "summary": "Detect local CLI credential profiles on disk" } }),
        ),
        (
            "/v1/accounts/auth/start",
            json!({ "post": { "summary": "Start a provider sign-in flow (Codex device code, Gemini Google OAuth, Grok OAuth/Device Auth)" } }),
        ),
        (
            "/v1/accounts/auth/{id}",
            json!({ "get": { "summary": "Poll status of an in-flight provider sign-in flow" }, "delete": { "summary": "Cancel an in-flight provider sign-in flow" } }),
        ),
        (
            "/v1/accounts/auth/{id}/complete",
            json!({ "post": { "summary": "Complete an interactive provider sign-in flow" } }),
        ),
        (
            "/v1/accounts/oauth/gemini/callback",
            json!({ "get": { "summary": "Gemini Google OAuth 2.0 loopback browser redirect callback" } }),
        ),
        (
            "/v1/accounts/{id}",
            json!({ "delete": { "summary": "Remove a provider account" } }),
        ),
        (
            "/v1/settings/worker-defaults",
            json!({ "get": { "summary": "Get workspace default worker profile" }, "put": { "summary": "Update workspace default worker profile and autonomous agent override toggle" } }),
        ),
        (
            "/v1/doctor",
            json!({ "get": { "summary": "Redacted runtime diagnostics" } }),
        ),
        (
            "/v1/system/update",
            json!({ "get": { "summary": "Human-admin on-demand check for cryptographically signed Helmroom releases" } }),
        ),
        (
            "/v1/system/update/apply",
            json!({ "post": { "summary": "Human-admin cryptographic self-update and optional graceful daemon restart" } }),
        ),
        (
            "/v1/system/restart",
            json!({ "post": { "summary": "Human-admin graceful daemon restart and detached respawn" } }),
        ),
        (
            "/v1/auth/status",
            json!({ "get": { "summary": "Current auth bootstrap and session state" } }),
        ),
        (
            "/v1/auth/login",
            json!({ "post": { "summary": "Human operator handle + password login" } }),
        ),
        (
            "/v1/auth/logout",
            json!({ "post": { "summary": "Sign out and revoke session cookie" } }),
        ),
        (
            "/v1/auth/tokens",
            json!({ "get": { "summary": "List scoped bearer tokens" }, "post": { "summary": "Mint scoped bearer token" } }),
        ),
        (
            "/v1/missions",
            json!({ "get": { "summary": "List missions" }, "post": { "summary": "Create mission" } }),
        ),
        (
            "/v1/missions/reorder",
            json!({ "post": { "summary": "Atomically reorder Captains and optionally assign them to a target project or Unassigned" } }),
        ),
        (
            "/v1/missions/{id}",
            json!({
                "get": { "summary": "Get mission detail, workers, inbox, and messages" },
                "patch": { "summary": "Update Captain project assignment, name, or avatar icon" },
                "delete": { "summary": "Delete mission and its crewmates" }
            }),
        ),
        (
            "/v1/missions/{id}/profile",
            json!({ "patch": { "summary": "Update Captain provider, model, and reasoning effort" } }),
        ),
        (
            "/v1/missions/{id}/messages",
            json!({ "post": { "summary": "Send directive or Captain-to-Captain message" } }),
        ),
        (
            "/v1/missions/{id}/archive",
            json!({ "post": { "summary": "Archive mission" } }),
        ),
        (
            "/v1/missions/{id}/workspace/upload",
            json!({ "post": { "summary": "Upload a binary picture or file attachment into the mission shared workspace" } }),
        ),
        (
            "/v1/missions/{id}/workspace/thumb",
            json!({ "get": { "summary": "Preview a workspace image as PNG", "parameters":[
                {"name":"path","in":"query","required":true,"schema":{"type":"string"}},
                {"name":"w","in":"query","schema":{"type":"integer","default":480,"minimum":64,"maximum":1024}}
            ] } }),
        ),
        (
            "/v1/chat",
            json!({ "get": { "summary": "Read chat in chronological order using either before_id or after_id", "parameters":[
                {"name":"mission_id","in":"query","required":true,"schema":{"type":"string"}},
                {"name":"worker_id","in":"query","schema":{"type":"string"}},
                {"name":"before_id","in":"query","schema":{"type":"string"}},
                {"name":"after_id","in":"query","schema":{"type":"string"}},
                {"name":"limit","in":"query","schema":{"type":"integer","default":120,"minimum":1,"maximum":300}}
            ] }, "post":{"summary":"Send a chat message"} }),
        ),
        (
            "/v1/missions/{id}/workspace/pdf-info",
            json!({ "get": { "summary": "Inspect a workspace PDF for page count, title, and server-side renderer availability" } }),
        ),
        (
            "/v1/missions/{id}/workspace/pdf-page",
            json!({ "get": { "summary": "Render a single workspace PDF page to a cached PNG image" } }),
        ),
        (
            "/v1/chat/broadcast",
            json!({ "post": { "summary": "Broadcast an operator chat message to all active Captains (or a selected subset/project)" } }),
        ),
        (
            "/v1/workers",
            json!({ "get": { "summary": "List workers" }, "post": { "summary": "Spawn worker under a Captain or parent worker" } }),
        ),
        (
            "/v1/workers/{id}/profile",
            json!({ "patch": { "summary": "Update worker provider, model, and reasoning effort" } }),
        ),
        (
            "/v1/workers/{id}/assign",
            json!({ "post": { "summary": "Assign or move a crewmate (and its subtree) under another parent crewmate or directly under the Captain" } }),
        ),
        (
            "/v1/workers/{id}/diff",
            json!({ "get": { "summary": "Get unified diff, overlaps, and logs" } }),
        ),
        (
            "/v1/workers/{id}/steer",
            json!({ "post": { "summary": "Resume worker session with steering message" } }),
        ),
        (
            "/v1/workers/{id}/spindown",
            json!({ "post": { "summary": "Friendly waterfall spin-down requesting handoff notes from crewmate subtree" } }),
        ),
        (
            "/v1/workers/{id}/stop",
            json!({ "post": { "summary": "Hard-kill crewmate and descendant subtree immediately" } }),
        ),
        (
            "/v1/workers/{id}",
            json!({ "get": { "summary": "Get one crewmate including the full prompt" }, "delete": { "summary": "Hard-kill and permanently remove crewmate and descendant subtree" } }),
        ),
        (
            "/v1/workers/{id}/merge",
            json!({ "post": { "summary": "Human-only branch merge" } }),
        ),
        (
            "/v1/inbox",
            json!({ "get": { "summary": "List inbox items" }, "post": { "summary": "Ask human inbox question" } }),
        ),
        (
            "/v1/inbox/{id}/reply",
            json!({ "post": { "summary": "Answer inbox item and wake worker" } }),
        ),
        (
            "/v1/pins",
            json!({
                "get": { "summary": "List persistent pins filtered by scope, target, tag, or query" },
                "post": { "summary": "Create a standalone pin or pin a chat message" }
            }),
        ),
        (
            "/v1/pins/{id}",
            json!({
                "get": { "summary": "Get a single pin" },
                "patch": { "summary": "Update a pin" },
                "delete": { "summary": "Delete a pin" }
            }),
        ),
        (
            "/v1/events",
            json!({ "get": { "summary": "Live events with replay and resync on lost history", "parameters":[
                {"name":"Last-Event-ID","in":"header","schema":{"type":"integer"}},
                {"name":"focus_mission","in":"query","schema":{"type":"string"}},
                {"name":"batch_ms","in":"query","schema":{"type":"integer","minimum":0,"maximum":200}}
            ] } }),
        ),
        (
            "/v1/events/focus",
            json!({ "post": { "summary": "Set or clear the focused mission on an open stream" } }),
        ),
        (
            "/v1/audit",
            json!({ "get": { "summary": "Append-only attributed audit log" } }),
        ),
        (
            "/v1/schedules",
            json!({ "get": { "summary": "List scheduled prompts" }, "post": { "summary": "Create a scheduled prompt" } }),
        ),
        (
            "/v1/schedules/preview",
            json!({ "post": { "summary": "Validate and preview upcoming fire timestamps" } }),
        ),
        (
            "/v1/schedules/{id}",
            json!({ "get": { "summary": "Get scheduled prompt detail" }, "patch": { "summary": "Update scheduled prompt" }, "delete": { "summary": "Delete scheduled prompt" } }),
        ),
        (
            "/v1/schedules/{id}/pause",
            json!({ "post": { "summary": "Pause a scheduled prompt" } }),
        ),
        (
            "/v1/schedules/{id}/resume",
            json!({ "post": { "summary": "Resume a paused scheduled prompt" } }),
        ),
        (
            "/v1/schedules/{id}/run-now",
            json!({ "post": { "summary": "Trigger a scheduled prompt immediately" } }),
        ),
        (
            "/v1/schedules/{id}/runs",
            json!({ "get": { "summary": "List recent execution runs for a scheduled prompt" } }),
        ),
        (
            "/mcp",
            json!({ "post": { "summary": "Streamable HTTP MCP endpoint (MAC-bound Mcp-Session-Id)" } }),
        ),
    ];
    for (k, v) in entries {
        paths.insert((*k).to_string(), v.clone());
    }
    for (k, v) in crate::skills_api::skills_openapi_entries() {
        paths.insert(k.to_string(), v);
    }
    for (k, v) in crate::sandbox_api::sandbox_openapi_entries() {
        paths.insert(k.to_string(), v);
    }
    for (k, v) in crate::progress_api::progress_openapi_entries() {
        paths.insert(k.to_string(), v);
    }
    ok_json(json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Helmroom Daemon HTTP API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Single-writer coordination API for Helmroom Captains, nested crewmates, shared workspaces, pins, timers, skills, and Captain-to-Captain messaging."
        },
        "paths": paths
    }))
}

async fn list_providers(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    blocking_read(state, headers, |state, _principal| {
        Ok(ok_json(ProvidersResponse {
            mode: state.supervisor.mode().as_str().to_string(),
            providers: state.supervisor.probe_providers(),
        }))
    })
    .await
}

#[derive(Debug, Deserialize)]
struct ModelsQuery {
    refresh: Option<bool>,
}

async fn list_models(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ModelsQuery>,
    headers: HeaderMap,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, false) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    // why: a provider or models.dev can take seconds to answer, so only a caller that asks for a refresh waits for one
    let models = if q.refresh.unwrap_or(false) {
        state
            .model_cache
            .refresh(&state.store, &principal.workspace_id)
            .await
    } else {
        state
            .model_cache
            .current(&state.store, &principal.workspace_id)
            .await
    };
    ok_json(ModelsResponse { models })
}

pub(crate) async fn get_workspace(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    blocking_read(state, headers, |state, principal| {
        let routing = state
            .store
            .get_default_role_routing_for_principal(principal)?;
        Ok(ok_json(WorkspaceResponse {
            worker_defaults: state.store.get_worker_defaults(&principal.workspace_id)?,
            default_role_routing: routing.config,
        }))
    })
    .await
}

async fn plan_usage(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    blocking_read(state, headers, |state, principal| {
        let providers = state.supervisor.probe_providers();
        let ws = &principal.workspace_id;
        Ok(ok_json(PlanUsageResponse {
            plans: state.store.compute_plan_usage(ws, &providers)?,
            worker_defaults: state.store.get_worker_defaults(ws)?,
        }))
    })
    .await
}

async fn refresh_plan_usage(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let ((), models) = tokio::join!(
        async {
            if state.supervisor.mode() == RuntimeMode::Live {
                state
                    .usage_refresher
                    .refresh_now(&principal.workspace_id)
                    .await;
            }
        },
        state
            .model_cache
            .refresh(&state.store, &principal.workspace_id),
    );
    state.supervisor.invalidate_provider_probe_cache();
    let providers = state.supervisor.probe_providers();
    let plans = match state
        .store
        .compute_plan_usage(&principal.workspace_id, &providers)
    {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let worker_defaults = match state.store.get_worker_defaults(&principal.workspace_id) {
        Ok(d) => d,
        Err(err) => return err_response(err),
    };
    ok_json(json!({
        "plans": plans,
        "worker_defaults": worker_defaults,
        "models": models,
    }))
}

async fn list_projects(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    blocking_read(state, headers, |state, principal| {
        let projects = state.store.list_projects(principal)?;
        Ok(ok_json(ListProjectsResponse { projects }))
    })
    .await
}

async fn create_project(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateProjectRequest>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    match state.store.create_project(&principal, &req) {
        Ok(project) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(project)
        }
        Err(err) => err_response(err),
    }
}

async fn update_project(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<UpdateProjectRequest>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let pid = match ProjectId::parse(&id) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    match state.store.update_project(&principal, &pid, &req) {
        Ok(project) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(project)
        }
        Err(err) => err_response(err),
    }
}

async fn reorder_projects(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ReorderProjectsRequest>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    match state.store.reorder_projects(&principal, &req) {
        Ok(projects) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(ReorderProjectsResponse { projects })
        }
        Err(err) => err_response(err),
    }
}

async fn delete_project(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let pid = match ProjectId::parse(&id) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    match state.store.delete_project(&principal, &pid) {
        Ok(()) => {
            invalidate_models(&state, &principal.workspace_id);
            state.supervisor.invalidate_provider_probe_cache();
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(json!({ "deleted": true, "id": id }))
        }
        Err(err) => err_response(err),
    }
}

async fn set_project_worker_defaults(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<UpdateWorkerDefaultsRequest>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let pid = match ProjectId::parse(&id) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    match state
        .store
        .set_project_worker_defaults(&principal, &pid, &req)
    {
        Ok(project) => {
            state.supervisor.notify_worker_slot_available();
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(project)
        }
        Err(err) => err_response(err),
    }
}

async fn reset_project_worker_defaults(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let pid = match ProjectId::parse(&id) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    match state.store.reset_project_worker_defaults(&principal, &pid) {
        Ok(project) => {
            state.supervisor.notify_worker_slot_available();
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(project)
        }
        Err(err) => err_response(err),
    }
}

#[derive(Debug, Deserialize)]
struct AccountFilterQuery {
    provider: Option<String>,
}

async fn list_accounts(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    Query(q): Query<AccountFilterQuery>,
    headers: HeaderMap,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            let principal = match resolve_request_principal(&state, &headers, false) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            let provider = match q.provider.as_deref().map(ProviderPlan::parse).transpose() {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            match state
                .store
                .list_provider_accounts(&principal.workspace_id, provider)
            {
                Ok(accounts) => ok_json(ListAccountsResponse { accounts }),
                Err(err) => err_response(err),
            }
        })
        .await
}

/// Forgets the model list after the connected plans changed. A live daemon starts fetching the new list at once, so the next reader finds it instead of waiting for it.
fn invalidate_models(state: &AppState, workspace_id: &WorkspaceId) {
    state.model_cache.invalidate();
    if state.supervisor.mode() == RuntimeMode::Live {
        state
            .model_cache
            .refresh_in_background(&state.store, workspace_id);
    }
}

/// Tells every open console to reload plan usage.
fn announce_accounts_changed(state: &AppState, principal: &Principal) {
    let _ = state.store.append_event(
        &principal.workspace_id,
        None,
        None,
        principal.actor_type,
        &principal.actor_id,
        "usage.updated",
        "Connected plans changed",
    );
    state.supervisor.publish_latest_events(principal, 0);
}

async fn create_account(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(mut req): Json<CreateAccountRequest>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    if req.provider == ProviderPlan::Claude {
        let raw_secret = req.secret_value.trim();
        if raw_secret.starts_with("sk-ant-api") {
            return err_response(CaptainError::new(
                ErrorCode::InvalidInput,
                "Anthropic API keys are not used in Helmroom. Connect your Claude subscription plan instead.",
                "Paste a sk-ant-oat01-... setup token generated by your Claude CLI setup-token command.",
            ));
        }
        if let Some(extracted) = extract_claude_setup_token(raw_secret) {
            req.secret_value = extracted;
            req.auth_method = "setup_token".to_string();
            if req.env_var_name.trim().is_empty() {
                req.env_var_name = "CLAUDE_CODE_OAUTH_TOKEN".to_string();
            }
        } else if raw_secret.is_empty() && !req.cli_command.trim().is_empty() {
            req.auth_method = "cli_wrapper".to_string();
        } else if req.auth_method.eq_ignore_ascii_case("setup_token")
            && raw_secret.is_empty()
            && state.supervisor.mode() == RuntimeMode::Live
        {
            return err_response(CaptainError::new(
                ErrorCode::InvalidInput,
                "Paste a sk-ant-oat01-... Claude setup token, or specify a pre-authenticated CLI command (for example `claude-acc1`).",
                "Run your Claude CLI setup-token command and paste the generated token, or enter a custom CLI command.",
            ));
        }
    }
    if req.provider == ProviderPlan::Gemini {
        if req.auth_method.eq_ignore_ascii_case("api_key") || !req.secret_value.trim().is_empty() {
            return err_response(CaptainError::new(
                ErrorCode::InvalidInput,
                "Gemini runs through your Antigravity CLI (agy) Google subscription plan, not an API key.",
                "Sign in with `agy` and connect your Antigravity account in Settings -> Plans & Usage.",
            ));
        }
        if let Ok(existing) = state
            .store
            .list_provider_accounts(&principal.workspace_id, Some(ProviderPlan::Gemini))
            && !existing.is_empty()
        {
            return err_response(CaptainError::new(
                ErrorCode::Conflict,
                "Antigravity CLI (agy) uses one active Google sign-in per machine.",
                "Remove the existing Gemini account before connecting a new one.",
            ));
        }
        if state.supervisor.mode() == RuntimeMode::Live {
            let custom_cmd = req.cli_command.trim();
            if custom_cmd.is_empty() {
                if let Err(err) = state
                    .supervisor
                    .ensure_provider_available(ProviderPlan::Gemini)
                {
                    return err_response(err);
                }
                if let Err(err) = crate::live_probe::verify_agy_cli_signed_in().await {
                    return err_response(err);
                }
            } else if crate::supervisor::resolve_cli_command(custom_cmd).is_none() {
                return err_response(CaptainError::new(
                    ErrorCode::ProviderUnavailable,
                    format!("Gemini CLI command `{custom_cmd}` was not found."),
                    "Provide an executable path or command on PATH, or leave CLI command blank to use `agy`.",
                ));
            }
        }
        req.auth_method = "agy_cli".to_string();
        req.config_dir.clear();
        req.env_var_name.clear();
        req.workspace_ref.clear();
        if req.label.trim().is_empty() {
            req.label = "Antigravity".to_string();
        }
    }
    if req.provider == ProviderPlan::Grok {
        let custom_cmd = req.cli_command.trim().to_string();
        let custom_dir = req.config_dir.trim().to_string();
        if req.auth_method.trim().is_empty() {
            req.auth_method = if !custom_cmd.is_empty() {
                "cli_wrapper".to_string()
            } else {
                "grok_cli".to_string()
            };
        }
        if req.env_var_name.trim().is_empty() && !custom_dir.is_empty() {
            req.env_var_name = "GROK_HOME".to_string();
        }
        if state.supervisor.mode() == RuntimeMode::Live
            && !req.auth_method.eq_ignore_ascii_case("local")
        {
            let resolved_bin = if !custom_cmd.is_empty() {
                let Some(bin) = crate::supervisor::resolve_cli_command(&custom_cmd) else {
                    return err_response(CaptainError::new(
                        ErrorCode::ProviderUnavailable,
                        format!("Grok CLI command `{custom_cmd}` was not found."),
                        "Provide an executable path or command on PATH, or leave CLI command blank to use `grok`.",
                    ));
                };
                if crate::supervisor::is_legacy_regex_grok_binary(&bin) {
                    return err_response(CaptainError::new(
                        ErrorCode::ProviderUnavailable,
                        format!("`{custom_cmd}` resolved to legacy regex grok, not Grok Build."),
                        format!(
                            "Install Grok Build with `{}` or point to `~/.grok/bin/grok`.",
                            ProviderPlan::Grok.install_hint()
                        ),
                    ));
                }
                Some(bin)
            } else {
                if let Err(err) = state
                    .supervisor
                    .ensure_provider_available(ProviderPlan::Grok)
                {
                    return err_response(err);
                }
                crate::supervisor::resolve_cli_binary_for_plan(ProviderPlan::Grok)
            };
            if req.auth_method.eq_ignore_ascii_case("grok_cli") {
                let grok_home = (!custom_dir.is_empty())
                    .then(|| helmroom_core::platform::expand_home(&custom_dir));
                match crate::live_probe::probe_grok_whoami(
                    resolved_bin.as_deref(),
                    grok_home.as_deref(),
                )
                .await
                {
                    Ok(info) => {
                        if req.label.trim().is_empty() {
                            req.label = if !info.email.is_empty() {
                                info.email
                            } else {
                                "Grok".to_string()
                            };
                        }
                    }
                    Err(err) => return err_response(err),
                }
            }
        }
        if req.label.trim().is_empty() {
            req.label = "Grok".to_string();
        }
    }
    if req.auth_method.eq_ignore_ascii_case("local")
        || (req.cli_command.trim().is_empty()
            && req.secret_value.trim().is_empty()
            && matches!(
                req.config_dir.trim(),
                "~/.claude" | "~/.codex" | "~/.gemini" | "~/.config/opencode" | "~/.pi/agent"
            ))
    {
        return err_response(CaptainError::new(
            ErrorCode::InvalidInput,
            "Local CLI folder profiles are disabled. Connect your account through the provider setup flow instead.",
            "Open Settings -> Plans & Usage and authenticate via Setup Token, Device Code, Google OAuth, or API Key.",
        ));
    }
    match state.store.create_provider_account(&principal, &req) {
        Ok(mut account) => {
            if state.supervisor.mode() == RuntimeMode::Live {
                // why: a provider's usage API can take ten seconds to answer; past the wait the probe finishes on its own and announces its numbers
                state
                    .usage_refresher
                    .refresh_after_account_change(&principal.workspace_id, account.provider)
                    .await;
                if let Ok(list) = state
                    .store
                    .list_provider_accounts(&principal.workspace_id, Some(account.provider))
                    && let Some(fresh) = list.into_iter().find(|a| a.id == account.id)
                {
                    account = fresh;
                }
            } else {
                let upd = AccountProbeUpdate {
                    five_hour_left_pct: if matches!(
                        account.provider,
                        ProviderPlan::OpenRouter | ProviderPlan::Grok
                    ) {
                        None
                    } else {
                        Some(100)
                    },
                    five_hour_resets_at: if matches!(
                        account.provider,
                        ProviderPlan::OpenRouter | ProviderPlan::Grok
                    ) {
                        String::new()
                    } else {
                        "in 5h 0m".to_string()
                    },
                    weekly_left_pct: Some(100),
                    weekly_resets_at: if account.provider == ProviderPlan::OpenRouter {
                        "Pay-as-you-go".to_string()
                    } else {
                        "in 7d 0h".to_string()
                    },
                    credit_balance_micros: if account.provider == ProviderPlan::OpenRouter {
                        Some(25_000_000)
                    } else {
                        None
                    },
                    local_tokens_5h: 0,
                    local_tokens_7d: 0,
                    cache_hit_pct: 0,
                    estimated_cost_micros: 0,
                    usage_buckets: if account.provider == ProviderPlan::Grok {
                        vec![helmroom_core::types::UsageBucket {
                            id: "grok-weekly".to_string(),
                            label: "7-day weekly".to_string(),
                            left_pct: Some(100),
                            resets_at: "in 7d 0h".to_string(),
                            detail: "Premium".to_string(),
                        }]
                    } else {
                        Vec::new()
                    },
                    status_note: if account.provider == ProviderPlan::OpenCodeGo
                        && !account.workspace_ref.is_empty()
                    {
                        format!("Workspace {} connected", account.workspace_ref)
                    } else {
                        "Connected and ready for routing".to_string()
                    },
                };
                let _ = state.store.update_account_probe_snapshot(
                    &principal.workspace_id,
                    &account.id,
                    &upd,
                );
                if let Ok(list) = state
                    .store
                    .list_provider_accounts(&principal.workspace_id, Some(account.provider))
                    && let Some(fresh) = list.into_iter().find(|a| a.id == account.id)
                {
                    account = fresh;
                }
            }
            invalidate_models(&state, &principal.workspace_id);
            state.supervisor.invalidate_provider_probe_cache();
            announce_accounts_changed(&state, &principal);
            ok_json(account)
        }
        Err(err) => err_response(err),
    }
}

async fn detect_local_accounts(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            let principal = match resolve_request_principal(&state, &headers, false) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            if principal.actor_type != ActorType::System
                && let Err(err) = principal.require_scope(Scope::AdminTokens)
            {
                return err_response(err);
            }
            let mut candidates = Vec::new();
            if state.supervisor.mode() == RuntimeMode::Live
                && let Some(grok_cand) = crate::live_probe::detect_local_grok_candidate(
                    &state.store,
                    &principal.workspace_id,
                )
                .await
            {
                candidates.push(grok_cand);
            }
            ok_json(DetectLocalProfilesResponse { candidates })
        })
        .await
}

async fn start_account_auth(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<StartProviderAuthRequest>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    if principal.actor_type != ActorType::System
        && let Err(err) = principal.require_scope(Scope::AdminTokens)
    {
        return err_response(err);
    }
    let origin = if state.supervisor.daemon_url().trim().is_empty() {
        format!("http://{}", state.config.listen)
    } else {
        state.supervisor.daemon_url().to_string()
    };
    match state
        .auth_flows
        .start_flow(
            Arc::clone(&state.store),
            state.supervisor.mode(),
            &origin,
            principal,
            &req,
        )
        .await
    {
        Ok(status) => ok_json(status),
        Err(err) => err_response(err),
    }
}

async fn cancel_account_auth(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    if principal.actor_type != ActorType::System
        && let Err(err) = principal.require_scope(Scope::AdminTokens)
    {
        return err_response(err);
    }
    match state.auth_flows.cancel_flow(&principal.workspace_id, &id) {
        Ok(()) => ok_json(json!({ "cancelled": true, "flow_id": id })),
        Err(err) => err_response(err),
    }
}

async fn poll_account_auth(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, false) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    if principal.actor_type != ActorType::System
        && let Err(err) = principal.require_scope(Scope::AdminTokens)
    {
        return err_response(err);
    }
    match state.auth_flows.get_flow(&principal.workspace_id, &id) {
        Ok(status) => {
            if status.state == "completed" {
                state.supervisor.invalidate_provider_probe_cache();
                let first = {
                    let mut last = state.announced_auth_flow.lock();
                    let first = *last != id;
                    last.clone_from(&id);
                    first
                };
                if first {
                    // why: once per sign-in, or repeated polls would keep throwing away the model list that is being fetched
                    invalidate_models(&state, &principal.workspace_id);
                    announce_accounts_changed(&state, &principal);
                }
            }
            ok_json(status)
        }
        Err(err) => err_response(err),
    }
}

async fn complete_account_auth(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<CompleteProviderAuthRequest>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    if principal.actor_type != ActorType::System
        && let Err(err) = principal.require_scope(Scope::AdminTokens)
    {
        return err_response(err);
    }
    match state
        .auth_flows
        .complete_flow(
            Arc::clone(&state.store),
            state.supervisor.mode(),
            &principal,
            &id,
            &req,
        )
        .await
    {
        Ok(status) => {
            if status.state == "completed" {
                invalidate_models(&state, &principal.workspace_id);
                state.supervisor.invalidate_provider_probe_cache();
                announce_accounts_changed(&state, &principal);
            }
            ok_json(status)
        }
        Err(err) => err_response(err),
    }
}

#[derive(Debug, Deserialize)]
struct GeminiCallbackQuery {
    state: Option<String>,
    code: Option<String>,
    error: Option<String>,
}

fn escape_html(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn callback_html_response(status: StatusCode, title: &str, body_text: &str) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(STRICT_CSP),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head><body><h2>{title}</h2><p>{body_text}</p></body></html>"
    );
    (status, headers, Html(html)).into_response()
}

async fn gemini_oauth_callback(
    State(state): State<Arc<AppState>>,
    Query(q): Query<GeminiCallbackQuery>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Some(err_code) = q.error.filter(|s| !s.trim().is_empty()) {
        let safe = escape_html(&err_code);
        return callback_html_response(
            StatusCode::BAD_REQUEST,
            "Google sign-in cancelled",
            &format!("Google returned: {safe}. Return to Helmroom to retry."),
        );
    }
    let flow_id = q.state.unwrap_or_default();
    let code = q.code.unwrap_or_default();
    if flow_id.trim().is_empty() || code.trim().is_empty() {
        return callback_html_response(
            StatusCode::BAD_REQUEST,
            "Missing OAuth parameters",
            "Return to Helmroom and retry Connect Gemini.",
        );
    }
    match state
        .auth_flows
        .handle_gemini_oauth_callback(
            Arc::clone(&state.store),
            state.supervisor.mode(),
            &flow_id,
            &code,
        )
        .await
    {
        Ok(acc) => {
            invalidate_models(&state, &acc.workspace_id);
            state.supervisor.invalidate_provider_probe_cache();
            let owner = Principal::operator(acc.workspace_id.clone(), "system:oauth");
            announce_accounts_changed(&state, &owner);
            let label_safe = escape_html(&acc.label);
            callback_html_response(
                StatusCode::OK,
                &format!("Connected Gemini ({label_safe})"),
                "Your Google Gemini plan credentials were saved securely to Helmroom. You can close this tab.",
            )
        }
        Err(err) => {
            let msg_safe = escape_html(&err.message);
            callback_html_response(
                StatusCode::BAD_REQUEST,
                "Could not finish Gemini sign-in",
                &msg_safe,
            )
        }
    }
}

async fn update_account(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<UpdateAccountRequest>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let aid = match AccountId::parse(&id) {
        Ok(a) => a,
        Err(err) => return err_response(err),
    };
    match state.store.update_provider_account(&principal, &aid, &req) {
        Ok(mut account) => {
            if state.supervisor.mode() == RuntimeMode::Live {
                // why: bounded like account creation, so one slow provider API cannot stall the save
                state
                    .usage_refresher
                    .refresh_after_account_change(&principal.workspace_id, account.provider)
                    .await;
                if let Ok(list) = state
                    .store
                    .list_provider_accounts(&principal.workspace_id, Some(account.provider))
                    && let Some(fresh) = list.into_iter().find(|a| a.id == account.id)
                {
                    account = fresh;
                }
            }
            invalidate_models(&state, &principal.workspace_id);
            state.supervisor.invalidate_provider_probe_cache();
            announce_accounts_changed(&state, &principal);
            ok_json(account)
        }
        Err(err) => err_response(err),
    }
}

async fn delete_account(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let aid = match AccountId::parse(&id) {
        Ok(a) => a,
        Err(err) => return err_response(err),
    };
    match state.store.delete_provider_account(&principal, &aid) {
        Ok(()) => {
            invalidate_models(&state, &principal.workspace_id);
            state.supervisor.invalidate_provider_probe_cache();
            announce_accounts_changed(&state, &principal);
            ok_json(json!({ "deleted": true, "id": id }))
        }
        Err(err) => err_response(err),
    }
}

async fn get_worker_defaults(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            let principal = match resolve_request_principal(&state, &headers, false) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            match state.store.get_worker_defaults(&principal.workspace_id) {
                Ok(defaults) => ok_json(defaults),
                Err(err) => err_response(err),
            }
        })
        .await
}

async fn set_worker_defaults(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<UpdateWorkerDefaultsRequest>,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            let principal = match resolve_request_principal(&state, &headers, true) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            match state.store.set_worker_defaults(&principal, &req) {
                Ok(defaults) => {
                    state.supervisor.notify_worker_slot_available();
                    state.supervisor.publish_latest_events(&principal, 0);
                    ok_json(defaults)
                }
                Err(err) => err_response(err),
            }
        })
        .await
}

async fn doctor(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            if let Err(err) = resolve_request_principal(&state, &headers, false) {
                return err_response(err);
            }
            let db_integrity = state.store.integrity_check().unwrap_or_else(|e| e.message);
            state.supervisor.invalidate_provider_probe_cache();
            let providers = state.supervisor.probe_providers();
            let ready = providers.iter().filter(|p| p.available).count();
            let checks = vec![
                DoctorCheck {
                    name: "sqlite_integrity".to_string(),
                    ok: db_integrity == "ok",
                    detail: db_integrity.clone(),
                },
                DoctorCheck {
                    name: "providers".to_string(),
                    ok: ready > 0,
                    detail: format!("{ready}/{} provider harnesses ready", providers.len()),
                },
                DoctorCheck {
                    name: "telemetry".to_string(),
                    ok: true,
                    detail: "zero unsolicited outbound network calls".to_string(),
                },
            ];
            ok_json(DoctorReport {
                ok: db_integrity == "ok",
                version: env!("CARGO_PKG_VERSION").to_string(),
                protocol: PROTOCOL_VERSION,
                mode: state.supervisor.mode().as_str().to_string(),
                listen: state.config.listen.to_string(),
                data_dir: helmroom_core::security::redact_secrets(
                    &state.config.data_dir.display().to_string(),
                ),
                db_integrity,
                providers_ready: ready,
                providers_total: providers.len(),
                checks,
            })
        })
        .await
}

async fn auth_status(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    permit
        .run(async move {
            let ws = WorkspaceId::default_workspace();
            let has_operator = state.store.has_any_operator(&ws).unwrap_or(false);
            let current = resolve_request_principal(&state, &headers, false).ok();
            ok_json(json!({
                "terminal_enabled": crate::terminal_api::enabled(&state),
                "bootstrapped": has_operator,
                "authenticated": current.is_some(),
                "actor_type": current.as_ref().map(|p| p.actor_type.as_str()),
                "actor_id": current.as_ref().map(|p| p.actor_id.as_str()),
                "mode": state.supervisor.mode().as_str(),
                "listen": state.config.listen.to_string(),
            }))
        })
        .await
}

async fn auth_bootstrap(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    // why: without this, two concurrent requests could both see no operator and both become owner
    let _bootstrap = state.bootstrap_lock.lock().await;
    let ws = WorkspaceId::default_workspace();
    match state.store.has_any_operator(&ws) {
        Ok(true) => {
            return err_response(CaptainError::new(
                ErrorCode::Conflict,
                "An operator account is already initialized.",
                "Sign in at /v1/auth/login or run `helmroomd reset-password` over SSH.",
            ));
        }
        Ok(false) => {}
        Err(err) => return err_response(err),
    }

    let Ok(_auth_permit) = Arc::clone(&state.auth_semaphore).try_acquire_owned() else {
        return err_response(CaptainError::new(
            ErrorCode::Overloaded,
            "Auth worker pool busy.",
            "Retry in a moment.",
        ));
    };

    let store = Arc::clone(&state.store);
    let handle = req.handle;
    let password = req.password;
    let res = tokio::task::spawn_blocking(move || {
        let _guard = (_auth_permit, _permit);
        store.create_operator(&ws, &handle, &password)
    })
    .await;
    match res {
        Ok(Ok(op)) => {
            state.terminals.bootstrapped();
            ok_json(op)
        }
        Ok(Err(err)) => err_response(err),
        Err(_) => err_response(CaptainError::new(
            ErrorCode::Internal,
            "Auth worker task failed.",
            "Retry bootstrap.",
        )),
    }
}

struct ClientIp(String);

impl<S: Send + Sync> FromRequestParts<S> for ClientIp {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let ip = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(a)| a.ip().to_string())
            .unwrap_or_else(|| "127.0.0.1".to_string());
        Ok(Self(ip))
    }
}

async fn auth_login(
    State(state): State<Arc<AppState>>,
    ClientIp(ip_key): ClientIp,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let handle = req.handle.trim().to_ascii_lowercase();

    if let Err((err, retry_after)) = state.store.check_login_rate_limit(&ip_key, &handle) {
        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(PROTOCOL_HEADER, HeaderValue::from(PROTOCOL_VERSION));
        if let Ok(hv) = HeaderValue::from_str(&retry_after.to_string()) {
            resp_headers.insert(header::RETRY_AFTER, hv);
        }
        return (
            StatusCode::TOO_MANY_REQUESTS,
            resp_headers,
            Json(err.envelope()),
        )
            .into_response();
    }

    let Ok(_auth_permit) = Arc::clone(&state.auth_semaphore).try_acquire_owned() else {
        return err_response(CaptainError::new(
            ErrorCode::Overloaded,
            "Auth worker pool saturated.",
            "Retry in a few seconds.",
        ));
    };

    let ws = WorkspaceId::default_workspace();
    let store = Arc::clone(&state.store);
    let password = req.password;
    let handle_clone = handle.clone();
    let verified = tokio::task::spawn_blocking(move || {
        let _guard = (_auth_permit, _permit);
        let found = store.lookup_operator_hash(&ws, &handle_clone)?;
        let (op_id, ok) = match found {
            Some((id, hash)) => {
                let valid = verify_password(&password, &hash);
                (Some(id), valid)
            }
            None => {
                verify_decoy_password(&password);
                (None, false)
            }
        };
        store.complete_operator_login(&ws, &ip_key, &handle_clone, op_id.as_deref(), ok)
    })
    .await;

    match verified {
        Ok(Ok(cookie_val)) => {
            let secure_attr = if state.config.secure_cookies {
                "; Secure"
            } else {
                ""
            };
            let cookie = format!(
                "{SESSION_COOKIE_NAME}={cookie_val}; Path=/; HttpOnly; SameSite=Lax; Max-Age=43200{secure_attr}"
            );
            let mut out_headers = HeaderMap::new();
            out_headers.insert(PROTOCOL_HEADER, HeaderValue::from(PROTOCOL_VERSION));
            if let Ok(hv) = HeaderValue::from_str(&cookie) {
                out_headers.insert(header::SET_COOKIE, hv);
            }
            (
                StatusCode::OK,
                out_headers,
                Json(json!({ "authenticated": true, "handle": handle })),
            )
                .into_response()
        }
        Ok(Err(err)) => err_response(err),
        Err(_) => err_response(CaptainError::new(
            ErrorCode::Internal,
            "Login verification failed.",
            "Retry sign-in.",
        )),
    }
}

async fn auth_logout(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Some(cookie) = extract_session_cookie(&headers) {
        let _ = state.store.revoke_session_cookie(&cookie);
        state.terminals.revoke(&helmroom_store::hash_token(&cookie));
    }
    let mut out_headers = HeaderMap::new();
    out_headers.insert(PROTOCOL_HEADER, HeaderValue::from(PROTOCOL_VERSION));
    out_headers.append(
        header::SET_COOKIE,
        HeaderValue::from_static("helmroom_session=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0"),
    );
    out_headers.append(
        header::SET_COOKIE,
        HeaderValue::from_static("captain_session=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0"),
    );
    (
        StatusCode::OK,
        out_headers,
        Json(json!({ "authenticated": false })),
    )
        .into_response()
}

async fn list_tokens(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, false) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    match state.store.list_tokens(&principal) {
        Ok(tokens) => ok_json(json!({ "tokens": tokens })),
        Err(err) => err_response(err),
    }
}

async fn mint_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<MintTokenRequest>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let actor_type = match ActorType::parse(&req.role) {
        Ok(at) => at,
        Err(err) => return err_response(err),
    };
    let scopes: BTreeSet<Scope> = match req.scopes {
        Some(list) => {
            let mut set = BTreeSet::new();
            for s in list {
                match Scope::parse(&s) {
                    Ok(sc) => {
                        set.insert(sc);
                    }
                    Err(err) => return err_response(err),
                }
            }
            set
        }
        None => match actor_type {
            ActorType::Operator => Scope::operator_scopes(),
            ActorType::Captain => Scope::captain_scopes(),
            ActorType::Worker => Scope::worker_scopes(),
            ActorType::ExternalAgent | ActorType::System => Scope::external_agent_scopes(),
        },
    };
    let actor_id = format!("{}:{}", actor_type.as_str(), req.label.trim());
    match state.store.mint_token(
        &principal,
        &req.label,
        actor_type,
        &actor_id,
        req.mission_id.as_ref(),
        req.worker_id.as_ref(),
        scopes.clone(),
        None,
    ) {
        Ok((token_id, token)) => ok_json(MintTokenResponse {
            token_id,
            token,
            role: actor_type.as_str().to_string(),
            scopes: scopes.iter().map(|s| s.as_str().to_string()).collect(),
        }),
        Err(err) => err_response(err),
    }
}

async fn revoke_token(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    match state.store.revoke_token(&principal, &id) {
        Ok(()) => ok_json(json!({ "revoked": true, "token_id": id })),
        Err(err) => err_response(err),
    }
}

fn count_open_inbox(
    state: &AppState,
    principal: &Principal,
) -> std::collections::BTreeMap<String, u32> {
    let mut counts = std::collections::BTreeMap::new();
    for item in state
        .store
        .list_inbox(principal, None, true)
        .unwrap_or_default()
    {
        *counts
            .entry(item.mission_id.as_str().to_string())
            .or_insert(0) += 1;
    }
    counts
}

async fn list_missions(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    blocking_read(state, headers.clone(), move |state, principal| {
        principal.require_scope(Scope::MissionRead)?;
        Validator::new(
            state,
            principal,
            &headers,
            &("missions", state.supervisor.live_pids(None)),
        )?
        .respond(|| {
            let missions = state.store.list_missions(principal)?;
            Ok(ok_json(ListMissionsResponse {
                run_states: state.supervisor.get_all_captain_run_states(&missions),
                open_inbox_counts: count_open_inbox(state, principal),
                missions,
            }))
        })
    })
    .await
}

async fn create_mission(
    permit: RequestPermit,
    state: State<Arc<AppState>>,
    headers: HeaderMap,
    req: Json<CreateMissionRequest>,
) -> Response {
    permit
        .run(create_mission_on_pool(state, headers, req))
        .await
}

async fn create_mission_on_pool(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateMissionRequest>,
) -> Response {
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    if let Some(pid) = &req.project_id {
        match state.store.list_projects(&principal) {
            Ok(projects) if projects.iter().any(|p| &p.id == pid) => {}
            Ok(_) => {
                return err_response(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Project '{}' not found.", pid.as_str()),
                    "Pick an existing project, or leave it blank to create an unassigned Captain.",
                ));
            }
            Err(err) => return err_response(err),
        }
    }
    if let Some(profile_id) = req.sandbox_profile_id.as_ref()
        && let Err(err) = state
            .store
            .check_sandbox_assignment(&principal, Some(profile_id), false)
    {
        return err_response(err);
    }
    let branch = req.target_branch.as_deref().unwrap_or("");
    match state.store.create_mission_full(
        &principal,
        req.project_id.as_ref(),
        req.account_id.as_ref(),
        req.captain_name.as_deref(),
        req.captain_avatar.as_deref(),
        &req.title,
        &req.goal,
        &req.repo_path,
        branch,
        req.captain_provider,
        req.captain_model.as_deref(),
        req.captain_reasoning,
    ) {
        Ok(mission) => {
            let mission = match req.sandbox_profile_id.as_ref() {
                Some(profile_id) => match state
                    .store
                    .set_mission_sandbox_profile(&principal, &mission.id, Some(profile_id), false)
                    .and_then(|()| state.store.get_mission(&principal, &mission.id))
                {
                    Ok(updated) => updated,
                    Err(err) => return err_response(err),
                },
                None => mission,
            };
            // why: a Captain in a VM with no callback URL has no way back to Helmroom, so it must not promise a crew
            let solo_sandbox = state
                .store
                .resolve_effective_sandbox_profile(&mission.workspace_id, &mission.id, None)
                .ok()
                .flatten()
                .filter(|profile| {
                    !profile.kind.is_local()
                        && profile.enabled
                        && profile.callback_url.trim().is_empty()
                })
                .map(|profile| profile.kind.display_name());
            let intro = captain_intro(&mission.captain_name, &mission.title, solo_sandbox);
            let _ = state.store.append_chat_reply(
                &mission.workspace_id,
                &mission.id,
                None,
                &mission.captain_name,
                "captain",
                &intro,
            );
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(mission)
        }
        Err(err) => err_response(err),
    }
}

/// The first message in a new Captain's room. `solo_sandbox` names the provider when the Captain runs in a VM that cannot call back.
fn captain_intro(captain_name: &str, title: &str, solo_sandbox: Option<&str>) -> String {
    let about = if title == captain_name {
        String::new()
    } else {
        format!(" \"{title}\"")
    };
    match solo_sandbox {
        Some(provider) => {
            let work = if about.is_empty() {
                String::new()
            } else {
                format!(" on{about}")
            };
            format!(
                "Hi, I am {captain_name}. I run in a MicroVM ({provider}) in Solo mode: I can work{work} and reply here, but I cannot spawn crewmates or message others until a Callback URL is set on the sandbox profile."
            )
        }
        None => format!(
            "Hi, I am {captain_name}. Ready to coordinate{about} and spin up specialist crewmates whenever you are."
        ),
    }
}

async fn reorder_missions(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ReorderMissionsRequest>,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            let principal = match resolve_request_principal(&state, &headers, true) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            match state.store.reorder_missions(&principal, &req) {
                Ok(missions) => {
                    state.supervisor.publish_latest_events(&principal, 0);
                    ok_json(ReorderMissionsResponse { missions })
                }
                Err(err) => err_response(err),
            }
        })
        .await
}

async fn update_mission(
    permit: RequestPermit,
    state: State<Arc<AppState>>,
    id: AxumPath<String>,
    headers: HeaderMap,
    req: Json<UpdateMissionRequest>,
) -> Response {
    permit
        .run(update_mission_on_pool(state, id, headers, req))
        .await
}

async fn update_mission_on_pool(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<UpdateMissionRequest>,
) -> Response {
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let mid = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    let project_ref = req.project_id.as_ref().map(|inner| inner.as_ref());
    if let Some(change) = req.sandbox_profile_id.as_ref()
        && let Err(err) = state
            .store
            .check_sandbox_assignment(&principal, change.as_ref(), true)
    {
        return err_response(err);
    }
    match state.store.update_mission(
        &principal,
        &mid,
        project_ref,
        req.captain_name.as_deref(),
        req.captain_avatar.as_deref(),
    ) {
        Ok(mission) => {
            let mission = match req.sandbox_profile_id.as_ref() {
                Some(change) => match state
                    .store
                    .set_mission_sandbox_profile(&principal, &mid, change.as_ref(), true)
                    .and_then(|()| state.store.get_mission(&principal, &mid))
                {
                    Ok(updated) => updated,
                    Err(err) => return err_response(err),
                },
                None => mission,
            };
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(mission)
        }
        Err(err) => err_response(err),
    }
}

async fn update_mission_profile(
    permit: RequestPermit,
    state: State<Arc<AppState>>,
    id: AxumPath<String>,
    headers: HeaderMap,
    req: Json<UpdateNodeProfileRequest>,
) -> Response {
    permit
        .run(update_mission_profile_on_pool(state, id, headers, req))
        .await
}

async fn update_mission_profile_on_pool(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<UpdateNodeProfileRequest>,
) -> Response {
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let mid = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    if let Err(err) = require_captain_control(&principal, &mid) {
        return err_response(err);
    }
    match state.store.update_mission_profile(
        &principal,
        &mid,
        req.provider,
        &req.model,
        req.reasoning_effort,
        req.account_id.as_ref(),
    ) {
        Ok(mission) => {
            state.supervisor.clear_run_state(&mission.id, None);
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(mission)
        }
        Err(err) => err_response(err),
    }
}

#[derive(Debug, Default, Deserialize)]
struct MissionDetailQuery {
    #[serde(default)]
    lite: Option<String>,
    finished_limit: Option<usize>,
}

async fn get_mission(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<MissionDetailQuery>,
    headers: HeaderMap,
) -> Response {
    blocking_read(state, headers.clone(), move |state, principal| {
        let store = &state.store;
        let mid = MissionId::parse(&id)?;
        // why: web console room refreshes pass lite=true so SSE ticks do not scan tens of thousands of workspace files on every event
        let is_lite = matches!(
            q.lite.as_deref().map(str::trim),
            Some("1" | "true" | "TRUE" | "yes")
        );
        let validator = if is_lite {
            principal.require_scope(Scope::MissionRead)?;
            principal.require_scope(Scope::InboxRead)?;
            principal.require_scope(Scope::WorkerRead)?;
            Some(Validator::new(
                state,
                principal,
                &headers,
                &(
                    "mission-lite",
                    &mid,
                    q.finished_limit,
                    state.supervisor.live_pids(Some(&mid)),
                ),
            )?)
        } else {
            None
        };
        let mission = store.get_mission(principal, &mid)?;
        let load = || {
            let inbox = store.list_inbox(principal, Some(&mid), false)?;
            let messages = if is_lite {
                Vec::new()
            } else {
                store.list_mission_messages(principal, &mid)?
            };
            let shared_dir = store.shared_workspace_dir(&mid).display().to_string();
            let workers = match (is_lite, q.finished_limit) {
                (true, Some(limit)) => store.list_workers_lite_limited(principal, &mid, limit)?,
                (true, None) => store.list_workers_lite(principal, Some(&mid))?,
                (false, _) => store.list_workers(principal, Some(&mid))?,
            };
            let (chat_messages, shared_files, shared_folders, shared_files_truncated) = if is_lite {
                (Vec::new(), Vec::new(), Vec::new(), false)
            } else {
                let chat_messages = store.list_chat_messages(principal, &mid, None)?;
                let (files, folders, _total, truncated) =
                    store.list_shared_workspace_with_stats(principal, &mid)?;
                (chat_messages, files, folders, truncated)
            };
            let (captain_run_state, worker_run_states) = if is_lite {
                state
                    .supervisor
                    .get_lite_mission_run_states(&mission, &workers)
            } else {
                state.supervisor.get_mission_run_states(&mission, &workers)
            };
            Ok(ok_json(MissionDetailResponse {
                mission,
                workers,
                inbox,
                messages,
                chat_messages,
                shared_files,
                shared_folders,
                shared_dir: helmroom_core::security::redact_secrets(&shared_dir),
                shared_files_truncated,
                captain_run_state: Some(captain_run_state),
                worker_run_states,
            }))
        };
        match validator {
            Some(tag) => tag.respond(load),
            None => load(),
        }
    })
    .await
}

/// Accepts either a JSON body decoded by Axum's `Json<T>` extractor or an empty body (defaulting
/// to `T::default()`), while still rejecting malformed JSON or non-empty non-JSON payloads.
fn resolve_optional_json_request<T: Default>(
    headers: &HeaderMap,
    body: Result<Json<T>, JsonRejection>,
    label: &str,
    hint: &str,
) -> Result<T, CaptainError> {
    let content_len = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    let has_transfer_encoding = headers.contains_key(header::TRANSFER_ENCODING);
    let is_empty_body = match content_len {
        Some(0) => true,
        Some(_) => false,
        None => !has_transfer_encoding,
    };
    match body {
        Ok(Json(req)) => Ok(req),
        Err(JsonRejection::MissingJsonContentType(_) | JsonRejection::JsonSyntaxError(_))
            if is_empty_body =>
        {
            Ok(T::default())
        }
        Err(err) => Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid {label} payload: {err}"),
            hint,
        )),
    }
}

/// Reads are workspace-wide, so handlers that change a Captain's own turn, context or profile must
/// check the caller themselves: only the operator or that Captain, never one of its crewmates.
fn require_captain_control(
    principal: &Principal,
    mission_id: &MissionId,
) -> Result<(), CaptainError> {
    principal.require_mission_access(mission_id)?;
    if principal.actor_type == ActorType::Worker {
        return Err(CaptainError::new(
            ErrorCode::Forbidden,
            "A crewmate cannot control its Captain.",
            "Message your Captain with `helmroom chat send` instead.",
        ));
    }
    Ok(())
}

/// A crewmate may control itself and its descendants; a Captain, any crewmate in its own mission.
fn require_worker_control(
    state: &AppState,
    principal: &Principal,
    worker: &Worker,
) -> Result<(), CaptainError> {
    principal.require_mission_access(&worker.mission_id)?;
    if principal.actor_type != ActorType::Worker
        || principal.worker_scope.as_ref() == Some(&worker.id)
    {
        return Ok(());
    }
    state
        .store
        .resolve_authorized_worker_subtree(principal, &worker.id)
        .map(|_| ())
}

async fn cancel_mission_turn(
    permit: RequestPermit,
    state: State<Arc<AppState>>,
    id: AxumPath<String>,
    headers: HeaderMap,
    body: Result<Json<CancelTurnRequest>, JsonRejection>,
) -> Response {
    permit
        .run(cancel_mission_turn_on_pool(state, id, headers, body))
        .await
}

async fn cancel_mission_turn_on_pool(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    body: Result<Json<CancelTurnRequest>, JsonRejection>,
) -> Response {
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let mid = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    if let Err(err) = require_captain_control(&principal, &mid) {
        return err_response(err);
    }
    let req = match resolve_optional_json_request(
        &headers,
        body,
        "cancel-turn",
        "Send an empty body or JSON with a supported `mode`.",
    ) {
        Ok(r) => r,
        Err(err) => return err_response(err),
    };
    let mission = match state.store.get_mission(&principal, &mid) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    match state
        .supervisor
        .cancel_captain_turn(&principal, &mission, req.mode)
        .await
    {
        Ok(status) => ok_json(json!({ "cancelled": true, "mode": req.mode, "run_state": status })),
        Err(err) => err_response(err),
    }
}

async fn cancel_worker_turn(
    permit: RequestPermit,
    state: State<Arc<AppState>>,
    id: AxumPath<String>,
    headers: HeaderMap,
    body: Result<Json<CancelTurnRequest>, JsonRejection>,
) -> Response {
    permit
        .run(cancel_worker_turn_on_pool(state, id, headers, body))
        .await
}

async fn cancel_worker_turn_on_pool(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    body: Result<Json<CancelTurnRequest>, JsonRejection>,
) -> Response {
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let wid = match WorkerId::parse(&id) {
        Ok(w) => w,
        Err(err) => return err_response(err),
    };
    let worker = match state.store.get_worker(&principal, &wid) {
        Ok(w) => w,
        Err(err) => return err_response(err),
    };
    if let Err(err) = require_worker_control(&state, &principal, &worker) {
        return err_response(err);
    }
    let req = match resolve_optional_json_request(
        &headers,
        body,
        "cancel-turn",
        "Send an empty body or JSON with a supported `mode`.",
    ) {
        Ok(r) => r,
        Err(err) => return err_response(err),
    };
    let mission = match state.store.get_mission(&principal, &worker.mission_id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    match state
        .supervisor
        .cancel_worker_turn(&principal, &mission, &worker, req.mode)
        .await
    {
        Ok(status) => ok_json(json!({ "cancelled": true, "mode": req.mode, "run_state": status })),
        Err(err) => err_response(err),
    }
}

async fn send_mission_message(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<SendMissionMessageRequest>,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            let principal = match resolve_request_principal(&state, &headers, true) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            let mid = match MissionId::parse(&id) {
                Ok(m) => m,
                Err(err) => return err_response(err),
            };
            match state.store.send_mission_message(
                &principal,
                &mid,
                req.from_mission_id.as_ref(),
                req.correlation_id.as_deref(),
                req.hop_depth.unwrap_or(0),
                &req.body,
            ) {
                Ok(msg) => {
                    state.supervisor.wake_captain_for_mission_message(&msg);
                    state.supervisor.publish_latest_events(&principal, 0);
                    ok_json(msg)
                }
                Err(err) => err_response(err),
            }
        })
        .await
}

async fn archive_mission(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let mid = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    match state
        .supervisor
        .archive_mission_execution(&principal, &mid)
        .await
    {
        Ok(m) => ok_json(m),
        Err(err) => err_response(err),
    }
}

async fn delete_mission(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            let principal = match resolve_request_principal(&state, &headers, true) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            let mid = match MissionId::parse(&id) {
                Ok(m) => m,
                Err(err) => return err_response(err),
            };
            let mission = match state.store.get_mission(&principal, &mid) {
                Ok(m) => m,
                Err(err) => return err_response(err),
            };
            match state
                .supervisor
                .delete_mission_execution(&principal, &mission)
                .await
            {
                Ok((captain_name, deleted_crewmates)) => ok_json(json!({
                    "deleted": true,
                    "id": id,
                    "captain_name": captain_name,
                    "deleted_crewmates": deleted_crewmates,
                })),
                Err(err) => err_response(err),
            }
        })
        .await
}

async fn compact_mission_context(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let mid = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    if let Err(err) = require_captain_control(&principal, &mid) {
        return err_response(err);
    }
    let mission = match state.store.get_mission(&principal, &mid) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    match state
        .supervisor
        .compact_context(&principal, &mission, None)
        .await
    {
        Ok(checkpoint) => ok_json(checkpoint),
        Err(err) => err_response(err),
    }
}

async fn clear_mission_context(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let mid = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    if let Err(err) = require_captain_control(&principal, &mid) {
        return err_response(err);
    }
    let mission = match state.store.get_mission(&principal, &mid) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    match state.supervisor.clear_context(&principal, &mission, None) {
        Ok(checkpoint) => ok_json(checkpoint),
        Err(err) => err_response(err),
    }
}

async fn compact_worker_context(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let wid = match WorkerId::parse(&id) {
        Ok(w) => w,
        Err(err) => return err_response(err),
    };
    let worker = match state.store.get_worker(&principal, &wid) {
        Ok(w) => w,
        Err(err) => return err_response(err),
    };
    if let Err(err) = require_worker_control(&state, &principal, &worker) {
        return err_response(err);
    }
    let mission = match state.store.get_mission(&principal, &worker.mission_id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    match state
        .supervisor
        .compact_context(&principal, &mission, Some(&worker))
        .await
    {
        Ok(checkpoint) => ok_json(checkpoint),
        Err(err) => err_response(err),
    }
}

async fn clear_worker_context(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let wid = match WorkerId::parse(&id) {
        Ok(w) => w,
        Err(err) => return err_response(err),
    };
    let worker = match state.store.get_worker(&principal, &wid) {
        Ok(w) => w,
        Err(err) => return err_response(err),
    };
    if let Err(err) = require_worker_control(&state, &principal, &worker) {
        return err_response(err);
    }
    let mission = match state.store.get_mission(&principal, &worker.mission_id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    match state
        .supervisor
        .clear_context(&principal, &mission, Some(&worker))
    {
        Ok(checkpoint) => ok_json(checkpoint),
        Err(err) => err_response(err),
    }
}

#[derive(Debug, Deserialize)]
struct MissionFilterQuery {
    mission_id: Option<String>,
    only_open: Option<bool>,
}

#[derive(Debug, Deserialize, serde::Serialize)]
struct ListWorkersQuery {
    mission_id: Option<String>,
    #[serde(default)]
    lite: Option<String>,
    /// `1` leaves out every finished crewmate (merged, aborted or failed).
    #[serde(default)]
    active_only: Option<String>,
    /// Keeps at most this many finished crewmates, the most recently updated ones.
    #[serde(default, alias = "finished_limit")]
    terminal_limit: Option<usize>,
}

async fn get_worker(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    blocking_read(state, headers, move |state, principal| {
        let worker = state.store.get_worker(principal, &WorkerId::parse(&id)?)?;
        Ok(ok_json(json!({ "worker": worker })))
    })
    .await
}

async fn list_workers(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ListWorkersQuery>,
    headers: HeaderMap,
) -> Response {
    blocking_read(state, headers.clone(), move |state, principal| {
        let mid = q.mission_id.as_deref().map(MissionId::parse).transpose()?;
        principal.require_scope(Scope::WorkerRead)?;
        Validator::new(state, principal, &headers, &("workers", &q))?.respond(|| {
            // why: both filters are opt-in, so a caller that sends neither still gets every crewmate
            let terminal_limit = if is_truthy_query_flag(q.active_only.as_deref()) {
                Some(0)
            } else {
                q.terminal_limit
            };
            let lite = is_truthy_query_flag(q.lite.as_deref());
            let workers =
                if let (true, Some(id), Some(limit)) = (lite, mid.as_ref(), terminal_limit) {
                    state
                        .store
                        .list_workers_lite_limited(principal, id, limit)?
                } else {
                    let mut workers = if lite {
                        state.store.list_workers_lite(principal, mid.as_ref())?
                    } else {
                        state.store.list_workers(principal, mid.as_ref())?
                    };
                    if let Some(limit) = terminal_limit {
                        keep_recent_finished_workers(&mut workers, limit);
                    }
                    workers
                };
            Ok(ok_json(ListWorkersResponse { workers }))
        })
    })
    .await
}

/// Drops finished crewmates beyond the `limit` most recently updated ones, keeping the order of the rest.
fn keep_recent_finished_workers(workers: &mut Vec<helmroom_core::types::Worker>, limit: usize) {
    let mut finished: Vec<(helmroom_core::clock::Timestamp, WorkerId)> = workers
        .iter()
        .filter(|w| w.state.is_terminal())
        .map(|w| (w.updated_at, w.id.clone()))
        .collect();
    if finished.len() <= limit {
        return;
    }
    finished.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.as_str().cmp(b.1.as_str())));
    let kept: BTreeSet<WorkerId> = finished.into_iter().take(limit).map(|(_, id)| id).collect();
    workers.retain(|w| !w.state.is_terminal() || kept.contains(&w.id));
}

#[derive(Debug, Deserialize)]
struct ChatQuery {
    mission_id: String,
    worker_id: Option<String>,
    limit: Option<usize>,
    before_id: Option<String>,
    after_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WorkspaceFileQuery {
    path: String,
    #[serde(default)]
    transcode: Option<String>,
    #[serde(default)]
    download: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WorkspacePdfInfoQuery {
    path: String,
}

#[derive(Debug, Deserialize)]
struct WorkspacePdfPageQuery {
    path: String,
    #[serde(default)]
    page: Option<u32>,
    #[serde(default)]
    dpi: Option<u32>,
}

async fn list_chat(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ChatQuery>,
    headers: HeaderMap,
) -> Response {
    blocking_read(state, headers, move |state, principal| {
        let mid = MissionId::parse(&q.mission_id)?;
        let wid = q.worker_id.as_deref().map(WorkerId::parse).transpose()?;
        let (messages, has_more) = match (q.before_id.as_deref(), q.after_id.as_deref()) {
            (Some(_), Some(_)) => {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Conflicting chat cursors.",
                    "Use either before_id or after_id.",
                ));
            }
            (None, Some(after)) => state.store.list_chat_messages_after(
                principal,
                &mid,
                wid.as_ref(),
                q.limit,
                after,
            )?,
            (before, None) => state.store.list_chat_messages_page(
                principal,
                &mid,
                wid.as_ref(),
                q.limit,
                before,
            )?,
        };
        Ok(ok_json(ListChatResponse { messages, has_more }))
    })
    .await
}

async fn send_chat(
    permit: RequestPermit,
    state: State<Arc<AppState>>,
    headers: HeaderMap,
    req: Json<SendChatRequest>,
) -> Response {
    permit.run(send_chat_on_pool(state, headers, req)).await
}

async fn send_chat_on_pool(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<SendChatRequest>,
) -> Response {
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let is_human_direct = principal.actor_type == ActorType::Operator
        && req.from_worker_id.is_none()
        && req.from_mission_id.is_none();
    let mut preflight_target: Option<(
        helmroom_core::types::Mission,
        Option<helmroom_core::types::Worker>,
    )> = None;
    if is_human_direct {
        let mission = match state.store.get_mission(&principal, &req.mission_id) {
            Ok(m) => m,
            Err(err) => return err_response(err),
        };
        let worker = match req.target_worker_id.as_ref() {
            Some(wid) => match state.store.get_worker(&principal, wid) {
                Ok(w) => Some(w),
                Err(err) => return err_response(err),
            },
            None => None,
        };
        let target_provider = worker
            .as_ref()
            .map_or(mission.captain_provider, |w| w.provider);
        if let Err(err) = state
            .supervisor
            .preflight_live_chat(&principal.workspace_id, target_provider)
        {
            return err_response(err);
        }
        preflight_target = Some((mission, worker));
    }
    let msg = match state.store.send_chat_message_with_attachments(
        &principal,
        &req.mission_id,
        req.target_worker_id.as_ref(),
        req.from_worker_id.as_ref(),
        req.from_mission_id.as_ref(),
        &req.body,
        &req.attachments,
    ) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    if let Some((mission, worker)) = preflight_target
        && let Err(err) = state
            .supervisor
            .reply_to_human_chat(
                &principal,
                &mission,
                worker.as_ref(),
                &req.body,
                &msg.attachments,
            )
            .await
    {
        state.supervisor.publish_latest_events(&principal, 0);
        return err_response(err);
    } else if !is_human_direct
        && req.target_worker_id.is_none()
        && msg.relation == helmroom_core::types::ChatRelation::PeerCaptain
    {
        let delivered_body =
            crate::supervisor::format_chat_prompt_with_attachments(&req.body, &msg.attachments);
        state.supervisor.wake_captain_for_peer_chat(
            &principal.workspace_id,
            &req.mission_id,
            msg.from_mission_id.as_ref(),
            &msg.sender_name,
            &msg.id,
            &delivered_body,
        );
    } else if !is_human_direct && principal.actor_type != ActorType::Operator {
        let delivered_body =
            crate::supervisor::format_chat_prompt_with_attachments(&req.body, &msg.attachments);
        if let Some(ref target_wid) = req.target_worker_id
            && req.from_worker_id.as_ref() != Some(target_wid)
            && principal.worker_scope.as_ref() != Some(target_wid)
        {
            if principal.actor_type == ActorType::Captain
                && msg.from_worker_id.is_none()
                && msg.relation == helmroom_core::types::ChatRelation::ParentChild
            {
                state.supervisor.evict_queued_crew_report(
                    &principal.workspace_id,
                    &req.mission_id,
                    target_wid,
                    SystemClock.now(),
                );
            }
            let sys_principal =
                Principal::operator(principal.workspace_id.clone(), "system:supervisor");
            if let Ok(worker) = state.store.get_worker(&sys_principal, target_wid)
                && !worker.state.is_terminal()
                && state
                    .supervisor
                    .preflight_live_chat(&principal.workspace_id, worker.provider)
                    .is_ok()
            {
                let reply_hint = match &msg.from_worker_id {
                    Some(src_wid) => format!(
                        "helmroom chat send --mission \"$HELMROOM_MISSION_ID\" --from-crewmate \"$HELMROOM_CREWMATE_ID\" --crewmate {} \"<reply>\"",
                        src_wid.as_str()
                    ),
                    None => "helmroom chat send --mission \"$HELMROOM_MISSION_ID\" --from-crewmate \"$HELMROOM_CREWMATE_ID\" \"<reply>\"".to_string(),
                };
                let prompt_msg = format!(
                    "[Message from {}]: {}\n(If you want to reply to {}, run `{}`. Otherwise finish silently - your final turn output is a private log only and is not sent to {}.)",
                    msg.sender_name, delivered_body, msg.sender_name, reply_hint, msg.sender_name
                );
                let _ = state
                    .supervisor
                    .steer_worker_execution_tagged(
                        &sys_principal,
                        &worker,
                        &prompt_msg,
                        WorkerReplyDestination::Internal,
                        helmroom_core::types::QueuedTurnKind::PeerMessage,
                        msg.sender_name.clone(),
                    )
                    .await;
            }
        } else if req.target_worker_id.is_none()
            && msg.relation == helmroom_core::types::ChatRelation::ParentChild
        {
            let src_id = msg
                .from_worker_id
                .as_ref()
                .map(|w| w.as_str().to_string())
                .unwrap_or_default();
            state.supervisor.queue_captain_crew_report(
                principal.workspace_id.clone(),
                req.mission_id.clone(),
                src_id,
                msg.sender_name.clone(),
                CrewReportKind::ExplicitMessage,
                delivered_body,
            );
        }
    }
    state.supervisor.publish_latest_events(&principal, 0);
    ok_json(msg)
}

enum BroadcastTarget {
    Active(Box<helmroom_core::types::Mission>),
    Unavailable {
        mission_id: MissionId,
        captain_name: String,
        error: String,
    },
}

async fn broadcast_chat(
    permit: RequestPermit,
    state: State<Arc<AppState>>,
    headers: HeaderMap,
    req: Json<BroadcastChatRequest>,
) -> Response {
    permit
        .run(broadcast_chat_on_pool(state, headers, req))
        .await
}

#[allow(clippy::too_many_lines)]
async fn broadcast_chat_on_pool(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<BroadcastChatRequest>,
) -> Response {
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    if principal.actor_type != ActorType::Operator {
        return err_response(CaptainError::new(
            ErrorCode::Forbidden,
            "Only the human operator may broadcast to all Captains.",
            "Run this action as the human operator in the Helmroom UI or with an operator token.",
        ));
    }
    if let Err(err) = principal.require_scope(Scope::MissionRead) {
        return err_response(err);
    }
    if let Err(err) = principal.require_scope(Scope::ChatSend) {
        return err_response(err);
    }
    if req.include_crewmates
        && let Err(err) = principal.require_scope(Scope::WorkerRead)
    {
        return err_response(err);
    }
    let body = match sanitize_user_text("body", &req.body, MAX_MESSAGE_BODY_BYTES) {
        Ok(b) => b,
        Err(err) => return err_response(err),
    };
    let all_missions = match state.store.list_missions(&principal) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    let active_missions: Vec<helmroom_core::types::Mission> = all_missions
        .iter()
        .filter(|m| m.status == MissionStatus::Active)
        .cloned()
        .collect();

    let mut targets: Vec<BroadcastTarget> = Vec::new();
    let audit_target: String;

    if let Some(requested_ids) = req.mission_ids {
        let mut seen = BTreeSet::new();
        let mut deduped = Vec::new();
        for mid in requested_ids {
            if seen.insert(mid.clone()) {
                deduped.push(mid);
            }
        }
        if deduped.is_empty() {
            return err_response(CaptainError::new(
                ErrorCode::InvalidInput,
                "Select at least one active Captain to broadcast to.",
                "Pass one or more active mission IDs, or omit mission_ids to target all active Captains.",
            ));
        }
        for mid in deduped {
            match all_missions.iter().find(|m| m.id == mid) {
                Some(m) if m.status == MissionStatus::Active => {
                    targets.push(BroadcastTarget::Active(Box::new(m.clone())));
                }
                Some(m) => {
                    targets.push(BroadcastTarget::Unavailable {
                        mission_id: mid,
                        captain_name: m.captain_name.clone(),
                        error: "Target Captain is archived and cannot receive chat messages."
                            .to_string(),
                    });
                }
                None => {
                    let id_str = mid.as_str().to_string();
                    targets.push(BroadcastTarget::Unavailable {
                        mission_id: mid,
                        captain_name: id_str.clone(),
                        error: format!("Captain '{id_str}' not found."),
                    });
                }
            }
        }
        if !targets
            .iter()
            .any(|t| matches!(t, BroadcastTarget::Active(_)))
        {
            return err_response(CaptainError::new(
                ErrorCode::InvalidInput,
                "No active Captains matched the requested mission IDs.",
                "Select one or more active Captains and try again.",
            ));
        }
        audit_target = "selection".to_string();
    } else if let Some(ref project_id) = req.project_id {
        let projects = match state.store.list_projects(&principal) {
            Ok(p) => p,
            Err(err) => return err_response(err),
        };
        if !projects.iter().any(|p| &p.id == project_id) {
            return err_response(CaptainError::new(
                ErrorCode::NotFound,
                format!("Project '{}' not found.", project_id.as_str()),
                "Check active projects before broadcasting by project.",
            ));
        }
        for mission in active_missions
            .into_iter()
            .filter(|m| m.project_id.as_ref() == Some(project_id))
        {
            targets.push(BroadcastTarget::Active(Box::new(mission)));
        }
        if targets.is_empty() {
            return err_response(CaptainError::new(
                ErrorCode::InvalidInput,
                "No active Captains found in the selected project.",
                "Choose a project with at least one active Captain or broadcast to all Captains.",
            ));
        }
        audit_target = project_id.as_str().to_string();
    } else {
        for mission in active_missions {
            targets.push(BroadcastTarget::Active(Box::new(mission)));
        }
        if targets.is_empty() {
            return err_response(CaptainError::new(
                ErrorCode::InvalidInput,
                "No active Captains are available to broadcast to.",
                "Create at least one Captain before sending a broadcast.",
            ));
        }
        audit_target = "workspace".to_string();
    }

    let mut results = Vec::with_capacity(targets.len());
    let mut delivered_count = 0usize;
    let mut failed_count = 0usize;

    for target in targets {
        match target {
            BroadcastTarget::Unavailable {
                mission_id,
                captain_name,
                error,
            } => {
                failed_count += 1;
                results.push(BroadcastDeliveryResult {
                    mission_id,
                    captain_name,
                    worker_id: None,
                    worker_name: None,
                    delivered: false,
                    message_id: None,
                    error: Some(error),
                });
            }
            BroadcastTarget::Active(mission) => {
                if let Err(err) = state
                    .supervisor
                    .preflight_live_chat(&principal.workspace_id, mission.captain_provider)
                {
                    failed_count += 1;
                    results.push(BroadcastDeliveryResult {
                        mission_id: mission.id.clone(),
                        captain_name: mission.captain_name.clone(),
                        worker_id: None,
                        worker_name: None,
                        delivered: false,
                        message_id: None,
                        error: Some(err.message),
                    });
                } else {
                    match state.store.send_chat_message_with_attachments(
                        &principal,
                        &mission.id,
                        None,
                        None,
                        None,
                        &body,
                        &[],
                    ) {
                        Err(err) => {
                            failed_count += 1;
                            results.push(BroadcastDeliveryResult {
                                mission_id: mission.id.clone(),
                                captain_name: mission.captain_name.clone(),
                                worker_id: None,
                                worker_name: None,
                                delivered: false,
                                message_id: None,
                                error: Some(err.message),
                            });
                        }
                        Ok(msg) => {
                            match state
                                .supervisor
                                .reply_to_human_chat(
                                    &principal,
                                    &mission,
                                    None,
                                    &body,
                                    &msg.attachments,
                                )
                                .await
                            {
                                Ok(()) => {
                                    delivered_count += 1;
                                    results.push(BroadcastDeliveryResult {
                                        mission_id: mission.id.clone(),
                                        captain_name: mission.captain_name.clone(),
                                        worker_id: None,
                                        worker_name: None,
                                        delivered: true,
                                        message_id: Some(msg.id),
                                        error: None,
                                    });
                                }
                                Err(err) => {
                                    failed_count += 1;
                                    results.push(BroadcastDeliveryResult {
                                        mission_id: mission.id.clone(),
                                        captain_name: mission.captain_name.clone(),
                                        worker_id: None,
                                        worker_name: None,
                                        delivered: false,
                                        message_id: Some(msg.id),
                                        error: Some(err.message),
                                    });
                                }
                            }
                        }
                    }
                }

                if req.include_crewmates {
                    let workers = match state.store.list_workers(&principal, Some(&mission.id)) {
                        Ok(list) => list,
                        Err(err) => {
                            failed_count += 1;
                            results.push(BroadcastDeliveryResult {
                                mission_id: mission.id.clone(),
                                captain_name: mission.captain_name.clone(),
                                worker_id: None,
                                worker_name: Some("crewmates".to_string()),
                                delivered: false,
                                message_id: None,
                                error: Some(err.message),
                            });
                            continue;
                        }
                    };
                    for worker in workers.into_iter().filter(|w| !w.state.is_terminal()) {
                        if let Err(err) = state
                            .supervisor
                            .preflight_live_chat(&principal.workspace_id, worker.provider)
                        {
                            failed_count += 1;
                            results.push(BroadcastDeliveryResult {
                                mission_id: mission.id.clone(),
                                captain_name: mission.captain_name.clone(),
                                worker_id: Some(worker.id),
                                worker_name: Some(worker.name),
                                delivered: false,
                                message_id: None,
                                error: Some(err.message),
                            });
                            continue;
                        }
                        let msg = match state.store.send_chat_message_with_attachments(
                            &principal,
                            &mission.id,
                            Some(&worker.id),
                            None,
                            None,
                            &body,
                            &[],
                        ) {
                            Ok(m) => m,
                            Err(err) => {
                                failed_count += 1;
                                results.push(BroadcastDeliveryResult {
                                    mission_id: mission.id.clone(),
                                    captain_name: mission.captain_name.clone(),
                                    worker_id: Some(worker.id),
                                    worker_name: Some(worker.name),
                                    delivered: false,
                                    message_id: None,
                                    error: Some(err.message),
                                });
                                continue;
                            }
                        };
                        match state
                            .supervisor
                            .reply_to_human_chat(
                                &principal,
                                &mission,
                                Some(&worker),
                                &body,
                                &msg.attachments,
                            )
                            .await
                        {
                            Ok(()) => {
                                delivered_count += 1;
                                results.push(BroadcastDeliveryResult {
                                    mission_id: mission.id.clone(),
                                    captain_name: mission.captain_name.clone(),
                                    worker_id: Some(worker.id),
                                    worker_name: Some(worker.name),
                                    delivered: true,
                                    message_id: Some(msg.id),
                                    error: None,
                                });
                            }
                            Err(err) => {
                                failed_count += 1;
                                results.push(BroadcastDeliveryResult {
                                    mission_id: mission.id.clone(),
                                    captain_name: mission.captain_name.clone(),
                                    worker_id: Some(worker.id),
                                    worker_name: Some(worker.name),
                                    delivered: false,
                                    message_id: Some(msg.id),
                                    error: Some(err.message),
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    let total_targeted = results.len();
    let target_noun = if req.include_crewmates {
        "recipients"
    } else {
        "Captains"
    };
    let _ = state.store.record_audit(
        &principal.workspace_id,
        principal.actor_type,
        &principal.actor_id,
        "chat.broadcast",
        &audit_target,
        &format!(
            "Broadcast delivered to {delivered_count}/{total_targeted} {target_noun} ({failed_count} failed)"
        ),
    );
    state.supervisor.publish_latest_events(&principal, 0);

    ok_json(BroadcastChatResponse {
        total_targeted,
        delivered_count,
        failed_count,
        results,
    })
}

#[derive(Debug, Deserialize)]
struct PairChatQuery {
    mission_a: String,
    worker_a: Option<String>,
    mission_b: String,
    worker_b: Option<String>,
}

async fn list_pair_chat(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PairChatQuery>,
    headers: HeaderMap,
) -> Response {
    blocking_read(state, headers, move |state, principal| {
        let parse_worker = |raw: &Option<String>| {
            raw.as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(WorkerId::parse)
                .transpose()
        };
        let mid_a = MissionId::parse(&q.mission_a)?;
        let wid_a = parse_worker(&q.worker_a)?;
        let mid_b = MissionId::parse(&q.mission_b)?;
        let wid_b = parse_worker(&q.worker_b)?;
        let messages = state.store.list_pair_chat_messages(
            principal,
            &mid_a,
            wid_a.as_ref(),
            &mid_b,
            wid_b.as_ref(),
        )?;
        Ok(ok_json(ListChatResponse {
            messages,
            has_more: false,
        }))
    })
    .await
}

async fn interject_pair_chat(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<AdminInterjectRequest>,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            let principal = match resolve_request_principal(&state, &headers, true) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            match state.supervisor.interject_pair_chat(&principal, &req).await {
                Ok(resp) => ok_json(resp),
                Err(err) => err_response(err),
            }
        })
        .await
}

#[derive(Debug, Default, Deserialize)]
struct WorkspaceListQuery {
    #[serde(default)]
    dir: Option<String>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    mode: Option<String>,
}

/// A lazy listing exposes only the root. Include its children's timestamps to
/// catch in-place file edits and directory changes, and their names for renames
/// on filesystems with coarse timestamps. Never follow a link.
fn browse_root_stamp(root: &Path) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    let modified = |meta: &std::fs::Metadata| {
        meta.modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos())
    };
    if let Ok(meta) = std::fs::metadata(root) {
        hash.update(&modified(&meta).to_le_bytes());
    }
    if let Ok(entries) = std::fs::read_dir(root) {
        let mut children = Vec::new();
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.starts_with('.') || entry.file_type().is_ok_and(|kind| kind.is_symlink()) {
                continue;
            }
            // why: on Windows, DirEntry::metadata() reads cached parent-directory WIN32_FIND_DATA
            // whose timestamps lag behind child MFT updates until a walk flushes them, causing spurious ETag misses.
            if let Ok(meta) = std::fs::symlink_metadata(entry.path())
                && !meta.file_type().is_symlink()
                && (meta.is_dir() || meta.is_file())
            {
                children.push((name, meta.is_dir(), meta.len(), modified(&meta)));
            }
        }
        children.sort_unstable();
        for (name, dir, len, mtime) in children {
            hash.update(name.as_bytes());
            hash.update(&[0, u8::from(dir)]);
            hash.update(&len.to_le_bytes());
            hash.update(&mtime.to_le_bytes());
        }
    }
    *hash.finalize().as_bytes()
}

async fn list_workspace_files(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<WorkspaceListQuery>,
    headers: HeaderMap,
) -> Response {
    blocking_read(state, headers.clone(), move |state, principal| {
        let mid = MissionId::parse(&id)?;
        let root = state.store.shared_workspace_dir(&mid);
        let shared_dir = root.display().to_string();
        let mut validator = None;
        let (files, folders, total_files, truncated, lazy) = if let Some(dir) = q.dir {
            let (files, folders) = state.store.list_shared_dir_entries(principal, &mid, &dir)?;
            let total = files.len();
            (files, folders, total, false, true)
        } else if let Some(term) = q.q
            && !term.trim().is_empty()
        {
            let (files, folders, truncated) = state
                .store
                .search_shared_workspace(principal, &mid, &term, 200)?;
            let total = files.len();
            (files, folders, total, truncated, false)
        } else if q.mode.as_deref() == Some("browse") {
            state.store.check_workspace_browse_access(principal, &mid)?;
            // Run-state ticks do not change files. SQLite does cover author,
            // reader and sealed-vault changes, including writes without events.
            let key = (
                "workspace-browse",
                &mid,
                state.store.data_revision()?,
                browse_root_stamp(&root),
            );
            let lazy_tag = Validator::from_revision(state, principal, &headers, &key)?;
            if let Some(response) = lazy_tag.not_modified() {
                return Ok(response);
            }
            let (files, folders, total, lazy) = state
                .store
                .list_shared_workspace_adaptive(principal, &mid, 600)?;
            // A nested edit need not touch any root entry. Validate the actual
            // small tree and never reuse a lazy tag for a recursive listing.
            validator = Some(if lazy {
                lazy_tag
            } else {
                Validator::from_revision(
                    state,
                    principal,
                    &headers,
                    &(key, &files, &folders, total),
                )?
            });
            (files, folders, total, false, lazy)
        } else {
            let (files, folders, total, truncated) = state
                .store
                .list_shared_workspace_with_stats(principal, &mid)?;
            (files, folders, total, truncated, false)
        };
        let load = || {
            Ok(ok_json(ListWorkspaceResponse {
                mission_id: mid,
                shared_dir: helmroom_core::security::redact_secrets(&shared_dir),
                files,
                folders,
                total_files,
                truncated,
                lazy,
            }))
        };
        match validator {
            Some(tag) => tag.respond(load),
            None => load(),
        }
    })
    .await
}

async fn create_workspace_folder(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<CreateWorkspaceFolderRequest>,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            let principal = match resolve_request_principal(&state, &headers, true) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            let mid = match MissionId::parse(&id) {
                Ok(m) => m,
                Err(err) => return err_response(err),
            };
            match state
                .store
                .create_shared_folder(&principal, &mid, &req.path)
            {
                Ok(_folders) => {
                    state.supervisor.publish_latest_events(&principal, 0);
                    let (files, folders, total_files, lazy) = state
                        .store
                        .list_shared_workspace_adaptive(&principal, &mid, 600)
                        .unwrap_or_default();
                    let shared_dir = state.store.shared_workspace_dir(&mid).display().to_string();
                    ok_json(ListWorkspaceResponse {
                        mission_id: mid,
                        shared_dir: helmroom_core::security::redact_secrets(&shared_dir),
                        files,
                        folders,
                        total_files,
                        truncated: false,
                        lazy,
                    })
                }
                Err(err) => err_response(err),
            }
        })
        .await
}

async fn get_topology(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    blocking_read(state, headers, |state, principal| {
        let projects = state.store.list_projects(principal)?;
        let missions = state.store.list_missions(principal)?;
        let workers = state.store.list_workers_lite(principal, None)?;
        let workspaces = missions
            .iter()
            .map(|mission| {
                let shared_dir = state.store.shared_workspace_dir(&mission.id);
                // why: fleet map dock only renders up to 6 file chips per mission so topology must not walk tens of thousands of files on every poll
                let (files, folders) = state
                    .store
                    .list_shared_workspace_preview(principal, &mission.id, 24)
                    .unwrap_or_default();
                TopologyMissionWorkspace {
                    mission_id: mission.id.clone(),
                    shared_dir: helmroom_core::security::redact_secrets(
                        &shared_dir.display().to_string(),
                    ),
                    files,
                    folders,
                }
            })
            .collect();
        let recent_signals = state
            .store
            .list_recent_workspace_signals(principal, 48)
            .unwrap_or_default()
            .into_iter()
            .map(|m| {
                let preview: String = if m.body.trim().is_empty() && !m.attachments.is_empty() {
                    let names: Vec<&str> = m.attachments.iter().map(|a| a.name.as_str()).collect();
                    format!("Attached {}", names.join(", "))
                        .chars()
                        .take(120)
                        .collect()
                } else {
                    m.body.chars().take(120).collect()
                };
                let to_mid = m.to_mission_id.unwrap_or_else(|| m.mission_id.clone());
                let to_wid = m.to_worker_id.or(m.room_worker_id);
                TopologySignal {
                    id: m.id,
                    mission_id: m.mission_id,
                    from_mission_id: m.from_mission_id,
                    from_worker_id: m.from_worker_id,
                    to_mission_id: to_mid,
                    to_worker_id: to_wid,
                    sender_name: m.sender_name,
                    recipient_name: m.recipient_name,
                    relation: m.relation,
                    preview,
                    created_at: m.created_at,
                }
            })
            .collect();
        Ok(ok_json(TopologyResponse {
            captain_run_states: state.supervisor.get_all_captain_run_states(&missions),
            // why: finished idle crewmates are most of a long-lived fleet, and an entry for each said only "idle"
            worker_run_states: state.supervisor.get_live_worker_run_states(&workers),
            open_inbox_counts: count_open_inbox(state, principal),
            projects,
            missions,
            workers,
            workspaces,
            recent_signals,
        }))
    })
    .await
}

async fn read_workspace_file(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<WorkspaceFileQuery>,
    headers: HeaderMap,
) -> Response {
    blocking_read(state, headers, move |state, principal| {
        let mid = MissionId::parse(&id)?;
        Ok(ok_json(
            state.store.read_shared_file(principal, &mid, &q.path)?,
        ))
    })
    .await
}

async fn preview_workspace_file(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<WorkspaceFileQuery>,
    headers: HeaderMap,
) -> Response {
    permit
        .run(async move {
            let principal = match resolve_request_principal(&state, &headers, false) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            let mid = match MissionId::parse(&id) {
                Ok(m) => m,
                Err(err) => return err_response(err),
            };
            match state
                .store
                .read_shared_file_bytes(&principal, &mid, &q.path)
            {
                Ok((bytes, _mime)) => {
                    let mut resp_headers = HeaderMap::new();
                    resp_headers.insert(
                        header::CONTENT_TYPE,
                        HeaderValue::from_static("text/html; charset=utf-8"),
                    );
                    resp_headers.insert(
                        header::CONTENT_SECURITY_POLICY,
                        HeaderValue::from_static(HTML_PREVIEW_CSP),
                    );
                    resp_headers.insert(
                        header::CACHE_CONTROL,
                        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
                    );
                    resp_headers.insert(
                        header::X_CONTENT_TYPE_OPTIONS,
                        HeaderValue::from_static("nosniff"),
                    );
                    (StatusCode::OK, resp_headers, bytes).into_response()
                }
                Err(err) => err_response(err),
            }
        })
        .await
}

fn normalize_svg_xmlns(bytes: Vec<u8>) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return bytes;
    };
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lower = trimmed.to_ascii_lowercase();
    let Some(svg_pos) = lower.find("<svg") else {
        return bytes;
    };
    let Some(rel_end) = trimmed[svg_pos..].find('>') else {
        return bytes;
    };
    let tag = &trimmed[svg_pos..=svg_pos + rel_end];
    if tag.to_ascii_lowercase().contains("xmlns=") {
        return bytes;
    }
    // why: browsers refuse to render standalone image/svg+xml in <img> elements if the root <svg> omits the SVG XML namespace
    let mut out = String::with_capacity(trimmed.len() + 36);
    out.push_str(&trimmed[..svg_pos + 4]);
    out.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
    out.push_str(&trimmed[svg_pos + 4..]);
    out.into_bytes()
}

fn is_truthy_query_flag(val: Option<&str>) -> bool {
    matches!(
        val.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("1" | "true")
    )
}

fn sanitize_content_disposition_filename(raw_path: &str) -> (String, String) {
    let base = raw_path.rsplit(['/', '\\']).next().unwrap_or("").trim();
    let mut clean_utf8 = String::with_capacity(base.len());
    for ch in base.chars() {
        if ch.is_control() || matches!(ch, '"' | '\\' | '/' | '\0') {
            continue;
        }
        clean_utf8.push(ch);
    }
    let trimmed_utf8 = clean_utf8.trim();
    let utf8_name = if trimmed_utf8.is_empty()
        || trimmed_utf8 == "."
        || trimmed_utf8 == ".."
        || trimmed_utf8.chars().all(|c| c == '.')
    {
        "download".to_string()
    } else {
        trimmed_utf8.chars().take(180).collect()
    };

    let mut ascii_name = String::with_capacity(utf8_name.len());
    for ch in utf8_name.chars() {
        if ch.is_ascii() && (0x20..=0x7E).contains(&(ch as u32)) && !matches!(ch, '"' | '\\' | ';')
        {
            ascii_name.push(ch);
        } else {
            ascii_name.push('_');
        }
    }
    let ascii_trimmed = ascii_name.trim();
    let safe_ascii = if ascii_trimmed.is_empty()
        || ascii_trimmed == "."
        || ascii_trimmed == ".."
        || ascii_trimmed.chars().all(|c| c == '_' || c == '.')
    {
        "download".to_string()
    } else {
        ascii_trimmed.to_string()
    };

    let mut rfc5987 = String::with_capacity(utf8_name.len() * 3);
    for byte in utf8_name.as_bytes() {
        let is_attr_char = byte.is_ascii_alphanumeric()
            || matches!(
                *byte,
                b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
            );
        if is_attr_char {
            rfc5987.push(*byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(rfc5987, "%{byte:02X}");
        }
    }
    (safe_ascii, rfc5987)
}

fn is_passive_media(mime_type: &str) -> bool {
    !mime_type.contains("xml")
        && ["image/", "video/", "audio/"]
            .iter()
            .any(|kind| mime_type.starts_with(kind))
}

fn build_streaming_file_response(
    opened: OpenSharedFileDownload,
    range_header: Option<&str>,
    download: bool,
    rel_path: &str,
) -> Response {
    use std::io::{Read, Seek, SeekFrom};

    const STREAM_CHUNK_BYTES: usize = 64 * 1024;
    const MAX_INLINE_SVG_NORMALIZE_BYTES: u64 = 16 * 1024 * 1024;

    let (mime_type, total_len) = match &opened {
        OpenSharedFileDownload::Disk {
            total_len,
            mime_type,
            ..
        } => (mime_type.clone(), *total_len),
        OpenSharedFileDownload::Memory { bytes, mime_type } => {
            (mime_type.clone(), u64::try_from(bytes.len()).unwrap_or(0))
        }
    };

    let mut resp_headers = HeaderMap::new();
    let ct = HeaderValue::from_str(&mime_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    resp_headers.insert(header::CONTENT_TYPE, ct);
    resp_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    resp_headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp_headers.insert(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("cross-origin"),
    );

    let byte_range = if let Some(raw_range) = range_header {
        let Some((start, end)) = parse_http_byte_range(raw_range, total_len) else {
            if let Ok(hv) = HeaderValue::from_str(&format!("bytes */{total_len}")) {
                resp_headers.insert(header::CONTENT_RANGE, hv);
            }
            return (StatusCode::RANGE_NOT_SATISFIABLE, resp_headers).into_response();
        };
        Some((start, end))
    } else {
        None
    };

    if download {
        let (safe_ascii, rfc5987) = sanitize_content_disposition_filename(rel_path);
        let disp = format!("attachment; filename=\"{safe_ascii}\"; filename*=UTF-8''{rfc5987}");
        if let Ok(hv) = HeaderValue::from_str(&disp) {
            resp_headers.insert(header::CONTENT_DISPOSITION, hv);
        }
    } else if mime_type.starts_with("text/html") {
        resp_headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(HTML_PREVIEW_CSP),
        );
    } else if mime_type == "application/pdf" {
        let (safe_ascii, _) = sanitize_content_disposition_filename(rel_path);
        let disp = format!("inline; filename=\"{safe_ascii}\"");
        if let Ok(hv) = HeaderValue::from_str(&disp) {
            resp_headers.insert(header::CONTENT_DISPOSITION, hv);
        }
    } else if !is_passive_media(&mime_type) {
        // why: a browser runs scripts in any XML it opens, and an agent can write these files on the operator's own origin
        resp_headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(INERT_FILE_CSP),
        );
    }

    if !download
        && mime_type == "image/svg+xml"
        && byte_range.is_none()
        && total_len <= MAX_INLINE_SVG_NORMALIZE_BYTES
    {
        let raw_bytes = match opened {
            OpenSharedFileDownload::Disk { file, .. } => {
                let mut buf = Vec::with_capacity(usize::try_from(total_len).unwrap_or(0));
                if let Err(err) = file.take(total_len).read_to_end(&mut buf) {
                    return err_response(CaptainError::new(
                        ErrorCode::Internal,
                        format!("Failed reading '{rel_path}': {err}"),
                        "Verify permissions on the shared workspace directory.",
                    ));
                }
                buf
            }
            OpenSharedFileDownload::Memory { bytes, .. } => bytes,
        };
        let normalized = normalize_svg_xmlns(raw_bytes);
        if let Ok(hv) = HeaderValue::from_str(&normalized.len().to_string()) {
            resp_headers.insert(header::CONTENT_LENGTH, hv);
        }
        return (StatusCode::OK, resp_headers, normalized).into_response();
    }

    let (status, start, length) = match byte_range {
        Some((start, end)) => {
            let length = end.saturating_sub(start).saturating_add(1);
            if let Ok(hv) = HeaderValue::from_str(&format!("bytes {start}-{end}/{total_len}")) {
                resp_headers.insert(header::CONTENT_RANGE, hv);
            }
            (StatusCode::PARTIAL_CONTENT, start, length)
        }
        None => (StatusCode::OK, 0, total_len),
    };
    if let Ok(hv) = HeaderValue::from_str(&length.to_string()) {
        resp_headers.insert(header::CONTENT_LENGTH, hv);
    }

    match opened {
        OpenSharedFileDownload::Disk { mut file, .. } => {
            if start > 0
                && let Err(err) = file.seek(SeekFrom::Start(start))
            {
                return err_response(CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed seeking '{rel_path}': {err}"),
                    "Verify permissions on the shared workspace directory.",
                ));
            }
            let async_file = tokio::fs::File::from_std(file);
            // why: stream exact byte ranges (including open-ended `Range: bytes=0-` for HTML5 video/audio)
            // in 64 KiB chunks so WebKitGTK/GStreamer never hits early EOS at 4 MiB while memory stays O(1)
            let stream = futures_util::stream::unfold(
                (async_file, length),
                |(mut f, remaining)| async move {
                    if remaining == 0 {
                        return None;
                    }
                    let to_read = usize::try_from(remaining.min(STREAM_CHUNK_BYTES as u64))
                        .unwrap_or(STREAM_CHUNK_BYTES);
                    let mut buf = vec![0u8; to_read];
                    match tokio::io::AsyncReadExt::read(&mut f, &mut buf).await {
                        Ok(0) => None,
                        Ok(n) => {
                            buf.truncate(n);
                            let next_remaining = remaining.saturating_sub(n as u64);
                            Some((
                                Ok::<Bytes, std::io::Error>(Bytes::from(buf)),
                                (f, next_remaining),
                            ))
                        }
                        Err(err) => Some((Err(err), (f, 0))),
                    }
                },
            );
            (status, resp_headers, axum::body::Body::from_stream(stream)).into_response()
        }
        OpenSharedFileDownload::Memory { bytes, .. } => {
            let body = if let Some((s_u64, e_u64)) = byte_range {
                let s = usize::try_from(s_u64).unwrap_or(0);
                let e = usize::try_from(e_u64).unwrap_or(0);
                bytes
                    .get(s..=e)
                    .map_or_else(Vec::new, |slice| slice.to_vec())
            } else {
                bytes
            };
            (status, resp_headers, body).into_response()
        }
    }
}

fn serve_workspace_asset_bytes(
    state: &Arc<AppState>,
    principal: &Principal,
    mid: &MissionId,
    raw_path: &str,
    range_header: Option<&str>,
    download: bool,
) -> Response {
    match state
        .store
        .open_shared_file_for_download(principal, mid, raw_path)
    {
        Ok(opened) => build_streaming_file_response(opened, range_header, download, raw_path),
        Err(err) => err_response(err),
    }
}

fn prune_media_cache_dir(cache_dir: &Path, max_entries: usize) {
    let Ok(entries) = std::fs::read_dir(cache_dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            Some((modified, path))
        })
        .collect();
    if files.len() <= max_entries {
        return;
    }
    files.sort_by_key(|(mtime, _)| *mtime);
    for (_, path) in files.iter().take(files.len().saturating_sub(max_entries)) {
        let _ = std::fs::remove_file(path);
    }
}

async fn ensure_transcoded_media_cache(
    state: &Arc<AppState>,
    src_path: &Path,
    mid: &MissionId,
    rel: &str,
    size_bytes: u64,
    mtime_nanos: u128,
    target: &str,
) -> Result<(PathBuf, &'static str), CaptainError> {
    let (ext, mime_type) = match target {
        "webm" => ("webm", "video/webm"),
        "ogg" => ("ogg", "audio/ogg"),
        _ => {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unsupported media transcode format '{target}'."),
                "Use transcode=webm for video or transcode=ogg for audio.",
            ));
        }
    };
    let key_input = format!(
        "v2|{}|{rel}|{size_bytes}|{mtime_nanos}|{target}",
        mid.as_str()
    );
    let cache_key = blake3::hash(key_input.as_bytes()).to_hex().to_string();
    let cache_dir = state.config.data_dir.join("media_cache");
    let cached_path = cache_dir.join(format!("{cache_key}.{ext}"));

    if let Ok(meta) = std::fs::metadata(&cached_path)
        && meta.is_file()
        && meta.len() > 0
    {
        return Ok((cached_path, mime_type));
    }

    let lock = {
        let mut map = state.media_transcode_locks.lock();
        Arc::clone(
            map.entry(cache_key.clone())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    };
    let _guard = lock.lock().await;

    if let Ok(meta) = std::fs::metadata(&cached_path)
        && meta.is_file()
        && meta.len() > 0
    {
        return Ok((cached_path, mime_type));
    }

    std::fs::create_dir_all(&cache_dir).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed creating media cache directory: {err}"),
            "Verify permissions on the Helmroom data directory.",
        )
    })?;

    let nonce = state.requests_total.fetch_add(1, Ordering::Relaxed);
    let tmp_path = cache_dir.join(format!(
        "{cache_key}.tmp.{}.{nonce}.{ext}",
        std::process::id()
    ));

    // why: stock Linux WebKitGTK builds ship VP8/Opus GStreamer plugins but often lack H.264/AAC plugins, so ffmpeg provides a cached WebM/Ogg fallback
    let mut cmd = tokio::process::Command::new("ffmpeg");
    cmd.arg("-y").arg("-v").arg("error").arg("-i").arg(src_path);
    if target == "webm" {
        cmd.args([
            "-map",
            "0:v:0",
            "-map",
            "0:a:0?",
            "-c:v",
            "libvpx",
            "-deadline",
            "realtime",
            "-cpu-used",
            "5",
            "-threads",
            "4",
            "-pix_fmt",
            "yuv420p",
            "-crf",
            "24",
            "-b:v",
            "2M",
            "-c:a",
            "libopus",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-b:a",
            "96k",
            "-reserve_index_space",
            "200k",
            "-f",
            "webm",
        ]);
    } else {
        cmd.args([
            "-vn", "-map", "0:a:0", "-c:a", "libopus", "-ac", "2", "-ar", "48000", "-b:a", "128k",
            "-f", "ogg",
        ]);
    }
    cmd.arg(&tmp_path);

    let output = tokio::time::timeout(Duration::from_secs(120), cmd.output())
        .await
        .map_err(|_| {
            let _ = std::fs::remove_file(&tmp_path);
            CaptainError::new(
                ErrorCode::Internal,
                format!("Timed out transcoding '{rel}' for playback."),
                "Open large media files directly in your system media player.",
            )
        })?
        .map_err(|err| {
            let _ = std::fs::remove_file(&tmp_path);
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed running ffmpeg to transcode '{rel}': {err}"),
                "Install ffmpeg or GStreamer H.264/AAC plugins (gstreamer1.0-libav).",
            )
        })?;

    if !output.status.success() {
        let _ = std::fs::remove_file(&tmp_path);
        let stderr_text = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr_text.is_empty() {
            format!("ffmpeg exited with {}", output.status)
        } else {
            stderr_text
        };
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Unable to transcode '{rel}': {detail}"),
            "Verify the media file is valid or open it in an external player.",
        ));
    }

    std::fs::rename(&tmp_path, &cached_path).map_err(|err| {
        let _ = std::fs::remove_file(&tmp_path);
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed finalizing transcoded media cache for '{rel}': {err}"),
            "Verify permissions on the Helmroom data directory.",
        )
    })?;
    prune_media_cache_dir(&cache_dir, 40);
    Ok((cached_path, mime_type))
}

async fn raw_workspace_file(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<WorkspaceFileQuery>,
    headers: HeaderMap,
) -> Response {
    permit
        .run(async move {
            let principal = match resolve_request_principal(&state, &headers, false) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            let mid = match MissionId::parse(&id) {
                Ok(m) => m,
                Err(err) => return err_response(err),
            };
            let range_hdr = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
            let is_download = is_truthy_query_flag(q.download.as_deref());
            if !is_download
                && let Some(target) = q
                    .transcode
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                let (src_path, rel, size_bytes, mtime_nanos) = match state
                    .store
                    .resolve_shared_disk_file(&principal, &mid, &q.path)
                {
                    Ok(v) => v,
                    Err(err) => return err_response(err),
                };
                let (cached_path, mime_type) = match ensure_transcoded_media_cache(
                    &state,
                    &src_path,
                    &mid,
                    &rel,
                    size_bytes,
                    mtime_nanos,
                    target,
                )
                .await
                {
                    Ok(v) => v,
                    Err(err) => return err_response(err),
                };
                return match open_disk_file_for_stream(&cached_path, &rel, mime_type) {
                    Ok(opened) => build_streaming_file_response(opened, range_hdr, false, &rel),
                    Err(err) => err_response(err),
                };
            }
            serve_workspace_asset_bytes(&state, &principal, &mid, &q.path, range_hdr, is_download)
        })
        .await
}

const PDF_MAX_RENDER_PAGES: u32 = 50;
const PDF_HARD_MAX_PAGE: u32 = 200;
const PDF_DEFAULT_DPI: u32 = 144;
const PDF_MIN_DPI: u32 = 72;
const PDF_MAX_DPI: u32 = 200;

fn find_executable_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{name}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

fn detect_pdf_renderer() -> Option<&'static str> {
    if find_executable_in_path("pdftoppm").is_some() {
        Some("pdftoppm")
    } else if find_executable_in_path("gs").is_some() {
        Some("gs")
    } else if find_executable_in_path("mutool").is_some() {
        Some("mutool")
    } else {
        None
    }
}

fn validate_pdf_disk_file(src_path: &Path, rel: &str) -> Result<(), CaptainError> {
    use std::io::Read;
    if !rel.to_ascii_lowercase().ends_with(".pdf") {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Shared file '{rel}' is not a PDF document."),
            "Only .pdf files can be inspected with the PDF viewer endpoints.",
        ));
    }
    let mut f = std::fs::File::open(src_path).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed opening PDF '{rel}': {err}"),
            "Verify permissions on the mission shared workspace.",
        )
    })?;
    let mut header_buf = [0u8; 1024];
    let n = f.read(&mut header_buf).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed reading PDF header for '{rel}': {err}"),
            "Verify the file is readable.",
        )
    })?;
    if !header_buf[..n].windows(5).any(|w| w == b"%PDF-") {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Shared file '{rel}' does not have a valid %PDF- header."),
            "Verify the file is a valid PDF document.",
        ));
    }
    Ok(())
}

fn estimate_pdf_page_count_rust(src_path: &Path) -> u32 {
    use std::io::Read;
    const MAX_SCAN_BYTES: u64 = 16 * 1024 * 1024;
    let Ok(f) = std::fs::File::open(src_path) else {
        return 1;
    };
    let mut buf = Vec::new();
    if f.take(MAX_SCAN_BYTES).read_to_end(&mut buf).is_err() {
        return 1;
    }
    let mut page_markers: u32 = 0;
    let mut i = 0;
    while i + 10 <= buf.len() {
        if &buf[i..i + 5] == b"/Type" {
            let mut j = i + 5;
            while j < buf.len() && buf[j].is_ascii_whitespace() {
                j += 1;
            }
            if j + 5 <= buf.len() && &buf[j..j + 5] == b"/Page" {
                let next = buf.get(j + 5).copied();
                let is_pages_node = matches!(
                    next,
                    Some(b's' | b'S') | Some(b'A'..=b'Z') | Some(b'a'..=b'z')
                );
                if !is_pages_node {
                    page_markers = page_markers.saturating_add(1);
                }
            }
        }
        i += 1;
    }
    page_markers.max(1)
}

async fn probe_pdf_metadata(src_path: &Path) -> (u32, Option<String>) {
    if find_executable_in_path("pdfinfo").is_some() {
        let mut cmd = tokio::process::Command::new("pdfinfo");
        cmd.arg(src_path);
        if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(10), cmd.output()).await
            && out.status.success()
        {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let mut pages: Option<u32> = None;
            let mut title: Option<String> = None;
            for line in stdout.lines() {
                if let Some(rest) = line.strip_prefix("Pages:") {
                    if let Ok(n) = rest.trim().parse::<u32>()
                        && n > 0
                    {
                        pages = Some(n);
                    }
                } else if let Some(rest) = line.strip_prefix("Title:") {
                    let t = rest.trim();
                    if !t.is_empty() {
                        title = Some(t.to_string());
                    }
                }
            }
            if let Some(p) = pages {
                return (p, title);
            }
        }
    }
    if find_executable_in_path("mutool").is_some() {
        let mut cmd = tokio::process::Command::new("mutool");
        cmd.arg("info").arg(src_path);
        if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(10), cmd.output()).await
            && out.status.success()
        {
            let stdout = String::from_utf8_lossy(&out.stdout);
            for line in stdout.lines() {
                if let Some(rest) = line.strip_prefix("Pages:")
                    && let Ok(n) = rest.trim().parse::<u32>()
                    && n > 0
                {
                    return (n, None);
                }
            }
        }
    }
    (estimate_pdf_page_count_rust(src_path), None)
}

struct PdfPageRenderSpec<'a> {
    src_path: &'a Path,
    mid: &'a MissionId,
    rel: &'a str,
    size_bytes: u64,
    mtime_nanos: u128,
    page: u32,
    dpi: u32,
}

async fn ensure_rendered_pdf_page_cache(
    state: &Arc<AppState>,
    spec: PdfPageRenderSpec<'_>,
) -> Result<PathBuf, CaptainError> {
    let PdfPageRenderSpec {
        src_path,
        mid,
        rel,
        size_bytes,
        mtime_nanos,
        page,
        dpi,
    } = spec;
    let Some(renderer) = detect_pdf_renderer() else {
        return Err(CaptainError::new(
            ErrorCode::Internal,
            "No server-side PDF renderer (pdftoppm, gs, or mutool) is installed.",
            "Install poppler-utils (pdftoppm) or open the PDF in a native browser viewer.",
        ));
    };

    let key_input = format!(
        "pdf-v1|{}|{rel}|{size_bytes}|{mtime_nanos}|p{page}|d{dpi}|{renderer}",
        mid.as_str()
    );
    let cache_key = blake3::hash(key_input.as_bytes()).to_hex().to_string();
    let cache_dir = state.config.data_dir.join("pdf_cache");
    let cached_path = cache_dir.join(format!("{cache_key}.png"));

    if let Ok(meta) = std::fs::metadata(&cached_path)
        && meta.is_file()
        && meta.len() > 0
    {
        return Ok(cached_path);
    }

    let lock = {
        let mut map = state.pdf_render_locks.lock();
        Arc::clone(
            map.entry(cache_key.clone())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    };
    let _guard = lock.lock().await;

    if let Ok(meta) = std::fs::metadata(&cached_path)
        && meta.is_file()
        && meta.len() > 0
    {
        return Ok(cached_path);
    }

    std::fs::create_dir_all(&cache_dir).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed creating PDF cache directory: {err}"),
            "Verify permissions on the Helmroom data directory.",
        )
    })?;

    let nonce = state.requests_total.fetch_add(1, Ordering::Relaxed);
    let tmp_prefix = cache_dir.join(format!("{cache_key}.tmp.{}.{nonce}", std::process::id()));
    let tmp_png = cache_dir.join(format!(
        "{cache_key}.tmp.{}.{nonce}.png",
        std::process::id()
    ));

    // why: Linux WebKitGTK does not render PDFs inside <iframe>, so rendering individual pages to cached PNGs provides universal inline viewing
    let mut cmd = match renderer {
        "pdftoppm" => {
            let mut c = tokio::process::Command::new("pdftoppm");
            c.args([
                "-png",
                "-r",
                &dpi.to_string(),
                "-f",
                &page.to_string(),
                "-l",
                &page.to_string(),
                "-singlefile",
            ])
            .arg(src_path)
            .arg(&tmp_prefix);
            c
        }
        "gs" => {
            let mut c = tokio::process::Command::new("gs");
            c.args([
                "-q",
                "-dSAFER",
                "-dBATCH",
                "-dNOPAUSE",
                "-sDEVICE=png16m",
                &format!("-r{dpi}"),
                &format!("-dFirstPage={page}"),
                &format!("-dLastPage={page}"),
                &format!("-sOutputFile={}", tmp_png.to_string_lossy()),
            ])
            .arg(src_path);
            c
        }
        _ => {
            let mut c = tokio::process::Command::new("mutool");
            c.args(["draw", "-q", "-r", &dpi.to_string(), "-o"])
                .arg(&tmp_png)
                .arg(src_path)
                .arg(page.to_string());
            c
        }
    };

    let output = tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .map_err(|_| {
            let _ = std::fs::remove_file(&tmp_png);
            CaptainError::new(
                ErrorCode::Internal,
                format!("Timed out rendering page {page} of '{rel}'."),
                "Download the PDF to view it in a local PDF reader.",
            )
        })?
        .map_err(|err| {
            let _ = std::fs::remove_file(&tmp_png);
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed running {renderer} for '{rel}': {err}"),
                "Verify poppler-utils (pdftoppm) is installed and executable.",
            )
        })?;

    if !output.status.success() {
        let _ = std::fs::remove_file(&tmp_png);
        let stderr_text = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr_text.is_empty() {
            format!("{renderer} exited with {}", output.status)
        } else {
            stderr_text
        };
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Unable to render page {page} of '{rel}': {detail}"),
            "Verify the PDF file and requested page number are valid.",
        ));
    }

    let rendered_ok = std::fs::metadata(&tmp_png)
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false);
    if !rendered_ok {
        let _ = std::fs::remove_file(&tmp_png);
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Requested page {page} is out of range for '{rel}'."),
            "Query /workspace/pdf-info first to obtain the PDF page count.",
        ));
    }

    std::fs::rename(&tmp_png, &cached_path).map_err(|err| {
        let _ = std::fs::remove_file(&tmp_png);
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed finalizing cached PDF page for '{rel}': {err}"),
            "Verify permissions on the Helmroom data directory.",
        )
    })?;
    prune_media_cache_dir(&cache_dir, 256);
    Ok(cached_path)
}

async fn pdf_workspace_info(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<WorkspacePdfInfoQuery>,
    headers: HeaderMap,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, false) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let mid = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    let (src_path, rel, _size_bytes, _mtime_nanos) = match state
        .store
        .resolve_shared_disk_file(&principal, &mid, &q.path)
    {
        Ok(v) => v,
        Err(err) => return err_response(err),
    };
    if let Err(err) = validate_pdf_disk_file(&src_path, &rel) {
        return err_response(err);
    }
    let renderer = detect_pdf_renderer();
    let (page_count, title) = probe_pdf_metadata(&src_path).await;
    ok_json(json!({
        "page_count": page_count,
        "renderer_available": renderer.is_some(),
        "renderer": renderer,
        "max_render_pages": PDF_MAX_RENDER_PAGES,
        "title": title,
    }))
}

async fn pdf_workspace_page(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<WorkspacePdfPageQuery>,
    headers: HeaderMap,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let principal = match resolve_request_principal(&state, &headers, false) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let mid = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    let page = q.page.unwrap_or(1);
    if page == 0 || page > PDF_HARD_MAX_PAGE {
        return err_response(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("PDF page must be between 1 and {PDF_HARD_MAX_PAGE}."),
            "Pass a 1-based page number within the PDF page count.",
        ));
    }
    let dpi = q
        .dpi
        .unwrap_or(PDF_DEFAULT_DPI)
        .clamp(PDF_MIN_DPI, PDF_MAX_DPI);
    let (src_path, rel, size_bytes, mtime_nanos) = match state
        .store
        .resolve_shared_disk_file(&principal, &mid, &q.path)
    {
        Ok(v) => v,
        Err(err) => return err_response(err),
    };
    if let Err(err) = validate_pdf_disk_file(&src_path, &rel) {
        return err_response(err);
    }
    let (page_count, _) = probe_pdf_metadata(&src_path).await;
    if page > page_count {
        return err_response(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Requested page {page} exceeds PDF page count ({page_count})."),
            "Pass a 1-based page number within the PDF page count.",
        ));
    }
    let cached_path = match ensure_rendered_pdf_page_cache(
        &state,
        PdfPageRenderSpec {
            src_path: &src_path,
            mid: &mid,
            rel: &rel,
            size_bytes,
            mtime_nanos,
            page,
            dpi,
        },
    )
    .await
    {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let bytes = match std::fs::read(&cached_path) {
        Ok(b) => b,
        Err(err) => {
            return err_response(CaptainError::new(
                ErrorCode::Internal,
                format!("Failed reading cached PDF page PNG: {err}"),
                "Retry rendering the PDF page.",
            ));
        }
    };
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    resp_headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp_headers.insert(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("cross-origin"),
    );
    if let Ok(hv) = HeaderValue::from_str(&bytes.len().to_string()) {
        resp_headers.insert(header::CONTENT_LENGTH, hv);
    }
    (StatusCode::OK, resp_headers, bytes).into_response()
}

async fn asset_workspace_file(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    AxumPath((id, path)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    permit
        .run(async move {
            let principal = match resolve_request_principal(&state, &headers, false) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            let mid = match MissionId::parse(&id) {
                Ok(m) => m,
                Err(err) => return err_response(err),
            };
            let clean_path = path.trim_start_matches('/');
            let range_hdr = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
            serve_workspace_asset_bytes(&state, &principal, &mid, clean_path, range_hdr, false)
        })
        .await
}

async fn write_workspace_file(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<WriteWorkspaceFileRequest>,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            let principal = match resolve_request_principal(&state, &headers, true) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            let mid = match MissionId::parse(&id) {
                Ok(m) => m,
                Err(err) => return err_response(err),
            };
            match state
                .store
                .write_shared_file(&principal, &mid, &req.path, &req.content)
            {
                Ok(file) => {
                    state.supervisor.publish_latest_events(&principal, 0);
                    ok_json(file)
                }
                Err(err) => err_response(err),
            }
        })
        .await
}

#[derive(Debug, Deserialize)]
struct WorkspaceUploadQuery {
    #[serde(default)]
    name: Option<String>,
}

fn err_response_with_status(status: StatusCode, err: CaptainError) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(PROTOCOL_HEADER, HeaderValue::from(PROTOCOL_VERSION));
    (status, headers, Json(err.into_envelope())).into_response()
}

async fn upload_workspace_file(
    permit: RequestPermit,
    upload: UploadPermit,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<WorkspaceUploadQuery>,
    headers: HeaderMap,
    body_res: Result<Bytes, BytesRejection>,
) -> Response {
    permit
        .run(upload_on_pool(upload, state, id, q, headers, body_res))
        .await
}

async fn upload_on_pool(
    upload: UploadPermit,
    state: Arc<AppState>,
    id: String,
    q: WorkspaceUploadQuery,
    headers: HeaderMap,
    body_res: Result<Bytes, BytesRejection>,
) -> Response {
    let _hold = upload.0;
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let mid = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    let bytes = match body_res {
        Ok(b) => b,
        Err(rejection) => {
            if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
                return err_response_with_status(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Attachment exceeds 25 MiB upload limit.",
                        "Attach a file of 25 MiB or smaller.",
                    ),
                );
            }
            return err_response(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Failed reading upload body: {rejection}"),
                "Send raw binary file bytes to POST /v1/missions/{id}/workspace/upload?name=<filename>.",
            ));
        }
    };
    if bytes.len() > MAX_ATTACHMENT_UPLOAD_BYTES {
        return err_response_with_status(
            StatusCode::PAYLOAD_TOO_LARGE,
            CaptainError::new(
                ErrorCode::InvalidInput,
                "Attachment exceeds 25 MiB upload limit.",
                "Attach a file of 25 MiB or smaller.",
            ),
        );
    }
    let mime_hint = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    let filename = q.name.as_deref().unwrap_or("");
    match state
        .store
        .upload_shared_attachment(&principal, &mid, filename, mime_hint, &bytes)
    {
        Ok(attachment) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(attachment)
        }
        Err(err) => err_response(err),
    }
}

async fn spawn_worker(
    permit: RequestPermit,
    state: State<Arc<AppState>>,
    headers: HeaderMap,
    req: Json<SpawnWorkerRequest>,
) -> Response {
    permit.run(spawn_worker_on_pool(state, headers, req)).await
}

async fn spawn_worker_on_pool(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<SpawnWorkerRequest>,
) -> Response {
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let mission = match state.store.get_mission(&principal, &req.mission_id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    let req_role = req.role.unwrap_or_default();
    let (effective_provider, resolved_model, resolved_effort, validate_model) =
        match crate::progress_api::resolve_spawn_profile(
            &state,
            &principal,
            &mission,
            req_role,
            req.parent_worker_id.as_ref(),
            req.provider,
            req.model.as_deref(),
            req.reasoning_effort,
        )
        .await
        {
            Ok(resolved) => resolved,
            Err(err) => return err_response(err),
        };
    if let Err(err) = state
        .supervisor
        .preflight_live_chat(&principal.workspace_id, effective_provider)
    {
        return err_response(err);
    }
    if validate_model
        && let Err(err) = validate_provider_model_effort(
            &state,
            &principal.workspace_id,
            effective_provider,
            Some(resolved_model.as_str()),
            Some(resolved_effort),
        )
        .await
    {
        return err_response(err);
    }
    if let Some(profile_id) = req.sandbox_profile_id.as_ref()
        && let Err(err) = state
            .store
            .check_sandbox_assignment(&principal, Some(profile_id), false)
    {
        return err_response(err);
    }
    let worker = match state.store.spawn_worker_with_resolved_profile(
        &principal,
        &req.mission_id,
        req.parent_worker_id.as_ref(),
        req.name.as_deref(),
        req.avatar.as_deref(),
        &req.title,
        req_role,
        &req.prompt,
        effective_provider,
        &resolved_model,
        resolved_effort,
        req.account_id.as_ref(),
    ) {
        Ok(w) => w,
        Err(err) => return err_response(err),
    };
    let worker = match req.sandbox_profile_id.as_ref() {
        Some(profile_id) => match state.store.set_worker_sandbox_profile(
            &principal,
            &worker.id,
            Some(profile_id),
            false,
        ) {
            Ok(updated) => updated,
            Err(err) => {
                // why: a crewmate whose sandbox could not be recorded would run somewhere it was not meant to
                let sys = Principal::operator(worker.workspace_id.clone(), "system:supervisor");
                let _ = state.store.destroy_worker_subtree(&sys, &worker.id);
                return err_response(err);
            }
        },
        None => worker,
    };
    match state
        .supervisor
        .start_worker_execution(&principal, &mission, &worker)
        .await
    {
        Ok(started) => ok_json(started),
        Err(err) => err_response(err),
    }
}

fn suggest_closest_model<'a>(needle: &str, candidates: &'a [LiveModelInfo]) -> Option<&'a str> {
    let n_low = needle.to_ascii_lowercase();
    let n_tokens: Vec<&str> = n_low
        .split(['-', '_', '/', '.'])
        .filter(|t| t.len() >= 2 && !t.chars().all(|c| c.is_ascii_digit()))
        .collect();
    let mut best: Option<(usize, &'a str)> = None;
    for c in candidates {
        let c_low = c.id.to_ascii_lowercase();
        let d_low = c.display_name.to_ascii_lowercase();
        let mut score = 0usize;
        if c_low.contains(&n_low) || n_low.contains(&c_low) || d_low.contains(&n_low) {
            score += 10;
        }
        for tok in &n_tokens {
            if c_low.contains(tok) || d_low.contains(tok) {
                score += 3;
            }
        }
        if score > 0 && best.is_none_or(|(b_score, _)| score > b_score) {
            best = Some((score, c.id.as_str()));
        }
    }
    best.map(|(_, id)| id)
}

pub(crate) async fn validate_provider_model_effort(
    state: &Arc<AppState>,
    workspace_id: &WorkspaceId,
    provider: ProviderPlan,
    requested_model: Option<&str>,
    requested_effort: Option<ReasoningEffort>,
) -> Result<(), CaptainError> {
    let Some(raw_model) = requested_model.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let normalized =
        if provider == ProviderPlan::OpenCodeGo && !raw_model.starts_with("opencode-go/") {
            format!("opencode-go/{raw_model}")
        } else {
            raw_model.to_string()
        };

    if provider == ProviderPlan::Claude
        && matches!(
            normalized.to_ascii_lowercase().as_str(),
            "sonnet" | "opus" | "haiku"
        )
    {
        return Ok(());
    }

    // A cold cache means asking every remote model list, and one slow site would stall the spawn.
    // The built-in catalog is accepted below either way, so a catalog match needs no lookup.
    if state.model_cache.get_fresh().is_none()
        && catalog_live_models().iter().any(|m| {
            m.provider == provider
                && m.id.eq_ignore_ascii_case(&normalized)
                && requested_effort.is_none_or(|eff| {
                    m.supported_efforts.is_empty() || m.supported_efforts.contains(&eff)
                })
        })
    {
        return Ok(());
    }

    let mut known: Vec<LiveModelInfo> = if state.supervisor.mode() == RuntimeMode::SimulatedDemo {
        catalog_live_models()
            .into_iter()
            .filter(|m| m.provider == provider)
            .collect()
    } else {
        let live_all = match state.model_cache.get_fresh() {
            Some(cached) => cached,
            None => state.model_cache.refresh(&state.store, workspace_id).await,
        };
        let mut list: Vec<LiveModelInfo> = live_all
            .into_iter()
            .filter(|m| m.provider == provider)
            .collect();
        if list.is_empty() {
            list = catalog_live_models()
                .into_iter()
                .filter(|m| m.provider == provider)
                .collect();
        }
        list
    };

    if known.is_empty() {
        return Ok(());
    }

    let found = known
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(&normalized))
        .cloned();

    let Some(spec) = found else {
        let catalog_match = catalog_live_models()
            .into_iter()
            .find(|m| m.provider == provider && m.id.eq_ignore_ascii_case(&normalized));
        if let Some(cm) = catalog_match {
            if let Some(eff) = requested_effort
                && !cm.supported_efforts.is_empty()
                && !cm.supported_efforts.contains(&eff)
            {
                let supported: Vec<&str> =
                    cm.supported_efforts.iter().map(|e| e.as_str()).collect();
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!(
                        "Reasoning effort '{}' is not supported by {} model '{}'. Supported reasoning levels: {}.",
                        eff.as_str(),
                        provider.display_name(),
                        cm.id,
                        supported.join(", ")
                    ),
                    format!(
                        "Retry with one of: {} (or run `helmroom models --provider {} --json`).",
                        supported.join(", "),
                        provider.id()
                    ),
                ));
            }
            return Ok(());
        }

        known.sort_by(|a, b| a.id.cmp(&b.id));
        let suggestion = suggest_closest_model(&normalized, &known);
        let sample: Vec<&str> = known.iter().take(10).map(|m| m.id.as_str()).collect();
        let did_you_mean = suggestion.map_or_else(String::new, |s| format!(" Did you mean '{s}'?"));
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!(
                "Model '{}' is not available on {}.{} Available {} models: {}.",
                raw_model,
                provider.display_name(),
                did_you_mean,
                provider.display_name(),
                sample.join(", ")
            ),
            format!(
                "Run `helmroom models --provider {} --json` to inspect exact model IDs and supported reasoning levels before spawning.",
                provider.id()
            ),
        ));
    };

    if let Some(eff) = requested_effort
        && !spec.supported_efforts.is_empty()
        && !spec.supported_efforts.contains(&eff)
    {
        let supported: Vec<&str> = spec.supported_efforts.iter().map(|e| e.as_str()).collect();
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!(
                "Reasoning effort '{}' is not supported by {} model '{}'. Supported reasoning levels: {}.",
                eff.as_str(),
                provider.display_name(),
                spec.id,
                supported.join(", ")
            ),
            format!(
                "Use one of: {} (or run `helmroom models --provider {} --json`).",
                supported.join(", "),
                provider.id()
            ),
        ));
    }
    Ok(())
}

async fn update_worker_profile(
    permit: RequestPermit,
    state: State<Arc<AppState>>,
    id: AxumPath<String>,
    headers: HeaderMap,
    req: Json<UpdateNodeProfileRequest>,
) -> Response {
    permit
        .run(update_worker_profile_on_pool(state, id, headers, req))
        .await
}

async fn update_worker_profile_on_pool(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<UpdateNodeProfileRequest>,
) -> Response {
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let wid = match WorkerId::parse(&id) {
        Ok(w) => w,
        Err(err) => return err_response(err),
    };
    let worker = match state.store.get_worker(&principal, &wid) {
        Ok(w) => w,
        Err(err) => return err_response(err),
    };
    if let Err(err) = require_worker_control(&state, &principal, &worker) {
        return err_response(err);
    }
    match state.store.update_worker_profile(
        &principal,
        &wid,
        req.provider,
        &req.model,
        req.reasoning_effort,
        req.account_id.as_ref(),
    ) {
        Ok(worker) => {
            state
                .supervisor
                .clear_run_state(&worker.mission_id, Some(&worker.id));
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(worker)
        }
        Err(err) => err_response(err),
    }
}

async fn worker_diff(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            let principal = match resolve_request_principal(&state, &headers, false) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            let wid = match WorkerId::parse(&id) {
                Ok(w) => w,
                Err(err) => return err_response(err),
            };
            match state.store.get_worker_diff_and_logs(&principal, &wid) {
                Ok((worker, diff, logs)) => ok_json(WorkerDiffResponse {
                    worker_id: worker.id,
                    branch: worker.branch,
                    files_changed: worker.files_changed,
                    lines_added: worker.lines_added,
                    lines_removed: worker.lines_removed,
                    touched_files: worker.touched_files,
                    overlap_with: worker.overlap_with,
                    diff,
                    logs,
                }),
                Err(err) => err_response(err),
            }
        })
        .await
}

async fn steer_worker(
    permit: RequestPermit,
    state: State<Arc<AppState>>,
    id: AxumPath<String>,
    headers: HeaderMap,
    req: Json<SteerWorkerRequest>,
) -> Response {
    permit
        .run(steer_worker_on_pool(state, id, headers, req))
        .await
}

async fn steer_worker_on_pool(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<SteerWorkerRequest>,
) -> Response {
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let wid = match WorkerId::parse(&id) {
        Ok(w) => w,
        Err(err) => return err_response(err),
    };
    let worker = match state.store.get_worker(&principal, &wid) {
        Ok(w) => w,
        Err(err) => return err_response(err),
    };
    match state
        .supervisor
        .steer_worker_execution(&principal, &worker, &req.message)
        .await
    {
        Ok(updated) => ok_json(updated),
        Err(err) => err_response(err),
    }
}

async fn assign_worker(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<ReassignWorkerRequest>,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            let principal = match resolve_request_principal(&state, &headers, true) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            let wid = match WorkerId::parse(&id) {
                Ok(w) => w,
                Err(err) => return err_response(err),
            };
            match state
                .supervisor
                .reassign_worker_execution(&principal, &wid, req.parent_worker_id.as_ref())
                .await
            {
                Ok(resp) => ok_json(resp),
                Err(err) => err_response(err),
            }
        })
        .await
}

async fn spindown_worker(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    body: Option<Json<SpindownWorkerRequest>>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let wid = match WorkerId::parse(&id) {
        Ok(w) => w,
        Err(err) => return err_response(err),
    };
    let worker = match state.store.get_worker(&principal, &wid) {
        Ok(w) => w,
        Err(err) => return err_response(err),
    };
    let mission = match state.store.get_mission(&principal, &worker.mission_id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    let reason = body.and_then(|Json(req)| req.reason);
    match state
        .supervisor
        .spindown_worker_execution(&principal, &mission, &worker, reason.as_deref())
        .await
    {
        Ok(resp) => ok_json(resp),
        Err(err) => err_response(err),
    }
}

async fn stop_worker(
    permit: RequestPermit,
    state: State<Arc<AppState>>,
    id: AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    permit.run(stop_worker_on_pool(state, id, headers)).await
}

async fn stop_worker_on_pool(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    let wid = match WorkerId::parse(&id) {
        Ok(w) => w,
        Err(err) => return err_response(err),
    };
    let worker = match state.store.get_worker(&principal, &wid) {
        Ok(w) => w,
        Err(err) => return err_response(err),
    };
    let mission = match state.store.get_mission(&principal, &worker.mission_id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    match state
        .supervisor
        .stop_worker_execution(&principal, &mission, &worker)
        .await
    {
        Ok(stopped) => ok_json(stopped),
        Err(err) => err_response(err),
    }
}

async fn destroy_worker(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            let principal = match resolve_request_principal(&state, &headers, true) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            let wid = match WorkerId::parse(&id) {
                Ok(w) => w,
                Err(err) => return err_response(err),
            };
            let worker = match state.store.get_worker(&principal, &wid) {
                Ok(w) => w,
                Err(err) => return err_response(err),
            };
            match state
                .supervisor
                .destroy_worker_execution(&principal, &worker)
                .await
            {
                Ok(resp) => ok_json(resp),
                Err(err) => err_response(err),
            }
        })
        .await
}

async fn merge_worker(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            let principal = match resolve_request_principal(&state, &headers, true) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            let wid = match WorkerId::parse(&id) {
                Ok(w) => w,
                Err(err) => return err_response(err),
            };
            let worker = match state.store.get_worker(&principal, &wid) {
                Ok(w) => w,
                Err(err) => return err_response(err),
            };
            let mission = match state.store.get_mission(&principal, &worker.mission_id) {
                Ok(m) => m,
                Err(err) => return err_response(err),
            };
            match state
                .supervisor
                .merge_worker_execution(&principal, &mission, &worker)
                .await
            {
                Ok(merged) => ok_json(merged),
                Err(err) => err_response(err),
            }
        })
        .await
}

async fn list_inbox(
    State(state): State<Arc<AppState>>,
    Query(q): Query<MissionFilterQuery>,
    headers: HeaderMap,
) -> Response {
    blocking_read(state, headers, move |state, principal| {
        let mid = q.mission_id.as_deref().map(MissionId::parse).transpose()?;
        let only_open = q.only_open.unwrap_or(false);
        let items = state.store.list_inbox(principal, mid.as_ref(), only_open)?;
        Ok(ok_json(ListInboxResponse { items }))
    })
    .await
}

async fn ask_inbox(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<AskInboxRequest>,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            let principal = match resolve_request_principal(&state, &headers, true) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            let kind = req.kind.unwrap_or(InboxKind::Question);
            match state.store.ask_inbox(
                &principal,
                &req.mission_id,
                req.worker_id.as_ref(),
                kind,
                &req.question,
            ) {
                Ok(item) => {
                    state.supervisor.publish_latest_events(&principal, 0);
                    ok_json(item)
                }
                Err(err) => err_response(err),
            }
        })
        .await
}

async fn reply_inbox(
    permit: RequestPermit,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<ReplyInboxRequest>,
) -> Response {
    permit
        .run(async move {
            if let Err(err) = check_proto(&headers) {
                return err_response(err);
            }
            let principal = match resolve_request_principal(&state, &headers, true) {
                Ok(p) => p,
                Err(err) => return err_response(err),
            };
            let iid = match InboxId::parse(&id) {
                Ok(i) => i,
                Err(err) => return err_response(err),
            };
            match state.store.reply_inbox(&principal, &iid, &req.reply) {
                Ok((item, resumed_worker)) => {
                    if let Some(wid) = &resumed_worker
                        && let Ok(w) = state.store.get_worker(&principal, wid)
                    {
                        let _ = state
                            .supervisor
                            .steer_worker_execution(&principal, &w, &req.reply)
                            .await;
                    }
                    state.supervisor.publish_latest_events(&principal, 0);
                    ok_json(InboxReplyResponse {
                        inbox_id: item.id.clone(),
                        item,
                        resumed_worker,
                    })
                }
                Err(err) => err_response(err),
            }
        })
        .await
}

#[derive(Debug, Deserialize)]
struct EventsQuery {
    since: Option<i64>,
}

async fn events_recent(
    State(state): State<Arc<AppState>>,
    Query(q): Query<EventsQuery>,
    headers: HeaderMap,
) -> Response {
    blocking_read(state, headers, move |state, principal| {
        let events = state
            .store
            .list_events_since(principal, q.since.unwrap_or(0), 200)?;
        Ok(ok_json(ListEventsResponse { events }))
    })
    .await
}

fn is_stream_session_alive(
    store: &CaptainStore,
    token_id: Option<&str>,
    cookie_digest: Option<&str>,
) -> bool {
    token_id.is_none_or(|tid| store.is_token_alive(tid).unwrap_or(false))
        && cookie_digest.is_none_or(|cookie| {
            store
                .resolve_session_cookie_digest(cookie)
                .is_ok_and(|p| p.is_some())
        })
}

async fn list_audit(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    blocking_read(state, headers, |state, principal| {
        let entries = state.store.list_audit(principal, 200)?;
        Ok(ok_json(ListAuditResponse { entries }))
    })
    .await
}

fn resolve_web_dist(state: &AppState) -> Option<PathBuf> {
    if let Some(dir) = &state.config.assets_dir
        && dir.join("index.html").is_file()
    {
        return Some(dir.clone());
    }
    let fallback = Path::new("web/dist");
    if fallback.join("index.html").is_file() {
        return Some(fallback.to_path_buf());
    }
    None
}

fn lookup_embedded_asset(key: &str) -> Option<&'static [u8]> {
    EMBEDDED_WEB_ASSETS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, bytes)| *bytes)
}

async fn serve_console_fallback(state: State<Arc<AppState>>, method: Method, uri: Uri) -> Response {
    // why: a mistyped API path must not answer 200 with the console page
    if is_api_path(uri.path()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    serve_console_index(state).await
}

async fn serve_console_index(State(state): State<Arc<AppState>>) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        if crate::terminal_api::enabled(&state) {
            HeaderValue::from_str(&STRICT_CSP.replace(
                "connect-src 'self'",
                &format!("connect-src 'self' ws://{}", state.config.listen),
            ))
            .unwrap_or_else(|_| HeaderValue::from_static(STRICT_CSP))
        } else {
            HeaderValue::from_static(STRICT_CSP)
        },
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));

    if let Some(dist) = resolve_web_dist(&state)
        && let Ok(html) = tokio::fs::read_to_string(dist.join("index.html")).await
    {
        return (StatusCode::OK, headers, Html(html)).into_response();
    }

    if let Some(bytes) = lookup_embedded_asset("index.html")
        && let Ok(html) = std::str::from_utf8(bytes)
    {
        return (StatusCode::OK, headers, Html(html.to_string())).into_response();
    }

    let fallback = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Helmroom</title></head><body><main><h1>Helmroom Daemon Running</h1><p>Build web/ with npm run build or pass --assets-dir to serve the UI.</p></main></body></html>";
    (StatusCode::OK, headers, Html(fallback)).into_response()
}

async fn serve_console_asset(
    State(state): State<Arc<AppState>>,
    AxumPath(rel): AxumPath<String>,
) -> Response {
    serve_console_subpath(&state, "assets", &rel).await
}

async fn serve_console_font(
    State(state): State<Arc<AppState>>,
    AxumPath(rel): AxumPath<String>,
) -> Response {
    serve_console_subpath(&state, "fonts", &rel).await
}

async fn serve_console_subpath(state: &AppState, subdir: &str, rel: &str) -> Response {
    // why: on Windows a drive prefix such as `C:/` would replace the asset directory when joined
    if rel.contains("..") || rel.starts_with('/') || rel.contains(['\\', ':']) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let bytes = if let Some(dist) = resolve_web_dist(state)
        && let Ok(disk_bytes) = tokio::fs::read(dist.join(subdir).join(rel)).await
    {
        disk_bytes
    } else if let Some(embedded) = lookup_embedded_asset(&format!("{subdir}/{rel}")) {
        embedded.to_vec()
    } else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = match Path::new(rel).extension().and_then(|e| e.to_str()) {
        Some("js") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("woff2") => "font/woff2",
        Some("png") => "image/png",
        Some("json") => "application/json; charset=utf-8",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    };
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    (StatusCode::OK, headers, bytes).into_response()
}

#[derive(Debug, Deserialize)]
struct UpdateCheckQuery {
    refresh: Option<String>,
}

async fn system_update_check(
    State(state): State<Arc<AppState>>,
    Query(q): Query<UpdateCheckQuery>,
    headers: HeaderMap,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, false) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    if let Err(err) = principal.require_human_admin() {
        return err_response(err);
    }

    let force_refresh = q
        .refresh
        .as_deref()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    if !force_refresh {
        let cached = {
            let guard = state.update_check_cache.lock();
            guard.as_ref().and_then(|(ts, resp)| {
                if ts.elapsed() < Duration::from_secs(UPDATE_CHECK_CACHE_TTL_SECS) {
                    Some(resp.clone())
                } else {
                    None
                }
            })
        };
        if let Some(resp) = cached {
            return ok_json(resp);
        }
    }

    match crate::updater::check_for_update(&state.updater_config).await {
        Ok(resp) => {
            *state.update_check_cache.lock() = Some((Instant::now(), resp.clone()));
            ok_json(resp)
        }
        Err(err) => err_response(err),
    }
}

async fn system_update_apply(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<ApplySystemUpdateRequest>, JsonRejection>,
) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    if let Err(err) = principal.require_human_admin() {
        return err_response(err);
    }
    let req = match resolve_optional_json_request(
        &headers,
        body,
        "update apply",
        "Send optional JSON such as {\"version\":\"v1.1.0\",\"restart\":true} or an empty body.",
    ) {
        Ok(v) => v,
        Err(err) => return err_response(err),
    };
    let Ok(guard) = Arc::clone(&state.lifecycle_lock).try_lock_owned() else {
        return err_response(CaptainError::new(
            ErrorCode::Conflict,
            "An update or daemon restart is already in progress.",
            "Wait for the active update or restart to complete before retrying.",
        ));
    };

    let applied =
        match crate::updater::apply_update(&state.updater_config, req.version.as_deref()).await {
            Ok(res) => res,
            Err(err) => return err_response(err),
        };
    *state.update_check_cache.lock() = None;

    let should_restart = req.restart.unwrap_or(true);
    let _ = state.store.record_audit(
        &principal.workspace_id,
        principal.actor_type,
        &principal.actor_id,
        "system.updated",
        &applied.installed_version,
        &format!(
            "Updated Helmroom from {} to {} in {} (restart={should_restart})",
            applied.previous_version, applied.installed_version, applied.install_dir
        ),
    );

    if should_restart {
        state.restart_requested.store(true, Ordering::SeqCst);
        if let Some(tx) = state.shutdown_tx.clone() {
            tokio::spawn(async move {
                let _hold_guard = guard;
                // why: delay shutdown slightly so the HTTP 200 JSON response flushes cleanly to the caller before the listener closes
                tokio::time::sleep(Duration::from_millis(200)).await;
                let _ = tx.send(true);
            });
        }
    }

    ok_json(ApplySystemUpdateResponse {
        previous_version: applied.previous_version,
        installed_version: applied.installed_version,
        restarting: should_restart,
        install_dir: applied.install_dir,
    })
}

async fn system_restart(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let _permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(err) = check_proto(&headers) {
        return err_response(err);
    }
    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    if let Err(err) = principal.require_human_admin() {
        return err_response(err);
    }
    let Ok(guard) = Arc::clone(&state.lifecycle_lock).try_lock_owned() else {
        return err_response(CaptainError::new(
            ErrorCode::Conflict,
            "An update or daemon restart is already in progress.",
            "Wait for the active operation to complete.",
        ));
    };

    let version = helmroom_core::update::format_version_tag(&state.updater_config.current_version);
    let _ = state.store.record_audit(
        &principal.workspace_id,
        principal.actor_type,
        &principal.actor_id,
        "system.restarted",
        &version,
        &format!("Requested graceful restart of helmroomd {version}"),
    );

    state.restart_requested.store(true, Ordering::SeqCst);
    if let Some(tx) = state.shutdown_tx.clone() {
        tokio::spawn(async move {
            let _hold_guard = guard;
            // why: delay shutdown slightly so the HTTP 200 JSON response flushes cleanly to the caller before the listener closes
            tokio::time::sleep(Duration::from_millis(200)).await;
            let _ = tx.send(true);
        });
    }

    ok_json(RestartDaemonResponse {
        version,
        restarting: true,
    })
}

#[cfg(test)]
mod content_disposition_tests {
    use super::sanitize_content_disposition_filename;

    #[test]
    fn sanitizes_paths_quotes_crlf_utf8_and_fallbacks() {
        assert_eq!(
            sanitize_content_disposition_filename("reports/Q4 \"Budget\"\\test\r\n.pdf"),
            ("test.pdf".to_string(), "test.pdf".to_string(),)
        );
        assert_eq!(
            sanitize_content_disposition_filename("dir/Q4 \"Budget\" café.pdf"),
            (
                "Q4 Budget caf_.pdf".to_string(),
                "Q4%20Budget%20caf%C3%A9.pdf".to_string(),
            )
        );
        assert_eq!(
            sanitize_content_disposition_filename("evil\r\nX-Injected: 1.txt"),
            (
                "evilX-Injected: 1.txt".to_string(),
                "evilX-Injected%3A%201.txt".to_string(),
            )
        );
        assert_eq!(
            sanitize_content_disposition_filename("../.."),
            ("download".to_string(), "download".to_string())
        );
        assert_eq!(
            sanitize_content_disposition_filename("\"\"\\\r\n"),
            ("download".to_string(), "download".to_string())
        );
    }
}

#[cfg(test)]
mod model_validation_tests {
    use super::*;

    #[tokio::test]
    async fn catalog_models_are_accepted_without_asking_remote_model_lists() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(CaptainStore::open(tmp.path().join("helmroom.db")).expect("store"));
        let mode = RuntimeMode::Live;
        let supervisor = Supervisor::new(Arc::clone(&store), mode, "http://127.0.0.1:1".into());
        let config = AppConfig {
            listen: SocketAddr::from(([127, 0, 0, 1], 1)),
            data_dir: tmp.path().to_path_buf(),
            assets_dir: None,
            secure_cookies: false,
            no_terminal: false,
            allow_unbootstrapped_loopback: true,
        };
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let state =
            Arc::new(AppState::new(store, Arc::new(supervisor), config, rx).expect("state"));
        validate_provider_model_effort(
            &state,
            &WorkspaceId::default_workspace(),
            ProviderPlan::Claude,
            Some("claude-sonnet-4-6"),
            Some(ReasoningEffort::Low),
        )
        .await
        .expect("catalog model");
        // A lookup always fills the cache, so a cold cache proves none happened.
        assert!(state.model_cache.get_fresh().is_none());
    }
}

#[cfg(test)]
mod captain_intro_tests {
    use super::captain_intro;

    #[test]
    fn a_captain_on_this_machine_offers_a_crew() {
        assert_eq!(
            captain_intro("Atlas", "Atlas", None),
            "Hi, I am Atlas. Ready to coordinate and spin up specialist crewmates whenever you are."
        );
        assert_eq!(
            captain_intro("Atlas", "Ship v2", None),
            "Hi, I am Atlas. Ready to coordinate \"Ship v2\" and spin up specialist crewmates whenever you are."
        );
    }

    #[test]
    fn a_solo_mode_captain_never_promises_a_crew() {
        let plain = captain_intro("Atlas", "Atlas", Some("boat"));
        assert_eq!(
            plain,
            "Hi, I am Atlas. I run in a MicroVM (boat) in Solo mode: I can work and reply here, but I cannot spawn crewmates or message others until a Callback URL is set on the sandbox profile."
        );
        let titled = captain_intro("Atlas", "Ship v2", Some("E2B"));
        assert!(titled.contains("I can work on \"Ship v2\" and reply here"));
        assert!(!titled.contains("Ready to coordinate"));
    }
}
