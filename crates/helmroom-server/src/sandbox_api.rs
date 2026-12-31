//! HTTP routes for sandbox profiles and the VMs that run under them.
// why: profiles hold provider credentials and, for `custom_cli`, name a program the daemon runs, so every profile route is for human administrators only; agents see sandboxes of their own Captain and nothing of the profile behind them

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, patch, post, put};
use helmroom_core::auth::Principal;
use helmroom_core::contract::UpdateMissionSandboxPolicyRequest;
use helmroom_core::error::CaptainError;
use helmroom_core::sandbox::{
    CreateSandboxProfileRequest, DeleteSandboxProfileResponse, ExposeSandboxPortRequest,
    ForkSandboxRequest, ListSandboxInstancesResponse, ListSandboxKindsResponse,
    ListSandboxProfilesResponse, ProbeSandboxPreviewRequest, RestoreSandboxRequest,
    SandboxInstanceId, SandboxProfileId, SnapshotSandboxRequest, UpdateSandboxProfileRequest,
    UpdateWorkerSandboxRequest,
};
use helmroom_core::types::{MissionId, WorkerId};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::http::{
    AppState, check_proto, err_response, ok_json, on_blocking_pool, resolve_request_principal,
    try_acquire_permit,
};

#[derive(Debug, Default, Deserialize)]
struct ListInstancesQuery {
    mission_id: Option<String>,
    worker_id: Option<String>,
}

pub fn sandbox_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/sandboxes/kinds", get(list_kinds))
        .route("/v1/sandboxes/detect", get(detect_host))
        .route(
            "/v1/sandboxes/profiles",
            get(list_profiles).post(create_profile),
        )
        // why: a fixed path wins over `{id}`, and `probe-preview` can never be a profile id because those start with `sbx-`
        .route("/v1/sandboxes/profiles/probe-preview", post(probe_preview))
        .route(
            "/v1/sandboxes/profiles/{id}",
            get(get_profile)
                .patch(update_profile)
                .delete(delete_profile),
        )
        .route("/v1/sandboxes/profiles/{id}/probe", post(probe_profile))
        .route("/v1/sandboxes/instances", get(list_instances))
        .route("/v1/sandboxes/instances/{id}", get(get_instance))
        .route("/v1/sandboxes/instances/{id}/pause", post(pause_instance))
        .route("/v1/sandboxes/instances/{id}/resume", post(resume_instance))
        .route("/v1/sandboxes/instances/{id}/fork", post(fork_instance))
        .route(
            "/v1/sandboxes/instances/{id}/snapshot",
            post(snapshot_instance),
        )
        .route(
            "/v1/sandboxes/instances/{id}/restore",
            post(restore_instance),
        )
        .route(
            "/v1/sandboxes/instances/{id}/expose-port",
            post(expose_instance_port),
        )
        .route(
            "/v1/sandboxes/instances/{id}/destroy",
            post(destroy_instance),
        )
        .route("/v1/missions/{id}/sandbox-policy", patch(update_policy))
        .route("/v1/missions/{id}/sandbox", put(assign_mission))
        .route("/v1/workers/{id}/sandbox", patch(update_worker_sandbox))
}

