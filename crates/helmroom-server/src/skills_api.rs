use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, post};
use helmroom_core::auth::{ActorType, Principal};
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::skills::{
    ApproveSkillProposalRequest, ApproveSkillProposalResponse, CreateSkillProposalRequest,
    CreateSkillRequest, DeleteSkillFileResponse, DeleteSkillResponse, DiscoverSkillsResponse,
    ImportSkillRequest, InitialSkillFile, ListSkillFilesResponse, ListSkillProposalsResponse,
    ListSkillsResponse, ReviewSkillProposalRequest, SkillAttachmentRequest,
    SkillAttachmentResponse, SkillAttachmentScope, SkillDetailResponse, SkillProposalFileChange,
    SkillProposalKind, SkillProposalStatus, SkillProposalSummary, UpdateSkillRequest,
    WriteSkillFileRequest,
};
use helmroom_core::types::{MissionId, ProjectId, WorkerId};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::http::{
    AppState, check_proto, err_response, ok_json, resolve_request_principal, try_acquire_permit,
};

#[derive(Debug, Deserialize)]
struct ListSkillsQuery {
    project_id: Option<String>,
    mission_id: Option<String>,
    worker_id: Option<String>,
    q: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct AttachQuery {
    scope: Option<String>,
    target_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ListProposalsQuery {
    status: Option<String>,
    id: Option<String>,
}

pub fn skills_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/skills", get(list_skills).post(create_skill))
        .route("/v1/skills/discover", get(discover_skills))
        .route("/v1/skills/import", post(import_skill))
        .route(
            "/v1/skills/proposals",
            get(list_skill_proposals).post(create_skill_proposal),
        )
        .route(
            "/v1/skills/proposals/{id}/approve",
            post(approve_skill_proposal),
        )
        .route(
            "/v1/skills/proposals/{id}/reject",
            post(reject_skill_proposal),
        )
        .route(
            "/v1/skills/{id_or_slug}",
            get(get_skill).patch(update_skill).delete(delete_skill),
        )
        .route("/v1/skills/{id_or_slug}/files", get(list_skill_files))
        .route(
            "/v1/skills/{id_or_slug}/files/{*path}",
            get(read_skill_file)
                .put(write_skill_file)
                .delete(delete_skill_file),
        )
        .route(
            "/v1/skills/{id_or_slug}/attach",
            post(attach_skill).delete(detach_skill),
        )
}

#[must_use]
pub fn skills_openapi_entries() -> Vec<(&'static str, Value)> {
    vec![
        (
            "/v1/skills",
            json!({
                "get": { "summary": "List skills in the library (optionally filtered by project, mission, worker, or search query)" },
                "post": { "summary": "Create a new folder-based skill" }
            }),
        ),
        (
            "/v1/skills/discover",
            json!({ "get": { "summary": "Discover local skill folders in ~/.agents/skills and ~/.claude/skills (operator only)" } }),
        ),
        (
            "/v1/skills/import",
            json!({ "post": { "summary": "Import an existing local skill directory into Helmroom's Skills Library (operator only)" } }),
        ),
        (
            "/v1/skills/proposals",
            json!({
                "get": { "summary": "List agent skill proposals (optional ?status=pending|approved|rejected|superseded, or ?id= for one proposal); pending proposals report is_stale, stale_reason and competing_pending_count" },
                "post": { "summary": "Propose a new skill or update to an existing skill for human review" }
            }),
        ),
        (
            "/v1/skills/proposals/{id}/approve",
            json!({ "post": { "summary": "Approve and apply a pending skill proposal to disk (operator only); an update whose skill changed since it was proposed returns 409 unless the body sets force=true" } }),
        ),
        (
            "/v1/skills/proposals/{id}/reject",
            json!({ "post": { "summary": "Reject a pending skill proposal (operator only)" } }),
        ),
        (
            "/v1/skills/{id_or_slug}",
            json!({
                "get": { "summary": "Get skill detail and file listing" },
                "patch": { "summary": "Update skill metadata or global default flag" },
                "delete": { "summary": "Delete a skill and its disk folder" }
            }),
        ),
        (
            "/v1/skills/{id_or_slug}/files",
            json!({ "get": { "summary": "List files in a skill folder" } }),
        ),
        (
            "/v1/skills/{id_or_slug}/files/{path}",
            json!({
                "get": { "summary": "Read a file inside a skill folder" },
                "put": { "summary": "Create or update a file inside a skill folder (supports executable mode)" },
                "delete": { "summary": "Delete a file inside a skill folder" }
            }),
        ),
        (
            "/v1/skills/{id_or_slug}/attach",
            json!({
                "post": { "summary": "Attach a skill to global, project, mission, or worker scope" },
                "delete": { "summary": "Detach a skill from global, project, mission, or worker scope" }
            }),
        ),
    ]
}

async fn list_skills(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ListSkillsQuery>,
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
    let project_id = match query
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ProjectId::parse)
        .transpose()
    {
        Ok(v) => v,
        Err(err) => return err_response(err),
    };
    let mission_id = match query
        .mission_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(MissionId::parse)
        .transpose()
    {
        Ok(v) => v,
        Err(err) => return err_response(err),
    };
    let worker_id = match query
        .worker_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(WorkerId::parse)
        .transpose()
    {
        Ok(v) => v,
        Err(err) => return err_response(err),
    };

