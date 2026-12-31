use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, patch, post};
use helmroom_core::auth::{ActorType, Principal};
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::progress::{
    CardId, CardStatus, ChatCard, ListChatCardsResponse, MissionProgress, MissionProgressResponse,
    PauseMissionProgressRequest, PostChatCardRequest, RespondChatCardRequest,
    RespondChatCardResponse, UpdateChatCardRequest, UpdateRoleProfilesRequest,
    UpsertMissionProgressRequest,
};
use helmroom_core::types::{ChatMessage, MissionId, WorkerId};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::http::{
    AppState, check_proto, err_response, ok_json, resolve_request_principal, try_acquire_permit,
};

#[derive(Debug, Default, Deserialize)]
pub struct ListCardsQuery {
    pub worker_id: Option<String>,
    pub status: Option<String>,
}

pub fn progress_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/v1/missions/{id}/progress",
            get(get_mission_progress)
                .put(upsert_mission_progress)
                .delete(clear_mission_progress),
        )
        .route(
            "/v1/missions/{id}/progress/pause",
            post(pause_mission_progress),
        )
        .route(
            "/v1/missions/{id}/progress/role-profiles",
            patch(update_mission_role_profiles),
        )
        .route(
            "/v1/missions/{id}/cards",
            get(list_chat_cards).post(post_chat_card),
        )
        .route("/v1/missions/{id}/cards/{card_id}", patch(update_chat_card))
        .route(
            "/v1/missions/{id}/cards/{card_id}/respond",
            post(respond_chat_card),
        )
}

#[must_use]
pub fn progress_openapi_entries() -> Vec<(&'static str, Value)> {
    vec![
        (
            "/v1/missions/{id}/progress",
            json!({
                "get": { "summary": "Read structured mission progress banner and pop-down sheet state" },
                "put": { "summary": "Publish or update structured mission progress and sealed holdout vault rules" },
                "delete": { "summary": "Clear mission progress banner so the room returns to standard chat" }
            }),
        ),
        (
            "/v1/missions/{id}/progress/pause",
            json!({
                "post": { "summary": "Pause or resume agent fleet spawning for this mission" }
            }),
        ),
        (
            "/v1/missions/{id}/progress/role-profiles",
            json!({
                "patch": { "summary": "Configure per-specialist-role provider, model, and reasoning routing overrides for this mission" }
            }),
        ),
        (
            "/v1/missions/{id}/cards",
            json!({
                "get": { "summary": "List interactive chat cards published in a mission" },
                "post": { "summary": "Publish an interactive chat card inline in the room stream" }
            }),
        ),
        (
            "/v1/missions/{id}/cards/{card_id}",
            json!({
                "patch": { "summary": "Update an interactive chat card's status or payload in place" }
            }),
        ),
        (
            "/v1/missions/{id}/cards/{card_id}/respond",
            json!({
                "post": { "summary": "Human-only click response to an interactive card, recording decision and waking the agent" }
            }),
        ),
    ]
}

