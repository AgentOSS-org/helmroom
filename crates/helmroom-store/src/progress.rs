use std::collections::HashMap;

use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::clock::Timestamp;
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::progress::{
    BannerSlot, CardId, CardKind, CardResponseRecord, CardStatus, ChatCard, ChatCardPayload,
    DefaultRoleRoutingResponse, MAX_ROLE_PROFILE_OVERRIDES, MissionProgress,
    MissionProgressPayload, MissionRoleRoutingResponse, PostChatCardRequest, ProgressTone,
    RespondChatCardRequest, RespondChatCardResponse, RoleCandidateModel, RoleProfileOverride,
    RoleRoutingConfig, RoleRoutingDecision, RoleRoutingSource, UpdateChatCardRequest,
    UpdateRoleProfilesRequest, UpsertMissionProgressRequest, is_path_inside_vault,
    resolve_role_routing,
};
use helmroom_core::provider::ProviderPlan;
use helmroom_core::security::sanitize_user_text;
use helmroom_core::types::{
    ChatMessage, ChatRelation, Mission, MissionId, WorkerId, WorkerRole, WorkspaceId,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use uuid::Uuid;

use crate::db::{
    CaptainStore, insert_audit_tx, insert_event_tx, map_sql_err, resolve_principal_display_name,
    verify_principal_alive_tx,
};

const CARD_SELECT_COLS: &str = "id, workspace_id, mission_id, room_worker_id, message_id, kind, status, payload_json, response_json, created_by, created_at, updated_at";

fn require_progress_read(
    principal: &Principal,
    mission_id: &MissionId,
) -> Result<(), CaptainError> {
    if !matches!(
        principal.actor_type,
        ActorType::Operator | ActorType::System
    ) && principal.require_scope(Scope::MissionRead).is_err()
    {
        principal.require_scope(Scope::WorkerRead)?;
    }
    principal.require_mission_access(mission_id)
}

fn require_role_routing_write(
    principal: &Principal,
    mission_id: &MissionId,
) -> Result<(), CaptainError> {
    principal.require_mission_access(mission_id)?;
    require_routing_operator(principal)
}

fn require_routing_operator(principal: &Principal) -> Result<(), CaptainError> {
    match principal.actor_type {
        ActorType::Operator | ActorType::System => Ok(()),
        _ => Err(CaptainError::new(
            ErrorCode::Forbidden,
            "Only the human operator may manage specialist role routing.",
            "Ask the human operator to adjust specialist routing in the Crew header popover.",
        )),
    }
}

fn require_progress_write(
    principal: &Principal,
    mission_id: &MissionId,
) -> Result<(), CaptainError> {
    match principal.actor_type {
        ActorType::Operator | ActorType::System => Ok(()),
        ActorType::Captain | ActorType::ExternalAgent => {
            if principal.require_scope(Scope::WorkspaceWrite).is_err() {
                principal.require_scope(Scope::ChatSend)?;
            }
            principal.require_mission_access(mission_id)
        }
        ActorType::Worker => Err(CaptainError::new(
            ErrorCode::Forbidden,
            "Only the human operator or the Captain may update mission progress.",
            "Report results to your parent so the Captain can update mission progress.",
        )),
    }
}

fn require_card_write(
    principal: &Principal,
    mission_id: &MissionId,
    room_worker_id: Option<&WorkerId>,
) -> Result<(), CaptainError> {
    principal.require_mission_access(mission_id)?;
    match principal.actor_type {
        ActorType::Operator | ActorType::System => Ok(()),
        ActorType::Captain | ActorType::ExternalAgent => {
            principal.require_scope(Scope::ChatSend)?;
            Ok(())
        }
        ActorType::Worker => {
            principal.require_scope(Scope::ChatSend)?;
            let own = principal.worker_scope.as_ref();
            if room_worker_id.is_some() && room_worker_id == own {
                Ok(())
            } else {
                Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    "Crewmates may only post interactive cards in their own room.",
                    "Pass your own worker ID as room_worker_id or ask your Captain to post in the root room.",
                ))
            }
        }
    }
}

fn ensure_mission_exists_on_conn(
    tx: &Connection,
    workspace_id: &WorkspaceId,
    mission_id: &MissionId,
) -> Result<(), CaptainError> {
    let exists: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM missions WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id.as_str(), mission_id.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sql_err)?;
    if exists.is_none() {
        return Err(CaptainError::new(
            ErrorCode::NotFound,
            format!("Mission '{}' not found.", mission_id.as_str()),
            "List missions first to find a valid mission ID.",
        ));
    }
    Ok(())
}

fn ensure_worker_in_mission_tx(
    tx: &Transaction<'_>,
    workspace_id: &WorkspaceId,
    mission_id: &MissionId,
    worker_id: &WorkerId,
) -> Result<(), CaptainError> {
    let exists: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM workers WHERE workspace_id = ?1 AND mission_id = ?2 AND id = ?3",
            params![
                workspace_id.as_str(),
                mission_id.as_str(),
                worker_id.as_str()
            ],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sql_err)?;
    if exists.is_none() {
        return Err(CaptainError::new(
            ErrorCode::NotFound,
            format!(
                "Worker '{}' not found in mission '{}'.",
                worker_id.as_str(),
                mission_id.as_str()
            ),
            "Pass a valid room_worker_id belonging to this mission.",
        ));
    }
    Ok(())
}

fn map_progress_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<MissionProgress, CaptainError>> {
    let mid_s: String = r.get(0)?;
    let ws_s: String = r.get(1)?;
    let payload_s: String = r.get(2)?;
    let paused_i: i64 = r.get(3)?;
    let updated_by: String = r.get(4)?;
    let updated_at: i64 = r.get(5)?;
    Ok((|| {
        let payload: MissionProgressPayload = serde_json::from_str(&payload_s).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Corrupt mission_progress payload: {err}"),
                "Reset mission progress via `helmroom progress clear`.",
            )
        })?;
        Ok(MissionProgress {
            workspace_id: WorkspaceId::parse(&ws_s)?,
            mission_id: MissionId::parse(&mid_s)?,
            payload,
            paused: paused_i != 0,
            updated_by,
            updated_at: Timestamp::from_unix_secs(updated_at),
        })
    })())
}