    match state.store.list_skills(
        &principal,
        project_id.as_ref(),
        mission_id.as_ref(),
        worker_id.as_ref(),
        query.q.as_deref(),
    ) {
        Ok(skills) => ok_json(ListSkillsResponse {
            skills,
            skills_dir: state.store.skills_dir().display().to_string(),
        }),
        Err(err) => err_response(err),
    }
}

async fn create_skill(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateSkillRequest>,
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
    match state.store.create_skill(&principal, &req) {
        Ok(skill) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(skill)
        }
        Err(err) => err_response(err),
    }
}

async fn discover_skills(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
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
    match state.store.discover_local_skill_dirs(&principal) {
        Ok(skills) => ok_json(DiscoverSkillsResponse { skills }),
        Err(err) => err_response(err),
    }
}

async fn import_skill(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ImportSkillRequest>,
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
    match state.store.import_skill_from_dir(&principal, &req) {
        Ok(skill) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(skill)
        }
        Err(err) => err_response(err),
    }
}

fn maybe_record_agent_skill_pull(
    state: &Arc<AppState>,
    principal: &Principal,
    skill_key: &str,
    source: &str,
) -> bool {
    // why: only Captain and Worker principals count as agent pulls so human operator UI clicks never inflate pull metrics
    if !matches!(principal.actor_type, ActorType::Captain | ActorType::Worker) {
        return false;
    }
    let Some(mid) = principal.mission_scope.as_ref() else {
        return false;
    };
    let run_id = state.store.active_run_id_for_node(
        &principal.workspace_id,
        mid,
        principal.worker_scope.as_ref(),
    );
    match state.store.record_skill_pull(
        &principal.workspace_id,
        skill_key,
        mid,
        principal.worker_scope.as_ref(),
        run_id.as_deref(),
        source,
    ) {
        Ok(true) => {
            state.supervisor.publish_latest_events(principal, 0);
            true
        }
        _ => false,
    }
}

async fn get_skill(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id_or_slug): AxumPath<String>,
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
    match state.store.list_skill_files(&principal, &id_or_slug) {
        Ok((mut skill, files)) => {
            if maybe_record_agent_skill_pull(&state, &principal, skill.id.as_str(), "api")
                && let Ok(refreshed) = state.store.get_skill(&principal, skill.id.as_str())
            {
                skill = refreshed;
            }
            ok_json(SkillDetailResponse { skill, files })
        }
        Err(err) => err_response(err),
    }
}

async fn update_skill(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id_or_slug): AxumPath<String>,
    Json(req): Json<UpdateSkillRequest>,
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
    match state.store.update_skill(&principal, &id_or_slug, &req) {
        Ok(skill) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(skill)
        }
        Err(err) => err_response(err),
    }
}