fn opt_non_empty(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

fn map_ser_err(err: impl std::fmt::Display) -> CaptainError {
    CaptainError::new(
        ErrorCode::Internal,
        format!("Failed serializing progress/card response: {err}"),
        "Retry the request or inspect `helmroomd doctor`.",
    )
}

pub fn upsert_mission_progress_with_audit(
    state: &Arc<AppState>,
    principal: &Principal,
    mission_id: &MissionId,
    req: &UpsertMissionProgressRequest,
) -> Result<MissionProgress, CaptainError> {
    let progress = state
        .store
        .upsert_mission_progress(principal, mission_id, req)?;
    let sealed_count = progress.payload.splits.iter().filter(|s| s.sealed).count();
    let summary = match progress.payload.title.as_deref() {
        Some(title) if sealed_count > 0 => {
            format!("Updated progress '{title}' ({sealed_count} sealed vault(s))")
        }
        Some(title) => format!("Updated progress '{title}'"),
        None => format!(
            "Updated mission progress ({} slots)",
            progress.payload.slots.len()
        ),
    };
    let _ = state.store.append_event(
        &principal.workspace_id,
        Some(mission_id),
        None,
        principal.actor_type,
        &principal.actor_id,
        "progress.updated",
        &summary,
    );
    let _ = state.store.record_audit(
        &principal.workspace_id,
        principal.actor_type,
        &principal.actor_id,
        "progress.upsert",
        mission_id.as_str(),
        &summary,
    );
    state.supervisor.publish_latest_events(principal, 0);
    Ok(progress)
}

pub fn pause_mission_progress_with_audit(
    state: &Arc<AppState>,
    principal: &Principal,
    mission_id: &MissionId,
    paused: bool,
) -> Result<MissionProgress, CaptainError> {
    let progress = state
        .store
        .set_mission_progress_paused(principal, mission_id, paused)?;
    let verb = if paused { "Paused" } else { "Resumed" };
    let summary = format!("{verb} fleet dispatch for mission {}", mission_id.as_str());
    let _ = state.store.append_event(
        &principal.workspace_id,
        Some(mission_id),
        None,
        principal.actor_type,
        &principal.actor_id,
        "progress.updated",
        &summary,
    );
    let _ = state.store.record_audit(
        &principal.workspace_id,
        principal.actor_type,
        &principal.actor_id,
        if paused {
            "progress.pause"
        } else {
            "progress.resume"
        },
        mission_id.as_str(),
        &summary,
    );
    state.supervisor.publish_latest_events(principal, 0);
    Ok(progress)
}

pub fn clear_mission_progress_with_audit(
    state: &Arc<AppState>,
    principal: &Principal,
    mission_id: &MissionId,
) -> Result<bool, CaptainError> {
    let cleared = state.store.clear_mission_progress(principal, mission_id)?;
    if cleared {
        let _ = state.store.append_event(
            &principal.workspace_id,
            Some(mission_id),
            None,
            principal.actor_type,
            &principal.actor_id,
            "progress.cleared",
            "Cleared mission progress banner",
        );
        let _ = state.store.record_audit(
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "progress.clear",
            mission_id.as_str(),
            "cleared mission progress banner",
        );
        state.supervisor.publish_latest_events(principal, 0);
    }
    Ok(cleared)
}

pub fn post_chat_card_with_audit(
    state: &Arc<AppState>,
    principal: &Principal,
    mission_id: &MissionId,
    req: &PostChatCardRequest,
) -> Result<(ChatCard, ChatMessage), CaptainError> {
    let (card, msg) = state.store.post_chat_card(principal, mission_id, req)?;
    let _ = state.store.append_event(
        &principal.workspace_id,
        Some(mission_id),
        card.room_worker_id.as_ref(),
        principal.actor_type,
        &principal.actor_id,
        "card.posted",
        &format!(
            "Posted {} card '{}'",
            card.kind.as_str(),
            card.payload.title
        ),
    );
    let _ = state.store.append_event(
        &principal.workspace_id,
        Some(mission_id),
        card.room_worker_id.as_ref(),
        principal.actor_type,
        &principal.actor_id,
        "chat.message",
        &msg.body,
    );
    let _ = state.store.record_audit(
        &principal.workspace_id,
        principal.actor_type,
        &principal.actor_id,
        "card.post",
        card.id.as_str(),
        &format!(
            "posted {} card '{}'",
            card.kind.as_str(),
            card.payload.title
        ),
    );
    state.supervisor.publish_latest_events(principal, 0);
    Ok((card, msg))
}

pub fn update_chat_card_with_audit(
    state: &Arc<AppState>,
    principal: &Principal,
    mission_id: &MissionId,
    card_id: &CardId,
    req: &UpdateChatCardRequest,
) -> Result<ChatCard, CaptainError> {
    let card = state
        .store
        .update_chat_card(principal, mission_id, card_id, req)?;
    let _ = state.store.append_event(
        &principal.workspace_id,
        Some(mission_id),
        card.room_worker_id.as_ref(),
        principal.actor_type,
        &principal.actor_id,
        "card.updated",
        &format!(
            "Updated card '{}' ({})",
            card.payload.title,
            card.status.as_str()
        ),
    );
    let _ = state.store.record_audit(
        &principal.workspace_id,
        principal.actor_type,
        &principal.actor_id,
        "card.update",
        card.id.as_str(),
        &format!(
            "updated card '{}' -> {}",
            card.payload.title,
            card.status.as_str()
        ),
    );
    state.supervisor.publish_latest_events(principal, 0);
    Ok(card)
}

pub async fn respond_chat_card_with_audit(
    state: &Arc<AppState>,
    principal: &Principal,
    mission_id: &MissionId,
    card_id: &CardId,
    req: &RespondChatCardRequest,
) -> Result<RespondChatCardResponse, CaptainError> {
    let resp = state
        .store
        .respond_chat_card(principal, mission_id, card_id, req)?;
    let chosen = resp
        .card
        .response
        .as_ref()
        .map_or("responded", |r| r.label.as_str());
    let _ = state.store.append_event(
        &principal.workspace_id,
        Some(mission_id),
        resp.card.room_worker_id.as_ref(),
        principal.actor_type,
        &principal.actor_id,
        "card.updated",
        &format!("Card '{}' resolved: {chosen}", resp.card.payload.title),
    );
    if let Some(ref reply) = resp.reply_message {
        let _ = state.store.append_event(
            &principal.workspace_id,
            Some(mission_id),
            resp.card.room_worker_id.as_ref(),
            principal.actor_type,
            &principal.actor_id,
            "chat.message",
            &reply.body,
        );
    }
    let _ = state.store.record_audit(
        &principal.workspace_id,
        principal.actor_type,
        &principal.actor_id,
        "card.respond",
        resp.card.id.as_str(),
        &format!("responded to card '{}': {chosen}", resp.card.payload.title),
    );
    state.supervisor.publish_latest_events(principal, 0);

    // Best-effort wake of the Captain or crewmate when the human operator responds
    // so the agent immediately acts on the decision without failing offline/demo cards.
    if principal.actor_type == ActorType::Operator
        && let Some(ref reply) = resp.reply_message
        && let Ok(mission) = state.store.get_mission(principal, mission_id)
    {
        let worker = resp
            .card
            .room_worker_id
            .as_ref()
            .and_then(|wid| state.store.get_worker(principal, wid).ok());
        let target_provider = worker
            .as_ref()
            .map_or(mission.captain_provider, |w| w.provider);
        if state
            .supervisor
            .preflight_live_chat(&principal.workspace_id, target_provider)
            .is_ok()
        {
            let _ = state
                .supervisor
                .reply_to_human_chat(principal, &mission, worker.as_ref(), &reply.body, &[])
                .await;
        }
    }

    Ok(resp)
}

pub async fn get_mission_progress(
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
    let mission_id = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    match state.store.get_mission_progress(&principal, &mission_id) {
        Ok(progress) => ok_json(MissionProgressResponse { progress }),
        Err(err) => err_response(err),
    }
}

pub async fn upsert_mission_progress(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<UpsertMissionProgressRequest>,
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
    let mission_id = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    match upsert_mission_progress_with_audit(&state, &principal, &mission_id, &req) {
        Ok(progress) => ok_json(progress),
        Err(err) => err_response(err),
    }
}

pub async fn clear_mission_progress(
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
    let mission_id = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    match clear_mission_progress_with_audit(&state, &principal, &mission_id) {
        Ok(cleared) => ok_json(json!({ "cleared": cleared, "mission_id": mission_id })),
        Err(err) => err_response(err),
    }
}

pub async fn pause_mission_progress(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<PauseMissionProgressRequest>,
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
    let mission_id = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    match pause_mission_progress_with_audit(&state, &principal, &mission_id, req.paused) {
        Ok(progress) => ok_json(progress),
        Err(err) => err_response(err),
    }
}

pub async fn update_mission_role_profiles(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<UpdateRoleProfilesRequest>,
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
    let mission_id = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    for rp in &req.role_profiles {
        if let Err(err) = crate::http::validate_provider_model_effort(
            &state,
            &principal.workspace_id,
            rp.provider,
            Some(rp.model.as_str()),
            Some(rp.reasoning_effort),
        )
        .await
        {
            return err_response(err);
        }
    }
    match state
        .store
        .update_mission_role_profiles(&principal, &mission_id, &req)
    {
        Ok(progress) => {
            let _ = state.store.append_event(
                &principal.workspace_id,
                Some(&mission_id),
                None,
                principal.actor_type,
                &principal.actor_id,
                "progress.updated",
                &format!(
                    "Updated specialist role routing ({} override(s))",
                    progress.payload.role_profiles.len()
                ),
            );
            let _ = state.store.record_audit(
                &principal.workspace_id,
                principal.actor_type,
                &principal.actor_id,
                "progress.role_profiles",
                mission_id.as_str(),
                &format!(
                    "updated {} role profile override(s)",
                    progress.payload.role_profiles.len()
                ),
            );
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(progress)
        }
        Err(err) => err_response(err),
    }
}

pub async fn list_chat_cards(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<ListCardsQuery>,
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
    let mission_id = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    let worker_id = match opt_non_empty(query.worker_id.as_deref())
        .map(WorkerId::parse)
        .transpose()
    {
        Ok(w) => w,
        Err(err) => return err_response(err),
    };
    let status = match opt_non_empty(query.status.as_deref())
        .map(CardStatus::parse)
        .transpose()
    {
        Ok(s) => s,
        Err(err) => return err_response(err),
    };
    match state
        .store
        .list_chat_cards(&principal, &mission_id, worker_id.as_ref(), status)
    {
        Ok(cards) => ok_json(ListChatCardsResponse { cards }),
        Err(err) => err_response(err),
    }
}

pub async fn post_chat_card(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<PostChatCardRequest>,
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
    let mission_id = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    match post_chat_card_with_audit(&state, &principal, &mission_id, &req) {
        Ok((card, _msg)) => ok_json(card),
        Err(err) => err_response(err),
    }
}

pub async fn update_chat_card(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath((id, card_id_raw)): AxumPath<(String, String)>,
    Json(req): Json<UpdateChatCardRequest>,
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
    let mission_id = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    let card_id = match CardId::parse(&card_id_raw) {
        Ok(c) => c,
        Err(err) => return err_response(err),
    };
    match update_chat_card_with_audit(&state, &principal, &mission_id, &card_id, &req) {
        Ok(card) => ok_json(card),
        Err(err) => err_response(err),
    }
}

pub async fn respond_chat_card(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath((id, card_id_raw)): AxumPath<(String, String)>,
    Json(req): Json<RespondChatCardRequest>,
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
    let mission_id = match MissionId::parse(&id) {
        Ok(m) => m,
        Err(err) => return err_response(err),
    };
    let card_id = match CardId::parse(&card_id_raw) {
        Ok(c) => c,
        Err(err) => return err_response(err),
    };
    match respond_chat_card_with_audit(&state, &principal, &mission_id, &card_id, &req).await {
        Ok(resp) => ok_json(resp),
        Err(err) => err_response(err),
    }
}

fn req_mission_id(args: &Value) -> Result<MissionId, CaptainError> {
    let raw = args
        .get("mission_id")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CaptainError::new(
                ErrorCode::InvalidInput,
                "Missing required string argument 'mission_id'.",
                "Provide 'mission_id' in MCP tool arguments.",
            )
        })?;
    MissionId::parse(raw)
}

