use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use helmroom_core::auth::Principal;
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::pins::{
    CreatePinRequest, DeletePinResponse, ListPinsResponse, PinFilter, PinId, PinItem, PinScope,
    UpdatePinRequest,
};
use helmroom_core::types::{MissionId, ProjectId, WorkerId};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::http::{
    AppState, check_proto, err_response, ok_json, resolve_request_principal, try_acquire_permit,
};

#[derive(Debug, Default, Deserialize)]
pub struct ListPinsQuery {
    pub scope: Option<String>,
    pub project_id: Option<String>,
    pub mission_id: Option<String>,
    pub worker_id: Option<String>,
    pub tag: Option<String>,
    pub q: Option<String>,
    pub visible_to_crewmates: Option<String>,
}

fn opt_non_empty(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

fn parse_visibility_param(raw: Option<&str>) -> Result<Option<bool>, CaptainError> {
    match opt_non_empty(raw) {
        None => Ok(None),
        Some("true" | "1") => Ok(Some(true)),
        Some("false" | "0") => Ok(Some(false)),
        Some(other) => Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid visible_to_crewmates value: '{other}'"),
            "Use visible_to_crewmates=true or visible_to_crewmates=false.",
        )),
    }
}

// why: crewmates can read workspace events, so summaries must not carry Captain-only pin titles
fn pin_event_label(pin: &PinItem) -> String {
    if pin.is_captain_only() {
        format!("Captain-only pin {}", pin.id.as_str())
    } else {
        format!("'{}'", pin.title)
    }
}

fn parse_pin_filter(
    scope: Option<&str>,
    project_id: Option<&str>,
    mission_id: Option<&str>,
    worker_id: Option<&str>,
    tag: Option<&str>,
    q: Option<&str>,
    visible_to_crewmates: Option<bool>,
) -> Result<PinFilter, CaptainError> {
    Ok(PinFilter {
        scope: opt_non_empty(scope).map(PinScope::parse).transpose()?,
        project_id: opt_non_empty(project_id)
            .map(ProjectId::parse)
            .transpose()?,
        mission_id: opt_non_empty(mission_id)
            .map(MissionId::parse)
            .transpose()?,
        worker_id: opt_non_empty(worker_id).map(WorkerId::parse).transpose()?,
        tag: opt_non_empty(tag).map(ToString::to_string),
        q: opt_non_empty(q).map(ToString::to_string),
        visible_to_crewmates,
    })
}

pub fn create_pin_with_audit(
    state: &Arc<AppState>,
    principal: &Principal,
    req: &CreatePinRequest,
) -> Result<PinItem, CaptainError> {
    let pin = state.store.create_pin(principal, req)?;
    state.store.append_event(
        &principal.workspace_id,
        pin.mission_id.as_ref(),
        pin.worker_id.as_ref(),
        principal.actor_type,
        &principal.actor_id,
        "pin.created",
        &format!("Pinned {} ({})", pin_event_label(&pin), pin.scope.as_str()),
    )?;
    state.store.record_audit(
        &principal.workspace_id,
        principal.actor_type,
        &principal.actor_id,
        "pin.create",
        pin.id.as_str(),
        &format!("created {} pin '{}'", pin.scope.as_str(), pin.title),
    )?;
    state.supervisor.publish_latest_events(principal, 0);
    Ok(pin)
}

pub fn update_pin_with_audit(
    state: &Arc<AppState>,
    principal: &Principal,
    pin_id: &PinId,
    req: &UpdatePinRequest,
) -> Result<PinItem, CaptainError> {
    let pin = state.store.update_pin(principal, pin_id, req)?;
    state.store.append_event(
        &principal.workspace_id,
        pin.mission_id.as_ref(),
        pin.worker_id.as_ref(),
        principal.actor_type,
        &principal.actor_id,
        "pin.updated",
        &format!(
            "Updated pin {} ({})",
            pin_event_label(&pin),
            pin.scope.as_str()
        ),
    )?;
    state.store.record_audit(
        &principal.workspace_id,
        principal.actor_type,
        &principal.actor_id,
        "pin.update",
        pin.id.as_str(),
        &format!("updated {} pin '{}'", pin.scope.as_str(), pin.title),
    )?;
    state.supervisor.publish_latest_events(principal, 0);
    Ok(pin)
}

pub fn delete_pin_with_audit(
    state: &Arc<AppState>,
    principal: &Principal,
    pin_id: &PinId,
) -> Result<DeletePinResponse, CaptainError> {
    let deleted = state.store.delete_pin(principal, pin_id)?;
    state.store.append_event(
        &principal.workspace_id,
        deleted.mission_id.as_ref(),
        deleted.worker_id.as_ref(),
        principal.actor_type,
        &principal.actor_id,
        "pin.deleted",
        &format!("Deleted pin {}", pin_event_label(&deleted)),
    )?;
    state.store.record_audit(
        &principal.workspace_id,
        principal.actor_type,
        &principal.actor_id,
        "pin.delete",
        deleted.id.as_str(),
        &format!("deleted {} pin '{}'", deleted.scope.as_str(), deleted.title),
    )?;
    state.supervisor.publish_latest_events(principal, 0);
    Ok(DeletePinResponse {
        deleted: true,
        id: deleted.id,
    })
}