async fn delete_skill(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id_or_slug): AxumPath<String>,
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
    match state.store.delete_skill(&principal, &id_or_slug) {
        Ok((id, slug)) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(DeleteSkillResponse {
                deleted: true,
                id,
                slug,
            })
        }
        Err(err) => err_response(err),
    }
}

async fn list_skill_files(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id_or_slug): AxumPath<String>,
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
    match state.store.list_skill_files(&principal, &id_or_slug) {
        Ok((skill, files)) => {
            maybe_record_agent_skill_pull(&state, &principal, skill.id.as_str(), "api");
            ok_json(ListSkillFilesResponse {
                skill_id: skill.id,
                slug: skill.slug,
                disk_path: skill.disk_path,
                files,
            })
        }
        Err(err) => err_response(err),
    }
}

async fn read_skill_file(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath((id_or_slug, rel_path)): AxumPath<(String, String)>,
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
    match state
        .store
        .read_skill_file(&principal, &id_or_slug, &rel_path)
    {
        Ok(file) => {
            maybe_record_agent_skill_pull(&state, &principal, file.skill_id.as_str(), "api");
            ok_json(file)
        }
        Err(err) => err_response(err),
    }
}

async fn write_skill_file(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath((id_or_slug, rel_path)): AxumPath<(String, String)>,
    Json(req): Json<WriteSkillFileRequest>,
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
    match state.store.write_skill_file(
        &principal,
        &id_or_slug,
        &rel_path,
        &req.content,
        req.executable,
    ) {
        Ok((_, file)) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(file)
        }
        Err(err) => err_response(err),
    }
}

async fn delete_skill_file(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath((id_or_slug, rel_path)): AxumPath<(String, String)>,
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
    match state
        .store
        .delete_skill_file(&principal, &id_or_slug, &rel_path)
    {
        Ok(skill) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(DeleteSkillFileResponse {
                deleted: true,
                path: rel_path,
                skill,
            })
        }
        Err(err) => err_response(err),
    }
}

async fn attach_skill(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id_or_slug): AxumPath<String>,
    Json(req): Json<SkillAttachmentRequest>,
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
    match state
        .store
        .attach_skill(&principal, &id_or_slug, req.scope, req.target_id.as_deref())
    {
        Ok((skill, attachment)) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(SkillAttachmentResponse {
                skill,
                attachment: Some(attachment),
                attached: true,
            })
        }
        Err(err) => err_response(err),
    }
}

async fn detach_skill(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id_or_slug): AxumPath<String>,
    Query(query): Query<AttachQuery>,
    body: Bytes,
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

    let req: SkillAttachmentRequest = if !body.is_empty() {
        match serde_json::from_slice(&body) {
            Ok(parsed) => parsed,
            Err(err) => {
                return err_response(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("Invalid detach payload: {err}"),
                    "Send JSON `{ \"scope\": \"global|project|mission|worker\", \"target_id\": \"...\" }`.",
                ));
            }
        }
    } else if let Some(ref raw_scope) = query.scope {
        let scope = match SkillAttachmentScope::parse(raw_scope) {
            Ok(s) => s,
            Err(err) => return err_response(err),
        };
        SkillAttachmentRequest {
            scope,
            target_id: query.target_id,
        }
    } else {
        return err_response(CaptainError::new(
            ErrorCode::InvalidInput,
            "Missing attachment scope for detach.",
            "Pass `{ \"scope\": \"global|project|mission|worker\", \"target_id\": \"...\" }`.",
        ));
    };

    match state
        .store
        .detach_skill(&principal, &id_or_slug, req.scope, req.target_id.as_deref())
    {
        Ok(skill) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(SkillAttachmentResponse {
                skill,
                attachment: None,
                attached: false,
            })
        }
        Err(err) => err_response(err),
    }
}

async fn list_skill_proposals(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ListProposalsQuery>,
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
    let status_filter = match query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(SkillProposalStatus::parse)
        .transpose()
    {
        Ok(s) => s,
        Err(err) => return err_response(err),
    };
    match list_proposals_filtered(&state, &principal, status_filter, query.id.as_deref()) {
        Ok(proposals) => ok_json(ListSkillProposalsResponse { proposals }),
        Err(err) => err_response(err),
    }
}

