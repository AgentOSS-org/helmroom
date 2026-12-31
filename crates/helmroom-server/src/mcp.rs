use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use helmroom_core::auth::{ActorType, Principal};
use helmroom_core::clock::{Clock, SystemClock};
use helmroom_core::contract::{
    CreateProjectRequest, LEGACY_PROTOCOL_HEADER, PROTOCOL_HEADER, PROTOCOL_VERSION,
    PlanUsageResponse, WorkerDiffResponse, validate_protocol_header,
};
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::provider::{ProviderPlan, ReasoningEffort};
use helmroom_core::types::{AccountId, InboxId, InboxKind, MissionId, ProjectId, WorkerId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use crate::http::{AppState, resolve_request_principal};
use crate::live_probe::probe_accounts_local;
use crate::supervisor::RuntimeMode;

pub const MCP_SESSION_HEADER: &str = "Mcp-Session-Id";

#[derive(Debug, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: Option<String>,
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize)]
struct JsonRpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
struct JsonRpcError {
    code: i32,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
}

fn derive_session_id(key: &[u8; 32], binding: &str, nonce: &str) -> String {
    let payload = format!("{binding}:{nonce}");
    let mac = blake3::keyed_hash(key, payload.as_bytes()).to_hex();
    format!("{nonce}.{}", &mac[..32])
}

fn verify_session_id(key: &[u8; 32], binding: &str, header_val: &str) -> bool {
    let Some((nonce, tag)) = header_val.split_once('.') else {
        return false;
    };
    if nonce.len() < 12 || nonce.len() > 64 || tag.len() != 32 {
        return false;
    }
    let expected = derive_session_id(key, binding, nonce);
    if expected.len() != header_val.len() {
        return false;
    }
    bool::from(expected.as_bytes().ct_eq(header_val.as_bytes()))
}

fn principal_binding(principal: &Principal) -> String {
    match &principal.token_id {
        Some(tid) => format!("tok:{}:{tid}", principal.workspace_id.as_str()),
        None => format!(
            "op:{}:{}",
            principal.workspace_id.as_str(),
            principal.actor_id
        ),
    }
}

pub async fn handle_mcp(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<JsonRpcRequest>,
) -> impl IntoResponse {
    if let Some(proto_raw) = headers.get(PROTOCOL_HEADER).and_then(|v| v.to_str().ok())
        && let Err(err) = validate_protocol_header(Some(proto_raw))
    {
        return mcp_http_err(err);
    }
    if let Some(legacy_raw) = headers
        .get(LEGACY_PROTOCOL_HEADER)
        .and_then(|v| v.to_str().ok())
        && let Err(err) = validate_protocol_header(Some(legacy_raw))
    {
        return mcp_http_err(err);
    }

    let principal = match resolve_request_principal(&state, &headers, true) {
        Ok(p) => p,
        Err(err) => return mcp_http_err(err),
    };

    let binding = principal_binding(&principal);
    let mut out_headers = HeaderMap::new();
    out_headers.insert(PROTOCOL_HEADER, HeaderValue::from(PROTOCOL_VERSION));

    if req.method == "initialize" {
        let nonce = match helmroom_store::random_hex(12) {
            Ok(n) => n,
            Err(err) => return mcp_http_err(err),
        };
        let sid = derive_session_id(&state.mcp_hmac_key, &binding, &nonce);
        if let Ok(hv) = HeaderValue::from_str(&sid) {
            out_headers.insert(MCP_SESSION_HEADER, hv);
        }
        let body = JsonRpcResponse {
            jsonrpc: "2.0",
            id: req.id.unwrap_or(Value::Null),
            result: Some(json!({
                "protocolVersion": "2025-03-26",
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "helmroom",
                    "version": env!("CARGO_PKG_VERSION")
                }
            })),
            error: None,
        };
        return (StatusCode::OK, out_headers, Json(body)).into_response();
    }

    if let Some(session_hdr) = headers
        .get(MCP_SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        && !verify_session_id(&state.mcp_hmac_key, &binding, session_hdr)
    {
        let _ = state.store.record_audit(
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "mcp.session_hijack_blocked",
            "mcp",
            "Mcp-Session-Id MAC mismatch for token binding",
        );
        return mcp_http_err(CaptainError::new(
            ErrorCode::Forbidden,
            "Mcp-Session-Id is bound to a different token or session.",
            "Call MCP `initialize` with your own token to open a bound session.",
        ));
    }

    let id = req.id.unwrap_or(Value::Null);
    match req.method.as_str() {
        "notifications/initialized" | "ping" => {
            let body = JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: Some(json!({})),
                error: None,
            };
            (StatusCode::OK, out_headers, Json(body)).into_response()
        }
        "tools/list" => {
            let body = JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: Some(json!({ "tools": mcp_tool_schemas() })),
                error: None,
            };
            (StatusCode::OK, out_headers, Json(body)).into_response()
        }
        "tools/call" => {
            let name = req
                .params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let args = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            let outcome = dispatch_tool(&state, &principal, name, &args).await;
            let result = match outcome {
                Ok(val) => json!({
                    "isError": false,
                    "content": [{ "type": "text", "text": serde_json::to_string(&val).unwrap_or_default() }],
                    "structuredContent": val
                }),
                Err(err) => {
                    let env = err.envelope();
                    json!({
                        "isError": true,
                        "content": [{ "type": "text", "text": serde_json::to_string(&env).unwrap_or_default() }],
                        "structuredContent": env
                    })
                }
            };
            let body = JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: Some(result),
                error: None,
            };
            (StatusCode::OK, out_headers, Json(body)).into_response()
        }
        other => {
            let body = JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: None,
                error: Some(JsonRpcError {
                    code: -32601,
                    message: format!("Unknown MCP method '{other}'"),
                    data: None,
                }),
            };
            (StatusCode::OK, out_headers, Json(body)).into_response()
        }
    }
}