pub async fn list_pins(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ListPinsQuery>,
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
    let visible_to_crewmates = match parse_visibility_param(query.visible_to_crewmates.as_deref()) {
        Ok(v) => v,
        Err(err) => return err_response(err),
    };
    let filter = match parse_pin_filter(
        query.scope.as_deref(),
        query.project_id.as_deref(),
        query.mission_id.as_deref(),
        query.worker_id.as_deref(),
        query.tag.as_deref(),
        query.q.as_deref(),
        visible_to_crewmates,
    ) {
        Ok(f) => f,
        Err(err) => return err_response(err),
    };
    match state.store.list_pins(&principal, &filter) {
        Ok(pins) => ok_json(ListPinsResponse { pins }),
        Err(err) => err_response(err),
    }
}

pub async fn create_pin(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreatePinRequest>,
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
    match create_pin_with_audit(&state, &principal, &req) {
        Ok(pin) => ok_json(pin),
        Err(err) => err_response(err),
    }
}

pub async fn get_pin(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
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
    let pin_id = match PinId::parse(&id) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    match state.store.get_pin(&principal, &pin_id) {
        Ok(pin) => ok_json(pin),
        Err(err) => err_response(err),
    }
}

pub async fn update_pin(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<UpdatePinRequest>,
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
    let pin_id = match PinId::parse(&id) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    match update_pin_with_audit(&state, &principal, &pin_id, &req) {
        Ok(pin) => ok_json(pin),
        Err(err) => err_response(err),
    }
}

pub async fn delete_pin(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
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
    let pin_id = match PinId::parse(&id) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    match delete_pin_with_audit(&state, &principal, &pin_id) {
        Ok(resp) => ok_json(resp),
        Err(err) => err_response(err),
    }
}

fn parse_mcp_tags(args: &Value) -> Result<Option<Vec<String>>, CaptainError> {
    let Some(val) = args.get("tags") else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(arr) = val.as_array() else {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Argument 'tags' must be an array of strings.",
            "Pass tags as a JSON string array such as [\"ops\", \"deploy\"].",
        ));
    };
    let mut tags = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "Every element of 'tags' must be a string.",
                "Pass string tag tokens in 'tags'.",
            ));
        };
        tags.push(s.to_string());
    }
    Ok(Some(tags))
}

fn parse_mcp_visibility(args: &Value) -> Result<Option<bool>, CaptainError> {
    match args.get("visible_to_crewmates") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(v)) => Ok(Some(*v)),
        // why: silently ignoring a mistyped value would publish a pin meant to stay Captain-only
        Some(_) => Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Argument 'visible_to_crewmates' must be a boolean.",
            "Pass true for Captain and crewmates, or false for Captain only.",
        )),
    }
}

fn req_pin_id(args: &Value) -> Result<PinId, CaptainError> {
    let raw = args
        .get("pin_id")
        .or_else(|| args.get("id"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CaptainError::new(
                ErrorCode::InvalidInput,
                "Missing required string argument 'pin_id'.",
                "Provide 'pin_id' in MCP tool arguments.",
            )
        })?;
    PinId::parse(raw)
}

fn map_ser_err(err: impl std::fmt::Display) -> CaptainError {
    CaptainError::new(
        ErrorCode::Internal,
        format!("Failed serializing pin tool response: {err}"),
        "Retry the request or inspect `helmroomd doctor`.",
    )
}