/// Lists proposals, or the single one named by `id`; that one is left out when it does not match the status filter.
fn list_proposals_filtered(
    state: &Arc<AppState>,
    principal: &Principal,
    status_filter: Option<SkillProposalStatus>,
    id: Option<&str>,
) -> Result<Vec<SkillProposalSummary>, CaptainError> {
    match id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(proposal_id) => {
            let proposal = state.store.get_skill_proposal(principal, proposal_id)?;
            Ok(Some(proposal)
                .filter(|p| status_filter.is_none_or(|status| p.status == status))
                .into_iter()
                .collect())
        }
        None => state.store.list_skill_proposals(principal, status_filter),
    }
}

async fn create_skill_proposal(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateSkillProposalRequest>,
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
    match state.store.create_skill_proposal(&principal, &req) {
        Ok(proposal) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(proposal)
        }
        Err(err) => err_response(err),
    }
}

fn parse_optional_review_req<T: DeserializeOwned + Default>(
    body: &Bytes,
) -> Result<T, CaptainError> {
    if body.is_empty() {
        return Ok(T::default());
    }
    serde_json::from_slice(body).map_err(|err| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid proposal review payload: {err}"),
            "Send `{ \"note\": \"optional review note\" }` or an empty body; approve also accepts `\"force\": true`.",
        )
    })
}

async fn approve_skill_proposal(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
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
    let req: ApproveSkillProposalRequest = match parse_optional_review_req(&body) {
        Ok(r) => r,
        Err(err) => return err_response(err),
    };
    match state
        .store
        .approve_skill_proposal(&principal, &id, req.note.as_deref(), req.force)
    {
        Ok((proposal, skill)) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(ApproveSkillProposalResponse { proposal, skill })
        }
        Err(err) => err_response(err),
    }
}

async fn reject_skill_proposal(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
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
    let req: ReviewSkillProposalRequest = match parse_optional_review_req(&body) {
        Ok(r) => r,
        Err(err) => return err_response(err),
    };
    match state
        .store
        .reject_skill_proposal(&principal, &id, req.note.as_deref())
    {
        Ok(proposal) => {
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(proposal)
        }
        Err(err) => err_response(err),
    }
}

fn mcp_req_skill_key(args: &Value) -> Result<&str, CaptainError> {
    args.get("skill")
        .or_else(|| args.get("id_or_slug"))
        .or_else(|| args.get("slug"))
        .or_else(|| args.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CaptainError::new(
                ErrorCode::InvalidInput,
                "Missing required string argument 'skill' (slug or skill ID).",
                "Provide `skill` (e.g. `rust-qa` or `skl-...`) in MCP tool arguments.",
            )
        })
}

fn mcp_req_proposal_id(args: &Value) -> Result<&str, CaptainError> {
    args.get("proposal_id")
        .or_else(|| args.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CaptainError::new(
                ErrorCode::InvalidInput,
                "Missing required string argument 'proposal_id'.",
                "Provide `proposal_id` (e.g. `sp-1a2b3c4d`) in MCP tool arguments.",
            )
        })
}

fn mcp_req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, CaptainError> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Missing required string argument '{key}'."),
            format!("Provide '{key}' in MCP tool arguments."),
        )
    })
}

fn map_ser_err(err: impl std::fmt::Display) -> CaptainError {
    CaptainError::new(
        ErrorCode::Internal,
        format!("Failed serializing skill tool response: {err}"),
        "Retry the request or inspect `helmroomd doctor`.",
    )
}