fn req_card_id(args: &Value) -> Result<CardId, CaptainError> {
    let raw = args
        .get("card_id")
        .or_else(|| args.get("id"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CaptainError::new(
                ErrorCode::InvalidInput,
                "Missing required string argument 'card_id'.",
                "Provide 'card_id' in MCP tool arguments.",
            )
        })?;
    CardId::parse(raw)
}

fn strip_key(val: &Value, keys: &[&str]) -> Value {
    match val {
        Value::Object(map) => {
            let mut next = map.clone();
            for k in keys {
                next.remove(*k);
            }
            Value::Object(next)
        }
        other => other.clone(),
    }
}

pub async fn dispatch_progress_mcp_tool(
    state: &Arc<AppState>,
    principal: &Principal,
    name: &str,
    args: &Value,
) -> Option<Result<Value, CaptainError>> {
    match name {
        "progress_get" => Some((|| {
            let mission_id = req_mission_id(args)?;
            let progress = state.store.get_mission_progress(principal, &mission_id)?;
            serde_json::to_value(MissionProgressResponse { progress }).map_err(map_ser_err)
        })()),
        "progress_set" => Some((|| {
            let mission_id = req_mission_id(args)?;
            let body_val = args
                .get("progress")
                .cloned()
                .unwrap_or_else(|| strip_key(args, &["mission_id"]));
            let req: UpsertMissionProgressRequest =
                serde_json::from_value(body_val).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!("Invalid progress payload: {err}"),
                        "Pass valid MissionProgress fields (slots, sparkline, chart, ideas, learnings, splits).",
                    )
                })?;
            let progress = upsert_mission_progress_with_audit(state, principal, &mission_id, &req)?;
            serde_json::to_value(progress).map_err(map_ser_err)
        })()),
        "progress_clear" => Some((|| {
            let mission_id = req_mission_id(args)?;
            let cleared = clear_mission_progress_with_audit(state, principal, &mission_id)?;
            Ok(json!({ "cleared": cleared, "mission_id": mission_id }))
        })()),
        "progress_pause" => Some((|| {
            let mission_id = req_mission_id(args)?;
            let paused = args.get("paused").and_then(Value::as_bool).ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Missing required boolean argument 'paused'.",
                    "Pass paused=true to pause or paused=false to resume.",
                )
            })?;
            let progress =
                pause_mission_progress_with_audit(state, principal, &mission_id, paused)?;
            serde_json::to_value(progress).map_err(map_ser_err)
        })()),
        "card_post" => Some((|| {
            let mission_id = req_mission_id(args)?;
            let body_val = args
                .get("card")
                .cloned()
                .unwrap_or_else(|| strip_key(args, &["mission_id"]));
            let req: PostChatCardRequest = serde_json::from_value(body_val).map_err(|err| {
                CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("Invalid chat card payload: {err}"),
                    "Pass kind (decision|notice|media_compare|ab_pick), title, and matching card fields.",
                )
            })?;
            let (card, _msg) = post_chat_card_with_audit(state, principal, &mission_id, &req)?;
            serde_json::to_value(card).map_err(map_ser_err)
        })()),
        "card_list" => Some((|| {
            let mission_id = req_mission_id(args)?;
            let worker_id = opt_non_empty(args.get("worker_id").and_then(Value::as_str))
                .map(WorkerId::parse)
                .transpose()?;
            let status = opt_non_empty(args.get("status").and_then(Value::as_str))
                .map(CardStatus::parse)
                .transpose()?;
            let cards =
                state
                    .store
                    .list_chat_cards(principal, &mission_id, worker_id.as_ref(), status)?;
            serde_json::to_value(ListChatCardsResponse { cards }).map_err(map_ser_err)
        })()),
        "card_update" => Some((|| {
            let mission_id = req_mission_id(args)?;
            let card_id = req_card_id(args)?;
            let body_val = strip_key(args, &["mission_id", "card_id", "id"]);
            let req: UpdateChatCardRequest = serde_json::from_value(body_val).map_err(|err| {
                CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("Invalid card update payload: {err}"),
                    "Pass optional status and/or payload fields.",
                )
            })?;
            let card = update_chat_card_with_audit(state, principal, &mission_id, &card_id, &req)?;
            serde_json::to_value(card).map_err(map_ser_err)
        })()),
        "card_respond" => {
            let res = async {
                let mission_id = req_mission_id(args)?;
                let card_id = req_card_id(args)?;
                let body_val = strip_key(args, &["mission_id", "card_id", "id"]);
                let req: RespondChatCardRequest =
                    serde_json::from_value(body_val).map_err(|err| {
                        CaptainError::new(
                            ErrorCode::InvalidInput,
                            format!("Invalid card response payload: {err}"),
                            "Pass action_id or option_id with optional flagged, note, silent.",
                        )
                    })?;
                let resp =
                    respond_chat_card_with_audit(state, principal, &mission_id, &card_id, &req)
                        .await?;
                serde_json::to_value(resp).map_err(map_ser_err)
            }
            .await;
            Some(res)
        }
        _ => None,
    }
}