fn map_card_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ChatCard, CaptainError>> {
    let id_s: String = r.get(0)?;
    let ws_s: String = r.get(1)?;
    let mid_s: String = r.get(2)?;
    let wid_s: Option<String> = r.get(3)?;
    let msg_id: String = r.get(4)?;
    let kind_s: String = r.get(5)?;
    let status_s: String = r.get(6)?;
    let payload_s: String = r.get(7)?;
    let response_s: Option<String> = r.get(8)?;
    let created_by: String = r.get(9)?;
    let created_at: i64 = r.get(10)?;
    let updated_at: i64 = r.get(11)?;
    Ok((|| {
        let payload: ChatCardPayload = serde_json::from_str(&payload_s).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Corrupt chat_cards payload: {err}"),
                "Contact support or inspect chat_cards row.",
            )
        })?;
        let response: Option<CardResponseRecord> = match response_s {
            Some(ref raw) if !raw.trim().is_empty() => {
                Some(serde_json::from_str(raw).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::Internal,
                        format!("Corrupt chat_cards response: {err}"),
                        "Inspect chat_cards row.",
                    )
                })?)
            }
            _ => None,
        };
        Ok(ChatCard {
            id: CardId::parse(&id_s)?,
            workspace_id: WorkspaceId::parse(&ws_s)?,
            mission_id: MissionId::parse(&mid_s)?,
            room_worker_id: wid_s.as_deref().map(WorkerId::parse).transpose()?,
            message_id: msg_id,
            kind: CardKind::parse(&kind_s)?,
            status: CardStatus::parse(&status_s)?,
            payload,
            response,
            created_by,
            created_at: Timestamp::from_unix_secs(created_at),
            updated_at: Timestamp::from_unix_secs(updated_at),
        })
    })())
}

pub(crate) fn check_mission_not_paused_tx(
    tx: &Transaction<'_>,
    principal: &Principal,
    mission_id: &MissionId,
) -> Result<(), CaptainError> {
    // Human operators can always spawn explicitly even while agent dispatch is paused.
    if matches!(
        principal.actor_type,
        ActorType::Operator | ActorType::System
    ) {
        return Ok(());
    }
    let paused: Option<i64> = tx
        .query_row(
            "SELECT paused FROM mission_progress WHERE workspace_id = ?1 AND mission_id = ?2",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sql_err)?;
    if paused == Some(1) {
        return Err(CaptainError::new(
            ErrorCode::Conflict,
            "Fleet dispatch is paused for this mission.",
            "Wait for the human operator to click Resume fleet (or run `helmroom progress resume`).",
        ));
    }
    Ok(())
}

pub(crate) fn sealed_vault_paths_on_conn(
    conn: &Connection,
    workspace_id: &WorkspaceId,
    mission_id: &MissionId,
) -> Result<Vec<String>, CaptainError> {
    let payload_s: Option<String> = conn
        .query_row(
            "SELECT payload_json FROM mission_progress WHERE workspace_id = ?1 AND mission_id = ?2",
            params![workspace_id.as_str(), mission_id.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sql_err)?;
    let Some(raw) = payload_s else {
        return Ok(Vec::new());
    };
    let Ok(payload) = serde_json::from_str::<MissionProgressPayload>(&raw) else {
        return Ok(Vec::new());
    };
    Ok(payload
        .splits
        .into_iter()
        .filter(|s| s.sealed)
        .filter_map(|s| s.vault_path)
        .collect())
}

// workspace_settings has one primary key and fixed Crew columns. A colon cannot
// occur in a workspace slug, so this companion row never replaces a Crew profile.
// Its text value holds the routing JSON and the operator who last saved it.
fn default_routing_key(workspace_id: &WorkspaceId) -> String {
    format!("{}:settings.hillclimb_role_routing", workspace_id.as_str())
}

#[derive(serde::Serialize, serde::Deserialize)]
struct StoredDefaultRouting {
    #[serde(flatten)]
    config: RoleRoutingConfig,
    updated_by: String,
}

fn load_default_role_routing_on_conn(
    conn: &Connection,
    workspace_id: &WorkspaceId,
) -> Result<DefaultRoleRoutingResponse, CaptainError> {
    let row: Option<(String, i64)> = conn
        .query_row(
            "SELECT default_model, updated_at FROM workspace_settings WHERE workspace_id = ?1",
            [default_routing_key(workspace_id)],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_sql_err)?;
    let Some((raw, updated_at)) = row else {
        return Ok(DefaultRoleRoutingResponse::default());
    };
    let saved: StoredDefaultRouting = serde_json::from_str(&raw).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Cannot read default Hillclimb routing: {err}"),
            "Save the default specialist models again in Settings.",
        )
    })?;
    Ok(DefaultRoleRoutingResponse {
        config: saved.config,
        updated_by: Some(saved.updated_by),
        updated_at: Some(Timestamp::from_unix_secs(updated_at)),
    })
}

fn load_role_routing_config_on_conn(
    conn: &Connection,
    workspace_id: &WorkspaceId,
    mission_id: &MissionId,
) -> Result<MissionRoleRoutingResponse, CaptainError> {
    let row: Option<(String, String, i64)> = conn
        .query_row(
            "SELECT config_json, updated_by, updated_at FROM mission_role_routing WHERE workspace_id = ?1 AND mission_id = ?2",
            params![workspace_id.as_str(), mission_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(map_sql_err)?;
    if let Some((raw, updated_by, updated_at)) = row {
        let config = serde_json::from_str(&raw).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Corrupt mission_role_routing config: {err}"),
                "Re-save specialist role routing in the Crew popover.",
            )
        })?;
        return Ok(MissionRoleRoutingResponse {
            mission_id: mission_id.clone(),
            config,
            source: RoleRoutingSource::Captain,
            has_override: true,
            updated_by: Some(updated_by),
            updated_at: Some(Timestamp::from_unix_secs(updated_at)),
        });
    }
    // The legacy operator PATCH already mirrors its profiles into mission_role_routing.
    // Progress payloads must never restore an override after the operator resets it.
    let global = load_default_role_routing_on_conn(conn, workspace_id)?;
    Ok(MissionRoleRoutingResponse {
        mission_id: mission_id.clone(),
        config: global.config,
        source: RoleRoutingSource::Global,
        has_override: false,
        updated_by: global.updated_by,
        updated_at: global.updated_at,
    })
}

// Commit the notification and the audit record with the change they describe.
fn record_role_routing_change(
    tx: &Transaction<'_>,
    principal: &Principal,
    mission_id: Option<&MissionId>,
    action: &str,
    summary: &str,
    now: Timestamp,
) -> Result<(), CaptainError> {
    insert_event_tx(
        tx,
        &principal.workspace_id,
        mission_id,
        None,
        principal.actor_type,
        &principal.actor_id,
        "role_routing.updated",
        summary,
        now,
    )?;
    insert_audit_tx(
        tx,
        &principal.workspace_id,
        principal.actor_type,
        &principal.actor_id,
        action,
        mission_id.map_or(principal.workspace_id.as_str(), MissionId::as_str),
        summary,
        now,
    )
}