pub fn dispatch_skills_mcp_tool(
    state: &Arc<AppState>,
    principal: &Principal,
    name: &str,
    args: &Value,
) -> Option<Result<Value, CaptainError>> {
    match name {
        "skill_list" => Some((|| {
            let project_id = args
                .get("project_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ProjectId::parse)
                .transpose()?;
            let mission_id = args
                .get("mission_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(MissionId::parse)
                .transpose()?;
            let worker_id = args
                .get("worker_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(WorkerId::parse)
                .transpose()?;
            let q = args
                .get("q")
                .or_else(|| args.get("query"))
                .and_then(Value::as_str);
            let skills = state.store.list_skills(
                principal,
                project_id.as_ref(),
                mission_id.as_ref(),
                worker_id.as_ref(),
                q,
            )?;
            serde_json::to_value(ListSkillsResponse {
                skills,
                skills_dir: state.store.skills_dir().display().to_string(),
            })
            .map_err(map_ser_err)
        })()),
        "skill_get" => Some((|| {
            let key = mcp_req_skill_key(args)?;
            let (mut skill, files) = state.store.list_skill_files(principal, key)?;
            if maybe_record_agent_skill_pull(state, principal, skill.id.as_str(), "mcp")
                && let Ok(refreshed) = state.store.get_skill(principal, skill.id.as_str())
            {
                skill = refreshed;
            }
            serde_json::to_value(SkillDetailResponse { skill, files }).map_err(map_ser_err)
        })()),
        "skill_files" => Some((|| {
            let key = mcp_req_skill_key(args)?;
            let (skill, files) = state.store.list_skill_files(principal, key)?;
            maybe_record_agent_skill_pull(state, principal, skill.id.as_str(), "mcp");
            serde_json::to_value(ListSkillFilesResponse {
                skill_id: skill.id,
                slug: skill.slug,
                disk_path: skill.disk_path,
                files,
            })
            .map_err(map_ser_err)
        })()),
        "skill_read_file" => Some((|| {
            let key = mcp_req_skill_key(args)?;
            let path = mcp_req_str(args, "path")?;
            let file = state.store.read_skill_file(principal, key, path)?;
            maybe_record_agent_skill_pull(state, principal, file.skill_id.as_str(), "mcp");
            serde_json::to_value(file).map_err(map_ser_err)
        })()),
        "skill_create" => Some((|| {
            let slug = args.get("slug").and_then(Value::as_str).map(String::from);
            let name_opt = args.get("name").and_then(Value::as_str).map(String::from);
            let description = args
                .get("description")
                .and_then(Value::as_str)
                .map(String::from);
            let skill_md = args
                .get("skill_md")
                .and_then(Value::as_str)
                .map(String::from);
            let default_global = args
                .get("default_global")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let files: Vec<InitialSkillFile> = match args.get("files") {
                Some(raw) => serde_json::from_value(raw.clone()).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!("Invalid `files` array: {err}"),
                        "Pass an array of `{ path, content, executable? }` objects.",
                    )
                })?,
                None => Vec::new(),
            };
            let skill = state.store.create_skill(
                principal,
                &CreateSkillRequest {
                    slug,
                    name: name_opt,
                    description,
                    skill_md,
                    default_global,
                    files,
                },
            )?;
            state.supervisor.publish_latest_events(principal, 0);
            serde_json::to_value(skill).map_err(map_ser_err)
        })()),
        "skill_propose" => Some((|| {
            let kind = match args.get("kind").and_then(Value::as_str) {
                Some(raw) => SkillProposalKind::parse(raw)?,
                None => {
                    if args
                        .get("target_skill_id")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                    {
                        SkillProposalKind::UpdateSkill
                    } else {
                        SkillProposalKind::CreateSkill
                    }
                }
            };
            let target_skill_id = args
                .get("target_skill_id")
                .and_then(Value::as_str)
                .map(String::from);
            let slug = args.get("slug").and_then(Value::as_str).map(String::from);
            let name_opt = args.get("name").and_then(Value::as_str).map(String::from);
            let description = args
                .get("description")
                .and_then(Value::as_str)
                .map(String::from);
            let default_global = args.get("default_global").and_then(Value::as_bool);
            let rationale = args
                .get("rationale")
                .and_then(Value::as_str)
                .map(String::from);
            let mission_id = args
                .get("mission_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(MissionId::parse)
                .transpose()?;
            let worker_id = args
                .get("worker_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(WorkerId::parse)
                .transpose()?;
            let files: Vec<SkillProposalFileChange> = match args.get("files") {
                Some(raw) => serde_json::from_value(raw.clone()).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!("Invalid `files` array: {err}"),
                        "Pass an array of `{ path, content?, executable?, delete? }` objects.",
                    )
                })?,
                None => Vec::new(),
            };
            let proposal = state.store.create_skill_proposal(
                principal,
                &CreateSkillProposalRequest {
                    kind,
                    target_skill_id,
                    slug,
                    name: name_opt,
                    description,
                    default_global,
                    files,
                    rationale,
                    mission_id,
                    worker_id,
                },
            )?;
            state.supervisor.publish_latest_events(principal, 0);
            serde_json::to_value(proposal).map_err(map_ser_err)
        })()),
        "skill_proposals" => Some((|| {
            let status_filter = args
                .get("status")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(SkillProposalStatus::parse)
                .transpose()?;
            let id = args
                .get("proposal_id")
                .or_else(|| args.get("id"))
                .and_then(Value::as_str);
            let proposals = list_proposals_filtered(state, principal, status_filter, id)?;
            serde_json::to_value(ListSkillProposalsResponse { proposals }).map_err(map_ser_err)
        })()),
        "skill_proposal_approve" => Some((|| {
            let proposal_id = mcp_req_proposal_id(args)?;
            let note = args.get("note").and_then(Value::as_str);
            let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
            let (proposal, skill) =
                state
                    .store
                    .approve_skill_proposal(principal, proposal_id, note, force)?;
            state.supervisor.publish_latest_events(principal, 0);
            serde_json::to_value(ApproveSkillProposalResponse { proposal, skill })
                .map_err(map_ser_err)
        })()),
        "skill_proposal_reject" => Some((|| {
            let proposal_id = mcp_req_proposal_id(args)?;
            let note = args.get("note").and_then(Value::as_str);
            let proposal = state
                .store
                .reject_skill_proposal(principal, proposal_id, note)?;
            state.supervisor.publish_latest_events(principal, 0);
            serde_json::to_value(proposal).map_err(map_ser_err)
        })()),
        "skill_write_file" => Some((|| {
            let key = mcp_req_skill_key(args)?;
            let path = mcp_req_str(args, "path")?;
            let content = mcp_req_str(args, "content")?;
            let executable = args.get("executable").and_then(Value::as_bool);
            let (_, file) = state
                .store
                .write_skill_file(principal, key, path, content, executable)?;
            state.supervisor.publish_latest_events(principal, 0);
            serde_json::to_value(file).map_err(map_ser_err)
        })()),
        "skill_attach" => Some((|| {
            let key = mcp_req_skill_key(args)?;
            let scope = SkillAttachmentScope::parse(mcp_req_str(args, "scope")?)?;
            let target_id = args.get("target_id").and_then(Value::as_str);
            let (skill, attachment) = state.store.attach_skill(principal, key, scope, target_id)?;
            state.supervisor.publish_latest_events(principal, 0);
            serde_json::to_value(SkillAttachmentResponse {
                skill,
                attachment: Some(attachment),
                attached: true,
            })
            .map_err(map_ser_err)
        })()),
        "skill_detach" => Some((|| {
            let key = mcp_req_skill_key(args)?;
            let scope = SkillAttachmentScope::parse(mcp_req_str(args, "scope")?)?;
            let target_id = args.get("target_id").and_then(Value::as_str);
            let skill = state.store.detach_skill(principal, key, scope, target_id)?;
            state.supervisor.publish_latest_events(principal, 0);
            serde_json::to_value(SkillAttachmentResponse {
                skill,
                attachment: None,
                attached: false,
            })
            .map_err(map_ser_err)
        })()),
        _ => None,
    }
}

