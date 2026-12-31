//! Dedicated browser-only routes. These are merged *outside* the Tauri CORS
//! and general API error/body layers so no preflight or extractor runs first.
use axum::{
    Extension, Json, Router,
    extract::{
        ConnectInfo, DefaultBodyLimit, Path, Query, Request, State, WebSocketUpgrade,
        rejection::JsonRejection,
    },
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use helmroom_core::{
    auth::{ActorType, Principal},
    contract::{PROTOCOL_HEADER, PROTOCOL_VERSION},
    error::{CaptainError, ErrorCode},
    types::{MissionId, WorkspaceId},
};
use helmroom_store::{CaptainStore, hash_token};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{net::SocketAddr, sync::Arc, time::Instant};
use uuid::Uuid;

use crate::{
    AppState, RuntimeMode,
    http::{err_response, extract_session_cookie, ok_json, try_acquire_permit},
    terminal::{Access, Launch, PROTOCOL, Root, Roots, Size, error, invalid, protocol},
};

pub(crate) fn routes(state: Arc<AppState>) -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/terminals", get(list).post(create))
        .route("/v1/terminals/{id}", delete(remove))
        .route("/v1/terminals/{id}/restart", post(restart))
        .route("/v1/terminals/{id}/ticket", post(ticket))
        .route("/v1/terminals/{id}/ws", get(upgrade))
        .layer(DefaultBodyLimit::max(4096))
        .layer(middleware::from_fn_with_state(state, guard))
}

pub(crate) fn enabled(state: &AppState) -> bool {
    state.supervisor.mode() == RuntimeMode::Live
        && !state.config.no_terminal
        && state.config.listen.ip().is_loopback()
}

pub(crate) fn forbidden() -> Response {
    private(err_response(error(ErrorCode::Forbidden)))
}

fn private(mut response: Response) -> Response {
    if response.status().is_client_error()
        && !response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v == "application/json")
    {
        let status = response.status();
        response = err_response(invalid());
        *response.status_mut() = status;
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
        .headers_mut()
        .insert(PROTOCOL_HEADER, HeaderValue::from(PROTOCOL_VERSION));
    response
}

fn one<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn origin(req: &Request, listen: SocketAddr) -> Option<String> {
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>()?;
    let h = req.headers();
    if !peer.0.ip().is_loopback()
        || !matches!(*req.method(), Method::GET | Method::POST | Method::DELETE)
        || [
            "authorization",
            "forwarded",
            "via",
            "proxy-authorization",
            "x-real-ip",
        ]
        .iter()
        .any(|&key| h.contains_key(key))
        || h.keys().any(|key| key.as_str().starts_with("x-forwarded-"))
        || (h.contains_key("sec-fetch-site")
            && !matches!(one(h, "sec-fetch-site"), Some("same-origin" | "none")))
    {
        return None;
    }
    let port = listen.port();
    let host = one(h, "host")?;
    if ![
        listen.to_string(),
        format!("localhost:{port}"),
        format!("127.0.0.1:{port}"),
        format!("[::1]:{port}"),
    ]
    .iter()
    .any(|bound| bound == host)
        || req.uri().authority().is_some_and(|a| a.as_str() != host)
    {
        return None;
    }
    let expected = format!("http://{host}");
    let ws = req.uri().path().ends_with("/ws") && req.method() == Method::GET;
    if (ws || req.method() != Method::GET || h.contains_key(header::ORIGIN))
        && one(h, "origin") != Some(&expected)
    {
        return None;
    }
    if ws {
        if req.uri().query().is_some() || one(h, "sec-websocket-protocol").is_none() {
            return None;
        }
    } else if one(h, "x-helmroom-protocol") != Some("1")
        || one(h, "x-helmroom-terminal") != Some("1")
    {
        return None;
    }
    Some(expected)
}

fn overloaded() -> CaptainError {
    error(ErrorCode::Overloaded)
}