#[must_use]
pub fn sandbox_openapi_entries() -> Vec<(&'static str, Value)> {
    vec![
        (
            "/v1/sandboxes/kinds",
            json!({ "get": { "summary": "List sandbox backends with their capabilities and defaults" } }),
        ),
        (
            "/v1/sandboxes/detect",
            json!({ "get": { "summary": "Report what the Helmroom host already has for each sandbox backend: whether its credential variable is set, whether its program is on PATH, and which custom drivers are installed; no value is returned, no program is run and no network is used (human administrator only)" } }),
        ),
        (
            "/v1/sandboxes/profiles",
            json!({
                "get": { "summary": "List sandbox profiles; credentials are never returned (human administrator only)" },
                "post": { "summary": "Create a sandbox profile; `secret_value` is write-only and stored encrypted; `verify_on_create` reaches the backend first and saves nothing unless it answered (human administrator only)" }
            }),
        ),
        (
            "/v1/sandboxes/profiles/probe-preview",
            json!({ "post": { "summary": "Check that a backend is reachable with settings that are not saved; `existing_profile_id` reuses that profile's stored credential; nothing is stored (human administrator only)" } }),
        ),
        (
            "/v1/sandboxes/profiles/{id}",
            json!({
                "get": { "summary": "Read one sandbox profile (human administrator only)" },
                "patch": { "summary": "Change a sandbox profile; an empty `secret_value` clears the stored credential (human administrator only)" },
                "delete": { "summary": "Remove a sandbox profile that nothing uses any more (human administrator only)" }
            }),
        ),
        (
            "/v1/sandboxes/profiles/{id}/probe",
            json!({ "post": { "summary": "Check that the backend of a profile is reachable and report what it can do (human administrator only)" } }),
        ),
        (
            "/v1/sandboxes/instances",
            json!({ "get": { "summary": "List sandbox VMs (optional ?mission_id= and ?worker_id=; agents see their own Captain's only)" } }),
        ),
        (
            "/v1/sandboxes/instances/{id}",
            json!({ "get": { "summary": "Read one sandbox VM" } }),
        ),
        (
            "/v1/sandboxes/instances/{id}/pause",
            json!({ "post": { "summary": "Pause a sandbox VM; the next turn wakes it" } }),
        ),
        (
            "/v1/sandboxes/instances/{id}/resume",
            json!({ "post": { "summary": "Wake a paused sandbox VM" } }),
        ),
        (
            "/v1/sandboxes/instances/{id}/fork",
            json!({ "post": { "summary": "Copy a sandbox VM into a new one that no agent runs in" } }),
        ),
        (
            "/v1/sandboxes/instances/{id}/snapshot",
            json!({ "post": { "summary": "Save the state of a sandbox VM" } }),
        ),
        (
            "/v1/sandboxes/instances/{id}/restore",
            json!({ "post": { "summary": "Put a sandbox VM back to a saved state" } }),
        ),
        (
            "/v1/sandboxes/instances/{id}/expose-port",
            json!({ "post": { "summary": "Get a URL for a port inside a sandbox VM; a public URL needs a human administrator" } }),
        ),
        (
            "/v1/sandboxes/instances/{id}/destroy",
            json!({ "post": { "summary": "Destroy a sandbox VM; the next turn of its agent starts a new one" } }),
        ),
        (
            "/v1/missions/{id}/sandbox-policy",
            json!({"patch":{"summary":"Update a Captain’s sandbox pool, scope, VM limit and fallback (operator only)"}}),
        ),
        (
            "/v1/missions/{id}/sandbox",
            json!({"put":{"summary":"Set or clear a Captain’s single sandbox assignment (operator only)"}}),
        ),
        (
            "/v1/workers/{id}/sandbox",
            json!({ "patch": { "summary": "Set or clear the sandbox profile of one crewmate (human operator only)" } }),
        ),
    ]
}

fn created_json<T: serde::Serialize>(payload: T) -> Response {
    let mut response = ok_json(payload);
    *response.status_mut() = StatusCode::CREATED;
    response
}

/// The checks every route starts with. The permit is returned so it lives as long as the request.
fn enter(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    is_mutation: bool,
) -> Result<(tokio::sync::OwnedSemaphorePermit, Principal), Response> {
    let permit = try_acquire_permit(state)?;
    check_proto(headers).map_err(err_response)?;
    let principal = resolve_request_principal(state, headers, is_mutation).map_err(err_response)?;
    Ok((permit, principal))
}

fn respond<T: serde::Serialize>(result: Result<T, CaptainError>) -> Response {
    match result {
        Ok(payload) => ok_json(payload),
        Err(err) => err_response(err),
    }
}

/// Like `respond`, and tells open consoles that something changed.
fn respond_changed<T: serde::Serialize>(
    state: &AppState,
    principal: &Principal,
    result: Result<T, CaptainError>,
) -> Response {
    // why: a failed action can still have changed what a sandbox reports, such as its last error
    state.supervisor.publish_latest_events(principal, 0);
    respond(result)
}

async fn list_kinds(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let (_permit, _principal) = match enter(&state, &headers, false) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    ok_json(ListSandboxKindsResponse::all())
}

async fn list_profiles(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let (_permit, principal) = match enter(&state, &headers, false) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    respond(
        state
            .sandboxes
            .list_profiles(&principal)
            .map(|profiles| ListSandboxProfilesResponse { profiles }),
    )
}

async fn get_profile(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, false) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    respond(
        SandboxProfileId::parse(&id).and_then(|id| state.sandboxes.get_profile(&principal, &id)),
    )
}

async fn detect_host(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let (_permit, principal) = match enter(&state, &headers, false) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    respond(state.sandboxes.detect(&principal).await)
}

async fn create_profile(
    state: State<Arc<AppState>>,
    headers: HeaderMap,
    req: Json<CreateSandboxProfileRequest>,
) -> Response {
    // why: saving a profile writes to the database, and a verified one first waits for its provider; neither may hold an async worker
    on_blocking_pool(create_profile_on_pool(state, headers, req)).await
}

async fn create_profile_on_pool(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateSandboxProfileRequest>,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, true) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    match state.sandboxes.create_profile(&principal, &req).await {
        Ok(profile) => {
            state.supervisor.publish_latest_events(&principal, 0);
            created_json(profile)
        }
        Err(err) => err_response(err),
    }
}