#[must_use]
pub fn skills_mcp_tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "name": "skill_list",
            "description": "List reusable skills in Helmroom's Skills Library (optionally filtered by project_id, mission_id, worker_id, or search query q).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "mission_id": { "type": "string" },
                    "worker_id": { "type": "string" },
                    "q": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "skill_get",
            "description": "Fetch a skill's metadata, disk folder path, attachments, and file listing by slug or ID.",
            "inputSchema": {
                "type": "object",
                "required": ["skill"],
                "properties": {
                    "skill": { "type": "string", "description": "Skill slug or ID (e.g. rust-qa or skl-1a2b3c4d)" }
                }
            }
        }),
        json!({
            "name": "skill_files",
            "description": "List files inside a skill's canonical disk folder (SKILL.md, scripts/*, references/*, assets/*).",
            "inputSchema": {
                "type": "object",
                "required": ["skill"],
                "properties": {
                    "skill": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "skill_read_file",
            "description": "Read a file inside a skill folder (such as SKILL.md or scripts/check.sh).",
            "inputSchema": {
                "type": "object",
                "required": ["skill", "path"],
                "properties": {
                    "skill": { "type": "string" },
                    "path": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "skill_create",
            "description": "Create a new folder-based skill with SKILL.md and optional initial scripts/references (slug is auto-derived from name when omitted).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "slug": { "type": "string" },
                    "name": { "type": "string" },
                    "description": { "type": "string" },
                    "skill_md": { "type": "string" },
                    "default_global": { "type": "boolean" },
                    "files": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["path", "content"],
                            "properties": {
                                "path": { "type": "string" },
                                "content": { "type": "string" },
                                "executable": { "type": "boolean" }
                            }
                        }
                    }
                }
            }
        }),
        json!({
            "name": "skill_propose",
            "description": "Propose a new shared/global skill or update to an existing skill for human operator approval.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["create_skill", "update_skill"] },
                    "target_skill_id": { "type": "string" },
                    "slug": { "type": "string" },
                    "name": { "type": "string" },
                    "description": { "type": "string" },
                    "default_global": { "type": "boolean" },
                    "rationale": { "type": "string" },
                    "mission_id": { "type": "string" },
                    "worker_id": { "type": "string" },
                    "files": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["path"],
                            "properties": {
                                "path": { "type": "string" },
                                "content": { "type": "string" },
                                "executable": { "type": "boolean" },
                                "delete": { "type": "boolean" }
                            }
                        }
                    }
                }
            }
        }),
        json!({
            "name": "skill_proposals",
            "description": "List skill proposals pending or reviewed by a human operator. Pending proposals report is_stale, stale_reason and competing_pending_count.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": ["pending", "approved", "rejected", "superseded"] },
                    "proposal_id": { "type": "string", "description": "Return only this proposal" }
                }
            }
        }),
        json!({
            "name": "skill_proposal_approve",
            "description": "Approve and apply a pending skill proposal (human operator only). An update whose skill changed after the proposal was created fails with E_CONFLICT unless force is true.",
            "inputSchema": {
                "type": "object",
                "required": ["proposal_id"],
                "properties": {
                    "proposal_id": { "type": "string" },
                    "note": { "type": "string" },
                    "force": { "type": "boolean", "description": "Replace the newer changes on disk with this proposal's files" }
                }
            }
        }),
        json!({
            "name": "skill_proposal_reject",
            "description": "Reject a pending skill proposal (human operator only).",
            "inputSchema": {
                "type": "object",
                "required": ["proposal_id"],
                "properties": {
                    "proposal_id": { "type": "string" },
                    "note": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "skill_write_file",
            "description": "Create or update a file inside a skill folder (supports nested paths like scripts/run.sh and executable mode).",
            "inputSchema": {
                "type": "object",
                "required": ["skill", "path", "content"],
                "properties": {
                    "skill": { "type": "string" },
                    "path": { "type": "string" },
                    "content": { "type": "string" },
                    "executable": { "type": "boolean" }
                }
            }
        }),
        json!({
            "name": "skill_attach",
            "description": "Attach a reusable skill to global, project, mission, or worker scope.",
            "inputSchema": {
                "type": "object",
                "required": ["skill", "scope"],
                "properties": {
                    "skill": { "type": "string" },
                    "scope": { "type": "string", "enum": ["global", "project", "mission", "worker"] },
                    "target_id": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "skill_detach",
            "description": "Detach a skill from global, project, mission, or worker scope.",
            "inputSchema": {
                "type": "object",
                "required": ["skill", "scope"],
                "properties": {
                    "skill": { "type": "string" },
                    "scope": { "type": "string", "enum": ["global", "project", "mission", "worker"] },
                    "target_id": { "type": "string" }
                }
            }
        }),
    ]
}