pub fn dispatch_pin_mcp_tool(
    state: &Arc<AppState>,
    principal: &Principal,
    name: &str,
    args: &Value,
) -> Option<Result<Value, CaptainError>> {
    match name {
        "pin_list" => Some((|| {
            let filter = parse_pin_filter(
                args.get("scope").and_then(Value::as_str),
                args.get("project_id").and_then(Value::as_str),
                args.get("mission_id").and_then(Value::as_str),
                args.get("worker_id").and_then(Value::as_str),
                args.get("tag").and_then(Value::as_str),
                args.get("q").and_then(Value::as_str),
                parse_mcp_visibility(args)?,
            )?;
            let pins = state.store.list_pins(principal, &filter)?;
            serde_json::to_value(ListPinsResponse { pins }).map_err(map_ser_err)
        })()),
        "pin_create" => Some((|| {
            let title = args
                .get("title")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Missing required string argument 'title'.",
                        "Provide 'title' in MCP tool arguments.",
                    )
                })?
                .to_string();
            let scope = match opt_non_empty(args.get("scope").and_then(Value::as_str)) {
                Some(raw) => PinScope::parse(raw)?,
                None => PinScope::Global,
            };
            let project_id = opt_non_empty(args.get("project_id").and_then(Value::as_str))
                .map(ProjectId::parse)
                .transpose()?;
            let mission_id = opt_non_empty(args.get("mission_id").and_then(Value::as_str))
                .map(MissionId::parse)
                .transpose()?;
            let worker_id = opt_non_empty(args.get("worker_id").and_then(Value::as_str))
                .map(WorkerId::parse)
                .transpose()?;
            let source_message_id =
                opt_non_empty(args.get("source_message_id").and_then(Value::as_str))
                    .map(ToString::to_string);
            let body = args
                .get("body")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let tags = parse_mcp_tags(args)?.unwrap_or_default();
            let include_in_agent_context = args
                .get("include_in_agent_context")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let visible_to_crewmates = parse_mcp_visibility(args)?.unwrap_or(true);

            let req = CreatePinRequest {
                scope,
                project_id,
                mission_id,
                worker_id,
                source_message_id,
                title,
                body,
                tags,
                include_in_agent_context,
                visible_to_crewmates,
            };
            let pin = create_pin_with_audit(state, principal, &req)?;
            serde_json::to_value(pin).map_err(map_ser_err)
        })()),
        "pin_update" => Some((|| {
            let pin_id = req_pin_id(args)?;
            let scope = opt_non_empty(args.get("scope").and_then(Value::as_str))
                .map(PinScope::parse)
                .transpose()?;
            let project_id = opt_non_empty(args.get("project_id").and_then(Value::as_str))
                .map(ProjectId::parse)
                .transpose()?;
            let mission_id = opt_non_empty(args.get("mission_id").and_then(Value::as_str))
                .map(MissionId::parse)
                .transpose()?;
            let worker_id = opt_non_empty(args.get("worker_id").and_then(Value::as_str))
                .map(WorkerId::parse)
                .transpose()?;
            let req = UpdatePinRequest {
                title: args
                    .get("title")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                body: args
                    .get("body")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                scope,
                project_id,
                mission_id,
                worker_id,
                tags: parse_mcp_tags(args)?,
                include_in_agent_context: args
                    .get("include_in_agent_context")
                    .and_then(Value::as_bool),
                visible_to_crewmates: parse_mcp_visibility(args)?,
            };
            let pin = update_pin_with_audit(state, principal, &pin_id, &req)?;
            serde_json::to_value(pin).map_err(map_ser_err)
        })()),
        "pin_delete" => Some((|| {
            let pin_id = req_pin_id(args)?;
            let resp = delete_pin_with_audit(state, principal, &pin_id)?;
            serde_json::to_value(resp).map_err(map_ser_err)
        })()),
        _ => None,
    }
}

#[must_use]
pub fn pin_mcp_tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "name": "pin_list",
            "description": "List persistent Helmroom Pins visible to the caller, filtered by scope, project, mission, worker, tag, crewmate visibility, or substring query.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string", "enum": ["global", "project", "mission", "worker"] },
                    "project_id": { "type": "string" },
                    "mission_id": { "type": "string" },
                    "worker_id": { "type": "string" },
                    "tag": { "type": "string" },
                    "q": { "type": "string" },
                    "visible_to_crewmates": { "type": "boolean", "description": "Return only pins with this crewmate visibility." }
                }
            }
        }),
        json!({
            "name": "pin_create",
            "description": "Create a persistent pin (standalone note/snippet or pinned from source_message_id). Scoped agent tokens may only create mission or worker pins within their own scope.",
            "inputSchema": {
                "type": "object",
                "required": ["title"],
                "properties": {
                    "title": { "type": "string" },
                    "body": { "type": "string" },
                    "source_message_id": { "type": "string" },
                    "scope": { "type": "string", "enum": ["global", "project", "mission", "worker"] },
                    "project_id": { "type": "string" },
                    "mission_id": { "type": "string" },
                    "worker_id": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "include_in_agent_context": { "type": "boolean" },
                    "visible_to_crewmates": { "type": "boolean", "description": "false keeps the pin Captain-only in reads and prompts; true (default) also shares it with crewmates." }
                }
            }
        }),
        json!({
            "name": "pin_update",
            "description": "Update an existing pin's title, body, scope, tags, crewmate visibility, or agent context sharing setting.",
            "inputSchema": {
                "type": "object",
                "required": ["pin_id"],
                "properties": {
                    "pin_id": { "type": "string" },
                    "title": { "type": "string" },
                    "body": { "type": "string" },
                    "scope": { "type": "string", "enum": ["global", "project", "mission", "worker"] },
                    "project_id": { "type": "string" },
                    "mission_id": { "type": "string" },
                    "worker_id": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "include_in_agent_context": { "type": "boolean" },
                    "visible_to_crewmates": { "type": "boolean", "description": "false keeps the pin Captain-only in reads and prompts; true also shares it with crewmates." }
                }
            }
        }),
        json!({
            "name": "pin_delete",
            "description": "Permanently delete a pin within the caller's authorized scope.",
            "inputSchema": {
                "type": "object",
                "required": ["pin_id"],
                "properties": {
                    "pin_id": { "type": "string" }
                }
            }
        }),
    ]
}