async fn probe_preview(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ProbeSandboxPreviewRequest>,
) -> Response {
    // why: this sends a credential to a provider, so it passes the same origin checks as a route that changes something
    let (_permit, principal) = match enter(&state, &headers, true) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    respond(state.sandboxes.probe_preview(&principal, &req).await)
}

async fn update_profile(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<UpdateSandboxProfileRequest>,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, true) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    let result = SandboxProfileId::parse(&id)
        .and_then(|id| state.sandboxes.update_profile(&principal, &id, &req));
    respond_changed(&state, &principal, result)
}

async fn delete_profile(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, true) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    let result = SandboxProfileId::parse(&id).and_then(|id| {
        state.sandboxes.delete_profile(&principal, &id)?;
        Ok(DeleteSandboxProfileResponse { deleted: true, id })
    });
    respond_changed(&state, &principal, result)
}

async fn probe_profile(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, true) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    let id = match SandboxProfileId::parse(&id) {
        Ok(id) => id,
        Err(err) => return err_response(err),
    };
    let result = state.sandboxes.probe_profile(&principal, &id).await;
    respond_changed(&state, &principal, result)
}

async fn list_instances(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ListInstancesQuery>,
    headers: HeaderMap,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, false) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    let mission_id = match query
        .mission_id
        .as_deref()
        .filter(|raw| !raw.trim().is_empty())
        .map(MissionId::parse)
        .transpose()
    {
        Ok(id) => id,
        Err(err) => return err_response(err),
    };
    let worker_id = match query
        .worker_id
        .as_deref()
        .filter(|raw| !raw.trim().is_empty())
        .map(WorkerId::parse)
        .transpose()
    {
        Ok(id) => id,
        Err(err) => return err_response(err),
    };
    respond(
        state
            .sandboxes
            .list_instances(&principal, mission_id.as_ref(), worker_id.as_ref())
            .map(|instances| ListSandboxInstancesResponse { instances }),
    )
}

async fn get_instance(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, false) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    respond(
        SandboxInstanceId::parse(&id).and_then(|id| state.sandboxes.get_instance(&principal, &id)),
    )
}

async fn pause_instance(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, true) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    let id = match SandboxInstanceId::parse(&id) {
        Ok(id) => id,
        Err(err) => return err_response(err),
    };
    let result = state.sandboxes.pause_instance(&principal, &id).await;
    respond_changed(&state, &principal, result)
}

async fn resume_instance(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, true) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    let id = match SandboxInstanceId::parse(&id) {
        Ok(id) => id,
        Err(err) => return err_response(err),
    };
    let result = state.sandboxes.resume_instance(&principal, &id).await;
    respond_changed(&state, &principal, result)
}

async fn fork_instance(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<ForkSandboxRequest>,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, true) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    let id = match SandboxInstanceId::parse(&id) {
        Ok(id) => id,
        Err(err) => return err_response(err),
    };
    let result = state
        .sandboxes
        .fork_instance(&principal, &id, req.name.as_deref())
        .await;
    state.supervisor.publish_latest_events(&principal, 0);
    match result {
        Ok(instance) => created_json(instance),
        Err(err) => err_response(err),
    }
}

async fn snapshot_instance(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<SnapshotSandboxRequest>,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, true) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    let id = match SandboxInstanceId::parse(&id) {
        Ok(id) => id,
        Err(err) => return err_response(err),
    };
    let result = state
        .sandboxes
        .snapshot_instance(&principal, &id, req.name.as_deref())
        .await;
    respond_changed(&state, &principal, result)
}

async fn restore_instance(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<RestoreSandboxRequest>,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, true) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    let id = match SandboxInstanceId::parse(&id) {
        Ok(id) => id,
        Err(err) => return err_response(err),
    };
    let result = state
        .sandboxes
        .restore_instance(&principal, &id, &req.snapshot_id)
        .await;
    respond_changed(&state, &principal, result)
}

async fn expose_instance_port(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<ExposeSandboxPortRequest>,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, true) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    let id = match SandboxInstanceId::parse(&id) {
        Ok(id) => id,
        Err(err) => return err_response(err),
    };
    let result = state
        .sandboxes
        .expose_port(&principal, &id, req.port, req.public)
        .await;
    respond_changed(&state, &principal, result)
}

async fn destroy_instance(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, true) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    let id = match SandboxInstanceId::parse(&id) {
        Ok(id) => id,
        Err(err) => return err_response(err),
    };
    let result = state.sandboxes.destroy_instance(&principal, &id).await;
    respond_changed(&state, &principal, result)
}

async fn update_policy(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<UpdateMissionSandboxPolicyRequest>,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, true) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    let result = MissionId::parse(&id).and_then(|mid| {
        let mission = state
            .store
            .patch_mission_sandbox_policy(&principal, &mid, req)?;
        state.sandboxes.notify_slots(&mid);
        Ok(mission)
    });
    respond_changed(&state, &principal, result)
}