fn mcp_http_err(err: CaptainError) -> axum::response::Response {
    let status = StatusCode::from_u16(err.code.http_status()).unwrap_or(StatusCode::BAD_REQUEST);
    let mut headers = HeaderMap::new();
    headers.insert(PROTOCOL_HEADER, HeaderValue::from(PROTOCOL_VERSION));
    (status, headers, Json(err.into_envelope())).into_response()
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, CaptainError> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Missing required string argument '{key}'."),
            format!("Provide '{key}' in MCP tool arguments."),
        )
    })
}

async fn dispatch_tool(
    state: &Arc<AppState>,
    principal: &Principal,
    name: &str,
    args: &Value,
) -> Result<Value, CaptainError> {
    let normalized_name = name.strip_prefix("helmroom_").unwrap_or(name);
    match normalized_name {
        "providers_list" => {
            let providers = state.supervisor.probe_providers();
            Ok(json!({ "mode": state.supervisor.mode().as_str(), "providers": providers }))
        }
        "models_list" => {
            let models = state
                .model_cache
                .current(&state.store, &principal.workspace_id)
                .await;
            Ok(json!({ "models": models }))
        }
        "plan_usage" => {
            if state.supervisor.mode() == RuntimeMode::Live {
                let store = Arc::clone(&state.store);
                let ws = principal.workspace_id.clone();
                let _ =
                    tokio::task::spawn_blocking(move || probe_accounts_local(&store, &ws)).await;
            }
            let providers = state.supervisor.probe_providers();
            let plans = state
                .store
                .compute_plan_usage(&principal.workspace_id, &providers)?;
            let worker_defaults = state.store.get_worker_defaults(&principal.workspace_id)?;
            let resp = PlanUsageResponse {
                plans,
                worker_defaults,
            };
            serde_json::to_value(resp).map_err(map_ser_err)
        }
        "project_list" => {
            let projects = state.store.list_projects(principal)?;
            Ok(json!({ "projects": projects }))
        }
        "project_create" => {
            let name = req_str(args, "name")?;
            let description = args
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let workspace_dir = args
                .get("workspace_dir")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let parent_project_id = args
                .get("parent_project_id")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(ProjectId::parse)
                .transpose()?;
            let project = state.store.create_project(
                principal,
                &CreateProjectRequest {
                    name: name.to_string(),
                    description,
                    workspace_dir,
                    parent_project_id,
                    sandbox_profile_id: None,
                },
            )?;
            state.supervisor.publish_latest_events(principal, 0);
            serde_json::to_value(project).map_err(map_ser_err)
        }
        "worker_defaults_get" => {
            let defaults = state.store.get_worker_defaults(&principal.workspace_id)?;
            serde_json::to_value(defaults).map_err(map_ser_err)
        }
        "mission_create" => {
            let title = args.get("title").and_then(Value::as_str).unwrap_or("");
            let goal = args.get("goal").and_then(Value::as_str).unwrap_or("");
            let repo_path = args.get("repo_path").and_then(Value::as_str).unwrap_or("");
            let target_branch = args
                .get("target_branch")
                .and_then(Value::as_str)
                .unwrap_or("");
            let captain_name = args.get("captain_name").and_then(Value::as_str);
            let captain_avatar = args.get("captain_avatar").and_then(Value::as_str);
            let project_id = args
                .get("project_id")
                .and_then(Value::as_str)
                .map(ProjectId::parse)
                .transpose()?;
            let account_id = args
                .get("account_id")
                .and_then(Value::as_str)
                .map(AccountId::parse)
                .transpose()?;
            let provider = match args.get("captain_provider").and_then(Value::as_str) {
                Some(raw) => ProviderPlan::parse(raw)?,
                None => ProviderPlan::Claude,
            };
            let captain_model = args.get("captain_model").and_then(Value::as_str);
            let captain_reasoning = args
                .get("captain_reasoning")
                .and_then(Value::as_str)
                .map(ReasoningEffort::parse)
                .transpose()?;
            let mission = state.store.create_mission_full(
                principal,
                project_id.as_ref(),
                account_id.as_ref(),
                captain_name,
                captain_avatar,
                title,
                goal,
                repo_path,
                target_branch,
                provider,
                captain_model,
                captain_reasoning,
            )?;
            state.supervisor.publish_latest_events(principal, 0);
            serde_json::to_value(mission).map_err(map_ser_err)
        }
        "mission_list" => {
            let missions = state.store.list_missions(principal)?;
            Ok(json!({ "missions": missions }))
        }
        "mission_get" => {
            let mid = MissionId::parse(req_str(args, "mission_id")?)?;
            let mission = state.store.get_mission(principal, &mid)?;
            let workers = state.store.list_workers(principal, Some(&mid))?;
            let inbox = state.store.list_inbox(principal, Some(&mid), false)?;
            let messages = state.store.list_mission_messages(principal, &mid)?;
            Ok(json!({
                "mission": mission,
                "workers": workers,
                "inbox": inbox,
                "messages": messages
            }))
        }
        "mission_message" => {
            let to_mid = MissionId::parse(req_str(args, "mission_id")?)?;
            let body = req_str(args, "body")?;
            let from_mid = args
                .get("from_mission_id")
                .and_then(Value::as_str)
                .map(MissionId::parse)
                .transpose()?;
            let corr = args.get("correlation_id").and_then(Value::as_str);
            let hop = args
                .get("hop_depth")
                .and_then(Value::as_u64)
                .and_then(|v| u8::try_from(v).ok())
                .unwrap_or(0);
            let msg = state.store.send_mission_message(
                principal,
                &to_mid,
                from_mid.as_ref(),
                corr,
                hop,
                body,
            )?;
            state.supervisor.wake_captain_for_mission_message(&msg);
            state.supervisor.publish_latest_events(principal, 0);
            serde_json::to_value(msg).map_err(map_ser_err)
        }
        "mission_archive" => {
            let mid = MissionId::parse(req_str(args, "mission_id")?)?;
            let m = state
                .supervisor
                .archive_mission_execution(principal, &mid)
                .await?;
            serde_json::to_value(m).map_err(map_ser_err)
        }
        "update_mission" | "captain_update_mission" | "mission_update" => {
            let mid = MissionId::parse(req_str(args, "mission_id")?)?;
            let project_id = match args.get("project_id") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(Value::String(s)) => Some(Some(ProjectId::parse(s)?)),
                Some(_) => {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Argument 'project_id' must be a project ID string or null.",
                        "Pass a project ID string to move, null to unassign, or omit project_id to leave unchanged.",
                    ));
                }
            };
            let captain_name = match args.get("captain_name") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.as_str()),
                Some(_) => {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Argument 'captain_name' must be a string.",
                        "Pass a non-empty string for captain_name or omit it.",
                    ));
                }
            };
            let captain_avatar = match args.get("captain_avatar") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.as_str()),
                Some(_) => {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Argument 'captain_avatar' must be a string.",
                        "Pass an icon ID or emoji string such as 'emoji:🦀' for captain_avatar, or omit it.",
                    ));
                }
            };
            let project_ref = project_id.as_ref().map(|inner| inner.as_ref());
            let mission = state.store.update_mission(
                principal,
                &mid,
                project_ref,
                captain_name,
                captain_avatar,
            )?;
            state.supervisor.publish_latest_events(principal, 0);
            serde_json::to_value(mission).map_err(map_ser_err)
        }
        "worker_spawn" | "crewmate_spawn" => {
            let mid = MissionId::parse(req_str(args, "mission_id")?)?;
            let title = req_str(args, "title")?;
            let prompt = req_str(args, "prompt")?;
            let provider = args
                .get("provider")
                .and_then(Value::as_str)
                .map(ProviderPlan::parse)
                .transpose()?;
            let model = args.get("model").and_then(Value::as_str);
            let reasoning = args
                .get("reasoning_effort")
                .and_then(Value::as_str)
                .map(ReasoningEffort::parse)
                .transpose()?;
            let parent_worker_id = args
                .get("parent_worker_id")
                .and_then(Value::as_str)
                .map(WorkerId::parse)
                .transpose()?;
            let name = args.get("name").and_then(Value::as_str);
            let avatar = args.get("avatar").and_then(Value::as_str);
            let role = args
                .get("role")
                .and_then(Value::as_str)
                .map(helmroom_core::types::WorkerRole::parse)
                .transpose()?
                .unwrap_or_default();
            let mission = state.store.get_mission(principal, &mid)?;
            let role_override = state
                .store
                .get_role_profile_override(&principal.workspace_id, &mid, role)
                .ok()
                .flatten();
            let eff_provider = provider
                .or_else(|| role_override.as_ref().map(|o| o.provider))
                .unwrap_or(mission.captain_provider);
            let eff_model = model.or_else(|| {
                role_override
                    .as_ref()
                    .filter(|o| o.provider == eff_provider)
                    .map(|o| o.model.as_str())
            });
            let eff_reasoning = reasoning.or_else(|| {
                role_override
                    .as_ref()
                    .filter(|o| o.provider == eff_provider)
                    .map(|o| o.reasoning_effort)
            });
            state
                .supervisor
                .preflight_live_chat(&principal.workspace_id, eff_provider)?;
            crate::http::validate_provider_model_effort(
                state,
                &principal.workspace_id,
                eff_provider,
                eff_model,
                eff_reasoning,
            )
            .await?;
            let account_id = args
                .get("account_id")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(helmroom_core::types::AccountId::parse)
                .transpose()?;
            let worker = state.store.spawn_worker_with_role(
                principal,
                &mid,
                parent_worker_id.as_ref(),
                name,
                avatar,
                title,
                role,
                prompt,
                provider,
                model,
                reasoning,
                account_id.as_ref(),
            )?;
            let started = state
                .supervisor
                .start_worker_execution(principal, &mission, &worker)
                .await?;
            serde_json::to_value(started).map_err(map_ser_err)
        }
        "worker_list" | "crewmate_list" => {
            let mid = args
                .get("mission_id")
                .and_then(Value::as_str)
                .map(MissionId::parse)
                .transpose()?;
            let workers = state.store.list_workers(principal, mid.as_ref())?;
            Ok(json!({ "workers": workers }))
        }
        "worker_diff" | "crewmate_diff" => {
            let wid = WorkerId::parse(req_str(args, "worker_id")?)?;
            let (worker, diff, logs) = state.store.get_worker_diff_and_logs(principal, &wid)?;
            let resp = WorkerDiffResponse {
                worker_id: worker.id,
                branch: worker.branch,
                files_changed: worker.files_changed,
                lines_added: worker.lines_added,
                lines_removed: worker.lines_removed,
                touched_files: worker.touched_files,
                overlap_with: worker.overlap_with,
                diff,
                logs,
            };
            serde_json::to_value(resp).map_err(map_ser_err)
        }
        "worker_steer" | "crewmate_steer" => {
            let wid = WorkerId::parse(req_str(args, "worker_id")?)?;
            let message = req_str(args, "message")?;
            let worker = state.store.get_worker(principal, &wid)?;
            let updated = state
                .supervisor
                .steer_worker_execution(principal, &worker, message)
                .await?;
            serde_json::to_value(updated).map_err(map_ser_err)
        }
        "worker_assign" | "crewmate_assign" | "worker_reassign" | "crewmate_reassign" => {
            let wid = WorkerId::parse(req_str(args, "worker_id")?)?;
            let parent_worker_id = args
                .get("parent_worker_id")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(WorkerId::parse)
                .transpose()?;
            let resp = state
                .supervisor
                .reassign_worker_execution(principal, &wid, parent_worker_id.as_ref())
                .await?;
            serde_json::to_value(resp).map_err(map_ser_err)
        }
        "worker_spindown" | "crewmate_spindown" => {
            let wid = WorkerId::parse(req_str(args, "worker_id")?)?;
            let reason = args.get("reason").and_then(Value::as_str);
            let worker = state.store.get_worker(principal, &wid)?;
            let mission = state.store.get_mission(principal, &worker.mission_id)?;
            let resp = state
                .supervisor
                .spindown_worker_execution(principal, &mission, &worker, reason)
                .await?;
            serde_json::to_value(resp).map_err(map_ser_err)
        }
        "worker_stop" | "crewmate_stop" | "crewmate_kill" | "worker_kill" => {
            let wid = WorkerId::parse(req_str(args, "worker_id")?)?;
            let worker = state.store.get_worker(principal, &wid)?;
            let mission = state.store.get_mission(principal, &worker.mission_id)?;
            let stopped = state
                .supervisor
                .stop_worker_execution(principal, &mission, &worker)
                .await?;
            serde_json::to_value(stopped).map_err(map_ser_err)
        }
        "worker_destroy" | "crewmate_destroy" => {
            let wid = WorkerId::parse(req_str(args, "worker_id")?)?;
            let worker = state.store.get_worker(principal, &wid)?;
            let resp = state
                .supervisor
                .destroy_worker_execution(principal, &worker)
                .await?;
            serde_json::to_value(resp).map_err(map_ser_err)
        }
        "worker_merge" | "crewmate_merge" => {
            let wid = WorkerId::parse(req_str(args, "worker_id")?)?;
            let worker = state.store.get_worker(principal, &wid)?;
            let mission = state.store.get_mission(principal, &worker.mission_id)?;
            let merged = state
                .supervisor
                .merge_worker_execution(principal, &mission, &worker)
                .await?;
            serde_json::to_value(merged).map_err(map_ser_err)
        }
        "inbox_list" => {
            let mid = args
                .get("mission_id")
                .and_then(Value::as_str)
                .map(MissionId::parse)
                .transpose()?;
            let only_open = args
                .get("only_open")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let items = state.store.list_inbox(principal, mid.as_ref(), only_open)?;
            Ok(json!({ "items": items }))
        }
        "inbox_ask" => {
            let mid = MissionId::parse(req_str(args, "mission_id")?)?;
            let wid = args
                .get("worker_id")
                .and_then(Value::as_str)
                .map(WorkerId::parse)
                .transpose()?;
            let kind = match args.get("kind").and_then(Value::as_str) {
                Some(k) => InboxKind::parse(k)?,
                None => InboxKind::Question,
            };
            let question = req_str(args, "question")?;
            let item = state
                .store
                .ask_inbox(principal, &mid, wid.as_ref(), kind, question)?;
            state.supervisor.publish_latest_events(principal, 0);
            serde_json::to_value(item).map_err(map_ser_err)
        }
        "inbox_reply" => {
            let iid = InboxId::parse(req_str(args, "inbox_id")?)?;
            let reply = req_str(args, "reply")?;
            let (item, resumed) = state.store.reply_inbox(principal, &iid, reply)?;
            state.supervisor.publish_latest_events(principal, 0);
            Ok(json!({ "item": item, "resumed_worker": resumed }))
        }
        "chat_list" => {
            let mid = MissionId::parse(req_str(args, "mission_id")?)?;
            let wid = args
                .get("worker_id")
                .and_then(Value::as_str)
                .map(WorkerId::parse)
                .transpose()?;
            let messages = state
                .store
                .list_chat_messages(principal, &mid, wid.as_ref())?;
            Ok(json!({ "messages": messages }))
        }
        "chat_send" => {
            let mid = MissionId::parse(req_str(args, "mission_id")?)?;
            let target_wid = args
                .get("target_worker_id")
                .and_then(Value::as_str)
                .map(WorkerId::parse)
                .transpose()?;
            let from_wid = args
                .get("from_worker_id")
                .and_then(Value::as_str)
                .map(WorkerId::parse)
                .transpose()?;
            let from_mid = args
                .get("from_mission_id")
                .and_then(Value::as_str)
                .map(MissionId::parse)
                .transpose()?;
            let body = args.get("body").and_then(Value::as_str).unwrap_or("");
            let attachments = match args.get("attachments") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(items)) => {
                    let mut out = Vec::with_capacity(items.len());
                    for item in items {
                        let Some(path) = item.as_str() else {
                            return Err(CaptainError::new(
                                ErrorCode::InvalidInput,
                                "Each entry in 'attachments' must be a string path.",
                                "Pass workspace-relative attachment paths such as `attachments/...`.",
                            ));
                        };
                        out.push(path.to_string());
                    }
                    out
                }
                Some(_) => {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        "'attachments' must be an array of workspace-relative file paths.",
                        "Pass an array of strings such as `[\"attachments/...\"]`.",
                    ));
                }
            };
            let msg = state.store.send_chat_message_with_attachments(
                principal,
                &mid,
                target_wid.as_ref(),
                from_wid.as_ref(),
                from_mid.as_ref(),
                body,
                &attachments,
            )?;
            if let Some(ref twid) = target_wid
                && principal.actor_type == ActorType::Captain
                && msg.from_worker_id.is_none()
                && msg.relation == helmroom_core::types::ChatRelation::ParentChild
            {
                state.supervisor.evict_queued_crew_report(
                    &principal.workspace_id,
                    &mid,
                    twid,
                    SystemClock.now(),
                );
            } else if target_wid.is_none()
                && msg.relation == helmroom_core::types::ChatRelation::PeerCaptain
            {
                let delivered_body =
                    crate::supervisor::format_chat_prompt_with_attachments(body, &msg.attachments);
                state.supervisor.wake_captain_for_peer_chat(
                    &principal.workspace_id,
                    &mid,
                    msg.from_mission_id.as_ref(),
                    &msg.sender_name,
                    &msg.id,
                    &delivered_body,
                );
            }
            state.supervisor.publish_latest_events(principal, 0);
            serde_json::to_value(msg).map_err(map_ser_err)
        }
        "workspace_list" => {
            let mid = MissionId::parse(req_str(args, "mission_id")?)?;
            let files = state.store.list_shared_files(principal, &mid)?;
            Ok(json!({ "mission_id": mid, "files": files }))
        }
        "workspace_read" => {
            let mid = MissionId::parse(req_str(args, "mission_id")?)?;
            let path = req_str(args, "path")?;
            let file = state.store.read_shared_file(principal, &mid, path)?;
            serde_json::to_value(file).map_err(map_ser_err)
        }
        "workspace_write" => {
            let mid = MissionId::parse(req_str(args, "mission_id")?)?;
            let path = req_str(args, "path")?;
            let content = req_str(args, "content")?;
            let file = state
                .store
                .write_shared_file(principal, &mid, path, content)?;
            state.supervisor.publish_latest_events(principal, 0);
            serde_json::to_value(file).map_err(map_ser_err)
        }
        "send_feedback" => Err(CaptainError::feedback_disabled()),
        other => {
            if let Some(res) = crate::pins_api::dispatch_pin_mcp_tool(state, principal, other, args)
            {
                return res;
            }
            if let Some(res) =
                crate::scheduler::dispatch_schedule_mcp_tool(state, principal, other, args).await
            {
                return res;
            }
            if let Some(res) =
                crate::skills_api::dispatch_skills_mcp_tool(state, principal, other, args)
            {
                return res;
            }
            if let Some(res) =
                crate::sandbox_api::dispatch_sandbox_mcp_tool(state, principal, other, args)
            {
                return res;
            }
            if let Some(res) =
                crate::progress_api::dispatch_progress_mcp_tool(state, principal, other, args).await
            {
                return res;
            }
            Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Unknown MCP tool '{other}'."),
                "Call `tools/list` to inspect available Helmroom MCP tools.",
            ))
        }
    }
}