pub(crate) fn authenticate(
    store: &CaptainStore,
    session: Option<String>,
    origin: String,
) -> Result<Access, CaptainError> {
    let ws = WorkspaceId::default_workspace();
    if !store.has_any_operator(&ws).map_err(|_| overloaded())? {
        return Ok(Access {
            principal: Principal::operator(ws, "local"),
            owner: "local".into(),
            session: None,
            origin,
            expires: None,
        });
    }
    let unauthorized = || error(ErrorCode::Unauthorized);
    let digest = session.as_deref().ok_or_else(unauthorized)?;
    let (principal, owner, ttl) = store
        .resolve_session_cookie_digest(digest)
        .map_err(|_| overloaded())?
        .ok_or_else(unauthorized)?;
    if principal.workspace_id != ws
        || principal.actor_type != ActorType::Operator
        || principal.token_id.is_some()
        || principal.mission_scope.is_some()
        || principal.worker_scope.is_some()
    {
        return Err(error(ErrorCode::Forbidden));
    }
    Ok(Access {
        principal,
        owner,
        session,
        origin,
        expires: Some(Instant::now().checked_add(ttl).ok_or_else(overloaded)?),
    })
}

async fn guard(State(state): State<Arc<AppState>>, mut req: Request, next: Next) -> Response {
    if !enabled(&state) || *state.shutdown_rx.borrow() {
        return forbidden();
    }
    let Some(origin) = origin(&req, state.config.listen) else {
        return forbidden();
    };
    let _permit = match try_acquire_permit(&state) {
        Ok(permit) => permit,
        Err(r) => return private(r),
    };
    let session = extract_session_cookie(req.headers()).map(|cookie| hash_token(&cookie));
    let store = Arc::clone(&state.store);
    let access = tokio::task::spawn_blocking(move || authenticate(&store, session, origin))
        .await
        .unwrap_or_else(|_| Err(overloaded()));
    match access {
        Ok(auth) => {
            req.extensions_mut().insert(auth);
        }
        Err(e) => return private(err_response(e)),
    }
    if req.method() == Method::POST
        && one(req.headers(), "content-length")
            .and_then(|v| v.parse::<usize>().ok())
            .is_some_and(|len| len > 4096)
    {
        return private(StatusCode::PAYLOAD_TOO_LARGE.into_response());
    }
    if req.method() != Method::POST
        && (req.headers().contains_key(header::TRANSFER_ENCODING)
            || req
                .headers()
                .get(header::CONTENT_LENGTH)
                .is_some_and(|v| v != "0"))
    {
        return private(err_response(invalid()));
    }
    private(next.run(req).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MissionQuery {
    mission_id: String,
}

async fn list(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    Query(q): Query<MissionQuery>,
) -> Response {
    tokio::task::spawn_blocking(move || {
        let mission = MissionId::parse(&q.mission_id)?;
        let roots = Roots::load(&state.store, &access.principal, &mission)?;
        Ok(ok_json(state.terminals.list(&access, &mission, &roots)))
    })
    .await
    .unwrap_or_else(|_| Err(overloaded()))
    .unwrap_or_else(err_response)
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum TargetRequest {
    Host {
        root: Root,
    },
    Sandbox {
        #[serde(default)]
        #[allow(dead_code)]
        instance_id: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateRequest {
    mission_id: String,
    target: TargetRequest,
    cols: u16,
    rows: u16,
}

fn idempotency_key(headers: &HeaderMap) -> Result<Uuid, CaptainError> {
    one(headers, "idempotency-key")
        .filter(|v| v.len() == 36)
        .and_then(|v| Uuid::parse_str(v).ok())
        .filter(|v| !v.is_nil())
        .ok_or_else(invalid)
}

fn launch_create(headers: &HeaderMap, create: &CreateRequest) -> Result<Launch, CaptainError> {
    let key = idempotency_key(headers)?;
    let root = match create.target {
        TargetRequest::Host { root } => root,
        TargetRequest::Sandbox { .. } => return Err(error(ErrorCode::ProviderUnavailable)),
    };
    let mission = MissionId::parse(&create.mission_id)?;
    let size = Size {
        cols: create.cols,
        rows: create.rows,
    };
    let mut hasher = Sha256::new();
    hasher.update(b"create\0");
    hasher.update(mission.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(match root {
        Root::Shared => b"shared" as &[u8],
        Root::Repo => b"repo",
    });
    hasher.update(size.cols.to_be_bytes());
    hasher.update(size.rows.to_be_bytes());
    Ok(Launch {
        key,
        body: hasher.finalize().into(),
        restart: None,
        target: Some((mission, root)),
        size,
    })
}

fn launch_restart(headers: &HeaderMap, id: String, size: Size) -> Result<Launch, CaptainError> {
    let key = idempotency_key(headers)?;
    let mut hasher = Sha256::new();
    hasher.update(b"restart\0");
    hasher.update(id.as_bytes());
    hasher.update(b"\0");
    hasher.update(size.cols.to_be_bytes());
    hasher.update(size.rows.to_be_bytes());
    Ok(Launch {
        key,
        body: hasher.finalize().into(),
        restart: Some(id),
        target: None,
        size,
    })
}

async fn start(state: &AppState, access: Access, launch: Result<Launch, CaptainError>) -> Response {
    let request = match launch {
        Ok(v) => v,
        Err(e) => return err_response(e),
    };
    match state
        .terminals
        .start(Arc::clone(&state.store), access, request)
        .await
    {
        Ok(value) => (StatusCode::CREATED, ok_json(value)).into_response(),
        Err(e) => err_response(e),
    }
}
fn json_err(rejection: &JsonRejection) -> Response {
    if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
        StatusCode::PAYLOAD_TOO_LARGE.into_response()
    } else {
        err_response(invalid())
    }
}

async fn create(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    headers: HeaderMap,
    payload: Result<Json<CreateRequest>, JsonRejection>,
) -> Response {
    let Json(body) = match payload {
        Ok(v) => v,
        Err(err) => return json_err(&err),
    };
    start(&state, access, launch_create(&headers, &body)).await
}
async fn restart(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
    headers: HeaderMap,
    payload: Result<Json<Size>, JsonRejection>,
) -> Response {
    let Json(size) = match payload {
        Ok(v) => v,
        Err(err) => return json_err(&err),
    };
    start(&state, access, launch_restart(&headers, id, size)).await
}

async fn remove(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
) -> Response {
    match state.terminals.delete(&access, &id) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => (StatusCode::ACCEPTED, ok_json(json!({"state":"closing"}))).into_response(),
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TicketRequest {
    generation: String,
    resume: Option<String>,
}

async fn ticket(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
    payload: Result<Json<TicketRequest>, JsonRejection>,
) -> Response {
    let Json(request) = match payload {
        Ok(v) => v,
        Err(err) => return json_err(&err),
    };
    let Ok(resume) = request.resume.as_deref().map(protocol::decimal).transpose() else {
        return err_response(invalid());
    };
    state
        .terminals
        .ticket(&access, &id, &request.generation, resume)
        .map(ok_json)
        .unwrap_or_else(err_response)
}

async fn upgrade(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
    ws: WebSocketUpgrade,
) -> Response {
    let mut ticket = None;
    let mut offered = false;
    for p in ws.requested_protocols().filter_map(|p| p.to_str().ok()) {
        if p == PROTOCOL {
            offered = true;
        }
        if let Some(value) = p.strip_prefix("ticket.")
            && ticket.replace(value).is_some()
        {
            return forbidden();
        }
    }
    let Some(ticket) = ticket.filter(|v| offered && v.len() == 43) else {
        return forbidden();
    };
    let lease = match state.terminals.attach(&access, &id, ticket) {
        Ok(v) => v,
        Err(e) => return err_response(e),
    };
    let store = Arc::clone(&state.store);
    ws.protocols([PROTOCOL])
        .max_message_size(4096)
        .max_frame_size(4096)
        .read_buffer_size(8192)
        .write_buffer_size(0)
        .max_write_buffer_size(65536)
        .on_upgrade(move |socket| protocol::run(socket, lease, access, store))
}