async fn assign_mission(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<UpdateWorkerSandboxRequest>,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, true) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    let result = MissionId::parse(&id).and_then(|mid| {
        let mission = {
            state.store.set_mission_sandbox_profile(
                &principal,
                &mid,
                req.sandbox_profile_id.as_ref(),
                true,
            )?;
            state.store.get_mission(&principal, &mid)?
        };
        state.sandboxes.notify_slots(&mid);
        Ok(mission)
    });
    respond_changed(&state, &principal, result)
}

async fn update_worker_sandbox(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<UpdateWorkerSandboxRequest>,
) -> Response {
    let (_permit, principal) = match enter(&state, &headers, true) {
        Ok(entered) => entered,
        Err(response) => return response,
    };
    let result = WorkerId::parse(&id).and_then(|worker_id| {
        state.store.set_worker_sandbox_profile(
            &principal,
            &worker_id,
            req.sandbox_profile_id.as_ref(),
            true,
        )
    });
    respond_changed(&state, &principal, result)
}

/// What an agent may know about a profile: enough to recognize and pick it, and nothing that says how the backend is reached.
fn profile_summary(profile: &helmroom_core::sandbox::SandboxProfile) -> Value {
    json!({
        "id": profile.id,
        "name": profile.name,
        "kind": profile.kind,
        "topology": profile.topology,
        "enabled": profile.enabled,
        "network_isolated": profile.network_isolated,
        "capabilities": profile.capabilities,
    })
}

#[must_use]
pub fn sandbox_mcp_tool_schemas() -> Vec<Value> {
    vec![json!({
        "name": "sandbox_status",
        "description": "Show where a Captain or crewmate runs: the sandbox profile in effect (or the Helmroom host), the sandbox VMs of the crew with their state, and the profiles a new crewmate may be put into. Read-only; credentials and backend addresses are never included.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "mission_id": { "type": "string", "description": "Defaults to the caller's own crew." },
                "worker_id": { "type": "string", "description": "A crewmate of that crew. Defaults to the caller." }
            }
        }
    })]
}

/// Read-only sandbox tools for agents. Returns `None` for a tool this module does not own.
pub fn dispatch_sandbox_mcp_tool(
    state: &Arc<AppState>,
    principal: &Principal,
    name: &str,
    args: &Value,
) -> Option<Result<Value, CaptainError>> {
    match name {
        "sandbox_status" | "sandbox_list" => Some(sandbox_status(state, principal, args)),
        _ => None,
    }
}

fn sandbox_status(
    state: &Arc<AppState>,
    principal: &Principal,
    args: &Value,
) -> Result<Value, CaptainError> {
    let text_arg = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
    };
    let mission_id = match text_arg("mission_id") {
        Some(raw) => MissionId::parse(raw)?,
        None => principal.mission_scope.clone().ok_or_else(|| {
            CaptainError::new(
                helmroom_core::error::ErrorCode::InvalidInput,
                "Missing required string argument 'mission_id'.",
                "Provide 'mission_id' in MCP tool arguments.",
            )
        })?,
    };
    // why: reading the Captain through the store applies the caller's own access to that crew
    let mission = state.store.get_mission(principal, &mission_id)?;
    let worker_id = match text_arg("worker_id") {
        Some(raw) => Some(WorkerId::parse(raw)?),
        None => principal.worker_scope.clone(),
    };
    if let Some(worker_id) = worker_id.as_ref() {
        let worker = state.store.get_worker(principal, worker_id)?;
        if worker.mission_id != mission.id {
            return Err(CaptainError::new(
                helmroom_core::error::ErrorCode::NotFound,
                format!(
                    "Crewmate '{}' is not part of this crew.",
                    worker_id.as_str()
                ),
                "Run `helmroom crewmate list` to see valid crewmate IDs.",
            ));
        }
    }
    let effective = state.store.resolve_effective_sandbox_profile(
        &mission.workspace_id,
        &mission.id,
        worker_id.as_ref(),
    )?;
    let runs_on_host = effective
        .as_ref()
        .is_none_or(|profile| profile.kind.is_local());
    let instances = state
        .sandboxes
        .list_instances(principal, Some(&mission.id), None)?;
    let selectable: Vec<Value> = state
        .store
        .list_sandbox_profiles(&mission.workspace_id)?
        .iter()
        .filter(|profile| profile.enabled && !profile.kind.is_local())
        .map(profile_summary)
        .collect();
    Ok(json!({
        "mission_id": mission.id,
        "worker_id": worker_id,
        "runs_on_host": runs_on_host,
        "effective_profile": effective.as_ref().map(profile_summary),
        "instances": instances,
        "selectable_profiles": selectable,
    }))
}
