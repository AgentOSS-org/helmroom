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
    CardId, CardStatus, ChatCard, EnableHillclimbRequest, ListChatCardsResponse, MissionProgress,
    MissionProgressResponse, ModelSelector, PauseMissionProgressRequest, PostChatCardRequest,
    RespondChatCardRequest, RespondChatCardResponse, RoleCandidateModel, RoleRoutingConfig,
    UpdateChatCardRequest, UpdateRoleProfilesRequest, UpsertMissionProgressRequest,
};
use helmroom_core::provider::{
    LiveModelInfo, ProviderPlan, ReasoningEffort, catalog_live_models, default_model_for,
    lookup_model,
};
use helmroom_core::types::{ChatMessage, Mission, MissionId, WorkerId, WorkerRole, WorkspaceId};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::http::{
    AppState, check_proto, err_response, get_workspace, ok_json, on_blocking_pool,
    resolve_request_principal, try_acquire_permit,
};
use crate::supervisor::RuntimeMode;

#[derive(Debug, Default, Deserialize)]
pub struct ListCardsQuery {
    pub worker_id: Option<String>,
    pub status: Option<String>,
}

pub fn progress_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/workspace", get(get_workspace))
        .route(
            "/v1/settings/role-routing",
            get(get_default_role_routing).put(put_default_role_routing),
        )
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
            "/v1/missions/{id}/role-routing",
            get(get_mission_role_routing)
                .put(put_mission_role_routing)
                .delete(delete_mission_role_routing),
        )
        .route(
            "/v1/missions/{id}/hillclimb",
            post(enable_mission_hillclimb),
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
            "/v1/workspace",
            json!({ "get": { "summary": "Read the workspace Crew and Hillclimb defaults (operator only)" } }),
        ),
        (
            "/v1/settings/role-routing",
            json!({
                "get": { "summary": "Read the default Hillclimb specialist models (operator only)" },
                "put": { "summary": "Set the default Hillclimb specialist models (operator only)" }
            }),
        ),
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
                "patch": { "summary": "Configure legacy per-specialist-role provider, model, and reasoning routing overrides" }
            }),
        ),
        (
            "/v1/missions/{id}/role-routing",
            json!({
                "get": { "summary": "Read this Captain's effective Hillclimb routing and its source" },
                "put": { "summary": "Override Hillclimb specialist models for this Captain (operator only)" },
                "delete": { "summary": "Reset this Captain to the workspace Hillclimb defaults (operator only)" }
            }),
        ),
        (
            "/v1/missions/{id}/hillclimb",
            json!({
                "post": { "summary": "Permanently enable one-way Hillclimb mode for a mission (cannot be disabled once enabled)" }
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
    let _ = state.store.append_linked_event(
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
        Some(&msg.id),
    );
    let _ = state.store.append_linked_event(
        &principal.workspace_id,
        Some(mission_id),
        card.room_worker_id.as_ref(),
        principal.actor_type,
        &principal.actor_id,
        "chat.message",
        &msg.body,
        Some(&msg.id),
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
    let _ = state.store.append_linked_event(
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
        Some(&card.message_id),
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
    let _ = state.store.append_linked_event(
        &principal.workspace_id,
        Some(mission_id),
        resp.card.room_worker_id.as_ref(),
        principal.actor_type,
        &principal.actor_id,
        "card.updated",
        &format!("Card '{}' resolved: {chosen}", resp.card.payload.title),
        Some(&resp.card.message_id),
    );
    if let Some(ref reply) = resp.reply_message {
        let _ = state.store.append_linked_event(
            &principal.workspace_id,
            Some(mission_id),
            resp.card.room_worker_id.as_ref(),
            principal.actor_type,
            &principal.actor_id,
            "chat.message",
            &reply.body,
            Some(&reply.id),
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

pub(crate) async fn collect_role_candidate_models(
    state: &Arc<AppState>,
    workspace_id: &WorkspaceId,
) -> Vec<RoleCandidateModel> {
    let mut headroom_by_provider = std::collections::HashMap::new();
    let providers = state.supervisor.probe_providers();
    if let Ok(usage) = state.store.compute_plan_usage(workspace_id, &providers) {
        for p in usage {
            let left = match (p.pooled_five_hour_left_pct, p.pooled_weekly_left_pct) {
                (Some(a), Some(b)) => a.min(b),
                (Some(a), None) => a,
                (None, Some(b)) => b,
                (None, None) => 100u8.saturating_sub(p.utilization_pct).max(50),
            };
            headroom_by_provider.insert(p.plan, left);
        }
    }

    let models: Vec<LiveModelInfo> = if state.supervisor.mode() == RuntimeMode::SimulatedDemo {
        catalog_live_models()
    } else {
        let live_all = match state.model_cache.get_fresh() {
            Some(cached) => cached,
            None => state.model_cache.refresh(&state.store, workspace_id).await,
        };
        let mut connected_models: Vec<LiveModelInfo> = live_all
            .into_iter()
            .filter(|m| {
                state
                    .store
                    .has_connected_account(workspace_id, m.provider)
                    .unwrap_or(false)
            })
            .collect();
        for cat in catalog_live_models() {
            if state
                .store
                .has_connected_account(workspace_id, cat.provider)
                .unwrap_or(false)
                && !connected_models
                    .iter()
                    .any(|m| m.provider == cat.provider && m.id.eq_ignore_ascii_case(&cat.id))
            {
                connected_models.push(cat);
            }
        }
        connected_models
    };

    models
        .into_iter()
        .map(|m| RoleCandidateModel {
            provider: m.provider,
            model: m.id,
            headroom_pct: *headroom_by_provider.get(&m.provider).unwrap_or(&75),
            supported_efforts: m.supported_efforts,
        })
        .collect()
}

/// Single deterministic spawn-profile resolver shared by HTTP (`POST /v1/workers`) and MCP (`worker_spawn`).
/// Resolves operator-owned role routing (Pool, Council, Cheapest, wildcards) ONCE so HTTP/MCP and store never disagree.
/// Returns `(provider, model, reasoning_effort, validate_model)` where `validate_model` is true only
/// when the model came from a caller override or role routing rule (stored workspace defaults are already trusted).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn resolve_spawn_profile(
    state: &Arc<AppState>,
    principal: &Principal,
    mission: &Mission,
    role: WorkerRole,
    parent_worker_id: Option<&WorkerId>,
    req_provider: Option<ProviderPlan>,
    req_model: Option<&str>,
    req_effort: Option<ReasoningEffort>,
) -> Result<(ProviderPlan, String, ReasoningEffort, bool), CaptainError> {
    let defaults = state
        .store
        .get_mission_worker_defaults(&principal.workspace_id, &mission.id)?;
    let allow_override = matches!(
        principal.actor_type,
        ActorType::Operator | ActorType::System
    ) || defaults.allow_agent_override;
    let clean_req_model = req_model.map(str::trim).filter(|s| !s.is_empty());

    // 1. Explicit provider/model choice: permitted when agent overrides are enabled OR when the
    // chosen (provider, model) matches the human's configured specialist role list for this room.
    if req_provider.is_some() || clean_req_model.is_some() {
        let provider = req_provider.unwrap_or(defaults.default_provider);
        let model = match clean_req_model {
            Some(m) => m.to_string(),
            None if provider == defaults.default_provider => defaults.default_model.clone(),
            None => default_model_for(provider).id.to_string(),
        };
        let allowed_by_role_rule = mission.hillclimb_enabled
            && role != WorkerRole::General
            && state
                .store
                .get_mission_role_routing_internal(&principal.workspace_id, &mission.id)
                .ok()
                .is_some_and(|cfg| {
                    cfg.roles.iter().any(|r| {
                        r.role == role
                            && r.allows_model(
                                provider,
                                &model,
                                &cfg.approved_free_models,
                                cfg.allow_any_free_models,
                            )
                    })
                });
        if allow_override || allowed_by_role_rule {
            let spec = lookup_model(provider, &model);
            let effort = req_effort.unwrap_or(spec.default_effort);
            return Ok((provider, model, effort, clean_req_model.is_some()));
        }
    }

    // 2. Operator-owned specialist role routing (Pool / Council / Cheapest / wildcards).
    // Fails closed if a wildcard rule matches zero connected/approved models.
    let available = collect_role_candidate_models(state, &principal.workspace_id).await;
    if let Some(decision) = state.store.resolve_role_routing_for_spawn(
        &principal.workspace_id,
        &mission.id,
        role,
        parent_worker_id,
        &available,
    )? {
        let effort = req_effort
            .filter(|_| allow_override)
            .unwrap_or(decision.reasoning_effort);
        return Ok((decision.provider, decision.model, effort, true));
    }

    // 3. Fall back to project/global Crew Default (with live connected-account fallback)
    let chosen_provider = defaults.default_provider;
    let effective_provider = if state.supervisor.mode() == RuntimeMode::Live
        && !state
            .store
            .has_connected_account(&principal.workspace_id, chosen_provider)
            .unwrap_or(false)
    {
        if state
            .store
            .has_connected_account(&principal.workspace_id, mission.captain_provider)
            .unwrap_or(false)
        {
            mission.captain_provider
        } else {
            ProviderPlan::ALL
                .into_iter()
                .find(|&p| {
                    state
                        .store
                        .has_connected_account(&principal.workspace_id, p)
                        .unwrap_or(false)
                })
                .unwrap_or(chosen_provider)
        }
    } else {
        chosen_provider
    };
    let model = if effective_provider == defaults.default_provider {
        defaults.default_model.clone()
    } else {
        default_model_for(effective_provider).id.to_string()
    };
    let spec = lookup_model(effective_provider, &model);
    let effort = req_effort.filter(|_| allow_override).unwrap_or_else(|| {
        if effective_provider == defaults.default_provider {
            defaults.default_reasoning
        } else {
            spec.default_effort
        }
    });
    Ok((effective_provider, model, effort, false))
}

pub async fn enable_mission_hillclimb(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<EnableHillclimbRequest>>,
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
    if let Some(Json(req)) = body
        && !req.enabled
    {
        return err_response(CaptainError::new(
            ErrorCode::Conflict,
            "Hillclimb mode is one-way and cannot be disabled once enabled.",
            "Create a new Captain room if you want a standard non-Hillclimb room.",
        ));
    }
    match state
        .store
        .enable_mission_hillclimb(&principal, &mission_id)
    {
        Ok(mission) => {
            let summary = format!("Enabled Hillclimb mode for {}", mission.captain_name);
            let _ = state.store.append_event(
                &principal.workspace_id,
                Some(&mission_id),
                None,
                principal.actor_type,
                &principal.actor_id,
                "mission.updated",
                &summary,
            );
            let _ = state.store.record_audit(
                &principal.workspace_id,
                principal.actor_type,
                &principal.actor_id,
                "mission.hillclimb_enable",
                mission_id.as_str(),
                &summary,
            );
            state.supervisor.publish_latest_events(&principal, 0);
            ok_json(mission)
        }
        Err(err) => err_response(err),
    }
}

async fn get_default_role_routing(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    routing_request(state, headers, RoutingRequest::Read(None)).await
}

async fn put_default_role_routing(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<RoleRoutingConfig>,
) -> Response {
    routing_request(state, headers, RoutingRequest::Save(None, req)).await
}

pub async fn get_mission_role_routing(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    routing_request(state, headers, RoutingRequest::Read(Some(id))).await
}

pub async fn put_mission_role_routing(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<RoleRoutingConfig>,
) -> Response {
    routing_request(state, headers, RoutingRequest::Save(Some(id), req)).await
}

async fn delete_mission_role_routing(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    routing_request(state, headers, RoutingRequest::Reset(id)).await
}

enum RoutingRequest {
    Read(Option<String>),
    Save(Option<String>, RoleRoutingConfig),
    Reset(String),
}

async fn routing_request(
    state: Arc<AppState>,
    headers: HeaderMap,
    request: RoutingRequest,
) -> Response {
    let permit = match try_acquire_permit(&state) {
        Ok(p) => p,
        Err(r) => return r,
    };
    on_blocking_pool(async move {
        let _permit = permit;
        handle_routing_request(&state, &headers, request)
            .await
            .unwrap_or_else(err_response)
    })
    .await
}

async fn handle_routing_request(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    request: RoutingRequest,
) -> Result<Response, CaptainError> {
    check_proto(headers)?;
    let mutation = !matches!(request, RoutingRequest::Read(_));
    let principal = resolve_request_principal(state, headers, mutation)?;
    // Check authority before any potentially expensive provider lookup.
    if mutation
        && !matches!(
            principal.actor_type,
            ActorType::Operator | ActorType::System
        )
    {
        return Err(CaptainError::new(
            ErrorCode::Forbidden,
            "Only the human operator may modify specialist role routing.",
            "Ask the operator to adjust Hillclimb specialist models.",
        ));
    }
    let response = match request {
        RoutingRequest::Read(None) => ok_json(
            state
                .store
                .get_default_role_routing_for_principal(&principal)?,
        ),
        RoutingRequest::Read(Some(id)) => ok_json(
            state
                .store
                .get_mission_role_routing(&principal, &MissionId::parse(&id)?)?,
        ),
        RoutingRequest::Save(id, req) => {
            let mission = id.as_deref().map(MissionId::parse).transpose()?;
            let config = req.validate()?;
            for rule in &config.roles {
                for entry in &rule.entries {
                    if let ModelSelector::Exact { provider, model } = &entry.selector {
                        crate::http::validate_provider_model_effort(
                            state,
                            &principal.workspace_id,
                            *provider,
                            Some(model),
                            Some(entry.effort),
                        )
                        .await?;
                    }
                }
            }
            match mission {
                Some(mid) => ok_json(
                    state
                        .store
                        .put_mission_role_routing(&principal, &mid, &config)?,
                ),
                None => ok_json(state.store.put_default_role_routing(&principal, &config)?),
            }
        }
        RoutingRequest::Reset(id) => ok_json(
            state
                .store
                .delete_mission_role_routing(&principal, &MissionId::parse(&id)?)?,
        ),
    };
    if mutation {
        state.supervisor.publish_latest_events(&principal, 0);
    }
    Ok(response)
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

#[cfg(test)]
mod routing_tests {
    use super::*;
    use crate::{AppConfig, Supervisor, build_router};
    use helmroom_core::Scope;
    use helmroom_store::CaptainStore;
    use reqwest::{Client, RequestBuilder};
    use std::net::SocketAddr;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio::sync::watch;

    type Error = Box<dyn std::error::Error>;

    struct Server {
        url: String,
        store: Arc<CaptainStore>,
        op: Principal,
        mission: MissionId,
        token: String,
        _shutdown: watch::Sender<bool>,
        _dir: tempfile::TempDir,
    }

    impl Server {
        async fn start() -> Result<Self, Error> {
            let dir = tempfile::tempdir()?;
            let store = Arc::new(CaptainStore::open(dir.path().join("routing.db"))?);
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let listen = listener.local_addr()?;
            let url = format!("http://{listen}");
            let supervisor = Arc::new(Supervisor::new(
                Arc::clone(&store),
                RuntimeMode::SimulatedDemo,
                url.clone(),
            ));
            let (shutdown, rx) = watch::channel(false);
            let state = Arc::new(AppState::new(
                Arc::clone(&store),
                supervisor,
                AppConfig {
                    listen,
                    data_dir: dir.path().into(),
                    assets_dir: None,
                    secure_cookies: false,
                    allow_unbootstrapped_loopback: true,
                    no_terminal: true,
                },
                rx.clone(),
            )?);
            let op = Principal::operator(WorkspaceId::default_workspace(), "local");
            let mission = store
                .create_mission(&op, "Test", "Measure", "", "main", ProviderPlan::Claude)?
                .id;
            store.enable_mission_hillclimb(&op, &mission)?;
            let (_, token) = store.mint_token(
                &op,
                "test-captain",
                ActorType::Captain,
                &format!("captain:{}", mission.as_str()),
                Some(&mission),
                None,
                Scope::captain_scopes(),
                Some(3600),
            )?;
            let router = build_router(state).into_make_service_with_connect_info::<SocketAddr>();
            tokio::spawn(async move {
                let mut rx = rx;
                let _ = axum::serve(listener, router)
                    .with_graceful_shutdown(async move {
                        let _ = rx.changed().await;
                    })
                    .await;
            });
            Ok(Self {
                url,
                store,
                op,
                mission,
                token,
                _shutdown: shutdown,
                _dir: dir,
            })
        }

        fn global(&self) -> String {
            format!("{}/v1/settings/role-routing", self.url)
        }

        fn room(&self) -> String {
            format!(
                "{}/v1/missions/{}/role-routing",
                self.url,
                self.mission.as_str()
            )
        }

        async fn spawn_reviewer(&self, client: &Client, name: &str) -> Result<Value, Error> {
            response(
                client
                    .post(format!("{}/v1/workers", self.url))
                    .bearer_auth(&self.token)
                    .json(&json!({
                        "mission_id": self.mission, "name": name, "title": "Check results",
                        "role": "reviewer", "prompt": "Review the benchmark"
                    })),
            )
            .await
        }
    }

    async fn response(request: RequestBuilder) -> Result<Value, Error> {
        Ok(request.send().await?.error_for_status()?.json().await?)
    }

    fn config(provider: &str, model: &str) -> Value {
        json!({
            "roles": [{"role": "reviewer", "entries": [{
                "id":"review", "selector":{"kind":"exact","provider":provider,"model":model},
                "effort":"high"
            }]}]
        })
    }

    #[tokio::test]
    async fn routing_openapi_covers_workspace_and_all_settings_and_mission_methods()
    -> Result<(), Error> {
        let server = Server::start().await?;
        let doc = response(Client::new().get(format!("{}/v1/openapi.json", server.url))).await?;
        for (path, methods) in [
            ("/v1/workspace", &["get"][..]),
            ("/v1/settings/role-routing", &["get", "put"][..]),
            (
                "/v1/missions/{id}/role-routing",
                &["get", "put", "delete"][..],
            ),
        ] {
            for method in methods {
                assert!(
                    doc["paths"][path][*method]["summary"].is_string(),
                    "{method} {path}"
                );
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn routing_inherits_overrides_and_resets_for_reads_and_spawns() -> Result<(), Error> {
        let server = Server::start().await?;
        let client = Client::new();
        let initial = response(client.get(server.global())).await?;
        assert_eq!(initial["config"], json!(RoleRoutingConfig::default()));
        assert!(initial["updated_at"].is_null());
        let global = response(
            client
                .put(server.global())
                .json(&config("gemini", "gemini-4-neon")),
        )
        .await?;
        assert_eq!(global["updated_by"], "local");
        assert!(global["updated_at"].is_i64());
        assert_eq!(response(client.get(server.global())).await?, global);
        let snapshot = response(client.get(format!("{}/v1/workspace", server.url))).await?;
        assert_eq!(snapshot["default_role_routing"], global["config"]);
        assert!(snapshot["worker_defaults"].is_object());
        let inherited = response(client.get(server.room()).bearer_auth(&server.token)).await?;
        assert_eq!(inherited["config"], global["config"]);
        assert_eq!(inherited["updated_at"], global["updated_at"]);
        assert_eq!(inherited["source"], "global");
        assert_eq!(inherited["has_override"], false);
        let first = server.spawn_reviewer(&client, "First").await?;
        assert_eq!(first["model"], "gemini-4-neon");
        assert_eq!(first["reasoning_effort"], "high");
        let custom = response(client.put(server.room()).json(&config("codex", "gpt-5.4"))).await?;
        assert_eq!(custom["source"], "captain");
        assert_eq!(custom["has_override"], true);
        assert_eq!(response(client.get(server.room())).await?, custom);
        assert_eq!(
            server.spawn_reviewer(&client, "Second").await?["model"],
            "gpt-5.4"
        );
        assert_eq!(response(client.delete(server.room())).await?, inherited);
        assert_eq!(response(client.get(server.room())).await?, inherited);
        assert_eq!(
            server.spawn_reviewer(&client, "Third").await?["model"],
            "gemini-4-neon"
        );
        Ok(())
    }

    #[tokio::test]
    async fn routing_requires_an_operator_and_rejects_cross_site_writes() -> Result<(), Error> {
        let server = Server::start().await?;
        let client = Client::new();
        let body = json!({"roles":[]});
        for req in [
            client.get(server.global()),
            client.get(format!("{}/v1/workspace", server.url)),
            client.put(server.global()).json(&body),
            client.put(server.room()).json(&body),
            client
                .patch(format!(
                    "{}/v1/missions/{}/progress/role-profiles",
                    server.url,
                    server.mission.as_str()
                ))
                .json(&json!({"role_profiles": []})),
            client.delete(server.room()),
        ] {
            assert_eq!(req.bearer_auth(&server.token).send().await?.status(), 403);
        }
        let ws = &server.op.workspace_id;
        let test_passphrase = format!("pw-{}", uuid::Uuid::new_v4());
        let op = server
            .store
            .create_operator(ws, "owner", &test_passphrase)?;
        let session =
            server
                .store
                .complete_operator_login(ws, "local", &op.handle, Some(&op.id), true)?;
        let cookie = format!("helmroom_session={session}");
        assert_eq!(client.get(server.global()).send().await?.status(), 401);
        for req in [
            client.put(server.global()).json(&body),
            client.delete(server.room()),
        ] {
            assert_eq!(
                req.header("cookie", &cookie)
                    .header("origin", "https://example.invalid")
                    .send()
                    .await?
                    .status(),
                403
            );
        }
        let put = |value: Value| {
            client
                .put(server.global())
                .header("cookie", &cookie)
                .header("origin", &server.url)
                .json(&value)
        };
        assert_eq!(
            put(json!({"roles":[{"role":"general"}]}))
                .send()
                .await?
                .status(),
            400
        );
        assert!(
            put(config("codex", "unknown-test-model"))
                .send()
                .await?
                .status()
                .is_client_error()
        );
        assert_eq!(server.store.get_default_role_routing(ws)?.updated_at, None);
        assert_eq!(put(body).send().await?.status(), 200);
        assert_eq!(
            client
                .delete(server.room())
                .header("cookie", cookie)
                .header("origin", &server.url)
                .send()
                .await?
                .status(),
            200
        );
        Ok(())
    }

    #[tokio::test]
    async fn role_routing_changes_publish_scoped_sse_events_and_audit_entries() -> Result<(), Error>
    {
        let server = Server::start().await?;
        let client = Client::new();
        let mut stream = client
            .get(format!("{}/v1/events", server.url))
            .send()
            .await?
            .error_for_status()?;
        response(
            client
                .put(server.global())
                .json(&config("codex", "gpt-5.4")),
        )
        .await?;
        response(client.put(server.room()).json(&json!({"roles":[]}))).await?;
        response(client.delete(server.room())).await?;
        let mut buffer = Vec::new();
        let mut scopes = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), async {
            while scopes.len() < 3 {
                buffer.extend_from_slice(&stream.chunk().await?.ok_or("event stream ended")?);
                while let Some(end) = buffer.windows(2).position(|w| w == b"\n\n") {
                    let frame: Vec<_> = buffer.drain(..end + 2).collect();
                    let Some((_, data)) = std::str::from_utf8(&frame)?
                        .split_once("event: role_routing.updated\ndata: ")
                    else {
                        continue;
                    };
                    let event: Value = serde_json::from_str(data)?;
                    scopes.push(event.get("mission_id").ok_or("missing mission_id")?.clone());
                }
            }
            Ok::<_, Error>(())
        })
        .await??;
        assert_eq!(
            scopes,
            [Value::Null, json!(server.mission), json!(server.mission)]
        );
        let audit = server.store.list_audit(&server.op, 10)?;
        assert_eq!(audit[0].action, "role_routing.reset");
        assert_eq!(audit[0].target_id, server.mission.as_str());
        assert_eq!(audit[1].action, "role_routing.update");
        assert_eq!(audit[2].action, "role_routing.default.update");
        assert_eq!(audit[2].target_id, server.op.workspace_id.as_str());
        Ok(())
    }
}