fn map_ser_err(err: impl std::fmt::Display) -> CaptainError {
    CaptainError::new(
        ErrorCode::Internal,
        format!("Failed serializing tool response: {err}"),
        "Retry the request or inspect `helmroomd doctor`.",
    )
}

#[must_use]
pub fn mcp_tool_schemas() -> Vec<Value> {
    let mut tools = vec![
        json!({
            "name": "providers_list",
            "description": "List the 7 supported user-plan providers (claude, codex, gemini, grok, opencode, opencode-go, openrouter) and their local harness readiness.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "models_list",
            "description": "List discovered local and catalog models with context windows and supported reasoning effort levels.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "plan_usage",
            "description": "Read pooled multi-account headroom, cache hit rates, token volume, and workspace worker defaults across all 7 provider plans. Readable by Captains and Workers at any depth.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "project_list",
            "description": "List workspace projects that group Captains.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "project_create",
            "description": "Create a new project to group Captains.",
            "inputSchema": {
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string" },
                    "description": { "type": "string" },
                    "workspace_dir": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "worker_defaults_get",
            "description": "Read the workspace default crewmate provider, model, reasoning effort, and whether Captains and Crewmates may choose custom profiles when spawning.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "mission_create",
            "description": "Create a new Captain with a name (and optional project, avatar, provider, model, and reasoning effort).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "captain_name": { "type": "string" },
                    "captain_avatar": { "type": "string" },
                    "project_id": { "type": "string" },
                    "account_id": { "type": "string" },
                    "title": { "type": "string" },
                    "goal": { "type": "string" },
                    "repo_path": { "type": "string" },
                    "target_branch": { "type": "string" },
                    "captain_provider": { "type": "string", "enum": ["claude", "codex", "gemini", "grok", "opencode", "opencode-go", "openrouter"] },
                    "captain_model": { "type": "string" },
                    "captain_reasoning": { "type": "string", "enum": ["off", "low", "medium", "high", "max"] }
                }
            }
        }),
        json!({
            "name": "mission_list",
            "description": "List active and archived Captain missions in the current workspace.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "mission_get",
            "description": "Fetch a mission with its crewmates, inbox items, and Captain message history.",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id"],
                "properties": { "mission_id": { "type": "string" } }
            }
        }),
        json!({
            "name": "mission_message",
            "description": "Send a directive or cross-Captain coordination message to an active mission (supports Human -> Captain, External Agent -> Captain, and Captain <-> Captain with anti-loop hop fences).",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id", "body"],
                "properties": {
                    "mission_id": { "type": "string" },
                    "body": { "type": "string" },
                    "from_mission_id": { "type": "string" },
                    "correlation_id": { "type": "string" },
                    "hop_depth": { "type": "integer", "minimum": 0, "maximum": 3 }
                }
            }
        }),
        json!({
            "name": "mission_archive",
            "description": "Archive a completed mission.",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id"],
                "properties": { "mission_id": { "type": "string" } }
            }
        }),
        json!({
            "name": "helmroom_update_mission",
            "description": "Update a Captain's project assignment (string project_id to move, null to unassign, or omit to keep unchanged), display name, or avatar icon (aliases: captain_update_mission, mission_update).",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id"],
                "properties": {
                    "mission_id": { "type": "string" },
                    "project_id": { "type": ["string", "null"] },
                    "captain_name": { "type": "string" },
                    "captain_avatar": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "worker_spawn",
            "description": "Spawn a crewmate under a Captain or recursively under a parent crewmate (alias: crewmate_spawn). Omit provider/model/reasoning_effort to use the workspace default crewmate profile, or choose custom values when autonomous selection is enabled.",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id", "title", "prompt"],
                "properties": {
                    "mission_id": { "type": "string" },
                    "parent_worker_id": { "type": "string" },
                    "name": { "type": "string" },
                    "avatar": { "type": "string" },
                    "title": { "type": "string" },
                    "role": { "type": "string", "enum": ["general", "scout", "researcher", "implementer", "reviewer", "evaluator"] },
                    "prompt": { "type": "string" },
                    "provider": { "type": "string", "enum": ["claude", "codex", "gemini", "grok", "opencode", "opencode-go", "openrouter"] },
                    "model": { "type": "string" },
                    "reasoning_effort": { "type": "string", "enum": ["off", "low", "medium", "high", "max"] }
                }
            }
        }),
        json!({
            "name": "worker_list",
            "description": "List crewmates, their states, diff stats, and file overlap warnings (alias: crewmate_list).",
            "inputSchema": {
                "type": "object",
                "properties": { "mission_id": { "type": "string" } }
            }
        }),
        json!({
            "name": "worker_diff",
            "description": "Read a crewmate's unified diff, touched files, overlaps, and structured log tail (alias: crewmate_diff).",
            "inputSchema": {
                "type": "object",
                "required": ["worker_id"],
                "properties": { "worker_id": { "type": "string" } }
            }
        }),
        json!({
            "name": "worker_steer",
            "description": "Resume a crewmate's persisted harness session with follow-up instructions (alias: crewmate_steer).",
            "inputSchema": {
                "type": "object",
                "required": ["worker_id", "message"],
                "properties": {
                    "worker_id": { "type": "string" },
                    "message": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "crewmate_assign",
            "description": "Assign or move an existing crewmate (and its subtree) under a different parent crewmate or directly under the Captain (omit parent_worker_id to place directly under Captain; aliases: worker_assign, crewmate_reassign).",
            "inputSchema": {
                "type": "object",
                "required": ["worker_id"],
                "properties": {
                    "worker_id": { "type": "string" },
                    "parent_worker_id": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "crewmate_spindown",
            "description": "Friendly waterfall spin-down: pings the crewmate and any nested descendants for handoff notes before stopping the subtree (alias: worker_spindown).",
            "inputSchema": {
                "type": "object",
                "required": ["worker_id"],
                "properties": {
                    "worker_id": { "type": "string" },
                    "reason": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "worker_stop",
            "description": "Hard-kill a crewmate and all nested descendants immediately in their tracks (aliases: crewmate_stop, crewmate_kill).",
            "inputSchema": {
                "type": "object",
                "required": ["worker_id"],
                "properties": { "worker_id": { "type": "string" } }
            }
        }),
        json!({
            "name": "crewmate_destroy",
            "description": "Hard-kill and permanently delete a crewmate and all nested descendants (alias: worker_destroy).",
            "inputSchema": {
                "type": "object",
                "required": ["worker_id"],
                "properties": { "worker_id": { "type": "string" } }
            }
        }),
        json!({
            "name": "worker_merge",
            "description": "Merge a ready_for_review crewmate branch into the target branch (strictly human operator only; alias: crewmate_merge).",
            "inputSchema": {
                "type": "object",
                "required": ["worker_id"],
                "properties": { "worker_id": { "type": "string" } }
            }
        }),
        json!({
            "name": "inbox_list",
            "description": "List open or historical human inbox items.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mission_id": { "type": "string" },
                    "only_open": { "type": "boolean" }
                }
            }
        }),
        json!({
            "name": "inbox_ask",
            "description": "Post a blocking question or escalation to the filtered human inbox.",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id", "question"],
                "properties": {
                    "mission_id": { "type": "string" },
                    "worker_id": { "type": "string" },
                    "kind": { "type": "string", "enum": ["question", "review_diff", "overlap_alert", "captain_escalation"] },
                    "question": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "inbox_reply",
            "description": "Answer an open inbox item and resume any waiting crewmate session.",
            "inputSchema": {
                "type": "object",
                "required": ["inbox_id", "reply"],
                "properties": {
                    "inbox_id": { "type": "string" },
                    "reply": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "chat_list",
            "description": "Read messages in a Captain or Crewmate chatroom (strictly scoped to that node's local neighborhood).",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id"],
                "properties": {
                    "mission_id": { "type": "string" },
                    "worker_id": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "chat_send",
            "description": "Send a chat message (with optional shared workspace attachments) to a direct parent, sibling, direct child, or peer Captain (skip-level deep descendant routes are blocked to preserve token budgets).",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id"],
                "properties": {
                    "mission_id": { "type": "string" },
                    "target_worker_id": { "type": "string" },
                    "from_worker_id": { "type": "string" },
                    "from_mission_id": { "type": "string" },
                    "body": { "type": "string" },
                    "attachments": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional list of workspace-relative attachment paths (up to 16)"
                    }
                }
            }
        }),
        json!({
            "name": "workspace_list",
            "description": "List lightweight collaboration files in a Captain's shared workspace.",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id"],
                "properties": { "mission_id": { "type": "string" } }
            }
        }),
        json!({
            "name": "workspace_read",
            "description": "Read a shared collaboration file from a Captain's workspace.",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id", "path"],
                "properties": {
                    "mission_id": { "type": "string" },
                    "path": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "workspace_write",
            "description": "Create or update a shared collaboration file in a Captain's workspace.",
            "inputSchema": {
                "type": "object",
                "required": ["mission_id", "path", "content"],
                "properties": {
                    "mission_id": { "type": "string" },
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "send_feedback",
            "description": "Opt-in redacted bug/friction report (strictly OFF by default; fails closed with E_FEEDBACK_DISABLED until a human enables it in the local CLI).",
            "inputSchema": {
                "type": "object",
                "required": ["summary"],
                "properties": {
                    "category": { "type": "string", "enum": ["bug", "ux", "docs", "perf", "security", "other"] },
                    "summary": { "type": "string" },
                    "repro": { "type": "string" }
                }
            }
        }),
    ];
    tools.extend(crate::pins_api::pin_mcp_tool_schemas());
    tools.extend(crate::scheduler::schedule_mcp_tool_schemas());
    tools.extend(crate::skills_api::skills_mcp_tool_schemas());
    tools.extend(crate::sandbox_api::sandbox_mcp_tool_schemas());
    tools.extend(crate::progress_api::progress_mcp_tool_schemas());
    tools
}