pub(crate) fn resolve_role_routing_on_conn(
    conn: &Connection,
    workspace_id: &WorkspaceId,
    mission_id: &MissionId,
    role: WorkerRole,
    parent_worker_id: Option<&WorkerId>,
    available_models: &[RoleCandidateModel],
) -> Result<Option<RoleRoutingDecision>, CaptainError> {
    if role == WorkerRole::General {
        return Ok(None);
    }
    let hillclimb_enabled: i64 = conn
        .query_row(
            "SELECT hillclimb_enabled FROM missions WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id.as_str(), mission_id.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sql_err)?
        .unwrap_or(0);
    if hillclimb_enabled == 0 {
        return Ok(None);
    }
    let cfg = load_role_routing_config_on_conn(conn, workspace_id, mission_id)?.config;
    let Some(rule) = cfg.roles.iter().find(|r| r.role == role) else {
        return Ok(None);
    };
    if rule.entries.is_empty() {
        return Ok(None);
    }

    // Active (non-terminal) crewmates currently holding this role in this mission.
    let mut stmt = conn
        .prepare(
            "SELECT provider, model FROM workers
             WHERE workspace_id = ?1 AND mission_id = ?2 AND role = ?3
               AND state NOT IN ('merged', 'aborted', 'failed')
             ORDER BY created_at ASC",
        )
        .map_err(map_sql_err)?;
    let live_role_workers: Vec<(ProviderPlan, String)> = stmt
        .query_map(
            params![workspace_id.as_str(), mission_id.as_str(), role.as_str()],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .map_err(map_sql_err)?
        .filter_map(Result::ok)
        .filter_map(|(p_str, model)| ProviderPlan::parse(&p_str).ok().map(|p| (p, model)))
        .collect();

    // Determine author provider when avoid_author_provider is set (e.g. Reviewer avoiding Implementer/parent).
    let author_provider: Option<ProviderPlan> = if rule.avoid_author_provider {
        if let Some(pid) = parent_worker_id {
            conn.query_row(
                "SELECT provider FROM workers WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id.as_str(), pid.as_str()],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(map_sql_err)?
            .and_then(|s| ProviderPlan::parse(&s).ok())
        } else if role == WorkerRole::Reviewer {
            let impl_provider = conn
                .query_row(
                    "SELECT provider FROM workers
                     WHERE workspace_id = ?1 AND mission_id = ?2 AND role = 'implementer'
                     ORDER BY updated_at DESC LIMIT 1",
                    params![workspace_id.as_str(), mission_id.as_str()],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(map_sql_err)?
                .and_then(|s| ProviderPlan::parse(&s).ok());
            impl_provider.or_else(|| {
                conn.query_row(
                    "SELECT captain_provider FROM missions WHERE workspace_id = ?1 AND id = ?2",
                    params![workspace_id.as_str(), mission_id.as_str()],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .ok()
                .flatten()
                .and_then(|s| ProviderPlan::parse(&s).ok())
            })
        } else {
            conn.query_row(
                "SELECT captain_provider FROM missions WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id.as_str(), mission_id.as_str()],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(map_sql_err)?
            .and_then(|s| ProviderPlan::parse(&s).ok())
        }
    } else {
        None
    };

    resolve_role_routing(
        rule,
        &cfg.approved_free_models,
        cfg.allow_any_free_models,
        available_models,
        &live_role_workers,
        author_provider,
    )
}

pub(crate) fn resolve_role_profile_on_conn(
    conn: &Connection,
    workspace_id: &WorkspaceId,
    mission_id: &MissionId,
    role: WorkerRole,
) -> Result<Option<RoleProfileOverride>, CaptainError> {
    if role == WorkerRole::General {
        return Ok(None);
    }
    let payload_s: Option<String> = conn
        .query_row(
            "SELECT payload_json FROM mission_progress WHERE workspace_id = ?1 AND mission_id = ?2",
            params![workspace_id.as_str(), mission_id.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sql_err)?;
    let Some(raw) = payload_s else {
        return Ok(None);
    };
    let Ok(payload) = serde_json::from_str::<MissionProgressPayload>(&raw) else {
        return Ok(None);
    };
    Ok(payload.role_profiles.into_iter().find(|r| r.role == role))
}

impl CaptainStore {
    pub fn get_role_profile_override(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        role: WorkerRole,
    ) -> Result<Option<RoleProfileOverride>, CaptainError> {
        let conn = self.read_conn();
        resolve_role_profile_on_conn(&conn, workspace_id, mission_id, role)
    }

    pub fn get_default_role_routing(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<DefaultRoleRoutingResponse, CaptainError> {
        load_default_role_routing_on_conn(&self.read_conn(), workspace_id)
    }

    pub fn get_default_role_routing_for_principal(
        &self,
        principal: &Principal,
    ) -> Result<DefaultRoleRoutingResponse, CaptainError> {
        require_routing_operator(principal)?;
        self.get_default_role_routing(&principal.workspace_id)
    }

    pub fn put_default_role_routing(
        &self,
        principal: &Principal,
        req: &RoleRoutingConfig,
    ) -> Result<DefaultRoleRoutingResponse, CaptainError> {
        require_routing_operator(principal)?;
        let saved = StoredDefaultRouting {
            config: req.validate()?,
            updated_by: principal.actor_id.clone(),
        };
        let raw = serde_json::to_string(&saved).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed serializing default Hillclimb routing: {err}"),
                "Check role routing JSON.",
            )
        })?;
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        tx.execute(
            "INSERT INTO workspace_settings (workspace_id, default_model, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(workspace_id) DO UPDATE SET
               default_model = excluded.default_model, updated_at = excluded.updated_at",
            params![
                default_routing_key(&principal.workspace_id),
                raw,
                now.unix_secs()
            ],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "UPDATE missions SET briefing_version = 0
             WHERE workspace_id = ?1 AND hillclimb_enabled = 1 AND NOT EXISTS (
               SELECT 1 FROM mission_role_routing r
               WHERE r.workspace_id = missions.workspace_id AND r.mission_id = missions.id
             )",
            [principal.workspace_id.as_str()],
        )
        .map_err(map_sql_err)?;
        record_role_routing_change(
            &tx,
            principal,
            None,
            "role_routing.default.update",
            "Updated the default Hillclimb specialist models",
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(DefaultRoleRoutingResponse {
            config: saved.config,
            updated_by: Some(saved.updated_by),
            updated_at: Some(now),
        })
    }

    pub fn get_mission_role_routing_internal(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
    ) -> Result<RoleRoutingConfig, CaptainError> {
        let conn = self.read_conn();
        Ok(load_role_routing_config_on_conn(&conn, workspace_id, mission_id)?.config)
    }

    pub fn get_mission_role_routing(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<MissionRoleRoutingResponse, CaptainError> {
        require_progress_read(principal, mission_id)?;
        let conn = self.read_conn();
        ensure_mission_exists_on_conn(&conn, &principal.workspace_id, mission_id)?;
        load_role_routing_config_on_conn(&conn, &principal.workspace_id, mission_id)
    }

    pub fn delete_mission_role_routing(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<MissionRoleRoutingResponse, CaptainError> {
        require_role_routing_write(principal, mission_id)?;
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        ensure_mission_exists_on_conn(&tx, &principal.workspace_id, mission_id)?;
        tx.execute(
            "DELETE FROM mission_role_routing WHERE workspace_id = ?1 AND mission_id = ?2",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "UPDATE missions SET briefing_version = 0 WHERE workspace_id = ?1 AND id = ?2",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        let inherited = load_role_routing_config_on_conn(&tx, &principal.workspace_id, mission_id)?;
        record_role_routing_change(
            &tx,
            principal,
            Some(mission_id),
            "role_routing.reset",
            "Reset this Captain to the default Hillclimb specialist models",
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(inherited)
    }

    pub fn enable_mission_hillclimb(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<Mission, CaptainError> {
        require_role_routing_write(principal, mission_id)?;
        let now = self.clock.now();
        {
            let mut conn = self.conn.lock();
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sql_err)?;
            verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
            ensure_mission_exists_on_conn(&tx, &principal.workspace_id, mission_id)?;
            tx.execute(
                "UPDATE missions SET hillclimb_enabled = 1, briefing_version = 0, updated_at = ?1 WHERE workspace_id = ?2 AND id = ?3",
                params![
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    mission_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
            tx.commit().map_err(map_sql_err)?;
        }
        self.get_mission(principal, mission_id)
    }

    pub fn put_mission_role_routing(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        config: &RoleRoutingConfig,
    ) -> Result<MissionRoleRoutingResponse, CaptainError> {
        require_role_routing_write(principal, mission_id)?;
        let clean = config.validate()?;
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        ensure_mission_exists_on_conn(&tx, &principal.workspace_id, mission_id)?;
        let hillclimb_i: i64 = tx
            .query_row(
                "SELECT hillclimb_enabled FROM missions WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;
        if hillclimb_i == 0 {
            return Err(CaptainError::new(
                ErrorCode::Conflict,
                "Specialist role routing is only available when Hillclimb mode is enabled for this room.",
                "Enable Hillclimb mode at the top of the room first.",
            ));
        }
        let config_json = serde_json::to_string(&clean).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed serializing mission role routing: {err}"),
                "Check role routing JSON.",
            )
        })?;
        let actor_name = resolve_principal_display_name(&tx, principal, mission_id);
        tx.execute(
            "INSERT INTO mission_role_routing (mission_id, workspace_id, config_json, updated_by, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(mission_id) DO UPDATE SET
               config_json = excluded.config_json,
               updated_by = excluded.updated_by,
               updated_at = excluded.updated_at",
            params![
                mission_id.as_str(),
                principal.workspace_id.as_str(),
                config_json,
                actor_name,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "UPDATE missions SET briefing_version = 0 WHERE workspace_id = ?1 AND id = ?2",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        record_role_routing_change(
            &tx,
            principal,
            Some(mission_id),
            "role_routing.update",
            "Updated this Captain's Hillclimb specialist models",
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(MissionRoleRoutingResponse {
            mission_id: mission_id.clone(),
            config: clean,
            source: RoleRoutingSource::Captain,
            has_override: true,
            updated_by: Some(actor_name),
            updated_at: Some(now),
        })
    }

    pub fn resolve_role_routing_for_spawn(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        role: WorkerRole,
        parent_worker_id: Option<&WorkerId>,
        available_models: &[RoleCandidateModel],
    ) -> Result<Option<RoleRoutingDecision>, CaptainError> {
        let conn = self.read_conn();
        resolve_role_routing_on_conn(
            &conn,
            workspace_id,
            mission_id,
            role,
            parent_worker_id,
            available_models,
        )
    }

    pub(crate) fn sealed_vault_paths_for_principal(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<Vec<String>, CaptainError> {
        if principal.actor_type != ActorType::Worker {
            return Ok(Vec::new());
        }
        let conn = self.read_conn();
        sealed_vault_paths_on_conn(&conn, &principal.workspace_id, mission_id)
    }

    pub(crate) fn enforce_sealed_vault_access(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        rel_path: &str,
    ) -> Result<(), CaptainError> {
        if principal.actor_type != ActorType::Worker {
            return Ok(());
        }
        let sealed = self.sealed_vault_paths_for_principal(principal, mission_id)?;
        for vault in &sealed {
            if is_path_inside_vault(rel_path, vault) {
                return Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    format!("Path '{rel_path}' is inside sealed holdout vault '{vault}'."),
                    "Sealed holdout vaults are hidden from crewmates until the operator or Captain unlocks final evaluation.",
                ));
            }
        }
        Ok(())
    }

    pub fn get_mission_progress(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<Option<MissionProgress>, CaptainError> {
        require_progress_read(principal, mission_id)?;
        let conn = self.read_conn();
        let row = conn
            .query_row(
                "SELECT mission_id, workspace_id, payload_json, paused, updated_by, updated_at FROM mission_progress WHERE workspace_id = ?1 AND mission_id = ?2",
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                map_progress_row,
            )
            .optional()
            .map_err(map_sql_err)?;
        let mut progress = row.transpose()?;
        if principal.actor_type == ActorType::Worker
            && let Some(ref mut p) = progress
        {
            p.payload.redact_for_worker();
        }
        Ok(progress)
    }

    pub fn upsert_mission_progress(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        req: &UpsertMissionProgressRequest,
    ) -> Result<MissionProgress, CaptainError> {
        require_progress_write(principal, mission_id)?;
        let mut clean = req.payload.validate()?;
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        ensure_mission_exists_on_conn(&tx, &principal.workspace_id, mission_id)?;

        let existing_row: Option<(i64, String)> = tx
            .query_row(
                "SELECT paused, payload_json FROM mission_progress WHERE workspace_id = ?1 AND mission_id = ?2",
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(map_sql_err)?;
        let existing_paused = existing_row.as_ref().map(|(p, _)| *p);
        // Preserve operator-configured role_profiles if an agent progress update omits them.
        if clean.role_profiles.is_empty()
            && let Some((_, ref prev_json)) = existing_row
            && let Ok(prev_payload) = serde_json::from_str::<MissionProgressPayload>(prev_json)
            && !prev_payload.role_profiles.is_empty()
        {
            clean.role_profiles = prev_payload.role_profiles;
        }
        let payload_json = serde_json::to_string(&clean).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed serializing mission progress: {err}"),
                "Check payload JSON.",
            )
        })?;
        let paused = match req.paused {
            Some(p) => {
                // Only human operator (or system) may unpause once paused by an operator.
                if existing_paused == Some(1)
                    && !p
                    && !matches!(
                        principal.actor_type,
                        ActorType::Operator | ActorType::System
                    )
                {
                    return Err(CaptainError::new(
                        ErrorCode::Forbidden,
                        "Only the human operator may resume a paused fleet.",
                        "Ask the human operator to click Resume fleet.",
                    ));
                }
                p
            }
            None => existing_paused == Some(1),
        };
        let actor_name = resolve_principal_display_name(&tx, principal, mission_id);
        tx.execute(
            "INSERT INTO mission_progress (mission_id, workspace_id, payload_json, paused, updated_by, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(mission_id) DO UPDATE SET
               payload_json = excluded.payload_json,
               paused = excluded.paused,
               updated_by = excluded.updated_by,
               updated_at = excluded.updated_at",
            params![
                mission_id.as_str(),
                principal.workspace_id.as_str(),
                payload_json,
                i64::from(paused),
                actor_name,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "UPDATE missions SET hillclimb_enabled = 1, briefing_version = 0 WHERE workspace_id = ?1 AND id = ?2 AND hillclimb_enabled = 0",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(MissionProgress {
            workspace_id: principal.workspace_id.clone(),
            mission_id: mission_id.clone(),
            payload: clean,
            paused,
            updated_by: actor_name,
            updated_at: now,
        })
    }

    pub fn update_mission_role_profiles(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        req: &UpdateRoleProfilesRequest,
    ) -> Result<MissionProgress, CaptainError> {
        // This legacy endpoint writes the same operator-owned row as the routing API.
        require_role_routing_write(principal, mission_id)?;
        if req.role_profiles.len() > MAX_ROLE_PROFILE_OVERRIDES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_ROLE_PROFILE_OVERRIDES} role profile overrides are allowed."),
                "Provide at most one override per specialist role.",
            ));
        }
        let mut seen = std::collections::HashSet::new();
        let mut clean_profiles = Vec::new();
        for rp in &req.role_profiles {
            let valid = rp.validate()?;
            if seen.insert(valid.role) {
                clean_profiles.push(valid);
            }
        }
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        ensure_mission_exists_on_conn(&tx, &principal.workspace_id, mission_id)?;

        let existing_row: Option<(i64, String)> = tx
            .query_row(
                "SELECT paused, payload_json FROM mission_progress WHERE workspace_id = ?1 AND mission_id = ?2",
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(map_sql_err)?;

        let (paused, mut payload) = match existing_row {
            Some((p, raw)) => {
                let parsed: MissionProgressPayload = serde_json::from_str(&raw).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::Internal,
                        format!("Corrupt mission_progress payload: {err}"),
                        "Reset mission progress via `helmroom progress clear`.",
                    )
                })?;
                (p != 0, parsed)
            }
            None => (
                false,
                MissionProgressPayload {
                    title: Some("Role Routing".to_string()),
                    our_label: None,
                    sparkline: None,
                    slots: vec![BannerSlot {
                        label: "Crew routing".to_string(),
                        value: format!("{} role override(s)", clean_profiles.len()),
                        delta: None,
                        tone: ProgressTone::Neutral,
                        locked: false,
                    }],
                    chart: None,
                    benchmark_groups: Vec::new(),
                    benchmarks: Vec::new(),
                    lineage: Vec::new(),
                    ideas: Vec::new(),
                    gaps: Vec::new(),
                    learnings: Vec::new(),
                    brief: None,
                    research: None,
                    role_profiles: Vec::new(),
                    splits: Vec::new(),
                },
            ),
        };
        payload.role_profiles = clean_profiles;
        let validated = payload.validate()?;
        let payload_json = serde_json::to_string(&validated).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed serializing role profiles: {err}"),
                "Check role profile payload.",
            )
        })?;
        let actor_name = resolve_principal_display_name(&tx, principal, mission_id);
        tx.execute(
            "INSERT INTO mission_progress (mission_id, workspace_id, payload_json, paused, updated_by, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(mission_id) DO UPDATE SET
               payload_json = excluded.payload_json,
               updated_by = excluded.updated_by,
               updated_at = excluded.updated_at",
            params![
                mission_id.as_str(),
                principal.workspace_id.as_str(),
                payload_json,
                i64::from(paused),
                actor_name,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        // Also mirror into operator-owned mission_role_routing table so legacy PATCH stays in sync.
        let routed_cfg = RoleRoutingConfig::from_legacy_profiles(&validated.role_profiles);
        let routed_json = serde_json::to_string(&routed_cfg).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed serializing mirrored role routing: {err}"),
                "Check role profile payload.",
            )
        })?;
        tx.execute(
            "INSERT INTO mission_role_routing (mission_id, workspace_id, config_json, updated_by, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(mission_id) DO UPDATE SET
               config_json = excluded.config_json,
               updated_by = excluded.updated_by,
               updated_at = excluded.updated_at",
            params![
                mission_id.as_str(),
                principal.workspace_id.as_str(),
                routed_json,
                actor_name,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "UPDATE missions SET briefing_version = 0 WHERE workspace_id = ?1 AND id = ?2",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(MissionProgress {
            workspace_id: principal.workspace_id.clone(),
            mission_id: mission_id.clone(),
            payload: validated,
            paused,
            updated_by: actor_name,
            updated_at: now,
        })
    }

    pub fn set_mission_progress_paused(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        paused: bool,
    ) -> Result<MissionProgress, CaptainError> {
        require_progress_write(principal, mission_id)?;
        if !paused
            && !matches!(
                principal.actor_type,
                ActorType::Operator | ActorType::System
            )
        {
            return Err(CaptainError::new(
                ErrorCode::Forbidden,
                "Only the human operator may resume a paused fleet.",
                "Ask the human operator to click Resume fleet.",
            ));
        }
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        ensure_mission_exists_on_conn(&tx, &principal.workspace_id, mission_id)?;
        let actor_name = resolve_principal_display_name(&tx, principal, mission_id);
        let updated = tx
            .execute(
                "UPDATE mission_progress SET paused = ?1, updated_by = ?2, updated_at = ?3 WHERE workspace_id = ?4 AND mission_id = ?5",
                params![
                    i64::from(paused),
                    actor_name,
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    mission_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        if updated == 0 {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                "No progress banner is active for this mission yet.",
                "Set mission progress first via `helmroom progress set`.",
            ));
        }
        let out = tx
            .query_row(
                "SELECT mission_id, workspace_id, payload_json, paused, updated_by, updated_at FROM mission_progress WHERE workspace_id = ?1 AND mission_id = ?2",
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                map_progress_row,
            )
            .map_err(map_sql_err)??;
        tx.commit().map_err(map_sql_err)?;
        Ok(out)
    }

    pub fn clear_mission_progress(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<bool, CaptainError> {
        require_progress_write(principal, mission_id)?;
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let deleted = tx
            .execute(
                "DELETE FROM mission_progress WHERE workspace_id = ?1 AND mission_id = ?2",
                params![principal.workspace_id.as_str(), mission_id.as_str()],
            )
            .map_err(map_sql_err)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(deleted > 0)
    }

    pub fn post_chat_card(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        req: &PostChatCardRequest,
    ) -> Result<(ChatCard, ChatMessage), CaptainError> {
        require_card_write(principal, mission_id, req.room_worker_id.as_ref())?;
        let clean = req.payload.validate(req.kind)?;
        let payload_json = serde_json::to_string(&clean).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed serializing card payload: {err}"),
                "Verify card JSON.",
            )
        })?;
        let fallback_body = clean.fallback_message_body();
        let card_id = CardId::parse(&format!(
            "card-{}",
            &Uuid::new_v4().simple().to_string()[..10]
        ))?;
        let msg_id = format!("msg-{}", &Uuid::new_v4().simple().to_string()[..10]);
        let now = self.clock.now();

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        ensure_mission_exists_on_conn(&tx, &principal.workspace_id, mission_id)?;
        if let Some(ref wid) = req.room_worker_id {
            ensure_worker_in_mission_tx(&tx, &principal.workspace_id, mission_id, wid)?;
        }

        let sender_name = resolve_principal_display_name(&tx, principal, mission_id);
        let sender_role = match principal.actor_type {
            ActorType::Operator => "human",
            ActorType::Captain => "captain",
            ActorType::Worker => "worker",
            ActorType::ExternalAgent => "agent",
            ActorType::System => "system",
        }
        .to_string();
        let from_worker_id = if principal.actor_type == ActorType::Worker {
            principal.worker_scope.clone()
        } else {
            None
        };
        let relation = ChatRelation::HumanDirect;

        tx.execute(
            "INSERT INTO chat_messages (
                id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id,
                to_worker_id, to_mission_id, sender_name, sender_role, recipient_name,
                relation, body, created_at, attachments_json
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, NULL, ?7, ?8, '', ?9, ?10, ?11, '[]')",
            params![
                msg_id,
                principal.workspace_id.as_str(),
                mission_id.as_str(),
                req.room_worker_id.as_ref().map(WorkerId::as_str),
                from_worker_id.as_ref().map(WorkerId::as_str),
                Some(mission_id.as_str()),
                sender_name,
                sender_role,
                relation.as_str(),
                fallback_body,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;

        tx.execute(
            "INSERT INTO chat_cards (
                id, workspace_id, mission_id, room_worker_id, message_id, kind, status,
                payload_json, response_json, created_by, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'open', ?7, NULL, ?8, ?9, ?10)",
            params![
                card_id.as_str(),
                principal.workspace_id.as_str(),
                mission_id.as_str(),
                req.room_worker_id.as_ref().map(WorkerId::as_str),
                msg_id,
                req.kind.as_str(),
                payload_json,
                sender_name,
                now.unix_secs(),
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;

        tx.commit().map_err(map_sql_err)?;

        let card = ChatCard {
            id: card_id,
            workspace_id: principal.workspace_id.clone(),
            mission_id: mission_id.clone(),
            room_worker_id: req.room_worker_id.clone(),
            message_id: msg_id.clone(),
            kind: req.kind,
            status: CardStatus::Open,
            payload: clean,
            response: None,
            created_by: sender_name.clone(),
            created_at: now,
            updated_at: now,
        };
        let msg = ChatMessage {
            id: msg_id,
            workspace_id: principal.workspace_id.clone(),
            mission_id: mission_id.clone(),
            room_worker_id: req.room_worker_id.clone(),
            from_worker_id,
            from_mission_id: Some(mission_id.clone()),
            to_worker_id: None,
            to_mission_id: None,
            sender_name,
            sender_role,
            recipient_name: String::new(),
            relation,
            body: fallback_body,
            attachments: Vec::new(),
            card: Some(card.clone()),
            created_at: now,
        };
        Ok((card, msg))
    }

    pub fn list_chat_cards(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        room_worker_id: Option<&WorkerId>,
        status: Option<CardStatus>,
    ) -> Result<Vec<ChatCard>, CaptainError> {
        require_progress_read(principal, mission_id)?;
        let conn = self.read_conn();
        let mut out = Vec::new();
        match (room_worker_id, status) {
            (Some(wid), Some(st)) => {
                let sql = format!(
                    "SELECT {CARD_SELECT_COLS} FROM chat_cards WHERE workspace_id = ?1 AND mission_id = ?2 AND room_worker_id = ?3 AND status = ?4 ORDER BY created_at DESC LIMIT 100"
                );
                let mut stmt = conn.prepare(&sql).map_err(map_sql_err)?;
                let rows = stmt
                    .query_map(
                        params![
                            principal.workspace_id.as_str(),
                            mission_id.as_str(),
                            wid.as_str(),
                            st.as_str()
                        ],
                        map_card_row,
                    )
                    .map_err(map_sql_err)?;
                for r in rows {
                    out.push(r.map_err(map_sql_err)??);
                }
            }
            (Some(wid), None) => {
                let sql = format!(
                    "SELECT {CARD_SELECT_COLS} FROM chat_cards WHERE workspace_id = ?1 AND mission_id = ?2 AND room_worker_id = ?3 ORDER BY created_at DESC LIMIT 100"
                );
                let mut stmt = conn.prepare(&sql).map_err(map_sql_err)?;
                let rows = stmt
                    .query_map(
                        params![
                            principal.workspace_id.as_str(),
                            mission_id.as_str(),
                            wid.as_str()
                        ],
                        map_card_row,
                    )
                    .map_err(map_sql_err)?;
                for r in rows {
                    out.push(r.map_err(map_sql_err)??);
                }
            }
            (None, Some(st)) => {
                let sql = format!(
                    "SELECT {CARD_SELECT_COLS} FROM chat_cards WHERE workspace_id = ?1 AND mission_id = ?2 AND status = ?3 ORDER BY created_at DESC LIMIT 100"
                );
                let mut stmt = conn.prepare(&sql).map_err(map_sql_err)?;
                let rows = stmt
                    .query_map(
                        params![
                            principal.workspace_id.as_str(),
                            mission_id.as_str(),
                            st.as_str()
                        ],
                        map_card_row,
                    )
                    .map_err(map_sql_err)?;
                for r in rows {
                    out.push(r.map_err(map_sql_err)??);
                }
            }
            (None, None) => {
                let sql = format!(
                    "SELECT {CARD_SELECT_COLS} FROM chat_cards WHERE workspace_id = ?1 AND mission_id = ?2 ORDER BY created_at DESC LIMIT 100"
                );
                let mut stmt = conn.prepare(&sql).map_err(map_sql_err)?;
                let rows = stmt
                    .query_map(
                        params![principal.workspace_id.as_str(), mission_id.as_str()],
                        map_card_row,
                    )
                    .map_err(map_sql_err)?;
                for r in rows {
                    out.push(r.map_err(map_sql_err)??);
                }
            }
        }
        Ok(out)
    }

    pub fn update_chat_card(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        card_id: &CardId,
        req: &UpdateChatCardRequest,
    ) -> Result<ChatCard, CaptainError> {
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let sql = format!(
            "SELECT {CARD_SELECT_COLS} FROM chat_cards WHERE workspace_id = ?1 AND mission_id = ?2 AND id = ?3"
        );
        let existing = tx
            .query_row(
                &sql,
                params![
                    principal.workspace_id.as_str(),
                    mission_id.as_str(),
                    card_id.as_str()
                ],
                map_card_row,
            )
            .optional()
            .map_err(map_sql_err)?
            .transpose()?
            .ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::NotFound,
                    format!(
                        "Card '{}' not found in mission '{}'.",
                        card_id.as_str(),
                        mission_id.as_str()
                    ),
                    "List cards first to find a valid card ID.",
                )
            })?;
        require_card_write(principal, mission_id, existing.room_worker_id.as_ref())?;

        let next_payload = match &req.payload {
            Some(p) => p.validate(existing.kind)?,
            None => existing.payload.clone(),
        };
        let next_status = req.status.unwrap_or(existing.status);
        let payload_json = serde_json::to_string(&next_payload).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed serializing card payload: {err}"),
                "Check payload JSON.",
            )
        })?;
        tx.execute(
            "UPDATE chat_cards SET status = ?1, payload_json = ?2, updated_at = ?3 WHERE workspace_id = ?4 AND mission_id = ?5 AND id = ?6",
            params![
                next_status.as_str(),
                payload_json,
                now.unix_secs(),
                principal.workspace_id.as_str(),
                mission_id.as_str(),
                card_id.as_str(),
            ],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "UPDATE chat_messages SET body = ?1 WHERE workspace_id = ?2 AND id = ?3",
            params![
                next_payload.fallback_message_body(),
                principal.workspace_id.as_str(),
                existing.message_id,
            ],
        )
        .map_err(map_sql_err)?;
        tx.commit().map_err(map_sql_err)?;

        Ok(ChatCard {
            status: next_status,
            payload: next_payload,
            updated_at: now,
            ..existing
        })
    }

    pub fn respond_chat_card(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        card_id: &CardId,
        req: &RespondChatCardRequest,
    ) -> Result<RespondChatCardResponse, CaptainError> {
        if !matches!(
            principal.actor_type,
            ActorType::Operator | ActorType::System
        ) {
            return Err(CaptainError::new(
                ErrorCode::Forbidden,
                "Only the human operator may respond to interactive cards.",
                "Let the human choose an action on the card in Helmroom.",
            ));
        }
        let clean_note = match req.note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(n) => Some(sanitize_user_text("note", n, 1024)?),
            None => None,
        };
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let sql = format!(
            "SELECT {CARD_SELECT_COLS} FROM chat_cards WHERE workspace_id = ?1 AND mission_id = ?2 AND id = ?3"
        );
        let existing = tx
            .query_row(
                &sql,
                params![
                    principal.workspace_id.as_str(),
                    mission_id.as_str(),
                    card_id.as_str()
                ],
                map_card_row,
            )
            .optional()
            .map_err(map_sql_err)?
            .transpose()?
            .ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Card '{}' not found.", card_id.as_str()),
                    "Refresh the room and retry.",
                )
            })?;

        let (chosen_label, reply_text, next_status) = if let Some(ref opt_id) = req.option_id {
            let opt = existing
                .payload
                .options
                .iter()
                .find(|o| o.id == opt_id.trim())
                .ok_or_else(|| {
                    CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!("Option '{}' does not exist on this card.", opt_id.trim()),
                        "Pick one of the card's declared options.",
                    )
                })?;
            if req.flagged {
                let flag_lbl = opt
                    .flag_label
                    .clone()
                    .unwrap_or_else(|| format!("Flagged {}", opt.label));
                let rtxt = opt.flag_reply_text.clone().unwrap_or_else(|| {
                    format!(
                        "On \"{}\": flagged {} ({flag_lbl}).",
                        existing.payload.title, opt.label
                    )
                });
                (
                    format!("{} — {}", opt.label, flag_lbl),
                    rtxt,
                    CardStatus::Resolved,
                )
            } else {
                let pick_lbl = opt
                    .pick_label
                    .clone()
                    .unwrap_or_else(|| format!("Picked {}", opt.label));
                let rtxt = format!(
                    "On \"{}\": selected {} ({}).",
                    existing.payload.title, opt.label, pick_lbl
                );
                (opt.label.clone(), rtxt, CardStatus::Resolved)
            }
        } else if let Some(ref act_id) = req.action_id {
            let act = existing
                .payload
                .actions
                .iter()
                .find(|a| a.id == act_id.trim())
                .ok_or_else(|| {
                    CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!("Action '{}' does not exist on this card.", act_id.trim()),
                        "Pick one of the card's declared actions.",
                    )
                })?;
            let rtxt = act.reply_text.clone().unwrap_or_else(|| {
                format!(
                    "On \"{}\": chose \"{}\".",
                    existing.payload.title, act.label
                )
            });
            let st = if act.dismiss {
                CardStatus::Dismissed
            } else {
                CardStatus::Resolved
            };
            (act.label.clone(), rtxt, st)
        } else {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "Either action_id or option_id is required when responding to a card.",
                "Specify action_id or option_id.",
            ));
        };

        let record = CardResponseRecord {
            action_id: req
                .action_id
                .as_deref()
                .map(str::trim)
                .map(ToString::to_string),
            option_id: req
                .option_id
                .as_deref()
                .map(str::trim)
                .map(ToString::to_string),
            label: chosen_label,
            note: clean_note.clone(),
            actor_id: principal.actor_id.clone(),
            responded_at: now,
        };
        let response_json = serde_json::to_string(&record).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed serializing card response: {err}"),
                "Retry responding to the card.",
            )
        })?;

        tx.execute(
            "UPDATE chat_cards SET status = ?1, response_json = ?2, updated_at = ?3 WHERE workspace_id = ?4 AND mission_id = ?5 AND id = ?6",
            params![
                next_status.as_str(),
                response_json,
                now.unix_secs(),
                principal.workspace_id.as_str(),
                mission_id.as_str(),
                card_id.as_str(),
            ],
        )
        .map_err(map_sql_err)?;

        let reply_message = if req.silent {
            None
        } else {
            let full_reply = match &clean_note {
                Some(n) => format!("{reply_text}\n\nNote: {n}"),
                None => reply_text,
            };
            let reply_id = format!("msg-{}", &Uuid::new_v4().simple().to_string()[..10]);
            let sender_name = "You".to_string();
            tx.execute(
                "INSERT INTO chat_messages (
                    id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id,
                    to_worker_id, to_mission_id, sender_name, sender_role, recipient_name,
                    relation, body, created_at, attachments_json
                ) VALUES (?1, ?2, ?3, ?4, NULL, NULL, ?4, ?3, ?5, 'human', '', 'human_direct', ?6, ?7, '[]')",
                params![
                    reply_id,
                    principal.workspace_id.as_str(),
                    mission_id.as_str(),
                    existing.room_worker_id.as_ref().map(WorkerId::as_str),
                    sender_name,
                    full_reply,
                    now.unix_secs(),
                ],
            )
            .map_err(map_sql_err)?;
            Some(ChatMessage {
                id: reply_id,
                workspace_id: principal.workspace_id.clone(),
                mission_id: mission_id.clone(),
                room_worker_id: existing.room_worker_id.clone(),
                from_worker_id: None,
                from_mission_id: None,
                to_worker_id: existing.room_worker_id.clone(),
                to_mission_id: Some(mission_id.clone()),
                sender_name,
                sender_role: "human".to_string(),
                recipient_name: String::new(),
                relation: ChatRelation::HumanDirect,
                body: full_reply,
                attachments: Vec::new(),
                card: None,
                created_at: now,
            })
        };

        tx.commit().map_err(map_sql_err)?;

        let card = ChatCard {
            status: next_status,
            response: Some(record),
            updated_at: now,
            ..existing
        };
        Ok(RespondChatCardResponse {
            card,
            reply_message,
        })
    }

    pub(crate) fn hydrate_chat_cards_on_conn(
        conn: &Connection,
        workspace_id: &WorkspaceId,
        msgs: &mut [ChatMessage],
    ) {
        if msgs.is_empty() {
            return;
        }
        let mut by_msg: HashMap<String, ChatCard> = HashMap::new();
        for chunk in msgs.chunks(80) {
            let placeholders = (0..chunk.len()).map(|_| "?").collect::<Vec<_>>().join(", ");
            let sql = format!(
                "SELECT {CARD_SELECT_COLS} FROM chat_cards WHERE workspace_id = ? AND message_id IN ({placeholders})"
            );
            let Ok(mut stmt) = conn.prepare(&sql) else {
                return;
            };
            let mut bind_vals: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 1);
            let ws_str = workspace_id.as_str();
            bind_vals.push(&ws_str);
            for m in chunk {
                bind_vals.push(&m.id);
            }
            let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(bind_vals), map_card_row)
            else {
                return;
            };
            for card in rows.flatten().flatten() {
                by_msg.insert(card.message_id.clone(), card);
            }
        }
        if by_msg.is_empty() {
            return;
        }
        for msg in msgs.iter_mut() {
            if let Some(card) = by_msg.remove(&msg.id) {
                msg.card = Some(card);
            }
        }
    }
}