#[must_use]
pub fn progress_mcp_tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "name": "progress_get",
            "description": "Read the structured mission progress banner, chart, active ideas, learnings, and sealed holdout split rules.",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id"],
                "properties": {
                    "mission_id": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "progress_set",
            "description": "Publish or update a mission's top progress banner and pop-down sheet (slots, sparkline, chart, ideas, learnings, and sealed holdout vaults enforced against crewmates).",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id"],
                "properties": {
                    "mission_id": { "type": "string" },
                    "title": { "type": "string" },
                    "our_label": { "type": "string" },
                    "sparkline": { "type": "object" },
                    "slots": { "type": "array", "items": { "type": "object" } },
                    "chart": { "type": "object" },
                    "benchmark_groups": { "type": "array", "items": { "type": "object" } },
                    "benchmarks": { "type": "array", "items": { "type": "object" } },
                    "lineage": { "type": "array", "items": { "type": "object" } },
                    "ideas": { "type": "array", "items": { "type": "object" } },
                    "learnings": { "type": "array", "items": { "type": "object" } },
                    "brief": { "type": "object" },
                    "research": { "type": "object" },
                    "role_profiles": { "type": "array", "items": { "type": "object" } },
                    "splits": { "type": "array", "items": { "type": "object" } },
                    "paused": { "type": "boolean" }
                }
            }
        }),
        json!({
            "name": "progress_clear",
            "description": "Remove the mission progress banner so the room returns to standard chat.",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id"],
                "properties": {
                    "mission_id": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "progress_pause",
            "description": "Pause or resume agent fleet spawning for this mission (resuming requires the human operator).",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id", "paused"],
                "properties": {
                    "mission_id": { "type": "string" },
                    "paused": { "type": "boolean" }
                }
            }
        }),
        json!({
            "name": "card_post",
            "description": "Publish an interactive chat card (decision, notice, media_compare, or ab_pick) inline in the room stream.",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id", "kind", "title"],
                "properties": {
                    "mission_id": { "type": "string" },
                    "room_worker_id": { "type": "string" },
                    "kind": { "type": "string", "enum": ["decision", "notice", "media_compare", "ab_pick"] },
                    "tone": { "type": "string", "enum": ["neutral", "ok", "warn", "danger", "accent"] },
                    "compact": { "type": "boolean" },
                    "title": { "type": "string" },
                    "summary": { "type": "string" },
                    "badge_label": { "type": "string" },
                    "comparison": { "type": "object" },
                    "frames": { "type": "array", "items": { "type": "object" } },
                    "options": { "type": "array", "items": { "type": "object" } },
                    "technical_details": { "type": "string" },
                    "actions": { "type": "array", "items": { "type": "object" } }
                }
            }
        }),
        json!({
            "name": "card_list",
            "description": "List interactive chat cards for a mission (optionally filtered by worker_id or status).",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id"],
                "properties": {
                    "mission_id": { "type": "string" },
                    "worker_id": { "type": "string" },
                    "status": { "type": "string", "enum": ["open", "resolved", "dismissed"] }
                }
            }
        }),
        json!({
            "name": "card_update",
            "description": "Update an existing interactive card's status or payload in place.",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id", "card_id"],
                "properties": {
                    "mission_id": { "type": "string" },
                    "card_id": { "type": "string" },
                    "status": { "type": "string", "enum": ["open", "resolved", "dismissed"] },
                    "payload": { "type": "object" }
                }
            }
        }),
        json!({
            "name": "card_respond",
            "description": "Record a human operator's decision on an interactive card (action_id or option_id).",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id", "card_id"],
                "properties": {
                    "mission_id": { "type": "string" },
                    "card_id": { "type": "string" },
                    "action_id": { "type": "string" },
                    "option_id": { "type": "string" },
                    "flagged": { "type": "boolean" },
                    "note": { "type": "string" },
                    "silent": { "type": "boolean" }
                }
            }
        }),
    ]
}