#[cfg(test)]
mod routing_tests {
    use super::*;
    use helmroom_core::contract::UpdateWorkerDefaultsRequest;
    use helmroom_core::provider::ReasoningEffort;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn global_routing_survives_reopen_and_only_rebriefs_inheriting_hillclimbs() -> TestResult {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("routing.db");
        let store = CaptainStore::open(&db)?;
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "local");
        let other = Principal::operator(WorkspaceId::parse("other")?, "other");
        let create = |user: &Principal, title| {
            store.create_mission(user, title, "Benchmarks", "", "main", ProviderPlan::Claude)
        };
        let normal = create(&op, "Normal")?;
        let inherits = create(&op, "Inherits")?;
        let custom = create(&op, "Custom")?;
        let isolated = create(&other, "Isolated")?;
        for (user, mission) in [(&op, &inherits), (&op, &custom), (&other, &isolated)] {
            store.enable_mission_hillclimb(user, &mission.id)?;
        }
        let empty = RoleRoutingConfig::default();
        store.put_mission_role_routing(&op, &custom.id, &empty)?;
        for mission in [&normal, &inherits, &custom, &isolated] {
            store.mark_mission_briefed(&mission.workspace_id, &mission.id, 7)?;
        }
        let initial_crew = store.get_worker_defaults(&ws)?;
        let config: RoleRoutingConfig = serde_json::from_value(json!({
            "roles": [{"role":"researcher","entries":[{"id":"entry",
                "selector":{"kind":"exact","provider":"gemini","model":"gemini-4-neon"},
                "effort":"high"}]}]
        }))?;
        let saved = store.put_default_role_routing(&op, &config)?;
        assert_eq!(saved.updated_by.as_deref(), Some("local"));
        assert!(saved.updated_at.is_some());
        assert_eq!(store.get_worker_defaults(&ws)?, initial_crew);
        assert_eq!(store.get_mission(&op, &inherits.id)?.briefing_version, 0);
        assert_eq!(store.get_mission(&op, &normal.id)?.briefing_version, 7);
        assert_eq!(store.get_mission(&op, &custom.id)?.briefing_version, 7);
        assert_eq!(store.get_mission(&other, &isolated.id)?.briefing_version, 7);
        assert_eq!(
            store.get_default_role_routing(&other.workspace_id)?.config,
            empty
        );
        assert!(
            store
                .get_mission_role_routing(&other, &inherits.id)
                .is_err()
        );
        assert!(
            store
                .delete_mission_role_routing(&other, &custom.id)
                .is_err()
        );
        let overridden = store.get_mission_role_routing(&op, &custom.id)?;
        assert!(overridden.has_override);
        assert_eq!(overridden.config, empty);
        assert_eq!(overridden.source, RoleRoutingSource::Captain);
        let reset = store.delete_mission_role_routing(&op, &custom.id)?;
        assert_eq!(reset.config, config);
        assert!(!reset.has_override);
        assert_eq!(reset.source, RoleRoutingSource::Global);
        assert_eq!(store.get_mission(&op, &custom.id)?.briefing_version, 0);
        assert_eq!(store.delete_mission_role_routing(&op, &custom.id)?, reset);
        let crew = store.set_worker_defaults(
            &op,
            &UpdateWorkerDefaultsRequest {
                default_provider: ProviderPlan::Codex,
                default_model: "gpt-5.4".into(),
                default_reasoning: ReasoningEffort::High,
                allow_agent_override: false,
                max_concurrent_workers: Some(3),
            },
        )?;
        drop(store);
        let store = CaptainStore::open(&db)?;
        assert_eq!(store.get_default_role_routing(&ws)?, saved);
        assert_eq!(store.get_worker_defaults(&ws)?, crew);
        let spawn = |mission: &Mission, role| {
            store.spawn_worker_with_role(
                &op,
                &mission.id,
                None,
                None,
                None,
                "Investigate",
                role,
                "Review results",
                None,
                None,
                None,
                None,
            )
        };
        let worker = spawn(&inherits, WorkerRole::Researcher)?;
        assert_eq!(worker.provider, ProviderPlan::Gemini);
        assert_eq!(worker.model, "gemini-4-neon");
        assert_eq!(
            spawn(&normal, WorkerRole::Researcher)?.provider,
            ProviderPlan::Codex
        );
        assert_eq!(
            spawn(&inherits, WorkerRole::General)?.provider,
            ProviderPlan::Codex
        );
        Ok(())
    }

    #[test]
    fn reset_does_not_revive_legacy_progress_profiles() -> TestResult {
        let dir = tempfile::tempdir()?;
        let store = CaptainStore::open(dir.path().join("routing.db"))?;
        let op = Principal::operator(WorkspaceId::default_workspace(), "local");
        let mission =
            store.create_mission(&op, "Review", "Compare", "", "main", ProviderPlan::Claude)?;
        store.enable_mission_hillclimb(&op, &mission.id)?;
        let profiles = serde_json::from_value(json!({
            "role_profiles":[{"role":"reviewer", "provider":"codex", "model":"gpt-5.4", "reasoning_effort":"high"}]
        }))?;
        store.update_mission_role_profiles(&op, &mission.id, &profiles)?;
        assert!(
            store
                .get_mission_role_routing(&op, &mission.id)?
                .has_override
        );
        store.delete_mission_role_routing(&op, &mission.id)?;
        assert_eq!(
            store.get_mission_role_routing_internal(&op.workspace_id, &mission.id)?,
            RoleRoutingConfig::default()
        );
        let captain = Principal::captain(op.workspace_id, "invalid", mission.id.clone());
        assert_eq!(
            store
                .get_default_role_routing_for_principal(&captain)
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        );
        assert_eq!(
            store
                .put_default_role_routing(&captain, &RoleRoutingConfig::default())
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        );
        assert_eq!(
            store
                .delete_mission_role_routing(&captain, &mission.id)
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        );
        Ok(())
    }
}
